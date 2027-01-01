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

    /// Parse only a selected dictionary. Returned references survive language changes.
    pub fn lookup(self, key: &str) -> Option<&'static str> {
        type Dictionary = HashMap<String, String>;
        static TABLES: [OnceLock<Dictionary>; ALL.len()] = [const { OnceLock::new() }; ALL.len()];
        if self.code == "en" { return None; }
        TABLES[self.index].get_or_init(|| serde_json::from_str(self.raw).unwrap_or_default())
            .get(key).filter(|v| !v.trim().is_empty()).map(String::as_str)
    }
}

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

pub fn init_language_preference(user_data: &Path) {
    let path = PREFERENCE.get_or_init(|| user_data.join("text-language"));
    let default = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter()
        .filter_map(|key| std::env::var(key).ok()).find(|v| !v.is_empty())
        .and_then(|v| available().find(|lang| v.split(['.', '@', '_', '-']).next() == Some(lang.code)))
        .unwrap_or(ALL[0]);
    preview(initial(path, default));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_catalogues_are_offered() {
        let baseline: HashMap<String, String> = serde_json::from_str(ALL[1].raw).unwrap();
        for lang in available().skip(1) {
            for key in baseline.keys().filter(|key| !key.contains('|')) {
                assert!(lang.lookup(key).is_some(), "{}: {key}", lang.code);
            }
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
