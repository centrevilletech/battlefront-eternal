//! Focused checks of the port against the JavaScript's answers on the
//! same inputs (the values below are src/ai's, under Node 24.22). The
//! full operation-by-operation gate is tools/nav-twin.mjs with the
//! nav-twin binary.

use super::barriers::{barrier_from_record, BarrierRecord, BarrierSet, Work};
use super::graph::{ArcRecord, GraphRecord, HubRecord, NavGraph};
use super::math::Vec3;
use super::planner::PathStore;
use super::search::{BarrierSearch, OpenHeap, SearchNode};
use crate::ai::random::ClassicRandom;

#[test]
fn classic_random_draws_as_the_javascript() {
    let mut r = ClassicRandom::new(12345.0);
    let next: Vec<u32> = (0..5).map(|_| r.next()).collect();
    assert_eq!(next, [71042361, 2726923020, 483059959, 2355134194, 3364919450]);
    let uniforms: Vec<u64> = (0..3).map(|_| r.uniform().to_bits()).collect();
    assert_eq!(
        uniforms,
        [0.74379026889801025f64.to_bits(), 0.073668837547302246f64.to_bits(), 0.46029198169708252f64.to_bits()]
    );
    let ints: Vec<f64> = (0..5).map(|_| r.int(-2.0, 7.0)).collect();
    assert_eq!(ints, [7.0, 7.0, 4.0, 2.0, 2.0]);
    assert_eq!(r.seed(), 1818069995);
}

#[test]
fn open_heap_ties_come_out_as_the_javascripts() {
    let mut heap = OpenHeap::new(8);
    let mut nodes: Vec<SearchNode> = (1..=4).map(|x| SearchNode { x: x as f64, y: 0.0, z: 0.0, g: 0.0, parent: None, heap: 0 }).collect();
    heap.push(&mut nodes, 0, 5.0);
    heap.push(&mut nodes, 1, 5.0);
    heap.push(&mut nodes, 2, 7.0);
    heap.push(&mut nodes, 3, 5.0);
    let pops: Vec<f64> = (0..4)
        .map(|_| {
            let i = heap.pop(&mut nodes).expect("node");
            nodes[i].x
        })
        .collect();
    assert_eq!(pops, [3.0, 4.0, 1.0, 2.0]);
}

fn one_barrier_set() -> BarrierSet {
    let record = BarrierRecord {
        name: Some("b".into()),
        xfrm: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0],
        size: [2.0, 0.0, 2.0],
        flags: 63.0,
    };
    BarrierSet::new(vec![barrier_from_record(&record, 0).expect("barrier")])
}

#[test]
fn a_leap_probe_from_inside_a_barrier_starts_at_its_nearest_free_edge() {
    let mut set = one_barrier_set();
    let inside = Vec3::new(0.5, 0.0, 0.0);
    let away = Vec3::new(25.0, 0.0, 0.0);
    assert!(set.segment_blocked(inside, away, 0.5, 1, None), "the bare segment test refuses any probe from inside");
    assert!(set.leap_clear(inside, away, 0.5, 1), "the start moves to the near edge, the way out is free");
    assert!(!set.leap_clear(Vec3::new(-10.0, 0.0, 0.0), Vec3::new(15.0, 0.0, 0.0), 0.5, 1), "a probe across it stays blocked");
    assert!(!set.leap_clear(inside, Vec3::new(-25.0, 0.0, 0.0), 0.5, 1), "from the near edge back across the barrier is blocked");
}

#[test]
fn barrier_search_finds_the_javascripts_path() {
    let mut barriers = one_barrier_set();
    let mut store = PathStore::new(900.0, 7200.0);
    let mut search = BarrierSearch::new(None, None);
    assert!(search.begin(&mut barriers, &store, Vec3::new(-10.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0), 0.5, 63));
    let mut work = Work { count: 0.0, cap: 100000.0 };
    search.step(&mut barriers, &mut work);
    assert!(search.finished && search.success);
    assert_eq!(work.count, 7.0);
    let path = search.reconstruct(&mut store).expect("path");
    let points: Vec<(f64, f64, f64)> = store.paths[path].nodes.iter().map(|n| (n.x, n.y, n.z)).collect();
    assert_eq!(points, [(-10.0, 0.0, 0.0), (-3.0, 0.0, 3.0), (3.0, 0.0, 3.0), (10.0, 0.0, 0.0)]);
}

#[test]
fn graph_attach_and_select_follow_the_tables() {
    // Two hubs joined by one arc; the only route either way is slot 0 at
    // weight 31, in every table.
    let hubs = vec![
        HubRecord { name: None, position: [0.0, 0.0, 0.0], radius: 5.0, arcs: vec![0.0, 255.0, 255.0, 255.0, 255.0, 255.0, 255.0, 255.0] },
        HubRecord { name: None, position: [20.0, 0.0, 0.0], radius: 5.0, arcs: vec![0.0, 255.0, 255.0, 255.0, 255.0, 255.0, 255.0, 255.0] },
    ];
    let arcs = vec![ArcRecord { name: None, hubs: [0.0, 1.0], mask: 63.0 }];
    let mut words = vec![0u32; 5 * 2 * 2];
    for from in 0..2 {
        for t in 0..5 {
            words[(from * 5 + t) * 2 + (1 - from)] = 31 << 3;
        }
    }
    let record = GraphRecord { info: [2.0, 1.0], hubs, arcs, tables: Some(5.0) };
    let mut graph = NavGraph::new(&record, words).expect("graph");
    let inside = graph.attach(Vec3::new(1.0, 0.0, 0.0), 1);
    assert_eq!((inside.kind, inside.hub), (1, Some(0)));
    let midway = graph.attach(Vec3::new(10.0, 4.0, 0.0), 1);
    assert_eq!((midway.kind, midway.arc), (2, Some(0)));
    let mut random = ClassicRandom::new(7.0);
    assert_eq!(graph.select(None, 0, 1, 1, &mut random), Some(0));
    // Flyer-only masks have no table and are reported, not routed.
    assert_eq!(graph.select(None, 0, 1, 32, &mut random), None);
    assert_eq!(graph.reports.len(), 1);
}

#[test]
fn a_four_times_turn_rate_asks_a_quarter_of_the_turn_and_saturates_at_the_same_limit() {
    use super::analogs::{analogs, analogs_with_turn};
    use super::units::{kind, NavUnit, SoldierView};
    let mut unit = NavUnit::new(0, kind::SOLDIER, Vec3::default());
    unit.soldier = Some(SoldierView { aim_yaw: Some(0.0), max_turn: Some(2.0), ..Default::default() });
    let dt = 1.0 / 60.0;
    let small = Vec3::new(-0.01, 0.0, 1.0);
    let once = analogs(&unit, None, Some(small), dt, false, None);
    assert_eq!(once.turn.to_bits(), analogs_with_turn(&unit, None, Some(small), dt, false, None, 1.0, false).turn.to_bits());
    let four = analogs_with_turn(&unit, None, Some(small), dt, false, None, 4.0, false);
    assert!(once.turn.abs() < 1.0 && once.turn != 0.0, "{}", once.turn);
    assert!((four.turn - once.turn / 4.0).abs() < 1e-12, "{} {}", four.turn, once.turn);
    let behind = Vec3::new(-1.0, 0.0, -1.0);
    for (scale, facing, limit) in [(1.0, false, 1.0), (4.0, false, 1.0), (4.0, true, 2.0)] {
        let wide = analogs_with_turn(&unit, None, Some(behind), dt, facing, None, scale, false);
        assert_eq!(wide.turn.abs(), limit);
    }
}

#[test]
fn a_droideka_walking_its_route_looks_level_at_its_steering_point_only_with_the_level_look() {
    use super::analogs::analogs_with_turn;
    use super::control::MovementRequest;
    use super::units::{kind, NavUnit, SoldierView};
    let at = Vec3::new(0.0, 3.0, 0.0);
    let mut unit = NavUnit::new(0, kind::DROIDEKA, at);
    unit.origin = Some(Vec3::new(0.0, 4.8, 0.0));
    let mut request = MovementRequest::default();
    // A stride ahead and a little to the right, at the feet's height, as the lookahead puts it.
    let steer = Vec3::new(0.5, 3.0, 2.5);
    request.write(steer, Vec3::new(5.0, 3.0, 25.0), Vec3::new(0.0, 0.0, 1.0), 0.0, -1.0, 1.0);
    let dt = 1.0 / 60.0;
    for pitch in [0.0, -0.2, -25f64.to_radians()] {
        unit.soldier = Some(SoldierView { aim_yaw: Some(0.0), aim_pitch: Some(pitch), max_turn: Some(1.25), ..Default::default() });
        let floor = analogs_with_turn(&unit, Some(&request), None, dt, false, None, 1.0, false);
        let level = analogs_with_turn(&unit, Some(&request), None, dt, false, None, 1.0, true);
        // The turn toward the point and the walk are the same either way.
        assert_eq!((floor.turn.to_bits(), floor.forward.to_bits()), (level.turn.to_bits(), level.forward.to_bits()));
        assert!(level.turn != 0.0 && level.forward > 0.0, "{level:?}");
        // At the floor point the aim keeps pitching down; looking level it comes back up, and holds at level.
        assert!(floor.pitch < 0.0, "{pitch} {floor:?}");
        if pitch == 0.0 {
            assert!(level.pitch.abs() < 1e-9, "{level:?}");
        } else {
            assert!(level.pitch > 0.0, "{pitch} {level:?}");
        }
    }
    // A target in sight: the turn and the walk still follow the route, the pitch goes up or down to the target.
    unit.soldier = Some(SoldierView { aim_yaw: Some(0.0), aim_pitch: Some(0.0), max_turn: Some(1.25), ..Default::default() });
    let without = analogs_with_turn(&unit, Some(&request), None, dt, false, None, 1.0, true);
    let above = analogs_with_turn(&unit, Some(&request), Some(Vec3::new(-8.0, 12.0, 20.0)), dt, false, None, 1.0, true);
    let below = analogs_with_turn(&unit, Some(&request), Some(Vec3::new(9.0, -2.0, 15.0)), dt, false, None, 1.0, true);
    for with_target in [above, below] {
        assert_eq!((with_target.turn.to_bits(), with_target.forward.to_bits()), (without.turn.to_bits(), without.forward.to_bits()));
    }
    assert!(above.pitch > 0.0 && below.pitch < 0.0, "{above:?} {below:?}");
    // Without the level look a target changes nothing: the route's point wins.
    let floor_target = analogs_with_turn(&unit, Some(&request), Some(Vec3::new(-8.0, 12.0, 20.0)), dt, false, None, 1.0, false);
    assert_eq!(floor_target, analogs_with_turn(&unit, Some(&request), None, dt, false, None, 1.0, false));
}

/// Two decks 17 m apart with one ramp at the far end; every hub is authored at the lower deck's height, as on
/// Cloud City. Hub 0 is the upper deck, 1 the ramp, 2 the lower deck; the decks are 12 m apart on the map.
fn two_decks() -> super::Nav {
    decks(31 << 3)
}

/// The two decks with `out` as the lower deck's route word.
fn decks(out: u32) -> super::Nav {
    let hub = |position: [f64; 3], arcs: [f64; 2]| HubRecord {
        name: None, position, radius: 3.0, arcs: arcs.into_iter().chain([255.0; 6]).collect(),
    };
    let hubs = vec![hub([0.0, 0.0, 0.0], [0.0, 255.0]), hub([100.0, 0.0, 6.0], [0.0, 1.0]), hub([0.0, 0.0, 12.0], [1.0, 255.0])];
    let arcs = vec![
        ArcRecord { name: None, hubs: [0.0, 1.0], mask: 63.0 },
        ArcRecord { name: None, hubs: [1.0, 2.0], mask: 63.0 },
    ];
    let mut words = vec![0u32; 5 * 3 * 3];
    for (from, to, slot) in [(0, 1, 0), (0, 2, 0), (1, 0, 0), (1, 2, 1), (2, 1, 0), (2, 0, 0)] {
        for table in 0..5 {
            words[(from * 5 + table) * 3 + to] = if from == 2 { out } else { 31 << 3 | slot };
        }
    }
    let mut nav = super::Nav::empty(super::PlannerOptions::default());
    nav.graph = Some(NavGraph::new(&GraphRecord { info: [3.0, 2.0], hubs, arcs, tables: Some(5.0) }, words).expect("graph"));
    nav
}

#[test]
fn an_enhanced_walk_to_the_deck_above_takes_the_ramp_and_a_classic_one_ends_under_it() {
    let (below, above) = (Vec3::new(0.0, 0.0, 12.0), Vec3::new(0.0, 17.0, 0.0));
    let mut nav = two_decks();
    assert_eq!(nav.walk_distance(below, above, 1), None, "Classic measures flat distances");
    nav.by_floor = true;
    let walk = nav.walk_distance(below, above, 1).unwrap();
    assert!((200.0..201.0).contains(&walk), "over the ramp: {walk}");
    assert_eq!(nav.walk_distance(below, Vec3::new(1.0, 0.0, 12.0), 1), Some(1.0));
    // One hub, or a hub and its own link: straight, not by the hub's centre.
    let edge = Vec3::new(0.0, 0.0, 14.5);
    assert_eq!(nav.walk_distance(edge, edge, 1), Some(0.0));
    assert_eq!(nav.walk_distance(edge, Vec3::new(20.0, 0.0, 14.5), 1), Some(20.0));
    assert_eq!(nav.walk_distance(Vec3::new(20.0, 0.0, 14.5), edge, 1), Some(20.0));
    // Flyers have no routing table.
    assert_eq!(nav.walk_distance(below, above, 32), None);
    for (by_floor, goal, routed) in [(false, above, false), (true, above, true), (true, Vec3::new(0.0, 5.0, 0.0), false)] {
        let mut nav = two_decks();
        nav.by_floor = by_floor;
        let mut helper = super::goto::GroundGoto::new(nav.new_control());
        let mut unit = super::units::NavUnit::new(1, super::units::kind::SOLDIER, below);
        nav.ground_goto(&mut helper, &mut unit, &mut super::swbf2::tests::TestWorld::new(7), goal, super::goto::GotoMode::Route);
        assert_eq!(helper.cursor.is_some(), routed, "by floor {by_floor}, to {goal:?}");
    }
}

#[test]
fn damaged_routes_fall_back_to_the_flat_distance_and_the_local_walk() {
    let (below, above) = (Vec3::new(0.0, 0.0, 12.0), Vec3::new(0.0, 17.0, 0.0));
    // No route from the lower deck, an unused slot; and a first choice without weight before a good one.
    for (word, walks) in [(0, false), (255, false), ((31 << 3) << 8 | 1, true)] {
        let mut nav = decks(word);
        nav.by_floor = true;
        assert_eq!(nav.walk_distance(below, above, 1).is_some(), walks, "{word:#x}");
        let mut helper = super::goto::GroundGoto::new(nav.new_control());
        let mut unit = super::units::NavUnit::new(1, super::units::kind::SOLDIER, below);
        nav.ground_goto(&mut helper, &mut unit, &mut super::swbf2::tests::TestWorld::new(7), above, super::goto::GotoMode::Route);
        assert_eq!(helper.cursor.is_some(), walks, "{word:#x}");
    }
}

#[test]
fn a_damaged_alternative_cannot_send_the_cursor_to_an_unused_arc() {
    // The main route names slot 0. The alternate points at an unused slot.
    let mut nav = decks((30 << 3 | 7) << 8 | (1 << 3));
    nav.by_floor = true;
    let below = Vec3::new(0.0, 0.0, 12.0);
    let above = Vec3::new(0.0, 17.0, 0.0);
    assert!(nav.walk_distance(below, above, 1).is_some());
    let mut helper = super::goto::GroundGoto::new(nav.new_control());
    let mut unit = super::units::NavUnit::new(1, super::units::kind::SOLDIER, below);
    nav.ground_goto(&mut helper, &mut unit, &mut super::swbf2::tests::TestWorld::new(7), above, super::goto::GotoMode::Route);
    assert_eq!(nav.graph.as_mut().unwrap().select(None, 2, 0, 1, &mut ClassicRandom::new(7.0)), None);
}
