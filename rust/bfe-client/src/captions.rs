//! The words of the text language on screen, where the game's code outside the menus draws them:
//! the catalogues' translations and, once a game is prepared, its own tables.
use bfe_online::gameplay_rules::Rule;
use bfe_render::hud_model2::{catalog::{Catalog, MenuTranslations}, language};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static PREPARED: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn load_prepared(root: &Path) {
    // Without the 2005 game yet, ADD A GAME can still bring its tables during this run.
    if root.join("common/hud/presentation.json").is_file() { let _ = PREPARED.set(root.to_owned()); }
}

pub(crate) fn caption(text: &str) -> &str {
    translated_for(language::active(), text)
}

/// A word with several meanings, by where it is shown: the entry "SPEAKER: LEFT" and, without one,
/// that of "LEFT". Translators see the place in the entry; nobody else does.
pub(crate) fn caption_in(context: &str, text: &str) -> String {
    meaning(language::active(), context, text)
}

pub(crate) fn meaning(lang: language::Language, context: &str, text: &str) -> String {
    lang.lookup(&format!("{context}: {text}")).unwrap_or_else(|| translated_for(lang, text)).to_owned()
}

/// [`caption`], and for a sentence with values in it that another part of the program wrote in
/// English, [`message::told`](bfe_render::hud_model2::message::told). Where text is drawn only:
/// a log or a comparison keeps the English.
pub(crate) fn told(text: &str) -> String {
    let known = caption(text);
    if known == text { bfe_render::hud_model2::message::told(text) } else { known.to_owned() }
}

/// Whether a prepared game's tables are known yet ([`load_prepared`]).
pub(crate) fn prepared_loaded() -> bool { PREPARED.get().is_some() }

fn prepared(lang: language::Language) -> Option<&'static MenuTranslations> {
    static TABLES: [OnceLock<MenuTranslations>; language::ALL.len()] = [const { OnceLock::new() }; language::ALL.len()];
    if lang.code() == "en" { return None; }
    let root = PREPARED.get()?;
    Some(TABLES[lang.index()].get_or_init(|| {
        Catalog::menu_translations(root, [lang.code()]).map(|[map]| map).unwrap_or_default()
    }))
}

pub(crate) fn prepared_description(line: String) -> String {
    prepared(language::active()).and_then(|table| table.descriptions.get(&line)).cloned().unwrap_or(line)
}

pub(crate) fn translated_for(lang: language::Language, text: &str) -> &str {
    if lang.code() == "en" { return text; }
    let original = text;
    // "EXIT TO FEDORA" and its questions: one entry for every system's name.
    let text = match text.strip_prefix("REALLY ") {
        Some(rest) if rest.starts_with("EXIT TO ") => "REALLY EXIT TO?",
        _ if text.starts_with("EXIT TO ") => if text.ends_with('?') { "EXIT TO?" } else { "EXIT TO" },
        _ => text,
    };
    lang.lookup(text).or_else(|| prepared(lang)?.captions.get(text).map(String::as_str)).unwrap_or(original)
}

/// Only the actual rule is translated. Names and labels supplied by hosts are literal.
pub(crate) fn scenario_rule(heroes: Option<bool>, captures: Option<u32>) -> String {
    match (heroes, captures) {
        (Some(true), _) => caption("Heroes on").into(),
        (Some(false), _) => caption("Heroes off").into(),
        (_, Some(score)) => format!("{} {score}", caption("First to")),
        _ => String::new(),
    }
}

/// The optional gameplay rules named, each on or off, in the menu's language.
pub(crate) fn gameplay_rules(rules: impl IntoIterator<Item = (Rule, bool)>) -> String {
    let named = |(rule, on): (Rule, bool)| format!("{}: {}", caption(rule.label()), caption(if on { "On" } else { "Off" }));
    rules.into_iter().map(named).collect::<Vec<_>>().join(" · ")
}

/// The keys of a binding as the player's keyboard prints them ("KEY: SPACE" in a catalogue, since
/// "SPACE" alone is also where battles are fought). A letter is its own name.
pub(crate) fn binding_keys(keys: &str) -> String {
    binding_keys_in(language::active(), keys)
}

pub(crate) fn binding_keys_in(lang: language::Language, keys: &str) -> String {
    if lang.code() == "en" { return keys.to_owned(); }
    keys.split(", ").map(|key| {
        let plain = match key { "PAGEUP" => "PAGE UP", "PAGEDOWN" => "PAGE DOWN", "RETURN" => "ENTER", other => other };
        let name = |key: &str| lang.lookup(&format!("KEY: {key}")).map(str::to_owned);
        // Keep the same keypad marker as KP_1 to KP_9 so Return and
        // keypad Enter never acquire the same name in the controls list.
        if key == "KP_ENTER" {
            return name("ENTER").map_or_else(|| key.to_owned(), |enter| format!("KP_{enter}"));
        }
        // The two of a pair: "LEFT ALT".
        let side = |start: &str, both: &str| {
            let key = name(plain.strip_prefix(start)?)?;
            Some(bfe_render::hud_model2::message::fill(lang.lookup(both)?, &[("key", &key)]))
        };
        name(plain).or_else(|| side("LEFT ", "LEFT {key}")).or_else(|| side("RIGHT ", "RIGHT {key}"))
            .unwrap_or_else(|| if key.len() == 1 { key } else { translated_for(lang, key) }.to_owned())
    }).collect::<Vec<_>>().join(", ")
}
