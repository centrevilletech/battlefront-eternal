//! OpenXR LOCAL and the game camera both use metres, +Y up and -Z forward.
//! Each eye starts from the same published view. Head motion never feeds back
//! into the player's camera, simulation or input.
use super::xr::Eye;
use crate::scene::View;
use bfe_render::cameras::layout::shader_frame as frame;
use three::{Matrix4, Quaternion, Vector3};

#[derive(Clone, Default)]
pub(super) struct Tracking {
    origin: Option<[f64; 3]>,
}

impl Tracking {
    pub(super) fn reset(&mut self) {
        self.origin = None;
    }

    pub(super) fn views(&mut self, base: &View, eyes: [Eye; 2]) -> Result<[View; 2], String> {
        let mut camera = Matrix4::default();
        camera.from_array(&base.values, frame::VIEW).invert();
        let p = &base.values[frame::PROJECTION..];
        // Three returns a zero matrix for a singular inverse. Only a valid
        // perspective camera supplies the depth range for the eye lenses.
        if camera.elements[15] == 0.
            || p[10] >= -1.
            || p[11] != -1.
            || p[14] >= 0.
            || p[15] != 0.
            || !base.values[..frame::TIME].iter().all(|v| v.is_finite())
        {
            return Err("OpenXR needs a valid perspective camera".into());
        }
        // Remove the initial room position (including seated/standing height)
        // but keep both eye offsets, then follow subsequent movement 1:1.
        let origin = self.origin.unwrap_or_else(|| {
            std::array::from_fn(|i| {
                (f64::from(eyes[0].position[i]) + f64::from(eyes[1].position[i])) * 0.5
            })
        });
        let [left, right] = eyes.map(|eye| eye_view(base, &camera, origin, eye));
        let views = [left?, right?];
        // A bad pose in either eye must not become the permanent centre.
        self.origin = Some(origin);
        Ok(views)
    }
}

fn pose(eye: Eye, origin: [f64; 3]) -> Result<Matrix4, String> {
    let [x, y, z, w] = eye.orientation.map(f64::from);
    let mut rotation = Quaternion::new(x, y, z, w);
    let norm = rotation.length_sq();
    if !norm.is_finite() || norm <= f64::EPSILON || !eye.position.iter().all(|v| v.is_finite()) {
        return Err("OpenXR returned an invalid eye pose".into());
    }
    let [x, y, z] = eye.position.map(f64::from);
    let offset = Vector3::new(x - origin[0], y - origin[1], z - origin[2]);
    let mut transform = Matrix4::default();
    transform.compose(&offset, rotation.normalize(), &Vector3::new(1., 1., 1.));
    Ok(transform)
}

fn lens(p: &mut [f64], eye: Eye) -> Result<(), String> {
    // Perspective bounds at unit distance. The near factor cancels, so the
    // player's near and far clip coefficients stay bit-for-bit unchanged.
    if !eye
        .fov
        .iter()
        .all(|v| v.abs() < std::f32::consts::FRAC_PI_2)
    {
        return Err("OpenXR returned an invalid field of view".into());
    }
    let [left, right, up, down] = eye.fov.map(|v| f64::from(v).tan());
    let (width, height) = (right - left, up - down);
    if width <= f64::EPSILON || height <= f64::EPSILON {
        return Err("OpenXR returned an empty or reversed field of view".into());
    }
    p[0] = 2. / width;
    p[5] = 2. / height;
    p[8] = (right + left) / width;
    p[9] = (up + down) / height;
    Ok(())
}

/// Menu tracking is relative to VIEW. The runtime has already removed the
/// room transform, so keep each eye's offset and optical cant unmodified.
pub(super) fn menu_extent(aspect: f32, eyes: Option<[Eye; 2]>) -> [f32; 2] {
    use super::eye_hud::panel;
    use bfe_render::math::mul;
    let aspect = if aspect.is_finite() && aspect > 0. {
        f64::from(aspect)
    } else {
        1.
    };
    let plane = panel::plane(aspect);
    let scale = eyes.and_then(|pair| {
        let [left, right] = pair.map(|eye| {
            let mut view = pose(eye, [0.; 3]).ok()?;
            let mut projection = [0.; 16];
            projection[11] = -1.;
            lens(&mut projection, eye).ok()?;
            let clip = mul(&projection, &view.invert().elements);
            Some(mul(&clip, &plane.elements))
        });
        panel::fit(&[left?, right?])
    });
    // A temporary tracking gap must not hide setup or loading. Leave extra
    // margin when the runtime has no usable VIEW-relative optics.
    let scale = scale.unwrap_or(0.65);
    [0, 5].map(|i| (2. * scale * plane.elements[i]) as f32)
}

fn eye_view(base: &View, camera: &Matrix4, origin: [f64; 3], eye: Eye) -> Result<View, String> {
    let mut view = *base;
    // The runtime already applied the head rotation to each eye position.
    // Transform the entire eye pose from LOCAL to world space exactly once.
    let mut world = pose(eye, origin)?;
    world.premultiply(camera);
    view.values[frame::EYE..frame::EYE + 3].copy_from_slice(&world.elements[12..15]);
    world.invert().to_array(&mut view.values, frame::VIEW);

    lens(&mut view.values[frame::PROJECTION..], eye)?;
    if !view.values[..frame::TIME]
        .iter()
        .all(|&v| (v as f32).is_finite())
    {
        return Err("OpenXR eye matrix exceeds the shader range".into());
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use three::CoordinateSystem;

    fn camera(yaw: f64) -> View {
        let mut view = View {
            values: [0.; frame::LEN],
        };
        let mut m = Matrix4::default();
        m.make_perspective(-0.4, 0.4, 0.3, -0.3, 0.3, 411., CoordinateSystem::WebGL)
            .to_array(&mut view.values, frame::PROJECTION);
        m.make_rotation_y(yaw)
            .set_position(2., 3., -4.)
            .invert()
            .to_array(&mut view.values, frame::VIEW);
        view.values[frame::EYE..frame::EYE + 3].copy_from_slice(&[2., 3., -4.]);
        view.values[frame::TIME] = 23.;
        view.values[frame::SUN_DIRECTION] = 0.5;
        view
    }

    fn eyes() -> [Eye; 2] {
        [-0.032, 0.032].map(|x| Eye {
            position: [x, 1.7, -2.],
            orientation: [0., 0., 0., 1.],
            fov: [-0.9, 0.6, 0.7, -0.8],
        })
    }

    fn close(actual: &[f64], expected: &[f64]) {
        assert_eq!(actual.len(), expected.len());
        for (a, b) in actual.iter().zip(expected) {
            assert!((a - b).abs() < 1e-6, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn eye_separation_and_room_translation_are_in_metres_in_player_space() {
        let base = camera(std::f64::consts::FRAC_PI_2);
        let mut tracking = Tracking::default();
        let mut pair = eyes();
        let [left, right] = tracking.views(&base, pair).unwrap();
        let position = |view: View| [0, 1, 2].map(|i| view.values[frame::EYE + i]);
        close(&position(left), &[2., 3., -3.968]);
        close(&position(right), &[2., 3., -4.032]);
        for eye in &mut pair {
            eye.position[0] += 0.25;
            eye.position[1] -= 0.1;
            eye.position[2] -= 0.5;
        }
        let ([left, right], calls) =
            bfe_test_alloc::measure_thread(|| tracking.views(&base, pair).unwrap());
        assert_eq!(calls, 0);
        close(&position(left), &[1.5, 2.9, -4.218]);
        close(&position(right), &[1.5, 2.9, -4.282]);
        close(&position(base), &[2., 3., -4.]);
    }

    #[test]
    fn recenter_replaces_the_room_baseline_but_preserves_eye_offsets_and_motion() {
        let base = camera(0.);
        let mut tracking = Tracking::default();
        tracking.views(&base, eyes()).unwrap();
        tracking.reset();
        let mut pair = eyes();
        let half = std::f32::consts::FRAC_1_SQRT_2;
        for eye in &mut pair {
            eye.position = [1., 0.2, -eye.position[0]];
            eye.orientation = [0., half, 0., half];
        }
        let mut invalid = pair;
        invalid[1].orientation = [0.; 4];
        assert!(tracking.views(&base, invalid).is_err());
        assert_eq!(tracking.origin, None);
        let [left, right] = tracking.views(&base, pair).unwrap();
        close(&left.values[frame::EYE..frame::TIME], &[2., 3., -3.968]);
        close(&right.values[frame::EYE..frame::TIME], &[2., 3., -4.032]);
        for eye in &mut pair {
            eye.position[0] += 0.25;
        }
        let moved = tracking.views(&base, pair).unwrap();
        close(
            &moved[0].values[frame::EYE..frame::TIME],
            &[2.25, 3., -3.968],
        );
    }

    #[test]
    fn head_pitch_is_relative_to_the_turned_player() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let mut pair = eyes();
        // Look straight up. The runtime also gives the right eye its own
        // orientation so the two optical axes can differ.
        pair[0].orientation = [half, 0., 0., half];
        let [left, right] = Tracking::default()
            .views(&camera(std::f64::consts::FRAC_PI_2), pair)
            .unwrap();
        for (view, forward) in [(left, [0., 1., 0.]), (right, [-1., 0., 0.])] {
            let mut matrix = Matrix4::default();
            matrix.from_array(&view.values, frame::VIEW);
            let mut point = Vector3::default();
            point.from_array(&view.values, frame::EYE);
            point
                .add(&Vector3::new(forward[0], forward[1], forward[2]))
                .apply_matrix4(&matrix);
            close(&[point.x, point.y, point.z], &[0., 0., -1.]);
        }
    }

    #[test]
    fn turning_the_head_does_not_rotate_the_runtime_eye_offsets_twice() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let mut pair = eyes();
        for eye in &mut pair {
            eye.orientation = [0., half, 0., half];
            // A 90-degree yaw puts the line between the eyes along Z.
            eye.position = [0., 1.7, -eye.position[0]];
        }
        let [left, right] = Tracking::default().views(&camera(0.), pair).unwrap();
        close(&left.values[frame::EYE..frame::TIME], &[2., 3., -3.968]);
        close(&right.values[frame::EYE..frame::TIME], &[2., 3., -4.032]);
    }

    #[test]
    fn asymmetric_optical_edges_map_to_clip_edges_and_keep_depth_and_lighting() {
        let base = camera(0.);
        let mut pair = eyes();
        pair[1].fov = [-0.6, 0.9, 0.8, -0.7];
        let views = Tracking::default().views(&base, pair).unwrap();
        for (view, eye) in views.iter().zip(pair) {
            let p = &view.values[frame::PROJECTION..];
            let [l, r, u, d] = eye.fov.map(|v| f64::from(v).tan());
            close(&[l * p[0] - p[8], r * p[0] - p[8]], &[-1., 1.]);
            close(&[d * p[5] - p[9], u * p[5] - p[9]], &[-1., 1.]);
            assert_eq!(&p[10..16], &base.values[10..16]);
            assert_eq!(&view.values[frame::TIME..], &base.values[frame::TIME..]);
        }
    }

    #[test]
    fn bad_stereo_pairs_cannot_set_or_poison_the_tracking_origin() {
        let base = camera(0.);
        let mut tracking = Tracking::default();
        let mut pair = eyes();
        pair[1].orientation = [0.; 4];
        assert!(tracking.views(&base, pair).is_err());
        let mut pair = eyes();
        pair[0].position[0] = f32::NAN;
        assert!(tracking.views(&base, pair).is_err());
        let mut pair = eyes();
        for fov in [
            [0.; 4],
            [0.9, -0.9, 0.8, -0.7],
            [-0.7, 0.8, f32::INFINITY, -0.7],
        ] {
            pair[1].fov = fov;
            assert!(tracking.views(&base, pair).is_err());
        }
        let mut singular = base;
        singular.values[frame::VIEW..frame::VIEW + 16].fill(0.);
        assert!(tracking.views(&singular, eyes()).is_err());
        assert_eq!(tracking.origin, None);
        tracking.views(&base, eyes()).unwrap();
        let origin = tracking.origin;
        assert!(tracking.views(&base, pair).is_err());
        assert_eq!(tracking.origin, origin);
    }
}
