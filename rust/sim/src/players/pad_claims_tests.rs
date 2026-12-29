//! On foot a gamepad may refine travel. A client that claims every button
//! down and both sticks deflected gets no change to aim, actions or fire.
use crate::client::{FORWARD, RIGHT};
use crate::gen::{IfEdge, MoveInput, Unit};
use crate::players::commands::{apply, Command};
use crate::players::owner::{Player, Players, Swbf2Names};
use crate::units::infantry::Controls;
use bfe_family::GameFamily;

/// A soldier's state and shadow after four ticks of one invented command stream.
fn soldier_after(family: GameFamily, gamepad: Option<([f64; 4], u32)>, expected: [f64; 2]) -> Vec<(Unit, String)> {
    let mut world = crate::world::owner::World::new();
    world.movement.select_family(family).unwrap();
    crate::units::f3::f3_init_in(&mut world, 0, 0., 0);
    let unit = world.sim.store.unit.insert(Unit { generation: 1., alive: true, network_human: Some(true), ..Default::default() });
    crate::units::f3::adopt_for_test_in(&mut world, unit);
    let mut players = Players::new();
    players.activate(&mut world.sim.strings, 1);
    if family == GameFamily::Swbf2 {
        players.names.as_mut().unwrap().swbf2 = Some(Swbf2Names::new(&mut world.sim.strings));
    }
    let key = players.admit(Player::new(0, 0., 4)).unwrap();
    players.pool.get_mut(key).unwrap().reliable_fire = true;
    let down = ["KeyW", "KeyD", "Mouse0"].map(|code| world.sim.strings.intern_str(code));
    let presses = ["reload", "crouch", "targetLock"].map(|action| world.sim.strings.intern_str(action));
    let looks = [[37., -12.], [-5., 3.]];
    let mut states = Vec::new();
    for tick in 1..=4u32 {
        let tick = f64::from(tick);
        let p = players.pool.get_mut(key).unwrap();
        assert!(p.controls.accept(1., tick, 1., &down, if tick == 1. { &presses } else { &[] }));
        let edge = IfEdge { id: tick, tick, button: 0., pressed: tick != 2., generation: 1., ..Default::default() };
        assert!(crate::input::fire::push(&mut p.fire.state, Some(edge), true, true, true, tick));
        let command = Command { mouse_scale: Some(1.), first_person: Some(true), view_tick: Some(tick - 1.), gamepad, ..Default::default() };
        apply(&mut world, &mut players, key, unit, &command, &looks, tick, 1., 0.);
        let body = world.sim.store.unit.get(unit).unwrap().clone();
        let mut shadow = players.shadows[unit.slot as usize].clone();
        let intent = shadow.intent.as_mut().unwrap();
        assert!((intent.forward - expected[0]).abs() < 1e-12 && (intent.right - expected[1]).abs() < 1e-12);
        // Compare every other field against the keyboard stream.
        (intent.forward, intent.right) = (0., 0.);
        states.push((body, format!("{shadow:?}")));
    }
    states
}

#[test]
fn a_claimed_controller_changes_only_bounded_foot_movement_in_either_game() {
    for family in GameFamily::ALL {
        let mouse = soldier_after(family, None, [1., 1.]);
        for (claim, expected) in [
            (([0.; 4], 0), [1., 1.]),
            (([1., -1., 1., -1.], 0xffff), [std::f64::consts::FRAC_1_SQRT_2; 2]),
            (([-0.3, 0.9, 0.2, -0.5], 1), [0.5, 0.2]),
            (([0., 0., 0.03, -0.25], 0), [0.25, 0.03]),
        ] {
            assert!(soldier_after(family, Some(claim), expected) == mouse, "{family:?} {claim:?}");
        }
    }
}

#[test]
fn foot_stick_never_revives_cleared_holds_or_accepts_invalid_axes() {
    use crate::players::commands::foot_movement;
    assert_eq!(foot_movement([0.; 2], [1., 0.]), [0.; 2]);
    let keys = [1., -1.];
    for axis in [f64::NAN, f64::INFINITY, -1.01, 1.01] {
        assert_eq!(foot_movement(keys, [axis, 0.1]), keys);
        assert_eq!(foot_movement(keys, [0.1, axis]), keys);
    }
}

#[test]
fn foot_stick_preserves_tiny_pushes_and_bounds_diagonals_without_snapping() {
    use crate::players::commands::foot_movement;
    let tiny = f64::from_bits(1);
    let keys = [1., 1.];
    for stick in [[tiny, tiny], [tiny, 2. * tiny], [0.5, 0.5], [0.6, 0.8]] {
        assert_eq!(foot_movement(keys, stick), stick);
    }
    for stick in [[1., 1.], [0.8, 0.9], [0.75, -1.]] {
        let [f, r] = foot_movement(keys, stick);
        let length = jsrt::js_hypot2(f, r);
        assert!(length <= 1. && length > 1. - 1e-14);
        assert!((f * stick[1] - r * stick[0]).abs() < 1e-14);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gesture {
    Jump,
    Sprint,
    Roll,
    HeldRoll,
    SteerDroideka,
}

impl Gesture {
    pub(crate) fn family(self) -> GameFamily {
        match self {
            Self::Jump | Self::SteerDroideka => GameFamily::Swbf1,
            Self::Sprint | Self::Roll | Self::HeldRoll => GameFamily::Swbf2,
        }
    }
}

/// Two late commands share a server tick. The first supplies a press, the
/// last supplies travel. Instant Action carries 2005 controls in the mailbox,
/// the network player gets them from held codes and action presses.
pub(crate) fn merged_foot_input(
    gesture: Gesture, local: bool, held: u32, stick: [f64; 2],
) -> (MoveInput, Controls) {
    use crate::gen::{ImEntry, ImField, UnitBody, WiView};
    use crate::input::owner::{view_flags::GAMEPAD, Mailbox};
    use crate::units::infantry::{contact::identity, Infantry};

    let family = gesture.family();
    let second = family == GameFamily::Swbf2;
    let droid = gesture == Gesture::SteerDroideka;
    let sprint = gesture == Gesture::Sprint;
    let mut world = crate::world::owner::World::new();
    world.movement.select_family(family).unwrap();
    crate::units::f3::f3_init_in(&mut world, 0, 0., 0);
    let unit = world.sim.store.unit.insert(Unit {
        generation: 1., alive: true, human: true, network_human: Some(!local),
        soldier: if droid { UnitBody::Droideka(Default::default()) } else { UnitBody::Soldier(Default::default()) },
        ..Default::default()
    });
    crate::units::f3::adopt_for_test_in(&mut world, unit);
    let life = identity(unit, world.sim.store.unit.get(unit).unwrap());
    let mut players = Players::new();
    players.activate(&mut world.sim.strings, 1);
    let strings = &mut world.sim.strings;
    if second && !local {
        players.names.as_mut().unwrap().swbf2 = Some(Swbf2Names::new(strings));
    }
    let [forward, right, run, roll_key, roll, jump, pad] =
        ["KeyW", "KeyD", "ShiftLeft", "Numpad1", "roll", "jump", "gamepad"].map(|code| strings.intern_str(code));
    let mut mailbox = Mailbox::new(1., 4., vec![forward, right, run, roll_key], strings).unwrap();
    if second && local { mailbox.enable_infantry(); }
    for sequence in [1., 2.] {
        let first = sequence == 1.;
        let mut codes = Vec::new();
        if held & FORWARD != 0 { codes.push(forward); }
        if held & RIGHT != 0 { codes.push(right); }
        if sprint && !local { codes.push(run); }
        if first && gesture == Gesture::HeldRoll && !local { codes.push(roll_key); }
        let actions = match gesture {
            Gesture::Jump if first => vec![jump],
            Gesture::Roll if first && !local => vec![roll],
            _ => vec![],
        };
        let [f, r] = if first { stick.map(|axis| axis * 0.5) } else { stick };
        let axes = [0., 0., r, -f];
        mailbox.state.queue.push(ImEntry {
            sequence, tick: sequence, generation: 1., codes,
            actions,
            view: vec![ImField { key: pad, value: 0. }],
            publication: WiView { flags: GAMEPAD.into(), axes, ..Default::default() },
            ..Default::default()
        });
        if second && local {
            mailbox.queue_infantry(sequence, life, Controls { sprint, roll: first && !sprint, ..Default::default() });
        }
    }
    // Both commands arrive late. Only the first contains the press.
    assert!(mailbox.take_command(3., 1., strings));
    let mut player = Player::new(0, 0., 4);
    assert!(player.controls.accept(1., 3., 1., mailbox.down(), &mailbox.taken().actions));
    player.controls.held_fresh = true;
    player.controls.note_taken(mailbox.held_in_take());
    let command = Command { gamepad: Some((mailbox.publication.view.axes, 0)), ..Default::default() };
    let slot = world.input.mailboxes.insert(mailbox).unwrap();
    player.mailbox = slot;
    if second && local {
        let mut infantry = Infantry::test_empty(1);
        infantry.mailbox = slot as u32;
        world.units.infantry = Some(Box::new(infantry));
    }
    let key = players.admit(player).unwrap();
    apply(&mut world, &mut players, key, unit, &command, &[], 3., 1., 0.);
    let shadow = &mut players.shadows[unit.slot as usize];
    let intent = shadow.intent.as_ref().unwrap();
    let input = MoveInput {
        forward: intent.forward, right: intent.right, jump: intent.jump,
        ..Default::default()
    };
    let mailbox = world.input.mailboxes.get_mut(slot).unwrap();
    let mut controls = mailbox.infantry_controls(life);
    shadow.swbf2.take_into(&mut controls);
    let mut next = mailbox.infantry_controls(life);
    shadow.swbf2.take_into(&mut next);
    assert!(!next.roll, "the roll press was consumed once");
    (input, controls)
}

#[test]
fn foot_stick_commands_keep_the_merged_gesture_in_local_and_network_play() {
    use Gesture::*;
    for local in [false, true] {
        for gesture in [Jump, Roll, HeldRoll, Sprint, SteerDroideka] {
            let (held, stick) = if matches!(gesture, Sprint | SteerDroideka) {
                (FORWARD, [0.4, 0.03])
            } else {
                (RIGHT, [0.03, 0.4])
            };
            let (input, controls) = merged_foot_input(gesture, local, held, stick);
            let expected = if gesture == SteerDroideka { [1., 0.] } else { stick };
            assert_eq!([input.forward, input.right], expected);
            assert_eq!(controls.sprint, gesture == Sprint);
            assert_eq!(controls.roll, matches!(gesture, Roll | HeldRoll));
            assert_eq!(input.jump, gesture == Jump);
        }
    }
}
