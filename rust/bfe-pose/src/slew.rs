//! How a 2005 turret turns, shared by the simulation and the gunner's preview so both turn it
//! the same way. Each axis has a speed cap and a ramp (how fast its speed may change, rad/s each
//! second). The mouse asks for an angle: the axis turns toward it and stops on it. A stick or the
//! turn keys ask for a speed (-1 to 1 of the cap): the axis turns while they are held and slows
//! to rest within the ramp when they are let go, never turning on afterwards.
//!
//! A turret with yaw stops turns on a line between them, never across the half turn behind it;
//! a free turret is asked at most half a turn, the way the mouse went, so nothing can wind up
//! turns ahead of it.

use std::f64::consts::{PI, TAU};

/// The largest ramp a class may give (rad/s each second): beyond it the arithmetic would overflow.
pub const RAMP_MAX: f64 = 1.0e6;

fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

fn finite_or(x: f64, fallback: f64) -> f64 {
    if x.is_finite() {
        x
    } else {
        fallback
    }
}

fn wrap(a: f64) -> f64 {
    v8math::atan2(v8math::sin(a), v8math::cos(a))
}

/// The usable cap and ramp: none (the axis cannot move) unless both are finite, positive and keep
/// one tick's step finite.
fn usable(top: f64, ramp: f64, dt: f64) -> Option<(f64, f64)> {
    if !(top.is_finite() && top > 0.0 && ramp.is_finite() && ramp > 0.0 && dt.is_finite() && dt > 0.0) {
        return None;
    }
    let ramp = v8math::min(ramp, RAMP_MAX);
    ((top * dt).is_finite() && (ramp * dt).is_finite()).then_some((top, ramp))
}

/// An asked angle on one axis: `left` is what is asked beyond where the axis points. The speed
/// eases toward the most that still stops on the asked angle and moves by at most the ramp; while
/// it still turns the other way it slows at the ramp, and once it turns toward the asked angle it
/// never passes it. Returns the turn made this tick.
pub fn toward(left: &mut f64, speed: &mut f64, top: f64, ramp: f64, dt: f64) -> f64 {
    let Some((top, ramp)) = usable(top, ramp, dt) else {
        *speed = 0.0;
        return 0.0;
    };
    *left = finite_or(*left, 0.0);
    *speed = finite_or(*speed, 0.0);
    let reach = v8math::min(top, v8math::sqrt(2.0 * ramp * v8math::abs(*left)));
    let wanted = if *left > 0.0 {
        reach
    } else if *left < 0.0 {
        -reach
    } else {
        0.0
    };
    *speed += clamp(wanted - *speed, -ramp * dt, ramp * dt);
    let mut turn = *speed * dt;
    // Still turning away from the asked angle: it slows by the ramp, as any turn does.
    let away = (*speed > 0.0 && *left < 0.0) || (*speed < 0.0 && *left > 0.0);
    if !away {
        let (low, high) = if *left < 0.0 {
            (*left, 0.0)
        } else {
            (0.0, *left)
        };
        if turn < low || turn > high {
            turn = clamp(turn, low, high);
            // On the asked angle it is at rest.
            *speed = if turn == *left { 0.0 } else { turn / dt };
        }
    }
    *left -= turn;
    turn
}

/// An asked speed (a stick or keys, -1 to 1 of the cap): the speed moves toward it by at most the
/// ramp. Returns the turn made this tick.
pub fn stick(speed: &mut f64, input: f64, top: f64, ramp: f64, dt: f64) -> f64 {
    let Some((top, ramp)) = usable(top, ramp, dt) else {
        *speed = 0.0;
        return 0.0;
    };
    let wanted = clamp(finite_or(input, 0.0), -1.0, 1.0) * top;
    *speed = finite_or(*speed, 0.0);
    *speed += clamp(wanted - *speed, -ramp * dt, ramp * dt);
    *speed * dt
}

/// A 2005 turret class's turn rule: its speed caps and ramps, and the mouse's gain (the angle a
/// unit of mouse input asks for each second, as the turret turned at rest before).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rule {
    pub yaw_speed: f64,
    pub pitch_speed: f64,
    pub yaw_ramp: f64,
    pub pitch_ramp: f64,
    pub gain: f64,
}

/// A turret's limits: its yaw stops (none: it turns all round), whether that arc runs round the
/// back (kept in 0..2pi), and its pitch stops, up positive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Limits {
    pub yaw: Option<[f64; 2]>,
    pub wrap: bool,
    pub pitch: [f64; 2],
}

/// A turret's turning state: yaw, pitch, their speeds and the yaw and pitch still asked.
pub type State = [f64; 6];

/// Where a yaw stands on its arc's line.
fn on_arc(yaw: f64, wrap_back: bool) -> f64 {
    if wrap_back && yaw < 0.0 {
        yaw + TAU
    } else {
        yaw
    }
}

fn zoomed(zoom: f64) -> f64 {
    if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    }
}

/// Keeps what is asked inside the stops: on an arc's line (never across the back), within half a
/// turn on a free turret, and inside the pitch stops. Anything not finite asks for nothing.
pub fn bound(s: &mut State, limits: &Limits) {
    for v in s.iter_mut() {
        *v = finite_or(*v, 0.0);
    }
    s[4] = match limits.yaw {
        Some([lo, hi]) if lo.is_finite() && hi.is_finite() => {
            let at = on_arc(s[0], limits.wrap);
            clamp(finite_or(clamp(at + s[4], lo, hi) - at, 0.0), -TAU, TAU)
        }
        _ => clamp(s[4], -PI, PI),
    };
    let [plo, phi] = limits.pitch;
    s[5] = if plo.is_finite() && phi.is_finite() {
        clamp(finite_or(clamp(s[1] + s[5], plo, phi) - s[1], 0.0), -TAU, TAU)
    } else {
        clamp(s[5], -PI, PI)
    };
}

/// The mouse for one command: `look` (yaw and pitch, the servo's input units: counts x 60 / 2048,
/// at most 16 a tick) asks for that much more turn, at the zoom.
pub fn ask(s: &mut State, rule: &Rule, limits: &Limits, look: [f64; 2], zoom: f64, dt: f64) {
    if !(dt.is_finite() && dt > 0.0) {
        return;
    }
    let rate = if rule.gain.is_finite() && rule.gain > 0.0 {
        rule.gain
    } else if rule.yaw_speed.is_finite() && rule.yaw_speed > 0.0 {
        rule.yaw_speed
    } else {
        0.0
    };
    let gain = finite_or(rate / zoomed(zoom) * dt, 0.0);
    s[4] = finite_or(s[4], 0.0) + clamp(finite_or(look[0], 0.0), -16.0, 16.0) * gain;
    s[5] = finite_or(s[5], 0.0) + clamp(finite_or(look[1], 0.0), -16.0, 16.0) * gain;
    bound(s, limits);
}

/// One tick of turning: on an axis whose stick or keys are held (`rate` not 0) the speed follows
/// them and nothing stays asked; otherwise the axis turns toward what the mouse asked. The caps
/// are over the zoom.
pub fn tick(s: &mut State, rule: &Rule, limits: &Limits, rate: [f64; 2], zoom: f64, dt: f64) {
    if !(dt.is_finite() && dt > 0.0) {
        return;
    }
    bound(s, limits);
    let zoom = zoomed(zoom);
    let rate = rate.map(|r| clamp(finite_or(r, 0.0), -1.0, 1.0));
    let (yaw_top, pitch_top) = (rule.yaw_speed / zoom, rule.pitch_speed / zoom);
    // Held: the stick's speed; let go with nothing asked: slowing to rest at the ramp; else the
    // mouse's asked angle. An axis whose cap is zero or bad cannot turn and banks nothing.
    let axis = |left: &mut f64, speed: &mut f64, rate: f64, top: f64, ramp: f64| {
        if !(top.is_finite() && top > 0.0) {
            *left = 0.0;
            *speed = 0.0;
            0.0
        } else if rate != 0.0 || (*left == 0.0 && *speed != 0.0) {
            *left = 0.0;
            stick(speed, rate, top, ramp, dt)
        } else {
            toward(left, speed, top, ramp, dt)
        }
    };
    let (yaw, rest) = s.split_at_mut(4);
    let turned = axis(&mut rest[0], &mut yaw[2], rate[0], yaw_top, rule.yaw_ramp);
    let pitched = axis(
        &mut rest[1],
        &mut yaw[3],
        rate[1],
        pitch_top,
        rule.pitch_ramp,
    );
    match limits.yaw {
        Some([lo, hi]) if lo.is_finite() && hi.is_finite() => {
            let raw = on_arc(s[0], limits.wrap) + turned;
            s[0] = clamp(raw, lo, hi);
            if s[0] != raw {
                s[2] = 0.0;
                s[4] = 0.0;
            }
        }
        _ => s[0] = wrap(s[0] + turned),
    }
    let [plo, phi] = limits.pitch;
    let raw = s[1] + pitched;
    s[1] = if plo.is_finite() && phi.is_finite() { clamp(raw, plo, phi) } else { finite_or(raw, 0.0) };
    if s[1] != raw {
        s[3] = 0.0;
        s[5] = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DT: f64 = 1.0 / 60.0;
    const DEG: f64 = PI / 180.0;
    const RULE: Rule = Rule {
        yaw_speed: 1.5,
        pitch_speed: 1.0,
        yaw_ramp: 10.0,
        pitch_ramp: 10.0,
        gain: 3.8,
    };

    fn limits(yaw: Option<[f64; 2]>, wrap: bool) -> Limits {
        Limits {
            yaw,
            wrap,
            pitch: [-20.0 * DEG, 30.0 * DEG],
        }
    }

    fn run(s: &mut State, limits: &Limits, ticks: usize) {
        for _ in 0..ticks {
            tick(s, &RULE, limits, [0.0; 2], 1.0, DT);
        }
    }

    #[test]
    fn a_flick_turns_at_the_cap_and_stops_on_the_asked_angle() {
        let (mut left, mut speed, mut turned, mut ticks, mut fastest) = (0.6, 0.0, 0.0, 0, 0.0_f64);
        while left != 0.0 && ticks < 600 {
            turned += toward(&mut left, &mut speed, 1.5, 10.0, DT);
            let mag = speed.abs();
            if mag > fastest {
                fastest = mag;
            }
            ticks += 1;
        }
        assert!((turned - 0.6).abs() < 1e-12, "{turned}");
        assert!(fastest <= 1.5 + 1e-12, "{fastest}");
        assert!((25..40).contains(&ticks), "{ticks} ticks");
        assert_eq!(toward(&mut left, &mut speed, 1.5, 10.0, DT), 0.0);
        assert_eq!(speed, 0.0);
    }

    #[test]
    fn a_slow_pan_is_followed_tick_by_tick_and_a_stick_ramps_to_its_cap() {
        let (mut left, mut speed) = (0.0, 0.0);
        let mut last = 0.0;
        for _ in 0..120 {
            left += 0.01;
            last = toward(&mut left, &mut speed, 1.5, 10.0, DT);
        }
        assert!((last - 0.01).abs() < 1e-3 && left < 0.02, "{last} {left}");
        let mut speed = 0.0;
        for _ in 0..6 {
            stick(&mut speed, 1.0, 1.5, 10.0, DT);
        }
        assert!((speed - 1.0).abs() < 1e-9, "{speed}");
        for _ in 0..60 {
            stick(&mut speed, 3.0, 1.5, 10.0, DT);
        }
        assert_eq!(speed, 1.5);
    }

    #[test]
    fn a_reversal_slows_at_the_ramp_rather_than_stopping_at_once() {
        // Turning right at the cap, then asked half a radian to the left.
        let (mut left, mut speed) = (-0.5, 1.5);
        toward(&mut left, &mut speed, 1.5, 10.0, DT);
        assert!((speed - (1.5 - 10.0 * DT)).abs() < 1e-12, "{speed}");
        // It goes on slowing at the ramp until it turns back, then reaches the asked angle.
        let mut ticks = 0;
        while left != 0.0 && ticks < 600 {
            let before = speed;
            toward(&mut left, &mut speed, 1.5, 10.0, DT);
            assert!(
                (speed - before).abs() <= 10.0 * DT + 1e-9 || left == 0.0,
                "{before} -> {speed}"
            );
            ticks += 1;
        }
        assert_eq!(left, 0.0);
    }

    #[test]
    fn hostile_numbers_never_reach_the_state() {
        for (top, ramp, dt) in [
            (-1.0, 10.0, DT),
            (1.5, -10.0, DT),
            (1.5, 0.0, DT),
            (0.0, 10.0, DT),
            (f64::NAN, 10.0, DT),
            (1.5, f64::INFINITY, DT),
            (1.5, 1e308, DT),
            (1.5, 10.0, 0.0),
            (1.5, 10.0, -DT),
            (1.5, 10.0, f64::NAN),
        ] {
            let (mut left, mut speed) = (0.3, 0.7);
            let turn = toward(&mut left, &mut speed, top, ramp, dt);
            assert!(
                turn.is_finite() && left.is_finite() && speed.is_finite(),
                "{top} {ramp} {dt}: {turn} {left} {speed}"
            );
            let turn = stick(&mut speed, 1.0, top, ramp, dt);
            assert!(turn.is_finite() && speed.is_finite(), "{top} {ramp} {dt}");
        }
        let mut s: State = [0.0; 6];
        let hostile = Rule {
            yaw_speed: f64::NAN,
            pitch_speed: -3.0,
            yaw_ramp: -1.0,
            pitch_ramp: 1e308,
            gain: f64::INFINITY,
        };
        ask(
            &mut s,
            &hostile,
            &limits(None, false),
            [16.0, 16.0],
            0.0,
            DT,
        );
        tick(
            &mut s,
            &hostile,
            &limits(None, false),
            [0.0, 0.0],
            f64::NAN,
            DT,
        );
        assert!(s.iter().all(|v| v.is_finite()), "{s:?}");
    }

    #[test]
    fn a_wide_arc_turns_on_its_line_and_never_across_the_back() {
        // Stops at -120 and +120 degrees; from near the left stop a flick asks 200 degrees right.
        let arc = limits(Some([-120.0 * DEG, 120.0 * DEG]), false);
        let mut s: State = [-110.0 * DEG, 0.0, 0.0, 0.0, 0.0, 0.0];
        s[4] = 200.0 * DEG;
        bound(&mut s, &arc);
        assert!((s[4] - 200.0 * DEG).abs() < 1e-12, "asked {}", s[4] / DEG);
        run(&mut s, &arc, 600);
        assert!((s[0] - 90.0 * DEG).abs() < 1e-9, "at {}", s[0] / DEG);
        // Asked past the right stop: it stops on it, never wraps to the left one.
        s[4] = 100.0 * DEG;
        run(&mut s, &arc, 600);
        assert!((s[0] - 120.0 * DEG).abs() < 1e-12, "at {}", s[0] / DEG);
    }

    #[test]
    fn a_narrow_arc_pushed_past_its_stop_stays_on_that_stop() {
        let arc = limits(Some([-90.0 * DEG, 90.0 * DEG]), false);
        let mut s: State = [86.0 * DEG, 0.0, 0.0, 0.0, 0.0, 0.0];
        for _ in 0..4 {
            ask(&mut s, &RULE, &arc, [16.0, 0.0], 1.0, DT);
            tick(&mut s, &RULE, &arc, [0.0; 2], 1.0, DT);
        }
        run(&mut s, &arc, 120);
        assert!((s[0] - 90.0 * DEG).abs() < 1e-12, "at {}", s[0] / DEG);
        assert_eq!((s[2], s[4]), (0.0, 0.0));
    }

    #[test]
    fn a_back_facing_arc_turns_on_its_line_from_one_stop_to_the_other() {
        // 120 to 240 degrees, round the back.
        let arc = limits(Some([120.0 * DEG, 240.0 * DEG]), true);
        let mut s: State = [230.0 * DEG, 0.0, 0.0, 0.0, 0.0, 0.0];
        ask(&mut s, &RULE, &arc, [16.0, 0.0], 1.0, DT);
        for _ in 0..10 {
            ask(&mut s, &RULE, &arc, [16.0, 0.0], 1.0, DT);
        }
        run(&mut s, &arc, 600);
        assert!((s[0] - 240.0 * DEG).abs() < 1e-12, "at {}", s[0] / DEG);
        ask(&mut s, &RULE, &arc, [-16.0, 0.0], 1.0, DT);
        for _ in 0..20 {
            ask(&mut s, &RULE, &arc, [-16.0, 0.0], 1.0, DT);
        }
        run(&mut s, &arc, 600);
        assert!((s[0] - 120.0 * DEG).abs() < 1e-12, "at {}", s[0] / DEG);
    }

    #[test]
    fn a_free_turret_is_asked_at_most_half_a_turn() {
        let free = limits(None, false);
        let mut s: State = [0.0; 6];
        // Ten seconds of the most a client can send each tick.
        for _ in 0..600 {
            ask(&mut s, &RULE, &free, [16.0, 0.0], 1.0, DT);
            tick(&mut s, &RULE, &free, [0.0; 2], 1.0, DT);
            assert!(s[4].abs() <= PI, "{}", s[4]);
        }
        // Let go: within one half turn at the cap (plus the ramps) it has stopped.
        let mut ticks = 0;
        while (s[4] != 0.0 || s[2] != 0.0) && ticks < 600 {
            tick(&mut s, &RULE, &free, [0.0; 2], 1.0, DT);
            ticks += 1;
        }
        assert!(ticks as f64 * DT < PI / 1.5 + 0.4, "{ticks} ticks");
    }

    #[test]
    fn a_stick_held_turns_at_the_cap_and_stops_within_the_ramp_when_let_go() {
        let free = limits(None, false);
        let mut s: State = [0.0; 6];
        // Two seconds of full stick (at any sensitivity the input is at most the cap).
        for _ in 0..120 {
            tick(&mut s, &RULE, &free, [5.0, 0.0], 1.0, DT);
        }
        assert!((s[2] - 1.5).abs() < 1e-12 && s[4] == 0.0, "{s:?}");
        // Let go: 1.5 rad/s at 10 rad/s per second is still in under 0.15 s.
        let mut ticks = 0;
        while s[2] != 0.0 && ticks < 600 {
            tick(&mut s, &RULE, &free, [0.0; 2], 1.0, DT);
            ticks += 1;
        }
        assert!(ticks <= 10, "{ticks} ticks");
    }

    #[test]
    fn zero_gain_falls_back_to_yaw_speed_and_zoom_divides_both_gain_and_caps() {
        let free = limits(None, false);
        let fallback = Rule { gain: 0.0, ..RULE };
        let mut s: State = [0.0; 6];
        ask(&mut s, &fallback, &free, [4.0, 0.0], 1.0, DT);
        assert!((s[4] - 4.0 * 1.5 * DT).abs() < 1e-12, "{}", s[4]);
        // Zoom 2 halves both the asked turn and the turning speed cap.
        let mut z: State = [0.0; 6];
        ask(&mut z, &RULE, &free, [16.0, 0.0], 2.0, DT);
        assert!((z[4] - 16.0 * (RULE.gain / 2.0) * DT).abs() < 1e-12, "{}", z[4]);
        for _ in 0..60 {
            tick(&mut z, &RULE, &free, [1.0, 0.0], 2.0, DT);
        }
        assert!((z[2] - RULE.yaw_speed / 2.0).abs() < 1e-12, "{}", z[2]);
        // Huge top/dt and non-finite limits never produce NaN or infinity.
        let (mut left, mut speed) = (1.0, 0.5);
        let turn = toward(&mut left, &mut speed, 1e308, 1e6, 1e308);
        assert!(turn.is_finite() && left.is_finite() && speed.is_finite());
        let bad_limits = Limits { yaw: Some([f64::NAN, f64::INFINITY]), wrap: false, pitch: [f64::NEG_INFINITY, f64::NAN] };
        let mut h: State = [f64::NAN, 0.0, 0.0, 0.0, 1e308, f64::INFINITY];
        ask(&mut h, &Rule { gain: -2.0, ..RULE }, &bad_limits, [16.0, 16.0], 1.0, DT);
        tick(&mut h, &Rule { yaw_speed: 0.0, ..RULE }, &bad_limits, [0.0; 2], 1.0, DT);
        assert!(h.iter().all(|v| v.is_finite()) && h[4] == 0.0, "{h:?}");
    }
}
