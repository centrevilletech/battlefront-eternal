//! Multisample the opaque mesh, foliage and view-model banks before water,
//! soft particles and refraction need single-sample depth. Reuse the scratch
//! attachments between projections. Each target (including each eye) owns
//! its attachments, while the pipelines are shared by all targets.
use super::*;
use bfe_render::math::Frustum;
use std::{cell::RefCell, collections::HashMap};

pub(super) struct Images {
    color: TextureView,
    motion: TextureView,
    depth: TextureView,
    group: BindGroup,
}

impl Images {
    fn new(device: &Device, layout: &BindGroupLayout, output: &Texture, count: u32) -> Self {
        let image = |format, name| {
            device
                .create_texture(&TextureDescriptor {
                    label: Some(name),
                    format,
                    size: output.size(),
                    mip_level_count: 1,
                    sample_count: count,
                    dimension: TextureDimension::D2,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let color = image(output.format(), "multisample color");
        let motion = image(TextureFormat::Rg16Float, "multisample motion");
        let depth = image(DEPTH, "multisample depth");
        let input = |binding, view| BindGroupEntry {
            binding,
            resource: BindingResource::TextureView(view),
        };
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("covered samples"),
            layout,
            entries: &[input(0, &color), input(1, &motion), input(2, &depth)],
        });
        Self {
            color,
            motion,
            depth,
            group,
        }
    }
}

pub(super) struct Programs {
    layout: PipelineLayout,
    scene: ShaderModule,
    inputs: BindGroupLayout,
    resolve: ShaderModule,
    variants: RefCell<HashMap<(TextureFormat, u32), Variant>>,
}

struct Variant {
    solid: [RenderPipeline; 2],
    resolve: RenderPipeline,
}

impl Programs {
    pub(super) fn new(device: &Device, layout: PipelineLayout, scene: ShaderModule) -> Self {
        let inputs = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("multisample inputs"),
            entries: &[0, 1, 2].map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: if binding == 2 {
                        TextureSampleType::Depth
                    } else {
                        TextureSampleType::Float { filterable: false }
                    },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: true,
                },
                count: None,
            }),
        });
        let resolve = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("multisample coverage and depth resolve"),
            source: ShaderSource::Wgsl(include_str!("msaa.wgsl").into()),
        });
        Self {
            layout,
            scene,
            inputs,
            resolve,
            variants: Default::default(),
        }
    }

    fn variant(&self, device: &Device, format: TextureFormat, count: u32) -> Variant {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("multisample resolve"),
            bind_group_layouts: &[Some(&self.inputs)],
            immediate_size: 0,
        });
        let resolve = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("multisample resolve"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &self.resolve,
                entry_point: Some("fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &self.resolve,
                entry_point: Some("resolve"),
                compilation_options: Default::default(),
                targets: &[format, TextureFormat::Rg16Float].map(|format| {
                    Some(ColorTargetState {
                        format,
                        blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })
                }),
            }),
            multiview_mask: None,
            cache: None,
        });
        let solid = std::array::from_fn(|animated| {
            geometry_pipeline(
                device,
                &self.layout,
                &self.scene,
                format,
                GeometryPass {
                    animated,
                    phase: SOLID,
                    samples: count,
                    opaque: None,
                },
            )
        });
        Variant { solid, resolve }
    }
}

fn attachment(view: &TextureView, load: LoadOp<Color>) -> Option<RenderPassColorAttachment<'_>> {
    Some(RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: Operations {
            load,
            store: StoreOp::Store,
        },
    })
}

fn clear_depth(view: &TextureView) -> Option<RenderPassDepthStencilAttachment<'_>> {
    Some(RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(Operations {
            load: LoadOp::Clear(1.),
            store: StoreOp::Store,
        }),
        stencil_ops: None,
    })
}

impl Pipeline {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_opaque_msaa(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        world: &Resident,
        target: &Target,
        color: &TextureView,
        depth: &TextureView,
        frustum: &Frustum,
        camera: &[f32; 244],
        lighting: &BindGroup,
        bank: usize,
        first: bool,
        count: u32,
    ) -> usize {
        let view = bank == 2;
        let format = color.texture().format();
        let mut cache = target.samples.borrow_mut();
        if cache.as_ref().is_none_or(|v| {
            v.color.texture().sample_count() != count || v.color.texture().format() != format
        }) {
            *cache = Some(Images::new(
                device,
                &self.sampling.inputs,
                color.texture(),
                count,
            ));
        }
        let images = cache.as_ref().unwrap();
        let mut variants = self.sampling.variants.borrow_mut();
        let variant = variants
            .entry((format, count))
            .or_insert_with(|| self.sampling.variant(device, format, count));
        let mut draws = 0;
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("multisample solids"),
                timestamp_writes: self.timing.scene_pass(first, false),
                color_attachments: &[
                    attachment(&images.color, LoadOp::Clear(Color::TRANSPARENT)),
                    attachment(&images.motion, LoadOp::Clear(Color::TRANSPARENT)),
                ],
                depth_stencil_attachment: clear_depth(&images.depth),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.frames[bank].1, &[]);
            pass.set_bind_group(2, lighting, &[]);
            pass.set_bind_group(3, world.lamps.group(&self.lamps), &[]);
            if !view {
                pass.set_pipeline(&variant.solid[0]);
                for mesh in &world.meshes[bank][SOLID] {
                    if mesh.near {
                        draws += mesh.draw_level(&mut pass, frustum, false, Some(camera));
                    }
                }
            }
            let actors = &world.actors[bank - 1][SOLID];
            if !actors.is_empty() {
                pass.set_pipeline(&variant.solid[1]);
                world.draw_actors(&mut pass, view, SOLID, true);
                draws += actors.len();
            }
            if !view {
                draws += world.foliage.draw_msaa(
                    device,
                    &mut pass,
                    &self.foliage,
                    format == bloom::WIDE,
                    count,
                );
            }
        }
        let load = |clear| {
            if first {
                LoadOp::Clear(clear)
            } else {
                LoadOp::Load
            }
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("resolve opaque edges over the distant bank"),
            color_attachments: &[
                attachment(color, load(BACKGROUND)),
                attachment(&target.motion, load(Color::TRANSPARENT)),
            ],
            depth_stencil_attachment: clear_depth(depth),
            ..Default::default()
        });
        if first {
            pass.set_bind_group(0, &self.frames[bank].1, &[]);
            pass.set_bind_group(2, lighting, &[]);
            pass.set_bind_group(3, world.lamps.group(&self.lamps), &[]);
            draws += self.draw_sky(&mut pass, world, format == bloom::WIDE, frustum);
        }
        pass.set_pipeline(&variant.resolve);
        pass.set_bind_group(0, &images.group, &[]);
        pass.draw(0..3, 0..1);
        draws + 1
    }
}
