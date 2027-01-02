//! Flat and shore-clipped water. Both eyes share a display phase and a
//! compact cell mesh, but never a reflected camera or a screen snapshot.
mod contacts;
mod mirror;
mod pipelines;
mod publication;
mod screen;
mod view;
#[cfg(test)]
mod tests;

pub(super) use mirror::reflect;
pub(super) use pipelines::Pipelines;
pub(crate) use publication::Frame;
pub(super) use screen::Copy;

use super::{bloom, buffer, materials, Materials, Target, COLOR, DEPTH};
use crate::{graphics::map::Water, scene::View, water_host::camera_range};
use bfe_environment::{
    layout::{surface_config as cfg, surface_result as out},
    surface_math::{Math, V8},
};
use publication::{Mode, Quality, Source};
use std::{cell::RefCell, rc::Rc};
use wgpu::*;

#[derive(Default, Clone, Copy)]
pub(super) struct Plan {
    pub near: bool,
    pub far: bool,
    pub copy_depth: bool,
    pub fog: bool,
    pub tint: bool,
    pub mirror_draws: usize,
}

/// Uniform layout shared with water/draw.wgsl. Projection and visibility are
/// filled per eye after the common publication has been uploaded.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Draw {
    reflected: [f32; 16],
    flags: [f32; 4],
    span: [f32; 4],
    ground: [f32; 4],
    clocks: [f32; 4],
    phase: [f32; 4],
    distortion: [f32; 4],
    underwater: [f32; 4],
    scattering_far: [f32; 4],
    waders: [[f32; 4]; 8],
}

impl Draw {
    fn publish(&mut self, water: &publication::Published) {
        let r = &water.phase.result;
        self.flags = [
            match water.mode.quality {
                Quality::Low => 0.,
                Quality::High => 1.,
                Quality::Ultra => 2.,
            },
            0.,
            0.,
            if water.source.near_fog { 2. } else { 1. },
        ];
        self.ground = water.source.ground;
        self.underwater = water.source.tint;
        // The water material keeps its own depth range even when the far
        // scenery camera is extended. RGB remains the underwater fog tint.
        self.scattering_far[3] = water.source.far as f32;
        self.clocks = [
            r[out::TIME] as f32,
            r[out::WAVE] as f32,
            water.previous_wave,
            r[out::SHORE_TIME] as f32,
        ];
        self.phase = [
            r[out::NORMAL_MIX] as f32,
            r[out::BUMP_MIX] as f32,
            r[out::MASK_MIX] as f32,
            water.phase.config[cfg::HEIGHT] as f32,
        ];
        for (wader, row) in self.waders.iter_mut().zip(r[out::WADERS..].as_chunks::<4>().0) {
            *wader = std::array::from_fn(|i| row[i] as f32);
        }
        self.distortion[3] = f32::from(self.waders.iter().any(|row| row[3] > 0.));
    }

    fn lens(
        &mut self,
        view: &View,
        mode: Mode,
        seen: view::Survey,
        mirror: Option<&mirror::Sample<'_>>,
    ) {
        let [near, far] = camera_range(&view.values);
        self.span = [near as f32, far as f32, seen.range[0], seen.range[1]];
        self.flags[1] = f32::from(mirror.is_some());
        self.flags[2] = f32::from(view.values[33] < mode.level);
        if let Some(mirror) = mirror {
            self.reflected = mirror.projection;
        }
        let v = &view.values[16..];
        let yaw = V8::atan2(-v[2], -v[10]) - std::f64::consts::FRAC_PI_2;
        self.distortion[..3].copy_from_slice(&[
            V8::cos(yaw) as f32,
            V8::sin(yaw) as f32,
            seen.distortion,
        ]);
    }
}

pub(super) struct Resident {
    pub(super) low: bool,
    textured: bool,
    anisotropy: u16,
    bumps: bool,
    vertices: Buffer,
    indices: Buffer,
    count: u32,
    pairs: [Vec<BindGroup>; 3],
    rates: [f32; 4],
    animated: [usize; 3],
    source: Option<Rc<Source>>,
    mode: Mode,
    draw: Draw,
    views: [Option<(View, [u32; 2])>; 2],
    mirrors: RefCell<[mirror::Mirror; 2]>,
    contacts: contacts::Contacts,
}

fn frame(seconds: f32, rate: f32, count: usize) -> usize {
    (seconds * rate).floor().rem_euclid(count as f32) as usize % count
}

impl Resident {
    pub(super) fn upload(
        device: &Device,
        pipes: &Pipelines,
        materials: &Materials,
        water: Option<Water>,
    ) -> Result<Option<Self>, String> {
        let Some(water) = water else { return Ok(None) };
        let vertices = bytemuck::cast_slice(&water.surface.vertices);
        let indices = bytemuck::cast_slice(&water.surface.index);
        if vertices.len().max(indices.len()) as BufferAddress > device.limits().max_buffer_size {
            return Err("water mesh exceeds device buffer capacity".into());
        }
        let pipes = pipes.load(device);
        let look = buffer(
            device,
            "water settings",
            bytemuck::bytes_of(&water.look),
            BufferUsages::UNIFORM,
        );
        let main = water
            .main
            .and_then(|id| materials.images.get(id))
            .unwrap_or(&materials.white);
        let pairs = std::array::from_fn(|sequence| {
            let ids = &water.frames[sequence];
            let len = ids.len().max(1);
            let picture = |index: usize| {
                let found = ids
                    .get(index % len)
                    .and_then(|&id| materials.images.get(id));
                BindingResource::TextureView(found.unwrap_or(&materials.white))
            };
            (0..len)
                .map(|index| {
                    if sequence == 1 {
                        device.create_bind_group(&BindGroupDescriptor {
                            label: Some("water bump pair"),
                            layout: &pipes.bump,
                            entries: &[
                                BindGroupEntry {
                                    binding: 0,
                                    resource: picture(index),
                                },
                                BindGroupEntry {
                                    binding: 1,
                                    resource: picture(index + 1),
                                },
                            ],
                        })
                    } else {
                        device.create_bind_group(&BindGroupDescriptor {
                            label: Some("water normal or mask pair"),
                            layout: &pipes.material,
                            entries: &[
                                BindGroupEntry {
                                    binding: 0,
                                    resource: look.as_entire_binding(),
                                },
                                BindGroupEntry {
                                    binding: 2,
                                    resource: BindingResource::TextureView(main),
                                },
                                BindGroupEntry {
                                    binding: 3,
                                    resource: picture(index),
                                },
                                BindGroupEntry {
                                    binding: 4,
                                    resource: picture(index + 1),
                                },
                            ],
                        })
                    }
                })
                .collect()
        });
        Ok(Some(Self {
            low: false,
            textured: water.main.is_some(),
            anisotropy: 1,
            bumps: !water.frames[1].is_empty(),
            vertices: buffer(device, "water vertices", vertices, BufferUsages::VERTEX),
            indices: buffer(device, "water indices", indices, BufferUsages::INDEX),
            count: water.surface.index.len() as u32,
            pairs,
            rates: water.look.rates,
            animated: [0; 3],
            draw: Draw {
                scattering_far: water.look.tint,
                ..Default::default()
            },
            source: None,
            mode: Mode::default(),
            views: [None; 2],
            mirrors: Default::default(),
            contacts: Default::default(),
        }))
    }

    /// Phase, animation indices and geometry are shared by the eyes. Use the
    /// actual frame counts selected at image admission, even for sparse packs.
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        frame: &Frame,
    ) {
        let Some(water) = frame.published.as_deref() else {
            return;
        };
        self.anisotropy = frame.anisotropy.clamp(1, 16);
        self.mode = water.mode;
        self.low = self.mode.quality == Quality::Low;
        self.source = Some(water.source.clone());
        self.views = water.views;
        self.draw.publish(water);
        let r = &water.phase.result;
        self.animated = std::array::from_fn(|i| {
            let index = r[[out::NORMAL_A, out::BUMP_A, out::MASK_A][i]];
            (index.rem_euclid(self.pairs[i].len() as f64) as usize) % self.pairs[i].len()
        });
        self.contacts.update(
            device,
            queue,
            pipes.loaded(),
            materials,
            water,
            frame.ripple,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_view(
        &self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        target: &Target,
        color: &TextureView,
        view: &View,
        offset: [f32; 3],
    ) -> Plan {
        let pipes = pipes.loaded();
        let mut cache = target.water.borrow_mut();
        let mut values = self.draw;
        let mut plan = Plan::default();
        let mut visible = true;
        let mirrors = self.mirrors.borrow();
        let mirror = mirrors.iter().find_map(|m| m.sample(view));
        if let Some(source) = self.source.as_deref() {
            let size = [target.color.width(), target.color.height()];
            let seen = view::survey(
                source,
                self.mode,
                view,
                size,
                [offset[0], offset[1]],
                self.bumps,
            );
            let (tint, fog) = self.mode.underwater(&source.state, view::eye(view));
            plan.tint = tint && source.tint[3] > 0.;
            plan.fog = fog;
            plan.far = seen.far;
            visible = seen.near;
            plan.mirror_draws = mirror.as_ref().map_or(0, |m| m.draws);
            values.lens(view, self.mode, seen, mirror.as_ref());
        }
        // Wake geometry is independent of the surface box test. The two
        // shore batches, by contrast, follow the near surface's visibility.
        plan.near = visible || self.contacts.has_rings();
        plan.copy_depth = visible && !self.low;
        if !plan.near && !plan.far && !plan.fog && !plan.tint {
            if let Some(eye) = cache.as_mut() {
                eye.plan = plan;
            }
            return plan;
        }
        let format = (plan.copy_depth || plan.fog).then_some(color.texture().format());
        let eye = Copy::ensure(
            &mut cache,
            device,
            pipes,
            target,
            format,
            &values,
            self.anisotropy,
        );
        eye.publish(
            device,
            queue,
            pipes,
            target,
            &values,
            plan,
            visible,
            mirror.as_ref(),
        );
        plan
    }

    fn surface(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &pipelines::Variant,
        eye: &Copy,
        seconds: f32,
    ) -> usize {
        let pair = |i: usize| {
            let frames = &self.pairs[i];
            let index = if self.source.is_some() {
                self.animated[i]
            } else {
                frame(seconds, self.rates[i], frames.len())
            };
            &frames[index]
        };
        let textured = self.low && self.textured;
        let pipeline = if textured {
            &pipes.textured
        } else if self.low {
            &pipes.multiply
        } else {
            &pipes.enhanced
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, pair(if textured { 2 } else { 0 }), &[]);
        pass.set_bind_group(2, pair(1), &[]);
        pass.set_bind_group(3, eye.scene(), &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..self.count, 0, 0..1);
        if self.low && !textured && eye.reflected {
            pass.set_pipeline(&pipes.reflection);
            pass.draw_indexed(0..self.count, 0, 0..1);
            return 2;
        }
        1
    }

    pub(super) fn draw_far(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        target: &Target,
        wide: bool,
        seconds: f32,
    ) -> usize {
        let cache = target.water.borrow();
        let Some(eye) = cache.as_ref().filter(|c| c.plan.far) else {
            return 0;
        };
        self.surface(
            pass,
            &pipes.loaded().variants[usize::from(wide)],
            eye,
            seconds,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        pipes: &Pipelines,
        target: &Target,
        color: &TextureView,
        camera: &BindGroup,
        seconds: f32,
    ) -> usize {
        if self.mode.ocean {
            return 0;
        }
        let pipes = pipes.loaded();
        let source = color.texture();
        let mut cache = target.water.borrow_mut();
        let fallback = (!self.low && self.source.is_none()).then_some(source.format());
        let eye = Copy::ensure(
            &mut cache,
            device,
            pipes,
            target,
            fallback,
            &self.draw,
            self.anisotropy,
        );
        if eye.surface && !self.low {
            eye.snapshot(encoder, source);
        }
        let attachment = |view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("water and contacts"),
            color_attachments: &[attachment(color), attachment(&target.motion)],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_bind_group(0, camera, &[]);
        let variant = &pipes.variants[usize::from(source.format() == bloom::WIDE)];
        let mut draws = 0;
        if eye.surface {
            draws += self.surface(&mut pass, variant, eye, seconds);
        }
        draws
            + self
                .contacts
                .draw(&mut pass, variant, eye.scene(), eye.surface)
    }
}

#[cfg(test)]
#[test]
fn independent_animation_rates_wrap_on_the_same_clock() {
    assert_eq!(frame(1.25, 12., 16), 15);
    assert_eq!(frame(1.25, 4., 4), 1);
    assert_eq!(frame(1.25, 0., 1), 0);
    assert_eq!(frame(2., 12., 8), 0);
}
