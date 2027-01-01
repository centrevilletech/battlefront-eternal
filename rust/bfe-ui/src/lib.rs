#![deny(unsafe_code)]
//! Shared compiled page components. Screens bind their existing Rust models
//! to this library rather than selecting independent native widget styles.
// The unit harness only tests label casing. The client and integration tests
// link the regular library, so compile the generated pages there just once.
// Slint generates native item vtables for the compiled page components.
#[cfg(not(test))]
#[allow(unsafe_code)]
mod compiled {
    slint::include_modules!();
}
#[cfg(not(test))]
pub use compiled::*;

/// Install the shared casing and audio hooks on a window importing Theme.
/// The game passes its existing menu sound player; the gallery records calls.
#[cfg(not(test))]
pub fn configure<C>(component: &C, sound: impl Fn(MenuSound) + 'static)
where
    C: slint::ComponentHandle,
    for<'a> Theme<'a>: slint::Global<'a, C>,
{
    follow_language(component);
    let theme = component.global::<Theme>();
    theme.on_sound_requested(sound);
    theme.on_format_label(|text, uppercase| format_label(&text, uppercase, "en").into());
}

/// Give every text our own fonts for the scripts Saira lacks, before the computer's, with the
/// Chinese, Japanese or Korean forms of the display language. Cheap to call on each frame: it
/// acts on the first call and after a change of language.
#[cfg(not(test))]
pub fn follow_language<C>(component: &C)
where
    C: slint::ComponentHandle,
    for<'a> Theme<'a>: slint::Global<'a, C>,
{
    use slint::fontique_011::{fontique::{Blob, GenericFamily}, shared_collection};
    thread_local!(static SHOWN: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") });
    let family = bfe_text::cjk_family();
    component.global::<Theme>().set_spaced(if bfe_text::language() == "th" { 0. } else { 1. });
    let shown = SHOWN.replace(family);
    if shown == family {
        return;
    }
    let mut fonts = shared_collection();
    if shown.is_empty() {
        for (_, font) in bfe_text::SMALL {
            fonts.register_fonts(Blob::new(std::sync::Arc::new(font)), None);
        }
        // Mapped when a text first has such a character.
        fonts.load_fonts_from_paths(bfe_text::cjk_file());
    }
    // A collection can be missing only the face selected after a language change.
    if fonts.family_id(family).is_none() {
        bfe_text::cjk(); // Says once what is wrong with the file, in the menus as in a battle.
    }
    let ours: Vec<_> = bfe_text::SMALL_FAMILIES.into_iter().chain([family]).filter_map(|name| fonts.family_id(name)).collect();
    for generic in [GenericFamily::SansSerif, GenericFamily::SystemUi] {
        fonts.set_generic_families(generic, ours.iter().copied());
    }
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
        // A combining mark or an apostrophe belongs to the word it stands in.
        start = !c.is_alphanumeric() && c != '\'' && c != '’' && !bfe_text::joins(c);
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
        assert_eq!(super::format_label("L’ÉCRAN D'ACCUEIL", false, "fr"), "L’écran D'accueil");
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
