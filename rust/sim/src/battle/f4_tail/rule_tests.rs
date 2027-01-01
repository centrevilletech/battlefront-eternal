//! Exercise the native rules slot with synthetic battle content.

use super::*;
use crate::battle::rules::{
    self,
    events::{Event, EventDriven, EventQueue, EventRules, ObjectHandle, RuleActions},
    END_SEQUENCE, GAME_OVER_DELAY,
};
use crate::store::Ref;
use bfe_family::GameFamily;

fn world() -> Box<Root> {
    let mut w = Root::new();
    let positions = w.collision.positions_new(0, 0);
    let tree = w.collision.tree_new(positions, 0, 0);
    let collision = w.collision.world_new(tree, -1, -1);
    w.fleet.collision = Some(crate::vehicles::native::Collision::new(collision as usize, None));
    f3::f3_init_in(&mut w, collision, f64::NAN, 0);
    w.sim.calls.result(2, |row, _| row.copy_from_slice(&[7.0, 0.0]));
    crate::combat::module::cmb_class_in(&mut w, 0);
    w.sim.calls.result(F3UnitItems::WORDS, |r, h| F3UnitItems::default().put(r, h));
    crate::units::f3_items::f3_unit_items_in(&mut w);
    w.sim.store.battle = rules::new_battle(Default::default(), 1.0, 2.0);
    w
}

fn soldier(w: &mut Root, team: f64) -> (Ref<Unit>, Ref<Character>) {
    let s = &mut w.sim.store;
    let character = s.character.insert(Character {
        index: s.battle.characters.len() as f64,
        team,
        ..Default::default()
    });
    let unit = s.unit.insert(Unit {
        alive: true, team, character: Some(character),
        soldier: UnitBody::Soldier(crate::units::class::soldier_body(&bfe_content::Value::Null, 100., 0., 0.)),
        combat: Combat { health: 100.0, max_health: 100.0, team, ..Default::default() },
        ..Default::default()
    });
    s.character.get_mut(character).unwrap().unit = Some(unit);
    s.battle.characters.push(character);
    s.units.list.push(Member::Unit(unit));
    let key = F3UnitKey::of(unit, s.unit.get(unit).unwrap());
    F3Adoption { key, ..Default::default() }.put(f3::command_row_in(&mut w.units), &mut Vec::new());
    assert_eq!(f3::f3_adopt_in(w), 1);
    (unit, character)
}

fn prepare_tail(w: &mut Root) {
    prepare_tail_with_boundary(w, BfConfig::default());
}

fn prepare_tail_with_boundary(w: &mut Root, boundary: BfConfig) {
    w.sim.calls.result(F4LiveSetup::WORDS, |row, heap| F4LiveSetup::default().put(row, heap));
    super::super::f4_live::f4_live_init_in(w);
    w.sim.calls.result(F4BattleSetup::WORDS, |row, heap| F4BattleSetup::default().put(row, heap));
    super::super::f4_core::f4_battle_init_in(w);
    let setup = F4TailSetup {
        boundary,
        registry_capacity: w.sim.store.units.list.len() as u32,
        ..Default::default()
    };
    w.sim.calls.result(F4TailSetup::WORDS, |row, heap| setup.put(row, heap));
    f4_tail_init_in(w);
    w.sim.calls.result(F4UnitClass::WORDS, |row, heap| {
        F4UnitClass { captures: true, ..Default::default() }.put(row, heap);
    });
    f4_tail_unit_class_in(w);
}

fn tick(w: &mut Root, dt: f64) {
    let input = F4TailInput { dt, server: true, ..Default::default() };
    let bank = super::super::f4_live::tail_input_bank_mut_in(w).unwrap();
    input.put(bank, &mut Vec::new());
    w.tick.running = true;
    f4_tail_in(w);
    w.tick.running = false;
}

fn damage(w: &mut Root, victim: Ref<Unit>, attacker: Attacker) {
    f3::with_services_in(w, |w, services| {
        crate::combat::live::ordered_damage_in(w, victim, 1000.0, attacker, services.unwrap());
    });
}

struct TeamDeathmatch {
    score_limit: u32,
}

impl EventRules for TeamDeathmatch {
    fn tick(&mut self, _: f64, events: &EventQueue, actions: &mut dyn RuleActions) {
        assert!(!events.overflowed());
        for event in events.events() {
            let Event::UnitKilled { killer: Some(_), killer_team: Some(team), relation, .. } = *event else {
                continue;
            };
            if relation < 0.0 {
                let score = actions.score(team).unwrap() + 1;
                assert!(actions.set_score(team, score));
                if score == self.score_limit {
                    assert!(actions.end_battle(team));
                    return;
                }
            }
        }
    }
}

#[test]
fn team_deathmatch_wins_by_enemy_kills_without_posts() {
    let mut w = world();
    let (shooter, _) = soldier(&mut w, 1.0);
    let (friendly, _) = soldier(&mut w, 1.0);
    let (enemy_one, _) = soldier(&mut w, 2.0);
    let (enemy_two, _) = soldier(&mut w, 2.0);
    let (environment, _) = soldier(&mut w, 2.0);
    prepare_tail(&mut w);
    let params = rules::ModeParameters { score_limit: Some(2), command_limit: 4, ..Default::default() };
    assert!(select_rules(&mut w, GameFamily::Swbf1, "conquest", Default::default(), Vec::new()).is_ok());
    assert!(select_rules(&mut w, GameFamily::Swbf2, "conquest", params, Vec::new()).is_err());
    assert!(select_rules(&mut w, GameFamily::Swbf1, "deathmatch", params, Vec::new()).is_err());
    w.register_rule_factory(|family, mode, parameters| {
        assert_eq!((family, mode), (GameFamily::Swbf2, "deathmatch"));
        Ok(Box::new(TeamDeathmatch { score_limit: parameters.score_limit.unwrap() }))
    });
    select_rules(&mut w, GameFamily::Swbf2, "deathmatch", params, Vec::new()).unwrap();

    damage(&mut w, enemy_one, Attacker::Unit(shooter));
    damage(&mut w, friendly, Attacker::Unit(shooter));
    damage(&mut w, environment, Attacker::Null);
    tick(&mut w, 1.0);
    assert!(!w.sim.store.battle.over);
    tick(&mut w, 1.0);
    assert!(!w.sim.store.battle.over);

    damage(&mut w, enemy_two, Attacker::Unit(shooter));
    assert!(!w.sim.store.battle.over);
    tick(&mut w, 1.0);
    assert!(w.sim.store.command_posts.posts.is_empty());
    assert_eq!(w.sim.store.battle.loser, Some(2.0));
    assert!(w.sim.store.battle.over);
    assert!(!w.sim.store.battle.game_over);

    tick(&mut w, GAME_OVER_DELAY);
    assert!(w.sim.store.battle.game_over);
    assert!(!w.sim.store.battle.finished);
    tick(&mut w, END_SEQUENCE);
    assert!(w.sim.store.battle.finished);
}

struct ObjectiveProbe {
    post: Ref<Post>,
    object: F4Handle,
    timer: StrId,
}

impl EventRules for ObjectiveProbe {
    fn tick(&mut self, _: f64, events: &EventQueue, actions: &mut dyn RuleActions) {
        assert!(!events.overflowed());
        if actions.score(1.0) == Some(0) {
            assert_eq!(events.events(), [Event::PostCaptured { post: self.post, team: 1.0 }]);
            let stale = F4Handle { life: self.object.life + 1.0, ..self.object.clone() };
            assert!(!actions.set_building_health(&stale, 0.0));
            assert!(actions.set_building_health(&self.object, 0.0));
            assert!(actions.start_timer(self.timer, 10.0));
            assert!(actions.start_timer(self.timer, 0.0));
            assert!(actions.set_score(1.0, 1));
        } else {
            assert_eq!(events.events(), [
                Event::ObjectKilled { object: ObjectHandle::Prop(self.object.clone()), killer: None },
                Event::TeamPointsChanged { team: 1.0, points: 1 },
                Event::TimerElapsed { timer: self.timer },
            ]);
            assert!(actions.end_battle(1.0));
        }
    }
}

fn prop(w: &mut Root, trap: bool) -> (Ref<Building>, F4Handle) {
    configured_prop(w, trap, |_| {})
}

fn configured_prop(w: &mut Root, trap: bool, configure: impl FnOnce(&mut F3BuildingSetup)) -> (Ref<Building>, F4Handle) {
    let building = Ref::<Building>::new(0, 1);
    let name = w.sim.strings.intern_str("test objective");
    let settings = PbSettings {
        max_health: 100.0,
        has_destroyed: true,
        matrix: three::Matrix4::default().elements,
        models: vec![None; 3],
        ..Default::default()
    };
    let mut object = F3BuildingSetup {
        target: RepairTarget::Building(building),
        key: name,
        settings: settings.clone(),
        trap: trap.then(|| F4TrapBirth {
            settings: TrSettings { max_health: 100.0, ..Default::default() },
            state: TrState { built: true, health: 100.0, ..Default::default() },
            ..Default::default()
        }),
        state: F3BuildingState { state: PbStateName::Built, health: 100.0, ..Default::default() },
        bodies: vec![None; 3],
        live: F4BuildingBirth {
            settings,
            state: PbStation {
                building: PbState { state: PbStateName::Built, health: 100.0, ..Default::default() },
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    configure(&mut object);
    w.sim.calls.result(F3BuildingSetup::WORDS, |row, heap| object.put(row, heap));
    crate::units::f3_props::f3_building_in(w);
    let object = crate::units::f3_props::owner_in(w, 0);
    (building, object)
}

#[test]
fn rules_see_capture_then_their_own_object_death_and_timer_on_the_next_tick() {
    let mut w = world();
    w.fleet.collision = Some(crate::vehicles::native::Collision::new(0, None));
    let (_, soldier) = soldier(&mut w, 1.0);
    let post = w.sim.store.post.insert(Post {
        active: true,
        capture_time: 1.0,
        neutralize_time: 1.0,
        capture: Some(Built { r#type: RegionType::Sphere, radius: 5.0, ..Default::default() }),
        ..Default::default()
    });
    w.sim.store.command_posts.posts.push(post);
    let (building, object) = prop(&mut w, false);
    let timer = w.sim.strings.intern_str("test timer");
    prepare_tail(&mut w);
    set_rules(&mut w, RuleSet::EventDriven(EventDriven::new(ObjectiveProbe { post, object, timer }, 4, 1))).unwrap();

    tick(&mut w, 1.0);
    assert!(!w.sim.store.battle.over);
    assert_eq!(w.sim.store.character.get(soldier).unwrap().captures, 1.0);
    assert!(!crate::units::f3_props::battle_building_in(&mut w, building).0);

    tick(&mut w, 1.0);
    assert_eq!(w.sim.store.battle.loser, Some(2.0));
}

#[test]
fn due_timer_survives_a_full_world_batch() {
    struct FinishOnTimer { tick: usize, timer: StrId }
    impl EventRules for FinishOnTimer {
        fn tick(&mut self, _: f64, events: &EventQueue, actions: &mut dyn RuleActions) {
            match self.tick {
                0 => assert!(actions.start_timer(self.timer, 0.0)),
                1 => {
                    assert!(events.overflowed());
                    assert!(matches!(events.events(), [Event::UnitKilled { .. }]));
                }
                2 => {
                    assert_eq!(events.events(), [Event::TimerElapsed { timer: self.timer }]);
                    assert!(actions.end_battle(1.0));
                }
                _ => panic!("timer did not end the battle"),
            }
            self.tick += 1;
        }
    }
    let mut w = world();
    let (victim, _) = soldier(&mut w, 2.0);
    prepare_tail(&mut w);
    let timer = w.sim.strings.intern_str("finish");
    set_rules(&mut w, RuleSet::EventDriven(EventDriven::new(FinishOnTimer { tick: 0, timer }, 1, 1))).unwrap();
    let RuleSet::EventDriven(mode) = &mut w.battle.tail.as_mut().unwrap().owner.tail.rules else { unreachable!() };
    mode.force_overflow(w.battle.rule_events.as_mut().unwrap(), 1);
    tick(&mut w, 1.0);
    damage(&mut w, victim, Attacker::Null);
    tick(&mut w, 1.0);
    assert!(!w.sim.store.battle.over);
    tick(&mut w, 1.0);
    assert_eq!(w.sim.store.battle.loser, Some(2.0));
}

#[test]
fn admission_reserves_for_the_whole_registry() {
    let mut w = world();
    let (killer, _) = soldier(&mut w, 1.0);
    let victims = [0; 3].map(|_| soldier(&mut w, 2.0).0);
    prepare_tail(&mut w);
    struct Count;
    impl EventRules for Count {
        fn tick(&mut self, _: f64, batch: &EventQueue, actions: &mut dyn RuleActions) {
            assert_eq!(batch.events().len(), 3);
            assert!(!batch.overflowed());
            assert!(actions.end_battle(1.0));
        }
    }
    set_rules(&mut w, RuleSet::EventDriven(EventDriven::new(Count, 1, 0))).unwrap();
    for victim in victims { damage(&mut w, victim, Attacker::Unit(killer)); }
    tick(&mut w, 1.0);
    assert_eq!(w.sim.store.battle.loser, Some(2.0));
}

use std::{cell::RefCell, rc::Rc};
struct Record(Rc<RefCell<Vec<Event>>>);
impl EventRules for Record {
    fn tick(&mut self, _: f64, events: &EventQueue, _: &mut dyn RuleActions) {
        self.0.borrow_mut().extend_from_slice(events.events());
    }
}

#[test]
fn placed_post_neutralisation_precedes_recapture() {
    let mut w = world();
    soldier(&mut w, 1.0);
    let post = w.sim.store.post.insert(Post {
        team: 2.0, active: true, capture_time: 1.0, neutralize_time: 1.0,
        capture: Some(Built { r#type: RegionType::Sphere, radius: 5.0, ..Default::default() }),
        ..Default::default()
    });
    w.sim.store.command_posts.posts.push(post);
    prepare_tail(&mut w);
    let events = Rc::new(RefCell::new(Vec::new()));
    set_rules(&mut w, RuleSet::EventDriven(EventDriven::new(Record(events.clone()), 4, 0))).unwrap();
    tick(&mut w, 1.0);
    assert_eq!(w.sim.store.post.get(post).unwrap().team, 0.0);
    assert_eq!(events.borrow().len(), 1);
    tick(&mut w, 1.0);
    tick(&mut w, 1.0);
    assert_eq!(events.borrow().as_slice(), [
        Event::PostNeutralized { post, from: 2.0 },
        Event::PostCaptured { post, team: 1.0 },
    ]);
}

fn record(w: &mut Root) -> Rc<RefCell<Vec<Event>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    set_rules(w, RuleSet::EventDriven(EventDriven::new(Record(events.clone()), 8, 0))).unwrap();
    events
}

fn unit_death(w: &Root, unit: Ref<Unit>, victim: Ref<Character>, killer: Option<Ref<Character>>, team: Option<f64>, relation: f64) -> Event {
    let body = w.sim.store.unit.get(unit).unwrap();
    Event::UnitKilled {
        unit: F3UnitKey::of(unit, body), victim: Some(victim), victim_team: body.team, killer, killer_team: team, relation,
    }
}

fn prepare_blast(w: &mut Root) {
    prepare_blast_hurting_owner(w, None);
}

/// A blast of 200 within 4 m (to nothing at 5 m), its class's HurtOwner as given (none: the key left out).
fn prepare_blast_hurting_owner(w: &mut Root, hurt_owner: Option<f64>) {
    let fields = ["Damage", "DamageRadiusInner", "DamageRadiusOuter", "HurtOwner"].map(|name| w.sim.strings.intern_str(name));
    let mut words = vec![7., 3., fields[0].0 as f64, 4., 200., fields[1].0 as f64, 4., 4., fields[2].0 as f64, 4., 5.];
    if let Some(value) = hurt_owner {
        words[1] = 4.;
        words.extend_from_slice(&[fields[3].0 as f64, 4., value]);
    }
    w.sim.calls.result(words.len(), |r, _| r.copy_from_slice(&words));
    crate::combat::module::cmb_explosion_in(w, 0);
    w.sim.calls.result(F3BlastBinding::WORDS, |r,h| F3BlastBinding::default().put(r,h));
    f3::f3_blast_binding_in(w);
}

/// The notices a tick wrote: (death records, bodies blown apart).
fn death_and_blow_apart_notices(w: &Root) -> (usize, usize) {
    use crate::gen::{F3BodyEvent, F3BodyNotice, EVENT_F3_BODY, EVENT_F3_DEATH};
    let words = w.sim.events.snapshot();
    let end = 1 + words[0] as usize;
    let (mut at, mut deaths, mut apart) = (1, 0, 0);
    while at + 2 <= end {
        let (code, length) = (words[at] as u32, words[at + 1] as usize);
        let record = &words[at + 2..at + 2 + length];
        if code == EVENT_F3_DEATH {
            deaths += 1;
        } else if code == EVENT_F3_BODY && record.len() >= F3BodyNotice::WORDS {
            let notice = F3BodyNotice::take(&record[..F3BodyNotice::WORDS], &record[F3BodyNotice::WORDS..]);
            if notice.event == F3BodyEvent::BlowApart {
                apart += 1;
            }
        }
        at += 2 + length;
    }
    (deaths, apart)
}

// The three quiet exits (a hero take and a change of unit at a post, both the game's quiet way off the field,
// and leaving to spectate) are no death: a body set to blow apart with a class explosion leaves whole, drops
// nothing, writes no death record and no kill, and the soldier beside it is
// unhurt. An ordinary death of the same body does all of it, so the setup is real.
#[test]
fn a_quiet_exit_drops_nothing_blows_nothing_apart_and_writes_no_death() {
    let run = |exit: Option<&str>| {
        let mut w = world();
        let (leaver, leaver_c) = soldier(&mut w, 1.0);
        let (near, _) = soldier(&mut w, 1.0);
        w.sim.store.unit.get_mut(leaver).unwrap().human = true;
        w.sim.store.character.get_mut(leaver_c).unwrap().human = true;
        prepare_blast(&mut w);
        w.sim.calls.result(F3ImpactRules::WORDS, |r, h| F3ImpactRules { friendly_fire: true }.put(r, h));
        f3::f3_impact_rules_in(&mut w);
        w.sim.calls.result(F3UnitItems::WORDS, |r, h| F3UnitItems { explosion: Some(0), ..Default::default() }.put(r, h));
        crate::units::f3_items::f3_unit_items_in(&mut w);
        let combat = &mut w.sim.store.unit.get_mut(leaver).unwrap().combat;
        combat.chunks = 1.0;
        combat.blow_apart = true;
        prepare_tail(&mut w);
        let events = record(&mut w);
        let (before, _) = death_and_blow_apart_notices(&w);
        match exit {
            Some("hero take") | Some("unit change") => rules::hero_award::leave_quietly(&mut w, leaver),
            Some(_) => {
                // Spectating ends the body the same way the voluntary respawn does, marked quiet.
                w.battle.quiet_exit = Some(leaver);
                f3::with_services_in(&mut w, |w, services| {
                    crate::combat::live::ordered_damage_in(w, leaver, f64::INFINITY, Attacker::Null, services.unwrap());
                });
                w.battle.quiet_exit = None;
            }
            None => damage(&mut w, leaver, Attacker::Null),
        }
        let (deaths, apart) = death_and_blow_apart_notices(&w);
        tick(&mut w, 1.0);
        let killed = events.borrow().iter().filter(|e| matches!(e, Event::UnitKilled { .. })).count();
        let left = w.sim.store.unit.get(leaver).unwrap();
        assert!(!left.alive, "{exit:?}: the body is gone");
        (deaths - before, apart, killed, w.sim.store.unit.get(near).unwrap().combat.health, ())
    };
    let (deaths, apart, killed, near, _) = run(None);
    assert!(deaths >= 1 && apart == 1 && killed >= 1 && near < 100.0, "an ordinary death: {deaths} {apart} {killed} {near}");
    // The body's drop is rolled after its death record, on the same path: no record, no drop.
    for exit in ["hero take", "unit change", "spectate"] {
        let (deaths, apart, killed, near, _) = run(Some(exit));
        assert_eq!((deaths, apart, killed), (0, 0, 0), "{exit}: no death record, no pieces, no kill");
        assert_eq!(near, 100.0, "{exit}: the soldier beside it is unhurt");
    }
}

#[test]
fn native_blast_chain_reports_nested_victim_before_its_source() {
    let mut w = world();
    let (source, sc) = soldier(&mut w, 1.0);
    let (victim, vc) = soldier(&mut w, 2.0);
    let (shooter, kc) = soldier(&mut w, 2.0);
    // The launch owner survives a change of team. Leave its body outside the blast.
    w.sim.store.unit.get_mut(shooter).unwrap().removed = true;
    w.sim.store.character.get_mut(kc).unwrap().team = 1.0;
    let owner = w.sim.store.owner_snapshot.insert(OwnerSnapshot { character: Some(kc), team: 2.0, ..Default::default() });
    prepare_blast(&mut w);
    w.sim.calls.result(F3UnitItems::WORDS, |r,h| F3UnitItems { explosion: Some(0), ..Default::default() }.put(r,h));
    crate::units::f3_items::f3_unit_items_in(&mut w);
    let combat = &mut w.sim.store.unit.get_mut(source).unwrap().combat;
    combat.chunks = 1.0;
    combat.blow_apart = true;
    prepare_tail(&mut w);
    let events = record(&mut w);
    damage(&mut w, source, Attacker::OwnerSnapshot(owner));
    damage(&mut w, source, Attacker::Null);
    damage(&mut w, victim, Attacker::Null);
    tick(&mut w, 1.0);
    assert_eq!(events.borrow().as_slice(), [
        unit_death(&w, victim, vc, Some(sc), Some(1.0), -1.0),
        unit_death(&w, source, sc, Some(kc), Some(2.0), -1.0),
    ]);
}

#[test]
fn own_blast_and_world_damage_each_deliver_one_death() {
    let mut w = world();
    let (source, sc) = soldier(&mut w, 1.0);
    let (other, oc) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(other).unwrap().removed = true;
    prepare_blast(&mut w);
    w.sim.calls.result(F3ImpactRules::WORDS, |r,h| F3ImpactRules { friendly_fire: true }.put(r,h));
    f3::f3_impact_rules_in(&mut w);
    prepare_tail(&mut w);
    let events = record(&mut w);
    for _ in 0..2 {
        f3::with_services_in(&mut w, |w, services| crate::combat::live::blast_in(w, crate::store::DefId(0), [0.;3], OrdnanceOwner::Unit(source), services));
        damage(&mut w, other, Attacker::Null);
    }
    tick(&mut w, 1.0);
    assert_eq!(events.borrow().as_slice(), [
        unit_death(&w, source, sc, Some(sc), Some(1.0), 1.0),
        unit_death(&w, other, oc, None, None, 0.0),
    ]);
}

/// The 2005 explosion class hurts the soldier who set it off unless it says HurtOwner 0: his own grenade,
/// rocket or mine can kill him, as in the original game.
#[test]
fn a_2005_blast_hurts_its_owner_unless_its_class_says_hurt_owner_0() {
    for hurt_owner in [None, Some(1.0)] {
        let mut w = world();
        w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
        let (source, _) = soldier(&mut w, 1.0);
        prepare_blast_hurting_owner(&mut w, hurt_owner);
        w.sim.calls.result(F3ImpactRules::WORDS, |r,h| F3ImpactRules { friendly_fire: true }.put(r,h));
        f3::f3_impact_rules_in(&mut w);
        prepare_tail(&mut w);
        f3::with_services_in(&mut w, |w, services| crate::combat::live::blast_in(w, crate::store::DefId(0), [0.;3], OrdnanceOwner::Unit(source), services));
        tick(&mut w, 1.0);
        let owner = w.sim.store.unit.get(source).unwrap();
        assert!(owner.combat.dead || owner.combat.health < 100.0, "HurtOwner {hurt_owner:?}: the owner is hurt by his own blast");
    }
}

#[test]
fn a_2005_blast_whose_class_says_hurt_owner_0_passes_over_its_owner_but_not_his_team_mates() {
    let mut w = world();
    w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
    let (source, _) = soldier(&mut w, 1.0);
    let (mate, mc) = soldier(&mut w, 1.0);
    prepare_blast_hurting_owner(&mut w, Some(0.0));
    w.sim.calls.result(F3ImpactRules::WORDS, |r,h| F3ImpactRules { friendly_fire: true }.put(r,h));
    f3::f3_impact_rules_in(&mut w);
    prepare_tail(&mut w);
    let events = record(&mut w);
    // Both stand at the blast: the owner is spared, friendly fire still kills his team mate.
    f3::with_services_in(&mut w, |w, services| crate::combat::live::blast_in(w, crate::store::DefId(0), [0.;3], OrdnanceOwner::Unit(source), services));
    tick(&mut w, 1.0);
    let owner = w.sim.store.unit.get(source).unwrap();
    assert!(owner.alive && owner.combat.health == 100.0, "the owner is not hurt by his own blast");
    let (_, sc) = (source, w.sim.store.unit.get(source).unwrap().character.unwrap());
    assert_eq!(events.borrow().as_slice(), [unit_death(&w, mate, mc, Some(sc), Some(1.0), 1.0)]);
}

#[test]
fn lost_objective_kills_its_region_once_in_the_post_phase() {
    let mut w = world();
    let (victim, vc) = soldier(&mut w, 2.0);
    let (building, object) = prop(&mut w, false);
    let post = w.sim.store.post.insert(Post {
        active: true, building: Some(building), team: 2.0,
        kill_region: crate::store::Nullable::Value(super::super::regions::region_desc(RegionType::Sphere, None, None, [5.,0.,0.])),
        ..Default::default()
    });
    w.sim.store.command_posts.posts.push(post);
    prepare_tail(&mut w);
    let events = record(&mut w);
    for _ in 0..2 {
        f3::with_services_in(&mut w, |w, services| {
            crate::units::f3_props::command_hit_in(w, 0, 250.0, Some(Attacker::Null), None, services.unwrap());
        });
        tick(&mut w, 1.0);
    }
    assert_eq!(events.borrow().as_slice(), [
        Event::ObjectKilled { object: ObjectHandle::Prop(object), killer: None },
        Event::PostLost { post, from: 2.0 },
        unit_death(&w, victim, vc, None, None, 0.0),
    ]);
}

#[test]
fn a_sprung_trap_does_not_repeat_its_lethal_hit() {
    let mut w = world();
    let (_, object) = prop(&mut w, true);
    prepare_tail(&mut w);
    let events = record(&mut w);
    for _ in 0..2 {
        f3::with_services_in(&mut w, |w, services| {
            crate::units::f3_props::command_hit_in(w, 0, 200.0, Some(Attacker::Null), None, services.unwrap());
        });
    }
    tick(&mut w, 1.0);
    assert_eq!(events.borrow().as_slice(), [Event::ObjectKilled { object: ObjectHandle::Prop(object), killer: None }]);
}

pub(in crate::battle) fn crewed_hull(w: &mut Root, rider: Ref<Unit>) -> Ref<Vehicle> {
    crewed_hull_with_rider(w,rider,false)
}
pub(in crate::battle) fn crewed_hull_with_rider(w: &mut Root, rider: Ref<Unit>, exposed: bool) -> Ref<Vehicle> {
    let vehicle = bare_hull(w, exposed, 1);
    let lease = w.sim.store.seat_lease.insert(SeatLease {
        vehicle: Some(vehicle), unit: Some(rider), team: 1.0, ..Default::default()
    });
    w.sim.store.unit.get_mut(rider).unwrap().seat = Some(lease);
    w.sim.store.vehicle.get_mut(vehicle).unwrap().seats[0].lease = Some(lease);
    crate::seats::hulls::lease_views(&mut w.sim.store, vehicle);
    vehicle
}
/// Team 2's hull of `seats` seats with nobody aboard, registered as the fleet registers one.
fn bare_hull(w: &mut Root, exposed: bool, seats: usize) -> Ref<Vehicle> {
    use crate::vehicles::module::{self as fleet, f2};
    let name = w.sim.strings.intern_str("carrier");
    let class = w.sim.strings.intern_str("{}");
    let pads = w.sim.strings.intern_str("[{}]");
    fleet::veh_class_in(w, name.0, class.0, 0.0);
    w.sim.store.vehicles.slots.push(SpawnSlot::default());
    f2::f2_init_in(w, pads.0, 0.0, 0.0);
    let vehicle = w.sim.store.vehicle.insert(Vehicle {
        name, alive: true, team: Some(2.0), health: 100.0, max_health: 100.0, target_generation: 1.0,
        pad_team: Some(2.0), seats: vec![VehicleSeat::default(); seats], seat_views: vec![SeatView::default(); seats],
        seat_leases: vec![SeatLeaseView::default(); seats], ..Default::default()
    });
    let pack = if exposed {
        r#"{"models":{"frame":{"parts":[],"bones":[{"name":"perch","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}},"collision":{"frame":{}},"classes":{"carrier":{"model":"frame","seats":[{"settings":{"PilotPosition":"perch","PilotAnimation":"sit"}}]}}}"#.to_string()
    } else {
        format!(r#"{{"models":{{"frame":{{"parts":[],"bones":[]}}}},"collision":{{"frame":{{}}}},"classes":{{"carrier":{{"model":"frame","seats":[{}]}}}}}}"#,
            vec!["{}"; seats].join(","))
    };
    let pack = pack.as_bytes();
    let bytes = fleet::veh_bytes_in(w, (pack.len().next_multiple_of(4)) as u32).unwrap();
    bytes[..pack.len()].copy_from_slice(pack);
    assert_eq!(fleet::veh_pack_in(w, pack.len() as u32, 0, 0, 0), 1);
    let (pose, _) = fleet::new_pose_in(w, "carrier").unwrap();
    let words = crate::vehicles::posing::pull_len(&pose) as u32;
    fleet::veh_input_in(w, words);
    assert_eq!(fleet::veh_pull_in(w, vehicle.slot, 1.0, words, 0), 1);
    f2::f2_register_in(w, vehicle.slot, vehicle.gen, 0);
    let id = w.sim.store.units.list.len() as u32;
    let member = Member::VehicleTarget(Ref::new(id, 0));
    w.sim.store.units.list.push(member);
    w.sim.calls.result(F3HullSetup::WORDS, |r,h| F3HullSetup { hull: vehicle, member: Some(member), ..Default::default() }.put(r,h));
    crate::units::f3_hulls::f3_hull_in(w);
    w.sim.calls.result(SeatHullFacts::WORDS, |r,h| SeatHullFacts {
        vehicle, weapons: vec![0.0; seats], turret_nodes: vec![false; seats], ..Default::default()
    }.put(r,h));
    f2::live_seats::f2_seats_adopt_in(w, 0);
    vehicle
}

#[test]
fn crew_death_precedes_hull_credit_and_mobile_post_loss() {
    let mut w = world();
    let (rider, rc) = soldier(&mut w, 1.0);
    let (shooter, kc) = soldier(&mut w, 2.0);
    let vehicle = crewed_hull(&mut w, rider);
    let mp = super::super::mobile::new_mobile_post(0., &mut w.sim.strings);
    let post = w.sim.store.mobile_post.insert(MobilePost {
        vehicle: Some(vehicle), life: Some(1.0), active: true, team: 2.0,
        reported: Reported { active: true, team: 2.0, vehicle: Some(vehicle), life: Some(1.0) }, ..mp
    });
    w.sim.store.mobile_posts.posts.push(post);
    prepare_tail(&mut w);
    state(&mut w.battle).owner.prepared.pads.adopt(0, PsPad {
        variants: vec![PsHull { vehicle, command: true, ..Default::default() }], ..Default::default()
    });
    let events = record(&mut w);
    tick(&mut w, 1.0);
    w.tick.running = true;
    for _ in 0..2 {
        f3::with_services_in(&mut w, |w, services| {
            crate::units::f3_hulls::mutate_in(w, vehicle, 200., Some(OrdnanceOwner::Unit(shooter)), services.unwrap());
        });
    }
    tick(&mut w, 1.0);
    tick(&mut w, 1.0);
    assert_eq!(events.borrow().as_slice(), [
        Event::MobilePostOwner { post, from: 2.0, to: 1.0 },
        unit_death(&w, rider, rc, Some(kc), Some(2.0), -1.0),
        Event::ObjectKilled { object: ObjectHandle::Vehicle { vehicle, life: 1.0 }, killer: Some(kc) },
        Event::MobilePostLost { post, from: 1.0 },
    ]);
}

#[test]
fn a_score_change_reaches_the_next_callback() {
    struct Score(bool);
    impl EventRules for Score {
        fn tick(&mut self, _: f64, batch: &EventQueue, actions: &mut dyn RuleActions) {
            if self.0 {
                assert_eq!(batch.events(), [Event::TeamPointsChanged { team: 2.0, points: 3 }]);
                assert!(actions.end_battle(2.0));
            } else {
                assert!(actions.set_score(2.0, 3));
                assert!(actions.set_score(2.0, 3));
            }
            self.0 = true;
        }
    }
    let mut w = world();
    prepare_tail(&mut w);
    set_rules(&mut w, RuleSet::EventDriven(EventDriven::new(Score(false), 4, 0))).unwrap();
    tick(&mut w, 1.0);
    tick(&mut w, 1.0);
    assert_eq!(w.sim.store.battle.loser, Some(1.0));
}

struct Callback<F>(F);

impl<F: FnMut(&EventQueue, &mut dyn RuleActions)> EventRules for Callback<F> {
    fn tick(&mut self, _: f64, batch: &EventQueue, actions: &mut dyn RuleActions) {
        (self.0)(batch, actions);
    }
}

fn callback(w: &mut Root, commands: usize, run: impl FnMut(&EventQueue, &mut dyn RuleActions) + 'static) {
    set_rules(w, RuleSet::EventDriven(EventDriven::new(Callback(run), commands, 0))).unwrap();
}

fn live_step(w: &mut Root, tick: f64) {
    use crate::battle::f4_live;
    F4LiveInput { dt: 1. / 60., tick }.put(f4_live::live_input_bank_mut_in(w).unwrap(), &mut Vec::new());
    w.tick.running = true;
    f4_live::f4_live_in(w);
}

#[test]
fn remove_region_removes_space_landing_region_and_mid_tick_toggles_report_limit() {
    let mut w = world();
    let json = bfe_content::json::parse(r#"{"regions":[{"name":"hangar_bay","type":"box","size":[20,10,20],"center":[0,0,0]}]}"#).unwrap();
    let bounds = crate::space::bounds::SpaceBounds::from_world_json(&json);
    let space = crate::space::SpaceBattlefield::from_parts(
        bounds,
        Default::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        0,
        0,
    );
    w.space = Some(Box::new(space));
    assert!(w.space_add_landing_region("hangar_bay").is_some());
    assert_eq!(w.space().unwrap().bounds.landing_zones.len(), 1);
    let map_json = bfe_content::json::parse(r#"{"scriptRegions":[
        {"name":"pit","type":"box","size":[5,5,5],"center":[0,0,0]},
        {"name":"pit","type":"box","size":[5,5,5],"center":[50,0,0]}]}"#).unwrap();
    w.fleet.map = Some(crate::vehicles::native::MapRules::from_json(&map_json, -110.0));
    prepare_tail(&mut w);
    callback(&mut w, 40, |_, actions| {
        assert_eq!(actions.script_death_region("hangar_bay", false), Ok(()));
        assert_eq!(actions.script_death_region("pit", true), Ok(()));
        // 32 calls (matching setup's 32-call cap) fill the table even when "pit" has 2 duplicate boxes;
        // the 33rd call must return LimitReached.
        for _ in 1..crate::vehicles::native::SCRIPTED_DEATH {
            assert_eq!(actions.script_death_region("pit", true), Ok(()));
        }
        assert_eq!(actions.script_death_region("pit", true), Err(crate::battle::rules::events::RuleError::LimitReached));
    });
    tick(&mut w, 1.0 / 60.0);
    assert_eq!(w.space().unwrap().bounds.landing_zones.len(), 0, "RemoveRegion must remove landing region");
    let map = w.fleet.map.as_ref().unwrap();
    assert!(map.in_death_region(&three::Vector3::new(0.0, 0.0, 0.0)));
    assert!(map.in_death_region(&three::Vector3::new(50.0, 0.0, 0.0)));
    assert_eq!(map.scripted_names.len(), crate::vehicles::native::SCRIPTED_DEATH);
    assert_eq!(map.scripted.len(), 2);
}

#[test]
fn space_battles_leave_script_death_and_damage_regions_inert() {
    use crate::vehicles::VehicleWorld;
    let mut w = world();
    let bounds = crate::space::bounds::SpaceBounds::from_world_json(&bfe_content::Value::Null);
    w.space = Some(Box::new(crate::space::SpaceBattlefield::from_parts(
        bounds, Default::default(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0, 0,
    )));
    let map_json = bfe_content::json::parse(r#"{
        "damageRegions":[{"name":"damageregion damagerate=1000 vehiclescale=200","type":"box","size":[50,50,50],"center":[0,0,0]}],
        "scriptRegions":[{"name":"deathregioncis","type":"box","size":[50,50,50],"center":[0,0,0]}],
        "scriptedDeath":["deathregioncis"]
    }"#).unwrap();
    w.fleet.map = Some(crate::vehicles::native::MapRules::from_json(&map_json, -110.0));
    let mut vw = crate::vehicles::module::JsWorld::new_in(&mut w, 0);
    let origin = three::Vector3::new(0.0, 0.0, 0.0);
    assert!(!vw.in_script_death_region(&origin), "Space battle craft must ignore script death regions");
    assert_eq!(vw.region_damage(0, &origin, 2.0), 0.0, "Space battle craft must ignore damage regions");
}

mod destruction;
mod host;
mod left_vehicle;
mod properties;
mod spawn_protection;
mod vehicle_side;

// The host's spawn protection stops combat hits only. A player's soldier, fresh in the battle,
// under ten seconds of protection (or none, to show the case bites).
fn spawned_player(seconds: u8) -> (Box<Root>, Ref<Unit>, Ref<Unit>) {
    let mut w = world();
    let (source, _) = soldier(&mut w, 1.0);
    let (victim, _) = soldier(&mut w, 2.0);
    w.sim.store.unit.get_mut(victim).unwrap().human = true;
    prepare_blast(&mut w);
    w.sim.calls.result(F3ImpactRules::WORDS, |r, h| F3ImpactRules { friendly_fire: true }.put(r, h));
    f3::f3_impact_rules_in(&mut w);
    prepare_tail(&mut w);
    f3::set_spawn_protection_in(&mut w.units, seconds);
    f3::note_spawn_in(&mut w.units, victim.slot);
    (w, source, victim)
}

fn killed(w: &Root, unit: Ref<Unit>) -> bool {
    w.sim.store.unit.get(unit).unwrap().combat.dead
}

fn is_protected(w: &Root, unit: Ref<Unit>) -> bool {
    f3::spawn_protected_in(&w.units, unit.slot, w.sim.store.unit.get(unit).unwrap())
}

// Every death the battle orders lands on a protected player: through
// `combat::live::ordered_damage_in` (the crew of a destroyed ground vehicle in live_seats, the
// death of a respawn, team or class change in native_human, leaving the battlefield in
// native_actions, the hero's timer in hero_health, the hero swap in hero_award, an animated prop
// in f4_live) and through the Respawn command's own death (players::commands::suicide, which
// step.rs's changes use).
#[test]
fn spawn_protection_lets_every_ordered_death_through() {
    let (mut w, _, victim) = spawned_player(10);
    assert!(is_protected(&w, victim), "victim must be spawn-protected before ordered death");
    damage(&mut w, victim, Attacker::Null);
    assert!(killed(&w, victim), "an ordered death lands on a protected player");
    let (mut w, _, victim) = spawned_player(10);
    assert!(is_protected(&w, victim), "victim must be spawn-protected before infinite ordered death");
    f3::with_services_in(&mut w, |w, services| {
        crate::combat::live::ordered_damage_in(w, victim, f64::INFINITY, Attacker::Null, services.unwrap());
    });
    assert!(killed(&w, victim), "an infinite ordered death lands on a protected player");
    let (mut w, _, victim) = spawned_player(10);
    assert!(is_protected(&w, victim), "victim must be spawn-protected before Respawn command");
    crate::players::commands::suicide(&mut w, victim);
    assert!(killed(&w, victim), "the Respawn command's death lands on a protected player");
}

// A blast touches a protected player's soldier not at all: no damage, no push and no roll to
// blow apart at a later death; with no protection the same blast hurts him.
#[test]
fn spawn_protection_keeps_a_blast_off_a_new_player_entirely() {
    for seconds in [0u8, 10] {
        let (mut w, source, victim) = spawned_player(seconds);
        assert_eq!(is_protected(&w, victim), seconds > 0);
        let before = w.sim.store.unit.get(victim).unwrap().clone();
        f3::with_services_in(&mut w, |w, services| crate::combat::live::blast_in(w, crate::store::DefId(0), [0.; 3], OrdnanceOwner::Unit(source), services));
        let after = w.sim.store.unit.get(victim).unwrap();
        if seconds == 0 {
            assert!(after.combat.health < before.combat.health || after.combat.dead, "the blast hurts an unprotected player");
        } else {
            assert_eq!((after.combat.health, after.combat.dead, after.combat.blow_apart), (before.combat.health, false, false));
            assert_eq!(after.velocity(), before.velocity(), "no push");
        }
    }
}

// The other hits stop and the other ordered deaths land: a Space weapon's hit on a soldier and a
// power's burn or poison (both through burn_damage_in as hits) take nothing from a protected
// player, while a craft's crew dying with it (kill_occupant, ordered, f64::MAX) does die.
#[test]
fn spawn_protection_stops_space_and_power_hits_but_not_a_crews_death() {
    use crate::combat::world::DamageKind;
    let hurt = |seconds: u8, amount: f64, kind: DamageKind| {
        let (mut w, source, victim) = spawned_player(seconds);
        assert_eq!(is_protected(&w, victim), seconds > 0);
        f3::with_services_in(&mut w, |w, services| {
            crate::combat::live::burn_damage_in(w, victim, amount, Attacker::Unit(source), services, kind);
        });
        let u = w.sim.store.unit.get(victim).unwrap();
        (u.combat.health, u.combat.dead)
    };
    assert_eq!(hurt(10, 30.0, DamageKind::Hit), (100.0, false), "a hit on a protected player counts for nothing");
    assert_eq!(hurt(0, 30.0, DamageKind::Hit), (70.0, false), "the same hit on an unprotected player counts");
    assert!(hurt(10, f64::MAX, DamageKind::Ordered).1, "a crew's death with its craft lands on a protected player");
}
