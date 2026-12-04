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
/// Enhanced, 2005: how far behind a hover backing off its footprint is set down,
/// the deepest drop to a floor there that still carries it, and how far below
/// it the floor it stands on is looked for.
const BACK_LOOK: f64 = 4.0;
const LEDGE_DROP: f64 = 2.0;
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
pub fn hover_input<W: World + ?Sized>(w: &mut W, unit: &UnitView, request: Option<&Request>, aim: Option<&Vector3>, _dt: f64, env: &Env, out: &mut Stick) {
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
    let blocked = enhanced && steer_state(w, unit.obj, |st| hover_blocked(st, unit, env, valid, stick_sq));
    let ledge = enhanced && backs_off_ledge(w, unit);
    hover_recovery(w, unit, env, out, blocked, ledge);
}

/// Enhanced, 2005: whether a hover pressed on (its stick at least 0.35) has not come 0.8 m in 1.75 s: held by a
/// wall or a rock its route runs into, with its steering target a metre ahead beyond it. Its route's own stuck count
/// never says so (the route is asked for again every few seconds, which starts the count over), so this counts the
/// hull's own progress. A tick without a request leaves the count as it is; letting the stick go ends it.
fn hover_blocked(state: &mut Steer, unit: &UnitView, env: &Env, valid: bool, stick_sq: f64) -> bool {
    if !valid {
        return false;
    }
    if stick_sq < 0.35 * 0.35 {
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

/// Enhanced, 2005: whether a hover freeing itself would back off a ledge. The
/// place it backs to is [`BACK_LOOK`] m behind it; there each corner of its
/// footprint and its centre must find a floor no more than [`LEDGE_DROP`] m
/// below the floor under it now, or it would drop (Mygeeto fighter tanks backed
/// off the collector approach into the level below and circled there). Asked
/// only while it is backing off.
fn backs_off_ledge<W: World + ?Sized>(w: &mut W, unit: &UnitView) -> bool {
    if !steer_state(w, unit.obj, |st| num(st.recovery) == 1.0) {
        return false;
    }
    let Some(h) = unit.vehicle else { return false };
    let hull = w.hull(h);
    let mut from = hull.position;
    from.add(&UP);
    // No floor under it now: nothing to measure a drop from.
    let Some(under) = w.cast(&from, &DOWN, 1.0 + FLOOR_REACH, hull.body) else { return false };
    let top = from.y - under.distance + 1.0;
    let (fx, fz) = (sin(hull.yaw), cos(hull.yaw));
    let (lo, hi) = (hull.bounds_min, hull.bounds_max);
    let middle = ((lo.x + hi.x) / 2.0, (lo.z + hi.z) / 2.0);
    for (x, z) in [middle, (lo.x, lo.z), (lo.x, hi.z), (hi.x, lo.z), (hi.x, hi.z)] {
        let z = z - BACK_LOOK;
        let at = Vector3::new(hull.position.x + fz * x + fx * z, top, hull.position.z - fx * x + fz * z);
        if w.cast(&at, &DOWN, 1.0 + LEDGE_DROP, hull.body).is_none() {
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
/// `ledge` (Enhanced 2005 hovers): backing off would drop it off a ledge, so it
/// turns where it stands instead.
fn hover_recovery<W: World + ?Sized>(w: &mut W, unit: &UnitView, env: &Env, out: &mut Stick, blocked: bool, ledge: bool) {
    let now = env.now;
    steer_state(w, unit.obj, |st| {
    if num(st.recovery) == 0.0 {
        if (env.status != 0.0 || blocked) && now > num(st.last_recovery) + 4.0 {
            st.recovery = Some(1.0);
            st.saved_forward = Some(body_forward(unit));
        } else {
            return;
        }
    }
    if num(st.recovery) == 1.0 {
        let fwd = body_forward(unit);
        let saved = st.saved_forward.unwrap_or_default();
        if saved.dot(&fwd) < 0.0 {
            st.recovery = Some(2.0);
            st.recovery_since = Some(now);
        } else {
            out.forward = if ledge { 0.0 } else { -1.0 };
            out.turn = 0.5;
            return;
        }
    }
    out.forward = 1.0;
    out.turn = 0.5;
    if now > num(st.recovery_since) + 3.0 {
        st.recovery = Some(0.0);
        st.last_recovery = Some(now);
    }
    });
}

/// walkerInput(unit, request, aim, dt, env, out).
pub fn walker_input<W: World + ?Sized>(w: &mut W, unit: &UnitView, request: Option<&Request>, aim: Option<&Vector3>, dt: f64, env: &Env, out: &mut Stick) {
    let c = unit.class.clone().unwrap_or_default();
    let holding = steer_state(w, unit.obj, |st| {
        let holding = env.now <= num(st.hold_since) + WALKER_HOLD;
        st.holding = Some(holding);
        holding
    });
    let req = if holding { None } else { request };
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
        hover_recovery(w, unit, env, out, blocked, false);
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
    /// every few seconds) still counts as blocked; progress or a let-go stick ends the count.
    #[test]
    fn a_hover_pressed_without_progress_is_blocked_whatever_its_route_does() {
        let mut state = Steer::full();
        let mut unit = UnitView::default();
        let mut env = Env { now: 10.0, has_path: true, status: 0.0, min_fly_height: 0.0,
            max_fly_height: 0.0, controller: None, objective: true };
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0));
        env.now += 1.0;
        // A tick without a request (the route asked again) leaves the count running.
        assert!(!hover_blocked(&mut state, &unit, &env, false, 0.0));
        env.now += 0.8;
        assert!(hover_blocked(&mut state, &unit, &env, true, 1.0));
        // Moving on starts it over; so does letting go of the stick.
        unit.position.x += 1.0;
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0));
        env.now += 2.0;
        assert!(!hover_blocked(&mut state, &unit, &env, true, 0.0));
        env.now += 2.0;
        assert!(!hover_blocked(&mut state, &unit, &env, true, 1.0));
    }
}

