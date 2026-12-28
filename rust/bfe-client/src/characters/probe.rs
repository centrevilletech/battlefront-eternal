//! Headless measurement probes (ignored tests, no drawing): real 2005 battles in the Instant Action runtime, every
//! soldier posed per tick as the client poses it (`present_records`, then the animation player), and each cloth
//! piece's fixed points read in its piece frame, with the cloth stepped as the pool steps it (one update a tick: the
//! game drawn at 60 frames a second). The battles follow the cloth for a second after each fast tick.
//!
//! `BFE_SWBF2_PREPARED=<prepared .content> cargo test --release -p bfe-client --lib characters::probe -- --ignored --nocapture`
//! `PROBE_UNITS=a,b` (class names) are the jump probe's heroes and `PROBE_PLAYER` the battles' player;
//! `PROBE_SIDE=<side>` overrides the side taken from a class name's prefix; `PROBE_SEEDS=1-20`, `PROBE_TICKS`,
//! `PROBE_BOTS` set the battles; `PROBE_MAP`, `PROBE_MODE`, `PROBE_ERA` the mission (tat2, eli, gcw).
use super::cloth::{self, Particles, V3};
use super::Characters;
use crate::generated_input::{ClientAction, ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use crate::local::{launch::Prepared, publication::Publication, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::{abi::context::Context, units::infantry::Controls, world::admit::{mission::*, Bots, Options}};
use std::collections::HashMap;

/// A fixed point of a body's cloth moving faster than this in its piece frame (m/s) marks a fast tick: a pose that
/// jumped, or moved faster than a body does.
const FAST: f32 = 15.;

mod latency;

pub(super) struct Battle {
    pub(super) world: Context,
    pub(super) rt: Runtime<crate::local::context::Native>,
    slot: PublicationSlot,
    pub(super) receiver: crate::online::receiver::Receiver,
    pub(super) characters: Characters,
    now_ms: f64,
    tick: u32,
    /// Per model and piece, `spans`.
    spans: HashMap<(usize, usize), Vec<f32>>,
}

/// One piece of one soldier, followed from tick to tick.
#[derive(Default)]
struct Follow {
    id: (u32, u32),
    pins: Vec<V3>,
    shown: f64,
    pos: Vec<V3>,
    old: Vec<V3>,
    normal: Vec<V3>,
    clock: Option<cloth::Clock>,
    /// The clip and tumble phase of the last tick, to name what a clip change changed.
    clip: String,
    phase: String,
    /// The cloth's shape after the last tick.
    shape: Shape,
}

/// What a probe tick saw of one piece.
struct Seen {
    slot: usize,
    class: String,
    piece: usize,
    /// The fastest fixed point since the last tick, in m/s in the piece frame.
    fastest: f32,
    mean_y: f32,
    /// The piece restarted this tick (a new life, a teleport, another body).
    cut: bool,
    /// What changed since the last tick: "new-clip", "tumble-phase" or "same-clip".
    cause: &'static str,
    /// How long this tick's update took (microseconds; a restart's included).
    us: f32,
    /// On a cut frame: by how far two fixed points stand farther apart than the shortest chain of rest
    /// lengths through free points between them (metres; what no shape can avoid stretching), else 0.
    gap: f32,
    /// The cloth after this tick's steps, and after the last tick's.
    shape: Shape,
    before: Shape,
    context: String,
}

/// A piece's cloth after a tick's steps, in metres.
#[derive(Clone, Copy, Default, Debug)]
struct Shape {
    /// Its longest mesh edge with a free end against that edge's rest length, and how much longer it is.
    edge: f32,
    excess: f32,
    /// The free points' largest distance from the rest shape carried by the pose (the restart's shape).
    off: f32,
    /// How far its highest free point stands above its highest fixed one, in the world's up direction.
    rise: f32,
    /// Where the free points' middle lies from the fixed points' middle, in the body's frame: to its side, along its
    /// facing and up (a cape thrown out like a wing goes to the side, one thrown over the head goes up).
    lean: [f32; 3],
}

/// For every two fixed points of a piece (row-major, fixed x fixed), the shortest chain of pair rest lengths between
/// them through free points only; infinite when none.
fn spans(piece: &cloth::Piece) -> Vec<f32> {
    let (n, fixed) = (piece.rest.len(), piece.fixed);
    let mut next = vec![Vec::new(); n];
    for l in &piece.links {
        let (a, b) = (usize::from(l.a), usize::from(l.b));
        next[a].push((b, l.rest));
        next[b].push((a, l.rest));
    }
    let mut out = vec![f32::INFINITY; fixed * fixed];
    for from in 0..fixed {
        let mut best = vec![f32::INFINITY; n];
        let mut done = vec![false; n];
        best[from] = 0.;
        while let Some(i) = (0..n).filter(|&i| !done[i] && best[i].is_finite()).min_by(|&a, &b| best[a].total_cmp(&best[b])) {
            done[i] = true;
            if i < fixed && i != from {
                out[from * fixed + i] = best[i];
                continue;
            }
            for &(j, r) in &next[i] {
                if !done[j] && best[i] + r < best[j] {
                    best[j] = best[i] + r;
                }
            }
        }
    }
    out
}

/// The largest amount by which two fixed points stand farther apart than `spans` lets the free points between them
/// reach.
fn unspannable(piece: &cloth::Piece, spans: &[f32], pos: &[V3]) -> f32 {
    let fixed = piece.fixed;
    let mut gap = 0f32;
    for a in 0..fixed {
        for b in a + 1..fixed {
            let span = spans[a * fixed + b];
            if span.is_finite() {
                gap = gap.max(dist(pos[a], pos[b]) - span);
            }
        }
    }
    gap
}

fn shape(piece: &cloth::Piece, pos: &[V3], scratch: &[cloth::Affine], frame: &three::Matrix4, yaw: f64) -> Shape {
    let e = &frame.elements;
    let up = |x: &V3| (e[1] * f64::from(x[0]) + e[5] * f64::from(x[1]) + e[9] * f64::from(x[2])) as f32;
    let mut s = Shape::default();
    for t in &piece.triangles {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (i, j) = (usize::from(a), usize::from(b));
            let rest = dist(piece.rest[i], piece.rest[j]);
            if i.max(j) < piece.fixed || rest <= 1e-4 {
                continue;
            }
            let length = dist(pos[i], pos[j]);
            if length / rest > s.edge {
                (s.edge, s.excess) = (length / rest, length - rest);
            }
        }
    }
    let mut carried = Vec::new();
    piece.carried(scratch, &mut carried);
    s.off = (piece.fixed..pos.len()).map(|i| dist(pos[i], carried[i])).fold(0f32, f32::max);
    let (fixed, free) = pos.split_at(piece.fixed);
    let top = |xs: &[V3]| xs.iter().map(up).fold(f32::MIN, f32::max);
    s.rise = top(free) - top(fixed);
    let world = |x: &V3| -> [f64; 3] {
        std::array::from_fn(|r| e[r] * f64::from(x[0]) + e[4 + r] * f64::from(x[1]) + e[8 + r] * f64::from(x[2]))
    };
    let middle = |xs: &[V3]| {
        let k = xs.len().max(1) as f64;
        xs.iter().map(world).fold([0.; 3], |a, w| [a[0] + w[0] / k, a[1] + w[1] / k, a[2] + w[2] / k])
    };
    let (a, b) = (middle(free), middle(fixed));
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (sy, cy) = yaw.sin_cos();
    s.lean = [(d[0] * cy - d[2] * sy) as f32, (d[0] * sy + d[2] * cy) as f32, d[1] as f32];
    s
}

fn root() -> std::path::PathBuf {
    std::env::var_os("BFE_SWBF2_PREPARED").map(std::path::PathBuf::from).expect("BFE_SWBF2_PREPARED")
}

fn open(unit: &str, seed: u32, bots: u32) -> Result<Battle, String> {
    let side = std::env::var("PROBE_SIDE")
        .unwrap_or_else(|_| if unit.starts_with("all") || unit.starts_with("rep") { "all" } else { "imp" }.into());
    let pick = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let selection = MissionSelection { family: bfe_family::GameFamily::Swbf2, map: pick("PROBE_MAP", "tat2"), mode: pick("PROBE_MODE", "eli"), era: pick("PROBE_ERA", "gcw"), seed };
    open_in(selection, side, Some(unit), MissionPreferences { bots_per_team: Some(bots), direct_spawn: true, ..Default::default() })
}

pub(super) fn open_in(selection: MissionSelection, side: String, unit: Option<&str>, preferences: MissionPreferences) -> Result<Battle, String> {
    open_with_content(selection, side, unit, preferences).map(|(battle, _)| battle)
}

fn open_with_content(
    selection: MissionSelection, side: String, unit: Option<&str>, preferences: MissionPreferences,
) -> Result<(Battle, bfe_content_native::BattleContent), String> {
    let root = root();
    let seed = selection.seed;
    let options = Options {
        family: selection.family,
        map: selection.map.clone(),
        mode: selection.mode.clone(),
        side,
        unit: unit.map(Into::into),
        heroes: preferences.heroes.is_some(),
        seed,
        bots: Bots::read("classic", "medium", "full"),
        ..Default::default()
    };
    let ctx = Context::new();
    let (prepared, journal) = Prepared::developer_mission_in(
        ctx,
        &root,
        &options,
        &selection,
        preferences,
    )?;
    let mut content = bfe_content_native::loader::Loader::detect(&root).load_scripted_mission(
        &selection.map,
        &journal.resources.query,
        &journal.resources.mission_json,
    )?;
    let assets = super::assets::prepare(&mut content)?.ok_or("no 2005 characters")?;
    let characters = Characters::headless(assets)?;
    let mut slot = PublicationSlot::new_preallocated();
    // As the battle thread readies its slots for a 2005 battle: the infantry side records (contacts, powers with
    // the tumble and combo poses, hero audio).
    slot.contacts = Some(Box::default());
    slot.powers = Some(Box::new(bfe_sim::combat::powers::PowerFrame::with_capacity(bfe_presentation::layout::unit_limits::ACTORS)));
    slot.hero_audio = Some(Box::default());
    let mut receiver = crate::online::receiver::Receiver::with_bounds(prepared.admission.registry.clone(), prepared.admission.wire_bounds);
    receiver.control_family = prepared.admission.family;
    receiver.registry = true;
    receiver.welcomed = true;
    receiver.own.id = prepared.admission.player_id;
    let world = prepared.engine.world_context();
    let rt = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot)?;
    Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, &mut receiver, 0.0)?;
    Ok((Battle { world, rt, slot, receiver, characters, now_ms: 0., tick: 0, spans: HashMap::new() }, content))
}

impl Battle {
    /// One tick with the player's keys (`held`, `actions` as the client packs them).
    pub(super) fn step(&mut self, held: u32, actions: u32) -> Result<(), String> {
        let n = self.tick + 1;
        let command = ClientCommand {
            tick: f64::from(n),
            sequence: f64::from(n),
            generation: self.slot.infantry.map_or(0., |s| s.generation),
            held,
            actions,
            has_mouse_scale: true,
            mouse_scale: 1.,
            has_aspect: true,
            aspect: 16. / 9.,
            look_count: 1,
            ..Default::default()
        };
        let flight = ClientFlightCommand { scale: 1., curve: 1., ..Default::default() };
        self.rt.submit(&command, &ClientLook::default(), &flight, self.rt.tick(), None, false)?;
        self.rt.infantry_input(f64::from(n), Controls::default())?;
        self.rt.step_into_slot(&mut self.slot)?;
        self.now_ms += 1000. / 60.;
        Publication::new(&self.slot.block, &self.slot.bytes)?.deliver(self.slot.client, &mut self.receiver, self.now_ms)?;
        // What the battle thread hands the receiver with each publication.
        self.receiver.infantry = self.slot.infantry;
        if let Some(contacts) = self.slot.contacts.as_deref() {
            **self.receiver.contacts.get_or_insert_with(Default::default) = *contacts;
        }
        if let Some(powers) = self.slot.powers.as_deref() {
            powers.copy_into(&mut self.receiver.powers);
        }
        // One drawn frame a tick, as the client advances its clock each frame.
        self.receiver.clock.advance(1. / 60.).map_err(str::to_string)?;
        self.characters.present_records(&self.receiver, None, None, false);
        self.tick = n;
        Ok(())
    }

    /// Poses every soldier with cloth at the shown time, reads each piece's fixed points and steps its cloth.
    fn measure(&mut self, follows: &mut HashMap<(usize, usize), Follow>, out: &mut Vec<Seen>) {
        let c = &mut self.characters;
        let shown = c.shown;
        let spans_of = &mut self.spans;
        let mut scratch = Vec::new();
        let mut pins = Vec::new();
        for i in 0..c.slots.len() {
            let Some(id) = c.slots[i].id else { continue };
            let m = &c.models[c.slots[i].model];
            if m.cloth.is_empty() {
                continue;
            }
            let state = c.slots[i].actor.state_at(shown);
            let drawn = c.slots[i].actor.clip_at(&m.class, shown);
            let clip_name = drawn.map_or("", |f| f.name);
            let phase = format!("{:?}", state.tumble.map(|t| t.phase));
            let clip = drawn.map_or_else(String::new, |f| format!("{} t={:.3} blend={:.2}/{:.2}", f.name, f.time, f.blend, f.blend_progress));
            let joints = m.class.animation.rig.joints.len();
            let mut pose = c.poses.slot(i, joints);
            let s = &mut c.slots[i];
            s.place(m, shown, &mut pose);
            let cut_flag = std::mem::take(&mut s.cloth_cut);
            for (k, piece) in m.cloth.iter().enumerate() {
                scratch.resize(piece.scratch_len(), cloth::Affine::default());
                let frame = piece.frame(&pose.world[..]);
                piece.prepare(&frame, &pose.world[..], &mut scratch);
                piece.pin_targets(&scratch, &mut pins);
                let f = follows.entry((i, k)).or_default();
                let fresh = f.id != id || f.clock.is_none();
                let cut = fresh || cut_flag;
                let dt = ((shown - f.shown) / 60.) as f32;
                let fastest = if fresh || dt <= 0. || f.pins.len() != pins.len() {
                    0.
                } else {
                    pins.iter().zip(&f.pins).map(|(a, b)| dist(*a, *b) / dt).fold(0f32, f32::max)
                };
                let n = piece.rest.len();
                if fresh {
                    *f = Follow { id, pos: vec![[0.; 3]; n], old: vec![[0.; 3]; n], normal: vec![[0.; 3]; n], clock: Some(cloth::Clock::default()), ..Follow::default() };
                }
                let e = &frame.elements;
                let origin = [e[12] as f32, e[13] as f32, e[14] as f32];
                let mut p = Particles { pos: &mut f.pos, old: &mut f.old, normal: &mut f.normal };
                let clock = f.clock.as_mut().unwrap();
                let started = std::time::Instant::now();
                piece.frame_step(&mut p, clock, &scratch, origin, if cut { 0. } else { dt.max(0.) }, cut, id.0 | 1);
                let us = started.elapsed().as_secs_f32() * 1e6;
                let gap = if cut {
                    let spans = spans_of.entry((c.slots[i].model, k)).or_insert_with(|| spans(piece));
                    unspannable(piece, spans, &f.pos)
                } else {
                    0.
                };
                let mean_y = pins.iter().map(|x| x[1]).sum::<f32>() / pins.len().max(1) as f32;
                let before = f.shape;
                f.shape = shape(piece, &f.pos, &scratch, &frame, state.yaw);
                let cause = if f.clip != clip_name {
                    "new-clip"
                } else if f.phase != phase {
                    "tumble-phase"
                } else {
                    "same-clip"
                };
                f.pins.clone_from(&pins);
                f.shown = shown;
                f.clip.clear();
                f.clip.push_str(clip_name);
                f.phase.clone_from(&phase);
                out.push(Seen {
                    slot: i,
                    class: m.class.name.clone(),
                    piece: k,
                    fastest,
                    mean_y,
                    cut,
                    cause,
                    us,
                    gap,
                    shape: f.shape,
                    before,
                    context: format!(
                        "shown={shown:.2} air={:?} tumble={:?} action={:?} combo={:?} roll={} clip={clip}",
                        state.air,
                        state.tumble.map(|t| t.phase),
                        state.action,
                        state.combo,
                        state.roll.is_some(),
                    ),
                });
            }
        }
    }
}

fn dist(a: V3, b: V3) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}


/// Each cloth hero as the player, alone, standing still and then jumping straight up: per tick around the jump, the
/// fastest fixed point of each piece (m/s in its piece frame), their mean height and the animation clip.
/// `PROBE_JUMP_AT` (0: no jump), `PROBE_KILL_AT` (the player's life ended there, as the pause menu ends it; 0: never),
/// `PROBE_FROM`, `PROBE_TO` (ticks printed) and `PROBE_TICKS` change the take. `PROBE_DRAWN_BEHIND` (0 to 1, default
/// 0) draws every frame that many ticks behind the newest publication instead of on it, as a client whose drawn clock
/// falls between ticks draws.
#[test]
#[ignore = "needs prepared 2005 content (BFE_SWBF2_PREPARED)"]
fn jump_from_standing() {
    let units = std::env::var("PROBE_UNITS").expect("PROBE_UNITS");
    let seed = std::env::var("PROBE_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    for unit in units.split(',') {
        let mut b = match open(unit, seed, 0) {
            Ok(b) => b,
            Err(e) => {
                println!("== {unit}: {e}");
                continue;
            }
        };
        let mut follows = HashMap::new();
        let mut worst = (0f32, 0u32, String::new());
        let knob = |name: &str, default: u32| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let jump_at = knob("PROBE_JUMP_AT", 150);
        let kill_at = knob("PROBE_KILL_AT", 0);
        let (from, to) = (knob("PROBE_FROM", jump_at.saturating_sub(6)), knob("PROBE_TO", jump_at + 40));
        let behind = std::env::var("PROBE_DRAWN_BEHIND").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.).clamp(0., 0.99);
        for n in 1..=knob("PROBE_TICKS", 260) {
            if n == kill_at {
                b.rt.respawn_human().unwrap();
            }
            let actions = if n == jump_at { 1 << ClientAction::Jump as u8 } else { 0 };
            let held = if n == jump_at { 1 << ClientHeld::Space as u8 } else { 0 };
            b.step(held, actions).unwrap();
            let mut seen = Vec::new();
            let newest = b.characters.shown;
            b.characters.shown = newest - behind;
            b.measure(&mut follows, &mut seen);
            b.characters.shown = newest;
            let own = b.receiver.own.id as u32;
            for s in seen.iter().filter(|s| b.characters.slots[s.slot].id.map(|i| i.0) == Some(own)) {
                if (from..=to).contains(&n) {
                    println!(
                        "{unit} tick {n} piece {} pins_fastest {:.2} m/s pins_mean_y {:.3} {} edge {:.2} excess_cm {:.0} off_cm {:.0} rise_cm {:.0} side_cm {:.0} fore_cm {:.0} up_cm {:.0} {}{}",
                        s.piece, s.fastest, s.mean_y, s.cause, s.shape.edge, s.shape.excess * 100., s.shape.off * 100., s.shape.rise * 100.,
                        s.shape.lean[0] * 100., s.shape.lean[1] * 100., s.shape.lean[2] * 100., s.context, if s.cut { " CUT" } else { "" }
                    );
                }
                if n > 30 && s.fastest > worst.0 {
                    worst = (s.fastest, n, s.context.clone());
                }
            }
        }
        println!("== {unit}: fastest fixed point {:.2} m/s at tick {} ({})", worst.0, worst.1, worst.2);
        b.rt.close();
    }
}

/// The player's own soldier posed at the shown time: the air state, vertical speed and height of the simulation, the
/// clip drawn, and from the pose the root's height above the feet, the body's pitch (root to neck from the vertical,
/// forward positive) and the head's (its facing below the horizontal), in degrees.
fn own_pose(b: &mut Battle) -> Option<String> {
    let own = b.receiver.own.id as u32;
    let c = &mut b.characters;
    let shown = c.shown;
    let i = (0..c.slots.len()).find(|&i| c.slots[i].id.map(|id| id.0) == Some(own))?;
    let m = &c.models[c.slots[i].model];
    let rig = &m.class.animation.rig;
    let (root, neck, head) = (rig.joint("bone_root")?, rig.joint("bone_neck")?, rig.joint("bone_head")?);
    let state = c.slots[i].actor.state_at(shown);
    let clip = c.slots[i].actor.clip_at(&m.class, shown).map_or_else(String::new, |f| format!("{} {:08x} t={:.3} d={:.3} r={:.2} blend={:.2}/{:.2}", f.name, f.crc, f.time, f.duration, f.rate, f.blend, f.blend_progress));
    let mut pose = c.poses.slot(i, rig.joints.len());
    c.slots[i].actor.place_at(&m.class, shown, false, &mut pose);
    let at = |j: usize| {
        let e = &pose.world[j].elements;
        [e[12], e[13], e[14]]
    };
    let (sy, cy) = state.yaw.sin_cos();
    let fore = |v: [f64; 3]| v[0] * sy + v[2] * cy;
    let (r, n) = (at(root), at(neck));
    let body = [n[0] - r[0], n[1] - r[1], n[2] - r[2]];
    let e = &pose.world[head].elements;
    let facing = [e[4], e[5], e[6]];
    Some(format!(
        "air {:?} vy {:.2} y {:.3} root_y {:.3} root_h {:.3} body_pitch {:.1} head_pitch {:.1} clip {clip}",
        state.air,
        state.velocity[1],
        state.position[1],
        r[1],
        r[1] - state.position[1],
        fore(body).atan2(body[1]).to_degrees(),
        (-facing[1]).atan2(fore(facing)).to_degrees()
    ))
}

/// One soldier as the player, alone: per tick from before the jump key to after the landing, what the animation plays
/// and the pose it gives (`own_pose`). `PROBE_JUMP_AT`, `PROBE_RUN_FROM`..`PROBE_RUN_TO` (forward held; 0: none),
/// `PROBE_JUMP2_AT` (a second jump press; 0: none), `PROBE_AFTER` (ticks printed after the key).
#[test]
#[ignore = "needs prepared 2005 content (BFE_SWBF2_PREPARED)"]
fn jump_pose() {
    let units = std::env::var("PROBE_UNITS").expect("PROBE_UNITS");
    let seed = std::env::var("PROBE_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let knob = |name: &str, default: u32| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    let (jump_at, jump2_at) = (knob("PROBE_JUMP_AT", 150), knob("PROBE_JUMP2_AT", 0));
    let (run_from, run_to) = (knob("PROBE_RUN_FROM", 0), knob("PROBE_RUN_TO", 0));
    let after = knob("PROBE_AFTER", 150);
    for unit in units.split(',') {
        let mut b = match open(unit, seed, 0) {
            Ok(b) => b,
            Err(e) => {
                println!("== {unit}: {e}");
                continue;
            }
        };
        for n in 1..=jump_at + after {
            let jump = n == jump_at || (jump2_at != 0 && n == jump2_at);
            let actions = if jump { 1 << ClientAction::Jump as u8 } else { 0 };
            let mut held = if jump { 1 << ClientHeld::Space as u8 } else { 0 };
            if run_from != 0 && (run_from..run_to).contains(&n) {
                held |= 1 << ClientHeld::Forward as u8;
            }
            b.step(held, actions).unwrap();
            if n + 10 >= jump_at.min(if run_from == 0 { jump_at } else { run_from }) {
                if let Some(line) = own_pose(&mut b) {
                    println!("{unit} tick {n} key {:+} {line}", n as i32 - jump_at as i32);
                }
            }
        }
        b.rt.close();
    }
}

/// How long a pose jump's aftermath is followed (ticks), and the stretch the cloth counts as back within.
const FOLLOW: u32 = 60;
const BACK: f32 = 1.2;

/// The cloth of one piece followed for `FOLLOW` ticks after a fast tick.
struct Episode {
    tick: u32,
    last: u32,
    speed: f32,
    cause: &'static str,
    context: String,
    before: Shape,
    /// The largest of each measure while followed, the longest edge's tick and excess.
    peak: Shape,
    peak_at: u32,
    /// The last tick the longest edge was past `BACK`, and the last the free points were more than 5 cm farther
    /// from the carried rest shape than before the jump.
    over: Option<u32>,
    away: Option<u32>,
}
impl Episode {
    fn new(tick: u32, s: &Seen) -> Self {
        let lowest = Shape { edge: 0., excess: f32::MIN, off: 0., rise: f32::MIN, lean: [0.; 3] };
        let mut e = Self { tick, last: tick, speed: s.fastest, cause: s.cause, context: s.context.clone(), before: s.before, peak: lowest, peak_at: 0, over: None, away: None };
        e.see(tick, s);
        e
    }
    fn see(&mut self, tick: u32, s: &Seen) {
        self.last = tick;
        if s.shape.edge > self.peak.edge {
            (self.peak.edge, self.peak.excess, self.peak_at) = (s.shape.edge, s.shape.excess, tick - self.tick);
        }
        self.peak.off = self.peak.off.max(s.shape.off);
        self.peak.rise = self.peak.rise.max(s.shape.rise);
        if s.shape.edge > BACK {
            self.over = Some(tick);
        }
        if s.shape.off > self.before.off + 0.05 {
            self.away = Some(tick);
        }
    }
    /// Ticks until the cloth was back after `over` (None: not within the window).
    fn back(&self, over: Option<u32>) -> Option<u32> {
        match over {
            None => Some(0),
            Some(t) if t == self.last && self.last + 1 - self.tick >= FOLLOW => None,
            Some(t) => Some(t + 1 - self.tick),
        }
    }
}

/// Per class: piece-ticks, fast ones and the fastest; fast ticks by cause; every tick's longest edge and carried-shape
/// distance; the followed jumps: count, past 1.5 times rest from below it, already past it before the jump, largest
/// edge and distance, ticks back.
#[derive(Default)]
struct Tally {
    ticks: u32,
    fast: u32,
    fastest: f32,
    fast_by: HashMap<&'static str, u32>,
    /// The frames a piece restarted on (a new life, a teleport): the shape the restart left, its cost.
    reset_frames: u32,
    reset_edge: f32,
    reset_excess: f32,
    reset_over: [u32; 2],
    reset_us: Vec<f32>,
    /// Restart frames past 1.5 times rest whose fixed points are more than 1 cm farther apart than any shape spans,
    /// and the largest such gap.
    reset_pinned: u32,
    reset_gap: f32,
    edges: Vec<f32>,
    offs: Vec<f32>,
    episodes: u32,
    thrown: u32,
    already: u32,
    peak: f32,
    off: f32,
    rise: f32,
    backs: Vec<u32>,
    never_back: u32,
    returns: Vec<u32>,
    never_return: u32,
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_unstable_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.)
}

/// Mos Eisley Hero Assault with bots on both sides, the player standing: every tick every cloth piece in the
/// battle measured; prints each tick a fixed point moves faster than `FAST`, every restart (a new life) with the
/// shape it left and, for each fast tick, what the cloth did in the following second; a summary per class.
#[test]
#[ignore = "needs prepared 2005 content (BFE_SWBF2_PREPARED)"]
fn battles() {
    let seeds = std::env::var("PROBE_SEEDS").unwrap_or_else(|_| "1-20".into());
    let (a, z) = seeds.split_once('-').map_or((seeds.as_str(), seeds.as_str()), |(a, z)| (a, z));
    let (a, z): (u32, u32) = (a.parse().unwrap(), z.parse().unwrap());
    let ticks = std::env::var("PROBE_TICKS").ok().and_then(|v| v.parse().ok()).unwrap_or(3600u32);
    let bots = std::env::var("PROBE_BOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(8u32);
    let unit = std::env::var("PROBE_PLAYER").expect("PROBE_PLAYER");
    let mut per_class: HashMap<String, Tally> = HashMap::new();
    let end = |seed: u32, key: (usize, usize), class: &str, e: Episode, per_class: &mut HashMap<String, Tally>| {
        let (back, home) = (e.back(e.over), e.back(e.away));
        let ticks = |b: Option<u32>| b.map_or_else(|| format!(">{FOLLOW}"), |b| format!("+{b}"));
        let (b, p) = (e.before, e.peak);
        println!(
            "episode seed {seed} tick {} {class} piece {} pins {:.1} m/s {} | before edge {:.2} off_cm {:.0} rise_cm {:.0} | peak edge {:.2} (+{:.0} cm) at +{} off_cm {:.0} rise_cm {:.0} | back within {BACK} {} | off back within 5 cm {} | slot {} {}",
            e.tick, key.1, e.speed, e.cause, b.edge, b.off * 100., b.rise * 100., p.edge, p.excess * 100., e.peak_at, p.off * 100., p.rise * 100.,
            ticks(back), ticks(home), key.0, e.context
        );
        let t = per_class.entry(class.to_string()).or_default();
        t.episodes += 1;
        t.thrown += u32::from(p.edge > 1.5 && b.edge <= 1.5);
        t.already += u32::from(b.edge > 1.5);
        t.peak = t.peak.max(p.edge);
        t.off = t.off.max(p.off);
        t.rise = t.rise.max(p.rise);
        match back {
            Some(b) => t.backs.push(b),
            None => t.never_back += 1,
        }
        match home {
            Some(b) => t.returns.push(b),
            None => t.never_return += 1,
        }
    };
    for seed in a..=z {
        let mut b = match open(&unit, seed, bots) {
            Ok(b) => b,
            Err(e) => {
                println!("== seed {seed}: {e}");
                continue;
            }
        };
        let mut follows = HashMap::new();
        let mut episodes: HashMap<(usize, usize), (String, Episode)> = HashMap::new();
        let (mut fast, mut cuts) = (0u32, 0u32);
        for _ in 0..ticks {
            if b.step(0, 0).is_err() {
                break;
            }
            let mut seen = Vec::new();
            b.measure(&mut follows, &mut seen);
            for s in &seen {
                let key = (s.slot, s.piece);
                let t = per_class.entry(s.class.clone()).or_default();
                t.ticks += 1;
                t.fastest = t.fastest.max(s.fastest);
                t.edges.push(s.shape.edge);
                t.offs.push(s.shape.off);
                let jumped = s.fastest > FAST;
                if jumped {
                    fast += 1;
                    t.fast += 1;
                    *t.fast_by.entry(s.cause).or_default() += 1;
                    println!("seed {seed} tick {} {} piece {} pins_fastest {:.1} m/s {} {}", b.tick, s.class, s.piece, s.fastest, s.cause, s.context);
                }
                if s.cut {
                    cuts += 1;
                    println!(
                        "restart seed {seed} tick {} {} piece {} cut edge {:.2} (+{:.0} cm) unspannable_cm {:.0} rise_cm {:.0} us {:.0} slot {} {}",
                        b.tick, s.class, s.piece, s.shape.edge, s.shape.excess * 100., s.gap * 100., s.shape.rise * 100., s.us, s.slot, s.context
                    );
                    t.reset_frames += 1;
                    if s.shape.edge > t.reset_edge {
                        (t.reset_edge, t.reset_excess) = (s.shape.edge, s.shape.excess);
                    }
                    t.reset_over[0] += u32::from(s.shape.edge > 1.2);
                    t.reset_over[1] += u32::from(s.shape.edge > 1.5);
                    t.reset_pinned += u32::from(s.shape.edge > 1.5 && s.gap > 0.01);
                    t.reset_gap = t.reset_gap.max(s.gap);
                    t.reset_us.push(s.us);
                }
                // A fast tick starts a follow (at a clip change, or inside a clip when none runs); it ends at the
                // window, a cut or the next fast tick at a clip change.
                let running = episodes.contains_key(&key);
                let starts = jumped && !s.cut && (s.cause != "same-clip" || !running);
                let done = episodes.get(&key).is_some_and(|(_, e)| s.cut || starts || b.tick - e.tick >= FOLLOW);
                if done {
                    let (class, e) = episodes.remove(&key).unwrap();
                    end(seed, key, &class, e, &mut per_class);
                } else if let Some((_, e)) = episodes.get_mut(&key) {
                    e.see(b.tick, s);
                }
                if starts {
                    episodes.insert(key, (s.class.clone(), Episode::new(b.tick, s)));
                }
            }
        }
        for (key, (class, e)) in episodes.drain() {
            end(seed, key, &class, e, &mut per_class);
        }
        println!("== seed {seed}: {ticks} ticks, {fast} piece-ticks over {FAST} m/s, {cuts} restarts (new lives)");
        b.rt.close();
    }
    let mut classes: Vec<_> = per_class.into_iter().collect();
    classes.sort_by(|x, y| x.0.cmp(&y.0));
    for (class, mut t) in classes {
        let sorted = |m: &HashMap<&'static str, u32>| {
            let mut v: Vec<_> = m.iter().map(|(k, n)| format!("{k} {n}")).collect();
            v.sort();
            v.join(", ")
        };
        t.backs.sort_unstable();
        t.returns.sort_unstable();
        let at = |v: &[u32]| v.get(v.len() / 2).copied().unwrap_or(0);
        if t.reset_frames > 0 {
            let most = t.reset_us.iter().copied().fold(0f32, f32::max);
            println!(
                "== {class} restart frames: {}, edge past 1.2 times rest on {} and past 1.5 on {} ({} of them with fixed points farther apart than the free points between can span, by up to {:.0} cm), largest {:.2} (+{:.0} cm); step with the restart median {:.0} us, most {:.0} us",
                t.reset_frames, t.reset_over[0], t.reset_over[1], t.reset_pinned, t.reset_gap * 100., t.reset_edge, t.reset_excess * 100., median(&mut t.reset_us), most
            );
        }
        println!(
            "== {class}: {} piece-ticks, {} over {FAST} m/s ({}), fastest {:.1} m/s; every tick: median edge {:.2}, median off {:.0} cm; {} followed jumps: {} past 1.5 times rest from below it, {} already past it before, largest edge {:.2}, off {:.0} cm, rise {:.0} cm; median {} ticks back within {BACK} ({} not within {FOLLOW}), median {} ticks off back within 5 cm ({} not within {FOLLOW})",
            t.ticks, t.fast, sorted(&t.fast_by), t.fastest, median(&mut t.edges), median(&mut t.offs) * 100.,
            t.episodes, t.thrown, t.already, t.peak, t.off * 100., t.rise * 100., at(&t.backs), t.never_back, at(&t.returns), t.never_return
        );
    }
}
