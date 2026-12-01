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

/// A server battle's spawn wave: every team spawns every 15 seconds (the 2005 game's
/// network rule). The ring reads the seconds left against it.
pub const WAVE_SECONDS: f64 = 15.;

/// One way of moving the count (the names lane reticle2's Enhanced reticle uses).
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
}

impl CountMotion {
    /// This frame's count: `left` seconds to the wave, `style` none for Classic.
    pub fn frame(&self, left: Option<f64>, style: Option<Style>) -> Frame {
        let count = count_of(left);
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

    // The ring is the share of the wave left; the last three seconds tick once each in a style with ticks, never
    // in Classic, never for a count that first appears at 3 or below.
    #[test]
    fn the_ring_drains_and_the_last_three_seconds_tick_once() {
        for style in [None, Some(SUBTLE), Some(LIVELY), Some(BOUNCY)] {
            let motion = CountMotion::default();
            assert_eq!(motion.frame(Some(7.5), style), Frame { count: Some(8), ring: 0.5 });
            let mut ticks = 0;
            let mut left = 7.5;
            while left > 0. {
                left -= 1. / 60.;
                motion.frame(Some(left), style);
                ticks += u32::from(motion.take_tick());
            }
            assert_eq!(motion.frame(None, style), Frame { count: None, ring: 0. });
            assert_eq!(ticks, if style.is_some_and(|s| s.ticks) { 3 } else { 0 }, "{style:?}");
            let late = CountMotion::default();
            late.frame(Some(2.5), style);
            assert!(!late.take_tick(), "a count that appears at 3 does not tick");
        }
    }

    #[test]
    fn the_switch_names_the_styles() {
        assert_eq!(Style::named("subtle"), Some(SUBTLE));
        assert_eq!(Style::named("bouncy"), Some(BOUNCY));
        assert_eq!(Style::named("loud"), None);
    }
}
