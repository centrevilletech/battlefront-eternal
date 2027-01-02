//! Reuse the world's camera, texture sampler, depth and motion formats.
//! Create variants on first admission of maps with those plants.
use super::{bloom, COLOR, DEPTH};
use bfe_render::static_cards::VERTEX;
use std::cell::OnceCell;
use wgpu::*;

pub(super) const SCENE: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("mask.wgsl"),
    include_str!("cards.wgsl"),
    include_str!("../foliage.wgsl")
);
pub(super) const CASTER: &str = concat!(
    include_str!("../sun.wgsl"),
    include_str!("cards.wgsl"),
    include_str!("caster.wgsl")
);

pub(super) const ATTRIBUTES: [VertexAttribute; 6] = vertex_attr_array![
    0 => Float32x3, 1 => Float32x4, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4, 5 => Float32
];
const IDS: [VertexAttribute; 1] = vertex_attr_array![6 => Uint32];

pub(in crate::graphics::world) struct Pipelines {
    pub(super) plants: BindGroupLayout,
    layout: PipelineLayout,
    shader: OnceCell<ShaderModule>,
    cards: [OnceCell<[RenderPipeline; 2]>; 4],
    canopy: [OnceCell<[RenderPipeline; 2]>; 4],
    shadow: OnceCell<RenderPipeline>,
}

#[derive(Clone, Copy)]
enum Kind {
    Cards,
    Canopy,
    Shadow,
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(
        device: &Device,
        camera: &BindGroupLayout,
        materials: &BindGroupLayout,
    ) -> Self {
        let entries = [0, 1, 2].map(|binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: if binding == 2 {
                    BufferBindingType::Storage { read_only: true }
                } else {
                    BufferBindingType::Uniform
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        let plants = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("foliage view, class and placements"),
            entries: &entries,
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("foliage layout"),
            bind_group_layouts: &[Some(camera), Some(materials), Some(&plants)],
            immediate_size: 0,
        });
        Self {
            plants,
            layout,
            shader: OnceCell::new(),
            cards: Default::default(),
            canopy: Default::default(),
            shadow: OnceCell::new(),
        }
    }

    pub(super) fn prepare(&self, device: &Device, cards: bool, canopy: bool, samples: u32) {
        let index = samples.ilog2() as usize;
        let shader = self.shader.get_or_init(|| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some("foliage"),
                source: ShaderSource::Wgsl(SCENE.into()),
            })
        });
        let color = |kind| {
            [COLOR, bloom::WIDE].map(|format| {
                self.build(
                    device,
                    shader,
                    kind,
                    samples,
                    &[Some(format.into()), Some(TextureFormat::Rg16Float.into())],
                )
            })
        };
        if cards {
            self.cards[index].get_or_init(|| color(Kind::Cards));
            self.shadow.get_or_init(|| {
                let depth = device.create_shader_module(ShaderModuleDescriptor {
                    label: Some("foliage sun depth"),
                    source: ShaderSource::Wgsl(CASTER.into()),
                });
                self.build(device, &depth, Kind::Shadow, 1, &[])
            });
        }
        if canopy {
            self.canopy[index].get_or_init(|| color(Kind::Canopy));
        }
    }

    fn build(
        &self,
        device: &Device,
        shader: &ShaderModule,
        kind: Kind,
        samples: u32,
        targets: &[Option<ColorTargetState>],
    ) -> RenderPipeline {
        let (label, vertex, fragment) = match kind {
            Kind::Cards => ("grass and leaves", "vertex", "fragment"),
            Kind::Canopy => ("near canopy", "canopy", "tree_fragment"),
            Kind::Shadow => ("foliage caster", "card_shadow", "fragment"),
        };
        let buffers = [
            Some(VertexBufferLayout {
                array_stride: size_of::<[f32; VERTEX]>() as BufferAddress,
                step_mode: VertexStepMode::Vertex,
                attributes: &ATTRIBUTES,
            }),
            Some(VertexBufferLayout {
                array_stride: size_of::<u32>() as BufferAddress,
                step_mode: VertexStepMode::Instance,
                attributes: &IDS,
            }),
        ];
        let canopy = matches!(kind, Kind::Canopy);
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&self.layout),
            vertex: VertexState {
                module: shader,
                entry_point: Some(vertex),
                compilation_options: Default::default(),
                buffers: if canopy { &[] } else { &buffers },
            },
            primitive: PrimitiveState {
                topology: if canopy {
                    PrimitiveTopology::TriangleStrip
                } else {
                    PrimitiveTopology::TriangleList
                },
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: if matches!(kind, Kind::Shadow) {
                    DepthBiasState {
                        constant: 2,
                        slope_scale: 1.5,
                        clamp: 0.,
                    }
                } else {
                    DepthBiasState::default()
                },
            }),
            multisample: MultisampleState {
                count: samples,
                alpha_to_coverage_enabled: samples > 1,
                ..Default::default()
            },
            fragment: Some(FragmentState {
                module: shader,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets,
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    pub(super) fn cards(&self, wide: bool, samples: u32) -> Option<&RenderPipeline> {
        self.cards[samples.ilog2() as usize]
            .get()
            .map(|p| &p[usize::from(wide)])
    }

    pub(super) fn canopy(&self, wide: bool, samples: u32) -> Option<&RenderPipeline> {
        self.canopy[samples.ilog2() as usize]
            .get()
            .map(|p| &p[usize::from(wide)])
    }

    pub(super) fn shadow(&self) -> Option<&RenderPipeline> {
        self.shadow.get()
    }
}
