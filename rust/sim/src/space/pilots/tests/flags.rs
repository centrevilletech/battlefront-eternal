//! A space flag battle on invented ground: one neutral flag between the two
//! armies' areas, and craft with bots at the controls in flight round it.

use super::*;
use crate::ai::goals::{GoalSlots, GoalTable, StoredArg};
use crate::battle::ctf::{Ctf, FlagHome, Seat, Walker, PICKUP_REACH};
use crate::battle::rules::events::{Event, EventQueue, EventRules, FlagChange, RuleActions};
use crate::battle::script::state::{MapMarker, MarkerOn};
use crate::gen::{AiCapacity, AiColdSettings, Character, RegionDesc, RegionType};
use crate::space::pilots::flags::{delivery, Errand};

const FLAG: [f64; 3] = [60.0, 330.0, 420.0];
/// The areas armies 1 and 2 take the flag to.
const AREAS: [[f64; 3]; 2] = [[-500.0, 300.0, 0.0], [500.0, 300.0, 0.0]];

/// Rules that only give the bots their goals.
struct Rules(GoalSlots);

impl EventRules for Rules {
    fn tick(&mut self, _: f64, _: &EventQueue, _: &mut dyn RuleActions) {}
    fn ai_goals(&self) -> Option<&dyn GoalTable> {
        Some(&self.0)
    }
}

fn ground(flag: [f64; 3], areas: [[f64; 3]; 2]) -> Ctf {
    let area = |at: [f64; 3]| RegionDesc { r#type: RegionType::Sphere, matrix: None, center: Some(at.to_vec()), size: vec![40.0, 0.0, 0.0] };
    let mut ctf = Ctf::new(
        vec![("west".into(), area(areas[0])), ("east".into(), area(areas[1]))],
        vec![FlagHome { name: "pennant".into(), home: flag, ..Default::default() }],
    );
    ctf.space = true;
    ctf
}

fn offense(goals: &mut GoalSlots, army: u8, area: &str) {
    let name = |n: &str| StoredArg::Name(Box::from(n.as_bytes()));
    goals.add(army, b"CTFOffense", 1.0, name(area), name("pennant")).expect("a flag offense");
}

/// A battle for the flag: craft (army, position) 300 m above where they stood,
/// heading +Z at 47 m/s, each with its own pilot, craft `person`'s a human.
fn flag_battle(craft: &[(i32, [f64; 3])], person: Option<usize>, walls: &[([f64; 3], [f64; 3])], enhanced: bool, ctf: Ctf) -> (Box<World>, Vec<F3UnitKey>) {
    let gun = SpaceWeaponSpec { velocity: 900.0, shot_delay: 0.12, rounds_per_clip: 20, max_damage: 1.0, ..weapon(0, true, false, 0.0, 870.0) };
    let profile = SpaceFlightProfile { weapons: vec![gun], ..fighter_profile() };
    let fleet: Vec<(usize, i32, [f64; 3])> = craft.iter().map(|&(army, at)| (0, army, at)).collect();
    let crew: Vec<(i32, [f64; 3])> = craft.iter().map(|&(army, at)| (army, [at[0] + 4.0, at[1], at[2]])).collect();
    let (mut w, pilots) = scene(vec![profile], &fleet, &crew, walls, |_, _| Vec::new());
    for (i, key) in pilots.iter().enumerate() {
        let human = person == Some(i);
        let character = w.sim.store.character.insert(Character { team: f64::from(craft[i].0), human, unit: Some(key.reference()), ..Default::default() });
        let unit = w.sim.store.unit.get_mut(key.reference()).unwrap();
        unit.character = Some(character);
        if human {
            unit.human = true;
            unit.controller = None;
        }
        aloft(&mut w, key, i, PilotPhase::Fight);
        if human {
            // No bot flies a person's craft.
            w.space_mut().unwrap().pilots.bots[key.reference().slot as usize] = Bot::default();
        }
    }
    let settings = AiColdSettings { enhanced, capacity: AiCapacity { scopes: 2, ..Default::default() }, ..Default::default() };
    w.ai.begin_swbf2(crate::ai::nav::Nav::empty(Default::default()), &settings, &mut w.sim.strings, Default::default());
    w.battle.map_goal_regions = Some(Default::default());
    w.register_goal_rule_factory(|_, _, _, handles| {
        let mut goals = GoalSlots::with_handles(handles);
        offense(&mut goals, 1, "west");
        offense(&mut goals, 2, "east");
        Ok(Box::new(Rules(goals)))
    });
    let parameters = crate::battle::rules::ModeParameters { command_limit: 16, timer_limit: 1, ..Default::default() };
    crate::battle::f4_tail::select_rules_with_ctf(&mut w, bfe_family::GameFamily::Swbf2, "flags", parameters, Vec::new(), Some(Box::new(ctf)))
        .expect("the flag rules install");
    assert_eq!(crate::space::pilots::enhanced(&w), enhanced);
    (w, pilots)
}

fn flags(w: &World) -> &Ctf {
    w.event_rules().unwrap().ctf().unwrap()
}

fn flags_mut(w: &mut World) -> &mut Ctf {
    w.event_rules_mut().unwrap().ctf_mut().unwrap()
}

fn character(w: &World, key: &F3UnitKey) -> Ref<Character> {
    w.sim.store.unit.get(key.reference()).unwrap().character.unwrap()
}

/// Army 1's and army 2's flag errands after one more tick of the pilots.
fn errands(w: &mut World) -> [Option<Errand>; 2] {
    run(w, 1);
    w.space().unwrap().pilots.errands
}

/// One tick of the battle: the pilots, their craft, then the flags, which see
/// each pilot where his craft's bounding sphere is, as the battle's own flag
/// step sees him.
fn tick(w: &mut World) -> Vec<Event> {
    run(w, 1);
    assert!(w.space_step_tick(SPACE_FIXED_DT));
    let space = w.space().unwrap();
    let walkers: Vec<Walker> = space
        .fighters
        .iter()
        .filter(|f| f.alive)
        .filter_map(|f| {
            let owner = w.sim.store.owner_snapshot.get(f.pilot?.owner)?;
            let (position, radius) = f.sphere(&space.profiles[f.profile_index]);
            Some(Walker { character: owner.character?, team: owner.team, position, alive: true, held: false, seat: Seat::Craft, reach: PICKUP_REACH + radius })
        })
        .collect();
    let mut events = Vec::new();
    flags_mut(w).step(SPACE_FIXED_DT, &walkers, &mut events);
    events
}

/// Whether `who` takes the flag within `seconds`.
fn takes_it(w: &mut World, who: Ref<Character>, seconds: u32) -> bool {
    let taken = Event::FlagChanged { flag: 0, change: FlagChange::PickedUp(who) };
    (0..seconds * 60).any(|_| tick(w).contains(&taken))
}

/// Whether the flag, carried, comes into area `area` within `seconds`.
fn brings_it(w: &mut World, area: u32, seconds: u32) -> bool {
    (0..seconds * 60).any(|_| {
        tick(w);
        let ctf = flags(w);
        ctf.flags[0].carrier.is_some() && ctf.contains(area, ctf.flags[0].position)
    })
}

#[test]
fn a_bot_of_either_army_takes_the_flag_and_brings_it_to_its_armys_area() {
    for (army, enhanced) in [(1, false), (2, false), (1, true), (2, true)] {
        let (mut w, bots) = flag_battle(&[(army, [0.0; 3])], None, &[], enhanced, ground(FLAG, AREAS));
        let who = character(&w, &bots[0]);
        assert!(takes_it(&mut w, who, 20), "army {army}, enhanced {enhanced}: the flag was never taken");
        assert!(brings_it(&mut w, army as u32 - 1, 40), "army {army}, enhanced {enhanced}: the flag never came home");
        assert!(w.space().unwrap().fighters[0].alive);
    }
}

#[test]
fn a_pilot_does_not_circle_a_flag_inside_its_turn() {
    // The flag 30 m to one side of a craft that turns on a circle at least
    // that wide: turning toward it at once goes round it for good.
    for side in [30.0, -30.0] {
        let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[], false, ground([side, 301.0, 10.0], AREAS));
        let who = character(&w, &bots[0]);
        assert!(takes_it(&mut w, who, 15), "still circling the flag at {side}");
    }
}

#[test]
fn one_pilot_an_army_flies_for_the_flag_and_the_others_fight_a_bot_or_a_person() {
    for (person, enhanced) in [(None, false), (Some(2), false), (None, true), (Some(2), true)] {
        let craft = [(1, [0.0; 3]), (1, [120.0, 0.0, 200.0]), (2, [0.0, 0.0, 800.0])];
        let (mut w, pilots) = flag_battle(&craft, person, &[], enhanced, ground(FLAG, AREAS));
        // Every pilot has had its think tick.
        run(&mut w, 31);
        let runner = |i: usize| Some(Errand { slot: pilots[i].reference().slot as usize, to: FLAG, carrying: false });
        let enemy = if person.is_none() { runner(2) } else { None };
        assert_eq!(errands(&mut w), [runner(1), enemy], "person {person:?}, enhanced {enhanced}");
        let target = |i: usize| w.space_pilot_view(pilots[i].reference()).unwrap().target;
        assert_eq!(target(1), PilotTarget::None, "no fight on the way to the flag");
        assert!(matches!(target(0), PilotTarget::Craft { index: 2, .. }), "the other fights on: {:?}", target(0));
    }
}

#[test]
fn a_pilot_follows_the_flag_where_it_drops_and_home_again() {
    let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[], false, ground(FLAG, AREAS));
    let to = |w: &mut World| errands(w)[0].map(|e| e.to);
    assert_eq!(to(&mut w), Some(FLAG));
    // Another carrier has it: this pilot fights on.
    flags_mut(&mut w).flags[0].carrier = Some(Ref::new(50, 1));
    assert_eq!(to(&mut w), None);
    // Dropped away from its home, and taken there.
    let dropped = [-200.0, 280.0, 300.0];
    let flag = &mut flags_mut(&mut w).flags[0];
    (flag.carrier, flag.position, flag.dropped, flag.dropped_left) = (None, dropped, true, 60.0);
    assert_eq!(to(&mut w), Some(dropped));
    let who = character(&w, &bots[0]);
    assert!(takes_it(&mut w, who, 20), "the dropped flag was never taken");
    // Sent home from his hands.
    assert!(flags_mut(&mut w).reset(0, &mut Vec::new()));
    assert_eq!(to(&mut w), Some(FLAG));
    // A flag its own army may not take back, and a flag game that is not flown.
    let flag = &mut flags_mut(&mut w).flags[0];
    (flag.team, flag.allow_team_pickup) = (1.0, false);
    assert_eq!(to(&mut w), None);
    flags_mut(&mut w).flags[0].team = 0.0;
    flags_mut(&mut w).space = false;
    assert_eq!(to(&mut w), None);
}

#[test]
fn a_hurt_pilot_leaves_the_flag_to_another_but_flies_on_with_it() {
    let craft = [(1, [120.0, 0.0, 200.0]), (1, [0.0; 3])];
    let (mut w, bots) = flag_battle(&craft, None, &[], false, ground(FLAG, AREAS));
    let slot = |i: usize| bots[i].reference().slot as usize;
    assert_eq!(errands(&mut w)[0].map(|e| e.slot), Some(slot(0)), "the nearest goes");
    let f = &mut w.space_mut().unwrap().fighters[0];
    f.health = 0.3 * f.max_health;
    f.pilot.as_mut().unwrap().repair_capable = true;
    run(&mut w, 1);
    assert!(w.space().unwrap().pilots.bots[slot(0)].mending);
    assert_eq!(errands(&mut w)[0].map(|e| e.slot), Some(slot(1)));
    // On his way in to land when he comes by the flag: he takes it on first.
    let who = character(&w, &bots[0]);
    flags_mut(&mut w).flags[0].carrier = Some(who);
    w.space_mut().unwrap().pilots.bots[slot(0)].phase = PilotPhase::Return;
    assert_eq!(errands(&mut w)[0], Some(Errand { slot: slot(0), to: AREAS[0], carrying: true }));
    let bot = w.space().unwrap().pilots.bots[slot(0)];
    assert_eq!((bot.phase, bot.mending), (PilotPhase::Fight, false));
}

#[test]
fn a_carrier_reaches_an_area_in_front_of_a_ships_hull() {
    // A hull 80 m behind the area's middle, well inside the look-ahead.
    let area = [0.0, 300.0, 600.0];
    let hull = ([-300.0, 0.0, 680.0], [300.0, 600.0, 700.0]);
    let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[hull], false, ground(FLAG, [area, AREAS[1]]));
    let who = character(&w, &bots[0]);
    flags_mut(&mut w).flags[0].carrier = Some(who);
    assert!(brings_it(&mut w, 0, 20), "turned away from the hull before the area");
    let f = &w.space().unwrap().fighters[0];
    assert!(f.alive && f.contacts == 0);
}

#[test]
fn a_flag_goes_where_the_armys_offense_says_or_else_to_the_one_region_marked_for_it() {
    let ctf = ground(FLAG, AREAS);
    let mark = |on: MarkerOn, team: i32| MapMarker { on, icon: "".into(), size: 1.0, team, color: "".into(), switches: [true; 3] };
    let (west, east) = (|team| mark(MarkerOn::Region(0), team), |team| mark(MarkerOn::Region(1), team));
    assert_eq!(delivery(None, &[], &ctf, 1, 0), None);
    let mut goals = GoalSlots::new();
    let entity = mark(MarkerOn::Entity("pennant".into()), 1);
    assert_eq!(delivery(Some(&goals), &[entity, east(1), west(2)], &ctf, 1, 0), Some(AREAS[1]));
    assert_eq!(delivery(Some(&goals), &[west(2)], &ctf, 1, 0), None, "marked for the other army");
    assert_eq!(delivery(Some(&goals), &[west(1), east(1)], &ctf, 1, 0), None, "two marks name no one place");
    offense(&mut goals, 1, "west");
    assert_eq!(delivery(Some(&goals), &[east(1)], &ctf, 1, 0), Some(AREAS[0]));
    assert_eq!(delivery(Some(&goals), &[], &ctf, 1, 1), None, "another flag's offense");
    assert_eq!(delivery(Some(&goals), &[], &ctf, 2, 0), None, "another army's offense");
}
