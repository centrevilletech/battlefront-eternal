use super::{
    clouds, pipelines,
    publication::{self, Capture},
    Frame,
};
use bfe_content_native::{
    geometry::Geometry,
    loader::{self, Blend, MaterialKind},
};
use bfe_environment::storm::Storm;
use bfe_render::{cameras::layout::shader_frame as camera, effect_layout};
use serde_json::json;

pub(super) fn layer(index: f64, blend: Blend) -> loader::Mesh {
    loader::Mesh {
        name: String::new(),
        geometry: Geometry {
            vertices: 3,
            indices: vec![0, 1, 2],
            attributes: vec![],
            buffers: vec![],
            groups: vec![],
        },
        material: loader::Material {
            kind: MaterialKind::Sky,
            extended: None,
            blend,
            cutout: false,
            double_sided: false,
            flags: 0,
            far: true,
            texture: None,
            bump: None,
            detail: None,
            record: json!({"skyLayer": index}),
        },
    }
}

#[test]
fn storm_replaces_the_dome_and_preserves_sorted_horizon_materials() {
    let mut meshes = [
        layer(2., Blend::Additive),
        layer(0., Blend::Opaque),
        layer(0.5, Blend::Alpha),
        layer(1., Blend::Opaque),
        layer(2., Blend::Alpha),
        layer(0.25, Blend::Additive),
        layer(0.5, Blend::Additive),
        layer(2., Blend::Additive),
        layer(2., Blend::Additive),
        layer(2., Blend::Additive),
        layer(2., Blend::Additive),
    ];
    meshes[7].material.kind = MaterialKind::Terrain;
    meshes[8].geometry.indices.clear();
    meshes[9].geometry.vertices = 0;
    meshes[10].material.record = json!({});
    let frame = Frame::new(&meshes);
    assert_eq!(frame.horizon.start, 3);
    assert_eq!(frame.horizon.tied, 2);
    assert_eq!(&*frame.horizon.additive, &[false, true, false, true, false]);
    assert!(frame.sky.is_none());
    assert!(Frame::new(&[]).horizon.additive.is_empty());
}

#[test]
fn panorama_uses_the_host_noise_and_three_dimensional_frame_plan_cadence() {
    use bfe_render::frame_plan::{
        layout::{facts as f, state as s},
        FramePlan,
    };
    use sha2::{Digest, Sha256};

    let noise = clouds::noise();
    assert_eq!(noise.len(), 64 * 64 * 64);
    assert_eq!(
        format!("{:x}", Sha256::digest(noise)),
        "9bfef8fa7231117887fcd0a0aac187659eb0dc1b90f16c12ee3f5f6d3adb91e7"
    );
    assert_eq!(clouds::SIZE, [768, 384]);

    let mut plan = FramePlan::default();
    plan.facts[f::CLOUDS] = 1.;
    plan.facts[f::CLOUD_GENERATION] = 1.;
    let mut last = None;
    for (time, eye, expected) in [
        (0., [0.; 3], true),
        (0., [0.; 3], false),
        (0.05, [0., 15.99, 0.], false),
        (0.099, [0., 0., -15.99], false),
        (0.1, [0.; 3], true),
        (0.101, [16., 0., 0.], true),
        (0.102, [16., -16., 0.], true),
        (0.103, [24., -8., 8.], false),
        (0.104, [26., -6., 10.], true),
    ] {
        plan.facts[f::CLOUD_EYE..f::CLOUD_EYE + 3].copy_from_slice(&eye);
        plan.facts[f::CLOUD_TIME] = time;
        plan.select();
        let sample = Capture { time, eye };
        assert_eq!(sample.due(last), expected);
        assert_eq!(sample.due(last), plan.state[s::CLOUD_CAPTURE] != 0.);
        if expected {
            last = Some(sample);
        }
        plan.complete(true);
    }
}

#[test]
fn the_surface_clock_publishes_one_bolt_for_all_three_pulses_without_allocating() {
    let mut frame = Frame::new(&[]);
    let mut state = Storm::new();
    let eye = [11., 16., -7.];
    let wind = [0.8, -0.6];
    let (_, activity) = bfe_test_alloc::measure_thread_activity(|| {
        for (time, expected, bolt) in [
            (5.95, 0., false),
            (6., 0., false),
            (6.0001, 0.002617991, false),
            (6.06, 1., true),
            (6.15, 0., false),
            (6.23, 0.6, true),
            (6.30, 0., false),
            (6.435, 0.8, true),
            (6.54, 0., false),
        ] {
            frame.publish(Capture { time, eye }, Some((wind, &mut state)));
            let sky = frame.sky.unwrap();
            assert_eq!(sky.wind, [0.8, -0.6]);
            assert!((sky.light[3] - expected).abs() < 1e-6);
            assert_eq!(sky.bolt, bolt);
            if time < 6. {
                assert_eq!(sky.light, [0.; 4]);
                assert!(frame.bolt.is_empty());
            } else {
                assert_eq!(frame.strikes, 1);
                assert_eq!(frame.bolt.len(), 624);
                for (v, reference) in sky.light[..3].iter().zip([-380.5854, 337.584, -442.58795]) {
                    assert!((v - reference).abs() < 1e-4);
                }
                assert_eq!(sky.light[..3], frame.bolt[0][..3]);
            }
        }
        for (i, row) in frame.bolt.iter().enumerate() {
            let j = 3 * i;
            assert_eq!(row[..3], state.positions[j..j + 3]);
            assert_eq!(row[3..6], state.tangents[j..j + 3]);
            assert_eq!(
                row[6..],
                [state.edges[i], state.widths[i], state.energies[i]]
            );
        }
        assert_eq!(frame.bolt[0][6..], [-1., 0.7, 1.]);
        assert_eq!(frame.bolt[6][6..], [-1., 2.8, 0.16]);
        // A disabled sky retains its schedule and trunk. A late re-enable
        // makes one new strike at the current eye without replaying missed ones.
        frame.publish(Capture { time: 90., eye }, None);
        assert!(frame.sky.is_none());
        assert_eq!(state.strikes, 1);
        let moved = [1000., 0., 900.];
        frame.publish(
            Capture {
                time: 90.,
                eye: moved,
            },
            Some((wind, &mut state)),
        );
        assert_eq!(frame.strikes, 2);
        assert_eq!(frame.sky.unwrap().light[3], 0.);
        assert_eq!(frame.bolt[0][..3], state.position.map(|v| v as f32));
        frame.publish(
            Capture {
                time: 90.06,
                eye: moved,
            },
            Some((wind, &mut state)),
        );
        assert!(frame.sky.unwrap().bolt);
        frame.publish(
            Capture {
                time: 90.06,
                eye: moved,
            },
            None,
        );
        assert!(frame.sky.is_none());
    });
    assert_eq!(activity, 0);
}

#[test]
fn invalid_and_omitted_samples_leave_the_shared_strike_intact() {
    let mut frame = Frame::new(&[]);
    let mut storm = Storm::new();
    let wind = [1., 0.];
    let peak = Capture {
        time: 6.06,
        eye: [0.; 3],
    };
    frame.publish(Capture { time: 6., ..peak }, Some((wind, &mut storm)));
    frame.publish(peak, Some((wind, &mut storm)));
    let expected = frame.sky.unwrap().light;
    let first = frame.bolt[0];
    assert_eq!(expected[3], 1.);
    // A diagnostic omission only affects the published sample.
    frame.sky = None;
    frame.publish(peak, Some((wind, &mut storm)));
    assert_eq!(frame.sky.unwrap().light, expected);
    for (time, y) in [
        (f64::INFINITY, 0.),
        (f64::MAX, 0.),
        (20., f64::NAN),
        (20., -f64::MAX),
    ] {
        let bad = Capture {
            time,
            eye: [0., y, 0.],
        };
        frame.publish(bad, Some((wind, &mut storm)));
        assert!(frame.sky.is_none());
        assert_eq!(storm.strikes, 1);
        assert_eq!(frame.bolt[0], first);
        frame.publish(peak, Some((wind, &mut storm)));
        assert_eq!(frame.sky.unwrap().light, expected);
    }
}

#[test]
fn flash_changes_only_the_four_rgb_triples_of_fresh_near_and_view_cameras() {
    let source: [f32; 244] = std::array::from_fn(|i| i as f32 * 0.01);
    let mut expected = source;
    for at in [
        camera::AMBIENT,
        camera::AMBIENT_TOP,
        camera::AMBIENT_BOTTOM,
        camera::CHARACTER_AMBIENT,
    ] {
        expected[at] += 0.05;
        expected[at + 1] += 0.065;
        expected[at + 2] += 0.09;
    }
    for bank in 0..3 {
        let mut eye = source;
        publication::illuminate(&mut eye, bank, 0.5);
        assert_eq!(eye, if bank == 0 { source } else { expected });
        let mut next = source;
        publication::illuminate(&mut next, bank, 0.);
        assert_eq!(next, source);
    }
}

#[test]
fn all_entry_points_validate_and_bind_only_their_own_inputs() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        TypeInner,
    };
    let source = pipelines::SHADER;
    let module = wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .unwrap();
    assert_eq!(module.entry_points.len(), 10);
    for (index, entry) in module.entry_points.iter().enumerate() {
        let mut masks = [0u32; 3];
        for (handle, global) in module.global_variables.iter() {
            let Some(binding) = global.binding else {
                continue;
            };
            if info.get_entry_point(index)[handle].is_empty() {
                continue;
            }
            masks[binding.group as usize] |= 1 << binding.binding;
            if binding.group == 0 && binding.binding <= 1 {
                let TypeInner::Struct { span, .. } = &module.types[global.ty].inner else {
                    panic!("camera or cloud uniform expected");
                };
                assert_eq!(*span, if binding.binding == 0 { 244 * 4 } else { 32 });
            }
        }
        let expected = match entry.name.as_str() {
            "cloud_vertex" | "haze_fragment" => [0, 0, 0],
            "cloud_fragment" => [0b1110, 0, 0],
            "sky_vertex" | "horizon_vertex" | "bolt_vertex" | "haze_vertex" => [1, 0, 0],
            "sky_fragment" => [1, 0b111, 0],
            "horizon_fragment" => [1, 1, 0b110],
            "bolt_fragment" => [0, 1, 0],
            name => panic!("unexpected storm entry point {name}"),
        };
        assert_eq!(masks, expected, "{}", entry.name);
    }

    let stream = pipelines::BOLT;
    let layout = stream[0].as_ref().unwrap();
    let attributes = effect_layout::PRODUCERS[effect_layout::STORM_LIGHTNING].0;
    assert_eq!(attributes.len(), layout.attributes.len());
    let mut offset = 0;
    for (field, &(_, width)) in layout.attributes.iter().zip(attributes) {
        assert_eq!(field.offset, offset);
        assert_eq!(field.format.size(), wgpu::BufferAddress::from(width) * 4);
        offset += field.format.size();
    }
    assert_eq!(layout.array_stride, offset);
    assert_eq!(size_of::<publication::Vertex>(), offset as usize);
}
