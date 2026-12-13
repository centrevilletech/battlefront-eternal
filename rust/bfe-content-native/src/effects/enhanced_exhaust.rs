//! The Enhanced engine exhaust of 2005 craft, made when a mission effect pack is
//! read, from each craft's own thrust mounts: the same nozzle points and the
//! colour of the craft's own exhaust. Nothing is listed by hand, so every craft
//! with a ThrustEffect gets it. Six mounts join each thrust mount:
//! - `plume`: a white-hot core, a plume in the engine's colour that grows with
//!   speed (its particles take a backward share of the craft's velocity) and a
//!   soft halo; it burns and scales as the thrust does;
//! - `wake`: the hot air a burning engine leaves behind its nozzle, short and
//!   wide while the craft is slow, trailing further the faster it flies;
//! - `boost`: a hot streak thrown back and a longer, stronger wake, shown by the
//!   contrail rule (past MaxSpeed, so while boosting);
//! - `deck`: on the surface under the nozzle while the craft takes off, lands or
//!   hovers low (the client finds the surface and thins it with height): hot
//!   air blasted out along the floor and rising off it;
//! - `lift`: at the nozzle while the craft takes off or lands, hot air blown
//!   straight down and billowing out behind;
//! - `idle`: at the nozzle while the craft rests on a deck with its pilot
//!   aboard, a low shimmer drifting back and down and a little heat rising.
//!
//! Hot air has no colour of its own: its particles are heat haze (`haze` on
//! their geometry), which the client draws by bending the scene behind them.
//!
//! The client draws them only with Enhanced exhaust; the craft's ThrustEffect
//! (the Classic look) always draws.
use serde_json::{json, Value};

/// Effect group names the generated mounts play (prefix, then the craft's
/// own thrust effect name).
pub const PLUME: &str = "enhanced_plume:";
pub const BOOST: &str = "enhanced_boost:";
pub const DECK: &str = "enhanced_deck:";
pub const LIFT: &str = "enhanced_lift:";
pub const IDLE: &str = "enhanced_idle:";
pub const WAKE: &str = "enhanced_wake:";

/// How far the scene behind a heat haze particle bends at its full strength,
/// in metres at the particle, and how much it softens there (a level of the
/// scene copy's smaller images).
pub const HAZE_BEND: f64 = 0.095;
pub const HAZE_SOFTEN: f64 = 0.9;

/// The engine's colour: the spawn colour of the earliest additive particle
/// emitter of the craft's thrust effect, 0 to 255 a channel.
fn engine_colour(group: &Value) -> Option<[f64; 3]> {
    group.as_array()?.iter().find_map(|emitter| {
        let geometry = &emitter["geometry"];
        if geometry["type"] != "particle" || geometry["blend"] != "additive" {
            return None;
        }
        let channels = emitter["spawner"]["color"]["channels"].as_array()?;
        let mid = |i: usize| -> Option<f64> {
            let pair = channels.get(i)?.as_array()?;
            Some((pair.first()?.as_f64()? + pair.get(1)?.as_f64()?) * 0.5)
        };
        Some([mid(0)?, mid(1)?, mid(2)?])
    })
}

pub(super) fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// One emitter in the pack's own authored form.
#[allow(clippy::too_many_arguments)]
pub(super) fn emitter(
    name: &str,
    kind: &str,
    blend: &str,
    texture: &str,
    every: [f64; 2],
    count: [f64; 2],
    life: f64,
    world: bool,
    size: [f64; 2],
    rgba: [f64; 4],
    spawn_box: [[f64; 2]; 3],
    speed: [f64; 2],
    sizes: Value,
    colours: Value,
) -> Value {
    let channel = |v: f64| json!([v.clamp(0., 255.), v.clamp(0., 255.)]);
    json!({
        "name": name,
        "startDelay": [0.0, 0.0],
        "burstDelay": every,
        "burstCount": count,
        "maxParticles": [-1.0, -1.0],
        "size": [1.0, 1.0],
        "color": {"channels": [[255.0, 255.0], [255.0, 255.0], [255.0, 255.0], [255.0, 255.0]], "hsv": false},
        "registerStep": world,
        "geometry": {"type": kind, "blend": blend, "texture": texture, "model": null, "frameSize": 1.0,
            "sparkLength": if kind == "spark" { 0.09 } else { 0.0 }, "timePerFrame": 0.0, "totalFrames": 1.0,
            "width": 0.0, "worldAligned": false},
        "spawner": {"shape": "spread", "box": spawn_box, "offset": [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
            "positionScale": [0.0, 0.0], "velocityScale": speed, "inheritVelocity": [0.0, 0.0], "size": size,
            "startRotation": [0.0, 360.0], "rotationVelocity": [-40.0, 40.0], "fadeInTime": 0.0,
            "color": {"channels": [channel(rgba[0]), channel(rgba[1]), channel(rgba[2]), channel(rgba[3])], "hsv": false}},
        "transformer": {"lifetime": life, "position": [{"lifetime": life}], "size": sizes, "color": colours},
    })
}

const BACK: [[f64; 2]; 3] = [[0.0, 0.0], [0.0, 0.0], [-1.0, -1.0]];
const STILL: [[f64; 2]; 3] = [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]];

/// An emitter of heat haze: patches of hot air with no colour of their own,
/// drawn by bending the scene behind them. A particle's opacity is how hard
/// it bends (0 to 255, `strength` at its strongest, reached `rise` seconds
/// after birth and gone by the end of its life); its colour is the faint warm
/// tint of the air at full strength. `world`: left where it was born.
#[allow(clippy::too_many_arguments)]
fn haze(
    name: &str,
    every: f64,
    life: f64,
    world: bool,
    size: [f64; 2],
    strength: f64,
    rise: f64,
    spawn_box: [[f64; 2]; 3],
    speed: [f64; 2],
    sizes: Value,
) -> Value {
    const WARM: [f64; 3] = [255., 242., 226.];
    let mut made = emitter(name, "particle", "blur", "com_sfx_smoke3", [every, every], [1., 1.], life, world,
        size, [WARM[0], WARM[1], WARM[2], 0.0], spawn_box, speed, sizes,
        json!([{"lifetime": rise, "reach": [WARM[0], WARM[1], WARM[2], strength]},
               {"lifetime": life - rise, "reach": [WARM[0], WARM[1], WARM[2], 0.0]}]));
    made["geometry"]["haze"] = json!([HAZE_BEND, HAZE_SOFTEN]);
    made["spawner"]["rotationVelocity"] = json!([-25.0, 25.0]);
    made
}

fn plume(c: [f64; 3]) -> Value {
    let hot = mix(c, [255.; 3], 0.72);
    let dim = mix(c, [0.; 3], 0.45);
    let mut core = emitter("Core", "spark", "additive", "com_sfx_flashball1", [0.01, 0.01], [1., 1.], 0.05, false,
        [0.2, 0.24], [hot[0], hot[1], hot[2], 255.], BACK, [10., 12.],
        json!([{"lifetime": 0.05, "scale": 0.5}]),
        json!([{"lifetime": 0.05, "reach": [c[0], c[1], c[2], 0.0]}]));
    core["geometry"]["sparkLength"] = json!(0.06);
    json!([
        core,
        emitter("Plume", "particle", "additive", "com_sfx_flashball1", [0.008, 0.008], [1., 1.], 0.12, false,
            [0.34, 0.42], [c[0], c[1], c[2], 130.], BACK, [24., 30.],
            json!([{"lifetime": 0.03, "scale": 1.3}, {"lifetime": 0.09, "scale": 0.3}]),
            json!([{"lifetime": 0.12, "reach": [dim[0], dim[1], dim[2], 0.0]}])),
        emitter("Halo", "particle", "additive", "com_sfx_flashball2", [0.02, 0.02], [1., 1.], 0.08, false,
            [1.0, 1.2], [c[0], c[1], c[2], 34.], STILL, [0., 0.],
            json!([{"lifetime": 0.08, "scale": 1.1}]),
            json!([{"lifetime": 0.08, "reach": [c[0], c[1], c[2], 0.0]}])),
    ])
}

/// Hot air a nozzle leaves behind: born at the nozzle and thrown back, it keeps
/// four fifths of the craft's velocity, so it trails further the faster the
/// craft flies, widening and fading as it goes.
fn trail(name: &str, every: f64, life: f64, strength: f64, speed: [f64; 2]) -> Value {
    let mut made = haze(name, every, life, true, [0.45, 0.6], strength, 0.05, BACK, speed,
        json!([{"lifetime": life, "scale": 3.2}]));
    made["spawner"]["inheritVelocity"] = json!([0.8, 0.8]);
    made
}

/// The wake of a burning engine.
fn wake(_: [f64; 3]) -> Value {
    json!([trail("Wake", 0.03, 0.6, 235., [5., 8.])])
}

fn boost(c: [f64; 3]) -> Value {
    let hot = mix(c, [255.; 3], 0.45);
    json!([
        emitter("Streak", "spark", "additive", "com_sfx_flashball1", [0.02, 0.02], [1., 1.], 0.08, false,
            [0.16, 0.2], [hot[0], hot[1], hot[2], 180.], BACK, [60., 66.],
            json!([{"lifetime": 0.08, "scale": 0.6}]),
            json!([{"lifetime": 0.08, "reach": [c[0], c[1], c[2], 0.0]}])),
        trail("Surge", 0.025, 0.8, 255., [9., 13.]),
    ])
}

/// The deck effect, upright on the surface under a nozzle: hot air blasted out
/// along the floor, slowed by the still air and then lifting off it, carried
/// a little by the craft's motion; and slower hot air rising from the floor
/// round the nozzle, so what stands behind the craft wavers too.
fn deck(_: [f64; 3]) -> Value {
    let mut wash = haze("Wash", 0.04, 1.7, true, [0.9, 1.3], 255., 0.1,
        [[-1.0, 1.0], [0.0, 0.1], [-1.0, 1.0]], [8., 13.],
        json!([{"lifetime": 0.5, "scale": 2.4}, {"lifetime": 1.2, "scale": 1.4}]));
    wash["transformer"]["position"] = json!([{"lifetime": 0.5, "scale": 0.2}, {"lifetime": 1.2, "accelerate": [0.0, 1.8, 0.0]}]);
    wash["spawner"]["inheritVelocity"] = json!([0.3, 0.5]);
    let mut rise = haze("Rise", 0.07, 2.2, true, [1.2, 1.8], 190., 0.35,
        [[-1.0, 1.0], [0.3, 1.0], [-1.0, 1.0]], [1.5, 3.2],
        json!([{"lifetime": 2.2, "scale": 2.0}]));
    rise["transformer"]["position"] = json!([{"lifetime": 2.2, "accelerate": [0.0, 2.0, 0.0]}]);
    rise["spawner"]["inheritVelocity"] = json!([0.2, 0.35]);
    json!([wash, rise])
}

/// The lift blast at a nozzle while the craft takes off or lands: hot air blown
/// straight down from it, riding with the craft, and hot air billowing out
/// behind the nozzle, which keeps most of the craft's own motion, so the
/// craft's tail stays wrapped in it as it climbs.
fn lift(_: [f64; 3]) -> Value {
    let down = [[0.0, 0.0], [-1.0, -1.0], [0.0, 0.0]];
    let mut billow = haze("Billow", 0.04, 1.6, true, [0.9, 1.3], 230., 0.15,
        [[-0.5, 0.5], [0.1, 0.5], [-1.0, -0.6]], [3.5, 6.5],
        json!([{"lifetime": 1.6, "scale": 2.6}]));
    billow["transformer"]["position"] = json!([{"lifetime": 0.6, "scale": 0.35}, {"lifetime": 1.0, "accelerate": [0.0, 1.0, 0.0]}]);
    billow["spawner"]["inheritVelocity"] = json!([0.85, 0.95]);
    json!([
        haze("Jet", 0.02, 0.24, false, [0.45, 0.6], 225., 0.03, down, [13., 17.],
            json!([{"lifetime": 0.24, "scale": 2.2}])),
        billow,
    ])
}

/// The idle shimmer at a nozzle while the craft rests on a deck with its pilot
/// aboard: hot air drifting back and down from the nozzle, slowing and pooling,
/// and a little heat rising off the engine.
fn idle(_: [f64; 3]) -> Value {
    let mut pool = haze("Pool", 0.1, 2.6, true, [0.8, 1.1], 110., 0.5,
        [[-0.7, 0.7], [-0.6, 0.0], [-1.0, -0.3]], [0.9, 1.7],
        json!([{"lifetime": 2.6, "scale": 2.2}]));
    pool["transformer"]["position"] = json!([{"lifetime": 1.2, "scale": 0.25}]);
    let mut heat = haze("Heat", 0.08, 2.6, true, [0.5, 0.8], 140., 0.6,
        [[-0.35, 0.35], [1.0, 1.0], [-0.4, 0.1]], [0.5, 1.0],
        json!([{"lifetime": 2.6, "scale": 2.4}]));
    heat["transformer"]["position"] = json!([{"lifetime": 2.6, "accelerate": [0.0, 0.5, 0.0]}]);
    json!([pool, heat])
}

/// The Enhanced exhaust a mission effect pack's craft get: the new effect
/// groups by name, and the mount records of every craft class with thrust
/// mounts, each with the generated mounts after its own.
#[derive(Default)]
pub struct Additions {
    pub effects: Vec<(String, Value)>,
    pub mounts: Vec<(String, Value)>,
}

pub fn additions(pack: &Value) -> Additions {
    let mut out = Additions::default();
    let Some(classes) = pack.get("mounts").and_then(Value::as_object) else { return out };
    for (class, record) in classes {
        let Some(list) = record.get("mounts").and_then(Value::as_array) else { continue };
        let mut extra = Vec::new();
        for mount in list.iter().filter(|m| m["kind"] == "thrust") {
            let Some(effect) = mount["effect"].as_str() else { continue };
            let Some(colour) = pack["effects"].get(effect).and_then(engine_colour) else { continue };
            for (prefix, make) in [(PLUME, plume as fn([f64; 3]) -> Value), (BOOST, boost), (DECK, deck), (LIFT, lift), (IDLE, idle), (WAKE, wake)] {
                let name = format!("{prefix}{effect}");
                if !out.effects.iter().any(|(n, _)| *n == name) && pack["effects"].get(&name).is_none() {
                    out.effects.push((name, make(colour)));
                }
            }
            let at = &mount["matrix"];
            let first = extra.len();
            let scale = |key: &str, default: f64| mount.get(key).and_then(Value::as_f64).unwrap_or(default);
            extra.push(json!({"kind": "plume", "effect": format!("{PLUME}{effect}"), "matrix": at,
                "EffectMinScale": scale("EffectMinScale", 0.), "EffectMaxScale": scale("EffectMaxScale", 1.),
                "EffectScaleStart": scale("EffectScaleStart", 0.), "InheritVelocity": -0.2}));
            extra.push(json!({"kind": "boost", "effect": format!("{BOOST}{effect}"), "matrix": at,
                "EffectMinScale": 0.7, "EffectMaxScale": 1.3}));
            extra.push(json!({"kind": "deck", "effect": format!("{DECK}{effect}"), "matrix": at}));
            extra.push(json!({"kind": "lift", "effect": format!("{LIFT}{effect}"), "matrix": at}));
            extra.push(json!({"kind": "idle", "effect": format!("{IDLE}{effect}"), "matrix": at}));
            extra.push(json!({"kind": "wake", "effect": format!("{WAKE}{effect}"), "matrix": at}));
            // A moving nozzle's matrix is local to its animated joint. Bare
            // matrices remain correct only for rigid, root-mounted engines.
            if let Some(joint) = mount.get("joint").and_then(Value::as_str) {
                for generated in &mut extra[first..] {
                    generated["joint"] = Value::String(joint.to_owned());
                }
            }
        }
        if !extra.is_empty() {
            let mut record = record.clone();
            if let Some(list) = record.get_mut("mounts").and_then(Value::as_array_mut) {
                list.extend(extra);
            }
            out.mounts.push((class.clone(), record));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // An invented craft with two nozzles on one thrust effect of a teal colour,
    // and a turret class with a damage mount only.
    #[test]
    fn every_thrust_nozzle_gets_its_enhanced_mounts_in_its_engines_colour() {
        let mut pack = json!({
            "effects": {"teal_jet": [{"name": "Jet", "geometry": {"type": "particle", "blend": "additive"},
                "spawner": {"color": {"channels": [[10, 30], [200, 200], [180, 190], [99, 99]]}}}]},
            "mounts": {
                "skiff": {"mounts": [
                    {"kind": "thrust", "effect": "teal_jet", "joint": "wing_l", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 2,0,-3,1], "EffectMaxScale": 1.8},
                    {"kind": "thrust", "effect": "teal_jet", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, -2,0,-3,1]},
                    {"kind": "contrail", "effect": "teal_jet", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]}]},
                "gun": {"mounts": [{"kind": "damage", "effect": "teal_jet", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]}]}
            }
        });
        let made = additions(&pack);
        assert_eq!(made.mounts.len(), 1);
        let (class, record) = &made.mounts[0];
        assert_eq!(class, "skiff");
        let skiff = record["mounts"].as_array().unwrap();
        assert_eq!(skiff.len(), 3 + 2 * 6);
        let kinds: Vec<_> = skiff.iter().skip(3).map(|m| m["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["plume", "boost", "deck", "lift", "idle", "wake", "plume", "boost", "deck", "lift", "idle", "wake"]);
        assert_eq!(skiff[3]["matrix"], skiff[0]["matrix"]);
        assert_eq!(skiff[9]["matrix"], skiff[1]["matrix"]);
        assert!(skiff[3..9].iter().all(|m| m["joint"] == "wing_l"));
        assert!(skiff[9..].iter().all(|m| m.get("joint").is_none()));
        assert_eq!(skiff[3]["EffectMaxScale"], 1.8);
        let group = |name: &str| made.effects.iter().find(|(n, _)| n == name).map(|(_, g)| g.clone()).unwrap_or_default();
        // The plume's colour is the engine's: (20, 200, 185) at its plume emitter.
        let plume = &group("enhanced_plume:teal_jet")[1];
        assert_eq!(plume["spawner"]["color"]["channels"][0], json!([20.0, 20.0]));
        assert_eq!(plume["spawner"]["color"]["channels"][2], json!([185.0, 185.0]));
        for name in ["enhanced_plume:teal_jet", "enhanced_boost:teal_jet", "enhanced_deck:teal_jet", "enhanced_lift:teal_jet", "enhanced_idle:teal_jet", "enhanced_wake:teal_jet"] {
            assert!(group(name).as_array().is_some_and(|g| !g.is_empty()), "{name}");
        }
        // Hot air is heat haze, never smoke: the deck, lift, idle and wake effects hold nothing
        // else, the plume none of it, and the boost ends in a wake of it. A haze particle is born
        // without strength.
        let is_haze = |e: &Value| e["geometry"]["blend"] == "blur" && e["geometry"]["haze"][0].as_f64().is_some_and(|bend| bend > 0.);
        for name in ["enhanced_deck:teal_jet", "enhanced_lift:teal_jet", "enhanced_idle:teal_jet", "enhanced_wake:teal_jet"] {
            assert!(group(name).as_array().unwrap().iter().all(is_haze), "{name}");
        }
        assert!(!group("enhanced_plume:teal_jet").as_array().unwrap().iter().any(is_haze));
        let boost = group("enhanced_boost:teal_jet");
        let boost = boost.as_array().unwrap();
        assert_eq!(boost.iter().filter(|e| is_haze(e)).count(), 1);
        assert!(is_haze(boost.last().unwrap()));
        let wash = &group("enhanced_deck:teal_jet")[0];
        assert_eq!(wash["spawner"]["color"]["channels"][3], json!([0.0, 0.0]));
        assert_eq!(wash["registerStep"], true);
    }
}
