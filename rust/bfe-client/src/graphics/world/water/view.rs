//! Lens-dependent policy for the main, distant and reflected water passes.
use super::publication::{Frame, Mode, Quality, Source};
use crate::{scene::View, water_host::camera_range};
use bfe_environment::{
    layout::{water_view as input, water_view_result as out},
    surface_math::V8,
};
use bfe_render::{cameras::layout::shader_frame as camera, math};

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Survey {
    pub near: bool,
    pub far: bool,
    pub size: [u32; 2],
    pub range: [f32; 2],
    pub distortion: f32,
}

pub(super) fn eye(view: &View) -> [f64; 3] {
    std::array::from_fn(|i| view.values[camera::EYE + i])
}

/// A view of the actual published projection, including each eye's optical
/// centre. The shared policy uses a symmetric far frustum, so query that bank
/// with its own projection when either the lens or temporal sample is shifted.
pub(super) fn survey(
    source: &Source,
    mode: Mode,
    view: &View,
    size: [u32; 2],
    offset: [f32; 2],
    bumps: bool,
) -> Survey {
    if mode.ocean {
        return Survey::default();
    }
    let mut policy = source.policy.borrow_mut();
    let mut projection = *view.values[..16].first_chunk::<16>().unwrap();
    let [near, _] = camera_range(&projection);
    for column in projection.as_chunks_mut::<4>().0 {
        column[0] += f64::from(offset[0]) * column[3];
        column[1] += f64::from(offset[1]) * column[3];
    }
    let (scale, max_size) = mode.quality.limits();
    let p = &mut policy.input;
    p[input::FAR] = source.far;
    p[input::FADE..input::FADE + 2].copy_from_slice(&view.values[camera::FADE..][..2]);
    p[input::AUTHORED_FAR] = source.far;
    p[input::WATER_FAR] = source.water_far;
    p[input::NEAR] = near;
    p[input::FOV] = 2. * projection[5].recip().atan().to_degrees();
    p[input::ASPECT] = projection[5] / projection[0];
    p[input::INVERSE..input::INVERSE + 16].copy_from_slice(&view.values[camera::VIEW..][..16]);
    p[input::PROJECTION..input::PROJECTION + 16].copy_from_slice(&projection);
    p[input::SCALE] = scale;
    p[input::MAX_SIZE] = max_size;
    p[input::SIZE] = f64::from(size[0].max(1));
    p[input::SIZE + 1] = f64::from(size[1].max(1));
    p[input::LEVEL] = mode.level;
    p[input::EYE_Y] = view.values[camera::EYE + 1];
    p[input::HAS_BUMPS] = f64::from(bumps);
    p[input::PLANAR] = f64::from(mode.quality == Quality::Ultra);
    policy.update::<V8>();
    let r = policy.result;
    let end = r[out::RANGE + 1];
    let mut far = r[out::FAR_VISIBLE] != 0.;
    if (projection[8] != 0. || projection[9] != 0.)
        && end > r[out::RANGE]
        && r[out::UNDERWATER] == 0.
        && set_range(&mut projection, near.max(0.1), end)
    {
        policy.input[input::PROJECTION..input::PROJECTION + 16].copy_from_slice(&projection);
        policy.input[input::FAR] = 0.;
        policy.update::<V8>();
        far = policy.result[out::NEAR_VISIBLE] != 0.;
    }
    Survey {
        near: r[out::NEAR_VISIBLE] != 0.,
        far,
        range: [r[out::RANGE] as f32, end as f32],
        size: std::array::from_fn(|i| (r[out::DIMENSIONS + i] as u32).max(1)),
        distortion: r[out::DISTORT] as f32,
    }
}

fn set_range(projection: &mut [f64; 16], near: f64, far: f64) -> bool {
    if !(near.is_finite() && far.is_finite() && near > 0. && far > near) {
        return false;
    }
    projection[10] = -(far + near) / (far - near);
    projection[14] = -2. * far * near / (far - near);
    true
}

#[derive(Clone, Copy)]
pub(super) struct Reflection {
    pub plain: [f64; 16],
    pub clipped: [f64; 16],
    pub view: [f64; 16],
    pub eye: [f64; 3],
    pub projection_view: [f32; 16],
}

/// Reflect the eye and its local up/forward in the water plane. Negating
/// camera X restores the original winding and mirrors an asymmetric lens's
/// horizontal shift. Clip in GL space, before the common WGSL depth remap.
pub(super) fn reflected(main: &View, mode: Mode, far: f64) -> Option<Reflection> {
    let mut plain = *main.values[..16].first_chunk::<16>()?;
    let [main_near, main_far] = camera_range(&plain);
    let near = if mode.quality == Quality::Ultra {
        main_near
    } else {
        2.
    };
    // The camera publication falls back to the main far plane on a map
    // without a separate far range. Its sky and Ultra actors still reflect.
    let far = if far == 0. { main_far } else { far };
    if !set_range(&mut plain, near, far) || plain[0] == 0. || plain[5] == 0. {
        return None;
    }
    plain[8] = -plain[8];
    let mut eye = eye(main);
    eye[1] = 2. * mode.level - eye[1];
    let mut view = *main.values[camera::VIEW..].first_chunk::<16>()?;
    for row in 0..3 {
        view[12 + row] += 2. * mode.level * view[4 + row];
        view[4 + row] = -view[4 + row];
    }
    for column in view.as_chunks_mut::<4>().0 {
        column[0] = -column[0];
    }
    // Plane (0, 1, 0, -level) in the reflected camera's coordinate system.
    let plane = [view[4], view[5], view[6], eye[1] - mode.level];
    let sign = |v: f64| if v == 0. { v } else { v.signum() };
    let corner = [
        (sign(plane[0]) + plain[8]) / plain[0],
        (sign(plane[1]) + plain[9]) / plain[5],
        -1.,
        (1. + plain[10]) / plain[14],
    ];
    let denominator: f64 = plane.iter().zip(corner).map(|(a, b)| a * b).sum();
    if denominator.abs() < 1e-6 || !denominator.is_finite() {
        return None;
    }
    let mut clipped = plain;
    for i in 0..4 {
        clipped[4 * i + 2] = plane[i] * (2. / denominator) - plain[4 * i + 3];
    }
    let projection_view = math::mul(&clipped, &view).map(|v| v as f32);
    if !projection_view.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(Reflection {
        plain,
        clipped,
        view,
        eye,
        projection_view,
    })
}

impl Frame {
    /// Supplemental unjittered actor frusta for an Ultra mirror. Keep the
    /// ordinary eyes for torso fading, cloth motion and pose publication.
    pub(crate) fn reflected_eyes(
        &self,
        base: &View,
        eyes: Option<&[View; 2]>,
    ) -> Option<[View; 2]> {
        let water = self.published.as_deref()?;
        let mode = water.mode;
        if mode.ocean || mode.quality != Quality::Ultra {
            return None;
        }
        let pair = eyes.copied().unwrap_or([*base; 2]);
        let project = |mut view: View| {
            if eye(&view)[1] - mode.level < 0.03 {
                return None;
            }
            let seen = survey(&water.source, mode, &view, [1; 2], [0.; 2], false);
            if !seen.near && !seen.far {
                return None;
            }
            let mirror = reflected(&view, mode, water.source.far)?;
            view.values[..16].copy_from_slice(&mirror.plain);
            view.values[16..32].copy_from_slice(&mirror.view);
            view.values[32..35].copy_from_slice(&mirror.eye);
            Some(view)
        };
        let left = project(pair[0]);
        let right = if eyes.is_some() {
            project(pair[1])
        } else {
            left
        };
        Some([left.or(right)?, right.or(left)?])
    }
}
