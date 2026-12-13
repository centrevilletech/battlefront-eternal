mod device;
mod dispatch;
mod sdk;

pub use device::{
    device_extensions, instance, replacement_instance, request_device,
    request_device_with_extensions,
};

use crate::config::{Config, Resolutions};
use bfe_upscale::{Frame, Upscaler};
use sdk::{check, Sdk};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::Arc;
use wgpu::hal::vulkan as hal;
use wgpu::{Adapter, Device, PollType, Queue};

/// One view's XeSS-SR history. Create, use and release it on the renderer
/// thread. Submit the caller's encoder and `Frame::native` together, in that
/// order, before reconfiguring or dropping the upscaler.
pub struct XeSS {
    device: Device,
    queue: Queue,
    sdk: Rc<Sdk>,
    context: Option<NonNull<c_void>>,
    active: Option<Active>,
    pending: Arc<()>,
}

struct Active {
    config: Config,
    scale: f32,
    min_height: u32,
    views: Option<Arc<dispatch::Views>>,
    masks: Option<dispatch::Masks>,
}

impl XeSS {
    /// Check Vulkan device provenance and Intel's context/driver support.
    /// No resolution-dependent history is allocated until `prepare`.
    pub fn new(adapter: &Adapter, device: &Device, queue: &Queue) -> Result<Self, String> {
        device::verify_device(adapter, device, queue)?;
        let mut result = Self {
            device: device.clone(),
            queue: queue.clone(),
            sdk: Sdk::load()?,
            context: None,
            active: None,
            pending: Arc::new(()),
        };
        result.ensure_context()?;
        Ok(result)
    }

    fn ensure_context(&mut self) -> Result<sdk::Context, String> {
        if let Some(context) = self.context {
            return Ok(context.as_ptr());
        }
        // SAFETY: device::verify_device established that the live device was
        // created from this Vulkan instance with Intel's required features.
        let device = unsafe { self.device.as_hal::<hal::Api>() }.ok_or("XeSS device lost")?;
        let mut handle = ptr::null_mut();
        check("xessVKCreateContext", unsafe {
            (self.sdk.create)(
                device.shared_instance().raw_instance().handle(),
                device.raw_physical_device(),
                device.raw_device().handle(),
                &mut handle,
            )
        })?;
        self.context = Some(NonNull::new(handle).ok_or("XeSS returned a null context")?);
        // SAFETY: context creation succeeded on this thread.
        let status = unsafe { (self.sdk.optimal_driver)(handle) };
        if let Err(error) = check("xessIsOptimalDriver", status) {
            self.release();
            return Err(error);
        }
        Ok(handle)
    }

    fn wait(&self) -> Result<(), String> {
        // Each raw command buffer holds a token until it is discarded or its
        // submission completes. Polling alone cannot cover unsubmitted work.
        if Arc::strong_count(&self.pending) > 1 {
            self.device
                .poll(PollType::wait_indefinitely())
                .map_err(|e| format!("Waiting for XeSS work failed ({e})"))?;
            if Arc::strong_count(&self.pending) > 1 {
                return Err("Submit the previous XeSS commands before reconfiguration".into());
            }
        }
        Ok(())
    }

    fn destroy(&mut self) -> Result<(), String> {
        self.wait()?;
        self.active = None;
        if let Some(context) = self.context.take() {
            // SAFETY: no recorded or submitted XeSS work remains. This is the
            // unique owner, on the same thread, with the DLL and device live.
            check("xessDestroyContext", unsafe {
                (self.sdk.destroy)(context.as_ptr())
            })?;
        }
        Ok(())
    }
}

impl Upscaler for XeSS {
    fn prepare(&mut self, output: [u32; 2], scale: f32) -> Result<[u32; 2], String> {
        self.prepare_adaptive(output, scale, 0)
    }

    fn prepare_adaptive(
        &mut self,
        output: [u32; 2],
        scale: f32,
        min_height: u32,
    ) -> Result<[u32; 2], String> {
        if let Some(active) = &self.active {
            if active.scale == scale
                && active.min_height == min_height
                && active.config.output == output
            {
                return Ok(active.config.input);
            }
        }
        let context = self.ensure_context()?;
        let limit = self.device.limits().max_texture_dimension_2d;
        let config = Config::select(output, scale, min_height, limit, |quality| {
            let mut sizes = Resolutions::default();
            // SAFETY: all out parameters are distinct, live xess_2d_t values.
            let status = unsafe {
                (self.sdk.resolutions)(
                    context,
                    &output,
                    quality,
                    &mut sizes.optimal,
                    &mut sizes.min,
                    &mut sizes.max,
                )
            };
            // INVALID_ARGUMENT, NOT_IMPLEMENTED or UNSUPPORTED: older
            // runtimes can lack a preset. Other failures affect the query.
            if matches!(status, -4 | -7 | -10) {
                return Ok(None);
            }
            check("xessGetOptimalInputResolution", status)?;
            Ok(Some(sizes))
        })?;
        if let Some(active) = &mut self.active {
            if active.config == config {
                active.scale = scale;
                active.min_height = min_height;
                return Ok(config.input);
            }
        }
        self.wait()?;
        self.active = None;
        // SAFETY: no pending command buffer references the context's old
        // resources. Initialization and velocity setup are synchronous and
        // run on the owner thread, including any retry without the mask.
        let responsive = sdk::init_with_optional_mask(output, config.quality, |params| unsafe {
            (self.sdk.init)(context, params)
        })?;
        let [x, y] = config.velocity_scale();
        check("xessSetVelocityScale", unsafe {
            (self.sdk.velocity_scale)(context, x, y)
        })?;
        self.active = Some(Active {
            config,
            scale,
            min_height,
            views: None,
            masks: responsive.then(dispatch::Masks::default),
        });
        Ok(config.input)
    }

    fn render(&mut self, frame: Frame<'_>) -> Result<(), String> {
        frame.validate()?;
        if frame.device != &self.device || frame.queue != &self.queue {
            return Err("XeSS frame belongs to another device or queue".into());
        }
        let Some((context, active)) = self.context.zip(self.active.as_mut()) else {
            return Err("Prepare XeSS before rendering".into());
        };
        if frame.input_size() != active.config.input || frame.output_size() != active.config.output
        {
            return Err(format!(
                "XeSS frame does not match prepared sizes {:?}",
                active.config
            ));
        }
        dispatch::record(
            &self.sdk,
            context,
            &self.pending,
            &mut active.views,
            active.masks.as_mut(),
            frame,
        )
    }

    fn reactive_mask_grid(&self) -> Option<bfe_upscale::MaskGrid> {
        self.active
            .as_ref()
            .and_then(|a| a.masks.as_ref().map(|_| bfe_upscale::MaskGrid::Stable))
    }

    fn release(&mut self) {
        if let Err(error) = self.destroy() {
            eprintln!("XeSS release failed ({error})");
        }
    }

    fn jitter_phases(&self, scale: f32) -> u32 {
        self.active.as_ref().map_or_else(
            || (8. / (scale * scale)).ceil().clamp(8., 128.) as u32,
            |active| active.config.jitter_phases(),
        )
    }
}

impl Drop for XeSS {
    fn drop(&mut self) {
        self.release();
        if self.context.is_some() {
            // A caller retained unsubmitted native commands or waiting failed.
            // Destroying their context or unloading the DLL would invalidate
            // those commands. Preserve the owners in this exceptional case.
            std::mem::forget(self.sdk.clone());
            std::mem::forget(self.device.clone());
        }
    }
}
