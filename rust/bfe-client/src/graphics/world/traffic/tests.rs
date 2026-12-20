use super::*;
use bfe_content_native::geometry::Geometry;
use bfe_environment::{admission, layout::sky_frame as sf};
use bfe_render::cameras::layout::shader_frame as camera;
use serde_json::json;

fn view() -> View {
    View {
        values: [0.; camera::LEN],
    }
}

fn phase(mission: &str, enhanced: bool) -> SkyPhase {
    let class = |model: &str, count: usize| {
        json!({
            "model":model, "count":count, "distance":600., "height":[12.,12.],
            "velocity":[[0.,0.],[2.,2.],[8.,8.]], "lifeTime":1e9
        })
    };
    let (mut phase, _) = admission::sky(&json!({
        "data":{
            "missions":{"cw":[0,2,3],"gcw":[]},
            "enhanced":{"cw":[1,2,3],"gcw":[4]},
            "flyers":[class("transport",3),class("transport",8),class("transport",2),
                      class("absent",7),class("escort",5)]
        },
        "mission":mission, "enhanced":enhanced, "seed":193.,
        "models":{"transport":[[0.,0.,0.,4.]],"escort":[[1.,0.,0.,1.]]}
    }));
    phase.frame[sf::VISIBLE] = 1.;
    phase.frame[sf::HAS_EYE] = 1.;
    phase.frame[sf::MISTY] = 1.;
    phase.frame[sf::FAR] = 100.;
    phase.frame[sf::EYE..sf::EYE + 3].copy_from_slice(&[8., 5., -11.]);
    phase.frame[sf::DT] = 0.125;
    phase
}

#[test]
fn mission_and_live_look_use_the_admitted_classes_even_when_the_model_is_shared() {
    let mut frame = Frame::default();
    let view = view();
    let mut cw = phase("cw", false);
    cw.update();
    frame.publish(&view, &cw);
    assert_eq!(frame.counts(), [5, 0]);
    assert!(frame.probe_view.is_none());
    assert_eq!(frame.flights.ranges[1], [0..0, 0..0]);
    for pose in &frame.flights.poses {
        assert_eq!(pose.look, [0.03125, 0., 0., 1.]);
    }
    cw.sky.as_mut().unwrap().set_enhanced(true);
    cw.update();
    frame.publish(&view, &cw);
    assert_eq!(frame.counts(), [0, 10]);
    assert!(frame.probe_view.is_some());
    assert_eq!(frame.flights.ranges[1][1], 0..8);
    assert_eq!(frame.flights.ranges[2][1], 8..10);
    assert_eq!(frame.flights.poses[0].look[0], 0.03125);
    assert_eq!(frame.flights.poses[8].look[0], 0.0625);
    frame.omit();
    assert_eq!(frame.counts(), [0, 0]);
    frame.publish(&view, &cw);
    assert_eq!(frame.counts(), [0, 10]);
    cw.sky.as_mut().unwrap().set_enhanced(false);
    cw.update();
    frame.publish(&view, &cw);
    assert_eq!(frame.counts(), [5, 0]);
    assert!(frame.probe_view.is_none());

    for (mission, enhanced, count) in [("gcw", false, 0), ("gcw", true, 5), ("other", true, 0)] {
        let mut p = phase(mission, enhanced);
        p.update();
        frame.publish(&view, &p);
        assert_eq!(frame.counts(), [0, count]);
    }
}

// The fixture moves one metre along the heading and .25 m up per step.
// Test the true motion independently of the placement's current scale.
fn check_flight(pose: &Pose) {
    let [x, y, z, shown] = pose.motion;
    let scale = pose.look[3];
    assert_eq!(shown, 1.);
    assert!((x + pose.matrix[8] / scale).abs() < 0.0001);
    assert_eq!(y, -0.25);
    assert!((z + pose.matrix[10] / scale).abs() < 0.0001);
}

#[test]
fn sorted_fading_and_solid_poses_keep_true_motion_and_pause_without_allocating() {
    let mut p = phase("cw", true);
    let mut frame = Frame::default();
    let view = view();
    for step in 1..=32 {
        p.update();
        frame.publish(&view, &p);
        assert_eq!(frame.counts(), if step == 32 { [10, 0] } else { [0, 10] });
        for pose in &frame.flights.poses {
            let [fade, haze, beyond, scale] = pose.look;
            assert_eq!(fade, step as f32 / 32.);
            assert_eq!(haze, 0.7);
            assert_eq!(beyond, 1.);
            assert!((0.14..0.18).contains(&scale));
            assert_eq!(pose.eye_reach, [8., 5., -11., 100.]);
            if step < 16 {
                assert_eq!(pose.motion, [0.; 4]);
            } else {
                check_flight(pose);
            }
        }
    }
    let initial_heading = frame.flights.poses[0].motion;
    let (reordered, activity) = bfe_test_alloc::measure_thread_activity(|| {
        let mut reordered = false;
        for i in 0..40 {
            p.frame[sf::EYE] = if i % 2 == 0 { -60. } else { 60. };
            p.update();
            frame.publish(&view, &p);
            assert_eq!(frame.counts(), [10, 0]);
            frame.flights.poses.iter().for_each(check_flight);
            let heading = frame.flights.poses[0].motion;
            reordered |= (initial_heading[0] - heading[0]).abs() > 0.001
                || (initial_heading[2] - heading[2]).abs() > 0.001;
        }
        reordered
    });
    assert!(reordered);
    assert_eq!(activity, 0);
    p.frame[sf::DT] = 0.;
    p.update();
    frame.publish(&view, &p);
    for pose in &frame.flights.poses {
        assert_eq!(pose.motion, [0., 0., 0., 1.]);
    }
    p.frame[sf::VISIBLE] = 0.;
    p.update();
    frame.publish(&view, &p);
    assert_eq!(frame.counts(), [0, 0]);
    assert!(frame.flights.poses.is_empty());
}

#[test]
fn material_flags_keep_glass_cutout_emission_and_the_texture_remap_distinct() {
    use crate::graphics::map::Lighting;
    use pipelines::Style;
    for (flags, blend, side, light) in [
        (0, Blend::Opaque, 0, Lighting::Unlit),
        (1, Blend::Opaque, 0, Lighting::Lit),
        (3, Blend::Cutout, 2, Lighting::Lit),
        (4, Blend::Alpha, 2, Lighting::Unlit),
        (7, Blend::Alpha, 2, Lighting::Lit),
        (0x86, Blend::Add, 2, Lighting::Unlit),
    ] {
        let expected = Key::new(Some(18), blend, light, false, None).with_raster(side, false);
        assert!(material(Some(18), flags) == expected);
    }
    assert_eq!(Style::new(Blend::Opaque, false), Style::Solid);
    assert_eq!(Style::new(Blend::Cutout, true), Style::Fading);
    for fade in [false, true] {
        assert_eq!(Style::new(Blend::Alpha, fade), Style::Glass);
        assert_eq!(Style::new(Blend::Add, fade), Style::Add);
    }
    let geometry = Geometry::model(
        &json!({"vertexOffset":32,"vertexCount":3,"indexOffset":0,"indexCount":3}),
        &[0; 128],
        [1u32, 2, 3].map(u32::to_le_bytes).as_flattened(),
    )
    .unwrap();
    let mut mesh = loader::Mesh {
        name: "sky/transport/0".into(),
        geometry,
        material: loader::Material {
            kind: loader::MaterialKind::Dynamic,
            extended: None,
            blend: loader::Blend::Opaque,
            cutout: false,
            double_sided: false,
            flags: 1,
            far: true,
            texture: Some(7),
            bump: None,
            detail: None,
            record: json!({}),
        },
    };
    let source = Source::read(&mesh, &mut |id| Ok(id + 11)).unwrap().unwrap();
    assert_eq!(source.vertices.len(), 96);
    assert_eq!(source.indices, [0, 1, 2]);
    assert!(source.key == material(Some(18), 1));
    assert!(Source::read(&mesh, &mut |_| Err("missing".into())).is_err());
    mesh.geometry.indices[2] = 3;
    assert!(Source::read(&mesh, &mut Ok).is_err());
    mesh.geometry.indices.clear();
    assert!(Source::read(&mesh, &mut Ok).unwrap().is_none());
}

#[test]
fn shader_and_instance_stream_agree() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let source = pipelines::SHADER;
    let module = wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    assert_eq!(size_of::<Pose>(), 7 * 16);
    assert_eq!(std::mem::offset_of!(Pose, look), 64);
    assert_eq!(std::mem::offset_of!(Pose, motion), 80);
    assert_eq!(std::mem::offset_of!(Pose, eye_reach), 96);
    assert_eq!(module.entry_points.len(), 4);
    for (i, entry) in module.entry_points.iter().enumerate() {
        let mut groups = [0u32; 3];
        for (id, global) in module.global_variables.iter() {
            if let Some(binding) = global.binding {
                if !info.get_entry_point(i)[id].is_empty() {
                    groups[binding.group as usize] |= 1 << binding.binding;
                }
            }
        }
        match entry.name.as_str() {
            "vertex" => assert_eq!(groups, [1, 1, 0]),
            "hull" | "window" | "glow" => assert_eq!(groups, [1, 7, 0b10010]),
            _ => panic!("unexpected traffic entry point"),
        }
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
