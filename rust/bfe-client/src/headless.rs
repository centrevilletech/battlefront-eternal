//! A graphics context with no window and no display: used by the renderer smoke and by the
//! launcher icon bake, which must never show anything on the player's screen.

use glow::HasContext;
use std::ffi::{c_void, CString};

#[cfg(not(target_os = "macos"))]
use glutin::{
    config::{ConfigSurfaceTypes, ConfigTemplateBuilder},
    context::{ContextApi, ContextAttributesBuilder, Version},
    prelude::*,
};

/// The windowless context of a run, current on this thread until dropped, and its symbol lookup.
pub struct Headless {
    pub kind: &'static str,
    symbol: Box<dyn Fn(&str) -> *const c_void>,
}

impl Headless {
    /// Resolve a native entry point for an instrumented smoke test.
    pub fn address(&self, name: &str) -> *const c_void {
        (self.symbol)(name)
    }

    /// A `glow` handle on this context.
    pub fn gl(&self) -> glow::Context {
        self.gl_without(&[])
    }

    /// Withhold selected calls to check that a draw needs no resource creation.
    pub fn gl_without(&self, omitted: &[&str]) -> glow::Context {
        let load = |name: &str| {
            if omitted.contains(&name) { std::ptr::null() } else { self.address(name) }
        };
        // SAFETY: this context is current on the caller's thread. Only the
        // driver's own entry points or null for an absent call reach glow.
        unsafe { glow::Context::from_loader_function(load) }
    }
}

/// Version, vendor and renderer of the current device, as reported by the driver.
pub fn driver_strings(gl: &glow::Context) -> (String, String, String) {
    // SAFETY: all three string queries are defined on both GL and GLES.
    unsafe {
        (
            gl.get_parameter_string(glow::VERSION),
            gl.get_parameter_string(glow::VENDOR),
            gl.get_parameter_string(glow::RENDERER),
        )
    }
}

/// Consume one GL error at a diagnostic checkpoint.
pub fn gl_error(gl: &glow::Context) -> u32 {
    bfe_render::driver::gl_error(gl)
}

pub struct FrameBindings {
    pub target: Option<glow::Framebuffer>,
    pub frame_bound: bool,
    pub program_bound: bool,
}

/// Observe the draw target and frame block, then take the block away as an
/// intervening loading screen can. The next particle pass must bind its own.
pub fn interrupt_frame(gl: &glow::Context, probe: bool) -> FrameBindings {
    // SAFETY: the test context is current. The draw framebuffer, current
    // program and uniform binding zero are defined on GL 3.3 and GLES 3.0.
    // Binding zero to None detaches the buffer without deleting it.
    unsafe {
        let target = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
        let frame_bound = gl.get_parameter_indexed_i32(glow::UNIFORM_BUFFER_BINDING, 0) != 0;
        let program_bound = gl.get_parameter_i32(glow::CURRENT_PROGRAM) != 0;
        gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, None);
        if probe {
            // A loading screen changes draw targets and probes a feature
            // the driver rejects. The next batch owns neither change.
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.bind_framebuffer(u32::MAX, None);
        }
        FrameBindings { target, frame_bound, program_bound }
    }
}

/// Wait for all work submitted to the current device before timing or inspecting it.
pub fn finish(gl: &glow::Context) {
    // SAFETY: synchronises the current context without accessing caller memory.
    unsafe { gl.finish() }
}

/// A surfaceless EGL context via `EGL_EXT_device_enumeration` + `EGL_EXT_platform_device`:
/// the earliest listed device that gives one (a GPU's, else Mesa's software `llvmpipe` device; under
/// `LIBGL_ALWAYS_SOFTWARE=1` Mesa offers only the software one).
#[cfg(not(target_os = "macos"))]
pub fn headless() -> Result<Headless, String> {
    headless_with(&[false, true])
}

/// As [`headless`], with one kind of context and no other: desktop OpenGL 3.3 (`true`), or
/// OpenGL ES 3.0 (`false`), which is what the game's own window asks a driver for unless it is
/// started with `--desktop-gl`. A driver compiles the same shader with a different compiler for
/// each, so the shader probe asks for both.
#[cfg(not(target_os = "macos"))]
pub fn headless_of(desktop: bool) -> Result<Headless, String> {
    headless_with(&[desktop])
}

/// The first of `apis` (desktop OpenGL 3.3 for `true`, OpenGL ES 3.0 for `false`) a device gives.
#[cfg(not(target_os = "macos"))]
fn headless_with(apis: &[bool]) -> Result<Headless, String> {
    let mut last = String::from("no EGL device");
    for device in glutin::api::egl::device::Device::query_devices().map_err(|e| e.to_string())? {
        let made = (|| {
            let display = unsafe { glutin::api::egl::display::Display::with_device(&device, None) }
                .map_err(|e| e.to_string())?;
            let template = ConfigTemplateBuilder::new()
                .with_surface_type(ConfigSurfaceTypes::empty())
                .build();
            let config = unsafe { display.find_configs(template) }
                .map_err(|e| e.to_string())?
                .next()
                .ok_or("no EGL config")?;
            let mut made = Err(String::from("no kind of context asked for"));
            for &desktop in apis {
                let api = if desktop {
                    ContextApi::OpenGl(Some(Version::new(3, 3)))
                } else {
                    ContextApi::Gles(Some(Version::new(3, 0)))
                };
                let attrs = ContextAttributesBuilder::new().with_context_api(api).build(None);
                made = unsafe { display.create_context(&config, &attrs) }.map_err(|e| e.to_string());
                if made.is_ok() {
                    break;
                }
            }
            let not_current = made?;
            let context = not_current
                .make_current_surfaceless()
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((display, context))
        })();
        match made {
            Ok((display, context)) => {
                let context = std::rc::Rc::new(glutin::context::PossiblyCurrentContext::Egl(context));
                crate::scene::set_particle_loading_context(&context);
                return Ok(Headless {
                    kind: "egl-surfaceless",
                    symbol: Box::new(move |name| {
                        // The context lives as long as the lookup that needs it.
                        let _ = &context;
                        display.get_proc_address(&CString::new(name).unwrap()).cast()
                    }),
                });
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// macOS has no EGL of its own: an offscreen context of the system's OpenGL, the 4.1 core
/// profile the game's window gets there.
#[cfg(target_os = "macos")]
pub fn headless() -> Result<Headless, String> {
    #[link(name = "OpenGL", kind = "framework")]
    extern "C" {
        fn CGLChoosePixelFormat(attributes: *const i32, format: *mut *mut c_void, count: *mut i32) -> i32;
        fn CGLCreateContext(format: *mut c_void, share: *mut c_void, context: *mut *mut c_void) -> i32;
        fn CGLDestroyPixelFormat(format: *mut c_void) -> i32;
        fn CGLSetCurrentContext(context: *mut c_void) -> i32;
    }
    // kCGLPFAOpenGLProfile = kCGLOGLPVersion_GL4_Core, kCGLPFAAccelerated, kCGLPFAColorSize 24, kCGLPFADepthSize 24.
    let attributes = [99, 0x4100, 73, 8, 24, 12, 24, 0];
    let (mut format, mut count, mut context) = (std::ptr::null_mut(), 0, std::ptr::null_mut());
    // SAFETY: CGL's C signatures; the context stays current on this thread for the whole run.
    unsafe {
        if CGLChoosePixelFormat(attributes.as_ptr(), &mut format, &mut count) != 0 || format.is_null() {
            return Err("no accelerated OpenGL 4.1 pixel format (is there a desktop session?)".into());
        }
        let created = CGLCreateContext(format, std::ptr::null_mut(), &mut context);
        CGLDestroyPixelFormat(format);
        if created != 0 || CGLSetCurrentContext(context) != 0 {
            return Err("cannot create an OpenGL context".into());
        }
    }
    let library = unsafe { libloading::Library::new("/System/Library/Frameworks/OpenGL.framework/OpenGL") }
        .map_err(|e| e.to_string())?;
    Ok(Headless {
        kind: "cgl-offscreen",
        symbol: Box::new(move |name| {
            let name = CString::new(name).unwrap();
            // SAFETY: only the address is taken; glow gives each its real signature.
            unsafe { library.get::<unsafe extern "C" fn()>(name.as_bytes_with_nul()) }
                .map_or(std::ptr::null(), |symbol| *symbol as *const c_void)
        }),
    })
}
