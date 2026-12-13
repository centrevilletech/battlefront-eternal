//! Narrow bindings to Intel's Vulkan XeSS-SR ABI. Checked against xess.h and
//! xess_vk.h at intel/xess de0fb9c (MIT, see LICENSE-Intel-headers.txt).
//! The DLL has separate terms and is not distributed with this crate.

use crate::config::Preset;
use ash::vk;
use libloading::os::windows::{Library, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};
use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::mem::{align_of, offset_of, size_of};
use std::rc::{Rc, Weak};
use std::sync::{Mutex, MutexGuard};

pub(super) type Context = *mut c_void;
type ExtensionNames = *mut *const *const c_char;
type Size = [u32; 2];

// The SDK packs its C structures at 8 bytes on Windows x64. A Size is
// xess_2d_t, two consecutive uint32_t values, always embedded or by pointer.
#[repr(C)]
#[derive(Default)]
pub(super) struct Init {
    pub output: Size,
    pub quality: i32,
    pub flags: u32,
    pub creation_node_mask: u32,
    pub visible_node_mask: u32,
    pub buffer_heap: vk::DeviceMemory,
    pub buffer_offset: vk::DeviceSize,
    pub texture_heap: vk::DeviceMemory,
    pub texture_offset: vk::DeviceSize,
    pub pipeline_cache: vk::PipelineCache,
}

const RESPONSIVE_PIXEL_MASK: u32 = 1 << 3;
const LDR_INPUT_COLOR: u32 = 1 << 6;

/// XeSS requires a responsive image on every execution after opting in.
/// Resolve support once per configuration, before any new commands use it.
pub(super) fn init_with_optional_mask(
    output: Size,
    quality: Preset,
    mut init: impl FnMut(&Init) -> i32,
) -> Result<bool, String> {
    // Display-referred RGBA8, non-inverted depth, unjittered low-resolution
    // motion. Default heap/cache handles let Intel manage its resources.
    let mut params = Init {
        output,
        quality: quality as i32,
        flags: LDR_INPUT_COLOR | RESPONSIVE_PIXEL_MASK,
        ..Default::default()
    };
    let status = init(&params);
    // Only retry unsupported arguments, features or configurations. Device
    // loss, allocation and context failures must reach the host immediately.
    if matches!(status, -4 | -7 | -10) {
        params.flags = LDR_INPUT_COLOR;
        check("xessVKInit", init(&params))?;
        return Ok(false);
    }
    check("xessVKInit", status)?;
    Ok(true)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Image {
    pub view: vk::ImageView,
    pub image: vk::Image,
    pub range: vk::ImageSubresourceRange,
    pub format: vk::Format,
    pub size: Size,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Execute {
    pub color: Image,
    pub velocity: Image,
    pub depth: Image,
    pub exposure_texture: Image,
    pub responsive_mask: Image,
    pub output: Image,
    pub jitter: [f32; 2],
    pub exposure_scale: f32,
    pub reset: u32,
    pub input: Size,
    pub color_base: Size,
    pub velocity_base: Size,
    pub depth_base: Size,
    pub mask_base: Size,
    pub reserved: Size,
    pub output_base: Size,
}

const _: () = {
    assert!(size_of::<Preset>() == 4);
    assert!(size_of::<Init>() == 64 && align_of::<Init>() == 8);
    assert!(offset_of!(Init, buffer_heap) == 24);
    assert!(offset_of!(Init, pipeline_cache) == 56);
    assert!(size_of::<Image>() == 48 && align_of::<Image>() == 8);
    assert!(offset_of!(Image, format) == 36);
    assert!(size_of::<Execute>() == 360 && align_of::<Execute>() == 8);
    assert!(offset_of!(Execute, responsive_mask) == 192);
    assert!(offset_of!(Execute, output) == 240);
    assert!(offset_of!(Execute, jitter) == 288);
    assert!(offset_of!(Execute, input) == 304);
    assert!(offset_of!(Execute, mask_base) == 336);
    assert!(offset_of!(Execute, output_base) == 352);
};

/// XeSS functions, including context destruction, run on the creating thread.
/// The weak cache permits multiple contexts there without pinning an unused
/// DLL, while the process lock excludes concurrent calls from other threads.
pub(super) struct Sdk {
    pub instance_extensions: unsafe extern "C" fn(*mut u32, ExtensionNames, *mut u32) -> i32,
    pub device_extensions:
        unsafe extern "C" fn(vk::Instance, vk::PhysicalDevice, *mut u32, ExtensionNames) -> i32,
    pub device_features:
        unsafe extern "C" fn(vk::Instance, vk::PhysicalDevice, *mut *mut c_void) -> i32,
    pub create:
        unsafe extern "C" fn(vk::Instance, vk::PhysicalDevice, vk::Device, *mut Context) -> i32,
    pub optimal_driver: unsafe extern "C" fn(Context) -> i32,
    pub resolutions:
        unsafe extern "C" fn(Context, *const Size, Preset, *mut Size, *mut Size, *mut Size) -> i32,
    pub init: unsafe extern "C" fn(Context, *const Init) -> i32,
    pub velocity_scale: unsafe extern "C" fn(Context, f32, f32) -> i32,
    pub execute: unsafe extern "C" fn(Context, vk::CommandBuffer, *const Execute) -> i32,
    pub destroy: unsafe extern "C" fn(Context) -> i32,
    _library: Library,
    _guard: MutexGuard<'static, ()>,
}

impl Sdk {
    pub fn load() -> Result<Rc<Self>, String> {
        thread_local! {
            static SDK: RefCell<Weak<Sdk>> = const { RefCell::new(Weak::new()) };
        }
        SDK.with(|cached| {
            if let Some(sdk) = cached.borrow().upgrade() {
                return Ok(sdk);
            }
            let sdk = Rc::new(Self::open()?);
            *cached.borrow_mut() = Rc::downgrade(&sdk);
            Ok(sdk)
        })
    }

    fn open() -> Result<Self, String> {
        static EXCLUSIVE: Mutex<()> = Mutex::new(());
        let guard = EXCLUSIVE
            .try_lock()
            .map_err(|_| "XeSS is busy on another thread")?;
        let exe = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .map_err(|e| format!("Cannot locate the XeSS application directory ({e})"))?;
        let path = exe.with_file_name("libxess.dll");
        if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err("XeSS requires Intel's libxess.dll beside the executable".into());
        }
        // SAFETY: only load the trusted application copy by absolute path.
        // Exclude the working directory, PATH and user DLL directories from
        // dependency lookup. Keep the module alive through every SDK call.
        let library = unsafe {
            Library::load_with_flags(
                &path,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("Cannot load Intel libxess.dll ({e})"))?;

        macro_rules! symbol {
            ($name:literal) => {{
                // SAFETY: function pointer types match the Intel C declarations.
                unsafe {
                    *library
                        .get(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("Missing XeSS function {} ({e})", $name))?
                }
            }};
        }
        let version: unsafe extern "C" fn(*mut [u16; 4]) -> i32 = symbol!("xessGetVersion");
        let mut numbers = [0; 4];
        // SAFETY: four u16 values have the layout of xess_version_t.
        check("xessGetVersion", unsafe { version(&mut numbers) })?;
        let [major, minor, patch, _] = numbers;
        if !matches!((major, minor), (1, 3..=89) | (2, 0..=89)) || patch >= 90 {
            return Err(format!("Unsupported XeSS-SR ABI {major}.{minor}.{patch}"));
        }
        Ok(Self {
            instance_extensions: symbol!("xessVKGetRequiredInstanceExtensions"),
            device_extensions: symbol!("xessVKGetRequiredDeviceExtensions"),
            device_features: symbol!("xessVKGetRequiredDeviceFeatures"),
            create: symbol!("xessVKCreateContext"),
            optimal_driver: symbol!("xessIsOptimalDriver"),
            resolutions: symbol!("xessGetOptimalInputResolution"),
            init: symbol!("xessVKInit"),
            velocity_scale: symbol!("xessSetVelocityScale"),
            execute: symbol!("xessVKExecute"),
            destroy: symbol!("xessDestroyContext"),
            _library: library,
            _guard: guard,
        })
    }
}

pub(super) fn check(function: &str, result: i32) -> Result<(), String> {
    let reason = match result {
        0 => return Ok(()),
        2 if function == "xessIsOptimalDriver" => {
            eprintln!("XeSS recommends updating the graphics driver");
            return Ok(());
        }
        -1 => "unsupported GPU",
        -2 => "unsupported driver",
        -3 => "context is not initialized",
        -4 => "invalid argument",
        -5 => "out of GPU memory",
        -6 => "device error",
        -7 => "not implemented",
        -8 => "invalid context",
        -9 => "operation in progress",
        -10 => "unsupported configuration",
        -11 => "could not load a required library",
        -12 => "invalid call order",
        _ => "unexpected SDK result",
    };
    Err(format!("{function} failed ({result}, {reason})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_init_only_retries_an_unsupported_option() {
        for (first, second, expected) in [
            (0, 0, Ok(true)),
            (-4, 0, Ok(false)),
            (-7, 0, Ok(false)),
            (-10, 0, Ok(false)),
            (-10, -5, Err(-5)),
            (-5, 0, Err(-5)),
            (-6, 0, Err(-6)),
            (-8, 0, Err(-8)),
        ] {
            let mut calls = Vec::new();
            let result = init_with_optional_mask([1920, 1080], Preset::Quality, |params| {
                assert_eq!(params.output, [1920, 1080]);
                assert_eq!(params.quality, Preset::Quality as i32);
                calls.push(params.flags);
                if calls.len() == 1 {
                    first
                } else {
                    second
                }
            });
            assert_eq!(
                result,
                expected.map_err(|code| check("xessVKInit", code).unwrap_err())
            );
            if matches!(first, -4 | -7 | -10) {
                assert_eq!(calls, [0x48, 0x40]);
            } else {
                assert_eq!(calls, [0x48]);
            }
        }
    }
}
