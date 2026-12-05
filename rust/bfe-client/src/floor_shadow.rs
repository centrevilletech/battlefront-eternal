//! Decides per actor whether the 2005 world surface beneath it takes static
//! world shadow cascades in Enhanced mode, matching `ext-world.frag`.
//!
//! Baked world surfaces (`MaterialKind::Baked`) hold their static lighting in
//! vertex colours and never sample `cascadeMaps` (only moving-caster
//! `unitMaps`), so actors standing on baked indoor floors must not be darkened
//! by ceiling cascades either. Outdoor lit decks/stairs and shadowing terrain
//! do take building shadows, so actors standing on them keep `receiveShadow`
//! enabled and match the ground pixel for pixel.
use bfe_content_native::loader::{Blend, MaterialKind, Mesh};
use bfe_render::{
    core::{Core, MultiDraw},
    instances as I,
};
use glow::HasContext;

const MIN_CELL_SIZE: f32 = 8.0;
const MAX_GRID_DIM: usize = 256;
const MAX_DROP_M: f32 = 20.0;
const COPLANAR_EPS: f32 = 0.05;
const FALLBACK_OFFSET_M: f32 = 1.2;

#[derive(Clone, Copy)]
struct FloorTri {
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
    takes_cascade: bool,
}

impl FloorTri {
    fn xz_bounds(&self) -> (f32, f32, f32, f32) {
        let min_x = self.v0[0].min(self.v1[0]).min(self.v2[0]);
        let max_x = self.v0[0].max(self.v1[0]).max(self.v2[0]);
        let min_z = self.v0[2].min(self.v1[2]).min(self.v2[2]);
        let max_z = self.v0[2].max(self.v1[2]).max(self.v2[2]);
        (min_x, max_x, min_z, max_z)
    }

    fn sample_y(&self, x: f32, z: f32) -> Option<f32> {
        let (min_x, max_x, min_z, max_z) = self.xz_bounds();
        if x < min_x || x > max_x || z < min_z || z > max_z {
            return None;
        }
        let v0x = self.v2[0] - self.v0[0];
        let v0z = self.v2[2] - self.v0[2];
        let v1x = self.v1[0] - self.v0[0];
        let v1z = self.v1[2] - self.v0[2];
        let v2x = x - self.v0[0];
        let v2z = z - self.v0[2];
        let den = v0x * v1z - v1x * v0z;
        if den.abs() < 1e-8 {
            return None;
        }
        let inv = 1.0 / den;
        let u = (v2x * v1z - v1x * v2z) * inv;
        let v = (v0x * v2z - v2x * v0z) * inv;
        if u >= -1e-4 && v >= -1e-4 && u + v <= 1.0001 {
            Some(self.v0[1] + u * (self.v2[1] - self.v0[1]) + v * (self.v1[1] - self.v0[1]))
        } else {
            None
        }
    }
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
    tris: Vec<FloorTri>,
    offsets: Vec<u32>,
    cell_tris: Vec<u32>,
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
            tris: Vec::new(),
            offsets: Vec::new(),
            cell_tris: Vec::new(),
        }
    }

    /// Builds a deterministic 2D floor index from a 2005 map's static world
    /// meshes and primary sun flags (`sun_dynamic`: primary directional light
    /// is not flagged `static`; `sun_casts_shadow`: flagged `castShadow`).
    pub fn from_world(meshes: &[Mesh], sun_dynamic: bool, sun_casts_shadow: bool) -> Self {
        if !sun_dynamic && !sun_casts_shadow {
            return Self::constant(false);
        }
        let mut tris = Vec::new();
        let mut cascade_area = 0.0f64;
        let mut baked_area = 0.0f64;
        for mesh in meshes {
            if mesh.material.far
                || mesh.material.blend == Blend::Additive
                || mesh.name.eq_ignore_ascii_case("com_inv_col")
            {
                continue;
            }
            if let Some(surface) = &mesh.material.extended {
                if surface.glow || surface.scroll.is_some() {
                    continue;
                }
            }
            let takes_cascade = match mesh.material.kind {
                MaterialKind::Baked => false,
                MaterialKind::Terrain => sun_casts_shadow,
                MaterialKind::Lit | MaterialKind::Dynamic => true,
                MaterialKind::Unlit | MaterialKind::Sky => continue,
            };
            let geo = &mesh.geometry;
            let Some(pos_attr) = geo.attributes.iter().find(|a| a.name == "position") else {
                continue;
            };
            let norm_attr = geo.attributes.iter().find(|a| a.name == "normal");
            let double_sided = mesh.material.double_sided
                || mesh.material.extended.as_ref().is_some_and(|s| s.double_sided);
            let read_vec3 = |attr: &bfe_content_native::geometry::Attribute, v: usize| -> Option<[f32; 3]> {
                let stride = if attr.stride == 0 {
                    attr.size as usize * 4
                } else {
                    attr.stride
                };
                let base = attr.offset + v * stride;
                let buf = geo.buffers.get(attr.buffer)?;
                if base + 12 > buf.len() {
                    return None;
                }
                Some([
                    f32::from_le_bytes(buf[base..base + 4].try_into().ok()?),
                    f32::from_le_bytes(buf[base + 4..base + 8].try_into().ok()?),
                    f32::from_le_bytes(buf[base + 8..base + 12].try_into().ok()?),
                ])
            };
            for tri in geo.indices.as_chunks::<3>().0 {
                let (Some(v0), Some(v1), Some(v2)) = (
                    read_vec3(pos_attr, tri[0] as usize),
                    read_vec3(pos_attr, tri[1] as usize),
                    read_vec3(pos_attr, tri[2] as usize),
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
                let upward = if let Some(na) = norm_attr {
                    if let (Some(n0), Some(n1), Some(n2)) = (
                        read_vec3(na, tri[0] as usize),
                        read_vec3(na, tri[1] as usize),
                        read_vec3(na, tri[2] as usize),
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
                tris.push(FloorTri { v0, v1, v2, takes_cascade });
            }
        }
        Self::from_tris(tris, cascade_area, baked_area)
    }

    fn from_tris(tris: Vec<FloorTri>, cascade_area: f64, baked_area: f64) -> Self {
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
        for tri in &tris {
            let (tx0, tx1, tz0, tz1) = tri.xz_bounds();
            min_x = min_x.min(tx0);
            max_x = max_x.max(tx1);
            min_z = min_z.min(tz0);
            max_z = max_z.max(tz1);
        }
        let span = (max_x - min_x).max(max_z - min_z).max(MIN_CELL_SIZE);
        let cell = MIN_CELL_SIZE.max(span / MAX_GRID_DIM as f32);
        let inv_cell = 1.0 / cell;
        let nx = (((max_x - min_x) * inv_cell).floor() as usize + 1).clamp(1, MAX_GRID_DIM);
        let nz = (((max_z - min_z) * inv_cell).floor() as usize + 1).clamp(1, MAX_GRID_DIM);
        let cells = nx * nz;
        let mut counts = vec![0u32; cells];
        let cell_range = |tri: &FloorTri| -> (usize, usize, usize, usize) {
            let (tx0, tx1, tz0, tz1) = tri.xz_bounds();
            let ix0 = (((tx0 - min_x) * inv_cell).floor() as isize).clamp(0, nx as isize - 1) as usize;
            let ix1 = (((tx1 - min_x) * inv_cell).floor() as isize).clamp(0, nx as isize - 1) as usize;
            let iz0 = (((tz0 - min_z) * inv_cell).floor() as isize).clamp(0, nz as isize - 1) as usize;
            let iz1 = (((tz1 - min_z) * inv_cell).floor() as isize).clamp(0, nz as isize - 1) as usize;
            (ix0, ix1, iz0, iz1)
        };
        for tri in &tris {
            let (ix0, ix1, iz0, iz1) = cell_range(tri);
            for iz in iz0..=iz1 {
                for ix in ix0..=ix1 {
                    counts[iz * nx + ix] += 1;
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
        for (ti, tri) in tris.iter().enumerate() {
            let (ix0, ix1, iz0, iz1) = cell_range(tri);
            for iz in iz0..=iz1 {
                for ix in ix0..=ix1 {
                    let c = iz * nx + ix;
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
            tris,
            offsets,
            cell_tris,
        }
    }

    fn probe_point(&self, x: f32, y: f32, z: f32, head_clearance: f32) -> Option<(f32, bool)> {
        let fx = (x - self.min_x) * self.inv_cell;
        let fz = (z - self.min_z) * self.inv_cell;
        if fx < 0.0 || fz < 0.0 {
            return None;
        }
        let ix = fx.floor() as usize;
        let iz = fz.floor() as usize;
        if ix >= self.nx || iz >= self.nz {
            return None;
        }
        let cell = iz * self.nx + ix;
        let start = self.offsets[cell] as usize;
        let end = self.offsets[cell + 1] as usize;
        let max_y = y + head_clearance;
        let min_y = y - MAX_DROP_M;
        let mut best: Option<(f32, bool)> = None;
        for &ti in &self.cell_tris[start..end] {
            let tri = &self.tris[ti as usize];
            let Some(ty) = tri.sample_y(x, z) else {
                continue;
            };
            if ty > max_y || ty < min_y {
                continue;
            }
            best = match best {
                None => Some((ty, tri.takes_cascade)),
                Some((by, bc)) => {
                    if ty > by + COPLANAR_EPS {
                        Some((ty, tri.takes_cascade))
                    } else if (ty - by).abs() <= COPLANAR_EPS && !tri.takes_cascade {
                        Some((by.max(ty), false))
                    } else {
                        Some((by, bc))
                    }
                }
            };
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
            if row[I::REC_RECEIVE_SHADOW] <= 0.5 {
                continue;
            }
            if !self.any_cascade {
                row[I::REC_RECEIVE_SHADOW] = 0.0;
                continue;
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
}
