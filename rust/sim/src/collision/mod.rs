//! The collision world's ray casts: the
//! first hit along a ray through a three-mesh-bvh tree, through the terrain's
//! grid of triangles, and through the world's bodies, for `cast`,
//! `castMoving` and `ground`.

// three.js tests for NaN as it writes them (`x !== x`), kept so.
#![allow(clippy::eq_op)]

use std::ptr::addr_of_mut;

pub(crate) mod native;
pub mod spheres;
pub mod broad;
pub mod build;
pub mod install;

/// The f64 slots calls exchange: 0-2 ray origin, 3-5 direction, 6 far,
/// 7 Math.hypot(direction.x, direction.z), 8 near; 10 hit distance,
/// 11-13 point, 14-16 normal; 20-57 a body's bounds, matrix and inverse
/// (`body_set`); 0-6 a grid's numbers (`grid_new`).
pub(crate) const IO_LEN: usize = 64;

/// A cast's candidate bodies (`world_candidates`): their places in the
/// world's order, and whether each is enabled, which JavaScript writes
/// before the cast itself (`world_cast`). The facade's owner keeps these
/// banks inline, so their addresses stay fixed for the instance.
pub const MAX_BODIES: usize = 1 << 16;

/// Return codes of the world casts.
pub const MISS: i32 = -2;
pub const TERRAIN: i32 = -3;
pub const STATIC: i32 = -1;

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub ox: f64, pub oy: f64, pub oz: f64,
    pub dx: f64, pub dy: f64, pub dz: f64,
}

/// 1 / direction, as three-mesh-bvh's intersectRay and three's
/// intersectBox compute it at every box (the same division, made once).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Inverse { x: f64, y: f64, z: f64 }

#[inline(always)]
pub(crate) fn inverse(ray: &Ray) -> Inverse {
    Inverse { x: 1.0 / ray.dx, y: 1.0 / ray.dy, z: 1.0 / ray.dz }
}

/// A hit: three-mesh-bvh's { distance, point, face.normal }, or the grid's
/// { distance, point, normal }.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub distance: f64,
    pub px: f64, pub py: f64, pub pz: f64,
    pub nx: f64, pub ny: f64, pub nz: f64,
}

/// A tree's or grid's triangle corners, x y z each: f32 when JavaScript
/// holds them in a Float32Array (each read widened to f64, exactly as
/// JavaScript reads them), else f64.
pub enum Corners { F32(Vec<f32>), F64(Vec<f64>) }

pub trait Corner {
    fn corner(&self, i: usize) -> [f64; 3];
}

impl Corner for [f32] {
    #[inline(always)]
    fn corner(&self, i: usize) -> [f64; 3] {
        let o = i * 3;
        [self[o] as f64, self[o + 1] as f64, self[o + 2] as f64]
    }
}

impl Corner for [f64] {
    #[inline(always)]
    fn corner(&self, i: usize) -> [f64; 3] {
        let o = i * 3;
        [self[o], self[o + 1], self[o + 2]]
    }
}

pub struct Tree {
    pub roots: Vec<Vec<u32>>,
    pub positions: usize,
    pub index: Vec<u32>,
    pub indexed: bool,
    pub indirect: Vec<u32>,
    /// Each triangle's polygon number, for a body's tree (`tree_polygons`;
    /// spheres.rs); empty until set.
    pub polygons: Vec<u32>,
    /// Per-triangle collision masks (`bfe_content::collision::mask`); empty
    /// means every triangle matches every query (2004 maps and unmasked trees).
    pub masks: Vec<u8>,
}

/// Whether triangle `tri` of `t` is solid to a query with `category`
/// (`bfe_content::collision::mask`, or `ALL` / `0` for an unfiltered query).
#[inline(always)]
pub(crate) fn tree_mask_matches(t: &Tree, tri: usize, category: u8) -> bool {
    category == bfe_content::collision::mask::ALL
        || t.masks.get(tri).copied().is_none_or(|m| bfe_content::collision::mask::matches(m, category))
}

pub struct Grid {
    pub positions: usize,
    pub index: Vec<u32>,
    pub cells: Vec<u32>,
    pub start: Vec<u32>,
    pub stamp: Vec<u32>,
    pub serial: u32,
    pub min_x: f64, pub min_z: f64, pub max_x: f64, pub max_z: f64,
    pub size: f64, pub nx: f64, pub nz: f64,
}

pub struct Body {
    pub tree: usize,
    pub moving: bool,
    /// A world-animated prop (a moving body that is not a vehicle's hull):
    /// vehicles ride and are pushed out of it as out of any building.
    pub prop: bool,
    /// A world-animated prop whose mesh is a closed, outward-oriented shell
    /// (zero boundary edges and positive signed volume after placement): its
    /// faces push penetrated bodies outward and its interior is well-defined.
    pub prop_closed: bool,
    /// What its polygon numbers are offset by (body.offset).
    pub offset: f64,
    /// Box3: min x, y, z, max x, y, z.
    pub bounds: [f64; 6],
    /// Matrix4.elements (column-major), and its inverse.
    pub matrix: [f64; 16],
    pub inverse: [f64; 16],
}

pub struct World {
    pub tree: usize,
    pub terrain: Option<usize>,
    pub grid: Option<usize>,
    /// The world's bodies in its list's order, by slot.
    pub order: Vec<u32>,
    /// Cold geometry reservations. These bodies do not participate in queries
    /// until their original spawn slot appends them to the active order.
    pub prepared: Vec<u32>,
    /// Bumped whenever `order` is set (gather caches keep their bodies until
    /// it changes, as collision.js's do with bodiesVersion).
    pub version: u64,
    /// The buildings as a fixed set for gathers (spheres.rs), once set.
    pub statics: Option<usize>,
    /// Its fixed bodies by place, for the casts (broad.rs).
    pub broad: broad::Broad,
}

#[derive(Default)]
pub struct State {
    pub positions: Vec<Corners>,
    pub trees: Vec<Tree>,
    pub grids: Vec<Grid>,
    pub bodies: Vec<Body>,
    pub worlds: Vec<World>,
    /// Fixed sets of triangles for gathers (spheres.rs).
    pub sets: Vec<spheres::FixedSet>,
    /// Bumped whenever a fixed body is made or placed (broad.rs).
    pub fixed_version: u64,
}

/// Collision geometry and query scratch have one lifetime. Owned calls split
/// these fields explicitly and never invoke the host while they are borrowed.
pub struct CollisionOwner {
    pub state: State,
    pub(crate) io: [f64; IO_LEN],
    pub(crate) candidates: [u32; MAX_BODIES],
    pub(crate) enabled: [u8; MAX_BODIES],
    pub(crate) gathers: spheres::Gathers,
    /// Sorted scripted asteroid kernels. Space is detached during blast queries.
    pub(crate) blast_asteroids: Vec<u32>,
    native_cache_worlds: Vec<Option<u32>>,
}
impl CollisionOwner {
    pub fn io_mut(&mut self) -> &mut [f64; IO_LEN] { &mut self.io }
    pub fn enabled_mut(&mut self) -> &mut [u8; MAX_BODIES] { &mut self.enabled }
    pub fn candidates_mut(&mut self) -> &mut [u32; MAX_BODIES] { &mut self.candidates }
    pub const fn new() -> Self {
        Self { state: State { positions: Vec::new(), trees: Vec::new(), grids: Vec::new(), bodies: Vec::new(), worlds: Vec::new(), sets: Vec::new(), fixed_version: 0 },
            io: [0.; IO_LEN], candidates: [0; MAX_BODIES], enabled: [0; MAX_BODIES], gathers: spheres::Gathers::new(),
            blast_asteroids: Vec::new(), native_cache_worlds: Vec::new() }
    }
}
impl Default for CollisionOwner { fn default() -> Self { Self::new() } }

// Field projections keep service loans
// disjoint: a geometry loan must not also borrow the gather cache bank.
// SAFETY: these field loans are instance-local; callers do not retain
// an overlapping geometry or owner loan across a callback.
fn owner() -> &'static mut CollisionOwner { unsafe { &mut *addr_of_mut!(crate::abi::cold().collision) } }
// SAFETY: legacy callers borrow only geometry and release it before reentry.
pub fn state() -> &'static mut State { unsafe { &mut *addr_of_mut!(crate::abi::cold().collision.state) } }

/// Math.min(a, b): NaN if either is, and -0 below +0.
#[inline(always)]
pub fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { return f64::NAN; }
    if a < b { a } else if b < a { b } else if a == 0.0 && a.is_sign_negative() { a } else { b }
}

/// Math.max(a, b): NaN if either is, and +0 above -0.
#[inline(always)]
pub fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { return f64::NAN; }
    if a > b { a } else if b > a { b } else if a == 0.0 && a.is_sign_positive() { a } else { b }
}

/// Vector3.dot: x * x' + y * y' + z * z', left to right.
#[inline(always)]
pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Vector3.crossVectors(a, b).
#[inline(always)]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

#[inline(always)]
pub fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Ray.intersectTriangle(a, b, c, backfaceCulling, target): the point, or None.
#[inline(always)]
pub fn intersect_triangle(ray: &Ray, a: [f64; 3], b: [f64; 3], c: [f64; 3], backface_culling: bool) -> Option<[f64; 3]> {
    let d = [ray.dx, ray.dy, ray.dz];
    let edge1 = sub(b, a);
    let edge2 = sub(c, a);
    let normal = cross(edge1, edge2);
    let mut ddn = dot(d, normal);
    let sign;
    if ddn > 0.0 {
        if backface_culling { return None; }
        sign = 1.0;
    } else if ddn < 0.0 {
        sign = -1.0;
        ddn = -ddn;
    } else {
        return None;
    }
    let diff = sub([ray.ox, ray.oy, ray.oz], a);
    let ddqxe2 = sign * dot(d, cross(diff, edge2));
    if ddqxe2 < 0.0 { return None; }
    let dde1xq = sign * dot(d, cross(edge1, diff));
    if dde1xq < 0.0 { return None; }
    if ddqxe2 + dde1xq > ddn { return None; }
    let qdn = -sign * dot(diff, normal);
    if qdn < 0.0 { return None; }
    Some(at(ray, qdn / ddn))
}

/// Ray.at(t): origin + direction * t, as addScaledVector does it.
#[inline(always)]
fn at(ray: &Ray, t: f64) -> [f64; 3] {
    [ray.ox + ray.dx * t, ray.oy + ray.dy * t, ray.oz + ray.dz * t]
}

/// Vector3.distanceTo.
#[inline(always)]
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Triangle.getNormal(a, b, c, target).
#[inline(always)]
pub fn triangle_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let t = cross(sub(c, b), sub(a, b));
    let length_sq = t[0] * t[0] + t[1] * t[1] + t[2] * t[2];
    if length_sq > 0.0 {
        let s = 1.0 / length_sq.sqrt();
        return [t[0] * s, t[1] * s, t[2] * s];
    }
    [0.0, 0.0, 0.0]
}

#[inline(always)]
pub(crate) fn f32_at(words: &[u32], i: usize) -> f64 {
    f32::from_bits(words[i]) as f64
}

/// three-mesh-bvh's intersectRay: whether the ray meets a node's bounds
/// between near and far.
#[inline(always)]
fn intersect_node(words: &[u32], node: usize, ray: &Ray, inv: &Inverse, near: f64, far: f64) -> bool {
    let (mut tmin, mut tmax);
    let (invdirx, invdiry, invdirz) = (inv.x, inv.y, inv.z);
    let (ox, oy, oz) = (ray.ox, ray.oy, ray.oz);
    let minx = f32_at(words, node);
    let maxx = f32_at(words, node + 3);
    let miny = f32_at(words, node + 1);
    let maxy = f32_at(words, node + 4);
    let minz = f32_at(words, node + 2);
    let maxz = f32_at(words, node + 5);
    if invdirx >= 0.0 {
        tmin = (minx - ox) * invdirx;
        tmax = (maxx - ox) * invdirx;
    } else {
        tmin = (maxx - ox) * invdirx;
        tmax = (minx - ox) * invdirx;
    }
    let (tymin, tymax);
    if invdiry >= 0.0 {
        tymin = (miny - oy) * invdiry;
        tymax = (maxy - oy) * invdiry;
    } else {
        tymin = (maxy - oy) * invdiry;
        tymax = (miny - oy) * invdiry;
    }
    if (tmin > tymax) || (tymin > tmax) { return false; }
    if tymin > tmin || tmin.is_nan() { tmin = tymin; }
    if tymax < tmax || tmax.is_nan() { tmax = tymax; }
    let (tzmin, tzmax);
    if invdirz >= 0.0 {
        tzmin = (minz - oz) * invdirz;
        tzmax = (maxz - oz) * invdirz;
    } else {
        tzmin = (maxz - oz) * invdirz;
        tzmax = (minz - oz) * invdirz;
    }
    if (tmin > tzmax) || (tzmin > tmax) { return false; }
    if tzmin > tmin || tmin != tmin { tmin = tzmin; }
    if tzmax < tmax || tmax != tmax { tmax = tzmax; }
    tmin <= far && tmax >= near
}

/// three's Ray.intersectsBox(box): Ray.intersectBox(box) !== null.
#[inline(always)]
pub(crate) fn intersects_box(ray: &Ray, inv: &Inverse, b: &[f64; 6]) -> bool {
    let (mut tmin, mut tmax);
    let (invdirx, invdiry, invdirz) = (inv.x, inv.y, inv.z);
    if invdirx >= 0.0 {
        tmin = (b[0] - ray.ox) * invdirx;
        tmax = (b[3] - ray.ox) * invdirx;
    } else {
        tmin = (b[3] - ray.ox) * invdirx;
        tmax = (b[0] - ray.ox) * invdirx;
    }
    let (tymin, tymax);
    if invdiry >= 0.0 {
        tymin = (b[1] - ray.oy) * invdiry;
        tymax = (b[4] - ray.oy) * invdiry;
    } else {
        tymin = (b[4] - ray.oy) * invdiry;
        tymax = (b[1] - ray.oy) * invdiry;
    }
    if (tmin > tymax) || (tymin > tmax) { return false; }
    if tymin > tmin || tmin.is_nan() { tmin = tymin; }
    if tymax < tmax || tmax.is_nan() { tmax = tymax; }
    let (tzmin, tzmax);
    if invdirz >= 0.0 {
        tzmin = (b[2] - ray.oz) * invdirz;
        tzmax = (b[5] - ray.oz) * invdirz;
    } else {
        tzmin = (b[5] - ray.oz) * invdirz;
        tzmax = (b[2] - ray.oz) * invdirz;
    }
    if (tmin > tzmax) || (tzmin > tmax) { return false; }
    if tzmin > tmin || tmin != tmin { tmin = tzmin; }
    if tzmax < tmax || tmax != tmax { tmax = tzmax; }
    let _ = tmin;
    !(tmax < 0.0)
}

/// Vector3.applyMatrix4(m).
#[inline(always)]
pub fn apply_matrix4(e: &[f64; 16], v: [f64; 3]) -> [f64; 3] {
    let (x, y, z) = (v[0], v[1], v[2]);
    let w = 1.0 / (e[3] * x + e[7] * y + e[11] * z + e[15]);
    [
        (e[0] * x + e[4] * y + e[8] * z + e[12]) * w,
        (e[1] * x + e[5] * y + e[9] * z + e[13]) * w,
        (e[2] * x + e[6] * y + e[10] * z + e[14]) * w,
    ]
}

/// Vector3.transformDirection(m): the rotated direction, normalized
/// (divideScalar(length() || 1), a multiplication by the reciprocal).
#[inline(always)]
pub fn transform_direction(e: &[f64; 16], v: [f64; 3]) -> [f64; 3] {
    let (x, y, z) = (v[0], v[1], v[2]);
    let t = [e[0] * x + e[4] * y + e[8] * z, e[1] * x + e[5] * y + e[9] * z, e[2] * x + e[6] * y + e[10] * z];
    let length = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
    let s = 1.0 / if length == 0.0 || length.is_nan() { 1.0 } else { length };
    [t[0] * s, t[1] * s, t[2] * s]
}

/// True when the indexed triangle mesh is a closed, outward-oriented shell
/// (every quantized 1 mm directed edge is cancelled by its opposite and the
/// signed volume is strictly positive). Pure integer/f64, deterministic.
pub fn mesh_is_closed_outward(positions: &[f32], indices: &[u32]) -> bool {
    let tris = indices.len() / 3;
    if tris < 4 || positions.len() < 9 {
        return false;
    }
    let vert_count = positions.len() / 3;
    let quant = |vi: usize| -> Option<([f64; 3], [i32; 3])> {
        if vi >= vert_count {
            return None;
        }
        let p = [
            f64::from(positions[vi * 3]),
            f64::from(positions[vi * 3 + 1]),
            f64::from(positions[vi * 3 + 2]),
        ];
        if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
            return None;
        }
        let q = [
            v8math::floor(p[0] * 1000.0 + 0.5) as i32,
            v8math::floor(p[1] * 1000.0 + 0.5) as i32,
            v8math::floor(p[2] * 1000.0 + 0.5) as i32,
        ];
        Some((p, q))
    };
    let mut edges: Vec<([i32; 3], [i32; 3], i8)> = Vec::with_capacity(tris * 3);
    let mut vol6 = 0.0;
    for t in 0..tris {
        let (Some((pa, qa)), Some((pb, qb)), Some((pc, qc))) = (
            quant(indices[t * 3] as usize),
            quant(indices[t * 3 + 1] as usize),
            quant(indices[t * 3 + 2] as usize),
        ) else {
            return false;
        };
        let cx = pb[1] * pc[2] - pb[2] * pc[1];
        let cy = pb[2] * pc[0] - pb[0] * pc[2];
        let cz = pb[0] * pc[1] - pb[1] * pc[0];
        vol6 += pa[0] * cx + pa[1] * cy + pa[2] * cz;
        if qa == qb || qb == qc || qc == qa {
            continue;
        }
        for (u, v) in [(qa, qb), (qb, qc), (qc, qa)] {
            if u < v {
                edges.push((u, v, 1));
            } else {
                edges.push((v, u, -1));
            }
        }
    }
    if edges.is_empty() || vol6 <= 1e-6 || !vol6.is_finite() {
        return false;
    }
    edges.sort_unstable();
    let mut i = 0;
    while i < edges.len() {
        let key = (edges[i].0, edges[i].1);
        let mut sum: i32 = 0;
        while i < edges.len() && edges[i].0 == key.0 && edges[i].1 == key.1 {
            sum += i32::from(edges[i].2);
            i += 1;
        }
        if sum != 0 {
            return false;
        }
    }
    true
}

/// three-mesh-bvh's intersectTri (via checkBufferGeometryIntersection), for
/// a double-sided cast: the hit with its face normal, or None.
#[inline(always)]
fn triangle_hit<P: Corner + ?Sized>(tree: &Tree, p: &P, ray: &Ray, tri: usize, near: f64, far: f64) -> Option<Hit> {
    let o = tri * 3;
    let (a, b, c) = if tree.indexed {
        (tree.index[o] as usize, tree.index[o + 1] as usize, tree.index[o + 2] as usize)
    } else {
        (o, o + 1, o + 2)
    };
    let va = p.corner(a);
    let vb = p.corner(b);
    let vc = p.corner(c);
    let point = intersect_triangle(ray, va, vb, vc, false)?;
    let d = distance([ray.ox, ray.oy, ray.oz], point);
    if d < near || d > far { return None; }
    let n = triangle_normal(va, vb, vc);
    Some(Hit { distance: d, px: point[0], py: point[1], pz: point[2], nx: n[0], ny: n[1], nz: n[2] })
}

/// three-mesh-bvh's _raycastFirst (indirect) from one node.
#[allow(clippy::too_many_arguments)]
fn raycast_node<P: Corner + ?Sized>(tree: &Tree, p: &P, words: &[u32], node: usize, ray: &Ray, inv: &Inverse, near: f64, far: f64, category: u8) -> Option<Hit> {
    let w7 = words[node + 7];
    if (w7 >> 16) == 0xffff {
        // intersectClosestTri_indirect
        let offset = words[node + 6] as usize;
        let count = (w7 & 0xffff) as usize;
        let mut dist = f64::INFINITY;
        let mut res = None;
        for i in offset..offset + count {
            let tri = tree.indirect[i] as usize;
            if !tree_mask_matches(tree, tri, category) { continue; }
            if let Some(hit) = triangle_hit(tree, p, ray, tri, near, far) {
                if hit.distance < dist {
                    dist = hit.distance;
                    res = Some(hit);
                }
            }
        }
        return res;
    }
    let split = w7 as usize;
    let ray_dir = match split { 0 => ray.dx, 1 => ray.dy, 2 => ray.dz, _ => f64::NAN };
    let left_to_right = ray_dir >= 0.0;
    let (c1, c2) = if left_to_right { (node + 8, words[node + 6] as usize) } else { (words[node + 6] as usize, node + 8) };
    let c1_result = if intersect_node(words, c1, ray, inv, near, far) { raycast_node(tree, p, words, c1, ray, inv, near, far, category) } else { None };
    if let Some(hit) = c1_result {
        if split < 3 {
            let point = [hit.px, hit.py, hit.pz][split];
            let outside = if left_to_right { point <= f32_at(words, c2 + split) } else { point >= f32_at(words, c2 + split + 3) };
            if outside { return c1_result; }
        }
    }
    let c2_result = if intersect_node(words, c2, ray, inv, near, far) { raycast_node(tree, p, words, c2, ray, inv, near, far, category) } else { None };
    match (c1_result, c2_result) {
        (Some(a), Some(b)) => Some(if a.distance <= b.distance { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// MeshBVH.raycastFirst(ray, DoubleSide, near, far).
pub fn tree_raycast(s: &State, tree: usize, ray: &Ray, near: f64, far: f64) -> Option<Hit> {
    tree_raycast_masked(s, tree, ray, near, far, bfe_content::collision::mask::ALL)
}

/// MeshBVH.raycastFirst filtered to triangles matching `category` (0 = all).
pub fn tree_raycast_masked(s: &State, tree: usize, ray: &Ray, near: f64, far: f64, category: u8) -> Option<Hit> {
    let t = &s.trees[tree];
    match &s.positions[t.positions] {
        Corners::F32(p) => roots_raycast(t, p.as_slice(), ray, near, far, category),
        Corners::F64(p) => roots_raycast(t, p.as_slice(), ray, near, far, category),
    }
}

fn roots_raycast<P: Corner + ?Sized>(t: &Tree, p: &P, ray: &Ray, near: f64, far: f64, category: u8) -> Option<Hit> {
    let mut closest: Option<Hit> = None;
    let inv = inverse(ray);
    for words in &t.roots {
        if let Some(hit) = raycast_node(t, p, words, 0, ray, &inv, near, far, category) {
            if closest.map_or(true, |c| hit.distance < c.distance) { closest = Some(hit); }
        }
    }
    closest
}

/// TriangleGrid.testCell.
#[inline(always)]
fn grid_cell<P: Corner + ?Sized>(g: &mut Grid, p: &P, ray: &Ray, cell: usize, far: f64, mut best: f64, hit: &mut Hit) -> f64 {
    let serial = g.serial;
    let (begin, end) = (g.start[cell] as usize, g.start[cell + 1] as usize);
    for i in begin..end {
        let t = g.cells[i] as usize;
        if g.stamp[t] == serial { continue; }
        g.stamp[t] = serial;
        let o = t * 3;
        let a = p.corner(g.index[o] as usize);
        let b = p.corner(g.index[o + 1] as usize);
        let c = p.corner(g.index[o + 2] as usize);
        let Some(point) = intersect_triangle(ray, a, b, c, false) else { continue };
        let d = distance([ray.ox, ray.oy, ray.oz], point);
        if d > far || !(d < best) { continue; }
        best = d;
        let n = triangle_normal(a, b, c);
        *hit = Hit { distance: d, px: point[0], py: point[1], pz: point[2], nx: n[0], ny: n[1], nz: n[2] };
    }
    best
}

/// TriangleGrid.raycastFirst(ray, far).
pub fn grid_raycast(s: &mut State, grid: usize, ray: &Ray, far: f64) -> Option<Hit> {
    let State { grids, positions, .. } = s;
    let g = &mut grids[grid];
    match &positions[g.positions] {
        Corners::F32(p) => grid_walk(g, p.as_slice(), ray, far),
        Corners::F64(p) => grid_walk(g, p.as_slice(), ray, far),
    }
}

fn grid_walk<P: Corner + ?Sized>(g: &mut Grid, p: &P, ray: &Ray, far: f64) -> Option<Hit> {
    let (o, d, size) = ([ray.ox, ray.oy, ray.oz], [ray.dx, ray.dy, ray.dz], g.size);
    let mut t0 = 0.0;
    let mut t1 = f64::INFINITY;
    if d[0].abs() < 1e-12 {
        if o[0] < g.min_x || o[0] >= g.max_x { return None; }
    } else {
        let a = (g.min_x - o[0]) / d[0];
        let b = (g.max_x - o[0]) / d[0];
        t0 = js_max(t0, js_min(a, b));
        t1 = js_min(t1, js_max(a, b));
    }
    if d[2].abs() < 1e-12 {
        if o[2] < g.min_z || o[2] >= g.max_z { return None; }
    } else {
        let a = (g.min_z - o[2]) / d[2];
        let b = (g.max_z - o[2]) / d[2];
        t0 = js_max(t0, js_min(a, b));
        t1 = js_min(t1, js_max(a, b));
    }
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length == 0.0 { return None; }
    t1 = js_min(t1, far / length);
    if !(t0 <= t1) { return None; }
    // nextSerial
    g.serial = g.serial.wrapping_add(1);
    if g.serial == 0xffff_ffff {
        g.stamp.iter_mut().for_each(|v| *v = 0);
        g.serial = 1;
    }
    let mut x = js_min(g.nx - 1.0, js_max(0.0, ((o[0] + d[0] * t0 - g.min_x) / size).floor()));
    let mut z = js_min(g.nz - 1.0, js_max(0.0, ((o[2] + d[2] * t0 - g.min_z) / size).floor()));
    // A ray JavaScript would walk forever (NaN cells): never cast; no hit.
    if x.is_nan() || z.is_nan() { return None; }
    let step_x = if d[0] > 0.0 { 1.0 } else { -1.0 };
    let step_z = if d[2] > 0.0 { 1.0 } else { -1.0 };
    let mut next_x = if d[0].abs() < 1e-12 { f64::INFINITY } else { (g.min_x + (x + if step_x > 0.0 { 1.0 } else { 0.0 }) * size - o[0]) / d[0] };
    let mut next_z = if d[2].abs() < 1e-12 { f64::INFINITY } else { (g.min_z + (z + if step_z > 0.0 { 1.0 } else { 0.0 }) * size - o[2]) / d[2] };
    let delta_x = if d[0].abs() < 1e-12 { f64::INFINITY } else { size / d[0].abs() };
    let delta_z = if d[2].abs() < 1e-12 { f64::INFINITY } else { size / d[2].abs() };
    let mut best = f64::INFINITY;
    let mut hit = Hit { distance: 0.0, px: 0.0, py: 0.0, pz: 0.0, nx: 0.0, ny: 0.0, nz: 0.0 };
    loop {
        best = grid_cell(g, p, ray, (z * g.nx + x) as usize, far, best, &mut hit);
        let exit = js_min(next_x, next_z);
        if best <= exit * length || exit >= t1 { break; }
        if next_x < next_z {
            x += step_x;
            next_x += delta_x;
            if x < 0.0 || x >= g.nx { break; }
        } else {
            z += step_z;
            next_z += delta_z;
            if z < 0.0 || z >= g.nz { break; }
        }
    }
    if best < f64::INFINITY { Some(hit) } else { None }
}

/// CollisionWorld.castTerrain(ray, far): the grid for rays crossing few of
/// its cells, the terrain's tree for long ones.
fn cast_terrain(s: &mut State, world: usize, ray: &Ray, far: f64, hypot_xz: f64) -> Option<Hit> {
    let (grid, terrain) = (s.worlds[world].grid?, s.worlds[world].terrain);
    let length = (ray.dx * ray.dx + ray.dy * ray.dy + ray.dz * ray.dz).sqrt();
    if far * hypot_xz / length <= s.grids[grid].size * 12.0 { return grid_raycast(s, grid, ray, far); }
    tree_raycast(s, terrain?, ray, 0.0, far)
}

/// Ray.copy(ray).applyMatrix4(m).
#[inline(always)]
fn transform_ray(ray: &Ray, e: &[f64; 16]) -> Ray {
    let o = apply_matrix4(e, [ray.ox, ray.oy, ray.oz]);
    let d = transform_direction(e, [ray.dx, ray.dy, ray.dz]);
    Ray { ox: o[0], oy: o[1], oz: o[2], dx: d[0], dy: d[1], dz: d[2] }
}

/// heroes.meleeStrike casts each target's own BVH with near zero and far two.
/// The moving body's inverse normalizes direction just like Ray.applyMatrix4;
/// its returned distance remains local, matching the original melee loop.
pub fn body_raycast(s: &State, slot: usize, ray: &Ray, far: f64) -> Option<Hit> {
    let body = &s.bodies[slot];
    let local = if body.moving { transform_ray(ray, &body.inverse) } else { *ray };
    tree_raycast(s, body.tree, &local, 0.0, far)
}

/// The world's bodies a cast must try, in its order: those not ignored, not
/// left out (a moving one in a static-only cast; a fixed one in castMoving's)
/// and whose bounds the ray meets. Each one's place in the order goes in
/// CANDIDATES; JavaScript then says which are enabled. Every test of the
/// JavaScript's body loop reads and changes nothing, so making them in two
/// passes gives the same bodies in the same order.
/// The same ordered candidates in caller-owned storage.
pub fn world_candidates_into(s: &State, world: usize, ray: &Ray, ignore: i64, static_only: bool, moving_only: bool, out: &mut [u32]) -> usize {
    walk_candidates(s, world, ray, u32::try_from(ignore).ok(), static_only, moving_only, None, out)
}

// A long segment or a moving-only cast bypasses the fixed grid. Keep the same
// moving-prop distance test as the grid walk even when we do a linear scan.
#[allow(clippy::too_many_arguments)]
fn walk_candidates(
    s: &State, world: usize, ray: &Ray, ignore: Option<u32>,
    static_only: bool, moving_only: bool, segment: Option<&[f64; 6]>, out: &mut [u32],
) -> usize {
    let w = &s.worlds[world];
    let inv = inverse(ray);
    let mut count = 0;
    for (i, &slot) in w.order.iter().enumerate() {
        let body = &s.bodies[slot as usize];
        if (moving_only && !body.moving) || Some(slot) == ignore || (static_only && body.moving) { continue; }
        if body.moving && body.prop && segment.is_some_and(|seg| broad::clear_of_segment(&body.bounds, seg)) { continue; }
        if !intersects_box(ray, &inv, &body.bounds) { continue; }
        out[count] = i as u32;
        count += 1;
    }
    count
}

/// CollisionWorld.cast over the first `count` candidates: the code (MISS,
/// TERRAIN, STATIC or the body's slot) and the hit, its normal facing back
/// along the ray.
/// Cast using explicit candidate places and their enabled flags.
pub fn world_cast_ray_in(s: &mut State, world: usize, ray: &Ray, far: f64, hypot_xz: f64, candidates: &[u32], enabled: &[u8]) -> (i32, Hit) {
    world_cast_ray_masked(s, world, ray, far, hypot_xz, candidates, enabled, bfe_content::collision::mask::ALL)
}

/// Cast using explicit candidate places, filtered to triangles matching `category`.
#[allow(clippy::too_many_arguments)]
pub fn world_cast_ray_masked(s: &mut State, world: usize, ray: &Ray, far: f64, hypot_xz: f64, candidates: &[u32], enabled: &[u8], category: u8) -> (i32, Hit) {
    let (mut code, hit) = world_cast_fixed_ray_masked(s, world, ray, far, candidates, enabled, category);
    let low = cast_terrain(s, world, ray, hit.map_or(far, |h| h.distance), hypot_xz);
    let terrain = matches!((low, hit), (Some(l), Some(h)) if l.distance < h.distance) || (low.is_some() && hit.is_none());
    let mut out = if terrain {
        code = TERRAIN;
        low.unwrap()
    } else {
        match hit { Some(h) => h, None => return (MISS, Hit { distance: 0.0, px: 0.0, py: 0.0, pz: 0.0, nx: 0.0, ny: 0.0, nz: 0.0 }) }
    };
    if dot([out.nx, out.ny, out.nz], [ray.dx, ray.dy, ray.dz]) > 0.0 {
        out.nx = -out.nx;
        out.ny = -out.ny;
        out.nz = -out.nz;
    }
    (code, out)
}

/// The nearest hit along a ray among the world's meshes and the enabled
/// candidate bodies, without the terrain: its code (STATIC or the body's
/// slot) and the hit as found, its normal not yet turned back along the ray.
pub fn world_cast_fixed_ray_in(s: &State, world: usize, ray: &Ray, far: f64, candidates: &[u32], enabled: &[u8]) -> (i32, Option<Hit>) {
    world_cast_fixed_ray_masked(s, world, ray, far, candidates, enabled, bfe_content::collision::mask::ALL)
}

/// Nearest non-terrain hit along a ray filtered to triangles matching `category`.
pub fn world_cast_fixed_ray_masked(s: &State, world: usize, ray: &Ray, far: f64, candidates: &[u32], enabled: &[u8], category: u8) -> (i32, Option<Hit>) {
    let w = &s.worlds[world];
    let mut hit = tree_raycast_masked(s, w.tree, ray, 0.0, far, category);
    let mut code = STATIC;
    for c in 0..candidates.len() {
        if enabled[c] == 0 { continue; }
        let slot = w.order[candidates[c] as usize];
        let body = &s.bodies[slot as usize];
        let local = if body.moving { transform_ray(ray, &body.inverse) } else { *ray };
        let mut near = tree_raycast_masked(s, body.tree, &local, 0.0, hit.map_or(far, |h| h.distance), category);
        if let (Some(h), true) = (near.as_mut(), body.moving) {
            let p = apply_matrix4(&body.matrix, [h.px, h.py, h.pz]);
            let n = transform_direction(&body.matrix, [h.nx, h.ny, h.nz]);
            (h.px, h.py, h.pz, h.nx, h.ny, h.nz) = (p[0], p[1], p[2], n[0], n[1], n[2]);
        }
        if let Some(n) = near {
            if hit.map_or(true, |h| n.distance < h.distance) {
                hit = Some(n);
                code = slot as i32;
            }
        }
    }
    (code, hit)
}

/// Whether the terrain cuts a blast's line of sight from `from` to `to`, as
/// the 2004 game tests it: the line is halved until its pieces are at most
/// 3 m long, and only each piece's far end is held against the ground under
/// it. It is cut where a piece ends below the ground after the point before
/// it was on or above it, unless that piece went down through a cut in the
/// terrain rather than through the ground. A line that starts on the ground
/// or a little under it and rises is never cut by that ground, and the
/// ground between two sampled points does not count.
pub fn terrain_cuts_sight(s: &mut State, world: usize, from: [f64; 3], to: [f64; 3]) -> bool {
    let Some(grid) = s.worlds[world].grid else { return false };
    let mut above = ground_height(s, grid, from).is_some_and(|h| h <= from[1]);
    sight_walk(s, grid, from, to, &mut above)
}

const SIGHT_PIECE: f64 = 3.0;

fn sight_walk(s: &mut State, grid: usize, from: [f64; 3], to: [f64; 3], above: &mut bool) -> bool {
    let d = sub(to, from);
    let length_sq = dot(d, d);
    if length_sq > SIGHT_PIECE * SIGHT_PIECE {
        let middle = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5, (from[2] + to[2]) * 0.5];
        return sight_walk(s, grid, from, middle, above) || sight_walk(s, grid, middle, to, above);
    }
    // A point with no ground under it is in a cut in the terrain (or off
    // it), which lies under the surface it was cut from.
    let below = ground_height(s, grid, to).is_none_or(|h| h > to[1]);
    if below && *above && piece_meets_ground(s, grid, from, d, length_sq.sqrt()) {
        return true;
    }
    *above = !below;
    false
}

/// Whether a piece of a sight line that went from above the ground to below
/// it met the ground on the way, rather than going down through a cut.
fn piece_meets_ground(s: &mut State, grid: usize, from: [f64; 3], d: [f64; 3], length: f64) -> bool {
    length > 0.0 && {
        let ray = Ray { ox: from[0], oy: from[1], oz: from[2], dx: d[0] / length, dy: d[1] / length, dz: d[2] / length };
        grid_raycast(s, grid, &ray, length).is_some()
    }
}

/// The terrain's height straight under (x, z), or None where it has none.
fn ground_height(s: &mut State, grid: usize, at: [f64; 3]) -> Option<f64> {
    let ray = Ray { ox: at[0], oy: GROUND_PROBE, oz: at[2], dx: 0.0, dy: -1.0, dz: 0.0 };
    grid_raycast(s, grid, &ray, f64::INFINITY).map(|hit| hit.py)
}

/// Where a straight-down height probe starts: above any map's terrain.
const GROUND_PROBE: f64 = 1.0e5;

/// CollisionWorld.castMoving over the first `count` candidates (moving
/// bodies only): the nearest one's hit (MISS or the body's slot), its normal
/// facing back along the ray.
/// Moving-body cast using explicit candidate places and enabled flags.
pub fn world_cast_moving_ray_in(s: &State, world: usize, ray: &Ray, far: f64, candidates: &[u32], enabled: &[u8]) -> (i32, Hit) {
    world_cast_moving_ray_masked(s, world, ray, far, candidates, enabled, bfe_content::collision::mask::ALL)
}

/// Moving-body cast filtered to triangles matching `category`.
pub fn world_cast_moving_ray_masked(s: &State, world: usize, ray: &Ray, far: f64, candidates: &[u32], enabled: &[u8], category: u8) -> (i32, Hit) {
    let w = &s.worlds[world];
    let mut closest = far;
    let mut code = MISS;
    let mut out = Hit { distance: 0.0, px: 0.0, py: 0.0, pz: 0.0, nx: 0.0, ny: 0.0, nz: 0.0 };
    for c in 0..candidates.len() {
        if enabled[c] == 0 { continue; }
        let slot = w.order[candidates[c] as usize];
        let body = &s.bodies[slot as usize];
        let local = transform_ray(ray, &body.inverse);
        let Some(hit) = tree_raycast_masked(s, body.tree, &local, 0.0, closest, category) else { continue };
        closest = hit.distance;
        let p = apply_matrix4(&body.matrix, [hit.px, hit.py, hit.pz]);
        let mut n = transform_direction(&body.matrix, [hit.nx, hit.ny, hit.nz]);
        if dot(n, [ray.dx, ray.dy, ray.dz]) > 0.0 { n = [-n[0], -n[1], -n[2]]; }
        out = Hit { distance: closest, px: p[0], py: p[1], pz: p[2], nx: n[0], ny: n[1], nz: n[2] };
        code = slot as i32;
    }
    (code, out)
}

fn read_ray(v: &[f64; IO_LEN]) -> Ray {
    Ray { ox: v[0], oy: v[1], oz: v[2], dx: v[3], dy: v[4], dz: v[5] }
}

fn write_hit(v: &mut [f64; IO_LEN], h: &Hit) {
    v[10] = h.distance;
    v[11] = h.px; v[12] = h.py; v[13] = h.pz;
    v[14] = h.nx; v[15] = h.ny; v[16] = h.nz;
}

// The module's exports, for src/ray-kernel.js.

























#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_max_keep_javascript_rules() {
        assert!(js_min(f64::NAN, 1.0).is_nan() && js_max(1.0, f64::NAN).is_nan());
        assert!(js_min(0.0, -0.0).is_sign_negative() && js_min(-0.0, 0.0).is_sign_negative());
        assert!(js_max(0.0, -0.0).is_sign_positive() && js_max(-0.0, 0.0).is_sign_positive());
        assert_eq!(js_min(1.0, 2.0), 1.0);
        assert_eq!(js_max(1.0, 2.0), 2.0);
    }

    #[test]
    fn ray_meets_a_triangle_from_either_side() {
        let (a, b, c) = ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let down = Ray { ox: 0.25, oy: 1.0, oz: 0.25, dx: 0.0, dy: -1.0, dz: 0.0 };
        let up = Ray { ox: 0.25, oy: -1.0, oz: 0.25, dx: 0.0, dy: 1.0, dz: 0.0 };
        assert_eq!(intersect_triangle(&down, a, b, c, false), Some([0.25, 0.0, 0.25]));
        assert_eq!(intersect_triangle(&up, a, b, c, false), Some([0.25, 0.0, 0.25]));
        assert_eq!(triangle_normal(a, b, c), [0.0, -1.0, 0.0]);
        let miss = Ray { ox: 2.0, oy: 1.0, oz: 2.0, dx: 0.0, dy: -1.0, dz: 0.0 };
        assert_eq!(intersect_triangle(&miss, a, b, c, false), None);
    }

    /// Ground from x -6 to 6 (z -2 to 2) at `height(x)` for whole x, one
    /// column of cells per metre, without the cells of column `cut` (x from
    /// cut - 6 to cut - 5); one grid cell holds it all.
    fn strip(height: impl Fn(i32) -> f64, cut: Option<u32>) -> State {
        let mut corners = Vec::new();
        for x in -6..=6 {
            for z in [-2.0, 2.0] {
                corners.extend([x as f64, height(x), z]);
            }
        }
        let mut index = Vec::new();
        for column in (0..12u32).filter(|&c| Some(c) != cut) {
            let (a, b, c, d) = (column * 2, column * 2 + 1, column * 2 + 2, column * 2 + 3);
            index.extend([a, b, c, b, d, c]);
        }
        let triangles = index.len() / 3;
        let grid = Grid { positions: 0, index, cells: (0..triangles as u32).collect(), start: vec![0, triangles as u32],
            stamp: vec![0; triangles], serial: 0, min_x: -6.0, min_z: -6.0, max_x: 6.0, max_z: 6.0, size: 12.0, nx: 1.0, nz: 1.0 };
        let world = World { tree: 0, terrain: None, grid: Some(0), order: Vec::new(), prepared: Vec::new(), version: 0,
            statics: None, broad: Default::default() };
        State { positions: vec![Corners::F64(corners)], trees: Vec::new(), grids: vec![grid], bodies: Vec::new(),
            worlds: vec![world], sets: Vec::new(), fixed_version: 0 }
    }

    /// Flat ground at y 0 with a ridge 1 m high at x 0, falling to the
    /// ground at x -1 and 1.
    fn ridge() -> State {
        strip(|x| if x == 0 { 1.0 } else { 0.0 }, None)
    }

    #[test]
    fn terrain_cuts_a_blast_sight_line_only_where_a_sampled_point_goes_under() {
        let mut s = ridge();
        // A blast lying on the ground, a hair over or under it, or 0.1 m under
        // it, sees a point above: the ground it lies on never shields it.
        for y in [0.0, 1e-6, -1e-6, -0.1] {
            assert!(!terrain_cuts_sight(&mut s, 0, [3.0, y, 0.0], [5.0, 1.4, 0.0]), "{y}");
        }
        // From on the ground down under it is cut; from under it to under it is not.
        assert!(terrain_cuts_sight(&mut s, 0, [3.5, 0.0, 0.0], [5.5, -0.5, 0.0]));
        assert!(!terrain_cuts_sight(&mut s, 0, [3.5, -0.5, 0.0], [5.5, -0.5, 0.0]));
        // A line ending inside the ridge, after a start above the ground, is cut.
        assert!(terrain_cuts_sight(&mut s, 0, [-3.0, 0.5, 0.0], [0.0, 0.5, 0.0]));
        // Over 3 m the line is sampled every 2.5 m here: x 0 is under the ridge.
        assert!(terrain_cuts_sight(&mut s, 0, [-5.0, 0.2, 0.0], [5.0, 0.2, 0.0]));
        // A line under 3 m long is held against the ground at its end only:
        // the ridge between its ends does not cut it.
        assert!(!terrain_cuts_sight(&mut s, 0, [-0.9, 0.2, 0.0], [0.9, 0.2, 0.0]));
    }

    #[test]
    fn a_cut_in_the_terrain_is_under_the_ground_and_lets_a_line_down_through_it() {
        // Flat ground at y 0 with the cells from x 2 to 3 cut out.
        let mut s = strip(|_| 0.0, Some(8));
        // A blast in the cut, under the ground's level, sees a point under the
        // ground beside the cut: both are under it.
        assert!(!terrain_cuts_sight(&mut s, 0, [2.5, -1.0, 0.0], [4.0, -0.5, 0.0]));
        // Going down into the cut through the ground is cut, through the cut is not.
        assert!(terrain_cuts_sight(&mut s, 0, [-2.0, 1.2, 0.0], [2.5, -1.0, 0.0]));
        assert!(!terrain_cuts_sight(&mut s, 0, [1.9, 0.3, 0.0], [2.5, -1.0, 0.0]));
        // Flat ground cut out from x 0 to 1, rising to 1 m from x 5 to 6. A line
        // 0.5 m up from x -5.5 to 6 is tested at x -2.625, 0.25, 3.125 and 6:
        // under the cut at 0.25 (no ground met: not cut), above at 3.125, then
        // under the rise at 6 (cut). Stopped at 0.25 it is not cut.
        let mut s = strip(|x| if x == 6 { 1.0 } else { 0.0 }, Some(6));
        assert!(!terrain_cuts_sight(&mut s, 0, [-5.5, 0.5, 0.0], [0.25, 0.5, 0.0]));
        assert!(terrain_cuts_sight(&mut s, 0, [-5.5, 0.5, 0.0], [6.0, 0.5, 0.0]));
    }

    #[test]
    fn mesh_is_closed_outward_tells_closed_outward_boxes_from_open_and_inverted_shells() {
        let cube_pos: [f32; 24] = [
            -1.0, -1.0, -1.0,  1.0, -1.0, -1.0,  1.0,  1.0, -1.0, -1.0,  1.0, -1.0,
            -1.0, -1.0,  1.0,  1.0, -1.0,  1.0,  1.0,  1.0,  1.0, -1.0,  1.0,  1.0,
        ];
        // Outward-wound unit cube (CCW from outside).
        let outward: [u32; 36] = [
            0, 2, 1, 0, 3, 2,
            4, 5, 6, 4, 6, 7,
            0, 1, 5, 0, 5, 4,
            2, 7, 6, 2, 3, 7,
            0, 4, 7, 0, 7, 3,
            1, 2, 6, 1, 6, 5,
        ];
        assert!(mesh_is_closed_outward(&cube_pos, &outward));
        // Inverted cube (all triangles flipped inward): negative volume.
        let mut inward = outward;
        for tri in inward.as_chunks_mut::<3>().0 {
            tri.swap(1, 2);
        }
        assert!(!mesh_is_closed_outward(&cube_pos, &inward));
        // Open shell (missing one face): unbalanced boundary edges.
        assert!(!mesh_is_closed_outward(&cube_pos, &outward[..30]));
    }
}

impl CollisionOwner {
    /// CollisionWorld.gather exposes retained numeric words to native readers.
    /// The host descriptor is separate so a native address never enters io.
    pub fn gather_words(&self) -> &[f64] { &self.gathers.out }
    pub fn terrain_triangles(&self) -> &[u32] { &self.gathers.near }
    pub fn positions_new(&mut self, count: u32, wide: u32) -> u32 {
        let s = &mut self.state;
        s.positions.push(if wide != 0 { Corners::F64(vec![0.0; count as usize]) } else { Corners::F32(vec![0.0; count as usize]) });
        (s.positions.len() - 1) as u32
    }
    pub fn tree_new(&mut self, positions: u32, indices: u32, indirect: u32) -> u32 {
        let s = &mut self.state;
        s.trees.push(Tree { roots: Vec::new(), positions: positions as usize, index: vec![0; indices as usize], indexed: indices > 0, indirect: vec![0; indirect as usize], polygons: Vec::new(), masks: Vec::new() });
        (s.trees.len() - 1) as u32
    }
    pub fn set_tree_masks(&mut self, id: u32, masks: &[u8]) {
        let t = &mut self.state.trees[id as usize];
        t.masks.clear();
        t.masks.extend_from_slice(masks);
    }
    pub fn tree_root_words(&mut self, id: u32, words: u32) -> &mut [u32] {
        let t = &mut self.state.trees[id as usize];
        t.roots.push(vec![0; words as usize]);
        t.roots.last_mut().unwrap()
    }
    pub fn grid_new(&mut self, positions: u32, indices: u32, cells: u32, start: u32, triangles: u32) -> u32 {
        let v = self.io;
        let s = &mut self.state;
        s.grids.push(Grid { positions: positions as usize, index: vec![0; indices as usize], cells: vec![0; cells as usize], start: vec![0; start as usize],
            stamp: vec![0; triangles as usize], serial: 0, min_x: v[0], min_z: v[1], max_x: v[2], max_z: v[3], size: v[4], nx: v[5], nz: v[6] });
        (s.grids.len() - 1) as u32
    }
    pub fn body_new(&mut self, tree: u32, moving: u32) -> i32 {
        let s = &mut self.state;
        if s.bodies.len() >= MAX_BODIES { return -1; }
        s.bodies.push(Body { tree: tree as usize, moving: moving != 0, prop: false, prop_closed: false, offset: 0.0, bounds: [0.0; 6], matrix: [0.0; 16], inverse: [0.0; 16] });
        (s.bodies.len() - 1) as i32
    }
    pub fn body_set(&mut self, slot: u32) {
        let v = &mut self.io;
        let s = &mut self.state;
        let b = &mut s.bodies[slot as usize];
        b.bounds.copy_from_slice(&v[20..26]);
        if b.moving {
            b.matrix.copy_from_slice(&v[26..42]);
            b.inverse.copy_from_slice(&v[42..58]);
        } else {
            s.fixed_version += 1;
        }
    }
    pub fn world_new(&mut self, tree: u32, terrain: i32, grid: i32) -> u32 {
        let s = &mut self.state;
        s.worlds.push(World { tree: tree as usize, terrain: (terrain >= 0).then_some(terrain as usize), grid: (grid >= 0).then_some(grid as usize), order: Vec::new(), prepared: Vec::new(), version: 0, statics: None, broad: Default::default() });
        (s.worlds.len() - 1) as u32
    }
    pub fn world_order_slots(&mut self, id: u32, count: u32) -> &mut [u32] {
        let w = &mut self.state.worlds[id as usize];
        w.order.clear();
        w.order.resize(count as usize, 0);
        w.version += 1;
        &mut w.order
    }
    pub fn world_candidates(&mut self, id: u32, ignore: i32, static_only: u32, moving_only: u32) -> u32 {
        broad::world_candidates_near_into(&mut self.state, id as usize, &read_ray(&self.io), self.io[6], ignore as i64, static_only != 0, moving_only != 0, &mut self.candidates) as u32
    }
    pub fn world_cast(&mut self, id: u32, count: u32) -> i32 {
        let ray = read_ray(&self.io);
        let (far, hypot) = (self.io[6], self.io[7]);
        let (code, hit) = world_cast_ray_in(&mut self.state, id as usize, &ray, far, hypot, &self.candidates[..(count as usize).min(MAX_BODIES)], &self.enabled[..(count as usize).min(MAX_BODIES)]);
        if code != MISS { write_hit(&mut self.io, &hit); }
        code
    }
    pub fn world_cast_moving(&mut self, id: u32, count: u32) -> i32 {
        let ray = read_ray(&self.io);
        let (code, hit) = world_cast_moving_ray_in(&self.state, id as usize, &ray, self.io[6], &self.candidates[..(count as usize).min(MAX_BODIES)], &self.enabled[..(count as usize).min(MAX_BODIES)]);
        if code != MISS { write_hit(&mut self.io, &hit); }
        code
    }
    /// cast(origin, direction, far, out, ignoreBody) for each CastRay record
    /// in turn, as the host's loop of casts made them: each ray's candidate
    /// bodies (its ignored body left out), enabled as PLACES says, then the
    /// world's first hit. HIT and DISTANCE are written back; a world that
    /// does not exist, or records past the reserved input, cast nothing.
    pub fn world_cast_rays(&mut self, id: u32, count: u32) -> u32 {
        let mut rows=std::mem::take(&mut self.gathers.input);
        let used=(count as usize).min(rows.len()/bfe_presentation::layout::cast_ray::STRIDE);
        self.cast_rows(id,&mut rows[..used*bfe_presentation::layout::cast_ray::STRIDE]);
        self.gathers.input=rows;
        used as u32
    }
    /// A native receiver publishes geometry presence as one retained flag.
    /// This names an already-admitted query body, never a simulation lease.
    pub fn enable_body(&mut self,kernel:u32,enabled:bool){if let Some(flag)=self.gathers.places.get_mut(kernel as usize){*flag=enabled as u8;}}
    /// Whether kernel body `kernel` is currently enabled for collision queries.
    pub fn body_enabled(&self, kernel: u32) -> bool {
        self.gathers.places.get(kernel as usize).copied().unwrap_or(0) != 0
    }
    pub fn body_flags(&self,world:u32,out:&mut[f64]){if let Some(world)=self.state.worlds.get(world as usize){for(to,kernel)in out.iter_mut().zip(&world.order){*to=self.gathers.places.get(*kernel as usize).copied().unwrap_or(0)as f64;}}}
    pub fn body_flags_u8(&self,world:u32,out:&mut[u8]){if let Some(world)=self.state.worlds.get(world as usize){for(to,kernel)in out.iter_mut().zip(&world.order){*to=self.gathers.places.get(*kernel as usize).copied().unwrap_or(0);}}}
    /// Borrow a complete nearest hit for native item and sound phases. The
    /// generated batch ray path below shares these exact geometric kernels.
    pub fn ray_hit(&mut self,id:u32,ray:Ray,far:f64,ignore:i32)->Option<(i32,Hit)>{
        self.ray_hit_masked(id, ray, far, ignore, bfe_content::collision::mask::ALL)
    }
    pub fn ray_hit_masked(&mut self,id:u32,ray:Ray,far:f64,ignore:i32,category:u8)->Option<(i32,Hit)>{
        self.cast_hit(id,ray,far,ignore,category,false)
    }
    /// A support query against the map and its fixed bodies only.
    pub(crate) fn fixed_ray_hit(&mut self, id: u32, ray: Ray, far: f64) -> Option<(i32, Hit)> {
        self.cast_hit(id, ray, far, -1, bfe_content::collision::mask::ALL, true)
    }
    fn cast_hit(&mut self,id:u32,ray:Ray,far:f64,ignore:i32,category:u8,static_only:bool)->Option<(i32,Hit)>{
        if id as usize>=self.state.worlds.len(){return None;}
        let n=broad::world_candidates_near_into(&mut self.state,id as usize,&ray,far,ignore as i64,static_only,false,&mut self.candidates).min(MAX_BODIES);
        // Candidate indices are places in the live order. Enabled flags are
        // indexed by kernel, including bodies parked outside that order.
        let order = &self.state.worlds[id as usize].order;
        for c in 0..n {
            self.enabled[c] = self.gathers.places[order[self.candidates[c] as usize] as usize];
        }
        let(code,hit)=world_cast_ray_masked(&mut self.state,id as usize,&ray,far,v8math::hypot(ray.dx,ray.dz),&self.candidates[..n],&self.enabled[..n],category);
        (code!=MISS).then_some((code,hit))
    }
    /// Nearest hit for this category, skipping every body slot in `ignore`.
    pub fn ray_hit_ignoring(&mut self, id: u32, ray: Ray, far: f64, ignore: &[u32], category: u8) -> Option<(i32, Hit)> {
        if let [own] = ignore {
            return self.ray_hit_masked(id, ray, far, *own as i32, category);
        }
        if id as usize >= self.state.worlds.len() { return None; }
        let first = ignore.first().map_or(-1, |&b| b as i64);
        let n = broad::world_candidates_near_into(&mut self.state, id as usize, &ray, far, first, false, false, &mut self.candidates).min(MAX_BODIES);
        let order = &self.state.worlds[id as usize].order;
        for c in 0..n {
            let place = self.candidates[c] as usize;
            let slot = order[place];
            self.enabled[c] = if ignore.contains(&slot) { 0 } else { self.gathers.places[slot as usize] };
        }
        let (code, hit) = world_cast_ray_masked(&mut self.state, id as usize, &ray, far,
            v8math::hypot(ray.dx, ray.dz), &self.candidates[..n], &self.enabled[..n], category);
        (code != MISS).then_some((code, hit))
    }
    /// Native phases lend their existing ray bank to the same collision loop.
    /// Query scratch and enabled flags remain in this owner; no result vector
    /// or per-ray host call is created while a displayed frame is borrowed.
    pub fn cast_rows(&mut self,id:u32,rows:&mut[f64])->usize {
        use bfe_presentation::layout::cast_ray as cr;
        let world = id as usize;
        if world >= self.state.worlds.len() {
            return 0;
        }
        let count = rows.len() / cr::STRIDE;
        for r in 0..count {
            let x = &rows[r * cr::STRIDE..(r + 1) * cr::STRIDE];
            let ray = Ray { ox: x[cr::ORIGIN], oy: x[cr::ORIGIN + 1], oz: x[cr::ORIGIN + 2], dx: x[cr::DIRECTION], dy: x[cr::DIRECTION + 1], dz: x[cr::DIRECTION + 2] };
            let (far, hypot, ignore) = (x[cr::FAR], x[cr::HYPOT], x[cr::IGNORE]);
            let ignore = if ignore >= 0.0 && ignore < MAX_BODIES as f64 { ignore as i64 } else { -1 };
            let n = broad::world_candidates_near_into(&mut self.state, world, &ray, far, ignore, false, false, &mut self.candidates).min(MAX_BODIES);
            for c in 0..n {
                let slot = self.state.worlds[world].order[self.candidates[c] as usize];
                self.enabled[c] = self.gathers.places[slot as usize];
            }
            let (code, hit) = world_cast_ray_in(&mut self.state, world, &ray, far, hypot, &self.candidates[..n], &self.enabled[..n]);
            let x = &mut rows[r * cr::STRIDE..(r + 1) * cr::STRIDE];
            x[cr::HIT] = (code != MISS) as u8 as f64;
            x[cr::DISTANCE] = if code != MISS { hit.distance } else { 0.0 };
        }
        count
    }
    pub fn grid_ray(&mut self, id: u32) -> u32 {
        let ray = read_ray(&self.io);
        match grid_raycast(&mut self.state, id as usize, &ray, self.io[6]) {
            Some(hit) => { write_hit(&mut self.io, &hit); 1 }
            None => 0,
        }
    }
    pub fn tree_ray(&mut self, id: u32) -> u32 {
        let ray = read_ray(&self.io);
        let v = &mut self.io;
        match tree_raycast(&mut self.state, id as usize, &ray, v[8], v[6]) {
            Some(hit) => { write_hit(&mut self.io, &hit); 1 }
            None => 0,
        }
    }
}

#[cfg(test)]
mod mask_ray_tests {
    use super::*;
    use bfe_content::collision::{mask, MapCollision};

    #[test]
    fn ordnance_mask_misses_soldier_barrier_and_hits_maskless_door_and_shield() {
        // Three parallel vertical quads perpendicular to +Z at z = 5, 10, 15:
        // - z = 5:  soldier-only barrier (mask::SOLDIER) -> ordnance ray must pass through
        // - z = 10: 2005 shield/ordnance barrier (mask::ORDNANCE) -> ordnance ray must hit
        // - z = 15: maskless door/body (mask::ALL == 0) -> ordnance ray must hit when shield is absent
        let quad = |z: f32| -> [f32; 12] {
            [-2.0, -2.0, z,  2.0, -2.0, z,  2.0, 2.0, z,  -2.0, 2.0, z]
        };
        let build_world = |masks_list: &[u8]| -> (CollisionOwner, u32) {
            let mut pos = Vec::new();
            let mut idx = Vec::new();
            let mut poly = Vec::new();
            let mut masks = Vec::new();
            for (k, &m) in masks_list.iter().enumerate() {
                let z = (k as f32 + 1.0) * 5.0;
                let base = (k * 4) as u32;
                pos.extend_from_slice(&quad(z));
                idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                poly.extend_from_slice(&[k as u32, k as u32]);
                masks.extend_from_slice(&[m, m]);
            }
            let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&pos), &idx);
            let col = MapCollision {
                positions: std::rc::Rc::from(pos),
                indices: std::rc::Rc::from(idx),
                polygons: std::rc::Rc::from(poly),
                masks: std::rc::Rc::from(masks),
                terrain_positions: std::rc::Rc::from(Vec::new()),
                terrain_indices: std::rc::Rc::from(Vec::new()),
                has_terrain: false,
                tri_bounds: Vec::new(),
                grid: None,
                kill_y: -110.0,
            };
            let mut owner = CollisionOwner::new();
            let installed = owner.native_install(&col, &bvh, None).unwrap();
            (owner, installed.world)
        };

        let ray = Ray { ox: 0.0, oy: 0.0, oz: 0.0, dx: 0.0, dy: 0.0, dz: 1.0 };

        // Case 1: soldier-only at z=5, shield (ORDNANCE) at z=10, maskless door (ALL) at z=15.
        let (mut owner, world) = build_world(&[mask::SOLDIER, mask::ORDNANCE, mask::ALL]);
        let hit_unmasked = owner.ray_hit(world, ray, 50.0, -1).expect("unmasked hits soldier barrier");
        assert!((hit_unmasked.1.distance - 5.0).abs() < 1e-4, "unmasked ray hits z=5 soldier barrier");
        let hit_ord = owner.ray_hit_masked(world, ray, 50.0, -1, mask::ORDNANCE).expect("ordnance hits shield");
        assert!((hit_ord.1.distance - 10.0).abs() < 1e-4, "ORDNANCE ray must pass z=5 SOLDIER barrier and hit z=10 ORDNANCE shield");

        // Case 2: soldier-only at z=5, vehicle-only at z=10, maskless door (ALL==0) at z=15.
        let (mut owner2, world2) = build_world(&[mask::SOLDIER, mask::VEHICLE, mask::ALL]);
        let hit_door = owner2.ray_hit_masked(world2, ray, 50.0, -1, mask::ORDNANCE).expect("ordnance hits maskless door");
        assert!((hit_door.1.distance - 15.0).abs() < 1e-4, "ORDNANCE ray must pass SOLDIER/VEHICLE-only triangles and hit maskless ALL door at z=15");
    }
}
