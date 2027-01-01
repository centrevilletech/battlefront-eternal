//! Controls labels from the 2005 game's prepared common pack.
use bfe_family::GameFamily;
use bfe_interface::{hotkeys::{swbf2_control_label_keys, swbf2_key_labels}, options::options_for};
use serde::Deserialize;
use std::{collections::HashMap, fs::File, io::BufReader, path::Path};

#[derive(Deserialize)]
struct CommonText {
    family: GameFamily,
    strings: HashMap<String, String>,
}

fn read_common(path: &Path) -> Option<CommonText> {
    let file = File::open(path).ok()?;
    let common: CommonText = serde_json::from_reader(BufReader::new(file)).ok()?;
    (common.family == GameFamily::Swbf2).then_some(common)
}

pub(super) fn load(content_dir: &Path) -> HashMap<String, String> {
    // A caller can supply the shared content root (with swbf2/.content or swbf2/)
    // or an individual prepared game folder.
    use bfe_render::hud_model2::{catalog::Catalog, language};
    let (root, pack) = match [content_dir.join("swbf2/.content"), content_dir.join("swbf2"), content_dir.to_owned()]
        .into_iter().find_map(|dir| read_common(&dir.join("common/common.json")).map(|pack| (dir, pack))) {
        Some(found) => found,
        None => return HashMap::new(),
    };
    let localized = if language::active().code() == "de" {
        Catalog::open_languages(&root, "de").ok()
    } else if language::active().code() == "fr" {
        Catalog::open_languages(&root, "fr").ok()
    } else { None };
    // Another language than the tables' has its words in the catalogue, by our own English.
    let english = language::active().code() == "en";
    let lookup = |key: &str| localized.as_ref().and_then(|table| table.preferred(key))
        .or_else(|| pack.strings.get(&bfe_content::odf::fnv(key)).filter(|_| english).map(String::as_str))
        .map(str::trim).map(str::to_owned);
    let page_keys = [
        "ifs.GameOpt.pc_optionstitle", "ifs.GameOpt.pc_configbindings",
        "common.back", "common.reset",
    ];
    let tuning_keys = options_for("controls").into_iter().flat_map(|opt| {
        opt.label_key.into_iter().chain(opt.toggle_label_keys.into_iter().flatten())
    });
    let rows = swbf2_control_label_keys().chain(page_keys).chain(tuning_keys).filter_map(|key| {
        let text = lookup(key)?;
        Some((key.to_owned(), text))
    });
    rows.chain(swbf2_key_labels().filter_map(|(code, key)| {
        let text = lookup(&key)?;
        Some((code.to_owned(), text))
    })).collect()
}

pub(super) fn takeoff_caption<'a>(
    family: GameFamily,
    settings: &bfe_interface::Settings,
    localized: impl FnOnce(&str) -> Option<&'a str>,
) -> String {
    let flight = match family {
        GameFamily::Swbf1 => bfe_interface::flight_bindings(settings.get_bindings_ref("flightBindings")),
        GameFamily::Swbf2 => bfe_interface::hotkeys::ControlContext::Starfighter.bindings(settings),
    };
    let code = flight.get("takeoff").and_then(|codes| codes.first()).map_or("", String::as_str);
    takeoff_hint(family, code, localized)
}

/// The take-off caption to show: the game pad's button while the pad is in use (`pad`), else the
/// player's key. A settings change keeps the pad's.
pub(super) fn flight_caption<'a>(
    pad: Option<&'static str>,
    family: GameFamily,
    settings: &bfe_interface::Settings,
    localized: impl FnOnce(&str) -> Option<&'a str>,
) -> String {
    pad.map_or_else(|| takeoff_caption(family, settings, localized), str::to_owned)
}

fn takeoff_hint<'a>(family: GameFamily, code: &str, localized: impl FnOnce(&str) -> Option<&'a str>) -> String {
    super::text_language::binding_keys(&match family {
        GameFamily::Swbf1 => bfe_interface::key_name(code),
        GameFamily::Swbf2 => bfe_interface::hotkeys::swbf2_key_caption(code, localized),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeoff_hint_uses_the_active_games_key_captions() {
        let text = HashMap::<_, String>::from([
            (bfe_content::odf::fnv("ifs.controls.numpad0"), "test keypad".into()),
            (bfe_content::odf::fnv("ifs.controls.lalt"), "test left".into()),
        ]);
        let label = |key: &str| text.get(&bfe_content::odf::fnv(key)).map(String::as_str);
        assert_eq!(takeoff_hint(GameFamily::Swbf1, "Numpad0", label), "KP_INSERT");
        assert_eq!(takeoff_hint(GameFamily::Swbf2, "Numpad0", label), "TEST KEYPAD");
        assert_eq!(takeoff_hint(GameFamily::Swbf2, "AltLeft", label), "TEST LEFT");
        assert_eq!(takeoff_hint(GameFamily::Swbf2, "AltRight", |_| None), format!("RIGHT {}", bfe_interface::key_name("AltRight")));
        assert_eq!(takeoff_hint(GameFamily::Swbf2, "", label), "");
    }

    #[test]
    fn a_settings_change_keeps_the_pads_take_off_button_until_the_keyboard_is_back() {
        let mut settings = bfe_interface::Settings::new();
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let key = takeoff_caption(family, &settings, |_| None);
            assert_ne!(key, "PAD A");
            for on in [false, true] {
                settings.set("gameplayTips", on);
                assert_eq!(flight_caption(Some("PAD A"), family, &settings, |_| None), "PAD A");
                assert_eq!(flight_caption(None, family, &settings, |_| None), key);
            }
        }
    }

    #[test]
    fn only_the_2005_common_pack_supplies_its_labels() {
        let root = std::env::temp_dir().join(format!("bfe-control-text-{}", std::process::id()));
        let game = root.join("swbf2");
        let key = "ifs.controls.lightsaberblock";
        let hash = bfe_content::odf::fnv(key);
        let plus = bfe_content::odf::fnv("ifs.controls.add");
        for (dir, family, label) in [(&root, "swbf1", "other"), (&game, "swbf2", "test")] {
            std::fs::create_dir_all(dir.join("common")).unwrap();
            let pack = serde_json::json!({"family":family,"strings":{(&hash):label, (&plus):"test plus", "01234567":"unused"}});
            std::fs::write(dir.join("common/common.json"), pack.to_string()).unwrap();
        }
        let expected = HashMap::from([(key.to_string(), "test".to_string()), ("NumpadAdd".into(), "test plus".into())]);
        assert_eq!(load(&root), expected);
        assert_eq!(load(&game), expected);
        let dotted = root.join("swbf2").join(".content");
        std::fs::create_dir_all(dotted.join("common")).unwrap();
        let dotted_pack = serde_json::json!({"family":"swbf2","strings":{(&hash):"dotted", (&plus):"dotted plus"}});
        std::fs::write(dotted.join("common/common.json"), dotted_pack.to_string()).unwrap();
        let expected_dotted = HashMap::from([(key.to_string(), "dotted".to_string()), ("NumpadAdd".into(), "dotted plus".to_string())]);
        assert_eq!(load(&root), expected_dotted);
        std::fs::remove_dir_all(&game).unwrap();
        assert!(load(&root).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_fallback_english_table_does_not_name_the_german_space_bar() {
        crate::app::text_language::in_german(|| {
            let root = std::env::temp_dir().join(format!("control-fallback-{}", std::process::id()));
            let folder = root.join("common/hud");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(root.join("common/common.json"), r#"{"family":"swbf2","strings":{}}"#).unwrap();
            std::fs::write(folder.join("presentation.json"), r#"{"languages":{"english":"en.json"}}"#).unwrap();
            let hash = bfe_content::odf::fnv("ifs.controls.space");
            std::fs::write(folder.join("en.json"), serde_json::json!({(&hash):"SPACEBAR"}).to_string()).unwrap();
            let labels = load(&root);
            std::fs::remove_dir_all(&root).unwrap();
            assert!(!labels.contains_key("Space"), "{labels:?}");
        });
    }
}
