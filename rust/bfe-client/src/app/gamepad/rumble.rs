//! Bounded gamepad rumble mixer, watchdog, and gilrs force-feedback sink.
//!
//! Every pulse has an explicit finite duration clamped to [`MAX_PULSE_SECS`],
//! a watchdog silences the motors as soon as no pulse is active, and the gilrs
//! effect handles themselves use a finite [`gilrs::ff::Repeat::For`] safety
//! backstop (never `Repeat::Infinitely`) so the motors still stop if the main
//! loop stalls.
pub(crate) mod events;
mod weapon;
use gilrs::{
    ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Repeat, Replay, Ticks},
    GamepadId, Gilrs,
};
use std::time::{Duration, Instant};

/// Hard upper bound on any single rumble pulse in seconds.
pub(crate) const MAX_PULSE_SECS: f32 = 0.60;
/// Maximum number of overlapping pulses tracked at once.
const MAX_PULSES: usize = 16;
/// A hit keeps the motors this long before the next one replaces it. gilrs
/// applies only the latest level every 50 ms, so a shorter one can be missed.
const MIN_HIT_SECS: f32 = 0.05;
/// While a pulse stays active, refresh the hardware safety backstop this often.
const REFRESH_SECS: f32 = 0.12;
/// Motor backstop for XInput and gilrs (must exceed `REFRESH_SECS` plus one
/// 50 ms gilrs FF server tick, and must never be `Repeat::Infinitely`).
pub(super) const SAFETY_BACKSTOP_MS: u32 = 300;
/// Base magnitude for gilrs strong/weak handles. Chosen below `u16::MAX` so even
/// light rumble (~1% motor power) stays above gilrs's 0.05 attenuation cutoff
/// while full strength scales cleanly up to `u16::MAX`.
const BASE_MAGNITUDE: u16 = 0x1000;
/// Wait slightly longer than gilrs's 50 ms FF server tick on shutdown ONLY when
/// motors were actively running, so the stop reaches evdev / Windows.Gaming.Input
/// before process exit.
const SHUTDOWN_FLUSH_MS: u32 = 65;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Motors {
    pub strong: u16,
    pub weak: u16,
}

impl Motors {
    pub const ZERO: Self = Self { strong: 0, weak: 0 };

    pub fn is_zero(self) -> bool {
        self.strong == 0 && self.weak == 0
    }

    pub fn scaled(self, gain: f32) -> Self {
        if !gain.is_finite() || gain <= 0.0 {
            return Self::ZERO;
        }
        let g = gain.min(1.0);
        let scale = |m: u16| (f32::from(m) * g).round().clamp(0.0, f32::from(u16::MAX)) as u16;
        Self {
            strong: scale(self.strong),
            weak: scale(self.weak),
        }
    }

    fn max(self, other: Self) -> Self {
        Self {
            strong: self.strong.max(other.strong),
            weak: self.weak.max(other.weak),
        }
    }
}

pub(super) trait RumbleSink {
    fn write(&mut self, motors: Motors);
}

#[derive(Clone, Copy, Debug)]
enum Source {
    Steady(Motors),
    /// A hit and how long it has played.
    Hit(Motors, f32),
    Fire(Motors),
    Recoil(weapon::Recoil, f32),
    Charge(Motors),
}

#[derive(Clone, Copy, Debug)]
struct Pulse {
    source: Source,
    remaining_s: f32,
}

/// Pure, time-driven rumble scheduler and watchdog.
pub(super) struct RumbleMixer {
    pulses: Vec<Pulse>,
    gain: f32,
    watchdog_s: f32,
    since_write_s: f32,
    last_written: Motors,
    /// True once any non-zero write has been issued since the last explicit zero write.
    needs_zero: bool,
}

impl Default for RumbleMixer {
    fn default() -> Self {
        Self {
            pulses: Vec::with_capacity(MAX_PULSES),
            gain: 1.0,
            watchdog_s: 0.0,
            since_write_s: 0.0,
            last_written: Motors::ZERO,
            needs_zero: false,
        }
    }
}

impl RumbleMixer {
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Enqueues a bounded rumble pulse. Non-finite, zero-length, or zero-strength
    /// requests are ignored; durations above [`MAX_PULSE_SECS`] are clamped.
    pub fn push(&mut self, motors: Motors, duration_secs: f32) {
        if !motors.is_zero() {
            self.enqueue(Source::Steady(motors), duration_secs);
        }
    }

    // A charge is a current observation, never a tail of queued pulses.
    // A missed update also expires under the ordinary pulse watchdog.
    fn set_charge(&mut self, motors: Motors) {
        self.pulses
            .retain(|p| !matches!(p.source, Source::Charge(_)));
        if !motors.is_zero() {
            self.enqueue(Source::Charge(motors), MAX_PULSE_SECS);
        }
    }

    /// Ends each running hit after its shortest time, to make room for the next.
    fn end_hits(&mut self) {
        for pulse in &mut self.pulses {
            if let Source::Hit(_, elapsed) = pulse.source {
                pulse.remaining_s = pulse.remaining_s.min(MIN_HIT_SECS - elapsed);
            }
        }
        self.pulses.retain(|p| p.remaining_s > 0.0);
    }

    fn enqueue(&mut self, source: Source, duration_secs: f32) {
        if self.gain <= 0.0 || !duration_secs.is_finite() || duration_secs <= 0.0 {
            return;
        }
        let remaining_s = duration_secs.min(MAX_PULSE_SECS);
        if self.pulses.len() >= MAX_PULSES {
            if let Some((idx, _)) = self
                .pulses
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    matches!(source, Source::Hit(..)) || !matches!(p.source, Source::Hit(..))
                })
                .min_by(|(_, a), (_, b)| a.remaining_s.total_cmp(&b.remaining_s))
            {
                self.pulses[idx] = Pulse {
                    source,
                    remaining_s,
                };
            } else {
                return;
            }
        } else {
            self.pulses.push(Pulse {
                source,
                remaining_s,
            });
        }
        self.watchdog_s = self.watchdog_s.max(remaining_s).min(MAX_PULSE_SECS);
    }

    fn clear_pulses(&mut self) {
        self.pulses.clear();
        self.watchdog_s = 0.0;
    }

    /// Replaces any running pulses with one bounded pulse (used for death so prior
    /// cues stop immediately and one firm pulse plays before silence).
    pub fn replace_with(&mut self, motors: Motors, duration_secs: f32) {
        self.clear_pulses();
        self.push(motors, duration_secs);
    }

    /// Advances active pulses and watchdog timers by `dt_secs` without writing yet.
    pub fn advance(&mut self, dt_secs: f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        for pulse in &mut self.pulses {
            pulse.remaining_s -= dt_secs;
            if let Source::Recoil(_, elapsed) | Source::Hit(_, elapsed) = &mut pulse.source {
                *elapsed += dt_secs;
            }
        }
        self.pulses.retain(|p| p.remaining_s > 0.0);
        self.watchdog_s = (self.watchdog_s - dt_secs).max(0.0);
        if !self.last_written.is_zero() {
            self.since_write_s += dt_secs;
        }
    }

    /// Computes the current target motor levels and flushes changes or watchdog
    /// silence to `sink`.
    pub fn sync(&mut self, sink: &mut dyn RumbleSink) {
        let desired = if self.gain <= 0.0 || self.watchdog_s <= 0.0 || self.pulses.is_empty() {
            self.clear_pulses();
            Motors::ZERO
        } else {
            // A strong authored buzz must not mask an incoming hit. Its
            // envelope continues to age while the hit has priority.
            let mut steady = Motors::ZERO;
            let mut weapon = Motors::ZERO;
            let mut hit = false;
            for pulse in &self.pulses {
                match pulse.source {
                    Source::Steady(m) => steady = steady.max(m),
                    Source::Hit(m, _) => {
                        hit = true;
                        steady = steady.max(m);
                    }
                    Source::Recoil(curve, elapsed) => weapon = weapon.max(curve.sample(elapsed)),
                    Source::Charge(m) | Source::Fire(m) => weapon = weapon.max(m),
                }
            }
            (if hit { steady } else { steady.max(weapon) }).scaled(self.gain)
        };

        if desired.is_zero() {
            if !self.last_written.is_zero() || self.needs_zero {
                sink.write(Motors::ZERO);
                self.last_written = Motors::ZERO;
                self.needs_zero = false;
                self.since_write_s = 0.0;
            }
        } else if desired != self.last_written || self.since_write_s >= REFRESH_SECS {
            sink.write(desired);
            self.last_written = desired;
            self.needs_zero = true;
            self.since_write_s = 0.0;
        }
    }

    /// Advances time and flushes the resulting motor state in one step.
    #[cfg(test)]
    pub fn step(&mut self, dt_secs: f32, sink: &mut dyn RumbleSink) {
        self.advance(dt_secs);
        self.sync(sink);
    }

    /// Clears all pending pulses and forces the motors to zero if they were running.
    pub fn silence(&mut self, sink: &mut dyn RumbleSink) {
        self.clear_pulses();
        self.since_write_s = 0.0;
        if !self.last_written.is_zero() || self.needs_zero {
            sink.write(Motors::ZERO);
            self.last_written = Motors::ZERO;
            self.needs_zero = false;
        }
    }

    /// Resets local state after the physical device was disconnected or replaced.
    pub fn reset(&mut self) {
        self.clear_pulses();
        self.since_write_s = 0.0;
        self.last_written = Motors::ZERO;
        self.needs_zero = false;
    }

    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.pulses.len()
    }
}

/// Bounded `Replay` schedule for the gilrs safety backstop: `with_delay == play_for`
/// ensures that gilrs's off-by-one tick on `Repeat::For` completion evaluates to 0.0
/// rather than wrapping back to full magnitude.
fn safety_replay() -> Replay {
    let ticks = Ticks::from_ms(SAFETY_BACKSTOP_MS);
    Replay {
        after: Ticks::from_ms(0),
        play_for: ticks,
        with_delay: ticks,
    }
}

/// Bounded repeat policy for every gilrs effect handle (never `Repeat::Infinitely`).
fn safety_repeat() -> Repeat {
    Repeat::For(Ticks::from_ms(SAFETY_BACKSTOP_MS))
}

fn gain_for(magnitude: u16) -> f32 {
    f32::from(magnitude) / f32::from(BASE_MAGNITUDE)
}

fn build_bounded_effect(
    gilrs: &mut Gilrs,
    id: GamepadId,
    kind: BaseEffectType,
) -> Option<Effect> {
    let base = BaseEffect {
        kind,
        scheduling: safety_replay(),
        ..Default::default()
    };
    EffectBuilder::new()
        .add_effect(base)
        .repeat(safety_repeat())
        .gamepads(&[id])
        .finish(gilrs)
        .ok()
}

pub(super) struct GilrsEffects {
    pad: GamepadId,
    strong: Effect,
    weak: Effect,
    active: bool,
    last_stop: Option<Instant>,
}

impl GilrsEffects {
    fn open(gilrs: &mut Gilrs, id: GamepadId) -> Option<Self> {
        if !gilrs.gamepad(id).is_ff_supported() {
            return None;
        }
        let strong = build_bounded_effect(
            gilrs,
            id,
            BaseEffectType::Strong {
                magnitude: BASE_MAGNITUDE,
            },
        )?;
        let weak = build_bounded_effect(
            gilrs,
            id,
            BaseEffectType::Weak {
                magnitude: BASE_MAGNITUDE,
            },
        )?;
        Some(Self {
            pad: id,
            strong,
            weak,
            active: false,
            last_stop: None,
        })
    }

    pub fn stop_now(&mut self) {
        let was_active = self.active;
        let _ = self.strong.set_gain(0.0);
        let _ = self.strong.stop();
        let _ = self.weak.set_gain(0.0);
        let _ = self.weak.stop();
        self.active = false;
        if was_active {
            self.last_stop = Some(Instant::now());
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    fn apply(&mut self, motors: Motors) {
        let was_active = self.active;
        if motors.strong > 0 {
            let _ = self.strong.set_gain(gain_for(motors.strong));
            let _ = self.strong.play();
        } else {
            let _ = self.strong.set_gain(0.0);
            let _ = self.strong.stop();
        }
        if motors.weak > 0 {
            let _ = self.weak.set_gain(gain_for(motors.weak));
            let _ = self.weak.play();
        } else {
            let _ = self.weak.set_gain(0.0);
            let _ = self.weak.stop();
        }
        self.active = !motors.is_zero();
        if self.active {
            self.last_stop = None;
        } else if was_active {
            self.last_stop = Some(Instant::now());
        }
    }
}

impl Drop for GilrsEffects {
    fn drop(&mut self) {
        self.stop_now();
    }
}

pub(super) struct GilrsSink<'a> {
    pub gilrs: &'a mut Gilrs,
    pub seat: Option<GamepadId>,
    pub effects: &'a mut Option<GilrsEffects>,
}

impl RumbleSink for GilrsSink<'_> {
    fn write(&mut self, motors: Motors) {
        if motors.is_zero() {
            if let Some(fx) = self.effects.as_mut() {
                fx.stop_now();
            }
            return;
        }
        let Some(id) = self.seat else {
            return;
        };
        if self.effects.as_ref().map(|fx| fx.pad) != Some(id) {
            if let Some(mut old) = self.effects.take() {
                old.stop_now();
            }
            *self.effects = GilrsEffects::open(self.gilrs, id);
        }
        if let Some(fx) = self.effects.as_mut() {
            fx.apply(motors);
        }
    }
}

/// Flushes a final zero stop on shutdown if the motors were running (or just
/// stopped within one gilrs FF tick) so the FF worker thread delivers `(0, 0)`
/// before process exit.
pub(super) fn flush_shutdown(effects: &mut Option<GilrsEffects>) {
    let flush = Duration::from_millis(SHUTDOWN_FLUSH_MS.into());
    let wait = if let Some(mut fx) = effects.take() {
        let was_active = fx.is_active();
        let recent_stop = fx.last_stop;
        fx.stop_now();
        if was_active {
            Some(flush)
        } else {
            recent_stop.and_then(|stopped| flush.checked_sub(stopped.elapsed()))
        }
    } else {
        None
    };
    if let Some(delay) = wait {
        std::thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeSink {
        now_ms: u32,
        writes: Vec<(u32, Motors)>,
    }

    impl FakeSink {
        fn last(&self) -> Option<(u32, Motors)> {
            self.writes.last().copied()
        }
    }

    impl RumbleSink for FakeSink {
        fn write(&mut self, motors: Motors) {
            self.writes.push((self.now_ms, motors));
        }
    }

    fn advance_and_step(mixer: &mut RumbleMixer, sink: &mut FakeSink, dt_ms: u32) {
        sink.now_ms = sink.now_ms.saturating_add(dt_ms);
        mixer.step(dt_ms as f32 / 1000.0, sink);
    }

    // Invented sequences of pulses: after every burst, overlap, spam or extreme
    // duration request, the last write to the sink is zero within the bounded pulse length.
    #[test]
    fn every_pulse_sequence_ends_in_zero_within_the_pulse_length() {
        let shot = Motors {
            strong: 0x2600,
            weak: 0x3600,
        };
        let heavy = Motors {
            strong: 0xC000,
            weak: 0x5000,
        };
        let sequences: &[&[(u32, Motors, f32)]] = &[
            // Single trigger pull (65 ms)
            &[(0, shot, 0.065)],
            // Rapid overlapping fire + heavy hit
            &[
                (0, shot, 0.065),
                (30, heavy, 0.180),
                (50, shot, 0.065),
                (90, shot, 0.065),
            ],
            // Excessive/infinite/NaN durations must be clamped or ignored, never stuck
            &[
                (0, heavy, 999.0),
                (10, shot, f32::INFINITY),
                (20, shot, f32::NAN),
                (30, shot, -1.0),
            ],
            // Flooding more than MAX_PULSES overlapping pulses
            &[
                (0, shot, 0.08),
                (5, shot, 0.08),
                (10, shot, 0.08),
                (15, shot, 0.08),
                (20, shot, 0.08),
                (25, shot, 0.08),
                (30, shot, 0.08),
                (35, shot, 0.08),
                (40, shot, 0.08),
                (45, shot, 0.08),
                (50, shot, 0.08),
                (55, shot, 0.08),
                (60, shot, 0.08),
                (65, shot, 0.08),
                (70, shot, 0.08),
                (75, shot, 0.08),
                (80, heavy, 0.12),
                (85, shot, 0.08),
            ],
        ];

        for seq in sequences {
            let mut mixer = RumbleMixer::default();
            let mut sink = FakeSink::default();
            let mut max_end_ms = 0u32;
            let mut cursor = 0usize;

            for tick in 0..200u32 {
                let t = tick * 10;
                sink.now_ms = t;
                if tick > 0 {
                    mixer.advance(0.010);
                }
                while cursor < seq.len() && seq[cursor].0 <= t {
                    let (at, motors, dur) = seq[cursor];
                    mixer.push(motors, dur);
                    if dur.is_finite() && dur > 0.0 && !motors.is_zero() {
                        let bounded_ms = (dur.min(MAX_PULSE_SECS) * 1000.0).ceil() as u32;
                        max_end_ms = max_end_ms.max(at + bounded_ms);
                    }
                    cursor += 1;
                }
                mixer.sync(&mut sink);
            }

            assert!(
                sink.writes.iter().any(|(_, m)| !m.is_zero()),
                "sequence never triggered rumble"
            );
            let (stop_ms, last_motors) = sink.last().expect("at least one write");
            assert_eq!(last_motors, Motors::ZERO, "rumble stayed non-zero: {:?}", sink.writes);
            assert!(
                stop_ms <= max_end_ms + 20,
                "zero write arrived too late: stop_ms={stop_ms}, max_end_ms={max_end_ms}"
            );
            assert_eq!(mixer.active_count(), 0);
        }
    }

    // A frame hitch longer than a pulse expires the pulse and silences the pad at once;
    // the watchdog also clears any residual non-zero output when no pulse is active.
    #[test]
    fn watchdog_silences_after_frame_hitch_or_empty_queue() {
        let mut mixer = RumbleMixer::default();
        let mut sink = FakeSink::default();
        let shot = Motors {
            strong: 0x2600,
            weak: 0x3600,
        };
        mixer.push(shot, 0.065);
        mixer.sync(&mut sink);
        assert_eq!(sink.last(), Some((0, shot)));

        // Simulate a 250 ms frame hitch: the 65 ms pulse must immediately stop.
        advance_and_step(&mut mixer, &mut sink, 250);
        assert_eq!(sink.last(), Some((250, Motors::ZERO)));

        // Even if the watchdog expires while pulses were somehow still queued, output goes to zero.
        mixer.push(shot, 0.200);
        mixer.sync(&mut sink);
        assert_eq!(sink.last(), Some((250, shot)));
        mixer.watchdog_s = 0.0;
        mixer.sync(&mut sink);
        assert_eq!(sink.last(), Some((250, Motors::ZERO)));
        assert_eq!(mixer.active_count(), 0);
    }

    // Every interruption (pause, death, leaving a battle, focus loss, quit, disconnect,
    // vibration disabled) forces an immediate zero write while a pulse is running.
    #[test]
    fn silence_forces_zero_on_every_lifecycle_interruption() {
        let hit = Motors {
            strong: 0x7000,
            weak: 0x4000,
        };
        for reason in [
            "pause",
            "death",
            "leave_battle",
            "battle_end",
            "focus_loss",
            "quit",
            "disconnect",
            "vibration_off",
        ] {
            let mut mixer = RumbleMixer::default();
            let mut sink = FakeSink::default();
            mixer.push(hit, 0.300);
            mixer.sync(&mut sink);
            assert_eq!(sink.last(), Some((0, hit)), "{reason}: expected active pulse");

            sink.now_ms = 20;
            if reason == "vibration_off" {
                mixer.set_gain(0.0);
                mixer.sync(&mut sink);
            } else {
                mixer.silence(&mut sink);
            }
            assert_eq!(
                sink.last(),
                Some((20, Motors::ZERO)),
                "{reason}: must write zero immediately"
            );
            // Subsequent ticks remain silent with no spurious writes.
            let count_after_stop = sink.writes.len();
            advance_and_step(&mut mixer, &mut sink, 100);
            assert_eq!(sink.writes.len(), count_after_stop, "{reason}: stayed quiet");
        }
    }

    // Long valid pulses refresh the gilrs safety backstop before it expires, then still
    // terminate cleanly with an explicit zero write.
    #[test]
    fn long_pulse_refreshes_backstop_and_still_ends_in_zero() {
        let mut mixer = RumbleMixer::default();
        let mut sink = FakeSink::default();
        let rumble = Motors {
            strong: 0x9000,
            weak: 0x6000,
        };
        mixer.push(rumble, 0.400);
        mixer.sync(&mut sink);
        for _ in 0..45 {
            advance_and_step(&mut mixer, &mut sink, 10);
        }
        let active_writes = sink.writes.iter().filter(|(_, m)| *m == rumble).count();
        assert!(active_writes >= 3, "expected periodic backstop refreshes, got {active_writes}");
        let (stop_ms, last) = sink.last().unwrap();
        assert_eq!(last, Motors::ZERO);
        assert!((390..=420).contains(&stop_ms), "unexpected stop time {stop_ms} ms");
    }

    // Guards against the preview 395 bug: gilrs's EffectBuilder defaults to Repeat::Infinitely
    // with zero delay, which locked motors on forever after a single play().
    #[test]
    fn gilrs_safety_backstop_is_bounded_and_never_infinite() {
        assert_ne!(safety_repeat(), Repeat::Infinitely);
        let replay = safety_replay();
        assert!(replay.play_for >= Ticks::from_ms(150));
        assert!(
            replay.with_delay >= replay.play_for,
            "delay must cover gilrs's completion tick so it evaluates to 0.0"
        );
        // Check gain scaling stays above gilrs's 0.05 cutoff even for light pulses.
        assert!(gain_for(0x0400) >= 0.05);
        assert!((gain_for(0x2600) * f32::from(BASE_MAGNITUDE) - f32::from(0x2600u16)).abs() < 1.0);
        assert!((gain_for(u16::MAX) * f32::from(BASE_MAGNITUDE) - f32::from(u16::MAX)).abs() < 1.0);
    }
}
