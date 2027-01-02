//! The basin, jet and spray draws use the same camera and effect parameters.
//! A scene binding always points outside the current render attachment.
use super::{bloom, Layer, Values, COLOR, DEPTH};
use std::sync::OnceLock;
use wgpu::*;

pub(super) const SHADER: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("../fountains.wgsl"),
    include_str!("basins.wgsl"),
    include_str!("streams.wgsl"),
    include_str!("particles.wgsl"),
    include_str!("spray.wgsl"),
);
pub(super) const MIP_SHADER: &str = include_str!("../../mip.wgsl");

const POINT: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: 12,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![0 => Float32x3],
})];
const SEED: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: 16,
    step_mode: VertexStepMode::Instance,
    attributes: &vertex_attr_array![0 => Float32x4],
})];
const ROPE: [Option<VertexBufferLayout<'static>>; 2] = [
    Some(VertexBufferLayout {
        array_stride: 8,
        step_mode: VertexStepMode::Vertex,
        attributes: &vertex_attr_array![0 => Float32x2],
    }),
    Some(VertexBufferLayout {
        array_stride: 16,
        step_mode: VertexStepMode::Instance,
        attributes: &vertex_attr_array![1 => Float32x4],
    }),
];

pub(in crate::graphics::world) struct Pipelines {
    layout: PipelineLayout,
    material: BindGroupLayout,
    scene: BindGroupLayout,
    pub(super) clamp: Sampler,
    compiled: OnceLock<Compiled>,
}

pub(super) struct Compiled {
    pub mist: RenderPipeline,
    pub variants: [Variant; 2],
}

pub(super) struct Variant {
    pub mip: RenderPipeline,
    pub basin: RenderPipeline,
    pub composite: RenderPipeline,
    pub splash: RenderPipeline,
    particles: RenderPipeline,
    ropes: RenderPipeline,
    film: RenderPipeline,
    core: RenderPipeline,
}

impl Variant {
    pub(super) fn surface(&self, layer: Layer) -> &RenderPipeline {
        match layer {
            Layer::Rings | Layer::Drops(_) => &self.particles,
            Layer::Ropes(_) => &self.ropes,
            Layer::Film(_) => &self.film,
            Layer::Core => &self.core,
            Layer::Mist(_) => unreachable!("the mist has its own half-size pass"),
        }
    }
}

fn sampler(device: &Device, mode: AddressMode, anisotropy: u16) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        address_mode_u: mode,
        address_mode_v: mode,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        anisotropy_clamp: anisotropy,
        ..Default::default()
    })
}

fn binding(binding: u32, ty: BindingType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        ty,
        count: None,
        visibility: ShaderStages::FRAGMENT,
    }
}

pub(super) fn texture(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

pub(super) fn filter(binding: u32, sampler: &Sampler) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::Sampler(sampler),
    }
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(device: &Device, camera: &BindGroupLayout) -> Self {
        let image = |i, sample_type| {
            binding(
                i,
                BindingType::Texture {
                    sample_type,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            )
        };
        let float = TextureSampleType::Float { filterable: true };
        let filtering = BindingType::Sampler(SamplerBindingType::Filtering);
        let material = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("fountain publication and images"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    count: None,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(size_of::<Values>() as BufferAddress),
                    },
                },
                image(1, float),
                image(2, float),
                binding(3, filtering),
                binding(4, filtering),
            ],
        });
        let scene = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("fountain eye"),
            entries: &[image(0, float), image(1, TextureSampleType::Depth)],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("fountain surfaces"),
            bind_group_layouts: &[Some(camera), Some(&material), Some(&scene)],
            immediate_size: 0,
        });
        Self {
            layout,
            material,
            scene,
            clamp: sampler(device, AddressMode::ClampToEdge, 1),
            compiled: OnceLock::new(),
        }
    }

    pub(super) fn bind_material(
        &self,
        device: &Device,
        values: &Buffer,
        atlas: &TextureView,
        foam: &TextureView,
        anisotropy: u16,
    ) -> BindGroup {
        let repeat = sampler(device, AddressMode::Repeat, anisotropy);
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("fountain water and atlas"),
            layout: &self.material,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: values.as_entire_binding(),
                },
                texture(1, atlas),
                texture(2, foam),
                filter(3, &repeat),
                filter(4, &self.clamp),
            ],
        })
    }

    pub(super) fn bind_eye(
        &self,
        device: &Device,
        image: &TextureView,
        depth: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("fountain color and depth"),
            layout: &self.scene,
            entries: &[texture(0, image), texture(1, depth)],
        })
    }

    pub(super) fn compile(&self, device: &Device) -> &Compiled {
        self.compiled.get_or_init(|| {
            let module = |label, source: &'static str| {
                device.create_shader_module(ShaderModuleDescriptor {
                    label: Some(label),
                    source: ShaderSource::Wgsl(source.into()),
                })
            };
            let shader = module("fountain", SHADER);
            let mip = module("scene copy filter", MIP_SHADER);
            let program = Program {
                device,
                layout: &self.layout,
                shader,
                mip,
            };
            Compiled {
                mist: program.make(COLOR, Stage::Mist),
                variants: [COLOR, bloom::WIDE].map(|format| program.variant(format)),
            }
        })
    }

    pub(super) fn ready(&self) -> &Compiled {
        self.compiled.get().expect("prepared fountain map")
    }
}

struct Program<'a> {
    device: &'a Device,
    layout: &'a PipelineLayout,
    shader: ShaderModule,
    mip: ShaderModule,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Stage {
    Basin,
    Particle,
    Rope,
    Film,
    Core,
    Mist,
    Composite,
    Splash,
    Mip,
}

impl Program<'_> {
    fn variant(&self, format: TextureFormat) -> Variant {
        let make = |stage| self.make(format, stage);
        Variant {
            mip: make(Stage::Mip),
            basin: make(Stage::Basin),
            composite: make(Stage::Composite),
            splash: make(Stage::Splash),
            particles: make(Stage::Particle),
            ropes: make(Stage::Rope),
            film: make(Stage::Film),
            core: make(Stage::Core),
        }
    }

    fn make(&self, format: TextureFormat, stage: Stage) -> RenderPipeline {
        use Stage::*;
        let (vertex, fragment, buffers) = match stage {
            Basin => ("basin_vertex", "basin", &POINT[..]),
            Particle => ("particle_vertex", "particle", &SEED[..]),
            Rope => ("rope_vertex", "rope", &ROPE[..]),
            Film => ("film_vertex", "film", &POINT[..]),
            Core => ("column_vertex", "column", &POINT[..]),
            Mist => ("particle_vertex", "mist", &SEED[..]),
            Composite => ("screen", "composite", &[][..]),
            Splash => ("splash_vertex", "splash", &SEED[..]),
            Mip => ("triangle", "downsample", &[][..]),
        };
        let module = if stage == Mip {
            &self.mip
        } else {
            &self.shader
        };
        let topology = if matches!(stage, Particle | Mist | Splash) {
            PrimitiveTopology::TriangleStrip
        } else {
            PrimitiveTopology::TriangleList
        };
        let compare = match stage {
            Mist | Mip => None,
            Composite => Some(CompareFunction::Always),
            _ => Some(CompareFunction::LessEqual),
        };
        let blend = match stage {
            Mip => None,
            Basin | Splash => Some(BlendState::ALPHA_BLENDING),
            Composite => Some(BlendState {
                // The reference spray uses ONE_MINUS_DST_COLOR on RGB and
                // leaves destination alpha untouched.
                color: BlendComponent {
                    src_factor: BlendFactor::OneMinusDst,
                    dst_factor: BlendFactor::OneMinusSrcAlpha,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            }),
            _ => Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        };
        let targets = [
            Some(ColorTargetState {
                format,
                blend,
                write_mask: ColorWrites::ALL,
            }),
            Some(ColorTargetState {
                format: TextureFormat::Rg16Float,
                blend: None,
                write_mask: ColorWrites::empty(),
            }),
        ];
        self.device
            .create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fragment),
                layout: (stage != Mip).then_some(self.layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &targets[..if stage == Splash { 2 } else { 1 }],
                }),
                primitive: PrimitiveState {
                    topology,
                    cull_mode: matches!(stage, Core | Splash).then_some(Face::Back),
                    ..Default::default()
                },
                depth_stencil: compare.map(|func| DepthStencilState {
                    format: DEPTH,
                    depth_compare: Some(func),
                    depth_write_enabled: Some(false),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
    }
}
