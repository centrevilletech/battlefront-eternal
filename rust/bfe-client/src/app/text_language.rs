use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use bfe_online::gameplay_rules::Rule;
use bfe_render::hud_model2::{catalog::Catalog, language};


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

/// The code of the text language on screen, for letters that change case by language.
pub(crate) fn code() -> &'static str { language::active().code() }

#[cfg(test)]
fn translated(index: usize, text: &str) -> &str {
    translated_for(language::ALL[index + 1], text)
}

fn translated_for(lang: language::Language, text: &str) -> &str {
    if lang.code() == "en" { return text; }
    static TABLES: [OnceLock<Dictionary>; language::ALL.len()] = [const { OnceLock::new() }; language::ALL.len()];
    let original = text;
    // "EXIT TO FEDORA" and its questions: one entry for every system's name.
    let text = match text.strip_prefix("REALLY ") {
        Some(rest) if rest.starts_with("EXIT TO ") => "REALLY EXIT TO?",
        _ if text.starts_with("EXIT TO ") => if text.ends_with('?') { "EXIT TO?" } else { "EXIT TO" },
        _ => text,
    };
    lang.lookup(text).or_else(|| {
        let root = PREPARED.get()?;
        let table = TABLES[lang.index()].get_or_init(|| {
            Catalog::menu_translations(root, [lang.code()]).map(|[map]| map).unwrap_or_default()
        });
        table.get(text).map(String::as_str)
    }).unwrap_or(original)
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
        let plain = match key { "PAGEUP" => "PAGE UP", "PAGEDOWN" => "PAGE DOWN", "RETURN" | "KP_ENTER" => "ENTER", other => other };
        let name = |key: &str| lang.lookup(&format!("KEY: {key}")).map(str::to_owned);
        // The two of a pair: "LEFT ALT".
        let side = |start: &str, both: &str| {
            let key = name(plain.strip_prefix(start)?)?;
            Some(bfe_render::hud_model2::message::fill(lang.lookup(both)?, &[("key", &key)]))
        };
        name(plain).or_else(|| side("LEFT ", "LEFT {key}")).or_else(|| side("RIGHT ", "RIGHT {key}"))
            .unwrap_or_else(|| if key.len() == 1 { key } else { translated_for(lang, key) }.to_owned())
    }).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod coverage;

#[cfg(test)]
mod tests {
    use super::*;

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
                let button = |label: &str| {
                    let text = bfe_ui::format_label(label, !bf2, code());
                    let ems: f64 = text
                        .chars()
                        .map(|c| {
                            assert_ne!(face.lookup_glyph_index(c), 0, "{text}: the font has no {c}");
                            f64::from(face.metrics(c, 100.).advance_width) / 100. + tracking
                        })
                        .sum();
                    ((ems + 2.8) * size).max((11. * vw).clamp(120., 200.))
                };
                let row = |labels: [&str; 3]| labels.map(button).iter().sum::<f64>();
                for index in [0, 1] {
                    let labels = english.map(|label| translated(index, label));
                    for label in labels {
                        let drawn = button(label);
                        assert!(drawn <= inner, "{label}: {drawn} in {inner} ({look}, {width}x{height})");
                    }
                    let (drawn, room) = (row(labels), row(english));
                    assert!(drawn <= room * 1.03, "{labels:?}: {drawn}, English {room} ({look}, {width}x{height})");
                }
            }
        }
    }
}
