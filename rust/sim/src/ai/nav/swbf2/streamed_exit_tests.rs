use super::*;

fn streamed_exit(hazard: &str) {
    let parsed = json::parse_bytes(&walled_room::streamed_route()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    nav.store.reserve_paths(8);
    let mut world = TestWorld::new(7);
    world.enhanced_post_walk = true;
    world.deck = Some([-100., -100., 100., 100.]);
    let pit = [-40., -20., 40., -8.5];
    match hazard {
        "pit" => world.pits.push(pit),
        "wall" => world.walls.push([-3., -8., 3., -8.]),
        "spent" => world.no_corner_room = true,
        _ => {}
    }
    let mut unit = make_soldier(1, Vec3::new(0., 0., -5.), false);
    let mut walk = Swbf2GroundGoto::new(nav.new_control());
    nav.swbf2.as_mut().unwrap().begin_tick(0);
    nav.swbf2_ground_goto(
        &mut walk,
        &mut unit,
        &mut world,
        Vec3::new(0., 0., 60.),
        GotoMode::Route,
    );
    if hazard == "removed" {
        assert_eq!(nav.controls[walk.control].segments, 2);
        world.pits.push(pit);
    } else {
        assert!(
            !nav.control_following(walk.control) && !nav.controls[walk.control].request.valid,
            "queued an unchecked {hazard} route"
        );
    }
    // Follow steering alone. Collision cannot catch a bad command here.
    for tick in 1..=450 {
        let dt = 1. / 60.;
        world.time += dt;
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        nav.swbf2_ground_tick(&mut walk, &mut unit, &mut world, dt);
        nav.swbf2_navigation_input(walk.control, &mut unit, dt, None, true, &mut world);
        let p = unit.position;
        let target = nav.controls[walk.control].request.steering_target;
        let (dx, dz) = (target.x - p.x, target.z - p.z);
        let scale = 0.1 / v8math::max(0.1, v8math::hypot(dx, dz));
        let step = Vec3::new(p.x + dx * scale, 0., p.z + dz * scale);
        assert!(
            world.on_deck(step.x, step.z) && world.segment_clear(p, step),
            "{hazard} at {tick}: {step:?}"
        );
        assert!(step.z > -9., "unverified exit at {tick}");
        unit.position = step;
    }
}

#[test]
fn rejects_pit() {
    streamed_exit("pit");
}

#[test]
fn rejects_wall() {
    streamed_exit("wall");
}

#[test]
fn rejects_unchecked_leg() {
    streamed_exit("spent");
}

#[test]
fn notices_floor_removed_after_planning() {
    streamed_exit("removed");
}

fn busy_exit(copies: usize) {
    let mut data: serde_json::Value =
        serde_json::from_slice(&walled_room::streamed_route()).unwrap();
    let panels = data["barriers"].as_array_mut().unwrap();
    let originals = panels.clone();
    for _ in 1..copies {
        for mut panel in originals.iter().cloned() {
            panel["sourceIndex"] = panels.len().into();
            panels.push(panel);
        }
    }
    let parsed = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    nav.store.reserve_paths(200);
    let mut world = TestWorld::new(7);
    world.enhanced_post_walk = true;
    let mut walkers: Vec<_> = (1..=64)
        .map(|i| {
            (
                Swbf2GroundGoto::new(nav.new_control()),
                make_soldier(i, Vec3::new(0., 0., -5.), false),
                false,
            )
        })
        .collect();
    let goal = Vec3::new(0., 0., 60.);
    let dt = 1. / 60.;
    let mut served = 0;
    for tick in 1..=360 {
        world.time += dt;
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        // Earlier slots keep requesting fresh routes even once served.
        for (walk, unit, seen) in &mut walkers {
            if !nav.control_following(walk.control) && !nav.swbf2_ground_waiting(walk) {
                nav.swbf2_ground_goto(walk, unit, &mut world, goal, GotoMode::Route);
            } else {
                nav.swbf2_ground_tick(walk, unit, &mut world, dt);
            }
            assert!(!walk.failed, "lost route at {tick}");
            let common = &mut nav.common;
            if common.controls[walk.control].executor.is_none()
                || common.controls[walk.control].segments < 2
            {
                continue;
            }
            let exec = common.controls[walk.control].executor.as_ref().unwrap();
            let mut from = exec.prev;
            let clear = common.store.paths[exec.path].nodes[exec.index..]
                .iter()
                .all(|node| {
                    let to = Vec3::new(node.x, node.y, node.z);
                    let clear = !common.barriers.segment_blocked(from, to, 0.5, 1, None);
                    from = to;
                    clear
                });
            assert!(
                clear && from == goal,
                "blocked line at {tick} with {copies} copies"
            );
            if !*seen {
                served += 1;
                *seen = true;
            }
            nav.swbf2_ground_cancel(walk);
        }
        if served == walkers.len() {
            return;
        }
    }
    panic!("only {served}/64 reached a clear first route with {copies} copies");
}

#[test]
fn four_overlapping_panels() {
    busy_exit(4);
}

#[test]
fn sixteen_overlapping_panels() {
    busy_exit(16);
}
