//! Upper and lower case as the language on screen writes it. Every menu and HUD raises
//! its text here, so a dotted Turkish i never turns into a dotless one.

/// `text` in capitals, for the text language `code`.
pub fn uppercase(text: &str, code: &str) -> String {
    match code {
        "tr" => text.replace('i', "İ").to_uppercase(),
        _ => text.to_uppercase(),
    }
}

/// `text` in small letters, for the text language `code`.
pub fn lowercase(text: &str, code: &str) -> String {
    match code {
        "tr" => text.replace('İ', "i").replace('I', "ı").to_lowercase(),
        _ => text.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_keeps_the_dot_of_its_i_both_ways() {
        assert_eq!(uppercase("girişi değiştir", "tr"), "GİRİŞİ DEĞİŞTİR");
        assert_eq!(uppercase("ışık", "tr"), "IŞIK");
        assert_eq!(lowercase("GİRİŞ IŞIK", "tr"), "giriş ışık");
        assert_eq!(uppercase("ping", "en"), "PING");
        assert_eq!(lowercase("PING", "de"), "ping");
        assert_eq!(uppercase("größe", "de"), "GRÖSSE");
        assert_eq!(uppercase("เล่น 게임", "th"), "เล่น 게임");
    }
}
