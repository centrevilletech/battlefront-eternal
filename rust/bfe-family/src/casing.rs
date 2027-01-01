//! Upper and lower case as the language on screen writes it. Every menu and HUD raises
//! its text here, so a dotted Turkish i never turns into a dotless one.

/// Names that keep a plain I in Turkish capitals and a plain i in small letters: places,
/// peoples and people of the games, and products.
const PLAIN_I: [&str; 41] = [
    "Anakin", "Bespin", "Calamari", "Debian", "Discord", "Droideka", "Eisley", "Felucia", "FidelityFX", "Geonosian", "Geonosianlar",
    "Geonosis", "Grievous", "Hailfire", "Intel", "Jedi", "Kamino", "Kenobi", "Ki-Adi-Mundi", "Leia", "Linux",
    "Massassi", "Nintendo", "NVIDIA", "Obi-Wan", "Palpatine", "PlayStation", "Polis", "Qui-Gon", "Sidious", "Tantive",
    "Tatooine", "TIE", "Tipoca", "Windows", "Windu", "Wing", "WinRAR", "Wookiee", "Wookieeler", "Yavin",
];

/// How long the name at the start of `text` is, or 0.
fn name_length(text: &str) -> usize {
    PLAIN_I.iter().filter(|name| {
        text.get(..name.len()).is_some_and(|part| part.eq_ignore_ascii_case(name))
            && !text[name.len()..].starts_with(char::is_alphabetic)
    }).map(|name| name.len()).max().unwrap_or(0)
}

/// The characters of `text`, each with whether its i is the Turkish one: in a Turkish text all
/// but those of names.
pub fn letters(text: &str, turkish: bool) -> impl Iterator<Item = (char, bool)> + '_ {
    let (mut name_end, mut inside) = (0, false);
    text.char_indices().map(move |(at, c)| {
        let letter = c.is_alphabetic();
        if turkish && letter && !inside && at >= name_end { name_end = at + name_length(&text[at..]); }
        inside = letter;
        (c, turkish && at >= name_end)
    })
}

/// One of the [`letters`] in capitals.
pub fn upper_char((c, turkish): (char, bool)) -> std::char::ToUppercase {
    if c == 'i' && turkish { 'İ' } else { c }.to_uppercase()
}

/// One of the [`letters`] in small letters.
pub fn lower_char((c, turkish): (char, bool)) -> std::char::ToLowercase {
    match c {
        'I' if turkish => 'ı',
        'İ' if turkish => 'i',
        _ => c,
    }
    .to_lowercase()
}

/// `text` in capitals, for the text language `code`.
pub fn uppercase(text: &str, code: &str) -> String {
    match code {
        "tr" => letters(text, true).flat_map(upper_char).collect(),
        _ => text.to_uppercase(),
    }
}

/// `text` in small letters, for the text language `code`.
pub fn lowercase(text: &str, code: &str) -> String {
    match code {
        "tr" => letters(text, true).flat_map(lower_char).collect(),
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

    #[test]
    fn wording_turkish_names_keep_their_letters_in_the_plural() {
        assert_eq!(uppercase("Geonosianlar ve Wookieeler", "tr"), "GEONOSIANLAR VE WOOKIEELER");
        assert_eq!(lowercase("GEONOSIANLAR VE WOOKIEELER", "tr"), "geonosianlar ve wookieeler");
    }

    #[test]
    fn turkish_keeps_the_letters_of_names() {
        assert_eq!(uppercase("Uzay: Felucia", "tr"), "UZAY: FELUCIA");
        assert_eq!(uppercase("Tipoca'nın girişi", "tr"), "TIPOCA'NIN GİRİŞİ");
        assert_eq!(uppercase("Ki-Adi-Mundi ve ki adı", "tr"), "KI-ADI-MUNDI VE Kİ ADI");
        assert_eq!(uppercase("tiena", "tr"), "TİENA", "only whole words are names");
        assert_eq!(lowercase("JEDI TAPINAĞI, GEONOSIS", "tr"), "jedi tapınağı, geonosis");
        for map in ["bes1", "fel1", "geo1", "hot1", "kam1", "kas2", "myg1", "pol1", "tan1", "tat2", "yav1", "spa4", "spa7"] {
            for title in [crate::swbf1::map_title(map), crate::swbf2::map_title(map)].into_iter().flatten() {
                let place = title.split(':').next().unwrap();
                assert_eq!(uppercase(place, "tr"), place.to_uppercase(), "{place}");
            }
        }
    }
}
