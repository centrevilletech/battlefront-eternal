use super::*;
use crate::client::{capture, ClientPrediction, FORWARD};
use crate::gen::{ClientCommand, ClientFrame};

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
        let mut replay = ClientPrediction::default();
        replay.configure_actor_for_family(&[0.], family).unwrap();
        let mut bytes = Vec::new();
        if second {
            replay.configure_swbf2(tuning).unwrap();
            bytes = own_bytes(&soldier, &state);
        } else {
            capture(&UnitBody::Soldier(soldier.clone()), &mut bytes).unwrap();
        }

        // A correction with a quarter push held. Each later command has
        // the same forward key until release, including a shallow diagonal.
        let mut words = vec![0.; ClientFrame::WORDS + Soldier::WORDS];
        soldier.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
        let correction_at = words.len() as u32;
        for chunk in bytes.chunks(4) {
            let mut padded = [0; 4];
            padded[..chunk.len()].copy_from_slice(chunk);
            words.push(u32::from_le_bytes(padded).into());
        }
        let weapons_at = words.len() as u32;
        words.extend([0.; 5]);
        let commands_at = words.len() as u32;
        words.resize(words.len() + ClientCommand::WORDS, 0.);
        ClientFrame {
            epoch: 1.,
            identity: 1.,
            generation: 1.,
            source: 1.,
            movement: true,
            world,
            ignored: -1.,
            actor_at: ClientFrame::WORDS as u32,
            actor_words: Soldier::WORDS as u32,
            correction_at,
            correction_bytes: bytes.len() as u32,
            weapons_at,
            weapons_words: 5,
            commands_at,
            commands_count: 1,
            held: FORWARD,
            foot_axes: [0.25, 0.],
            mouse_scale: 1.,
            ..Default::default()
        }
        .put(&mut words, &mut Vec::new());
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
