//! Headless measurement probe (an ignored test): two clients duel on a real
//! server world in this process over shaped links (delay, jitter, loss, Wi-Fi
//! stalls), each run as the client runs (receiver, playout clock, sender,
//! prediction, the characters' poses at the drawn clock), and what each draws of
//! both heroes is compared with the server's own state, tick by tick.
//!
//! BFE_SWBF2_PREPARED=<root>/swbf2/.content HERONET='entry=swbf2/tat2:gcw:eli&secs=180&a=80j20&b=80j20&fa=60&fb=60'
//!   cargo test --release -p bfe-client --lib characters::heronet -- --ignored --nocapture
use super::{assets, clock_of, saber::Emitter, Characters};
use crate::generated_input::{ClientAction, ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use crate::input_family::SoldierInput;
use crate::online::{input::{ClassTurn, Sender}, receiver::Receiver, replay::Replay};
use bfe_family::GameFamily;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_server::world_worker::NativeWorldHost;
use bfe_sim::units::infantry::contact::{Cause, Outcome};
use bfe_sim::wire::melee::MeleePose;
use bfe_sim::wire::revisions::{self, Checks, Supports, Table, WRITES, WRITES_SPACE};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use three::Vector3;

mod jedi;

thread_local! { static DEBUG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[derive(Clone, Copy)]
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 { let mut x = self.0; x ^= x << 13; x ^= x >> 17; x ^= x << 5; self.0 = x; x }
    fn unit(&mut self) -> f64 { f64::from(self.next()) / 4_294_967_296.0 }
    fn gauss(&mut self) -> f64 { let a = self.unit().max(1e-9); let b = self.unit(); (-2. * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos() }
}

fn wrap(a: f64) -> f64 { a.sin().atan2(a.cos()) }
fn flat(a: [f64; 3], b: [f64; 3]) -> f64 { (a[0] - b[0]).hypot(a[2] - b[2]) }
fn v(p: Vector3) -> [f64; 3] { [p.x, p.y, p.z] }

/// One direction of a client's way to the server: one-way delay and its
/// spread (ms), loss, and whether it shares the client's Wi-Fi stalls.
#[derive(Clone, Copy, Debug, Default)]
struct Shape { delay: f64, jitter: f64, loss: f64, burst: bool }
impl Shape {
    /// `clean`, `40`, `80j20`, `40l2` (2 percent loss), `wifi`: round trip numbers, half each way.
    fn parse(s: &str) -> Self {
        match s {
            "clean" => Shape { delay: 0.5, ..Default::default() },
            "wifi" => Shape { delay: 15., jitter: 3., loss: 0.005, burst: true },
            _ => {
                let (base, rest) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
                let rtt: f64 = base.parse().unwrap_or(0.);
                let mut shape = Shape { delay: rtt / 2., ..Default::default() };
                if let Some(j) = rest.strip_prefix('j') { shape.jitter = j.parse::<f64>().unwrap() / 2.; }
                if let Some(l) = rest.strip_prefix('l') { shape.loss = l.parse::<f64>().unwrap() / 100.; }
                shape
            }
        }
    }
}
struct Link { shape: Shape, rng: Rng, reliable_at: f64 }
impl Link {
    fn arrival(&mut self, now: f64, reliable: bool, stall_until: f64) -> Option<f64> {
        let lost = self.rng.unit() < self.shape.loss;
        let j = self.shape.jitter;
        let jitter = (self.rng.gauss() * j).clamp(-2. * j, 2. * j);
        let mut at = now + (self.shape.delay + jitter).max(0.2);
        if self.shape.burst && now < stall_until { at = at.max(stall_until + 1. + self.rng.unit() * 4.); }
        if lost {
            if !reliable { return None; }
            at += (2. * self.shape.delay).max(20.) + 15.;
        }
        if reliable { at = at.max(self.reliable_at); self.reliable_at = at; }
        Some(at)
    }
}
/// Wi-Fi: every 1.5 to 4.5 s a stall of 120 to 320 ms during which nothing gets through either way.
struct Stall { rng: Rng, until: f64, next: f64 }
impl Stall {
    fn at(&mut self, now: f64) -> f64 {
        if now >= self.next { self.until = now + 120. + 200. * self.rng.unit(); self.next = now + 1500. + 3000. * self.rng.unit(); }
        self.until
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act { Approach, Combo, Circle(f64), Block, Back, Dash, Jump, Push, Roll, Fire, Strafe(f64) }

/// The player at the keys: steers toward what he sees of the other player and fights.
struct Pilot { rng: Rng, hero: bool, act: Act, until: u32, primary_until: u32, secondary_until: u32, presses: VecDeque<(u32, u8)>, k: f64, block_was: bool }
impl Pilot {
    fn new(seed: u32, hero: bool, max_turn: f64) -> Self {
        Self { rng: Rng(seed | 1), hero, act: Act::Approach, until: 0, primary_until: 0, secondary_until: 0, presses: VecDeque::new(), k: max_turn / 2048., block_was: false }
    }
    /// The command for step `s`; whether it pressed primary.
    fn step(&mut self, s: u32, own: Option<([f64; 3], f64)>, other: Option<[f64; 3]>) -> (ClientCommand, ClientLook, SoldierInput, bool) {
        let mut held = 0u32;
        let mut actions = 0u32;
        let mut look = 0.;
        let mut soldier = SoldierInput::default();
        let mut pressed = false;
        if let (Some((p, yaw)), Some(o)) = (own, other) {
            let (dx, dz) = (o[0] - p[0], o[2] - p[2]);
            let d = dx.hypot(dz);
            let err = wrap(dx.atan2(dz) - yaw);
            look = (-err / self.k.max(1e-6) * 0.3).clamp(-600., 600.);
            if s >= self.until {
                let pick = self.rng.unit();
                self.act = if self.hero {
                    if d > 4.5 { Act::Approach }
                    else if pick < 0.38 { Act::Combo }
                    else if pick < 0.52 { Act::Circle(if self.rng.unit() < 0.5 { 1. } else { -1. }) }
                    else if pick < 0.62 { Act::Block }
                    else if pick < 0.74 { Act::Back }
                    else if pick < 0.84 { Act::Jump }
                    else if pick < 0.94 { Act::Push }
                    else { Act::Roll }
                } else if d > 18. { Act::Approach }
                else if pick < 0.55 { Act::Fire }
                else if pick < 0.85 { Act::Strafe(if self.rng.unit() < 0.5 { 1. } else { -1. }) }
                else if pick < 0.93 { Act::Jump }
                else { Act::Roll };
                let n = |r: &mut Rng, a: f64, b: f64| s + (a + (b - a) * r.unit()) as u32;
                self.until = match self.act {
                    Act::Approach => s + 20,
                    Act::Combo => { for at in [0, 17, 34] { self.presses.push_back((s + at, 0)); } s + 62 }
                    Act::Circle(_) => { let u = n(&mut self.rng, 40., 70.); self.presses.push_back((s + 25, 0)); u }
                    Act::Block => n(&mut self.rng, 35., 60.),
                    Act::Back => s + 45,
                    Act::Dash => s + 50,
                    Act::Jump => { self.presses.push_back((s, 2)); self.presses.push_back((s + 18, 2)); self.presses.push_back((s + 30, 0)); s + 60 }
                    Act::Push => { self.presses.push_back((s, 1)); s + 45 }
                    Act::Roll => { self.presses.push_back((s, 3)); s + 40 }
                    Act::Fire => n(&mut self.rng, 30., 70.),
                    Act::Strafe(_) => n(&mut self.rng, 30., 60.),
                };
            }
            // A hero backs off and comes back with a sprinting lunge.
            if self.act == Act::Back && d > 6. { self.act = Act::Dash; self.until = s + 45; }
            if self.act == Act::Dash && d < 4. && !self.presses.iter().any(|(_, b)| *b == 0) { self.presses.push_back((s, 0)); }
            let fwd = 1u32 << ClientHeld::Forward as u8;
            match self.act {
                Act::Approach => { held |= fwd; if d > (if self.hero { 9. } else { 30. }) { held |= 1 << ClientHeld::Sprint as u8; } }
                Act::Combo => if d > 2.2 { held |= fwd; },
                Act::Circle(side) | Act::Strafe(side) => held |= 1 << if side > 0. { ClientHeld::Right } else { ClientHeld::Left } as u8,
                Act::Block => held |= 1 << ClientHeld::Block as u8,
                Act::Back => held |= 1 << ClientHeld::Backward as u8,
                Act::Dash => held |= fwd | 1 << ClientHeld::Sprint as u8,
                Act::Jump => held |= fwd,
                Act::Fire => held |= 1 << ClientHeld::Primary as u8,
                Act::Push | Act::Roll => {}
            }
            let block = held & (1 << ClientHeld::Block as u8) != 0;
            soldier.block_pressed = block && !self.block_was;
            self.block_was = block;
        } else {
            self.presses.clear();
            self.act = Act::Approach;
        }
        while self.presses.front().is_some_and(|(at, _)| *at <= s) {
            let (_, b) = self.presses.pop_front().unwrap();
            match b {
                0 => { self.primary_until = s + 2; pressed = true; }
                1 => self.secondary_until = s + 2,
                2 => actions |= 1 << ClientAction::Jump as u8,
                _ => { actions |= 1 << ClientAction::Roll as u8; held |= 1 << ClientHeld::Left as u8; }
            }
        }
        if s < self.primary_until { held |= 1 << ClientHeld::Primary as u8; }
        if s < self.secondary_until { held |= 1 << ClientHeld::Secondary as u8; }
        let cmd = ClientCommand { held, actions, has_mouse_scale: true, mouse_scale: 1., has_aspect: true, aspect: 16. / 9., look_count: u32::from(look != 0.), first_person: Some(false), ..Default::default() };
        (cmd, ClientLook { x: look, y: 0. }, soldier, pressed)
    }
}

#[derive(Clone, Copy, Default)]
struct TUnit { slot: u32, life: u32, human: bool, health: f64, pos: [f64; 3], yaw: f64, melee: Option<MeleePose> }
/// The server's own state per tick.
#[derive(Default)]
struct Truth { base: u32, ticks: VecDeque<Vec<TUnit>> }
impl Truth {
    fn at(&self, tick: u32, slot: u32) -> Option<&TUnit> {
        let i = tick.checked_sub(self.base)? as usize;
        self.ticks.get(i)?.iter().find(|u| u.slot == slot)
    }
    /// Position of `slot` in `life` at fractional tick `t`.
    fn pos(&self, t: f64, slot: u32, life: u32) -> Option<[f64; 3]> {
        let a = self.at(t.floor() as u32, slot).filter(|u| u.life == life)?;
        let b = self.at(t.floor() as u32 + 1, slot).filter(|u| u.life == life).unwrap_or(a);
        let f = t - t.floor();
        Some(std::array::from_fn(|i| a.pos[i] + (b.pos[i] - a.pos[i]) * f))
    }
}

/// A saber contact the server registered: wire tick, attacker, victim, what it did.
#[derive(Clone, Copy)]
struct Hit { tick: u32, attacker: (u32, u32), victim: (u32, u32), outcome: Outcome }

#[derive(Default, Clone)]
struct Counts {
    frames: u32, duel_frames: u32,
    // (a) remote body
    remote_teleport: u32, remote_teleport_fast: u32, remote_freeze: u32, remote_freeze_fast: u32, remote_err_frames: u32, remote_err_max: f64, remote_yaw_snap: u32,
    clock_wait_frames: u32, clock_waits: u32, clock_snaps: u32,
    // (b) remote attack poses
    combo_mismatch_runs: u32, combo_mismatch_frames: u32, combo_late: u32, combo_missing: u32, combo_restart: u32, combo_time_err_frames: u32, truth_states: u32,
    // (c) own corrections and own swing
    own_corrections: u32, own_corrections_1m: u32, own_snaps: u32, own_jumps: u32, own_correction_m: f64,
    own_presses: u32, own_swing_late: u32, own_swing_cut: u32, own_swing_lat_ms: f64, own_swing_seen: u32, own_swing_start_s: f64,
    // (d) hits against what is drawn
    hits_seen: u32, hits_apart: u32, hits_apart_m: f64, phantom_runs: u32, phantom_frames: u32,
    // (f) contact records
    contacts_truth: u32, contacts_received: u32,
    // (g) camera
    cam_jolts: u32, cam_yaw_jolts: u32,
    bytes: f64,
    fps: f64,
}
impl Counts {
    fn line(&self, name: &str) -> String {
        let m = (f64::from(self.duel_frames) / self.fps_frames_per_minute()).max(1e-9);
        let pm = |x: u32| f64::from(x) / m;
        format!(
            "{name}: duel {:.2} min of {:.2} | (a) teleports {:.1}/min (fast {:.1}) freezes {:.1}/min (fast {:.1}) err>0.5m frames {:.1}/min max {:.2} m yawsnaps {:.1}/min | clock waits {:.1}/min ({:.0} frames/min) snaps {} | (b) mismatch runs {:.1}/min ({:.0} frames/min) late {:.1}/min missing {:.1}/min restarts {:.1}/min timeerr {:.0} frames/min truth-states {:.1}/min | (c) corrections>0.25 {:.1}/min >1m {:.1}/min snaps {} own-jumps {:.1}/min metres {:.1} | own swings {} late>120ms {} cut>0.08s {} mean lat {:.0} ms mean start {:.3} s | (d) hits {} apart>0.6m {} (mean {:.2} m) phantom runs {:.1}/min | (f) contacts truth {} received {} | (g) jolts {:.1}/min yawjolts {:.1}/min | {:.1} KB/s",
            m, f64::from(self.frames) / self.fps_frames_per_minute(),
            pm(self.remote_teleport), pm(self.remote_teleport_fast), pm(self.remote_freeze), pm(self.remote_freeze_fast), pm(self.remote_err_frames), self.remote_err_max, pm(self.remote_yaw_snap),
            pm(self.clock_waits), pm(self.clock_wait_frames), self.clock_snaps,
            pm(self.combo_mismatch_runs), pm(self.combo_mismatch_frames), pm(self.combo_late), pm(self.combo_missing), pm(self.combo_restart), pm(self.combo_time_err_frames), pm(self.truth_states),
            pm(self.own_corrections), pm(self.own_corrections_1m), self.own_snaps, pm(self.own_jumps), self.own_correction_m,
            self.own_presses, self.own_swing_late, self.own_swing_cut, self.own_swing_lat_ms / f64::from(self.own_swing_seen.max(1)), self.own_swing_start_s / f64::from(self.own_swing_seen.max(1)),
            self.hits_seen, self.hits_apart, self.hits_apart_m / f64::from(self.hits_apart.max(1)), pm(self.phantom_runs),
            self.contacts_truth, self.contacts_received,
            pm(self.cam_jolts), pm(self.cam_yaw_jolts), self.bytes / 1024. / (f64::from(self.frames) / self.fps_frames_per_minute() * 60.).max(1e-9),
        )
    }
    fn fps_frames_per_minute(&self) -> f64 { self.fps * 60. }
}

/// What one client remembers between frames to count with.
#[derive(Default)]
struct View {
    other: Option<(u32, u32)>,
    other_drawn: Option<[f64; 3]>,
    prev_other: Option<([f64; 3], f64, [f64; 3], f64)>, // drawn, yaw, truth, shown
    teleporting: bool, freezing: bool, waiting: bool,
    prev_shown: f64,
    combo: Option<(usize, f64)>, // drawn state and clip time
    mismatch: u32,
    truth_seen: Vec<(u16, i32)>, drawn_seen: Vec<(u16, i32)>,
    last_truth_state: Option<(u16, i32)>,
    own_prev: Option<[f64; 3]>, own_prev2: Option<[f64; 3]>, own_yaw: Option<f64>, jolt: bool,
    correction_m: f64, snaps: u32,
    press_at: Option<(f64, u16)>, // frame time and own drawn state when primary was pressed
    own_combo: Option<usize>,
    pending: Vec<Hit>,
    hit_cursor: usize,
    phantom: bool,
}

struct Client {
    id: String,
    receiver: Box<Receiver>,
    sender: Box<Sender>,
    replay: Replay,
    chars: Characters,
    blades: HashMap<(usize, usize), Vec<(usize, Emitter)>>,
    down: Link, up: Link, stall: Stall,
    fps: f64, t0: f64, last: f64, next: f64, steps: u32,
    inbox: Vec<(f64, bool, Vec<u8>)>,
    rtt: f64,
    pilot: Pilot,
    view: View,
    counts: Counts,
    turns: Vec<ClassTurn>,
    /// The classes to ask for, best first, and which one is tried, since when.
    wants: Vec<usize>, want: usize, asked: f64,
    trace: Option<std::io::BufWriter<std::fs::File>>,
}

fn param(spec: &str, key: &str) -> Option<String> {
    spec.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
}

struct JoinSpec<'a> {
    root: &'a std::path::Path,
    entry: &'a str,
    ai: &'a str,
    id: &'a str,
    shape: Shape,
    fps: f64,
    seed: u32,
    hero: bool,
    now: f64,
    trace: Option<String>,
    /// The player picks his team (the server's team choice is on for him).
    team_select: bool,
}

fn join(host: &mut NativeWorldHost, spec: JoinSpec<'_>) -> Client {
    let JoinSpec { root, entry, ai, id, shape, fps, seed, hero, now, trace, team_select } = spec;
    let query = bfe_server::config::query_for_rotation(entry, ai).unwrap();
    let bare_map = bfe_family::swbf2::Entry::parse_complete(entry).unwrap().map;
    let content_query = bfe_family::swbf2::content_query(&query, &bare_map).unwrap();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    let folder = GameFamily::Swbf2.content_dir(root);
    let mut content = crate::scene::Scene::online_content_swbf2(&folder, &bare_map, &content_query, textures, None).unwrap();
    let replay = Replay::new(&content).unwrap();
    let defs = content.defs().unwrap();
    let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
    let bounds = bfe_sim::wire::bounds::for_battle(GameFamily::Swbf2, &content.content.battle.map_data).unwrap();
    let mut turns = vec![ClassTurn::classic(2., [-0.8, 1.1]); defs.registry.classes.len() + 1];
    for class in &defs.classes {
        let Some(cid) = class.registry_id else { continue };
        let body = bfe_sim::units::class::soldier_body(&class.record, 1e6, class.getup_time, class.dive_time);
        let swbf2 = (class.record.get("base").and_then(bfe_content::Value::as_str) == Some("soldier"))
            .then(|| bfe_sim::units::infantry::turn_scales(&class.record).ok()).flatten();
        turns[cid as usize] = ClassTurn { max_turn: body.max_turn, pitch_limits: body.pitch_limits, swbf2 };
    }
    let names: Vec<String> = defs.registry.classes.iter().map(|n| n.to_string()).collect();
    const SABERS: [&str; 14] = ["luke", "vader", "obiwan", "maul", "yoda", "windu", "dooku", "anakin", "emperor", "kitfisto", "aalya", "aayla", "kiyadi", "grievous"];
    let wants: Vec<usize> = if hero {
        SABERS.iter().flat_map(|w| names.iter().enumerate().filter(move |(_, n)| n.contains("_hero_") && n.contains(w)).map(|(i, _)| i + 1)).collect()
    } else { vec![0] };
    println!("HERONET {id} wants {:?}", wants.iter().map(|&i| if i == 0 { "auto" } else { names[i - 1].as_str() }).collect::<Vec<_>>());
    let prepared = assets::prepare(&mut content).unwrap().expect("2005 characters");
    let mut blades = HashMap::new();
    for m in &prepared.models {
        for g in &m.gear {
            let list: Vec<(usize, Emitter)> = g.mounts.iter().flat_map(|mt| mt.edges.iter().map(move |e| (mt.joint, e.emitter))).collect();
            if !list.is_empty() { blades.insert((m.registry, g.registry), list); }
        }
    }
    let chars = Characters::headless(prepared).unwrap();
    let mut receiver = Box::new(Receiver::with_bounds(descriptor, bounds));
    receiver.clock = crate::online::clock::Clock::online();
    receiver.control_family = GameFamily::Swbf2;
    if let Some(space) = &replay.space {
        let meta = space.meta.clone();
        receiver.space = Some(crate::local::space::History::new(meta.counts));
        receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(meta, bounds)));
    }
    // The table the server names for this battle: a battle with starfighters (Utapau) writes their records too.
    let table = Table::of(if host.has_space() { WRITES_SPACE } else { WRITES });
    let plan = revisions::plan(&table, &Supports::of(bfe_sim::wire::revisions::SUPPORTS)).unwrap();
    receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), replay.swbf2_classes.clone())));
    receiver.swbf2_plan = Some(plan.clone());
    receiver.message(true, &serde_json::to_vec(&host.registry_message()).unwrap(), now);
    let welcome = host.add_player(id, id, false, false, team_select).unwrap();
    host.set_plan(id, Some(plan));
    receiver.message(true, &serde_json::to_vec(&host.welcome_message(&serde_json::json!({}), "server", &welcome)).unwrap(), now);
    host.handle_start(id, now);
    assert_eq!(receiver.error(), None);
    let sender = Box::new(Sender::with_inputs(&turns, crate::input_family::WireInputs::new(GameFamily::Swbf2)));
    let max_turn = turns.iter().filter(|t| t.swbf2.is_some()).map(|t| t.max_turn).next().unwrap_or(2.);
    let trace = trace.map(|path| std::io::BufWriter::new(std::fs::File::create(path).unwrap()));
    Client {
        id: id.into(), receiver, sender, replay, chars, blades,
        down: Link { shape, rng: Rng(seed.wrapping_mul(7919) | 1), reliable_at: 0. },
        up: Link { shape, rng: Rng(seed.wrapping_mul(104_729) | 1), reliable_at: 0. },
        stall: Stall { rng: Rng(seed.wrapping_mul(31) | 1), until: 0., next: now + 2000. },
        fps, t0: now, last: now, next: now + 1000. / fps, steps: 0, inbox: Vec::new(),
        rtt: (2. * shape.delay).max(1.), pilot: Pilot::new(seed, hero, max_turn), view: View::default(), counts: Counts { fps, ..Counts::default() }, turns, wants, want: 0, asked: 0., trace,
    }
}

fn seg_dist(p1: [f64; 3], q1: [f64; 3], p2: [f64; 3], q2: [f64; 3]) -> f64 {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (d1, d2, rr) = (sub(q1, p1), sub(q2, p2), sub(p1, p2));
    let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, rr));
    let (mut s, mut t);
    if a <= 1e-9 && e <= 1e-9 { return dot(rr, rr).sqrt(); }
    if a <= 1e-9 { s = 0.; t = (f / e).clamp(0., 1.); } else {
        let c = dot(d1, rr);
        if e <= 1e-9 { t = 0.; s = (-c / a).clamp(0., 1.); } else {
            let b = dot(d1, d2);
            let denom = a * e - b * b;
            s = if denom.abs() > 1e-9 { ((b * f - c * e) / denom).clamp(0., 1.) } else { 0. };
            t = (b * s + f) / e;
            if t < 0. { t = 0.; s = (-c / a).clamp(0., 1.); } else if t > 1. { t = 1.; s = ((b - c) / a).clamp(0., 1.); }
        }
    }
    let c1 = [p1[0] + d1[0] * s, p1[1] + d1[1] * s, p1[2] + d1[2] * s];
    let c2 = [p2[0] + d2[0] * t, p2[1] + d2[1] * t, p2[2] + d2[2] * t];
    let d = sub(c1, c2);
    dot(d, d).sqrt()
}

/// Root, yaw, combo state, clip time and blade segments of `id` as this client draws it now.
struct Drawn { root: [f64; 3], yaw: f64, combo: Option<usize>, clip_time: f64, clock: f64, blades: Vec<([f64; 3], [f64; 3])> }
fn drawn(c: &mut Client, id: (u32, u32)) -> Option<Drawn> {
    let chars = &mut c.chars;
    let &i = chars.leases.get(&id)?;
    if chars.slots[i].id != Some(id) { return None; }
    let clock = clock_of(chars.ahead, chars.shown, chars.slots[i].id);
    let m = &chars.models[chars.slots[i].model];
    let st = chars.slots[i].actor.state_at(clock);
    // A combo row plays on its own clip clock (the state's `anim_time`); anything else on the drawn base clip.
    let clip_time = if st.combo.is_some() { st.anim_time } else { chars.slots[i].actor.clip_at(&m.class, clock).map_or(0., |f| f.time) };
    let mut blades = Vec::new();
    if let Some(w) = m.weapons.get(st.weapon) {
        if let Some(list) = c.blades.get(&(m.registry, w.registry)) {
            let joints = m.class.animation.rig.joints.len();
            let mut pose = chars.poses.slot(i, joints);
            chars.slots[i].place(m, clock, &mut pose);
            for (joint, e) in list {
                if let Some(hand) = pose.world.get(*joint) {
                    let [a, b] = e.ends(hand, 1.0);
                    blades.push((v(a), v(b)));
                }
            }
        }
    }
    Some(Drawn { root: st.position, yaw: st.yaw, combo: st.combo, clip_time, clock, blades })
}

fn capsule(root: [f64; 3]) -> ([f64; 3], [f64; 3]) { ([root[0], root[1] + 0.35, root[2]], [root[0], root[1] + 1.55, root[2]]) }
fn blade_gap(blades: &[([f64; 3], [f64; 3])], victim: [f64; 3]) -> f64 {
    let (a, b) = capsule(victim);
    blades.iter().map(|(p, q)| seg_dist(*p, *q, a, b) - 0.35).fold(f64::INFINITY, f64::min)
}

#[allow(clippy::too_many_arguments)]
fn frame(c: &mut Client, now: f64, truth: &Truth, hits: &[Hit], idle: &HashMap<u32, u16>, out: &mut Vec<(f64, String, bool, Vec<u8>)>, hero: bool, duel_range: f64, quiet: f64) {
    c.inbox.sort_by(|a, b| a.0.total_cmp(&b.0));
    let n = c.inbox.partition_point(|x| x.0 <= now);
    for (at, text, bytes) in c.inbox.drain(..n).collect::<Vec<_>>() {
        c.counts.bytes += bytes.len() as f64;
        c.receiver.message(text, &bytes, at);
    }
    assert_eq!(c.receiver.error(), None);
    let stall = c.stall.at(now);
    while let Some(bytes) = c.receiver.pong() {
        let bytes = bytes.to_vec();
        if let Some(at) = c.up.arrival(now, true, stall) { out.push((at, c.id.clone(), true, bytes)); }
        c.receiver.pong_sent();
    }
    // A player the server deployed as another class leaves that life to take a saber hero.
    if c.receiver.own.alive && !c.wants.is_empty() && c.wants[0] != 0 && !c.wants.contains(&c.receiver.own.class) && now - c.asked > 1500. {
        c.sender.request_suicide(&c.receiver);
        c.asked = now;
    }
    // Spawn as a saber hero (the next one on the list when the last ask was not taken).
    if c.receiver.complete && c.receiver.corrections != 0 && !c.receiver.own.alive && now - c.asked > 1500. && !c.wants.is_empty() {
        if c.asked > 0. && !c.wants.contains(&c.receiver.own.class) { c.want = (c.want + 1) % c.wants.len(); }
        let team = c.receiver.own.team;
        c.sender.request_spawn(&c.receiver, team, c.wants[c.want], 0);
        c.asked = now;
    }
    c.sender.feedback(&mut c.receiver);
    let dt = ((now - c.last) / 1000.).clamp(0., 8. / 60.);
    c.last = now;
    c.receiver.clock.advance(dt).unwrap();
    // The pilot steers by what this client drew last frame.
    let own_id = (c.receiver.own.id as u32, c.receiver.own.generation as u32);
    let other = c.receiver.active().filter(|row| row[r::KIND] as u32 == k::SOLDIER && row[r::ID] as u32 != own_id.0)
        .map(|row| (row[r::ID] as u32, row[r::GENERATION] as u32)).next();
    if other != c.view.other { c.view.other = other; c.view.prev_other = None; c.view.other_drawn = None; }
    let own_pos = c.replay.displayed.as_ref().map(|b| (b.position, b.aim_yaw))
        .or_else(|| c.receiver.own.alive.then_some((c.receiver.own.position, c.sender.yaw)));
    let target = ((now - c.t0) * 0.06).floor() as u32;
    while c.steps < target {
        c.steps += 1;
        let (cmd, look, soldier, pressed) = c.pilot.step(c.steps, own_pos.filter(|_| c.receiver.own.alive), c.view.other_drawn);
        if DEBUG.with(|d| d.get()) && c.steps.is_multiple_of(300) {
            println!("HERONET {} step {} alive {} class {} gen {} pos {:?} disp {:?} other {:?} act {:?} held {:#x} look {:.1} seq {} corrected {}", c.id, c.steps, c.receiver.own.alive, c.receiver.own.class, c.receiver.own.generation,
                c.receiver.own.position, own_pos, c.view.other_drawn, c.pilot.act, cmd.held, look.x, c.sender.command_sequence(), c.receiver.corrected_sequence);
        }
        if pressed && c.view.press_at.is_none() { c.view.press_at = Some((now, c.view.own_combo.map_or(u16::MAX, |s| s as u16))); c.counts.own_presses += 1; }
        c.sender.soldier = soldier;
        c.sender.tick(&cmd, &look, &ClientFlightCommand::default(), &c.receiver, c.rtt, now);
    }
    let alpha = ((now - c.t0) * 0.06).fract();
    c.sender.set_loose(&ClientLook::default(), 1., false, alpha);
    c.sender.preview(&c.receiver);
    c.replay.frame(&c.receiver, &c.sender);
    c.sender.note_replayed_state(c.replay.body.as_ref().and_then(|_| c.replay.swbf2_state()));
    c.sender.note_replayed_melee(c.replay.body.as_ref().and_then(|_| c.replay.swbf2_melee()).map(|m| m.turn_factor));
    c.replay.present(alpha, dt, &c.sender.history.loose, &c.receiver.own);
    if let Some(body) = &c.replay.displayed { c.sender.yaw = body.aim_yaw; c.sender.pitch = body.aim_pitch; }
    c.chars.present_records(&c.receiver, Some(&c.replay), None, false);
    // Contact records this client got.
    for field in c.receiver.publications.iter() {
        if field.row[r::KIND] == f64::from(k::COMBAT) && field.row[r::SCHEMA] == 8. && field.bytes[..field.length].windows(17).any(|w| w == br#""kind":"contact""#) {
            c.counts.contacts_received += 1;
        }
    }
    measure(c, now, truth, hits, idle, hero, duel_range, own_id, quiet);
    c.receiver.publications.clear();
    c.sender.spawn(&c.receiver);
    let (up, id) = (&mut c.up, c.id.clone());
    c.sender.swbf2_send_with(now, &mut c.receiver, |_lane, text, bytes| {
        if let Some(at) = up.arrival(now, text, stall) { out.push((at, id.clone(), text, bytes.to_vec())); }
        Ok(true)
    }).unwrap();
}

#[allow(clippy::too_many_arguments)]
fn measure(c: &mut Client, now: f64, truth: &Truth, hits: &[Hit], idle: &HashMap<u32, u16>, hero: bool, duel_range: f64, own_id: (u32, u32), quiet: f64) {
    c.counts.frames += 1;
    let shown = c.receiver.clock.shown;
    let latest = c.receiver.latest;
    let own = c.receiver.own.alive.then(|| drawn(c, own_id)).flatten();
    let other_id = c.view.other;
    let other = other_id.and_then(|id| drawn(c, id));
    let truth_other = other_id.and_then(|(slot, life)| truth.pos(shown, slot, life));
    // Not counted: the 2.5 s after a life began or a player was stood beside the other.
    let duel = shown > quiet && match (&own, &other) { (Some(o), Some(x)) => flat(o.root, x.root) <= duel_range, _ => false };
    if duel { c.counts.duel_frames += 1; }
    let frame_ticks = 60. / c.fps;
    // Playout clock: frames held at the newest snapshot, and jumps of the clock.
    let waiting = shown >= latest - 1e-9 && latest > 0.;
    if duel && waiting { c.counts.clock_wait_frames += 1; if !c.view.waiting { c.counts.clock_waits += 1; } }
    c.view.waiting = waiting;
    if c.view.prev_shown > 0. && (shown - c.view.prev_shown - frame_ticks).abs() > 3. { c.counts.clock_snaps += 1; }
    // (a) the other hero's body against the server's path at the same tick.
    if let (Some(x), Some(t)) = (&other, truth_other) {
        c.view.other_drawn = Some(x.root);
        let err = flat(x.root, t);
        if duel {
            if err > 0.5 { c.counts.remote_err_frames += 1; }
            c.counts.remote_err_max = c.counts.remote_err_max.max(err);
        }
        if let Some((pd, pyaw, pt, ps)) = c.view.prev_other {
            let (d, tt) = (flat(x.root, pd), flat(t, pt));
            let fast = tt / ((shown - ps).max(0.5) / 60.) > 8.;
            let teleport = d > 0.3 && d > 2. * tt + 0.15;
            let freeze = d < 0.005 && tt > 0.06;
            if duel {
                if teleport && !c.view.teleporting { c.counts.remote_teleport += 1; if fast { c.counts.remote_teleport_fast += 1; } }
                if freeze && !c.view.freezing { c.counts.remote_freeze += 1; if fast { c.counts.remote_freeze_fast += 1; } }
                if wrap(x.yaw - pyaw).abs() > 0.6 { c.counts.remote_yaw_snap += 1; }
            }
            c.view.teleporting = teleport;
            c.view.freezing = freeze;
        }
        c.view.prev_other = Some((x.root, x.yaw, t, shown));
    }
    // (b) the other hero's combo state and clip clock against the server's at the drawn tick.
    if let (true, Some(x), Some((slot, life))) = (hero, &other, other_id) {
        let tu = truth.at(shown.floor() as u32, slot).filter(|u| u.life == life).and_then(|u| u.melee);
        if let Some(pose) = tu {
            let key = (pose.state, pose.origin.round() as i32);
            if c.view.last_truth_state != Some(key) {
                c.view.last_truth_state = Some(key);
                if idle.get(&slot) != Some(&pose.state) && duel { c.counts.truth_states += 1; c.view.truth_seen.push(key); }
            }
            let drawn_state = x.combo.map(|s| s as u16);
            if drawn_state == Some(pose.state) {
                if !c.view.drawn_seen.contains(&key) { c.view.drawn_seen.push(key); }
                if c.view.mismatch >= 3 && duel { c.counts.combo_mismatch_runs += 1; }
                c.view.mismatch = 0;
                let t_truth = pose.anim_time(shown);
                if duel && (x.clip_time - t_truth).abs() > 0.1 && pose.reaction_at(shown).is_none() { c.counts.combo_time_err_frames += 1; }
                if let Some((s, t)) = c.view.combo {
                    if s as u16 == pose.state && x.clip_time + 0.1 < t && pose.anim_time(shown) >= t_truth - 0.02 && duel && t_truth > 0.1 { c.counts.combo_restart += 1; }
                }
            } else {
                c.view.mismatch += 1;
                if duel { c.counts.combo_mismatch_frames += 1; }
                // The new state is drawn late when the server entered it more than 3 ticks before the drawn clock.
                if c.view.mismatch == 3 && duel && shown - pose.origin > 3. && idle.get(&slot) != Some(&pose.state) { c.counts.combo_late += 1; }
            }
            c.view.combo = x.combo.map(|s| (s, x.clip_time));
        }
        // A server state that ended without ever being drawn.
        let horizon = (shown - 30.) as i32;
        let (seen, drawn_seen) = (&mut c.view.truth_seen, &c.view.drawn_seen);
        seen.retain(|key| {
            if key.1 < horizon { if !drawn_seen.contains(key) { c.counts.combo_missing += 1; } false } else { true }
        });
        c.view.drawn_seen.retain(|key| key.1 >= horizon - 60);
    }
    // (c) the own hero: corrections the prediction took, and how the own swing starts.
    let metres = c.replay.correction_metres;
    let step = metres - c.view.correction_m;
    c.view.correction_m = metres;
    let snaps = c.replay.snaps as u32;
    if duel {
        if step > 0.25 { c.counts.own_corrections += 1; c.counts.own_correction_m += step; }
        if step > 1. { c.counts.own_corrections_1m += 1; }
        if snaps > c.view.snaps { c.counts.own_snaps += snaps - c.view.snaps; }
    }
    c.view.snaps = snaps;
    if let Some(o) = &own {
        if let Some(p) = c.view.own_prev {
            let d = flat(o.root, p);
            if duel && d > 0.35 * frame_ticks { c.counts.own_jumps += 1; }
            if let Some(pp) = c.view.own_prev2 {
                // (g) the camera follows the drawn own body: a second difference over 0.12 m in one frame is a jolt.
                let acc = ((o.root[0] - 2. * p[0] + pp[0]).powi(2) + (o.root[1] - 2. * p[1] + pp[1]).powi(2) + (o.root[2] - 2. * p[2] + pp[2]).powi(2)).sqrt();
                let jolt = acc > 0.12 * frame_ticks * frame_ticks;
                if duel && jolt && !c.view.jolt { c.counts.cam_jolts += 1; }
                c.view.jolt = jolt;
            }
        }
        if let Some(y) = c.view.own_yaw { if duel && wrap(c.sender.yaw - y).abs() > 0.5 { c.counts.cam_yaw_jolts += 1; } }
        c.view.own_yaw = Some(c.sender.yaw);
        c.view.own_prev2 = c.view.own_prev;
        c.view.own_prev = Some(o.root);
        c.view.own_combo = o.combo;
        if let Some((at, before)) = c.view.press_at {
            let changed = o.combo.is_some_and(|s| s as u16 != before);
            if changed {
                let lat = now - at;
                c.counts.own_swing_seen += 1;
                c.counts.own_swing_lat_ms += lat;
                c.counts.own_swing_start_s += o.clip_time;
                if lat > 120. { c.counts.own_swing_late += 1; }
                if o.clip_time > 0.08 { c.counts.own_swing_cut += 1; }
                c.view.press_at = None;
            } else if now - at > 600. { c.view.press_at = None; }
        }
    } else { c.view.own_prev = None; c.view.own_prev2 = None; c.view.press_at = None; }
    // (d) each saber hit the server registered, against the attacker's blade and the victim's body as drawn here.
    c.view.pending.extend_from_slice(&hits[c.view.hit_cursor.min(hits.len())..]);
    c.view.hit_cursor = hits.len();
    let mut keep = Vec::new();
    for h in std::mem::take(&mut c.view.pending) {
        let attacker = if h.attacker == own_id { own.as_ref() } else if Some(h.attacker) == other_id { other.as_ref() } else { None };
        let victim = if h.victim == own_id { own.as_ref() } else if Some(h.victim) == other_id { other.as_ref() } else { None };
        match (attacker, victim) {
            (Some(a), Some(vv)) if a.clock >= f64::from(h.tick) => {
                if h.outcome == Outcome::Hit && !a.blades.is_empty() {
                    c.counts.hits_seen += 1;
                    let gap = blade_gap(&a.blades, vv.root);
                    if gap > 0.6 { c.counts.hits_apart += 1; c.counts.hits_apart_m += gap; }
                }
            }
            _ if now < f64::from(h.tick) * 1000. / 60. + 1e9 && keep.len() < 64 && c.receiver.latest < f64::from(h.tick) + 120. => keep.push(h),
            _ => {}
        }
    }
    c.view.pending = keep;
    // The reverse: a swinging blade drawn through the other body with no contact from that swing near the drawn tick.
    if hero {
        let mut phantom = false;
        for (a_id, a, vv) in [(own_id, own.as_ref(), other.as_ref()), (other_id.unwrap_or((u32::MAX, 0)), other.as_ref(), own.as_ref())] {
            let (Some(a), Some(vv)) = (a, vv) else { continue };
            let swinging = a.combo.is_some_and(|s| idle.get(&a_id.0) != Some(&(s as u16)));
            if swinging && blade_gap(&a.blades, vv.root) < 0.0 {
                let near = hits.iter().rev().take(64).any(|h| h.attacker == a_id && (f64::from(h.tick) - a.clock).abs() <= 12.);
                if !near { phantom = true; }
            }
        }
        if duel && phantom { c.counts.phantom_frames += 1; if !c.view.phantom { c.counts.phantom_runs += 1; } }
        c.view.phantom = phantom;
    }
    if let Some(w) = c.trace.as_mut() {
        let o = own.as_ref();
        let x = other.as_ref();
        let _ = writeln!(w, "{}", serde_json::json!({
            "t": now, "shown": shown, "latest": latest, "delay": latest - shown, "own_tick": c.receiver.own.tick,
            "own": o.map(|o| [o.root[0], o.root[1], o.root[2], o.yaw]), "own_combo": o.and_then(|o| o.combo), "own_clip": o.map(|o| o.clip_time), "own_clock": o.map(|o| o.clock),
            "other": x.map(|x| [x.root[0], x.root[1], x.root[2], x.yaw]), "other_combo": x.and_then(|x| x.combo), "other_clip": x.map(|x| x.clip_time),
            "truth_other": truth_other, "corr_m": metres, "snaps": snaps, "duel": duel,
            "blade_tip": x.and_then(|x| x.blades.first().map(|b| b.1)),
        }));
    }
}

#[test]
#[ignore = "measurement probe: requires BFE_SWBF2_PREPARED and HERONET"]
fn duel() {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let spec = std::env::var("HERONET").unwrap_or_default();
    let p = |k: &str, d: &str| param(&spec, k).unwrap_or_else(|| d.to_string());
    let entry = p("entry", "swbf2/tat2:gcw:eli");
    let hero = entry.ends_with(":eli");
    let secs: f64 = p("secs", "120").parse().unwrap();
    let seed: u32 = p("seed", "7").parse().unwrap();
    let shapes = [Shape::parse(&p("a", "clean")), Shape::parse(&p("b", "clean"))];
    let fps = [p("fa", "60").parse::<f64>().unwrap(), p("fb", "60").parse::<f64>().unwrap()];
    let trace_dir = param(&spec, "trace");
    let noack = param(&spec, "noack").is_some();
    DEBUG.with(|d| d.set(param(&spec, "debug").is_some()));
    let duel_range = if hero { 8. } else { 30. };
    let query = bfe_server::config::query_for_rotation(&entry, "off").unwrap();
    let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, &query, 1, bfe_test_gate::OPEN).unwrap();
    let mut now = 1000.;
    let mut clients: Vec<Client> = (0..2).map(|i| {
        let id = ["one", "two"][i];
        join(&mut host, JoinSpec { root: &root, entry: &entry, ai: "off", id, shape: shapes[i], fps: fps[i], seed: seed.wrapping_add(i as u32 * 1000), hero, now, trace: trace_dir.as_ref().map(|d| format!("{d}/{id}.jsonl")), team_select: false })
    }).collect();
    let mut to_server: Vec<(f64, String, bool, Vec<u8>)> = Vec::new();
    let mut truth = Truth::default();
    let mut host_tick = 0u32;
    let mut cursor = 0u32;
    let mut idle: HashMap<u32, u16> = HashMap::new();
    let mut lives: HashMap<u32, u32> = HashMap::new();
    let mut place_at: Vec<(u32, u32, u32)> = Vec::new();
    let mut quiet = 0f64;
    let mut new_hits: Vec<Hit> = Vec::new();
    let mut contacts_truth = 0u32;
    let mut next_tick = now + 1000. / 60.;
    let end = now + secs * 1000.;
    let started = std::time::Instant::now();
    let mut ticks = 0u32;
    let mut server_us = Vec::new();
    while now < end {
        let (ci, t_frame) = clients.iter().enumerate().map(|(i, c)| (i, c.next)).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        if next_tick <= t_frame {
            now = next_tick;
            next_tick += 1000. / 60.;
            to_server.sort_by(|a, b| a.0.total_cmp(&b.0));
            let n = to_server.partition_point(|x| x.0 <= now);
            for (_, id, text, bytes) in to_server.drain(..n) {
                if !text { host.handle_input(&id, &bytes, now); }
                else if let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    // `noack`: a server that drops the client's edge acknowledgements, as released servers did.
                    if msg.get("type").and_then(serde_json::Value::as_str) == Some("entity-edge-ack") && !noack { host.handle_edge_ack(&id, &msg, now); }
                }
            }
            host.links.clear();
            for c in &clients {
                if let Some(&native) = host.native_by_client.get(&c.id) {
                    host.links.push(bfe_sim::gen::WirePublicationLink { id: native, discarded_actions: 0., rtt: c.rtt, has_kind: true, relay: false, has_family: true, family_six: false });
                }
            }
            let t0 = std::time::Instant::now();
            let publication = host.step(now, (1_700_000_000_000. + now) as _).unwrap();
            server_us.push(t0.elapsed().as_secs_f64() * 1e6);
            ticks += 1;
            host_tick = publication.as_ref().map_or(host_tick + 1, |p| p.tick);
            if let Some(out) = publication {
                for ev in out.events {
                    if let Some(c) = clients.iter_mut().find(|c| c.id == ev.peer_id) {
                        let stall = c.stall.at(now);
                        if let Some(at) = c.down.arrival(now, true, stall) { c.inbox.push((at, true, serde_json::to_vec(&ev.message).unwrap())); }
                    }
                }
                for group in out.shared {
                    for cid in &group.clients {
                        if let Some(c) = clients.iter_mut().find(|c| c.id == *cid) {
                            let stall = c.stall.at(now);
                            for part in &group.parts { if let Some(at) = c.down.arrival(now, false, stall) { c.inbox.push((at, false, part.to_vec())); } }
                        }
                    }
                }
                for own in out.own_packets {
                    if let Some(c) = clients.iter_mut().find(|c| c.id == own.peer_id) {
                        let stall = c.stall.at(now);
                        if let Some(at) = c.down.arrival(now, false, stall) { c.inbox.push((at, false, own.bytes.clone())); }
                    }
                }
            }
            host.send_notices(|peer, bytes| {
                if let Some(c) = clients.iter_mut().find(|c| c.id == peer) {
                    let stall = c.stall.at(now);
                    if let Some(at) = c.down.arrival(now, true, stall) { c.inbox.push((at, true, bytes.to_vec())); }
                }
                true
            });
            // The server's own state at this tick.
            let mut units: Vec<TUnit> = Vec::new();
            let mut fresh = Vec::new();
            host.context.owned(|w| {
                w.visit_infantry(|life, human, health, pos, yaw| units.push(TUnit { slot: life.slot, life: life.generation, human, health, pos, yaw, melee: None }));
                w.probe_melee(f64::from(host_tick), |slot, generation, pose| {
                    if let Some(u) = units.iter_mut().find(|u| u.slot == slot && f64::from(u.life) == generation) { u.melee = Some(pose); }
                });
                if let Some(contacts) = w.infantry_contacts() {
                    for e in contacts.since(cursor) {
                        cursor = cursor.max(e.sequence);
                        fresh.push(e);
                    }
                }
            }).unwrap();
            let mut placed = Vec::new();
            for u in &units {
                if lives.get(&u.slot) != Some(&u.life) && u.human && u.health > 0. {
                    lives.insert(u.slot, u.life);
                    if let Some(m) = u.melee { idle.insert(u.slot, m.state); }
                    place_at.push((u.slot, u.life, host_tick + 30));
                    quiet = quiet.max(f64::from(host_tick + 180));
                }
            }
            let due: Vec<(u32, u32, u32)> = place_at.iter().copied().filter(|p| p.2 <= host_tick).collect();
            place_at.retain(|p| p.2 > host_tick);
            for (slot, life, _) in due {
                let Some(u) = units.iter().find(|u| u.slot == slot && u.life == life && u.health > 0.) else { continue };
                {
                    // Every new life starts in the duel: beside the other player, where he stood a second ago, or in front of him.
                    if let Some(o) = units.iter().find(|o| o.slot != u.slot && o.human && o.health > 0. && flat(o.pos, u.pos) > 7.) {
                        let back = truth.ticks.len().checked_sub(60).and_then(|i| truth.ticks.get(i)).and_then(|t| t.iter().find(|x| x.slot == o.slot && x.life == o.life)).map(|x| x.pos);
                        let at = back.filter(|b| flat(*b, o.pos) > 2.5 && flat(*b, o.pos) < 8.).unwrap_or([o.pos[0] + 3.5 * o.yaw.sin(), o.pos[1], o.pos[2] + 3.5 * o.yaw.cos()]);
                        let yaw = (o.pos[0] - at[0]).atan2(o.pos[2] - at[2]);
                        placed.push((u.slot, at, yaw));
                    }
                }
            }
            if host_tick.is_multiple_of(300) && param(&spec, "debug").is_some() {
                println!("HERONET tick {host_tick} units {:?} classes {:?}", units.iter().map(|u| (u.slot, u.life, u.human, u.health, [u.pos[0].round(), u.pos[2].round()], u.melee.map(|m| m.state))).collect::<Vec<_>>(),
                    clients.iter().map(|c| (c.receiver.own.id, c.receiver.own.generation, c.receiver.own.class, c.receiver.own.team, c.receiver.own.alive)).collect::<Vec<_>>());
            }
            placed.truncate(1);
            if !placed.is_empty() { quiet = quiet.max(f64::from(host_tick + 150)); }
            for (slot, at, yaw) in placed { let ok = host.context.owned(|w| w.probe_place(slot, at, yaw)).unwrap(); println!("HERONET placed {slot} at {at:?} {ok}"); }
            for e in fresh {
                contacts_truth += 1;
                if param(&spec, "debug").is_some() { println!("HERONET contact tick {host_tick} {:?}", e); }
                if let (Cause::Saber { .. }, Some(src)) = (e.cause, e.source) {
                    new_hits.push(Hit { tick: host_tick, attacker: (src.slot, src.generation), victim: (e.target.slot, e.target.generation), outcome: e.outcome });
                }
            }
            if truth.ticks.is_empty() { truth.base = host_tick; }
            while truth.base + truth.ticks.len() as u32 <= host_tick { truth.ticks.push_back(units.clone()); }
            while truth.ticks.len() > 1200 { truth.ticks.pop_front(); truth.base += 1; }
        } else {
            now = t_frame;
            let c = &mut clients[ci];
            c.next = now + 1000. / c.fps;
            frame(c, now, &truth, &new_hits, &idle, &mut to_server, hero, duel_range, quiet);
        }
    }
    let mut sorted = server_us.clone();
    sorted.sort_by(f64::total_cmp);
    let pct = |q: f64| sorted.get(((sorted.len() as f64 - 1.) * q) as usize).copied().unwrap_or(0.);
    println!("HERONET spec={spec} entry={entry} ticks={ticks} wall={:.1}s server_tick_us p50={:.0} p95={:.0} p99={:.0} min={:.0} contacts_truth={contacts_truth}", started.elapsed().as_secs_f64(), pct(0.5), pct(0.95), pct(0.99), pct(0.));
    for c in &mut clients {
        c.counts.contacts_truth = contacts_truth;
        println!("HERONET {}", c.counts.line(&format!("{} ({}, {:?}, {} fps)", c.id, p(if c.id == "one" { "a" } else { "b" }, "clean"), c.down.shape, c.fps)));
        if let Some(w) = c.trace.as_mut() { w.flush().unwrap(); }
        let _ = &c.turns;
    }
}
