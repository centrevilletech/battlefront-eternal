//! How bots move, tick by tick, for tools (`BFE_BOT_MOTION` in the 2004 world
//! digest and the 2005 mission harness). It counts what a player sees as
//! jitter (facing that swings one way and back within half a second, stops and
//! starts shorter than a second, the walk or run cycle chosen and dropped
//! again), as odd paths (time spent going nowhere, travel that turns more than
//! a route would, time off the map's planning graph, route orders) and as
//! sliding feet (the body moving at a speed or in a direction its velocity, and
//! so its drawn stride, does not show; running against a wall; travel sideways
//! to the facing). Each count keeps what the bot's controller held when it
//! happened. Nothing in a battle reads it; a host calls `sample` after every
//! tick and `json` at the end.
use crate::abi::context::{Context, Error};
use crate::world::owner::World as Root;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

const DT: f64 = 1.0 / 60.0;
/// A turn of at least this much (radians, 10 degrees) counts toward a reversal.
const TURN: f64 = 0.174_532_925;
/// Ticks within which a turn back counts as a reversal (half a second).
const REVERSE_TICKS: u32 = 30;
/// Ground speeds (metres a second) of moving and of stopped, with hysteresis.
const GO: f64 = 1.5;
const STOPPED: f64 = 0.5;
/// A stop or a start shorter than this many ticks (one second) is a stutter.
const STUTTER_TICKS: u32 = 60;
/// The drawn gait: run from this fraction of MaxSpeed (the animation's rule).
const RUN_FRACTION: f64 = 0.6;
/// A drawn speed below this plays no stride (2004).
const STRIDE: f64 = 0.05;
/// The 2005 drawing takes up a stride from 0.3 m/s and stands again under 0.2 m/s (squared).
const STRIDE_FROM_STAND_SQ: f64 = 0.09;
const STRIDE_HELD_SQ: f64 = 0.04;
/// Body and velocity disagreeing by this much (metres a second) is sliding.
const SLIDE: f64 = 1.0;
/// Farther than this outside every hub disc and arc corridor is off the graph.
const OFF_GRAPH: f64 = 3.0;
const CELL: f64 = 8.0;

/// What the counts are kept by.
pub const COUNTS: [&str; 14] = [
    "reversals", "bigReversals", "stutters", "gaitFlips", "dirFlips", "slideTicks", "slideStillTicks",
    "treadmillTicks", "sideTicks", "backTicks", "accelTicks", "wanderSeconds", "offGraphSeconds", "quickOrders",
];
const REVERSALS: usize = 0;
const BIG_REVERSALS: usize = 1;
const STUTTERS: usize = 2;
const GAIT_FLIPS: usize = 3;
const DIR_FLIPS: usize = 4;
const SLIDE_TICKS: usize = 5;
const SLIDE_STILL: usize = 6;
const TREADMILL: usize = 7;
const SIDE: usize = 8;
const BACK: usize = 9;
const ACCEL: usize = 10;
const WANDER: usize = 11;
const OFF: usize = 12;
const QUICK_ORDERS: usize = 13;

#[derive(Clone, Copy, Default)]
struct Run {
    sign: f64,
    size: f64,
    start: u32,
    end: u32,
    counted: bool,
}

#[derive(Clone)]
struct Body {
    generation: f64,
    tick: u32,
    at: [f64; 3],
    yaw: f64,
    velocity: [f64; 3],
    run: Run,
    last_big: Option<Run>,
    moving: bool,
    since: u32,
    /// Ticks the stop or start before the current one lasted.
    previous_span: Option<u32>,
    gait: u8,
    gait_since: u32,
    gait_before: Option<(u8, u32)>,
    heading: Option<(f64, u32)>,
    travel: Option<f64>,
    /// The last five seconds' positions and paths, for wandering.
    seconds: [([f64; 3], f64, bool); 6],
    second_count: usize,
    path: f64,
}

#[derive(Default)]
pub struct BotMotion {
    bodies: HashMap<u32, Body>,
    /// Counts by game team (1, 2) and kind.
    counts: [[u32; COUNTS.len()]; 3],
    /// On-foot ticks, moving ticks (velocity at a walk or more), seconds walked
    /// away from a fight, metres travelled away from a fight and the turn of
    /// that travel (radians), per team.
    foot_ticks: [u32; 3],
    moving_ticks: [u32; 3],
    walk_seconds: [u32; 3],
    metres: [f64; 3],
    travel_turn: [f64; 3],
    /// Route orders (new paths asked of navigation), all controls.
    orders: u32,
    serials: Vec<f64>,
    order_tick: Vec<u32>,
    /// What the controller held, by count kind.
    causes: [BTreeMap<String, u32>; COUNTS.len()],
    /// Where, by count kind, in 8 m cells (x, z) with the mean height.
    cells: [BTreeMap<(i32, i32), (u32, f64)>; COUNTS.len()],
    /// Class speeds seen: (MaxSpeed, Acceleration) -> bots.
    classes: BTreeMap<String, u32>,
    /// The public bot-quality measure (four samples a second of each life on
    /// foot, ten-second windows): its lives, steps and windows.
    lives: HashMap<u32, Life>,
    quality: Quality,
}

/// One life on foot, sampled four times a second: its current ten-second window.
struct Life {
    generation: f64,
    tick: u32,
    points: Vec<(f64, f64)>,
}

/// Sums of the ten-second windows and the quarter-second steps of every life on foot.
#[derive(Default)]
struct Quality {
    windows: u32,
    reversals: u32,
    path: f64,
    net: f64,
    staying: u32,
    staying_path: f64,
    staying_reversals: u32,
    pinball: u32,
    over_six: u32,
    /// Quarter-second steps under 0.5 m/s, 0.5 to 3.5, over 3.5.
    steps: [u32; 3],
    /// Samples on foot, and those with a teammate within 1.5 m (2 m of height).
    samples: u32,
    mate: u32,
    /// Where the pinball windows ended, in 8 m cells.
    pinball_cells: BTreeMap<(i32, i32), (u32, f64)>,
}

/// Window points (ten seconds at four a second), the step without a direction, and the window bars.
const WINDOW: usize = 40;
const MIN_STEP: f64 = 0.05;
const STAY_NET: f64 = 4.0;
const PIN_REVERSALS: u32 = 6;
const PIN_PATH: f64 = 15.0;

/// (path, net, reversals) of a window: a reversal is two steps of over 5 cm whose directions oppose.
fn window_stats(points: &[(f64, f64)]) -> (f64, f64, u32) {
    let (mut path, mut reversals, mut previous) = (0.0, 0, None::<(f64, f64)>);
    for pair in points.windows(2) {
        let (dx, dz) = (pair[1].0 - pair[0].0, pair[1].1 - pair[0].1);
        let d = dx.hyp(dz);
        path += d;
        if d <= MIN_STEP {
            continue;
        }
        if previous.is_some_and(|p| dx * p.0 + dz * p.1 < 0.0) {
            reversals += 1;
        }
        previous = Some((dx, dz));
    }
    let (first, last) = (points[0], points[points.len() - 1]);
    (path, (last.0 - first.0).hyp(last.1 - first.1), reversals)
}

/// The simulation's own float functions (v8math), as methods.
trait Js {
    fn hyp(self, other: f64) -> f64;
    fn at2(self, other: f64) -> f64;
    fn lo(self, other: f64) -> f64;
    fn hi(self, other: f64) -> f64;
}

impl Js for f64 {
    fn hyp(self, other: f64) -> f64 {
        v8math::hypot(self, other)
    }
    fn at2(self, other: f64) -> f64 {
        v8math::atan2(self, other)
    }
    fn lo(self, other: f64) -> f64 {
        v8math::min(self, other)
    }
    fn hi(self, other: f64) -> f64 {
        v8math::max(self, other)
    }
}

fn wrap(a: f64) -> f64 {
    let mut d = a % std::f64::consts::TAU;
    if d > std::f64::consts::PI {
        d -= std::f64::consts::TAU;
    } else if d < -std::f64::consts::PI {
        d += std::f64::consts::TAU;
    }
    d
}

/// Distance on the ground from `p` to the segment a..b.
fn to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dz * dz;
    let t = if l2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / l2).hi(0.0).lo(1.0) } else { 0.0 };
    ((p.0 - a.0 - t * dx).hyp(p.1 - a.1 - t * dz), t)
}

impl BotMotion {
    pub fn sample(&mut self, context: &Context, tick: u32) -> Result<(), Error> {
        context.owned(|w| self.read(w, tick))
    }

    fn count(&mut self, team: usize, kind: usize, cause: &str, at: [f64; 3]) {
        self.counts[team][kind] += 1;
        *self.causes[kind].entry(cause.to_string()).or_default() += 1;
        let cell = self.cells[kind].entry(((at[0] / CELL).floor() as i32, (at[2] / CELL).floor() as i32)).or_insert((0, 0.0));
        cell.0 += 1;
        cell.1 += at[1];
    }

    /// How far outside every hub disc and arc corridor of the map's planning graph.
    fn off_graph(w: &Root, at: [f64; 3]) -> Option<f64> {
        let nav = &w.ai.battle()?.state.navigation.nav;
        let p = (at[0], at[2]);
        let mut best = f64::INFINITY;
        if let Some(g) = nav.swbf2.as_ref().and_then(|s| s.graph.as_ref()) {
            for h in &g.hubs {
                best = best.lo((p.0 - h.x).hyp(p.1 - h.z) - h.radius);
            }
            for a in &g.arcs {
                let (Some(s), Some(e)) = (g.hubs.get(a.start), g.hubs.get(a.end)) else { continue };
                let (d, t) = to_segment(p, (s.x, s.z), (e.x, e.z));
                best = best.lo(d - (s.radius + t * (e.radius - s.radius)));
            }
        } else {
            let g = nav.common.graph.as_ref()?;
            for h in &g.hubs {
                best = best.lo((p.0 - h.x).hyp(p.1 - h.z) - h.radius);
            }
            for a in &g.arcs {
                let (Some(s), Some(e)) = (g.hubs.get(a.a), g.hubs.get(a.b)) else { continue };
                let (d, t) = to_segment(p, (s.x, s.z), (e.x, e.z));
                best = best.lo(d - (s.radius + t * (e.radius - s.radius)));
            }
        }
        best.is_finite().then_some(best)
    }

    /// Four times a second: every bot on foot (alive, not seated) adds a point to its life's window.
    fn sample_quality(&mut self, w: &Root, tick: u32) {
        let store = &w.sim.store;
        let mut feet: Vec<(u32, f64, [f64; 3])> = Vec::new();
        for character in &store.spawning.characters {
            let Some(ch) = store.character.get(*character) else { continue };
            if ch.human {
                continue;
            }
            let Some((r, unit)) = ch.unit.and_then(|u| store.unit.get(u).map(|b| (u, b))).filter(|(_, b)| b.alive && !b.combat.dead)
            else {
                continue;
            };
            let crate::gen::UnitBody::Soldier(s) = &unit.soldier else { continue };
            if unit.seat.is_some() || w.in_space_craft(r) {
                self.lives.remove(&r.slot);
                continue;
            }
            feet.push((r.slot, ch.team, s.position));
            let point = (s.position[0], s.position[2]);
            let life = self.lives.entry(r.slot).or_insert(Life { generation: unit.generation, tick, points: Vec::with_capacity(WINDOW) });
            let cut = life.generation != unit.generation || life.tick + 15 != tick
                || life.points.last().is_some_and(|p| (p.0 - point.0).hyp(p.1 - point.1) > 15.0);
            if cut {
                life.generation = unit.generation;
                life.points.clear();
            }
            life.tick = tick;
            if let Some(p) = life.points.last() {
                let v = (p.0 - point.0).hyp(p.1 - point.1) / 0.25;
                self.quality.steps[if v < 0.5 { 0 } else if v < 3.5 { 1 } else { 2 }] += 1;
            }
            life.points.push(point);
            if life.points.len() == WINDOW {
                let (path, net, reversals) = window_stats(&life.points);
                let q = &mut self.quality;
                q.windows += 1;
                q.reversals += reversals;
                q.path += path;
                q.net += net;
                if reversals > PIN_REVERSALS {
                    q.over_six += 1;
                }
                if net < STAY_NET {
                    q.staying += 1;
                    q.staying_path += path;
                    q.staying_reversals += reversals;
                    if reversals > PIN_REVERSALS || path > PIN_PATH {
                        q.pinball += 1;
                        let cell = q.pinball_cells.entry(((point.0 / CELL).floor() as i32, (point.1 / CELL).floor() as i32)).or_insert((0, 0.0));
                        cell.0 += 1;
                        cell.1 += s.position[1];
                    }
                }
                // The next window starts at the next point.
                life.points.clear();
                life.tick = tick;
            }
        }
        for (i, a) in feet.iter().enumerate() {
            self.quality.samples += 1;
            let near = feet.iter().enumerate().any(|(j, b)| {
                j != i && b.1 == a.1 && (b.2[0] - a.2[0]).hyp(b.2[2] - a.2[2]) < 1.5 && (b.2[1] - a.2[1]).abs() < 2.0
            });
            self.quality.mate += u32::from(near);
        }
    }

    fn read(&mut self, w: &Root, tick: u32) {
        use crate::ai::control::agents::AgentKind;
        use crate::ai::owned::entities::Entity;
        let store = &w.sim.store;
        let battle = w.ai.battle();
        let swbf2 = w.movement.family() == bfe_family::GameFamily::Swbf2;
        // Route orders: each control's order serial.
        if let Some(battle) = battle {
            let controls = &battle.state.navigation.nav.common.controls;
            if self.serials.len() < controls.len() {
                self.serials.resize(controls.len(), 0.0);
                self.order_tick.resize(controls.len(), 0);
            }
            for (i, c) in controls.iter().enumerate() {
                if c.serial > self.serials[i] {
                    if c.serial - self.serials[i] < 100.0 {
                        self.orders += (c.serial - self.serials[i]) as u32;
                        if self.order_tick[i] > 0 && tick - self.order_tick[i] < 60 {
                            self.counts[0][QUICK_ORDERS] += 1;
                        }
                    }
                    self.order_tick[i] = tick;
                }
                self.serials[i] = c.serial;
            }
        }
        let rules = crate::battle::f4_tail::event_rules_in(&w.battle);
        let bots = rules.and_then(|r| r.goal_bots_view());
        let mut controller_of: HashMap<u32, usize> = HashMap::new();
        if let Some(battle) = battle {
            for &ci in &battle.runtime.core.live {
                let c = &battle.runtime.core.controllers[ci];
                if let Some(Entity::Unit(r)) = c.unit.and_then(|key| battle.state.entities.get(key)) {
                    if store.unit.get(r).is_some_and(|u| u.generation == c.generation) {
                        controller_of.insert(r.slot, ci);
                    }
                }
            }
        }
        let second = tick.is_multiple_of(60);
        if tick.is_multiple_of(15) {
            self.sample_quality(w, tick);
        }
        for character in &store.spawning.characters {
            let Some(ch) = store.character.get(*character) else { continue };
            if ch.human {
                continue;
            }
            let team = (ch.team.hi(0.0) as usize).min(2);
            let Some((r, unit)) = ch.unit.and_then(|u| store.unit.get(u).map(|b| (u, b))).filter(|(_, b)| b.alive && !b.combat.dead)
            else {
                continue;
            };
            let crate::gen::UnitBody::Soldier(s) = &unit.soldier else { continue };
            let on_foot = unit.seat.is_none()
                && s.grounded
                && s.air.is_none()
                && matches!(s.posture, crate::gen::Posture::Stand | crate::gen::Posture::Crouch);
            if !on_foot {
                self.bodies.remove(&r.slot);
                continue;
            }
            let class = format!("max{:.1} accel{:.1}", s.max_speed, s.accel);
            // What the controller held.
            let (cause, fighting) = match (battle, controller_of.get(&r.slot)) {
                (Some(battle), Some(&ci)) => {
                    let c = &battle.runtime.core.controllers[ci];
                    let target = c.target.is_some_and(|t| match battle.state.entities.get(t.unit) {
                        Some(Entity::Unit(tr)) => store.unit.get(tr).is_some_and(|u| u.alive && !u.combat.dead && u.generation == t.generation),
                        _ => true,
                    });
                    let fighting = c.fsm.state == crate::ai::control::controller::state::COMBAT && target;
                    let agent = c.agent.as_ref().map_or("-".to_string(), |a| {
                        let kind = match &a.kind {
                            AgentKind::Wait { .. } => "wait",
                            AgentKind::WaitSecondary => "waitSecondary",
                            AgentKind::Random { .. } => "random",
                            AgentKind::Follow { .. } => "follow",
                            AgentKind::Hold { .. } => "hold",
                            AgentKind::Board { .. } => "board",
                            AgentKind::Unboard => "unboard",
                            AgentKind::Objective(_) => "objective",
                            AgentKind::Foreign(crate::ai::control::world::ForeignKind::Combat) => "combat",
                            AgentKind::Foreign(_) => "foreign",
                            AgentKind::MissingCombat => "missingCombat",
                        };
                        format!("{kind}{}", a.fsm.state)
                    });
                    let (goal, plan) = bots.map_or(("-", "-"), |b| b.observe(c.character));
                    let aim = match c.aim_state as i32 {
                        0 => "target",
                        1 => "look",
                        _ => "path",
                    };
                    // How far the waypoint lies on the flat, and above or below the feet.
                    let wp = c.request.waypoint;
                    let near = (wp.x - s.position[0]).hyp(wp.z - s.position[2]);
                    let near = if !c.request.valid { "-" } else if near < 0.5 { "<0.5" } else if near < 1.0 { "<1" } else if near < 3.0 { "<3" } else { ">3" };
                    let step = if c.request.valid && (wp.y - s.position[1]).abs() >= 0.55 { " dy" } else { "" };
                    let side = c.avoid_side();
                    let side = if side > 0.0 { " side+" } else if side < 0.0 { " side-" } else { "" };
                    (format!("fsm{} {agent} {goal}/{plan} aim:{aim}{} route{} req{} wp{near}{step}{side}", c.fsm.state, if fighting { " fighting" } else { "" },
                        u8::from(c.has_executor()), u8::from(c.request.valid)), fighting)
                }
                _ => ("no controller".to_string(), false),
            };
            let at = s.position;
            let fresh = Body {
                generation: unit.generation,
                tick,
                at,
                yaw: s.aim_yaw,
                velocity: s.velocity,
                run: Run::default(),
                last_big: None,
                moving: false,
                since: tick,
                previous_span: None,
                gait: 0,
                gait_since: tick,
                gait_before: None,
                heading: None,
                travel: None,
                seconds: [(at, 0.0, false); 6],
                second_count: 0,
                path: 0.0,
            };
            let entry = self.bodies.entry(r.slot).or_insert_with(|| fresh.clone());
            if entry.generation != unit.generation || entry.tick + 1 != tick {
                *entry = fresh;
                *self.classes.entry(class).or_default() += 1;
                continue;
            }
            let mut b = entry.clone();
            self.foot_ticks[team] += 1;
            let (vx, vz) = (s.velocity[0], s.velocity[2]);
            let speed = vx.hyp(vz);
            let (dx, dz) = (at[0] - b.at[0], at[2] - b.at[2]);
            let step = dx.hyp(dz);
            let (rx, rz) = (dx / DT, dz / DT);
            let real = rx.hyp(rz);
            let teleport = step > 2.0;
            // Facing reversals.
            let dyaw = wrap(s.aim_yaw - b.yaw);
            if dyaw.abs() >= 1e-4 {
                let sign = dyaw.signum();
                if sign == b.run.sign {
                    b.run.size += dyaw.abs();
                    b.run.end = tick;
                } else {
                    if b.run.size >= TURN {
                        b.last_big = Some(b.run);
                    }
                    b.run = Run { sign, size: dyaw.abs(), start: tick, end: tick, counted: false };
                }
                if !b.run.counted && b.run.size >= TURN && tick - b.run.start <= REVERSE_TICKS {
                    if let Some(last) = b.last_big.filter(|l| l.sign != b.run.sign && b.run.start - l.end <= REVERSE_TICKS) {
                        b.run.counted = true;
                        self.count(team, REVERSALS, &cause, at);
                        if last.size >= 3.0 * TURN {
                            self.count(team, BIG_REVERSALS, &cause, at);
                        }
                    }
                }
            }
            // Stops and starts.
            let moving = if b.moving { speed >= STOPPED } else { speed >= GO };
            if moving != b.moving {
                let span = tick - b.since;
                if span < STUTTER_TICKS && b.previous_span.is_some() {
                    self.count(team, STUTTERS, &cause, at);
                }
                b.previous_span = Some(span);
                b.moving = moving;
                b.since = tick;
            }
            // The drawn gait (idle, walk, run) chosen and dropped again within half a second.
            let strides = if swbf2 { speed * speed >= if b.gait != 0 { STRIDE_HELD_SQ } else { STRIDE_FROM_STAND_SQ } } else { speed > STRIDE };
            let gait = if speed >= RUN_FRACTION * s.max_speed { 2 } else if strides { 1 } else { 0 };
            if gait != b.gait {
                if let Some((before, at_tick)) = b.gait_before {
                    if before == gait && tick - at_tick <= REVERSE_TICKS {
                        self.count(team, GAIT_FLIPS, &cause, at);
                    }
                }
                b.gait_before = Some((b.gait, tick));
                b.gait = gait;
                b.gait_since = tick;
            }
            // Travel direction turned round within a quarter second.
            if speed >= GO {
                let heading = vx.at2(vz);
                if let Some((h, t)) = b.heading {
                    if tick - t <= 15 && wrap(heading - h).abs() > 2.094 {
                        self.count(team, DIR_FLIPS, &cause, at);
                        b.heading = Some((heading, tick));
                    } else if tick - t > 15 {
                        b.heading = Some((heading, tick));
                    }
                } else {
                    b.heading = Some((heading, tick));
                }
            }
            if !teleport {
                // Feet and body: the drawn stride follows the velocity; the body follows the position.
                let miss = (rx - vx).hyp(rz - vz);
                if speed >= GO {
                    self.moving_ticks[team] += 1;
                    if real < 0.4 * speed {
                        self.count(team, TREADMILL, &cause, at);
                    }
                    let side = wrap(vx.at2(vz) - s.aim_yaw).abs();
                    if side > 2.094 {
                        self.count(team, BACK, &cause, at);
                    } else if side > 1.047 {
                        self.count(team, SIDE, &cause, at);
                    }
                }
                if miss >= SLIDE && real >= 0.5 && real >= 0.4 * speed {
                    if speed < STOPPED {
                        self.count(team, SLIDE_STILL, &cause, at);
                    } else {
                        self.count(team, SLIDE_TICKS, &cause, at);
                    }
                }
                let dv = (vx - b.velocity[0]).hyp(vz - b.velocity[2]);
                if dv > 1.5 * std::f64::consts::SQRT_2 * s.accel * DT + 1e-6 {
                    self.count(team, ACCEL, &cause, at);
                }
                b.path += step;
            }
            // Travel turn away from a fight: how much the real travel direction turns, tick to tick.
            let travel = (!teleport && real >= GO).then(|| dx.at2(dz));
            if !fighting {
                if let (Some(now), Some(before)) = (travel, b.travel) {
                    self.metres[team] += step;
                    self.travel_turn[team] += wrap(now - before).abs();
                }
            }
            b.travel = travel;
            // Once a second: wandering and off the graph.
            if second {
                b.seconds.rotate_right(1);
                b.seconds[0] = (at, b.path, fighting);
                b.second_count += 1;
                let walked = b.second_count >= 2 && b.seconds[0].1 - b.seconds[1].1 >= 1.0;
                if walked && !fighting {
                    self.walk_seconds[team] += 1;
                    if Self::off_graph(w, at).is_some_and(|d| d > OFF_GRAPH) {
                        self.count(team, OFF, &cause, at);
                    }
                }
                if b.second_count >= 6 && b.seconds.iter().all(|s| !s.2) {
                    let path = b.seconds[0].1 - b.seconds[5].1;
                    let net = (b.seconds[0].0[0] - b.seconds[5].0[0]).hyp(b.seconds[0].0[2] - b.seconds[5].0[2]);
                    if path >= 10.0 && net < 0.4 * path {
                        self.count(team, WANDER, &cause, at);
                    }
                }
            }
            b.tick = tick;
            b.at = at;
            b.yaw = s.aim_yaw;
            b.velocity = s.velocity;
            self.bodies.insert(r.slot, b);
        }
    }

    /// The whole account as one JSON object.
    pub fn json(&self) -> String {
        let mut out = String::from("{\"footTicks\":");
        let _ = write!(out, "{:?},\"movingTicks\":{:?},\"walkSeconds\":{:?},\"metres\":[{:.1},{:.1},{:.1}],\"travelTurn\":[{:.2},{:.2},{:.2}],\"orders\":{}",
            self.foot_ticks, self.moving_ticks, self.walk_seconds, self.metres[0], self.metres[1], self.metres[2],
            self.travel_turn[0], self.travel_turn[1], self.travel_turn[2], self.orders);
        let q = &self.quality;
        let _ = write!(out, ",\"quality\":{{\"windows\":{},\"reversals\":{},\"path\":{:.1},\"net\":{:.1},\"staying\":{},\"stayingPath\":{:.1},\"stayingReversals\":{},\"pinball\":{},\"overSix\":{},\"steps\":{:?},\"samples\":{},\"mate\":{}",
            q.windows, q.reversals, q.path, q.net, q.staying, q.staying_path, q.staying_reversals, q.pinball, q.over_six, q.steps, q.samples, q.mate);
        let mut cells: Vec<_> = q.pinball_cells.iter().collect();
        cells.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        let list: Vec<String> = cells.iter().take(8).map(|((x, z), (n, y))| {
            format!("[{:.0},{:.1},{:.0},{n}]", (f64::from(*x) + 0.5) * CELL, y / f64::from(*n), (f64::from(*z) + 0.5) * CELL)
        }).collect();
        let _ = write!(out, ",\"pinballCells\":[{}]}}", list.join(","));
        out.push_str(",\"counts\":{");
        for (i, name) in COUNTS.iter().enumerate() {
            let row: Vec<u32> = (0..3).map(|t| self.counts[t][i]).collect();
            let _ = write!(out, "{}\"{name}\":{row:?}", if i == 0 { "" } else { "," });
        }
        out.push_str("},\"classes\":{");
        let list: Vec<String> = self.classes.iter().map(|(k, n)| format!("\"{k}\":{n}")).collect();
        out.push_str(&list.join(","));
        out.push_str("},\"causes\":{");
        for (i, name) in COUNTS.iter().enumerate() {
            let mut rows: Vec<_> = self.causes[i].iter().collect();
            rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let list: Vec<String> = rows.iter().take(12).map(|(k, n)| format!("[\"{k}\",{n}]")).collect();
            let _ = write!(out, "{}\"{name}\":[{}]", if i == 0 { "" } else { "," }, list.join(","));
        }
        out.push_str("},\"cells\":{");
        for (i, name) in COUNTS.iter().enumerate() {
            let mut cells: Vec<_> = self.cells[i].iter().collect();
            cells.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
            let list: Vec<String> = cells.iter().take(8).map(|((x, z), (n, y))| {
                format!("[{:.0},{:.1},{:.0},{n}]", (f64::from(*x) + 0.5) * CELL, y / f64::from(*n), (f64::from(*z) + 0.5) * CELL)
            }).collect();
            let _ = write!(out, "{}\"{name}\":[{}]", if i == 0 { "" } else { "," }, list.join(","));
        }
        out.push_str("}}");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_beside_a_segment_is_measured_square_to_it() {
        let (d, t) = to_segment((1.0, 1.0), (0.0, 0.0), (0.0, 4.0));
        assert!((d - 1.0).abs() < 1e-9 && (t - 0.25).abs() < 1e-9);
        assert!((wrap(3.0 * std::f64::consts::PI) - std::f64::consts::PI).abs() < 1e-9);
    }

    #[test]
    fn a_soldier_stepping_to_and_fro_reads_a_reversal_each_turn_and_a_runner_none() {
        let to_and_fro: Vec<(f64, f64)> = (0..40).map(|i| (if (i / 2) % 2 == 0 { f64::from(i % 2) } else { 1.0 - f64::from(i % 2) }, 0.0)).collect();
        let (_, _, reversals) = window_stats(&to_and_fro);
        assert!(reversals >= 18, "{reversals}");
        let runner: Vec<(f64, f64)> = (0..40).map(|i| (f64::from(i), 0.0)).collect();
        assert_eq!(window_stats(&runner), (39.0, 39.0, 0));
    }
}
