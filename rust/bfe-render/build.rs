//! Validate optional dictionaries at build time so opening the picker never parses them all.
mod catalogue_check;
use catalogue_check::Dictionary;
use std::{env, fs, path::PathBuf};

fn main() {
    let dir = PathBuf::from("../bfe-client/src/app");
    let read = |code: &str| -> Option<Dictionary> {
        let path = dir.join(format!("catalogue-{code}.json"));
        // Each file by name: watching the folder would rebuild the renderer for every client edit.
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read(&path).ok()?;
        Some(serde_json::from_slice(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display())))
    };
    let reference = read("fr").unwrap_or_default();
    let mut picker = String::from("const PICKER: &[[&str; 2]] = &[\n");
    let mut generated = String::from("pub const ALL: &[Language] = &[\n");
    for (index, (code, name)) in [
        ("en", "English"), ("fr", "Français"), ("de", "Deutsch"),
        ("pt", "Português"), ("es", "Español"), ("it", "Italiano"),
        ("pl", "Polski"), ("ru", "Русский"), ("uk", "Українська"),
        ("tr", "Türkçe"), ("th", "ไทย"), ("ko", "한국어"), ("ja", "日本語"),
        ("zh-Hans", "简体中文"), ("zh-Hant", "繁體中文"),
    ].into_iter().enumerate() {
        let map = if code == "en" { None } else { read(code) };
        let complete = code == "en" || map.as_ref().is_some_and(|dict| catalogue_check::complete(code, &reference, dict));
        let labels = ["TEXT LANGUAGE", "BACK"].map(|key| {
            map.as_ref().and_then(|dict| dict.get(key)).map_or(key, String::as_str)
        });
        if map.is_some() && !complete {
            println!("cargo:warning=catalogue-{code}.json is incomplete, so {code} is not offered");
        }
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
