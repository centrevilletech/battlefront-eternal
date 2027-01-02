use bfe_presentation::{
    layout::{command as c, command_kind as ck, draw as d, draw_kind as dk, frame as f, header as h},
    Limits, Presentation,
};

const SPEED: f64 = 175.0;
const FRAMES: usize = 30;

// An invented trail on a round flying SPEED m/s along +z at 60 frames a second: one emitter
// of still flares, 100 a second, each living 0.1 s and shrinking to a fifth as it fades. With
// `register_step` the flares are left where they were born (the 2005 packs' default); without
// it (the packs' NoRegisterStep) they ride the emitter. Returns where the head is and each drawn
// flare's z and size.
fn flares(register_step: bool) -> (f64, Vec<(f64, f64)>) {
    let mut content: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/presentation.json")).unwrap();
    let mut flare = content["definitions"][0].clone();
    flare["burstDelay"] = serde_json::json!([0.01, 0.01]);
    flare["burstCount"] = serde_json::json!([1, 1]);
    flare["maxParticles"] = serde_json::json!([-1, -1]);
    flare["registerStep"] = serde_json::json!(register_step);
    flare["spawner"]["box"] = serde_json::json!([[0, 0], [0, 0], [0, 0]]);
    flare["spawner"]["positionScale"] = serde_json::json!([0, 0]);
    flare["spawner"]["velocityScale"] = serde_json::json!([0, 0]);
    flare["spawner"]["inheritVelocity"] = serde_json::json!([0, 0]);
    flare["spawner"]["size"] = serde_json::json!([2, 2]);
    flare["spawner"]["color"] = serde_json::json!({"channels": [[128, 128], [255, 255], [255, 255], [48, 48]]});
    flare["transformer"] = serde_json::json!({
        "lifetime": 0.1,
        "size": [{"lifetime": 0.1, "scale": 0.2}],
        "color": [{"lifetime": 0.1, "reach": [128, 255, 255, 0]}]
    });
    content["definitions"] = serde_json::json!([flare]);
    content["groups"] = serde_json::json!([[], [0]]);
    let limits = Limits { effects: 2, emitters: 2, particles: 64, commands: 2, events: 256 };
    let mut p = Presentation::new(serde_json::from_value(content).unwrap(), limits);
    p.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
    p.input[f::PRESENT] = 1.0;
    let mut z = 0.0;
    for frame in 0..FRAMES {
        let at = f::STRIDE;
        p.input[at..at + c::STRIDE].fill(0.0);
        p.input[at + c::SEQUENCE] = frame as f64 + 1.0;
        p.input[at + c::KIND] = if frame == 0 { ck::SPAWN } else { ck::SYNC } as f64;
        p.input[at + c::ID] = 1.0;
        p.input[at + c::GENERATION] = 1.0;
        p.input[at + c::CONTENT] = 1.0;
        p.input[at + c::QUATERNION + 3] = 1.0;
        p.input[at + c::SCALE] = 1.0;
        p.input[at + c::TINT] = 1.0;
        p.input[at + c::POSITION + 2] = z;
        p.input[at + c::VELOCITY + 2] = SPEED;
        p.input[at + c::SECONDS] = f64::NAN;
        p.input[at + c::EMITTER] = 1e18;
        p.input[f::COMMANDS] = 1.0;
        p.input[f::DT] = 1.0 / 60.0;
        p.input[f::FRAME] = frame as f64;
        p.frame();
        if frame + 1 < FRAMES {
            z += SPEED / 60.0;
        }
    }
    let rows = p.header[h::DRAWS] as usize;
    let drawn = (0..rows)
        .map(|i| &p.draws[i * d::STRIDE..(i + 1) * d::STRIDE])
        .filter(|row| row[d::KIND] == dk::PARTICLE as f64)
        .map(|row| (row[d::POSITION + 2], row[d::SIZE]))
        .collect();
    (z, drawn)
}

// The 2005 rule a round's trail follows: a flare left where it was born makes a comet, its
// newest and largest flares at the round and the rest shrinking behind for as far as the round
// flies in a flare's life (17.5 m at 175 m/s); a flare that rides the emitter stays at the round.
#[test]
fn a_fast_rounds_flares_trail_behind_it_unless_they_ride_the_emitter() {
    let (head, comet) = flares(true);
    assert!(comet.len() >= 5, "a trail of flares: {comet:?}");
    let tail = comet.iter().map(|&(z, _)| z).fold(f64::INFINITY, f64::min);
    let front = comet.iter().map(|&(z, _)| z).fold(f64::NEG_INFINITY, f64::max);
    assert!(front <= head + 1e-6 && head - front < SPEED / 60.0 + 1e-6, "the newest flare is at the round: {front} {head}");
    assert!(head - tail > 0.6 * SPEED * 0.1 && head - tail <= SPEED * 0.1 + SPEED / 60.0, "the comet is as long as a flare's life of flight: {}", head - tail);
    let (biggest_z, _) = comet.iter().copied().fold((0.0, 0.0), |best, flare| if flare.1 > best.1 { flare } else { best });
    assert!(head - biggest_z < SPEED / 60.0 + 1e-6, "its largest flare is at its head: {biggest_z} {head}");
    let (head, riding) = flares(false);
    assert!(!riding.is_empty());
    for (z, _) in riding {
        assert!((z - head).abs() < 1e-6, "a riding flare stays at the round: {z} {head}");
    }
}
