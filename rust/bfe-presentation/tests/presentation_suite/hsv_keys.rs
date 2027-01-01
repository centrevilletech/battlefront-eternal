use bfe_presentation::{
    layout::{command as c, command_kind as ck, draw as d, draw_kind as dk, frame as f, header as h},
    Limits, Presentation,
};

// One grey particle spawned in hue, saturation and value (no saturation, value
// 60 of 255) whose only colour key raises the value by 120 over its first second.
// Returns the drawn colour after three quarters of a second.
fn drawn_colour(hsv_keys: bool) -> [f64; 4] {
    drawn(hsv_keys, serde_json::json!([[0, 0], [0, 0], [60, 60], [200, 200]]), serde_json::json!([{"lifetime": 1.0, "move": [0, 0, 120, 0]}]))
}

fn drawn(hsv_keys: bool, channels: serde_json::Value, keys: serde_json::Value) -> [f64; 4] {
    let mut content: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/presentation.json")).unwrap();
    let mut grey = content["definitions"][0].clone();
    grey["burstCount"] = serde_json::json!([1, 1]);
    grey["maxParticles"] = serde_json::json!([1, 1]);
    grey["spawner"]["color"] = serde_json::json!({"channels": channels, "hsv": true});
    grey["transformer"]["color"] = keys;
    grey["hsvKeys"] = serde_json::json!(hsv_keys);
    content["definitions"] = serde_json::json!([grey]);
    content["groups"] = serde_json::json!([[], [0]]);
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
    p.input[at + c::QUATERNION + 3] = 1.0;
    p.input[at + c::SCALE] = 1.0;
    p.input[at + c::TINT] = 1.0;
    p.input[at + c::SECONDS] = f64::NAN;
    p.input[at + c::EMITTER] = 1e18;
    p.input[f::COMMANDS] = 1.0;
    p.input[f::DT] = 0.25;
    p.frame();
    p.input[f::COMMANDS] = 0.0;
    for frame in 1..=2 {
        p.input[f::FRAME] = frame as f64;
        p.frame();
    }
    let rows = p.header[h::DRAWS] as usize;
    let row = (0..rows)
        .map(|i| &p.draws[i * d::STRIDE..(i + 1) * d::STRIDE])
        .find(|row| row[d::KIND] == dk::PARTICLE as f64)
        .expect("the particle is drawn");
    std::array::from_fn(|i| row[d::COLOR + i])
}

#[test]
fn a_value_key_brightens_a_grey_hsv_particle_and_keeps_it_grey() {
    let [r, g, b, a] = drawn_colour(true);
    assert!((r - g).abs() < 1e-9 && (g - b).abs() < 1e-9, "stays grey: {r} {g} {b}");
    assert!(r > 60.0 / 255.0 + 0.1, "brighter than it was born: {r}");
    assert!((a - 200.0 / 255.0).abs() < 1e-9);
    // The released presentation moves the blue channel instead.
    let [r, _, b, _] = drawn_colour(false);
    assert!(b > r + 0.1, "the released keys tint it blue: {r} {b}");
}

// A full-saturation cyan-blue (hue 140 of 255) whose hue key moves it back by 200 at once:
// the hue passes red and turns round to violet (hue 195), so blue stays full and red half,
// where a hue stopped at red would leave no blue.
#[test]
fn a_hue_key_carries_the_hue_round_the_colour_circle() {
    let [r, g, b, _] = drawn(true, serde_json::json!([[140, 140], [255, 255], [255, 255], [255, 255]]), serde_json::json!([{"lifetime": 0.0, "move": [-200, 0, 0, 0]}]));
    assert!(b > 0.9 && r > 0.3 && r < 0.9 && g < 0.05, "violet: {r} {g} {b}");
}

#[test]
fn spray_loses_saturation_as_it_fades_without_losing_green() {
    let [r, g, b, a] = drawn(
        true,
        serde_json::json!([[150, 150], [48, 48], [255, 255], [200, 200]]),
        serde_json::json!([{"lifetime": 1.5, "reach": [150, 0, 255, 0]}]),
    );
    assert!((r * 255. - 231.).abs() < 1e-9);
    assert!(g > r && g < b);
    assert!((b - 1.).abs() < 1e-9);
    assert!((a * 255. - 100.).abs() < 1e-9);
}
