//! Rasterize the page theme's licensed Saira at content admission, never per frame.
use bfe_render::interface::{Font, Glyph};
use std::collections::HashMap;

pub fn atlas(bytes: &[u8]) -> Result<(Vec<u8>, Font), String> {
    let source = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
        .map_err(str::to_owned)?;
    // Coverage only: the texture reads it as white with this alpha.
    let mut pixels = vec![0; 1024 * 1024];
    let mut glyphs = HashMap::new();
    // The bundled Saira's Latin subset covers the screen's labels
    // and Western player names. Keep layout in baseline coordinates.
    let (mut x, mut y) = (4, 4);
    for code in (32..=255u16).chain([
        0x2013, 0x2014, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2026,
    ]) {
        let ch = char::from_u32(code as u32).unwrap();
        let (m, bitmap) = source.rasterize(ch, 64.);
        if x + m.width + 4 >= 1024 {
            x = 4;
            y += 92;
        }
        if y + m.height >= 1024 {
            return Err("page font atlas overflow".into());
        }
        for row in 0..m.height {
            for col in 0..m.width {
                pixels[(y + row) * 1024 + x + col] = bitmap[row * m.width + col];
            }
        }
        glyphs.insert(
            code,
            Glyph {
                page: 0,
                advance: m.advance_width as f64,
                bounds: [
                    m.xmin as f64,
                    -(m.ymin as f64) - m.height as f64,
                    (m.xmin + m.width as i32) as f64,
                    -(m.ymin as f64),
                ],
                uv: [
                    x as f64 / 1024.,
                    y as f64 / 1024.,
                    (x + m.width) as f64 / 1024.,
                    (y + m.height) as f64 / 1024.,
                ],
            },
        );
        x += m.width + 8;
    }
    Ok((
        pixels,
        Font {
            height: 64.,
            glyphs,
            own: None,
        },
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn saira_rasterizes_from_the_shipped_font_without_system_fonts() {
        let (pixels, font) =
            super::atlas(include_bytes!("../../assets/fonts/saira-700.ttf")).unwrap();
        assert!(font.glyphs[&('W' as u16)].advance > font.glyphs[&('I' as u16)].advance);
        assert_eq!(pixels.len(), 1024 * 1024);
        assert!(pixels.iter().any(|&a| a > 0));
        assert!(font.glyphs[&0x2026].advance > 0.);
    }

    // English pages keep every pixel they had before the other alphabets came: these are the
    // sums of preview 509's own pictures, widths and places, from its font files. On other
    // processors fontdue adds the same coverage up in another order, so a value may round apart.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn english_letters_are_the_ones_of_preview_509_to_the_pixel() {
        let sum = |bytes: &[u8]| {
            let (pixels, font) = super::atlas(bytes).unwrap();
            let codes = (32..=255u16).chain([0x2013, 0x2014, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2026]);
            let places = codes.flat_map(|code| {
                let g = &font.glyphs[&code];
                let [l, t, r, b] = g.bounds;
                [g.advance, l, t, r, b].map(|v| (v as f32 + 0.).to_le_bytes()) // +0.: no negative zero
            });
            places.flatten().chain(pixels).fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
        };
        for (bytes, before) in [
            (include_bytes!("../../assets/fonts/saira-700.ttf").as_slice(), 0x0f29_be3e),
            (include_bytes!("../../assets/fonts/saira-900.ttf").as_slice(), 0x422c_fa3d),
            (include_bytes!("../../assets/fonts/saira-800.ttf").as_slice(), 0xa253_a1b9),
            (include_bytes!("../../assets/fonts/saira-800-normal.ttf").as_slice(), 0x5a53_36cc),
            (include_bytes!("../../assets/fonts/saira-400.ttf").as_slice(), 0x3e12_975b),
            (include_bytes!("../../assets/fonts/saira-600.ttf").as_slice(), 0xb98d_c103),
            (include_bytes!("../../assets/fonts/saira-500.ttf").as_slice(), 0xb591_130b),
        ] {
            assert_eq!(sum(bytes), before);
        }
    }

    // A label's width as the page button lays it out (theme.slint, button.slint): glyph advances
    // with kerning, the look's letter spacing per glyph, and the button's side padding.
    fn button_width(font: &fontdue::Font, text: &str, size: f32, tracking: f32) -> f32 {
        let chars: Vec<char> = text.chars().collect();
        let mut width = 0.;
        for (i, &c) in chars.iter().enumerate() {
            width += font.metrics(c, size).advance_width + size * tracking;
            if let Some(&next) = chars.get(i + 1) {
                width += font.horizontal_kern(c, next, size).unwrap_or(0.);
            }
        }
        width + 2. * 1.4 * size
    }

    // The main menu's two rows to a line (button.slint's compact label, main.slint's column
    // and gap) keep their labels inside their half in every look at every window size.
    #[test]
    fn rows_sharing_a_line_keep_their_labels_inside_their_half() {
        let load = |bytes: &[u8]| fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
        let w700 = load(include_bytes!("../../assets/fonts/saira-700.ttf"));
        let w800 = load(include_bytes!("../../assets/fonts/saira-800.ttf"));
        let w800n = load(include_bytes!("../../assets/fonts/saira-800-normal.ttf"));
        let sizes: [(f32, f32); 10] = [
            (640., 360.), (640., 480.), (800., 600.), (1024., 768.), (1280., 720.), (1280., 800.),
            (1600., 900.), (1600., 1200.), (1920., 1080.), (2560., 1440.),
        ];
        for (vw, vh) in sizes {
            // The column is never narrower than this (its widest row only widens it).
            let column = f32::min(f32::max(f32::min(400., 0.3 * vw) - 16., 360.), 0.86 * vw - 16.);
            let half = (column - f32::max(6., f32::clamp(0.009 * vh, 3., 11.))) / 2.;
            let bf2_size = (2.2 * vh / 100.).clamp(15., 23.);
            for label in ["EXPORT CONTENT", "IMPORT CONTENT", "GAME CONTENT", "ADD A GAME"] {
                let bf2_label = bfe_ui::format_label(label, false, "en");
                // button_width pads 1.4 em a side; a compact button pads 0.6 em.
                let compact = |font: &fontdue::Font, text: &str, base: f32, tracking: f32| {
                    let size = base * 0.82;
                    button_width(font, text, size, f32::min(tracking, 0.12)) - 1.6 * size
                };
                for (look, width) in [
                    ("bf1", compact(&w700, label, 16., 0.16)),
                    ("eternal", compact(&w700, label, 16., 0.24)),
                    ("bf2", compact(&w800, &bf2_label, bf2_size, 0.02)),
                    ("bf2", compact(&w800n, &bf2_label, bf2_size, 0.02)),
                ] {
                    assert!(width <= half, "{label} in {look} at {vw}x{vh}: {width} > {half}");
                }
            }
        }
    }

    // Every exit row ("EXIT TO ENDEAVOUROS" is the longest) fits the main and pause menus' column
    // in every look at every window size: the column grows to its widest row up to 86vw - 16px.
    // A name that could not would be shown as LINUX instead.
    #[test]
    fn every_exit_label_fits_the_menu_column_at_every_size() {
        let load = |bytes: &[u8]| fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
        let w700 = load(include_bytes!("../../assets/fonts/saira-700.ttf"));
        let w800 = load(include_bytes!("../../assets/fonts/saira-800.ttf"));
        let w800n = load(include_bytes!("../../assets/fonts/saira-800-normal.ttf"));
        let sizes: [(f32, f32); 11] = [
            (640., 360.), (640., 480.), (800., 600.), (1024., 768.), (1280., 720.), (1280., 1024.),
            (1366., 768.), (1920., 1080.), (2560., 1080.), (2560., 1440.), (3840., 2160.),
        ];
        let mut widest = (0., String::new());
        for name in bfe_battle_ui::system_name::all_names() {
            let label = format!("EXIT TO {name}");
            for (vw, vh) in sizes {
                let column = 0.86 * vw - 16.;
                let bf2_size = (2.2 * vh / 100.).clamp(15., 23.);
                let bf2_label = bfe_ui::format_label(&label, false, "en");
                let looks = [
                    ("bf1", button_width(&w700, &label, 16., 0.16)),
                    ("eternal", button_width(&w700, &label, 16., 0.24)),
                    ("bf2", button_width(&w800, &bf2_label, bf2_size, 0.02)),
                    ("bf2", button_width(&w800n, &bf2_label, bf2_size, 0.02)),
                ];
                for (look, width) in looks {
                    assert!(width <= column, "{label} in {look} at {vw}x{vh}: {width} > {column}");
                    if width > widest.0 {
                        widest = (width, format!("{label} {look} {vw}x{vh}"));
                    }
                }
            }
        }
        eprintln!("widest exit row: {:.1}px ({})", widest.0, widest.1);
        // The main menu already shows PROFILE MANAGEMENT in the same column: for scale.
        eprintln!(
            "PROFILE MANAGEMENT, eternal look: {:.1}px",
            button_width(&w700, "PROFILE MANAGEMENT", 16., 0.24)
        );
    }
}
