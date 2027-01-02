//! The GL companion and the native world share one KTX2 transcode. Only
//! advertise formats that both can sample, and keep the decoder's linear
//! texels and authored mip chain intact all the way to the native texture.
use bfe_content_native::textures;
use bfe_render::texture_format::Format;
use std::sync::atomic::{AtomicU32, Ordering};
use wgpu::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod readback;

// Bits consumed by bfe_render::texture_format::Capabilities::from_bits.
const ASTC: u32 = 1;
const BC7: u32 = 2;
const S3TC: u32 = 4;
const ETC2: u32 = 8;
const ETC1: u32 = 16;
const EMULATED_BC7: u32 = 64;

const USAGE: TextureUsages = TextureUsages::TEXTURE_BINDING.union(TextureUsages::COPY_DST);
static AVAILABLE: AtomicU32 = AtomicU32::new(0);

/// Optional even on desktop. Keep CPU devices on the ordinary RGBA path.
pub(super) fn features(adapter: &Adapter) -> Features {
    let info = adapter.get_info();
    if info.device_type == DeviceType::Cpu
        || !matches!(info.backend, Backend::Metal | Backend::Vulkan)
    {
        return Features::empty();
    }
    adapter.features()
        & (Features::TEXTURE_COMPRESSION_BC
            | Features::TEXTURE_COMPRESSION_ASTC
            | Features::TEXTURE_COMPRESSION_ETC2)
}

pub(super) fn reset() {
    AVAILABLE.store(0, Ordering::Relaxed);
}

/// Publish only after device creation, including any retry without extensions.
pub(super) fn publish(adapter: &Adapter, device: &Device) {
    let mask = supported(features(adapter) & device.features(), |format| {
        adapter.get_texture_format_features(format)
    });
    AVAILABLE.store(mask, Ordering::Relaxed);
}

pub(crate) fn shared(gl: u32) -> u32 {
    intersection(gl, AVAILABLE.load(Ordering::Relaxed))
}

fn intersection(gl: u32, available: u32) -> u32 {
    let common = gl & available;
    if gl & EMULATED_BC7 != 0 {
        common & !BC7
    } else {
        common
    }
}

fn native(format: Format) -> Option<TextureFormat> {
    Some(match format {
        Format::Rgba => TextureFormat::Rgba8Unorm,
        Format::Bc1 => TextureFormat::Bc1RgbaUnorm,
        Format::Bc3 => TextureFormat::Bc3RgbaUnorm,
        Format::Bc7 => TextureFormat::Bc7RgbaUnorm,
        Format::Astc => TextureFormat::Astc {
            block: AstcBlock::B4x4,
            channel: AstcChannel::Unorm,
        },
        // The loader emits the same opaque ETC1 blocks for both targets.
        Format::Etc1 | Format::Etc2Rgb => TextureFormat::Etc2Rgb8Unorm,
        Format::Etc2Rgba => TextureFormat::Etc2Rgba8Unorm,
        Format::PvrtcRgb | Format::PvrtcRgba => return None,
    })
}

fn supported(enabled: Features, query: impl Fn(TextureFormat) -> TextureFormatFeatures) -> u32 {
    let usable = |source| {
        native(source).is_some_and(|format| {
            if !enabled.contains(format.required_features()) {
                return false;
            }
            let properties = query(format);
            properties.allowed_usages.contains(USAGE)
                && properties
                    .flags
                    .contains(TextureFormatFeatureFlags::FILTERABLE)
        })
    };
    let mut mask = 0;
    if usable(Format::Bc7) {
        mask |= BC7;
    }
    // The choice between opaque and alpha is made later, per image.
    if usable(Format::Bc1) && usable(Format::Bc3) {
        mask |= S3TC;
    }
    if usable(Format::Astc) {
        mask |= ASTC;
    }
    if usable(Format::Etc2Rgb) {
        mask |= ETC1;
        if usable(Format::Etc2Rgba) {
            mask |= ETC2;
        }
    }
    mask
}

// wgpu 30's TextureBlitterBuilder sets only the magnification filter.
// A half-size blit minifies, so its default nearest filter can reduce a
// whole image to one corner texel. Filter each one-level view explicitly.
pub(super) struct MipFilter {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    sampler: Sampler,
}

impl MipFilter {
    pub(super) fn new(device: &Device) -> Self {
        let module = device.create_shader_module(include_wgsl!("mip.wgsl"));
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("RGBA mip filter"),
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("triangle"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("downsample"),
                compilation_options: Default::default(),
                targets: &[Some(TextureFormat::Rgba8Unorm.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("RGBA mip filter"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            layout,
            sampler,
        }
    }

    pub(super) fn downsample(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        source: &TextureView,
        target: &TextureView,
    ) {
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("RGBA mip source"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(source),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("RGBA mip downsample"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// Base and additional levels contain either linear RGBA8 or native blocks.
/// Only the descriptor can tell them apart, especially for one-block mips.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub base: Vec<u8>,
    pub mips: Vec<Vec<u8>>,
    format: TextureFormat,
}

struct Layout {
    size: Extent3d,
    levels: u32,
    format: TextureFormat,
    block_bytes: u32,
}

struct Level {
    logical: Extent3d,
    physical: Extent3d,
    pitch: u32,
    bytes: usize,
}

impl Layout {
    fn new(
        width: u32,
        height: u32,
        format: TextureFormat,
        authored: usize,
    ) -> Result<Self, &'static str> {
        let (bw, bh) = format.block_dimensions();
        if width == 0 || height == 0 || !width.is_multiple_of(bw) || !height.is_multiple_of(bh) {
            return Err("invalid or unaligned base texture extent");
        }
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let levels = size.max_mips(TextureDimension::D2);
        if authored > levels as usize || (format.is_compressed() && authored != levels as usize) {
            return Err("invalid or incomplete texture chain");
        }
        let block_bytes = format
            .block_copy_size(None)
            .ok_or("invalid texture block")?;
        // Bound both products for the largest level before doing arithmetic
        // on lower levels. The aligned base also bounds all rounded extents.
        (width / bw)
            .checked_mul(block_bytes)
            .and_then(|pitch| (pitch as usize).checked_mul((height / bh) as usize))
            .ok_or("texture size overflow")?;
        Ok(Self {
            size,
            levels,
            format,
            block_bytes,
        })
    }

    fn level(&self, index: u32) -> Level {
        let logical = self.size.mip_level_size(index, TextureDimension::D2);
        // Wgpu copies whole blocks, including a 4x4 footprint for 2x1 or
        // 1x1 tails. The texture itself keeps the logical mip dimensions.
        let physical = logical.physical_size(self.format);
        let (bw, bh) = self.format.block_dimensions();
        let pitch = physical.width / bw * self.block_bytes;
        let bytes = pitch as usize * (physical.height / bh) as usize;
        Level {
            logical,
            physical,
            pitch,
            bytes,
        }
    }
}

impl Image {
    pub(super) fn rgba(width: u32, height: u32, base: Vec<u8>) -> Self {
        Self {
            width,
            height,
            base,
            mips: Vec::new(),
            format: TextureFormat::Rgba8Unorm,
        }
    }

    /// Validate the complete table before copying any payload. KTX2 level
    /// offsets need not start at zero or follow the order of the level IDs.
    pub(super) fn read(source: &textures::Image) -> Result<Self, &'static str> {
        let (width, height) = (source.width, source.height);
        let format = native(source.format).ok_or("unsupported texture format")?;
        let count = source.mips.len().max(1);
        let layout = Layout::new(width, height, format, count)?;
        let mut slices = [&[][..]; u32::BITS as usize];
        if source.mips.is_empty() {
            if source.data.len() != layout.level(0).bytes {
                return Err("invalid base texture length");
            }
            slices[0] = &source.data;
        }
        for (i, mip) in source.mips.iter().enumerate() {
            let id = mip.level as usize;
            if id >= count || !slices[id].is_empty() || mip.layer != 0 || mip.face != 0 {
                return Err("invalid 2D texture level");
            }
            let level = layout.level(mip.level);
            if mip.width != level.logical.width
                || mip.height != level.logical.height
                || mip.length != level.bytes
            {
                return Err("invalid texture level dimensions or length");
            }
            let end = mip
                .offset
                .checked_add(mip.length)
                .ok_or("invalid texture offset")?;
            if source.mips[..i]
                .iter()
                .any(|other| other.offset < end && mip.offset < other.offset + other.length)
            {
                return Err("overlapping texture levels");
            }
            slices[id] = source
                .data
                .get(mip.offset..end)
                .ok_or("truncated texture level")?;
        }
        Ok(Self {
            width,
            height,
            base: slices[0].to_vec(),
            mips: slices[1..count]
                .iter()
                .map(|bytes| bytes.to_vec())
                .collect(),
            format,
        })
    }

    pub(super) fn bytes(&self) -> usize {
        self.base.len() + self.mips.iter().map(Vec::len).sum::<usize>()
    }

    pub(super) fn upload(
        &self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        filter: &MipFilter,
    ) -> Result<TextureView, String> {
        if self.width.max(self.height) > device.limits().max_texture_dimension_2d {
            return Err(format!(
                "map image exceeds device limit: {}x{}",
                self.width, self.height
            ));
        }
        if !device.features().contains(self.format.required_features()) {
            return Err(format!("map image format unavailable: {:?}", self.format));
        }
        let authored = 1 + self.mips.len();
        let layout = Layout::new(self.width, self.height, self.format, authored)?;
        let levels = std::iter::once(&self.base).chain(&self.mips).enumerate();
        for (i, data) in levels.clone() {
            if data.len() != layout.level(i as u32).bytes {
                return Err(format!("invalid map image length at level {i}"));
            }
        }

        // Only incomplete RGBA images need a renderable destination. Native
        // compressed formats can be filtered but cannot be attachments.
        let mut usage = USAGE;
        if authored < layout.levels as usize {
            usage |= TextureUsages::RENDER_ATTACHMENT;
        }
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("battle texture"),
            size: layout.size,
            mip_level_count: layout.levels,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: self.format,
            usage,
            view_formats: &[],
        });
        for (i, data) in levels {
            let level = layout.level(i as u32);
            let mut destination = texture.as_image_copy();
            destination.mip_level = i as u32;
            queue.write_texture(
                destination,
                data,
                TexelCopyBufferLayout {
                    bytes_per_row: Some(level.pitch),
                    ..Default::default()
                },
                level.physical,
            );
        }
        let view = |level| {
            texture.create_view(&TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        if (authored as u32) < layout.levels {
            let mut source = view(authored as u32 - 1);
            for level in authored as u32..layout.levels {
                let target = view(level);
                filter.downsample(device, encoder, &source, &target);
                source = target;
            }
        }
        Ok(texture.create_view(&Default::default()))
    }
}
