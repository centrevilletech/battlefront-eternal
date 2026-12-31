//! OpenGL battle targets. A wgpu world keeps the shared canvas available
//! for interface draws, but never allocates a second set of full-size depth,
//! scene, shadow or post-processing textures unless that world falls back.
use super::{
    far_extent, frame_image, frame_target, particle_depth_extent, post_extent, post_image,
    scene_image, Scene, L,
};

/// Whether a frame draws its last pass into the window itself: when no page is
/// over the battle (`wanted`), the scene has its own target and the picture is
/// finished in a way that may. Only the passes the two lowest presets use do: the
/// plain copy, the composite, FXAA and the bilinear stretch, which read their
/// source at an interpolated coordinate. The temporal, spatial and mod look
/// passes read whole pixels at the window's own fragment position, and a
/// player's battle was black exactly while the temporal one drew into the
/// window. Those finish on the canvas, whose copy into the window is the way
/// every menu is shown.
pub(super) fn draws_into_window(wanted: bool, own_target: bool, mode: usize, look: bool) -> bool {
    use bfe_render::post_chain::layout::mode as m;
    wanted && own_target && !look && matches!(mode, m::OFF | m::BILINEAR)
}

/// Where the last frame's last pass went, for a battle report. A canvas still
/// holds the finished picture with its HUD, as it is copied into the window; a
/// frame drawn into the window itself is gone after the swap.
fn last_pass(window: bool, canvas: impl FnOnce() -> String) -> String {
    if window { ", last pass into the window".into() } else { format!(", last pass into the canvas, canvas {}", canvas()) }
}

impl Scene {
    /// The pause screenshot shows the output. Sample the same horizontal
    /// line before and after temporal reconstruction to locate a dark frame.
    pub(crate) fn frame_report(&self) -> String {
        use crate::graphics::diagnostics::sample_row;
        use bfe_render::{
            frame_plan::layout::{role, stats},
            post_chain::layout::{facts as f, resource as r, state},
        };
        let Some(frame) = self.frame.as_ref().filter(|_| self.modern.is_none()) else {
            return String::new();
        };
        let renderer = &self.bridge.r;
        let gl = &renderer.core.gl;
        let chain = &renderer.post_chain;
        let near = &renderer.frames.stats[role::NEAR * stats::LEN..];
        let temporal = chain.state[state::TEMPORAL] != 0.;
        let mut report = format!(
            "GL error {:#x}, scene {}x{} {} samples {}, shadow cascades {}, lamps enabled {} sources {}, world draws {}, instances {}, post steps {}, bloom {}, temporal {temporal}",
            crate::headless::gl_error(gl), self.render_size[0], self.render_size[1],
            if frame.wide { "RGBA16F" } else { "RGBA8" }, frame.samples,
            self.features[L::FEATURES_SHADOWS], self.lamps.enabled, self.lamps.emitters().len(),
            near[stats::WORLD_DRAWS], near[stats::INSTANCES], chain.state[state::STEPS], chain.input[f::BLOOM] != 0.,
        );
        if temporal {
            use bfe_render::motion::{IN_CURRENT, IN_PREVIOUS};
            let camera = &renderer.motion.input;
            let still = camera[IN_CURRENT..][..16] == camera[IN_PREVIOUS..][..16];
            report.push_str(&format!(", still {still}, eye {:.2?}, look {:.3?}",
                &chain.state[state::LAST_EYE..][..3], &chain.state[state::LAST_LOOK..][..3]));
        }
        let scene = self.resources.framebuffer(frame.target, false, 0)
            .map(|target| sample_row(gl, target, self.render_size, frame.wide))
            .unwrap_or_else(|error| error);
        report.push_str(&format!(", center row scene {scene}"));
        if temporal {
            let read = r::HISTORY0 + chain.state[state::READ] as usize;
            for (name, slot, wide) in [
                ("composite", r::POST, false),
                ("velocity", r::VELOCITY, true),
                ("motion", r::MOTION, true),
                ("resolve", read, true),
            ] {
                // At native size the resolve reconstructs motion itself.
                if slot == r::MOTION && chain.input[f::INPUT_WIDTH] >= chain.input[f::OUTPUT_WIDTH]
                    && chain.input[f::INPUT_HEIGHT] >= chain.input[f::OUTPUT_HEIGHT] {
                    continue;
                }
                if slot == read && chain.state[state::VALID] == 0. {
                    report.push_str(", history invalid");
                    break;
                }
                let image = &chain.input[f::RESOURCES + slot * r::STRIDE..];
                let size = [image[r::WIDTH] as i32, image[r::HEIGHT] as i32];
                let target = image[r::TARGET];
                let Some(fb) = renderer.post.framebuffer(target as usize).filter(|_| target >= 0.) else {
                    report.push_str(&format!(", {name} unavailable"));
                    continue;
                };
                report.push_str(&format!(", {name} {}", sample_row(gl, fb, size, wide)));
            }
        }
        report.push_str(&last_pass(self.drawn_direct, || sample_row(gl, self.canvas.framebuffer, self.size, false)));
        report
    }

    /// Only the OpenGL draw path uses these layouts. Warming them during
    /// wgpu admission would create another context and wait on a GL fence
    /// for shaders that never run.
    pub(super) async fn warm_gl_particles(&mut self) -> Result<(), String> {
        use bfe_render::effects::WarmError;
        let (Some(online), Some(frame)) = (&self.online, &self.frame) else {
            return Ok(());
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
                bfe_render::effects::check_warm_errors(&self.bridge.r.core.gl).and(Err(WarmError::Unavailable(reason)))
            }
        };
        match warm {
            Ok(()) => Ok(()),
            Err(WarmError::Device(reason)) => Err(reason),
            Err(WarmError::Unavailable(reason)) => {
                eprintln!("Particle batches will initialize during play: {reason}");
                Ok(())
            }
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
        // A mid-frame fallback cannot yield to the window to wait on a GPU
        // fence. Use the admitted buffers and let the first real draw run
        // each program, just as we do when optional warm-up fails.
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

#[cfg(test)]
mod tests {
    use super::{frame_image, frame_target};
    use crate::{
        canvas::Canvas,
        graphics::diagnostics::{read_rgba8, sample_row, Target},
        headless,
        resources::{Ranges, Resources},
    };
    use bfe_render::{
        frame_plan::layout as frame,
        post,
        post_chain::layout::{aa, facts as f, program as p, resource as r, state},
        renderer::Renderer,
    };

    // The window's last pass never reads its source at gl_FragCoord. Every
    // mode, antialiasing, size and look is planned as a frame plans it.
    #[test]
    fn only_interpolated_passes_draw_into_the_window() {
        use bfe_render::{post_chain::{layout::mode, PostChain}, programs::spec};
        let finals = [
            (p::COMPOSITE, "composite"), (p::FXAA, "fxaa"), (p::FXAA_FAST, "fxaa-fast"), (p::BILINEAR, "bilinear"),
            (p::SPATIAL, "spatial"), (p::SHARPEN, "sharpen"), (p::LOOK_FINISH, "look-finish"),
        ];
        let reads_pixels = |name: &str| {
            spec(&format!("post-hud/{name}")).unwrap().fragment.concat().contains("gl_FragCoord")
        };
        let mut window = std::collections::BTreeSet::new();
        for mode in [mode::OFF, mode::BILINEAR, mode::SPATIAL, mode::TEMPORAL] {
            for aa in [aa::OFF, aa::FAST, aa::FXAA] {
                for (input, bloom, look) in [(400., 0., 0.), (800., 1., 0.), (1600., 0., 0.), (400., 1., 1.), (800., 0., 1.)] {
                    let mut chain = PostChain::default();
                    for program in 0..p::COUNT { chain.input[f::PROGRAMS + program] = program as f64; }
                    for (at, value) in [
                        (f::MODE, mode as f64), (f::AA, aa as f64), (f::BLOOM, bloom), (f::LOOK, look),
                        (f::INPUT_WIDTH, input), (f::INPUT_HEIGHT, input / 2.), (f::OUTPUT_WIDTH, 800.), (f::OUTPUT_HEIGHT, 400.),
                        (f::CANVAS_WIDTH, 800.), (f::CANVAS_HEIGHT, 400.),
                    ] {
                        chain.input[at] = value;
                    }
                    chain.begin();
                    let mut steps = vec![0.; post::MAX_STEPS * post::STEP];
                    let count = chain.plan(&mut steps);
                    let last = &steps[(count - 1) * post::STEP..][..post::STEP];
                    assert_eq!(last[post::STEP_TARGET], post::TARGET_CANVAS);
                    let name = finals.iter().find(|(id, _)| *id == last[post::STEP_PROGRAM] as usize).unwrap().1;
                    if super::draws_into_window(true, true, mode, look != 0.) {
                        assert!(!reads_pixels(name), "{name} draws into the window");
                        window.insert(name);
                    }
                }
            }
        }
        assert_eq!(window.into_iter().collect::<Vec<_>>(), ["bilinear", "composite", "fxaa", "fxaa-fast"]);
        assert!(reads_pixels("sharpen") && reads_pixels("spatial") && reads_pixels("look-finish"));
        assert!(!super::draws_into_window(true, true, mode::TEMPORAL, false));
        assert!(!super::draws_into_window(false, true, mode::BILINEAR, false), "a page is over the battle");
        assert!(!super::draws_into_window(true, false, mode::BILINEAR, false), "the canvas is the scene's own target");
    }

    #[test]
    fn a_report_names_the_last_pass_and_measures_a_kept_canvas() {
        assert_eq!(super::last_pass(true, || unreachable!()), ", last pass into the window");
        assert_eq!(super::last_pass(false, || "mean 0.0".into()), ", last pass into the canvas, canvas mean 0.0");
    }

    #[test]
    #[ignore = "requires a headless OpenGL or GLES context"]
    fn picture_controls_switch_between_the_plain_blit_and_graded_scene() -> Result<(), String> {
        check_picture_controls(headless::headless()?)
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    #[ignore = "requires a headless desktop OpenGL context"]
    fn picture_controls_on_desktop_gl() -> Result<(), String> {
        check_picture_controls(headless::headless_of(true)?)
    }

    fn check_picture_controls(ctx: headless::Headless) -> Result<(), String> {
        let size = [4, 4];
        let canvas = Canvas::new(ctx.gl(), size)?;
        let mut targets = Resources::new(ctx.gl());
        let half_float = targets.ask_driver().half_float;
        targets.canvas = Some(canvas.framebuffer);
        let mut renderer = Renderer::new(ctx.gl(), Ranges::new(ctx.gl()));
        renderer.core.canvas_framebuffer = targets.canvas;
        // A uniform scene stands in for the near draw. Leave the normal
        // presentation decision and post chain in charge of the canvas.
        let source = targets.source(&frame_image(size))?;
        let sample = targets.sample(source, r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
        let target = targets.target(&frame_target(size, sample, true, 0))?;
        targets.bind(target as i32, 0, 0, 0, 0, 4, 4, 0, 0, 4, 4, false)?;
        post::clear(&mut renderer.core, &[32. / 255., 128. / 255., 224. / 255., 1.]);
        let fb = targets.framebuffer(target, false, 0)?;
        assert_eq!(sample_row(&renderer.core.gl, fb, size, false), "mean 128.0, dark 0/4, nonfinite 0");
        renderer.frames.plan.facts[frame::facts::MAIN] = 1.;
        renderer.frames.bindings[frame::role::NEAR * frame::binding::LEN + frame::binding::TARGET] = f64::from(target);
        let input = &mut renderer.post_chain.input;
        input[f::RESOURCES + r::SCENE * r::STRIDE + r::TEXTURE] =
            f64::from(renderer.core.add_texture(targets.texture(sample)?));
        for at in [f::INPUT_WIDTH, f::OUTPUT_WIDTH, f::CANVAS_WIDTH] {
            input[at..at + 2].fill(4.);
        }
        for (index, key) in [
            (p::COMPOSITE, "post-hud/composite"),
            (p::FXAA, "post-hud/fxaa"),
            (p::FXAA_FAST, "post-hud/fxaa-fast"),
            (p::BILINEAR, "post-hud/bilinear"),
            (p::SPATIAL, "post-hud/spatial"),
            (p::SHARPEN, "post-hud/sharpen"),
            (p::LOOK_FINISH, "post-hud/look-finish"),
        ] {
            input[f::PROGRAMS + index] = f64::from(renderer.core.add_owned_program(key)?);
        }

        for aa in [aa::OFF, aa::FXAA, aa::FAST] {
            renderer.post_chain.input[f::AA] = aa as f64;
            for (brightness, contrast, expected) in [
                (1., 1., [32, 128, 224, 255]),
                (0.5, 1., [16, 64, 112, 255]),
                (1., 1.5, [0, 128, 255, 255]),
                (1.5, 0.5, [120, 192, 255, 255]),
                (1., 1., [32, 128, 224, 255]),
            ] {
                renderer.post_chain.set_picture(brightness, contrast);
                renderer.post_chain.begin();
                renderer.battle_frame(&mut targets)?;
                let blit = aa == aa::OFF && brightness == 1. && contrast == 1.;
                assert_eq!(renderer.post_chain.state[state::STEPS], f64::from(!blit));
                let pixels = read_rgba8(&renderer.core.gl, canvas.framebuffer, size, Target::Scene)?;
                assert_eq!(pixels, expected.repeat(16), "{aa} {brightness} {contrast}");
            }
        }
        // The Low underwater overlay normally follows the post chain.
        // It has to darken along with the scene when brightness is halved.
        let tint = Some([1., 0., 0., 0.5]);
        assert!(!renderer.post_chain.fold_underwater_tint(tint));
        renderer.post_chain.set_picture(0.5, 1.);
        for (water, expected) in [(tint, [72, 32, 56, 255]), (None, [16, 64, 112, 255])] {
            renderer.post_chain.begin();
            assert_eq!(renderer.post_chain.fold_underwater_tint(water), water.is_some());
            renderer.battle_frame(&mut targets)?;
            let pixels = read_rgba8(&renderer.core.gl, canvas.framebuffer, size, Target::Scene)?;
            assert_eq!(pixels, expected.repeat(16));
        }
        if half_float {
            targets.source_desc(source, &super::scene_image(size, true))?;
            targets.resize_target(target, &frame_target(size, sample, true, 0))?;
            targets.bind(target as i32, 0, 0, 0, 0, 4, 4, 0, 0, 4, 4, false)?;
            post::clear(&mut renderer.core, &[0., 0.5, 1., 1.]);
            let fb = targets.framebuffer(target, false, 0)?;
            assert_eq!(sample_row(&renderer.core.gl, fb, size, true), "mean 127.5, dark 0/4, nonfinite 0");
        }
        Ok(())
    }
}
