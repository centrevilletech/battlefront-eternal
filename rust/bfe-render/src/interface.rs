//! Bitmap interface geometry shared by battle HUD and other Rust screens.
//! Ports interface/batch.js and interface/space.js. All
//! frame writes use retained storage; font pages and glyphs are cold assets.
use std::collections::HashMap;
use std::fmt::{self, Write};

mod messages;
mod names;
pub use names::{NameLayout, NameTag};
pub use messages::MessagePanel;

pub const QUADS: usize = 2048;
pub type Matrix = [f64; 16];
pub type Color = [f64; 4];
pub const UV: [f64; 4] = [0., 0., 1., 1.];
pub const IDENTITY: Matrix = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

/// Keep a burst steady for eight ticks after the last hit, then fade to zero
/// by half a second. Both HUDs refresh one cue instead of adding flashes.
pub fn damage_strength(age_seconds: f64) -> f64 {
    ((0.5 - age_seconds) / (0.5 - 8. / 60.)).clamp(0., 1.)
}

// anchorMatrix: preserve the interface's fixed perspective and its y-down
// plane rather than rescaling groups with the physical canvas aspect.
pub fn anchor(ax: f64, ay: f64, safe: bool, height: f64) -> Matrix {
    let (ax, ay) = if safe { (0.05 + 0.9 * ax, 0.05 + 0.9 * ay) } else { (ax, ay) };
    [
        1.,
        0.,
        0.,
        0.,
        0.,
        -768. / height,
        0.,
        0.,
        0.,
        0.,
        1.,
        0.,
        (ax - 0.5) * 1024.,
        -(ay - 0.5) * 768.,
        -1024. / (2. * (std::f64::consts::PI / 6.).tan()),
        1.,
    ]
}

// Matrix4.multiplyMatrices, in the original operation order. Keeping f64
// until the final corner store matches Vector3.applyMatrix4's rounding.
pub fn mul(a: Matrix, b: Matrix) -> Matrix {
    let mut out = [0.; 16];
    for j in 0..4 {
        for i in 0..4 {
            out[j * 4 + i] =
                a[i] * b[j * 4] + a[4 + i] * b[j * 4 + 1] + a[8 + i] * b[j * 4 + 2] + a[12 + i] * b[j * 4 + 3];
        }
    }
    out
}
// translate/rotate_y/rotate_z/scale port the Matrix4 operations used by
// BattleHud. They multiply a full local matrix rather than editing a world
// translation in place: a panel's depth and tilt affect its final perspective.
// All matrices remain f64 until Batch writes the final vertex floats.
pub fn translate(a: Matrix, x: f64, y: f64, z: f64) -> Matrix {
    let mut b = IDENTITY;
    b[12] = x;
    b[13] = y;
    b[14] = z;
    mul(a, b)
}
pub fn rotate_y(a: Matrix, angle: f64) -> Matrix {
    let (s, c) = (angle.sin(), angle.cos());
    mul(a, [c, 0., -s, 0., 0., 1., 0., 0., s, 0., c, 0., 0., 0., 0., 1.])
}
pub fn rotate_z(a: Matrix, angle: f64) -> Matrix {
    let (s, c) = (angle.sin(), angle.cos());
    mul(a, [c, s, 0., 0., -s, c, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.])
}
pub fn scale(a: Matrix, x: f64) -> Matrix {
    mul(a, [x, 0., 0., 0., 0., x, 0., 0., 0., 0., x, 0., 0., 0., 0., 1.])
}
pub fn alpha(mut color: Color, a: f64) -> Color {
    color[3] *= a;
    color
}
pub fn mix(a: Color, b: Color, t: f64) -> Color {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

#[derive(Clone, Copy, Default)]
pub struct Asset {
    pub texture: i32,
    pub width: f64,
    pub height: f64,
    pub ready: bool,
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Draw {
    pub first: usize,
    pub count: usize,
    pub texture: u32,
    pub mask: u32,
}

/// Independent groups of artwork on the player's visor. Keep the role with
/// the publisher. It knows which quads belong together even when a texture
/// run spans several groups or when the player changes vehicle or class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instrument {
    Teams,
    FriendlyScore,
    OpposingScore,
    Clock,
    Target,
    /// The first quad is the stationary map disc. Moving contacts and
    /// labels may extend past its edge without changing the radius.
    Radar,
    /// The player explicitly opened the full map. Its square, north-up
    /// background is the first quad, followed by markers and place names.
    TacticalMap,
    Systems,
    Flags,
    Capture,
    Health,
    Equipment,
    Primary,
    Secondary,
    PrimaryLabel,
    SecondaryLabel,
    Jetpack,
    Seating,
    Prompt,
    Offer,
    Messages,
    Chat,
    Stats,
    Performance,
}

/// Semantic ranges for an optional second projection of a published batch.
/// Each pivot is in top-left viewport fractions. Indices refer to the
/// current observation's names and flags. Texture runs remain unchanged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// The virtual viewport in authored HUD units, before a monitor or
    /// headset projection. One unit has the same size on both axes.
    Instrument(Instrument, [f64; 2]),
    Aim([f64; 2]),
    Lock([f64; 2]),
    Name(usize, [f64; 2]),
    Flag(usize, [f64; 2]),
    /// Maximum size of each corner as a fraction of the source viewport.
    Bracket([f64; 2]),
}

// Batch retains the prior frame's bytes even after its active count resets.
// A smaller new batch may leave old vertices beyond its draw range, but those
// vertices never acquire a draw record. A later larger batch compares and
// updates them normally. This mirrors Batch.begin/end without clearing arrays.
pub struct Batch {
    pub position: Vec<f32>,
    pub uv: Vec<f32>,
    pub mask_uv: Vec<f32>,
    pub tint: Vec<f32>,
    pub draws: Vec<Draw>,
    pub track_anchors: bool,
    pub anchors: Vec<(std::ops::Range<usize>, Anchor)>,
    pub count: usize,
    pub start: usize,
    pub end: usize,
}
impl Default for Batch {
    fn default() -> Self {
        Self::new()
    }
}
impl Batch {
    pub fn new() -> Self {
        Self {
            position: vec![0.; QUADS * 12],
            uv: vec![0.; QUADS * 8],
            mask_uv: vec![0.; QUADS * 8],
            tint: vec![0.; QUADS * 16],
            draws: Vec::with_capacity(QUADS),
            track_anchors: false,
            anchors: Vec::new(),
            count: 0,
            start: QUADS * 4,
            end: 0,
        }
    }
    // Batch.begin/end retain previous bytes so unchanged quads need no upload.
    pub fn begin(&mut self) {
        self.count = 0;
        self.draws.clear();
        self.anchors.clear();
        self.start = QUADS * 4;
        self.end = 0;
    }
    pub fn mark(&mut self, first: usize, anchor: Anchor) {
        if self.track_anchors && first < self.count {
            self.anchors.push((first..self.count, anchor));
        }
    }

    /// The flight mouse aim's cursor: a ring, with dots leading to it from the reticle. `reticle` is a
    /// share of the screen; `cursor` is in radii of the standard circle.
    pub fn mouse_aim(&mut self, height: f64, aspect: f64, reticle: [f64; 2], cursor: [f64; 2], solid: u32) {
        // Sizes as shares of the screen's height.
        const CIRCLE: f64 = 0.175;
        const RING: f64 = 0.012;
        const LINE: f64 = 1. / 720.;
        const SPACING: f64 = 0.024;
        const DOT: f64 = 0.0024;
        const SEGMENTS: u32 = 32;
        const DARK: Color = [0., 0., 0., 0.55];
        const LIGHT: Color = [1., 1., 1., 0.86];
        const UV: [f64; 4] = [0., 0., 1., 1.];
        let aspect = if aspect.is_finite() && aspect > 0. { aspect } else { 4. / 3. };
        // A matrix whose unit is the screen's height both ways, so the ring is round at any aspect.
        let to_height = [1024. / aspect, 0., 0., 0., 0., height, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        let at = mul(anchor(reticle[0], reticle[1], false, height), to_height);
        let [dx, dy] = [cursor[0] * CIRCLE, cursor[1] * CIRCLE];
        for (half, color) in [(2. * LINE, DARK), (LINE, LIGHT)] {
            for i in 0..SEGMENTS {
                let point = |i: u32| {
                    let angle = f64::from(i) / f64::from(SEGMENTS) * std::f64::consts::TAU;
                    [dx + RING * angle.cos(), dy + RING * angle.sin()]
                };
                let (a, b) = (point(i), point(i + 1));
                let along = rotate_z(translate(at, a[0], a[1], 0.), (b[1] - a[1]).atan2(b[0] - a[0]));
                self.quad(along, [0., -half, (b[0] - a[0]).hypot(b[1] - a[1]), half], solid, UV, color, 0., 0);
            }
        }
        // Spaced from the reticle, so they stay put as the cursor moves along a line, and short of the ring.
        let distance = dx.hypot(dy);
        let reach = distance - (RING + 2. * LINE) - SPACING * 0.5;
        for k in 1..=(reach / SPACING).max(0.) as u32 {
            let t = f64::from(k) * SPACING / distance;
            let dot = translate(at, dx * t, dy * t, 0.);
            for (half, color) in [(DOT + LINE, DARK), (DOT, LIGHT)] {
                self.quad(dot, [-half, -half, half, half], solid, UV, color, 0., 0);
            }
        }
    }

    /// Two layers' worth of opacity on the visor. This lifts a 40% idle
    /// gauge to 64% without changing the fade clock or its endpoints.
    pub fn instrument_opacity(&self, alpha: f64) -> f64 {
        if self.track_anchors { alpha * (2. - alpha) } else { alpha }
    }

    /// The authored red and blue digits nearly disappear against space.
    /// Keep their hue, preserve neutral pulse colours and let the existing
    /// outline provide separation on snow and bright skies.
    pub fn score_ink(&self, color: Color) -> Color {
        if !self.track_anchors {
            return color;
        }
        let [r, g, b, a] = color;
        let peak = r.max(g).max(b);
        if peak <= 0. {
            return color;
        }
        let saturation = ((peak - r.min(g).min(b)) * 4.).clamp(0., 1.);
        let channel = |v| v + saturation * (0.34 + 0.66 * v / peak - v);
        [channel(r), channel(g), channel(b), self.instrument_opacity(a)]
    }

    // Retains the ported JS/GL call-site signature without an extra wrapper struct.
    #[allow(clippy::too_many_arguments)]
    pub fn quad(&mut self, m: Matrix, rect: [f64; 4], texture: u32, uv: [f64; 4], tint: Color, z: f64, mask: u32) {
        self.corners(m, rect, texture, [[uv[0], uv[1]], [uv[0], uv[3]], [uv[2], uv[1]], [uv[2], uv[3]]], tint, z, mask);
    }
    // Batch.quadCorners: the minimap's rotated art retains a fixed mask UV.
    #[allow(clippy::too_many_arguments)]
    pub fn corners(&mut self, m: Matrix, r: [f64; 4], texture: u32, uv: [[f64; 2]; 4], tint: Color, z: f64, mask: u32) {
        let xy = [[r[0], r[1]], [r[0], r[3]], [r[2], r[1]], [r[2], r[3]]];
        self.vertices(m, xy, texture, uv, [tint; 4], z, mask);
    }

    /// A single soft rim behind both games' instruments. Four adjoining strips
    /// keep the corners at the same opacity as the sides, even under rapid fire.
    /// The outer and inner rectangles are in full-window HUD coordinates.
    pub fn damage_edges(&mut self, solid: u32, strength: f64) {
        if strength <= 0. || self.count + 4 > QUADS {
            return;
        }
        let m = anchor(0.5, 0.5, false, 768.);
        let outer = [[-512., -384.], [512., -384.], [512., 384.], [-512., 384.]];
        let inner = outer.map(|p| p.map(|v| v * 0.68));
        let red = [223. / 255., 32. / 255., 32. / 255., 0.38 * strength.min(1.)];
        let clear = [red[0], red[1], red[2], 0.];
        for i in 0..4 {
            let j = (i + 1) % 4;
            let xy = [outer[i], inner[i], outer[j], inner[j]];
            self.vertices(m, xy, solid, [[0.5; 2]; 4], [red, clear, red, clear], 0., 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn vertices(&mut self, m: Matrix, xy: [[f64; 2]; 4], texture: u32, uv: [[f64; 2]; 4], tint: [Color; 4], z: f64, mask: u32) {
        if texture == 0 || self.count >= QUADS {
            return;
        }
        let i = self.count;
        self.count += 1;
        // Batch.corner uses the original strip corner order: left/top, left/bottom,
        // right/top, right/bottom. The two index triangles can therefore remain the
        // same for every frame. Mask coordinates stay unrotated when minimap art UVs
        // rotate; ordinary quads use the same mask coordinates even when unmasked.
        for k in 0..4 {
            let (x, y) = (xy[k][0], xy[k][1]);
            let d = 1. / (m[3] * x + m[7] * y + m[11] * z + m[15]);
            let p = [
                ((m[0] * x + m[4] * y + m[8] * z + m[12]) * d) as f32,
                ((m[1] * x + m[5] * y + m[9] * z + m[13]) * d) as f32,
                ((m[2] * x + m[6] * y + m[10] * z + m[14]) * d) as f32,
            ];
            let u = [uv[k][0] as f32, uv[k][1] as f32];
            let mu = [(k / 2) as f32, (k % 2) as f32];
            let t = tint[k].map(|v| v as f32);
            let v = i * 4 + k;
            // Compare the values after their Float32 rounding. Comparing f64 corner
            // results to previous f32 bytes would mark almost every static vertex dirty.
            // One enclosing changed span is enough for all four GPU attribute buffers;
            // their differing strides are applied only when those mirrors are copied.
            if self.position[v * 3..v * 3 + 3] != p
                || self.uv[v * 2..v * 2 + 2] != u
                || self.mask_uv[v * 2..v * 2 + 2] != mu
                || self.tint[v * 4..v * 4 + 4] != t
            {
                self.position[v * 3..v * 3 + 3].copy_from_slice(&p);
                self.uv[v * 2..v * 2 + 2].copy_from_slice(&u);
                self.mask_uv[v * 2..v * 2 + 2].copy_from_slice(&mu);
                self.tint[v * 4..v * 4 + 4].copy_from_slice(&t);
                self.start = self.start.min(v);
                self.end = self.end.max(v + 1);
            }
        }
        // Batch.quad merges only adjacent runs with equal texture and mask handles.
        // Sorting all quads by texture would change translucent overlaps, especially
        // labels over panels and flashing flags over objective and unit markers.
        if let Some(last) = self.draws.last_mut() {
            if last.texture == texture && last.mask == mask {
                last.count += 6;
                return;
            }
        }
        self.draws.push(Draw { first: i * 6, count: 6, texture, mask });
    }
}

#[derive(Clone, Copy, Default)]
// Fonts.constructor resolves each client to a numeric asset handle once.
// Bounds are in pen coordinates with y down, while UVs stay in the imported
// atlas's coordinates. They are not re-normalized against upgraded atlas
// pixel dimensions, since those atlases preserve the source UV rectangles.
pub struct Glyph {
    pub page: u32,
    pub advance: f64,
    pub bounds: [f64; 4],
    pub uv: [f64; 4],
}
impl Glyph {
    pub fn scaled_bounds(&self, scale: f64) -> [f64; 4] {
        self.bounds.map(|v| (v * scale + 0.5).floor())
    }
}
/// Our own face behind a game's bitmap font, which stops at the Western European letters.
/// Glyphs are drawn into the shared texture of `bfe_text` when a text first needs them.
#[derive(Clone, Copy, Debug)]
pub struct Own {
    /// The handle of that texture.
    pub page: u32,
    pub weight: u16,
    /// Device pixels of one interface unit.
    pub unit: f64,
    em: f64,
    baseline: f64,
    /// Width of our Latin and Cyrillic letters, as condensed as the game's.
    narrow: f64,
    /// Sizes of Thai and of Chinese, Japanese and Korean, which fill more of the line.
    tall: [f64; 2],
    /// The letters below U+0220 the game's font has, one bit each.
    held: [u32; 17],
}
impl Own {
    /// The em and width of the letter `code` begins.
    fn size(&self, code: u16) -> (f64, f64) {
        match code {
            0xe00..=0xe7f => (self.tall[0], 1.),
            0x1100..=0x11ff | 0x2e80.. => (self.tall[1], 1.),
            _ => (self.em, self.narrow),
        }
    }
    fn step(&self, text: &[u16], scale: f64, spacing: f64) -> f64 {
        if bfe_text::hidden(char::from_u32(text[0].into()).unwrap_or(' ')) {
            return 0.;
        }
        let (em, narrow) = self.size(text[0]);
        bfe_text::advance(text, self.weight).map_or(0., |v| v * em * narrow * scale + spacing)
    }
    /// Emits the picture of one letter and its marks; returns its step.
    fn draw(
        &self, text: &[u16], [pen, y]: [f64; 2], scale: f64, spacing: f64, unit: f64, emit: &mut impl FnMut(&Glyph, [f64; 4]),
    ) -> f64 {
        let (em, narrow) = self.size(text[0]);
        let em = em * scale;
        let drawn = bfe_text::glyph(text, self.weight, em * unit, narrow);
        if let Some(g) = drawn.filter(|g| g.uv[0] < g.uv[2]) {
            let base = y + self.baseline * scale;
            let [l, t, r, b] = g.rect.map(|v| v * em);
            emit(&Glyph { page: self.page, uv: g.uv, ..Glyph::default() }, [pen + l, base + t, pen + r, base + b]);
        }
        self.step(text, scale, spacing)
    }
    fn holds(&self, glyphs: &HashMap<u16, Glyph>, code: u16) -> bool {
        match self.held.get(usize::from(code / 32)) {
            Some(bits) => bits >> (code % 32) & 1 != 0,
            None => glyphs.contains_key(&code),
        }
    }
}
#[derive(Clone)]
pub struct Font {
    pub height: f64,
    pub glyphs: HashMap<u16, Glyph>,
    pub own: Option<Own>,
}
impl Default for Font {
    fn default() -> Self {
        Self { height: 18., glyphs: HashMap::new(), own: None }
    }
}
/// A letter of an alphabet or an accent on it, which join into a word; not Thai, Han or kana.
fn letter(code: u16) -> bool {
    matches!(code, 0x41..=0x5a | 0x61..=0x7a | 0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x24f | 0x300..=0x36f | 0x370..=0x52f | 0x1e00..=0x1fff)
}

/// What a unit of a text draws.
enum Part<'a> {
    /// The game font's glyph.
    Game(&'a Glyph),
    /// Our face's picture of this many units.
    Own(&'a Own, usize),
    /// Our face's question mark: no font at hand has the character.
    Unknown(&'a Own),
    /// Nothing: it is drawn with the unit before it, or the font alone lacks it.
    Nothing,
}
const UNKNOWN: u16 = b'?' as u16;

/// Reads a text in order and decides once for each word which face writes it. A word never
/// mixes the two.
pub struct Reader<'a> {
    font: &'a Font,
    text: &'a [u16],
    word: std::ops::Range<usize>,
    /// Whether our face writes the word.
    ours: bool,
}
impl<'a> Reader<'a> {
    fn part(&mut self, i: usize) -> Part<'a> {
        let font = self.font;
        let code = self.text[i];
        let game = || font.glyphs.get(&code);
        let Some(own) = &font.own else { return game().map_or(Part::Nothing, Part::Game) };
        let ours = letter(code) && self.ours(own, i);
        let single = self.text.get(i + 1).is_none_or(|&next| next < 0x300) && code < 0x300;
        let count = if single { 1 } else { bfe_text::cluster(self.text, i) };
        if let Some(glyph) = (!ours && count == 1).then(game).flatten() {
            return Part::Game(glyph);
        }
        let text = &self.text[i..i + count];
        if count == 0 {
            Part::Nothing
        } else if bfe_text::advance(text, own.weight).is_some() {
            Part::Own(own, count)
        } else if char::from_u32(code.into()).is_some_and(|ch| bfe_text::joins(ch) || ch.is_whitespace()) {
            font.glyphs.get(&32).map_or(Part::Nothing, Part::Game)
        } else {
            font.unknown().map_or(Part::Unknown(own), Part::Game)
        }
    }
    /// Whether our face writes the word around `i`: the game's font lacks a letter of it, or
    /// the letters of the display language.
    fn ours(&mut self, own: &Own, i: usize) -> bool {
        if !self.word.contains(&i) {
            let (before, after) = self.text.split_at(i);
            let start = i - before.iter().rev().take_while(|&&c| letter(c)).count();
            let end = i + after.iter().take_while(|&&c| letter(c)).count();
            let needed = bfe_text::needed_letter();
            let held = |code| own.holds(&self.font.glyphs, code);
            self.ours = needed != 0 && !held(needed) || !self.text[start..end].iter().all(|&code| held(code));
            self.word = start..end;
        }
        self.ours
    }
    /// How far the pen moves over the unit at `i`: each advance rounds on its own, including
    /// scaled countdown and stat text. Our face keeps its exact advances. A mark on the letter
    /// before it adds nothing, nor does a character this font lacks when it stands alone.
    pub fn step(&mut self, i: usize, scale: f64, spacing: f64) -> f64 {
        match self.part(i) {
            Part::Nothing => 0.,
            Part::Game(g) => (g.advance * scale + 0.5).floor() + spacing,
            Part::Own(own, count) => own.step(&self.text[i..i + count], scale, spacing),
            Part::Unknown(own) => own.step(&[UNKNOWN], scale, spacing),
        }
    }
}
impl Font {
    /// Add our face, as large as this font's capitals and on its baseline.
    pub fn complete(&mut self, page: u32, weight: u16, unit: f64) {
        let capital = [72, 69, 65].iter().find_map(|code| self.glyphs.get(code)).map(|g| g.bounds);
        let [_, top, _, bottom] = capital.unwrap_or([0., self.height * 0.2, 0., self.height * 0.8]);
        let em = (bottom - top) / 0.69;
        // The same letters in both faces tell how condensed the game's is.
        let (theirs, ours) = b"aeinorst".iter().fold((0., 0.), |(theirs, ours), &ch| {
            let code = u16::from(ch);
            match (self.glyphs.get(&code), bfe_text::advance(&[code], weight)) {
                (Some(g), Some(advance)) => (theirs + g.advance, ours + advance * em),
                _ => (theirs, ours),
            }
        });
        let narrow = if ours > 0. { (theirs / ours).clamp(0.82, 1.) } else { 1. };
        let tall = [em.min(self.height / 1.15), (em * 0.9).min(self.height)];
        let mut held = [0; 17];
        for &code in self.glyphs.keys() {
            if let Some(bits) = held.get_mut(usize::from(code / 32)) {
                *bits |= 1 << (code % 32);
            }
        }
        self.own = Some(Own { page, weight, unit, em, baseline: bottom, narrow, tall, held });
    }
    /// The glyph that stands for a character no font at hand has.
    fn unknown(&self) -> Option<&Glyph> {
        [0xfffd, UNKNOWN].into_iter().find_map(|code| self.glyphs.get(&code))
    }
    pub fn reader<'a>(&'a self, text: &'a [u16]) -> Reader<'a> {
        Reader { font: self, text, word: 0..0, ours: false }
    }
    /// Whether the text's letter at `i` can be drawn, or belongs to the one before it. One
    /// that cannot is shown as a question mark.
    pub fn writes(&self, text: &[u16], i: usize) -> bool {
        let Some(own) = &self.own else { return self.glyphs.contains_key(&text[i]) };
        let count = bfe_text::cluster(text, i);
        count == 0 || count == 1 && self.glyphs.contains_key(&text[i])
            || bfe_text::advance(&text[i..i + count], own.weight).is_some()
    }
    // Fonts.width deliberately includes the trailing spacing and rounds each
    // advance separately.
    pub fn width(&self, text: &[u16], scale: f64, spacing: f64) -> f64 {
        let mut reader = self.reader(text);
        (0..text.len()).fold(0., |width, i| width + reader.step(i, scale, spacing))
    }
    // Fonts.capsMiddle uses the capital A rather than half a line height when
    // available. Flight prompts are capital labels; centring their visible box
    // keeps the prompt in the same vertical band for fonts with descenders.
    pub fn caps_middle(&self) -> f64 {
        self.glyphs.get(&65).map_or(self.height / 2., |g| (g.bounds[1] + g.bounds[3]) / 2.)
    }
    // Fonts.draw: missing glyphs have neither a quad nor an advance. The
    // bitmap's box is rounded after scaling, while its baseline stays f64.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        batch: &mut Batch,
        m: Matrix,
        x: f64,
        y: f64,
        text: &[u16],
        tint: Color,
        align: u32,
        scale: f64,
        spacing: f64,
        z: f64,
    ) {
        let unit = self.own.map_or(1., |own| own.unit);
        self.layout([x, y], text, align, scale, spacing, unit, |g, rect| {
            batch.quad(m, rect, g.page, g.uv, tint, z, 0);
        });
    }

    /// Visit the same glyphs and boxes as draw, allowing a screen to align each
    /// finished box to its own pixel grid without rounding the running pen.
    /// `unit` is the size of one unit of the boxes in device pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn layout(
        &self,
        [x, y]: [f64; 2],
        text: &[u16],
        align: u32,
        scale: f64,
        spacing: f64,
        unit: f64,
        mut emit: impl FnMut(&Glyph, [f64; 4]),
    ) {
        // Fonts.draw measures before moving the pen. Right/centre alignment includes
        // the final spacing unit, as in the original interface. Glyph bounds and
        // advances each round after scaling; rounding the complete string width or
        // transform instead would shift countdown digits and scaled stat labels.
        let width = self.width(text, scale, spacing);
        let mut pen = match align {
            1 => x - width,
            2 => x - width * 0.5,
            _ => x,
        };
        let mut reader = self.reader(text);
        for i in 0..text.len() {
            pen += match reader.part(i) {
                Part::Nothing => 0.,
                Part::Own(own, count) => own.draw(&text[i..i + count], [pen, y], scale, spacing, unit, &mut emit),
                Part::Unknown(own) => own.draw(&[UNKNOWN], [pen, y], scale, spacing, unit, &mut emit),
                Part::Game(g) => {
                    if g.bounds[0] < g.bounds[2] {
                        let r = g.scaled_bounds(scale);
                        emit(g, [pen + r[0], y + r[1], pen + r[2], y + r[3]]);
                    }
                    (g.advance * scale + 0.5).floor() + spacing
                }
            };
        }
    }
}

// Number labels use stack storage, including the reserve slash and clock.
// This replaces String/format! in frame paths without a small-string heap.
pub struct Label {
    pub chars: [u16; 64],
    pub len: usize,
}
impl Default for Label {
    fn default() -> Self {
        Self { chars: [0; 64], len: 0 }
    }
}
impl Write for Label {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.encode_utf16() {
            if self.len == 64 {
                return Err(fmt::Error);
            }
            self.chars[self.len] = c;
            self.len += 1;
        }
        Ok(())
    }
}
impl Label {
    pub fn text(&self) -> &[u16] {
        &self.chars[..self.len]
    }
}
