//! The mission owns camera-relative SpaceDust and the visible LightBeam
//! mesh. Dust uses ordinary streak instances. Shafts and their source flares
//! use the same textured, two-sided LIGHTNING pipeline as Classic ribbons.
#[cfg(test)]
mod tests;

use super::{Blend, Key, Materials, World};
use crate::{
    graphics::map::Lighting,
    online::{combat::swbf2::MissionEffects, particles::Recipe},
};
use bfe_render::effects as fx;
use wgpu::{
    BindGroup, BindGroupLayout, Buffer, BufferAddress, BufferDescriptor, BufferUsages, Device,
    IndexFormat, Queue, RenderPass, RenderPipeline,
};

// Beams::draw publishes a three-by-three shaft and a four-corner flare per
// light. Each plane spans *all* lights, followed by packed Uint32 indices.
const VERTICES: usize = MissionEffects::beam_topology().0;
const INDICES: usize = MissionEffects::beam_topology().1.len();
const ATTRIBUTES: usize = VERTICES * (3 + 2 + 4);
const WORDS: usize = ATTRIBUTES + INDICES;
const MAX_LIGHTS: usize = u16::MAX as usize / VERTICES;

#[derive(Clone, Copy)]
struct Source {
    mesh: u32,
    at: usize,
    capacity: usize,
    image: usize,
}

#[derive(Default)]
pub(super) struct Frame {
    source: Option<Source>,
    key: super::order::Effect,
    words: Vec<f32>,
}

impl World {
    /// Called once after taking the live map's particle table. Texture
    /// indices in that table are content IDs, independent of GL handles.
    pub(crate) fn register_shafts(
        &mut self,
        beams: Option<(u32, usize, usize)>,
        dust: Option<u32>,
        map: &serde_json::Value,
    ) {
        self.shafts.clear();
        let images = self.pending.as_ref().map_or(0, |m| m.textures.len());
        let image = |name: &str| {
            usize::try_from(map.get(name)?.as_u64()?)
                .ok()
                .filter(|&id| id < images)
        };
        self.shafts.source = beams.and_then(|(mesh, at, capacity)| {
            if !(1..=MAX_LIGHTS).contains(&capacity) {
                return None;
            }
            Some(Source {
                mesh,
                at,
                capacity,
                image: image("lightBeamImage")?,
            })
        });
        if let (Some(frame), Some(handle), Some(image)) =
            (&mut self.particles, dust, image("spaceDustImage"))
        {
            frame.register(
                handle,
                Recipe {
                    image,
                    analytic: false,
                    bolt: false,
                    additive: true,
                },
            );
        }
    }

    pub(crate) fn set_shafts(&mut self, input: &[f64], data: &[f32]) {
        self.shafts.publish(input, data);
    }
}

impl Source {
    fn lights(self, input: &[f64]) -> Option<(usize, super::order::Effect)> {
        let &draws = input.get(fx::IN_DRAWS)?;
        if draws.fract() != 0. || draws <= 0. {
            return None;
        }
        let (ordinal, row) = input
            .get(fx::DRAW_AT..)?
            .as_chunks::<{ fx::DRAW_STRIDE }>()
            .0
            .iter()
            .take((draws as usize).min(fx::MAX_DRAWS))
            .enumerate()
            .find(|(_, row)| {
                row[0] == fx::KIND_MESH as f64
                    && row[1] == self.mesh as f64
                    && row[4] == self.at as f64
            })?;
        let n = row[2] as usize / VERTICES;
        (n > 0
            && n <= self.capacity
            && row[2] == (n * VERTICES) as f64
            && row[3] == (n * INDICES) as f64)
            .then(|| (n, super::order::Effect::new(row, ordinal)))
    }
}

impl Frame {
    pub(super) fn count(&self) -> usize {
        self.words.len() / WORDS
    }

    pub(super) fn clear(&mut self) {
        self.words.clear();
    }

    fn publish(&mut self, input: &[f64], data: &[f32]) {
        self.clear();
        let Some(source) = self.source else { return };
        let Some((n, key)) = source.lights(input) else {
            return;
        };
        let Some(words) = data.get(source.at..).and_then(|v| v.get(..n * WORDS)) else {
            return;
        };
        let (attributes, indices) = words.split_at(n * ATTRIBUTES);
        if !attributes.iter().all(|v| v.is_finite()) {
            return;
        }
        self.key = key;
        self.words.reserve_exact(source.capacity * WORDS);
        self.words.extend_from_slice(attributes);
        // Match the GL dynamic mesh upload, including its last-vertex clamp.
        // These words encode integers by their bits, not their float value.
        let last = (n * VERTICES - 1) as u32;
        self.words.extend(
            indices
                .iter()
                .map(|v| f32::from_bits(v.to_bits().min(last))),
        );
    }
}

fn offsets(lights: usize) -> [BufferAddress; 4] {
    [3 * VERTICES, 5 * VERTICES, ATTRIBUTES, WORDS]
        .map(|words| (words * lights * size_of::<f32>()) as BufferAddress)
}

#[derive(Default)]
pub(super) struct Resident {
    buffer: Option<Buffer>,
    draw: Option<(usize, BindGroup)>,
    key: super::order::Effect,
}

impl Resident {
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        layout: &BindGroupLayout,
        materials: &mut Materials,
        frame: &Frame,
    ) -> Result<(), String> {
        self.draw = None;
        let Some(source) = frame.source else {
            return Ok(());
        };
        if frame.words.is_empty() || source.image >= materials.images.len() {
            return Ok(());
        }
        let size = offsets(source.capacity)[3];
        if self.buffer.as_ref().is_none_or(|b| b.size() < size) {
            if size > device.limits().max_buffer_size {
                return Err("placed light beams exceed adapter buffer capacity".into());
            }
            self.buffer = Some(device.create_buffer(&BufferDescriptor {
                label: Some("placed light beams and flares"),
                size,
                usage: BufferUsages::VERTEX | BufferUsages::INDEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let buffer = self.buffer.as_ref().unwrap();
        queue.write_buffer(buffer, 0, bytemuck::cast_slice(&frame.words));
        let key = Key::new(Some(source.image), Blend::Add, Lighting::Unlit, false, None);
        self.key = frame.key;
        self.draw = Some((frame.count(), materials.group(device, layout, key).clone()));
        Ok(())
    }

    pub(super) fn key(&self) -> Option<super::order::Effect> {
        self.draw.as_ref().map(|_| self.key)
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, pipelines: &[RenderPipeline; 2]) -> usize {
        let (Some(buffer), Some((n, group))) = (&self.buffer, &self.draw) else {
            return 0;
        };
        let [uv, color, indices, end] = offsets(*n);
        pass.set_bind_group(1, group, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..uv));
        pass.set_vertex_buffer(1, buffer.slice(uv..color));
        pass.set_vertex_buffer(2, buffer.slice(color..indices));
        pass.set_index_buffer(buffer.slice(indices..end), IndexFormat::Uint32);
        for pipeline in pipelines {
            pass.set_pipeline(pipeline);
            pass.draw_indexed(0..(n * INDICES) as u32, 0, 0..1);
        }
        2
    }
}
