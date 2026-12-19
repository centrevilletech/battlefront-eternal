use super::*;
use crate::config::ServerConfig;
use bfe_transport::endpoint::Endpoint;

// The public endpoint is inert. The proxy below runs entirely on loopback.
fn tunnel_config() -> ServerConfig {
    ServerConfig::from_json_value(&json!({
        "relayPolicy": "external", "externalEndpoint": "1.1.1.1:31143",
        "bind": "127.0.0.1", "discovery": false
    })).unwrap()
}

#[test]
fn external_settings_round_trip_and_require_a_local_listener() {
    let mut cfg = tunnel_config();
    cfg.check_external().unwrap();
    let saved = cfg.to_json_value();
    assert_eq!(saved["externalEndpoint"], "1.1.1.1:31143");
    assert_eq!(ServerConfig::from_json_value(&saved).unwrap().external_endpoint, cfg.external_endpoint);
    assert!(cfg.password.is_none() && saved.get("password").is_none());
    assert_eq!(cfg.listed_policy(), "always");
    cfg.discovery = true;
    assert!(cfg.check_external().is_err());
    cfg.discovery = false;
    cfg.bind = Some("0.0.0.0".into());
    assert!(cfg.check_external().is_err());
    cfg.bind = Some("127.0.0.1".into());
    cfg.external_endpoint = None;
    assert!(cfg.check_external().is_err());
}

#[test]
fn external_invalid_password_override_never_opens_a_public_game() {
    let mut cfg = tunnel_config();
    let bad = cfg.apply_env(|k| (k == "BFE_SERVER_PASSWORD").then(|| "x".repeat(65)));
    assert!(!bad.is_empty() && cfg.check_external().is_err());
    cfg.apply_env(|k| (k == "BFE_SERVER_PASSWORD").then(|| "local-test".into()));
    cfg.check_external().unwrap();
    assert!(cfg.password.is_some() && cfg.to_json_value().get("password").is_none());
}

fn bind(host: &str, limit: usize) -> UdpGameServer {
    UdpGameServer::bind(
        0, Some(host), Identity::from_seed([42; 32]), 12, limit, 100_000,
        "content".into(), "fingerprint".into(),
    ).unwrap()
}

fn tunnel(limit: usize) -> UdpGameServer {
    let mut game = bind("127.0.0.1", limit);
    game.configure_routing(&ServerConfig {
        max_players_per_address: Some(limit), ..tunnel_config()
    }).unwrap();
    game
}

#[test]
fn external_requires_actual_loopback_bind_and_never_offers_direct_paths() {
    assert!(bind("0.0.0.0", 8).configure_routing(&tunnel_config()).is_err());
    let mut game = tunnel(8);
    assert!(game.candidates().is_empty());
    assert!(game.relays.via_tunnel("[::ffff:127.23.45.67]:9000".parse().unwrap()));
    for other in ["126.255.255.255:9000", "128.0.0.0:9000", "192.168.1.1:9000", "[::1]:9000"] {
        assert!(!game.relays.via_tunnel(other.parse().unwrap()));
    }
    assert!(!game.punch_one("192.0.2.55", 9000));
    assert!(game.send_binding("127.0.0.1:9000".parse().unwrap()).is_none());
}

#[test]
fn external_port_cannot_be_repurposed_by_a_rotation() {
    let mut game = tunnel(8);
    let cfg = ServerConfig { relay_policy: "always".into(), ..ServerConfig::default() };
    assert!(game.configure_routing(&cfg).is_err());
    assert!(game.relays.via_tunnel("127.23.45.67:12345".parse().unwrap()));
    assert!(!game.punch_one("192.0.2.55", 9000));
}

// Keep successful client and forwarding sockets alive across subsequent joins.
// Linux routes all of 127/8. Other platforms may require explicit alias setup.
fn join(
    game: &mut UdpGameServer,
    seed: u8,
    alias: u8,
    password: Option<&str>,
    banned: bool,
) -> Result<(Endpoint, UdpSocket), String> {
    let listen = game.socket.local_addr().unwrap();
    let ip = if cfg!(target_os = "linux") { Ipv4Addr::new(127, 0, 0, alias) } else { Ipv4Addr::LOCALHOST };
    let proxy = UdpSocket::bind((ip, 0)).unwrap();
    proxy.set_nonblocking(true).unwrap();
    let addr = proxy.local_addr().unwrap();
    let mut hello = json!({
        "protocol": network_contract::PROTOCOL, "profile": network_contract::PROFILE,
        "simulation": network_contract::SIMULATION, "content": game.fingerprint
    });
    if let Some(password) = password { hello["password"] = password.into(); }
    let identity = Identity::from_seed([seed; 32]);
    let id = identity.id_hex();
    let mut client = Endpoint::connect(
        &addr.to_string(), identity, Identity::from_seed([42; 32]).id, hello.to_string().as_bytes(),
    ).unwrap();
    let mut buf = [0; 2048];
    let mut player = None;
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        assert!(Instant::now() < deadline, "proxy join timed out");
        if let Err(e) = client.pump(&mut |_, _, _, _| {}) {
            return Err(client.failure(e));
        }
        while let Ok((len, from)) = proxy.recv_from(&mut buf) {
            let to = if from == listen { player.unwrap() } else { player = Some(from); listen };
            proxy.send_to(&buf[..len], to).unwrap();
        }
        game.poll(|key| banned && key == id);
        if client.ready() {
            assert_eq!(game.peers[&id].peer.path.address, addr);
            assert_eq!(client.path(), Some(addr));
            return Ok((client, proxy));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn rejected(reason: &str) -> String {
    format!("server closed connection ({}): {reason}", close_code::REJECTED)
}

#[test]
fn external_proxy_enforces_identity_bans_and_passwords() {
    let mut game = tunnel(8);
    assert_eq!(join(&mut game, 1, 1, None, true).err(), Some(rejected("You are banned from this server.")));
    game.password = crate::config::Password::new("local-test");
    assert_eq!(join(&mut game, 2, 2, None, false).err(), Some(rejected(NEEDS_PASSWORD)));
    assert_eq!(join(&mut game, 3, 3, Some("wrong"), false).err(), Some(rejected(WRONG_PASSWORD)));
    assert_eq!(game.player_count(), 0);
    let _accepted = join(&mut game, 4, 4, Some("local-test"), false).unwrap();
    assert_eq!(game.player_count(), 1);
}

#[test]
fn external_password_hold_is_shared_across_proxy_aliases() {
    let mut game = tunnel(8);
    game.password = crate::config::Password::new("local-test");
    for alias in 1..=5 {
        assert_eq!(join(&mut game, alias, alias, Some("wrong"), false).err(), Some(rejected(WRONG_PASSWORD)));
    }
    assert_eq!(join(&mut game, 6, 6, Some("local-test"), false).err(), Some(rejected(WRONG_PASSWORD)));
    assert_eq!(game.player_count(), 0);
}

#[test]
fn tunnel_aliases_share_one_network_but_a_player_can_reconnect_at_the_limit() {
    let mut game = tunnel(2);
    let _first = join(&mut game, 1, 1, None, false).unwrap();
    let _second = join(&mut game, 2, 2, None, false).unwrap();
    assert_eq!(join(&mut game, 3, 3, None, false).err(),
        Some(rejected("Too many players are connected from your network.")));
    let _rejoin = join(&mut game, 1, 4, None, false).unwrap();
    assert_eq!(game.player_count(), 2);
    assert_eq!(game.by_prefix.len(), 1);
    assert_eq!(game.by_prefix["127.0.0.1"], 2);
    assert!(game.stats().iter().all(|p| p["net"]["path"]["kind"] == "tunnel"));
}

#[test]
fn ordinary_loopback_players_still_share_a_host_without_the_tunnel_cap() {
    for policy in ["auto", "never", "always"] {
        let mut game = bind("127.0.0.1", 1);
        let cfg = ServerConfig { relay_policy: policy.into(), ..ServerConfig::default() };
        game.configure_routing(&cfg).unwrap();
        let _first = join(&mut game, 1, 1, None, false).unwrap();
        let _second = join(&mut game, 2, 1, None, false).unwrap();
        assert_eq!(game.player_count(), 2);
        assert!(game.stats().iter().all(|p| p["net"]["path"]["kind"] == "direct"));
    }
}

#[test]
fn a_larger_tunnel_does_not_raise_the_turn_network_limit() {
    let mut cfg = tunnel_config();
    cfg.max_players_per_address = Some(1);
    assert_eq!(cfg.tunnel_limit(), 1);
    let mut saved = cfg.to_json_value();
    for bad in [json!(0), json!(65), json!("2")] {
        saved["tunnelSessionLimit"] = bad;
        assert!(ServerConfig::from_json_value(&saved).is_err());
    }
    saved["tunnelSessionLimit"] = json!(2);
    let cfg = ServerConfig::from_json_value(&saved).unwrap();
    assert_eq!(cfg.to_json_value()["tunnelSessionLimit"], 2);
    let mut game = bind("127.0.0.1", 1);
    game.configure_routing(&cfg).unwrap();
    assert_eq!(game.endpoint.max_sessions_per_prefix, Some(1));
    let _first = join(&mut game, 1, 1, None, false).unwrap();
    assert!(game.tunnel_available("new"));
    let _second = join(&mut game, 2, 2, None, false).unwrap();
    assert!(!game.tunnel_available("new"));
    assert!(join(&mut game, 3, 3, None, false).is_err());
    assert_eq!(game.tunnel_sessions(), 2);
}

#[test]
fn a_full_game_rechecks_the_returning_identity_before_replacing_its_slot() {
    let mut game = tunnel(4);
    game.max_players = 1;
    game.password = crate::config::Password::new("local-test");
    let _first = join(&mut game, 1, 1, Some("local-test"), false).unwrap();
    assert_eq!(join(&mut game, 2, 2, Some("local-test"), false).err(), Some(rejected("The server is full.")));
    assert_eq!(join(&mut game, 1, 2, Some("wrong"), false).err(), Some(rejected(WRONG_PASSWORD)));
    assert_eq!(join(&mut game, 1, 2, Some("local-test"), true).err(), Some(rejected("You are banned from this server.")));
    let _replacement = join(&mut game, 1, 3, Some("local-test"), false).unwrap();
    assert_eq!(game.player_count(), 1);
}
