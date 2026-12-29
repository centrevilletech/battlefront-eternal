//! Planar reflections use the live world and posed buffers. Each reflected
//! camera has its own uniform, since all of these draws can share one submit.
use super::{
    publication::{Mode, Quality},
    view::{self, Reflection, Survey},
    Resident,
};
use crate::{
    graphics::world::{
        effects, horizon, order, visibility, Pipeline, Resident as World, Target, ALPHA, SOLID,
    },
    scene::View,
};
use bfe_render::{
    cameras::layout::shader_frame as camera,
    frame_plan::{
        layout::{facts as f, state as s},
        FramePlan,
    },
};
use std::mem::size_of;
use wgpu::*;

#[derive(Default)]
pub(super) struct Mirror {
    cadence: Option<Box<FramePlan>>,
    images: Option<Images>,
    // Only a successful refresh or a valid hold publishes this frame's key.
    current: Option<[f64; camera::TIME]>,
    projection: [f32; 16],
    draws: usize,
}

pub(super) struct Sample<'a> {
    pub view: &'a TextureView,
    pub projection: [f32; 16],
    pub draws: usize,
}

struct Images {
    target: Target,
    quality: Quality,
    lens: [f64; 4],
    size: [u32; 2],
    cameras: [(Buffer, BindGroup); 3],
}

impl Mirror {
    pub(super) fn sample(&self, view: &View) -> Option<Sample<'_>> {
        if self.current.as_ref()?.as_slice() != &view.values[..camera::TIME] {
            return None;
        }
        let images = self.images.as_ref()?;
        Some(Sample {
            view: &images.target.view,
            projection: self.projection,
            draws: self.draws,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn capture(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut Option<CommandEncoder>,
        pipes: &Pipeline,
        world: &World,
        water: &Resident,
        view: &View,
        size: [u32; 2],
    ) {
        self.current = None;
        self.draws = 0;
        let Some(source) = water.source.as_deref() else {
            return;
        };
        let mode = water.mode;
        if mode.ocean || (water.low && water.textured) {
            return;
        }
        let seen = view::survey(source, mode, view, size, [0.; 2], water.bumps);
        if !seen.near && !seen.far {
            return;
        }
        let plan = self
            .cadence
            .get_or_insert_with(|| Box::new(FramePlan::default()));
        let lens = [
            view.values[0],
            view.values[5],
            view.values[8],
            view.values[9],
        ];
        if self
            .images
            .as_ref()
            .is_none_or(|i| i.quality != mode.quality || i.lens != lens)
        {
            // A zoom, eye replacement or quality toggle must not reuse a
            // projection from the other lens even at the same target size.
            plan.state[s::MIRROR_LEVEL] = f64::NAN;
        }
        if !select(plan, view, mode, seen) {
            return;
        }
        let key = *view.values.first_chunk::<{ camera::TIME }>().unwrap();
        if plan.state[s::MIRROR_HELD] != 0. && self.images.is_some() {
            self.current = Some(key);
            plan.complete(true);
            return;
        }
        let Some(mirror) = view::reflected(view, mode, source.far) else {
            // A refused oblique plane invalidates both this use and any
            // subsequent hold. Never sample a stale above-water image.
            plan.state[s::MIRROR_LEVEL] = f64::NAN;
            return;
        };
        if self.images.as_ref().is_none_or(|i| i.size != seen.size) {
            self.images = Some(Images::new(device, pipes, seen.size, lens, mode.quality));
        }
        let images = self.images.as_mut().unwrap();
        images.quality = mode.quality;
        images.lens = lens;
        let encoder = encoder.get_or_insert_with(|| {
            device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("water reflections"),
            })
        });
        self.draws = images.draw(device, queue, encoder, pipes, world, view, &mirror);
        self.current = Some(key);
        self.projection = mirror.projection_view;
        plan.facts[f::MIRROR_CLIP_VALID] = 1.;
        plan.complete(true);
    }
}

pub(super) fn select(plan: &mut FramePlan, view: &View, mode: Mode, seen: Survey) -> bool {
    let facts = &mut plan.facts;
    facts[f::MIRROR_ENABLED] = f64::from(!mode.ocean);
    facts[f::MIRROR_NEAR] = f64::from(mode.quality == Quality::Ultra);
    facts[f::MIRROR_VISIBLE] = f64::from(seen.near);
    facts[f::MIRROR_FAR_VISIBLE] = f64::from(seen.far);
    facts[f::MIRROR_LEVEL] = mode.level;
    facts[f::MIRROR_SIZE..f::MIRROR_SIZE + 2].copy_from_slice(&seen.size.map(f64::from));
    facts[f::MIRROR_EYE..f::MIRROR_EYE + 3].copy_from_slice(&view::eye(view));
    let v = &view.values[camera::VIEW..];
    facts[f::MIRROR_FORWARD..f::MIRROR_FORWARD + 3].copy_from_slice(&[-v[2], -v[6], -v[10]]);
    facts[f::MIRROR_CLIP_VALID] = 0.;
    plan.select();
    plan.state[s::MIRROR_ELIGIBLE] != 0.
}

/// Use the same pose, material and shadow publication as the main view.
/// Sky and geometry use different projections. Ultra preserves the distant
/// color and clears depth for near bodies, foliage and transparency. Nothing
/// in the reflected list can recurse into the water or the first-person pass.
pub(in crate::graphics::world) fn reflect(
    device: &Device,
    queue: &Queue,
    pipes: &Pipeline,
    world: &World,
) {
    let Some(water) = &world.water else { return };
    let mut encoder = None;
    let mut mirrors = water.mirrors.borrow_mut();
    for (slot, input) in mirrors.iter_mut().zip(&water.views) {
        if let Some((view, size)) = input {
            slot.capture(
                device,
                queue,
                &mut encoder,
                pipes,
                world,
                water,
                view,
                *size,
            );
        } else {
            slot.current = None;
        }
    }
    if let Some(encoder) = encoder {
        queue.submit([encoder.finish()]);
    }
}

impl Images {
    fn new(
        device: &Device,
        pipes: &Pipeline,
        size: [u32; 2],
        lens: [f64; 4],
        quality: Quality,
    ) -> Self {
        let cameras = [
            "plain reflected sky",
            "oblique reflected far",
            "oblique reflected near",
        ]
        .map(|label| {
            let buffer = device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size: size_of::<[f32; 244]>() as BufferAddress,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout: &pipes.water.camera,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            (buffer, group)
        });
        Self {
            // Like the game's mirror, the offscreen image is RGBA8 in
            // both ordinary and wide-color scenes.
            target: Target::new(device, size),
            quality,
            lens,
            size,
            cameras,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        pipes: &Pipeline,
        world: &World,
        view: &View,
        reflection: &Reflection,
    ) -> usize {
        let mut base = [0f32; 244];
        base[..camera::LEN].copy_from_slice(&view.values.map(|v| v as f32));
        base[16..32].copy_from_slice(&reflection.view.map(|v| v as f32));
        base[camera::EYE..camera::TIME].copy_from_slice(&reflection.eye.map(|v| v as f32));
        base[camera::RESOLUTION..camera::RESOLUTION + 2]
            .copy_from_slice(&self.size.map(|v| v as f32));
        base[camera::BUMP] = f32::from(world.options.bump);
        base[camera::TERRAIN_SHADE] = f32::from(world.options.terrain_detail);
        base[camera::AA_SAMPLES] = 0.;
        base[camera::FAR_AA_SAMPLES] = 0.;
        let mut draws = 0;
        let stages = if self.quality == Quality::Ultra { 3 } else { 2 };
        for stage in 0..stages {
            let sky = stage == 0;
            let near = stage == 2;
            let mut values = base;
            let projection = if sky {
                reflection.plain
            } else {
                reflection.clipped
            };
            values[..16].copy_from_slice(&projection.map(|v| v as f32));
            // Mirror samples do not feed reconstruction. Never import a
            // main eye's old matrix or jitter into their coverage.
            values.copy_within(..36, 200);
            values[239] = if near {
                0.
            } else {
                values[camera::FADE].max(0.)
            };
            values[241] = f32::from(!near);
            // A negative fade start on the sky-only camera disables
            // vertical sky follow. A near camera uses the ordinary fade.
            if sky {
                values[242] = -1.;
            } else if near {
                let fade = world
                    .actor_fade
                    .unwrap_or([values[camera::FADE], values[camera::FADE + 1]]);
                values[242..244].copy_from_slice(&fade);
            }
            if let Some(storm) = &world.storm {
                storm.apply_flash(&mut values, usize::from(near));
            }
            let (uniform, camera) = &self.cameras[stage];
            queue.write_buffer(uniform, 0, bytemuck::cast_slice(&values));
            let clip = visibility::clip_matrix(&values);
            let frustum = bfe_render::math::Frustum::from_matrix(&clip);
            let attachment = |view, clear| {
                Some(RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: if sky {
                            LoadOp::Clear(clear)
                        } else {
                            LoadOp::Load
                        },
                        store: StoreOp::Store,
                    },
                })
            };
            // Snapshot this reflected far bank before the near projection
            // begins. An eye's ordinary horizon belongs to a different camera.
            let horizon =
                (near && (values[camera::FADE + 1] > 0. || values[243] > 0.)).then(|| {
                    horizon::Snapshot::capture(
                        device,
                        encoder,
                        pipes,
                        &self.target,
                        &world.shadows,
                        &self.target.view,
                    )
                });
            let receiver = horizon.as_ref().unwrap_or(&world.shadows.receiver);
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some(["reflected sky", "reflected landscape", "reflected battle"][stage]),
                color_attachments: &[
                    attachment(
                        &self.target.view,
                        Color {
                            r: 0.04,
                            g: 0.06,
                            b: 0.09,
                            a: 1.,
                        },
                    ),
                    attachment(&self.target.motion, Color::TRANSPARENT),
                ],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.target.depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, camera, &[]);
            let lighting = |pass: &mut RenderPass<'_>| {
                pass.set_bind_group(2, receiver, &[]);
                pass.set_bind_group(3, world.lamps.group(&pipes.lamps), &[]);
            };
            lighting(&mut pass);
            if sky {
                draws += pipes.draw_sky(&mut pass, world, false, &frustum);
                continue;
            }
            let bank = usize::from(near);
            for phase in SOLID..ALPHA {
                let meshes = &world.meshes[bank][phase];
                if !meshes.is_empty() {
                    pass.set_pipeline(&pipes.pipelines[0][0][phase]);
                    for mesh in meshes {
                        if mesh.near {
                            draws += mesh.draw_level(&mut pass, &frustum, None, Some(&values));
                        }
                    }
                }
                if !near {
                    if world.distant_placements {
                        for mesh in world.meshes[1][phase].iter().filter(|m| m.far) {
                            pass.set_pipeline(&pipes.pipelines[0][0][phase]);
                            draws += usize::from(mesh.draw(&mut pass, &frustum));
                        }
                    }
                    if phase == SOLID {
                        for mesh in world.meshes[1][SOLID].iter().filter(|m| m.key.overview()) {
                            pass.set_pipeline(&pipes.pipelines[0][0][SOLID]);
                            draws += mesh.draw_level(
                                &mut pass,
                                &frustum,
                                Some(world.far_terrain),
                                Some(&values),
                            );
                        }
                        if let Some(traffic) = &world.traffic {
                            draws += traffic.draw(&mut pass, &pipes.traffic, false);
                            lighting(&mut pass);
                        }
                    }
                    let parts = &world.ship_parts[phase];
                    if !parts.is_empty() {
                        pass.set_pipeline(&pipes.pipelines[0][1][phase]);
                        world.draw_list(&mut pass, parts, true);
                        draws += parts.len();
                    }
                    continue;
                }
                let actors = &world.actors[0][phase];
                if !actors.is_empty() {
                    pass.set_pipeline(&pipes.pipelines[0][1][phase]);
                    world.draw_actors(&mut pass, false, phase, true);
                    draws += actors.len();
                }
                if phase == SOLID {
                    draws += world.cables.draw(&mut pass, &pipes.cables[0]);
                    draws += world.foliage.draw(&mut pass, &pipes.foliage, false);
                    lighting(&mut pass);
                }
            }
            draws += order::Layer {
                world,
                pipes,
                bank,
                wide: false,
                camera: &values,
                frustum: &frustum,
                lighting: receiver,
            }
            .draw(&mut pass, &self.target);
            if !near {
                if let Some(storm) = &world.storm {
                    draws += storm.draw_bolt(&mut pass, &pipes.storm, false);
                }
            }
            if near {
                // No main-camera soft-depth or screen copies in a mirror.
                let depth = &pipes.particles.no_depth;
                let layers = effects::Layers {
                    world,
                    pipes,
                    depth,
                    wide: false,
                };
                draws += layers.before_fountains(&mut pass);
                draws += layers.before_distortion(&mut pass, &values, &clip);
                draws +=
                    world
                        .atmosphere
                        .draw(&mut pass, &pipes.atmosphere, &self.target, false, depth);
                draws += layers.after_distortion(&mut pass, None);
            }
        }
        draws
    }
}
