//! Expand reduced distant color and unjittered UV motion together. At the
//! projection change the near pass can also start from color alone, keeping
//! motion intact and clearing depth on the full-sized target.
use super::{bloom, materials, DEPTH};
use std::cell::OnceCell;
use wgpu::*;

#[derive(Default)]
pub(super) struct Pipelines {
    expand: [OnceCell<RenderPipeline>; 2],
    backdrop: [OnceCell<RenderPipeline>; 2],
}

impl Pipelines {
    pub(super) fn get(
        &self,
        device: &Device,
        format: TextureFormat,
        backdrop: bool,
    ) -> &RenderPipeline {
        let variants = if backdrop {
            &self.backdrop
        } else {
            &self.expand
        };
        variants[usize::from(format == bloom::WIDE)].get_or_init(|| {
            let module = device.create_shader_module(include_wgsl!("far.wgsl"));
            let mut motion = ColorTargetState::from(TextureFormat::Rg16Float);
            if backdrop {
                motion.write_mask = ColorWrites::empty();
            }
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(if backdrop {
                    "horizon backdrop"
                } else {
                    "distant color and motion"
                }),
                layout: None,
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: backdrop.then_some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(if backdrop { "backdrop" } else { "fragment" }),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into()), Some(motion)],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}

pub(super) struct Scaled {
    pub color: TextureView,
    pub motion: TextureView,
    pub depth: TextureView,
    pub extent: [u32; 2],
    group: BindGroup,
    pipe: RenderPipeline,
}

impl Scaled {
    pub fn prepare<'a>(
        cache: &'a mut Option<Self>,
        device: &Device,
        pipelines: &Pipelines,
        color: &TextureView,
        window: [u32; 2],
        reduced: bool,
    ) -> Option<&'a Self> {
        let scene = [color.texture().width(), color.texture().height()];
        let output = if window.contains(&0) { scene } else { window };
        let extent =
            crate::scene::far_extent(scene.map(|v| v as i32), output.map(|v| v as i32), reduced)
                .map(|v| v as u32);
        if extent == scene {
            *cache = None;
            return None;
        }
        let format = color.texture().format();
        if cache
            .as_ref()
            .is_none_or(|t| t.extent != extent || t.color.texture().format() != format)
        {
            let pipe = pipelines.get(device, format, false).clone();
            let image = |label, format| {
                materials::texture(
                    device,
                    label,
                    extent,
                    format,
                    TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    1,
                )
                .create_view(&Default::default())
            };
            let color = image("distant color", format);
            let motion = image("distant motion", TextureFormat::Rg16Float);
            let depth = image("distant depth", DEPTH);
            let sampler = device.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            });
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("distant bank expansion"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&color),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&motion),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&sampler),
                    },
                ],
            });
            *cache = Some(Self {
                color,
                motion,
                depth,
                extent,
                group,
                pipe,
            });
        }
        cache.as_ref()
    }

    pub fn expand(&self, encoder: &mut CommandEncoder, color: &TextureView, motion: &TextureView) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("expand distant bank"),
            color_attachments: &[color, motion].map(|view| {
                Some(RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipe);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}
