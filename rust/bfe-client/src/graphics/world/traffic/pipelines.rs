//! Keep shader compilation lazy for the many missions without flyers.
use super::{Blend, Pose, MODEL_STRIDE};
use crate::graphics::world::{bloom, COLOR, DEPTH};
use std::cell::OnceCell;
use wgpu::*;

pub(super) const SHADER: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("../traffic.wgsl")
);

pub(in crate::graphics::world) struct Pipelines {
    pub(super) camera: BindGroupLayout,
    materials: BindGroupLayout,
    programs: OnceCell<Programs>,
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(
        camera: &BindGroupLayout,
        materials: &BindGroupLayout,
    ) -> Self {
        Self {
            camera: camera.clone(),
            materials: materials.clone(),
            programs: OnceCell::new(),
        }
    }

    pub(super) fn load(&self, device: &Device) -> &Programs {
        self.programs.get_or_init(|| Programs::new(device, self))
    }

    pub(super) fn get(&self) -> &Programs {
        self.programs
            .get()
            .expect("sky traffic uploaded before drawing")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Style {
    Solid,
    Fading,
    Glass,
    Add,
}

impl Style {
    fn entry(self) -> &'static str {
        match self {
            Self::Solid | Self::Fading => "hull",
            Self::Glass => "window",
            Self::Add => "glow",
        }
    }

    pub(super) fn new(blend: Blend, fading: bool) -> Self {
        match blend {
            Blend::Add => Self::Add,
            Blend::Alpha => Self::Glass,
            _ if fading => Self::Fading,
            _ => Self::Solid,
        }
    }

    fn blend(self) -> BlendState {
        if self == Self::Add {
            return BlendState::ADDITIVE;
        }
        // Even a depth-writing Classic hull can still be fading in.
        let alpha = BlendState::ALPHA_BLENDING.color;
        BlendState {
            color: alpha,
            alpha,
        }
    }
}

pub(super) struct Programs {
    pub sky: BindGroupLayout,
    pub sampler: Sampler,
    pub variants: [[RenderPipeline; 4]; 2],
}

impl Programs {
    fn new(device: &Device, pipes: &Pipelines) -> Self {
        let sky = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sky traffic haze"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("sky traffic haze"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("sky traffic"),
            bind_group_layouts: &[Some(&pipes.camera), Some(&pipes.materials), Some(&sky)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("sky traffic"),
            source: ShaderSource::Wgsl(SHADER.into()),
        });
        let variants = [COLOR, bloom::WIDE].map(|format| {
            [Style::Solid, Style::Fading, Style::Glass, Style::Add]
                .map(|style| pipeline(device, &shader, &layout, format, style))
        });
        Self {
            sky,
            sampler,
            variants,
        }
    }
}

fn pipeline(
    device: &Device,
    shader: &ShaderModule,
    layout: &PipelineLayout,
    format: TextureFormat,
    style: Style,
) -> RenderPipeline {
    let vertices = VertexBufferLayout {
        array_stride: (MODEL_STRIDE * size_of::<f32>()) as BufferAddress,
        step_mode: VertexStepMode::Vertex,
        attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
    };
    let poses = VertexBufferLayout {
        array_stride: size_of::<Pose>() as BufferAddress,
        step_mode: VertexStepMode::Instance,
        attributes: &vertex_attr_array![
            3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4,
            7 => Float32x4, 8 => Float32x4, 9 => Float32x4
        ],
    };
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("sky traffic"),
        layout: Some(layout),
        vertex: VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(vertices), Some(poses)],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(style == Style::Solid),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some(style.entry()),
            compilation_options: Default::default(),
            targets: &[
                Some(ColorTargetState {
                    format,
                    blend: Some(style.blend()),
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: TextureFormat::Rg16Float,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                }),
            ],
        }),
        multiview_mask: None,
        cache: None,
    })
}
