//! Opt-in integration test for native Vulkan (including lavapipe) and Metal.
//! Readbacks are confined to this test, after a downstream compute pass.
#![forbid(unsafe_code)]

use bfe_fsr::{configure_device, Fsr};
use bfe_upscale::{Frame, Upscaler};
use std::time::{Duration, Instant};
use wgpu::{util::DeviceExt, *};

struct Gpu {
    device: Device,
    queue: Queue,
    draw: RenderPipeline,
    post: ComputePipeline,
}

impl Gpu {
    fn new(portable: bool) -> (Self, Fsr) {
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
        configure_device(&adapter, &mut desc).unwrap();
        if portable {
            desc.required_features = Features::empty();
        }
        eprintln!(
            "Testing FSR on {} with {:?}",
            adapter.get_info().name,
            desc.required_features
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let start = Instant::now();
        let fsr = Fsr::new(&adapter, &device, &queue).unwrap();
        eprintln!("Capability probe took {:?}", start.elapsed());
        let module = device.create_shader_module(include_wgsl!("scene.wgsl"));
        let draw = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[
                    Some(TextureFormat::Rgba8Unorm.into()),
                    Some(TextureFormat::Rg16Float.into()),
                ],
                compilation_options: Default::default(),
            }),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            primitive: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let post = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("post"),
            compilation_options: Default::default(),
            cache: None,
        });
        (
            Self {
                device,
                queue,
                draw,
                post,
            },
            fsr,
        )
    }

    fn draw(&self, frame: &mut Frame<'_>, shift: f32, velocity: f32) {
        let [jx, jy] = frame.jitter;
        let motion = velocity / frame.input_size()[0] as f32;
        let data = [jx, jy, shift, motion].map(f32::to_le_bytes);
        let params = self.device.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: data.as_flattened(),
            usage: BufferUsages::UNIFORM,
        });
        let group = self.device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &self.draw.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: params.as_entire_binding(),
            }],
        });
        let color = |view| {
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
        let mut pass = frame.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Draw moving pattern"),
            color_attachments: &[color(frame.color), color(frame.motion)],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: frame.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.draw);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

struct Targets {
    color: TextureView,
    depth: TextureView,
    motion: TextureView,
    reactive: Option<TextureView>,
    output: TextureView,
    display: TextureView,
    group: BindGroup,
}

impl Targets {
    fn new(gpu: &Gpu, input: [u32; 2], output: [u32; 2]) -> Self {
        let texture = |[width, height]: [u32; 2], format, extra| {
            gpu.device
                .create_texture(&TextureDescriptor {
                    label: None,
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT
                        | TextureUsages::TEXTURE_BINDING
                        | extra,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let display = texture(
            output,
            TextureFormat::Rgba8Unorm,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        let output = texture(
            output,
            TextureFormat::Rgba8Unorm,
            TextureUsages::STORAGE_BINDING,
        );
        let group = gpu.device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &gpu.post.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&output),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&display),
                },
            ],
        });
        Self {
            color: texture(input, TextureFormat::Rgba8Unorm, TextureUsages::empty()),
            depth: texture(input, TextureFormat::Depth32Float, TextureUsages::empty()),
            motion: texture(input, TextureFormat::Rg16Float, TextureUsages::empty()),
            reactive: None,
            output,
            display,
            group,
        }
    }

    fn frame<'a>(
        &'a self,
        gpu: &'a Gpu,
        encoder: &'a mut CommandEncoder,
        native: &'a mut Option<CommandBuffer>,
    ) -> Frame<'a> {
        Frame {
            device: &gpu.device,
            queue: &gpu.queue,
            encoder,
            native,
            color: &self.color,
            depth: &self.depth,
            motion: &self.motion,
            reactive: self.reactive.as_ref(),
            output: &self.output,
            near: 0.1,
            far: 1000.,
            fov_y: 1.,
            elapsed_ms: 1000. / 60.,
            jitter: [0.; 2],
            reset: false,
        }
    }

    fn encode(
        &self,
        gpu: &Gpu,
        fsr: &mut Fsr,
        jitter: [f32; 2],
        shift: f32,
        velocity: f32,
        reset: bool,
    ) -> CommandBuffer {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut native = None;
        let mut frame = self.frame(gpu, &mut encoder, &mut native);
        frame.jitter = jitter;
        frame.reset = reset;
        gpu.draw(&mut frame, shift, velocity);
        fsr.render(frame).unwrap();
        assert!(native.is_none());
        let image = self.output.texture();
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&gpu.post);
            pass.set_bind_group(0, &self.group, &[]);
            pass.dispatch_workgroups(image.width().div_ceil(8), image.height().div_ceil(8), 1);
        }
        encoder.finish()
    }

    fn read(&self, gpu: &Gpu) -> Vec<[u8; 4]> {
        let output = self.display.texture();
        let stride = (output.width() * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let result = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("test display readback"),
            size: BufferAddress::from(stride * output.height()),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &result,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(stride),
                    ..Default::default()
                },
            },
            output.size(),
        );
        gpu.queue.submit([encoder.finish()]);
        result.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        gpu.device
            .poll(PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(90)),
            })
            .unwrap();
        let bytes = result.slice(..).get_mapped_range().unwrap();
        let pixels: Vec<_> = bytes
            .chunks_exact(stride as usize)
            .flat_map(|row| {
                row.as_chunks::<4>().0[..output.width() as usize]
                    .iter()
                    .copied()
            })
            .collect();
        assert!(pixels.iter().all(|p| p[3] == 255));
        for p in [pixels[0], *pixels.last().unwrap()] {
            assert!(
                p[0].abs_diff(31) <= 2 && p[1].abs_diff(120) <= 2 && p[2].abs_diff(216) <= 2,
                "bad wall {p:?}"
            );
        }
        pixels
    }
}

fn difference(a: &[[u8; 4]], b: &[[u8; 4]]) -> f32 {
    assert_eq!(a.len(), b.len());
    let sum = a
        .iter()
        .zip(b)
        .map(|(p, q)| (0..3).map(|c| u32::from(p[c].abs_diff(q[c]))).sum::<u32>())
        .sum::<u32>();
    sum as f32 / (a.len() * 3) as f32
}

// Independent 8x8 supersampled reference for the interior of the moving
// surface on frame 8. Compare at the unjittered display resolution.
fn stripe_error(pixels: &[[u8; 4]]) -> f32 {
    let mut error = 0.;
    let mut count = 0;
    for y in 20..108 {
        for x in 36..196 {
            let mut hits = 0;
            for j in 0..8 {
                for i in 0..8 {
                    let u = (x as f32 + (i as f32 + 0.5) / 8.) * 0.5 - 8.;
                    let v = (y as f32 + (j as f32 + 0.5) / 8.) * 0.5;
                    hits += u32::from(((u + v * 0.625) / 3.6).fract() < 0.45);
                }
            }
            let coverage = hits as f32 / 64.;
            let colors = [(0.16, 0.88), (0.22, 0.81), (0.12, 0.07)];
            for (sample, (dark, light)) in pixels[y * 256 + x].into_iter().zip(colors) {
                let expected = 255. * (dark + (light - dark) * coverage);
                error += (f32::from(sample) - expected).abs();
                count += 1;
            }
        }
    }
    error / count as f32
}

fn sequence(portable: bool) -> Vec<[u8; 4]> {
    let (gpu, mut fsr) = Gpu::new(portable);
    let output = [256, 128];
    let start = Instant::now();
    let input = fsr.prepare(output, 0.5).unwrap();
    eprintln!("First prepare took {:?}", start.elapsed());
    assert_eq!(input, [128, 64]);
    assert_eq!(fsr.jitter_phases(0.5), 32);
    assert_eq!(fsr.mip_bias(0.5), -2.);
    let targets = Targets::new(&gpu, input, output);

    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let mut native = None;
    let mut invalid = targets.frame(&gpu, &mut encoder, &mut native);
    invalid.motion = &targets.color;
    assert!(fsr.render(invalid).is_err());
    assert!(native.is_none());
    gpu.queue.submit([encoder.finish()]);

    // Record an entire jittered motion sequence without submitting between
    // frames. This also checks that uniform data is ordered with the passes.
    let motion = |fsr: &mut Fsr, velocity: f32| {
        let mut commands = Vec::new();
        for i in 0..=8 {
            assert_eq!(fsr.prepare(output, 0.5).unwrap(), input);
            let jitter = fsr.jitter(i, 0.5);
            commands.push(targets.encode(&gpu, fsr, jitter, i as f32, velocity, i == 0));
        }
        gpu.queue.submit(commands);
        targets.read(&gpu)
    };
    let history = motion(&mut fsr, 1.);
    let reversed = motion(&mut fsr, -1.);
    let jitter = fsr.jitter(8, 0.5);
    gpu.queue
        .submit([targets.encode(&gpu, &mut fsr, jitter, 8., 1., true)]);
    let cut = targets.read(&gpu);
    fsr.release();
    assert_eq!(fsr.prepare(output, 0.5).unwrap(), input);
    gpu.queue
        .submit([targets.encode(&gpu, &mut fsr, jitter, 8., 1., false)]);
    let fresh = targets.read(&gpu);
    let delta = difference(&history, &cut);
    let reset = difference(&fresh, &cut);
    let vectors = difference(&history, &reversed);
    eprintln!("Mean RGB differences for history {delta}, reset {reset}, reversed motion {vectors}");
    // The original SDK 1.1.4 Vulkan passes on these inputs gave 5.7135
    // and 14.0511. Leave room for compiler and filtering differences while
    // detecting a flipped motion convention or non-SDK history clamp.
    assert!((delta - 5.7135).abs() < 1.5);
    assert!((vectors - 14.0511).abs() < 3.);
    assert!(reset < 0.1);
    let [accumulated, cold, wrong] = [&history, &fresh, &reversed].map(|img| stripe_error(img));
    eprintln!(
        "Mean RGB error from supersampling, history {accumulated}, fresh {cold}, reversed {wrong}"
    );
    assert!(accumulated < cold * 0.9 && accumulated < wrong * 0.75);
    assert!(history[64 * 256 + 86][2] < 70);
    assert!(history[64 * 256 + 20][2] > 190, "disoccluded wall");

    // Swap input and output views at fixed dimensions and enable RCAS.
    let replacement = Targets::new(&gpu, input, output);
    fsr.set_sharpness(0.7);
    gpu.queue
        .submit([replacement.encode(&gpu, &mut fsr, jitter, 8., 1., true)]);
    let sharpened = replacement.read(&gpu);
    let rcas = difference(&cut, &sharpened);
    eprintln!("Mean RGB difference for RCAS {rcas}");
    assert!((rcas - 1.7637).abs() < 0.8);

    for (size, scale, expected) in [
        ([191, 119], 2. / 3., [127, 79]),
        ([97, 53], 1., [97, 53]),
        ([48, 32], 0.5, [24, 16]),
        ([4, 4], 0.5, [2, 2]),
        ([1920, 1080], 2. / 3., [1280, 720]),
    ] {
        let input = fsr.prepare(size, scale).unwrap();
        assert_eq!(input, expected);
        let resized = Targets::new(&gpu, input, size);
        let commands = resized.encode(&gpu, &mut fsr, [0.; 2], 4096., 0., false);
        // Destroy the view state before the host submits the commands.
        fsr.release();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        assert!(fsr
            .render(resized.frame(&gpu, &mut encoder, &mut None))
            .is_err());
        gpu.queue.submit([commands, encoder.finish()]);
        assert!(resized.read(&gpu).iter().all(|p| {
            p[0].abs_diff(31) <= 2 && p[1].abs_diff(120) <= 2 && p[2].abs_diff(216) <= 2
        }));
    }
    history
}

#[test]
#[ignore = "requires Vulkan or Metal, including software Vulkan"]
fn temporal_upscaling() {
    let optimized = sequence(false);
    let portable = sequence(true);
    let delta = difference(&optimized, &portable);
    eprintln!("Mean RGB difference between storage formats {delta}");
    assert!(delta < 0.5);
}

fn reactive_sequence(portable: bool) {
    let (gpu, mut fsr) = Gpu::new(portable);
    assert!(fsr.reactive_mask_grid() == Some(bfe_upscale::MaskGrid::Raster));
    let output = [256, 128];
    let input = fsr.prepare(output, 0.5).unwrap();
    let mut targets = Targets::new(&gpu, input, output);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let mut native = None;
    let mut invalid = targets.frame(&gpu, &mut encoder, &mut native);
    invalid.reactive = Some(&targets.color);
    assert!(fsr.render(invalid).is_err());
    assert!(native.is_none());
    gpu.queue.submit([encoder.finish()]);

    let mask = |left: u8, right: u8| {
        let size = targets.color.texture().size();
        let data: Vec<_> = (0..size.width * size.height)
            .map(|i| {
                if i % size.width < size.width / 2 {
                    left
                } else {
                    right
                }
            })
            .collect();
        gpu.device
            .create_texture_with_data(
                &gpu.queue,
                &TextureDescriptor {
                    label: Some("FSR split reactive mask"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::R8Unorm,
                    usage: TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                util::TextureDataOrder::LayerMajor,
                &data,
            )
            .create_view(&Default::default())
    };
    let black = mask(0, 0);
    let left = mask(255, 0);
    let right = mask(0, 255);

    // Keep the same session and four other views throughout. After six
    // frames both bind-group caches are warm. Swap only the mask, without
    // resetting the history, and reuse both caches before the readback.
    let mut replay = |start: Option<&TextureView>, end: Option<&TextureView>| {
        let mut commands = Vec::new();
        for i in 0..=8 {
            targets.reactive = if i < 6 { start } else { end }.cloned();
            let jitter = fsr.jitter(i, 0.5);
            commands.push(targets.encode(&gpu, &mut fsr, jitter, i as f32, 1., i == 0));
        }
        gpu.queue.submit(commands);
        targets.read(&gpu)
    };
    let history = replay(None, None);
    let zero = replay(Some(&black), Some(&black));
    let left_only = replay(Some(&black), Some(&left));
    let right_only = replay(Some(&right), Some(&right));
    let mid_sequence = replay(Some(&right), None);
    let mid_control = replay(Some(&right), Some(&black));
    assert!(
        difference(&mid_sequence, &mid_control) < 0.1,
        "removal changed history"
    );
    let removed = replay(None, None);
    assert!(
        difference(&history, &zero) < 0.1,
        "zero mask changed history"
    );
    assert!(
        difference(&history, &removed) < 0.1,
        "mask survived removal"
    );
    let jitter = fsr.jitter(8, 0.5);
    gpu.queue
        .submit([targets.encode(&gpu, &mut fsr, jitter, 8., 1., true)]);
    let cut = targets.read(&gpu);

    // Sample the striped surface well away from the SDK's dilation border.
    // A fully reactive pixel should favor the current sample, while its
    // unmarked counterpart retains the temporal detail from earlier frames.
    for (x, marked, stable) in [
        (48, &left_only, &right_only),
        (152, &right_only, &left_only),
    ] {
        let [accumulated, current, affected, control] =
            [&history, &cut, marked, stable].map(|image| {
                image.as_chunks::<256>().0[24..104]
                    .iter()
                    .flat_map(|row| row[x..x + 32].iter().copied())
                    .collect::<Vec<_>>()
            });
        let response = difference(&accumulated, &affected);
        let residual = difference(&current, &affected);
        let spill = difference(&accumulated, &control);
        eprintln!("Reactive mask x={x}, mean RGB change {response}, current-frame error {residual}, stable-area change {spill}");
        assert!(response > 2. && residual < response * 0.25);
        assert!(spill < 0.25);
    }
}

#[test]
#[ignore = "requires Vulkan or Metal, including software Vulkan"]
fn reactive_mask_replaces_and_removes_without_resetting_history() {
    reactive_sequence(false);
    reactive_sequence(true);
}
