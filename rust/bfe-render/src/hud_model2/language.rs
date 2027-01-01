//! One display language for setup, menus and battle. Audio is independent.
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{atomic::{AtomicUsize, Ordering}, OnceLock},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Language {
    index: usize,
    code: &'static str,
    name: &'static str,
    complete: bool,
    raw: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/languages.rs"));

impl Language {
    pub fn code(self) -> &'static str { self.code }
    pub fn name(self) -> &'static str { self.name }
    pub fn index(self) -> usize { self.index }
    pub fn complete(self) -> bool { self.complete }

    /// Heading and Back, without loading a dictionary on pointer motion.
    pub fn picker_labels(self) -> [&'static str; 2] { PICKER[self.index] }

    /// Parse only a selected dictionary. Returned references survive language changes.
    /// A text the catalogue has in the other case ("CORUSCANT" for "Coruscant", "Tank Buster"
    /// for "TANK BUSTER") is found too, and comes in the case asked for.
    pub fn lookup(self, key: &str) -> Option<&'static str> {
        if self.code == "en" { return None; }
        let exact = |key: &str| self.table().get(key).filter(|v| !v.trim().is_empty()).map(String::as_str);
        // The 2005 tables end many a name with a line break: "Pilot\r\n".
        let name = key.trim();
        exact(key).or_else(|| exact(name).filter(|_| name.len() < key.len())).or_else(|| self.respelled(name))
    }

    fn respelled(self, key: &str) -> Option<&'static str> {
        static LISTS: [OnceLock<Vec<Respelled>>; ALL.len()] = [const { OnceLock::new() }; ALL.len()];
        fn capitals(text: &str) -> impl Iterator<Item = char> + '_ { text.chars().flat_map(char::to_uppercase) }
        if key.len() > LONGEST_LABEL || !key.contains(char::is_alphabetic) { return None; }
        let list = LISTS[self.index].get_or_init(|| {
            let mut list: Vec<_> = self.entries()
                .filter(|(key, text)| key.len() <= LONGEST_LABEL && !key.contains(['{', '|']) && !text.trim().is_empty())
                .map(|(key, text)| Respelled { key, text, raised: OnceLock::new() }).collect();
            // Keep alternate spellings together in a deterministic order.
            list.sort_unstable_by(|a, b| capitals(a.key).cmp(capitals(b.key)).then(a.key.cmp(b.key)));
            list
        });
        let at = list.partition_point(|entry| capitals(entry.key).lt(capitals(key)));
        // A heading and a label can have different translations, even with the same English words.
        let wanted = !key.contains(char::is_lowercase);
        let matches = list[at..].iter().take_while(|entry| capitals(entry.key).eq(capitals(key)));
        let raised = |entry: &Respelled| !entry.key.contains(char::is_lowercase);
        let entry = matches.clone().find(|entry| raised(entry) == wanted).or_else(|| matches.clone().next())?;
        let held = raised(entry);
        // Even two labels can mean different things ("Vote" is a command,
        // "vote" a noun). An unseen spelling does not tell us which one.
        if matches.filter(|other| raised(other) == held).any(|other| {
            other.text != entry.text && !capitals(other.text).eq(capitals(entry.text))
        }) {
            return None;
        }
        if wanted == held { return Some(entry.text); }
        Some(entry.raised.get_or_init(|| if wanted {
            bfe_family::casing::uppercase(entry.text, self.code)
        } else {
            super::sentence::sentence(self, entry.text)
        }))
    }

    /// The English texts of this catalogue with their translations.
    pub fn entries(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        self.table().iter().map(|(key, text)| (key.as_str(), text.as_str()))
    }

    /// The English texts this catalogue translates.
    pub fn keys(self) -> impl Iterator<Item = &'static str> {
        self.table().keys().map(String::as_str)
    }

    fn table(self) -> &'static Dictionary {
        static TABLES: [OnceLock<Dictionary>; ALL.len()] = [const { OnceLock::new() }; ALL.len()];
        TABLES[self.index].get_or_init(|| serde_json::from_str(self.raw).unwrap_or_default())
    }
}

type Dictionary = HashMap<String, String>;

/// Longer texts are sentences, which are written one way.
const LONGEST_LABEL: usize = 64;

/// An entry by its capitals, with its text in the other case once somebody asked for it.
struct Respelled { key: &'static str, text: &'static str, raised: OnceLock<String> }

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static PREFERENCE: OnceLock<PathBuf> = OnceLock::new();

pub fn active() -> Language { ALL[ACTIVE.load(Ordering::Relaxed)] }

pub fn available() -> impl Iterator<Item = Language> {
    ALL.iter().copied().filter(|lang| lang.complete)
}

pub fn preview(language: Language) {
    ACTIVE.store(language.index, Ordering::Relaxed);
    bfe_text::set_language(language.code);
}

pub fn save(language: Language) -> io::Result<()> {
    let path = PREFERENCE.get().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, language.code)?;
    preview(language);
    Ok(())
}

fn initial(path: &Path, default: Language) -> Language {
    match fs::read_to_string(path) {
        Ok(value) => available().find(|lang| lang.code == value.trim()).unwrap_or_else(|| {
            eprintln!("Unknown or unavailable text language {value:?}. Using English and keeping the saved choice.");
            ALL[0]
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => default,
        Err(error) => {
            eprintln!("Cannot read text language: {error}");
            ALL[0]
        }
    }
}

// An explicit script is more specific than a region, e.g. zh-Hant-CN.
fn match_locale(tag: &str) -> Option<Language> {
    let tag = tag.split(['.', '@']).next()?.trim();
    let mut parts = tag.split(['-', '_']);
    let base = parts.next()?;
    let code = if base.eq_ignore_ascii_case("zh") {
        let mut traditional = false;
        for part in parts {
            if part.eq_ignore_ascii_case("Hans") { traditional = false; break; }
            if part.eq_ignore_ascii_case("Hant") { traditional = true; break; }
            if ["TW", "HK", "MO"].iter().any(|region| part.eq_ignore_ascii_case(region)) {
                traditional = true;
            }
        }
        if traditional { "zh-Hant" } else { "zh-Hans" }
    } else {
        base
    };
    ALL.iter().copied().find(|lang| lang.code.eq_ignore_ascii_case(code))
}

fn preferred(tags: impl IntoIterator<Item = impl AsRef<str>>) -> Language {
    tags.into_iter().filter_map(|tag| match_locale(tag.as_ref())).find(|lang| lang.complete).unwrap_or(ALL[0])
}

/// The language of a player who never chose one. Only French and German existed before the
/// question, and only these variables picked them, so an update never changes a player's language.
fn before_the_question(variable: impl Fn(&str) -> Option<String>) -> Language {
    let value = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().filter_map(variable).find(|v| !v.is_empty()).unwrap_or_default();
    let base = value.split(['.', '@', '-', '_']).next().unwrap_or_default().to_ascii_lowercase();
    let code = match base.as_str() { "fr" | "french" => "fr", "de" | "german" => "de", _ => "en" };
    available().find(|lang| lang.code == code).unwrap_or(ALL[0])
}

/// The saved language, or the one an earlier version showed this player.
pub fn init_language_preference(user_data: &Path) {
    let path = PREFERENCE.get_or_init(|| user_data.join("text-language"));
    preview(initial(path, before_the_question(|name| std::env::var(name).ok())));
}

/// Open the first start's question on the computer's own language. Nothing is saved.
pub fn suggest_system_language() {
    preview(preferred(sys_locale::get_locales()));
}

#[cfg(test)]
mod catalogue_check {
    include!("../../catalogue_check.rs");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_languages_follow_regions_scripts_and_preference_order() {
        for (tag, code) in [
            ("pt-PT", "pt"), ("pt_BR.UTF-8", "pt"), ("es-MX", "es"),
            ("zh-TW", "zh-Hant"), ("zh-HK", "zh-Hant"), ("zh-Hant", "zh-Hant"),
            ("zh-Hant-CN", "zh-Hant"), ("zh-Hans-TW", "zh-Hans"),
            ("ZH_cn", "zh-Hans"), ("zh-SG", "zh-Hans"), ("zh-Hans", "zh-Hans"),
            ("fr_CA@euro", "fr"), ("de-AT", "de"), ("uk-UA", "uk"),
        ] {
            assert_eq!(match_locale(tag).unwrap().code, code, "{tag}");
        }
        assert_eq!(preferred(["zz", "fr-CA", "de"]).code, "fr");
        assert_eq!(preferred(["en", "fr"]).code, "en");
        assert_eq!(preferred(["zz", "C"]).code, "en");
        assert_eq!(preferred(std::iter::empty::<String>()).code, "en");
        for unavailable in ALL.iter().filter(|l| !l.complete) {
            assert_eq!(preferred([unavailable.code, "de"]).code, "de");
        }
    }

    #[test]
    fn a_player_who_never_chose_keeps_the_language_shown_before() {
        for (set, code) in [
            (&[][..], "en"), // Windows, and macOS from the Finder
            (&[("LANGUAGE", "de")], "en"),
            (&[("LANG", "es_ES.UTF-8")], "en"),
            (&[("LANG", "pt_BR.UTF-8")], "en"),
            (&[("LANG", "de_AT.UTF-8")], "de"),
            (&[("LANG", "french")], "fr"),
            (&[("LC_ALL", ""), ("LC_MESSAGES", "fr_FR@euro"), ("LANG", "de_DE")], "fr"),
            (&[("LC_ALL", "C"), ("LANG", "de_DE")], "en"),
        ] {
            let found = before_the_question(|name| set.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string()));
            assert_eq!(found.code, code, "{set:?}");
        }
    }

    #[test]
    fn picker_previews_agree_with_the_selected_catalogue() {
        for lang in available() {
            let expected = ["TEXT LANGUAGE", "BACK"].map(|key| lang.lookup(key).unwrap_or(key));
            assert_eq!(lang.picker_labels(), expected);
        }
    }

    #[test]
    fn all_fourteen_shipped_catalogues_are_complete_and_selectable() {
        // Checking only languages the picker offers would silently skip a broken catalogue.
        let shipped = ["fr", "de", "pt", "es", "it", "pl", "ru", "uk", "tr", "th", "ko", "ja", "zh-Hans", "zh-Hant"];
        let missing: Vec<_> = shipped.into_iter().filter(|code| !available().any(|lang| lang.code() == *code)).collect();
        assert!(missing.is_empty(), "missing or incomplete catalogues: {missing:?}");
    }

    #[test]
    fn only_complete_catalogues_are_offered() {
        use super::catalogue_check::{complete, Dictionary};
        let baseline: Dictionary = serde_json::from_str(ALL[1].raw).unwrap();
        for &lang in ALL.iter().skip(1) {
            let dict = serde_json::from_str(lang.raw).unwrap();
            assert_eq!(available().any(|l| l == lang), complete(lang.code, &baseline, &dict), "{}", lang.code);
        }
        assert!(ALL[..3].iter().all(|lang| lang.complete));
        assert!(ALL.iter().skip(1).all(|lang| lang.raw != "{}" || !lang.complete));
    }

    #[test]
    fn a_label_is_found_in_either_case_and_comes_as_asked() {
        let french = ALL[1];
        assert_eq!(french.code, "fr");
        for (only, other) in [("TANK BUSTER", "Tank Buster"), ("Dagobah", "DAGOBAH"), ("Death Star", "DEATH STAR")] {
            assert!(french.lookup(only).is_some() && french.lookup(other).is_some(), "{other}");
        }
        assert!(!french.table().contains_key("DAGOBAH") && !french.table().contains_key("Tank Buster"));
        assert_eq!(french.lookup("DAGOBAH"), Some("DAGOBAH"));
        let [raised, held] = ["Tank Buster", "TANK BUSTER"].map(|key| french.lookup(key).unwrap());
        assert!(raised != held && raised.to_uppercase() == held, "{raised}");
        assert!(french.lookup("No such label").is_none() && french.lookup("0:07").is_none());
        assert!(ALL[0].lookup("DAGOBAH").is_none());
    }

    #[test]
    fn mixed_case_prefers_the_mixed_case_translation() {
        let german = match_locale("de").unwrap();
        for key in ["Capture The Flag", "capture the flag"] {
            assert_eq!(german.lookup(key), german.lookup("Capture the Flag"));
        }
    }

    #[test]
    fn an_ambiguous_alternate_spelling_does_not_guess_a_meaning() {
        let polish = match_locale("pl").unwrap();
        assert_ne!(polish.lookup("vote"), polish.lookup("Vote"));
        assert_eq!(polish.lookup("VOTE"), None);
        assert_eq!(polish.lookup("VoTe"), None);
    }

    #[test]
    fn unknown_preference_is_preserved() {
        let path = std::env::temp_dir().join(format!("unknown-language-{}", std::process::id()));
        fs::write(&path, "future").unwrap();
        assert_eq!(initial(&path, ALL[1]).code, "en");
        assert_eq!(fs::read_to_string(&path).unwrap(), "future");
        fs::remove_file(path).unwrap();
    }
}
