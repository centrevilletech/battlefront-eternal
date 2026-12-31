//! Game's synchronous body and AI lifecycle operations around the native
//! battle tail. Only AI planning remains foreign; bodies and score rules do
//! not return through the former spawning or death adapters.
use crate::world::owner::World as Root;
use super::{f4_core, f4_factory, f4_live::with_store_in, native_actions::Lifecycle};
use super::rules::events::Event;
use crate::{
    gen::*,
    store::{Ref, StrId},
    units::f3::{self, WorldServices},
};

pub struct Native {
    pub local: Option<Ref<Unit>>,
    pub character: Option<Ref<Character>>,
    /// A change of unit at a post: the human's new body stands exactly here (feet), not on a spawn point's ground.
    pub exact: Option<[f64; 3]>,
}
/// The AI reads the rows changed before its hook. The callback may submit a
/// qualified objective or controller command, but never reimports the tables.
pub(crate) fn hook(w: &mut Root, input: F4AIHook,mut services:WorldServices<'_>) {
    super::f4_tail::refresh_mobile_views_in(w);
    let native=if let Some(ai)=services.ai.as_deref_mut() {
        ai.lifecycle_in(w,&input,services.recon,services.queries);true
    }else{false};
    if native || crate::world::deferred_in(&w.tick) {
        // Native authority finishes synchronously. The outer boundary later
        // delivers presentation notices without reentering an AI decision.
        if matches!(input.op,F4AIHookOp::Post|F4AIHookOp::Mobile|F4AIHookOp::Over|F4AIHookOp::Retarget|F4AIHookOp::Rejected) {
            AiNotice {hook:input}.emit(&mut w.sim.events);
        }
        return;
    }
    f4_core::mark_tail_in(&mut w.battle, &w.sim.store);
    f3::foreign_barrier_in(w);
    super::f4_live::count_hook(&mut w.battle);
    import_f4_aihook(&input);
}
pub(crate) fn request(w: &mut Root, character: Ref<Character>,services:WorldServices<'_>) {
    let character_handle = f4_core::character_handle_in(&mut w.battle, character);
    hook(w, F4AIHook {
                op: F4AIHookOp::RequestObjective,
                character_handle,
        ..Default::default()
    },services);
}
impl Native {
    fn deploy(
        &mut self, w:&mut Root,
        character: Ref<Character>,
        class: Option<StrId>,
        post: Option<SpawnPost>,
        point: [f64; 4],
        mut services: WorldServices<'_>,
    ) -> Option<Ref<Unit>> {
        let [x, y, z, yaw] = point;
        let at = [x, y, z];
        let class = class?;
        let human = w.sim
            .store
            .character
            .get(character)
            .expect("spawning Character")
            .human;
        let local = human && self.character == Some(character);
        let name = post.map(|post| match post {
            SpawnPost::Post(r) => w.sim.store.post.get(r).unwrap().name,
            SpawnPost::MobilePost(r) => w.sim.store.mobile_post.get(r).unwrap().name,
        });
        let unit = if human {
            f4_factory::player(w,
                &F4PlayerRequest {
                    character: Some(character),
                    body: if local { self.local } else { None },
                    class_name: class,
                    post: name,
                    position: at,
                    yaw,
                    local,
                },
                services.reborrow(),
            )?
        } else {
            let unit = f4_factory::acquire(w,class, services.reborrow())?;
            f3::spawn_native_in(w, unit, character, at, yaw, services.reborrow());
            unit
        };
        if let Some(feet) = self.exact.filter(|_| human) {
            f3::place_exactly_in(w, unit, feet);
        }
        let class = w.sim.store.unit.get(unit).unwrap().class_name;
        let c = w.sim.store.character.get_mut(character).unwrap();
        c.unit = Some(unit);
        c.class_name = Some(class);
        w.sim.store.unit.get_mut(unit).unwrap().character = Some(character);
        if human {
            super::f4_connections::mission::spawned(w, character, unit, class, name);
        }
        f4_core::mark_character_in(&mut w.battle, character);
        let u = w.sim.store.unit.get(unit).unwrap();
        let p = u.position();
        let key = F3UnitKey::of(unit, u);
        F4SpawnNotice {
            key,
            unit,
            character: Some(character),
            class_name: class,
            post: name,
            team: u.team,
            position: [p.x, p.y, p.z],
            local,
        }
        .emit(&mut w.sim.events);
        if local {
            let team = w.sim.store.battle.own;
            if super::human::spawned_frame(&mut w.sim.store.human_spawn, class, name) {
                HsEvent::from(super::human::Event::Spawned {
                    team,
                    class_name: class,
                    post: name,
                })
                .emit(&mut w.sim.events);
            }
        } else if !human {
            let character_handle = f4_core::character_handle_in(&mut w.battle, character);
            hook(w, F4AIHook {
                op: F4AIHookOp::Spawned,
                character_handle,
                ..Default::default()
            },services.reborrow());
        }
        Some(unit)
    }
}

impl Lifecycle for Native {
    fn spawn(&mut self, w: &mut Root, who: Ref<Character>, class: Option<StrId>, post: SpawnPost,
        at: [f64; 3], yaw: Option<f64>, services: WorldServices<'_>) -> Option<Ref<Unit>> {
        let [x, y, z] = at;
        self.deploy(w, who, class, Some(post), [x, y, z, yaw.unwrap_or(0.0)], services)
    }
    fn spawn_scripted(&mut self, w: &mut Root, who: Ref<Character>, point: [f64; 4],
        pick: Option<super::rules::events::ScriptClass>, mut services: WorldServices<'_>) -> Option<Ref<Unit>> {
        use super::rules::events::ScriptClass;
        use crate::store::Nullable;
        let team = super::rules::events::queued_for_script(&w.sim.store, who).ok()?;
        let c = w.sim.store.character.get(who)?;
        let human = c.human;
        let roster = w.sim.store.spawning.teams.get(team)?;
        let (class, index, hero) = match pick {
            Some(ScriptClass::Ordinary(i)) => {
                let k = roster.classes.get(i).filter(|k| !k.hero)?;
                (k.name, Nullable::Value(i as f64), false)
            }
            Some(ScriptClass::Hero(name)) if w.battle.ai_heroes => (name, Nullable::Null, true),
            Some(ScriptClass::Hero(_)) => return None,
            None => {
                let class = c.class_name?;
                let k = roster.classes.iter().find(|k| k.name == class)?;
                if k.hero { return None; }
                (class, c.class_index, false)
            }
        };
        // The native spawn reads hero status before publishing the body.
        // Leave the old class and reservation intact if cold stock ran out.
        let previous = (c.class_name, c.class_index, c.hero);
        let c = w.sim.store.character.get_mut(who)?;
        (c.class_name, c.class_index, c.hero) = (Some(class), index, Some(hero));
        let Some(unit) = self.deploy(w, who, Some(class), None, point, services.reborrow()) else {
            let c = w.sim.store.character.get_mut(who)?;
            (c.class_name, c.class_index, c.hero) = previous;
            return None;
        };
        // The path replaces a queued post. Release that reservation exactly once.
        super::spawning::change_post(&mut w.sim.store, who, None);
        let spawn = w.sim.store.character.get_mut(who).unwrap().spawn.as_mut().unwrap();
        spawn.ready = false;
        // As after a wave: the one a player waited for is spent.
        if human { spawn.wave = Some(0.); }
        if !hero { w.sim.store.spawning.teams[team].living += 1.; }
        if !human { self.republish(w, who, services); }
        Some(unit)
    }
    fn request_objective(&mut self, w:&mut Root, character: Ref<Character>,services:WorldServices<'_>) {
        request(w, character,services);
    }
    fn republish(&mut self, w:&mut Root, character: Ref<Character>,services:WorldServices<'_>) {
        let character_handle = f4_core::character_handle_in(&mut w.battle, character);
        hook(w, F4AIHook {
                op: F4AIHookOp::Republish,
                character_handle,
            ..Default::default()
        },services);
    }
    fn post_event(&mut self, w:&mut Root, event: &PostEvent,services:WorldServices<'_>) {
        hook(w, F4AIHook {
            op: F4AIHookOp::Post,
            post: Some(event.clone()),
            ..Default::default()
        },services);
    }
    fn mobile_event(&mut self, w:&mut Root, event: &super::mobile::MobileEvent,services:WorldServices<'_>) {
        hook(w, F4AIHook {
            op: F4AIHookOp::Mobile,
            mobile: Some(match *event {
                super::mobile::MobileEvent::Lost {
                    post,
                    vehicle,
                    from,
                } => PsMobileEvent {
                    kind: PsMobileEventKind::Lost,
                    post,
                    vehicle,
                    from,
                    to: None,
                },
                super::mobile::MobileEvent::Owner { post, from, to } => PsMobileEvent {
                    kind: PsMobileEventKind::Owner,
                    post,
                    vehicle: None,
                    from,
                    to: Some(to),
                },
            }),
            ..Default::default()
        },services);
    }
    fn battle_over(&mut self, w:&mut Root, loser: f64,services:WorldServices<'_>) {
        hook(w, F4AIHook {
            op: F4AIHookOp::Over,
            number: loser,
            ..Default::default()
        },services);
    }
}
/// A death only needs objective invalidation from SpawningWorld. It must not
/// borrow the tail's observation buffers while a kill region or spawn pass
/// already owns them.
struct Death<'w, 'a> { w: &'w mut Root,services:WorldServices<'a>}
impl super::world::PostsWorld for Death<'_, '_> {
    fn capture_team(&mut self, team: f64) -> f64 {
        team
    }
    fn building_alive(&mut self, _: Ref<Building>) -> bool {
        unreachable!("death query")
    }
    fn pad(&mut self, _: &Store, _: f64) -> super::mobile::Pad {
        unreachable!("death query")
    }
    fn vehicle_position(&mut self, _: &Store, _: Ref<Vehicle>) -> [f64; 3] {
        unreachable!("death query")
    }
    fn class_spawn_world(&mut self, _: &Store, _: Ref<MobilePost>) -> Vec<[f64; 4]> {
        unreachable!("death query")
    }
}
impl super::world::SpawningWorld for Death<'_, '_> {
    fn spawn_goal(&mut self, _: &Store, _: Ref<Character>) -> Option<[f64; 3]> {
        unreachable!("death query")
    }
    fn health(&mut self, _: &Store, _: Ref<Unit>) -> f64 {
        unreachable!("death query")
    }
    fn force_kill(&mut self, _: &mut Store, _: Ref<Character>, _: Ref<Unit>) {
        unreachable!("death query")
    }
    fn request_objective(&mut self, s: &mut Store, r: Ref<Character>) {
        with_store_in(self.w, s, |w| request(w, r,self.services.reborrow()));
    }
    fn republish(&mut self, _: &mut Store, _: Ref<Character>) {
        unreachable!("death query")
    }
    fn hero_name(&mut self, _: StrId) -> Option<StrId> {
        unreachable!("death query")
    }
    fn spawn_unit(
        &mut self,
        _: &mut Store,
        _: Ref<Character>,
        _: Option<StrId>,
        _: SpawnPost,
        _: [f64; 3],
        _: Option<f64>,
    ) -> Option<Ref<Unit>> {
        unreachable!("death query")
    }
}
/// UnitFactory.onDeath's Character work precedes item-drop RNG. Local death
/// retains its original credit-before-ticket order; factory bodies spend first.
pub(crate) fn died(w: &mut Root,
    unit: Ref<Unit>,
    killer: Option<Ref<Character>>,
    relation: f64,
    classic: bool,
    local: Option<Ref<Unit>>,
    mut services:WorldServices<'_>,
) -> Option<Ref<Controller>> {
    let u = w.sim.store.unit.get(unit).expect("dead native body");
    let character = u.character;
    let team = u.team;
    let mut mission_killer = None;
    let mut mission_victim = None;
    let mut killing_hit = None;
    // A player going to spectate in Instant Action leaves the battle: no death event, death,
    // reinforcement or credit is recorded for that body.
    let quiet = w.battle.quiet_exit == Some(unit);
    if let Some(queue) = w.battle.rule_events.as_mut().filter(|_| !quiet) {
        let s = &w.sim.store;
        let killer_team = match u.combat.last_attacker {
            Attacker::OwnerSnapshot(r) => s.owner_snapshot.get(r).map(|owner| owner.team),
            _ => killer.and_then(|r| s.character.get(r)).map(|c| c.team),
        };
        if queue.mission_events() {
            if let Some(victim) = character.and_then(|r| s.character.get(r).map(|c| (r,c))) {
                use super::rules::awards::Credit;
                let credit = Credit::capture(s, local, u.combat.last_attacker).or_else(|| {
                    let r = killer?;
                    let c = s.character.get(r)?;
                    Some(Credit { character: Some(r), team: killer_team? as i32, human: c.human })
                });
                use crate::units::infantry::contact::{identity, DeathRecord};
                let life = identity(unit, u);
                let strike = w.units.infantry.as_ref().and_then(|i| i.strike).filter(|s| s.target == life);
                killing_hit = strike.map(|s| (s.weapon, s.critical));
                let credit = strike.and_then(|hit| hit.credit).or(credit);
                let credited_life = credit.and_then(|c| c.character).and_then(|r| s.character.get(r)?.unit)
                    .and_then(|r| s.unit.get(r).map(|body| identity(r, body)));
                let death = DeathRecord {
                    tick: f3::tick_in(&w.units) as u32, victim: life, victim_team: team as i32,
                    killer: strike.map_or(credited_life, |s| s.source.or(credited_life)),
                    killer_team: credit.map(|c| c.team), cause: strike.map(|s| s.cause), weapon: strike.and_then(|s| s.weapon),
                    reflected: strike.is_some_and(|s| s.reflected),
                };
                mission_killer = credit;
                mission_victim = Some((victim.0, victim.1.human));
                queue.push(Event::MissionSoldierKilled { victim: victim.0, victim_team: team as i32,
                    human: victim.1.human, hero: victim.1.hero == Some(true), credit, death });
            }
        } else {
        queue.push(Event::UnitKilled {
            unit: F3UnitKey::of(unit, u),
            victim: character,
            victim_team: team,
            killer,
            killer_team,
            relation,
        });
        }
    }
    if let Some(credit)=mission_killer { super::rules::hero_health::credited_kill(w,credit,team as i32); }
    if let (Some(credit), Some((victim, human))) = (mission_killer, mission_victim) {
        super::rules::hero_award::credited_kill(w, credit, victim, human, team as i32);
        super::rules::awards::credit_soldier_medal(w, credit, team as i32, killing_hit);
    }
    if let Some(r) = character {
        let c = w.sim.store.character.get_mut(r).unwrap();
        c.died_at = Some(f3::tick_in(&w.units) / 60.0);
        if c.unit == Some(unit) {
            c.unit = None;
        }
        f4_core::mark_character_in(&mut w.battle, r);
    }
    let credit = |w: &mut Root| if !quiet { f4_core::credit(w, character, killer, relation) };
    let spend_on_death = w.battle.death_tickets == super::rules::DeathTickets::Conquest && !quiet;
    let mut spend = |w: &mut Root| {
        if let Some(r) = character.filter(|_| classic) {
            let mut shell = Store::default();
            std::mem::swap(&mut shell, &mut w.sim.store);
            super::spawning::on_death_with_tickets(&mut shell, r, &mut Death {w, services:services.reborrow()}, spend_on_death);
            std::mem::swap(&mut shell, &mut w.sim.store);
            // A script-selected hero outside the roster has no native
            // award holder to release it. Keep the class for death callbacks
            // and the kill feed. Wave preparation will pick a regular class.
            if w.has_mission() {
                let c = w.sim.store.character.get_mut(r).unwrap();
                if !c.human && c.hero == Some(true) && matches!(c.class_index, crate::store::Nullable::Null) {
                    c.hero = Some(false);
                }
            }
            let character_handle = f4_core::character_handle_in(&mut w.battle, r);
            hook(w, F4AIHook {
                op: F4AIHookOp::Died,
                character_handle,
                ..Default::default()
            },services.reborrow());
        } else if spend_on_death {
            super::rules::spend(&mut w.sim.store.battle, team, 1.0);
        }
    };
    if local == Some(unit) {
        credit(w);
        spend(w);
    } else {
        spend(w);
        credit(w);
    }
    f4_core::changed_battle(&mut w.battle);
    if local == Some(unit) {
        let class = super::human::died_frame(&mut w.sim.store.human_spawn);
        HsEvent::from(super::human::Event::PlayerDied {
            team: w.sim.store.battle.own,
            class_name: class,
        })
        .emit(&mut w.sim.events);
    }
    w.sim.store.unit.get(unit).unwrap().controller
}
