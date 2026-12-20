use super::*;
use rules::events::{ObjectProperty, RuleError::*};

#[test]
fn rejected_object_writes_leave_the_command_available() {
    let mut w = world();
    let (_, h) = prop(&mut w, false);
    let mut stale = h.clone();
    stale.life += 1.;
    let object = ObjectHandle::Prop(h);
    prepare_tail(&mut w);
    callback(&mut w, 1, move |_, a| {
        assert_eq!(a.set_health(&object, -1.), Err(InvalidValue));
        assert_eq!(a.kill_object(&ObjectHandle::Prop(stale.clone())), Err(StaleHandle));
        assert_eq!(a.set_property(&object, ObjectProperty::Locked(true)), Err(NotAvailable));
        assert_eq!(a.set_health(&object, 40.), Ok(()));
        assert_eq!(a.kill_object(&object), Err(LimitReached));
        assert_eq!(a.object_health(&object), Ok((40., 100.)));
    });
    tick(&mut w, 1.);
}

#[test]
fn maximum_health_must_be_positive_before_repairing_a_destroyed_object() {
    for trap in [false, true] {
        let mut w = world();
        let (_, h) = prop(&mut w, trap);
        prepare_tail(&mut w);
        let object = ObjectHandle::Prop(h.clone());
        callback(&mut w, 12, move |_, a| {
            assert_eq!(a.object_alive(&object), Ok(false));
            for invalid in [0., -0., -1., f64::NAN, f64::INFINITY] {
                assert_eq!(a.set_property(&object, ObjectProperty::MaxHealth(invalid)), Err(InvalidValue));
            }
            assert_eq!(a.object_health(&object), Ok((0., 100.)));
            assert_eq!(a.set_property(&object, ObjectProperty::MaxHealth(50.)), Ok(()));
            assert_eq!(a.set_health(&object, 1.), Ok(()));
            assert_eq!(a.object_alive(&object), Ok(false));
            assert_eq!(a.object_health(&object), Ok((1., 50.)));
        });
        f3::with_services_in(&mut w, |w, s| crate::units::f3_props::command_hit_in(w, 0, 0., None, None, s.unwrap()));
        if trap {
            live_step(&mut w, 1.);
            live_step(&mut w, 2.);
        }
        tick(&mut w, 1.);
        assert!(!crate::battle::f4::frame_in(&w.battle, &h).alive());
    }
}

#[test]
fn respawning_an_indestructible_posts_building_reactivates_the_post_without_a_health_write() {
    check_post_restore(false);
}

#[test]
fn a_script_killed_indestructible_post_returns_with_exactly_one_new_life() {
    check_post_restore(true);
}

fn check_post_restore(killed: bool) {
    let mut w = world();
    let (building, handle) = configured_prop(&mut w, false, |b| {
        b.settings.max_health = f64::INFINITY;
        b.live.settings.max_health = f64::INFINITY;
        b.state.health = f64::INFINITY;
        b.live.state.building.health = f64::INFINITY;
    });
    let post = w.sim.store.post.insert(Post {
        active: false, team: 1., building: Some(building), ..Default::default()
    });
    w.sim.store.command_posts.posts.push(post);
    prepare_tail(&mut w);
    let object = ObjectHandle::Prop(handle.clone());
    callback(&mut w, 1 + usize::from(killed), move |_, a| {
        if killed {
            a.kill_object(&object).unwrap();
            assert_eq!(a.object_alive(&object), Ok(false));
        }
        assert_eq!(a.set_health(&object, f64::INFINITY), Err(InvalidValue));
        assert_eq!(a.respawn_object(&object), Ok(()));
        assert_eq!(a.respawn_object(&object), Err(LimitReached));
        if killed { assert_eq!(a.object_alive(&object), Err(StaleHandle)); }
    });
    tick(&mut w, 1. / 60.);
    assert!(w.sim.store.post.get(post).unwrap().active);
    let buildings = &crate::battle::f4::live_ref(&w.battle).buildings;
    let current = buildings.current(&handle).unwrap();
    assert_eq!(current.life, handle.life + if killed { 1. } else { 0. });
    let building = buildings.get(&current).unwrap();
    assert!(building.state.building.alive());
    assert_eq!((building.state.building.health, building.settings.max_health), (f64::INFINITY, f64::INFINITY));
}

#[test]
fn post_team_through_the_building_resets_capture_clocks() { check_post_assignment(true); }

#[test]
fn post_team_through_the_post_updates_its_building() { check_post_assignment(false); }

fn check_post_assignment(use_building: bool) {
    let mut w = world();
    soldier(&mut w, 2.);
    let (building, handle) = prop(&mut w, false);
    let post = w.sim.store.post.insert(Post {
        active: true, team: 1., building: Some(building),
        capture: Some(Built { r#type: RegionType::Sphere, radius: 5., ..Default::default() }),
        neutralize_time: 10., capture_time: 10., progress: 0.75, toward: 2., neutralize: 0.5,
        ..Default::default()
    });
    w.sim.store.command_posts.posts.push(post);
    prepare_tail(&mut w);
    let prop = ObjectHandle::Prop(handle);
    let placed = ObjectHandle::Post(SpawnPost::Post(post));
    callback(&mut w, 1, move |batch, a| {
        assert!(batch.events().is_empty());
        let target = if use_building { &prop } else { &placed };
        a.set_property(target, ObjectProperty::Team(2.)).unwrap();
        assert_eq!((a.object_team(&prop), a.object_team(&placed)), (Ok(2.), Ok(2.)));
    });
    tick(&mut w, 1. / 60.);
    let p = w.sim.store.post.get(post).unwrap();
    assert_eq!((p.team, p.progress, p.toward, p.neutralize), (2., 0., 0., 0.));
}

#[test]
fn scripts_move_suspend_and_restore_capture_through_a_post_or_its_building() {
    let mut w = world();
    let (building, handle) = prop(&mut w, false);
    let post = w.sim.store.post.insert(Post {
        active: true, team: 1., building: Some(building),
        neutralize_time: 10., capture_time: 10., ..Default::default()
    });
    w.sim.store.command_posts.posts.push(post);
    let map = bfe_content::json::parse(r#"{"scriptRegions":[
        {"name":"gate","type":"box","size":[4,5,6],"center":[30,0,0]},
        {"name":"xxx","type":"sphere","size":[2,0,0],"center":[70,0,0]}]}"#).unwrap();
    w.fleet.map = Some(crate::vehicles::native::MapRules::from_json(&map, -110.0));
    prepare_tail(&mut w);
    let prop = ObjectHandle::Prop(handle);
    let placed = ObjectHandle::Post(SpawnPost::Post(post));
    let mut stage = 0;
    callback(&mut w, 1, move |_, a| {
        let (target, name) = match stage {
            0 => (&prop, "Gate"),
            1 => (&placed, "gate_xxx"),
            2 => (&placed, "xxx"),
            _ => (&prop, "gate"),
        };
        assert_eq!(a.set_capture_region(target, "missing"), Err(UnknownName));
        assert_eq!(a.set_capture_region(target, name), Ok(()));
        assert_eq!(a.set_capture_region(target, "gate"), Err(LimitReached));
        stage += 1;
    });
    for expected in [Some(30.), None, Some(70.), Some(30.)] {
        tick(&mut w, 1. / 60.);
        let p = w.sim.store.post.get(post).unwrap();
        assert_eq!(p.team, 1.);
        assert_eq!(p.capture.as_ref().map(|region| region.center[0]), expected);
        for x in [30., 70.] {
            let point = three::Vector3::new(x, 0., 0.);
            assert_eq!(crate::battle::posts::contains(p, &point), expected == Some(x));
        }
    }
}
