use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use bfe_render::hud_model2::catalog::{self, Catalog};

type Dictionary = HashMap<String, String>;
static PREPARED: OnceLock<[Dictionary; 2]> = OnceLock::new();

pub(super) fn load_prepared(root: &Path) {
    if PREPARED.get().is_some() { return; }
    let Ok(tables) = Catalog::menu_translations(root, ["fr", "de"]) else { return };
    let _ = PREPARED.set(tables);
}

pub(crate) fn caption(text: &str) -> &str {
    static MENUS: OnceLock<[Dictionary; 2]> = OnceLock::new();
    let index = if catalog::french_text() { 0 } else if catalog::german_text() { 1 } else { return text };
    let menus = MENUS.get_or_init(|| [
        serde_json::from_str(include_str!("catalogue-fr.json")).expect("French menu dictionary"),
        serde_json::from_str(include_str!("catalogue-de.json")).expect("German menu dictionary"),
    ]);
    // "EXIT TO FEDORA" and its questions: one entry for every system's name.
    let text = match text.strip_prefix("REALLY ") {
        Some(rest) if rest.starts_with("EXIT TO ") => "REALLY EXIT TO?",
        _ if text.starts_with("EXIT TO ") => if text.ends_with('?') { "EXIT TO?" } else { "EXIT TO" },
        _ => text,
    };
    menus[index].get(text)
        .or_else(|| PREPARED.get().and_then(|tables| tables[index].get(text)))
        .map_or(text, String::as_str)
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
    if bfe_render::hud_model2::catalog::german_text() { return keys.split(", ").map(|key| german_key(key).unwrap_or_else(|| if key.len() == 1 { key } else { caption(key) })).collect::<Vec<_>>().join(", "); }
    if !bfe_render::hud_model2::catalog::french_text() { return keys.to_owned(); }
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
    fn german_keys_carry_their_german_names() {
        assert_eq!(german_key("CONTROL"), Some("STRG"));
        assert_eq!(german_key("PAGE UP"), Some("BILD AUF"));
        assert_eq!(german_key("LEFT"), Some("PFEIL LINKS"));
        assert_eq!(german_key("W"), None, "a letter is its own name");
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
    fn kill_feed_captions_are_translated_in_both_catalogues() {
        for raw in [include_str!("catalogue-de.json"), include_str!("catalogue-fr.json")] {
            let map: Dictionary = serde_json::from_str(raw).unwrap();
            for key in [
                "ALL",
                "KILL FEED",
                "MY KILLS AND DEATHS",
                "SHOWS ALL KILL MESSAGES OR ONLY YOUR OWN KILLS AND DEATHS. CHAT AND OBJECTIVES ALWAYS SHOW",
            ] {
                assert!(map.get(key).is_some_and(|v| !v.is_empty()), "missing translation for {key}");
            }
        }
    }
}
