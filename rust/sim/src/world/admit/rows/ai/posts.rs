//! postAI/attachPostAI. Joining by authored world name
//! matters for unnamed posts whose runtime registry name is synthesized.
use super::{error, present, string};
use crate::world::admit::AdmitError;
use bfe_content::js::{js_atan2, js_hypot, to_number};
use bfe_content::regions::build_region;
use bfe_content::value::{Object, Value};
use std::rc::Rc;

fn object(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(Rc::new(Object::from_written(
        entries.into_iter().map(|(k, v)| (Rc::from(k), v)).collect(),
    )))
}

fn array(values: impl IntoIterator<Item = f64>) -> Value {
    Value::Array(Rc::new(values.into_iter().map(Value::Number).collect()))
}

fn capture(region: &Value) -> Result<Value, AdmitError> {
    let built = build_region(region);
    // captureOf uses the authored center before the matrix translation.
    // buildRegion's half includes the scale of that same matrix.
    let center = if let Some(center) = region.get("center").filter(|v| v.truthy()) {
        center.clone()
    } else {
        let matrix = region
            .get("matrix")
            .and_then(Value::as_array)
            .ok_or_else(|| error("AI capture has no center or matrix"))?;
        array((12..15).map(|i| to_number(matrix.get(i))))
    };
    Ok(object(vec![
        ("center", center),
        ("half", array(built.half)),
    ]))
}

/// The attached record is a value, so the exact same postFacts builder
/// handles fallback map metadata and authored AI mission records.
pub fn attach_post_ai(
    desc: &Value,
    runtime_name: Option<&Value>,
    position: [f64; 3],
    index: usize,
    mission: Option<&Value>,
    spawns: Option<&Value>,
) -> Result<Value, AdmitError> {
    let records = mission
        .and_then(|m| m.get("posts"))
        .and_then(Value::as_array)
        .unwrap_or(&[]);
    let world_name = match desc.get("name") {
        Some(v @ Value::String(_)) => Some(v),
        _ => runtime_name,
    };
    let record = if let Some(name) = world_name.filter(|v| v.truthy()) {
        let name = string(Some(name)).to_lowercase();
        // Map's repeated names keep the last authored record.
        records.iter().rev().find(|r| {
            r.get("name")
                .filter(|v| v.truthy())
                .is_some_and(|v| string(Some(v)).to_lowercase() == name)
        })
    } else {
        records.iter().find(|r| {
            !r.get("name").is_some_and(Value::truthy)
                && r.get("position").filter(|p| p.truthy()).is_some_and(|p| {
                    js_hypot(&std::array::from_fn::<_, 3, _>(|i| {
                        to_number(p.at(i)) - position[i]
                    })) < 0.01
                })
        })
    };
    if let Some(record) = record {
        let path = |key| {
            record
                .get(key)
                .filter(|v| v.truthy())
                .map(|p| {
                    object(vec![
                        ("name", p.get("name").cloned().unwrap_or(Value::Null)),
                        (
                            "present",
                            Value::Bool(p.get("present").is_some_and(Value::truthy)),
                        ),
                    ])
                })
                .unwrap_or(Value::Null)
        };
        let integer = |key| Value::Number(jsrt::to_int32(to_number(record.get(key))) as f64);
        let mut ai = Object::new();
        let mut put = |key: &str, v| ai.set(Rc::from(key), v);
        // Missing numeric metadata must stay missing, to encode NaN rather
        // than null's numeric zero in postFacts.
        for key in ["order", "valueBleed"] {
            if let Some(v) = record.get(key) {
                put(key, v.clone());
            }
        }
        for (field, key) in [("atk", "atk"), ("def", "def")] {
            let v = record
                .get("values")
                .and_then(|v| v.get(key))
                .ok_or_else(|| error("AI post has no class weights"))?;
            put(field, v.clone());
        }
        put("bans", integer("bans"));
        put("allyCount", integer("allyCount"));
        put("classSpawnPoints", integer("classSpawnPoints"));
        put("spawnPath", path("spawnPath"));
        put("allyPath", path("allyPath"));
        put(
            "radius",
            record
                .get("radius")
                .filter(|v| v.truthy())
                .cloned()
                .unwrap_or(Value::Number(0.0)),
        );
        put(
            "yaw",
            present(record.get("yaw"))
                .cloned()
                .unwrap_or(Value::Number(0.0)),
        );
        let region = record
            .get("captureRegion")
            .filter(|r| r.get("present").is_some_and(Value::truthy));
        put(
            "capture",
            region.map(capture).transpose()?.unwrap_or(Value::Null),
        );
        return Ok(Value::Object(Rc::new(ai)));
    }
    let spawn = desc
        .get("spawnPath")
        .filter(|v| v.truthy())
        .map(|name| {
            let mut points = desc
                .get("spawnPoints")
                .and_then(Value::as_array)
                .unwrap_or(&[]);
            if points.is_empty() {
                let key = string(Some(name)).to_lowercase();
                // Object.fromEntries also keeps the last spelling if case
                // folding maps more than one authored key to the same name.
                points = spawns
                    .and_then(Value::as_object)
                    .and_then(|o| o.entries().filter(|(k, _)| k.to_lowercase() == key).last())
                    .and_then(|(_, p)| p.as_array())
                    .unwrap_or(&[]);
            }
            object(vec![
                ("name", name.clone()),
                ("present", Value::Bool(!points.is_empty())),
            ])
        })
        .unwrap_or(Value::Null);
    let yaw = desc
        .get("matrix")
        .filter(|v| v.truthy())
        .map(|m| js_atan2(to_number(m.at(8)), to_number(m.at(10))))
        .unwrap_or(0.0);
    Ok(object(vec![
        ("order", Value::Number(index as f64)),
        ("atk", array([100.0; 6])),
        ("def", array([100.0; 6])),
        ("bans", Value::Number(0.0)),
        (
            "valueBleed",
            present(desc.get("valueBleed"))
                .cloned()
                .unwrap_or(Value::Number(100.0)),
        ),
        ("spawnPath", spawn),
        ("allyPath", Value::Null),
        ("allyCount", Value::Number(0.0)),
        ("classSpawnPoints", Value::Number(0.0)),
        (
            "capture",
            desc.get("capture")
                .filter(|v| v.truthy())
                .map(capture)
                .transpose()?
                .unwrap_or(Value::Null),
        ),
        ("radius", Value::Number(0.0)),
        ("yaw", Value::Number(yaw)),
    ]))
}

/// The placed properties of a 2005 post that steer the bots' Conquest choice: `Value_ATK_<Side>` and
/// `Value_DEF_<Side>` by faction (alliance 1, empire 2, republic 3, cis 4, locals 5) and the vehicle size bans. The
/// preparation keeps a name it does not know as its property hash, so each is matched by name or by hash.
const SWBF2_ATTACK: [(&str, &str, usize); 5] = [("value_atk_alliance", "a340d6b5", 1), ("value_atk_empire", "4db44670", 2),
    ("value_atk_republic", "9e78b410", 3), ("value_atk_cis", "00e73245", 4), ("value_atk_locals", "573c98a4", 5)];
const SWBF2_DEFEND: [(&str, &str, usize); 5] = [("value_def_alliance", "44a2c4a6", 1), ("value_def_empire", "a8679457", 2),
    ("value_def_republic", "8f5540cb", 3), ("value_def_cis", "5bf85ae8", 4), ("value_def_locals", "e689ef93", 5)];
const SWBF2_BANS: [(&str, &str, i32); 6] = [("soldierban", "3994a056", 1), ("hoverban", "58fc17ee", 2), ("smallban", "6d1ca06d", 4),
    ("mediumban", "c8f3c76b", 8), ("hugeban", "b08090e7", 16), ("flyerban", "1cd984f6", 32)];

/// C `atoi`: leading space, an optional sign, then digits; 0 when there are none.
fn atoi(text: &str) -> i32 {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    let mut value: i32 = 0;
    for b in digits.bytes().take_while(u8::is_ascii_digit) {
        value = value.saturating_mul(10).saturating_add(i32::from(b - b'0'));
    }
    sign * value
}

/// A 2005 post's AI record with the ally path and ally count the map gives the post (a friend's locals spawn on
/// that path), when the record has none of its own.
pub fn swbf2_post_allies(desc: &Value, ai: Value, spawns: Option<&Value>) -> Value {
    let Some(name) = desc.get("allyPath").filter(|v| v.truthy()) else { return ai };
    let Some(record) = ai.as_object() else { return ai };
    if record.get("allyPath").is_some_and(Value::truthy) {
        return ai;
    }
    let key = string(Some(name)).to_lowercase();
    let present = spawns
        .and_then(Value::as_object)
        .and_then(|o| o.entries().find(|(k, _)| k.to_lowercase() == key))
        .and_then(|(_, p)| p.as_array())
        .is_some_and(|p| !p.is_empty());
    let mut record = record.clone();
    record.set(Rc::from("allyPath"), object(vec![("name", name.clone()), ("present", Value::Bool(present))]));
    record.set(Rc::from("allyCount"), Value::Number(jsrt::to_int32(to_number(desc.get("allyCount"))) as f64));
    Value::Object(Rc::new(record))
}

/// A 2005 post's AI record with the side weights and bans its placed properties name (the game reads them as whole
/// numbers); a side the post does not name keeps the record's weight.
pub fn swbf2_post_values(desc: &Value, ai: Value) -> Value {
    let Some(props) = desc.get("properties").and_then(Value::as_array) else { return ai };
    let Some(record) = ai.as_object() else { return ai };
    let read = |key: &str| -> Vec<f64> {
        record.get(key).and_then(Value::as_array).map(|a| a.iter().map(|v| to_number(Some(v))).collect()).unwrap_or_default()
    };
    let (mut atk, mut def) = (read("atk"), read("def"));
    let mut bans = jsrt::to_int32(to_number(record.get("bans")));
    let mut named = false;
    for pair in props {
        let (Some(key), Some(value)) = (pair.at(0).and_then(Value::as_str), pair.at(1)) else { continue };
        let key = key.to_ascii_lowercase();
        let value = atoi(&string(Some(value)));
        let is = |(name, hash): (&str, &str)| key == name || key == hash;
        for (table, values) in [(&SWBF2_ATTACK, &mut atk), (&SWBF2_DEFEND, &mut def)] {
            for &(name, hash, slot) in table.iter() {
                if is((name, hash)) && slot < values.len() {
                    values[slot] = f64::from(value);
                    named = true;
                }
            }
        }
        for &(name, hash, bit) in &SWBF2_BANS {
            if is((name, hash)) && value > 0 {
                bans |= bit;
                named = true;
            }
        }
    }
    if !named {
        return ai;
    }
    let mut record = record.clone();
    record.set(Rc::from("atk"), array(atk));
    record.set(Rc::from("def"), array(def));
    record.set(Rc::from("bans"), Value::Number(f64::from(bans)));
    Value::Object(Rc::new(record))
}
