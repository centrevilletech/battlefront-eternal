//! Sample actual GPU textures, including the one-block tails, into linear
//! RGBA8. The test explicitly opts software Vulkan into its BC implementation.
use super::{
    tests::{fixture, CASES},
    *,
};

struct Gpu {
    device: Device,
    queue: Queue,
    filter: MipFilter,
    blitter: util::TextureBlitter,
    mask: u32,
}

impl Gpu {
    fn new(blocks: bool) -> Self {
        let instance = Instance::new(InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                Backends::METAL
            } else {
                Backends::VULKAN
            },
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let info = adapter.get_info();
        let mut requested = features(&adapter);
        if info.device_type == DeviceType::Cpu {
            assert!(requested.is_empty());
            requested = adapter.features() & Features::TEXTURE_COMPRESSION_BC;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_features: if blocks { requested } else { Features::empty() },
            ..Default::default()
        }))
        .unwrap();
        let mask = supported(device.features(), |format| {
            adapter.get_texture_format_features(format)
        });
        eprintln!(
            "texture test on {:?} {} with formats {mask:#x}",
            info.backend, info.name
        );
        let blitter = util::TextureBlitterBuilder::new(&device, TextureFormat::Rgba8Unorm)
            .sample_type(FilterMode::Linear)
            .build();
        Self {
            filter: MipFilter::new(&device),
            device,
            queue,
            blitter,
            mask,
        }
    }

    fn sample(&self, image: &Image) -> Result<Vec<Vec<u8>>, String> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let view = image.upload(&self.device, &self.queue, &mut encoder, &self.filter)?;
        let texture = view.texture();
        assert_eq!(texture.format(), image.format);
        if image.format.is_compressed() {
            assert_eq!(texture.usage(), USAGE);
        }
        let size = texture.size();
        let levels = size.max_mips(TextureDimension::D2);
        assert_eq!(texture.mip_level_count(), levels);
        let pitch = (size.width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let stride = pitch * size.height;
        let buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("sampled texture levels"),
            size: (stride * levels).into(),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for level in 0..levels {
            let input = texture.create_view(&TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let extent = size.mip_level_size(level, TextureDimension::D2);
            let target = self.device.create_texture(&TextureDescriptor {
                label: Some("sampled texture level"),
                size: extent,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                mip_level_count: 1,
                sample_count: 1,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let output = target.create_view(&Default::default());
            self.blitter
                .copy(&self.device, &mut encoder, &input, &output);
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: (level * stride).into(),
                        bytes_per_row: Some(pitch),
                        rows_per_image: None,
                    },
                },
                extent,
            );
        }
        self.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |result| result.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        let result = (0..levels)
            .map(|level| {
                let extent = size.mip_level_size(level, TextureDimension::D2);
                let offset = (level * stride) as usize;
                data[offset..]
                    .chunks_exact(pitch as usize)
                    .take(extent.height as usize)
                    .flat_map(|row| &row[..extent.width as usize * 4])
                    .copied()
                    .collect()
            })
            .collect();
        drop(data);
        buffer.unmap();
        Ok(result)
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with block compression, including software Vulkan"]
fn native_blocks_sample_the_authored_chain_down_to_one_pixel() {
    let gpu = Gpu::new(true);
    assert_ne!(gpu.mask, 0, "no native block sampling support");
    if gpu.mask & S3TC != 0 {
        check_partial_rows(&gpu);
    }
    for (bits, name, format) in CASES {
        if gpu.mask & bits == 0 {
            continue;
        }
        let source = fixture(name, bits);
        assert_eq!(source.format, format);
        let blocks = Image::read(&source).unwrap();
        let sampled = gpu.sample(&blocks).unwrap();
        let reference = Image::read(&fixture(name, 0)).unwrap();
        assert_eq!(sampled.len(), 1 + reference.mips.len());
        for (level, (got, want)) in sampled
            .iter()
            .zip(std::iter::once(&reference.base).chain(&reference.mips))
            .enumerate()
        {
            assert_eq!(got.len(), want.len());
            let error = got
                .iter()
                .zip(want)
                .map(|(a, b)| usize::from(a.abs_diff(*b)))
                .sum::<usize>();
            // Compare with the independent RGBA transcode. BC1 and BC3
            // quantize this high-contrast pattern more heavily than BC7.
            let tolerance = match format {
                Format::Bc7 => 3,
                Format::Bc1 | Format::Bc3 => 26,
                _ => 40,
            };
            assert!(
                error <= tolerance * got.len(),
                "{format:?} mip {level}: mean error {:.2}",
                error as f32 / got.len() as f32
            );
            if name == "opaque" {
                assert!(got.as_chunks::<4>().0.iter().all(|texel| texel[3] == 255));
            }
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn basic_device_rejects_blocks_and_fills_only_missing_rgba_mips() {
    let gpu = Gpu::new(false);
    assert_eq!(gpu.mask, 0);
    let blocked = Image::read(&fixture("alpha", BC7)).unwrap();
    let validation = gpu.device.push_error_scope(ErrorFilter::Validation);
    assert!(gpu.sample(&blocked).is_err());
    assert!(gpu.sample(&Image::rgba(0, 4, Vec::new())).is_err());
    assert!(gpu.sample(&Image::rgba(u32::MAX, 4, Vec::new())).is_err());
    let mut rgba = Image::rgba(8, 4, [255, 0, 0, 255].repeat(32));
    rgba.mips.push([0, 255, 0, 128].repeat(8));
    let sampled = gpu.sample(&rgba).unwrap();
    assert_eq!(sampled.len(), 4);
    assert_eq!(sampled[0], rgba.base);
    assert_eq!(sampled[1], rgba.mips[0]);
    assert_eq!(sampled[2], [0, 255, 0, 128].repeat(2));
    assert_eq!(sampled[3], [0, 255, 0, 128]);
    rgba.mips[0].pop();
    assert!(gpu.sample(&rgba).is_err());
    let odd = Image::read(&fixture("alpha-odd", 0)).unwrap();
    let sampled = gpu.sample(&odd).unwrap();
    assert_eq!(sampled[0], odd.base);
    assert_eq!(sampled[1..], odd.mips);
    assert!(pollster::block_on(validation.pop()).is_none());
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn generated_rgba_mips_filter_color_and_alpha_in_both_axes() {
    let gpu = Gpu::new(false);
    // Different quadrants reveal a flipped image. Nearest sampling leaves
    // the blue checkerboard at one extreme instead of its mean.
    let mut pixels = Vec::new();
    for y in 0..4u8 {
        for x in 0..4u8 {
            pixels.extend([64 * x, 64 * y, 200 * ((x ^ y) & 1), 240 - 16 * x - 32 * y]);
        }
    }
    let image = Image::rgba(4, 4, pixels);
    let levels = gpu.sample(&image).unwrap();
    assert_eq!(levels[0], image.base);
    assert_eq!(
        levels[1],
        [32, 32, 100, 216, 160, 32, 100, 184, 32, 160, 100, 152, 160, 160, 100, 120]
    );
    assert_eq!(levels[2], [96, 96, 100, 168]);

    // Start at the last authored level, even if the base is unrelated.
    let mut partial = Image::rgba(8, 8, vec![0; 8 * 8 * 4]);
    partial.mips.push(image.base);
    let sampled = gpu.sample(&partial).unwrap();
    assert_eq!(sampled[0], partial.base);
    assert_eq!(sampled[1..], levels);

    // After one axis reaches a single texel, keep averaging the other.
    for (w, h) in [(4, 1), (1, 4)] {
        let strip = Image::rgba(w, h, [0, 120, 0, 240, 240, 0, 120, 0].repeat(2));
        let sampled = gpu.sample(&strip).unwrap();
        assert_eq!(sampled[1], [120, 60, 60, 120].repeat(2));
        assert_eq!(sampled[2], [120, 60, 60, 120]);
    }
}

// The second level is 6x10 and takes two blocks per row, three rows.
// Paint each block a different RGB565 endpoint, change alpha by level and
// read the logical texels back. A wrong row pitch cannot hide in the padding.
fn check_partial_rows(gpu: &Gpu) {
    let colors = [
        (0xf800u16, [255, 0, 0]),
        (0x07e0, [0, 255, 0]),
        (0x001f, [0, 0, 255]),
        (0xffff, [255, 255, 255]),
    ];
    let mut image = Image::rgba(12, 20, Vec::new());
    image.format = TextureFormat::Bc3RgbaUnorm;
    let mut expected = Vec::new();
    for level in 0..5 {
        let width = (12usize >> level).max(1);
        let height = (20usize >> level).max(1);
        let alpha = 32 + 40 * level as u8;
        let mut blocks = Vec::new();
        let color = |x: usize, y: usize| colors[(level + x + 2 * y) % colors.len()];
        for y in 0..height.div_ceil(4) {
            for x in 0..width.div_ceil(4) {
                let [lo, hi] = color(x, y).0.to_le_bytes();
                blocks.extend([alpha, 0, 0, 0, 0, 0, 0, 0, lo, hi, 0, 0, 0, 0, 0, 0]);
            }
        }
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = color(x / 4, y / 4).1;
                pixels.extend([r, g, b, alpha]);
            }
        }
        expected.push(pixels);
        if level == 0 {
            image.base = blocks;
        } else {
            image.mips.push(blocks);
        }
    }
    assert_eq!(gpu.sample(&image).unwrap(), expected);
    let validation = gpu.device.push_error_scope(ErrorFilter::Validation);
    image.mips.last_mut().unwrap().pop();
    assert!(gpu.sample(&image).is_err());
    assert!(pollster::block_on(validation.pop()).is_none());
}
