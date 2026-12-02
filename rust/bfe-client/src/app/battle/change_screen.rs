//! The deployment screen opened over a living soldier at a command post (the change of unit), as the client
//! keeps it: which post it was opened at, and from which soldier a class was asked for. The world makes the
//! change itself (post, place and class are checked there); the client only opens and closes its screen.
//!
//! States: closed; open (no class asked); asked (a class asked for from soldier generation G).
//! - open: the Use key at a post; the screen opens over the living soldier.
//! - Escape while he lives: closed, the soldier plays on. Dead, Escape is the death screen's.
//! - a class picked: asked from his generation.
//! - his soldier replaced (living, another generation): closed (the new soldier plays).
//! - killed while open (not after asking, or after the answer's wait ran out): closed, so the ordinary death
//!   screen opens after the dying hold, with its team buttons.
//! - the screen closed by anything else (the battle ending, a new life): closed.

/// How long a class asked for waits for the world's answer, in seconds, before a death is taken as a death. Under the
/// 4 s dying hold at any frame rate.
const ANSWER_SECONDS: f64 = 2.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ChangeScreen {
    post: Option<String>,
    asked: Option<(f64, f64)>,
    reason: Option<String>,
    refused_class: Option<usize>,
}

/// What the battle does with its spawn screen this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    Nothing,
    /// The new soldier stands: close the screen.
    Changed,
    /// He fell with the screen open: close it, for the ordinary death screen.
    Fell,
    /// The screen was closed elsewhere: nothing more to keep.
    Gone,
}

impl ChangeScreen {
    pub(crate) fn open(&mut self, post: String) {
        *self = Self { post: Some(post), asked: None, reason: None, refused_class: None };
    }

    pub(crate) fn is_open(&self) -> bool {
        self.post.is_some()
    }

    /// A class picked on the screen, from the soldier of `generation`.
    pub(crate) fn asked(&mut self, generation: f64) {
        if self.post.is_some() {
            self.asked = Some((generation, 0.0));
            self.reason = None;
            self.refused_class = None;
        }
    }

    /// The world refused the requested class change with `reason`; keep the screen open so the player
    /// sees why and may pick another class or close it. Returns `true` when the change screen was open
    /// and accepted the refusal, and `false` for a late refusal after it already closed.
    pub(crate) fn refused(&mut self, reason: String, class_index: usize) -> bool {
        if self.post.is_none() {
            return false;
        }
        self.asked = None;
        let trimmed = reason.trim();
        if trimmed.is_empty() {
            self.reason = None;
            self.refused_class = None;
        } else {
            self.reason = Some(trimmed.to_owned());
            self.refused_class = Some(class_index);
        }
        true
    }

    /// Clears a displayed refusal once the player highlights a different class on the screen.
    pub(crate) fn sync_class(&mut self, class_index: usize) {
        if self.refused_class.is_some_and(|picked| picked != class_index) {
            self.reason = None;
            self.refused_class = None;
        }
    }

    /// The world's refusal reason, while the change screen stays open on the refused pick.
    pub(crate) fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Escape: closes the screen and keeps the soldier while he lives; false (not this screen's) when he is
    /// dead or it is not open.
    pub(crate) fn escape(&mut self, alive: bool) -> bool {
        if alive && self.post.is_some() {
            *self = Self::default();
            return true;
        }
        false
    }

    /// Clears the screen (a new life, the battle's end).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// One frame: his soldier's state and whether the spawn screen is open.
    pub(crate) fn frame(&mut self, alive: bool, generation: f64, screen_open: bool, dt: f64) -> Frame {
        if self.post.is_none() {
            return Frame::Nothing;
        }
        if !screen_open {
            self.clear();
            return Frame::Gone;
        }
        if let Some((from, waited)) = self.asked.as_mut() {
            if alive && *from != generation {
                self.clear();
                return Frame::Changed;
            }
            *waited += dt.max(0.0);
            if *waited < ANSWER_SECONDS {
                // The world is making his new soldier (the old one may already be gone).
                return Frame::Nothing;
            }
            self.asked = None;
        }
        if !alive {
            self.clear();
            return Frame::Fell;
        }
        Frame::Nothing
    }
}

/// What the battle knows of its player each frame, for its spawn screens.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Facts {
    pub alive: bool,
    pub generation: f64,
    /// His soldier is in the dying hold (falling, the corpse not yet gone).
    pub dying: bool,
    /// He has spawned at least once (a first spawn screen is the launcher's).
    pub first_life_spawned: bool,
    /// The death screen may open now: no spectator, the game's own screen, the battle not over.
    pub death_screen: bool,
    /// Seconds since the last frame.
    pub dt: f64,
}

/// What the battle does with its spawn screen this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Acts {
    pub close: bool,
    pub open_death: bool,
    pub spawned: bool,
}

/// The battle's spawn screens around its player: the change-unit screen and the death screen that opens after
/// the dying hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Screens {
    pub change: ChangeScreen,
    pub was_alive: bool,
    pub death_pending: bool,
}

impl Screens {
    /// One frame; `open` is whether the spawn screen is open as the frame starts.
    pub(crate) fn frame(&mut self, f: &Facts, mut open: bool) -> Acts {
        let mut acts = Acts::default();
        let mut close = |open: &mut bool, acts: &mut Acts| {
            if *open {
                *open = false;
                acts.close = true;
            }
        };
        match self.change.frame(f.alive, f.generation, open, f.dt) {
            Frame::Changed => close(&mut open, &mut acts),
            // He fell with the change screen open: it closes and the ordinary death screen follows the dying hold.
            Frame::Fell => {
                close(&mut open, &mut acts);
                self.death_pending = true;
            }
            Frame::Nothing | Frame::Gone => {}
        }
        // A change of unit at a post keeps the screen open over the living soldier until his new one stands.
        if f.alive && f.first_life_spawned && open && !self.change.is_open() {
            close(&mut open, &mut acts);
        }
        if f.alive && !self.was_alive {
            self.change.clear();
            self.was_alive = true;
            self.death_pending = false;
            acts.spawned = true;
            if f.first_life_spawned {
                close(&mut open, &mut acts);
            }
        } else if !f.alive && self.was_alive {
            self.was_alive = false;
            self.death_pending = true;
        }
        // The death screen opens only after the dying hold (opening early hides the death shot), and never while
        // the change screen still stands over him: it is kept for when that one closes.
        if self.death_pending && f.death_screen && !f.alive && !f.dying && !self.change.is_open() {
            self.death_pending = false;
            if !open {
                acts.open_death = true;
            }
        }
        acts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> ChangeScreen {
        let mut screen = ChangeScreen::default();
        screen.open("cp6".into());
        screen
    }

    #[test]
    fn escape_while_alive_closes_and_keeps_the_soldier_but_is_the_death_screens_when_dead() {
        let mut screen = opened();
        assert!(!screen.escape(false), "dead: Escape belongs to the death screen");
        assert!(screen.is_open());
        assert!(screen.escape(true));
        assert!(!screen.is_open());
        assert!(!screen.escape(true), "nothing left to close");
    }

    #[test]
    fn a_new_generation_after_asking_closes_the_screen() {
        let mut screen = opened();
        screen.asked(4.0);
        assert_eq!(screen.frame(true, 4.0, true, 1.0 / 60.0), Frame::Nothing, "the world has not answered yet");
        assert_eq!(screen.frame(false, 4.0, true, 1.0 / 60.0), Frame::Nothing, "the old soldier is off, the new one comes");
        assert_eq!(screen.frame(true, 5.0, true, 1.0 / 60.0), Frame::Changed);
        assert!(!screen.is_open());
    }

    #[test]
    fn killed_while_open_before_asking_falls_back_to_the_death_screen() {
        let mut screen = opened();
        assert_eq!(screen.frame(false, 4.0, true, 1.0 / 60.0), Frame::Fell);
        assert!(!screen.is_open(), "the team buttons come back on the death screen");
    }

    #[test]
    fn killed_after_a_refused_ask_falls_back_once_the_answer_wait_runs_out() {
        let mut screen = opened();
        screen.asked(4.0);
        for _ in 1..120 {
            assert_eq!(screen.frame(true, 4.0, true, 1.0 / 60.0), Frame::Nothing);
        }
        // The world refused (same soldier); he may pick again or leave; then he falls.
        assert_eq!(screen.frame(true, 4.0, true, 1.0 / 60.0), Frame::Nothing);
        assert_eq!(screen.frame(false, 4.0, true, 1.0 / 60.0), Frame::Fell);
        assert!(!screen.is_open());
    }

    #[test]
    fn a_screen_closed_elsewhere_leaves_nothing_behind() {
        let mut screen = opened();
        screen.asked(4.0);
        assert_eq!(screen.frame(true, 4.0, false, 1.0 / 60.0), Frame::Gone);
        assert_eq!(screen, ChangeScreen::default(), "no stale ask fires later");
        assert_eq!(screen.frame(false, 9.0, true, 1.0 / 60.0), Frame::Nothing, "a later death is an ordinary one");
    }

    #[test]
    fn asking_needs_an_open_screen() {
        let mut screen = ChangeScreen::default();
        screen.asked(4.0);
        assert_eq!(screen, ChangeScreen::default());
        assert!(!screen.refused("already that class".into(), 0));
        assert_eq!(screen, ChangeScreen::default());
    }

    #[test]
    fn refusal_keeps_screen_open_and_clears_on_class_change_or_retry() {
        let mut screen = ChangeScreen::default();
        screen.open("cp2".into());
        screen.asked(4.0);
        assert!(screen.refused("not enough room to unfold here".into(), 3));
        assert!(screen.is_open());
        assert_eq!(screen.reason(), Some("not enough room to unfold here"));
        assert_eq!(screen.frame(true, 4.0, true, 1.0 / 60.0), Frame::Nothing);
        screen.sync_class(3);
        assert_eq!(screen.reason(), Some("not enough room to unfold here"));
        screen.sync_class(1);
        assert_eq!(screen.reason(), None, "highlighting another class clears the refusal");
        screen.asked(4.0);
        assert!(screen.refused("already that class".into(), 1));
        screen.asked(4.0);
        assert_eq!(screen.reason(), None, "retrying clears the old refusal");
        assert!(screen.refused("already that class".into(), 1));
        assert_eq!(
            screen.frame(false, 4.0, true, 1.0 / 60.0),
            Frame::Fell,
            "dying after a refusal closes immediately instead of stalling for ANSWER_SECONDS"
        );
        assert!(!screen.is_open() && screen.reason().is_none());
        assert!(!screen.refused("already that class".into(), 1), "late refusal after close is ignored");
    }
}

#[cfg(test)]
mod screens_tests {
    use super::*;

    /// Plays `frames` frames of `facts` at `fps`; the spawn screen's state is tracked as the battle keeps it.
    struct Play {
        screens: Screens,
        open: bool,
        opened_death: u32,
    }

    impl Play {
        /// A living player at a post with the change screen open.
        fn at_post() -> Self {
            let mut screens = Screens { was_alive: true, ..Default::default() };
            screens.change.open("cp6".into());
            Self { screens, open: true, opened_death: 0 }
        }

        fn run(&mut self, frames: u32, fps: f64, facts: Facts) {
            for _ in 0..frames {
                let acts = self.screens.frame(&Facts { dt: 1.0 / fps, ..facts }, self.open);
                if acts.close {
                    self.open = false;
                }
                if acts.open_death {
                    self.open = true;
                    self.opened_death += 1;
                }
            }
        }
    }

    const ALIVE: Facts = Facts { alive: true, generation: 4.0, dying: false, first_life_spawned: true, death_screen: true, dt: 0.0 };

    #[test]
    fn a_refused_ask_then_a_death_opens_the_death_screen_even_at_25_frames_a_second() {
        let mut play = Play::at_post();
        play.screens.change.asked(4.0);
        // The world refuses (the same soldier lives on) for a moment, then he is killed: the dying hold is 4 s.
        play.run(10, 25.0, ALIVE);
        play.run(100, 25.0, Facts { alive: false, dying: true, ..ALIVE });
        play.run(200, 25.0, Facts { alive: false, dying: false, ..ALIVE });
        assert!(play.open && play.opened_death == 1, "the death screen is open: {} {}", play.open, play.opened_death);
        assert!(!play.screens.change.is_open());
    }

    #[test]
    fn a_soldier_who_left_quietly_and_was_not_made_again_gets_the_death_screen() {
        let mut play = Play::at_post();
        play.screens.change.asked(4.0);
        // Taken off without a death (no dying hold) and no new soldier comes.
        play.run(600, 60.0, Facts { alive: false, dying: false, ..ALIVE });
        assert!(play.open && play.opened_death == 1, "the death screen is open: {} {}", play.open, play.opened_death);
    }

    #[test]
    fn killed_before_asking_the_death_screen_follows_the_dying_hold() {
        let mut play = Play::at_post();
        play.run(1, 60.0, Facts { alive: false, dying: true, ..ALIVE });
        assert!(!play.open, "the change screen closes when he falls");
        play.run(239, 60.0, Facts { alive: false, dying: true, ..ALIVE });
        assert_eq!(play.opened_death, 0, "not during the dying hold");
        play.run(5, 60.0, Facts { alive: false, dying: false, ..ALIVE });
        assert!(play.open && play.opened_death == 1);
    }

    #[test]
    fn a_change_that_stands_closes_the_screen_and_opens_no_death_screen() {
        let mut play = Play::at_post();
        play.screens.change.asked(4.0);
        play.run(1, 60.0, ALIVE);
        play.run(30, 60.0, Facts { generation: 5.0, ..ALIVE });
        assert!(!play.open && play.opened_death == 0 && !play.screens.change.is_open());
    }
}
