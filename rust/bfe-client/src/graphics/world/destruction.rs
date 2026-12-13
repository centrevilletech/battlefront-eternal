//! Enhanced explosions use two pools of births and an indexed ribbon.
//! Copy the live planes once, then let each eye expand them in view space.
use super::{bloom, World, COLOR, DEPTH};
use crate::online::destruction as owner;
use bfe_environment::{fx::POINTS_PER_ARC, layout::fx as pool};
use bfe_render::{effect_layout as layout, effects as fx};
use wgpu::*;

pub(in crate::graphics) mod heat;

#[cfg(test)]
mod tests;

// Two uniform slots (smoke time and wind, then hot time), followed by
// compact vertex planes. A ribbon has two vertices per point and at most
// one six-index quad per pair of vertices.
const HEADER: usize = 8;
const HOT_WORDS: usize = 4 * pool::HOT_ATTRIBUTES;
const SMOKE_WORDS: usize = 4 * pool::SMOKE_ATTRIBUTES;
const ARC_VERTICES: usize = owner::ARCS * POINTS_PER_ARC * 2;
const ARC_WORDS: usize = 3 + 3 + 4;
const CAPACITY: usize =
    HEADER + owner::HOT * HOT_WORDS + owner::SMOKE * SMOKE_WORDS + ARC_VERTICES * (ARC_WORDS + 3);
const WORD: BufferAddress = std::mem::size_of::<f32>() as BufferAddress;

/// Draw separately at render orders 9, 11 and 12, around the scene copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layer {
    Smoke,
    Hot,
    Arcs,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Draw {
    first: usize,
    // Number of elements in each plane (instances, or vertices for arcs).
    count: usize,
    indices: u32,
}

#[derive(Default)]
pub(super) struct Frame {
    words: Vec<f32>,
    draws: [Draw; 3],
}

impl World {
    pub(crate) fn set_destruction(
        &mut self,
        handles: Option<[u32; 3]>,
        input: &[f64],
        data: &[f32],
    ) {
        self.destruction.publish(handles, input, data);
    }
}

fn integer(value: f64) -> Option<usize> {
    let n = value as usize;
    (n as f64 == value).then_some(n)
}

impl Frame {
    /// Live hot and smoke instances, then arc triangles.
    pub(super) fn counts(&self) -> [u32; 3] {
        let [smoke, hot, arcs] = self.draws;
        [hot.count as u32, smoke.count as u32, arcs.indices / 3]
    }

    fn publish(&mut self, handles: Option<[u32; 3]>, input: &[f64], data: &[f32]) {
        self.words.clear();
        self.draws = Default::default();
        let Some([hot, smoke, arcs]) = handles else {
            return;
        };
        let Some(rows) = input.get(fx::DRAW_AT..) else {
            return;
        };
        let total = integer(input[fx::IN_DRAWS]).unwrap_or(0).min(fx::MAX_DRAWS);
        for row in rows.as_chunks::<{ fx::DRAW_STRIDE }>().0.iter().take(total) {
            // Mesh and batch handles can have the same numeric value.
            let Some(count) = integer(row[2]).filter(|&n| n > 0) else {
                continue;
            };
            let (layer, stride, tail) =
                if row[0] == fx::KIND_BATCH as f64 && hot != smoke && row[3] == 0. {
                    if row[1] == hot as f64 && count <= owner::HOT {
                        (Layer::Hot, HOT_WORDS, 1)
                    } else if row[1] == smoke as f64 && count <= owner::SMOKE {
                        (Layer::Smoke, SMOKE_WORDS, 4)
                    } else {
                        continue;
                    }
                } else if row[0] == fx::KIND_MESH as f64
                    && row[1] == arcs as f64
                    && (3..=ARC_VERTICES).contains(&count)
                {
                    let Some(indices) =
                        integer(row[3]).filter(|&n| n > 0 && n <= 3 * count && n.is_multiple_of(3))
                    else {
                        continue;
                    };
                    (Layer::Arcs, ARC_WORDS, indices)
                } else {
                    continue;
                };
            let draw = &mut self.draws[layer as usize];
            if draw.count != 0 {
                continue;
            }
            let Some(payload) = integer(row[4])
                .and_then(|at| data.get(at..))
                .and_then(|v| v.get(..count * stride + tail))
            else {
                continue;
            };

            let (planes, values) = payload.split_at(count * stride);
            // An arc tail contains raw index bits, never floating-point uniforms.
            if layer != Layer::Arcs && !values.iter().all(|v| v.is_finite()) {
                continue;
            }

            // Each host emits at most one of each draw. Reserve the entire
            // budget on first use, including room for later, larger blasts.
            if self.words.is_empty() {
                self.words.reserve_exact(CAPACITY);
                self.words.resize(HEADER, 0.);
            }
            draw.first = self.words.len();
            draw.count = count;
            self.words.extend_from_slice(planes);
            match layer {
                Layer::Smoke => self.words[..4].copy_from_slice(values),
                Layer::Hot => self.words[4] = values[0],
                Layer::Arcs => {
                    draw.indices = tail as u32;
                    // GL interprets the last plane as uint bits, clamped to
                    // the last live vertex. Keep the same bytes for Uint32.
                    let last = count as u32 - 1;
                    self.words
                        .extend(values.iter().map(|v| f32::from_bits(v.to_bits().min(last))));
                }
            }
            if !self.counts().contains(&0) {
                break;
            }
        }
        debug_assert!(self.words.len() <= CAPACITY);
    }
}

pub(super) struct Pipelines {
    params: BindGroupLayout,
    variants: [[RenderPipeline; 3]; 2],
}

// Each GL attribute plane becomes its own vertex buffer slice, with a
// stride of just that attribute. No CPU interleaving or padding is needed.
fn planes<const N: usize>(
    attributes: &[VertexAttribute; N],
    step_mode: VertexStepMode,
) -> [Option<VertexBufferLayout<'_>>; N] {
    std::array::from_fn(|i| {
        Some(VertexBufferLayout {
            array_stride: attributes[i].format.size(),
            step_mode,
            attributes: std::slice::from_ref(&attributes[i]),
        })
    })
}

impl Pipelines {
    pub(super) fn new(device: &Device, camera: &BindGroupLayout, depth: &BindGroupLayout) -> Self {
        let params = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("destruction clocks and wind"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(HEADER as BufferAddress * WORD),
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("destruction"),
            bind_group_layouts: &[Some(camera), Some(depth), Some(&params)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("destruction"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../camera.wgsl"),
                    include_str!("destruction.wgsl")
                )
                .into(),
            ),
        });
        let attr = |shader_location, format| VertexAttribute {
            format,
            shader_location,
            offset: 0,
        };
        let quads = [0, 1, 2, 3, 4].map(|i| attr(i, VertexFormat::Float32x4));
        let mesh = [
            attr(0, VertexFormat::Float32x3),
            attr(1, VertexFormat::Float32x3),
            attr(2, VertexFormat::Float32x4),
        ];
        let quads = planes(&quads, VertexStepMode::Instance);
        let mesh = planes(&mesh, VertexStepMode::Vertex);
        // Fire and the arc shader both supply already weighted radiance.
        // GL adds ONE, ONE for both RGB and alpha on these two draws.
        let sum = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let additive = BlendState {
            color: sum,
            alpha: sum,
        };
        let variants = [COLOR, bloom::WIDE].map(|format| {
            [Layer::Smoke, Layer::Hot, Layer::Arcs].map(|layer| {
                let (vertex, fragment, buffers, blend) = match layer {
                    Layer::Smoke => ("smoke", "soot", &quads[..], BlendState::ALPHA_BLENDING),
                    Layer::Hot => ("hot", "fire", &quads[..pool::HOT_ATTRIBUTES], additive),
                    Layer::Arcs => ("ribbon", "arc", &mesh[..], additive),
                };
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(vertex),
                    layout: Some(&layout),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some(vertex),
                        buffers,
                        compilation_options: Default::default(),
                    },
                    primitive: PrimitiveState {
                        topology: if layer == Layer::Arcs {
                            PrimitiveTopology::TriangleList
                        } else {
                            PrimitiveTopology::TriangleStrip
                        },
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
                        module: &module,
                        entry_point: Some(fragment),
                        compilation_options: Default::default(),
                        targets: &[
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
                        ],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
        });
        Self { params, variants }
    }
}

#[derive(Default)]
pub(super) struct Resident {
    buffers: Option<(Buffer, BindGroup)>,
    draws: [Draw; 3],
}

impl Resident {
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        frame: &Frame,
    ) -> Result<(), String> {
        self.draws = frame.draws;
        if frame.words.is_empty() {
            return Ok(());
        }
        if self.buffers.is_none() {
            let size = CAPACITY as BufferAddress * WORD;
            if size > device.limits().max_buffer_size {
                return Err("destruction exceeds adapter buffer capacity".into());
            }
            let data = device.create_buffer(&BufferDescriptor {
                label: Some("destruction particles and arcs"),
                size,
                usage: BufferUsages::UNIFORM
                    | BufferUsages::VERTEX
                    | BufferUsages::INDEX
                    | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let params = device.create_bind_group(&BindGroupDescriptor {
                label: Some("destruction clocks and wind"),
                layout: &pipes.params,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: &data,
                        offset: 0,
                        size: BufferSize::new(HEADER as BufferAddress * WORD),
                    }),
                }],
            });
            self.buffers = Some((data, params));
        }
        let (data, _) = self.buffers.as_ref().unwrap();
        queue.write_buffer(data, 0, bytemuck::cast_slice(&frame.words));
        Ok(())
    }

    pub(super) fn needs_depth(&self) -> bool {
        self.draws[Layer::Smoke as usize].count != 0 || self.draws[Layer::Hot as usize].count != 0
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
        layer: Layer,
    ) -> usize {
        let draw = self.draws[layer as usize];
        if draw.count == 0 {
            return 0;
        }
        let (data, params) = self.buffers.as_ref().unwrap();
        pass.set_pipeline(&pipes.variants[usize::from(wide)][layer as usize]);
        pass.set_bind_group(1, depth, &[]);
        pass.set_bind_group(2, params, &[]);
        let producer = match layer {
            Layer::Smoke => layout::SMOKE,
            Layer::Hot => layout::HOT,
            Layer::Arcs => layout::DESTRUCTION_ARCS,
        };
        let mut at = draw.first as BufferAddress * WORD;
        for (slot, &(_, width)) in layout::PRODUCERS[producer].0.iter().enumerate() {
            let end = at + (width as usize * draw.count) as BufferAddress * WORD;
            pass.set_vertex_buffer(slot as u32, data.slice(at..end));
            at = end;
        }
        if layer == Layer::Arcs {
            let end = at + draw.indices as BufferAddress * WORD;
            pass.set_index_buffer(data.slice(at..end), IndexFormat::Uint32);
            pass.draw_indexed(0..draw.indices, 0, 0..1);
        } else {
            pass.draw(0..4, 0..draw.count as u32);
        }
        1
    }
}
