//! The built-in 5x7 bitmap font drawn before any prepared font exists: the loading screen's and,
//! when a battle's font catalog has no usable atlas, the HUD's.
use bfe_render::interface::{Font, Glyph};
use bfe_shell::render::ShellFonts;
use std::collections::HashMap;

/// Generates a 128x64 RGBA texture containing a crisp 5x7 ASCII bitmap font
/// (`0x20..=0x5F`, 16 columns x 4 rows of 8x16 cells) and a matching [`ShellFonts`]
/// table so `draw_loading` can render readable text before
/// `common/common.json` exists on disk.
pub fn build_fallback_ascii_font(page_handle: u32) -> (Vec<u8>, u32, u32, ShellFonts) {
    const TEX_W: u32 = 128;
    const TEX_H: u32 = 64;
    const CELL_W: u32 = 8;
    const CELL_H: u32 = 16;

    // Rasterize each 5x7 glyph bitmap into its 8x16 cell in the 128x64 RGBA8 texture.
    let mut rgba = vec![0u8; (TEX_W * TEX_H * 4) as usize];
    for code in 0x20u8..=0x5Fu8 {
        let idx = (code - 0x20) as u32;
        let col = idx % 16;
        let row = idx / 16;
        let base_x = col * CELL_W + 1;
        let base_y = row * CELL_H + 4;
        let bitmap = glyph_5x7(code as char);
        for (ry, bits) in bitmap.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 != 0 {
                    let px = base_x + rx;
                    let py = base_y + ry as u32;
                    let off = ((py * TEX_W + px) * 4) as usize;
                    rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
    }

    // Build scaled `Font` glyph tables mapping both uppercase and lowercase ASCII to the atlas.
    let make_font = |scale: f64, line_h: f64| -> Font {
        let mut glyphs = HashMap::new();
        for code in 0x20u16..=0x7Eu16 {
            let mapped = if (0x61..=0x7A).contains(&code) {
                code - 32
            } else {
                code.clamp(0x20, 0x5F)
            };
            let idx = (mapped - 0x20) as u32;
            let col = idx % 16;
            let row = idx / 16;
            let u0 = (col * CELL_W) as f64 / TEX_W as f64;
            let v0 = (row * CELL_H) as f64 / TEX_H as f64;
            let u1 = ((col + 1) * CELL_W) as f64 / TEX_W as f64;
            let v1 = ((row + 1) * CELL_H) as f64 / TEX_H as f64;
            glyphs.insert(
                code,
                Glyph {
                    page: page_handle,
                    advance: 7.0 * scale,
                    bounds: [0.0, -10.0 * scale, 7.0 * scale, 4.0 * scale],
                    uv: [u0, v0, u1, v1],
                },
            );
        }
        Font {
            height: line_h,
            glyphs,
            own: None,
        }
    };

    let fonts = ShellFonts {
        large: make_font(2.0, 26.0),
        medium: make_font(1.5, 20.0),
        small: make_font(1.2, 16.0),
        tiny: make_font(1.0, 14.0),
    };
    (rgba, TEX_W, TEX_H, fonts)
}

/// Returns the 7-row 5-bit scanline pattern for an uppercase ASCII character in the fallback font.
///
/// Each element of the returned `[u8; 7]` array encodes one 5-pixel horizontal row
/// (`bit 4` = leftmost pixel, `bit 0` = rightmost pixel).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        // Uppercase Latin letters A..Z.
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        // Decimal digits 0..9.
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        // Punctuation and status symbols.
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ',' => [0, 0, 0, 0, 0b00100, 0b00100, 0b01000],
        ':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '/' => [0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '%' => [0b11001, 0b11010, 0b00100, 0b00100, 0b01011, 0b10011, 0],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        _ => [0; 7],
    }
}

/// Built-in 5x7 ASCII + Latin-1 fallback HUD fonts with top-down line-box metrics
/// matching `core.lvl` (`18 / 21 / 23 / 28`), used only when a prepared font catalog
/// cannot supply any backed bitmap atlas.
pub(crate) fn hud_fonts() -> (bfe_render::texture_image::Image, [Font; 4]) {
    let (rgba, width, height, _) = build_fallback_ascii_font(2);
    let tex_w = f64::from(width);
    let tex_h = f64::from(height);
    let uv_for = |ascii: u8| -> [f64; 4] {
        let idx = u32::from(ascii.clamp(0x20, 0x5F) - 0x20);
        let col = idx % 16;
        let row = idx / 16;
        [
            f64::from(col * 8) / tex_w,
            f64::from(row * 16 + 3) / tex_h,
            f64::from(col * 8 + 7) / tex_w,
            f64::from(row * 16 + 12) / tex_h,
        ]
    };
    let make_font = |line_height: f64, advance: f64, w: f64, y0: f64, y1: f64| -> Font {
        let mut glyphs = HashMap::with_capacity(192);
        // Space advances the pen without emitting a quad.
        glyphs.insert(
            0x20,
            Glyph {
                page: 2,
                advance,
                bounds: [0., 0., 0., 0.],
                uv: [0.; 4],
            },
        );
        let mut insert = |code: u16, ascii: u8| {
            glyphs.insert(
                code,
                Glyph {
                    page: 2,
                    advance,
                    bounds: [0., y0, w, y1],
                    uv: uv_for(ascii),
                },
            );
        };
        for code in 0x21u8..=0x7Eu8 {
            let mapped = match code {
                b'a'..=b'z' => code - 32,
                b'`' => b'\'',
                b'{' => b'[',
                b'|' => b'I',
                b'}' => b']',
                b'~' => b'-',
                _ => code,
            };
            insert(u16::from(code), mapped);
        }
        // Common localized Latin-1 letters and punctuation so non-English HUD labels stay legible.
        for (code, ascii) in [
            (0x00A1u16, b'!'), (0x00B0, b'*'), (0x00BF, b'?'),
            (0x00C0, b'A'), (0x00C1, b'A'), (0x00C2, b'A'), (0x00C3, b'A'), (0x00C4, b'A'), (0x00C5, b'A'), (0x00C6, b'A'),
            (0x00C7, b'C'),
            (0x00C8, b'E'), (0x00C9, b'E'), (0x00CA, b'E'), (0x00CB, b'E'),
            (0x00CC, b'I'), (0x00CD, b'I'), (0x00CE, b'I'), (0x00CF, b'I'),
            (0x00D0, b'D'), (0x00D1, b'N'),
            (0x00D2, b'O'), (0x00D3, b'O'), (0x00D4, b'O'), (0x00D5, b'O'), (0x00D6, b'O'), (0x00D8, b'O'),
            (0x00D9, b'U'), (0x00DA, b'U'), (0x00DB, b'U'), (0x00DC, b'U'),
            (0x00DD, b'Y'), (0x00DF, b'S'),
            (0x00E0, b'A'), (0x00E1, b'A'), (0x00E2, b'A'), (0x00E3, b'A'), (0x00E4, b'A'), (0x00E5, b'A'), (0x00E6, b'A'),
            (0x00E7, b'C'),
            (0x00E8, b'E'), (0x00E9, b'E'), (0x00EA, b'E'), (0x00EB, b'E'),
            (0x00EC, b'I'), (0x00ED, b'I'), (0x00EE, b'I'), (0x00EF, b'I'),
            (0x00F0, b'D'), (0x00F1, b'N'),
            (0x00F2, b'O'), (0x00F3, b'O'), (0x00F4, b'O'), (0x00F5, b'O'), (0x00F6, b'O'), (0x00F8, b'O'),
            (0x00F9, b'U'), (0x00FA, b'U'), (0x00FB, b'U'), (0x00FC, b'U'),
            (0x00FD, b'Y'), (0x00FF, b'Y'),
            (0x0152, b'O'), (0x0153, b'O'), (0x0178, b'Y'),
            (0x2013, b'-'), (0x2014, b'-'), (0x2018, b'\''), (0x2019, b'\''),
            (0x201C, b'"'), (0x201D, b'"'), (0xFFFD, b'?'),
        ] {
            insert(code, ascii);
        }
        Font {
            height: line_height,
            glyphs,
            own: None,
        }
    };
    let fonts = [
        make_font(18., 7., 7., 3., 12.),
        make_font(21., 9., 9., 3., 15.),
        make_font(23., 10., 10., 3., 16.),
        make_font(28., 13., 13., 3., 20.),
    ];
    (bfe_render::texture_image::Image { width, height, rgba }, fonts)
}
