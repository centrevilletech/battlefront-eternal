#![deny(unsafe_code)]
//! Shared compiled page components. Screens bind their existing Rust models
//! to this library rather than selecting independent native widget styles.
// Slint generates native item vtables for the compiled page components.
#[allow(unsafe_code)]
mod compiled {
    slint::include_modules!();
}
pub use compiled::*;

/// Install the shared casing and audio hooks on a window importing Theme.
/// The game passes its existing menu sound player; the gallery records calls.
pub fn configure<C>(component: &C, sound: impl Fn(MenuSound) + 'static)
where
    C: slint::ComponentHandle,
    for<'a> Theme<'a>: slint::Global<'a, C>,
{
    let theme = component.global::<Theme>();
    theme.on_sound_requested(sound);
    theme.on_format_label(|text, uppercase| format_label(&text, uppercase, "en").into());
}

/// A button's label in its look's casing: upper case, or each word capitalized, as the
/// text language `language` writes its letters.
/// Punctuation and whitespace are kept as they are.
pub fn format_label(text: &str, uppercase: bool, language: &str) -> String {
    use bfe_family::casing;
    if uppercase {
        return casing::uppercase(text, language);
    }
    let mut result = String::with_capacity(text.len());
    let mut start = true;
    for c in casing::lowercase(text, language).chars() {
        if start {
            result.push_str(&casing::uppercase(c.encode_utf8(&mut [0; 4]), language));
        } else {
            result.push(c);
        }
        start = !c.is_alphanumeric() && c != '\'';
    }
    // Initialisms the games write in capitals in their own menus.
    // "OS" for "Pop!_OS" in the exit row.
    const KEPT: [&str; 5] = ["CTF", "XL", "AI", "LAN", "OS"];
    // Systems the exit row names, in their makers' own spelling.
    const SPELLED: [&str; 6] = ["macOS", "openSUSE", "NixOS", "EndeavourOS", "CachyOS", "SteamOS"];
    let mut kept = String::with_capacity(result.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let upper = word.to_uppercase();
        if let Some(spelled) = SPELLED.iter().find(|s| s.to_uppercase() == upper) {
            out.push_str(spelled);
        } else {
            out.push_str(if KEPT.contains(&upper.as_str()) { &upper } else { word });
        }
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
            super::format_label("STEAM & DISCORD", false, "en"),
            "Steam & Discord"
        );
        assert_eq!(super::format_label("1ST/3RD VIEW", false, "en"), "1st/3rd View");
        assert_eq!(super::format_label("GİRİŞ IŞIĞI", false, "tr"), "Giriş Işığı");
        assert_eq!(super::format_label("Enter/exit", true, "en"), "ENTER/EXIT");
        assert_eq!(super::format_label("2-FLAG CTF", false, "en"), "2-Flag CTF");
        assert_eq!(super::format_label("AI UNITS", false, "en"), "AI Units");
        assert_eq!(super::format_label("SUMMIT", false, "en"), "Summit");
        assert_eq!(super::format_label("EXIT TO POP!_OS", false, "en"), "Exit To Pop!_OS");
        assert_eq!(super::format_label("EXIT TO MACOS", false, "en"), "Exit To macOS");
        assert_eq!(super::format_label("EXIT TO OPENSUSE", false, "en"), "Exit To openSUSE");
        assert_eq!(super::format_label("EXIT TO ENDEAVOUROS", false, "en"), "Exit To EndeavourOS");
        assert_eq!(super::format_label("EXIT TO MACOS", true, "en"), "EXIT TO MACOS");
    }
}
