//! What the THEME selector's look draws a loading screen with. Each game keeps
//! its own screen's layout; the title, the loading word, the progress lights and
//! the tips panel take the selected look, whichever game's map is loading:
//! - Battlefront: the 2004 game's bitmap fonts and its square grey lights.
//! - Battlefront II: the 2005 game's bitmap fonts, text colours and round red lamps.
//! - Eternal: Saira text (drawn by the interface overlay) and cut-corner orange
//!   segments like the menu buttons.
//!
//! A look whose game is not installed falls back to the overlay's vector text and
//! the plain lights in that look's colours.

use super::ShellFonts;
use crate::loading::{mix_color_rgb, LookId};
use crate::loading2::LoadingColours;
use bfe_render::interface::{Batch, Color, Font, Matrix, UV};

/// The 2005 game's own loading art, from its prepared data.
#[derive(Clone, Copy)]
pub struct StockArt<'a> {
    pub fonts: &'a ShellFonts,
    /// The lamp picture (0 when it could not be read).
    pub lamp: u32,
    pub colours: LoadingColours,
    /// Light level of an unlit lamp.
    pub lamp_floor: f64,
}

/// Handles of the pictures made for the looks ([`skin_pictures`]), 0 until uploaded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkinTextures {
    pub segment: u32,
    pub accent: u32,
    pub eternal_panel: u32,
    pub blue_panel: u32,
}

/// Everything a loading screen takes from the selected look.
#[derive(Clone, Copy)]
pub struct LoadingSkin<'a> {
    pub look: LookId,
    pub stock: Option<StockArt<'a>>,
    pub made: SkinTextures,
    /// The 2004 game's square light (0 when not installed).
    pub square: u32,
}

impl From<LookId> for LoadingSkin<'_> {
    /// The look alone, with no game art: vector text and plain lights.
    fn from(look: LookId) -> Self {
        Self {
            look,
            stock: None,
            made: SkinTextures::default(),
            square: 0,
        }
    }
}

/// The bitmap fonts and colours a look letters a loading screen with.
pub struct Lettering<'a> {
    pub title: &'a Font,
    pub word: &'a Font,
    pub tip: &'a Font,
    /// The title's line top in the 2005 screen's 800 by 600 frame.
    pub title_top: f64,
    pub title_colour: Color,
    pub tip_colour: Color,
    /// Space between two tip lines beyond the font's line height.
    pub tip_leading: f64,
    /// The loading word is placed by its pen advance, not its painted pixels.
    pub word_by_advance: bool,
    word_colours: [Color; 2],
}

impl Lettering<'_> {
    /// The loading word's colour at `pulse` (0 to 1) of its blink.
    pub fn word_colour(&self, pulse: f64) -> Color {
        let [a, b] = self.word_colours;
        let t = pulse.clamp(0., 1.);
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
}

fn unit_colour([r, g, b, a]: [u8; 4]) -> Color {
    [r, g, b, a].map(|v| f64::from(v) / 255.)
}

/// The 2004 look's light stops, from unlit to lit.
const GREY_STOPS: [&str; 3] = ["#0b0d0f", "#5c6166", "#b9bcbe"];

impl<'a> LoadingSkin<'a> {
    /// The look's bitmap lettering, or `None` where its text is vector text.
    pub fn lettering<'f>(&self, shell: &'f ShellFonts) -> Option<Lettering<'f>>
    where
        'a: 'f,
    {
        match self.look {
            LookId::Eternal => None,
            LookId::Bf1 => {
                if shell.medium.glyphs.is_empty() || shell.tiny.glyphs.is_empty() {
                    return None;
                }
                let text = unit_colour(LookId::Bf1.text_color());
                Some(Lettering {
                    title: &shell.tiny,
                    word: &shell.medium,
                    tip: &shell.small,
                    title_top: 32.,
                    title_colour: super::WHITE,
                    tip_colour: super::WHITE,
                    tip_leading: 2.,
                    word_by_advance: false,
                    word_colours: [[text[0], text[1], text[2], 0.55], text],
                })
            }
            LookId::Bf2 => {
                let stock = self.stock?;
                if stock.fonts.large.glyphs.is_empty() || stock.fonts.small.glyphs.is_empty() {
                    return None;
                }
                let [r, g, b, _] = stock.colours.word[0];
                Some(Lettering {
                    title: &stock.fonts.large,
                    word: &stock.fonts.large,
                    tip: &stock.fonts.small,
                    title_top: 30.,
                    title_colour: [r, g, b, 1.],
                    tip_colour: stock.colours.tip,
                    tip_leading: 0.,
                    word_by_advance: true,
                    word_colours: stock.colours.word,
                })
            }
        }
    }

    /// A map title or the loading word as the look writes it: capitals in the
    /// 2004 and Eternal looks; the 2005 look keeps mixed case and sets a name
    /// that only comes in capitals in title case.
    pub fn cased(&self, text: &str) -> String {
        self.cased_chars(text).collect()
    }

    fn cased_chars<'t>(&self, text: &'t str) -> impl Iterator<Item = char> + 't {
        let upper = self.look != LookId::Bf2;
        let shouted = !upper && !text.chars().any(char::is_lowercase);
        let mut start = true;
        bfe_text::letters(text).flat_map(move |(ch, own)| {
            let lower = shouted && !start;
            start = !ch.is_alphanumeric() && ch != '\'';
            let raised = upper.then(|| bfe_text::upper_char((ch, own))).into_iter().flatten();
            let lowered = lower.then(|| bfe_text::lower_char((ch, own))).into_iter().flatten();
            raised.chain(lowered).chain((!upper && !lower).then_some(ch))
        })
    }

    /// [`Self::cased`] as the bitmap fonts take it, without allocating.
    pub(super) fn units<'b>(&self, text: &str, buf: &'b mut [u16; 160]) -> &'b [u16] {
        let mut len = 0;
        for ch in self.cased_chars(text) {
            let mut pair = [0; 2];
            for unit in ch.encode_utf16(&mut pair) {
                if len < buf.len() {
                    buf[len] = *unit;
                    len += 1;
                }
            }
        }
        &buf[..len]
    }

    /// The look has its own light art, to be drawn with [`Self::draw_light`].
    pub fn has_lights(&self) -> bool {
        match self.look {
            LookId::Bf1 => self.square != 0,
            LookId::Eternal => self.made.segment != 0 && self.made.accent != 0,
            LookId::Bf2 => self.stock.is_some_and(|s| s.lamp != 0),
        }
    }

    /// Where the 2005 screen's footer light sits inside its slot of the bar.
    pub fn footer_light(&self, [x0, y0, x1, y1]: [f64; 4]) -> [f64; 4] {
        let (w, h) = (x1 - x0, y1 - y0);
        let [dx, dy] = match self.look {
            LookId::Bf1 => [w * 0.2, h * 0.2],
            LookId::Eternal => [w * 0.075, h * 0.2],
            LookId::Bf2 => [0., 0.],
        };
        [x0 + dx, y0 + dy, x1 - dx, y1 - dy]
    }

    /// One progress light in `rect`: `lit` is how far it is filled (0 to 1).
    pub fn draw_light(&self, batch: &mut Batch, m: Matrix, rect: [f64; 4], lit: f64) {
        let lit = lit.clamp(0., 1.);
        match self.look {
            LookId::Bf1 => {
                // The bar's lights rest dim, never off.
                let [r, g, b] = mix_color_rgb(&GREY_STOPS, 0.3 + 0.7 * lit);
                let tint = unit_colour([r, g, b, 255]);
                batch.quad(m, rect, self.square, UV, tint, 0., 0);
            }
            LookId::Eternal => {
                let edge = (rect[3] - rect[1]) * 0.08;
                batch.quad(m, rect, self.made.segment, UV, [1., 1., 1., 0.2], 0., 0);
                let inner = [rect[0] + edge, rect[1] + edge, rect[2] - edge, rect[3] - edge];
                batch.quad(m, inner, self.made.segment, UV, unit_colour([20, 24, 32, 255]), 0., 0);
                if lit > 0. {
                    batch.quad(m, rect, self.made.accent, UV, [1., 1., 1., lit], 0., 0);
                }
            }
            LookId::Bf2 => {
                let Some(stock) = self.stock else { return };
                let level = stock.lamp_floor + (1. - stock.lamp_floor) * lit;
                let [r, g, b] = stock.colours.lamp.map(|c| c * level);
                batch.quad(m, rect, stock.lamp, UV, [r, g, b, 1.], 0., 0);
            }
        }
    }

    /// The look's own tips panel and its size in panel units; `None` keeps the
    /// prepared 2005 panel art.
    pub fn panel(&self) -> Option<(u32, [u32; 2])> {
        let texture = match self.look {
            LookId::Bf1 => self.made.blue_panel,
            LookId::Eternal => self.made.eternal_panel,
            LookId::Bf2 => 0,
        };
        (texture != 0).then_some((texture, [PANEL_UNITS; 2]))
    }
}

/// One picture made at start for the looks, straight RGBA.
pub struct SkinPicture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The side of a made panel in panel units; its picture is four times as fine.
const PANEL_UNITS: u32 = 64;
const FINE: u32 = 4;

/// How far a pixel centre is inside a rectangle whose top-left and bottom-right
/// corners are cut by `cut` pixels (negative outside).
fn cut_depth(x: f64, y: f64, w: f64, h: f64, cut: f64) -> f64 {
    let sides = x.min(y).min(w - x).min(h - y);
    let corners = (x + y - cut).min(w - x + h - y - cut) * std::f64::consts::FRAC_1_SQRT_2;
    sides.min(corners)
}

/// The same for a rectangle with all corners rounded to `radius`.
fn round_depth(x: f64, y: f64, w: f64, h: f64, radius: f64) -> f64 {
    let (dx, dy) = (x.min(w - x), y.min(h - y));
    if dx < radius && dy < radius {
        radius - (radius - dx).hypot(radius - dy)
    } else {
        dx.min(dy)
    }
}

fn picture(width: u32, height: u32, pixel: impl Fn(f64, f64) -> [f64; 4]) -> SkinPicture {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let colour = pixel(f64::from(x) + 0.5, f64::from(y) + 0.5);
            rgba.extend(colour.map(|v| v.round().clamp(0., 255.) as u8));
        }
    }
    SkinPicture { width, height, rgba }
}

/// A panel with an edge one panel unit wide.
fn panel_picture(fill: [f64; 4], edge: [f64; 4], depth: impl Fn(f64, f64, f64) -> f64) -> SkinPicture {
    let side = PANEL_UNITS * FINE;
    picture(side, side, |x, y| {
        let inside = depth(x, y, f64::from(side));
        let rim = (f64::from(FINE) - inside + 0.5).clamp(0., 1.);
        let mut colour: [f64; 4] = std::array::from_fn(|i| fill[i] + (edge[i] - fill[i]) * rim);
        colour[3] *= (inside + 0.5).clamp(0., 1.);
        colour
    })
}

/// The pictures in [`SkinTextures`]' order: the cut-corner segment (white), the
/// same shape in the accent gradient, the Eternal panel and the 2004 look's panel.
pub fn skin_pictures() -> [SkinPicture; 4] {
    const W: u32 = 68;
    const H: u32 = 48;
    const CUT: f64 = 15.;
    let coverage = |x: f64, y: f64| (cut_depth(x, y, f64::from(W), f64::from(H), CUT) + 0.5).clamp(0., 1.);
    let segment = picture(W, H, |x, y| [255., 255., 255., 255. * coverage(x, y)]);
    // The menu buttons' accent: #ffbe55, #ff9419 at 60%, #f57500.
    let accent = picture(W, H, |x, y| {
        let t = x / f64::from(W);
        let (from, to, u) = if t < 0.6 {
            ([255., 190., 85.], [255., 148., 25.], t / 0.6)
        } else {
            ([255., 148., 25.], [245., 117., 0.], (t - 0.6) / 0.4)
        };
        let [r, g, b]: [f64; 3] = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * u);
        [r, g, b, 255. * coverage(x, y)]
    });
    let fine = f64::from(FINE);
    let eternal = panel_picture([11., 14., 20., 228.], [62., 66., 74., 240.], |x, y, side| {
        cut_depth(x, y, side, side, 14. * fine)
    });
    let blue = panel_picture([11., 36., 92., 218.], [88., 138., 205., 235.], |x, y, side| {
        round_depth(x, y, side, side, 4. * fine)
    });
    [segment, accent, eternal, blue]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loading::LoadingTimeline;
    use crate::loading2::BackdropFrame;
    use crate::render::{draw_loading, draw_loading2, BackdropDraw, BackdropTextures, ShellTextures};
    use bfe_render::interface::Glyph;

    /// Fonts whose glyph pages name the font: tiny, small, medium, large from `first`.
    fn fonts(first: u32) -> ShellFonts {
        let font = |page| Font {
            height: 18.,
            glyphs: (32u16..=255)
                .map(|code| {
                    let glyph = Glyph { page, advance: 10., bounds: [0., 0., 9., 18.], uv: [0., 0., 0.1, 0.1] };
                    (code, glyph)
                })
                .collect(),
            own: None,
        };
        ShellFonts {
            tiny: font(first),
            small: font(first + 1),
            medium: font(first + 2),
            large: font(first + 3),
        }
    }
    const OLD: u32 = 20;
    const LATER: u32 = 30;
    const LAMP: u32 = 60;
    const MADE: SkinTextures = SkinTextures { segment: 61, accent: 62, eternal_panel: 63, blue_panel: 64 };
    const SQUARE: u32 = 65;

    fn skin(look: LookId, later: &ShellFonts) -> LoadingSkin<'_> {
        LoadingSkin {
            look,
            stock: Some(StockArt { fonts: later, lamp: LAMP, colours: LoadingColours::default(), lamp_floor: 0.3 }),
            made: MADE,
            square: SQUARE,
        }
    }

    fn quads(batch: &Batch, texture: u32) -> usize {
        batch.draws.iter().filter(|d| d.texture == texture).map(|d| d.count / 6).sum()
    }

    fn backdrop() -> BackdropDraw<'static> {
        BackdropDraw {
            textures: BackdropTextures { solid: 1, picture: 4, tips_box: 7, panel_size: [60, 48], led: 8 },
            state: BackdropFrame { progress: 0.5, ..Default::default() },
            ..Default::default()
        }
    }

    fn planet(batch: &mut Batch, shell: &ShellFonts, name: &str, skin: LoadingSkin<'_>) {
        let timeline = LoadingTimeline::default().at(1.);
        draw_loading(batch, shell, &ShellTextures::default(), &timeline, 1., name, "LOADING", skin, 800., 600.);
    }

    #[test]
    fn each_look_letters_and_lights_both_games_screens() {
        let (shell, later) = (fonts(OLD), fonts(LATER));
        let words = |batch: &Batch, first: u32| (first..first + 4).map(|page| quads(batch, page)).sum::<usize>();
        for look in [LookId::Bf1, LookId::Bf2, LookId::Eternal] {
            let mut map = Batch::new();
            let placed =
                draw_loading2(&mut map, &shell, &backdrop(), "Garden", "Loading", skin(look, &later), 800., 600.);
            let mut world = Batch::new();
            planet(&mut world, &shell, "GARDEN", skin(look, &later));
            assert_eq!(placed.vector, look == LookId::Eternal);
            for batch in [&map, &world] {
                assert_eq!(words(batch, OLD) > 0, look == LookId::Bf1, "{look:?}");
                assert_eq!(words(batch, LATER) > 0, look == LookId::Bf2, "{look:?}");
            }
            match look {
                // The 2005 screen's bar takes the 2004 square light.
                LookId::Bf1 => assert_eq!((quads(&map, SQUARE), quads(&map, MADE.blue_panel)), (12, 9)),
                LookId::Bf2 => {
                    assert_eq!((quads(&map, LAMP), quads(&world, LAMP)), (12, 28));
                    assert_eq!(quads(&map, 7), 9);
                }
                LookId::Eternal => {
                    // An edge and a body each, and the accent on the six filled.
                    assert_eq!((quads(&map, MADE.segment), quads(&map, MADE.accent)), (24, 6));
                    assert_eq!(quads(&world, MADE.segment), 56);
                    assert!(quads(&world, MADE.accent) > 0);
                    assert_eq!(quads(&map, MADE.eternal_panel), 9);
                }
            }
        }
    }

    #[test]
    fn the_2004_screen_in_its_own_look_ignores_the_looks_art() {
        let (shell, later) = (fonts(OLD), fonts(LATER));
        let (mut plain, mut dressed) = (Batch::new(), Batch::new());
        planet(&mut plain, &shell, "GARDEN", LookId::Bf1.into());
        planet(&mut dressed, &shell, "GARDEN", skin(LookId::Bf1, &later));
        assert_eq!(plain.count, dressed.count);
        let n = plain.count * 4;
        assert_eq!(plain.position[..n * 3], dressed.position[..n * 3]);
        assert_eq!(plain.tint[..n * 4], dressed.tint[..n * 4]);
        assert_eq!(plain.uv[..n * 2], dressed.uv[..n * 2]);
        let draws = |b: &Batch| b.draws.iter().map(|d| (d.first, d.count, d.texture, d.mask)).collect::<Vec<_>>();
        assert_eq!(draws(&plain), draws(&dressed));
    }

    #[test]
    fn the_2005_lamps_take_the_games_colour_and_rest_dim() {
        let later = fonts(LATER);
        let mut batch = Batch::new();
        draw_loading2(&mut batch, &fonts(OLD), &backdrop(), "", "", skin(LookId::Bf2, &later), 800., 600.);
        let lamps = batch.draws.iter().find(|d| d.texture == LAMP).unwrap();
        let red = |lamp: usize| batch.tint[(lamps.first / 6 + lamp) * 16];
        let colour = (200. / 255.) as f32;
        assert!((red(0) - colour).abs() < 1e-6 && (red(11) - colour * 0.3).abs() < 1e-6);
    }

    #[test]
    fn a_tip_wrapped_for_a_narrower_font_stays_inside_its_panel() {
        // 60 characters of the test font are 600 units, the panel's text 364.
        let lines = vec![vec![u16::from(b'x'); 60]; 3];
        let show = BackdropDraw { tip: &lines, border: [12., 12.], ..backdrop() };
        let (shell, later) = (fonts(OLD), fonts(LATER));
        for (look, page) in [(LookId::Bf1, OLD + 1), (LookId::Bf2, LATER + 1)] {
            let mut batch = Batch::new();
            let placed = draw_loading2(&mut batch, &shell, &show, "", "", skin(look, &later), 800., 600.);
            let tip = batch.draws.iter().find(|d| d.texture == page).unwrap();
            assert_eq!(tip.count, 180 * 6, "{look:?}");
            let [x, _, width, _] = placed.tip.map(f64::from);
            let first = tip.first / 6 * 12;
            for &at in batch.position[first..first + 180 * 12].iter().step_by(3) {
                let at = (f64::from(at) + 512.) / 1024.;
                assert!(at >= x - 1e-5 && at <= x + width + 1e-5, "{look:?} {at}");
            }
        }
    }

    #[test]
    fn a_long_name_stays_inside_the_margins() {
        let (shell, later) = (fonts(OLD), fonts(LATER));
        let name = "Ein sehr langer Kartenname ".repeat(8);
        for (look, page) in [(LookId::Bf1, OLD), (LookId::Bf2, LATER + 3)] {
            let (mut map, mut world) = (Batch::new(), Batch::new());
            draw_loading2(&mut map, &shell, &backdrop(), &name, "Loading", skin(look, &later), 800., 600.);
            planet(&mut world, &shell, &name, skin(look, &later));
            // The 2004 screen draws its own look's name as the game does, at its own size.
            let screens: &[&Batch] = if look == LookId::Bf1 { &[&map] } else { &[&map, &world] };
            for batch in screens {
                let draw = batch.draws.iter().find(|d| d.texture == page).unwrap();
                let first = draw.first / 6 * 12;
                // The 2005 look's word shares the title's font: the name's glyphs come first.
                let glyphs = name.trim_end().len().min(160);
                for x in batch.position[first..first + glyphs * 12].iter().step_by(3) {
                    assert!(x.abs() <= 461., "{look:?} {x}");
                }
            }
        }
    }

    #[test]
    fn each_look_writes_names_its_own_way() {
        let cased = |look: LookId, text: &str| LoadingSkin::from(look).cased(text);
        assert_eq!(cased(LookId::Eternal, "Space Tatooine"), "SPACE TATOOINE");
        assert_eq!(cased(LookId::Bf1, "Étoile noire"), "ÉTOILE NOIRE");
        assert_eq!(cased(LookId::Bf2, "Space Tatooine"), "Space Tatooine");
        for (shouted, mixed) in [
            ("NABOO", "Naboo"),
            ("RHEN VAR", "Rhen Var"),
            ("YAVIN 4", "Yavin 4"),
            ("LOADING", "Loading"),
            ("ÉTOILE DE LA MORT", "Étoile De La Mort"),
        ] {
            assert_eq!(cased(LookId::Bf2, shouted), mixed);
        }
    }

    #[test]
    fn a_look_without_its_games_art_has_no_bitmap_lettering_or_lights() {
        let empty = ShellFonts::default();
        for look in [LookId::Bf1, LookId::Bf2, LookId::Eternal] {
            let skin = LoadingSkin::from(look);
            assert!(skin.lettering(&empty).is_none(), "{look:?}");
            assert!(!skin.has_lights(), "{look:?}");
            assert!(skin.panel().is_none(), "{look:?}");
        }
    }

    #[test]
    fn made_pictures_cut_two_corners_and_keep_their_centres() {
        let [segment, accent, eternal, blue] = skin_pictures();
        for p in [&segment, &accent, &eternal, &blue] {
            assert_eq!(p.rgba.len(), (p.width * p.height * 4) as usize);
        }
        let alpha = |p: &SkinPicture, x: u32, y: u32| p.rgba[((y * p.width + x) * 4 + 3) as usize];
        for p in [&segment, &accent, &eternal] {
            let (w, h) = (p.width - 1, p.height - 1);
            assert_eq!((alpha(p, 0, 0), alpha(p, w, h)), (0, 0));
            assert!(alpha(p, w, 0) > 0 && alpha(p, 0, h) > 0);
            assert!(alpha(p, w / 2, h / 2) > 200);
        }
        assert_eq!(alpha(&blue, 0, 0), 0);
        assert!(alpha(&blue, blue.width / 2, 0) > 200);
    }
}
