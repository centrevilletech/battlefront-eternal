//! The Enhanced look of 2005 rockets, missiles, torpedoes and bombs in flight and of
//! their explosions, made when a mission effect pack is read, from each round's own
//! trail and explosion effects: their colours and their textures. Nothing is listed
//! by hand, so every round trail with a coloured glow gets one.
//!
//! - `trail`, for a round whose trail leaves smoke (the infantry and vehicle rockets):
//!   a small hot bright core and a tight glow in the trail's own colour riding the
//!   round in place of the game's soft flare, a short exhaust flame left behind it,
//!   and a smoke trail that lingers, grows and thins, warm where the flame lights it;
//! - `trail`, for a round whose trail is light only (the Space torpedoes and bombs):
//!   a glowing orb (core, orb and halo riding the round) with a fading trail of glow;
//! - `blast`, for the explosions of those rounds, played over the game's own: a
//!   flash, sparks thrown out and falling, and smoke that lingers after the fireball.
//!
//! The client plays an Enhanced trail instead of the round's own and an Enhanced
//! blast with its own, only with Enhanced rockets; Classic is the game's look.
use super::enhanced_exhaust::{emitter, mix};
use serde_json::{json, Value};

/// Effect group names the generated looks play (prefix, then the round's own
/// trail or explosion effect name).
pub const TRAIL: &str = "enhanced_trail:";
pub const BLAST: &str = "enhanced_blast:";

const STILL: [[f64; 2]; 3] = [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]];
const AROUND: [[f64; 2]; 3] = [[-1.0, 1.0], [-1.0, 1.0], [-1.0, 1.0]];
const UP: [[f64; 2]; 3] = [[-1.0, 1.0], [-0.2, 1.0], [-1.0, 1.0]];
const WHITE: [f64; 3] = [255.0; 3];

/// Every emitter of an effect group, nested ones after their parent.
fn emitters(group: &Value) -> Vec<&Value> {
    fn walk<'a>(list: &'a Value, out: &mut Vec<&'a Value>) {
        for emitter in list.as_array().into_iter().flatten() {
            out.push(emitter);
            walk(&emitter["geometry"]["emitters"], out);
        }
    }
    let mut out = Vec::new();
    walk(group, &mut out);
    out
}

fn is_particle(e: &Value, blend: &str) -> bool {
    e["geometry"]["type"] == "particle" && e["geometry"]["blend"] == blend && e["geometry"]["texture"].as_str().is_some_and(|t| !t.is_empty())
}

fn rides(e: &Value) -> bool {
    e["registerStep"] == false
}

/// A trail's smoke: drawn over the scene, or drawn additive but dark grey, left
/// behind and lingering (the wrist rockets' `BlackSmoke`: 64, 64, 64 for a second).
/// A trail with smoke is a rocket's, whatever blend its smoke uses.
fn is_smoke(e: &Value) -> bool {
    if is_particle(e, "normal") {
        return true;
    }
    let lingers = e["transformer"]["lifetime"].as_f64().is_some_and(|t| t >= 0.5);
    // Dark grey: no channel above 128 and no two channels more than 16 apart.
    let grey = colour(e).is_some_and(|c| c.iter().all(|a| *a <= 128.0 && c.iter().all(|b| a - b <= 16.0)));
    is_particle(e, "additive") && !rides(e) && lingers && grey
}

fn texture(e: &Value) -> &str {
    e["geometry"]["texture"].as_str().unwrap_or("")
}

/// An emitter's spawn colour, the middle of each range, as red, green and blue
/// (0 to 255 a channel; one authored in hue, saturation and value is turned).
fn colour(e: &Value) -> Option<[f64; 3]> {
    let channels = e["spawner"]["color"]["channels"].as_array()?;
    let mid = |i: usize| -> Option<f64> {
        let pair = channels.get(i)?.as_array()?;
        Some((pair.first()?.as_f64()? + pair.get(1)?.as_f64()?) * 0.5)
    };
    let c = [mid(0)?, mid(1)?, mid(2)?];
    if e["spawner"]["color"]["hsv"] != true {
        return Some(c);
    }
    let (h, s, v) = (c[0] / 255.0 * 6.0, c[1] / 255.0, c[2]);
    let f = h - h.floor();
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    Some(match h.floor() as i32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    })
}

fn rgba(c: [f64; 3], a: f64) -> [f64; 4] {
    [c[0], c[1], c[2], a]
}

fn reach(c: [f64; 3], a: f64, lifetime: f64) -> Value {
    json!({"lifetime": lifetime, "reach": [c[0], c[1], c[2], a]})
}

/// A rocket in flight: a hot bright core and a tight glow riding it, an exhaust
/// flame left behind it (as long as the rocket flies in a tenth of a second) and a
/// smoke trail, warm where the flame lights it, that grows and thins over 2.6 s.
fn rocket(c: [f64; 3], glow: &str, flame: &str, smoke: &str) -> Value {
    let hot = mix(c, WHITE, 0.55);
    let warm = mix(c, WHITE, 0.35);
    let dim = mix(c, [0.0; 3], 0.4);
    let lit = mix(c, [190.0; 3], 0.55);
    let mut fumes = emitter("Smoke", "particle", "normal", smoke, [0.015, 0.015], [1.0, 1.0], 2.6, true,
        [0.5, 0.7], rgba(lit, 0.0), AROUND, [0.3, 0.7],
        json!([{"lifetime": 2.6, "scale": 4.5}]),
        json!([reach([196.0; 3], 110.0, 0.15), reach([180.0; 3], 0.0, 2.45)]));
    fumes["transformer"]["position"] = json!([{"lifetime": 0.6, "scale": 0.3}, {"lifetime": 2.0, "accelerate": [0.0, 0.6, 0.0]}]);
    fumes["spawner"]["rotationVelocity"] = json!([-20.0, 20.0]);
    json!([
        fumes,
        emitter("Flame", "particle", "additive", flame, [0.005, 0.005], [1.0, 1.0], 0.1, true,
            [0.45, 0.55], rgba(warm, 220.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.1, "scale": 0.25}]),
            json!([reach(c, 200.0, 0.03), reach(dim, 0.0, 0.07)])),
        emitter("Glow", "particle", "additive", glow, [0.03, 0.03], [1.0, 1.0], 0.09, false,
            [1.8, 2.2], rgba(c, 110.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.09, "scale": 1.05}]),
            json!([reach(c, 0.0, 0.09)])),
        emitter("Core", "particle", "additive", glow, [0.02, 0.02], [1.0, 1.0], 0.06, false,
            [0.45, 0.55], rgba(hot, 255.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.06, "scale": 0.8}]),
            json!([reach(hot, 160.0, 0.06)])),
    ])
}

/// A torpedo or bomb in flight, light only: a white-hot core, an orb and a halo in
/// its colour riding it, and a trail of glow left behind it that shrinks and fades.
fn orb(c: [f64; 3], glow: &str, trail: &str) -> Value {
    let hot = mix(c, WHITE, 0.75);
    let warm = mix(c, WHITE, 0.35);
    json!([
        emitter("Trail", "particle", "additive", trail, [0.006, 0.006], [1.0, 1.0], 0.2, true,
            [1.4, 1.6], rgba(warm, 170.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.2, "scale": 0.1}]),
            json!([reach(c, 0.0, 0.2)])),
        emitter("Halo", "particle", "additive", glow, [0.05, 0.05], [1.0, 1.0], 0.1, false,
            [9.0, 10.0], rgba(c, 24.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.1, "scale": 1.0}]),
            json!([reach(c, 0.0, 0.1)])),
        emitter("Orb", "particle", "additive", glow, [0.03, 0.03], [1.0, 1.0], 0.09, false,
            [3.6, 4.0], rgba(c, 120.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.09, "scale": 1.05}]),
            json!([reach(c, 0.0, 0.09)])),
        emitter("Core", "particle", "additive", glow, [0.02, 0.02], [1.0, 1.0], 0.06, false,
            [1.0, 1.2], rgba(hot, 255.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.06, "scale": 0.8}]),
            json!([reach(hot, 160.0, 0.06)])),
    ])
}

/// Emitted once: `count` particles at the start and no more.
fn once(mut made: Value, count: f64) -> Value {
    made["burstDelay"] = json!([60.0, 60.0]);
    made["burstCount"] = json!([count, count]);
    made["maxParticles"] = json!([count, count]);
    made
}

/// Over an explosion's own effect: a flash, sparks thrown out and falling, and
/// (when the explosion has smoke of its own to take the texture from) smoke that
/// lingers for six seconds after the fireball, rising slowly.
fn blast(c: [f64; 3], flash: &str, spark: &str, smoke: Option<&str>) -> Value {
    let hot = mix(c, WHITE, 0.7);
    let ember = mix(c, [0.0; 3], 0.5);
    let mut out = vec![
        once(emitter("Flash", "particle", "additive", flash, [60.0, 60.0], [1.0, 1.0], 0.12, true,
            [4.5, 5.0], rgba(hot, 200.0), STILL, [0.0, 0.0],
            json!([{"lifetime": 0.12, "scale": 1.4}]),
            json!([reach(hot, 0.0, 0.12)])), 1.0),
    ];
    let mut sparks = once(emitter("Sparks", "spark", "additive", spark, [60.0, 60.0], [1.0, 1.0], 0.9, true,
        [0.06, 0.09], rgba(hot, 255.0), UP, [9.0, 20.0],
        json!([{"lifetime": 0.9, "scale": 0.6}]),
        json!([reach(c, 230.0, 0.25), reach(ember, 0.0, 0.65)])), 16.0);
    sparks["spawner"]["shape"] = json!("circle");
    sparks["geometry"]["sparkLength"] = json!(0.05);
    sparks["transformer"]["position"] = json!([{"lifetime": 0.9, "accelerate": [0.0, -9.0, 0.0]}]);
    out.push(sparks);
    if let Some(smoke) = smoke {
        // Clear while the explosion's own fireball burns, then grey smoke that thickens and
        // thins away.
        const SOOT: [f64; 3] = [96.0, 91.0, 86.0];
        let mut linger = once(emitter("Linger", "particle", "normal", smoke, [60.0, 60.0], [1.0, 1.0], 6.0, true,
            [1.6, 2.0], rgba(SOOT, 0.0), UP, [0.8, 1.8],
            json!([{"lifetime": 6.0, "scale": 3.0}]),
            json!([reach(SOOT, 0.0, 0.6), reach(SOOT, 85.0, 1.0), reach([112.0, 110.0, 106.0], 0.0, 4.4)])), 6.0);
        linger["transformer"]["position"] = json!([{"lifetime": 0.8, "scale": 0.25}, {"lifetime": 5.2, "accelerate": [0.0, 0.9, 0.0]}]);
        linger["spawner"]["rotationVelocity"] = json!([-12.0, 12.0]);
        out.insert(0, linger);
    }
    Value::Array(out)
}

/// The textures a round's trail draws with: its glow riding the round, its glow left
/// behind and its smoke.
struct Textures<'a> {
    glow: &'a str,
    spark: &'a str,
    smoke: Option<&'a str>,
}

/// The Enhanced look of a round's trail: a rocket's when the trail has smoke of its
/// own, an orb's when it is light only; none for a trail with no coloured glow.
fn trail(group: &Value) -> Option<(Value, Textures<'_>)> {
    let all = emitters(group);
    let glows: Vec<&Value> = all.iter().copied().filter(|e| is_particle(e, "additive")).collect();
    let head = glows.iter().copied().find(|e| rides(e)).or_else(|| glows.first().copied())?;
    let c = colour(head).filter(|c| c.iter().any(|v| *v >= 1.0))?;
    let left = glows.iter().copied().find(|e| !rides(e));
    let smoke = all.iter().copied().find(|e| is_smoke(e));
    let textures = Textures { glow: texture(head), spark: texture(left.unwrap_or(head)), smoke: smoke.map(texture) };
    let made = match (textures.smoke, left) {
        (Some(smoke), _) => rocket(c, textures.glow, textures.spark, smoke),
        (None, Some(_)) => orb(c, textures.glow, textures.spark),
        // A glow that only rides its round (a thrown grenade's) is no trail.
        (None, None) => return None,
    };
    Some((made, textures))
}

/// The Enhanced extras of an explosion, in the colour of its first glow. They draw with
/// the round trail's textures, none of the explosion's own: an extra particle that shared
/// the explosion's own flame texture took the game's flames out of the drawing.
fn explosion(group: &Value, textures: &Textures) -> Option<Value> {
    let all = emitters(group);
    let glow = all.iter().copied().find(|e| is_particle(e, "additive"))?;
    let c = colour(glow).filter(|c| c.iter().any(|v| *v >= 1.0))?;
    let own: Vec<&str> = all.iter().map(|e| texture(e)).collect();
    let fresh = |t: &str| !own.contains(&t);
    Some(blast(c, textures.glow, textures.spark, textures.smoke.filter(|t| fresh(t))))
        .filter(|_| fresh(textures.glow) && fresh(textures.spark))
}

fn names<'a>(table: &'a Value, owner: &str, property: &str) -> impl Iterator<Item = &'a str> {
    table[owner][property].as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// The Enhanced trails and blasts a mission effect pack's rounds get, by group
/// name: a trail for every round trail with a coloured glow, and a blast for each
/// explosion of a round that has one.
pub fn additions(pack: &Value) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut add = |name: String, made: Option<Value>| {
        if let Some(made) = made {
            if !out.iter().any(|(n, _)| *n == name) && pack["effects"].get(&name).is_none() {
                out.push((name, made));
            }
        }
    };
    let Some(bindings) = pack["bindings"].as_object() else { return out };
    for (owner, _) in bindings.iter().filter(|(owner, _)| owner.starts_with("ordc/")) {
        let mut looks = None;
        for property in ["TrailEffect", "OrdnanceEffect"] {
            for name in names(&pack["bindings"], owner, property) {
                let Some((made, textures)) = pack["effects"].get(name).and_then(trail) else { continue };
                looks.get_or_insert(textures);
                add(format!("{TRAIL}{name}"), Some(made));
            }
        }
        let Some(textures) = looks else { continue };
        for key in ["ExplosionName", "ExplosionImpact", "ExplosionDestruct", "ExplosionExpire"] {
            for class in names(&pack["links"], owner, key) {
                for name in names(&pack["bindings"], class, "Effect") {
                    add(format!("{BLAST}{name}"), pack["effects"].get(name).and_then(|group| explosion(group, &textures)));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn em(name: &str, blend: &str, world: bool, texture: &str, rgb: [f64; 3]) -> Value {
        json!({"name": name, "registerStep": world,
            "geometry": {"type": "particle", "blend": blend, "texture": texture},
            "spawner": {"color": {"channels": [[rgb[0], rgb[0]], [rgb[1], rgb[1]], [rgb[2], rgb[2]], [80, 80]], "hsv": false}}})
    }

    // An invented pack: a violet rocket (smoke, sparks left behind, a flare riding it)
    // whose explosion has a fireball and soot, a cyan torpedo (light only, all left
    // behind), a grenade whose trail is a white glow riding it, and a round with a
    // trail of smoke only that shares the rocket's explosion.
    fn pack() -> Value {
        json!({
            "effects": {
                "violet_trail": [em("Smoke", "normal", true, "smoke_tex", [255., 255., 255.]),
                                 em("Sparks", "additive", true, "spark_tex", [255., 200., 100.]),
                                 em("Flare", "additive", false, "flare_tex", [100., 50., 200.])],
                "cyan_trail": [em("Flare", "additive", true, "ball_tex", [128., 255., 255.]),
                               em("Halo", "additive", true, "ring_tex", [128., 255., 255.])],
                "white_glow": [em("Glow", "additive", false, "glow_tex", [255., 255., 255.])],
                "dark_trail": [em("Smoke", "normal", true, "smoke_tex", [90., 90., 90.])],
                "boom": [em("Soot", "normal", true, "soot_tex", [40., 40., 40.]),
                         em("Fire", "additive", true, "fire_tex", [255., 140., 60.])]
            },
            "bindings": {
                "ordc/violet_rocket": {"TrailEffect": ["violet_trail"]},
                "ordc/cyan_torpedo": {"OrdnanceEffect": ["cyan_trail"]},
                "ordc/grenade": {"TrailEffect": ["white_glow"]},
                "ordc/smoke_bolt": {"TrailEffect": ["dark_trail"]},
                "ordc/smoke_bolt_link": {},
                "expc/violet_rocket_exp": {"Effect": ["boom"]}
            },
            "links": {"ordc/violet_rocket": {"ExplosionName": ["expc/violet_rocket_exp"]},
                      "ordc/smoke_bolt": {"ExplosionName": ["expc/violet_rocket_exp"]}}
        })
    }

    fn group<'a>(made: &'a [(String, Value)], name: &str) -> Option<&'a Vec<Value>> {
        made.iter().find(|(n, _)| n == name).and_then(|(_, g)| g.as_array())
    }

    #[test]
    fn a_rocket_trail_gets_a_core_glow_flame_and_lingering_smoke_in_its_own_colour_and_textures() {
        let made = additions(&pack());
        let rocket = group(&made, "enhanced_trail:violet_trail").expect("the rocket's trail");
        let by = |name: &str| rocket.iter().find(|e| e["name"] == name).unwrap_or_else(|| panic!("{name}"));
        // The core and the glow ride the rocket, with the riding flare's texture; the glow in its
        // colour and tight (a few metres, not the game's ten), the core hotter than it.
        for name in ["Core", "Glow"] {
            assert_eq!(by(name)["registerStep"], false, "{name}");
            assert_eq!(by(name)["geometry"]["texture"], "flare_tex", "{name}");
        }
        assert_eq!(by("Glow")["spawner"]["color"]["channels"][2], json!([200.0, 200.0]));
        assert!(by("Glow")["spawner"]["size"][1].as_f64().unwrap() <= 3.0);
        let core = &by("Core")["spawner"]["color"]["channels"];
        let (red, blue) = (core[0][0].as_f64().unwrap(), core[2][0].as_f64().unwrap());
        assert!(red > 150.0 && blue > red, "hotter than the trail's violet and still violet: {red} {blue}");
        // The flame and the smoke are left behind, with the sparks' and the smoke's textures; the
        // smoke lingers seconds, grows and is gone at its end.
        for (name, texture) in [("Flame", "spark_tex"), ("Smoke", "smoke_tex")] {
            assert_eq!(by(name)["registerStep"], true, "{name}");
            assert_eq!(by(name)["geometry"]["texture"], texture, "{name}");
        }
        let smoke = by("Smoke");
        assert_eq!(smoke["geometry"]["blend"], "normal");
        assert!(smoke["transformer"]["lifetime"].as_f64().unwrap() >= 2.0);
        assert!(smoke["transformer"]["size"][0]["scale"].as_f64().unwrap() > 2.0);
        assert_eq!(smoke["transformer"]["color"].as_array().unwrap().last().unwrap()["reach"][3], 0.0);
        // Its explosion gets a flash, sparks and lingering smoke, each emitted once, in the
        // explosion's fire colour, drawn with the rocket trail's textures and none of the
        // explosion's own.
        let blast = group(&made, "enhanced_blast:boom").expect("the rocket's blast");
        let names: Vec<_> = blast.iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Linger", "Flash", "Sparks"]);
        for e in blast {
            assert_eq!(e["burstCount"], e["maxParticles"], "{}", e["name"]);
            assert!(!matches!(e["geometry"]["texture"].as_str(), Some("soot_tex" | "fire_tex")), "{}", e["name"]);
        }
        assert_eq!(blast[0]["geometry"]["texture"], "smoke_tex");
        assert_eq!(blast[1]["geometry"]["texture"], "flare_tex");
        assert_eq!(blast[2]["geometry"]["texture"], "spark_tex");
        assert_eq!(blast[2]["geometry"]["type"], "spark");
        let green = blast[2]["spawner"]["color"]["channels"][1][0].as_f64().unwrap();
        assert!((green - 220.5).abs() < 1e-6, "the fire's orange made hotter: {green}");
    }

    #[test]
    fn a_light_only_trail_becomes_an_orb_and_trails_without_glow_get_nothing() {
        let made = additions(&pack());
        let orb = group(&made, "enhanced_trail:cyan_trail").expect("the torpedo's orb");
        let riding: Vec<_> = orb.iter().filter(|e| e["registerStep"] == false).map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(riding, ["Halo", "Orb", "Core"]);
        assert!(orb.iter().all(|e| e["geometry"]["blend"] == "additive"), "light only, no smoke");
        assert_eq!(orb[0]["name"], "Trail");
        assert_eq!(orb[0]["registerStep"], true);
        assert_eq!(orb[1]["spawner"]["color"]["channels"][1], json!([255.0, 255.0]));
        // A glow that only rides its round (the grenade's) is no trail, nor is a trail of smoke
        // only, and their rounds' explosions get nothing through them.
        assert!(group(&made, "enhanced_trail:white_glow").is_none());
        assert!(group(&made, "enhanced_trail:dark_trail").is_none());
        assert_eq!(made.iter().filter(|(n, _)| n.starts_with(BLAST)).count(), 1);
    }

    #[test]
    fn a_trail_whose_smoke_is_drawn_additive_and_dark_is_still_a_rocket() {
        // A wrist rocket: sparks left behind, two flares riding it, and its smoke dark grey,
        // drawn additive, left behind for a second. It is a rocket, not a light-only orb.
        let mut smoke = em("BlackSmoke", "additive", true, "smoke_tex", [64., 64., 64.]);
        smoke["transformer"] = json!({"lifetime": 1.0});
        let mut glow = em("Halo", "additive", true, "ring_tex", [255., 89., 89.]);
        glow["transformer"] = json!({"lifetime": 1.0});
        let pack = json!({
            "effects": {
                "wrist_trail": [em("Spark", "additive", true, "spark_tex", [255., 89., 89.]),
                                em("Flare", "additive", false, "flare_tex", [255., 127., 128.]), smoke],
                "bright_trail": [em("Spark", "additive", true, "spark_tex", [255., 89., 89.]), glow]
            },
            "bindings": {"ordc/wrist": {"TrailEffect": ["wrist_trail"]}, "ordc/bright": {"TrailEffect": ["bright_trail"]}}
        });
        let made = additions(&pack);
        let wrist = group(&made, "enhanced_trail:wrist_trail").expect("the wrist rocket's trail");
        let names: Vec<_> = wrist.iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"Smoke") && !names.contains(&"Orb") && !names.contains(&"Halo"), "{names:?}");
        let smoke = wrist.iter().find(|e| e["name"] == "Smoke").unwrap();
        assert_eq!(smoke["geometry"]["texture"], "smoke_tex");
        // A lingering coloured glow is light, not smoke: that trail stays an orb.
        let bright = group(&made, "enhanced_trail:bright_trail").expect("the bright trail");
        assert!(bright.iter().any(|e| e["name"] == "Orb"));
    }

    #[test]
    fn a_hue_authored_glow_is_turned_to_red_green_and_blue() {
        let mut e = em("Glow", "additive", false, "t", [170., 255., 255.]);
        e["spawner"]["color"]["hsv"] = json!(true);
        let [r, g, b] = colour(&e).unwrap();
        assert!(b > 250.0 && r < 5.0 && g < 5.0, "hue 240 degrees is blue: {r} {g} {b}");
    }
}
