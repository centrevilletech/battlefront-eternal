use crate::graphics::{
    map::Vertex,
    world::{bloom, ADDITIVE, COLOR, DEPTH},
};
use std::cell::OnceCell;
use wgpu::*;

pub(in crate::graphics::world) struct Pipelines {
    camera: BindGroupLayout,
    programs: OnceCell<[[RenderPipeline; 2]; 2]>,
}

impl Pipelines {
    pub(in crate::graphics::world) fn new(camera: &BindGroupLayout) -> Self {
        Self {
            camera: camera.clone(),
            programs: OnceCell::new(),
        }
    }

    pub(super) fn load(&self, device: &Device) {
        self.programs.get_or_init(|| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("skinned lightning"),
                bind_group_layouts: &[Some(&self.camera)],
                immediate_size: 0,
            });
            let shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("skinned lightning"),
                source: ShaderSource::Wgsl(
                    concat!(
                        include_str!("../../camera.wgsl"),
                        include_str!("../shock.wgsl")
                    )
                    .into(),
                ),
            });
            [COLOR, bloom::WIDE].map(|format| {
                [Face::Back, Face::Front]
                    .map(|face| program(device, &layout, &shader, format, face))
            })
        });
    }

    pub(super) fn get(&self, wide: bool, mirrored: bool) -> &RenderPipeline {
        &self
            .programs
            .get()
            .expect("visible shock uploaded before drawing")[usize::from(wide)]
            [usize::from(mirrored)]
    }
}

fn program(
    device: &Device,
    layout: &PipelineLayout,
    shader: &ShaderModule,
    format: TextureFormat,
    face: Face,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("skinned lightning"),
        layout: Some(layout),
        vertex: VertexState {
            module: shader,
            entry_point: Some("skin"),
            compilation_options: Default::default(),
            buffers: &[
                Some(VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as BufferAddress,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                }),
                Some(VertexBufferLayout {
                    array_stride: 12,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![2 => Float32x3],
                }),
                Some(VertexBufferLayout {
                    array_stride: 32,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![3 => Float32x4, 4 => Float32x4],
                }),
            ],
        },
        primitive: PrimitiveState {
            cull_mode: Some(face),
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some("shock"),
            compilation_options: Default::default(),
            targets: &[
                Some(ColorTargetState {
                    format,
                    blend: Some(ADDITIVE),
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: TextureFormat::Rg16Float,
                    blend: None,
                    write_mask: ColorWrites::empty(),
                }),
            ],
        }),
        multiview_mask: None,
        cache: None,
    })
}
