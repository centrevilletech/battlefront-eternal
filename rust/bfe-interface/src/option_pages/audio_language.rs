use super::OptionsContext;
use crate::options::{audio_language_choices, OptionSpec};
use bfe_family::GameFamily;

pub(super) fn help(key: &str) -> Option<&'static str> {
    match key {
        "audioLanguage2004" => Some(concat!(
            "From a localized copy of Battlefront (2004) you own,\n",
            "copy cw.lvl and gcw.lvl into _LVL_PC/Sound/fr\n",
            "for French, or use en, de, it or es.\n",
            "Prepare Battlefront again, then choose a voice\n",
            "language for the next battle.",
        )),
        "audioLanguage" => Some(concat!(
            "Battlefront II is using its original voices.\n",
            "To add German or French, install those voices\n",
            "and prepare Battlefront II again.\n",
            "Changes apply next battle.",
        )),
        _ => None,
    }
}

impl OptionsContext {
    /// Use the same list for the displayed value, input and page reset.
    pub(super) fn visible_option(&self, spec: &OptionSpec) -> Option<OptionSpec> {
        let mut spec = *spec;
        let prepared = match spec.key {
            "audioLanguage2004" => match self.battle_family {
                Some(GameFamily::Swbf2) => return None,
                Some(GameFamily::Swbf1) => self.swbf1_voice_languages.unwrap_or_default(),
                None => self.swbf1_voice_languages?,
            },
            "audioLanguage" => {
                let [de, fr] = match self.battle_family {
                    Some(GameFamily::Swbf1) => return None,
                    Some(GameFamily::Swbf2) => self.swbf2_voice_languages.unwrap_or_default(),
                    None => self.swbf2_voice_languages?,
                };
                [false, de, fr, false, false]
            }
            _ => return Some(spec),
        };
        spec.choices = audio_language_choices(prepared);
        Some(spec)
    }

    pub(super) fn audio_language_note(&self, key: &str) -> Option<&'static str> {
        match key {
            "audioLanguage2004" => Some(if self.swbf1_voice_languages.unwrap_or_default().contains(&true) {
                "VOICE CHANGES APPLY NEXT BATTLE"
            } else {
                "SELECT TO LEARN HOW TO ADD BATTLEFRONT (2004) VOICES"
            }),
            "audioLanguage" => Some(match self.swbf2_voice_languages.unwrap_or_default() {
                [true, true] => "VOICE CHANGES APPLY NEXT BATTLE",
                [true, false] => "APPLIES NEXT BATTLE. RE-PREPARE WITH FRENCH VOICES TO ADD THEM",
                [false, true] => "APPLIES NEXT BATTLE. RE-PREPARE WITH GERMAN VOICES TO ADD THEM",
                [false, false] => "RE-PREPARE BATTLEFRONT II WITH GERMAN OR FRENCH VOICES TO ADD THEM",
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::MenuInputEvent;
    use crate::option_pages::OptionsController;
    use crate::settings::Settings;
    use crate::widgets::{OptionsItem, Widget, WidgetAction};

    fn audio(family: Option<GameFamily>, first: Option<[bool; 5]>, second: Option<[bool; 2]>) -> OptionsController {
        let context = OptionsContext {
            in_battle: family.is_some(),
            battle_family: family,
            swbf1_voice_languages: first,
            swbf2_voice_languages: second,
            ..Default::default()
        };
        let mut ctrl = OptionsController::new(Settings::new(), context);
        ctrl.open_page("audio");
        ctrl
    }

    fn language<'a>(ctrl: &'a OptionsController, key: &str) -> Option<&'a OptionsItem> {
        let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else {
            panic!("missing audio options");
        };
        opts.items.iter().find(|item| item.id == key)
    }

    fn step(ctrl: &mut OptionsController, key: &str, dir: i32) {
        ctrl.apply_event(MenuInputEvent::StepOption {
            key: key.into(),
            dir,
        });
    }

    #[test]
    fn audio_language_cycles_only_prepared_voices_in_the_menu_and_pause() {
        for family in [None, Some(GameFamily::Swbf2)] {
            for (available, first, last) in [
                ([true, true], "de", "fr"),
                ([true, false], "de", "de"),
                ([false, true], "fr", "fr"),
            ] {
                let mut ctrl = audio(family, None, Some(available));
                let row = language(&ctrl, "audioLanguage").unwrap();
                assert_eq!(row.value_text, "ORIGINAL");
                assert!(row.note.contains("NEXT BATTLE"));
                step(&mut ctrl, "audioLanguage", 1);
                assert_eq!(ctrl.settings.get_string("audioLanguage"), first);
                step(&mut ctrl, "audioLanguage", -1);
                assert_eq!(ctrl.settings.get_string("audioLanguage"), "");
                step(&mut ctrl, "audioLanguage", -1);
                assert_eq!(ctrl.settings.get_string("audioLanguage"), last);
                ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("audio".into())));
                assert_eq!(ctrl.settings.get_string("audioLanguage"), "");
            }
        }
    }

    #[test]
    fn audio_language_without_prepared_packs_explains_how_to_add_them() {
        let mut ctrl = audio(None, None, Some([false, false]));
        ctrl.settings.set("audioLanguage", "fr");
        ctrl.refresh_active_screen();
        let row = language(&ctrl, "audioLanguage").unwrap();
        assert_eq!(row.value_text, "ORIGINAL");
        assert!(row.note.contains("RE-PREPARE"));
        let action = row.action.clone().unwrap();
        step(&mut ctrl, "audioLanguage", 1);
        assert_eq!(ctrl.settings.get_string("audioLanguage"), "fr");
        ctrl.apply_event(MenuInputEvent::Action(action));
        assert!(ctrl.stack.top().unwrap().modal);
    }

    #[test]
    fn audio_language_is_hidden_and_preserved_in_battlefront_2004() {
        for mut ctrl in [
            audio(None, None, None),
            audio(Some(GameFamily::Swbf1), Some([true; 5]), Some([true, true])),
        ] {
            assert!(language(&ctrl, "audioLanguage").is_none());
            ctrl.settings.set("audioLanguage", "fr");
            step(&mut ctrl, "audioLanguage", 1);
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("audio".into())));
            assert_eq!(ctrl.settings.get_string("audioLanguage"), "fr");
        }
    }

    #[test]
    fn audio_language_2004_cycles_every_pack_combination_and_preserves_other_game() {
        let key = "audioLanguage2004";
        for family in [None, Some(GameFamily::Swbf1)] {
            for mask in 1..32 {
                let ready = std::array::from_fn(|i| mask & (1 << i) != 0);
                let mut ctrl = audio(family, Some(ready), Some([true, true]));
                let row = language(&ctrl, key).unwrap();
                assert_eq!(row.value_text, "ORIGINAL");
                assert!(row.note.contains("NEXT BATTLE"));
                assert_eq!(language(&ctrl, "audioLanguage").is_some(), family.is_none());
                ctrl.settings.set("audioLanguage", "de");
                for (present, code) in ready.into_iter().zip(["en", "de", "fr", "it", "es"]) {
                    if present {
                        step(&mut ctrl, key, 1);
                        assert_eq!(ctrl.settings.get_string(key), code);
                    }
                }
                step(&mut ctrl, key, 1);
                assert_eq!(ctrl.settings.get_string(key), "");
                step(&mut ctrl, key, -1);
                assert_ne!(ctrl.settings.get_string(key), "");
                assert_eq!(ctrl.settings.get_string("audioLanguage"), "de");
                ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("audio".into())));
                assert_eq!(ctrl.settings.get_string(key), "");
                assert_eq!(ctrl.settings.get_string("audioLanguage"), if family.is_none() { "" } else { "de" });
            }
        }
    }

    #[test]
    fn audio_language_2004_missing_pack_shows_its_own_instructions() {
        let key = "audioLanguage2004";
        let mut ctrl = audio(None, Some([false; 5]), Some([true, true]));
        ctrl.settings.set(key, "it");
        ctrl.refresh_active_screen();
        let row = language(&ctrl, key).unwrap();
        assert_eq!(row.value_text, "ORIGINAL");
        let action = row.action.clone().unwrap();
        step(&mut ctrl, key, 1);
        assert_eq!(ctrl.settings.get_string(key), "it");
        ctrl.apply_event(MenuInputEvent::Action(action));
        let popup = ctrl.stack.top().unwrap();
        assert!(popup.modal);
        let Some(Widget::Text(message)) = popup.widget("message") else {
            panic!("missing help");
        };
        assert!(message.text.contains("Sound/fr"));
        assert!(message.text.contains("cw.lvl and gcw.lvl"));
    }

    #[test]
    fn audio_language_2004_preserved_when_hidden_or_using_a_different_installation() {
        let key = "audioLanguage2004";
        for mut ctrl in [
            audio(None, None, Some([true, true])),
            audio(Some(GameFamily::Swbf2), Some([true; 5]), Some([true, true])),
        ] {
            assert!(language(&ctrl, key).is_none());
            ctrl.settings.set(key, "es");
            step(&mut ctrl, key, 1);
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("audio".into())));
            assert_eq!(ctrl.settings.get_string(key), "es");
        }
        let mut ctrl = audio(None, Some([false, true, false, false, false]), None);
        ctrl.settings = Settings::from_json_str(r#"{"complete":true,"values":{"audioLanguage2004":"it","audioLanguage":"it"}}"#);
        ctrl.refresh_active_screen();
        assert_eq!(ctrl.settings.get_string(key), "it");
        assert_eq!(ctrl.settings.get_string("audioLanguage"), "");
        assert_eq!(language(&ctrl, key).unwrap().value_text, "ORIGINAL");
        step(&mut ctrl, key, 1);
        assert_eq!(ctrl.settings.get_string(key), "de");
    }

    #[test]
    fn audio_language_omits_original_from_saved_profiles() {
        let old = Settings::from_json_str(r#"{"complete":true,"values":{}}"#);
        let invalid = Settings::from_json_str(r#"{"complete":true,"values":{"audioLanguage":"unknown","audioLanguage2004":"unknown"}}"#);
        for settings in [old, invalid] {
            for key in ["audioLanguage2004", "audioLanguage"] {
                assert_eq!(settings.get_string(key), "");
                assert!(!settings.to_desktop_snapshot().values.contains_key(key));
            }
        }
    }
}
