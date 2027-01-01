//! Exercise both eyes through world rendering, reconstruction and resize.
//! Static red and green panels share an upload but cannot cross the gap.
use super::*;
use crate::graphics::{
    actors::Actors,
    map::{Blend, Lighting, Map, Mesh, Vertex},
    world::World,
};
use wgpu::*;

fn panel(x: f32, color: [f32; 4]) -> Mesh {
    Mesh {
        vertices: [[-3., -3.], [3., -3.], [3., 3.], [-3., 3.]]
            .map(|[dx, y]| Vertex {
                position: [x + dx, y, -2.],
                color,
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
        transforms: vec![std::array::from_fn(|i| f32::from(i % 5 == 0))],
        texture: None,
        bump: None,
        terrain: None,
        sky: false,
        far: false,
        double_sided: true,
        lighting: Lighting::Unlit,
        blend: Blend::Opaque,
        finish: Default::default(),
    }
}

fn camera(x: f64) -> View {
    let mut v = View {
        values: [0.; bfe_render::shader::FRAME_FLOATS],
    };
    for i in [0, 5, 16, 21, 26, 31] {
        v.values[i] = 1.;
    }
    v.values[8] = x.signum() * 0.12;
    v.values[10] = -1.001;
    v.values[11] = -1.;
    v.values[14] = -0.6;
    v.values[28] = -x;
    v.values[32] = x;
    v
}

fn center(device: &Device, queue: &Queue, image: &TextureView) -> [u8; 4] {
    let tex = image.texture();
    assert_eq!(tex.format(), TextureFormat::Rgba8Unorm);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("eye center"),
        size: 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut read = tex.as_image_copy();
    read.origin = Origin3d {
        x: tex.width() / 2,
        y: tex.height() / 2,
        z: 0,
    };
    encoder.copy_texture_to_buffer(
        read,
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: Default::default(),
        },
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let pixel = buffer.slice(..).get_mapped_range().unwrap()[..4]
        .try_into()
        .unwrap();
    buffer.unmap();
    pixel
}

#[test]
#[ignore = "requires Vulkan or Metal"]
fn asymmetric_eyes_keep_separate_temporal_histories_and_fsr_sessions() {
    let instance = Instance::new(InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            Backends::METAL
        } else {
            Backends::VULKAN
        },
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let mut desc = DeviceDescriptor::default();
    let fsr = bfe_fsr::configure_device(&adapter, &mut desc).is_ok();
    let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
    let mut pipeline = Pipeline::new(&device);
    let mut pair = Pair::new(&adapter, &device, &queue);
    let mut world = World::new(Map {
        meshes: vec![panel(-8., [1., 0., 0., 1.]), panel(8., [0., 1., 0., 1.])],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    let mut targets = std::array::from_fn(|_| Target::new(&device, [1; 2]));
    let poses = [camera(-8.), camera(8.)];
    let sizes = [[192, 112], [160, 128]];
    let base = Settings {
        mode: Mode::Linear,
        size: [23, 31],
        output: [640, 480],
        sharpness: 0.3,
        adaptive: false,
    };
    let fallback = pair.settings(
        Settings {
            mode: Mode::Device(DeviceUpscaler::Dlss),
            ..base
        },
        sizes,
        0.5,
        2048,
    );
    assert!(fallback.iter().all(|s| s.mode == Mode::Temporal));
    let mut modes = vec![(Mode::Spatial, 0.5), (Mode::Temporal, 0.625)];
    if fsr {
        modes.push((Mode::Device(DeviceUpscaler::Fsr), 0.75));
    }
    modes.push((Mode::Linear, 1.));
    for (mode, scale) in modes {
        for step in 1..=4 {
            if step == 4 {
                // Recenter without changing mode, eye dimensions or map.
                pair.reset();
                assert!(pair.images.iter().all(Option::is_none));
                assert!(pair.cameras.iter().all(|r| r.history.is_none()));
            }
            let settings = pair.settings(Settings { mode, ..base }, sizes, scale, 2048);
            assert!(settings.iter().all(|s| s.mode == mode));
            let count = pair.draw(
                (&device, &queue),
                &mut pipeline,
                resident,
                &poses,
                &mut targets,
                settings,
            );
            assert!(count >= 2);
            assert_ne!(pair.image(0).unwrap(), pair.image(1).unwrap());
            assert_eq!(
                pair.left().temporal(),
                matches!(mode, Mode::Temporal | Mode::Device(_))
            );
            for (eye, output) in sizes.iter().enumerate() {
                let image = pair.image(eye).unwrap();
                let size = |t: &Texture| [t.width(), t.height()];
                assert_eq!(size(image.texture()), *output);
                assert_eq!(size(&targets[eye].color), settings[eye].size);
                let p = center(&device, &queue, image);
                assert!(
                    p[eye] > 244 && p[eye ^ 1] < 10,
                    "{mode:?} {eye} {step}: {p:?}"
                );
                let camera = &pair.cameras[eye];
                if camera.temporal() {
                    let h = camera.history.as_ref().unwrap();
                    assert_eq!(h.index, if step == 4 { 1 } else { step });
                    assert_eq!(
                        h.previous.as_ref().unwrap().values[32],
                        poses[eye].values[32]
                    );
                }
                assert_eq!(
                    camera.device_upscaler().map(|a| a.kind),
                    match mode {
                        Mode::Device(k) => Some(k),
                        _ => None,
                    }
                );
            }
        }
    }
}
