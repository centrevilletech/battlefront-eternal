use super::*;
use crate::client::{capture, ClientPrediction, FORWARD};
use crate::gen::{ClientAction, ClientCommand, ClientFrame, Droideka};
use crate::client::RIGHT;
use crate::units::infantry::Controls;

fn correction(
    world: u32,
    family: GameFamily,
    body: &UnitBody,
    held: [f64; 2],
    count: usize,
) -> (ClientPrediction, Vec<f64>, u32) {
    let mut replay = ClientPrediction::default();
    let mut bytes = Vec::new();
    let mut words = vec![0.; ClientFrame::WORDS];
    let actor_words = match body {
        UnitBody::Soldier(soldier) => {
            replay.configure_actor_for_family(&[0.], family).unwrap();
            words.resize(ClientFrame::WORDS + Soldier::WORDS, 0.);
            soldier.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
            if family == GameFamily::Swbf2 {
                let tuning = tuning();
                replay.configure_swbf2(tuning).unwrap();
                bytes = own_bytes(soldier, &State::new(&tuning));
            } else {
                capture(body, &mut bytes).unwrap();
            }
            Soldier::WORDS
        }
        UnitBody::Droideka(droid) => {
            // Actor kind, five absent class settings and fourteen absent clips.
            let mut config = [0.; 1 + 2 * 5 + 14];
            config[0] = 1.;
            replay.configure_actor_for_family(&config, family).unwrap();
            words.resize(ClientFrame::WORDS + Droideka::WORDS, 0.);
            droid.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
            capture(body, &mut bytes).unwrap();
            Droideka::WORDS
        }
    };
    let correction_at = words.len() as u32;
    for chunk in bytes.chunks(4) {
        let mut padded = [0; 4];
        padded[..chunk.len()].copy_from_slice(chunk);
        words.push(u32::from_le_bytes(padded).into());
    }
    let weapons_at = words.len() as u32;
    words.extend([0.; 5]);
    let commands_at = words.len() as u32;
    words.resize(words.len() + count * ClientCommand::WORDS, 0.);
    ClientFrame {
        epoch: 1.,
        identity: 1.,
        generation: 1.,
        source: 1.,
        movement: true,
        world,
        ignored: -1.,
        actor_at: ClientFrame::WORDS as u32,
        actor_words: actor_words as u32,
        correction_at,
        correction_bytes: bytes.len() as u32,
        weapons_at,
        weapons_words: 5,
        commands_at,
        commands_count: count as u32,
        held: if held == [0.; 2] { 0 } else { FORWARD },
        foot_axes: held,
        mouse_scale: 1.,
        ..Default::default()
    }
    .put(&mut words, &mut Vec::new());

    (replay, words, commands_at)
}

fn replay_commands(
    family: GameFamily,
    body: UnitBody,
    commands: &[(ClientCommand, Controls)],
) -> ClientPrediction {
    let (world, mut collision) = floor();
    let (mut replay, mut words, at) = correction(world, family, &body, [0.; 2], commands.len());
    let mut controls = Vec::new();
    for (index, (command, extra)) in commands.iter().enumerate() {
        let command = ClientCommand {
            generation: 1.,
            sequence: (index + 1) as f64,
            sent: true,
            ..command.clone()
        };
        command.put(
            &mut words[at as usize + index * ClientCommand::WORDS..],
            &mut Vec::new(),
        );
        controls.push(*extra);
    }
    if family == GameFamily::Swbf2 {
        replay.set_swbf2_frame_inputs(Controls::default(), &controls, None);
    }
    replay.predict_session(&words, &mut collision).unwrap();
    replay
}

fn standing() -> Soldier {
    Soldier {
        grounded: true,
        normal: [0., 1., 0.],
        state_time: 1.,
        max_jump: 5.,
        dive_time: 0.45,
        ..class()
    }
}

#[test]
fn foot_stick_sprint_starts_and_continues_at_half_and_nine_tenths_travel() {
    for raw in [0.5, 0.9] {
        // Straight ahead, after the default 18% dead zone and 10% threshold.
        let travel = (raw - 0.262) / (1. - 0.262);
        let run = |tick, amount| {
            (
                ClientCommand {
                    tick,
                    held: FORWARD,
                    foot_axes: [amount, 0.],
                    ..Default::default()
                },
                Controls {
                    sprint: true,
                    ..Default::default()
                },
            )
        };
        let replay = replay_commands(
            GameFamily::Swbf2,
            UnitBody::Soldier(standing()),
            &[run(1., travel), run(30., travel), run(31., travel * 0.5)],
        );
        let UnitBody::Soldier(body) = &replay.actor.unit.soldier else {
            unreachable!()
        };
        assert!(replay.swbf2_state().unwrap().sprint_time.is_some(), "{raw}");
        assert!(body.velocity[2] > body.max_speed, "{raw}");
    }
}

#[test]
fn foot_stick_side_dive_and_roll_survive_two_commands_on_one_tick() {
    use crate::movement::soldier::swbf2::RollDirection;
    for family in GameFamily::ALL {
        let second = family == GameFamily::Swbf2;
        let side = ClientCommand {
            tick: 1.,
            held: RIGHT,
            foot_axes: [0.02, 0.35],
            ..Default::default()
        };
        let press = ClientCommand {
            actions: if second {
                0
            } else {
                1 << ClientAction::Jump as u8
            },
            foot_axes: [0., 0.3],
            ..side.clone()
        };
        let replay = replay_commands(
            family,
            UnitBody::Soldier(standing()),
            &[
                (
                    press,
                    Controls {
                        roll: second,
                        ..Default::default()
                    },
                ),
                (side, Controls::default()),
            ],
        );
        let UnitBody::Soldier(body) = &replay.actor.unit.soldier else {
            unreachable!()
        };
        if second {
            assert_eq!(
                replay.swbf2_state().unwrap().roll.unwrap().direction,
                RollDirection::Right
            );
        } else {
            assert_eq!(body.dive, 1.);
        }
    }
}

#[test]
fn foot_stick_diagonal_jump_keeps_a_partial_forward_kick() {
    let jump = ClientCommand {
        tick: 1.,
        held: FORWARD | RIGHT,
        foot_axes: [0.34, 0.13],
        actions: 1 << ClientAction::Jump as u8,
        ..Default::default()
    };
    let replay = replay_commands(
        GameFamily::Swbf1,
        UnitBody::Soldier(standing()),
        &[(jump, Controls::default())],
    );
    let UnitBody::Soldier(body) = &replay.actor.unit.soldier else {
        unreachable!()
    };
    let (world, mut collision) = floor();
    let mut expected = standing();
    let input = MoveInput {
        forward: 0.34,
        right: 0.13,
        jump: true,
        ..Default::default()
    };
    tick_soldier_in(
        &mut MovementOwner::new(),
        &mut collision,
        &mut expected,
        &input,
        DT,
        world as usize,
        -1,
        None,
    )
    .unwrap();
    assert!(expected.air.is_some());
    assert_eq!(bits(body), bits(&expected));
}

#[test]
fn foot_stick_offset_below_the_strafe_threshold_does_not_steer_a_rolling_droideka() {
    let ball = UnitBody::Droideka(Droideka {
        mode: 12.,
        grounded: true,
        ball_radius: 0.65,
        max_spin: 24.,
        ..Default::default()
    });
    let forward = ClientCommand {
        tick: 30.,
        held: FORWARD,
        foot_axes: [0.89, 0.089],
        ..Default::default()
    };
    let mut start = forward.clone();
    start.tick = 1.;
    let replay = replay_commands(
        GameFamily::Swbf1,
        ball,
        &[(start, Controls::default()), (forward, Controls::default())],
    );
    let UnitBody::Droideka(body) = &replay.actor.unit.soldier else {
        unreachable!()
    };
    assert_eq!(body.aim_yaw, 0.);
    assert!(body.spin > 0.);
}

#[test]
fn foot_stick_replays_held_travel_across_corrections_and_gaps_in_both_games() {
    for family in GameFamily::ALL {
        let second = family == GameFamily::Swbf2;
        let (world, mut collision) = floor();
        let mut movement = MovementOwner::new();
        movement.select_family(family).unwrap();
        let mut soldier = Soldier {
            grounded: true,
            normal: [0., 1., 0.],
            ..class()
        };
        let tuning = tuning();
        let mut state = State::new(&tuning);
        // A correction with a quarter push held. Only the change at the end
        // of each interval reaches the replay.
        let (mut replay, mut words, commands_at) = correction(
            world,
            family,
            &UnitBody::Soldier(soldier.clone()),
            [0.25, 0.],
            1,
        );
        let mut axes = [0.25, 0.];
        let mut tick = 0;
        for next in [[0.5, 0.], [1., 0.], [0.5, 0.03], [0., 0.], [0., 0.]] {
            // The authority gets the literal, unsnapped input every tick.
            // The replay gets just the change at the end of each interval.
            for step in 1..=24 {
                if step == 24 {
                    assert!((soldier.velocity[2] - soldier.max_speed * axes[0]).abs() < 1e-9);
                    let strafe = if second { tuning.stand.strafe } else { 1. };
                    assert!(
                        (soldier.velocity[0] + soldier.max_strafe * strafe * axes[1]).abs() < 1e-9
                    );
                    axes = next;
                }
                tick += 1;
                let input = MoveInput {
                    forward: axes[0],
                    right: axes[1],
                    ..Default::default()
                };
                let profile = second.then_some(Step {
                    actions: Actions::default(),
                    tuning: &tuning,
                    state: &mut state,
                    override_: None,
                });
                tick_soldier_in(
                    &mut movement,
                    &mut collision,
                    &mut soldier,
                    &input,
                    DT,
                    world as usize,
                    -1,
                    profile,
                )
                .unwrap();
            }
            ClientCommand {
                tick: f64::from(tick),
                sequence: f64::from(tick),
                generation: 1.,
                sent: true,
                held: if next == [0.; 2] { 0 } else { FORWARD },
                foot_axes: next,
                ..Default::default()
            }
            .put(&mut words[commands_at as usize..], &mut Vec::new());
            replay.predict_session(&words, &mut collision).unwrap();
            let UnitBody::Soldier(predicted) = &replay.actor.unit.soldier else {
                unreachable!()
            };
            assert_eq!(bits(predicted), bits(&soldier), "{family:?} at tick {tick}");
        }
    }
}
