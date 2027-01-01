//! Optional near-scene contact shadows. Each eye owns its half-resolution
//! visibility and depth pair. Only the final multiply touches scene color.
//! No color copy, motion rewrite, depth replay or temporal buffer is needed.
use super::{bloom, materials, Pipeline, Target, COLOR};
use crate::look::Occlusion;
use wgpu::{util::DeviceExt, *};

const PAIR: TextureFormat = TextureFormat::Rg16Float;

pub(super) struct Pipelines {
    evaluate: RenderPipeline,
    soften: RenderPipeline,
    apply: [RenderPipeline; 2],
}

impl Pipelines {
    fn new(device: &Device) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("screen-space contact shadows"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../camera.wgsl"),
                    include_str!("occlusion.wgsl")
                )
                .into(),
            ),
        });
        let pipeline = |entry, target| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("full"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(target)],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            evaluate: pipeline("evaluate", PAIR.into()),
            soften: pipeline("soften", PAIR.into()),
            apply: [COLOR, bloom::WIDE].map(|format| {
                pipeline(
                    "apply",
                    ColorTargetState {
                        format,
                        blend: Some(BlendState {
                            color: BlendComponent {
                                src_factor: BlendFactor::Zero,
                                dst_factor: BlendFactor::Src,
                                operation: BlendOperation::Add,
                            },
                            alpha: BlendComponent::REPLACE,
                        }),
                        write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                    },
                )
            }),
        }
    }
}

pub(super) struct Images {
    settings: Occlusion,
    evaluate: BindGroup,
    pairs: [TextureView; 2],
    filters: [BindGroup; 2],
    apply: [BindGroup; 2],
}

impl Images {
    fn new(
        device: &Device,
        programs: &Pipelines,
        camera: &Buffer,
        depth: &TextureView,
        settings: Occlusion,
    ) -> Self {
        let size = [depth.texture().width(), depth.texture().height()].map(|n| n.div_ceil(2));
        let pairs = ["contacts", "filtered contacts"].map(|label| {
            materials::texture(
                device,
                label,
                size,
                PAIR,
                TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                1,
            )
            .create_view(&Default::default())
        });
        let params = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("ambient occlusion"),
            usage: BufferUsages::UNIFORM,
            contents: bytemuck::cast_slice(&[
                settings.radius,
                settings.strength,
                settings.power,
                settings.detail,
                settings.sharpness,
                settings.samples as f32,
                f32::from(settings.global),
                0.,
            ]),
        });
        let group = |pipe: &RenderPipeline, entries: &[BindGroupEntry<'_>]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("contact inputs"),
                layout: &pipe.get_bind_group_layout(0),
                entries,
            })
        };
        let view = || BindGroupEntry {
            binding: 0,
            resource: camera.as_entire_binding(),
        };
        let surface = || BindGroupEntry {
            binding: 1,
            resource: BindingResource::TextureView(depth),
        };
        let controls = || BindGroupEntry {
            binding: 2,
            resource: params.as_entire_binding(),
        };
        let image = |i: usize| BindGroupEntry {
            binding: 3,
            resource: BindingResource::TextureView(&pairs[i]),
        };
        let evaluate = group(&programs.evaluate, &[view(), surface(), controls()]);
        let filters = [0, 1].map(|i| group(&programs.soften, &[controls(), image(i)]));
        // Auto layouts are pipeline-specific, including on a change of HDR format.
        let apply = programs.apply.each_ref().map(|pipe| {
            group(
                pipe,
                &[
                    view(),
                    surface(),
                    controls(),
                    image((settings.blur % 2) as usize),
                ],
            )
        });
        Self {
            settings,
            evaluate,
            pairs,
            filters,
            apply,
        }
    }
}

impl Pipeline {
    pub(super) fn shade_contacts(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        target: &Target,
        color: &TextureView,
        settings: Occlusion,
    ) -> usize {
        let programs = self.occlusion.get_or_init(|| Pipelines::new(device));
        let mut cache = target.occlusion.borrow_mut();
        if cache.as_ref().is_none_or(|old| old.settings != settings) {
            *cache = Some(Images::new(
                device,
                programs,
                &self.frames[1].0,
                &target.depth,
                settings,
            ));
        }
        let images = cache.as_ref().unwrap();
        let mut pass = |pipe: &RenderPipeline, group: &BindGroup, dest: &TextureView, load| {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("ambient occlusion"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: dest,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load,
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = LoadOp::Clear(Color::TRANSPARENT);
        pass(
            &programs.evaluate,
            &images.evaluate,
            &images.pairs[0],
            clear,
        );
        for i in 0..settings.blur as usize {
            pass(
                &programs.soften,
                &images.filters[i % 2],
                &images.pairs[1 - i % 2],
                clear,
            );
        }
        let slot = usize::from(color.texture().format() == bloom::WIDE);
        pass(
            &programs.apply[slot],
            &images.apply[slot],
            color,
            LoadOp::Load,
        );
        2 + settings.blur as usize
    }
}
