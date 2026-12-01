//! The window's fade through black between the menus, a loading screen and a battle. Both games
//! cut through a black screen at these changes; the window fades there instead: the picture (and
//! the sound with it) goes to black, the change is made, and the next screen comes up out of
//! black. A loading screen keeps its fixed length: it goes dark only in its last `CLOSE` seconds,
//! once the battle it loads is ready, and the battle comes out of black.

/// Seconds a screen takes to fade to black before a change.
pub(super) const CLOSE: f64 = 0.5;
/// Seconds the next screen takes to come up out of black.
pub(super) const OPEN: f64 = 0.5;
/// Seconds a join's loading screen stays black at most while its server has not named the
/// battle; after that the neutral backdrop shows.
pub(super) const UNNAMED: f64 = 4.;

/// How black the window is: 0 clear, 1 black.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Curtain {
    level: f64,
}

impl Curtain {
    pub(super) fn level(self) -> f64 {
        self.level
    }

    /// Fully black: a held change may be made now.
    pub(super) fn closed(self) -> bool {
        self.level >= 1.
    }

    /// One frame of `dt` seconds toward black (`close`) or toward clear.
    pub(super) fn step(&mut self, close: bool, dt: f64) {
        let dt = if dt.is_finite() { dt.clamp(0., 0.1) } else { 0. };
        self.level = if close {
            // Snapped: a fade made of frames ends exactly black.
            let level = self.level + dt / CLOSE;
            if level > 1. - 1e-6 { 1. } else { level }
        } else {
            let level = self.level - dt / OPEN;
            if level < 1e-6 { 0. } else { level }
        };
    }

    /// At least as black as `level` (a loading screen's end, set by its clock).
    pub(super) fn at_least(&mut self, level: f64) {
        if level.is_finite() {
            self.level = self.level.max(level.clamp(0., 1.));
        }
    }

    /// The darkness a loading screen with `left` seconds of its fixed length to run asks for:
    /// none until its last `CLOSE` seconds, then growing to black at its end. A battle that is
    /// not ready yet keeps the loading screen up.
    pub(super) fn loading_end(left: f64, ready: bool) -> f64 {
        if !ready || !left.is_finite() {
            return 0.;
        }
        (1. - left / CLOSE).clamp(0., 1.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_fades_to_black_then_the_next_screen_comes_up() {
        let mut curtain = Curtain::default();
        for _ in 0..15 {
            curtain.step(true, 1. / 60.);
        }
        assert!(!curtain.closed() && (curtain.level() - 0.5).abs() < 1e-9);
        for _ in 0..15 {
            curtain.step(true, 1. / 60.);
        }
        assert!(curtain.closed());
        curtain.step(false, 0.05);
        assert!((curtain.level() - 0.9).abs() < 1e-9);
        // A stalled frame does not jump the whole fade: it counts as 0.1 s.
        curtain.step(false, 5.);
        assert!((curtain.level() - 0.7).abs() < 1e-9);
    }

    #[test]
    fn a_loading_screen_darkens_only_in_its_last_half_second_and_only_when_the_battle_is_ready() {
        assert_eq!(Curtain::loading_end(3., true), 0.);
        assert!((Curtain::loading_end(0.25, true) - 0.5).abs() < 1e-9);
        assert_eq!(Curtain::loading_end(-1., true), 1.);
        assert_eq!(Curtain::loading_end(-1., false), 0.);
        let mut curtain = Curtain::default();
        curtain.at_least(0.4);
        curtain.at_least(0.2);
        assert!((curtain.level() - 0.4).abs() < 1e-9);
    }
}
