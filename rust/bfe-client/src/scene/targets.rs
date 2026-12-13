//! OpenGL battle targets. A wgpu world keeps the shared canvas available
//! for interface draws, but never allocates a second set of full-size depth,
//! scene, shadow or post-processing textures unless that world falls back.
use super::{
    far_extent, frame_image, frame_target, particle_depth_extent, post_extent, post_image,
    scene_image, Scene, L,
};

impl Scene {
    /// Only the OpenGL draw path uses these layouts. Warming them during
    /// wgpu admission would create another context and wait on a GL fence
    /// for shaders that never run. A synchronous fallback uses the current
    /// context and the same admitted batches before the first GL draw.
    pub(super) async fn warm_gl_particles(&mut self) {
        let (Some(online), Some(frame)) = (&self.online, &self.frame) else {
            return;
        };
        let warm = match self.resources.framebuffer(frame.target, false, 0) {
            Ok(target) => {
                online
                    .combat
                    .particles
                    .warm_mission(
                        &mut self.bridge,
                        target,
                        self.is_swbf2 && !self.gl_targets_deferred,
                    )
                    .await
            }
            Err(reason) => {
                bfe_render::effects::check_warm_errors(&self.bridge.r.core.gl).and(Err(reason))
            }
        };
        if let Err(reason) = warm {
            eprintln!("Particle batches will initialize during play: {reason}");
        }
    }

    /// Release the unusable wgpu world before claiming memory for its GL replacement.
    /// All gameplay state and the current pose remain owned by the scene.
    pub(crate) fn draw_gl_fallback(&mut self, view: &super::View) -> Result<(), String> {
        self.modern_resolution = None;
        self.modern = None;
        if let Some(online) = &mut self.online {
            online.publish_headset_weather(None, &mut self.resources, &mut self.bridge);
        }
        self.direct = false;
        self.draw(view)
    }

    pub(super) fn create_gl_shadows(&mut self) -> Result<(), String> {
        let count = self.features[L::FEATURES_SHADOWS] as usize;
        self.shadows = Some(crate::loading_work::finish(crate::shadows::Shadows::new(
            &mut self.bridge,
            &mut self.resources,
            self.shadow_bones,
            self.shadow_groups,
            count,
            self.shadow_size,
            self.is_swbf2,
        ))?);
        Ok(())
    }

    /// Settings can change while a map is resident. Rebuild the current
    /// configuration once, before any full or component-only GL draw.
    pub(super) fn activate_gl_targets(&mut self) -> Result<(), String> {
        self.bridge
            .r
            .world
            .depth_prepass(&mut self.bridge.r.core, self.shadows_enabled)?;
        if self.shadows_enabled && self.shadows.is_none() {
            self.create_gl_shadows()?;
            if self.is_space {
                self.bridge.r.cameras.input[bfe_render::cameras::layout::input::MAX_FAR] = 350.;
            }
        }
        self.resize_gl_targets(self.render_size)?;
        if let Some(frame) = &mut self.frame {
            frame.samples = self.resources.target_samples(frame.target)?;
            frame.far_samples = self.resources.target_samples(self.far_target)?;
        }
        crate::loading_work::finish(self.warm_gl_particles());
        self.gl_targets_deferred = false;
        if let Err(e) = self.configure_post() {
            self.gl_targets_deferred = true;
            return Err(e);
        }
        Ok(())
    }

    pub(super) fn resize_gl_targets(&mut self, size: [i32; 2]) -> Result<(), String> {
        self.bridge.r.core.state.reset();
        let far = far_extent(size, self.size, self.reduced_far_terrain);
        self.resources
            .source_desc(self.far_source, &frame_image(far))?;
        self.resources.resize_target(
            self.far_target,
            &frame_target(
                far,
                self.far_sample,
                false,
                self.frame.as_ref().map_or(0, |f| f.far_samples),
            ),
        )?;
        if let Some(frame) = &self.frame {
            self.resources
                .source_desc(frame.source, &scene_image(size, frame.wide))?;
            self.resources.resize_target(
                frame.target,
                &frame_target(size, frame.sample, true, frame.samples),
            )?;
        }
        let depth = particle_depth_extent(size, self.size);
        for (source, format, data_type) in [
            (self.depth_source, 1027, 1020),
            (self.depth_color_source, 1028, 1009),
        ] {
            self.resources.source_desc(source, &serde_json::json!({"width":depth[0],"height":depth[1],"depth":1,"target":glow::TEXTURE_2D,"format":format,"dataType":data_type,"srgb":false,"renderTarget":true}).to_string())?;
        }
        self.resources.resize_target(self.depth_target, &serde_json::json!({"width":depth[0],"height":depth[1],"color":self.depth_color,"depth":self.depth_sample,"depthBuffer":true,"stencil":true,"samples":0,"resolveDepth":false,"resolveStencil":false,"cube":false}).to_string())?;
        self.image_step[bfe_render::post::STEP_WIDTH] = size[0] as f64;
        self.image_step[bfe_render::post::STEP_HEIGHT] = size[1] as f64;
        self.bridge.r.replace_sample_texture(
            self.depth_texture as usize,
            self.resources.texture(self.depth_sample)?,
        )?;
        let half = self.resources.limits().half_float;
        for &(source, sample, texture, slot, factor) in &self.post_images {
            use bfe_render::post_chain::layout::{facts as pf, resource as pr};
            let extent = post_extent(slot, factor, self.size, size);
            self.resources
                .source_desc(source, &post_image(extent, slot, half))?;
            self.resources.upload(sample)?;
            self.bridge
                .r
                .replace_sample_texture(texture as usize, self.resources.texture(sample)?)?;
            let at = pf::RESOURCES + slot * pr::STRIDE;
            self.bridge.r.post_chain.input[at + pr::WIDTH] = extent[0] as f64;
            self.bridge.r.post_chain.input[at + pr::HEIGHT] = extent[1] as f64;
        }
        if let Some(host) = &mut self.water {
            host.resize(&mut self.bridge, &mut self.resources, size)?;
        }
        self.bridge.r.core.state.reset();
        Ok(())
    }
}
