use super::{camera, tracked_views, Camera, Stereo};
use crate::scene::View;
use bfe_environment::{
    layout::{snow_config as sc, snow_result as sr},
    snow::{Snow, BOX},
};
use std::f64::consts::PI;
use three::{CoordinateSystem, Matrix4, Vector3};

pub(crate) fn view(position: [f64; 3], yaw: f64, slopes: [f64; 4]) -> View {
    let [left, right, up, down] = slopes.map(|v| v * 0.1);
    let mut projection = Matrix4::default();
    projection.make_perspective(left, right, up, down, 0.1, 500., CoordinateSystem::WebGL);
    let mut inverse = Matrix4::default();
    inverse
        .make_rotation_y(yaw)
        .set_position(position[0], position[1], position[2])
        .invert();
    let mut values = [0.; bfe_render::shader::FRAME_FLOATS];
    values[..16].copy_from_slice(&projection.elements);
    values[16..32].copy_from_slice(&inverse.elements);
    values[32..35].copy_from_slice(&position);
    View { values }
}

pub(crate) fn turned() -> Stereo {
    tracked_views(&[
        view([0.032, 0., 0.], PI, [-0.7, 0.4, 0.65, -0.45]),
        view([-0.032, 0., 0.], PI, [-0.3, 1.6, 0.4, -0.75]),
    ])
}

#[test]
fn corners_project_to_each_lens_and_the_shared_pose_splits_the_cant() {
    let pair = [
        view([4.032, 2., 3.], PI - 0.1, [-1.8, 0.4, 0.75, -1.3]),
        view([3.968, 2., 3.], PI + 0.1, [-0.3, 1.2, 1.6, -0.45]),
    ];
    let stereo = tracked_views(&pair);
    let w = &stereo.world.elements;
    for (actual, expected) in w[12..15].iter().zip([4., 2., 3.]) {
        assert!((actual - expected).abs() < 1e-10);
    }
    assert!((w[10] + 1.).abs() < 1e-10);
    assert!((w[0] + 1.).abs() < 1e-10);
    for (eye, view) in stereo.eyes.iter().zip(&pair) {
        let mut lens = Camera::new();
        camera(&mut lens, 0., [0.; 3], &view.values);
        for (index, ray) in eye.rays.iter().enumerate() {
            let mut point = eye.position;
            point.add_scaled_vector(ray, 12.);
            assert!((eye.depth(&point) - 12.).abs() < 1e-9);
            point
                .apply_matrix4(&lens.inverse)
                .apply_matrix4(&lens.projection);
            let x = if index & 1 == 0 { -1. } else { 1. };
            let y = if index & 2 == 0 { -1. } else { 1. };
            assert!((point.x - x).abs() < 1e-9 && (point.y - y).abs() < 1e-9);
        }
    }
}

fn field(limit: usize) -> Snow {
    let mut cfg = [0.; sc::STRIDE];
    cfg[sc::COUNT] = 4.;
    cfg[sc::RANGE] = 20.;
    cfg[sc::BOX_LIMIT] = limit as f64;
    cfg[sc::WANDER] = 0.25;
    cfg[sc::FALL] = 1.75;
    cfg[sc::WIND] = 2.;
    cfg[sc::GUST_RATE] = 1.5;
    cfg[sc::GUST_RANGE] = 0.45;
    Snow::new(&cfg)
}

// Exhaustive reference grid, deliberately independent of the corner bounds.
fn reference(views: &Stereo) -> Vec<[f32; 4]> {
    let mut cells = Vec::new();
    let m = &views.world.elements;
    for x in -12..=12 {
        for y in -12..=12 {
            for z in -12..=12 {
                let [x, y, z] = [x, y, z].map(|v| (f64::from(v) + 0.5) * BOX);
                let p = Vector3::new(x, y, z);
                let lo = Vector3::new(x - 2.5, y - 2.5, z - 2.5);
                let hi = Vector3::new(x + 2.5, y + 2.5, z + 2.5);
                let mut alpha = 0_f64;
                for eye in &views.eyes {
                    let d = eye.depth(&p);
                    if d < 20. && eye.frustum.intersects_box(&lo, &hi) {
                        alpha = alpha.max(((20. - d) / (20. - 20. * 0.66)).min(1.));
                    }
                }
                if alpha > 0. {
                    let depth = (m[12] - x) * m[8] + (m[13] - y) * m[9] + (m[14] - z) * m[10];
                    cells.push((depth, [x as f32, y as f32, z as f32, alpha as f32]));
                }
            }
        }
    }
    cells.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    cells.into_iter().map(|(_, cell)| cell).collect()
}

#[test]
fn snow_uses_the_unique_eye_union_and_retains_the_nearest_boxes() {
    let mut tilted = [
        view([0.032, 0., 0.], 0.7, [-1.4, 0.7, 1.3, -0.45]),
        view([-0.032, 0., 0.], 0.8, [-0.7, 1.4, 0.8, -1.35]),
    ];
    for eye in &mut tilted {
        let mut world = Matrix4::default();
        let mut turn = Matrix4::default();
        world
            .from_array(&eye.values, 16)
            .invert()
            .multiply(turn.make_rotation_x(0.95))
            .multiply(turn.make_rotation_z(-0.4))
            .invert()
            .to_array(&mut eye.values, 16);
    }
    for views in [
        turned(),
        tracked_views(&tilted),
        tracked_views(&[
            view([1., 2., 3.], 1.5, [-1., 0.3, 1.1, -0.55]),
            view([1., 2., 3.065], 1.65, [-0.6, 1.5, 0.25, -0.85]),
        ]),
    ] {
        let all = reference(&views);
        assert!((16..1024).contains(&all.len()));
        for limit in [16, 1024] {
            let mut snow = field(limit);
            let mut result = [0.; sr::STRIDE];
            snow.advance(0.1, [0.; 3], &mut |_, _, _| 0., &mut result);
            snow.gather(&Camera::new(), Some(&views), &mut result);
            let count = result[sr::BOXES] as usize;
            assert_eq!(count, limit.min(all.len()));
            assert_eq!(result[sr::INSTANCES], (count * 4) as f64);
            assert_eq!(result[sr::VISIBLE], 1.);
            assert_eq!(
                &snow.box_data.as_chunks::<4>().0[..count],
                &all[all.len() - count..]
            );
        }
    }
}

#[test]
fn extreme_lenses_keep_the_nearest_layer_even_when_the_scratch_bank_fills() {
    let eye = view([0.; 3], 0., [-1e6, 1e6, 1e6, -1e6]);
    let views = tracked_views(&[eye; 2]);
    let mut cfg = [0.; sc::STRIDE];
    cfg[sc::COUNT] = 1.;
    cfg[sc::RANGE] = 60.;
    cfg[sc::BOX_LIMIT] = 16.;
    let mut snow = Snow::new(&cfg);
    let mut result = [0.; sr::STRIDE];
    snow.advance(0.01, [0.; 3], &mut |_, _, _| 0., &mut result);
    snow.gather(&Camera::new(), Some(&views), &mut result);
    assert_eq!(result[sr::BOXES], 16.);
    assert!(snow
        .box_data
        .as_chunks::<4>()
        .0
        .iter()
        .all(|cell| cell[2] == -2.5));
    let first = snow.box_data.clone();
    snow.gather(&Camera::new(), Some(&views), &mut result);
    assert_eq!(first, snow.box_data);
}

#[test]
fn selecting_snow_again_cannot_step_flakes_or_replenish_the_cover_budget() {
    let mut base = Camera::new();
    let values = view([0.; 3], 0., [-1., 1., 1., -1.]).values;
    camera(&mut base, 0.125, [0.; 3], &values);
    let views = turned();
    let mut staged = field(1024);
    let mut original = field(1024);
    let mut result = [0.; sr::STRIDE];
    let mut mono = [0.; sr::STRIDE];
    for n in 0..7 {
        let eye = if n == 0 { [0.; 3] } else { [900., 2., 900.] };
        let mut queries = 0;
        staged.advance(
            base.dt,
            eye,
            &mut |_, _, _| {
                queries += 1;
                0.
            },
            &mut result,
        );
        assert!(queries <= if n == 0 { 256 } else { 96 });
        staged.gather(&base, Some(&views), &mut result);
        assert_eq!(result[sr::QUERIES], f64::from(queries));
        if n == 1 {
            assert_eq!(result[sr::VISIBLE], 0.);
        }
        staged.gather(&base, None, &mut result);
        original.update(&base, eye, &mut |_, _, _| 0., &mut mono);
        assert_eq!(result, mono);
        assert_eq!(staged.flake_data, original.flake_data);
        let len = mono[sr::BOXES] as usize * 4;
        assert_eq!(&staged.box_data[..len], &original.box_data[..len]);
    }
}
