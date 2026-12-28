//! Translate a raw pointer press or scroll before Slint handles the paused options window.
use bfe_family::GameFamily;
use bfe_interface::{option_pages::CapturePointer, MenuInputEvent, OptionsController};
use winit::{event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent}, keyboard::PhysicalKey};

/// Battlefront II capture and gameplay use the same scroll direction for wheels and touchpads.
pub(super) fn scroll_y(delta: MouseScrollDelta) -> f64 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => -f64::from(y) * 100.,
        MouseScrollDelta::PixelDelta(p) => -p.y,
    }
}

/// Scroll offset used by the shell, spawn screen and scoreboard.
pub(super) fn menu_scroll_y(delta: MouseScrollDelta) -> f64 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => -y as f64 * 100.0,
        MouseScrollDelta::PixelDelta(p) => p.y,
    }
}

pub(super) fn battle_scroll_y(delta: MouseScrollDelta, family: bfe_family::GameFamily, overlay_open: bool) -> f64 {
    match family {
        bfe_family::GameFamily::Swbf2 if !overlay_open => scroll_y(delta),
        _ => menu_scroll_y(delta),
    }
}

pub(super) fn visible(state: &super::AppState, shell_options_active: bool) -> bool {
    match state {
        super::AppState::Shell => shell_options_active,
        super::AppState::Battle(battle) => battle.options_open,
        _ => false,
    }
}

pub(super) fn key(physical: PhysicalKey, state: ElementState, repeat: bool, synthetic: bool) -> Option<&'static str> {
    if state != ElementState::Pressed || repeat || synthetic { return None; }
    let PhysicalKey::Code(code) = physical else { return None };
    super::keycode_to_dom_code(code)
}

pub(super) fn capture_pointer(ctrl: &mut OptionsController, event: &WindowEvent) -> bool {
    let Some(pointer) = pointer(event) else { return false };
    if ctrl.capturing_utility() {
        return true;
    }
    if ctrl.controls_family() == GameFamily::Swbf2 {
        return ctrl.capture_swbf2_pointer(pointer);
    }
    // The 2004 front end passes clicks through to ShellHost. The pause screen
    // claims the whole window, so give its open prompt the press before Slint.
    let CapturePointer::Button(button) = pointer else { return false };
    if !ctrl.context.in_battle {
        return false;
    }
    let event = ctrl.input.on_mouse_button(&mut ctrl.stack, button);
    if event == MenuInputEvent::None {
        return false;
    }
    ctrl.apply_event(event);
    true
}

fn pointer(event: &WindowEvent) -> Option<CapturePointer> {
    match event {
        WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => {
            Some(CapturePointer::Button(match button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                MouseButton::Right => 2,
                MouseButton::Back => 3,
                MouseButton::Forward => 4,
                MouseButton::Other(_) => return None,
            }))
        }
        WindowEvent::MouseWheel { delta, .. } => {
            let y = scroll_y(*delta);
            if y < 0. {
                Some(CapturePointer::Wheel(-1))
            } else if y > 0. {
                Some(CapturePointer::Wheel(1))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_interface::{widgets::{Widget, WidgetAction}, OptionsContext, Settings};
    use winit::{
        dpi::PhysicalPosition,
        event::{DeviceId, TouchPhase},
    };

    fn click(ctrl: &mut OptionsController, button: MouseButton, state: ElementState) -> bool {
        capture_pointer(ctrl, &WindowEvent::MouseInput { device_id: DeviceId::dummy(), state, button })
    }

    fn begin(ctrl: &mut OptionsController, id: &str) {
        // The menu activates the binding row after the opening press has passed capture.
        assert!(!click(ctrl, MouseButton::Left, ElementState::Pressed));
        let Some(Widget::List(list)) = ctrl.stack.top().unwrap().widget("bindings") else { panic!() };
        let row = list.rows.iter().find(|row| row.id == id).unwrap();
        ctrl.apply_event(MenuInputEvent::Action(row.action.clone().unwrap()));
        assert!(!click(ctrl, MouseButton::Left, ElementState::Released));
        assert_eq!(ctrl.stack.top().unwrap().key_capture.as_ref().unwrap().action, id);
    }

    #[test]
    fn paused_utilities_round_trip_through_player_settings_in_both_games() {
        use crate::{app::settings::AppSettingsStore, input::BattleInput};
        use bfe_desktop::paths::{resolve_desktop_paths, DesktopPathsOptions};
        use bfe_interface::hotkeys::{utility::Keys, ControlContext};
        use bfe_shell::{data::ShellData, screens::ShellApp};
        use winit::keyboard::KeyCode;

        let dir = tempfile::tempdir().unwrap();
        let paths = resolve_desktop_paths(&DesktopPathsOptions {
            home: Some(dir.path().to_owned()),
            env: [("BFE_USER_DATA_DIR".into(), dir.path().to_str().unwrap().into())].into(),
            ..Default::default()
        });
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut store = AppSettingsStore::load(paths.clone());
            let mut app = ShellApp::new(ShellData::default(), None);
            store.apply_to_shell_app(&mut app);
            let context = OptionsContext { in_battle: true, ..Default::default() };
            let mut ctrl = OptionsController::new(store.interface.clone(), context);
            ctrl.open_battle_controls(family);
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab("utility".into())));
            begin(&mut ctrl, "screenshot");
            assert!(click(&mut ctrl, MouseButton::Right, ElementState::Pressed));
            assert!(capture_pointer(&mut ctrl, &WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: MouseScrollDelta::LineDelta(0., 1.),
                phase: TouchPhase::Moved,
            }));
            assert!(ctrl.capturing_utility());
            ctrl.on_key_down("Escape", false);
            assert!(!store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());

            let shot = if family == GameFamily::Swbf1 { "F8" } else { "F7" };
            for (action, key) in [("screenshot", shot), ("pause", "KeyP"), ("presses.stats", "F5")] {
                begin(&mut ctrl, action);
                ctrl.on_key_down(key, false);
                assert!(store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());
            }
            let reopened = AppSettingsStore::load(paths.clone());
            let keys = Keys::read(&reopened.interface, family);
            assert_eq!(keys.screenshot.as_deref(), Some(shot));
            assert_eq!(keys.pause.as_deref(), Some("KeyP"));
            assert_eq!(Keys::read(&reopened.interface, GameFamily::Swbf1).screenshot.as_deref(), Some("F8"));

            let mut input = BattleInput::default();
            input.set_profile(family, &reopened.interface);
            for seat in ControlContext::ALL {
                if family == GameFamily::Swbf1 {
                    input.device.flight_mode = seat == ControlContext::Starfighter;
                } else {
                    input.set_context(seat);
                }
                for (tick, repeat) in [(1, false), (2, true)] {
                    input.key_event(KeyCode::F5, true, repeat, false);
                    let ((cmd, _, _, view), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                    assert_eq!(view.stats, !repeat, "{family:?} {seat:?}");
                    assert_eq!((cmd.actions, cmd.held), (0, 0));
                }
                input.key_event(KeyCode::F5, false, false, false);
            }
            if family == GameFamily::Swbf2 {
                let reset = MenuInputEvent::Action(WidgetAction::ResetPage("controls".into()));
                ctrl.apply_event(reset.clone());
                assert!(store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());
                let reset_game = AppSettingsStore::load(paths.clone());
                assert_eq!(Keys::read(&reset_game.interface, family).screenshot.as_deref(), Some("F12"));
                assert_eq!(Keys::read(&reset_game.interface, GameFamily::Swbf1).screenshot.as_deref(), Some("F8"));
                ctrl.apply_event(MenuInputEvent::StepOption { key: "controlsFamily".into(), dir: 1 });
                ctrl.apply_event(reset);
                assert!(store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());
                let defaults = AppSettingsStore::load(paths.clone());
                assert!(!defaults.player.values.contains_key("utilityBindings"));
                assert!(!defaults.player.pause_kv.contains_key("utilityBindings"));
            }
        }
    }

    #[test]
    fn paused_2004_binding_takes_the_next_mouse_press_before_the_menu() {
        use crate::{app::settings::AppSettingsStore, generated_input::ClientAction, input::BattleInput};
        use bfe_desktop::paths::{resolve_desktop_paths, DesktopPathsOptions};
        use bfe_shell::{data::ShellData, screens::ShellApp};

        let dir = tempfile::tempdir().unwrap();
        let paths = resolve_desktop_paths(&DesktopPathsOptions {
            home: Some(dir.path().to_owned()),
            env: [("BFE_USER_DATA_DIR".into(), dir.path().to_str().unwrap().into())].into(),
            ..Default::default()
        });
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(ShellData::default(), None);
        store.apply_to_shell_app(&mut app);
        let context = OptionsContext { in_battle: true, ..Default::default() };
        let mut ctrl = OptionsController::new(store.interface.clone(), context);
        ctrl.open_battle_controls(GameFamily::Swbf1);
        begin(&mut ctrl, "presses.zoom");
        ctrl.on_key_down("Escape", false);
        assert!(!store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());

        for (id, button, code) in [
            ("presses.zoom", MouseButton::Right, "Mouse2"),
            ("presses.reload", MouseButton::Left, "Mouse0"),
        ] {
            begin(&mut ctrl, id);
            assert!(click(&mut ctrl, button, ElementState::Pressed));
            assert!(!click(&mut ctrl, button, ElementState::Released));
            assert_eq!(ctrl.stack.top().unwrap().id, "options-controls");
            assert_eq!(ctrl.settings.get_bindings_ref("keyBindings").unwrap()[id], [code]);
            assert!(store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());
        }
        // The page must show where both buttons went, including the remaining secondary key.
        let Some(Widget::List(list)) = ctrl.stack.top().unwrap().widget("bindings") else { panic!() };
        let keys = |id: &str| list.rows.iter().find(|row| row.id == id).unwrap().cells[1].as_str();
        assert_eq!(keys("presses.zoom"), "MOUSE BUTTON 2");
        assert_eq!(keys("presses.reload"), "MOUSE BUTTON 1");
        assert_eq!(keys("holds.firePrimary"), "");
        assert_eq!(keys("holds.fireSecondary"), bfe_interface::key_name("AltLeft"));

        let reopened = AppSettingsStore::load(paths.clone());
        for settings in [&store.interface, &reopened.interface] {
            let mut input = BattleInput::default();
            input.set_profile(GameFamily::Swbf1, settings);
            for (tick, button, action) in [
                (1, MouseButton::Right, ClientAction::Zoom),
                (2, MouseButton::Left, ClientAction::Reload),
            ] {
                input.mouse(button, true);
                let ((cmd, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                assert_eq!((cmd.actions, cmd.held), (1 << action as u8, 0));
                input.mouse(button, false);
            }
        }

        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("controls".into())));
        assert!(store.capture_from_interface_settings(&ctrl.settings, &mut app).unwrap());
        assert!(AppSettingsStore::load(paths).interface.get_bindings_ref("keyBindings").unwrap().is_empty());
    }

    #[test]
    fn front_end_keeps_2004_clicks_and_2005_capture_uses_its_own_bindings() {
        use bfe_interface::hotkeys::ControlContext;
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.open_page("controls");
        begin(&mut ctrl, "presses.zoom");
        assert!(!click(&mut ctrl, MouseButton::Left, ElementState::Pressed));
        let event = ctrl.input.on_mouse_button(&mut ctrl.stack, 0);
        ctrl.apply_event(event);
        assert_eq!(ctrl.settings.get_bindings_ref("keyBindings").unwrap()["presses.zoom"], ["Mouse0"]);

        ctrl.apply_event(MenuInputEvent::StepOption { key: "controlsFamily".into(), dir: 1 });
        begin(&mut ctrl, "presses.zoom");
        assert!(click(&mut ctrl, MouseButton::Right, ElementState::Pressed));
        assert_eq!(ControlContext::Infantry.bindings(&ctrl.settings)["presses.zoom"], ["Mouse2"]);
        assert_eq!(ctrl.settings.get_bindings_ref("keyBindings").unwrap()["presses.zoom"], ["Mouse0"]);
    }

    #[test]
    fn battle_menus_keep_their_scroll_direction_with_either_input_unit() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        for y in [-2_f32, 3.] {
            for (delta, menu_y, binding_y) in [
                (MouseScrollDelta::LineDelta(0., y), -f64::from(y) * 100., -f64::from(y) * 100.),
                (MouseScrollDelta::PixelDelta(PhysicalPosition::new(0., f64::from(y))), f64::from(y), -f64::from(y)),
            ] {
                assert_eq!(battle_scroll_y(delta, Swbf2, true), menu_y);
                assert_eq!(battle_scroll_y(delta, Swbf1, true), menu_y);
                assert_eq!(battle_scroll_y(delta, Swbf2, false), binding_y);
                assert_eq!(battle_scroll_y(delta, Swbf1, false), menu_y);
            }
        }
    }

    #[test]
    fn focus_replays_leave_capture_open_for_a_real_press() {
        for physical in [winit::keyboard::KeyCode::AltLeft, winit::keyboard::KeyCode::Tab] {
            let keycode = PhysicalKey::Code(physical);
            assert_eq!(key(keycode, ElementState::Pressed, false, true), None);
            assert_eq!(key(keycode, ElementState::Released, false, false), None);
            assert_eq!(key(keycode, ElementState::Pressed, true, false), None);
            assert_eq!(key(keycode, ElementState::Pressed, false, false), super::super::keycode_to_dom_code(physical));
        }
    }

    #[test]
    fn a_shell_modal_owns_input_even_with_a_capture_on_the_options_stack() {
        let shell = super::super::AppState::Shell;
        assert!(!visible(&shell, false));
        assert!(visible(&shell, true));
    }

    #[test]
    fn pressed_side_buttons_and_both_scroll_units_reach_capture() {
        let device_id = DeviceId::dummy();
        let button = |state| WindowEvent::MouseInput { device_id, state, button: MouseButton::Forward };
        assert_eq!(pointer(&button(ElementState::Pressed)), Some(CapturePointer::Button(4)));
        assert_eq!(pointer(&button(ElementState::Released)), None);
        let wheel = |delta| WindowEvent::MouseWheel { device_id, delta, phase: TouchPhase::Moved };
        assert_eq!(pointer(&wheel(MouseScrollDelta::LineDelta(0., 1.))), Some(CapturePointer::Wheel(-1)));
        assert_eq!(
            pointer(&wheel(MouseScrollDelta::PixelDelta(PhysicalPosition::new(0., -0.25)))),
            Some(CapturePointer::Wheel(1))
        );
    }
}
