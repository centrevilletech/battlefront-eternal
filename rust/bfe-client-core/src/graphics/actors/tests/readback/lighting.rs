//! Dedicated passes through the real scene pipeline and its retained resources.
use super::*;

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn smoothed_wall_corner_keeps_the_roof_shadow_across_the_diagonal() {
    use crate::graphics::map::Lighting;
    use bfe_render::shader as s;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::SUN_DIRECTION + 2] = 1.;
    view.values[frame::SUN_COLOR + 1] = 1.;
    view.values[frame::SHADOW_STRENGTH] = 1.;
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    lights[s::LIGHT2_TERRAIN_LIGHT + 1] = 1.;
    let draw = |round: bool| {
        // The roof is outside the eye's clip volume and shadows the whole wall.
        let mut roof = actor_backdrop();
        roof.double_sided = true;
        roof.transforms[0][14] = -3.;
        let mut wall = actor_backdrop();
        wall.lighting = Lighting::Lit;
        wall.vertices = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]]
            .map(|[x, y]| Vertex {
                position: [x, y, 0.],
                normal: if round || (x < 0. && y > 0.) {
                    [0.28 * x, 0., -0.96]
                } else {
                    [0., 0., -1.]
                },
                ..Default::default()
            })
            .to_vec();
        wall.indices = vec![0, 1, 2, 2, 3, 0];
        let mut world = World::new(Map {
            meshes: vec![wall, roof],
            ..Default::default()
        });
        world.set_sun(&view, 2, 1024, None, Some(&lights));
        let mut actors = Actors::default();
        let scene = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, scene, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        [8usize, 16, 29, 34].map(|x| pixels[4 * (32 * 64 + x) + 1])
    };
    // Only the upper left corner is smoothed. Its influence fades before
    // the common edge instead of lighting the entire upper triangle.
    let [outer, inner, left, right] = draw(false);
    assert!(outer > inner && inner > left);
    assert_eq!([left, right], [0, 0]);
    // A round tower has opposing tilts even where the interpolated normal
    // points straight out. It takes only the moving casters' shadow.
    assert!(draw(true).into_iter().all(|green| green > 235));
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn coarse_floor_interpolates_post_lights_while_dynamic_surfaces_relight_pixels() {
    use crate::graphics::map::{Finish, Lighting};
    use bfe_render::shader::{FRAME_LIGHT_COUNT, FRAME_LIGHTS};
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[FRAME_LIGHT_COUNT] = 1.;
    view.values[FRAME_LIGHTS..][..8].copy_from_slice(&[0., 0., 1., 2., 0., 1., 0., 0.]);
    // A 2 m light is 1 m from the center but sqrt(3) from the corners.
    // Vertex light strength = (1 - 3/4) / sqrt(3), center = 1 - 1/4.
    let run = |enabled, per_vertex| {
        let mesh = Mesh {
            vertices: [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]]
                .map(|[x, y]| Vertex {
                    position: [x, y, 0.],
                    color: [0., 0., 0., 1.],
                    normal: [0., 0., 1.],
                    ..Default::default()
                })
                .to_vec(),
            transforms: vec![IDENTITY.map(|x| x as f32)],
            indices: vec![0, 1, 2, 2, 3, 0],
            sky: false,
            far: false,
            double_sided: true,
            texture: None,
            bump: None,
            terrain: None,
            blend: Blend::Opaque,
            lighting: Lighting::Baked,
            finish: Finish::default().actor_points(enabled, per_vertex),
        };
        let mut world = World::new(Map {
            meshes: vec![mesh],
            ..Default::default()
        });
        let mut actors = Actors::default();
        let scene = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, scene, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        pixels[4 * (32 * 64 + 32) + 1]
    };
    assert!(run(true, true).abs_diff(37) <= 1);
    assert!(run(true, false).abs_diff(191) <= 1);
    assert_eq!(run(false, false), 0);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn specular_follows_the_eye_and_the_material_even_with_no_diffuse_light() {
    use bfe_render::shader as s;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut record) = actor_scene();
    let bones = [IDENTITY.map(|x| x as f32); 2];
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // The synthetic triangle has XY normals. The two incoming +Z lights
    // are tangent to its surface, so diffuse lighting cannot explain a hit.
    view.values[frame::SUN_DIRECTION + 2] = 1.;
    view.values[frame::SUN_COLOR + 2] = 0.5;
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    lights[s::LIGHT2_BACK_DIR + 2..][..2].copy_from_slice(&[1., 1.]);
    lights[s::LIGHT2_BACK_COLOR + 1] = 1.;
    lights[s::LIGHT2_BACK_COLOR + 3] = 0.35;
    world.set_sun(&view, 0, 0, None, Some(&lights));
    for (eye, gloss, rgb) in [
        (10., 1., [0u8, 89, 128]),
        (10., 0., [0, 0, 0]),
        (-10., 1., [0, 0, 0]),
        (10., 0.5, [0, 45, 64]),
        (10., 1., [0, 89, 128]),
    ] {
        view.values[frame::EYE + 2] = eye;
        record[draw::REC_LOOK] = 1.;
        record[draw::REC_SPECULAR..][..4].copy_from_slice(&[20., 0., gloss, gloss]);
        actors.pose(&input(&[record]), bones.as_flattened(), 0..1);
        let scene = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        assert_eq!(pipeline.draw(&device, &queue, scene, &view, &target), 2);
        let pixels = read_pixels(&device, &queue, &target.color);
        let at = 4 * (32 * 64 + 32);
        let actual = &pixels[at..at + 4];
        assert_eq!(actual[3], 255);
        assert!(
            actual.iter().zip(rgb).all(|(&x, y)| x.abs_diff(y) <= 2),
            "eye {eye}, strength {gloss}: {actual:?} vs {rgb:?}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn lit_actors_follow_lamp_toggles_brightness_and_stereo() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut record) = actor_scene();
    let bones = [IDENTITY.map(|x| x as f32); 2];
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    let lamps = [[1.015625, 0.984375, 0., 2., 0.8, 0.2, 0.1, 0.]];
    let none = [-1., -1., -1., -1., 0.];
    for at in [frame::AMBIENT, frame::AMBIENT_TOP, frame::AMBIENT_BOTTOM] {
        view.values[at] = 0.4;
    }
    for extended in [false, true] {
        use bfe_render::shader as s;
        let mut lights = [0.; s::LIGHT2_FLOATS];
        lights[s::LIGHT2_META + 1] = 3.;
        world.set_sun(&view, 0, 0, None, extended.then_some(&lights));
        for (on, visible, gain, expected) in [
            (false, true, 0.5, 51u8),
            (true, true, 0.5, 102),
            (true, false, 0.5, 51),
            (true, true, 0., 51),
            (false, true, 0.5, 51),
            (true, true, 0.5, 102),
        ] {
            world.test_lamps(&mut actors, if on { &lamps } else { &[] }, none, &[]);
            record[draw::REC_LOOK..][..4].copy_from_slice(&[1., 0., 0., gain]);
            record[draw::REC_EXTRA + 13] = if visible { 1. } else { 0. };
            record[draw::REC_EXTRA + 16] = 0.;
            actors.pose(&input(&[record]), bones.as_flattened(), 0..1);
            let resident = world
                .prepare(&device, &queue, &pipeline, &mut actors)
                .unwrap();
            for (shift, x) in [(-0.125, 28usize), (0.125, 36)] {
                view.values[frame::VIEW + 12] = shift;
                view.values[frame::EYE] = -shift;
                assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 2);
                let pixels = read_pixels(&device, &queue, &target.color);
                let center = 4 * (32 * 64 + x);
                let actual = pixels[center];
                assert!(actual.abs_diff(expected) <= 2, "{actual} vs {expected}");
                assert_eq!(&pixels[center + 1..center + 4], &[0, 0, 255]);
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn lamp_selections_allow_matching_world_and_first_person_indices() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let bones = [IDENTITY.map(|v| v as f32); 2];
    let (mut world, mut actors, mut body) = actor_scene();
    let view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    let sources = [
        [0.515625, 0.984375, 0., 2., 0.8, 0., 0., 0.],
        [1.515625, 0.984375, -1., 2., 0.4, 0., 0., 0.],
    ];
    world.test_lamps(&mut actors, &sources, [0.; 5], &[]);
    body[draw::REC_WORLD + 12] = -0.5;
    body[draw::REC_EXTRA + 13] = 1.;
    body[draw::REC_EXTRA + 16] = 0.;
    let mut arms = body;
    arms[draw::REC_WORLD + 12] = 0.5;
    arms[draw::REC_WORLD + 14] = -1.;
    arms[draw::REC_EXTRA + 16] = 1.;
    actors.pose(&input(&[body]), bones.as_flattened(), 0..1);
    actors.append_view(&input(&[arms]), bones.as_flattened(), 1, Arms::OWN);
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 3);
    let pixels = read_pixels(&device, &queue, &target.color);
    for (x, expected) in [(16, 51u8), (48, 26)] {
        assert!(pixels[4 * (32 * 64 + x)].abs_diff(expected) <= 2);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn lamp_indices_survive_trimming_invisible_instances() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    use crate::graphics::{map::Lighting, world::lamps::Frame as LampFrame};
    use bfe_content_native::loader::MaterialKind;
    use bfe_render::shader as s;
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    for at in [frame::AMBIENT_TOP, frame::AMBIENT_BOTTOM] {
        view.values[at..][..3].copy_from_slice(&[0.9, 0.4, 0.1]);
    }
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    let lamp = [[0.015625, 0.984375, 0., 2., 0.8, 0.2, 0.1, 0.]];
    let picked = [0., -1., -1., -1., 1.];
    let none = [-1., -1., -1., -1., 0.];
    for placed in [false, true] {
        let identity = IDENTITY.map(|v| v as f32);
        let mut wall = Mesh {
            vertices: [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]
                .map(|position| Vertex {
                    position,
                    ..Default::default()
                })
                .to_vec(),
            indices: vec![0, 1, 2],
            transforms: vec![identity],
            texture: None,
            bump: None,
            finish: Default::default(),
            terrain: None,
            blend: Blend::Opaque,
            sky: false,
            double_sided: true,
            far: false,
            lighting: Lighting::Lit,
        };
        let mut lamps = LampFrame::default();
        if placed {
            let mut invisible = identity;
            invisible[12] = -100.;
            wall.transforms.insert(0, invisible);
            lamps.placed(std::slice::from_mut(&mut wall));
        } else {
            lamps.world_mesh(&mut wall, 0, MaterialKind::Dynamic, 1);
        }
        let mut world = World::new(Map {
            lamps,
            meshes: vec![wall],
            ..Default::default()
        });
        let mut actors = Actors::default();
        world.set_sun(&view, 0, 0, None, Some(&lights));
        world.test_lamps(&mut actors, &lamp, picked, &[none, picked]);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let image = read_pixels(&device, &queue, &target.color);
        let at = 4 * (32 * 64 + 32);
        let expected = if placed {
            [255u8, 131, 40]
        } else {
            [255u8, 97, 30]
        };
        for k in 0..3 {
            assert!(image[at + k].abs_diff(expected[k]) <= 2);
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn the_actor_fade_does_not_shorten_with_the_scenery() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, record) = actor_scene();
    let bones = [IDENTITY.map(|x| x as f32); 2];
    // Orthographic view with the actor 65 metres away. The green backdrop
    // sits slightly deeper in clip space. Only the actor has a longer range.
    let mut bank = input(&[record]);
    bank[frame::PROJECTION + 10] = 0.01;
    bank[frame::VIEW + 14] = -65.;
    bank[frame::EYE + 2] = 65.;
    bank[frame::AMBIENT..][..3].fill(1.);
    bank[frame::FADE..][..2].copy_from_slice(&[30., 40.]);
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    for (fade, expected) in [
        (None, 0u8),
        (Some([80., 100.]), 255),
        (Some([60., 70.]), 128),
        (None, 0),
    ] {
        actors.fade = fade;
        actors.pose(&bank, bones.as_flattened(), 0..1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let i = 4 * (32 * 64 + 32);
        assert!(
            pixels[i].abs_diff(expected) <= 1 && pixels[i + 1].abs_diff(255 - expected) <= 1,
            "{fade:?} gave {:?}",
            &pixels[i..i + 4]
        );
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn armor_reflections_follow_all_six_eye_directions_and_diffuse_gloss() {
    use bfe_render::shader as s;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let colors = [
        [255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255],
        [0, 255, 255, 255], [255, 0, 255, 255], [255, 255, 0, 255],
    ];
    let mut world = World::new(Map {
        textures: vec![
            Image::rgba(1, 1, vec![0, 0, 0, 128]),
            Image::rgba(3, 2, colors.as_flattened().to_vec()),
        ],
        meshes: vec![actor_backdrop()],
        ..Default::default()
    });
    let mut actors = Actors::default();
    actors.enable(&[17, 29]);
    let mut mesh = triangle(true);
    mesh.buffers[0] = [-0.75f32, -0.75, 0., 0.75, -0.75, 0., 0., 0.75, 0.]
        .into_iter().flat_map(f32::to_le_bytes).collect();
    mesh.buffers[1] = [0f32, 0., 1.].repeat(3).into_iter().flat_map(f32::to_le_bytes).collect();
    actors.admit(42, &mesh, crate::graphics::actors::Surface { highlights: true, ..Default::default() });
    let mut rec = row(42);
    rec[draw::REC_KIND] = 1.;
    rec[draw::REC_TEXTURES] = 17.;
    rec[draw::REC_BONES] = 2.;
    rec[draw::REC_SPECULAR..][..4].copy_from_slice(&[232., 1., 1., 1.]);
    let bones = [IDENTITY.map(|x| x as f32); 2];
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    let mut view = View { values: input(&[])[..frame::LEN].try_into().unwrap() };
    // A +Z normal reverses the X and Y components of the eye vector.
    // No sunlight. The last draw must forget the previous reflection.
    for (i, eye) in [
        [-3., 0., 0.], [3., 0., 0.], [0., -3., 0.], [0., 3., 0.],
        [0., 0., 3.], [0., 0., -3.], [0., 0., 3.], [0., 0., 3.],
    ].into_iter().enumerate() {
        rec[draw::REC_ENVIRONMENT] = if i == 7 { 0. } else { 29. + 2. };
        rec[draw::REC_CONSTANT_GLOSS] = f64::from(i == 6);
        view.values[frame::EYE..][..3].copy_from_slice(&eye);
        world.set_sun(&view, 0, 0, None, Some(&lights));
        actors.pose(&input(&[rec]), bones.as_flattened(), 0..1);
        let scene = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        pipeline.draw(&device, &queue, scene, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let at = 4 * (32 * 64 + 32);
        let actual = &pixels[at..at + 3];
        let expected = match i {
            6 => colors[4],
            7 => [0; 4],
            _ => colors[i].map(|v| if v == 0 { 0 } else { 128 }),
        };
        assert!(actual.iter().zip(expected).all(|(&v, e)| v.abs_diff(e) <= 1),
            "eye {eye:?}, pass {i}: {actual:?} vs {expected:?}");
    }
}
