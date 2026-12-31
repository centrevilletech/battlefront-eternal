//! Battle-tail actions into the existing canonical unit, fleet and recon
//! owners. Prepared readers use Store directly; only factory/player construction
//! and the remaining foreign AI operations need the lifecycle interface.
use crate::world::owner::World as Root;
use super::{f4_live::with_store_in, mobile::MobileEvent, observation::{Mount,Mounts},
    owned_world::Services, registry::Targets, rules::events::{EventQueue, ScriptClass}, world::Member as BattleMember};
use crate::{ gen::*, store::{Ref, StrId}, units::f3::{self,WorldServices}};
use three::Vector3;

/// These hooks run with the canonical Store installed in Sim. Implementations
/// release all native value frames before an AI import; returned objective or
/// readiness commands qualify their Character life. Unit spawning itself is a
/// native factory operation and finishes before returning its reference.
pub trait Lifecycle {
    fn spawn_scripted(&mut self, w: &mut Root, who: Ref<Character>, point: [f64; 4], pick: Option<ScriptClass>, services: WorldServices<'_>) -> Option<Ref<Unit>>;
    fn spawn(&mut self, w:&mut Root, character:Ref<Character>, class:Option<StrId>, post:SpawnPost, at:[f64;3], yaw:Option<f64>, services:WorldServices<'_>) -> Option<Ref<Unit>>;
    fn request_objective(&mut self, w:&mut Root, character:Ref<Character>, services:WorldServices<'_>);
    fn republish(&mut self, w:&mut Root, character:Ref<Character>, services:WorldServices<'_>);
    fn post_event(&mut self, w:&mut Root, event:&PostEvent, services:WorldServices<'_>);
    fn mobile_event(&mut self, w:&mut Root, event:&MobileEvent, services:WorldServices<'_>);
    fn battle_over(&mut self, w:&mut Root, loser:f64, services:WorldServices<'_>);
}
/// HumanSpawn retains its own event/selection buffers. It reborrows native
/// services only at the tail slot, after post/rule/Character work finishes.
pub trait HumanDriver {
    fn step<F:Lifecycle>(&mut self,w:&mut Root,s:&mut Store,dt:f64,commands:&[super::human::Command],
        prepared:&mut super::owned_world::Prepared,services:WorldServices<'_>,lifecycle:&mut F,local:Option<Ref<Unit>>);
}
pub struct Actions<'w, 'a,F:Lifecycle,H:HumanDriver> { pub w: &'w mut Root,
    pub services:WorldServices<'a>,
    pub lifecycle:&'a mut F,
    pub human:&'a mut H,
    pub local:Option<Ref<Unit>>,
    pub effects:[StrId;3],
}
fn array(p:Vector3)->[f64;3] {[p.x,p.y,p.z]}
pub(super) fn character(s:&Store, local:Option<Ref<Unit>>, owner:Attacker)->Option<Ref<Character>> {
    match owner {
        Attacker::Unit(r)=>s.unit.get(r).and_then(|u|u.character),
        Attacker::Player=>local.and_then(|r|s.unit.get(r)).and_then(|u|u.character),
        Attacker::OwnerSnapshot(r)=>s.owner_snapshot.get(r).and_then(|o|o.character),
        _=>None,
    }
}
impl<F:Lifecycle,H:HumanDriver> Mounts for Actions<'_, '_,F,H> {
    fn mount(&mut self,s:&Store,r:Ref<SeatLease>)->Option<Mount> {
        let l=s.seat_lease.get(r)?;
        if let Some(r)=l.vehicle {
            let v=s.vehicle.get(r)?;
            let weapon=if l.index>=0.0 && l.index.is_finite() && l.index.fract()==0.0 {
                crate::vehicles::module::f2::firing::first_weapon_in(self.w, r,l.index as usize)
            } else {None};
            return Some(Mount{position:v.position,weapon,vehicle:Some((Some(v.name),super::f4_live::hull_label(&mut self.w.battle, r)))});
        }
        let (position,weapon)=crate::vehicles::module::f2::live_seats::battle_mount_in(self.w, l.turret?)?;
        Some(Mount{position,weapon,vehicle:None})
    }
}
impl<F:Lifecycle,H:HumanDriver> Targets for Actions<'_, '_,F,H> {
    fn member(&mut self,s:&Store,key:Member)->BattleMember {
        if let Some(m)=crate::units::f3_hulls::battle_member_in(&mut self.w.units, s,key) {return m;}
        if let Some(m)=crate::units::f3_props::battle_member_in(self.w, s,key) {return m;}
        let f=f3::prepared_target_in(&self.w.units, crate::units::registry::target_id(key)).expect("prepared battle target");
        BattleMember{alive:f.alive,team:f.team,position:f.position,..BattleMember::default()}
    }
}
impl<F:Lifecycle,H:HumanDriver> Services for Actions<'_, '_,F,H> {
    fn changed_battle(&mut self,_:&Store) {super::f4_core::changed_battle(&mut self.w.battle);}
    fn building_alive(&mut self,r:Ref<Building>)->bool {crate::units::f3_props::battle_building_in(self.w, r).0}
    fn building_attacker(&mut self,s:&Store,r:Ref<Building>)->Option<Ref<Character>> {
        character(s,self.local,crate::units::f3_props::battle_building_in(self.w, r).1)
    }
    fn vehicle_attacker(&mut self,s:&Store,r:Ref<Vehicle>)->Option<Ref<Character>> {
        let owner=s.vehicle.get(r)?.last_attacker;
        let owner=match owner {
            OrdnanceOwner::Player=>Attacker::Player,OrdnanceOwner::Unit(r)=>Attacker::Unit(r),
            OrdnanceOwner::OwnerSnapshot(r)=>Attacker::OwnerSnapshot(r),_=>Attacker::Null,
        }; character(s,self.local,owner)
    }
    fn flying(&mut self, s: &Store, out: &mut Vec<(Ref<Character>, [f64; 3], f64)>) {
        out.clear();
        let Some(space) = self.w.space() else { return };
        for f in space.fighters.iter().filter(|f| f.alive) {
            let Some(character) = f.pilot.and_then(|p| s.owner_snapshot.get(p.owner)).and_then(|o| o.character) else { continue };
            let Some(profile) = space.profiles.get(f.profile_index) else { continue };
            let (at, radius) = f.sphere(profile);
            out.push((character, at, radius));
        }
    }
    fn in_landing_region(&self, s: &Store, who: Ref<Character>, at: [f64; 3]) -> bool {
        let Some(space) = self.w.space() else { return false };
        // A craft may land wherever its own point is inside: ask for that point, not its sphere's middle.
        let craft = space.fighters.iter().find(|f| {
            f.alive && f.pilot.and_then(|p| s.owner_snapshot.get(p.owner)).and_then(|o| o.character) == Some(who)
        });
        let point = craft.map_or(at, |f| f.position);
        space.bounds.landing_zones.iter().any(|zone| zone.strictly_contains(point))
    }
    fn flag_carriers(&mut self, s: &Store, carriers: &[Ref<Character>]) {
        let Some(infantry) = self.w.units.infantry.as_deref_mut() else { return };
        infantry.set_flag_carriers(carriers.iter().filter_map(|&c| s.character.get(c)?.unit).map(|u| u.slot));
    }
    fn piloted(&mut self,s:&Store,r:Ref<Unit>)->Option<[f64;3]> {
        s.recon_droid.get(crate::recon::module::piloted_in(&self.w.units,s,r)?).map(|d|d.position)
    }
    fn space_crew_timer(&self, s: &Store, r: Ref<Unit>) -> Option<f64> {
        let (craft, _) = self.w.space()?.carrier_seat(s, r, s.unit.get(r)?.generation)?;
        Some(craft.oob_timer)
    }
    fn relation(&mut self,a:f64,b:f64)->f64 {f3::relation_in(&self.w.units, a,b)}
    fn prepare_record(&mut self,s:&mut Store,r:Ref<Character>) {super::f4_core::prepare_record(&mut self.w.battle, s,r);}
    fn point(&mut self,s:&mut Store,r:Option<Ref<Character>>) {super::f4_core::point(&mut self.w.battle, s,r);}
    fn kill(&mut self,s:&mut Store,r:Ref<Unit>) {
        with_store_in(self.w,s,|w|crate::combat::live::ordered_damage_in(w, r,f64::INFINITY,Attacker::Null,self.services.reborrow()));
    }
    fn kill_droid(&mut self,s:&mut Store,r:Ref<Unit>) {
        with_store_in(self.w,s,|w|crate::recon::module::kill_piloted_in(w, r,self.services.reborrow()));
    }
    fn wreck(&mut self,s:&mut Store,r:Ref<Vehicle>) {
        s.vehicle.get_mut(r).expect("boundary hull").last_attacker=OrdnanceOwner::Null;
        crate::vehicles::module::f2::mark_changed_in(&mut self.w.fleet, r);
        with_store_in(self.w,s,|w|crate::units::f3_hulls::mutate_in(w, r,f64::INFINITY,Some(OrdnanceOwner::Null),self.services.reborrow()));
    }
    fn set_hull_health(&mut self,s:&mut Store,r:Ref<Vehicle>,value:f64) {
        if value == 0.0 && self.w.battle.rule_events.is_some() {
            // A script or a kill region sets health directly. Reload the pooled
            // hull from this row before its crew and destruction callbacks run.
            s.vehicle.get_mut(r).expect("current fleet hull").last_attacker = OrdnanceOwner::Null;
            crate::vehicles::module::f2::mark_changed_in(&mut self.w.fleet, r);
        }
        with_store_in(self.w,s,|w|crate::units::f3_hulls::mutate_in(w, r,value,None,self.services.reborrow()));
    }
    fn spawn(&mut self,s:&mut Store,r:Ref<Character>,class:Option<StrId>,post:SpawnPost,at:[f64;3],yaw:Option<f64>)->Option<Ref<Unit>> {
        // A 2005 point was settled when it was chosen; a 2004 point is used as authored unless it lies buried.
        let at = if self.w.battle.has_rule_events() { at } else { unbury_spawn_in(self.w, at) };
        with_store_in(self.w,s,|w|self.lifecycle.spawn(w,r,class,post,at,yaw,self.services.reborrow()))
    }
    fn request_objective(&mut self,s:&mut Store,r:Ref<Character>) {
        with_store_in(self.w,s,|w|{self.lifecycle.request_objective(w,r,self.services.reborrow());});
    }
    fn republish(&mut self,s:&mut Store,r:Ref<Character>) {
        with_store_in(self.w,s,|w|{self.lifecycle.republish(w,r,self.services.reborrow());});
    }
    fn settle_spawn(&mut self,at:[f64;3])->[f64;3] {
        settle_spawn_in(self.w, at)
    }
    fn spawn_shut_in(&mut self,at:[f64;3])->bool {
        spawn_intersects_wall(self.w, at) || crate::ai::owned::walk::spawn_shut_in(self.w, at)
    }
    fn ship_duties(&mut self)->bool { self.w.space().is_some_and(|space|space.pilots.duties) }
    fn pilot_class(&mut self,class:Option<StrId>)->bool {
        self.w.space().zip(class).is_some_and(|(space,class)|space.repair_classes.contains(&class))
    }
    fn pending_hero_holder(&mut self, team: usize) -> Option<Ref<Character>> {
        super::rules::hero_award::pending_hero_holder(&self.w.battle, team)
    }
    fn droideka_class(&mut self,class:Option<StrId>)->bool {
        class.and_then(|c|f3::class_body_in(self.w,c)).is_some_and(|b|matches!(b,f3::ClassBody::Droideka{..}))
    }
    fn cast_spawn(&mut self,from:Vector3,direction:Vector3,span:f64,body:Ref<Body>)->Option<Vector3> {
        crate::units::native::ordnance_cast_in(self.w, f3::collision_world_in(&self.w.units),array(from),array(direction),span,Some(body),true,false)
            .map(|h|Vector3::new(h.point[0],h.point[1],h.point[2]))
    }
    fn effect(&mut self,_:&mut Store,name:&str,position:[f64;3]) {
        let name=match name {
            "explosion"=>self.effects[0],"med_explosion"=>self.effects[1],"small_explosion"=>self.effects[2],
            _=>panic!("prepared kill-region effect"),
        }; F4Effect{name,position}.emit(&mut self.w.sim.events);
    }
    fn post_event(&mut self,s:&mut Store,event:&PostEvent) {
        with_store_in(self.w,s,|w|{self.lifecycle.post_event(w,event,self.services.reborrow());});
    }
    fn mobile_event(&mut self,s:&mut Store,event:&MobileEvent) {
        with_store_in(self.w,s,|w|{self.lifecycle.mobile_event(w,event,self.services.reborrow());});
    }
    fn battle_over(&mut self,s:&mut Store,loser:f64) {
        with_store_in(self.w,s,|w|{self.lifecycle.battle_over(w,loser,self.services.reborrow());});
    }
    fn rule_objects(&mut self) -> Option<&mut dyn super::rules::objects::ObjectServices> { Some(self) }
    fn rule_events(&mut self) -> Option<&mut EventQueue> {
        self.w.battle.rule_events.as_mut()
    }
    fn ai_goal_pass(&mut self, s: &mut Store, bots: &mut crate::ai::goals::GoalController, table: &dyn crate::ai::goals::GoalTable, dt: f64) {
        with_store_in(self.w, s, |w| {
            if let Some(ai) = self.services.ai.as_deref_mut() {
                ai.goal_pass(w, self.services.recon, self.services.queries, bots, table, dt);
            }
        });
    }
    fn ai_soldier_inputs(&mut self, s: &mut Store, inputs: &mut crate::ai::goals::SoldierInputs, dt: f64) {
        with_store_in(self.w, s, |w| {
            if let Some(ai) = self.services.ai.as_deref_mut() {
                ai.soldier_inputs(w, self.services.recon, self.services.queries, inputs, dt);
            }
        });
    }
    fn human_tail(&mut self,s:&mut Store,dt:f64,commands:&[super::human::Command],prepared:&mut super::owned_world::Prepared) {
        self.human.step(self.w,s,dt,commands,prepared,self.services.reborrow(),self.lifecycle,self.local);
    }
    fn corpse_tail(&mut self,s:&mut Store) {
        let Some(r)=self.local else{return};
        let u=s.unit.get(r).expect("viewpoint corpse");
        if u.combat.dead && !u.removed && u.combat.death_time>=crate::units::unit::DEATH_LINGER {
            with_store_in(self.w,s,|w|f3::remove_native_in(w, r,self.services.reborrow()));
        }
    }
}

impl<F:Lifecycle,H:HumanDriver> super::stats::TextWorld for Actions<'_, '_, F,H> { fn text_nonempty(&self,id:StrId)->bool { !self.w.sim.strings.units(id).is_empty() } }

impl<F:Lifecycle,H:HumanDriver> super::spawning::RandomWorld for Actions<'_, '_, F,H> { fn random_next(&mut self, stream:u32)->f64 { f3::random_next_in(&mut self.w.units,stream) as f64 } }

use super::rules::events::{FlyerCommand, FlyerTarget, ObjectHandle, ObjectProperty, ObjectState, RuleError, RuleResult};
use super::rules::objects::ObjectServices;

impl<F: Lifecycle, H: HumanDriver> ObjectServices for Actions<'_, '_, F, H> {
    fn add_landing_region(&mut self, name: &str) -> RuleResult<()> {
        self.w.space_add_landing_region(name).map(|_| ()).ok_or(RuleError::NotAvailable)
    }
    fn set_unit_ai_damage_threshold(&mut self, key: F3UnitKey, fraction: f64) -> RuleResult<()> {
        let thresholds = &mut self.w.battle.unit_ai_damage_thresholds;
        if fraction > 0. {
            thresholds.insert(key.slot, (key, fraction));
        } else {
            thresholds.remove(&key.slot);
        }
        Ok(())
    }
    fn set_unit_health(&mut self, s: &mut Store, key: F3UnitKey, property: ObjectProperty) -> RuleResult<()> {
        let value = match property {
            ObjectProperty::Health(v) | ObjectProperty::MaxHealth(v) => v,
            _ => return Err(RuleError::NotAvailable),
        };
        if !value.is_finite() || value <= 0. { return Err(RuleError::InvalidValue); }
        // The soldier record rounds current health to sixteen bits. A script
        // may adjust a living body, never kill it or revive it past death.
        let value = value.clamp(1., f64::from(u16::MAX));
        let r = key.reference();
        with_store_in(self.w, s, |w| {
            let unit = key.validate_mut(&mut w.sim.store).map_err(|_| RuleError::StaleHandle)?;
            let combat = &mut unit.combat;
            if !unit.alive || unit.dead || unit.removed || combat.dead ||
                !combat.health.is_finite() || combat.health <= 0. ||
                !combat.max_health.is_finite() || combat.max_health <= 0. {
                return Err(RuleError::StaleHandle);
            }
            if matches!(property, ObjectProperty::MaxHealth(_)) {
                crate::units::module::remember_max_health_in(&mut w.units, r, combat.max_health);
                combat.max_health = value;
                combat.health = v8math::min(combat.health, value);
            } else {
                combat.health = v8math::min(value, combat.max_health);
            }
            f3::changed_in(w, r);
            Ok(())
        })
    }
    fn spawn_scripted(&mut self, s: &mut Store, who: Ref<Character>, point: [f64; 4], pick: Option<ScriptClass>) -> RuleResult<bool> {
        let result = with_store_in(self.w, s, |w| self.lifecycle.spawn_scripted(w, who, point, pick, self.services.reborrow()));
        // A freshly killed hero may still occupy the last factory body.
        // Report an unsuccessful deployment and leave the bot in its queue.
        match (result, pick) {
            (Some(_), _) => Ok(true),
            (None, Some(_)) => Ok(false),
            (None, None) => Err(RuleError::NotAvailable),
        }
    }
    fn pilot_craft(&self, s: &Store, who: Ref<Character>) -> Option<(u32, u32, bool)> {
        let (slot, f) = self.w.space()?.fighters.iter().enumerate().find(|(_, f)| {
            f.alive && f.pilot.and_then(|p| s.owner_snapshot.get(p.owner)).and_then(|o| o.character) == Some(who)
        })?;
        Some((slot as u32, f.generation, f.state == crate::space::flight::SpaceFlightState::Landed))
    }
    fn craft_class(&self, slot: u32, generation: u32) -> Option<&str> {
        let space = self.w.space()?;
        let craft = space.fighters.get(slot as usize).filter(|f| f.generation == generation && f.alive)?;
        Some(&space.profiles.get(craft.profile_index)?.class_name)
    }
    fn command_flyer(&mut self, target: FlyerTarget<'_>, command: FlyerCommand) -> RuleResult<()> {
        let w = &mut *self.w;
        let mut space = w.space.take().ok_or(RuleError::NotAvailable)?;
        let done = space.command_flyer(target, command);
        // A craft told to land or take off changes the hull rounds meet at once, not a tick later.
        if done.is_ok() && space.drawn_hulls {
            space.sync_craft_bodies(&mut w.collision, w.movement.flags_mut());
        }
        w.space = Some(space);
        done
    }
    fn command_post(&self, s: &Store, object: &ObjectHandle) -> Option<Ref<Post>> {
        // A destructible post's name resolves to its physical building.
        match object {
            ObjectHandle::Post(SpawnPost::Post(r)) => Some(*r),
            ObjectHandle::Prop(handle) => s.command_posts.posts.iter().copied().find(|&r| {
                s.post.get(r).and_then(|p| p.building)
                    .and_then(|b| crate::units::f3_props::building_owner(&self.w.units, s, b))
                    .is_some_and(|owner| owner.kind == handle.kind && owner.slot == handle.slot && owner.generation == handle.generation)
            }),
            _ => None,
        }
    }
    fn post_building(&self, s: &Store, building: Ref<Building>) -> RuleResult<ObjectHandle> {
        let owner = crate::units::f3_props::building_owner(&self.w.units, s, building).ok_or(RuleError::NotAvailable)?;
        self.current(s, &ObjectHandle::Prop(owner.clone()))
    }
    fn set_capture_region(&mut self, s: &mut Store, object: &ObjectHandle, name: &str) -> RuleResult<()> {
        if self.current(s, object)? != *object { return Err(RuleError::StaleHandle); }
        let reference = self.command_post(s, object).ok_or(RuleError::NotAvailable)?;
        let map = self.w.fleet.map.as_ref().ok_or(RuleError::NotAvailable)?;
        let capture = match map.named.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)) {
            Some((_, built)) => Some(super::regions::from_content(built)),
            // Add-ons use an unplaced xxx name to suspend capture until the next objective.
            None if name.is_empty() || name.as_bytes().first_chunk::<3>().is_some_and(|s| s.eq_ignore_ascii_case(b"xxx"))
                || name.as_bytes().last_chunk::<3>().is_some_and(|s| s.eq_ignore_ascii_case(b"xxx")) => None,
            None => return Err(RuleError::UnknownName),
        };
        let post = s.post.get_mut(reference).ok_or(RuleError::StaleHandle)?;
        if post.capture != capture {
            post.capture = capture;
            post.counts.clear();
            post.contested = false;
            post.neutralize = 0.0;
            post.progress = 0.0;
            post.toward = 0.0;
            if let Some(battle) = self.w.ai.battle_mut() {
                if let Some(index) = battle.state.population.index(PostRef::Post(reference)) {
                    battle.state.posts.set_capture(index, post.capture.as_ref());
                }
            }
        }
        Ok(())
    }
    fn script_death_region(&mut self, name: &str, add: bool) -> RuleResult<()> {
        if !add {
            // In the 2005 game, RemoveRegion removes matching entries whether added as a death or landing region.
            let removed_landing = self.w.space_remove_landing_region(name);
            let removed_death = self.w.fleet.map.as_mut()
                .is_some_and(|map| map.script_death_region(name, false).is_ok());
            return if removed_landing || removed_death {
                Ok(())
            } else if self.w.fleet.map.is_none() && self.w.space.is_none() {
                Err(RuleError::NotAvailable)
            } else {
                Err(RuleError::UnknownName)
            };
        }
        let map = self.w.fleet.map.as_mut().ok_or(RuleError::NotAvailable)?;
        map.script_death_region(name, true).map_err(|e| match e {
            crate::vehicles::native::ScriptRegionError::UnknownName => RuleError::UnknownName,
            crate::vehicles::native::ScriptRegionError::LimitReached => RuleError::LimitReached,
        })
    }
    fn passage_barrier(&mut self, name: &str, enabled: bool) -> bool {
        // A Space door's passage barrier follows its door; any other named
        // barrier is the navigation's own (a team's spawn block, a closed gate).
        // Both hear the call: the barrier of a door stays a barrier of the navigation.
        let door = self.w.space_set_passage_barrier(name, enabled);
        self.w.nav_set_barriers_enabled(name, enabled) || door
    }
    fn planning_arcs(&mut self, name: &str, blocked: bool) -> bool {
        self.w.nav_block_planning_arcs(name, blocked)
    }
    fn flyer_path(&mut self, name: &str, enabled: bool) -> RuleResult<()> {
        self.w.ai.flyer_paths.set(name, enabled).then_some(()).ok_or(RuleError::UnknownName)
    }
    fn animation(&mut self, name: &str, call: crate::battle::ground_anims::AnimationCall) -> bool {
        // A map without terrain's Space battlefield's groups, else the map's own.
        self.w.world_animation_call(name, call)
    }
    fn text(&self, id: StrId) -> RuleResult<&[u16]> {
        self.w.sim.strings.list.get(id.0 as usize).map(Vec::as_slice).ok_or(RuleError::NotAvailable)
    }

    fn goal_alive(&self, s: &Store, object: &ObjectHandle) -> RuleResult<bool> {
        if let ObjectHandle::Prop(h) = object {
            let live = super::f4::live_ref(&self.w.battle);
            return match h.kind {
                F4ObjectKind::Building => live.buildings.get(h).map(|b| b.state.building.alive() && b.state.building.health > 0.0).ok_or(RuleError::StaleHandle),
                F4ObjectKind::Trap => live.traps.get(h).map(|t| t.state.built && t.state.health > 0.0).ok_or(RuleError::StaleHandle),
                F4ObjectKind::Animated => Ok(live.animated.get(h).is_some()),
                _ => Err(RuleError::NotAvailable),
            };
        }
        self.state(s, object).map(|state| state.alive)
    }

    fn shields(&self,s:&Store,object:&ObjectHandle)->RuleResult<(f64,f64,f64)> { shields(self.w,s,object) }
    fn current(&self,s:&Store,object:&ObjectHandle)->RuleResult<ObjectHandle> { current(self.w,s,object) }
    fn state(&self,s:&Store,object:&ObjectHandle)->RuleResult<ObjectState> { object_state(self.w,s,object) }

    fn restore_prop(&mut self, s: &mut Store, object: &ObjectHandle) -> RuleResult<()> {
        let ObjectHandle::Prop(h) = object else { return Err(RuleError::NotAvailable) };
        let state = self.state(s, object)?;
        let (health, max) = state.health.ok_or(RuleError::NotAvailable)?;
        if max != f64::INFINITY {
            return self.change(s, object, ObjectProperty::Health(max));
        }
        // Kamino reopens both disabled posts and posts explicitly destroyed by
        // KillObject. Infinity denotes an indestructible building in the map.
        if state.alive && health == max { return Ok(()); }
        if h.kind != F4ObjectKind::Building { return Err(RuleError::NotAvailable); }
        let index = crate::units::f3_props::building_of_in(&self.w.units, h).ok_or(RuleError::NotAvailable)?;
        with_store_in(self.w, s, |w| {
            crate::units::f3_props::restore_building(w, index, self.services.reborrow());
        });
        Ok(())
    }

    fn change(&mut self, s: &mut Store, object: &ObjectHandle, property: ObjectProperty) -> RuleResult<()> {
        if self.current(s, object)? != *object { return Err(RuleError::StaleHandle); }
        match property {
            ObjectProperty::MaxShield(_) | ObjectProperty::AddShield(_) | ObjectProperty::CurrentShield(_)
                if !self.w.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) => return Err(RuleError::NotAvailable),
            ObjectProperty::Health(v) if !v.is_finite() || v < 0.0 => return Err(RuleError::InvalidValue),
            ObjectProperty::MaxHealth(v) if !v.is_finite() || v <= 0.0 => return Err(RuleError::InvalidValue),
            ObjectProperty::Team(t) if t.fract() != 0.0 || !(0.0..super::spawning::TEAM_COUNT as f64).contains(&t) => return Err(RuleError::InvalidValue),
            _ => {}
        }
        match object {
            ObjectHandle::Prop(h) => {
                let index = crate::units::f3_props::building_of_in(&self.w.units, h).ok_or(RuleError::NotAvailable)?;
                with_store_in(self.w, s, |w| {
                    if let ObjectProperty::Health(value) = property {
                        if value == 0.0 { super::f4::set_attacker_in(&mut w.battle, h, Attacker::Null); }
                        crate::units::f3_props::command_hit_in(w, index, value, None, None, self.services.reborrow());
                        Ok(())
                    } else {
                        crate::units::f3_props::rule_property(w, index, property)
                    }
                })
            }
            ObjectHandle::Vehicle { vehicle, .. } => {
                let v = s.vehicle.get_mut(*vehicle).unwrap();
                match property {
                    ObjectProperty::Health(value) => {
                        if !s.vehicles.vehicles.contains(vehicle) { return Err(RuleError::NotAvailable); }
                        self.set_hull_health(s, *vehicle, value);
                        return Ok(());
                    }
                    ObjectProperty::MaxHealth(max) => v.max_health = max,
                    ObjectProperty::Team(team) => v.team = Some(team),
                    ObjectProperty::Visible(visible) => v.visible = visible,
                    _ => return Err(RuleError::NotAvailable),
                }
                crate::vehicles::module::f2::mark_changed_in(&mut self.w.fleet, *vehicle);
                Ok(())
            }
            ObjectHandle::Door(instance) => {
                let ObjectProperty::Locked(locked) = property else { return Err(RuleError::NotAvailable) };
                if let Some(doors) = self.w.battle.ground_doors.as_deref_mut() {
                    return doors.set_locked(*instance as usize, locked, &mut self.w.collision, self.w.movement.flags_mut())
                        .then_some(()).ok_or(RuleError::StaleHandle);
                }
                let id = self.w.space().and_then(|s| s.doors.iter().find(|d| d.instance == *instance as usize))
                    .ok_or(RuleError::StaleHandle)?.id;
                self.w.space_set_door_locked(id, locked).then_some(()).ok_or(RuleError::NotAvailable)
            }
            ObjectHandle::Post(SpawnPost::Post(r)) => match property {
                ObjectProperty::Team(team) => with_store_in(self.w, s, |w| {
                    crate::units::f3_props::rule_post_team(w, *r, team)
                }),
                _ => Err(RuleError::NotAvailable),
            },
            ObjectHandle::Post(SpawnPost::MobilePost(_)) | ObjectHandle::Flag(_) => Err(RuleError::NotAvailable),
        }
    }
}

pub(super) fn shields(w:&Root, s: &Store, object: &ObjectHandle) -> RuleResult<(f64, f64, f64)> {
        if !w.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) { return Err(RuleError::NotAvailable); }
        if current(w,s,object)? != *object { return Err(RuleError::StaleHandle); }
        let ObjectHandle::Prop(h) = object else { return Err(RuleError::NotAvailable); };
        let i = crate::units::f3_props::building_of_in(&w.units, h).ok_or(RuleError::NotAvailable)?;
        let shield = crate::units::f3_props::mission_shields(&w.units, i);
        Ok((shield.current, shield.maximum, shield.recharge))
    }

pub(super) fn current(w:&Root, s: &Store, object: &ObjectHandle) -> RuleResult<ObjectHandle> {
        let stale = RuleError::StaleHandle;
        match object {
            ObjectHandle::Prop(h) => {
                let live = super::f4::live_if(&w.battle).ok_or(stale)?;
                let current = match h.kind {
                    F4ObjectKind::Building => live.buildings.current(h),
                    F4ObjectKind::Trap => live.traps.current(h),
                    F4ObjectKind::Animated => live.animated.current(h),
                    _ => None,
                };
                current.map(ObjectHandle::Prop).ok_or(stale)
            }
            ObjectHandle::Vehicle { vehicle, .. } => Ok(ObjectHandle::Vehicle {
                vehicle: *vehicle, life: s.vehicle.get(*vehicle).ok_or(stale)?.target_generation,
            }),
            ObjectHandle::Door(i) if w.space().is_some_and(|s| s.doors.iter().any(|d| d.instance == *i as usize))
                || w.battle.ground_doors.as_ref().is_some_and(|doors| doors.contains(*i as usize)) => Ok(object.clone()),
            ObjectHandle::Post(SpawnPost::Post(r)) if s.post.contains(*r) => Ok(object.clone()),
            ObjectHandle::Post(SpawnPost::MobilePost(r)) if s.mobile_post.contains(*r) => Ok(object.clone()),
            ObjectHandle::Flag(_) => Ok(object.clone()),
            _ => Err(stale),
        }
    }

pub(super) fn object_state(w:&Root, s: &Store, object: &ObjectHandle) -> RuleResult<ObjectState> {
        if current(w,s,object)? != *object { return Err(RuleError::StaleHandle); }
        let (alive, team, health) = match object {
            ObjectHandle::Prop(h) => {
                let live = super::f4::live_ref(&w.battle);
                let (alive, health, max) = match h.kind {
                    F4ObjectKind::Trap => {
                        let t = live.traps.get(h).ok_or(RuleError::StaleHandle)?;
                        (t.state.built && t.state.health > 0.0, t.state.health, t.settings.max_health)
                    }
                    F4ObjectKind::Building => {
                        let b = live.buildings.get(h).ok_or(RuleError::StaleHandle)?;
                        (b.state.building.alive() && b.state.building.health > 0.0, b.state.building.health, b.settings.max_health)
                    }
                    _ => return Err(RuleError::NotAvailable),
                };
                let team = crate::units::f3_props::building_of_in(&w.units, h)
                    .map(|i| crate::units::f3_props::rule_team(&w.units, i));
                // A command post's building answers for its post, which owns it: the script asks the post's
                // name and the post's owner is its team.
                let post = s.command_posts.posts.iter().filter_map(|r| s.post.get(*r)).find(|p| p.building.is_some_and(|b|
                    crate::units::f3_props::building_owner(&w.units, s, b).is_some_and(|o| o.kind == h.kind && o.slot == h.slot)));
                (alive, post.map(|p| p.team).or(team), Some((health, max)))
            }
            ObjectHandle::Vehicle { vehicle, .. } => {
                let v = s.vehicle.get(*vehicle).unwrap();
                (v.alive, v.team, Some((v.health, v.max_health)))
            }
            ObjectHandle::Door(_) | ObjectHandle::Flag(_) => (true, None, None),
            ObjectHandle::Post(SpawnPost::Post(r)) => {
                let p = s.post.get(*r).unwrap();
                (p.active, Some(p.team), None)
            }
            ObjectHandle::Post(SpawnPost::MobilePost(r)) => {
                let p = s.mobile_post.get(*r).unwrap();
                (p.active, Some(p.team), None)
            }
        };
        Ok(ObjectState { alive, team, health })
    }

/// A spawn path can run right through a wall or a prop even when the floor connects
/// to a planning hub. Check across the body rather than casting out from its centre:
/// a plane through the centre must also be seen. Only solid soldier collision counts.
fn spawn_intersects_wall(w: &mut Root, [x, y, z]: [f64; 3]) -> bool {
    use crate::units::native::fixed_cast_in;
    use bfe_content::collision::mask::SOLDIER;
    let world = f3::collision_world_in(&w.units);
    let r = crate::ai::nav::units::DEFAULT_RADIUS;
    for height in [0.6, 1.25] {
        let level = y + height;
        if fixed_cast_in(w, world, [x - r, level, z], [1., 0., 0.], 2. * r, SOLDIER, true).is_some()
            || fixed_cast_in(w, world, [x, level, z - r], [0., 0., 1.], 2. * r, SOLDIER, true).is_some()
        {
            return true;
        }
    }
    // A thick prop can enclose both horizontal checks. A 2005 soldier needs
    // the same headroom here as when standing up. Keep the 2004 torso check.
    let [from, length] = if w.battle.has_rule_events() {
        crate::movement::soldier::STAND_CLEAR
    } else {
        [0.6, 0.65]
    };
    fixed_cast_in(w, world, [x, y + from, z], [0., 1., 0.], length, SOLDIER, true).is_some()
        || spawn_lands_wedged(w, [x, y, z])
}

/// A clear Battlefront II spawn point can be above a narrow gap, as on Tantive IV.
/// Check for fixed scenery on opposite sides at the landing height. A single wall
/// can push the soldier clear, so a hit on only one side does not count.
pub(crate) fn spawn_lands_wedged(w: &mut Root, [x, y, z]: [f64; 3]) -> bool {
    use crate::units::native::{cast_in, fixed_cast_in};
    use bfe_content::collision::mask::SOLDIER;
    if !w.battle.has_rule_events() {
        return false;
    }
    let world = f3::collision_world_in(&w.units);
    // As the body itself is set down (`units::body::Soldier::spawn_with`).
    let Some(floor) = cast_in(w, world, &Vector3::new(x, y + 1.5, z), &Vector3::new(0., -1., 0.), 50.) else {
        return false;
    };
    let feet = floor.point.y;
    let r = crate::ai::nav::units::DEFAULT_RADIUS;
    for height in [0.6, 1.25] {
        for side in [[1., 0., 0.], [0., 0., 1.]] {
            let from = [x, feet + height, z];
            if fixed_cast_in(w, world, from, side, r, SOLDIER, true).is_some()
                && fixed_cast_in(w, world, from, side.map(|v: f64| -v), r, SOLDIER, true).is_some()
            {
                return true;
            }
        }
    }
    false
}

/// The 2005 game's spawn placement: from the spawn point a cast 10 m up (to just under a roof, else 9.9 m), then a
/// cast 20 m down onto the nearest floor. Where a roof of any kind is within the 10 m (`roof`), this keeps the point
/// as authored (our collision's faces do not tell a roof from a floor as the game's do); in the open, the point is
/// set on the floor found 9.9 m above it and down (`floor`, its distance from there). A point under the terrain in
/// the open (Dagobah's capture the flag post) so comes up onto the ground, as the game's spawns there do.
pub(crate) fn settle_spawn_in(w: &mut Root, at: [f64; 3]) -> [f64; 3] {
    let world = f3::collision_world_in(&w.units);
    use crate::units::native::fixed_cast_in;
    // Above: anything but the terrain, of any category; below: what a soldier stands on.
    let roof = fixed_cast_in(w, world, at, [0.0, 1.0, 0.0], 10.0, u8::MAX, true).is_some();
    let top = [at[0], at[1] + 9.9, at[2]];
    let floor = if roof {
        None
    } else {
        fixed_cast_in(w, world, top, [0.0, -1.0, 0.0], 20.0, bfe_content::collision::mask::SOLDIER, false)
    };
    settle_spawn(roof, floor, at)
}

pub(crate) fn settle_spawn(roof: bool, floor: Option<f64>, at: [f64;3]) -> [f64;3] {
    match floor {
        Some(d) if !roof => [at[0], at[1] + 9.9 - d, at[2]],
        _ => at,
    }
}

/// How far under the floor a 2004 spawn point must lie before [`unbury_spawn_in`] lifts it: more than a soldier's
/// feet sink into a slope he is put on.
const BURIED: f64 = 0.5;

/// A rule of ours for the 2004 game, whose spawn points are used as authored: a point more than [`BURIED`] under
/// the floor in the open (the floor the 2005 placement, [`settle_spawn_in`], finds) comes up onto it, so the soldier
/// does not start under the terrain and fall through the world. The Dune Sea's first Bluff spawn point lies 2.4 m
/// under the dunes. Every other point stays as authored.
pub(crate) fn unbury_spawn_in(w: &mut Root, at: [f64; 3]) -> [f64; 3] {
    unbury_spawn(at, settle_spawn_in(w, at))
}

pub(crate) fn unbury_spawn(at: [f64; 3], settled: [f64; 3]) -> [f64; 3] {
    if settled[1] - at[1] > BURIED { settled } else { at }
}

#[cfg(test)]
mod settle_tests {
    use super::settle_spawn;

    #[test]
    fn spawn_needs_body_clearance_even_with_an_open_floor() {
        use bfe_content::install::CollisionKernel;
        let mut w = crate::world::owner::World::new();
        let verts = [0., 0., -2., 0., 0., 2., 0., 2., 2., 0., 2., -2.];
        let indices = [0, 1, 2, 0, 2, 3];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&verts), &indices);
        let pos = w.collision.positions(&verts);
        let tree = w.collision.tree(pos, &indices, &bvh);
        let world = w.collision.world_new(tree, -1, -1);
        crate::units::f3::f3_init_in(&mut w, world, f64::NAN, 0);
        for x in [-0.2, 0., 0.2] {
            assert!(super::spawn_intersects_wall(&mut w, [x, 0., 0.]));
        }
        assert!(!super::spawn_intersects_wall(&mut w, [0.6, 0., 0.]));
        assert!(!super::spawn_intersects_wall(&mut w, [0., 2., 0.]));
    }

    #[test]
    fn a_2005_spawn_needs_room_up_to_the_soldiers_head() {
        use bfe_content::install::CollisionKernel;
        let mut w = crate::world::owner::World::new();
        // A thick overhang encloses both horizontal probes. Its lower face lies
        // below the knees and its upper face crosses the standing soldier's head.
        let verts = [
            -2., 0.3, -2., 2., 0.3, -2., 0., 0.3, 2.,
            -2., 1.7, -2., 0., 1.7, 2., 2., 1.7, -2.,
        ];
        let indices = [0, 1, 2, 3, 4, 5];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&verts), &indices);
        let pos = w.collision.positions(&verts);
        let tree = w.collision.tree(pos, &indices, &bvh);
        let world = w.collision.world_new(tree, -1, -1);
        crate::units::f3::f3_init_in(&mut w, world, f64::NAN, 0);
        let at = [0.; 3];
        assert!(!super::spawn_intersects_wall(&mut w, at), "2004 placement stays unchanged");
        w.battle.rule_events = Some(crate::battle::rules::events::EventQueue::new(1));
        assert_eq!(super::settle_spawn_in(&mut w, at), at);
        assert!(super::spawn_intersects_wall(&mut w, at));
        assert!(!super::spawn_intersects_wall(&mut w, [0., -2., 0.]), "clear below");
        assert!(!super::spawn_intersects_wall(&mut w, [0., 1.7, 0.]), "clear on top");
    }

    fn consoles() -> Box<crate::world::owner::World> {
        use bfe_content::install::CollisionKernel;
        let mut w = crate::world::owner::World::new();
        // Tantive IV: a floor, and two consoles 1.4 m high 0.2 m apart, under a ceiling. The point lies 1.9 m up.
        let (mut verts, mut indices) = (Vec::new(), Vec::new());
        let mut quad = |corners: [[f32; 3]; 4]| {
            let n = verts.len() as u32 / 3;
            verts.extend(corners.into_iter().flatten());
            indices.extend([n, n + 1, n + 2, n, n + 2, n + 3]);
        };
        for y in [0., 8.] {
            quad([[-9., y, -9.], [-9., y, 9.], [9., y, 9.], [9., y, -9.]]);
        }
        for (near, far) in [(-0.1, -2.), (0.1, 2.)] {
            for x in [near, far] {
                quad([[x, 0., -1.], [x, 1.4, -1.], [x, 1.4, 1.], [x, 0., 1.]]);
            }
            quad([[far, 1.4, -1.], [far, 1.4, 1.], [near, 1.4, 1.], [near, 1.4, -1.]]);
        }
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&verts), &indices);
        let pos = w.collision.positions(&verts);
        let tree = w.collision.tree(pos, &indices, &bvh);
        let world = w.collision.world_new(tree, -1, -1);
        crate::units::f3::f3_init_in(&mut w, world, f64::NAN, 0);
        w
    }

    #[test]
    fn a_2005_spawn_is_refused_where_the_soldier_would_land_wedged_between_props() {
        let mut w = consoles();
        let gap = [0., 1.9, 0.];
        assert!(!super::spawn_intersects_wall(&mut w, gap), "2004 placement stays unchanged");
        w.battle.rule_events = Some(crate::battle::rules::events::EventQueue::new(1));
        assert_eq!(super::settle_spawn_in(&mut w, gap), gap, "indoors a point stays as authored");
        assert!(super::spawn_intersects_wall(&mut w, gap));
        assert!(!super::spawn_intersects_wall(&mut w, [1., 1.9, 0.]), "clear on top of a console");
        assert!(!super::spawn_intersects_wall(&mut w, [0., 1.9, 2.]), "clear beside them");
        assert!(!super::spawn_intersects_wall(&mut w, [2.3, 1.9, 0.]), "one side alone is allowed");
    }

    #[test]
    fn a_change_of_unit_skips_a_gap_but_never_prefers_a_covered_point() {
        use crate::battle::spawning::change_point;
        use crate::gen::{Post, PostAi, SpawnPath, Vehicle};
        let mut w = consoles();
        w.battle.rule_events = Some(crate::battle::rules::events::EventQueue::new(1));
        let path = SpawnPath { present: true, points: vec![[7., 1.9, 0., 0.], [0., 1.9, 0., 0.]] };
        let ai = PostAi { spawn_path: Some(path), ..Default::default() };
        let post = w.sim.store.post.insert(Post { ai: Some(ai), ..Default::default() });
        let gap = [0., 1.9, 0.];
        assert_eq!(change_point(&mut w, post, gap), [7., 1.9, 0.]);
        let mut matrix = [0.; 16];
        for i in [0, 5, 10, 15] { matrix[i] = 1.; }
        matrix[12] = 7.;
        w.sim.store.vehicle.insert(Vehicle { alive: true, matrix, size: [2., 4., 2.], ..Default::default() });
        assert_eq!(change_point(&mut w, post, gap), gap, "only the gap is clear of the hull");
    }

    #[test]
    fn a_spawn_point_under_the_terrain_in_the_open_comes_up_onto_it() {
        // Dagobah: the point 6.2 m under the terrain (1.89); from 9.9 m up the terrain is 3.66 m down.
        let at = settle_spawn(false, Some(9.9 - 6.24), [-35.54, -4.35, -35.54]);
        assert!((at[1] - 1.89).abs() < 1e-9, "{at:?}");
        // On the ground in the open: the same height.
        assert!((settle_spawn(false, Some(9.9 + 0.01), [0.0, 3.78, 0.0])[1] - 3.77).abs() < 1e-9);
    }

    #[test]
    fn a_2004_spawn_point_buried_under_the_floor_comes_up_and_any_other_stays_as_authored() {
        use super::unbury_spawn;
        // The Dune Sea's first Bluff point: 2.4 m under the dunes.
        assert_eq!(unbury_spawn([-257.91, 10.6, -11.23], [-257.91, 13.0, -11.23]), [-257.91, 13.0, -11.23]);
        // A point a little under a slope, or above the floor, stays where its map put it.
        assert_eq!(unbury_spawn([0.0, 3.6, 0.0], [0.0, 3.9, 0.0]), [0.0, 3.6, 0.0]);
        assert_eq!(unbury_spawn([0.0, 4.2, 0.0], [0.0, 3.9, 0.0]), [0.0, 4.2, 0.0]);
    }

    #[test]
    fn a_spawn_point_under_a_roof_or_over_nothing_stays_as_authored() {
        assert_eq!(settle_spawn(true, None, [0.0, 23.73, 0.0]), [0.0, 23.73, 0.0], "in a hall (Polis Massa, Echo Base)");
        assert_eq!(settle_spawn(false, None, [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0], "no floor within reach");
    }

    #[test]
    fn fixed_cast_settle_lifts_open_sky_spawns_and_leaves_roofed_spawns_alone() {
        use super::settle_spawn_in;
        use bfe_content::install::CollisionKernel;
        let mut w = crate::world::owner::World::new();
        // Floor quad at y = 2.0 over x,z in [-10, 10], plus roof quad at y = 6.0 over x in [20, 40], z in [-10, 10].
        let verts: [f32; 24] = [
            -10.0, 2.0, -10.0,  10.0, 2.0, -10.0,  10.0, 2.0, 10.0,  -10.0, 2.0, 10.0,
             20.0, 6.0, -10.0,  40.0, 6.0, -10.0,  40.0, 6.0, 10.0,   20.0, 6.0, 10.0,
        ];
        let indices: [u32; 12] = [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&verts), &indices);
        let pos = w.collision.positions(&verts);
        let tree = w.collision.tree(pos, &indices, &bvh);
        let world = w.collision.world_new(tree, -1, -1);
        crate::units::f3::f3_init_in(&mut w, world, f64::NAN, 0);

        // Open sky above (0, 2, 0): a point at y = 5.0 settles down onto the floor at y = 2.0.
        let settled = settle_spawn_in(&mut w, [0.0, 5.0, 0.0]);
        assert!((settled[1] - 2.0).abs() < 1e-4, "open point above floor settles to 2.0: {settled:?}");
        // Under the roof at (30, 1, 0): the roof at y = 6 is within 10 m overhead, so it stays at y = 1.0.
        let roofed = settle_spawn_in(&mut w, [30.0, 1.0, 0.0]);
        assert_eq!(roofed, [30.0, 1.0, 0.0], "roofed point must stay as authored");
        // Over void at (100, 1, 0): no floor within 20 m, stays as authored.
        assert_eq!(settle_spawn_in(&mut w, [100.0, 1.0, 0.0]), [100.0, 1.0, 0.0]);
        // The 2004 rule only lifts, and only in the open: a point above the floor stays where its map put it, and
        // one under a floor of a mesh (a building's, not the terrain) has that floor over it as a roof and stays too.
        assert_eq!(super::unbury_spawn_in(&mut w, [0.0, 5.0, 0.0]), [0.0, 5.0, 0.0]);
        assert_eq!(super::unbury_spawn_in(&mut w, [0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);
        assert_eq!(super::unbury_spawn_in(&mut w, [30.0, 1.0, 0.0]), [30.0, 1.0, 0.0]);
    }
}
