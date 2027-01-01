//! Glyphs drawn when a text first needs them, in one texture every interface shares. A base
//! letter and the marks on it (a Thai vowel and tone, an accent) are shaped together and make
//! one picture, so the callers' loops over characters stay as they are: the first unit draws
//! the picture and the others add nothing.
use crate::faces::Face;
use harfrust::{FontRef, ShapeOptions, ShaperData, UnicodeBuffer};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, OnceLock};
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::{Format, Transform, Vector};

/// The texture is this wide and high, which every graphics card the game runs on can hold.
/// Its rows take memory from the top as glyphs need them.
pub const SIDE: usize = 2048;
/// Rows of the texture that are uploaded together.
const BAND: usize = 64;
/// The last rows wait for a frame that needs more letters than the others hold: the rest of
/// its letters are drawn there at `SPARE` pixels to the em, less sharp for that one frame.
const KEPT: usize = SIDE - 256;
// Keep room for a full batch of 2048 different Han glyphs, including their borders.
// Only overflow glyphs use this small size. The next frame can still use at least 24 px.
const SPARE: u16 = 12;
const MARKS: usize = 6;
const BLANKS: usize = 512;
/// How far above and below the baseline a mark may reach, in ems. All of Thai stays inside.
const LINE: [f32; 2] = [-1.25, 0.57];
/// Frames a row of glyphs is left alone after its last use. Two interfaces may each begin a
/// frame between drawing a letter and showing it.
const IDLE: u32 = 8;

/// Whether a unit belongs to the letter before it.
fn joined(code: u32) -> bool {
    code >= 0x300 && matches!(code, 0x300..=0x36f | 0x483..=0x489 | 0xe31 | 0xe33..=0xe3a | 0xe47..=0xe4e
        | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x200d | 0x20d0..=0x20ff | 0x3099 | 0x309a
        | 0xdc00..=0xdfff | 0xfe00..=0xfe0f | 0xfe20..=0xfe2f)
}

/// Whether `ch` is a mark on the letter before it.
pub fn joins(ch: char) -> bool {
    joined(u32::from(ch))
}

/// A character that draws nothing and takes no room: a mark of the writing direction, a place a
/// line may break, a joiner, a choice between forms of a letter.
pub fn hidden(ch: char) -> bool {
    matches!(u32::from(ch), 0..=0x1f | 0x7f..=0x9f | 0xad | 0x61c | 0x180e | 0x200b..=0x200f
        | 0x2028..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfeff | 0xfff9..=0xfffb)
}

/// The units drawn together from `at`: 0 when `at` belongs to the letter before it.
pub fn cluster(text: &[u16], at: usize) -> usize {
    let mark = |i: usize| text.get(i).is_some_and(|&c| joined(u32::from(c)));
    if at > 0 && mark(at) {
        return 0;
    }
    1 + (at + 1..text.len()).take_while(|&i| mark(i)).count()
}

/// A glyph in ems from the pen on the baseline, y down. `uv` is empty for a blank one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Drawn {
    pub rect: [f64; 4],
    pub uv: [f64; 4],
}

type Units = [u16; MARKS];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    units: Units,
    face: Face,
    pixels: u16,
    /// The width in hundredths of the face's own.
    narrow: u8,
}

#[derive(Clone, Copy, Default)]
struct Cell {
    at: [u16; 2],
    size: [u16; 2],
    from: [i16; 2],
}

/// A row of glyphs of about one height.
struct Shelf {
    top: usize,
    height: usize,
    filled: usize,
    used: u32,
}

struct Atlas {
    faces: HashMap<(Units, u16, u8), Option<(Face, f32)>>,
    shapers: HashMap<Face, ShaperData>,
    scale: ScaleContext,
    cells: HashMap<Key, Cell>,
    blanks: HashSet<Key>,
    /// The rows in use so far, `SIDE` wide.
    pixels: Vec<u8>,
    /// From the top down, without gaps: first those above `KEPT`, then those below it.
    shelves: Vec<Shelf>,
    frame: u32,
    /// The largest size drawn. Smaller once one frame's letters did not fit the texture.
    most: u16,
    full: bool,
    stamp: u32,
    bands: [u32; SIDE / BAND],
}

fn atlas() -> MutexGuard<'static, Atlas> {
    static ATLAS: OnceLock<Mutex<Atlas>> = OnceLock::new();
    ATLAS
        .get_or_init(|| {
            Mutex::new(Atlas {
                faces: HashMap::new(),
                shapers: HashMap::new(),
                scale: ScaleContext::with_max_entries(4),
                cells: HashMap::new(),
                blanks: HashSet::new(),
                pixels: Vec::new(),
                shelves: Vec::new(),
                frame: IDLE,
                most: 160,
                full: false,
                stamp: 0,
                bands: [0; SIDE / BAND],
            })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The letter and at most two different marks on it, which is all that Thai, Vietnamese and
/// every accented alphabet write. More would climb over the lines above and below.
fn units(text: &[u16]) -> Units {
    let mut out = [0; MARKS];
    let pair = text.get(1).is_some_and(|low| (0xdc00..0xe000).contains(low));
    let base = (1 + usize::from(pair)).min(text.len());
    out[..base].copy_from_slice(&text[..base]);
    let mut count = base;
    for &mark in &text[base..] {
        let shown = char::from_u32(mark.into()).is_some_and(|ch| !hidden(ch));
        if shown && count < base + 2 && !out[base..count].contains(&mark) {
            out[count] = mark;
            count += 1;
        }
    }
    // A base and its accents may live in different subsets. For example, Saira has e
    // and ê, while Exo 2 has ế. Pick the face of the complete letter when it exists.
    if matches!(out[1], 0x300..=0x36f) {
        let nfc = icu_normalizer::ComposingNormalizer::new_nfc();
        let mut letters = nfc.normalize_iter(decode(&out));
        if let (Some(letter), None) = (letters.next(), letters.next()) {
            // Keep the original base if the composed form is outside both Latin subsets
            // (for instance g with acute). Each weight covers the same characters.
            if Face::Saira(0).has(letter) || Face::Small(0).has(letter) {
                let mut composed = [0; MARKS];
                letter.encode_utf16(&mut composed);
                return composed;
            }
        }
    }
    out
}

fn decode(units: &Units) -> impl Iterator<Item = char> + '_ {
    char::decode_utf16(units.iter().copied().take_while(|&c| c != 0)).filter_map(Result::ok)
}

/// Sizes a letter is drawn at: every pixel where it shows, coarser where it does not.
fn step(pixels: f64, most: u16) -> u16 {
    let n = pixels.clamp(6., f64::from(most)).round() as u16;
    let grain = if n <= 32 { 1 } else if n <= 64 { 2 } else { 4 };
    n.div_ceil(grain) * grain
}

struct Piece {
    glyph: u16,
    x: f32,
    y: f32,
}

impl Atlas {
    fn face(&mut self, units: Units, weight: u16) -> Option<(Face, f32)> {
        let region = crate::cjk_family().as_bytes()[14];
        let key = (units, weight, region);
        if let Some(&known) = self.faces.get(&key) {
            return known;
        }
        if self.faces.len() >= 8192 {
            self.faces.clear();
        }
        // The first face that has the letter and its marks, else the first that has the letter.
        let found = decode(&units).next().and_then(|first| {
            let faces = Face::of(first, weight);
            let whole = faces.into_iter().flatten().find(|face| decode(&units).all(|ch| face.has(ch)));
            whole.or(faces.into_iter().flatten().next())
        }).and_then(|face| {
            let (_, advance) = self.shape(face, &units)?;
            Some((face, advance))
        });
        self.faces.insert(key, found);
        found
    }

    /// The glyphs of a letter and its marks, and how far the pen moves, in ems.
    fn shape(&mut self, face: Face, units: &Units) -> Option<(Vec<Piece>, f32)> {
        let font = face.font()?;
        if units[1] == 0 {
            let glyph = font.charmap().map(u32::from(units[0]));
            let metrics = font.glyph_metrics(&[]);
            let advance = metrics.advance_width(glyph) / f32::from(metrics.units_per_em());
            return Some((vec![Piece { glyph, x: 0., y: 0. }], advance));
        }
        let (data, index) = face.data()?;
        let font = FontRef::from_index(data, index).ok()?;
        let shaper = self.shapers.entry(face).or_insert_with(|| ShaperData::new(&font));
        let shaper = shaper.shaper(&font).build();
        let em = shaper.units_per_em().max(1) as f32;
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(&decode(units).collect::<String>());
        buffer.guess_segment_properties();
        let shaped = shaper.shape(buffer, ShapeOptions::new());
        let mut pen = 0.;
        // A mark the face lacks is left out, and takes no room.
        let pieces = shaped.glyph_infos().iter().zip(shaped.glyph_positions()).filter(|(info, _)| info.glyph_id != 0).map(|(info, at)| {
            let piece = Piece {
                glyph: info.glyph_id as u16,
                x: (pen + at.x_offset as f32) / em,
                y: at.y_offset as f32 / em,
            };
            pen += at.x_advance as f32;
            piece
        });
        Some((pieces.collect(), pen / em))
    }

    /// Room for a picture among the rows above `KEPT`, or with `spare` among those below.
    fn room(&mut self, [w, h]: [usize; 2], spare: bool) -> Option<[usize; 2]> {
        let (w, h) = (w + 2, h + 2);
        let (from, to) = if spare { (KEPT, SIDE) } else { (0, KEPT) };
        let split = self.shelves.partition_point(|s| s.top < KEPT);
        let range = if spare { split..self.shelves.len() } else { 0..split };
        let fits = |s: &Shelf| s.height >= h && s.height <= h + h / 4 + 2 && s.filled + w <= SIDE;
        let at = if let Some(at) = range.clone().find(|&i| fits(&self.shelves[i])) {
            at
        } else {
            let bottom = self.shelves[range.clone()].last().map_or(from, |s| s.top + s.height);
            if w > SIDE {
                return None;
            }
            if bottom + h <= to {
                self.shelves.insert(range.end, Shelf { top: bottom, height: h, filled: 0, used: 0 });
                range.end
            } else {
                self.reuse(range, h)?
            }
        };
        let shelf = &mut self.shelves[at];
        let x = shelf.filled + 1;
        shelf.filled += w;
        shelf.used = self.frame;
        Some([x, shelf.top + 1])
    }

    /// Empty the neighbouring rows that were used the longest ago and are `height` high
    /// together. None while every letter is still shown.
    fn reuse(&mut self, range: std::ops::Range<usize>, height: usize) -> Option<usize> {
        let (mut best, mut first, mut sum) = (None, range.start, 0);
        for last in range {
            sum += self.shelves[last].height;
            while sum - self.shelves[first].height >= height {
                sum -= self.shelves[first].height;
                first += 1;
            }
            let used = self.shelves[first..=last].iter().map(|s| s.used).max().unwrap_or(0);
            if sum >= height && used + IDLE <= self.frame && best.is_none_or(|(_, _, least)| used < least) {
                best = Some((first, last, used));
            }
        }
        let (first, last, _) = best?;
        let (top, end) = (self.shelves[first].top, self.shelves[last].top + self.shelves[last].height);
        self.cells.retain(|_, cell| !(top..end).contains(&usize::from(cell.at[1])));
        self.pixels[top * SIDE..end * SIDE].fill(0);
        self.changed(top, end);
        let rest = end - top - height;
        // A sliver too low for any letter stays with its neighbour.
        let height = if rest < 8 { end - top } else { height };
        let fresh = |top, height| Shelf { top, height, filled: 0, used: 0 };
        let shelves = [fresh(top, height), fresh(top + height, rest)];
        self.shelves.splice(first..=last, shelves.into_iter().take(if rest < 8 { 1 } else { 2 }));
        Some(first)
    }

    /// Rows `top` to `end` are to be uploaded.
    fn changed(&mut self, top: usize, end: usize) {
        self.stamp += 1;
        self.bands[top / BAND..end.div_ceil(BAND)].fill(self.stamp);
    }

    fn draw(&mut self, key: Key, spare: bool) -> Option<Cell> {
        if let Some(&cell) = self.cells.get(&key) {
            let at = self.shelves.partition_point(|s| s.top < usize::from(cell.at[1]));
            self.shelves[at - 1].used = self.frame;
            return Some(cell);
        }
        if self.blanks.contains(&key) {
            return Some(Cell::default());
        }
        let (pieces, _) = self.shape(key.face, &key.units)?;
        let size = f32::from(key.pixels);
        let narrow = f32::from(key.narrow) / 100.;
        let squeeze = (key.narrow != 100).then(|| Transform::scale(narrow, 1.));
        let mut scaler = self.scale.builder(key.face.font()?).size(size).build();
        let images: Vec<_> = pieces
            .iter()
            .enumerate()
            .filter_map(|(n, p)| {
                let (x, y) = (p.x * size * narrow, p.y * size);
                let offset = Vector::new(x.fract(), y.fract());
                let image = Render::new(&[Source::Outline])
                    .format(Format::Alpha)
                    .transform(squeeze)
                    .offset(offset)
                    .render(&mut scaler, p.glyph)?;
                let at = [x.trunc() as i32 + image.placement.left, -(y.trunc() as i32) - image.placement.top];
                let end = at[1] + image.placement.height as i32;
                if n > 0 && ((at[1] as f32) < LINE[0] * size - 1. || end as f32 > LINE[1] * size + 1.) {
                    return None;
                }
                (image.placement.width > 0 && image.placement.height > 0).then_some((at, image))
            })
            .collect();
        let mut cell = Cell::default();
        // A damaged file can hold outlines of any size.
        let sane = images.iter().all(|(at, m)| {
            let most = 4 * i32::from(key.pixels);
            at.iter().all(|v| v.abs() < most) && (m.placement.width.max(m.placement.height) as i32) < most
        });
        if !images.is_empty() && sane {
            let low = |i: usize| images.iter().map(|(at, _)| at[i]).min().unwrap_or(0);
            let (left, top) = (low(0), low(1));
            let right = images.iter().map(|(at, m)| at[0] + m.placement.width as i32).max().unwrap_or(0);
            let bottom = images.iter().map(|(at, m)| at[1] + m.placement.height as i32).max().unwrap_or(0);
            let size = [(right - left) as usize, (bottom - top) as usize];
            let [x, y] = self.room(size, spare)?;
            let end = (y + size[1]).next_multiple_of(4 * BAND).min(SIDE) * SIDE;
            if self.pixels.len() < end {
                self.pixels.resize(end, 0);
            }
            for (at, image) in &images {
                let (dx, dy) = (x + (at[0] - left) as usize, y + (at[1] - top) as usize);
                let width = image.placement.width as usize;
                for (row, line) in image.data.chunks_exact(width).enumerate() {
                    let start = (dy + row) * SIDE + dx;
                    for (to, from) in self.pixels[start..start + width].iter_mut().zip(line) {
                        *to = (*to).max(*from);
                    }
                }
            }
            self.changed(y, y + size[1]);
            cell = Cell { at: [x as u16, y as u16], size: size.map(|v| v as u16), from: [left as i16, top as i16] };
            self.cells.insert(key, cell);
        } else {
            // No pixels means no shelf pressure. Bound invisible variants separately
            // so spaces with different variation selectors cannot grow the map forever.
            if self.blanks.len() >= BLANKS {
                self.blanks.clear();
            }
            self.blanks.insert(key);
        }
        Some(cell)
    }
}

fn nothing(text: &[u16]) -> bool {
    text.first().and_then(|&c| char::from_u32(c.into())).is_some_and(hidden)
}

/// How far the pen moves after the letter `text` holds with its marks, in ems. None when no
/// face has it.
pub fn advance(text: &[u16], weight: u16) -> Option<f64> {
    if nothing(text) {
        return Some(0.);
    }
    atlas().face(units(text), weight).map(|(_, advance)| f64::from(advance))
}

/// The same letter to draw, at about `pixels` to the em and `narrow` of its width.
pub fn glyph(text: &[u16], weight: u16, pixels: f64, narrow: f64) -> Option<Drawn> {
    if nothing(text) {
        return Some(Drawn::default());
    }
    let mut atlas = atlas();
    let units = units(text);
    let (face, _) = atlas.face(units, weight)?;
    let mut key = Key { units, face, pixels: step(pixels, atlas.most), narrow: (narrow.clamp(0.5, 1.) * 100.).round() as u8 };
    let cell = match atlas.draw(key, false) {
        Some(cell) => cell,
        None => {
            atlas.full = true;
            key.pixels = key.pixels.min(SPARE);
            atlas.draw(key, true)?
        }
    };
    let side = SIDE as f64;
    let [x, y] = cell.at.map(f64::from);
    let [w, h] = cell.size.map(f64::from);
    let [left, top] = cell.from.map(f64::from);
    let em = f64::from(key.pixels);
    Some(Drawn {
        rect: [left, top, left + w, top + h].map(|v| v / em),
        uv: [x / side, y / side, (x + w) / side, (y + h) / side],
    })
}

/// A whole text's width in ems with `tracking` after each letter; an unknown one takes an em.
pub fn width(text: &str, weight: u16, tracking: f64) -> f64 {
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut at = 0;
    let mut width = 0.;
    while at < text.len() {
        let count = cluster(&text, at).max(1);
        width += advance(&text[at..at + count], weight).unwrap_or(1.) + tracking;
        at += count;
    }
    width
}

/// Before a frame's first letter. When the last frame's letters did not fit the texture, start
/// it again, with the largest ones at half their size so that the same letters fit.
pub fn begin_frame() {
    let mut atlas = atlas();
    let atlas = &mut *atlas;
    atlas.frame += 1;
    if !std::mem::take(&mut atlas.full) {
        return;
    }
    let shown: usize = atlas.shelves.iter().filter(|s| s.used + 1 == atlas.frame).map(|s| s.filled * s.height).sum();
    if shown > SIDE * KEPT / 2 {
        atlas.most = (atlas.most / 2).max(24);
    }
    atlas.pixels.fill(0);
    atlas.cells.clear();
    atlas.shelves.clear();
    atlas.changed(0, atlas.pixels.len() / SIDE);
}

/// Brings a copy of the texture made at `seen` up to date: `upload` takes each run of changed
/// rows, its first row and its coverage.
pub fn with_pixels(seen: &mut u32, mut upload: impl FnMut(usize, &[u8])) {
    let atlas = atlas();
    if atlas.stamp == *seen {
        return;
    }
    for (row, count) in band(&atlas.bands, *seen) {
        let rows = row * SIDE..((row + count) * SIDE).min(atlas.pixels.len());
        if !rows.is_empty() {
            upload(row, &atlas.pixels[rows]);
        }
    }
    *seen = atlas.stamp;
}

/// The coverage of the texture's first rows, all that hold a glyph, for a text composed on
/// the processor.
pub fn read_pixels<T>(read: impl FnOnce(&[u8]) -> T) -> T {
    read(&atlas().pixels)
}

/// The runs of rows changed since `seen`, as first row and count.
fn band(bands: &[u32], seen: u32) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bands.len() && bands[at] <= seen {
            at += 1;
        }
        let first = at;
        while at < bands.len() && bands[at] > seen {
            at += 1;
        }
        (at > first).then_some((first * BAND, (at - first) * BAND))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_variants_cannot_grow_the_cell_cache_without_filling_the_texture() {
        for n in 0..=BLANKS {
            let mut text = [0x20; 6];
            for (i, mark) in text[1..].iter_mut().enumerate() {
                *mark = 0xfe00 + ((n >> (4 * i)) & 15) as u16;
            }
            let drawn = glyph(&text, 600, 24., 1.).unwrap();
            assert_eq!(drawn.uv, [0.; 4]);
        }
        let atlas = atlas();
        assert!(atlas.cells.is_empty());
        assert!(atlas.blanks.len() <= BLANKS);
    }
}
