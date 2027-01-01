//! The art the loading screens' looks draw with (`bfe_shell::render::LoadingSkin`):
//! pictures made for the looks, and the 2005 game's lettering and lamps for the
//! Battlefront II look on any map. Read once, when a loading screen first needs it.
use super::*;
use bfe_shell::{
    loading2::{prepared::PreparedLamps, LoadingColours},
    render::{skin_pictures, LoadingSkin, SkinTextures, StockArt},
};
use std::io::Read;

/// The 2005 game's loading art from its prepared folder.
struct Stock {
    fonts: ShellFonts,
    lamp: u32,
    floor: f64,
    colours: LoadingColours,
}

#[derive(Default)]
pub(super) struct LoadingArt {
    made: SkinTextures,
    /// `None` until first asked for; `Some(None)` when it cannot be read.
    stock: Option<Option<Stock>>,
}

impl LoadingArt {
    /// The loading screen's skin under `theme`. `square` is the 2004 game's light picture.
    pub(super) fn skin<'a>(&'a self, theme: &str, square: u32) -> LoadingSkin<'a> {
        LoadingSkin {
            look: LookId::from_theme(Some(theme)),
            stock: self.stock.as_ref().and_then(Option::as_ref).map(|stock| StockArt {
                fonts: &stock.fonts,
                lamp: stock.lamp,
                colours: stock.colours,
                lamp_floor: stock.floor,
            }),
            made: self.made,
            square,
        }
    }

    /// Draw the letters beyond the game's font for a window `height` pixels high.
    pub(super) fn resize(&mut self, height: i32) {
        if let Some(Some(stock)) = &mut self.stock {
            stock.fonts.set_unit(f64::from(height) / 768.);
        }
    }

    /// Forgets the 2005 art when other content replaces the one it was read from; its
    /// textures go with the rest of that content's.
    pub(super) fn forget_stock(&mut self) {
        self.stock = None;
    }
}

/// Whether the map's level picture under `root` is the one of the game's own content.
fn same_level_picture(map: &ShellMap, root: &Path, game: &Path) -> bool {
    let Some(level) = map.load.as_ref().and_then(|load| load.stages.last()) else { return true };
    let read = |dir: &Path| {
        let path = Library::new(dir, false, 4096, 0).ok()?.path(&level.url).ok()?;
        bfe_content::files::read_file(&path, 16 << 20).ok()
    };
    root == game || read(root).is_some_and(|picture| read(game).as_ref() == Some(&picture))
}

#[test]
fn only_a_mods_own_level_picture_keeps_its_place() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    for (dir, picture) in dirs.iter().zip([b"game", b"game", b"mods"]) {
        std::fs::write(dir.path().join("level.png"), picture).unwrap();
    }
    let map = |load| serde_json::from_value::<ShellMap>(serde_json::json!({
        "family": "swbf1", "id": "far1", "name": "Far", "eras": {}, "load": load,
    })).unwrap();
    let shown = map(serde_json::json!({"planet": null, "planet_key": null, "stages": [{"url": "/level.png", "target": null}]}));
    let [game, copy, changed] = dirs.each_ref().map(|dir| dir.path());
    assert!(same_level_picture(&shown, game, game) && same_level_picture(&shown, copy, game));
    assert!(!same_level_picture(&shown, changed, game));
    std::fs::remove_file(copy.join("level.png")).unwrap();
    std::fs::remove_file(game.join("level.png")).unwrap();
    assert!(!same_level_picture(&shown, copy, game));
    assert!(same_level_picture(&map(serde_json::Value::Null), changed, game));
}

impl ShellHost {
    /// Called before a loading screen is first drawn.
    pub(super) fn prepare_loading_art(&mut self) {
        if self.loading_art.made == SkinTextures::default() {
            let [segment, accent, eternal_panel, blue_panel] = skin_pictures().map(|picture| {
                // Generated art lives as long as the shell.
                Self::loading_picture(
                    &mut self.core, &mut self.native_images, [picture.width, picture.height], &picture.rgba,
                ).map_or(0, |(handle, _)| handle)
            });
            self.loading_art.made = SkinTextures { segment, accent, eternal_panel, blue_panel };
        }
        if LookId::from_theme(Some(&self.app.settings.menu_theme)) != LookId::Bf2 || self.loading_art.stock.is_some() {
            return;
        }
        // Without the 2005 game's content there is nothing to read.
        let Some(root) = self.content_dir.clone() else { return };
        let root = crate::app::instant::content_root(&root, GameFamily::Swbf2).into_owned();
        if !root.join("common/shell/load2.json").is_file() {
            self.loading_art.stock = Some(None);
            return;
        }
        let stock = self.read_stock_loading(&root).inspect_err(|err| {
            eprintln!("battle loading: the Battlefront II lettering is not available: {err}");
        });
        self.loading_art.stock = Some(stock.ok());
    }

    /// The game's own level picture is a dim view under its blue grid. The Battlefront (2004) look
    /// keeps it; the other looks end on a frame of the map's flyover, decoded beside the screen. A
    /// mod's own level picture stays in every look.
    pub(super) fn request_level_view(&mut self, map: Option<&ShellMap>, root: Option<&Path>) {
        self.level_view = None;
        if LookId::from_theme(Some(&self.app.settings.menu_theme)) == LookId::Bf1 {
            return;
        }
        let Some(map) = map.filter(|map| map.family == GameFamily::Swbf1 && map.mod_id.is_none()) else { return };
        // Online stage metadata may come from an overlay without the menu's mod id.
        let Some(url) = self.app.data.map_pictures.get(&map.prefixed_id()) else { return };
        let Some((source, _)) = self.app.data.picture_movies.get(url) else { return };
        let source = source.clone();
        let compare = root.zip(self.content_dir.as_deref()).filter(|(dir, game)| dir != game)
            .map(|(dir, game)| (map.clone(), dir.to_owned(), game.to_owned()));
        let (send, receive) = std::sync::mpsc::channel();
        self.level_view = Some(receive);
        let shape = self.layout_size.map(|side| u32::try_from(side).unwrap_or(1));
        let _ = std::thread::Builder::new().name("bfe-level-view".into()).spawn(move || {
            if compare.is_some_and(|(map, dir, game)| !same_level_picture(&map, &dir, &game)) {
                return;
            }
            if let Some(view) = bfe_shell::movies::still(&source) {
                let _ = send.send(view.cropped(shape[0], shape[1]));
            }
        });
    }

    /// Puts the decoded frame in the last picture's place, or in the plain backdrop's when the map
    /// has no loading pictures.
    pub(super) fn take_level_view(&mut self) {
        let Some(waiting) = &self.level_view else { return };
        let view = match waiting.try_recv() {
            Ok(view) => view,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.level_view = None;
                return;
            }
        };
        self.level_view = None;
        let Ok((handle, texture)) =
            Self::loading_picture(&mut self.core, &mut self.native_images, [view.width, view.height], &view.rgba)
        else { return };
        let stage = StageTexture { texture: handle, width: view.width.into(), height: view.height.into(), target: None };
        match self.textures.loading_stages.last_mut() {
            Some(level) => *level = stage,
            None => self.textures.loading_stages.push(stage),
        }
        // No map's id: the next load reads its pictures again, whichever look it is drawn in.
        let (id, made) = self.stage_map.get_or_insert_with(Default::default);
        id.clear();
        made.push(texture);
    }

    fn read_stock_loading(&mut self, root: &Path) -> Result<Stock, String> {
        let library = Library::new(root, false, 2048, 0)?;
        let manifest = std::fs::File::open(library.path("common/shell/load2.json")?)
            .map_err(|e| format!("2005 loading manifest: {e}"))?;
        let lamps = PreparedLamps::read(manifest)?;
        let (core, native, made) = (&mut self.core, &mut self.native_images, &mut self.content_textures);
        let mut upload = |path: &Path| -> Result<(u32, u32, u32), String> {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take((20 << 20) + 1).read_to_end(&mut bytes))
                .map_err(|e| e.to_string())?;
            if bytes.len() > 20 << 20 {
                return Err("oversized loading picture".into());
            }
            let image = bfe_render::texture_image::decode_png(&bytes, 2048)?;
            let (handle, texture) =
                Self::loading_picture(core, native, [image.width, image.height], &image.rgba)?;
            made.push(texture);
            Ok((handle, image.width, image.height))
        };
        let fonts = crate::app::battle::screens::ScreenArt::bitmap_fonts(root, &mut upload);
        let lamp = lamps
            .led
            .as_deref()
            .and_then(|led| library.path(&format!("common/shell/{led}")).ok())
            .and_then(|path| upload(&path).ok())
            .map_or(0, |(handle, _, _)| handle);
        let mut fonts = fonts?;
        fonts.complete(glyph_page::SHELL, HUD_WEIGHT, f64::from(self.size[1]) / 768.);
        Ok(Stock { fonts, lamp, floor: lamps.floor, colours: lamps.colours })
    }
}
