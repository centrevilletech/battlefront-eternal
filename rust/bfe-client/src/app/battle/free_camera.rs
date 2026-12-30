//! A paused look around a local battle. The player keeps the same life and seat.
use super::{dom_code_to_keycode, BattleAuthority, BattleController, GameFamily, Receiver};
use crate::spectator::Spectator;
use bfe_battle_ui::pause::PauseScreenState;

fn available(local: Option<GameFamily>, receiver: &Receiver, playback: bool) -> bool {
    let own = &receiver.own;
    local == Some(GameFamily::Swbf2)
        && !playback
        && !receiver.spectator
        && own.alive
        && !own.walker
        && own.mount.is_none()
        && own.vehicle == 0.
        && own.flight.is_none()
        && own.remote.is_none()
        && !receiver.space_mounted()
        && !receiver
            .mission_score
            .is_some_and(|s| s.outcome.is_some() || s.over || s.game_over)
}

impl BattleController {
    pub(in crate::app) fn free_camera_active(&self) -> bool {
        self.scene
            .spectator
            .as_ref()
            .is_some_and(Spectator::paused_camera)
    }

    pub(super) fn can_free_camera(&self) -> bool {
        self.scene.spectator.is_none() && self.on_foot_in_live_battle()
    }

    fn on_foot_in_live_battle(&self) -> bool {
        let local = match &self.authority {
            BattleAuthority::InstantAction { family, world, .. } => (!world.is_playback()).then_some(*family),
            BattleAuthority::Online { .. } => None,
        };
        available(local, self.authority.receiver(), self.playback.is_some())
            && !self.spawn_ctrl.is_open()
            && !self.any_board_open()
            && !self.scoreboard_ctrl.ended
            && !self.chat.is_open()
    }

    pub(super) fn step_free_camera(&mut self, focused: bool) {
        // Focus loss opens Pause outside the keyboard path. A last publication
        // queued before the pause can also report a death or the mission end.
        if self.free_camera_active() && (self.pause_menu.is_open || !self.on_foot_in_live_battle())
        {
            self.leave_free_camera();
        }
        if !std::mem::take(&mut self.pause_menu.free_camera_requested)
            || !focused
            || !matches!(self.pause_menu.top(), Some(PauseScreenState::Main))
            || !self.can_free_camera()
        {
            return;
        }
        let BattleAuthority::InstantAction { camera, .. } = &self.authority else {
            return;
        };
        // F6 sends Spectate and returns to deployment. This path must do neither.
        self.scene.spectator = Some(Spectator::paused(camera));
        self.input.clear();
        self.spawn_ctrl.input.held.clear();
        self.scoreboard_ctrl.input.held.clear();
        self.pause_menu.close(false);
    }

    pub(super) fn leave_free_camera(&mut self) {
        self.scene.spectator = None;
        self.input.clear();
    }
}

/// A keyboard repeat normally restores a gameplay hold. A key used while
/// flying or in Fake Console stays there through Resume until released or pressed anew.
pub(super) struct Keys([bool; crate::input::KEYS]);

impl Default for Keys {
    fn default() -> Self {
        Self([false; crate::input::KEYS])
    }
}

impl Keys {
    /// Let held navigation keys scroll the console. Track them like all
    /// menu holds so the next repeat after Resume cannot move the soldier.
    pub(super) fn console_repeat(&mut self, code: &str, down: bool, repeat: bool) -> bool {
        self.consume_repeat(code, down, repeat, true)
            && !matches!(code, "ArrowUp" | "ArrowDown" | "KeyW" | "KeyS")
    }

    pub(super) fn consume_repeat(
        &mut self,
        code: &str,
        down: bool,
        repeat: bool,
        captured: bool,
    ) -> bool {
        let Some(held) = dom_code_to_keycode(code).and_then(|key| self.0.get_mut(key as usize))
        else {
            return false;
        };
        let consume = down && repeat && (captured || *held);
        *held = consume || (captured && down);
        consume
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_live_offline_battlefront_ii_soldiers_can_use_free_camera() {
        let local = Some(GameFamily::Swbf2);
        let mut receiver = Receiver::new(serde_json::Value::Null);
        assert!(!available(local, &receiver, false));
        receiver.own.alive = true;
        assert!(available(local, &receiver, false));
        receiver.own.zoom = 4.;
        receiver.own.zoom_step = 1;
        assert!(available(local, &receiver, false), "scoped infantry");
        assert!(!available(None, &receiver, false), "network match");
        assert!(!available(Some(GameFamily::Swbf1), &receiver, false));
        assert!(!available(local, &receiver, true), "recording playback");
        receiver.spectator = true;
        assert!(!available(local, &receiver, false));
        receiver.spectator = false;
        receiver.own.walker = true;
        assert!(!available(local, &receiver, false), "droideka");
        receiver.own.walker = false;
        receiver.own.mount = Some((4, 2, 0));
        assert!(!available(local, &receiver, false));
        receiver.own.mount = None;
        receiver.mission_score = Some(bfe_sim::battle::script::MissionScore {
            script_tick: 90,
            teams: [1, 0],
            target: None,
            outcome: None,
            over: true,
            game_over: false,
            finished: false,
            faulted: false,
        });
        assert!(!available(local, &receiver, false));
    }

    #[test]
    fn fake_console_repeats_navigation_but_never_activation_or_gameplay() {
        let mut keys = Keys::default();
        for code in ["ArrowUp", "ArrowDown", "KeyW", "KeyS", "Enter", "Space"] {
            assert!(!keys.console_repeat(code, true, false));
            assert_eq!(keys.console_repeat(code, true, true), matches!(code, "Enter" | "Space"));
            assert!(keys.consume_repeat(code, true, true, false));
            assert!(!keys.consume_repeat(code, false, false, false));
            assert!(!keys.consume_repeat(code, true, true, false));
        }
    }

    #[test]
    fn free_camera_holds_cannot_be_restored_as_gameplay_on_resume() {
        let mut keys = Keys::default();
        for code in ["KeyW", "Space", "KeyC", "ShiftLeft", "KeyT", "Tab", "F6"] {
            assert!(!keys.consume_repeat(code, true, false, true));
            assert!(keys.consume_repeat(code, true, true, false));
            assert!(!keys.consume_repeat(code, false, false, false));
            assert!(!keys.consume_repeat(code, true, false, false));
            assert!(!keys.consume_repeat(code, true, true, false));
        }
        // A held activation key cannot make the camera rise. A new match
        // also starts clean, even if the old window never got the release.
        assert!(keys.consume_repeat("Space", true, true, true));
        assert!(!Keys::default().consume_repeat("Space", true, true, false));
    }
}
