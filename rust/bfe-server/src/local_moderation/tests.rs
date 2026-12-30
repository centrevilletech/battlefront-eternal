use super::{Participant, Room, Rules};
use crate::config::ServerConfig;
use serde_json::json;

#[test]
fn rules_round_trip_and_cannot_silently_expand_privileges() {
    let key = "a".repeat(64);
    let value = json!({"maxPlayers":8, "worldSpectators":true, "localModeration":{
        "adminKeys":[key], "reservedAdminSlots":1, "worldSpectatorKeys":[],
        "voteToKick":true, "pingLimitMs":350,"idleKickSeconds":300, "filterWords":["example"],
        "blockedNetworks":[{"address":"192.0.2.0","prefix":24,"expires":1900000000}]}});
    let cfg = ServerConfig::from_json_value(&value).unwrap();
    assert!(cfg.unknown_settings().is_empty());
    let rules = &cfg.local_moderation;
    assert_eq!(
        &ServerConfig::from_json_value(&cfg.to_json_value())
            .unwrap()
            .local_moderation,
        rules
    );
    assert!(rules.admin(&key));
    assert!(!rules.viewer(&key));
    assert!(!rules.slot_reserved(&key, 7, 8));
    assert!(rules.slot_reserved(&"b".repeat(64), 7, 8));
    assert!(!rules.slot_reserved(&"b".repeat(64), 6, 8));
    assert!(rules.blocked("::ffff:192.0.2.4".parse().unwrap(), 1_899_999_999));
    assert!(!rules.blocked("192.0.2.4".parse().unwrap(), 1_900_000_000));
    assert!(!rules.blocked("192.0.3.4".parse().unwrap(), 1_899_999_999));
    assert!(Rules::default().viewer(&key));
    for bad in [
        json!({"adminKey":[key]}),
        json!({"adminKeys":["x"]}),
        json!({"adminKeys":[key,key]}),
        json!({"worldSpectatorKeys":["Player"]}),
        json!({"reservedAdminSlots":1}),
        json!({"idleKickSeconds":1}),
        json!({"pingLimitMs":-5}),
        json!({"voteToKick":"yes"}),
        json!({"blockedNetworks":[{"address":"192.0.2.1","prefix":24,"expires":11111}]}),
        json!({"blockedNetworks":[{"address":"::","prefix":0,"expires":123}]}),
        json!({"blockedNetworks":[{"address":"::1","prefix":129,"expires":123}]}),
        json!({"filterWords":["A B"]}),
    ] {
        assert!(Rules::read(&bad, 8, true).is_err(), "{bad}");
    }
    assert!(Rules::read(&json!({"voteToKick":true}), 8, false).is_err());
}

#[test]
fn backoff_is_bounded_per_prefix_and_retries_do_not_extend_it() {
    let mut room = Room::default();
    let ip = "2001:db8:1111:2222::1".parse().unwrap();
    for _ in 0..5 {
        assert!(!room.password(ip, 0., || false));
    }
    assert!(
        !room.password("2001:db8:1111:2222::2".parse().unwrap(), 14999., || panic!(
            "not yet"
        ))
    );
    assert!(room.password("2001:db8:1111:2223::2".parse().unwrap(), 14999., || true));
    assert!(room.password(ip, 15000., || true));
    for i in 1..=2048 {
        assert!(!room.password(std::net::Ipv4Addr::from(i as u32).into(), 19000., || false));
    }
    assert_eq!(room.attempts.len(), 1024);
    assert!(!room.password(ip, 80_000., || false));
    assert_eq!(room.attempts.len(), 1);
}

#[test]
fn name_collisions_and_word_filter_preserve_unicode_and_bound_names() {
    let mut room = Room::default();
    room.configure(&Rules {
        filter_words: vec!["example".into()],
        ..Default::default()
    });
    assert_eq!(
        room.name("ROOK", ["Rook", "Rook #2"].into_iter()),
        "ROOK #3"
    );
    assert_eq!(
        room.name("Ｓea \u{202e} captain", std::iter::empty()),
        "Ｓea  captain"
    );
    assert_eq!(room.name("Server", std::iter::empty()), "Server #2");
    assert_eq!(
        room.mask("🍎, eX@ааmple! \u{200b}examples."),
        "🍎, *********! examples."
    );
    let name = "🪐".repeat(24);
    let other = room.name(&name, [name.as_str()].into_iter());
    assert_eq!(other.chars().count(), 24);
    assert_ne!(name, other);
}

/// A player's connection that measured this round trip at `at`.
fn link(rtt: f64, at: f64) -> bfe_transport::connection::Connection {
    use bfe_transport::{connection::Connection, crypto::Aead, handshake::Keys};
    let key = |own: u8| Aead::new([own; 32]).unwrap();
    let keys = Keys { send: key(1), receive: key(2), local: 1, remote: 2 };
    let mut link = Connection::new(keys, "127.0.0.1:9000".parse().unwrap(), at, rtt);
    link.rtt_sample_at = Some(at);
    link
}

#[test]
fn neutral_commands_and_keepalives_do_not_reset_inactivity_or_supply_ping() {
    let rules = Rules {
        idle_kick_seconds: 60,
        ping_limit_ms: 250,
        ..Default::default()
    };
    let mut p = Participant::new(0.);
    p.waiting(10_000.);
    p.input(20_000., [0., 1.], false);
    p.input(30_000., [0., 1.], true);
    p.input(89_999., [0., 1.], false);
    assert_eq!(p.removal(&rules, 89_999., &link(20., 89_999.)), None);
    assert!(p
        .removal(&rules, 90_000., &link(20., 90_000.))
        .unwrap()
        .contains("inactivity"));
    let mut p = Participant::new(0.);
    for (at, rtt) in [
        (0., 400.),
        (29_999., 251.),
        (29_999.5, 249.),
        (31_000., 400.),
        (40_000., 250.),
        (42_000., 700.),
    ] {
        assert_eq!(p.removal(&rules, at, &link(rtt, at)), None);
    }
    p.input(58_000., [0., 0.], true);
    assert!(p
        .removal(&rules, 72_000., &link(251., 72_000.))
        .unwrap()
        .contains("Latency"));
    assert!(p.removal(&Rules::default(), 1e8, &link(9999., 1e8)).is_none());
}

// His client stops reporting (or he goes silent) five seconds after the first high measure. The time above the limit goes
// on; it starts anew only when a lower round trip is measured.
#[test]
fn a_player_above_the_ping_limit_gains_nothing_by_holding_back_measures() {
    let rules = Rules { ping_limit_ms: 250, ..Default::default() };
    let mut p = Participant::new(0.);
    let held_back = link(400., 5_000.);
    for second in 0..30 { assert_eq!(p.removal(&rules, f64::from(second) * 1000., &held_back), None, "{second} s"); }
    assert!(p.removal(&rules, 30_000., &held_back).unwrap().contains("Latency"));
    let mut p = Participant::new(0.);
    assert_eq!(p.removal(&rules, 0., &held_back), None);
    assert_eq!(p.removal(&rules, 20_000., &link(100., 20_000.)), None);
    assert_eq!(p.removal(&rules, 30_000., &held_back), None);
    assert_eq!(p.removal(&rules, 59_999., &held_back), None);
    assert!(p.removal(&rules, 60_000., &held_back).is_some());
}

#[test]
fn a_gunner_who_turns_only_by_the_stick_is_not_removed_for_inactivity() {
    let rules = Rules { idle_kick_seconds: 60, ..Default::default() };
    // One view with the stick's axes, one command: no key, no look, no edge.
    let packet = |axis: f64| {
        let mut p = b"BNI1".to_vec();
        for n in [1u32, 1] { p.extend(n.to_le_bytes()); }
        p.extend([1, 1, 0, 0]);
        for n in [16u16, 0] { p.extend(n.to_le_bytes()); }
        for n in [axis, 0., 0., 0.] { p.extend(n.to_le_bytes()); }
        p.extend([0; 2]);
        for n in [1u32, 1] { p.extend(n.to_le_bytes()); }
        p.extend([0; 33]);
        crate::world_worker::decode_entity_input_for(&p, bfe_family::GameFamily::Swbf2).unwrap()
    };
    let mut p = Participant::new(0.);
    let mut play = |at: f64, axis: f64| {
        let command = &packet(axis).commands[0];
        p.input(at, command.look_total, command.moves());
        p.removal(&rules, at, &link(20., at))
    };
    for second in 1..=120 { assert_eq!(play(f64::from(second) * 1000., 0.125), None, "{second} s"); }
    assert_eq!(play(179_999., 0.), None);
    assert!(play(180_000., 0.).unwrap().contains("inactivity"));
}

#[test]
fn generated_private_envelopes_never_turn_malformed_commands_into_public_chat() {
    use crate::game_session::{GameSessionState, SessionAction};
    let mut session = GameSessionState::new("peer".into(), 0.);
    let mut seed = 0x825d3813u32;
    let mut draw = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let heads = [
        "/admin", "/players", "/mute", "/unmute", "/vote", "/report", "ordinary", "",
    ];
    let units = [
        " ", "\r", "\0", "\u{7f}", "\u{2066}", "\t", "☃", "𠮷", "/", "0", "5", "a", "z", "\u{200b}",
    ];
    let mut commands = 0;
    let mut rejected = 0;
    for i in 0..20_000 {
        let kind = if draw() & 1 == 0 {
            "player-command"
        } else {
            "player-report"
        };
        let mut line = heads[draw() % heads.len()].to_owned();
        let n = if i % 19 == 0 { 241 } else { draw() % 16 };
        for _ in 0..n {
            line.push_str(units[draw() % units.len()]);
        }
        let bytes = serde_json::to_vec(&json!({"type":kind,"text":line,"team":true})).unwrap();
        match session
            .on_events_message(&bytes, i as f64 * 6_000.)
            .as_slice()
        {
            [] => rejected += 1,
            [SessionAction::ClientChat { text, .. }] => {
                assert!(text.encode_utf16().count() <= 240);
                if kind == "player-command" {
                    assert!(bfe_online::text::player_command(text).is_some());
                } else {
                    assert!(text
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .eq_ignore_ascii_case("/report"));
                }
                commands += 1;
            }
            _ => panic!("unexpected command dispatch"),
        }
    }
    assert!(commands > 500 && rejected > 500);
}

#[test]
fn blocks_compare_only_the_configured_bits_of_each_address_family() {
    use super::Block;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    for (address, bits) in [
        (IpAddr::V4(Ipv4Addr::UNSPECIFIED), 32u8),
        (IpAddr::V6(Ipv6Addr::UNSPECIFIED), 128),
    ] {
        for prefix in 1..=bits {
            let block = Block {
                address,
                prefix,
                expires: 120,
            };
            assert!(block.valid());
            let rules = Rules {
                blocked_networks: vec![block],
                ..Default::default()
            };
            for bit in 0..bits {
                let mut bytes = [0u8; 16];
                bytes[usize::from(bit / 8)] = 1 << (7 - bit % 8);
                let peer = if bits == 128 {
                    IpAddr::V6(bytes.into())
                } else {
                    IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(&bytes[..4]).unwrap()))
                };
                assert_eq!(
                    rules.blocked(peer, 119),
                    bit >= prefix,
                    "prefix {prefix} bit {bit}"
                );
                assert!(!rules.blocked(peer, 120));
            }
        }
    }
}
