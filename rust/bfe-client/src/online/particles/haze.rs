//! Heat haze: hot air (the Enhanced exhaust's) has no colour of its own and is
//! drawn by bending the scene behind it. Its particles add their bends into a
//! half-size field of their own; one quad then redraws the scene under the
//! field from a copy of what is drawn so far, each pixel taken from a little
//! way off. Both read the opaque scene's depth, so nothing in front of the hot
//! air bends or is drawn into it. The quad covers only the part of the screen
//! the particles reach, and a frame with none of them in view costs nothing.
use super::{Batch, BattleContent, Bridge, Particles, Prepared, Resources};
use bfe_render::effects as draw;

/// Haze particles a frame.
pub(super) const CAPACITY: usize = 1024;
/// Where the haze sits in the transparent order: after every other particle
/// (render order 10) and the game's own blur particles (10.5).
const ORDER: f64 = 10.6;
// A haze particle fades out as it shrinks on screen and is gone below the
// first of these (its radius as a share of half the screen's height), so a
// distant craft's hot air never flickers over a few pixels.
const SMALL_NONE: &str = "0.004";
const SMALL_FULL: &str = "0.013";
/// A haze particle nearer the eye than this is not drawn (the 2005 particle
/// rule the vertex stage keeps).
const NEAR: f64 = 1.;

pub(super) struct Material {
    pub(super) definition: usize,
    pub(super) image: usize,
    pub(super) settings: [f32; 2],
}

#[cfg(all(test, target_os = "linux"))]
impl Material {
    /// A battle's first definition as a haze material, for a test that draws
    /// one: the image it is drawn with, and its bend and softening.
    pub(super) fn bending(image: usize, settings: [f32; 2]) -> Self {
        Self { definition: 0, image, settings }
    }
}

/// The battle's haze particle definitions (`haze` on their geometry: the bend
/// at full strength in metres, and the softening).
pub(super) fn materials(content: &BattleContent, prepared: &Prepared) -> Vec<Material> {
    let mut result = Vec::new();
    if let Some((_, library)) = content.effects.iter().find(|(n, _)| n == "battle") {
        for (definition, d) in library.descriptor["definitions"].as_array().into_iter().flatten().enumerate() {
            let g = &d["geometry"];
            if g["blend"] != "haze" {
                continue;
            }
            let Some(image) = g["texture"].as_str().and_then(|s| prepared.textures.get(s)) else {
                continue;
            };
            let setting = |i: usize| g["haze"][i].as_f64().unwrap_or(0.) as f32;
            result.push(Material { definition, image: *image, settings: [setting(0), setting(1)] });
        }
    }
    result
}

pub(in crate::online) struct Haze {
    // The particles' batch: its place among the particle batches and its handle.
    slot: usize,
    particles: u32,
    // The quad that lays the bent scene over the frame, and where its one
    // instance sits in the effect data.
    composite: u32,
    composite_at: usize,
    // The haze field (half the frame's size) and the copy of the scene: each
    // its source, sample and registered texture, and its size now.
    field: (u32, u32, u32),
    field_size: [i32; 2],
    scene: (u32, u32, u32),
    // The copy's size and whether it is half-float, as the scene it copies is.
    scene_size: ([i32; 2], bool),
    /// Whether the scene's colour image is half-float (a bright, bloomed scene).
    pub(in crate::online) wide: bool,
    /// Whether the frame being prepared draws haze, which reads the scene's depth.
    pub(in crate::online) drawn: bool,
}

// Half-float for the field, whose bends keep their signs and add up; the copy
// of the scene takes the scene's own kind, so a multisampled scene resolves
// into it on every driver and a bright scene keeps its values.
fn target(size: [i32; 2], half_float: bool) -> String {
    serde_json::json!({"width":size[0],"height":size[1],"depth":1,"target":glow::TEXTURE_2D,
        "format":1023,"dataType":if half_float { 1016 } else { 1009 },"srgb":false,"renderTarget":true})
    .to_string()
}

/// Whether this display can draw heat haze at all. The haze field needs a
/// half-float colour target, and the driver was asked whether it draws into
/// one by making one (bfe-render's driver.rs): no version of OpenGL ES
/// promises it, 3.2 included, only its extensions do.
pub(super) fn supported(gpu: &Resources) -> bool {
    gpu.limits().half_float
}

/// Without heat haze the hot air is not drawn at all: its particles have no
/// colour to show.
pub(super) fn leave_out(materials: &[Material], particles: &mut Particles) {
    for m in materials {
        particles.effect_batches[m.definition] = None;
    }
}

fn field_size(screen: [i32; 2]) -> [i32; 2] {
    screen.map(|n| (n + 1) / 2)
}

/// The part of the screen the haze particles in `rows` (the CPU particle
/// layout: place, colour, half size and so on, 21 floats each) can reach, in
/// clip space (left, bottom, right, top), each particle a disc of its size
/// facing the eye, with `margin` round it. `camera` is the frame's projection,
/// then its view matrix. None when no particle is in view.
fn reach(rows: &[f32], camera: &[f64], margin: [f64; 2]) -> Option<[f32; 4]> {
    let (p, v) = (camera.get(..16)?, camera.get(16..32)?);
    let mut rect = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for row in rows.chunks_exact(21) {
        let (x, y, z, size) = (row[0] as f64, row[1] as f64, row[2] as f64, row[7] as f64);
        let eye: [f64; 3] = std::array::from_fn(|i| v[i] * x + v[4 + i] * y + v[8 + i] * z + v[12 + i]);
        let w = p[3] * eye[0] + p[7] * eye[1] + p[11] * eye[2] + p[15];
        if -eye[2] <= NEAR || w <= 0. || size <= 0. {
            continue;
        }
        let centre = [
            (p[0] * eye[0] + p[4] * eye[1] + p[8] * eye[2] + p[12]) / w,
            (p[1] * eye[0] + p[5] * eye[1] + p[9] * eye[2] + p[13]) / w,
        ];
        let radius = [(p[0] * size / w).abs() + margin[0], (p[5] * size / w).abs() + margin[1]];
        rect[0] = rect[0].min(centre[0] - radius[0]);
        rect[1] = rect[1].min(centre[1] - radius[1]);
        rect[2] = rect[2].max(centre[0] + radius[0]);
        rect[3] = rect[3].max(centre[1] + radius[1]);
    }
    let rect = [rect[0].max(-1.), rect[1].max(-1.), rect[2].min(1.), rect[3].min(1.)];
    (rect[0] < rect[2] && rect[1] < rect[3]).then(|| rect.map(|n| n as f32))
}

impl Haze {
    pub(super) fn new(
        materials: &[Material],
        particles: &mut Particles,
        textures: &[u32],
        gpu: &mut Resources,
        bridge: &mut Bridge,
    ) -> Result<Self, bfe_render::effects::WarmError> {
        let first = materials.first().ok_or("no haze material")?;
        bfe_render::effects::begin_particle_setup(&bridge.r.core.gl)?;
        let mut image = |sampler: &str| -> Result<(u32, u32, u32), String> {
            let source = gpu.source(&target([1, 1], true))?;
            let sample = gpu.sample(source, sampler)?;
            gpu.upload(sample)?;
            Ok((source, sample, bridge.r.core.add_texture(gpu.texture(sample)?)))
        };
        let field = image(r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":4,"mipmaps":false,"compare":null}"#)?;
        let scene = image(r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1008,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":4,"mipmaps":true,"compare":null}"#)?;
        let (particle_fragment, composite_vertex, composite_fragment) =
            (include_str!("haze.frag"), include_str!("haze_composite.vert"), include_str!("haze_composite.frag"));
        // The particles: the shared CPU particle layout, adding into the field.
        let spec = bfe_render::programs::spec("effects/particle-cpu")?;
        let (vertex, _) = bfe_render::programs::sources(spec);
        let vertex = haze_vertex(&vertex)?;
        let attribs: Vec<_> = spec.attributes.iter().map(|(name, slot)| ((*name).to_owned(), *slot)).collect();
        let uniforms = ["modelViewMatrix", "projectionMatrix", "map", "cameraRange", "hazeSettings"].map(str::to_owned);
        let program = bridge.r.core.add_program(bfe_render::shader::Kind::Effect, &vertex, particle_fragment, &attribs, &uniforms)?;
        let location = |name: &str| spec.attributes.iter().find(|(n, _)| *n == name).map(|(_, slot)| *slot).ok_or("missing particle attribute");
        let mut attributes = Vec::new();
        for (name, size) in [("iPosition", 3), ("iColor", 4), ("iShape", 4), ("iAxis", 3), ("iAxis2", 3), ("iFrame", 4)] {
            attributes.extend([location(name)?, size]);
        }
        let add = [1, glow::FUNC_ADD, glow::FUNC_ADD, glow::ONE, glow::ONE, glow::ONE, glow::ONE];
        let image = *textures.get(first.image).ok_or("missing heat haze texture")?;
        let handle = bridge.fx_add_batch(program, image as i32, &add, location("corner")?, &attributes, -1);
        bridge.fx_batch_interleaved(handle);
        // The field has no depth of its own: the particles test the scene's themselves.
        bridge.fx_batch_depth(handle, 0, glow::ALWAYS);
        bridge.r.effects.batch_constants(&bridge.r.core, handle, &[("hazeSettings", &first.settings)]);
        bfe_render::effects::check_warm_errors(&bridge.r.core.gl)?;
        bridge.r.effects.prepare_batch(&bridge.r.core, handle, CAPACITY)?;
        // The composite: one instance, the part of the screen it covers.
        let uniforms = ["hazeField", "sceneColor", "cameraRange", "hazeSettings"].map(str::to_owned);
        let program = bridge.r.core.add_program(
            bfe_render::shader::Kind::Effect,
            composite_vertex,
            composite_fragment,
            &[("corner".to_owned(), 0), ("iRect".to_owned(), 1)],
            &uniforms,
        )?;
        let over = [1, glow::FUNC_ADD, glow::FUNC_ADD, glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA];
        let composite = bridge.fx_add_batch(program, -1, &over, 0, &[1, 4], -1);
        bridge.fx_batch_interleaved(composite);
        bridge.fx_batch_depth(composite, 0, glow::ALWAYS);
        bridge.fx_batch_sampler(composite, "hazeField", 11, field.2 as i32);
        bridge.fx_batch_sampler(composite, "sceneColor", 12, scene.2 as i32);
        bridge.r.effects.batch_constants(&bridge.r.core, composite, &[("hazeSettings", &first.settings)]);
        bfe_render::effects::check_warm_errors(&bridge.r.core.gl)?;
        bridge.r.effects.prepare_batch(&bridge.r.core, composite, 1)?;
        // Only publish the field batch once both programs and buffers
        // exist. A failed optional composite leaves no unreserved draw.
        let slot = particles.batches.len();
        particles.batches.push(Batch { target: super::BatchTarget::Effect(handle), analytic: false, at: particles.words, stride: 21, capacity: CAPACITY, count: 0, order: 0 });
        particles.words += CAPACITY * 21;
        for m in materials {
            particles.effect_batches[m.definition] = Some(slot);
        }
        let composite_at = particles.words;
        particles.words += 4;
        bridge.fx_reserve(particles.words as u32);
        Ok(Self { slot, particles: handle, composite, composite_at, field, field_size: [1, 1], scene, scene_size: ([1, 1], true), wide: true, drawn: false })
    }

    // Both images at the frame's size; false when the driver refuses one.
    fn fit(&mut self, screen: [i32; 2], gpu: &mut Resources, bridge: &mut Bridge) -> bool {
        let mut fit = |image: (u32, u32, u32), size: &mut ([i32; 2], bool), wanted: ([i32; 2], bool)| {
            if *size == wanted {
                return true;
            }
            let fitted = gpu
                .source_desc(image.0, &target(wanted.0, wanted.1))
                .and_then(|_| gpu.upload(image.1))
                .and_then(|_| gpu.texture(image.1))
                .and_then(|gl| bridge.r.replace_sample_texture(image.2 as usize, gl))
                .is_ok();
            if fitted {
                *size = wanted;
            }
            fitted
        };
        let mut field = (self.field_size, true);
        let fitted = fit(self.field, &mut field, (field_size(screen), true)) && fit(self.scene, &mut self.scene_size, (screen, self.wide));
        self.field_size = field.0;
        fitted
    }
}

impl Particles {
    /// The frame's heat haze, once the frame's particles are listed: its
    /// particles go into the haze field instead of the scene, then the scene
    /// so far is copied and the composite quad lays it back, bent, over the
    /// part of the screen the particles reach. `camera` is the frame's
    /// projection, then its view matrix.
    pub(in crate::online) fn haze_frame(&mut self, camera: &[f64], screen: [i32; 2], gpu: &mut Resources, bridge: &mut Bridge) {
        let Some(haze) = &mut self.haze else { return };
        haze.drawn = false;
        let count = bridge.r.effects.input[draw::IN_DRAWS] as usize;
        let batch = &self.batches[haze.slot];
        let Some(row) = (0..count.min(draw::MAX_DRAWS)).find(|d| {
            let row = &bridge.r.effects.input[draw::DRAW_AT + d * draw::DRAW_STRIDE..][..2];
            row[0] == draw::KIND_BATCH as f64 && row[1] == haze.particles as f64
        }) else {
            return;
        };
        // Three pixels round the particles: the field is half the screen's size and read smoothly.
        let reached = (count + 2 <= draw::MAX_DRAWS && screen.iter().all(|&n| n > 0))
            .then(|| {
                let rows = &bridge.r.effects.data[batch.at..batch.at + batch.count * batch.stride];
                reach(rows, camera, [6. / screen[0] as f64, 6. / screen[1] as f64])
            })
            .flatten();
        let refused = reached.is_some() && !haze.fit(screen, gpu, bridge);
        let input = &mut bridge.r.effects.input;
        let at = draw::DRAW_AT + row * draw::DRAW_STRIDE;
        let Some(rect) = reached.filter(|_| !refused) else {
            // None in view, no room for it, or no image for it. Never into the scene: its values are bends, not colours.
            input[at + 2] = 0.;
            if refused {
                // A driver that refuses one of the haze's images refuses it on every frame: the
                // haze is left out for the rest of the battle instead of being asked for again.
                eprintln!("Heat haze is left out: the display refused its images");
                let slot = haze.slot;
                for batch in self.effect_batches.iter_mut().filter(|batch| **batch == Some(slot)) {
                    *batch = None;
                }
                self.haze = None;
            }
            return;
        };
        let packed = haze.field_size[0] as f64 * 65536. + haze.field_size[1] as f64;
        let mut put = |at: usize, values: [f64; 6], order: f64, id: u32| {
            let row = &mut input[at..at + draw::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&values);
            row[draw::DRAW_KEY + 1] = order;
            row[draw::DRAW_KEY + 5] = id as f64;
        };
        put(at, [draw::KIND_INTO as f64, haze.particles as f64, batch.count as f64, batch.at as f64, haze.field.2 as f64, packed], ORDER - 0.02, haze.particles);
        let next = draw::DRAW_AT + count * draw::DRAW_STRIDE;
        put(next, [draw::KIND_COPY as f64, haze.scene.2 as f64, screen[0] as f64, screen[1] as f64, 0., 0.], ORDER - 0.01, haze.scene.2);
        put(next + draw::DRAW_STRIDE, [draw::KIND_BATCH as f64, haze.composite as f64, 1., 0., haze.composite_at as f64, 1.], ORDER, haze.composite);
        input[draw::IN_DRAWS] = (count + 2) as f64;
        bridge.r.effects.data[haze.composite_at..haze.composite_at + 4].copy_from_slice(&rect);
        haze.drawn = true;
    }

    /// Whether the frame being prepared draws heat haze.
    pub(in crate::online) fn haze_drawn(&self) -> bool {
        self.haze.as_ref().is_some_and(|haze| haze.drawn)
    }

    /// Whether the scene's colour image is half-float, which the haze's and the
    /// blur particles' copies of it follow.
    pub(in crate::online) fn haze_scene_wide(&mut self, wide: bool) {
        if let Some(haze) = &mut self.haze {
            haze.wide = wide;
        }
        if let Some(refraction) = &mut self.refraction {
            refraction.wide = wide;
        }
    }
}

// The CPU particle's vertex stage for a haze particle: where each corner is in
// the world (the ripples are read there) and on the screen, how far a metre of
// bend reaches on the screen at the particle's depth, and the fade of a
// particle small on screen.
pub(super) fn haze_vertex(vertex: &str) -> Result<String, String> {
    let vertex = super::swbf2_near_fade_vertex(vertex)?;
    let replace_once = |src: String, anchor: &str, body: &str| -> Result<String, String> {
        if src.matches(anchor).count() != 1 {
            return Err(format!("haze vertex shader missing anchor: {anchor}"));
        }
        Ok(src.replacen(anchor, body, 1))
    };
    let vertex = replace_once(
        vertex,
        "  out vec4 vColor;",
        "  out vec4 vColor;\n  out vec2 vCorner;\n  out vec3 vWorld;\n  out vec4 vHazeClip;\n  out vec2 vHazeScale;",
    )?;
    let vertex = replace_once(
        vertex,
        "    vSoftDistance = 0.0;\n    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
        "    vSoftDistance = 0.0;\n    vCorner = vec2(0.0);\n    vWorld = vec3(0.0);\n    vHazeClip = vec4(2.0, 2.0, 2.0, 1.0);\n    vHazeScale = vec2(0.0);\n    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
    )?;
    let vertex = replace_once(vertex, "    vColor = iColor;", "    vColor = iColor;\n    vCorner = corner;")?;
    let vertex = replace_once(
        vertex,
        "      mv.xy += vec2(c * corner.x - s * corner.y, s * corner.x + c * corner.y) * size;",
        &format!(
            "      if (!bfeCulled) {{
               float hazeReach = projectionMatrix[1][1] / max(-mv.z, 0.01);
               float hazeShown = smoothstep({SMALL_NONE}, {SMALL_FULL}, size * hazeReach);
               if (!(hazeShown > 0.0)) {{
                 bfeCulled = true;
               }} else {{
                 vColor.a *= hazeShown;
                 vHazeScale = vec2(projectionMatrix[0][0], projectionMatrix[1][1]) * (0.5 / max(-mv.z, 0.01));
                 vec2 hazeOffset = vec2(c * corner.x - s * corner.y, s * corner.x + c * corner.y) * size;
                 vWorld = iPosition
                   + vec3(modelViewMatrix[0][0], modelViewMatrix[1][0], modelViewMatrix[2][0]) * hazeOffset.x
                   + vec3(modelViewMatrix[0][1], modelViewMatrix[1][1], modelViewMatrix[2][1]) * hazeOffset.y;
                 mv.xy += hazeOffset;
               }}
             }}"
        ),
    )?;
    let vertex = replace_once(
        vertex,
        "      vSoftDistance = 0.0;\n      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
        "      vSoftDistance = 0.0;\n      vCorner = vec2(0.0);\n      vWorld = vec3(0.0);\n      vHazeClip = vec4(2.0, 2.0, 2.0, 1.0);\n      vHazeScale = vec2(0.0);\n      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);",
    )?;
    let vertex = replace_once(
        vertex,
        "      gl_Position = projectionMatrix * mv;",
        "      gl_Position = projectionMatrix * mv;\n      vHazeClip = gl_Position;",
    )?;
    replace_once(
        vertex,
        "      if (gl_Position == vec4(0.0)) {\n        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);\n      }",
        "      if (gl_Position == vec4(0.0)) {\n        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);\n        vHazeClip = gl_Position;\n      }",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_field_is_half_the_frame_rounded_up() {
        assert_eq!(field_size([1920, 1080]), [960, 540]);
        assert_eq!(field_size([1281, 721]), [641, 361]);
        assert_eq!(field_size([1, 1]), [1, 1]);
    }

    // An eye at the origin looking down -z through a 90 degree square lens.
    fn lens() -> [f64; 32] {
        let mut camera = [0.; 32];
        camera[..16].copy_from_slice(&[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1., -1., 0., 0., -0.6, 0.]);
        for i in [16, 21, 26, 31] {
            camera[i] = 1.;
        }
        camera
    }

    fn particle(place: [f32; 3], size: f32) -> [f32; 21] {
        let mut row = [0.; 21];
        row[..3].copy_from_slice(&place);
        row[7] = size;
        row
    }

    #[test]
    fn the_quad_covers_the_particles_in_view_and_nothing_when_none_is() {
        // One particle 10 m ahead, 2 m right of the axis, 1 m in half size: a fifth of the way
        // right, a tenth of the half screen in radius.
        let one = particle([2., 0., -10.], 1.);
        let rect = reach(&one, &lens(), [0., 0.]).unwrap();
        for (found, wanted) in rect.iter().zip([0.1, -0.1, 0.3, 0.1]) {
            assert!((found - wanted).abs() < 1e-6, "{rect:?}");
        }
        // A second one up and to the left widens the quad; the margin widens it again, the
        // screen's edge stops it.
        let two = [one, particle([-9.5, 4., -10.], 1.)].concat();
        let rect = reach(&two, &lens(), [0.02, 0.03]).unwrap();
        for (found, wanted) in rect.iter().zip([-1., -0.13, 0.32, 0.53]) {
            assert!((found - wanted).abs() < 1e-6, "{rect:?}");
        }
        // Behind the eye, or inside the metre in front of it where a haze particle is not
        // drawn, or off to one side: no quad, so no pass and no copy of the scene.
        assert_eq!(reach(&particle([0., 0., 5.], 1.), &lens(), [0., 0.]), None);
        assert_eq!(reach(&particle([0., 0., -0.9], 1.), &lens(), [0., 0.]), None);
        assert_eq!(reach(&particle([30., 0., -10.], 1.), &lens(), [0., 0.]), None);
        assert_eq!(reach(&[], &lens(), [0., 0.]), None);
    }

    #[test]
    fn the_haze_vertex_stage_carries_the_world_place_and_fades_small_particles() {
        let spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
        let (base, _) = bfe_render::programs::sources(spec);
        let vertex = haze_vertex(&base).unwrap();
        for wanted in [
            "out vec3 vWorld;",
            "vCorner = corner;",
            "vHazeClip = gl_Position;",
            "float hazeShown = smoothstep(0.004, 0.013, size * hazeReach);",
            "float nearDepth = -mv.z - 1.0;",
            "if (!(hazeShown > 0.0))",
            "vWorld = vec3(0.0);",
            "vHazeScale = vec2(0.0);",
        ] {
            assert!(vertex.contains(wanted), "{wanted}");
        }
        assert!(!vertex.contains("return;"), "haze vertex shader must not early-return before writing varyings");
        let fragment = include_str!("haze.frag");
        assert!(fragment.contains("max(vHazeClip.w, 1e-5)"));
        assert!(fragment.contains("vSoftDistance > 0.0"));
    }
}
