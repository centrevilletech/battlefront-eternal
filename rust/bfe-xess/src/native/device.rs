//! Negotiate XeSS requirements before vkCreateInstance and vkCreateDevice.
//! wgpu-hal 30's open_with_callback overwrites pEnabledFeatures *after* its
//! callback. Intel requires that field to be null and the core features in a
//! writable VkPhysicalDeviceFeatures2, so use the HAL's raw-device path.

use super::sdk::{check, Sdk};
use ash::vk;
use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::{Arc, Mutex, Weak};
use wgpu::hal::vulkan as hal;
use wgpu::{Adapter, Backends, Device, DeviceDescriptor, Instance, InstanceDescriptor, Queue};

// The HAL retains &'static CStr names. Intern one copy per distinct Vulkan
// extension. Never extend the lifetime of a pointer owned by the XeSS DLL.
fn extensions(
    function: &str,
    query: impl FnOnce(*mut u32, *mut *const *const c_char) -> i32,
) -> Result<Vec<&'static CStr>, String> {
    static NAMES: Mutex<Vec<&'static CStr>> = Mutex::new(Vec::new());
    let mut count = 0;
    let mut names = ptr::null();
    check(function, query(&mut count, &mut names))?;
    if count == 0 {
        return Ok(Vec::new());
    }
    if names.is_null() {
        return Err(format!("{function} returned a null extension list"));
    }
    let mut cache = NAMES
        .lock()
        .map_err(|_| "XeSS extension cache unavailable")?;
    // SAFETY: on success Intel returns count null-terminated extension names.
    // No further SDK call is made while reading its array.
    unsafe { std::slice::from_raw_parts(names, count as usize) }
        .iter()
        .map(|&name| {
            if name.is_null() {
                return Err(format!("{function} returned a null extension name"));
            }
            // SAFETY: same vendor-owned array and lifetime as above.
            let name = unsafe { CStr::from_ptr(name) };
            if let Some(&cached) = cache.iter().find(|&&n| n == name) {
                return Ok(cached);
            }
            let owned: &'static CStr = Box::leak(name.into());
            cache.push(owned);
            Ok(owned)
        })
        .collect()
}

fn instance_requirements(sdk: &Sdk) -> Result<(u32, Vec<&'static CStr>), String> {
    let mut api = 0;
    let names = extensions("xessVKGetRequiredInstanceExtensions", |count, names| {
        // SAFETY: all three out parameters point to live, writable storage.
        unsafe { (sdk.instance_extensions)(count, names, &mut api) }
    })?;
    Ok((api.max(vk::API_VERSION_1_1), names))
}

fn verify_instance(
    instance: &hal::InstanceShared,
    minimum_api: u32,
    required: &[&CStr],
) -> Result<(), String> {
    // HAL 30 advertises at most Vulkan 1.3 in VkApplicationInfo, even if the
    // system loader reports a higher version in instance_api_version().
    if instance.instance_api_version().min(vk::API_VERSION_1_3) < minimum_api {
        return Err(format!(
            "XeSS requires Vulkan {}.{}",
            vk::api_version_major(minimum_api),
            vk::api_version_minor(minimum_api)
        ));
    }
    for name in required {
        if !instance.extensions().contains(name) {
            return Err(format!("XeSS needs Vulkan instance extension {name:?}"));
        }
    }
    Ok(())
}

fn desktop_sdk(desc: &InstanceDescriptor) -> Result<std::rc::Rc<Sdk>, String> {
    if !desc.backends.contains(Backends::VULKAN) {
        return Err("XeSS requires the Vulkan backend".into());
    }
    Sdk::load()
}

/// Create the desktop Vulkan instance with the extensions Intel requests.
/// The caller can also supply an existing instance's adapter to [`request_device`].
pub fn instance(desc: &InstanceDescriptor) -> Result<Instance, String> {
    let sdk = desktop_sdk(desc)?;
    let (minimum_api, required) = instance_requirements(&sdk)?;
    create_instance(desc, minimum_api, &required, None)
}

/// Return `None` if the other SDK's Vulkan instance already meets Intel's
/// requirements. Otherwise enable both sets before selecting the adapter again.
pub fn replacement_instance(
    desc: &InstanceDescriptor,
    device: &Device,
) -> Result<Option<Instance>, String> {
    let sdk = desktop_sdk(desc)?;
    let (minimum_api, required) = instance_requirements(&sdk)?;
    let device = vulkan_device(device)?;
    let current = device.shared_instance();
    // A new instance can add extensions but cannot upgrade the loader.
    verify_instance(current, minimum_api, &[])?;
    let mut enabled = current.extensions().to_vec();
    if !append_missing(&mut enabled, &required) {
        return Ok(None);
    }
    create_instance(desc, minimum_api, &enabled, Some(current)).map(Some)
}

fn append_missing(enabled: &mut Vec<&'static CStr>, required: &[&'static CStr]) -> bool {
    let original = enabled.len();
    for &name in required {
        if !enabled.contains(&name) {
            enabled.push(name);
        }
    }
    enabled.len() != original
}

#[test]
fn only_new_instance_requirements_need_a_replacement() {
    let mut enabled = vec![c"surface", c"ngx"];
    assert!(!append_missing(&mut enabled, &[]));
    assert!(!append_missing(&mut enabled, &[c"surface"]));
    assert!(append_missing(
        &mut enabled,
        &[c"surface", c"intel", c"intel"]
    ));
    assert_eq!(enabled, [c"surface", c"ngx", c"intel"]);
}

fn create_instance(
    desc: &InstanceDescriptor,
    minimum_api: u32,
    required: &[&'static CStr],
    previous: Option<&hal::InstanceShared>,
) -> Result<Instance, String> {
    let desc = wgpu::hal::InstanceDescriptor {
        name: "Battlefront Eternal",
        flags: desc.flags,
        memory_budget_thresholds: desc.memory_budget_thresholds,
        backend_options: desc.backend_options.clone(),
        telemetry: None,
        display: None, // Vulkan obtains the Windows handles at surface creation.
    };
    // SAFETY: only append Intel's supported requirements and names already
    // enabled by this Vulkan loader. Preserve all HAL selections.
    let raw = unsafe {
        hal::Instance::init_with_callback(
            &desc,
            Some(Box::new(|args| {
                if previous.is_some_and(|source| {
                    !ptr::fn_addr_eq(
                        source.entry().static_fn().get_instance_proc_addr,
                        args.entry.static_fn().get_instance_proc_addr,
                    )
                }) {
                    return; // verify_instance below will reject absent names.
                }
                append_missing(args.extensions, required);
            })),
        )
    }
    .map_err(|e| format!("XeSS Vulkan instance creation failed ({e})"))?;
    verify_instance(raw.shared_instance(), minimum_api, required)?;
    // SAFETY: the HAL created and owns this instance.
    Ok(unsafe { Instance::from_hal::<hal::Api>(raw) })
}

// A VkDevice exposes enabled extension names, but there is no Vulkan query
// for features enabled at creation. Keep a weak record of exactly the devices
// for which we successfully passed Intel's feature chain to vkCreateDevice.
// The HAL's final drop callback owns the strong reference and the parent
// adapter keeps the instance alive until vkDestroyDevice has returned.
struct NativeDevice {
    device: ash::Device,
    _adapter: Adapter,
}

impl Drop for NativeDevice {
    fn drop(&mut self) {
        // SAFETY: the HAL has released its last reference to this externally
        // owned device (or the transfer to the HAL failed).
        unsafe { self.device.destroy_device(None) };
    }
}

thread_local! {
    static DEVICES: RefCell<Vec<Weak<NativeDevice>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn verify_device(
    adapter: &Adapter,
    device: &Device,
    queue: &Queue,
) -> Result<(), String> {
    // SAFETY: only compare handles pinned by their owners. No raw handles
    // are modified, retained or destroyed here.
    let (adapter, device, queue) = unsafe {
        (
            adapter
                .as_hal::<hal::Api>()
                .ok_or("XeSS requires a Vulkan adapter")?,
            device
                .as_hal::<hal::Api>()
                .ok_or("XeSS requires a Vulkan device")?,
            queue
                .as_hal::<hal::Api>()
                .ok_or("XeSS requires a Vulkan queue")?,
        )
    };
    let raw = device.raw_device().handle();
    if !ptr::eq(adapter.shared_instance(), device.shared_instance())
        || adapter.raw_physical_device() != device.raw_physical_device()
        || raw != queue.raw_device().handle()
    {
        return Err("XeSS adapter, device and queue do not match".into());
    }
    let prepared = DEVICES.with(|devices| {
        devices
            .borrow()
            .iter()
            .any(|weak| weak.upgrade().is_some_and(|d| d.device.handle() == raw))
    });
    if !prepared {
        return Err(
            "XeSS requires a device created by bfe_xess::request_device on this thread".into(),
        );
    }
    Ok(())
}

/// Inspect extensions previously negotiated with another Vulkan SDK. Pass
/// these to [`request_device_with_extensions`] on the same adapter.
pub fn device_extensions(device: &Device) -> Result<Vec<&'static CStr>, String> {
    Ok(vulkan_device(device)?.enabled_device_extensions().to_vec())
}

fn vulkan_device(
    device: &Device,
) -> Result<impl std::ops::Deref<Target = hal::Device> + '_, String> {
    // SAFETY: the HAL owns the device. Its extension names have static lifetime.
    let device = unsafe { device.as_hal::<hal::Api>() }.ok_or("Expected a Vulkan device")?;
    Ok(device)
}

/// Request a wgpu device with Intel's Vulkan extensions and features.
pub fn request_device(
    adapter: &Adapter,
    desc: &DeviceDescriptor<'_>,
) -> Result<(Device, Queue), String> {
    request_device_with_extensions(adapter, desc, &[])
}

/// Also retain the extensions negotiated by another Vulkan SDK on this adapter.
pub fn request_device_with_extensions(
    adapter: &Adapter,
    desc: &DeviceDescriptor<'_>,
    extra: &[&'static CStr],
) -> Result<(Device, Queue), String> {
    let features = desc.required_features;
    if !adapter.features().contains(features)
        || !desc.required_limits.check_limits(&adapter.limits())
        || (features.intersects(wgpu::Features::all_experimental_mask())
            && !desc.experimental_features.is_enabled())
    {
        return Err("Unsupported wgpu features or limits for the XeSS device".into());
    }
    // SAFETY: the live adapter pins its instance and physical device.
    let hal = unsafe { adapter.as_hal::<hal::Api>() }.ok_or("XeSS requires a Vulkan adapter")?;
    let sdk = Sdk::load()?;
    let (minimum_api, required) = instance_requirements(&sdk)?;
    verify_instance(hal.shared_instance(), minimum_api, &required)?;
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    // SAFETY: physical was enumerated by this instance.
    let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    let family = families
        .iter()
        .position(|f| {
            f.queue_count > 0
                && f.queue_flags
                    .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
        })
        .ok_or("XeSS needs a graphics and compute queue")? as u32;
    let requested = extensions("xessVKGetRequiredDeviceExtensions", |count, names| {
        // SAFETY: matching live Vulkan handles and writable output pointers.
        unsafe { (sdk.device_extensions)(instance.handle(), physical, count, names) }
    })?;
    let mut enabled = hal.required_device_extensions(features);
    for &name in requested.iter().chain(extra) {
        if !hal.physical_device_capabilities().supports_extension(name) {
            return Err(format!("Missing Vulkan device extension {name:?}"));
        }
        if !enabled.contains(&name) {
            enabled.push(name);
        }
    }
    let names = enabled.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
    let queues = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(&[1.])];
    let mut hal_features = hal.physical_device_features(&enabled, features);
    let core = hal_features.get_core();
    let mut info = hal_features.add_to_device_create(
        vk::DeviceCreateInfo::default()
            .enabled_extension_names(&names)
            .queue_create_infos(&queues),
    );
    info.p_enabled_features = ptr::null();
    // SAFETY: this is a writable chain made by wgpu-hal for this physical
    // device. All storage remains live through the synchronous vkCreateDevice.
    let raw = unsafe { create_device(&sdk, instance, physical, core, info) }?;
    let owner = Arc::new(NativeDevice {
        device: raw.clone(),
        _adapter: adapter.clone(),
    });
    let registration = Arc::downgrade(&owner);
    // SAFETY: same adapter, family, queue, extension superset and HAL features.
    // This callback makes ownership explicit, including on adoption failure.
    let opened = unsafe {
        hal.device_from_raw(
            raw,
            Some(Box::new(move || drop(owner))),
            &enabled,
            features,
            &desc.required_limits,
            &desc.memory_hints,
            family,
            0,
        )
    }
    .map_err(|e| format!("wgpu could not adopt the XeSS Vulkan device ({e})"))?;
    drop(hal);
    // SAFETY: the descriptor was validated against this adapter and used to
    // build the exact HAL device passed here.
    let pair = unsafe { adapter.create_device_from_hal::<hal::Api>(opened, desc) }
        .map_err(|e| format!("wgpu rejected the XeSS device ({e})"))?;
    DEVICES.with(|devices| {
        let mut devices = devices.borrow_mut();
        devices.retain(|weak| weak.strong_count() > 0);
        devices.push(registration);
    });
    Ok(pair)
}

/// # Safety
/// `head` must be a live, well-formed Vulkan pNext chain for this entire walk.
unsafe fn contains(mut head: *const c_void, ty: vk::StructureType) -> bool {
    while !head.is_null() {
        // SAFETY: all pNext nodes start with the VkBaseInStructure fields.
        let node = unsafe { &*head.cast::<vk::BaseInStructure<'_>>() };
        if node.s_type == ty {
            return true;
        }
        head = node.p_next.cast();
    }
    false
}

/// # Safety
/// The caller owns the HAL's writable feature chain through device creation.
/// All handles, queues, names and enabled features must match this adapter.
unsafe fn create_device(
    sdk: &Sdk,
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    core: vk::PhysicalDeviceFeatures,
    mut info: vk::DeviceCreateInfo<'_>,
) -> Result<ash::Device, String> {
    use vk::StructureType as Ty;

    // wgpu-hal requests promoted features with individual structs. Providing
    // matching nodes for Intel to patch keeps it from appending aggregate
    // Vulkan12/13 structs alongside them (invalid under Vulkan's pNext rules).
    let mut scalar = vk::PhysicalDeviceScalarBlockLayoutFeatures::default();
    let mut int8 = vk::PhysicalDeviceShaderFloat16Int8Features::default();
    let mut dot = vk::PhysicalDeviceShaderIntegerDotProductFeatures::default();
    let mut features = vk::PhysicalDeviceFeatures2::default().features(core);
    features.p_next = info.p_next.cast_mut();
    // SAFETY: the HAL chain remains live. Only prepend absent feature structs
    // promoted by this device's API version, with no extra bits enabled.
    let api = unsafe { instance.get_physical_device_properties(physical) }.api_version;
    unsafe {
        if api >= vk::API_VERSION_1_2 {
            if !contains(
                features.p_next,
                Ty::PHYSICAL_DEVICE_SCALAR_BLOCK_LAYOUT_FEATURES,
            ) {
                features = features.push_next(&mut scalar);
            }
            if !contains(
                features.p_next,
                Ty::PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES,
            ) {
                features = features.push_next(&mut int8);
            }
        }
        if api >= vk::API_VERSION_1_3
            && !contains(
                features.p_next,
                Ty::PHYSICAL_DEVICE_SHADER_INTEGER_DOT_PRODUCT_FEATURES,
            )
        {
            features = features.push_next(&mut dot);
        }
    }
    let mut head = ptr::from_mut(&mut features).cast();
    // SAFETY: Intel accepts and augments this writable VkPhysicalDeviceFeatures2
    // chain, retaining ownership of any new nodes until vkCreateDevice.
    check("xessVKGetRequiredDeviceFeatures", unsafe {
        (sdk.device_features)(instance.handle(), physical, &mut head)
    })?;
    // SAFETY: on success the SDK returns the patched Vulkan feature chain.
    let incompatible = unsafe {
        !contains(head, Ty::PHYSICAL_DEVICE_FEATURES_2)
            || contains(head, Ty::PHYSICAL_DEVICE_VULKAN_1_1_FEATURES)
            || contains(head, Ty::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES)
            || contains(head, Ty::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES)
    };
    if incompatible {
        return Err("Incompatible XeSS and wgpu Vulkan feature chains".into());
    }
    info.p_next = head;
    // SAFETY: all inputs are live here. Intel's additions have been queried
    // for this physical device and leave the HAL's original features enabled.
    unsafe { instance.create_device(physical, &info, None) }
        .map_err(|e| format!("XeSS vkCreateDevice failed ({e})"))
}
