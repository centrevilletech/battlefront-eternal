//! The AI input step for a bot in a seat (src/ai/classic/vehicles/
//! steering.js): the controller's movement request and aim become the
//! vehicle's analogs, per family, as the 2004 game's AI input consumers do.

use std::f64::consts::PI;

use three::Vector3;
use v8math::{abs, asin, atan2, cos, hypot, hypot3, max, min, sin};

use super::orbit::{orbit_steer, OrbitResult};
use super::world::{kind, num, Obj, Orbit, PilotEnv, Request, Steer, Stick, UnitView, World};

const WALKER_HOLD: f64 = 7.5;
const WALKER_PRESS: f64 = 3.0;
const WALKER_STUCK_RADIUS: f64 = 10.0;
/// 2005: the pace (m/s) a walker frees itself at, and the longest it backs off (s). A tauntaun backs as fast as it
/// runs (20 m/s): turning as it went took it 80 m back, and against a wall, unable to turn, it backed for good.
const WALKER_FREE_PACE: f64 = 4.0;
const WALKER_BACK_TIME: f64 = 3.0;
/// 2005: how far ahead a small walker looks for something in its way, half the width it needs, and how far beside
/// what it finds it heads (m).
const WALKER_LOOK: f64 = 10.0;
const WALKER_HALF_WIDTH: f64 = 0.7;
const WALKER_ASIDE: f64 = 2.0;
/// Enhanced, 2005: how far behind a hover backing off its footprint is set down,
/// the deepest drop to a floor there that still carries it, how high above its
/// own floor that floor is looked for from, and how far below it the floor it
/// stands on is looked for.
const BACK_LOOK: f64 = 4.0;
const LEDGE_DROP: f64 = 2.0;
const LEDGE_RISE: f64 = 2.5;
const FLOOR_REACH: f64 = 6.0;
const REQUEST_LIFE: f64 = 0.5;
const UP: Vector3 = Vector3::new(0.0, 1.0, 0.0);
const DOWN: Vector3 = Vector3::new(0.0, -1.0, 0.0);

/// `Math.cos((5 * Math.PI) / 180)`, with V8's cos.
fn cos5() -> f64 {
    cos((5.0 * PI) / 180.0)
}

/// sign(0) = +1, as the 2004 game's.
fn sign(v: f64) -> f64 {
    if v < 0.0 {
        -1.0
    } else {
        1.0
    }
}

/// `x || d` for a number.
fn or(x: Option<f64>, d: f64) -> f64 {
    match x {
        Some(v) if v != 0.0 && !v.is_nan() => v,
        _ => d,
    }
}

/// What the steering's environment carries (analogs' `env`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Env {
    pub now: f64,
    pub has_path: bool,
    pub status: f64,
    pub min_fly_height: f64,
    pub max_fly_height: f64,
    /// The controller whose seat this is (the walker's replan reaches it).
    pub controller: Option<Obj>,
    /// Whether that controller heads for an objective (its OBJECTIVE state): a 2005 bot boosts its hover or
    /// walker then, as the 2005 unit controller does in its state 3.
    pub objective: bool,
}

/// steerState(unit): the control's bag, made whole the
/// first time.
pub fn steer_state<W: World + ?Sized, R>(w: &mut W, control: Obj, f: impl FnOnce(&mut Steer) -> R) -> R {
    w.edit_steer(control, |slot| f(slot.get_or_insert_with(Steer::full)))
}

/// arrivalRadius(unit).
pub fn arrival_radius(unit: &UnitView) -> f64 {
    let k = unit.kind;
    if k == 0.0 || k == 1.0 {
        return 1.0;
    }
    if k == kind::HOVER {
        return 0.5 * unit.class.as_ref().and_then(|c| c.forward_speed).unwrap_or(0.0);
    }
    4.0
}

/// bodyForward(unit, out).
fn body_forward(unit: &UnitView) -> Vector3 {
    let yaw = unit.body_yaw;
    let mut out = Vector3::new(sin(yaw), 0.0, cos(yaw));
    if out.length_sq() < 0.0001 {
        out.set(1.0, 0.0, 0.0);
    }
    *out.normalize()
}

/// translate's answer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Move {
    pub forward: f64,
    pub right: f64,
    pub near: bool,
}

/// translate(unit, request, maxForward, maxStrafe, hasPath, out).
pub fn translate(unit: &UnitView, request: Option<&Request>, max_forward: f64, max_strafe: f64, has_path: bool) -> Move {
    let mut out = Move::default();
    let Some(request) = request.filter(|r| r.valid) else { return out };
    let p = unit.position;
    let mut d = Vector3::new(request.steering_target.x - p.x, 0.0, request.steering_target.z - p.z);
    if abs(d.x) < 0.0001 && abs(d.z) < 0.0001 {
        out.near = true;
        return out;
    }
    let r = arrival_radius(unit);
    let dist = d.length();
    let near = dist * dist < r * r;
    out.near = near;
    if near && !has_path && unit.kind == kind::WALKER {
        return out;
    }
    let s = if near && !has_path { min(max(dist / r, 0.0), 1.0) } else { 1.0 };
    d.divide_scalar(dist);
    let fwd = body_forward(unit);
    let a = fwd.x * d.x + fwd.z * d.z;
    let b = -(fwd.z * d.x - fwd.x * d.z);
    if max_strafe > 0.0001 {
        let u = a / max_forward;
        let v = b / max_strafe;
        let m = or(Some(max(abs(u), abs(v))), 1.0);
        out.forward = (u / m) * s;
        out.right = (v / m) * s;
    } else {
        out.forward = min(max(a, 0.0), 1.0) * s;
        out.right = 0.0;
    }
    if unit.kind == kind::WALKER && !near && a < cos5() {
        out.forward = 0.0;
    }
    out
}

/// facingPoint(unit, request, aim, near, maxStrafe, out).
fn facing_point(unit: &UnitView, request: Option<&Request>, aim: Option<&Vector3>, near: bool, max_strafe: f64) -> Vector3 {
    let valid = request.is_some_and(|r| r.valid);
    let use_aim = max_strafe > 0.0001 || !valid || near;
    if use_aim {
        if let Some(aim) = aim {
            return *aim;
        }
        if valid && !near {
            let r = request.unwrap();
            let mut q = Vector3::new(r.steering_target.x - unit.position.x, 0.0, r.steering_target.z - unit.position.z);
            if q.length_sq() > 1e-8 {
                q.normalize();
                return *unit.position.clone().add_scaled_vector(&q, 30.0);
            }
        }
        let fwd = body_forward(unit);
        return *unit.position.clone().add_scaled_vector(&fwd, 30.0);
    }
    request.unwrap().steering_target
}

/// nonlinearYaw(unit, point).
pub fn nonlinear_yaw(unit: &UnitView, point: &Vector3) -> f64 {
    let mut q = Vector3::default();
    q.sub_vectors(point, &unit.position);
    q.y = 0.0;
    let fwd = body_forward(unit);
    let right = Vector3::new(-fwd.z, 0.0, fwd.x);
    let length = hypot(q.x, q.z);
    if length < 1e-9 {
        return 0.0;
    }
    q.divide_scalar(length);
    let mut s = q.x * right.x + q.z * right.z;
    let ahead = q.x * fwd.x + q.z * fwd.z;
    if ahead < 0.0 {
        s = sign(s);
    }
    let rate = unit.class.as_ref().and_then(|c| c.turn_rate).unwrap_or(2.0);
    let g = 4.5 - min(max(rate, 1.0), 3.0);
    let t = min(max(g * s, -1.0), 1.0);
    sign(t) * t * t
}

/// nonlinearPitch(unit, point).
pub fn nonlinear_pitch<W: World + ?Sized>(w: &mut W, unit: &UnitView, point: &Vector3) -> f64 {
    let origin = w.origin(unit.obj);
    let mut q = Vector3::default();
    q.sub_vectors(point, &origin);
    let length = q.length();
    if length < 1e-9 {
        return 0.0;
    }
    let fwd = w.forward(unit.obj);
    let mut right = Vector3::default();
    right.cross_vectors(&fwd, &UP);
    if right.length_sq() < 1e-9 {
        return 0.0;
    }
    right.normalize();
    let mut p = Vector3::default();
    p.cross_vectors(&right, &fwd).normalize();
    let s = (q.x * p.x + q.y * p.y + q.z * p.z) / length;
    let rate = unit.class.as_ref().and_then(|c| c.pitch_rate).unwrap_or(1.0);
    let g = 5.0 - min(max(rate, 1.0), 3.0);
    let t = min(max(g * s, -1.0), 1.0);
    sign(t) * t * t
}

/// linearAim's answer (`angles`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Angles {
    pub turn: f64,
    pub pitch: f64,
}

/// linearAim(unit, point, dt, yawRate, pitchRate, fast, out).
pub fn linear_aim<W: World + ?Sized>(w: &mut W, unit: &UnitView, point: &Vector3, dt: f64, yaw_rate: f64, pitch_rate: f64, fast: bool) -> Angles {
    let mut out = Angles::default();
    let origin = w.origin(unit.obj);
    let mut q = Vector3::default();
    q.sub_vectors(point, &origin);
    let flat = hypot(q.x, q.z);
    let fwd = w.forward(unit.obj);
    let (fx, fz) = (fwd.x, fwd.z);
    let fl = or(Some(hypot(fx, fz)), 1.0);
    if flat > 1e-6 {
        let err = -((fz / fl) * (q.x / flat) - (fx / fl) * (q.z / flat));
        let limit = if fast { 2.0 } else { 1.0 };
        let rate = yaw_rate * dt;
        out.turn = max(-limit, min(limit, if rate > 0.0 { err / rate } else { 0.0 }));
    } else {
        out.turn = 0.0;
    }
    let ahead = q.x * fwd.x + q.y * fwd.y + q.z * fwd.z;
    if ahead <= 0.0 {
        out.pitch = 0.0;
        return out;
    }
    let want = atan2(q.y, flat);
    let have = asin(max(-1.0, min(1.0, fwd.y)));
    let rate = pitch_rate * dt;
    out.pitch = max(-1.0, min(1.0, if rate > 0.0 { sin(want - have) / rate } else { 0.0 }));
    out
}

/// The facing choice's "already arrived".
fn arrived(m: &Move, env: &Env) -> bool {
    m.near && !env.has_path
}

/// hoverInput(unit, request, aim, dt, env, out).
pub fn hover_input<W: World + ?Sized>(w: &mut W, unit: &UnitView, request: Option<&Request>, aim: Option<&Vector3>, dt: f64, env: &Env, out: &mut Stick) {
    let c = unit.class.clone().unwrap_or_default();
    steer_state(w, unit.obj, |_| ());
    let mut factor = 1.0;
    let mut req = request.copied();
    let huge = c.ai_size_type.as_deref().unwrap_or("").eq_ignore_ascii_case("huge");
    if let (Some(r), false) = (request.filter(|r| r.valid), huge) {
        let v = unit.velocity;
        let d_len = 1.5 * hypot3(v.x, v.y, v.z);
        if d_len > 5.0 {
            let mut d = Vector3::new(r.steering_target.x - unit.position.x, 0.0001, r.steering_target.z - unit.position.z);
            d.normalize();
            let right = Vector3::new(-d.z, 0.0, d.x);
            let mut p = unit.position;
            p.add(&UP);
            let body = unit.vehicle.and_then(|h| w.hull(h).body);
            if let Some(hit) = w.cast(&p, &d, d_len, body) {
                // avoidRequest.copyFrom(request): the request's own fields.
                let mut avoid = Request { blend: None, throttle: None, ..*r };
                let side = if hit.normal.x * right.x + hit.normal.z * right.z > 0.0 { 1.0 } else { -1.0 };
                avoid.steering_target.add_scaled_vector(&right, side * 0.25 * d_len);
                req = Some(avoid);
                factor = 0.5;
            }
        }
    }
    let strafe = c.strafe_speed.unwrap_or(0.0);
    let m = translate(unit, req.as_ref(), or(c.forward_speed, 1.0), strafe, env.has_path);
    let aim_point = facing_point(unit, req.as_ref(), aim, arrived(&m, env), strafe);
    out.forward = m.forward;
    out.right = m.right;
    out.turn = nonlinear_yaw(unit, &aim_point);
    out.pitch = match aim {
        Some(a) => nonlinear_pitch(w, unit, a),
        None => 0.0,
    };
    let moving_turn_at = steer_state(w, unit.obj, |st| num(st.moving_turn_at));
    if c.moving_turn_only == Some(true) && env.now <= moving_turn_at + REQUEST_LIFE && abs(out.turn) > 0.0001 {
        out.forward = if out.forward < 0.0 { min(-0.5, out.forward) } else { max(0.5, out.forward) };
    }
    out.forward *= factor;
    let enhanced = w.uses_swbf2() && w.uses_enhanced();
    let valid = req.as_ref().is_some_and(|r| r.valid);
    let stick_sq = out.forward * out.forward + out.right * out.right;
    let blocked = enhanced && steer_state(w, unit.obj, |st| hover_blocked(st, unit, env, valid, stick_sq, dt));
    hover_recovery(w, unit, env, out, blocked, enhanced, None);
}

/// Enhanced, 2005: a hover's pressed count ends after a gap this long without a valid request (a stop, a hold, the
/// end of a route); a shorter gap (its route asked for again) leaves it.
const HOVER_GAP: f64 = 0.5;
/// Enhanced, 2005: the seconds a hover is pressed on without coming 0.8 m before it frees itself.
const HOVER_PRESSED: f64 = 1.75;

/// Enhanced, 2005: whether a hover pressed on (its stick at least 0.35, its request valid) has not come 0.8 m in
/// [`HOVER_PRESSED`] s of that: held by a wall or a rock its route runs into, with its steering target a metre ahead
/// beyond it. Its route's own stuck count never says so (the route is asked for again every few seconds, which starts
/// the count over), so this counts the hull's own progress, in pressed seconds (`dt` each pressed tick) only: a tick
/// without a request adds nothing, a gap without one longer than [`HOVER_GAP`] ends the count, and so does letting
/// the stick go (a stop is never counted as being held).
fn hover_blocked(state: &mut Steer, unit: &UnitView, env: &Env, valid: bool, stick_sq: f64, dt: f64) -> bool {
    if !valid {
        if state.hover_progress.is_some_and(|p| env.now - p.valid_at > HOVER_GAP) {
            state.hover_progress = None;
        }
        return false;
    }
    if stick_sq < 0.35 * 0.35 {
        state.hover_progress = None;
        return false;
    }
    let p = unit.position;
    let begin = super::world::HoverProgress { start: super::world::StuckAt { x: p.x, z: p.z }, pressed: 0.0, valid_at: env.now };
    let progress = state.hover_progress.get_or_insert(begin);
    let (dx, dz) = (p.x - progress.start.x, p.z - progress.start.z);
    if env.now - progress.valid_at > HOVER_GAP || dx * dx + dz * dz >= 0.8 * 0.8 {
        *progress = begin;
        return false;
    }
    progress.valid_at = env.now;
    progress.pressed += dt;
    progress.pressed >= HOVER_PRESSED
}

/// Enhanced, 2005: whether a hover freeing itself would back off a ledge. The
/// place it backs to is [`BACK_LOOK`] m behind it; there each corner of its
/// footprint and its centre must find a floor no more than [`LEDGE_DROP`] m
/// below the floor under it now, or it would drop (Mygeeto fighter tanks backed
/// off the collector approach into the level below and circled there). Each
/// floor is looked for from [`LEDGE_RISE`] m above the floor under it, so
/// ground that rises there (a ramp, a step up) is found and is no ledge. Asked
/// only while it is backing off.
fn backs_off_ledge<W: World + ?Sized>(w: &mut W, unit: &UnitView) -> bool {
    let Some(h) = unit.vehicle else { return false };
    let hull = w.hull(h);
    let mut from = hull.position;
    from.add(&UP);
    // No floor under it now: nothing to measure a drop from.
    let Some(under) = w.cast(&from, &DOWN, 1.0 + FLOOR_REACH, hull.body) else { return false };
    let top = from.y - under.distance + LEDGE_RISE;
    let (fx, fz) = (sin(hull.yaw), cos(hull.yaw));
    let (lo, hi) = (hull.bounds_min, hull.bounds_max);
    let middle = ((lo.x + hi.x) / 2.0, (lo.z + hi.z) / 2.0);
    for (x, z) in [middle, (lo.x, lo.z), (lo.x, hi.z), (hi.x, lo.z), (hi.x, hi.z)] {
        let z = z - BACK_LOOK;
        let at = Vector3::new(hull.position.x + fz * x + fx * z, top, hull.position.z - fx * x + fz * z);
        if w.cast(&at, &DOWN, LEDGE_RISE + LEDGE_DROP, hull.body).is_none() {
            return true;
        }
    }
    false
}

/// A failed route can release its executor before a 2005 walker's driver sees
/// its stuck status. Keep the physical progress of a sustained walk request
/// across those two owners, so the walker still backs off and turns.
fn ground_blocked(state: &mut Steer, unit: &UnitView, env: &Env, request: Option<&Request>, movement: &Move, stick_sq: f64) -> bool {
    if !env.has_path || !request.is_some_and(|r| r.valid) || movement.near || stick_sq < 0.35 * 0.35 {
        state.ground_progress = None;
        return false;
    }
    let p = unit.position;
    let here = super::world::StuckAt { x: p.x, z: p.z };
    let (start, since) = state.ground_progress.get_or_insert((here, env.now));
    let (dx, dz) = (p.x - start.x, p.z - start.z);
    if dx * dx + dz * dz >= 0.8 * 0.8 {
        *start = here;
        *since = env.now;
    }
    env.now - *since >= 1.75
}

/// hoverRecovery(unit, env, st, out).
/// `enhanced` (Enhanced 2005 hovers): while it backs off, from the tick its
/// recovery starts, a hover that would drop off a ledge turns where it stands
/// instead, its sideways stick let go too; its pressed count starts over when
/// a recovery starts and when it ends.
/// `walker` (2005 walkers): the stick for [`WALKER_FREE_PACE`]. It backs off at
/// that, turning as fast as it can, for [`WALKER_BACK_TIME`] at most.
fn hover_recovery<W: World + ?Sized>(w: &mut W, unit: &UnitView, env: &Env, out: &mut Stick, blocked: bool, enhanced: bool, walker: Option<f64>) {
    let now = env.now;
    // The recovery's phase this tick: none, backing off, or driving out.
    let backing = steer_state(w, unit.obj, |st| {
        if num(st.recovery) == 0.0 {
            if (env.status != 0.0 || blocked) && now > num(st.last_recovery) + 4.0 {
                st.recovery = Some(1.0);
                st.recovery_since = Some(now);
                st.saved_forward = Some(body_forward(unit));
                st.hover_progress = None;
            } else {
                return None;
            }
        }
        if num(st.recovery) == 1.0 {
            let fwd = body_forward(unit);
            let saved = st.saved_forward.unwrap_or_default();
            if saved.dot(&fwd) < 0.0 || (walker.is_some() && now > num(st.recovery_since) + WALKER_BACK_TIME) {
                st.recovery = Some(2.0);
                st.recovery_since = Some(now);
            } else {
                return Some(true);
            }
        }
        if now > num(st.recovery_since) + 3.0 {
            st.recovery = Some(0.0);
            st.last_recovery = Some(now);
            st.hover_progress = None;
        }
        Some(false)
    });
    match backing {
        None => {}
        Some(true) => {
            if enhanced && backs_off_ledge(w, unit) {
                out.forward = 0.0;
                out.right = 0.0;
            } else {
                out.forward = -walker.unwrap_or(1.0);
            }
            out.turn = if walker.is_some() { 1.0 } else { 0.5 };
        }
        Some(false) => {
            out.forward = walker.unwrap_or(1.0);
            out.turn = 0.5;
        }
    }
}

/// 2005: where a small walker (a tauntaun) heads to pass what stands between it and its steering target, if anything
/// does. Its route is no help: the planning barriers round small props (Hoth's health droids) are for soldiers and
/// hovers only, so it ran straight into them. It looks no farther than the target: its route turns there.
fn around_obstacle<W: World + ?Sized>(w: &mut W, unit: &UnitView, target: &Vector3) -> Option<Vector3> {
    let mut d = Vector3::new(target.x - unit.position.x, 0.0, target.z - unit.position.z);
    let reach = min(d.length(), WALKER_LOOK);
    if reach < 0.0001 {
        return None;
    }
    d.normalize();
    let right = Vector3::new(-d.z, 0.0, d.x);
    let body = unit.vehicle.and_then(|h| w.hull(h).body);
    let mut nearest: Option<(f64, f64)> = None;
    for beside in [0.0, -WALKER_HALF_WIDTH, WALKER_HALF_WIDTH] {
        let mut from = unit.position;
        from.add(&UP).add_scaled_vector(&right, beside);
        // A face that slopes this gently is ground to walk up.
        let Some(hit) = w.cast(&from, &d, reach, body).filter(|h| h.normal.y < 0.7) else { continue };
        if nearest.is_none_or(|(distance, _)| hit.distance < distance) {
            let away = if beside == 0.0 { hit.normal.x * right.x + hit.normal.z * right.z } else { -beside };
            nearest = Some((hit.distance, sign(away)));
        }
    }
    let (distance, side) = nearest?;
    let mut way = d;
    way.multiply_scalar(distance).add_scaled_vector(&right, side * WALKER_ASIDE).normalize();
    // As far off as a route's own steering target, so it never counts as reached.
    Some(*unit.position.clone().add_scaled_vector(&way, 20.0))
}

/// walkerInput(unit, request, aim, dt, env, out).
pub fn walker_input<W: World + ?Sized>(w: &mut W, unit: &UnitView, request: Option<&Request>, aim: Option<&Vector3>, dt: f64, env: &Env, out: &mut Stick) {
    let c = unit.class.clone().unwrap_or_default();
    let holding = steer_state(w, unit.obj, |st| {
        let holding = env.now <= num(st.hold_since) + WALKER_HOLD;
        st.holding = Some(holding);
        holding
    });
    let mut req = if holding { None } else { request.copied() };
    if w.uses_swbf2() && c.ai_size_type.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("small")) {
        if let Some(r) = req.as_mut().filter(|r| r.valid) {
            if let Some(way) = around_obstacle(w, unit, &r.steering_target) {
                r.steering_target = way;
            }
        }
    }
    let req = req.as_ref();
    let m = translate(unit, req, or(c.max_speed, 1.0), 0.0, env.has_path);
    out.forward = m.forward;
    out.right = 0.0;
    let max_pitch = c.max_pitch_speed.unwrap_or(0.5);
    if req.is_some_and(|r| r.valid) && !arrived(&m, env) {
        let point = facing_point(unit, req, None, false, 0.0);
        let angles = linear_aim(w, unit, &point, dt, c.max_turn_speed.unwrap_or(2.0), max_pitch, false);
        out.turn = angles.turn;
    } else if let Some(a) = aim {
        let angles = linear_aim(w, unit, a, dt, c.max_yaw_speed.unwrap_or(1.0), max_pitch, false);
        out.turn = angles.turn;
    } else {
        out.turn = 0.0;
    }
    if let Some(a) = aim {
        let angles = linear_aim(w, unit, a, dt, c.max_yaw_speed.unwrap_or(1.0), max_pitch, false);
        out.pitch = angles.pitch;
    } else {
        out.pitch = 0.0;
    }
    let yaw = unit.body_yaw;
    let turning = req.is_some_and(|r| r.valid) && !m.near && m.forward == 0.0;
    let swbf2 = w.uses_swbf2();
    let (holding, pressing, recovering, wedged, blocked) = steer_state(w, unit.obj, |st| {
    if !turning || !(abs(yaw - num(st.turn_yaw)) < 0.01) {
        st.turn_yaw = Some(yaw);
        st.turn_at = Some(env.now);
    }
    let wedged = env.now > num(st.turn_at) + 2.0;
    let holding = st.holding == Some(true);
    if m.forward > 0.0 && !holding {
        if !(num(st.walk_since) <= env.now) {
            st.walk_since = Some(env.now);
        }
    } else {
        st.walk_since = Some(f64::NAN);
    }
    let pressing = m.forward > 0.0 && env.now >= num(st.walk_since) + WALKER_PRESS;
    let recovering = num(st.recovery) != 0.0;
        let blocked = swbf2 && ground_blocked(st, unit, env, req, &m, m.forward * m.forward);
        (holding, pressing, recovering, wedged, blocked)
    });
    if !holding && (recovering || pressing || wedged || blocked) {
        let stick = swbf2.then(|| min(1.0, WALKER_FREE_PACE / or(c.max_speed, WALKER_FREE_PACE)));
        hover_recovery(w, unit, env, out, blocked, false, stick);
    }
    let replan_kind = steer_state(w, unit.obj, |st| {
    if recovering && num(st.recovery) == 0.0 {
        let p = unit.position;
        match st.stuck_at.flatten() {
            Some(at) if hypot(p.x - at.x, p.z - at.z) < WALKER_STUCK_RADIUS => st.stuck_count = Some(num(st.stuck_count) + 1.0),
            _ => {
                st.stuck_at = Some(Some(super::world::StuckAt { x: p.x, z: p.z }));
                st.stuck_count = Some(1.0);
            }
        }
        let count = num(st.stuck_count);
        if count == 2.0 {
            return Some(false);
        } else if count >= 4.0 {
            st.stuck_at = Some(None);
            st.stuck_count = Some(0.0);
            return Some(true);
        }
    }
        None
    });
    if let Some(another) = replan_kind { replan(w, env, another); }
}

/// The analogs' `env.replan(another)` (analogs): another post, or
/// the movement helper's trip planned again.
fn replan<W: World + ?Sized>(w: &mut W, env: &Env, another: bool) {
    let Some(c) = env.controller else { return };
    if another {
        w.request_objective(c, true);
        return;
    }
    let view = w.controller(c);
    let Some(agent) = view.agent else { return };
    if view.helper_state == Some(6.0) {
        if let Some(destination) = view.helper_destination {
            w.helper_goto(agent, &destination, false);
        }
    }
}

/// walkerYields(self, other). `other` is `{ kind,
/// position, velocity, classDef: { bounds } }`.
pub fn walker_yields(me: &UnitView, other_kind: f64, other_position: &Vector3, other_velocity: &Vector3, other_bounds: Option<[[f64; 3]; 2]>) -> bool {
    if other_kind != kind::WALKER && other_kind != kind::HOVER {
        return false;
    }
    let va = volume(me.class.as_ref().and_then(|c| c.bounds));
    let vb = volume(other_bounds);
    if va > 3.0 * vb {
        return false;
    }
    if vb > 3.0 * va {
        return true;
    }
    let a = me.velocity;
    let b = *other_velocity;
    if !(a.x * a.x + a.z * a.z > 0.0001) || !(b.x * b.x + b.z * b.z > 0.0001) {
        return false;
    }
    let mut p = a;
    p.normalize();
    let mut q = b;
    q.normalize();
    let mut d = Vector3::default();
    d.sub_vectors(other_position, &me.position).normalize();
    -d.dot(&p) < d.dot(&q)
}

/// volume(unit).
fn volume(bounds: Option<[[f64; 3]; 2]>) -> f64 {
    let Some(b) = bounds else { return 1.0001 };
    (b[1][0] - b[0][0]) * (b[1][1] - b[0][1]) * (b[1][2] - b[0][2]) + 0.0001
}

/// walkerContact(unit, other, now).
pub fn walker_contact<W: World + ?Sized>(w: &mut W, me: &UnitView, other_kind: f64, other_position: &Vector3, other_velocity: &Vector3, other_bounds: Option<[[f64; 3]; 2]>, now: f64) {
    if me.kind == kind::WALKER && walker_yields(me, other_kind, other_position, other_velocity, other_bounds) {
        steer_state(w, me.obj, |st| st.hold_since = Some(now));
    }
}

/// stationaryInput(unit, request, aim, dt, env, out).
pub fn stationary_input<W: World + ?Sized>(w: &mut W, unit: &UnitView, aim: Option<&Vector3>, dt: f64, out: &mut Stick) {
    out.forward = 0.0;
    out.right = 0.0;
    let Some(aim) = aim else {
        out.turn = 0.0;
        out.pitch = 0.0;
        return;
    };
    let c = unit.class.clone().unwrap_or_default();
    let angles = linear_aim(w, unit, aim, dt, c.turn_rate.unwrap_or(2.0), c.pitch_rate.unwrap_or(1.0), false);
    out.turn = angles.turn;
    out.pitch = angles.pitch;
}

/// orbitInput(unit): the orbit's movement request while
/// pattern 15 holds one and its walker lives, with the tow pass's weapon
/// switches; None when no orbit steers.
pub fn orbit_input<W: World + ?Sized>(w: &mut W, unit: &UnitView) -> Option<Request> {
    let orbit: Orbit = w.edit_steer(unit.obj, |s| s.as_ref().and_then(|s| s.orbit()))?;
    let target = orbit.target?;
    let entry = w.unit(target.obj);
    let hull = entry.vehicle?;
    let v = unit.vehicle?;
    let hull = w.hull(hull);
    if !hull.alive || entry.generation != target.generation {
        return None;
    }
    let me = w.hull(v);
    let mut fwd = Vector3::new(0.0, 0.0, 1.0);
    fwd.apply_quaternion(&me.quaternion);
    let mut result = OrbitResult::default();
    orbit_steer(&me.position, &fwd, &hull.position, &hull.matrix, &orbit, &mut result);
    if result.tow_pass {
        for i in 0..w.hull_seat_count(v) {
            let seat = w.hull_seat(v,i).expect("hull seat");
            let Some(lease) = seat.lease.map(|l| w.lease(l)) else { continue };
            let network = lease.unit.is_some_and(|u| w.unit(u).network_human);
            let control = if !lease.human && !network { lease.controllable } else { None };
            let Some(control) = control else { continue };
            let controller = w.unit(control).controller;
            let Some((tow,channel))=w.tow_weapon(control) else {continue};
            let Some(controller) = controller else { continue };
            if w.controller(controller).fire_channel != Some(channel) {
                w.switch_weapon(controller, control, tow);
            }
        }
    }
    let mut r = Request { valid: true, mode: 3.0, ..Request::default() };
    r.steering_target = result.point;
    r.waypoint = result.point;
    r.segment_direction.sub_vectors(&result.point, &me.position);
    r.segment_direction.x += 0.0001;
    r.segment_direction.normalize();
    r.blend = Some(result.blend);
    r.throttle = Some(result.throttle);
    Some(r)
}

/// seatAnalogs(unit, request, aim, dt, out, env): the
/// analogs, with the vehicle fields written into the control's intent.
pub fn seat_analogs<W: World + ?Sized>(w: &mut W, unit: &UnitView, request: Option<&Request>, aim: Option<&Vector3>, dt: f64, env: &Env) -> Stick {
    let mut full = Stick::default();
    match unit.kind {
        k if k == kind::HOVER => hover_input(w, unit, request, aim, dt, env, &mut full),
        k if k == kind::FLYER => {
            let orbit = orbit_input(w, unit);
            let request = orbit.as_ref().or(request);
            // `const st = unit.steer ||= {}`.
            w.edit_steer(unit.obj, |s| { s.get_or_insert_with(Steer::empty); });
            let pilot = PilotEnv { has_path: env.has_path, min_fly_height: env.min_fly_height, max_fly_height: env.max_fly_height };
            full = w.pilot_input(unit.obj, request, aim, dt, &pilot);
        }
        k if k == kind::WALKER => walker_input(w, unit, request, aim, dt, env, &mut full),
        _ => stationary_input(w, unit, aim, dt, &mut full),
    }
    if env.objective && w.uses_swbf2() && (unit.kind == kind::HOVER || unit.kind == kind::WALKER) {
        full.boost = true;
    }
    w.write_vehicle_intent(unit.obj, super::world::SeatIntent {
        up: if full.up != 0.0 && !full.up.is_nan() { 1.0 } else { 0.0 },
        down: if full.down != 0.0 && !full.down.is_nan() { 1.0 } else { 0.0 },
        brake: full.brake, trick: full.trick, immelmann: full.immelmann, boost: full.boost,
    });
    Stick { forward: full.forward, right: full.right, turn: full.turn, pitch: full.pitch, ..Stick::default() }
}

#[cfg(test)]
mod ground_progress_tests {
    use super::*;

    #[test]
    fn only_sustained_drive_without_progress_starts_recovery() {
        let mut state = Steer::full();
        let mut unit = UnitView::default();
        let request = Request { valid: true, ..Request::default() };
        let mut movement = Move::default();
        let mut env = Env { now: 10.0, has_path: true, status: 0.0, min_fly_height: 0.0,
            max_fly_height: 0.0, controller: None, objective: true };
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));
        env.now += 1.5;
        unit.position.x += 1.0;
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));
        env.now += 0.5;
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));
        env.now += 1.25;
        assert!(ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));

        // A gunner stop, completed waypoint or released route breaks the interval.
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 0.0));
        env.now += 2.0;
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));
        env.now += 2.0;
        movement.near = true;
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));
        movement.near = false;
        env.has_path = false;
        assert!(!ground_blocked(&mut state, &unit, &env, Some(&request), &movement, 1.0));
        env.has_path = true;
        assert!(!ground_blocked(&mut state, &unit, &env, None, &movement, 1.0));
        assert!(state.ground_progress.is_none());
    }

    /// A hover held against a wall with its target a metre ahead (near its arrival radius, its route asked again
    /// every few seconds) counts its pressed seconds: a short gap without a request leaves them; progress, a let-go
    /// stick or a stop longer than the gap ends them.
    #[test]
    fn a_hover_pressed_without_progress_is_blocked_whatever_its_route_does() {
        let mut state = Steer::full();
        let mut unit = UnitView::default();
        let mut env = Env { now: 10.0, has_path: true, status: 0.0, min_fly_height: 0.0,
            max_fly_height: 0.0, controller: None, objective: true };
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0, 1.0));
        env.now += 0.25;
        // A tick without a request (the route asked again) leaves the count as it is.
        assert!(!hover_blocked(&mut state, &unit, &env, false, 0.0, 0.25));
        env.now += 0.25;
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0, 0.5));
        env.now += 0.25;
        assert!(hover_blocked(&mut state, &unit, &env, true, 1.0, 0.25), "1.75 s pressed");
        // Moving on starts it over; so does letting go of the stick, and so does a stop longer than the gap.
        unit.position.x += 1.0;
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0, 0.25));
        env.now += 1.0;
        assert!(!hover_blocked(&mut state, &unit, &env, true, 0.0, 1.0));
        assert!(state.hover_progress.is_none());
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0, 1.0));
        env.now += 2.0;
        assert!(!hover_blocked(&mut state, &unit, &env, false, 0.0, 2.0));
        assert!(state.hover_progress.is_none(), "a stop longer than the gap ends the count");
    }
}

/// `hover_input` and its recovery in an Enhanced or Classic 2005 battle: a hover on a deck that ends 2 m behind it.
#[cfg(test)]
mod hover_recovery_tests {
    use super::*;
    use crate::ai::owned::scratch::List;
    use crate::ai::vehicles::service::Decay;
    use crate::ai::vehicles::world::{
        Choice, ClassView, ControllerView, ExitOptions, HullView, LeaseView, Origin, PostView, QueryFilter, Ref,
        SeatIntent, Settings, Sphere, TurretView,
    };
    use crate::vehicles::{BodyId, Hit};

    /// The deck: a floor at height 0 for -2 <= z <= 2; behind it (z < -2) and ahead of it (z > 2) a floor at the
    /// given height, or nothing within reach. The hover's steering bag, its hull and the ground are all that is
    /// read; every other service is unused.
    struct Deck {
        steer: Option<Steer>,
        enhanced: bool,
        behind: Option<f64>,
        ahead: Option<f64>,
        /// The middle (x, z) of a post 1.2 m across, a health droid.
        droid: Option<(f64, f64)>,
    }
    impl Deck {
        fn new(enhanced: bool) -> Deck {
            Deck { steer: None, enhanced, behind: None, ahead: Some(0.0), droid: None }
        }
    }
    impl crate::ai::vehicles::random::Draws for Deck {
        fn next_a(&mut self) -> u32 { 0 }
    }
    impl World for Deck {
        fn uses_swbf2(&self) -> bool { true }
        fn uses_enhanced(&self) -> bool { self.enhanced }
        fn now(&self) -> f64 { unimplemented!() }
        fn settings(&self) -> &Settings { unimplemented!() }
        fn unit(&self, _: Obj) -> UnitView { unimplemented!() }
        fn hull(&self, h: Obj) -> HullView {
            HullView { obj: h, position: Vector3::new(0.0, 1.0, 0.0), bounds_min: Vector3::new(-2.0, -1.0, -3.0),
                bounds_max: Vector3::new(2.0, 1.0, 3.0), ..HullView::default() }
        }
        fn turret(&self, _: Obj) -> TurretView { unimplemented!() }
        fn lease(&self, _: Obj) -> LeaseView { unimplemented!() }
        fn controller(&self, _: Obj) -> ControllerView { unimplemented!() }
        fn post(&self, _: Obj) -> PostView { unimplemented!() }
        fn character_unit(&self, _: Obj) -> Option<Obj> { unimplemented!() }
        fn character_controller(&self, _: Obj) -> Option<Obj> { unimplemented!() }
        fn hulls(&self) -> List<Obj> { unimplemented!() }
        fn turrets(&self) -> List<Obj> { unimplemented!() }
        fn tow_weapon(&self, _: Obj) -> Option<(usize, f64)> { unimplemented!() }
        fn reinforcements(&self, _: f64) -> Option<f64> { unimplemented!() }
        fn human_units(&mut self) -> List<Obj> { unimplemented!() }
        fn has_planner(&self) -> bool { unimplemented!() }
        fn has_graph(&self) -> bool { unimplemented!() }
        fn nav(&mut self) -> Option<&mut crate::ai::nav::Nav> { unimplemented!() }
        fn support_holds(&self, _: Obj) -> Option<f64> { unimplemented!() }
        fn hint_link(&self, _: Obj) -> Option<Obj> { unimplemented!() }
        fn edit_steer<R>(&mut self, _: Obj, f: impl FnOnce(&mut Option<Steer>) -> R) -> R { f(&mut self.steer) }
        fn read_decay(&mut self, _: Obj) -> Option<Decay> { unimplemented!() }
        fn write_decay(&mut self, _: Obj, _: Decay) { unimplemented!() }
        fn write_vehicle_intent(&mut self, _: Obj, _: SeatIntent) { unimplemented!() }
        fn cast(&mut self, origin: &Vector3, direction: &Vector3, far: f64, _: Option<BodyId>) -> Option<Hit> {
            if let Some((x, z)) = self.droid.filter(|_| direction.y == 0.0) {
                let (dx, dz) = (origin.x - x, origin.z - z);
                let b = dx * direction.x + dz * direction.z;
                let root = b * b - (dx * dx + dz * dz - 0.36);
                let distance = if root < 0.0 { return None } else { -b - root.sqrt() };
                return (0.0..=far).contains(&distance).then(|| {
                    let mut point = *origin;
                    point.add_scaled_vector(direction, distance);
                    Hit { distance, point, normal: Vector3::new((point.x - x) / 0.6, 0.0, (point.z - z) / 0.6), terrain: false, body: None }
                });
            }
            let floor = if origin.z < -2.0 { self.behind } else if origin.z > 2.0 { self.ahead } else { Some(0.0) };
            let h = floor.filter(|&h| direction.y < -0.99 && origin.y >= h && origin.y - h <= far)?;
            Some(Hit { distance: origin.y - h, point: Vector3::new(origin.x, h, origin.z), normal: UP, terrain: true, body: None })
        }
        fn query(&mut self, _: &Vector3, _: f64, _: QueryFilter) -> List<Obj> { unimplemented!() }
        fn relation(&mut self, _: f64, _: f64) -> f64 { unimplemented!() }
        fn los(&mut self, _: &Vector3, _: &Vector3) -> Option<bool> { unimplemented!() }
        fn sphere(&mut self, _: Obj) -> Sphere { unimplemented!() }
        fn origin(&mut self, _: Obj) -> Vector3 { UP }
        fn forward(&mut self, _: Obj) -> Vector3 { Vector3::new(0.0, 0.0, 1.0) }
        fn mount_origin(&mut self, _: Origin) -> Option<Vector3> { unimplemented!() }
        fn hold_yaw(&mut self, _: Obj, _: f64) -> f64 { unimplemented!() }
        fn eligible_seat(&mut self, _: Obj, _: Obj) -> f64 { unimplemented!() }
        fn first_free_seat(&mut self, _: Obj) -> f64 { unimplemented!() }
        fn board(&mut self, _: Obj, _: Obj) -> bool { unimplemented!() }
        fn man(&mut self, _: Obj, _: Obj) -> bool { unimplemented!() }
        fn request_exit_vehicle(&mut self, _: Option<Obj>, _: ExitOptions) -> bool { unimplemented!() }
        fn request_exit_turret(&mut self, _: Option<Obj>, _: ExitOptions) -> bool { unimplemented!() }
        fn unboard(&mut self, _: Option<Obj>, _: ExitOptions) -> bool { unimplemented!() }
        fn human_target(&mut self, _: Obj) -> Option<Obj> { unimplemented!() }
        fn damage(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn pilot_input(&mut self, _: Obj, _: Option<&Request>, _: Option<&Vector3>, _: f64, _: &PilotEnv) -> Stick { unimplemented!() }
        fn nav_attach(&mut self, _: Option<Obj>, _: Obj) { unimplemented!() }
        fn nav_update(&mut self, _: Option<Obj>, _: f64) { unimplemented!() }
        fn nav_request(&mut self, _: Option<Obj>) -> Option<Request> { unimplemented!() }
        fn reserve_hint(&mut self, _: Obj, _: Obj, _: f64) { unimplemented!() }
        fn set_hint_reserved_at(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn set_intent_analogs(&mut self, _: Obj, _: &Stick) { unimplemented!() }
        fn request_objective(&mut self, _: Obj, _: bool) { unimplemented!() }
        fn controller_request_exit(&mut self, _: Obj) { unimplemented!() }
        fn set_reboard_at(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn fire_a(&mut self, _: Obj) { unimplemented!() }
        fn invalidate_request(&mut self, _: Obj) { unimplemented!() }
        fn add_vehicle_note(&mut self, _: Obj, _: Ref) { unimplemented!() }
        fn set_objective(&mut self, _: Obj, _: Obj) { unimplemented!() }
        fn set_support_holds(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn set_patrol_expires(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn patrol_request_state(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn cp_center(&mut self, _: Obj) -> Vector3 { unimplemented!() }
        fn capture_region(&mut self, _: Obj) -> Option<(f64, f64)> { unimplemented!() }
        fn helper_traversal(&mut self, _: Obj, _: bool) -> f64 { unimplemented!() }
        fn memory_point(&mut self, _: Obj) -> Option<Vector3> { unimplemented!() }
        fn select_weapon(&mut self, _: Obj, _: Obj, _: Obj, _: bool) -> Choice { unimplemented!() }
        fn switch_weapon(&mut self, _: Obj, _: Obj, _: usize) -> bool { unimplemented!() }
        fn face(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn set_delay(&mut self, _: Obj, _: f64, _: f64) { unimplemented!() }
        fn default_delay(&mut self, _: Obj, _: f64) { unimplemented!() }
        fn helper_goto(&mut self, _: Obj, _: &Vector3, _: bool) { unimplemented!() }
        fn helper_stop(&mut self, _: Obj) { unimplemented!() }
        fn helper_follow_path(&mut self, _: Obj, _: &[[f64; 3]], _: bool, _: bool) { unimplemented!() }
        fn helper_land(&mut self, _: Obj, _: bool) { unimplemented!() }
    }

    /// A fighter tank (it strafes) at the deck's middle, facing +z.
    fn tank() -> UnitView {
        UnitView {
            obj: 1, kind: kind::HOVER, alive: true, position: Vector3::new(0.0, 1.0, 0.0), vehicle: Some(7),
            class: Some(ClassView { forward_speed: Some(9.0), strafe_speed: Some(6.0), ..ClassView::default() }),
            ..UnitView::default()
        }
    }

    fn input(w: &mut Deck, request: &Request, now: f64, status: f64, dt: f64) -> Stick {
        let env = Env { now, has_path: true, status, min_fly_height: 0.0, max_fly_height: 0.0, controller: None, objective: false };
        let mut out = Stick::default();
        hover_input(w, &tank(), Some(request), None, dt, &env, &mut out);
        out
    }

    /// Its route reports it stuck with its steering target beside and behind it, and the ground behind it falls
    /// away: Enhanced, it turns where it stands from the tick the recovery starts, its sideways stick let go too;
    /// Classic backs off as the original does.
    #[test]
    fn a_hover_freeing_itself_on_a_ledge_turns_where_it_stands_from_the_first_tick() {
        let request = Request { valid: true, steering_target: Vector3::new(6.0, 1.0, -6.0), ..Request::default() };
        let mut enhanced = Deck::new(true);
        let out = input(&mut enhanced, &request, 10.0, 1.0, 1.0 / 60.0);
        assert_eq!((out.forward, out.right, out.turn), (0.0, 0.0, 0.5), "{out:?}");
        let mut classic = Deck::new(false);
        let out = input(&mut classic, &request, 10.0, 1.0, 1.0 / 60.0);
        assert_eq!((out.forward, out.turn), (-1.0, 0.5), "{out:?}");
        assert!(out.right != 0.0, "Classic keeps its sideways stick: {out:?}");
    }

    /// A tauntaun held by walls, unable to move or turn: it backs off at a walk, not its 20 m/s, and not for good:
    /// it then drives out, and its recovery ends, so its route can be planned again.
    #[test]
    fn a_walled_in_tauntaun_stops_backing_off() {
        let unit = UnitView { kind: kind::WALKER, class: Some(ClassView { max_speed: Some(20.0), ..ClassView::default() }), ..tank() };
        let request = Request { valid: true, steering_target: Vector3::new(0.0, 1.0, 20.0), ..Request::default() };
        let mut w = Deck::new(true);
        let (mut back, mut out_again, mut ended) = (0, 0, false);
        for tick in 0..40 {
            let env = Env { now: 10.0 + f64::from(tick) * 0.25, has_path: true, status: 0.0, min_fly_height: 0.0,
                max_fly_height: 0.0, controller: None, objective: false };
            let mut out = Stick::default();
            walker_input(&mut w, &unit, Some(&request), None, 0.25, &env, &mut out);
            if w.steer.and_then(|s| s.recovery) == Some(1.0) {
                assert_eq!((out.forward, out.turn), (-0.2, 1.0));
                back += 1;
            } else if w.steer.and_then(|s| s.recovery) == Some(2.0) {
                assert_eq!((out.forward, out.turn), (0.2, 0.5));
                out_again += 1;
            } else if out_again > 0 {
                ended = true;
                break;
            }
        }
        assert!((1..=13).contains(&back), "backs off for 3 s at most: {back} ticks");
        assert!(ended, "the recovery ends");
    }

    /// A tauntaun whose route runs through a health droid passes beside it, off centre or dead on; one beyond its
    /// steering target, where its route turns, does not concern it.
    #[test]
    fn a_tauntaun_walks_round_a_droid_on_its_route() {
        let target = Vector3::new(0.0, 1.0, 20.0);
        let small = ClassView { max_speed: Some(20.0), ai_size_type: Some("SMALL".into()), ..ClassView::default() };
        for x in [-1.0, -0.4, 0.0, 0.4, 1.0] {
            let mut w = Deck { droid: Some((x, 12.0)), ..Deck::new(true) };
            let mut unit = UnitView { kind: kind::WALKER, class: Some(small.clone()), ..tank() };
            let mut closest = f64::INFINITY;
            for _ in 0..200 {
                let mut step = around_obstacle(&mut w, &unit, &target).unwrap_or(target);
                step.sub(&unit.position).normalize();
                unit.position.add_scaled_vector(&step, 0.2);
                closest = min(closest, hypot(unit.position.x - x, unit.position.z - 12.0));
                if unit.position.z > 16.0 { break; }
            }
            assert!(unit.position.z > 16.0 && closest > 1.2, "droid at {x}: {closest} m, {:?}", unit.position);
        }
        let mut w = Deck { droid: Some((0.0, 6.0)), ..Deck::new(true) };
        let unit = UnitView { kind: kind::WALKER, class: Some(small), ..tank() };
        let request = Request { valid: true, steering_target: target, ..Request::default() };
        let env = Env { now: 10.0, has_path: true, status: 0.0, min_fly_height: 0.0, max_fly_height: 0.0, controller: None, objective: false };
        let mut out = Stick::default();
        walker_input(&mut w, &unit, Some(&request), None, 1.0 / 60.0, &env, &mut out);
        assert!(out.turn != 0.0, "it turns aside before it gets there: {out:?}");
        assert!(around_obstacle(&mut w, &unit, &Vector3::new(0.0, 1.0, 4.0)).is_none(), "beyond its target");
    }

    /// Enhanced: ground that rises 1.2 m behind it (a step up, a ramp) is no ledge: it backs off.
    #[test]
    fn rising_ground_behind_is_no_ledge() {
        let request = Request { valid: true, steering_target: Vector3::new(6.0, 1.0, -6.0), ..Request::default() };
        let mut w = Deck { behind: Some(1.2), ..Deck::new(true) };
        let out = input(&mut w, &request, 10.0, 1.0, 1.0 / 60.0);
        assert_eq!((out.forward, out.turn), (-1.0, 0.5), "a step up behind: it backs off: {out:?}");
    }

    /// Enhanced: a hover that stood for two seconds without a request (a hold at a post) drives on as soon as it
    /// moves again; only pressing on 1.75 s without coming 0.8 m starts its recovery.
    #[test]
    fn a_hover_that_stood_still_does_not_free_itself_on_the_first_tick_it_moves_again() {
        let go = Request { valid: true, steering_target: Vector3::new(0.0, 1.0, 20.0), ..Request::default() };
        let stop = Request { valid: false, ..go };
        let mut w = Deck::new(true);
        let mut now = 10.0;
        for _ in 0..4 {
            input(&mut w, &go, now, 0.0, 0.25);
            now += 0.25;
        }
        for _ in 0..8 {
            input(&mut w, &stop, now, 0.0, 0.25);
            now += 0.25;
        }
        let out = input(&mut w, &go, now, 0.0, 0.25);
        assert!(out.forward > 0.0 && w.steer.and_then(|s| s.recovery) == Some(0.0), "{out:?}");
        for _ in 0..7 {
            now += 0.25;
            input(&mut w, &go, now, 0.0, 0.25);
        }
        assert_eq!(w.steer.and_then(|s| s.recovery), Some(1.0), "pressed 1.75 s without progress: it frees itself");
    }
}

