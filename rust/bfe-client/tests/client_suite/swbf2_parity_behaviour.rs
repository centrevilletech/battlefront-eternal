//! Behaviour rows for the parity page (`docs/parity-harness.md`): a scripted 2005 soldier in a headless battle, driven
//! through the same commands a player's keys send, measures how fast he runs, backs off, strafes, crouches and
//! sprints, how long a sprint lasts, how long a standing jump stays in the air, how far running and sprinting jumps
//! carry, how far forward and side rolls carry, what a roll costs, how fast a sprint spends energy and how long the
//! energy takes to refill. It first
//! looks for the clearest heading from its post, so walls stay out of the measurements. Each measurement prints one
//! `BEHAVIOUR {json}` line, which `bfe-parity --behaviour` sets beside the original game's measured value.
//!
//! `BFE_SWBF2_PREPARED` names the prepared 2005 content (`<content>/swbf2/.content`). `BFE_BEHAVIOUR_CASE` is
//! `map:era:mode|team|soldier class` (default `tat2:cw:con|1|rep_inf_ep3_rifleman`). Without content it does nothing.

use bfe_client::generated_input::{ClientAction, ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use bfe_client::local::{launch::Prepared, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::{
    abi::context::Context,
    units::infantry::Controls,
    world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    },
};

const FORWARD: u32 = 1 << ClientHeld::Forward as u32;
const BACKWARD: u32 = 1 << ClientHeld::Backward as u32;
const RIGHT: u32 = 1 << ClientHeld::Right as u32;
const LEFT: u32 = 1 << ClientHeld::Left as u32;
const JUMP: u32 = 1 << ClientHeld::Space as u32;
const SPRINT: u32 = 1 << ClientHeld::Sprint as u32;
const TURN_RIGHT: u32 = 1 << ClientHeld::TurnRight as u32;
const TURN_LEFT: u32 = 1 << ClientHeld::TurnLeft as u32;
const CROUCH: u32 = 1 << ClientAction::Crouch as u32;
const JUMP_PRESS: u32 = 1 << ClientAction::Jump as u32;
const ROLL: u32 = 1 << ClientAction::Roll as u32;
const TICK: f64 = 1.0 / 60.0;

struct Player {
    runtime: Runtime<bfe_client::local::context::Native>,
    slot: PublicationSlot,
    context: Context,
}

impl Player {
    /// One tick with these keys held and these presses; the soldier's position after it (None: no living body).
    fn tick(&mut self, held: u32, actions: u32) -> Option<[f64; 3]> {
        let next = self.runtime.tick() + 1.;
        let command = ClientCommand {
            tick: next,
            sequence: next,
            generation: self.slot.infantry.map_or(0., |s| s.generation),
            held,
            actions,
            look_count: 1,
            has_aspect: true,
            aspect: 16. / 9.,
            has_mouse_scale: true,
            mouse_scale: 1.,
            ..Default::default()
        };
        let flight = ClientFlightCommand { scale: 1., curve: 1., ..Default::default() };
        self.runtime.submit(&command, &ClientLook::default(), &flight, self.runtime.tick(), None, false).unwrap();
        self.runtime.infantry_input(next, Controls::default()).unwrap();
        self.runtime.step_into_slot(&mut self.slot).unwrap();
        self.position()
    }

    fn position(&self) -> Option<[f64; 3]> {
        self.context.owned(|w| w.human_body().filter(|h| h.alive).map(|h| h.position)).ok().flatten()
    }

    /// Ticks with the keys held, the presses on the first tick only; the positions after each.
    fn hold(&mut self, held: u32, first: u32, ticks: usize) -> Vec<[f64; 3]> {
        (0..ticks).filter_map(|i| self.tick(held, if i == 0 { first } else { 0 })).collect()
    }

    fn idle(&mut self, ticks: usize) {
        self.hold(0, 0, ticks);
    }

    fn energy(&self) -> f64 {
        self.slot.infantry.map_or(f64::NAN, |s| s.energy)
    }

    fn yaw(&self) -> f64 {
        self.context.owned(|w| w.human_body().map(|h| h.aim_yaw)).ok().flatten().unwrap_or(0.0)
    }

    /// Turns with the turn keys until the aim heading is `target` (radians), within 0.05.
    fn face(&mut self, target: f64) {
        let before = self.yaw();
        self.hold(TURN_RIGHT, 0, 2);
        let right_turns_up = self.yaw() > before;
        for _ in 0..900 {
            let error = wrap(target - self.yaw());
            if error.abs() < 0.05 {
                break;
            }
            let key = if (error > 0.0) == right_turns_up { TURN_RIGHT } else { TURN_LEFT };
            self.tick(key, 0);
        }
        self.idle(10);
    }

    /// Walks back to a point on the ground (within half a metre, at most 20 s), facing it as it goes.
    fn go_to(&mut self, target: [f64; 3]) {
        for _ in 0..20 {
            let Some(at) = self.position() else { return };
            if flat(at, target) < 0.5 {
                break;
            }
            self.face((target[0] - at[0]).atan2(target[2] - at[2]));
            for _ in 0..60 {
                let Some(at) = self.position() else { return };
                if flat(at, target) < 0.5 {
                    break;
                }
                self.tick(FORWARD, 0);
            }
        }
        self.idle(20);
    }

    /// Stands still until the energy is full again (at most 15 s).
    fn rest(&mut self, full: f64) {
        for _ in 0..900 {
            if self.energy() >= full {
                break;
            }
            self.tick(0, 0);
        }
        self.idle(30);
    }
}

fn wrap(a: f64) -> f64 {
    let t = std::f64::consts::TAU;
    let r = a.rem_euclid(t);
    if r > std::f64::consts::PI { r - t } else { r }
}

fn flat(a: [f64; 3], b: [f64; 3]) -> f64 {
    (b[0] - a[0]).hypot(b[2] - a[2])
}

/// The fastest steady ground speed over any half second from `from` on, in m/s (a wall met later lowers no
/// earlier window).
fn steady(track: &[[f64; 3]], from: usize) -> f64 {
    const WINDOW: usize = 30;
    (from..track.len().saturating_sub(WINDOW)).map(|i| flat(track[i], track[i + WINDOW]) / (WINDOW as f64 * TICK)).fold(0.0, f64::max)
}

/// The ground speed over each tick, smoothed over a tenth of a second.
fn speeds(track: &[[f64; 3]]) -> Vec<f64> {
    const SPAN: usize = 6;
    (0..track.len().saturating_sub(SPAN)).map(|i| flat(track[i], track[i + SPAN]) / (SPAN as f64 * TICK)).collect()
}

/// The ground distance from the first position to where the soldier comes to rest (moving under 0.2 m/s), or to the
/// last position.
fn to_rest(track: &[[f64; 3]]) -> f64 {
    let v = speeds(track);
    let rest = (20..v.len()).find(|&i| v[i] < 0.2).unwrap_or(track.len() - 1);
    flat(track[0], track[rest])
}

thread_local! {
    static MAP: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn line(key: &str, value: f64, unit: &str, how: &str) {
    let map = MAP.with(|m| m.borrow().clone());
    println!("BEHAVIOUR {{\"game\":\"2005\",\"map\":\"{map}\",\"key\":\"{key}\",\"value\":{value:.3},\"unit\":\"{unit}\",\"how\":\"{how}\"}}");
}

fn spawn(root: &std::path::Path, mission: &str, team: u8, soldier: &str, side: &str, ai: &str) -> Player {
    let mut m = mission.split(':');
    let (map, era, mode) = (m.next().unwrap(), m.next().unwrap(), m.next().unwrap());
    MAP.with(|m| *m.borrow_mut() = map.to_string());
    let options = Options {
        family: bfe_content::GameFamily::Swbf2,
        map: map.into(),
        mode: mode.into(),
        side: side.into(),
        seed: 1,
        enhanced: ai == "enhanced",
        bots: Bots::read(ai, "medium", "full"),
        ..Default::default()
    };
    let selection = MissionSelection { family: options.family, map: map.into(), era: era.into(), mode: mode.into(), seed: 1 };
    let preferences = MissionPreferences { bots_per_team: Some(0), ..Default::default() };
    let context = Context::new();
    let (prepared, _) = Prepared::developer_mission_in(context.clone(), root, &options, &selection, preferences)
        .unwrap_or_else(|e| panic!("admission: {e}"));
    let mut slot = PublicationSlot::new_preallocated();
    let runtime = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).unwrap();
    let mut p = Player { runtime, slot, context };

    // The team's first active post.
    let mut post = None;
    for _ in 0..600 {
        p.tick(0, 0);
        post = p
            .context
            .owned(|w| {
                let mut found = None;
                w.post_census(|name, owner, _, active| {
                    if found.is_none() && active && owner == f64::from(team) {
                        found = Some(String::from_utf16_lossy(name));
                    }
                });
                found
            })
            .unwrap();
        if post.is_some() {
            break;
        }
    }
    let post = post.expect("a post of the team");
    p.runtime.spawn_human(team, soldier, &post).unwrap();
    let mut alive = false;
    for _ in 0..3000 {
        if p.tick(0, 0).is_some() {
            alive = true;
            break;
        }
    }
    assert!(alive, "the soldier spawns at {post}");
    p.idle(120);
    p
}

#[test]
#[ignore = "requires prepared Battlefront II Geonosis Hunt (BFE_SWBF2_PREPARED)"]
fn geonosian_hunt_flight_changes_direction_after_takeoff() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
    let mut p = spawn(std::path::Path::new(&root), "geo1:cw:hunt", 2, "geo_inf_geonosian", "cis", "enhanced");
    p.idle(120);
    let ground = p.position().unwrap();
    let (sin, cos) = p.yaw().sin_cos();
    p.tick(JUMP, JUMP_PRESS);
    p.idle(8);
    p.tick(JUMP, JUMP_PRESS);
    p.idle(20);
    let start = p.position().unwrap();
    let mut fly = |key| {
        let track = p.hold(key, 0, 48);
        assert_eq!(track.len(), 48);
        assert!(track.iter().all(|at| at[1] > ground[1] + 1.), "flight ended at {:?}", track.last());
        track[47]
    };
    let forward = fly(FORWARD);
    let right = fly(RIGHT);
    let left = fly(LEFT);
    let back = fly(BACKWARD);
    let across = |at: [f64; 3]| -at[0] * cos + at[2] * sin;
    let ahead = (forward[0] - start[0]) * sin + (forward[2] - start[2]) * cos;
    let strafe = across(right) - across(forward);
    let reverse = across(left) - across(right);
    let backward = (back[0] - left[0]) * sin + (back[2] - left[2]) * cos;
    println!("Geonosis Hunt airborne metres forward={ahead:.3} right={strafe:.3} reverse={reverse:.3} back={backward:.3}");
    p.runtime.close();
    assert!(ahead > 1. && strafe > 1. && reverse < -1. && backward < -1.);
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_scripted_soldier_measures_how_he_moves() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED to run this test");
    let case = std::env::var("BFE_BEHAVIOUR_CASE").unwrap_or_else(|_| "tat2:cw:con|1|rep_inf_ep3_rifleman".into());
    let parts: Vec<&str> = case.split('|').collect();
    let [mission, team, soldier] = parts[..] else { panic!("case is mission|team|soldier") };
    let team: u8 = team.parse().unwrap();
    let side = soldier.split('_').next().unwrap_or("rep");
    let mut p = spawn(std::path::Path::new(&root), mission, team, soldier, side, "classic");
    let full = p.energy();

    // The clearest heading: of eight, the one a five-second run carries farthest along. Every trial starts back at
    // the same point, facing that heading.
    let home = p.position().expect("standing");
    let start_yaw = p.yaw();
    let mut best = (start_yaw, 0.0);
    for k in 0..8 {
        let heading = wrap(start_yaw + f64::from(k) * std::f64::consts::FRAC_PI_4);
        p.face(heading);
        let track = p.hold(FORWARD, 0, 300);
        let reach = flat(track[0], track[track.len() - 1]);
        if reach > best.1 {
            best = (heading, reach);
        }
        p.go_to(home);
    }
    let heading = best.0;
    println!("clear heading {heading:.3} rad: a five-second run carries {:.1} m", best.1);
    let reset = |p: &mut Player| {
        p.go_to(home);
        p.face(heading);
        p.idle(30);
    };
    reset(&mut p);
    let how = "the scripted soldier holds the keys a player would; ground speed is the fastest half second";

    let run = p.hold(FORWARD, 0, 180);
    let run_speed = steady(&run, 30);
    line("run forward", run_speed, "m/s", how);
    line("back off", steady(&p.hold(BACKWARD, 0, 180), 30), "m/s", how);
    reset(&mut p);
    // Sideways moves run along the clear heading: the soldier turns a quarter each way and keeps the better run.
    let sideways = |p: &mut Player, key: u32, ticks: usize, measure: &dyn Fn(&[[f64; 3]]) -> f64, roll: bool| -> f64 {
        let mut best = 0.0_f64;
        for quarter in [-std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2] {
            reset(p);
            p.face(wrap(heading + quarter));
            p.idle(10);
            let track = if roll {
                p.hold(key, 0, 12);
                let mut t = p.hold(key, ROLL, 6);
                t.extend(p.hold(0, 0, ticks));
                t
            } else {
                p.hold(key, 0, ticks)
            };
            best = best.max(measure(&track));
            p.rest(full);
        }
        reset(p);
        best
    };
    let speed = |t: &[[f64; 3]]| steady(t, 30);
    line("strafe left", sideways(&mut p, LEFT, 150, &speed, false), "m/s", how);
    line("strafe right", sideways(&mut p, RIGHT, 150, &speed, false), "m/s", how);

    p.hold(0, CROUCH, 30);
    line("crouched forward", steady(&p.hold(FORWARD, 0, 150), 30), "m/s", how);
    p.hold(0, CROUCH, 60);
    reset(&mut p);

    // A straight sprint from a running start: its speed, the time from the sprint key to the first energy spent,
    // and the share of the bar it spends per second once spending.
    p.hold(FORWARD, 0, 30);
    let mut energy = Vec::new();
    let sprint: Vec<[f64; 3]> = (0..150)
        .filter_map(|_| {
            let at = p.tick(FORWARD | SPRINT, 0);
            energy.push(p.energy());
            at
        })
        .collect();
    line("sprint", steady(&sprint, 30), "m/s", how);
    if let Some(first) = energy.iter().position(|e| *e < full) {
        line("sprint key to first energy spent", (first + 1) as f64 * TICK, "s", "from the sprint key to the first drop of the energy bar");
        if first + 70 < energy.len() {
            line("sprint drain", (energy[first + 10] - energy[first + 70]) / full * 100.0, "%/s", "share of a full bar spent per second of straight sprint");
        }
    }
    p.rest(full);
    reset(&mut p);

    // A standing jump: the time the soldier is off the ground.
    let ground = p.position().expect("standing")[1];
    let mut air = p.hold(JUMP, JUMP_PRESS, 1);
    air.extend(p.hold(0, 0, 150));
    let up: Vec<usize> = (0..air.len()).filter(|&i| air[i][1] > ground + 0.02).collect();
    if let (Some(first), Some(last)) = (up.first(), up.last()) {
        line("standing jump airtime", (last - first + 1) as f64 * TICK, "s", "ticks with the body above where it stood");
    }
    p.rest(full);

    // A running jump: the ground covered in the first 0.95 s from the jump key.
    p.hold(FORWARD, 0, 90);
    let mut leap = p.hold(FORWARD | JUMP, JUMP_PRESS, 1);
    leap.extend(p.hold(FORWARD, 0, 90));
    line("running jump, first 0.95 s", flat(leap[0], leap[57]), "m", "ground covered from the jump key, forward held");
    p.rest(full);
    reset(&mut p);

    // A sprinting jump: the ground covered in the first second from the jump key.
    p.hold(FORWARD, 0, 15);
    p.hold(FORWARD | SPRINT, 0, 45);
    let mut leap = p.hold(FORWARD | SPRINT | JUMP, JUMP_PRESS, 1);
    leap.extend(p.hold(FORWARD | SPRINT, 0, 90));
    line("sprinting jump, first 1.00 s", flat(leap[0], leap[60]), "m", "ground covered from the jump key, sprint held");
    if std::env::var_os("BFE_BEHAVIOUR_TRACE").is_some() {
        for (i, w) in leap.windows(7).enumerate().step_by(6) {
            println!("trace sprint-jump tick {i} y {:.2} speed {:.2}", w[0][1], flat(w[0], w[6]) / (6.0 * TICK));
        }
    }
    p.rest(full);
    reset(&mut p);

    // A forward roll after a short run-up, as the original was measured: forward 0.16 s, the roll key, forward
    // released 0.1 s later; the ground covered from the roll key to rest, and the share of the energy it spent.
    p.hold(FORWARD, 0, 10);
    let before = p.energy();
    let mut roll = p.hold(FORWARD, ROLL, 6);
    let after = p.energy();
    roll.extend(p.hold(0, 0, 180));
    line("forward roll", to_rest(&roll), "m", "ground covered from the roll key to rest after a 0.16 s run-up");
    line("roll cost", (before - after) / full * 100.0, "%", "share of a full energy bar spent by the roll");
    p.rest(full);
    reset(&mut p);

    // A side roll to the right: direction 0.2 s before the roll key, released 0.1 s after.
    line("side roll right", sideways(&mut p, RIGHT, 180, &to_rest, true), "m", "ground covered from the roll key to rest, direction 0.2 s before");

    // Released at empty, the time from empty to full (the soldier circles so no wall stops the run).
    let sprint_out = |p: &mut Player| -> bool {
        p.hold(FORWARD, 0, 30);
        (0..1200).any(|_| {
            p.tick(FORWARD | SPRINT | TURN_RIGHT, 0);
            p.energy() <= 0.0
        })
    };
    if sprint_out(&mut p) {
        if let Some(i) = (0..1200).find(|_| {
            p.tick(0, 0);
            p.energy() >= full
        }) {
            line("empty to full", (i + 1) as f64 * TICK, "s", "from empty until the bar is full again, keys released at empty");
        }
    }
    p.runtime.close();
}
