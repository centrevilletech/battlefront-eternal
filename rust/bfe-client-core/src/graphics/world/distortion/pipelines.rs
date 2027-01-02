//! The accumulation pass only binds depth. In particular it never samples
//! the field that it is currently writing, even through an unused binding.
use super::Particle;
use crate::graphics::world::{bloom, buffer, COLOR, DEPTH};
use wgpu::*;

pub(super) const SHADER: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("../distortion.wgsl")
);
pub(super) const MIP_SHADER: &str = include_str!("../../mip.wgsl");
pub(super) const ATTRIBUTES: [VertexAttribute; 6] = vertex_attr_array![
    0 => Float32x3, 1 => Float32x4, 2 => Float32x4,
    3 => Float32x3, 4 => Float32x3, 5 => Float32x4
];

pub(super) struct Variant {
    pub(super) blur: RenderPipeline,
    pub(super) composite: RenderPipeline,
    pub(super) downsample: RenderPipeline,
}

pub(in crate::graphics::world) struct Pipelines {
    material: BindGroupLayout,
    pub(super) clamp: Sampler,
    pub(super) scene: BindGroupLayout,
    pub(super) depth: BindGroupLayout,
    pub(super) composite: BindGroupLayout,
    pub(super) field: RenderPipeline,
    pub(super) variants: [Variant; 2],
}

pub(super) fn linear_sampler(device: &Device, mode: AddressMode, anisotropy: u16) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        address_mode_u: mode,
        address_mode_v: mode,
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        anisotropy_clamp: anisotropy.clamp(1, 16),
        ..Default::default()
    })
}

fn binding(binding: u32, ty: BindingType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        ty,
        visibility: ShaderStages::FRAGMENT,
        count: None,
    }
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(device: &Device, camera: &BindGroupLayout) -> Self {
        let image = |binding_index, sample_type| {
            binding(
                binding_index,
                BindingType::Texture {
                    sample_type,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            )
        };
        let float = TextureSampleType::Float { filterable: true };
        let filtering = binding(1, BindingType::Sampler(SamplerBindingType::Filtering));
        let uniform = BindGroupLayoutEntry {
            binding: 0,
            count: None,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        };
        let material = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("distortion mask and settings"),
            entries: &[uniform, filtering, image(2, float)],
        });
        let inputs = [
            image(0, float),
            filtering,
            image(2, TextureSampleType::Depth),
            image(3, float),
        ];
        let layout = |label, entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let scene = layout("refraction snapshot", &inputs[..2]);
        let depth = layout("heat depth", &inputs[2..3]);
        let composite = layout("heat composite", &inputs);
        let stages = |label, bind_group_layouts: &[Option<&BindGroupLayout>]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts,
                immediate_size: 0,
            })
        };
        let effect = |label, source: &BindGroupLayout| {
            stages(label, &[Some(camera), Some(&material), Some(source)])
        };
        let blur_layout = effect("refraction", &scene);
        let field_layout = effect("heat particles", &depth);
        let composite_layout = effect("heat composite", &composite);
        let mip_layout = stages("distortion downsample", &[Some(&scene)]);
        let module = |label, source: &'static str| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(label),
                source: ShaderSource::Wgsl(source.into()),
            })
        };
        let particle = module("distortion", SHADER);
        let mip = module("distortion downsample", MIP_SHADER);
        let instances = [Some(VertexBufferLayout {
            array_stride: std::mem::size_of::<Particle>() as BufferAddress,
            step_mode: VertexStepMode::Instance,
            attributes: &ATTRIBUTES,
        })];
        let make = |layout: &PipelineLayout,
                    module: &ShaderModule,
                    [vs, fs]: [&str; 2],
                    format,
                    blend,
                    instanced: bool,
                    test_depth: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: if instanced { &instances } else { &[] },
                },
                primitive: Default::default(),
                depth_stencil: test_depth.then_some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // The field contains already-weighted signed bends and depth.
        // Its alpha channel is a sum of weights, not alpha-over opacity.
        let sum = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let field = make(
            &field_layout,
            &particle,
            ["heat_particle", "accumulate"],
            bloom::WIDE,
            Some(BlendState {
                color: sum,
                alpha: sum,
            }),
            true,
            false,
        );
        let variants = [COLOR, bloom::WIDE].map(|format| Variant {
            blur: make(
                &blur_layout,
                &particle,
                ["blur_particle", "refraction"],
                format,
                Some(BlendState::ALPHA_BLENDING),
                true,
                true,
            ),
            composite: make(
                &composite_layout,
                &particle,
                ["fullscreen", "composite"],
                format,
                Some(BlendState::ALPHA_BLENDING),
                false,
                false,
            ),
            downsample: make(
                &mip_layout,
                &mip,
                ["triangle", "downsample"],
                format,
                None,
                false,
                false,
            ),
        });
        Self {
            material,
            clamp: linear_sampler(device, AddressMode::ClampToEdge, 1),
            scene,
            depth,
            composite,
            field,
            variants,
        }
    }

    pub(super) fn bind_material(
        &self,
        device: &Device,
        mask: &TextureView,
        repeat: &Sampler,
        settings: [f32; 2],
    ) -> BindGroup {
        let values = [settings[0], settings[1], 0., 0.];
        let uniform = buffer(
            device,
            "distortion settings",
            bytemuck::bytes_of(&values),
            BufferUsages::UNIFORM,
        );
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("distortion material"),
            layout: &self.material,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(repeat),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(mask),
                },
            ],
        })
    }
}
