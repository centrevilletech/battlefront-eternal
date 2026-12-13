//! Publish continuous tow paths as independent line segments. This keeps
//! consecutive aircraft separate in a single depth-tested draw per eye.
use super::{bloom, upload, World, COLOR, DEPTH};
use bfe_render::{line_layout::kind, line_resources::Descriptor};
use std::ops::Range;
use wgpu::*;

type Key = [u32; 4];
type Point = [f32; 3];
type Vertex = [Point; 3];

#[derive(Default)]
struct Paths {
    spans: Vec<(Key, Range<usize>)>,
    vertices: Vec<Vertex>,
}

#[derive(Default)]
pub(super) struct Frame {
    previous: Paths,
    current: Paths,
}

impl World {
    pub(super) fn cable_count(&self) -> usize {
        self.cables.current.spans.len()
    }

    pub(crate) fn begin_tethers(&mut self) {
        let frame = &mut self.cables;
        std::mem::swap(&mut frame.previous, &mut frame.current);
        frame.current.spans.clear();
        frame.current.vertices.clear();
    }

    pub(crate) fn tether(&mut self, key: Key, points: &[Point]) {
        if points.len() < 2 || points.iter().flatten().any(|p| !p.is_finite()) {
            return;
        }
        let Frame { previous, current } = &mut self.cables;
        let count = 2 * (points.len() - 1);
        // A quarter-turn adds a wrap point, changing the meaning of the
        // subsequent vertices. Start fresh instead of smearing the cable.
        let old = previous
            .spans
            .iter()
            .find(|(id, range)| *id == key && range.len() == count)
            .map(|(_, range)| &previous.vertices[range.clone()]);
        let color = Descriptor::new(kind::TOW as u32)
            .unwrap()
            .color
            .map(|v| v as f32);
        let start = current.vertices.len();
        current.spans.push((key, start..start + count));
        current.vertices.reserve(count);
        for (i, &p) in points.windows(2).flatten().enumerate() {
            current
                .vertices
                .push([p, old.map_or(p, |v| v[i][0]), color]);
        }
    }
}

#[derive(Default)]
pub(super) struct Resident {
    buffer: Option<Buffer>,
    count: u32,
}

impl Resident {
    pub fn update(&mut self, device: &Device, queue: &Queue, frame: &Frame) -> Result<(), String> {
        let vertices = &frame.current.vertices;
        self.count = vertices.len() as u32;
        if vertices.is_empty() {
            return Ok(());
        }
        let bytes = bytemuck::cast_slice(vertices);
        let buffer = self.buffer.get_or_insert_with(|| {
            device.create_buffer(&BufferDescriptor {
                label: Some("tow cable segments"),
                size: bytes.len() as BufferAddress,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        upload(device, queue, buffer, bytes)
    }

    pub fn draw(&self, pass: &mut RenderPass<'_>, pipeline: &RenderPipeline) -> usize {
        if self.count == 0 {
            return 0;
        }
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(0, self.buffer.as_ref().unwrap().slice(..));
        pass.draw(0..self.count, 0..1);
        1
    }
}

pub(super) fn pipelines(device: &Device, camera: &BindGroupLayout) -> [RenderPipeline; 2] {
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("tow cables"),
        source: ShaderSource::Wgsl(
            concat!(include_str!("../camera.wgsl"), include_str!("cables.wgsl")).into(),
        ),
    });
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("tow cables"),
        bind_group_layouts: &[Some(camera)],
        immediate_size: 0,
    });
    [COLOR, bloom::WIDE].map(|format| {
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("tow cables"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as BufferAddress,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3],
                })],
            },
            primitive: PrimitiveState {
                topology: PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(format.into()), Some(TextureFormat::Rg16Float.into())],
            }),
            cache: None,
            multiview_mask: None,
        })
    })
}
