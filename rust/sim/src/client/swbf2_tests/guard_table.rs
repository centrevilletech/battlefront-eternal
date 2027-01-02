//! The 2005 guard's table, cell by cell: a saber hero's guard on the server and as his own prediction draws it,
//! for every way into and out of the guard, every block edge around its 20-frame minimum, both block settings,
//! inputs the server takes on time or late, with and without his own combo record (kind 38).
//!
//! The way is the real one: the server publishes on every third tick, each publication's own datagram (his
//! correction, and his combo record when the server writes it) and shared display leave together, and each arrives
//! after the cell's delay, late, out of order or not at all as the cell's channel says. His prediction reconciles
//! only when a newer own datagram arrives, and runs on between, as the client's replay does.
//!
//! The property, on every cell: the server keeps the table's invariants (I1 to I5 below), and on every predicted
//! tick the drawn combo state is the server's at that tick, except inside the window a late input opens: from the
//! input's own tick until a reconciled correction tells him the server's state (the correction's own tick with the
//! record, its display's without) at or after the tick the server took the input. A late press can wait, unseen in
//! any state or clock, until a state's end: the record says when the server took the press still waiting, so his
//! prediction holds the property even then.
//!
//! With the record the property holds on every cell; on the display alone (an older server), cells with late inputs
//! do not (`the_whole_guard_table` counts them). A second table plays swings, two chains, a carry-over past a swing's
//! end and the jump attack the same way (`the_whole_attack_table`).
use super::record_way::RecordWay;
use super::*;
use crate::client::{ClientPrediction, Swbf2MeleeAuthority};
use crate::combat::combo::{step_soldier_combo_and_move_carrying, ComboButton, ComboMachine, ComboState, WeaponMeleeSpec, COMBO_ANIM_FPS};
use crate::gen::{ClientCommand, ClientFrame, ClientHeld, ClientLook};
use crate::units::infantry::{Controls, LifeButtons};
use crate::wire::melee::MeleePose;

const RUN: usize = 170;
/// The guard's minimum: 20 combo frames.
const MIN: usize = 40;

/// The stock 2005 guard (every saber combo): IDLE raises DEFLECT on a block press with 2.5 energy, standing or
/// crouched; DEFLECT loops its block clip, drains 10 energy a second and leaves on a Fire press (ATTACK1), a Crouch,
/// Jump or Sprint press (one-frame passes to IDLE), and to IDLE at empty energy, in the Sprint posture, on a second
/// block press from 20 combo frames on, or on a Reload press.
fn machine() -> ComboMachine {
    ComboMachine::from_json_value(
        &crate::test_json(r#"{
            "nameHash": "5d1e7a20",
            "states": [
                {"name": "IDLE", "children": [
                    {"key": "Duration", "values": [0.0]},
                    {"key": "Transition", "values": ["DEFLECT"], "children": [
                        {"key": "If", "children": [
                            {"key": "Break"},
                            {"key": "Posture", "values": ["Stand", "Crouch"]},
                            {"key": "Energy", "values": [">=", 2.5]},
                            {"key": "Button", "values": ["FireSecondary", "Press"]}
                        ]}
                    ]},
                    {"key": "Transition", "values": ["ATTACK1"], "children": [
                        {"key": "If", "children": [
                            {"key": "Break"},
                            {"key": "Posture", "values": ["Stand", "Crouch"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]}
                ]},
                {"name": "DEFLECT", "children": [
                    {"key": "Animation", "values": ["stand_block_idle"], "children": [{"key": "Loop"}]},
                    {"key": "Duration", "values": [0.0]},
                    {"key": "EnergyRestoreRate", "values": [-10.0]},
                    {"key": "Deflect", "children": [{"key": "DeflectAngle", "values": [-110.0, 110.0]}]},
                    {"key": "Transition", "values": ["ATTACK1"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": ["Fire", "Press"]}]}
                    ]},
                    {"key": "Transition", "values": ["DEFLECT_CROUCH"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": ["Crouch", "Press"]}]}
                    ]},
                    {"key": "Transition", "values": ["DEFLECT_JUMP"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": ["Jump", "Press"]}]}
                    ]},
                    {"key": "Transition", "values": ["DEFLECT_SPRINT"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": ["Sprint", "Down"]}]}
                    ]},
                    {"key": "Transition", "values": ["IDLE"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Energy", "values": ["<=", 0.0]}]},
                        {"key": "Or", "children": [{"key": "Break"}, {"key": "Posture", "values": ["Sprint"]}]},
                        {"key": "Or", "children": [
                            {"key": "Break", "values": [20.0, "Frames"]},
                            {"key": "Button", "values": ["FireSecondary", "Press"]}
                        ]},
                        {"key": "Or", "children": [{"key": "Break"}, {"key": "Button", "values": ["Reload", "Press"]}]}
                    ]}
                ]},
                {"name": "ATTACK1", "children": [{"key": "Animation", "values": ["stand_attack1a"]}, {"key": "Transition", "values": ["IDLE"]}]},
                {"name": "DEFLECT_CROUCH", "children": [
                    {"key": "MustShowOneFrame"},
                    {"key": "Transition", "values": ["IDLE"], "children": [{"key": "If", "children": [{"key": "Break", "values": [1.0, "Frames"]}]}]}
                ]},
                {"name": "DEFLECT_JUMP", "children": [
                    {"key": "MustShowOneFrame"},
                    {"key": "Transition", "values": ["IDLE"], "children": [{"key": "If", "children": [{"key": "Break", "values": [1.0, "Frames"]}]}]}
                ]},
                {"name": "DEFLECT_SPRINT", "children": [
                    {"key": "MustShowOneFrame"},
                    {"key": "Transition", "values": ["IDLE"], "children": [{"key": "If", "children": [{"key": "Break", "values": [1.0, "Frames"]}]}]}
                ]}
            ]
        }"#),
        &WeaponMeleeSpec::default(),
        COMBO_ANIM_FPS,
        |name| match name {
            "stand_block_idle" => Some(2.0),
            "stand_attack1a" => Some(0.5),
            _ => None,
        },
    )
    .unwrap()
}

/// A scripted edge: the block button down or up, a one-tick press of a combo button, or one held for ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ev {
    Down,
    Up,
    Tap(ComboButton),
    Keep(ComboButton, usize),
    /// Running at a sprint (forward and the sprint key, not the combo's sprint button) for ticks: the sprint posture.
    Run(usize),
}

impl Ev {
    fn key(self) -> (u8, u8, usize) {
        match self {
            Ev::Down => (0, 0, 0),
            Ev::Up => (1, 0, 0),
            Ev::Tap(b) => (2, b as u8, 0),
            Ev::Keep(b, n) => (3, b as u8, n),
            Ev::Run(n) => (4, 0, n),
        }
    }
}

/// One cell: the block setting, the edges by tick, the energy he starts with, the bursts of his commands the
/// server takes late (each `[from, to)` applied together at `to`), the correction's delay, how the shared display
/// reaches him and whether his correction's datagram carries his own combo record.
#[derive(Clone, Debug)]
struct Cell {
    name: String,
    hold: bool,
    script: Vec<(usize, Ev)>,
    energy: f64,
    bursts: Vec<(usize, usize)>,
    delay: usize,
    channel: Channel,
    record: bool,
    /// The combo's Jump press is also his jump (the attack table; the guard table's Jump press only leaves the guard).
    jumps: bool,
    /// How many ticks the cell plays.
    run: usize,
}

/// The server publishes on every third tick (20 Hz). A publication's own datagram (his correction, with his combo
/// record when the server writes it) and its shared display leave together.
const PUBLISH: usize = 3;

/// Which publications a way loses, by publication number (`tick / PUBLISH`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Loss {
    No,
    /// Every `n`th, from the `phase`th.
    OneIn(usize, usize),
    /// Two in a row of every eight.
    Pair,
    /// Every one of the ticks from the first to the last.
    Between(usize, usize),
}

impl Loss {
    fn loses(self, publication: usize) -> bool {
        match self {
            Loss::No => false,
            Loss::OneIn(n, phase) => publication % n == phase,
            Loss::Pair => publication % 8 >= 6,
            Loss::Between(first, last) => (first..=last).contains(&(publication * PUBLISH)),
        }
    }
}

/// How his publications reach him: the own datagram `delay` ticks (the cell's) after its tick, 4 ticks later still
/// for every fifth when `jitter` (so it arrives after the next one, which he takes instead), unless `own` loses it;
/// the display `lag` ticks after the own datagram unless `display` loses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Channel {
    own: Loss,
    display: Loss,
    lag: usize,
    jitter: bool,
}

impl Channel {
    const CLEAN: Channel = Channel { own: Loss::No, display: Loss::No, lag: 0, jitter: false };

    fn name(self) -> String {
        let loss = |l: Loss| match l {
            Loss::No => "none".to_string(),
            Loss::OneIn(n, phase) => format!("1 in {n} (from {phase})"),
            Loss::Pair => "2 in 8".to_string(),
            Loss::Between(first, last) => format!("ticks {first} to {last}"),
        };
        format!("own lost {}, display lost {} {} ticks later{}", loss(self.own), loss(self.display), self.lag,
            if self.jitter { ", jitter" } else { "" })
    }

    /// When the publication of tick `p` reaches him, if it does: its own datagram, its display.
    fn arrivals(self, p: usize, delay: usize) -> (Option<usize>, Option<usize>) {
        let own = p + delay + if self.jitter && (p / PUBLISH) % 5 == 2 { 4 } else { 0 };
        ((!self.own.loses(p / PUBLISH)).then_some(own), (!self.display.loses(p / PUBLISH)).then_some(own + self.lag))
    }
}

/// The channels the tables play: a clean way, the display a publication late, each datagram lost one in four, the
/// own datagram lost two in a row, both lost with jitter, and jitter alone.
const CHANNELS: [Channel; 7] = [
    Channel::CLEAN,
    Channel { lag: PUBLISH, ..Channel::CLEAN },
    Channel { display: Loss::OneIn(4, 3), ..Channel::CLEAN },
    Channel { own: Loss::OneIn(4, 3), ..Channel::CLEAN },
    Channel { own: Loss::Pair, ..Channel::CLEAN },
    Channel { own: Loss::OneIn(4, 1), display: Loss::OneIn(4, 3), lag: 0, jitter: true },
    Channel { jitter: true, ..Channel::CLEAN },
];

/// His controls on each tick of the cell's script.
fn controls(cell: &Cell) -> Vec<Controls> {
    let mut down = false;
    (0..cell.run)
        .map(|t| {
            let mut c = Controls { hold_to_block: cell.hold, ..Controls::default() };
            for &(at, ev) in &cell.script {
                match ev {
                    Ev::Down if at == t => {
                        down = true;
                        c.block_pressed = true;
                    }
                    Ev::Up if at == t => down = false,
                    Ev::Tap(b) if at == t => {
                        c.melee_held |= b.bit();
                        c.melee_pressed |= b.bit();
                    }
                    Ev::Run(n) if (at..at + n).contains(&t) => c.sprint = true,
                    Ev::Keep(b, n) if (at..at + n).contains(&t) => {
                        c.melee_held |= b.bit();
                        if at == t {
                            c.melee_pressed |= b.bit();
                        }
                    }
                    _ => {}
                }
            }
            c.block = down;
            c
        })
        .collect()
}

/// The tick the server applies his command of tick `t`.
fn applied_at(cell: &Cell, t: usize) -> usize {
    cell.bursts.iter().find(|(from, to)| (*from..*to).contains(&t)).map_or(t, |b| b.1)
}

/// The server's input on each tick: his command of that tick, or at a burst's end all of its commands at once
/// (presses merged, the levels the latest); inside a burst no command comes and the levels are kept.
fn server_inputs(cell: &Cell, client: &[Controls]) -> Vec<Controls> {
    let mut merged: Vec<Option<Controls>> = vec![None; cell.run];
    for (t, cc) in client.iter().enumerate() {
        let x = applied_at(cell, t);
        if let Some(slot) = merged.get_mut(x) {
            match slot {
                Some(c) => {
                    c.block_pressed |= cc.block_pressed;
                    c.melee_pressed |= cc.melee_pressed;
                    (c.block, c.melee_held, c.sprint) = (cc.block, cc.melee_held, cc.sprint);
                }
                None => *slot = Some(Controls { hold_to_block: cell.hold, ..*cc }),
            }
        }
    }
    let mut last = Controls { hold_to_block: cell.hold, ..Controls::default() };
    merged
        .into_iter()
        .map(|slot| {
            let c = match slot {
                Some(c) => c,
                None => Controls { hold_to_block: cell.hold, block: last.block, melee_held: last.melee_held, sprint: last.sprint, ..Controls::default() },
            };
            last = c;
            c
        })
        .collect()
}

struct Tick {
    bytes: Vec<u8>,
    /// Pre-packed `Soldier` words followed by correction words and 5 weapon words, ready to copy into `ClientFrame` words.
    packed: Vec<f64>,
    correction_at: u32,
    weapons_at: u32,
    pose: MeleePose,
    /// His whole combo, as the record carries it.
    combo: ComboState,
    energy: f64,
    sprinting: bool,
}

/// The server: the soldier on the floor, his combo stepped tick by tick on `inputs` (a Jump press his jump too
/// when he `jumps`).
fn authority(tuning: &Tuning, m: &ComboMachine, inputs: &[Controls], energy: f64, jumps: bool) -> Vec<Tick> {
    let (world, mut collision) = floor();
    let mut own = crate::wire::store_own::Capture::new(&crate::combat::defs::WeaponDefs::default());
    authority_in((world, &mut collision), &mut own, tuning, m, inputs, energy, jumps)
}

fn authority_in(
    (world, collision): (u32, &mut collision::State),
    own: &mut crate::wire::store_own::Capture,
    tuning: &Tuning,
    m: &ComboMachine,
    inputs: &[Controls],
    energy: f64,
    jumps: bool,
) -> Vec<Tick> {
    let mut movement = MovementOwner::new();
    movement.select_family(GameFamily::Swbf2).unwrap();
    let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], ..class() };
    let mut state = State::new(tuning);
    state.energy = energy;
    let mut combo = ComboState::new(m);
    let mut buttons = LifeButtons::default();
    let mut out = Vec::with_capacity(inputs.len());
    for (tick, controls) in inputs.iter().enumerate() {
        let jump = jumps && controls.melee_pressed & ComboButton::Jump.bit() != 0;
        let input = MoveInput { forward: if controls.sprint { 1.0 } else { 0.0 }, jump, ..MoveInput::default() };
        let base = crate::units::soldier::profile_input(&input, true);
        let cmd = buttons.input(*controls, base.forward, base.right);
        let body = crate::units::soldier::body_facts(&soldier);
        state.end_windows_the_body_left(body);
        crate::units::soldier::prepare_in(&mut movement, &mut soldier, world as usize);
        let mover_id = soldier.mover as u32;
        crate::units::soldier::load_body(movement.mover(mover_id), &soldier, -1);
        let actions = Actions { sprint: controls.sprint, roll: false, ai: false };
        let (res, _) = movement
            .with_soldier_scene(collision, mover_id, |mover, scene| {
                step_soldier_combo_and_move_carrying(m, &mut combo, &cmd, mover, &mut state, tuning, &base, actions, scene, DT, false)
            })
            .unwrap();
        crate::units::soldier::store_body(&mut soldier, movement.mover(mover_id), DT);
        let def = &m.states[combo.state.0 as usize];
        let clip_len = def.animation.and_then(|c| m.animations.get(c.0 as usize)).map_or(0.0, |a| a.duration_secs);
        let pose = MeleePose {
            state: combo.state.0,
            origin: tick as f64 - combo.eval_time * 60.0,
            clip_len,
            loop_mode: def.loop_mode,
            blades_off: combo.blades_off_mask,
            swing_turn: res.swing_turn,
            reaction: None,
        };
        let bytes = own_bytes_with(own, &soldier, &state);
        let correction_words = bytes.len().div_ceil(4);
        let mut packed = vec![0.0; Soldier::WORDS + correction_words + 5];
        let mut heap = Vec::new();
        soldier.put(&mut packed[..Soldier::WORDS], &mut heap);
        debug_assert!(heap.is_empty());
        let correction_at = (ClientFrame::WORDS + Soldier::WORDS) as u32;
        for (i, chunk) in bytes.chunks(4).enumerate() {
            let mut padded = [0; 4];
            padded[..chunk.len()].copy_from_slice(chunk);
            packed[Soldier::WORDS + i] = u32::from_le_bytes(padded).into();
        }
        let weapons_at = correction_at + correction_words as u32;
        out.push(Tick { bytes, packed, correction_at, weapons_at, pose, combo, energy: state.energy, sprinting: state.sprint_time.is_some() });
    }
    out
}

struct FrameScratch {
    words: Vec<f64>,
    heap: Vec<f64>,
    controls: Vec<Controls>,
    zero_look: [f64; ClientLook::WORDS],
}

impl Default for FrameScratch {
    fn default() -> Self {
        let mut zero_look = [0.0; ClientLook::WORDS];
        let mut heap = Vec::new();
        ClientLook { x: 0.0, y: 0.0 }.put(&mut zero_look, &mut heap);
        debug_assert!(heap.is_empty());
        Self { words: Vec::new(), heap, controls: Vec::new(), zero_look }
    }
}

/// One frame of his prediction: the correction of tick `authority` with the commands the server had not applied
/// by then (each at its own tick: the replay takes an older one on its first tick), up to tick `to`.
#[allow(clippy::too_many_arguments)]
fn frame(
    scratch: &mut FrameScratch,
    prediction: &mut ClientPrediction,
    collision: &mut collision::State,
    world: u32,
    tick: &Tick,
    authority: usize,
    to: usize,
    held: Controls,
    pending: &[(usize, Controls)],
    melee: Swbf2MeleeAuthority,
    jumps: bool,
) {
    let words = &mut scratch.words;
    let heap = &mut scratch.heap;
    words.clear();
    words.resize(ClientFrame::WORDS, 0.);
    words.extend_from_slice(&tick.packed);
    let correction_at = tick.correction_at;
    let weapons_at = tick.weapons_at;
    let looks_at = words.len();
    for _ in pending {
        words.extend_from_slice(&scratch.zero_look);
    }
    let commands_at = words.len() as u32;
    let running = |c: &Controls| if c.sprint { (1u32 << ClientHeld::Forward as u8) | (1u32 << ClientHeld::Sprint as u8) } else { 0 };
    for (n, (t, c)) in pending.iter().enumerate() {
        let at = words.len();
        words.resize(at + ClientCommand::WORDS, 0.);
        heap.clear();
        ClientCommand {
            tick: *t as f64,
            sequence: *t as f64,
            generation: 1.,
            sent: true,
            held: running(c),
            actions: if jumps && c.melee_pressed & ComboButton::Jump.bit() != 0 { 1 << crate::gen::ClientAction::Jump as u8 } else { 0 },
            look_at: (looks_at + n * ClientLook::WORDS) as u32,
            look_count: 1,
            ..Default::default()
        }
        .put(&mut words[at..], heap);
    }
    let frame = ClientFrame {
        epoch: 1.,
        identity: 1.,
        generation: 1.,
        source: 1.,
        movement: true,
        world,
        ignored: -1.,
        authority_tick: authority as f64,
        check_tick: to as f64,
        held: running(&held),
        actor_at: ClientFrame::WORDS as u32,
        actor_words: Soldier::WORDS as u32,
        correction_at,
        correction_bytes: tick.bytes.len() as u32,
        weapons_at,
        weapons_words: 5,
        commands_at,
        commands_count: pending.len() as u32,
        mouse_scale: 1.,
        ..Default::default()
    };
    heap.clear();
    frame.put(words, heap);
    scratch.controls.clear();
    scratch.controls.extend(pending.iter().map(|p| p.1));
    prediction.set_swbf2_frame_inputs(held, &scratch.controls, Some(melee));
    prediction.predict_session(words, collision).unwrap();
}

/// What a cell did wrong: the predicted ticks drawn otherwise than the server outside every late input's window,
/// and the server's breaches of the table (and anything lost on the record's way). Beside them, for comparing
/// builds cell by cell: every tick drawn otherwise, window or not, and those outside the window as the correction
/// alone closes it (the record's window, whether or not the build has the record).
#[derive(Debug, Default)]
struct Outcome {
    disagreements: Vec<(usize, u16, u16)>,
    breaches: Vec<String>,
    wrong: usize,
    strict: usize,
}

/// The table's server invariants. I1/I5: a guard is raised only on a tick the server took a block press. I2 (hold
/// setting): a guard is kept on every tick the level is held, unless an exit press, the sprint posture or empty
/// energy ends it. I3 (hold): a guard the level ends ends on the later of its raise + 40 ticks and the release. I4
/// (stock toggle): a guard a second press ends ends on the later of its raise + 40 ticks and that press.
fn breaches(cell: &Cell, m: &ComboMachine, inputs: &[Controls], history: &[Tick]) -> Vec<String> {
    let guard = |x: usize| m.states[usize::from(history[x].pose.state)].deflect.is_some();
    let exit_press = |c: &Controls| c.melee_pressed != 0 || c.melee_held & ComboButton::Sprint.bit() != 0 || c.sprint;
    let mut out = Vec::new();
    let mut raised = 0;
    for x in 1..inputs.len() {
        let c = &inputs[x];
        if guard(x) && !guard(x - 1) {
            if !c.block_pressed {
                out.push(format!("I1/I5: raised on {x} without a block press"));
            }
            raised = x;
        }
        if !guard(x - 1) || guard(x) || exit_press(c) || history[x].energy <= 1e-9 {
            continue;
        }
        if cell.hold {
            if c.block {
                out.push(format!("I2: dropped on {x} while held"));
                continue;
            }
            let release = (raised..=x).rev().take_while(|&t| !inputs[t].block).last().unwrap_or(x);
            let want = (raised + MIN).max(release);
            if x != want {
                out.push(format!("I3: ended on {x}, the table says {want} (raised {raised}, released {release})"));
            }
        } else {
            let press = (raised + 1..=x).find(|&t| inputs[t].block_pressed);
            let want = press.map(|p| (raised + MIN).max(p));
            if want != Some(x) {
                out.push(format!("I4: ended on {x}, the table says {want:?} (raised {raised}, second press {press:?})"));
            }
        }
    }
    out
}

struct AuthorityRun {
    client: Vec<Controls>,
    inputs: Vec<Controls>,
    applied: Vec<usize>,
    history: Vec<Tick>,
    breaches: Vec<String>,
}

type AuthorityKey = (bool, Vec<(usize, (u8, u8, usize))>, [u8; 8], Vec<(usize, usize)>, bool, usize);

fn authority_key(cell: &Cell) -> AuthorityKey {
    (
        cell.hold,
        cell.script.iter().map(|&(t, ev)| (t, ev.key())).collect(),
        cell.energy.to_le_bytes(),
        cell.bursts.clone(),
        cell.jumps,
        cell.run,
    )
}

fn build_authority(
    cell: &Cell,
    world: u32,
    collision: &mut collision::State,
    own: &mut crate::wire::store_own::Capture,
    tuning: &Tuning,
    m: &ComboMachine,
) -> AuthorityRun {
    let client = controls(cell);
    let inputs = server_inputs(cell, &client);
    let applied = (0..cell.run).map(|t| applied_at(cell, t)).collect();
    let history = authority_in((world, collision), own, tuning, m, &inputs, cell.energy, cell.jumps);
    let breaches = breaches(cell, m, &inputs, &history);
    AuthorityRun { client, inputs, applied, history, breaches }
}

/// Plays one cell: the server's run, then his prediction frame by frame, the property checked on every tick.
fn play(cell: &Cell, tuning: Tuning, m: &ComboMachine) -> Outcome {
    play_traced(cell, tuning, m, false)
}

struct WayRun {
    newest_own: Vec<Option<usize>>,
    newest_display: Vec<Option<usize>>,
    records: Vec<Option<crate::wire::own_melee::OwnMelee>>,
    faults: Vec<String>,
}

fn build_way(cell: &Cell, history: &[Tick], way: &mut RecordWay) -> WayRun {
    let mut events: Vec<(usize, usize, bool)> = Vec::with_capacity((cell.run / PUBLISH + 1) * 2);
    let mut newest_own = vec![None; cell.run];
    let mut newest_display = vec![None; cell.run];
    for p in (0..cell.run).step_by(PUBLISH) {
        let (own, shown) = cell.channel.arrivals(p, cell.delay);
        if let Some(at) = shown.filter(|&at| at < cell.run) {
            events.push((at, p, false));
            newest_display[at] = newest_display[at].max(Some(p));
        }
        if let Some(at) = own.filter(|&at| at < cell.run) {
            events.push((at, p, true));
            newest_own[at] = newest_own[at].max(Some(p));
        }
    }
    events.sort_unstable();
    for to in 1..cell.run {
        newest_own[to] = newest_own[to].max(newest_own[to - 1]);
        newest_display[to] = newest_display[to].max(newest_display[to - 1]);
    }
    way.reset(cell.run);
    let sent = |t: usize| (history[t].bytes.as_slice(), history[t].combo);
    let mut ev_cursor = 0;
    let mut tick_events: Vec<(usize, bool)> = Vec::new();
    for to in 0..cell.run {
        tick_events.clear();
        while ev_cursor < events.len() && events[ev_cursor].0 == to {
            tick_events.push((events[ev_cursor].1, events[ev_cursor].2));
            ev_cursor += 1;
        }
        way.deliver_events(to, cell.delay, &tick_events, &sent);
    }
    let records = (0..cell.run).map(|a| way.record(a)).collect();
    WayRun { newest_own, newest_display, records, faults: way.faults.clone() }
}

/// [`play`], printing every frame when `trace` (a reading aid).
fn play_traced(cell: &Cell, tuning: Tuning, m: &ComboMachine, trace: bool) -> Outcome {
    let (world, mut collision) = floor();
    let mut own = crate::wire::store_own::Capture::new(&crate::combat::defs::WeaponDefs::default());
    let auth = build_authority(cell, world, &mut collision, &mut own, &tuning, m);
    let mut way = RecordWay::new(cell.run, PUBLISH);
    let way_run = build_way(cell, &auth.history, &mut way);
    let mut scratch = FrameScratch::default();
    let mut pending = Vec::new();
    let mut pred = ClientPrediction::default();
    pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
    pred.configure_swbf2(tuning).unwrap();
    pred.configure_swbf2_melee(Some(m.clone()));
    play_with(cell, &auth, &way_run, tuning, m, world, &mut collision, &mut pred, &mut scratch, &mut pending, trace)
}

#[allow(clippy::too_many_arguments)]
fn play_with(
    cell: &Cell,
    auth: &AuthorityRun,
    way_run: &WayRun,
    tuning: Tuning,
    m: &ComboMachine,
    world: u32,
    collision: &mut collision::State,
    pred: &mut ClientPrediction,
    scratch: &mut FrameScratch,
    pending: &mut Vec<(usize, Controls)>,
    trace: bool,
) -> Outcome {
    let (client, inputs, history) = (&auth.client, &auth.inputs, &auth.history);
    let mut outcome = Outcome { breaches: auth.breaches.clone(), ..Outcome::default() };
    pred.reset_swbf2_melee_session(tuning);
    let max_burst = cell.bursts.iter().map(|&(from, end)| end.saturating_sub(from)).max().unwrap_or(0);
    // The newest tick whose server state his reconciled corrections have told him: the correction's own tick with the
    // record, the display's (no later than the correction) without it. A late input's window lasts until it reaches
    // the input's server tick.
    let (mut authority_tick, mut known, mut corrected) = (None, 0, 0);
    for to in 0..cell.run {
        let Some(a) = way_run.newest_own[to] else { continue };
        let s = way_run.newest_display[to];
        if authority_tick != Some(a) {
            authority_tick = Some(a);
            known = known.max(if cell.record { a } else { s.map_or(0, |s| s.min(a)) });
            corrected = corrected.max(a);
        }
        pending.clear();
        let start = a.saturating_sub(max_burst);
        pending.extend((start..=to).filter(|&t| auth.applied[t] > a).map(|t| (t, client[t])));
        let held = Controls { block: inputs[a].block, melee_held: inputs[a].melee_held, sprint: inputs[a].sprint, hold_to_block: cell.hold, ..Controls::default() };
        let own = cell.record.then(|| way_run.records[a]).flatten().map(|record| (a as f64, record));
        let melee = Swbf2MeleeAuthority { summary_tick: s.map_or(0.0, |s| s as f64), melee: s.map(|s| history[s].pose), own, choked: false, saber_locked: false };
        frame(scratch, pred, collision, world, &history[a], a, to, held, pending, melee, cell.jumps);
        let drawn = pred.swbf2_melee().unwrap().state;
        let server = history[to].pose.state;
        let late = |known: usize| cell.bursts.iter().any(|&(from, end)| to >= from && known < end);
        if drawn != server {
            outcome.wrong += 1;
            outcome.strict += usize::from(!late(corrected));
            if !late(known) {
                outcome.disagreements.push((to, drawn, server));
            }
        }
        if trace {
            let mine = pred.swbf2_melee.as_deref().unwrap();
            let name = |s: u16| m.state_name(crate::combat::combo::StateId(s)).to_string();
            let events: Vec<(u16, u8, i32)> = mine.state.button_history.events().iter()
                .map(|e| (e.button as u16, e.flags, jsrt::js_round(to as f64 - (mine.state.button_history.now - e.event_time) * 60.0) as i32)).collect();
            println!("GUARDTRACE to {to} authority {a} display {s:?} known {known} | drawn {} eval {:.4} grace {} | server {} origin {:.3} | pending {:?} | events {events:?}",
                name(drawn), mine.state.eval_time * 60.0, mine.state.grace_state, name(server), history[to].pose.origin,
                pending.iter().map(|p| p.0).collect::<Vec<_>>());
        }
    }
    outcome.breaches.extend(way_run.faults.iter().map(|f| format!("record: {f}")));
    outcome
}

/// A script: its name, the block setting, its edges and the energy he starts with.
type Script = (String, bool, Vec<(usize, Ev)>, f64);

/// Every cell of `scripts` for `delays`, `channels`, `phases`, the late bursts `late` (ticks) at each edge, with and
/// without his own combo record as `records` lists.
fn expand(scripts: Vec<Script>, delays: &[usize], channels: &[Channel], phases: &[usize], late: &[usize], records: &[bool], jumps: bool) -> Vec<Cell> {
    let mut out = Vec::new();
    for (name, hold, script, energy) in scripts {
        for &start in phases {
            let script: Vec<(usize, Ev)> = script.iter().map(|&(t, e)| (t + start, e)).collect();
            // On time; a burst at the first edge; a burst at each later edge.
            let mut bursts = vec![Vec::new()];
            for &k in late {
                for &(t, _) in &script {
                    bursts.push(vec![(t, t + k)]);
                }
            }
            for b in &bursts {
                for &delay in delays {
                    for &channel in channels {
                        for &record in records {
                            out.push(Cell { name: name.clone(), hold, script: script.clone(), energy, bursts: b.clone(), delay, channel, record, jumps, run: RUN });
                        }
                    }
                }
            }
        }
    }
    out
}

/// Every cell of the guard's table for `delays`, `channels`, `phases`, the late bursts `late` (ticks) at each edge,
/// with and without his own combo record as `records` lists.
fn cells(delays: &[usize], channels: &[Channel], phases: &[usize], late: &[usize], records: &[bool]) -> Vec<Cell> {
    use ComboButton::{Fire, Jump, Crouch, Reload, Sprint};
    let mut scripts: Vec<Script> = Vec::new();
    for hold in [true, false] {
        let mode = if hold { "hold" } else { "toggle" };
        let mut add = |name: String, script: Vec<(usize, Ev)>, energy: f64| scripts.push((format!("{mode} {name}"), hold, script, energy));
        add("tap".into(), vec![(0, Ev::Down), (1, Ev::Up)], 50.);
        add("tap in one tick".into(), vec![(0, Ev::Down), (0, Ev::Up)], 50.);
        add("block and fire in one tick".into(), vec![(0, Ev::Down), (0, Ev::Tap(Fire)), (1, Ev::Up)], 50.);
        for n in [5, 39, 40, 41, 70] {
            add(format!("held {n}"), vec![(0, Ev::Down), (n, Ev::Up)], 50.);
        }
        for r in [1, 20] {
            for p in [r + 1, 39, 40, 41, 46] {
                for q in [None, Some(p + 1), Some(p + 30)] {
                    let mut s = vec![(0, Ev::Down), (r, Ev::Up), (p, Ev::Down)];
                    s.extend(q.map(|q| (q, Ev::Up)));
                    add(format!("tap, up {r}, again {p}, up {q:?}"), s, 50.);
                }
            }
        }
        for (what, ev) in [("fire", Ev::Tap(Fire)), ("jump", Ev::Tap(Jump)), ("crouch", Ev::Tap(Crouch)), ("sprint", Ev::Keep(Sprint, 20)), ("reload", Ev::Tap(Reload))] {
            for x in [10, 45] {
                for up in [1, 10] {
                    add(format!("held, {what} at {x}, up {}", x + up), vec![(0, Ev::Down), (x, ev), (x + up, Ev::Up)], 50.);
                }
                add(format!("tap, {what} at {x}"), vec![(0, Ev::Down), (1, Ev::Up), (x, ev)], 50.);
            }
            add(format!("tap, again 5, {what} at 10, up 12"), vec![(0, Ev::Down), (1, Ev::Up), (5, Ev::Down), (10, ev), (12, Ev::Up)], 50.);
        }
        add("held, energy 3".into(), vec![(0, Ev::Down)], 3.);
        add("tap, energy 3".into(), vec![(0, Ev::Down), (1, Ev::Up)], 3.);
        // Running while guarding, Block pressed again before and let go within the 0.3 s a release still stands
        // for its press. The full movement step keeps a guarding soldier from sprinting, so the sprint-posture exit
        // is out of reach here: `combat::combo::rules_tests` covers that exit on a sprinting body.
        add("tap, again 5, run at 10, up 18".into(), vec![(0, Ev::Down), (1, Ev::Up), (5, Ev::Down), (10, Ev::Run(4)), (18, Ev::Up)], 50.);
        add("held, run at 10, up 18".into(), vec![(0, Ev::Down), (10, Ev::Run(4)), (18, Ev::Up)], 50.);
        if !hold {
            for p in [10, 39, 40, 41, 60] {
                add(format!("tap, tap {p}"), vec![(0, Ev::Down), (1, Ev::Up), (p, Ev::Down), (p + 1, Ev::Up)], 50.);
            }
        }
    }
    expand(scripts, delays, channels, phases, late, records, false)
}

/// A stock-shaped swing chain and jump attack: IDLE swings (ATTACK1, a 0.5 s clip) on a Fire press standing or
/// crouched, and from the air on a Fire press starts the jump attack's fall (gravity 2.3 times, down to 17.5 m/s,
/// moving by its clip), which lands into a 0.35 s recovery; ATTACK1 goes on to ATTACK2 (0.6 s) on a Fire press from
/// its 8th combo frame and otherwise back to IDLE at its end; ATTACK2 goes on to ATTACK3 (0.7 s) on a Fire press
/// between its 8th and 24th combo frames, which reaches 6 frames past its own 18-frame end: a press in those frames
/// carries over from the IDLE it ended in, as every stock 2005 combo's chain windows do.
fn attack_machine() -> ComboMachine {
    ComboMachine::from_json_value(
        &crate::test_json(r#"{
            "nameHash": "5d1e7a21",
            "states": [
                {"name": "IDLE", "children": [
                    {"key": "Duration", "values": [0.0]},
                    {"key": "Transition", "values": ["ATTACK1"], "children": [
                        {"key": "If", "children": [
                            {"key": "Break"},
                            {"key": "Posture", "values": ["Stand", "Crouch"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]},
                    {"key": "Transition", "values": ["JUMPATTACK_FALL"], "children": [
                        {"key": "If", "children": [
                            {"key": "Break"},
                            {"key": "Posture", "values": ["Jump"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]}
                ]},
                {"name": "ATTACK1", "children": [
                    {"key": "Animation", "values": ["stand_attack1a"]},
                    {"key": "Transition", "values": ["ATTACK2"], "children": [
                        {"key": "If", "children": [
                            {"key": "Break", "values": [8.0, "Frames"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]},
                {"name": "ATTACK2", "children": [
                    {"key": "Animation", "values": ["stand_attack1b"]},
                    {"key": "Duration", "values": [18.0, "Frames"]},
                    {"key": "Transition", "values": ["ATTACK3"], "children": [
                        {"key": "If", "children": [
                            {"key": "TimeStart", "values": [8.0, "Frames"]},
                            {"key": "TimeEnd", "values": [24.0, "Frames"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]},
                {"name": "ATTACK3", "children": [{"key": "Animation", "values": ["stand_attack1c"]}, {"key": "Transition", "values": ["IDLE"]}]},
                {"name": "JUMPATTACK_FALL", "children": [
                    {"key": "Duration", "values": [0.0]},
                    {"key": "Posture", "values": ["Jump"]},
                    {"key": "Gravity", "values": [2.3]},
                    {"key": "GravityVelocityTarget", "values": [-17.5]},
                    {"key": "AnimatedMove", "children": []},
                    {"key": "InputLock", "values": ["Jump", "Sprint", "Crouch"]},
                    {"key": "Transition", "values": ["JUMPATTACK_LAND"], "children": [{"key": "If", "children": [{"key": "Break"}, {"key": "Posture", "values": ["Stand"]}]}]}
                ]},
                {"name": "JUMPATTACK_LAND", "children": [
                    {"key": "Posture", "values": ["Stand"]},
                    {"key": "Duration", "values": [0.35]},
                    {"key": "AnimatedMove", "children": []},
                    {"key": "InputLock", "values": ["Jump", "Sprint"]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]}
            ]
        }"#),
        &WeaponMeleeSpec::default(),
        COMBO_ANIM_FPS,
        |name| match name {
            "stand_attack1a" => Some(0.5),
            "stand_attack1b" => Some(0.6),
            "stand_attack1c" => Some(0.7),
            _ => None,
        },
    )
    .unwrap()
}

/// Every cell of the swing and jump attack table: one swing, a second press at every frame around the chain's
/// window and the swing's end, a third around the second chain's window, the second swing's end and the carry-over
/// past it, a jump attack at several heights, a jump out of a swing, a swing on landing, and the presses that come
/// in one tick (two Fire presses merged, Fire with Jump, Fire with Block).
fn attack_cells(delays: &[usize], channels: &[Channel], phases: &[usize], late: &[usize], records: &[bool]) -> Vec<Cell> {
    use ComboButton::{Fire, Jump};
    let mut scripts: Vec<Script> = vec![("swing".into(), false, vec![(0, Ev::Tap(Fire))], 50.)];
    for k in [3, 7, 8, 9, 15, 16, 17, 29, 30, 31, 40] {
        scripts.push((format!("swing, again {k}"), false, vec![(0, Ev::Tap(Fire)), (k, Ev::Tap(Fire))], 50.));
    }
    // ATTACK2 begins on 17: its chain opens on 33, it ends on 53, its window closes on 65.
    for k in [31, 33, 40, 47, 53, 55, 59, 63, 65, 67] {
        scripts.push((format!("swing, again 17, again {k}"), false, vec![(0, Ev::Tap(Fire)), (17, Ev::Tap(Fire)), (k, Ev::Tap(Fire))], 50.));
    }
    scripts.push(("swing, again 17, again 40, again 59".into(), false,
        vec![(0, Ev::Tap(Fire)), (17, Ev::Tap(Fire)), (40, Ev::Tap(Fire)), (59, Ev::Tap(Fire))], 50.));
    // Two edges in one tick.
    scripts.push(("swing and jump in one tick".into(), false, vec![(0, Ev::Tap(Fire)), (0, Ev::Tap(Jump))], 50.));
    scripts.push(("swing and block in one tick".into(), false, vec![(0, Ev::Tap(Fire)), (0, Ev::Down), (1, Ev::Up)], 50.));
    scripts.push(("swing, again 17 with a jump".into(), false, vec![(0, Ev::Tap(Fire)), (17, Ev::Tap(Fire)), (17, Ev::Tap(Jump))], 50.));
    for j in [3, 8, 15, 25, 35] {
        scripts.push((format!("jump, swing {j}"), false, vec![(0, Ev::Tap(Jump)), (j, Ev::Tap(Fire))], 50.));
    }
    scripts.push(("jump, swing 8, swing 40".into(), false, vec![(0, Ev::Tap(Jump)), (8, Ev::Tap(Fire)), (40, Ev::Tap(Fire))], 50.));
    for k in [5, 20] {
        scripts.push((format!("swing, jump {k}"), false, vec![(0, Ev::Tap(Fire)), (k, Ev::Tap(Jump))], 50.));
    }
    expand(scripts, delays, channels, phases, late, records, true)
}

/// The stretches of consecutive ticks a cell drew otherwise than the server, each by the state drawn and the
/// server's at its first tick, and its length in ticks.
fn stretches(disagreements: &[(usize, u16, u16)]) -> Vec<((u16, u16), usize)> {
    let mut out: Vec<((u16, u16), usize)> = Vec::new();
    let mut last = None;
    for &(tick, drawn, server) in disagreements {
        match out.last_mut() {
            Some((_, n)) if last == Some(tick - 1) => *n += 1,
            _ => out.push(((drawn, server), 1)),
        }
        last = Some(tick);
    }
    out
}

/// Plays `cells`; one line per failing cell, the counts by channel, what the misdrawn stretches show and how long
/// they last, and the server's breaches by invariant; the failing cells.
fn run(cells: &[Cell], m: &ComboMachine) -> Vec<String> {
    let tuning = tuning();
    let mut failing = Vec::new();
    // By the record, the state drawn and the server's: stretches, their ticks, the longest.
    let mut misdrawn: Vec<(String, usize, usize, usize)> = Vec::new();
    let mut broken: Vec<(String, usize)> = Vec::new();
    // Cells and failing cells by key: the channel and delay; then also split by on time or late and by the kind
    // of failure (server breach, client drawn otherwise).
    let mut by: Vec<(String, usize, usize)> = Vec::new();
    let mut tally = |key: String, bad: bool| {
        let row = match by.iter().position(|r| r.0 == key) {
            Some(i) => i,
            None => {
                by.push((key, 0, 0));
                by.len() - 1
            }
        };
        by[row].1 += 1;
        by[row].2 += usize::from(bad);
    };
    let threads = std::env::var("HEROTHREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
    for (cell, o) in cells.iter().zip(play_all(cells, tuning, m, threads)) {
        let record = if cell.record { "on" } else { "off" };
        let key = format!("{}; delay {} record {record}", cell.channel.name(), cell.delay);
        let timing = if cell.bursts.is_empty() { "on time" } else { "late" };
        let (server, client) = (!o.breaches.is_empty(), !o.disagreements.is_empty());
        tally(key.clone(), server || client);
        tally(format!("{key} | {timing} | server breach"), server);
        tally(format!("{key} | {timing} | drawn otherwise"), client);
        for ((drawn, shown), n) in stretches(&o.disagreements) {
            let name = |s: u16| m.state_name(crate::combat::combo::StateId(s)).to_string();
            let what = format!("record {record} | {timing} | drawn {} where the server has {}", name(drawn), name(shown));
            match misdrawn.iter_mut().find(|r| r.0 == what) {
                Some(r) => (r.1, r.2, r.3) = (r.1 + 1, r.2 + n, r.3.max(n)),
                None => misdrawn.push((what, 1, n, n)),
            }
        }
        for breach in &o.breaches {
            let what = format!("record {record} | {timing} | {}", breach.split(':').next().unwrap_or(""));
            match broken.iter_mut().find(|r| r.0 == what) {
                Some(r) => r.1 += 1,
                None => broken.push((what, 1)),
            }
        }
        if server || client {
            failing.push(format!(
                "{} | bursts {:?} | {key} | drawn otherwise on {} ticks, first {:?} | {:?}",
                cell.name, cell.bursts, o.disagreements.len(), o.disagreements.first(), o.breaches.first()
            ));
        }
    }
    for (key, n, bad) in &by {
        println!("GUARDTABLE {key}: {bad} of {n} cells fail");
    }
    for (what, stretches, ticks, longest) in &misdrawn {
        println!("GUARDMISDRAW {what}: {stretches} stretches, {ticks} ticks, mean {:.1}, longest {longest}", *ticks as f64 / *stretches as f64);
    }
    for (what, n) in &broken {
        println!("GUARDBREACH {what}: {n}");
    }
    // A sample of each kind: cells with the record first, then on-time cells.
    let (with, without): (Vec<&String>, Vec<&String>) = failing.iter().partition(|f| f.contains("record on"));
    for line in with.iter().take(150) {
        println!("GUARDFAIL {line}");
    }
    let (on_time, late): (Vec<&String>, Vec<&String>) = without.into_iter().partition(|f| f.contains("bursts []"));
    for line in on_time.iter().take(150).chain(late.iter().take(150)) {
        println!("GUARDFAIL {line}");
    }
    failing
}

/// The suite's two channels: the own datagram lost one in four, and both lost with jitter.
const SUITE: [Channel; 2] = [CHANNELS[3], CHANNELS[5]];

/// The cells the suite plays on every run: both settings, every script, a delay of 4 ticks, two lossy channels,
/// his own combo record in every own datagram that arrives, on time and with a 2- and 5-tick late burst at every edge.
#[test]
fn the_guard_keeps_its_table_on_the_server_and_in_a_prediction_with_his_own_combo_record() {
    let failing = run(&cells(&[4], &SUITE, &[30], &[2, 5], &[true]), &machine());
    assert!(failing.is_empty(), "{} cells fail:\n{}", failing.len(), failing.join("\n"));
}

/// The record is what settles a late input: without it (an older server), the prediction draws some of the same
/// cells otherwise than the server for a while, as clients before the record did; with it, none.
#[test]
fn his_own_combo_record_settles_late_inputs_the_shared_display_cannot() {
    let channels = [Channel { lag: PUBLISH, ..Channel::CLEAN }];
    let failing = run(&cells(&[4], &channels, &[30], &[5], &[false, true]), &machine());
    let (with, without): (Vec<&String>, Vec<&String>) = failing.iter().partition(|f| f.contains("record on"));
    assert!(without.iter().any(|f| f.contains("drawn otherwise on") && !f.contains("drawn otherwise on 0 ")), "a late input misdrawn without the record");
    assert!(with.is_empty(), "{} cells fail with the record:\n{}", with.len(), with.into_iter().cloned().collect::<Vec<_>>().join("\n"));
}

/// The whole table (a measurement, minutes in release): both delays, every channel, the three phases of the 20 Hz
/// publications, bursts of 1, 2, 3, 5 and 6 ticks at every edge, with and without his own combo record. With the
/// record no cell fails; without it (an older server) cells with late inputs do, which it counts.
#[test]
#[ignore = "the whole table, a measurement: --ignored --nocapture"]
fn the_whole_guard_table() {
    let failing = run(&cells(&[4, 7], &CHANNELS, &[30, 31, 32], &[1, 2, 3, 5, 6], &[true, false]), &machine());
    let with: Vec<&String> = failing.iter().filter(|f| f.contains("record on")).collect();
    assert!(with.is_empty(), "{} cells fail with the record", with.len());
}

/// The attack table's scripts take the server through every state of its machine: a swing, both chains, the jump
/// attack's fall and its landing.
#[test]
fn the_attack_table_reaches_every_state_of_its_machine() {
    let m = attack_machine();
    let mut seen = std::collections::BTreeSet::new();
    for cell in attack_cells(&[4], &[Channel::CLEAN], &[30], &[], &[true]) {
        let inputs = server_inputs(&cell, &controls(&cell));
        seen.extend(authority(&tuning(), &m, &inputs, cell.energy, cell.jumps).iter().map(|t| t.pose.state));
    }
    let names: Vec<&str> = seen.iter().map(|&s| m.state_name(crate::combat::combo::StateId(s))).collect();
    assert_eq!(names, ["IDLE", "ATTACK1", "ATTACK2", "ATTACK3", "JUMPATTACK_FALL", "JUMPATTACK_LAND"]);
}

/// Swings, both chains, the carry-over past a swing's end and the jump attack, played the same way: with his own
/// combo record every predicted tick outside a late input's window draws the server's state.
#[test]
fn swings_and_the_jump_attack_are_drawn_as_the_server_has_them_with_his_own_combo_record() {
    let failing = run(&attack_cells(&[4], &SUITE, &[30], &[2, 5], &[true]), &attack_machine());
    assert!(failing.is_empty(), "{} cells fail:\n{}", failing.len(), failing.join("\n"));
}

/// A third press made a tick or two before the second swing's chain window opens, which the server takes late, inside
/// the window: on time the swing lets it go by, taken late it waits in the window and the server goes on to the third
/// swing at the second's end, 20 ticks later. Until then the server's state and clock are his prediction's; the
/// record's waiting press (the tick the server took it) is what tells him, at the first correction after it.
#[test]
fn a_late_press_waiting_in_a_chain_window_is_drawn_as_the_server_takes_it() {
    let cells: Vec<Cell> = attack_cells(&[4, 7], &CHANNELS, &[30, 31, 32], &[1, 2, 3, 5, 6], &[true])
        .into_iter().filter(|c| c.name == "swing, again 17, again 31").collect();
    let failing = run(&cells, &attack_machine());
    assert!(failing.is_empty(), "{} cells fail:\n{}", failing.len(), failing.join("\n"));
}

/// A combo whose first swing's chain window reaches past its end, as every stock 2005 combo's does: ATTACK1 lasts 15
/// combo frames and goes on to ATTACK2 on a Fire press between its 8th and 20th, so a press in the 5 frames after it
/// ended carries over from the IDLE it ended in.
fn carry_over_machine() -> ComboMachine {
    ComboMachine::from_json_value(
        &crate::test_json(r#"{
            "nameHash": "5d1e7a22",
            "states": [
                {"name": "IDLE", "children": [
                    {"key": "Duration", "values": [0.0]},
                    {"key": "Transition", "values": ["ATTACK1"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": ["Fire", "Press"]}]}
                    ]}
                ]},
                {"name": "ATTACK1", "children": [
                    {"key": "Animation", "values": ["swing1"]},
                    {"key": "Duration", "values": [15.0, "Frames"]},
                    {"key": "Transition", "values": ["ATTACK2"], "children": [
                        {"key": "If", "children": [
                            {"key": "TimeStart", "values": [8.0, "Frames"]},
                            {"key": "TimeEnd", "values": [20.0, "Frames"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]},
                {"name": "ATTACK2", "children": [
                    {"key": "Animation", "values": ["swing2"]},
                    {"key": "Duration", "values": [15.0, "Frames"]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]}
            ]
        }"#),
        &WeaponMeleeSpec::default(),
        COMBO_ANIM_FPS,
        |_| Some(0.5),
    )
    .unwrap()
}

/// A swing whose chain window closes on its own last tick: ATTACK1 lasts 18 combo frames and goes on to ATTACK2 on a
/// Fire press between its 4th and 18th, so a press on that last tick chains only if the clock says the swing has not
/// ended yet, to the last bit.
fn last_tick_machine() -> ComboMachine {
    ComboMachine::from_json_value(
        &crate::test_json(r#"{
            "nameHash": "5d1e7a24",
            "states": [
                {"name": "IDLE", "children": [
                    {"key": "Duration", "values": [0.0]},
                    {"key": "Transition", "values": ["ATTACK1"], "children": [
                        {"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": ["Fire", "Press"]}]}
                    ]}
                ]},
                {"name": "ATTACK1", "children": [
                    {"key": "Animation", "values": ["swing1"]},
                    {"key": "Duration", "values": [18.0, "Frames"]},
                    {"key": "Transition", "values": ["ATTACK2"], "children": [
                        {"key": "If", "children": [
                            {"key": "TimeStart", "values": [4.0, "Frames"]},
                            {"key": "TimeEnd", "values": [18.0, "Frames"]},
                            {"key": "Button", "values": ["Fire", "Press"]}
                        ]}
                    ]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]},
                {"name": "ATTACK2", "children": [
                    {"key": "Animation", "values": ["swing2"]},
                    {"key": "Duration", "values": [18.0, "Frames"]},
                    {"key": "Transition", "values": ["IDLE"]}
                ]}
            ]
        }"#),
        &WeaponMeleeSpec::default(),
        COMBO_ANIM_FPS,
        |_| Some(0.6),
    )
    .unwrap()
}

/// The cells earlier reviews found drawn otherwise, each with its own losses: a late first swing and an on-time
/// second one with the own datagrams of ticks 33 and 36 lost (the second press must chain) and with that of 33 lost;
/// the carry-over press after a swing that began late, every own datagram from 33 to 63 lost; the stock guard's second
/// press after a late first one, the same losses; the merged presses of the table's own cells ("swing, again 3" late
/// on 30 to 33 and 32 to 35; the toggle "tap, again 5, run at 10, up 18" late on 30 to 35, 30 to 36 and 31 to 36) on a
/// clean way; the third swing pressed in the carry-over past a second swing that began 5 ticks late, every own
/// datagram from 51 to 87 lost; a chain press on a swing's last tick after the swing began 6 ticks late; and, with the
/// hold setting, the block held from the tick after his spawn for 70 ticks, his first own datagram lost or not (the
/// first he takes in his life holds a level his prediction must hold too).
#[test]
fn the_reviews_cells_are_drawn_as_the_server_has_them() {
    use ComboButton::Fire;
    let cell = |name: &str, hold: bool, script: Vec<(usize, Ev)>, bursts: Vec<(usize, usize)>, own: Loss, jumps: bool| Cell {
        name: name.into(), hold, script, energy: 50., bursts, delay: 4, channel: Channel { own, ..Channel::CLEAN }, record: true, jumps, run: RUN,
    };
    let (attack, guard, carry, last) = (attack_machine(), machine(), carry_over_machine(), last_tick_machine());
    let mut cases = vec![
        (&attack, cell("chain, 33 and 36 lost", true, vec![(30, Ev::Tap(Fire)), (38, Ev::Tap(Fire))], vec![(30, 36)], Loss::Between(33, 36), true)),
        (&attack, cell("chain, 33 lost", true, vec![(30, Ev::Tap(Fire)), (36, Ev::Tap(Fire))], vec![(30, 36)], Loss::Between(33, 33), true)),
        (&carry, cell("carry-over, 33 to 63 lost", true, vec![(30, Ev::Tap(Fire)), (70, Ev::Tap(Fire))], vec![(30, 36)], Loss::Between(33, 63), false)),
        (&guard, cell("toggle second press, 33 to 63 lost", false, vec![(30, Ev::Down), (31, Ev::Up), (64, Ev::Down), (65, Ev::Up)], vec![(30, 36)], Loss::Between(33, 63), false)),
        (&attack, cell("third swing in the carry-over, 51 to 87 lost", true, vec![(30, Ev::Tap(Fire)), (47, Ev::Tap(Fire)), (94, Ev::Tap(Fire))], vec![(47, 52)],
            Loss::Between(51, 87), true)),
        (&last, cell("chain on the last tick", true, vec![(32, Ev::Tap(Fire)), (74, Ev::Tap(Fire))], vec![(32, 38)], Loss::No, false)),
        (&guard, cell("block held from the tick after his spawn, the first own datagram lost", true, vec![(1, Ev::Down), (71, Ev::Up)], vec![],
            Loss::Between(0, 0), false)),
        (&guard, cell("block held from the tick after his spawn", true, vec![(1, Ev::Down), (71, Ev::Up)], vec![], Loss::No, false)),
    ];
    for (start, burst) in [(30, (30, 33)), (32, (32, 35))] {
        cases.push((&attack, cell("swing, again 3", false, vec![(start, Ev::Tap(Fire)), (start + 3, Ev::Tap(Fire))], vec![burst], Loss::No, true)));
    }
    for burst in [(30, 35), (30, 36), (31, 36)] {
        let script = vec![(30, Ev::Down), (31, Ev::Up), (35, Ev::Down), (40, Ev::Run(4)), (48, Ev::Up)];
        cases.push((&guard, cell("toggle tap, again 5, run at 10, up 18", false, script, vec![burst], Loss::No, false)));
    }
    for (m, cell) in cases {
        for delay in [4, 7] {
            let o = play(&Cell { delay, ..cell.clone() }, tuning(), m);
            assert!(o.disagreements.is_empty() && o.breaches.is_empty(), "{} bursts {:?} delay {delay}: drawn otherwise {:?}, breaches {:?}",
                cell.name, cell.bursts, o.disagreements, o.breaches);
        }
    }
}

/// The whole swing and jump attack table, as `the_whole_guard_table` plays the guard's.
#[test]
#[ignore = "the whole table, a measurement: --ignored --nocapture"]
fn the_whole_attack_table() {
    let failing = run(&attack_cells(&[4, 7], &CHANNELS, &[30, 31, 32], &[1, 2, 3, 5, 6], &[true, false]), &attack_machine());
    let with: Vec<&String> = failing.iter().filter(|f| f.contains("record on")).collect();
    assert!(with.is_empty(), "{} cells fail with the record", with.len());
}

/// One cell's prediction, frame by frame: GUARDTRACE names the script as the table prints it (with its setting for
/// the guard's), GUARDMACHINE `attack` or `guard`, GUARDBURST the late burst (`61,63`, or none), GUARDCHANNEL the
/// channel's place in `CHANNELS`, GUARDDELAY the delay, GUARDPHASE the script's first tick and GUARDRECORD `off` to
/// play it without the record.
#[test]
#[ignore = "a reading aid: GUARDTRACE='swing, again 30' GUARDMACHINE=attack GUARDCHANNEL=5 --ignored --nocapture"]
fn one_traced_cell() {
    let var = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let want = var("GUARDTRACE", "swing, again 30");
    let attack = var("GUARDMACHINE", "attack") == "attack";
    let channel = CHANNELS[var("GUARDCHANNEL", "0").parse::<usize>().unwrap()];
    let delay = var("GUARDDELAY", "4").parse::<usize>().unwrap();
    let burst: Vec<usize> = var("GUARDBURST", "").split(',').filter_map(|v| v.trim().parse().ok()).collect();
    let bursts: Vec<(usize, usize)> = burst.iter().step_by(2).zip(burst.iter().skip(1).step_by(2)).map(|(&from, &to)| (from, to)).collect();
    let record = var("GUARDRECORD", "on") != "off";
    let phase = var("GUARDPHASE", "30").parse::<usize>().unwrap();
    let (m, all) = if attack {
        (attack_machine(), attack_cells(&[delay], &[channel], &[phase], &[1, 2, 3, 5, 6], &[record]))
    } else {
        (machine(), cells(&[delay], &[channel], &[phase], &[1, 2, 3, 5, 6], &[record]))
    };
    let cell = all.into_iter().find(|c| c.name == want && c.bursts == bursts).expect("a cell of that name and burst");
    println!("{:?}", play_traced(&cell, tuning(), &m, true));
}

/// One cell's server, tick by tick (state, guard, energy, sprinting, the block level and press): for reading a
/// failing cell. GUARDCELL names the script (as the table prints it, after the setting).
#[test]
#[ignore = "a reading aid: GUARDCELL='hold tap, again 5, run at 10, up 18' --ignored --nocapture"]
fn one_guard_cell() {
    let want = std::env::var("GUARDCELL").unwrap_or_else(|_| "hold tap, again 5, run at 10, up 18".into());
    let m = machine();
    let cell = cells(&[4], &[Channel::CLEAN], &[30], &[], &[true]).into_iter().find(|c| c.name == want).expect("a cell of that name");
    let client = controls(&cell);
    let inputs = server_inputs(&cell, &client);
    let history = authority(&tuning(), &m, &inputs, cell.energy, cell.jumps);
    for (x, t) in history.iter().enumerate().skip(28).take(60) {
        let c = &inputs[x];
        println!("GUARDCELL {x} {} energy {:.1} sprinting {} block {} pressed {} melee {:#x} sprint {}", m.state_name(crate::combat::combo::StateId(t.pose.state)),
            t.energy, t.sprinting, c.block, c.block_pressed, c.melee_held, c.sprint);
    }
    println!("{:?}", breaches(&cell, &m, &inputs, &history));
}

/// The 13 prepared 2005 combos by side and unit: every hero's, and the Gamorrean guard's and the Wampa's.
const HEROES: [(&str, &str); 13] = [
    ("all", "all_hero_luke_jedi"),
    ("cis", "cis_hero_grievous"),
    ("cis", "cis_hero_darthmaul"),
    ("cis", "cis_hero_countdooku"),
    ("gam", "gam_inf_gamorreanguard"),
    ("imp", "imp_hero_darthvader"),
    ("imp", "imp_hero_emperor"),
    ("rep", "rep_hero_yoda"),
    ("rep", "rep_hero_macewindu"),
    ("rep", "rep_hero_obiwan"),
    ("rep", "rep_hero_aalya"),
    ("rep", "rep_hero_kiyadimundi"),
    ("snw", "snw_inf_wampa"),
];

/// A prepared unit's tuning and combo machine, from the prepared game content `BFE_SWBF2_PREPARED` names.
fn prepared(side: &str, unit: &str) -> (Tuning, ComboMachine) {
    let root = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED: prepared 2005 content"));
    let text = std::fs::read_to_string(root.join(format!("sides/{side}/units.json"))).unwrap();
    let units = bfe_content::json::parse(&text).unwrap();
    let record = units.get("units").and_then(|u| u.get(unit)).unwrap_or_else(|| panic!("{side}/{unit} prepared"));
    let model = crate::units::infantry::turn_model(record, side, |rel| std::fs::read(root.join(rel)).ok(), 25, 1.0, 1.0, 6.0).unwrap();
    (model.tuning, model.machine.unwrap_or_else(|| panic!("{unit} has a combo")))
}

/// A button a player presses in a pair: a Fire press, Fire held, the block button (held 12 ticks with the hold
/// setting, a tap with the toggle), Reload, Crouch, Jump, or the combo's Sprint button held.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pressed {
    Fire,
    FireHeld,
    Block,
    Reload,
    Crouch,
    Jump,
    Sprint,
}

const PRESSED: [Pressed; 7] = [Pressed::Fire, Pressed::FireHeld, Pressed::Block, Pressed::Reload, Pressed::Crouch, Pressed::Jump, Pressed::Sprint];

impl Pressed {
    fn edges(self, t: usize, hold: bool) -> Vec<(usize, Ev)> {
        use ComboButton::{Crouch, Fire, Jump, Reload, Sprint};
        match self {
            Pressed::Fire => vec![(t, Ev::Tap(Fire))],
            Pressed::FireHeld => vec![(t, Ev::Keep(Fire, 24))],
            Pressed::Block => vec![(t, Ev::Down), (t + if hold { 12 } else { 1 }, Ev::Up)],
            Pressed::Reload => vec![(t, Ev::Tap(Reload))],
            Pressed::Crouch => vec![(t, Ev::Tap(Crouch))],
            Pressed::Jump => vec![(t, Ev::Tap(Jump))],
            Pressed::Sprint => vec![(t, Ev::Keep(Sprint, 20))],
        }
    }
}

/// How long a hero cell plays.
const HERO_RUN: usize = 230;

/// A hero script: its name, the block setting, its edges, the combo's first input's tick and the pair's.
type HeroScript = (String, bool, Vec<(usize, Ev)>, usize, usize);

/// Where in a combo a pair comes: its name, the edges before it, the ticks the pair is pressed on.
type Context = (&'static str, Vec<(usize, Ev)>, Vec<usize>);

/// The clean channels: nothing lost, nothing out of order (the display a publication behind the own datagram is
/// neither); the others lose or reorder.
fn clean(channel: Channel) -> bool {
    channel.own == Loss::No && channel.display == Loss::No && !channel.jitter
}

/// Every cell of a hero's table: each pair of buttons a player can press together (two Fire presses, and every
/// pair of the seven above but a Fire press with Fire held), on the same tick, one after the other and the other way
/// round a tick apart, standing, at four points of a first swing, three of a second, twice while guarding, twice in
/// the air and once running; on time, with the pair taken 2 or 5 ticks late, and with the combo's first input taken 3
/// ticks late; the hold setting everywhere, the toggle as well where the block button is pressed; every channel, both
/// delays, with the record as `record` says.
fn hero_cells(channels: &[Channel], delays: &[usize], record: bool) -> Vec<Cell> {
    use ComboButton::{Fire, Jump};
    // Each script: its name, the setting, its edges, the combo's first input's tick and the pair's.
    let mut scripts: Vec<HeroScript> = Vec::new();
    for hold in [true, false] {
        let setting = if hold { "hold" } else { "toggle" };
        let guard = if hold { vec![(30, Ev::Down), (80, Ev::Up)] } else { vec![(30, Ev::Down), (31, Ev::Up)] };
        let contexts: [Context; 6] = [
            ("standing", vec![], vec![30]),
            ("in a swing", vec![(30, Ev::Tap(Fire))], vec![36, 42, 48, 54]),
            ("in a second swing", vec![(30, Ev::Tap(Fire)), (47, Ev::Tap(Fire))], vec![53, 57, 63]),
            ("guarding", guard, vec![45, 75]),
            ("in the air", vec![(30, Ev::Tap(Jump))], vec![36, 44]),
            ("running", vec![(20, Ev::Run(30))], vec![35]),
        ];
        for (context, before, ticks) in &contexts {
            for &t in ticks {
                let mut pairs = vec![(Pressed::Fire, Pressed::Fire, "a tick apart", t + 1)];
                for (i, &a) in PRESSED.iter().enumerate() {
                    for &b in &PRESSED[i + 1..] {
                        if (a, b) != (Pressed::Fire, Pressed::FireHeld) {
                            pairs.extend([(a, b, "together", t), (a, b, "a tick apart", t + 1), (b, a, "a tick apart", t + 1)]);
                        }
                    }
                }
                for (a, b, when, second) in pairs {
                    if !hold && a != Pressed::Block && b != Pressed::Block && *context != "guarding" {
                        continue;
                    }
                    let mut script = before.clone();
                    script.extend(a.edges(t, hold));
                    script.extend(b.edges(second, hold));
                    scripts.push((format!("{setting} {context}, {a:?} then {b:?} {when} at {t}"), hold, script, before.first().map_or(t, |e| e.0), t));
                }
            }
        }
    }
    let mut out = Vec::new();
    for (name, hold, script, first, t) in scripts {
        let mut bursts = vec![Vec::new(), vec![(t, t + 2)], vec![(t, t + 5)]];
        if first != t {
            bursts.push(vec![(first, first + 3)]);
        }
        for b in bursts {
            for &delay in delays {
                for &channel in channels {
                    out.push(Cell { name: name.clone(), hold, script: script.clone(), energy: 100., bursts: b.clone(), delay, channel, record, jumps: true, run: HERO_RUN });
                }
            }
        }
    }
    out
}

/// Plays `cells` on `threads` threads: each cell's outcome, in the cells' order.
/// Cells with the same server script, setting, energy and late bursts share one authority run.
fn play_all(cells: &[Cell], tuning: Tuning, m: &ComboMachine, threads: usize) -> Vec<Outcome> {
    if cells.is_empty() {
        return Vec::new();
    }
    let mut index_by_key: std::collections::BTreeMap<AuthorityKey, usize> = std::collections::BTreeMap::new();
    let mut unique_cells: Vec<&Cell> = Vec::new();
    let mut cell_auth: Vec<usize> = Vec::with_capacity(cells.len());
    for cell in cells {
        let key = authority_key(cell);
        let idx = match index_by_key.get(&key) {
            Some(&i) => i,
            None => {
                let i = unique_cells.len();
                index_by_key.insert(key, i);
                unique_cells.push(cell);
                i
            }
        };
        cell_auth.push(idx);
    }
    let nthreads = threads.max(1);
    let auth_chunk = unique_cells.len().div_ceil(nthreads).max(1);
    let auths: Vec<AuthorityRun> = std::thread::scope(|scope| {
        let parts: Vec<_> = unique_cells
            .chunks(auth_chunk)
            .map(|part| {
                scope.spawn(move || {
                    let (world, mut collision) = floor();
                    let mut own = crate::wire::store_own::Capture::new(&crate::combat::defs::WeaponDefs::default());
                    part.iter()
                        .map(|cell| build_authority(cell, world, &mut collision, &mut own, &tuning, m))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        parts.into_iter().flat_map(|part| part.join().unwrap()).collect()
    });
    let max_run = cells.iter().map(|c| c.run).max().unwrap_or(RUN);
    // Cells with the same authority run, delay, channel and length share one wire delivery pass.
    let mut way_by_key: std::collections::BTreeMap<(usize, usize, Channel, usize), usize> = std::collections::BTreeMap::new();
    let mut unique_ways: Vec<(&Cell, usize)> = Vec::new();
    let mut cell_way: Vec<usize> = Vec::with_capacity(cells.len());
    for (cell, &aid) in cells.iter().zip(&cell_auth) {
        let key = (aid, cell.delay, cell.channel, cell.run);
        let idx = match way_by_key.get(&key) {
            Some(&i) => i,
            None => {
                let i = unique_ways.len();
                way_by_key.insert(key, i);
                unique_ways.push((cell, aid));
                i
            }
        };
        cell_way.push(idx);
    }
    let way_chunk = unique_ways.len().div_ceil(nthreads).max(1);
    let ways: Vec<WayRun> = std::thread::scope(|scope| {
        let auths = &auths;
        let parts: Vec<_> = unique_ways
            .chunks(way_chunk)
            .map(|part| {
                scope.spawn(move || {
                    let mut way = RecordWay::new(max_run, PUBLISH);
                    part.iter().map(|&(cell, aid)| build_way(cell, &auths[aid].history, &mut way)).collect::<Vec<_>>()
                })
            })
            .collect();
        parts.into_iter().flat_map(|part| part.join().unwrap()).collect()
    });
    let chunk = cells.len().div_ceil(nthreads).max(1);
    std::thread::scope(|scope| {
        let auths = &auths;
        let ways = &ways;
        let parts: Vec<_> = cells
            .chunks(chunk)
            .zip(cell_auth.chunks(chunk))
            .zip(cell_way.chunks(chunk))
            .map(|((part, auth_ids), way_ids)| {
                scope.spawn(move || {
                    let (world, mut collision) = floor();
                    let mut pred = ClientPrediction::default();
                    pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
                    pred.configure_swbf2(tuning).unwrap();
                    pred.configure_swbf2_melee(Some(m.clone()));
                    let mut scratch = FrameScratch::default();
                    let mut pending = Vec::new();
                    part.iter()
                        .zip(auth_ids)
                        .zip(way_ids)
                        .map(|((c, &aid), &wid)| play_with(c, &auths[aid], &ways[wid], tuning, m, world, &mut collision, &mut pred, &mut scratch, &mut pending, false))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        parts.into_iter().flat_map(|part| part.join().unwrap()).collect()
    })
}

/// Whether a prepared combo's cell fails: a tick drawn otherwise than the server outside a late input's window, or
/// the record lost or changed on its way. The guard table's own rules (I1 to I5) are the stock guard's alone; a
/// prepared combo raises and ends its guard by its own transitions.
fn hero_fails(o: &Outcome) -> bool {
    !o.disagreements.is_empty() || o.breaches.iter().any(|b| b.starts_with("record:"))
}

/// A cell's key, the same in every build: the hero, the script, the late bursts, the channel's place in `CHANNELS`
/// and the delay.
fn cell_key(unit: &str, cell: &Cell) -> String {
    let channel = CHANNELS.iter().position(|&c| c == cell.channel).unwrap_or(99);
    format!("{unit} | {} | bursts {:?} | channel {channel} | delay {}", cell.name, cell.bursts, cell.delay)
}

/// Every prepared 2005 combo's table (a measurement, minutes on many threads): per hero, the cells, those failing on
/// the clean channels and on the others ([`hero_fails`]), and every cell's counts as a line of `HEROCELLS` (a file)
/// for comparing builds cell by cell: its key, the ticks drawn otherwise, those outside the window the correction
/// alone closes, those outside the cell's window, and the record's faults on its way.
/// HERORECORD `off` plays it without the record, HEROTHREADS sets the threads, HEROONLY a unit. With the record no cell
/// fails on a clean channel.
#[test]
#[ignore = "needs BFE_SWBF2_PREPARED; a measurement: --ignored --nocapture"]
fn every_prepared_hero_combo_with_every_pair_of_buttons() {
    use std::io::Write;
    let record = std::env::var("HERORECORD").as_deref() != Ok("off");
    let threads = std::env::var("HEROTHREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(16);
    let only = std::env::var("HEROONLY").ok();
    let mut out = std::env::var("HEROCELLS").ok().map(|path| std::io::BufWriter::new(std::fs::File::create(path).unwrap()));
    let cells = hero_cells(&CHANNELS, &[4, 7], record);
    let mut clean_failing = 0;
    for (side, unit) in HEROES.iter().filter(|(_, unit)| only.as_deref().is_none_or(|o| o == *unit)) {
        let (tuning, m) = prepared(side, unit);
        let outcomes = play_all(&cells, tuning, &m, threads);
        let (mut on_clean, mut failing_clean, mut on_rest, mut failing_rest) = (0, 0, 0, 0);
        for (cell, o) in cells.iter().zip(&outcomes) {
            let failing = hero_fails(o);
            if clean(cell.channel) {
                (on_clean, failing_clean) = (on_clean + 1, failing_clean + usize::from(failing));
            } else {
                (on_rest, failing_rest) = (on_rest + 1, failing_rest + usize::from(failing));
            }
            if let Some(out) = out.as_mut() {
                let faults = o.breaches.iter().filter(|b| b.starts_with("record:")).count();
                writeln!(out, "{}\t{}\t{}\t{}\t{faults}", cell_key(unit, cell), o.wrong, o.strict, o.disagreements.len()).unwrap();
            }
            if failing && clean(cell.channel) && failing_clean <= 5 {
                println!("HEROFAIL {} | drawn otherwise {:?} | {:?}", cell_key(unit, cell), o.disagreements.first(), o.breaches.first());
            }
        }
        println!("HEROTABLE {side}/{unit} record {}: clean {failing_clean} of {on_clean} fail, lossy or reordered {failing_rest} of {on_rest} fail",
            if record { "on" } else { "off" });
        clean_failing += failing_clean;
    }
    assert!(!record || clean_failing == 0, "{clean_failing} cells fail on a clean channel with the record");
}

/// One prepared combo's cell, frame by frame: HEROONLY names the unit, HEROTRACE the script as the table names it,
/// HEROBURST the late burst (`54,59`, or none), HEROCHANNEL the channel's place in `CHANNELS`, HERODELAY the delay
/// and HERORECORD `off` to play it without the record.
#[test]
#[ignore = "a reading aid: needs BFE_SWBF2_PREPARED; HEROONLY=cis_hero_darthmaul HEROTRACE='hold standing, Fire then Fire a tick apart at 30' --ignored --nocapture"]
fn one_hero_cell() {
    let var = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let unit = var("HEROONLY", "cis_hero_darthmaul");
    let want = var("HEROTRACE", "hold standing, Fire then Fire a tick apart at 30");
    let burst: Vec<usize> = var("HEROBURST", "").split(',').filter_map(|v| v.trim().parse().ok()).collect();
    let bursts: Vec<(usize, usize)> = burst.iter().step_by(2).zip(burst.iter().skip(1).step_by(2)).map(|(&from, &to)| (from, to)).collect();
    let channel = CHANNELS[var("HEROCHANNEL", "0").parse::<usize>().unwrap()];
    let delay = var("HERODELAY", "4").parse::<usize>().unwrap();
    let (side, _) = HEROES.iter().find(|(_, u)| *u == unit).expect("a prepared unit");
    let (tuning, m) = prepared(side, &unit);
    let cell = hero_cells(&[channel], &[delay], var("HERORECORD", "on") != "off").into_iter()
        .find(|c| c.name == want && c.bursts == bursts).expect("a cell of that name and burst");
    let names: Vec<String> = (0..m.states.len()).map(|s| format!("{s} {}", m.state_name(crate::combat::combo::StateId(s as u16)))).collect();
    println!("{names:?}");
    println!("{:?}", play_traced(&cell, tuning, &m, true));
}

/// The scripts the last review played on the prepared combos, each on a clean channel at both delays, with the
/// record: Darth Maul's three swings with Fire then held for his held attack (held from 70 to 100 for 18 to 30 ticks,
/// taken 2 to 6 ticks late); his third swing into its landing, a Reload taken 6 ticks late on one of the three ticks
/// before the landing, then Fire held 2 to 8 ticks after it; and on every prepared combo: a third Fire press with a
/// Reload on the same tick, and with a Reload 6 ticks later, both taken late together (57 to 63); and a jump with Fire
/// pressed in the air, the jump taken 3 ticks late (the Wampa's held-in-the-air attack).
#[test]
#[ignore = "needs BFE_SWBF2_PREPARED: --ignored --nocapture"]
fn the_reviews_scripts_on_the_prepared_combos() {
    use ComboButton::{Fire, Jump, Reload};
    let cell = |name: String, script: Vec<(usize, Ev)>, bursts: Vec<(usize, usize)>| Cell {
        name, hold: true, script, energy: 100., bursts, delay: 4, channel: Channel::CLEAN, record: true, jumps: true, run: 260,
    };
    let chain = vec![(30, Ev::Tap(Fire)), (46, Ev::Tap(Fire)), (66, Ev::Tap(Fire))];
    let mut maul = Vec::new();
    for start in (70..=100).step_by(5) {
        for held in [18, 19, 20, 21, 22, 23, 25, 30] {
            for late in 2..=6 {
                let mut script = chain.clone();
                script.push((start, Ev::Keep(Fire, held)));
                maul.push(cell(format!("held Fire at {start} for {held}, {late} late"), script, vec![(start, start + late)]));
            }
        }
    }
    let (tuning, m) = prepared("cis", "cis_hero_darthmaul");
    let probe = cell("probe".into(), chain.clone(), vec![]);
    let landing = authority(&tuning, &m, &server_inputs(&probe, &controls(&probe)), 100., true).iter().position(|t| m.state_name(crate::combat::combo::StateId(t.pose.state)) == "ATTACK3_LAND").expect("his third swing lands");
    for reload in landing - 3..landing {
        for after in [2, 5, 8] {
            let mut script = chain.clone();
            script.extend([(reload, Ev::Tap(Reload)), (landing + after, Ev::Keep(Fire, 25))]);
            maul.push(cell(format!("Reload at {reload}, Fire held at {}", landing + after), script, vec![(reload, reload + 6)]));
        }
    }
    let mut failing = Vec::new();
    let mut check = |unit: &str, cells: &[Cell], tuning: Tuning, m: &ComboMachine| {
        for c in cells {
            for delay in [4, 7] {
                let o = play(&Cell { delay, ..c.clone() }, tuning, m);
                if hero_fails(&o) {
                    failing.push(format!("{unit} {} delay {delay}: {:?} {:?}", c.name, o.disagreements, o.breaches));
                }
            }
        }
    };
    check("cis_hero_darthmaul", &maul, tuning, &m);
    for (side, unit) in HEROES {
        let (tuning, m) = prepared(side, unit);
        let third = |reload: usize| {
            let script = vec![(30, Ev::Tap(Fire)), (47, Ev::Tap(Fire)), (57, Ev::Tap(Fire)), (reload, Ev::Tap(Reload))];
            cell(format!("third swing, Reload at {reload}"), script, vec![(57, 63)])
        };
        let air = cell("jump, Fire in the air".into(), vec![(30, Ev::Tap(Jump)), (38, Ev::Tap(Fire)), (70, Ev::Tap(Fire))], vec![(30, 33)]);
        check(unit, &[third(57), third(63), air], tuning, &m);
    }
    assert!(failing.is_empty(), "{} cells drawn otherwise:\n{}", failing.len(), failing.join("\n"));
}
