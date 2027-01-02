//! Target health-bar tests for ground hulls, mounted seats, turrets, and
//! prepared stock/pack vehicle rosters (Refs #529).
use super::{Hud, Prepared};
use crate::online::{
    collision::{Bodies, Geometry},
    hud_target::{Aimed, Reticle, Targets},
    input::Sender,
    props::Props,
    radar::Teams,
    receiver::{Own, Receiver},
    replay::Replay,
};
use bfe_content::install::CollisionKernel;
use bfe_family::GameFamily;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_render::hud_model::HudModel;
use bfe_sim::collision::CollisionOwner;
use std::path::PathBuf;

fn make_box_tree(collision: &mut CollisionOwner, lo: [f32; 3], hi: [f32; 3]) -> u32 {
    let [x0, y0, z0] = lo;
    let [x1, y1, z1] = hi;
    let vertices: [f32; 24] = [
        x0, y0, z0, x1, y0, z0, x1, y1, z0, x0, y1, z0,
        x0, y0, z1, x1, y0, z1, x1, y1, z1, x0, y1, z1,
    ];
    let indices: [u32; 36] = [
        0, 2, 1, 0, 3, 2, // -z
        4, 5, 6, 4, 6, 7, // +z
        0, 1, 5, 0, 5, 4, // -y
        2, 3, 7, 2, 7, 6, // +y
        0, 4, 7, 0, 7, 3, // -x
        1, 2, 6, 1, 6, 5, // +x
    ];
    let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
    let positions = collision.positions(&vertices);
    collision.tree(positions, &indices, &bvh)
}

fn empty_world(collision: &mut CollisionOwner) -> u32 {
    let empty = collision.positions(&[]);
    let tree = collision.tree(empty, &[], &bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&[]), &[]));
    collision.world(tree, -1, -1)
}

fn standard_teams() -> Teams {
    let mut relations = [[-1.; 8]; 8];
    for (team, row) in relations.iter_mut().enumerate() {
        row[0] = 0.;
        row[team] = 1.;
    }
    relations[0].fill(0.);
    Teams::fixture(relations, [false; 8])
}

fn vehicle_row(id: u32, generation: u32, class_id: usize, team: u8, pos: [f64; 3], health: f64) -> [f64; r::STRIDE] {
    let mut row = [0.; r::STRIDE];
    row[r::KIND] = k::VEHICLE as f64;
    row[r::ID] = f64::from(id);
    row[r::GENERATION] = f64::from(generation);
    row[r::CLASS_ID] = class_id as f64;
    row[r::TEAM] = f64::from(team);
    row[r::HEALTH] = health;
    row[r::SEAT_COUNT] = 2.;
    row[r::POSITION..r::POSITION + 3].copy_from_slice(&pos);
    row[r::QUATERNION + 3] = 1.;
    row
}

fn rifle_aimed() -> Aimed {
    let def = bfe_content::json::parse(r#"{"ReticleRange":200}"#).unwrap();
    Aimed { reticle: Reticle::new_for_family(GameFamily::Swbf2, &def), lock: (-1., 0.) }
}

fn invented_replay(tag: &str) -> (PathBuf, Replay) {
    let dir = std::env::temp_dir().join(format!("bfe-target-bars-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("content");
    let folder = GameFamily::Swbf2.content_dir(&root);
    crate::online::replay::invented_content::invented_battle(&folder);
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
    let replay = Replay::new(&content).unwrap();
    (dir, replay)
}

#[test]
fn local_mounted_present_updates_vehicle_bodies_and_hides_own_hull() {
    let (dir, mut replay) = invented_replay("local-mounted");
    let class_id = 1usize;
    let bounds = [-2., 0., -2., 2., 2., 2.];
    {
        let mut coll = replay.collision.borrow_mut();
        let tree = make_box_tree(&mut coll, [-2., 0., -2.], [2., 2., 2.]);
        let world = replay.world;
        replay.fleet.bodies = Bodies::new(
            &mut coll,
            world,
            &[Geometry { class: class_id, tree, bounds, leans: true }],
            0,
        );
    }

    let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
    receiver.control_family = GameFamily::Swbf2;
    receiver.enable_local_infantry_view();
    receiver.own = Own { id: 1., generation: 1., team: 1, alive: true, tick: 10., ..Default::default() };
    receiver.infantry_view.as_mut().unwrap().publish(&receiver.own);

    // Two initial vehicles: own vehicle at z=0, enemy target vehicle at z=-20.
    receiver.set_test_row(1, vehicle_row(10, 1, class_id, 1, [0., 0., 0.], 1000.));
    receiver.set_test_row(2, vehicle_row(11, 1, class_id, 2, [0., 0., -20.], 800.));

    let mut hud = Hud::empty_for_test();
    hud.radar = standard_teams();
    hud.max_health = vec![100., 1000.];
    hud.aimed = [Some(rifle_aimed()), None];
    let mut model = HudModel::new();
    let sender = Sender::new(&[]);

    // Frame 1: on foot (simulate initial bodies update).
    {
        let mut coll = replay.collision.borrow_mut();
        replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
    }
    receiver.corrections = 1;
    // Aiming from behind vehicle 10 (z=+6) toward vehicle 11 (z=-20) while on foot:
    // vehicle 10 is in the way, so target is vehicle 10.
    hud.target_in(&mut model, &receiver, &replay, Some(([0., 1., 6.], [0., 0., -1.])));
    assert_eq!(hud.panel_hover(&receiver).map(|h| h.key), Some((10, 1)));

    // Frame 2: player boards vehicle 10 in Instant Action (present_local).
    receiver.own.mount = Some((10, 1, 0));
    receiver.own.mount_kind = k::VEHICLE;
    receiver.own.tick = 11.;
    replay.present_local(&receiver, &sender, 1. / 60.);
    receiver.corrections = 2;
    // Chase camera sits behind own vehicle 10 (z=+6) looking through it at enemy vehicle 11 (z=-20).
    hud.target_in(&mut model, &receiver, &replay, Some(([0., 1., 6.], [0., 0., -1.])));
    assert_eq!(
        hud.panel_hover(&receiver).map(|h| h.key),
        Some((11, 1)),
        "own vehicle body must be disabled in local Instant Action when mounted"
    );

    // Frame 3: while still mounted, a 3rd vehicle spawns at x=10, z=-20.
    receiver.set_test_row(3, vehicle_row(12, 1, class_id, 0, [10., 0., -20.], 500.));
    receiver.own.tick = 12.;
    replay.present_local(&receiver, &sender, 1. / 60.);
    receiver.corrections = 3;
    hud.target_in(&mut model, &receiver, &replay, Some(([10., 1., 6.], [0., 0., -1.])));
    assert_eq!(
        hud.panel_hover(&receiver).map(|h| h.key),
        Some((12, 1)),
        "newly spawned vehicle must get a collision body while player stays mounted"
    );

    // Frame 4: playing as a droideka in local Instant Action (walker=true, unmounted).
    receiver.own.mount = None;
    receiver.own.mount_kind = 0;
    receiver.own.walker = true;
    receiver.set_test_row(4, vehicle_row(13, 1, class_id, 2, [-10., 0., -20.], 600.));
    receiver.own.tick = 13.;
    replay.present_local(&receiver, &sender, 1. / 60.);
    receiver.corrections = 4;
    hud.target_in(&mut model, &receiver, &replay, Some(([-10., 1., 6.], [0., 0., -1.])));
    assert_eq!(
        hud.panel_hover(&receiver).map(|h| h.key),
        Some((13, 1)),
        "droideka in local Instant Action must see newly spawned vehicles"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A building that falls while the player drives stops standing in his camera's and his sight's way.
#[test]
fn a_building_that_falls_while_the_player_drives_no_longer_blocks_his_sight() {
    let (dir, mut replay) = invented_replay("local-props");
    let wall = {
        let mut coll = replay.collision.borrow_mut();
        let tree = make_box_tree(&mut coll, [-3., 0., -11.], [3., 4., -10.]);
        let wall = coll.body_new(tree, 0) as u32;
        coll.io_mut()[20..26].copy_from_slice(&[-3., 0., -11., 3., 4., -10.]);
        coll.body_set(wall);
        let world = &mut coll.state.worlds[replay.world as usize];
        world.order.push(wall);
        world.version += 1;
        coll.enable_body(wall, true);
        wall
    };
    replay.set_test_props(Props::for_test_buildings(&[(0, wall)]));
    replay.fleet.bodies = Bodies::new(&mut replay.collision.borrow_mut(), replay.world, &[], 0);
    let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
    receiver.control_family = GameFamily::Swbf2;
    receiver.enable_local_infantry_view();
    receiver.own = Own { id: 1., generation: 1., team: 1, alive: true, tick: 10., mount: Some((10, 1, 0)), mount_kind: k::VEHICLE, ..Default::default() };
    receiver.infantry_view.as_mut().unwrap().publish(&receiver.own);
    let sender = Sender::new(&[]);
    for (look, stands) in [(0, true), (1, false)] {
        receiver.building_looks = vec![Some(look)];
        replay.present_local(&receiver, &sender, 1. / 60.);
        assert_eq!(replay.collision.borrow().body_enabled(wall), stands, "look {look}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bodies_pool_accommodates_many_vehicle_classes_and_multiple_hulls() {
    let mut collision = Box::new(CollisionOwner::new());
    let world = empty_world(&mut collision);
    let tree = make_box_tree(&mut collision, [-1., 0., -1.], [1., 2., 1.]);
    let bounds = [-1., 0., -1., 1., 2., 1.];
    // 42 vehicle classes (matching a dense mod map) previously left 64 / 42 = 1 slot per class.
    let geometries: Vec<Geometry> = (1..=42)
        .map(|class| Geometry { class, tree, bounds, leans: true })
        .collect();
    let mut bodies = Bodies::new(&mut collision, world, &geometries, 0);
    let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
    for i in 0..6u32 {
        receiver.set_test_row(
            i as usize + 1,
            vehicle_row(100 + i, 1, 7, 0, [f64::from(i) * 10., 0., -20.], 1000.),
        );
    }
    bodies.frame(&receiver, &mut collision, world);
    assert_eq!(bodies.refused, 0, "crowded class must not exhaust collision bodies");
    for i in 0..6u32 {
        assert!(bodies.hull((100 + i, 1)).is_some(), "hull {} missing body", 100 + i);
    }
}

#[test]
fn turret_gunner_sight_ignores_own_turret_body_for_vehicles_and_buildings() {
    let (dir, mut replay) = invented_replay("turret-sight");
    let class_id = 1usize;
    let bounds = [-2., 0., -2., 2., 2., 2.];
    let (turret_body, bldg_body);
    {
        let mut coll = replay.collision.borrow_mut();
        let world = replay.world;
        // Turret body stands at z=0, directly in front of the chase camera at z=+6.
        let t_tree = make_box_tree(&mut coll, [-2., 0., -1.], [2., 3., 1.]);
        turret_body = coll.body_new(t_tree, 0) as u32;
        coll.io_mut()[20..26].copy_from_slice(&[-2., 0., -1., 2., 3., 1.]);
        coll.io_mut()[26..42].copy_from_slice(&three::Matrix4::default().elements);
        coll.io_mut()[42..58].copy_from_slice(&three::Matrix4::default().elements);
        coll.body_set(turret_body);
        coll.state.worlds[world as usize].order.push(turret_body);
        coll.state.worlds[world as usize].version += 1;
        coll.enable_body(turret_body, true);

        // Destructible building stands at z=-30.
        let b_tree = make_box_tree(&mut coll, [-3., 0., -31.], [3., 4., -29.]);
        bldg_body = coll.body_new(b_tree, 0) as u32;
        coll.io_mut()[20..26].copy_from_slice(&[-3., 0., -31., 3., 4., -29.]);
        coll.io_mut()[26..42].copy_from_slice(&three::Matrix4::default().elements);
        coll.io_mut()[42..58].copy_from_slice(&three::Matrix4::default().elements);
        coll.body_set(bldg_body);
        coll.state.worlds[world as usize].order.push(bldg_body);
        coll.state.worlds[world as usize].version += 1;
        coll.enable_body(bldg_body, true);

        let v_tree = make_box_tree(&mut coll, [-2., 0., -2.], [2., 2., 2.]);
        replay.fleet.bodies = Bodies::new(
            &mut coll,
            world,
            &[Geometry { class: class_id, tree: v_tree, bounds, leans: true }],
            0,
        );
    }
    replay.set_test_props(Props::for_test_buildings(&[(0, turret_body), (1, bldg_body)]));

    let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
    receiver.control_family = GameFamily::Swbf2;
    receiver.own = Own {
        id: 1.,
        generation: 1.,
        team: 1,
        alive: true,
        mount: Some((50, 1, 0)),
        mount_kind: k::TURRET,
        ..Default::default()
    };
    let mut turret_row = [0.; r::STRIDE];
    turret_row[r::KIND] = k::TURRET as f64;
    turret_row[r::ID] = 50.;
    turret_row[r::GENERATION] = 1.;
    turret_row[r::BUILDING] = 0.;
    turret_row[r::STATE] = 1.;
    turret_row[r::TEAM] = 1.;
    turret_row[r::HEALTH] = 500.;
    receiver.set_test_row(1, turret_row);
    receiver.set_test_row(2, vehicle_row(20, 1, class_id, 2, [0., 0., -15.], 900.));

    // Publish building 1's live health summary.
    let mut sum_row = [0.; r::STRIDE];
    sum_row[r::KIND] = f64::from(k::SUMMARY);
    sum_row[r::ID] = f64::from(crate::online::hud_feed::BUILDING_STATE_ID) + 1.;
    sum_row[r::SCHEMA] = 7.;
    receiver.publications.push(&sum_row, br#"[1,"built",5000,2,null,0,0,0,0,false,false]"#);

    let mut hud = Hud::empty_for_test();
    hud.radar = standard_teams();
    hud.max_health = vec![100., 1000.];
    hud.buildings = vec![(500., 0), (5000., 0)];
    hud.building_classes = vec![("turret".into(), 1), ("post".into(), 2)];
    hud.aimed = [Some(rifle_aimed()), None];
    hud.test_feed_frame(&receiver);
    let mut model = HudModel::new();

    // Update vehicle bodies directly so this test isolates turret self-occlusion (`sight_body`).
    {
        let mut coll = replay.collision.borrow_mut();
        replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
    }
    receiver.corrections = 1;
    // Aiming from behind turret (z=+6) through turret (z=0) at enemy vehicle (z=-15).
    hud.target_in(&mut model, &receiver, &replay, Some(([0., 1., 6.], [0., 0., -1.])));
    assert_eq!(
        hud.panel_hover(&receiver).map(|h| h.key),
        Some((20, 1)),
        "turret gunner must see vehicle past own turret body"
    );

    // Move vehicle aside; turret gunner must see destructible building at z=-30 past own turret body.
    receiver.set_test_row(2, vehicle_row(20, 1, class_id, 2, [50., 0., -15.], 900.));
    {
        let mut coll = replay.collision.borrow_mut();
        replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
    }
    receiver.corrections = 2;
    hud.target_in(&mut model, &receiver, &replay, Some(([0., 1., 6.], [0., 0., -1.])));
    assert_eq!(
        hud.panel_hover(&receiver).map(|h| (h.kind, h.source)),
        Some((k::TURRET, 1)),
        "turret gunner must see destructible building past own turret body"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tilted_ground_hull_and_hull_behind_low_dune_remain_targetable() {
    let mut collision = Box::new(CollisionOwner::new());
    // Low dune wall at z=0, height 1.7 m.
    let vertices = [-6., 0., 0., 6., 0., 0., 6., 1.7, 0., -6., 1.7, 0.];
    let indices = [0, 1, 2, 0, 2, 3];
    let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
    let positions = collision.positions(&vertices);
    let wall_tree = collision.tree(positions, &indices, &bvh);
    let world = collision.world(wall_tree, -1, -1);

    let hull_bounds = [-1., 0., -4., 1., 2.4, 4.];
    let hull_tree = make_box_tree(&mut collision, [-1., 0., -4.], [1., 2.4, 4.]);
    let mut bodies = Bodies::new(
        &mut collision,
        world,
        &[Geometry { class: 1, tree: hull_tree, bounds: hull_bounds, leans: true }],
        0,
    );
    let teams = standard_teams();
    let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
    receiver.control_family = GameFamily::Swbf2;
    receiver.own.team = 1;
    let aimed = rifle_aimed();
    let mut targets = Targets::new(vec![], vec![]);

    // Case A: hull behind the 1.7 m dune at z=-6. The line to its box center at y=1.2 m passes the dune at 1.5 m,
    // while its upper hull reaches y=2.4 m and is directly visible under the reticle at y=2.0 m.
    receiver.set_test_row(1, vehicle_row(30, 1, 1, 2, [0., 0., -6.], 1000.));
    bodies.frame(&receiver, &mut collision, world);
    let exposed = targets.find(
        &receiver,
        &teams,
        &bodies,
        &mut collision,
        world,
        ([0., 2.0, 10.], [0., 0., -1.]),
        (0, 1),
        [Some(aimed), None],
        &[],
        None,
    );
    assert_eq!(
        exposed.hover.map(|h| h.key),
        Some((30, 1)),
        "exposed upper hull above a low dune must show its health bar"
    );

    // Aiming into the dune below the crest must NOT see through cover.
    let hidden = targets.find(
        &receiver,
        &teams,
        &bodies,
        &mut collision,
        world,
        ([0., 0.5, 10.], [0., 0., -1.]),
        (0, 1),
        [Some(aimed), None],
        &[],
        None,
    );
    assert_eq!(hidden.hover.map(|h| h.key), None, "solid dune must still block aim into the dune");

    // Case B: ground hull pitched uphill by 25 deg on open ground (z=+15, clear of wall at z=0).
    // At +z=+4 local, pitch lifts the nose by 4 * sin(25 deg) ~= 1.69 m, up to y ~= 3.8 m,
    // well above the un-tilted box ceiling of y=2.4 m.
    let mut tilted = vehicle_row(30, 1, 1, 2, [0., 0., 15.], 1000.);
    let pitch_rad = 25.0_f64.to_radians(); // positive TILT gives Euler.x = -tilt, pitching +z nose UP
    tilted[r::TILT] = (pitch_rad * 32767. / std::f64::consts::PI).round();
    receiver.set_test_row(1, tilted);
    bodies.frame(&receiver, &mut collision, world);
    let on_nose = targets.find(
        &receiver,
        &teams,
        &bodies,
        &mut collision,
        world,
        ([0., 3.1, 30.], [0., 0., -1.]),
        (0, 1),
        [Some(aimed), None],
        &[],
        None,
    );
    assert_eq!(
        on_nose.hover.map(|h| h.key),
        Some((30, 1)),
        "pitched ground hull nose must match its tilted collision box"
    );
}

/// One hull of each row on flat ground, and what the reticle finds.
struct Range {
    collision: Box<CollisionOwner>,
    world: u32,
    bodies: Bodies,
    receiver: Box<Receiver>,
    targets: Targets,
}

impl Range {
    /// A wall 6 m either side of the middle at z = 0, as high as `wall`, and ground hulls (class 1) and
    /// flyers (class 2) 2.4 m high and 8 m long.
    fn new(wall: f32, rows: &[[f64; r::STRIDE]]) -> Self {
        let mut collision = Box::new(CollisionOwner::new());
        let tree = make_box_tree(&mut collision, [-6., 0., -0.1], [6., wall, 0.1]);
        let world = collision.world(tree, -1, -1);
        let tree = make_box_tree(&mut collision, [-1., 0., -4.], [1., 2.4, 4.]);
        let class = |class, leans| Geometry { class, tree, bounds: [-1., 0., -4., 1., 2.4, 4.], leans };
        let mut bodies = Bodies::new(&mut collision, world, &[class(1, true), class(2, false)], 0);
        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
        receiver.own.team = 1;
        for (slot, row) in rows.iter().enumerate() {
            receiver.set_test_row(slot + 1, *row);
        }
        bodies.frame(&receiver, &mut collision, world);
        Self { collision, world, bodies, receiver, targets: Targets::new(vec![], vec![]) }
    }

    /// The unit whose bar a player at z = 20 sees who looks straight ahead at `height`.
    fn bar(&mut self, height: f64, family: GameFamily, viewer: (u32, u32)) -> Option<(u32, u32)> {
        let def = bfe_content::json::parse(r#"{"ReticleRange":200,"ordnance":{"Velocity":200,"LifeSpan":1}}"#).unwrap();
        let aimed = Aimed { reticle: Reticle::new_for_family(family, &def), lock: (-1., 0.) };
        self.targets
            .find(&self.receiver, &standard_teams(), &self.bodies, &mut self.collision, self.world,
                ([0., height, 20.], [0., 0., -1.]), viewer, [Some(aimed), None], &[], None)
            .hover
            .map(|h| h.key)
    }
}

/// What must not show a bar, in the 2005 game.
#[test]
fn no_bar_through_walls_or_hulls_past_the_range_or_for_the_dead_and_the_own_hull() {
    use GameFamily::Swbf2;
    let enemy = |z| vehicle_row(30, 1, 1, 2, [0., 0., z], 1000.);
    let none = (0, 1);
    assert_eq!(Range::new(0.1, &[enemy(-10.)]).bar(1.2, Swbf2, none), Some((30, 1)), "in the open");
    assert_eq!(Range::new(3., &[enemy(-10.)]).bar(1.2, Swbf2, none), None, "a wall higher than the hull");
    assert_eq!(Range::new(1.5, &[enemy(-10.)]).bar(2., Swbf2, none), Some((30, 1)), "over the wall, on the hull");
    assert_eq!(Range::new(2.3, &[enemy(-10.)]).bar(2.6, Swbf2, none), None, "over the wall and over the hull");
    let friend = vehicle_row(31, 1, 1, 1, [0., 0., 8.], 1000.);
    assert_eq!(Range::new(0.1, &[enemy(-10.), friend]).bar(1.2, Swbf2, none), Some((31, 1)), "a hull in front");
    assert_eq!(Range::new(0.1, &[enemy(-179.)]).bar(1.2, Swbf2, none), Some((30, 1)), "199 m");
    assert_eq!(Range::new(0.1, &[enemy(-181.)]).bar(1.2, Swbf2, none), None, "201 m");
    assert_eq!(Range::new(0.1, &[enemy(-10.)]).bar(1.2, Swbf2, (30, 1)), None, "his own");
    let mut dead = enemy(-10.);
    dead[r::HEALTH] = 0.;
    assert_eq!(Range::new(0.1, &[dead]).bar(1.2, Swbf2, none), None, "spent");
    dead = enemy(-10.);
    dead[r::DEAD] = 1.;
    assert_eq!(Range::new(0.1, &[dead]).bar(1.2, Swbf2, none), None, "destroyed");
}

/// The 2004 game keeps its own sight line, which ends one radius short of the hull and looks nowhere else.
#[test]
fn the_2004_game_does_not_look_along_the_aim_for_a_hull_behind_a_ridge() {
    // The hull's ball is 4.3 m in radius: this ridge stands clear of it.
    let row = vehicle_row(30, 1, 1, 2, [0., 0., -10.], 1000.);
    assert_eq!(Range::new(1.5, &[row]).bar(2., GameFamily::Swbf2, (0, 1)), Some((30, 1)));
    assert_eq!(Range::new(1.5, &[row]).bar(2., GameFamily::Swbf1, (0, 1)), None);
}

/// The bar's anchor and the hull a round meets are one frame: a tilted ground hull or walker by its record's
/// lean, a flyer by its quaternion alone.
#[test]
fn a_hull_on_a_slope_is_aimed_at_where_its_body_stands() {
    for (class, leans) in [(1, true), (2, false)] {
        let mut row = vehicle_row(30, 1, class, 2, [3., 5., -20.], 1000.);
        let mut turn = three::Quaternion::default();
        turn.set_from_euler(&three::Euler::new(if leans { 0. } else { -0.4 }, 0.7, if leans { 0. } else { 0.2 }, three::EulerOrder::YXZ));
        row[r::QUATERNION..r::QUATERNION + 4].copy_from_slice(&[turn.x, turn.y, turn.z, turn.w]);
        row[r::TILT] = 4000.;
        row[r::MOUNT_ROLL] = -2500.;
        let mut range = Range::new(0.1, &[row]);
        range.bar(1., GameFamily::Swbf2, (0, 1));
        let (kernel, _) = range.bodies.hull((30, 1)).unwrap();
        let mut body = three::Vector3::new(0., 1.2, 0.);
        body.apply_matrix4(&three::Matrix4 { elements: range.collision.state.bodies[kernel as usize].matrix });
        let anchor = range.targets.point((30, 1)).unwrap();
        for (a, b) in anchor.iter().zip([body.x, body.y, body.z]) {
            assert!((a - b).abs() < 1e-9, "class {class}: {anchor:?} against {body:?}");
        }
    }
}

/// Every vehicle class a prepared 2005 battle places reads from inside another: one that was there as the player
/// boarded, one that came after, and the same joined. `BFE_SWBF2_CENSUS_ROOTS` holds content folders, separated by
/// commas; `BFE_CENSUS_MAPS` picks maps.
#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CENSUS_ROOTS"]
fn prepared_vehicles_show_their_bar_from_inside_another() {
    let roots = std::env::var("BFE_SWBF2_CENSUS_ROOTS").expect("BFE_SWBF2_CENSUS_ROOTS");
    let only = std::env::var("BFE_CENSUS_MAPS").ok();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    let (mut tried, mut missing) = (0, Vec::new());
    for root in roots.split(',').map(PathBuf::from) {
        let mut maps: Vec<String> = std::fs::read_dir(root.join("maps")).unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        maps.sort();
        for map in maps.iter().filter(|map| only.as_ref().is_none_or(|only| only.split(',').any(|m| m == *map))) {
            for era in ["cw", "gcw"].into_iter().filter(|era| root.join(format!("maps/{map}/scripts/{era}-con.json")).is_file()) {
                let query = format!("?map={map}&era={era}&mode=con&seed=1");
                let mut content = crate::scene::Scene::online_content_swbf2(&root, map, &query, textures, None).unwrap();
                let prepared = Prepared::new(&mut content).unwrap();
                let mut replay = Replay::new(&content).unwrap();
                let defs = content.defs().unwrap();
                let vehicles: Vec<_> = defs.vehicles.iter().filter(|v| v.registry_id.is_some() && v.template.is_some()).collect();
                let armed = vehicles.iter().find_map(|v| Some((v.registry_id? as usize, v.seats.first()?.weapons.first()?.get("def")?)));
                let Some((own_class, def)) = armed else { continue };
                let mut hud = Hud::empty_for_test();
                hud.radar = standard_teams();
                hud.max_health = prepared.max_health;
                hud.aimed = [Some(Aimed { reticle: Reticle::new_for_family(GameFamily::Swbf2, def), lock: (-1., 0.) }), None];
                let (mut model, sender) = (HudModel::new(), Sender::new(&[]));
                for v in &vehicles {
                    let class = usize::from(v.registry_id.unwrap());
                    let (lo, hi) = bfe_sim::vehicles::build::hull_bounds(&content.content.vehicle_templates[v.template.unwrap()]);
                    // High over the map, so that nothing else stands between.
                    let from = [0., 501., 12.];
                    let to = [0., 500. + (lo[1] + hi[1]) / 2., -40.];
                    for (case, team) in ["there", "after", "joined"].into_iter().flat_map(|case| [0, 1, 2].map(|team| (case, team))) {
                        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
                        receiver.control_family = GameFamily::Swbf2;
                        receiver.enable_local_infantry_view();
                        receiver.own = Own { id: 1., generation: 1., team: 1, alive: true, tick: 10., ..Default::default() };
                        receiver.infantry_view.as_mut().unwrap().publish(&receiver.own);
                        receiver.set_test_row(1, vehicle_row(100, 1, own_class, 1, [0., 500., 6.], 1000.));
                        let target = vehicle_row(200, 1, class, team, [0., 500., -40.], 500.);
                        if case == "there" {
                            receiver.set_test_row(2, target);
                        }
                        replay.fleet.bodies.frame(&receiver, &mut replay.collision.borrow_mut(), replay.world);
                        receiver.own.mount = Some((100, 1, 0));
                        receiver.own.mount_kind = k::VEHICLE;
                        receiver.set_test_row(2, target);
                        if case == "joined" {
                            replay.frame(&receiver, &sender);
                        } else {
                            replay.present_local(&receiver, &sender, 1. / 60.);
                        }
                        hud.corrected = receiver.corrections.wrapping_sub(1);
                        hud.target_in(&mut model, &receiver, &replay, Some((from, std::array::from_fn(|i| to[i] - from[i]))));
                        tried += 1;
                        let shown = hud.panel_hover(&receiver).is_some_and(|h| h.key == (200, 1) && hud.target_max_health(&receiver, h).is_some());
                        if !shown {
                            missing.push(format!("{map} {era} {} {case} team {team}", defs.names.text(v.name)));
                        }
                    }
                }
                eprintln!("{map} {era}: {} classes, {} hulls without a body", vehicles.len(), replay.fleet.bodies.refused);
            }
        }
    }
    assert!(tried > 0 && missing.is_empty(), "{} of {tried} without a bar: {missing:#?}", missing.len());
}
