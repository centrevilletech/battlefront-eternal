//! A shock follows the already posed body. Keep the procedural texture in
//! bind space so joint offsets and camera movement cannot slide it over skin.
mod pipelines;
#[cfg(test)]
mod tests;

use crate::{graphics::map::Vertex, online::lightning::ShockOverlay};
pub(super) use pipelines::Pipelines;
use std::ops::Range;
use wgpu::{Buffer, BufferAddress, BufferUsages, Device, IndexFormat, Queue, RenderPass};

#[derive(Clone)]
struct Part {
    indices: Range<u32>,
    base: i32,
    bind: usize,
    center: [f64; 3],
    mirrored: bool,
}

#[derive(Default)]
pub(crate) struct Publication {
    recording: bool,
    bodies: Vec<(Range<usize>, ShockOverlay)>,
    parts: Vec<Part>,
    bind: Vec<[f32; 3]>,
    parameters: Vec<[[f32; 4]; 2]>,
}

impl Publication {
    /// Only the modern world publication owns the next pose. Other
    /// submissions (shadows, helper scenes, GL) can reuse the same rows.
    pub(crate) fn begin(&mut self) {
        self.recording = true;
        self.bodies.clear();
    }

    pub(crate) fn body(
        &mut self,
        records: Range<usize>,
        overlay: impl FnOnce() -> Option<ShockOverlay>,
    ) {
        if self.recording && !records.is_empty() {
            if let Some(effect) = overlay() {
                debug_assert!(self
                    .bodies
                    .last()
                    .is_none_or(|(prev, _)| prev.end <= records.start));
                self.bodies.push((records, effect));
            }
        }
    }

    pub(in crate::graphics) fn prepare(&mut self) {
        if !std::mem::take(&mut self.recording) {
            self.bodies.clear();
        }
        self.parts.clear();
        self.bind.clear();
        self.parameters.clear();
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::graphics) fn append(
        &mut self,
        record: usize,
        fade: f64,
        vertices: &[Vertex],
        base: usize,
        indices: Range<u32>,
        center: [f64; 3],
        mirrored: bool,
    ) {
        let i = self
            .bodies
            .partition_point(|(range, _)| range.end <= record);
        let Some((range, overlay)) = self.bodies.get(i) else {
            return;
        };
        if !range.contains(&record) || indices.is_empty() || vertices.is_empty() {
            return;
        }
        let Ok(base) = i32::try_from(base) else {
            return;
        };
        let mut values = overlay.values().map(|x| x as f32);
        values[1] *= (1. - fade.clamp(0., 1.)) as f32;
        if values[1] <= 0. || !values.iter().all(|v| v.is_finite()) {
            return;
        }
        let [time, gain, seed, inflate, r, g, b] = values;
        self.parts.push(Part {
            indices,
            base,
            bind: self.bind.len(),
            center,
            mirrored,
        });
        self.parameters
            .push([[time, gain, seed, inflate], [r, g, b, 0.]]);
        self.bind.extend(vertices.iter().map(|v| v.position));
    }
}

pub(super) struct Resident {
    parts: Vec<Part>,
    bind: Buffer,
    parameters: Buffer,
}

impl Resident {
    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipelines: &Pipelines,
        frame: &Publication,
    ) -> Result<(), String> {
        if frame.parts.is_empty() {
            if let Some(old) = slot {
                old.parts.clear();
            }
            return Ok(());
        }
        pipelines.load(device);
        let current = slot.get_or_insert_with(|| {
            let stream = |label| {
                super::buffer(
                    device,
                    label,
                    &[0; 32],
                    BufferUsages::VERTEX | BufferUsages::COPY_DST,
                )
            };
            Self {
                parts: Vec::new(),
                bind: stream("shock rest positions"),
                parameters: stream("shock color and gain"),
            }
        });
        super::upload(
            device,
            queue,
            &mut current.bind,
            bytemuck::cast_slice(&frame.bind),
        )?;
        super::upload(
            device,
            queue,
            &mut current.parameters,
            bytemuck::cast_slice(&frame.parameters),
        )?;
        current.parts.clone_from(&frame.parts);
        Ok(())
    }

    pub(super) fn centers(&self) -> impl Iterator<Item = [f64; 3]> + '_ {
        self.parts.iter().map(|p| p.center)
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipelines: &Pipelines,
        world: &super::Resident,
        wide: bool,
        slot: u32,
    ) -> usize {
        let part = &self.parts[slot as usize];
        pass.set_pipeline(pipelines.get(wide, part.mirrored));
        // The actor index buffer is global. Rebase it for the two slices
        // instead of copying its indices or padding the sparse bind stream.
        let start = part.base as BufferAddress * size_of::<Vertex>() as BufferAddress;
        let rest = part.bind as BufferAddress * size_of::<[f32; 3]>() as BufferAddress;
        pass.set_vertex_buffer(0, world.vertices.slice(start..));
        pass.set_vertex_buffer(1, self.bind.slice(rest..));
        pass.set_vertex_buffer(2, self.parameters.slice(..));
        pass.set_index_buffer(world.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(part.indices.clone(), -part.base, slot..slot + 1);
        1
    }
}
