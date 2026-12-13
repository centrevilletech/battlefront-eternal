//! First-person arm meshes end just outside the desktop frustum. A wide
//! tracked lens exposes the open ends. Join a simple cuff to the player's
//! shoulder using its own texture, draw, pose, fade and motion stream.
use super::{draw, frame, source::Source, Actors, Row, Vertex};
use std::collections::BTreeMap;
use three::{Quaternion, Vector3};

#[cfg(test)]
mod tests;
mod texture;

pub(super) const REACH: f64 = 0.85;
// A matched sleeve reaches inside the torso, behind the original camera.
pub(super) const ATTACHED_REACH: f64 = REACH + 0.4;
// Cubic arc parameter and radius relative to the cuff. Preserve the
// forearm section, turn into a crease, then round the shoulder into the suit.
const RINGS: [(f64, f64); 13] = [
    (0., 1.),
    (0.08, 1.),
    (0.18, 1.04),
    (0.26, 1.),
    (0.31, 0.92),
    (0.355, 0.88),
    (0.40, 0.97),
    (0.47, 1.12),
    (0.60, 1.21),
    (0.77, 1.25),
    (0.88, 1.28),
    (0.955, 1.06),
    (1., 0.),
];

pub(super) struct Sleeve {
    side: f64,
    edges: Vec<[usize; 2]>,
    wrist: Vec<usize>,
    uv_span: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

impl Actors {
    pub(crate) fn admit_arm(&mut self, bone: &str, row: &Row) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        let side = if bone.eq_ignore_ascii_case("bone_l_forearm") {
            -1.
        } else if bone.eq_ignore_ascii_case("bone_r_forearm") {
            1.
        } else {
            return;
        };
        if let Some(mesh) = catalog.geometry.get_mut(&(row[draw::REC_GEOMETRY] as u32)) {
            mesh.sleeve = Sleeve::measure(mesh, side).map(Box::new);
        }
    }
}

impl Sleeve {
    fn measure(mesh: &Source, side: f64) -> Option<Self> {
        // Only extend a rigid, single-material arm with one closed boundary.
        // Preserve fully modelled, deforming and unknown modded parts verbatim.
        if mesh.groups.len() != 1
            || mesh.vertices.len() > 512
            || mesh.indices.len() > 4096
            || mesh
                .vertices
                .iter()
                .any(|v| v.position.iter().any(|x| !x.is_finite() || x.abs() > 1.))
            || mesh
                .skin
                .iter()
                .any(|s| s.joints[0] != mesh.skin[0].joints[0] || s.weights != [1., 0., 0., 0.])
        {
            return None;
        }
        let tip = mesh
            .vertices
            .iter()
            .map(|v| v.position[2])
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))?;
        if !(0.16..=0.62).contains(&tip.abs()) {
            return None;
        }
        let wrist = mesh
            .vertices
            .iter()
            .enumerate()
            .filter_map(|(i, v)| ((v.position[2] - tip).abs() < 0.025).then_some(i))
            .collect();
        // Weld only for connectivity. Keeping both original vertex indices
        // per edge avoids interpolating across an authored UV seam.
        let key = |i: usize| {
            mesh.vertices[i]
                .position
                .map(|x| (x * 100_000.).round() as i32)
        };
        let mut boundary = BTreeMap::new();
        for &[a, b, c] in mesh.indices.as_chunks::<3>().0 {
            for [u, v] in [[a, b], [b, c], [c, a]] {
                let edge = [u as usize, v as usize];
                if edge
                    .iter()
                    .any(|&i| mesh.vertices[i].position[2] * tip.signum() >= -0.003)
                {
                    continue;
                }
                let [p, q] = edge.map(key);
                if p != q {
                    boundary
                        .entry((p.min(q), p.max(q)))
                        .and_modify(|e| *e = None)
                        .or_insert(Some(edge));
                }
            }
        }
        let mut edges: Vec<_> = boundary.into_values().flatten().collect();
        if !(4..=12).contains(&edges.len()) {
            return None;
        }
        for i in 1..edges.len() {
            let end = key(edges[i - 1][1]);
            if edges[..i].iter().any(|e| key(e[0]) == end) {
                return None;
            }
            let next = edges[i..].iter().position(|e| key(e[0]) == end)?;
            edges.swap(i, i + next);
        }
        if key(edges.last()?[1]) != key(edges[0][0]) {
            return None;
        }

        let stride = 2 * edges.len() as u32;
        let mut indices = Vec::new();
        for ring in 0..RINGS.len() as u32 - 1 {
            for slot in (0..stride).step_by(2) {
                let a = ring * stride + slot;
                // The first triangle traverses the authored edge backwards.
                indices.extend([a + 1, a, a + stride]);
                if ring + 2 < RINGS.len() as u32 {
                    indices.extend([a + 1, a + stride, a + stride + 1]);
                }
            }
        }
        Some(Self {
            side,
            wrist,
            uv_span: texture::strips(mesh, &edges),
            edges,
            indices,
        })
    }

    pub(super) fn extend(
        &self,
        vertices: &mut Vec<Vertex>,
        base: usize,
        input: &[f64],
        shoulders: Option<[[f64; 3]; 2]>,
        index_count: usize,
    ) -> Option<(u32, &[u32])> {
        let count = self.edges.len() * 2 * RINGS.len();
        let start = vertices.len();
        u32::try_from(start.checked_add(count)?).ok()?;
        u32::try_from(index_count.checked_add(self.indices.len())?).ok()?;
        let point = |i: usize| *Vector3::default().from_array_f32(&vertices[base + i].position, 0);
        let mut cuff = Vector3::default();
        for &[a, _] in &self.edges {
            cuff.add(&point(a));
        }
        cuff.multiply_scalar(1. / self.edges.len() as f64);
        let mut wrist = Vector3::default();
        for &i in &self.wrist {
            wrist.add(&point(i));
        }
        wrist.multiply_scalar(1. / self.wrist.len() as f64);
        // The untracked body basis is shared by both eyes. Turning or
        // translating the headset must not drag the player's arms along.
        let m = &input[frame::VIEW..];
        let [x, y, z] = [0, 1, 2].map(|i| {
            input[frame::EYE + i] + m[4 * i] * self.side * 0.20 - m[4 * i + 1] * 0.205
                + m[4 * i + 2] * 0.04
        });
        let fallback = Vector3::new(x, y, z);
        let anchor = shoulders
            .map(|pair| {
                let [a, b, c] = pair[usize::from(self.side > 0.)];
                Vector3::new(a, b, c)
            })
            .filter(|anchor| anchor.distance_to(&cuff) <= ATTACHED_REACH);
        let shoulder = anchor.unwrap_or(fallback);
        let limit = if anchor.is_some() {
            ATTACHED_REACH
        } else {
            REACH
        };
        let reach = cuff.distance_to(&shoulder);
        if !(0.04..=limit).contains(&reach) || !(0.10..=0.75).contains(&cuff.distance_to(&wrist)) {
            return None;
        }
        let axis = *Vector3::default().sub_vectors(&cuff, &wrist).normalize();
        // The authored animation fixes the wrist and the outgoing tangent
        // of the sleeve. Lead the elbow down and out, with enough clearance
        // for both arms across the chest even while reloading.
        let arm = reach.min(0.72);
        let first = *Vector3::default()
            .copy(&cuff)
            .add_scaled_vector(&axis, arm * 0.32);
        let second = *Vector3::default()
            .lerp_vectors(&cuff, &shoulder, 0.52)
            .add_scaled_vector(&Vector3::new(m[0], m[4], m[8]), self.side * arm * 0.33)
            .add_scaled_vector(&Vector3::new(0., 1., 0.), -arm * 0.34);
        vertices.reserve(count);
        for (t, scale) in RINGS {
            let lerp = |a: &Vector3, b: &Vector3| *Vector3::default().lerp_vectors(a, b, t);
            let mid = lerp(&first, &second);
            let a = lerp(&lerp(&cuff, &first), &mid);
            let b = lerp(&mid, &lerp(&second, &shoulder));
            let center = lerp(&a, &b);
            let tangent = *Vector3::default().sub_vectors(&b, &a).normalize();
            let rotation = *Quaternion::default().set_from_unit_vectors(&axis, &tangent);
            for (&edge, &shift) in self.edges.iter().zip(&self.uv_span) {
                for index in edge {
                    let mut v = vertices[base + index];
                    if t > 0. {
                        for (uv, span) in v.uv.iter_mut().zip(shift) {
                            *uv += t as f32 * span;
                        }
                        let mut radial = Vector3::default();
                        radial
                            .from_array_f32(&v.position, 0)
                            .sub(&cuff)
                            .apply_quaternion(&rotation);
                        let pos = *Vector3::default()
                            .copy(&center)
                            .add_scaled_vector(&radial, scale);
                        v.position = [pos.x, pos.y, pos.z].map(|x| x as f32);
                        radial.normalize();
                        v.normal = [radial.x, radial.y, radial.z].map(|x| x as f32);
                    }
                    vertices.push(v);
                }
            }
        }
        Some((start as u32, &self.indices))
    }
}
