//! OpenXR chooses the Vulkan GPU. Its enable2 entry points add the runtime's
//! requirements to wgpu's normal device features and desktop surface support.
//! wgpu then owns both Vulkan handles for the lifetime of the renderer.
use super::error;
use ash::vk::{self, Handle};
use openxr as xr;
use wgpu::hal::vulkan as hal;

pub(super) fn headset() -> Result<(xr::Instance, xr::SystemId), String> {
    #[cfg(windows)]
    let entry = xr::Entry::linked(&()).map_err(|e| format!("OpenXR loader initialization: {e}"))?;
    #[cfg(target_os = "linux")]
    // SAFETY: the platform loader stays alive through the instance and its children.
    let entry = unsafe { xr::Entry::load(&()) }
        .map_err(|e| format!("Could not load OpenXR. Install the OpenXR loader ({e})"))?;
    if !entry
        .enumerate_extensions()
        .map_err(error("runtime discovery"))?
        .khr_vulkan_enable2
    {
        return Err("The active OpenXR runtime lacks XR_KHR_vulkan_enable2".into());
    }
    let mut extensions = xr::ExtensionSet::default();
    extensions.khr_vulkan_enable2 = true;
    let instance = entry
        .create_instance(
            &xr::ApplicationInfo {
                application_name: "Battlefront Eternal",
                application_version: 1,
                engine_name: "Battlefront Eternal",
                engine_version: 1,
                api_version: xr::Version::new(1, 0, 0),
            },
            &extensions,
            &[],
            &(),
        )
        .map_err(error("runtime initialization"))?;
    let system = instance
        .system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)
        .map_err(error("headset discovery"))?;
    Ok((instance, system))
}

fn proc_addr(entry: &ash::Entry) -> xr::sys::platform::VkGetInstanceProcAddr {
    // SAFETY: both crates declare PFN_vkGetInstanceProcAddr with the system
    // ABI. openxr-sys uses an opaque pointer for ash's VkInstance handle.
    unsafe {
        std::mem::transmute::<vk::PFN_vkGetInstanceProcAddr, xr::sys::platform::VkGetInstanceProcAddr>(
            entry.static_fn().get_instance_proc_addr,
        )
    }
}

fn version(api: u32) -> xr::Version {
    xr::Version::new(
        vk::api_version_major(api) as _,
        vk::api_version_minor(api) as _,
        0,
    )
}

pub(super) fn adapter(
    xr: &xr::Instance,
    system: xr::SystemId,
) -> Result<(wgpu::Instance, wgpu::Adapter), String> {
    let limits = xr
        .graphics_requirements::<xr::Vulkan>(system)
        .map_err(error("Vulkan requirements"))?;
    // SAFETY: load the system Vulkan library. Move the entry into the HAL
    // instance below so its symbols outlive all Vulkan objects.
    let entry =
        unsafe { ash::Entry::load() }.map_err(|e| format!("Vulkan loader unavailable ({e})"))?;
    let api = unsafe { entry.try_enumerate_instance_version() }
        .map_err(|e| format!("Vulkan version query failed ({e})"))?
        .unwrap_or(vk::API_VERSION_1_0)
        .min(vk::API_VERSION_1_3);
    if version(api) < limits.min_api_version_supported
        || version(api).major() > limits.max_api_version_supported.major()
    {
        return Err(format!(
            "OpenXR Vulkan API mismatch. Loader {}, runtime {limits:?}",
            version(api)
        ));
    }
    let flags = wgpu::InstanceFlags::empty();
    let extensions = hal::Instance::desired_extensions(&entry, api, flags)
        .map_err(|e| format!("Vulkan extension discovery failed ({e})"))?;
    let names = extensions
        .iter()
        .map(|name| name.as_ptr())
        .collect::<Vec<_>>();
    let app = vk::ApplicationInfo::default()
        .application_name(c"Battlefront Eternal")
        .engine_name(c"wgpu")
        .api_version(api);
    let info = vk::InstanceCreateInfo::default()
        .application_info(&app)
        .enabled_extension_names(&names);

    // SAFETY: the create info and its borrowed fields live through the call.
    // The runtime creates this instance via our entry, using the HAL's
    // extension set plus any extensions needed by the headset.
    let instance = unsafe {
        let raw = xr
            .create_vulkan_instance(system, proc_addr(&entry), (&raw const info).cast())
            .map_err(error("Vulkan instance"))?
            .map_err(|e| {
                format!(
                    "Vulkan instance creation failed ({})",
                    vk::Result::from_raw(e)
                )
            })?;
        let vk = ash::Instance::load(entry.static_fn(), vk::Instance::from_raw(raw as _));
        hal::Instance::from_raw(
            entry,
            vk,
            api,
            0,
            None,
            extensions,
            flags,
            Default::default(),
            false,
            None,
        )
        .map_err(|e| format!("wgpu Vulkan instance initialization failed ({e})"))?
    };

    // SAFETY: the runtime returns a physical device from this same instance.
    // Expose that adapter to wgpu without a second, independent GPU selection.
    let vk = instance.shared_instance().raw_instance();
    let physical = unsafe {
        let raw = xr
            .vulkan_graphics_device(system, vk.handle().as_raw() as _)
            .map_err(error("Vulkan headset adapter"))?;
        vk::PhysicalDevice::from_raw(raw as _)
    };
    if physical.is_null() {
        return Err("OpenXR reported no Vulkan adapter".into());
    }
    let adapter = instance
        .expose_adapter(physical)
        .ok_or("wgpu cannot use the OpenXR GPU")?;
    if version(unsafe { vk.get_physical_device_properties(physical) }.api_version)
        < limits.min_api_version_supported
    {
        return Err(format!(
            "The headset GPU needs Vulkan {} or newer",
            limits.min_api_version_supported
        ));
    }
    // SAFETY: this instance owns the adapter returned by expose_adapter.
    unsafe {
        let instance = wgpu::Instance::from_hal::<hal::Api>(instance);
        let adapter = instance.create_adapter_from_hal::<hal::Api>(adapter);
        Ok((instance, adapter))
    }
}

pub(super) fn device(
    xr: &xr::Instance,
    system: xr::SystemId,
    adapter: &wgpu::Adapter,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    let mut desc = wgpu::DeviceDescriptor {
        required_features: crate::graphics::compressed::features(adapter)
            | crate::graphics::timing::features(adapter.features())
            | adapter.features() & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    };
    // The optional FSR backend requires a higher storage texture limit on
    // devices that support it. A failed probe leaves the base device intact.
    let _ = bfe_fsr::configure_device(adapter, &mut desc);
    if !desc.required_limits.check_limits(&adapter.limits()) {
        return Err("The OpenXR GPU does not support the required wgpu limits".into());
    }
    // SAFETY: the borrowed HAL adapter belongs to our live Vulkan instance.
    let hal = unsafe { adapter.as_hal::<hal::Api>() }.ok_or("OpenXR needs a Vulkan adapter")?;
    let instance = hal.shared_instance();
    let physical = hal.raw_physical_device();
    let families = unsafe {
        instance
            .raw_instance()
            .get_physical_device_queue_family_properties(physical)
    };
    let family = families
        .iter()
        .position(|f| {
            f.queue_count > 0
                && f.queue_flags
                    .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
        })
        .ok_or("OpenXR needs a graphics and compute queue")? as u32;
    let extensions = hal.required_device_extensions(desc.required_features);
    let names = extensions
        .iter()
        .map(|name| name.as_ptr())
        .collect::<Vec<_>>();
    let mut features = hal.physical_device_features(&extensions, desc.required_features);
    let queues = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(&[1.])];
    let info = features.add_to_device_create(
        vk::DeviceCreateInfo::default()
            .enabled_extension_names(&names)
            .queue_create_infos(&queues),
    );

    // SAFETY: the device request is built entirely from this adapter. The
    // feature chain, names and priorities stay live until OpenXR returns.
    // Transfer ownership to the HAL with the same descriptor and queue.
    let opened = unsafe {
        let raw = xr
            .create_vulkan_device(
                system,
                proc_addr(instance.entry()),
                physical.as_raw() as _,
                (&raw const info).cast(),
            )
            .map_err(error("Vulkan device"))?
            .map_err(|e| {
                format!(
                    "Vulkan device creation failed ({})",
                    vk::Result::from_raw(e)
                )
            })?;
        let vk = ash::Device::load(
            instance.raw_instance().fp_v1_0(),
            vk::Device::from_raw(raw as _),
        );
        hal.device_from_raw(
            vk,
            None,
            &extensions,
            desc.required_features,
            &desc.required_limits,
            &desc.memory_hints,
            family,
            0,
        )
        .map_err(|e| format!("wgpu Vulkan device initialization failed ({e})"))?
    };
    drop(hal);
    // SAFETY: opened is the device from this exact adapter and descriptor.
    unsafe { adapter.create_device_from_hal::<hal::Api>(opened, &desc) }
        .map_err(|e| format!("wgpu rejected the OpenXR device ({e})"))
}

type Session = (
    xr::Session<xr::Vulkan>,
    xr::FrameWaiter,
    xr::FrameStream<xr::Vulkan>,
);

pub(super) fn connect(
    xr: &xr::Instance,
    system: xr::SystemId,
    device: &wgpu::Device,
) -> Result<Session, String> {
    // SAFETY: use the exact device, queue and instance selected above. The
    // guard keeps them alive until the session and all swapchains are gone.
    // The renderer submits on the same thread as OpenXR's queue operations.
    unsafe {
        let hal = device
            .as_hal::<hal::Api>()
            .ok_or("OpenXR needs a Vulkan device")?;
        xr.create_session_with_guard::<xr::Vulkan>(
            system,
            &xr::vulkan::SessionCreateInfo {
                instance: hal.shared_instance().raw_instance().handle().as_raw() as _,
                physical_device: hal.raw_physical_device().as_raw() as _,
                device: hal.raw_device().handle().as_raw() as _,
                queue_family_index: hal.queue_family_index(),
                queue_index: hal.queue_index(),
            },
            Box::new(device.clone()),
        )
        .map_err(error("Vulkan session"))
    }
}
