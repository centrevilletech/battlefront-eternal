//! Screen-space particle materials share one sorted copy of the scene.
use super::{Batch, BattleContent, Bridge, Particles, Prepared, Resources, MISSION_CAPACITY};
use bfe_render::effects as draw;

pub(super) struct Material {
    pub(super) definition: usize,
    pub(super) image: usize,
    pub(super) settings: [f32; 2],
}

pub(super) fn materials(content: &BattleContent, prepared: &Prepared) -> Vec<Material> {
    let mut result = Vec::new();
    if let Some((_, library)) = content.effects.iter().find(|(n, _)| n == "battle") {
        for (definition, d) in library.descriptor["definitions"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let g = &d["geometry"];
            if g["blend"] != "refraction" {
                continue;
            }
            let Some(image) = g["texture"].as_str().and_then(|s| prepared.textures.get(s)) else {
                continue;
            };
            result.push(Material {
                definition,
                image: *image,
                settings: [
                    g["blurValue"].as_f64().unwrap_or(0.) as f32,
                    g["blurRes"].as_f64().unwrap_or(0.) as f32,
                ],
            });
        }
    }
    result
}

pub(in crate::online) struct Refraction {
    source: u32,
    sample: u32,
    texture: u32,
    // The copy's size and whether it is half-float, as the scene it copies is.
    size: ([i32; 2], bool),
    batches: Vec<u32>,
    /// Whether the scene's colour image is half-float (a 2005 battle's bloomed scene).
    pub(in crate::online) wide: bool,
    /// The window's size (the copy's cap; none known: 0).
    pub(in crate::online) window: [i32; 2],
}

// The copy of the scene takes the scene's own kind: a multisampled scene
// resolves only into a copy of the same format on OpenGL ES and stricter
// desktop drivers (otherwise the copy is never written and every blur
// particle draws what its memory held), and a bright scene keeps its values.
/// The blur particles' scene copy: the scene's size, never above the
/// window's. They read it only at a mip level about 256 pixels wide (see
/// refraction.frag), so above the window's size a supersampled scene copied
/// and mipmapped whole buys nothing over its copy at the window's size,
/// which is what the same settings copy at a render scale of 1. A scene
/// above the window's size (it has no samples there) is copied at half its
/// size instead, while that keeps at least 512 pixels: one blit then
/// averages each two by two block, as a mip level does, and the copy and
/// its levels cost a quarter of the scene's (a blur frame on Kashyyyk at
/// a render scale of 1.5 took 2.3 ms on an Apple M4 for its copy, half of
/// it in the mip levels of a 2560 pixel copy nothing reads).
pub(crate) fn copy_size(screen: [i32; 2], window: [i32; 2]) -> [i32; 2] {
    if window[0] <= 0 || window[1] <= 0 { return screen; }
    if screen[0] > window[0] || screen[1] > window[1] {
        let half = screen.map(|v| (v / 2).max(1));
        if half[0].max(half[1]) >= 512 {
            return [half[0].min(window[0]), half[1].min(window[1])];
        }
    }
    [screen[0].min(window[0]), screen[1].min(window[1])]
}

/// A CPU particle's floats in its batch (particle-cpu: position 3, colour 4,
/// shape 4 (half size, rotation, streak length, kind), two axes 3 + 3, frame 4).
const PARTICLE_FLOATS: usize = 21;
/// Whether any of `count` blur particles from `at` in the effect data can
/// reach into the view of `camera` (its projection, then its view matrix):
/// each tested as a sphere of three half sizes (the quad, its corners and
/// the blur's radial spread) plus its streak and a metre.
fn any_in_view(data: &[f32], at: usize, count: usize, camera: &[f64]) -> bool {
    let (Some(projection), Some(view)) = (camera.get(..16), camera.get(16..32)) else { return true };
    let (mut p, mut v) = ([0.; 16], [0.; 16]);
    p.copy_from_slice(projection);
    v.copy_from_slice(view);
    let frustum = bfe_render::math::Frustum::from_matrix(&bfe_render::math::mul(&p, &v));
    (0..count).any(|i| {
        let Some(row) = data.get(at + i * PARTICLE_FLOATS..at + (i + 1) * PARTICLE_FLOATS) else { return true };
        let centre = [f64::from(row[0]), f64::from(row[1]), f64::from(row[2])];
        let reach = 3. * f64::from(row[7]).abs() + f64::from(row[9]).abs() + 1.;
        !centre.iter().all(|c| c.is_finite()) || !reach.is_finite() || frustum.sphere(&centre, reach)
    })
}

fn target(size: [i32; 2], half_float: bool) -> String {
    serde_json::json!({"width":size[0],"height":size[1],"depth":1,"target":glow::TEXTURE_2D,
        "format":1023,"dataType":if half_float { 1016 } else { 1009 },"srgb":false,"renderTarget":true})
    .to_string()
}

impl Refraction {
    pub(super) fn new(
        materials: &[Material],
        particles: &mut Particles,
        textures: &[u32],
        gpu: &mut Resources,
        bridge: &mut Bridge,
    ) -> Result<Self, draw::WarmError> {
        bfe_render::effects::begin_particle_setup(&bridge.r.core.gl)?;
        let size = ([1, 1], false);
        let source = gpu.source(&target(size.0, size.1))?;
        let sample = gpu.sample(source, r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1008,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":4,"mipmaps":true,"compare":null}"#)?;
        gpu.upload(sample)?;
        let texture = bridge.r.core.add_texture(gpu.texture(sample)?);
        let spec = bfe_render::programs::spec("effects/particle-cpu")?;
        let (vertex, _) = bfe_render::programs::sources(spec);
        let vertex = refraction_vertex(&vertex)?;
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
        let program = bridge.r.core.add_program(
            bfe_render::shader::Kind::Effect,
            &vertex,
            include_str!("refraction.frag"),
            &attribs,
            &uniforms,
        )?;
        let blend = [
            1,
            glow::FUNC_ADD,
            glow::FUNC_ADD,
            glow::SRC_ALPHA,
            glow::ONE_MINUS_SRC_ALPHA,
            glow::ONE,
            glow::ONE_MINUS_SRC_ALPHA,
        ];
        // A late refusal must not publish early handles. Until every material
        // has storage the battle keeps its original batch table and offsets.
        let mut keys = Vec::new();
        let mut batches = Vec::new();
        let mut slots = Vec::with_capacity(materials.len());
        for m in materials {
            let key = (m.image, m.settings);
            let slot = if let Some((_, slot)) = keys.iter().find(|(k, _)| *k == key) {
                *slot
            } else {
                // All six instance attributes use the shared 21-float CPU particle layout.
                let handle = bridge.fx_add_batch(
                    program,
                    *textures.get(m.image).ok_or("missing refraction texture")? as i32,
                    &blend,
                    3,
                    &[4, 3, 5, 4, 6, 4, 7, 3, 8, 3, 9, 4],
                    -1,
                );
                bridge.fx_batch_interleaved(handle);
                bridge.fx_batch_sampler(handle, "sceneColor", 12, texture as i32);
                bridge.r.effects.batch_constants(
                    &bridge.r.core,
                    handle,
                    &[("blurSettings", &m.settings)],
                );
                bfe_render::effects::check_warm_errors(&bridge.r.core.gl)?;
                bridge
                    .r
                    .effects
                    .prepare_batch(&bridge.r.core, handle, MISSION_CAPACITY)?;
                let slot = particles.batches.len() + batches.len();
                batches.push(handle);
                keys.push((key, slot));
                slot
            };
            slots.push((m.definition, slot));
        }
        for &handle in &batches {
            particles.batches.push(Batch {
                target: super::BatchTarget::Effect(handle),
                analytic: false,
                at: particles.words,
                stride: 21,
                capacity: MISSION_CAPACITY,
                count: 0,
                order: 0,
            });
            particles.words += MISSION_CAPACITY * 21;
        }
        for (definition, slot) in slots {
            particles.effect_batches[definition] = Some(slot);
        }
        bridge.fx_reserve(particles.words as u32);
        Ok(Self {
            source,
            sample,
            texture,
            size,
            batches,
            wide: false,
            window: [0, 0],
        })
    }

    /// `screen` is the scene's size, `camera` the frame block (projection,
    /// then view); the window's size is `window`.
    pub(in crate::online) fn frame(
        &mut self,
        screen: [i32; 2],
        camera: &[f64],
        gpu: &mut Resources,
        bridge: &mut Bridge,
    ) {
        let (source, screen) = (screen, copy_size(screen, self.window));
        let count = bridge.r.effects.input[draw::IN_DRAWS] as usize;
        let is_blur = |row: &[f64]| {
            row[0] == draw::KIND_BATCH as f64 && self.batches.contains(&(row[1] as u32))
        };
        let rows =
            &bridge.r.effects.input[draw::DRAW_AT..draw::DRAW_AT + count * draw::DRAW_STRIDE];
        if !rows.chunks_exact(draw::DRAW_STRIDE).any(is_blur) {
            return;
        }
        // Blur particles none of which reaches into the view draw nothing:
        // the frame takes no copy for them (and they stay undrawn).
        let seen = rows.as_chunks::<{ draw::DRAW_STRIDE }>().0.iter().filter(|r| is_blur(r.as_slice()))
            .any(|r| any_in_view(&bridge.r.effects.data, r[4] as usize, r[2] as usize, camera));
        let mut ready = seen && count < draw::MAX_DRAWS && screen.iter().all(|&n| n > 0);
        let wanted = (screen, self.wide);
        if ready && self.size != wanted {
            ready = gpu
                .source_desc(self.source, &target(wanted.0, wanted.1))
                .and_then(|_| gpu.upload(self.sample))
                .and_then(|_| gpu.texture(self.sample))
                .and_then(|gl| bridge.r.replace_sample_texture(self.texture as usize, gl))
                .is_ok();
            if ready {
                self.size = wanted;
            }
        }
        for row in bridge.r.effects.input[draw::DRAW_AT..]
            .chunks_exact_mut(draw::DRAW_STRIDE)
            .take(count)
            .filter(|r| is_blur(r))
        {
            row[draw::DRAW_KEY + 1] = 10.5;
            if !ready {
                row[2] = 0.;
            }
        }
        if !ready {
            return;
        }
        let row = &mut bridge.r.effects.input[draw::DRAW_AT + count * draw::DRAW_STRIDE..]
            [..draw::DRAW_STRIDE];
        row.fill(0.);
        row[..4].copy_from_slice(&[
            draw::KIND_COPY as f64,
            self.texture as f64,
            screen[0] as f64,
            screen[1] as f64,
        ]);
        if source != screen {
            row[5] = source[0] as f64 * 65536. + source[1] as f64;
        }
        row[draw::DRAW_KEY + 1] = 10.49;
        row[draw::DRAW_KEY + 5] = self.texture as f64;
        bridge.r.effects.input[draw::IN_DRAWS] = (count + 1) as f64;
    }
}

// Project a radially expanded corner for blur particles, applying the game's
// particle opacity curve and 2x blur boost before the near-eye fade.
pub(super) fn refraction_vertex(vertex: &str) -> Result<String, String> {
    let vertex = super::swbf2_near_fade_vertex(vertex)?;
    let replace_once = |src: String, anchor: &str, body: &str| -> Result<String, String> {
        if src.matches(anchor).count() != 1 {
            return Err(format!("refraction vertex shader missing anchor: {anchor}"));
        }
        Ok(src.replacen(anchor, body, 1))
    };
    let vertex = replace_once(
        vertex,
        "  out vec4 vColor;",
        "  uniform vec2 blurSettings;\n  out vec4 vColor;\n  out vec4 vRefractClip;",
    )?;
    let vertex = replace_once(
        vertex,
        "    vSoftDistance = 0.0;\n    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
        "    vSoftDistance = 0.0;\n    vRefractClip = vec4(2.0, 2.0, 2.0, 1.0);\n    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
    )?;
    let vertex = replace_once(
        vertex,
        "    vColor = iColor;",
        "    float blurRaw = clamp(iColor.a, 0.0, 1.0);
         float blurInv = 1.0 - blurRaw;
         float blurAlpha = min((((1.0 - blurInv * blurInv) + blurRaw) * 0.5) * 2.0, 1.0);
         vColor = vec4(iColor.rgb, blurAlpha);",
    )?;
    let vertex = replace_once(
        vertex,
        "    vec4 mv = vec4(0.0, 0.0, 0.0, 1.0);",
        "    vec4 mv = vec4(0.0, 0.0, 0.0, 1.0);\n    vec2 refractShift = vec2(0.0);",
    )?;
    let vertex = replace_once(
        vertex,
        "      mv.xy += vec2(c * corner.x - s * corner.y, s * corner.x + c * corner.y) * size;",
        "      vec2 offset = vec2(c * corner.x - s * corner.y, s * corner.x + c * corner.y);
         mv.xy += offset * size;
         refractShift = offset * (2.0 * blurSettings.x);",
    )?;
    let vertex = replace_once(
        vertex,
        "      vSoftDistance = 0.0;\n      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
        "      vSoftDistance = 0.0;\n      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);\n      vRefractClip = gl_Position;",
    )?;
    let vertex = replace_once(
        vertex,
        "      gl_Position = projectionMatrix * mv;",
        "      vRefractClip = projectionMatrix * vec4(mv.xy + refractShift, mv.zw);
      gl_Position = projectionMatrix * mv;",
    )?;
    replace_once(
        vertex,
        "      if (gl_Position == vec4(0.0)) {\n        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);\n      }",
        "      if (gl_Position == vec4(0.0)) {\n        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);\n        vRefractClip = gl_Position;\n      }",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blur_alpha(raw: f32) -> f32 {
        let a = raw.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        ((((1.0 - inv * inv) + a) * 0.5) * 2.0).min(1.0)
    }

    fn copy_lod(width: f32, height: f32, min_lod: f32) -> f32 {
        let copy = (width.max(height) / 256.0).max(1.0).log2().max(0.0);
        copy.max(min_lod.max(0.0))
    }

    #[test]
    fn the_blur_copy_stops_at_the_windows_size() {
        // Above the window's size, half the scene (whole two by two blocks).
        assert_eq!(copy_size([3840, 2108], [2560, 1405]), [1920, 1054]);
        assert_eq!(copy_size([6400, 3512], [2560, 1405]), [2560, 1405]);
        assert_eq!(copy_size([1280, 720], [800, 450]), [640, 360]);
        // A half under 512 pixels would be read below the blur's own level.
        assert_eq!(copy_size([960, 540], [640, 360]), [640, 360]);
        assert_eq!(copy_size([2560, 1405], [2560, 1405]), [2560, 1405]);
        assert_eq!(copy_size([1280, 703], [2560, 1405]), [1280, 703]);
        assert_eq!(copy_size([1280, 703], [0, 0]), [1280, 703]);
    }

    // A multisampled scene resolves only into a copy of its own format on OpenGL ES:
    // the copy of a half-float scene is half-float, of an 8-bit scene 8-bit.
    #[test]
    fn the_blur_copy_takes_the_format_of_the_scene_it_copies() {
        let kind = |half_float: bool| serde_json::from_str::<serde_json::Value>(&target([7, 5], half_float)).unwrap();
        let (wide, plain) = (kind(true), kind(false));
        assert_eq!((wide["dataType"].as_f64(), wide["format"].as_f64()), (Some(1016.), Some(1023.)));
        assert_eq!((plain["dataType"].as_f64(), plain["format"].as_f64()), (Some(1009.), Some(1023.)));
        assert_eq!((wide["width"].as_f64(), wide["height"].as_f64(), wide["renderTarget"].as_bool()), (Some(7.), Some(5.), Some(true)));
    }

    #[test]
    fn refraction_shaders_rewrite_and_project_radially_displaced_corners() {
        let spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
        let (base_vertex, _) = bfe_render::programs::sources(spec);
        let vertex = refraction_vertex(&base_vertex).unwrap();
        let fragment = include_str!("refraction.frag");
        assert!(vertex.contains("uniform vec2 blurSettings;"));
        assert!(vertex.contains("out vec4 vRefractClip;"));
        assert!(vertex.contains("refractShift = offset * (2.0 * blurSettings.x);"));
        assert!(vertex.contains("vRefractClip = vec4(2.0, 2.0, 2.0, 1.0);"));
        assert!(!vertex.contains("return;"), "refraction vertex shader must not early-return before writing varyings");
        assert!(fragment.contains("textureLod(sceneColor, uv, lod).rgb * vColor.rgb"));
        assert!(fragment.contains("float alpha = mask.a * vColor.a;"));
        let vs = bfe_render::shader::rewrite_lamps(
            &vertex,
            bfe_render::shader::Stage::Vertex,
            bfe_render::shader::Kind::Effect,
            false,
        )
        .unwrap();
        let fs = bfe_render::shader::rewrite_lamps(
            fragment,
            bfe_render::shader::Stage::Fragment,
            bfe_render::shader::Kind::Effect,
            false,
        )
        .unwrap();
        let _ = bfe_render::shader::to_desktop_glsl(&vs, false);
        let _ = bfe_render::shader::to_desktop_glsl(&fs, false);
        assert_eq!(blur_alpha(0.0), 0.0);
        assert!((blur_alpha(0.25) - 0.6875).abs() < 1e-6);
        assert_eq!(blur_alpha(0.5), 1.0);
        assert_eq!(copy_lod(128.0, 128.0, 0.0), 0.0);
        assert!((copy_lod(1024.0, 512.0, 1.0) - 2.0).abs() < 1e-6);
        assert!((copy_lod(512.0, 512.0, 3.0) - 3.0).abs() < 1e-6);
    }
}
