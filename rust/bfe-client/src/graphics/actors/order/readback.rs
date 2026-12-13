//! The same published buffers feed both cameras. Test color composition in
//! addition to draw counts so wrong side order and accidental replays show up.
use super::*;
use crate::graphics::{actors::Surface, map::Lighting};
use bfe_render::effects as fx;

const TRIANGLE: [[f32; 3]; 3] = [[-0.9, -0.9, 0.], [0.9, -0.9, 0.], [0., 0.9, 0.]];

fn sheet(color: [f32; 4], depths: &[f32]) -> Mesh {
    Mesh {
        vertices: TRIANGLE
            .map(|position| Vertex {
                position,
                color,
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: depths
            .iter()
            .map(|&z| {
                let mut m = IDENTITY.map(|v| v as f32);
                m[14] = z;
                m
            })
            .collect(),
        texture: None,
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend: Blend::Alpha,
        double_sided: true,
        far: false,
        sky: false,
        lighting: Lighting::Effect,
    }
}

fn center(device: &Device, queue: &Queue, target: &Target) -> [u8; 4] {
    let pixels = read_pixels(device, queue, &target.color);
    let index = (SIZE * (SIZE / 2) + SIZE / 2) as usize;
    pixels.as_chunks::<4>().0[index]
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn reversing_one_published_scene_moves_a_glow_through_skinned_and_repeated_alpha() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut world = World::new(Map {
        // Near slot comes first. The red actor must interrupt this batch.
        meshes: vec![sheet([0., 0., 1., 0.5], &[-0.6, 0.3])],
        textures: vec![Image::rgba(1, 1, vec![255, 0, 0, 128])],
        ..Default::default()
    });
    let mut actors = Actors::default();
    actors.enable(&[17]);
    let geometry = |skinned| {
        let mut geo = triangle(skinned);
        geo.buffers[0] = TRIANGLE
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect();
        geo
    };
    actors.admit(
        42,
        &geometry(true),
        Surface {
            lighting: Lighting::Effect,
            ..Default::default()
        },
    );
    actors.admit_effect(7, &geometry(false), None, false, [0, 3]);
    let mut part = row(42);
    part[draw::REC_KIND] = draw::KIND_BLENDED;
    part[draw::REC_TEXTURES] = 17.;
    part[draw::REC_FLAGS] = 2.;
    part[draw::REC_BONES] = 2.;
    part[draw::REC_WORLD + 14] = -0.2;
    let bones = [IDENTITY.map(|v| v as f32); 2];
    actors.pose(&input(&[part]), bones.as_flattened(), 0..1);
    let mut rows = [0.; fx::DRAW_AT + fx::DRAW_STRIDE];
    rows[fx::IN_DRAWS] = 1.;
    let glow = &mut rows[fx::DRAW_AT..];
    glow[0] = fx::KIND_MODEL as f64;
    glow[1] = 7.;
    glow[fx::DRAW_KEY + 4] = 0.6;
    let mut matrix = IDENTITY;
    matrix[14] = 0.6;
    actors.append_effects(&rows, &[0., 1., 0., 0.5], &matrix);
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    for sign in [1., -1., 1.] {
        let mut view = View {
            values: input(&[])[..frame::LEN].try_into().unwrap(),
        };
        view.values[frame::VIEW] = sign;
        view.values[frame::VIEW + 10] = sign;
        assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 8);
        let rgba = center(&device, &queue, &target);
        // The additive green source passes through three half-alpha layers
        // in the first view, and is right in front of them in the reverse.
        let green = if sign > 0. { 17 } else { 129 };
        for (actual, expected) in rgba[..3].iter().zip([65, green, 162]) {
            assert!(
                actual.abs_diff(expected) <= 3,
                "camera {sign}, color {rgba:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn mirrored_two_sided_glass_draws_the_back_before_the_authored_front() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    for mirror in [1., -1.] {
        // Front indices deliberately precede the back indices. One unculled
        // pass leaves blue on top. The material's two passes leave red on top.
        let mut mesh = sheet([1., 0., 0., 0.5], &[0.]);
        mesh.transforms[0][0] = mirror;
        mesh.vertices.extend(TRIANGLE.map(|position| Vertex {
            position,
            color: [0., 0., 1., 0.5],
            ..Default::default()
        }));
        mesh.indices.extend([3, 5, 4]);
        let mut world = World::new(Map {
            meshes: vec![mesh],
            ..Default::default()
        });
        let mut actors = Actors::default();
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 2);
        let rgba = center(&device, &queue, &target);
        assert!(
            rgba[0].abs_diff(130) <= 3 && rgba[2].abs_diff(69) <= 3,
            "mirror {mirror}, color {rgba:?}"
        );
    }
}
