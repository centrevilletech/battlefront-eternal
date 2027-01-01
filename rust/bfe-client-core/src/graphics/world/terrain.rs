//! Reuse the map's immutable terrain and opaque scenery index ranges.
//! A rejected near cell must leave depth clear. A straddling cell still
//! occludes the water even where its shader outputs the distant image.
use bfe_render::{cameras::layout::shader_frame as frame, math::Frustum};
use std::ops::Range;

pub(super) type Sources = std::collections::HashMap<usize, Box<Levels>>;

/// The two map limits that can bring the overview closer than the current
/// view distance. Both come from the same uniforms as the fragment shader.
#[derive(Clone, Copy, Default)]
pub(super) struct Far {
    pub reduced: bool,
    pub ground_end: f32,
    pub authored_start: f32,
}

pub(super) enum Levels {
    Ground([Vec<[f64; 8]>; 2]),
    Scenery {
        sphere: [f64; 4],
        cells: Vec<[f64; 8]>,
    },
}

impl super::World {
    /// The same admission number is used by the static ordering table.
    /// Only fixed, near, opaque world geometry reaches this path.
    pub(crate) fn near_scenery(
        &mut self,
        id: u32,
        source: &bfe_render::static_world::Geometry,
        cells: impl Iterator<Item = [f64; 8]>,
    ) {
        let Some(index) = self.placements.buckets.mesh_index(id) else {
            return;
        };
        let Some(mesh) = self.pending.as_mut().and_then(|m| m.meshes.get_mut(index)) else {
            return;
        };
        if mesh.sky
            || mesh.far
            || !matches!(mesh.blend, super::Blend::Opaque | super::Blend::Cutout)
            || mesh.terrain.is_some()
            || mesh.transforms.as_slice() != [super::IDENTITY]
            || mesh.indices.len() != source.index.len()
            || source
                .index
                .iter()
                .any(|&v| v as usize >= mesh.vertices.len())
        {
            return;
        }
        let cells: Vec<_> = cells.collect();
        if !cells.is_empty() {
            mesh.indices.copy_from_slice(&source.index);
        }
        let sphere = *source.bounds.first_chunk::<4>().unwrap();
        self.mesh_cells
            .insert(index, Box::new(Levels::Scenery { sphere, cells }));
    }
}

impl Levels {
    /// None rejects the whole bucket. An empty slice leaves the full draw
    /// intact for small buckets that only have a bounding sphere.
    pub(super) fn visible(
        &self,
        level: usize,
        frustum: &Frustum,
        camera: &[f32; 244],
    ) -> Option<&[[f64; 8]]> {
        match self {
            Self::Ground(levels) => Some(&levels[level]),
            Self::Scenery { sphere, cells } => {
                let [x, y, z, radius] = *sphere;
                if !frustum.sphere(&[x, y, z], radius) {
                    return None;
                }
                let view = &camera[frame::VIEW..];
                let depth = -(f64::from(view[2]) * x
                    + f64::from(view[6]) * y
                    + f64::from(view[10]) * z
                    + f64::from(view[14]));
                let end = f64::from(camera[frame::FADE + 1]);
                (end <= 0. || !end.is_finite() || depth - radius <= end).then_some(cells)
            }
        }
    }
}

pub(super) fn runs(
    cells: &[[f64; 8]],
    frustum: &Frustum,
    camera: &[f32; 244],
    far: Option<Far>,
    mut draw: impl FnMut(Range<u32>),
) -> usize {
    let end = f64::from(camera[frame::FADE + 1]);
    let limit = far.map(|ground| {
        bfe_render::far::terrain_limit(
            [f64::from(camera[frame::FADE]), end],
            f64::from(ground.ground_end),
            f64::from(ground.authored_start),
        )
    });
    let eye = &camera[frame::EYE..][..3];
    let view = &camera[frame::VIEW..][..16];
    let mut run = 0..0;
    let mut draws = 0;
    for &[first, past, x0, y0, z0, x1, y1, z1] in cells {
        let lo = [x0, y0, z0];
        let hi = [x1, y1, z1];
        if !frustum.aabb(&lo, &hi) {
            continue;
        }
        if let Some(limit) = limit {
            // Keep the whole cell if any corner can reach the far pass.
            let mut squared = 0.;
            for i in 0..3 {
                let p = f64::from(eye[i]);
                let d = (p - lo[i]).abs().max((p - hi[i]).abs());
                squared += d * d;
            }
            if squared < limit {
                continue;
            }
        } else if end > 0. && end.is_finite() {
            let mut nearest = -f64::from(view[14]);
            for i in 0..3 {
                let axis = -f64::from(view[4 * i + 2]);
                nearest += axis * if axis > 0. { lo[i] } else { hi[i] };
            }
            if nearest > end {
                continue;
            }
        }
        let first = first as u32;
        if run.end != first {
            if !run.is_empty() {
                draw(run);
                draws += 1;
            }
            run = first..first;
        }
        run.end = past as u32;
    }
    if !run.is_empty() {
        draw(run);
        draws += 1;
    }
    draws
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_single(ranges: Vec<Range<u32>>, expected: Range<u32>) {
        assert_eq!(ranges.len(), 1, "{ranges:?}");
        assert_eq!(ranges[0], expected);
    }

    fn visible(cells: &[[f64; 8]], camera: &[f32; 244], far: Option<Far>) -> Vec<Range<u32>> {
        let frustum = Frustum::default();
        let mut out = Vec::new();
        let draws = runs(cells, &frustum, camera, far, |r| out.push(r));
        assert_eq!(draws, out.len());
        out
    }

    #[test]
    fn a_distant_pier_must_not_block_water_inside_a_visible_bucket() {
        let mut camera = [0.; 244];
        camera[frame::VIEW + 10] = 1.;
        camera[frame::FADE + 1] = 40.;
        let pier = Levels::Scenery {
            sphere: [0., 0., -90., 70.],
            cells: vec![
                [0., 6., -2., 0., -45., 2., 3., -40.],
                [6., 18., -3., 0., -152., 3., 6., -132.],
            ],
        };
        let frustum = Frustum::default();
        let shown = |camera: &[f32; 244]| {
            visible(pier.visible(0, &frustum, camera).unwrap(), camera, None)
        };
        assert_single(shown(&camera), 0..6);
        camera[frame::FADE + 1] = 200.;
        assert_single(shown(&camera), 0..18);
        camera[frame::FADE + 1] = 19.;
        assert!(pier.visible(0, &frustum, &camera).is_none());
        camera[frame::FADE + 1] = 0.;
        assert_single(shown(&camera), 0..18);
    }

    #[test]
    fn near_keeps_straddlers_and_joins_only_adjacent_visible_ranges() {
        let mut camera = [0.; 244];
        camera[frame::VIEW + 10] = 1.;
        camera[frame::FADE + 1] = 40.;
        let cells = [
            [0., 6., 200., 0., -128., 328., 2., -40.],
            [6., 9., 200., 0., -41., 328., 2., -39.],
            [9., 24., 0., 0., -256., 128., 2., -128.],
            [24., 30., 0., 0., -128., 128., 2., -1.],
        ];
        assert_eq!(visible(&cells, &camera, None), [0..9, 24..30]);
        camera[frame::VIEW + 14] = -2.;
        assert_single(visible(&cells, &camera, None), 24..30);
        camera[frame::FADE + 1] = 0.;
        assert_single(visible(&cells, &camera, None), 0..30);
    }

    #[test]
    fn distant_cells_follow_the_earliest_ground_fade_on_both_games() {
        // Hoth from Echo Base. The middle cell is beyond the battlefield,
        // but even its farthest corner is inside Maximum's 1000 m fade.
        let cells = [
            [0., 6., -384., 0., 8., -256., 32., 136.],
            [6., 12., 256., -9., 136., 384., 20., 264.],
            [12., 18., 640., -7., 8., 768., 0., 136.],
        ];
        let mut camera = [0.; 244];
        camera[frame::EYE..][..3].copy_from_slice(&[-394., 30., 10.]);
        let mut sun = super::super::sun::Sun::default();
        sun.set_ground_reach(Some([-136., 32., 412., 300.]));
        for (start, end, first) in [
            (90., 120., 0),
            (250., 300., 6),
            (500., 600., 6),
            (1000., 1200., 6),
        ] {
            camera[frame::FADE..][..2].copy_from_slice(&[start, end]);
            let far = Some(sun.far_terrain(false));
            assert_single(visible(&cells, &camera, far), first..18);
        }
        // A map without ground reach keeps the full cutoff, unless its
        // 2005 lighting block supplies an earlier far scene start.
        sun.set_ground_reach(None);
        assert_single(visible(&cells, &camera, Some(sun.far_terrain(false))), 12..18);
        let mut lights = [0.; bfe_render::shader::LIGHT2_FLOATS];
        lights[bfe_render::shader::LIGHT2_LOCAL_META + 2] = 250.;
        let view = crate::scene::View {
            values: [0.; frame::LEN],
        };
        sun.update(&view, 0, 0, None, Some(&lights));
        assert_single(visible(&cells, &camera, Some(sun.far_terrain(false))), 6..18);
    }

    #[test]
    fn far_accepts_a_corner_at_start_minus_one_and_tracks_the_reflected_eye() {
        let mut camera = [0.; 244];
        camera[frame::FADE] = 6.;
        let cells = [
            [0., 3., -3., 0., -4., 0., 0., -1.],
            [3., 6., 0., 0., -4., 2., 1., -2.],
        ];
        let far = Some(Far::default());
        assert_single(visible(&cells, &camera, far), 0..3);
        camera[frame::EYE + 1] = 2.;
        assert_single(visible(&cells, &camera, far), 0..3);
        camera[frame::EYE + 1] = -2.;
        assert_single(visible(&cells, &camera, far), 0..6);
    }
}
