use super::*;
use crate::local::space;

type Row = [f64; draw::REC_STRIDE];

// All looks and all parts deliberately use the same geometry and palette size.
// Only the three motion fields can distinguish them.
fn look(parts: usize) -> Look {
    let mut rig = HullRig::new(&Default::default());
    rig.tree.node_mut(rig.root).matrix_auto_update = false;
    let mut row = [0.; draw::REC_STRIDE];
    row[draw::REC_KIND] = 1.;
    row[draw::REC_GEOMETRY] = 17.;
    for at in [draw::REC_WORLD, draw::REC_BIND, draw::REC_BIND_INVERSE] {
        row[at..at + 16].copy_from_slice(&Matrix4::default().elements);
    }
    Look {
        rig,
        bind: vec![],
        inverses: vec![Matrix4::default()],
        skin: vec![0.; 16],
        rows: vec![row; parts],
        moving_locals: vec![Matrix4::default(); parts],
        names: vec![],
        nodes: vec![0.; 16],
        wobble: None,
        rotate: vec![],
        spin: vec![],
        stale: true,
    }
}

fn building(id: usize, parts: usize) -> Building {
    Building {
        turret: false,
        looks: [Some(look(parts)), None, None],
        ..tests::test_turret(id, 0, [0.; 3])
    }
}

// Exercise the same writer used by both projections, with independent record
// and palette prefixes standing in for other actors entering the view.
fn draw_rows<const N: usize>(scene: &Buildings, prefix: usize) -> [(Row, [f32; 16]); N] {
    let mut input = [0.; draw::IN_RECORDS + 4 * draw::REC_STRIDE];
    let mut bones = [[0.; 16]; 5];
    let mut overflow = draw::InstanceOverflow::default();
    let end = scene.append_into(
        &mut input,
        bones.as_flattened_mut(),
        &mut overflow,
        prefix,
        prefix * 2,
    );
    assert_eq!(end, (prefix + N, prefix * 2 + N));
    assert_eq!(overflow.frame_drops, 0);
    let rows = input[draw::IN_RECORDS..]
        .as_chunks::<{ draw::REC_STRIDE }>()
        .0;
    std::array::from_fn(|i| {
        let row = rows[prefix + i];
        (row, bones[row[draw::REC_BONE_AT] as usize])
    })
}

fn key(row: &Row) -> [f64; 3] {
    [
        row[draw::REC_MOTION_ID],
        row[draw::REC_MOTION_GENERATION],
        row[draw::REC_MOTION_PART],
    ]
}

#[test]
fn interpolated_frigate_and_turning_station_keep_distinct_keys_across_compaction() {
    let mut ship = building(0, 2);
    ship.moving_instance = Some(37);
    let mut station = building(9, 1);
    station.station = true;
    station.turning = true;
    let mut scene = Buildings::from_rows(vec![ship, station]);
    let counts = space::Counts {
        props: 1,
        buildings: 1,
        ..Default::default()
    };
    let mut frame = space::Frame::reserved(counts);
    let translation = |x| {
        let mut matrix = Matrix4::default();
        matrix.elements[12] = x;
        matrix.elements
    };
    let mut history = space::History::new(counts);
    for (tick, x) in [(10, 8.), (11, 12.)] {
        frame.tick = tick;
        frame.props.push(space::Moving {
            instance: 37,
            previous: translation(x),
            current: translation(x + 4.),
        });
        frame.systems.push(space::System {
            building: 0,
            generation: 4,
            team: 1,
            alive: true,
            health: 100.,
            max_health: 100.,
            shield: 0.,
            max_shield: 0.,
        });
        history.publish(&mut frame);
    }
    let mut receiver = Receiver::new(serde_json::Value::Null);
    receiver.space = Some(history);
    let mut effects = HullEffects::new();
    receiver.clock.shown = 9.25;
    scene.frame(&receiver, 1. / 60., &mut effects);
    let [(hull, skin), (panel, _), (station, turn)] = draw_rows::<3>(&scene, 0);
    assert_eq!(hull[draw::REC_MOTION_ID], 5. * 4_294_967_296.);
    assert_eq!(station[draw::REC_MOTION_ID], hull[draw::REC_MOTION_ID] + 9.);
    assert_eq!(hull[draw::REC_MOTION_PART], 0.);
    assert_eq!(panel[draw::REC_MOTION_PART], 1.);
    assert_eq!(hull[draw::REC_MOTION_ID], panel[draw::REC_MOTION_ID]);
    assert_eq!(
        hull[draw::REC_MOTION_GENERATION],
        panel[draw::REC_MOTION_GENERATION]
    );
    assert_eq!(hull[draw::REC_WORLD + 12], 9.);
    assert_eq!(skin[12], 9.);

    receiver.clock.shown = 10.25;
    let ([(next, moved), (part, _), (fixed, turned)], allocations) =
        bfe_test_alloc::measure_thread(|| {
            scene.frame(&receiver, 1. / 60., &mut effects);
            draw_rows::<3>(&scene, 1)
        });
    assert_eq!(allocations, 0);
    assert_eq!(
        [key(&next), key(&part), key(&fixed)],
        [key(&hull), key(&panel), key(&station)]
    );
    assert_eq!(next[draw::REC_WORLD + 12], 13.);
    assert_eq!(next[draw::REC_BIND_INVERSE + 12], -13.);
    assert_eq!(moved[12], 13.);
    let world = draw::REC_WORLD..draw::REC_WORLD + 16;
    assert_eq!(fixed[world.clone()], station[world]);
    assert_ne!(turned, turn);

    // The replacement system is already alive when it is next sampled.
    let history = receiver.space.as_mut().unwrap();
    history.latest_mut().unwrap().systems[0].generation += 1;
    scene.frame(&receiver, 0., &mut effects);
    let [(new_ship, _), _, (same_station, _)] = draw_rows::<3>(&scene, 0);
    assert_ne!(key(&new_ship), key(&next));
    assert_eq!(key(&same_station), key(&fixed));
}

fn generation(scene: &mut Buildings, receiver: &Receiver, dt: f64) -> f64 {
    scene.frame(receiver, dt, &mut HullEffects::new());
    let [(row, _)] = draw_rows::<1>(scene, 0);
    row[draw::REC_MOTION_GENERATION]
}

#[test]
fn death_clip_wreck_and_in_place_rebuild_do_not_share_history() {
    let mut post = building(0, 1);
    post.looks[1] = Some(look(1));
    post.objective = Some(Objective {
        pose: bfe_pose::Pose::new(0, -1),
        idle: None,
        death: None,
        span: 1.,
        left: 0.,
        time: 0.,
        seen: false,
        effects: None,
        body: Body::default(),
    });
    let mut scene = Buildings::from_rows(vec![post]);
    let mut receiver = Receiver::new(serde_json::Value::Null);
    let mut summary = [0.; r::STRIDE];
    summary[r::KIND] = k::SUMMARY as f64;
    summary[r::SCHEMA] = 7.;
    let built = br#"[0,"built",100,1,null,0,0,0,0,false,false]"#;
    let dead = br#"[0,"destroyed",0,1,null,0,0,0,0,false,false]"#;
    receiver.publications.push(&summary, built);
    let idle = generation(&mut scene, &receiver, 0.);
    receiver.publications.clear();
    receiver.publications.push(&summary, dead);
    let dying = generation(&mut scene, &receiver, 0.25);
    receiver.publications.clear();
    assert_ne!(dying, idle);
    assert_eq!(scene.rows[0].draw_look(), 0);
    assert_eq!(generation(&mut scene, &receiver, 0.25), dying);
    let wreck = generation(&mut scene, &receiver, 0.5);
    assert_ne!(wreck, dying);
    assert_eq!(scene.rows[0].draw_look(), 1);
    assert_eq!(generation(&mut scene, &receiver, 0.5), wreck);

    receiver.publications.push(&summary, built);
    let repaired = generation(&mut scene, &receiver, 0.);
    assert_ne!(repaired, idle);
    assert_ne!(repaired, wreck);
    receiver.publications.clear();
    receiver.publications.push(&summary, dead);
    receiver.publications.push(&summary, built);
    assert_ne!(generation(&mut scene, &receiver, 0.), repaired);
    assert_eq!(scene.rows[0].draw_look(), 0);
}

#[test]
fn turret_pad_history_ends_on_reuse_rewind_or_epoch_change() {
    let mut pad = tests::test_turret(3, 2, [0.; 3]);
    pad.looks[1] = Some(look(1));
    pad.looks[2] = Some(look(1));
    let mut scene = Buildings::from_rows(vec![pad]);
    let mut receiver = Receiver::new(serde_json::Value::Null);
    let mut row = [0.; r::STRIDE];
    row[r::KIND] = k::TURRET as f64;
    row[r::BUILDING] = 3.;
    row[r::ID] = 7.;
    row[r::GENERATION] = 1.;
    receiver.set_test_row(0, row);
    receiver.clock.shown = 24.;
    let pad = generation(&mut scene, &receiver, 0.);
    assert_eq!(generation(&mut scene, &receiver, 0.), pad);
    row[r::GENERATION] += 1.;
    receiver.set_test_row(0, row);
    let replaced = generation(&mut scene, &receiver, 0.);
    assert_ne!(replaced, pad);
    row[r::STATE] = 2.;
    receiver.set_test_row(0, row);
    let wreck = generation(&mut scene, &receiver, 0.);
    assert_ne!(wreck, replaced);
    assert_eq!(scene.rows[0].draw_look(), 1);
    receiver.clock.shown = 4.;
    let rewound = generation(&mut scene, &receiver, 0.);
    assert_ne!(rewound, wreck);
    receiver.epoch += 1.;
    let new_match = generation(&mut scene, &receiver, 0.);
    assert_ne!(new_match, rewound);
    assert_eq!(generation(&mut scene, &receiver, 0.), new_match);
}
