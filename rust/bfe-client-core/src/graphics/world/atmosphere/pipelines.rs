//! The vent field has its own RGBA8 target. Only the scene pipelines
//! need both the regular and the wide color variants and a motion attachment.
use super::{bloom, publication::Steam, COLOR, DEPTH};
use wgpu::*;

pub(super) const SHADER: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("../particle_noise.wgsl"),
    include_str!("../atmosphere.wgsl"),
    include_str!("trails.wgsl"),
    include_str!("volume.wgsl"),
);

pub(super) struct Scene {
    pub trails: RenderPipeline,
    pub cards: RenderPipeline,
    pub composite: RenderPipeline,
    pub wisps: RenderPipeline,
}

pub(in crate::graphics::world) struct Pipelines {
    pub(super) material: BindGroupLayout,
    pub(super) field: BindGroupLayout,
    pub(super) steam: BindGroupLayout,
    pub(super) layer: BindGroupLayout,
    pub(super) volume: RenderPipeline,
    pub(super) scene: [Scene; 2],
}

pub(super) const CARDS: [Option<VertexBufferLayout<'static>>; 3] = [
    Some(VertexBufferLayout {
        array_stride: 16,
        step_mode: VertexStepMode::Instance,
        attributes: &vertex_attr_array![0 => Float32x4],
    }),
    Some(VertexBufferLayout {
        array_stride: 8,
        step_mode: VertexStepMode::Instance,
        attributes: &vertex_attr_array![1 => Float32x2],
    }),
    Some(VertexBufferLayout {
        array_stride: 40,
        step_mode: VertexStepMode::Vertex,
        attributes: &vertex_attr_array![2 => Float32x4, 3 => Float32x3, 4 => Float32x3],
    }),
];

const BOX: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: 12,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![0 => Float32x3],
})];

impl Pipelines {
    pub(in crate::graphics::world) fn new(
        device: &Device,
        camera: &BindGroupLayout,
        depth: &BindGroupLayout,
        material: &BindGroupLayout,
    ) -> Self {
        let image = |binding, view_dimension| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let field = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("steam noise"),
            entries: &[
                image(0, TextureViewDimension::D3),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layer = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("steam composite"),
            entries: &[image(2, TextureViewDimension::D2)],
        });
        let steam =
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("steam publication"),
                entries: &[BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(
                            std::mem::size_of::<Steam>() as BufferAddress
                        ),
                    },
                    count: None,
                }],
            });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("map atmosphere"),
            source: ShaderSource::Wgsl(SHADER.into()),
        });

        let layout = |label, group: &BindGroupLayout, vents| {
            let groups = [Some(camera), Some(depth), Some(group), Some(&steam)];
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &groups[..if vents { 4 } else { 3 }],
                immediate_size: 0,
            })
        };
        let square = layout("map haze", material, false);
        let trail = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("rolling dust"),
            bind_group_layouts: &[Some(camera), Some(depth)],
            immediate_size: 0,
        });
        let vapor = layout("steam volume", &field, true);
        let composite = layout("steam composite", &layer, false);
        let smoke = layout("steam wisps", material, true);
        let make = |format,
                    layout: &PipelineLayout,
                    vertex,
                    fragment,
                    buffers: &[Option<VertexBufferLayout<'_>>],
                    cull_mode,
                    blend,
                    compare: Option<CompareFunction>| {
            let targets = [
                Some(ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: TextureFormat::Rg16Float,
                    blend: None,
                    write_mask: ColorWrites::empty(),
                }),
            ];
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: Default::default(),
                },
                primitive: PrimitiveState {
                    topology: if compare.is_some() {
                        PrimitiveTopology::TriangleStrip
                    } else {
                        PrimitiveTopology::TriangleList
                    },
                    cull_mode,
                    ..Default::default()
                },
                depth_stencil: compare.map(|func| DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(func),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &targets[..if compare.is_some() { 2 } else { 1 }],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let alpha = BlendState::ALPHA_BLENDING;
        let over = BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let test = Some(CompareFunction::LessEqual);
        let front = Some(Face::Back);
        // Back faces give a single exit point both outside and inside a vent.
        let volume = make(
            COLOR,
            &vapor,
            "vent",
            "volume",
            &BOX,
            Some(Face::Front),
            over,
            None,
        );
        let scene = [COLOR, bloom::WIDE].map(|format| Scene {
            trails: make(
                format,
                &trail,
                "drift",
                "dust",
                &[Some(VertexBufferLayout {
                    array_stride: size_of::<[f32; 16]>() as BufferAddress,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4],
                })],
                front,
                alpha,
                test,
            ),
            cards: make(format, &square, "square", "haze", &CARDS, None, alpha, test),
            composite: make(
                format,
                &composite,
                "screen",
                "composite",
                &[],
                front,
                over,
                Some(CompareFunction::Always),
            ),
            wisps: make(format, &smoke, "wisp", "smoke", &[], front, alpha, test),
        });
        Self {
            material: material.clone(),
            field,
            steam,
            layer,
            volume,
            scene,
        }
    }
}
