//! One player on a mixed rotation, against a real server on one port: a 2005
//! battle sat out, a 2004 battle played, and a 2005 battle sat out again. Every
//! move between battles is the client's own (the sit-out session's, the battle
//! receiver's announcement, the readiness probe and the join), with no action
//! of the player's. The server hosts the 2005 battles under the test-only open
//! gate; the client sits them out because its gate is closed, though it has
//! the map, because it lacks the map, or because its copy of the map is not
//! the server's: then it offers its own digest, the server signs the sit-out
//! role, and the join's connection goes to the map-free session. And the
//! mirror: a player with only the 2005 game sits the 2004 battles out by the
//! same rule and plays the 2005 one between them.
#[path = "../../bfe-server/tests/common/mod.rs"]
mod common;

use bfe_client::online::{
    info, lobby_client::LobbyClient, match2005, receiver::Receiver, rotation::Probe,
    sitout::{Next, SitOut, Why},
};
use bfe_family::{Gate, GameFamily};
use bfe_server::{config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer};
use bfe_transport::connection::Lane;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn scratch(name: &str) -> PathBuf {
    let bytes = bfe_transport::crypto::random::<8>().unwrap_or([0x33; 8]);
    let dir = std::env::temp_dir().join(format!("bfe-client-rotation-{name}-{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Steps `step` every few milliseconds until it gives a value, for at most `seconds`.
fn until<T>(seconds: u64, what: &str, mut step: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = step() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(seconds), "{what}: not within {seconds} s");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Joins what the server runs, a battle of `family`, and sits it out: the
/// map-free connection, its notice and (when `board`) its score table. A
/// client whose copy of the map is another than the server's offers it; the
/// server's signed answer gives the sit-out role, and the connection, with
/// what it held while that answer was checked (as the battle client holds
/// it), goes to the map-free session.
fn sit_out_of(address: &str, root: &Path, key: &Path, gate: Gate, why: Why, token: &str, family: GameFamily, board: bool) -> SitOut {
    let (server, selection, mut endpoint) = info::prepare(address, root, key, "Pilot", None, None, gate).unwrap();
    assert_eq!(selection.family, family);
    assert!(server.query.contains(token), "{}", server.query);
    let expected = selection.join.clone().unwrap();
    let client = if why == Why::OtherData {
        assert!(!selection.sits_out() && expected.content.is_some(), "a client with a copy of the map offers it");
        let mut held = match2005::Held::default();
        until(10, "the signed answer", || {
            endpoint.pump(&mut |lane, text, bytes, now| if text || lane == Lane::State { assert!(held.hold(text, bytes, now)); }).unwrap();
            endpoint.ready().then_some(())
        });
        let joined = match2005::accept(&endpoint.server_hello, &expected).unwrap();
        assert_eq!(joined.role, match2005::Role::SitOut, "another digest is given the sit-out role");
        LobbyClient::resume(endpoint, expected, held)
    } else {
        assert!(selection.sits_out(), "a join that does not play the battle sits it out");
        LobbyClient::connect(endpoint, expected)
    };
    let mut sitting = SitOut::new(client, address.to_string(), server.query.clone(), why);
    until(10, "the sit-out notice and score table", || {
        assert_eq!(sitting.step(), Ok(None));
        (sitting.client.joined().is_some() && sitting.client.lobby.notice.is_some() && (!board || sitting.client.lobby.board.is_some())).then_some(())
    });
    sitting
}

/// [`sit_out_of`] a 2005 battle, with its score table.
fn sit_out(address: &str, root: &Path, key: &Path, gate: Gate, why: Why, token: &str) -> SitOut {
    sit_out_of(address, root, key, gate, why, token, GameFamily::Swbf2, true)
}

/// A content root with the 2004 content of `real` (each of its entries
/// linked) or, without it, the invented 2004 map; and the invented 2005 battle
/// when asked. Returns the root and the 2004 map the rotation plays.
fn content_root(dir: &Path, real: Option<&Path>, with_2005: bool) -> (PathBuf, &'static str) {
    let (root, map) = match real {
        Some(real) => {
            let root = dir.join("content");
            std::fs::create_dir_all(&root).unwrap();
            for entry in std::fs::read_dir(real).unwrap().flatten() {
                if entry.file_name() != "swbf2" {
                    link(&entry.path(), &root.join(entry.file_name()));
                }
            }
            (root, "geo1")
        }
        None => (common::minimal_content_dir(dir), "nab2"),
    };
    if with_2005 {
        common::invented_battle(&GameFamily::Swbf2.content_dir(&root));
    }
    (root, map)
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) {
    std::os::unix::fs::symlink(from, to).unwrap();
}
#[cfg(not(unix))]
fn link(_: &Path, _: &Path) {
    unreachable!("prepared content is linked on Unix only");
}

/// The client's copy of the 2005 map: none, the server's, or another.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copy2005 { Missing, Same, Other }

fn drive(name: &str, gate: Gate, copy: Copy2005) {
    let dir = scratch(name);
    // With the player's prepared content the 2004 battle is a real one, which
    // sends state; the invented 2004 map admits no world, so only its welcome.
    let real = std::env::var_os("BFE_CONTENT_DIR").map(PathBuf::from).filter(|p| cfg!(unix) && p.join("maps").join("geo1").is_dir());
    let (root, map_2004) = content_root(&dir.join("server"), real.as_deref(), true);
    // The client's own copy: the same 2004 content, and the 2005 map when asked,
    // the server's or one whose classes have other energy.
    let (client_root, _) = content_root(&dir.join("client"), real.as_deref(), copy != Copy2005::Missing);
    if copy == Copy2005::Other {
        let units = GameFamily::Swbf2.content_dir(&client_root).join("sides/rep/units.json");
        let other = std::fs::read_to_string(&units).unwrap().replace(r#"["EnergyBar","50"]"#, r#"["EnergyBar","83"]"#);
        std::fs::write(&units, other).unwrap();
    }
    let entry_2004 = format!("swbf1/{map_2004}:rep:conquest");
    let key = dir.join("player.key");
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = |entry: &str| ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec![entry.into()], game_port: Some(0),
        discovery: false, gate: bfe_test_gate::OPEN, ..Default::default() };
    let (first_token, second_token, third_token) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
    // What the server announces: the exact query its next battle runs.
    let next_query = |entry: &str, token: &str| {
        let config = config(entry);
        let query = bfe_server::config::query_for_rotation(entry, &config.ai).unwrap();
        bfe_server::local_server::with_match_param(&bfe_server::config::with_friendly_fire(&query, config.friendly_fire), token)
    };
    let why = if copy == Copy2005::Other { Why::OtherData } else { Why::NoMap };

    // 1. A 2005 battle, sat out.
    let first = LocalDedicatedServer::start_with_match_token(&config("swbf2/yard:cw:duel"), &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&first_token), None).unwrap();
    let port = first.port;
    let address = format!("127.0.0.1:{port}");
    let mut sitting = sit_out(&address, &client_root, &key, gate, why, &first_token);
    assert!(sitting.message().starts_with("SITTING OUT: "), "{}", sitting.message());
    if copy == Copy2005::Other {
        assert!(sitting.message().contains("other Battlefront II data"), "{}", sitting.message());
    }
    println!("{name}: {}", sitting.message());

    // 2. The server announces a 2004 battle and runs it on the same port: the
    //    session follows it once the server names it.
    first.match_rotate(&next_query(&entry_2004, &second_token), 200);
    until(10, "the announcement", || { sitting.step().unwrap(); sitting.client.lobby.next.is_some().then_some(()) });
    let handed = first.hand_over();
    let second = LocalDedicatedServer::start_with_match_token(&config(&entry_2004), &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&second_token), Some(handed)).unwrap();
    let played = second.ready.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(played, real.is_some(), "a real 2004 battle admits its world");
    second.udp.lock().unwrap().pending_match = None;
    assert_eq!(second.port, port);
    let next = until(30, "the next battle", || sitting.step().unwrap());
    assert!(matches!(&next, Next::Announced(query) if query.contains(&second_token)), "{next:?}");
    drop(sitting);

    // 3. The 2004 battle, played: the released hello, the welcome and state.
    let (server, selection, mut endpoint) = info::prepare(&address, &client_root, &key, "Pilot", None, None, gate).unwrap();
    assert_eq!((selection.family, selection.join.is_none()), (GameFamily::Swbf1, true));
    assert!(server.query.contains(&second_token));
    // The battle's announcements go through the battle receiver.
    let mut receiver = Receiver::new(serde_json::json!({}));
    let (mut state, mut welcomed, mut started) = (0usize, false, false);
    let take = |receiver: &mut Receiver, welcomed: &mut bool, text: bool, bytes: &[u8], now: f64| {
        let Ok(event) = serde_json::from_slice::<serde_json::Value>(bytes) else { return };
        match event["type"].as_str() {
            Some("welcome") if text => *welcomed = true,
            Some("match") if text => receiver.message(true, bytes, now),
            _ => {}
        }
    };
    until(30, "the 2004 battle's welcome and state", || {
        endpoint.pump(&mut |lane, text, bytes, now| {
            if text { take(&mut receiver, &mut welcomed, text, bytes, now); } else if lane == Lane::State { state += 1; }
        }).unwrap();
        if welcomed && !started {
            started = endpoint.send(Lane::Events, true, br#"{"type":"call","id":1,"method":"start","args":{}}"#).unwrap();
            endpoint.flush().unwrap();
        }
        (welcomed && (!played || state >= 3)).then_some(())
    });
    println!("{name}: 2004 battle on {map_2004}: {state} state datagrams");

    // 4. The server announces a 2005 battle: the battle's receiver takes it as
    //    a current one, the readiness probe finds the server running it, and the
    //    join sits it out.
    let scenario = bfe_online::scenario::Labels { display_name: "The yard".into(), label: "Late shift".into() };
    second.announce_rotation(&next_query("swbf2/yard:cw:duel", &third_token), 200., Some(scenario));
    assert_eq!(second.udp.lock().unwrap().joiner_match_event().unwrap()["scenario"]["label"], "Late shift");
    until(10, "the 2005 announcement", || {
        endpoint.pump(&mut |_, text, bytes, now| if text { take(&mut receiver, &mut welcomed, text, bytes, now); }).unwrap();
        (receiver.next_match.is_some() || receiver.error().is_some()).then_some(())
    });
    assert!(receiver.error().is_none(), "an announced 2005 battle is not refused: {:?}", receiver.error());
    let next = receiver.next_match.as_ref().unwrap();
    let caption = next.scenario.as_ref().unwrap();
    assert_eq!(caption.title, "The yard");
    assert_eq!(caption.label, "Late shift");
    assert_eq!(caption.detail, "BFII · CW · duel");
    let announced = next.query.clone();
    let handed = second.hand_over();
    let third = LocalDedicatedServer::start_with_match_token(&config("swbf2/yard:cw:duel"), &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&third_token), Some(handed)).unwrap();
    third.udp.lock().unwrap().pending_match = None;
    assert_eq!(third.port, port);
    let probe = Probe::start(address.clone(), announced);
    until(30, "the 2005 battle's readiness", || probe.ready().then_some(()));
    drop(endpoint);
    let sitting = sit_out(&address, &client_root, &key, gate, why, &third_token);
    assert!(sitting.client.lobby.board.as_ref().is_some_and(|board| board.match_token == third_token));
    drop(sitting);
    drop(third);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The drive with the 2005 game open on the client, which lacks the 2005
/// map.
#[test]
fn a_mixed_rotation_moves_through_a_2005_sit_out_a_2004_battle_and_another_sit_out() {
    drive("open", bfe_test_gate::OPEN, Copy2005::Missing);
}

/// The drive with the 2005 game open on a client whose copy of the 2005 map
/// is not the server's: it offers its digest, is given the sit-out role and
/// sits the battle out with the content-difference notice.
#[test]
fn a_client_with_other_2005_data_sits_out_on_its_signed_role_and_follows_the_rotation() {
    drive("other", bfe_test_gate::OPEN, Copy2005::Other);
}

/// A sit-out join whose match ended between discovery and the handshake: the
/// server refuses the old match's token, and the session looks for the
/// server's current battle and follows it, with no action of the player's.
#[test]
fn a_sit_out_join_for_a_match_that_ended_follows_the_current_one() {
    let dir = scratch("stale");
    let (root, _) = content_root(&dir.join("server"), None, true);
    // The player has not prepared the 2005 game: he sits its battles out.
    let (client_root, _) = content_root(&dir.join("client"), None, false);
    let key = dir.join("player.key");
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/yard:cw:duel".into()], game_port: Some(0),
        discovery: false, gate: bfe_test_gate::OPEN, ..Default::default() };
    let (old_token, new_token) = ("d".repeat(32), "e".repeat(32));
    let first = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, Some(&old_token), None).unwrap();
    let address = format!("127.0.0.1:{}", first.port);
    // Discovery names the old match, which this player sits out ...
    let server = info::Server::read(&address).unwrap();
    let mut selection = server.selection().unwrap();
    let hello = info::join_hello(&client_root, &server, &mut selection, "Pilot", Gate::BUILT).unwrap();
    assert!(selection.sits_out() && server.query.contains(&old_token), "{}", server.query);
    // ... but that match ends before the handshake, and the next one runs on the same port.
    let second = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, Some(&new_token),
        Some(first.hand_over())).unwrap();
    let endpoint = bfe_transport::endpoint::Endpoint::connect(&address, info::identity(&key).unwrap(), server.identity().unwrap(), &hello).unwrap();
    let client = LobbyClient::connect(Box::new(endpoint), selection.join.clone().unwrap());
    let mut sitting = SitOut::new(client, address.clone(), server.query.clone(), Why::NoMap);
    let next = until(30, "the server's current battle", || sitting.step().unwrap());
    assert_eq!(next, Next::Current);
    assert!(sitting.client.changed() && sitting.client.joined().is_none());
    assert!(sitting.client.refusal().is_some_and(|refusal| refusal.contains("match-changed")), "{:?}", sitting.client.refusal());
    println!("stale: refused with {:?}; followed the current battle", sitting.client.refusal());
    drop(sitting);
    // The current battle, joined afresh: sat out under the new token.
    let sitting = sit_out(&address, &client_root, &key, Gate::BUILT, Why::NoMap, &new_token);
    assert!(sitting.client.lobby.board.as_ref().is_some_and(|board| board.match_token == new_token));
    drop(sitting);
    drop(second);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The mirror of the drive: a player who prepared only the 2005 game, on a
/// rotation of a 2004 battle, a 2005 battle and a 2004 battle. The 2004
/// battles are sat out by the rule that sits a 2004-only player out of a 2005
/// battle (the map is not prepared), and the 2005 battle between them is
/// played: its digest offered, the battle role signed and the battle's welcome
/// read. Every move is the client's own.
#[test]
fn a_player_with_only_the_2005_game_sits_out_2004_battles_and_plays_the_2005_one() {
    let dir = scratch("only2005");
    let real = std::env::var_os("BFE_CONTENT_DIR").map(PathBuf::from).filter(|p| cfg!(unix) && p.join("maps").join("geo1").is_dir());
    let (root, map_2004) = content_root(&dir.join("server"), real.as_deref(), true);
    // The player's content: the 2005 battle alone, no 2004 map.
    let client_root = dir.join("client").join("content");
    common::invented_battle(&GameFamily::Swbf2.content_dir(&client_root));
    let entry_2004 = format!("swbf1/{map_2004}:rep:conquest");
    let entry_2005 = "swbf2/yard:cw:duel";
    let key = dir.join("player.key");
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = |entry: &str| ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec![entry.into()], game_port: Some(0),
        discovery: false, gate: bfe_test_gate::OPEN, ..Default::default() };
    let (first_token, second_token, third_token) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
    let next_query = |entry: &str, token: &str| {
        let config = config(entry);
        let query = bfe_server::config::query_for_rotation(entry, &config.ai).unwrap();
        bfe_server::local_server::with_match_param(&bfe_server::config::with_friendly_fire(&query, config.friendly_fire), token)
    };
    let gate = bfe_test_gate::OPEN;

    // 1. A 2004 battle, sat out: a real one sends its score table.
    let first = LocalDedicatedServer::start_with_match_token(&config(&entry_2004), &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&first_token), None).unwrap();
    assert_eq!(first.ready.load(std::sync::atomic::Ordering::SeqCst), real.is_some(), "a real 2004 battle admits its world");
    let port = first.port;
    let address = format!("127.0.0.1:{port}");
    let mut sitting = sit_out_of(&address, &client_root, &key, gate, Why::NoMap, &first_token, GameFamily::Swbf1, real.is_some());
    assert_eq!(sitting.client.lobby.notice.as_ref().map(|notice| notice.mode.as_str()), Some("conquest"));
    assert!(sitting.message().contains("no Battlefront (2004) map"), "{}", sitting.message());
    println!("only2005: {}", sitting.message());

    // 2. The server announces the 2005 battle and runs it on the same port: the
    //    session follows it once the server names it.
    first.match_rotate(&next_query(entry_2005, &second_token), 200);
    until(10, "the announcement", || { sitting.step().unwrap(); sitting.client.lobby.next.is_some().then_some(()) });
    let second = LocalDedicatedServer::start_with_match_token(&config(entry_2005), &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&second_token), Some(first.hand_over())).unwrap();
    second.udp.lock().unwrap().pending_match = None;
    assert_eq!(second.port, port);
    let next = until(30, "the next battle", || sitting.step().unwrap());
    assert!(matches!(&next, Next::Announced(query) if query.contains(&second_token)), "{next:?}");
    drop(sitting);

    // 3. The 2005 battle, played: the digest offered, the battle role signed,
    //    and the battle's welcome read.
    let (server, selection, mut endpoint) = info::prepare(&address, &client_root, &key, "Pilot", None, None, gate).unwrap();
    assert!(selection.family == GameFamily::Swbf2 && !selection.sits_out() && server.query.contains(&second_token), "{}", server.query);
    let expected = selection.join.clone().unwrap();
    let mut held = match2005::Held::default();
    until(10, "the signed answer", || {
        endpoint.pump(&mut |lane, text, bytes, now| if text || lane == Lane::State { assert!(held.hold(text, bytes, now)); }).unwrap();
        endpoint.ready().then_some(())
    });
    assert_eq!(match2005::accept(&endpoint.server_hello, &expected).unwrap().role, match2005::Role::Battle);
    let mut receiver = Receiver::new(serde_json::json!({}));
    let mut welcomed = false;
    let take = |receiver: &mut Receiver, welcomed: &mut bool, text: bool, bytes: &[u8], now: f64| {
        let Ok(event) = serde_json::from_slice::<serde_json::Value>(bytes) else { return };
        match event["type"].as_str() {
            Some("welcome") if text => *welcomed = true,
            Some("match") if text => receiver.message(true, bytes, now),
            _ => {}
        }
    };
    for (text, bytes, now) in held.drain() { take(&mut receiver, &mut welcomed, text, &bytes, now); }
    until(30, "the 2005 battle's welcome", || {
        endpoint.pump(&mut |_, text, bytes, now| take(&mut receiver, &mut welcomed, text, bytes, now)).unwrap();
        welcomed.then_some(())
    });

    // 4. The server announces the next 2004 battle: the battle's receiver takes
    //    it, the readiness probe finds the server running it, and the join sits
    //    it out again.
    second.match_rotate(&next_query(&entry_2004, &third_token), 200);
    until(10, "the 2004 announcement", || {
        endpoint.pump(&mut |_, text, bytes, now| if text { take(&mut receiver, &mut welcomed, text, bytes, now); }).unwrap();
        (receiver.next_match.is_some() || receiver.error().is_some()).then_some(())
    });
    assert!(receiver.error().is_none(), "an announced 2004 battle is not refused: {:?}", receiver.error());
    let announced = receiver.next_match.as_ref().unwrap().query.clone();
    let third = LocalDedicatedServer::start_with_match_token(&config(&entry_2004), &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&third_token), Some(second.hand_over())).unwrap();
    third.udp.lock().unwrap().pending_match = None;
    let probe = Probe::start(address.clone(), announced);
    until(30, "the 2004 battle's readiness", || probe.ready().then_some(()));
    drop(endpoint);
    let sitting = sit_out_of(&address, &client_root, &key, gate, Why::NoMap, &third_token, GameFamily::Swbf1, real.is_some());
    assert!(sitting.client.lobby.notice.as_ref().is_some_and(|notice| notice.match_token == third_token));
    assert!(!client_root.join("maps").exists(), "a 2004 battle sat out reads no 2004 content");
    drop(sitting);
    drop(third);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 2004 battle admits a join that sits it out without naming its match:
/// when the server moves on to another 2004 battle between discovery and the
/// handshake, the new battle admits the join and its notice names another
/// match; the session follows the server's current battle and sits that one
/// out, with no action of the player's.
#[test]
fn a_2004_sit_out_join_admitted_by_the_next_battle_follows_it() {
    let dir = scratch("stale2004");
    let (root, map_2004) = content_root(&dir.join("server"), None, false);
    let client_root = dir.join("client").join("content");
    common::invented_battle(&GameFamily::Swbf2.content_dir(&client_root));
    let key = dir.join("player.key");
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec![format!("swbf1/{map_2004}:rep:conquest")],
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, ..Default::default() };
    let (old_token, new_token) = ("d".repeat(32), "e".repeat(32));
    let first = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, Some(&old_token), None).unwrap();
    let address = format!("127.0.0.1:{}", first.port);
    // Discovery names the old battle, which this player, without its map, sits out ...
    let server = info::Server::read(&address).unwrap();
    let mut selection = server.selection().unwrap();
    let hello = info::join_hello(&client_root, &server, &mut selection, "Pilot", bfe_test_gate::OPEN).unwrap();
    assert!(selection.family == GameFamily::Swbf1 && selection.sits_out() && server.query.contains(&old_token), "{}", server.query);
    // ... but the next 2004 battle runs on the same port before the handshake.
    let second = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, Some(&new_token),
        Some(first.hand_over())).unwrap();
    let endpoint = bfe_transport::endpoint::Endpoint::connect(&address, info::identity(&key).unwrap(), server.identity().unwrap(), &hello).unwrap();
    let client = LobbyClient::connect(Box::new(endpoint), selection.join.clone().unwrap());
    let mut sitting = SitOut::new(client, address.clone(), server.query.clone(), Why::NoMap);
    let next = until(30, "the server's current battle", || sitting.step().unwrap());
    assert_eq!(next, Next::Current);
    assert!(sitting.client.changed());
    drop(sitting);
    let sitting = sit_out_of(&address, &client_root, &key, bfe_test_gate::OPEN, Why::NoMap, &new_token, GameFamily::Swbf1, false);
    assert!(sitting.client.lobby.notice.as_ref().is_some_and(|notice| notice.match_token == new_token));
    drop(sitting);
    drop(second);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The order a 2005 join relies on to read its signed answer before anything
/// of the match (the battle client, `online::client`, checks it before
/// each pump once the handshake has it): the server's hello is in after a pump
/// in which nothing of the match arrived, and the match's messages come in a
/// later pump, however many arrive at once after a long frame.
#[test]
fn a_2005_join_has_the_signed_answer_before_any_message_of_the_match() {
    let dir = scratch("answer");
    let (root, _) = content_root(&dir.join("server"), None, true);
    let (client_root, _) = content_root(&dir.join("client"), None, true);
    let key = dir.join("player.key");
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/yard:cw:duel".into()], game_port: Some(0),
        discovery: false, gate: bfe_test_gate::OPEN, ..Default::default() };
    let server = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, Some(&"f".repeat(32)), None).unwrap();
    let address = format!("127.0.0.1:{}", server.port);
    let (_, selection, mut endpoint) = info::prepare(&address, &client_root, &key, "Pilot", None, None, bfe_test_gate::OPEN).unwrap();
    assert!(!selection.sits_out(), "a client with the map plays it");
    let mut before = 0usize;
    until(10, "the server's signed hello", || {
        endpoint.pump(&mut |_, _, _, _| before += 1).unwrap();
        (!endpoint.server_hello.is_empty()).then_some(())
    });
    assert_eq!(before, 0, "nothing of the match comes in or before the pump that brings the answer");
    let joined = match2005::accept(&endpoint.server_hello, selection.join.as_ref().unwrap()).unwrap();
    assert_eq!(joined.role, match2005::Role::Battle);
    // A long frame: what the match sent meanwhile comes in the next pump, after the answer was read.
    std::thread::sleep(Duration::from_millis(1500));
    let mut after = 0usize;
    endpoint.pump(&mut |_, _, _, _| after += 1).unwrap();
    assert!(after > 0 && endpoint.ready(), "{after}");
    println!("answer: {after} messages in the first pump after a 1.5 s frame (the hold's bound is {})", match2005::Held::MESSAGES);
    drop(endpoint);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Real encrypted connections, two different admission paths and a port
/// handover. All content and identities are private to this test.
#[test]
fn vote_reaches_playing_and_sitting_clients_and_follows_one_match() {
    use bfe_client::online::vote::{Voting, ABSTAIN};
    use bfe_online::{scenario::Labels, vote::{Card, Choice, Offer, OTHER}};
    use bfe_server::vote::Poll;
    use serde_json::json;
    let dir = scratch("vote");
    let (root, _) = content_root(&dir.join("server"), None, true);
    let only_second = dir.join("only-second");
    common::invented_battle(&GameFamily::Swbf2.content_dir(&only_second));
    let identity = ServerIdentity::load(&dir).unwrap();
    let round = "a".repeat(32);
    let token = "b".repeat(32);
    let gate = bfe_test_gate::OPEN;
    let mut config = ServerConfig {
        data: root.to_string_lossy().into_owned(), game_port: Some(0), discovery: false, gate,
        rotation: vec!["swbf1/nab2:rep:conquest".into(), "swbf2/yard:cw:duel".into()],
        map_vote: bfe_online::vote::MapVote::Both, ..Default::default()
    };
    let first = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&round), None).unwrap();
    let address = format!("127.0.0.1:{}", first.port);
    let (_, _, mut player) = info::prepare(&address, &root, &dir.join("first.key"), "First", None, None, gate).unwrap();
    let mut receiver = Receiver::new(json!({}));
    receiver.voting = Voting::new(&round);
    let mut heard = false;
    until(10, "player welcome", || {
        player.pump(&mut |_, text, bytes, _| {
            if text && serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["type"] == "welcome" { heard = true; }
        }).unwrap();
        heard.then_some(())
    });
    assert!(player.send(Lane::Events, true, br#"{"type":"call","id":1,"method":"start","args":{}}"#).unwrap());
    player.flush().unwrap();
    let selected = Card {
        id: 7, labels: Labels { display_name: "The yard".into(), label: "Late shift".into() },
        battle: bfe_server::config::with_friendly_fire(
            &bfe_server::config::query_for_rotation(&config.rotation[1], &config.ai).unwrap(), config.friendly_fire),
    };
    let replay = Card { id: 8, labels: Labels::default(), battle: "?map=nab2&side=rep".into() };
    let offer = Offer { cards: vec![selected.clone()], again: Some(replay), random: true, refreshes: 1 };
    until(5, "the player in the battle", || (first.udp.lock().unwrap().played().len() == 1).then_some(()));
    // Only the player is waited for. The one sitting it out votes all the same.
    let waited: bfe_server::vote::Waited = first.udp.lock().unwrap().played().into();
    let mut poll = Poll::start(&round, 1, offer.clone(), first.udp.lock().unwrap().now_ms(), waited.clone());
    poll.sync(&mut first.udp.lock().unwrap());
    let key = dir.join("second.key");
    let join = || sit_out_of(&address, &only_second, &key, gate, Why::NoMap, &round, GameFamily::Swbf1, false);
    let mut sitting = join();
    let pump = |player: &mut bfe_transport::endpoint::Endpoint, receiver: &mut Receiver, sitting: &mut SitOut| {
        player.pump(&mut |_, text, bytes, now| {
            if text && matches!(serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["type"].as_str(), Some("map-ballot" | "match" | "ping")) {
                receiver.message(true, bytes, now);
            }
        }).unwrap();
        assert_eq!(sitting.step(), Ok(None));
    };
    let mut step = 0;
    let mut wait = |poll: &mut Poll, player: &mut bfe_transport::endpoint::Endpoint, receiver: &mut Receiver,
                sitting: &mut SitOut, set, slot: usize, total| {
        step += 1;
        let what = format!("same ballot and total on both clients (step {step}, set {set}, slot {slot}, total {total})");
        let mut reported = false;
        until(5, &what, || {
            let closed = poll.sync(&mut first.udp.lock().unwrap());
            pump(player, receiver, sitting);
            if let Some(tally) = closed.filter(|_| !reported) {
                eprintln!("{what} closed with {tally:?}, player {:?}, sitting {:?}",
                    receiver.voting.ballot.as_ref().map(|b| (b.set, b.counts.votes)),
                    sitting.client.lobby.voting.ballot.as_ref().map(|b| (b.set, b.counts.votes)));
                reported = true;
            }
            let one = receiver.voting.ballot.as_ref()?;
            let two = sitting.client.lobby.voting.ballot.as_ref()?;
            (one.set == set && two.set == set && one.offer == two.offer && one.counts.votes == two.counts.votes
                && one.counts.votes[slot] == total).then_some(())
        });
    };
    let second = |s: &mut SitOut, set, slot| {
        let client = &mut s.client;
        client.lobby.voting.ballot.as_mut().unwrap().activate(set, slot, &mut client.endpoint);
    };
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 1, OTHER, 0);
    // Leave the playing client unanswered during the reconnect so its
    // handshake need not fit in the short change-of-mind interval.
    second(&mut sitting, 1, OTHER);
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 1, OTHER, 1);
    second(&mut sitting, 1, ABSTAIN);
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 1, OTHER, 0);
    second(&mut sitting, 1, OTHER);
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 1, OTHER, 1);
    // Replacing the same signed identity cannot inherit a vote.
    drop(sitting);
    let mut sitting = join();
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 1, OTHER, 0);
    assert_eq!(sitting.client.lobby.voting.ballot.as_ref().unwrap().counts.yours, Choice::Abstain);
    receiver.voting.ballot.as_mut().unwrap().activate(1, OTHER, &mut player);
    second(&mut sitting, 1, OTHER);
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 1, OTHER, 2);
    // The fresh set gets a full clock even though everybody answered the first one.
    let start = first.udp.lock().unwrap().now_ms();
    let mut poll = Poll::start(&round, 2, Offer { refreshes: 0, ..offer }, start, waited);
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 2, OTHER, 0);
    assert!(receiver.voting.ballot.as_ref().unwrap().seconds(player.now()) > 2);
    // An explicit abstention is an answer even though the counts stay at zero.
    // Both players need the shorter deadline, and both can change their minds.
    receiver.voting.ballot.as_mut().unwrap().activate(2, ABSTAIN, &mut player);
    second(&mut sitting, 2, ABSTAIN);
    until(3, "both clients received the shorter clock", || {
        assert!(poll.sync(&mut first.udp.lock().unwrap()).is_none());
        pump(&mut player, &mut receiver, &mut sitting);
        let one = receiver.voting.ballot.as_ref()?.seconds(player.now());
        let two = sitting.client.lobby.voting.ballot.as_ref()?.seconds(sitting.client.endpoint.now());
        ((1..=2).contains(&one) && (1..=2).contains(&two)).then_some(())
    });
    let delayed = json!({"type":"map-vote","vote":{"round":round,"set":1,"serial":10,"choice":"again"}});
    assert!(player.send(Lane::Events, true, delayed.to_string().as_bytes()).unwrap());
    receiver.voting.ballot.as_mut().unwrap().activate(2, 0, &mut player);
    second(&mut sitting, 2, 0);
    wait(&mut poll, &mut player, &mut receiver, &mut sitting, 2, 0, 2);
    let tally = until(5, "poll closed", || {
        pump(&mut player, &mut receiver, &mut sitting);
        poll.sync(&mut first.udp.lock().unwrap())
    });
    assert_eq!(tally, [2, 0, 0, 0, 0, 0, 0, 0, 0]);
    let query = bfe_server::local_server::with_match_param(&selected.battle, &token);
    first.announce_rotation(&query, 200., Some(selected.labels.clone()));
    until(5, "one announcement", || {
        pump(&mut player, &mut receiver, &mut sitting);
        (receiver.next_match.as_ref()?.query == query && sitting.client.lobby.next.as_ref()?.query == query).then_some(())
    });
    for ballot in [&receiver.voting.ballot, &sitting.client.lobby.voting.ballot] {
        let winner = ballot.as_ref().unwrap().winner.as_ref().expect("the announced battle on the ballot");
        assert_eq!((&winner.battle, &winner.labels), (&selected.battle, &selected.labels));
    }
    config.rotate_to(1);
    let port = first.port;
    let next = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {},
        Some(&token), Some(first.hand_over())).unwrap();
    next.udp.lock().unwrap().pending_match = None;
    assert_eq!((next.port, &next.query), (port, &query));
    let probe = Probe::start(address, query.clone());
    until(15, "player readiness", || probe.ready().then_some(()));
    assert_eq!(until(15, "lobby readiness", || sitting.step().unwrap()), Next::Announced(query));
    drop(next);
    let _ = std::fs::remove_dir_all(dir);
}
