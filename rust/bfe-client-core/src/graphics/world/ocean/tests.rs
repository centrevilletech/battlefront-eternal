use super::*;
use bfe_environment::{
    content::recipe,
    layout::{environment_recipe, surface_frame as input},
    shore::Queries,
    surface_math::V8,
    surfaces::Phase,
    water_draw::Draws,
};
use serde_json::{json, Value};
use wgpu::naga::{
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
    TypeInner,
};

pub(super) fn look(data: &Value, stormy: bool) -> Look {
    let source = water::WaterSource::new(&data.to_string(), true).unwrap();
    let enhanced = if stormy {
        kinds::OCEAN_STORM
    } else {
        kinds::OCEAN
    };
    Look::read(
        data["height"].as_f64().unwrap_or(0.),
        stormy,
        &water::defaults(kinds::OCEAN_CLASSIC, &source).unwrap(),
        &water::defaults(enhanced, &source).unwrap(),
    )
    .unwrap()
}

#[test]
fn selection_uses_the_admitted_sea_and_live_mode_independently_of_water_quality() {
    let mut data = json!({
        "grid": 4, "cell": 32, "height": -2, "offset": [64,64],
        "cells": [[0,1],[3,1],[1,0],[1,3,true]], "patches": [],
        "look": {"OceanEnable": [0], "OscillationEnable": [0]}
    });
    let wet = look(&data, true);
    let dry = look(&data, false);
    let mut draws = Draws::default();
    for (four_edges, forced) in [(true, false), (false, false), (false, true)] {
        data["cells"][3][1] = json!(if four_edges { 3 } else { 2 });
        data["look"]["OceanEnable"][0] = json!(u32::from(forced));
        let admitted = recipe(environment_recipe::WATER as u32, &data);
        for quality in ["low", "high", "ultra"] {
            for enhanced in [false, true] {
                let policy = draws.mode(&json!({
                    "hasOcean": admitted["ocean"], "oceanAlways": admitted["oceanAlways"],
                    "quality": quality,
                    "oceanEffects": if enhanced { "enhanced" } else { "classic" }
                }));
                let active = policy["ocean"].as_bool().unwrap();
                assert_eq!(active, forced || (four_edges && enhanced));
                let selected = |look: Look| active.then(|| look.mode(enhanced));
                if !active {
                    assert_eq!(selected(wet), None);
                } else if enhanced {
                    assert_eq!(selected(wet), Some(Mode::Storm));
                    assert_eq!(selected(dry), Some(Mode::Dry));
                } else {
                    assert_eq!(selected(wet), Some(Mode::Classic));
                }
            }
        }
    }
}

#[test]
fn look_uses_real_renderer_defaults_and_unscaled_classic_texture_rates() {
    let data = json!({
        "grid": 8, "cell": 6, "height": -1.25, "offset": [24, 20], "scale": 3,
        "cells": [[0,1]], "look": {
            "WindDirection": [3,4], "WindSpeed": [15], "Tile": [7],
            "Velocity": [0.5, -0.25], "FoamTile": [9,11],
            "RefractionColor": [10,20,30,80], "ReflectionColor": [0,0,0,102]
        }
    });
    let dry = look(&data, false).params;
    assert_eq!(dry.grid, [24., 20., 48., 6.]);
    assert_eq!(dry.wind, [0.6, 0.8, 0.75, 0.6]);
    assert_eq!(dry.tiles, [7., 7., 9., 11.]);
    assert_eq!(dry.flow, [0.5, -0.25, 0., 0.]);
    assert_eq!(dry.color, [10. / 255., 20. / 255., 30. / 255., 0.4]);
    assert_eq!(dry.origin_time, [0., -1.25, 0., 0.]);
    assert_eq!(dry.fog, [0.; 4]);
    let mut even = data.clone();
    even["look"]["nearFog"] = json!(true);
    assert_eq!(look(&even, false).params, Params { fog: [1., 0., 0., 0.], ..dry });
    let storm = look(&data, true).params;
    assert_eq!(storm.color, [0.065, 0.085, 0.11, 0.]);
    assert_eq!(storm.flow, [0.5, -0.25, 1., 1.]);
    let calm = look(
        &json!({"cell": 1, "grid": 1, "look": {"WindDirection": [0,0]}}),
        false,
    );
    assert_eq!(calm.params.wind, [1., 0., 0.15, 0.15]);
    assert_eq!(calm.params.color, [45. / 255., 53. / 255., 74. / 255., 1.]);
    assert_eq!(std::mem::size_of::<Params>(), 10 * 16);
    assert!(Look::read(0., true, &[], &[]).is_err());
    assert!(Surface::new(0, vec![], calm).is_err());
    assert!(Surface::new(4097, vec![], calm).is_err());
    assert!(Surface::new(2, vec![255; 3], calm).is_err());
}

#[test]
fn compact_image_indices_and_missing_foam_follow_the_native_host() {
    let mut images = Images {
        main: Some(15),
        foam: Some(23),
        ..Default::default()
    };
    let remap = |id| Ok(id - 12);
    let source = Source::images(&images, remap).unwrap();
    assert_eq!([source.main, source.foam], [Some(3), Some(11)]);
    images.foam = None;
    let source = Source::images(&images, remap).unwrap();
    assert_eq!([source.main, source.foam], [Some(3); 2]);
    assert!(Source::images(&images, |_| Err("missing".into())).is_err());
    let none = Source::images(&Images::default(), |_| unreachable!()).unwrap();
    assert_eq!([none.main, none.foam], [None; 2]);
    assert!(none.surface.is_none());
}

struct NoShore;
impl Queries for NoShore {
    fn triangles(&mut self, _: f64, _: f64, _: f64, _: &mut [f64]) -> usize {
        0
    }
    fn exposed(&mut self, _: f64, _: f64, _: f64) -> bool {
        false
    }
}

#[test]
fn the_shared_phase_pauses_and_restarts_without_moving_the_level_or_allocating() {
    let mut phase = Phase::default();
    let mut view = View {
        values: [0.; camera::LEN],
    };
    let mut values = Params {
        origin_time: [0., 9., 0., 0.],
        ..Default::default()
    };
    let mut next = |x: f64, active: bool| {
        phase.frame[input::EYE..input::EYE + 3].copy_from_slice(&[x, 12., -0.125]);
        view.values[camera::EYE..camera::TIME].copy_from_slice(&[x, 12., -0.125]);
        phase.frame[input::OCEAN] = f64::from(active);
        phase.frame[input::DT] = 0.125;
        phase.update::<V8, _>(&mut NoShore);
        Frame::read(&view, &phase.result, true, 1).unwrap()
    };
    let light = [50., 70., -80., 0.4];
    let (_, activity) = bfe_test_alloc::measure_thread_activity(|| {
        let a = next(7.9375, true);
        values.publish(&a, false, true, light);
        assert_eq!(values.origin_time, [0., 9., -8., 0.125]);
        assert_eq!(values.previous, [0., -8., 0.125, 1.]);
        assert_eq!(values.lightning, light);
        let b = next(8.0625, true);
        values.publish(&b, true, false, light);
        assert_eq!(values.origin_time, [8., 9., -8., 0.25]);
        assert_eq!(values.previous, [0., -8., 0.125, 0.]);
        assert_eq!(values.eyes, [8.0625, -0.125, 7.9375, -0.125]);
        assert_eq!(values.lightning, [0.; 4]);
        assert_eq!(next(10., false).seconds, 0.25);
        let c = next(-8.5, true);
        values.publish(&c, false, true, [f32::NAN; 4]);
        assert_eq!(values.previous, [-16., -8., 0.375, 1.]);
        assert_eq!(values.lightning, [0.; 4]);
    });
    assert_eq!(activity, 0);
    assert!(Frame::read(&view, &[], false, 1).is_none());
    for (setting, expected) in [(0, 1), (4, 4), (32, 16)] {
        let frame = Frame::read(&view, &phase.result, false, setting).unwrap();
        assert_eq!(frame.anisotropy, expected);
    }
    phase.result[out::OCEAN_TIME] = f64::NAN;
    assert!(Frame::read(&view, &phase.result, false, 1).is_none());
}

#[test]
fn all_sea_entry_points_validate_with_only_their_own_material_resources() {
    let source = pipelines::SHADER;
    let module = wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .unwrap();
    assert_eq!(module.entry_points.len(), 7);
    for (_, global) in module.global_variables.iter() {
        let Some(binding) = global.binding else {
            continue;
        };
        if binding.binding != 0 || binding.group > 1 {
            continue;
        }
        let TypeInner::Struct { members, span } = &module.types[global.ty].inner else {
            panic!("expected uniform struct");
        };
        if binding.group == 0 {
            assert_eq!(*span, 244 * 4);
        } else {
            assert_eq!(*span as usize, std::mem::size_of::<Params>());
            let rows = [
                "grid",
                "wind",
                "tiles",
                "flow",
                "color",
                "fog",
                "origin_time",
                "previous",
                "eyes",
                "lightning",
            ];
            assert_eq!(members.len(), rows.len());
            for (index, (member, row)) in members.iter().zip(rows).enumerate() {
                assert_eq!(member.name.as_deref(), Some(row));
                assert_eq!(member.offset as usize, index * 16);
            }
        }
    }
    for (i, entry) in module.entry_points.iter().enumerate() {
        let mut groups = [0u32; 3];
        for (handle, global) in module.global_variables.iter() {
            let Some(binding) = global.binding else {
                continue;
            };
            if info.get_entry_point(i)[handle].is_empty() {
                continue;
            }
            groups[binding.group as usize] |= 1 << binding.binding;
        }
        let expected = match entry.name.as_str() {
            "classic" | "enhanced" => [1, 1, 0],
            "textured" => [1, 3, 0b001110],
            "dry" => [1, 3, 0b010010],
            "storm" => [1, 3, 0b100010],
            "spray" => [1, 3, 0],
            "droplets" => [1, 1, 1],
            other => panic!("unexpected ocean entry point {other}"),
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
