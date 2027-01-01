//! One visible surface. The modern renderer owns the world, Slint controls,
//! movie backgrounds, HUD and stereo views. A hidden drawable remains for
//! shared asset admission and canvas fallback.
pub(crate) mod actors;
mod antialias;
mod bloom;
mod capture;
mod composite;
pub(crate) mod compressed;
mod desktop;
mod device;
mod upscalers;
mod hud;
pub(crate) mod eye_hud;
pub(crate) mod gl_window;
mod glyphs;
pub(crate) mod hud_images;
mod resolve;
#[cfg(all(feature = "dlss", any(windows, target_os = "linux")))]
mod dlss;
pub(crate) mod diagnostics;
pub(crate) mod map;
mod materials;
pub(crate) mod menu_backdrop;
pub(crate) mod particles;
mod primitive;
mod stats;
pub(crate) mod start_guard;
pub(crate) use stats::Presentation;
mod timing;
mod world;
pub(crate) use timing::Evidence as ResolutionEvidence;
#[cfg(any(windows, target_os = "linux"))]
mod xr;
#[cfg(any(windows, target_os = "linux"))]
mod stereo;

pub(crate) use desktop::pages::Page;
pub(crate) use world::World;
use glutin::{
    context::PossiblyCurrentContext,
    display::GetGlDisplay,
    prelude::*,
    surface::{Surface, SwapInterval, WindowSurface},
};
use std::{
    cell::RefCell,
    ffi::{c_void, CStr},
    num::NonZeroU32,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};
use winit::{
    event_loop::ActiveEventLoop,
    window::{Window, WindowAttributes},
};

static MAX_EDGE: AtomicU32 = AtomicU32::new(u32::MAX);
pub(crate) fn max_texture_size() -> u32 {
    MAX_EDGE.load(Ordering::Relaxed)
}

/// Last submitted desktop reconstruction. The world determines the exact
/// input size after consulting the SDK, including any preset rounding.
#[derive(Clone, Copy)]
pub(crate) struct ActiveUpscaler {
    pub kind: bfe_interface::options::DeviceUpscaler,
    pub input: [u32; 2],
    pub output: [u32; 2],
}

pub(crate) struct Context {
    modern: Option<Box<RefCell<desktop::Desktop>>>,
    context: Rc<PossiblyCurrentContext>,
    surface: Surface<WindowSurface>,
    interface: Option<(Window, glow::Context)>,
}

pub(crate) struct Frame {
    pub context: Rc<Context>,
    pub window: Arc<Window>,
    pub wayland: bool,
    pub requested: &'static str,
}

fn requested(saved: &str, desktop_gl: bool, override_id: Option<&str>) -> &'static str {
    if desktop_gl {
        return "opengl";
    }
    match override_id.unwrap_or(saved) {
        "openxr" if cfg!(any(windows, target_os = "linux")) => "openxr",
        "modern" | "wgpu" => "modern",
        _ => "opengl",
    }
}

pub(crate) fn open(
    events: &ActiveEventLoop,
    attrs: WindowAttributes,
    saved: &str,
    desktop_gl: bool,
    marker: &std::path::Path,
) -> Result<Frame, String> {
    let override_id = std::env::var("BFE_RENDERER").ok();
    let wanted = requested(saved, desktop_gl, override_id.as_deref());
    // A renderer forced for one launch is tried as asked. Only the saved
    // choice is guarded against a start that never reaches the screen.
    let choice = if desktop_gl || override_id.is_some() {
        wanted
    } else {
        start_guard::begin(marker, wanted)
    };
    MAX_EDGE.store(u32::MAX, Ordering::Relaxed);
    compressed::reset();
    if choice != "opengl" {
        let modern = (|| -> Result<Frame, String> {
            let window = Arc::new(
                events
                    .create_window(attrs.clone().with_visible(false))
                    .map_err(|e| e.to_string())?,
            );
            let desktop = desktop::Desktop::open(window.clone(), choice == "openxr")?;
            let ui = Window::default_attributes()
                .with_visible(false)
                .with_active(false)
                .with_inner_size(window.inner_size())
                .with_title("Interface");
            let frame = gl_window::open_gl_window(events, ui, false)?;
            let gl = gl_window::gl_context(&frame.display);
            let context = Rc::new(frame.context);
            crate::scene::set_particle_loading_context(&context);
            MAX_EDGE.store(desktop.max_texture_size(), Ordering::Relaxed);
            let context = Rc::new(Context {
                modern: Some(Box::new(RefCell::new(desktop))),
                context,
                surface: frame.surface,
                interface: Some((frame.window, gl)),
            });
            window.set_visible(true);
            Ok(Frame {
                context,
                window,
                wayland: frame.wayland,
                requested: choice,
            })
        })();
        match modern {
            Ok(frame) => return Ok(frame),
            Err(error) => {
                compressed::reset();
                eprintln!("graphics: {choice} unavailable ({error}), using OpenGL for this session")
            }
        }
    }
    let frame = gl_window::open_gl_window(events, attrs, desktop_gl)?;
    let context = Rc::new(frame.context);
    crate::scene::set_particle_loading_context(&context);
    let context = Rc::new(Context {
        modern: None,
        context,
        surface: frame.surface,
        interface: None,
    });
    Ok(Frame {
        context,
        window: Arc::new(frame.window),
        wayland: frame.wayland,
        requested: wanted,
    })
}

/// Canvas frames allow the UI to draw over the scene. During unobstructed
/// play the battle HUD can be the last layer on both the monitor and headset.
#[derive(Clone, Copy)]
pub(crate) enum Output<'a> {
    Canvas,
    StereoCanvas,
    Direct,
    /// The HUD already located this frame. None means the runtime skipped it.
    Tracked { eyes: Option<&'a eye_hud::Frame>, direct: bool },
}

/// A running XR session supplies frame pacing even while the compositor
/// is synchronizing. Only a visible session replaces the game window.
#[derive(Clone, Copy, Default)]
pub(crate) struct FrameClock {
    pub(crate) runtime: bool,
    visible: bool,
}

impl FrameClock {
    pub(crate) fn hidden(self, window_hidden: bool) -> bool {
        window_hidden && !self.visible
    }
}

impl Context {
    pub(crate) fn check_device(&self) -> Result<(), String> {
        self.modern.as_ref().map_or(Ok(()), |desktop| desktop.borrow().check_device())
    }

    pub(crate) fn frame_clock(&self) -> FrameClock {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(desktop) = &self.modern {
            return desktop.borrow().headset_clock();
        }
        FrameClock::default()
    }

    pub(crate) fn mirror_redraw(&self, hidden: bool) -> bool {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(desktop) = &self.modern {
            return desktop.borrow_mut().mirror_redraw(hidden);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = hidden;
        false
    }

    pub fn id(&self) -> &'static str {
        self.modern
            .as_ref()
            .map_or("opengl", |desktop| desktop.borrow().id())
    }

    /// The OpenXR runtime can select a different adapter from the one
    /// driving the desktop and its compatibility GL context.
    pub(crate) fn adapter_info(&self) -> Option<wgpu::AdapterInfo> {
        self.modern.as_ref().map(|d| d.borrow().adapter.clone())
    }

    pub(crate) fn device_upscaler(&self) -> Option<ActiveUpscaler> {
        self.modern.as_ref()?.borrow().device_upscaler()
    }

    pub(crate) fn predict_eyes(&self, base: &crate::scene::View) -> Option<[crate::scene::View; 2]> {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.modern.as_ref()?.borrow_mut().predict(base)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = base;
            None
        }
    }

    pub(crate) fn hud_frame(
        &self,
        base: &crate::scene::View,
        sight: eye_hud::Sight,
        zoom: f64,
    ) -> Option<eye_hud::Frame> {
        #[cfg(any(windows, target_os = "linux"))]
        let pair = self.modern.as_ref()?.borrow_mut().locate(base, true);
        #[cfg(not(any(windows, target_os = "linux")))]
        let pair: Option<[crate::scene::View; 2]> = {
            let _ = base;
            None
        };
        pair.map(|views| eye_hud::Frame::new(views, sight, zoom))
    }

    pub fn draw_world(
        &self,
        scene: &mut crate::scene::Scene,
        base: &crate::scene::View,
        output: Output<'_>,
    ) -> Result<(), String> {
        if let Some(desktop) = &self.modern {
            if scene.modern.is_some() {
                return desktop.borrow_mut().draw(scene, base, output);
            }
        }
        scene.draw(base)
    }

    pub fn gl(&self) -> glow::Context {
        gl_window::gl_context(&self.context.display())
    }

    pub fn get_proc_address(&self, name: &CStr) -> *const c_void {
        self.context.display().get_proc_address(name)
    }

    pub fn is_current(&self) -> bool {
        self.context.is_current()
    }

    pub fn resize(&self, w: NonZeroU32, h: NonZeroU32) {
        if let (Some(modern), Some((ui, _))) = (&self.modern, &self.interface) {
            let _ = ui.request_inner_size(winit::dpi::PhysicalSize::new(w.get(), h.get()));
            modern.borrow_mut().resize(w.get(), h.get());
        }
        self.surface.resize(&self.context, w, h);
    }

    pub fn wait_for_display(&self, wait: bool) {
        if let Some(modern) = &self.modern {
            modern.borrow_mut().wait_for_display(wait);
        } else {
            let interval = if wait {
                SwapInterval::Wait(NonZeroU32::MIN)
            } else {
                SwapInterval::DontWait
            };
            let _ = self.surface.set_swap_interval(&self.context, interval);
        }
    }

    pub fn finish(&self, gl: &glow::Context) -> Result<(), String> {
        if let Some(modern) = &self.modern {
            modern.borrow().finish()
        } else {
            crate::headless::finish(gl);
            Ok(())
        }
    }

    pub fn present(&self) -> Result<(), String> {
        match (&self.modern, &self.interface) {
            (Some(modern), Some((_, gl))) => modern.borrow_mut().present(gl),
            _ => self
                .surface
                .swap_buffers(&self.context)
                .map_err(|e| e.to_string()),
        }
        .map_err(|e| format!("window presentation failed: {e}"))
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod spirv_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the winding state through the same wgpu dependency as Slint.
    #[test]
    fn winding_sets_the_vulkan_reference_and_preserves_the_winding_operations() {
        use wgpu::{DepthStencilState, StencilFaceState, StencilOperation, StencilState, TextureFormat};
        let winding = |pass_op| StencilFaceState {
            pass_op,
            ..Default::default()
        };
        let s = StencilState {
            front: winding(StencilOperation::IncrementWrap),
            back: winding(StencilOperation::DecrementWrap),
            read_mask: !0,
            write_mask: !0,
        };
        let state = DepthStencilState::stencil(TextureFormat::Stencil8, s);
        assert!(state.stencil.is_enabled());
        assert!(!state.is_read_only(None));
        assert!(state.is_depth_read_only());
        assert_eq!(
            state.stencil.needs_ref_value(),
            cfg!(any(windows, target_os = "linux"))
        );
        assert!(!StencilState::default().needs_ref_value());
    }

    #[test]
    fn hidden_mirror_only_suspends_play_when_the_headset_is_also_hidden() {
        let desktop = FrameClock::default();
        let starting = FrameClock { runtime: true, visible: false };
        let playing = FrameClock { runtime: true, visible: true };
        assert!(!desktop.runtime);
        assert!(desktop.hidden(true));
        assert!(starting.hidden(true));
        assert!(!playing.hidden(true));
        for clock in [desktop, starting, playing] {
            assert!(!clock.hidden(false));
        }
    }

    #[test]
    fn default_unknown_and_forced_desktop_use_opengl() {
        assert_eq!(requested("", false, None), "opengl");
        assert_eq!(requested("invalid", false, None), "opengl");
        assert_eq!(requested("modern", true, Some("modern")), "opengl");
        assert_eq!(requested("modern", false, Some("opengl")), "opengl");
        assert_eq!(requested("modern", false, None), "modern");
        assert_eq!(requested("opengl", false, Some("wgpu")), "modern");
        assert_eq!(requested("wgpu", true, Some("openxr")), "opengl");
        let vr = if cfg!(any(windows, target_os = "linux")) {
            "openxr"
        } else {
            "opengl"
        };
        assert_eq!(requested("openxr", false, None), vr);
        assert_eq!(requested("modern", false, Some("openxr")), vr);
        assert_eq!(requested("opengl", false, Some("modern")), "modern");
    }
}
