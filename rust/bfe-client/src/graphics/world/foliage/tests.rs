use super::*;
use bfe_render::{cameras::layout::shader_frame as slot, foliage::BOUNDS};
use three::{CoordinateSystem, Matrix4};

pub(super) fn camera(z: f64, seconds: f64) -> View {
    let mut view = View {
        values: [0.; slot::LEN],
    };
    Matrix4::default()
        .make_orthographic(-4., 4., 4., -4., 0., 256., CoordinateSystem::WebGL)
        .to_array(&mut view.values, slot::PROJECTION);
    Matrix4::default()
        .set_position(0., 0., -z)
        .to_array(&mut view.values, slot::VIEW);
    view.values[slot::EYE + 2] = z;
    view.values[slot::TIME] = seconds;
    view.values[slot::FADE + 1] = 40.;
    view
}

fn bounds(x: f64, depth: f64, reach: f64, cull: f64) -> [f64; BOUNDS] {
    [x, 0., -depth, x, 0., -depth, -1., cull, reach]
}

#[test]
fn authored_limits_hand_placed_grass_and_leaf_overhang_are_independent() {
    let mut outside = bounds(5., 10., 0., f64::INFINITY);
    outside[6] = 0.1;
    let unbounded = |depth, max| bounds(0., depth, max, f64::INFINITY);
    let mut patches = Patches::new(vec![
        unbounded(40., 0.),
        unbounded(40.01, 0.),
        unbounded(-5., 0.),
        unbounded(-5.01, 0.),
        unbounded(-25., 0.),
        unbounded(-25.01, 0.),
        unbounded(50., 30.),
        unbounded(50.01, 30.),
        bounds(-3., 4., 0., 5.),
        bounds(3.01, 4., 0., 5.),
        outside,
        bounds(5., 10., 0., f64::INFINITY),
        bounds(-26., 3., 0., 5.),
        unbounded(55., 60.),
    ]);
    let view = Camera::new(&camera(0., 0.), None);
    assert_eq!(patches.select(&view, true), 0..5);
    assert_eq!(patches.selected, [0, 2, 8, 11, 13]);
    assert!(patches.select(&view, true).is_empty());
    assert_eq!(patches.select(&view, false), 1..9);
    assert_eq!(patches.selected, [0, 1, 2, 3, 4, 6, 8, 11, 13]);
    let moved = Camera::new(&camera(100., 0.), None);
    assert!(patches.select(&moved, false).is_empty());
    assert!(patches.selected.is_empty());
}

#[test]
fn naboo_sized_selection_keeps_order_and_changes_only_the_dirty_ids() {
    let mut bounds = vec![bounds(0., 3., 0., 5.); 65_537];
    bounds[0][7] = f64::INFINITY;
    bounds[65_535][8] = 4.;
    bounds[65_536][8] = 5.;
    let mut patches = Patches::new(bounds);
    let a = Camera::new(&camera(0., 0.), None);
    let b = Camera::new(&camera(1.5, 0.), None);
    let c = Camera::new(&camera(2.1, 0.), None);
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        assert_eq!(patches.select(&a, true), 0..65_537);
        assert_eq!(patches.selected[65_536], 65_536);
        assert!(patches.select(&a, true).is_empty());
        assert_eq!(patches.select(&b, true), 65_535..65_536);
        assert_eq!(patches.selected[65_535], 65_536);
        assert!(patches.select(&c, true).is_empty());
        assert_eq!(patches.selected, [0]);
        assert_eq!(patches.select(&a, true), 1..65_537);
    });
    assert_eq!(calls, 0);
}

#[test]
fn head_pose_faces_both_eyes_and_selection_uses_their_union() {
    let base = camera(0., 0.);
    let mut eyes = [base; 2];
    for (view, x) in eyes.iter_mut().zip([0.95, 1.05]) {
        view.values[slot::EYE] = x;
        view.values[slot::VIEW + 12] = -x;
    }
    eyes[0].values[slot::PROJECTION + 12] = 0.5;
    eyes[1].values[slot::PROJECTION + 12] = -0.5;
    let head = Camera::new(&base, Some(&eyes));
    assert_eq!(head.eye, [1., 0., 0.]);
    let mut patches = Patches::new(
        [-4., 0., 6., 8.]
            .map(|x| {
                let mut b = bounds(x, 2., 0., 20.);
                b[6] = 0.05;
                b
            })
            .to_vec(),
    );
    patches.select(&Camera::new(&eyes[0], None), true);
    assert_eq!(patches.selected, [0, 1]);
    patches.select(&Camera::new(&eyes[1], None), true);
    assert_eq!(patches.selected, [1, 2]);
    patches.select(&head, true);
    assert_eq!(patches.selected, [0, 1, 2]);
    assert!(head.same_visibility(&Camera::new(&camera(0., 2.), Some(&eyes))));
    assert!(!head.same_visibility(&Camera::new(&base, None)));
    eyes[0].values[slot::PROJECTION + 12] = 0.;
    assert!(!head.same_visibility(&Camera::new(&base, Some(&eyes))));
    for (eye, angle) in eyes.iter_mut().zip([0.2, 0.6]) {
        Matrix4::default()
            .make_rotation_y(-angle)
            .to_array(&mut eye.values, slot::VIEW);
    }
    let turned = Camera::new(&base, Some(&eyes));
    let basis: &[f32; 16] = bytemuck::cast_ref(&turned.basis);
    assert!((basis[12] - 0.4f32.sin()).abs() < 1e-5);
    assert!((basis[14] - 0.4f32.cos()).abs() < 1e-5);
    assert_eq!(basis[11], 1.);
}

#[test]
fn crowns_merge_stereo_groups_by_distance_without_recopying_stable_slots() {
    let base = camera(0., 0.);
    let mut eyes = [base; 2];
    eyes[0].values[slot::PROJECTION + 12] = 0.5;
    eyes[1].values[slot::PROJECTION + 12] = -0.5;
    let mut crowns = Crowns::new((0..15).map(|i| match i {
        0 => [-5., 0., -3., 0.1],
        1 => [5., 0., -3., 0.1],
        2 => [0., 0., -225., 0.1],
        k => [0., 0., -f64::from(k), 0.1],
    }));
    let centers = [1., 2., 3.].repeat(LEAVES);
    let sizes = [4., 5.].repeat(LEAVES);
    let shades = [0.6, 0.7, 0.8].repeat(LEAVES);
    crowns.publish(&base, Some(&eyes), [0.; 3], |_| (&centers, &sizes, &shades));
    assert_eq!(crowns.count, GROUPS);
    assert_eq!(
        crowns.ids,
        [4., 5., 6., 1., 2., 7., 8., 9., 10., 11., 12., 13.]
    );
    assert_eq!(
        crowns.leaves[LEAVES * 3],
        [1., 2., 3., 4., 5., 0.6, 0.7, 0.8]
    );
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        crowns.publish(&base, Some(&eyes), [0.; 3], |_| {
            panic!("a stable slot should be reused")
        });
    });
    assert_eq!(calls, 0);
    crowns.publish(&base, None, [0.; 3], |_| (&centers, &sizes, &shades));
    assert_eq!(
        crowns.ids,
        [4., 5., 6., 7., 8., 9., 10., 11., 12., 13., 14., 15.]
    );
    let far = camera(230., 0.);
    crowns.publish(&far, None, [0., 0., 230.], |_| {
        panic!("outside the canopy range")
    });
    assert_eq!(crowns.count, 0);
    assert_eq!(crowns.ids, [0.; GROUPS]);
}

#[test]
fn validate_color_motion_and_caster_layouts_without_a_gpu() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        TypeInner,
    };
    assert_eq!(size_of::<Basis>(), 64);
    assert_eq!(size_of::<Leaf>(), 32);
    assert_eq!(size_of::<Groups>(), 48);
    assert_eq!(
        pipelines::ATTRIBUTES.map(|a| a.offset),
        [0, 12, 28, 36, 44, 60]
    );
    for (source, scene) in [(pipelines::SCENE, true), (pipelines::CASTER, false)] {
        let module =
            wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        assert_eq!(module.entry_points.len(), 4);
        for (i, entry) in module.entry_points.iter().enumerate() {
            let mut masks = [0u32; 3];
            for (id, global) in module.global_variables.iter() {
                let Some(binding) = global.binding else {
                    continue;
                };
                if info.get_entry_point(i)[id].is_empty() {
                    continue;
                }
                masks[binding.group as usize] |= 1 << binding.binding;
                if binding.group == 2 && binding.binding == 0 {
                    let TypeInner::Struct { span, .. } = &module.types[global.ty].inner else {
                        panic!("missing basis uniform");
                    };
                    assert_eq!(*span as usize, size_of::<Basis>());
                }
            }
            let expected = match (scene, entry.name.as_str()) {
                (true, "vertex") | (false, "card_shadow") => [1, 0, 0b111],
                (true, "canopy") => [1, 0, 0b101],
                (true, "fragment" | "tree_fragment") => [1, 0b110, 0],
                (false, "vertex" | "opaque") => [1, 0, 0],
                (false, "fragment") => [1, 0b111, 0],
                _ => panic!("unexpected foliage entry point"),
            };
            assert_eq!(masks, expected, "{}", entry.name);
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
