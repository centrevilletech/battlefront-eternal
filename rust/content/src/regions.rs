//! World regions as src/regions.js buildRegion builds them (capture, death,
//! kill and light regions alike), and the battle's death regions as game.js
//! picks them.

use crate::js::{js_hypot, to_number};
use crate::three::{Matrix4, Vector3};
use crate::value::Value;

/// Maximum number of regions accepted per world region list (largest shipped map: 170 on dea1).
pub const MAX_REGIONS: usize = 512;
/// Maximum region name length in bytes (largest shipped map: 92 bytes on mus1).
pub const MAX_REGION_NAME_LEN: usize = 256;

/// Enforce [`MAX_REGIONS`] and [`MAX_REGION_NAME_LEN`] identically across content loading and
/// simulation admission so neither path silently truncates or disagrees on valid maps.
pub fn validate_region_limits(regions: &[Value], label: &str) -> Result<(), String> {
    if regions.len() > MAX_REGIONS {
        return Err(format!("{label}: too many regions ({} > {MAX_REGIONS})", regions.len()));
    }
    for (i, reg) in regions.iter().enumerate() {
        if let Some(name) = reg.get("name").and_then(Value::as_str) {
            if name.len() > MAX_REGION_NAME_LEN {
                return Err(format!("{label}[{i}]: region name too long ({} > {MAX_REGION_NAME_LEN})", name.len()));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct BuiltRegion {
    pub kind: Option<Value>,
    /// The built size (a sphere keeps every element of its SIZE).
    pub half: Vec<f64>,
    pub radius: f64,
    pub center: Vector3,
    /// World to the region's unit axes.
    pub inverse: Matrix4,
    /// Conservative world-space axis-aligned bounds (`min`, `max`), None for degenerate shapes.
    pub bounds: Option<([f64; 3], [f64; 3])>,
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
    let bounds = region_bounds(kind_str, &axes, &center, &half, radius);
    BuiltRegion { kind, half, radius, center, inverse: unit.inverted(), bounds }
}

fn region_bounds(kind: Option<&str>, axes: &[Vector3; 3], center: &Vector3, half: &[f64], radius: f64) -> Option<([f64; 3], [f64; 3])> {
    if !(center.x.is_finite() && center.y.is_finite() && center.z.is_finite()) {
        return None;
    }
    let positive = |v: f64| v > 0.0 && v.is_finite();
    let (ex, ey, ez) = match kind {
        Some("sphere") if positive(radius) => (radius, radius, radius),
        Some("cylinder") if positive(radius) && half.get(1).copied().is_some_and(positive) => {
            let hy = half[1];
            let ext = |axis_fn: fn(&Vector3) -> f64| {
                axis_fn(&axes[0]).abs() * radius + axis_fn(&axes[1]).abs() * hy + axis_fn(&axes[2]).abs() * radius
            };
            (ext(|v| v.x), ext(|v| v.y), ext(|v| v.z))
        }
        Some("box") if (0..3).all(|i| half.get(i).copied().is_some_and(positive)) => {
            let ext = |axis_fn: fn(&Vector3) -> f64| {
                axis_fn(&axes[0]).abs() * half[0] + axis_fn(&axes[1]).abs() * half[1] + axis_fn(&axes[2]).abs() * half[2]
            };
            (ext(|v| v.x), ext(|v| v.y), ext(|v| v.z))
        }
        _ => return None,
    };
    if ex.is_finite() && ey.is_finite() && ez.is_finite() {
        Some(([center.x - ex, center.y - ey, center.z - ez], [center.x + ex, center.y + ey, center.z + ez]))
    } else {
        None
    }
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
    world
        .get("damageRegions")
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(DamageRegion::from_region)
        .collect()
}

/// The world's named regions a mission script may make deadly (`scriptRegions`): each lower-cased name and
/// its region, in the world's order.
pub fn script_regions(world: &Value) -> Vec<(String, BuiltRegion)> {
    world
        .get("scriptRegions")
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(|region| {
            let name = region.get("name").and_then(Value::as_str)?;
            Some((name.to_ascii_lowercase(), build_region(region)))
        })
        .collect()
}
