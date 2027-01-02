//! Enhanced reticles in a 2004 battle: every reticle texture and the hit ring, as the HUD
//! loaded them from the player's own prepared files (or a mod's replacement), are made into
//! outlines when the battle loads (`bfe_vectorize`, a few milliseconds each) and drawn at
//! the screen's exact pixel size, again whenever the window changes size. Nothing derived
//! from the game's art is shipped, and a picture that cannot be traced keeps the authored
//! texture. Classic (the `reticleEffects` setting) draws the authored textures.
//!
//! Developer switches: `BFE_RETICLE_MOTION=subtle|lively|bouncy|off` picks the state motion
//! (lively unless set). `BFE_RETICLE_DEMO=enemy|friend|none` holds the reticle in that colour
//! state for stills; `BFE_RETICLE_DEMO=SECONDS` cycles it (nothing, enemy, friend, enemy,
//! nothing) with a hit every cycle, to film the motion. Both apply in Classic as well.

use crate::render_bridge::Bridge;
use bfe_render::hud_model::{layout::HudFrame as H, Motion, ReticleSwap, LIVELY};

/// HUD asset handles from here up are these pictures; battle art stays far below.
const FIRST_ASSET: u32 = 3600;
/// The hit ring is a 32 texel picture drawn 64 HUD units across.
const HIT_ASSET: u32 = bfe_render::hud_model::HIT;
const HIT_UNITS: f64 = 64.;

struct Shape {
    from: u32,
    units: [f64; 2],
    vectors: bfe_vectorize::Vectors,
}

/// A picture on the GPU: its HUD handle, the renderer's source and the drawing texture.
struct Uploaded {
    source: u32,
    texture: u32,
}

#[derive(Default)]
pub struct Reticles {
    /// Textures the HUD loaded that may be reticles: handle, name and image, until traced.
    pub pending: Vec<(u32, usize)>,
    shapes: Vec<Shape>,
    uploaded: Vec<Option<Uploaded>>,
    swaps: Vec<ReticleSwap>,
    size: [i32; 2],
    pub enhanced: bool,
    motion: Option<Motion>,
    demo: f64,
    fixed: Option<f64>,
    clock: f64,
}

/// Whether a HUD texture name is one this traces.
pub fn wanted(lower: &str) -> bool {
    lower.starts_with("reticule_") || lower == "hit_indicator"
}

impl Reticles {
    pub fn new() -> Box<Reticles> {
        let motion = match std::env::var("BFE_RETICLE_MOTION").as_deref() {
            Ok("off") => None,
            Ok(name) => Some(Motion::named(name).unwrap_or(LIVELY)),
            Err(_) => Some(LIVELY),
        };
        let demo = std::env::var("BFE_RETICLE_DEMO").unwrap_or_default();
        let (demo, fixed) = match demo.as_str() {
            "none" => (0., Some(0.)),
            "friend" => (0., Some(1.)),
            "enemy" => (0., Some(2.)),
            other => (other.parse::<f64>().ok().filter(|v| *v > 0.).unwrap_or(0.), None),
        };
        Box::new(Reticles { enhanced: true, motion, demo, fixed, ..Reticles::default() })
    }

    /// Traces each picture the HUD loaded, from its decoded pixels (never the GPU's
    /// compressed copy).
    pub fn trace(&mut self, textures: &bfe_content_native::textures::Library) {
        let began = std::time::Instant::now();
        let mut segments = 0;
        for (from, image) in std::mem::take(&mut self.pending) {
            let Some(size) = textures.images.get(image) else { continue };
            let Ok(rgba) = textures.cpu_pixels(image) else { continue };
            let picture = bfe_vectorize::Picture { width: size.width, height: size.height, rgba: &rgba };
            match bfe_vectorize::vectorize(&picture) {
                Ok(vectors) => {
                    segments += vectors.segments();
                    let units = if from == HIT_ASSET { [HIT_UNITS; 2] } else { [f64::from(size.width), f64::from(size.height)] };
                    self.shapes.push(Shape { from, units, vectors });
                }
                Err(e) => eprintln!("reticle vectors: texture {from} keeps its own picture ({e:?})"),
            }
        }
        eprintln!(
            "reticle vectors: {} pictures, {segments} curve segments, traced in {:.1} ms",
            self.shapes.len(),
            began.elapsed().as_secs_f64() * 1000.
        );
    }

    /// Draws every picture at this screen's pixel size and hands them to the GPU, replacing
    /// the ones made for another size.
    pub fn draw(&mut self, bridge: &mut Bridge, renderer: &mut crate::resources::Resources, size: [i32; 2]) -> Result<(), String> {
        if self.shapes.is_empty() || size[0] <= 0 || size[1] <= 0 {
            return Ok(());
        }
        let began = std::time::Instant::now();
        self.size = size;
        let [width, height] = size.map(f64::from);
        // The HUD's units as this screen draws them: 1024 across, and the height the HUD uses.
        let units = (768. + (height / width - 0.75) * 768.).floor();
        let (sx, sy) = (width / 1024., height / units);
        self.uploaded.resize_with(self.shapes.len(), || None);
        self.swaps.clear();
        for (i, shape) in self.shapes.iter().enumerate() {
            let pixels = [(shape.units[0] * sx).round().max(1.), (shape.units[1] * sy).round().max(1.)];
            let rgba = bfe_vectorize::render(&shape.vectors, pixels[0] as u32, pixels[1] as u32);
            let source = renderer.source(
                &serde_json::json!({"width":pixels[0] as i32,"height":pixels[1] as i32,"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1009,"srgb":false,"greyAlpha":false}).to_string(),
            )?;
            renderer.source_pixels(source, &rgba)?;
            // Clamped, linear: drawn texel for pixel at rest, smooth while the motion scales it.
            let sample = renderer.sample(
                source,
                &serde_json::json!({"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}).to_string(),
            )?;
            renderer.upload(sample)?;
            renderer.release_pixels(source)?;
            let gl_texture = renderer.texture(sample)?;
            let texture = match self.uploaded[i].take() {
                Some(old) => {
                    bridge.r.core.replace_sample_texture(old.texture as usize, gl_texture)?;
                    renderer.release_source(old.source);
                    old.texture
                }
                None => bridge.r.core.add_texture(gl_texture),
            };
            self.uploaded[i] = Some(Uploaded { source, texture });
            // Resizing reuses the same handle. Publish the new unflipped
            // raster only after the texture replacement succeeds.
            bridge.hud_images.insert_clamped(texture as i32, pixels[0] as u32, pixels[1] as u32, &rgba);
            let to = FIRST_ASSET + i as u32;
            bridge.hud_model_asset(to, texture as i32, pixels[0], pixels[1], true);
            self.swaps.push(ReticleSwap { from: shape.from, to, size: pixels });
        }
        eprintln!(
            "reticle vectors: {} pictures drawn for {}x{} in {:.1} ms",
            self.shapes.len(),
            size[0],
            size[1],
            began.elapsed().as_secs_f64() * 1000.
        );
        Ok(())
    }

    /// After a failure: no pictures, so the HUD draws the authored textures.
    pub fn forget(&mut self) {
        self.swaps.clear();
        self.size = [0; 2];
    }

    /// Hands the HUD this frame's look; Classic (or a screen the pictures were not made
    /// for) draws the authored textures.
    pub fn frame(&mut self, bridge: &mut Bridge, size: [i32; 2]) {
        let look = &mut bridge.hud_model.reticle_look;
        let on = self.enhanced && size == self.size && !self.swaps.is_empty();
        if look.swaps != self.swaps {
            look.swaps.clone_from(&self.swaps);
        }
        look.canvas = if on { size.map(f64::from) } else { [0.; 2] };
        look.motion = if self.enhanced { self.motion } else { None };
        if let Some(relation) = self.fixed {
            bridge.hud_model.input[H::TARGET_RELATION] = relation;
        }
        if self.demo > 0. {
            self.clock += bridge.hud_model.input[H::DT];
            let step = (self.clock / self.demo) as u32;
            let relation = [0., 2., 1., 2., 0.][(step % 5) as usize];
            bridge.hud_model.input[H::TARGET_RELATION] = relation;
            let previous = ((self.clock - bridge.hud_model.input[H::DT]) / (self.demo * 5.)) as u32;
            if (self.clock / (self.demo * 5.)) as u32 != previous {
                bridge.hud_model.event(bfe_render::hud_model::layout::HudCommand::HIT, 2., 0., 0., 0.);
            }
        }
    }
}
