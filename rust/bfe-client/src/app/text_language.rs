use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use bfe_online::gameplay_rules::Rule;
use bfe_render::hud_model2::{catalog::{Catalog, MenuTranslations}, language};
use slint::SharedString;

#[cfg(test)]
type Dictionary = HashMap<String, String>;
static PREPARED: OnceLock<PathBuf> = OnceLock::new();

pub(super) fn load_prepared(root: &Path) {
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

fn meaning(lang: language::Language, context: &str, text: &str) -> String {
    lang.lookup(&format!("{context}: {text}")).unwrap_or_else(|| translated_for(lang, text)).to_owned()
}

/// [`caption`], and for a sentence with values in it that another part of the program wrote in
/// English, [`message::told`](bfe_render::hud_model2::message::told). Where text is drawn only:
/// a log or a comparison keeps the English.
pub(crate) fn told(text: &str) -> String {
    let known = caption(text);
    if known == text { bfe_render::hud_model2::message::told(text) } else { known.to_owned() }
}

/// [`told`] for a page that asks again with every frame.
pub(crate) fn shown(text: &str) -> SharedString { kept("told", text, told) }

/// What `make` says of `text`, made once for each `place` and language: a page at rest neither
/// translates nor copies its rows.
pub(crate) fn kept(place: &'static str, text: &str, make: impl FnOnce(&str) -> String) -> SharedString {
    #[derive(Default)]
    struct Kept {
        stamp: (usize, bool),
        places: HashMap<&'static str, HashMap<String, SharedString>>,
    }
    thread_local!(static KEPT: RefCell<Kept> = RefCell::default());
    // The tables of a game added during this run know more words.
    let stamp = (language::active().index(), PREPARED.get().is_some());
    let known = KEPT.with_borrow_mut(|kept| {
        if kept.stamp != stamp { *kept = Kept { stamp, ..Kept::default() }; }
        kept.places.get(place).and_then(|texts| texts.get(text)).cloned()
    });
    known.unwrap_or_else(|| {
        let made = SharedString::from(make(text));
        // A page's texts are few and short; a long one or many new ones are not worth their memory.
        if text.len() <= 4096 {
            KEPT.with_borrow_mut(|kept| {
                let texts = kept.places.entry(place).or_default();
                if texts.len() >= 512 { texts.clear(); }
                texts.insert(text.to_owned(), made.clone());
            });
        }
        made
    })
}

/// A button's or a tab's label in its look's casing: capitals, or for the look of the 2005 game
/// each English word raised as that game does, and in other languages a sentence.
pub(crate) fn label(text: &str, uppercase: bool) -> String {
    label_in(language::active(), text, uppercase)
}

fn label_in(lang: language::Language, text: &str, uppercase: bool) -> String {
    if uppercase || lang.code() == "en" { return bfe_ui::format_label(text, uppercase, lang.code()); }
    bfe_render::hud_model2::sentence::sentence(lang, text)
}

/// The code of the text language on screen, for letters that change case by language.
pub(crate) fn code() -> &'static str { language::active().code() }

#[cfg(test)]
fn translated(index: usize, text: &str) -> &str {
    translated_for(language::ALL[index + 1], text)
}

fn prepared(lang: language::Language) -> Option<&'static MenuTranslations> {
    static TABLES: [OnceLock<MenuTranslations>; language::ALL.len()] = [const { OnceLock::new() }; language::ALL.len()];
    if lang.code() == "en" { return None; }
    let root = PREPARED.get()?;
    Some(TABLES[lang.index()].get_or_init(|| {
        Catalog::menu_translations(root, [lang.code()]).map(|[map]| map).unwrap_or_default()
    }))
}

pub(super) fn prepared_description(line: String) -> String {
    prepared(language::active()).and_then(|table| table.descriptions.get(&line)).cloned().unwrap_or(line)
}

fn translated_for(lang: language::Language, text: &str) -> &str {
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

/// Words the prepared 2005 tables hold in the language on screen. Their English says "SPACEBAR"
/// where a catalogue knows the key, so another language asks the catalogue instead.
pub(crate) fn table_words<'a>(catalog: &'a Catalog, key: &str) -> Option<&'a str> {
    if language::active().code() == "en" { catalog.localized(key) } else { catalog.preferred(key) }
}

fn binding_keys_in(lang: language::Language, keys: &str) -> String {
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

/// The display language is process-wide. Run a live language change away from
/// the other tests, which expect their menus to stay in English.
#[cfg(test)]
pub(super) fn in_german(check: impl FnOnce()) {
    if std::env::var_os("BFE_TEST_GERMAN_MENU").is_some() {
        language::preview(language::ALL[2]);
        check();
    } else {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact").arg(std::thread::current().name().unwrap())
            .env("BFE_TEST_GERMAN_MENU", "1").status().unwrap();
        assert!(status.success());
    }
}

#[cfg(test)]
mod coverage;

/// Runs `check` with `code` as the chosen language, in a process of its own: the choice is the whole
/// program's, and other tests read it. `test` is the calling test's own path.
#[cfg(test)]
pub(in crate::app) fn in_language(code: &str, test: &str, check: impl FnOnce()) {
    const CHILD: &str = "BFE_TEST_TEXT_LANGUAGE";
    if std::env::var(CHILD).is_ok_and(|asked| asked == code) {
        language::preview(language::available().find(|lang| lang.code() == code).unwrap());
        return check();
    }
    if std::env::var_os(CHILD).is_some() { return; }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test.split_once("::").unwrap().1, "--exact", "--test-threads=1"]).env(CHILD, code).output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && said.contains("1 passed"), "{code}: {said}{}", String::from_utf8_lossy(&output.stderr));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_at_rest_makes_its_texts_once_in_each_language() {
        in_german(|| {
            let made = std::cell::Cell::new(0);
            let ask = |place| kept(place, "SPACE", |text| { made.set(made.get() + 1); told(text) });
            assert_eq!((ask("one"), ask("one"), made.get()), ("WELTRAUM".into(), "WELTRAUM".into(), 1));
            ask("two");
            assert_eq!(made.get(), 2);
            language::preview(language::ALL[0]);
            assert_eq!((ask("one").as_str(), made.get()), ("SPACE", 3));
        });
    }

    /// The names of the 2005 tables' seats, weapons, items and vehicles as they stand there, line breaks and all.
    #[test]
    fn hud_names_are_found_however_the_tables_write_them() {
        for lang in language::available().filter(|lang| lang.code() != "en") {
            for (written, key) in [
                ("Pilot\r\n", "Pilot"), ("Blaster Cannon\r\n", "Blaster Cannon"), ("Alliance AAC-1 ", "Alliance AAC-1"),
                ("Concussion Missile \r\n", "Concussion Missile"),
            ] {
                assert!(lang.lookup(key).is_some(), "{} {key}", lang.code());
                assert_eq!(lang.lookup(written), lang.lookup(key), "{} {key}", lang.code());
            }
        }
    }

    /// Lists every seat, weapon, item, unit and vehicle name of prepared data that a catalogue lacks.
    /// `BFE_CONTENT_DIR` is the 2004 root or the 2005 one.
    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn every_hud_name_of_prepared_data_is_in_each_catalogue() {
        use std::collections::BTreeMap;
        fn strings(value: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
            match value {
                serde_json::Value::String(text) if text.len() < 90 => { out.insert(text.clone()); }
                serde_json::Value::Array(all) => all.iter().for_each(|v| strings(v, out)),
                serde_json::Value::Object(all) => all.iter().for_each(|(key, v)| { out.insert(key.clone()); strings(v, out); }),
                _ => {}
            }
        }
        fn shown_names(value: &serde_json::Value, out: &mut BTreeMap<String, String>) {
            match value {
                serde_json::Value::Array(all) => all.iter().for_each(|v| shown_names(v, out)),
                serde_json::Value::Object(all) => all.iter().for_each(|(key, v)| match v.as_str().filter(|_| key == "displayName") {
                    Some(name) => { out.insert(name.to_owned(), key.clone()); }
                    None => shown_names(v, out),
                }),
                _ => {}
            }
        }
        let root = PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").unwrap());
        let read = |path: &Path| std::fs::read(path).ok().and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok());
        let mut files = Vec::new();
        for group in ["sides", "maps"] {
            for folder in std::fs::read_dir(root.join(group)).unwrap().flatten() {
                files.extend(["units.json", "vehicles.json", "props.json"].iter().filter_map(|file| read(&folder.path().join(file))));
            }
        }
        let mut names = BTreeMap::new();
        if let Ok(tables) = Catalog::open_languages(&root, "english") {
            let mut ids = std::collections::BTreeSet::new();
            files.iter().for_each(|value| strings(value, &mut ids));
            let keys = ids.iter().filter(|id| id.starts_with("common.vehiclepositions.")).cloned()
                .chain(ids.iter().filter(|id| id.contains('_')).flat_map(|id| {
                    [format!("entity.{}", id.replacen('_', ".", 1)), format!("weapons.{}", id.replacen('_', ".", 2))]
                }));
            for key in keys {
                // A name only another language's table has is not English.
                if let Some(name) = tables.preferred(&key) { names.insert(name.to_owned(), key); }
            }
        } else {
            files.iter().for_each(|value| shown_names(value, &mut names));
            let common = read(&root.join("common/common.json")).unwrap();
            for (key, name) in common["strings"].as_object().unwrap() {
                if let Some(name) = name.as_str().filter(|_| key.starts_with("common.vehiclepositions.")) { names.insert(name.to_owned(), key.clone()); }
            }
        }
        // A note of the game's makers on a class no battle places, and the identifiers of classes without a name.
        names.retain(|name, _| name.chars().any(char::is_alphabetic) && !name.contains("THIS IS A BUG") && !name.contains('_'));
        assert!(names.len() > 50, "{} names", names.len());
        let missing: Vec<_> = language::available().filter(|lang| lang.code() != "en").flat_map(|lang| {
            names.iter().filter(move |(name, _)| lang.lookup(name).is_none()).map(move |(name, key)| format!("{}: {name:?} ({key})", lang.code()))
        }).collect();
        assert!(missing.is_empty(), "{} of {} names stay English:\n{}", missing.len(), names.len(), missing.join("\n"));
    }

    /// "Rebels" are many and "the Empire" is one: no verb after a team's name may have to agree with it.
    #[test]
    fn a_post_line_suits_every_teams_name() {
        for lang in language::available().filter(|lang| ["de", "fr", "es", "it", "pt", "pl", "ru", "uk"].contains(&lang.code())) {
            for key in ["{team} captured the {post}", "{team} lost the {post}"] {
                let line = lang.lookup(key).unwrap();
                assert!(line.strip_prefix("{team}").is_some_and(|rest| rest.trim_start().starts_with(':')), "{}: {line}", lang.code());
            }
        }
    }

    #[test]
    fn the_flag_carriers_instruction_is_translated_in_both_catalogues() {
        for raw in [include_str!("catalogue-de.json"), include_str!("catalogue-fr.json")] {
            let map: Dictionary = serde_json::from_str(raw).unwrap();
            for key in [bfe_battle_ui::battle2::FLAG_GOAL, bfe_battle_ui::battle2::FLAG_GOAL_SPACE] {
                assert!(map.get(key).is_some_and(|v| !v.is_empty()), "missing translation for {key}");
            }
        }
    }

    #[test]
    fn every_gameplay_rule_is_translated_in_both_catalogues() {
        for raw in [include_str!("catalogue-de.json"), include_str!("catalogue-fr.json")] {
            let map: Dictionary = serde_json::from_str(raw).unwrap();
            let rules = Rule::ALL.into_iter().flat_map(|rule| [rule.label().to_string(), rule.label().to_uppercase(), rule.help().to_string()]);
            for key in rules.chain(["SERVER RULES", "On", "Off", "(host)"].map(String::from)) {
                assert!(map.get(&key).is_some_and(|text| *text != key), "{key}");
            }
        }
        assert_eq!(gameplay_rules([(Rule::ControllerAimAssist, true)]), "Controller Aim Assist: On");
        assert_eq!(gameplay_rules([]), "");
    }

    #[test]
    fn both_catalogues_cover_sound_completion_and_the_playable_handoff() {
        for index in [0, 1] {
            for text in [
                "ADD ENHANCED SOUND",
                "FINISH ENHANCED SOUND",
                "Enhanced Sound on",
                "Enhanced Sound pending",
                "Classic Sound only",
                "COMPRESSING TEXTURES",
                super::super::first_run::READY_DETAIL,
            ] {
                assert_ne!(translated(index, text), text, "missing translation for {text}");
            }
        }
    }

    #[test]
    fn keypad_enter_must_not_look_like_return() {
        let de = language::ALL[2];
        assert_ne!(binding_keys_in(de, "RETURN"), binding_keys_in(de, "KP_ENTER"));
        assert!(binding_keys_in(de, "KP_ENTER").contains("EINGABE"));
    }

    #[test]
    fn keys_carry_the_names_of_the_players_keyboard() {
        let german = language::ALL[2];
        assert_eq!(german.code(), "de");
        assert_eq!(binding_keys_in(german, "SPACE, W, PAGEUP, MOUSE BUTTON 1"), "LEERTASTE, W, BILD AUF, LINKE MAUSTASTE");
        assert_eq!(translated_for(german, "SPACE"), "WELTRAUM");
        assert_eq!(binding_keys_in(german, "LEFT ALT, RIGHT SHIFT"), "ALT LINKS, UMSCHALT RECHTS");
        // A word with two meanings has two entries; one with a single meaning needs no second.
        assert_eq!((meaning(german, "STEP", "Next"), translated_for(german, "Next")), ("Danach".into(), "Weiter"));
        assert_eq!(meaning(german, "SPEAKER", "ALL IN TURN"), translated_for(german, "ALL IN TURN"));
        assert_eq!(meaning(language::ALL[0], "STEP", "Next"), "Next");
    }

    /// "SPACE" alone is a battle among the stars: no control may show that word for its key.
    #[test]
    fn a_key_is_never_named_after_the_battles_in_space() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        use bfe_interface::{default_flight_bindings, hotkeys::{hotkey_rows_for, tabs_for, ControlContext}, player_bindings};
        let settings = bfe_interface::Settings::new();
        for lang in language::ALL.iter().copied().filter(|lang| lang.code() != "en" && lang.complete()) {
            let [key, battle] = ["KEY: SPACE", "SPACE"].map(|text| lang.lookup(text).unwrap());
            if key == battle { continue; }
            let mut with_space = Vec::new();
            for game in [Swbf1, Swbf2] {
                for tab in tabs_for(game) {
                    let bindings = match ControlContext::from_tab(tab.id) {
                        Some(ControlContext::Starfighter) if game == Swbf1 => default_flight_bindings(),
                        Some(context) if game == Swbf2 => context.bindings(&settings),
                        _ => player_bindings(None),
                    };
                    for row in hotkey_rows_for(game, tab.id, &bindings, &Default::default()) {
                        for (plain, shown) in row.keys.split(", ").zip(binding_keys_in(lang, &row.keys).split(", ")) {
                            if !plain.contains("SPACE") { continue; }
                            let right = if plain == "SPACE" { shown == key } else { shown != plain && !shown.contains(battle) };
                            assert!(right, "{} {game:?} {}: {shown}", lang.code(), row.label);
                            with_space.push(row.label.clone());
                        }
                    }
                }
            }
            for label in ["BRAKE:", "JUMP:", "DIVE:", "JETPACK:"] {
                assert!(with_space.iter().any(|row| row == label), "{label} {with_space:?}");
            }
            // What the prompts of both games name their key with.
            for name in [bfe_interface::key_name("Space"), bfe_interface::hotkeys::swbf2_key_caption("Space", |_| None)] {
                assert_eq!(binding_keys_in(lang, &name), key);
            }
        }
    }

    /// Whoever names a key for a page or a prompt does it with the language's own names.
    #[test]
    fn every_key_shown_goes_through_the_names_of_the_keyboard() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for (file, places) in [("app/battle/screens.rs", 2), ("app/control_strings.rs", 1), ("online/hud.rs", 2)] {
            let text = std::fs::read_to_string(source.join(file)).unwrap();
            assert_eq!(text.matches("binding_keys(").count(), places, "{file}");
        }
        fn namers(dir: &std::path::Path, out: &mut Vec<String>) {
            for path in std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() { namers(&path, out); continue; }
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let asks = ["interface::key_name(", "swbf2_key_caption(", "keys_text("].iter().any(|call| text.contains(call));
                if asks { out.push(path.file_name().unwrap().to_string_lossy().into_owned()); }
            }
        }
        let mut found = Vec::new();
        namers(&source, &mut found);
        found.sort();
        // battle.rs hands its key to the HUD, which names it; control_capture.rs asks in a test.
        assert_eq!(found, ["battle.rs", "control_capture.rs", "control_strings.rs", "hud.rs", "screens.rs", "text_language.rs"]);
    }

    /// What both games and their menus call their maps, planets, modes and eras, in the case of
    /// every page that shows them.
    #[test]
    fn every_map_planet_mode_and_era_has_its_name_in_each_language() {
        use bfe_family::{swbf1, swbf2};
        let old = ["bes1", "bes2", "end1", "geo1", "hot1", "kam1", "kas1", "kas2", "nab1", "nab2", "rhn1", "rhn2", "tat1", "tat2", "tat3", "yav1", "yav2"];
        let new = ["cor1", "dag1", "dea1", "end1", "fel1", "geo1", "hot1", "kam1", "kas2", "mus1", "myg1", "nab2", "pol1", "spa1", "spa2",
            "spa3", "spa4", "spa6", "spa7", "spa8", "spa9", "tan1", "tat2", "tat3", "uta1", "yav1"];
        let modes = ["con", "ctf", "1flag", "eli", "hunt", "xl", "c", "obj", "siege", "uber", "ord66", "dm", "tdm", "bf1", "holo", "space",
            "hctf", "lms", "race", "koh", "surv", "rpg", "wav", "ctrl"];
        let mut names: Vec<String> = old.iter().map(|map| swbf1::map_title(map).unwrap())
            .chain(new.iter().map(|map| swbf2::map_title(map).unwrap()))
            .chain(modes.iter().map(|mode| swbf2::mode_name(mode).unwrap())).map(str::to_owned).collect();
        names.extend(old.iter().map(|map| bfe_shell::loading::planet_name(map, &Default::default(), None)));
        for era in ["cw", "gcw"] {
            names.push(bfe_shell::screens::host::era_name(era).into_owned());
            names.push(bfe_desktop::presence::activity::era_name(era).unwrap().to_owned());
        }
        for lang in language::ALL.iter().copied().filter(|lang| lang.code() != "en" && lang.complete()) {
            for name in &names {
                for shown in [name.clone(), name.to_uppercase()] {
                    assert!(lang.lookup(&shown).is_some(), "{} shows {shown:?} in English", lang.name());
                }
            }
            if ["ko", "ja", "zh-Hans", "zh-Hant", "ru", "uk"].contains(&lang.code()) {
                for planet in ["CORUSCANT", "DAGOBAH", "FELUCIA", "HOTH"] { assert_ne!(translated_for(lang, planet), planet, "{}", lang.code()); }
            }
        }
    }

    #[test]
    fn labels_of_the_2005_look_are_sentences_and_english_keeps_its_titles() {
        assert_eq!(label_in(language::ALL[0], "EXIT GAME", false), "Exit Game");
        for (code, text, shown) in [("fr", "RETOUR AU MENU", "Retour au menu"), ("pt", "GERENCIAMENTO DE PERFIS", "Gerenciamento de perfis"), ("pt", "CAB", "CAB")] {
            let lang = language::ALL.iter().copied().find(|lang| lang.code() == code).unwrap();
            if lang.complete() { assert_eq!(label_in(lang, text, false), shown); }
            assert_eq!(label_in(lang, text, true), text);
        }
    }

    #[test]
    fn the_foot_camera_row_and_its_help_are_translated_in_both_catalogues() {
        let mut settings = bfe_interface::Settings::new();
        for look in ["enhanced", "classic"] {
            settings.set("footCamera", look);
            let help = bfe_interface::option_note("footCamera", &settings, &HashMap::new(), true, None);
            assert!(help.contains("2004 ONLY"), "{help}");
            for (index, text) in [0, 1].into_iter().flat_map(|index| [(index, help.as_str()), (index, "ON-FOOT CAMERA")]) {
                assert_ne!(translated(index, text), text, "missing translation for {text}");
            }
        }
    }

    #[test]
    fn kill_feed_and_chat_duration_captions_are_translated_in_both_catalogues() {
        for raw in [include_str!("catalogue-de.json"), include_str!("catalogue-fr.json")] {
            let map: Dictionary = serde_json::from_str(raw).unwrap();
            for key in [
                "ALL",
                "KILL FEED",
                "MY KILLS AND DEATHS",
                "CHAT DURATION",
                "STANDARD",
                "30 SECONDS",
                "HOW LONG PLAYER CHAT STAYS WITH CHAT CLOSED. KILLS, NOTICES AND SERVER MESSAGES KEEP THEIR TIME",
                "SHOWS ALL KILL MESSAGES OR ONLY YOUR OWN KILLS AND DEATHS. CHAT AND OBJECTIVES ALWAYS SHOW",
            ] {
                assert!(map.get(key).is_some_and(|v| !v.is_empty()), "missing translation for {key}");
            }
        }
    }

    #[test]
    fn the_close_question_while_hosting_is_translated_with_each_answer_in_its_place() {
        use bfe_desktop::host::{CloseChoice, ClosePrompt};
        let prompt = ClosePrompt::new();
        for (index, message, buttons) in [
            (
                0,
                "Les autres joueurs peuvent continuer à jouer sur le serveur après la fermeture du jeu.",
                ["Garder le serveur actif", "Arrêter et quitter", "Annuler"],
            ),
            (
                1,
                "Andere Spieler können auf dem Server weiterspielen, nachdem du das Spiel geschlossen hast.",
                ["Server aktiv lassen", "Stoppen und beenden", "Abbrechen"],
            ),
        ] {
            assert_eq!(translated(index, prompt.message), message);
            assert_eq!(prompt.buttons.map(|label| translated(index, label)), buttons);
            // A text with no entry stays in English.
            assert_eq!(translated(index, "No such caption"), "No such caption");
        }
        // The answers are chosen by place, whatever their labels say.
        assert_eq!(
            [0, 1, 2].map(|place| prompt.choice_for_index(place)),
            [CloseChoice::KeepRunning, CloseChoice::StopAndQuit, CloseChoice::Cancel]
        );
    }

    #[test]
    fn the_german_auto_assign_label_fits_the_team_plate() {
        use bfe_shell::page::{SpawnFacts, SpawnLayout};
        let font = fontdue::Font::from_bytes(include_bytes!("../../assets/fonts/saira-800-normal.ttf") as &[u8], Default::default()).unwrap();
        let label = language::available().find(|l| l.code() == "de").unwrap().lookup("TEAMS: AUTO ASSIGN").unwrap();
        // BattleTeamPlate in battle-widgets.slint uses 0.22 em tracking and 1.2 vw padding.
        let ems: f64 = label.chars().map(|c| f64::from(font.metrics(c, 100.).advance_width) / 100. + 0.22).sum();
        for [w, h] in [[640., 480.], [800., 600.], [1024., 768.], [1280., 720.], [1920., 1080.]] {
            for look in 0..3 {
                let layout = SpawnLayout::new(w, h, SpawnFacts { look, switchable: false, ..Default::default() });
                let m = layout.metrics;
                let drawn = ems * m.team_state_font();
                let room = layout.teams[0][2] - layout.teams[0][0] - 2. * (m.border + 1.2 * m.vw);
                assert!(drawn <= room, "{label}: {drawn} in {room} at {w}x{h}");
            }
        }
    }

    #[test]
    fn the_close_answers_fit_the_panel_and_take_about_the_room_of_the_english_ones() {
        let face = |bytes: &[u8]| fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
        let bold = face(include_bytes!("../../assets/fonts/saira-700.ttf"));
        let heavy = face(include_bytes!("../../assets/fonts/saira-800-normal.ttf"));
        let english = bfe_desktop::host::ClosePrompt::new().buttons;
        for [width, height] in [[1024., 768.], [1280., 720.], [1920., 1080.], [2560., 1440.]] {
            let (vw, vh): (f64, f64) = (width / 100., height / 100.);
            // PopupBox (dialog.slint) inside its side padding, and its small buttons (theme.slint).
            let inner = (48. * vw).clamp(480., 700.) - 6. * vw;
            for (look, face, tracking) in [("eternal", &bold, 0.2), ("bf1", &bold, 0.16), ("bf2", &heavy, 0.02)] {
                let bf2 = look == "bf2";
                let size = if bf2 { (1.9 * vh).clamp(14., 19.) } else { (1.7 * vh).clamp(13., 18.) };
                let button = |lang: usize, label: &str| {
                    let text = label_in(language::ALL[lang], label, !bf2);
                    let ems: f64 = text
                        .chars()
                        .map(|c| {
                            assert_ne!(face.lookup_glyph_index(c), 0, "{text}: the font has no {c}");
                            f64::from(face.metrics(c, 100.).advance_width) / 100. + tracking
                        })
                        .sum();
                    ((ems + 2.8) * size).max((11. * vw).clamp(120., 200.))
                };
                let row = |lang: usize, labels: [&str; 3]| labels.map(|label| button(lang, label)).iter().sum::<f64>();
                for index in [0, 1] {
                    let labels = english.map(|label| translated(index, label));
                    for label in labels {
                        let drawn = button(index + 1, label);
                        assert!(drawn <= inner, "{label}: {drawn} in {inner} ({look}, {width}x{height})");
                    }
                    let (drawn, room) = (row(index + 1, labels), row(0, english));
                    assert!(drawn <= room * 1.03, "{labels:?}: {drawn}, English {room} ({look}, {width}x{height})");
                }
            }
        }
    }
}
