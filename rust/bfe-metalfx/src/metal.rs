mod scaler;

use crate::params;
use bfe_upscale::{Frame, Upscaler};
use objc2::{
    rc::{autoreleasepool, Retained},
    runtime::ProtocolObject,
};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandQueue, MTLDevice, MTLHazardTrackingMode, MTLPixelFormat,
    MTLResource, MTLStorageMode, MTLTexture, MTLTextureType, MTLTextureUsage,
};
use scaler::{Framework, Scaler};
use std::{
    ptr,
    sync::{Arc, OnceLock},
};
use wgpu::{hal::api::Metal, TextureTransition, TextureUses};

type Device = ProtocolObject<dyn MTLDevice>;
type Queue = ProtocolObject<dyn MTLCommandQueue>;
type CommandBuffer = ProtocolObject<dyn MTLCommandBuffer>;
type Texture = ProtocolObject<dyn MTLTexture>;

/// One temporal history on the Metal device and queue opened by wgpu.
pub struct MetalFx {
    session: Option<Session>,
    framework: Framework,
    device: wgpu::Device,
    queue: wgpu::Queue,
    metal: Retained<Device>,
    metal_queue: Retained<Queue>,
    failure: Arc<OnceLock<String>>,
}

struct Session {
    input: [u32; 2],
    output: [u32; 2],
    scaler: Scaler,
    bindings: Option<Bindings>,
    neutral_mask: Option<wgpu::TextureView>,
    reset: bool,
}

/// Reuse both sRGB views while the source allocations are stable. Depth,
/// motion and the optional mask retain their original storage and format.
struct Bindings {
    source: [wgpu::Texture; 4],
    metal: [Retained<Texture>; 4],
    reactive: Option<(wgpu::Texture, Retained<Texture>)>,
}

impl MetalFx {
    /// Probe the actual Metal device. Call `prepare` to confirm the requested
    /// configuration before offering it to the player.
    pub fn new(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Self, String> {
        autoreleasepool(|_| {
            // SAFETY: borrow wgpu's objects only to inspect or retain them.
            // wgpu remains responsible for queue submission and destruction.
            let (metal, metal_queue) = unsafe {
                let adapter = adapter
                    .as_hal::<Metal>()
                    .ok_or("MetalFX requires a Metal adapter")?;
                let device = device
                    .as_hal::<Metal>()
                    .ok_or("MetalFX requires a Metal device")?;
                let queue = queue
                    .as_hal::<Metal>()
                    .ok_or("MetalFX requires a Metal queue")?;
                let raw = device.raw_device();
                if !ptr::eq(adapter.raw_device(), &**raw)
                    || !ptr::eq(&*queue.as_raw().device(), &**raw)
                {
                    return Err("MetalFX adapter, device and queue refer to different GPUs".into());
                }
                (raw.clone(), queue.as_raw().into())
            };
            let framework = Framework::load(&metal)?;
            Ok(Self {
                session: None,
                framework,
                device: device.clone(),
                queue: queue.clone(),
                metal,
                metal_queue,
                failure: Arc::default(),
            })
        })
    }

    fn check_gpu(&self) -> Result<(), String> {
        // A failed asynchronous dispatch disables further use of its history.
        match self.failure.get() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn encode(&mut self, frame: Frame<'_>) -> Result<(), String> {
        self.check_gpu()?;
        frame.validate()?;
        if *frame.device != self.device || *frame.queue != self.queue {
            return Err("MetalFX frame belongs to another device or queue".into());
        }
        let session = self.session.as_mut().ok_or("MetalFX was not prepared")?;
        if frame.input_size() != session.input || frame.output_size() != session.output {
            return Err(format!(
                "MetalFX expected {:?} -> {:?}, received {:?} -> {:?}",
                session.input,
                session.output,
                frame.input_size(),
                frame.output_size()
            ));
        }
        let textures = [frame.color, frame.depth, frame.motion, frame.output].map(|v| v.texture());
        // The scaler configuration owns the history. Keep it across changes
        // in mask availability and always bind an actual texture when enabled.
        // Zero requests ordinary temporal accumulation on every pixel.
        let reactive = match (session.scaler.mask_usage, frame.reactive) {
            (None, _) => None,
            (Some(_), Some(view)) => Some(view.texture()),
            (Some(_), None) => {
                let view = session.neutral_mask.get_or_insert_with(|| {
                    let view = neutral_mask(frame.device, session.input);
                    clear(frame.encoder, &view, "Initialize MetalFX neutral mask");
                    view
                });
                Some(view.texture())
            }
        };
        let new_output = session
            .bindings
            .as_ref()
            .is_none_or(|old| old.source[3] != *textures[3]);
        let bindings = match session.bindings {
            Some(ref b)
                if b.source.each_ref() == textures
                    && b.reactive.as_ref().map(|(source, _)| source) == reactive =>
            {
                // A wgpu handle can be destroyed explicitly even while the cached
                // view owns its Metal allocation. Never reuse such a binding.
                if textures.into_iter().chain(reactive).any(|texture| {
                    // SAFETY: this only tests liveness and immediately drops the guard.
                    unsafe { texture.as_hal::<Metal>().is_none() }
                }) {
                    return Err("MetalFX cached texture was destroyed".into());
                }
                b
            }
            _ => session.bindings.insert(Bindings::new(
                &self.metal,
                &session.scaler,
                textures,
                reactive,
            )?),
        };

        // wgpu-core 30 forbids mixing normal and as_hal_mut recording on a
        // single encoder. Use a fresh wgpu encoder solely for MetalFX and
        // leave both submission and presentation to the caller.
        let mut native = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("MetalFX temporal upscaling"),
            });
        // SAFETY: only the callback touches this encoder here. Nothing ends
        // or commits the underlying buffer, and all Metal resources are on
        // this queue's device. Tracked hazards order the scene writes, this
        // dispatch and subsequent sampling in queue order.
        unsafe {
            native.as_hal_mut::<Metal, _, _>(|encoder| -> Result<(), String> {
                let buffer = encoder
                    .and_then(|e| e.raw_command_buffer())
                    .ok_or("MetalFX could not open a Metal command buffer")?;
                if !ptr::eq(&*buffer.commandQueue(), &*self.metal_queue)
                    || !buffer.retainedReferences()
                {
                    return Err("MetalFX requires wgpu's retaining Metal command queue".into());
                }
                session.scaler.encode(
                    buffer,
                    bindings,
                    frame.jitter,
                    frame.reset || session.reset,
                    Arc::clone(&self.failure),
                );
                Ok(())
            })?;
        }
        // Native writes bypass wgpu's initialization tracker. Register a
        // store *before* the dispatch, or the first consumer might zero the
        // finished image. Only fresh targets need this pass.
        if new_output {
            clear(frame.encoder, frame.output, "Initialize MetalFX output");
        }
        // Keep all textures in wgpu's submission tracker and describe
        // the state in which the raw buffer will leave them.
        frame.encoder.transition_resources(
            std::iter::empty(),
            textures
                .into_iter()
                .chain(reactive)
                .enumerate()
                .map(|(index, texture)| TextureTransition {
                    texture,
                    selector: None,
                    state: if index == 3 {
                        TextureUses::STORAGE_WRITE_ONLY
                    } else {
                        TextureUses::RESOURCE
                    },
                }),
        );
        *frame.native = Some(native.finish());
        session.reset = false;
        Ok(())
    }
}

impl Upscaler for MetalFx {
    fn prepare(&mut self, output: [u32; 2], scale: f32) -> Result<[u32; 2], String> {
        self.check_gpu()?;
        let limit = self.device.limits().max_texture_dimension_2d;
        let input = self.framework.scales.input(output, scale, limit)?;
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.input == input && session.output == output)
        {
            return Ok(input);
        }
        self.session = None;
        let scaler = autoreleasepool(|_| self.framework.create(&self.metal, input, output))?;
        self.session = Some(Session {
            input,
            output,
            scaler,
            bindings: None,
            neutral_mask: None,
            reset: true,
        });
        Ok(input)
    }

    fn reactive_mask_grid(&self) -> Option<bfe_upscale::MaskGrid> {
        self.session
            .as_ref()
            .and_then(|s| s.scaler.mask_usage.map(|_| bfe_upscale::MaskGrid::Raster))
    }

    fn render(&mut self, frame: Frame<'_>) -> Result<(), String> {
        let result = autoreleasepool(|_| self.encode(frame));
        if result.is_err() {
            // No native commands were handed off. The next valid frame must
            // not reproject into a skipped frame or assume a target was initialized.
            if let Some(session) = &mut self.session {
                session.reset = true;
                session.bindings = None;
                session.neutral_mask = None;
            }
        }
        result
    }

    fn release(&mut self) {
        self.session = None;
    }

    fn mip_bias(&self, scale: f32) -> f32 {
        params::mip_bias(scale)
    }
}

fn neutral_mask(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("MetalFX neutral reactive mask"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn clear(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, label: &str) {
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

impl Bindings {
    fn new(
        device: &Device,
        scaler: &Scaler,
        textures: [&wgpu::Texture; 4],
        reactive: Option<&wgpu::Texture>,
    ) -> Result<Self, String> {
        let required = |i: usize, name, format| {
            bind_texture(device, textures[i], name, format, scaler.usage[i])
        };
        let reactive = match (reactive, scaler.mask_usage) {
            (Some(source), Some(usage)) => Some((
                source.clone(),
                bind_texture(
                    device,
                    source,
                    "reactive mask",
                    MTLPixelFormat::R8Unorm,
                    usage,
                )?,
            )),
            (None, None) => None,
            _ => return Err("MetalFX reactive mask and scaler configuration differ".into()),
        };
        Ok(Self {
            source: textures.map(Clone::clone),
            metal: [
                required(0, "color", scaler.format)?,
                required(1, "depth", MTLPixelFormat::Depth32Float)?,
                required(2, "motion", MTLPixelFormat::RG16Float)?,
                required(3, "output", scaler.format)?,
            ],
            reactive,
        })
    }
}

fn bind_texture(
    device: &Device,
    texture: &wgpu::Texture,
    name: &str,
    format: MTLPixelFormat,
    usage: MTLTextureUsage,
) -> Result<Retained<Texture>, String> {
    // SAFETY: take an owned Metal reference before releasing the HAL
    // guard. Never hold multiple destruction locks or call back into
    // wgpu while a guard is live. This also rejects destroyed textures.
    let source: Retained<Texture> = unsafe { texture.as_hal::<Metal>() }
        .ok_or_else(|| format!("MetalFX {name} has no live Metal texture"))?
        .raw_handle()
        .into();
    if !ptr::eq(&*source.device(), device)
        || source.textureType() != MTLTextureType::Type2D
        || source.hazardTrackingMode() != MTLHazardTrackingMode::Tracked
        || source.storageMode() != MTLStorageMode::Private
    {
        return Err(format!(
            "MetalFX {name} must be a tracked private 2D texture on the same GPU"
        ));
    }
    if !source.usage().contains(usage) {
        return Err(format!(
            "MetalFX {name} requires Metal usage {usage:?}, found {:?}",
            source.usage()
        ));
    }
    if source.pixelFormat() == format {
        return Ok(source);
    }
    if format != MTLPixelFormat::RGBA8Unorm_sRGB
        || source.pixelFormat() != MTLPixelFormat::RGBA8Unorm
    {
        return Err(format!("MetalFX {name} has an unexpected pixel format"));
    }
    // An sRGB-only reinterpretation shares the same storage and does
    // not require MTLTextureUsagePixelFormatView.
    source
        .newTextureViewWithPixelFormat(format)
        .ok_or_else(|| format!("MetalFX could not create the {name} sRGB view"))
}
