//! Effect owners publish once per simulation frame. All eyes and scene
//! copies read those same rows, even when one eye cannot see the emitter.
use super::{destruction, jetpacks, Pipeline, Resident, World};
use crate::{online::replicas::Replicas, render_bridge::Bridge};
use wgpu::{BindGroup, RenderPass};

/// The first-person camera has its own transient point lights. It excludes
/// fixed lights from the map and distant flashes behind the view model.
#[derive(Clone, Copy)]
pub(super) struct ViewLights {
    count: usize,
    values: [f32; 16 * 8],
}

impl ViewLights {
    pub(super) fn copy_from(count: usize, packed: &[f64]) -> Self {
        let count = count.min(16).min(packed.len() / 8);
        let mut values = [0.; 16 * 8];
        for (dest, &value) in values[..count * 8].iter_mut().zip(packed) {
            *dest = value as f32;
        }
        Self { count, values }
    }

    pub(super) fn apply(&self, camera: &mut [f32]) {
        use bfe_render::shader::{FRAME_LIGHTS, FRAME_LIGHT_COUNT};
        camera[FRAME_LIGHT_COUNT] = self.count as f32;
        camera[FRAME_LIGHTS..][..self.values.len()].copy_from_slice(&self.values);
    }
}

#[test]
fn first_person_points_replace_world_lights_without_overwriting_motion() {
    use bfe_render::shader::{FRAME_LIGHTS, FRAME_LIGHT_COUNT};
    let mut camera = [42.; 244];
    let view = [0., 0., 4., 2., 0., 1., 0., 0.];
    ViewLights::copy_from(60, &view).apply(&mut camera);
    assert_eq!(camera[FRAME_LIGHT_COUNT], 1.);
    assert_eq!(&camera[FRAME_LIGHTS..][..8], &view.map(|v| v as f32));
    assert_eq!(camera[200], 42.);
    ViewLights::copy_from(0, &view).apply(&mut camera);
    assert_eq!(camera[FRAME_LIGHT_COUNT], 0.);
    assert!(camera[FRAME_LIGHTS..200].iter().all(|v| *v == 0.));
}

impl World {
    pub(crate) fn publish_effects(
        &mut self,
        online: Option<&Replicas>,
        bridge: &Bridge,
        view: &super::View,
        window: [i32; 2],
    ) -> Result<(), String> {
        let input = &bridge.r.effects.input;
        let data = &bridge.r.effects.data;
        self.view_lights =
            online.map(|o| ViewLights::copy_from(o.lights.view_count, &o.lights.view_packed));
        self.begin_tethers();
        let haze = online.and_then(|o| o.atmosphere.as_deref());
        let steam = online.and_then(|o| o.steam.as_deref());
        self.set_atmosphere(
            haze.into_iter().flat_map(|a| a.published()),
            steam.map(|s| s.published()),
            input,
            data,
        );
        self.set_rolling_dust(online.map(|o| o.trails.batch()), input, data);
        self.set_shafts(input, data);
        self.fountains.publish(
            online.and_then(|o| o.fountains.as_deref()),
            input,
            data,
            self.anisotropy,
        );
        self.set_arcs(
            online.map(|o| o.arcs.published()),
            input,
            &bridge.r.view.input,
            data,
        );
        self.set_jetpacks(online.map(|o| o.jets.published()), input, data);
        self.set_destruction(
            online.map(|o| o.combat.destruction.published()),
            input,
            data,
        );
        self.set_sniper(online.map(|o| o.combat.sniper_batches()), input, data);
        if let Some(online) = online {
            online
                .hulls
                .visit_tethers(|key, points| self.tether(key, points));
            self.set_holograms(&online.holograms, bridge);
            self.set_shields(&online.shields, bridge)?;
            self.set_distortion(&online.combat.particles, data, window);
            self.set_weather(online.rain.as_deref(), online.snow.as_deref(), input, data);
        }
        if let Some(frame) = &mut self.particles {
            frame.publish(input, data);
            frame.pack_view(view);
        }
        Ok(())
    }
}

impl Resident {
    pub(super) fn soft_depth(&self) -> bool {
        self.options.soft_particles
            && (self.weather.as_ref().is_some_and(|w| w.active())
                || self.particles.as_ref().is_some_and(|p| !p.is_empty())
                || self.arcs.as_ref().is_some_and(|a| a.has_capsules(false))
                || self.jetpacks.as_ref().is_some_and(|j| !j.is_empty())
                || self.destruction.needs_depth()
                || self.atmosphere.needs_soft_depth()
                || self
                    .ocean
                    .as_ref()
                    .is_some_and(super::ocean::Resident::has_spray)
                || self.sniper.as_ref().is_some_and(|s| s.has_streaks()))
    }
}

/// Split at each visible scene copy. With no jets or distortion the
/// entire transparent list remains a single render pass.
pub(in crate::graphics) struct Layers<'a> {
    pub world: &'a Resident,
    pub pipes: &'a Pipeline,
    pub depth: &'a BindGroup,
    pub wide: bool,
}

impl Layers<'_> {
    pub(in crate::graphics) fn draw_streaks(
        &self,
        pass: &mut RenderPass<'_>,
        range: Option<std::ops::Range<u32>>,
    ) -> usize {
        self.world.sniper.as_ref().map_or(0, |sniper| {
            sniper.draw_streaks(pass, &self.pipes.sniper, self.wide, self.depth, range)
        })
    }

    pub fn before_fountains(&self, pass: &mut RenderPass<'_>) -> usize {
        let Self {
            world,
            pipes,
            depth,
            wide,
        } = *self;
        let mut draws = 0;
        if let Some(jets) = &world.jetpacks {
            draws += jets.draw(pass, &pipes.jetpacks, wide, depth, jetpacks::Layer::Smoke);
        }
        draws
    }

    pub fn before_distortion(
        &self,
        pass: &mut RenderPass<'_>,
        camera: &[f32; 244],
        frustum: &bfe_render::math::Frustum,
    ) -> usize {
        let Self {
            world,
            pipes,
            depth,
            wide,
            ..
        } = *self;
        let mut draws = 0;
        draws += world.destruction.draw(
            pass,
            &pipes.destruction,
            wide,
            depth,
            destruction::Layer::Smoke,
        );
        // Rolling dust sorts at order 9, before ordinary sprites.
        draws += world
            .atmosphere
            .draw_trails(pass, &pipes.atmosphere, wide, depth);
        if let Some(particles) = &world.particles {
            draws += particles.draw_sprites(pass, &pipes.particles, self, camera, frustum);
        }
        if let Some(jets) = &world.jetpacks {
            draws += jets.draw(pass, &pipes.jetpacks, wide, depth, jetpacks::Layer::Flame);
        }
        draws
    }

    pub fn after_distortion(
        &self,
        pass: &mut RenderPass<'_>,
        splashes: Option<&super::Target>,
    ) -> usize {
        let Self {
            world,
            pipes,
            depth,
            wide,
            ..
        } = *self;
        let mut draws = 0;
        if let Some(particles) = &world.particles {
            draws += particles.draw_tracers(pass, &pipes.particles, self);
        }
        if !world.particles.as_ref().is_some_and(|p| p.orders_sniper()) {
            draws += self.draw_streaks(pass, None);
        }
        if let Some(jets) = &world.jetpacks {
            draws += jets.draw(pass, &pipes.jetpacks, wide, depth, jetpacks::Layer::Fire);
        }
        draws += world.destruction.draw(
            pass,
            &pipes.destruction,
            wide,
            depth,
            destruction::Layer::Hot,
        );
        draws += world
            .atmosphere
            .draw_wisps(pass, &pipes.atmosphere, wide, depth);
        if let Some(target) = splashes {
            draws += pipes.draw_fountain_splashes(pass, world, target, wide);
        }
        if let Some(sniper) = &world.sniper {
            draws += sniper.draw_flares(pass, &pipes.sniper, wide);
        }
        draws += world.destruction.draw(
            pass,
            &pipes.destruction,
            wide,
            depth,
            destruction::Layer::Arcs,
        );
        if let Some(arcs) = &world.arcs {
            draws += arcs.draw_capsules(pass, &pipes.arcs, wide, depth, false);
        }
        if let Some(sea) = &world.ocean {
            draws += sea.draw_spray(pass, &pipes.ocean, wide, depth);
        }
        if let Some(weather) = &world.weather {
            draws += weather.draw(pass, &pipes.weather, wide, depth);
        }
        draws
    }
}
