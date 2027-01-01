use bfe_presentation::{
    layout::{command as c, command_kind as ck, draw as d, frame as f, header as h},
    Limits, Presentation,
};
use serde_json::json;

fn present_flat(swbf2: bool, nested: bool, registered: bool, rotation: f64) -> Presentation {
    let mut content: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/presentation.json")).unwrap();
    let mut flat = content["definitions"][0].clone();
    flat["geometry"]["type"] = json!("billboard");
    flat["spawner"]["positionScale"] = json!([0, 0]);
    flat["spawner"]["velocityScale"] = json!([0, 0]);
    flat["spawner"]["offset"] = json!([[3, 3], [0, 0], [0, 0]]);
    flat["spawner"]["startRotation"] = json!([rotation, rotation]);
    flat["spawner"]["rotationVelocity"] = json!([0, 0]);
    flat["transformer"]["position"] = json!([]);
    flat["registerStep"] = json!(registered);
    flat["burstCount"] = json!([1, 1]);
    flat["maxParticles"] = json!([1, 1]);
    flat["gpu"] = json!(false);
    let mut parent = flat.clone();
    parent["geometry"]["type"] = json!("emitter");
    parent["spawner"]["offset"] = json!([[0, 0], [0, 0], [2, 2]]);
    parent["child"] = json!(2);
    content["definitions"] = json!([parent, flat]);
    content["groups"] = json!([[], [0], [1]]);
    content["swbf2_particle_axes"] = json!(swbf2);
    let mut p = Presentation::new(
        serde_json::from_value(content).unwrap(),
        Limits { effects: 4, emitters: 4, particles: 8, commands: 2, events: 16 },
    );
    p.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
    p.input[f::PRESENT] = 1.;
    p.input[f::DT] = 0.01;
    p.input[f::COMMANDS] = 1.;
    let cmd = &mut p.input[f::STRIDE..];
    cmd[c::KIND] = ck::SPAWN as f64;
    cmd[c::SEQUENCE] = 1.;
    cmd[c::ID] = 1.;
    cmd[c::GENERATION] = 1.;
    cmd[c::CONTENT] = if nested { 1. } else { 2. };
    cmd[c::POSITION] = 20.;
    cmd[c::QUATERNION + 1] = 1.;
    cmd[c::SCALE] = 1.;
    cmd[c::SECONDS] = f64::NAN;
    cmd[c::EMITTER] = 1e18;
    p.frame();
    assert_eq!(p.header[h::DRAWS], 1.);
    p
}

fn child_draw(swbf2: bool, nested: bool, registered: bool, rotation: f64) -> Vec<f64> {
    present_flat(swbf2, nested, registered, rotation).draws[..d::STRIDE].to_vec()
}

fn check(row: &[f64], field: usize, expected: [f64; 3]) {
    for (actual, wanted) in row[field..field + 3].iter().zip(expected) {
        assert!((actual - wanted).abs() < 1e-8, "{actual} differs from {wanted}");
    }
}

#[test]
fn child_origin_follows_the_turned_parent_and_its_offsets_use_the_games_axes() {
    for registered in [false, true] {
        check(&child_draw(true, true, registered, 0.), d::POSITION, [23., 0., -2.]);
        check(&child_draw(false, true, registered, 0.), d::POSITION, [17., 0., -2.]);
    }
}

#[test]
fn a_live_socket_moves_attached_particles_and_leaves_released_ones_in_place() {
    for (registered, expected) in [(false, 33.), (true, 17.)] {
        let mut p = present_flat(true, false, registered, 0.);
        p.input[f::FRAME] = 1.;
        let cmd = &mut p.input[f::STRIDE..];
        cmd[c::SEQUENCE] = 2.;
        cmd[c::KIND] = ck::SYNC as f64;
        cmd[c::POSITION] = 30.;
        cmd[c::QUATERNION + 1] = 0.;
        cmd[c::QUATERNION + 3] = 1.;
        p.frame();
        check(&p.draws, d::POSITION, [expected, 0., 0.]);
    }
}

#[test]
fn flat_particles_select_a_plane_and_turn_within_it() {
    for (mode, a, b) in [
        (0., [1., 0., 0.], [0., 1., 0.]),
        (1., [0., 1., 0.], [1., 0., 0.]),
        (2., [0., 0., 1.], [0., 1., 0.]),
        (3., [1., 0., 0.], [0., -1., 0.]),
        (4., [1., 0., 0.], [0., 0., -1.]),
        (5., [0., 1., 0.], [0., 0., -1.]),
    ] {
        let row = child_draw(true, false, true, mode + 0.25);
        check(&row, d::AXIS, a);
        check(&row, d::AXIS2, b);
    }
    let following = child_draw(true, false, false, 5.25);
    check(&following, d::AXIS2, [0., 0., 1.]);
}
