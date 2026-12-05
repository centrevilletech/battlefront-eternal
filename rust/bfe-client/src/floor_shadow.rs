//! Decides per actor whether the 2005 world surface beneath it takes static
//! world shadow cascades in Enhanced mode, matching `ext-world.frag`.
//!
//! Baked world surfaces (`MaterialKind::Baked`) hold their static lighting in
//! vertex colours and never sample `cascadeMaps` (only moving-caster
//! `unitAtlas`), so actors standing on baked indoor floors must not be darkened
//! by ceiling cascades either. Outdoor lit decks/stairs and shadowing terrain
//! do take building shadows, so actors standing on them keep `receiveShadow`
//! enabled and match the ground pixel for pixel.
use bfe_content_native::loader::{Blend, MaterialKind, Mesh};
use bfe_render::{
    core::{Core, MultiDraw},
    instances as I,
};
use glow::HasContext;

const MIN_CELL_SIZE: f32 = 4.0;
const MAX_GRID_DIM: usize = 256;
const MAX_DROP_M: f32 = 20.0;
const COPLANAR_EPS: f32 = 0.05;
const FALLBACK_OFFSET_M: f32 = 1.2;

#[derive(Clone, Copy)]
struct TriBounds {
    min_x: f32,
    max_x: f32,
    min_z: f32,
    max_z: f32,
    min_y: f32,
    max_y: f32,
}

#[derive(Clone, Copy)]
struct FloorTri {
    v0x: f32,
    v0y: f32,
    v0z: f32,
    e0x: f32,
    e0y: f32,
    e0z: f32,
    e1x: f32,
    e1y: f32,
    e1z: f32,
    inv_den: f32,
    takes_cascade: bool,
}

impl FloorTri {
    fn new(v0: [f32; 3], v1: [f32; 3], v2: [f32; 3], takes_cascade: bool) -> Option<(TriBounds, Self)> {
        let e0x = v2[0] - v0[0];
        let e0y = v2[1] - v0[1];
        let e0z = v2[2] - v0[2];
        let e1x = v1[0] - v0[0];
        let e1y = v1[1] - v0[1];
        let e1z = v1[2] - v0[2];
        let den = e0x * e1z - e1x * e0z;
        if den.abs() < 1e-8 {
            return None;
        }
        let bounds = TriBounds {
            min_x: v0[0].min(v1[0]).min(v2[0]),
            max_x: v0[0].max(v1[0]).max(v2[0]),
            min_z: v0[2].min(v1[2]).min(v2[2]),
            max_z: v0[2].max(v1[2]).max(v2[2]),
            min_y: v0[1].min(v1[1]).min(v2[1]),
            max_y: v0[1].max(v1[1]).max(v2[1]),
        };
        let tri = Self {
            v0x: v0[0],
            v0y: v0[1],
            v0z: v0[2],
            e0x,
            e0y,
            e0z,
            e1x,
            e1y,
            e1z,
            inv_den: 1.0 / den,
            takes_cascade,
        };
        Some((bounds, tri))
    }

    #[inline]
    fn sample_y(&self, x: f32, z: f32) -> Option<f32> {
        let v2x = x - self.v0x;
        let v2z = z - self.v0z;
        let u = (v2x * self.e1z - self.e1x * v2z) * self.inv_den;
        if u < -1e-4 {
            return None;
        }
        let v = (self.e0x * v2z - v2x * self.e0z) * self.inv_den;
        if v < -1e-4 || u + v > 1.0001 {
            return None;
        }
        Some(self.v0y + u * self.e0y + v * self.e1y)
    }
}

#[inline]
fn mesh_takes_cascade(mesh: &Mesh, sun_casts_shadow: bool) -> Option<bool> {
    if mesh.material.far
        || mesh.material.blend == Blend::Additive
        || mesh.name.eq_ignore_ascii_case("com_inv_col")
    {
        return None;
    }
    if let Some(surface) = &mesh.material.extended {
        if surface.glow || surface.scroll.is_some() {
            return None;
        }
    }
    match mesh.material.kind {
        MaterialKind::Baked => Some(false),
        MaterialKind::Terrain => Some(sun_casts_shadow),
        MaterialKind::Lit | MaterialKind::Dynamic => Some(true),
        MaterialKind::Unlit | MaterialKind::Sky => None,
    }
}

#[inline]
fn read_vec3_at(buf: &[u8], offset: usize, stride: usize, v: usize) -> Option<[f32; 3]> {
    let base = offset.checked_add(v.checked_mul(stride)?)?;
    let s = buf.get(base..base + 12)?;
    Some([
        f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
        f32::from_le_bytes([s[8], s[9], s[10], s[11]]),
    ])
}

pub struct FloorShadow {
    any_cascade: bool,
    any_baked: bool,
    default_cascade: bool,
    min_x: f32,
    min_z: f32,
    inv_cell: f32,
    nx: usize,
    nz: usize,
    bounds: Vec<TriBounds>,
    tris: Vec<FloorTri>,
    offsets: Vec<u32>,
    cell_tris: Vec<u32>,
    // Exact O(1) cell skip: true iff neither this cell nor any of its 4 cardinal
    // neighbors (all that FALLBACK_OFFSET_M < MIN_CELL_SIZE can reach) contains
    // a floor triangle with takes_cascade != default_cascade.
    cell_uniform_default: Vec<bool>,
}

impl FloorShadow {
    fn constant(takes_cascade: bool) -> Self {
        Self {
            any_cascade: takes_cascade,
            any_baked: !takes_cascade,
            default_cascade: takes_cascade,
            min_x: 0.0,
            min_z: 0.0,
            inv_cell: 0.0,
            nx: 0,
            nz: 0,
            bounds: Vec::new(),
            tris: Vec::new(),
            offsets: Vec::new(),
            cell_tris: Vec::new(),
            cell_uniform_default: Vec::new(),
        }
    }

    /// Builds a deterministic 2D floor index from a 2005 map's static world
    /// meshes and primary sun flags (`sun_dynamic`: primary directional light
    /// is not flagged `static`; `sun_casts_shadow`: flagged `castShadow`).
    pub fn from_world(meshes: &[Mesh], sun_dynamic: bool, sun_casts_shadow: bool) -> Self {
        if !sun_dynamic && !sun_casts_shadow {
            return Self::constant(false);
        }
        // Pure-outdoor maps (no baked or non-shadowing terrain meshes at all)
        // never exempt any floor; skip scanning world triangles entirely.
        if !meshes.iter().any(|m| mesh_takes_cascade(m, sun_casts_shadow) == Some(false)) {
            return Self::constant(true);
        }
        let mut bounds = Vec::new();
        let mut tris = Vec::new();
        let mut cascade_area = 0.0f64;
        let mut baked_area = 0.0f64;
        for mesh in meshes {
            let Some(takes_cascade) = mesh_takes_cascade(mesh, sun_casts_shadow) else {
                continue;
            };
            let geo = &mesh.geometry;
            let Some(pos_attr) = geo.attributes.iter().find(|a| a.name == "position") else {
                continue;
            };
            let Some(pos_buf) = geo.buffers.get(pos_attr.buffer).map(Vec::as_slice) else {
                continue;
            };
            let pos_stride = if pos_attr.stride == 0 {
                pos_attr.size as usize * 4
            } else {
                pos_attr.stride
            };
            let pos_offset = pos_attr.offset;
            let norm_info = geo
                .attributes
                .iter()
                .find(|a| a.name == "normal")
                .and_then(|na| {
                    let buf = geo.buffers.get(na.buffer)?.as_slice();
                    let stride = if na.stride == 0 { na.size as usize * 4 } else { na.stride };
                    Some((buf, na.offset, stride))
                });
            let double_sided = mesh.material.double_sided
                || mesh.material.extended.as_ref().is_some_and(|s| s.double_sided);
            for tri in geo.indices.as_chunks::<3>().0 {
                let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                let (Some(v0), Some(v1), Some(v2)) = (
                    read_vec3_at(pos_buf, pos_offset, pos_stride, i0),
                    read_vec3_at(pos_buf, pos_offset, pos_stride, i1),
                    read_vec3_at(pos_buf, pos_offset, pos_stride, i2),
                ) else {
                    continue;
                };
                let e1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
                let e2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
                let fnx = e1[1] * e2[2] - e1[2] * e2[1];
                let fny = e1[2] * e2[0] - e1[0] * e2[2];
                let fnz = e1[0] * e2[1] - e1[1] * e2[0];
                let len = (fnx * fnx + fny * fny + fnz * fnz).sqrt();
                if len < 1e-4 {
                    continue;
                }
                let upward = if let Some((nbuf, noff, nstride)) = norm_info {
                    if let (Some(n0), Some(n1), Some(n2)) = (
                        read_vec3_at(nbuf, noff, nstride, i0),
                        read_vec3_at(nbuf, noff, nstride, i1),
                        read_vec3_at(nbuf, noff, nstride, i2),
                    ) {
                        let avg_ny = (n0[1] + n1[1] + n2[1]) / 3.0;
                        if double_sided { avg_ny.abs() > 0.5 } else { avg_ny > 0.5 }
                    } else if double_sided {
                        (fny / len).abs() > 0.5
                    } else {
                        fny / len > 0.5
                    }
                } else if double_sided {
                    (fny / len).abs() > 0.5
                } else {
                    fny / len > 0.5
                };
                if !upward {
                    continue;
                }
                let area = 0.5 * len as f64;
                if takes_cascade {
                    cascade_area += area;
                } else {
                    baked_area += area;
                }
                if let Some((tb, ft)) = FloorTri::new(v0, v1, v2, takes_cascade) {
                    bounds.push(tb);
                    tris.push(ft);
                }
            }
        }
        Self::from_tris(bounds, tris, cascade_area, baked_area)
    }

    fn from_tris(
        bounds: Vec<TriBounds>,
        tris: Vec<FloorTri>,
        cascade_area: f64,
        baked_area: f64,
    ) -> Self {
        let any_cascade = cascade_area > 0.0;
        let any_baked = baked_area > 0.0;
        let default_cascade = cascade_area >= baked_area;
        if !any_cascade || !any_baked || tris.is_empty() {
            return Self::constant(default_cascade);
        }
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for b in &bounds {
            min_x = min_x.min(b.min_x);
            max_x = max_x.max(b.max_x);
            min_z = min_z.min(b.min_z);
            max_z = max_z.max(b.max_z);
        }
        let span = (max_x - min_x).max(max_z - min_z).max(MIN_CELL_SIZE);
        let cell = MIN_CELL_SIZE.max(span / MAX_GRID_DIM as f32);
        let inv_cell = 1.0 / cell;
        let nx = (((max_x - min_x) * inv_cell).floor() as usize + 1).clamp(1, MAX_GRID_DIM);
        let nz = (((max_z - min_z) * inv_cell).floor() as usize + 1).clamp(1, MAX_GRID_DIM);
        let cells = nx * nz;
        let mut counts = vec![0u32; cells];
        let mut cell_has_other = vec![false; cells];
        let max_ix = nx as isize - 1;
        let max_iz = nz as isize - 1;
        let cell_range = |b: &TriBounds| -> (usize, usize, usize, usize) {
            let ix0 = (((b.min_x - min_x) * inv_cell).floor() as isize).clamp(0, max_ix) as usize;
            let ix1 = (((b.max_x - min_x) * inv_cell).floor() as isize).clamp(0, max_ix) as usize;
            let iz0 = (((b.min_z - min_z) * inv_cell).floor() as isize).clamp(0, max_iz) as usize;
            let iz1 = (((b.max_z - min_z) * inv_cell).floor() as isize).clamp(0, max_iz) as usize;
            (ix0, ix1, iz0, iz1)
        };
        for (b, tri) in bounds.iter().zip(&tris) {
            let (ix0, ix1, iz0, iz1) = cell_range(b);
            let is_other = tri.takes_cascade != default_cascade;
            for iz in iz0..=iz1 {
                let row = iz * nx;
                for ix in ix0..=ix1 {
                    let c = row + ix;
                    counts[c] += 1;
                    if is_other {
                        cell_has_other[c] = true;
                    }
                }
            }
        }
        let mut cell_uniform_default = vec![true; cells];
        for iz in 0..nz {
            let row = iz * nx;
            for ix in 0..nx {
                let c = row + ix;
                if cell_has_other[c]
                    || (ix > 0 && cell_has_other[c - 1])
                    || (ix + 1 < nx && cell_has_other[c + 1])
                    || (iz > 0 && cell_has_other[c - nx])
                    || (iz + 1 < nz && cell_has_other[c + nx])
                {
                    cell_uniform_default[c] = false;
                }
            }
        }
        let mut offsets = Vec::with_capacity(cells + 1);
        let mut total = 0u32;
        offsets.push(0);
        for &c in &counts {
            total += c;
            offsets.push(total);
        }
        let mut cursor = offsets[..cells].to_vec();
        let mut cell_tris = vec![0u32; total as usize];
        for (ti, b) in bounds.iter().enumerate() {
            let (ix0, ix1, iz0, iz1) = cell_range(b);
            for iz in iz0..=iz1 {
                let row = iz * nx;
                for ix in ix0..=ix1 {
                    let c = row + ix;
                    cell_tris[cursor[c] as usize] = ti as u32;
                    cursor[c] += 1;
                }
            }
        }
        Self {
            any_cascade,
            any_baked,
            default_cascade,
            min_x,
            min_z,
            inv_cell,
            nx,
            nz,
            bounds,
            tris,
            offsets,
            cell_tris,
            cell_uniform_default,
        }
    }

    fn probe_point(&self, x: f32, y: f32, z: f32, head_clearance: f32) -> Option<(f32, bool)> {
        let fx = (x - self.min_x) * self.inv_cell;
        let fz = (z - self.min_z) * self.inv_cell;
        if !(fx >= 0.0 && fz >= 0.0) {
            return None;
        }
        let ix = fx as usize;
        let iz = fz as usize;
        if ix >= self.nx || iz >= self.nz {
            return None;
        }
        let cell = iz * self.nx + ix;
        let start = self.offsets[cell] as usize;
        let end = self.offsets[cell + 1] as usize;
        let max_y = y + head_clearance;
        let min_y = y - MAX_DROP_M;
        let mut floor_cutoff = min_y;
        let mut best: Option<(f32, bool)> = None;
        for &ti in &self.cell_tris[start..end] {
            let idx = ti as usize;
            let b = &self.bounds[idx];
            if x < b.min_x || x > b.max_x || z < b.min_z || z > b.max_z {
                continue;
            }
            if b.min_y > max_y || b.max_y < floor_cutoff {
                continue;
            }
            let tri = &self.tris[idx];
            let Some(ty) = tri.sample_y(x, z) else {
                continue;
            };
            if ty > max_y || ty < min_y {
                continue;
            }
            match best {
                None => {
                    best = Some((ty, tri.takes_cascade));
                    floor_cutoff = ty - COPLANAR_EPS;
                }
                Some((by, bc)) => {
                    if ty > by + COPLANAR_EPS {
                        best = Some((ty, tri.takes_cascade));
                        floor_cutoff = ty - COPLANAR_EPS;
                    } else if (ty - by).abs() <= COPLANAR_EPS && !tri.takes_cascade {
                        let ny = by.max(ty);
                        best = Some((ny, false));
                        floor_cutoff = ny - COPLANAR_EPS;
                    } else {
                        best = Some((by, bc));
                    }
                }
            }
        }
        best
    }

    /// Whether the world floor directly beneath `pos` receives static world
    /// shadow cascades in Enhanced mode.
    pub fn takes_cascade(&self, pos: [f64; 3], head_clearance: f64) -> bool {
        if !self.any_cascade {
            return false;
        }
        if !self.any_baked {
            return true;
        }
        let (x, y, z) = (pos[0] as f32, pos[1] as f32, pos[2] as f32);
        let fx = (x - self.min_x) * self.inv_cell;
        let fz = (z - self.min_z) * self.inv_cell;
        if fx >= 0.0 && fz >= 0.0 {
            let ix = fx as usize;
            let iz = fz as usize;
            if ix < self.nx && iz < self.nz && self.cell_uniform_default[iz * self.nx + ix] {
                return self.default_cascade;
            }
        } else if fx < -1.0 || fz < -1.0 {
            return self.default_cascade;
        }
        let clearance = head_clearance as f32;
        if let Some((_, cascade)) = self.probe_point(x, y, z, clearance) {
            return cascade;
        }
        let mut best: Option<(f32, bool)> = None;
        for (dx, dz) in [
            (FALLBACK_OFFSET_M, 0.0),
            (-FALLBACK_OFFSET_M, 0.0),
            (0.0, FALLBACK_OFFSET_M),
            (0.0, -FALLBACK_OFFSET_M),
        ] {
            if let Some((ty, tc)) = self.probe_point(x + dx, y, z + dz, clearance) {
                best = match best {
                    None => Some((ty, tc)),
                    Some((by, _)) if ty > by + COPLANAR_EPS => Some((ty, tc)),
                    Some((by, _)) if (ty - by).abs() <= COPLANAR_EPS && !tc => Some((by.max(ty), false)),
                    other => other,
                };
            }
        }
        best.map_or(self.default_cascade, |(_, cascade)| cascade)
    }

    #[inline]
    fn apply_row(&self, row: &mut [f64]) {
        if row[I::REC_RECEIVE_SHADOW] <= 0.5 {
            return;
        }
        if !self.any_cascade {
            row[I::REC_RECEIVE_SHADOW] = 0.0;
            return;
        }
        let pos = [row[I::REC_WORLD + 12], row[I::REC_WORLD + 13], row[I::REC_WORLD + 14]];
        let clearance = if row[I::REC_KIND] == 1.0 || row[I::REC_KIND] == I::KIND_BLENDED {
            1.2
        } else {
            0.6
        };
        if !self.takes_cascade(pos, clearance) {
            row[I::REC_RECEIVE_SHADOW] = 0.0;
        }
    }

    /// Clears `REC_RECEIVE_SHADOW` on visible 2005 instances standing over
    /// baked indoor floors (or under a non-shadowing static fill sun), while
    /// leaving outdoor instances on lit/terrain surfaces shadowed with the
    /// ground beneath them.
    pub fn apply_instances<C: HasContext, M: MultiDraw>(&self, core: &mut Core<C, M>, records: usize) {
        if !self.any_baked {
            return;
        }
        for index in 0..records.min(I::MAX_RECORDS) {
            let row = &mut core.input[I::IN_RECORDS + index * I::REC_STRIDE..][..I::REC_STRIDE];
            self.apply_row(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content_native::{
        geometry::{Attribute, Geometry, Scalar},
        loader::Material,
    };

    fn quad_mesh(name: &str, kind: MaterialKind, y: f32, bounds: [f32; 4], ny: f32) -> Mesh {
        let [x0, x1, z0, z1] = bounds;
        let verts: [[f32; 6]; 4] = [
            [x0, y, z0, 0.0, ny, 0.0],
            [x0, y, z1, 0.0, ny, 0.0],
            [x1, y, z1, 0.0, ny, 0.0],
            [x1, y, z0, 0.0, ny, 0.0],
        ];
        let mut bytes = Vec::with_capacity(4 * 6 * 4);
        for v in verts {
            for f in v {
                bytes.extend_from_slice(&f.to_le_bytes());
            }
        }
        let geometry = Geometry {
            vertices: 4,
            buffers: vec![bytes],
            indices: vec![0, 1, 2, 0, 2, 3],
            groups: Vec::new(),
            attributes: vec![
                Attribute { name: "position".into(), buffer: 0, size: 3, scalar: Scalar::Float, normalized: false, stride: 24, offset: 0 },
                Attribute { name: "normal".into(), buffer: 0, size: 3, scalar: Scalar::Float, normalized: false, stride: 24, offset: 12 },
            ],
        };
        Mesh {
            name: name.into(),
            geometry,
            material: Material {
                kind,
                extended: None,
                blend: Blend::Opaque,
                cutout: false,
                double_sided: false,
                flags: 1,
                far: false,
                texture: None,
                bump: None,
                record: serde_json::Value::Null,
            },
        }
    }

    #[test]
    fn floor_shadow_exempts_baked_rooms_and_keeps_outdoor_ground_and_stairs() {
        let meshes = vec![
            // Outdoor ground (x in 0..20)
            quad_mesh("ground", MaterialKind::Terrain, 0.0, [0.0, 20.0, 0.0, 20.0], 1.0),
            // Raised outdoor lit deck/stairs (x in 5..15, y=1.0)
            quad_mesh("stairs", MaterialKind::Lit, 1.0, [5.0, 15.0, 0.0, 10.0], 1.0),
            // Indoor baked room floor (x in 20..40, y=0.2 above buried terrain)
            quad_mesh("corridor_floor", MaterialKind::Baked, 0.2, [20.0, 40.0, 0.0, 20.0], 1.0),
            // Buried terrain underneath the baked room (x in 20..40, y=0.0)
            quad_mesh("buried_ter", MaterialKind::Terrain, 0.0, [20.0, 40.0, 0.0, 20.0], 1.0),
            // Downward-facing lit ceiling above the baked room (must be ignored!)
            quad_mesh("ceiling", MaterialKind::Lit, 1.0, [20.0, 40.0, 0.0, 20.0], -1.0),
        ];
        let floor = FloorShadow::from_world(&meshes, true, true);
        assert!(floor.takes_cascade([2.0, 0.0, 10.0], 1.2));
        assert!(floor.takes_cascade([10.0, 1.0, 5.0], 1.2));
        assert!(!floor.takes_cascade([30.0, 0.2, 10.0], 1.2));
        // Held weapon 1.2 m above the baked floor still hits the baked floor, not the ceiling.
        assert!(!floor.takes_cascade([30.0, 1.4, 10.0], 0.6));
    }

    #[test]
    fn floor_shadow_follows_non_shadowing_terrain_and_static_fill_sun() {
        let meshes = vec![
            quad_mesh("street_ter", MaterialKind::Terrain, 7.9, [0.0, 40.0, 0.0, 40.0], 1.0),
            quad_mesh("plaza_stairs", MaterialKind::Lit, 8.5, [10.0, 20.0, 10.0, 20.0], 1.0),
            quad_mesh("arch_baked", MaterialKind::Baked, 8.1, [25.0, 35.0, 10.0, 20.0], 1.0),
        ];
        // Dynamic non-shadowing sun (e.g. Theed): lit plazas/stairs take cascades;
        // terrain (where ext-world.frag sets terrainShadow=1) and baked arches do not.
        let theed = FloorShadow::from_world(&meshes, true, false);
        assert!(theed.takes_cascade([15.0, 8.5, 15.0], 1.2));
        assert!(!theed.takes_cascade([5.0, 7.9, 5.0], 1.2));
        assert!(!theed.takes_cascade([30.0, 8.1, 15.0], 1.2));

        // Static non-shadowing fill light (e.g. Mustafar lava glow): exempt everywhere.
        let fill = FloorShadow::from_world(&meshes, false, false);
        assert!(!fill.takes_cascade([15.0, 8.5, 15.0], 1.2));
        assert!(!fill.takes_cascade([5.0, 7.9, 5.0], 1.2));
    }

    #[test]
    fn floor_shadow_bridges_narrow_gaps_and_prefers_baked_when_coplanar() {
        let meshes = vec![
            // Baked corridor with a 1.6 m central grate gap at x in 9.2..10.8
            quad_mesh("left_baked", MaterialKind::Baked, 50.0, [0.0, 9.2, 0.0, 20.0], 1.0),
            quad_mesh("right_baked", MaterialKind::Baked, 50.0, [10.8, 20.0, 0.0, 20.0], 1.0),
            // Coplanar thin lit trim 2 cm above a baked floor
            quad_mesh("trim_lit", MaterialKind::Lit, 50.02, [2.0, 6.0, 2.0, 6.0], 1.0),
            // Distant outdoor lit surface so both kinds exist
            quad_mesh("outdoor", MaterialKind::Lit, 0.0, [80.0, 100.0, 0.0, 20.0], 1.0),
        ];
        let floor = FloorShadow::from_world(&meshes, true, true);
        assert!(!floor.takes_cascade([10.0, 50.0, 10.0], 1.2));
        assert!(!floor.takes_cascade([4.0, 50.0, 4.0], 1.2));
        assert!(floor.takes_cascade([90.0, 0.0, 10.0], 1.2));
    }

    #[test]
    fn floor_shadow_uniform_cell_skip_matches_direct_probe() {
        let meshes = vec![
            // Large baked station deck (majority area -> default_cascade = false)
            quad_mesh("deck_low", MaterialKind::Baked, 10.0, [0.0, 80.0, 0.0, 80.0], 1.0),
            quad_mesh("deck_hi", MaterialKind::Baked, 18.0, [10.0, 50.0, 10.0, 50.0], 1.0),
            // Small lit bay in one corner + narrow chasm beside it
            quad_mesh("lit_bay", MaterialKind::Lit, 18.5, [28.0, 36.0, 28.0, 36.0], 1.0),
            quad_mesh("lit_trim", MaterialKind::Lit, 18.02, [14.0, 18.0, 14.0, 18.0], 1.0),
        ];
        let fast = FloorShadow::from_world(&meshes, true, true);
        assert!(fast.cell_uniform_default.iter().any(|&u| u));
        assert!(fast.cell_uniform_default.iter().any(|&u| !u));
        let mut slow = FloorShadow::from_world(&meshes, true, true);
        slow.cell_uniform_default.fill(false);
        for ix in -2..=82 {
            for iz in -2..=82 {
                if ix % 3 != 0 || iz % 3 != 0 {
                    continue;
                }
                for y in [10.0, 18.0, 19.0] {
                    let pos = [ix as f64 + 0.37, y, iz as f64 + 0.61];
                    assert_eq!(
                        fast.takes_cascade(pos, 1.2),
                        slow.takes_cascade(pos, 1.2),
                        "mismatch at {pos:?}"
                    );
                }
            }
        }
    }
}
