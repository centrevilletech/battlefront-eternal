//! Deterministic one-shot initial-position sampling for SWBF2 asteroid fields
//! (`FillAsteroidRegion` and `FillAsteroidPath`).
//!
//! Operates on one resolved `map.regions` entry or one resolved `map.paths`
//! detail entry during admission/initialization (never per-tick), using pure
//! safe Rust and `v8math` so every platform produces bit-identical coordinates.

use crate::three::{Matrix4, Vector3};
use crate::value::Value;

/// Maximum number of asteroid positions admitted in a single fill call.
pub const MAX_COUNT: usize = 512;

/// Maximum number of authored nodes admitted in a single asteroid path.
pub const MAX_PATH_NODES: usize = 512;

/// Fixed per-segment subdivisions for cubic spline arc-length parameterization.
const SPLINE_SUBSTEPS: usize = 32;

/// Largest IEEE-754 `f64` strictly less than `1.0` (`1.0 - 2^-53`).
const ONE_MINUS_ULP: f64 = f64::from_bits(0x3fef_ffff_ffff_ffff);

/// Minimum magnitude of the normalized 3x3 basis determinant for a non-degenerate region.
const MIN_UNIT_DET: f64 = 1e-12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegionKind {
    Box,
    Sphere,
    Cylinder,
}

#[derive(Clone, Copy, Debug)]
struct ParsedRegion {
    kind: RegionKind,
    center: Vector3,
    axes: [Vector3; 3],
    half: [f64; 3],
    radius: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SplineKind {
    Linear,
    CatmullRom,
    Hermite,
}

struct ArcTable {
    points: Vec<[f64; 3]>,
    cum_len: Vec<f64>,
}

#[inline]
fn clean_zero(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

#[inline]
fn is_finite_vec3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    v8math::hypot3(b[0] - a[0], b[1] - a[1], b[2] - a[2])
}

fn read_vec3(value: Option<&Value>, label: &str) -> Result<[f64; 3], String> {
    let arr = value
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{label}: expected 3-element numeric array"))?;
    let mut out = [0.0; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        let n = arr[i]
            .as_f64()
            .ok_or_else(|| format!("{label}[{i}]: expected number"))?;
        if !n.is_finite() {
            return Err(format!("{label}[{i}]: non-finite number"));
        }
        *slot = n;
    }
    Ok(out)
}

fn read_matrix16(value: &Value, label: &str) -> Result<[f64; 16], String> {
    let arr = value
        .as_array()
        .filter(|a| a.len() == 16)
        .ok_or_else(|| format!("{label}: expected 16-element numeric array"))?;
    let mut out = [0.0; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let n = arr[i]
            .as_f64()
            .ok_or_else(|| format!("{label}[{i}]: expected number"))?;
        if !n.is_finite() {
            return Err(format!("{label}[{i}]: non-finite number"));
        }
        *slot = n;
    }
    Ok(out)
}

fn sample_unit(random: &mut impl FnMut() -> f64) -> Result<f64, String> {
    let u = random();
    if !u.is_finite() {
        return Err("random sample must be finite".into());
    }
    let clamped = v8math::min(ONE_MINUS_ULP, v8math::max(0.0, u));
    Ok(clean_zero(clamped))
}

/// Uniformly samples a point inside the 3D ball of radius `radius` using
/// constant-time `v8math` transcendentals (no rejection loops).
fn sample_ball(radius: f64, u0: f64, u1: f64, u2: f64) -> Result<[f64; 3], String> {
    if radius == 0.0 {
        return Ok([0.0, 0.0, 0.0]);
    }
    let cos_theta = 2.0 * u0 - 1.0;
    let sin_theta = v8math::sqrt(v8math::max(0.0, 1.0 - cos_theta * cos_theta));
    let phi = 2.0 * std::f64::consts::PI * u1;
    let (sin_phi, cos_phi) = v8math::sin_cos(phi);
    let r = radius * v8math::cbrt(u2);
    let mut out = [
        clean_zero(r * sin_theta * cos_phi),
        clean_zero(r * cos_theta),
        clean_zero(r * sin_theta * sin_phi),
    ];
    if !is_finite_vec3(out) {
        return Err("ball offset overflowed to non-finite coordinate".into());
    }
    let len = v8math::hypot3(out[0], out[1], out[2]);
    if !len.is_finite() {
        return Err("ball offset length overflowed".into());
    }
    if len > radius {
        let scale = (radius / len) * ONE_MINUS_ULP;
        out = [
            clean_zero(out[0] * scale),
            clean_zero(out[1] * scale),
            clean_zero(out[2] * scale),
        ];
    }
    Ok(out)
}

fn parse_region(source: &Value) -> Result<ParsedRegion, String> {
    let obj = source
        .as_object()
        .ok_or_else(|| "region source must be an object".to_string())?;

    let kind_str = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "region missing string 'type'".to_string())?;
    let kind = if kind_str.eq_ignore_ascii_case("box") {
        RegionKind::Box
    } else if kind_str.eq_ignore_ascii_case("sphere") {
        RegionKind::Sphere
    } else if kind_str.eq_ignore_ascii_case("cylinder") {
        RegionKind::Cylinder
    } else {
        return Err(format!("unsupported region type '{kind_str}'"));
    };

    let size = read_vec3(obj.get("size"), "region.size")?;
    if size.iter().any(|&s| s < 0.0) {
        return Err("region.size components must be non-negative".into());
    }

    let (center, axes, scale) = if let Some(mat_val) = obj.get("matrix").filter(|v| !v.is_null()) {
        let elements = read_matrix16(mat_val, "region.matrix")?;
        let matrix = Matrix4::from_array(&elements);
        let det = matrix.determinant();
        if !det.is_finite() || det == 0.0 {
            return Err("region.matrix is singular or non-finite".into());
        }
        let mut axes = matrix.extract_basis();
        let mut scale = [0.0; 3];
        for (i, axis) in axes.iter_mut().enumerate() {
            let len = v8math::hypot3(axis.x, axis.y, axis.z);
            if !len.is_finite() || len <= 0.0 {
                return Err(format!("region.matrix basis column {i} is degenerate"));
            }
            axis.x /= len;
            axis.y /= len;
            axis.z /= len;
            scale[i] = len;
        }
        let unit = Matrix4::make_basis(&axes[0], &axes[1], &axes[2]);
        let unit_det = unit.determinant();
        if !unit_det.is_finite() || v8math::abs(unit_det) <= MIN_UNIT_DET {
            return Err("region.matrix basis vectors are linearly dependent".into());
        }
        let center = Vector3::new(elements[12], elements[13], elements[14]);
        (center, axes, scale)
    } else if let Some(center_val) = obj.get("center").filter(|v| !v.is_null()) {
        let c = read_vec3(Some(center_val), "region.center")?;
        (
            Vector3::new(c[0], c[1], c[2]),
            [
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
            ],
            [1.0, 1.0, 1.0],
        )
    } else {
        return Err("region missing authored transform ('matrix' or 'center')".into());
    };

    let mut half = [size[0] * scale[0], size[1] * scale[1], size[2] * scale[2]];
    if !is_finite_vec3(half) {
        return Err("region half extents overflowed".into());
    }

    let radius = match kind {
        RegionKind::Box => 0.0,
        RegionKind::Sphere => {
            half = size;
            let r = v8math::hypot3(size[0], size[1], size[2]);
            if !r.is_finite() {
                return Err("sphere region radius overflowed".into());
            }
            r
        }
        RegionKind::Cylinder => {
            let r = v8math::hypot(half[0], half[2]);
            if !r.is_finite() {
                return Err("cylinder region radius overflowed".into());
            }
            half = [r, half[1], r];
            r
        }
    };

    Ok(ParsedRegion { kind, center, axes, half, radius })
}

fn local_to_world(reg: &ParsedRegion, lx: f64, ly: f64, lz: f64) -> Result<[f64; 3], String> {
    let p = [
        clean_zero(reg.center.x + reg.axes[0].x * lx + reg.axes[1].x * ly + reg.axes[2].x * lz),
        clean_zero(reg.center.y + reg.axes[0].y * lx + reg.axes[1].y * ly + reg.axes[2].y * lz),
        clean_zero(reg.center.z + reg.axes[0].z * lx + reg.axes[1].z * ly + reg.axes[2].z * lz),
    ];
    if !is_finite_vec3(p) {
        return Err("region sample produced non-finite world coordinate".into());
    }
    Ok(p)
}

/// Samples `count` initial world positions inside one resolved `map.regions`
/// entry, using its authored transform (`matrix` or fallback `center`) and
/// half extents (`size`, matching [`crate::regions::build_region`]).
///
/// `random` must return finite samples in `[0, 1)`. Rejects `count > MAX_COUNT`
/// and malformed or degenerate region definitions without panicking.
pub fn region(
    source: &crate::value::Value,
    count: usize,
    random: &mut impl FnMut() -> f64,
) -> Result<Vec<[f64; 3]>, String> {
    if count > MAX_COUNT {
        return Err(format!("asteroid count {count} exceeds maximum {MAX_COUNT}"));
    }
    let reg = parse_region(source)?;
    if count == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let u0 = sample_unit(random)?;
        let u1 = sample_unit(random)?;
        let u2 = sample_unit(random)?;
        let p = match reg.kind {
            RegionKind::Box => {
                let lx = (2.0 * u0 - 1.0) * reg.half[0];
                let ly = (2.0 * u1 - 1.0) * reg.half[1];
                let lz = (2.0 * u2 - 1.0) * reg.half[2];
                local_to_world(&reg, lx, ly, lz)?
            }
            RegionKind::Sphere => {
                let off = sample_ball(reg.radius, u0, u1, u2)?;
                let p = [
                    clean_zero(reg.center.x + off[0]),
                    clean_zero(reg.center.y + off[1]),
                    clean_zero(reg.center.z + off[2]),
                ];
                if !is_finite_vec3(p) {
                    return Err("sphere region sample produced non-finite world coordinate".into());
                }
                p
            }
            RegionKind::Cylinder => {
                let r = reg.radius * v8math::sqrt(u0);
                let theta = 2.0 * std::f64::consts::PI * u1;
                let (sin_t, cos_t) = v8math::sin_cos(theta);
                let mut lx = r * cos_t;
                let mut lz = r * sin_t;
                let planar = v8math::hypot(lx, lz);
                if planar.is_finite() && planar > reg.radius {
                    let scale = (reg.radius / planar) * ONE_MINUS_ULP;
                    lx *= scale;
                    lz *= scale;
                }
                let ly = (2.0 * u2 - 1.0) * reg.half[1];
                local_to_world(&reg, lx, ly, lz)?
            }
        };
        out.push(p);
    }
    Ok(out)
}

fn parse_spline(value: Option<&Value>) -> Result<SplineKind, String> {
    match value {
        None | Some(Value::Null) => Ok(SplineKind::Linear),
        Some(Value::String(s)) => {
            if s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("linear") {
                Ok(SplineKind::Linear)
            } else if s.eq_ignore_ascii_case("catmull-rom") {
                Ok(SplineKind::CatmullRom)
            } else if s.eq_ignore_ascii_case("hermite") {
                Ok(SplineKind::Hermite)
            } else {
                Err(format!("unsupported path spline type '{s}'"))
            }
        }
        Some(_) => Err("path 'spline' must be a string or null".into()),
    }
}

fn parse_path(source: &Value) -> Result<(SplineKind, Vec<[f64; 3]>), String> {
    let obj = source
        .as_object()
        .ok_or_else(|| "path source must be an object".to_string())?;
    let spline = parse_spline(obj.get("spline"))?;
    let nodes_val = obj
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "path missing 'nodes' array".to_string())?;
    if nodes_val.is_empty() {
        return Err("path 'nodes' array must not be empty".into());
    }
    if nodes_val.len() > MAX_PATH_NODES {
        return Err(format!(
            "path has {} nodes, exceeding maximum {MAX_PATH_NODES}",
            nodes_val.len()
        ));
    }
    let mut nodes = Vec::with_capacity(nodes_val.len());
    for (i, node) in nodes_val.iter().enumerate() {
        let nobj = node
            .as_object()
            .ok_or_else(|| format!("path.nodes[{i}]: expected object"))?;
        let pos = read_vec3(nobj.get("position"), &format!("path.nodes[{i}].position"))?;
        nodes.push(pos);
    }
    Ok((spline, nodes))
}

#[inline]
fn eval_hermite(p0: [f64; 3], p1: [f64; 3], m0: [f64; 3], m1: [f64; 3], u: f64) -> [f64; 3] {
    let u2 = u * u;
    let u3 = u2 * u;
    let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;
    [
        h00 * p0[0] + h10 * m0[0] + h01 * p1[0] + h11 * m1[0],
        h00 * p0[1] + h10 * m0[1] + h01 * p1[1] + h11 * m1[1],
        h00 * p0[2] + h10 * m0[2] + h01 * p1[2] + h11 * m1[2],
    ]
}

fn hermite_tangent(nodes: &[[f64; 3]], idx: usize, clamped_endpoints: bool) -> [f64; 3] {
    let last = nodes.len() - 1;
    if clamped_endpoints {
        let prev = nodes[idx.saturating_sub(1)];
        let next = nodes[(idx + 1).min(last)];
        [
            0.5 * (next[0] - prev[0]),
            0.5 * (next[1] - prev[1]),
            0.5 * (next[2] - prev[2]),
        ]
    } else if idx == 0 {
        [
            nodes[1][0] - nodes[0][0],
            nodes[1][1] - nodes[0][1],
            nodes[1][2] - nodes[0][2],
        ]
    } else if idx == last {
        [
            nodes[last][0] - nodes[last - 1][0],
            nodes[last][1] - nodes[last - 1][1],
            nodes[last][2] - nodes[last - 1][2],
        ]
    } else {
        [
            0.5 * (nodes[idx + 1][0] - nodes[idx - 1][0]),
            0.5 * (nodes[idx + 1][1] - nodes[idx - 1][1]),
            0.5 * (nodes[idx + 1][2] - nodes[idx - 1][2]),
        ]
    }
}

fn eval_segment(spline: SplineKind, nodes: &[[f64; 3]], seg: usize, u: f64) -> [f64; 3] {
    let p0 = nodes[seg];
    let p1 = nodes[seg + 1];
    // Coincident endpoints collapse to the point itself so zero-length segments
    // never introduce spurious cubic loops.
    if p0 == p1 || u <= 0.0 {
        return p0;
    }
    if u >= 1.0 {
        return p1;
    }
    match spline {
        SplineKind::Linear => [
            p0[0] + (p1[0] - p0[0]) * u,
            p0[1] + (p1[1] - p0[1]) * u,
            p0[2] + (p1[2] - p0[2]) * u,
        ],
        SplineKind::CatmullRom => {
            let m0 = hermite_tangent(nodes, seg, true);
            let m1 = hermite_tangent(nodes, seg + 1, true);
            eval_hermite(p0, p1, m0, m1, u)
        }
        SplineKind::Hermite => {
            let m0 = hermite_tangent(nodes, seg, false);
            let m1 = hermite_tangent(nodes, seg + 1, false);
            eval_hermite(p0, p1, m0, m1, u)
        }
    }
}

fn build_arc_table(spline: SplineKind, nodes: &[[f64; 3]]) -> Result<ArcTable, String> {
    if nodes.len() == 1 {
        return Ok(ArcTable { points: vec![nodes[0]], cum_len: vec![0.0] });
    }
    let num_segs = nodes.len() - 1;
    let substeps = match spline {
        SplineKind::Linear => 1,
        SplineKind::CatmullRom | SplineKind::Hermite => SPLINE_SUBSTEPS,
    };
    let cap = num_segs * substeps + 1;
    let mut points = Vec::with_capacity(cap);
    let mut cum_len = Vec::with_capacity(cap);
    points.push(nodes[0]);
    cum_len.push(0.0);

    let mut prev = nodes[0];
    let mut total = 0.0;
    for seg in 0..num_segs {
        for step in 1..=substeps {
            let u = (step as f64) / (substeps as f64);
            let p = eval_segment(spline, nodes, seg, u);
            if !is_finite_vec3(p) {
                return Err(format!("path segment {seg} evaluated to non-finite coordinate"));
            }
            let d = dist3(prev, p);
            if !d.is_finite() {
                return Err(format!("path segment {seg} length overflowed"));
            }
            total += d;
            if !total.is_finite() {
                return Err("path total arc length overflowed".into());
            }
            points.push(p);
            cum_len.push(total);
            prev = p;
        }
    }

    Ok(ArcTable { points, cum_len })
}

fn sample_arc_table(table: &ArcTable, target_s: f64) -> [f64; 3] {
    let last_idx = table.cum_len.len() - 1;
    let total = table.cum_len[last_idx];
    if last_idx == 0 || total <= 0.0 || target_s <= 0.0 {
        return table.points[0];
    }
    if target_s >= total {
        return table.points[last_idx];
    }
    let hi = table.cum_len.partition_point(|&l| l < target_s);
    if hi == 0 {
        return table.points[0];
    }
    if hi > last_idx {
        return table.points[last_idx];
    }
    let lo = hi - 1;
    let l0 = table.cum_len[lo];
    let l1 = table.cum_len[hi];
    let span = l1 - l0;
    if span <= 0.0 {
        return table.points[hi];
    }
    let t = v8math::min(1.0, v8math::max(0.0, (target_s - l0) / span));
    let a = table.points[lo];
    let b = table.points[hi];
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Samples `count` initial world positions along one resolved `map.paths`
/// detail entry, spaced near-evenly by arc length along its authored spline
/// (`Linear`, `None`, `Catmull-Rom`, or `Hermite`) with bounded isotropic 3D
/// random positional offsets of radius at most `max_offset`.
///
/// `random` must return finite samples in `[0, 1)`. Rejects `count > MAX_COUNT`,
/// negative or non-finite `max_offset`, and malformed or empty paths without
/// panicking.
pub fn path(
    source: &crate::value::Value,
    count: usize,
    max_offset: f64,
    random: &mut impl FnMut() -> f64,
) -> Result<Vec<[f64; 3]>, String> {
    if count > MAX_COUNT {
        return Err(format!("asteroid count {count} exceeds maximum {MAX_COUNT}"));
    }
    if !max_offset.is_finite() || max_offset < 0.0 {
        return Err("path max_offset must be finite and non-negative".into());
    }
    let (spline, nodes) = parse_path(source)?;
    let table = build_arc_table(spline, &nodes)?;
    if count == 0 {
        return Ok(Vec::new());
    }

    let total_len = *table.cum_len.last().unwrap_or(&0.0);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let target_s = total_len * ((i as f64) + 0.5) / (count as f64);
        let base = sample_arc_table(&table, target_s);
        let u0 = sample_unit(random)?;
        let u1 = sample_unit(random)?;
        let u2 = sample_unit(random)?;
        let off = sample_ball(max_offset, u0, u1, u2)?;
        let p = [
            clean_zero(base[0] + off[0]),
            clean_zero(base[1] + off[1]),
            clean_zero(base[2] + off[2]),
        ];
        if !is_finite_vec3(p) {
            return Err("path sample produced non-finite world coordinate".into());
        }
        out.push(p);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;
    use crate::regions::build_region;
    use crate::three::Vector3;

    fn parse(text: &str) -> Value {
        json::parse_bytes(text.as_bytes()).expect("valid test json")
    }

    fn make_rng(mut state: u32) -> impl FnMut() -> f64 {
        move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state) / 4_294_967_296.
        }
    }

    /// Builds a column-major 4x4 matrix from XYZ Euler angles, scale, and translation.
    fn compose_matrix(angles: [f64; 3], scale: [f64; 3], pos: [f64; 3]) -> [f64; 16] {
        let q = crate::world_anim::euler_xyz_quaternion(angles);
        Matrix4::compose(
            &Vector3::new(pos[0], pos[1], pos[2]),
            &q,
            &Vector3::new(scale[0], scale[1], scale[2]),
        )
        .elements
    }

    fn matrix_json(m: [f64; 16]) -> String {
        let parts: Vec<String> = m.iter().map(|v| format!("{v:.17}")).collect();
        format!("[{}]", parts.join(","))
    }

    fn local_point(region_val: &Value, world_p: [f64; 3]) -> Vector3 {
        let built = build_region(region_val);
        let mut v = Vector3::new(world_p[0], world_p[1], world_p[2]);
        v.apply_matrix4(&built.inverse);
        v
    }

    #[test]
    fn rotated_and_scaled_box_region_stays_inside_authored_frame() {
        // Space-map-like elongated box rotated in 3D and translated far from origin.
        let m = compose_matrix([0.42, -1.17, 0.63], [1.0, 1.0, 1.0], [600.5, 133.25, -26.4]);
        let src = parse(&format!(
            r#"{{"name":"asteroid_box","type":"box","matrix":{},"size":[67.0,289.1,439.0]}}"#,
            matrix_json(m)
        ));
        let built = build_region(&src);

        let mut rng_a = make_rng(0x1234_5678);
        let pts_a = region(&src, 150, &mut rng_a).expect("rotated box sampling");
        let mut rng_b = make_rng(0x1234_5678);
        let pts_b = region(&src, 150, &mut rng_b).expect("deterministic replay");
        assert_eq!(pts_a.len(), 150);
        for (a, b) in pts_a.iter().zip(pts_b.iter()) {
            assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits));
        }

        let mut octants = [false; 8];
        let mut max_abs_local = [0.0f64; 3];
        let mut max_world_dx = 0.0f64;
        for &p in &pts_a {
            assert!(is_finite_vec3(p));
            let loc = local_point(&src, p);
            assert!(loc.x.abs() <= built.half[0] + 1e-9, "x out of bounds: {}", loc.x);
            assert!(loc.y.abs() <= built.half[1] + 1e-9, "y out of bounds: {}", loc.y);
            assert!(loc.z.abs() <= built.half[2] + 1e-9, "z out of bounds: {}", loc.z);
            max_abs_local[0] = max_abs_local[0].max(loc.x.abs());
            max_abs_local[1] = max_abs_local[1].max(loc.y.abs());
            max_abs_local[2] = max_abs_local[2].max(loc.z.abs());
            max_world_dx = max_world_dx.max((p[0] - 600.5).abs());
            let mask = (usize::from(loc.x >= 0.0))
                | (usize::from(loc.y >= 0.0) << 1)
                | (usize::from(loc.z >= 0.0) << 2);
            octants[mask] = true;
        }
        assert!(octants.iter().all(|&seen| seen), "expected samples in all 8 local octants");
        // Verify rotation actually rotated the long 439m Z axis into world X (far beyond 67m).
        assert!(max_world_dx > 200.0, "expected rotated long axis to extend in world X: {max_world_dx}");
        assert!(max_abs_local[2] > 350.0);

        // Non-unit scale + reflection (negative determinant) also honors half extents = size * |scale|.
        let scaled_m = compose_matrix([0.2, 0.8, -0.3], [-2.0, 0.5, 3.0], [-50.0, 20.0, 10.0]);
        let scaled_src = parse(&format!(
            r#"{{"name":"scaled_box","type":"box","matrix":{},"size":[10.0,40.0,15.0]}}"#,
            matrix_json(scaled_m)
        ));
        let scaled_built = build_region(&scaled_src);
        let pts_s = region(&scaled_src, 128, &mut make_rng(42)).expect("scaled reflected box");
        let mut max_loc_z = 0.0f64;
        for &p in &pts_s {
            let loc = local_point(&scaled_src, p);
            assert!(loc.x.abs() <= scaled_built.half[0] + 1e-9);
            assert!(loc.y.abs() <= scaled_built.half[1] + 1e-9);
            assert!(loc.z.abs() <= scaled_built.half[2] + 1e-9);
            max_loc_z = max_loc_z.max(loc.z.abs());
        }
        // Scaled local Z half extent is 15 * 3 = 45 (far above unscaled 15).
        assert!(max_loc_z > 30.0, "expected matrix scale to enlarge half extent: {max_loc_z}");
    }

    #[test]
    fn sphere_cylinder_and_center_fallback_regions_match_bounds() {
        let sphere_src = parse(
            r#"{"name":"s1","type":"sphere","center":[10.0,-20.0,30.0],"size":[30.0,40.0,0.0]}"#,
        );
        let sphere_built = build_region(&sphere_src);
        assert!((sphere_built.radius - 50.0).abs() < 1e-12);
        let s_pts = region(&sphere_src, 200, &mut make_rng(7)).expect("sphere");
        let mut max_r = 0.0f64;
        for &p in &s_pts {
            let r = dist3(p, [10.0, -20.0, 30.0]);
            assert!(r <= sphere_built.radius + 1e-12, "sphere radius exceeded: {r}");
            max_r = max_r.max(r);
        }
        assert!(max_r > 40.0);

        let cyl_m = compose_matrix([0.7, -0.5, 0.3], [1.0, 1.0, 1.0], [100.0, 200.0, -50.0]);
        let cyl_src = parse(&format!(
            r#"{{"name":"c1","type":"cylinder","matrix":{},"size":[30.0,80.0,40.0]}}"#,
            matrix_json(cyl_m)
        ));
        let cyl_built = build_region(&cyl_src);
        assert!((cyl_built.radius - 50.0).abs() < 1e-12);
        let c_pts = region(&cyl_src, 200, &mut make_rng(9)).expect("cylinder");
        for &p in &c_pts {
            let loc = local_point(&cyl_src, p);
            let radial = v8math::hypot(loc.x, loc.z);
            assert!(radial <= cyl_built.radius + 1e-9, "cylinder radius exceeded: {radial}");
            assert!(loc.y.abs() <= cyl_built.half[1] + 1e-9, "cylinder half-height exceeded: {}", loc.y);
        }

        // Degenerate zero-extent box still succeeds cleanly at center.
        let point_box = parse(
            r#"{"name":"zero","type":"box","center":[5.0,-3.0,2.0],"size":[0.0,0.0,0.0]}"#,
        );
        let z_pts = region(&point_box, 8, &mut make_rng(11)).expect("zero box");
        assert_eq!(z_pts, vec![[5.0, -3.0, 2.0]; 8]);
    }

    #[test]
    fn real_data_path_shapes_catmull_rom_and_hermite() {
        // Shape 1: 3-node asymmetric bent Catmull-Rom belt (~514m + ~1387m segments, like spa1 asteroid_path1).
        let catmull_src = parse(
            r#"{
                "name": "belt_catmull",
                "pathType": 0,
                "spline": "Catmull-Rom",
                "nodes": [
                    {"position": [370.0, 270.0, 617.0], "rotation": [0, 0, 1, 0]},
                    {"position": [-34.0, 197.0, 307.0], "rotation": [0, 0, 1, 0]},
                    {"position": [260.0, 269.0, -1047.0], "rotation": [0, 0, 1, 0]}
                ]
            }"#,
        );
        // Zero offset verifies exact spline curve and near-even arc-length spacing across unequal segments.
        let on_curve = path(&catmull_src, 75, 0.0, &mut make_rng(1)).expect("catmull zero offset");
        assert_eq!(on_curve.len(), 75);
        let step_dists: Vec<f64> = on_curve.windows(2).map(|w| dist3(w[0], w[1])).collect();
        let min_step = step_dists.iter().copied().fold(f64::INFINITY, f64::min);
        let max_step = step_dists.iter().copied().fold(0.0f64, f64::max);
        assert!(
            max_step / min_step < 1.05,
            "expected near-even arc-length spacing across 1:2.7 unequal segments, got min={min_step} max={max_step}"
        );
        // Second segment (~1387m) must receive far more points than first (~514m); node 1 is at z = 307.
        let before_bend = on_curve.iter().filter(|p| p[2] > 307.0).count();
        let after_bend = on_curve.len() - before_bend;
        assert!(
            after_bend > before_bend * 2,
            "expected arc-length proportional split across bend: before={before_bend} after={after_bend}"
        );

        // With real max_offset = 60.0, every sample stays within <= 60.0 of its centerline point.
        let offset_pts = path(&catmull_src, 75, 60.0, &mut make_rng(123)).expect("catmull offset");
        let offset_pts_replay = path(&catmull_src, 75, 60.0, &mut make_rng(123)).expect("replay");
        for (a, b) in offset_pts.iter().zip(offset_pts_replay.iter()) {
            assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits));
        }
        let mut max_seen_off = 0.0f64;
        for (&base, &pt) in on_curve.iter().zip(offset_pts.iter()) {
            let d = dist3(base, pt);
            assert!(d <= 60.0 + 1e-12, "offset exceeded max_offset: {d}");
            max_seen_off = max_seen_off.max(d);
        }
        assert!(max_seen_off > 45.0, "expected offsets to fill bounded ball: {max_seen_off}");

        // Shape 2: 4-node 3D S-curve Hermite belt (~412m, ~501m, ~669m segments, like spa4 Ast-Path01).
        let hermite_src = parse(
            r#"{
                "name": "belt_hermite",
                "pathType": 0,
                "spline": "Hermite",
                "nodes": [
                    {"position": [-792.0, 22.0, 98.0], "rotation": [0, 0, 1, 0]},
                    {"position": [-577.0, -166.0, -199.0], "rotation": [0, 0, 1, 0]},
                    {"position": [-431.0, 10.0, -645.0], "rotation": [0, 0, 1, 0]},
                    {"position": [-526.0, -166.0, -1283.0], "rotation": [0, 0, 1, 0]}
                ]
            }"#,
        );
        let linear_same_nodes = parse(
            r#"{
                "name": "belt_linear",
                "pathType": 0,
                "spline": "Linear",
                "nodes": [
                    {"position": [-792.0, 22.0, 98.0]},
                    {"position": [-577.0, -166.0, -199.0]},
                    {"position": [-431.0, 10.0, -645.0]},
                    {"position": [-526.0, -166.0, -1283.0]}
                ]
            }"#,
        );
        let h_pts = path(&hermite_src, 50, 0.0, &mut make_rng(2)).expect("hermite zero offset");
        let l_pts = path(&linear_same_nodes, 50, 0.0, &mut make_rng(2)).expect("linear zero offset");
        let max_curve_diff = h_pts
            .iter()
            .zip(l_pts.iter())
            .map(|(&a, &b)| dist3(a, b))
            .fold(0.0f64, f64::max);
        assert!(
            max_curve_diff > 10.0,
            "expected Hermite spline to curve away from linear polyline: {max_curve_diff}"
        );
        let h_off = path(&hermite_src, 50, 120.0, &mut make_rng(99)).expect("hermite max_offset 120");
        for (&base, &pt) in h_pts.iter().zip(h_off.iter()) {
            assert!(dist3(base, pt) <= 120.0 + 1e-12);
        }

        // Shape 3: 3-node asymmetric bent Hermite belt (~434m + ~809m, like spa1 asteroid_path2) with max_offset = 10.
        let hermite3_src = parse(
            r#"{
                "name": "belt_hermite_3",
                "pathType": 0,
                "spline": "Hermite",
                "nodes": [
                    {"position": [131.0, 377.0, 255.0], "rotation": [0, 0, 1, 0]},
                    {"position": [77.0, 491.0, -161.0], "rotation": [0, 0, 1, 0]},
                    {"position": [449.0, 184.0, -810.0], "rotation": [0, 0, 1, 0]}
                ]
            }"#,
        );
        let h3_base_a = path(&hermite3_src, 25, 0.0, &mut make_rng(10)).expect("hermite3 base a");
        let h3_base_b = path(&hermite3_src, 25, 0.0, &mut make_rng(999)).expect("hermite3 base b");
        for (a, b) in h3_base_a.iter().zip(h3_base_b.iter()) {
            assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "zero max_offset must stay on curve");
        }
        let h3_off = path(&hermite3_src, 25, 10.0, &mut make_rng(77)).expect("hermite3 max_offset 10");
        for (&base, &pt) in h3_base_a.iter().zip(h3_off.iter()) {
            assert!(dist3(base, pt) <= 10.0 + 1e-12);
        }

        // Shape 4: Straight 2-node paths with spline "None", null, omitted, and Catmull-Rom all space evenly.
        for spline_field in [r#""spline":"None","#, r#""spline":null,"#, "", r#""spline":"Catmull-Rom","#] {
            let src = parse(&format!(
                r#"{{{spline_field}"nodes":[{{"position":[0,0,0]}},{{"position":[100,0,0]}}]}}"#
            ));
            let mid = path(&src, 1, 0.0, &mut make_rng(3)).expect("single sample");
            assert!((mid[0][0] - 50.0).abs() < 1e-9 && mid[0][1] == 0.0 && mid[0][2] == 0.0);
            let four = path(&src, 4, 0.0, &mut make_rng(3)).expect("four even samples");
            let expected = [12.5, 37.5, 62.5, 87.5];
            for (pt, want_x) in four.iter().zip(expected) {
                assert!((pt[0] - want_x).abs() < 1e-9, "got {}, want {want_x}", pt[0]);
            }
        }
    }

    #[test]
    fn count_bounds_and_degenerate_paths_handled_without_panics() {
        let valid_reg = parse(
            r#"{"name":"r","type":"box","center":[0,0,0],"size":[10,10,10]}"#,
        );
        assert!(region(&valid_reg, 0, &mut make_rng(1)).unwrap().is_empty());
        assert_eq!(region(&valid_reg, MAX_COUNT, &mut make_rng(1)).unwrap().len(), MAX_COUNT);
        assert!(region(&valid_reg, MAX_COUNT + 1, &mut make_rng(1)).is_err());

        // Single-node path and all-coincident multi-node path produce bounded finite points.
        let one_node = parse(r#"{"name":"one","spline":"Hermite","nodes":[{"position":[12,-4,8]}]}"#);
        let pts1 = path(&one_node, 16, 10.0, &mut make_rng(5)).expect("single node path");
        assert_eq!(pts1.len(), 16);
        for p in pts1 {
            assert!(dist3(p, [12.0, -4.0, 8.0]) <= 10.0 + 1e-12);
        }

        // Duplicate consecutive nodes must not bulge backwards or divide by zero.
        let dup_nodes = parse(
            r#"{"name":"dup","spline":"Catmull-Rom","nodes":[{"position":[0,0,0]},{"position":[0,0,0]},{"position":[100,0,0]}]}"#,
        );
        let pts_dup = path(&dup_nodes, 20, 0.0, &mut make_rng(6)).expect("dup nodes");
        for p in pts_dup {
            assert!(p[0] >= -1e-9 && p[0] <= 100.0 + 1e-9, "unexpected x={}", p[0]);
            assert!(p[1].abs() <= 1e-9 && p[2].abs() <= 1e-9);
        }

        assert!(path(&dup_nodes, 0, 10.0, &mut make_rng(1)).unwrap().is_empty());
        assert_eq!(path(&dup_nodes, MAX_COUNT, 10.0, &mut make_rng(1)).unwrap().len(), MAX_COUNT);
        assert!(path(&dup_nodes, MAX_COUNT + 1, 10.0, &mut make_rng(1)).is_err());
    }

    #[test]
    fn malformed_inputs_and_bad_random_return_errors_or_clamp_safely() {
        let mut rng = make_rng(13);

        // Malformed regions.
        let bad_regions = [
            "null",
            "[]",
            r#"{"type":"pyramid","center":[0,0,0],"size":[1,1,1]}"#,
            r#"{"type":"box","size":[1,1,1]}"#,
            r#"{"type":"box","center":[0,0,0],"size":[-1,1,1]}"#,
            r#"{"type":"box","center":[0,0,0],"size":[1,1]}"#,
            r#"{"type":"box","center":[0,0,0],"size":["big",1,1]}"#,
            r#"{"type":"box","matrix":[0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,1],"size":[1,1,1]}"#,
            r#"{"type":"box","matrix":[1,0,0,0, 1,0,0,0, 0,0,1,0, 0,0,0,1],"size":[1,1,1]}"#,
            r#"{"type":"box","matrix":[1,0,0,0],"size":[1,1,1]}"#,
            r#"{"type":"box","center":[1,2],"size":[1,1,1]}"#,
        ];
        for raw in bad_regions {
            let v = parse(raw);
            assert!(region(&v, 4, &mut rng).is_err(), "expected error for region: {raw}");
            assert!(region(&v, 0, &mut rng).is_err(), "expected validation even when count == 0: {raw}");
        }

        // Malformed paths.
        let bad_paths = [
            "null",
            r#"{"spline":"Hermite"}"#,
            r#"{"spline":"Hermite","nodes":[]}"#,
            r#"{"spline":"Bogus","nodes":[{"position":[0,0,0]}]}"#,
            r#"{"spline":42,"nodes":[{"position":[0,0,0]}]}"#,
            r#"{"spline":"Linear","nodes":[123]}"#,
            r#"{"spline":"Linear","nodes":[{"position":[0,0]}]}"#,
            r#"{"spline":"Linear","nodes":[{"position":["x",0,0]}]}"#,
        ];
        for raw in bad_paths {
            let v = parse(raw);
            assert!(path(&v, 4, 10.0, &mut rng).is_err(), "expected error for path: {raw}");
            assert!(path(&v, 0, 10.0, &mut rng).is_err(), "expected validation even when count == 0: {raw}");
        }

        let valid_path = parse(
            r#"{"spline":"Linear","nodes":[{"position":[0,0,0]},{"position":[10,0,0]}]}"#,
        );
        assert!(path(&valid_path, 4, -1.0, &mut rng).is_err());
        assert!(path(&valid_path, 4, f64::NAN, &mut rng).is_err());
        assert!(path(&valid_path, 4, f64::INFINITY, &mut rng).is_err());

        // Over-cap node array rejected.
        let too_many_nodes = format!(
            r#"{{"spline":"Linear","nodes":[{}]}}"#,
            vec![r#"{"position":[0,0,0]}"#; MAX_PATH_NODES + 1].join(",")
        );
        assert!(path(&parse(&too_many_nodes), 4, 5.0, &mut rng).is_err());

        // Overflowing coordinates return clean errors rather than non-finite outputs.
        let overflow_reg = parse(r#"{"type":"box","center":[1e308,0,0],"size":[1e308,1,1]}"#);
        assert!(region(&overflow_reg, 4, &mut || 0.99).is_err());
        let overflow_path = parse(
            r#"{"spline":"Hermite","nodes":[{"position":[-1e308,0,0]},{"position":[1e308,0,0]}]}"#,
        );
        assert!(path(&overflow_path, 4, 1.0, &mut rng).is_err());

        // Non-finite random samples rejected cleanly.
        let valid_reg = parse(r#"{"type":"box","center":[0,0,0],"size":[10,10,10]}"#);
        assert!(region(&valid_reg, 2, &mut || f64::NAN).is_err());
        assert!(region(&valid_reg, 2, &mut || f64::INFINITY).is_err());
        assert!(path(&valid_path, 2, 5.0, &mut || f64::NEG_INFINITY).is_err());

        // Out-of-range finite random samples clamp safely inside authored bounds.
        let clamped_hi = region(&valid_reg, 4, &mut || 5.0).expect("clamped hi");
        for p in clamped_hi {
            assert!(p[0] <= 10.0 && p[1] <= 10.0 && p[2] <= 10.0);
        }
        let clamped_lo = region(&valid_reg, 4, &mut || -2.0).expect("clamped lo");
        for p in clamped_lo {
            assert_eq!(p, [-10.0, -10.0, -10.0]);
        }
        let clamped_path = path(&valid_path, 4, 5.0, &mut || 1.5).expect("clamped path");
        for (i, p) in clamped_path.iter().enumerate() {
            let base_x = 10.0 * (i as f64 + 0.5) / 4.0;
            assert!(dist3(*p, [base_x, 0.0, 0.0]) <= 5.0);
        }
    }
}
