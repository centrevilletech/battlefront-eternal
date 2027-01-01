//! An offscreen draw through the game's actual actor, material and world passes.
use super::{draw, frame, input, row, triangle, Actors, Blend, Row, Vertex, IDENTITY};
use crate::{
    graphics::{
        map::{Image, Map, Mesh},
        materials,
        world::{Pipeline, Sample, Target, World},
    },
    scene::View,
};
use bfe_presentation::cameras::lens::Arms;
use wgpu::*;
mod ambient;
mod atmosphere;
mod effects;
mod fade;
#[path = "light_math.rs"]
mod light_math;
mod lighting;
mod multisample;
#[path = "../order/readback.rs"]
mod order;
mod placements;
mod reactive;
mod shafts;
mod shock;
mod specials;

// At 64 RGBA8 or RG16F pixels, a row satisfies WebGPU's copy alignment.
const SIZE: u32 = 64;

fn read_pixels(device: &Device, queue: &Queue, texture: &Texture) -> Vec<u8> {
    let buffer = device.create_buffer(&BufferDescriptor {
        size: (SIZE * SIZE * 4).into(),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        label: Some("actor readback"),
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(4 * SIZE),
                ..Default::default()
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(MapMode::Read, |result| result.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let pixels = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    pixels
}

fn gpu() -> (Device, Queue) {
    let instance = Instance::new(InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            Backends::METAL
        } else {
            Backends::VULKAN
        },
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    (device, queue)
}

// A textured red triangle in front of an unlit green plane.
fn actor_scene() -> (World, Actors, Row) {
    actor_scene_with(super::Surface {
        highlights: true,
        ..Default::default()
    })
}

fn actor_backdrop() -> Mesh {
    let identity = IDENTITY.map(|v| v as f32);
    Mesh {
        vertices: [[-6., -6., 0.8], [10., -6., 0.8], [-6., 10., 0.8]]
            .map(|position| Vertex {
                position,
                color: [0., 1., 0., 1.],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: vec![identity],
        texture: None,
        bump: None,
        finish: Default::default(),
        blend: Blend::Opaque,
        sky: false,
        double_sided: false,
        far: false,
        lighting: crate::graphics::map::Lighting::Unlit,
        terrain: None,
    }
}

fn actor_scene_with(surface: super::Surface) -> (World, Actors, Row) {
    let world = World::new(Map {
        lamps: Default::default(),
        placements: Default::default(),
        plants: Default::default(),
        ocean: Default::default(),
        traffic: Default::default(),
        seamed_skies: Vec::new(),
        water: None,
        meshes: vec![actor_backdrop()],
        textures: vec![Image::rgba(1, 1, vec![255, 0, 0, 255])],
    });
    let mut actors = Actors::default();
    actors.enable(&[17]);
    let mut mesh = triangle(true);
    mesh.buffers[0] = [-0.2f32, -0.2, 0., 0.2, -0.2, 0., 0., 0.2, 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    actors.admit(42, &mesh, surface);
    let mut record = row(42);
    record[draw::REC_KIND] = 1.;
    record[draw::REC_TEXTURES] = 17.;
    record[draw::REC_BONES] = 2.;
    record[draw::REC_MOTION_ID] = 8_589_934_600.;
    (world, actors, record)
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn tow_spans_follow_both_eyes_stop_at_depth_and_disappear_on_release() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    for (depth, shown) in [(Some(0.), true), (Some(0.9), false), (None, false)] {
        world.begin_tethers();
        if let Some(z) = depth {
            world.tether([1, 1, 3, 1], &[[-0.75, 0.3, z], [-0.5, 0.2, z], [-0.25, 0.3, z]]);
            world.tether([2, 1, 3, 1], &[[0.25, -0.3, z], [0.75, -0.3, z]]);
        }
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        for shift in [-0.125, 0.125] {
            view.values[frame::VIEW + 12] = shift;
            let sample = Sample { view: &view, previous: &view, offset: [0.; 3], headset: true };
            let (encoder, _) = pipeline.encode(&device, &queue, resident, sample, &target);
            queue.submit([encoder.finish()]);
            let pixels = read_pixels(&device, &queue, &target.color);
            let mut columns = [false; SIZE as usize];
            for (i, &color) in pixels.as_chunks::<4>().0.iter().enumerate() {
                if color == [0, 255, 0, 255] {
                    continue;
                }
                assert_eq!(color, [183, 181, 171, 255]);
                let x = i as i32 % 64 - (shift * 32.) as i32;
                assert!((7..=24).contains(&x) || (39..=56).contains(&x), "joined two cables");
                // A sloped native line can cover two rows of a column on
                // Vulkan. Verify the whole path and both vertical positions
                // independently of the backend's line rasterization rules.
                let y = (i / SIZE as usize) as f32 + 0.5;
                let line = if x > 32 {
                    41.6
                } else {
                    25.6 - 0.4 * (x as f32 + 0.5 - 16.).abs()
                };
                assert!((y - line).abs() <= 1., "stray pixel at ({x}, {y})");
                columns[x as usize] = true;
            }
            if shown {
                for x in (9..23).chain(41..55) {
                    assert!(columns[x], "gap in tow cable at column {x}");
                }
            } else {
                assert!(!columns.contains(&true));
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn invalid_cutout_exposes_the_background_while_a_white_prop_stays_visible() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut record) = actor_scene();
    actors.fallbacks(18, 19, Some(20));
    let bones = [IDENTITY.map(|v| v as f32); 2];
    record[draw::REC_FLAGS] = 6.;
    let green = [0, 255, 0, 255];
    for (sampler, rgba) in [
        (17., [255, 0, 0, 255]),
        (-1., green),
        (99., green),
        (18., green),
        (20., [255; 4]),
        (17., [255, 0, 0, 255]),
    ] {
        record[draw::REC_TEXTURES] = sampler;
        let mut bank = input(&[record]);
        bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
        let view = View { values: bank[..frame::LEN].try_into().unwrap() };
        actors.pose(&bank, bones.as_flattened(), 0..1);
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let center = (SIZE * (SIZE + 1) * 2) as usize;
        assert_eq!(&pixels[center..center + 4], &rgba, "sampler={sampler}");
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn model_uv_samples_authored_cells_and_repeating_detail_in_the_world_pipeline() {
    use crate::graphics::map::{Finish, Lighting};
    use bfe_content_native::loader::{material_swbf2, MaterialKind};
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let image = |f: fn(u8) -> [u8; 4]| Image::rgba(4, 4, (0..16).flat_map(f).collect());
    let panel = image(|i| [i * 16, 120, 0, 255]);
    let paint = Image::rgba(1, 1, vec![100, 100, 100, 255]);
    // Non-neutral detail with transparent alpha. Only RGB should modulate.
    let detail = image(|i| if i == 5 { [255, 0, 0, 0] } else { [0, 0, 255, 0] });
    let mesh = |texture, uv, record, detail| {
        let mut mesh = actor_backdrop();
        mesh.lighting = Lighting::Unlit;
        mesh.texture = Some(texture);
        for v in &mut mesh.vertices {
            v.uv = uv;
            v.color = [1.; 4];
        }
        let material = material_swbf2(record, MaterialKind::Unlit, 0, Some(texture), None).with_detail(detail);
        mesh.finish = Finish::mesh(&material, false);
        mesh.finish.detail = detail;
        mesh
    };
    let mut left = mesh(0, [-0.875, 1.125], serde_json::json!({"material":{"atlas":[16,10]}}), None);
    let mut right = mesh(1, [-0.90625, 1.0625], serde_json::json!({"material":{"detail":"overlay","detailScale":[4,6]}}), Some(2));
    left.vertices[1].position[0] = 0.;
    left.vertices[2].position[0] = 0.;
    left.vertices[0].position = [-6., 0., 0.8];
    right.vertices[0].position = [0., -6., 0.8];
    right.vertices[1].position = [6., 0., 0.8];
    right.vertices[2].position = [0., 6., 0.8];
    let mut world = World::new(Map {
        lamps: Default::default(), placements: Default::default(), plants: Default::default(),
        ocean: Default::default(), traffic: Default::default(), seamed_skies: Vec::new(), water: None,
        meshes: vec![left, right], textures: vec![panel, paint, detail],
    });
    let mut actors = Actors::default();
    let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
    let mut view = View { values: input(&[])[..frame::LEN].try_into().unwrap() };
    for (time, frame_id) in [(0., 0), (0.09, 0), (0.1, 1), (0.4, 4), (1.5, 15), (1.6, 0)] {
        view.values[frame::TIME] = time;
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        for (x, expected) in [(16, [16 * frame_id, 120, 0, 255]), (48, [200, 0, 0, 255])] {
            let at = (32 * SIZE as usize + x) * 4;
            assert_eq!(&pixels[at..at + 4], &expected, "x={x}, time={time}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn a_textured_actor_moves_with_the_palette_and_can_be_viewed_from_either_side() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    // Only the test needs a copyable motion target.
    let motion = materials::texture(
        &device,
        "actor motion readback",
        [SIZE; 2],
        TextureFormat::Rg16Float,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    );
    target.motion = motion.create_view(&Default::default());
    let identity = IDENTITY.map(|v| v as f32);
    let (mut world, mut actors, mut record) = actor_scene();
    let mut bank = input(&[record]);
    bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    let mut view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    for x in [-0.5, 0.5] {
        let mut bone = identity;
        bone[12] = x;
        actors.pose(&bank, [bone; 2].as_flattened(), 0..1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        // Reuse the published geometry while the camera crosses the actor.
        for camera_x in [0., x, x * 2.] {
            view.values[frame::VIEW + 12] = -f64::from(camera_x);
            assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 2);
            let pixels = read_pixels(&device, &queue, &target.color);
            let mut count = 0;
            let mut sum = 0;
            for (i, &pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                if pixel == [255, 0, 0, 255] {
                    count += 1;
                    sum += i % SIZE as usize;
                } else {
                    assert_eq!(pixel, [0, 255, 0, 255]);
                }
            }
            assert_eq!(count, 72);
            assert_eq!(sum as f32 / count as f32, (x - camera_x + 1.) * 32. - 0.5);
            if camera_x == x {
                let velocity = read_pixels(&device, &queue, &motion);
                let center = (SIZE * (SIZE / 2) + SIZE / 2) as usize * 4;
                let horizontal = u16::from_le_bytes([velocity[center], velocity[center + 1]]);
                // Motion is zero on initial admission, then half the screen
                // to the right. 0x3800 is 0.5 in the IEEE binary16 format.
                if x < 0. {
                    assert_eq!(horizontal & 0x7fff, 0);
                } else {
                    assert!(horizontal.abs_diff(0x3800) <= 1);
                }
                let vertical = u16::from_le_bytes([velocity[center + 2], velocity[center + 3]]);
                assert_eq!(vertical & 0x7fff, 0);
            }
        }
    }

    // At z=-5 the foreground depth is farther than the green surface in
    // clip space. The red triangle requires a separate first-person depth
    // pass, with the desktop arms lens or the headset's unscaled lens.
    view.values[frame::VIEW + 12] = 0.;
    record[draw::REC_WORLD + 14] = -5.;
    actors.pose(&bank, &[], 0..0);
    actors.append_view(&input(&[record]), [identity; 2].as_flattened(), 1, Arms { scale: 5., ..Arms::OWN });
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    for headset in [false, true] {
        let sample = Sample {
            view: &view,
            previous: &view,
            offset: [0.; 3],
            headset,
        };
        let (encoder, count) = pipeline.encode(&device, &queue, resident, sample, &target);
        assert_eq!(count, 2);
        queue.submit([encoder.finish()]);
        let pixels = read_pixels(&device, &queue, &target.color);
        let red = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|&&p| p == [255, 0, 0, 255])
            .count();
        if headset {
            assert!((1..72).contains(&red));
        } else {
            assert_eq!(red, 72);
        }
    }

    // A near forearm intersects the desktop cut plane. Both headset
    // positions must see it, with the original desktop crop unchanged.
    record[draw::REC_WORLD + 14] = -0.15;
    actors.pose(&bank, &[], 0..0);
    actors.append_view(&input(&[record]), [identity; 2].as_flattened(), 1, Arms::OWN);
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    for shift in [0., -0.032, 0.032] {
        view.values[frame::VIEW + 12] = shift;
        let sample = Sample {
            view: &view,
            previous: &view,
            offset: [0.; 3],
            headset: shift != 0.,
        };
        let (encoder, _) = pipeline.encode(&device, &queue, resident, sample, &target);
        queue.submit([encoder.finish()]);
        let pixels = read_pixels(&device, &queue, &target.color);
        let center = 4 * ((SIZE / 2 * SIZE + SIZE / 2) as usize);
        let expected = if shift == 0. { [0, 255, 0, 255] } else { [255, 0, 0, 255] };
        assert_eq!(pixels[center..center + 4], expected);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn bloom_spreads_only_bright_pixels_and_can_be_switched_live() {
    use bfe_render::post_chain::layout::facts as f;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    // Dynamic diffuse is capped at one. An unlit emitter keeps HDR gain.
    let (mut world, mut actors, mut record) = actor_scene_with(super::Surface {
        lighting: crate::graphics::map::Lighting::Unlit,
        ..Default::default()
    });
    let mut facts = [0.; f::LEN];
    facts[f::HDR_THRESHOLD] = 0.5;
    facts[f::HDR_FACTOR] = 1.;
    facts[f::HDR_PASSES] = 2.;
    facts[f::HDR_WEIGHT] = 1.;
    let bones = [IDENTITY.map(|v| v as f32); 2];
    // Red and green are disjoint until the halo extends beyond the triangle.
    // A clamped color buffer would lose the difference between 1 and 3.
    for (enabled, hdr, brightness, halo) in [
        (false, 1., 3., false),
        (true, 1., 1., false),
        (true, 1., 3., true),
        (true, 0., 1., true),
        (false, 0., 3., false),
    ] {
        facts[f::HDR] = hdr;
        world.set_post(enabled, 1., false, 0.25, &facts);
        record[draw::REC_LOOK + 3] = brightness;
        let mut bank = input(&[record]);
        bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
        let view = View {
            values: bank[..frame::LEN].try_into().unwrap(),
        };
        actors.pose(&bank, bones.as_flattened(), 0..1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let rgba = pixels.as_chunks::<4>().0;
        assert!(rgba.iter().any(|p| p[0] == 255));
        assert_eq!(
            rgba.iter().any(|p| p[0] > 0 && p[1] > 0),
            halo,
            "{enabled} {hdr} {brightness}"
        );
        assert_eq!(rgba[0], [0, 255, 0, 255]);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn smoke_covers_only_the_far_bolt_in_either_batch_order() {
    use crate::{graphics::particles::Frame, online::particles::Recipe};
    use bfe_render::effects as fx;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // Preserve clip positions but put everything beyond the near fade.
    view.values[26] = -1.;
    view.values[30] = -4.;
    view.values[10] = -1.;
    view.values[14] = -4.;
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[8., 20.]);
    let mut data = [[0.; 21]; 3];
    for (row, (x, z, size, red)) in data.iter_mut().zip([
        (0., 0.45, 1., 0.),
        (0.5, 0.3, 0.25, 0.5),
        (-0.5, 0.6, 0.25, 0.5),
    ]) {
        row[..8].copy_from_slice(&[x, 0., z, red, 0., 0., 1., size]);
        row[19..].fill(1.);
    }
    for (swbf2, enhanced, sniper) in [
        (false, false, false), (true, false, false), (true, true, false), (true, true, true),
    ] {
        let (mut world, mut actors, _) = actor_scene();
        let mut sprites = Frame::new(swbf2, &[]);
        sprites.register(0, Recipe { image: 0, analytic: false, bolt: false, additive: false });
        if sniper {
            sprites.register_sniper(1);
            data.as_flattened_mut()[21..58].copy_from_slice(&[
                0.3, 0., 0.3, 0.7, 0., 0.3, 1., 0., 0., 2.,
                0.1, 0.2, 2., 0., 0., 0.5, 1., 0.,
                -0.7, 0., 0.6, -0.3, 0., 0.6, 1., 0., 0., 2.,
                0.1, 0.2, 2., 0., 0., 0.5, 1., 0.,
                0.002,
            ]);
        } else if enhanced {
            sprites.register_tracers(1);
            data.as_flattened_mut()[21..50].copy_from_slice(&[
                0.3, 0., 0.3, -0.7, 0., 0.6,
                0.7, 0., 0.3, -0.3, 0., 0.6,
                1., 0., 0., 1., 1., 0., 0., 1.,
                0.1, 0.2, 0., 1., 0.1, 0.2, 0., 1.,
                0.002,
            ]);
        } else {
            sprites.register(1, Recipe { image: 0, analytic: false, bolt: true, additive: swbf2 });
        }
        world.particles = Some(Box::new(sprites));
        let mut unobscured = 0;
        for (a, b, alpha) in [(1., 2., 0.), (1., 2., 0.5), (2., 1., 0.5), (1., 2., 1.), (2., 1., 1.)] {
            data[0][6] = alpha;
            let mut rows = [0.; fx::INPUT_LEN];
            rows[fx::IN_DRAWS] = 2.;
            for (i, count, at, order) in [(0, 1., 0., a), (1, 2., 21., b)] {
                let row = &mut rows[fx::DRAW_AT + i * fx::DRAW_STRIDE..];
                row[..6].copy_from_slice(&[fx::KIND_BATCH as f64, i as f64, count, 0., at, count]);
                row[fx::DRAW_KEY + 5] = order;
            }
            if sniper {
                world.set_sniper(Some([1, 2]), &rows, data.as_flattened());
            }
            let sprites = world.particles.as_mut().unwrap();
            sprites.publish(&rows, data.as_flattened());
            sprites.pack_view(&view);
            let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
            pipeline.draw(&device, &queue, resident, &view, &target);
            let pixels = read_pixels(&device, &queue, &target.color);
            let rgba = pixels.as_chunks::<4>().0;
            let far = rgba[32 * 64 + 16];
            if alpha == 0. {
                unobscured = far[0];
                assert!(unobscured > 40, "missing far bolt: {far:?}");
            } else if alpha == 0.5 {
                assert!(far[0].abs_diff(unobscured / 2) <= 2, "{far:?} vs {unobscured}");
            } else {
                assert_eq!(far, [0, 0, 0, 255]);
            }
            let red = rgba[32 * 64 + 48][0];
            if enhanced {
                assert!(red > 100, "near capsule: {red}");
            } else {
                assert!(red.abs_diff(if swbf2 { 179 } else { 128 }) <= 1, "{red}");
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn unrelated_bolt_keeps_flash_and_smoke_pixels() {
    use crate::{graphics::particles::Frame, online::particles::Recipe};
    use bfe_render::effects as fx;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View { values: input(&[])[..frame::LEN].try_into().unwrap() };
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[1., 10.]);
    let mut frame = Frame::new(false, &[]);
    let mut input = [0.; fx::INPUT_LEN];
    let mut data = [[0.; 21]; 3];
    for (i, (x, z, red, alpha)) in [
        (-0.5, -0.3, 1., 1.), // flash
        (-0.5, -0.6, 0., 0.5), // smoke, deliberately behind the flash in depth
        (0.5, -0.45, 1., 1.), // visible bolt between the two depths
    ].into_iter().enumerate() {
        frame.register(i as u32, Recipe { image: 0, analytic: false, bolt: i == 2, additive: i == 0 });
        let row = &mut input[fx::DRAW_AT + i * fx::DRAW_STRIDE..];
        row[..6].copy_from_slice(&[fx::KIND_BATCH as f64, i as f64, 1., 0., (i * 21) as f64, 1.]);
        row[fx::DRAW_KEY + 5] = i as f64;
        data[i][..8].copy_from_slice(&[x, 0., z, red, 0., 0., alpha, 0.25]);
        data[i][19..].fill(1.);
    }
    world.particles = Some(Box::new(frame));
    let mut render = |draws| {
        input[fx::IN_DRAWS] = draws;
        let sprites = world.particles.as_mut().unwrap();
        sprites.publish(&input, data.as_flattened());
        sprites.pack_view(&view);
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        read_pixels(&device, &queue, &target.color)
    };
    let before = render(2.);
    let after = render(3.);
    let before = before.as_chunks::<4>().0;
    let after = after.as_chunks::<4>().0;
    assert!(before[32 * 64 + 16][0].abs_diff(128) <= 1);
    assert_eq!(after[32 * 64 + 48][0], 255, "the bolt must be visible");
    for y in 0..64 {
        let left = y * 64..y * 64 + 32;
        assert_eq!(&before[left.clone()], &after[left]);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn classic_bloom_keeps_smoke_over_stacked_flashes() {
    use crate::{graphics::particles::Frame, online::particles::Recipe};
    use bfe_render::{effects as fx, post_chain::layout::facts as f};

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[1., 10.]);

    // Two full red flashes, then half-opaque black smoke over both.
    let mut sprites = Frame::new(false, &[]);
    let mut rows = [0.; fx::INPUT_LEN];
    rows[fx::IN_DRAWS] = 2.;
    for (id, count, offset) in [(0, 2., 0.), (1, 1., 42.)] {
        sprites.register(
            id,
            Recipe {
                image: 0,
                analytic: false,
                bolt: false,
                additive: id == 0,
            },
        );
        let at = fx::DRAW_AT + id as usize * fx::DRAW_STRIDE;
        rows[at..at + 6]
            .copy_from_slice(&[fx::KIND_BATCH as f64, id as f64, count, 0., offset, count]);
        rows[at + fx::DRAW_KEY + 5] = id as f64;
    }
    let mut data = [[0.; 21]; 3];
    for sprite in &mut data {
        sprite[3..7].fill(1.);
        sprite[7] = 1.;
        sprite[19..21].fill(1.);
    }
    data[2][3..7].copy_from_slice(&[0., 0., 0., 0.5]);
    sprites.publish(&rows, data.as_flattened());
    world.particles = Some(Box::new(sprites));

    // At half intensity classic bloom adds nothing. HDR retains both
    // flashes until composite, even with light extraction disabled.
    let mut facts = crate::graphics::bloom::HDR_FACTS;
    facts[f::HDR_THRESHOLD] = 2.;
    for (hdr, expected) in [(0., 128u8), (1., 255), (0., 128)] {
        facts[f::HDR] = hdr;
        world.set_post(true, 1., false, 1., &facts);
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let [r, g, b, a] = pixels.as_chunks::<4>().0[32 * SIZE as usize + 32];
        assert!(r.abs_diff(expected) <= 1 && g.abs_diff(128) <= 1, "{hdr} {r} {g}");
        assert_eq!([b, a], [0, 255]);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn dome_particles_sample_the_same_rectangular_sheet_on_cpu_and_gpu() {
    use crate::{graphics::particles::Frame, online::particles::{atlas_color, atlas_pixels, Recipe}};
    use bfe_render::effects as fx;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut actors = Actors::default();
    let mut world = World::new(Map {
        // The foreground covers the inner edge of both quads.
        meshes: vec![effects::wall([-0.75, 0.75], -0.5, [[0., 1., 0., 1.]; 2])],
        textures: vec![Image::rgba(16, 8, atlas_pixels())],
        ..Default::default()
    });
    let mut view = View { values: input(&[])[..frame::LEN].try_into().unwrap() };
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[1., 10.]);
    let mut tracks = [0.; 64 * 4];
    tracks[8..12].copy_from_slice(&[0.05, 4., 8., -2.]);
    let mut sprites = Frame::new(false, &tracks);
    let mut rows = [0.; fx::INPUT_LEN];
    rows[fx::IN_OWNERS] = 1.;
    rows[fx::OWNER_AT + 2] = 1.;
    rows[fx::IN_DRAWS] = 2.;
    for (id, offset) in [(0, 12.), (1, 33.)] {
        sprites.register(id, Recipe { image: 0, analytic: id == 1, bolt: false, additive: false });
        let at = fx::DRAW_AT + id as usize * fx::DRAW_STRIDE;
        rows[at..at + 6].copy_from_slice(&[fx::KIND_BATCH as f64, id as f64, 1., 0., offset, 1.]);
    }
    world.particles = Some(Box::new(sprites));
    let mut data = [0.; 12 + 21 + 18];
    data[3] = 1.;
    data[7] = 1.;
    data[9] = 1.;
    // A CPU quad on the left and an analytic birth on the right. Both
    // positions lie well past the near scene's clip and fade distances.
    data[12..23].copy_from_slice(&[-0.5, 0., -6000., 1., 1., 1., 1., 0.25, 0., 0., 4.]);
    data[33..36].copy_from_slice(&[0.5, 0., -6000.]);
    data[39..47].copy_from_slice(&[1., 1., 1., 1., 0.25, 0., 0., 4.]);
    data[48] = 1.;
    for i in 0..10 {
        let cell = i % 8;
        data[29..33].copy_from_slice(&[(cell % 4) as f32 * 0.25, (cell / 4) as f32 * 0.5, 0.25, 0.5]);
        data[47] = -(i as f32 + 0.5) * 0.05;
        world.particles.as_mut().unwrap().publish(&rows, &data);
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        for x in [16, 48] {
            assert_eq!(pixels.as_chunks::<4>().0[32 * SIZE as usize + x], atlas_color(cell), "frame {i}, x {x}");
        }
        for x in [22, 42] {
            assert_eq!(pixels.as_chunks::<4>().0[32 * SIZE as usize + x], [0, 255, 0, 255], "foreground at {x}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn both_particle_formats_follow_the_same_emitter_and_expire() {
    use crate::{graphics::particles::Frame, online::particles::Recipe};
    use bfe_render::effects as fx;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let bank = input(&[]);
    let mut view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[1., 10.]);
    let mut tracks = [0.; 64 * 4];
    tracks[5] = 1.; // world position relative to emitter
    let mut sprites = Frame::new(false, &tracks);
    for (id, analytic) in [false, true].into_iter().enumerate() {
        sprites.register(
            id as u32,
            Recipe {
                image: 0,
                analytic,
                bolt: false,
                additive: false,
            },
        );
    }
    sprites.register(2, Recipe { image: 0, analytic: false, bolt: true, additive: false });
    world.particles = Some(Box::new(sprites));
    let mut input = [0.; fx::INPUT_LEN];
    let mut data = [0.; 12 + 21];
    input[fx::IN_OWNERS] = 1.;
    input[fx::OWNER_AT + 2] = 1.;
    // Emitter x, tint, quaternion w and scale.
    data[0] = 0.5;
    data[3] = 1.;
    data[7] = 1.;
    data[9] = 1.;
    for (id, visible) in [(0, true), (1, true), (2, true), (0, false)] {
        input[fx::IN_DRAWS] = f64::from(visible);
        input[fx::DRAW_AT..fx::DRAW_AT + 6].copy_from_slice(&[0., id as f64, 1., 0., 12., 1.]);
        let sprite = &mut data[12..];
        sprite.fill(0.);
        if id != 1 {
            sprite[0] = 0.5;
            sprite[3..7].fill(1.);
            if id == 2 {
                sprite[3] = 0.5;
                sprite[6] = 0.5;
            }
            sprite[7] = 0.25;
            sprite[19..21].fill(1.);
        } else {
            sprite[6..10].fill(1.);
            sprite[10] = 0.25;
        }
        world.particles.as_mut().unwrap().publish(&input, &data);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        let count = pipeline.draw(&device, &queue, resident, &view, &target);
        assert_eq!(count, 1 + usize::from(visible));
        let pixels = read_pixels(&device, &queue, &target.color);
        let red: Vec<_> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, p)| p[0] != 0)
            .map(|(i, _)| i % SIZE as usize)
            .collect();
        if visible {
            assert_eq!(red.len(), 16 * 16);
            assert!(red.iter().all(|x| (40..56).contains(x)));
            if id == 2 {
                // Half red at half coverage over green. A boosted core
                // would leave 89 red, an additive one all 255 green.
                let pixel = pixels.as_chunks::<4>().0[32 * SIZE as usize + 48];
                assert!((63..=65).contains(&pixel[0]) && (126..=129).contains(&pixel[1]), "{pixel:?}");
            }
            // The red sprite sits 0.05 units in front of the green wall.
            // Switching soft particles on blends its contact edge. Switching
            // back must stop reading the copy from the previous frame.
            if id == 0 {
                // Preserve clip space while using a camera looking down -Z.
                view.values[10] = -1.;
                view.values[26] = -1.;
                data[14] = 0.75;
                world.particles.as_mut().unwrap().publish(&input, &data);
                let direct = device.adapter_info().backend == Backend::Metal;
                assert_eq!(target.direct_particle_depth.is_some(), direct);
                let mut live = None;
                let mut reference = None;
                for (soft, snapshot) in [(false, false), (true, false), (true, true), (true, false), (false, false)] {
                    if snapshot && direct {
                        live = target.direct_particle_depth.take();
                        assert!(live.as_ref().is_some_and(|cell| cell.get().is_some()));
                    } else if live.is_some() {
                        target.direct_particle_depth = live.take();
                    }
                    world.options.soft_particles = soft;
                    let resident = world
                        .prepare(&device, &queue, &pipeline, &mut actors)
                        .unwrap();
                    pipeline.draw(&device, &queue, resident, &view, &target);
                    let image = read_pixels(&device, &queue, &target.color);
                    let center = image.as_chunks::<4>().0[32 * SIZE as usize + 48];
                    if soft {
                        assert_eq!(reference.get_or_insert_with(|| image.clone()), &image);
                        assert!(
                            (62..70).contains(&center[0]) && (185..194).contains(&center[1]),
                            "{center:?}"
                        );
                    } else {
                        assert_eq!(center, [255, 0, 0, 255]);
                    }
                }
            }
        } else {
            assert!(red.is_empty());
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn light_streak_projects_across_the_image_and_clips_behind_the_eye() {
    use crate::graphics::particles::Frame;
    use bfe_render::effects as fx;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[1., 10.]);
    let mut sprites = Frame::new(true, &[]);
    sprites.register_tracers(9);
    world.particles = Some(Box::new(sprites));
    let mut input = [0.; fx::INPUT_LEN];
    input[fx::IN_DRAWS] = 1.;
    input[fx::DRAW_AT..fx::DRAW_AT + 6].copy_from_slice(&[0., 9., 1., 0., 0., 1.]);
    for z in [-0.5, 0.5] {
        let data = [
            -0.5, 0., z, 0.5, 0., z, 1., 0., 0., 1., 0.04, 0.08, 0., 0.55,
        ];
        world.particles.as_mut().unwrap().publish(&input, &data);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 2);
        let pixels = read_pixels(&device, &queue, &target.color);
        let rgba = pixels.as_chunks::<4>().0;
        assert_eq!(rgba[0], [0, 255, 0, 255]);
        assert_eq!(rgba[32 * 64 + 32][0] > 100, z < 0.);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn baked_ground_receives_hidden_hull_shadows_but_ignores_static_depth_and_no_shadow() {
    use crate::graphics::map::Lighting;
    use bfe_render::shader;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (_, mut actors, mut record) = actor_scene();
    let identity = IDENTITY.map(|v| v as f32);
    // One green receiver behind the actor and a second plane outside the
    // eye's near clip. The latter fills every texel in the full shadow map
    // sampled by this receiver, so reading static depth would fail the test.
    let mut roof = identity;
    roof[14] = -3.;
    let ground = Mesh {
        vertices: [[-6., -6., 0.8], [10., -6., 0.8], [-6., 10., 0.8]]
            .map(|position| Vertex {
                position,
                color: [0., 1., 0., 1.],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: vec![identity, roof],
        texture: None,
        bump: None,
        finish: Default::default(),
        blend: Blend::Opaque,
        sky: false,
        double_sided: true,
        far: false,
        lighting: Lighting::Baked,
        terrain: None,
    };
    let mut world = World::new(Map {
        meshes: vec![ground],
        ..Default::default()
    });
    record[draw::REC_TEXTURES] = -1.;
    let mut lights = [0.; shader::LIGHT2_FLOATS];
    lights[shader::LIGHT2_META + 1] = 3.;
    lights[shader::LIGHT2_TERRAIN_LIGHT + 1] = 1.;
    lights[shader::LIGHT2_TERRAIN_LIGHT + 3] = 0.25;
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::AMBIENT_TOP..frame::AMBIENT_TOP + 3].fill(1.);
    view.values[frame::AMBIENT_BOTTOM..frame::AMBIENT_BOTTOM + 3].fill(1.);
    view.values[frame::SHADOW_STRENGTH] = 1.;
    // Depth 0.8 places the shadow half a screen unit to the right.
    view.values[frame::SUN_DIRECTION..frame::SUN_DIRECTION + 3].copy_from_slice(&[0.625, 0., 1.]);
    for (visible, flags, count, shadowed) in [
        (1, 0, 4, true),
        (0, 0, 4, true),
        (1, draw::NO_SHADOW, 4, false),
        (1, 0, 0, false),
    ] {
        // The light sees this triangle from behind.
        record[draw::REC_FLAGS] = (flags | 2) as f64;
        actors.pose_with_shadows(&input(&[record]), [identity; 2].as_flattened(), visible, 1);
        world.set_sun(&view, count, 1024, None, Some(&lights));
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        assert_eq!(
            pipeline.draw(&device, &queue, resident, &view, &target),
            visible + 1
        );
        let pixels = read_pixels(&device, &queue, &target.color);
        let rgba = pixels.as_chunks::<4>().0;
        assert_eq!(rgba[34 * 64 + 32][0] == 255, visible == 1);
        assert_eq!(rgba[34 * 64 + 16], [0, 255, 0, 255]);
        let green = rgba[34 * 64 + 48][1];
        if shadowed {
            assert!((63..190).contains(&green), "shadow green={green}");
        } else {
            assert_eq!(green, 255);
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn a_lit_actor_combines_a_shade_volume_with_the_strongest_point_and_spot() {
    use bfe_render::shader as s;
    use std::f64::consts::FRAC_1_SQRT_2 as DIAGONAL;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut record) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::SUN_DIRECTION..frame::SUN_DIRECTION + 3]
        .copy_from_slice(&[-DIAGONAL, -DIAGONAL, 0.]);
    view.values[frame::SUN_COLOR] = 0.4;
    view.values[frame::AMBIENT_TOP] = 0.2;
    view.values[frame::AMBIENT_BOTTOM] = 0.2;
    record[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&[0.5, 0.5, 0., 1.]);
    actors.pose(
        &input(&[record]),
        [IDENTITY.map(|v| v as f32); 2].as_flattened(),
        0..1,
    );
    let mut light = [0.; s::LIGHT2_FLOATS];
    light[s::LIGHT2_META + 1] = 3.;
    let mut check = |data: &mut [f64; s::LIGHT2_FLOATS], expected: u8| {
        s::pack_light_grids(data);
        world.set_sun(&view, 0, 0, None, Some(data));
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let red = read_pixels(&device, &queue, &target.color)[4 * (32 * 64 + 32)];
        assert!(
            red.abs_diff(expected) <= 2,
            "red={red}, expected {expected}"
        );
    };
    // Both the sun and ambient are halved by the published actor look.
    check(&mut light, 77);
    // Inside this sphere the volume replaces ambient and suppresses sunlight.
    light[s::LIGHT2_META] = 1.;
    light[s::LIGHT2_REGION_INV..][..16].copy_from_slice(&IDENTITY);
    light[s::LIGHT2_REGION_HALF..][..4].copy_from_slice(&[3., -1., 0., 2.5]);
    light[s::LIGHT2_REGION_SPHERE + 3] = 4.26;
    light[s::LIGHT2_REGION_AMB_TOP] = 0.4;
    light[s::LIGHT2_REGION_AMB_BOT] = 0.4;
    light[s::LIGHT2_REGION_DIR_COL + 3] = 1.;
    check(&mut light, 102);
    // At this pixel the attenuation is nearly 1/2. The four strongest
    // points total 0.56. With the stronger spot red reaches 0.83.
    let strengths = [0.2, 0.1, 0.3, 0.08, 0.1, 0.16, 0.22];
    light[s::LIGHT2_LOCAL_META] = strengths.len() as f64;
    for (i, strength) in strengths.into_iter().enumerate() {
        light[s::LIGHT2_LOCAL_SPHERE + 4 * i..][..4].copy_from_slice(&[1., 1., 0., 2.]);
        light[s::LIGHT2_LOCAL_COLOR + 4 * i] = strength;
        let spot = matches!(i, 2 | 6);
        light[s::LIGHT2_LOCAL_COLOR + 4 * i + 3] = if spot { 0.5 } else { -2. };
        if spot {
            light[s::LIGHT2_LOCAL_DIR + 4 * i..][..4]
                .copy_from_slice(&[-DIAGONAL, -DIAGONAL, 0., 0.9]);
        }
    }
    check(&mut light, 212);
}

#[test]
fn offscreen_and_hidden_parts_keep_caster_masks_without_color_or_history() {
    let (_, mut actors, visible) = actor_scene();
    let bones = [IDENTITY.map(|v| v as f32); 2];
    let mut outside = visible;
    outside[draw::REC_WORLD + 12] = 8.;
    outside[draw::REC_FLAGS] = 4.;
    outside[draw::REC_KIND] = draw::KIND_BLENDED;
    let mut excluded = outside;
    excluded[draw::REC_FLAGS] = draw::NO_SHADOW as f64;
    let bank = input(&[visible, outside, excluded, visible]);
    actors.pose_with_shadows(&bank, bones.as_flattened(), 3, 4);
    assert_eq!(actors.draws.len(), 3);
    let shown = actors.draws.iter().filter(|d| !d.shadow_only).count();
    assert_eq!(shown, 1);
    assert_eq!(
        actors
            .draws
            .iter()
            .filter(|d| d.caster_blend == Some(Blend::Cutout))
            .count(),
        1
    );
    assert_eq!(actors.vertices.len(), actors.previous.len());
    // A shadow-only record with the same motion key must not invalidate
    // the visible record's own history on the following frame.
    let mut moved = visible;
    moved[draw::REC_WORLD + 12] = 0.5;
    actors.pose(&input(&[moved]), bones.as_flattened(), 0..1);
    assert!((actors.vertices[0].position[0] - actors.previous[0][0] - 0.5).abs() < 1e-6);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn world_faces_keep_authored_winding_and_receive_only_their_own_fog() {
    use crate::graphics::map::Lighting;
    use bfe_render::shader;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::FOG_COLOR + 2] = 1.;
    view.values[frame::FOG_RANGE..][..2].copy_from_slice(&[0., 2.]);
    let mut lights = [0.; shader::LIGHT2_FLOATS];
    lights[shader::LIGHT2_META + 1] = 3.;
    lights[shader::LIGHT2_NEAR_FOG_COLOR..][..4].copy_from_slice(&[1., 0., 0., 1.]);
    lights[shader::LIGHT2_NEAR_FOG_RANGE..][..4].copy_from_slice(&[-0.5, 1.5, 0., -1.]);
    let render = |far: bool, mirrored: bool, reversed: bool, double_sided: bool| {
        let mut transform = IDENTITY.map(|v| v as f32);
        if mirrored {
            transform[0] = -1.;
        }
        let wall = Mesh {
            vertices: [[-6., -6., -0.5], [10., -6., -0.5], [-6., 10., -0.5]]
                .map(|position| Vertex {
                    position,
                    color: [0., 1., 0., 1.],
                    ..Default::default()
                })
                .to_vec(),
            indices: if reversed {
                vec![0, 2, 1]
            } else {
                vec![0, 1, 2]
            },
            transforms: vec![transform],
            texture: None,
            bump: None,
            finish: Default::default(),
            terrain: None,
            blend: Blend::Opaque,
            sky: false,
            double_sided,
            far,
            lighting: Lighting::Unlit,
        };
        let mut world = World::new(Map {
            meshes: vec![wall],
            ..Default::default()
        });
        world.set_sun(&view, 0, 0, None, Some(&lights));
        let mut actors = Actors::default();
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        read_pixels(&device, &queue, &target.color)
    };
    let near = render(false, false, false, false);
    let pixels = near.as_chunks::<4>().0;
    // The near distance ramp starts behind the eye, yielding 50% red at
    // constant depth. Low on the wall the height ramp wins instead.
    for (x, y, red) in [(32, 16, 128), (60, 16, 128), (32, 56, 195)] {
        let [r, g, b, _] = pixels[y * 64 + x];
        assert!(r.abs_diff(red) <= 1 && g.abs_diff(255 - red) <= 1 && b == 0);
    }
    assert_eq!(near, render(false, true, false, false));
    assert_eq!(near, render(false, false, true, true));
    let back = render(false, false, true, false);
    assert_eq!(&back[..4], &[10, 15, 23, 255]);
    assert_eq!(back, render(false, true, true, false));
    // Distant geometry uses blue scene fog only. Near height is irrelevant.
    let far = render(true, false, false, false);
    assert!(far
        .as_chunks::<4>()
        .0
        .iter()
        .all(|&p| p == [0, 191, 64, 255]));
}

fn sky_layer(image: usize, blend: Blend, scroll: f32) -> Mesh {
    use crate::graphics::map::Lighting;
    Mesh {
        vertices: [[-6., -6., -0.5], [10., -6., -0.5], [-6., 10., -0.5]]
            .map(|position| Vertex {
                position,
                color: [1., 0., scroll, 0.],
                weights0: [255; 4],
                uv: [0.25, 0.5],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: vec![IDENTITY.map(|v| v as f32)],
        texture: Some(image),
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend,
        sky: true,
        double_sided: blend != Blend::Opaque,
        far: true,
        lighting: Lighting::Unlit,
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn additive_sky_layers_scroll_under_later_alpha_layers() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let image = |rgba: Vec<u8>| Image::rgba((rgba.len() / 4) as u32, 1, rgba);
    let mut world = World::new(Map {
        meshes: vec![
            sky_layer(0, Blend::Opaque, 0.),
            sky_layer(1, Blend::Add, 0.25),
            sky_layer(2, Blend::Alpha, 0.),
        ],
        textures: vec![
            image(vec![100, 0, 0, 0]),
            image(vec![128, 0, 0, 128, 0, 128, 0, 128]),
            image(vec![0, 0, 255, 128]),
        ],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // Red from the bottom layer survives its zero texture alpha. At two
    // seconds the additive picture has moved from red to green. Blue on
    // top attenuates both, including the additive contribution.
    for (time, expected) in [(0., [82, 0, 128]), (2., [50, 32, 128])] {
        view.values[frame::TIME] = time;
        assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 3);
        let pixels = read_pixels(&device, &queue, &target.color);
        let [r, g, b, _] = pixels.as_chunks::<4>().0[32 * 64 + 32];
        for (value, reference) in [r, g, b].into_iter().zip(expected) {
            assert!(
                value.abs_diff(reference) <= 1,
                "RGB at {time}s: {r}, {g}, {b}"
            );
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn enhanced_sky_mirrors_only_seamed_images_and_can_switch_back_live() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    for classified in [false, true] {
        let mut layer = sky_layer(0, Blend::Opaque, 0.);
        for vertex in &mut layer.vertices {
            vertex.uv = [1.25, 0.5];
        }
        let mut world = World::new(Map {
            meshes: vec![layer],
            textures: vec![Image::rgba(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255])],
            seamed_skies: if classified { vec![0] } else { vec![] },
            ..Default::default()
        });
        let mut actors = Actors::default();
        for (enhanced, anisotropy) in [(false, 1), (true, 1), (true, 4), (false, 1)] {
            world.join_sky_seams = enhanced;
            world.anisotropy = anisotropy;
            let resident = world
                .prepare(&device, &queue, &pipeline, &mut actors)
                .unwrap();
            assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 1);
            let pixels = read_pixels(&device, &queue, &target.color);
            let [r, g, _, _] = pixels.as_chunks::<4>().0[32 * 64 + 32];
            assert_eq!(g > r, enhanced && classified, "red {r}, green {g}");
        }
    }
}

fn test_ground(overview: Option<usize>, weight: u8, scale: f32) -> Mesh {
    use crate::graphics::map::{Lighting, Terrain};
    Mesh {
        vertices: [[-6., -6., -0.5], [10., -6., -0.5], [-6., 10., -0.5]]
            .map(|position| Vertex {
                position,
                color: [0.5, 0.5, 0.5, 1.],
                normal: [0., 1., 0.],
                weights0: [weight, 0, 0, 0],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: vec![IDENTITY.map(|v| v as f32)],
        texture: Some(0),
        bump: None,
        finish: Default::default(),
        terrain: Some(Terrain {
            source: 0,
            reduced: Vec::new(),
            projection: Default::default(),
            layers: vec![(0, scale)],
            detail: None,
            overview,
            painted: true,
            baked: [0.5; 3],
            relight: false,
        }),
        blend: Blend::Opaque,
        sky: false,
        double_sided: true,
        far: false,
        lighting: Lighting::Lit,
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn terrain_paint_uses_each_slots_projection_and_rotation() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View { values: input(&[])[..frame::LEN].try_into().unwrap() };
    view.values[frame::FADE..][..2].copy_from_slice(&[2., 3.]);
    let sample = |axis, rotation, first, last| {
        let mut ground = test_ground(None, first, 2.);
        let terrain = ground.terrain.as_mut().unwrap();
        terrain.layers = vec![(0, 2.); 8];
        terrain.projection.axes = vec![0; 8];
        terrain.projection.axes[7] = axis;
        terrain.projection.rotations = vec![0.; 8];
        terrain.projection.rotations[7] = rotation;
        for v in &mut ground.vertices {
            v.weights1[3] = last;
        }
        let mut world = World::new(Map {
            meshes: vec![ground],
            textures: vec![Image::rgba(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255])],
            ..Default::default()
        });
        world.options.terrain_detail = false;
        let mut actors = Actors::default();
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        assert!(pipeline.draw(&device, &queue, resident, &view, &target) > 0);
        let pixels = read_pixels(&device, &queue, &target.color);
        pixels.as_chunks::<4>().0[32 * SIZE as usize + 48]
    };
    // X is near +0.5, Z is -0.5. At a 2 m repeat these are the
    // centres of the red and green texels on opposite sides of a wrap.
    let xz = sample(0, 0., 0, 255);
    let zx = sample(3, 0., 0, 255);
    let rotated = sample(0, -std::f32::consts::FRAC_PI_2, 0, 255);
    let mixed = sample(3, 0., 64, 191);
    let partial = sample(3, 0., 16, 48);
    assert!(xz[0] > 245 && xz[1] < 10, "{xz:?}");
    assert_eq!(zx, [0, 255, 0, 255]);
    assert_eq!(rotated, zx);
    assert!(mixed[0].abs_diff(64) < 3 && mixed[1].abs_diff(191) < 3, "{mixed:?}");
    assert!(partial[0].abs_diff(64) < 3 && partial[1].abs_diff(191) < 3, "{partial:?}");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn empty_paint_uses_the_overview_and_painted_ground_fades_to_it() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let image = |rgba: [u8; 4]| Image::rgba(1, 1, rgba.to_vec());
    let render = |overview: Option<usize>, weight: u8, fade: [f64; 2]| {
        let mut view = View {
            values: input(&[])[..frame::LEN].try_into().unwrap(),
        };
        view.values[frame::FADE..][..2].copy_from_slice(&fade);
        let ground = test_ground(overview, weight, 1.);
        let mut world = World::new(Map {
            meshes: vec![ground],
            textures: vec![image([255, 0, 0, 255]), image([0, 0, 255, 255])],
            ..Default::default()
        });
        let mut actors = Actors::default();
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        read_pixels(&device, &queue, &target.color)[..4].to_vec()
    };
    assert_eq!(render(Some(1), 0, [2., 3.]), [0, 0, 255, 255]);
    assert_eq!(render(None, 0, [2., 3.]), [255, 0, 0, 255]);
    assert_eq!(render(Some(1), 255, [2., 3.]), [255, 0, 0, 255]);
    // The test ground lies at z = -0.5 in this orthographic camera.
    let blend = render(Some(1), 255, [0., 1.]);
    assert!(blend[0].abs_diff(128) <= 1 && blend[2].abs_diff(128) <= 1);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn the_far_ground_of_a_2005_map_takes_the_near_grounds_light() {
    use bfe_render::shader;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let render = |sun_dynamic: f64, fade: [f64; 2]| {
        let mut view = View { values: input(&[])[..frame::LEN].try_into().unwrap() };
        view.values[frame::FADE..][..2].copy_from_slice(&fade);
        view.values[frame::SUN_DIRECTION..][..3].copy_from_slice(&[0., -1., 0.]);
        view.values[frame::SUN_COLOR..][..3].fill(0.25);
        let mut lights = [0.; shader::LIGHT2_FLOATS];
        lights[shader::LIGHT2_META + 1] = 1.;
        lights[shader::LIGHT2_TERRAIN_LIGHT..][..4].copy_from_slice(&[sun_dynamic, 0., 0., -1.]);
        let mut world = World::new(Map {
            meshes: vec![test_ground(Some(1), 255, 1.)],
            textures: vec![Image::rgba(1, 1, vec![255; 4]), Image::rgba(1, 1, vec![255; 4])],
            ..Default::default()
        });
        world.options.terrain_detail = false;
        world.set_sun(&view, 0, 1024, None, Some(&lights));
        let mut actors = Actors::default();
        let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        read_pixels(&device, &queue, &target.color)[0]
    };
    // A static sun is in the vertex colours: half stays half. Another sun is added
    // once: three quarters, multiplied as the game's two passes do.
    for (sun_dynamic, expected) in [(0., 128), (1., 143)] {
        let [near, far] = [[2., 3.], [0., 0.25]].map(|fade| render(sun_dynamic, fade));
        assert!(near.abs_diff(expected) <= 1 && far.abs_diff(near) <= 1, "{near} near, {far} far, not {expected}");
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn extended_view_keeps_the_fogged_terrain_outside_the_battlefield() {
    use bfe_render::static_world::{Level, Terrain};
    use three::{CoordinateSystem, Matrix4};

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    Matrix4::default()
        .make_perspective(-0.1, 0.1, 0.1, -0.1, 0.3, 1200., CoordinateSystem::WebGL)
        .to_array(&mut view.values, frame::PROJECTION);
    // Hoth on Maximum. At 800 m the near ground outside the battlefield has
    // faded completely. The blue overview should still show through the fog.
    view.values[frame::FADE..][..2].copy_from_slice(&[1000., 1200.]);
    view.values[frame::FOG_RANGE..][..2].copy_from_slice(&[30., 1000.]);
    let fog = [201., 200., 206.];
    view.values[frame::FOG_COLOR..][..3].copy_from_slice(&fog.map(|v| v / 255.));
    let mut ground = test_ground(Some(1), 255, 1.);
    for v in &mut ground.vertices {
        let [x, y, _] = v.position;
        v.position = [x * 8., y * 8., -800.];
    }
    let level = || Level {
        index: vec![0, 1, 2],
        cells: vec![[0., 3., -48., -48., -800., 80., 80., -800.]],
    };
    let terrain = Terrain {
        full: level(),
        reduced: level(),
        sphere: [0.; 4],
    };
    let mut world = World::new(Map {
        meshes: vec![ground],
        textures: vec![
            Image::rgba(1, 1, vec![255, 0, 0, 255]),
            Image::rgba(1, 1, vec![0, 0, 255, 255]),
        ],
        ..Default::default()
    });
    world.terrain_levels(0, &terrain.full.index, &terrain);
    world.set_ground_reach(Some([0., 0., 412., 300.]));
    let mut actors = Actors::default();
    let resident = world.prepare(&device, &queue, &pipeline, &mut actors).unwrap();
    pipeline.draw(&device, &queue, resident, &view, &target);
    let pixels = read_pixels(&device, &queue, &target.color);
    let pixel = pixels.as_chunks::<4>().0[32 * SIZE as usize + 32];
    let haze = (800. - 30.) / (1000. - 30.);
    for ((channel, tint), base) in pixel.into_iter().zip(fog).zip([0., 0., 255.]) {
        let expected = base + (tint - base) * haze;
        assert!((f64::from(channel) - expected).abs() <= 1., "{pixel:?}");
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn enhanced_ground_breaks_the_tile_period_and_stays_put_as_the_eye_moves() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    // Half a world unit repeats every sixteen pixels under this projection.
    let texture = Image::rgba(
        8,
        8,
        (0..64)
            .flat_map(|i| [(i * 73 % 256) as u8, 0, 0, 255])
            .collect(),
    );
    let mut world = World::new(Map {
        meshes: vec![test_ground(None, 255, 0.5)],
        textures: vec![texture],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let mut row = |enhanced, camera_x: f64, clip_scale: f64| {
        let mut view = View {
            values: input(&[])[..frame::LEN].try_into().unwrap(),
        };
        // Scale all four clip coordinates together. The projected triangle
        // and its UV derivatives stay fixed while the shader sees a larger W.
        for value in &mut view.values[frame::PROJECTION..][..16] {
            *value *= clip_scale;
        }
        view.values[frame::VIEW + 12] = -camera_x;
        world.options.terrain_detail = enhanced;
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        read_pixels(&device, &queue, &target.color)
            .as_chunks::<4>().0.iter()
            .take(SIZE as usize)
            .map(|rgba| rgba[0])
            .collect::<Vec<_>>()
    };
    let classic = row(false, 0., 1.);
    let enhanced = row(true, 0., 1.);
    let shifted = row(true, 0.25, 1.);
    let distant = row(true, 0., 256.);
    let error = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| u32::from(x.abs_diff(*y)))
            .sum::<u32>()
    };
    assert!(error(&classic[16..], &classic) <= 48);
    assert!(error(&enhanced[16..], &enhanced) > 48 * 8);
    assert!(error(&enhanced[8..], &shifted) <= 56);
    // Depth alone must never push the painted layer into a coarser mip.
    assert!(error(&enhanced, &distant) <= SIZE);
}
