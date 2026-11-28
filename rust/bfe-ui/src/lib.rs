//! Shared compiled page components. Screens bind their existing Rust models
//! to this library rather than selecting independent native widget styles.
slint::include_modules!();

/// Install the shared casing and audio hooks on a window importing Theme.
/// The game passes its existing menu sound player; the gallery records calls.
pub fn configure<C>(component: &C, sound: impl Fn(MenuSound) + 'static)
where
    C: slint::ComponentHandle,
    for<'a> Theme<'a>: slint::Global<'a, C>,
{
    let theme = component.global::<Theme>();
    theme.on_sound_requested(sound);
    theme.on_format_label(|text, uppercase| format_label(&text, uppercase).into());
}

/// A button's label in its look's casing: upper case, or each word capitalized.
/// Punctuation and whitespace are kept as they are.
pub fn format_label(text: &str, uppercase: bool) -> String {
    if uppercase {
        return text.to_uppercase();
    }
    let mut result = String::with_capacity(text.len());
    let mut start = true;
    for c in text.to_lowercase().chars() {
        if start {
            result.extend(c.to_uppercase());
        } else {
            result.push(c);
        }
        start = !c.is_alphanumeric() && c != '\'';
    }
    // Initialisms the games write in capitals in their own menus.
    const KEPT: [&str; 4] = ["CTF", "XL", "AI", "LAN"];
    let mut kept = String::with_capacity(result.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let upper = word.to_uppercase();
        out.push_str(if KEPT.contains(&upper.as_str()) { &upper } else { word });
        word.clear();
    };
    for c in result.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut kept);
            kept.push(c);
        }
    }
    flush(&mut word, &mut kept);
    kept
}

#[cfg(test)]
mod tests {
    #[test]
    fn button_casing_keeps_browser_word_boundaries() {
        assert_eq!(
            super::format_label("STEAM & DISCORD", false),
            "Steam & Discord"
        );
        assert_eq!(super::format_label("1ST/3RD VIEW", false), "1st/3rd View");
        assert_eq!(super::format_label("Enter/exit", true), "ENTER/EXIT");
        assert_eq!(super::format_label("2-FLAG CTF", false), "2-Flag CTF");
        assert_eq!(super::format_label("AI UNITS", false), "AI Units");
        assert_eq!(super::format_label("SUMMIT", false), "Summit");
    }
}
