//! Read the actual sky pass before bloom, including the RGBA16F variant.
use super::{Frame, Pipeline, View, World};
use crate::graphics::{
    actors::Actors,
    bloom::HDR_FACTS,
    map::{Blend, Image, Lighting, Map, Mesh, Vertex},
    materials,
    world::{Sample, Target, IDENTITY},
};
use bfe_render::cameras::layout::shader_frame as frame;
use wgpu::*;

const SIZE: u32 = 64;
const DOME: [u8; 4] = [8, 12, 16, 255];
const HORIZON: [u8; 4] = [10, 20, 200, 255];
const FAR: [u8; 4] = [7, 80, 60, 255];
const NEAR: [u8; 4] = [80, 40, 20, 255];

fn camera() -> View {
    // The principal point lands on the centre of pixel (32, 32).
    // At this focal length each pixel spans 3.75 flare units there.
    let mut view = View {
        values: [0.; frame::LEN],
    };
    view.values[..16].copy_from_slice(&[
        1.,
        0.,
        0.,
        0.,
        0.,
        1.,
        0.,
        0.,
        -1. / 64.,
        1. / 64.,
        -1.006018,
        -1.,
        0.,
        0.,
        -0.6018054,
        0.,
    ]);
    view.values[16..32].copy_from_slice(&IDENTITY.map(f64::from));
    view
}

fn panel(image: usize, [left, right]: [f32; 2], sky: bool, far: bool) -> Mesh {
    Mesh {
        vertices: [(left, -2.), (right, -2.), (right, 2.), (left, 2.)]
            .map(|(x, y)| Vertex {
                position: [x, y, -1.],
                color: if sky { [1., 0., 0., 0.] } else { [1.; 4] },
                weights0: if sky { [255; 4] } else { [0; 4] },
                uv: [0.5; 2],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
        transforms: vec![IDENTITY],
        texture: Some(image),
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend: Blend::Opaque,
        sky,
        double_sided: true,
        far,
        lighting: Lighting::Unlit,
    }
}

fn scene(meshes: Vec<Mesh>, before: usize, radius: f32) -> World {
    let mut world = World::new(Map {
        meshes,
        textures: [DOME, HORIZON, FAR, NEAR]
            .into_iter()
            .map(|rgba| Image::rgba(1, 1, rgba.to_vec()))
            .collect(),
        ..Default::default()
    });
    let mut flare = Frame::new([0., 0., -1.], before, &[0.; 27]).unwrap();
    flare.params.disc = [64. / 255., 0., 0., radius];
    world.flare = Some(flare);
    world
}

fn check(pixels: &[u8], x: usize, y: usize, expected: [u8; 4]) {
    let actual = pixels.as_chunks::<4>().0[y * SIZE as usize + x];
    for (got, want) in actual.into_iter().zip(expected) {
        assert!(
            got.abs_diff(want) <= 1,
            "({x}, {y}) expected {expected:?}, got {actual:?}"
        );
    }
}

fn pixels(device: &Device, queue: &Queue, mut encoder: CommandEncoder, image: &Texture) -> Vec<u8> {
    let pitch = SIZE
        * if image.format() == TextureFormat::Rgba16Float {
            8
        } else {
            4
        };
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("sun flare readback"),
        size: BufferAddress::from(pitch * SIZE),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        image.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(pitch),
                ..Default::default()
            },
        },
        image.size(),
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    data
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn sun_flare_follows_the_eye_and_stays_behind_the_horizon_and_world() {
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
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    let motion = materials::texture(
        &device,
        "sky motion readback",
        [SIZE; 2],
        TextureFormat::Rg16Float,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    );
    target.motion = motion.create_view(&Default::default());
    let mut actors = Actors::default();
    let mut draw = |world: &mut World, view: &View, offset: [f32; 3], expected: usize| {
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        let mut previous = *view;
        previous.values[8] += 0.25;
        let sample = Sample {
            view,
            previous: &previous,
            offset,
            headset: true,
        };
        let (encoder, count) = pipeline.encode(&device, &queue, resident, sample, &target);
        assert_eq!(count, expected);
        let chain = target.bloom.borrow();
        let color = chain.as_ref().map_or(&target.color, |c| c.scene.texture());
        pixels(&device, &queue, encoder, color)
    };

    let view = camera();
    let dome = || panel(0, [-2., 2.], true, true);
    let mut world = scene(vec![dome()], 1, 4.);
    let flare = world.flare.as_mut().unwrap();
    flare.params.radii = [7.5, 22.5, 37.5, 0.];
    flare.params.rings = [[0., 64. / 255., 0., 1.], [0., 0., 64. / 255., 1.], [0.; 4]];
    for enhanced in [false, true] {
        world.flare.as_mut().unwrap().publish([0.; 3], enhanced);
        let px = draw(&mut world, &view, [0.; 3], 2);
        check(&px, 32, 32, [72, 12, 16, 255]);
        check(&px, 33, 32, [if enhanced { 51 } else { 72 }, 12, 16, 255]);
        check(
            &px,
            35,
            32,
            if enhanced {
                [8, 66, 26, 255]
            } else {
                [8, 60, 32, 255]
            },
        );
        check(&px, 39, 32, [8, 12, if enhanced { 62 } else { 52 }, 255]);
        check(&px, 43, 32, DOME);
    }

    // Four copies with cubic falloff. The fourth falls below 3/255.
    // At the centre both overlapping spike triangles have unit weight.
    let flare = world.flare.as_mut().unwrap();
    flare.params.radii = [0.; 4];
    flare.params.glare = [16., 4., 0.5, 128.];
    flare.params.spike = [0., 0., 64. / 255., 0.5];
    for enhanced in [false, true] {
        world.flare.as_mut().unwrap().publish([0.; 3], enhanced);
        let px = draw(&mut world, &view, [0.; 3], 2);
        check(
            &px,
            32,
            32,
            if enhanced {
                [102, 12, 54, 255]
            } else {
                [122, 12, 80, 255]
            },
        );
        check(
            &px,
            35,
            32,
            if enhanced {
                [10, 12, 33, 255]
            } else {
                [12, 12, 44, 255]
            },
        );
    }
    // Move the centre to (40, 28). The first spike triangle turns 90 degrees.
    world
        .flare
        .as_mut()
        .unwrap()
        .publish([-0.25, -0.125, 1.], true);
    let turned = draw(&mut world, &view, [0.; 3], 2);
    check(&turned, 40, 28, [102, 12, 53, 255]);
    check(&turned, 43, 28, [10, 12, 27, 255]);
    check(&turned, 40, 25, [10, 12, 36, 255]);

    // A halo copied into the corner of the Classic square is outside
    // the Enhanced circle. Its original image ends at radius eight.
    let flare = world.flare.as_mut().unwrap();
    flare.params.radii = [4., 6., 8., 0.];
    flare.params.rings = [[0., 128. / 255., 0., 1.]; 3];
    flare.params.glare = [12., 1., 0.5, 0.];
    for enhanced in [false, true] {
        world.flare.as_mut().unwrap().publish([0.; 3], enhanced);
        let px = draw(&mut world, &view, [0.; 3], 2);
        check(&px, 35, 35, if enhanced { DOME } else { [8, 76, 16, 255] });
    }

    // Steering the Enhanced light just outside the right edge keeps the
    // outer disc visible while disabling the overlapping copies and spikes.
    let flare = world.flare.as_mut().unwrap();
    flare.params.radii = [0.; 4];
    flare.params.disc[3] = 8.;
    flare.params.glare = [16., 4., 0.5, 128.];
    flare.publish([-1.05, 0., 1.], true);
    check(
        &draw(&mut world, &view, [0.; 3], 2),
        63,
        32,
        [72, 12, 16, 255],
    );
    world.flare.as_mut().unwrap().publish([0., 0., -1.], true);
    check(&draw(&mut world, &view, [0.; 3], 2), 32, 32, DOME);

    // Keep energy above display white in the scene sampled by bloom.
    let flare = world.flare.as_mut().unwrap();
    flare.publish([0.; 3], false);
    flare.params.disc[0] = 1.;
    flare.params.glare = [12., 1., 1., 0.];
    world.set_post(true, 1., false, 1., &HDR_FACTS);
    let hdr = draw(&mut world, &view, [0.; 3], 2);
    assert_eq!(hdr.len(), 64 * 64 * 8);
    let center = hdr.as_chunks::<8>().0[32 * 64 + 32];
    // Binary16 2 + 8/255 from the full-strength copy and the dome.
    assert!(u16::from_le_bytes([center[0], center[1]]).abs_diff(0x4010) <= 1);
    assert_eq!(u16::from_le_bytes([center[6], center[7]]), 0x3c00);

    let mut stereo = scene(vec![dome()], 1, 2.25);
    for (sign, x, y) in [(1., 28, 34), (-1., 36, 30)] {
        let mut eye = view;
        eye.values[8] += sign * 0.125;
        eye.values[9] += sign * 0.0625;
        eye.values[frame::EYE] = sign * 0.032;
        eye.values[frame::VIEW + 12] = -sign * 0.032;
        let still = draw(&mut stereo, &eye, [0.; 3], 2);
        check(&still, x, y, [72, 12, 16, 255]);
        check(&still, x + 1, y, DOME);
        let shifted = draw(&mut stereo, &eye, [1. / 64., 0., 0.], 2);
        check(&shifted, x, y, [72, 12, 16, 255]);
        check(&shifted, x + 1, y, [72, 12, 16, 255]);
        // Under both lit pixels the dome retains its unjittered +0.125
        // horizontal velocity (binary16 0x3000) and no vertical motion.
        let encoder = device.create_command_encoder(&Default::default());
        let velocity = pixels(&device, &queue, encoder, &motion);
        for column in [x, x + 1] {
            let [a, b, c, d] = velocity.as_chunks::<4>().0[y * SIZE as usize + column];
            assert!(u16::from_le_bytes([a, b]).abs_diff(0x3000) <= 1);
            assert_eq!(u16::from_le_bytes([c, d]) & 0x7fff, 0);
        }
    }

    // The horizon masks the centre without suppressing the light to its
    // left. Solid distant and near panels independently cover the two edges.
    let mut masked = scene(
        vec![
            dome(),
            panel(1, [-0.01, 2.], true, true),
            panel(2, [-2., -0.1], false, true),
            panel(3, [0.06, 2.], false, false),
        ],
        1,
        16.,
    );
    for visible in [true, false, true] {
        masked.flare.as_mut().unwrap().visible = visible;
        let px = draw(&mut masked, &view, [0.; 3], 4 + usize::from(visible));
        check(&px, 28, 32, FAR);
        check(&px, 30, 32, if visible { [72, 12, 16, 255] } else { DOME });
        check(&px, 32, 32, HORIZON);
        check(&px, 34, 32, NEAR);
    }

    // A translucent horizon attenuates both the sun and additive artwork.
    // A transparent texel in the last cutout must preserve their result.
    let layer = |image, blend| Mesh {
        blend,
        ..panel(image, [-2., 2.], true, true)
    };
    let mut tinted = scene(
        vec![
            dome(),
            layer(2, Blend::Add),
            layer(1, Blend::Alpha),
            layer(3, Blend::Cutout),
        ],
        1,
        4.,
    );
    let images = &mut tinted.pending.as_mut().unwrap().textures;
    images[1].base[3] = 128;
    images[3].base[3] = 0;
    check(
        &draw(&mut tinted, &view, [0.; 3], 5),
        32,
        32,
        [44, 56, 138, 255],
    );

    // No sky meshes, distant bank or overview. The near bank clears first.
    let mut bare = scene(vec![panel(3, [0.5, 2.], false, false)], 0, 4.);
    check(
        &draw(&mut bare, &view, [0.; 3], 2),
        32,
        32,
        [74, 15, 23, 255],
    );
    bare.flare = None;
    check(
        &draw(&mut bare, &view, [0.; 3], 1),
        32,
        32,
        [10, 15, 23, 255],
    );
}
