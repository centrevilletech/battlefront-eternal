//! Battle-tail observations read the canonical Store. Only actions belonging
//! to another owner cross Services; membership, statistics and post queries
//! stay inside the phase and reuse prepared class/pad tables.
use super::{battlefield::BattlefieldWorld, fleet_posts::Pads, human::Command,
    mobile::{self, MobileEvent, Pad}, observation::{Mounts, Observations},
    phase::PhaseWorld, posts, registry::{Registry, Targets}, rules::{events::EventQueue, RulesWorld},
    spawning, stats::Seen, tail, world::{Body, Member, PostsWorld, SpawningWorld, Victim}};
use crate::gen::{Building, Character, MobilePost, PostEvent, SpawnPost, Store, Unit, Vehicle};
use crate::store::{Ref, StrId};

/// F2/F3 implement these actions with their existing owner services. The
/// factory and player operations finish synchronously: a deferred spawn or
/// death would change the next post's observations and the spawn queues.
pub trait Services: Mounts + Targets {
    fn changed_battle(&mut self, s: &Store);
    fn building_alive(&mut self, building: Ref<Building>) -> bool;
    fn building_attacker(&mut self, s: &Store, building: Ref<Building>) -> Option<Ref<Character>>;
    fn vehicle_attacker(&mut self, s: &Store, vehicle: Ref<Vehicle>) -> Option<Ref<Character>>;
    fn piloted(&mut self, s: &Store, unit: Ref<Unit>) -> Option<[f64;3]>;
    /// See [`BattlefieldWorld::space_crew_timer`].
    fn space_crew_timer(&self, _s: &Store, _unit: Ref<Unit>) -> Option<f64> { None }
    /// See [`PhaseWorld::flying`].
    fn flying(&mut self, _s: &Store, out: &mut Vec<(Ref<Character>, [f64; 3], f64)>) { out.clear(); }
    /// See [`PhaseWorld::in_landing_region`].
    fn in_landing_region(&self, _s: &Store, _who: Ref<Character>, _at: [f64; 3]) -> bool { false }
    /// See [`PhaseWorld::flag_carriers`].
    fn flag_carriers(&mut self, _s: &Store, _carriers: &[Ref<Character>]) {}
    fn relation(&mut self, a: f64, b: f64) -> f64;
    fn prepare_record(&mut self, s: &mut Store, character: Ref<Character>);
    fn point(&mut self, s: &mut Store, character: Option<Ref<Character>>);
    fn kill(&mut self, s: &mut Store, unit: Ref<Unit>);
    fn kill_droid(&mut self, s: &mut Store, unit: Ref<Unit>);
    fn wreck(&mut self, s: &mut Store, hull: Ref<Vehicle>);
    fn set_hull_health(&mut self, s: &mut Store, hull: Ref<Vehicle>, value: f64);
    fn spawn(&mut self, s: &mut Store, character: Ref<Character>, class_name: Option<StrId>, post: SpawnPost, at: [f64;3], yaw: Option<f64>) -> Option<Ref<Unit>>;
    fn request_objective(&mut self, s: &mut Store, character: Ref<Character>);
    fn republish(&mut self, s: &mut Store, character: Ref<Character>);
    fn cast_spawn(&mut self, from: three::Vector3, direction: three::Vector3, span: f64, body: Ref<crate::gen::Body>) -> Option<three::Vector3>;
    /// The 2005 game's spawn placement: a spawn point in the open (nothing overhead within 10 m) is set on the
    /// nearest floor under the place 9.9 m above it; any other point stays as authored.
    fn settle_spawn(&mut self, at: [f64; 3]) -> [f64; 3] { at }
    /// Whether the soldier would intersect scenery or be shut in ([`SpawningWorld::shut_in`]).
    fn spawn_shut_in(&mut self, _at: [f64; 3]) -> bool { false }
    /// Whether a class's body is a droideka's.
    fn droideka_class(&mut self, _class: Option<StrId>) -> bool { false }
    /// Whether the Space battle gives its bots duties (Enhanced Space Assault).
    fn ship_duties(&mut self) -> bool { false }
    /// Whether a class flies the Space battlefield's craft.
    fn pilot_class(&mut self, _class: Option<StrId>) -> bool { false }
    /// See [`SpawningWorld::pending_hero_holder`].
    fn pending_hero_holder(&mut self, _team: usize) -> Option<Ref<Character>> { None }
    fn effect(&mut self, s: &mut Store, name: &str, at: [f64;3]);
    fn post_event(&mut self, s: &mut Store, event: &PostEvent);
    fn mobile_event(&mut self, s: &mut Store, event: &MobileEvent);
    fn battle_over(&mut self, s: &mut Store, loser: f64);
    /// Exposes the native object service for queries and property writes.
    /// Building health uses the same qualified property interface.
    ///
    /// ```compile_fail,E0599
    /// # use bfe_sim::{battle::owned_world::Services, gen::{F4Handle, Store}};
    /// fn destroy(world: &mut dyn Services, store: &mut Store, building: &F4Handle) {
    ///     world.set_rule_building_health(store, building, 0.0);
    /// }
    /// ```
    fn rule_objects(&mut self) -> Option<&mut dyn super::rules::objects::ObjectServices> { None }
    fn rule_events(&mut self) -> Option<&mut EventQueue> { None }
    /// One tick of the goal bots through the AI's callback loan.
    fn ai_goal_pass(&mut self, _: &mut Store, _: &mut crate::ai::goals::GoalController, _: &dyn crate::ai::goals::GoalTable, _: f64) {}
    fn ai_soldier_inputs(&mut self, _: &mut Store, _: &mut crate::ai::goals::SoldierInputs, _: f64) {}
    fn human_tail(&mut self, s: &mut Store, dt: f64, commands: &[Command], prepared: &mut Prepared);
    fn corpse_tail(&mut self, s: &mut Store);
}
#[derive(Default)]
pub struct Prepared {
    pub space_posts: Vec<(usize, Ref<crate::gen::Post>)>,
    pub enhanced: bool,
    pub local_character:Option<Ref<Character>>,
    pub registry: Registry,
    pub observations: Observations,
    pub pads: Pads,
    pub captures: Vec<Option<f64>>,
    pub hero_names: Vec<Option<StrId>>,
}
pub struct World<'a, S: Services> {
    pub prepared: &'a mut Prepared,
    pub services: &'a mut S,
    pub local: Option<Ref<Unit>>,
    pub classic: bool,
}
impl<S: Services> World<'_, S> {
    fn mounted(s: &Store, r: Option<Ref<Unit>>) -> bool {
        r.and_then(|r| s.unit.get(r)).and_then(|u| u.seat).is_some()
    }
    /// Battlefield observes what a Character controls, even when that is a
    /// stationary gun. The body remains the death target and keeps its flags.
    pub fn body(&mut self, s: &Store, r: Ref<Unit>) -> Body {
        let u = s.unit.get(r).expect("canonical battlefield body");
        let lease = u.seat.and_then(|r| s.seat_lease.get(r).filter(|l| !l.released).map(|l| (r,l.vehicle)));
        let mount = lease.and_then(|(r,_)| self.services.mount(s,r));
        let p = u.position();
        Body { removed:u.removed, alive:u.alive, combat_dead:u.combat.dead,
            place:mount.map_or([p.x,p.y,p.z],|m|m.position), vehicle:lease.and_then(|(_,v)|v),
            droid:self.services.piloted(s,r) }
    }
}
impl<S: Services> PostsWorld for World<'_, S> {
    fn space_posts(&self) -> &[(usize, Ref<crate::gen::Post>)] { &self.prepared.space_posts }
    fn capture_team(&mut self, team: f64) -> f64 {
        if team >= 0.0 && team.is_finite() && team.fract() == 0.0 {
            self.prepared.captures.get(team as usize).copied().flatten().unwrap_or(team)
        } else { team }
    }
    fn building_alive(&mut self, b: Ref<Building>) -> bool { self.services.building_alive(b) }
    fn pad(&mut self, s: &Store, slot: f64) -> Pad { self.prepared.pads.get(s,slot as usize).clone() }
    fn with_pad(&mut self, s: &mut Store, slot: f64, visit: &mut dyn FnMut(&mut Store,&Pad)) {
        let pad = self.prepared.pads.get(s,slot as usize); visit(s,pad);
    }
    fn vehicle_position(&mut self, s: &Store, r: Ref<Vehicle>) -> [f64;3] { s.vehicle.get(r).expect("canonical post hull").position }
    fn class_spawn_world(&mut self, s: &Store, r: Ref<MobilePost>) -> Vec<[f64;4]> {
        let mut into = Vec::new(); self.class_spawn_world_into(s,r,&mut into); into
    }
    fn class_spawn_world_into(&mut self, s: &Store, r: Ref<MobilePost>, into: &mut Vec<[f64;4]>) {
        super::fleet_posts::spawn_points(s,r,into,|from,direction,span,body| self.services.cast_spawn(from,direction,span,body));
    }
}
fn records_time(s: &Store, c: &Character, mission_waves: impl FnOnce() -> bool) -> bool {
    if !c.human { return true; }
    match c.unit {
        Some(body) => s.unit.get(body).is_some_and(|unit| !unit.removed),
        // A mission wave clears the character's unit until it deploys him.
        None if c.spawn.is_some() && mission_waves() => false,
        None => matches!(s.human_spawn.phase, crate::gen::HumanPhase::Alive | crate::gen::HumanPhase::Dying),
    }
}

impl<S: Services> RulesWorld for World<'_, S> {
    fn hero_claim(&mut self, team: usize) -> Option<Ref<Character>> {
        self.services.pending_hero_holder(team)
    }

    /// Whose end-of-match record tallies this tick: every bot, and a player
    /// from his spawn until his body is gone and his spawn screen opens. A
    /// player who joined like an online one (Instant Action's own player
    /// included) never moves the single-player spawn phase, so his body is
    /// the test.
    fn stats_active(&mut self, s: &Store, _: Ref<Character>, c: &Character, _: bool) -> bool {
        records_time(s, c, || self.services.rule_events().is_some_and(|events| events.mission_events()))
    }
    fn prepare_record(&mut self, s: &mut Store, r: Ref<Character>) { self.services.prepare_record(s,r); }
    fn relation(&mut self, a: f64, b: f64) -> f64 { self.services.relation(a,b) }
    fn unit_alive(&mut self, s: &Store, r: Ref<Unit>) -> bool { s.unit.get(r).is_some_and(|u|u.alive) }
    fn observe(&mut self, s: &Store, _: Ref<Character>, unit: Option<Ref<Unit>>) -> Option<Seen> {
        self.prepared.observations.observe(s,unit,self.services)
    }
    fn living(&mut self, s: &Store, team: f64) -> Option<f64> {
        self.classic.then(||s.spawning.teams.iter().find(|t|t.index == team).map(|t|t.living)).flatten()
    }
    fn owned_values(&mut self, s: &mut Store, team: f64) -> Vec<Option<f64>> {
        posts::owned(s,team,self).into_iter().map(|p|posts::value_bleed(s,p)).collect()
    }
    /// Rules count/sum in the same placed-then-mobile order as Posts.owned,
    /// without constructing that convenience method's result vector.
    fn owned_summary(&mut self, s: &mut Store, team: f64) -> (usize,f64) {
        mobile::refresh_all(s,self);
        let mut count = 0; let mut sum = 0.0;
        for &r in &s.command_posts.posts {
            let p = s.post.get(r).expect("placed post");
            if p.active && p.team == team { count += 1; sum += p.value_bleed.unwrap_or(10.0); }
        }
        for &r in &s.mobile_posts.posts {
            let p = s.mobile_post.get(r).expect("mobile post");
            if p.active && p.team == team { count += 1; sum += p.desc.value_bleed; }
        }
        (count,sum)
    }
    fn battle_over(&mut self, s: &mut Store, loser: f64) { self.services.battle_over(s,loser); }
    fn rule_objects(&mut self) -> Option<&mut dyn super::rules::objects::ObjectServices> { self.services.rule_objects() }
    fn rule_events(&mut self) -> Option<&mut EventQueue> { self.services.rule_events() }
    fn ai_goal_pass(&mut self, s: &mut Store, bots: &mut crate::ai::goals::GoalController, table: &dyn crate::ai::goals::GoalTable, dt: f64) {
        self.services.ai_goal_pass(s, bots, table, dt);
    }
    fn ai_soldier_inputs(&mut self, s: &mut Store, inputs: &mut crate::ai::goals::SoldierInputs, dt: f64) {
        self.services.ai_soldier_inputs(s, inputs, dt);
    }
}
impl<S: Services> SpawningWorld for World<'_, S> {
    fn unlimited_reinforcements(&mut self) -> bool { self.services.rule_events().is_some() }
    fn pending_hero_holder(&mut self, team: usize) -> Option<Ref<Character>> {
        self.services.pending_hero_holder(team)
    }
    fn avoids_hulls(&mut self) -> bool { self.services.rule_events().is_some() }
    fn droideka_class(&mut self, class: Option<StrId>) -> bool { self.services.droideka_class(class) }
    fn ship_duty(&mut self, r: Ref<Character>) -> Option<crate::ai::goals::ShipDuty> {
        self.services.ship_duties().then(|| crate::ai::goals::ship_duty(r.slot))
    }
    fn pilot_class(&mut self, class: StrId) -> bool { self.services.pilot_class(Some(class)) }
    fn settle_spawn(&mut self, at: [f64; 3]) -> [f64; 3] {
        if self.services.rule_events().is_some() { self.services.settle_spawn(at) } else { at }
    }
    fn shut_in(&mut self, at: [f64; 3]) -> bool {
        self.services.spawn_shut_in(at)
    }
    fn spawn_goal(&mut self, s: &Store, r: Ref<Character>) -> Option<[f64;3]> {
        if self.prepared.enhanced {spawning::objective_position(s,r,self)}else{None}
    }
    fn health(&mut self, s: &Store, r: Ref<Unit>) -> f64 { s.unit.get(r).map_or(0.0,|u|u.combat.health) }
    fn force_kill(&mut self, s: &mut Store, _: Ref<Character>, r: Ref<Unit>) { self.services.kill(s,r); }
    fn request_objective(&mut self, s: &mut Store, r: Ref<Character>) { super::fleet_posts::refresh_posts(s,&mut self.prepared.pads);self.services.request_objective(s,r); }
    fn republish(&mut self, s: &mut Store, r: Ref<Character>) { super::fleet_posts::refresh_posts(s,&mut self.prepared.pads);self.services.republish(s,r); }
    // A scripted (2005) battle never renames a character for its hero class: the screens show the
    // hero's name while a life is that hero, by its class, and its own name otherwise.
    fn hero_name(&mut self, class: StrId) -> Option<StrId> {
        if self.services.rule_events().is_some() { return None; }
        self.prepared.hero_names.get(class.0 as usize).copied().flatten()
    }
    fn spawn_unit(&mut self, s: &mut Store, r: Ref<Character>, class: Option<StrId>, post: SpawnPost, at: [f64;3], yaw: Option<f64>) -> Option<Ref<Unit>> {
        super::fleet_posts::refresh_posts(s,&mut self.prepared.pads);
        self.services.spawn(s,r,class,post,at,yaw)
    }
}
impl<S: Services> PhaseWorld for World<'_, S> {
    fn visit_members(&mut self, s: &mut Store, visit: &mut dyn FnMut(&mut Store,Member)) {
        let mounted = Self::mounted(s,self.local);
        self.prepared.registry.visit(s,self.local,mounted,self.services,visit);
    }
    fn flying(&mut self, s: &Store, out: &mut Vec<(Ref<Character>, [f64; 3], f64)>) { self.services.flying(s, out); }
    fn in_landing_region(&self, s: &Store, who: Ref<Character>, at: [f64; 3]) -> bool { self.services.in_landing_region(s, who, at) }
    fn flag_carriers(&mut self, s: &Store, carriers: &[Ref<Character>]) { self.services.flag_carriers(s, carriers); }
    fn building_attacker(&mut self, s: &Store, building: Ref<Building>) -> Option<Ref<Character>> {
        self.services.building_attacker(s,building)
    }
    fn award_capture(&mut self, s: &mut Store, post: Ref<crate::gen::Post>) {
        let mounted = Self::mounted(s,self.local); let mut seen = 0;
        self.prepared.registry.visit_with(s,self.local,mounted,self.services,&mut |s,services,m| {
            let at = three::Vector3::new(m.position[0],m.position[1],m.position[2]);
            if seen >= 64 || m.removed || !posts::contains(s.post.get(post).expect("capture post"),&at) { return; }
            seen += 1;
            if m.alive { services.point(s,m.character); }
        });
    }
    fn post_destroyed(&mut self, s: &mut Store, r: Option<Ref<Character>>, relation: f64) {
        if relation < 1.0 { self.services.point(s,r); }
    }
    fn vehicle_attacker(&mut self, s: &Store, r: Ref<Vehicle>) -> Option<Ref<Character>> { self.services.vehicle_attacker(s,r) }
    fn victims_into(&mut self, s: &Store, into: &mut Vec<Victim>) { Registry::victims(s,into); }
    fn victim_position(&mut self, s: &Store, victim: Victim) -> [f64;3] { victim.position_in(s) }
    fn kill_victim(&mut self, s: &mut Store, victim: Victim) {
        match victim { Victim::Unit{id,..}=>self.services.kill(s,id), Victim::Hull{id,..}=>self.services.set_hull_health(s,id,0.0) }
    }
    fn effect(&mut self, s: &mut Store, name: &str, at: [f64;3]) { self.services.effect(s,name,at); }
    fn post_event(&mut self, s: &mut Store, event: &PostEvent) { super::fleet_posts::refresh_posts(s,&mut self.prepared.pads);self.services.post_event(s,event); }
    fn mobile_event(&mut self, s: &mut Store, event: &MobileEvent) { self.services.mobile_event(s,event); }
}
impl<S: Services> BattlefieldWorld for World<'_, S> {
    fn body(&mut self, s: &Store, r: Ref<Unit>) -> Body { self.body(s,r) }
    fn space_crew_timer(&self, s: &Store, r: Ref<Unit>) -> Option<f64> { self.services.space_crew_timer(s, r) }
    fn vehicle(&mut self, s: &Store, r: Ref<Unit>) -> Option<Ref<Vehicle>> {
        s.unit.get(r).and_then(|u|u.seat).and_then(|r|s.seat_lease.get(r)).and_then(|l|l.vehicle)
    }
    fn combat_dead(&mut self, s: &Store, r: Ref<Unit>) -> bool { s.unit.get(r).expect("canonical body").combat.dead }
    fn kill(&mut self, s: &mut Store, r: Ref<Unit>) { self.services.kill(s,r); }
    fn kill_droid(&mut self, s: &mut Store, r: Ref<Unit>) { self.services.kill_droid(s,r); }
    fn wreck(&mut self, s: &mut Store, r: Ref<Vehicle>) { self.services.wreck(s,r); }
}
impl<S: Services> tail::World for World<'_, S> {
    fn human_tail(&mut self, s: &mut Store, dt: f64, commands: &[Command]) { self.services.human_tail(s,dt,commands,self.prepared); }
    fn corpse_tail(&mut self, s: &mut Store) { self.services.corpse_tail(s); }
}

/// The two tail schedulers and their retained buffers form one ownership span.
pub struct Owner {
    pub tail: tail::Tail,
    pub prepared: Prepared,
    pub local: Option<Ref<Unit>>,
    pub classic: bool,
}
impl Owner {
    pub fn new(s: &mut Store, battlefield: super::battlefield::Battlefield, local: Option<Ref<Unit>>, classic: bool,
        members: usize, victims: usize) -> Self {
        let posts = s.post.len(); let mobile = s.mobile_posts.posts.len();
        if classic { spawning::prepare_runtime(s,posts+mobile,s.battle.characters.len()); }
        s.command_posts.events.reserve(posts.saturating_sub(s.command_posts.events.len()));
        for &r in &s.command_posts.posts { s.post.get_mut(r).expect("prepared post").counts.reserve(s.battle.team_ids.len()); }
        Self {tail:tail::Tail::new(battlefield,members,posts,mobile,victims), prepared:Prepared::default(),local,classic}
    }
    pub fn step<S: Services>(&mut self, input: &crate::gen::F4TailInput, s: &mut Store,
        strings: &dyn for<'w> super::stats::ContextText<World<'w, S>>, commands: &[Command], services: &mut S,
        random: &mut dyn for<'w> spawning::ContextDraws<World<'w, S>>, gameplay: &mut dyn for<'w> spawning::ContextDraws<World<'w, S>>) {
        self.tail.step(input,s,strings,self.classic,|_,_|true,commands,
            &mut World {prepared:&mut self.prepared,services,local:self.local,classic:self.classic}, random,gameplay);
        services.changed_battle(s);
    }
}

impl<S: Services + super::stats::TextWorld> super::stats::TextWorld for World<'_, S> { fn text_nonempty(&self,id:StrId)->bool { self.services.text_nonempty(id) } }

impl<S: Services + spawning::RandomWorld> spawning::RandomWorld for World<'_, S> {
    fn random_next(&mut self, stream: u32) -> f64 { self.services.random_next(stream) }
}

#[cfg(test)]
mod record_tests {
    use super::*;
    use crate::battle::stats;
    use crate::store::Strings;

    #[test]
    fn a_waiting_player_does_not_borrow_another_players_spawn_phase() {
        let mut store = Store::default();
        store.human_spawn.phase = crate::gen::HumanPhase::Alive;
        let waiting = Character { human: true, spawn: Some(crate::gen::Spawn::default()), ..Default::default() };
        assert!(!records_time(&store, &waiting, || true));
        assert!(records_time(&store, &waiting, || false));
    }

    #[test]
    fn a_retained_body_earns_life_and_class_time_only_in_play() {
        let mut strings = Strings::default();
        let mut store = Store::default();
        let class = strings.intern_str("scout");
        let body = store.unit.insert(Unit { removed: true, dead: true, ..Default::default() });
        let mut player = Character { human: true, unit: Some(body), class_name: Some(class), team: 1., ..Default::default() };
        let advance = |store: &Store, player: &mut Character| {
            if records_time(store, player, || false) {
                stats::tick_character(1., player, &strings, None);
            }
        };
        advance(&store, &mut player);
        player.team = 2.;
        advance(&store, &mut player);
        for slot in &stats::record_of(&mut player).slots {
            assert_eq!((slot.life_best, slot.deaths), (0., 0.));
            assert!(slot.classes.is_empty());
        }
        let unit = store.unit.get_mut(body).unwrap();
        unit.removed = false;
        unit.dead = false;
        unit.alive = true;
        advance(&store, &mut player);
        let record = stats::record_of(&mut player);
        assert_eq!((record.slots[0].life_best, record.slots[1].life_best), (0., 1.));
        assert_eq!(record.slots[1].classes[0].time, 1.);
    }

    #[test]
    fn settle_runs_before_hull_clearance() {
        use crate::battle::{battlefield::Battlefield, observation::Mounts, registry::Targets, rules::events::EventQueue, spawning::{self, ContextDraws, Scratch}, stats::ContextText, world::SpawningWorld};
        use crate::gen::*;
        use three::Vector3;

        struct StubServices { events: EventQueue, spawned_at: Option<[f64; 3]> }
        impl Mounts for StubServices {
            fn mount(&mut self, _: &Store, _: Ref<SeatLease>) -> Option<crate::battle::observation::Mount> { None }
        }
        impl Targets for StubServices {
            fn member(&mut self, _: &Store, _: crate::gen::Member) -> crate::battle::world::Member { unreachable!() }
        }
        impl Services for StubServices {
            fn changed_battle(&mut self, _: &Store) {}
            fn building_alive(&mut self, _: Ref<Building>) -> bool { true }
            fn building_attacker(&mut self, _: &Store, _: Ref<Building>) -> Option<Ref<Character>> { None }
            fn vehicle_attacker(&mut self, _: &Store, _: Ref<Vehicle>) -> Option<Ref<Character>> { None }
            fn piloted(&mut self, _: &Store, _: Ref<Unit>) -> Option<[f64; 3]> { None }
            fn relation(&mut self, a: f64, b: f64) -> f64 { if a == b { 1.0 } else { -1.0 } }
            fn prepare_record(&mut self, _: &mut Store, _: Ref<Character>) {}
            fn point(&mut self, _: &mut Store, _: Option<Ref<Character>>) {}
            fn kill(&mut self, _: &mut Store, _: Ref<Unit>) {}
            fn kill_droid(&mut self, _: &mut Store, _: Ref<Unit>) {}
            fn wreck(&mut self, _: &mut Store, _: Ref<Vehicle>) {}
            fn set_hull_health(&mut self, _: &mut Store, _: Ref<Vehicle>, _: f64) {}
            fn settle_spawn(&mut self, at: [f64; 3]) -> [f64; 3] {
                if at[1] < 0.0 { [at[0], 1.89, at[2]] } else { at }
            }
            fn spawn(&mut self, s: &mut Store, _: Ref<Character>, _: Option<StrId>, _: SpawnPost, at: [f64; 3], _: Option<f64>) -> Option<Ref<Unit>> {
                self.spawned_at = Some(at);
                Some(s.unit.insert(Unit { alive: true, ..Default::default() }))
            }
            fn request_objective(&mut self, _: &mut Store, _: Ref<Character>) {}
            fn republish(&mut self, _: &mut Store, _: Ref<Character>) {}
            fn cast_spawn(&mut self, _: Vector3, _: Vector3, _: f64, _: Ref<Body>) -> Option<Vector3> { None }
            fn effect(&mut self, _: &mut Store, _: &str, _: [f64; 3]) {}
            fn post_event(&mut self, _: &mut Store, _: &PostEvent) {}
            fn mobile_event(&mut self, _: &mut Store, _: &MobileEvent) {}
            fn battle_over(&mut self, _: &mut Store, _: f64) {}
            fn rule_events(&mut self) -> Option<&mut EventQueue> { Some(&mut self.events) }
            fn human_tail(&mut self, _: &mut Store, _: f64, _: &[Command], _: &mut Prepared) {}
            fn corpse_tail(&mut self, _: &mut Store) {}
        }
        struct ZeroDraws;
        impl<W: ?Sized> ContextDraws<W> for ZeroDraws { fn next_in(&mut self, _: &mut W) -> f64 { 0.0 } }
        struct EmptyText;
        impl<W: ?Sized> ContextText<W> for EmptyText { fn nonempty_in(&self, _: &W, _: StrId) -> bool { true } }

        let mut store = Store::default();
        store.spawning.teams.resize_with(3, Default::default);
        let post = store.post.insert(Post {
            active: true, team: 1.0, position: [0.0, 1.89, 0.0],
            ai: Some(PostAi {
                spawn_path: Some(SpawnPath {
                    present: true,
                    points: vec![[0.0, -4.35, 0.0, 0.0], [20.0, 1.89, 0.0, 0.0]],
                }),
                ..PostAi::default()
            }),
            ..Post::default()
        });
        store.command_posts.posts.push(post);
        let mut matrix = [0.0; 16];
        for i in [0, 5, 10, 15] { matrix[i] = 1.0; }
        matrix[12] = 0.0; matrix[13] = 1.89; matrix[14] = 0.0;
        store.vehicle.insert(Vehicle { alive: true, matrix, center: [0.0, 1.0, 0.0], size: [8.0, 3.0, 9.0], ..Default::default() });
        let ch = store.character.insert(Character {
            team: 1.0,
            spawn: Some(Spawn { post: PostRef::Post(post), ..Default::default() }),
            ..Default::default()
        });
        let mut owner = Owner::new(&mut store, Battlefield::default(), None, true, 1, 1);
        let mut services = StubServices { events: EventQueue::new(8), spawned_at: None };
        let mut world = World { prepared: &mut owner.prepared, services: &mut services, local: None, classic: true };
        assert!(world.avoids_hulls());
        spawning::spawn_with_scratch(&mut store, ch, &EmptyText, &mut world, &mut ZeroDraws, &mut Scratch::default());
        assert_eq!(services.spawned_at, Some([20.0, 1.89, 0.0]), "settled point inside hull must be skipped for clear point");
    }
}
