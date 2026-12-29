//! The keyboard-only Utilities tab is separate from the controller seat list.
use super::*;
use crate::hotkeys::{
    self,
    utility::{self as keys, PAUSE, SCREENSHOT, STATS, TAB},
};

pub(super) fn add_tab(mut items: Vec<TabItem>) -> Vec<TabItem> {
    items.push(TabItem {
        id: TAB.into(),
        label: "UTILITIES".into(),
        x: 0.,
        y: 79.,
        width: 0.,
        flipped: false,
    });
    let step = SAFE_W / items.len() as f64;
    for (i, tab) in items.iter_mut().enumerate() {
        tab.x = 16. + i as f64 * step;
        tab.width = step * 0.9;
    }
    items
}

pub(super) fn entries(
    settings: &Settings,
    family: GameFamily,
    strings: &HashMap<String, String>,
) -> Vec<ListEntry> {
    let keys = keys::Keys::read(settings, family);
    let caption = |code: &str| match family {
        GameFamily::Swbf1 => hotkeys::key_name(code),
        GameFamily::Swbf2 => hotkeys::swbf2_key_name(code, strings),
    };
    let stats = keys::stats(settings, family).map_or_else(
        || "VARIES BY SEAT".into(),
        |codes| {
            codes
                .iter()
                .map(|code| caption(code))
                .collect::<Vec<_>>()
                .join(", ")
        },
    );
    let mut pause = vec![caption("Escape")];
    pause.extend(keys.pause.as_deref().map(caption));
    [
        (
            SCREENSHOT,
            "SCREENSHOT",
            keys.screenshot.as_deref().map(caption).unwrap_or_default(),
        ),
        (PAUSE, "PAUSE MENU", pause.join(", ")),
        (STATS, "STATS LINE", stats),
    ]
    .into_iter()
    .map(|(action, label, value)| {
        let start = WidgetAction::StartRebind {
            tab: TAB.into(),
            action: action.into(),
            label: label.into(),
        };
        ListEntry::two_col(
            action,
            label,
            if value.is_empty() {
                "UNBOUND".into()
            } else {
                value
            },
            false,
            Some(start),
        )
    })
    .collect()
}

fn prompt(popup: &mut MenuScreen, text: &str) {
    let Some(modal) = popup.key_capture.as_mut() else {
        return;
    };
    modal.prompt = text.into();
    let message = format!("{}\n{text}", modal.label.trim_end_matches(':'));
    if let Some(Widget::Text(widget)) = popup.widget_mut("message") {
        widget.text = message;
    }
}

impl OptionsController {
    pub fn capturing_utility(&self) -> bool {
        self.stack
            .top()
            .and_then(|page| page.key_capture.as_ref())
            .is_some_and(|m| m.tab == TAB)
    }

    /// Check both directions before the standard prompt plays its accept sound.
    pub(super) fn capture_utility_key(&mut self, code: &str) -> bool {
        let Some(modal) = self.stack.top().and_then(|page| page.key_capture.as_ref()) else {
            return false;
        };
        if modal.tab == TAB {
            let code = (code != "Backspace").then_some(code);
            match keys::assign(
                &mut self.settings,
                self.controls_family,
                &modal.action,
                code,
            ) {
                Ok(()) => {
                    self.stack.sounds.play(crate::sounds::SoundCue::MenuAccept);
                    self.stack.pop();
                    self.refresh_active_screen();
                }
                Err(message) => prompt(self.stack.top_mut().unwrap(), message),
            }
        } else if keys::conflicts(
            &self.settings,
            self.controls_family,
            &modal.tab,
            &modal.action,
            code,
        ) {
            prompt(
                self.stack.top_mut().unwrap(),
                "KEY IN USE. CHOOSE ANOTHER KEY.",
            );
        } else {
            return false;
        }
        true
    }

    pub(super) fn utility_event(&mut self, event: &MenuInputEvent) -> bool {
        let family = self.controls_family;
        match event {
            // Mouse buttons and the wheel arrive as completed captures without
            // passing through on_key_down. Check their seat conflicts too.
            MenuInputEvent::KeyCapture(KeyCaptureOutcome::Bound { code, .. })
                if code.starts_with("Mouse") || code.starts_with("Wheel") =>
            {
                if self.capture_utility_key(code) {
                    return true;
                }
                self.stack.sounds.play(crate::sounds::SoundCue::MenuAccept);
                return false;
            }
            MenuInputEvent::Action(WidgetAction::StartRebind { tab, action, label })
                if tab == TAB =>
            {
                let mut popup = key_popup(tab, action, label, &self.context.strings);
                prompt(&mut popup, "PRESS A KEY. BACKSPACE CLEARS. ESC CANCELS.");
                self.stack.push(popup);
            }
            MenuInputEvent::Action(WidgetAction::ResetPage(page))
                if page == "controls" && self.controls_tab == TAB =>
            {
                keys::reset(&mut self.settings, family);
                self.refresh_active_screen();
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkeys::{BindingMap, ControlContext};
    use GameFamily::{Swbf1, Swbf2};

    fn controls(family: GameFamily) -> OptionsController {
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.game_selector = family == Swbf2;
        ctrl.controls_family = family;
        ctrl.open_page("controls");
        ctrl.on_key_down("ArrowLeft", false);
        assert_eq!(ctrl.controls_tab, TAB);
        ctrl
    }

    fn rows(ctrl: &OptionsController) -> &[ListEntry] {
        let Some(Widget::List(list)) = ctrl.stack.top().unwrap().widget("bindings") else {
            panic!()
        };
        &list.rows
    }

    fn begin(ctrl: &mut OptionsController, index: usize) {
        let action = rows(ctrl)[index].action.clone().unwrap();
        ctrl.apply_event(MenuInputEvent::Action(action));
        assert!(ctrl.capturing_utility());
    }

    #[test]
    fn both_games_keep_conflicts_in_the_prompt_and_escape_available() {
        for family in [Swbf1, Swbf2] {
            let mut ctrl = controls(family);
            assert_eq!(rows(&ctrl).len(), 3);
            assert_eq!(rows(&ctrl)[0].cells[1], "F12");
            let revision = ctrl.settings.revision;
            begin(&mut ctrl, 0);
            for code in [
                "KeyT",
                "KeyY",
                "Tab",
                "F11",
                "F6",
                "KeyW",
                "Space",
                "Backquote",
                "Mouse0",
                "WheelUp",
            ] {
                ctrl.on_key_down(code, false);
                assert!(ctrl.capturing_utility(), "{family:?} {code}");
            }
            ctrl.on_key_down("Escape", false);
            assert_eq!(ctrl.settings.revision, revision);
            begin(&mut ctrl, 0);
            ctrl.on_key_down("F8", false);
            assert_eq!(rows(&ctrl)[0].cells[1], "F8");
            begin(&mut ctrl, 1);
            for code in ["F12", "F8"] {
                ctrl.on_key_down(code, false);
                assert!(ctrl.capturing_utility());
            }
            ctrl.on_key_down("KeyP", false);
            assert_eq!(rows(&ctrl)[1].cells[1], "ESC, P");
            begin(&mut ctrl, 2);
            ctrl.on_key_down("F5", false);
            assert_eq!(rows(&ctrl)[2].cells[1], "F5");
            assert_eq!(keys::stats(&ctrl.settings, family).unwrap(), ["F5"]);
            for i in 0..3 {
                begin(&mut ctrl, i);
                ctrl.on_key_down("Backspace", false);
                assert_eq!(
                    rows(&ctrl)[i].cells[1],
                    if i == 1 { "ESC" } else { "UNBOUND" }
                );
            }
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage(
                "controls".into(),
            )));
            assert_eq!(rows(&ctrl)[0].cells[1], "F12");
            assert_eq!(rows(&ctrl)[2].cells[1], "`");
            assert!(!ctrl
                .settings
                .to_desktop_snapshot()
                .values
                .contains_key("utilityBindings"));
        }
    }

    #[test]
    fn an_existing_flight_binding_and_a_later_ground_assignment_cannot_collide() {
        for family in [Swbf1, Swbf2] {
            let mut ctrl = controls(family);
            match family {
                Swbf1 => ctrl.settings.set(
                    "flightBindings",
                    BindingMap::from([("takeoff".into(), vec!["F8".into()])]),
                ),
                Swbf2 => {
                    ControlContext::Starfighter.rebind(&mut ctrl.settings, "takeoff", Some("F8"))
                }
            }
            begin(&mut ctrl, 0);
            ctrl.on_key_down("F8", false);
            assert!(ctrl.capturing_utility());
            ctrl.on_key_down("F7", false);
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(
                "infantry".into(),
            )));
            let action = rows(&ctrl)[0].action.clone().unwrap();
            ctrl.apply_event(MenuInputEvent::Action(action));
            ctrl.on_key_down("F7", false);
            assert!(ctrl
                .stack
                .top()
                .unwrap()
                .key_capture
                .as_ref()
                .unwrap()
                .prompt
                .contains("IN USE"));
            ctrl.on_key_down("Escape", false);
            assert_eq!(
                keys::Keys::read(&ctrl.settings, family)
                    .screenshot
                    .as_deref(),
                Some("F7")
            );
        }
    }

    #[test]
    fn utilities_leave_the_2004_squad_order_keys_available() {
        let mut ctrl = controls(Swbf1);
        let revision = ctrl.settings.revision;
        for row in 0..3 {
            begin(&mut ctrl, row);
            for key in ["F1", "F2", "F3", "F4"] {
                ctrl.on_key_down(key, false);
                assert!(ctrl.capturing_utility(), "row {row} took {key}");
            }
            ctrl.on_key_down("Escape", false);
        }
        assert_eq!(ctrl.settings.revision, revision);
    }

    #[test]
    fn flight_and_stats_cannot_take_each_others_keys_in_2004() {
        let mut ctrl = controls(Swbf1);
        begin(&mut ctrl, 2);
        ctrl.on_key_down("F5", false);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(
            "starfighter".into(),
        )));
        let takeoff = rows(&ctrl)
            .iter()
            .find(|row| row.id == "takeoff")
            .unwrap()
            .action
            .clone()
            .unwrap();
        ctrl.apply_event(MenuInputEvent::Action(takeoff));
        ctrl.on_key_down("F5", false);
        assert!(ctrl
            .stack
            .top()
            .unwrap()
            .key_capture
            .as_ref()
            .unwrap()
            .prompt
            .contains("IN USE"));
        ctrl.on_key_down("F7", false);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(TAB.into())));
        begin(&mut ctrl, 2);
        ctrl.on_key_down("F7", false);
        assert!(ctrl.capturing_utility());
        ctrl.on_key_down("Escape", false);
        assert_eq!(rows(&ctrl)[2].cells[1], "F5");
        assert_eq!(
            ctrl.settings.get_bindings_ref("flightBindings").unwrap()["takeoff"],
            ["F7"]
        );
    }

    #[test]
    fn only_successful_pointer_captures_play_accept() {
        use crate::sounds::SoundCue;
        for wheel in [false, true] {
            let mut ctrl = controls(Swbf1);
            // WheelUp is already a flight control by default. Free it before
            // checking that the first assignment succeeds and the second fails.
            ctrl.settings.set(
                "flightBindings",
                BindingMap::from([("nextPrimary".into(), vec!["Digit1".into()])]),
            );
            for (tab, id, accepted) in
                [("infantry", STATS, true), ("starfighter", "takeoff", false)]
            {
                ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(tab.into())));
                let row = rows(&ctrl).iter().find(|row| row.id == id).unwrap();
                ctrl.apply_event(MenuInputEvent::Action(row.action.clone().unwrap()));
                ctrl.stack.sounds.drain();
                let event = if wheel {
                    ctrl.input.on_wheel(&mut ctrl.stack, -1)
                } else {
                    ctrl.input.on_mouse_button(&mut ctrl.stack, 4)
                };
                ctrl.apply_event(event);
                let sounds = ctrl.stack.sounds.drain();
                assert_eq!(sounds.contains(&SoundCue::MenuAccept), accepted);
                assert_eq!(ctrl.stack.top().unwrap().key_capture.is_none(), accepted);
            }
        }
    }

    #[test]
    fn mouse_capture_and_reset_respect_2004_flight_controls() {
        let mut ctrl = controls(Swbf1);
        let bind = |ctrl: &mut OptionsController, tab: &str, id: &str| {
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(tab.into())));
            let row = rows(ctrl).iter().find(|row| row.id == id).unwrap();
            ctrl.apply_event(MenuInputEvent::Action(row.action.clone().unwrap()));
        };
        let mouse = |ctrl: &mut OptionsController| {
            let event = ctrl.input.on_mouse_button(&mut ctrl.stack, 4);
            ctrl.apply_event(event);
        };
        bind(&mut ctrl, "infantry", STATS);
        mouse(&mut ctrl);
        assert_eq!(keys::stats(&ctrl.settings, Swbf1).unwrap(), ["Mouse4"]);
        bind(&mut ctrl, "starfighter", "takeoff");
        mouse(&mut ctrl);
        assert!(ctrl
            .stack
            .top()
            .unwrap()
            .key_capture
            .as_ref()
            .unwrap()
            .prompt
            .contains("IN USE"));
        ctrl.on_key_down("Backquote", false);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(TAB.into())));
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage(
            "controls".into(),
        )));
        assert_eq!(rows(&ctrl)[2].cells[1], "UNBOUND");
        assert_eq!(
            ctrl.settings.get_bindings_ref("flightBindings").unwrap()["takeoff"],
            ["Backquote"]
        );
        bind(&mut ctrl, "starfighter", "takeoff");
        mouse(&mut ctrl);
        bind(&mut ctrl, "infantry", STATS);
        mouse(&mut ctrl);
        assert!(ctrl
            .stack
            .top()
            .unwrap()
            .key_capture
            .as_ref()
            .unwrap()
            .prompt
            .contains("IN USE"));
    }

    #[test]
    fn switching_games_keeps_the_utility_tab_and_uses_the_selected_games_keys() {
        let mut ctrl = controls(Swbf2);
        ctrl.context
            .swbf2_control_strings
            .insert("F7".into(), "F7 local".into());
        begin(&mut ctrl, 0);
        ctrl.on_key_down("F7", false);
        let switch = MenuInputEvent::StepOption {
            key: "controlsFamily".into(),
            dir: 1,
        };
        ctrl.apply_event(switch.clone());
        assert_eq!(ctrl.controls_family, Swbf1);
        assert_eq!(rows(&ctrl)[0].cells[1], "F12");
        ctrl.apply_event(switch);
        assert_eq!(ctrl.controls_family, Swbf2);
        assert_eq!(rows(&ctrl)[0].cells[1], "F7 LOCAL");
    }

    #[test]
    fn reset_is_local_to_the_game_and_leaves_legacy_controls_and_sensitivity_alone() {
        let mut ctrl = controls(Swbf2);
        let ground = BindingMap::from([("presses.jump".into(), vec!["Backquote".into()])]);
        ctrl.settings.set("keyBindings", ground.clone());
        ctrl.settings.set("mouseSensitivity", 4.2);
        assert!(keys::stats(&ctrl.settings, Swbf1).unwrap().is_empty());
        keys::assign(&mut ctrl.settings, Swbf1, SCREENSHOT, Some("F8")).unwrap();
        ControlContext::Turret.rebind(&mut ctrl.settings, STATS, Some("F5"));
        ControlContext::Jedi.rebind(&mut ctrl.settings, "holds.block", Some("Backquote"));
        ctrl.refresh_active_screen();
        assert_eq!(rows(&ctrl)[2].cells[1], "VARIES BY SEAT");
        begin(&mut ctrl, 2);
        ctrl.on_key_down("F7", false);
        assert_eq!(rows(&ctrl)[2].cells[1], "F7");
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage(
            "controls".into(),
        )));
        assert_eq!(
            keys::Keys::read(&ctrl.settings, Swbf1)
                .screenshot
                .as_deref(),
            Some("F8")
        );
        assert_eq!(ctrl.settings.get_bindings_ref("keyBindings"), Some(&ground));
        assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 4.2);
        assert_eq!(
            ControlContext::Turret.bindings(&ctrl.settings)[STATS],
            ["Backquote"]
        );
        let jedi = ControlContext::Jedi.bindings(&ctrl.settings);
        assert_eq!(jedi["holds.block"], ["Backquote"]);
        assert!(jedi[STATS].is_empty());
    }
}
