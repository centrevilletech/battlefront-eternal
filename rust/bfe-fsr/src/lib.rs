//! AMD FidelityFX Super Resolution 3.1.4 for one desktop view.
//!
//! The temporal passes and their host scheduling come from the Rust and WGSL
//! port of AMD's SDK 1.1.4 in `sp-fidelity`. This adapter owns the working set,
//! translates the engine's conventions and records into the world encoder.
#![forbid(unsafe_code)]

mod host;
mod resources;
mod session;
mod shaders;

use bfe_upscale::{Frame, Upscaler};
use session::Session;
use sp_fidelity::fsr3upscaler::ffx_fsr3_upscaler_get_jitter_phase_count;
use shaders::Programs;
use wgpu::{Adapter, BufferAddress, Device, DeviceDescriptor, ErrorFilter, Features, Limits, Queue};

// The shading-change pyramid binds six writable mip levels. WebGPU's
// default limit is four, even on a device capable of binding more.
const STORAGE_TEXTURES: u32 = 6;

/// Request the extra capabilities FSR needs before creating the desktop
/// device. On failure the descriptor is unchanged and can still be used by
/// the other renderers.
pub fn configure_device(adapter: &Adapter, desc: &mut DeviceDescriptor<'_>) -> Result<(), String> {
    check_adapter(adapter)?;
    if supports_narrow_storage(adapter) {
        desc.required_features |= Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    }
    let limit = &mut desc.required_limits.max_storage_textures_per_shader_stage;
    *limit = (*limit).max(STORAGE_TEXTURES);
    Ok(())
}

fn supports_narrow_storage(adapter: &Adapter) -> bool {
    use wgpu::{TextureFormat as T, TextureFormatFeatureFlags as Flags, TextureUsages as Usage};
    adapter
        .features()
        .contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        && [T::R8Unorm, T::R16Float, T::Rg16Float]
            .into_iter()
            .all(|format| {
                let caps = adapter.get_texture_format_features(format);
                caps.allowed_usages.contains(
                    Usage::STORAGE_BINDING | Usage::TEXTURE_BINDING | Usage::RENDER_ATTACHMENT,
                ) && caps
                    .flags
                    .contains(Flags::FILTERABLE | Flags::STORAGE_WRITE_ONLY)
                    && (format != T::Rg16Float || caps.flags.contains(Flags::STORAGE_READ_ONLY))
            })
}

fn check_adapter(adapter: &Adapter) -> Result<(), String> {
    if !matches!(
        adapter.get_info().backend,
        wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12
    ) || !adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
    {
        return Err("FSR requires a native compute-capable graphics backend".into());
    }
    check_capabilities(&adapter.limits())?;
    use wgpu::{TextureFormat as T, TextureFormatFeatureFlags as Flags, TextureUsages as Usage};
    let write = Flags::STORAGE_WRITE_ONLY;
    let sampled = Usage::TEXTURE_BINDING;
    let storage = sampled | Usage::STORAGE_BINDING;
    let target = sampled | Usage::RENDER_ATTACHMENT;
    for (format, usage, flags) in [
        (T::Rgba8Unorm, storage | target, write | Flags::FILTERABLE),
        (
            T::Rgba16Float,
            storage | target,
            write | Flags::STORAGE_READ_ONLY | Flags::FILTERABLE,
        ),
        (
            T::R32Float,
            storage | Usage::COPY_DST,
            write | Flags::STORAGE_READ_WRITE,
        ),
        // The SDK's default unit exposure is an unfiltered 1x1 RG32F.
        (T::Rg32Float, sampled, Flags::empty()),
        (T::Depth32Float, target, Flags::empty()),
        (T::Rg16Float, target, Flags::empty()),
        (T::R8Unorm, sampled, Flags::FILTERABLE),
    ] {
        let caps = adapter.get_texture_format_features(format);
        if !caps.allowed_usages.contains(usage) || !caps.flags.contains(flags) {
            return Err(format!(
                "FSR requires {format:?} with {usage:?} and {flags:?}"
            ));
        }
    }
    Ok(())
}

fn check_capabilities(limits: &Limits) -> Result<(), String> {
    if limits.max_storage_textures_per_shader_stage < STORAGE_TEXTURES {
        return Err(format!(
            "FSR requires {STORAGE_TEXTURES} storage textures per shader stage"
        ));
    }
    if limits.max_compute_invocations_per_workgroup < 256
        || limits.max_compute_workgroup_size_x < 256
        || limits.max_compute_workgroup_size_y < 16
        || limits.max_compute_workgroup_storage_size < 4 * 1024 + 16
    {
        return Err("FSR needs 256-thread compute workgroups for its downsampler".into());
    }
    // The SDK's WGSL bindings use separate ranges for SRVs, UAVs,
    // constants and samplers. The highest occupied slot is sampler 193.
    if limits.max_bindings_per_bind_group < 194
        || limits.max_bind_groups < 1
        || limits.max_sampled_textures_per_shader_stage < 8
        || limits.max_samplers_per_shader_stage < 1
        || limits.max_storage_buffers_per_shader_stage < 1
        || limits.max_uniform_buffers_per_shader_stage < 2
        || limits.max_uniform_buffer_binding_size < resources::CB_SIZE[0]
    {
        return Err("Insufficient shader bindings for FSR".into());
    }
    Ok(())
}

// On native wgpu these scopes resolve synchronously and do not fence the GPU.
// Catch failures while creating objects, before recording them would invalidate
// the frame's command encoder. Always pop every scope, including on SDK errors.
fn checked<T>(device: &Device, make: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let internal = device.push_error_scope(ErrorFilter::Internal);
    let memory = device.push_error_scope(ErrorFilter::OutOfMemory);
    let result = make();
    let errors = [memory, internal, validation].map(|scope| pollster::block_on(scope.pop()));
    if let Some(error) = errors.into_iter().flatten().next() {
        return Err(format!("FSR GPU resource creation failed: {error}"));
    }
    result
}

/// Per-view FSR state. Keep it across frames and use a separate instance
/// for each independent camera.
pub struct Fsr {
    device: Device,
    queue: Queue,
    narrow: bool,
    programs: Option<Programs>,
    sharpness: f32,
    session: Option<Session>,
}

impl Fsr {
    /// Probe the actual adapter and enabled device limits. Shader creation
    /// and GPU allocations are deferred until [`Upscaler::prepare`].
    pub fn new(adapter: &Adapter, device: &Device, queue: &Queue) -> Result<Self, String> {
        check_adapter(adapter)?;
        if device.adapter_info() != adapter.get_info() {
            return Err("FSR device and adapter do not match".into());
        }
        check_capabilities(&device.limits())?;
        let narrow = device
            .features()
            .contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
            && supports_narrow_storage(adapter);
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            narrow,
            programs: None,
            sharpness: 0.,
            session: None,
        })
    }
}

fn input_size(output: [u32; 2], scale: f32, limit: u32) -> Result<[u32; 2], String> {
    if !(scale > 0. && scale <= 1.) {
        return Err("FSR requires a render scale in (0, 1]".into());
    }
    let input = output.map(|dimension| (dimension as f32 * scale).round() as u32);
    // FSR allocates a half-resolution shading-change image and SPD mip chain.
    if input.iter().any(|&n| n < 2) || output.iter().any(|&n| n > limit) {
        return Err(format!("Unsupported FSR extent {input:?} to {output:?}"));
    }
    Ok(input)
}

impl Upscaler for Fsr {
    fn reactive_mask_grid(&self) -> Option<bfe_upscale::MaskGrid> {
        Some(bfe_upscale::MaskGrid::Raster)
    }

    fn prepare(&mut self, output: [u32; 2], scale: f32) -> Result<[u32; 2], String> {
        let limits = self.device.limits();
        let dispatch_limit = limits
            .max_compute_workgroups_per_dimension
            .saturating_mul(8);
        let input = input_size(
            output,
            scale,
            limits.max_texture_dimension_2d.min(dispatch_limit),
        )?;
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.input == input && s.output == output)
        {
            return Ok(input);
        }
        // One atomic u32 per render pixel stores reconstructed depth.
        if BufferAddress::from(input[0]) * BufferAddress::from(input[1]) * 4
            > limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size)
        {
            return Err(format!(
                "FSR depth buffer exceeds the device limit at {input:?}"
            ));
        }
        // Release this view's old working set before allocating the new one.
        // wgpu retains any objects referenced by recorded or in-flight work.
        self.session = None;
        let host = host::Host::new(input, output)?;
        let device = &self.device;
        let programs = match self.programs {
            Some(ref programs) => programs,
            None => self.programs.insert(checked(device, || {
                Programs::new(device, &host.plan.borrow(), self.narrow)
            })?),
        };
        self.session = Some(checked(device, || {
            Session::new(device, input, output, host, programs)
        })?);
        Ok(input)
    }

    fn render(&mut self, frame: Frame<'_>) -> Result<(), String> {
        frame.validate()?;
        let (Some(session), Some(programs)) = (&mut self.session, &self.programs) else {
            return Err("FSR must be prepared before rendering".into());
        };
        if frame.device != &self.device || frame.queue != &self.queue {
            return Err("FSR frame belongs to a different device or queue".into());
        }
        if frame.input_size() != session.input || frame.output_size() != session.output {
            return Err("FSR frame does not match the prepared resolution".into());
        }
        let result = session.render(frame, self.sharpness, programs);
        if result.is_err() {
            // A failed dispatch may have advanced the SDK history index.
            self.release();
        }
        result
    }

    fn release(&mut self) {
        self.session = None;
    }

    fn set_sharpness(&mut self, strength: f32) {
        self.sharpness = if strength.is_finite() {
            strength.clamp(0., 1.)
        } else {
            0.
        };
    }

    fn mip_bias(&self, scale: f32) -> f32 {
        // AMD's recommended temporal reconstruction bias.
        scale.log2() - 1.
    }

    fn jitter_phases(&self, scale: f32) -> u32 {
        // Match the SDK's truncation, including fractional scales and odd extents.
        self.session.as_ref().map_or_else(
            || (8. / (scale * scale)).clamp(8., 128.) as u32,
            |s| {
                ffx_fsr3_upscaler_get_jitter_phase_count(s.input[0] as i32, s.output[0] as i32)
                    as u32
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extents_are_rounded_and_checked_before_allocation() {
        assert_eq!(
            input_size([1920, 1080], 2. / 3., 8192).unwrap(),
            [1280, 720]
        );
        assert_eq!(input_size([191, 119], 2. / 3., 8192).unwrap(), [127, 79]);
        assert_eq!(input_size([97, 53], 1., 8192).unwrap(), [97, 53]);
        for scale in [0., -1., f32::NAN, f32::INFINITY, 1.5] {
            assert!(input_size([320, 180], scale, 8192).is_err());
        }
        assert!(input_size([8193, 4096], 0.5, 8192).is_err());
        assert!(input_size([64, 2], 0.5, 8192).is_err());
    }

    #[test]
    fn device_limits_cover_the_active_permutations() {
        let supported = Limits {
            max_storage_textures_per_shader_stage: 6,
            ..Limits::default()
        };
        check_capabilities(&supported).unwrap();
        for limits in [
            Limits {
                max_storage_textures_per_shader_stage: 5,
                ..supported.clone()
            },
            Limits {
                max_compute_workgroup_size_x: 128,
                ..supported.clone()
            },
            Limits {
                max_sampled_textures_per_shader_stage: 7,
                ..supported.clone()
            },
            Limits {
                max_storage_buffers_per_shader_stage: 0,
                ..supported
            },
        ] {
            assert!(check_capabilities(&limits).is_err());
        }
    }
}
