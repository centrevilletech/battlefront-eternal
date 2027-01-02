//! Texture handles and horizontal font roles for the duration of an admitted battle.
use super::Surface;
use bfe_battle_ui::{
    battle2::{BattleView, Screens},
    HudBatchSurface,
};
use bfe_render::{
    hud_model2::catalog::{child, Catalog},
    interface::{Asset, Batch, Font, Glyph},
};
use bfe_shell::render::ShellFonts;
use std::{collections::HashMap, fs::File, io::Read, path::Path};

pub(super) fn read_image(path: &Path) -> Result<bfe_render::texture_image::Image, String> {
    read_png(path, 64 << 20, 4096)
}

fn read_png(path: &Path, limit: u32, side: u32) -> Result<bfe_render::texture_image::Image, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take((limit + 1).into()).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit as usize {
        return Err("oversized battle image".into());
    }
    bfe_render::texture_image::decode_png(&bytes, side)
}

/// A flat projection retains the diffuse alpha. Turned projections are opaque before
/// resolving four samples per texel. Probe only the sizes written by the equipment tool.
pub(super) fn was_flat(path: &Path) -> bool {
    read_png(path, 2 << 20, 513).is_ok_and(|image| {
        image.rgba.iter().skip(3).step_by(4).any(|&a| !matches!(a, 0 | 64 | 128 | 191 | 255))
    })
}

/// Read a battle picture, laying down a weapon that stands on end ([`Catalog::lay_down`]).
pub(super) fn read_laid(path: &Path, turn: Option<bool>) -> Result<bfe_render::texture_image::Image, String> {
    match turn {
        Some(ahead_right) => Ok(lay_down(&read_png(path, 2 << 20, 513)?, ahead_right)),
        None => read_image(path),
    }
}

/// Swap a weapon picture's axes so its upper end points right (or left). It becomes solid like
/// every turned weapon: an upright one keeps its texture's alpha, which is often its gloss.
fn lay_down(image: &bfe_render::texture_image::Image, ahead_right: bool) -> bfe_render::texture_image::Image {
    let (width, height) = (image.width as usize, image.height as usize);
    let mut rgba = Vec::with_capacity(image.rgba.len());
    for y in 0..width {
        for x in 0..height {
            let row = if ahead_right { height - 1 - x } else { x };
            let at = 4 * (row * width + width - 1 - y);
            let [r, g, b, a] = [0, 1, 2, 3].map(|i| image.rgba[at + i]);
            rgba.extend([r, g, b, if a > 0 { 255 } else { 0 }]);
        }
    }
    bfe_render::texture_image::Image { width: image.height, height: image.width, rgba }
}

/// A weapon's picture for the class cards.
pub(super) fn card_picture(path: &Path, turn: Option<bool>) -> slint::Image {
    if turn.is_none() {
        return slint::Image::load_from_path(path).unwrap_or_default();
    }
    read_laid(path, turn).map_or_else(|_| slint::Image::default(), |image| {
        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&image.rgba, image.width, image.height))
    })
}

pub struct ScreenArt {
    textures: HashMap<String, u32>,
    pub(super) assets: HashMap<u32, Asset>,
    /// The game's own HUD fonts.
    pub(in crate::app::battle) fonts: [Font; 4],
    pub(super) solid: u32,
}

impl ScreenArt {
    pub fn bitmap_fonts(
        root: &Path,
        upload: impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<ShellFonts, String> {
        Self::battle_fonts(root, None, upload)
    }

    pub(super) fn load_battle_font_catalog(
        root: &Path,
        relative_catalog: &str,
        upload: &mut impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<ShellFonts, String> {
        let path = child(root, relative_catalog)?;
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|f| f.take((16 << 20) + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if bytes.len() > 16 << 20 {
            return Err("oversized battle font catalog".into());
        }
        let common = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let source = bfe_shell::data::read_shell_data(None, Some(&common), None);
        if source.pages.len() > 32 {
            return Err("too many battle font pages".into());
        }
        let mut pages = HashMap::new();
        let mut page_errors = Vec::new();
        for url in source.pages.values() {
            if pages.contains_key(url.as_str()) {
                continue;
            }
            let relative = url.strip_prefix('/').unwrap_or(url);
            match child(root, relative) {
                Ok(page_path) => match upload(&page_path) {
                    Ok(page) => {
                        pages.insert(url.as_str(), page);
                    }
                    Err(err) => page_errors.push(format!("battle font {relative}: {err}")),
                },
                Err(err) => page_errors.push(format!("battle font {relative}: {err}")),
            }
        }
        let mut fonts =
            crate::app::shell::ShellHost::load_fonts(&source, &mut |url| pages.get(url).copied());
        if !crate::app::shell::ShellHost::sanitize_shell_fonts("battle fonts", &mut fonts) {
            if let Some(first) = page_errors.into_iter().next() {
                return Err(first);
            }
            return Err(format!(
                "missing bitmap glyph atlas in battle font catalog ({relative_catalog})"
            ));
        }
        for err in page_errors {
            eprintln!("battle fonts ({relative_catalog}): {err}");
        }
        Ok(fonts)
    }

    fn battle_fonts(
        root: &Path,
        companion_height: Option<i32>,
        mut upload: impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<ShellFonts, String> {
        Self::try_battle_font_catalogs(root, companion_height, |rel| {
            Self::load_battle_font_catalog(root, rel, &mut upload)
        })
    }

    pub(super) fn try_battle_font_catalogs<T>(
        root: &Path,
        companion_height: Option<i32>,
        mut load: impl FnMut(&str) -> Result<T, String>,
    ) -> Result<T, String> {
        // Choose the tier at admission. Resize resamples the atlas while keeping
        // advances and wrapping stable for the duration of this battle.
        let mut candidates: Vec<String> = companion_height
            .into_iter()
            .flat_map(|height| {
                [(2160, "4k"), (1440, "2k"), (0, "default")]
                    .into_iter()
                    .filter(move |(minimum, _)| height >= *minimum)
                    .map(|(_, tier)| format!("common/hud/fonts/{tier}.json"))
                    .filter(|rel| child(root, rel).is_ok())
            })
            .collect();
        candidates.push("common/common.json".to_owned());

        let mut last_err = None;
        for (index, rel) in candidates.iter().enumerate() {
            match load(rel) {
                Ok(fonts) => return Ok(fonts),
                Err(err) => {
                    if index + 1 < candidates.len() {
                        eprintln!("battle fonts: {rel}: {err}; trying next font catalog");
                    }
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "missing bitmap glyph atlas in battle font catalog".into()))
    }

    /// Built-in 5x7 ASCII + Latin-1 fallback HUD fonts with top-down line-box metrics
    /// matching `core.lvl` (`18 / 21 / 23 / 28`), used only when a prepared font catalog
    /// cannot supply any backed bitmap atlas.
    pub(crate) fn fallback_hud_fonts() -> (bfe_render::texture_image::Image, [Font; 4]) {
        let (rgba, width, height, _) = crate::app::startup::build_fallback_ascii_font(2);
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

    pub fn load(
        catalog: &Catalog,
        fonts: [Font; 4],
        solid: u32,
        mut upload: impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<Self, String> {
        crate::loading_work::finish(Self::load_paced(catalog, fonts, solid, |path, _, _| upload(path)))
    }

    /// Resolve map overrides before allocating textures. Several HUD names
    /// can share a prepared PNG. Upload each orientation only once.
    /// A loading frame can draw between uploads, invalidating cached GL state.
    pub(super) async fn load_paced(
        catalog: &Catalog,
        fonts: [Font; 4],
        solid: u32,
        mut upload: impl FnMut(&Path, Option<bool>, bool) -> Result<(u32, u32, u32), String>,
    ) -> Result<Self, String> {
        let mut art = Self {
            textures: HashMap::with_capacity(catalog.textures.len()),
            assets: HashMap::with_capacity(catalog.textures.len()),
            fonts,
            solid,
        };
        let mut images = HashMap::with_capacity(catalog.textures.len());
        for (name, path) in &catalog.textures {
            let turn = catalog.laid.get(name).copied();
            let key = (path.as_path(), turn);
            let image = match images.get(&key) {
                Some(&image) => image,
                None => {
                    let resumed = crate::loading_work::checkpoint().await;
                    let image = upload(path, turn, resumed)?;
                    images.insert(key, image);
                    image
                }
            };
            art.insert(name.clone(), image);
        }
        Ok(art)
    }

    /// Register a picture made during the battle (the Enhanced reticle's sharp pictures), by its
    /// asset alone: the HUD draws it by that asset, never by name.
    pub fn register(&mut self, (handle, w, h): (u32, u32, u32)) {
        self.assets.insert(
            handle,
            Asset {
                texture: handle as i32,
                width: w.into(),
                height: h.into(),
                ready: true,
            },
        );
    }

    /// Register an admitted bitmap or a side model's projected icon.
    pub fn insert(&mut self, name: String, (handle, w, h): (u32, u32, u32)) {
        self.textures.insert(name, handle);
        self.assets.insert(
            handle,
            Asset {
                texture: handle as i32,
                width: w.into(),
                height: h.into(),
                ready: true,
            },
        );
    }

    /// The battle texture admitted under `name`.
    pub fn handle(&self, name: &str) -> Option<u32> {
        self.textures.get(name).copied()
    }

    /// Whether a HUD mesh alias or bitmap name resolves to an uploaded battle texture.
    pub fn has_mesh_art(&self, catalog: &Catalog, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        let has = |key: &str| {
            catalog.meshes.get(key).map_or_else(
                || self.textures.contains_key(key),
                |mapped| self.textures.contains_key(mapped),
            )
        };
        if has(name) {
            return true;
        }
        if name.bytes().any(|b| b.is_ascii_uppercase()) {
            let lower = name.to_ascii_lowercase();
            return has(&lower);
        }
        false
    }

    /// Leave the bottom strip to the 2005 control hints. Keep the line
    /// between the two team counters, including longer diagnostic labels.
    /// The flight mouse aim's cursor over the 2005 HUD (the 2004 HUD draws its own).
    pub(in crate::app::battle) fn draw_mouse_aim(&self, batch: &mut Batch, size: [i32; 2], reticle: [f64; 2], cursor: [f64; 2]) {
        let first = batch.count;
        let aspect = f64::from(size[0]) / f64::from(size[1].max(1));
        batch.mouse_aim(768., aspect, reticle, cursor, self.solid);
        batch.mark(first, bfe_render::interface::Anchor::Aim(reticle));
    }

    pub(in crate::app::battle) fn draw_stats(&self, batch: &mut Batch, text: &[u16]) {
        use bfe_render::interface::{Anchor, Instrument};
        let font = &self.fonts[0];
        if text.is_empty() || font.height <= 0. {
            return;
        }
        let at = bfe_render::interface::anchor(0.5, 0., false, 768.);
        let mut scale = 13. / font.height;
        let width = font.width(text, scale, scale);
        if width <= 0. {
            return;
        }
        if width > 285. {
            scale *= 285. / width;
        }
        let half = font.width(text, scale, scale) * 0.5 + 5.;
        let first = batch.count;
        batch.quad(
            at,
            [-half, 4., half, 22.],
            self.solid,
            bfe_render::interface::UV,
            [0., 0., 0., 0.66],
            0.,
            0,
        );
        font.draw(batch, at, 0., 6., text, [1.; 4], 2, scale, scale, 0.);
        batch.mark(first, Anchor::Instrument(Instrument::Performance, [1024., 768.]));
    }

    /// Append the overlay to a world frame without allocating or retaining a battle observation.
    pub fn draw(
        &self,
        screens: &mut Screens,
        batch: &mut Batch,
        view: &BattleView<'_>,
        viewport: [f64; 2],
        fraction: f32,
        sharp: Option<&mut super::SharpArt>,
    ) {
        let mut hud = HudBatchSurface::new(768., batch, &self.fonts, &[]);
        hud.aspect = viewport[0] / viewport[1].max(1.);
        hud.textures = Some(&self.textures);
        screens.draw(
            &mut Surface {
                hud,
                solid: self.solid,
                assets: &self.assets,
                sharp,
            },
            view,
            viewport,
            fraction,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mission_stats_append_to_the_hud_only_when_requested() {
        use bfe_render::interface::Glyph;
        let mut art = ScreenArt {
            textures: HashMap::new(),
            assets: HashMap::new(),
            fonts: Default::default(),
            solid: 2,
        };
        let mut batch = Batch::new();
        let digit = u16::from(b'6');
        art.draw_stats(&mut batch, &[digit]);
        assert_eq!(batch.count, 0);
        art.fonts[0].glyphs.insert(
            digit,
            Glyph {
                page: 3,
                advance: 8.,
                bounds: [0., 1., 7., 10.],
                ..Default::default()
            },
        );
        art.draw_stats(&mut batch, &[digit, digit]);
        assert_eq!(batch.count, 3);
        art.draw_stats(&mut batch, &[]);
        assert_eq!(batch.count, 3);
    }

    #[test]
    fn companion_tiers_keep_advances_and_original_keeps_library_pages() {
        let root = tempfile::tempdir().unwrap();
        let common = root.path().join("common");
        std::fs::create_dir_all(common.join("hud/fonts")).unwrap();
        std::fs::write(common.join("ink.png"), []).unwrap();
        for (name, width) in [("common", 5), ("hud/fonts/default", 6), ("hud/fonts/2k", 7), ("hud/fonts/4k", 8)] {
            let font = serde_json::json!({"pages":["ink"],"glyphs":[[233,0,width,0,6,0,9,0,0,1,1]]});
            let data = serde_json::json!({"textures":{"ink":"ink.png"}, "fonts":{
                "gamefont_tiny":font, "gamefont_small":font, "gamefont_medium":font, "gamefont_large":font}});
            std::fs::write(common.join(format!("{name}.json")), data.to_string()).unwrap();
        }
        let width = |height| {
            ScreenArt::battle_fonts(root.path(), height, |_| Ok((73, 8, 8))).unwrap()
                .medium.width(&[233, 233], 1., 0.)
        };
        assert_eq!(width(None), 10.);
        assert_eq!(width(Some(1080)), 12.);
        assert_eq!(width(Some(1440)), 14.);
        assert_eq!(width(Some(2160)), 16.);
        std::fs::remove_file(common.join("hud/fonts/4k.json")).unwrap();
        assert_eq!(width(Some(2160)), 14.);
    }

    #[test]
    fn bitmap_pages_load_from_the_family_root_and_report_upload_errors() {
        let root = std::env::temp_dir().join(format!("bfe-font-pages-{}", std::process::id()));
        let common = root.join("common");
        std::fs::create_dir_all(&common).unwrap();
        let font = serde_json::json!({"pages":["ink"],"glyphs":[[63,0,8,0,6,0,9,0,0,1,1]]});
        let data = serde_json::json!({"textures":{"ink":"ink.png"}, "fonts":{
            "gamefont_tiny":font, "gamefont_small":font, "gamefont_medium":font, "gamefont_large":font}});
        std::fs::write(common.join("common.json"), data.to_string()).unwrap();
        let page = common.join("ink.png");
        std::fs::write(&page, []).unwrap();
        let expected_page = page.canonicalize().unwrap();
        let fonts = ScreenArt::bitmap_fonts(&root, |path| {
            assert_eq!(path, expected_page);
            Ok((73, 8, 8))
        })
        .unwrap();
        for f in [&fonts.tiny, &fonts.small, &fonts.medium, &fonts.large] {
            assert_eq!(f.glyphs[&63].page, 73);
        }
        assert!(ScreenArt::bitmap_fonts(&root, |_| Err("unreadable atlas".into())).is_err());
        std::fs::remove_file(&page).unwrap();
        assert!(ScreenArt::bitmap_fonts(&root, |_| panic!()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_localized_and_companion_font_catalogs_recover_without_hiding_total_failure() {
        let root = tempfile::tempdir().unwrap();
        let common = root.path().join("common");
        std::fs::create_dir_all(common.join("hud/fonts")).unwrap();
        std::fs::write(common.join("ink.png"), []).unwrap();

        // Mixed-case role and texture name, blank space with sentinel page 255, partial
        // second page missing on disk, and only two roles populated.
        let small = serde_json::json!({
            "lineHeight": 21,
            "pages": ["Ink", "MissingPage"],
            "glyphs": [
                [65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 0.5, 0.5],
                [32, 255, 5, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0],
                [252, 1, 9, 0, 7, 2, 15, 0.0, 0.0, 0.5, 0.5]
            ]
        });
        let data = serde_json::json!({
            "textures": {"ink": "ink.png"},
            "fonts": {
                "GameFont_Small": small,
                "gamefont_super_tiny": {"pages": ["ink"], "glyphs": [[65, 0, 7, 0, 5, 2, 12, 0.0, 0.0, 0.5, 0.5]]}
            }
        });
        std::fs::write(common.join("common.json"), data.to_string()).unwrap();
        // Broken 4k companion catalog falls back to common/common.json.
        std::fs::write(
            common.join("hud/fonts/4k.json"),
            serde_json::json!({"textures": {}, "fonts": {}}).to_string(),
        )
        .unwrap();

        let fonts = ScreenArt::battle_fonts(root.path(), Some(2160), |_| Ok((41, 8, 8))).unwrap();
        assert_eq!(fonts.tiny.glyphs[&65].advance, 7.0);
        for role in [&fonts.small, &fonts.medium, &fonts.large] {
            assert_eq!(role.glyphs[&65].page, 41);
            assert_eq!(role.glyphs[&32].advance, 5.0);
            assert!(!role.glyphs.contains_key(&252));
        }

        // A catalog with zero backed glyphs still reports an explicit error.
        std::fs::write(
            common.join("common.json"),
            serde_json::json!({"textures": {}, "fonts": {}}).to_string(),
        )
        .unwrap();
        let err = ScreenArt::bitmap_fonts(root.path(), |_| Ok((41, 8, 8))).err().unwrap();
        assert!(err.contains("missing bitmap glyph atlas in battle font catalog"));
    }

    #[test]
    fn fallback_hud_fonts_use_top_down_metrics_and_cover_ascii_and_latin1() {
        let (image, fonts) = ScreenArt::fallback_hud_fonts();
        assert_eq!((image.width, image.height), (128, 64));
        assert_eq!(image.rgba.len(), (128 * 64 * 4) as usize);
        for font in &fonts {
            assert!(font.height >= 18.0);
            let space = font.glyphs[&32];
            assert!(space.advance > 0.0 && space.bounds[0] >= space.bounds[2]);
            for ch in ['A', 'z', '0', '?', 'Ä', 'ö', 'ü', 'ß', 'é', 'ñ', '\u{FFFD}'] {
                let g = font.glyphs[&(ch as u16)];
                assert!(g.bounds[0] < g.bounds[2] && g.bounds[1] >= 0.0 && g.bounds[3] <= font.height);
            }
        }
    }
}
