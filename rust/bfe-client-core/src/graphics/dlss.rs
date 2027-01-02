//! Optional NGX Super Resolution on the same Vulkan device as the world pass.
//! The client gates this module and dlss_wgpu together behind the dlss feature.
mod adaptive;

use bfe_upscale::{Frame, Upscaler};
use dlss_wgpu::{
    super_resolution::{
        DlssSuperResolution, DlssSuperResolutionExposure, DlssSuperResolutionRenderParameters,
    },
    DlssFeatureFlags, DlssPerfQualityMode as Quality, DlssSdk,
};
use std::sync::{Arc, Mutex};
use wgpu::{
    Adapter, Backend, Backends, CommandBuffer, CommandEncoder, Device, DeviceDescriptor, Instance,
    InstanceDescriptor, Queue, TextureView,
};

// Stable NGX custom-engine project GUID, shared by discovery and initialization.
const PROJECT_ID: &str = "ba42b6de-a502-4ca7-964a-137ade977a8a";

pub(super) type Support = dlss_wgpu::FeatureSupport;

pub(super) fn instance(desc: &InstanceDescriptor) -> Result<(Instance, Support), String> {
    if !desc.backends.contains(Backends::VULKAN) {
        return Err("DLSS requires Vulkan".into());
    }
    let mut support = Support::default();
    let instance = dlss_wgpu::create_instance(
        PROJECT_ID.parse().expect("valid project GUID"),
        desc,
        &mut support,
    )
    .map_err(|e| format!("DLSS instance extensions: {e}"))?;
    Ok((instance, support))
}

pub(super) fn request_device(
    adapter: &Adapter,
    desc: &DeviceDescriptor<'_>,
    mut support: Support,
) -> Result<(Device, Queue), String> {
    let info = adapter.get_info();
    if info.backend != Backend::Vulkan
        || info.vendor != 0x10de
        || !support.super_resolution_supported
    {
        return Err(format!(
            "NGX Super Resolution not supported on {}",
            info.name
        ));
    }
    let pair = dlss_wgpu::request_device(
        PROJECT_ID.parse().expect("valid project GUID"),
        adapter,
        desc,
        &mut support,
        Some(desc.required_limits.clone()),
    )
    .map_err(|e| format!("DLSS device extensions: {e}"))?;
    if !support.super_resolution_supported {
        return Err("required DLSS extensions unavailable".into());
    }
    Ok(pair)
}

/// Initialize NGX only on the device that will actually draw the world.
pub(super) fn open(adapter: &Adapter, device: &Device, queue: &Queue) -> Result<Dlss, String> {
    let project = PROJECT_ID.parse().expect("valid project GUID");
    let sdk = DlssSdk::new(project, device.clone()).map_err(|e| e.to_string())?;
    Ok(Dlss {
        active: None,
        sdk: Some(sdk),
        adapter: adapter.clone(),
        device: device.clone(),
        queue: queue.clone(),
    })
}

pub(super) struct Dlss {
    active: Option<Session>,
    sdk: Option<Arc<Mutex<DlssSdk>>>,
    adapter: Adapter,
    device: Device,
    queue: Queue,
}

struct Session {
    feature: DlssSuperResolution,
    quality: Quality,
    input: [u32; 2],
    frame: u32,
    last_views: Option<([TextureView; 4], Option<TextureView>)>,
}

// Choose the closest nominal preset. Its exact input size is always queried
// from NGX, including on displays whose dimensions need rounding.
fn quality(scale: f32) -> Result<Quality, String> {
    if !(scale > 0. && scale <= 1.) {
        return Err("DLSS requires a render scale in (0, 1]".into());
    }
    Ok(if scale == 1. {
        Quality::Dlaa
    } else if scale >= (2. / 3. + 0.58) / 2. {
        Quality::Quality
    } else if scale >= (0.58 + 0.5) / 2. {
        Quality::Balanced
    } else if scale >= (0.5 + 1. / 3.) / 2. {
        Quality::Performance
    } else {
        Quality::UltraPerformance
    })
}

// dlss_wgpu 6 reports some driver errors from its destructors by panicking.
// Retire feature and SDK separately so a failed release cannot unwind out of
// renderer fallback, or trigger a second panic when the application exits.
fn retire<T>(native: Option<T>, name: &str) -> bool {
    let Some(native) = native else { return true };
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(native))).is_err() {
        eprintln!("graphics: driver failed during DLSS {name} shutdown");
        return false;
    }
    true
}

impl Drop for Dlss {
    fn drop(&mut self) {
        self.release();
        retire(self.sdk.take(), "SDK");
    }
}

impl Upscaler for Dlss {
    /// Configure before rendering the world. Reuse temporal state for every
    /// frame at the same preset and presentation extent.
    fn prepare(&mut self, output: [u32; 2], scale: f32) -> Result<[u32; 2], String> {
        self.prepare_adaptive(output, scale, 0)
    }

    fn prepare_adaptive(
        &mut self,
        output: [u32; 2],
        scale: f32,
        min_height: u32,
    ) -> Result<[u32; 2], String> {
        let quality = quality(scale)?;
        if let Some(session) = &mut self.active {
            if session.quality == quality && session.feature.upscaled_resolution() == output {
                return session.configure(scale, min_height);
            }
        }
        let limit = self.device.limits().max_texture_dimension_2d;
        if output[0] < 64 || output[1] < 32 || output.iter().any(|&v| v > limit) {
            return Err(format!("Unsupported DLSS output size {output:?}"));
        }
        // Dropping the old feature waits for its outstanding work. The SDK
        // and original Vulkan device stay alive through the replacement.
        self.release();
        let sdk = self
            .sdk
            .as_ref()
            .ok_or("DLSS no longer available after shutdown error")?;
        let feature = DlssSuperResolution::new(
            output,
            quality,
            DlssFeatureFlags::LowResolutionMotionVectors | DlssFeatureFlags::AutoExposure,
            Arc::clone(sdk),
            &self.device,
            &self.queue,
        )
        .map_err(|e| format!("DLSS {quality:?} at {output:?}: {e}"))?;
        let session = self.active.insert(Session {
            feature,
            quality,
            input: [0; 2],
            frame: 0,
            last_views: None,
        });
        session.configure(scale, min_height)
    }

    fn release(&mut self) {
        if !retire(self.active.take(), "session") {
            // The feature is no longer safe to reinitialize on this SDK.
            retire(self.sdk.take(), "SDK");
        }
    }

    // NGX provides a sampling offset. The common API uses the displacement
    // of geometry in the raster, which is its negative.
    fn jitter(&self, _: usize, _: f32) -> [f32; 2] {
        self.active
            .as_ref()
            .map_or([0.; 2], |session| session.jitter().map(|v| -v))
    }

    fn mip_bias(&self, _: f32) -> f32 {
        self.active.as_ref().map_or(0., |session| {
            session.feature.suggested_mip_bias(session.input)
        })
    }

    fn reactive_mask_grid(&self) -> Option<bfe_upscale::MaskGrid> {
        Some(bfe_upscale::MaskGrid::Raster)
    }

    fn render(&mut self, frame: Frame<'_>) -> Result<(), String> {
        frame.validate()?;
        let session = self.active.as_mut().ok_or("DLSS was not prepared")?;
        if frame.input_size() != session.input
            || frame.output_size() != session.feature.upscaled_resolution()
            || frame.device != &self.device
            || frame.queue != &self.queue
        {
            return Err("DLSS frame does not match the prepared session".into());
        }
        *frame.native = Some(session.encode(
            &self.adapter,
            frame.encoder,
            [frame.color, frame.depth, frame.motion, frame.output],
            frame.reactive,
            frame.reset,
        )?);
        Ok(())
    }
}

impl Session {
    fn configure(&mut self, scale: f32, minimum: u32) -> Result<[u32; 2], String> {
        let optimal = self.feature.render_resolution();
        self.input = adaptive::input(
            self.feature.upscaled_resolution(),
            scale,
            minimum,
            optimal,
            self.feature.render_resolution_range(),
        )
        .ok_or_else(|| {
            format!(
                "DLSS {:?} recommends {optimal:?}, minimum height {minimum}",
                self.quality
            )
        })?;
        Ok(self.input)
    }

    fn jitter(&self) -> [f32; 2] {
        self.feature.suggested_jitter(self.frame, self.input)
    }

    fn encode(
        &mut self,
        adapter: &Adapter,
        encoder: &mut CommandEncoder,
        [color, depth, motion, output]: [&TextureView; 4],
        bias: Option<&TextureView>,
        reset: bool,
    ) -> Result<CommandBuffer, String> {
        let input = self.input;
        let new_output = self
            .last_views
            .as_ref()
            .is_none_or(|(views, _)| views[3].texture() != output.texture());
        if new_output {
            // NGX writes through Vulkan directly. Mark the allocation initialized
            // in wgpu so its first sampled read cannot clear the reconstructed frame.
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Initialize DLSS output"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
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
        let params = DlssSuperResolutionRenderParameters {
            color,
            depth,
            motion_vectors: motion,
            dlss_output: output,
            reset: reset || new_output,
            jitter_offset: self.jitter(),
            exposure: DlssSuperResolutionExposure::Automatic,
            bias,
            // Without this the wrapper passes the maximum dynamic extent,
            // which can exceed the size of the allocated input textures.
            partial_texture_size: Some(input),
            // The renderer exports current minus previous UV. NGX reprojects
            // from current to previous in input pixels.
            motion_vector_scale: Some(input.map(|v| -(v as f32))),
        };
        let commands = self
            .feature
            .render(params, encoder, adapter)
            .map_err(|e| format!("DLSS evaluation: {e}"))?;
        self.frame = self.frame.wrapping_add(1);
        // The wrapper records raw VkImageViews, outside wgpu's view lifetime
        // tracking. Keep them until their last dispatch completes, including
        // when a camera replaces its targets without changing resolution.
        let views = [color, depth, motion, output];
        if self
            .last_views
            .as_ref()
            .is_none_or(|(last, mask)| last.each_ref() != views || mask.as_ref() != bias)
        {
            let next = (views.map(Clone::clone), bias.cloned());
            if let Some(old) = self.last_views.replace(next) {
                commands.on_submitted_work_done(move || drop(old));
            }
        }
        Ok(commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(panic = "unwind")]
    fn failing_native_teardown_does_not_escape_fallback() {
        struct Broken;
        impl Drop for Broken {
            fn drop(&mut self) {
                panic!("simulated device loss");
            }
        }
        assert!(!retire(Some(Broken), "test"));
        assert!(retire::<Broken>(None, "test"));
    }

    #[test]
    fn render_scale_selects_the_nearest_supported_preset() {
        for (scale, mode) in [
            (0.33, Quality::UltraPerformance),
            (0.5, Quality::Performance),
            (0.6, Quality::Balanced),
            (0.67, Quality::Quality),
            (0.95, Quality::Quality),
            (1., Quality::Dlaa),
        ] {
            assert_eq!(quality(scale).unwrap(), mode);
        }
        for scale in [-1., 0., 1.05, f32::NAN] {
            assert!(quality(scale).is_err());
        }
    }
}
