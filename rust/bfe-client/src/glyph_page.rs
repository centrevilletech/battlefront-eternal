//! The texture of glyphs drawn when a text first needs them (`bfe_text`), as each renderer
//! holds it. A copy takes only the rows that changed, and no memory before the first glyph.
use crate::render_bridge::Bridge;
use bfe_render::interface::{Asset, Font};
use bfe_text::SIDE;
use glow::HasContext;

pub(crate) struct GlyphPage {
    pub texture: glow::Texture,
    held: bool,
    seen: u32,
}

impl GlyphPage {
    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        let texture = coverage(gl, None, 0, None, false)?;
        Ok(Self { texture, held: false, seen: 0 })
    }

    /// Bring the copy up to date before its quads are drawn. True when it bound the texture.
    pub fn update(&mut self, gl: &glow::Context) -> bool {
        let (held, texture) = (&mut self.held, self.texture);
        let mut changed = false;
        bfe_text::with_pixels(&mut self.seen, |row, pixels| {
            if !std::mem::replace(held, true) {
                let _ = coverage(gl, Some((texture, None)), SIDE, None, false);
            }
            changed = coverage(gl, Some((texture, Some(row))), SIDE, Some(pixels), false).is_ok();
        });
        changed
    }
}

/// A square of coverage as one channel (a quarter of RGBA's memory), sampled as white with
/// that alpha: a new texture, the room of one, or only its rows from the given one on.
/// `mips` adds smaller levels.
pub(crate) fn coverage(
    gl: &glow::Context, texture: Option<(glow::Texture, Option<usize>)>, side: usize, pixels: Option<&[u8]>, mips: bool,
) -> Result<glow::Texture, String> {
    unsafe {
        let held = match texture {
            Some((texture, _)) => texture,
            None => gl.create_texture().map_err(|e| e.to_string())?,
        };
        gl.bind_texture(glow::TEXTURE_2D, Some(held));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        if let Some((_, Some(row))) = texture {
            let count = pixels.map_or(0, |p| p.len() / side);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D, 0, 0, row as i32, side as i32, count as i32, glow::RED, glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(pixels),
            );
        } else {
            gl.tex_image_2d(
                glow::TEXTURE_2D, 0, glow::R8 as i32, side as i32, side as i32, 0, glow::RED, glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(pixels),
            );
        }
        if texture.is_none() {
            for (name, value) in [
                (glow::TEXTURE_SWIZZLE_R, glow::ONE),
                (glow::TEXTURE_SWIZZLE_G, glow::ONE),
                (glow::TEXTURE_SWIZZLE_B, glow::ONE),
                (glow::TEXTURE_SWIZZLE_A, glow::RED),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_MIN_FILTER, if mips { glow::LINEAR_MIPMAP_LINEAR } else { glow::LINEAR }),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
        }
        if mips {
            gl.generate_mipmap(glow::TEXTURE_2D);
        }
        gl.bind_texture(glow::TEXTURE_2D, None);
        Ok(held)
    }
}

/// The HUD's copy and the logical asset its quads name.
pub(crate) struct HudGlyphs {
    page: GlyphPage,
    asset: u32,
}

impl Bridge {
    /// Add our faces to the game's own HUD fonts, for a window `height` pixels high.
    pub(crate) fn hud_complete_fonts(&mut self, fonts: &mut [Font; 4], height: i32) -> Result<(), String> {
        let asset = match &self.hud_glyphs {
            Some(glyphs) => glyphs.asset,
            None => {
                let core = &mut self.r.core;
                let page = GlyphPage::new(&core.gl)?;
                let held = core.hold_texture(page.texture);
                let texture = core.add_texture(held) as i32;
                self.hud_images.glyphs(texture);
                let assets = &mut self.hud_model.assets;
                let asset = assets.len() as u32;
                assets.push(Asset { texture, width: SIDE as f64, height: SIDE as f64, ready: true });
                self.hud_glyphs = Some(HudGlyphs { page, asset });
                asset
            }
        };
        for font in fonts {
            font.complete(asset, HUD_WEIGHT, f64::from(height) / 768.);
        }
        Ok(())
    }

    pub(crate) fn hud_upload_glyphs(&mut self) {
        let core = &mut self.r.core;
        if self.hud_glyphs.as_mut().is_some_and(|glyphs| glyphs.page.update(&core.gl)) {
            core.state.reset();
        }
    }
}

/// The shell's handle of its own copy, the same with either renderer.
pub(crate) const SHELL: u32 = 6;

/// The games' HUD fonts are bold: a lighter face beside them would look like another voice.
pub(crate) const HUD_WEIGHT: u16 = 600;
