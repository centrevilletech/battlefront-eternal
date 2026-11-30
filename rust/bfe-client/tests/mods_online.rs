//! A real server whose rotation plays a mod's 2004 map, and three players: one with the
//! mod in the server's version plays it, one without it sits the battle out told which
//! mod it needs, and one whose copy of the mod differs is refused with the mod named
//! (docs/mods-internals.md "Online"). Ignored; it needs prepared content and an installed mod:
//! `BFE_MODS_ONLINE_CONTENT` (the library: the 2004 game at its root),
//! `BFE_MODS_ONLINE_USER` (a user data folder whose `mods/` holds the mod, enabled),
//! `BFE_MODS_ONLINE_OTHER` (the same with one of the mod's prepared files changed) and
//! `BFE_MODS_ONLINE_MAP` (the mod's map). Skipped without them.
use bfe_client::online::{info, lobby_client::LobbyClient, sitout::{SitOut, Why}};
use bfe_family::Gate;
use bfe_server::{config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn a_server_plays_a_mods_map_with_a_player_who_has_it_and_names_it_to_others() {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (Some(content), Some(user), Some(other), Ok(map)) = (var("BFE_MODS_ONLINE_CONTENT"), var("BFE_MODS_ONLINE_USER"),
        var("BFE_MODS_ONLINE_OTHER"), std::env::var("BFE_MODS_ONLINE_MAP")) else { return };
    let dir = std::env::temp_dir().join(format!("bfe-mods-online-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("empty-user")).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: content.to_string_lossy().into_owned(), mods_dir: Some(user.join("mods").to_string_lossy().into_owned()),
        rotation: vec![format!("swbf1/{map}:rep:conquest")], game_port: Some(0), discovery: false, ..Default::default() };
    let server = LocalDedicatedServer::start_with_match_token(&config, &identity, |_| false, |_, _, _, _, _, _| {}, None, None).unwrap();
    let address = format!("127.0.0.1:{}", server.port);
    let reply = info::Server::read(&address).unwrap();
    println!("SERVER mods {:?}", reply.mods.iter().map(|m| (&m.id, &m.name, &m.version, &m.maps)).collect::<Vec<_>>());
    assert_eq!(reply.mods.len(), 1, "the server lists the mod its rotation plays");
    assert_eq!(reply.mods[0].maps, vec![map.clone()]);

    // The player with the mod in the server's version plays the battle.
    std::env::set_var("BFE_USER_DATA_DIR", &user);
    let (_, selection, mut endpoint) = info::prepare(&address, &content, &dir.join("holder.key"), "Holder", None, None, Gate::BUILT).unwrap();
    assert!(!selection.sits_out(), "a player with the mod plays its map");
    match endpoint.establish(Duration::from_secs(15), &mut |_, _, _, _| {}) {
        Ok(()) => println!("HOLDER admitted to {map}"),
        Err(error) => panic!("HOLDER refused: {}", endpoint.failure(error)),
    }
    drop(endpoint);

    // A player without it sits the battle out, and the line names the mod.
    std::env::set_var("BFE_USER_DATA_DIR", dir.join("empty-user"));
    let (lacking, selection, endpoint) = info::prepare(&address, &content, &dir.join("lacker.key"), "Lacker", None, None, Gate::BUILT).unwrap();
    assert!(selection.sits_out(), "a player without the mod sits its map out");
    let client = LobbyClient::connect(endpoint, selection.join.clone().unwrap());
    let mut sitting = SitOut::new(client, address.clone(), lacking.query.clone(), Why::NoMap);
    sitting.needs_mod = bfe_online::mods::mod_for_map(&lacking.mods, &selection.map).map(|m| m.name.clone());
    let started = Instant::now();
    while sitting.client.lobby.notice.is_none() {
        assert!(started.elapsed() < Duration::from_secs(20), "no sit-out notice");
        sitting.step().unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("LACKER {}", sitting.message());
    assert!(sitting.message().starts_with("SITTING OUT: needs mod "), "{}", sitting.message());
    drop(sitting);

    // A player whose copy of the mod differs from the server's is refused with the mod named.
    std::env::set_var("BFE_USER_DATA_DIR", &other);
    let (_, selection, mut endpoint) = info::prepare(&address, &content, &dir.join("other.key"), "Other", None, None, Gate::BUILT).unwrap();
    assert!(!selection.sits_out(), "its copy has the server's archive hash, so it offers its digest");
    let error = endpoint.establish(Duration::from_secs(15), &mut |_, _, _, _| {}).expect_err("a copy that differs is refused");
    let text = endpoint.failure(error);
    println!("OTHER refused: {text}");
    assert!(text.contains("from the mod "), "{text}");
    drop(endpoint);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}
