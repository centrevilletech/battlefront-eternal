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

fn send(sender: &mut Sender, receiver: &mut Receiver, tick: u32) -> Vec<DecodedEdge> {
    let family = sender.inputs.family;
    receiver.latest = f64::from(tick);
    let now = receiver.latest * 1000. / 60.;
    sender.feedback(receiver);
    sender.tick(&Default::default(), &Default::default(), &Default::default(), receiver, 85., now);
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
