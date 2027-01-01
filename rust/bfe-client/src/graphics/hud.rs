//! Draw the battle interface directly from the HUD's published batch. No
//! context is needed to consume its mirrors, even on the first native frame.
mod stereo;
pub(super) use stereo::Stereo;
use super::{compressed::MipFilter, hud_images::Images, materials};
use bfe_render::{
    hud::{self, HudPass},
    post::{TYPE_MAT4, UNIFORM},
};
use std::{
    collections::{hash_map::Entry, HashMap},
    ops::Range,
};
use wgpu::{util::DeviceExt, *};

const FORMATS: [VertexFormat; 4] = [
    VertexFormat::Float32x3,
    VertexFormat::Float32x2,
    VertexFormat::Float32x2,
    VertexFormat::Float32x4,
];
type Camera = [[f32; 16]; 2];

pub(super) struct Pipeline {
    render: RenderPipeline,
    camera: Buffer,
    matrices: BindGroup,
    streams: [Buffer; 4],
    indices: Buffer,
    image: BindGroupLayout,
    repeat: Sampler,
    clamp: Sampler,
    mip_filter: MipFilter,
}

impl Pipeline {
    pub fn new(device: &Device) -> Self {
        let uniform = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("HUD camera"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let image = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("HUD image or mask"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("HUD camera and images"),
            bind_group_layouts: &[Some(&uniform), Some(&image), Some(&image)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(include_wgsl!("hud.wgsl"));
        let attributes = hud::LOCATIONS.map(|slot| VertexAttribute {
            format: FORMATS[slot as usize],
            offset: 0,
            shader_location: slot,
        });
        let render = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("battle HUD"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &attributes.each_ref().map(|attr| {
                    Some(VertexBufferLayout {
                        array_stride: attr.format.size(),
                        step_mode: VertexStepMode::Vertex,
                        attributes: std::slice::from_ref(attr),
                    })
                }),
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: materials::COLOR,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let camera = device.create_buffer(&BufferDescriptor {
            label: Some("HUD projection and model view"),
            size: size_of::<Camera>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let matrices = device.create_bind_group(&BindGroupDescriptor {
            label: Some("HUD camera"),
            layout: &uniform,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let streams = FORMATS.map(|format| {
            device.create_buffer(&BufferDescriptor {
                label: Some("HUD vertex stream"),
                size: (hud::QUADS * 4) as BufferAddress * format.size(),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let quads: Vec<_> = (0..hud::QUADS as u16)
            .flat_map(|quad| {
                let a = quad * 4;
                [a, a + 1, a + 2, a + 2, a + 1, a + 3]
            })
            .collect();
        let indices = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("HUD quad indices"),
            contents: bytemuck::cast_slice(&quads),
            usage: BufferUsages::INDEX,
        });
        let sampler = |address| {
            device.create_sampler(&SamplerDescriptor {
                label: Some("HUD image sampler"),
                address_mode_u: address,
                address_mode_v: address,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        Self {
            render,
            camera,
            matrices,
            streams,
            indices,
            image,
            repeat: sampler(AddressMode::Repeat),
            clamp: sampler(AddressMode::ClampToEdge),
            mip_filter: MipFilter::new(device),
        }
    }
}

struct Batch<'a> {
    input: &'a [f64],
    streams: [&'a [f32]; 4],
}

#[derive(Debug)]
struct Run {
    indices: Range<u32>,
    map: i32,
    mask: i32,
    masked: bool,
    /// The map is the glyph texture, which has one channel.
    glyphs: bool,
}

#[derive(Default)]
struct Frame {
    camera: Camera,
    viewport: [u32; 2],
    vertices: usize,
}

impl Frame {
    fn read(input: &[f64], runs: &mut Vec<Run>) -> Option<Self> {
        runs.clear();
        let count = (*input.get(hud::IN_GROUPS)? as usize).min(hud::MAX_GROUPS);
        let rows = input.get(hud::IN_FIRST_GROUP..hud::IN_FIRST_GROUP + count * hud::GROUP)?;
        let mut frame = Frame::default();
        for &[first, count, map, mask, masked] in rows.as_chunks::<{ hud::GROUP }>().0 {
            // GL skips runs whose source is still loading. A nonnegative
            // but unavailable handle instead requires the fallback pass.
            if count <= 0. || map < 0. || mask < 0. {
                continue;
            }
            let first = u32::try_from(first as i32).ok()?;
            let end = first.checked_add(count as u32)?;
            if end > (hud::QUADS * 6) as u32 {
                return None;
            }
            frame.vertices = frame.vertices.max((end as usize).div_ceil(6) * 4);
            runs.push(Run {
                indices: first..end,
                map: map as i32,
                mask: mask as i32,
                masked: masked != 0.,
                glyphs: false,
            });
        }
        if runs.is_empty() {
            return Some(frame);
        }
        let mut seen = [false; 2];
        for block in input[hud::IN_CAMERA..hud::IN_SLOTS].as_chunks::<UNIFORM>().0 {
            let slot = block[0] as usize;
            if block[0] != slot as f64 || block[1] != f64::from(TYPE_MAT4) || *seen.get(slot)? {
                return None;
            }
            seen[slot] = true;
            frame.camera[slot] = block[2..].first_chunk::<16>()?.map(|x| x as f32);
        }
        frame.viewport = [
            input[hud::IN_VIEWPORT] as u32,
            input[hud::IN_VIEWPORT + 1] as u32,
        ];
        Some(frame)
    }
}

#[derive(Default)]
pub(super) struct Resident {
    bindings: HashMap<i32, BindGroup>,
    runs: Vec<Run>,
}

impl Resident {
    pub fn draw(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        hud: &HudPass<glow::Context>,
        images: &mut Images,
        target: &TextureView,
    ) -> bool {
        let batch = Batch {
            input: &hud.input,
            streams: [&hud.position, &hud.uv, &hud.mask_uv, &hud.tint],
        };
        self.draw_batch(device, queue, pipeline, batch, images, target)
    }

    fn draw_batch(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        batch: Batch<'_>,
        images: &mut Images,
        target: &TextureView,
    ) -> bool {
        let Some((frame, mut encoder)) =
            self.prepare(device, queue, pipeline, &batch, images, Some(target))
        else {
            return false;
        };
        self.encode(
            &mut encoder, pipeline, &pipeline.matrices, &pipeline.streams[0], frame.viewport, target,
        );
        queue.submit([encoder.finish()]);
        true
    }

    // An eye pair shares the immutable streams and all image admission. It
    // supplies its own position buffers and camera uniforms after this step.
    fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        batch: &Batch<'_>,
        images: &mut Images,
        canvas: Option<&TextureView>,
    ) -> Option<(Frame, CommandEncoder)> {
        // A resized reticle can keep its handle. One binding per image
        // means replacement invalidates both map and mask references.
        images.upload_glyphs(device, queue);
        for handle in images.replaced() {
            self.bindings.remove(&handle);
        }
        let frame = Frame::read(batch.input, &mut self.runs)?;
        let [width, height] = frame.viewport;
        if !self.runs.is_empty()
            && (width == 0
                || height == 0
                || canvas.is_some_and(|t| width > t.texture().width() || height > t.texture().height()))
        {
            return None;
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        for run in &mut self.runs {
            run.glyphs = images.is_glyphs(run.map);
            for handle in [run.map, run.mask] {
                if let Entry::Vacant(entry) = self.bindings.entry(handle) {
                    let Some(binding) = pipeline.bind(device, queue, &mut encoder, images, handle)
                    else {
                        // Keep mip uploads for images already admitted, but
                        // leave the entire overlay untouched for GL.
                        queue.submit([encoder.finish()]);
                        return None;
                    };
                    entry.insert(binding);
                }
            }
        }
        // The previous frame may have used GL. IN_UPLOAD then describes
        // only a subset of the changes since the last native draw.
        if frame.vertices != 0 {
            if canvas.is_some() {
                queue.write_buffer(&pipeline.camera, 0, bytemuck::bytes_of(&frame.camera));
            }
            for (slot, values) in batch.streams.iter().enumerate() {
                let len = frame.vertices * FORMATS[slot].size() as usize;
                let Some(bytes) = bytemuck::cast_slice::<f32, u8>(values).get(..len) else {
                    queue.submit([encoder.finish()]);
                    return None;
                };
                if slot != 0 || canvas.is_some() {
                    queue.write_buffer(&pipeline.streams[slot], 0, bytes);
                }
            }
        }
        Some((frame, encoder))
    }

    fn encode(
        &self,
        encoder: &mut CommandEncoder,
        pipeline: &Pipeline,
        matrices: &BindGroup,
        positions: &Buffer,
        [width, height]: [u32; 2],
        target: &TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("battle HUD"),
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
        if !self.runs.is_empty() {
            pass.set_viewport(0., 0., width as f32, height as f32, 0., 1.);
            pass.set_pipeline(&pipeline.render);
            pass.set_bind_group(0, matrices, &[]);
            pass.set_vertex_buffer(0, positions.slice(..));
            for (slot, stream) in pipeline.streams.iter().enumerate().skip(1) {
                pass.set_vertex_buffer(slot as u32, stream.slice(..));
            }
            pass.set_index_buffer(pipeline.indices.slice(..), IndexFormat::Uint16);
            for run in &self.runs {
                pass.set_bind_group(1, &self.bindings[&run.map], &[]);
                pass.set_bind_group(2, &self.bindings[&run.mask], &[]);
                // One instance per run. Its first instance carries the
                // flags without changing uniform storage per draw.
                let first = u32::from(run.masked) | u32::from(run.glyphs) << 1;
                pass.draw_indexed(run.indices.clone(), 0, first..first + 1);
            }
        }
    }
}

impl Pipeline {
    fn bind(
        &self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        images: &mut Images,
        handle: i32,
    ) -> Option<BindGroup> {
        let clamp = images.clamp(handle);
        let view = if let Some(view) = images.shared(handle) {
            view.clone()
        } else {
            let image = images.take(handle)?;
            if clamp {
                let size = [image.width, image.height];
                if size.contains(&0)
                    || image.width.max(image.height) > device.limits().max_texture_dimension_2d
                    || image.base.len() != image.width as usize * image.height as usize * 4
                {
                    return None;
                }
                let texture = materials::texture(
                    device,
                    "HUD reticle",
                    size,
                    materials::COLOR,
                    TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    1,
                );
                materials::write(queue, &texture, &image.base);
                texture.create_view(&Default::default())
            } else {
                materials::upload_image(device, queue, encoder, &self.mip_filter, image).ok()?
            }
        };
        Some(device.create_bind_group(&BindGroupDescriptor {
            label: Some("HUD image"),
            layout: &self.image,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(if clamp {
                        &self.clamp
                    } else {
                        &self.repeat
                    }),
                },
            ],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(rows: &[[f64; hud::GROUP]]) -> Vec<f64> {
        let mut values = vec![0.; hud::IN_FIRST_GROUP];
        values[hud::IN_GROUPS] = rows.len() as f64;
        values[hud::IN_VIEWPORT..hud::IN_FIRST_GROUP].copy_from_slice(&[64., 4.]);
        for slot in 0..2 {
            let at = hud::IN_CAMERA + slot * UNIFORM;
            values[at] = slot as f64;
            values[at + 1] = f64::from(TYPE_MAT4);
            for i in 0..4 {
                values[at + 2 + i * 5] = 1.;
            }
        }
        values.extend_from_slice(rows.as_flattened());
        values
    }

    #[test]
    fn group_order_offsets_and_loading_images_follow_the_published_batch() {
        let data = input(&[
            [12., 6., 5., 3., 1.],
            [18., 6., -1., 9., 1.],
            [24., 6., 6., -1., 1.],
            [30., 0., 8., 3., 0.],
            [0., 6., 2., 2., 0.],
        ]);
        let mut runs = Vec::new();
        let frame = Frame::read(&data, &mut runs).unwrap();
        assert_eq!(frame.vertices, 12);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].indices, 12..18);
        assert_eq!((runs[0].map, runs[0].mask, runs[0].masked), (5, 3, true));
        assert_eq!(runs[1].indices, 0..6);
        assert!(!runs[1].masked);
        assert_eq!(Frame::read(&input(&[]), &mut runs).unwrap().vertices, 0);
        assert!(runs.is_empty());
    }

    #[test]
    fn matrices_use_uniform_slots_and_draw_ranges_must_fit() {
        let mut data = input(&[[0., 6., 5., 3., 1.]]);
        data[hud::IN_CAMERA] = 1.;
        data[hud::IN_CAMERA + 2 + 12] = 7.25;
        data[hud::IN_CAMERA + UNIFORM] = 0.;
        let mut runs = Vec::new();
        let frame = Frame::read(&data, &mut runs).unwrap();
        assert_eq!(frame.camera[0][12], 0.);
        assert_eq!(frame.camera[1][12], 7.25);
        data[hud::IN_CAMERA + UNIFORM] = 1.;
        assert!(Frame::read(&data, &mut runs).is_none());
        data[hud::IN_CAMERA + UNIFORM] = 0.;
        data[hud::IN_FIRST_GROUP] = (hud::QUADS * 6) as f64;
        assert!(Frame::read(&data, &mut runs).is_none());
    }

    /// One shared map image, dark at its left edge and clear at its right, drawn up to its
    /// right edge as a scope's quarter is: only the repeating handle shows the left edge.
    #[test]
    #[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
    fn a_clamped_map_image_ends_at_its_edge_and_a_repeating_one_wraps() {
        let instance = Instance::new(InstanceDescriptor {
            backends: if cfg!(target_os = "macos") { Backends::METAL } else { Backends::VULKAN },
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let pipeline = Pipeline::new(&device);
        let art = materials::texture(
            &device, "shared scope", [4, 1], materials::COLOR, TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST, 1,
        );
        materials::write(&queue, &art, &[[0u8, 0, 0, 255], [0; 4], [0; 4], [0; 4]].concat());
        let alphas = [false, true].map(|clamp| {
            let mut images = Images::default();
            images.enable();
            images.insert(3, 1, 1, &[255; 4]);
            images.material(8, 0, clamp);
            images.resolve(&[art.create_view(&Default::default())]);
            let texture = materials::texture(
                &device, "scope readback", [64, 4], materials::COLOR, TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC, 1,
            );
            let data = input(&[[0., 6., 8., 3., 0.]]);
            let position = [-1., -1., -0.5, 1., -1., -0.5, -1., 1., -0.5, 1., 1., -0.5];
            let uv = [0., 0.5, 1., 0.5, 0., 0.5, 1., 0.5];
            let mask = [[0.5f32; 2]; 4];
            let tint = [[1f32; 4]; 4];
            let batch = Batch { input: &data, streams: [&position, &uv, mask.as_flattened(), tint.as_flattened()] };
            assert!(Resident::default().draw_batch(
                &device, &queue, &pipeline, batch, &mut images, &texture.create_view(&Default::default()),
            ));
            let buffer = device.create_buffer(&BufferDescriptor {
                label: Some("scope pixels"), size: 256 * 4, usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST, mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                TexelCopyBufferInfo { buffer: &buffer, layout: TexelCopyBufferLayout { bytes_per_row: Some(256), ..Default::default() } },
                texture.size(),
            );
            queue.submit([encoder.finish()]);
            buffer.slice(..).map_async(MapMode::Read, |result| result.unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            let pixels = buffer.slice(..).get_mapped_range().unwrap();
            // Alpha across the first row: the outer edge, the middle and the inner edge.
            [0, 32, 63].map(|x| pixels[x * 4 + 3])
        });
        assert!(alphas[0][2] > 100, "repeating: {alphas:?}");
        assert_eq!((alphas[1][2], alphas[1][1], alphas[0][1]), (0, 0, 0), "{alphas:?}");
        assert_eq!(alphas[1][0], 255, "{alphas:?}");
    }

    /// The glyph texture reaches this renderer whole: the first letter, and one drawn later.
    #[test]
    #[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
    fn our_own_letters_are_copied_exactly_as_a_text_first_needs_them() {
        let instance = Instance::new(InstanceDescriptor {
            backends: if cfg!(target_os = "macos") { Backends::METAL } else { Backends::VULKAN },
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let pipeline = Pipeline::new(&device);
        let mut images = Images::default();
        images.enable();
        images.insert(3, 1, 1, &[255; 4]);
        images.glyphs(8);
        let mut resident = Resident::default();
        let texture = materials::texture(
            &device, "letters", [64, 64], materials::COLOR, TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC, 1,
        );
        let mut inked = 0;
        for letter in ["ж", "戦"] {
            let units: Vec<u16> = letter.encode_utf16().collect();
            assert!(bfe_text::glyph(&units, 600, 30., 1.).is_some());
            images.upload_glyphs(&device, &queue);
            // One texel of the corner of the glyph texture to a pixel.
            let side = bfe_text::SIDE;
            let corner = bfe_text::read_pixels(|pixels| {
                (0..64).flat_map(|y| pixels[y * side..y * side + 64].to_vec()).collect::<Vec<u8>>()
            });
            let now = corner.iter().filter(|&&a| a > 0).count();
            assert!(now > inked, "{letter} is not in the corner");
            inked = now;
            let end = 64. / side as f32;
            let mut data = input(&[[0., 6., 8., 3., 0.]]);
            data[hud::IN_VIEWPORT + 1] = 64.;
            let position = [-1., -1., -0.5, 1., -1., -0.5, -1., 1., -0.5, 1., 1., -0.5];
            let uv = [0., 0., end, 0., 0., end, end, end];
            let (mask, tint) = ([[0.5f32; 2]; 4], [[1f32; 4]; 4]);
            let batch = Batch { input: &data, streams: [&position, &uv, mask.as_flattened(), tint.as_flattened()] };
            assert!(resident.draw_batch(
                &device, &queue, &pipeline, batch, &mut images, &texture.create_view(&Default::default()),
            ));
            let buffer = device.create_buffer(&BufferDescriptor {
                label: Some("letter pixels"), size: 256 * 64, usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST, mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                TexelCopyBufferInfo { buffer: &buffer, layout: TexelCopyBufferLayout { bytes_per_row: Some(256), ..Default::default() } },
                texture.size(),
            );
            queue.submit([encoder.finish()]);
            buffer.slice(..).map_async(MapMode::Read, |result| result.unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            let pixels = buffer.slice(..).get_mapped_range().unwrap();
            let most = corner.iter().zip(pixels.iter().skip(3).step_by(4)).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most.unwrap() <= 2, "{letter}: {most:?}");
        }
    }

    #[test]
    #[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
    fn hud_readback_is_bottom_up_masked_and_premultiplied_after_fallback() {
        let instance = Instance::new(InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                Backends::METAL
            } else {
                Backends::VULKAN
            },
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let pipeline = Pipeline::new(&device);
        let mut resident = Resident::default();
        let mut images = Images::default();
        images.enable();
        images.insert(5, 1, 2, &[255, 0, 0, 255, 0, 255, 0, 255]);
        let blue = materials::texture(
            &device,
            "shared map image",
            [1, 1],
            materials::COLOR,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            1,
        );
        materials::write(&queue, &blue, &[0, 0, 255, 128]);
        images.material(8, 0, false);
        images.resolve(&[blue.create_view(&Default::default())]);
        let texture = materials::texture(
            &device,
            "HUD readback",
            [64, 4],
            materials::COLOR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        );
        let target = texture.create_view(&Default::default());

        // GL's lower half, at negative clip Z. The map covers two rows.
        // Clamp must select the right mask texel while repeat selects the left.
        let mut data = input(&[[0., 6., 5., 3., 1.], [0., 6., 8., 8., 0.]]);
        let model = hud::IN_CAMERA + UNIFORM + 2;
        data[model + 5] = 0.5;
        data[model + 13] = -0.5;
        let position = [-1., -1., -0.5, 1., -1., -0.5, -1., 1., -0.5, 1., 1., -0.5];
        let uv = [0.5, 0., 0.5, 0., 0.5, 1., 0.5, 1.];
        let mask = [[1.25, 0.5]; 4];
        let tint = [[0.5, 1., 1., 0.5]; 4];
        let mut draw = |images: &mut Images| {
            let batch = Batch {
                input: &data,
                streams: [&position, &uv, mask.as_flattened(), tint.as_flattened()],
            };
            resident.draw_batch(&device, &queue, &pipeline, batch, images, &target)
        };
        assert!(!draw(&mut images));
        images.insert(3, 1, 1, &[255; 4]);
        assert!(draw(&mut images));
        // Reticle resizing replaces the texture behind the same handle.
        images.insert_clamped(3, 2, 1, &[255, 255, 255, 255, 0, 0, 0, 128]);
        assert!(draw(&mut images));

        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("HUD pixels"),
            size: 64 * 4 * 4,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(256),
                    ..Default::default()
                },
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |result| result.unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        let pixels = buffer.slice(..).get_mapped_range().unwrap();

        // The first layer has alpha 1/4, then blue at 1/4 in front.
        // Quantization of each blend may differ by one across adapters.
        let rows = [[24, 0, 64, 112], [0, 48, 64, 112], [0; 4], [0; 4]];
        for (row, expected) in pixels.as_chunks::<256>().0.iter().zip(rows) {
            for pixel in row.as_chunks::<4>().0 {
                assert!(
                    pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                    "{pixel:?} vs {expected:?}"
                );
            }
        }
    }
}
