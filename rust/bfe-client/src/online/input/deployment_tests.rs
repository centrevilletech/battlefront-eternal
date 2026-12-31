//! A selection on the first frame can precede a large jump in server time.
//! Verify the datagrams the server actually decodes in both games.
use super::*;
use bfe_family::GameFamily::{self, Swbf1, Swbf2};
use bfe_server::world_worker::{decode_entity_input_for, DecodedEdge};

fn player(family: GameFamily) -> (Sender, Receiver) {
    let mut sender = Sender::for_inputs(WireInputs::new(family));
    let mut receiver = Receiver::new(serde_json::Value::Null);
    if family == Swbf2 {
        receiver.swbf2_plan = Some(bfe_sim::wire::revisions::Plan { kinds: Vec::new() });
    }
    receiver.welcomed = true;
    receiver.complete = true;
    receiver.corrections = 1;
    receiver.epoch = 1.;
    receiver.own.generation = 2.;
    receiver.latest = 120.;
    sender.feedback(&mut receiver);
    (sender, receiver)
}

fn send(sender: &mut Sender, receiver: &mut Receiver, tick: u32) -> Vec<DecodedEdge> { send_with(sender, receiver, tick, &Default::default()) }
fn send_with(sender: &mut Sender, receiver: &mut Receiver, tick: u32, command: &ClientCommand) -> Vec<DecodedEdge> {
    let family = sender.inputs.family;
    receiver.latest = f64::from(tick);
    let now = receiver.latest * 1000. / 60.;
    sender.feedback(receiver);
    sender.tick(command, &Default::default(), &Default::default(), receiver, 85., now);
    let mut packet = None;
    let mut capture = |lane, text: bool, bytes: &[u8]| {
        if lane == Lane::State && !text && bytes.starts_with(b"BNI1") {
            packet = Some(decode_entity_input_for(bytes, family).unwrap());
        }
        Ok(true)
    };
    match family {
        Swbf1 => sender.released_send_with(now, receiver, &mut capture).unwrap(),
        Swbf2 => sender.swbf2_send_with(now, receiver, &mut capture).unwrap(),
    }
    packet.expect("next command").edges
}

#[test]
fn a_slow_first_frame_keeps_the_team_and_post_in_order() {
    for family in [Swbf1, Swbf2] {
        let (mut sender, mut receiver) = player(family);
        sender.request_team(&receiver, 2);
        sender.request_spawn(&receiver, 2, 5, 4);
        // The next receive drains a backlog after drawing the deployment page.
        let first = send(&mut sender, &mut receiver, 245);
        assert_eq!(first.len(), 2, "{family:?}");
        assert_eq!((first[0].kind, first[0].team), (2, 2));
        assert_eq!((first[1].kind, first[1].class_id, first[1].post_id), (3, 5, 4));
        assert!(first[0].tick >= 245 && first[0].tick <= first[1].tick);
        // A receipt retires only its own request. A request received too
        // late for execution is still the same selection on the next packet.
        receiver.message(true, br#"{"type":"entity-edge-results","epoch":1,"generation":2,"received":[1],"results":[{"id":2,"status":"expired","tick":300}]}"#, 5000.);
        let retry = send(&mut sender, &mut receiver, 320);
        assert_eq!(retry.len(), 1);
        assert_eq!((retry[0].kind, retry[0].id), (3, first[1].id));
        assert!(retry[0].tick >= 320);
        receiver.message(true, br#"{"type":"entity-edge-results","epoch":1,"generation":2,"received":[2]}"#, 5350.);
        assert!(send(&mut sender, &mut receiver, 330).is_empty());
    }
}

#[test]
fn cancel_replaces_the_pick_and_final_replies_stop_retries() {
    for family in [Swbf1, Swbf2] {
        let (mut sender, mut receiver) = player(family);
        sender.request_spawn(&receiver, 1, 5, 4);
        let pick = send(&mut sender, &mut receiver, 240);
        assert_eq!(pick.iter().map(|e| (e.id, e.kind)).collect::<Vec<_>>(), [(1, 3)]);
        sender.request_cancel(&receiver);
        let edges = send(&mut sender, &mut receiver, 245);
        assert_eq!(edges.iter().map(|e| (e.id, e.kind)).collect::<Vec<_>>(), [(2, 5)]);
        receiver.message(true, br#"{"type":"entity-edge-results","epoch":1,"generation":2,"results":[{"id":1,"status":"rejected","tick":246},{"id":2,"status":"consumed","tick":246}]}"#, 4100.);
        assert!(send(&mut sender, &mut receiver, 250).is_empty());
        sender.request_spawn(&receiver, 1, 5, 4);
        receiver.own.generation += 1.;
        assert!(send(&mut sender, &mut receiver, 260).is_empty());
    }
}

#[test]
fn a_stall_never_replays_old_combat_or_a_change_of_unit() {
    for family in [Swbf1, Swbf2] {
        let (mut sender, mut receiver) = player(family);
        receiver.own.alive = true;
        sender.edge(0., 120.);
        sender.edge(1., 120.);
        sender.request_suicide(&receiver);
        // A class change at a post has the same wire kind as deployment.
        sender.request_change(&receiver, 6, 2);
        receiver.own.alive = false;
        sender.request_spawn(&receiver, 1, 5, 4);
        let edges = send(&mut sender, &mut receiver, 245);
        assert_eq!(edges.len(), 1);
        assert_eq!((edges[0].kind, edges[0].class_id), (3, 5));
    }
}

#[test]
fn backing_out_before_the_first_correction_withdraws_the_deferred_pick() {
    for family in [Swbf1, Swbf2] {
        let (mut sender, mut receiver) = player(family);
        receiver.corrections = 0;
        assert!(!receiver.has_player_state());
        sender.request_spawn(&receiver, 1, 5, 4);
        sender.request_cancel(&receiver);
        receiver.corrections = 1;
        receiver.complete = false;
        assert!(!receiver.has_player_state());
        receiver.complete = true;
        assert!(receiver.has_player_state());
        sender.spawn(&receiver);
        assert!(send(&mut sender, &mut receiver, 181).is_empty());
        sender.request_spawn(&receiver, 1, 7, 3);
        let edges = send(&mut sender, &mut receiver, 190);
        assert_eq!(edges.len(), 1);
        assert_eq!((edges[0].class_id, edges[0].post_id), (7, 3));
    }
}

#[test]
fn a_body_or_a_spectator_slot_ends_the_pending_selection() {
    for family in [Swbf1, Swbf2] {
        for spectator in [false, true] {
            let (mut sender, mut receiver) = player(family);
            sender.request_spawn(&receiver, 1, 5, 4);
            receiver.own.alive = !spectator;
            receiver.spectator = spectator;
            sender.prepare_edges(&receiver, 125.);
            assert_eq!(sender.edge_count, 0);
        }
    }
}

#[test]
fn an_expired_fire_outcome_never_makes_a_shot_current() {
    for family in [Swbf1, Swbf2] {
        let (mut sender, mut receiver) = player(family);
        receiver.own.alive = true;
        sender.edge(1., 120.);
        receiver.message(true, br#"{"type":"entity-edge-results","epoch":1,"generation":2,"results":[{"id":1,"status":"expired","tick":160}]}"#, 2700.);
        assert!(send(&mut sender, &mut receiver, 180).is_empty());
    }
}

// The press of a trigger he holds is offered until the server has answered. If the server refuses it as too old, the client
// waits three commands and presses again, once and with a new stamp. Not if he has let go or changed the weapon.
#[test]
fn a_press_the_server_refuses_is_made_again_while_he_holds_the_trigger() {
    use crate::generated_input::{ClientAction, ClientHeld};
    for family in [Swbf1, Swbf2] {
        for (held, change) in [(ClientHeld::Primary, ClientAction::NextPrimary), (ClientHeld::Secondary, ClientAction::NextSecondary)] {
            let holds = ClientCommand { held: 1 << held as u32, ..Default::default() };
            let changes = ClientCommand { actions: 1 << change as u32, ..holds.clone() };
            for (then, after, again) in [(&holds, &holds, 1), (&Default::default(), &Default::default(), 0), (&changes, &holds, 0)] {
                let (mut sender, mut receiver) = player(family);
                receiver.own.alive = true;
                let mut presses = |tick: u32, command: &ClientCommand, refused: Option<u32>| {
                    if let Some(id) = refused {
                        let answer = format!(r#"{{"type":"entity-edge-results","epoch":1,"generation":2,"results":[{{"id":{id},"status":"expired","tick":{tick}}}]}}"#);
                        receiver.message(true, answer.as_bytes(), f64::from(tick) * 1000. / 60.);
                    }
                    let edges = send_with(&mut sender, &mut receiver, tick, command);
                    edges.into_iter().filter(|edge| edge.kind == 1 && edge.pressed).map(|edge| (edge.id, edge.tick)).collect::<Vec<_>>()
                };
                let first = presses(121, &holds, None);
                assert_eq!(first.len(), 1, "{family:?} {held:?}");
                assert_eq!(presses(200, &holds, None), first, "{family:?} {held:?}: still offered");
                let mut made = presses(202, then, Some(first[0].0));
                for tick in (204..220).step_by(2) { made.extend(presses(tick, after, None)); }
                made.dedup();
                assert_eq!(made.len(), again, "{family:?} {held:?}, then {:?}: {made:?}", then);
                assert!(made.iter().all(|(id, tick)| *id != first[0].0 && *tick > 206), "{family:?} {held:?}: {made:?}");
            }
        }
    }
}

// A snapshot alone cannot establish that a fire edge was lost.
#[test]
fn an_unanswered_press_keeps_its_id_after_a_gap() {
    use crate::generated_input::ClientHeld;
    for family in [Swbf1, Swbf2] {
        for held in [ClientHeld::Primary, ClientHeld::Secondary] {
            let holds = ClientCommand { held: 1 << held as u32, ..Default::default() };
            for states in [80, 6] {
                let (mut sender, mut receiver) = player(family);
                receiver.own.alive = true;
                let mut made = Vec::new();
                for tick in (121..221).step_by(2) {
                    if (tick - 121) % states == 0 { receiver.own.tick = f64::from(tick); }
                    made.extend(send_with(&mut sender, &mut receiver, tick, &holds).into_iter().filter(|edge| edge.kind == 1 && edge.pressed).map(|edge| (edge.id, edge.tick)));
                }
                made.dedup();
                assert_eq!(made.len(), 1, "{family:?} {held:?}, a state every {states} ticks: {made:?}");
            }
        }
    }
}

#[test]
fn changing_controls_during_a_retry_does_not_press_the_new_trigger() {
    use crate::generated_input::{ClientAction, ClientHeld};
    let mut wrong = Vec::new();
    for family in [Swbf1, Swbf2] {
        for (held, change) in [(ClientHeld::Primary, ClientAction::NextPrimary), (ClientHeld::Secondary, ClientAction::NextSecondary)] {
            for transition in ["weapon", "vehicle", "dead", "use", "release", "remote", "mount"] {
                for after in 0..4 {
                    let (mut sender, mut receiver) = player(family);
                    receiver.own.alive = true;
                    let mut c = ClientCommand { held: 1 << held as u32, ..Default::default() };
                    let first = send_with(&mut sender, &mut receiver, 121, &c);
                    let id = first[0].id;
                    let answer = format!(r#"{{"type":"entity-edge-results","epoch":1,"generation":2,"results":[{{"id":{id},"status":"expired","tick":200}}]}}"#);
                    receiver.message(true, answer.as_bytes(), 3333.);
                    for step in 0..7 {
                        if step == after {
                            match transition {
                                "weapon" => c.actions = 1 << change as u32,
                                "use" => c.actions = 1 << ClientAction::Use as u32,
                                "vehicle" => receiver.own.vehicle = 2.,
                                "dead" => receiver.own.alive = false,
                                "release" => c.held = 0,
                                "remote" => receiver.own.remote = Some((2, 1, 0)),
                                "mount" => receiver.own.mount = Some((2, 1, 0)),
                                _ => unreachable!(),
                            }
                        }
                        let edges = send_with(&mut sender, &mut receiver, 202 + 2 * step, &c);
                        if edges.iter().any(|e| e.kind == 1 && e.pressed && e.id != id) {
                            wrong.push((family, held, transition, after, step));
                            break;
                        }
                        c.actions = 0;
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "unexpected press after changing controls: {wrong:?}");
}

// A clock can run ahead when the server pauses. Receipt supersedes any local estimate.
#[test]
fn a_receipted_press_is_not_repeated_when_the_estimate_was_ahead() {
    use crate::generated_input::ClientHeld;
    for family in [Swbf1, Swbf2] {
        let (mut sender, mut receiver) = player(family);
        receiver.own.alive = true;
        receiver.own.tick = 120.;
        receiver.estimator.arrive(120., 0., 0.);
        let held = ClientCommand { held: 1 << ClientHeld::Primary as u32, ..Default::default() };
        let first = send_with(&mut sender, &mut receiver, 121, &held);
        let id = first[0].id;
        let answer = format!(r#"{{"type":"entity-edge-results","epoch":1,"generation":2,"results":[{{"id":{id},"status":"consumed","tick":151}}]}}"#);
        receiver.message(true, answer.as_bytes(), 3100.);
        receiver.corrected_sequence = 1.;
        receiver.own.tick = 186.;
        for tick in (186..200).step_by(2) {
            let edges = send_with(&mut sender, &mut receiver, tick, &held);
            assert!(!edges.iter().any(|e| e.kind == 1 && e.pressed), "{family:?}: a second press after receipt at {tick}");
        }
    }
}

#[test]
fn a_retry_does_not_follow_a_player_to_another_life_or_battle() {
    use crate::generated_input::ClientHeld;
    for family in [Swbf1, Swbf2] {
        for change_battle in [false, true] {
            for held in [0, 1 << ClientHeld::Primary as u32] {
                let (mut sender, mut receiver) = player(family);
                receiver.own.alive = true;
                let c = ClientCommand { held: 1 << ClientHeld::Primary as u32, ..Default::default() };
                let first = send_with(&mut sender, &mut receiver, 121, &c);
                let id = first[0].id;
                let answer = format!(r#"{{"type":"entity-edge-results","epoch":1,"generation":2,"results":[{{"id":{id},"status":"expired","tick":200}}]}}"#);
                receiver.message(true, answer.as_bytes(), 3333.);
                send_with(&mut sender, &mut receiver, 202, &c);
                if change_battle { receiver.epoch += 1.; } else { receiver.own.generation += 1.; }
                let mut ids = Vec::new();
                for tick in (204..220).step_by(2) {
                    receiver.message(true, answer.as_bytes(), 3400.);
                    let edges = send_with(&mut sender, &mut receiver, tick, &ClientCommand { held, ..Default::default() });
                    ids.extend(edges.iter().filter(|e| e.kind == 1 && e.pressed).map(|e| e.id));
                }
                ids.dedup();
                assert_eq!(ids.len(), usize::from(held != 0), "{family:?} battle {change_battle}, held {held}");
            }
        }
    }
}
