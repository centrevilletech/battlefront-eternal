//! The map owns the volume geometry and the repeating density field. The
//! eye target owns the RGBA8 layer, including its size and sampling binding.
use super::{buffer, materials, publication::Steam, Pipeline, Pipelines, Resident, Target, COLOR};
use bfe_render::{effect_layout, effect_resources};
use wgpu::{util::DeviceExt, *};

pub(super) struct Gpu {
    pub data: Buffer,
    pub bind: BindGroup,
    field: BindGroup,
    vertices: Buffer,
    indices: Buffer,
    count: u32,
}

impl Gpu {
    pub(super) fn new(device: &Device, queue: &Queue, pipes: &Pipelines) -> Result<Self, String> {
        let kind = effect_layout::VOLUME;
        let shape = effect_resources::Descriptor::new(kind, 0, false)?
            .geometry(kind)
            .ok_or("missing steam box")?;
        let field = device.create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some("steam noise"),
                size: Extent3d {
                    width: 32,
                    height: 32,
                    depth_or_array_layers: 32,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D3,
                format: TextureFormat::R8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            util::TextureDataOrder::LayerMajor,
            &effect_resources::steam_noise(),
        );
        let repeat = device.create_sampler(&SamplerDescriptor {
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let field = device.create_bind_group(&BindGroupDescriptor {
            label: Some("steam noise"),
            layout: &pipes.field,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&field.create_view(&Default::default())),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&repeat),
                },
            ],
        });
        let data = device.create_buffer(&BufferDescriptor {
            label: Some("steam vents, wisps and wakes"),
            size: size_of::<Steam>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: Some("steam publication"),
            layout: &pipes.steam,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: data.as_entire_binding(),
            }],
        });
        Ok(Self {
            data,
            bind,
            field,
            vertices: buffer(
                device,
                "steam box",
                bytemuck::cast_slice(&shape.data),
                BufferUsages::VERTEX,
            ),
            indices: buffer(
                device,
                "steam faces",
                bytemuck::cast_slice(&shape.index),
                BufferUsages::INDEX,
            ),
            count: shape.index.len() as u32,
        })
    }
}

pub(in crate::graphics::world) struct SteamTarget {
    view: TextureView,
    pub(super) bind: BindGroup,
}

pub(super) fn half_size(full: [u32; 2]) -> [u32; 2] {
    full.map(|n| n.div_ceil(2).max(1))
}

impl SteamTarget {
    fn new(device: &Device, pipes: &Pipelines, target: &Target) -> Self {
        let size = half_size([target.color.width(), target.color.height()]);
        let view = materials::texture(
            device,
            "half-resolution steam",
            size,
            COLOR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            1,
        )
        .create_view(&Default::default());
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: Some("steam layer"),
            layout: &pipes.layer,
            entries: &[BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(&view),
            }],
        });
        Self { view, bind }
    }
}

impl Resident {
    pub(in crate::graphics::world) fn draw_into(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        pipeline: &Pipeline,
        target: &Target,
    ) -> usize {
        let Some(gpu) = self.steam.as_ref().filter(|_| self.has_steam()) else {
            return 0;
        };
        let pipes = &pipeline.atmosphere;
        let layer = target
            .steam
            .get_or_init(|| SteamTarget::new(device, pipes, target));
        let depth = target.particle_depth.get_or_init(|| {
            pipeline
                .particles
                .bind_depth(device, target.sampled_depth(device))
        });
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("map steam"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &layer.view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipes.volume);
        pass.set_bind_group(0, &pipeline.frames[1].1, &[]);
        pass.set_bind_group(1, depth, &[]);
        pass.set_bind_group(2, &gpu.field, &[]);
        pass.set_bind_group(3, &gpu.bind, &[]);
        pass.set_vertex_buffer(0, gpu.vertices.slice(..));
        pass.set_index_buffer(gpu.indices.slice(..), IndexFormat::Uint16);
        pass.draw_indexed(0..gpu.count, 0, 0..self.volumes);
        1
    }
}
