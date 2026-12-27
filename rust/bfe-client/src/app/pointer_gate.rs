//! When the menus' highlight belongs to the pointer and when to the keys or a pad.
//!
//! A key or a pad button hands the highlight to the screen's own selection and remembers where
//! the pointer rested. The pointer takes it back only after it really moves away from there
//! (a distance, not any motion report at the same spot), never while a pad hid the cursor (the
//! first motion only shows the cursor again), and a key pressed since the last time the screen's
//! reports were applied wins over any highlight move the pointer queued before it.

/// How far the pointer must move from where it rested, in logical pixels, to take the highlight.
pub(super) const TAKE_OVER: f32 = 8.0;

#[derive(Default)]
pub(super) struct PointerGate {
    /// Where the pointer rested when the keys took the highlight; `None`: the pointer has it.
    rest: Option<[f32; 2]>,
    keys_pressed: bool,
}

impl PointerGate {
    /// A key or a pad button was pressed with the pointer at `at`.
    pub(super) fn keys(&mut self, at: [f32; 2]) {
        self.rest = Some(at);
        self.keys_pressed = true;
    }

    /// The pointer has the highlight (the keys have not taken it since it last moved for real).
    pub(super) fn pointer_has_it(&self) -> bool {
        self.rest.is_none()
    }

    /// Changing interface scale moves the logical pointer and its resting
    /// position together. It is not a motion event or a new key press.
    pub(super) fn rescale(&mut self, factor: f32) {
        if let Some([x, y]) = &mut self.rest {
            *x *= factor;
            *y *= factor;
        }
    }

    /// The pointer moved to `at`. `hidden`: a pad is the input in use and hid the cursor, so the
    /// player cannot see where it is. True when the pointer takes the highlight with this move.
    pub(super) fn moved(&mut self, at: [f32; 2], hidden: bool) -> bool {
        let Some(rest) = self.rest else { return false };
        if hidden {
            // The cursor comes back where it is now: movement counts from here.
            self.rest = Some(at);
            return false;
        }
        if (at[0] - rest[0]).hypot(at[1] - rest[1]) < TAKE_OVER {
            return false;
        }
        self.rest = None;
        true
    }

    /// Whether a key or a pad button was pressed since the last call (the screen's queued
    /// pointer reports are then dropped: the key acts on the highlight it was pressed on).
    pub(super) fn take_keys_pressed(&mut self) -> bool {
        std::mem::take(&mut self.keys_pressed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_takes_the_highlight_back_only_after_real_movement() {
        let mut gate = PointerGate::default();
        assert!(gate.pointer_has_it());
        gate.keys([100.0, 100.0]);
        assert!(!gate.pointer_has_it());
        // Motion reports at the same spot or a pixel away (a nudge, a desk bump) change nothing.
        assert!(!gate.moved([100.0, 100.0], false));
        assert!(!gate.moved([101.0, 100.0], false));
        assert!(!gate.moved([100.0, 107.0], false));
        assert!(!gate.pointer_has_it());
        // Real movement takes it, once.
        assert!(gate.moved([100.0, 109.0], false));
        assert!(gate.pointer_has_it());
        assert!(!gate.moved([300.0, 300.0], false));
    }

    #[test]
    fn a_hidden_pad_cursor_never_hands_the_highlight_to_the_pointer() {
        let mut gate = PointerGate::default();
        gate.keys([50.0, 50.0]);
        // While a pad hid the cursor, however far the mouse moves, it only comes back into view.
        assert!(!gate.moved([400.0, 400.0], true));
        assert!(!gate.pointer_has_it());
        // From where it reappeared, a nudge still does nothing; real movement takes over.
        assert!(!gate.moved([402.0, 401.0], false));
        assert!(gate.moved([420.0, 400.0], false));
    }

    #[test]
    fn a_key_pressed_since_the_last_drain_wins() {
        let mut gate = PointerGate::default();
        assert!(!gate.take_keys_pressed());
        gate.keys([0.0, 0.0]);
        assert!(gate.take_keys_pressed());
        assert!(!gate.take_keys_pressed(), "one drain consumes it");
    }

    #[test]
    fn changing_scale_keeps_the_pad_in_control_until_the_pointer_moves() {
        let mut gate = PointerGate::default();
        gate.keys([640., 400.]);
        assert!(gate.take_keys_pressed());
        gate.rescale(1. / 1.25);
        assert!(!gate.take_keys_pressed());
        assert!(!gate.moved([512., 320.], false));
        assert!(!gate.moved([512., 327.], false));
        assert!(gate.moved([512., 329.], false));
        gate.rescale(1.25);
        assert!(gate.pointer_has_it());
    }
}
