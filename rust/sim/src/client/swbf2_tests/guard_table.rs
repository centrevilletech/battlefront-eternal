//! The 2005 guard's table, cell by cell: a saber hero's guard on the server and as his own prediction draws it,
//! for every way into and out of the guard, every block edge around its 20-frame minimum, both block settings,
//! inputs the server takes on time or late, every relation of the correction's ticks to the shared display's (the
//! display of the correction's own tick, `Own`, or the 20 Hz display on time, late or lost, `Summary`), with and
//! without his own combo record (kind 38) in his correction's datagram.
//!
//! The property, on every cell: the server keeps the table's invariants (I1 to I5 below), and on every predicted
//! tick the drawn combo state is the server's at that tick, except inside the window a late input opens: from the
//! input's own tick until the first correction that carries the server's state after it reaches the client.
//!
//! With the record the property holds on every cell; on the 20 Hz display alone (an older server), cells with late
//! inputs do not (`the_whole_guard_table` counts them). A second table plays swings, the chain to a second swing and
//! the jump attack the same way (`the_whole_attack_table`).
use super::*;
use crate::client::{ClientPrediction, Swbf2MeleeAuthority};
use crate::combat::combo::{step_soldier_combo_and_move_carrying, ComboButton, ComboMachine, ComboState, WeaponMeleeSpec, COMBO_ANIM_FPS};
use crate::gen::{ClientCommand, ClientFrame, ClientHeld, ClientLook};
use crate::units::infantry::{Controls, LifeButtons};
use crate::wire::melee::MeleePose;
use crate::wire::own_melee::OwnMelee;
use serde_json::json;

const RUN: usize = 170;
/// The guard's minimum: 20 combo frames.
const MIN: usize = 40;

/// The stock 2005 guard (every saber combo): IDLE raises DEFLECT on a block press with 2.5 energy, standing or
/// crouched; DEFLECT loops its block clip, drains 10 energy a second and leaves on a Fire press (ATTACK1), a Crouch,
/// Jump or Sprint press (one-frame passes to IDLE), and to IDLE at empty energy, in the Sprint posture, on a second
/// block press from 20 combo frames on, or on a Reload press.
fn machine() -> ComboMachine {
    let pass = |name: &str| {
        json!({"name": name, "children": [{"key": "MustShowOneFrame"}, {"key": "Transition", "values": ["IDLE"],
            "children": [{"key": "If", "children": [{"key": "Break", "values": [1.0, "Frames"]}]}]}]})
    };
    let on = |target: &str, button: &str, mode: &str| {
        json!({"key": "Transition", "values": [target],
            "children": [{"key": "If", "children": [{"key": "Break"}, {"key": "Button", "values": [button, mode]}]}]})
    };
    ComboMachine::from_json_value(
        &json!({"nameHash": "5d1e7a20", "states": [
            {"name": "IDLE", "children": [
                {"key": "Duration", "values": [0.0]},
                {"key": "Transition", "values": ["DEFLECT"], "children": [{"key": "If", "children": [
                    {"key": "Break"}, {"key": "Posture", "values": ["Stand", "Crouch"]}, {"key": "Energy", "values": [">=", 2.5]},
                    {"key": "Button", "values": ["FireSecondary", "Press"]}]}]},
                {"key": "Transition", "values": ["ATTACK1"], "children": [{"key": "If", "children": [
                    {"key": "Break"}, {"key": "Posture", "values": ["Stand", "Crouch"]}, {"key": "Button", "values": ["Fire", "Press"]}]}]}
            ]},
            {"name": "DEFLECT", "children": [
                {"key": "Animation", "values": ["stand_block_idle"], "children": [{"key": "Loop"}]},
                {"key": "Duration", "values": [0.0]},
                {"key": "EnergyRestoreRate", "values": [-10.0]},
                {"key": "Deflect", "children": [{"key": "DeflectAngle", "values": [-110.0, 110.0]}]},
                on("ATTACK1", "Fire", "Press"),
                on("DEFLECT_CROUCH", "Crouch", "Press"),
                on("DEFLECT_JUMP", "Jump", "Press"),
                on("DEFLECT_SPRINT", "Sprint", "Down"),
                {"key": "Transition", "values": ["IDLE"], "children": [
                    {"key": "If", "children": [{"key": "Break"}, {"key": "Energy", "values": ["<=", 0.0]}]},
                    {"key": "Or", "children": [{"key": "Break"}, {"key": "Posture", "values": ["Sprint"]}]},
                    {"key": "Or", "children": [{"key": "Break", "values": [20.0, "Frames"]}, {"key": "Button", "values": ["FireSecondary", "Press"]}]},
                    {"key": "Or", "children": [{"key": "Break"}, {"key": "Button", "values": ["Reload", "Press"]}]}
                ]}
            ]},
            {"name": "ATTACK1", "children": [{"key": "Animation", "values": ["stand_attack1a"]}, {"key": "Transition", "values": ["IDLE"]}]},
            pass("DEFLECT_CROUCH"), pass("DEFLECT_JUMP"), pass("DEFLECT_SPRINT")
        ]}),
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
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Channel {
    /// The shared display of the correction's own tick.
    Own,
    /// The 20 Hz display, `lag` ticks behind the correction, every fourth one lost when `lossy`.
    Summary { lag: usize, lossy: bool },
}

impl Channel {
    fn summary_tick(self, authority: usize) -> usize {
        match self {
            Channel::Own => authority,
            Channel::Summary { lag, lossy } => {
                let tick = authority.saturating_sub(lag) / 3 * 3;
                if lossy && (tick / 3) % 4 == 3 { tick.saturating_sub(3) } else { tick }
            }
        }
    }
}

/// His controls on each tick of the cell's script.
fn controls(cell: &Cell) -> Vec<Controls> {
    let mut down = false;
    (0..RUN)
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
    let mut last = Controls { hold_to_block: cell.hold, ..Controls::default() };
    (0..RUN)
        .map(|x| {
            let mut c = Controls { hold_to_block: cell.hold, block: last.block, melee_held: last.melee_held, sprint: last.sprint, ..Controls::default() };
            for (t, cc) in client.iter().enumerate().take(x + 1) {
                if applied_at(cell, t) == x {
                    c.block_pressed |= cc.block_pressed;
                    c.melee_pressed |= cc.melee_pressed;
                    (c.block, c.melee_held, c.sprint) = (cc.block, cc.melee_held, cc.sprint);
                }
            }
            last = c;
            c
        })
        .collect()
}

struct Tick {
    soldier: Soldier,
    bytes: Vec<u8>,
    pose: MeleePose,
    energy: f64,
    sprinting: bool,
}

/// The server: the soldier on the floor, his combo stepped tick by tick on `inputs` (a Jump press his jump too
/// when he `jumps`).
fn authority(tuning: &Tuning, m: &ComboMachine, inputs: &[Controls], energy: f64, jumps: bool) -> Vec<Tick> {
    let (world, mut collision) = floor();
    let mut movement = MovementOwner::new();
    movement.select_family(GameFamily::Swbf2).unwrap();
    let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], ..class() };
    let mut state = State::new(tuning);
    state.energy = energy;
    let mut combo = ComboState::new(m);
    let mut buttons = LifeButtons::default();
    let mut out = Vec::with_capacity(RUN);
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
            .with_soldier_scene(&mut collision, mover_id, |mover, scene| {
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
        out.push(Tick { bytes: own_bytes(&soldier, &state), soldier: soldier.clone(), pose, energy: state.energy, sprinting: state.sprint_time.is_some() });
    }
    out
}

/// One frame of his prediction: the correction of tick `authority` with the commands the server had not applied
/// by then (each at its own tick: the replay takes an older one on its first tick), up to tick `to`.
#[allow(clippy::too_many_arguments)]
fn frame(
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
    let mut words = vec![0.; ClientFrame::WORDS + Soldier::WORDS];
    tick.soldier.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
    let correction_at = words.len() as u32;
    for chunk in tick.bytes.chunks(4) {
        let mut padded = [0; 4];
        padded[..chunk.len()].copy_from_slice(chunk);
        words.push(u32::from_le_bytes(padded).into());
    }
    let weapons_at = words.len() as u32;
    words.extend([0., 0., 0., 0., 0.]);
    let looks_at = words.len();
    for _ in pending {
        let at = words.len();
        words.resize(at + ClientLook::WORDS, 0.);
        ClientLook { x: 0.0, y: 0.0 }.put(&mut words[at..], &mut Vec::new());
    }
    let commands_at = words.len() as u32;
    let running = |c: &Controls| if c.sprint { (1u32 << ClientHeld::Forward as u8) | (1u32 << ClientHeld::Sprint as u8) } else { 0 };
    for (n, (t, c)) in pending.iter().enumerate() {
        let at = words.len();
        words.resize(at + ClientCommand::WORDS, 0.);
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
        .put(&mut words[at..], &mut Vec::new());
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
    frame.put(&mut words, &mut Vec::new());
    let controls: Vec<Controls> = pending.iter().map(|p| p.1).collect();
    prediction.set_swbf2_frame_inputs(held, &controls, Some(melee));
    prediction.predict_session(&words, collision).unwrap();
}

/// What a cell did wrong: the predicted ticks drawn otherwise than the server outside every late input's window,
/// and the server's breaches of the table.
#[derive(Debug, Default)]
struct Outcome {
    disagreements: Vec<(usize, u16, u16)>,
    breaches: Vec<String>,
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
    for x in 1..RUN {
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

/// Plays one cell: the server's run, then his prediction frame by frame, the property checked on every tick.
fn play(cell: &Cell, tuning: Tuning, m: &ComboMachine) -> Outcome {
    let client = controls(cell);
    let inputs = server_inputs(cell, &client);
    let history = authority(&tuning, m, &inputs, cell.energy, cell.jumps);
    let mut outcome = Outcome { breaches: breaches(cell, m, &inputs, &history), ..Outcome::default() };
    // The windows of the late inputs: from a burst's first command until the first frame whose correction
    // carries the server's state at or after the burst's end (the record carries the correction's own tick's).
    let known = |a: usize| if cell.record { a } else { cell.channel.summary_tick(a) };
    let info = |end: usize| (end..RUN).find(|&a| known(a) >= end).map_or(RUN, |a| a + cell.delay);
    let windows: Vec<(usize, usize)> = cell.bursts.iter().map(|&(from, to)| (from, info(to))).collect();
    let (world, mut collision) = floor();
    let mut pred = ClientPrediction::default();
    pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
    pred.configure_swbf2(tuning).unwrap();
    pred.configure_swbf2_melee(Some(m.clone()));
    for to in cell.delay + 3..RUN {
        let a = to - cell.delay;
        let pending: Vec<(usize, Controls)> = (0..=to).filter(|&t| applied_at(cell, t) > a).map(|t| (t, client[t])).collect();
        let held = Controls { block: inputs[a].block, melee_held: inputs[a].melee_held, sprint: inputs[a].sprint, hold_to_block: cell.hold, ..Controls::default() };
        let s = cell.channel.summary_tick(a);
        let own = cell.record.then(|| (a as f64, OwnMelee::of(history[a].pose.state, history[a].pose.origin).unwrap()));
        let melee = Swbf2MeleeAuthority { summary_tick: s as f64, melee: Some(history[s].pose), own, choked: false, saber_locked: false };
        frame(&mut pred, &mut collision, world, &history[a], a, to, held, &pending, melee, cell.jumps);
        let drawn = pred.swbf2_melee().unwrap().state;
        let server = history[to].pose.state;
        if drawn != server && !windows.iter().any(|&(from, until)| (from..=until).contains(&to)) {
            outcome.disagreements.push((to, drawn, server));
        }
    }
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
                            out.push(Cell { name: name.clone(), hold, script: script.clone(), energy, bursts: b.clone(), delay, channel, record, jumps });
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
/// its 8th combo frame and otherwise back to IDLE at its end.
fn attack_machine() -> ComboMachine {
    let state = |name: &str, children: serde_json::Value| json!({"name": name, "children": children});
    let to = |target: &str, conditions: serde_json::Value| json!({"key": "Transition", "values": [target], "children": [{"key": "If", "children": conditions}]});
    let fire = json!({"key": "Button", "values": ["Fire", "Press"]});
    ComboMachine::from_json_value(
        &json!({"nameHash": "5d1e7a21", "states": [
            state("IDLE", json!([
                {"key": "Duration", "values": [0.0]},
                to("ATTACK1", json!([{"key": "Break"}, {"key": "Posture", "values": ["Stand", "Crouch"]}, fire])),
                to("JUMPATTACK_FALL", json!([{"key": "Break"}, {"key": "Posture", "values": ["Jump"]}, fire]))
            ])),
            state("ATTACK1", json!([
                {"key": "Animation", "values": ["stand_attack1a"]},
                to("ATTACK2", json!([{"key": "Break", "values": [8.0, "Frames"]}, fire])),
                {"key": "Transition", "values": ["IDLE"]}
            ])),
            state("ATTACK2", json!([{"key": "Animation", "values": ["stand_attack1b"]}, {"key": "Transition", "values": ["IDLE"]}])),
            state("JUMPATTACK_FALL", json!([
                {"key": "Duration", "values": [0.0]},
                {"key": "Posture", "values": ["Jump"]},
                {"key": "Gravity", "values": [2.3]},
                {"key": "GravityVelocityTarget", "values": [-17.5]},
                {"key": "AnimatedMove", "children": []},
                {"key": "InputLock", "values": ["Jump", "Sprint", "Crouch"]},
                to("JUMPATTACK_LAND", json!([{"key": "Break"}, {"key": "Posture", "values": ["Stand"]}]))
            ])),
            state("JUMPATTACK_LAND", json!([
                {"key": "Posture", "values": ["Stand"]},
                {"key": "Duration", "values": [0.35]},
                {"key": "AnimatedMove", "children": []},
                {"key": "InputLock", "values": ["Jump", "Sprint"]},
                {"key": "Transition", "values": ["IDLE"]}
            ]))
        ]}),
        &WeaponMeleeSpec::default(),
        COMBO_ANIM_FPS,
        |name| match name {
            "stand_attack1a" => Some(0.5),
            "stand_attack1b" => Some(0.6),
            _ => None,
        },
    )
    .unwrap()
}

/// Every cell of the swing and jump attack table: one swing, a second press at every frame around the chain's
/// window and the swing's end, a jump attack at several heights, a jump out of a swing, a swing on landing.
fn attack_cells(delays: &[usize], channels: &[Channel], phases: &[usize], late: &[usize], records: &[bool]) -> Vec<Cell> {
    use ComboButton::{Fire, Jump};
    let mut scripts: Vec<Script> = vec![("swing".into(), false, vec![(0, Ev::Tap(Fire))], 50.)];
    for k in [3, 7, 8, 9, 15, 16, 17, 29, 30, 31, 40] {
        scripts.push((format!("swing, again {k}"), false, vec![(0, Ev::Tap(Fire)), (k, Ev::Tap(Fire))], 50.));
    }
    scripts.push(("swing, again 17, again 40".into(), false, vec![(0, Ev::Tap(Fire)), (17, Ev::Tap(Fire)), (40, Ev::Tap(Fire))], 50.));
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
    for cell in cells {
        let o = play(cell, tuning, m);
        let record = if cell.record { "on" } else { "off" };
        let key = format!("{:?} delay {} record {record}", cell.channel, cell.delay);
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
    // A sample of each kind: on-time cells first.
    let (on_time, late): (Vec<&String>, Vec<&String>) = failing.iter().partition(|f| f.contains("bursts []"));
    for line in on_time.iter().take(150).chain(late.iter().take(150)) {
        println!("GUARDFAIL {line}");
    }
    failing
}

const CHANNELS: [Channel; 5] = [
    Channel::Own,
    Channel::Summary { lag: 0, lossy: false },
    Channel::Summary { lag: 2, lossy: false },
    Channel::Summary { lag: 6, lossy: false },
    Channel::Summary { lag: 2, lossy: true },
];

/// The cells the suite plays on every run: both settings, every script, a delay of 4 ticks, the shared display 6
/// ticks behind and 2 behind with every fourth lost, his own combo record in every correction's datagram, on time
/// and with a 2- and 5-tick late burst at every edge.
#[test]
fn the_guard_keeps_its_table_on_the_server_and_in_a_prediction_with_his_own_combo_record() {
    let channels = [Channel::Summary { lag: 6, lossy: false }, Channel::Summary { lag: 2, lossy: true }];
    let failing = run(&cells(&[4], &channels, &[30], &[2, 5], &[true]), &machine());
    assert!(failing.is_empty(), "{} cells fail:\n{}", failing.len(), failing.join("\n"));
}

/// The record is what settles a late input: without it (an older server), the prediction draws some of the same
/// cells otherwise than the server for a while, as clients before the record did; with it, none.
#[test]
fn his_own_combo_record_settles_late_inputs_the_shared_display_cannot() {
    let channels = [Channel::Summary { lag: 2, lossy: false }];
    let without = run(&cells(&[4], &channels, &[30], &[5], &[false]), &machine());
    assert!(without.iter().any(|f| f.contains("drawn otherwise on") && !f.contains("drawn otherwise on 0 ")), "a late input misdrawn without the record");
    let with = run(&cells(&[4], &channels, &[30], &[5], &[true]), &machine());
    assert!(with.is_empty(), "{} cells fail with the record:\n{}", with.len(), with.join("\n"));
}

/// The whole table (a measurement, two minutes in release): both delays, every channel (the display of the
/// correction's own tick; the 20 Hz display 0, 2 and 6 ticks behind, and 2 behind with every fourth lost), the three
/// 20 Hz phases, bursts of 1, 2, 3, 5 and 6 ticks at every edge, with and without his own combo record. With the
/// record no cell fails; without it (an older server) cells with late inputs do on every display channel, which it
/// counts.
#[test]
#[ignore = "the whole table, a measurement: --ignored --nocapture"]
fn the_whole_guard_table() {
    let failing = run(&cells(&[4, 7], &CHANNELS, &[30, 31, 32], &[1, 2, 3, 5, 6], &[true, false]), &machine());
    let with: Vec<&String> = failing.iter().filter(|f| f.contains("record on")).collect();
    assert!(with.is_empty(), "{} cells fail with the record", with.len());
}

/// The attack table's scripts take the server through every state of its machine: a swing, the chain, the jump
/// attack's fall and its landing.
#[test]
fn the_attack_table_reaches_every_state_of_its_machine() {
    let m = attack_machine();
    let mut seen = std::collections::BTreeSet::new();
    for cell in attack_cells(&[4], &[Channel::Own], &[30], &[], &[true]) {
        let inputs = server_inputs(&cell, &controls(&cell));
        seen.extend(authority(&tuning(), &m, &inputs, cell.energy, cell.jumps).iter().map(|t| t.pose.state));
    }
    let names: Vec<&str> = seen.iter().map(|&s| m.state_name(crate::combat::combo::StateId(s))).collect();
    assert_eq!(names, ["IDLE", "ATTACK1", "ATTACK2", "JUMPATTACK_FALL", "JUMPATTACK_LAND"]);
}

/// Swings, the chain to a second swing and the jump attack, played the same way: with his own combo record every
/// predicted tick outside a late input's window draws the server's state.
#[test]
fn swings_and_the_jump_attack_are_drawn_as_the_server_has_them_with_his_own_combo_record() {
    let channels = [Channel::Summary { lag: 6, lossy: false }, Channel::Summary { lag: 2, lossy: true }];
    let failing = run(&attack_cells(&[4], &channels, &[30], &[2, 5], &[true]), &attack_machine());
    assert!(failing.is_empty(), "{} cells fail:\n{}", failing.len(), failing.join("\n"));
}

/// The whole swing and jump attack table, as `the_whole_guard_table` plays the guard's.
#[test]
#[ignore = "the whole table, a measurement: --ignored --nocapture"]
fn the_whole_attack_table() {
    let failing = run(&attack_cells(&[4, 7], &CHANNELS, &[30, 31, 32], &[1, 2, 3, 5, 6], &[true, false]), &attack_machine());
    let with: Vec<&String> = failing.iter().filter(|f| f.contains("record on")).collect();
    assert!(with.is_empty(), "{} cells fail with the record", with.len());
}

/// One cell's server, tick by tick (state, guard, energy, sprinting, the block level and press): for reading a
/// failing cell. GUARDCELL names the script (as the table prints it, after the setting).
#[test]
#[ignore = "a reading aid: GUARDCELL='hold tap, again 5, run at 10, up 18' --ignored --nocapture"]
fn one_guard_cell() {
    let want = std::env::var("GUARDCELL").unwrap_or_else(|_| "hold tap, again 5, run at 10, up 18".into());
    let m = machine();
    let cell = cells(&[4], &[Channel::Own], &[30], &[], &[true]).into_iter().find(|c| c.name == want).expect("a cell of that name");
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
