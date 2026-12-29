//! Record the distant, near and first-person draws for one camera.
use super::*;
use bfe_render::cameras::layout::shader_frame as frame;

impl Pipeline {
    /// The camera and model motion paths always use unjittered matrices.
    /// Only raster coordinates receive the temporal sampling offset.
    pub fn encode(
        &self,
        device: &Device,
        queue: &Queue,
        world: &Resident,
        sample: Sample<'_>,
        target: &Target,
    ) -> (CommandEncoder, usize) {
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut cache = target.bloom.borrow_mut();
        let chain = bloom::Chain::for_target(
            &mut cache,
            device,
            &self.bloom,
            &target.view,
            world.post.for_view(world.look_table.as_ref(), target.post_view),
            queue,
        );
        let color = chain.map_or(&target.view, |c| &c.scene);
        let wide = color.texture().format() == bloom::WIDE;
        let pipelines = &self.pipelines[usize::from(wide)];
        let mut draws = 0;
        let soft = world.soft_depth();
        let occlusion = world.options.occlusion;
        if occlusion.is_none() {
            target.occlusion.borrow_mut().take();
        }
        let steam = world.atmosphere.has_steam();
        let wet = world.water.as_ref().filter(|_| !world.skip_flat_water).map_or_else(water::Plan::default, |w| {
            w.prepare_view(device, queue, &self.water, target, color, sample.view, sample.offset)
        });
        draws += wet.mirror_draws;
        let copy_depth = soft || steam || wet.copy_depth;
        let mut camera = [0f32; 244];
        camera[..200].copy_from_slice(&sample.view.values.map(|v| v as f32));
        for (out, &v) in camera[200..236].iter_mut().zip(&sample.previous.values) {
            *out = v as f32;
        }
        camera[236..239].copy_from_slice(&sample.offset);
        camera[frame::BUMP] = f32::from(world.options.bump);
        camera[frame::TERRAIN_SHADE] = f32::from(world.options.terrain_detail);
        camera[240] = f32::from(soft);
        // Project subpixel effects against the current render target, including asymmetric eyes.
        let resolution = frame::RESOLUTION;
        camera[resolution..resolution + 2]
            .copy_from_slice(&[target.color.width() as f32, target.color.height() as f32]);
        // Give distant low-detail copies their own depth buffer contents.
        // The near pass keeps the distant color, then clears depth so the
        // detailed surfaces win even when the two copies are coplanar.
        let distant_ground = || {
            world.meshes[1][SOLID]
                .iter()
                .filter(|mesh| mesh.key.overview())
        };
        let first = usize::from(
            world.meshes[0].iter().all(Vec::is_empty)
                && world.ship_parts.iter().all(Vec::is_empty)
                && !world.models.active(0)
                && !world.distant_placements
                && !wet.far
                && !world.storm.as_ref().is_some_and(storm::Resident::active)
                && !world.ocean.as_ref().is_some_and(ocean::Resident::active)
                && !world.traffic.as_ref().is_some_and(traffic::Resident::active)
                && distant_ground().next().is_none(),
        );
        let output = target.post_view.output;
        // Raw offscreen targets and explicit motion readbacks expose both
        // attachments, even when checking a non-temporal lens.
        let keep_history = target.post_view.temporal
            || output == [0; 2]
            || target.motion.texture().usage().contains(TextureUsages::COPY_SRC);
        let reconstructed = target.post_view.temporal ||
            (output[0] > 0 && target.color.width() > output[0]);
        let count = if reconstructed { 1 } else { world.options.samples };
        if count <= 1 {
            target.samples.borrow_mut().take();
        }
        let mut far_cache = target.distant.borrow_mut();
        let scaled = if first == 0 {
            far::Scaled::prepare(
                &mut far_cache, device, &self.distant, color,
                output, world.options.reduced_far,
            )
        } else {
            None
        };
        let range = world.actor_fade.unwrap_or([camera[frame::FADE], camera[frame::FADE + 1]]);
        let fade = first == 0 && (camera[frame::FADE + 1] > 0. || range[1] > 0.);
        // The multisample resolver blends coverage over the previous color.
        // Otherwise the near pass can start fresh and draw its own background.
        let mut horizon_cache = (fade && count <= 1).then(|| target.horizon.borrow_mut());
        let backdrop = horizon_cache.as_deref_mut().map(|cache| {
            horizon::Snapshot::prepare(cache, device, self, &world.shadows, color)
        });
        let distant_color = backdrop.map_or(color, |s| &s.view);
        let original = camera;
        let has_view = world.actors[1].iter().any(|a| !a.is_empty())
            || world.models.active(2)
            || world.arcs.as_ref().is_some_and(|a| a.has_capsules(true));
        let last_bank = if has_view { 2 } else { 1 };
        for bank in first..=last_bank {
            let mut camera = original;
            if bank == 1 {
                if let Some(layer) = scaled {
                    layer.expand(&mut encoder, distant_color, &target.motion);
                    draws += 1;
                }
            }
            let distant = scaled.filter(|_| bank == 0);
            let color = if bank == 0 {
                distant.map_or(distant_color, |layer| &layer.color)
            } else {
                color
            };
            let motion = distant.map_or(&target.motion, |layer| &layer.motion);
            if let Some(layer) = distant {
                camera[resolution..resolution + 2].copy_from_slice(&layer.extent.map(|v| v as f32));
            }
            camera[241] = f32::from(bank == 0);
            if bank == 1 {
                // Fading cutouts use the effective sample count even though
                // the sorted pass runs after the multisample resolve.
                camera[frame::AA_SAMPLES] = count as f32;
                camera[242..244].copy_from_slice(&range);
            }
            let view = bank == 2;
            if bank == 0 {
                if let Some([z, w]) = world.far_projection {
                    for start in [0, 200] {
                        camera[start + 10] = z;
                        camera[start + 14] = w;
                    }
                }
                camera[239] = camera[64].max(0.);
            }
            if view {
                // The fourth offset component is the far-bank minimum depth.
                // The view projection has no distant geometry.
                camera[239] = -1.;
                use crate::graphics::actors::ViewLens;
                let lens = if sample.headset {
                    ViewLens::Headset
                } else {
                    ViewLens::Desktop(world.arms_scale)
                };
                if let Some(lights) = world.view_lights.as_ref() {
                    lights.apply(&mut camera);
                }
                // Keep both seat projections for a cockpit, including geometry
                // beyond the narrower depth range used for infantry arms.
                if !world.cockpit {
                    let projection = |v: &View| lens.projection(&v.values).map(|f| f as f32);
                    camera[..16].copy_from_slice(&projection(sample.view));
                    camera[200..216].copy_from_slice(&projection(sample.previous));
                }
            }
            if let Some(storm) = &world.storm {
                storm.apply_flash(&mut camera, bank);
            }
            queue.write_buffer(&self.frames[bank].0, 0, bytemuck::cast_slice(&camera));
            let clip = visibility::clip_matrix(&camera);
            let frustum = bfe_render::math::Frustum::from_matrix(&clip);
            let horizon = (bank == 1 && fade && backdrop.is_none())
                .then(|| horizon::Snapshot::capture(device, &mut encoder, self, target, &world.shadows, color));
            let background = backdrop.filter(|_| bank == 1);
            let lighting = background.map(|s| &s.receiver)
                .or(horizon.as_ref()).unwrap_or(&world.shadows.receiver);
            // End the near opaque pass only when something needs a snapshot.
            // Preserve world color, depth and any live motion across the boundary.
            let distortion = if bank == 1 {
                world.distortion.plan(&camera, &frustum, target)
            } else {
                distortion::Plan::default()
            };
            let fountains = if bank == 1 {
                world.fountains.plan(&frustum)
            } else {
                fountains::Plan::default()
            };
            let sample_depth = copy_depth || fountains.active() || distortion.needs_depth();
            let split = bank == 1 && (sample_depth || wet.near || occlusion.is_some() || target.reactive.is_some());
            // Every visible refractor copies only the layers behind it.
            let transparent = usize::from(split);
            let sprites = transparent + usize::from(fountains.jets);
            let last = sprites + usize::from(!distortion.is_empty());
            // A final, read-only transparent pass can use the same depth for
            // hardware occlusion and soft intersections. Other consumers
            // need the opaque value even after intervening depth writes.
            let direct = target.direct_particle_depth.as_ref().filter(|_| {
                bank == 1 && soft && !steam && !wet.copy_depth && !wet.near &&
                    !fountains.active() && distortion.is_empty() && !world.models.writes_near_depth()
            });
            let depth = if view {
                target.foreground.get_or_init(|| {
                    materials::texture(
                        device,
                        "view depth",
                        [target.color.width(), target.color.height()],
                        DEPTH,
                        TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                        1,
                    )
                    .create_view(&Default::default())
                })
            } else {
                distant.map_or(&target.depth, |layer| &layer.depth)
            };
            let multisampled = count > 1 && bank > 0 && (
                !world.actors[bank - 1][SOLID].is_empty()
                    || (!view && (!world.meshes[bank][SOLID].is_empty() || world.foliage.active()))
            );
            if multisampled {
                draws += self.draw_opaque_msaa(
                    device, &mut encoder, world, target, color, depth, &frustum, &camera,
                    lighting, bank, bank == first, count,
                );
            }
            for section in 0..=last {
                let resume = section != 0;
                if section > sprites {
                    draws += self.draw_distortion(
                        device,
                        &mut encoder,
                        world,
                        target,
                        color,
                        distortion,
                    );
                } else if section > transparent {
                    draws += self.draw_fountain_jets(device, &mut encoder, world, target, color);
                } else if resume {
                    // Use the resolved near depth. Water sees shaded scenery,
                    // while transparencies, particles and the HUD stay clear.
                    if let Some(settings) = occlusion {
                        draws += self.shade_contacts(device, &mut encoder, target, color, settings);
                    }
                    if let Some(mask) = &target.reactive {
                        mask.capture(device, &mut encoder, self, color, &target.depth);
                    }
                    if sample_depth && direct.is_none() {
                        encoder.copy_texture_to_texture(
                            target.depth.texture().as_image_copy(),
                            target.sampled_depth(device).texture().as_image_copy(),
                            target.color.size(),
                        );
                    }
                    if fountains.basins {
                        draws += self.draw_fountain_basins(device, &mut encoder, world, target, color);
                    }
                    if steam {
                        draws += world
                            .atmosphere
                            .draw_into(device, &mut encoder, self, target);
                    }
                    if let Some(water) = world.water.as_ref().filter(|_| wet.near) {
                        draws += water.draw(
                            device,
                            &mut encoder,
                            &self.water,
                            target,
                            color,
                            &self.frames[bank].1,
                            camera[35],
                        );
                    }
                }
                let attachment = |texture, clear: Color| RenderPassColorAttachment {
                    view: texture,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: if multisampled || bank != first || resume {
                            LoadOp::Load
                        } else {
                            LoadOp::Clear(clear)
                        },
                        store: StoreOp::Store,
                    },
                };
                let mut velocity = attachment(motion, Color::TRANSPARENT);
                if !keep_history && distant.is_none() {
                    // An intermediate water or MSAA pass may load this
                    // attachment. Discard only after the last section and
                    // start the next bank from a clear value.
                    if !resume && !multisampled {
                        velocity.ops.load = LoadOp::Clear(Color::TRANSPARENT);
                    }
                    if section == last {
                        velocity.ops.store = StoreOp::Discard;
                    }
                }
                let keep_depth = (bank != 0 && keep_history) || section < last || (bank == 1 && wet.fog);
                let start = background.filter(|_| !resume);
                let mut scene = attachment(color, BACKGROUND);
                if start.is_some() {
                    scene.ops.load = LoadOp::Clear(BACKGROUND);
                }
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some(["distant landscape", "battle", "first person"][bank]),
                    timestamp_writes: self.timing.scene_pass(
                        bank == first && !multisampled && section == 0,
                        bank == last_bank && section == last,
                    ),
                    color_attachments: &[
                        Some(scene),
                        Some(velocity),
                    ],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: (!(resume && direct.is_some())).then_some(Operations {
                            load: if multisampled || resume {
                                LoadOp::Load
                            } else {
                                LoadOp::Clear(1.)
                            },
                            store: if keep_depth { StoreOp::Store } else { StoreOp::Discard },
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                if let Some(image) = start {
                    image.draw(device, self, &mut pass);
                    draws += 1;
                }
                pass.set_bind_group(0, &self.frames[bank].1, &[]);
                pass.set_bind_group(2, lighting, &[]);
                pass.set_bind_group(3, world.lamps.group(&self.lamps), &[]);
                let phases = if resume { 0..0 } else { 0..ALPHA };
                for phase in phases {
                    if phase == SKY && bank == first {
                        if !multisampled {
                            draws += self.draw_sky(&mut pass, world, wide, &frustum);
                        }
                    } else if !view && !(multisampled && phase == SOLID) && !world.meshes[bank][phase].is_empty() {
                        let mut current = None;
                        for mesh in &world.meshes[bank][phase] {
                            if mesh.near {
                                let choice = if bank == 1 && phase == SOLID { mesh.opaque } else { None };
                                if current != Some(choice) {
                                    pass.set_pipeline(match choice {
                                        Some(solid) => self.opaque.get(device, wide, solid),
                                        None => &pipelines[0][phase],
                                    });
                                    current = Some(choice);
                                }
                                draws += mesh.draw_level(&mut pass, &frustum, None, Some(&camera));
                            }
                        }
                    }
                    if phase == SOLID && !view {
                        if let Some(sea) = world.ocean.as_ref().filter(|s| s.active()) {
                            draws += sea.draw(&mut pass, &self.ocean, wide);
                            self.restore_lighting(&mut pass, world, lighting);
                        }
                    }
                    if bank == 0 {
                        if world.distant_placements {
                            for mesh in world.meshes[1][phase].iter().filter(|m| m.far) {
                                pass.set_pipeline(&pipelines[0][phase]);
                                draws += usize::from(mesh.draw(&mut pass, &frustum));
                            }
                        }
                        if phase == SOLID {
                            // Near and distant projections have independent depth.
                            // The same height field can draw in both without z-fighting.
                            for mesh in distant_ground() {
                                pass.set_pipeline(&pipelines[0][SOLID]);
                                draws += mesh.draw_level(&mut pass, &frustum, Some(world.far_terrain), Some(&camera));
                            }
                            if let Some(water) = world.water.as_ref().filter(|_| wet.far) {
                                draws += water.draw_far(&mut pass, &self.water, target, wide, camera[frame::TIME]);
                                self.restore_lighting(&mut pass, world, lighting);
                            }
                            if let Some(traffic) = &world.traffic {
                                draws += traffic.draw(&mut pass, &self.traffic, wide);
                                self.restore_lighting(&mut pass, world, lighting);
                            }
                        }
                        let parts = &world.ship_parts[phase];
                        if !parts.is_empty() {
                            pass.set_pipeline(&pipelines[1][phase]);
                            world.draw_list(&mut pass, parts, true);
                            draws += parts.len();
                        }
                        continue;
                    }
                    let actors = &world.actors[bank - 1][phase];
                    if !(multisampled && phase == SOLID) && !actors.is_empty() {
                        pass.set_pipeline(&pipelines[1][phase]);
                        world.draw_actors(&mut pass, view, phase, true);
                        draws += actors.len();
                    }
                    if bank == 1 && phase == SOLID {
                        draws += world
                            .cables
                            .draw(&mut pass, &self.cables[usize::from(wide)]);
                        if !multisampled {
                            draws += world.foliage.draw(&mut pass, &self.foliage, wide);
                        }
                        self.restore_lighting(&mut pass, world, lighting);
                    }
                }
                if section == transparent {
                    draws += order::Layer {
                        world,
                        pipes: self,
                        bank,
                        wide,
                        camera: &camera,
                        frustum: &frustum,
                        lighting,
                    }.draw(&mut pass, target);
                    if bank == 0 {
                        if let Some(storm) = &world.storm {
                            draws += storm.draw_bolt(&mut pass, &self.storm, wide);
                        }
                        if let Some(geometry) = world.ocean.as_ref().and_then(ocean::Resident::haze) {
                            draws += self.storm.draw_haze(&mut pass, wide, geometry);
                        }
                    }
                }
                if view {
                    if let Some(arcs) = &world.arcs {
                        draws += arcs.draw_capsules(
                            &mut pass,
                            &self.arcs,
                            wide,
                            &self.particles.no_depth,
                            true,
                        );
                    }
                }
                if bank == 1 && section >= transparent {
                    let depth = if let Some(binding) = direct {
                        binding.get_or_init(|| self.particles.bind_depth(device, depth))
                    } else if soft || steam {
                        target.particle_depth.get_or_init(|| {
                            self.particles
                                .bind_depth(device, target.sampled_depth(device))
                        })
                    } else {
                        &self.particles.no_depth
                    };
                    let layers = effects::Layers {
                        world,
                        pipes: self,
                        depth,
                        wide,
                    };
                    if section == transparent {
                        draws += layers.before_fountains(&mut pass);
                    }
                    if section == sprites {
                        draws += layers.before_distortion(&mut pass, &camera, &clip);
                        draws += world.atmosphere.draw(
                            &mut pass,
                            &self.atmosphere,
                            target,
                            layers.wide,
                            depth,
                        );
                    }
                    if section == last {
                        draws += layers.after_distortion(&mut pass, fountains.splashes.then_some(target));
                    }
                }
            }
            if view && target.post_view.temporal && !world.actors[1][SOLID].is_empty() {
                self.cover_foreground(device, &mut encoder, target, depth);
                draws += 1;
            }
            if bank == 1 && wet.fog {
                draws += self.water.fog(device, &mut encoder, target, color);
            }
        }
        // View-model coverage is now in the common depth image. Compare
        // before the full-screen look or bloom changes unrelated pixels.
        if let Some(mask) = &target.reactive {
            mask.finish(&mut encoder);
            draws += 1;
        }
        if let Some(chain) = chain {
            chain.encode(&mut encoder, &self.bloom);
        }
        // A reconstructed eye is tinted after resolving its own history,
        // exactly like desktop. Raw offscreen targets have no later pass.
        if sample.headset && output == [0; 2] && wet.tint {
            draws += self.water.tint(&mut encoder, target);
        }
        (encoder, draws)
    }

    fn restore_lighting(&self, pass: &mut RenderPass<'_>, world: &Resident, lighting: &BindGroup) {
        pass.set_bind_group(2, lighting, &[]);
        pass.set_bind_group(3, world.lamps.group(&self.lamps), &[]);
    }
}
