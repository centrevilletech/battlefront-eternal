//! On foot a gamepad may refine travel. A client that claims every button
//! down and both sticks deflected gets no change to aim, actions or fire.
use crate::gen::{IfEdge, Unit};
use crate::players::commands::{apply, Command};
use crate::players::owner::{Player, Players, Swbf2Names};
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
    use crate::players::commands::foot_movement as run;
    let tiny = 0.0_f64.next_up();
    assert_eq!(run([1., 0.], [tiny, -tiny]), [tiny, -tiny]);
    assert_eq!(run([0.; 2], [1., 0.]), [0.; 2]);
    let keys = [1., -1.];
    for axis in [f64::NAN, f64::INFINITY, -1.01, 1.01] {
        assert_eq!(run(keys, [axis, 0.1]), keys);
        assert_eq!(run(keys, [0.1, axis]), keys);
    }
}

#[test]
fn foot_stick_commands_keep_the_merged_gesture_in_local_and_network_play() {
    use crate::gen::{ImEntry, ImField, UnitBody, WiView};
    use crate::input::owner::{view_flags::GAMEPAD, Mailbox};
    use crate::units::infantry::{contact::identity, Controls, Infantry};

    for local in [false, true] {
        for (family, sprint, droid) in [
            (GameFamily::Swbf1, false, false),
            (GameFamily::Swbf2, false, false),
            (GameFamily::Swbf2, true, false),
            (GameFamily::Swbf1, false, true),
        ] {
            let second = family == GameFamily::Swbf2;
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
            let [forward, right, run, roll, jump, pad] =
                ["KeyW", "KeyD", "ShiftLeft", "Numpad1", "jump", "gamepad"].map(|code| strings.intern_str(code));
            let mut mailbox = Mailbox::new(1., 4., vec![forward, right, run, roll], strings).unwrap();
            if second && local { mailbox.enable_infantry(); }
            for sequence in [1., 2.] {
                let first = sequence == 1.;
                let mut codes = vec![if sprint || droid { forward } else { right }];
                if second && !local {
                    if sprint { codes.push(run); } else if first { codes.push(roll); }
                }
                let axes = if sprint || droid { [0., 0., 0.03, -0.4] } else { [0., 0., 0.4, -0.03] };
                mailbox.state.queue.push(ImEntry {
                    sequence, tick: sequence, generation: 1., codes,
                    actions: if first && !second && !droid { vec![jump] } else { vec![] },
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
            let movement = [intent.forward, intent.right];
            if droid {
                assert_eq!(movement, [1., 0.]);
            } else if sprint {
                assert_eq!(movement, [0.4, 0.03]);
                let mut controls = world.input.mailboxes.get_mut(slot).unwrap().infantry_controls(life);
                shadow.swbf2.take_into(&mut controls);
                assert!(controls.sprint);
            } else {
                assert_eq!(movement, [0.03, 0.4]);
                if second {
                    let mailbox = world.input.mailboxes.get_mut(slot).unwrap();
                    for expected in [true, false] {
                        let mut controls = mailbox.infantry_controls(life);
                        shadow.swbf2.take_into(&mut controls);
                        assert_eq!(controls.roll, expected);
                    }
                } else {
                    assert!(intent.jump);
                }
            }
        }
    }
}
