//! Target health-bar tests for ground hulls, mounted seats, turrets, and
//! prepared stock/pack vehicle rosters (Refs #529).
use super::{
    collision::{Bodies, Geometry},
    hud::{Hud, Prepared},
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
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    super::replay::invented_content::invented_battle(&folder);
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
    hud.set_test_radar(standard_teams());
    hud.set_test_max_health(vec![100., 1000.]);
    hud.set_test_aimed([Some(rifle_aimed()), None]);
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
    sum_row[r::ID] = f64::from(super::hud_feed::BUILDING_STATE_ID) + 1.;
    sum_row[r::SCHEMA] = 7.;
    receiver.publications.push(&sum_row, br#"[1,"built",5000,2,null,0,0,0,0,false,false]"#);

    let mut hud = Hud::empty_for_test();
    hud.set_test_radar(standard_teams());
    hud.set_test_max_health(vec![100., 1000.]);
    hud.set_test_buildings(vec![(500., 0), (5000., 0)], vec![("turret".into(), 1), ("post".into(), 2)]);
    hud.set_test_aimed([Some(rifle_aimed()), None]);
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
    // Low dune wall at z=0, height 1.3 m.
    let vertices = [-6., 0., 0., 6., 0., 0., 6., 1.3, 0., -6., 1.3, 0.];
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

    // Case A: hull behind the 1.3 m dune at z=-6. Its box center is at y=1.2 m (blocked by the dune),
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

#[test]
fn cleared_ordnance_hull_keeps_finite_bounds_in_hull_bounds() {
    use bfe_content::content::VehicleTemplate;
    let doc = bfe_content::json::parse(r#"{"drawModel":"sled"}"#).unwrap();
    let template = VehicleTemplate {
        name: "sled".into(),
        rig: doc,
        shape: bfe_content::collision::BodyTriangles {
            positions: std::rc::Rc::from([-2.0f32, 0., -3., 2., 1.5, 3.]),
            indices: Vec::new(),
            polygons: Vec::new(),
            masks: Vec::new(),
        },
        clips: None,
        parts: std::rc::Rc::new(Vec::new()),
        muzzle_tips: Vec::new(),
        wheel_radii: Vec::new(),
        gear_foot: None,
    };
    let (lo, hi) = bfe_sim::vehicles::build::hull_bounds(&template);
    assert!(lo.iter().chain(&hi).all(|v| v.is_finite()), "hull_bounds must be finite: {lo:?} {hi:?}");
    assert_eq!(lo, [-2., 0., -3.]);
    assert_eq!(hi, [2., 1.5, 3.]);
}

/// Exhaustive prepared-content vehicle target-bar census across stock and pack roots.
/// Set `BFE_SWBF2_CENSUS_ROOTS="stock=/path/to/stock/.content,pack=/path/to/pack/.content"`
/// (or `BFE_SWBF2_PREPARED=/path/to/.content`).
#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_PREPARED or BFE_SWBF2_CENSUS_ROOTS"]
fn prepared_vehicle_target_bars_census() {
    let roots: Vec<(String, PathBuf)> = if let Ok(spec) = std::env::var("BFE_SWBF2_CENSUS_ROOTS") {
        spec.split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|entry| {
                let (label, path) = entry.split_once('=').expect("label=path");
                (label.trim().to_string(), PathBuf::from(path.trim()))
            })
            .collect()
    } else {
        let path = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
        vec![("prepared".to_string(), path)]
    };

    #[derive(Default)]
    struct ClassRow {
        maps: Vec<String>,
        kind: &'static str,
        display_name: String,
        max_health: f64,
        seat0_weapon: bool,
        seat0_far: f64,
        bounds_finite: bool,
        // [occ_own, occ_enemy, empty]
        foot: [bool; 3],
        veh_local_board: [bool; 3],
        veh_local_new: [bool; 3],
        veh_online: [bool; 3],
        crowded_4: bool,
        drive_shows: bool,
        bodies_refused_max: u64,
    }

    let mut summary: BTreeMap<(String, String), ClassRow> = BTreeMap::new();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };

    for (root_label, root) in &roots {
        let maps_dir = root.join("maps");
        let mut maps: Vec<String> = std::fs::read_dir(&maps_dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", maps_dir.display()))
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        maps.sort();

        for map in &maps {
            let scripts_dir = maps_dir.join(map).join("scripts");
            if !scripts_dir.is_dir() {
                continue;
            }
            // Pick one mode per era (preferring con, then ass, then first available).
            let mut by_era: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for entry in std::fs::read_dir(&scripts_dir).unwrap().filter_map(|e| e.ok()) {
                let name = entry.file_name().to_string_lossy().to_string();
                let Some(stem) = name.strip_suffix(".json") else { continue };
                let Some((era, mode)) = stem.split_once('-') else { continue };
                by_era.entry(era.to_string()).or_default().push(mode.to_string());
            }
            for (era, mut modes) in by_era {
                modes.sort();
                let mode = if modes.iter().any(|m| m == "con") {
                    "con".to_string()
                } else if modes.iter().any(|m| m == "ass") {
                    "ass".to_string()
                } else {
                    modes[0].clone()
                };
                let query = format!("?map={map}&era={era}&mode={mode}&seed=1");
                let Ok(mut content) = crate::scene::Scene::online_content_swbf2(root, map, &query, textures, None) else {
                    eprintln!("CENSUS_SKIP {root_label} {map}:{era}:{mode} load failed");
                    continue;
                };
                let Ok(prepared) = Prepared::new(&mut content) else {
                    eprintln!("CENSUS_SKIP {root_label} {map}:{era}:{mode} hud failed");
                    continue;
                };
                let Ok(mut replay) = Replay::new(&content) else {
                    eprintln!("CENSUS_SKIP {root_label} {map}:{era}:{mode} replay failed");
                    continue;
                };
                let defs = content.defs().unwrap();
                let mut hud = prepared.into_test_hud();

                // Space maps: audit every craft profile via space_hit.
                if let Some(space) = replay.space.as_ref().filter(|s| !s.meta.data.profiles.is_empty()) {
                    let meta = &space.meta;
                    eprintln!(
                        "CENSUS_SPACE_MAP {root_label} {map}:{era}:{mode} profiles={}",
                        meta.data.profiles.len()
                    );
                    for (pi, profile) in meta.data.profiles.iter().enumerate() {
                        let cname = defs
                            .registry
                            .classes
                            .iter()
                            .find(|name| audio_control::swbf2::zero_hash(name) == meta.profile_hashes[pi])
                            .cloned()
                            .unwrap_or_else(|| format!("hash_{:#x}", meta.profile_hashes[pi]));
                        let label = content
                            .content
                            .battle
                            .sides
                            .iter()
                            .find_map(|s| s.units.get(&cname)?.get("displayName")?.as_str())
                            .unwrap_or(&cname)
                            .to_string();
                        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
                        receiver.control_family = GameFamily::Swbf2;
                        receiver.own = Own { id: 1., generation: 1., team: 1, alive: true, ..Default::default() };
                        let size = crate::local::space::Counts { fighters: 4, ..Default::default() };
                        let mut probe_space = |team: u8, mounted: bool| -> bool {
                            let cy = if profile.bounds_min[1].is_finite() && profile.bounds_max[1].is_finite() {
                                (profile.bounds_min[1] + profile.bounds_max[1]) * 0.5
                            } else {
                                0.
                            };
                            let mut frame = crate::local::space::Frame::reserved(size);
                            frame.tick = 10;
                            if mounted {
                                let mut own_h = crate::local::space::Hull {
                                    id: 0,
                                    generation: 1,
                                    class: meta.profile_hashes[pi],
                                    team: 1,
                                    health: 1000.,
                                    max_health: 1000.,
                                    state: bfe_sim::space::flight::SpaceFlightState::Flying,
                                    ..Default::default()
                                };
                                own_h.current.position = [0., 5000., 0.];
                                own_h.current.rotation[3] = 1.;
                                own_h.previous = own_h.current;
                                frame.hulls.push(own_h);
                                frame.mount = Some(0);
                            }
                            let mut tgt = crate::local::space::Hull {
                                id: 1,
                                generation: 2,
                                class: meta.profile_hashes[pi],
                                team,
                                health: 1000.,
                                max_health: 1000.,
                                state: if team == 0 {
                                    bfe_sim::space::flight::SpaceFlightState::Landed
                                } else {
                                    bfe_sim::space::flight::SpaceFlightState::Flying
                                },
                                ..Default::default()
                            };
                            tgt.current.position = [0., 5000., -80.];
                            tgt.current.rotation[3] = 1.;
                            tgt.previous = tgt.current;
                            frame.hulls.push(tgt);
                            let mut history = crate::local::space::History::new(size);
                            history.publish(&mut frame);
                            receiver.space = Some(history);
                            receiver.clock.shown = 10.;
                            hud.reticle_visible = true;
                            hud.set_test_reticle_ray(Some([0., 0., -1.]));
                            let hit = hud.space_hit(
                                &receiver,
                                &replay,
                                [0., 5000. + cy, 10.],
                                2000.,
                                Some(([0., 5000. + cy, 10.], [0., 0., -1.])),
                                None,
                            );
                            matches!(hit, Some(super::hud::SpaceHit::Craft { slot: 1, generation: 2, .. }))
                        };
                        let row = summary.entry((root_label.clone(), cname.clone())).or_default();
                        row.kind = "space";
                        if row.display_name.is_empty() {
                            row.display_name = label;
                        }
                        row.maps.push(format!("{map}:{era}"));
                        row.max_health = profile.max_health;
                        row.seat0_weapon = true;
                        row.seat0_far = 2000.;
                        row.bounds_finite = profile.bounds_min.iter().chain(&profile.bounds_max).all(|v| v.is_finite());
                        row.foot = [probe_space(1, false), probe_space(2, false), probe_space(0, false)];
                        row.veh_local_board = [probe_space(1, true), probe_space(2, true), probe_space(0, true)];
                        row.veh_local_new = row.veh_local_board;
                        row.veh_online = row.veh_local_board;
                        row.crowded_4 = true;
                        row.drive_shows = row.veh_local_board[1];
                    }
                    continue;
                }

                // Ground maps: audit every vehicle class in defs.vehicles.
                let veh_defs: Vec<_> = defs
                    .vehicles
                    .iter()
                    .filter(|v| v.registry_id.is_some() && v.template.is_some())
                    .collect();
                if veh_defs.is_empty() {
                    continue;
                }
                let spawns = content
                    .content
                    .battle
                    .vehicle_def
                    .as_ref()
                    .and_then(|v| v.get("spawns"))
                    .and_then(bfe_content::Value::as_array)
                    .map_or(0, <[bfe_content::Value]>::len);
                let unreg = defs.vehicles.iter().filter(|v| v.registry_id.is_none()).count();
                eprintln!(
                    "CENSUS_GROUND_MAP {root_label} {map}:{era}:{mode} veh_classes={} spawns={spawns} unreg={unreg}",
                    veh_defs.len()
                );

                // Pick a real infantry primary rifle reticle from this battle.
                let inf_count = hud.test_infantry_weapons();
                let foot_reticle = (0..inf_count)
                    .filter_map(|i| hud.test_reticle(i))
                    .find(|r| r.far() >= 100.)
                    .unwrap_or_else(|| rifle_aimed().reticle);
                let foot_aimed = Aimed { reticle: foot_reticle, lock: (-1., 0.) };

                // Map each vehicle class -> its seat 0 channel 0 weapon reticle (if any).
                let mut seat0_reticles: BTreeMap<usize, Option<Reticle>> = BTreeMap::new();
                let mut w_cursor = inf_count;
                for v in defs.vehicles.iter().filter(|v| v.registry_id.is_some()) {
                    let mut first_seat_ch0 = None;
                    for (si, s) in v.seats.iter().enumerate() {
                        for (wi, w) in s.weapons.iter().enumerate() {
                            if w.get("def").is_some() {
                                if si == 0 && wi == 0 {
                                    first_seat_ch0 = hud.test_reticle(w_cursor);
                                }
                                w_cursor += 1;
                            }
                        }
                    }
                    if let Some(id) = v.registry_id {
                        seat0_reticles.insert(id as usize, first_seat_ch0);
                    }
                }
                // Pick a mounted driver reticle from the first armed vehicle on this map.
                let armed_veh = veh_defs
                    .iter()
                    .find_map(|v| {
                        let id = v.registry_id? as usize;
                        Some((id, (*seat0_reticles.get(&id)?)?))
                    });
                let (own_veh_class, own_veh_center_y, own_veh_aimed) = match armed_veh {
                    Some((id, ret)) => {
                        let ov = veh_defs.iter().find(|v| v.registry_id == Some(id as u16)).unwrap();
                        let ot = &content.content.vehicle_templates[ov.template.unwrap()];
                        let (olo, ohi) = bfe_sim::vehicles::build::hull_bounds(ot);
                        let cy = if olo[1].is_finite() && ohi[1].is_finite() { (olo[1] + ohi[1]) * 0.5 } else { 1.0 };
                        (id, cy, Some(Aimed { reticle: ret, lock: (-1., 0.) }))
                    }
                    None => (veh_defs[0].registry_id.unwrap() as usize, 1.0, None),
                };

                let mut model = HudModel::new();
                let sender = Sender::new(&[]);
                let mut corr = 1u64;
                // Place test vehicles high above terrain (y=500) so map geometry never confounds per-class results.
                let y = 500.0_f64;

                for v in &veh_defs {
                    let cname = defs.names.text(v.name).to_string();
                    let cid = v.registry_id.unwrap() as usize;
                    let label = v
                        .record
                        .get("label")
                        .and_then(bfe_content::Value::as_str)
                        .unwrap_or(&cname)
                        .to_string();
                    let max_hp = bfe_content::odf::num(
                        v.record.get("settings").unwrap_or(&v.record).get("MaxHealth"),
                        1000.,
                    );
                    let seat0_ret = seat0_reticles.get(&cid).copied().flatten();
                    let t = &content.content.vehicle_templates[v.template.unwrap()];
                    let (lo, hi) = bfe_sim::vehicles::build::local_bounds(&t.shape.positions, &t.shape.indices);
                    let bounds_finite = lo.iter().chain(&hi).all(|x| x.is_finite());
                    let center_y = if bounds_finite { (lo[1] + hi[1]) * 0.5 } else { 1.0 };

                    let mut check_case = |mode_kind: &str, target_team: u8, viewer_class: usize, viewer_aimed: Option<Aimed>| -> bool {
                        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
                        receiver.control_family = GameFamily::Swbf2;
                        receiver.enable_local_infantry_view();
                        receiver.own = Own { id: 1., generation: 1., team: 1, alive: true, tick: 10., ..Default::default() };
                        receiver.infantry_view.as_mut().unwrap().publish(&receiver.own);

                        let add_crew = |rec: &mut Receiver, slot: usize, unit_id: u32, team: u8, veh_id: u32| {
                            let mut s = [0.; r::STRIDE];
                            s[r::KIND] = k::SOLDIER as f64;
                            s[r::ID] = f64::from(unit_id);
                            s[r::GENERATION] = 1.;
                            s[r::TEAM] = f64::from(team);
                            s[r::HEALTH] = 100.;
                            s[r::SEAT_PRESENT] = 1.;
                            s[r::SEAT_VEHICLE_ID] = f64::from(veh_id);
                            s[r::SEAT_VEHICLE_GENERATION] = 1.;
                            rec.set_test_row(slot, s);
                        };

                        let tgt_pos = [0., y, -40.];
                        let tgt_point = [0., y + center_y, -40.];
                        let aim_origin = [0., y + own_veh_center_y, 12.];
                        let aim_dir = [
                            tgt_point[0] - aim_origin[0],
                            tgt_point[1] - aim_origin[1],
                            tgt_point[2] - aim_origin[2],
                        ];

                        match mode_kind {
                            "foot" => {
                                receiver.set_test_row(2, vehicle_row(200, 1, cid, target_team, tgt_pos, max_hp * 0.75));
                                if target_team != 0 {
                                    add_crew(&mut receiver, 3, 50, target_team, 200);
                                }
                                {
                                    let mut coll = replay.collision.borrow_mut();
                                    replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
                                }
                                hud.set_test_aimed([viewer_aimed, None]);
                                corr += 1;
                                receiver.corrections = corr;
                                hud.target_in(&mut model, &receiver, &replay, Some((aim_origin, aim_dir)));
                            }
                            "veh_local_board" => {
                                // Step 1: on foot with own vehicle at z=8 (4 m ahead of chase camera) and target at z=-40.
                                receiver.set_test_row(1, vehicle_row(100, 1, viewer_class, 1, [0., y, 8.], 1000.));
                                receiver.set_test_row(2, vehicle_row(200, 1, cid, target_team, tgt_pos, max_hp * 0.75));
                                if target_team != 0 {
                                    add_crew(&mut receiver, 3, 50, target_team, 200);
                                }
                                {
                                    let mut coll = replay.collision.borrow_mut();
                                    replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
                                }
                                // Step 2: board vehicle 100 and step Instant Action present_local.
                                receiver.own.mount = Some((100, 1, 0));
                                receiver.own.mount_kind = k::VEHICLE;
                                receiver.own.tick = 11.;
                                replay.present_local(&receiver, &sender, 1. / 60.);
                                hud.set_test_aimed([viewer_aimed, None]);
                                corr += 1;
                                receiver.corrections = corr;
                                hud.target_in(&mut model, &receiver, &replay, Some((aim_origin, aim_dir)));
                            }
                            "veh_local_new" => {
                                // Step 1: on foot with only own vehicle at z=0.
                                receiver.set_test_row(1, vehicle_row(100, 1, viewer_class, 1, [0., y, 0.], 1000.));
                                {
                                    let mut coll = replay.collision.borrow_mut();
                                    replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
                                }
                                // Step 2: board vehicle 100, THEN target spawns at z=-40.
                                receiver.own.mount = Some((100, 1, 0));
                                receiver.own.mount_kind = k::VEHICLE;
                                receiver.set_test_row(2, vehicle_row(200, 1, cid, target_team, tgt_pos, max_hp * 0.75));
                                if target_team != 0 {
                                    add_crew(&mut receiver, 3, 50, target_team, 200);
                                }
                                receiver.own.tick = 11.;
                                replay.present_local(&receiver, &sender, 1. / 60.);
                                hud.set_test_aimed([viewer_aimed, None]);
                                corr += 1;
                                receiver.corrections = corr;
                                hud.target_in(&mut model, &receiver, &replay, Some((aim_origin, aim_dir)));
                            }
                            "veh_online" => {
                                receiver.set_test_row(1, vehicle_row(100, 1, viewer_class, 1, [0., y, 0.], 1000.));
                                receiver.set_test_row(2, vehicle_row(200, 1, cid, target_team, tgt_pos, max_hp * 0.75));
                                if target_team != 0 {
                                    add_crew(&mut receiver, 3, 50, target_team, 200);
                                }
                                receiver.own.mount = Some((100, 1, 0));
                                receiver.own.mount_kind = k::VEHICLE;
                                receiver.own.tick = 11.;
                                replay.frame(&receiver, &sender);
                                hud.set_test_aimed([viewer_aimed, None]);
                                corr += 1;
                                receiver.corrections = corr;
                                hud.target_in(&mut model, &receiver, &replay, Some((aim_origin, aim_dir)));
                            }
                            _ => unreachable!(),
                        }
                        hud.panel_hover(&receiver).is_some_and(|h| {
                            h.key == (200, 1) && h.relation != 4. && hud.target_max_health(&receiver, h).is_some()
                        })
                    };

                    let foot = [
                        check_case("foot", 1, own_veh_class, Some(foot_aimed)),
                        check_case("foot", 2, own_veh_class, Some(foot_aimed)),
                        check_case("foot", 0, own_veh_class, Some(foot_aimed)),
                    ];
                    let veh_local_board = [
                        check_case("veh_local_board", 1, own_veh_class, own_veh_aimed),
                        check_case("veh_local_board", 2, own_veh_class, own_veh_aimed),
                        check_case("veh_local_board", 0, own_veh_class, own_veh_aimed),
                    ];
                    let veh_local_new = [
                        check_case("veh_local_new", 1, own_veh_class, own_veh_aimed),
                        check_case("veh_local_new", 2, own_veh_class, own_veh_aimed),
                        check_case("veh_local_new", 0, own_veh_class, own_veh_aimed),
                    ];
                    let veh_online = [
                        check_case("veh_online", 1, own_veh_class, own_veh_aimed),
                        check_case("veh_online", 2, own_veh_class, own_veh_aimed),
                        check_case("veh_online", 0, own_veh_class, own_veh_aimed),
                    ];

                    // Driving FROM this vehicle class (with its own seat 0 channel 0 weapon).
                    let drive_shows = check_case(
                        "veh_online",
                        2,
                        cid,
                        seat0_ret.map(|ret| Aimed { reticle: ret, lock: (-1., 0.) }),
                    );

                    // Crowded check: spawn 4 instances of this class simultaneously, aim at the 4th.
                    let (crowded_4, refused_delta) = {
                        let before_refused = replay.fleet.bodies.refused;
                        let mut receiver = Box::new(Receiver::new(serde_json::Value::Null));
                        receiver.control_family = GameFamily::Swbf2;
                        receiver.own = Own { id: 1., generation: 1., team: 1, alive: true, ..Default::default() };
                        for i in 0..4u32 {
                            receiver.set_test_row(
                                i as usize + 1,
                                vehicle_row(300 + i, 1, cid, 2, [f64::from(i) * 30., y, -40.], max_hp),
                            );
                        }
                        {
                            let mut coll = replay.collision.borrow_mut();
                            replay.fleet.bodies.frame(&receiver, &mut coll, replay.world);
                        }
                        hud.set_test_aimed([Some(foot_aimed), None]);
                        corr += 1;
                        receiver.corrections = corr;
                        hud.target_in(&mut model, &receiver, &replay, Some(([90., y + center_y, 12.], [0., 0., -1.])));
                        let ok = hud.panel_hover(&receiver).is_some_and(|h| {
                            h.key == (303, 1) && hud.target_max_health(&receiver, h).is_some()
                        });
                        (ok, replay.fleet.bodies.refused - before_refused)
                    };

                    let entry = summary.entry((root_label.clone(), cname.clone())).or_default();
                    entry.kind = "ground";
                    if entry.display_name.is_empty() {
                        entry.display_name = label;
                    }
                    entry.maps.push(format!("{map}:{era}"));
                    entry.max_health = max_hp;
                    entry.seat0_weapon = seat0_ret.is_some();
                    entry.seat0_far = seat0_ret.map_or(0., |r| r.far());
                    entry.bounds_finite = bounds_finite;
                    entry.foot = foot;
                    entry.veh_local_board = veh_local_board;
                    entry.veh_local_new = veh_local_new;
                    entry.veh_online = veh_online;
                    entry.crowded_4 = crowded_4;
                    entry.drive_shows = drive_shows;
                    entry.bodies_refused_max = entry.bodies_refused_max.max(refused_delta);
                }
            }
        }
    }

    eprintln!("\n=== CENSUS_TABLE ({} entries) ===", summary.len());
    eprintln!("root|class|kind|label|max_hp|seat0_w|bounds_ok|foot(own/en/emp)|veh_board(own/en/emp)|veh_new(own/en/emp)|veh_onl(own/en/emp)|crowd4|drive_from|refused|maps");
    let yn = |b: bool| if b { "Y" } else { "N" };
    for ((root, cname), r) in &summary {
        eprintln!(
            "{root}|{cname}|{}|{}|{:.0}|{}|{}|{}/{}/{}|{}/{}/{}|{}/{}/{}|{}/{}/{}|{}|{}|{}|{}",
            r.kind,
            r.display_name,
            r.max_health,
            yn(r.seat0_weapon),
            yn(r.bounds_finite),
            yn(r.foot[0]), yn(r.foot[1]), yn(r.foot[2]),
            yn(r.veh_local_board[0]), yn(r.veh_local_board[1]), yn(r.veh_local_board[2]),
            yn(r.veh_local_new[0]), yn(r.veh_local_new[1]), yn(r.veh_local_new[2]),
            yn(r.veh_online[0]), yn(r.veh_online[1]), yn(r.veh_online[2]),
            yn(r.crowded_4),
            yn(r.drive_shows),
            r.bodies_refused_max,
            r.maps.join(","),
        );
    }
    let _ = Path::new("");
}
