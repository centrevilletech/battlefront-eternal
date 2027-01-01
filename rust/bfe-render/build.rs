//! Validate optional dictionaries at build time so opening the picker never parses them all.
use std::{collections::BTreeMap, env, fs, path::PathBuf};

type Dictionary = BTreeMap<String, String>;

fn fields(text: &str) -> Vec<&str> {
    let mut names: Vec<_> = text.split('{').skip(1).filter_map(|s| s.split_once('}').map(|p| p.0)).collect();
    names.sort_unstable();
    names
}

fn main() {
    let dir = PathBuf::from("../bfe-client/src/app");
    // Watch the directory too, to pick up newly added catalogues.
    println!("cargo:rerun-if-changed={}", dir.display());
    let read = |code: &str| -> Option<Dictionary> {
        serde_json::from_slice(&fs::read(dir.join(format!("catalogue-{code}.json"))).ok()?).ok()
    };
    let reference = read("fr").unwrap_or_default();
    let mut picker = String::from("const PICKER: &[[&str; 3]] = &[\n");
    let mut generated = String::from("pub const ALL: &[Language] = &[\n");
    for (index, (code, name)) in [
        ("en", "English"), ("fr", "Français"), ("de", "Deutsch"),
        ("pt", "Português"), ("es", "Español"), ("it", "Italiano"),
        ("pl", "Polski"), ("ru", "Русский"), ("uk", "Українська"),
        ("tr", "Türkçe"), ("th", "ไทย"), ("ko", "한국어"), ("ja", "日本語"),
        ("zh-Hans", "简体中文"), ("zh-Hant", "繁體中文"),
    ].into_iter().enumerate() {
        let map = read(code);
        let complete = code == "en" || map.as_ref().is_some_and(|dict| {
            !reference.is_empty()
                && reference.keys().all(|key| {
                    // Count categories depend on the language. A pipe within a caption is literal.
                    matches!(key.rsplit_once('|'), Some((_, "one" | "few" | "many"))) || dict.contains_key(key)
                })
                && dict.iter().all(|(k, v)| !v.trim().is_empty() && fields(k) == fields(v))
        });
        let labels = ["TEXT LANGUAGE", "ACCEPT AND CONTINUE", "BACK"].map(|key| {
            map.as_ref().and_then(|dict| dict.get(key)).map_or(key, String::as_str)
        });
        picker.push_str(&format!("{labels:?},\n"));
        let raw = if map.is_some() {
            format!(r#"include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../bfe-client/src/app/catalogue-{code}.json"))"#)
        } else {
            r#""{}""#.into()
        };
        generated.push_str(&format!("Language {{ index: {index}, code: {code:?}, name: {name:?}, complete: {complete}, raw: {raw} }},\n"));
    }
    generated.push_str("];\n");
    generated.push_str(&picker);
    generated.push_str("];\n");
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("languages.rs"), generated).unwrap();
}
