//! Character fades keep the material program but switch to a sorted blend.
//! Exercise the same pose, material, depth and motion paths as a live frame.
use super::*;
use crate::graphics::{actors::Surface, map::Lighting};

const BODY: u32 = 0;
const MASK: u32 = 37;
const GLASS: u32 = 38;

fn blends(actors: &mut Actors) {
    actors.admit_fade(BODY, 8);
    actors.admit_fade(MASK, 14);
}

// The producer has disabled alpha-to-coverage on the submitted records.
// Authored glass can have the same flags, kind and fade as a promoted part.
fn blended(mut part: Row, id: u32, fade: f64) -> Row {
    part[draw::REC_KIND] = if part[draw::REC_KIND] == 1. {
        draw::KIND_BLENDED
    } else {
        draw::KIND_BLENDED_RIGID
    };
    part[draw::REC_FLAGS] = f64::from(part[draw::REC_FLAGS] as u32 & !4);
    part[draw::REC_BLEND] = f64::from(id);
    part[draw::REC_FADE] = fade;
    part
}

#[test]
fn reused_cloth_recovers_coverage_by_blend_and_keeps_shadow_only_masks() {
    let mut actors = Actors::default();
    actors.enable(&[17]);
    blends(&mut actors);
    actors.admit_stream(8, &triangle(false), Surface::default());
    actors.stream_indices(8, &[0, 1, 2]);
    actors.stream_vertices(8, &[[0., 0., 0., 0., 0., 1., 0., 0.]; 3], [255; 4]);
    let mut cloth = row(8);
    cloth[draw::REC_TEXTURES] = 17.;
    cloth[draw::REC_FLAGS] = 14.;
    cloth[draw::REC_WORLD] = -1.;
    cloth[draw::REC_MOTION_ID] = 33.;
    actors.pose_with_shadows(&input(&[cloth]), &[], 1, 1);
    assert_eq!(actors.draws[0].blend, Blend::Cutout);
    assert_eq!(actors.draws[0].order, None);

    for (handle, material, shadow) in [
        (MASK, Blend::Cutout, Blend::Cutout),
        (GLASS, Blend::Alpha, Blend::Opaque),
        (BODY, Blend::Opaque, Blend::Opaque),
        (MASK, Blend::Cutout, Blend::Cutout),
    ] {
        let part = blended(cloth, handle, 0.94);
        let mut excluded = part;
        excluded[draw::REC_FLAGS] += f64::from(draw::NO_SHADOW);
        let bank = input(&[part, part, excluded]);
        actors.pose_with_shadows(&bank, &[], 1, 3);
        assert_eq!(actors.draws.len(), 2);
        for (i, draw) in actors.draws.iter().enumerate() {
            assert_eq!(draw.blend, material);
            assert_eq!(draw.caster_blend, Some(shadow));
            assert_eq!(draw.shadow_only, i != 0);
            assert!(draw.mirrored && draw.side == 2 && draw.order.is_some());
        }
        assert!((actors.vertices[0].color[3] - 0.06).abs() < 1e-6);
        let (_, allocations) =
            bfe_test_alloc::measure_thread(|| actors.pose_with_shadows(&bank, &[], 1, 3));
        assert_eq!(allocations, 0);
    }
    actors.pose(&input(&[blended(cloth, MASK, 1.)]), &[], 0..1);
    assert!(actors.draws.is_empty());
}

fn unlit() -> Surface {
    Surface {
        lighting: Lighting::Unlit,
        ..Default::default()
    }
}

fn pixel(device: &Device, queue: &Queue, image: &Texture, x: usize) -> [u8; 4] {
    read_pixels(device, queue, image).as_chunks::<4>().0[32 * SIZE as usize + x]
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn blended_cutouts_test_texture_alpha_before_the_actor_fade() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut world = World::new(Map {
        meshes: vec![actor_backdrop()],
        textures: [127, 128].map(|a| Image::rgba(1, 1, vec![255, 0, 0, a])).into(),
        ..Default::default()
    });
    let mut actors = Actors::default();
    actors.enable(&[17, 18]);
    actors.admit(42, &triangle(true), Surface { additive: true, ..unlit() });
    actors.admit(43, &triangle(false), unlit());
    let bones = [IDENTITY.map(|v| v as f32); 2];
    for (mesh, kind, green) in [(42, draw::KIND_BLENDED, 255), (43, draw::KIND_BLENDED_RIGID, 191)] {
        for (texture, visible) in [(17., false), (18., true)] {
            // Two copies share the same image and blend. Only the left one is masked.
            let rows = [true, false].map(|masked| {
                let mut part = row(mesh);
                part[draw::REC_KIND] = kind;
                part[draw::REC_BONES] = if mesh == 42 { 2. } else { 0. };
                part[draw::REC_TEXTURES] = texture;
                part[draw::REC_FLAGS] = if masked { 12. } else { 8. };
                part[draw::REC_FADE] = 0.5;
                part[draw::REC_WORLD + 12] = if masked { -0.75 } else { 0.25 };
                part[draw::REC_WORLD + 13] = -0.25;
                part
            });
            let bank = input(&rows);
            actors.pose(&bank, bones.as_flattened(), 0..2);
            let view = View { values: bank[..frame::LEN].try_into().unwrap() };
            let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
            pipeline.draw(&device, &queue, resident, &view, &target);
            let image = read_pixels(&device, &queue, &target.color);
            for (x, drawn) in [(16, visible), (48, true)] {
                let actual = image.as_chunks::<4>().0[32 * SIZE as usize + x];
                let expected = if drawn { [64, green, 0] } else { [0, 255, 0] };
                assert!(actual.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                    "mesh {mesh}, texture {texture}, x {x}, got {actual:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn fading_solids_write_matching_depth_and_motion_only_inside_the_mask_in_both_eyes() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    target.motion = materials::texture(
        &device,
        "fade motion",
        [SIZE; 2],
        TextureFormat::Rg16Float,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING,
        1,
    )
    .create_view(&Default::default());
    target.post_view.output = [SIZE; 2];
    target.post_view.temporal = true;
    let mut world = World::new(Map {
        meshes: vec![actor_backdrop()],
        textures: [
            [255, 0, 0, 0],
            [255, 0, 0, 127],
            [255, 0, 0, 128],
            [0, 0, 255, 128],
            [80, 0, 0, 128],
        ]
        .map(|rgba| Image::rgba(1, 1, rgba.to_vec()))
        .into(),
        ..Default::default()
    });
    world.options.samples = 4;
    let mut actors = Actors::default();
    actors.enable(&[17, 18, 19, 20, 21]);
    blends(&mut actors);
    actors.admit(42, &triangle(true), unlit());
    actors.admit(
        43,
        &triangle(true),
        Surface {
            additive: true,
            ..unlit()
        },
    );
    actors.admit(
        44,
        &triangle(true),
        Surface {
            lighting: Lighting::MaskedGlow,
            ..unlit()
        },
    );
    let bones = [IDENTITY.map(|v| v as f32); 2];
    let mut part = row(42);
    part[draw::REC_KIND] = 1.;
    part[draw::REC_BONES] = 2.;
    part[draw::REC_WORLD + 12] = -0.25;
    part[draw::REC_WORLD + 13] = -0.25;
    part[draw::REC_FLAGS] = 8.;
    // Deliberately draw a blue layer behind the actor last. It can only
    // show through a rejected texel or an authored translucent material.
    let mut rear = blended(part, GLASS, 0.);
    rear[draw::REC_TEXTURES] = 20.;
    rear[draw::REC_WORLD + 14] = 0.4;
    rear[draw::REC_BLEND + 2] = 1.;
    part[draw::REC_MOTION_ID] = 73.;
    for (id, mesh, sampler, writes, rgb) in [
        (BODY, 42., 17., true, [64, 191, 0]),
        (MASK, 42., 18., false, [0, 127, 128]),
        (MASK, 42., 19., true, [64, 191, 0]),
        // The half-strength glow mask still controls emission.
        (BODY, 44., 21., true, [35, 191, 0]),
        (GLASS, 42., 19., false, [16, 111, 128]),
        (GLASS, 43., 19., false, [16, 127, 128]),
    ] {
        let mut front = part;
        front[draw::REC_GEOMETRY] = mesh;
        front[draw::REC_TEXTURES] = sampler;
        if id == MASK {
            front[draw::REC_FLAGS] = 14.;
            front[draw::REC_WORLD] = -1.;
            front[draw::REC_WORLD + 12] = 0.25;
        }
        let mut previous = front;
        previous[draw::REC_WORLD + 12] -= 0.25;
        actors.pose(&input(&[previous]), bones.as_flattened(), 0..1);
        let bank = input(&[blended(front, id, 0.75), rear]);
        actors.pose(&bank, bones.as_flattened(), 0..2);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        for (shift, x) in [(-0.125, 28), (0.125, 36)] {
            let mut view = View {
                values: bank[..frame::LEN].try_into().unwrap(),
            };
            view.values[frame::VIEW + 12] = shift;
            assert_eq!(
                pipeline.draw(&device, &queue, resident, &view, &target),
                3 + usize::from(id == MASK)
            );
            let color = pixel(&device, &queue, &target.color, x);
            let depth = f32::from_le_bytes(pixel(&device, &queue, target.depth.texture(), x));
            let [a, b, c, d] = pixel(&device, &queue, target.motion.texture(), x);
            let horizontal = u16::from_le_bytes([a, b]);
            let vertical = u16::from_le_bytes([c, d]);
            assert!(
                color.iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 2),
                "blend {id}, sampler {sampler}, eye {shift}, got {color:?}"
            );
            assert!((depth - if writes { 0.5 } else { 0.9 }).abs() < 1e-5);
            // A quarter clip unit is 0.125 UV, encoded as binary16.
            if writes {
                assert!(horizontal.abs_diff(0x3000) <= 1);
            } else {
                assert_eq!(horizontal & 0x7fff, 0);
            }
            assert_eq!(vertical & 0x7fff, 0);
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn moving_cloth_smooths_only_the_mask_under_msaa_and_fades_after_the_horizon_mix() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    target.post_view.output = [SIZE; 2];
    let mut world = World::new(Map {
        meshes: vec![sky_layer(1, Blend::Opaque, 0.), actor_backdrop()],
        textures: vec![
            Image::rgba(2, 1, vec![255, 0, 0, 0, 255, 0, 0, 255]),
            Image::rgba(1, 1, vec![0, 0, 255, 255]),
        ],
        ..Default::default()
    });
    world.options.samples = 4;
    let mut actors = Actors::default();
    actors.enable(&[17, 18]);
    blends(&mut actors);
    actors.admit_stream(8, &triangle(false), unlit());
    actors.stream_indices(8, &[0, 1, 2]);
    // At column 32 the filtered mask is 0.515625, with width 0.125.
    // The adjacent columns are wholly outside and inside respectively.
    let cloth = [[-1., -1.], [1., -1.], [0., 1.]]
        .map(|[x, y]| [x, y, -0.5, 0., 0., 1., 0.4765625 + 2. * x, 0.5]);
    actors.stream_vertices(8, &cloth, [255; 4]);
    let mut part = row(8);
    part[draw::REC_FLAGS] = 14.;
    part[draw::REC_TEXTURES] = 17.;
    let bank = input(&[blended(part, MASK, 0.5)]);
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    // The actor's distance band mixes red with the fixed blue horizon.
    // The half-opacity cloth then blends over the green near plane.
    actors.fade = Some([0., 1.]);
    actors.pose(&bank, &[], 0..1);
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    for temporal in [false, true, false] {
        target.post_view.temporal = temporal;
        pipeline.draw(&device, &queue, resident, &view, &target);
        let image = read_pixels(&device, &queue, &target.color);
        let center = if temporal {
            [64, 128, 64]
        } else {
            [44, 168, 44]
        };
        for (x, rgb) in [(31, [0, 255, 0]), (32, center), (33, [64, 128, 64])] {
            let color = image.as_chunks::<4>().0[32 * SIZE as usize + x];
            assert!(
                color.iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 6),
                "temporal {temporal}, column {x}, got {color:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn a_fading_cutout_keeps_its_original_shadow_until_removed() {
    use bfe_render::shader as s;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (_, mut actors, mut part) = actor_scene();
    blends(&mut actors);
    actors.generated_image(18, 1, 1, &[255, 0, 0, 0]);
    let mut ground = actor_backdrop();
    ground.lighting = Lighting::Baked;
    let mut world = World::new(Map {
        meshes: vec![ground],
        textures: vec![Image::rgba(1, 1, vec![255, 0, 0, 128])],
        ..Default::default()
    });
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::AMBIENT_TOP..][..3].fill(1.);
    view.values[frame::AMBIENT_BOTTOM..][..3].fill(1.);
    view.values[frame::SHADOW_STRENGTH] = 1.;
    view.values[frame::SUN_DIRECTION..][..3].copy_from_slice(&[0.625, 0., 1.]);
    let mut lights = [0.; s::LIGHT2_FLOATS];
    lights[s::LIGHT2_META + 1] = 3.;
    lights[s::LIGHT2_TERRAIN_LIGHT + 1] = 1.;
    lights[s::LIGHT2_TERRAIN_LIGHT + 3] = 0.25;
    world.set_sun(&view, 4, 1024, None, Some(&lights));
    part[draw::REC_FLAGS] = 14.;
    let bones = [IDENTITY.map(|x| x as f32); 2];
    let mut sample = |record| {
        actors.pose_with_shadows(&input(&[record]), bones.as_flattened(), 1, 1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        // The light projects the triangle half a screen unit to the right.
        read_pixels(&device, &queue, &target.color)
            .as_chunks::<4>()
            .0[34 * 64 + 48][1]
    };
    let shadow = sample(part);
    assert!((63..190).contains(&shadow), "green {shadow}");
    assert_eq!(sample(blended(part, MASK, 0.94)), shadow);
    assert_eq!(sample(blended(part, MASK, 1.)), 255);
    part[draw::REC_TEXTURES] = 18.;
    assert_eq!(sample(blended(part, MASK, 0.25)), 255);
}
