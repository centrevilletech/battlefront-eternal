//! How far a drawn body reaches, for the sphere it is culled by. It is measured from the body's own mesh and
//! clips when they load, so a mod's bodies and clips are measured as the original's are.
use crate::js_max;
use three::{Matrix4, Vector3};

/// The farthest reach any body is given (metres), whatever its files say.
const MOST: f64 = 10.;
/// What two keys of a clip, and the blend out of the pose before it, may add to the measured poses (metres).
pub const MARGIN: f64 = 0.05;

/// What hangs on each joint of a body.
#[derive(Clone, Copy, Default)]
struct Part {
    /// The joint's place at rest.
    at: Vector3,
    /// The sphere of its vertices, in its own frame.
    centre: Vector3,
    radius: f64,
    skinned: bool,
    /// The farthest thing it carries, from the joint itself.
    arm: f64,
}

/// A body's vertices and what it wears, by joint.
#[derive(Clone)]
pub struct Flesh(Vec<Part>);

impl Flesh {
    /// Vertices of the mesh at rest with the joint each follows, on joints that rest at `bind`.
    pub fn new(bind: &[Matrix4], vertices: impl Iterator<Item = (usize, Vector3)> + Clone) -> Self {
        let mut parts = vec![Part::default(); bind.len()];
        let mut boxes = vec![three::Box3::default(); bind.len()];
        let own: Vec<_> = bind.iter().map(|m| *m.clone().invert()).collect();
        let local = vertices.filter(|v| v.0 < bind.len()).map(|(joint, mut v)| {
            v.apply_matrix4(&own[joint]);
            (joint, v)
        });
        for (joint, v) in local.clone() {
            boxes[joint].expand_by_point(&v);
        }
        for ((part, bounds), m) in parts.iter_mut().zip(&boxes).zip(bind) {
            part.at.set_from_matrix_position(m);
            part.skinned = !bounds.is_empty();
            if part.skinned {
                bounds.get_center(&mut part.centre);
            }
        }
        for (joint, v) in local {
            let part = &mut parts[joint];
            part.radius = js_max(part.radius, v.distance_to(&part.centre));
            part.arm = js_max(part.arm, v.length() * bind[joint].get_max_scale_on_axis());
        }
        Self(parts)
    }

    /// A thing worn or held at `joint` that reaches `arm` from it.
    pub fn wear(&mut self, joint: usize, arm: f64) {
        if let Some(part) = self.0.get_mut(joint) {
            part.arm = js_max(part.arm, arm);
        }
    }

    /// The farthest any of it can be from the joint `pivot` however the body turns and bends. `lengths` are the
    /// longest distances its clips put between a joint and its parent, where longer than at rest.
    pub fn turned(&self, pivot: usize, parent: impl Fn(usize) -> Option<usize>, lengths: &[f64]) -> f64 {
        let up = |from: usize| std::iter::successors(Some(from), |&i| parent(i)).take(self.0.len());
        let length = |i: usize| {
            let rest = parent(i).map_or(0., |p| self.0[i].at.distance_to(&self.0[p].at));
            js_max(rest, lengths.get(i).copied().unwrap_or(0.))
        };
        let mut most = 0.;
        for (joint, part) in self.0.iter().enumerate().filter(|(_, part)| part.arm > 0.) {
            // Up from this joint to the first one the pivot hangs from, and down to the pivot.
            let Some(meet) = up(joint).find(|&i| up(pivot).any(|p| p == i)) else { continue };
            let path = |from| up(from).take_while(|&i| i != meet).map(length).sum::<f64>();
            most = js_max(most, path(joint) + path(pivot) + part.arm);
        }
        most
    }

    /// The farthest vertex from `from` with the joints at `world`.
    pub fn farthest(&self, world: &[Matrix4], from: &Vector3) -> f64 {
        let mut most = 0.;
        for (part, m) in self.0.iter().zip(world).filter(|(part, _)| part.skinned) {
            let mut centre = part.centre;
            centre.apply_matrix4(m);
            most = js_max(most, centre.distance_to(from) + part.radius * m.get_max_scale_on_axis());
        }
        most
    }
}

/// What a sphere of `radius` lacks to hold a body that reaches `reach`: nothing where it is wide enough.
pub fn extra(reach: f64, radius: f64) -> f64 {
    if reach <= radius {
        return 0.;
    }
    let reach = reach + MARGIN;
    if reach < MOST { reach - radius } else { MOST - radius }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64) -> Matrix4 {
        let mut m = Matrix4::default();
        m.elements[12..14].copy_from_slice(&[x, y]);
        m
    }

    #[test]
    fn a_body_reaches_along_its_limbs_from_the_joint_it_turns_about() {
        // Feet, pelvis, neck, hand. The hand hangs from the neck, the foot's vertex from the root.
        let bind = [at(0., 0.), at(0., 1.), at(0., 1.5), at(0.5, 1.5)];
        let parent = |i: usize| [None, Some(0), Some(1), Some(2)][i];
        let vertices = [(0, Vector3::new(0., -0.1, 0.)), (3, Vector3::new(0.7, 1.5, 0.)), (3, Vector3::new(0.5, 1.5, 0.))];
        let mut flesh = Flesh::new(&bind, vertices.into_iter());
        // 0.5 of spine, 0.5 of arm and 0.2 of hand; the feet are 1.1 away.
        assert!((flesh.turned(1, parent, &[]) - 1.2).abs() < 1e-9);
        // A clip that holds the feet a metre and a half under the pelvis.
        assert!((flesh.turned(1, parent, &[0., 1.5]) - 1.6).abs() < 1e-9);
        flesh.wear(3, 0.9);
        flesh.wear(99, 5.);
        assert!((flesh.turned(1, parent, &[]) - 1.9).abs() < 1e-9);
        // As it stands, the hand's vertices are what is farthest from the feet. What it holds is not a vertex.
        let stands = flesh.farthest(&bind, &Vector3::default());
        assert!((stands - (0.6f64.hypot(1.5) + 0.1)).abs() < 1e-9, "{stands}");
    }

    #[test]
    fn a_sphere_grows_only_for_a_body_outside_it_and_never_without_limit() {
        assert_eq!(extra(2.2, 2.2), 0.);
        assert!((extra(3.2, 2.2) - 1. - MARGIN).abs() < 1e-9);
        for bad in [1e9, f64::INFINITY, f64::NAN] {
            assert_eq!(extra(bad, 2.2), MOST - 2.2);
        }
    }
}
