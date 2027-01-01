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

    /// Heading, confirmation and Back, without loading a dictionary on pointer motion.
    pub fn picker_labels(self) -> [&'static str; 3] { PICKER[self.index] }

    /// Parse only a selected dictionary. Returned references survive language changes.
    pub fn lookup(self, key: &str) -> Option<&'static str> {
        if self.code == "en" { return None; }
        self.table().get(key).filter(|v| !v.trim().is_empty()).map(String::as_str)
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

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static PREFERENCE: OnceLock<PathBuf> = OnceLock::new();

pub fn active() -> Language { ALL[ACTIVE.load(Ordering::Relaxed)] }

pub fn available() -> impl Iterator<Item = Language> {
    ALL.iter().copied().filter(|lang| lang.complete)
}

pub fn preview(language: Language) {
    ACTIVE.store(language.index, Ordering::Relaxed);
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

pub fn init_language_preference(user_data: &Path) {
    let path = PREFERENCE.get_or_init(|| user_data.join("text-language"));
    preview(initial(path, preferred(sys_locale::get_locales())));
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
    fn picker_previews_agree_with_the_selected_catalogue() {
        for lang in available() {
            let expected = ["TEXT LANGUAGE", "ACCEPT AND CONTINUE", "BACK"].map(|key| lang.lookup(key).unwrap_or(key));
            assert_eq!(lang.picker_labels(), expected);
        }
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
    fn unknown_preference_is_preserved() {
        let path = std::env::temp_dir().join(format!("unknown-language-{}", std::process::id()));
        fs::write(&path, "future").unwrap();
        assert_eq!(initial(&path, ALL[1]).code, "en");
        assert_eq!(fs::read_to_string(&path).unwrap(), "future");
        fs::remove_file(path).unwrap();
    }
}
