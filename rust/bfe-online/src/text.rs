// Text from servers drawn in the browser (names, descriptions, places, sponsors): no character that
// breaks a line or turns the direction of what follows, which could stretch a row, push panels off
// the screen or make a name read as something else.

/// Local controls use a private envelope. Unknown versions must ignore the
/// command instead of showing it in public chat.
pub fn player_command(text: &str) -> Option<&'static str> {
    let word = text.split_whitespace().next()?;
    ["/players", "/mute", "/unmute", "/admin", "/vote"]
        .into_iter()
        .find(|name| word.eq_ignore_ascii_case(name))
}

// C0 and C1 controls and DEL, line and paragraph separators, and the direction marks, embeddings,
// overrides and isolates.
pub fn is_hidden_control(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

// `text` as drawn: every such character becomes a space, runs of spaces one, no space at either
// end, and at most `max_chars` characters (a longer text ends in an ellipsis).
pub fn display_text(text: &str, max_chars: usize) -> String {
    let words: Vec<&str> = text.split(|c: char| is_hidden_control(c) || c.is_whitespace()).filter(|w| !w.is_empty()).collect();
    let joined = words.join(" ");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let kept: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}\u{2026}", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_and_direction_controls_never_reach_the_screen() {
        assert_eq!(display_text(&"\n".repeat(80), 80), "");
        assert_eq!(display_text("evil\u{202e}gnp.exe", 80), "evil gnp.exe");
        assert_eq!(display_text("a\u{2028}b\u{2029}c\u{0085}d\u{2066}e\u{200f}f\tg", 80), "a b c d e f g");
        assert_eq!(display_text("  Planet   Lightwave  ", 80), "Planet Lightwave");
        assert_eq!(display_text("Café 🚀 戦場", 80), "Café 🚀 戦場");
        assert_eq!(display_text(&"x".repeat(100), 80).chars().count(), 80);
        assert!(display_text(&"x".repeat(100), 80).ends_with('\u{2026}'));
        assert!(!is_hidden_control('a') && is_hidden_control('\u{0090}') && is_hidden_control('\u{061c}'));
    }
}
