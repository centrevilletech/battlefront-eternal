//! Conservative bounds for static placements. Every eye, distant projection
//! and shadow cascade has its own frustum. Dynamic poses use actor culling.
use super::Vertex;
use bfe_render::math::{self, Frustum};
use std::ops::Range;

/// The world shader uses GL clip coordinates before remapping depth. Apply
/// the temporal offset to X and Y with the same homogeneous W as the shader.
pub(super) fn camera(uniforms: &[f32; 244]) -> Frustum {
    Frustum::from_matrix(&clip_matrix(uniforms))
}

pub(super) fn clip_matrix(uniforms: &[f32; 244]) -> math::Mat4 {
    let mut projection = std::array::from_fn(|i| f64::from(uniforms[i]));
    let view = std::array::from_fn(|i| f64::from(uniforms[16 + i]));
    for col in projection.as_chunks_mut::<4>().0 {
        col[0] += f64::from(uniforms[236]) * col[3];
        col[1] += f64::from(uniforms[237]) * col[3];
    }
    math::mul(&projection, &view)
}

/// Shadow matrices already use the [0, W] depth range. Transform it to
/// [-W, W] for the shared plane extractor.
pub(super) fn shadow(matrix: &[f32; 16]) -> Frustum {
    let mut clip = matrix.map(f64::from);
    for col in clip.as_chunks_mut::<4>().0 {
        col[2] = 2. * col[2] - col[3];
    }
    Frustum::from_matrix(&clip)
}

pub(super) struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}

impl Bounds {
    pub(super) fn visible_center(&self, frustum: &Frustum) -> Option<[f64; 3]> {
        frustum.aabb(&self.min, &self.max)
            .then(|| std::array::from_fn(|i| (self.min[i] + self.max[i]) * 0.5))
    }

    pub(super) fn local(vertices: &[Vertex]) -> Self {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for v in vertices {
            for (i, x) in v.position.into_iter().enumerate() {
                min[i] = min[i].min(f64::from(x));
                max[i] = max[i].max(f64::from(x));
            }
        }
        Self { min, max }
    }

    pub(super) fn transformed(&self, model: &[f32; 16]) -> Self {
        // For each output axis accumulate the sorted contribution of each
        // local axis. This also covers mirrors, shear and non-uniform scale.
        let mut min = [0.; 3];
        let mut max = [0.; 3];
        for row in 0..3 {
            let mut lo = f64::from(model[12 + row]);
            let mut hi = lo;
            for i in 0..3 {
                let scale = f64::from(model[i * 4 + row]);
                let (a, b) = (scale * self.min[i], scale * self.max[i]);
                lo += a.min(b);
                hi += a.max(b);
            }
            // Allow for shader precision and large coordinates on space maps.
            let margin = 0.02 + 1e-5 * lo.abs().max(hi.abs());
            min[row] = lo - margin;
            max[row] = hi + margin;
        }
        Self { min, max }
    }
}

pub(super) enum Placements {
    // The sky follows the eye and has a shader-controlled depth.
    Sky(u32),
    Static(Box<[Bounds]>),
}

impl Placements {
    pub fn new(vertices: &[Vertex], transforms: &[[f32; 16]], sky: bool) -> Self {
        if sky {
            return Self::Sky(transforms.len() as u32);
        }
        let local = Bounds::local(vertices);
        Self::Static(transforms.iter().map(|m| local.transformed(m)).collect())
    }

    /// Trim only the ends. Preserve order and a single draw for a material,
    /// even when its placements are scattered across the map.
    pub fn visible(&self, frustum: &Frustum) -> Option<Range<u32>> {
        match self {
            Self::Sky(count) => Some(0..*count),
            Self::Static(boxes) => {
                let mut visible = boxes
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| frustum.aabb(&b.min, &b.max));
                let (first, _) = visible.next()?;
                let last = visible.next_back().map_or(first, |(index, _)| index);
                Some(first as u32..last as u32 + 1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::IDENTITY;

    fn at(x: f32, z: f32) -> [f32; 16] {
        let mut m = IDENTITY;
        m[12] = x;
        m[14] = z;
        m
    }

    #[test]
    fn view_and_shadow_decisions_are_independent_and_keep_instance_order() {
        let transforms = [at(9., 0.5), at(0., 0.4), at(8., 0.), at(1., 0.), at(8., 0.)];
        let placements = Placements::new(&[Vertex::default()], &transforms, false);
        let mut frame = [0.; 244];
        frame[..16].copy_from_slice(&IDENTITY);
        frame[16..32].copy_from_slice(&IDENTITY);
        assert_eq!(placements.visible(&camera(&frame)), Some(1..4));
        assert_eq!(placements.visible(&shadow(&at(-10., 0.))), Some(0..1));
        frame[28] = -20.;
        assert_eq!(placements.visible(&camera(&frame)), None);
        let sky = Placements::new(&[Vertex::default()], &transforms, true);
        assert_eq!(sky.visible(&camera(&frame)), Some(0..5));
    }

    #[test]
    fn negative_scale_and_shear_bound_every_corner() {
        let local = Bounds {
            min: [-1., -2., -3.],
            max: [3., 1., 5.],
        };
        let mut m = at(25., 0.);
        m[0] = -2.;
        m[4] = 4.;
        m[9] = -1.;
        let b = local.transformed(&m);
        for (i, (lo, hi)) in [(11., 31.), (-7., 4.), (-3., 5.)].into_iter().enumerate() {
            assert!((b.min[i] - lo).abs() < 0.03 && b.min[i] < lo);
            assert!((b.max[i] - hi).abs() < 0.03 && b.max[i] > hi);
        }
    }

    #[test]
    fn jitter_asymmetric_eyes_and_zero_to_one_caster_depth() {
        let placements = Placements::new(&[Vertex::default()], &[at(1.05, -0.5)], false);
        let mut frame = [0.; 244];
        frame[..16].copy_from_slice(&IDENTITY);
        frame[16..32].copy_from_slice(&IDENTITY);
        assert_eq!(placements.visible(&camera(&frame)), None);
        frame[236] = -0.08;
        assert_eq!(placements.visible(&camera(&frame)), Some(0..1));
        frame[236] = 0.;
        frame[8] = 0.2;
        assert_eq!(placements.visible(&camera(&frame)), Some(0..1));
        assert_eq!(placements.visible(&shadow(&at(-0.2, 0.))), None);
        assert_eq!(placements.visible(&shadow(&at(-0.2, 0.6))), Some(0..1));
    }
}
