//! World regions as src/regions.js buildRegion builds them (capture, death,
//! kill and light regions alike), and the battle's death regions as game.js
//! picks them.

use crate::js::{js_hypot, to_number};
use crate::three::{Matrix4, Vector3};
use crate::value::Value;

#[derive(Clone, Debug)]
pub struct BuiltRegion {
    pub kind: Option<Value>,
    /// The built size (a sphere keeps every element of its SIZE).
    pub half: Vec<f64>,
    pub radius: f64,
    pub center: Vector3,
    /// World to the region's unit axes.
    pub inverse: Matrix4,
}

fn element(v: Option<&Value>, i: usize) -> f64 {
    // array[i] in arithmetic: undefined is NaN.
    match v.and_then(|a| a.at(i)) {
        Some(x) => to_number(Some(x)),
        None => f64::NAN,
    }
}

/// buildRegion(region).
pub fn build_region(region: &Value) -> BuiltRegion {
    let mut matrix = Matrix4::identity();
    let m = region.get("matrix");
    let length = match m {
        Some(Value::Array(a)) => a.len() as f64,
        Some(Value::String(s)) => s.encode_utf16().count() as f64,
        _ => f64::NAN,
    };
    if length >= 16.0 {
        if let Some(Value::Array(a)) = m {
            let values: Vec<f64> = a.iter().take(16).map(|x| to_number(Some(x))).collect();
            matrix = Matrix4::from_array(&values);
        }
    } else if region.get("center").map(Value::truthy).unwrap_or(false) {
        let c = region.get("center");
        matrix.set_position(&Vector3::new(element(c, 0), element(c, 1), element(c, 2)));
    }
    let mut axes = matrix.extract_basis();
    let scale: Vec<f64> = axes
        .iter_mut()
        .map(|axis| {
            let length = axis.length();
            if length > 0.0 {
                axis.divide_scalar(length);
            }
            if length == 0.0 || length.is_nan() {
                1.0
            } else {
                length
            }
        })
        .collect();
    let size = region.get("size");
    let mut half: Vec<f64> = (0..3).map(|i| element(size, i) * scale[i]).collect();
    let mut radius = 0.0;
    let kind = region.get("type").cloned();
    let kind_str = kind.as_ref().and_then(Value::as_str);
    if kind_str == Some("sphere") {
        half = size.and_then(Value::as_array).unwrap_or(&[]).iter().map(|x| to_number(Some(x))).collect();
        radius = js_hypot(&[element(size, 0), element(size, 1), element(size, 2)]);
    } else if kind_str == Some("cylinder") {
        radius = js_hypot(&[half[0], half[2]]);
        half = vec![radius, half[1], radius];
    }
    let mut center = Vector3::default();
    center.set_from_matrix_position(&matrix);
    let mut unit = Matrix4::make_basis(&axes[0], &axes[1], &axes[2]);
    unit.set_position(&center);
    BuiltRegion { kind, half, radius, center, inverse: unit.inverted() }
}

/// `/^deathregion/i.test(name)`: ASCII case folding is exact for this
/// pattern (no other character folds to an ASCII letter without /u).
fn starts_deathregion(name: &str) -> bool {
    name.len() >= 11 && name.as_bytes()[..11].eq_ignore_ascii_case(b"deathregion")
}

/// String(x) for a region name.
fn text(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => crate::js::number_to_string(*n),
        Some(Value::String(s)) => s.to_string(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => crate::dump::value_text(v.unwrap()),
    }
}

/// 524-527: the regions the battle's script names with
/// AddDeathRegion, and those named deathregion*, in map.json's order.
pub fn death_regions(world: &Value) -> Vec<(Value, BuiltRegion)> {
    let scripted: Vec<String> = world
        .get("mission")
        .and_then(|m| m.get("deathRegions"))
        .filter(|d| d.truthy())
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .map(|n| text(Some(n)).to_lowercase())
        .collect();
    let mut out = Vec::new();
    for region in world.get("deathRegions").filter(|d| d.truthy()).and_then(Value::as_array).unwrap_or(&[]) {
        let name = region.get("name");
        let tested = match name.filter(|n| n.truthy()) {
            Some(n) => text(Some(n)),
            None => "deathregion".into(),
        };
        if starts_deathregion(&tested) || scripted.contains(&text(name).to_lowercase()) {
            out.push((region.clone(), build_region(region)));
        }
    }
    out
}

/// A Battlefront II (2005) damage region: a world region whose name is `damageregion` followed by
/// `key=value` settings. Everything inside takes `rate` damage a second, scaled by its kind of health.
#[derive(Clone, Debug)]
pub struct DamageRegion {
    pub built: BuiltRegion,
    /// `damagerate`: damage a second before the scale.
    pub rate: f64,
    /// `personscale`, `animalscale`, `droidscale`, `vehiclescale`, `buildingscale`, `buildingdeadscale` and
    /// `buildingunbuiltscale`, in that order; a scale the region does not name is 0 (that kind takes nothing).
    pub scales: [f64; 7],
}

/// The settings a damage region's name may carry, after `damagerate`.
const DAMAGE_SCALES: [&str; 7] =
    ["personscale", "animalscale", "droidscale", "vehiclescale", "buildingscale", "buildingdeadscale", "buildingunbuiltscale"];

/// A number as the game reads a setting: its leading decimal number, 0 when it has none
/// or is non-positive or non-finite.
fn leading_number(text: &str) -> f64 {
    let end = text
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0)))
        .map_or(text.len(), |(i, _)| i);
    let value: f64 = text[..end].parse().unwrap_or(0.0);
    if value.is_finite() && value > 0.0 { value } else { 0.0 }
}

impl DamageRegion {
    /// The region's settings from its name, or None when it is no damage region.
    pub fn from_region(region: &Value) -> Option<DamageRegion> {
        let name = region.get("name").and_then(Value::as_str)?;
        let mut words = name.split_ascii_whitespace();
        if !words.next()?.eq_ignore_ascii_case("damageregion") {
            return None;
        }
        let mut rate = 0.0;
        let mut scales = [0.0; 7];
        for word in words {
            let Some((key, value)) = word.split_once('=') else { continue };
            if key.eq_ignore_ascii_case("damagerate") {
                rate = leading_number(value);
            } else if let Some(i) = DAMAGE_SCALES.iter().position(|k| key.eq_ignore_ascii_case(k)) {
                scales[i] = leading_number(value);
            }
        }
        Some(DamageRegion { built: build_region(region), rate, scales })
    }

    /// The damage a second this region does to a kind of health (0 person, 1 animal, 2 droid, 3 vehicle,
    /// 4 building).
    pub fn rate_for(&self, kind: usize) -> f64 {
        let scale = self.scales.get(kind).copied().unwrap_or(0.0);
        if !(self.rate.is_finite() && self.rate > 0.0 && scale.is_finite() && scale > 0.0) {
            return 0.0;
        }
        let product = self.rate * scale;
        if product.is_finite() && product > 0.0 { product } else { 0.0 }
    }
}

/// The world's damage regions (`damageRegions`), in its order.
pub fn damage_regions(world: &Value) -> Vec<DamageRegion> {
    world.get("damageRegions").and_then(Value::as_array).unwrap_or(&[]).iter().filter_map(DamageRegion::from_region).collect()
}

/// The world's named regions a mission script may make deadly (`scriptRegions`): each lower-cased name and
/// its region, in the world's order.
pub fn script_regions(world: &Value) -> Vec<(String, BuiltRegion)> {
    world
        .get("scriptRegions")
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(|region| Some((region.get("name").and_then(Value::as_str)?.to_ascii_lowercase(), build_region(region))))
        .collect()
}
