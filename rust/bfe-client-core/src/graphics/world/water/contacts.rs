//! The environment publishes compact prefixes in separate attribute arrays.
//! Keep their native layout on the GPU and upload the shore only on changes.
use super::{
    buffer,
    pipelines::{Programs, Variant},
    publication::Published,
    Materials,
};
use bfe_environment::layout::{surface as lim, surface_result as out};
use wgpu::*;

const MAX_VERTICES: BufferAddress = (lim::RIPPLES * lim::SEGMENTS * 4) as BufferAddress;
const UV: BufferAddress = MAX_VERTICES * 12;
const ALPHA: BufferAddress = UV + MAX_VERTICES * 8;
const PHASE: BufferAddress = lim::SHORE_PATCHES as BufferAddress * 16;

struct Rings {
    data: Buffer,
    index: Buffer,
}

struct Patches {
    data: Buffer,
    held: usize,
}

#[derive(Default)]
pub(super) struct Contacts {
    rings: Option<Rings>,
    patches: Option<Patches>,
    texture: Option<BindGroup>,
    indices: u32,
    instances: u32,
}

fn stream(device: &Device, label: &str, size: BufferAddress) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Contacts {
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Programs,
        materials: &Materials,
        water: &Published,
        ripple: Option<usize>,
    ) {
        self.indices = 0;
        self.instances = 0;
        if water.mode.ocean || water.mode.quality == super::Quality::Low {
            return;
        }
        let phase = &water.phase;
        let count = (phase.result[out::QUADS] as usize).min(lim::RIPPLES * lim::SEGMENTS);
        if water.mode.rings && count != 0 {
            let rings = self.rings.get_or_insert_with(|| {
                let index =
                    bfe_render::effect_resources::ring_topology(lim::RIPPLES * lim::SEGMENTS);
                Rings {
                    data: stream(device, "water wake attributes", ALPHA + MAX_VERTICES * 4),
                    index: buffer(
                        device,
                        "water wake topology",
                        bytemuck::cast_slice(&index),
                        BufferUsages::INDEX,
                    ),
                }
            });
            let vertices = count * 4;
            queue.write_buffer(
                &rings.data,
                0,
                bytemuck::cast_slice(&phase.positions[..vertices * 3]),
            );
            queue.write_buffer(
                &rings.data,
                UV,
                bytemuck::cast_slice(&phase.uvs[..vertices * 2]),
            );
            queue.write_buffer(
                &rings.data,
                ALPHA,
                bytemuck::cast_slice(&phase.alpha[..vertices]),
            );
            self.indices = (count * 6) as u32;
        }
        let shore = &phase.shore;
        let count = shore.count.min(lim::SHORE_PATCHES);
        if water.mode.shore > 0. && count != 0 {
            let patches = self.patches.get_or_insert_with(|| Patches {
                data: stream(
                    device,
                    "waterline intersections",
                    PHASE + lim::SHORE_PATCHES as BufferAddress * 4,
                ),
                held: 0,
            });
            if shore.dirty || count != patches.held {
                queue.write_buffer(
                    &patches.data,
                    0,
                    bytemuck::cast_slice(&shore.points[..count * 4]),
                );
                queue.write_buffer(
                    &patches.data,
                    PHASE,
                    bytemuck::cast_slice(&shore.phases[..count]),
                );
                patches.held = count;
            }
            self.instances = count as u32;
        }
        if self.indices != 0 || self.instances != 0 {
            self.texture.get_or_insert_with(|| {
                let image = ripple
                    .and_then(|i| materials.images.get(i))
                    .unwrap_or(&materials.white);
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("water wake image"),
                    layout: &pipes.ripple,
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(image),
                    }],
                })
            });
        }
    }

    pub(super) fn has_rings(&self) -> bool {
        self.indices != 0
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Variant,
        eye: &BindGroup,
        visible: bool,
    ) -> usize {
        let Some(texture) = &self.texture else {
            return 0;
        };
        let mut draws = 0;
        if let Some(rings) = self.rings.as_ref().filter(|_| self.indices != 0) {
            pass.set_pipeline(&pipes.rings);
            pass.set_bind_group(1, eye, &[]);
            pass.set_bind_group(2, texture, &[]);
            pass.set_vertex_buffer(0, rings.data.slice(..UV));
            pass.set_vertex_buffer(1, rings.data.slice(UV..ALPHA));
            pass.set_vertex_buffer(2, rings.data.slice(ALPHA..));
            pass.set_index_buffer(rings.index.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(0..self.indices, 0, 0..1);
            draws += 1;
        }
        if let Some(patches) = self
            .patches
            .as_ref()
            .filter(|_| visible && self.instances != 0)
        {
            pass.set_pipeline(&pipes.shore);
            pass.set_bind_group(1, eye, &[]);
            pass.set_bind_group(2, texture, &[]);
            pass.set_vertex_buffer(0, patches.data.slice(..PHASE));
            pass.set_vertex_buffer(1, patches.data.slice(PHASE..));
            pass.draw(0..4, 0..self.instances);
            pass.draw(4..8, 0..self.instances);
            draws += 2;
        }
        draws
    }
}
