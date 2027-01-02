//! Native OpenXR images as wgpu render attachments. Each eye can have a
//! different recommended resolution. The runtime owns the underlying memory.
use super::error;
use ash::vk::{self, Handle};
use openxr as xr;
use std::sync::{Arc, Mutex, MutexGuard};
use wgpu::{hal, TextureFormat as Format};

type Chain = xr::Swapchain<xr::Vulkan>;

pub(super) struct Target {
    views: Vec<wgpu::TextureView>,
    chain: Arc<Mutex<Chain>>,
    format: Format,
    pub size: [u32; 2],
}

pub(super) fn format(session: &xr::Session<xr::Vulkan>) -> Result<(vk::Format, Format), String> {
    let formats = session
        .enumerate_swapchain_formats()
        .map_err(error("swapchain formats"))?;
    choose_format(&formats).ok_or_else(|| "OpenXR requires an RGBA8 or BGRA8 swapchain".into())
}

fn choose_format(formats: &[u32]) -> Option<(vk::Format, Format)> {
    [
        (vk::Format::R8G8B8A8_SRGB, Format::Rgba8UnormSrgb),
        (vk::Format::B8G8R8A8_SRGB, Format::Bgra8UnormSrgb),
        (vk::Format::R8G8B8A8_UNORM, Format::Rgba8Unorm),
        (vk::Format::B8G8R8A8_UNORM, Format::Bgra8Unorm),
    ]
    .into_iter()
    .find(|(vk, _)| formats.contains(&(vk.as_raw() as u32)))
}

impl Target {
    pub fn new(
        session: &xr::Session<xr::Vulkan>,
        device: &wgpu::Device,
        view: &xr::ViewConfigurationView,
        (raw_format, format): (vk::Format, Format),
    ) -> Result<Self, String> {
        let size = [
            view.recommended_image_rect_width,
            view.recommended_image_rect_height,
        ];
        let limit = device.limits().max_texture_dimension_2d;
        if size.iter().any(|&n| n == 0 || n > limit) {
            return Err(format!(
                "Invalid OpenXR eye dimensions {size:?} (GPU limit {limit})"
            ));
        }
        let chain = session
            .create_swapchain(&xr::SwapchainCreateInfo {
                create_flags: xr::SwapchainCreateFlags::EMPTY,
                usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT,
                format: raw_format.as_raw() as _,
                sample_count: 1,
                width: size[0],
                height: size[1],
                face_count: 1,
                array_size: 1,
                mip_count: 1,
            })
            .map_err(error("swapchain creation"))?;
        let images = chain
            .enumerate_images()
            .map_err(error("swapchain images"))?;
        if images.is_empty() || images.contains(&0) {
            return Err("OpenXR supplied an invalid swapchain image".into());
        }
        let chain = Arc::new(Mutex::new(chain));
        let views = images
            .into_iter()
            .map(|image| {
                wrap(
                    device,
                    vk::Image::from_raw(image),
                    chain.clone(),
                    size,
                    format,
                )
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            views,
            chain,
            format,
            size,
        })
    }

    pub fn chain(&self) -> MutexGuard<'_, Chain> {
        self.chain.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn write(
        &self,
        draw: impl FnOnce(&wgpu::TextureView, Format, [u32; 2]) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut chain = self.chain();
        let index = chain.acquire_image().map_err(error("image acquisition"))?;
        chain
            .wait_image(xr::Duration::INFINITE)
            .map_err(error("image wait"))?;
        // The callback submits to the shared Vulkan queue. Even an error
        // must return an acquired, waited image to its runtime.
        let result = self
            .views
            .get(index as usize)
            .ok_or_else(|| format!("OpenXR returned invalid swapchain index {index}"))
            .and_then(|view| draw(view, self.format, self.size));
        chain.release_image().map_err(error("image release"))?;
        result
    }

    pub fn sub_image<'a>(&self, chain: &'a Chain) -> xr::SwapchainSubImage<'a, xr::Vulkan> {
        xr::SwapchainSubImage::new()
            .swapchain(chain)
            .image_array_index(0)
            .image_rect(xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di {
                    width: self.size[0] as i32,
                    height: self.size[1] as i32,
                },
            })
    }
}

fn wrap(
    device: &wgpu::Device,
    image: vk::Image,
    owner: Arc<Mutex<Chain>>,
    [width, height]: [u32; 2],
    format: Format,
) -> Result<wgpu::TextureView, String> {
    let desc = wgpu::TextureDescriptor {
        label: Some("OpenXR eye"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    };
    let hal_desc = hal::TextureDescriptor {
        label: desc.label,
        size: desc.size,
        mip_level_count: desc.mip_level_count,
        sample_count: desc.sample_count,
        dimension: desc.dimension,
        format,
        usage: wgpu::TextureUses::COLOR_TARGET,
        memory_flags: hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    // SAFETY: the runtime allocated this image on this device with the
    // descriptor above. External memory and the drop callback prevent HAL
    // from freeing it and retain the swapchain until the last texture use.
    let texture = unsafe {
        let hal = device
            .as_hal::<hal::api::Vulkan>()
            .ok_or("OpenXR needs a Vulkan device")?;
        hal.texture_from_raw(
            image,
            &hal_desc,
            Some(Box::new(move || drop(owner))),
            hal::vulkan::TextureMemory::External,
        )
    };
    // SAFETY: contents can be discarded on first use. Attachment-only usage
    // leaves each image in COLOR_ATTACHMENT_OPTIMAL as required on release.
    let texture = unsafe {
        device.create_texture_from_hal::<hal::api::Vulkan>(
            texture,
            &desc,
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    Ok(texture.create_view(&wgpu::TextureViewDescriptor::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compositor_formats_keep_channel_order_and_prefer_srgb() {
        let bgra_srgb = vk::Format::B8G8R8A8_SRGB.as_raw() as u32;
        let rgba = vk::Format::R8G8B8A8_UNORM.as_raw() as u32;
        assert_eq!(
            choose_format(&[rgba, bgra_srgb]).unwrap().1,
            Format::Bgra8UnormSrgb
        );
        assert_eq!(choose_format(&[rgba]).unwrap().1, Format::Rgba8Unorm);
        assert!(choose_format(&[vk::Format::D32_SFLOAT.as_raw() as u32]).is_none());
    }
}
