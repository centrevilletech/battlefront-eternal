//! Both games' soldier near rule, in third-person views: a soldier whose torso point lies nearer along the view
//! than the near distance is not drawn, and within 1.2 m past it the soldier is drawn faded with that distance,
//! never under 0.06 opacity. The cloth and the weapon it holds are drawn with the soldier's faded colour, so they
//! fade with it: a camera pressed against a wall behind a caped hero sees through the cape, and one pulled right
//! in behind the player's own soldier does not draw him at all. First-person views skip the rule.

use crate::render_bridge::Bridge;
use bfe_render::instances as draw;

/// How far past the near distance a soldier's torso point is when it is drawn whole again, in metres.
const FADE: f64 = 1.2;
/// The least opacity a fading soldier is drawn with.
const FLOOR: f64 = 0.06;

/// A soldier's torso point above its feet by posture: 1.4 m standing, 0.6 m crouched, 0.2 m prone.
pub(crate) fn torso(feet: [f64; 3], posture: usize) -> [f64; 3] {
    [feet[0], feet[1] + [1.4, 0.6, 0.2][posture.min(2)], feet[2]]
}

/// How far a soldier has faded: 0 drawn whole, 1 not drawn. `forward` is the view's unit direction, `near` its
/// near distance.
pub(crate) fn fade(torso: [f64; 3], eye: [f64; 3], forward: [f64; 3], near: f64) -> f64 {
    let depth: f64 = (0..3).map(|i| (torso[i] - eye[i]) * forward[i]).sum();
    let past = depth - near;
    if past < 0. {
        1.
    } else if past < FADE {
        1. - (past / FADE).max(FLOOR)
    } else {
        0.
    }
}

/// The view's forward direction and near distance, from the frame's projection and view matrices
/// (column-major; the view's third row is the camera's back axis).
pub(crate) fn view(projection: &[f64], view: &[f64; 16]) -> ([f64; 3], f64) {
    ([-view[2], -view[6], -view[10]], projection[14] / (projection[10] - 1.))
}

/// Build the actor list once for both eyes. A pose that crosses only one
/// lens must remain available to that eye, including a head turn away from
/// the player's normal aim. The more visible torso wins at the near plane.
pub(crate) struct Sight {
    primary: Lens,
    other: Option<Lens>,
    reflected: Option<[bfe_render::math::Frustum; 2]>,
}

struct Lens {
    frustum: bfe_render::math::Frustum,
    eye: [f64; 3],
    forward: [f64; 3],
    near: f64,
}

impl Lens {
    fn read(frame: &[f64]) -> Self {
        use bfe_render::{cameras::layout::shader_frame as f, math};
        let projection = frame[f::PROJECTION..].first_chunk::<16>().unwrap();
        let inverse = frame[f::VIEW..].first_chunk::<16>().unwrap();
        let (forward, near) = view(projection, inverse);
        Self {
            frustum: math::Frustum::from_matrix(&math::mul(projection, inverse)),
            eye: *frame[f::EYE..].first_chunk().unwrap(),
            forward,
            near,
        }
    }

    fn fade(&self, torso: [f64; 3]) -> f64 {
        fade(torso, self.eye, self.forward, self.near)
    }
}

impl Sight {
    pub fn new(frame: &[f64], eyes: Option<&[crate::scene::View; 2]>) -> Self {
        match eyes {
            Some([left, right]) => Self {
                primary: Lens::read(&left.values),
                other: Some(Lens::read(&right.values)),
                reflected: None,
            },
            None => Self { primary: Lens::read(frame), other: None, reflected: None },
        }
    }

    /// A body seen only through a reflection needs its pose and cloth, but
    /// mirrors must not move the player's eye or change third-person fades.
    pub fn with_reflections(mut self, reflected: Option<[bfe_render::math::Frustum; 2]>) -> Self {
        self.reflected = reflected;
        self
    }

    pub fn midpoint(&self) -> [f64; 3] {
        let left = self.primary.eye;
        match &self.other {
            Some(right) => std::array::from_fn(|i| (left[i] + right.eye[i]) * 0.5),
            None => left,
        }
    }

    pub fn sphere(&self, center: &[f64; 3], radius: f64) -> bool {
        self.primary.frustum.sphere(center, radius)
            || self.other.as_ref().is_some_and(|eye| eye.frustum.sphere(center, radius))
            || self.reflected.as_ref().is_some_and(|eyes| eyes.iter().any(|eye| eye.sphere(center, radius)))
    }

    pub fn fade(&self, torso: [f64; 3]) -> f64 {
        let first = self.primary.fade(torso);
        self.other.as_ref().map_or(first, |eye| first.min(eye.fade(torso)))
    }
}

/// The blend each opaque program of a fading soldier draws with in the blended pass (ordinary alpha blending,
/// depth tested and written), made once per program and sidedness.
#[derive(Default)]
pub(crate) struct Blends(Vec<(u32, bool, f64)>);

impl Blends {
    fn get(&mut self, bridge: &mut Bridge, program: u32, flags: u32) -> f64 {
        let both_sides = flags & 3 == 2;
        if let Some(&(_, _, id)) = self.0.iter().find(|b| b.0 == program && b.1 == both_sides) {
            return id;
        }
        let blend = [
            1,
            glow::FUNC_ADD,
            glow::FUNC_ADD,
            glow::SRC_ALPHA,
            glow::ONE_MINUS_SRC_ALPHA,
            glow::ONE,
            glow::ONE_MINUS_SRC_ALPHA,
        ];
        let passes = if both_sides {
            vec![program, 1, program, 0]
        } else {
            vec![program, 0]
        };
        let id = bridge.inst_add_blend(&blend, 3, glow::LEQUAL, &passes);
        bridge.actors.admit_fade(id, flags);
        let id = f64::from(id);
        self.0.push((program, both_sides, id));
        id
    }

    /// Gives the records `first..end` a fading soldier wrote how far it has faded, moving its opaque ones to the
    /// blended pass with their own programs (alpha to coverage off: the fade is the coverage there).
    pub(crate) fn apply(&mut self, bridge: &mut Bridge, first: usize, end: usize, fade: f64) {
        for r in first..end.min(draw::MAX_RECORDS) {
            let at = draw::IN_RECORDS + r * draw::REC_STRIDE;
            let (kind, program, flags) = {
                let row = &bridge.r.core.input[at..at + draw::REC_STRIDE];
                (row[draw::REC_KIND], row[draw::REC_PROGRAM] as u32, row[draw::REC_FLAGS] as u32)
            };
            let blended = match kind {
                1. => Some(draw::KIND_BLENDED),
                2. => Some(draw::KIND_BLENDED_RIGID),
                _ => None,
            };
            let blend = blended.map(|_| self.get(bridge, program, flags));
            let row = &mut bridge.r.core.input[at..at + draw::REC_STRIDE];
            row[draw::REC_FADE] = fade;
            if let (Some(kind), Some(blend)) = (blended, blend) {
                row[draw::REC_KIND] = kind;
                row[draw::REC_BLEND] = blend;
                row[draw::REC_FLAGS] = f64::from(flags & !4);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AHEAD: [f64; 3] = [0., 0., -1.];

    #[test]
    fn a_head_turn_can_reveal_a_body_in_only_one_eye() {
        use bfe_render::cameras::layout::shader_frame as f;
        use three::{CoordinateSystem, Matrix4};
        let camera = |yaw, left, right| {
            let mut v = crate::scene::View { values: [0.; f::LEN] };
            Matrix4::default()
                .make_perspective(left, right, 0.3, -0.3, 0.3, 120., CoordinateSystem::WebGL)
                .to_array(&mut v.values, f::PROJECTION);
            Matrix4::default().make_rotation_y(yaw).to_array(&mut v.values, f::VIEW);
            v
        };
        let base = camera(0., -0.3, 0.3);
        let eyes = [
            camera(std::f64::consts::PI, -0.3, 0.1),
            camera(std::f64::consts::PI, -0.1, 0.3),
        ];
        let mono = Sight::new(&base.values, None);
        let stereo = Sight::new(&base.values, Some(&eyes));
        let mirrored = Sight::new(&base.values, None)
            .with_reflections(Some(eyes.map(|eye| Lens::read(&eye.values).frustum)));
        assert_eq!(mirrored.midpoint(), mono.midpoint());
        for x in [-8., 8.] {
            let point = [x, 0., 10.];
            assert!(!mono.sphere(&point, 0.1));
            assert!(stereo.sphere(&point, 0.1));
            assert!(mirrored.sphere(&point, 0.1));
            assert_eq!(mirrored.fade(point), mono.fade(point));
            assert_eq!(mono.fade(point), 1.);
            assert_eq!(stereo.fade(point), 0.);
        }
        assert!(!stereo.sphere(&[0., 0., -5.], 0.1));
        assert!(mono.sphere(&[0., 0., -5.], 0.1));
    }

    #[test]
    fn a_soldier_fades_over_the_game_distances() {
        let eye = [0., 1.7, 0.];
        let at = |depth: f64| fade(torso([0., 0.3, -depth], 0), eye, AHEAD, 0.3);
        assert_eq!(at(0.29), 1., "nearer than the near distance: not drawn");
        assert_eq!(at(1.5), 0., "1.2 m past the near distance: whole");
        assert_eq!(at(5.), 0.);
        assert!((at(0.9) - 0.5).abs() < 1e-12, "halfway: half faded, got {}", at(0.9));
        assert!((at(0.31) - (1. - FLOOR)).abs() < 1e-12, "just past the near distance: the least opacity");
        assert!((at(0.6) - 0.75).abs() < 1e-12);
    }

    #[test]
    fn a_crouched_soldier_measures_from_its_lower_torso() {
        let eye = [0., 1.0, 0.];
        let feet = [0., 0., -1.0];
        let down = {
            let (x, y, z) = (0., -0.6f64, -0.8f64);
            let n = (x * x + y * y + z * z).sqrt();
            [x / n, y / n, z / n]
        };
        assert!(fade(torso(feet, 1), eye, down, 0.3) < fade(torso(feet, 0), eye, down, 0.3));
        assert!(fade(torso(feet, 2), eye, down, 0.3) < fade(torso(feet, 1), eye, down, 0.3), "prone: lower still");
    }

    #[test]
    fn the_view_gives_forward_and_near_distance() {
        let (near, far) = (0.3, 120.);
        let mut projection = [0.; 16];
        projection[10] = -(far + near) / (far - near);
        projection[14] = -2. * far * near / (far - near);
        let mut view = [0.; 16];
        (view[0], view[5], view[10], view[15]) = (1., 1., 1., 1.);
        let (forward, n) = super::view(&projection, &view);
        assert_eq!(forward, [-0., -0., -1.]);
        assert!((n - near).abs() < 1e-12, "near {n}");
    }
}
