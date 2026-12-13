//! The textured Low material and the regular water surface use mutually
//! exclusive sequences. Bind each adjacent pair once, independent of the
//! other flipbook's rate, including the wrap from the last frame to zero.
use super::{bloom, materials, COLOR, DEPTH};
use std::cell::OnceCell;
use wgpu::*;

pub(super) const SURFACE: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("draw.wgsl"),
    include_str!("../water.wgsl")
);
pub(super) const CONTACTS: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("draw.wgsl"),
    include_str!("contacts.wgsl")
);
pub(super) const SCREEN: &str = concat!(include_str!("draw.wgsl"), include_str!("screen.wgsl"));

pub(super) struct Variant {
    pub enhanced: RenderPipeline,
    pub multiply: RenderPipeline,
    pub reflection: RenderPipeline,
    pub textured: RenderPipeline,
    pub rings: RenderPipeline,
    pub shore: RenderPipeline,
    pub fog: RenderPipeline,
}

pub(in crate::graphics::world) struct Pipelines {
    pub(super) camera: BindGroupLayout,
    programs: OnceCell<Programs>,
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(_device: &Device, camera: &BindGroupLayout) -> Self {
        Self {
            camera: camera.clone(),
            programs: OnceCell::new(),
        }
    }

    // Dry maps share just the camera layout. Prepare the programs only
    // after admission supplies an actual surface.
    pub(super) fn load(&self, device: &Device) -> &Programs {
        self.programs
            .get_or_init(|| Programs::new(device, &self.camera))
    }

    pub(super) fn loaded(&self) -> &Programs {
        self.programs.get().expect("water admitted before drawing")
    }
}

pub(super) struct Programs {
    pub(super) variants: [Variant; 2],
    pub(super) scene: BindGroupLayout,
    pub(super) material: BindGroupLayout,
    pub(super) bump: BindGroupLayout,
    pub(super) ripple: BindGroupLayout,
    pub(super) resolved: BindGroupLayout,
    pub(super) clamp: Sampler,
    pub(super) empty: TextureView,
    pub(super) no_depth: TextureView,
    pub(super) tint_overlay: RenderPipeline,
    pub(super) tint_output: RenderPipeline,
}

fn layout(device: &Device, label: &str, entries: &[BindGroupLayoutEntry]) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    })
}

fn uniform() -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding: 0,
        count: None,
        visibility: ShaderStages::VERTEX_FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    }
}

fn sampler(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        count: None,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Sampler(SamplerBindingType::Filtering),
    }
}

fn image(binding: u32, depth: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        count: None,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: if depth {
                TextureSampleType::Depth
            } else {
                TextureSampleType::Float { filterable: true }
            },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
    }
}

const MULTIPLY: BlendState = BlendState {
    color: BlendComponent {
        src_factor: BlendFactor::Dst,
        dst_factor: BlendFactor::Zero,
        operation: BlendOperation::Add,
    },
    alpha: BlendComponent {
        src_factor: BlendFactor::Zero,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    },
};

const fn stream(
    stride: BufferAddress,
    step_mode: VertexStepMode,
    attributes: &'static [VertexAttribute],
) -> Option<VertexBufferLayout<'static>> {
    Some(VertexBufferLayout {
        array_stride: stride,
        step_mode,
        attributes,
    })
}

const PLANE: [Option<VertexBufferLayout<'static>>; 1] = [stream(
    20,
    VertexStepMode::Vertex,
    &vertex_attr_array![0 => Float32x3, 1 => Float32x2],
)];
const RINGS: [Option<VertexBufferLayout<'static>>; 3] = [
    stream(
        12,
        VertexStepMode::Vertex,
        &vertex_attr_array![0 => Float32x3],
    ),
    stream(
        8,
        VertexStepMode::Vertex,
        &vertex_attr_array![1 => Float32x2],
    ),
    stream(4, VertexStepMode::Vertex, &vertex_attr_array![2 => Float32]),
];
const PATCHES: [Option<VertexBufferLayout<'static>>; 2] = [
    stream(
        16,
        VertexStepMode::Instance,
        &vertex_attr_array![0 => Float32x4],
    ),
    stream(
        4,
        VertexStepMode::Instance,
        &vertex_attr_array![1 => Float32],
    ),
];

impl Programs {
    fn new(device: &Device, camera: &BindGroupLayout) -> Self {
        let scene = layout(
            device,
            "water eye",
            &[
                uniform(),
                sampler(1),
                image(2, true),
                image(3, false),
                image(4, false),
                sampler(5),
            ],
        );
        let material = layout(
            device,
            "water material",
            &[uniform(), image(2, false), image(3, false), image(4, false)],
        );
        let bump = layout(device, "water bump", &[image(0, false), image(1, false)]);
        let ripple = layout(device, "water wake", &[image(0, false)]);
        let resolved = layout(device, "underwater post input", &[image(0, false)]);
        let stages = |label, bind_group_layouts: &[Option<&BindGroupLayout>]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts,
                immediate_size: 0,
            })
        };
        let water_layout = stages(
            "water",
            &[Some(camera), Some(&material), Some(&bump), Some(&scene)],
        );
        let contact_layout = stages(
            "water contacts",
            &[Some(camera), Some(&scene), Some(&ripple)],
        );
        let screen_layout = stages("underwater", &[Some(&scene)]);
        let post_layout = stages(
            "underwater after reconstruction",
            &[Some(&scene), Some(&resolved)],
        );
        let module = |label, source: &'static str| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(label),
                source: ShaderSource::Wgsl(source.into()),
            })
        };
        let water = module("water", SURFACE);
        let contacts = module("water contacts", CONTACTS);
        let screen = module("underwater", SCREEN);

        let pipeline = |layout: &PipelineLayout,
                        module: &ShaderModule,
                        [vs, fs]: [&str; 2],
                        format,
                        blend,
                        buffers: &[Option<VertexBufferLayout<'_>>],
                        topology,
                        write_depth: Option<bool>| {
            let color = Some(ColorTargetState {
                format,
                blend,
                write_mask: ColorWrites::ALL,
            });
            let velocity = Some(ColorTargetState {
                format: TextureFormat::Rg16Float,
                blend: None,
                write_mask: if write_depth == Some(true) {
                    ColorWrites::ALL
                } else {
                    ColorWrites::empty()
                },
            });
            let targets = [color, velocity];
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: if write_depth.is_some() {
                        &targets
                    } else {
                        &targets[..1]
                    },
                }),
                primitive: PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: write_depth.map(|write| DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let list = PrimitiveTopology::TriangleList;
        let alpha = Some(BlendState::ALPHA_BLENDING);
        let variants = [COLOR, bloom::WIDE].map(|format| {
            let surface = |fs, blend, write| {
                pipeline(
                    &water_layout,
                    &water,
                    ["vertex", fs],
                    format,
                    blend,
                    &PLANE,
                    list,
                    Some(write),
                )
            };
            Variant {
                enhanced: surface("enhanced", None, true),
                multiply: surface("multiply_tint", Some(MULTIPLY), true),
                reflection: surface("low_reflection", alpha, false),
                textured: surface("textured", alpha, true),
                rings: pipeline(
                    &contact_layout,
                    &contacts,
                    ["ring", "ring_color"],
                    format,
                    alpha,
                    &RINGS,
                    list,
                    Some(false),
                ),
                shore: pipeline(
                    &contact_layout,
                    &contacts,
                    ["shore", "shore_color"],
                    format,
                    alpha,
                    &PATCHES,
                    PrimitiveTopology::TriangleStrip,
                    Some(false),
                ),
                fog: pipeline(
                    &screen_layout,
                    &screen,
                    ["screen", "fog"],
                    format,
                    None,
                    &[],
                    list,
                    None,
                ),
            }
        });
        let tint_overlay = pipeline(
            &screen_layout,
            &screen,
            ["screen", "tint"],
            COLOR,
            alpha,
            &[],
            list,
            None,
        );
        let tint_output = pipeline(
            &post_layout,
            &screen,
            ["screen", "tint_resolved"],
            COLOR,
            None,
            &[],
            list,
            None,
        );
        let empty = |format| {
            materials::texture(
                device,
                "inactive water input",
                [1; 2],
                format,
                TextureUsages::TEXTURE_BINDING,
                1,
            )
            .create_view(&Default::default())
        };
        Self {
            variants,
            scene,
            material,
            bump,
            ripple,
            resolved,
            clamp: filtered(device, AddressMode::ClampToEdge, 1),
            empty: empty(COLOR),
            no_depth: empty(DEPTH),
            tint_overlay,
            tint_output,
        }
    }
}

pub(super) fn filtered(device: &Device, mode: AddressMode, anisotropy: u16) -> Sampler {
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
