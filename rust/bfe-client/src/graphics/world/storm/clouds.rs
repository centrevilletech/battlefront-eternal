//! The panorama and its noise field live for the map. Storm lighting is
//! applied while sampling the panorama, independently of capture cadence.
use super::{materials, publication::Capture, Pipelines, Sky, COLOR};
use bfe_environment::random::Random;
use wgpu::{util::DeviceExt, *};

pub(super) const SIZE: [u32; 2] = [768, 384];
const SIDE: u32 = 64;

pub(super) fn noise() -> Vec<u8> {
    let mut random = Random::new(8217);
    (0..SIDE.pow(3))
        .map(|_| (random.next() * 255.) as u8)
        .collect()
}

pub(super) struct Panorama {
    pub view: TextureView,
    data: Buffer,
    field: BindGroup,
    pub last: Option<Capture>,
}

impl Panorama {
    pub(super) fn new(device: &Device, queue: &Queue, pipes: &Pipelines) -> Self {
        let field = device.create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some("storm volume noise"),
                size: Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: SIDE,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D3,
                format: TextureFormat::R8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            util::TextureDataOrder::LayerMajor,
            &noise(),
        );
        let repeat = device.create_sampler(&SamplerDescriptor {
            label: Some("storm volume sampling"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let data = device.create_buffer(&BufferDescriptor {
            label: Some("storm cloud capture"),
            size: size_of::<[f32; 8]>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let field = device.create_bind_group(&BindGroupDescriptor {
            label: Some("storm cloud field"),
            layout: &pipes.programs().field,
            entries: &[
                BindGroupEntry {
                    binding: 1,
                    resource: data.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&repeat),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&field.create_view(&Default::default())),
                },
            ],
        });
        let view = materials::texture(
            device,
            "storm panorama",
            SIZE,
            COLOR,
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            1,
        )
        .create_view(&Default::default());
        Self {
            view,
            data,
            field,
            last: None,
        }
    }

    pub(super) fn refresh(&mut self, device: &Device, queue: &Queue, pipes: &Pipelines, sky: Sky) {
        let capture = sky.capture;
        if !capture.due(self.last) {
            return;
        }
        let [x, y, z] = capture.eye.map(|v| v as f32);
        let [u, v] = sky.wind;
        let [dx, dy] = SIZE.map(|n| 1. / n as f32);
        let rows = [x, y, z, capture.time as f32, u, v, dx, dy];
        queue.write_buffer(&self.data, 0, bytemuck::bytes_of(&rows));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("storm clouds"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipes.programs().capture);
            pass.set_bind_group(0, &self.field, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        self.last = Some(capture);
    }
}
