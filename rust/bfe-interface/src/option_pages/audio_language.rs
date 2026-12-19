use super::OptionsContext;
use crate::options::{audio_language_choices, OptionSpec};
use bfe_family::GameFamily;

pub(super) const HELP: &str = "Battlefront II is using its original voices.\nTo add German or French, install those voices\nand prepare Battlefront II again.\nChanges apply next battle.";

impl OptionsContext {
    /// Use the same list for the displayed value, input and page reset.
    pub(super) fn visible_option(&self, spec: &OptionSpec) -> Option<OptionSpec> {
        let mut spec = *spec;
        if spec.key == "audioLanguage" {
            let languages = match self.battle_family {
                Some(GameFamily::Swbf1) => return None,
                Some(GameFamily::Swbf2) => self.swbf2_voice_languages.unwrap_or_default(),
                None => self.swbf2_voice_languages?,
            };
            spec.choices = audio_language_choices(languages);
        }
        Some(spec)
    }

    pub(super) fn audio_language_note(&self) -> &'static str {
        match self.swbf2_voice_languages.unwrap_or_default() {
            [true, true] => "VOICE CHANGES APPLY NEXT BATTLE",
            [true, false] => "APPLIES NEXT BATTLE. RE-PREPARE WITH FRENCH VOICES TO ADD THEM",
            [false, true] => "APPLIES NEXT BATTLE. RE-PREPARE WITH GERMAN VOICES TO ADD THEM",
            [false, false] => "RE-PREPARE BATTLEFRONT II WITH GERMAN OR FRENCH VOICES TO ADD THEM",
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

    fn audio(family: Option<GameFamily>, languages: Option<[bool; 2]>) -> OptionsController {
        let context = OptionsContext {
            in_battle: family.is_some(),
            battle_family: family,
            swbf2_voice_languages: languages,
            ..Default::default()
        };
        let mut ctrl = OptionsController::new(Settings::new(), context);
        ctrl.open_page("audio");
        ctrl
    }

    fn language(ctrl: &OptionsController) -> Option<&OptionsItem> {
        let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else {
            panic!("missing audio options");
        };
        opts.items.iter().find(|item| item.id == "audioLanguage")
    }

    fn step(ctrl: &mut OptionsController, dir: i32) {
        ctrl.apply_event(MenuInputEvent::StepOption {
            key: "audioLanguage".into(),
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
                let mut ctrl = audio(family, Some(available));
                let row = language(&ctrl).unwrap();
                assert_eq!(row.value_text, "ORIGINAL");
                assert!(row.note.contains("NEXT BATTLE"));
                step(&mut ctrl, 1);
                assert_eq!(ctrl.settings.get_string("audioLanguage"), first);
                step(&mut ctrl, -1);
                assert_eq!(ctrl.settings.get_string("audioLanguage"), "");
                step(&mut ctrl, -1);
                assert_eq!(ctrl.settings.get_string("audioLanguage"), last);
                ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("audio".into())));
                assert_eq!(ctrl.settings.get_string("audioLanguage"), "");
            }
        }
    }

    #[test]
    fn audio_language_without_prepared_packs_explains_how_to_add_them() {
        let mut ctrl = audio(None, Some([false, false]));
        ctrl.settings.set("audioLanguage", "fr");
        ctrl.refresh_active_screen();
        let row = language(&ctrl).unwrap();
        assert_eq!(row.value_text, "ORIGINAL");
        assert!(row.note.contains("RE-PREPARE"));
        let action = row.action.clone().unwrap();
        step(&mut ctrl, 1);
        assert_eq!(ctrl.settings.get_string("audioLanguage"), "fr");
        ctrl.apply_event(MenuInputEvent::Action(action));
        assert!(ctrl.stack.top().unwrap().modal);
    }

    #[test]
    fn audio_language_is_hidden_and_preserved_in_battlefront_2004() {
        for mut ctrl in [
            audio(None, None),
            audio(Some(GameFamily::Swbf1), Some([true, true])),
        ] {
            assert!(language(&ctrl).is_none());
            ctrl.settings.set("audioLanguage", "fr");
            step(&mut ctrl, 1);
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("audio".into())));
            assert_eq!(ctrl.settings.get_string("audioLanguage"), "fr");
        }
    }

    #[test]
    fn audio_language_omits_original_from_saved_profiles() {
        let old = Settings::from_json_str(r#"{"complete":true,"values":{}}"#);
        let invalid = Settings::from_json_str(r#"{"complete":true,"values":{"audioLanguage":"unknown"}}"#);
        for settings in [old, invalid] {
            assert_eq!(settings.get_string("audioLanguage"), "");
            assert!(!settings.to_desktop_snapshot().values.contains_key("audioLanguage"));
        }
    }
}
