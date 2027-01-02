use super::*;

fn streamed_exit(hazard: &str) {
    let mut data: serde_json::Value =
        serde_json::from_slice(&walled_room::streamed_route()).unwrap();
    if hazard == "large" {
        data["plan"]["hubs"][1]["radius"] = 8.into();
    }
    let parsed = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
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
        "spent" => world.exit_rays = Some(0),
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
    if matches!(hazard, "removed" | "large") {
        assert_eq!(nav.controls[walk.control].segments, 2);
        let leg = nav.swbf2.as_ref().unwrap().legs[walk.control].unwrap();
        assert_eq!(leg.exit, super::super::exits::Exit::Guarded, "{leg:?}");
        world.pits.push(pit);
    } else if hazard == "spent" {
        assert!(nav.control_following(walk.control) && !nav.controls[walk.control].request.valid);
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
        if hazard == "large" && tick % 60 == 0 {
            // An order may choose a fresh offset at the post after a failure.
            let goal = Vec3::new(if tick % 120 == 0 { 0.8 } else { 0. }, 0., 60.);
            nav.swbf2_ground_goto(&mut walk, &mut unit, &mut world, goal, GotoMode::Route);
        }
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

#[test]
fn replan_inside_hub_does_not_bypass_the_missing_floor() {
    streamed_exit("large");
}

fn busy_exit(copies: usize, limited: bool, cycle: usize) {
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
    world.deck = Some([-100., -100., 100., 100.]);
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
        if limited {
            world.exit_rays = Some(241);
        }
        // Start-of-tick work also runs between a soldier's decisions.
        if cycle > 1 {
            for (slot, (walk, unit, _)) in walkers.iter_mut().enumerate() {
                if nav.swbf2_ground_place(slot, walk).is_some() {
                    nav.swbf2_ground_resume(walk, unit, &mut world);
                }
            }
        }
        if cycle > 1 && tick == 2 {
            // A new first leg still gets to search after the queue resumes.
            let state = nav.swbf2.as_mut().unwrap();
            let work = &mut state.exit_work;
            let barriers = &mut nav.common.barriers;
            let fresh = &mut state.barrier_search;
            assert!(fresh.begin_local(barriers, Vec3::new(0., 0., 0.), goal, 0.5, 1));
            let before = work.count;
            assert!(before > 0., "the queue had no work to resume");
            fresh.step(barriers, work);
            assert!(work.count > before, "no first-leg work left at {before}");
        }
        // Earlier slots keep requesting fresh routes even once served.
        for (slot, (walk, unit, seen)) in walkers.iter_mut().enumerate() {
            if tick as usize % cycle != slot % cycle {
                continue;
            }
            if !nav.control_following(walk.control) && !nav.swbf2_ground_waiting(walk) {
                nav.swbf2_ground_goto(walk, unit, &mut world, goal, GotoMode::Route);
            } else {
                nav.swbf2_ground_tick(walk, unit, &mut world, dt);
            }
            assert!(!walk.failed, "lost route at {tick}");
            if limited {
                nav.swbf2_navigation_input(walk.control, unit, dt, None, true, &mut world);
                let p = unit.position;
                let target = nav.controls[walk.control].request.steering_target;
                let (dx, dz) = (target.x - p.x, target.z - p.z);
                let scale = 0.1 / v8math::max(0.1, v8math::hypot(dx, dz));
                unit.position = Vec3::new(p.x + dx * scale, 0., p.z + dz * scale);
                if !nav.controls[walk.control].request.valid || *seen {
                    continue;
                }
            }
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
            if !limited {
                nav.swbf2_ground_cancel(walk);
            }
        }
        if served == walkers.len() {
            return;
        }
    }
    panic!("only {served}/64 reached a clear first route with {copies} copies");
}

#[test]
fn four_overlapping_panels() {
    busy_exit(4, false, 1);
}

#[test]
fn sixteen_overlapping_panels() {
    busy_exit(16, false, 1);
}

#[test]
fn soldiers_keep_walking_while_later_exits_wait_for_rays() {
    busy_exit(16, true, 1);
}

#[test]
fn queued_exits_resume_between_staggered_decisions() {
    // Hard decisions run every three ticks, or six when off camera.
    busy_exit(16, false, 6);
}

#[test]
fn a_short_tick_pauses_the_search_and_steering_without_restarting() {
    let parsed = json::parse_bytes(&walled_room::streamed_route()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    nav.store.reserve_paths(8);
    let mut world = TestWorld::new(7);
    world.enhanced_post_walk = true;
    world.deck = Some([-100., -100., 100., 100.]);
    let mut unit = make_soldier(1, Vec3::new(0., 0., -5.), false);
    let mut walk = Swbf2GroundGoto::new(nav.new_control());
    let dt = 1. / 60.;
    nav.swbf2.as_mut().unwrap().begin_tick(1);
    world.exit_rays = Some(52);
    nav.swbf2_ground_goto(
        &mut walk,
        &mut unit,
        &mut world,
        Vec3::new(0., 0., 60.),
        GotoMode::Route,
    );
    assert_eq!(world.exit_rays, Some(48));
    for tick in 2..=6 {
        world.time += dt;
        nav.swbf2.as_mut().unwrap().begin_tick(tick);
        world.exit_rays = match tick {
            2 | 4 | 5 => Some(0),
            _ => None,
        };
        nav.swbf2_ground_tick(&mut walk, &mut unit, &mut world, dt);
        nav.swbf2_navigation_input(walk.control, &mut unit, dt, None, true, &mut world);
        let request = nav.controls[walk.control].request;
        assert_eq!(request.valid, matches!(tick, 3 | 6), "tick {tick}");
        if !request.valid {
            assert_eq!(request.steering_target, unit.position);
        }
    }
    assert_eq!(nav.swbf2.as_ref().unwrap().route_starts[2], 1);
}

#[test]
fn a_reused_control_cannot_inherit_the_head_search() {
    let parsed = json::parse_bytes(&walled_room::streamed_route()).unwrap();
    let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
    nav.prepare_owned();
    nav.store.reserve_paths(12);
    let mut world = TestWorld::new(7);
    world.enhanced_post_walk = true;
    let mut first = Swbf2GroundGoto::new(nav.new_control());
    let mut second = Swbf2GroundGoto::new(nav.new_control());
    let mut a = make_soldier(1, Vec3::new(0., 0., -5.), false);
    let mut b = make_soldier(2, a.position, false);
    let goal = Vec3::new(0., 0., 60.);
    let state = nav.swbf2.as_mut().unwrap();
    state.begin_tick(1);
    state.exit_work.count = state.exit_work.cap;
    nav.swbf2_ground_goto(&mut first, &mut a, &mut world, goal, GotoMode::Route);
    nav.swbf2_ground_goto(&mut second, &mut b, &mut world, goal, GotoMode::Route);
    nav.swbf2_ground_cancel(&mut first);
    nav.swbf2.as_mut().unwrap().begin_tick(2);
    nav.swbf2_ground_goto(&mut first, &mut a, &mut world, goal, GotoMode::Route);
    assert!(!nav.controls[first.control].request.valid);
    nav.swbf2_ground_tick(&mut second, &mut b, &mut world, 1. / 60.);
    assert_eq!(nav.controls[second.control].segments, 2);
    assert_eq!(nav.controls[first.control].segments, 1);
}

#[test]
fn an_exit_after_a_jump_starts_on_the_real_landing_and_can_climb_a_ramp() {
    for height in [0., 8., 1.2] {
        let jump = height != 0.;
        let mut data: serde_json::Value =
            serde_json::from_slice(&walled_room::streamed_route()).unwrap();
        if jump {
            data["plan"]["arcs"][0]["jump"] = true.into();
            data["plan"]["hubs"][1]["position"][1] = height.into();
        }
        let parsed = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
        let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
        nav.prepare_owned();
        nav.store.reserve_paths(8);
        let mut world = TestWorld::new(7);
        world.enhanced_post_walk = true;
        world.deck = Some([-100., -100., 100., 100.]);
        world.exit_ramp = !jump;
        world.upper_exit = height == 1.2;
        if world.upper_exit {
            // Pause after the landing query to inspect the chosen storey.
            world.exit_rays = Some(50);
        }
        let mut unit = make_soldier(1, Vec3::new(0., 0., -5.), false);
        let mut walk = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2.as_mut().unwrap().begin_tick(1);
        nav.swbf2_ground_goto(
            &mut walk,
            &mut unit,
            &mut world,
            Vec3::new(0., 0., 60.),
            GotoMode::Route,
        );
        assert!(!walk.failed, "jump {jump}");
        let leg = nav.swbf2.as_ref().unwrap().legs[walk.control].unwrap();
        assert_eq!(leg.movement != 0, jump, "{leg:?}");
        if jump {
            assert!((leg.end.y - height).abs() < 1e-5);
        }
        if world.upper_exit {
            let super::super::exits::Exit::Checking {
                at, landing: false, ..
            } = leg.exit
            else {
                panic!("expected a checked landing, got {leg:?}");
            };
            assert_eq!(at.y, 1.2);
            world.exit_rays = None;
            nav.swbf2.as_mut().unwrap().begin_tick(2);
            nav.swbf2_ground_tick(&mut walk, &mut unit, &mut world, 1. / 60.);
        }
        let ready = nav.swbf2.as_ref().unwrap().legs[walk.control].unwrap();
        assert_eq!(ready.exit, super::super::exits::Exit::Guarded, "{ready:?}");
    }
}

#[test]
fn a_post_walk_checks_the_authored_corridor_when_no_detour_exists() {
    let mut data: serde_json::Value =
        serde_json::from_slice(&walled_room::streamed_route()).unwrap();
    // A middle arc crosses the room's front panel. Close the rear gap
    // as well, so even a completed barrier search finds no way round.
    data["plan"]["hubs"][2]["position"][2] = 25.into();
    data["plan"]["hubs"].as_array_mut().unwrap().push(crate::test_json(r#"{"position":[0,0,60],"radius":3}"#));
    data["plan"]["arcs"].as_array_mut().unwrap().push(crate::test_json(r#"{"start":2,"end":3,"filterFlags":1}"#));
    let panels = data["barriers"].as_array_mut().unwrap();
    let mut back = panels[0].clone();
    back["xfrm"][9] = 0.into();
    back["xfrm"][11] = 8.into();
    back["sourceIndex"] = panels.len().into();
    panels.push(back);
    let parsed = json::parse_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    for hazard in ["open", "wall", "pit", "late wall", "late pit"] {
        let mut nav = MapNavigation::new_swbf2(&parsed, None, None, Default::default()).unwrap();
        nav.prepare_owned();
        nav.store.reserve_paths(8);
        let mut world = TestWorld::new(7);
        world.enhanced_post_walk = true;
        world.deck = Some([-100., -100., 100., 100.]);
        match hazard {
            "wall" => world.walls.push([-8., 8., 8., 8.]),
            "pit" => world.pits.push([-8., 6., 8., 10.]),
            _ => {}
        }
        let mut unit = make_soldier(1, Vec3::new(0., 0., -5.), false);
        let mut walk = Swbf2GroundGoto::new(nav.new_control());
        nav.swbf2.as_mut().unwrap().begin_tick(1);
        nav.swbf2_ground_goto(
            &mut walk,
            &mut unit,
            &mut world,
            Vec3::new(0., 0., 60.),
            GotoMode::Route,
        );
        let state = nav.swbf2.as_ref().unwrap();
        assert!(state.exit_work.count > 0.);
        assert!(state.barrier_search.finished && !state.barrier_search.success);
        if hazard == "open" || hazard.starts_with("late") {
            assert!(!walk.failed);
            assert_eq!(state.legs[walk.control].unwrap().exit, super::super::exits::Exit::Guarded);
            // Follow the requests through the panel. A second barrier
            // check during steering used to cancel this approved step.
            for tick in 2..=200 {
                let dt = 1. / 60.;
                // The passage closes, or its floor goes, after the approval.
                if tick == 10 && hazard == "late wall" {
                    world.walls.push([-8., 8., 8., 8.]);
                } else if tick == 10 && hazard == "late pit" {
                    world.pits.push([-8., 6., 8., 10.]);
                }
                world.time += dt;
                nav.swbf2.as_mut().unwrap().begin_tick(tick);
                nav.swbf2_ground_tick(&mut walk, &mut unit, &mut world, dt);
                nav.swbf2_navigation_input(walk.control, &mut unit, dt, None, true, &mut world);
                let request = nav.controls[walk.control].request;
                if request.valid {
                    let d = request.steering_target;
                    let (dx, dz) = (d.x - unit.position.x, d.z - unit.position.z);
                    let step = 0.1 / v8math::max(0.1, v8math::hypot(dx, dz));
                    unit.position.x += step * dx;
                    unit.position.z += step * dz;
                }
            }
            if hazard == "open" {
                assert!(unit.position.z > 10., "turned back at {:?}", unit.position);
            } else {
                assert!(unit.position.z < 8., "{hazard}: went on to {:?}", unit.position);
                assert!(walk.failed && !nav.controls[walk.control].request.valid, "{hazard}");
            }
        } else {
            assert!(walk.failed, "{hazard}");
            assert!(!nav.controls[walk.control].request.valid);
        }
    }
}
