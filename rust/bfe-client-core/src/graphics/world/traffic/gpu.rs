//! Geometry lives for one battle. Updating flight replaces the instance
//! data once, including when two eyes replay the same publication.
use super::{buffer, pipelines::Style, Frame, Key, Materials, Pipeline, Pipelines, Source};
use crate::graphics::world::{self, ocean::probe::Probe};
use bfe_render::cameras::layout::shader_frame as camera;
use std::ops::Range;
use wgpu::*;

struct Part {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
    key: Key,
    material: BindGroup,
}

impl Part {
    fn upload(
        device: &Device,
        layout: &BindGroupLayout,
        materials: &mut Materials,
        source: Source,
    ) -> Result<Self, String> {
        let limit = device.limits().max_buffer_size;
        let indices = bytemuck::cast_slice(&source.indices);
        if source.vertices.len() as BufferAddress > limit || indices.len() as BufferAddress > limit
        {
            return Err("sky traffic exceeds adapter buffer capacity".into());
        }
        Ok(Self {
            vertices: buffer(device, "sky model", &source.vertices, BufferUsages::VERTEX),
            indices: buffer(device, "sky triangles", indices, BufferUsages::INDEX),
            count: u32::try_from(source.indices.len()).map_err(|_| "sky index count overflow")?,
            material: materials.group(device, layout, source.key).clone(),
            key: source.key,
        })
    }
}

struct Draw {
    part: usize,
    style: Style,
    instances: Range<u32>,
}

pub(in crate::graphics::world) struct Resident {
    parts: Vec<Option<Part>>,
    poses: Buffer,
    draws: Vec<Draw>,
    probe: Box<Probe>,
    enhanced: bool,
}

impl Resident {
    fn new(
        device: &Device,
        pipeline: &Pipeline,
        frame: &mut Frame,
        materials: &mut Materials,
    ) -> Result<Self, String> {
        let size = std::mem::size_of_val(frame.flights.poses.as_slice()) as BufferAddress;
        if size > device.limits().max_buffer_size {
            return Err("sky poses exceed adapter buffer capacity".into());
        }
        let mut parts: Vec<_> = (0..frame.sources.len()).map(|_| None).collect();
        for &(_, i) in &frame.parts {
            // Each part has one static mesh, regardless of how many classes
            // or fade groups reuse it. Drop any unused era's CPU geometry.
            if let Some(source) = frame.sources.get_mut(i).and_then(Option::take) {
                parts[i] = Some(Part::upload(
                    device,
                    &pipeline.materials,
                    materials,
                    source,
                )?);
            }
        }
        frame.sources = Vec::new();
        let pipes = &pipeline.traffic;
        let programs = pipes.load(device);
        let probe = Probe::with_layout(device, &pipes.camera, &programs.sky, &programs.sampler, 64);
        let poses = device.create_buffer(&BufferDescriptor {
            label: Some("sky traffic poses"),
            size,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            parts,
            poses,
            draws: Vec::with_capacity(frame.parts.len() * 2),
            probe: Box::new(probe),
            enhanced: false,
        })
    }

    pub(in crate::graphics::world) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        frame: &mut Frame,
        materials: &mut Materials,
    ) -> Result<(), String> {
        if frame.flights.poses.is_empty() || frame.parts.is_empty() {
            if let Some(gpu) = slot {
                gpu.draws.clear();
                gpu.enhanced = false;
            }
            return Ok(());
        }
        let gpu = match slot {
            Some(gpu) => gpu,
            slot => slot.insert(Self::new(device, pipeline, frame, materials)?),
        };
        let data = bytemuck::cast_slice(&frame.flights.poses);
        world::upload(device, queue, &mut gpu.poses, data)?;
        // Sampling changes can replace groups without touching the model.
        for part in gpu.parts.iter_mut().flatten() {
            let bind = materials.group(device, &pipeline.materials, part.key);
            if *bind != part.material {
                part.material = bind.clone();
            }
        }
        if frame.probe_view.is_some() && !gpu.enhanced {
            gpu.probe.invalidate();
        }
        gpu.enhanced = frame.probe_view.is_some();
        gpu.collect(frame);
        Ok(())
    }

    fn collect(&mut self, frame: &Frame) {
        self.draws.clear();
        for layer in 0..2 {
            for &(class, index) in &frame.parts {
                let Some(part) = self.parts.get(index).and_then(Option::as_ref) else {
                    continue;
                };
                let Some(pair) = frame.flights.ranges.get(class) else {
                    continue;
                };
                if pair[layer].is_empty() {
                    continue;
                }
                self.draws.push(Draw {
                    part: index,
                    style: Style::new(part.key.blend, layer != 0),
                    instances: pair[layer].clone(),
                });
            }
        }
    }

    pub(in crate::graphics::world) fn active(&self) -> bool {
        !self.draws.is_empty()
    }

    pub(in crate::graphics::world) fn capture(
        &self,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        world: &world::Resident,
        frame: &Frame,
    ) {
        let Some(view) = frame.probe_view.as_ref().filter(|_| self.active()) else {
            return;
        };
        self.probe.capture_sky(
            device,
            queue,
            view,
            view.values[camera::TIME],
            |pass, frustum| {
                pass.set_bind_group(2, &world.shadows.receiver, &[]);
                pass.set_bind_group(3, world.lamps.group(&pipeline.lamps), &[]);
                pipeline.draw_sky(pass, world, false, frustum);
            },
        );
    }

    pub(in crate::graphics::world) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
    ) -> usize {
        if self.draws.is_empty() {
            return 0;
        }
        let programs = &pipes.get().variants[usize::from(wide)];
        pass.set_vertex_buffer(1, self.poses.slice(..));
        pass.set_bind_group(2, &self.probe.bind, &[]);
        let mut active = None;
        for draw in &self.draws {
            let part = self.parts[draw.part].as_ref().expect("admitted sky model");
            if active != Some(draw.style) {
                pass.set_pipeline(&programs[draw.style as usize]);
                active = Some(draw.style);
            }
            pass.set_bind_group(1, &part.material, &[]);
            pass.set_vertex_buffer(0, part.vertices.slice(..));
            pass.set_index_buffer(part.indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(0..part.count, 0, draw.instances.clone());
        }
        self.draws.len()
    }
}
