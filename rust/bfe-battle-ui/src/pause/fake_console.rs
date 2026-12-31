//! The selections belong to this visit. Esc, Back and closing Pause discard
//! them. Apply keeps the battle stopped until the client validates the life.
use super::{menu::RESUME_ROW, PauseMenu, PauseScreenState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FakeConsole {
    pub life: [u32; 2],
    pub focused: usize,
    /// Restore health, refill reserves, restore energy, cool weapons, toggle HUD.
    pub selected: [bool; 5],
    apply: bool,
}

impl FakeConsole {
    pub(super) fn new(life: [u32; 2]) -> Self {
        Self {
            life,
            focused: 0,
            selected: [false; 5],
            apply: false,
        }
    }
}

impl PauseMenu {
    pub fn offer_console(&mut self, life: Option<[u32; 2]>) {
        if self.console_life != life {
            self.console_life = life;
            if self
                .stack
                .iter()
                .any(|page| matches!(page, PauseScreenState::FakeConsole(_)))
            {
                self.stack.truncate(1);
                self.focused_row = RESUME_ROW;
                self.back_focused = false;
                self.hotspots.clear();
            }
        }
    }

    pub fn shows_console(&self) -> bool {
        self.console_life.is_some()
    }

    pub fn console_row(&mut self, row: usize, activate: bool) {
        let Some(PauseScreenState::FakeConsole(page)) = self.stack.last_mut() else {
            return;
        };
        if row > page.selected.len() || page.apply {
            return;
        }
        if page.focused != row || self.back_focused {
            self.sounds.push("shell_select_change");
        }
        self.back_focused = false;
        page.focused = row;
        if activate {
            if let Some(choice) = page.selected.get_mut(row) {
                *choice = !*choice;
            } else if page.selected.contains(&true) {
                page.apply = true;
            } else {
                return;
            }
            self.sounds.push("shell_menu_accept");
        }
    }

    pub fn take_console_request(&mut self) -> Option<FakeConsole> {
        let Some(PauseScreenState::FakeConsole(page)) = self.stack.last_mut() else {
            return None;
        };
        (self.is_open && std::mem::take(&mut page.apply)).then_some(*page)
    }

    pub(super) fn console_key(&mut self, code: &str, repeat: bool) -> bool {
        let Some(PauseScreenState::FakeConsole(page)) = self.top() else {
            return false;
        };
        let n = page.selected.len() + 1;
        let back = self.back_focused;
        match code {
            "ArrowUp" | "KeyW" => self.console_row((page.focused + n - 1) % n, false),
            "ArrowDown" | "KeyS" => self.console_row((page.focused + 1) % n, false),
            "Enter" | "NumpadEnter" | "Space" if !repeat && !back => {
                self.console_row(page.focused, true)
            }
            "Backspace" | "Enter" | "NumpadEnter" | "Space" if !repeat => {
                self.stack.pop();
                self.back_focused = false;
                self.sounds.push("shell_menu_exit");
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pause::PauseRowId;

    #[test]
    fn fake_console_pauses_through_apply_and_discards_stale_or_cancelled_choices() {
        let mut menu = PauseMenu::new();
        let surface = crate::OwnedUiSurface::new(1024, 768);
        let settings = std::collections::BTreeMap::<String, String>::new();
        let row = |menu: &PauseMenu| {
            menu.visible_rows(&surface)
                .iter()
                .position(|r| r.0 == PauseRowId::FakeConsole)
        };
        let key =
            |menu: &mut PauseMenu, code| menu.handle_key(code, true, false, &surface, &settings);
        menu.open("key", 768.);
        assert_eq!(row(&menu), None);
        menu.show_free_camera = true;
        menu.offer_console(Some([9, 6]));
        let index = row(&menu).unwrap();
        for _ in RESUME_ROW..index {
            assert!(key(&mut menu, "ArrowDown"));
        }
        assert!(key(&mut menu, "Enter"));
        assert!(key(&mut menu, "Space"));
        menu.handle_key("Space", true, true, &surface, &settings);
        assert!(key(&mut menu, "ArrowUp"));
        assert!(key(&mut menu, "Enter"));
        assert!(menu.is_open);
        let page = menu.take_console_request().unwrap();
        assert_eq!(page.life, [9, 6]);
        assert_eq!(page.selected, [true, false, false, false, false]);
        assert!(menu.take_console_request().is_none());
        assert!(key(&mut menu, "Escape"));
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));
        assert!(menu.is_open);
        menu.activate_main_row(index, &surface, &settings);
        menu.console_row(5, true);
        assert!(menu.take_console_request().is_none());
        menu.console_row(1, true);
        menu.console_row(2, false);
        menu.console_row(5, true);
        menu.offer_console(None);
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));
        assert_eq!(menu.focused_row, RESUME_ROW);
        menu.console_row(5, true);
        assert!(menu.take_console_request().is_none());
        menu.offer_console(Some([9, 7]));
        menu.activate_main_row(index, &surface, &settings);
        menu.console_row(2, true);
        menu.console_row(5, true);
        menu.close(true);
        assert!(menu.take_console_request().is_none());
        assert_eq!(menu.respawn_triggered, 0);
    }
}
