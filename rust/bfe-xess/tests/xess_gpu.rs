//! Opt-in test using the actual Intel DLL and Vulkan, without a game window.
//! See README.md for setup. Missing hardware/runtime is a failure when opted in.
#![cfg(all(windows, target_arch = "x86_64"))]

use bfe_upscale::{Frame, Upscaler};
use bfe_xess::XeSS;
use wgpu::{TextureFormat as Format, TextureUsages as Usage, *};

struct Targets {
    color: TextureView,
    depth: TextureView,
    motion: TextureView,
    reactive: Option<TextureView>,
    output: TextureView,
}

impl Targets {
    fn new(device: &Device, input: [u32; 2], output: [u32; 2]) -> Self {
        let texture = |format, [width, height]: [u32; 2], extra_usage| {
            device
                .create_texture(&TextureDescriptor {
                    label: Some("XeSS test image"),
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: Usage::TEXTURE_BINDING | Usage::RENDER_ATTACHMENT | extra_usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        Self {
            color: texture(Format::Rgba8Unorm, input, Usage::COPY_DST),
            depth: texture(Format::Depth32Float, input, Usage::empty()),
            motion: texture(Format::Rg16Float, input, Usage::empty()),
            reactive: None,
            output: texture(
                Format::Rgba8Unorm,
                output,
                Usage::STORAGE_BINDING | Usage::COPY_SRC,
            ),
        }
    }

    fn record(
        &self,
        xess: &mut XeSS,
        device: &Device,
        queue: &Queue,
        jitter: [f32; 2],
        reset: bool,
    ) -> Result<[CommandBuffer; 2], String> {
        self.record_translation(xess, device, queue, jitter, reset, [0., 0.])
    }

    fn record_translation(
        &self,
        xess: &mut XeSS,
        device: &Device,
        queue: &Queue,
        jitter: [f32; 2],
        reset: bool,
        [shift_x, velocity_x]: [f32; 2],
    ) -> Result<[CommandBuffer; 2], String> {
        let color = self.color.texture();
        let [width, height] = [color.width(), color.height()];
        // Jitter a translating diagonal grating between two solid borders.
        // Screen-space displacement is the negative of the sampling offset.
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let u = x as f32 + 0.5 - jitter[0] - shift_x;
                let v = y as f32 + 0.5 - jitter[1];
                let rgba = if x < width / 5 {
                    [210, 40, 20, 255]
                } else if x > 4 * width / 5 {
                    [24, 65, 192, 255]
                } else if (u + 0.7 * v).rem_euclid(3.5) < 1.75 {
                    [215, 220, 120, 255]
                } else {
                    [48, 53, 30, 255]
                };
                pixels.extend_from_slice(&rgba);
            }
        }
        queue.write_texture(
            color.as_image_copy(),
            &pixels,
            TexelCopyBufferLayout {
                bytes_per_row: Some(width * 4),
                ..Default::default()
            },
            color.size(),
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Clear unjittered velocity and forward depth"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.motion,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color {
                        r: f64::from(velocity_x) / f64::from(width),
                        ..Color::TRANSPARENT
                    }),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(0.5),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let mut native = None;
        xess.render(Frame {
            device,
            queue,
            encoder: &mut encoder,
            native: &mut native,
            color: &self.color,
            depth: &self.depth,
            motion: &self.motion,
            reactive: self.reactive.as_ref(),
            output: &self.output,
            jitter,
            reset,
            elapsed_ms: 16.67,
            near: 0.1,
            far: 1000.,
            fov_y: 1.,
        })?;
        Ok([encoder.finish(), native.expect("missing XeSS dispatch")])
    }

    fn pixels(&self, device: &Device, queue: &Queue) -> Vec<u8> {
        let output = self.output.texture();
        let row = output.width() * 4;
        let padded = row.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("XeSS readback"),
            size: (padded * output.height()).into(),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(padded),
                    ..Default::default()
                },
            },
            output.size(),
        );
        queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        let pixels: Vec<_> = buffer
            .slice(..)
            .get_mapped_range()
            .unwrap()
            .chunks_exact(padded as usize)
            .flat_map(|line| &line[..row as usize])
            .copied()
            .collect();
        buffer.unmap();
        let middle = (output.height() / 2 * row) as usize;
        let left = &pixels[middle + 40..][..4];
        let right = &pixels[middle + row as usize - 40..][..4];
        assert!(left[0] > 150 && left[2] < 80, "left border {left:?}");
        assert!(right[2] > 135 && right[0] < 80, "right border {right:?}");
        pixels
    }
}

fn rgb_difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .map(|(p, q)| (0..3).map(|i| f64::from(p[i].abs_diff(q[i]))).sum::<f64>())
        .sum();
    sum / (3 * a.len() / 4) as f64
}

fn mask(device: &Device, queue: &Queue, size: Extent3d, [top, bottom]: [u8; 2]) -> TextureView {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("XeSS test responsive mask"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: Format::R8Unorm,
        usage: Usage::TEXTURE_BINDING | Usage::COPY_DST,
        view_formats: &[],
    });
    let mut data = vec![bottom; (size.width * size.height) as usize];
    data[..(size.width * (size.height / 2)) as usize].fill(top);
    queue.write_texture(
        texture.as_image_copy(),
        &data,
        TexelCopyBufferLayout {
            bytes_per_row: Some(size.width),
            ..Default::default()
        },
        size,
    );
    texture.create_view(&Default::default())
}

fn check_responsive_mask(
    targets: &mut Targets,
    xess: &mut XeSS,
    device: &Device,
    queue: &Queue,
    accumulated: &[u8],
    reset: &[u8],
) -> Result<(), String> {
    let size = targets.color.texture().size();
    let first = xess.jitter(0, 0.5);
    let mut replay = |last: Option<u8>| -> Result<Vec<u8>, String> {
        // Mark the bottom while accumulating. A stale binding after mask
        // removal would then differ from explicitly passing a fresh zero mask.
        targets.reactive = Some(mask(device, queue, size, [0, 255]));
        queue.submit(targets.record(xess, device, queue, first, true)?);
        for phase in 1..=5 {
            let jitter = xess.jitter(phase, 0.5);
            queue.submit(targets.record(xess, device, queue, jitter, false)?);
        }
        // Replace the mask while previous work is in flight. Drop the host
        // view before submission. The scene textures and camera are unchanged.
        targets.reactive = last.map(|value| mask(device, queue, size, [value, 0]));
        let commands = targets.record(xess, device, queue, first, false)?;
        targets.reactive = None;
        queue.submit(commands);
        Ok(targets.pixels(device, queue))
    };
    let zero = replay(Some(0))?;
    let removed = replay(None)?;
    let marked = replay(Some(255))?;

    // Stay away from the split, where a reconstruction filter can straddle
    // both regions. The upper history must survive a mask-only replacement.
    let output = targets.output.texture();
    let row = output.width() as usize * 4;
    let eighth = output.height() as usize / 8 * row;
    let top = eighth..3 * eighth;
    let bottom = 5 * eighth..7 * eighth;
    let history = rgb_difference(&zero[top.clone()], &accumulated[top.clone()]);
    let missing = rgb_difference(&zero, &removed);
    let response = rgb_difference(&marked[top.clone()], &zero[top.clone()]);
    let control = rgb_difference(&marked[bottom.clone()], &zero[bottom]);
    let unmasked_error = rgb_difference(&zero[top.clone()], &reset[top.clone()]);
    let masked_error = rgb_difference(&marked[top.clone()], &reset[top]);
    eprintln!(
        "XeSS mask RGB delta, marked {response:.4}, control {control:.4}, removed {missing:.4}, \
         history {history:.4}, distance to reset {unmasked_error:.4} -> {masked_error:.4}"
    );
    assert!(missing < 1., "removed mask did not behave like zero");
    assert!(
        history < 1. && history < unmasked_error,
        "mask replacement lost history"
    );
    assert!(
        control < 1. && response > control + 0.1,
        "expected a localized mask response"
    );
    Ok(())
}

#[test]
#[ignore = "requires the official libxess.dll beside this executable and a compatible Vulkan adapter"]
fn real_xess_accumulates_resets_resizes_and_releases() -> Result<(), String> {
    let instance = bfe_xess::instance(&InstanceDescriptor {
        backends: Backends::VULKAN,
        flags: InstanceFlags::DEBUG | InstanceFlags::VALIDATION,
        ..InstanceDescriptor::new_without_display_handle()
    })?;
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    eprintln!("XeSS Vulkan adapter {:?}", adapter.get_info());
    let mut desc = DeviceDescriptor {
        required_limits: Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    };
    // Preserve the optional renderer features when they are available.
    if adapter.features().contains(Features::FLOAT32_FILTERABLE)
        && adapter.limits().max_storage_textures_per_shader_stage >= 6
    {
        desc.required_features |= Features::FLOAT32_FILTERABLE;
        desc.required_limits.max_storage_textures_per_shader_stage = 6;
    }
    // Exercise the shared-device path without requiring a second vendor SDK.
    let (ordinary, standard_queue) =
        pollster::block_on(adapter.request_device(&desc)).map_err(|e| e.to_string())?;
    assert!(XeSS::new(&adapter, &ordinary, &standard_queue).is_err());
    let extra = bfe_xess::device_extensions(&ordinary)?;
    let (device, queue) = bfe_xess::request_device_with_extensions(&adapter, &desc, &extra)?;
    let enabled = bfe_xess::device_extensions(&device)?;
    assert!(extra.iter().all(|name| enabled.contains(name)));
    assert!(XeSS::new(&adapter, &device, &standard_queue).is_err());
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let mut xess = XeSS::new(&adapter, &device, &queue)?;
    assert!(xess.reactive_mask_grid().is_none());
    let output = [320, 180];
    let input = xess.prepare(output, 0.5)?;
    assert!(
        xess.reactive_mask_grid() == Some(bfe_upscale::MaskGrid::Stable),
        "XeSS mask support required by this test"
    );
    eprintln!("XeSS {input:?} -> {output:?}");
    assert!(input[0] < output[0] && input[1] < output[1]);
    assert!(xess.jitter_phases(0.5) > 8);
    let mut targets = Targets::new(&device, input, output);
    let first = xess.jitter(0, 0.5);
    let mut foreign = Targets::new(&ordinary, input, output);
    std::mem::swap(&mut targets.output, &mut foreign.output);
    let mismatch = targets
        .record(&mut xess, &device, &queue, first, false)
        .unwrap_err();
    assert!(mismatch.contains("Invalid XeSS texture set"), "{mismatch}");
    std::mem::swap(&mut targets.output, &mut foreign.output);
    // A pending, unsubmitted command buffer must prevent re-initialization.
    let pending = targets.record(&mut xess, &device, &queue, first, false)?;
    assert!(xess.prepare([384, 216], 1.).is_err());
    queue.submit(pending);
    let cold = targets.pixels(&device, &queue);
    eprintln!("Cold XeSS readback validated");
    // A new mask alone must trigger device validation on a cached scene.
    targets.reactive = Some(mask(
        &ordinary,
        &standard_queue,
        targets.color.texture().size(),
        [0, 255],
    ));
    let mismatch = targets
        .record(&mut xess, &device, &queue, first, false)
        .unwrap_err();
    assert!(mismatch.contains("Invalid XeSS texture set"), "{mismatch}");
    targets.reactive = None;
    drop((foreign, ordinary, standard_queue));
    for phase in [1, 2, 3, 4, 5, 0] {
        assert_eq!(xess.prepare(output, 0.5)?, input);
        let jitter = xess.jitter(phase, 0.5);
        queue.submit(targets.record(&mut xess, &device, &queue, jitter, false)?);
    }
    let accumulated = targets.pixels(&device, &queue);
    queue.submit(targets.record(&mut xess, &device, &queue, first, true)?);
    let reset = targets.pixels(&device, &queue);
    let history_error = rgb_difference(&accumulated, &reset);
    let reset_error = rgb_difference(&cold, &reset);
    eprintln!(
        "Mean RGB difference from reset, accumulated {history_error:.4}, cold {reset_error:.4}"
    );
    assert!(history_error > 0.1, "no evidence of temporal accumulation");
    assert!(
        reset_error < 1. && reset_error < history_error,
        "reset retained stale history"
    );
    check_responsive_mask(
        &mut targets,
        &mut xess,
        &device,
        &queue,
        &accumulated,
        &reset,
    )?;

    // With 2x scaling, translating the grating one input pixel right and
    // supplying +1/width UV motion should move its reconstruction two pixels
    // right. Compare with the opposite motion, leaving all colors identical.
    if input[0] * 2 == output[0] {
        let second = xess.jitter(1, 0.5);
        let mut center = |shift, velocity| -> Result<Vec<u8>, String> {
            queue.submit(targets.record(&mut xess, &device, &queue, first, true)?);
            queue.submit(targets.record_translation(
                &mut xess,
                &device,
                &queue,
                second,
                false,
                [shift, velocity],
            )?);
            let pixels = targets.pixels(&device, &queue);
            let row = output[0] as usize * 4;
            let start = row / 4 + (shift * 2.) as usize * 4;
            Ok(pixels
                .chunks_exact(row)
                .flat_map(|line| &line[start..start + row / 2])
                .copied()
                .collect())
        };
        let stationary = center(0., 0.)?;
        let forward = rgb_difference(&stationary, &center(1., 1.)?);
        let reversed = rgb_difference(&stationary, &center(1., -1.)?);
        eprintln!("Mean RGB reprojection error, forward {forward:.4}, reversed {reversed:.4}");
        assert!(forward < reversed, "incorrect motion reprojection");
    }

    // Replace all views without changing resolution while the old set is
    // still in use. The first frame with new textures must restart history.
    queue.submit(targets.record(&mut xess, &device, &queue, first, false)?);
    drop(targets);
    let targets = Targets::new(&device, input, output);
    queue.submit(targets.record(&mut xess, &device, &queue, first, false)?);
    assert!(rgb_difference(&cold, &targets.pixels(&device, &queue)) < 1.);

    // Drop the host views while their last dispatch is outstanding, switch to
    // native AA, then release in flight and reacquire a fresh context.
    queue.submit(targets.record(&mut xess, &device, &queue, first, false)?);
    drop(targets);
    let resized = [384, 216];
    assert_eq!(xess.prepare(resized, 1.)?, resized);
    assert_eq!(xess.jitter_phases(1.), 8);
    let targets = Targets::new(&device, resized, resized);
    queue.submit(targets.record(&mut xess, &device, &queue, first, false)?);
    xess.release();
    assert!(xess.reactive_mask_grid().is_none());
    let native = targets.pixels(&device, &queue);
    eprintln!("Native AA and in-flight release validated");
    assert!(targets
        .record(&mut xess, &device, &queue, first, false)
        .is_err());
    let odd = [321, 181];
    let recommended = xess.prepare(odd, 0.67)?;
    assert!(xess.reactive_mask_grid() == Some(bfe_upscale::MaskGrid::Stable));
    assert_eq!(xess.prepare(odd, 0.67)?, recommended);
    let mut odd_targets = Targets::new(&device, recommended, odd);
    odd_targets.reactive = Some(mask(
        &device,
        &queue,
        odd_targets.color.texture().size(),
        [120, 0],
    ));
    queue.submit(odd_targets.record(&mut xess, &device, &queue, first, false)?);
    odd_targets.reactive = None;
    queue.submit(odd_targets.record(&mut xess, &device, &queue, first, false)?);
    odd_targets.pixels(&device, &queue);
    eprintln!("Odd-sized targets {recommended:?} -> {odd:?} validated");
    assert_eq!(xess.prepare(resized, 1.)?, resized);
    queue.submit(targets.record(&mut xess, &device, &queue, first, false)?);
    drop(xess);
    let recreated = targets.pixels(&device, &queue);
    assert!(rgb_difference(&native, &recreated) < 1.);
    if let Some(error) = pollster::block_on(validation.pop()) {
        return Err(error.to_string());
    }
    Ok(())
}
