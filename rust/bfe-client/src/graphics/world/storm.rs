//! The storm replaces the dome but keeps the map's skyline and SunFlare.
//! A single surface-clock publication drives the retained panorama, lightning,
//! ambient light and ocean reflection. Only projection is per eye.
mod clouds;
mod pipelines;
mod publication;
#[cfg(test)]
mod readback;
#[cfg(test)]
mod tests;

use super::{bloom, materials, Mesh, Pipeline, View, World, ADDITIVE, COLOR, DEPTH, MESH_ATTRIBUTES};
use clouds::Panorama;
pub(super) use pipelines::Pipelines;
pub(super) use publication::Frame;
use publication::{Horizon, Sky};
use wgpu::*;

pub(super) struct Resident {
    clouds: Panorama,
    horizon: Horizon,
    light: Option<[f32; 4]>,
    data: Buffer,
    bind: BindGroup,
    bolt: Buffer,
    vertices: u32,
    uploaded: u32,
}

impl Resident {
    fn new(device: &Device, queue: &Queue, pipes: &Pipelines, frame: &Frame) -> Self {
        let clouds = Panorama::new(device, queue, pipes);
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("storm azimuth and elevation"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let data = device.create_buffer(&BufferDescriptor {
            label: Some("storm position and flash"),
            size: size_of::<[f32; 4]>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: Some("storm sky"),
            layout: &pipes.programs().image,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: data.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&clouds.view),
                },
            ],
        });
        let bolt = device.create_buffer(&BufferDescriptor {
            label: Some("storm lightning"),
            size: (bfe_environment::layout::surface::STORM_VERTICES
                * size_of::<publication::Vertex>()) as BufferAddress,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            clouds,
            horizon: frame.horizon.clone(),
            light: None,
            data,
            bind,
            bolt,
            vertices: 0,
            uploaded: 0,
        }
    }

    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        frame: Option<&Frame>,
    ) {
        let Some((frame, sky)) = frame.and_then(|f| f.sky.map(|sky| (f, sky))) else {
            if let Some(gpu) = slot {
                gpu.light = None;
                gpu.vertices = 0;
            }
            return;
        };
        let gpu = slot.get_or_insert_with(|| Self::new(device, queue, pipes, frame));
        gpu.clouds.refresh(device, queue, pipes, sky);
        if gpu.light != Some(sky.light) {
            queue.write_buffer(&gpu.data, 0, bytemuck::bytes_of(&sky.light));
            gpu.light = Some(sky.light);
        }
        // A strike is generated at zero intensity. Its first visible frame
        // might come after another publication or a disabled interval.
        if gpu.uploaded != frame.strikes {
            queue.write_buffer(&gpu.bolt, 0, bytemuck::cast_slice(&frame.bolt));
            gpu.uploaded = frame.strikes;
        }
        gpu.vertices = if sky.bolt { frame.bolt.len() as u32 } else { 0 };
    }

    pub(super) fn active(&self) -> bool {
        self.light.is_some()
    }

    pub(super) fn panorama(&self) -> Option<&TextureView> {
        self.active().then_some(&self.clouds.view)
    }

    pub(super) fn light(&self) -> Option<[f32; 4]> {
        self.light
    }

    pub(super) fn apply_flash(&self, camera: &mut [f32], bank: usize) {
        if let Some([_, _, _, flash]) = self.light {
            publication::illuminate(camera, bank, flash);
        }
    }

    pub(super) fn draw_bolt(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
    ) -> usize {
        if self.vertices == 0 {
            return 0;
        }
        pass.set_pipeline(&pipes.programs().scene[usize::from(wide)].bolt);
        pass.set_bind_group(1, &self.bind, &[]);
        pass.set_vertex_buffer(0, self.bolt.slice(..));
        pass.draw(0..self.vertices, 0..1);
        1
    }
}

impl Pipelines {
    /// The 850 m sphere belongs to the Enhanced storm *sea*, independently
    /// of which sky is active. It uses the far scene's populated depth.
    pub(super) fn draw_haze(
        &self,
        pass: &mut RenderPass<'_>,
        wide: bool,
        (vertices, indices, count): (&Buffer, &Buffer, u32),
    ) -> usize {
        pass.set_pipeline(&self.programs().scene[usize::from(wide)].haze);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..count, 0, 0..1);
        1
    }
}

impl Pipeline {
    /// The storm quad and SunFlare have equal layer numbers. Their admission
    /// order puts the quad first, then any tied storm horizon, then the sun.
    pub(super) fn draw_storm_sky(
        &self,
        pass: &mut RenderPass<'_>,
        world: &super::Resident,
        wide: bool,
        flare: impl FnOnce(&mut RenderPass<'_>) -> usize,
    ) -> Option<usize> {
        let storm = world.storm.as_ref().filter(|s| s.active())?;
        let scene = &self.storm.programs().scene[usize::from(wide)];
        let draws = scene.draw(pass, storm, &world.meshes[0][super::SKY], flare);
        pass.set_bind_group(2, &world.shadows.receiver, &[]);
        pass.set_bind_group(3, world.lamps.group(&self.lamps), &[]);
        Some(draws)
    }
}

impl pipelines::Scene {
    fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        storm: &Resident,
        sky: &[Mesh],
        flare: impl FnOnce(&mut RenderPass<'_>) -> usize,
    ) -> usize {
        pass.set_pipeline(&self.sky);
        pass.set_bind_group(1, &storm.bind, &[]);
        pass.draw(0..3, 0..1);
        let [behind, front] = storm.horizon.layers(sky);
        let mut draws = 1 + self.layers(pass, behind) + flare(pass);
        if !front.0.is_empty() {
            pass.set_bind_group(1, &storm.bind, &[]);
            draws += self.layers(pass, front);
        }
        draws
    }

    fn layers(&self, pass: &mut RenderPass<'_>, (meshes, blend): (&[Mesh], &[bool])) -> usize {
        let mut active = None;
        for (mesh, &additive) in meshes.iter().zip(blend) {
            if active != Some(additive) {
                pass.set_pipeline(&self.horizon[usize::from(additive)]);
                active = Some(additive);
            }
            // These are the same sorted meshes and live material groups as
            // ordinary sky. StormHost supplies its own identity-scale placement.
            pass.set_bind_group(2, &mesh.material.front, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.count, 0, 0..1);
        }
        meshes.len()
    }
}
