//! Asteroid fields are mission setup, not part of a map's permanent scenery.
//! Both readers expand the calls made by the selected script, in order, before
//! the normal model, damage, collision and placement checks run.

use crate::asteroid_positions;
use crate::map::read_property_pairs;
use crate::three::{Matrix4, Quaternion, Vector3};
use crate::value::{Object, Value};
use crate::world_anim::MAX_ANIMATED_OBJECTS;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;
use std::rc::Rc;

pub const MAX_FILLS: usize = 64;

/// A missing offset denotes a region. A zero offset is still a path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub source: String,
    pub class: String,
    #[serde(deserialize_with = "read_count")]
    pub count: usize,
    pub offset: Option<f64>,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

// The authority's display journal stores all numbers as f64. A count may
// round-trip through the scene loader as 25.0 even when Lua supplied 25.
fn read_count<'de, D: serde::Deserializer<'de>>(input: D) -> Result<usize, D::Error> {
    let value = f64::deserialize(input)?;
    if !(0.0..=MAX_ANIMATED_OBJECTS as f64).contains(&value) || value.fract() != 0.0 {
        return Err(serde::de::Error::custom("invalid asteroid count"));
    }
    Ok(value as usize)
}

impl Fill {
    pub fn valid(&self) -> bool {
        [&self.source, &self.class].into_iter().all(|s| {
            !s.is_empty() && s.len() <= 256 && !s.contains('\0')
        }) && self.count <= MAX_ANIMATED_OBJECTS
            && self.offset.is_none_or(|d| (0.0..=1_000_000.0).contains(&d))
            && self.min.iter().chain(&self.max).all(|v| v.abs() <= 10_000.0)
    }
}

/// Keep field layout independent of the VM, pilot and infantry random streams.
/// The stream for a later fill is independent of whether an earlier class was
/// available in this mod's assets.
struct Random(u32);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9);
        let mut z = self.0;
        z = (z ^ (z >> 16)).wrapping_mul(0x21f0_aaad);
        z = (z ^ (z >> 15)).wrapping_mul(0x735a_2d97);
        f64::from(z ^ (z >> 15)) / 4294967296.0
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }

    fn orientation(&mut self) -> Quaternion {
        let u = self.next();
        let (s, c) = v8math::sin_cos(TAU * self.next());
        let (t, d) = v8math::sin_cos(TAU * self.next());
        let a = (1.0 - u).sqrt();
        let b = u.sqrt();
        Quaternion { x: a * s, y: a * c, z: b * t, w: b * d }
    }

    fn spin(&mut self, min: f64, max: f64) -> [f64; 3] {
        let omega = self.between(min, max);
        let z = self.between(-1., 1.);
        let r = (1. - z * z).sqrt();
        let (sin, cos) = v8math::sin_cos(TAU * self.next());
        [r * cos * omega, r * sin * omega, z * omega]
    }
}

fn numbers(values: &[f64]) -> Value {
    Value::Array(Rc::new(values.iter().copied().map(Value::Number).collect()))
}

pub(crate) struct Sources<'a> {
    pub regions: &'a [Value],
    pub paths: &'a [Value],
    pub classes: Option<&'a Object>,
    pub models: &'a Object,
}

impl Sources<'_> {
    pub fn append(
        &self,
        seed: u32,
        calls: &[Fill],
        placed: &mut Vec<(Option<String>, Value)>,
    ) -> Result<Vec<String>, String> {
        if calls.len() > MAX_FILLS || calls.iter().any(|f| !f.valid())
            || calls.iter().map(|f| f.count).sum::<usize>() > MAX_ANIMATED_OBJECTS
        {
            return Err("invalid or excessive asteroid field requests".into());
        }
        let mut notes = Vec::new();
        for (index, fill) in calls.iter().enumerate() {
            if fill.count == 0 {
                continue;
            }
            let sources = if fill.offset.is_some() { self.paths } else { self.regions };
            let Some(source) = sources.iter().rev().find(|v| {
                v.get("name").and_then(Value::as_str).is_some_and(|name| name.eq_ignore_ascii_case(fill.source.trim()))
            }) else {
                notes.push(format!("asteroid field '{}' has no active {}",
                    fill.source, if fill.offset.is_some() { "path" } else { "region" }));
                continue;
            };
            // Match the preparation recorder's spelling of an optional ODF suffix.
            let raw = fill.class.trim().to_ascii_lowercase();
            let class = raw.strip_suffix(".odf").unwrap_or(&raw);
            let Some(odf) = self.classes.and_then(|c| c.get(class))
                .filter(|d| d.get("base").and_then(Value::as_str).is_some_and(|b| b.eq_ignore_ascii_case("asteroid")))
            else {
                notes.push(format!("{}: asteroid class '{}' unavailable ({} requested)", fill.source, class, fill.count));
                continue;
            };
            let pairs = read_property_pairs(odf.get("properties"));
            let property = |key: &str| pairs.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str());
            let Some(model) = property("GeometryName").filter(|m| self.models.keys().any(|k| k.eq_ignore_ascii_case(m))) else {
                notes.push(format!("{}: asteroid class '{}' has no prepared model", fill.source, class));
                continue;
            };
            let omega = |key| match property(key) {
                None => Ok(0.),
                Some(s) => s.trim().parse::<f64>().ok().filter(|x| x.abs() <= 10_000.0)
                    .ok_or_else(|| format!("asteroid class '{class}' has invalid {key}")),
            };
            let (low, high) = (omega("MinOmega")?, omega("MaxOmega")?);
            let mut rng = Random(seed ^ (index as u32).wrapping_mul(0x85eb_ca6b));
            let origins = match fill.offset {
                Some(offset) => asteroid_positions::path(source, fill.count, offset, &mut || rng.next()),
                None => asteroid_positions::region(source, fill.count, &mut || rng.next()),
            }.map_err(|e| format!("asteroid field '{}': {e}", fill.source))?;
            if origins.len() != fill.count {
                return Err(format!("asteroid field '{}' has incomplete positions", fill.source));
            }
            for (i, origin) in origins.iter().enumerate() {
                let placement = Matrix4::compose(
                    &Vector3::from_slice(origin), &rng.orientation(), &Vector3::new(1., 1., 1.),
                );
                let [dx, dy, dz] = std::array::from_fn(|n| rng.between(fill.min[n], fill.max[n]));
                let [wx, wy, wz] = rng.spin(low, high);
                let record = Object::from_written(vec![
                    ("name".into(), Value::str(&format!("__asteroid_{index}_{i}"))),
                    ("base".into(), Value::str("asteroid")),
                    ("class".into(), Value::str(class)),
                    ("model".into(), Value::str(model)),
                    ("matrix".into(), numbers(&placement.elements)),
                    ("asteroidMotion".into(), numbers(&[dx, dy, dz, wx, wy, wz])),
                ]);
                placed.push((None, Value::Object(Rc::new(record))));
            }
        }
        Ok(notes)
    }
}
