//! Case in the display language: `bfe_family::casing` with the language already chosen, and
//! the same for single characters, which the battle text raises without an allocation.
//! Turkish pairs i with İ and ı with I. Thai, Chinese, Japanese and Korean have no case, so
//! their characters pass through.
use crate::language;
use bfe_family::casing;

fn turkish() -> bool {
    language() == "tr"
}

/// Translated text in capitals. Names a player or a host chose keep their own letters.
pub fn upper(text: &str) -> String {
    casing::uppercase(text, language())
}

pub fn lower(text: &str) -> String {
    casing::lowercase(text, language())
}

/// The same for one character, without an allocation.
pub fn upper_char(c: char) -> std::char::ToUppercase {
    if c == 'i' && turkish() { 'İ' } else { c }.to_uppercase()
}

pub fn lower_char(c: char) -> std::char::ToLowercase {
    match c {
        'I' if turkish() => 'ı',
        'İ' if turkish() => 'i',
        _ => c,
    }
    .to_lowercase()
}
