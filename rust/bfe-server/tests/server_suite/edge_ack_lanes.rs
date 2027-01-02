//! A client's `entity-edge-ack` reaches the battle on both lanes clients send it on, through real
//! sockets and the real signed handshake: as text on `state` (clients up to Preview 395) and on
//! `events` (later clients, and what servers up to Preview 395 read). Other text on `state` is
//! dropped without closing the player.
use bfe_server::udp_server::{UdpGameServer, WorldPeerEvent};
use bfe_transport::connection::Lane;
use bfe_transport::crypto::Identity;
use bfe_transport::endpoint::{Endpoint, Rendezvous};
use bfe_transport::layout::network_contract;
use serde_json::json;
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const FINGERPRINT: &str = "edge-ack-lanes-test";

fn turn(server: &mut UdpGameServer, client: &mut Endpoint) -> Vec<WorldPeerEvent> {
    let events = server.poll(|_| false);
    server.flush();
    let _ = client.pump(&mut |_, _, _, _| {});
    std::thread::sleep(Duration::from_millis(2));
    events
}

#[test]
fn an_edge_ack_reaches_the_battle_on_the_state_and_the_events_lane() {
    let identity = Identity::from_seed([41; 32]);
    let server_id = identity.id;
    let mut server = UdpGameServer::bind(0, Some("127.0.0.1"), identity, 8, 8, 100_000, FINGERPRINT.into(), FINGERPRINT.into()).unwrap();
    server.set_match(None);
    let address = SocketAddr::from(([127, 0, 0, 1], server.port));
    let (candidates, receiver) = mpsc::channel();
    candidates.send(address).unwrap();
    let alive = std::sync::Arc::new(());
    let me = Identity::from_seed([7; 32]);
    let id: String = me.id.iter().map(|b| format!("{b:02x}")).collect();
    let hello = serde_json::to_vec(&json!({"name": "acker", "protocol": network_contract::PROTOCOL, "profile": network_contract::PROFILE,
        "simulation": network_contract::SIMULATION, "content": FINGERPRINT})).unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut client = Endpoint::rendezvous(vec![socket], me, server_id, &hello, Rendezvous { candidates: receiver, start: None, alive: alive.clone() }).unwrap();
    let started = Instant::now();
    while !server.players().contains(&id) {
        assert!(started.elapsed() < Duration::from_secs(10), "admitted");
        turn(&mut server, &mut client);
    }
    drop(alive);

    // Sends one text message on `lane` and returns the acknowledgements the battle was handed.
    let mut on = |lane: Lane, message: serde_json::Value| -> Vec<serde_json::Value> {
        client.send(lane, true, &serde_json::to_vec(&message).unwrap()).unwrap();
        let mut acks = Vec::new();
        for _ in 0..40 {
            for event in turn(&mut server, &mut client) {
                if let WorldPeerEvent::EdgeAck { id: from, message } = event {
                    assert_eq!(from, id);
                    acks.push(message["ids"].clone());
                }
            }
        }
        acks
    };
    let ack = |ids: &[u32]| json!({"type": "entity-edge-ack", "epoch": 1, "generation": 1, "ids": ids});
    assert_eq!(on(Lane::State, ack(&[1, 2, 3])), [json!([1, 2, 3])], "a released client's acknowledgement");
    assert_eq!(on(Lane::Events, ack(&[4, 5])), [json!([4, 5])], "this client's acknowledgement");
    assert!(on(Lane::State, json!({"type": "chat", "text": "hi", "team": false})).is_empty());
    assert!(server.players().contains(&id), "other text on the state lane is dropped, not closed");
}
