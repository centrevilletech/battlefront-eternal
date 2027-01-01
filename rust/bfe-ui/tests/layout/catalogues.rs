use std::collections::HashMap;
use std::sync::OnceLock;

pub const REAL_LANGS: [&str; 14] = [
    "fr", "de", "pt", "es", "it", "pl", "ru", "uk", "tr", "th", "ko", "ja", "zh-Hans", "zh-Hant",
];
const CATALOGUES: [&str; 14] = [
    include_str!("../../../bfe-client/src/app/catalogue-fr.json"),
    include_str!("../../../bfe-client/src/app/catalogue-de.json"),
    include_str!("../../../bfe-client/src/app/catalogue-pt.json"),
    include_str!("../../../bfe-client/src/app/catalogue-es.json"),
    include_str!("../../../bfe-client/src/app/catalogue-it.json"),
    include_str!("../../../bfe-client/src/app/catalogue-pl.json"),
    include_str!("../../../bfe-client/src/app/catalogue-ru.json"),
    include_str!("../../../bfe-client/src/app/catalogue-uk.json"),
    include_str!("../../../bfe-client/src/app/catalogue-tr.json"),
    include_str!("../../../bfe-client/src/app/catalogue-th.json"),
    include_str!("../../../bfe-client/src/app/catalogue-ko.json"),
    include_str!("../../../bfe-client/src/app/catalogue-ja.json"),
    include_str!("../../../bfe-client/src/app/catalogue-zh-Hans.json"),
    include_str!("../../../bfe-client/src/app/catalogue-zh-Hant.json"),
];

// Resolve the requested language even before the screen is mounted. Each
// test binary parses a catalogue only on its first use.
pub fn real_lookup(lang: u8, key: &str) -> Option<String> {
    static CACHE: [OnceLock<HashMap<String, String>>; REAL_LANGS.len()] =
        [const { OnceLock::new() }; REAL_LANGS.len()];
    let index = usize::from(lang - 10);
    CACHE[index]
        .get_or_init(|| serde_json::from_str(CATALOGUES[index]).expect("flat language catalogue"))
        .get(key)
        .cloned()
}
