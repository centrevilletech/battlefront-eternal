//! The window and OpenGL context the game draws in, as the game and the icon bake open them.
use crate::frame_log;
use glutin::{
    config::ConfigTemplateBuilder,
    context::{ContextApi, ContextAttributesBuilder, Version},
    display::{GetGlDisplay, GlDisplay},
    prelude::*,
    surface::SwapInterval,
};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use std::time::Instant;
use winit::{event_loop::ActiveEventLoop, window::Window};

/// A window with its current OpenGL context, as the game and the icon bake open it.
pub(crate) struct GlFrame {
    pub window: Window,
    pub display: glutin::display::Display,
    pub context: glutin::context::PossiblyCurrentContext,
    pub surface: glutin::surface::Surface<glutin::surface::WindowSurface>,
    pub wayland: bool,
}

/// Opens `attrs` as a window with an 8-bit RGBA, 24-bit depth, 8-bit stencil single-sample
/// config and an OpenGL ES 3.0 context (desktop OpenGL 3.3 when asked or as the fallback).
pub(crate) fn open_gl_window(event_loop: &ActiveEventLoop, attrs: winit::window::WindowAttributes, desktop_gl: bool) -> Result<GlFrame, String> {
    let template = ConfigTemplateBuilder::new()
        .with_alpha_size(8)
        .with_depth_size(24)
        .with_stencil_size(8);
    let (window, config) = DisplayBuilder::new()
        .with_window_attributes(Some(attrs))
        .build(event_loop, template, |configs| {
            configs
                .reduce(|a, b| {
                    if b.num_samples() == 0 && a.num_samples() != 0 {
                        b
                    } else {
                        a
                    }
                })
                .expect("GL config")
        })
        .map_err(|e| e.to_string())?;
    let window = window.ok_or("window was not created")?;
    eprintln!("startup: window {:.3} s after start", frame_log::since_start(Instant::now()));
    let raw_handle = window.window_handle().map_err(|e| e.to_string())?.as_raw();
    let wayland = matches!(raw_handle, raw_window_handle::RawWindowHandle::Wayland(_));
    let display = config.display();

    // Prefer OpenGL ES 3.0 (the shaders are GLSL ES 3.00), falling back to desktop OpenGL 3.3.
    let context_api = if desktop_gl {
        ContextApi::OpenGl(Some(Version::new(3, 3)))
    } else {
        ContextApi::Gles(Some(Version::new(3, 0)))
    };
    let ctx_attrs = ContextAttributesBuilder::new()
        .with_context_api(context_api)
        .build(Some(raw_handle));
    let fallback_attrs = ContextAttributesBuilder::new()
        .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
        .build(Some(raw_handle));

    let not_current = unsafe {
        display
            .create_context(&config, &ctx_attrs)
            .or_else(|_| display.create_context(&config, &fallback_attrs))
    }
    .map_err(|e| format!("The graphics driver offers neither OpenGL ES 3.0 nor OpenGL 3.3, which the game needs ({e}). Update the graphics driver; a GPU older than OpenGL 3.3 cannot run it."))?;

    let surface_attrs = window
        .build_surface_attributes(Default::default())
        .map_err(|e| e.to_string())?;
    let surface = unsafe { display.create_window_surface(&config, &surface_attrs) }
        .map_err(|e| e.to_string())?;
    let context = not_current
        .make_current(&surface)
        .map_err(|e| e.to_string())?;
    let _ = surface.set_swap_interval(&context, SwapInterval::DontWait);
    Ok(GlFrame { window, display, context, surface, wayland })
}

/// A `glow` handle on the display's current context.
pub(crate) fn gl_context(display: &glutin::display::Display) -> glow::Context {
    unsafe { glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name)) }
}
