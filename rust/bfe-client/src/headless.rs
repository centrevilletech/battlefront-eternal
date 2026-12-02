//! A graphics context with no window and no display: used by the renderer smoke and by the
//! launcher icon bake, which must never show anything on the player's screen.

use std::ffi::CString;

#[cfg(not(target_os = "macos"))]
use glutin::{
    config::{ConfigSurfaceTypes, ConfigTemplateBuilder},
    context::{ContextApi, ContextAttributesBuilder, Version},
    prelude::*,
};

/// The windowless context of a run, current on this thread until dropped, and its symbol lookup.
pub struct Headless {
    pub kind: &'static str,
    pub symbol: Box<dyn Fn(&str) -> *const std::ffi::c_void>,
}

impl Headless {
    /// A `glow` handle on this context.
    pub fn gl(&self) -> glow::Context {
        unsafe { glow::Context::from_loader_function(|name| (self.symbol)(name)) }
    }
}

/// A surfaceless EGL context via `EGL_EXT_device_enumeration` + `EGL_EXT_platform_device`:
/// the earliest listed device that gives one (a GPU's, else Mesa's software `llvmpipe` device; under
/// `LIBGL_ALWAYS_SOFTWARE=1` Mesa offers only the software one).
#[cfg(not(target_os = "macos"))]
pub fn headless() -> Result<Headless, String> {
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
            let gles_attrs = ContextAttributesBuilder::new()
                .with_context_api(ContextApi::Gles(Some(Version::new(3, 0))))
                .build(None);
            let gl_core_attrs = ContextAttributesBuilder::new()
                .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
                .build(None);
            let not_current = unsafe {
                display
                    .create_context(&config, &gles_attrs)
                    .or_else(|_| display.create_context(&config, &gl_core_attrs))
                    .map_err(|e| e.to_string())?
            };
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
    use std::ffi::c_void;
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
