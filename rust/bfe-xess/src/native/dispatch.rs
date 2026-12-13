//! wgpu-core 30 forbids mixing the wgpu and raw HAL encoding APIs on one
//! encoder. Record wgpu's state changes first and put the native commands
//! in the adjacent command buffer provided by the shared frame contract.

use super::sdk::{self, check, Image, Sdk};
use ash::vk;
use bfe_upscale::Frame;
use std::sync::Arc;
use wgpu::hal::vulkan as hal;
use wgpu::{TextureTransition, TextureUses, TextureView};

pub(super) struct Views([TextureView; 4]);

/// Mask changes are independent of scene history. The SDK needs a bound
/// input on every frame once enabled, even when there are no marked pixels.
#[derive(Default)]
pub(super) struct Masks {
    supplied: Option<TextureView>,
    neutral: Option<TextureView>,
}

impl Masks {
    fn input(&mut self, frame: &mut Frame<'_>) -> &TextureView {
        if let Some(view) = &self.supplied {
            return view;
        }
        let neutral = self.neutral.get_or_insert_with(|| {
            frame
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("XeSS neutral responsive mask"),
                    size: frame.color.texture().size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        // Native reads bypass wgpu initialization. Keep the clear in the
        // consuming submission even if a previous recording was discarded.
        clear(frame.encoder, neutral, "Clear XeSS neutral mask");
        neutral
    }
}

fn clear(encoder: &mut wgpu::CommandEncoder, view: &TextureView, label: &str) {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
}

fn image(
    view: &TextureView,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
) -> Result<Image, String> {
    let texture = view.texture();
    // SAFETY: the validated, full-sized views and textures are retained by
    // both the cache and the command buffer's completion callback. Release
    // each HAL guard separately before any wgpu encoding or submission.
    let raw_image = unsafe {
        texture
            .as_hal::<hal::Api>()
            .ok_or("XeSS input or output texture unavailable")?
            .raw_handle()
    };
    let raw_view = unsafe {
        view.as_hal::<hal::Api>()
            .ok_or("XeSS input or output view unavailable")?
            .raw_handle()
    };
    Ok(Image {
        image: raw_image,
        view: raw_view,
        range: vk::ImageSubresourceRange::default()
            .aspect_mask(aspect)
            .level_count(1)
            .layer_count(1),
        format,
        size: [texture.width(), texture.height()],
    })
}

fn transition(
    encoder: &mut wgpu::CommandEncoder,
    [color, motion, depth, output]: [&wgpu::Texture; 4],
    mask: Option<&wgpu::Texture>,
) {
    encoder.transition_resources(
        std::iter::empty(),
        [color, motion, depth]
            .into_iter()
            .chain(mask)
            .map(|texture| TextureTransition {
                texture,
                selector: None,
                state: TextureUses::RESOURCE,
            })
            .chain([TextureTransition {
                texture: output,
                selector: None,
                state: TextureUses::STORAGE_READ_WRITE,
            }]),
    );
}

pub(super) fn record(
    sdk: &Sdk,
    context: std::ptr::NonNull<std::ffi::c_void>,
    pending: &Arc<()>,
    cache: &mut Option<Arc<Views>>,
    masks: Option<&mut Masks>,
    mut frame: Frame<'_>,
) -> Result<(), String> {
    let textures = [frame.color, frame.motion, frame.depth, frame.output].map(TextureView::texture);
    let changed = cache
        .as_ref()
        .is_none_or(|v| v.0.each_ref().map(TextureView::texture) != textures);
    let supplied = masks.as_ref().and(frame.reactive).map(TextureView::texture);
    let mask_changed = masks
        .as_ref()
        .and_then(|m| m.supplied.as_ref())
        .map(TextureView::texture)
        != supplied;
    if changed || (mask_changed && supplied.is_some()) {
        // wgpu checks device ownership only at finish(), after the SDK
        // would already have received native handles. Validate each new
        // texture set once on a throwaway encoder, without submitting it.
        let scope = frame.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut probe = frame.device.create_command_encoder(&Default::default());
        transition(&mut probe, textures, supplied);
        drop(probe.finish());
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(format!("Invalid XeSS texture set ({error})"));
        }
    }
    // Frame::validate checks single-mip, single-layer 2D textures. Use
    // canonical views so the VkFormat and subresource description cannot
    // disagree with a caller-supplied reinterpretation or array view.
    let views = match cache.take() {
        Some(v) if !changed => v,
        _ => Arc::new(Views(textures.map(|t| t.create_view(&Default::default())))),
    };
    let mask = masks.map(|masks| {
        if mask_changed {
            masks.supplied = supplied.map(|t| t.create_view(&Default::default()));
        }
        masks.input(&mut frame)
    });
    let [color, velocity, depth, output] = &views.0;
    let rgba = vk::Format::R8G8B8A8_UNORM;
    let rgb = vk::ImageAspectFlags::COLOR;
    let params = sdk::Execute {
        color: image(color, rgba, rgb)?,
        velocity: image(velocity, vk::Format::R16G16_SFLOAT, rgb)?,
        depth: image(depth, vk::Format::D32_SFLOAT, vk::ImageAspectFlags::DEPTH)?,
        responsive_mask: mask
            .map(|view| image(view, vk::Format::R8_UNORM, rgb))
            .transpose()?
            .unwrap_or_default(),
        output: image(output, rgba, rgb)?,
        // Intel's projection offset is in input pixels, right and down,
        // matching Frame::jitter (the actual displacement of geometry).
        jitter: frame.jitter,
        exposure_scale: 1.,
        reset: u32::from(frame.reset || changed),
        input: frame.input_size(),
        ..Default::default()
    };

    if changed {
        // A raw Vulkan write does not update wgpu's initialization tracker.
        // Mark the new allocation initialized before its first native write
        // so that a later wgpu sample cannot clear the reconstructed frame.
        clear(frame.encoder, output, "Initialize XeSS output");
    }
    transition(frame.encoder, textures, mask.map(TextureView::texture));
    let mut native = frame
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Intel XeSS-SR"),
        });
    // SAFETY: only the fresh, dedicated HAL encoder is accessed in this
    // callback. Intel records commands without submitting or ending it.
    // The preceding wgpu transitions establish shader reads for inputs and
    // GENERAL with shader read/write access for output. Restore wgpu's depth
    // layout before giving it back. On failure discard this entire buffer.
    unsafe {
        let device = frame
            .device
            .as_hal::<hal::Api>()
            .ok_or("XeSS device lost")?;
        native.as_hal_mut::<hal::Api, _, _>(|encoder| {
            let cmd = encoder
                .ok_or("Cannot acquire XeSS command buffer")?
                .raw_handle();
            let device = device.raw_device();
            let wgpu_layout = vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL;
            let xess_layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
            let barrier = |from, to| {
                let depth = vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_READ)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ)
                    .old_layout(from)
                    .new_layout(to)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(params.depth.image)
                    .subresource_range(params.depth.range);
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[depth],
                );
            };
            barrier(wgpu_layout, xess_layout);
            check(
                "xessVKExecute",
                (sdk.execute)(context.as_ptr(), cmd, &params),
            )?;
            barrier(xess_layout, wgpu_layout);
            Ok::<_, String>(())
        })?;
    }
    let commands = native.finish();
    // These VkImageViews bypass wgpu's normal view lifetime tracking. Hold
    // this exact set through execution, including if the host replaces its
    // targets without resizing, or drops them before queue submission.
    let keep_alive = (views.clone(), mask.cloned(), pending.clone());
    commands.on_submitted_work_done(move || drop(keep_alive));
    *frame.native = Some(commands);
    *cache = Some(views);
    Ok(())
}
