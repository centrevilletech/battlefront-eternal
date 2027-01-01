//! Display-only battle text. Never interpret a substituted value as another field.
use super::language::{active, Language};

pub fn caption(english: &str) -> &str { caption_in(active(), english) }

pub(super) fn caption_in(lang: Language, english: &str) -> &str {
    let text = english.trim();
    lang.lookup(text).unwrap_or(english)
}

/// The 2005 game's objectives of a mode, map by map, and our own line of the same meaning. They
/// stand here for a language its files do not have; a campaign's or a mod's stay as written.
const OBJECTIVES: [(&str, &str); 22] = [
    ("Capture all the Command Posts", "Capture enemy command posts"),
    ("Capture all the Enemy CPs", "Capture enemy command posts"),
    ("Capture the other team's CPs", "Capture enemy command posts"),
    ("Capture the enemies flag and return it to your base!", "Capture the enemy flag"),
    ("Eliminate the Geonosians", "Eliminate all enemy forces"),
    ("Eliminate the Republic Snipers", "Eliminate all enemy forces"),
    ("Destroy All Ewoks!", "Eliminate all enemy forces"),
    ("Kill all of the Wookiees", "Eliminate all enemy forces"),
    ("Survive", "Avoid elimination"),
    ("Destroy Imperial critical systems", CRITICAL),
    ("Destroy Rebel critical systems", CRITICAL),
    ("Destroy Republic critical systems", CRITICAL),
    ("Destroy Separatist critical systems", CRITICAL),
    ("Destroy the Imperial Frigates", FRIGATES),
    ("Destroy the Rebel frigates", FRIGATES),
    ("Destroy the Republic frigates", FRIGATES),
    ("Destroy the Separatist frigates", FRIGATES),
    ("- Command Bridge", "Command Bridge"),
    ("- Comms Array", "Communications Array"),
    ("- Engines", "Engines"),
    ("- Life Support", "Life Support"),
    ("- Sensor Relay", "Sensor Relay"),
];
const CRITICAL: &str = "Destroy the enemy's critical systems";
const FRIGATES: &str = "Destroy the enemy frigates";

pub(super) fn objective(lang: Language, text: &str) -> Option<&'static str> {
    let (_, ours) = OBJECTIVES.iter().find(|(said, _)| said.eq_ignore_ascii_case(text))?;
    lang.lookup(ours)
}

/// Generated names use a number, while named posts retain the map's wording.
/// Resolve once when adding or refreshing a cached caption.
pub fn post_name(english: &str) -> std::borrow::Cow<'_, str> {
    for (prefix, key) in [("Command Post ", "Command Post {number}"), ("COMMAND POST ", "COMMAND POST {number}")] {
        if let Some(n) = english.strip_prefix(prefix).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            return message(key, &[("number", &n)]).into();
        }
    }
    caption(english).into()
}

pub use super::message::message;

pub const KILL: [&str; 5] = [
    "{victim} DIED", "{victim} KILLED HIMSELF", "{killer} KILLED TEAMMATE {victim}",
    "{killer} KILLED {victim}", "{killer} defeated {victim}",
];

/// The same lines for the 2005 feed, which writes them as sentences between names in mixed case.
/// It never names a teammate's killer apart.
pub const KILL_2005: [&str; 5] = [
    "{victim} died", "{victim} killed himself", KILL[2], "{killer} killed {victim}", KILL[4],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_2005_kill_lines_are_sentences_in_every_language() {
        use crate::hud_model2::language::available;
        for lang in available().filter(|lang| lang.code() != "en") {
            for key in [0, 1, 3, 4].map(|kind| KILL_2005[kind]) {
                let text = lang.lookup(key).unwrap_or_else(|| panic!("{}: {key}", lang.code()));
                let words = text.replace("{killer}", "").replace("{victim}", "");
                assert!(!words.contains(char::is_uppercase), "{}: {text}", lang.code());
            }
        }
    }

    #[test]
    fn the_common_objectives_have_a_line_in_every_language() {
        use crate::hud_model2::language::available;
        for lang in available().filter(|lang| lang.code() != "en") {
            let own = ["Capture the Enemy Flag", "Eliminate all Enemy Forces", "Avoid Elimination"];
            for text in own.into_iter().chain(OBJECTIVES.iter().map(|(said, _)| *said)) {
                for text in [text.to_owned(), text.to_uppercase()] {
                    assert!(lang.lookup(&text).or_else(|| objective(lang, &text)).is_some(), "{}: {text}", lang.code());
                }
            }
            assert!(objective(lang, "Escort the senator").is_none());
        }
    }

    #[test]
    fn player_names_are_not_messages_or_format_strings() {
        assert_eq!(message(KILL[3], &[("killer", &"{victim}"), ("victim", &"DEFEAT")]), "{victim} KILLED DEFEAT");
    }
}
