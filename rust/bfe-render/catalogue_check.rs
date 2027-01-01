// Shared by the build script and the registry tests.
pub type Dictionary = std::collections::BTreeMap<String, String>;

fn fields(text: &str) -> Vec<&str> {
    let mut names: Vec<_> = text.split('{').skip(1).filter_map(|s| s.split_once('}').map(|p| p.0)).collect();
    names.sort_unstable();
    names
}

pub fn complete(code: &str, reference: &Dictionary, dict: &Dictionary) -> bool {
    // The French baseline marks counted messages with |one. Require each
    // whole-number category the target uses, in addition to the plain key.
    let forms: &[&str] = match code {
        "ja" | "ko" | "th" | "zh-Hans" | "zh-Hant" => &[],
        "pl" | "ru" | "uk" => &["one", "few", "many"],
        _ => &["one"],
    };
    !reference.is_empty()
        && reference.keys().all(|key| match key.strip_suffix("|one") {
            Some(base) => dict.contains_key(base) && forms.iter().all(|form| dict.contains_key(&format!("{base}|{form}"))),
            None => dict.contains_key(key),
        })
        && dict.iter().all(|(k, v)| !v.trim().is_empty() && fields(k) == fields(v))
}

#[cfg(test)]
#[test]
fn language_requires_every_caption_field_and_applicable_count_form() {
    let reference = Dictionary::from([
        ("a|b".into(), "A".into()),
        ("{n} files".into(), "{n} fichiers".into()),
        ("{n} files|one".into(), "{n} fichier".into()),
    ]);
    let mut dict = reference.clone();
    assert!(complete("fr", &reference, &dict));
    assert!(!complete("uk", &reference, &dict));
    dict.insert("{n} files|few".into(), "{n} файли".into());
    dict.insert("{n} files|many".into(), "{n} файлів".into());
    assert!(complete("uk", &reference, &dict));
    dict.remove("{n} files|one");
    assert!(complete("ja", &reference, &dict));
    assert!(!complete("de", &reference, &dict));
    dict.remove("a|b");
    assert!(!complete("ja", &reference, &dict));
    for bad in [" ", "{n}", "{missing}"] {
        dict.insert("a|b".into(), bad.into());
        assert!(!complete("ja", &reference, &dict));
    }
    dict.insert("a|b".into(), "A".into());
    dict.insert("{n} files".into(), "files".into());
    assert!(!complete("ja", &reference, &dict));
}
