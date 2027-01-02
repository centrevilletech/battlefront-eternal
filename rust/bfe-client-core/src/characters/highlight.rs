//! What the unit on the spawn screen does while its class is highlighted. Both
//! games play the shown soldier's weapon reload as soon as it is shown and
//! again after a random wait of 3 to 8 seconds, counted from the start of the
//! last one. These are menu poses: nothing here reaches a battle body.
use jsrt::rng::ClassicRandom;

/// The shortest wait from one reload to the next, and the random time added.
const WAIT_SECONDS: f64 = 3.;
const WAIT_SPREAD_SECONDS: f64 = 5.;

pub(crate) struct Highlight {
    wait: f64,
    rng: ClassicRandom,
}

impl Highlight {
    pub fn new(seed: f64) -> Self {
        Self {
            wait: 0.,
            rng: ClassicRandom::new(seed),
        }
    }

    /// A seed for the menu's own waits: no battle state depends on it.
    pub fn seed() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0., |t| f64::from(t.subsec_nanos()))
    }

    /// Another unit is shown, or the screen was opened again: its reload is due at once.
    pub fn restart(&mut self) {
        self.wait = 0.;
    }

    /// Passes `dt` seconds of the shown unit and says whether a reload is due.
    pub fn due(&mut self, dt: f64) -> bool {
        self.wait -= dt;
        if self.wait >= 0. {
            return false;
        }
        self.wait = WAIT_SECONDS + self.rng.uniform() * WAIT_SPREAD_SECONDS;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shown_unit_reloads_at_once_and_then_after_three_to_eight_seconds() {
        let mut highlight = Highlight::new(1.);
        let step = 1. / 60.;
        assert!(highlight.due(step));
        let mut gaps = Vec::new();
        let mut since = 0.;
        for _ in 0..60 * 400 {
            since += step;
            if highlight.due(step) {
                gaps.push(since);
                since = 0.;
            }
        }
        assert!(gaps.iter().all(|&g| (3. ..8. + 2. * step).contains(&g)), "{gaps:?}");
        // The waits are random, not one fixed beat.
        let low = gaps.iter().copied().fold(f64::MAX, f64::min);
        let high = gaps.iter().copied().fold(0., f64::max);
        assert!(high - low > 2.5, "{low} {high}");
        highlight.restart();
        assert!(highlight.due(step));
    }
}
