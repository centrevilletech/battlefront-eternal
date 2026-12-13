//! Retain the camera and soft-depth layouts without compiling the ocean
//! programs on maps that cannot draw a sea.
use crate::graphics::world::{bloom, COLOR, DEPTH};
use std::cell::OnceCell;
use wgpu::*;

pub(super) const SHADER: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("../ocean.wgsl")
);

pub(in crate::graphics::world) struct Pipelines {
    pub(super) camera: BindGroupLayout,
    depth: BindGroupLayout,
    programs: OnceCell<Programs>,
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(
        camera: &BindGroupLayout,
        depth: &BindGroupLayout,
    ) -> Self {
        Self {
            camera: camera.clone(),
            depth: depth.clone(),
            programs: OnceCell::new(),
        }
    }

    pub(super) fn load(&self, device: &Device) -> &Programs {
        self.programs
            .get_or_init(|| Programs::new(device, &self.camera, &self.depth))
    }

    pub(super) fn loaded(&self) -> &Programs {
        self.programs.get().expect("sea admitted before drawing")
    }
}

pub(super) struct Programs {
    pub shared: BindGroupLayout,
    pub classic: Material,
    pub dry: Material,
    pub storm: Material,
    pub spray: [RenderPipeline; 2],
}

pub(super) struct Material {
    pub layout: BindGroupLayout,
    pub sampler: Sampler,
    pub variants: [RenderPipeline; 2],
}

pub(super) fn image(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

pub(super) fn sampler(binding: u32, value: &Sampler) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::Sampler(value),
    }
}

pub(super) fn texture_entry(binding: u32, dimension: TextureViewDimension) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        count: None,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: dimension,
            multisampled: false,
        },
    }
}

pub(super) fn sampler_entry() -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding: 1,
        visibility: ShaderStages::FRAGMENT,
        count: None,
        ty: BindingType::Sampler(SamplerBindingType::Filtering),
    }
}

pub(super) fn filtered(
    device: &Device,
    name: &str,
    u: AddressMode,
    v: AddressMode,
    anisotropy: u16,
) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        label: Some(name),
        address_mode_u: u,
        address_mode_v: v,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        anisotropy_clamp: anisotropy,
        ..Default::default()
    })
}

impl Programs {
    fn new(device: &Device, camera: &BindGroupLayout, depth: &BindGroupLayout) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("ocean and crest spray"),
            source: ShaderSource::Wgsl(SHADER.into()),
        });
        let shared = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("ocean look and occupancy"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    count: None,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                },
                BindGroupLayoutEntry {
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ..texture_entry(1, TextureViewDimension::D2)
                },
            ],
        });
        let buffers = [
            Some(VertexBufferLayout {
                array_stride: 12,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![0 => Float32x3],
            }),
            Some(VertexBufferLayout {
                array_stride: 16,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![1 => Float32x4],
            }),
        ];
        let make = |material: &BindGroupLayout, vs: &str, fs: &str, spray: bool| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(fs),
                bind_group_layouts: &[Some(camera), Some(&shared), Some(material)],
                immediate_size: 0,
            });
            [COLOR, bloom::WIDE].map(|format| {
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(fs),
                    layout: Some(&layout),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers: if spray { &buffers } else { &buffers[..1] },
                    },
                    // The sea remains visible from below the gameplay level.
                    primitive: PrimitiveState {
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(!spray),
                        depth_compare: Some(CompareFunction::LessEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(FragmentState {
                        module: &module,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets: &[
                            Some(ColorTargetState {
                                format,
                                blend: spray.then_some(BlendState::ALPHA_BLENDING),
                                write_mask: ColorWrites::ALL,
                            }),
                            Some(ColorTargetState {
                                format: TextureFormat::Rg16Float,
                                blend: None,
                                write_mask: if spray {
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
            })
        };
        let material = |vs, fs, u, v, entries: &[BindGroupLayoutEntry]| {
            let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(fs),
                entries,
            });
            let sampler = filtered(device, fs, u, v, 1);
            let variants = make(&layout, vs, fs, false);
            Material {
                layout,
                sampler,
                variants,
            }
        };
        use AddressMode::{ClampToEdge, Repeat};
        use TextureViewDimension::{Cube, D2};
        let classic = material(
            "classic",
            "textured",
            Repeat,
            Repeat,
            &[sampler_entry(), texture_entry(2, D2), texture_entry(3, D2)],
        );
        let dry = material(
            "enhanced",
            "dry",
            ClampToEdge,
            ClampToEdge,
            &[sampler_entry(), texture_entry(4, Cube)],
        );
        let storm = material(
            "enhanced",
            "storm",
            Repeat,
            ClampToEdge,
            &[sampler_entry(), texture_entry(5, D2)],
        );
        let spray = make(depth, "spray", "droplets", true);
        Self {
            shared,
            classic,
            dry,
            storm,
            spray,
        }
    }
}
