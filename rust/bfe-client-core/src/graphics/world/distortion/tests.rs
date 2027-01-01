use super::*;
use crate::graphics::world::{visibility, IDENTITY};
use wgpu::naga::{
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
};

fn camera() -> [f32; 244] {
    let mut f = [0.; 244];
    f[..16].copy_from_slice(&[
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1.006018, -1., 0., 0., -0.6018054, 0.,
    ]);
    f[16..32].copy_from_slice(&IDENTITY);
    f
}

fn particle(x: f32, depth: f32, size: f32) -> Particle {
    let mut row = [0.; 21];
    row[..3].copy_from_slice(&[x, 0., -depth]);
    row[3..7].copy_from_slice(&[0.8, 0.3, 0.5, 0.25]);
    row[7] = size;
    row[8] = 0.3;
    row[17..21].copy_from_slice(&[0.25, 0., 0.25, 0.25]);
    row
}

const HOT: Distortion = Distortion {
    haze: true,
    image: 3,
    settings: [0.095, 0.9],
};
const BLUR: Distortion = Distortion {
    haze: false,
    image: 4,
    settings: [2., 0.],
};

#[test]
fn publication_keeps_material_order_and_reuses_storage_in_both_eyes() {
    let mut frame = Frame::default();
    let mut bounds = Bounds::default();
    let both = [particle(0., 8., 1.), particle(2., 8., 2.)];
    let other = Distortion {
        settings: [-0.5, 3.1],
        ..BLUR
    };
    let batches = [
        (HOT, 1, &both[..1]),
        (other, 8, &both[..]),
        (BLUR, 3, &both[1..]),
    ];
    let mut left = camera();
    let mut right = camera();
    left[8] = -0.125;
    right[8] = 0.125;
    let mut publish = || {
        frame.publish(batches.iter().copied(), [1280, 720]);
        bounds.update(&frame);
        [&left, &right].map(|eye| bounds.plan(eye, &visibility::camera(eye), [1920, 1080]))
    };
    publish();
    let ([a, b], allocations) = bfe_test_alloc::measure_thread(publish);
    assert_eq!(allocations, 0);
    assert_eq!(frame.rows.len(), 4);
    assert_eq!(frame.batches.len(), 3);
    assert_eq!(frame.batches[0].order, 3);
    assert_eq!(frame.batches[1].order, 8);
    assert_eq!(frame.batches[1].material.settings, [-0.5, 3.1]);
    assert!(frame.batches[2].material.haze);
    assert_eq!(frame.rows[frame.batches[0].rows.clone()], both[1..]);
    assert_eq!(frame.rows[frame.batches[1].rows.clone()], both);
    assert_eq!(a.blur.unwrap().size, [960, 540]);
    assert_eq!(a.blur.unwrap().last_mip, 4);
    let (copy, rect) = a.heat.unwrap();
    assert_eq!(copy.size, [1920, 1080]);
    assert_eq!(copy.last_mip, 1);
    assert!(rect[0] > b.heat.unwrap().1[0]);
    assert!(a.needs_depth());

    // A later frame must not reuse last frame's instances or window cap.
    frame.publish([(BLUR, 3, &both[..])].into_iter(), [0; 2]);
    bounds.update(&frame);
    let single = bounds.plan(&left, &visibility::camera(&left), [1920, 1080]);
    assert_eq!(single.blur.unwrap().size, [1920, 1080]);
    assert_eq!(single.blur.unwrap().last_mip, 3);
    assert!(!single.needs_depth());
    frame.publish(std::iter::empty(), [0; 2]);
    bounds.update(&frame);
    assert!(bounds
        .plan(&right, &visibility::camera(&right), [1920, 1080])
        .is_empty());
}

#[test]
fn scissor_tracks_the_lens_view_and_jitter_in_top_left_coordinates() {
    let mut eye = camera();
    let heat = [[2., 1., -8., 1.]];
    let rect = |f: &[f32; 244]| scissor(&heat, f, [128, 64]);
    // Project to (80, 28), add the eight by four pixel radii and three pixels of margin.
    assert_eq!(rect(&eye), Some([69, 21, 22, 14]));
    eye[236] = 0.0625;
    eye[237] = 0.125;
    assert_eq!(rect(&eye), Some([73, 17, 22, 14]));
    eye[8] = 0.125;
    eye[9] = -0.25;
    assert_eq!(rect(&eye), Some([65, 9, 22, 14]));
    eye[28] = 1.;
    assert_eq!(rect(&eye), Some([73, 9, 22, 14]));
    // One eye sees the edge of a disc the central camera misses.
    let edge = [[10., 0., -8., 0.5]];
    eye = camera();
    assert_eq!(scissor(&edge, &eye, [128, 64]), None);
    eye[8] = 0.25;
    assert_eq!(scissor(&edge, &eye, [128, 64]), Some([121, 27, 7, 10]));
}

#[test]
fn no_scene_copy_for_invisible_or_vanished_particles() {
    let f = camera();
    let mut frame = Frame::default();
    let mut bounds = Bounds::default();
    let mut zero = particle(0., 8., 1.);
    zero[6] = 0.;
    let hot = [
        particle(0., -5., 2.),
        particle(0., 1., 2.),
        particle(0., 8., 0.02),
        particle(0., 8., 0.),
        particle(0., 110., 1.),
        particle(-50., 8., 1.),
        particle(50., 8., 1.),
        zero,
    ];
    let blur = [particle(100., 10., 1.), zero, particle(0., 1., 4.)];
    frame.publish(
        [(HOT, 1, &hot[..]), (BLUR, 2, &blur[..])].into_iter(),
        [0; 2],
    );
    bounds.update(&frame);
    assert!(bounds
        .plan(&f, &visibility::camera(&f), [801, 601])
        .is_empty());
    // A long streak can still cross the frustum even with its head outside it.
    let mut streak = blur;
    streak[0][9] = 100.;
    streak[0][10] = 1.;
    frame.publish([(BLUR, 2, &streak[..])].into_iter(), [0; 2]);
    bounds.update(&frame);
    assert!(bounds
        .plan(&f, &visibility::camera(&f), [801, 601])
        .blur
        .is_some());
}

#[test]
fn lod_footprint_includes_both_trilinear_levels_and_preserves_the_heat_base() {
    for (size, minimum, blur, last, skip) in [
        ([1, 1], 3., true, 0, false),
        ([256, 128], 0., true, 0, false),
        ([128, 257], 0., true, 1, false),
        ([512, 64], 0., true, 1, true),
        ([512, 64], 3.1, true, 4, true),
        ([1920, 1080], 0., true, 3, true),
        ([1920, 1080], 0.9, false, 1, false),
        ([1920, 1080], 0., false, 0, false),
    ] {
        let snapshot = Snapshot::new(size, minimum, blur);
        assert_eq!(
            (snapshot.last_mip, snapshot.skip_base),
            (last, skip),
            "{size:?}"
        );
    }
}

#[test]
fn vertex_fetch_matches_the_interleaved_cpu_batch() {
    assert_eq!(std::mem::size_of::<Particle>(), 84);
    for (attribute, start) in pipelines::ATTRIBUTES.iter().zip([0, 3, 7, 11, 14, 17]) {
        assert_eq!(
            attribute.offset as usize,
            start * std::mem::size_of::<f32>()
        );
    }
}

#[test]
fn native_shader_modules_validate_and_accumulation_never_reads_its_own_target() {
    for source in [pipelines::SHADER, pipelines::MIP_SHADER] {
        let module =
            wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap();
        for (i, entry) in module.entry_points.iter().enumerate() {
            let mut inputs = 0u32;
            for (handle, global) in module.global_variables.iter() {
                let Some(binding) = global.binding else {
                    continue;
                };
                if binding.group == 2 && !info.get_entry_point(i)[handle].is_empty() {
                    inputs |= 1 << binding.binding;
                }
            }
            let expected = match entry.name.as_str() {
                "refraction" => 0b0011,
                "accumulate" => 0b0100,
                "composite" => 0b1111,
                _ => 0,
            };
            assert_eq!(inputs, expected, "{}", entry.name);
            #[cfg(any(target_os = "linux", windows))]
            {
                use wgpu::naga::back::spv;
                let options = spv::PipelineOptions {
                    shader_stage: entry.stage,
                    entry_point: entry.name.clone(),
                };
                spv::write_vec(&module, &info, &Default::default(), Some(&options)).unwrap();
            }
        }
        #[cfg(target_os = "macos")]
        emit_metal(&module, &info);
    }
}

#[cfg(target_os = "macos")]
fn emit_metal(module: &wgpu::naga::Module, info: &wgpu::naga::valid::ModuleInfo) {
    use wgpu::naga::{back::msl, TypeInner};
    let mut resources = msl::EntryPointResources::default();
    for (handle, global) in module.global_variables.iter() {
        let Some(binding) = global.binding else {
            continue;
        };
        let slot = handle.index() as u8;
        let mut target = msl::BindTarget::default();
        match &module.types[global.ty].inner {
            TypeInner::Image { .. } => target.texture = Some(slot),
            TypeInner::Sampler { .. } => {
                target.sampler = Some(msl::BindSamplerTarget::Resource(slot))
            }
            _ => target.buffer = Some(slot),
        }
        resources.resources.insert(binding, target);
    }
    let mut options = msl::Options {
        lang_version: (2, 2),
        fake_missing_bindings: false,
        ..Default::default()
    };
    for entry in &module.entry_points {
        options
            .per_entry_point_map
            .insert(entry.name.clone(), resources.clone());
    }
    let (_, translation) = msl::write_string(module, info, &options, &Default::default()).unwrap();
    assert_eq!(
        translation.entry_point_names.len(),
        module.entry_points.len()
    );
    for name in translation.entry_point_names {
        name.unwrap();
    }
}
