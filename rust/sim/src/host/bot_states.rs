//! What every bot of a battle is doing, second by second, for tools (the
//! 2005 mission harness's `BFE_BOT_STATES`). Each second each bot of the
//! roster falls in one state: waiting for a body, seated, capturing (inside
//! the capture region of a post its team does not hold), fighting (combat
//! with a live target), walking (moved a metre or more in the second),
//! spinning (stood and turned half a turn or more), stuck (asked to move and
//! did not), stalled (holds a route and asks no move), no route (an order to
//! go somewhere and no route), or idle (no order to go anywhere). Command
//! post changes are counted by the team that took them. Nothing in a battle
//! reads it; a host calls `sample` after every tick and `json` at the end.
use crate::abi::context::{Context, Error};
use crate::world::owner::World as Root;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

/// The states, in the order a bot-second is tested and reported.
pub const STATES: [&str; 10] =
    ["dead", "seated", "capturing", "fighting", "walking", "spinning", "stuck", "stalled", "noRoute", "idle"];
const DEAD: usize = 0;
const SEATED: usize = 1;
const CAPTURING: usize = 2;
const FIGHTING: usize = 3;
const WALKING: usize = 4;
const SPINNING: usize = 5;
const STUCK: usize = 6;
const STALLED: usize = 7;
const NO_ROUTE: usize = 8;
const IDLE: usize = 9;
const TEAMS: usize = 4;
/// Metres a second that count as moving.
const MOVED: f64 = 1.0;
/// Turning in one second, standing, that counts as spinning (half a turn).
const SPUN: f64 = std::f64::consts::PI;
/// Size of the cells standing bots are counted in.
const CELL: f64 = 8.0;

#[derive(Clone, Copy)]
struct Body {
    generation: f64,
    second_ago: [f64; 3],
    yaw: f64,
    turned: f64,
}

#[derive(Default)]
pub struct BotStates {
    bodies: HashMap<u32, Body>,
    /// Bot-seconds by team and state.
    seconds: [[u32; STATES.len()]; TEAMS],
    /// Standing bot-seconds by state and cell (x, z) with the mean height.
    cells: HashMap<(usize, i32, i32), (u32, f64)>,
    /// Bot-seconds of the standing states by what the controller held.
    detail: [BTreeMap<String, u32>; STATES.len()],
    /// Bot-seconds by state and plan of the goal bots.
    plans: [BTreeMap<String, u32>; STATES.len()],
    /// Each post's owner a second ago, by name.
    posts: BTreeMap<String, f64>,
    /// Posts taken by each team, per minute.
    taken: Vec<[u32; TEAMS]>,
    neutralised: [u32; TEAMS],
    first_capture: Option<u32>,
    seconds_run: u32,
    /// This second's bots (team, position, state), and per team the bot-seconds walking (not fighting, not
    /// capturing) with a soldier of the other side within 20 m (distance only: walls are not looked at).
    this_second: Vec<(usize, [f64; 3], usize)>,
    walk_past: [u32; TEAMS],
    /// The AI's cost counters as last read: registry queries (peak calls and members in one tick, all calls and
    /// members) and 2005 route walks begun (peak in one tick, all).
    cost: [u32; 13],
    /// A spot to watch (x, z, radius): every second, one `SPOT` line on stdout per bot within the radius
    /// across the ground, with its state and what its controller holds.
    pub spot: Option<[f64; 3]>,
    /// A `POST` line on stdout whenever a command post changes hands (tick, name, team before, team after).
    pub post_log: bool,
}

fn yaw_step(a: f64, b: f64) -> f64 {
    let mut d = (b - a) % std::f64::consts::TAU;
    if d > std::f64::consts::PI {
        d -= std::f64::consts::TAU;
    } else if d < -std::f64::consts::PI {
        d += std::f64::consts::TAU;
    }
    d.abs()
}

impl BotStates {
    /// Reads the world: turning every five ticks, the states once a second.
    pub fn sample(&mut self, context: &Context, tick: u32) -> Result<(), Error> {
        if tick % 5 != 0 {
            return Ok(());
        }
        let second = tick % 60 == 0;
        context.owned(|w| self.read(w, tick, second))
    }

    fn read(&mut self, w: &Root, tick: u32, second: bool) {
        use crate::ai::owned::entities::Entity;
        let store = &w.sim.store;
        if second {
            self.seconds_run += 1;
            self.read_posts(w, tick);
        }
        let rules = crate::battle::f4_tail::event_rules_in(&w.battle);
        let bots = rules.and_then(|r| r.goal_bots_view());
        let battle = w.ai.battle();
        if let Some(b) = battle {
            let q = b.state.queries.work.get();
            let r = b.state.navigation.nav.swbf2.as_ref().map_or([0; 3], |s| s.route_starts);
            let k = b.state.queries.by_kind.get();
            self.cost = [q[2], q[3], q[4], q[5], r[1], r[2], k[0], k[1], k[2], k[3], k[4], k[5], b.state.queries.scans_peak.get()];
        }
        // Each living bot body's controller, by unit slot.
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
        for character in &store.spawning.characters {
            let Some(ch) = store.character.get(*character) else { continue };
            if ch.human { continue; }
            let team = (ch.team.max(0.0) as usize).min(TEAMS - 1);
            let body = ch.unit.and_then(|u| store.unit.get(u).map(|b| (u, b))).filter(|(_, b)| b.alive && !b.combat.dead);
            let Some((r, unit)) = body else {
                if second { self.seconds[team][DEAD] += 1; }
                continue;
            };
            let seated = unit.seat.is_some() || second && w.in_space_craft(r);
            let (at, yaw) = match &unit.soldier {
                crate::gen::UnitBody::Soldier(s) => (s.position, s.aim_yaw),
                crate::gen::UnitBody::Droideka(d) => (d.position, d.aim_yaw),
                _ => {
                    if second { self.seconds[team][if seated { SEATED } else { IDLE }] += 1; }
                    continue;
                }
            };
            let fresh = Body { generation: unit.generation, second_ago: at, yaw, turned: 0.0 };
            let body = self.bodies.entry(r.slot).or_insert(fresh);
            if body.generation != unit.generation {
                *body = fresh;
            }
            body.turned += yaw_step(body.yaw, yaw);
            body.yaw = yaw;
            if !second { continue; }
            let moved = ((at[0] - body.second_ago[0]).powi(2) + (at[1] - body.second_ago[1]).powi(2)
                + (at[2] - body.second_ago[2]).powi(2)).sqrt();
            let turned = body.turned;
            body.second_ago = at;
            body.turned = 0.0;
            if seated {
                self.seconds[team][SEATED] += 1;
                continue;
            }
            let (Some(battle), Some(&ci)) = (battle, controller_of.get(&r.slot)) else {
                self.seconds[team][IDLE] += 1;
                *self.detail[IDLE].entry("no controller".into()).or_default() += 1;
                continue;
            };
            let entities = &battle.state.entities;
            let c = &battle.runtime.core.controllers[ci];
            let point = three::Vector3::new(at[0], at[1], at[2]);
            let capturing = store.post.iter().any(|(_, p)| {
                p.active && p.team != unit.team && crate::battle::posts::contains(p, &point)
            });
            let target = c.target.is_some_and(|t| match entities.get(t.unit) {
                Some(Entity::Unit(tr)) => store.unit.get(tr).is_some_and(|u| u.alive && !u.combat.dead && u.generation == t.generation),
                _ => true,
            });
            let fighting = c.fsm.state == crate::ai::control::controller::state::COMBAT && target;
            let request = c.request.valid.then(|| {
                let s = c.request.steering_target;
                (s.x - at[0]).hypot(s.z - at[2])
            });
            let wants = request.is_some_and(|d| d > 1.5);
            let route = c.has_executor();
            let (goal, plan) = bots.map_or(("none", "none"), |b| b.observe(c.character));
            // An objective order's post: its owner as this bot sees it.
            let objective = match c.agent.as_ref().map(|a| &a.kind) {
                Some(crate::ai::control::agents::AgentKind::Objective(o)) => o.post.and_then(|i| battle.state.population.post(i)),
                _ => crate::battle::posts::spawn_post(ch.objective),
            };
            let post = objective.map_or("-", |p| {
                let (owner, _) = crate::battle::posts::team_of(store, p);
                if owner == unit.team { "own" } else if owner <= 0.0 { "free" } else { "foe" }
            });
            let state = if capturing {
                CAPTURING
            } else if fighting {
                FIGHTING
            } else if moved >= MOVED {
                WALKING
            } else if turned >= SPUN {
                SPINNING
            } else if wants {
                STUCK
            } else if route {
                STALLED
            } else if plan != "idle" && plan != "none" || c.commands.current.kind == crate::ai::control::controller::goal::OBJECTIVE {
                NO_ROUTE
            } else {
                IDLE
            };
            self.seconds[team][state] += 1;
            self.this_second.push((team, at, state));
            let agent = c.agent.as_ref().map_or(-1.0, |a| a.fsm.state);
            *self.plans[state].entry(format!("{goal}/{plan} post {post} agent{agent}")).or_default() += 1;
            let watched = self.spot.is_some_and(|[x, z, r]| v8math::hypot(at[0] - x, at[2] - z) <= r);
            if state >= SPINNING || watched {
                if state >= SPINNING {
                    let key = (state, (at[0] / CELL).floor() as i32, (at[2] / CELL).floor() as i32);
                    let cell = self.cells.entry(key).or_insert((0, 0.0));
                    cell.0 += 1;
                    cell.1 += at[1];
                }
                let helper = c.agent.as_ref().map_or("-", |a| match (a.helper_arrived(), a.helper_failed()) {
                    (true, true) => "AF",
                    (true, false) => "A",
                    (false, true) => "F",
                    (false, false) => "go",
                });
                // How far the objective's post stands, in 10 m steps.
                let far = objective.and_then(|p| match p {
                    crate::gen::SpawnPost::Post(r) => store.post.get(r).map(|q| q.position),
                    crate::gen::SpawnPost::MobilePost(_) => None,
                }).map_or("-".into(), |q| format!("{}", ((q[0] - at[0]).hypot(q[2] - at[2]) / 10.0).floor() * 10.0));
                // The combat agent's engagement pattern and its state, when the bot is fighting.
                let pattern = battle.state.agents.get_core(ci).and_then(|a| match &a.behavior {
                    crate::ai::owned::agents::Behavior::Combat(m) => Some((m.pattern, m.patterns.state)),
                    _ => None,
                }).map_or("-".to_string(), |(p, s)| format!("{p}:{s}"));
                let key = format!("fsm{} agent{agent} pat{pattern} cmd{} {goal}/{plan} post {post} at{far} helper {helper} exec{}:{} req{}", c.fsm.state,
                    c.commands.current.kind, c.executor_status(), u8::from(route),
                    request.map_or("-".into(), |d| format!("{:.0}", d.min(99.0))));
                if watched {
                    let s = c.request.steering_target;
                    println!("SPOT {tick} slot {} team {team} at [{:.1},{:.1},{:.1}] {} {key} steer [{:.1},{:.1},{:.1}]",
                        r.slot, at[0], at[1], at[2], STATES[state], s.x, s.y, s.z);
                }
                if state >= SPINNING {
                    *self.detail[state].entry(key).or_default() += 1;
                }
            }
        }
        if second {
            for (team, at, state) in &self.this_second {
                if *state != WALKING || !(1..=2).contains(team) {
                    continue;
                }
                let near = self.this_second.iter().any(|(t, p, _)| (1..=2).contains(t) && t != team
                    && {
                        let (x, y, z) = (p[0] - at[0], p[1] - at[1], p[2] - at[2]);
                        x * x + y * y + z * z < 400.0
                    });
                if near {
                    self.walk_past[*team] += 1;
                }
            }
            self.this_second.clear();
        }
    }

    fn read_posts(&mut self, w: &Root, tick: u32) {
        let minute = (tick.saturating_sub(1) / 3_600) as usize;
        if self.taken.len() <= minute {
            self.taken.resize(minute + 1, [0; TEAMS]);
        }
        for (_, post) in w.sim.store.post.iter() {
            let name = String::from_utf16_lossy(w.sim.strings.units(post.name));
            let was = self.posts.insert(name, post.team);
            let Some(was) = was else { continue };
            if was == post.team { continue; }
            if self.post_log {
                println!("POST {tick} {} {was} -> {}", String::from_utf16_lossy(w.sim.strings.units(post.name)), post.team);
            }
            let team = (post.team.max(0.0) as usize).min(TEAMS - 1);
            if post.team > 0.0 {
                self.taken[minute][team] += 1;
                self.first_capture.get_or_insert(tick);
            } else {
                self.neutralised[(was.max(0.0) as usize).min(TEAMS - 1)] += 1;
            }
        }
    }

    /// The whole account as one JSON object.
    pub fn json(&self) -> String {
        let mut out = String::from("{\"seconds\":");
        let _ = write!(out, "{}", self.seconds_run);
        out.push_str(",\"states\":[");
        for (i, name) in STATES.iter().enumerate() {
            let row: Vec<u32> = (0..TEAMS).map(|t| self.seconds[t][i]).collect();
            let _ = write!(out, "{}\"{name}\":{row:?}", if i == 0 { "{" } else { "," });
        }
        out.push_str("}],\"taken\":[");
        for (i, minute) in self.taken.iter().enumerate() {
            let _ = write!(out, "{}{minute:?}", if i == 0 { "" } else { "," });
        }
        let _ = write!(out, "],\"neutralised\":{:?},\"firstCapture\":{},\"walkPast\":{:?},\"cost\":{:?}", self.neutralised,
            self.first_capture.map_or("null".into(), |t| t.to_string()), self.walk_past, self.cost);
        out.push_str(",\"cells\":{");
        for state in SPINNING..STATES.len() {
            let mut cells: Vec<_> = self.cells.iter().filter(|((s, _, _), _)| *s == state).collect();
            cells.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
            let list: Vec<String> = cells.iter().take(8).map(|((_, x, z), (n, y))| {
                format!("[{:.0},{:.1},{:.0},{n}]", (f64::from(*x) + 0.5) * CELL, y / f64::from(*n), (f64::from(*z) + 0.5) * CELL)
            }).collect();
            let _ = write!(out, "{}\"{}\":[{}]", if state == SPINNING { "" } else { "," }, STATES[state], list.join(","));
        }
        out.push_str("},\"detail\":{");
        for state in SPINNING..STATES.len() {
            let mut rows: Vec<_> = self.detail[state].iter().collect();
            rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let list: Vec<String> = rows.iter().take(12).map(|(k, n)| format!("[\"{k}\",{n}]")).collect();
            let _ = write!(out, "{}\"{}\":[{}]", if state == SPINNING { "" } else { "," }, STATES[state], list.join(","));
        }
        out.push_str("},\"plans\":{");
        for (state, plans) in self.plans.iter().enumerate() {
            let mut rows: Vec<_> = plans.iter().collect();
            rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let list: Vec<String> = rows.iter().take(12).map(|(k, n)| format!("[\"{k}\",{n}]")).collect();
            let _ = write!(out, "{}\"{}\":[{}]", if state == 0 { "" } else { "," }, STATES[state], list.join(","));
        }
        out.push_str("}}");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_is_measured_the_short_way_round() {
        assert!((yaw_step(0.1, -0.1) - 0.2).abs() < 1e-9);
        assert!((yaw_step(3.1, -3.1) - (std::f64::consts::TAU - 6.2)).abs() < 1e-9);
        assert!(yaw_step(1.0, 1.0) == 0.0);
    }
}
