//! Render deterministic world color, depth and velocity into the real
//! desktop Target, then exercise selection, dispatch and presentation.
use super::*;
use wgpu::util::DeviceExt;

struct Gpu {
    device: Device,
    queue: Queue,
    scene: RenderPipeline,
}

// The fixture buffer starts with the row width. Each subsequent pair
// contains one world texel and its unjittered UV motion and depth.
const SCENE: &str = r#"
@group(0) @binding(0) var<storage, read> pixels: array<vec4f>;
@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2. - 1., 0., 1.);
}
struct Pixel {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
    @builtin(frag_depth) depth: f32,
}
@fragment
fn scene(@builtin(position) p: vec4f) -> Pixel {
    let i = 1u + 2u * (u32(p.y) * u32(pixels[0].x) + u32(p.x));
    return Pixel(pixels[i], pixels[i + 1u].xy, pixels[i + 1u].z);
}
"#;

type Pixel = ([f32; 3], [f32; 2], f32);

fn camera() -> View {
    let mut view = View {
        values: [0.; bfe_render::shader::FRAME_FLOATS],
    };
    for i in [0, 5, 16, 21, 26, 31] {
        view.values[i] = 1.;
    }
    view.values[10] = -1.001;
    view.values[11] = -1.;
    view.values[14] = -0.6;
    view
}

fn temporal(size: [u32; 2]) -> Settings {
    Settings {
        mode: Mode::Temporal,
        size,
        output: size,
        sharpness: 0.5,
        adaptive: false,
    }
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
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("resolve fixture"),
            source: ShaderSource::Wgsl(SCENE.into()),
        });
        let scene = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("world color, motion and depth fixture"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("scene"),
                compilation_options: Default::default(),
                targets: &[Some(COLOR.into()), Some(TextureFormat::Rg16Float.into())],
            }),
            primitive: Default::default(),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            device,
            queue,
            scene,
        }
    }

    fn encode(
        &self,
        sample: Sample<'_>,
        target: &Target,
        pixel: impl Fn(u32, u32, [f32; 2]) -> Pixel,
    ) -> (CommandEncoder, usize) {
        let [w, h] = [target.color.width(), target.color.height()];
        let jitter = [
            sample.offset[0] * w as f32 * 0.5,
            -sample.offset[1] * h as f32 * 0.5,
        ];
        let mut pixels = vec![[w as f32, 0., 0., 0.]];
        for y in 0..h {
            for x in 0..w {
                let ([r, g, b], [dx, dy], z) = pixel(x, y, jitter);
                pixels.push([r, g, b, 1.]);
                pixels.push([dx, dy, z, 0.]);
            }
        }
        let input = self.device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("fixture pixels"),
            usage: BufferUsages::STORAGE,
            contents: bytemuck::cast_slice(&pixels),
        });
        let inputs = group(
            &self.device,
            &self.scene,
            &[BindGroupEntry {
                binding: 0,
                resource: input.as_entire_binding(),
            }],
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let attachment = |view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("resolve fixture"),
            color_attachments: &[attachment(&target.view), attachment(&target.motion)],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.scene);
        pass.set_bind_group(0, &inputs, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        (encoder, 1)
    }

    fn frame(
        &self,
        resolve: &mut Resolve,
        target: &mut Target,
        settings: Settings,
        pixel: impl Fn(u32, u32, [f32; 2]) -> Pixel,
    ) -> TextureView {
        let (draws, view) = resolve.draw_with(
            (&self.device, &self.queue),
            &camera(),
            target,
            settings,
            |sample, target| self.encode(sample, target, pixel),
        );
        assert_eq!(draws, 1);
        assert_eq!(view.texture().format(), COLOR);
        view
    }

    fn read<const N: usize>(&self, view: &TextureView) -> Vec<[u8; N]> {
        let texture = view.texture();
        let row = texture.width() * N as u32;
        let pitch = row.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("resolve readback"),
            size: (pitch * texture.height()).into(),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(pitch),
                    ..Default::default()
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        let pixels = data
            .chunks_exact(pitch as usize)
            .flat_map(|line| line[..row as usize].as_chunks::<N>().0.iter().copied())
            .collect();
        drop(data);
        buffer.unmap();
        pixels
    }

    fn history(&self, resolve: &Resolve) -> Vec<[u8; 8]> {
        let h = resolve.history.as_ref().unwrap();
        assert_ne!(h.images[0], h.images[1]);
        let view = &h.images[1 - (h.index & 1)];
        assert_eq!(view.texture().format(), TextureFormat::Rgba16Float);
        self.read(view)
    }
}

fn count(pixel: [u8; 8]) -> f32 {
    f32::from(u16::from_le_bytes([pixel[6], pixel[7]]) >> 9) / 4.
}

fn red(pixel: [u8; 8]) -> f32 {
    // All colors in this fixture are nonnegative, finite binary16 values.
    let bits = u16::from_le_bytes([pixel[0], pixel[1]]);
    let mantissa = f32::from(bits & 1023) / 1024.;
    let exponent = i32::from(bits >> 10);
    if exponent == 0 {
        mantissa * 2_f32.powi(-14)
    } else {
        (1. + mantissa) * 2_f32.powi(exponent - 15)
    }
}

fn spatial_pixels(gpu: &Gpu, resolve: &mut Resolve, target: &mut Target) {
    let input = [7, 5];
    let output = [17, 13];
    let mut settings = Settings {
        mode: Mode::Spatial,
        size: input,
        output: input,
        sharpness: 1.,
        adaptive: false,
    };
    let pattern = |x: u32, y: u32, _: [f32; 2]| {
        let rgb = [
            (x * 41 + y * 63) % 256,
            if x < 3 { 64 } else { 192 },
            y * 57,
        ];
        (rgb.map(|c| c as f32 / 255.), [0.; 2], 0.5)
    };
    let native = gpu.frame(resolve, target, settings, pattern);
    assert_eq!(native, target.view);
    assert!(resolve.filters.get().is_none());
    assert!(!resolve.temporal());
    let original = gpu.read::<4>(&native);
    settings.output = output;
    settings.sharpness = 0.;
    let scaled = gpu.read::<4>(&gpu.frame(resolve, target, settings, pattern));
    assert_eq!(scaled.len(), 17 * 13);

    // Independent scalar reference for the GL 4x4 Catmull-Rom kernel.
    let axis = |i: usize, input: usize, output: usize| {
        let q = (i as f32 + 0.5) * input as f32 / output as f32 - 0.5;
        let t = q - q.floor();
        let w = [
            -0.5 * t * (1. - t).powi(2),
            1. - t * t * (2.5 - 1.5 * t),
            t * (0.5 + t * (2. - 1.5 * t)),
            -0.5 * t * t * (1. - t),
        ];
        w.into_iter().enumerate().map(move |(j, weight)| {
            let index = (q.floor() as i32 + j as i32 - 1).clamp(0, input as i32 - 1);
            (index as usize, weight, j == 1 || j == 2)
        })
    };
    for (p, pixel) in scaled.iter().enumerate() {
        assert_eq!(pixel[3], 255);
        for channel in 0..3 {
            let (mut lo, mut hi, mut sum) = (255, 0, 0.);
            for (y, wy, inner_y) in axis(p / 17, 5, 13) {
                for (x, wx, inner_x) in axis(p % 17, 7, 17) {
                    let v = original[y * 7 + x][channel];
                    if inner_x && inner_y {
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                    sum += f32::from(v) * wx * wy;
                }
            }
            let expected = sum.clamp(f32::from(lo), f32::from(hi)).round() as u8;
            assert!(
                pixel[channel].abs_diff(expected) <= 2,
                "pixel {p}, channel {channel}: {} vs {expected}",
                pixel[channel]
            );
        }
    }
    settings.sharpness = 1.;
    let sharp = gpu.read::<4>(&gpu.frame(resolve, target, settings, pattern));
    assert_ne!(sharp, scaled);
    assert!(sharp.iter().all(|p| (64..=192).contains(&p[1])));
    assert!(resolve.filters.get().unwrap().temporal.get().is_none());
}

fn temporal_pixels(gpu: &Gpu, resolve: &mut Resolve, target: &mut Target) {
    let mut settings = temporal([32, 16]);
    let center = 8 * 32 + 16;
    // Choose a step whose cold reconstruction lies about halfway
    // between two normalized 8-bit codes at the center pixel.
    let detail = |x, _, _| ([if x < 16 { 0.2 } else { 0.69 }; 3], [0.; 2], 0.5);
    settings.sharpness = 0.;
    let mild = gpu.read::<4>(&gpu.frame(resolve, target, settings, detail));
    let cold = gpu.history(resolve);
    assert_eq!(count(cold[center]), 1.);
    let code = red(cold[center]) * 255.;
    assert!(
        (code - code.round()).abs() > 0.25,
        "history must preserve fractional codes"
    );
    resolve.reset();
    settings.sharpness = 1.;
    let sharp = gpu.read::<4>(&gpu.frame(resolve, target, settings, detail));
    assert_ne!(mild, sharp);
    assert_eq!(
        cold,
        gpu.history(resolve),
        "sharpening must stay out of history"
    );
    let banks = resolve.history.as_ref().unwrap().images.clone();
    let flat = |_, _, _| ([0.5; 3], [0.; 2], 0.5);
    for _ in 0..5 {
        gpu.frame(resolve, target, settings, flat);
    }
    assert!(count(gpu.history(resolve)[center]) > 4.);
    for input in [[20, 10], [16, 8], [32, 16]] {
        settings.size = input;
        gpu.frame(resolve, target, settings, flat);
        assert_eq!(banks, resolve.history.as_ref().unwrap().images);
        assert!(count(gpu.history(resolve)[center]) > 2.);
    }
    let mut cut = camera();
    cut.values[32..34].copy_from_slice(&[4., 4.]);
    resolve.draw_with(
        (&gpu.device, &gpu.queue),
        &cut,
        target,
        settings,
        |sample, target| {
            assert_eq!(sample.previous.values, cut.values);
            gpu.encode(sample, target, flat)
        },
    );
    assert_eq!(count(gpu.history(resolve)[center]), 1.);
    assert_eq!(resolve.history.as_ref().unwrap().index, 1);
    settings.output = [37, 17];
    gpu.frame(resolve, target, settings, flat);
    assert_ne!(banks, resolve.history.as_ref().unwrap().images);
    assert_eq!(gpu.history(resolve).len(), 37 * 17);
}

fn camera_depth(gpu: &Gpu, resolve: &mut Resolve, target: &mut Target) {
    // Dolly half a meter toward a stationary plane at two meters. Its
    // window depth changes enough to fail a direct previous-Z comparison.
    // The right half is actually revealed at a new, much farther depth.
    let settings = temporal([32, 16]);
    let depth = |distance: f32| 1.0005 - 0.3 / distance;
    resolve.reset();
    gpu.frame(resolve, target, settings, |_, _, _| {
        ([0.5; 3], [0.; 2], depth(2.))
    });
    let mut view = camera();
    view.values[34] = -0.5;
    view.values[30] = 0.5;
    resolve.draw_with(
        (&gpu.device, &gpu.queue),
        &view,
        target,
        settings,
        |sample, target| {
            gpu.encode(sample, target, |x, y, [dx, dy]| {
                let uv = [(x as f32 + 0.5 - dx) / 32., (y as f32 + 0.5 - dy) / 16.];
                let distance = if x < 16 { 1.5 } else { 6. };
                let velocity = uv.map(|u| (u - 0.5) * 0.5 / (distance + 0.5));
                ([0.5; 3], velocity, depth(distance))
            })
        },
    );
    let pixels = gpu.history(resolve);
    assert!(
        count(pixels[8 * 32 + 8]) > 1.,
        "the near surface is still visible"
    );
    assert_eq!(count(pixels[8 * 32 + 24]), 1.);
}

fn motion_pixels(gpu: &Gpu, resolve: &mut Resolve, target: &mut Target) {
    let settings = temporal([32, 16]);
    let center = 8 * 32 + 16;
    // Both old colors are inside the current variance box. Simply bounding
    // last frame's color cannot pass the motion and disocclusion checks.
    let mut pair = |velocity: [f32; 2], depth: f32, neighbor: Option<(u32, u32)>| {
        resolve.reset();
        let axis = usize::from(velocity[1] != 0.);
        let middle = [16, 8];
        gpu.frame(resolve, target, settings, |x, y, _| {
            let value = if [x, y][axis] < middle[axis] {
                0.4
            } else {
                0.6
            };
            ([value; 3], [0.; 2], 0.7)
        });
        gpu.frame(resolve, target, settings, |x, y, _| {
            use std::cmp::Ordering::*;
            let value = match [x, y][1 - axis].cmp(&middle[1 - axis]) {
                Less => 0.2,
                Equal => 0.5,
                Greater => 0.8,
            };
            if neighbor == Some((x, y)) {
                // Slightly nearer, but within the same depth code. Only
                // divergent motion can reject this history.
                ([value; 3], [0.25, 0.], 0.699)
            } else {
                ([value; 3], velocity, depth)
            }
        });
        gpu.history(resolve)[center]
    };
    for velocity in [[0.23, 0.], [0., 0.23]] {
        let earlier = pair(velocity, 0.7, None);
        let later = pair(velocity.map(|v| -v), 0.7, None);
        assert!(count(earlier) > 1. && count(later) > 1.);
        assert!(
            red(earlier) + 0.07 < red(later),
            "motion must subtract current minus previous UV on both axes"
        );
    }
    let revealed = pair([0.23, 0.], 0.95, None);
    assert_eq!(count(revealed), 1.);
    assert_eq!(count(pair([-0.75, 0.], 0.7, None)), 1., "outside history");
    for y in 7..=9 {
        for x in 15..=17 {
            if (x, y) == (16, 8) {
                continue;
            }
            let edge = pair([0.; 2], 0.7, Some((x, y)));
            assert_eq!(count(edge), 1., "divergent neighbor ({x}, {y})");
            assert!((red(edge) - red(revealed)).abs() < 0.01);
        }
    }

    resolve.reset();
    for color in [[1., 0., 0.], [0., 0., 1.]] {
        gpu.frame(resolve, target, settings, |_, _, _| (color, [0.; 2], 0.7));
    }
    let replacement = gpu.history(resolve)[center];
    assert_eq!(count(replacement), 1.);
    assert!(
        red(replacement) < 0.001,
        "a same-depth color replacement must not trail"
    );
}

fn clear(encoder: &mut CommandEncoder, view: &TextureView, color: Color) {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("fixture output"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(color),
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    });
}

// A new bright edge over a wall has the wall's depth and motion. Its
// neighborhood includes the old color, so variance clipping accepts it.
#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn reactive_edge_rejects_the_wall_history_before_the_display_sharpen() {
    let gpu = Gpu::new();
    let mut target = Target::new(&gpu.device, [32, 16]);
    let mut resolve = Resolve::new(&gpu.device, Upscalers::default());
    let mut settings = temporal([32, 16]);
    let center = 8 * 32 + 16;
    let mut trial = |warm, marked| {
        resolve.reset();
        for _ in 0..warm {
            gpu.frame(&mut resolve, &mut target, settings, |_, _, _| {
                ([0.34; 3], [0.; 2], 0.5)
            });
        }
        resolve.draw_with(
            (&gpu.device, &gpu.queue),
            &camera(),
            &mut target,
            settings,
            |sample, target| {
                let (mut encoder, draws) = gpu.encode(sample, target, |x, _, _| {
                    let value = if x < 16 {
                        0.
                    } else if x == 16 {
                        0.6
                    } else {
                        1.
                    };
                    ([value; 3], [0.; 2], 0.5)
                });
                clear(
                    &mut encoder,
                    target.reactive_mask().unwrap(),
                    if marked { Color::WHITE } else { Color::BLACK },
                );
                (encoder, draws)
            },
        );
        red(gpu.history(&resolve)[center])
    };
    let cold = trial(0, false);
    let retained = trial(8, false);
    let responsive = trial(8, true);
    assert!(cold - retained > 0.12, "current {cold}, stale {retained}");
    assert_eq!(responsive, cold);
    for mode in [Mode::Spatial, Mode::Linear] {
        settings.mode = mode;
        settings.output = [48, 24];
        gpu.frame(&mut resolve, &mut target, settings, |_, _, _| {
            ([0.; 3], [0.; 2], 1.)
        });
        assert!(target.reactive_mask().is_none());
    }
}

// First succeed, then fail after recording both ordinary and separate
// commands. This tests ordering and recovery without a vendor runtime.
struct Failing {
    calls: usize,
    sharpness: f32,
    expected_sharpness: f32,
}

impl bfe_upscale::Upscaler for Failing {
    fn prepare(&mut self, _: [u32; 2], _: f32) -> Result<[u32; 2], String> {
        Ok([16, 12])
    }
    fn jitter(&self, _: usize, _: f32) -> [f32; 2] {
        [0.4375, -0.375]
    }
    fn set_sharpness(&mut self, value: f32) {
        self.sharpness = value;
    }
    fn render(&mut self, frame: bfe_upscale::Frame<'_>) -> Result<(), String> {
        frame.validate()?;
        assert_eq!(frame.jitter, [0.4375, -0.375]);
        assert_eq!(self.sharpness, self.expected_sharpness);
        assert_eq!(frame.reset, self.calls == 0);
        self.calls += 1;
        clear(frame.encoder, frame.output, Color::GREEN);
        let mut native = frame.device.create_command_encoder(&Default::default());
        clear(
            &mut native,
            frame.output,
            if self.calls == 1 {
                Color::RED
            } else {
                Color::BLUE
            },
        );
        *frame.native = Some(native.finish());
        if self.calls == 1 {
            Ok(())
        } else {
            Err("fixture dispatch failure".into())
        }
    }
}

fn failing_provider(gpu: &Gpu, expected_sharpness: f32) -> Resolve {
    let mut providers = Upscalers::default();
    providers.register(
        DeviceUpscaler::Fsr,
        Ok(Failing {
            calls: 0,
            sharpness: f32::NAN,
            expected_sharpness,
        }),
    );
    Resolve::new(&gpu.device, providers)
}

fn provider_pixels(gpu: &Gpu, target: &mut Target) {
    let mut resolve = failing_provider(gpu, 0.5);
    let settings = Settings {
        mode: Mode::Device(DeviceUpscaler::Fsr),
        size: [16, 12],
        output: [128, 96],
        sharpness: 0.5,
        adaptive: false,
    };
    // A linear ramp has a known value in display space. Either the wrong
    // jitter sign or returning the raw source moves it by several codes.
    let ramp = |x, y, [dx, dy]: [f32; 2]| {
        (
            [(x as f32 + 0.5 - dx) / 16., (y as f32 + 0.5 - dy) / 12., 0.],
            [0.; 2],
            0.5,
        )
    };
    let good = gpu.frame(&mut resolve, target, settings, ramp);
    assert_eq!(gpu.read::<4>(&good)[0], [255, 0, 0, 255]);
    assert!(resolve.device_upscaler().is_some());
    assert!(resolve.filters.get().is_none());
    let recovered = gpu.frame(&mut resolve, target, settings, ramp);
    assert_eq!(gpu.read::<4>(&good)[0], [0, 0, 255, 255], "submit on error");
    assert_ne!(good, recovered);
    assert!(resolve.device_upscaler().is_none() && resolve.temporal());
    let rgb = gpu.read::<4>(&recovered);
    assert_eq!(rgb.len(), 128 * 96);
    let mut error = [0_f32; 2];
    let mut max_error = 0_f32;
    for y in 16..80 {
        for x in 16..112 {
            let pixel = rgb[y * 128 + x];
            for (i, c, p, size) in [(0, pixel[0], x, 128), (1, pixel[1], y, 96)] {
                let expected = 255. * (p as f32 + 0.5) / size as f32;
                error[i] += f32::from(c) - expected;
                max_error = max_error.max((f32::from(c) - expected).abs());
            }
        }
    }
    assert!(max_error < 2., "maximum ramp error {max_error}");
    assert!(error.into_iter().all(|e| (e / (64. * 96.)).abs() < 0.5));
    assert_eq!(count(gpu.history(&resolve)[0]), 1.);
    gpu.frame(&mut resolve, target, settings, ramp);
    assert!(resolve.device_upscaler().is_none() && resolve.temporal());
    assert!(count(gpu.history(&resolve)[48 * 128 + 64]) > 1.);

    let tiny = Settings {
        size: [1; 2],
        output: [1, 3],
        ..settings
    };
    for _ in 0..3 {
        let view = gpu.frame(&mut resolve, target, tiny, |_, _, _| {
            ([0., 1., 0.], [0.; 2], 1.)
        });
        assert_eq!(gpu.read::<4>(&view), [[0, 255, 0, 255]; 3]);
    }
}

fn graded_pixels(gpu: &Gpu, resolve: &mut Resolve, target: &mut Target) {
    use bfe_render::post_chain::layout::facts as f;
    use crate::look::TABLE_SIDE;
    let mut facts = [0.; f::LEN];
    facts[f::LOOK] = 1.;
    facts[f::LOOK_EXPOSURE] = 1.;
    facts[f::LOOK_SHARPEN] = -1.;
    facts[f::LOOK_VIGNETTE..][..2].copy_from_slice(&[0.1, 0.45]);
    let raw = bloom::Settings::from_scene(false, 1., false, 1., &facts);
    let table =
        bloom::upload_table(&gpu.device, &gpu.queue, &vec![255; TABLE_SIDE.pow(3) * 4]).unwrap();
    let pipes = bloom::Pipelines::new(&gpu.device);
    let settings = Settings {
        size: [19, 13],
        ..temporal([32, 24])
    };
    let white = |_, _, _| ([1.; 3], [0.; 2], 0.7);
    for _ in 0..3 {
        gpu.frame(resolve, target, settings, white);
    }
    assert!(count(gpu.history(resolve)[0]) > 1.);
    let graded = |resolve: &mut Resolve, target: &mut Target, settings| {
        resolve
            .draw_with(
                (&gpu.device, &gpu.queue),
                &camera(),
                target,
                settings,
                |sample, target| {
                    let (mut encoder, draws) = gpu.encode(sample, target, white);
                    let mut cache = target.bloom.borrow_mut();
                    let chain = bloom::Chain::for_target(
                        &mut cache,
                        &gpu.device,
                        &pipes,
                        &target.view,
                        raw.for_view(Some(&table), target.post_view),
                        &gpu.queue,
                    )
                    .unwrap();
                    clear(&mut encoder, &chain.scene, Color::BLACK);
                    chain.encode(&mut encoder, &pipes);
                    (encoder, draws)
                },
            )
            .1
    };
    for i in 0..3 {
        let display = graded(resolve, target, settings);
        let history = gpu.history(resolve);
        assert!(
            red(history[0]) > 0.99,
            "vignette must never reach the banks"
        );
        assert_eq!(
            count(history[0]) == 1.,
            i == 0,
            "discard history on look transition only"
        );
        let rgb = gpu.read::<4>(&display);
        assert!(rgb[0][0] <= 1 && rgb[12 * 32 + 16][0] >= 254);
    }
    target.bloom.borrow_mut().take();
    gpu.frame(resolve, target, settings, white);
    assert_eq!(count(gpu.history(resolve)[0]), 1.);

    // A look disables SDK sharpening. The success pass must run after
    // the separate commands. On failure it must finish the clean fallback.
    let mut device = failing_provider(gpu, 0.);
    let settings = Settings {
        mode: Mode::Device(DeviceUpscaler::Fsr),
        size: [16, 12],
        output: [128, 96],
        sharpness: 0.5,
        adaptive: false,
    };
    let success = gpu.read::<4>(&graded(&mut device, target, settings));
    let fallback = gpu.read::<4>(&graded(&mut device, target, settings));
    let middle = 48 * 128 + 64;
    assert!(success[middle][0] >= 254 && success[middle][1] <= 1);
    assert!(fallback[middle][0] >= 254 && fallback[middle][1] >= 254);
    assert!(success[0][0] <= 1 && fallback[0][0] <= 1);
    assert!(red(gpu.history(&device)[0]) > 0.99);
    target.bloom.borrow_mut().take();
}

// A thin oblique silhouette against the sky. Integrate its exact vertical
// coverage at sixteen subpixel columns. A resolve that just smooths the
// current image or repeatedly rejects the edge won't improve with time.
fn edge_quality(gpu: &Gpu, resolve: &mut Resolve, target: &mut Target) {
    let mut settings = Settings {
        size: [32, 24],
        ..temporal([64, 48])
    };
    let edge = |x: f32| 0.4375 * x + 8.35;
    let scene = |x, y, [dx, dy]: [f32; 2]| {
        let u = 2. * (x as f32 + 0.5 - dx);
        let v = 2. * (y as f32 + 0.5 - dy);
        let color = if v >= edge(u) { 0.875 } else { 0.125 };
        ([color; 3], [0.; 2], if v >= edge(u) { 0.25 } else { 1. })
    };
    let error = |view: &TextureView| {
        let rgb = gpu.read::<4>(view);
        let mut error = 0.;
        for x in 4..60 {
            let first = edge(x as f32).floor() as usize - 3;
            for y in first..first + 7 {
                let mut covered = 0.;
                for i in 0..16 {
                    let u = x as f32 + (i as f32 + 0.5) / 16.;
                    covered += (y as f32 + 1. - edge(u)).clamp(0., 1.) / 16.;
                }
                let expected = 0.125 + 0.75 * covered;
                error += (f32::from(rgb[y * 64 + x][0]) / 255. - expected).abs();
            }
        }
        error / (56. * 7.)
    };
    settings.mode = Mode::Spatial;
    let spatial = error(&gpu.frame(resolve, target, settings, scene));
    settings.mode = Mode::Temporal;
    let first = error(&gpu.frame(resolve, target, settings, scene));
    for i in 1..32 {
        let frame = gpu.frame(resolve, target, settings, scene);
        if i >= 24 {
            let warm = error(&frame);
            assert!(
                warm < 0.65 * spatial.min(first),
                "edge error at phase {i}: spatial {spatial}, first {first}, warm {warm}"
            );
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter"]
fn desktop_reconstruction() {
    let gpu = Gpu::new();
    let mut target = Target::new(&gpu.device, [1; 2]);
    let mut resolve = Resolve::new(&gpu.device, Upscalers::default());
    spatial_pixels(&gpu, &mut resolve, &mut target);
    temporal_pixels(&gpu, &mut resolve, &mut target);
    motion_pixels(&gpu, &mut resolve, &mut target);
    camera_depth(&gpu, &mut resolve, &mut target);
    provider_pixels(&gpu, &mut target);
    graded_pixels(&gpu, &mut resolve, &mut target);
    edge_quality(&gpu, &mut resolve, &mut target);
}
