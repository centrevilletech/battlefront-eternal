//! Run via the master's test/dedicated.mjs fixture. The test identities
//! have grants only in its ephemeral in-memory database.
use super::*;
use bfe_online::{account, identity::PlayerIdentity, master::MasterClient as PlayerMaster};
use bfe_server::{master_client::MasterClient, players, udp_server::RelayEvent};

fn test_identity(seed: u8) -> ServerIdentity {
    ServerIdentity::from_identity(Identity::from_seed([seed; 32]))
}

fn launch(
    base: &str,
    dir: &Path,
    seed: u8,
    restricted: bool,
) -> (LocalDedicatedServer, Arc<OnlineServer>) {
    let id = test_identity(seed);
    fs::write(
        dir.join("identity.json"),
        json!({"publicKey":id.public_key,"privateKey":id.private_key}).to_string(),
    )
    .unwrap();
    let mut config = ServerConfig::from_json_value(&json!({
        "onlineNoticeAccepted":true, "moderationNetwork":"blue", "verifiedOnly": restricted,
        "autoSpawn":true,"autoAssignTeams":true,"shareReports":!restricted, "master":base, "relayPolicy":"always",
        "stun":"127.0.0.1:3478", "bind":"127.0.0.1", "discovery":false,
    }))
    .unwrap();
    config.data = std::env::var("BFE_CONTENT_DIR")
        .unwrap_or_else(|_| minimal_content_dir(dir).to_string_lossy().into_owned());
    config.rotation = vec!["swbf1/nab2:rep:conquest".into()];
    config.game_port = Some(0);
    let local =
        LocalDedicatedServer::start(&config, &id, |_| false, |_, _, _, _, _, _| {}).unwrap();
    config.content = Some(local.content.clone());
    let info = browser_info(&config, &local.query, 0, &HashMap::new(), 0);
    let online = Arc::new(
        OnlineServer::new(
            config,
            dir,
            &NetworkContract::current().to_json(),
            local.query.clone(),
            Some(local.udp.clone()),
            Arc::new(move || info.clone()),
            Arc::new(|_| false),
        )
        .unwrap(),
    );
    if restricted {
        online.refresh_bans().unwrap();
    } else {
        online.start().unwrap();
    }
    let state = online.reachability();
    assert_eq!(state["globalBans"]["valid"], true, "{state}");
    assert_eq!(state["networkBans"]["member"], true, "{state}");
    (local, online)
}

fn relay(server: &LocalDedicatedServer) -> (MiniTurn, SocketAddr) {
    let mut turn = MiniTurn::new();
    let addr = turn.control.local_addr().unwrap();
    server
        .udp
        .lock()
        .unwrap()
        .open_relay(
            "test",
            addr,
            "player",
            "secret",
            &[IpAddr::V4(Ipv4Addr::LOCALHOST)],
        )
        .unwrap();
    let start = Instant::now();
    loop {
        turn.step();
        if let Some(event) = server.udp.lock().unwrap().relay_events().into_iter().next() {
            match event {
                RelayEvent::Ready { relayed, .. } => return (turn, relayed),
                RelayEvent::Failed { reason, .. } => panic!("test relay failed {reason}"),
            }
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn join(
    server: &LocalDedicatedServer,
    online: &OnlineServer,
    seed: u8,
    mut via: Option<(&mut MiniTurn, SocketAddr)>,
) -> Result<(Endpoint, u32, u32), String> {
    let address = via.as_ref().map_or_else(
        || format!("127.0.0.1:{}", server.port),
        |(_, addr)| addr.to_string(),
    );
    let hello = json!({"name":"Rook","protocol":layout_contract::PROTOCOL,"profile":layout_contract::PROFILE,
        "simulation":layout_contract::SIMULATION,"content":server.fingerprint});
    let mut client = Endpoint::connect(
        &address,
        Identity::from_seed([seed; 32]),
        online.identity.inner.id,
        hello.to_string().as_bytes(),
    )
    .unwrap();
    let start = Instant::now();
    let mut started = false;
    let mut welcome = None;
    loop {
        if let Some((turn, _)) = via.as_mut() {
            turn.step();
        }
        let mut reply = false;
        if let Err(e) = client.pump(&mut |lane, text, bytes, _| {
            if text && lane == Lane::Events {
                let msg: Value = serde_json::from_slice(bytes).unwrap();
                if msg["type"] == "welcome" {
                    welcome = Some((
                        serde_json::from_value(msg["tick"].clone()).unwrap(),
                        serde_json::from_value(msg["generation"].clone()).unwrap(),
                    ));
                }
                reply |= msg["type"] == "reply";
            }
        }) {
            return Err(client.failure(e));
        }
        if client.ready() && !started {
            started = true;
            client
                .send(
                    Lane::Events,
                    true,
                    br#"{"type":"call","id":1,"method":"start","args":{}}"#,
                )
                .unwrap();
            client.flush().unwrap();
        }
        if reply {
            let (tick, generation) = welcome.expect("welcome before start reply");
            return Ok((client, tick, generation));
        }
        assert!(start.elapsed() < Duration::from_secs(6), "join timeout");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn report(client: &mut Endpoint, target: &mut Endpoint) {
    client
        .send(
            Lane::Events,
            true,
            br#"{"type":"player-report","text":"/report"}"#,
        )
        .unwrap();
    client.flush().unwrap();
    let start = Instant::now();
    let mut seen = Vec::new();
    let mut sent = false;
    loop {
        target.pump(&mut |_, _, _, _| {}).unwrap();
        client
            .pump(&mut |lane, text, bytes, _| {
                if lane == Lane::Events && text {
                    let v: Value = serde_json::from_slice(bytes).unwrap();
                    if v["type"] == "chat" {
                        seen.push(v["text"].as_str().unwrap().to_string());
                    }
                }
            })
            .unwrap();
        if !sent {
            if let Some(code) = seen.iter().find_map(|s| s.strip_suffix("  Rook")) {
                let msg =
                    json!({"type":"player-report","text":format!("/report {code} vision share")});
                client
                    .send(Lane::Events, true, msg.to_string().as_bytes())
                    .unwrap();
                client.flush().unwrap();
                sent = true;
            }
        }
        if seen.iter().any(|s| s.contains("Network report queued")) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{seen:?}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
#[ignore = "requires the matching master repository's test/dedicated.mjs"]
fn two_dedicated_servers_enforce_a_signed_case_over_direct_and_relay() {
    let base = std::env::var("BFE_TEST_MASTER").expect("start the loopback test directory");
    let port = base
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    assert_ne!(port, 0);
    let a = temp_dir("moderation-public");
    let b = temp_dir("moderation-verified");
    let store = OperatorStore::open(&a).unwrap();
    assert!(store.is_open());
    let writer = players::install(&a);
    let (mut casual, first) = launch(&base, &a, 164, false);
    let (mut verified, second) = launch(&base, &b, 165, true);
    let target = PlayerMaster::new(&base, PlayerIdentity::from_seed([170; 32]));
    let player = target.identity().id_hex();
    let admin = MasterClient::new(&base, test_identity(166), true).unwrap();
    let review = |action: Value| {
        admin
            .request("/v1/moderation/review", "POST", Some(&action), 0)
            .unwrap()
    };
    let queue = |scope: &str, view: &str| {
        review(json!({"action":"queue","network":scope,"view":view,"page":0}))
    };
    let refresh = || {
        first.refresh_bans().unwrap();
        second.refresh_bans().unwrap();
    };

    assert!(join(&verified, &second, 170, None)
        .err()
        .unwrap()
        .contains("Verified"));
    let pending =
        account::query(&target, &json!({"action":"apply","agreement":"profile-1"})).unwrap();
    assert_eq!(pending["account"]["status"], "pending");
    let accounts = queue("official", "accounts");
    let row = &accounts["rows"][0];
    review(
        json!({"action":"verify","network":"official","account":row["id"],"expected":row["changed"],
        "status":"verified","note":"test fixture"}),
    );
    refresh();
    let (mut turn, path) = relay(&verified);
    let (mut on_relay, _, _) = join(&verified, &second, 170, Some((&mut turn, path))).unwrap();
    let (mut direct, tick, generation) = join(&casual, &first, 170, None).unwrap();
    let (mut witness, _, _) = join(&casual, &first, 171, None).unwrap();
    // Drive the actual input, pose and counter samplers before the report.
    for step in 1..=60 {
        let mut packet = build_sample_bni1_packet(1, generation, step, step + tick + 8);
        // Only the movement command. No synthetic team or spawn changes.
        packet[14..16].fill(0);
        packet.truncate(16 + 12 + 41);
        direct.send(Lane::State, false, &packet).unwrap();
        direct.flush().unwrap();
        turn.step();
        for client in [&mut on_relay, &mut direct, &mut witness] {
            client.pump(&mut |_, _, _, _| {}).unwrap();
        }
        std::thread::sleep(Duration::from_millis(18));
    }
    report(&mut witness, &mut direct);
    let start = Instant::now();
    let case = loop {
        let rows = queue("blue", "reports");
        if let Some(row) = rows["rows"].as_array().unwrap().first() {
            break row.clone();
        }
        assert!(start.elapsed() < Duration::from_secs(35), "missing report");
        for _ in 0..80 {
            turn.step();
            for client in [&mut on_relay, &mut direct, &mut witness] {
                client.pump(&mut |_, _, _, _| {}).unwrap();
            }
            std::thread::sleep(Duration::from_millis(12));
        }
    };
    assert_eq!(case["target"], player);
    let clip = review(json!({"action":"detail","network":"blue","id":case["id"]}));
    let text = clip["payload"].as_str().unwrap();
    assert!(verify(
        clip["publicKey"].as_str().unwrap(),
        &format!("BFE/review/1\n{text}"),
        clip["signature"].as_str().unwrap()
    ));
    assert!(!text.contains(&test_identity(171).id));
    assert!(!text.contains("Rook"));
    let sample: Value = serde_json::from_str(text).unwrap();
    assert!(!sample["before"].as_array().unwrap().is_empty());
    let track = sample["track"].as_array().unwrap();
    if std::env::var_os("BFE_CONTENT_DIR").is_some() {
        assert!(track.len() >= 2, "real infantry positions required");
        assert!(
            track
                .windows(2)
                .any(|p| p[0][1] != p[1][1] || p[0][3] != p[1][3]),
            "the player moved"
        );
    } else {
        // The socket fixture has input mailboxes but no simulated characters.
        assert!(track.is_empty(), "no invented positions");
    }
    assert!(!sample["after"].as_array().unwrap().is_empty());
    let listed = target.server_info(&first.id).unwrap();
    assert!(listed.moderation.unwrap().share_reports);
    let decision = review(
        json!({"action":"ban","network":"blue","id":case["id"],"target":player,"hours":1,"category":"vision","note":"fixture"}),
    );
    refresh();
    for host in [&casual, &verified] {
        assert!(!host.udp.lock().unwrap().has_peer(player));
    }
    assert!(casual.udp.lock().unwrap().has_peer(&test_identity(171).id));
    assert!(join(&casual, &first, 170, None)
        .err()
        .unwrap()
        .contains("Network suspension"));
    assert!(join(&verified, &second, 170, Some((&mut turn, path)))
        .err()
        .unwrap()
        .contains("Network suspension"));
    // An authenticated offer on the master websocket receives a useful
    // refusal before the server spends a relay allocation.
    use bfe_online::rendezvous::{self as rv, Signalling};
    let mut signalling = Signalling::open(&target).unwrap();
    let nonce = rv::new_nonce().unwrap();
    signalling
        .send(&first.id, "offer", &rv::offer_payload(&nonce, &[]))
        .unwrap();
    let answer = signalling
        .receive(Duration::from_secs(5))
        .unwrap()
        .expect("signed-in refusal");
    assert_eq!(
        rv::parse_refusal(&answer, &first.id, &[nonce]),
        Some(rv::Refusal::Network)
    );
    assert_eq!(casual.udp.lock().unwrap().relay_count(), 0);
    signalling.close();
    let status = account::query(&target, &json!({"action":"status"})).unwrap();
    assert_eq!(status["bans"][0]["id"], decision["id"]);
    account::query(
        &target,
        &json!({"action":"appeal","sanction":decision["id"],"message":"fixture appeal"}),
    )
    .unwrap();
    let appeal = queue("blue", "appeals");
    review(
        json!({"action":"appeal","network":"blue","id":appeal["rows"][0]["id"],"decision":"accepted","reply":"fixture appeal accepted"}),
    );
    refresh();
    let _restored = join(&verified, &second, 170, Some((&mut turn, path))).unwrap();
    let global = review(
        json!({"action":"ban","network":"official","id":null,"target":player,"hours":1,"category":"other","note":"fixture"}),
    );
    refresh();
    assert!(first.globally_banned(player) && second.globally_banned(player));
    assert!(join(&casual, &first, 170, None)
        .err()
        .unwrap()
        .contains("Official BFE"));
    review(json!({"action":"unban","network":"official","id":global["id"],"note":"fixture clear"}));
    refresh();
    assert!(!first.globally_banned(player) && !second.globally_banned(player));
    assert!(join(&casual, &first, 170, None).is_ok());
    first.close();
    second.close();
    casual.close();
    verified.close();
    players::close(writer);
    drop(store);
    fs::remove_dir_all(a).unwrap();
    fs::remove_dir_all(b).unwrap();
}
