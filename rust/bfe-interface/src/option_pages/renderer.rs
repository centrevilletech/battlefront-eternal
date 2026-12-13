//! Keep renderer selection reversible. Only a confirmed restart is forwarded
//! to the desktop host. Changing the preference by itself always stays in game.
use super::{
    confirm_popup, OptionKind, OptionsContext, OptionsController, OptionsItem, Settings,
    WidgetAction,
};
use crate::options::{active_renderer_id, renderer_choice};

/// Host request sent only from the front-end Video page.
pub const RESTART_RENDERER: &str = "restartRenderer";

fn pending(settings: &Settings, ctx: &OptionsContext) -> Option<&'static str> {
    if ctx.in_battle || !ctx.can_restart_renderer {
        return None;
    }
    let next = renderer_choice(&settings.get_string("renderer"));
    (next != renderer_choice(active_renderer_id())).then_some(next.label)
}

pub(super) fn restart_row(settings: &Settings, ctx: &OptionsContext) -> Option<OptionsItem> {
    let label = pending(settings, ctx)?;
    Some(OptionsItem {
        id: RESTART_RENDERER.into(),
        label: "APPLY RENDERER".into(),
        value_text: "RESTART GAME".into(),
        kind: OptionKind::Action,
        ratio: 0.,
        min: 0.,
        max: 1.,
        step: 1.,
        disabled: false,
        dim: false,
        hidden: false,
        note: format!("START THE GAME AGAIN WITH {label}"),
        action: Some(WidgetAction::Named(RESTART_RENDERER.into())),
    })
}

impl OptionsController {
    pub(super) fn renderer_action(&mut self, name: &str) -> bool {
        let page = self.stack.top().map(|s| s.id.as_str());
        if name == RESTART_RENDERER {
            if page == Some("options-video") {
                if let Some(label) = pending(&self.settings, &self.context) {
                    let mut question = confirm_popup(
                        &format!("RESTART THE GAME NOW\nWITH {label}?"),
                        &self.context.strings,
                    );
                    // Give this question its own identity. A resolution trial also
                    // uses the standard yes/no buttons, with a separate timeout.
                    question.id = RESTART_RENDERER.into();
                    question.modal = true;
                    self.stack.push(question);
                }
            }
            return true;
        }
        if name == "yes" && page == Some(RESTART_RENDERER) {
            self.stack.pop();
            if pending(&self.settings, &self.context).is_some() {
                self.last_named_action = Some(RESTART_RENDERER.into());
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{input::MenuInputEvent, widgets::Widget};

    fn video(in_battle: bool, can_restart_renderer: bool) -> OptionsController {
        let ctx = OptionsContext {
            in_battle,
            can_restart_renderer,
            ..Default::default()
        };
        let mut ctrl = OptionsController::new(Settings::new(), ctx);
        ctrl.open_page("video");
        ctrl.on_key_down("ArrowDown", false);
        ctrl
    }

    fn row(ctrl: &OptionsController, id: &str) -> Option<usize> {
        let Widget::Options(opts) = ctrl.stack.top()?.widget("rows")? else {
            return None;
        };
        opts.items.iter().position(|r| r.id == id)
    }

    #[test]
    fn occlusion_follows_the_renderer_and_survives_switching_back_to_gl() {
        for in_battle in [false, true] {
            let mut ctrl = video(in_battle, false);
            let key = "ambientOcclusion";
            assert_eq!(row(&ctrl, key), None);
            assert!(!ctrl.settings.to_desktop_snapshot().values.contains_key(key));
            ctrl.on_key_down("ArrowRight", false);
            let position = row(&ctrl, key).unwrap();
            assert_eq!(row(&ctrl, "shadows"), Some(position - 1));
            for _ in 1..position {
                ctrl.on_key_down("ArrowDown", false);
            }
            assert_eq!(ctrl.settings.get_string(key), "map");
            for choice in ["low", "high", "off", "map", "low"] {
                ctrl.on_key_down("ArrowRight", false);
                assert_eq!(ctrl.settings.get_string(key), choice);
                assert!(ctrl.display_trial.is_none());
            }
            for _ in 1..position {
                ctrl.on_key_down("ArrowUp", false);
            }
            ctrl.on_key_down("ArrowLeft", false);
            assert_eq!(row(&ctrl, key), None);
            let bytes = serde_json::to_string(&ctrl.settings.to_desktop_snapshot()).unwrap();
            assert_eq!(Settings::from_json_str(&bytes).get_string(key), "low");
        }
    }

    #[test]
    fn switching_back_removes_the_action_and_selection_alone_never_exits() {
        let mut ctrl = video(false, true);
        assert_eq!(row(&ctrl, RESTART_RENDERER), None);
        ctrl.on_key_down("ArrowRight", false);
        assert_eq!(row(&ctrl, RESTART_RENDERER), Some(2));
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(row(&ctrl, "vrHudScale"), Some(2));
            assert_eq!(row(&ctrl, RESTART_RENDERER), Some(3));
            ctrl.on_key_down("ArrowLeft", false);
        }
        ctrl.on_key_down("ArrowLeft", false);
        assert_eq!(row(&ctrl, RESTART_RENDERER), None);
        assert!(ctrl.last_named_action.is_none());
    }

    #[test]
    fn restarting_requires_explicit_confirmation_and_does_not_start_a_display_trial() {
        let mut ctrl = video(false, true);
        ctrl.on_key_down("ArrowRight", false);
        ctrl.on_key_down("ArrowDown", false);
        for cancel in ["Enter", "Escape"] {
            ctrl.on_key_down("Enter", false);
            assert_eq!(ctrl.stack.top().unwrap().id, RESTART_RENDERER);
            assert!(!ctrl.tick_display_trial(60.));
            ctrl.on_key_down(cancel, false);
            assert_eq!(ctrl.stack.top().unwrap().id, "options-video");
            assert!(ctrl.last_named_action.is_none());
            assert_eq!(ctrl.settings.get_string("renderer"), "modern");
        }
        ctrl.on_key_down("Enter", false);
        ctrl.on_key_down("ArrowLeft", false);
        ctrl.on_key_down("Enter", false);
        assert_eq!(ctrl.last_named_action.as_deref(), Some(RESTART_RENDERER));
        assert_eq!(ctrl.stack.top().unwrap().id, "options-video");
    }

    #[test]
    fn pause_and_fixed_launches_can_save_but_never_request_a_restart() {
        for (battle, can_restart) in [(true, true), (false, false)] {
            let mut ctrl = video(battle, can_restart);
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(ctrl.settings.get_string("renderer"), "modern");
            assert_eq!(row(&ctrl, RESTART_RENDERER), None);
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::Named(
                RESTART_RENDERER.into(),
            )));
            assert!(ctrl.last_named_action.is_none());
            assert_eq!(ctrl.stack.top().unwrap().id, "options-video");
        }
    }
}
