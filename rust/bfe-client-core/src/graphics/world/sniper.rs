//! Enhanced sniper effects share one publication across the eyes. Keep the
//! trace owner's instance order, including its interleaved vapour and sparks.
use super::{bloom, World, COLOR, DEPTH};
use bfe_presentation::sniper_layout::{
    sniper_flare as flare, sniper_limits as lim, sniper_streak as streak,
};
use bfe_render::effects as fx;
use wgpu::*;

#[cfg(test)]
mod tests;

// Four copies of the batch's pixel angle form a per-vertex stream. This
// keeps both instance layouts intact without another uniform bind group.
const CORNERS: usize = 4;
const WORD: BufferAddress = std::mem::size_of::<f32>() as BufferAddress;
const HEADER: BufferAddress = CORNERS as BufferAddress * WORD;
const FLOATS: usize = CORNERS + lim::STREAKS * streak::STRIDE + lim::FLARES * flare::STRIDE;

#[derive(Default)]
pub(super) struct Frame {
    words: Vec<f32>,
    counts: [u32; 2],
}

impl World {
    pub(crate) fn set_sniper(&mut self, handles: Option<[u32; 2]>, input: &[f64], data: &[f32]) {
        self.sniper.publish(handles, input, data);
    }
}

impl Frame {
    pub(super) fn counts(&self) -> [u32; 2] {
        self.counts
    }

    fn publish(&mut self, handles: Option<[u32; 2]>, input: &[f64], data: &[f32]) {
        self.words.clear();
        self.counts = [0; 2];
        let (Some(ids), Some(draws)) = (handles, input.get(fx::DRAW_AT..)) else {
            return;
        };
        let n = input[fx::IN_DRAWS] as usize;
        if n as f64 != input[fx::IN_DRAWS] || ids[0] == ids[1] {
            return;
        }

        // Combat publishes at most one complete prefix per handle. Ignore
        // partial updates and unrelated meshes with the same numeric IDs.
        let mut batches = [None; 2];
        for row in draws
            .as_chunks::<{ fx::DRAW_STRIDE }>()
            .0
            .iter()
            .take(n.min(fx::MAX_DRAWS))
        {
            if row[0] != fx::KIND_BATCH as f64 || row[3] != 0. {
                continue;
            }
            let Some(i) = ids.iter().position(|&id| row[1] == id as f64) else {
                continue;
            };
            let (stride, limit, extra) = [
                (streak::STRIDE, lim::STREAKS, 1),
                (flare::STRIDE, lim::FLARES, 0),
            ][i];
            let count = row[2] as usize;
            let at = row[4] as usize;
            if count == 0
                || count > limit
                || count as f64 != row[2]
                || at as f64 != row[4]
                || batches[i].is_some()
            {
                continue;
            }
            let Some(words) = data.get(at..).and_then(|p| p.get(..count * stride + extra)) else {
                continue;
            };
            if i == 0 && !words[count * stride].is_finite() {
                continue;
            }
            batches[i] = Some(words);
            self.counts[i] = count as u32;
            if batches.iter().all(Option::is_some) {
                break;
            }
        }
        if self.counts == [0; 2] {
            return;
        }

        // Reserve the full bounded store on first use. Only the active
        // prefixes, never the gap between the two source pools, go to wgpu.
        self.words.reserve_exact(FLOATS);
        if let Some((angle, rows)) = batches[0].and_then(|p| p.split_last()) {
            self.words.extend_from_slice(&[*angle; CORNERS]);
            self.words.extend_from_slice(rows);
        } else {
            self.words.resize(CORNERS, 0.);
        }
        if let Some(flares) = batches[1] {
            self.words.extend_from_slice(flares);
        }
    }
}

const STREAKS: [Option<VertexBufferLayout<'static>>; 2] = [
    Some(VertexBufferLayout {
        array_stride: streak::STRIDE as BufferAddress * WORD,
        step_mode: VertexStepMode::Instance,
        attributes: &vertex_attr_array![
            0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
        ],
    }),
    Some(VertexBufferLayout {
        array_stride: WORD,
        step_mode: VertexStepMode::Vertex,
        attributes: &vertex_attr_array![5 => Float32],
    }),
];
const FLARES: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
    array_stride: flare::STRIDE as BufferAddress * WORD,
    step_mode: VertexStepMode::Instance,
    attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4],
})];

pub(super) struct Pipelines {
    streaks: [RenderPipeline; 2],
    flares: [RenderPipeline; 2],
}

impl Pipelines {
    pub(super) fn new(device: &Device, camera: &BindGroupLayout, depth: &BindGroupLayout) -> Self {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("sniper effects"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("../camera.wgsl"), include_str!("sniper.wgsl")).into(),
            ),
        });
        let make = |label,
                    vertex,
                    fragment,
                    groups: &[Option<&BindGroupLayout>],
                    buffers: &[Option<VertexBufferLayout<'_>>]| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            });
            [COLOR, bloom::WIDE].map(|format| {
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&layout),
                    vertex: VertexState {
                        module: &shader,
                        entry_point: Some(vertex),
                        compilation_options: Default::default(),
                        buffers,
                    },
                    primitive: PrimitiveState {
                        topology: PrimitiveTopology::TriangleStrip,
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
                        module: &shader,
                        entry_point: Some(fragment),
                        compilation_options: Default::default(),
                        targets: &[
                            Some(ColorTargetState {
                                format,
                                blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
        };
        Self {
            streaks: make(
                "sniper streaks",
                "streak",
                "radiance",
                &[Some(camera), Some(depth)],
                &STREAKS,
            ),
            flares: make("sniper flares", "flare", "flash", &[Some(camera)], &FLARES),
        }
    }
}

pub(super) struct Resident {
    data: Buffer,
    counts: [u32; 2],
}

impl Resident {
    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        frame: &Frame,
    ) -> Result<(), String> {
        if frame.words.is_empty() {
            if let Some(active) = slot {
                active.counts = [0; 2];
            }
            return Ok(());
        }
        let size = FLOATS as BufferAddress * WORD;
        if slot.is_none() && size > device.limits().max_buffer_size {
            return Err("sniper effects exceed adapter buffer capacity".into());
        }
        let active = slot.get_or_insert_with(|| Self {
            data: device.create_buffer(&BufferDescriptor {
                label: Some("sniper instances and pixel angle"),
                size,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            counts: [0; 2],
        });
        active.counts = frame.counts;
        queue.write_buffer(&active.data, 0, bytemuck::cast_slice(&frame.words));
        Ok(())
    }

    pub(super) fn has_streaks(&self) -> bool {
        self.counts[0] != 0
    }

    fn flare_offset(&self) -> BufferAddress {
        HEADER + self.counts[0] as BufferAddress * streak::STRIDE as BufferAddress * WORD
    }

    pub(super) fn draw_streaks(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
        range: Option<std::ops::Range<u32>>,
    ) -> usize {
        let range = range.unwrap_or(0..self.counts[0]);
        if range.is_empty() || range.end > self.counts[0] {
            return 0;
        }
        pass.set_pipeline(&pipes.streaks[usize::from(wide)]);
        pass.set_bind_group(1, depth, &[]);
        pass.set_vertex_buffer(0, self.data.slice(HEADER..self.flare_offset()));
        pass.set_vertex_buffer(1, self.data.slice(..HEADER));
        pass.draw(0..CORNERS as u32, range);
        1
    }

    pub(super) fn draw_flares(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
    ) -> usize {
        if self.counts[1] == 0 {
            return 0;
        }
        pass.set_pipeline(&pipes.flares[usize::from(wide)]);
        pass.set_vertex_buffer(0, self.data.slice(self.flare_offset()..));
        pass.draw(0..CORNERS as u32, 0..self.counts[1]);
        1
    }
}
