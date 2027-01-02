//! Interleave translucent geometry up to the first particle or scene-copy
//! boundary. A target owns a scratch list. Neither eye reorders the pose or
//! the map's instance, lamp and motion streams.
mod list;
mod models;
mod scenery;
#[cfg(test)]
mod tests;

use super::{materials, Materials, Mesh, Pipeline, Resident, Target};
use bfe_render::math::Frustum;
use list::{Draw, Key, Tie};
use wgpu::{BindGroup, BindGroupLayout, Device, IndexFormat, RenderPass};

pub(in crate::graphics) use list::Effect;
pub(super) use list::List;
pub(super) use models::Models;
pub(in crate::graphics) use models::Publication;
pub(in crate::graphics) use scenery::Buckets;
pub(super) use scenery::{Placed, Scenery};

/// The existing material shader applies parity after vertex skinning and
/// instance mirroring. Only declared pairs need the second cached binding.
pub(super) struct Faces {
    pub(super) front: BindGroup,
    pub(super) back: Option<BindGroup>,
}

impl Faces {
    pub(super) fn new(
        device: &Device,
        layout: &BindGroupLayout,
        materials: &mut Materials,
        key: materials::Key,
        paired: bool,
        mirrored: bool,
    ) -> Self {
        let mut bind = |key| materials.group(device, layout, key).clone();
        Self {
            front: bind(if paired {
                key.with_raster(0, mirrored)
            } else {
                key
            }),
            back: paired.then(|| bind(key.with_raster(1, mirrored))),
        }
    }

    fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        indices: std::ops::Range<u32>,
        slots: std::ops::Range<u32>,
    ) -> usize {
        for group in self.back.iter().chain(std::iter::once(&self.front)) {
            pass.set_bind_group(1, group, &[]);
            pass.draw_indexed(indices.clone(), 0, slots.clone());
        }
        1 + usize::from(self.back.is_some())
    }
}

impl List {
    pub(super) fn post(&mut self, effect: Effect, mesh: usize, slot: u32, mirrored: bool) {
        self.effect(
            effect,
            Draw::Post {
                mesh: mesh as u32,
                slot,
                mirrored,
            },
        );
    }

    pub(super) fn shell(&mut self, center: [f32; 3], slot: usize, aura: bool) {
        let id = slot
            + 1
            + if aura {
                crate::online::shields::BUBBLES
            } else {
                0
            };
        self.push(
            Key::shield(center, id),
            Tie::Effect(id as u32),
            Draw::Shell {
                slot: slot as u32,
                aura,
            },
        );
    }
}

pub(super) struct Layer<'a> {
    pub(super) world: &'a Resident,
    pub(super) pipes: &'a Pipeline,
    pub(super) bank: usize,
    pub(super) wide: bool,
    pub(super) camera: &'a [f32; 244],
    pub(super) frustum: &'a Frustum,
    pub(super) lighting: &'a BindGroup,
}

impl Layer<'_> {
    fn collect(&self, list: &mut List) {
        let world = self.world;
        list.begin(self.camera, self.bank == 0);
        if self.bank < 2 {
            list.scenery(
                &world.meshes[self.bank],
                self.bank,
                self.bank == 0,
                self.frustum,
            );
            if self.bank == 0 && world.distant_placements {
                list.scenery(&world.meshes[1], 1, true, self.frustum);
            }
        }
        if self.bank == 1 {
            if let Some(posts) = &world.holograms {
                posts.emit(list);
            }
            if let Some(shields) = &world.shields {
                shields.emit(list, self.camera);
            }
            if let Some(shock) = &world.shock {
                for (i, center) in shock.centers().enumerate() {
                    list.push(
                        Key::shock(center, i),
                        Tie::Effect(i as u32),
                        Draw::Shock(i as u32),
                    );
                }
            }
            if let Some(key) = world.shafts.key() {
                list.effect(key, Draw::Shaft);
            }
            if let Some(key) = world.arcs.as_ref().and_then(super::arcs::Resident::key) {
                list.effect(key, Draw::Ribbon);
            }
        }
        for (i, model) in world.models.banks[self.bank].iter().enumerate() {
            model.emit(list, i as u32);
        }
        list.sort();
    }

    fn mesh(&self, bank: u8, phase: u8, mesh: u32) -> &Mesh {
        &self.world.meshes[bank as usize][phase as usize][mesh as usize]
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, target: &Target) -> usize {
        let Self {
            world,
            pipes,
            bank,
            wide,
            ..
        } = *self;
        let mut list = target.order.borrow_mut();
        self.collect(&mut list);
        let mut runs = list.runs();
        let mut draws = 0;
        let pipelines = &pipes.pipelines[usize::from(wide)];
        let mut pipeline = None;
        let mut buffers = None;
        let mut lights = true;
        while let Some((draw, range)) = runs.next(|draw| match draw {
            Draw::Mesh {
                bank, phase, mesh, ..
            } => self.mesh(bank, phase, mesh).material.back.is_none(),
            _ => false,
        }) {
            let (animated, phase) = match draw {
                Draw::Mesh { phase, .. } => (0, phase as usize),
                Draw::Model(i) => (1, world.models.banks[bank][i as usize].phase),
                _ => {
                    draws += match draw {
                        Draw::Post { mesh, mirrored, .. } => world
                            .holograms
                            .as_ref()
                            .unwrap()
                            .draw(pass, &pipes.holograms, wide, mesh as usize, range, mirrored),
                        Draw::Shell { slot, aura } => world.shields.as_ref().unwrap().draw(
                            pass,
                            &pipes.shields,
                            wide,
                            self.camera,
                            slot as usize,
                            aura,
                        ),
                        Draw::Shaft => world
                            .shafts
                            .draw(pass, &pipes.arcs.ribbons[usize::from(wide)]),
                        Draw::Shock(slot) => world.shock.as_ref().unwrap().draw(
                            pass,
                            &pipes.shock,
                            world,
                            wide,
                            slot,
                        ),
                        Draw::Ribbon => {
                            world
                                .arcs
                                .as_ref()
                                .unwrap()
                                .draw_ribbon(pass, &pipes.arcs, wide)
                        }
                        _ => unreachable!(),
                    };
                    pipeline = None;
                    buffers = None;
                    lights = false;
                    continue;
                }
            };
            if pipeline != Some((animated, phase)) {
                pass.set_pipeline(&pipelines[animated][phase]);
                pipeline = Some((animated, phase));
            }
            if !lights {
                pass.set_bind_group(2, self.lighting, &[]);
                pass.set_bind_group(3, world.lamps.group(&pipes.lamps), &[]);
                lights = true;
            }
            match draw {
                Draw::Mesh {
                    bank, phase, mesh, ..
                } => {
                    let source = self.mesh(bank, phase, mesh);
                    let id = (bank, phase, mesh);
                    if buffers != Some(id) {
                        pass.set_vertex_buffer(0, source.vertices.slice(..));
                        pass.set_vertex_buffer(1, source.instances.slice(..));
                        pass.set_index_buffer(source.indices.slice(..), IndexFormat::Uint32);
                        buffers = Some(id);
                    }
                    draws += source.material.draw(pass, 0..source.count, range);
                }
                Draw::Model(i) => {
                    let model = &world.models.banks[bank][i as usize];
                    // Source bank 2 is reserved for the shared pose buffers.
                    if buffers != Some((2, 0, 0)) {
                        pass.set_vertex_buffer(0, world.vertices.slice(..));
                        pass.set_vertex_buffer(1, world.identity.slice(..));
                        pass.set_vertex_buffer(2, world.previous.slice(..));
                        pass.set_index_buffer(world.indices.slice(..), IndexFormat::Uint32);
                        buffers = Some((2, 0, 0));
                    }
                    draws += world.models.draw(pass, model);
                }
                _ => unreachable!(),
            }
        }
        draws
    }
}
