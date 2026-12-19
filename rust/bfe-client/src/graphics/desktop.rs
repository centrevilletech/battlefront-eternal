//! One visible surface, owned by wgpu. OpenXR may select the adapter on which
//! both that surface and the runtime's eye textures have to be usable.
mod compilation;
mod health;
mod interface;
pub(super) mod pages;
use super::{
    composite::{Composite, Stereo},
    device::Graphics,
    resolve::{Resolve, Settings},
    world::{Pipeline, Target},
};
use crate::scene::{Scene, View};
use std::sync::Arc;
use wgpu::*;
use winit::window::Window;

#[cfg(any(windows, target_os = "linux"))]
struct Headset {
    xr: super::xr::Xr,
    tracking: super::stereo::Tracking,
    eyes: super::resolve::stereo::Pair,
    mirror_ready: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Frame {
    #[default]
    Interface,
    World,
    Kept,
    #[cfg(any(windows, target_os = "linux"))]
    Stereo,
    #[cfg(any(windows, target_os = "linux"))]
    Skipped,
}

impl Frame {
    fn measures_scene(self) -> bool {
        match self {
            Self::World => true,
            #[cfg(any(windows, target_os = "linux"))]
            Self::Stereo => true,
            _ => false,
        }
    }
}

pub(super) struct Desktop {
    // Join outstanding shader work before releasing any native device owner.
    pipeline: compilation::Battle,
    #[cfg(any(windows, target_os = "linux"))]
    headset: Option<Headset>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    window: Arc<Window>,
    instance: Instance,
    health: health::Health,
    device: Device,
    queue: Queue,
    resolve: Resolve,
    result: Option<TextureView>,
    composite: Composite,
    menu: super::menu_backdrop::MenuBackdrop,
    ui: interface::Interface,
    pub(super) adapter: AdapterInfo,
    sampling: super::antialias::Support,
    hud: super::hud::Pipeline,
    stereo_hud: super::hud::Stereo,
    native_hud: bool,
    targets: [Target; 2],
    frame: Frame,
}

impl Desktop {
    pub fn open(window: Arc<Window>, vr: bool) -> Result<Self, String> {
        #[cfg(any(windows, target_os = "linux"))]
        if vr {
            match super::xr::Xr::new().and_then(|(instance, adapter, device, queue, xr)| {
                let eyes = super::resolve::stereo::Pair::new(&adapter, &device, &queue);
                let upscalers = super::resolve::stereo::providers(&adapter, &device, &queue);
                let mut desktop = Self::new(
                    window.clone(),
                    Graphics {
                        instance,
                        adapter,
                        device,
                        queue,
                        upscalers,
                    },
                )?;
                desktop.headset = Some(Headset {
                    xr,
                    tracking: Default::default(),
                    eyes,
                    mirror_ready: false,
                });
                Ok(desktop)
            }) {
                Ok(desktop) => return Ok(desktop),
                Err(e) => eprintln!("graphics: OpenXR unavailable ({e}), using desktop wgpu"),
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = vr;
        let graphics = Graphics::standard(&window)?;
        Self::new(window, graphics)
    }

    fn new(
        window: Arc<Window>,
        Graphics {
            instance,
            adapter,
            device,
            queue,
            upscalers,
        }: Graphics,
    ) -> Result<Self, String> {
        let info = adapter.get_info();
        let health = health::Health::watch(&device);
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| e.to_string())?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("selected graphics adapter cannot present to the game window")?;
        config.present_mode = PresentMode::AutoNoVsync;
        let validation = device.push_error_scope(ErrorFilter::Validation);
        surface.configure(&device, &config);
        let sampling = super::antialias::Support::read(&adapter, &device);
        let composite = Composite::new(&device);
        let menu = super::menu_backdrop::MenuBackdrop::new(&device, &queue);
        let hud = super::hud::Pipeline::new(&device);
        let resolve = Resolve::new(&device, upscalers);
        let targets = std::array::from_fn(|_| Target::new(&device, [1, 1]));
        if let Some(error) = pollster::block_on(validation.pop()) {
            return Err(format!("wgpu initialization: {error}"));
        }
        health.check()?;
        let pipeline = compilation::Battle::start(&device);
        super::compressed::publish(&adapter, &device);
        eprintln!(
            "graphics: wgpu {:?} on {} ({})",
            info.backend, info.name, info.driver
        );
        Ok(Self {
            #[cfg(any(windows, target_os = "linux"))]
            headset: None,
            window,
            surface,
            config,
            instance,
            health,
            device,
            queue,
            pipeline,
            composite,
            menu,
            ui: Default::default(),
            adapter: info,
            sampling,
            hud,
            stereo_hud: Default::default(),
            native_hud: false,
            resolve,
            result: None,
            targets,
            frame: Frame::Interface,
        })
    }

    pub fn id(&self) -> &'static str {
        #[cfg(any(windows, target_os = "linux"))]
        if self.headset.is_some() {
            return "openxr";
        }
        "modern"
    }

    pub fn device_upscaler(&self) -> Option<super::ActiveUpscaler> {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(headset) = &self.headset {
            if headset.eyes.image(0).is_some() {
                return headset.eyes.left().device_upscaler();
            }
        }
        self.resolve.device_upscaler()
    }

    pub fn max_texture_size(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub(super) fn check_device(&self) -> Result<(), String> {
        self.health.check()
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if self.health.failed() {
            return;
        }
        self.pipeline.reset_timing();
        self.ui.reset();
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn wait_for_display(&mut self, wait: bool) {
        if self.health.failed() {
            return;
        }
        self.config.present_mode = if wait {
            PresentMode::AutoVsync
        } else {
            PresentMode::AutoNoVsync
        };
        self.surface.configure(&self.device, &self.config);
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(super) fn headset_clock(&self) -> super::FrameClock {
        self.headset.as_ref().map_or_else(Default::default, |h| super::FrameClock {
            runtime: h.xr.running,
            visible: h.xr.visible(),
        })
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(super) fn mirror_redraw(&mut self, hidden: bool) -> bool {
        if let Some(headset) = self.headset.as_mut().filter(|h| h.xr.running) {
            // A window callback is permission for one mirror presentation.
            // It must never cause an extra simulation step or xrWaitFrame.
            headset.mirror_ready = !hidden;
            return true;
        }
        false
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn stop_headset(&mut self, reason: String) {
        eprintln!("graphics: OpenXR stopped ({reason}), continuing on desktop wgpu");
        self.headset = None;
        self.pipeline.reset_timing();
        bfe_interface::options::set_renderer_session("openxr", "modern");
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(super) fn predict(&mut self, base: &View) -> Option<[View; 2]> {
        let headset = self.headset.as_mut().filter(|h| h.xr.running)?;
        match headset.xr.predict() {
            Ok(Some(pair)) => {
                // A menu can still replace this world frame. Only locate()
                // commits the baseline and resets temporal histories.
                let mut tracking = if headset.xr.needs_tracking_reset() {
                    super::stereo::Tracking::default()
                } else {
                    headset.tracking.clone()
                };
                tracking.views(base, pair).ok()
            }
            Ok(None) => None,
            Err(e) => {
                self.stop_headset(e);
                None
            }
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(super) fn locate(&mut self, base: &View, stereo: bool) -> Option<[View; 2]> {
        let headset = self.headset.as_mut().filter(|_| stereo)?;
        let eyes = headset.xr.begin().and_then(|eyes| {
            eyes.map(|pair| {
                if headset.xr.take_tracking_reset() {
                    headset.tracking.reset();
                    headset.eyes.reset();
                }
                headset.tracking.views(base, pair)
            })
            .transpose()
        });
        match eyes {
            Ok(Some(views)) => Some(views),
            Ok(None) => {
                self.frame = Frame::Skipped;
                None
            }
            Err(e) => {
                self.stop_headset(e);
                None
            }
        }
    }

    pub fn draw(
        &mut self,
        scene: &mut Scene,
        base: &View,
        output: super::Output<'_>,
    ) -> Result<(), String> {
        use super::Output;
        self.health.check()?;
        let stereo = !matches!(output, Output::Canvas);
        let direct = matches!(output, Output::Direct | Output::Tracked { direct: true, .. });
        let hud_frame = match output {
            Output::Tracked { eyes, .. } => eyes,
            _ => None,
        };
        self.stereo_hud.reset();
        self.ui.reset();
        self.native_hud = false;
        self.frame = Frame::World;
        #[cfg(any(windows, target_os = "linux"))]
        let eyes = if matches!(output, Output::Tracked { .. }) {
            // Do not begin a second frame if the runtime skipped the first.
            if hud_frame.is_none() && self.headset.is_some() {
                self.frame = Frame::Skipped;
            }
            hud_frame.map(|frame| frame.views)
        } else {
            self.locate(base, stereo)
        };
        #[cfg(not(any(windows, target_os = "linux")))]
        let eyes = {
            let _ = stereo;
            None
        };
        #[cfg(any(windows, target_os = "linux"))]
        let limit = self.max_texture_size();
        let pipeline = match self.pipeline.for_draw() {
            Ok(pipeline) => pipeline,
            Err(error) => {
                eprintln!("graphics: wgpu battle shaders unavailable ({error}), using OpenGL for this battle");
                self.frame = Frame::Interface;
                return scene.draw_gl_fallback(base);
            }
        };
        // Pose publication precedes size negotiation. Any device method
        // may fall back to temporal resolve, including just one eye.
        if let Some(world) = &scene.modern {
            scene.bridge.actors.track_motion(world.mode.temporal());
        }
        scene.prepare_modern(base, eyes.as_ref())?;
        if scene.resolution_restarted() || scene.modern.as_ref().is_some_and(|w| w.capture.is_none()) {
            pipeline.timing.reset();
        }
        let adaptive = scene.resolution_enabled();
        let measure = adaptive && self.frame == Frame::World;
        let evidence = pipeline.timing.begin(&self.device, &self.queue, measure);
        scene.modern_resolution = measure.then_some(evidence);
        let size = scene.world_size();
        #[cfg(any(windows, target_os = "linux"))]
        let eye_scale = self.headset.as_ref().map_or(1., |h| scene.eye_scale(h.xr.sizes()));
        let Some(world) = &mut scene.modern else {
            return scene.draw(base);
        };
        if stereo {
            world.pages = Default::default();
        }
        if world.capture.is_none() {
            self.resolve.reset();
            #[cfg(any(windows, target_os = "linux"))]
            if let Some(headset) = &mut self.headset {
                headset.eyes.reset();
            }
            scene.bridge.actors.reset_motion();
        }
        let sharpness = scene.bridge.r.post_chain.input
            [bfe_render::post_chain::layout::facts::SHARPNESS] as f32;
        let settings = Settings {
            mode: world.mode,
            adaptive,
            size,
            output: scene.size.map(|n| n as u32),
            sharpness: if sharpness.is_finite() {
                sharpness.clamp(0., 1.)
            } else {
                0.4
            },
        };
        #[cfg(any(windows, target_os = "linux"))]
        let plans = {
            match self.headset.as_mut().filter(|_| eyes.is_some()) {
                Some(headset) => headset.eyes.settings(settings, headset.xr.sizes(), eye_scale, limit),
                None => [self.resolve.plan(settings); 2],
            }
        };
        #[cfg(not(any(windows, target_os = "linux")))]
        let plans = [self.resolve.plan(settings); 2];
        let water_sizes = plans.map(|p| p.size);
        world.water_frame.set_views(base, eyes.as_ref(), water_sizes);
        world.options.samples = self.sampling.samples(world.antialias);
        let resident = match world.prepare(
            &self.device,
            &self.queue,
            pipeline,
            &mut scene.bridge.actors,
        ) {
            Ok(world) => world,
            Err(e) => {
                eprintln!("graphics: wgpu map unavailable ({e}), using OpenGL for this battle");
                self.frame = Frame::Interface;
                pipeline.timing.reset();
                return scene.draw_gl_fallback(base);
            }
        };
        let mut draws = 0;
        #[cfg(any(windows, target_os = "linux"))]
        if let (Some(headset), Some(views)) = (&mut self.headset, eyes) {
            self.resolve.reset();
            draws = headset.eyes.draw(
                (&self.device, &self.queue), pipeline, resident, &views, &mut self.targets, plans,
            );
            self.result = headset.eyes.image(0).cloned();
            self.frame = Frame::Stereo;
        }
        // Even a clear-only eye is a full stereo frame. A second desktop
        // render here would replace the left eye and its projection.
        #[cfg(any(windows, target_os = "linux"))]
        let eye = self.frame == Frame::Stereo;
        #[cfg(not(any(windows, target_os = "linux")))]
        let eye = false;
        if !eye {
            let (count, color) = self.resolve.draw(
                (&self.device, &self.queue),
                pipeline,
                resident,
                base,
                &mut self.targets[0],
                plans[0],
            );
            draws = count;
            let color = pipeline.tint_desktop(&self.device, &self.queue, &self.targets[0], color, &mut draws);
            self.result = Some(color);
        }
        // Keep markers at full eye resolution even at a low scene scale.
        let hud_sizes = plans.map(|p| p.settings.output);
        if (direct || hud_frame.is_some()) && scene.online.is_some() {
            let bridge = &mut *scene.bridge;
            bridge.hud_images.resolve(&resident.materials.images);
            self.native_hud = if let Some(frame) = hud_frame {
                self.stereo_hud.draw(
                    (&self.device, &self.queue),
                    &self.hud,
                    &mut resident.hud,
                    &bridge.r.hud,
                    &mut bridge.hud_images,
                    &bridge.hud_model.batch.anchors,
                    frame,
                    hud_sizes,
                )
            } else {
                self.composite.upload(&self.device, settings.output);
                resident.hud.draw(
                    &self.device,
                    &self.queue,
                    &self.hud,
                    &bridge.r.hud,
                    &mut bridge.hud_images,
                    &self.composite.view,
                )
            };
            if resident.native_hud != Some(self.native_hud) {
                resident.native_hud = Some(self.native_hud);
                eprintln!(
                    "graphics: wgpu battle HUD {}",
                    if self.native_hud {
                        "native"
                    } else {
                        "using interface canvas"
                    }
                );
            }
        }
        let tail = self.result.as_ref();
        #[cfg(any(windows, target_os = "linux"))]
        let tail = if eye {
            self.headset.as_ref().and_then(|h| h.eyes.image(1))
        } else {
            tail
        };
        let overlay = self.native_hud.then(|| {
            self.stereo_hud.view(usize::from(eye)).unwrap_or(&self.composite.view)
        });
        pipeline.timing.end(&self.device, &self.queue, tail, overlay);
        // Temporal reconstruction handles subpixel edges itself.
        #[cfg(any(windows, target_os = "linux"))]
        let resolve = match &self.headset {
            Some(headset) if eye => headset.eyes.left(),
            _ => &self.resolve,
        };
        #[cfg(not(any(windows, target_os = "linux")))]
        let resolve = &self.resolve;
        self.composite.antialias = world.antialias.screen(resolve.temporal());
        self.composite.set_grade(&self.queue, scene.bridge.r.post_chain.scene_grade());
        let current = &self.targets[0].color;
        let presentation = super::stats::Applied {
            backend: self.adapter.backend,
            input: [current.width(), current.height()],
            output: plans[0].settings.output,
            stereo: eye,
            requested: settings.mode,
            temporal: resolve.temporal(),
            device: resolve.device_upscaler(),
            samples: world.options.samples,
            filter: self.composite.antialias,
        }.presentation();
        let changed = world.presentation.replace(presentation) != Some(presentation);
        if let Some(frame) = hud_frame.filter(|_| !self.native_hud && scene.online.is_some()) {
            self.native_hud = self.stereo_hud.recover(
                (&self.device, &self.queue),
                &self.hud,
                &mut self.composite,
                scene,
                frame,
                hud_sizes,
            )?;
            #[cfg(any(windows, target_os = "linux"))]
            if !self.native_hud {
                // Even malformed projection metadata must never send a
                // single eye's markers to both projection views. Preserve
                // this frame's display time for a coherent VIEW quad.
                self.frame = Frame::World;
            }
        }
        if let (Some(color), Some(world)) = (&self.result, &mut scene.modern) {
            world.capture = Some(super::capture::Capture::new(
                &self.device,
                &self.queue,
                color,
                &self.composite,
                self.native_hud.then(|| self.stereo_hud.view(0).unwrap_or(&self.composite.view).clone()),
                self.stereo_hud.mirror().copied(),
            ));
        }
        if self.native_hud && direct {
            scene.direct = true;
        } else {
            scene.modern_canvas(!self.native_hud)?;
            self.native_hud = false;
        }
        scene.draws = scene.draws.saturating_add((draws as u32).into());
        if changed {
            scene.log_resolution();
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), String> {
        self.health.check()?;
        self.device
            .poll(PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        self.health.check()
    }

    pub fn present(&mut self, gl: &glow::Context) -> Result<(), String> {
        self.health.check()?;
        let layer = std::mem::take(&mut self.frame);
        if !layer.measures_scene() {
            self.pipeline.reset_timing();
        }
        #[cfg(any(windows, target_os = "linux"))]
        if layer != Frame::Stereo {
            if let Some(headset) = &mut self.headset {
                headset.eyes.reset();
            }
        }
        if layer == Frame::Interface && self.result.take().is_some() {
            self.resolve.reset();
        }
        let size = [self.config.width, self.config.height];
        let painted = std::mem::take(&mut self.ui.pending);
        if !std::mem::take(&mut self.native_hud) {
            if !painted {
                self.composite.canvas(&self.device, &self.queue, gl, None, size)?;
            }
            self.stereo_hud.canvas(&self.device, &self.queue, &self.composite.view);
        }
        #[cfg(any(windows, target_os = "linux"))]
        let world = self.result.as_ref().filter(|_| layer != Frame::Interface);
        let measure_mirror = layer.measures_scene();
        #[cfg(any(windows, target_os = "linux"))]
        let mut measure_mirror = measure_mirror;
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(headset) = self.headset.as_mut().filter(|_| layer != Frame::Skipped) {
            let result = if layer == Frame::Stereo {
                headset.xr.submit(|i, target, format, _| {
                    // Complete timing on the last eye. The monitor might
                    // have no image available for the rest of this frame.
                    let measure = i == 1 && std::mem::take(&mut measure_mirror);
                    self.composite.compose(
                        &self.device,
                        &self.queue,
                        headset.eyes.image(i),
                        target,
                        format,
                        self.pipeline.timing(measure),
                        self.stereo_hud.view(i).map(Stereo::Eye),
                    );
                    Ok(())
                })
            } else {
                headset.xr.submit_ui(
                    |_, target, format, _| {
                        let measure = std::mem::take(&mut measure_mirror);
                        self.composite.compose(
                            &self.device,
                            &self.queue,
                            world,
                            target,
                            format,
                            self.pipeline.timing(measure),
                            None,
                        );
                        Ok(())
                    },
                    size[0] as f32 / size[1] as f32,
                )
            };
            self.health.check()?;
            if let Err(e) = result {
                self.stop_headset(e);
            }
        }
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(headset) = &mut self.headset {
            let ready = std::mem::take(&mut headset.mirror_ready);
            if headset.xr.running && !ready {
                if measure_mirror {
                    // The runtime also declined a flat UI frame.
                    self.pipeline.reset_timing();
                }
                self.stereo_hud.reset();
                return Ok(());
            }
        }
        let shown = self.show(layer, measure_mirror);
        self.stereo_hud.reset();
        self.health.check()?;
        shown
    }

    fn show(&mut self, layer: Frame, measure: bool) -> Result<(), String> {
        use CurrentSurfaceTexture::*;
        let frame = self.surface.get_current_texture();
        self.health.check()?;
        let (output, reconfigure) = match frame {
            Success(frame) => (frame, false),
            Suboptimal(frame) => (frame, true),
            Timeout | Occluded => return Ok(()),
            Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            Lost => {
                self.surface = self
                    .instance
                    .create_surface(self.window.clone())
                    .map_err(|e| e.to_string())?;
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            Validation => return Err("wgpu could not acquire a window surface".into()),
        };
        let target = output.texture.create_view(&Default::default());
        let world = self.result.as_ref().filter(|_| layer != Frame::Interface);
        self.composite.compose(
            &self.device,
            &self.queue,
            world,
            &target,
            self.config.format,
            self.pipeline.timing(measure),
            self.stereo_hud.view(0).map(|hud| match self.stereo_hud.mirror() {
                Some(mirror) => Stereo::Mirror(hud, mirror),
                None => Stereo::Eye(hud),
            }),
        );
        self.window.pre_present_notify();
        self.queue.present(output);
        if reconfigure {
            self.surface.configure(&self.device, &self.config);
        }
        Ok(())
    }
}
