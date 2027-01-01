//! Labels written as a sentence: "GERENCIAMENTO DE PERFIS" as "Gerenciamento de perfis".
//!
//! English titles raise every word; other languages raise the first one, names and, in German,
//! nouns. Which words those are is read from the catalogue's own sentences, so a label in
//! capitals is spelled as the same words are everywhere else.
use super::language::{Language, ALL};
use bfe_family::casing;
use std::{collections::HashMap, sync::OnceLock};

/// Words written in capitals in every language.
const INITIALS: [&str; 41] = [
    "II", "III", "IV", "CTF", "XL", "LAN", "GOG", "HUD", "GPU", "CPU", "FPS", "IP", "URL", "ID", "EMP", "PC", "ZIP",
    "GB", "MB", "OK", "HDR", "VR", "AMD", "MSAA", "TAA", "TV", "CD", "DVD", "UDP", "DLSS", "FSR", "BF", "BFII", "ARC",
    "BFI", "DLAA", "FXAA", "HRTF", "LFE", "RTX", "TIE",
];

/// A language's own initialisms, and words its sentences quote with a capital that are small in a label.
fn own(code: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match code {
        "fr" => (&["IA"], &["ANNULER", "DÉCOLLER", "DÉPLACER", "SOURIS", "SÉLECTIONNER"]),
        "de" => (&["KI", "KP"], &[
            "ABBRECHEN", "ABGESCHALTET", "ABKÜHLEN", "ABLEGEN", "ABLEHNEN", "ABSCHALTEN", "AKZEPTIEREN", "ANDEREM",
            "ANHAND", "ANNEHMEN", "AUFFÜLLEN", "AUFGETRETEN", "AUSGESETZT", "AUSSTEIGEN", "AUSWEICHEN", "AUSWÄHLEN",
            "BEARBEITEN", "BEENDEN", "BEGRENZT", "BEI", "BELIEBIGE", "BLOCKEN", "EBEN", "EINFÜGEN", "EINNEHMEN",
            "EINSETZEN", "EINSTEIGEN", "ENTFERNEN", "ENTKOMMEN", "ENTSPRECHEN", "ERFORDERT", "ERHÖHEN", "EROBERE",
            "ERSTELLEN", "EUCH", "EXPERIMENTELL", "FERTIGSTELLEN", "FESTLEGEN", "FORTFAHREN", "FORTSETZEN", "FÜLLEN",
            "GAMORREANISCHEN", "GEFRAGT", "GEPLANT", "GESAGT", "GESICHERT", "GESPIELT", "GLEICHER", "HINLEGEN",
            "HINTEN", "IGNORIEREN", "KLAR", "KLEINE", "KOPIEREN", "LAUFEN", "LÖSCHEN", "MANUELL", "MARKIEREN",
            "MEHRERE", "NEUES", "ONLINE", "PRÜFST", "REPARIEREN", "ROLLEN", "SCHARF", "SCHAUEN", "SCHNELL", "SICHERN",
            "SPARSAMSTE", "SPERREN", "STUMM", "TÖTEN", "UMKEHREN", "UNABHÄNGIGER", "VERBESSERN", "VERBINDEN",
            "VERFOLGEN", "VERIFIZIERTE", "VERLASSEN", "VERRINGERN", "VORRÜCKEN", "WIRKLICH", "WIRKSAM", "ZIELEN",
            "ZURÜCKSETZEN", "ZUSÄTZLICHER", "ÜBERSPRINGEN",
        ]),
        "pt" => (&["IA", "CAB", "CSI"], &[
            "APRIMORADO", "AÇÃO", "CAÇA", "CONSOLE", "DECOLAR", "DIREITA", "ESQUERDA", "GERAL", "INSTANTÂNEA", "LUZ",
            "MANTER", "MOUSE",
        ]),
        "es" => (&["IA", "CLB", "CSI"], &["ACCIÓN", "ARENAS", "DESPEGAR", "GENERAL", "MI", "RATÓN"]),
        "it" => (&["IA", "CLB", "CSI"], &["AZIONE", "CANCELLA", "CONQUISTA", "GIÙ", "MOUSE"]),
        "tr" => (&["YZ", "BSK"], &[
            "AYRIL", "BAĞLAN", "DESTEĞİ", "DÜŞÜK", "EKRANA", "EŞİĞİ", "FARE", "GÖSTER", "GİZLE", "HAZIRLA", "KALDIR",
            "KALMA", "KAPAT", "KORUMASI", "KUMANDA", "KUR", "KİLİDİ", "LİSTESİ", "MOTORU", "NİŞAN", "ONAR", "OYNA",
            "SAYIMI", "SES", "SEÇ", "SİL", "TARET", "YÖN",
        ]),
        "pl" => (&["SI", "KNS"], &["ANULUJ", "LEWY", "ROZPOCZNIJ", "ZDOBĄDŹ"]),
        "ru" => (&["ИИ", "КНС", "ПК", "ОК"], &["ВПРАВО", "ЛЕВЫЙ", "НАЗАД", "ОТМЕНА"]),
        "uk" => (&["ШІ", "КНС", "ПК"], &["ЛІВИЙ", "НАЗАД"]),
        _ => (&[], &[]),
    }
}

/// How a catalogue spells its words.
#[derive(Default)]
struct Spelling {
    /// Whole entries that are sentences, by their capitals.
    whole: HashMap<String, &'static str>,
    /// Words that are not simply small, by their capitals. In German also those that are.
    words: HashMap<String, String>,
}

fn spelling(lang: Language) -> &'static Spelling {
    static ALL_SPELLINGS: [OnceLock<Spelling>; ALL.len()] = [const { OnceLock::new() }; ALL.len()];
    ALL_SPELLINGS[lang.index()].get_or_init(|| learn(lang))
}

fn learn(lang: Language) -> Spelling {
    let code = lang.code();
    let mut entries: Vec<_> = lang.entries()
        .filter(|(key, text)| !key.starts_with("KEY: ") && text.contains(char::is_lowercase)).collect();
    entries.sort_unstable();
    let mut out = Spelling::default();
    let mut seen: HashMap<String, Vec<(&str, usize)>> = HashMap::new();
    for (_, text) in entries {
        if text.len() < 64 { out.whole.entry(casing::uppercase(text, code)).or_insert(text); }
        each_word(text, true, |word, first| {
            let capitals = casing::uppercase(word, code);
            // The first word says nothing, nor does one quoted in capitals.
            if first == Some(false) && (capitals != word || word.chars().nth(1).is_none()) {
                let forms = seen.entry(capitals).or_default();
                match forms.iter_mut().find(|(form, _)| *form == word) {
                    Some((_, times)) => *times += 1,
                    None => forms.push((word, 1)),
                }
            }
        });
    }
    let german = code == "de";
    for (capitals, forms) in seen {
        let small = casing::lowercase(&capitals, code);
        let times = forms.iter().find(|(form, _)| *form == small).map_or(0, |(_, times)| *times);
        let raised = forms.iter().filter(|(form, _)| *form != small).max_by_key(|(form, times)| (*times, *form));
        match raised {
            Some((form, often)) if *often > times * if german { 1 } else { 2 } => { out.words.insert(capitals, (*form).to_owned()); }
            _ if german => { out.words.insert(capitals, small); }
            _ => {}
        }
    }
    for word in ["OpenAL", "macOS", "Hz"] { out.words.insert(word.to_uppercase(), word.into()); }
    // Uppercasing loses the distinction between ss and ß. Some labels have no
    // sentence elsewhere in the catalogue to tell us which spelling to use.
    if german {
        for word in ["Fuß", "Größe", "Gefechtsgröße", "Fenstergröße", "Außenansicht", "Außenposten", "Rebellenaußenposten"] {
            out.words.insert(word.to_uppercase(), word.into());
        }
    }
    out
}

/// Hand out the pieces of `text` in order: each word with whether it begins a sentence, and
/// everything between the words with `None`.
fn each_word<'a>(text: &'a str, colon: bool, mut take: impl FnMut(&'a str, Option<bool>)) {
    let (mut rest, mut first) = (text, true);
    let mut letters = 0;
    while let Some(c) = rest.chars().next() {
        let value = if c == '{' { rest.find('}').map(|end| end + 1) } else { None };
        let word = c.is_alphabetic();
        let end = value.unwrap_or_else(|| if word {
            rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len())
        } else {
            c.len_utf8()
        });
        take(&rest[..end], word.then_some(first));
        first = if word || value.is_some() || c.is_numeric() { false } else {
            first || matches!(c, '?' | '!' | '\n' | '\u{2022}' | '\u{b7}') || colon && matches!(c, '.' | ':' | '\u{2026}')
                // A short word may be an abbreviation: "MAX. 32".
                || c == '.' && letters > 4
        };
        letters = if word { rest[..end].chars().count() } else { 0 };
        rest = &rest[end..];
    }
}

/// `text` as a sentence of the language. Only text that is all in capitals changes, and only
/// where the script has them.
pub fn sentence(lang: Language, text: &str) -> String {
    let code = lang.code();
    if matches!(code, "en" | "th" | "ko" | "ja" | "zh-Hans" | "zh-Hant") || text.contains(char::is_lowercase) {
        return text.to_owned();
    }
    let spelling = spelling(lang);
    if let Some(whole) = spelling.whole.get(text) { return (*whole).to_owned(); }
    let (initials, small) = own(code);
    let mut out = String::with_capacity(text.len());
    // "ZUM FORTSETZEN KLICKEN": after these a German verb is a noun.
    let mut noun_next = false;
    each_word(text, false, |piece, first| {
        let Some(first) = first else { out.push_str(piece); return };
        let after = std::mem::replace(&mut noun_next, code == "de" && matches!(piece, "ZUM" | "BEIM" | "IM"));
        if INITIALS.contains(&piece) || initials.contains(&piece) { out.push_str(piece); return; }
        let known = spelling.words.get(piece).filter(|_| !small.contains(&piece));
        let low = casing::lowercase(piece, code);
        // A German word no sentence has is most likely a noun.
        let noun = code == "de" && known.is_none() && (after || !small.contains(&piece)) && piece.chars().count() > 3;
        let word = known.map_or(low.as_str(), String::as_str);
        if (first || noun) && word == low {
            let end = word.chars().next().map_or(0, char::len_utf8);
            out.push_str(&casing::uppercase(&word[..end], code));
            out.push_str(&word[end..]);
        } else {
            out.push_str(word);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_in_capitals_become_sentences_of_their_language() {
        for (code, capitals, shown) in [
            ("en", "EXIT GAME", "EXIT GAME"),
            ("fr", "GESTION DES PROFILS", "Gestion des profils"),
            ("fr", "RETOUR AU MENU", "Retour au menu"),
            ("de", "PROFIL ERSTELLEN", "Profil erstellen"),
            ("de", "ZURÜCK ZUM MENÜ", "Zurück zum Menü"),
            ("de", "NUR BATTLEFRONT II (2005)", "Nur Battlefront II (2005)"),
            ("de", "SPIEL FORTSETZEN", "Spiel fortsetzen"),
            ("de", "ZUM FORTSETZEN KLICKEN", "Zum Fortsetzen klicken"),
            ("de", "TASTE DRÜCKEN. RÜCKTASTE ZUM LÖSCHEN", "Taste drücken. Rücktaste zum Löschen"),
            ("es", "STICK DER. PUNTERO", "Stick der. puntero"),
            ("de", "NEU EINSTEIGEN", "Neu einsteigen"),
            ("de", "GEFECHT VERLASSEN", "Gefecht verlassen"),
            ("de", "SZENARIO BEARBEITEN", "Szenario bearbeiten"),
            ("fr", "TOUT SÉLECTIONNER", "Tout sélectionner"),
            ("es", "EJE X DEL RATÓN", "Eje X del ratón"),
            ("it", "ASSE X MOUSE", "Asse X mouse"),
            ("tr", "SUNUCUDAN AYRIL", "Sunucudan ayrıl"),
            ("tr", "UZAY: FELUCIA", "Uzay: Felucia"),
            ("tr", "JEDI KAHRAMANI", "Jedi Kahramanı"),
            ("pl", "ESC: ANULUJ", "Esc: anuluj"),
            ("ru", "ТЫЛОВОЙ ЛЕВЫЙ", "Тыловой левый"),
            ("uk", "ТИЛОВИЙ ЛІВИЙ", "Тиловий лівий"),
            ("pt", "GERENCIAMENTO DE PERFIS", "Gerenciamento de perfis"),
            ("pt", "SAIR DO JOGO", "Sair do jogo"),
            ("pt", "TODOS OS MAPAS", "Todos os mapas"),
            ("pt", "CAB", "CAB"),
            ("pt", "CAB (1 BANDEIRA)", "CAB (1 bandeira)"),
            ("es", "CLB", "CLB"),
            ("it", "TORNA AL MENU", "Torna al menu"),
            ("tr", "GERİ", "Geri"),
            ("tr", "STEAM İLE KUR", "Steam ile kur"),
            ("pl", "SKLEP GOG", "Sklep GOG"),
            ("ru", "НАЗАД В МЕНЮ", "Назад в меню"),
            ("uk", "ШІ", "ШІ"),
            ("ko", "XL", "XL"),
        ] {
            let lang = ALL.iter().copied().find(|lang| lang.code() == code).unwrap();
            if lang.complete() { assert_eq!(sentence(lang, capitals), shown, "{code}"); }
        }
    }

    #[test]
    fn sentences_keep_local_letters() {
        let lang = |code: &str| ALL.iter().copied().find(|lang| lang.code() == code).unwrap();
        assert_eq!(sentence(lang("tr"), "İKİ IŞIK"), "İki ışık");
        assert_eq!(sentence(lang("de"), "KAMERA ZU FUSS"), "Kamera zu Fuß");
        assert_eq!(sentence(lang("de"), "VR-HUD-GRÖSSE"), "VR-HUD-Größe");
        assert_eq!(sentence(lang("de"), "GEFECHTSGRÖSSE"), "Gefechtsgröße");
    }

    #[test]
    fn a_text_with_small_letters_is_a_sentence_already() {
        assert_eq!(sentence(ALL[1], "Rayon X de GOG"), "Rayon X de GOG");
    }
}
