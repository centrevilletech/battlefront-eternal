//! Opt-in offscreen test. On a Mac with MetalFX temporal scaling, run
//! `MTL_DEBUG_LAYER=1 cargo test -p bfe-metalfx --test metal_gpu -- --ignored --nocapture`.
//! A missing GPU, missing framework or failed native encode fails the test.
#![cfg(target_os = "macos")]
#![forbid(unsafe_code)]

use bfe_metalfx::MetalFx;
use bfe_upscale::{Frame, Upscaler};
use std::time::Duration;
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::*;

const START: [f32; 2] = [0.35, 0.45];
const END: [f32; 2] = [0.61, 0.64];

struct Renderer {
    device: Device,
    queue: Queue,
    draw: RenderPipeline,
    params: Buffer,
    group: BindGroup,
}

impl Renderer {
    fn new() -> (Self, MetalFx) {
        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::METAL,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("no Metal adapter");
        let info = adapter.get_info();
        assert_eq!(info.backend, Backend::Metal);
        eprintln!("MetalFX hardware test on {}", info.name);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
                .expect("open wgpu Metal device");
        let backend =
            MetalFx::new(&adapter, &device, &queue).expect("probe MetalFX temporal scaling");
        let shader = device.create_shader_module(include_wgsl!("scene.wgsl"));
        let draw = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("MetalFX smoke scene"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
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
        let params = device.create_buffer(&BufferDescriptor {
            label: Some("MetalFX smoke scene parameters"),
            size: 32,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &draw.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: params.as_entire_binding(),
            }],
        });
        (
            Self {
                device,
                queue,
                draw,
                params,
                group,
            },
            backend,
        )
    }

    fn draw(&self, frame: &mut Frame<'_>, center: [f32; 2], velocity: [f32; 2]) {
        let data: Vec<u8> = [
            frame.input_size().map(|n| n as f32),
            frame.jitter,
            center,
            velocity,
        ]
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
        self.queue.write_buffer(&self.params, 0, &data);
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
        let mut pass = frame.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Render MetalFX input"),
            color_attachments: &[attachment(frame.color), attachment(frame.motion)],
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
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

struct Targets {
    color: TextureView,
    depth: TextureView,
    motion: TextureView,
    output: TextureView,
}

impl Targets {
    fn new(device: &Device, input: [u32; 2], output: [u32; 2]) -> Self {
        let make = |[width, height]: [u32; 2], format, extra: TextureUsages| {
            device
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
                    usage: TextureUsages::TEXTURE_BINDING
                        | TextureUsages::RENDER_ATTACHMENT
                        | extra,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        Self {
            color: make(input, TextureFormat::Rgba8Unorm, TextureUsages::empty()),
            depth: make(input, TextureFormat::Depth32Float, TextureUsages::empty()),
            motion: make(input, TextureFormat::Rg16Float, TextureUsages::empty()),
            output: make(
                output,
                TextureFormat::Rgba8Unorm,
                TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
            ),
        }
    }

    fn frame<'a>(
        &'a self,
        gpu: &'a Renderer,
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
            reactive: None,
            output: &self.output,
            reset: false,
            jitter: [0., 0.],
            near: 0.1,
            far: 2000.,
            fov_y: 1.,
            elapsed_ms: 16.67,
        }
    }

    fn encode(
        &self,
        gpu: &Renderer,
        fx: &mut MetalFx,
        center: [f32; 2],
        velocity: [f32; 2],
        jitter: [f32; 2],
        reset: bool,
    ) -> [CommandBuffer; 2] {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut native = None;
        let mut frame = self.frame(gpu, &mut encoder, &mut native);
        frame.reset = reset;
        frame.jitter = jitter;
        gpu.draw(&mut frame, center, velocity);
        fx.render(frame).expect("encode MetalFX");
        [
            encoder.finish(),
            native.expect("missing native command buffer"),
        ]
    }

    fn assert_rejected(&self, gpu: &Renderer, fx: &mut MetalFx, reactive: Option<&TextureView>) {
        let mut scene = gpu.device.create_command_encoder(&Default::default());
        let mut native = None;
        let mut frame = self.frame(gpu, &mut scene, &mut native);
        frame.reactive = reactive;
        assert!(fx.render(frame).is_err());
        assert!(native.is_none());
        gpu.queue.submit([scene.finish()]);
    }

    // Queue the copy after native work. Delay mapping until later to exercise
    // replacement and release of in-flight scalers and their attachments.
    fn capture(&self, gpu: &Renderer) -> Capture {
        let output = self.output.texture();
        let stride = (output.width() * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("MetalFX result"),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            size: (stride * output.height()).into(),
            mapped_at_creation: false,
        });
        let mut copy = gpu.device.create_command_encoder(&Default::default());
        copy.copy_texture_to_buffer(
            output.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(stride),
                    ..Default::default()
                },
            },
            output.size(),
        );
        gpu.queue.submit([copy.finish()]);
        Capture {
            buffer,
            stride,
            width: output.width(),
            height: output.height(),
        }
    }
}

struct Capture {
    buffer: Buffer,
    stride: u32,
    width: u32,
    height: u32,
}

impl Capture {
    fn read(self, gpu: &Renderer, center: [f32; 2]) -> Vec<u8> {
        let slice = self.buffer.slice(..);
        slice.map_async(MapMode::Read, |result| result.expect("map MetalFX output"));
        gpu.device
            .poll(PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(60)),
            })
            .expect("MetalFX GPU did not complete");
        let pixels = slice.get_mapped_range().expect("read MetalFX output");
        let mut rgb = Vec::new();
        for row in pixels.chunks_exact(self.stride as usize) {
            for pixel in row[..self.width as usize * 4].as_chunks::<4>().0 {
                rgb.extend_from_slice(&pixel[..3]);
            }
        }
        drop(pixels);
        self.buffer.unmap();
        assert_eq!(rgb.len(), (self.width * self.height * 3) as usize);
        // Also check the opposite position. When the diamond moves, the
        // previously covered wall must be visible without a red ghost.
        let uncovered = if center == START { END } else { START };
        for ([u, v], expected) in [
            (center, [222, 41, 15]),
            (uncovered, [23, 64, 217]),
            ([0.08, 0.86], [23, 64, 217]),
            ([0.95, 0.35], [23, 64, 217]),
        ] {
            let x = (u * self.width as f32) as u32;
            let y = (v * self.height as f32) as u32;
            let i = ((y * self.width + x) * 3) as usize;
            let actual = &rgb[i..i + 3];
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(&a, b)| a.abs_diff(b) <= 24),
                "at ({x},{y}) expected {expected:?}, got {actual:?}"
            );
        }
        rgb
    }
}

#[test]
#[ignore = "requires a MetalFX-capable Mac"]
fn temporal_history_motion_reset_and_reconfiguration() {
    let (gpu, mut fx) = Renderer::new();
    assert!(fx.reactive_mask_grid().is_none());
    let output = [1280, 720];
    let input = fx.prepare(output, 0.5).expect("prepare 2x MetalFX");
    assert_eq!(input, [640, 360]);
    if !objc2::available!(macos = 14.4) {
        assert!(fx.reactive_mask_grid().is_none());
    }
    let target = Targets::new(&gpu.device, input, output);
    let still = [0., 0.];

    // A failed dispatch must leave the scene encoder and native slot usable.
    let mut scene = gpu.device.create_command_encoder(&Default::default());
    let mut native = None;
    let mut invalid = target.frame(&gpu, &mut scene, &mut native);
    invalid.motion = &target.color;
    assert!(fx.render(invalid).is_err());
    assert!(native.is_none());
    gpu.queue.submit([scene.finish()]);

    // Three evaluations of the same input, first cold, then with accumulated
    // subpixel samples, and lastly after an explicit camera cut.
    gpu.queue
        .submit(target.encode(&gpu, &mut fx, START, still, still, false));
    let first = target.capture(&gpu);
    for index in 0..12 {
        assert_eq!(fx.prepare(output, 0.5).unwrap(), input);
        let jitter = fx.jitter(index, 0.5);
        gpu.queue
            .submit(target.encode(&gpu, &mut fx, START, still, jitter, false));
    }
    gpu.queue
        .submit(target.encode(&gpu, &mut fx, START, still, still, false));
    let history = target.capture(&gpu);
    gpu.queue
        .submit(target.encode(&gpu, &mut fx, START, still, still, true));
    let reset = target.capture(&gpu);
    gpu.queue.submit(target.encode(
        &gpu,
        &mut fx,
        END,
        [END[0] - START[0], END[1] - START[1]],
        still,
        false,
    ));
    let motion = target.capture(&gpu);

    // Replace textures at the same size before changing both extents. Do
    // not poll the GPU between submissions or before dropping old views.
    drop(target);
    let replacement = Targets::new(&gpu.device, input, output);
    gpu.queue
        .submit(replacement.encode(&gpu, &mut fx, END, still, still, true));
    let replaced = replacement.capture(&gpu);
    // A cached native reference must not make a destroyed wgpu texture usable.
    replacement.motion.texture().destroy();
    replacement.assert_rejected(&gpu, &mut fx, None);
    drop(replacement);
    let size = [960, 540];
    assert_eq!(fx.prepare(size, 1.).expect("native-resolution AA"), size);
    let resized = Targets::new(&gpu.device, size, size);
    gpu.queue
        .submit(resized.encode(&gpu, &mut fx, START, still, still, false));
    let aa = resized.capture(&gpu);
    fx.release();
    assert!(fx.reactive_mask_grid().is_none());
    resized.assert_rejected(&gpu, &mut fx, None);
    drop(resized);

    let first = first.read(&gpu, START);
    let history = history.read(&gpu, START);
    let reset = reset.read(&gpu, START);
    motion.read(&gpu, END);
    replaced.read(&gpu, END);
    aa.read(&gpu, START);
    let difference = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| x.abs_diff(y) as f32)
            .sum::<f32>()
            / a.len() as f32
    };
    let temporal_delta = difference(&history, &reset);
    let reset_delta = difference(&first, &reset);
    eprintln!("Mean RGB difference from reset, accumulated={temporal_delta}, cold={reset_delta}");
    assert!(
        temporal_delta > 0.01,
        "accumulation had no measurable effect"
    );
    assert!(
        reset_delta < 2. && reset_delta < temporal_delta,
        "reset retained stale history"
    );

    // Recreate the released session at the lowest menu scale. An odd
    // display size exercises scale rounding and row padding in the copy.
    let odd = [1281, 721];
    let low = fx.prepare(odd, 0.25).expect("minimum menu scale");
    assert_eq!(fx.prepare(odd, 0.25).unwrap(), low);
    for (input, display) in low.into_iter().zip(odd) {
        assert!((display / 4..=display.div_ceil(2)).contains(&input));
    }
    eprintln!("MetalFX input at 25% is {low:?} for {odd:?}");

    // Drop the session before submission so lifetime coverage doesn't depend
    // on GPU timing.
    let last = Targets::new(&gpu.device, low, odd);
    let commands = last.encode(&gpu, &mut fx, END, still, still, false);
    drop(fx);
    gpu.queue.submit(commands);
    last.capture(&gpu).read(&gpu, END);
}

fn mask_view(gpu: &Renderer, size: Extent3d) -> TextureView {
    gpu.device
        .create_texture(&TextureDescriptor {
            label: Some("MetalFX test reactive mask"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

// Put the mask write in the scene encoder. Native work must see this frame's
// data even on the last frame of a sequence and after swapping allocations.
fn write_mask(gpu: &Renderer, encoder: &mut CommandEncoder, mask: &TextureView, halves: [u8; 2]) {
    let texture = mask.texture();
    let stride = texture
        .width()
        .next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let mut data = vec![halves[0]; (stride * texture.height()) as usize];
    for row in data.chunks_exact_mut(stride as usize) {
        row[texture.width() as usize / 2..].fill(halves[1]);
    }
    let staging = gpu.device.create_buffer_init(&BufferInitDescriptor {
        label: Some("MetalFX test mask data"),
        contents: &data,
        usage: BufferUsages::COPY_SRC,
    });
    encoder.copy_buffer_to_texture(
        TexelCopyBufferInfo {
            buffer: &staging,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(stride),
                ..Default::default()
            },
        },
        texture.as_image_copy(),
        texture.size(),
    );
}

// The top 18% contains the subpixel stripes. Keep away from the mask
// boundary and screen edges so filter footprints stay within each half.
fn stripe_delta(a: &[u8], b: &[u8], width: usize) -> [f32; 2] {
    let rows = a.len() / (width * 3);
    [0, width / 2].map(|x| {
        let mut difference = 0.;
        let mut count = 0;
        for y in 8..rows / 6 {
            let start = (y * width + x + 16) * 3;
            let end = (y * width + x + width / 2 - 16) * 3;
            for (&lhs, &rhs) in a[start..end].iter().zip(&b[start..end]) {
                difference += lhs.abs_diff(rhs) as f32;
                count += 1;
            }
        }
        difference / count as f32
    })
}

#[test]
#[ignore = "requires a Mac with MetalFX reactive-mask support (macOS 14.4+)"]
fn reactive_mask_controls_accumulation_and_texture_lifetime() {
    let (gpu, mut fx) = Renderer::new();
    let output = [1280, 720];
    let input = fx.prepare(output, 0.5).unwrap();
    let target = Targets::new(&gpu.device, input, output);
    let size = target.color.texture().size();
    let first = mask_view(&gpu, size);
    let second = mask_view(&gpu, size);
    let still = [0., 0.];
    let draw = |fx: &mut MetalFx,
                mask: Option<&TextureView>,
                jitter,
                reset,
                writes: &[(&TextureView, [u8; 2])]| {
        let mut scene = gpu.device.create_command_encoder(&Default::default());
        let mut native = None;
        for &(texture, halves) in writes {
            write_mask(&gpu, &mut scene, texture, halves);
        }
        let mut frame = target.frame(&gpu, &mut scene, &mut native);
        frame.reactive = mask;
        frame.jitter = jitter;
        frame.reset = reset;
        gpu.draw(&mut frame, START, still);
        fx.render(frame).expect("MetalFX mask dispatch");
        [
            scene.finish(),
            native.expect("MetalFX native command buffer"),
        ]
    };
    if !objc2::available!(macos = 14.4) {
        assert!(fx.reactive_mask_grid().is_none());
        gpu.queue.submit(draw(
            &mut fx,
            Some(&first),
            still,
            true,
            &[(&first, [255, 0])],
        ));
        target.capture(&gpu).read(&gpu, START);
        return;
    }
    assert!(
        fx.reactive_mask_grid() == Some(bfe_upscale::MaskGrid::Raster),
        "GPU did not accept an R8 reactive mask"
    );
    target.assert_rejected(&gpu, &mut fx, Some(&target.color));
    let wrong_size = mask_view(&gpu, target.output.texture().size());
    target.assert_rejected(&gpu, &mut fx, Some(&wrong_size));
    gpu.queue.submit(draw(&mut fx, None, still, true, &[]));
    let cold = target.capture(&gpu);
    // Repeat identical histories. Only the final frame changes the mask.
    // For replacement and removal, overwrite the stale allocation too.
    let evaluate =
        |fx: &mut MetalFx, mask: Option<&TextureView>, writes: &[(&TextureView, [u8; 2])]| {
            gpu.queue
                .submit(draw(fx, Some(&first), still, true, &[(&first, [0, 0])]));
            for index in 0..12 {
                let jitter = fx.jitter(index, 0.5);
                gpu.queue.submit(draw(fx, Some(&first), jitter, false, &[]));
            }
            assert_eq!(fx.prepare(output, 0.5).unwrap(), input);
            assert!(fx.reactive_mask_grid() == Some(bfe_upscale::MaskGrid::Raster));
            gpu.queue.submit(draw(fx, mask, still, false, writes));
            target.capture(&gpu)
        };
    let stable = evaluate(&mut fx, Some(&first), &[]);
    let left = evaluate(&mut fx, Some(&first), &[(&first, [255, 0])]);
    let absent = evaluate(&mut fx, None, &[(&first, [255, 255])]);
    let right = evaluate(
        &mut fx,
        Some(&second),
        &[(&first, [255, 0]), (&second, [0, 255])],
    );

    // Reject the cached mask and then the same destroyed handle on a miss.
    second.texture().destroy();
    for _ in 0..2 {
        target.assert_rejected(&gpu, &mut fx, Some(&second));
    }
    let pending = draw(&mut fx, Some(&first), still, false, &[(&first, [0, 255])]);
    fx.release();
    assert!(fx.reactive_mask_grid().is_none());
    drop(first);
    gpu.queue.submit(pending);
    let recovered = target.capture(&gpu);
    let resized = [960, 540];
    assert_eq!(fx.prepare(resized, 1.).unwrap(), resized);
    assert!(fx.reactive_mask_grid() == Some(bfe_upscale::MaskGrid::Raster));
    let aa = Targets::new(&gpu.device, resized, resized);
    gpu.queue
        .submit(aa.encode(&gpu, &mut fx, START, still, still, false));
    aa.capture(&gpu).read(&gpu, START);

    let cold = cold.read(&gpu, START);
    let stable = stable.read(&gpu, START);
    let left = left.read(&gpu, START);
    let right = right.read(&gpu, START);
    let absent = absent.read(&gpu, START);
    recovered.read(&gpu, START);
    let delta = |a: &[u8], b: &[u8]| stripe_delta(a, b, output[0] as usize);
    let history = delta(&stable, &cold);
    let removed = delta(&stable, &absent);
    let response = [delta(&stable, &left), delta(&stable, &right)];
    let residual = [delta(&cold, &left), delta(&cold, &right)];
    eprintln!("Stripe RGB means, history={history:?}, omitted={removed:?}, mask response={response:?}, residual from reset={residual:?}");
    for side in 0..2 {
        let change = response[side][side];
        let opposite = response[1 - side][side];
        assert!(history[side] > 0.01, "fixture lacks temporal accumulation");
        assert!(
            change > 0.01 + 2. * removed[side].max(opposite),
            "mask was ignored, stale or nonlocal"
        );
        assert!(
            residual[side][side] < history[side],
            "mask did not favor the current frame"
        );
    }
}
