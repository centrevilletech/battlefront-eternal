//! First-person arm meshes end just outside the desktop frustum. A wide
//! tracked lens exposes the open ends, and so does a field of view wider than
//! the games' own. Join a simple cuff to the player's shoulder using its own
//! texture, draw, pose, fade and motion stream. A headset's is built with the
//! posed arm ([`Sleeve::extend`]); a desktop view's is a mesh of its own whose
//! rings are joints, for both renderers ([`Cuff`]).
use super::{draw, frame, source::Source, Actors, Row, Vertex};
use bfe_content_native::geometry::{Attribute, Geometry, Group, Scalar};
use std::collections::BTreeMap;
use three::{Matrix4, Quaternion, Vector3};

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

/// Which arm a part's bone is the forearm of: -1 left, 1 right.
pub(crate) fn side(bone: &str) -> Option<f64> {
    if bone.eq_ignore_ascii_case("bone_l_forearm") {
        Some(-1.)
    } else if bone.eq_ignore_ascii_case("bone_r_forearm") {
        Some(1.)
    } else {
        None
    }
}

/// The rings between a cuff and its shoulder: how far along, the centre, the
/// turn from the cuff's own direction and the size.
fn curve(
    cuff: Vector3, wrist: &Vector3, shoulder: Vector3, right: &Vector3, up: &Vector3, side: f64,
) -> impl Iterator<Item = (f64, Vector3, Quaternion, f64)> {
    let axis = *Vector3::default().sub_vectors(&cuff, wrist).normalize();
    // The authored animation fixes the wrist and the outgoing tangent
    // of the sleeve. Lead the elbow down and out, with enough clearance
    // for both arms across the chest even while reloading.
    let arm = cuff.distance_to(&shoulder).min(0.72);
    let first = *Vector3::default()
        .copy(&cuff)
        .add_scaled_vector(&axis, arm * 0.32);
    let second = *Vector3::default()
        .lerp_vectors(&cuff, &shoulder, 0.52)
        .add_scaled_vector(right, side * arm * 0.33)
        .add_scaled_vector(up, -arm * 0.34);
    RINGS.into_iter().map(move |(t, scale)| {
        let lerp = |a: &Vector3, b: &Vector3| *Vector3::default().lerp_vectors(a, b, t);
        let mid = lerp(&first, &second);
        let a = lerp(&lerp(&cuff, &first), &mid);
        let b = lerp(&mid, &lerp(&second, &shoulder));
        let tangent = *Vector3::default().sub_vectors(&b, &a).normalize();
        (t, lerp(&a, &b), *Quaternion::default().set_from_unit_vectors(&axis, &tangent), scale)
    })
}

/// A desktop view's closed arm end, placed from the arm part it continues.
pub(crate) struct Cuff {
    side: f64,
    center: Vector3,
    wrist: Vector3,
}

impl Cuff {
    /// The rings of the sleeve, each a joint of its mesh.
    pub(crate) const JOINTS: usize = RINGS.len();

    /// The sleeve's mesh for an arm part on `bone`, or none for a part whose
    /// end is not one plain opening (`Sleeve::measure`).
    pub(crate) fn admit(mesh: &Geometry, bone: &str) -> Option<(Self, Geometry)> {
        let side = side(bone)?;
        let whole = Group { first: 0, count: mesh.indices.len(), material: 0 };
        let mesh = Source::new(mesh, super::Surface::default(), std::iter::once(whole)).ok()?;
        let sleeve = Sleeve::measure(&mesh, side, true)?;
        let point = |i: usize| *Vector3::default().from_array_f32(&mesh.vertices[i].position, 0);
        let mean = |points: &mut dyn Iterator<Item = usize>| {
            let (mut sum, mut count) = (Vector3::default(), 0.);
            for i in points {
                sum.add(&point(i));
                count += 1.;
            }
            *sum.multiply_scalar(1. / count)
        };
        let center = mean(&mut sleeve.edges.iter().map(|edge| edge[0]));
        let wrist = mean(&mut sleeve.wrist.iter().copied());
        if !(0.10..=0.75).contains(&center.distance_to(&wrist)) {
            return None;
        }
        let (mut vertices, mut joints, mut weights) = (Vec::new(), Vec::new(), Vec::new());
        for (ring, (t, _)) in RINGS.into_iter().enumerate() {
            for (&edge, &shift) in sleeve.edges.iter().zip(&sleeve.uv_span) {
                for index in edge {
                    let radial = *point(index).sub(&center);
                    let mut out = radial;
                    out.normalize();
                    let normal = if ring == 0 { mesh.vertices[index].normal } else { [out.x, out.y, out.z].map(|x| x as f32) };
                    let uv: [f32; 2] = std::array::from_fn(|k| mesh.vertices[index].uv[k] + t as f32 * shift[k]);
                    vertices.extend([radial.x, radial.y, radial.z].map(|x| x as f32).into_iter().chain(normal).chain(uv).flat_map(f32::to_le_bytes));
                    joints.extend([ring as u16, 0, 0, 0].into_iter().flat_map(u16::to_le_bytes));
                    weights.extend([1f32, 0., 0., 0.].into_iter().flat_map(f32::to_le_bytes));
                }
            }
        }
        let attribute = |name: &str, buffer, size, scalar, stride, offset| Attribute {
            name: name.into(), buffer, size, scalar, normalized: false, stride, offset,
        };
        let geometry = Geometry {
            vertices: RINGS.len() * sleeve.edges.len() * 2,
            buffers: vec![vertices, joints, weights],
            attributes: vec![
                attribute("position", 0, 3, Scalar::Float, 32, 0),
                attribute("normal", 0, 3, Scalar::Float, 32, 12),
                attribute("uv", 0, 2, Scalar::Float, 32, 24),
                attribute("skinIndex", 1, 4, Scalar::U16, 0, 0),
                attribute("skinWeight", 2, 4, Scalar::Float, 0, 0),
            ],
            groups: vec![Group { first: 0, count: sleeve.indices.len(), material: 0 }],
            indices: sleeve.indices,
        };
        Some((Self { side, center, wrist }, geometry))
    }

    /// This frame's rings in the arm part's own frame. `part` is where the part
    /// is drawn and `view` the drawn camera's view matrix. The shoulder keeps
    /// its place under the eye, behind the picture's lower edge.
    pub(crate) fn pose(&self, part: &[f64; 16], view: &[f64; 16]) -> [[f32; 16]; Self::JOINTS] {
        let mut place = Matrix4 { elements: *part };
        place.invert();
        let mut eye = Matrix4 { elements: *view };
        eye.invert();
        place.multiply(&eye);
        let m = &place.elements;
        let [right, up, back, eye] = [0, 4, 8, 12].map(|i| Vector3::new(m[i], m[i + 1], m[i + 2]));
        let mut shoulder = eye;
        shoulder
            .add_scaled_vector(&right, self.side * 0.20)
            .add_scaled_vector(&up, -0.205)
            .add_scaled_vector(&back, 0.04);
        let mut out = [[0.; 16]; Self::JOINTS];
        if self.center.distance_to(&shoulder) < 0.04 {
            return out;
        }
        let rings = curve(self.center, &self.wrist, shoulder, &right, &up, self.side);
        for (out, (_, center, turn, scale)) in out.iter_mut().zip(rings) {
            let mut joint = Matrix4::default();
            // The last ring closes the sleeve. Keep a direction for its normals.
            let scale = scale.max(0.001);
            joint.compose(&center, &turn, &Vector3::new(scale, scale, scale));
            *out = joint.elements.map(|x| x as f32);
        }
        out
    }
}

/// A sleeve beside the arm part it continues, drawn as one more part of the view.
pub(crate) struct ArmEnd {
    /// The bone or node the arm part follows.
    pub(crate) at: usize,
    pub(crate) blended: bool,
    cuff: Cuff,
    row: Row,
}

impl ArmEnd {
    /// `row` is the arm part's own skinned row, with the sleeve's mesh.
    pub(crate) fn new(cuff: Cuff, at: usize, mut row: Row, blended: bool) -> Self {
        let identity = Matrix4::default().elements;
        row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&identity);
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&identity);
        row[draw::REC_BONES] = Cuff::JOINTS as f64;
        // Wide enough for an arm at full reach.
        row[draw::REC_SPHERE..draw::REC_SPHERE + 4].copy_from_slice(&[0., 0., 0., 4.]);
        Self { at, blended, cuff, row }
    }

    /// This frame's row, its rings written to the bone bank from `bone` on.
    pub(crate) fn place(&self, part: &[f64; 16], input: &[f64], bones: &mut [f32], bone: usize) -> Row {
        let view = input[frame::VIEW..].first_chunk().expect("a whole view matrix");
        let rings = self.cuff.pose(part, view);
        bones[bone * 16..(bone + rings.len()) * 16].copy_from_slice(rings.as_flattened());
        let mut row = self.row;
        row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(part);
        row[draw::REC_BONE_AT] = bone as f64;
        row
    }
}

/// Whether every forearm among an arm model's parts (bone, has a sleeve) can be
/// continued. False for a model without separate forearms.
pub(crate) fn closes<'a>(parts: impl Iterator<Item = (&'a str, bool)>) -> bool {
    let mut arms = [None; 2];
    for (bone, closed) in parts {
        if let Some(side) = side(bone) {
            let arm = &mut arms[usize::from(side > 0.)];
            *arm = Some(closed || *arm == Some(true));
        }
    }
    arms != [None; 2] && arms.iter().all(|arm| *arm != Some(false))
}

impl Actors {
    pub(crate) fn admit_arm(&mut self, bone: &str, row: &Row) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        let Some(side) = side(bone) else { return };
        if let Some(mesh) = catalog.geometry.get_mut(&(row[draw::REC_GEOMETRY] as u32)) {
            mesh.sleeve = Sleeve::measure(mesh, side, false).map(Box::new);
        }
    }
}

impl Sleeve {
    /// `slit`: also take a sleeve that is open along the side turned away from the
    /// eye, whose end is a chain of edges. One straight edge then closes the end.
    fn measure(mesh: &Source, side: f64, slit: bool) -> Option<Self> {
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
        if slit && edges.len() >= 3 {
            let mut starts = (0..edges.len()).filter(|&i| edges.iter().all(|e| key(e[1]) != key(edges[i][0])));
            if let (Some(first), None) = (starts.next(), starts.next()) {
                let last = edges.iter().find(|e| edges.iter().all(|next| key(next[0]) != key(e[1])))?[1];
                edges.push([last, edges[first][0]]);
            }
        }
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
        vertices.reserve(count);
        let right = Vector3::new(m[0], m[4], m[8]);
        let up = Vector3::new(0., 1., 0.);
        for (t, center, rotation, scale) in curve(cuff, &wrist, shoulder, &right, &up, self.side) {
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
