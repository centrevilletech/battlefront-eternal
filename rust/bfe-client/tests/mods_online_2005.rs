//! A real 2005 server playing a mod that changes a battle's play, with a player who has it
//! (it plays), a player who lacks it (sits the battle out, told which mod it needs) and,
//! on a server without mods, the player with it (plays the game's battle with the mod's
//! sound and looks). And a server playing a mod that plays the battle as the game does: a
//! player who lacks it plays, and a player with it keeps it on a server without it
//! (docs/mods-internals.md "Online"). Ignored; it needs a prepared library and installed mods:
//! `BFE_MODS2_CONTENT` (the library); `BFE_MODS2_USER` (a user data folder whose `mods/` holds
//! the first mod, prepared and enabled) with `BFE_MODS2_ENTRY` (a rotation entry whose play
//! it changes) or `BFE_MODS2_ADDED` (a rotation entry it adds). To check a separately
//! prepared dedicated server, set `BFE_MODS2_SERVER_DATA` to its library with the mod
//! installed under `mods/`. `BFE_MODS2_LOOKS_USER` (the same for the second mod) with
//! `BFE_MODS2_LOOKS_ENTRY`. Each part is skipped without its folders. One test: the player's
//! data folder is chosen through the environment.
use bfe_client::online::{info, lobby_client::LobbyClient, sitout::{SitOut, Why}};
use bfe_family::{GameFamily, Gate};
use bfe_server::{config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer};
use bfe_transport::{connection::Lane, endpoint::Endpoint};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn start(dir: &Path, content: &Path, mods: Option<&Path>, entry: &str) -> (LocalDedicatedServer, String) {
    let identity = ServerIdentity::load(dir).unwrap();
    let config = ServerConfig { data: content.to_string_lossy().into_owned(), mods_dir: mods.map(|m| m.to_string_lossy().into_owned()),
        allow_client_mods: true, rotation: vec![entry.to_string()], game_port: Some(0), discovery: false, ..Default::default() };
    let server = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, None, None).unwrap();
    let address = format!("127.0.0.1:{}", server.port);
    (server, address)
}

/// Joins as a player and plays for `seconds`: answers the server's pings, asks to start, and
/// acknowledges each whole snapshot. Returns the battle ticks whose snapshots arrived whole.
fn play(endpoint: &mut Endpoint, who: &str, seconds: f64) -> usize {
    let mut texts: Vec<serde_json::Value> = Vec::new();
    match endpoint.establish(Duration::from_secs(20), &mut |_, text, bytes, _| {
        if text {
            texts.push(serde_json::from_slice(bytes).unwrap_or_default());
        }
    }) {
        Ok(()) => println!("{who} admitted"),
        Err(error) => panic!("{who} refused: {}", endpoint.failure(error)),
    }
    let mut welcomed = texts.iter().any(|v| v["type"] == "welcome");
    let mut started = false;
    let mut parts: Option<(u16, u32, usize, BTreeSet<usize>)> = None;
    let mut whole: BTreeSet<u32> = BTreeSet::new();
    let mut last_whole: Option<(u16, u32)> = None;
    let began = Instant::now();
    while began.elapsed().as_secs_f64() < seconds {
        let mut received: Vec<(bool, Vec<u8>)> = Vec::new();
        if let Err(error) = endpoint.pump(&mut |_, text, bytes: &[u8], _| received.push((text, bytes.to_vec()))) {
            panic!("{who} lost the battle: {}", endpoint.failure(error));
        }
        for (text, bytes) in received {
            if text {
                let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
                match value["type"].as_str() {
                    Some("welcome") => welcomed = true,
                    Some("ping") => {
                        let pong = serde_json::to_vec(&serde_json::json!({"type": "pong", "time": value["time"]})).unwrap();
                        let _ = endpoint.send(Lane::Events, true, &pong);
                    }
                    _ => {}
                }
            } else if bytes.len() >= 20 && &bytes[..4] == b"BNS1" {
                let epoch = u16::from_le_bytes([bytes[4], bytes[5]]);
                let tick = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
                let packed = bytes[15];
                let (index, count) = if packed == 0 && bytes.len() >= 24 {
                    (usize::from(u16::from_le_bytes([bytes[20], bytes[21]])), usize::from(u16::from_le_bytes([bytes[22], bytes[23]])))
                } else {
                    (usize::from(packed >> 4), usize::from(packed & 15))
                };
                let mut entry = match parts.take() {
                    Some(held) if held.0 == epoch && held.1 == tick && held.2 == count => held,
                    _ => (epoch, tick, count, BTreeSet::new()),
                };
                entry.3.insert(index);
                if count > 0 && entry.3.len() == count {
                    whole.insert(tick);
                    last_whole = Some((epoch, tick));
                } else {
                    parts = Some(entry);
                }
            }
        }
        if welcomed && !started {
            started = endpoint.send(Lane::Events, true, br#"{"type":"call","id":1,"method":"start","args":{}}"#).unwrap_or(false);
        }
        if let Some((epoch, tick)) = last_whole.take() {
            let mut ack = Vec::with_capacity(10);
            ack.extend_from_slice(b"BNA1");
            ack.extend_from_slice(&epoch.to_le_bytes());
            ack.extend_from_slice(&tick.to_le_bytes());
            let _ = endpoint.send(Lane::State, false, &ack);
        }
        let _ = endpoint.flush();
        std::thread::sleep(Duration::from_millis(2));
    }
    endpoint.close(0, b"done");
    let _ = endpoint.flush();
    let ticks = whole.len();
    println!("{who} played {seconds} s: {ticks} whole snapshots, ticks {:?}..{:?}", whole.first(), whole.last());
    ticks
}

/// A player without the server's mod joins its battle and sits it out, as the app does: without
/// the map the join offers no files; with the game's own map it offers them, the server gives
/// the sit-out role and the battle hands its connection over. Either way the mod is named.
fn sits_out_naming_mod(address: &str, content: &Path, dir: &Path, who: &str) -> String {
    let (server, selection, endpoint) = info::prepare(address, content, &dir.join(format!("{who}.key")), who, None, None, Gate::BUILT).unwrap();
    let expected = selection.join.clone().unwrap();
    let mut sitting = if selection.sits_out() {
        let mut sitting = SitOut::new(LobbyClient::connect(endpoint, expected), address.to_string(), server.query.clone(), Why::NoMap);
        sitting.needs = info::needed_mods(&server, &selection);
        sitting
    } else {
        println!("{who} offers the game's own files for {}", selection.map);
        let client = LobbyClient::resume(endpoint, expected, Default::default());
        let mut sitting = SitOut::new(client, address.to_string(), server.query.clone(), Why::OtherData);
        sitting.needs = info::needed_mods(&server, &selection);
        sitting
    };
    assert!(sitting.lacks_mods(), "{who} lacks the server's mod");
    println!("{who} PANEL {:?}", sitting.panel());
    let started = Instant::now();
    while sitting.client.lobby.notice.is_none() {
        assert!(started.elapsed() < Duration::from_secs(20), "no sit-out notice");
        sitting.step().unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    sitting.message()
}

/// Test the server against both clients, including on maps only the mod supplies.
fn modded_server(content: &Path, dir: &Path, user: &Path, entry: &str, seconds: f64) {
    std::fs::create_dir_all(dir.join("modded")).unwrap();
    let dedicated = std::env::var_os("BFE_MODS2_SERVER_DATA").map(PathBuf::from);
    let server_data = dedicated.as_deref().unwrap_or(content);
    let server_mods = dedicated.as_deref().unwrap_or(user).join("mods");
    let (server, address) = start(&dir.join("modded"), server_data, Some(&server_mods), entry);
    let reply = info::Server::read(&address).unwrap();
    println!("MODDED SERVER {} mods {:?}", reply.query, reply.mods.iter()
        .map(|m| (&m.id, &m.name, m.replaces, &m.same_play, &m.page_url, m.size_bytes, &m.content_hash)).collect::<Vec<_>>());
    assert_eq!(reply.mods.len(), 1, "the server declares the mod it plays");
    assert!(reply.mods[0].replaces, "a mod that replaces the game's files says so");

    std::env::set_var("BFE_USER_DATA_DIR", user);
    let (_, selection, mut endpoint) = info::prepare(&address, content, &dir.join("holder.key"), "Holder", None, None, Gate::BUILT).unwrap();
    assert!(!selection.sits_out(), "a player with the mod plays its battle");
    let advertised = [reply.fingerprint.as_str(), reply.content.as_str()].into_iter()
        .find(|text| text.starts_with("bfe-content-sha256-")).expect("server advertises its gameplay fingerprint");
    assert_eq!(selection.join.as_ref().and_then(|join| join.content.as_deref()), Some(advertised),
        "client and server prepared different gameplay for {entry}");
    println!("MATCH {entry} {advertised}");
    assert!(play(&mut endpoint, "HOLDER on the modded server", seconds) > 20);
    drop(endpoint);

    std::env::set_var("BFE_USER_DATA_DIR", dir.join("empty-user"));
    let message = sits_out_naming_mod(&address, content, dir, "Lacker");
    println!("LACKER on the modded server: {message}");
    assert!(message.starts_with("SITTING OUT: needs mod "), "{message}");
    drop(server);
}

/// A server playing a mod that changes the battle's play, and a server without it.
fn changes_play(content: &Path, dir: &Path, user: &Path, entry: &str, seconds: f64) {
    modded_server(content, dir, user, entry, seconds);

    // A server without mods: the battle plays as the game does, with the mod's sound and looks.
    std::fs::create_dir_all(dir.join("stock")).unwrap();
    let (server, address) = start(&dir.join("stock"), content, None, entry);
    let reply = info::Server::read(&address).unwrap();
    assert!(reply.mods.is_empty());
    std::env::set_var("BFE_USER_DATA_DIR", user);
    let (stock_reply, selection, mut endpoint) = info::prepare(&address, content, &dir.join("holder.key"), "Holder", None, None, Gate::BUILT).unwrap();
    assert!(!selection.sits_out(), "a player with the mod plays a server without it");
    let root = info::session_root(content, &stock_reply, &selection);
    let map = selection.map.rsplit('/').next().unwrap_or(&selection.map).to_string();
    let read = |root: &Path, rel: &str| std::fs::read(GameFamily::Swbf2.content_dir(root).join(rel)).ok();
    println!("HOLDER on the stock server plays from {}", root.display());
    assert_ne!(root, content, "with the mod's sound and looks");
    for rel in [format!("maps/{map}/map.json"), format!("maps/{map}/collision.bin")] {
        assert_eq!(read(&root, &rel), read(content, &rel), "the game's own {rel}");
    }
    assert!(play(&mut endpoint, "HOLDER on the stock server", seconds) > 20);
    drop(endpoint);
    drop(server);
}

/// A server playing a mod that plays the battle as the game does, and a server without it.
fn same_play(content: &Path, dir: &Path, looks_user: &Path, looks_entry: &str, seconds: f64) {
    std::fs::create_dir_all(dir.join("looks")).unwrap();
    let (server, address) = start(&dir.join("looks"), content, Some(&looks_user.join("mods")), looks_entry);
    let reply = info::Server::read(&address).unwrap();
    let mission = bfe_content::mods::query_mission_id(&reply.query).unwrap();
    println!("LOOKS SERVER {} mods {:?}", reply.query, reply.mods.iter().map(|m| (&m.id, m.replaces, &m.same_play)).collect::<Vec<_>>());
    assert!(!reply.mods.is_empty() && reply.mods.iter().all(|m| m.same_play.contains(&mission)), "it declares the battle plays the same");
    std::env::set_var("BFE_USER_DATA_DIR", dir.join("empty-user"));
    let (_, selection, mut endpoint) = info::prepare(&address, content, &dir.join("lacker.key"), "Lacker", None, None, Gate::BUILT).unwrap();
    assert!(!selection.sits_out(), "a player without a looks-only mod plays its battle");
    assert!(bfe_online::mods::mod_needed_for(&reply.mods, &selection.map, Some(&mission)).is_none());
    assert!(play(&mut endpoint, "LACKER on the looks-only server", seconds) > 20);
    drop(endpoint);
    drop(server);

    std::fs::create_dir_all(dir.join("stock-looks")).unwrap();
    let (server, address) = start(&dir.join("stock-looks"), content, None, looks_entry);
    std::env::set_var("BFE_USER_DATA_DIR", looks_user);
    let (stock_reply, selection, mut endpoint) = info::prepare(&address, content, &dir.join("looks.key"), "Looks", None, None, Gate::BUILT).unwrap();
    assert!(!selection.sits_out(), "a player with a looks-only mod plays a server without it");
    let root = info::session_root(content, &stock_reply, &selection);
    println!("LOOKS HOLDER on the stock server plays from {}", root.display());
    assert_ne!(root, content, "with the mod's looks");
    assert!(play(&mut endpoint, "LOOKS HOLDER on the stock server", seconds) > 20);
    drop(endpoint);
    drop(server);
}

#[test]
#[ignore]
fn a_2005_server_playing_a_mod_and_players_with_and_without_it() {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let Some(content) = var("BFE_MODS2_CONTENT") else { return };
    let dir = std::env::temp_dir().join(format!("bfe-mods-online-2005-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("empty-user")).unwrap();
    if let (Some(user), Ok(entry)) = (var("BFE_MODS2_USER"), std::env::var("BFE_MODS2_ENTRY")) {
        changes_play(&content, &dir, &user, &entry, 8.0);
    }
    if let (Some(user), Ok(entry)) = (var("BFE_MODS2_USER"), std::env::var("BFE_MODS2_ADDED")) {
        let added = dir.join("added");
        std::fs::create_dir_all(added.join("empty-user")).unwrap();
        modded_server(&content, &added, &user, &entry, 8.0);
    }
    if let (Some(looks_user), Ok(looks_entry)) = (var("BFE_MODS2_LOOKS_USER"), std::env::var("BFE_MODS2_LOOKS_ENTRY")) {
        same_play(&content, &dir, &looks_user, &looks_entry, 8.0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
