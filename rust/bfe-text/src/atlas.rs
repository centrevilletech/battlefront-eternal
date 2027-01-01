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

const SIDE: usize = 1024;
const MOST: usize = 2048;
/// Rows of the texture that are uploaded together.
pub const BAND: usize = 64;
const MARKS: usize = 6;
const BLANKS: usize = 512;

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

struct Atlas {
    faces: HashMap<(Units, u16, u8), Option<(Face, f32)>>,
    shapers: HashMap<Face, ShaperData>,
    scale: ScaleContext,
    cells: HashMap<Key, Cell>,
    blanks: HashSet<Key>,
    pixels: Vec<u8>,
    side: usize,
    /// Top, height and filled width of each row of glyphs.
    shelves: Vec<[usize; 3]>,
    bottom: usize,
    full: bool,
    stamp: u32,
    bands: Vec<u32>,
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
                side: SIDE,
                shelves: Vec::new(),
                bottom: 0,
                full: false,
                stamp: 0,
                bands: Vec::new(),
            })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn units(text: &[u16]) -> Units {
    std::array::from_fn(|i| text.get(i).copied().unwrap_or(0))
}

fn decode(units: &Units) -> impl Iterator<Item = char> + '_ {
    char::decode_utf16(units.iter().copied().take_while(|&c| c != 0)).filter_map(Result::ok)
}

/// Sizes a letter is drawn at: every pixel where it shows, coarser where it does not.
fn step(pixels: f64) -> u16 {
    let n = pixels.clamp(6., 160.).round() as u16;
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
        let found = decode(&units).next().and_then(|ch| Face::of(ch, weight)).and_then(|face| {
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
        let pieces = shaped.glyph_infos().iter().zip(shaped.glyph_positions()).map(|(info, at)| {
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

    fn room(&mut self, [w, h]: [usize; 2]) -> Option<[usize; 2]> {
        let (w, h) = (w + 2, h + 2);
        let side = self.side;
        let shelf = self.shelves.iter_mut().find(|s| s[1] >= h && s[1] <= h + h / 4 + 2 && s[2] + w <= side);
        if let Some([top, _, filled]) = shelf {
            *filled += w;
            return Some([*filled - w + 1, *top + 1]);
        }
        if self.bottom + h > side || w > side {
            return None;
        }
        self.shelves.push([self.bottom, h, w]);
        self.bottom += h;
        Some([1, self.bottom - h + 1])
    }

    fn draw(&mut self, key: Key) -> Option<Cell> {
        if let Some(&cell) = self.cells.get(&key) {
            return Some(cell);
        }
        if self.blanks.contains(&key) {
            return Some(Cell::default());
        }
        if self.full {
            return None;
        }
        let (pieces, _) = self.shape(key.face, &key.units)?;
        let size = f32::from(key.pixels);
        let narrow = f32::from(key.narrow) / 100.;
        let squeeze = (key.narrow != 100).then(|| Transform::scale(narrow, 1.));
        let mut scaler = self.scale.builder(key.face.font()?).size(size).build();
        let images: Vec<_> = pieces
            .iter()
            .filter_map(|p| {
                let (x, y) = (p.x * size * narrow, p.y * size);
                let offset = Vector::new(x.fract(), y.fract());
                let image = Render::new(&[Source::Outline])
                    .format(Format::Alpha)
                    .transform(squeeze)
                    .offset(offset)
                    .render(&mut scaler, p.glyph)?;
                let at = [x.trunc() as i32 + image.placement.left, -(y.trunc() as i32) - image.placement.top];
                (image.placement.width > 0 && image.placement.height > 0).then_some((at, image))
            })
            .collect();
        let mut cell = Cell::default();
        if !images.is_empty() {
            let low = |i: usize| images.iter().map(|(at, _)| at[i]).min().unwrap_or(0);
            let (left, top) = (low(0), low(1));
            let right = images.iter().map(|(at, m)| at[0] + m.placement.width as i32).max().unwrap_or(0);
            let bottom = images.iter().map(|(at, m)| at[1] + m.placement.height as i32).max().unwrap_or(0);
            let size = [(right - left) as usize, (bottom - top) as usize];
            let Some([x, y]) = self.room(size) else {
                self.full = true;
                return None;
            };
            if self.pixels.is_empty() {
                self.pixels.resize(self.side * self.side, 0);
                self.bands.resize(self.side / BAND, 0);
            }
            for (at, image) in &images {
                let (dx, dy) = (x + (at[0] - left) as usize, y + (at[1] - top) as usize);
                let width = image.placement.width as usize;
                for (row, line) in image.data.chunks_exact(width).enumerate() {
                    let start = (dy + row) * self.side + dx;
                    for (to, from) in self.pixels[start..start + width].iter_mut().zip(line) {
                        *to = (*to).max(*from);
                    }
                }
            }
            self.stamp += 1;
            for band in y / BAND..=(y + size[1] - 1) / BAND {
                self.bands[band] = self.stamp;
            }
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

/// How far the pen moves after the letter `text` holds with its marks, in ems. None when no
/// face has it.
pub fn advance(text: &[u16], weight: u16) -> Option<f64> {
    atlas().face(units(text), weight).map(|(_, advance)| f64::from(advance))
}

/// The same letter to draw, at about `pixels` to the em and `narrow` of its width. None while the texture is full: the
/// next frame has room.
pub fn glyph(text: &[u16], weight: u16, pixels: f64, narrow: f64) -> Option<Drawn> {
    let mut atlas = atlas();
    let units = units(text);
    let (face, _) = atlas.face(units, weight)?;
    let pixels = step(pixels);
    let narrow = (narrow.clamp(0.5, 1.) * 100.).round() as u8;
    let cell = atlas.draw(Key { units, face, pixels, narrow })?;
    let side = atlas.side as f64;
    let [x, y] = cell.at.map(f64::from);
    let [w, h] = cell.size.map(f64::from);
    let [left, top] = cell.from.map(f64::from);
    let em = f64::from(pixels);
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

/// Before a frame's first letter: make room when the last frame ran out of it. The texture
/// grows once, then starts again with the letters still in use.
pub fn begin_frame() {
    let mut atlas = atlas();
    if !atlas.full {
        return;
    }
    atlas.full = false;
    if atlas.side < MOST {
        let (old, side) = (atlas.side, MOST);
        let mut pixels = vec![0; side * side];
        for (to, from) in pixels.chunks_exact_mut(side).zip(atlas.pixels.chunks_exact(old)) {
            to[..old].copy_from_slice(from);
        }
        atlas.pixels = pixels;
        atlas.side = side;
    } else {
        atlas.pixels.fill(0);
        atlas.cells.clear();
        atlas.shelves.clear();
        atlas.bottom = 0;
    }
    atlas.stamp += 1;
    let (stamp, count) = (atlas.stamp, atlas.side / BAND);
    atlas.bands = vec![stamp; count];
}

/// Calls `upload` with the side of the texture and its coverage when a copy made at `seen`
/// is out of date, and brings `seen` up to date. `band` tells which rows changed.
pub fn with_pixels(seen: &mut u32, upload: impl FnOnce(usize, &[u8], &[u32])) {
    let atlas = atlas();
    if atlas.stamp != *seen {
        upload(atlas.side, &atlas.pixels, &atlas.bands);
        *seen = atlas.stamp;
    }
}

/// The side and coverage of the texture, for a text composed on the processor.
pub fn read_pixels<T>(read: impl FnOnce(usize, &[u8]) -> T) -> T {
    let atlas = atlas();
    read(if atlas.pixels.is_empty() { 0 } else { atlas.side }, &atlas.pixels)
}

/// The runs of rows changed since `seen`, as first row and count.
pub fn band(bands: &[u32], seen: u32) -> impl Iterator<Item = (usize, usize)> + '_ {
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
