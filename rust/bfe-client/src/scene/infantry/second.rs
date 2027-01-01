use super::*;
use crate::online::cameras::DrawnDeath;
use bfe_presentation::cameras::lens::Arms;
use three::Matrix4;

pub(super) struct Second {
    pub(super) arms: first_person2::Views,
    pub(super) weapons: Vec<Vec<usize>>,
}

impl Second {
    pub(super) fn poll(
        state: &mut Admission,
        world: &mut crate::local::thread::WorldThread,
        receiver: &mut Receiver,
        now: f64,
    ) -> Result<usize, String> {
        let second = state
            .second
            .as_mut()
            .expect("2005 presentation selected at admission");
        world.poll_infantry(receiver, now, |observed| {
            if !second.arms.is_predicted() {
                second.arms.observe(observed);
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn camera(
        state: &mut Admission,
        resources: &mut Replicas,
        receiver: &Receiver,
        replay: &Replay,
        camera: &mut MapCamera,
        rider_eye: Option<[f64; 3]>,
        drawn: DrawnDeath,
        dt: f64,
    ) -> f64 {
        let state = state
            .second
            .as_mut()
            .expect("2005 presentation selected at admission");
        state
            .arms
            .observe_predicted(receiver, replay, Some(resources.shot_weapons()));
        resources.cameras.frame_infantry(
            receiver,
            replay,
            &mut resources.hulls,
            &mut resources.turrets,
            camera,
            rider_eye,
            drawn,
            dt,
            &state.arms,
            &state.weapons,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn pose(
        state: &mut Admission,
        resources: &mut Replicas,
        receiver: &Receiver,
        replay: &Replay,
        world: &[f64; 16],
        cue: f64,
        dt: f64,
    ) {
        let state = state
            .second
            .as_mut()
            .expect("2005 presentation selected at admission");
        state.arms.enabled = resources.first_person.enabled && receiver.own.mount.is_none();
        state.arms.look = resources.infantry_view_light(receiver, world);
        state
            .arms
            .frame_predicted(receiver, replay, world, cue, dt, replay.display_zoom(&receiver.own) > 1.0);
    }

    fn present_ordnance_and_flash<S>(
        shared: &mut S,
        ordnance: impl FnOnce(&mut S),
        flash: impl FnOnce(&mut S),
    ) {
        // Ordnance calls particles.begin(), which clears model rows and resets
        // view draws to 0; emit the first-person muzzle flash after it.
        ordnance(shared);
        flash(shared);
    }

    fn ordnance(
        state: &mut Admission,
        resources: &mut Replicas,
        receiver: &Receiver,
        replay: &Replay,
        characters: Option<&mut crate::characters::Characters>,
        dt: f64,
        bridge: &mut Bridge,
    ) {
        let state = state
            .second
            .as_mut()
            .expect("2005 presentation selected at admission");
        let mut shared = (&mut state.arms, resources, bridge);
        Self::present_ordnance_and_flash(
            &mut shared,
            |(arms, resources, bridge)| {
                resources.present_infantry_ordnance(receiver, replay, characters, dt, bridge, arms);
            },
            |(arms, resources, bridge)| {
                arms.present_flash(&mut resources.lights, &mut resources.combat.particles, bridge);
            },
        );
    }

    pub(super) async fn admit(
        views: first_person2::Prepared,
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
    ) -> Result<Self, String> {
        let defs = content.defs()?;
        let mut weapons = vec![Vec::new(); defs.registry.classes.len() + 1];
        for class in &defs.classes {
            if let Some(id) = class.registry_id {
                weapons[id as usize] = class.weapons.clone();
            }
        }
        let arms = views.admit(content, bridge, textures).await?;
        Ok(Self { arms, weapons })
    }
}

impl Scene {
    /// Place the detached view before headset prediction and visibility tests.
    pub(crate) fn place_free_camera(&mut self, camera: &mut MapCamera, class: usize, dt: f64) {
        if let (Some(observer), Some(resources), Some(state)) =
            (&mut self.spectator, &mut self.online, &self.infantry.second)
        {
            observer.place_paused(camera, dt);
            resources.cameras.free_camera(camera, class, state.arms.class_fov(class));
        }
    }

    pub(in super::super) fn present_second(
        &mut self,
        receiver: &Receiver,
        replay: &Replay,
        history: &History,
        camera: &mut MapCamera,
        dt: f64,
        camera_dt: f64,
    ) {
        let timer = self.bridge.r.core.profile.clock();
        if let Some(resources) = &mut self.online {
            let free_camera = self.spectator.as_ref().is_some_and(|s| s.paused_camera());
            if !free_camera {
                camera.drop_lift();
                crate::bench_trace::apply_camera(camera);
            }
            let mut world = Matrix4::default();
            world
                .elements
                .copy_from_slice(&camera.snapshot().values[16..32]);
            world.invert();
            let droid_eye = receiver.own.remote.is_some()
                && (camera.first_person || replay.recon.map_or(receiver.own.remote_zoom_step != 0, |d| d.zoom > 1.));
            resources.items.hide_piloted_remote = droid_eye;
            resources.animation_view(camera);
            let replica_timer = self.bridge.r.core.profile.clock();
            resources.frame(
                receiver,
                receiver.clock.shown,
                dt.min(8. / 60.),
                camera.position,
                replay,
                history,
                &mut self.bridge,
            );
            self.bridge
                .r
                .core
                .profile
                .cpu("replica presentation", replica_timer);
            let camera_timer = self.bridge.r.core.profile.clock();
            let rider_eye = resources.prepare_camera(receiver, replay, &world.elements);
            let drawn = DrawnDeath {
                held_camera: resources
                    .animated
                    .held_camera(receiver.own.id as u32, receiver.own.generation as u32),
                chest: resources.drawn_chest(receiver),
                killer_feet: resources
                    .cameras
                    .killer()
                    .and_then(|(id, generation)| resources.drawn_feet(id, generation)),
            };
            // Leave the soldier's camera phase (including partially eased zoom)
            // where it was paused. Only the detached copy moves.
            let cue = if free_camera {
                0.
            } else {
                Second::camera(
                    &mut self.infantry,
                    resources,
                    receiver,
                    replay,
                    camera,
                    rider_eye,
                    drawn,
                    dt,
                )
            };
            let mut piloting = false;
            resources.hidden_crew.clear();
            if let Some(characters) = &mut self.characters {
                characters.set_chair_riders(&[]);
            }
            // Energy materials pulse on every map, the ones without terrain too.
            self.static_content.update_energy(&mut self.bridge, receiver.clock.shown / 60.);
            if let (Some(history), Some(fleet)) = (&receiver.space, &mut resources.space_fleet) {
                let own_override = replay.space.as_ref().and_then(|s| s.override_pose.as_ref());
                fleet.sample(
                    history,
                    receiver.clock.shown,
                    camera,
                    dt.min(8. / 60.),
                    own_override,
                    self.infantry.second.as_ref().map(|state| &state.arms),
                );
                if let Some((frame, alpha)) = history.sample(receiver.clock.shown) {
                    piloting = frame.mount.is_some()
                        || frame.chair.is_some()
                        || own_override.is_some()
                        || history.latest().is_some_and(|latest| latest.mount.is_some() || latest.chair.is_some());
                    resources.hidden_crew.extend_from_slice(&frame.hidden_crew);
                    if let Some(latest) = history.latest() {
                        for &id in &latest.hidden_crew {
                            if !resources.hidden_crew.contains(&id) {
                                resources.hidden_crew.push(id);
                            }
                        }
                    }
                    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
                    for row in receiver
                        .active()
                        .filter(|row| row[r::KIND] as u32 == k::SOLDIER)
                    {
                        let id = (row[r::ID] as u32, row[r::GENERATION] as u32);
                        if receiver.is_space_seated(id.0) && !resources.hidden_crew.contains(&id) {
                            resources.hidden_crew.push(id);
                        }
                    }
                    if let Some(characters) = &mut self.characters {
                        characters.set_chair_riders(&frame.chair_riders);
                    }
                    let mount_class = match own_override {
                        Some(crate::local::flight_view::OwnSpaceOverride::Pilot {
                            class, ..
                        }) => Some(*class),
                        _ => crate::local::flight_view::mounted(frame).map(|h| h.class),
                    };
                    resources
                        .sound
                        .swbf2_set_own_mount(mount_class, camera.effective_first_person());
                    fleet.place_props(&mut self.static_content, frame, alpha);
                } else if own_override.is_some() {
                    piloting = true;
                }
            }
            // Fixed comparison views must select the same lights and effects
            // as their drawn camera, after the player's camera phase too.
            let fixed = if let Some(observer) = &mut self.spectator {
                observer.present(receiver, resources, replay, camera, camera_dt);
                true
            } else {
                crate::bench_trace::apply_camera(camera)
            };
            // The observer selects this frame's target in present. A guided rocket and
            // its death camera can also take the view while the player still has a seat.
            if let Some(effects) = &mut resources.combat.mission_effects {
                let aboard = !fixed && resources.space_fleet.as_ref().is_some_and(|fleet| {
                    fleet.cockpit.is_some() || fleet.sight_origin(None).is_some()
                });
                effects.dust_camera(receiver, self.spectator.as_ref().map(|s| s.craft()), aboard);
            }
            if fixed || piloting {
                resources.hulls.hidden = None;
            }
            world
                .elements
                .copy_from_slice(&camera.snapshot().values[16..32]);
            world.invert();
            let cockpit = if fixed || !receiver.own.alive || receiver.own.remote.is_some() {
                None
            } else if piloting {
                resources.space_fleet.as_ref().and_then(|fleet| fleet.cockpit).filter(|_| !resources.cameras.sighted())
            } else {
                resources.cameras.mounted_view(&resources.hulls, &resources.turrets)
            };
            if cockpit.is_some() {
                resources.cameras.arms = Arms::OWN;
            }
            if let Some(state) = &mut self.infantry.second {
                state.arms.select_cockpit(cockpit, &world, 1. / camera.snapshot().values[0], camera_dt);
            }
            resources.first_person.enabled =
                resources.cameras.eye_view && !piloting && self.spectator.is_none();
            if let Some(characters) = &mut self.characters {
                let scale = resources
                    .shot_aim
                    .borrow()
                    .classes
                    .get(receiver.own.class)
                    .map_or(1., |class| class.scale);
                let hidden = piloting || (!free_camera && resources.cameras.hides_infantry(receiver, camera, scale));
                characters.network(receiver, replay, resources, hidden);
                resources.present_swbf2_powers(receiver, characters, dt.min(8. / 60.));
                resources.present_swbf2_deaths(characters, dt.min(8. / 60.));
                resources.present_swbf2_flags(
                    receiver,
                    characters,
                    self.spectator.is_some(),
                    hidden,
                    &mut self.bridge,
                );
            }
            let scope_view = if receiver.own.remote.is_some() {
                droid_eye
            } else {
                resources.cameras.eye_view
            };
            resources.hud.scope_view = scope_view;
            resources.hud.gun_scope = resources.cameras.gun()
                .filter(|_| resources.cameras.sighted() && !fixed && receiver.own.alive)
                .map(|gun| resources.turrets.scope(gun).clone());
            self.bridge.hud_model.input[bfe_render::hud_model::layout::HudFrame::SCOPE] =
                if resources.hud.scoped && scope_view {
                    resources.hud.scope as f64
                } else {
                    0.
                };
            resources.animation_view(camera);
            self.bridge
                .r
                .core
                .profile
                .cpu("camera preparation", camera_timer);
            resources.combat.map_effects.pose_attachments(&self.static_content);
            resources.finish_frame(
                receiver,
                replay,
                &world.elements,
                cue,
                &mut self.bridge.r.core.profile,
            );
            // Aim from the simulation eye. The hands, muzzle and effects below
            // share the drawn eye, including the jump's temporary vertical lag.
            // Keep the soldier's aim for the first command after Resume.
            if !free_camera {
                resources.capture_shot_scene(receiver, replay, camera);
            }
            if let (false, Some(characters)) = (fixed || piloting || receiver.own.mount.is_some() || replay.recon.is_some(), &self.characters) {
                camera.draw_lifted(
                    characters.take_off_lift((receiver.own.id as u32, receiver.own.generation as u32)),
                );
                world
                    .elements
                    .copy_from_slice(&camera.snapshot().values[16..32]);
                world.invert();
            }
            Second::pose(
                &mut self.infantry,
                resources,
                receiver,
                replay,
                &world.elements,
                cue,
                dt,
            );
            let ordnance_timer = self.bridge.r.core.profile.clock();
            Second::ordnance(
                &mut self.infantry,
                resources,
                receiver,
                replay,
                self.characters.as_mut(),
                dt.min(8. / 60.),
                &mut self.bridge,
            );
            self.bridge
                .r
                .core
                .profile
                .cpu("ordnance presentation", ordnance_timer);
            let effects_timer = self.bridge.r.core.profile.clock();
            if let Some(characters) = &mut self.characters {
                let arms = self.infantry.second.as_ref().map(|s| &s.arms);
                resources.present_swbf2_arcs(
                    receiver,
                    replay,
                    characters,
                    arms,
                    dt.min(8. / 60.),
                    &world,
                    &camera.snapshot().values[..16],
                    self.size[1] as f64,
                    &mut self.bridge,
                );
            } else {
                resources.present_arcs(
                    receiver,
                    replay,
                    dt.min(8. / 60.),
                    &world,
                    &camera.snapshot().values[..16],
                    self.size[1] as f64,
                    None,
                    &mut self.bridge,
                );
            }
            resources.present_shields(
                dt.min(8. / 60.),
                camera.position,
                &camera.snapshot().values,
                self.render_size,
                self.depth_texture,
                &mut self.bridge,
            );
            resources.set_window(self.size);
            resources.set_scene_wide(self.frame.as_ref().is_some_and(|frame| frame.wide));
            resources.present_weather(
                dt.min(8. / 60.),
                camera.position,
                &camera.snapshot().values,
                self.render_size,
                &mut self.resources,
                &mut self.bridge,
            );
            if !self.stage_backdrop {
                resources.present_holograms(
                    receiver,
                    dt.min(8. / 60.),
                    camera.position,
                    &camera.snapshot().values,
                    &world.elements,
                    &mut self.bridge,
                );
            }
            self.bridge
                .r
                .core
                .profile
                .cpu("environment effects", effects_timer);
            let hud_timer = self.bridge.r.core.profile.clock();
            resources
                .lights
                .frame(dt.min(8. / 60.), camera.position, camera.far());
            camera.set_lights(&resources.lights.packed, resources.lights.count);
            let mounted = resources.cameras.mounted_aim(camera).or_else(|| {
                resources
                    .space_fleet
                    .as_ref()
                    .and_then(|fleet| fleet.pilot_aim(camera))
            });
            let ray = match mounted {
                Some(aim) => Some((
                    camera.position,
                    std::array::from_fn(|k| aim.point[k] - camera.position[k]),
                )),
                None => resources.aim_ray(receiver, replay),
            };
            resources.hud.target(&mut self.bridge, receiver, replay, ray);
            let reticle = mounted.or_else(|| {
                resources
                    .reticle_point(receiver, replay)
                    .map(|point| crate::online::hud::Aim {
                        point,
                        project_x: false,
                        detached_pilot: false,
                    })
            });
            resources
                .hud
                .aim(&mut self.bridge, camera.snapshot(), reticle, &resources.hulls);
            let seat = (receiver.space.is_some() && mounted.is_some())
                .then(|| resources.cameras.mounted_chase_origin())
                .flatten();
            let chase_origin = if piloting {
                resources.space_fleet.as_ref().and_then(|fleet| fleet.sight_origin(seat))
            } else {
                seat
            };
            resources.hud.aimed_space = resources.hud.space_hit(receiver, replay, camera.position, camera.far(), ray, chase_origin);
            if let Some((frame, alpha)) = receiver
                .space
                .as_ref()
                .and_then(|s| s.sample(receiver.clock.shown))
            {
                frame.draw_lock(alpha, camera.snapshot(), &mut self.bridge, &mut resources.hud.sight.lock);
            }
            if let Some(view) = &receiver.mission_view {
                resources.sound.swbf2_mission_voices(view);
            }
            resources.sound.bleed = [resources.hud.teams[1][3], resources.hud.teams[2][3]];
            resources.sound.swbf2_feet(receiver, camera.position, self.characters.as_mut());
            std::mem::swap(&mut resources.sound.turret_seats, &mut resources.hulls.sound_turrets);
            resources.sound.frame(
                receiver,
                &world.elements,
                dt,
                replay,
                resources.hud.audio_facts(),
                &resources.hulls,
            );
            self.bridge
                .r
                .core
                .profile
                .cpu("HUD and sound presentation", hud_timer);
        }
        self.bridge.r.core.profile.cpu("presentation", timer);
    }
}

impl MapCamera {
    /// Rebuild only the two lens scales. Dividing the frozen projection by
    /// weapon zoom would assume the FOV had finished easing when paused.
    pub(crate) fn fit_free_camera_lens(&mut self, fov: f64, lens: bfe_presentation::cameras::lens::Lens, eyes: bool) {
        use bfe_presentation::cameras::lens::{Group, REFERENCE_ASPECT};
        let aspect = self.aspect();
        let released = if eyes && !lens.widen { REFERENCE_ASPECT } else { aspect };
        let vertical = lens.half_tan((fov * 0.5).tan(), aspect, released, Group::Foot);
        self.view.values[0] = 1. / (vertical * aspect);
        self.view.values[5] = 1. / vertical;
    }

    /// A class's horizontal angle describes a 4:3 viewport. Zoom has already
    /// been applied by the camera. Keep vertical coverage when the window widens.
    /// `widened`: the camera's lens already kept the 4:3 picture's height (the
    /// player's lens, `lens.rs`), so only the arms' own angle replaces the class's.
    pub(crate) fn fit_first_person_lens(&mut self, nominal: f64, authored: f64, widened: bool) {
        let shape = if widened { 1.0 } else { (4.0 / 3.0) / self.aspect() };
        let scale = shape * (nominal * 0.5).tan() / (authored * 0.5).tan();
        self.view.values[0] *= scale;
        self.view.values[5] *= scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wider_window_keeps_the_projected_arm_at_the_same_height() {
        for zoom in [1.0, 3.75] {
            let authored = 63.0_f64.to_radians();
            let nominal = 78.0_f64.to_radians();
            let expected_vertical = (4.0 / 3.0) * zoom / (authored / 2.0).tan();
            for width in [960, 1280, 1811] {
                let mut camera = MapCamera::new([0.0; 3], [width, 720]).unwrap();
                camera.view.values[0] = zoom / (nominal / 2.0).tan();
                camera.view.values[5] = camera.view.values[0] * f64::from(width) / 720.;
                camera.fit_first_person_lens(nominal, authored, false);
                assert!((camera.view.values[5] - expected_vertical).abs() < 1e-12);
                assert!((camera.aspect() - f64::from(width) / 720.).abs() < 1e-12);
            }
        }
    }

    // Through the player's lens the camera already keeps the 4:3 height on a
    // wide window and the width on a narrow one: the fit only swaps the class's
    // angle for the arms' own, at any zoom and any on-foot scale.
    #[test]
    fn through_the_players_lens_the_fit_keeps_its_shape_and_scale() {
        use bfe_presentation::cameras::{lens::{Group, Lens}, math::V8};
        let authored = 63.0_f64.to_radians();
        let nominal = 78.0_f64.to_radians();
        for scale in [1.0, 1.25] {
            let lens = Lens::player(scale, 1.0, 1.0);
            for zoom in [1.0, 3.75] {
                for width in [900, 960, 1280, 1811] {
                    let aspect = f64::from(width) / 720.;
                    let zoomed = |angle: f64| 2.0 * ((angle / 2.0).tan() / zoom).atan();
                    let vertical = lens.vertical::<V8>(zoomed(nominal), aspect, aspect, Group::Foot);
                    let mut camera = MapCamera::new([0.0; 3], [width, 720]).unwrap();
                    camera.view.values[5] = 1. / (vertical * std::f64::consts::PI / 360.).tan();
                    camera.view.values[0] = camera.view.values[5] / aspect;
                    camera.fit_first_person_lens(nominal, authored, true);
                    let want = lens.half_tan((zoomed(authored) / 2.0).tan(), aspect, aspect, Group::Foot);
                    assert!((1. / camera.view.values[5] - want).abs() < 1e-12);
                    assert!((camera.aspect() - aspect).abs() < 1e-12);
                }
            }
        }
    }

    #[test]
    fn first_person_muzzle_flash_survives_particle_batch_reset() {
        // Invented view-draw and model-row counters mimicking particles.begin()
        // clearing stale frame rows and flash_view() queuing a VIEW_MODEL draw.
        let mut frame_state = (3usize, 5usize);
        Second::present_ordnance_and_flash(
            &mut frame_state,
            |state| *state = (0, 0),
            |state| {
                state.0 += 1;
                state.1 += 1;
            },
        );
        assert_eq!(frame_state, (1, 1));
    }
}
