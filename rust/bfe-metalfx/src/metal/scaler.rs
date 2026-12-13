//! MetalFX isn't part of Metal itself. The generated objc2-metal-fx bindings
//! link MetalFX unconditionally, which would stop dyld before we could offer
//! a fallback on older Macs. Resolve its one class dynamically instead.
use super::{Bindings, CommandBuffer, Device};
use crate::params::{motion_scale, ScaleRange};
use block2::RcBlock;
use libloading::Library;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
    sel,
};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLDevice, MTLGPUFamily, MTLPixelFormat as Format,
    MTLTextureUsage,
};
use std::{
    ptr::NonNull,
    sync::{Arc, OnceLock},
};

pub(super) struct Framework {
    descriptor: &'static AnyClass,
    pub scales: ScaleRange,
}

// Apple renamed reactiveTextureUsage in macOS 27. A descriptor may be
// newer than the scaler returned for a particular GPU. Check both objects.
enum MaskApi {
    Disabled,
    Legacy,
    Current,
}

impl MaskApi {
    fn supported(descriptor: &AnyClass) -> bool {
        objc2::available!(macos = 14.4)
            && descriptor
                .instance_method(sel!(setReactiveMaskTextureEnabled:))
                .is_some()
            && descriptor
                .instance_method(sel!(setReactiveMaskTextureFormat:))
                .is_some()
    }

    fn for_scaler(scaler: &AnyObject, enabled: bool) -> Option<Self> {
        if !enabled {
            return Some(Self::Disabled);
        }
        let class = scaler.class();
        class.instance_method(sel!(setReactiveMaskTexture:))?;
        class.instance_method(sel!(reactiveMaskTextureFormat))?;
        if objc2::available!(macos = 27)
            && class
                .instance_method(sel!(reactiveMaskTextureUsage))
                .is_some()
        {
            Some(Self::Current)
        } else {
            class.instance_method(sel!(reactiveTextureUsage))?;
            Some(Self::Legacy)
        }
    }
}

impl Framework {
    pub fn load(device: &Device) -> Result<Self, String> {
        // Keep the framework loaded for the lifetime of its classes and for
        // completion handlers that outlive the renderer. Never search a path
        // relative to the game, a mod, or the working directory.
        static METAL_FX: OnceLock<Result<Library, String>> = OnceLock::new();
        METAL_FX
            .get_or_init(|| {
                // SAFETY: only Apple's built-in framework, with no user-supplied initializer.
                unsafe { Library::new("/System/Library/Frameworks/MetalFX.framework/MetalFX") }
                    .map_err(|e| {
                        format!("MetalFX is unavailable (requires macOS 13 or later): {e}")
                    })
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let descriptor = AnyClass::get(c"MTLFXTemporalScalerDescriptor")
            .ok_or("MetalFX has no temporal scaler descriptor")?;
        if descriptor.class_method(sel!(supportsDevice:)).is_none() {
            return Err("MetalFX cannot query temporal support on this system".into());
        }
        // SAFETY: the class implements the MetalFX device query and receives
        // wgpu's live id<MTLDevice>. The optional scale queries arrived in 14.
        let scales = unsafe {
            let supported: bool = msg_send![descriptor, supportsDevice: device];
            if !supported {
                return Err("MetalFX temporal upscaling is unavailable on this GPU".into());
            }
            if descriptor
                .class_method(sel!(supportedInputContentMinScaleForDevice:))
                .is_some()
                && descriptor
                    .class_method(sel!(supportedInputContentMaxScaleForDevice:))
                    .is_some()
            {
                let min: f32 =
                    msg_send![descriptor, supportedInputContentMinScaleForDevice: device];
                let max: f32 =
                    msg_send![descriptor, supportedInputContentMaxScaleForDevice: device];
                ScaleRange::new(min, max)?
            } else {
                // Ventura predates the scale queries. Stay within 1x AA to 2x
                // upscaling and still require a successful descriptor creation.
                ScaleRange::new(1., 2.)?
            }
        };
        Ok(Self { descriptor, scales })
    }

    pub fn create(
        &self,
        device: &Device,
        input: [u32; 2],
        output: [u32; 2],
    ) -> Result<Scaler, String> {
        // The game's display-referred colors are stored in ordinary RGBA8.
        // Like Apple's MetalFX sample, use sRGB input/output views to filter
        // in linear light. Some Mac GPUs lack writable sRGB textures.
        let srgb = device.supportsFamily(MTLGPUFamily::Apple7);
        let masks = MaskApi::supported(self.descriptor);
        // Retry the original descriptor on a GPU that rejects the optional
        // input. Preserve the sRGB preference even in that case.
        let formats = [Format::RGBA8Unorm_sRGB, Format::RGBA8Unorm];
        for (format, reactive) in formats.into_iter().flat_map(|f| [(f, true), (f, false)]) {
            if (format == Format::RGBA8Unorm_sRGB && !srgb) || (reactive && !masks) {
                continue;
            }
            // SAFETY: these are the macOS 13 MTLFXTemporalScalerDescriptor
            // selectors plus the gated macOS 14.4 BOOL and pixel format
            // setters. NSUInteger is usize, MTLPixelFormat is the Metal
            // binding's ABI type, and both "new" methods return owned objects.
            // A rejected configuration returns nil and never gets encoded.
            let scaler = unsafe {
                let desc: Option<Retained<AnyObject>> = msg_send![self.descriptor, new];
                let desc = desc.ok_or("MetalFX could not allocate a descriptor")?;
                let _: () = msg_send![&*desc, setInputWidth: input[0] as usize];
                let _: () = msg_send![&*desc, setInputHeight: input[1] as usize];
                let _: () = msg_send![&*desc, setOutputWidth: output[0] as usize];
                let _: () = msg_send![&*desc, setOutputHeight: output[1] as usize];
                let _: () = msg_send![&*desc, setColorTextureFormat: format];
                let _: () = msg_send![&*desc, setOutputTextureFormat: format];
                let _: () = msg_send![&*desc, setDepthTextureFormat: Format::Depth32Float];
                let _: () = msg_send![&*desc, setMotionTextureFormat: Format::RG16Float];
                if reactive {
                    let _: () = msg_send![&*desc, setReactiveMaskTextureEnabled: true];
                    let _: () = msg_send![&*desc, setReactiveMaskTextureFormat: Format::R8Unorm];
                }
                // Already exposed SDR color. With no exposure texture, unity is the default.
                let _: () = msg_send![&*desc, setAutoExposureEnabled: false];
                let result: Option<Retained<AnyObject>> =
                    msg_send![&*desc, newTemporalScalerWithDevice: device];
                result
            };
            if let Some(raw) = scaler {
                let Some(mask_api) = MaskApi::for_scaler(&raw, reactive) else {
                    continue;
                };
                let [sx, sy] = motion_scale(input);
                // SAFETY: raw is an id<MTLFXTemporalScaler> returned by the
                // factory above. These properties use Float, BOOL, NSUInteger
                // and MTLTextureUsage. MaskApi checked the optional format
                // and usage selectors on this specific scaler.
                let (usage, mask) = unsafe {
                    let _: () = msg_send![&*raw, setMotionVectorScaleX: sx];
                    let _: () = msg_send![&*raw, setMotionVectorScaleY: sy];
                    let _: () = msg_send![&*raw, setDepthReversed: false];
                    let _: () = msg_send![&*raw, setInputContentWidth: input[0] as usize];
                    let _: () = msg_send![&*raw, setInputContentHeight: input[1] as usize];
                    let usage = [
                        msg_send![&*raw, colorTextureUsage],
                        msg_send![&*raw, depthTextureUsage],
                        msg_send![&*raw, motionTextureUsage],
                        msg_send![&*raw, outputTextureUsage],
                    ];
                    let mask: Option<(Format, MTLTextureUsage)> = match mask_api {
                        MaskApi::Disabled => None,
                        MaskApi::Legacy => Some((
                            msg_send![&*raw, reactiveMaskTextureFormat],
                            msg_send![&*raw, reactiveTextureUsage],
                        )),
                        MaskApi::Current => Some((
                            msg_send![&*raw, reactiveMaskTextureFormat],
                            msg_send![&*raw, reactiveMaskTextureUsage],
                        )),
                    };
                    (usage, mask)
                };
                // A caller is only required to provide R8Unorm with
                // TEXTURE_BINDING. Fall back before requesting it otherwise.
                if mask.is_some_and(|(format, usage)| {
                    format != Format::R8Unorm || !MTLTextureUsage::ShaderRead.contains(usage)
                }) {
                    continue;
                }
                return Ok(Scaler {
                    raw,
                    format,
                    usage,
                    mask_usage: mask.map(|(_, usage)| usage),
                });
            }
        }
        Err(format!(
            "MetalFX refused RGBA8, Depth32Float and RG16Float at {input:?} -> {output:?}"
        ))
    }
}

pub(super) struct Scaler {
    raw: Retained<AnyObject>,
    pub format: Format,
    pub usage: [MTLTextureUsage; 4],
    pub mask_usage: Option<MTLTextureUsage>,
}

impl Scaler {
    pub fn encode(
        &mut self,
        commands: &CommandBuffer,
        bindings: &Bindings,
        jitter: [f32; 2],
        reset: bool,
        failure: Arc<OnceLock<String>>,
    ) {
        let [color, depth, motion, output] = &bindings.metal;
        let mask = bindings.reactive.as_ref().map(|(_, texture)| &**texture);
        debug_assert_eq!(mask.is_some(), self.mask_usage.is_some());
        let scaler = &*self.raw;
        // SAFETY: these resources are checked for matching dimensions,
        // formats, usages and GPU. The fresh, open command buffer is from
        // the same queue. Encoding does not commit or end it. Jitter is the
        // actual scene displacement in input pixels (+right, +down), as in
        // Apple's Applying temporal antialiasing and upscaling sample.
        unsafe {
            let _: () = msg_send![scaler, setColorTexture: &**color];
            let _: () = msg_send![scaler, setDepthTexture: &**depth];
            let _: () = msg_send![scaler, setMotionTexture: &**motion];
            let _: () = msg_send![scaler, setOutputTexture: &**output];
            if let Some(mask) = mask {
                let _: () = msg_send![scaler, setReactiveMaskTexture: mask];
            }
            let _: () = msg_send![scaler, setJitterOffsetX: jitter[0]];
            let _: () = msg_send![scaler, setJitterOffsetY: jitter[1]];
            let _: () = msg_send![scaler, setReset: reset];
            let _: () = msg_send![scaler, encodeToCommandBuffer: commands];
        }

        // Metal retains the encoded resources. Also keep the scaler itself
        // (including its private history) alive across resize, scene teardown,
        // and dropping the backend immediately after encoding. No CPU wait.
        let keep_alive = self.raw.clone();
        let completed = RcBlock::new(move |buffer: NonNull<CommandBuffer>| {
            let _ = &keep_alive;
            // SAFETY: Metal passes the completed buffer for the duration of
            // the handler. No scaler properties are accessed on this thread.
            let buffer = unsafe { buffer.as_ref() };
            if buffer.status() == MTLCommandBufferStatus::Error {
                let _ = failure.set(format!(
                    "MetalFX GPU execution failed: {:?}",
                    buffer.error()
                ));
            }
        });
        // SAFETY: Metal copies the block. It owns all captures, and they may
        // be released on the completion thread without calling into wgpu.
        unsafe { commands.addCompletedHandler(RcBlock::as_ptr(&completed)) };
    }
}
