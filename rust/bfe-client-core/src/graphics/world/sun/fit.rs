//! Use the renderer's CSM owner for the lens widening, split overlaps,
//! light-space coverage test and texel snapping. Its retained windows belong
//! to this world, independent of GL's cached depth and camera history.
use super::{frame, Quality, Receiver, View, MAX};
use bfe_render::cameras::{
    layout::{camera, cascade, input, lens, light_output, role},
    Cameras,
};
use three::{Matrix4, Quaternion, Vector3};

const GROUND_REACH: f64 = 300.;
const SPACE_REACH: f64 = 350.;
const LIGHT_RANGE: [f64; 2] = [1., 3000.];

#[derive(Default)]
pub(super) struct Windows {
    cameras: Option<Box<Cameras>>,
    stereo: Option<Viewer>,
    space: bool,
    region: Option<usize>,
}

struct Viewer {
    position: Vector3,
    rotation: Quaternion,
    fov: f64,
    aspect: f64,
    near: f64,
    far: f64,
}

fn world(view: &View) -> Matrix4 {
    let mut matrix = Matrix4::default();
    matrix.from_array(&view.values, frame::VIEW).invert();
    matrix
}

fn position(view: &View) -> Vector3 {
    let mut eye = Vector3::default();
    eye.from_array(&view.values, frame::EYE);
    eye
}

fn angle(tangent: f64) -> f64 {
    2. * bfe_pose::rig::math::atan(tangent).to_degrees()
}

impl Viewer {
    fn read(view: &View, matrix: &Matrix4) -> Self {
        let mut rotation = Quaternion::default();
        if matrix.elements[15] != 0. {
            rotation.set_from_rotation_matrix(matrix);
        }
        let p = &view.values[frame::PROJECTION..];
        let (fov, aspect, near, far) = if p[11] == -1. && p[15] == 0. {
            // Same lens as Shadows::publish, including a seat or zoom.
            (
                angle(1. / p[5]),
                p[5] / p[0],
                p[14] / (p[10] - 1.),
                p[14] / (p[10] + 1.),
            )
        } else {
            // Orthographic previews have no perspective depth coefficients.
            // Use the renderer's default main lens for the common fit.
            (60., 1., 0.5, 200.)
        };
        Self {
            position: position(view),
            rotation,
            fov,
            aspect,
            near,
            far,
        }
    }

    fn stereo([left, right]: &[View; 2]) -> Self {
        // Both asymmetric lenses (including optical cant) must fit one
        // stable window, even when the player looks behind the body camera.
        let matrices = [world(left), world(right)];
        let mut head = Self::read(left, &matrices[0]);
        let other = Self::read(right, &matrices[1]);
        head.near = head.near.min(other.near);
        head.far = head.far.max(other.far);
        head.position.lerp(&other.position, 0.5);
        head.rotation.slerp(&other.rotation, 0.5);
        let mut basis = Matrix4::default();
        basis.make_rotation_from_quaternion(&head.rotation);
        let mut inverse = basis;
        inverse.transpose();
        let mut extent = [0f64; 2];
        let mut origins = [Vector3::default(); 2];
        for ((eye, matrix), origin) in [left, right].into_iter().zip(&matrices).zip(&mut origins) {
            origin
                .sub_vectors(&position(eye), &head.position)
                .apply_matrix4(&inverse);
            let mut to_head = Matrix4::default();
            to_head.multiply_matrices(&inverse, matrix);
            let p = &eye.values[frame::PROJECTION..];
            for x in [-1., 1.] {
                for y in [-1., 1.] {
                    let mut ray = Vector3::new((x + p[8]) / p[0], (y + p[9]) / p[5], -1.);
                    ray.transform_direction(&to_head);
                    extent[0] = extent[0].max(ray.x.abs() / -ray.z);
                    extent[1] = extent[1].max(ray.y.abs() / -ray.z);
                }
            }
        }
        // Round out both axes at the eye API's input precision. A rotated
        // 90-degree lens can otherwise alternate between 90 and 95 degrees
        // solely because a transformed corner rounded up by one f64 ulp.
        let [x, y] = extent.map(|v| {
            let degrees = angle(v) as f32;
            f64::from(((degrees / 5.).ceil() * 5.).clamp(5., 175.))
        });
        let [tx, ty] = [x, y].map(|a| (a.to_radians() * 0.5).tan());
        head.fov = y;
        head.aspect = tx / ty;
        // Move the common apex back just far enough that both origins are
        // inside its cone. A short eye near plane must not inflate the FOV.
        let back = origins
            .into_iter()
            .map(|v| v.z + (v.x.abs() / tx).max(v.y.abs() / ty))
            .fold(0., f64::max);
        let mut axis = Vector3::new(0., 0., back);
        head.position.add(axis.apply_matrix4(&basis));
        head
    }

    fn valid(&self, reach: f64) -> bool {
        self.position.length_sq().is_finite()
            && self.rotation.length_sq().is_finite()
            && self.aspect.is_finite()
            && self.aspect > 0.
            && self.fov > 0.
            && self.fov <= 175.
            && self.near > 0.
            && self.near < reach
            && self.far.is_finite()
            && self.far > self.near
    }
}

impl Windows {
    pub(super) fn views(&mut self, eyes: Option<&[View; 2]>, space: bool) {
        self.stereo = eyes.map(Viewer::stereo);
        self.space = space;
    }

    pub(super) fn invalidate(&mut self) {
        self.stereo = None;
        if let Some(cameras) = &mut self.cameras {
            cameras.cascades.invalidate();
        }
    }

    pub(super) fn fit(
        &mut self,
        view: &View,
        direction: Vector3,
        region: Option<usize>,
        quality: Quality,
        out: &mut Receiver,
    ) -> bool {
        let viewer = self
            .stereo
            .take()
            .unwrap_or_else(|| Viewer::read(view, &world(view)));
        let reach = if self.space {
            SPACE_REACH
        } else {
            GROUND_REACH
        };
        if !viewer.valid(reach) {
            return false;
        }
        let cameras = self.cameras.get_or_insert_with(Box::default);
        let sun = &mut cameras.settings.output[light_output::DIRECTION..][..3];
        let next = [direction.x, direction.y, direction.z];
        if self.region != region || sun != next {
            self.region = region;
            cameras.cascades.invalidate();
            sun.copy_from_slice(&next);
        }
        let count = quality.count as usize;
        let input = &mut cameras.input;
        input[input::CASCADE_COUNT] = count as f64;
        // The common window can touch a diagonal corner exactly, then
        // snap away from it by almost one texel. Reserve that texel plus
        // the filter footprint (1.5 texels at full or half resolution).
        // Snap on the inner grid so a translation stays an integer number
        // of actual depth texels after expanding the raster projection.
        let border = if quality.units > 0 { 4 } else { 3 };
        let inner = quality.edge.saturating_sub(2 * border).max(1);
        let scale = f64::from(inner) / f64::from(quality.edge);
        input[input::MAP_SIZE] = f64::from(inner);
        input[input::MAX_FAR] = reach;
        input[input::LIGHT_RANGE..][..2].copy_from_slice(&LIGHT_RANGE);
        input[input::MARGIN] = 400.;
        let Viewer {
            position,
            rotation,
            fov,
            aspect,
            near,
            far,
        } = viewer;
        input[input::POSITION..][..3].copy_from_slice(&[position.x, position.y, position.z]);
        input[input::QUATERNION..][..4]
            .copy_from_slice(&[rotation.x, rotation.y, rotation.z, rotation.w]);
        input[input::LENS + lens::FOV] = fov;
        input[input::LENS + lens::ASPECT] = aspect;
        input[input::LENS + lens::NEAR] = near;
        input[input::LENS + lens::FAR] = far;
        cameras.main();
        cameras.cascades();
        // Held windows check the sunward margin. A long flight directly
        // away from the sun can instead cross the opposite depth plane
        // without ever moving outside the held XY footprint.
        let mut refit = false;
        for i in 0..count {
            if cameras.cascades.receivers[i][4] < -LIGHT_RANGE[1] {
                cameras.cascades.invalidate_window(i);
                refit = true;
            }
        }
        if refit {
            cameras.cascades();
        }

        // The shared viewer's depth chooses the slice for both eyes.
        let base = role::CASCADE * camera::LEN + camera::INVERSE;
        out.depth = std::array::from_fn(|i| -cameras.output[base + 4 * i + 2] as f32);
        let cascades = &mut cameras.cascades;
        for i in 0..count {
            cascades.publish(i);
            let row = &cascades.output[i * cascade::LEN..];
            out.ends[i] = (row[cascade::BREAKS + 1] * cascades.range[1]) as f32;
            // LightShadow publishes texture coordinates. Undo its XY bias
            // for rasterization, keeping the existing [0,1] clip depth.
            let m = &row[cascade::MATRIX..];
            out.matrix[i] = std::array::from_fn(|k| {
                let v = if k % 4 < 2 {
                    (2. * m[k] - m[k | 3]) * scale
                } else {
                    m[k]
                };
                v as f32
            });
            // The GL plane is already an inverse transpose in UV space.
            // Account for the expanded raster and top-down texture rows.
            let plane = &row[cascade::PLANE..];
            out.planes[i] = std::array::from_fn(|col| {
                let [x, y, z] = *plane[col * 3..].first_chunk::<3>().unwrap();
                [x / scale, -y / scale, z, 0.].map(|v| v as f32)
            });
        }
        cascades.finish(&[1.; MAX]);
        out.ends[..count].iter().all(|v| v.is_finite() && *v > 0.)
            && out.matrix[..count].iter().flatten().all(|v| v.is_finite())
            && out.planes[..count]
                .iter()
                .flatten()
                .flatten()
                .all(|v| v.is_finite())
    }
}
