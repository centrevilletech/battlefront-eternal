//! Theed fountain water, jets, and the separate wading spray. A single
//! simulation publication feeds both eyes. Each eye copies the opaque
//! scene for the water, then the accumulated color just before the jets.
mod geometry;
mod pipelines;
mod publication;
mod targets;
#[cfg(test)]
mod tests;

use super::{bloom, buffer, materials, Materials, Pipeline, Target, World, COLOR, DEPTH};
use bfe_render::{effect_layout as kind, math::Frustum};
use geometry::Geometry;
use publication::{Bounds, Data, Draws, Values, SPLASHES};
use wgpu::*;

pub(super) use pipelines::Pipelines;
pub(super) use publication::{Frame, Plan};
pub(super) use targets::Copy;

// Ordered exactly as online::fountains. The native seed generator
// rotates the far rope IDs and reverses the near particle kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    Rings,
    Film(bool),
    Mist(bool),
    Ropes(bool),
    Drops(bool),
    Core,
}

const LAYERS: [Layer; 10] = [
    Layer::Rings,
    Layer::Film(false),
    Layer::Mist(false),
    Layer::Ropes(false),
    Layer::Drops(false),
    Layer::Core,
    Layer::Drops(true),
    Layer::Film(true),
    Layer::Ropes(true),
    Layer::Mist(true),
];

impl Layer {
    fn soft(self) -> bool {
        matches!(self, Self::Mist(_))
    }

    fn descriptor(self) -> (usize, u32) {
        let (kind, near, group) = match self {
            Self::Rings => (kind::JET_PARTICLES, false, 0),
            Self::Mist(near) => (kind::JET_PARTICLES, near, 1),
            Self::Drops(near) => (kind::JET_PARTICLES, near, 2),
            Self::Ropes(near) => (kind::JET_ROPES, near, 0),
            Self::Core => (kind::JET_CORE, false, 0),
            Self::Film(near) => (kind::JET_FILM, near, 0),
        };
        (kind, u32::from(near) | 2 | group << 2)
    }
}

impl World {
    pub(crate) fn set_fountain_foam(&mut self, image: Option<usize>) {
        self.fountains.foam = image;
    }
}

#[derive(Default)]
pub(super) struct Resident {
    resources: Option<Box<Resources>>,
    draws: Draws,
    bounds: Bounds,
}

struct Resources {
    geometry: Geometry,
    uniform: Buffer,
    seeds: Option<Buffer>,
    atlas: TextureView,
    sampling: (Option<usize>, u16),
    material: BindGroup,
}

impl Resident {
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        frame: &Frame,
    ) {
        self.draws = frame.draws;
        let Some(data) = frame.data.as_deref().filter(|_| self.draws.active()) else {
            return;
        };
        self.bounds.update(data, self.draws);
        let foam = frame.foam.filter(|&id| {
            materials
                .images
                .get(id)
                .is_some_and(|v| *v != materials.white)
        });
        let sampling = (foam, frame.anisotropy.clamp(1, 16));
        let image = foam.map_or(&materials.white, |id| &materials.images[id]);
        let resources = self.resources.get_or_insert_with(|| {
            Box::new(Resources::new(device, queue, pipes, data, image, sampling))
        });
        if resources.sampling != sampling {
            resources.material = pipes.bind_material(
                device,
                &resources.uniform,
                &resources.atlas,
                image,
                sampling.1,
            );
            resources.sampling = sampling;
        }
        let mut values = data.values;
        if foam.is_none() {
            values.clocks[3] = 0.;
        }
        queue.write_buffer(&resources.uniform, 0, bytemuck::bytes_of(&values));
        if self.draws.splashes && self.bounds.has_splashes() {
            // Fountains::new makes this bank once per map. The publication
            // repeats those same seeds even when no one is in the water.
            resources.seeds.get_or_insert_with(|| {
                buffer(
                    device,
                    "wading splash seeds",
                    bytemuck::cast_slice(&data.seeds),
                    BufferUsages::VERTEX,
                )
            });
        }
    }

    pub(super) fn plan(&self, frustum: &Frustum) -> Plan {
        self.bounds.plan(self.draws, frustum)
    }
}

impl Resources {
    fn new(
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        data: &Data,
        foam: &TextureView,
        sampling: (Option<usize>, u16),
    ) -> Self {
        pipes.compile(device);
        let uniform = device.create_buffer(&BufferDescriptor {
            label: Some("fountain clocks, sources and wakes"),
            size: size_of::<Values>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas = geometry::atlas(device, queue);
        let material = pipes.bind_material(device, &uniform, &atlas, foam, sampling.1);
        Self {
            geometry: Geometry::new(device, &data.centres),
            uniform,
            seeds: None,
            atlas,
            material,
            sampling,
        }
    }
}
