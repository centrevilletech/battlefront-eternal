use super::*;
use crate::client::{capture, ClientPrediction, FORWARD, RIGHT};
use crate::gen::{ClientAction, ClientCommand, ClientFrame, Droideka};
use crate::players::pad_claims_tests::{merged_foot_input, Gesture};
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

/// Feed the server two late commands and replay them at the same tick. The
/// last sample sets the travel, even when only the first asked to jump or roll.
fn server_and_prediction(
    gesture: Gesture,
    mut soldier: Soldier,
    held: u32,
    stick: [f64; 2],
) -> (Soldier, State) {
    let family = gesture.family();
    let second = family == GameFamily::Swbf2;
    let sprint = gesture == Gesture::Sprint;
    let (input, controls) = merged_foot_input(gesture, false, held, stick);
    assert_eq!([input.forward, input.right], stick);
    assert_eq!(controls.sprint, sprint);
    assert_eq!(controls.roll, second && !sprint);
    assert_eq!(input.jump, !second);

    let latest = ClientCommand {
        tick: 1.,
        held,
        foot_axes: stick,
        ..Default::default()
    };
    let press = ClientCommand {
        actions: if second {
            0
        } else {
            1 << ClientAction::Jump as u8
        },
        foot_axes: stick.map(|axis| axis * 0.5),
        ..latest.clone()
    };
    let levels = Controls {
        sprint,
        ..Default::default()
    };
    let replay = replay_commands(
        family,
        UnitBody::Soldier(soldier.clone()),
        &[
            (
                press,
                Controls {
                    roll: second && !sprint,
                    ..levels
                },
            ),
            (latest, levels),
        ],
    );
    assert_eq!(
        [
            replay.actor.unit.input.forward,
            replay.actor.unit.input.right
        ],
        stick
    );

    let (world, mut collision) = floor();
    let mut movement = MovementOwner::new();
    movement.select_family(family).unwrap();
    let tuning = tuning();
    let mut state = State::new(&tuning);
    let profile = second.then_some(Step {
        actions: Actions {
            sprint: controls.sprint,
            roll: controls.roll,
            ai: false,
        },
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
    let UnitBody::Soldier(predicted) = &replay.actor.unit.soldier else {
        unreachable!()
    };
    assert_eq!(bits(predicted), bits(&soldier), "{family:?} {stick:?}");
    assert_eq!((predicted.air, predicted.dive), (soldier.air, soldier.dive));
    if second {
        let predicted = replay.swbf2_state().unwrap();
        assert_eq!(predicted.sprint_time, state.sprint_time);
        assert_eq!(
            predicted.roll.map(|r| r.direction),
            state.roll.map(|r| r.direction)
        );
        assert_eq!(predicted.energy, state.energy);
    }
    (soldier, state)
}

#[test]
fn foot_stick_sprint_requires_both_travel_and_running_speed_on_server_and_in_prediction() {
    // Start already running to isolate the inclusive stick threshold. The
    // speed gate on a new sprint is independently strict.
    let speed = standing().max_speed;
    let gate = 0.9 * speed;
    for (travel, velocity, starts) in [
        (0.5, 0., false),
        (0.5, speed, false),
        (0.9_f64.next_down(), speed, false),
        (0.9, speed, true),
        (0.9_f64.next_up(), speed, true),
        (1., gate.next_down(), false),
        (1., gate, false),
        (1., gate.next_up(), true),
    ] {
        let running = Soldier {
            velocity: [0., 0., velocity],
            ..standing()
        };
        let (_, state) = server_and_prediction(Gesture::Sprint, running, FORWARD, [travel, 0.]);
        assert_eq!(
            state.sprint_time.is_some(),
            starts,
            "travel {travel}, speed {velocity}"
        );
    }
}

#[test]
fn foot_stick_light_push_with_sprint_walks_from_rest_and_ends_an_active_sprint() {
    let run = |tick, travel| {
        (
            ClientCommand {
                tick,
                held: FORWARD,
                foot_axes: [travel, 0.],
                ..Default::default()
            },
            Controls {
                sprint: true,
                ..Default::default()
            },
        )
    };
    for travel in [0.5, 1.] {
        let replay = replay_commands(
            GameFamily::Swbf2,
            UnitBody::Soldier(standing()),
            &[run(1., travel), run(30., travel), run(31., 0.5)],
        );
        let steps = replay.swbf2_steps();
        let before = steps.iter().find(|s| s.tick == 30.).unwrap();
        assert_eq!(before.sprint, travel == 1.);
        if travel == 0.5 {
            assert!((before.velocity[2] - 0.5 * standing().max_speed).abs() < 1e-9);
        }
        assert!(replay.swbf2_state().unwrap().sprint_time.is_none());
    }
}

#[test]
fn foot_stick_roll_and_side_dive_thresholds_on_server_and_in_prediction() {
    use crate::gen::Air;
    use crate::movement::soldier::swbf2::RollDirection;
    for (side, rolls, dives) in [
        (0.5, false, false),
        (0.9_f64.next_down(), false, false),
        (0.9, true, false),
        (0.9_f64.next_up(), true, true),
    ] {
        let (_, state) = server_and_prediction(Gesture::Roll, standing(), RIGHT, [0., side]);
        assert_eq!(
            state.roll.map(|r| r.direction),
            rolls.then_some(RollDirection::Right),
            "{side}"
        );
        let (body, _) = server_and_prediction(Gesture::Jump, standing(), RIGHT, [0., side]);
        assert_eq!(body.dive, f64::from(dives), "{side}");
        assert_eq!(body.air, (!dives).then_some(Air::Jump), "{side}");
    }
}

#[test]
fn foot_stick_roll_follows_the_stick_instead_of_diagonal_keys() {
    use crate::movement::soldier::swbf2::RollDirection;
    // W+D alone chooses Forward. The stronger sideways component chooses
    // Right, while the shallow forward input still contributes momentum.
    let (body, state) =
        server_and_prediction(Gesture::Roll, standing(), FORWARD | RIGHT, [0.11, 0.90]);
    assert_eq!(state.roll.unwrap().direction, RollDirection::Right);
    assert!(body.velocity[2] > 0. && body.velocity[2] < -body.velocity[0]);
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
