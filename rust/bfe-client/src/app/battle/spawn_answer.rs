//! A SPAWN the battle has not answered. The player chose and pressed SPAWN; the battle answers by
//! giving him a body (at once, or when his wave's count ends). When no body comes, the page must never
//! sit there as if nothing were wrong: a few seconds past the moment he should have stood (or as soon as
//! his wave's count starts again without him) it says why in plain words and sends the pick again.
//!
//! A server that holds a player while his team's tickets are down to its living count (the battle never
//! says so) is told apart from one that has simply not answered: the page says there are no
//! reinforcements left for his team.

use super::PendingSpawnChoice;

/// Seconds past the moment the player should have stood before the page says so and asks again.
pub(crate) const ANSWER_WAIT: f64 = 4.0;

/// The page's line when the player's team has no tickets beyond the soldiers it has on the field.
pub(crate) const NO_REINFORCEMENTS: &str = "No reinforcements left for your team";
/// The page's line when nothing answered the pick.
pub(crate) const NO_ANSWER: &str = "No answer yet, asking again";

/// A rise of the wave count by more than this many seconds is a wave gone by, not a late frame.
const WAVE_RESTART: f64 = 0.5;

/// What the page sees of the player this frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Facts {
    /// He has a body.
    pub alive: bool,
    /// The spawn page is open (shown, or put away while the wave's count shows).
    pub open: bool,
    /// He took his pick back to choose again: nothing is asked of the battle.
    pub browsing: bool,
    /// Seconds to the wave his pick waits for, while the battle shows one.
    pub due: Option<f64>,
    /// His team's tickets are at or under the number of its soldiers alive.
    pub no_reinforcements: bool,
}

/// What the page does this frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Act {
    Nothing,
    /// Send this pick again.
    Resend(PendingSpawnChoice),
}

/// The SPAWN that waits for an answer, and what the page says about it.
#[derive(Debug, Default)]
pub(crate) struct SpawnAnswer {
    pick: Option<PendingSpawnChoice>,
    /// Seconds without a body and without a count to wait on, since the pick was sent.
    waited: f64,
    /// Seconds the wave's count has been seen counting down for this pick, and its last value.
    counted: f64,
    last_due: Option<f64>,
    /// Times the pick was sent again.
    pub(crate) resent: u32,
    note: Option<&'static str>,
}

impl SpawnAnswer {
    /// The pick was sent (SPAWN, or sent again): its wait starts. The same pick asked again while it waits keeps
    /// its wait, so pressing SPAWN over and over never hides a SPAWN that nothing answers.
    pub(crate) fn asked(&mut self, pick: PendingSpawnChoice) {
        if self.pick.as_ref() == Some(&pick) {
            return;
        }
        self.pick = Some(pick);
        self.waited = 0.0;
        self.counted = 0.0;
        self.last_due = None;
    }

    /// The page's line about the pick, while it waits.
    pub(crate) fn note(&self) -> Option<&'static str> {
        self.note
    }

    /// One frame of `dt` seconds.
    pub(crate) fn frame(&mut self, facts: Facts, dt: f64) -> Act {
        // Answered (he stands), or nothing is asked any more.
        if facts.alive || !facts.open || facts.browsing {
            *self = Self { resent: self.resent, ..Self::default() };
            return Act::Nothing;
        }
        if self.pick.is_none() {
            return Act::Nothing;
        }
        let late = match facts.due {
            // His wave's count: he stands when it ends. A count that starts again after counting down for a
            // while is a wave gone by without him.
            Some(due) => {
                let restarted = self.last_due.is_some_and(|last| due > last + WAVE_RESTART);
                let late = restarted && self.counted >= ANSWER_WAIT;
                self.counted = if restarted { 0.0 } else { self.counted + dt };
                self.last_due = Some(due);
                self.waited = 0.0;
                late
            }
            None => {
                self.last_due = None;
                self.counted = 0.0;
                self.waited += dt;
                self.waited >= ANSWER_WAIT
            }
        };
        if !late {
            return Act::Nothing;
        }
        self.waited = 0.0;
        self.counted = 0.0;
        self.resent += 1;
        self.note = Some(if facts.no_reinforcements { NO_REINFORCEMENTS } else { NO_ANSWER });
        self.pick.clone().map_or(Act::Nothing, Act::Resend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick() -> PendingSpawnChoice {
        PendingSpawnChoice {
            team: 2,
            class_idx: 2,
            post_idx: 5,
            class_reg_id: 31,
            post_reg_id: 7,
            class_name: "scout".into(),
            post_name: "engine".into(),
        }
    }

    fn waiting(due: Option<f64>, no_reinforcements: bool) -> Facts {
        Facts { alive: false, open: true, browsing: false, due, no_reinforcements }
    }

    /// Frames of 1/60 s for `seconds`; the acts that were not Nothing.
    fn run(answer: &mut SpawnAnswer, seconds: f64, mut facts: impl FnMut(f64) -> Facts) -> Vec<(f64, Act)> {
        let mut acts = Vec::new();
        let mut t = 0.0;
        while t < seconds {
            let act = answer.frame(facts(t), 1.0 / 60.0);
            if act != Act::Nothing {
                acts.push((t, act));
            }
            t += 1.0 / 60.0;
        }
        acts
    }

    // A SPAWN that nothing answers: a few seconds later the page says so and sends the pick again, and again
    // every few seconds after that; never silence.
    #[test]
    fn an_unanswered_spawn_is_said_and_sent_again() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick());
        let acts = run(&mut answer, 10.0, |_| waiting(None, false));
        assert_eq!(acts.len(), 2, "{acts:?}");
        assert!((acts[0].0 - ANSWER_WAIT).abs() < 0.05 && (acts[1].0 - 2.0 * ANSWER_WAIT).abs() < 0.05);
        assert!(acts.iter().all(|(_, act)| *act == Act::Resend(pick())));
        assert_eq!(answer.note(), Some(NO_ANSWER));
        // Pressing SPAWN again every two seconds with the same pick does not hide it.
        let mut pressed = SpawnAnswer::default();
        let mut acts = 0;
        for frame in 0..600 {
            if frame % 120 == 0 {
                pressed.asked(pick());
            }
            if pressed.frame(waiting(None, true), 1.0 / 60.0) != Act::Nothing {
                acts += 1;
            }
        }
        assert_eq!((acts, pressed.note()), (2, Some(NO_REINFORCEMENTS)));
        // Another pick starts its own wait.
        let other = PendingSpawnChoice { class_name: "guard".into(), class_reg_id: 32, ..pick() };
        pressed.asked(other.clone());
        let acts = run(&mut pressed, 3.9, |_| waiting(None, true));
        assert!(acts.is_empty(), "{acts:?}");
    }

    // A team with no tickets beyond its living soldiers: the page names it, not a silent wait.
    #[test]
    fn a_team_without_reinforcements_is_named() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick());
        run(&mut answer, 5.0, |_| waiting(None, true));
        assert_eq!(answer.note(), Some(NO_REINFORCEMENTS));
    }

    // A wave's count is an answer until it ends; a count that starts again without him is a wave gone by.
    #[test]
    fn a_wave_gone_by_without_him_is_said_at_once() {
        let mut answer = SpawnAnswer::default();
        answer.asked(pick());
        // 12 s to his wave, then the next wave's 15 s: the second count is a wave he was not taken by.
        let acts = run(&mut answer, 14.0, |t| waiting(Some(if t < 12.0 { 12.0 - t } else { 15.0 - (t - 12.0) }), true));
        assert_eq!(acts.len(), 1, "{acts:?}");
        assert!((acts[0].0 - 12.0).abs() < 0.05);
        assert_eq!(answer.note(), Some(NO_REINFORCEMENTS));
        // A pick made in the wave's last moment that the battle moves to the next wave: no complaint.
        let mut late = SpawnAnswer::default();
        late.asked(pick());
        let acts = run(&mut late, 10.0, |t| waiting(Some(if t < 0.3 { 0.3 - t } else { 15.0 - (t - 0.3) }), false));
        assert!(acts.is_empty(), "{acts:?}");
        assert_eq!(late.note(), None);
    }

    // Answered or no longer asked: nothing is sent and the line goes.
    #[test]
    fn a_body_or_a_pick_taken_back_ends_the_wait() {
        for end in [
            Facts { alive: true, ..waiting(None, false) },
            Facts { open: false, ..waiting(None, false) },
            Facts { browsing: true, ..waiting(None, false) },
        ] {
            let mut answer = SpawnAnswer::default();
            answer.asked(pick());
            run(&mut answer, 5.0, |_| waiting(None, true));
            assert!(answer.note().is_some());
            let acts = run(&mut answer, 10.0, |_| end);
            assert!(acts.is_empty() && answer.note().is_none(), "{end:?}");
        }
        // Without a pick nothing is ever sent.
        let mut idle = SpawnAnswer::default();
        assert!(run(&mut idle, 10.0, |_| waiting(None, true)).is_empty());
    }
}
