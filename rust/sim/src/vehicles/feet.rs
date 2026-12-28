//! Where a walker's feet are as its walk cycle moves them, for what they come down on. Its collision body keeps the
//! model's rest pose, so the feet are sampled here from the same clips the drawn legs use.

use super::pose::{lifted_bone, HullPose};
use bfe_content::collision::BodyTriangles;
use bfe_pose::Pose;
use three::{Matrix4, NodeId, Quaternion, Vector3};

/// How far a foot's bottom in the class record may lie from the foot in the collision mesh (m).
const FOOT_MATCH: f64 = 0.35;

/// A walker's feet come down on nobody below this pace (m/s), nor while its walk fades in or out.
const WALKING: f64 = 0.5;
const WALK_BLEND: f64 = 0.9;
/// A pace falling faster than this a second is a walker coming to a halt (m/s²).
const HALTING: f64 = 1.0;

/// A sole coming down in a step falls at least this far a tick (m); less is the body swaying over it.
const DESCENT: f64 = 5e-3;

/// One foot: its sole's middle in the frame of the bone that carries it, and how wide it is.
#[derive(Clone, Debug)]
struct Foot {
    sole: Vector3,
    radius: f64,
    /// Its leg pair.
    pair: usize,
    /// The bones from the one that carries it up to the hull's root, and whether each is the leg's own.
    chain: Vec<(usize, bool)>,
}

/// Whether a walker is really walking, from where it stood each tick.
#[derive(Clone, Copy, Debug, Default)]
struct Gait {
    at: Option<[f64; 2]>,
    pace: f64,
}

impl Gait {
    /// It stands at `at` now: whether it walked here without slowing down.
    fn steady(&mut self, at: [f64; 2], dt: f64) -> bool {
        let Some(from) = self.at.replace(at) else { return false };
        let pace = v8math::hypot(at[0] - from[0], at[1] - from[1]) / dt;
        let was = std::mem::replace(&mut self.pace, pace);
        pace >= WALKING && pace >= was - HALTING * dt
    }
}

/// A walker's feet, and the samplers their pose is worked out in (the rig's own nodes hold the guns' aim).
#[derive(Clone, Debug)]
pub struct Feet {
    feet: Vec<Foot>,
    pose: Pose,
    lift: Pose,
    gait: Gait,
    /// The walk's phase a tick ago, once it walks steadily.
    from: Option<f64>,
    phase: Option<f64>,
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
        for (n, (pair, names)) in legs.at.iter().zip(&legs.names).enumerate() {
            for (at, name) in pair.iter().zip(names) {
                let Some(leg) = p.rig.by_name.get(name).map(|i| bones[i]) else { continue };
                let Some(radius) = parts.iter().find_map(|part| part.foot_at(at)) else { continue };
                let mut under: Vec<NodeId> = Vec::new();
                p.rig.tree.traverse(leg, &mut |node| under.push(node));
                let at = Vector3::new(at[0], at[1], at[2]);
                // The leg bone nearest the foot carries it.
                let mut nearest: Option<(f64, Foot)> = None;
                for i in (0..bones.len()).filter(|&i| under.contains(&bones[i])) {
                    let chain: Vec<_> = chain(p, i).into_iter().map(|b| (b, under.contains(&bones[b]))).collect();
                    let rest = place(&chain, |b, _| (p.rig.bind_q[b], p.rig.bind_p[b]));
                    let origin = Vector3::new(rest.elements[12], rest.elements[13], rest.elements[14]);
                    let far = origin.distance_to_squared(&at);
                    if nearest.as_ref().is_none_or(|(best, _)| far < *best) {
                        let mut inverse = rest;
                        inverse.invert();
                        let mut sole = at;
                        sole.apply_matrix4(&inverse);
                        nearest = Some((far, Foot { sole, radius, pair: n, chain }));
                    }
                }
                feet.extend(nearest.map(|(_, foot)| foot));
            }
        }
        let pose = Pose::new(bones.len(), p.rig.pose_root.unwrap_or(-1));
        (!feet.is_empty()).then(|| Feet { feet, lift: pose.clone(), pose, gait: Gait::default(), from: None, phase: None })
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.feet.len()
    }

    /// The hull is somewhere else, or not walking about: the next look starts afresh.
    pub fn rest(&mut self) {
        (self.gait, self.from, self.phase) = (Gait::default(), None, None);
    }

    /// A tick has moved the hull to `at`. Whether its feet can come down on anyone: only in the full stride of a
    /// walker that gets along and is not coming to a halt, never under one that stands, turns on the spot or stops.
    pub fn step(&mut self, p: &HullPose, at: [f64; 2], dt: f64) -> bool {
        let steady = self.gait.steady(at, dt);
        self.from = self.phase.replace(p.walk_phase);
        steady && p.walk_blend >= WALK_BLEND && self.from.is_some()
    }

    /// The feet the last tick of its walk cycle brought down, with the hull placed at `matrix` and its legs lifted by
    /// `sides` (Hull's leg_side). Only the cycle counts: both looks have the same blend, lift and hull, so none of
    /// those moves a foot onto anyone.
    pub fn treads(&mut self, p: &HullPose, matrix: &Matrix4, sides: &[f64], mut each: impl FnMut(Tread)) {
        let Some(from) = self.from else { return };
        for foot in &self.feet {
            let lift = p.sample_lift(&mut self.lift, sides, foot.pair);
            // A leg mostly held up by the slope it stands on takes no step of its own.
            if lift.is_some_and(|weight| weight > 0.5) {
                continue;
            }
            let [before, now] = [from, p.walk_phase].map(|phase| {
                p.sample_walk(&mut self.pose, phase);
                self.pose.apply_out();
                let mut sole = foot.sole;
                sole.apply_matrix4(&place(&foot.chain, |b, leg| {
                    let (mut q, mut at) = if self.pose.w[b] as f64 <= 1e-6 {
                        (p.rig.bind_q[b], p.rig.bind_p[b])
                    } else {
                        let o = &self.pose.out[b * 7..b * 7 + 7];
                        (Quaternion::new(o[0], o[1], o[2], o[3]), Vector3::new(o[4], o[5], o[6]))
                    };
                    if let Some((weight, (to, there))) = lift.filter(|_| leg).and_then(|w| Some((w, lifted_bone(&self.lift, b)?))) {
                        q.slerp(&to, weight);
                        at.lerp(&there, weight);
                    }
                    (q, at)
                }));
                sole
            });
            if now.y < before.y - DESCENT {
                let mut sole = now;
                sole.apply_matrix4(matrix);
                each(Tread { sole: [sole.x, sole.y, sole.z], radius: foot.radius });
            }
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

/// A chain's lowest bone in the hull's frame, from each bone's turn and place under its parent (told whether it is
/// the leg's own).
fn place(chain: &[(usize, bool)], local: impl Fn(usize, bool) -> (Quaternion, Vector3)) -> Matrix4 {
    let one = Vector3::new(1.0, 1.0, 1.0);
    let mut out = Matrix4::default();
    for &(bone, leg) in chain.iter().rev() {
        let (q, at) = local(bone, leg);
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

#[cfg(test)]
mod tests {
    use super::Gait;

    /// The ticks a walker's feet can come down in, from its pace each tick.
    fn treading(paces: &[f64]) -> Vec<bool> {
        let (mut gait, mut z) = (Gait::default(), 0.0);
        paces.iter().map(|pace| {
            z += pace / 60.0;
            gait.steady([3.0, z], 1.0 / 60.0)
        }).collect()
    }

    #[test]
    fn a_walker_treads_only_while_it_gets_along() {
        assert_eq!(treading(&[0.0, 0.0, 0.0]), [false; 3], "standing or turning on the spot");
        assert_eq!(treading(&[1.0, 1.2, 1.4, 1.4, 1.4]), [false, true, true, true, true], "walking off");
        assert_eq!(treading(&[2.5, 2.5, 2.4, 2.2, 2.0, 1.0, 0.0]), [false, true, false, false, false, false, false], "stopping");
    }
}
