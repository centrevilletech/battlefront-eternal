//! Case in the display language: `bfe_family::casing` with the language already chosen, and
//! the same for single characters, which the battle text raises without an allocation.
//! Turkish pairs i with İ and ı with I. Thai, Chinese, Japanese and Korean have no case, so
//! their characters pass through.
use crate::language;
use bfe_family::casing;
pub use bfe_family::casing::{lower_char, upper_char};

/// Translated text in capitals. Names a player or a host chose keep their own letters.
pub fn upper(text: &str) -> String {
    casing::uppercase(text, language())
}

pub fn lower(text: &str) -> String {
    casing::lowercase(text, language())
}

/// The characters of `text` with what [`upper_char`] and [`lower_char`] need to know of each.
pub fn letters(text: &str) -> impl Iterator<Item = (char, bool)> + '_ {
    casing::letters(text, language() == "tr")
}

/// The characters of `text` in capitals, without an allocation.
pub fn upper_chars(text: &str) -> impl Iterator<Item = char> + '_ {
    letters(text).flat_map(casing::upper_char)
}
