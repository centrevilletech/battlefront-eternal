//! The world HUD is absent from page backdrops. Composite its lettering in the
//! page layer instead, after blur, without reading back a GPU texture.
use super::{join_chat, view, Live, Surface};
use bfe_battle_ui::{ChatController, HudBatchSurface};
use bfe_render::interface::Batch;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

#[derive(Default)]
pub(super) struct PageChat {
    batch: Option<Batch>,
    last: Option<([i32; 2], usize, Image)>,
}

impl Live {
    pub(in crate::app::battle) fn menu_chat(
        &mut self,
        chat: &mut ChatController,
        now_ms: f64,
        (tick, fraction): (u32, f32),
        size: [i32; 2],
        band: Option<f64>,
        paint_entry: bool,
    ) -> Option<Image> {
        // Very large mod fonts can use independent GPU pages. Keep the shared
        // text fallback when there is no CPU atlas or mission message layout.
        if self.font_atlas.handle == 0 || size.iter().any(|n| *n <= 0 || *n > 16384) {
            return None;
        }
        self.screens.catalog.layout.binding("MultilineText", "player1.message")?;
        self.screens.set_chat_entry(join_chat(chat, tick, now_ms).filter(|_| paint_entry));
        let mut events = smallvec::SmallVec::new();
        view::list_chat(&mut events, &chat.log.messages);
        let batch = self.page_chat.batch.get_or_insert_with(Batch::new);
        batch.begin();
        let mut surface = Surface {
            hud: HudBatchSurface::new(768., batch, &self.art.fonts, &[]),
            solid: self.art.solid,
            assets: &self.art.assets,
            sharp: None,
        };
        self.screens.draw_page_chat(&mut surface, size.map(f64::from), &events, tick, fraction, band);
        // Batch tracks changes to the actual glyphs, positions and tints. A quiet
        // menu can keep showing the same image without new uploads.
        if let Some((viewport, count, ink)) = &self.page_chat.last {
            if *viewport == size && *count == batch.count && batch.end == 0 {
                return Some(ink.clone());
            }
        }
        self.page_chat.last = None;
        let game = &self.font_atlas.coverage;
        let own = self.art.fonts[0].own.map_or(0, |own| own.page);
        let ink = bfe_text::read_pixels(|pixels| raster(batch, size, &[
            Ink { page: self.font_atlas.handle, size: [game.width() as usize, game.height() as usize], coverage: game.as_raw() },
            Ink { page: own, size: [bfe_text::SIDE; 2], coverage: pixels },
        ]))?;
        self.page_chat.last = Some((size, batch.count, ink.clone()));
        Some(ink)
    }
}

/// The coverage of a page of glyphs; every other texture is solid.
pub(super) struct Ink<'a> {
    pub page: u32,
    pub size: [usize; 2],
    pub coverage: &'a [u8],
}

fn bounds(batch: &Batch, i: usize, [w, h]: [i32; 2]) -> [i32; 4] {
    let p = &batch.position[i * 12..];
    let x = |v: f32| ((0.5_f32 + v / 1024.) * w as f32).round().clamp(0., w as f32) as i32;
    let y = |v: f32| ((0.5_f32 - v / 768.) * h as f32).round().clamp(0., h as f32) as i32;
    [x(p[0]), y(p[1]), x(p[9]), y(p[10])]
}

// The message painter snaps every glyph to a whole pixel. Crop the transparent
// margins and copy the atlas coverage in draw order, including the shadow.
pub(super) fn raster(batch: &Batch, size: [i32; 2], pages: &[Ink<'_>]) -> Option<Image> {
    let [mut left, mut top] = size;
    let (mut right, mut bottom) = (0, 0);
    for i in 0..batch.count {
        let [l, t, r, b] = bounds(batch, i, size);
        left = left.min(l);
        top = top.min(t);
        right = right.max(r);
        bottom = bottom.max(b);
    }
    let (w, h) = (right - left, bottom - top);
    if w <= 0 || h <= 0 {
        return Some(Image::default());
    }
    if w * h > 8 * 1024 * 1024 {
        return None;
    }
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    let pixels = out.make_mut_bytes();
    for draw in &batch.draws {
        let ink = pages.iter().find(|ink| ink.page == draw.texture);
        let [width, height] = ink.map_or([0; 2], |ink| ink.size);
        for i in draw.first / 6..(draw.first + draw.count) / 6 {
            let [l, t, r, b] = bounds(batch, i, size);
            let uv = &batch.uv[i * 8..];
            let tint = &batch.tint[i * 16..];
            let u = |j: usize| (uv[j] * width as f32).round() as i32;
            let v = |j: usize| (uv[j] * height as f32).round() as i32;
            let (sx, sy, sw, sh) = (u(0), v(1), u(6) - u(0), v(7) - v(1));
            for y in t..b {
                let row = sy + (y - t) * sh / (b - t);
                for x in l..r {
                    let coverage = if let Some(ink) = ink {
                        let col = sx + (x - l) * sw / (r - l);
                        *ink.coverage.get(row as usize * width + col as usize)?
                    } else {
                        255 // solid draft strip
                    };
                    let a = f32::from(coverage) * tint[3];
                    let j = (((y - top) * w + x - left) * 4) as usize;
                    for c in 0..4 {
                        let src = if c == 3 { 1. } else { tint[c] };
                        pixels[j + c] = (src * a + f32::from(pixels[j + c]) * (1. - a / 255.)).round() as u8;
                    }
                }
            }
        }
    }
    Some(Image::from_rgba8_premultiplied(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_render::interface::{anchor, UV};

    #[test]
    fn menu_ink_crops_at_physical_pixels_and_preserves_alpha_shadow_and_draw_order() {
        let mut batch = Batch::new();
        let matrix = anchor(0., 0., false, 768.);
        let pages = || [
            Ink { page: 72, size: [2; 2], coverage: &[255, 128, 0, 255] },
            Ink { page: 73, size: [0; 2], coverage: &[] },
        ];
        assert_eq!(raster(&batch, [1024, 768], &pages()).unwrap().size().width, 0);
        batch.quad(matrix, [11., 11., 13., 13.], 72, UV, [0., 0., 0., 1.], 0., 0);
        batch.quad(matrix, [10., 10., 12., 12.], 72, UV, [1., 1., 0., 1.], 0., 0);
        let image = raster(&batch, [1024, 768], &pages()).unwrap();
        assert_eq!((image.size().width, image.size().height), (3, 3));
        let pixels = image.to_rgba8_premultiplied().unwrap();
        let bytes = pixels.as_bytes();
        assert_eq!(&bytes[..8], &[255, 255, 0, 255, 128, 128, 0, 128]);
        assert_eq!(&bytes[16..20], &[255, 255, 0, 255]);
        assert_eq!(&bytes[32..36], &[0, 0, 0, 255]);
        let large = raster(&batch, [2048, 1536], &pages()).unwrap();
        assert_eq!((large.size().width, large.size().height), (6, 6));
    }
}
