//! The glyphs of one typeface, drawn into pictures the caller places itself. Only the letters
//! asked for are read.
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::Format;
use swash::FontRef;

pub struct Raster<'a> {
    font: FontRef<'a>,
    scale: ScaleContext,
}

/// A letter's coverage, one byte per pixel. `left` and `top` place it from the pen on the
/// baseline, y down.
#[derive(Default)]
pub struct Picture {
    pub advance: f32,
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    pub coverage: Vec<u8>,
}

impl<'a> Raster<'a> {
    /// The first face of a font file.
    pub fn new(file: &'a [u8]) -> Option<Self> {
        Some(Self { font: FontRef::from_index(file, 0)?, scale: ScaleContext::with_max_entries(1) })
    }

    /// `ch` at `pixels` to the em; the font's own box for a letter it lacks.
    pub fn draw(&mut self, ch: char, pixels: f32) -> Picture {
        let glyph = self.font.charmap().map(ch);
        let advance = self.font.glyph_metrics(&[]).scale(pixels).advance_width(glyph);
        let mut scaler = self.scale.builder(self.font).size(pixels).build();
        let image = Render::new(&[Source::Outline]).format(Format::Alpha).render(&mut scaler, glyph);
        match image {
            Some(image) if image.placement.width > 0 && image.placement.height > 0 => Picture {
                advance,
                left: image.placement.left,
                top: -image.placement.top,
                width: image.placement.width as usize,
                height: image.placement.height as usize,
                coverage: image.data,
            },
            _ => Picture { advance, ..Picture::default() },
        }
    }
}
