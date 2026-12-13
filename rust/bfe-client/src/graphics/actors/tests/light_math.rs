//! Material probes use linear RGBA8 values before post processing.
use super::*;
use super::super::{Attribute, Geometry, Scalar, Surface};
use crate::graphics::map::{self, Finish, Lighting};
use bfe_render::shader as s;

fn rgba(mesh: &mut Geometry, name: &str, colors: [[f32; 4]; 3]) {
    mesh.attributes.push(Attribute {
        name: name.into(),
        buffer: mesh.buffers.len(),
        scalar: Scalar::Float,
        size: 4,
        normalized: false,
        offset: 0,
        stride: 0,
    });
    mesh.buffers.push(
        colors
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect(),
    );
}

fn face() -> Geometry {
    let mut mesh = triangle(true);
    mesh.buffers[0] = [-1f32, -1., 0., 1., -1., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    mesh.buffers[1] = [0f32, 0., 1.]
        .repeat(3)
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    mesh
}

fn baked_face() -> Geometry {
    let mut mesh = face();
    let light = [0.1, 0.5, 0.4, 0.];
    let tint = [0.8, 0.4, 0., 0.];
    rgba(&mut mesh, "bakedLight", [light, light, [0.8, 0.1, 0.2, 0.]]);
    rgba(&mut mesh, "vertexTint", [tint, tint, [0.2, 0.4, 0., 0.]]);
    mesh
}

fn skinned(gain: f64) -> Row {
    let mut r = row(42);
    r[draw::REC_KIND] = 1.;
    r[draw::REC_BONES] = 2.;
    r[draw::REC_TEXTURES] = 17.;
    r[draw::REC_LOOK..][..4].copy_from_slice(&[1., 0., 0., gain]);
    r
}

#[test]
fn skin_keeps_baked_light_tint_gain_and_fade_independent_in_either_attribute_order() {
    use crate::graphics::actors::{pose::Palette, source::Source};
    use crate::graphics::world::lamps::Rows;
    let mut mesh = baked_face();
    let group = bfe_content_native::geometry::Group {
        first: 0,
        count: 3,
        material: 0,
    };
    let mut bones = [IDENTITY.map(|x| x as f32); 2];
    bones[1][12] = 2.;
    for (mode, result) in [
        (Lighting::Lit, Lighting::Baked),
        (Lighting::Unlit, Lighting::Baked),
        (Lighting::MaskedGlow, Lighting::MaskedGlow),
    ] {
        let surface = Surface {
            lighting: mode,
            no_points: mode != Lighting::Lit,
            ..Default::default()
        };
        let source = Source::new(&mesh, surface, std::iter::once(group)).unwrap();
        assert_eq!(source.surface.lighting, result);
        for gain in [0., 0.33333334, 1., 3.] {
            let mut record = skinned(gain);
            record[draw::REC_FADE] = 0.25;
            let mut posed = Vec::new();
            Palette::default()
                .append(
                    &mut posed,
                    &source,
                    super::super::pose::Pose {
                        row: &record,
                        bones: bones.as_flattened(),
                        world: &IDENTITY,
                        time: 0.,
                    },
                    &mut Rows::default(),
                )
                .unwrap();
            assert_eq!(posed[0].position, [-0.5, -1., 0.]);
            assert_eq!(posed[0].color, [0.1, 0.5, 0.4, 0.75]);
            assert_eq!(posed[0].weights0, [204, 102, 0, 255]);
            assert_eq!(posed[2].color, [0.8, 0.1, 0.2, 0.75]);
            assert_eq!(posed[2].weights0, [51, 102, 0, 255]);
            let bits = u32::from_le_bytes(posed[0].weights1);
            if gain == 1. {
                assert_eq!(bits, 0);
            } else {
                assert_eq!(bits >> 31, 1);
                assert_eq!(f32::from_bits(bits & 0x7fff_ffff), gain as f32);
            }
        }
        mesh.attributes.reverse();
    }
}

#[test]
fn normalized_tint_preserves_black_and_each_authored_byte_beside_baked_light() {
    let mut mesh = face();
    rgba(&mut mesh, "bakedLight", [[0.3, 0.8, 1.2, 0.]; 3]);
    let bare = map::vertices(&mesh).unwrap();
    assert_eq!(bare[0].weights0, [0; 4]);
    for b in 0..=u8::MAX {
        let linear = f32::from(b) / 255.;
        let mut tinted = mesh.clone();
        rgba(&mut tinted, "vertexTint", [[linear, linear, linear, 0.]; 3]);
        for normalized in [false, true] {
            if normalized {
                let tint = tinted.attributes.last_mut().unwrap();
                tint.scalar = Scalar::U8;
                tint.normalized = true;
                tinted.buffers[tint.buffer] = [b, b, b, 0].repeat(3);
            }
            let v = map::vertices(&tinted).unwrap()[0];
            assert_eq!(v.weights0, [b, b, b, 255]);
            assert_eq!(v.color, [0.3, 0.8, 1.2, 1.]);
        }
    }
}

fn center(pixels: &[u8], expected: [u8; 3]) {
    let at = 4 * (32 * SIZE as usize + 32);
    let rgba = &pixels[at..at + 4];
    assert_eq!(rgba[3], 255);
    assert!(
        rgba.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2),
        "{rgba:?} vs {expected:?}"
    );
}

fn material_scene(mesh: &Geometry, mode: Lighting, placed: bool, albedo: u8) -> (World, Actors) {
    let mut actors = Actors::default();
    let mut map = Map {
        textures: vec![Image::rgba(1, 1, vec![albedo, albedo, albedo, 255])],
        ..Default::default()
    };
    let enabled = mode == Lighting::Lit;
    if placed {
        let baked = mesh.attributes.iter().any(|a| a.name == "bakedLight");
        map.meshes.push(Mesh {
            vertices: map::vertices(mesh).unwrap(),
            indices: mesh.indices.clone(),
            transforms: vec![IDENTITY.map(|x| x as f32)],
            texture: Some(0),
            bump: None,
            terrain: None,
            sky: false,
            far: false,
            double_sided: false,
            blend: Blend::Opaque,
            lighting: if baked && matches!(mode, Lighting::Lit | Lighting::Unlit) {
                Lighting::Baked
            } else {
                mode
            },
            finish: Finish::default().actor_points(enabled, baked),
        });
        map.lamps.placed(&mut map.meshes);
    } else {
        map.meshes.push(actor_backdrop());
        actors.enable(&[17]);
        actors.admit(
            42,
            mesh,
            Surface {
                lighting: mode,
                no_points: !enabled,
                ..Default::default()
            },
        );
    }
    (World::new(map), actors)
}

fn publish(world: &mut World, actors: &mut Actors, placed: bool, gain: f64, lamp: bool) {
    let mut record = skinned(gain);
    if placed {
        world.test_placement(record, None);
    } else {
        record[draw::REC_EXTRA + 13] = f64::from(lamp);
        let bones = [IDENTITY.map(|x| x as f32); 2];
        actors.pose(&input(&[record]), bones.as_flattened(), 0..1);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn dynamic_actors_clamp_before_gain_and_add_fixtures_after_gain_in_both_games() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    for at in [frame::AMBIENT_TOP, frame::AMBIENT_BOTTOM] {
        view.values[at..][..3].copy_from_slice(&[0.8, 0.6, 0.3]);
    }
    view.values[frame::SUN_DIRECTION + 2] = -1.;
    view.values[frame::SUN_COLOR..][..3].copy_from_slice(&[0.8, 0.6, 0.3]);
    let lamp = [[0.015625, -0.015625, 1., 2., 0.4, 0.8, 0.2, 0.]];
    // Albedo 128 makes light escaping either clamp visible even on RGBA8.
    for extended in [false, true] {
        let mut mesh = face();
        if extended {
            rgba(&mut mesh, "vertexTint", [[1., 0.5, 0.25, 0.]; 3]);
        }
        for placed in [false, true] {
            let (mut world, mut actors) = material_scene(&mesh, Lighting::Lit, placed, 128);
            world.set_sun(&view, 0, 0, None, extended.then_some(&lights));
            // Incident RGB = (1.6, 1.2, 0.6). The lamp adds (3/4)^2 times its color.
            for (gain, on, first, second) in [
                (0.5, false, [64, 64, 38], [64, 38, 10]),
                (0.5, true, [93, 122, 53], [93, 67, 13]),
                (0., true, [29, 58, 14], [29, 29, 4]),
                (3., false, [128, 128, 128], [128, 128, 58]),
            ] {
                let picked = [0., -1., -1., -1., 1.];
                world.test_lamps(
                    &mut actors,
                    if on { &lamp } else { &[] },
                    [0.; 5],
                    &[picked],
                );
                publish(&mut world, &mut actors, placed, gain, on);
                let scene = world
                    .prepare(&device, &queue, &pipeline, &mut actors)
                    .unwrap();
                pipeline.draw(&device, &queue, scene, &view, &target);
                center(
                    &read_pixels(&device, &queue, &target.color),
                    if extended { second } else { first },
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn classic_actors_interpolate_sun_and_hemisphere_but_evaluate_points_per_pixel() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::SUN_DIRECTION + 2] = -1.;
    view.values[frame::SUN_COLOR] = 1.;
    view.values[frame::AMBIENT_TOP + 1] = 1.;
    view.values[s::FRAME_LIGHT_COUNT] = 1.;
    view.values[s::FRAME_LIGHTS..][..8]
        .copy_from_slice(&[0.015625, -0.015625, -1., 2., 0., 0., 1., 0.]);
    let mut mesh = face();
    // Unequal lengths expose a missing normalization before interpolation.
    mesh.buffers[1] = [0f32, 0., -2., 0., 0., -2., 0., 3., 4.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    // Top vertex weight t = 63/128. Classic sun is 0.8t, hemisphere
    // (1 + 0.6t)/2. Extended uses normalized (0, 0.6t, 1.8t - 1) for both.
    for placed in [false, true] {
        let (mut world, mut actors) = material_scene(&mesh, Lighting::Lit, placed, 255);
        publish(&mut world, &mut actors, placed, 1., false);
        for (extended, rgb) in [(false, [100, 165, 69]), (true, [0, 246, 69])] {
            world.set_sun(&view, 0, 0, None, extended.then_some(&lights));
            let scene = world
                .prepare(&device, &queue, &pipeline, &mut actors)
                .unwrap();
            pipeline.draw(&device, &queue, scene, &view, &target);
            center(&read_pixels(&device, &queue, &target.color), rgb);
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn baked_live_and_placed_parts_add_vertex_and_local_points_before_tint() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mesh = baked_face();
    let plain = face();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // Clip the z=0.8 backdrop out of the near pass so it cannot occlude
    // a far-only ship. The near test face at z=0 stays in view.
    view.values[frame::PROJECTION + 10] = 2.;
    view.values[frame::FADE..][..2].copy_from_slice(&[15., 30.]);
    view.values[s::FRAME_LIGHT_COUNT] = 1.;
    view.values[s::FRAME_LIGHTS..][..8].copy_from_slice(&[0., 1., 0.25, 0.5, 0., 1., 0., 0.]);
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    lights[s::LIGHT2_LOCAL_META] = 1.;
    lights[s::LIGHT2_LOCAL_SPHERE..][..4].copy_from_slice(&[0.015625, -0.015625, 1., 2.]);
    lights[s::LIGHT2_LOCAL_COLOR..][..4].copy_from_slice(&[1., 0., 0.4, -2.]);
    // Green interpolates from 0.75 at the top vertex. The map light
    // contributes (0.75, 0, 0.3) at the pixel. Blue tint is zero.
    for (geometry, mode, z, expected) in [
        (&mesh, Lighting::Lit, 0., [64, 34, 0]),
        (&mesh, Lighting::Unlit, 0., [29, 15, 0]),
        (&mesh, Lighting::MaskedGlow, 0., [86, 46, 0]),
        // Only the distant projection sees these ship parts. The dynamic
        // part misses the small green light at the pixel, unlike the bake.
        (&mesh, Lighting::Lit, -900., [64, 34, 0]),
        (&mesh, Lighting::Unlit, -900., [29, 15, 0]),
        (&plain, Lighting::Lit, -900., [96, 0, 38]),
    ] {
        view.values[s::FRAME_LIGHTS + 2] = z + 0.25;
        lights[s::LIGHT2_LOCAL_SPHERE + 2] = z + 1.;
        for placed in [false, true] {
            let (mut world, mut actors) = material_scene(geometry, mode, placed, 255);
            if z == 0. {
                publish(&mut world, &mut actors, placed, 0.5, false);
            } else {
                let mut record = skinned(0.5);
                record[draw::REC_WORLD + 14] = z;
                world.far_projection = Some([0.0005, 0.]);
                if placed {
                    world.test_placement(record, Some([500., 560.]));
                } else {
                    actors.ship_projection = Some([0.0005, 0.]);
                    actors.ship_parts = 0..1;
                    let mut bank = input(&[record]);
                    bank[..frame::LEN].copy_from_slice(&view.values);
                    let bones = [IDENTITY.map(|x| x as f32); 2];
                    actors.pose(&bank, bones.as_flattened(), 0..1);
                    assert!(actors.draws[0].far && !actors.draws[0].near);
                }
            }
            world.set_sun(&view, 0, 0, None, Some(&lights));
            let scene = world
                .prepare(&device, &queue, &pipeline, &mut actors)
                .unwrap();
            // The distant projection adds a backdrop before the near pass.
            assert_eq!(
                pipeline.draw(&device, &queue, scene, &view, &target),
                1 + usize::from(z != 0.)
            );
            center(&read_pixels(&device, &queue, &target.color), expected);
        }
    }
}
