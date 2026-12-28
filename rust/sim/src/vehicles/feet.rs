//! Where a walker's feet are as its walk cycle moves them, for what they come down on. Its collision body keeps the
//! model's rest pose, so the feet are sampled here from the same clips the drawn legs use.

use super::pose::HullPose;
use bfe_content::collision::BodyTriangles;
use bfe_pose::Pose;
use three::{Matrix4, NodeId, Quaternion, Vector3};

/// How far a foot's bottom in the class record may lie from the foot in the collision mesh (m).
const FOOT_MATCH: f64 = 0.35;

/// One foot: its sole's middle in the frame of the bone that carries it, and how wide it is.
#[derive(Clone, Debug)]
struct Foot {
    sole: Vector3,
    radius: f64,
    /// The bones from the one that carries it up to the hull's root.
    chain: Vec<usize>,
    /// The sole's height when it was last looked at.
    was: Option<f64>,
}

/// A walker's feet, and the sampler their pose is worked out in (the rig's own nodes hold the guns' aim).
#[derive(Clone, Debug)]
pub struct Feet {
    feet: Vec<Foot>,
    pose: Pose,
}

/// A foot coming down this tick: its sole's middle in the world and its radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tread {
    pub sole: [f64; 3],
    pub radius: f64,
}

impl Feet {
    /// A walker's feet, each sized by the part of the collision mesh it stands for. None without legs or walk clips.
    pub fn new(p: &HullPose, shape: &BodyTriangles) -> Option<Feet> {
        let legs = p.leg_pairs.as_ref()?;
        let clips = p.clips.as_ref()?;
        if !p.has_pose || clips.left.is_none() || clips.right.is_none() {
            return None;
        }
        let parts = mesh_parts(shape);
        let bones = &p.rig.bones;
        let mut feet = Vec::new();
        for (pair, names) in legs.at.iter().zip(&legs.names) {
            for (at, name) in pair.iter().zip(names) {
                let Some(leg) = p.rig.by_name.get(name).map(|i| bones[i]) else { continue };
                let Some(radius) = parts.iter().find_map(|part| part.foot_at(at)) else { continue };
                let mut under: Vec<NodeId> = Vec::new();
                p.rig.tree.traverse(leg, &mut |node| under.push(node));
                let at = Vector3::new(at[0], at[1], at[2]);
                // The leg bone nearest the foot carries it.
                let mut nearest: Option<(f64, Foot)> = None;
                for i in (0..bones.len()).filter(|&i| under.contains(&bones[i])) {
                    let chain = chain(p, i);
                    let rest = place(&chain, |b| (p.rig.bind_q[b], p.rig.bind_p[b]));
                    let origin = Vector3::new(rest.elements[12], rest.elements[13], rest.elements[14]);
                    let far = origin.distance_to_squared(&at);
                    if nearest.as_ref().is_none_or(|(best, _)| far < *best) {
                        let mut inverse = rest;
                        inverse.invert();
                        let mut sole = at;
                        sole.apply_matrix4(&inverse);
                        nearest = Some((far, Foot { sole, radius, chain, was: None }));
                    }
                }
                feet.extend(nearest.map(|(_, foot)| foot));
            }
        }
        (!feet.is_empty()).then(|| Feet { feet, pose: Pose::new(bones.len(), p.rig.pose_root.unwrap_or(-1)) })
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.feet.len()
    }

    /// The hull is not walking about: the next look starts afresh.
    pub fn rest(&mut self) {
        for foot in &mut self.feet {
            foot.was = None;
        }
    }

    /// The feet that came down since the last call, with the hull placed at `matrix`.
    pub fn treads(&mut self, p: &HullPose, matrix: &Matrix4, mut each: impl FnMut(Tread)) {
        p.sample_walk(&mut self.pose);
        self.pose.apply_out();
        let (pose, rig) = (&self.pose, &p.rig);
        for foot in &mut self.feet {
            let placed = place(&foot.chain, |b| {
                if pose.w[b] as f64 <= 1e-6 {
                    return (rig.bind_q[b], rig.bind_p[b]);
                }
                let o = &pose.out[b * 7..b * 7 + 7];
                (Quaternion::new(o[0], o[1], o[2], o[3]), Vector3::new(o[4], o[5], o[6]))
            });
            let mut sole = foot.sole;
            sole.apply_matrix4(&placed).apply_matrix4(matrix);
            if foot.was.is_some_and(|was| sole.y < was - 1e-3) {
                each(Tread { sole: [sole.x, sole.y, sole.z], radius: foot.radius });
            }
            foot.was = Some(sole.y);
        }
    }
}

impl Tread {
    /// Whether the sole presses on a soldier's part from above: over its middle, and not yet past it.
    pub fn presses(&self, center: [f64; 3], radius: f64) -> bool {
        let (dx, dz) = (center[0] - self.sole[0], center[2] - self.sole[2]);
        dx * dx + dz * dz < self.radius * self.radius && self.sole[1] >= center[1] && self.sole[1] < center[1] + radius
    }
}

/// A bone and those above it, by bone index.
fn chain(p: &HullPose, bone: usize) -> Vec<usize> {
    let mut out = vec![bone];
    let mut node = p.rig.tree.node(p.rig.bones[bone]).parent;
    while let Some(at) = node {
        out.extend(p.rig.bones.iter().position(|&b| b == at));
        node = p.rig.tree.node(at).parent;
    }
    out
}

/// A chain's lowest bone in the hull's frame, from each bone's turn and place under its parent.
fn place(chain: &[usize], local: impl Fn(usize) -> (Quaternion, Vector3)) -> Matrix4 {
    let one = Vector3::new(1.0, 1.0, 1.0);
    let mut out = Matrix4::default();
    for &bone in chain.iter().rev() {
        let (q, at) = local(bone);
        let mut m = Matrix4::default();
        m.compose(&at, &q, &one);
        out.multiply(&m);
    }
    out
}

/// A connected part of a collision mesh: its box.
struct Part {
    min: [f64; 3],
    max: [f64; 3],
}

impl Part {
    /// Its radius, where the middle of its underside is `at`.
    fn foot_at(&self, at: &[f64; 3]) -> Option<f64> {
        let middle = [(self.min[0] + self.max[0]) / 2.0, self.min[1], (self.min[2] + self.max[2]) / 2.0];
        let near = (0..3).all(|i| (middle[i] - at[i]).abs() < FOOT_MATCH);
        near.then(|| ((self.max[0] - self.min[0]) + (self.max[2] - self.min[2])) / 4.0)
    }
}

/// A collision mesh's connected parts: triangles that share corners.
fn mesh_parts(shape: &BodyTriangles) -> Vec<Part> {
    let corner = |i: u32| {
        let at = i as usize * 3;
        [shape.positions[at], shape.positions[at + 1], shape.positions[at + 2]]
    };
    // Corners at one place are one corner, whichever triangle names them.
    let mut places: Vec<([f32; 3], u32)> = shape.indices.iter().map(|&i| (corner(i), i)).collect();
    places.sort_by(|a, b| a.0.iter().zip(&b.0).map(|(x, y)| x.total_cmp(y)).find(|o| o.is_ne()).unwrap_or(a.1.cmp(&b.1)));
    let mut parent: Vec<u32> = (0..(shape.positions.len() / 3) as u32).collect();
    fn root(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            parent[i as usize] = parent[parent[i as usize] as usize];
            i = parent[i as usize];
        }
        i
    }
    let mut join = |a: u32, b: u32| {
        let (a, b) = (root(&mut parent, a), root(&mut parent, b));
        parent[a as usize] = b;
    };
    for pair in places.windows(2) {
        if pair[0].0 == pair[1].0 {
            join(pair[0].1, pair[1].1);
        }
    }
    for t in shape.indices.as_chunks::<3>().0 {
        join(t[0], t[1]);
        join(t[1], t[2]);
    }
    let mut parts: Vec<(u32, Part)> = Vec::new();
    for &(at, i) in &places {
        let of = root(&mut parent, i);
        let slot = parts.iter().position(|(r, _)| *r == of).unwrap_or_else(|| {
            parts.push((of, Part { min: [f64::INFINITY; 3], max: [f64::NEG_INFINITY; 3] }));
            parts.len() - 1
        });
        let part = &mut parts[slot].1;
        for (k, &v) in at.iter().enumerate() {
            part.min[k] = v8math::min(part.min[k], v as f64);
            part.max[k] = v8math::max(part.max[k], v as f64);
        }
    }
    parts.into_iter().map(|(_, part)| part).collect()
}
