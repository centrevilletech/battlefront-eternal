//! Case by language. Turkish pairs i with İ and ı with I. Thai, Chinese, Japanese and Korean
//! have no case, so their characters pass through.
use crate::language;

fn turkish() -> bool {
    language() == "tr"
}

/// Translated text in capitals. Names a player or a host chose keep their own letters.
pub fn upper(text: &str) -> String {
    if turkish() && text.contains('i') {
        text.replace('i', "İ").to_uppercase()
    } else {
        text.to_uppercase()
    }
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

pub fn lower(text: &str) -> String {
    if turkish() && text.contains(['I', 'İ']) {
        text.replace('İ', "i").replace('I', "ı").to_lowercase()
    } else {
        text.to_lowercase()
    }
}

/// Each word with a capital first letter.
pub fn title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in lower(text).chars() {
        if start && c == 'i' && turkish() {
            out.push('İ');
        } else if start {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        // A combining mark or an apostrophe belongs to the word it stands in.
        start = !c.is_alphanumeric() && c != '\'' && c != '’' && !crate::atlas::joins(c);
    }
    out
}
