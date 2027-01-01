//! Desktop device negotiation. Optional extensions are requested before
//! wgpu creates the device. OpenXR supplies its own runtime-selected device.
use super::upscalers::Upscalers;
use bfe_interface::options::DeviceUpscaler;
use std::sync::Arc;
use wgpu::*;
use winit::window::Window;

#[cfg(any(test, all(windows, target_arch = "x86_64", feature = "dlss")))]
mod dual;

pub(super) struct Graphics {
    pub instance: Instance,
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
    pub upscalers: Upscalers,
}

fn adapter_for(window: &Arc<Window>, instance: &Instance) -> Result<Adapter, String> {
    let surface = instance
        .create_surface(window.clone())
        .map_err(|e| e.to_string())?;
    pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        ..Default::default()
    }))
    .map_err(|e| format!("wgpu desktop adapter: {e}"))
}

fn descriptor(adapter: &Adapter, optional: bool) -> DeviceDescriptor<'static> {
    let mut desc = DeviceDescriptor {
        label: Some("desktop"),
        required_limits: Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    };
    if optional {
        desc.required_features |= super::compressed::features(adapter);
        desc.required_features |= super::timing::features(adapter.features());
        desc.required_features |=
            adapter.features() & Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        // FSR never raises the requirements of the base renderer.
        if let Err(e) = bfe_fsr::configure_device(adapter, &mut desc) {
            eprintln!("graphics: FSR device requirements unavailable ({e})");
        }
    }
    desc
}

impl Graphics {
    pub fn standard(window: &Arc<Window>) -> Result<Self, String> {
        let desc = || InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                Backends::METAL
            } else {
                Backends::VULKAN
            },
            ..InstanceDescriptor::new_without_display_handle()
        };
        let mut graphics = Self::negotiate(window, desc()).or_else(|e| {
            // A fresh adapter is required for a second device request.
            eprintln!("graphics: optional features unavailable ({e}), retrying basic wgpu");
            let instance = Instance::new(desc());
            let adapter = adapter_for(window, &instance)?;
            let (device, queue) =
                pollster::block_on(adapter.request_device(&descriptor(&adapter, false)))
                    .map_err(|e| format!("wgpu device: {e}"))?;
            Ok::<_, String>(Self {
                instance,
                adapter,
                device,
                queue,
                upscalers: Upscalers::default(),
            })
        })?;
        let Self {
            adapter,
            device,
            queue,
            upscalers,
            ..
        } = &mut graphics;
        upscalers.register(
            DeviceUpscaler::Fsr,
            bfe_fsr::Fsr::new(adapter, device, queue),
        );
        #[cfg(target_os = "macos")]
        upscalers.register(
            DeviceUpscaler::MetalFx,
            bfe_metalfx::MetalFx::new(adapter, device, queue),
        );
        Ok(graphics)
    }

    fn negotiate(window: &Arc<Window>, desc: InstanceDescriptor) -> Result<Self, String> {
        #[cfg(all(feature = "dlss", any(windows, target_os = "linux")))]
        match Self::ngx(window, &desc) {
            Ok(graphics) => return Ok(graphics),
            Err(e) => eprintln!("graphics: DLSS unavailable ({e})"),
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        match Self::xess(window, &desc, None) {
            Ok((mut graphics, xess)) => {
                graphics.upscalers.register(DeviceUpscaler::XeSS, Ok(xess));
                return Ok(graphics);
            }
            Err(e) => eprintln!("graphics: XeSS unavailable ({e})"),
        }
        let instance = Instance::new(desc);
        let adapter = adapter_for(window, &instance)?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&descriptor(&adapter, true)))
                .map_err(|e| format!("wgpu device: {e}"))?;
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            upscalers: Upscalers::default(),
        })
    }

    #[cfg(all(feature = "dlss", any(windows, target_os = "linux")))]
    fn ngx(window: &Arc<Window>, desc: &InstanceDescriptor) -> Result<Self, String> {
        use super::dlss;
        let (instance, support) = dlss::instance(desc)?;
        let adapter = adapter_for(window, &instance)?;
        let (device, queue) = dlss::request_device(&adapter, &descriptor(&adapter, true), support)?;
        let mut graphics = Self {
            instance,
            adapter,
            device,
            queue,
            upscalers: Upscalers::default(),
        };
        let open = |g: &Self| dlss::open(&g.adapter, &g.device, &g.queue);
        #[cfg(all(windows, target_arch = "x86_64"))]
        let dlss = {
            let (dlss, xess) = dual::open(
                &mut graphics,
                |ngx| Self::xess(window, desc, Some(ngx)),
                open,
            )?;
            if let Some(xess) = xess {
                graphics.upscalers.register(DeviceUpscaler::XeSS, Ok(xess));
            }
            dlss
        };
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let dlss = open(&graphics)?;
        graphics.upscalers.register(DeviceUpscaler::Dlss, Ok(dlss));
        Ok(graphics)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn xess(
        window: &Arc<Window>,
        desc: &InstanceDescriptor,
        ngx: Option<&Self>,
    ) -> Result<(Self, bfe_xess::XeSS), String> {
        // NGX exposes its enabled extensions on the finished device. Keep
        // both sets of names when Intel patches the Vulkan feature chain.
        let (instance, extra) = match ngx {
            Some(g) => (
                bfe_xess::replacement_instance(desc, &g.device)?
                    .unwrap_or_else(|| g.instance.clone()),
                bfe_xess::device_extensions(&g.device)?,
            ),
            None => (bfe_xess::instance(desc)?, Vec::new()),
        };
        let adapter = adapter_for(window, &instance)?;
        if ngx.is_some_and(|g| g.adapter.get_info() != adapter.get_info()) {
            return Err("Desktop adapter changed during XeSS negotiation".into());
        }
        let (device, queue) = bfe_xess::request_device_with_extensions(
            &adapter,
            &descriptor(&adapter, true),
            &extra,
        )?;
        // Probe the context now, compile pipelines only when XeSS is selected.
        let xess = bfe_xess::XeSS::new(&adapter, &device, &queue)?;
        let graphics = Self {
            instance,
            adapter,
            device,
            queue,
            upscalers: Upscalers::default(),
        };
        Ok((graphics, xess))
    }
}
