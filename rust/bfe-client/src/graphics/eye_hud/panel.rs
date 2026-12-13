//! The ordinary HUD sits on one head-relative plane, with the aspect and
//! maximum extent of the OpenXR menu. Both eyes look at the same rectangle.
//! The sources use a perspective HUD camera. Preserve its tilted panels and
//! move only the quad ranges explicitly tagged by their publishers.
use super::{frame, instruments::Instruments, Frame, Rect, Screen};
use bfe_render::math::{mul, Mat4};
use three::{Matrix4, Quaternion, Vector3};

pub(in crate::graphics) const DISTANCE: f64 = 1.5;
pub(super) const GUARD: Screen = [0.65, 0.55];
type Camera = [[f32; 16]; 2];

pub(in crate::graphics) struct Panel {
    warp: Mat4,
    focal: Screen,
    pub(in crate::graphics) instruments: Instruments,
    pub(in crate::graphics) camera: Camera,
}

pub(in crate::graphics) fn plane(aspect: f64) -> Matrix4 {
    let w = (1.35 * aspect).min(2.1);
    let mut plane = Matrix4::default();
    // The plane consumes the HUD clip coordinates (x, y, w). Retaining
    // w keeps perspective-correct interpolation on the original quads.
    plane.elements[0] = w * 0.5;
    plane.elements[5] = w * 0.5 / aspect;
    plane.elements[10] = 0.;
    plane.elements[14] = -DISTANCE;
    plane
}

pub(in crate::graphics) fn fit(warps: &[Mat4; 2]) -> Option<f64> {
    // Fit into *both* frusta. Each clip half-space is linear over the
    // rectangle, so its minimum is at a corner. Use one common scale.
    let mut fit = 1_f64;
    for m in warps {
        for axis in [0, 1] {
            for side in [-1., 1.] {
                let margin = m[15] + side * m[12 + axis];
                let extent = (m[3] + side * m[axis]).abs() + (m[7] + side * m[4 + axis]).abs();
                if !(margin.is_finite() && margin > 0. && extent.is_finite()) {
                    return None;
                }
                if extent > 0. {
                    fit = fit.min(margin / extent);
                }
            }
        }
    }
    (fit > f64::EPSILON).then_some(fit)
}

/// Project the same head-relative plane into each physical lens. A unit
/// step on either axis spans one viewing distance. The flat spectator view
/// and the instrument layout both use these coordinates, even under zoom.
pub(super) fn visor(
    views: &[crate::scene::View; 2],
    display: &[super::Lens; 2],
    center: super::Point,
) -> [Mat4; 2] {
    // Midpoint orientation also handles runtimes with canted displays.
    let [left, right] = views.each_ref().map(|v| {
        let mut camera = Matrix4::default();
        camera.from_array(&v.values, frame::VIEW).invert();
        let mut q = Quaternion::default();
        q.set_from_rotation_matrix(&camera);
        q
    });
    let mut rotation = Quaternion::default();
    rotation.slerp_quaternions(&left, &right, 0.5).normalize();
    let [x, y, z] = center;
    let mut head = Matrix4::default();
    head.compose(&Vector3::new(x, y, z), &rotation, &Vector3::new(1., 1., 1.));
    let mut plane = Matrix4::default();
    plane.elements[0] = DISTANCE;
    plane.elements[5] = DISTANCE;
    plane.elements[10] = 0.;
    plane.elements[14] = -DISTANCE;
    head.multiply(&plane);
    display
        .each_ref()
        .map(|lens| mul(&lens.clip, &head.elements))
}

pub(super) fn scaled(mut m: Mat4, [x, y]: Screen) -> Mat4 {
    for v in &mut m[..4] {
        *v *= x;
    }
    for v in &mut m[4..8] {
        *v *= y;
    }
    m
}

impl Panel {
    pub(in crate::graphics) fn pair(
        frame: &Frame,
        camera: Camera,
        [width, height]: [u32; 2],
    ) -> Option<[Self; 2]> {
        if width == 0 || height == 0 {
            return None;
        }
        let aspect = f64::from(width) / f64::from(height);
        let plane = plane(aspect);
        let tangent = [plane.elements[0], plane.elements[5]].map(|v| v / DISTANCE);
        let warps = frame.visor.map(|m| scaled(m, tangent));
        let panel_fit = fit(&warps)?;
        let projection = camera[0].map(f64::from);
        let focal = [projection[0], projection[5]];
        if !focal.iter().all(|v| v.is_finite() && *v > 0.) {
            return None;
        }
        let instruments = Instruments::new(tangent, panel_fit, focal, frame.instrument_fit()?)?;
        let pair = warps.map(|mut warp| {
            for v in &mut warp[..8] {
                *v *= panel_fit;
            }
            // The interface has no scene depth test. The projection's near
            // and far planes must never slice through the flat HUD.
            for i in [2, 6, 10, 14] {
                warp[i] = 0.;
            }
            let p = mul(&warp, &projection).map(|v| v as f32);
            Self {
                warp,
                focal,
                instruments,
                camera: [p, camera[1]],
            }
        });
        pair.iter()
            .all(|p| p.camera.iter().flatten().all(|v| v.is_finite()))
            .then_some(pair)
    }

    /// Intersect an eye ray with the shared plane. Solve the two homogeneous
    /// equations directly, including the lens offsets and the w row.
    fn plane(&self, [u, v]: Screen) -> Option<Screen> {
        let (x, y) = (2. * u - 1., 1. - 2. * v);
        let m = &self.warp;
        let (a, b) = (m[0] - x * m[3], m[4] - x * m[7]);
        let (c, d) = (m[1] - y * m[3], m[5] - y * m[7]);
        let (e, f) = (x * m[15] - m[12], y * m[15] - m[13]);
        let det = a * d - b * c;
        if det.abs() <= f64::EPSILON {
            return None;
        }
        let p = [(e * d - b * f) / det, (a * f - e * c) / det];
        (p.iter().all(|v| v.is_finite()) && m[3] * p[0] + m[7] * p[1] + m[15] > 0.).then_some(p)
    }

    pub(in crate::graphics) fn place(
        &self,
        positions: &mut [[f32; 3]],
        from: Screen,
        to: Option<Screen>,
    ) {
        let Some([x, y]) = to.and_then(|uv| self.plane(uv)) else {
            // Collapse to a point. In particular never leave a mono copy
            // in the other eye when only one view can see this marker.
            positions.fill([0., 0., -1.]);
            return;
        };
        let dx = (x - (2. * from[0] - 1.)) / self.focal[0];
        let dy = (y - (1. - 2. * from[1])) / self.focal[1];
        for [x, y, z] in positions {
            *x = (f64::from(*x) - dx * f64::from(*z)) as f32;
            *y = (f64::from(*y) - dy * f64::from(*z)) as f32;
        }
    }

    /// A lock consists of four corner pictures. Rebuild the corner extents
    /// independently so a target partially clipped on one side of one lens
    /// keeps the original art size and never acquires inverted corners.
    pub(in crate::graphics) fn corners(
        &self,
        positions: &mut [[f32; 3]],
        size: Screen,
        rect: Option<Rect>,
    ) {
        let Some([l, t, r, b]) = rect else {
            positions.fill([0., 0., -1.]);
            return;
        };
        for (index, quad) in positions.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, far_x) = if index < 2 { (l, r) } else { (r, l) };
            let (y, far_y) = if index % 2 == 0 { (t, b) } else { (b, t) };
            let (Some(a), Some(opposite)) = (self.plane([x, y]), self.plane([far_x, far_y])) else {
                quad.fill([0., 0., -1.]);
                continue;
            };
            let extent = [0, 1].map(|i| (size[i] * 2.).min((a[i] - opposite[i]).abs() * 0.5));
            for (corner, [x, y, z]) in quad.iter_mut().enumerate() {
                let dx = (corner / 2) as f64 - (index / 2) as f64;
                let dy = (index % 2) as f64 - (corner % 2) as f64;
                *x = ((a[0] + dx * extent[0]) * -f64::from(*z) / self.focal[0]) as f32;
                *y = ((a[1] + dy * extent[1]) * -f64::from(*z) / self.focal[1]) as f32;
            }
        }
    }
}
