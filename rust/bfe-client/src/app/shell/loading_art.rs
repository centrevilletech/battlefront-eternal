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
    textures: Vec<glow::Texture>,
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

    /// Drops the 2005 art when other content replaces the one it was read from.
    pub(super) fn forget_stock(&mut self, gl: &glow::Context) {
        for texture in self.stock.take().flatten().into_iter().flat_map(|stock| stock.textures) {
            unsafe { gl.delete_texture(texture) };
        }
    }
}

impl ShellHost {
    /// Called before a loading screen is first drawn.
    pub(super) fn prepare_loading_art(&mut self) {
        if self.loading_art.made == SkinTextures::default() {
            let [segment, accent, eternal_panel, blue_panel] = skin_pictures().map(|picture| {
                Self::upload_rgba(&self.core.gl, picture.width as i32, picture.height as i32, &picture.rgba)
                    .map_or(0, |texture| self.core.add_texture(texture))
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

    fn read_stock_loading(&mut self, root: &Path) -> Result<Stock, String> {
        let library = Library::new(root, false, 2048, 0)?;
        let manifest = std::fs::File::open(library.path("common/shell/load2.json")?)
            .map_err(|e| format!("2005 loading manifest: {e}"))?;
        let lamps = PreparedLamps::read(manifest)?;
        let mut textures = Vec::new();
        let core = &mut self.core;
        let mut upload = |path: &Path| -> Result<(u32, u32, u32), String> {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take((20 << 20) + 1).read_to_end(&mut bytes))
                .map_err(|e| e.to_string())?;
            if bytes.len() > 20 << 20 {
                return Err("oversized loading picture".into());
            }
            let image = bfe_render::texture_image::decode_png(&bytes, 2048)?;
            let texture = Self::upload_rgba(&core.gl, image.width as i32, image.height as i32, &image.rgba)?;
            textures.push(texture);
            Ok((core.add_texture(texture), image.width, image.height))
        };
        let fonts = crate::app::battle::screens::ScreenArt::bitmap_fonts(root, &mut upload);
        let lamp = lamps
            .led
            .as_deref()
            .and_then(|led| library.path(&format!("common/shell/{led}")).ok())
            .and_then(|path| upload(&path).ok())
            .map_or(0, |(handle, _, _)| handle);
        match fonts {
            Ok(fonts) => Ok(Stock { fonts, lamp, floor: lamps.floor, colours: lamps.colours, textures }),
            Err(err) => {
                for texture in textures {
                    unsafe { self.core.gl.delete_texture(texture) };
                }
                Err(err)
            }
        }
    }
}
