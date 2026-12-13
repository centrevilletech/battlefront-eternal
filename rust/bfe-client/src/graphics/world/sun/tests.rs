use super::*;
use bfe_render::math;
use three::{CoordinateSystem, Matrix4};

fn camera(yaw: f64, eye: [f64; 3], tangents: [f64; 4], far: f64) -> View {
    let mut view = View {
        values: [0.; shader::FRAME_FLOATS],
    };
    let [x, y, z] = eye;
    let [left, right, top, bottom] = tangents.map(|v| v * 0.3);
    let mut matrix = Matrix4::default();
    matrix
        .make_perspective(left, right, top, bottom, 0.3, far, CoordinateSystem::WebGL)
        .to_array(&mut view.values, frame::PROJECTION);
    matrix
        .make_rotation_y(yaw)
        .set_position(x, y, z)
        .invert()
        .to_array(&mut view.values, frame::VIEW);
    view.values[frame::EYE..][..3].copy_from_slice(&eye);
    view.values[frame::SUN_DIRECTION + 1] = -1.;
    view.values[frame::SHADOW_STRENGTH] = 0.8;
    view
}

const WIDE: [f64; 4] = [-1.6, 1.6, 0.9, -0.9];

#[test]
fn vertical_sun_holds_then_snaps_on_coverage_loss() {
    let mut view = camera(0., [0.; 3], WIDE, 500.);
    let mut sun = Sun::default();
    sun.update(&view, 4, 2048, None, None);
    assert_eq!(sun.uniforms.settings[0..2], [4., 0.8]);
    let initial = sun.uniforms.matrix;
    assert!(initial.iter().flatten().all(|v| v.is_finite()));
    assert!(initial[0][0].abs() > initial[3][0].abs());
    // More than a texel of motion is allowed while the entire slice fits.
    let texel = 2. / (2048. * initial[0][0].abs());
    view = camera(0.001, [f64::from(4. * texel), 0., 0.], WIDE, 500.);
    sun.update(&view, 4, 2048, None, None);
    assert_eq!(initial, sun.uniforms.matrix);
    view = camera(0., [12., 0., 0.], WIDE, 500.);
    sun.update(&view, 4, 2048, None, None);
    let shift = (sun.uniforms.matrix[0][12] - initial[0][12]) * 1024.;
    assert!(shift.abs() > 1.);
    assert!((shift - shift.round()).abs() < 1e-4);
    assert_eq!(initial[3], sun.uniforms.matrix[3]);
    view.values[frame::SUN_DIRECTION + 1] = 0.;
    sun.update(&view, 4, 2048, None, None);
    assert_eq!(sun.quality.count, 0);
    view.values[frame::SUN_DIRECTION] = 1.;
    sun.update(&view, 0, 0, None, None);
    assert_eq!(sun.uniforms.settings, [0.; 4]);
}

// Reconstruct a visible point with the eye's actual asymmetric lens. Both
// maps in the last tenth of a split must cover it, including at the edges.
fn check_coverage(sun: &Sun, eye: &View, distance: f64) {
    let f = &eye.values;
    let mut world = Matrix4::default();
    world.from_array(f, frame::VIEW).invert();
    for (x, y) in [(-1., -1.), (-1., 1.), (1., 1.), (1., -1.), (0., 0.)] {
        let point = math::transform4(
            &world.elements,
            [
                distance * (x + f[8]) / f[0],
                distance * (y + f[9]) / f[5],
                -distance,
                1.,
            ],
        );
        let depth: f64 = sun
            .uniforms
            .depth
            .iter()
            .zip(point)
            .map(|(&a, b)| f64::from(a) * b)
            .sum();
        let mut start = 0.;
        let mut hit = false;
        for i in 0..sun.quality.count as usize {
            let end = f64::from(sun.uniforms.ends[i]);
            if depth < end {
                let clip = math::transform4(&sun.uniforms.matrix[i].map(f64::from), point);
                assert!(
                    clip[0].abs() <= 1. && clip[1].abs() <= 1. && (0. ..=1.).contains(&clip[2]),
                    "depth {depth}, cascade {i}, point {point:?}, clip {clip:?}"
                );
                hit = true;
            }
            if depth < start + 0.9 * (end - start) {
                break;
            }
            start = end;
        }
        assert!(hit, "{distance} m is outside the selected view");
    }
}

#[test]
fn every_quality_covers_the_widened_lens_splits_and_map_reach() {
    let mut sun = Sun::default();
    for count in 1..=4 {
        for yaw in [0., 1.1, 1.11, -2.3] {
            let view = camera(yaw, [42., 4., -100.], WIDE, 850.);
            sun.update(&view, count, 1024, None, None);
            assert_eq!(sun.uniforms.ends[count - 1], 300.);
            for distance in [0.31, 20., 100., 150., 280., 299.] {
                check_coverage(&sun, &view, distance);
            }
            let mut start = 0.;
            for i in 1..count {
                let split = f64::from(sun.uniforms.ends[i - 1]);
                let fraction = i as f64 / count as f64;
                let expected =
                    0.85 * 0.3 * 1000f64.powf(fraction) + 0.15 * (0.3 + 299.7 * fraction);
                assert!((split - expected).abs() < 1e-4);
                check_coverage(&sun, &view, start + 0.95 * (split - start));
                start = split;
            }
        }
    }
    let view = camera(0., [0.; 3], WIDE, 900.);
    sun.windows.views(None, true);
    sun.update(&view, 2, 1024, None, None);
    assert_eq!(sun.uniforms.ends[1], 350.);
    check_coverage(&sun, &view, 349.);
    sun.update(&camera(0., [0.; 3], WIDE, 120.), 2, 1024, None, None);
    assert_eq!(sun.uniforms.ends[1], 120.);
}

#[test]
fn turned_head_with_canted_asymmetric_eyes_uses_one_fit() {
    let mut sun = Sun::default();
    let base = camera(0., [0.; 3], WIDE, 750.);
    let pair = [
        camera(2.08, [0.68, 1.65, 0.24], [-1.35, 0.8, 1.2, -0.75], 750.),
        camera(1.92, [0.65, 1.65, 0.18], [-0.8, 1.35, 0.85, -1.2], 750.),
    ];
    sun.windows.views(Some(&pair), false);
    sun.update(&base, 4, 2048, None, None);
    for eye in &pair {
        for d in [0.31, 12., 20., 35., 75., 150., 250.] {
            check_coverage(&sun, eye, d);
        }
    }
    let fitted = sun.uniforms.matrix;
    // Swapping eyes changes neither the common depth nor the windows.
    sun.windows.views(Some(&[pair[1], pair[0]]), false);
    sun.update(&base, 4, 2048, None, None);
    assert_eq!(sun.uniforms.matrix, fitted);
    sun.windows.views(None, false);
    sun.update(&base, 4, 2048, None, None);
    check_coverage(&sun, &base, 280.);
    assert_ne!(sun.uniforms.matrix, fitted);
}

#[test]
fn plane_offsets_have_the_texture_row_sign_and_match_projected_depth() {
    let mut view = camera(0.5, [25., 3., -8.], WIDE, 600.);
    view.values[frame::SUN_DIRECTION..][..3].copy_from_slice(&[0.4, -0.8, 0.3]);
    let mut sun = Sun::default();
    sun.update(&view, 3, 2048, None, None);
    for layer in 0..3 {
        // Facet normal and two independent in-plane displacements.
        let normal = [-0.8, 1., 0.35];
        let plane = sun.uniforms.planes[layer];
        let [x, y, z]: [f64; 3] =
            std::array::from_fn(|row| (0..3).map(|i| f64::from(plane[i][row]) * normal[i]).sum());
        for step in [[1., 0.8, 0., 0.], [0., -0.35, 1., 0.]] {
            let [dx, dy, dz, _] =
                math::transform4(&sun.uniforms.matrix[layer].map(f64::from), step);
            let predicted = -(x * dx * 0.5 - y * dy * 0.5) / z;
            assert!((dz - predicted).abs() < 1e-9, "{dz} vs {predicted}");
        }
    }
}

#[test]
fn hangar_uses_local_depth_and_only_moving_casters_shadow_baked_surfaces() {
    let mut view = View {
        values: [0.; shader::FRAME_FLOATS],
    };
    view.values[frame::SUN_DIRECTION] = 1.;
    view.values[frame::SHADOW_STRENGTH] = 1.;
    let mut region = RegionalShadow {
        slot: 2,
        direction: [0., -1., 0.],
        volume: bfe_render::static_depth::Region {
            inverse: three::Matrix4::default().elements,
            half: [7., 8., 9.],
            radius: None,
        },
    };
    region.volume.inverse[12] = -30.;
    let mut sun = Sun::default();
    let mut lights = [0.; shader::LIGHT2_FLOATS];
    lights[shader::LIGHT2_META] = 3.;
    lights[shader::LIGHT2_META + 1] = 3.;
    let slot = shader::LIGHT2_META + 2;
    sun.update(&view, 4, 2048, Some(&region), Some(&lights));
    assert_eq!(sun.quality.units, 3);
    assert_eq!(sun.uniforms.settings[3], 3.);
    assert_eq!(sun.lights.as_ref().unwrap()[slot], 3.);
    assert_eq!(sun.projection.extent, [11., 12., 13., 1.]);
    assert_eq!(sun.projection.inverse[12], -30.);
    assert!(sun.uniforms.matrix[0][6] < 0.);
    assert_eq!(sun.uniforms.matrix[0][2], 0.);
    region.volume.radius = Some(11.);
    sun.update(&view, 2, 1024, Some(&region), Some(&lights));
    assert_eq!(sun.quality.units, 2);
    assert_eq!(sun.projection.extent, [15., 0., 0., 2.]);

    sun.update(&view, 2, 1024, None, Some(&lights));
    assert_eq!(sun.projection.extent, [0.; 4]);
    assert_eq!(sun.lights.as_ref().unwrap()[slot], 0.);
    assert!(sun.uniforms.matrix[0][2] > 0.);
    sun.update(&view, 2, 1024, None, None);
    assert_eq!(sun.quality.units, 0);
    assert!(sun.lights.is_none());
}

#[test]
fn lights_remain_live_with_shadows_disabled_and_repack_when_changed() {
    let view = View {
        values: [0.; shader::FRAME_FLOATS],
    };
    let mut sun = Sun::default();
    let mut lights = [0.; shader::LIGHT2_FLOATS];
    lights[shader::LIGHT2_LOCAL_META] = 1.;
    lights[shader::LIGHT2_LOCAL_SPHERE..][..4].copy_from_slice(&[10., 0., -3., 7.]);
    lights[shader::LIGHT2_LOCAL_COLOR] = 0.75;
    lights[shader::LIGHT2_META + 2] = 2.;
    shader::pack_light_grids(&mut lights);
    sun.update(&view, 0, 0, None, Some(&lights));
    assert_eq!(sun.uniforms.settings, [0.; 4]);
    let data = sun.lights.as_ref().unwrap();
    assert_eq!(data[shader::LIGHT2_META + 2], 0.);
    assert_eq!(data[shader::LIGHT2_LOCAL_COLOR], 0.75);
    assert_eq!(
        data[shader::LIGHT2_LOCAL_GRID + 3],
        shader::LOCAL_GRID_SIDE as f32
    );
    let initial = sun.revision;
    assert_ne!(initial, 0);
    sun.update(&view, 0, 0, None, Some(&lights));
    assert_eq!(sun.revision, initial);
    lights[shader::LIGHT2_LOCAL_COLOR] = 0.5;
    sun.update(&view, 0, 0, None, Some(&lights));
    assert_ne!(sun.revision, initial);
    assert_eq!(
        sun.lights.as_ref().unwrap()[shader::LIGHT2_LOCAL_COLOR],
        0.5
    );
}

#[test]
fn space_travel_along_the_light_axis_releases_expired_depth() {
    let mut sun = Sun::default();
    sun.windows.views(None, true);
    for distance in [0., 3200., 3200.1, -600.] {
        let mut view = camera(0., [0., 0., -distance], WIDE, 4000.);
        view.values[frame::SUN_DIRECTION..][..3].copy_from_slice(&[0., 0., -1.]);
        sun.update(&view, 4, 2048, None, None);
        for marker in [1., 50., 349.] {
            check_coverage(&sun, &view, marker);
        }
    }
}

#[test]
fn turning_a_symmetric_headset_does_not_toggle_the_lens_rounding() {
    let mut sun = Sun::default();
    let mut size = None;
    for step in 0..128 {
        let yaw = f64::from(step) * 0.0005;
        let pair = [-0.032, 0.032].map(|x| {
            camera(
                yaw,
                [x * yaw.cos(), 0., -x * yaw.sin()],
                [-1., 1., 1., -1.],
                600.,
            )
        });
        sun.windows.views(Some(&pair), false);
        sun.update(&pair[0], 3, 1024, None, None);
        let scale = sun.uniforms.matrix[0][0].abs();
        assert!(scale > 0.);
        assert_eq!(*size.get_or_insert(scale), scale);
    }
}

#[test]
fn snapped_diagonal_keeps_the_last_visible_texels_in_the_map() {
    // The light axis is nearly parallel to the far plane. With the
    // right azimuth the projected diagonal fills the entire window.
    let mut view = camera(
        std::f64::consts::PI * 0.625,
        [42., 4., -100.],
        [-2., 2., 1., -1.],
        850.,
    );
    view.values[frame::SUN_DIRECTION..][..3].copy_from_slice(&[0.2, -1., 0.5]);
    let mut sun = Sun::default();
    for lights in [None, Some(&[0.; shader::LIGHT2_FLOATS])] {
        sun.update(&view, 4, 1024, None, lights);
        check_coverage(&sun, &view, 299.999);
    }
}
