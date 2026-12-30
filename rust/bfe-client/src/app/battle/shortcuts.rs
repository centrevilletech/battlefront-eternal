use crate::input::{BattleInput, InputTrigger};
use bfe_interface::hotkeys::utility::Keys;
use winit::keyboard::KeyCode;

#[derive(Debug, PartialEq)]
pub(super) enum Utility {
    Screenshot,
    Pause,
    Consume,
    Pass,
}

#[derive(Clone, Copy, Default)]
pub(super) struct UtilityContext {
    pub covered: bool,
    pub pause_main: bool,
    pub replay: bool,
    pub spectator: bool,
}

impl UtilityContext {
    fn reserved(self, code: &str) -> bool {
        (self.replay && crate::app::replays::Playback::owns_key(code))
            || (self.spectator && crate::spectator::Spectator::owns_key(code))
    }

    pub fn screenshot_key(self, keys: &Keys, code: &str) -> bool {
        !self.covered && keys.screenshot.as_deref() == Some(code) && !self.reserved(code)
    }

    /// Only the top-level pause menu accepts the alternate pause key,
    /// including the key-up that finishes Resume. Camera and replay keys
    /// retain their normal meaning while those controls are active. Ctrl and
    /// Alt may be held for crouch, fire or roll lock, so they don't matter here.
    pub fn route(self, keys: &Keys, code: &str, down: bool, repeat: bool) -> Utility {
        if keys.pause.as_deref() == Some(code) && (!self.covered || self.pause_main) && !self.reserved(code) {
            if down && repeat { Utility::Consume } else { Utility::Pause }
        } else if self.screenshot_key(keys, code) {
            if down && !repeat { Utility::Screenshot } else { Utility::Consume }
        } else {
            Utility::Pass
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Overlays {
    pub chat: bool,
    pub pause: bool,
    pub spawn: bool,
    pub scoreboard: bool,
}

#[derive(Debug, PartialEq)]
pub(super) enum Route {
    Physical,
    Gameplay(KeyCode),
    MenuKey(&'static str),
    ReleaseRoster,
}

impl Overlays {
    pub fn route(self, input: &mut BattleInput, trigger: InputTrigger, down: bool, repeat: bool, modified: bool) -> Route {
        let gameplay = !self.chat && !self.pause && !self.spawn && !self.scoreboard;
        // Over the board alone (the Tab board or the statistics), a keyboard key the board does not use and that is
        // bound to a chat channel opens it, as on the 2004 board: the shared chat box is drawn over the board.
        let board_chat = down && self.scoreboard && !self.chat && !self.pause && !self.spawn && board_free(trigger);
        // Menus receive the physical press. A release can still finish a roster hold begun in gameplay.
        if down && !gameplay && !board_chat {
            return Route::Physical;
        }
        if let Some(key) = input.overlay_event(trigger, down, !repeat) {
            if !down {
                return Route::ReleaseRoster;
            }
            if board_chat && !matches!(key, "KeyT" | "KeyY") {
                return Route::Physical;
            }
            let modifier_key = matches!(trigger, InputTrigger::Key(
                KeyCode::AltLeft | KeyCode::AltRight | KeyCode::ControlLeft | KeyCode::ControlRight
                    | KeyCode::ShiftLeft | KeyCode::ShiftRight
            ));
            if modified && !modifier_key && matches!(key, "KeyT" | "KeyY") {
                return Route::Physical;
            }
            return Route::MenuKey(key);
        }
        if gameplay {
            if let InputTrigger::Key(key @ (KeyCode::Tab | KeyCode::KeyT | KeyCode::KeyY)) = trigger {
                return Route::Gameplay(key);
            }
        }
        Route::Physical
    }
}

/// A keyboard key the board leaves alone: not one it turns pages, scrolls, confirms or closes with.
fn board_free(trigger: InputTrigger) -> bool {
    matches!(trigger, InputTrigger::Key(key) if !matches!(key,
        KeyCode::Tab | KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape | KeyCode::Space
            | KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::ArrowLeft | KeyCode::ArrowRight
            | KeyCode::PageUp | KeyCode::PageDown))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_family::GameFamily;
    use bfe_interface::{hotkeys::ControlContext::Infantry, Settings};

    #[test]
    fn utility_input_respects_overlays_and_does_not_repeat_or_allocate() {
        let keys = Keys { screenshot: Some("F8".into()), pause: Some("KeyP".into()) };
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            let play = UtilityContext::default();
            let press = |code, covered, pause_main| UtilityContext { covered, pause_main, ..play }
                .route(&keys, code, true, false);
            assert_eq!(press("F12", false, false), Utility::Pass);
            assert_eq!(press("F8", false, false), Utility::Screenshot);
            assert_eq!(press("KeyP", false, false), Utility::Pause);
            assert_eq!(press("KeyP", true, true), Utility::Pause);
            assert_eq!(press("F8", true, true), Utility::Pass);
            for key in ["F8", "KeyP"] {
                assert_eq!(press(key, true, false), Utility::Pass);
                assert_eq!(play.route(&keys, key, true, true), Utility::Consume);
            }
            assert_eq!(play.route(&keys, "F8", false, false), Utility::Consume);
            let pause = UtilityContext { covered: true, pause_main: true, ..play };
            assert_eq!(pause.route(&keys, "KeyP", false, false), Utility::Pause);
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn a_screenshot_keeps_the_controllers_trigger_held_across_both_edges() {
        use crate::input::controller::PadKey;
        let play = UtilityContext::default();
        let keys = Keys { screenshot: Some("F12".into()), pause: None };
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut input = BattleInput::default();
            input.set_profile(family, &Settings::new());
            input.controller.occupy(family, Infantry);
            input.pad_button(PadKey::Rt, true);
            for (tick, down, repeat) in [(1, true, false), (2, true, true), (3, false, false)] {
                if !play.screenshot_key(&keys, "F12") {
                    input.release_controller();
                }
                let action = play.route(&keys, "F12", down, repeat);
                assert_eq!(action, if tick == 1 { Utility::Screenshot } else { Utility::Consume });
                assert!(input.controller_primary_only());
                let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                assert_ne!(command.held, 0);
                assert_eq!(command.primary_count, if tick == 1 { 1 } else { 0 });
            }
        }
    }

    #[test]
    fn a_screenshot_keeps_a_finger_on_its_button_and_the_stick() {
        use crate::input::touch::{Act, Layout, TouchPad};
        use winit::event::{DeviceId, Touch, TouchPhase::Started};
        let play = UtilityContext::default();
        let keys = Keys { screenshot: Some("F12".into()), pause: None };
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut input = BattleInput::default();
            input.set_profile(family, &Settings::new());
            let seat = Some((family, Infantry));
            let mut pad = TouchPad::default();
            pad.arrange(Layout::new([1280, 720], 1., seat), true);
            let fire = pad.layout().buttons().find(|b| b.label == "FIRE").unwrap().at;
            // The second thumb is down at the lower left corner: full left and back.
            for (id, at) in [(1, fire), (2, [1., 719.])] {
                pad.meet(Started);
                let act = pad.event(&Touch { device_id: DeviceId::dummy(), phase: Started, location: at.into(), force: None, id });
                pad.drive(act, seat, &mut input);
            }
            for (tick, down, repeat) in [(1, true, false), (2, true, true), (3, false, false)] {
                // The order `window_event` keeps: the screenshot key first, then who has the input.
                if !play.screenshot_key(&keys, "F12") {
                    pad.leave();
                }
                let action = play.route(&keys, "F12", down, repeat);
                assert_eq!(action, if tick == 1 { Utility::Screenshot } else { Utility::Consume });
                pad.drive(Act::None, seat, &mut input);
                let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                assert!(pad.active() && command.foot_axes[0] < 0.);
                assert_ne!(command.held & 1 << crate::generated_input::ClientHeld::Primary as u8, 0);
                assert_eq!(command.primary_count, if tick == 1 { 1 } else { 0 });
            }
        }
    }

    #[test]
    fn playback_and_camera_keep_their_own_controls_but_leave_screenshots_available() {
        let play = UtilityContext::default();
        let replay = UtilityContext { replay: true, ..play };
        let camera = UtilityContext { spectator: true, ..play };
        for (context, controls) in [
            (replay, ["KeyP", "BracketLeft", "BracketRight", "PageUp", "PageDown"]),
            (camera, ["KeyF", "KeyM", "KeyC", "KeyA", "KeyW"]),
        ] {
            for key in controls {
                let keys = Keys { screenshot: Some("F12".into()), pause: Some(key.into()) };
                assert_eq!(play.route(&keys, key, true, false), Utility::Pause);
                assert_eq!(context.route(&keys, "F12", true, false), Utility::Screenshot);
                for down in [true, false] {
                    assert_eq!(context.route(&keys, key, down, false), Utility::Pass);
                }
                let keys = Keys { screenshot: Some(key.into()), pause: None };
                assert_eq!(context.route(&keys, key, true, false), Utility::Pass);
            }
        }
    }

    fn game(settings: &Settings) -> BattleInput {
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, settings);
        input
    }

    #[test]
    fn spawn_and_scoreboard_keep_the_physical_keys_and_buttons() {
        for code in ["Mouse0", "Mouse2", "Space", "Enter", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"] {
            for action in ["ui.chat", "ui.teamChat", "ui.roster"] {
                let mut settings = Settings::new();
                Infantry.rebind(&mut settings, action, Some(code));
                let mut input = game(&settings);
                let trigger = InputTrigger::from_dom_code(code).unwrap();
                for overlay in [Overlays { spawn: true, ..Default::default() }, Overlays { scoreboard: true, ..Default::default() }] {
                    assert_eq!(overlay.route(&mut input, trigger, true, false, false), Route::Physical, "{code} {action}");
                    assert_eq!(overlay.route(&mut input, trigger, false, false, false), Route::Physical);
                    let backslash = InputTrigger::Key(KeyCode::Backslash);
                    assert_eq!(overlay.route(&mut input, backslash, true, false, false), Route::Physical);
                }
            }
        }
    }

    #[test]
    fn raw_chat_keys_cannot_open_chat_behind_a_menu() {
        let mut settings = Settings::new();
        Infantry.rebind(&mut settings, "ui.chat", Some("Mouse0"));
        Infantry.rebind(&mut settings, "ui.teamChat", Some("Mouse2"));
        let mut input = game(&settings);
        for key in [KeyCode::KeyT, KeyCode::KeyY] {
            for overlay in [Overlays { spawn: true, ..Default::default() }, Overlays { scoreboard: true, ..Default::default() }] {
                assert_eq!(overlay.route(&mut input, InputTrigger::Key(key), true, false, false), Route::Physical);
            }
        }
    }

    #[test]
    fn a_chat_key_opens_its_channel_over_the_board_alone() {
        let mut input = game(&Settings::new());
        let board = Overlays { scoreboard: true, ..Default::default() };
        let key = |k| InputTrigger::Key(k);
        assert_eq!(board.route(&mut input, key(KeyCode::KeyT), true, false, false), Route::MenuKey("KeyT"));
        assert_eq!(board.route(&mut input, key(KeyCode::KeyY), true, false, false), Route::MenuKey("KeyY"));
        // The board keeps its own keys; over the spawn screen, the pause menu or an open chat nothing changes.
        for k in [KeyCode::Tab, KeyCode::Enter, KeyCode::Escape, KeyCode::ArrowDown, KeyCode::KeyW] {
            assert_eq!(board.route(&mut input, key(k), true, false, false), Route::Physical, "{k:?}");
        }
        for overlay in [
            Overlays { spawn: true, ..Default::default() },
            Overlays { scoreboard: true, pause: true, ..Default::default() },
            Overlays { scoreboard: true, chat: true, ..Default::default() },
        ] {
            assert_eq!(overlay.route(&mut input, key(KeyCode::KeyT), true, false, false), Route::Physical);
        }
    }

    #[test]
    fn the_modifier_bound_to_chat_can_open_its_channel() {
        let focus = Overlays::default();
        for code in ["ControlLeft", "ControlRight", "AltLeft", "AltRight", "ShiftLeft", "ShiftRight"] {
            for (action, shortcut) in [("ui.chat", "KeyT"), ("ui.teamChat", "KeyY")] {
                let mut settings = Settings::new();
                Infantry.rebind(&mut settings, action, Some(code));
                let mut input = game(&settings);
                let key = InputTrigger::from_dom_code(code).unwrap();
                assert_eq!(focus.route(&mut input, key, true, false, true), Route::MenuKey(shortcut), "{code}");
            }
        }
        let mut input = game(&Settings::new());
        assert_ne!(focus.route(&mut input, InputTrigger::Key(KeyCode::KeyT), true, false, true), Route::MenuKey("KeyT"));
    }

    #[test]
    fn releasing_the_roster_opener_leaves_the_physical_release_for_the_menu() {
        let mut settings = Settings::new();
        Infantry.rebind(&mut settings, "ui.roster", Some("Space"));
        let mut input = game(&settings);
        let key = InputTrigger::Key(KeyCode::Space);
        assert_eq!(Overlays::default().route(&mut input, key, true, false, false), Route::MenuKey("Tab"));
        let board = Overlays { scoreboard: true, ..Default::default() };
        assert_eq!(board.route(&mut input, key, false, false, false), Route::ReleaseRoster);
        assert_eq!(board.route(&mut input, key, false, false, false), Route::Physical);
    }

    #[test]
    fn hidden_spawn_wait_leaves_chat_and_roster_shortcuts_working() {
        let mut input = game(&Settings::new());
        let hidden_wait = Overlays { spawn: false, ..Default::default() };
        assert_eq!(
            hidden_wait.route(&mut input, InputTrigger::Key(KeyCode::KeyT), true, false, false),
            Route::MenuKey("KeyT")
        );
        assert_eq!(
            hidden_wait.route(&mut input, InputTrigger::Key(KeyCode::KeyY), true, false, false),
            Route::MenuKey("KeyY")
        );
        assert_eq!(
            hidden_wait.route(&mut input, InputTrigger::Key(KeyCode::Tab), true, false, false),
            Route::MenuKey("Tab")
        );
        let page_back = Overlays { spawn: true, ..Default::default() };
        assert_eq!(
            page_back.route(&mut input, InputTrigger::Key(KeyCode::KeyT), true, false, false),
            Route::Physical
        );
    }
}
