//! Replay the map's fog band, placed dust and Enhanced steam. Publication
//! happens once per game frame. Projection, vent integration and depth-aware
//! upsampling are separate for each eye.
mod pipelines;
mod publication;
mod steam;
#[cfg(test)]
mod tests;

use super::{bloom, buffer, materials, Blend, Key, Materials, Pipeline, Target, World, COLOR, DEPTH};
use crate::{graphics::map::Lighting, online::steam::Batches};
use wgpu::*;
pub(super) use pipelines::Pipelines;
pub(super) use publication::Frame;
pub(super) use steam::SteamTarget;

impl Frame {
    pub(super) fn rolling_dust(&self) -> usize {
        self.trails.len()
    }

    pub(super) fn counts(&self) -> [usize; 3] {
        [
            self.batches.iter().map(|b| b.count).sum(),
            self.volumes as usize,
            self.wisps.map_or(0, |(count, _)| count as usize),
        ]
    }
}

impl World {
    pub(crate) fn set_rolling_dust(&mut self, batch: Option<u32>, input: &[f64], data: &[f32]) {
        self.atmosphere.trails(batch, input, data);
    }

    pub(crate) fn set_atmosphere(
        &mut self,
        cards: impl IntoIterator<Item = (u32, usize)>,
        steam: Option<Batches>,
        input: &[f64],
        data: &[f32],
    ) {
        self.atmosphere.publish(cards, steam, input, data);
    }
}

struct Cards {
    material: BindGroup,
    at: BufferAddress,
    count: u32,
}

#[derive(Default)]
pub(super) struct Resident {
    trails: Option<Buffer>,
    trail_count: u32,
    vertices: Option<Buffer>,
    cards: Vec<Cards>,
    steam: Option<steam::Gpu>,
    volumes: u32,
    wisps: Option<(u32, BindGroup)>,
}

impl Resident {
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &mut Materials,
        frame: &Frame,
    ) -> Result<(), String> {
        self.cards.clear();
        self.trail_count = frame.trails.len() as u32;
        if self.trail_count > 0 {
            let buffer = self.trails.get_or_insert_with(|| {
                use crate::online::trails::{CAPACITY, TRAILS};
                device.create_buffer(&BufferDescriptor {
                    label: Some("rolling dust"),
                    size: (CAPACITY * TRAILS * size_of::<[f32; 16]>()) as BufferAddress,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            });
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(&frame.trails));
        }
        self.volumes = 0;
        self.wisps = None;

        // Reuse the live material sampler, including changes to anisotropy.
        // A missing image suppresses its draw instead of painting a white quad.
        let mut material = |image: usize| {
            if image >= materials.images.len() {
                return None;
            }
            let key = Key::new(Some(image), Blend::Alpha, Lighting::Unlit, false, None);
            Some(materials.group(device, &pipes.material, key).clone())
        };
        if !frame.cards.is_empty() {
            let size = (frame.cards.capacity() * size_of::<f32>()) as BufferAddress;
            if self.vertices.as_ref().is_none_or(|b| b.size() < size) {
                if size > device.limits().max_buffer_size {
                    return Err("map haze exceeds adapter buffer capacity".into());
                }
                self.vertices = Some(device.create_buffer(&BufferDescriptor {
                    label: Some("map haze cards"),
                    size,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            queue.write_buffer(
                self.vertices.as_ref().unwrap(),
                0,
                bytemuck::cast_slice(&frame.cards),
            );
            self.cards.reserve_exact(frame.batches.len());
            for batch in &frame.batches {
                let Some(group) = material(batch.image) else {
                    continue;
                };
                if batch.count > 0 {
                    self.cards.push(Cards {
                        material: group,
                        at: (batch.at * size_of::<f32>()) as BufferAddress,
                        count: batch.count as u32,
                    });
                }
            }
        }

        if let Some(values) = frame.steam_bytes() {
            let gpu = match &mut self.steam {
                Some(gpu) => gpu,
                slot => slot.insert(steam::Gpu::new(device, queue, pipes)?),
            };
            queue.write_buffer(&gpu.data, 0, values);
            self.volumes = frame.volumes;
            if let Some((count, image)) = frame.wisps {
                self.wisps = material(image).map(|group| (count, group));
            }
        }
        Ok(())
    }

    pub(super) fn has_cards(&self) -> bool {
        !self.cards.is_empty()
    }

    pub(super) fn needs_soft_depth(&self) -> bool {
        self.has_cards() || self.trail_count > 0
    }

    pub(super) fn draw_trails(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
    ) -> usize {
        let Some(buffer) = self.trails.as_ref().filter(|_| self.trail_count > 0) else {
            return 0;
        };
        pass.set_pipeline(&pipes.scene[usize::from(wide)].trails);
        pass.set_bind_group(1, depth, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..4, 0..self.trail_count);
        1
    }

    pub(super) fn has_steam(&self) -> bool {
        self.volumes != 0
    }

    // Both effects sort at order 10. The map admits all the SQUARE batches
    // before the volume composite, so their batch IDs win the tie.
    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        target: &Target,
        wide: bool,
        depth: &BindGroup,
    ) -> usize {
        let scene = &pipes.scene[usize::from(wide)];
        if self.has_cards() {
            let vertices = self.vertices.as_ref().unwrap();
            pass.set_pipeline(&scene.cards);
            pass.set_bind_group(1, depth, &[]);
            for batch in &self.cards {
                let spin = batch.at + BufferAddress::from(batch.count) * 16;
                let values = spin + BufferAddress::from(batch.count) * 8;
                pass.set_bind_group(2, &batch.material, &[]);
                pass.set_vertex_buffer(0, vertices.slice(batch.at..spin));
                pass.set_vertex_buffer(1, vertices.slice(spin..values));
                pass.set_vertex_buffer(2, vertices.slice(values..values + 4 * 40));
                pass.draw(0..4, 0..batch.count);
            }
        }
        let mut draws = self.cards.len();
        if let Some(layer) = target.steam.get().filter(|_| self.has_steam()) {
            pass.set_pipeline(&scene.composite);
            pass.set_bind_group(1, depth, &[]);
            pass.set_bind_group(2, &layer.bind, &[]);
            pass.draw(0..4, 0..1);
            draws += 1;
        }
        draws
    }

    // Wisps sort at 11, on the far side of the particle distortion pass.
    pub(super) fn draw_wisps(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
    ) -> usize {
        let (Some(gpu), Some((count, smoke))) = (&self.steam, &self.wisps) else {
            return 0;
        };
        pass.set_pipeline(&pipes.scene[usize::from(wide)].wisps);
        pass.set_bind_group(1, depth, &[]);
        pass.set_bind_group(2, smoke, &[]);
        pass.set_bind_group(3, &gpu.bind, &[]);
        pass.draw(0..4, 0..*count);
        1
    }
}
