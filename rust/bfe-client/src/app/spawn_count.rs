//! The count to a server battle's spawn wave on the spawn page. The 2005 game's ready
//! screen shows the whole seconds to the player's wave, plus one, once he has chosen.
//! Classic (`spawnCountEffects`) shows that number still, as the game does. Enhanced moves
//! it: the page's Slint component (`SpawnWaveCount`) pops each second's number in and
//! settles it, drains a ring over the wave, makes the last three seconds glow, and ends in
//! a short ring burst; this side gives it the count, the share of the wave left, the
//! style's times and the spawn display's own tick on 3, 2 and 1. The THEME skins it.
//!
//! Developer switch: `BFE_SPAWN_COUNT_MOTION=subtle|lively|bouncy|off` (lively unless set).

use std::cell::Cell;
use std::time::Instant;

/// A server battle's spawn wave: every team spawns every 15 seconds (the 2005 game's
/// network rule). The ring reads the seconds left against it.
pub const WAVE_SECONDS: f64 = 15.;

/// One way of moving the count (sharing the style names of the Enhanced reticle).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub name: &'static str,
    /// How long a new second's number takes to settle, in milliseconds.
    pub pulse_ms: f32,
    /// How much larger a new number arrives (a share of its size).
    pub pop: f32,
    /// How far it swings past its size as it settles (0: straight in).
    pub overshoot: f32,
    /// The spawn display's tick on 3, 2 and 1.
    pub ticks: bool,
    /// How long the ring burst at the wave lasts, in milliseconds.
    pub burst_ms: f32,
}

pub const SUBTLE: Style = Style { name: "subtle", pulse_ms: 120., pop: 0.06, overshoot: 0., ticks: false, burst_ms: 140. };
pub const LIVELY: Style = Style { name: "lively", pulse_ms: 160., pop: 0.12, overshoot: 0.3, ticks: true, burst_ms: 180. };
pub const BOUNCY: Style = Style { name: "bouncy", pulse_ms: 200., pop: 0.18, overshoot: 0.6, ticks: true, burst_ms: 200. };

impl Style {
    pub fn named(name: &str) -> Option<Style> {
        [SUBTLE, LIVELY, BOUNCY].into_iter().find(|s| s.name == name)
    }

    /// The developer switch: lively unless set, none when "off".
    pub fn from_env() -> Option<Style> {
        match std::env::var("BFE_SPAWN_COUNT_MOTION").as_deref() {
            Ok("off") => None,
            Ok(name) => Some(Style::named(name).unwrap_or(LIVELY)),
            Err(_) => Some(LIVELY),
        }
    }
}

/// What the page shows of the count this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// The number shown: the whole seconds left plus one (1 in the last second).
    pub count: Option<u32>,
    /// The share of the wave left, 0 to 1.
    pub ring: f32,
}

/// The number the 2005 game's ready screen shows for the seconds left to the player's
/// spawn wave: the whole seconds plus one. None while nothing is left to wait.
pub fn count_of(seconds: Option<f64>) -> Option<u32> {
    seconds.filter(|s| s.is_finite() && *s > 0.).map(|s| s.floor() as u32 + 1)
}

/// The count between frames: the number last shown, for the tick. Cells, as the page
/// reads it through a shared borrow.
#[derive(Clone, Debug, Default)]
pub struct CountMotion {
    shown: Cell<Option<u32>>,
    tick: Cell<bool>,
    origin: Cell<Option<Instant>>,
    /// The last seconds-left the battle's view gave, and the wall-clock moment they run out.
    given: Cell<Option<f64>>,
    deadline: Cell<f64>,
}

impl CountMotion {
    /// This frame's count by the wall clock.
    pub fn frame_now(&self, left: Option<f64>, style: Option<Style>) -> Frame {
        let origin = self.origin.get().unwrap_or_else(|| {
            let now = Instant::now();
            self.origin.set(Some(now));
            now
        });
        self.frame(origin.elapsed().as_secs_f64(), left, style)
    }

    /// This frame's count at `now` seconds: `left` seconds to the wave as the battle's view gives them, `style`
    /// none for Classic. The view moves in steps (its tick is the latest the server sent), so each new value sets a
    /// wall-clock deadline and the frames between count down to it smoothly; a value within half a second of the
    /// running deadline only brings it earlier, so the number never steps back up. The count holds at its last
    /// moment until the battle says the wave has come.
    pub fn frame(&self, now: f64, left: Option<f64>, style: Option<Style>) -> Frame {
        let left = left.filter(|l| l.is_finite() && *l > 0.).map(|l| {
            if self.given.get() != Some(l) {
                let target = now + l;
                let running = self.given.get().is_some() && (target - self.deadline.get()).abs() < 0.5;
                self.deadline.set(if running { target.min(self.deadline.get()) } else { target });
                self.given.set(Some(l));
            }
            (self.deadline.get() - now).max(0.001)
        });
        if left.is_none() {
            self.given.set(None);
        }
        // Adding whole seconds to the clock then subtracting it can give
        // just under a whole second. Restore the clock's nanosecond precision
        // for the number only. The ring follows the unrounded time.
        let count = count_of(left.map(|s| (s * 1e9).round() / 1e9));
        let before = self.shown.replace(count);
        if count != before && before.is_some() && count.is_some_and(|n| n <= 3) && style.is_some_and(|s| s.ticks) {
            self.tick.set(true);
        }
        Frame { count, ring: (left.unwrap_or(0.) / WAVE_SECONDS).clamp(0., 1.) as f32 }
    }

    /// Whether a tick is due (the battle plays the spawn display's cue once).
    pub fn take_tick(&self) -> bool {
        self.tick.replace(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The ready screen's count: whole seconds plus one, 1 in the last second, nothing once the wave is due.
    #[test]
    fn the_spawn_wave_count_reads_as_the_games_ready_screen() {
        assert_eq!(count_of(Some(14.99)), Some(15));
        assert_eq!(count_of(Some(7.0)), Some(8));
        assert_eq!(count_of(Some(0.4)), Some(1));
        assert_eq!(count_of(Some(1. / 60.)), Some(1));
        assert_eq!(count_of(Some(0.)), None);
        assert_eq!(count_of(None), None);
        assert_eq!(count_of(Some(f64::NAN)), None);
    }

    #[test]
    fn a_whole_wave_second_survives_adding_it_to_the_clock() {
        let now = 9.000_000_011;
        let motion = CountMotion::default();
        assert_eq!(motion.frame(now, Some(7.), None).count, Some(8));
        assert_eq!(motion.frame(now + 1e-9, Some(7.), None).count, Some(7));
    }

    // The ring is the share of the wave left; the last three seconds tick once each in a style with ticks, never
    // in Classic, never for a count that first appears at 3 or below.
    #[test]
    fn the_ring_drains_and_the_last_three_seconds_tick_once() {
        for style in [None, Some(SUBTLE), Some(LIVELY), Some(BOUNCY)] {
            let motion = CountMotion::default();
            assert_eq!(motion.frame(0., Some(7.5), style), Frame { count: Some(8), ring: 0.5 });
            let mut ticks = 0;
            let (mut now, mut left) = (0., 7.5);
            while left > 0. {
                (now, left) = (now + 1. / 60., left - 1. / 60.);
                motion.frame(now, Some(left), style);
                ticks += u32::from(motion.take_tick());
            }
            assert_eq!(motion.frame(now, None, style), Frame { count: None, ring: 0. });
            assert_eq!(ticks, if style.is_some_and(|s| s.ticks) { 3 } else { 0 }, "{style:?}");
            let late = CountMotion::default();
            late.frame(0., Some(2.5), style);
            assert!(!late.take_tick(), "a count that appears at 3 does not tick");
        }
    }

    // The battle's view gives the seconds left in steps (here every quarter second, a little late): between them
    // the count runs down by the wall clock, never steps back up, reaches its last 200 ms (where the burst plays)
    // and holds there until the battle says the wave has come; a new wave's wait starts afresh.
    #[test]
    fn the_count_runs_smoothly_between_the_battles_steps() {
        let motion = CountMotion::default();
        let mut last = f32::MAX;
        let mut reached_end = false;
        for frame in 0..=180 {
            let now = f64::from(frame) / 60.;
            let step = (now * 4.).floor() / 4.;
            let given = 3. - step + 0.05;
            let ring = motion.frame(now, Some(given), Some(LIVELY)).ring;
            assert!(ring <= last + 1e-6, "frame {frame}: the ring never fills back");
            last = ring;
            reached_end |= ring * 15. * 1000. < LIVELY.burst_ms && ring > 0.;
        }
        assert!(reached_end, "the last moments of the wave are seen");
        assert_eq!(motion.frame(3.1, Some(0.05), Some(LIVELY)).count, Some(1), "holds until the battle says so");
        assert_eq!(motion.frame(3.2, None, Some(LIVELY)).count, None);
        assert_eq!(motion.frame(4., Some(14.), Some(LIVELY)), Frame { count: Some(15), ring: 14. / 15. });
    }

    #[test]
    fn the_switch_names_the_styles() {
        assert_eq!(Style::named("subtle"), Some(SUBTLE));
        assert_eq!(Style::named("bouncy"), Some(BOUNCY));
        assert_eq!(Style::named("loud"), None);
    }
}
