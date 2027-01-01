use bfe_presentation::{
    layout::{command as c, command_kind as ck, draw as d, draw_kind as dk, frame as f, header as h},
    Limits, Presentation,
};

// One model emitter on an effect turned a quarter round about its up axis, with
// no start rotation and no spin: held, the drawn model keeps the effect's turn;
// unheld, it takes the released random turn of its own.
fn drawn_turn(held: bool) -> [f64; 4] {
    let mut content: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/presentation.json")).unwrap();
    let mut model = content["definitions"][0].clone();
    model["geometry"]["type"] = serde_json::json!("geometry");
    model["spawner"]["startRotation"] = serde_json::json!([0, 0]);
    model["spawner"]["rotationVelocity"] = serde_json::json!([0, 0]);
    model["burstCount"] = serde_json::json!([1, 1]);
    model["maxParticles"] = serde_json::json!([1, 1]);
    content["definitions"] = serde_json::json!([model]);
    content["groups"] = serde_json::json!([[], [0]]);
    content["held_model_turn"] = serde_json::json!(held);
    let limits = Limits { effects: 2, emitters: 2, particles: 4, commands: 2, events: 8 };
    let mut p = Presentation::new(serde_json::from_value(content).unwrap(), limits);
    p.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
    p.input[f::PRESENT] = 1.0;
    let at = f::STRIDE;
    p.input[at + c::SEQUENCE] = 1.0;
    p.input[at + c::KIND] = ck::SPAWN as f64;
    p.input[at + c::ID] = 1.0;
    p.input[at + c::GENERATION] = 1.0;
    p.input[at + c::CONTENT] = 1.0;
    let half = std::f64::consts::FRAC_PI_4;
    p.input[at + c::QUATERNION + 1] = half.sin();
    p.input[at + c::QUATERNION + 3] = half.cos();
    p.input[at + c::SCALE] = 1.0;
    p.input[at + c::SECONDS] = f64::NAN;
    p.input[at + c::EMITTER] = 1e18;
    p.input[f::COMMANDS] = 1.0;
    p.input[f::DT] = 1.0 / 60.0;
    p.frame();
    p.input[f::COMMANDS] = 0.0;
    p.input[f::FRAME] = 1.0;
    p.frame();
    let rows = p.header[h::DRAWS] as usize;
    let row = (0..rows)
        .map(|i| &p.draws[i * d::STRIDE..(i + 1) * d::STRIDE])
        .find(|row| row[d::KIND] == dk::MODEL as f64)
        .expect("the model particle is drawn");
    std::array::from_fn(|i| row[d::TURN + i])
}

#[test]
fn a_held_model_particle_keeps_its_effects_turn_and_an_unheld_one_takes_a_random_turn() {
    let half = std::f64::consts::FRAC_PI_4;
    let effect = [0.0, half.sin(), 0.0, half.cos()];
    let held = drawn_turn(true);
    for i in 0..4 {
        assert!((held[i] - effect[i]).abs() < 1e-9, "held turn {held:?} is not the effect's {effect:?}");
    }
    let unheld = drawn_turn(false);
    assert!((0..4).any(|i| (unheld[i] - effect[i]).abs() > 1e-3), "the released turn stays random: {unheld:?}");
}
