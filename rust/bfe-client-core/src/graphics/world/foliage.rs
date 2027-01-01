//! The near pass consumes the same admitted card layout as OpenGL. Map data
//! stays resident. Each new selection uploads only the changed instance IDs
//! and crown slots, then the eyes and the cascades share the resulting draws.
mod pipelines;
#[cfg(test)]
mod readback;
mod selection;
mod trees;
#[cfg(test)]
mod tests;

use super::{bloom, buffer, Blend, Key, Materials, Pipeline, View, World, COLOR, DEPTH};
use crate::{
    canopies::Canopies,
    graphics::map::{
        plants::{Batch, Plants},
        Lighting,
    },
};
use bfe_render::static_layout::{CANOPIES_LEAVES as LEAVES, CANOPIES_MAX_GROUPS as GROUPS};
pub(super) use pipelines::Pipelines;
use selection::{Basis, Camera, Patches};
use trees::{Crowns, Groups, Leaf};
use wgpu::*;

#[derive(Default)]
pub(super) struct Frame {
    camera: Option<Camera>,
    crowns: Option<Box<Crowns>>,
    counts: [usize; 3],
    reselect: bool,
}

impl World {
    pub(crate) fn set_foliage(
        &mut self,
        view: &View,
        eyes: Option<&[View; 2]>,
        host: Option<&Canopies>,
    ) {
        if let Some(map) = &self.pending {
            if map.plants.classes.is_empty() && map.plants.canopy.is_none() {
                return;
            }
        } else if self.resident.as_ref().is_none_or(|r| r.foliage.is_empty()) {
            return;
        }
        let camera = Camera::new(view, eyes);
        let frame = &mut self.foliage;
        if let Some(host) = host.filter(|host| host.enabled && host.spheres().len() > 0) {
            let crowns = frame
                .crowns
                .get_or_insert_with(|| Box::new(Crowns::new(host.spheres())));
            crowns.publish(view, eyes, camera.eye, |id| host.leaves(id));
        } else if let Some(crowns) = &mut frame.crowns {
            crowns.count = 0;
        }
        frame.reselect |= frame
            .camera
            .as_ref()
            .is_none_or(|old| !old.same_visibility(&camera));
        frame.camera = Some(camera);
    }
}

impl Frame {
    pub(super) fn counts(&self) -> [usize; 3] {
        self.counts
    }

    pub(super) fn omit(&mut self) {
        self.camera = None;
        self.counts = [0; 3];
    }
}

// Group 1 uses the map's own remapped image and material sampler. Group 2
// shares one central view buffer and keeps the class's immutable table.
struct Binding {
    key: Key,
    material: BindGroup,
    plants: BindGroup,
}

impl Binding {
    fn new(
        device: &Device,
        pipeline: &Pipeline,
        materials: &mut Materials,
        head: &Buffer,
        rows: &Buffer,
        image: usize,
        params: [f32; 4],
    ) -> Result<Self, String> {
        if image >= materials.images.len() {
            return Err("invalid foliage texture index".into());
        }
        let key = Key::new(Some(image), Blend::Cutout, Lighting::Unlit, false, None);
        let material = materials.group(device, &pipeline.materials, key).clone();
        let options = buffer(
            device,
            "foliage class",
            bytemuck::bytes_of(&params),
            BufferUsages::UNIFORM,
        );
        let entries = [0, 1, 2].map(|binding| BindGroupEntry {
            binding,
            resource: [head, &options, rows][binding as usize].as_entire_binding(),
        });
        let plants = device.create_bind_group(&BindGroupDescriptor {
            label: Some("foliage"),
            layout: &pipeline.foliage.plants,
            entries: &entries,
        });
        Ok(Self {
            key,
            material,
            plants,
        })
    }

    fn bind(&self, pass: &mut RenderPass<'_>) {
        pass.set_bind_group(1, &self.material, &[]);
        pass.set_bind_group(2, &self.plants, &[]);
    }
}

struct Class {
    grass: bool,
    placements: Patches,
    binding: Binding,
    vertices: Buffer,
    index: Buffer,
    count: u32,
    instances: Buffer,
}

impl Class {
    fn new(
        device: &Device,
        pipeline: &Pipeline,
        materials: &mut Materials,
        head: &Buffer,
        batch: Batch,
    ) -> Result<Self, String> {
        let Batch {
            cards,
            rows,
            bounds,
            texture,
            grass,
        } = batch;
        let vertices = bytemuck::cast_slice(&cards.vertices);
        let indices = bytemuck::cast_slice(&cards.index);
        let records = bytemuck::cast_slice(&rows);
        let limits = device.limits();
        if rows.len() != bounds.len()
            || rows.len() > u32::MAX as usize
            || [vertices, indices, records]
                .iter()
                .any(|b| b.is_empty() || b.len() as BufferAddress > limits.max_buffer_size)
            || records.len() as BufferAddress > limits.max_storage_buffer_binding_size
        {
            return Err("foliage streams exceed adapter limits or have invalid sizes".into());
        }
        let table = buffer(device, "map patch rows", records, BufferUsages::STORAGE);
        let params = [f32::from(grass), cards.wiggle, 0., 0.];
        let binding = Binding::new(device, pipeline, materials, head, &table, texture, params)?;
        let instances = device.create_buffer(&BufferDescriptor {
            label: Some("visible foliage patches"),
            size: (rows.len() * size_of::<u32>()) as BufferAddress,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            grass,
            placements: Patches::new(bounds),
            binding,
            vertices: buffer(device, "foliage cards", vertices, BufferUsages::VERTEX),
            index: buffer(device, "foliage triangles", indices, BufferUsages::INDEX),
            count: cards.index.len() as u32,
            instances,
        })
    }

    fn select(&mut self, queue: &Queue, camera: &Camera) -> usize {
        let dirty = self.placements.select(camera, self.grass);
        if !dirty.is_empty() {
            queue.write_buffer(
                &self.instances,
                (dirty.start * size_of::<u32>()) as BufferAddress,
                bytemuck::cast_slice(&self.placements.selected[dirty]),
            );
        }
        self.placements.selected.len()
    }

    fn draw(&self, pass: &mut RenderPass<'_>) {
        self.binding.bind(pass);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_vertex_buffer(1, self.instances.slice(..));
        pass.set_index_buffer(self.index.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..self.count, 0, 0..self.placements.selected.len() as u32);
    }
}

struct Trees {
    binding: Binding,
    table: Buffer,
    uploaded: Groups,
    mask: Option<(Buffer, Groups)>,
}

impl Trees {
    fn new(
        device: &Device,
        pipeline: &Pipeline,
        materials: &mut Materials,
        head: &Buffer,
        image: usize,
    ) -> Result<Self, String> {
        let table = device.create_buffer(&BufferDescriptor {
            label: Some("near tree leaves"),
            size: (trees::CAPACITY * size_of::<Leaf>()) as BufferAddress,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let binding = Binding::new(device, pipeline, materials, head, &table, image, [0.; 4])?;
        Ok(Self {
            binding,
            table,
            uploaded: [0.; GROUPS],
            mask: None,
        })
    }

    fn update(&mut self, queue: &Queue, crowns: &Crowns) {
        let mut changed = (0..crowns.count).filter(|&i| self.uploaded[i] != crowns.ids[i]);
        if let Some(first) = changed.next() {
            let end = changed.next_back().unwrap_or(first) + 1;
            queue.write_buffer(
                &self.table,
                (first * LEAVES * size_of::<Leaf>()) as BufferAddress,
                bytemuck::cast_slice(&crowns.leaves[first * LEAVES..end * LEAVES]),
            );
            self.uploaded[first..end].copy_from_slice(&crowns.ids[first..end]);
        }
    }
}

#[derive(Default)]
pub(super) struct Resident {
    head: Option<Buffer>,
    basis: Option<Basis>,
    classes: Vec<Class>,
    trees: Option<Trees>,
    groups: Groups,
    patches: usize,
    leaves: u32,
}

impl Resident {
    pub(super) fn upload(
        device: &Device,
        pipeline: &Pipeline,
        materials: &mut Materials,
        plants: Plants,
    ) -> Result<Self, String> {
        if plants.classes.is_empty() && plants.canopy.is_none() {
            return Ok(Self::default());
        }
        pipeline.foliage.prepare(
            device,
            !plants.classes.is_empty(),
            plants.canopy.is_some(),
            1,
        );
        let head = device.create_buffer(&BufferDescriptor {
            label: Some("shared foliage basis"),
            size: size_of::<Basis>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let classes = plants
            .classes
            .into_iter()
            .map(|batch| Class::new(device, pipeline, materials, &head, batch))
            .collect::<Result<_, _>>()?;
        let trees = plants
            .canopy
            .map(|image| Trees::new(device, pipeline, materials, &head, image))
            .transpose()?;
        Ok(Self {
            head: Some(head),
            classes,
            trees,
            ..Default::default()
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.head.is_none()
    }

    pub(super) fn rebind(
        &mut self,
        device: &Device,
        layout: &BindGroupLayout,
        materials: &mut Materials,
    ) {
        let classes = self.classes.iter_mut().map(|c| &mut c.binding);
        let trees = self.trees.iter_mut().map(|t| &mut t.binding);
        for binding in classes.chain(trees) {
            binding.material = materials.group(device, layout, binding.key).clone();
        }
    }

    pub(super) fn update(&mut self, queue: &Queue, frame: &mut Frame) {
        self.groups.fill(0.);
        self.patches = 0;
        self.leaves = 0;
        frame.counts = [0; 3];
        let (Some(head), Some(camera)) = (&self.head, &frame.camera) else {
            return;
        };
        for class in &mut self.classes {
            let count = if frame.reselect {
                class.select(queue, camera)
            } else {
                class.placements.selected.len()
            };
            frame.counts[usize::from(!class.grass)] += count;
            self.patches += count;
        }
        frame.reselect = false;
        if let (Some(trees), Some(crowns)) = (&mut self.trees, &frame.crowns) {
            trees.update(queue, crowns);
            self.groups[..crowns.count].copy_from_slice(&crowns.ids[..crowns.count]);
            self.leaves = (crowns.count * LEAVES) as u32;
            frame.counts[2] = crowns.count;
        }
        if (self.patches != 0 || self.leaves != 0) && self.basis != Some(camera.basis) {
            queue.write_buffer(head, 0, bytemuck::bytes_of(&camera.basis));
            self.basis = Some(camera.basis);
        }
    }

    pub(super) fn write_groups(&mut self, queue: &Queue, groups: &Buffer) {
        let Some(trees) = &mut self.trees else { return };
        // New receivers start with a zeroed mask, including after a live
        // shadow quality change. A stationary selection needs no queue write.
        let (receiver, ids) = trees
            .mask
            .get_or_insert_with(|| (groups.clone(), [0.; GROUPS]));
        if *receiver != *groups {
            *receiver = groups.clone();
            ids.fill(0.);
        }
        if *ids != self.groups {
            queue.write_buffer(groups, 0, bytemuck::bytes_of(&self.groups));
            *ids = self.groups;
        }
    }

    fn draw_cards(&self, pass: &mut RenderPass<'_>, pipeline: Option<&RenderPipeline>) -> usize {
        let Some(pipeline) = pipeline.filter(|_| self.patches != 0) else {
            return 0;
        };
        pass.set_pipeline(pipeline);
        let mut draws = 0;
        for class in &self.classes {
            if !class.placements.selected.is_empty() {
                class.draw(pass);
                draws += 1;
            }
        }
        draws
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, pipes: &Pipelines, wide: bool) -> usize {
        self.draw_samples(pass, pipes, wide, 1)
    }

    pub(super) fn active(&self) -> bool {
        self.patches > 0 || self.leaves > 0
    }

    pub(super) fn draw_msaa(
        &self,
        device: &Device,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        samples: u32,
    ) -> usize {
        if !self.active() {
            return 0;
        }
        pipes.prepare(device, self.patches > 0, self.leaves > 0, samples);
        self.draw_samples(pass, pipes, wide, samples)
    }

    fn draw_samples(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        samples: u32,
    ) -> usize {
        let mut draws = 0;
        if let (Some(trees), Some(pipeline)) = (&self.trees, pipes.canopy(wide, samples)) {
            if self.leaves != 0 {
                pass.set_pipeline(pipeline);
                trees.binding.bind(pass);
                pass.draw(0..4, 0..self.leaves);
                draws += 1;
            }
        }
        draws + self.draw_cards(pass, pipes.cards(wide, samples))
    }

    pub(super) fn cast(&self, pass: &mut RenderPass<'_>, pipes: &Pipelines) {
        // Original billboard geometry still supplies the crown shadow.
        self.draw_cards(pass, pipes.shadow());
    }
}
