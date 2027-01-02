//! Steam Input can send a pad's gyro as mouse motion and its buttons as
//! keystrokes. Which prompts to show is separate from what the player holds.
use super::Key;
use crate::input::{controller::Tuning, BattleInput};
use std::time::{Duration, Instant};
use winit::dpi::PhysicalPosition;

/// Keep a released tap from trading prompts with gyro noise between taps.
const RECENT: Duration = Duration::from_millis(600);
/// A worn stick can rest this far off centre. A lighter push still takes the
/// prompts, but only a firmer one keeps them from a moving mouse.
const FIRM: f32 = 0.3;

#[derive(Default)]
pub(super) struct Activity {
    pub active: bool,
    pub axes: [f32; 4],
    buttons: u32,
    sticks: u8,
    last: Option<Instant>,
    deferred_mouse: Option<PhysicalPosition<f64>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OtherInput {
    Motion,
    Press,
    Reset,
}

impl Activity {
    pub fn button(&mut self, key: Key, down: bool, now: Instant) {
        let bit = 1 << key as u8;
        if down {
            self.buttons |= bit;
            self.active = true;
        } else {
            self.buttons &= !bit;
        }
        self.last = Some(now);
    }

    /// A fresh or firmer push takes the prompts. Small changes while a stick is
    /// already held must not undo an explicit keyboard or mouse press.
    pub fn stick(&mut self, i: usize, value: f32, dead_zone: u8, now: Instant) -> bool {
        let was_firm = self.firm(i);
        self.axes[i] = value;
        let bit = 1 << (i / 2);
        let was = self.sticks & bit != 0;
        let dead = f32::from(dead_zone) / 100.;
        // Keep the usual single-axis threshold when idle. Once in use,
        // follow the game's round dead zone as the stick turns diagonally.
        let pushed = value.abs() > dead
            || ((was || self.active) && value * value + self.axes[i ^ 1].powi(2) > dead * dead);
        if pushed != was {
            self.sticks ^= bit;
        }
        let firm = self.firm(i);
        if was_firm || firm {
            self.last = Some(now);
        }
        let fresh = pushed && !was || firm && !was_firm;
        self.active |= fresh;
        fresh
    }

    fn firm(&self, i: usize) -> bool {
        self.sticks & (1 << (i / 2)) != 0 && self.axes[i].hypot(self.axes[i ^ 1]) > FIRM
    }

    fn gripped(&self) -> bool {
        self.buttons != 0 || self.firm(0) || self.firm(2)
    }

    /// The pad steers, whichever prompts show. A stick still held after a
    /// menu or a new life must work again without a fresh push.
    pub fn in_hand(&self) -> bool {
        self.active || self.gripped()
    }

    fn holding(&self) -> bool {
        self.buttons != 0 || self.sticks != 0
    }

    /// Should the window switch away from the pad's prompts?
    pub fn switch(&mut self, source: OtherInput, now: Instant, battle: Option<&mut BattleInput>) -> bool {
        if source == OtherInput::Reset {
            let in_use = self.active || self.holding();
            *self = Self::default();
            if !in_use {
                return false;
            }
        } else {
            if !self.active {
                return false;
            }
            if source == OtherInput::Motion
                && (self.gripped() || self.last.is_some_and(|t| now.duration_since(t) < RECENT))
            {
                return false;
            }
            self.active = false;
        }
        if !self.holding() {
            self.axes = [0.; 4];
            if let Some(input) = battle {
                input.controller.handoff();
            }
        }
        true
    }

    pub fn defer_cursor(&mut self, position: PhysicalPosition<f64>, locked: bool) -> bool {
        self.deferred_mouse = (self.active && !locked).then_some(position);
        self.deferred_mouse.is_some()
    }

    pub fn take_cursor(&mut self, locked: bool) -> Option<PhysicalPosition<f64>> {
        self.deferred_mouse.take().filter(|_| !locked)
    }

    /// Even with keyboard prompts, update held sticks and let the final
    /// release retire the seat once its pending taps have been sampled.
    pub fn apply(&self, input: &mut BattleInput, tuning: Tuning) {
        if !self.active && !self.holding() {
            input.controller.handoff();
            return;
        }
        input.controller.axes = self.axes;
        input.controller.tuning = tuning;
        input.controller.tuning.assist &= self.active;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated_input::{ClientAction, ClientHeld};
    use bfe_family::GameFamily::{Swbf1, Swbf2};
    use bfe_interface::hotkeys::ControlContext::Infantry;

    #[test]
    fn gyro_motion_preserves_fire_jump_and_sticks() {
        for game in [Swbf1, Swbf2] {
            let start = Instant::now();
            let mut activity = Activity::default();
            let mut input = BattleInput::default();
            input.set_profile(game, &bfe_interface::Settings::new());
            input.controller.occupy(game, Infantry);
            for key in [Key::Rt, Key::South] {
                activity.button(key, true, start);
                input.pad_button(key, true);
            }
            activity.stick(1, -1., 18, start);
            activity.stick(2, 0.5, 18, start);
            for tick in 1..=120 {
                let now = start + Duration::from_secs_f32(tick as f32 / 60.);
                activity.switch(OtherInput::Motion, now, Some(&mut input));
                input.motion(0.25, -0.5);
                activity.apply(&mut input, Tuning::default());
                assert!(!input.controller_assist_allowed());
                assert!(!input.controller_primary_only());
                let ((cmd, look, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                for held in [ClientHeld::Primary, ClientHeld::Space, ClientHeld::Forward] {
                    assert_ne!(cmd.held & (1 << held as u8), 0, "{game:?} tick {tick} {held:?}");
                }
                assert_eq!(cmd.primary_count, u32::from(tick == 1));
                assert!(look.x > 0.25);
                assert_eq!(look.y, -0.5);
                assert!(activity.active);
            }
        }
    }

    #[test]
    fn short_taps_survive_mouse_motion_before_the_next_command() {
        for game in [Swbf1, Swbf2] {
            for fps in [20, 60, 240] {
                let start = Instant::now();
                let mut pad = Activity::default();
                let mut input = BattleInput::default();
                input.controller.occupy(game, Infantry);
                let mut tick = 0;
                for frame in 1..=fps {
                    let now = start + Duration::from_secs_f32(frame as f32 / fps as f32);
                    if frame == 1 {
                        for key in [Key::South, Key::Rt] {
                            for down in [true, false] {
                                pad.button(key, down, now);
                                input.pad_button(key, down);
                            }
                        }
                    }
                    pad.switch(OtherInput::Motion, now, Some(&mut input));
                    input.motion(0.25, 0.);
                    pad.apply(&mut input, Tuning::default());
                    while (tick + 1) * fps <= frame * 60 {
                        tick += 1;
                        let ((cmd, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                        assert_eq!(cmd.actions & (1 << ClientAction::Jump as u8) != 0, tick == 1);
                        assert_eq!(cmd.primary_count, u32::from(tick == 1));
                    }
                }
                assert!(!pad.active && input.controller.seat.is_none());
            }
        }
    }

    #[test]
    fn a_key_or_click_takes_prompts_but_preserves_holds_and_their_releases() {
        use winit::{event::MouseButton, keyboard::KeyCode};

        for game in [Swbf1, Swbf2] {
            for click in [false, true] {
                let now = Instant::now();
                let mut pad = Activity::default();
                let mut input = BattleInput::default();
                input.set_profile(game, &bfe_interface::Settings::new());
                input.controller.occupy(game, Infantry);
                pad.button(Key::South, true, now);
                input.pad_button(Key::South, true);
                pad.stick(1, -1., 18, now);
                assert!(pad.switch(OtherInput::Press, now, Some(&mut input)));
                for down in [true, false] {
                    if click {
                        input.mouse(MouseButton::Left, down);
                    } else {
                        input.key(KeyCode::KeyR, down);
                    }
                }
                for tick in 1..=3 {
                    if tick == 3 {
                        pad.button(Key::South, false, now);
                        input.pad_button(Key::South, false);
                        pad.stick(1, 0., 18, now);
                    } else {
                        pad.stick(1, -0.95, 18, now);
                    }
                    pad.apply(&mut input, Tuning::default());
                    assert!(!pad.active);
                    let ((cmd, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                    for held in [ClientHeld::Space, ClientHeld::Forward] {
                        assert_eq!(cmd.held & (1 << held as u8) != 0, tick != 3);
                    }
                    let pressed = |a: ClientAction| cmd.actions & (1 << a as u8) != 0;
                    assert_eq!(pressed(ClientAction::Jump), tick == 1);
                    assert_eq!(pressed(ClientAction::Reload), !click && tick == 1);
                    assert_eq!(cmd.primary_count, u32::from(click && tick == 1));
                }
                assert!(input.controller.seat.is_none());
            }
        }
    }

    #[test]
    fn menu_motion_waits_for_idle_but_a_click_uses_the_latest_position() {
        let now = Instant::now();
        let later = now + Duration::from_secs(2);
        let mut pad = Activity::default();
        let at = PhysicalPosition::new(130., 240.);
        for axis in 0..4 {
            for drift in [-0.1, 0.05, 0.] {
                assert!(!pad.stick(axis, drift, 18, now));
            }
        }
        assert!(!pad.active);
        assert!(!pad.defer_cursor(at, false));
        pad.button(Key::Down, true, now);
        assert!(!pad.switch(OtherInput::Motion, later, None), "still held");
        pad.button(Key::Down, false, later);
        assert!(!pad.switch(OtherInput::Motion, later + Duration::from_millis(100), None));
        assert!(pad.defer_cursor(at, false));
        assert!(pad.switch(OtherInput::Motion, later + RECENT, None));
        assert!(!pad.defer_cursor(at, false));
        assert_eq!(pad.take_cursor(false), None);

        pad.stick(2, 0.7, 18, later);
        assert!(!pad.switch(OtherInput::Motion, later + RECENT, None));
        assert!(pad.defer_cursor(PhysicalPosition::new(100., 200.), false));
        assert!(pad.defer_cursor(at, false));
        assert!(pad.switch(OtherInput::Press, later + RECENT, None));
        assert_eq!(pad.take_cursor(false), Some(at));
        assert_eq!(pad.take_cursor(false), None);
        assert!(!pad.stick(3, 0.3, 18, later));
        pad.stick(2, 0.15, 18, later);
        pad.stick(3, 0.15, 18, later);
        assert!(pad.holding());
        assert!(!pad.active);
        pad.stick(2, 0., 18, later);
        assert!(!pad.holding());
        assert!(pad.stick(3, 0.3, 18, later));
        assert!(pad.active);
    }

    #[test]
    fn a_worn_stick_near_its_dead_zone_never_holds_the_mouse_back() {
        let now = Instant::now();
        let mut pad = Activity::default();
        for value in [0.19, 0.17, 0.2, 0.28] {
            pad.stick(0, value, 18, now);
            pad.switch(OtherInput::Motion, now, None);
            assert!(!pad.defer_cursor(PhysicalPosition::new(1., 1.), false));
        }
        // The same push going further is a player's.
        assert!(pad.stick(0, 0.5, 18, now));
        assert!(!pad.switch(OtherInput::Motion, now + RECENT * 2, None));
        assert!(pad.active);
    }

    #[test]
    fn a_stick_held_through_an_overlay_after_a_key_press_steers_again() {
        let now = Instant::now();
        let mut pad = Activity::default();
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Infantry);
        pad.stick(1, -1., 18, now);
        pad.switch(OtherInput::Press, now, Some(&mut input));
        input.clear();
        assert!(!pad.active && pad.in_hand());
        input.controller.occupy(Swbf2, Infantry);
        pad.apply(&mut input, Tuning::default());
        let ((cmd, ..), _) = input.sample_battle(1, 1, true, 1., 1., false);
        assert_ne!(cmd.held & (1 << ClientHeld::Forward as u8), 0);
        pad.stick(1, 0., 18, now);
        assert!(!pad.in_hand());
    }

    #[test]
    fn mouse_aim_blocks_assistance_until_the_command_even_if_motion_cancels() {
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Infantry);
        input.pad_button(Key::Rt, true);
        input.motion(0., 0.);
        assert!(input.controller_assist_allowed() && input.controller_primary_only());
        input.motion(1., -1.);
        input.motion(-1., 1.);
        assert!(!input.controller_assist_allowed());
        assert!(!input.controller_primary_only());
        input.sample_battle(1, 1, true, 1., 1., false);
        assert!(input.controller_assist_allowed() && input.controller_primary_only());
    }

    #[test]
    fn unplug_after_a_key_press_clears_holds_and_still_sends_the_tap_once() {
        let now = Instant::now();
        let mut pad = Activity::default();
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Infantry);
        pad.button(Key::Rt, true, now);
        input.pad_button(Key::Rt, true);
        pad.switch(OtherInput::Press, now, Some(&mut input));
        pad.switch(OtherInput::Reset, now, Some(&mut input));
        assert!(!pad.active && !pad.holding());
        for tick in 1..=2 {
            let ((cmd, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            assert_eq!(cmd.held, 0);
            assert_eq!(cmd.primary_count, u32::from(tick == 1));
        }
    }
}
