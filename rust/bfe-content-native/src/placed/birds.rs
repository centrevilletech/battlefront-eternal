//! Ambient mission birds. The script names a type and a size, but the
//! Naboo archives have no bird mesh. Use a small, original silhouette with
//! independently hinged wings in the two renderers' shared placement pass.
use super::{Part, Placements, VertexColours};
use crate::{geometry::Geometry, loader::{material_swbf2_extended, MaterialKind, Mesh}, BattleContent};
use bfe_content::{collision::MapCollision, GameFamily, Value};
use bfe_render::instances as draw;
use serde_json::json;
use std::rc::Rc;
use three::{Matrix4, Vector3};
use v8math::{hypot, max, min, sin, sin_cos};

const MODEL: &str = "@ambient/flock";
const COUNT: usize = 8;
const PARTS: usize = 3;

/// Metres in the bird's local frame. Forward is +Z. The second mesh is
/// mirrored around the spine for the opposite wing.
const BODY: &[[f32; 3]] = &[
    [0., 0.04, 0.34], [-0.085, 0., 0.08], [0.085, 0., 0.08],
    [0., 0.09, 0.11], [0., -0.075, 0.02], [0., 0., -0.22],
    [-0.12, 0.035, -0.39], [0.12, 0.035, -0.39],
];
const WING: &[[f32; 3]] = &[
    [0., 0., 0.135], [0.32, 0.055, 0.165], [0.73, 0., -0.08],
    [0.36, 0.025, -0.075], [0.19, 0., -0.155], [0., 0., -0.105],
];
type Shape = (&'static [[f32; 3]], &'static [u32]);
const SHAPES: [Shape; 2] = [
    (BODY, &[0,1,3, 0,3,2, 0,2,4, 0,4,1, 5,3,1, 5,2,3, 5,4,2, 5,1,4, 4,6,7]),
    (WING, &[0,1,3, 1,2,3, 0,3,4, 0,4,5]),
];

pub struct Flock {
    center: [f64; 2],
    radius: f64,
    floor: f64,
    sizes: [f64; COUNT],
}

impl Flock {
    fn read(data: &Value, bounds: &serde_json::Value, collision: &MapCollision) -> Option<Self> {
        let mut floor = data.get("minHeight")?.as_f64().filter(|y| y.is_finite())?;
        let types = data.get("types")?.as_array()?;
        if types.is_empty() || types.len() > COUNT { return None; }
        let mut sizes = [0.; COUNT];
        for (slot, kind) in sizes.iter_mut().zip(types.iter().cycle()) {
            kind.get("name")?.as_str().filter(|s| !s.is_empty() && s.len() <= 64)?;
            *slot = kind.get("scale")?.as_f64().filter(|s| *s > 0. && *s <= 4.)?;
        }
        let [x, z] = [0, 2].map(|axis| {
            let lo = bounds["min"][axis].as_f64()?;
            let hi = bounds["max"][axis].as_f64()?;
            (hi > lo).then_some(((lo + hi) * 0.5, hi - lo))
        });
        let ((x, width), (z, depth)) = (x?, z?);
        let radius = (0.14 * min(width, depth)).clamp(18., 85.);
        // Find the tallest roof overlapping the orbit once, including the
        // formation's spread and the largest wing tip. Keep a level course
        // over towers instead of snapping up and down at their edges.
        for b in collision.tri_bounds.as_chunks::<6>().0 {
            let [x0, _, z0, x1, top, z1] = b.map(f64::from);
            let near = hypot(max(max(x0 - x, x - x1), 0.), max(max(z0 - z, z - z1), 0.));
            let far = hypot(max(x - x0, x1 - x), max(z - z0, z1 - z));
            if near <= radius + 10. && far >= radius - 10. { floor = max(floor, top); }
        }
        for p in collision.terrain_positions.as_chunks::<3>().0 {
            let r = hypot(f64::from(p[0]) - x, f64::from(p[2]) - z);
            if (r - radius).abs() <= 14. { floor = max(floor, f64::from(p[1])); }
        }
        Some(Self { center: [x,z], radius, floor, sizes })
    }

    /// Append after all world props so no authored model, prop index,
    /// collision, animation or simulation row changes identity.
    pub fn admit(content: &mut BattleContent, placed: &mut Placements) -> Result<Option<Self>, String> {
        if content.family != GameFamily::Swbf2 || placed.parts.len() > 65536 - COUNT * PARTS {
            return Ok(None);
        }
        let Some(flock) = content.mission_bird_flock.as_ref().and_then(|data|
            Self::read(data, &content.map["bounds"], &content.content.collision)
        ) else { return Ok(None) };
        let mut colors = Vec::new();
        for (source, (points, indices)) in SHAPES.iter().copied().enumerate() {
            let vertices: Vec<_> = points.iter().flat_map(|&[x,y,z]| [x,y,z,0.,1.,0.,0.,0.])
                .flat_map(f32::to_le_bytes).collect();
            let index: Vec<_> = indices.iter().copied().flat_map(u32::to_le_bytes).collect();
            let record = json!({
                "vertexOffset":0,"vertexCount":points.len(),"indexOffset":0,"indexCount":indices.len(),
                "material":{"doubleSided":true,"blendMode":"opaque"}
            });
            content.models.push(Mesh {
                name: format!("{MODEL}/{source}"),
                geometry: Geometry::model(&record, &vertices, &index)?,
                material: material_swbf2_extended(record, MaterialKind::Unlit, 0, None, None)?,
            });
            let color = [0.065f32, 0.073, 0.09, 1.];
            let tint = color.repeat(points.len()).into_iter().flat_map(f32::to_le_bytes).collect();
            colors.push(Rc::new(VertexColours { light: vec![], tint }));
        }
        // The rigid mesh, bone and bind matrix must agree. The modern
        // renderer interprets differences as a local attachment offset.
        // Publish the actual pose through the shared records in apply().
        let identity = Matrix4::default().elements;
        for _ in 0..COUNT {
            for source in [0,1,1] {
                let (points, index) = SHAPES[source];
                let n = points.len();
                placed.parts.push(Part {
                    instance: usize::MAX, attachment: None, model: MODEL.into(), source,
                    geometry_key: format!("{MODEL}/{source}"), colours: Some(colors[source].clone()),
                    matrix: identity, positions: points.as_flattened().to_vec(),
                    normals: [0.,1.,0.].repeat(n), uv: vec![0.; 2*n], index: index.to_vec(),
                    joints: vec![0; 4*n], weights: [1.,0.,0.,0.].repeat(n),
                    bones: identity.map(|v| v as f32).to_vec(), bind_inverse: identity,
                    center: [0.; 3], radius: 0.8,
                });
            }
        }
        Ok(Some(flock))
    }

    fn pose(&self, i: usize, seconds: f64) -> [Matrix4; PARTS] {
        let scale = self.sizes[i];
        let rank = i.div_ceil(2) as f64;
        let side = if i.is_multiple_of(2) { 1. } else { -1. };
        let phase = i as f64 * 2.4;
        let angle = (11. * seconds - 2.6 * rank) / self.radius;
        let r = self.radius + side * rank * 1.5 + sin(seconds * 0.8 + phase) * 0.45;
        // The lowest body position is 4 m above the floor, leaving room
        // for a downstroke even at the largest admitted scale (4 × 0.73 m).
        let height = self.floor + 7. + sin(seconds * 0.6) * 2. + sin(seconds + phase);
        let (s, c) = sin_cos(angle);
        let mut body = Matrix4::default();
        body.make_rotation_y(-angle).scale(&Vector3::new(scale, scale, scale))
            .set_position(self.center[0] + r * c, height, self.center[1] + r * s);
        let beat = 0.18 + 0.79 * sin(seconds * (24. / scale.sqrt()) + phase);
        let wing = |sign| {
            let mut arm = Matrix4::default();
            arm.make_rotation_z(sign * beat).scale(&Vector3::new(sign, 1., 1.));
            arm.premultiply(&body);
            arm
        };
        [body, wing(-1.), wing(1.)]
    }

    /// One absolute-time pose for both eyes, mirrors and either backend.
    pub fn apply(&self, records: &mut [[f64; draw::REC_STRIDE]], seconds: f64) {
        let Some(rows) = records.last_chunk_mut::<{ COUNT * PARTS }>() else { return };
        for (i, bird) in rows.as_chunks_mut::<PARTS>().0.iter_mut().enumerate() {
            for (row, pose) in bird.iter_mut().zip(self.pose(i, seconds)) {
                // Keep these small silhouettes out of every shadow cascade.
                row[draw::REC_FLAGS] = f64::from(row[draw::REC_FLAGS] as u32 | draw::NO_SHADOW);
                row[draw::REC_WORLD..draw::REC_WORLD+16].copy_from_slice(&pose.elements);
            }
        }
    }
}
