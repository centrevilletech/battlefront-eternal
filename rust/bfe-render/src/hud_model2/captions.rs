//! Display-only battle text. Never interpret a substituted value as another field.
use super::language::active;

pub fn caption(english: &str) -> &str {
    active().lookup(english.trim()).unwrap_or(english)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_names_are_not_messages_or_format_strings() {
        assert_eq!(message(KILL[3], &[("killer", &"{victim}"), ("victim", &"DEFEAT")]), "{victim} KILLED DEFEAT");
    }
}
