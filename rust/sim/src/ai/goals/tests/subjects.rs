//! Goal subjects: where they are and whether they live is found apart from
//! whether the released combat can attack them; names fall back to posts
//! and regions only when no mission object has them; the map's regions are
//! bound whenever goal rules are installed.

use super::arena::{Arena, ArenaRules, BotSpec, BuildingSpec, Op};
use crate::ai::goals::{table::StoredArg, GoalKind, Resolved};
use crate::battle::rules::events::{NamedObject, ObjectHandle};
use crate::battle::rules::ModeParameters;
use crate::battle::f4_tail;
use crate::gen::{MobilePost, SpawnPost};
use bfe_family::GameFamily;

fn rifle(team: f64, x: f64, z: f64) -> BotSpec {
    BotSpec { team, pos: [x, 0.0, z], yaw: 0.0, hero: false, melee: false, health: 1.0e9, human: false, mixed: false }
}

fn name(text: &str) -> StoredArg { StoredArg::Name(text.as_bytes().into()) }

fn defend(target: StoredArg) -> Op { Op::Add { team: 1, kind: "Defend", weight: 1.0, target, extra: StoredArg::None } }

/// Three guards of team 1 and a far enemy, so nobody fights.
fn guards() -> Vec<BotSpec> { vec![rifle(1.0, -20.0, 0.0), rifle(1.0, -20.0, 3.0), rifle(1.0, -20.0, 6.0), rifle(2.0, 140.0, 140.0)] }

fn parameters() -> ModeParameters { ModeParameters { command_limit: 32, score_limit: Some(99), ..Default::default() } }

fn near(arena: &Arena, bot: usize, at: [f64; 2], within: f64) -> bool {
    let p = arena.unit_pos(bot);
    let (dx, dz) = (p[0] - at[0], p[2] - at[1]);
    (dx * dx + dz * dz).sqrt() < within
}

const REGIONS: &str = r#"[
    {"name":"yard","matrix":[1,0,0,0, 0,1,0,0, 0,0,1,0, 30,0,-25,1]},
    {"name":"depot","center":[-40,0,40]}
]"#;

#[test]
fn a_named_station_the_released_combat_cannot_attack_is_still_defended() {
    let station = BuildingSpec { name: "orchard_spout", team: 1.0, pos: [20.0, 0.0, 20.0], health: 300.0, targetable: false };
    let mut arena = Arena::build(&guards(), Some(station), 99, ArenaRules::Goals(vec![defend(name("Orchard_Spout"))]));
    arena.activate();
    arena.run(60 * 20);
    let bots = arena.bots().unwrap();
    let goal = bots.goals().next().unwrap();
    assert!(goal.active, "the station's Defend goal is active");
    let subject = bots.subject(goal.slot).expect("the station is found");
    assert_eq!((subject.position.x, subject.position.z, subject.entity), (20.0, 20.0, None));
    for i in 0..3 {
        assert!(near(&arena, i, [20.0, 20.0], 8.0), "guard {i} reached the station");
    }
}

#[test]
fn a_mobile_post_is_defended_where_it_last_was() {
    let mut arena = Arena::build(&guards(), None, 99, ArenaRules::Goals(Vec::new()));
    let label = arena.w.sim.strings.intern_str("crawler_cp");
    let post = arena.w.sim.store.mobile_post.insert(MobilePost {
        name: label,
        team: 1.0,
        active: false,
        mobile: true,
        last_position: [-10.0, 0.0, 30.0],
        ..Default::default()
    });
    let named = vec![NamedObject { object: ObjectHandle::Post(SpawnPost::MobilePost(post)), name: Some("crawler_cp".into()), class: None }];
    arena.ops.borrow_mut().push(defend(name("crawler_cp")));
    assert!(f4_tail::select_rules(&mut arena.w, GameFamily::Swbf2, "arena", parameters(), named).is_ok());
    arena.activate();
    arena.run(60 * 15);
    let bots = arena.bots().unwrap();
    let goal = bots.goals().next().unwrap();
    assert!(goal.active);
    assert!(matches!(bots.target(goal.slot), Some(Resolved::Object { .. })));
    for i in 0..3 {
        assert!(near(&arena, i, [-10.0, 30.0], 8.0), "guard {i} reached the post");
    }
}

#[test]
fn an_ambiguous_object_name_never_falls_back_to_a_region_of_that_name() {
    let mut arena = Arena::build_full(&guards(), None, 99, ArenaRules::Goals(Vec::new()), false, Some(REGIONS));
    let mut named = Vec::new();
    for at in [[0.0, 0.0, 50.0], [0.0, 0.0, -50.0]] {
        let label = arena.w.sim.strings.intern_str("depot");
        let post = arena.w.sim.store.mobile_post.insert(MobilePost { name: label, team: 1.0, last_position: at, ..Default::default() });
        named.push(NamedObject { object: ObjectHandle::Post(SpawnPost::MobilePost(post)), name: Some("depot".into()), class: None });
    }
    arena.ops.borrow_mut().extend([defend(name("depot")), defend(name("yard"))]);
    assert!(f4_tail::select_rules(&mut arena.w, GameFamily::Swbf2, "arena", parameters(), named).is_ok());
    arena.activate();
    arena.run(60 * 15);
    let bots = arena.bots().unwrap();
    let goals: Vec<_> = bots.goals().copied().collect();
    assert_eq!(bots.target(goals[0].slot), Some(&Resolved::Missing), "two objects share the name");
    assert!(!goals[0].active, "an ambiguous name is never guessed, not even as the region");
    assert_eq!(bots.target(goals[1].slot), Some(&Resolved::Name), "no object has the name");
    assert!(goals[1].active, "the region of a name no object has is defended");
    for i in 0..3 {
        assert!(near(&arena, i, [30.0, -25.0], 8.0), "guard {i} went to the region");
    }
}

#[test]
fn the_map_regions_are_bound_when_goal_rules_replace_others() {
    // Installed without regions, then replaced once the navigation has them.
    let mut arena = Arena::build(&guards(), None, 99, ArenaRules::Goals(vec![defend(name("yard"))]));
    arena.activate();
    arena.run(60);
    assert!(!arena.bots().unwrap().goals().next().unwrap().active, "no region data yet");
    arena.w.ai.battle_mut().unwrap().state.navigation.nav.regions = bfe_content::json::parse(REGIONS).unwrap();
    arena.ops.borrow_mut().push(defend(name("yard")));
    assert!(f4_tail::select_rules(&mut arena.w, GameFamily::Swbf2, "arena", parameters(), Vec::new()).is_ok());
    arena.run(60 * 15);
    assert!(arena.bots().unwrap().goals().next().unwrap().active);
    for i in 0..3 {
        assert!(near(&arena, i, [30.0, -25.0], 8.0), "guard {i} went to the region");
    }
}

#[test]
fn a_rebuilt_named_prop_is_found_again_and_a_handle_of_its_old_life_is_not() {
    let mast = BuildingSpec { name: "relay_mast", team: 2.0, pos: [25.0, 0.0, 0.0], health: 300.0, targetable: true };
    let mut arena = Arena::build(&guards(), Some(mast), 99, ArenaRules::Goals(Vec::new()));
    let handle = ObjectHandle::Prop(arena.building_handle.clone().unwrap());
    let destroy = |target| Op::Add { team: 1, kind: "Destroy", weight: 1.0, target, extra: StoredArg::None };
    arena.ops.borrow_mut().extend([destroy(name("relay_mast")), destroy(StoredArg::Object(handle.clone())), destroy(StoredArg::Placement(handle))]);
    arena.activate();
    arena.run(30);
    let active = |arena: &mut Arena| arena.bots().unwrap().goals().map(|g| g.active).collect::<Vec<_>>();
    assert_eq!(active(&mut arena), vec![true, true, true]);
    arena.ops.borrow_mut().push(Op::Health { name: "relay_mast", value: 0.0 });
    arena.run(60);
    assert_eq!(active(&mut arena), vec![false, false, false], "all suspend while the mast is down");
    arena.ops.borrow_mut().push(Op::Health { name: "relay_mast", value: 300.0 });
    arena.run(90);
    let bots = arena.bots().unwrap();
    let goals: Vec<_> = bots.goals().copied().collect();
    assert_eq!(goals.iter().map(|g| g.active).collect::<Vec<_>>(), vec![true, false, true], "the name and saved placement follow the rebuilt mast");
    assert_eq!(bots.target(goals[1].slot), Some(&Resolved::Missing), "the handle names the old life");
    assert_eq!(goals[0].kind, GoalKind::Destroy);
    assert_eq!(goals[0].assigned + goals[2].assigned, 3, "the free bots took the resumed goal");
}

#[test]
fn unchanged_goals_are_looked_up_twice_a_second_and_a_changed_table_at_once() {
    let mast = BuildingSpec { name: "relay_mast", team: 2.0, pos: [25.0, 0.0, 0.0], health: 1.0e9, targetable: true };
    let initial_buildings = crate::ai::goals::census::building_lookups();
    let mut arena = Arena::build(&guards(), Some(mast), 99, ArenaRules::Goals(vec![defend(name("relay_mast"))]));
    arena.activate();
    arena.run(30);
    let before = crate::ai::goals::census::resolves();
    arena.run(600);
    assert_eq!(crate::ai::goals::census::building_lookups().wrapping_sub(initial_buildings), 1);
    let looked = crate::ai::goals::census::resolves().wrapping_sub(before);
    assert!((19..=21).contains(&looked), "{looked} lookups in 600 ticks");
    let before = crate::ai::goals::census::resolves();
    arena.ops.borrow_mut().push(defend(name("relay_mast")));
    arena.run(1);
    assert_eq!(crate::ai::goals::census::resolves().wrapping_sub(before), 1, "a table change is looked up on its tick");
}

#[test]
fn a_region_install_waits_for_the_admitted_map() {
    let mut arena = Arena::build_full(&guards(), None, 99, ArenaRules::Goals(vec![]), false, Some(REGIONS));
    arena.activate();
    f4_tail::select_rules(&mut arena.w, GameFamily::Swbf1, "conquest", Default::default(), vec![]).unwrap();
    arena.ops.borrow_mut().push(defend(name("yard")));
    let ai = arena.w.ai.take_battle().unwrap();
    assert!(f4_tail::select_rules(&mut arena.w, GameFamily::Swbf2, "arena", parameters(), vec![]).is_err());
    arena.w.ai.return_battle(ai);
    f4_tail::select_rules(&mut arena.w, GameFamily::Swbf2, "arena", parameters(), vec![]).unwrap();
    arena.run(60);
    assert!(arena.bots().unwrap().goals().any(|g| g.active && g.assigned == 3));
}

#[test]
fn recorded_map_centres_survive_rule_replacement_without_a_navigation_graph() {
    use crate::battle::rules::Selection;
    use crate::world::admit::rows::battle::rule_selection;
    let mut a = Arena::build(&guards(), None, 99, ArenaRules::Goals(vec![]));
    a.activate();
    a.w.ai.battle_mut().unwrap().state.navigation.nav.regions = bfe_content::Value::Null;
    a.ops.borrow_mut().push(defend(name("yard")));
    let selection = Selection { family: GameFamily::Swbf2, mode: "arena".into(), parameters: parameters() };
    let map = bfe_content::json::parse(REGIONS).unwrap();
    let record = rule_selection::encode(&selection, vec![], map.as_array(), &[], false, |_, name| a.w.sim.strings.intern_str(name));
    rule_selection::apply(&mut a.w, &record).unwrap();
    a.run(60);
    assert!(a.bots().unwrap().goals().any(|g| g.active && g.assigned == 3));
    let ai = a.w.ai.take_battle().unwrap();
    let empty = rule_selection::encode(&selection, vec![], Some(&[]), &[], false, |_, name| a.w.sim.strings.intern_str(name));
    assert!(rule_selection::apply(&mut a.w, &empty).is_err());
    a.w.ai.return_battle(ai);
    a.ops.borrow_mut().push(defend(name("yard")));
    f4_tail::select_rules(&mut a.w, selection.family, &selection.mode, selection.parameters, vec![]).unwrap();
    a.run(60);
    assert!(a.bots().unwrap().goals().any(|g| g.active && g.assigned == 3));
}

fn flag_arena(carrier: usize) -> Arena {
    use crate::battle::ctf::{Ctf, FlagHome, Gameplay};
    let mut units = guards();
    units[2].pos = [-90., 0., 0.];
    units[carrier].pos = [80.0, 0.0, 0.0];
    units[carrier].human = true;
    let offense = Op::Add { team: 1, kind: "CTFOffense", weight: 1.0, target: name("yard"), extra: name("banner") };
    let mut arena = Arena::build_full(&units, None, 99, ArenaRules::Goals(vec![offense]), false, Some(REGIONS));
    arena.activate();
    let home = [-20.0, 0.0, 0.0];
    let region = crate::gen::RegionDesc {
        r#type: crate::gen::RegionType::Sphere, matrix: None, center: Some(home.to_vec()), size: vec![3.0; 3],
    };
    let mut ctf = Ctf::new(vec![("stand".into(), region)], vec![FlagHome { name: "banner".into(), home, ..Default::default() }]);
    ctf.gameplay = Gameplay::OneFlag;
    ctf.flags[0].home_region = Some(0);
    ctf.flags[0].carrier = Some(arena.w.sim.store.battle.characters[carrier]);
    ctf.flags[0].position = units[carrier].pos;
    ctf.flags[0].hold_left = 180.0;
    arena.w.event_rules_mut().unwrap().admit_ctf(Some(Box::new(ctf)));
    arena
}

#[test]
fn enhanced_flag_offense_reaches_the_stand_before_patrolling() {
    let mut arena = flag_arena(1);
    let options = &mut arena.w.ai.battle_mut().unwrap().runtime.core.options;
    options.swbf2 = true;
    options.bind.enhanced = true;
    arena.run(60);
    assert_eq!(arena.bots().unwrap().observe(0), ("ctfOffense", "defend"));
    assert_eq!(arena.bots().unwrap().observe(2), ("ctfOffense", "attack"));
}

#[test]
fn flag_offense_patrols_the_empty_stand_and_returns_when_the_flag_drops() {
    let mut arena = flag_arena(1);
    arena.run(60);
    assert_eq!(arena.bots().unwrap().observe(0), ("ctfOffense", "defend"));
    let flag = &mut arena.w.event_rules_mut().unwrap().ctf_mut().unwrap().flags[0];
    flag.carrier = None;
    flag.position = [0.0, 0.0, 15.0];
    flag.dropped = true;
    flag.dropped_left = 60.0;
    arena.run(10);
    assert_eq!(arena.bots().unwrap().observe(0), ("ctfOffense", "attack"));
}

#[test]
fn navigation_knows_who_carries_a_flag() {
    let mut arena = flag_arena(1);
    let battle = arena.w.ai.battle_mut().unwrap();
    let mut swbf2 = crate::ai::nav::swbf2::Swbf2Nav::new(None, Default::default(), 0);
    swbf2.reserve_controls(battle.state.navigation.nav.controls.len());
    battle.state.navigation.nav.swbf2 = Some(Box::new(swbf2));
    arena.run(2);
    let carrier = arena.w.sim.store.battle.characters[1];
    let carriers = |arena: &mut Arena| arena.w.ai.battle_mut().unwrap().state.navigation.nav.swbf2.as_ref().unwrap().carriers.clone();
    assert_eq!(carriers(&mut arena), [carrier]);
    // A map without terrain has the marks of a space battle, though soldiers carry its flag.
    arena.w.event_rules_mut().unwrap().ctf_mut().unwrap().space = true;
    arena.run(1);
    assert_eq!(carriers(&mut arena), [carrier]);
    let flag = &mut arena.w.event_rules_mut().unwrap().ctf_mut().unwrap().flags[0];
    flag.carrier = None;
    flag.position = [0.0, 0.0, 15.0];
    flag.dropped = true;
    flag.dropped_left = 60.0;
    arena.run(2);
    assert!(carriers(&mut arena).is_empty());
    let flags = |arena: &mut Arena| arena.w.ai.battle_mut().unwrap().state.navigation.nav.swbf2.as_ref().unwrap().flag_battle;
    assert!(flags(&mut arena), "a flag that nobody carries is still one to walk for");
    arena.w.event_rules_mut().unwrap().admit_ctf(None);
    arena.run(1);
    assert!(!flags(&mut arena));
}

#[test]
fn navigation_follows_a_carrier_after_removed_flags_and_forgets_the_last_flag() {
    use crate::battle::ctf::{Ctf, FlagHome};
    let mut arena = flag_arena(1);
    let battle = arena.w.ai.battle_mut().unwrap();
    let mut nav = crate::ai::nav::swbf2::Swbf2Nav::new(None, Default::default(), 0);
    nav.reserve_controls(battle.state.navigation.nav.controls.len());
    battle.state.navigation.nav.swbf2 = Some(Box::new(nav));
    let carrier = arena.w.sim.store.battle.characters[1];
    let ctf = arena.w.event_rules_mut().unwrap().ctf_mut().unwrap();
    let mut old = Ctf::new(vec![], vec![FlagHome::default(); 4]).flags;
    for flag in &mut old {
        flag.removed = true;
    }
    ctf.flags.splice(..0, old);
    arena.run(2);
    let nav = arena.w.ai.battle_mut().unwrap().state.navigation.nav.swbf2.as_ref().unwrap();
    assert!(nav.flag_battle && nav.carriers.contains(&carrier));
    let flag = &mut arena.w.event_rules_mut().unwrap().ctf_mut().unwrap().flags[4];
    flag.removed = true;
    flag.carrier = None;
    arena.run(2);
    let nav = arena.w.ai.battle_mut().unwrap().state.navigation.nav.swbf2.as_ref().unwrap();
    assert!(!nav.flag_battle && !nav.carriers.contains(&carrier));
}

#[test]
fn flag_pursuit_keeps_a_detour_until_the_next_check_but_reacts_to_a_drop() {
    use crate::ai::nav::barriers::{barrier_from_record, BarrierRecord, BarrierSet};
    let mut arena = flag_arena(3);
    let wall = BarrierRecord {
        name: None, flags: 1., size: [1., 5., 10.],
        xfrm: [1., 0., 0., 0., 1., 0., 0., 0., 1., 20., 0., 0.],
    };
    arena.w.ai.battle_mut().unwrap().state.navigation.nav.barriers = BarrierSet::new(vec![barrier_from_record(&wall, 0).unwrap()]);
    arena.run(60);
    let dest = |arena: &mut Arena| arena.bots().unwrap().test_walk_dest(0).unwrap();
    let first = dest(&mut arena);
    assert_eq!(first.x, 80.);
    let u = arena.w.sim.store.unit.get_mut(arena.units[3]).unwrap();
    let crate::gen::UnitBody::Soldier(s) = &mut u.soldier else { unreachable!() };
    s.position[2] = 12.;
    s.previous = s.position;
    s.settled = s.position;
    arena.run(30);
    assert_eq!(dest(&mut arena), first, "the carrier moved while the bot was taking the detour");
    arena.run(180);
    assert_eq!(dest(&mut arena).z, 12., "the pursuit updates even while the route is active");
    let flag = &mut arena.w.event_rules_mut().unwrap().ctf_mut().unwrap().flags[0];
    flag.carrier = None;
    flag.position = [0., 0., -10.];
    flag.dropped = true;
    flag.dropped_left = 60.;
    arena.run(10);
    assert_eq!(dest(&mut arena).z, -10.);
}
