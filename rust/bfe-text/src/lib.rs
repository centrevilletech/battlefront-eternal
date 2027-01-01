#![forbid(unsafe_code)]
//! What a text needs to be drawn in any of the display languages, shared by the Slint menus
//! and both games' battle HUDs: the typefaces, glyphs drawn when a text first needs them,
//! upper and lower case, and the places a line may break.
mod atlas;
mod breaks;
mod case;
mod faces;
mod raster;

pub use atlas::{advance, band, begin_frame, cluster, glyph, joins, read_pixels, width, with_pixels, Drawn, BAND};
pub use breaks::{breaks, words};
pub use case::{letters, lower, lower_char, upper, upper_char, upper_chars};
pub use raster::{Picture, Raster};
pub use faces::{cjk, cjk_family, cjk_file, SAIRA, SMALL, SMALL_FAMILIES};

use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

static LANGUAGE: AtomicUsize = AtomicUsize::new(0);
static LETTER: AtomicU16 = AtomicU16::new(0);
/// Codes as in the language registry, each with a letter a Western bitmap font lacks when it
/// cannot write the language.
const LANGUAGES: [(&str, u16); 10] = [
    ("", 0), ("pl", 'ł' as u16), ("tr", 'ğ' as u16), ("ru", 'ж' as u16), ("uk", 'ї' as u16),
    ("th", 0), ("ja", 0), ("ko", 0), ("zh-Hans", 0), ("zh-Hant", 0),
];

/// Follow the display language: casing, and the regional forms of Chinese characters.
pub fn set_language(code: &str) {
    let index = LANGUAGES.iter().position(|l| l.0 == code).unwrap_or(0);
    LANGUAGE.store(index, Ordering::Relaxed);
    LETTER.store(LANGUAGES[index].1, Ordering::Relaxed);
}

/// The display language when its script or casing needs care, else "".
pub fn language() -> &'static str {
    LANGUAGES[LANGUAGE.load(Ordering::Relaxed)].0
}

/// A bitmap font without this letter cannot write the display language, so all its letters
/// come from our own face: a word never mixes the two. 0 when there is no such letter.
pub fn needed_letter() -> u16 {
    LETTER.load(Ordering::Relaxed)
}
