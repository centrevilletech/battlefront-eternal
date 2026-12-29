//! Headless OpenGL pixel verification for the refraction opacity curve and
//! near-eye billboard fade shaders, routed through the safe `Bridge` and
//! `GpuResources` particle draw pipeline.
use crate::{
    headless::{gl_error, interrupt_frame},
    render_bridge::Bridge,
    resources::{Ranges, Resources},
};
use bfe_render::{
    cameras::layout::shader_frame as F,
    effects as render,
    transparent::{draw_segment, Item, Source, View},
};
use glow::HasContext;
use glutin::{
    api::egl::{
        context::PossiblyCurrentContext,
        device::Device,
        display::Display,
        surface::Surface,
    },
    config::{ConfigSurfaceTypes, ConfigTemplateBuilder},
    context::{ContextApi, ContextAttributesBuilder, Version},
    prelude::*,
    surface::{PbufferSurface, SurfaceAttributesBuilder},
};
use serde_json::json;
use std::{num::NonZeroU32, sync::Mutex};

static GL_LOCK: Mutex<()> = Mutex::new(());

const SIZE: i32 = 64;
const NO_BLEND: [u32; 7] = [
    0,
    glow::FUNC_ADD,
    glow::FUNC_ADD,
    glow::ONE,
    glow::ZERO,
    glow::ONE,
    glow::ZERO,
];

type Context = (glow::Context, glow::Context, glow::Context, glow::Context, Option<Surface<PbufferSurface>>, PossiblyCurrentContext);

struct HeadlessRender {
    bridge: Bridge,
    gpu: Resources,
    target_tex: u32,
    loading: glow::Context,
    _surface: Option<Surface<PbufferSurface>>,
    _context: PossiblyCurrentContext,
}

impl HeadlessRender {
    /// A headless context, or `None` (with one line saying why) on a machine that cannot make
    /// one, so a test run there is a skip. Everything after the context exists is a real check:
    /// a failure to set up the draw target or the shaders panics.
    fn open_or_skip(test_name: &str) -> Option<Self> {
        Self::open_api_or_skip(
            test_name,
            &[ContextApi::OpenGl(Some(Version::new(3, 3))), ContextApi::Gles(Some(Version::new(3, 0)))],
        )
    }

    /// The same, with the kinds of context to try: the first of them this machine offers.
    fn open_api_or_skip(test_name: &str, apis: &[ContextApi]) -> Option<Self> {
        match Self::open_context(apis) {
            Ok((gl_core, gl_ranges, gl_gpu, loading, surface, context)) => Some(
                Self::init(gl_core, gl_ranges, gl_gpu, loading, surface, context)
                    .unwrap_or_else(|e| panic!("{test_name}: draw target setup failed: {e}")),
            ),
            Err(err) => {
                say_skipped(test_name, &format!("no headless EGL context ({apis:?}) can be created here ({err})"));
                None
            }
        }
    }

    fn open_context(apis: &[ContextApi]) -> Result<Context, String> {
        let devices = Device::query_devices().map_err(|e| format!("egl devices: {e}"))?;
        let mut last_err = String::from("no usable EGL device found");
        for device in devices {
            // Upstream glutin EGL context creation and glow proc-address loading
            // require FFI blocks with no safe headless opener in the workspace.
            let opened: Result<Context, String> = unsafe {
                let display = match Display::with_device(&device, None) {
                    Ok(d) => d,
                    Err(e) => {
                        last_err = format!("egl display: {e}");
                        continue;
                    }
                };
                let mut found = Err(last_err.clone());
                'configs: for surface_type in [ConfigSurfaceTypes::empty(), ConfigSurfaceTypes::PBUFFER] {
                    let template = ConfigTemplateBuilder::new()
                        .with_surface_type(surface_type)
                        .build();
                    let Some(config) = display.find_configs(template).ok().and_then(|mut it| it.next()) else {
                        continue;
                    };
                    for &api in apis {
                        let attrs = ContextAttributesBuilder::new()
                            .with_context_api(api)
                            .build(None);
                        let Ok(not_current) = display.create_context(&config, &attrs) else {
                            continue;
                        };
                        let current = if surface_type.is_empty() {
                            not_current
                                .make_current_surfaceless()
                                .map(|ctx| (ctx, None))
                                .map_err(|e| e.to_string())
                        } else {
                            let pbuf_attrs = SurfaceAttributesBuilder::<PbufferSurface>::new()
                                .build(NonZeroU32::new(1).unwrap(), NonZeroU32::new(1).unwrap());
                            display
                                .create_pbuffer_surface(&config, &pbuf_attrs)
                                .map_err(|e| e.to_string())
                                .and_then(|surf| {
                                    not_current
                                        .make_current(&surf)
                                        .map(|ctx| (ctx, Some(surf)))
                                        .map_err(|e| e.to_string())
                                })
                        };
                        match current {
                            Ok((context, surface)) => {
                                let make_gl = || {
                                    glow::Context::from_loader_function_cstr(|name| {
                                        display.get_proc_address(name)
                                    })
                                };
                                found = Ok((make_gl(), make_gl(), make_gl(), make_gl(), surface, context));
                                break 'configs;
                            }
                            Err(e) => found = Err(e),
                        }
                    }
                }
                found
            };
            match opened {
                Ok(opened) => return Ok(opened),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn init(
        gl_core: glow::Context,
        gl_ranges: glow::Context,
        gl_gpu: glow::Context,
        loading: glow::Context,
        surface: Option<Surface<PbufferSurface>>,
        context: PossiblyCurrentContext,
    ) -> Result<Self, String> {
        let mut bridge = Bridge::new(gl_core, Ranges::new(gl_ranges));
        let mut gpu = Resources::new(gl_gpu);
        gpu.ask_driver();

        // 90 deg FOV, aspect 1.0, near 0.1, far 100.0; identity view, eye at origin.
        let near = 0.1_f64;
        let far = 100.0_f64;
        let proj = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, -(far + near) / (far - near), -1.0,
            0.0, 0.0, -(2.0 * far * near) / (far - near), 0.0,
        ];
        let view = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        bridge.r.core.input[F::PROJECTION..F::PROJECTION + 16].copy_from_slice(&proj);
        bridge.r.core.input[F::VIEW..F::VIEW + 16].copy_from_slice(&view);
        bridge.r.core.input[F::EYE..F::EYE + 3].copy_from_slice(&[0.0, 0.0, 0.0]);
        let fade_at = bfe_render::shader::FRAME_OFFSETS[18];
        bridge.r.core.input[fade_at..fade_at + 6].copy_from_slice(&[
            500.0,
            1000.0,
            SIZE as f64,
            SIZE as f64,
            500.0,
            1000.0,
        ]);
        bridge.r.core.upload_frame(0);

        let src = gpu.source(
            &json!({
                "width": SIZE,
                "height": SIZE,
                "depth": 1,
                "target": glow::TEXTURE_2D,
                "format": 1023,
                "dataType": 1009,
                "srgb": false,
                "renderTarget": true
            })
            .to_string(),
        )?;
        let smp = gpu.sample(
            src,
            r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":4,"mipmaps":false,"compare":null}"#,
        )?;
        gpu.upload(smp)?;
        let target_tex = bridge.r.core.add_texture(gpu.texture(smp)?);

        Ok(Self {
            bridge,
            gpu,
            target_tex,
            loading,
            _surface: surface,
            _context: context,
        })
    }

    /// A square colour image to draw a test frame into.
    fn add_target(&mut self, size: i32) -> Result<u32, String> {
        let src = self.gpu.source(
            &json!({
                "width": size,
                "height": size,
                "depth": 1,
                "target": glow::TEXTURE_2D,
                "format": 1023,
                "dataType": 1009,
                "srgb": false,
                "renderTarget": true
            })
            .to_string(),
        )?;
        let smp = self.gpu.sample(
            src,
            r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":4,"mipmaps":false,"compare":null}"#,
        )?;
        self.gpu.upload(smp)?;
        Ok(self.bridge.r.core.add_texture(self.gpu.texture(smp)?))
    }

    fn add_rgba8_texture(
        &mut self,
        width: i32,
        height: i32,
        pixels: &[u8],
        mipmaps: bool,
    ) -> Result<u32, String> {
        let src = self.gpu.source(
            &json!({
                "width": width,
                "height": height,
                "depth": 1,
                "target": glow::TEXTURE_2D,
                "format": 1023,
                "dataType": 1009,
                "srgb": false
            })
            .to_string(),
        )?;
        self.gpu.source_pixels(src, pixels)?;
        let min_filter = if mipmaps { 1008 } else { 1006 };
        let smp = self.gpu.sample(
            src,
            &json!({
                "wrapS": 1001,
                "wrapT": 1001,
                "wrapR": 1001,
                "min": min_filter,
                "mag": 1006,
                "anisotropy": 1,
                "flip": false,
                "premultiply": false,
                "alignment": 4,
                "mipmaps": mipmaps,
                "compare": null
            })
            .to_string(),
        )?;
        self.gpu.upload(smp)?;
        Ok(self.bridge.r.core.add_texture(self.gpu.texture(smp)?))
    }

    fn add_rgba32f_texture(&mut self, width: i32, height: i32, data: &[f32]) -> Result<u32, String> {
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let src = self.gpu.source(
            &json!({
                "width": width,
                "height": height,
                "depth": 1,
                "target": glow::TEXTURE_2D,
                "format": 1023,
                "dataType": 1015,
                "srgb": false
            })
            .to_string(),
        )?;
        self.gpu.source_pixels(src, &bytes)?;
        let smp = self.gpu.sample(
            src,
            r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#,
        )?;
        self.gpu.upload(smp)?;
        Ok(self.bridge.r.core.add_texture(self.gpu.texture(smp)?))
    }

    fn draw_and_read(&mut self, batch: u32, at: usize, row: &[f32]) -> Vec<u8> {
        self.bridge.r.effects.data[at..at + row.len()].copy_from_slice(row);
        self.bridge.r.effects.draw_into(
            &mut self.bridge.r.core,
            batch as usize,
            self.target_tex,
            SIZE,
            SIZE,
            1,
            at,
            1,
        );
        read_rgba(&self.bridge.r.core.gl)
    }
}

// Written to the process's own stderr: the test harness hides what a passing
// test prints with `eprintln!`, and a skipped run must show in the log.
fn say_skipped(test_name: &str, why: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "skipping {test_name}: {why}");
}

fn read_rgba(gl: &glow::Context) -> Vec<u8> {
    read_square(gl, SIZE)
}

// The bound framebuffer's lower left `size` by `size` pixels.
fn read_square(gl: &glow::Context, size: i32) -> Vec<u8> {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    // Upstream glow::HasContext::read_pixels is an FFI call; Scene::pixels requires a full battle scene.
    unsafe {
        gl.read_pixels(
            0,
            0,
            size,
            size,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
    }
    pixels
}

fn pixel_at(pixels: &[u8], x: i32, y: i32) -> [u8; 4] {
    let idx = ((y * SIZE + x) * 4) as usize;
    [pixels[idx], pixels[idx + 1], pixels[idx + 2], pixels[idx + 3]]
}

fn attr_loc(spec: &bfe_render::programs::Spec, name: &str) -> u32 {
    spec.attributes
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("missing attribute {name}"))
        .1
}

fn cpu_row(pos: [f32; 3], color: [f32; 4], size: f32, shape: f32) -> [f32; 21] {
    [
        pos[0], pos[1], pos[2],
        color[0], color[1], color[2], color[3],
        size, 0.0, size, shape,
        1.0, 0.0, 0.0,
        0.0, 1.0, 0.0,
        0.0, 0.0, 1.0, 1.0,
    ]
}

fn assert_near_u8(actual: u8, expected: u8, tol: u8, label: &str) {
    assert!(
        actual.abs_diff(expected) <= tol,
        "{label}: expected {expected} +/- {tol}, got {actual}"
    );
}

#[test]
fn refraction_shader_renders_opacity_curve_blur_shift_and_near_fade() {
    let _guard = GL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut ctx) = HeadlessRender::open_or_skip("refraction_shader_renders_opacity_curve_blur_shift_and_near_fade") else {
        return;
    };
    let spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
    let (base_vertex, _) = bfe_render::programs::sources(spec);
    let vertex = super::refraction::refraction_vertex(&base_vertex).unwrap();
    let attribs: Vec<_> = spec
        .attributes
        .iter()
        .map(|(name, slot)| ((*name).to_owned(), *slot))
        .collect();
    let uniforms = [
        "modelViewMatrix",
        "projectionMatrix",
        "map",
        "sceneColor",
        "blurSettings",
    ]
    .map(str::to_owned);
    let program = ctx
        .bridge
        .r
        .core
        .add_program(
            bfe_render::shader::Kind::Effect,
            &vertex,
            include_str!("refraction.frag"),
            &attribs,
            &uniforms,
        )
        .unwrap();

    let white_map = ctx.add_rgba8_texture(1, 1, &[255, 255, 255, 255], false).unwrap();
    let mut grad = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for _y in 0..SIZE {
        for x in 0..SIZE {
            let r = ((x * 255) / (SIZE - 1)) as u8;
            let g = (255 - r) as u8;
            grad.extend_from_slice(&[r, g, 200, 255]);
        }
    }
    let scene_tex = ctx.add_rgba8_texture(SIZE, SIZE, &grad, true).unwrap();

    let fields = [
        attr_loc(spec, "iPosition"), 3,
        attr_loc(spec, "iColor"), 4,
        attr_loc(spec, "iShape"), 4,
        attr_loc(spec, "iAxis"), 3,
        attr_loc(spec, "iAxis2"), 3,
        attr_loc(spec, "iFrame"), 4,
    ];
    let corner = attr_loc(spec, "corner");
    let make_batch = |ctx: &mut HeadlessRender, blur: [f32; 2]| -> u32 {
        let handle = ctx.bridge.fx_add_batch(program, white_map as i32, &NO_BLEND, corner, &fields, -1);
        ctx.bridge.fx_batch_interleaved(handle);
        ctx.bridge.fx_batch_side(handle, 2);
        ctx.bridge.fx_batch_depth(handle, 0, glow::ALWAYS);
        ctx.bridge.fx_batch_sampler(handle, "sceneColor", 12, scene_tex as i32);
        ctx.bridge
            .r
            .effects
            .batch_constants(&ctx.bridge.r.core, handle, &[("blurSettings", &blur)]);
        ctx.bridge.r.effects.prepare_batch(&ctx.bridge.r.core, handle, 1).unwrap();
        handle
    };
    let batch_plain = make_batch(&mut ctx, [0.0, 0.0]);
    let batch_blur = make_batch(&mut ctx, [2.0, 0.0]);
    ctx.bridge.fx_reserve(64);

    // Keep z = -10.0, size = 4.0 so nearDepth (9.0) >= nearSpan (8.0) and near-eye fade is 1.0.
    // The quad spans NDC [-0.4, 0.4] (pixels 20..44).
    // 1. Curved opacity + 2x blur boost: raw 0.25 -> 0.6875 (175), raw 0.10 -> 0.29 (74), raw 0.60 -> 1.0 (255).
    let px_q = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -10.0], [1.0, 1.0, 1.0, 0.25], 4.0, 0.0));
    assert_near_u8(pixel_at(&px_q, 32, 32)[3], 175, 2, "refraction alpha at raw=0.25");

    let px_low = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -10.0], [1.0, 1.0, 1.0, 0.10], 4.0, 0.0));
    assert_near_u8(pixel_at(&px_low, 32, 32)[3], 74, 2, "refraction alpha at raw=0.10");

    let px_hi = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -10.0], [1.0, 1.0, 1.0, 0.60], 4.0, 0.0));
    assert_eq!(pixel_at(&px_hi, 32, 32)[3], 255, "refraction alpha clamps to 1.0 at raw=0.60");

    // RGB tint multiplies sceneColor.rgb.
    let px_tint = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -10.0], [0.5, 1.0, 0.25, 0.50], 4.0, 0.0));
    let untinted = pixel_at(&px_hi, 32, 32);
    let tinted = pixel_at(&px_tint, 32, 32);
    assert_near_u8(tinted[0], untinted[0] / 2, 3, "refraction red tint");
    assert_near_u8(tinted[1], untinted[1], 3, "refraction green tint");
    assert_near_u8(tinted[2], untinted[2] / 4, 3, "refraction blue tint");

    // 2. Radial BlurValue UV displacement pushes edge samples outward along the horizontal gradient.
    // At z=-10, size=4, 90 deg FOV, blurValue=2.0 adds refractShift = offset * (2.0 * 2.0) = offset * 4.0,
    // doubling the corner's NDC offset and shifting x=22 from r~89 to r~50 and x=42 from r~170 to r~212.
    let no_blur_left = pixel_at(&px_hi, 22, 32)[0];
    let no_blur_right = pixel_at(&px_hi, 42, 32)[0];
    let px_blur = ctx.draw_and_read(batch_blur, 0, &cpu_row([0.0, 0.0, -10.0], [1.0, 1.0, 1.0, 0.60], 4.0, 0.0));
    let blur_left = pixel_at(&px_blur, 22, 32)[0];
    let blur_right = pixel_at(&px_blur, 42, 32)[0];
    assert_near_u8(no_blur_left, 89, 2, "unblurred refraction left sample");
    assert_near_u8(no_blur_right, 170, 2, "unblurred refraction right sample");
    assert_near_u8(blur_left, 50, 3, "radial blur left shift at blurValue=2.0");
    assert_near_u8(blur_right, 212, 3, "radial blur right shift at blurValue=2.0");

    // 3. Near-eye cull (<= 1 m) and linear fade across 2 * size inside refraction_vertex.
    let px_cull = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -0.8], [1.0, 1.0, 1.0, 0.50], 2.0, 0.0));
    assert_eq!(pixel_at(&px_cull, 32, 32), [0, 0, 0, 0], "refraction sprite at 0.8 m must cull");

    let px_plane = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -1.0], [1.0, 1.0, 1.0, 0.50], 2.0, 0.0));
    assert_eq!(pixel_at(&px_plane, 32, 32), [0, 0, 0, 0], "refraction sprite at 1.0 m must cull");

    let px_half = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -3.0], [1.0, 1.0, 1.0, 0.50], 2.0, 0.0));
    assert_near_u8(pixel_at(&px_half, 32, 32)[3], 128, 2, "refraction near-fade at 3.0 m (size=2.0)");

    let px_full = ctx.draw_and_read(batch_plain, 0, &cpu_row([0.0, 0.0, -6.0], [1.0, 1.0, 1.0, 0.50], 2.0, 0.0));
    assert_eq!(pixel_at(&px_full, 32, 32)[3], 255, "refraction sprite past fade span is full opacity");
}

#[test]
fn swbf2_near_fade_renders_cull_and_linear_fade_on_cpu_and_analytic_shaders() {
    let _guard = GL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut ctx) = HeadlessRender::open_or_skip("swbf2_near_fade_renders_cull_and_linear_fade_on_cpu_and_analytic_shaders") else {
        return;
    };
    let sheet = ctx.add_rgba8_texture(16, 8, &super::atlas_pixels(), false).unwrap();
    let mut tracks = [0.0f32; 64 * 4];
    tracks[8..12].copy_from_slice(&[0.05, 4., 8., -2.]);
    let tracks_tex = ctx.add_rgba32f_texture(64, 1, &tracks).unwrap();
    let owner = ctx.bridge.fx_add_owner(tracks_tex, 1.0);
    ctx.bridge.r.effects.prepare_owner(&mut ctx.bridge.r.core, owner, 1);
    ctx.bridge.fx_reserve(64);
    ctx.bridge.r.effects.input[render::IN_SOFT] = 0.0;

    // Upload the single emitter row at data[0..12] through EffectsPass's own owner uploader.
    let emitter_row: [f32; 12] = [
        0.0, 0.0, 0.0, 1.0, // origin + tint
        0.0, 0.0, 0.0, 1.0, // identity quaternion
        0.1, 1.0, 0.0, 0.0, // clock time + effectScale = 1.0
    ];
    ctx.bridge.r.effects.data[0..12].copy_from_slice(&emitter_row);
    ctx.bridge.r.effects.input[render::IN_OWNERS] = 1.0;
    ctx.bridge.r.effects.input[render::OWNER_AT..render::OWNER_AT + 4]
        .copy_from_slice(&[owner as f64, 1.0, 1.0, 0.0]);
    ctx.bridge.r.effects.input[render::IN_DRAWS] = 1.0;
    let mut items: Vec<Item> = Vec::new();
    let view = View {
        camera: ctx.bridge.r.core.camera(),
        view_projection: [0.0; 16],
    };
    Source::emit(&mut ctx.bridge.r.effects, &mut ctx.bridge.r.core, &view, 0, &mut items);

    // Part 1: effects/particle-cpu via swbf2_particle_program
    {
        let spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
        let program = super::swbf2_particle_program(&mut ctx.bridge, spec).unwrap();
        let fields = [
            attr_loc(spec, "iPosition"), 3,
            attr_loc(spec, "iColor"), 4,
            attr_loc(spec, "iShape"), 4,
            attr_loc(spec, "iAxis"), 3,
            attr_loc(spec, "iAxis2"), 3,
            attr_loc(spec, "iFrame"), 4,
        ];
        let handle = ctx.bridge.fx_add_batch(program, sheet as i32, &NO_BLEND, attr_loc(spec, "corner"), &fields, -1);
        ctx.bridge.fx_batch_interleaved(handle);
        ctx.bridge.fx_batch_side(handle, 2);
        ctx.bridge.fx_batch_depth(handle, 0, glow::ALWAYS);
        ctx.bridge.r.effects.prepare_batch(&ctx.bridge.r.core, handle, 1).unwrap();

        let px_08 = ctx.draw_and_read(handle, 16, &cpu_row([0.0, 0.0, -0.8], [1.0, 1.0, 1.0, 1.0], 2.0, 0.0));
        assert_eq!(pixel_at(&px_08, 32, 32), [0, 0, 0, 0], "cpu billboard at 0.8 m must cull");

        let px_10 = ctx.draw_and_read(handle, 16, &cpu_row([0.0, 0.0, -1.0], [1.0, 1.0, 1.0, 1.0], 2.0, 0.0));
        assert_eq!(pixel_at(&px_10, 32, 32), [0, 0, 0, 0], "cpu billboard at 1.0 m must cull");

        let px_30 = ctx.draw_and_read(handle, 16, &cpu_row([0.0, 0.0, -3.0], [1.0, 1.0, 1.0, 1.0], 2.0, 0.0));
        assert_near_u8(pixel_at(&px_30, 32, 32)[3], 128, 2, "cpu billboard near-fade at 3.0 m (size=2.0)");

        let px_50 = ctx.draw_and_read(handle, 16, &cpu_row([0.0, 0.0, -5.0], [1.0, 1.0, 1.0, 1.0], 2.0, 0.0));
        assert_eq!(pixel_at(&px_50, 32, 32)[3], 255, "cpu billboard at 5.0 m reaches full opacity");
        let sky = cpu_row([0., 0., -6000.], [1.; 4], 600., 4.);
        let world = cpu_row([0., 0., -6000.], [1.; 4], 600., 0.);
        assert_eq!(pixel_at(&ctx.draw_and_read(handle, 16, &world), 32, 32)[3], 0);
        assert_eq!(pixel_at(&ctx.draw_and_read(handle, 16, &sky), 32, 32)[3], 255);
        for i in 0..8 {
            let mut row = cpu_row([0., 0., -5.], [1.; 4], 2., 0.);
            row[17..].copy_from_slice(&[(i % 4) as f32 * 0.25, (i / 4) as f32 * 0.5, 0.25, 0.5]);
            assert_eq!(pixel_at(&ctx.draw_and_read(handle, 16, &row), 32, 32), super::atlas_color(i));
        }

        // Flat world-aligned quad (shape = 2.0) bypasses billboard near-eye cull.
        let px_flat = ctx.draw_and_read(handle, 16, &cpu_row([0.0, 0.0, -0.8], [1.0, 1.0, 1.0, 1.0], 2.0, 2.0));
        assert_eq!(pixel_at(&px_flat, 32, 32)[3], 255, "flat quad at 0.8 m must not be billboard-culled");
    }

    // Part 2: effects/particle-analytic via swbf2_particle_program
    {
        let spec = bfe_render::programs::spec("effects/particle-analytic").unwrap();
        let program = super::swbf2_particle_program(&mut ctx.bridge, spec).unwrap();
        let fields = [
            attr_loc(spec, "spawnPosition"), 3,
            attr_loc(spec, "spawnVelocity"), 3,
            attr_loc(spec, "spawnColor"), 4,
            attr_loc(spec, "spawnShape"), 4,
            attr_loc(spec, "spawnMeta"), 4,
        ];
        let handle = ctx.bridge.fx_add_batch(
            program,
            sheet as i32,
            &NO_BLEND,
            attr_loc(spec, "corner"),
            &fields,
            owner as i32,
        );
        ctx.bridge.fx_batch_interleaved(handle);
        ctx.bridge.fx_batch_side(handle, 2);
        ctx.bridge.fx_batch_depth(handle, 0, glow::ALWAYS);
        ctx.bridge.r.effects.prepare_batch(&ctx.bridge.r.core, handle, 1).unwrap();

        let analytic_row = |z: f32, size: f32| -> [f32; 18] {
            [
                0.0, 0.0, z,         // spawnPosition
                0.0, 0.0, 0.0,       // spawnVelocity
                1.0, 1.0, 1.0, 1.0,  // spawnColor
                size, 0.0, 0.0, 0.0, // spawnShape
                0.0, 1.0, 0.0, 0.0,  // spawnMeta (birth, life, emitterSlot, trackRow)
            ]
        };

        let px_08 = ctx.draw_and_read(handle, 16, &analytic_row(-0.8, 2.0));
        assert_eq!(pixel_at(&px_08, 32, 32), [0, 0, 0, 0], "analytic billboard at 0.8 m must cull");

        let px_10 = ctx.draw_and_read(handle, 16, &analytic_row(-1.0, 2.0));
        assert_eq!(pixel_at(&px_10, 32, 32), [0, 0, 0, 0], "analytic billboard at 1.0 m must cull");

        let px_30 = ctx.draw_and_read(handle, 16, &analytic_row(-3.0, 2.0));
        assert_near_u8(pixel_at(&px_30, 32, 32)[3], 128, 2, "analytic billboard near-fade at 3.0 m (size=2.0)");

        let px_50 = ctx.draw_and_read(handle, 16, &analytic_row(-5.0, 2.0));
        assert_eq!(pixel_at(&px_50, 32, 32)[3], 255, "analytic billboard at 5.0 m reaches full opacity");
        let mut sky = analytic_row(-6000., 600.);
        sky[13] = 4.;
        assert_eq!(pixel_at(&ctx.draw_and_read(handle, 16, &sky), 32, 32)[3], 255);
        for i in 0..10 {
            let mut row = analytic_row(-5., 2.);
            row[14] = emitter_row[8] - (i as f32 + 0.5) * 0.05;
            assert_eq!(pixel_at(&ctx.draw_and_read(handle, 16, &row), 32, 32), super::atlas_color(i % 8));
        }
    }
}

// The heat haze's test frame, in pixels a side: the furthest a pixel is taken from (1.2% of the
// frame's height) is three pixels of it.
const HAZE_FRAME: i32 = 256;

fn haze_pixel(pixels: &[u8], x: i32, y: i32) -> [u8; 4] {
    let at = ((y * HAZE_FRAME + x) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
}

/// The heat haze as a battle draws it (the admission's programs and images, the particle set's
/// frame preparation, the effects pass's draws in their sorted order), on each kind of context
/// the game runs on that this machine offers. A patch of hot air 10 m off stands over the middle
/// of a scene whose left half is 5 m off, in front of the air, and whose right half is far
/// behind it.
#[test]
fn heat_haze_bends_only_the_scene_behind_its_hot_air() {
    let _guard = GL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let name = "heat_haze_bends_only_the_scene_behind_its_hot_air";
    for api in [ContextApi::OpenGl(Some(Version::new(3, 3))), ContextApi::Gles(Some(Version::new(3, 0)))] {
        let Some(mut ctx) = HeadlessRender::open_api_or_skip(name, &[api]) else {
            continue;
        };
        if !super::haze::supported(&ctx.gpu) {
            say_skipped(name, &format!("{api:?} here draws into no half-float colour image, so a battle leaves the haze out"));
            continue;
        }
        eprintln!("{name}: {api:?} gave {:?}", ctx.bridge.r.core.gl.version());
        heat_haze_frames(&mut ctx, &format!("{api:?}"));
    }
}

fn heat_haze_frames(ctx: &mut HeadlessRender, label: &str) {
    const T: i32 = HAZE_FRAME;
    let (near, far) = (0.1_f64, 100.0_f64);
    // The scene: red a triangle wave across and green one upward, sixteen pixels a wave, so a
    // pixel taken from three pixels off shows plainly; blue is what stands in front of the air.
    let wave = |n: i32| (((n % 16) - 8).abs() * 255 / 8) as u8;
    // The window depth of a surface 5 m off; the right half is the far plane.
    let in_front = (far * (1.0 - near / 5.0) / (far - near)) as f32;
    let mut pattern = Vec::with_capacity((T * T * 4) as usize);
    let mut depth = Vec::with_capacity((T * T * 4) as usize);
    for y in 0..T {
        for x in 0..T {
            let left = x < T / 2;
            pattern.extend_from_slice(&[wave(x), wave(y), if left { 255 } else { 0 }, 255]);
            depth.extend_from_slice(&[if left { in_front } else { 1.0 }, 0.0, 0.0, 1.0]);
        }
    }
    let scene_map = ctx.add_rgba8_texture(T, T, &pattern, false).unwrap();
    let scene_depth = ctx.add_rgba32f_texture(T, T, &depth).unwrap();
    let white_map = ctx.add_rgba8_texture(1, 1, &[255, 255, 255, 255], false).unwrap();
    let scene = ctx.add_target(T).unwrap();

    // The scene is painted by one flat quad over the whole frame.
    let spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
    let program = super::swbf2_particle_program(&mut ctx.bridge, spec).unwrap();
    let fields = [
        attr_loc(spec, "iPosition"), 3,
        attr_loc(spec, "iColor"), 4,
        attr_loc(spec, "iShape"), 4,
        attr_loc(spec, "iAxis"), 3,
        attr_loc(spec, "iAxis2"), 3,
        attr_loc(spec, "iFrame"), 4,
    ];
    let paint = ctx.bridge.fx_add_batch(program, scene_map as i32, &NO_BLEND, attr_loc(spec, "corner"), &fields, -1);
    ctx.bridge.fx_batch_interleaved(paint);
    ctx.bridge.fx_batch_side(paint, 2);
    ctx.bridge.fx_batch_depth(paint, 0, glow::ALWAYS);
    ctx.bridge.r.effects.prepare_batch(&ctx.bridge.r.core, paint, 1).unwrap();

    // A particle set with nothing but the haze, its one material bending hard and not softening,
    // so that a bent pixel is one taken from near the frame's limit away.
    let mut particles = super::Particles {
        dome_rows: Vec::new(),
        modern: None,
        refraction: None,
        haze: None,
        batches: Vec::new(),
        trails: Vec::new(),
        sequence: 0,
        bolt_layers: Vec::new(),
        effect_batches: vec![None],
        drop_shadow: None,
        glows: Vec::new(),
        effect_glows: Vec::new(),
        flash: None,
        fields: Default::default(),
        model_at: 0,
        model_rows: Vec::new(),
        model_owners: Vec::new(),
        owner: 0,
        // The painting quad's own values come first in the effect data.
        words: 32,
        epochs: Vec::new(),
    };
    // A second distortion material can fail after the first already has
    // a GPU batch. No offsets may escape into the following haze draw.
    let masks = [0, 1].map(|image| super::refraction::Material {
        definition: 0, image, settings: [1., 0.],
    });
    let refused = super::refraction::Refraction::new(
        &masks, &mut particles, &[white_map], &mut ctx.gpu, &mut ctx.bridge,
    );
    assert!(matches!(refused, Err(render::WarmError::Unavailable(ref msg)) if msg == "missing refraction texture"));
    assert_eq!(particles.words, 32);
    assert!(particles.batches.is_empty());
    assert_eq!(particles.effect_batches, [None]);

    let hot_air = [super::haze::Material::bending(0, [1.0, 0.0])];
    let haze = super::haze::Haze::new(&hot_air, &mut particles, &[white_map], &mut ctx.gpu, &mut ctx.bridge)
        .unwrap_or_else(|e| panic!("{label}: the heat haze was not admitted: {e}"));
    particles.haze = Some(haze);
    // Soft particles off, as the setting may be: the haze reads the scene's depth whatever it says.
    ctx.bridge.r.effects.input[render::IN_SOFT..render::IN_SOFT + 6]
        .copy_from_slice(&[0.0, T as f64, T as f64, near, far, scene_depth as f64]);
    let input = &ctx.bridge.r.core.input;
    let camera: Vec<f64> = input[F::PROJECTION..F::PROJECTION + 16].iter().chain(&input[F::VIEW..F::VIEW + 16]).copied().collect();

    // One frame with the hot air at `place`: the scene as painted, then as the haze leaves it.
    let mut frame = |particles: &mut super::Particles, place: [f32; 3]| -> (Vec<u8>, Vec<u8>) {
        ctx.bridge.r.effects.data[..21].copy_from_slice(&cpu_row([0.0, 0.0, -10.0], [1.0; 4], 10.0, 2.0));
        ctx.bridge.r.effects.draw_into(&mut ctx.bridge.r.core, paint as usize, scene, T, T, 1, 0, 1);
        let before = read_square(&ctx.bridge.r.core.gl, T);
        let at = particles.batches[0].at;
        ctx.bridge.r.effects.data[at..at + 21].copy_from_slice(&cpu_row(place, [1.0; 4], 2.5, 0.0));
        particles.batches[0].count = 1;
        particles.finish(&mut ctx.bridge);
        particles.haze_frame(&camera, [T, T], &mut ctx.gpu, &mut ctx.bridge);
        // The scene's framebuffer again: fitting the haze's images to the frame may leave another bound.
        let core = &mut ctx.bridge.r.core;
        let target = core.framebuffer(Some(scene), None).unwrap();
        core.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
        let view = View { camera: core.camera(), view_projection: [0.0; 16] };
        let mut items: Vec<Item> = Vec::new();
        Source::emit(&mut ctx.bridge.r.effects, &mut ctx.bridge.r.core, &view, 0, &mut items);
        items.sort_by(|a, b| a.render_order.total_cmp(&b.render_order));
        Source::draw_run(&mut ctx.bridge.r.effects, &mut ctx.bridge.r.core, &view, &items);
        assert_eq!(ctx.bridge.r.core.fault.take(), None, "{label}");
        (before, read_square(&ctx.bridge.r.core.gl, T))
    };

    // The scene's copy plain, then half-float as a bright scene's is.
    for wide in [false, true] {
        particles.haze_scene_wide(wide);
        let (before, after) = frame(&mut particles, [0.0, 0.0, -10.0]);
        assert!(particles.haze_drawn(), "{label}: hot air in view draws no haze");
        assert_eq!(haze_pixel(&before, 20, 128)[2], 255, "{label}: the scene's left half");
        assert_eq!(haze_pixel(&before, 236, 128)[2], 0, "{label}: the scene's right half");
        // The patch is a disc 32 pixels in radius about the frame's middle.
        let (mut under, mut bent) = (0, 0);
        for y in 0..T {
            for x in 0..T {
                let (was, is) = (haze_pixel(&before, x, y), haze_pixel(&after, x, y));
                let (dx, dy) = (x as f32 + 0.5 - 128.0, y as f32 + 0.5 - 128.0);
                let off = (dx * dx + dy * dy).sqrt();
                if x < T / 2 || off > 36.0 {
                    assert_eq!(is, was, "{label}, copy half-float {wide}: pixel {x},{y} is in front of the hot air or clear of it");
                    continue;
                }
                // Nothing of what stands in front is drawn into the hot air: a pixel bent toward
                // it stays as it was, and the sampler's own filter blends in at most half a texel.
                assert!(is[2] <= 132, "{label}, copy half-float {wide}: pixel {x},{y} took the colour of what stands in front ({is:?})");
                if x >= T / 2 + 2 && off < 20.0 {
                    under += 1;
                    bent += usize::from(is[0].abs_diff(was[0]).max(is[1].abs_diff(was[1])) > 12);
                }
            }
        }
        eprintln!("{label}, copy half-float {wide}: {bent} of the {under} pixels under the hot air are bent");
        assert!(bent * 5 > under * 2, "{label}, copy half-float {wide}: {bent} of the {under} pixels under the hot air are bent");
    }

    // Hot air behind the eye: no haze that frame, and the frame is left as it was.
    let (before, after) = frame(&mut particles, [0.0, 0.0, 5.0]);
    assert!(!particles.haze_drawn(), "{label}: hot air out of view still draws haze");
    assert!(before == after, "{label}: hot air out of view changed the frame");
}

#[test]
fn smoke_covers_only_the_far_bolt_in_either_batch_order() {
    use bfe_render::effects::particle_order::{Kind, Order};
    let _guard = GL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut ctx) = HeadlessRender::open_or_skip("smoke_covers_only_the_far_bolt") else {
        return;
    };
    let white = ctx.add_rgba8_texture(1, 1, &[255; 4], false).unwrap();
    let mut make = |variant| {
        let batch = ctx.bridge.effect_batch(
            bfe_render::effect_layout::CPU as u32, variant, false, white as i32, 2, -1, &[],
        ).unwrap();
        ctx.bridge.fx_batch_interleaved(batch);
        batch
    };
    let smoke = make(0);
    let core = make(0);
    let glow = make(3);
    let enhanced = ctx.bridge.effect_batch(
        bfe_render::effect_layout::BLASTER as u32, 0, false, -1, 2, -1, &[],
    ).unwrap();
    let sniper = ctx.bridge.effect_batch(
        bfe_render::effect_layout::SNIPER_STREAKS as u32, 0, false, -1, 2, -1, &[],
    ).unwrap();
    let r = &mut ctx.bridge.r;
    r.effects.particle_order = Order::new(&[], 3);
    r.effects.particle_order.register(smoke, Kind::Sprite);
    r.effects.data[..21].copy_from_slice(&cpu_row([0., 0., -6.], [0., 0., 0., 1.], 6., 0.));
    for (at, x, z) in [(21, 2., -4.), (42, -4., -8.)] {
        r.effects.data[at..at + 21].copy_from_slice(&cpu_row([x, 0., z], [0.5, 0., 0., 1.], 1., 0.));
    }
    r.effects.input[render::IN_DRAWS] = 2.;
    r.effects.input[render::IN_SOFT..render::IN_SOFT + 6].copy_from_slice(&render::NO_SCENE_DEPTH);
    // Two heads, two tails, colours, sizes, then the shared pixel angle.
    // The two one-instance runs must still read the original plane offsets.
    r.effects.data[63..92].copy_from_slice(&[
        1.5, 0., -4., -5., 0., -8.,
        2.5, 0., -4., -3., 0., -8.,
        1., 0., 0., 1., 1., 0., 0., 1.,
        0.2, 0.4, 0., 1., 0.4, 0.8, 0., 1.,
        0.002,
    ]);
    r.effects.data[92..129].copy_from_slice(&[
        1.5, 0., -4., 2.5, 0., -4., 1., 0., 0., 2.,
        0.2, 0.4, 2., 0., 0., 0.5, 1., 0.,
        -5., 0., -8., -3., 0., -8., 1., 0., 0., 2.,
        0.4, 0.8, 2., 0., 0., 0.5, 1., 0.,
        0.002,
    ]);
    for (bolt, kind, offset, red) in [
        (core, Kind::Bolt, 21., 128), (glow, Kind::Bolt, 21., 179),
        (enhanced, Kind::Capsule, 63., 0), (sniper, Kind::Sniper, 92., 0),
    ] {
        r.effects.particle_order.register(bolt, kind);
        let mut unobscured = 0;
        for (a, b, alpha) in [(1., 2., 0.), (1., 2., 0.5), (2., 1., 0.5), (1., 2., 1.), (2., 1., 1.)] {
            r.effects.data[6] = alpha;
            r.effects.draw_into(&mut r.core, bolt as usize, ctx.target_tex, SIZE, SIZE, 0, 0, 2);
            for (i, handle, count, at, id) in [(0, smoke, 1., 0., a), (1, bolt, 2., offset, b)] {
                let row = &mut r.effects.input[render::DRAW_AT + i * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
                row.fill(0.);
                row[..6].copy_from_slice(&[render::KIND_BATCH as f64, handle as f64, count, 0., at, 2.]);
                row[render::DRAW_KEY + 1] = if handle == enhanced || handle == sniper { 11. } else { 10. };
                row[render::DRAW_KEY + 5] = id;
            }
            let view = bfe_render::transparent::view(&r.core);
            let mut list = bfe_render::transparent::List::reserved();
            Source::emit(&mut r.effects, &mut r.core, &view, 0, &mut list.items);
            let (behind, front) = r.effects.particle_order.split();
            let slots: Vec<_> = behind.iter().chain(front).filter(|r| r.draw == 1)
                .map(|r| (r.index, r.slot)).collect();
            assert_eq!(slots, [(1, 0), (0, 1)]);
            list.order(&[], 0);
            draw_segment(&mut r.core, &view, list.segment(0), &mut [&mut r.effects]);
            let pixels = read_rgba(&r.core.gl);
            let far = pixel_at(&pixels, 16, 32);
            if alpha == 0. {
                unobscured = far[0];
                assert!(unobscured > 40, "missing far bolt: {far:?}");
            } else if alpha == 0.5 {
                assert_near_u8(far[0], unobscured / 2, 2, "dimmed far bolt");
            } else {
                assert_eq!(far, [0, 0, 0, 255]);
            }
            let near = pixel_at(&pixels, 48, 32)[0];
            if bolt == enhanced || bolt == sniper {
                assert!(near > 100, "near capsule: {near}");
            } else {
                assert_near_u8(near, red, 1, "near bolt");
            }
            assert_eq!(gl_error(&r.core.gl), glow::NO_ERROR);
        }
    }
}

/// Bolts keep fading against the scene's depth when the water's reflection is drawn just before
/// them: the reflection's own textures take the unit the scene's depth is on, and on Kashyyyk
/// Docks every bolt fired over the shallows went out against its ripples wherever nothing else
/// blended was drawn in between.
#[test]
fn bolts_drawn_after_the_water_keep_the_scene_depth() {
    let _guard = GL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let name = "bolts_drawn_after_the_water_keep_the_scene_depth";
    for api in [ContextApi::OpenGl(Some(Version::new(3, 3))), ContextApi::Gles(Some(Version::new(3, 0)))] {
        let Some(mut ctx) = HeadlessRender::open_api_or_skip(name, &[api]) else {
            continue;
        };
        bolts_after_water(&mut ctx, &format!("{api:?}"));
    }
}

fn bolts_after_water(ctx: &mut HeadlessRender, label: &str) {
    use bfe_render::{effect_layout as kinds, water_resources as water};
    const WATER_AT: usize = 64;
    let white = ctx.add_rgba8_texture(1, 1, &[255, 255, 255, 255], false).unwrap();
    let ripples = ctx.add_rgba8_texture(1, 1, &[128, 128, 255, 255], false).unwrap();
    // Nothing solid in view: the depth is the far plane's.
    let scene_depth = ctx.add_rgba32f_texture(1, 1, &[1.0, 0.0, 0.0, 1.0]).unwrap();

    let enhanced = ctx.bridge.effect_batch(kinds::BLASTER as u32, 0, false, -1, 1, -1, &[]).unwrap();
    let core = ctx.bridge.effect_batch(kinds::CPU as u32, 0, false, white as i32, 1, -1, &[]).unwrap();
    let classic = ctx.bridge.effect_batch(kinds::CPU as u32, 2, false, white as i32, 1, -1, &[]).unwrap();
    // One 8 m cell of water, 2 m below the eye and 8 to 16 m off: under the bolts on the screen.
    let pool = json!({ "scale": 1, "cell": 8, "height": -2, "offset": [4, 16], "cells": [[0, 0]], "look": {} });
    let pool = ctx.bridge.water_source(&pool.to_string(), false).unwrap()[0] as u32;
    let facts = ctx.bridge.effect_water(pool, kinds::WATER_REFLECTION as u32, false, false, 0, 1).unwrap();
    let mut values: Vec<f32> = facts[4..].iter().map(|v| *v as f32).collect();
    let fields = water::fields(kinds::WATER_REFLECTION).unwrap();
    let camera: Vec<f32> = ctx.bridge.r.core.input[F::PROJECTION..F::PROJECTION + 16]
        .iter()
        .chain(&ctx.bridge.r.core.input[F::VIEW..F::VIEW + 16])
        .map(|v| *v as f32)
        .collect();
    for (field, value) in [
        ("projectionMatrix", &camera[..16]),
        ("viewMatrix", &camera[16..]),
        ("cameraRange", &[0.1, 100.0][..]),
        ("reflection", &[white as f32][..]),
        ("normalA", &[ripples as f32][..]),
        ("normalB", &[ripples as f32][..]),
    ] {
        let (at, size) = water::field(fields, field).unwrap();
        values[at..at + size].copy_from_slice(value);
    }

    let effects = &mut ctx.bridge.r.effects;
    effects.data[WATER_AT..WATER_AT + values.len()].copy_from_slice(&values);
    for (k, v) in effects.matrices[..16].iter_mut().enumerate() {
        *v = f64::from(u8::from(k % 5 == 0));
    }
    effects.input[render::IN_OWNERS] = 0.0;
    effects.input[render::IN_SOFT..render::IN_SOFT + 6]
        .copy_from_slice(&[1.0, SIZE as f64, SIZE as f64, 0.1, 100.0, scene_depth as f64]);

    // A bolt across the view 10 m off and 3 m up, as each kind's row holds it.
    let capsule = [
        -3.0, 3.0, -10.0, 3.0, 3.0, -10.0, // head, tail
        0.2, 0.4, 1.0, 1.0, // colour
        0.3, 0.8, 0.0, 1.0, // core, glow, seed, taper
        0.002, // pixelAngle
    ];
    let sprite = cpu_row([0.0, 3.0, -10.0], [0.2, 0.4, 1.0, 1.0], 2.0, 0.0);
    for (kind, bolt, row) in [("Enhanced", enhanced, &capsule[..]), ("Classic", classic, &sprite[..]), ("Core", core, &sprite[..])] {
        let mut frame = |with_water: bool| -> Vec<u8> {
            // The target bound and cleared, with nothing in it.
            ctx.bridge.r.effects.draw_into(&mut ctx.bridge.r.core, bolt as usize, ctx.target_tex, SIZE, SIZE, 0, 0, 1);
            let r = &mut ctx.bridge.r;
            r.effects.data[..row.len()].copy_from_slice(row);
            let model = [render::KIND_MODEL as f64, facts[0], 0.0, WATER_AT as f64, 0.0, 0.0];
            let batch = [render::KIND_BATCH as f64, bolt as f64, 1.0, 0.0, 0.0, 1.0];
            let draws = if with_water { vec![(model, -19.0), (batch, 11.0)] } else { vec![(batch, 11.0)] };
            for (d, (entry, order)) in draws.iter().enumerate() {
                let to = &mut r.effects.input[render::DRAW_AT + d * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
                to.fill(0.0);
                to[..6].copy_from_slice(entry);
                to[render::DRAW_KEY + 1] = *order;
            }
            r.effects.input[render::IN_DRAWS] = draws.len() as f64;
            let view = View { camera: r.core.camera(), view_projection: [0.0; 16] };
            let mut items: Vec<Item> = Vec::new();
            Source::emit(&mut r.effects, &mut r.core, &view, 0, &mut items);
            assert_eq!(items.len(), draws.len(), "{label}, {kind}");
            items.sort_by(|a, b| a.render_order.total_cmp(&b.render_order));
            draw_segment(&mut r.core, &view, &items, &mut [&mut r.effects]);
            assert_eq!(r.core.fault.take(), None, "{label}, {kind}");
            assert_eq!(gl_error(&r.core.gl), glow::NO_ERROR, "{label}, {kind}");
            read_rgba(&r.core.gl)
        };
        let alone = frame(false);
        let over_water = frame(true);
        assert!(pixel_at(&alone, 32, 41)[2] > 100, "{label}, {kind}: no bolt to lose ({:?})", pixel_at(&alone, 32, 41));
        if bolt == core {
            assert_near_u8(pixel_at(&alone, 32, 41)[0], 51, 1, "unit-gain core");
        }
        assert_eq!(pixel_at(&alone, 32, 26), [0; 4], "{label}, {kind}: the bolt is clear of the water");
        assert_ne!(pixel_at(&over_water, 32, 26), [0; 4], "{label}, {kind}: no water drawn");
        let sky = (SIZE * SIZE / 2 * 4) as usize;
        assert_eq!(pixel_at(&over_water, 32, 41), pixel_at(&alone, 32, 41), "{label}, {kind}: the bolt after the water");
        assert!(over_water[sky..] == alone[sky..], "{label}, {kind}: the water changed the bolt above it");
    }
}

/// Exercise both warm-up paths and the more severe case of an entirely
/// zeroed camera. Culled and zero-size draws must not leave visible pixels.
#[test]
fn particle_shaders_handle_zero_warmup_and_culled_paths_on_gl_and_gles() {
    let _guard = GL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let name = "particle_shaders_handle_zero_warmup_and_culled_paths_on_gl_and_gles";
    for api in [
        ContextApi::OpenGl(Some(Version::new(3, 3))),
        ContextApi::Gles(Some(Version::new(3, 0))),
    ] {
        let Some(mut ctx) = HeadlessRender::open_api_or_skip(name, &[api]) else {
            continue;
        };
        let label = format!("{api:?}");
        let white_map = ctx.add_rgba8_texture(1, 1, &[255, 255, 255, 255], false).unwrap();
        let depth_tex = ctx
            .add_rgba32f_texture(1, 1, &[1.0, 0.0, 0.0, 1.0])
            .unwrap();
        let tracks = [0.0f32; 64 * 4];
        let tracks_tex = ctx.add_rgba32f_texture(64, 1, &tracks).unwrap();
        let owner = ctx.bridge.fx_add_owner(tracks_tex, 1.0);
        ctx.bridge.r.effects.prepare_owner(&mut ctx.bridge.r.core, owner, 1);
        ctx.bridge.fx_reserve(128);
        ctx.bridge.r.effects.input[render::IN_SOFT..render::IN_SOFT + 6]
            .copy_from_slice(&[0.0, SIZE as f64, SIZE as f64, 0.1, 100.0, depth_tex as f64]);

        let cpu_spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
        let cpu_fields = [
            attr_loc(cpu_spec, "iPosition"), 3,
            attr_loc(cpu_spec, "iColor"), 4,
            attr_loc(cpu_spec, "iShape"), 4,
            attr_loc(cpu_spec, "iAxis"), 3,
            attr_loc(cpu_spec, "iAxis2"), 3,
            attr_loc(cpu_spec, "iFrame"), 4,
        ];
        let cpu_corner = attr_loc(cpu_spec, "corner");
        let make_cpu_batch = |ctx: &mut HeadlessRender, program: u32| -> u32 {
            render::begin_particle_setup(&ctx.bridge.r.core.gl).unwrap();
            let handle = ctx.bridge.fx_add_batch(
                program,
                white_map as i32,
                &NO_BLEND,
                cpu_corner,
                &cpu_fields,
                -1,
            );
            ctx.bridge.fx_batch_interleaved(handle);
            ctx.bridge.fx_batch_side(handle, 2);
            ctx.bridge.fx_batch_depth(handle, 0, glow::ALWAYS);
            render::check_warm_errors(&ctx.bridge.r.core.gl).unwrap();
            ctx.bridge.r.effects.prepare_batch(&ctx.bridge.r.core, handle, 1).unwrap();
            handle
        };

        let swbf2_cpu_prog = super::swbf2_particle_program(&mut ctx.bridge, cpu_spec).unwrap();
        // A rejected capability probe predates the first allocation. The
        // same error produced inside an operation must still be reported.
        assert_eq!(gl_error(&ctx.bridge.r.core.gl), glow::NO_ERROR);
        ctx.bridge.r.core.bind_framebuffer(u32::MAX, None);
        assert!(render::check_warm_errors(&ctx.bridge.r.core.gl).is_err());
        ctx.bridge.r.core.bind_framebuffer(u32::MAX, None);
        let swbf2_cpu_batch = make_cpu_batch(&mut ctx, swbf2_cpu_prog);
        assert_eq!(gl_error(&ctx.bridge.r.core.gl), glow::NO_ERROR);

        let bolt_prog = ctx.bridge.add_owned_program("effects/particle-bolt").unwrap();
        let bolt_batch = make_cpu_batch(&mut ctx, bolt_prog);

        let (cpu_base_vs, _) = bfe_render::programs::sources(cpu_spec);
        let cpu_attribs: Vec<_> = cpu_spec
            .attributes
            .iter()
            .map(|(n, slot)| ((*n).to_owned(), *slot))
            .collect();

        let refract_vs = super::refraction::refraction_vertex(&cpu_base_vs).unwrap();
        let refract_uniforms = [
            "modelViewMatrix",
            "projectionMatrix",
            "map",
            "sceneColor",
            "blurSettings",
        ]
        .map(str::to_owned);
        let refract_prog = ctx
            .bridge
            .r
            .core
            .add_program(
                bfe_render::shader::Kind::Effect,
                &refract_vs,
                include_str!("refraction.frag"),
                &cpu_attribs,
                &refract_uniforms,
            )
            .unwrap();
        let refract_batch = make_cpu_batch(&mut ctx, refract_prog);
        ctx.bridge.fx_batch_sampler(refract_batch, "sceneColor", 12, white_map as i32);
        ctx.bridge
            .r
            .effects
            .batch_constants(&ctx.bridge.r.core, refract_batch, &[("blurSettings", &[1.0f32, 0.0][..])]);

        let haze_vs = super::haze::haze_vertex(&cpu_base_vs).unwrap();
        let haze_uniforms = [
            "modelViewMatrix",
            "projectionMatrix",
            "map",
            "cameraRange",
            "hazeSettings",
        ]
        .map(str::to_owned);
        let haze_prog = ctx
            .bridge
            .r
            .core
            .add_program(
                bfe_render::shader::Kind::Effect,
                &haze_vs,
                include_str!("haze.frag"),
                &cpu_attribs,
                &haze_uniforms,
            )
            .unwrap();
        let haze_batch = make_cpu_batch(&mut ctx, haze_prog);
        ctx.bridge
            .r
            .effects
            .batch_constants(&ctx.bridge.r.core, haze_batch, &[("hazeSettings", &[1.0f32, 0.0][..])]);

        let analytic_spec = bfe_render::programs::spec("effects/particle-analytic").unwrap();
        let analytic_fields = [
            attr_loc(analytic_spec, "spawnPosition"), 3,
            attr_loc(analytic_spec, "spawnVelocity"), 3,
            attr_loc(analytic_spec, "spawnColor"), 4,
            attr_loc(analytic_spec, "spawnShape"), 4,
            attr_loc(analytic_spec, "spawnMeta"), 4,
        ];
        let analytic_corner = attr_loc(analytic_spec, "corner");
        let make_analytic_batch = |ctx: &mut HeadlessRender, program: u32| -> u32 {
            render::begin_particle_setup(&ctx.bridge.r.core.gl).unwrap();
            let handle = ctx.bridge.fx_add_batch(
                program,
                white_map as i32,
                &NO_BLEND,
                analytic_corner,
                &analytic_fields,
                owner as i32,
            );
            ctx.bridge.fx_batch_interleaved(handle);
            ctx.bridge.fx_batch_side(handle, 2);
            ctx.bridge.fx_batch_depth(handle, 0, glow::ALWAYS);
            render::check_warm_errors(&ctx.bridge.r.core.gl).unwrap();
            ctx.bridge.r.effects.prepare_batch(&ctx.bridge.r.core, handle, 1).unwrap();
            handle
        };
        let stock_analytic_prog = ctx.bridge.add_owned_program("effects/particle-analytic").unwrap();
        let stock_analytic_batch = make_analytic_batch(&mut ctx, stock_analytic_prog);
        let swbf2_analytic_prog = super::swbf2_particle_program(&mut ctx.bridge, analytic_spec).unwrap();
        let swbf2_analytic_batch = make_analytic_batch(&mut ctx, swbf2_analytic_prog);

        // Use the shared queue's private target and then the window queue's
        // scene target. Neither may depend on a previous view still being bound.
        let handles = [swbf2_cpu_batch, bolt_batch, refract_batch, haze_batch,
            stock_analytic_batch, swbf2_analytic_batch];
        let renderer = &mut ctx.bridge.r;
        let core = &mut renderer.core;
        let shared = renderer.effects.shared_batches(core, handles.into_iter());
        interrupt_frame(&core.gl, false);
        shared.draw(&core.gl).unwrap();
        assert!(!interrupt_frame(&core.gl, false).program_bound, "{label}: the shared queue retained a scene program");
        let id = core.framebuffer(Some(ctx.target_tex), None).unwrap();
        core.bind_framebuffer(glow::FRAMEBUFFER, Some(id));
        let target = interrupt_frame(&core.gl, false).target.unwrap();
        let saved_soft = renderer.effects.input[render::IN_SOFT..render::OWNER_AT].to_vec();
        let mut yields = 0;
        let during_load = || {
            let bindings = interrupt_frame(&ctx.loading, true);
            if (1..=handles.len()).contains(&yields) {
                assert!(bindings.frame_bound, "{label}: draw {yields} had no frame binding");
                assert_eq!(bindings.target, None, "{label}: draw {yields} leaked its target");
            }
            yields += 1;
            crate::loading_work::idle()
        };
        crate::loading_work::finish(renderer.effects.warm_particle_batches(
            core, target, handles.into_iter().map(|handle| (handle, 0)), during_load,
        )).unwrap();
        assert!(yields > handles.len(), "{label}: no fence wait");
        core.bind_framebuffer(glow::FRAMEBUFFER, Some(id));
        assert_eq!(renderer.effects.input[render::IN_SOFT..render::OWNER_AT], saved_soft);
        assert_eq!(gl_error(&core.gl), glow::NO_ERROR, "{label}");

        // 1. Degenerate input: zeroed BfeFrame UBO + zeroed instance rows + zero streak shape.
        let saved_frame = ctx.bridge.r.core.input.clone();
        ctx.bridge.r.core.input.fill(0.0);
        ctx.bridge.r.core.upload_frame(0);

        let zero_cpu = [0.0f32; 21];
        let mut zero_streak = [0.0f32; 21];
        zero_streak[10] = 1.0; // streak branch under zero modelViewMatrix/projectionMatrix
        let zero_analytic = [0.0f32; 18];

        for (tag, batch, row) in [
            ("swbf2-cpu zero", swbf2_cpu_batch, &zero_cpu[..]),
            ("swbf2-cpu streak-zero", swbf2_cpu_batch, &zero_streak[..]),
            ("bolt zero", bolt_batch, &zero_cpu[..]),
            ("bolt streak-zero", bolt_batch, &zero_streak[..]),
            ("refraction zero", refract_batch, &zero_cpu[..]),
            ("haze zero", haze_batch, &zero_cpu[..]),
            ("stock-analytic zero", stock_analytic_batch, &zero_analytic[..]),
            ("swbf2-analytic zero", swbf2_analytic_batch, &zero_analytic[..]),
        ] {
            let pixels = ctx.draw_and_read(batch, 16, row);
            assert_eq!(ctx.bridge.r.core.fault.take(), None, "{label} {tag}");
            assert!(
                render::check_warm_errors(&ctx.bridge.r.core.gl).is_ok(),
                "{label} {tag}: GL error after dummy warm-up draw"
            );
            assert!(
                pixels.iter().all(|&b| b == 0),
                "{label} {tag}: zeroed warm-up draw must produce no pixels"
            );
        }

        // 2. Real camera: culled near/small/zero-size paths produce no pixels and no GL errors,
        // while a visible sprite still draws normally.
        ctx.bridge.r.core.input.copy_from_slice(&saved_frame);
        ctx.bridge.r.core.upload_frame(0);

        let near_culled = cpu_row([0.0, 0.0, -0.5], [1.0, 1.0, 1.0, 1.0], 2.0, 0.0);
        let tiny_haze = cpu_row([0.0, 0.0, -10.0], [1.0, 1.0, 1.0, 1.0], 0.01, 0.0);
        for (tag, batch, row) in [
            ("swbf2-cpu near-culled", swbf2_cpu_batch, &near_culled[..]),
            ("refraction near-culled", refract_batch, &near_culled[..]),
            ("haze near-culled", haze_batch, &near_culled[..]),
            ("haze tiny-culled", haze_batch, &tiny_haze[..]),
            ("stock-analytic zero-size", stock_analytic_batch, &zero_analytic[..]),
            ("swbf2-analytic zero-size", swbf2_analytic_batch, &zero_analytic[..]),
        ] {
            let pixels = ctx.draw_and_read(batch, 16, row);
            assert_eq!(ctx.bridge.r.core.fault.take(), None, "{label} {tag}");
            assert!(
                render::check_warm_errors(&ctx.bridge.r.core.gl).is_ok(),
                "{label} {tag}: GL error on culled draw"
            );
            assert_eq!(pixel_at(&pixels, 32, 32), [0, 0, 0, 0], "{label} {tag}");
        }

        let visible = ctx.draw_and_read(
            swbf2_cpu_batch,
            16,
            &cpu_row([0.0, 0.0, -5.0], [1.0, 1.0, 1.0, 1.0], 2.0, 0.0),
        );
        assert_eq!(pixel_at(&visible, 32, 32), [255, 255, 255, 255], "{label}: visible draw");
    }
}
