//! A 2005 soldier's own correction, from the authority's tick to the client's
//! replay. The authority steps sprints and rolls, its publication captures
//! the soldier body 0x82, and a client that restores those bytes at any tick and replays
//! the same commands arrives at the authority's exact bits.
use super::{capture_swbf2, restore_swbf2};
use crate::collision;
use crate::gen::{MoveInput, Soldier, UnitBody};
use crate::movement::soldier::swbf2::{body, Actions, ControlSpeed, State, Step, Tuning};
use crate::movement::soldier::V3;
use crate::movement::MovementOwner;
use crate::prediction::actors::Session;
use crate::units::soldier::tick_soldier_in;
use bfe_content::{
    bvh::{build, Positions},
    collision::{triangle_bounds, MapCollision, TriangleGrid},
};
use bfe_family::GameFamily;

const DT: f64 = 1.0 / 60.0;
const TICKS: usize = 205;

// The 2005 guard's table, cell by cell, on the server and in the prediction.
mod guard_table;
// His own datagrams on their way to him through the codec and a session.
mod record_way;
// Both games use this fixture's flat ground and invented soldier class.
mod foot_stick;

// Invented class numbers chosen to exercise ramps, drains and rolls quickly.
pub(super) fn tuning() -> Tuning {
    let row = |forward, strafe, turn| ControlSpeed { forward, strafe, turn };
    Tuning {
        stand: row(1.0, 0.9, 1.0), crouch: row(0.6, 0.5, 0.9), sprint: row(1.6, 0.45, 0.6),
        jump: row(0.05, 0.05, 0.3), jet: row(0.5, 0.5, 0.5), jetpack: None, roll: row(0.0, 0.0, 0.25),
        tumble: row(0.0, 0.0, 0.1), sprint_accelerate_time: 0.3, energy_capacity: 50.0, energy_floor: 0.0,
        energy_restore: 5.0, energy_restore_idle: 7.5, energy_drain_sprint: 40.0, energy_min_sprint: 10.0,
        energy_cost_jump: 1.5, energy_cost_jump_sprint: None, energy_cost_roll: 10.0, jump_height: 1.6,
        jump_forward_speed_factor: 1.2, jump_strafe_speed_factor: 0.8, roll_speed_factor: 1.8, roll_frames: 19,
        recover_from_tumble: false, getup_front_seconds: 1.0, getup_back_seconds: 1.0,
    }
}

fn floor() -> (u32, collision::State) {
    let ground = vec![-200., 0., -200., 200., 0., -200., 200., 0., 200., -200., 0., 200.];
    let positions = vec![-6., -100., -6., 6., -100., -6., 6., -100., 6., -6., -100., 6.];
    let indices = vec![0, 2, 1, 0, 3, 2];
    let buildings = build(Positions::F32(&positions), &indices);
    let terrain = build(Positions::F32(&ground), &indices);
    let map = MapCollision {
        tri_bounds: triangle_bounds(&positions, &indices),
        grid: Some(TriangleGrid::new(&ground, &indices).expect("fixture terrain")),
        positions: positions.into(),
        indices: indices.clone().into(),
        polygons: vec![0, 1].into(),
        terrain_positions: ground.into(),
        terrain_indices: indices.into(),
        masks: Vec::<u8>::new().into(),
        has_terrain: true,
        kill_y: -200.,
    };
    let mut owner = collision::CollisionOwner::new();
    let world = owner.native_install(&map, &buildings, Some(&terrain)).unwrap().world;
    (world, owner.state)
}

// The class numbers both sides load: the authority's record and the client's
// prepared actor row agree on them; everything else comes from the bytes.
fn class() -> Soldier {
    Soldier { mover: -1.0, max_speed: 6.5, max_strafe: 5.0, accel: 48.0, max_turn: 2.5, max_fly_height: 150.0, ..Soldier::default() }
}

// What the player does: run and sprint, roll forward, press roll again while
// still rolling, strafe and roll sideways, sprint until the energy runs out,
// press roll on an empty bar, then stand still.
fn command(tick: usize) -> (MoveInput, Actions) {
    let strafe = (64..72).contains(&tick);
    let idle = (171..181).contains(&tick);
    let forward = if strafe || idle { 0.0 } else { 1.0 };
    let right = if strafe { -1.0 } else { 0.0 };
    let input = MoveInput { forward, right, turn: if tick % 7 == 0 { 0.4 } else { 0.0 }, ..MoveInput::default() };
    let sprint = (5..30).contains(&tick) || (96..181).contains(&tick);
    (input, Actions { sprint, roll: [34, 52, 66, 166].contains(&tick), ai: false })
}

struct Step0 { soldier: Soldier, state: State, bytes: Vec<u8> }

fn own_bytes_with(own: &mut crate::wire::store_own::Capture, soldier: &Soldier, state: &State) -> Vec<u8> {
    assert_eq!(own.foot_swbf2(&UnitBody::Soldier(soldier.clone()), state, [false; 2], None).unwrap(), body::SCHEMA);
    own.body.value.clone()
}

fn own_bytes(soldier: &Soldier, state: &State) -> Vec<u8> {
    let mut own = crate::wire::store_own::Capture::new(&crate::combat::defs::WeaponDefs::default());
    own_bytes_with(&mut own, soldier, state)
}

fn authority() -> Vec<Step0> {
    authority_with(tuning())
}

fn authority_with(tuning: Tuning) -> Vec<Step0> {
    let (world, mut collision) = floor();
    let mut owner = MovementOwner::new();
    owner.select_family(GameFamily::Swbf2).unwrap();
    let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], ..class() };
    let mut state = State::new(&tuning);
    let mut out = Vec::new();
    for tick in 0..TICKS {
        let (input, actions) = command(tick);
        tick_soldier_in(&mut owner, &mut collision, &mut soldier, &input, DT, world as usize, -1,
            Some(Step { actions, tuning: &tuning, state: &mut state, override_: None })).unwrap();
        out.push(Step0 { bytes: own_bytes(&soldier, &state), soldier: soldier.clone(), state });
    }
    out
}

fn bits(s: &Soldier) -> Vec<[u8; 8]> {
    [s.position, s.velocity, s.normal, s.settled].iter().flatten().chain(&[s.aim_yaw, s.aim_pitch, s.state_time, s.lock, s.fuel])
        .map(|x| x.to_le_bytes()).collect()
}

#[test]
fn replay_from_any_correction_reaches_the_authority_exactly() {
    let tuning = tuning();
    let history = authority();
    // The scenario does reach every movement state the suffix carries.
    assert!(history.iter().any(|s| s.state.sprint_time.is_some()));
    assert!(history.iter().any(|s| s.state.roll.is_some_and(|r| r.direction == crate::movement::soldier::swbf2::RollDirection::Left)));
    assert!(history.iter().any(|s| s.state.exhausted));
    // A roll is in flight when the second press arrives, and the class's
    // single permitted overdraw is reached.
    assert!(history[52].state.roll.is_some());
    assert!(history.iter().any(|s| s.state.energy < 1.0 && s.state.exhausted));
    let last = history.last().unwrap();
    let (world, mut collision) = floor();
    for from in [0, 12, 35, 45, 52, 67, 100, 119, 126, 145] {
        let mut actor = Session::default();
        actor.configure_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        actor.unit.soldier = UnitBody::Soldier(class());
        let mut swbf2 = (tuning, State::new(&tuning));
        restore_swbf2(&mut actor.unit.soldier, &history[from].bytes, &mut swbf2).unwrap();
        for tick in from + 1..TICKS {
            let (input, actions) = command(tick);
            actor.unit.input = input;
            actor.step(&mut collision, world as usize, -1, &[], DT, (0.0, V3::ZERO, false), true, false, false,
                false, false, false, 0.0, Some(Step { actions, tuning: &swbf2.0, state: &mut swbf2.1, override_: None })).unwrap();
        }
        let UnitBody::Soldier(s) = &actor.unit.soldier else { unreachable!() };
        assert_eq!(bits(s), bits(&last.soldier), "replay from tick {from}");
        let mut continuation = Vec::new();
        capture_swbf2(&actor.unit.soldier, &mut continuation, &swbf2.1, [false; 2]).unwrap();
        assert_eq!(continuation, last.bytes, "continuation from tick {from}");
    }
}

// A floor that ends in a 3 m drop at z = 10.
fn ledge() -> (u32, collision::State) {
    let ground = vec![-200., 0., -200., 200., 0., -200., 200., 0., 10., -200., 0., 10.,
        -200., -3., 10., 200., -3., 10., 200., -3., 200., -200., -3., 200.];
    let positions = vec![-6., -100., -6., 6., -100., -6., 6., -100., 6., -6., -100., 6.];
    let indices = vec![0, 2, 1, 0, 3, 2];
    let ground_indices = vec![0, 2, 1, 0, 3, 2, 4, 6, 5, 4, 7, 6];
    let buildings = build(Positions::F32(&positions), &indices);
    let terrain = build(Positions::F32(&ground), &ground_indices);
    let map = MapCollision {
        tri_bounds: triangle_bounds(&positions, &indices),
        grid: Some(TriangleGrid::new(&ground, &ground_indices).expect("fixture terrain")),
        positions: positions.into(),
        indices: indices.into(),
        polygons: vec![0, 1].into(),
        terrain_positions: ground.into(),
        terrain_indices: ground_indices.into(),
        masks: Vec::<u8>::new().into(),
        has_terrain: true,
        kill_y: -200.,
    };
    let mut installed = collision::CollisionOwner::new();
    let world = installed.native_install(&map, &buildings, Some(&terrain)).unwrap().world;
    (world, installed.state)
}

// A roll that leaves the ledge goes on rolling while it falls; a client that restores the
// soldier from any tick of it, in the air or not, replays to the authority's exact bits.
#[test]
fn a_roll_off_a_ledge_replays_to_the_authority_exactly() {
    const RUN: usize = 120;
    let command = |tick: usize| (MoveInput { forward: 1.0, ..MoveInput::default() },
        Actions { roll: tick == 58, ..Actions::default() });
    let tuning = tuning();
    let (world, mut collision) = ledge();
    let mut movement = MovementOwner::new();
    movement.select_family(GameFamily::Swbf2).unwrap();
    let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], ..class() };
    let mut state = State::new(&tuning);
    let mut history = Vec::new();
    for tick in 0..RUN {
        let (input, actions) = command(tick);
        tick_soldier_in(&mut movement, &mut collision, &mut soldier, &input, DT, world as usize, -1,
            Some(Step { actions, tuning: &tuning, state: &mut state, override_: None })).unwrap();
        history.push(Step0 { bytes: own_bytes(&soldier, &state), soldier: soldier.clone(), state });
    }
    let airborne: Vec<usize> = (0..RUN).filter(|&t| history[t].state.roll.is_some() && !history[t].soldier.grounded).collect();
    assert!(airborne.len() > 3, "the roll leaves the ledge: {airborne:?}");
    assert!(history.last().unwrap().soldier.position[1] < -2.5, "and lands below");
    let last = history.last().unwrap();
    let (world, mut collision) = ledge();
    for from in [40, 58, 60, airborne[0], airborne[1], airborne[airborne.len() - 1], airborne[airborne.len() - 1] + 1, 100] {
        let mut actor = Session::default();
        actor.configure_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        actor.unit.soldier = UnitBody::Soldier(class());
        let mut swbf2 = (tuning, State::new(&tuning));
        restore_swbf2(&mut actor.unit.soldier, &history[from].bytes, &mut swbf2).unwrap();
        for tick in from + 1..RUN {
            let (input, actions) = command(tick);
            actor.unit.input = input;
            actor.step(&mut collision, world as usize, -1, &[], DT, (0.0, V3::ZERO, false), true, false, false,
                false, false, false, 0.0, Some(Step { actions, tuning: &swbf2.0, state: &mut swbf2.1, override_: None })).unwrap();
        }
        let UnitBody::Soldier(s) = &actor.unit.soldier else { unreachable!() };
        assert_eq!(bits(s), bits(&last.soldier), "replay from tick {from}");
        let mut continuation = Vec::new();
        capture_swbf2(&actor.unit.soldier, &mut continuation, &swbf2.1, [false; 2]).unwrap();
        assert_eq!(continuation, last.bytes, "continuation from tick {from}");
    }
}

#[test]
fn a_correction_the_class_could_not_produce_is_refused_whole() {
    let tuning = tuning();
    let history = authority();
    let rolling = history.iter().find(|s| s.state.roll.is_some()).unwrap();
    // The revision, then the compact body.
    let compact = 2 + body::compact_len(&rolling.bytes[2..]).unwrap();
    let mut actor = UnitBody::Soldier(class());
    let mut swbf2 = (tuning, State::new(&tuning));
    // The same compact body and suffix can only be replayed under the matching prediction rule.
    assert_eq!(&rolling.bytes[..2], &[2, 0]);
    for revision in [1u16, 3] {
        let mut bytes = rolling.bytes.clone();
        bytes[..2].copy_from_slice(&revision.to_le_bytes());
        assert!(restore_swbf2(&mut actor, &bytes, &mut swbf2).is_err());
    }
    // A soldier body without its suffix, with a stray byte, or for a class whose
    // roll is shorter than the one in flight.
    for bytes in [rolling.bytes[..compact].to_vec(), [rolling.bytes.clone(), vec![0]].concat()] {
        assert!(restore_swbf2(&mut actor, &bytes, &mut swbf2).is_err());
    }
    let mut short = (Tuning { roll_frames: 1, ..tuning }, State::new(&tuning));
    assert!(restore_swbf2(&mut actor, &rolling.bytes, &mut short).is_err());
    // A refused restore installs nothing.
    let before = format!("{:?}", actor);
    assert!(restore_swbf2(&mut actor, &[rolling.bytes.clone(), vec![0]].concat(), &mut swbf2).is_err());
    assert_eq!(format!("{:?}", actor), before);
    // A 2004 restore never reads a 2005 body.
    assert!(super::restore(&mut actor, &rolling.bytes).is_err());
}

// Endurance's bonus: the authority's soldier gets his energy back 1.5 times as fast, and a client
// replay holding the bonus (from his published tally) reaches the authority's bits; one that
// missed it does not.
#[test]
fn a_replay_holding_endurance_recovers_energy_as_the_authority_does() {
    let held = tuning().with_endurance(true);
    assert_eq!((held.energy_restore, held.energy_restore_idle), (7.5, 11.25));
    let history = authority_with(held);
    let plain = authority();
    // The bonus shows: after the long sprint the boosted soldier has more energy.
    assert!(history[TICKS - 1].state.energy > plain[TICKS - 1].state.energy);
    let last = history.last().unwrap();
    let (world, mut collision) = floor();
    let replay = |from: usize, endurance: bool, collision: &mut collision::State| {
        let mut actor = Session::default();
        actor.configure_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        actor.unit.soldier = UnitBody::Soldier(class());
        let mut swbf2 = (tuning(), State::new(&tuning()));
        restore_swbf2(&mut actor.unit.soldier, &history[from].bytes, &mut swbf2).unwrap();
        let stepped = swbf2.0.with_endurance(endurance);
        for tick in from + 1..TICKS {
            let (input, actions) = command(tick);
            actor.unit.input = input;
            actor.step(collision, world as usize, -1, &[], DT, (0.0, V3::ZERO, false), true, false, false,
                false, false, false, 0.0, Some(Step { actions, tuning: &stepped, state: &mut swbf2.1, override_: None })).unwrap();
        }
        let UnitBody::Soldier(s) = &actor.unit.soldier else { unreachable!() };
        (bits(s), swbf2.1.energy)
    };
    for from in [0, 45, 100, 150, 175] {
        assert_eq!(replay(from, true, &mut collision), (bits(&last.soldier), last.state.energy), "replay from tick {from}");
    }
    assert_ne!(replay(0, false, &mut collision).1, last.state.energy);
}

// A 2005 soldier's melee, thrown blade and powers answer their triggers
// themselves: the replayed arsenal that holds them fires only his guns.
#[test]
fn the_replayed_arsenal_fires_guns_and_leaves_abilities_alone() {
    use crate::combat::defs::{Js, JsObj, WeaponClass};
    use crate::{gen::Weapon, store::DefId};
    let mut arsenal = crate::prediction::weapons::Session::default();
    let bases = ["cannon", "melee", "meleethrow", "areaeffectweapon"];
    for (at, base) in bases.into_iter().enumerate() {
        let fields = vec![("base".into(), Js::Str(base.into())), ("channel".into(), Js::Num(0.)), ("ShotDelay".into(), Js::Num(0.5))];
        arsenal.defs.set(DefId(at as u32), WeaponClass::new(std::rc::Rc::new(JsObj { fields, def: None })));
    }
    let fired = [false, true].map(|abilities| {
        arsenal.soldier_abilities = abilities;
        [0, 1, 2, 3].map(|at| {
            arsenal.weapons = vec![Weapon::create(DefId(at), &arsenal.defs, true)];
            let before = arsenal.weapons.clone();
            // Identity and life, the primary trigger pressed and held, nothing
            // else; standing, in no air state.
            let mut input = vec![0.; 23];
            (input[0], input[1], input[2], input[3], input[14]) = (7., 1., 1., 1., -1.);
            arsenal.input = input;
            arsenal.run(2).unwrap();
            !arsenal.shots.is_empty() || arsenal.weapons != before
        })
    });
    assert_eq!(fired, [[true; 4], [true, false, false, false]], "{bases:?}");
}

// A 2005 soldier who is thrown turns his look by the class's tumble row while he is thrown, tumbling or
// sliding and not at all while he stands up; the replay of an online correction, from a thrown soldier's
// own `0x82` body at any age, reaches the authority's exact bits through every phase, look included.
mod thrown {
    use super::*;
    use crate::client::{look_scale, ClientPrediction};
    use crate::gen::{ClientCommand, ClientFrame, ClientLook};
    use crate::movement::soldier::swbf2::{Tumble, TumblePhase};
    use crate::units::infantry::{cloak::CloakState, stealth_field_put_away, CloakDef};

    const THROW_AT: usize = 20;
    const LOOK: f64 = 6.0;
    const RUN: usize = 330;

    struct Tick { soldier: Soldier, state: State, bytes: Vec<u8> }

    /// What the player holds and presses at a tick: the held keys and the action bits of the command.
    type Script = fn(usize) -> (u32, u32);
    fn idle(_: usize) -> (u32, u32) { (0, 0) }
    // Walk, sprint, roll twice, jump, strafe: every row of the class's table but the tumble.
    fn moving(tick: usize) -> (u32, u32) {
        use crate::client::{FORWARD, LEFT, SPRINT};
        use crate::gen::ClientAction;
        let held = FORWARD | if (10..40).contains(&tick) { SPRINT } else { 0 } | if (240..260).contains(&tick) { LEFT } else { 0 };
        let actions = if [80, 205].contains(&tick) { 1 << ClientAction::Roll as u8 }
            else if tick == 130 { 1 << ClientAction::Jump as u8 } else { 0 };
        (held, actions)
    }
    fn input_of(held: u32, actions: u32) -> (MoveInput, Actions) {
        use crate::client::{FORWARD, LEFT, RIGHT, SPRINT};
        use crate::gen::ClientAction;
        let axis = |plus: u32, minus: u32| f64::from(held & plus != 0) - f64::from(held & minus != 0);
        (MoveInput { forward: axis(FORWARD, 0), right: axis(RIGHT, LEFT), jump: actions & (1 << ClientAction::Jump as u8) != 0,
                ..MoveInput::default() },
            Actions { sprint: held & SPRINT != 0, roll: actions & (1 << ClientAction::Roll as u8) != 0, ai: false })
    }

    // The authority: the look of the tick, turned by the row of the state the tick begins in, then the step.
    fn authority(tuning: &Tuning, throw: Option<V3>, script: Script) -> Vec<Tick> {
        authority_then(tuning, throw, script, |_, _| {})
    }

    // `authority`, with `after` run on every tick once its movement step is done: the tick and the state it leaves.
    fn authority_then(tuning: &Tuning, throw: Option<V3>, script: Script, mut after: impl FnMut(usize, &mut State)) -> Vec<Tick> {
        let (world, mut collision) = floor();
        let mut movement = MovementOwner::new();
        movement.select_family(GameFamily::Swbf2).unwrap();
        let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], ..class() };
        let mut state = State::new(tuning);
        let mut out = Vec::new();
        for tick in 0..RUN {
            if let (Some(velocity), true) = (throw, tick == THROW_AT) {
                soldier.velocity = [velocity.x, velocity.y, velocity.z];
                soldier.air = Some(crate::gen::Air::Thrown);
                soldier.grounded = false;
                state.tumble = Some(Tumble::enter(velocity, soldier.aim_yaw, 1));
            }
            let turn = look_scale(tuning, &state, &soldier);
            soldier.look_raw_scaled(LOOK, 0.0, 1.0, false, turn);
            let (held, pressed) = script(tick);
            let (input, actions) = input_of(held, pressed);
            tick_soldier_in(&mut movement, &mut collision, &mut soldier, &input, DT, world as usize, -1,
                Some(Step { actions, tuning, state: &mut state, override_: None })).unwrap();
            after(tick, &mut state);
            out.push(Tick { bytes: own_bytes(&soldier, &state), soldier: soldier.clone(), state });
        }
        out
    }

    // The client's side of one frame: the correction of tick `from` and the commands after it, each with its look.
    fn replay(prediction: &mut ClientPrediction, collision: &mut collision::State, world: u32, history: &[Tick], from: usize, to: usize, script: Script) {
        replay_with(prediction, collision, world, history, from, to, script, &[0., 0., 0., 0., 0.]);
    }

    // `replay`, the correction carrying the arsenal `weapons` (count, rows, selection, zoom, barrels).
    #[allow(clippy::too_many_arguments)]
    fn replay_with(prediction: &mut ClientPrediction, collision: &mut collision::State, world: u32, history: &[Tick], from: usize, to: usize,
        script: Script, weapons: &[f64]) {
        let mut words = vec![0.; ClientFrame::WORDS + Soldier::WORDS];
        let mut soldier = history[from].soldier.clone();
        soldier.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
        let bytes = &history[from].bytes;
        let correction_at = words.len() as u32;
        for chunk in bytes.chunks(4) {
            let mut padded = [0; 4];
            padded[..chunk.len()].copy_from_slice(chunk);
            words.push(u32::from_le_bytes(padded).into());
        }
        let weapons_at = words.len() as u32;
        words.extend_from_slice(weapons);
        let looks_at = words.len();
        for _ in from + 1..=to {
            let at = words.len();
            words.resize(at + ClientLook::WORDS, 0.);
            ClientLook { x: LOOK, y: 0.0 }.put(&mut words[at..], &mut Vec::new());
        }
        let commands_at = words.len() as u32;
        for (n, tick) in (from + 1..=to).enumerate() {
            let at = words.len();
            words.resize(at + ClientCommand::WORDS, 0.);
            let (held, actions) = script(tick);
            ClientCommand { tick: tick as f64, sequence: tick as f64, generation: 1., sent: true, held, actions,
                look_at: (looks_at + n * ClientLook::WORDS) as u32, look_count: 1, ..Default::default() }
                .put(&mut words[at..], &mut Vec::new());
        }
        let frame = ClientFrame { epoch: 1., identity: 1., generation: 1., source: 1., movement: true, world,
            ignored: -1., authority_tick: from as f64, check_tick: to as f64, held: script(from).0, actor_at: ClientFrame::WORDS as u32,
            actor_words: Soldier::WORDS as u32, correction_at, correction_bytes: bytes.len() as u32,
            weapons_at, weapons_words: weapons.len() as u32, commands_at, commands_count: (to - from) as u32, mouse_scale: 1.,
            ..Default::default() };
        frame.put(&mut words, &mut Vec::new());
        prediction.predict_session(&words, collision).unwrap();
    }

    fn phase(state: &State) -> Option<TumblePhase> { state.tumble.map(|t| t.phase) }

    fn run(recover_from_tumble: bool, velocity: V3) {
        let tuning = Tuning { recover_from_tumble, ..tuning() };
        let history = authority(&tuning, Some(velocity), idle);
        // The scenario reaches the phases of its kind, in order.
        let mut seen = Vec::new();
        for t in &history {
            if let Some(p) = phase(&t.state) { if seen.last() != Some(&p) { seen.push(p); } }
        }
        let expected: &[TumblePhase] = if recover_from_tumble {
            &[TumblePhase::Thrown, TumblePhase::Recover]
        } else {
            &[TumblePhase::Thrown, TumblePhase::Tumble, TumblePhase::Landed, TumblePhase::GetUp]
        };
        assert_eq!(seen, expected);
        // The authority's own turn per tick: the standing rate before the throw, the tumble row (0.1) through
        // the thrown, tumbling and sliding phases, nothing in the stand-up.
        let step = |t: usize| history[t].soldier.aim_yaw - history[t - 1].soldier.aim_yaw;
        let standing = step(THROW_AT - 2);
        assert!(standing < 0.0);
        for t in THROW_AT + 1..RUN {
            let before = &history[t - 1];
            let want = match phase(&before.state) {
                Some(TumblePhase::Thrown | TumblePhase::Tumble | TumblePhase::Landed) => 0.1,
                Some(TumblePhase::GetUp) => 0.0,
                Some(TumblePhase::Recover) => continue,
                None if before.soldier.lock > 0.0 => 0.0,
                None if before.soldier.air.is_none() && before.soldier.posture == crate::gen::Posture::Stand => 1.0,
                None => continue,
            };
            assert!((step(t) - standing * want).abs() < 1e-12, "tick {t} in {:?}: {} against {}", phase(&before.state), step(t), standing * want);
        }
        // The correction that names the throw is the earliest that can be replayed: the throw is the
        // authority's own doing, no command holds it.
        compare(tuning, &history, idle, THROW_AT);
    }

    // Replay from a correction 0, 100 and 200 ms old, at every tick from `first` on, and compare with the
    // authority's bits, its continuation bytes and the turn the drawn frames of the next tick show.
    fn compare(tuning: Tuning, history: &[Tick], script: Script, first: usize) {
        let (world, mut collision) = floor();
        let mut prediction = ClientPrediction::default();
        prediction.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        prediction.configure_swbf2(tuning).unwrap();
        for to in first..RUN {
            for delay in [0usize, 6, 12] {
                if to < first + delay { continue; }
                let from = to - delay;
                replay(&mut prediction, &mut collision, world, history, from, to, script);
                let UnitBody::Soldier(s) = &prediction.actor.unit.soldier else { unreachable!() };
                assert_eq!(bits(s), bits(&history[to].soldier), "tick {to}, {delay} ticks old, phase {:?}", phase(&history[to].state));
                let mut continuation = Vec::new();
                capture_swbf2(&prediction.actor.unit.soldier, &mut continuation, prediction.swbf2_state().unwrap(), [false; 2]).unwrap();
                assert_eq!(continuation, history[to].bytes, "continuation at tick {to}, {delay} ticks old");
                // The frames between this tick and the next show the counts the next command will carry
                // turned by the scale the replay gives them (`Replay::present`): the drawn turns of one
                // tick add up to the tick's own turn at any frame rate, and none in the stand-up lock.
                if delay == 0 && to + 1 < RUN {
                    let scale = prediction.swbf2_look_scale().expect("a replayed 2005 soldier has a look scale");
                    let next = history[to + 1].soldier.aim_yaw - history[to].soldier.aim_yaw;
                    for frames in [1usize, 2, 3, 5] {
                        let (mut drawn, mut before) = (0.0, s.aim_yaw);
                        for k in 1..=frames {
                            let mut shown = s.clone();
                            shown.look_raw_scaled(LOOK * k as f64 / frames as f64, 0.0, 1.0, false, scale);
                            drawn += shown.aim_yaw - before;
                            before = shown.aim_yaw;
                        }
                        assert!((drawn - next).abs() < 1e-12, "tick {to}, {frames} frames: drawn {drawn} against {next}");
                    }
                }
            }
        }
    }

    /// A soldier with a gun and a stealth field, his two primaries, as the authority steps him: his movement, his switch
    /// of weapons, then the battle's own field step. A press of `script` with the field in hand toggles it, and one hit
    /// lands at `HIT`. `held` is the primary in hand after each tick.
    struct Spy { tuning: Tuning, def: CloakDef, script: Script, history: Vec<Tick>, fields: Vec<CloakState>, held: Vec<f64> }
    const HIT: usize = 60;
    const STEALTH_RUN: usize = 170;
    const FIELD: usize = 1;

    fn two_primaries(tuning: Tuning) -> ClientPrediction {
        use crate::combat::defs::{Js, JsObj};
        use crate::store::DefId;
        let mut prediction = armed(tuning, &[("base", Js::Str("cannon".into())), ("channel", Js::Num(0.)), ("RoundsPerClip", Js::Num(50.))]);
        let fields = vec![("base".into(), Js::Str("invisibility".into())), ("channel".into(), Js::Num(0.)), ("TriggerSingle".into(), Js::Num(1.))];
        prediction.arsenal.defs.set(DefId(FIELD as u32), crate::prediction::weapons::Session::class(std::rc::Rc::new(JsObj { fields, def: None })));
        prediction
    }
    fn loadout(defs: &crate::combat::defs::WeaponDefs) -> [crate::gen::Weapon; 2] {
        [0, FIELD as u32].map(|id| crate::gen::Weapon::create(crate::store::DefId(id), defs, true))
    }

    fn spy(energy_capacity: f64, script: Script) -> Spy {
        let record = bfe_content::json::parse(r#"{"weapons":[{"base":"invisibility","channel":0,"InitialSalvoDelay":"0.3",
            "InitialEnergyDrain":"40","EnergyDrain":"18","InvisibilityPersistTime":"1.0","InvisibilityIncRate":"0.6","InvisibilityDecRate":"0.9"}]}"#).unwrap();
        let def = crate::units::infantry::cloak_def(&record).unwrap();
        let tuning = Tuning { energy_capacity, ..tuning() };
        let (mut field, mut fields, mut held) = (CloakState::new(), Vec::new(), Vec::new());
        let prediction = two_primaries(tuning);
        let defs = &prediction.arsenal.defs;
        let (mut weapons, mut selected) = (loadout(defs), [FIELD as f64, 0.]);
        let history = authority_then(&tuning, None, script, |tick, state| {
            use crate::gen::ClientAction;
            let did = |a: ClientAction| script(tick).1 & (1 << a as u8) != 0;
            let mut arsenal = crate::combat::weapons::Arsenal { weapons: &mut weapons, selected: &mut selected };
            if did(ClientAction::NextPrimary) { assert!(arsenal.next_for_family(defs, GameFamily::Swbf2, 0, 1.)); }
            field.toggle_requested = did(ClientAction::FirePrimary) && arsenal.current(defs, 0) == Some(FIELD);
            field.put_away = field.active && stealth_field_put_away(&weapons, selected, defs);
            field.step(&def, DT, 0., true, if tick < HIT { 300. } else { 260. }, false, state, &tuning);
            fields.push(field);
            held.push(selected[0]);
        });
        Spy { tuning, def, script, history, fields, held }
    }

    impl Spy {
        fn prediction(&self) -> ClientPrediction {
            let mut prediction = two_primaries(self.tuning);
            prediction.set_swbf2_stealth(Some(self.def));
            prediction
        }
        /// Replays the correction of tick `from` up to `to`: what it carries is the soldier's bytes, his weapons' rows
        /// through the real codec and the weapon in hand, and nothing else of the field.
        fn replay(&self, prediction: &mut ClientPrediction, from: usize, to: usize) -> f64 {
            let (world, mut collision) = floor();
            let defs = &prediction.arsenal.defs;
            let mut weapons = loadout(defs);
            let mut wire = crate::wire::store_own::Capture::new(defs);
            self.fields[from].clock().publish(&mut weapons, defs);
            for weapon in &mut weapons {
                wire.arsenal(weapon, defs).unwrap();
                let initial = crate::gen::Weapon::create(weapon.def, defs, true);
                *weapon = crate::prediction::corrections::restore_arsenal_weapon(&wire.weapon.value, &initial).unwrap();
            }
            replay_with(prediction, &mut collision, world, &self.history, from, to, self.script, &arsenal_words_of(&weapons, self.held[from]));
            let state = prediction.swbf2_state().unwrap();
            assert_eq!(prediction.arsenal.selected[0], self.held[to], "the primary in hand at {to} from {from}");
            assert_eq!(prediction.swbf2_stealth_clock, self.fields[to].clock(), "the field at {to} from {from}");
            let arsenal = &prediction.arsenal;
            let device = crate::units::infantry::cloak::FieldClock::restore(&arsenal.weapons, &arsenal.defs);
            assert_eq!(device, self.fields[to].clock(), "the predicted device at {to} from {from}");
            assert_eq!((state.energy, state.exhausted), (self.history[to].state.energy, self.history[to].state.exhausted), "stamina at {to} from {from}");
            state.energy
        }
        /// Corrections of every age up to a third of a second, at every tick of the run.
        fn replay_all(&self) { self.replay_until(STEALTH_RUN); }
        fn replay_until(&self, end: usize) {
            let mut prediction = self.prediction();
            for to in 0..end {
                for delay in [0, 3, 6, 12, 20] {
                    if to >= delay { self.replay(&mut prediction, to - delay, to); }
                }
            }
        }
    }

    // On at 10, so up from 27, with presses at 20 and 26 that a start ignores. Off at 90 and on again at 96, still
    // fading: up again from 113.
    fn stealth_presses(tick: usize) -> (u32, u32) {
        (0, if [10, 20, 26, 90, 96].contains(&tick) { 1 << crate::gen::ClientAction::FirePrimary as u8 } else { 0 })
    }

    // A hit takes the invisibility back to its first tick. The field still drains.
    #[test]
    fn a_correction_at_a_hit_keeps_draining_the_stealth_field() {
        let spy = spy(160., stealth_presses);
        let hit = &spy.fields[HIT];
        assert!(spy.fields[HIT - 1].stealthed && hit.active && (hit.level - 0.01).abs() < 1e-9 && hit.start_left == 0.);
        let start = spy.history[HIT].state.energy;
        for ticks in 1..=12 {
            let energy = spy.replay(&mut spy.prediction(), HIT, HIT + ticks);
            assert!((start - energy - 0.175 * ticks as f64).abs() < 1e-9, "{ticks} ticks on: {start} to {energy}");
        }
    }

    // A field started again while the last one fades has the record of a field that is up: on, and partly hidden.
    // The press has paid the one-time cost, and nothing more is spent until its start is over.
    #[test]
    fn a_correction_in_a_restart_during_the_fade_spends_nothing_more_until_the_start_is_over() {
        let spy = spy(160., stealth_presses);
        for from in [96, 100, 106] {
            let field = &spy.fields[from];
            assert!(field.active && field.stealthed && field.level > 0. && field.start_left > 0., "tick {from}");
            let start = spy.history[from].state.energy;
            for to in from + 1..113 {
                assert_eq!(spy.replay(&mut spy.prediction(), from, to), start + 0.125 * (to - from) as f64, "{from} to {to}");
            }
            for to in 113..120 {
                let energy = spy.replay(&mut spy.prediction(), from, to);
                assert!((start + 0.125 * (to - from) as f64 - energy - 0.3 * (to - 112) as f64).abs() < 1e-9, "{from} to {to}: {start} to {energy}");
            }
        }
    }

    // Every press, ignored press, payment, hit and fade above, crossed by corrections of any age, with stamina to
    // spare and with a second use that runs it out.
    #[test]
    fn the_replay_of_a_stealth_field_reaches_the_authoritys_stamina_from_any_correction() {
        let rich = spy(160., stealth_presses);
        assert!(rich.fields[9..90].iter().skip(1).all(|f| f.active));
        assert!(rich.history[9].state.energy == 160. && rich.history[10..27].iter().enumerate().all(|(n, t)| t.state.energy == 120. + n as f64 * 0.125));
        assert!(rich.fields[STEALTH_RUN - 1].active);
        rich.replay_all();
        let poor = spy(90., stealth_presses);
        assert!(poor.fields[120].active && !poor.fields[137].active && poor.history[137].state.exhausted);
        poor.replay_all();
    }

    #[test]
    fn moving_under_a_stealth_field_recovers_at_the_running_rate_until_sprinting() {
        fn run(tick: usize) -> (u32, u32) {
            let sprint = if tick >= 80 { crate::client::SPRINT } else { 0 };
            (crate::client::FORWARD | sprint, if tick == 10 { 1 << crate::gen::ClientAction::FirePrimary as u8 } else { 0 })
        }
        let spy = spy(160., run);
        let loss = |at: usize| spy.history[at - 1].state.energy - spy.history[at].state.energy;
        assert!((loss(20) + 5. * DT).abs() < 1e-9);
        assert!((loss(45) - (18. - 5.) * DT).abs() < 1e-9);
        assert!((loss(120) - (18. + 40.) * DT).abs() < 1e-9);
        spy.replay_all();
    }

    // The roll at 15 overdraws what the press at 10 left: the field ends as its start does, at 27. The press at 70 is
    // refused.
    #[test]
    fn a_stealth_start_a_roll_leaves_without_stamina_ends_in_the_replay_too() {
        fn roll_in_the_start(tick: usize) -> (u32, u32) {
            use crate::gen::ClientAction;
            let press = if [10, 70].contains(&tick) { 1 << ClientAction::FirePrimary as u8 } else { 0 };
            (crate::client::FORWARD, press | if tick == 15 { 1 << ClientAction::Roll as u8 } else { 0 })
        }
        let spy = spy(45., roll_in_the_start);
        assert_eq!(spy.history[10].state.energy, 5.);
        assert!(spy.fields[26].active && !spy.fields[27].active && spy.history[28].state.exhausted);
        assert!(!spy.fields[70].active);
        spy.replay_all();
    }

    // The gun taken in hand ends the field a second later, which only the time it has been put away can tell.
    // On at 10 and put away at 15, still starting: off at once. The field back in hand and on in one tick at 80, up from
    // 97, put away at 120 and off at 180. Back at 182 and on at 183, up from 200, put away at 210, back at 230 and put
    // away again at 235, which starts the second over: off at 295.
    fn put_away_presses(tick: usize) -> (u32, u32) {
        use crate::gen::ClientAction;
        let press = if [10, 80, 183].contains(&tick) { 1 << ClientAction::FirePrimary as u8 } else { 0 };
        let switch = if [15, 80, 120, 182, 210, 230, 235].contains(&tick) { 1 << ClientAction::NextPrimary as u8 } else { 0 };
        (0, press | switch)
    }

    #[test]
    fn a_stealth_field_put_away_for_the_other_primary_ends_in_the_replay_on_the_authoritys_tick() {
        let spy = spy(220., put_away_presses);
        // Corrected after 59 ticks with the gun, two more replayed: the last tick of the second, then off. The expiry
        // tick pays the last debit. Both steps keep ordinary recovery.
        let put_away = &spy.fields[178];
        assert!(put_away.active && put_away.start_left == 0. && (put_away.away_for - 59. / 60.).abs() < 1e-9);
        assert!(spy.fields[179].active && !spy.fields[180].active);
        let start = spy.history[178].state.energy;
        let last = spy.replay(&mut spy.prediction(), 178, 179);
        assert!((start - last - 0.175).abs() < 1e-9, "{start} to {last}");
        let off = spy.replay(&mut spy.prediction(), 178, 180);
        assert!((last - off - 0.175).abs() < 1e-9, "{last} to {off}");
        // The field back in hand and pressed before another correction: a whole new start, not a field switched off.
        for from in [120, 178, 179, 180] {
            let mut prediction = spy.prediction();
            let started = spy.replay(&mut prediction, from, 183);
            assert!(prediction.swbf2_stealth_clock.active && (prediction.swbf2_stealth_clock.start_left - (0.3 - DT)).abs() < 1e-9, "from {from}");
            assert_eq!(spy.replay(&mut spy.prediction(), from, 199), started + 16. * 0.125, "from {from}");
            let up = spy.replay(&mut spy.prediction(), from, 200);
            assert!((started + 16. * 0.125 - up - 0.175).abs() < 1e-9, "from {from}: {started} to {up}");
        }
    }

    // The world travels apart from his own correction, so the last public record he has can be of another tick. Whichever
    // way it is wrong about the field, the correction alone says whether it is on.
    #[test]
    fn a_public_record_of_another_tick_neither_restarts_nor_ends_the_stealth_field() {
        let away = spy(220., put_away_presses);
        // The record of 177 has the field on, the correction of 180 has it ended: he recovers from then on, and the
        // press at 183 starts it.
        assert!(away.fields[177].active && !away.fields[180].active);
        let ended = away.history[180].state.energy;
        let recovered = away.replay(&mut away.prediction(), 180, 181);
        assert!((recovered - ended - 0.125).abs() < 1e-9, "{ended} to {recovered}");
        let mut prediction = away.prediction();
        away.replay(&mut prediction, 180, 183);
        assert!(prediction.swbf2_stealth_clock.active && (prediction.swbf2_stealth_clock.start_left - (0.3 - DT)).abs() < 1e-9);
        // The record of 79 has it off, the correction of 98 has it up, no start left and in hand: it drains on, and
        // the switch at 120 still ends it at 180.
        assert!(!away.fields[79].active && away.fields[98].active && away.fields[98].start_left == 0. && away.fields[98].away_for == 0.);
        let up = away.history[98].state.energy;
        let drained = away.replay(&mut away.prediction(), 98, 104);
        assert!((up - drained - 1.05).abs() < 1e-9, "{up} to {drained}");
        away.replay(&mut away.prediction(), 98, 180);
        // The same with a press: the record of 9 has it off, the correction of 85 has it up, and the press at 90 switches
        // it off.
        let pressed = spy(160., stealth_presses);
        assert!(!pressed.fields[9].active && pressed.fields[85].active);
        let mut prediction = pressed.prediction();
        pressed.replay(&mut prediction, 85, 90);
        assert!(!prediction.swbf2_stealth_clock.active);
        // A record of a field that is up, and the correction of the press that switched it off.
        assert!(pressed.fields[89].active && !pressed.fields[90].active);
        let off = pressed.history[90].state.energy;
        let recovered = pressed.replay(&mut pressed.prediction(), 90, 95);
        assert!((recovered - off - 0.625).abs() < 1e-9, "{off} to {recovered}");
    }

    // Every switch above, the one in the middle of a start and the one taken back in time included, crossed by
    // corrections of any age.
    #[test]
    fn the_replay_of_a_stealth_field_put_away_and_taken_back_reaches_the_authority_from_any_correction() {
        let spy = spy(220., put_away_presses);
        assert!(spy.fields[14].start_left > 0. && !spy.fields[15].active, "put away in the middle of its start");
        assert!(spy.fields[80].active && spy.fields[80].start_left > 0. && spy.fields[80].away_for == 0.);
        assert!(spy.fields[230].active && !spy.fields[230].was_away && spy.fields[230].away_for > spy.fields[229].away_for);
        assert!((spy.fields[235].away_for - DT).abs() < 1e-9 && spy.fields[294].active && !spy.fields[295].active);
        spy.replay_until(300);
        // Put away at 40 and back at 60 for good: the second runs out with the field in hand, at 100.
        fn taken_back(tick: usize) -> (u32, u32) {
            use crate::gen::ClientAction;
            let press = if tick == 10 { 1 << ClientAction::FirePrimary as u8 } else { 0 };
            (0, press | if [40, 60].contains(&tick) { 1 << ClientAction::NextPrimary as u8 } else { 0 })
        }
        let back = self::spy(220., taken_back);
        assert!(back.fields[99].active && !back.fields[99].was_away && !back.fields[100].active);
        back.replay_until(120);
    }

    // Frames that replay on from the same correction keep the clock they reached: the correction, of a tick before the
    // press, does not reset it.
    #[test]
    fn a_frame_that_continues_a_replay_keeps_the_stealth_clock_it_reached() {
        let spy = spy(160., stealth_presses);
        assert!(!spy.fields[8].active);
        let mut prediction = spy.prediction();
        for to in [9, 14, 27, 28, 42] { spy.replay(&mut prediction, 8, to); }
        // Nor do they start the time it has been put away over.
        let spy = self::spy(220., put_away_presses);
        let mut prediction = spy.prediction();
        for to in [130, 179, 180, 182, 183, 202] { spy.replay(&mut prediction, 119, to); }
    }

    #[test]
    fn a_zero_energy_bar_before_a_sprint_threshold_replays_free_rolls_and_jumps() {
        use crate::movement::soldier::swbf2::{classes, words};

        let record = bfe_content::json::parse(r#"{"properties":[
            ["EnergyBar","0"],["EnergyRestore","0"],["EnergyRestoreIdle","0"],
            ["EnergyDrainSprint","10"],["EnergyMinSprint","10"],["EnergyCostJump","0"],["EnergyCostRoll","0"],
            ["ControlSpeed","stand 1 1 1"],["ControlSpeed","sprint 1 1 1"]
        ]}"#).unwrap();
        let class = classes::tuning(&record, 19, 1., 1.).unwrap();
        assert_eq!((class.energy_capacity, class.energy_min_sprint), (10., 10.));

        // Admission records the resolved class. Prediction reads the class from its own content.
        let admitted = words::take(&words::put(&class)).unwrap();
        let history = authority(&admitted, None, moving);
        // Sprint is no faster than standing, so holding the button never starts a sprint.
        assert!(history.iter().all(|t| t.state.sprint_time.is_none()));
        assert!(history[82].state.roll.is_some() && history[208].state.roll.is_some());
        assert_eq!(history[140].soldier.air, Some(crate::gen::Air::Jump));
        assert!(history.iter().all(|t| t.state.energy == 10. && !t.state.exhausted));
        compare(class, &history, moving, 0);
    }

    // A soldier who walks, sprints, rolls, jumps and strafes turns by his class's row for each of those,
    // and the replay from a correction of any age reaches the authority's bits through all of them.
    #[test]
    fn a_walking_sprinting_rolling_and_jumping_soldier_is_replayed_to_the_authority_with_his_look() {
        let tuning = tuning();
        let history = authority(&tuning, None, moving);
        let step = |t: usize| history[t].soldier.aim_yaw - history[t - 1].soldier.aim_yaw;
        let standing_step = step(8);
        let rows = [(30, 0.6), (82, 0.25), (140, 0.3), (208, 0.25)];
        for (t, want) in rows {
            assert!((step(t) - standing_step * want).abs() < 1e-12, "tick {t}: {} against {}", step(t), standing_step * want);
        }
        assert!(history[30].state.sprint_time.is_some() && history[82].state.roll.is_some() && history[140].soldier.air.is_some());
        compare(tuning, &history, moving, 12);
    }

    #[test]
    fn a_thrown_soldier_slides_and_stands_up_and_the_replay_turns_his_look_as_the_authority_does() {
        run(false, V3::new(9.5, 6.75, 9.5));
    }

    #[test]
    fn a_thrown_soldier_who_recovers_in_the_air_is_replayed_to_the_authority_too() {
        run(true, V3::new(1.5, 14.0, 1.5));
    }

    /// A prediction of the player's 2005 soldier carrying one gun of `fields`.
    fn armed(tuning: Tuning, fields: &[(&str, crate::combat::defs::Js)]) -> ClientPrediction {
        use crate::combat::defs::JsObj;
        use crate::prediction::weapons::Session;
        use std::rc::Rc;
        let mut prediction = ClientPrediction::default();
        prediction.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        prediction.configure_swbf2(tuning).unwrap();
        let def = Rc::new(JsObj { fields: fields.iter().map(|(k, v)| (Rc::from(*k), v.clone())).collect(), def: None });
        prediction.arsenal.defs.set(crate::store::DefId(0), Session::class(def));
        prediction
    }

    /// The arsenal words of a correction: the one gun `weapon`, in hand.
    fn arsenal_words(weapon: &crate::gen::Weapon) -> Vec<f64> {
        arsenal_words_of(std::slice::from_ref(weapon), 0.)
    }

    /// The arsenal words of a correction carrying `weapons`, the primary at `primary` in hand.
    fn arsenal_words_of(weapons: &[crate::gen::Weapon], primary: f64) -> Vec<f64> {
        use crate::gen::{ClientArsenalTail, ClientWeapons, Weapon};
        let mut words = vec![0.; ClientWeapons::WORDS];
        ClientWeapons { count: weapons.len() as u32 }.put(&mut words, &mut Vec::new());
        for weapon in weapons {
            let at = words.len();
            words.resize(at + Weapon::WORDS, 0.);
            weapon.put(&mut words[at..], &mut Vec::new());
        }
        let at = words.len();
        words.resize(at + ClientArsenalTail::WORDS, 0.);
        ClientArsenalTail { primary, secondary: 0., zoom_step: 0., barrels_count: 0 }.put(&mut words[at..], &mut Vec::new());
        words
    }

    const PRESS: usize = THROW_AT + 2;
    const CORRECTED: usize = PRESS + 5;

    // The press: fire pressed on its tick and held from then on.
    fn held_fire(tick: usize) -> (u32, u32) {
        use crate::client::PRIMARY;
        let press = if tick == PRESS { 1 << crate::gen::ClientAction::FirePrimary as u8 } else { 0 };
        (if tick >= PRESS { PRIMARY } else { 0 }, press)
    }

    #[test]
    fn online_held_rifle_fire_draws_inside_the_replayed_cone_after_a_correction() {
        use crate::combat::defs::{Js, JsObj};
        use crate::gen::{ClientShot, Weapon};
        use crate::store::DefId;
        use std::rc::Rc;
        let rifle = [
            ("base", Js::Str("cannon".into())), ("channel", Js::Num(0.)),
            ("ordnance", Js::Obj(Rc::new(JsObj { fields: vec![("base".into(), Js::Str("bolt".into()))], def: None }))),
            ("RoundsPerClip", Js::Num(50.)), ("ShotDelay", Js::Num(0.166)),
            ("YawSpread", Js::Num(0.225)), ("PitchSpread", Js::Num(0.225)),
            ("SpreadThreshold", Js::Num(3.)), ("SpreadLimit", Js::Num(1.25)),
            ("SpreadPerShot", Js::Num(0.75)), ("SpreadRecoverRate", Js::Num(2.)),
        ];
        let tuning = tuning();
        let history = authority(&tuning, None, held_fire);
        let fire = |online, corrected| {
            let (world, mut collision) = floor();
            let mut prediction = armed(tuning, &rifle);
            prediction.set_online_spread(online);
            let mut gun = Weapon::create(DefId(0), &prediction.arsenal.defs, true);
            let from = if corrected {
                // The press is acknowledged. Its seed and cursor are absent
                // from the checkpoint, but ammunition, kick and wait survive.
                replay_with(&mut prediction, &mut collision, world, &history, PRESS - 1, CORRECTED, held_fire, &arsenal_words(&gun));
                gun = prediction.arsenal.weapons[0].clone();
                gun.salvo_seed = None;
                gun.salvo_count = 0.;
                CORRECTED
            } else {
                PRESS - 1
            };
            replay_with(&mut prediction, &mut collision, world, &history, from, PRESS + 111, held_fire, &arsenal_words(&gun));
            let shots = prediction.notices.as_chunks::<{ ClientShot::WORDS + Soldier::WORDS }>().0.iter()
                .map(|words| ClientShot::take(words, &[]))
                .filter(|s| s.tick > CORRECTED as f64)
                .map(|s| (s.tick, [s.yaw.to_degrees(), s.pitch.to_degrees()])).collect::<Vec<_>>();
            (shots, arsenal_words(&prediction.arsenal.weapons[0]))
        };
        let (online, state) = fire(true, true);
        let (local, local_state) = fire(false, true);
        assert_eq!(state, local_state);
        assert_eq!(online, fire(true, false).0);
        assert_eq!(online.len(), 11);
        assert!(local.iter().all(|(_, angles)| *angles == [0.; 2]));
        for (i, (tick, angles)) in online.iter().enumerate() {
            assert_eq!(*tick, (PRESS + (i + 1) * 10) as f64);
            assert_ne!(*angles, [0.; 2]);
            let bound = 0.225 + ((i + 1) as f64 * (0.75 - 2. / 6.) - 3.).clamp(0., 1.25 - 2. / 6.);
            assert!(angles.iter().all(|v| v.abs() <= bound + 1e-9));
        }
        assert!(online.windows(2).all(|pair| pair[0].1 != pair[1].1));
    }

    #[test]
    fn jumping_and_firing_together_predicts_only_a_held_shot_on_landing() {
        use crate::combat::defs::Js;
        use crate::gen::{ClientAction, ClientShot, Weapon};
        fn jump_and_hold(tick: usize) -> (u32, u32) {
            let (held, press) = held_fire(tick);
            let jump = if tick == PRESS { 1 << ClientAction::Jump as u8 } else { 0 };
            (held, press | jump)
        }
        fn jump_and_tap(tick: usize) -> (u32, u32) {
            if tick > PRESS { idle(tick) } else { jump_and_hold(tick) }
        }
        let tuning = tuning();
        let history = authority(&tuning, None, jump_and_hold);
        assert_eq!(history[PRESS].soldier.air, Some(crate::gen::Air::Jump));
        let landed = (PRESS + 1..RUN).find(|&t| history[t].soldier.air.is_none()).unwrap();
        let rifle = [("base", Js::Str("cannon".into())), ("channel", Js::Num(0.0)), ("TriggerSingle", Js::Num(1.0)),
            ("RoundsPerClip", Js::Num(2.0)), ("ammo", Js::Num(2.0)), ("ShotDelay", Js::Num(0.1))];
        for (script, to, fires) in [(jump_and_hold as Script, landed - 1, false), (jump_and_tap, landed, false), (jump_and_hold, landed, true)] {
            let (world, mut collision) = floor();
            let mut prediction = armed(tuning, &rifle);
            let gun = Weapon::create(crate::store::DefId(0), &prediction.arsenal.defs, true);
            let words = arsenal_words(&gun);
            replay_with(&mut prediction, &mut collision, world, &history, PRESS - 1, to, script, &words);
            assert_eq!(prediction.arsenal.weapons[0].clip, gun.clip - f64::from(fires) * gun.per_shot);
            assert_eq!(prediction.notices.is_empty(), !fires);
            if fires {
                assert_eq!(ClientShot::take(&prediction.notices, &[]).tick, landed as f64);
            }
        }
    }

    // The case the waiting press rides the correction for: the authority throws the
    // soldier (a blast his prediction has not seen) and his press lands in the
    // tumble, so it waits there while he holds the button; his prediction, which had
    // him free, spent it on a round the battle never fires. The first correction it
    // gets is of a tick after the press, the press acknowledged: the prediction takes
    // the waiting press from it and fires when the battle does, the first tick the
    // soldier may fire again plus the launcher's wind-up. Without it the round is lost.
    #[test]
    fn a_press_waiting_in_the_authoritys_correction_fires_when_the_battle_fires_it() {
        use crate::combat::defs::Js;
        use crate::gen::Weapon;
        let tuning = tuning();
        // The authority's movement, and the ticks his guns are free.
        let history = authority(&tuning, Some(V3::new(9.5, 6.75, 9.5)), idle);
        let free_from = {
            let (world, mut collision) = floor();
            let mut movement = MovementOwner::new();
            movement.select_family(GameFamily::Swbf2).unwrap();
            // This owner gives the body a mover of its own.
            let mut soldier = Soldier { mover: class().mover, ..history[CORRECTED].soldier.clone() };
            let mut state = history[CORRECTED].state;
            (CORRECTED + 1..RUN).find(|_| {
                let (input, actions) = input_of(0, 0);
                tick_soldier_in(&mut movement, &mut collision, &mut soldier, &input, DT, world as usize, -1,
                    Some(Step { actions, tuning: &tuning, state: &mut state, override_: None })).unwrap()
            }).expect("he may fire again")
        };
        assert!(history[PRESS].soldier.air == Some(crate::gen::Air::Thrown), "the press lands in the throw");
        let launcher = [("base", Js::Str("launcher".into())), ("channel", Js::Num(0.0)), ("TriggerSingle", Js::Num(1.0)),
            ("InitialSalvoDelay", Js::Num(0.25)), ("ShotDelay", Js::Num(0.0)), ("RoundsPerClip", Js::Num(1.0)), ("ReloadTime", Js::Num(4.0)),
            ("ammo", Js::Num(8.0))];
        let fired = |to: usize| {
            let (world, mut collision) = floor();
            let mut prediction = armed(tuning, &launcher);
            let gun = Weapon::create(crate::store::DefId(0), &prediction.arsenal.defs, true);
            let words = arsenal_words(&gun);
            // His own frame from before the throw: free, he spends the press on a round.
            replay_with(&mut prediction, &mut collision, world, &history, THROW_AT - 1, CORRECTED + 4, held_fire, &words);
            assert!(prediction.arsenal.weapons[0].busy() || prediction.arsenal.weapons[0].clip < 1.0, "his prediction spent the press");
            // The authority's correction of a tick after the press: thrown, the gun
            // untouched, the press waiting.
            let mut waiting = history.iter().map(|t| t.bytes.clone()).collect::<Vec<_>>();
            let mut own = crate::wire::store_own::Capture::new(&crate::combat::defs::WeaponDefs::default());
            own.foot_swbf2(&UnitBody::Soldier(history[CORRECTED].soldier.clone()), &history[CORRECTED].state, [true, false], None).unwrap();
            waiting[CORRECTED] = own.body.value.clone();
            let corrected: Vec<Tick> = history.iter().zip(waiting).map(|(t, bytes)| Tick { soldier: t.soldier.clone(), state: t.state, bytes }).collect();
            replay_with(&mut prediction, &mut collision, world, &corrected, CORRECTED, to, held_fire, &words);
            prediction.arsenal.weapons[0].clip < 1.0
        };
        assert!(!fired(free_from + 14), "not before the wind-up after he is free");
        assert!(fired(free_from + 15), "the round leaves when the battle's does");
    }

    // A 2005 soldier may not start a reload in a lock (`reload_allowed`, the battle's
    // rule): a reload pressed on a tick his replay begins locked is let go, as the
    // battle lets it go, and his half-spent rifle stays as it was. Free, it reloads.
    #[test]
    fn a_reload_pressed_in_a_lock_is_let_go_in_the_prediction_as_in_the_battle() {
        use crate::combat::defs::Js;
        use crate::gen::Weapon;
        let tuning = tuning();
        let history = authority(&tuning, Some(V3::new(9.5, 6.75, 9.5)), idle);
        let rifle = [("base", Js::Str("cannon".into())), ("channel", Js::Num(0.0)), ("RoundsPerClip", Js::Num(10.0)),
            ("ammo", Js::Num(30.0)), ("ReloadTime", Js::Num(2.0))];
        let reloads = |from: usize| {
            let (world, mut collision) = floor();
            let mut prediction = armed(tuning, &rifle);
            // Four of its ten rounds left (a clip counts in clips).
            let mut gun = Weapon::create(crate::store::DefId(0), &prediction.arsenal.defs, true);
            gun.clip = 0.4;
            let reload: Script = |_| (0, 1 << crate::gen::ClientAction::Reload as u8);
            replay_with(&mut prediction, &mut collision, world, &history, from, from + 1, reload, &arsenal_words(&gun));
            prediction.arsenal.weapons[0].reloading()
        };
        let locked = (THROW_AT + 1..RUN - 1).find(|&t| history[t].soldier.lock > 0.0).expect("the soldier gets up in a lock");
        assert!(!reloads(locked), "a reload pressed in the lock is let go");
        assert!(reloads(RUN - 2), "free, the same press reloads");
    }
}

// Own-hero melee prediction runs the same combo state machine as the authority,
// reconciling against already-published `0x0205` poses at 20 Hz with zero wire
// changes, and exposes `check_found` even when a correction has zero pending commands.
mod melee_prediction {
    use super::*;
    use crate::client::{ClientPrediction, Swbf2MeleeAuthority};
    use crate::combat::combo::{
        step_soldier_combo_and_move_carrying, ComboButton, ComboMachine, ComboState,
        WeaponMeleeSpec, COMBO_ANIM_FPS,
    };
    use crate::gen::{ClientCommand, ClientFrame, ClientHeld, ClientLook, ClientResult};
    use crate::units::infantry::{Controls, LifeButtons};
    use crate::wire::melee::MeleePose;

    const RUN: usize = 96;
    const LOOK_X: f64 = 4.0;

    fn machine() -> ComboMachine {
        ComboMachine::from_json_value(
            &crate::test_json(r#"{
                "nameHash": "b7c9d103",
                "states": [
                    {
                        "name": "IDLE",
                        "children": [
                            { "key": "Duration", "values": [0.0] },
                            { "key": "TurnFactor", "values": [1.0] },
                            {
                                "key": "Transition",
                                "values": ["LUNGE_A"],
                                "children": [{ "key": "If", "children": [{ "key": "Button", "values": ["Fire", "Press"] }] }]
                            }
                        ]
                    },
                    {
                        "name": "LUNGE_A",
                        "children": [
                            { "key": "Duration", "values": [0.35] },
                            { "key": "TurnFactor", "values": [0.35] },
                            { "key": "InputLock", "values": ["Thrust", "Strafe"] },
                            { "key": "AnimatedMove", "children": [{ "key": "VelocityZ", "values": [11.5] }] },
                            {
                                "key": "Transition",
                                "values": ["LUNGE_B"],
                                "children": [
                                    {
                                        "key": "If",
                                        "children": [
                                            { "key": "Break", "values": [0.15] },
                                            { "key": "Button", "values": ["Fire", "Press"] }
                                        ]
                                    }
                                ]
                            },
                            { "key": "Transition", "values": ["IDLE"] }
                        ]
                    },
                    {
                        "name": "LUNGE_B",
                        "children": [
                            { "key": "Duration", "values": [0.30] },
                            { "key": "TurnFactor", "values": [0.45] },
                            { "key": "InputLock", "values": ["Thrust", "Strafe"] },
                            { "key": "AnimatedMove", "children": [{ "key": "VelocityZ", "values": [9.0] }] },
                            { "key": "Transition", "values": ["IDLE"] }
                        ]
                    }
                ]
            }"#),
            &WeaponMeleeSpec::default(),
            COMBO_ANIM_FPS,
            |_| None,
        )
        .unwrap()
    }

    fn script(tick: usize) -> (u32, Controls) {
        let forward = 1u32 << ClientHeld::Forward as u8;
        let primary = 1u32 << ClientHeld::Primary as u8;
        let press = tick == 10 || tick == 24;
        let fire = ComboButton::Fire.bit();
        let held = forward | if press { primary } else { 0 };
        let controls = Controls {
            melee_held: if press { fire } else { 0 },
            melee_pressed: if press { fire } else { 0 },
            ..Controls::default()
        };
        (held, controls)
    }

    struct AuthTick {
        soldier: Soldier,
        bytes: Vec<u8>,
        pose: MeleePose,
    }

    fn run_authority(tuning: &Tuning, m: &ComboMachine) -> Vec<AuthTick> {
        run_authority_by(tuning, m, RUN, script)
    }

    /// The authority's soldier and combo for `run` ticks of `script`.
    fn run_authority_by(tuning: &Tuning, m: &ComboMachine, run: usize, script: fn(usize) -> (u32, Controls)) -> Vec<AuthTick> {
        let (world, mut collision) = floor();
        let mut movement = MovementOwner::new();
        movement.select_family(GameFamily::Swbf2).unwrap();
        let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], ..class() };
        let mut state = State::new(tuning);
        let mut combo = ComboState::new(m);
        let mut buttons = LifeButtons::default();
        let mut out = Vec::with_capacity(run);
        for tick in 0..run {
            let turn = crate::units::infantry::look_turn_scale(
                tuning.turn_scales(),
                soldier.posture,
                soldier.air,
                state.sprint_time.is_some(),
                state.roll.is_some(),
                state.is_tumble_look(),
                m.active_turn_factor(&combo),
            );
            soldier.look_raw_scaled(LOOK_X, 0.0, 1.0, false, turn);
            let (held, controls) = script(tick);
            let forward = f64::from(held & (1 << ClientHeld::Forward as u8) != 0);
            let input = MoveInput { forward, ..MoveInput::default() };
            let base = crate::units::soldier::profile_input(&input, true);
            let cmd = buttons.input(controls, base.forward, base.right);
            let body = crate::units::soldier::body_facts(&soldier);
            state.end_windows_the_body_left(body);
            crate::units::soldier::prepare_in(&mut movement, &mut soldier, world as usize);
            let mover_id = soldier.mover as u32;
            crate::units::soldier::load_body(movement.mover(mover_id), &soldier, -1);
            let actions = Actions { sprint: controls.sprint, roll: controls.roll, ai: false };
            let (res, _) = movement
                .with_soldier_scene(&mut collision, mover_id, |mover, scene| {
                    step_soldier_combo_and_move_carrying(
                        m, &mut combo, &cmd, mover, &mut state, tuning, &base, actions, scene, DT, false,
                    )
                })
                .unwrap();
            crate::units::soldier::store_body(&mut soldier, movement.mover(mover_id), DT);
            let state_def = &m.states[combo.state.0 as usize];
            let clip_len = state_def
                .animation
                .and_then(|c| m.animations.get(c.0 as usize))
                .map_or(0.0, |a| a.duration_secs);
            let origin = tick as f64 - combo.eval_time * 60.0;
            let pose = MeleePose {
                state: combo.state.0,
                origin,
                clip_len,
                loop_mode: state_def.loop_mode,
                blades_off: combo.blades_off_mask,
                swing_turn: res.swing_turn,
                reaction: None,
            };
            out.push(AuthTick {
                bytes: own_bytes(&soldier, &state),
                soldier: soldier.clone(),
                pose,
            });
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn step_client(
        prediction: &mut ClientPrediction,
        collision: &mut collision::State,
        world: u32,
        history: &[AuthTick],
        from: usize,
        to: usize,
        check_tick: usize,
        authority: Option<Swbf2MeleeAuthority>,
    ) -> ClientResult {
        step_client_by(prediction, collision, world, history, from, to, check_tick, authority, script)
    }

    /// [`step_client`] with the client's own commands from `script`.
    #[allow(clippy::too_many_arguments)]
    fn step_client_by(
        prediction: &mut ClientPrediction,
        collision: &mut collision::State,
        world: u32,
        history: &[AuthTick],
        from: usize,
        to: usize,
        check_tick: usize,
        authority: Option<Swbf2MeleeAuthority>,
        script: fn(usize) -> (u32, Controls),
    ) -> ClientResult {
        let mut words = vec![0.; ClientFrame::WORDS + Soldier::WORDS];
        let soldier = history[from].soldier.clone();
        soldier.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
        let bytes = &history[from].bytes;
        let correction_at = words.len() as u32;
        for chunk in bytes.chunks(4) {
            let mut padded = [0; 4];
            padded[..chunk.len()].copy_from_slice(chunk);
            words.push(u32::from_le_bytes(padded).into());
        }
        let weapons_at = words.len() as u32;
        words.extend([0., 0., 0., 0., 0.]);
        let looks_at = words.len();
        for _ in from + 1..=to {
            let at = words.len();
            words.resize(at + ClientLook::WORDS, 0.);
            ClientLook { x: LOOK_X, y: 0.0 }.put(&mut words[at..], &mut Vec::new());
        }
        let commands_at = words.len() as u32;
        let mut cmd_controls = Vec::with_capacity(to.saturating_sub(from));
        for (n, tick) in (from + 1..=to).enumerate() {
            let at = words.len();
            words.resize(at + ClientCommand::WORDS, 0.);
            let (held, controls) = script(tick);
            cmd_controls.push(controls);
            ClientCommand {
                tick: tick as f64,
                sequence: tick as f64,
                generation: 1.,
                sent: true,
                held,
                look_at: (looks_at + n * ClientLook::WORDS) as u32,
                look_count: 1,
                ..Default::default()
            }
            .put(&mut words[at..], &mut Vec::new());
        }
        let (from_held, from_controls) = script(from);
        let frame = ClientFrame {
            epoch: 1.,
            identity: 1.,
            generation: 1.,
            source: 1.,
            movement: true,
            world,
            ignored: -1.,
            authority_tick: from as f64,
            check_tick: check_tick as f64,
            held: from_held,
            actor_at: ClientFrame::WORDS as u32,
            actor_words: Soldier::WORDS as u32,
            correction_at,
            correction_bytes: bytes.len() as u32,
            weapons_at,
            weapons_words: 5,
            commands_at,
            commands_count: (to - from) as u32,
            mouse_scale: 1.,
            ..Default::default()
        };
        frame.put(&mut words, &mut Vec::new());
        prediction.set_swbf2_frame_inputs(from_controls, &cmd_controls, authority);
        prediction.predict_session(&words, collision).unwrap();
        ClientResult::take(&prediction.output, &[])
    }

    #[test]
    fn own_hero_lunge_and_combo_chain_match_authority_bit_for_bit_at_20hz_summary() {
        let tuning = tuning();
        let m = machine();
        let history = run_authority(&tuning, &m);
        // Confirm the authority actually chained IDLE -> LUNGE_A -> LUNGE_B -> IDLE.
        assert_eq!(history[9].pose.state, 0);
        assert_eq!(history[10].pose.state, 1);
        assert_eq!(history[24].pose.state, 2);
        assert_eq!(history[RUN - 1].pose.state, 0);

        let (world, mut collision) = floor();
        for delay in [6usize, 12] {
            let mut pred = ClientPrediction::default();
            pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
            pred.configure_swbf2(tuning).unwrap();
            pred.configure_swbf2_melee(Some(m.clone()));

            // Unpredicted baseline (no melee machine) to confirm the scenario genuinely needs prediction.
            let mut unpred = ClientPrediction::default();
            unpred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
            unpred.configure_swbf2(tuning).unwrap();
            let mut max_unpred_err = 0.0f64;

            for to in delay..RUN {
                let from = to - delay;
                // Simulate 20 Hz BNS1 summary arriving every 3 ticks (at or behind authority_tick).
                let summary_tick = (from / 3) * 3;
                let auth = Swbf2MeleeAuthority {
                    summary_tick: summary_tick as f64,
                    melee: Some(history[summary_tick].pose),
                    own: None,
                    choked: false,
                    saber_locked: false,
                };
                step_client(&mut pred, &mut collision, world, &history, from, to, to, Some(auth));
                let UnitBody::Soldier(s) = &pred.actor.unit.soldier else { unreachable!() };
                assert_eq!(
                    bits(s),
                    bits(&history[to].soldier),
                    "tick {to}, delay {delay}, auth state {}",
                    history[to].pose.state
                );
                let pm = pred.swbf2_melee().expect("predicted melee");
                assert_eq!(pm.state, history[to].pose.state, "combo state mismatch at tick {to}");
                assert!(
                    v8math::abs(pm.anim_time - history[to].pose.anim_time(to as f64)) < 1e-6,
                    "anim_time mismatch at tick {to}: {} vs {}",
                    pm.anim_time,
                    history[to].pose.anim_time(to as f64)
                );

                step_client(&mut unpred, &mut collision, world, &history, from, to, to, None);
                let UnitBody::Soldier(u) = &unpred.actor.unit.soldier else { unreachable!() };
                let dx = u.position[0] - history[to].soldier.position[0];
                let dz = u.position[2] - history[to].soldier.position[2];
                max_unpred_err = v8math::max(max_unpred_err, v8math::sqrt(dx * dx + dz * dz));
            }
            assert!(
                max_unpred_err > 0.4,
                "expected unpredicted melee lunge error > 0.4 m at delay {delay}, got {max_unpred_err}"
            );
        }
    }

    #[test]
    fn reconciliation_tolerates_one_tick_late_click_and_resets_on_server_rejection() {
        let tuning = tuning();
        let m = machine();
        let history = run_authority(&tuning, &m);
        let (world, mut collision) = floor();
        let mut pred = ClientPrediction::default();
        pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        pred.configure_swbf2(tuning).unwrap();
        pred.configure_swbf2_melee(Some(m));

        // Seed normal prediction through tick 14 (swing started on tick 10).
        for to in 6..=16 {
            let from = to - 6;
            let auth = Swbf2MeleeAuthority {
                summary_tick: from as f64,
                melee: Some(history[from].pose),
                own: None,
                choked: false,
                saber_locked: false,
            };
            step_client(&mut pred, &mut collision, world, &history, from, to, to, Some(auth));
        }
        assert_eq!(pred.swbf2_melee().unwrap().state, 1);

        // Now simulate a 1-tick late server swing where BNS1(tick 10) still showed IDLE,
        // arriving alongside BNO1(tick 11): client must NOT flicker back to IDLE.
        let stale_idle = Swbf2MeleeAuthority {
            summary_tick: 10.0,
            melee: Some(history[9].pose),
            own: None,
            choked: false,
            saber_locked: false,
        };
        step_client(&mut pred, &mut collision, world, &history, 11, 17, 17, Some(stale_idle));
        assert_eq!(
            pred.swbf2_melee().unwrap().state,
            1,
            "boundary 1-tick lag on stale BNS1 must not drop an active predicted swing"
        );

        // Next BNS1 at tick 13 still says IDLE (server genuinely rejected the swing):
        // client must reconcile back to IDLE.
        let rejected = Swbf2MeleeAuthority {
            summary_tick: 13.0,
            melee: Some(history[9].pose),
            own: None,
            choked: false,
            saber_locked: false,
        };
        step_client(&mut pred, &mut collision, world, &history, 13, 19, 19, Some(rejected));
        assert_eq!(
            pred.swbf2_melee().unwrap().state,
            0,
            "persistent server IDLE past the boundary window must reconcile back to IDLE"
        );
    }

    #[test]
    fn zero_pending_command_correction_reports_check_position_for_smoothing() {
        let tuning = tuning();
        let m = machine();
        let history = run_authority(&tuning, &m);
        let (world, mut collision) = floor();
        let mut pred = ClientPrediction::default();
        pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        pred.configure_swbf2(tuning).unwrap();
        pred.configure_swbf2_melee(Some(m));

        // First frame at tick 12 with 0 pending commands (`from == to == check_tick`).
        let first = step_client(&mut pred, &mut collision, world, &history, 12, 12, 12, None);
        assert!(first.check_found);
        assert_eq!(first.check_position, history[12].soldier.position);

        // Advance with a new authority tick and check_tick == authority_tick (0 pending commands).
        let next = step_client(&mut pred, &mut collision, world, &history, 13, 13, 13, None);
        assert!(next.check_found);
        assert_eq!(next.check_position, history[13].soldier.position);
    }

    /// The 2005 guard: IDLE enters DEFLECT on a block press; DEFLECT loops its block clip and leaves on a
    /// second press from 20 combo frames on, or at empty energy.
    fn guard_machine() -> ComboMachine {
        ComboMachine::from_json_value(
            &crate::test_json(r#"{
                "nameHash": "9e1d4c02",
                "states": [
                    {
                        "name": "IDLE",
                        "children": [
                            { "key": "Duration", "values": [0.0] },
                            {
                                "key": "Transition",
                                "values": ["DEFLECT"],
                                "children": [{ "key": "If", "children": [
                                    { "key": "Break" },
                                    { "key": "Energy", "values": [">=", 2.5] },
                                    { "key": "Button", "values": ["FireSecondary", "Press"] }
                                ] }]
                            }
                        ]
                    },
                    {
                        "name": "DEFLECT",
                        "children": [
                            { "key": "Animation", "values": ["stand_block_idle"], "children": [{ "key": "Loop" }] },
                            { "key": "Duration", "values": [0.0] },
                            { "key": "EnergyRestoreRate", "values": [-10.0] },
                            { "key": "Deflect", "children": [{ "key": "DeflectAngle", "values": [-110.0, 110.0] }] },
                            {
                                "key": "Transition",
                                "values": ["IDLE"],
                                "children": [
                                    { "key": "If", "children": [{ "key": "Break" }, { "key": "Energy", "values": ["<=", 0.0] }] },
                                    { "key": "Or", "children": [
                                        { "key": "Break", "values": [20.0, "Frames"] },
                                        { "key": "Button", "values": ["FireSecondary", "Press"] }
                                    ] }
                                ]
                            }
                        ]
                    }
                ]
            }"#),
            &WeaponMeleeSpec::default(),
            COMBO_ANIM_FPS,
            |name| (name == "stand_block_idle").then_some(2.0),
        )
        .unwrap()
    }

    /// A tap of block with the hold-to-block setting: down on tick `at`, up after it.
    fn tap_at(at: usize, tick: usize) -> (u32, Controls) {
        let down = tick == at;
        (0, Controls { block: down, block_pressed: down, hold_to_block: true, ..Controls::default() })
    }

    fn client_tap(tick: usize) -> (u32, Controls) {
        tap_at(10, tick)
    }

    fn server_tap(tick: usize) -> (u32, Controls) {
        tap_at(12, tick)
    }

    /// Online, a block tap the server takes two ticks after the client predicted it: the client starts its guard
    /// two ticks early, and the server's corrections (20 Hz snapshots) bring the guard's clock (a looping state)
    /// to the server's, so the guard ends on the server's tick, neither early nor dropped and raised again.
    #[test]
    fn a_predicted_guard_takes_the_servers_clock_from_a_correction_and_ends_on_its_tick() {
        const RUN: usize = 120;
        let tuning = tuning();
        let m = guard_machine();
        let history = run_authority_by(&tuning, &m, RUN, server_tap);
        let deflect = |s: u16| m.states[usize::from(s)].deflect.is_some();
        let server: Vec<bool> = history.iter().map(|t| deflect(t.pose.state)).collect();
        assert_eq!(server.iter().position(|&g| g), Some(12));
        assert_eq!(server.iter().rposition(|&g| g), Some(51), "the minimum, 20 combo frames");
        let (world, mut collision) = floor();
        for delay in [4usize, 7] {
            let mut pred = ClientPrediction::default();
            pred.configure_actor_for_family(&[0.0], GameFamily::Swbf2).unwrap();
            pred.configure_swbf2(tuning).unwrap();
            pred.configure_swbf2_melee(Some(m.clone()));
            let mut drawn = [false; RUN];
            for (to, drawn_at) in drawn.iter_mut().enumerate().skip(delay) {
                let from = to - delay;
                // 20 Hz BNS1 summaries, at or behind the authority tick.
                let summary_tick = (from / 3) * 3;
                let auth = Swbf2MeleeAuthority {
                    summary_tick: summary_tick as f64,
                    melee: Some(history[summary_tick].pose),
                    own: None,
                    choked: false,
                    saber_locked: false,
                };
                step_client_by(&mut pred, &mut collision, world, &history, from, to, to, Some(auth), client_tap);
                *drawn_at = deflect(pred.swbf2_melee().unwrap().state);
            }
            assert!(drawn[10], "delay {delay}: the client guards from its own tap");
            // Once a correction carries the server's guard, the client draws it tick for tick, to its end.
            for (t, (drawn_at, server_at)) in drawn.iter().zip(&server).enumerate().skip(12 + delay + 3) {
                assert_eq!(drawn_at, server_at, "delay {delay}, tick {t}: drawn 40..60 {:?}", &drawn[40..60]);
            }
        }
    }
}

// A 2005 detpack, the battle's way and the own prediction's way, tick by tick: a
// held throw, a detonation click, a tap throw and another detonation click. Both
// throw the same packs on the same ticks, a detonation click throws no pack (the
// original's rule), and a prediction restored from the battle's weapon at any tick
// replays to the battle's weapon.
mod detpack {
    use super::DT;
    use crate::combat::defs::{Js, JsObj, WeaponClass, WeaponDefs};
    use crate::combat::weapons::{Admission, Aim, Arsenal, ArsenalInput, Shot, ShotKind, Trigger, WeaponDraws};
    use crate::gen::Weapon;
    use crate::prediction::weapons::Session;
    use crate::store::DefId;
    use bfe_family::GameFamily;
    use std::rc::Rc;

    const RUN: usize = 330;

    struct Draws;
    impl WeaponDraws for Draws {
        fn draw(&mut self, _: u32) -> f64 { 0.5 }
        fn legacy(&mut self, _: u32) -> f64 { 0.5 }
        fn seeded(&mut self, _: f64, _: f64) {}
        fn admit(&mut self, _: u32) -> Admission { Admission::Yes }
        fn record_weapon_fault(&mut self, detail: &'static str) { panic!("weapon input fault: {detail}") }
    }

    fn def() -> Rc<JsObj> {
        let fields = [
            ("base", Js::Str("detonator".into())), ("channel", Js::Num(1.0)), ("OffhandWeapon", Js::Num(1.0)),
            ("TriggerAll", Js::Num(1.0)), ("MaxPressedTime", Js::Num(0.5)), ("InitialSalvoDelay", Js::Num(0.25)),
            ("ShotDelay", Js::Num(1.0)), ("RoundsPerClip", Js::Num(1.0)), ("ammo", Js::Num(4.0)), ("ReloadTime", Js::Num(0.0)),
        ];
        Rc::new(JsObj { fields: fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect(), def: None })
    }

    /// The secondary button at a tick: (pressed this tick, held).
    fn button(tick: usize) -> (bool, bool) {
        let down = |from: usize, to: usize| (from..to).contains(&tick);
        // Held throw (0.5 s), detonation click (0.1 s), tap throw, detonation click.
        let held = down(10, 40) || down(110, 116) || down(170, 176) || down(260, 266);
        (held && [10, 110, 170, 260].contains(&tick), held)
    }

    struct Tick { weapon: Weapon, shot: bool, detonated: bool }

    /// The battle: the world's packs set the weapon's deployed flag, a press with
    /// packs out sets them off and is spent, then the arsenal's 2005 step.
    fn authority() -> Vec<Tick> {
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new_for_family(GameFamily::Swbf2, def()));
        let mut weapons = vec![Weapon::create(DefId(0), &defs, true)];
        let mut selected = [0.0, 0.0];
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let mut packs = 0;
        let mut history = Vec::new();
        for tick in 0..RUN {
            let (pressed, held) = button(tick);
            let mut input = ArsenalInput { primary: Trigger::default(), secondary: Trigger { pressed, held, seed: None, late: 0.0 }, reload: false };
            weapons[0].deployed = packs > 0;
            let detonated = pressed && packs > 0;
            if detonated {
                packs = 0;
                weapons[0].deployed = false;
                input.secondary = Trigger::default();
            }
            let mut out: Vec<Shot> = Vec::new();
            Arsenal { weapons: &mut weapons, selected: &mut selected }
                .update_for_family(&defs, GameFamily::Swbf2, DT, &input, &aim, false, &mut Draws, &mut out);
            let shot = out.iter().any(|s| matches!(s.kind, ShotKind::Round { .. }));
            packs += u32::from(shot);
            history.push(Tick { weapon: weapons[0].clone(), shot, detonated });
        }
        history
    }

    /// The own prediction from `weapon`, stepping ticks `first..`, through the prediction
    /// session's own step (its input words, its class reading).
    fn predict(weapon: Weapon, first: usize) -> Vec<Tick> {
        let mut session = Session::default();
        session.soldier_abilities = true;
        session.defs.set(DefId(0), Session::class(def()));
        session.weapons = vec![weapon];
        let mut history = Vec::new();
        for tick in first..RUN {
            let (pressed, held) = button(tick);
            let deployed = session.weapons[0].deployed;
            let mut input = vec![0.; 23];
            (input[0], input[1], input[4], input[5], input[14]) = (7., 1., f64::from(u8::from(pressed)), f64::from(u8::from(held)), -1.);
            session.input = input;
            session.run(2).unwrap();
            let shot = session.shots.iter().any(|s| matches!(s.kind, ShotKind::Round { .. }));
            history.push(Tick { weapon: session.weapons[0].clone(), shot, detonated: pressed && deployed });
        }
        history
    }

    // The battle sets the deployed flag at the start of a tick from its world, the
    // prediction at the end of the throw tick from its own shot: the flag is
    // compared where both decide with it (`detonated`), the rest field by field.
    fn same(a: &Weapon, b: &Weapon) -> bool {
        Weapon { deployed: false, ..a.clone() } == Weapon { deployed: false, ..b.clone() }
    }

    #[test]
    fn a_detpack_is_predicted_as_the_battle_throws_and_detonates_it() {
        let truth = authority();
        let thrown: Vec<usize> = (0..RUN).filter(|&t| truth[t].shot).collect();
        let detonated: Vec<usize> = (0..RUN).filter(|&t| truth[t].detonated).collect();
        // Two packs: the held throw leaves 0.25 s after the release, the tap
        // throw likewise; the detonation clicks throw nothing.
        assert!(thrown.len() == 2 && (54..=56).contains(&thrown[0]) && (190..=192).contains(&thrown[1]), "{thrown:?}");
        assert_eq!(detonated, [110, 260], "{detonated:?}");
        let start = Weapon::create(DefId(0), &{
            let mut defs = WeaponDefs::default();
            defs.set(DefId(0), WeaponClass::new_for_family(GameFamily::Swbf2, def()));
            defs
        }, true);
        // From the start, and restored from the battle's weapon at ticks inside
        // the hold, in the throw, with a pack out, on and after each detonation.
        let mut runs = vec![(start, 0)];
        runs.extend([20, 45, 60, 110, 112, 150, 175, 195, 262].map(|t| (truth[t].weapon.clone(), t + 1)));
        for (weapon, first) in runs {
            for (at, tick) in (first..RUN).zip(predict(weapon, first)) {
                assert!(same(&tick.weapon, &truth[at].weapon), "from {first}, tick {at}: {:?} vs {:?}", tick.weapon, truth[at].weapon);
                assert_eq!((tick.shot, tick.detonated), (truth[at].shot, truth[at].detonated), "from {first}, tick {at}");
            }
        }
    }
}

// Stairs whose collision is a ramp of faces, as Jabba's Palace's: flat ground to
// z = 0, a 1 in 4 face, a 1 in 2 face and a flat top 2.75 m up.
fn faceted_stairs() -> (u32, collision::State) {
    let ground = vec![-200., 0., -200., 200., 0., -200., 200., 0., 0., -200., 0., 0.];
    let face = |z0: f32, y0: f32, z1: f32, y1: f32| [-6., y0, z0, 6., y0, z0, 6., y1, z1, -6., y1, z1];
    let positions: Vec<f32> = [face(0., 0., 3., 0.75), face(3., 0.75, 7., 2.75), face(7., 2.75, 30., 2.75)].concat();
    let quad = [0, 2, 1, 0, 3, 2];
    let indices: Vec<u32> = (0..3u32).flat_map(|q| quad.map(|i| q * 4 + i)).collect();
    let ground_indices = quad.to_vec();
    let buildings = build(Positions::F32(&positions), &indices);
    let terrain = build(Positions::F32(&ground), &ground_indices);
    let map = MapCollision {
        tri_bounds: triangle_bounds(&positions, &indices),
        grid: Some(TriangleGrid::new(&ground, &ground_indices).expect("fixture terrain")),
        positions: positions.into(),
        indices: indices.into(),
        polygons: vec![0, 0, 1, 1, 2, 2].into(),
        terrain_positions: ground.into(),
        terrain_indices: ground_indices.into(),
        masks: Vec::<u8>::new().into(),
        has_terrain: true,
        kill_y: -200.,
    };
    let mut installed = collision::CollisionOwner::new();
    let world = installed.native_install(&map, &buildings, Some(&terrain)).unwrap().world;
    (world, installed.state)
}

// Walking onto the stairs and rolling up them climbs them; a client that restores
// the soldier from any tick (walking, mid-roll where the faces meet, after) replays
// to the authority's exact bits.
#[test]
fn a_roll_up_stairs_replays_to_the_authority_exactly() {
    const RUN: usize = 110;
    let command = |tick: usize| (MoveInput { forward: 1.0, ..MoveInput::default() },
        Actions { roll: tick == 30, ..Actions::default() });
    let tuning = tuning();
    let (world, mut collision) = faceted_stairs();
    let mut movement = MovementOwner::new();
    movement.select_family(GameFamily::Swbf2).unwrap();
    let start = [0.0, 0.0, -2.0];
    let mut soldier = Soldier { grounded: true, normal: [0.0, 1.0, 0.0], position: start, settled: start, previous: start, ..class() };
    let mut state = State::new(&tuning);
    let mut history = Vec::new();
    for tick in 0..RUN {
        let (input, actions) = command(tick);
        tick_soldier_in(&mut movement, &mut collision, &mut soldier, &input, DT, world as usize, -1,
            Some(Step { actions, tuning: &tuning, state: &mut state, override_: None })).unwrap();
        history.push(Step0 { bytes: own_bytes(&soldier, &state), soldier: soldier.clone(), state });
    }
    let rolling: Vec<usize> = (0..RUN).filter(|&t| history[t].state.roll.is_some()).collect();
    assert!(rolling.len() > 20, "the roll runs: {rolling:?}");
    let (first, last_roll) = (&history[rolling[0]].soldier, &history[*rolling.last().unwrap()].soldier);
    assert!(last_roll.position[1] - first.position[1] > 1.5, "the roll climbs the stairs: {:?} to {:?}", first.position, last_roll.position);
    // Where the two faces meet (z = 3) the roll is on its way up.
    let crease = rolling.iter().copied().find(|&t| history[t].soldier.position[2] > 3.0).expect("the roll reaches the faces' meeting line");
    let last = history.last().unwrap();
    assert!(last.soldier.position[1] > 2.7, "on the top: {:?}", last.soldier.position);
    let (world, mut collision) = faceted_stairs();
    for from in [5, 20, 29, 30, 31, crease - 1, crease, crease + 1, *rolling.last().unwrap(), 100] {
        let mut actor = Session::default();
        actor.configure_for_family(&[0.0], GameFamily::Swbf2).unwrap();
        actor.unit.soldier = UnitBody::Soldier(class());
        let mut swbf2 = (tuning, State::new(&tuning));
        restore_swbf2(&mut actor.unit.soldier, &history[from].bytes, &mut swbf2).unwrap();
        for tick in from + 1..RUN {
            let (input, actions) = command(tick);
            actor.unit.input = input;
            actor.step(&mut collision, world as usize, -1, &[], DT, (0.0, V3::ZERO, false), true, false, false,
                false, false, false, 0.0, Some(Step { actions, tuning: &swbf2.0, state: &mut swbf2.1, override_: None })).unwrap();
        }
        let UnitBody::Soldier(s) = &actor.unit.soldier else { unreachable!() };
        assert_eq!(bits(s), bits(&last.soldier), "replay from tick {from}");
        let mut continuation = Vec::new();
        capture_swbf2(&actor.unit.soldier, &mut continuation, &swbf2.1, [false; 2]).unwrap();
        assert_eq!(continuation, last.bytes, "continuation from tick {from}");
    }
}
