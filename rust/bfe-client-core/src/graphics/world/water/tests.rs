use super::*;
use bfe_render::{
    cameras::layout::shader_frame as camera,
    frame_plan::{
        layout::{facts as f, state as s},
        FramePlan,
    },
    math,
};
use serde_json::json;
use std::mem::{offset_of, size_of};

fn map() -> serde_json::Value {
    json!({
        "grid": 4, "cell": 8., "height": 0., "offset": [16., 16.],
        "cells": [[2, 1, 0]],
        "look": { "FarSceneRange": [140.], "groundReach": [12., -8., 24., 60.] }
    })
}

fn source() -> Source {
    let data = map();
    let state = crate::online::water::from_data(&data);
    Source::new(&state, &data, 300., [0.1, 0.2, 0.4, 0.6])
}

fn camera_at([x, y, z]: [f64; 3]) -> View {
    let mut values = [0.; camera::LEN];
    let (near, far) = (0.2, 80.);
    values[0] = 1.;
    values[5] = 1.;
    values[10] = -(far + near) / (far - near);
    values[11] = -1.;
    values[14] = -2. * near * far / (far - near);
    for index in [16, 21, 26, 31] {
        values[index] = 1.;
    }
    values[28..31].copy_from_slice(&[-x, -y, -z]);
    values[camera::EYE..camera::TIME].copy_from_slice(&[x, y, z]);
    values[camera::FADE..camera::FADE + 2].copy_from_slice(&[60., 80.]);
    View { values }
}

#[test]
fn submersion_needs_an_occupied_cell_and_a_strictly_lower_eye() {
    let source = source();
    for quality in [Quality::Low, Quality::High, Quality::Ultra] {
        for ocean in [false, true] {
            let mode = Mode {
                quality,
                ocean,
                ..Mode::default()
            };
            let under = |eye| mode.underwater(&source.state, eye);
            assert_eq!(under([2., 0., -1.]), (false, false));
            assert_eq!(under([-0.001, -5., -1.]), (false, false));
            assert_eq!(
                under([2., -0.001, -1.]),
                (quality == Quality::Low, !ocean && quality != Quality::Low)
            );
            assert_eq!(under([2., 0.001, -1.]), (false, false));
        }
    }
    assert_eq!(Frame::default().underwater([0., -10., 0.]), (false, false));
    // The game extends an occupied edge cell beyond the finite mesh.
    let mut data = map();
    data["cells"] = json!([[0, 1, 1]]);
    let edge = crate::online::water::from_data(&data);
    assert_eq!(
        Mode::default().underwater(&edge, [-100., -1., -2.]),
        (false, true)
    );
    assert_eq!(
        Mode::default().underwater(&edge, [100., -1., -2.]),
        (false, false)
    );
}

#[test]
fn mirror_size_water_reach_and_visibility_follow_the_eye_and_quality() {
    let source = source();
    let camera = camera_at([2., 2., 2.]);
    assert_eq!(source.ground, [12., -8., 24., 60.]);
    assert_eq!(source.tint, [0.1, 0.2, 0.4, 0.6]);
    for (quality, size, distortion) in [
        (Quality::Low, [512, 256], 0.03),
        (Quality::High, [1024, 512], 0.0054),
        (Quality::Ultra, [2048, 1024], 0.0054),
    ] {
        let mode = Mode {
            quality,
            ..Mode::default()
        };
        let seen = view::survey(&source, mode, &camera, [3200, 1600], [0.; 2], true);
        assert_eq!(seen.size, size);
        assert_eq!(seen.range, [80., 140.]);
        assert_eq!(seen.distortion, distortion);
        assert!(seen.near && seen.far);
    }
    let mode = Mode::default();
    let mut shifted = camera;
    shifted.values[8] = 0.13;
    shifted.values[9] = -0.04;
    let query = |view: &View| view::survey(&source, mode, view, [161, 121], [-0.001, 0.002], false);
    let (seen, allocations) = bfe_test_alloc::measure_thread(|| query(&shifted));
    assert_eq!(allocations, 0);
    assert!(seen.near && seen.far);
    assert_eq!(seen.size, [81, 61]);
    assert_eq!(seen.distortion, 0.);
    let far = query(&camera_at([2., 2., 90.]));
    assert!(!far.near && far.far);
    let behind = query(&camera_at([2., 2., -10.]));
    assert!(!behind.near && !behind.far);
    let underwater = query(&camera_at([2., -0.01, -1.]));
    assert!(underwater.near && !underwater.far);
    let sea = view::survey(
        &source,
        Mode {
            ocean: true,
            ..mode
        },
        &camera,
        [32; 2],
        [0.; 2],
        false,
    );
    assert!(!sea.near && !sea.far);
}

fn transform(matrix: &[f64; 16], point: [f64; 4]) -> [f64; 4] {
    std::array::from_fn(|i| (0..4).map(|j| matrix[i + 4 * j] * point[j]).sum())
}

#[test]
fn reflection_preserves_the_plane_in_asymmetric_eyes_and_clips_submerged_geometry() {
    for shift in [-0.16, 0.11] {
        let mut view = camera_at([2., 5., 7.]);
        view.values[8] = shift;
        view.values[9] = 0.09;
        let mode = Mode {
            level: 1.25,
            quality: Quality::Ultra,
            ..Mode::default()
        };
        let reflection = view::reflected(&view, mode, 300.).unwrap();
        assert_eq!(reflection.eye, [2., -2.5, 7.]);
        assert_eq!(reflection.plain[8], -shift);
        assert_eq!(reflection.plain[9], view.values[9]);
        assert!((camera_range(&reflection.plain)[0] - 0.2).abs() < 1e-12);
        let main = math::mul(
            view.values[..16].first_chunk().unwrap(),
            view.values[16..].first_chunk().unwrap(),
        );
        let oblique = math::mul(&reflection.clipped, &reflection.view);
        let project = |y| transform(&oblique, [3., y, -5., 1.]);
        let water = project(mode.level);
        let original = transform(&main, [3., mode.level, -5., 1.]);
        assert!((water[0] + original[0]).abs() < 1e-12);
        assert!((water[1] - original[1]).abs() < 1e-12);
        assert!((water[2] + water[3]).abs() < 1e-12);
        let above = project(mode.level + 0.1);
        let below = project(mode.level - 0.1);
        assert!(above[2] > -above[3] && below[2] < -below[3]);
        let high = view::reflected(
            &view,
            Mode {
                quality: Quality::High,
                ..mode
            },
            300.,
        )
        .unwrap();
        assert!((camera_range(&high.plain)[0] - 2.).abs() < 1e-12);
    }
    let eye = camera_at([0., 10., 0.]);
    assert!(view::reflected(&eye, Mode::default(), 10.).is_none());
    assert!(view::reflected(&eye, Mode::default(), 2.).is_none());
    let fallback = view::reflected(&eye, Mode::default(), 0.).unwrap();
    assert!((camera_range(&fallback.plain)[1] - 80.).abs() < 1e-9);
}

#[test]
fn only_a_valid_far_mirror_may_hold_on_alternate_frames() {
    let mut plan = FramePlan::default();
    let mode = Mode::default();
    let seen = view::Survey {
        far: true,
        size: [400, 225],
        ..Default::default()
    };
    let eye = camera_at([2., 0.03, 2.]);
    assert!(!mirror::select(
        &mut plan,
        &camera_at([2., 0.029, 2.]),
        mode,
        seen
    ));
    assert!(!mirror::select(
        &mut plan,
        &eye,
        mode,
        view::Survey::default()
    ));
    assert!(mirror::select(&mut plan, &eye, mode, seen));
    assert_eq!(plan.state[s::MIRROR_HELD], 0.);
    plan.facts[f::MIRROR_CLIP_VALID] = 1.;
    plan.complete(true);
    let near = Mode {
        quality: Quality::Ultra,
        ..mode
    };
    for (pose, active, size, held) in [
        (eye, near, seen.size, false),
        (eye, mode, [401, 225], false),
        // FramePlan compares squared travel against 0.09 (0.3 metres).
        (camera_at([2.31, 0.03, 2.]), mode, seen.size, false),
        (camera_at([2.29, 0.03, 2.]), mode, seen.size, true),
        (eye, mode, seen.size, true),
    ] {
        assert!(mirror::select(
            &mut plan,
            &pose,
            active,
            view::Survey { size, ..seen }
        ));
        assert_eq!(plan.state[s::MIRROR_HELD] != 0., held);
    }
    plan.complete(true);
    assert!(mirror::select(&mut plan, &eye, mode, seen));
    assert_eq!(plan.state[s::MIRROR_HELD], 0.);
}

#[test]
fn water_shaders_match_the_uniform_and_copy_dependencies() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        TypeInner,
    };
    let offsets = [
        offset_of!(Draw, reflected),
        offset_of!(Draw, flags),
        offset_of!(Draw, span),
        offset_of!(Draw, ground),
        offset_of!(Draw, clocks),
        offset_of!(Draw, phase),
        offset_of!(Draw, distortion),
        offset_of!(Draw, underwater),
        offset_of!(Draw, scattering_far),
        offset_of!(Draw, waders),
    ];
    for src in [pipelines::SURFACE, pipelines::CONTACTS, pipelines::SCREEN] {
        let module = wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        let (_, block) = module
            .global_variables
            .iter()
            .find(|(_, v)| v.name.as_deref() == Some("water"))
            .unwrap();
        let TypeInner::Struct { members, span } = &module.types[block.ty].inner else {
            panic!("missing water uniform")
        };
        assert_eq!(*span as usize, size_of::<Draw>());
        assert_eq!(members.len(), offsets.len());
        for (field, expected) in members.iter().zip(offsets) {
            assert_eq!(field.offset as usize, expected, "{:?}", field.name);
        }
        for (i, entry) in module.entry_points.iter().enumerate() {
            // One mask per bind group. In particular, the scene group
            // has depth/color at bits 2/3, mirror at 4, tiled sampler at 5.
            let mut groups = [0u32; 4];
            for (handle, global) in module.global_variables.iter() {
                let Some(binding) = global.binding else {
                    continue;
                };
                if !info.get_entry_point(i)[handle].is_empty() {
                    groups[binding.group as usize] |= 1 << binding.binding;
                }
            }
            let expected = match entry.name.as_str() {
                "vertex" | "multiply_tint" => [1, 1, 0, 1],
                "textured" => [1, 0b11101, 0, 0b100001],
                "low_reflection" => [1, 0b11001, 3, 0b110011],
                "enhanced" => [1, 0b11001, 3, 0b111111],
                "ring" => [1, 0, 0, 0],
                "ring_color" => [1, 0b100000, 1, 0],
                "shore" | "shore_color" | "tint_resolved" => [1, 1, 0, 0],
                "screen" => [0; 4],
                "tint" => [1, 0, 0, 0],
                "fog" => [0b1111, 0, 0, 0],
                other => panic!("unknown entry point {other}"),
            };
            assert_eq!(groups, expected, "{}", entry.name);
            #[cfg(any(target_os = "linux", windows))]
            {
                use wgpu::naga::back::spv;
                let stage = spv::PipelineOptions {
                    shader_stage: entry.stage,
                    entry_point: entry.name.clone(),
                };
                spv::write_vec(&module, &info, &Default::default(), Some(&stage)).unwrap();
            }
        }
    }
}

#[derive(Default)]
struct Rock {
    calls: usize,
    covered: bool,
}

impl bfe_environment::shore::Queries for Rock {
    fn triangles(&mut self, x: f64, z: f64, _: f64, dst: &mut [f64]) -> usize {
        self.calls += 1;
        if (x, z) != (0., -1.) {
            return 0;
        }
        // Sloped wall crossing the interior of the occupied cell at X = 4.
        dst[..9].copy_from_slice(&[3., -1., -8., 5., 1., -8., 5., 1., 8.]);
        1
    }
    fn exposed(&mut self, x: f64, _: f64, _: f64) -> bool {
        !self.covered && x > 4.
    }
}

fn publication() -> publication::Published {
    let mut config = [0.; cfg::STRIDE];
    config[cfg::BOBBING] = 1.;
    config[cfg::NORMAL_COUNT] = 3.;
    config[cfg::NORMAL_FPS] = 10.;
    config[cfg::MASK_COUNT] = 2.;
    config[cfg::MASK_FPS] = 6.;
    publication::Published::new(source(), &config)
}

#[test]
fn flat_and_ocean_use_the_display_clock_but_only_the_active_sea_advances_its_phase() {
    let mut water = publication();
    let mut camera = camera_at([9., 2., -1.]);
    let mut draw = Draw::default();
    let mut update = |now, ocean| {
        camera.values[camera::TIME] = now;
        water.mode.ocean = ocean;
        water.prepare(&camera, &[]);
        water.phase.update::<V8, _>(&mut Rock::default());
        draw.publish(&water);
        (draw, water.phase.result[out::OCEAN_TIME])
    };
    let (first, _) = update(100., false);
    assert_eq!(first.clocks, [0.; 4]);
    let (flat, sea_time) = update(100.125, false);
    assert_eq!(flat.clocks[0], 0.125);
    assert_eq!(&flat.phase[..3], &[0.25, 0., 0.75]);
    assert_ne!(flat.clocks[1], 0.);
    assert_eq!(sea_time, 0.);
    let (sea, sea_time) = update(150., true);
    assert_eq!(sea_time, 8. / 60.);
    assert_eq!(sea.clocks[2], flat.clocks[1]);
    let (rewind, paused) = update(50., false);
    assert_eq!(rewind.clocks[0], sea.clocks[0]);
    assert_eq!(paused, sea_time);
    assert_eq!(update(f64::NAN, true).1, sea_time);
    assert_eq!(update(150., true).1, sea_time);
    assert_eq!(water.phase.result[out::OCEAN_X], 8.);
    assert_eq!(water.phase.result[out::OCEAN_Z], -8.);
    assert_eq!(water.source.state.level(), 0.);
}

#[test]
fn wet_legs_select_the_nearest_eight_retain_then_expire_and_reuse_storage() {
    let mut water = publication();
    let mut camera = camera_at([0., 2., -2.]);
    let mut soldiers = [(0u32, [0.; 3], [0.; 3]); 11];
    for (i, row) in soldiers[..9].iter_mut().enumerate() {
        *row = (i as u32, [(9 - i) as f64 * 0.5, -0.25, -2.], [0.; 3]);
    }
    soldiers[9] = (10, [-0.01, -0.25, -2.], [4., 0., 0.]); // dry cell
    soldiers[10] = (11, [0.02, 0., -2.], [4., 0., 0.]); // on the plane
    let mut tick = |now, rows: &[(u32, [f64; 3], [f64; 3])]| {
        camera.values[camera::TIME] = now;
        water.prepare(&camera, rows);
        water.phase.update::<V8, _>(&mut Rock::default());
        let mut draw = Draw::default();
        draw.publish(&water);
        (draw, water.phase.result[out::QUADS])
    };
    let (first, quads) = tick(0., &soldiers);
    for (i, &row) in first.waders.iter().enumerate() {
        assert_eq!(row, [(i + 1) as f32 * 0.5, -2., 0.25, 0.55]);
    }
    assert_eq!(quads, 0.);
    soldiers.reverse();
    let ((second, quads), allocs) = bfe_test_alloc::measure_thread(|| tick(0.125, &soldiers));
    assert_eq!(allocs, 0);
    assert_eq!(second.waders, first.waders);
    assert_eq!(quads, 0.);
    assert_eq!(tick(0.25, &[]).0.distortion[3], 1.);
    assert_eq!(tick(0.375, &[]).0.distortion[3], 0.);
}

#[test]
fn moving_legs_emit_compact_wake_geometry_and_stop_on_leaving_water() {
    let mut water = publication();
    let mut camera = camera_at([1., 2., -1.]);
    let walk = (0, [1., -0.4, -2.], [3., 0., 0.]);
    let stand = (8, [2., -0.2, -2.], [0.; 3]);
    let mut tick = |now, rows: &[(u32, [f64; 3], [f64; 3])]| {
        camera.values[camera::TIME] = now;
        water.prepare(&camera, rows);
        water.phase.update::<V8, _>(&mut Rock::default());
        let phase = &water.phase;
        let quads = phase.result[out::QUADS] as usize;
        assert_eq!(phase.result[out::RING_INDICES], (quads * 6) as f64);
        for position in phase.positions[..quads * 12].as_chunks::<3>().0 {
            assert_eq!(position[1], 0.01);
        }
        assert!(phase.alpha[..quads * 4].iter().all(|&a| a > 0.));
        quads
    };
    assert_eq!(tick(0., &[walk, stand]), 0);
    assert_eq!(tick(0.1, &[stand, walk]), 0);
    let (n, allocations) = bfe_test_alloc::measure_thread(|| tick(0.2, &[walk, stand]));
    assert_eq!(allocations, 0);
    assert!(n > 0 && n < bfe_environment::layout::surface::SEGMENTS);
    for i in 3..=24 {
        tick(i as f64 * 0.1, &[stand]);
    }
    assert_eq!(tick(2.5, &[stand]), 0);
    assert_eq!(tick(2.6, &[walk, stand]), 0);
}

#[test]
fn shoreline_uses_intersections_and_disagreeing_probes_and_stops_when_disabled() {
    for covered in [false, true] {
        let mut water = publication();
        water.phase = bfe_environment::surfaces::Phase::new(true);
        let mut query = Rock {
            covered,
            ..Default::default()
        };
        let mut camera = camera_at([2., 2., -2.]);
        water.mode.shore = 1.;
        water.prepare(&camera, &[]);
        water.phase.update::<V8, _>(&mut query);
        assert_eq!(query.calls, 2);
        let shore = &water.phase.shore;
        assert_eq!(shore.count, if covered { 0 } else { 5 });
        for line in shore.points[..4 * shore.count].as_chunks::<4>().0 {
            assert_eq!(line[0], 4.);
            assert!((-8.0..0.).contains(&line[1]));
            assert_eq!(&line[2..], &[1., 0.]);
        }
        for (ocean, quality) in [(true, 2.), (false, 0.)] {
            camera.values[camera::TIME] += 0.1;
            water.mode.ocean = ocean;
            water.mode.shore = quality;
            water.prepare(&camera, &[]);
            water.phase.update::<V8, _>(&mut query);
            assert_eq!(query.calls, 2);
            assert_eq!(water.phase.result[out::SHORE_TIME], 0.);
        }
    }
}

#[test]
fn eye_registration_does_not_advance_a_frame_or_move_the_other_eye() {
    let mut frame = Frame::default();
    let mut water = publication();
    water.mode.quality = Quality::Ultra;
    frame.published = Some(Box::new(water));
    let base = camera_at([2., 0., -1.]);
    let eyes = [camera_at([1.97, 0.04, -1.]), camera_at([2.03, -0.04, -1.])];
    let sizes = [[800, 560], [840, 590]];
    frame.set_views(&base, Some(&eyes), sizes);
    let reflected = frame.reflected_eyes(&base, Some(&eyes)).unwrap();
    assert_eq!(view::eye(&reflected[0]), [1.97, -0.04, -1.]);
    assert_eq!(view::eye(&reflected[1]), view::eye(&reflected[0]));
    assert_eq!(frame.underwater(view::eye(&eyes[0])), (false, false));
    assert_eq!(frame.underwater(view::eye(&eyes[1])), (false, true));
    for (index, view) in frame.published.as_ref().unwrap().views.iter().enumerate() {
        let (camera, size) = view.unwrap();
        assert_eq!(size, sizes[index]);
        assert_eq!(camera.values, eyes[index].values);
    }
    assert_eq!(frame.time(), 0.);
}

mod inputs;
mod readback;
