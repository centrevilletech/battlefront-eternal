//! Turns a small HUD picture (an aiming reticle, the hit ring, a scope overlay) into
//! resolution-independent shapes, and draws those shapes crisp at any size.
//!
//! The pictures the games ship are tiny (the 2004 reticles are 64 by 64) and are drawn two
//! to four times larger on today's screens, where ordinary filtering smears them. This crate
//! reads such a picture the way an artist would redraw it:
//!
//! - **Shapes.** An edge is where a picture's alpha falls below half of its brightest
//!   neighbour (3 by 3), so faint strokes beside bright ones, one texel gaps and notches keep
//!   their own outline. Outlines are traced between texel centres with the crossing placed
//!   from the coverage values (sub-texel), corners are found by how sharply an outline turns
//!   and squared up only where two straight runs meet, the rest is smoothed by at most a fifth
//!   of a texel and written as cubic curves through the traced points.
//! - **Colour.** Where a picture has a dark rim around a bright core, each band gets its own
//!   outline (bands come from the picture's own brightness histogram). Inside each band the
//!   colour and alpha follow the picture texel by texel, so an inner glow or a fading stroke
//!   end stays; only the band edges become sharp. The texels on an edge, which are a blend of
//!   both sides, take the colour of their neighbour deepest inside the band.
//! - **Drawing.** [`render`] computes each band's exact area coverage per pixel at the size
//!   asked for, so the result is crisp at any size.
//!
//! The same picture gives the same bytes on every platform: the work is integer arithmetic
//! and floating point limited to addition, subtraction, multiplication, division and square
//! root, which IEEE 754 rounds identically everywhere (no sine, power, or fused multiply-add,
//! no hashing order, no threads).

#![forbid(unsafe_code)]

mod paint;
mod raster;
mod shape;
mod trace;

pub use raster::render;

/// Outline coordinates are in 1/256 of a texel; texel `i` spans `[i, i + 1)` times this.
pub const UNIT: i32 = 256;
/// The largest side accepted; HUD pictures are far smaller.
pub const MAX_SIDE: u32 = 1024;

/// A picture as the game ships it: straight (not premultiplied) RGBA bytes, row by row from
/// the top.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

/// A picture's shapes: one or more bands, drawn in order, each replacing what lies under it
/// where it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vectors {
    pub width: u32,
    pub height: u32,
    pub layers: Vec<Layer>,
}

/// One band of a picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    /// Closed outlines. Each segment is a cubic curve: its start point and two control
    /// points, in [`UNIT`]s; it ends where the next segment starts. Holes run the other way.
    pub outlines: Vec<Vec<[[i32; 2]; 3]>>,
    /// The band's colour and alpha, straight RGBA per texel (the picture's own size), read
    /// smoothly between texels inside the band.
    pub paint: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Zero or more than [`MAX_SIDE`] texels on a side, or the bytes do not match the size.
    Size,
    /// Nothing visible to trace.
    Empty,
}

/// The shapes of `picture`.
pub fn vectorize(picture: &Picture<'_>) -> Result<Vectors, Error> {
    let (w, h) = (picture.width as usize, picture.height as usize);
    if w == 0
        || h == 0
        || picture.width > MAX_SIDE
        || picture.height > MAX_SIDE
        || picture.rgba.len() != w * h * 4
    {
        return Err(Error::Size);
    }
    let (shape, ramp) = trace::shape_field(w, h, picture.rgba);
    let luma = paint::luma(picture.rgba);
    let inside: Vec<bool> = shape.iter().map(|&v| v > 0).collect();
    let mut fields = vec![shape];
    for t in paint::thresholds(&luma, &inside, w, h) {
        let field = trace::level_field(&luma, t, &fields[0]);
        fields.push(field);
    }
    let classes = paint::classes(&fields);
    let mut layers = Vec::with_capacity(fields.len());
    for (k, field) in fields.iter().enumerate() {
        let outlines: Vec<_> = trace::loops(field, w, h)
            .into_iter()
            .filter_map(shape::refine)
            .collect();
        if outlines.is_empty() {
            if k == 0 {
                return Err(Error::Empty);
            }
            break;
        }
        let paint = paint::plateau(picture.rgba, &luma, &ramp, w, h, &classes, &fields, k);
        layers.push(Layer { outlines, paint });
    }
    Ok(Vectors {
        width: picture.width,
        height: picture.height,
        layers,
    })
}

impl Vectors {
    /// A canonical byte form: the same shapes give the same bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = b"BFV1".to_vec();
        let word = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        word(&mut out, self.width);
        word(&mut out, self.height);
        word(&mut out, self.layers.len() as u32);
        for layer in &self.layers {
            out.extend_from_slice(&layer.paint);
            word(&mut out, layer.outlines.len() as u32);
            for outline in &layer.outlines {
                word(&mut out, outline.len() as u32);
                for point in outline.iter().flatten().flatten() {
                    out.extend_from_slice(&point.to_le_bytes());
                }
            }
        }
        out
    }

    /// How many curve segments all bands hold.
    pub fn segments(&self) -> usize {
        self.layers
            .iter()
            .flat_map(|l| &l.outlines)
            .map(Vec::len)
            .sum()
    }
}

/// A 32-bit FNV-1a digest, for cache keys and the golden tests.
pub fn digest(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5_u32, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}
