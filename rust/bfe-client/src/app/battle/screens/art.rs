//! Texture handles and horizontal font roles for the duration of an admitted battle.
use super::Surface;
use bfe_battle_ui::{
    battle2::{BattleView, Screens},
    HudBatchSurface,
};
use bfe_render::{
    hud_model2::catalog::{child, Catalog},
    interface::{Asset, Batch, Font},
};
use bfe_shell::render::ShellFonts;
use std::{collections::HashMap, fs::File, io::Read, path::Path};

pub(super) fn read_image(path: &Path) -> Result<bfe_render::texture_image::Image, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take((64 << 20) + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 64 << 20 {
        return Err("oversized battle image".into());
    }
    bfe_render::texture_image::decode_png(&bytes, 4096)
}

pub struct ScreenArt {
    textures: HashMap<String, u32>,
    pub(super) assets: HashMap<u32, Asset>,
    /// The game's own HUD fonts.
    pub(super) fonts: [Font; 4],
    pub(super) solid: u32,
}

impl ScreenArt {
    pub fn bitmap_fonts(
        root: &Path,
        upload: impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<ShellFonts, String> {
        Self::battle_fonts(root, None, upload)
    }

    pub(super) fn battle_fonts(
        root: &Path,
        companion_height: Option<i32>,
        mut upload: impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<ShellFonts, String> {
        // Choose the tier at admission. Resize resamples the atlas while keeping
        // advances and wrapping stable for the duration of this battle.
        let path = companion_height.and_then(|height| {
            [(2160, "4k"), (1440, "2k"), (0, "default")].into_iter()
                .filter(|(minimum, _)| height >= *minimum)
                .find_map(|(_, tier)| child(root, &format!("common/hud/fonts/{tier}.json")).ok())
        }).map_or_else(|| child(root, "common/common.json"), Ok)?;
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
        for url in source.pages.values() {
            let relative = url.strip_prefix('/').unwrap_or(url);
            let path = child(root, relative)?;
            let page = upload(&path).map_err(|err| format!("battle font {relative}: {err}"))?;
            pages.insert(url.as_str(), page);
        }
        let fonts =
            crate::app::shell::ShellHost::load_fonts(&source, &mut |url| pages.get(url).copied());
        for font in [&fonts.tiny, &fonts.small, &fonts.medium, &fonts.large] {
            if font.glyphs.is_empty() || font.glyphs.values().any(|g| g.page <= 1) {
                return Err("missing bitmap glyph atlas in battle font catalog".into());
            }
        }
        Ok(fonts)
    }

    pub fn load(
        catalog: &Catalog,
        fonts: [Font; 4],
        solid: u32,
        mut upload: impl FnMut(&Path) -> Result<(u32, u32, u32), String>,
    ) -> Result<Self, String> {
        let mut art = Self {
            textures: HashMap::with_capacity(catalog.textures.len()),
            assets: HashMap::with_capacity(catalog.textures.len()),
            fonts,
            solid,
        };
        for (name, path) in &catalog.textures {
            art.insert(name.clone(), upload(path)?);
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
}
