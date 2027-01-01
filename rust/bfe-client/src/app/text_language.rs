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

/// A key's name as German keyboards print it.
fn german_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "SPACE" => "LEERTASTE",
        "UP" => "PFEIL HOCH",
        "DOWN" => "PFEIL RUNTER",
        "LEFT" => "PFEIL LINKS",
        "RIGHT" => "PFEIL RECHTS",
        "MOUSE" => "MAUS",
        "MOUSE X AXIS" => "MAUS-X-ACHSE",
        "MOUSE Y AXIS" => "MAUS-Y-ACHSE",
        "ENTER" | "RETURN" => "EINGABE",
        "KP_ENTER" => "NUM EINGABE",
        "SHIFT" => "UMSCHALT",
        "CONTROL" => "STRG",
        "BACKSPACE" => "RÜCKTASTE",
        "INSERT" => "EINFG",
        "DELETE" => "ENTF",
        "HOME" => "POS1",
        "END" => "ENDE",
        "PAGEUP" | "PAGE UP" => "BILD AUF",
        "PAGEDOWN" | "PAGE DOWN" => "BILD AB",
        _ => return None,
    })
}

pub(super) fn binding_keys(keys: &str) -> String {
    if bfe_render::hud_model2::language::active().code() == "de" { return keys.split(", ").map(|key| german_key(key).unwrap_or_else(|| if key.len() == 1 { key } else { caption(key) })).collect::<Vec<_>>().join(", "); }
    if bfe_render::hud_model2::language::active().code() != "fr" { return keys.to_owned(); }
    keys.split(", ").map(|key| match key {
        "UP" => "FLÈCHE HAUT",
        "DOWN" => "FLÈCHE BAS",
        "LEFT" => "FLÈCHE GAUCHE",
        "RIGHT" => "FLÈCHE DROITE",
        "MOUSE" => "SOURIS",
        "SPACE" => "ESPACE",
        "MOUSE BUTTON 1" => "BOUTON GAUCHE",
        "MOUSE BUTTON 2" => "BOUTON DROIT",
        "MOUSE BUTTON 3" => "BOUTON CENTRAL",
        "MOUSE BUTTON 4" => "BOUTON 4 DE LA SOURIS",
        "MOUSE BUTTON 5" => "BOUTON 5 DE LA SOURIS",
        "MOUSE WHEEL UP" => "MOLETTE VERS LE HAUT",
        "MOUSE WHEEL DOWN" => "MOLETTE VERS LE BAS",
        "MOUSE X AXIS" => "AXE HORIZONTAL DE LA SOURIS",
        "MOUSE Y AXIS" => "AXE VERTICAL DE LA SOURIS",
        "ENTER" => "ENTRÉE",
        "ESC" => "ÉCHAP",
        "SHIFT" => "MAJ",
        "END" => "FIN",
        "DELETE" => "SUPPR",
        "PAGEUP" => "PAGE PRÉCÉDENTE",
        "PAGEDOWN" => "PAGE SUIVANTE",
        "RETURN" | "KP_ENTER" => "ENTRÉE",
        "CONTROL" => "CTRL",
        "BACKSPACE" => "RETOUR ARRIÈRE",
        "INSERT" => "INSER",
        "HOME" => "DÉBUT",
        "PAGE UP" => "PAGE PRÉCÉDENTE",
        "PAGE DOWN" => "PAGE SUIVANTE",
        other if other.len() == 1 => other,
        other => caption(other),
    }).collect::<Vec<_>>().join(", ")
}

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
    fn german_keys_carry_their_german_names() {
        assert_eq!(german_key("CONTROL"), Some("STRG"));
        assert_eq!(german_key("PAGE UP"), Some("BILD AUF"));
        assert_eq!(german_key("LEFT"), Some("PFEIL LINKS"));
        assert_eq!(german_key("W"), None, "a letter is its own name");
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

    // The Host page is left out: most of its own help has no translation yet.
    #[test]
    fn every_battle_setting_help_line_is_translated_in_both_catalogues() {
        use bfe_shell::screens::match_pages::{Page, CONTROLS};
        for raw in [include_str!("catalogue-de.json"), include_str!("catalogue-fr.json")] {
            let map: Dictionary = serde_json::from_str(raw).unwrap();
            for control in CONTROLS.iter().filter(|control| control.page != Page::Host) {
                assert!(map.get(control.help).is_some_and(|v| !v.is_empty()), "missing translation for {}", control.help);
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
                    let text = bfe_ui::format_label(label, !bf2);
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
