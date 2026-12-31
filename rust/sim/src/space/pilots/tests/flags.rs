//! A space flag battle on invented ground: one neutral flag between the two
//! armies' areas, and craft with bots at the controls in flight round it.

use super::*;
use crate::ai::goals::{GoalSlots, GoalTable, StoredArg};
use crate::battle::ctf::{Ctf, FlagHome, Gameplay, Seat, Walker, PICKUP_REACH};
use crate::battle::rules::events::{Event, EventQueue, EventRules, FlagChange, NamedObject, ObjectHandle, RuleActions};
use crate::battle::rules::ModeParameters;
use crate::battle::script::state::{MapMarker, MarkerOn};
use crate::battle::script::{self, ScriptChain, ScriptChunk, ScriptRules, ScriptRulesConfig};
use crate::gen::{AiCapacity, AiColdSettings, Character, RegionDesc, RegionType};
use crate::space::objects::SpaceBuildingAttachment;
use crate::space::pilots::flags::{delivery, right_of_way, Errand, PROVISIONAL_CONTEST_TURN_TICKS};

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

/// A neutral flag at `home` and two areas, by their names.
fn field(flag: &str, home: [f64; 3], names: [&str; 2], areas: [[f64; 3]; 2]) -> Ctf {
    let area = |at: [f64; 3]| RegionDesc { r#type: RegionType::Sphere, matrix: None, center: Some(at.to_vec()), size: vec![40.0, 0.0, 0.0] };
    let mut ctf = Ctf::new(
        vec![(names[0].into(), area(areas[0])), (names[1].into(), area(areas[1]))],
        vec![FlagHome { name: flag.into(), home, ..Default::default() }],
    );
    ctf.space = true;
    ctf
}

fn ground(flag: [f64; 3], areas: [[f64; 3]; 2]) -> Ctf {
    let mut ctf = field("pennant", flag, ["west", "east"], areas);
    ctf.gameplay = Gameplay::OneFlag;
    ctf
}

fn offense(goals: &mut GoalSlots, army: u8, area: &str) {
    let name = |n: &str| StoredArg::Name(Box::from(n.as_bytes()));
    goals.add(army, b"CTFOffense", 1.0, name(area), name("pennant")).expect("a flag offense");
}

/// A battle for the flag: craft (army, position) 300 m above where they stood,
/// heading +Z at 47 m/s, each with its own pilot, craft `person`'s a human.
fn flag_battle(craft: &[(i32, [f64; 3])], person: Option<usize>, walls: &[([f64; 3], [f64; 3])], enhanced: bool, ctf: Ctf) -> (Box<World>, Vec<F3UnitKey>) {
    flag_battle_among(craft, person, walls, |_, _| Vec::new(), enhanced, ctf)
}

/// The same among what `objects` puts there.
fn flag_battle_among(
    craft: &[(i32, [f64; 3])],
    person: Option<usize>,
    walls: &[([f64; 3], [f64; 3])],
    objects: impl FnOnce(&mut World, usize) -> Vec<SpaceBuildingAttachment>,
    enhanced: bool,
    ctf: Ctf,
) -> (Box<World>, Vec<F3UnitKey>) {
    let gun = SpaceWeaponSpec { velocity: 900.0, shot_delay: 0.12, rounds_per_clip: 20, max_damage: 1.0, ..weapon(0, true, false, 0.0, 870.0) };
    let profile = SpaceFlightProfile { weapons: vec![gun], ..fighter_profile() };
    let fleet: Vec<(usize, i32, [f64; 3])> = craft.iter().map(|&(army, at)| (0, army, at)).collect();
    let crew: Vec<(i32, [f64; 3])> = craft.iter().map(|&(army, at)| (army, [at[0] + 4.0, at[1], at[2]])).collect();
    let (mut w, pilots) = scene(vec![profile], &fleet, &crew, walls, objects);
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
    let parameters = ModeParameters { command_limit: 16, timer_limit: 1, ..Default::default() };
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

/// The errand of the pilot in unit slot `slot` for the flag lying at `to`.
fn flies(slot: usize, to: [f64; 3]) -> Errand {
    Errand { slot, flag: 0, to, carrying: false, aside: false }
}

/// Army 1's and army 2's flag errands after one more tick of the pilots.
fn errands(w: &mut World) -> [Option<Errand>; 2] {
    run(w, 1);
    w.space().unwrap().pilots.errands
}

/// One tick of the battle advances the craft, their pilots and the flags, which see
/// each pilot where his craft's bounding sphere is, as the battle's own flag
/// step sees him.
fn tick(w: &mut World) -> Vec<Event> {
    assert!(w.space_step_tick(SPACE_FIXED_DT));
    run(w, 1);
    let space = w.space().unwrap();
    let walkers: Vec<Walker> = space
        .fighters
        .iter()
        .filter(|f| f.alive)
        .filter_map(|f| {
            let owner = w.sim.store.owner_snapshot.get(f.pilot?.owner)?;
            let (position, radius) = f.sphere(&space.profiles[f.profile_index]);
            Some(Walker { character: owner.character?, team: owner.team, position, alive: true, held: false, seat: Seat::Craft, landing: false, reach: PICKUP_REACH + radius })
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
fn classic_pilots_keep_their_controls_near_a_free_flag_and_while_carrying_it() {
    // Both pilots start close enough that Enhanced would have one give way.
    let craft = [(1, [-60.0, 0.0, 0.0]), (2, [70.0, 0.0, 0.0])];
    let battle = || flag_battle(&craft, None, &[], false, ground([0.0, 300.0, 60.0], AREAS));
    let (mut w, pilots) = battle();
    let (mut control, _) = battle();
    flags_mut(&mut control).gameplay = Gameplay::None;
    for tick in 0..2 * THINK_TICKS {
        if tick == THINK_TICKS {
            let who = character(&w, &pilots[0]);
            flags_mut(&mut w).flags[0].carrier = Some(who);
        }
        run(&mut control, 1);
        assert_eq!(errands(&mut w), [None; 2]);
        let space = w.space().unwrap();
        assert!(space.pilots.contest.is_none());
        for (a, b) in space.fighters.iter().zip(&control.space().unwrap().fighters) {
            assert_eq!(a.pending_input, b.pending_input, "tick {tick}");
        }
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(control.space_step_tick(SPACE_FIXED_DT));
    }
}

#[test]
fn an_enhanced_bot_of_either_army_takes_the_flag_and_brings_it_to_its_armys_area() {
    for army in [1, 2] {
        let (mut w, bots) = flag_battle(&[(army, [0.0; 3])], None, &[], true, ground(FLAG, AREAS));
        let who = character(&w, &bots[0]);
        assert!(takes_it(&mut w, who, 20), "army {army}: the flag was never taken");
        assert!(brings_it(&mut w, army as u32 - 1, 40), "army {army}: the flag never came home");
        assert!(w.space().unwrap().fighters[0].alive);
    }
}

#[test]
fn a_pilot_does_not_circle_a_flag_inside_its_turn() {
    // The flag 30 m to one side of a craft that turns on a circle at least
    // that wide: turning toward it at once goes round it for good.
    for side in [30.0, -30.0] {
        let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[], true, ground([side, 301.0, 10.0], AREAS));
        let who = character(&w, &bots[0]);
        assert!(takes_it(&mut w, who, 15), "still circling the flag at {side}");
    }
}

#[test]
fn one_pilot_an_army_flies_for_the_flag_and_the_others_fight_a_bot_or_a_person() {
    for person in [None, Some(2)] {
        let craft = [(1, [-200.0, 0.0, 0.0]), (1, [120.0, 0.0, 200.0]), (2, [0.0, 0.0, 800.0])];
        let (mut w, pilots) = flag_battle(&craft, person, &[], true, ground(FLAG, AREAS));
        let slot = |i: usize| pilots[i].reference().slot as usize;
        // Every pilot has had its think tick, and has flown on from it.
        for _ in 0..31 {
            tick(&mut w);
        }
        let enemy = if person.is_none() { Some(flies(slot(2), FLAG)) } else { None };
        assert_eq!(errands(&mut w), [Some(flies(slot(1), FLAG)), enemy], "person {person:?}");
        let target = |w: &World, i: usize| w.space_pilot_view(pilots[i].reference()).unwrap().target;
        assert_eq!(target(&w, 1), PilotTarget::None, "no fight on the way to the flag");
        assert!(matches!(target(&w, 0), PilotTarget::Craft { index: 2, .. }), "the other fights on: {:?}", target(&w, 0));
        // The nearest gets there, with the fight round him, and flies on home.
        let who = character(&w, &pilots[1]);
        assert!(takes_it(&mut w, who, 15), "never taken: person {person:?}");
        assert_eq!(errands(&mut w), [Some(Errand { carrying: true, ..flies(slot(1), AREAS[0]) }), None]);
        assert!(w.space().unwrap().fighters.iter().all(|f| f.alive && f.contacts == 0));
    }
}

#[test]
fn of_two_enemies_who_come_at_one_flag_one_stands_aside_until_the_other_has_it() {
    // Heading alike at one flag, both turned away from each other on every
    // pass, for as long as they flew.
    let (behind, ahead, level) = ([0.0, 0.0, -300.0], [5.0, 0.0, 150.0], 90.0);
    let starts = [
        (behind, ahead, [0.0, 301.15, 0.0]),
        (ahead, behind, [0.0, 301.15, 0.0]),
        ([-level, 0.0, 0.0], [level, 0.0, 0.0], [0.0, 301.15, 200.0]),
    ];
    for (one, two, flag) in starts {
        let (mut w, _) = flag_battle(&[(1, one), (2, two)], None, &[], true, ground(flag, AREAS));
        let (mut gap, mut waited) = (f64::INFINITY, false);
        let taken = (0..20 * 60).any(|_| {
            let events = tick(&mut w);
            let space = w.space().unwrap();
            gap = v8math::min(gap, dist(space.fighters[0].position, space.fighters[1].position));
            waited |= space.pilots.contest.is_some();
            events.iter().any(|e| matches!(e, Event::FlagChanged { change: FlagChange::PickedUp(_), .. }))
        });
        assert!(taken && waited, "army 1 from {one:?}, army 2 from {two:?}: taken {taken}, waited {waited}");
        // Not by flying closer to each other than their clearance (18 m).
        assert!(gap > 60.0, "{gap} m apart");
        assert!(w.space().unwrap().fighters.iter().all(|f| f.alive && f.contacts == 0));
        run(&mut w, 1);
        assert!(w.space().unwrap().pilots.contest.is_none(), "the next contest starts afresh");
    }
}

#[test]
fn the_farther_of_two_enemies_near_a_flag_stands_aside_but_not_for_good() {
    let mut contest = None;
    assert_eq!(right_of_way(0, [300.0, 160.0], &mut contest), None);
    assert_eq!(right_of_way(0, [20.0, 160.0], &mut contest), None, "he flies on until he is near");
    assert!(contest.is_none());
    assert_eq!(right_of_way(0, [100.0, 100.0], &mut contest), Some(1), "level: army 1 first");
    contest = None;
    for tick in 0..PROVISIONAL_CONTEST_TURN_TICKS {
        assert_eq!(right_of_way(0, [140.0, 20.0], &mut contest), Some(0), "tick {tick}");
    }
    // The enemy has not taken it: it is his turn, however near the enemy, who
    // then has one as long.
    for tick in 0..PROVISIONAL_CONTEST_TURN_TICKS {
        assert_eq!(right_of_way(0, [20.0, 140.0], &mut contest), Some(1), "tick {tick}");
    }
    assert_eq!(right_of_way(0, [20.0, 140.0], &mut contest), Some(0), "the pilots traded places");
    assert_eq!(right_of_way(1, [20.0, 140.0], &mut contest), Some(1), "new flag");
}

#[test]
fn the_mode_recorded_during_script_init_counts_before_a_live_mode_is_set() {
    use crate::space::pilots::flags::plays_flags;
    assert!(plays_flags(Gameplay::None, Some("1flag")));
    assert!(plays_flags(Gameplay::None, Some("2FLAG")));
    assert!(!plays_flags(Gameplay::None, Some("none")));
    assert!(!plays_flags(Gameplay::None, Some("campaign")));
    assert!(!plays_flags(Gameplay::Campaign, Some("1flag")));
    assert!(plays_flags(Gameplay::OneFlag, Some("none")));
}

#[test]
fn a_placed_flag_does_not_send_space_pilots_off_in_other_modes() {
    let (mut w, _) = flag_battle(&[(1, [0.0; 3])], None, &[], true, ground(FLAG, AREAS));
    for mode in [Gameplay::None, Gameplay::Campaign] {
        flags_mut(&mut w).gameplay = mode;
        assert_eq!(errands(&mut w), [None; 2]);
    }
    flags_mut(&mut w).gameplay = Gameplay::TwoFlag;
    assert!(errands(&mut w)[0].is_some());
}

#[test]
fn no_pilot_flies_for_a_flag_that_left_play() {
    let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[], true, ground(FLAG, AREAS));
    assert_eq!(errands(&mut w)[0], Some(flies(bots[0].reference().slot as usize, FLAG)));
    flags_mut(&mut w).flags[0].removed = true;
    assert_eq!(errands(&mut w), [None; 2]);
}

#[test]
fn a_pilot_follows_the_flag_where_it_drops_and_home_again() {
    let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[], true, ground(FLAG, AREAS));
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
    let (mut w, bots) = flag_battle(&craft, None, &[], true, ground(FLAG, AREAS));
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
    assert_eq!(errands(&mut w)[0], Some(Errand { carrying: true, ..flies(slot(0), AREAS[0]) }));
    let bot = w.space().unwrap().pilots.bots[slot(0)];
    assert_eq!((bot.phase, bot.mending), (PilotPhase::Fight, false));
}

#[test]
fn a_carrier_reaches_an_area_in_front_of_a_ships_hull() {
    // A hull 80 m behind the area's middle, well inside the look-ahead.
    let area = [0.0, 300.0, 600.0];
    let hull = ([-300.0, 0.0, 680.0], [300.0, 600.0, 700.0]);
    let (mut w, bots) = flag_battle(&[(1, [0.0; 3])], None, &[hull], true, ground(FLAG, [area, AREAS[1]]));
    let who = character(&w, &bots[0]);
    flags_mut(&mut w).flags[0].carrier = Some(who);
    assert!(brings_it(&mut w, 0, 20), "turned away from the hull before the area");
    let f = &w.space().unwrap().fighters[0];
    assert!(f.alive && f.contacts == 0);
}

#[test]
fn a_hull_behind_the_flag_hides_no_rock_that_drifts_across_the_way_to_it() {
    // At 47 m/s the craft needs 67 m to turn from a hull. The rock is 30 m to
    // the side and meets the craft in a second, 47 m ahead of it.
    let mut unobstructed = None;
    for (flag, hull, rock) in [(60.0, 1000.0, true), (60.0, 100.0, true), (60.0, 100.0, false), (60.0, 64.0, false), (120.0, 100.0, false)] {
        let wall = ([-300.0, 0.0, hull], [300.0, 600.0, hull + 20.0]);
        let mut kernel = None;
        let objects = |w: &mut World, cw: usize| {
            if rock {
                let body = add_synthetic_box(w, cw, [-1.0; 3], [1.0; 3], true).1;
                w.collision.state.bodies[body as usize].moving = true;
                kernel = Some(body);
            }
            Vec::new()
        };
        let (mut w, bots) = flag_battle_among(&[(1, [0.0; 3])], None, &[wall], objects, true, ground([0.0, 300.0, flag], AREAS));
        if let Some(kernel) = kernel {
            let mut anims = drifting_cube(kernel, [30.5, 300.0, 47.0], 1.0, -30.0);
            anims.step(SPACE_FIXED_DT, &mut w.collision.state);
            w.space_mut().unwrap().world_anims = anims;
        }
        run(&mut w, 1);
        let pilots = &w.space().unwrap().pilots;
        let bot = pilots.bots[bots[0].reference().slot as usize];
        // He turns from the hull while it is in his way: before the flag, or
        // so near behind it that he could not turn from it any more.
        let hull_ahead = hull < flag || hull < 70.0;
        assert_eq!((bot.avoid_hull, pilots.census.hull_avoidances), (rock || hull_ahead, u32::from(rock || hull_ahead)), "flag {flag}, hull {hull}, rock {rock}");
        // A wall beyond the flag must leave the same escape as a rock alone.
        // A direct collision need not produce a horizontal escape.
        if rock {
            let space = w.space().unwrap();
            let drift = steer::watch_drift(&space.fighters[0], &space.profiles[0], &space.world_anims, &w.collision, None).unwrap();
            assert_eq!(drift.body, kernel.unwrap() as i32);
            assert!(drift.distance < flag);
            assert_eq!(*unobstructed.get_or_insert(bot.avoid_dir), bot.avoid_dir);
        } else if hull_ahead {
            assert!(bot.avoid_dir[1] > 0.5, "turn up along the wall: {:?}", bot.avoid_dir);
            assert_ne!(unobstructed, Some(bot.avoid_dir));
        }
    }
}

#[test]
fn a_flag_goes_where_the_armys_offense_says_or_else_to_the_one_region_marked_for_it() {
    let ctf = ground(FLAG, AREAS);
    let mark = |on: MarkerOn, team: i32| MapMarker { on, icon: "".into(), size: 1.0, team, color: "".into(), switches: [true; 3] };
    let (west, east) = (|team| mark(MarkerOn::Region(0), team), |team| mark(MarkerOn::Region(1), team));
    assert_eq!(delivery(None, &[], &ctf, 1, 0, None), None);
    let mut goals = GoalSlots::new();
    let entity = mark(MarkerOn::Entity("pennant".into()), 1);
    assert_eq!(delivery(Some(&goals), &[entity, east(1), west(2)], &ctf, 1, 0, None), Some(AREAS[1]));
    assert_eq!(delivery(Some(&goals), &[west(2)], &ctf, 1, 0, None), None, "marked for the other army");
    assert_eq!(delivery(Some(&goals), &[west(1), east(1)], &ctf, 1, 0, None), None, "two marks name no one place");
    offense(&mut goals, 1, "west");
    assert_eq!(delivery(Some(&goals), &[east(1)], &ctf, 1, 0, None), Some(AREAS[0]));
    assert_eq!(delivery(Some(&goals), &[], &ctf, 1, 1, None), None, "another flag's offense");
    assert_eq!(delivery(Some(&goals), &[], &ctf, 2, 0, None), None, "another army's offense");
}

#[test]
fn a_marked_prop_identifies_the_one_active_area_around_it() {
    let (world, _) = scene(vec![fighter_profile()], &[], &[], &[], |_, _| {
        // The prop sits off centre. Its placement, not the model's bounds,
        // identifies the area. Its building index need not be its slot.
        let mut prop = lockable(3, [-495.0, 300.0, 0.0], 1.0, None, 0.0);
        prop.name = "Beacon".into();
        prop.center = AREAS[1];
        vec![prop]
    });
    let mark = |name: &str, team| MapMarker {
        on: MarkerOn::Entity(name.into()), icon: "".into(), size: 1.0, team, color: "".into(), switches: [true; 3],
    };
    let to = |ctf: &Ctf, marks: &[MapMarker]| delivery(None, marks, ctf, 1, 0, world.space());
    let mut ctf = ground(FLAG, AREAS);
    let beacon = [mark("beacon", 1)];
    assert_eq!(to(&ctf, &beacon), None, "no active area");
    ctf.set_region_active(0, true);
    ctf.set_region_active(1, true);
    assert_eq!(to(&ctf, &beacon), Some(AREAS[0]));
    assert_eq!(to(&ctf, &[mark("beacon", 0)]), Some(AREAS[0]));
    assert_eq!(to(&ctf, &[mark("beacon", 2), mark("missing", 1)]), None);
    let east = MapMarker { on: MarkerOn::Region(1), ..mark("", 1) };
    let west = MapMarker { on: MarkerOn::Region(0), ..mark("", 1) };
    assert_eq!(to(&ctf, &[east.clone(), mark("beacon", 1)]), Some(AREAS[1]), "direct region first");
    assert_eq!(to(&ctf, &[east, west, mark("beacon", 1)]), None, "conflicting direct markers");
    ctf.flags[0].name = "beacon".into();
    assert_eq!(to(&ctf, &beacon), None, "a marker on the flag gives no destination");
    let mut overlap = ground(FLAG, [AREAS[0]; 2]);
    overlap.set_region_active(0, true);
    overlap.set_region_active(1, true);
    assert_eq!(to(&overlap, &beacon), None, "two active areas surround the same prop");
}

#[test]
fn a_region_marked_for_every_army_is_one_of_the_regions_marked_for_each() {
    let mut ctf = ground(FLAG, AREAS);
    let mark = |region: u32, team: i32| MapMarker { on: MarkerOn::Region(region), icon: "".into(), size: 1.0, team, color: "".into(), switches: [true; 3] };
    for army in [1, 2] {
        assert_eq!(delivery(None, &[mark(0, 0)], &ctf, army, 0, None), Some(AREAS[0]), "army {army}");
    }
    // Another region marked for army 2 leaves army 1 one place and army 2 two:
    // the one the script has active, if only one is.
    let marks = [mark(0, 0), mark(1, 2)];
    assert_eq!(delivery(None, &marks, &ctf, 1, 0, None), Some(AREAS[0]));
    assert_eq!(delivery(None, &marks, &ctf, 2, 0, None), None);
    ctf.set_region_active(1, true);
    assert_eq!(delivery(None, &marks, &ctf, 2, 0, None), Some(AREAS[1]));
    ctf.set_region_active(0, true);
    assert_eq!(delivery(None, &marks, &ctf, 2, 0, None), None);
    assert_eq!(delivery(None, &[mark(1, 0), mark(1, 2)], &ctf, 2, 0, None), Some(AREAS[1]), "one place marked twice");
}

#[test]
fn of_several_offenses_for_one_flag_the_one_whose_area_is_active_counts() {
    let mut ctf = ground(FLAG, AREAS);
    let mut goals = GoalSlots::new();
    for area in ["west", "east", "east"] {
        offense(&mut goals, 1, area);
    }
    assert_eq!(delivery(Some(&goals), &[], &ctf, 1, 0, None), Some(AREAS[0]), "none is: the first");
    ctf.set_region_active(1, true);
    assert_eq!(delivery(Some(&goals), &[], &ctf, 1, 0, None), Some(AREAS[1]));
    ctf.set_region_active(0, true);
    assert_eq!(delivery(Some(&goals), &[], &ctf, 1, 0, None), Some(AREAS[0]), "both are: the first");
}

#[test]
fn an_active_gate_replaces_a_stale_offense_when_the_script_moves_the_goal() {
    let mut ctf = ground(FLAG, AREAS);
    let mut goals = GoalSlots::new();
    offense(&mut goals, 1, "west");
    let marks = [MapMarker { on: MarkerOn::Region(1), icon: "".into(), size: 1.0, team: 1, color: "".into(), switches: [true; 3] }];
    ctf.set_region_active(0, true);
    assert_eq!(delivery(Some(&goals), &marks, &ctf, 1, 0, None), Some(AREAS[0]));
    ctf.set_region_active(0, false);
    ctf.set_region_active(1, true);
    assert_eq!(delivery(Some(&goals), &marks, &ctf, 1, 0, None), Some(AREAS[1]));
}

#[test]
fn a_one_flag_missions_script_scores_the_flag_a_pilot_brings_and_he_takes_it_again() {
    // The banner mission of the script tests (`26_banner.lua`), asked for as a
    // one-flag game: it activates its north gate, marks it for every army, and
    // gives an army a point when a carrier flies in, then sends the flag home.
    // Team 2's points count the flag taken (1), dropped (10), sent home (100).
    let mut code = include_bytes!("../../../../tests/lua/26_banner.luac").to_vec();
    let game = code.windows(5).position(|name| name == b"2flag").expect("the flag game it asks for");
    code[game] = b'1';

    let (mut w, pilots) = scene(vec![fighter_profile()], &[(0, 1, [0.0; 3])], &[(1, [4.0, 0.0, 0.0])], &[], |_, _| Vec::new());
    let unit = pilots[0].reference();
    let who = w.sim.store.character.insert(Character { team: 1.0, unit: Some(unit), ..Default::default() });
    w.sim.store.unit.get_mut(unit).unwrap().character = Some(who);
    w.sim.store.battle.characters.push(who);
    w.sim.store.spawning.teams = crate::battle::spawning::make_teams(16.0);
    let capacity = AiCapacity { scopes: 2, characters: w.sim.store.character.slots(), ..Default::default() };
    let settings = AiColdSettings { enhanced: true, capacity, ..Default::default() };
    w.ai.begin_swbf2(crate::ai::nav::Nav::empty(Default::default()), &settings, &mut w.sim.strings, Default::default());
    w.battle.map_goal_regions = Some(Default::default());
    let chain = ScriptChain::new("banner", vec![ScriptChunk { name: "banner".into(), bytes: code.into() }]);
    let mut rules = ScriptRules::with_goal_handles(chain, ScriptRulesConfig::strict(26), w.goal_handles()).unwrap();
    rules.run_load().unwrap();
    let telemetry = rules.attach_telemetry();
    let parameters = ModeParameters { command_limit: script::DEFAULT_SCRIPT_COMMAND_LIMIT, timer_limit: script::DEFAULT_SCRIPT_TIMER_LIMIT, ..Default::default() };
    w.prepare_script_rules("banner", parameters, rules).unwrap();
    script::tests::prepare_mission_tail(&mut w);
    let banner = NamedObject { object: ObjectHandle::Flag(0), name: Some("banner".into()), class: Some("test_banner".into()) };
    let ctf = field("banner", FLAG, ["north_gate", "south_gate"], AREAS);
    crate::battle::f4_tail::select_rules_with_ctf(&mut w, bfe_family::GameFamily::Swbf2, "banner", parameters, vec![banner], Some(Box::new(ctf)))
        .expect("the mission installs");
    // Start on foot beside the parked craft. Keep the order in world/step.rs:
    // flight, pilot controls, then the script, flags and regions.
    script::tests::tick_world(&mut w, 0.0);
    assert_eq!(flags(&w).gameplay, Gameplay::OneFlag);
    assert!(crate::space::pilots::enhanced(&w));
    assert_eq!(seat_of(&w, &pilots[0]), None);
    let points = || {
        let told = telemetry.read();
        assert!(!told.faulted && told.callback_errors == 0, "{told:?}");
        (told.scores[1], told.scores[2])
    };
    assert_eq!(points(), (0, 0));
    for (step, seconds, score, carrier) in [
        ("taken", 60, (0, 1), Some(who)),
        ("brought in and sent home", 40, (1, 101), None),
        ("taken again", 40, (1, 102), Some(who)),
    ] {
        let reached = (0..seconds * 60).any(|_| {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            run(&mut w, 1);
            script::tests::tick_world(&mut w, SPACE_FIXED_DT);
            points() == score
        });
        assert!(reached, "never {step}: {:?}, {:?}, {:?}", points(), w.space_pilot_view(unit), w.mission_state().unwrap().0.host().diagnostics);
        assert_eq!(seat_of(&w, &pilots[0]), Some(0));
        let flag = &flags(&w).flags[0];
        assert_eq!((flag.carrier, flag.at_home()), (carrier, carrier.is_none()), "{step}");
    }

    // The same pilot in the same bay keeps the flag only in a campaign.
    let bay = [0.0, 300.0, 0.0];
    let space = w.space_mut().unwrap();
    space.fighters[0].position = bay;
    space.bounds.landing_zones.push(crate::space::bounds::OrientedRegion::from_matrix(
        "bay".into(), 1, pad(1, bay).matrix, [15.0; 3], None,
    ));
    for campaign in [true, false] {
        w.event_rules_mut().unwrap().mission_mut().unwrap().host_mut().config.is_campaign = campaign;
        script::tests::tick_world(&mut w, SPACE_FIXED_DT);
        assert_eq!(flags(&w).flags[0].carrier, campaign.then_some(who));
    }
    script::tests::tick_world(&mut w, SPACE_FIXED_DT);
    assert_eq!(points(), (1, 202), "one return and no extra capture");
}

#[test]
fn a_flag_flown_into_a_hangar_goes_home_in_classic_and_enhanced() {
    use crate::battle::script::tests::tick_world;
    for enhanced in [false, true] {
        let (mut w, pilots) = flag_battle(&[(1, [0.0; 3]), (2, [0.0, 0.0, 900.0])], None, &[], enhanced, ground(FLAG, AREAS));
        let who = character(&w, &pilots[0]);
        flags_mut(&mut w).flags[0].carrier = Some(who);
        tick_world(&mut w, SPACE_FIXED_DT);
        let craft = w.space().unwrap().fighters[0].position;
        assert_eq!(flags(&w).flags[0].carrier, Some(who), "out in space he keeps it");
        assert!(dist(flags(&w).flags[0].position, craft) < 20.0);
        // The craft's own point decides, as it does whether it may land there.
        let zone = |at: [f64; 3]| crate::space::bounds::OrientedRegion::from_matrix("bay".into(), 2, pad(2, at).matrix, [15.0; 3], None);
        w.space_mut().unwrap().bounds.landing_zones.push(zone([craft[0], craft[1], craft[2] + 16.0]));
        tick_world(&mut w, SPACE_FIXED_DT);
        assert_eq!(flags(&w).flags[0].carrier, Some(who), "beside the hangar he keeps it");
        w.space_mut().unwrap().bounds.landing_zones.push(zone([craft[0], craft[1], craft[2] + 15.0]));
        tick_world(&mut w, SPACE_FIXED_DT);
        assert_eq!(flags(&w).flags[0].carrier, Some(who), "on the face he keeps it");
        w.space_mut().unwrap().bounds.landing_zones.push(zone(craft));
        tick_world(&mut w, SPACE_FIXED_DT);
        assert!(flags(&w).flags[0].at_home() && flags(&w).flags[0].position == FLAG, "enhanced {enhanced}");
        if enhanced {
            assert_eq!(errands(&mut w)[0].map(|e| (e.to, e.carrying)), Some((FLAG, false)));
        }
    }
}
