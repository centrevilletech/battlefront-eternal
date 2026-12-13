//! Only a map showing the Enhanced sky or sea haze needs these pipelines.
//! Preserve scene motion underneath the additive bolt and the haze shell.
use super::{bloom, publication, ADDITIVE, COLOR, DEPTH, MESH_ATTRIBUTES};
use std::sync::OnceLock;
use wgpu::*;

pub(super) const SHADER: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("../storm.wgsl"),
    include_str!("clouds.wgsl"),
);

const HORIZON: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: size_of::<crate::graphics::map::Vertex>() as BufferAddress,
    step_mode: VertexStepMode::Vertex,
    attributes: &MESH_ATTRIBUTES,
})];
pub(super) const BOLT: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: size_of::<publication::Vertex>() as BufferAddress,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32, 3 => Float32, 4 => Float32
    ],
})];
const SPHERE: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: 12,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![0 => Float32x3],
})];

pub(super) struct Scene {
    pub sky: RenderPipeline,
    pub horizon: [RenderPipeline; 2],
    pub bolt: RenderPipeline,
    pub haze: RenderPipeline,
}

pub(super) struct Programs {
    pub field: BindGroupLayout,
    pub image: BindGroupLayout,
    pub capture: RenderPipeline,
    pub scene: [Scene; 2],
}

pub(in crate::graphics::world) struct Pipelines {
    device: Device,
    camera: BindGroupLayout,
    material: BindGroupLayout,
    programs: OnceLock<Programs>,
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(
        device: &Device,
        camera: &BindGroupLayout,
        material: &BindGroupLayout,
    ) -> Self {
        Self {
            device: device.clone(),
            camera: camera.clone(),
            material: material.clone(),
            programs: OnceLock::new(),
        }
    }

    pub(super) fn programs(&self) -> &Programs {
        self.programs
            .get_or_init(|| Programs::new(&self.device, &self.camera, &self.material))
    }
}

fn bindings(
    device: &Device,
    label: &str,
    first: u32,
    size: BufferAddress,
    view_dimension: TextureViewDimension,
) -> BindGroupLayout {
    let entry = |binding, ty| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty,
        count: None,
    };
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[
            entry(
                first,
                BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(size),
                },
            ),
            entry(
                first + 1,
                BindingType::Sampler(SamplerBindingType::Filtering),
            ),
            entry(
                first + 2,
                BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension,
                    multisampled: false,
                },
            ),
        ],
    })
}

#[derive(Clone, Copy)]
enum Draw {
    Sky,
    Horizon(bool),
    Bolt,
    Haze,
}

impl Programs {
    fn new(device: &Device, camera: &BindGroupLayout, material: &BindGroupLayout) -> Self {
        let field = bindings(device, "storm volume", 1, 32, TextureViewDimension::D3);
        let image = bindings(device, "storm picture", 0, 16, TextureViewDimension::D2);
        let layout = |label: &str, groups: &[Option<&BindGroupLayout>]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let clouds = layout("storm clouds", &[Some(&field)]);
        let sky = layout("storm sky", &[Some(camera), Some(&image)]);
        let horizon = layout(
            "storm horizon",
            &[Some(camera), Some(&image), Some(material)],
        );
        let haze = layout("ocean haze", &[Some(camera)]);
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("storm"),
            source: ShaderSource::Wgsl(SHADER.into()),
        });
        let capture = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("storm clouds"),
            layout: Some(&clouds),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("cloud_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("cloud_fragment"),
                compilation_options: Default::default(),
                targets: &[Some(COLOR.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let scene = [COLOR, bloom::WIDE].map(|format| {
            let make = |draw| {
                // GL's blended storm horizons and bolt use the same factors
                // for alpha and RGB. Haze uses ordinary source-over alpha.
                let blended = |add| {
                    let component = if add {
                        ADDITIVE.color
                    } else {
                        BlendState::ALPHA_BLENDING.color
                    };
                    Some(BlendState {
                        color: component,
                        alpha: component,
                    })
                };
                let (vertex, fragment, layout, buffers, blend) = match draw {
                    Draw::Sky => ("sky_vertex", "sky_fragment", &sky, &[][..], None),
                    Draw::Horizon(add) => (
                        "horizon_vertex",
                        "horizon_fragment",
                        &horizon,
                        &HORIZON[..],
                        blended(add),
                    ),
                    Draw::Bolt => (
                        "bolt_vertex",
                        "bolt_fragment",
                        &sky,
                        &BOLT[..],
                        blended(true),
                    ),
                    Draw::Haze => (
                        "haze_vertex",
                        "haze_fragment",
                        &haze,
                        &SPHERE[..],
                        Some(BlendState::ALPHA_BLENDING),
                    ),
                };
                let distant = matches!(draw, Draw::Bolt | Draw::Haze);
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(fragment),
                    layout: Some(layout),
                    vertex: VertexState {
                        module: &shader,
                        entry_point: Some(vertex),
                        compilation_options: Default::default(),
                        buffers,
                    },
                    primitive: PrimitiveState {
                        cull_mode: matches!(draw, Draw::Haze).then_some(Face::Front),
                        ..Default::default()
                    },
                    depth_stencil: Some(DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(if distant {
                            CompareFunction::LessEqual
                        } else {
                            CompareFunction::Always
                        }),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(FragmentState {
                        module: &shader,
                        entry_point: Some(fragment),
                        compilation_options: Default::default(),
                        targets: &[
                            Some(ColorTargetState {
                                format,
                                blend,
                                write_mask: ColorWrites::ALL,
                            }),
                            Some(ColorTargetState {
                                format: TextureFormat::Rg16Float,
                                blend: None,
                                write_mask: if distant {
                                    ColorWrites::empty()
                                } else {
                                    ColorWrites::ALL
                                },
                            }),
                        ],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            Scene {
                sky: make(Draw::Sky),
                horizon: [false, true].map(|add| make(Draw::Horizon(add))),
                bolt: make(Draw::Bolt),
                haze: make(Draw::Haze),
            }
        });
        Self {
            field,
            image,
            capture,
            scene,
        }
    }
}
