//! Where a line may break in scripts that set no spaces between words. Thai breaks between
//! the words of a dictionary; Chinese and Japanese break between characters, except before a
//! closing mark or small kana and after an opening one (the Unicode line breaking rules).
//! Every other text, Korean included, breaks at its spaces.
use icu_segmenter::{options::LineBreakOptions, LineSegmenter, LineSegmenterBorrowed};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn segmenter() -> &'static LineSegmenterBorrowed<'static> {
    static SEGMENTER: OnceLock<LineSegmenterBorrowed<'static>> = OnceLock::new();
    SEGMENTER.get_or_init(|| LineSegmenter::new_dictionary(LineBreakOptions::default()))
}

fn spaceless(code: u32) -> bool {
    matches!(code, 0xe00..=0xe7f | 0x2e80..=0x312f | 0x31a0..=0x4dbf | 0x4e00..=0x9fff
        | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3ffff | 0xd840..=0xd88f)
}

/// Marks each place in `out` (one per unit of `text`) before which a line may break. Returns
/// false, leaving `out` alone, for a text that breaks at its spaces. A text seen before costs
/// no allocation: HUD lines are wrapped again on every frame.
pub fn breaks(text: &[u16], out: &mut [bool]) -> bool {
    if !text.iter().any(|&c| spaceless(u32::from(c))) {
        return false;
    }
    type Seen = HashMap<Box<[u16]>, Box<[bool]>>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains_key(text) {
        if seen.len() >= 256 {
            seen.clear();
        }
        let mut marks = vec![false; text.len()];
        for at in segmenter().segment_utf16(text) {
            if let Some(mark) = marks.get_mut(at) {
                *mark = at > 0;
            }
        }
        seen.insert(text.into(), marks.into());
    }
    let marks = &seen[text];
    let count = out.len().min(marks.len());
    out[..count].copy_from_slice(&marks[..count]);
    true
}

/// The pieces of `text` a line may break between, each with whether a space stood before it.
pub fn words(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        let mut start = 0;
        if word.chars().any(|c| spaceless(u32::from(c))) {
            for at in segmenter().segment_str(word) {
                if at > start && at < word.len() {
                    out.push((&word[start..at], start == 0));
                    start = at;
                }
            }
        }
        out.push((&word[start..], start == 0));
    }
    out
}
