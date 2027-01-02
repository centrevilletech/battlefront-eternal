//! Offscreen tests exercise only storm pipelines and their real attachments.
//! They need neither an installed game nor a GL context.
use super::{
    bloom, clouds, materials, publication::Capture, tests::layer, Frame, Mesh, Pipelines, Resident,
    COLOR, DEPTH,
};
use crate::graphics::{
    map::{Blend, Image, Lighting, Vertex},
    materials::{Key, Materials},
    world::{buffer, placements, visibility::Placements, IDENTITY},
};
use bfe_content_native::loader;
use bfe_environment::storm::Storm;
use wgpu::*;

const SIZE: u32 = 64;
const CLEAR: [f32; 4] = [0.4, 0.2, 0.6, 1.];
const HAZE: [f32; 3] = [0.065, 0.085, 0.11];

struct Gpu {
    device: Device,
    queue: Queue,
    pipes: Pipelines,
    material: BindGroupLayout,
    camera: Buffer,
    group: BindGroup,
}

impl Gpu {
    fn new() -> Self {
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
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("storm test camera"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let camera = device.create_buffer(&BufferDescriptor {
            label: Some("storm test camera"),
            size: 244 * 4,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("storm test camera"),
            layout: &layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let material = materials::layout(&device);
        let pipes = Pipelines::new(&device, &layout, &material);
        Self {
            device,
            queue,
            pipes,
            material,
            camera,
            group,
        }
    }

    fn prepare<'a>(&self, slot: &'a mut Option<Resident>, frame: &Frame) -> &'a Resident {
        Resident::update(slot, &self.device, &self.queue, &self.pipes, Some(frame));
        slot.as_ref().unwrap()
    }

    fn bytes(&self, texture: &Texture) -> Vec<u8> {
        let stride = if texture.format() == bloom::WIDE {
            8
        } else {
            4
        };
        let pitch = texture.width() * stride;
        assert_eq!(pitch % COPY_BYTES_PER_ROW_ALIGNMENT, 0);
        let readback = self.device.create_buffer(&BufferDescriptor {
            label: Some("storm test readback"),
            size: BufferAddress::from(pitch * texture.height()),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(pitch),
                    ..Default::default()
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        readback.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let data = readback.slice(..).get_mapped_range().unwrap().to_vec();
        readback.unmap();
        data
    }

    fn render(
        &self,
        camera: &[f32; 244],
        wide: bool,
        clear_depth: f32,
        draw: impl FnOnce(&mut RenderPass<'_>),
    ) -> Pixels {
        self.queue
            .write_buffer(&self.camera, 0, bytemuck::cast_slice(camera));
        let view = |format| {
            materials::texture(
                &self.device,
                "storm test",
                [SIZE; 2],
                format,
                TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                1,
            )
            .create_view(&Default::default())
        };
        let color = view(if wide { bloom::WIDE } else { COLOR });
        let motion = view(TextureFormat::Rg16Float);
        let depth = view(DEPTH);
        let attachment = |view, [r, g, b, a]: [f32; 4]| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color {
                        r: r.into(),
                        g: g.into(),
                        b: b.into(),
                        a: a.into(),
                    }),
                    store: StoreOp::Store,
                },
            })
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("storm test"),
                color_attachments: &[
                    attachment(&color, CLEAR),
                    attachment(&motion, [0.25, -0.5, 0., 0.]),
                ],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(clear_depth),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.group, &[]);
            draw(&mut pass);
        }
        self.queue.submit([encoder.finish()]);
        Pixels {
            color: self.bytes(color.texture()),
            motion: self.bytes(motion.texture()),
            wide,
        }
    }
}

struct Pixels {
    color: Vec<u8>,
    motion: Vec<u8>,
    wide: bool,
}

impl Pixels {
    fn rgba(&self, x: usize, y: usize) -> [f32; 4] {
        let index = y * SIZE as usize + x;
        if self.wide {
            let pixel = &self.color[index * 8..];
            std::array::from_fn(|i| half(&pixel[2 * i..]))
        } else {
            self.color.as_chunks::<4>().0[index].map(|v| f32::from(v) / 255.)
        }
    }

    fn velocity(&self, x: usize, y: usize) -> [f32; 2] {
        let pixel = &self.motion[(y * SIZE as usize + x) * 4..];
        [half(pixel), half(&pixel[2..])]
    }
}

fn half(bytes: &[u8]) -> f32 {
    let bits = u16::from_le_bytes([bytes[0], bytes[1]]);
    let exponent = (bits >> 10) & 31;
    assert_ne!(exponent, 31, "non-finite storm output");
    let sign = if bits >> 15 == 0 { 1. } else { -1. };
    let fraction = f32::from(bits & 1023) / 1024.;
    sign * (f32::from(exponent != 0) + fraction) * 2f32.powi(i32::from(exponent.max(1)) - 15)
}

fn close<const N: usize>(got: [f32; N], expected: [f32; N], tolerance: f32) {
    for (&a, &b) in got.iter().zip(&expected) {
        assert!(
            (a - b).abs() < tolerance,
            "got {got:?}, expected {expected:?}"
        );
    }
}

// Perspective centre at the middle of (32, 32), with a previous principal
// point producing (+0.125, +0.0625) velocity in normalized image coordinates.
fn camera(eye: [f32; 3], shift: f32, jitter: [f32; 2]) -> [f32; 244] {
    let mut c = [0.; 244];
    let mut p = IDENTITY;
    p[8] = -1. / 64. + shift * 0.125;
    p[9] = 1. / 64. + shift * 0.0625;
    p[10] = -2000.3 / 1999.7;
    p[11] = -1.;
    p[14] = -1200. / 1999.7;
    p[15] = 0.;
    c[..16].copy_from_slice(&p);
    let mut view = IDENTITY;
    view[12..15].copy_from_slice(&eye.map(|f| -f));
    c[16..32].copy_from_slice(&view);
    c[32..35].copy_from_slice(&eye);
    p[8] += 0.25;
    p[9] -= 0.125;
    c[200..216].copy_from_slice(&p);
    // Translation of a prior eye must not move the infinite sky.
    view[12] += 17.;
    c[216..232].copy_from_slice(&view);
    c[232..235].copy_from_slice(&[eye[0] - 17., eye[1], eye[2]]);
    c[236..238].copy_from_slice(&jitter);
    c
}

fn update(frame: &mut Frame, state: &mut Storm, time: f64, eye: [f64; 3]) {
    frame.publish(Capture { time, eye }, Some(([0.6, 0.8], state)));
}

// Independent reference sampling of the actual captured texels. This also
// checks the U seam, row convention and clamped negative elevations.
fn sample(data: &[u8], [x, y, z]: [f32; 3]) -> [f32; 4] {
    let [w, h] = clouds::SIZE.map(|v| v as i32);
    let length = (x * x + y * y + z * z).sqrt();
    let u = (x.atan2(z) / std::f32::consts::TAU + 0.5) * w as f32 - 0.5;
    let v = (y / length).clamp(0., 1.).asin() / std::f32::consts::FRAC_PI_2 * h as f32 - 0.5;
    let px = |i: i32, j: i32, k: usize| {
        let at = j.clamp(0, h - 1) * w + i.rem_euclid(w);
        f32::from(data[at as usize * 4 + k]) / 255.
    };
    let a = u.floor() as i32;
    let b = v.floor() as i32;
    std::array::from_fn(|k| {
        let row = |j| px(a, j, k) + (u - a as f32) * (px(a + 1, j, k) - px(a, j, k));
        row(b) + (v - b as f32) * (row(b + 1) - row(b))
    })
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn panorama_is_shared_by_asymmetric_eyes_and_lightning_does_not_bake_into_it() {
    let gpu = Gpu::new();
    let mut state = Storm::new();
    let mut frame = Frame::new(&[]);
    let mut slot = None;
    update(&mut frame, &mut state, 6., [0.; 3]);
    let resident = gpu.prepare(&mut slot, &frame);
    let view = resident.panorama().unwrap().clone();
    let texture = view.texture();
    assert_eq!([texture.width(), texture.height()], clouds::SIZE);
    assert_eq!(texture.format(), TextureFormat::Rgba8Unorm);
    let pixels = gpu.bytes(texture);
    let rows = pixels.as_chunks::<4>().0;
    assert!(rows[..768 * 3].iter().all(|&c| c == [17, 22, 28, 0]));
    // CPU integration of the seeded field at wind (0.6, 0.8), time 6.
    // These rays are stable over the entire per-ray jitter interval. Leave
    // latitude for the 3D sampler's fixed-point interpolation precision.
    for (x, y, reference) in [
        (280, 326, [47, 58, 72, 231]),
        (503, 286, [40, 50, 62, 251]),
        (572, 244, [28, 35, 44, 226]),
        (512, 184, [19, 25, 33, 59]),
    ] {
        let got = rows[768 * y + x];
        for (value, expected) in got.into_iter().zip(reference) {
            assert!(value.abs_diff(expected) <= 6, "cloud ({x},{y}) {got:?}");
        }
    }
    assert!(rows.iter().any(|p| p[3] >= 250 && p[2] > 30));
    assert!(rows[768 * 100..].iter().any(|p| p[3] < 10));
    assert_eq!(resident.vertices, 0);
    assert_eq!(resident.uploaded, 1);
    for (sign, cx, cy) in [(1., 29, 33), (-1., 37, 29)] {
        let eye = [sign * 0.032, 0., 0.];
        let c = camera(eye, sign, [2. / 64., 2. / 64.]);
        let image = gpu.render(&c, false, 1., |pass| {
            assert_eq!(
                gpu.pipes.programs().scene[0].draw(pass, resident, &[], |_| 0),
                1
            );
        });
        for (x, y) in [
            (cx, cy),
            (cx, cy - 16),
            (cx + 16, cy - 24),
            (cx - 12, cy + 12),
        ] {
            let ray = [
                (x as f32 - cx as f32) / 32.,
                (cy as f32 - y as f32) / 32.,
                -1.,
            ];
            let [r, g, b, _] = sample(&pixels, ray);
            close(image.rgba(x, y), [r, g, b, 1.], 0.012);
            close(image.velocity(x, y), [0.125, 0.0625], 0.0002);
        }
    }

    // Turn from -Z to +X. A wider previous lens sees the left sample,
    // while the right one was behind the camera and has no valid motion.
    let mut turned = camera([0.; 3], 0., [0.; 2]);
    turned[16..32].copy_from_slice(&[
        0., 0., -1., 0., 0., 1., 0., 0., 1., 0., 0., 0., 0., 0., 0., 1.,
    ]);
    // The centre ray is just in front of the previous camera plane.
    turned[8] -= 0.000001;
    turned[200] = 0.25;
    turned[205] = 0.25;
    let image = gpu.render(&turned, true, 1., |pass| {
        gpu.pipes.programs().scene[1].draw(pass, resident, &[], |_| 0);
    });
    assert!(image.velocity(32, 8)[0] < -1.);
    for (x, z, speed) in [(16, -0.5, [-0.375, -0.125]), (48, 0.5, [0., 0.])] {
        let [r, g, b, _] = sample(&pixels, [1., 0.75, z]);
        close(image.rgba(x, 8), [r, g, b, 1.], 0.012);
        close(image.velocity(x, 8), speed, 0.0005);
    }

    update(&mut frame, &mut state, 6.06, [0.; 3]);
    let resident = gpu.prepare(&mut slot, &frame);
    assert_eq!(resident.light().unwrap()[3], 1.);
    assert_eq!(resident.vertices, 624);
    assert_eq!(resident.clouds.last.unwrap().time, 6.);
    assert!(resident.panorama().unwrap() == &view);
    assert_eq!(gpu.bytes(texture), pixels);
    let image = gpu.render(&camera([0.; 3], 0., [0.; 2]), true, 1., |pass| {
        gpu.pipes.programs().scene[1].draw(pass, resident, &[], |_| 0);
    });
    let [sx, sy, sz, _] = resident.light().unwrap();
    let len = (sx * sx + sy * sy + sz * sz).sqrt();
    for (x, y) in [(32, 32), (3, 7)] {
        let ray = [(x as f32 - 32.) / 32., (32. - y as f32) / 32., -1.];
        let [dx, dy, dz] = ray;
        let dot = (dx * sx + dy * sy + dz * sz) / (len * (dx * dx + dy * dy + dz * dz).sqrt());
        let cloud = sample(&pixels, ray);
        let glow = 0.055 + dot.max(0.).powi(38) * (0.35 + 0.7 * cloud[3]);
        let expected = std::array::from_fn(|i| cloud[i] + [0.52, 0.64, 0.8][i] * glow);
        let [r, g, b, _] = image.rgba(x, y);
        close([r, g, b], expected, 0.012);
    }

    frame.publish(
        Capture {
            time: 6.07,
            eye: [0.; 3],
        },
        None,
    );
    let disabled = gpu.prepare(&mut slot, &frame);
    assert!(disabled.light().is_none() && disabled.panorama().is_none());
    assert_eq!(disabled.vertices, 0);
    update(&mut frame, &mut state, 6.08, [16., 0., 0.]);
    let resumed = gpu.prepare(&mut slot, &frame);
    assert!(resumed.panorama().unwrap() == &view);
    assert_eq!(resumed.clouds.last.unwrap().time, 6.08);
    assert!(gpu.bytes(texture) != pixels);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn generated_bolt_and_haze_use_far_depth_and_preserve_motion_in_both_formats() {
    let gpu = Gpu::new();
    let mut state = Storm::new();
    let mut frame = Frame::new(&[]);
    // The first zero-energy publication is deliberately skipped on the GPU.
    update(&mut frame, &mut state, 6., [0.; 3]);
    update(&mut frame, &mut state, 6.06, [0.; 3]);
    let mut slot = None;
    let storm = gpu.prepare(&mut slot, &frame);
    // Centre the first segment so its core and halo both cover the centre.
    let mut eye = std::array::from_fn(|i| (frame.bolt[0][i] + frame.bolt[1][i]) * 0.5);
    eye[2] += 20.;
    let c = camera(eye, 0., [0.; 2]);
    let [_, _, sphere] = bfe_render::ocean_resources::geometry::<bfe_render::pixel_math::V8>();
    let vertices = buffer(
        &gpu.device,
        "haze",
        bytemuck::cast_slice(&sphere.vertices),
        BufferUsages::VERTEX,
    );
    let indices = buffer(
        &gpu.device,
        "haze",
        bytemuck::cast_slice(&sphere.index),
        BufferUsages::INDEX,
    );
    let geometry = (&vertices, &indices, sphere.index.len() as u32);
    // A wall at view Z = -800 cuts through the sphere. The equator
    // sits behind it, while the shell at slopes ±0.5 is in front of it.
    let wall = (1. - c[10] + c[14] / 800.) * 0.5;
    for wide in [false, true] {
        for depth in [0.5, wall, 1.] {
            let bolt = gpu.render(&c, wide, depth, |pass| {
                assert_eq!(storm.draw_bolt(pass, &gpu.pipes, wide), 1);
            });
            let expected = if depth == 0.5 {
                CLEAR
            } else if wide {
                // Both layers add SRC_ALPHA * RGB and SRC_ALPHA squared.
                [0.4 + 0.72 * 1.16, 0.2 + 0.84 * 1.16, 0.6 + 1.16, 2.0256]
            } else {
                [1.; 4]
            };
            close(bolt.rgba(32, 32), expected, 0.012);
            close(bolt.velocity(32, 32), [0.25, -0.5], 0.0001);

            // No sky bindings: the shell remains available to a storm sea
            // even with a mod-owned sky.
            let haze = gpu.render(&c, wide, depth, |pass| {
                assert_eq!(gpu.pipes.draw_haze(pass, wide, geometry), 1);
            });
            for y in [16, 28, 32, 48] {
                let slope = (32. - y as f32) / 32.;
                let elevation = slope / (1. + slope * slope).sqrt();
                let blocked = depth == 0.5 || (depth == wall && slope.abs() < 0.5);
                let a = if blocked {
                    0.
                } else {
                    0.9 * (-12. * elevation.max(0.)).exp()
                };
                let mut expected = CLEAR;
                for k in 0..3 {
                    expected[k] = HAZE[k] * a + CLEAR[k] * (1. - a);
                }
                close(haze.rgba(32, y), expected, 0.006);
                close(haze.velocity(32, y), [0.25, -0.5], 0.0001);
            }
        }
    }
}

fn panel(
    gpu: &Gpu,
    materials: &mut Materials,
    image: usize,
    [left, right]: [f32; 2],
    follow: f32,
) -> Mesh {
    let vertices = [(left, -1.), (right, -1.), (right, 1.), (left, 1.)].map(|(x, y)| Vertex {
        position: [x, y, -1.],
        color: [follow, 0., 0., 0.],
        uv: [0.5; 2],
        ..Default::default()
    });
    // Deliberately classify the ordinary mesh as opaque. StormHost uses
    // the original authored blend, including its independent additive flag.
    let key = Key::new(Some(image), Blend::Opaque, Lighting::Unlit, true, None);
    let data = |bytes: &[u8], usage| buffer(&gpu.device, "storm horizon test", bytes, usage);
    let fixed = placements::Instance::fixed(IDENTITY);
    Mesh {
        group: None,
        opaque: None,
        near: true,
        far: false,
        vertices: data(bytemuck::cast_slice(&vertices), BufferUsages::VERTEX),
        instances: data(bytemuck::bytes_of(&fixed), BufferUsages::VERTEX),
        indices: data(
            bytemuck::cast_slice(&[0u32, 1, 2, 0, 2, 3]),
            BufferUsages::INDEX,
        ),
        count: 6,
        reduced: None,
        cells: None,
        placements: Placements::Sky(1),
        material: crate::graphics::world::order::Faces::new(
            &gpu.device,
            &gpu.material,
            materials,
            key,
            false,
            false,
        ),
        order: crate::graphics::world::order::Scenery {
            id: 0,
            placed: Box::default(),
        },
        key,
    }
}

fn horizon_color(
    texel: [u8; 4],
    under: [f32; 4],
    ray_x: f32,
    [x, _, z, flash]: [f32; 4],
    additive: bool,
) -> [f32; 4] {
    let rgb = texel.map(|v| f32::from(v) / 255.);
    let luma = rgb[0] * 0.3 + rgb[1] * 0.59 + rgb[2] * 0.11;
    assert!(luma < 0.5);
    let bearing = (x * ray_x - z).max(0.) / (x.hypot(z) * ray_x.hypot(1.)).max(0.0001);
    let glow = bearing.powi(4);
    let a = rgb[3];
    std::array::from_fn(|i| {
        let src = if i == 3 {
            a
        } else {
            let light = [0.52, 0.64, 0.8][i] * flash;
            let base = (0.6 * rgb[i] + 0.4 * luma) * [0.64, 0.74, 0.88][i];
            let lit = base + rgb[i] * light * (0.3 + glow * 1.2);
            let haze = HAZE[i] + light * (0.055 + glow * 0.35);
            0.76 * lit + 0.24 * haze
        };
        src * a + under[i] * if additive { 1. } else { 1. - a }
    })
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn skyline_keeps_authored_blending_height_follow_and_directional_flash() {
    let gpu = Gpu::new();
    // Keep source RGB below one even at peak flash, so both formats
    // measure the blend independently of when a backend clamps UNORM.
    let pics = [[255; 4], [50, 100, 155, 128], [170, 60, 40, 64]];
    let images = pics
        .into_iter()
        .map(|rgba| Image::rgba(1, 1, rgba.to_vec()))
        .collect();
    let mut materials = Materials::new(&gpu.device, &gpu.queue, images, vec![]).unwrap();
    let meshes = [
        panel(&gpu, &mut materials, 0, [-2., 2.], 1.),
        panel(&gpu, &mut materials, 1, [-2., 0.2], 0.5),
        panel(&gpu, &mut materials, 2, [-0.1, 2.], 1.),
    ];
    let mut frame = Frame::new(&[
        layer(2., loader::Blend::Additive),
        layer(0., loader::Blend::Opaque),
        layer(0.5, loader::Blend::Alpha),
    ]);
    let mut state = Storm::new();
    let mut slot = None;
    let mut c = camera([0., 1., 0.], 0., [0.; 2]);
    c[216 + 13] = 1.;
    c[232 + 1] = -1.;
    for time in [6., 6.06] {
        update(&mut frame, &mut state, time, [0., 1., 0.]);
        let storm = gpu.prepare(&mut slot, &frame);
        let light = storm.light().unwrap();
        for wide in [false, true] {
            let scene = &gpu.pipes.programs().scene[usize::from(wide)];
            let bare = gpu.render(&c, wide, 1., |pass| {
                assert_eq!(scene.draw(pass, storm, &[], |_| 0), 1);
            });
            let skyline = gpu.render(&c, wide, 1., |pass| {
                let draws = scene.draw(pass, storm, &meshes, |pass| {
                    // The already-drawn 0.5 model remains on the left. The
                    // later additive model still has to bind the storm data.
                    pass.set_scissor_rect(32, 0, 32, 64);
                    pass.set_bind_group(1, &gpu.group, &[]);
                    0
                });
                assert_eq!(draws, 3);
            });
            // At half follow, the skyline ends at y=16. A white base dome
            // would overwrite this point if the original sky were replayed.
            close(skyline.rgba(16, 8), bare.rgba(16, 8), 0.001);
            close(skyline.velocity(16, 8), [0.125, 0.0625], 0.0002);
            for x in [16, 32, 48] {
                let mut expected = bare.rgba(x, 32);
                let ray_x = (x as f32 - 32.) / 32.;
                if x <= 32 {
                    expected = horizon_color(pics[1], expected, ray_x, light, false);
                }
                if x >= 32 {
                    expected = horizon_color(pics[2], expected, ray_x, light, true);
                }
                if !wide {
                    expected = expected.map(|v| v.clamp(0., 1.));
                }
                close(skyline.rgba(x, 32), expected, 0.009);
                let vy = if x == 16 { 0.5625 } else { 0.0625 };
                close(skyline.velocity(x, 32), [0.125, vy], 0.0005);
            }
        }
    }
}
