//! Opt-in routing check. The runner provides an isolated IPv4 network,
//! a disposable coturn instance and a fresh XDG_DATA_HOME. No public master.
use crate::browser_info::BrowserInfo;
use crate::config::ServerConfig;
use crate::master_client::SignalEnvelope;
use crate::network_contract::NetworkContract;
use crate::online_server::OnlineServer;
use crate::udp_server::UdpGameServer;
use bfe_online::relay_ping::BrowserPings;
use bfe_online::{ServerBrowser, ServerEntry};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires isolated coturn lab and disposable profile"]
fn private_lobby_round_trip() {
    let var = |k| std::env::var(k).unwrap();
    let mode = var("BFE_TEST_ROUTE");
    let turn: SocketAddr = var("BFE_TEST_TURN").parse().unwrap();
    let tunnel: SocketAddr = var("BFE_TEST_TUNNEL").parse().unwrap();
    let master = var("BFE_MASTER_URL");
    let listener = TcpListener::bind(
        master
            .strip_prefix("http://127.0.0.1:")
            .map(|p| format!("127.0.0.1:{p}"))
            .unwrap(),
    )
    .unwrap();
    listener.set_nonblocking(true).unwrap();
    let dir = std::path::PathBuf::from(var("XDG_DATA_HOME")).join("route-test");
    std::fs::create_dir(&dir).unwrap();
    let external = !matches!(mode.as_str(), "always" | "auto");
    let cfg = ServerConfig {
        online_notice_accepted: true,
        master,
        discovery: false,
        bind: Some("127.0.0.1".into()),
        honor_global_bans: false,
        relay_policy: if external {
            "external".into()
        } else {
            mode.clone()
        },
        external_endpoint: if external {
            Some(tunnel.to_string().parse().unwrap())
        } else {
            None
        },
        ..Default::default()
    };
    let proxy = mode == "proxy";
    let game_port = if proxy {
        var("BFE_TEST_PROXY_PORT").parse().unwrap()
    } else {
        0
    };
    let game = UdpGameServer::bind(
        game_port,
        Some("127.0.0.1"),
        bfe_transport::crypto::Identity::generate().unwrap(),
        8,
        1,
        100_000,
        "content".into(),
        "fingerprint".into(),
    )
    .unwrap();
    let local = SocketAddr::from(([127, 0, 0, 1], game.port()));
    let game = Arc::new(Mutex::new(game));
    let server = OnlineServer::new(
        cfg,
        &dir,
        &NetworkContract::current().to_json(),
        "?map=nab2".into(),
        Some(game.clone()),
        Arc::new(BrowserInfo::default),
        Arc::new(|_| false),
    )
    .unwrap();
    if mode == "paused" {
        server.set_tunnel_offers(false).unwrap();
    }
    let answers = server.master.capture_signals();
    let front = UdpSocket::bind(if proxy {
        "127.0.0.1:0".parse().unwrap()
    } else {
        tunnel
    })
    .unwrap();
    let back = UdpSocket::bind("127.0.0.1:0").unwrap();
    front.set_nonblocking(true).unwrap();
    back.set_nonblocking(true).unwrap();
    let mut browser = ServerBrowser::default();
    let token = browser.begin_refresh(false).unwrap();
    // The directory attaches the signed server ID to the heartbeat.
    let mut listing: ServerEntry = serde_json::from_value(server.listing()).unwrap();
    listing.id = server.id.clone();
    browser.finish_refresh_ok(token, vec![listing], 0);
    let mut pings = BrowserPings::default();
    let mut socket = None;
    let mut credentials = 0;
    let mut origin = None;
    let mut buf = [0; 4096];
    let start = Instant::now();
    let mut offers = 0;
    let mut tickets = 0;
    let mut turn_answer = false;
    let mut tunnel_answer = false;
    let blank = matches!(mode.as_str(), "no-client-relay" | "both-down" | "echo");
    while start.elapsed() < Duration::from_secs(5) {
        pings.poll(&mut browser);
        if let Ok((mut stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let n = stream.peek(&mut buf).unwrap();
            let head = String::from_utf8_lossy(&buf[..n]);
            if head.starts_with("GET /v1/signal?") {
                let mut ws = tungstenite::accept(stream).unwrap();
                let msg: Value =
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                let payload = msg["payload"].as_str().unwrap();
                let body: Value = serde_json::from_str(payload).unwrap();
                assert_eq!(body["relayIp"], turn.ip().to_string());
                assert_eq!(body["latency"], 2);
                assert_eq!(body.as_object().unwrap().len(), 3);
                assert_eq!(msg["to"], server.id);
                offers += 1;
                server.handle_signal(&SignalEnvelope {
                    from: "a".repeat(64),
                    msg_type: "offer".into(),
                    payload: payload.into(),
                });
                socket = Some(ws);
            } else {
                let body = if head.starts_with("POST /v1/relay-credentials") {
                    credentials += 1;
                    if mode == "no-client-relay"
                        || (credentials > 1
                            && matches!(mode.as_str(), "tunnel" | "proxy" | "both-down" | "echo"))
                    {
                        json!({})
                    } else {
                        json!({"username":"lab","credential":var("BFE_TEST_PASSWORD"),
                            "urls":[format!("turn:{turn}?transport=udp")]})
                    }
                } else {
                    assert!(head.starts_with("POST /v1/signal-ticket"));
                    json!({"ticket":"test","expires":0})
                }
                .to_string();
                let _ = stream.read(&mut buf).unwrap();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
                stream.shutdown(std::net::Shutdown::Write).unwrap();
                let _ = stream.read(&mut buf);
            }
        }
        game.lock().unwrap().poll(|_| false);
        server.pump_relays();
        while let Ok(wire) = answers.try_recv() {
            let msg: Value = serde_json::from_str(&wire).unwrap();
            let ticket: Value = serde_json::from_str(msg["payload"].as_str().unwrap()).unwrap();
            let dest: SocketAddr = ticket["endpoint"].as_str().unwrap().parse().unwrap();
            if dest == tunnel {
                tunnel_answer = true;
            } else {
                assert_eq!(dest.ip(), turn.ip());
                turn_answer = true;
            }
            tickets += 1;
            let envelope = json!({"from":server.id,"type":"answer","payload":msg["payload"]});
            socket
                .as_mut()
                .unwrap()
                .send(tungstenite::Message::Text(envelope.to_string().into()))
                .unwrap();
        }
        if let Ok((n, from)) = front.recv_from(&mut buf) {
            assert_eq!(from.ip(), turn.ip(), "a direct packet reached the tunnel");
            origin = Some(from);
            match mode.as_str() {
                "silent" | "both-down" => {}
                "echo" => {
                    front.send_to(&buf[..n], from).unwrap();
                }
                _ => {
                    back.send_to(&buf[..n], local).unwrap();
                }
            }
        }
        if let Ok((n, from)) = back.recv_from(&mut buf) {
            assert_eq!(from, local);
            front.send_to(&buf[..n], origin.unwrap()).unwrap();
        }
        if browser.servers()[0].latency_ms.is_some() && (mode != "external" || turn_answer) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let measured = browser.servers()[0].latency_ms;
    eprintln!("ROUTE {mode} offers={offers} tickets={tickets} credentials={credentials} tunnel_ticket={tunnel_answer} TURN_ticket={turn_answer} rtt_ms={measured:?}");
    assert_eq!(measured.is_none(), blank);
    assert_eq!(offers, usize::from(mode != "no-client-relay"));
    assert_eq!(
        tunnel_answer,
        external && !matches!(mode.as_str(), "paused" | "no-client-relay")
    );
    assert_eq!(origin.is_some(), tunnel_answer && !proxy);
    assert_eq!(
        turn_answer,
        matches!(
            mode.as_str(),
            "auto" | "always" | "paused" | "silent" | "external"
        )
    );
    let mut game = game.lock().unwrap();
    assert_eq!(game.endpoint.total_sessions(), 0);
    assert_eq!(game.player_count(), 0);
    assert!(server.offers.lock().unwrap().is_empty());
    game.close_relay(super::LOBBY);
    drop(game);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The runner starts a standalone UDP proxy. After the first join it stops
/// forwarding, leaving the old session in the last player slot.
#[test]
#[ignore = "requires isolated coturn and an independent local UDP proxy"]
fn tunnel_join_then_turn_reconnect() {
    use crate::udp_server::{RelayEvent, WRONG_PASSWORD};
    use bfe_transport::crypto::Identity;
    use bfe_transport::endpoint::Endpoint;
    let var = |k| std::env::var(k).unwrap();
    let turn: SocketAddr = var("BFE_TEST_TURN").parse().unwrap();
    let tunnel = var("BFE_TEST_TUNNEL");
    let identity = Identity::generate().unwrap();
    let server_id = identity.id;
    let mut game = UdpGameServer::bind(
        var("BFE_TEST_PROXY_PORT").parse().unwrap(),
        Some("127.0.0.1"),
        identity,
        1,
        1,
        100_000,
        "content".into(),
        "fingerprint".into(),
    )
    .unwrap();
    game.configure_routing(&ServerConfig {
        bind: Some("127.0.0.1".into()),
        discovery: false,
        relay_policy: "external".into(),
        external_endpoint: Some(tunnel.parse().unwrap()),
        ..Default::default()
    })
    .unwrap();
    game.password = crate::config::Password::new("local-test");
    let player = Identity::generate().unwrap();
    let wire = NetworkContract::current();
    let connect = |password: &str| {
        let hello = json!({"protocol":wire.protocol,"profile":wire.profile,
            "simulation":wire.simulation,"content":"fingerprint","password":password});
        Endpoint::connect(
            &tunnel,
            player.clone(),
            server_id,
            hello.to_string().as_bytes(),
        )
        .unwrap()
    };
    let pump = |game: &mut UdpGameServer, client: &mut Endpoint| -> Result<(), String> {
        let start = Instant::now();
        while !client.ready() {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "handshake timed out"
            );
            if let Err(e) = client.pump(&mut |_, _, _, _| {}) {
                return Err(client.failure(e));
            }
            game.poll(|_| false);
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    };
    assert!(pump(&mut game, &mut connect("wrong"))
        .unwrap_err()
        .contains(WRONG_PASSWORD));
    assert_eq!(game.player_count(), 0);
    let mut first = connect("local-test");
    pump(&mut game, &mut first).unwrap();
    assert_eq!(game.stats()[0]["net"]["path"]["kind"], "tunnel");
    assert_eq!(game.player_count(), 1);
    let profile = std::path::PathBuf::from(var("XDG_DATA_HOME"));
    std::fs::write(profile.join("stop-forwarding"), b"").unwrap();
    let start = Instant::now();
    while !profile.join("stopped").exists() {
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
    }
    game.open_relay(
        &player.id_hex(),
        turn,
        "lab",
        &var("BFE_TEST_PASSWORD"),
        &[var("BFE_TEST_PLAYER_IP").parse().unwrap()],
    )
    .unwrap();
    let start = Instant::now();
    let relayed = loop {
        assert!(start.elapsed() < Duration::from_secs(3));
        game.poll(|_| false);
        if let Some(event) = game.relay_events().into_iter().next() {
            match event {
                RelayEvent::Ready { relayed, .. } => break relayed,
                RelayEvent::Failed { reason, .. } => panic!("{reason}"),
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut reconnect = connect("local-test");
    reconnect.pump(&mut |_, _, _, _| {}).unwrap();
    assert!(reconnect.add_candidate(relayed));
    pump(&mut game, &mut reconnect).unwrap();
    assert_eq!(reconnect.path(), Some(relayed));
    assert_eq!(game.stats()[0]["net"]["path"]["kind"], "relay");
    assert_eq!(game.player_count(), 1);
    assert_eq!(game.players(), vec![player.id_hex()]);
    eprintln!("GAME wrong password rejected, tunnel joined, TURN reconnected, one slot");
}
