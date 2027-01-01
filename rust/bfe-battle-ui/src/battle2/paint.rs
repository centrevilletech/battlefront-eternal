use super::Caption;
use crate::BattleUiSurface;
use bfe_render::{
    hud_model2::{catalog::Catalog, weapon_centre, Widget, PLANE},
    interface::{anchor, rotate_z, translate, Anchor, Batch, Color, Font, Instrument, Matrix, QUADS, UV},
};
use std::fmt::{Arguments, Write};

pub const WHITE: Color = [0.95, 0.96, 0.98, 1.];

/// One model unit of a HUD model, at a `Scale` of one, covers 100 units of the 2005 game's
/// 640 by 480 HUD: 150 pixels at 720 lines, as its weapon backdrops measure.
pub const MODEL_UNIT: f64 = 100. * PLANE[1] / 480.;

/// The game's HUD text: plane units per font unit, and the extra advance after each glyph
/// (measured on the 2005 game's frames at 720 lines: glyphs 1.08 times their font size with
/// 2 pixels between them, over five strings in three fonts).
pub const TEXT_SCALE: f64 = 1.08 * PLANE[1] / 720.;
pub const TEXT_SPACING: f64 = 2. * PLANE[1] / 720.;
/// The most lines a word-breaking text with no box height may take.
const MAX_TEXT_LINES: usize = 4;

/// How a line of the game's HUD text is set: its font, horizontal alignment (0 left, 1 right,
/// 2 centre), vertical alignment (0 top, 1 bottom, 2 centre), drop shadow, size against the
/// HUD's measured text size ([`TEXT_SCALE`]) and the space added after each glyph.
#[derive(Clone, Copy, Debug)]
pub struct Setting<'a> {
    pub font: &'a str,
    pub align: u32,
    pub valign: u32,
    pub shadow: bool,
    pub scale: f64,
    pub spacing: f64,
}

/// Where wrapped lines go: the top row's top-left corner, the width a row may fill, the
/// distance between rows and how many rows may be used.
#[derive(Clone, Copy, Debug)]
pub struct Rows {
    pub at: [f64; 2],
    pub width: f64,
    pub step: f64,
    pub count: usize,
}

/// The font role of one of the game's HUD fonts (tiny, small, medium, large).
pub fn font_role(name: &str) -> usize {
    let name = name.rsplit_once('_').filter(|(_, suffix)| suffix.eq_ignore_ascii_case("rema"))
        .map_or(name, |(role, _)| role);
    let is = |font: &str| name.eq_ignore_ascii_case(font);
    if is("gamefont_tiny") || is("gamefont_super_tiny") {
        0
    } else if is("gamefont_medium") {
        2
    } else if is("gamefont_large") {
        3
    } else {
        1
    }
}
pub(super) fn glyph(font: &Font, ch: char) -> u16 {
    if let Ok(code) = u16::try_from(u32::from(ch)) {
        if font.glyphs.contains_key(&code) {
            return code;
        }
    }
    for code in [0xfffd, u16::from(b'?')] {
        if font.glyphs.contains_key(&code) {
            return code;
        }
    }
    font.glyphs
        .iter()
        .filter(|(_, g)| g.bounds[2] > g.bounds[0])
        .map(|(code, _)| *code)
        .min()
        .unwrap_or_default()
}

/// The units `ch` adds to a line: its own, those of the glyph for a character no face has, or
/// none for a mark no face has.
fn units(font: &Font, ch: char) -> ([u16; 2], usize) {
    let mut own = [0; 2];
    let count = ch.encode_utf16(&mut own).len();
    if font.writes(&own[..count], 0) {
        (own, count)
    } else {
        ([glyph(font, ch), 0], usize::from(!bfe_text::joins(ch)))
    }
}

struct Line<'a> {
    font: &'a Font,
    chars: [u16; 512],
    len: usize,
    discarded: usize,
    /// A line end was passed over: a space goes before the next word.
    gap: bool,
}

impl Write for Line<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let mut chars = s.chars();
        while let Some(ch) = chars.next() {
            // Line ends and other control characters draw nothing in the game's text (some of
            // its names end in a line end); the font has no glyph for them. A line end inside
            // a one-line text parts its words with a space.
            if ch.is_control() {
                self.gap |= ch == '\n' && self.len > 0;
                continue;
            }
            let space = std::mem::take(&mut self.gap) && ch != ' ' && self.chars[self.len - 1] != glyph(self.font, ' ');
            let (code, count) = units(self.font, ch);
            if self.len + usize::from(space) + count > self.chars.len() {
                self.discarded += 1 + usize::from(space) + chars.count();
                break;
            }
            if space {
                self.chars[self.len] = glyph(self.font, ' ');
                self.len += 1;
            }
            self.chars[self.len..self.len + count].copy_from_slice(&code[..count]);
            self.len += count;
        }
        Ok(())
    }
}

impl<'a> Caption<'a> {
    pub(super) fn resolve(self, catalog: &'a Catalog) -> &'a str {
        match self {
            Self::Key(key) => catalog.localized(key).unwrap_or_else(|| {
                use bfe_render::hud_model2::captions::caption;
                let fallback = match key {
                    "66049aa8" => "Shield",
                    "af053ed5" => "Land/Takeoff",
                    "common.vehiclepositions.pilot" => "Pilot",
                    "common.vehiclepositions.copilot" => "Copilot",
                    "common.vehiclepositions.gunner" => "Main Gunner",
                    "common.vehiclepositions.bomber" => "Bombardier",
                    "common.vehiclepositions.leftturret" => "Left Turret",
                    "common.vehiclepositions.rightturret" => "Right Turret",
                    "common.vehiclepositions.passenger" => "Passenger",
                    "ifs.controls.General.Land_Takeoff" => "Land/Takeoff",
                    "game.tooltips.leaving_battlefield" => "Leaving Battlefield",
                    _ => key,
                };
                caption(fallback)
            }),
            Self::Literal(text) => text,
        }
    }
}

/// Pixels per plane unit, independent of the world's render scale.
pub fn plane_unit([w, h]: [f64; 2]) -> f64 {
    (w / PLANE[0]).min(h / PLANE[1])
}

/// Current screen pin, including the free space to either side of the authored plane.
#[derive(Clone, Copy)]
pub(super) struct PixelGrid {
    matrix: Matrix,
    origin: [f64; 2],
    unit: f64,
}

impl PixelGrid {
    pub(super) fn snap(&self, xy: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|i| {
            let px = self.origin[i] + xy[i] * self.unit;
            (px.round() - self.origin[i]) / self.unit
        })
    }

    fn text(&self, batch: &mut Batch, font: &Font, setting: Setting<'_>, at: [f64; 2], text: &[u16], color: Color) {
        // Round each glyph's position independently, keeping the measured line width,
        // wrapping and alignment. Equal glyphs always cover the same number of pixels.
        let mut layer = |offset: f64, tint| {
            font.layout(at, text, setting.align, TEXT_SCALE * setting.scale, setting.spacing, self.unit, |g, r| {
                let [x, y] = self.snap([r[0], r[1]]);
                let w = ((r[2] - r[0]) * self.unit).round().max(1.) / self.unit;
                let h = ((r[3] - r[1]) * self.unit).round().max(1.) / self.unit;
                let (x, y) = (x + offset, y + offset);
                batch.quad(self.matrix, [x, y, x + w, y + h], g.page, g.uv, tint, 0., 0);
            });
        };
        if setting.shadow {
            layer(self.unit.round().max(1.) / self.unit, [0., 0., 0., color[3]]);
        }
        layer(0., color);
    }
}

pub struct Painter<'a> {
    pub surface: &'a mut dyn BattleUiSurface,
    pub catalog: &'a Catalog,
    pub matrix: Matrix,
    pub unit: f64,
    viewport: [f64; 2],
    /// The share of the window the plane leaves free on each axis.
    slack: [f64; 2],
    pub limit: usize,
    pub glyph_limit: usize,
    pub omitted_quads: usize,
    /// The Enhanced reticle: its pieces are drawn from sharp pictures at their screen size.
    pub sharp: bool,
}

impl<'a> Painter<'a> {
    pub fn new(
        surface: &'a mut dyn BattleUiSurface,
        catalog: &'a Catalog,
        size: [f64; 2],
    ) -> Self {
        let [w, h] = size.map(|v| v.max(1.));
        let unit = plane_unit([w, h]);
        let mut matrix = anchor(
            (1. - unit * PLANE[0] / w) * 0.5,
            (1. - unit * PLANE[1] / h) * 0.5,
            false,
            768.,
        );
        matrix[0] = unit * 1024. / w;
        matrix[5] = -unit * 768. / h;
        Self {
            surface,
            catalog,
            matrix,
            unit,
            viewport: [w, h],
            slack: [1. - unit * PLANE[0] / w, 1. - unit * PLANE[1] / h],
            limit: QUADS - 1,
            glyph_limit: 512,
            omitted_quads: 0,
            sharp: false,
        }
    }

    pub(super) fn grid(&self) -> PixelGrid {
        PixelGrid {
            matrix: self.matrix,
            origin: [
                (0.5 + self.matrix[12] / PLANE[0]) * self.viewport[0],
                (0.5 - self.matrix[13] / PLANE[1]) * self.viewport[1],
            ],
            unit: self.unit,
        }
    }

    /// Place the fixed edges of a horizontal gauge on whole pixels before cropping.
    pub fn bar_rect(&self, [x, y, w, h]: [f64; 4]) -> [f64; 4] {
        let grid = self.grid();
        let [left, top] = grid.snap([x, y]);
        let [right, bottom] = grid.snap([x + w, y + h]);
        [left, top, right - left, bottom - top]
    }

    /// The whole screen pixels a plane rect of size `w` by `h` covers.
    pub fn pixels(&self, w: f64, h: f64) -> [u32; 2] {
        [w, h].map(|v| (v.abs() * self.unit).round().clamp(1., 4096.) as u32)
    }

    /// A sharp picture of art `name` covering a plane rect of size `w` by `h` (the Enhanced
    /// reticle), or 0: Classic, or while the client has none of that size yet.
    pub fn sharp_art(&mut self, name: &str, w: f64, h: f64) -> u32 {
        if !self.sharp || name.is_empty() {
            return 0;
        }
        let pixels = self.pixels(w, h);
        if pixels.iter().any(|&v| v > 2048) {
            return 0;
        }
        self.surface.sharp(name, pixels)
    }

    /// The plane point `xy` moved to the nearest whole screen pixel (the plane centred, as
    /// [`Painter::place`] with 0.5 leaves it), so a sharp picture lands texel for pixel.
    pub fn snap(&self, xy: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|i| {
            let px = (xy[i] - PLANE[i] / 2.) * self.unit + self.viewport[i] / 2.;
            (px.round() - self.viewport[i] / 2.) / self.unit + PLANE[i] / 2.
        })
    }

    /// The name of the picture a HUD model is drawn with (its prepared icon), or `mesh` itself.
    pub fn mesh_picture(&self, mesh: &str) -> &'a str {
        let catalog = self.catalog;
        catalog
            .meshes
            .get(mesh)
            .or_else(|| catalog.meshes.iter().find(|(name, _)| name.eq_ignore_ascii_case(mesh)).map(|(_, icon)| icon))
            .map_or("", String::as_str)
    }

    /// Draw a model's picture as [`Painter::model`] does, scaled by `grow` and turned by `turn`
    /// radians about `at` (the reticle's motion), from its sharp picture when there is one; at
    /// rest a sharp picture's corner sits on a whole pixel.
    #[allow(clippy::too_many_arguments)]
    pub fn model_posed(&mut self, mesh: &str, at: [f64; 2], scale: [f64; 2], color: Color, grow: f64, turn: f64) -> bool {
        let Some(mut rect) = self.model_rect(mesh, at, scale) else {
            return false;
        };
        let name = self.mesh_picture(mesh);
        let sharp = self.sharp_art(name, rect[2], rect[3]);
        let (texture, uv) = if sharp != 0 {
            if grow == 1. && turn == 0. {
                let corner = self.snap([rect[0], rect[1]]);
                rect[0] = corner[0];
                rect[1] = corner[1];
            }
            (sharp, UV)
        } else {
            let texture = self.mesh_art(mesh);
            if texture == 0 {
                return false;
            }
            let asset = self.surface.asset(texture);
            let uv = if asset.width > 2. && asset.height > 2. {
                [1. / asset.width, 1. / asset.height, 1. - 1. / asset.width, 1. - 1. / asset.height]
            } else {
                UV
            };
            (texture, uv)
        };
        let bounds = [
            (rect[0] - at[0]) * grow,
            (rect[1] - at[1]) * grow,
            (rect[0] + rect[2] - at[0]) * grow,
            (rect[1] + rect[3] - at[1]) * grow,
        ];
        let local = rotate_z(translate(self.matrix, at[0], at[1], 0.), turn);
        self.projected_image(local, bounds, texture, uv, color, 0);
        true
    }

    pub(super) fn instrument(&mut self, role: Instrument, paint: impl FnOnce(&mut Self)) {
        let first = self.surface.batch_mut().count;
        paint(self);
        self.mark_instrument(first, role);
    }

    pub(super) fn mark_instrument(&mut self, first: usize, role: Instrument) {
        let batch = self.surface.batch_mut();
        if batch.track_anchors {
            batch.mark(first, Anchor::Instrument(role, self.viewport.map(|size| size / self.unit)));
        }
    }

    /// Pin the plane to the window's edges (0 = left or top, 0.5 = centred, 1 = right or
    /// bottom) for what is drawn next. The plane keeps its size; nothing is stretched.
    pub fn place(&mut self, pin: [f64; 2]) {
        self.matrix[12] = (pin[0] * self.slack[0] - 0.5) * PLANE[0];
        self.matrix[13] = -(pin[1] * self.slack[1] - 0.5) * PLANE[1];
    }

    /// How far apart on the plane `pin` leaves what `other` would leave in one place.
    pub fn pinned_apart(&self, pin: [f64; 2], other: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|i| (pin[i] - other[i]) * (self.viewport[i] / self.unit - PLANE[i]))
    }

    pub fn viewport_point(&self, xy: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|i| (xy[i] - 0.5) * self.viewport[i] / self.unit + PLANE[i] / 2.)
    }

    pub fn art(&self, name: &str) -> u32 {
        let direct = self.surface.texture(name);
        if direct != 0 {
            return direct;
        }
        self.catalog
            .meshes
            .get(name)
            .map_or(0, |t| self.surface.texture(t))
    }

    /// Where a model's picture lies with the model's origin at `at`, as large as the model
    /// is, or `None` without its prepared extent.
    pub fn model_rect(&self, mesh: &str, at: [f64; 2], scale: [f64; 2]) -> Option<[f64; 4]> {
        let catalog = self.catalog;
        let key = catalog
            .meshes
            .get(mesh)
            .or_else(|| {
                catalog
                    .meshes
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(mesh))
                    .map(|(_, icon)| icon)
            })
            .map_or(mesh, String::as_str);
        let &[left, bottom, right, top] = catalog.bounds.get(key).or_else(|| {
            catalog
                .bounds
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, extent)| extent)
        })?;
        let [kx, ky] = scale.map(|s| s.abs() * MODEL_UNIT);
        Some([
            at[0] + left * kx,
            at[1] - top * ky,
            (right - left) * kx,
            (top - bottom) * ky,
        ])
    }

    /// Draw a model's picture at its true size (see [`Painter::model_rect`]).
    pub fn model(&mut self, mesh: &str, at: [f64; 2], scale: [f64; 2], color: Color) -> bool {
        let Some(rect) = self.model_rect(mesh, at, scale) else {
            return false;
        };
        self.model_picture(mesh, rect, color)
    }

    fn model_picture(&mut self, mesh: &str, rect: [f64; 4], color: Color) -> bool {
        let texture = self.mesh_art(mesh);
        if texture == 0 {
            return false;
        }
        let asset = self.surface.asset(texture);
        // The prepared picture keeps a one pixel margin around the model.
        let uv = if asset.width > 2. && asset.height > 2. {
            [
                1. / asset.width,
                1. / asset.height,
                1. - 1. / asset.width,
                1. - 1. / asset.height,
            ]
        } else {
            UV
        };
        self.image(rect, texture, uv, color, 0);
        true
    }

    /// Draw a weapon's picture where its placement stands: nearer the middle of the plane the
    /// further its centre lies behind its origin, as the game's HUD camera shows it.
    pub fn weapon(&mut self, art: &str, w: &Widget, scale: [f64; 2], color: Color) -> bool {
        let Some([x, y, width, height]) = self.model_rect(art, w.at, scale) else {
            return false;
        };
        let units = scale.map(|s| s.abs() * MODEL_UNIT);
        let flat = [x + width * 0.5, y + height * 0.5];
        let [across, down, near] = w
            .facing
            .and_then(|facing| weapon_centre(facing, [(flat[0] - w.at[0]) / units[0], (w.at[1] - flat[1]) / units[1]]))
            .map(|[right, up, near]| [w.at[0] + right * units[0], w.at[1] - up * units[1], near * units[1]])
            .filter(|centre| centre.iter().all(|v| v.is_finite()))
            .unwrap_or([flat[0], flat[1], 0.]);
        // The camera sees 60 degrees across the plane.
        let distance = PLANE[0] * 0.5 * 3f64.sqrt();
        let factor = distance / (distance - near.clamp(-distance, distance * 0.5));
        let place = |centre: f64, size: f64, middle: f64| middle + (centre - middle) * factor - size * factor * 0.5;
        let rect = [
            place(across, width, PLANE[0] * 0.5),
            place(down, height, PLANE[1] * 0.5),
            width * factor,
            height * factor,
        ];
        self.model_picture(art, rect, color)
    }

    pub fn mesh_art(&self, name: &str) -> u32 {
        let direct = self.catalog.meshes.get(name).map_or_else(
            || self.surface.texture(name),
            |icon| self.surface.texture(icon),
        );
        if direct != 0 || !name.bytes().any(|b| b.is_ascii_uppercase()) {
            return direct;
        }
        let lower = name.to_ascii_lowercase();
        self.catalog.meshes.get(&lower).map_or_else(
            || self.surface.texture(&lower),
            |icon| self.surface.texture(icon),
        )
    }

    pub fn image(&mut self, r: [f64; 4], texture: u32, uv: [f64; 4], color: Color, mask: u32) {
        let [x, y, w, h] = r;
        self.projected_image(self.matrix, [x, y, x + w, y + h], texture, uv, color, mask);
    }

    pub fn projected_image(
        &mut self,
        matrix: Matrix,
        bounds: [f64; 4],
        texture: u32,
        uv: [f64; 4],
        color: Color,
        mask: u32,
    ) {
        if texture == 0 {
            return;
        }
        if self.surface.batch_mut().count >= self.limit {
            self.omitted_quads += 1;
            return;
        }
        self.surface
            .batch_mut()
            .quad(matrix, bounds, texture, uv, color, 0., mask);
    }

    pub fn solid(&mut self, r: [f64; 4], color: Color) {
        self.image(r, self.surface.solid_texture(), UV, color, 0);
    }

    pub fn icon(&mut self, r: [f64; 4], name: &str, color: Color) {
        self.image(r, self.art(name), UV, color, 0);
    }

    /// A bordered box's background as the 2005 game draws it: the box's rect grown by its
    /// border on every side, in nine pieces whose edges are the border wide and take as many
    /// of the picture's pixels.
    pub fn bordered(&mut self, w: &Widget, color: Color) {
        self.bordered_at(w, w.rect, color);
    }

    pub(super) fn bordered_at(&mut self, w: &Widget, rect: [f64; 4], color: Color) {
        let texture = self.art(&w.bitmap);
        let [x, y, width, height] = rect;
        if texture == 0 || width <= 0. || height <= 0. {
            return;
        }
        let asset = self.surface.asset(texture);
        if asset.width < 1. || asset.height < 1. {
            return;
        }
        let [bx, by] = w.border;
        let u = (bx / asset.width).min(0.5);
        let v = (by / asset.height).min(0.5);
        let xs = [x - bx, x, x + width, x + width + bx];
        let ys = [y - by, y, y + height, y + height + by];
        let us = [0., u, 1. - u, 1.];
        let vs = [0., v, 1. - v, 1.];
        for j in 0..3 {
            for i in 0..3 {
                let piece = [xs[i], ys[j], xs[i + 1] - xs[i], ys[j + 1] - ys[j]];
                if piece[2] > 0. && piece[3] > 0. {
                    self.image(piece, texture, [us[i], vs[j], us[i + 1], vs[j + 1]], color, 0);
                }
            }
        }
    }

    /// The height of one line of a definition's `TextFont` on the plane, as [`Painter::set_line`]
    /// sets it.
    pub fn line_height(&mut self, font_name: &str) -> f64 {
        let (_, font) = self.surface.batch_and_font(font_role(font_name));
        font.height * TEXT_SCALE
    }

    /// The window's width on the plane.
    pub fn window_width(&self) -> f64 {
        self.viewport[0] / self.unit
    }

    /// The width `args` takes on the plane as [`Painter::set_line`] sets it.
    pub fn text_width(&mut self, setting: Setting<'_>, args: Arguments<'_>) -> f64 {
        let (_, font) = self.surface.batch_and_font(font_role(setting.font));
        let mut line = Line {
            font,
            chars: [0; 512],
            len: 0,
            discarded: 0,
            gap: false,
        };
        let _ = line.write_fmt(args);
        let text = &line.chars[..line.len.min(self.glyph_limit)];
        font.width(text, TEXT_SCALE * setting.scale, setting.spacing)
    }

    /// Draw a text element as the game does: its own font at the game's size, placed by its
    /// alignment inside its text box, with a drop shadow when the definition asks for one. A
    /// text that breaks at words (`TextBreak Word`) and is longer than its box's width goes on
    /// over further lines, the block placed by the vertical alignment in the box.
    pub fn game_text(
        &mut self,
        w: &bfe_render::hud_model2::Widget,
        at: [f64; 2],
        color: Color,
        args: Arguments<'_>,
    ) {
        if !w.word_break || w.text_box[0] <= 0. {
            self.game_line(w, at, w.text_box, w.valign, color, args);
            return;
        }
        let setting = Setting {
            font: &w.font,
            align: w.align,
            valign: w.valign,
            shadow: w.shadow,
            scale: 1.,
            spacing: TEXT_SPACING,
        };
        let step = self.line_height(&w.font);
        let [width, height] = w.text_box;
        let most = if height > 0. { ((height / step).floor() as usize).max(1) } else { MAX_TEXT_LINES };
        let rows = Rows { at, width, step, count: most };
        let lines = self.wrapped_rows(setting, rows, args).max(1);
        let block = lines as f64 * step;
        let share = match w.valign {
            1 => 1.,
            2 => 0.5,
            _ => 0.,
        };
        let top = if height > 0. { at[1] + (height - block) * share } else { at[1] - block * share };
        self.set_wrapped(setting, Rows { at: [at[0], top], width, step, count: lines }, color, args);
    }

    /// One line in `w`'s font and style inside `text_box` with the given vertical alignment.
    pub fn game_line(
        &mut self,
        w: &bfe_render::hud_model2::Widget,
        at: [f64; 2],
        text_box: [f64; 2],
        valign: u32,
        color: Color,
        args: Arguments<'_>,
    ) {
        let setting = Setting {
            font: &w.font,
            align: w.align,
            valign,
            shadow: w.shadow,
            scale: 1.,
            spacing: TEXT_SPACING,
        };
        self.set_line(setting, at, text_box, color, args);
    }

    /// One line of the game's HUD text as `setting` sets it, inside `text_box` from `at`.
    pub fn set_line(
        &mut self,
        setting: Setting<'_>,
        at: [f64; 2],
        text_box: [f64; 2],
        color: Color,
        args: Arguments<'_>,
    ) {
        let Setting {
            font: font_name,
            align,
            valign,
            shadow,
            scale,
            ..
        } = setting;
        let scale = TEXT_SCALE * scale;
        let role = font_role(font_name);
        let layers = if shadow { 2 } else { 1 };
        let grid = self.grid();
        let (batch, font) = self.surface.batch_and_font(role);
        let mut line = Line {
            font,
            chars: [0; 512],
            len: 0,
            discarded: 0,
            gap: false,
        };
        let _ = line.write_fmt(args);
        let allowed = self
            .glyph_limit
            .min(self.limit.saturating_sub(batch.count) / layers);
        let len = line.len.min(allowed);
        self.omitted_quads += (line.len - len + line.discarded) * layers;
        let text = &line.chars[..len];
        let share = |align: u32| match align {
            1 => 1.,
            2 => 0.5,
            _ => 0.,
        };
        let height = font.height * scale;
        let x = at[0] + text_box[0] * share(align);
        let y = if text_box[1] > 0. {
            at[1] + (text_box[1] - height) * share(valign)
        } else {
            at[1] - height * share(valign)
        };
        grid.text(batch, font, setting, [x, y], text, color);
    }

    /// The rows `args` takes when broken at spaces to fit `rows.width` (the definition's
    /// `TextBreak Word`), at most `rows.count`.
    pub fn wrapped_rows(&mut self, setting: Setting<'_>, rows: Rows, args: Arguments<'_>) -> usize {
        self.wrap(setting, rows, 0, None, false, args)
    }

    /// Draw `args` broken at spaces to fit `rows.width`, one row per `rows.step` downward from
    /// `rows.at`, at most `rows.count` rows; returns the rows drawn.
    pub fn set_wrapped(
        &mut self,
        setting: Setting<'_>,
        rows: Rows,
        color: Color,
        args: Arguments<'_>,
    ) -> usize {
        self.wrap(setting, rows, 0, Some(color), false, args)
    }

    /// [`Painter::set_wrapped`] from the text's row `skip` on: the rows before it are left out.
    /// With `mark`, a text that goes on past the last row ends in "...", or as many of the dots as
    /// the row has room for.
    pub fn set_wrapped_after(
        &mut self,
        setting: Setting<'_>,
        rows: Rows,
        skip: usize,
        color: Color,
        mark: bool,
        args: Arguments<'_>,
    ) -> usize {
        self.wrap(setting, rows, skip, Some(color), mark, args)
    }

    fn wrap(
        &mut self,
        setting: Setting<'_>,
        rows: Rows,
        skip: usize,
        color: Option<Color>,
        mark: bool,
        args: Arguments<'_>,
    ) -> usize {
        let scale = TEXT_SCALE * setting.scale;
        let spacing = setting.spacing;
        let role = font_role(setting.font);
        let layers = if setting.shadow { 2 } else { 1 };
        let grid = self.grid();
        let glyph_limit = self.glyph_limit;
        let limit = self.limit;
        let (batch, font) = self.surface.batch_and_font(role);
        let mut line = Line {
            font,
            chars: [0; 512],
            len: 0,
            discarded: 0,
            gap: false,
        };
        let _ = line.write_fmt(args);
        let text = &mut line.chars[..line.len.min(glyph_limit)];
        let mut omitted = if color.is_some() {
            (line.len - text.len() + line.discarded) * layers
        } else {
            0
        };
        let space = glyph(font, ' ');
        let mut breaks = [false; 512];
        bfe_text::breaks(text, &mut breaks);
        // Keep multi-word button names such as [MOUSE WHEEL UP] together
        // when a headset reflows a prompt. Use the ordinary character
        // fallback when even a full line is too narrow for the binding.
        let buttons = batch.track_anchors && font.glyphs.contains_key(&u16::from(b'['))
            && font.glyphs.contains_key(&u16::from(b']'));
        let x = rows.at[0]
            + rows.width
                * match setting.align {
                    1 => 1.,
                    2 => 0.5,
                    _ => 0.,
                };
        let mut start = 0;
        let mut row = 0;
        let mut width = rows.width;
        let dots = [glyph(font, '.'); 3];
        // The dots the last row ends in, once it is known not to be the end of the text.
        let mut marks = 0;
        while row < rows.count + skip {
            while start < text.len() && text[start] == space {
                start += 1;
            }
            if start == text.len() {
                break;
            }
            // The longest run from `start` that fits, ended at a space where one is found.
            let mut end = start + 1;
            let mut fit = text.len();
            let mut last_space = None;
            let mut in_button = false;
            // The run's width as the font measures it: each glyph's rounded advance and spacing.
            let mut run_width = 0.;
            let mut reader = font.reader(text);
            for i in start + 1..=text.len() {
                run_width += reader.step(i - 1, scale, spacing);
                if run_width > width {
                    fit = i - 1;
                    break;
                }
                if buttons {
                    if text[i - 1] == u16::from(b'[') {
                        in_button = true;
                    } else if text[i - 1] == u16::from(b']') {
                        in_button = false;
                    }
                }
                if i < text.len() && (text[i] == space || breaks[i]) && !in_button {
                    last_space = Some(i);
                }
                end = i;
            }
            if fit < text.len() {
                end = last_space.filter(|&b| b > start).unwrap_or(fit.max(start + 1));
            }
            if mark && row + 1 == rows.count + skip {
                if marks > 0 {
                    // Broken again with room for the dots, which take the place of the rest.
                    end = last_space.unwrap_or(fit).min(text.len().saturating_sub(marks)).max(start);
                    let stop = (end + marks).min(text.len());
                    text[end..stop].copy_from_slice(&dots[..stop - end]);
                    end = stop;
                } else if text[end..].iter().any(|&ch| ch != space) {
                    marks = (1..=dots.len()).rev().find(|&n| font.width(&dots[..n], scale, spacing) <= width).unwrap_or(0);
                    if marks > 0 {
                        width -= font.width(&dots[..marks], scale, spacing);
                        continue;
                    }
                }
            }
            if let Some(color) = color.filter(|_| row >= skip) {
                let run = &text[start..end];
                let allowed = run.len().min(limit.saturating_sub(batch.count) / layers);
                omitted += (run.len() - allowed) * layers;
                let run = &run[..allowed];
                let y = rows.at[1] + (row - skip) as f64 * rows.step;
                grid.text(batch, font, setting, [x, y], run, color);
            }
            start = end;
            row += 1;
        }
        self.omitted_quads += omitted;
        row.saturating_sub(skip)
    }

    pub fn game_label(
        &mut self,
        w: &bfe_render::hud_model2::Widget,
        at: [f64; 2],
        color: Color,
        caption: Caption<'_>,
    ) {
        let value = caption.resolve(self.catalog);
        self.game_text(w, at, color, format_args!("{value}"));
    }
}

pub fn point(p: super::Point, f: f32) -> [f64; 2] {
    p.map(|s| f64::from(s.at(f)))
}

#[cfg(test)]
mod line_tests {
    use super::*;
    use bfe_render::interface::Glyph;

    #[test]
    fn a_notice_the_tables_do_not_know_stays_as_the_script_wrote_it() {
        let catalog = Catalog::default();
        for text in ["Hold the line. Help is near.", "level.yard.goal", "deadbeef", "Turret limit reached"] {
            assert_eq!(Caption::Key(text).resolve(&catalog), text);
        }
    }

    #[test]
    fn a_name_ending_in_a_line_end_draws_no_marks() {
        let mut font = Font::default();
        for ch in "Torpedo? ".chars() {
            let glyph = Glyph { page: 0, advance: 1., bounds: [0., 0., 1., 1.], uv: [0.; 4] };
            font.glyphs.insert(u16::try_from(u32::from(ch)).unwrap(), glyph);
        }
        let mut line = Line { font: &font, chars: [0; 512], len: 0, discarded: 0, gap: false };
        let _ = line.write_str("Torpedo\r\n");
        let drawn = |line: &Line<'_>| -> String { line.chars[..line.len].iter().map(|&c| char::from_u32(u32::from(c)).unwrap()).collect() };
        assert_eq!(drawn(&line), "Torpedo");
        let mut line = Line { font: &font, chars: [0; 512], len: 0, discarded: 0, gap: false };
        let _ = line.write_str("Torpedo\r\n");
        let _ = line.write_str("Torpedo\r\n");
        assert_eq!(drawn(&line), "Torpedo Torpedo");
    }
}

/// At 1080p one bitmap pixel of the original large face occupies one screen pixel.
pub const CAPTION_SCALE: f64 = 768. / 1080.;
pub(super) const CAPTION_GLYPHS: usize = 240;
/// How far a translated hint may shrink to keep to its two lines.
const HINT_SIZES: [f64; 5] = [1., 0.92, 0.84, 0.77, 0.7];

fn hint_break(chars: &[u16], font: &bfe_render::interface::Font, scale: f64, spacing: f64, width: f64) -> Option<usize> {
    let total = font.width(chars, scale, spacing);
    if total <= width {
        Some(chars.len())
    } else {
        let mut best = None;
        let mut longest = width;
        let mut binding = false;
        let mut used: f64 = 0.;
        let mut breaks = [false; CAPTION_GLYPHS];
        bfe_text::breaks(chars, &mut breaks);
        let mut reader = font.reader(chars);
        for (i, &ch) in chars.iter().enumerate() {
            let advance = reader.step(i, scale, spacing);
            if ch == u16::from(b'[') { binding = true; }
            if ch == u16::from(b']') { binding = false; }
            let space = ch == u16::from(b' ');
            if (space || breaks[i]) && !binding {
                let length = used.max(total - used - if space { advance } else { 0. });
                if length <= longest {
                    longest = length;
                    best = Some(i);
                }
            }
            used += advance;
        }
        best
    }
}

/// The hint box fades out at both ends. A translated hint keeps to this middle share of its width.
pub(super) const HINT_DARK: f64 = 0.9;

/// Space between the letters of a hint, in its bitmap pixels.
const HINT_SPACING: f64 = 1.65;

/// The first of `sizes` at which `chars` fit two lines of `width`: where they break, and the scale.
fn hint_size(chars: &[u16], font: &bfe_render::interface::Font, scale: f64, width: f64, sizes: &[f64]) -> Option<(usize, f64)> {
    sizes.iter().find_map(|size| {
        let scale = scale * size;
        hint_break(chars, font, scale, scale * HINT_SPACING, width).map(|split| (split, scale))
    })
}

#[test]
fn a_long_hint_shrinks_to_two_lines_and_english_keeps_its_size() {
    use bfe_render::interface::{Font, Glyph};
    let mut font = Font::default();
    let text: Vec<_> = "[BOTÃO ESQ. DO MOUSE] ou [BOTÃO DIR.] para atirar".encode_utf16().collect();
    for &code in &text {
        font.glyphs.insert(code, Glyph { page: 0, advance: 1., bounds: [0.; 4], uv: [0.; 4] });
    }
    let whole = font.width(&text, 1., HINT_SPACING);
    assert_eq!(hint_size(&text, &font, 1., whole, &HINT_SIZES), Some((text.len(), 1.)));
    let narrow = whole * 0.47;
    assert_eq!(hint_size(&text, &font, 1., narrow, &HINT_SIZES[..1]), None);
    let (split, scale) = hint_size(&text, &font, 1., narrow, &HINT_SIZES).unwrap();
    assert!((0.7..1.).contains(&scale));
    for line in [&text[..split], &text[split + 1..]] {
        assert!(font.width(line, scale, scale * HINT_SPACING) <= narrow + 1e-6);
    }
}

#[test]
fn control_hints_wrap_outside_bindings_or_fall_back() {
    use bfe_render::interface::{Font, Glyph};
    let mut font = Font::default();
    let text: Vec<_> = "Use [MOUSE WHEEL UP] now".encode_utf16().collect();
    for &code in &text {
        font.glyphs.insert(code, Glyph {
            page: 0, advance: 1., bounds: [0.; 4], uv: [0.; 4],
        });
    }
    assert_eq!(hint_break(&text, &font, 1., 0., 24.), Some(text.len()));
    assert_eq!(hint_break(&text, &font, 1., 0., 20.), Some(20));
    assert_eq!(hint_break(&text, &font, 1., 0., 19.), None);
}

/// Both the centered target label and the bordered hint are originally tiny.
/// Only a hint has a wrapping width. Never split a bracketed key name.
/// Use the larger cut of the original game font for complete words instead of
/// stretching four-pixel lowercase letters. Keep the authored layout as fallback.
/// Without a colour it only tells whether the text fits, and keeps its break and scale in `fit`
/// for the call that draws the same text.
pub(super) fn native_caption(
    p: &mut Painter<'_>, w: &Widget, color: Option<Color>, text: Arguments<'_>, wrap: Option<f64>, fit: &mut Option<(usize, f64)>,
) -> bool {
    if w.align != 2 || !w.shadow || font_role(&w.font) != crate::surface::FONT_TINY {
        return false;
    }
    let grid = p.grid();
    let center = if wrap.is_some() {
        [w.at[0] + w.text_box[0] * 0.5, w.at[1] + w.text_box[1] * 0.5]
    } else {
        let tiny = p.surface.font(crate::surface::FONT_TINY);
        [w.at[0] + w.text_box[0] * 0.5, w.at[1] + tiny.caps_middle() * TEXT_SCALE]
    };
    let (batch, font) = p.surface.batch_and_font(crate::surface::FONT_LARGE);
    struct Hint([u16; CAPTION_GLYPHS], usize);
    impl Write for Hint {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for code in s.encode_utf16() {
                *self.0.get_mut(self.1).ok_or(std::fmt::Error)? = code;
                self.1 += 1;
            }
            Ok(())
        }
    }
    let mut hint = Hint([0; CAPTION_GLYPHS], 0);
    if hint.write_fmt(text).is_err() { return false; }
    let chars = &hint.0[..hint.1];
    if chars.len() > p.glyph_limit || (0..chars.len()).any(|i| !font.writes(chars, i)) || batch.count + chars.len() * 2 > p.limit {
        return false;
    }
    if fit.is_none() {
        let (sizes, share) = if bfe_render::hud_model2::language::active().code() == "en" { (&HINT_SIZES[..1], 1.) } else { (&HINT_SIZES[..], HINT_DARK) };
        *fit = hint_size(chars, font, p.unit * CAPTION_SCALE, wrap.unwrap_or(f64::INFINITY) * p.unit * share, sizes);
    }
    let Some((split, scale)) = *fit else { return false };
    let Some(color) = color else { return true };
    let spacing = scale * HINT_SPACING;
    let step = (p.unit * 15.5).round();
    let rest = &chars[split..];
    let lines = [&chars[..split], rest.strip_prefix(&[u16::from(b' ')]).unwrap_or(rest)];
    let mid = if split == chars.len() { 0. } else { step * 0.5 };
    for (i, run) in lines.iter().enumerate() {
        let baseline = i as f64 * step - mid - font.caps_middle() * scale;
        for (offset, tint) in [(1., [0., 0., 0., color[3]]), (0., color)] {
            font.layout([0., baseline], run, 2, scale, spacing, 1., |g, r| {
                let [x, y] = grid.snap([center[0] + (r[0] + offset) / p.unit, center[1] + (r[1] + offset) / p.unit]);
                batch.quad(p.matrix, [x, y, x + (r[2] - r[0]) / p.unit, y + (r[3] - r[1]) / p.unit],
                           g.page, g.uv, tint, 0., 0);
            });
        }
    }
    true
}
