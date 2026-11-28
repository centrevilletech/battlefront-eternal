//! The Enhanced engine exhaust of 2005 craft, made when a mission effect pack is
//! read, from each craft's own thrust mounts: the same nozzle points and the
//! colour of the craft's own exhaust. Nothing is listed by hand, so every craft
//! with a ThrustEffect gets it. Four mounts join each thrust mount:
//! - `plume`: a white-hot core, a plume in the engine's colour that grows with
//!   speed (its particles take a backward share of the craft's velocity) and a
//!   soft halo; it burns and scales as the thrust does;
//! - `boost`: rings and a hot streak thrown back, shown by the contrail rule
//!   (past MaxSpeed, so while boosting);
//! - `deck`: on the surface under the nozzle while the craft takes off, lands or
//!   hovers low (the client finds the surface and thins it with height): smoke
//!   blasted out along the floor, lit by the engine near it, a lingering roll,
//!   the engine's glow on the floor and grit;
//! - `lift`: at the nozzle while the craft takes off or lands, a short hot jet
//!   down and a flash as it lights.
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

fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// One emitter in the pack's own authored form.
#[allow(clippy::too_many_arguments)]
fn emitter(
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

fn boost(c: [f64; 3]) -> Value {
    let hot = mix(c, [255.; 3], 0.45);
    json!([
        emitter("Rings", "particle", "additive", "com_sfx_flashring2", [0.05, 0.05], [1., 1.], 0.22, false,
            [0.55, 0.65], [hot[0], hot[1], hot[2], 90.], BACK, [42., 46.],
            json!([{"lifetime": 0.22, "scale": 2.4}]),
            json!([{"lifetime": 0.22, "reach": [c[0], c[1], c[2], 0.0]}])),
        emitter("Streak", "spark", "additive", "com_sfx_flashball1", [0.02, 0.02], [1., 1.], 0.08, false,
            [0.16, 0.2], [hot[0], hot[1], hot[2], 180.], BACK, [60., 66.],
            json!([{"lifetime": 0.08, "scale": 0.6}]),
            json!([{"lifetime": 0.08, "reach": [c[0], c[1], c[2], 0.0]}])),
    ])
}

/// The deck effect, upright on the surface under a nozzle: smoke blasted out
/// along the floor, slowed by the air and curling up, rolling as it goes and
/// carried by the craft's motion, born lit by the engine and turning a neutral
/// grey-white as it travels away from it; a slower, larger roll that lingers;
/// the engine's glow on the floor; grit kicked up and falling back.
fn deck(c: [f64; 3]) -> Value {
    let neutral = [214., 214., 220.];
    let lit = mix(neutral, c, 0.7);
    let cool = [168., 168., 176.];
    let pool = mix(c, [255.; 3], 0.25);
    let grit = mix([255., 196., 132.], c, 0.25);
    let mut blast = emitter("Blast", "particle", "normal", "com_sfx_smoke1", [0.025, 0.025], [1., 1.], 2.1, true,
        [1.0, 1.6], [lit[0], lit[1], lit[2], 0.0], [[-1.0, 1.0], [0.0, 0.12], [-1.0, 1.0]], [9., 14.],
        json!([{"lifetime": 0.4, "scale": 2.2}, {"lifetime": 1.7, "scale": 2.0}]),
        json!([{"lifetime": 0.08, "reach": [lit[0], lit[1], lit[2], 175.0]},
               {"lifetime": 0.42, "reach": [neutral[0], neutral[1], neutral[2], 150.0]},
               {"lifetime": 1.6, "reach": [cool[0], cool[1], cool[2], 0.0]}]));
    blast["transformer"]["position"] = json!([{"lifetime": 0.5, "scale": 0.22}, {"lifetime": 1.6, "accelerate": [0.0, 1.8, 0.0]}]);
    blast["spawner"]["inheritVelocity"] = json!([0.3, 0.5]);
    blast["spawner"]["rotationVelocity"] = json!([-70.0, 70.0]);
    let mut roll = emitter("Roll", "particle", "normal", "com_sfx_smoke3", [0.05, 0.05], [1., 1.], 2.8, true,
        [2.0, 2.8], [neutral[0], neutral[1], neutral[2], 0.0], [[-1.0, 1.0], [0.05, 0.2], [-1.0, 1.0]], [4., 7.],
        json!([{"lifetime": 2.8, "scale": 2.3}]),
        json!([{"lifetime": 0.3, "reach": [neutral[0], neutral[1], neutral[2], 95.0]},
               {"lifetime": 2.5, "reach": [cool[0], cool[1], cool[2], 0.0]}]));
    roll["transformer"]["position"] = json!([{"lifetime": 0.8, "scale": 0.3}, {"lifetime": 2.0, "accelerate": [0.0, 1.2, 0.0]}]);
    roll["spawner"]["inheritVelocity"] = json!([0.2, 0.35]);
    roll["spawner"]["rotationVelocity"] = json!([-35.0, 35.0]);
    let pool = emitter("Pool", "particle", "additive", "com_sfx_flashball2", [0.03, 0.03], [1., 1.], 0.12, false,
        [3.0, 3.4], [pool[0], pool[1], pool[2], 62.], STILL, [0., 0.],
        json!([{"lifetime": 0.12, "scale": 1.15}]),
        json!([{"lifetime": 0.12, "reach": [c[0], c[1], c[2], 0.0]}]));
    let mut sparks = emitter("Grit", "spark", "additive", "com_sfx_flashball1", [0.03, 0.03], [1., 2.], 0.45, true,
        [0.06, 0.09], [grit[0], grit[1], grit[2], 230.], [[-1.0, 1.0], [0.3, 0.8], [-1.0, 1.0]], [8., 14.],
        json!([{"lifetime": 0.45, "scale": 0.7}]),
        json!([{"lifetime": 0.45, "reach": [grit[0], grit[1] * 0.6, grit[2] * 0.4, 0.0]}]));
    sparks["transformer"]["position"] = json!([{"lifetime": 0.45, "accelerate": [0.0, -4.4, 0.0]}]);
    sparks["geometry"]["sparkLength"] = json!(0.03);
    json!([blast, roll, pool, sparks])
}

/// The lift jets at a nozzle while the craft takes off or lands: a short hot jet
/// blasting down and, once as it lights, a bright flash.
fn lift(c: [f64; 3]) -> Value {
    let hot = mix(c, [255.; 3], 0.7);
    let down = [[0.0, 0.0], [-1.0, -1.0], [0.0, 0.0]];
    let mut jet = emitter("Jet", "spark", "additive", "com_sfx_flashball1", [0.008, 0.008], [1., 1.], 0.07, false,
        [0.28, 0.34], [hot[0], hot[1], hot[2], 255.], down, [16., 18.],
        json!([{"lifetime": 0.07, "scale": 0.6}]),
        json!([{"lifetime": 0.07, "reach": [c[0], c[1], c[2], 0.0]}]));
    jet["geometry"]["sparkLength"] = json!(0.06);
    let wash = emitter("Wash", "particle", "additive", "com_sfx_flashball1", [0.012, 0.012], [1., 1.], 0.1, false,
        [0.45, 0.55], [c[0], c[1], c[2], 150.], down, [9., 11.],
        json!([{"lifetime": 0.1, "scale": 1.6}]),
        json!([{"lifetime": 0.1, "reach": [c[0], c[1], c[2], 0.0]}]));
    let mut flash = emitter("Ignite", "particle", "additive", "com_sfx_flashball2", [1.0, 1.0], [1., 1.], 0.35, false,
        [4.0, 4.5], [hot[0], hot[1], hot[2], 220.], STILL, [0., 0.],
        json!([{"lifetime": 0.35, "scale": 1.6}]),
        json!([{"lifetime": 0.35, "reach": [c[0], c[1], c[2], 0.0]}]));
    flash["maxParticles"] = json!([1.0, 1.0]);
    json!([jet, wash, flash])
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
            for (prefix, make) in [(PLUME, plume as fn([f64; 3]) -> Value), (BOOST, boost), (DECK, deck), (LIFT, lift)] {
                let name = format!("{prefix}{effect}");
                if !out.effects.iter().any(|(n, _)| *n == name) && pack["effects"].get(&name).is_none() {
                    out.effects.push((name, make(colour)));
                }
            }
            let at = &mount["matrix"];
            let scale = |key: &str, default: f64| mount.get(key).and_then(Value::as_f64).unwrap_or(default);
            extra.push(json!({"kind": "plume", "effect": format!("{PLUME}{effect}"), "matrix": at,
                "EffectMinScale": scale("EffectMinScale", 0.), "EffectMaxScale": scale("EffectMaxScale", 1.),
                "EffectScaleStart": scale("EffectScaleStart", 0.), "InheritVelocity": -0.2}));
            extra.push(json!({"kind": "boost", "effect": format!("{BOOST}{effect}"), "matrix": at,
                "EffectMinScale": 0.7, "EffectMaxScale": 1.3}));
            extra.push(json!({"kind": "deck", "effect": format!("{DECK}{effect}"), "matrix": at}));
            extra.push(json!({"kind": "lift", "effect": format!("{LIFT}{effect}"), "matrix": at}));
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
    fn every_thrust_nozzle_gets_plume_boost_deck_and_lift_mounts_in_its_engines_colour() {
        let mut pack = json!({
            "effects": {"teal_jet": [{"name": "Jet", "geometry": {"type": "particle", "blend": "additive"},
                "spawner": {"color": {"channels": [[10, 30], [200, 200], [180, 190], [99, 99]]}}}]},
            "mounts": {
                "skiff": {"mounts": [
                    {"kind": "thrust", "effect": "teal_jet", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 2,0,-3,1], "EffectMaxScale": 1.8},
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
        assert_eq!(skiff.len(), 3 + 2 * 4);
        let kinds: Vec<_> = skiff.iter().skip(3).map(|m| m["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["plume", "boost", "deck", "lift", "plume", "boost", "deck", "lift"]);
        assert_eq!(skiff[3]["matrix"], skiff[0]["matrix"]);
        assert_eq!(skiff[7]["matrix"], skiff[1]["matrix"]);
        assert_eq!(skiff[3]["EffectMaxScale"], 1.8);
        let group = |name: &str| made.effects.iter().find(|(n, _)| n == name).map(|(_, g)| g.clone()).unwrap_or_default();
        // The plume's colour is the engine's: (20, 200, 185) at its plume emitter.
        let plume = &group("enhanced_plume:teal_jet")[1];
        assert_eq!(plume["spawner"]["color"]["channels"][0], json!([20.0, 20.0]));
        assert_eq!(plume["spawner"]["color"]["channels"][2], json!([185.0, 185.0]));
        for name in ["enhanced_plume:teal_jet", "enhanced_boost:teal_jet", "enhanced_deck:teal_jet", "enhanced_lift:teal_jet"] {
            assert!(group(name).as_array().is_some_and(|g| !g.is_empty()), "{name}");
        }
    }
}
