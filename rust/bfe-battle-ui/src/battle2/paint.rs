use super::Caption;
use crate::BattleUiSurface;
use bfe_render::{
    hud_model2::{catalog::Catalog, Widget, PLANE},
    interface::{anchor, rotate_z, translate, Anchor, Color, Font, Instrument, Matrix, QUADS, UV},
};
use std::fmt::{Arguments, Write};

pub const WHITE: Color = [0.95, 0.96, 0.98, 1.];

/// One model unit of a HUD model, at a `Scale` of one, covers a fifth of the picture's height
/// (measured on the 2005 game's frames: the infinity disc, the reticle and the weapon
/// backdrop all agree).
pub const MODEL_UNIT: f64 = 0.2 * PLANE[1];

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
            if self.len + usize::from(space) >= self.chars.len() {
                self.discarded += 1 + usize::from(space) + chars.count();
                break;
            }
            if space {
                self.chars[self.len] = glyph(self.font, ' ');
                self.len += 1;
            }
            self.chars[self.len] = glyph(self.font, ch);
            self.len += 1;
        }
        Ok(())
    }
}

impl<'a> Caption<'a> {
    pub(super) fn resolve(self, catalog: &'a Catalog) -> &'a str {
        match self {
            Self::Key(key) => catalog.localized(key).unwrap_or(key),
            Self::Literal(text) => text,
        }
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
        let unit = (w / PLANE[0]).min(h / PLANE[1]);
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
        let texture = self.art(&w.bitmap);
        let [x, y, width, height] = w.rect;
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
            spacing,
        } = setting;
        let scale = TEXT_SCALE * scale;
        let role = font_role(font_name);
        let layers = if shadow { 2 } else { 1 };
        let matrix = self.matrix;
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
        if shadow {
            let offset = 1.;
            font.draw(
                batch,
                matrix,
                x + offset,
                y + offset,
                text,
                [0., 0., 0., color[3]],
                align,
                scale,
                spacing,
                0.,
            );
        }
        font.draw(
            batch,
            matrix,
            x,
            y,
            text,
            color,
            align,
            scale,
            spacing,
            0.,
        );
    }

    /// The rows `args` takes when broken at spaces to fit `rows.width` (the definition's
    /// `TextBreak Word`), at most `rows.count`.
    pub fn wrapped_rows(&mut self, setting: Setting<'_>, rows: Rows, args: Arguments<'_>) -> usize {
        self.wrap(setting, rows, 0, None, args)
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
        self.wrap(setting, rows, 0, Some(color), args)
    }

    /// [`Painter::set_wrapped`] from the text's row `skip` on: the rows before it are left out.
    pub fn set_wrapped_after(
        &mut self,
        setting: Setting<'_>,
        rows: Rows,
        skip: usize,
        color: Color,
        args: Arguments<'_>,
    ) -> usize {
        self.wrap(setting, rows, skip, Some(color), args)
    }

    fn wrap(
        &mut self,
        setting: Setting<'_>,
        rows: Rows,
        skip: usize,
        color: Option<Color>,
        args: Arguments<'_>,
    ) -> usize {
        let scale = TEXT_SCALE * setting.scale;
        let spacing = setting.spacing;
        let role = font_role(setting.font);
        let layers = if setting.shadow { 2 } else { 1 };
        let matrix = self.matrix;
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
        let text = &line.chars[..line.len.min(glyph_limit)];
        let mut omitted = if color.is_some() {
            (line.len - text.len() + line.discarded) * layers
        } else {
            0
        };
        let space = glyph(font, ' ');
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
            for i in start + 1..=text.len() {
                run_width += font.width(&text[i - 1..i], scale, spacing);
                if run_width > rows.width {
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
                if i < text.len() && text[i] == space && !in_button {
                    last_space = Some(i);
                }
                end = i;
            }
            if fit < text.len() {
                end = last_space.filter(|&b| b > start).unwrap_or(fit.max(start + 1));
            }
            if let Some(color) = color.filter(|_| row >= skip) {
                let run = &text[start..end];
                let allowed = run.len().min(limit.saturating_sub(batch.count) / layers);
                omitted += (run.len() - allowed) * layers;
                let run = &run[..allowed];
                let y = rows.at[1] + (row - skip) as f64 * rows.step;
                if setting.shadow {
                    let black = [0., 0., 0., color[3]];
                    font.draw(batch, matrix, x + 1., y + 1., run, black, setting.align, scale, spacing, 0.);
                }
                font.draw(batch, matrix, x, y, run, color, setting.align, scale, spacing, 0.);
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
