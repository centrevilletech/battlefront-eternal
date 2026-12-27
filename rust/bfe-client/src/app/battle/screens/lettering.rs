//! Native-size coverage for the second game's HUD. Sample each character separately so
//! an adjacent stroke on a crowded page cannot enter the outline. Keep the original
//! metrics for layout, including the game's rounded advances and line breaks.
use super::ScreenArt;
use bfe_battle_ui::battle2::{plane_unit, CAPTION_SCALE, TEXT_SCALE};
use bfe_battle_ui::surface::FONT_LARGE;
use bfe_render::{
    interface::{Font, Glyph},
    texture_image::Image,
};
use image::{
    imageops::{resize, FilterType},
    GrayImage,
};
use std::path::Path;

// Keep both the retained masks and the upload bounded, even with overlapping
// cells, very large mods or a virtual display spanning several monitors.
const MAX_GLYPHS: usize = 2048;
const MAX_MASK_PIXELS: usize = 512 * 1024;
const MAX_TEXTURE: u32 = 2048;
const MAX_PAGE_PIXELS: usize = 16 << 20;

struct Letter {
    role: usize,
    code: u16,
    ink: GrayImage,
}

pub struct FontAtlas {
    letters: Vec<Letter>,
    pub(super) handle: u32,
    pub(super) coverage: GrayImage,
    unit: f64,
}

// The source UVs on the 2005 pages point half a texel into the first column and
// row, and half a texel beyond the last. Take the integer, half-open ink box.
fn cell(page: &Image, glyph: &Glyph, budget: &mut usize) -> Option<GrayImage> {
    if glyph.bounds[0] >= glyph.bounds[2] || glyph.bounds[1] >= glyph.bounds[3] {
        return Some(GrayImage::new(0, 0));
    }
    let [u, v, s, t] = glyph.uv;
    let x = |u: f64| (u * f64::from(page.width)) as usize;
    let y = |v: f64| (v * f64::from(page.height)) as usize;
    // A cell against the page edge can end at side + 0.5.
    if !glyph.uv.iter().all(|coord| coord.is_finite())
        || u < 0.
        || v < 0.
        || s < u
        || t < v
        || x(s) > page.width as usize
        || y(t) > page.height as usize
    {
        return None;
    }
    let (w, h) = (x(s).checked_sub(x(u))?, y(t).checked_sub(y(v))?);
    if w == 0 || h == 0 {
        return Some(GrayImage::new(0, 0));
    }
    if w.max(h) > 64 {
        return None;
    }
    *budget = (*budget).checked_sub(w * h)?;
    let mut alpha = Vec::with_capacity(w * h);
    for row in y(v)..y(t) {
        let start = (row * page.width as usize + x(u)) * 4;
        for px in page.rgba[start..start + w * 4].as_chunks::<4>().0 {
            // The game's pages are white masks with black or white transparent
            // padding. Keep a mod's coloured artwork on its original bitmap.
            if px[3] != 0 && px[..3] != [255; 3] {
                return None;
            }
            alpha.push(px[3]);
        }
    }
    GrayImage::from_raw(w as u32, h as u32, alpha)
}

impl FontAtlas {
    fn scale(size: [i32; 2]) -> f64 {
        plane_unit(size.map(f64::from)).clamp(0.5, 6.)
    }

    fn collect(fonts: &[Font; 4], pages: &[Image]) -> Option<Vec<Letter>> {
        let count = fonts.iter().map(|f| f.glyphs.len()).sum::<usize>();
        if count > MAX_GLYPHS {
            return None;
        }
        let mut letters = Vec::with_capacity(count);
        let mut budget = MAX_MASK_PIXELS;
        for (role, font) in fonts.iter().enumerate() {
            for (&code, glyph) in &font.glyphs {
                let ink = if glyph.bounds[0] >= glyph.bounds[2] || glyph.bounds[1] >= glyph.bounds[3] {
                    GrayImage::new(0, 0)
                } else {
                    let page = pages.get(glyph.page.checked_sub(2)? as usize)?;
                    cell(page, glyph, &mut budget)?
                };
                letters.push(Letter { role, code, ink });
            }
        }
        // Stable packing and lookup independent of the glyph maps' iteration order.
        letters.sort_unstable_by_key(|g| (g.role, g.code));
        Some(letters)
    }

    /// The tiny face can have as few as four rows for a lower-case letter.
    /// Use a more detailed cut of the same letter inside its original box.
    /// Leave symbols, missing characters and different proportions alone.
    fn source<'a>(&'a self, letter: &'a Letter) -> &'a GrayImage {
        let (w, h) = letter.ink.dimensions();
        if w > 0 && h > 0 && char::from_u32(u32::from(letter.code)).is_some_and(char::is_alphanumeric) {
            for role in (letter.role + 1..4).rev() {
                let key = (role, letter.code);
                if let Ok(i) = self.letters.binary_search_by_key(&key, |g| (g.role, g.code)) {
                    let other = &self.letters[i].ink;
                    let (ow, oh) = other.dimensions();
                    if ow >= w
                        && oh > h
                        && (0.7..=1.4).contains(&(f64::from(ow * h) / f64::from(oh * w)))
                        && other.as_raw().iter().any(|&a| a != 0)
                    {
                        return other;
                    }
                }
            }
        }
        &letter.ink
    }

    // Prefer exact output pixels. If a very large screen or font exceeds the
    // texture limit, use the largest fitting scale before falling back to bitmap.
    fn raster(&self, fonts: &[Font; 4], unit: f64) -> Option<(Image, Vec<[f64; 4]>)> {
        if self.letters.is_empty() {
            return None;
        }
        [1., 0.75, 0.5]
            .into_iter()
            .find_map(|ratio| self.pack(fonts, unit * ratio))
    }

    // Match target and hint pixel bounds for the large face. This
    // avoids filtering its strokes twice. Other labels use the HUD plane grid.
    fn pack(&self, fonts: &[Font; 4], unit: f64) -> Option<(Image, Vec<[f64; 4]>)> {
        let width = if unit > 2. { MAX_TEXTURE } else { 1024 };
        let mut boxes = Vec::with_capacity(self.letters.len());
        let (mut x, mut y, mut row) = (1, 1, 0);
        for letter in &self.letters {
            let g = &fonts[letter.role].glyphs[&letter.code];
            let [w, h] = if letter.role == FONT_LARGE {
                let [left, top, right, bottom] = g.scaled_bounds(unit * CAPTION_SCALE);
                [right - left, bottom - top].map(|v| v.max(1.) as u32)
            } else {
                let [l, t, r, b] = g.scaled_bounds(TEXT_SCALE);
                [r - l, b - t].map(|v| (v * unit).round().max(1.) as u32)
            };
            if w.max(h) > 256 {
                return None;
            }
            if x + w + 1 > width {
                x = 1;
                y += row + 2;
                row = 0;
            }
            boxes.push([x, y, w, h]);
            x += w + 2;
            row = row.max(h);
        }
        let height = y + row + 1;
        if height > MAX_TEXTURE {
            return None;
        }
        let mut rgba = [255, 255, 255, 0].repeat((width * height) as usize);
        let mut uv = Vec::with_capacity(boxes.len());
        for (letter, [x, y, w, h]) in self.letters.iter().zip(boxes) {
            let source = self.source(letter);
            if source.width() != 0 {
                // Filter coverage alone. Narrow the soft transition as the glyph
                // grows, retaining intermediate alpha on curves and counters.
                let ink = resize(source, w, h, FilterType::Lanczos3);
                let gain = (h as f32 / source.height() as f32).clamp(1., 1.6);
                for (i, line) in ink.as_raw().chunks_exact(w as usize).enumerate() {
                    let start = ((y + i as u32) * width + x) as usize * 4;
                    for (dst, &a) in rgba[start..].as_chunks_mut::<4>().0.iter_mut().zip(line) {
                        dst[3] = ((f32::from(a) - 127.5) * gain + 127.5).round() as u8;
                    }
                }
            }
            let u = |n| f64::from(n) / f64::from(width);
            let v = |n| f64::from(n) / f64::from(height);
            uv.push([u(x), v(y), u(x + w), v(y + h)]);
        }
        Some((Image { width, height, rgba }, uv))
    }

    fn bind(&mut self, fonts: &mut [Font; 4], uv: Vec<[f64; 4]>, image: &Image) {
        // Retain just the alpha plane for menu chat, also on OpenGL where the HUD
        // texture itself lives only on the GPU.
        self.coverage = GrayImage::from_fn(image.width, image.height, |x, y| {
            image::Luma([image.rgba[((y * image.width + x) * 4 + 3) as usize]])
        });
        for (letter, rect) in self.letters.iter().zip(uv) {
            let glyph = fonts[letter.role].glyphs.get_mut(&letter.code).unwrap();
            glyph.uv = rect;
            glyph.page = self.handle;
        }
    }

    pub(super) fn resize(&mut self, fonts: &mut [Font; 4], size: [i32; 2], replace: impl FnOnce(u32, &Image)) {
        let unit = Self::scale(size);
        if self.unit == unit || self.letters.is_empty() {
            return;
        }
        if let Some((image, uv)) = self.raster(fonts, unit) {
            replace(self.handle, &image);
            self.bind(fonts, uv, &image);
            self.unit = unit;
        }
    }
}

impl ScreenArt {
    fn hud_bitmap_pages(
        root: &Path,
        height: Option<i32>,
        pixel_budget: usize,
    ) -> Result<([Font; 4], Vec<Image>), String> {
        Self::try_battle_font_catalogs(root, height, |rel| {
            // Failed tiers must discard their decoded pages and their budget
            // before trying a lower tier or the family's common.json.
            let mut pages = Vec::new();
            let mut remaining = pixel_budget;
            let bitmap = Self::load_battle_font_catalog(root, rel, &mut |path| {
                let image = super::art::read_image(path)?;
                remaining = remaining
                    .checked_sub(image.rgba.len() / 4)
                    .ok_or("battle font pages exceed pixel budget")?;
                // The shell reserves handles 0 and 1. Use the page index plus two
                // until the actual texture handles are known.
                let entry = (pages.len() as u32 + 2, image.width, image.height);
                pages.push(image);
                Ok(entry)
            })?;
            Ok(([bitmap.tiny, bitmap.small, bitmap.medium, bitmap.large], pages))
        })
    }

    /// Upload the battle's text in one atlas. Retain the source masks for resize.
    pub fn hud_fonts(
        root: &Path,
        size: [i32; 2],
        layout: &bfe_render::hud_model2::Layout,
        mut upload: impl FnMut(u32, u32, &[u8]) -> Result<u32, String>,
    ) -> Result<([Font; 4], FontAtlas), String> {
        let height = layout.uses_companion_fonts().then_some(size[1]);
        let (mut fonts, pages) = match Self::hud_bitmap_pages(root, height, MAX_PAGE_PIXELS) {
            Ok(result) => result,
            Err(err) => {
                eprintln!(
                    "battle HUD fonts: {err}; using built-in fallback font so battle text stays legible"
                );
                let (image, mut fonts) = Self::fallback_hud_fonts();
                let handle = upload(image.width, image.height, &image.rgba)?;
                for font in &mut fonts {
                    for glyph in font.glyphs.values_mut() {
                        glyph.page = handle;
                    }
                }
                let coverage = GrayImage::from_fn(image.width, image.height, |x, y| {
                    image::Luma([image.rgba[((y * image.width + x) * 4 + 3) as usize]])
                });
                let atlas = FontAtlas {
                    letters: Vec::new(),
                    coverage,
                    handle,
                    unit: FontAtlas::scale(size),
                };
                return Ok((fonts, atlas));
            }
        };
        let mut atlas = FontAtlas {
            letters: FontAtlas::collect(&fonts, &pages).unwrap_or_default(),
            coverage: GrayImage::default(),
            handle: 0,
            unit: FontAtlas::scale(size),
        };
        if let Some((image, uv)) = atlas.raster(&fonts, atlas.unit) {
            atlas.handle = upload(image.width, image.height, &image.rgba)?;
            atlas.bind(&mut fonts, uv, &image);
        } else {
            // Unusual or oversized mod pages keep their own bitmap and UVs.
            atlas.letters.clear();
            let mut handles = Vec::new();
            for image in pages {
                handles.push(upload(image.width, image.height, &image.rgba)?);
            }
            for font in &mut fonts {
                for glyph in font.glyphs.values_mut() {
                    if glyph.bounds[0] >= glyph.bounds[2] || glyph.bounds[1] >= glyph.bounds[3] {
                        glyph.page = glyph
                            .page
                            .checked_sub(2)
                            .and_then(|i| handles.get(i as usize).copied())
                            .or_else(|| handles.first().copied())
                            .unwrap_or(0);
                    } else {
                        glyph.page = *glyph
                            .page
                            .checked_sub(2)
                            .and_then(|i| handles.get(i as usize))
                            .ok_or("missing battle font page")?;
                    }
                }
            }
        }
        Ok((fonts, atlas))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_texel_cells_use_the_first_column_and_exclude_the_next_glyph() {
        let mut page = Image {
            width: 8,
            height: 8,
            rgba: vec![0; 8 * 8 * 4],
        };
        for y in 1..6 {
            for x in [1, 2, 6] {
                let start = (y * 8 + x) * 4;
                page.rgba[start..start + 4].fill(255);
            }
        }
        let g = Glyph {
            page: 3,
            bounds: [0., 1., 5., 6.],
            advance: 6.,
            uv: [1.5, 1.5, 6.5, 6.5].map(|v| v / 8.),
        };
        let mut budget = 25;
        let ink = cell(&page, &g, &mut budget).unwrap();
        assert_eq!(ink.dimensions(), (5, 5));
        assert_eq!(&ink.as_raw()[10..15], &[255, 255, 0, 0, 0]);
        assert_eq!(budget, 0);
        assert!(cell(&page, &g, &mut budget).is_none());
        let outside = Glyph {
            uv: [0., 0., 2., 1.],
            ..g
        };
        assert!(cell(&page, &outside, &mut 100).is_none());
    }

    #[test]
    fn oversized_or_invalid_glyphs_cannot_expand_the_atlas_without_limit() {
        let mut fonts: [Font; 4] = Default::default();
        let page = Image {
            width: 1,
            height: 1,
            rgba: vec![255; 4],
        };
        let mut g = Glyph {
            bounds: [0., 0., 1., 1.],
            page: 2,
            ..Glyph::default()
        };
        for bad in [[1., 0., 0., 1.], [0., 0., f64::NAN, 1.], [0., 0., 1., f64::MAX]] {
            g.uv = bad;
            assert!(cell(&page, &g, &mut 10).is_none());
        }
        g.uv = [0., 0., 1., 1.];
        g.bounds[2] = f64::MAX;
        fonts[0].glyphs.insert(65, g);
        let atlas = FontAtlas {
            letters: FontAtlas::collect(&fonts, &[page]).unwrap(),
            unit: FontAtlas::scale([i32::MAX; 2]),
            coverage: GrayImage::default(),
            handle: 2,
        };
        assert_eq!(atlas.unit, 6.);
        assert!(atlas.raster(&fonts, atlas.unit).is_none());
    }

    #[test]
    fn a_matching_larger_digit_opens_a_counter_and_keeps_antialiased_edges() {
        let code = u16::from(b'0');
        let mut fonts: [Font; 4] = Default::default();
        for font in &mut fonts {
            font.glyphs.insert(
                code,
                Glyph {
                    page: 3,
                    bounds: [0., 0., 3., 3.],
                    advance: 4.,
                    ..Glyph::default()
                },
            );
        }
        // The tiny digit has lost its hole. A larger matching digit has a
        // clear centre, while the tallest cut has incompatible proportions.
        let mut ring = vec![255; 81];
        for y in 3..6 {
            ring[y * 9 + 2..y * 9 + 7].copy_from_slice(&[128, 0, 0, 0, 128]);
        }
        let atlas = FontAtlas {
            letters: vec![
                Letter {
                    role: 0,
                    code,
                    ink: GrayImage::from_raw(3, 3, vec![255; 9]).unwrap(),
                },
                Letter {
                    role: 2,
                    code,
                    ink: GrayImage::from_raw(9, 9, ring).unwrap(),
                },
                Letter {
                    role: 3,
                    code,
                    ink: GrayImage::new(4, 12),
                },
            ],
            unit: 4.,
            coverage: GrayImage::default(),
            handle: 42,
        };
        let (image, uv) = atlas.raster(&fonts, atlas.unit).unwrap();
        let x = (uv[0][0] * f64::from(image.width)).round() as usize;
        let y = (uv[0][1] * f64::from(image.height)).round() as usize;
        let start = ((y + 6) * image.width as usize + x) * 4;
        let line: Vec<_> = image.rgba[start..start + 12 * 4]
            .as_chunks::<4>().0.iter()
            .map(|p| p[3])
            .collect();
        assert!(line[0] > 235);
        assert!(line[6] < 20);
        assert!(line.iter().any(|&a| a > 32 && a < 223));
        assert_eq!(image.rgba[start - 1], 0, "transparent gutter");
    }

    #[test]
    fn hud_atlas_tracks_output_size_but_preserves_advances_and_blank_spaces() {
        let root = tempfile::tempdir().unwrap();
        let common = root.path().join("common");
        std::fs::create_dir_all(&common).unwrap();
        let font = serde_json::json!({
            "pages":["ink"], "lineHeight":13,
            "glyphs":[[65,0,6,0,5,3,10,0.0625,0.0625,0.6875,0.9375],
                      [32,0,4,0,0,0,0,0,0,0,0]]
        });
        let data = serde_json::json!({"textures":{"ink":"ink.png"}, "fonts":{
            "gamefont_tiny":font, "gamefont_small":font, "gamefont_medium":font, "gamefont_large":font}});
        std::fs::write(common.join("common.json"), data.to_string()).unwrap();
        let mut encoder = png::Encoder::new(std::fs::File::create(common.join("ink.png")).unwrap(), 8, 8);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255; 8 * 8 * 4])
            .unwrap();
        let mut uploads = Vec::new();
        let (mut fonts, mut atlas) = ScreenArt::hud_fonts(root.path(), [1024, 768], &Default::default(), |w, h, rgba| {
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            uploads.push([w, h]);
            Ok(78)
        })
        .unwrap();
        root.close().unwrap();
        let check = |font: &Font, [w, h]: [u32; 2], size: [f64; 2]| {
            let letter = &font.glyphs[&65];
            assert_eq!(letter.page, 78);
            assert_eq!(letter.bounds, [0., 3., 5., 10.]);
            assert_eq!(font.height, 13.);
            assert_eq!(font.width(&[65, 32, 65], 1., 0.), 16.);
            let [l, t, r, b] = letter.uv;
            assert_eq!(
                [((r - l) * f64::from(w)).round(), ((b - t) * f64::from(h)).round()],
                size
            );
        };
        assert_eq!(uploads.len(), 1);
        for font in &fonts[..FONT_LARGE] {
            check(font, uploads[0], [6., 9.]);
        }
        check(&fonts[FONT_LARGE], uploads[0], [4., 5.]);
        atlas.resize(&mut fonts, [1920, 768], |_, _| panic!("width-only resize"));
        atlas.resize(&mut fonts, [3840, 2160], |id, image| {
            assert_eq!(id, 78);
            uploads.push([image.width, image.height]);
        });
        assert_eq!(uploads.len(), 2);
        for font in &fonts[..FONT_LARGE] {
            check(font, uploads[1], [17., 25.]);
        }
        check(&fonts[FONT_LARGE], uploads[1], [10., 14.]);
        atlas.resize(&mut fonts, [2560, 1080], |_, image| {
            uploads.push([image.width, image.height]);
        });
        check(&fonts[FONT_LARGE], uploads[2], [5., 7.]);
    }

    #[test]
    fn rejected_companion_tier_releases_pages_and_pixel_budget_before_common() {
        let root = tempfile::tempdir().unwrap();
        let common = root.path().join("common");
        std::fs::create_dir_all(common.join("hud/fonts")).unwrap();
        // Both catalogs decode one pixel. Only common has a glyph on that page.
        for (path, texture, page, alpha) in [
            ("hud/fonts/4k.json", "companion.png", 1, 42),
            ("common.json", "stock.png", 0, 255),
        ] {
            let data = serde_json::json!({
                "textures": {"ink": texture},
                "fonts": {"gamefont_small": {
                    "pages": ["ink"], "glyphs": [[65, page, 9, 0, 7, 0, 8, 0, 0, 1, 1]]
                }}
            });
            std::fs::write(common.join(path), data.to_string()).unwrap();
            let mut encoder = png::Encoder::new(std::fs::File::create(common.join(texture)).unwrap(), 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header().unwrap().write_image_data(&[255, 255, 255, alpha]).unwrap();
        }
        let (fonts, pages) = ScreenArt::hud_bitmap_pages(root.path(), Some(2160), 1).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].rgba, [255; 4]);
        for font in &fonts {
            assert_eq!(font.glyphs[&65].page, 2);
            assert_eq!(font.glyphs[&65].advance, 9.);
        }
        assert!(ScreenArt::hud_bitmap_pages(root.path(), None, 0).is_err());
    }

    #[test]
    fn hud_fonts_fall_back_to_legible_atlas_on_incomplete_catalog_but_propagate_gpu_errors() {
        let root = tempfile::tempdir().unwrap();
        let common = root.path().join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(
            common.join("common.json"),
            serde_json::json!({"family": "swbf2", "textures": {}, "fonts": {}}).to_string(),
        )
        .unwrap();

        let (fonts, atlas) = ScreenArt::hud_fonts(root.path(), [1920, 1080], &Default::default(), |w, h, rgba| {
            assert_eq!((w, h), (128, 64));
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            Ok(91)
        })
        .unwrap();
        assert_eq!(atlas.handle, 91);
        assert_eq!(atlas.coverage.dimensions(), (128, 64));
        for font in &fonts {
            assert_eq!(font.glyphs[&u16::from(b'H')].page, 91);
            assert_eq!(font.glyphs[&('Ä' as u16)].page, 91);
            assert!(font.width(&[u16::from(b'H'), u16::from(b'O'), u16::from(b'T'), u16::from(b'H')], 1., 0.) > 0.);
        }

        // Real GPU upload errors must still be reported rather than hidden.
        let err = ScreenArt::hud_fonts(root.path(), [1920, 1080], &Default::default(), |_, _, _| {
            Err("gpu upload failed".into())
        })
        .err()
        .unwrap();
        assert!(err.contains("gpu upload failed"));
    }
}
