use crate::input::{BattleInput, InputTrigger};
use winit::keyboard::KeyCode;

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
