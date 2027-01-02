//! Host and play one prepared modded battle over loopback, without a window.
//! BFE_CONTENT_DIR holds the library (flat for 2004, swbf2/.content for 2005).
//! BFE_USER_DATA_DIR/mods holds state.json and the installed prepared generations.
//! BFE_MODS_IDS lists the battle's mod IDs in load order, separated by commas.
//! BFE_MODS_ENTRY is e.g. swbf1/nab2:rep or swbf2/tat2:gcw:con.
//! Run `cargo test -p bfe-client --lib a_modded_mission_is_joined_and_played -- --ignored --nocapture`.
use super::*;
use crate::online::selection::Selection;
use bfe_content::{mission, mods};
use std::{env, path::Path};

/// Check the battle named in the actual join, including the mission selected
/// from the composed map. A 2004 side miss can silently pick another battle.
fn check_mission(root: &Path, entry: &str, selection: &Selection) {
    let map = &selection.map;
    let folder = selection.family.content_dir(root).join("maps").join(map);
    match selection.family {
        GameFamily::Swbf1 => {
            let expected = format!("swbf1/{map}:{}", selection.side);
            assert_eq!(entry.strip_suffix(":conquest").unwrap_or(entry), expected);
            let bytes = std::fs::read(folder.join("map.json")).unwrap();
            let world = bfe_content::json::parse_bytes(&bytes).unwrap();
            let query = mission::Query::parse(&selection.query);
            let battle = mission::select_mission(&world, &query);
            let sides = battle.get("mission").and_then(|m| m.get("sides")).and_then(|s| s.as_array()).unwrap();
            assert!(sides.iter().any(|s| s.as_str() == Some(selection.side.as_str())), "wrong sides for {entry}");
        }
        GameFamily::Swbf2 => {
            let played = mods::query_mission_id(&selection.query).expect("missing era or map");
            assert_eq!(played, entry, "server chose another mission");
            let parsed = bfe_family::swbf2::Entry::parse_complete(entry).unwrap();
            let script = format!("{}-{}.json", parsed.era.unwrap(), parsed.mode);
            assert!(folder.join("scripts").join(&script).is_file(), "{entry} missing {script}");
        }
    }
}

#[test]
#[ignore = "requires a prepared library, enabled mods and a mission"]
fn a_modded_mission_is_joined_and_played() {
    let entry = env::var("BFE_MODS_ENTRY").or_else(|_| env::var("BFE_JOIN_ENTRY")).expect("BFE_MODS_ENTRY");
    let ids = env::var("BFE_MODS_IDS").or_else(|_| env::var("BFE_MOD_IDS")).expect("BFE_MODS_IDS");
    let expected: Vec<_> = ids.split(',').map(str::trim).collect();
    assert!(expected.iter().all(|id| !id.is_empty()), "expected non-empty mod IDs");
    let ticks: u32 = env::var("BFE_JOIN_TICKS").unwrap_or_else(|_| "180".into()).parse().unwrap();
    assert!(ticks >= 30, "play at least 30 ticks after spawning");
    let user = env::var("BFE_USER_DATA_DIR").expect("BFE_USER_DATA_DIR");
    assert!(!user.trim().is_empty(), "set a dedicated test profile");
    let mods_dir = Path::new(user.trim()).join("mods");
    let config = ServerConfig {
        data: env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"),
        mods_dir: Some(mods_dir.to_str().unwrap().into()),
        rotation: vec![entry.clone()],
        ai: "classic".into(),
        bind: Some("127.0.0.1".into()),
        game_port: Some(0),
        discovery: false,
        gate: bfe_test_gate::OPEN,
        auto_spawn: true,
        auto_assign_teams: true,
        allow_client_mods: false,
        ..Default::default()
    };
    let active = config.rotation_mods();
    let selected: Vec<_> = active.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(selected, expected, "wrong prepared mods for {entry}");
    let (checked, _hold) = config.check_held().unwrap();
    assert_ne!(checked.root, checked.library, "server fell back to the library");
    let dir = tempfile::tempdir().unwrap();
    let identity = ServerIdentity::load(dir.path()).unwrap();
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let address = format!("127.0.0.1:{}", server.port);
    let key = dir.path().join("player.key");
    let join = info::prepare(&address, &checked.library, &key, "Pilot", None, None, config.gate).unwrap();
    let (reply, selection, _) = &join;
    assert_eq!(selection.family, checked.family);
    assert!(!selection.sits_out(), "client is sitting out {entry}");
    let advertised: Vec<_> = reply.mods.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(advertised, expected, "server advertised different mods");
    let wanted: Vec<_> = reply.mods.iter().map(|m| m.as_server_mod()).collect();
    for (id, copy) in expected.iter().zip(mods::held_server_mods(&mods_dir, selection.family, &wanted)) {
        let (record, _) = copy.unwrap_or_else(|| panic!("client lacks the prepared version of {id}"));
        assert_eq!(record.id, *id);
    }
    // Resolve from the original library, as the desktop client does. Passing
    // the server's composed root into prepare would hide a client fallback.
    let held = info::session_root_held(&checked.library, reply, selection);
    assert_eq!(held.root, checked.root, "client did not select the server's composed battle");
    check_mission(&held.root, &entry, selection);
    println!("MODJOIN {entry} mods={ids} query={}", reply.query);
    let mut player = match checked.family {
        GameFamily::Swbf1 => Player::from_join_2004(join, &held.root),
        GameFamily::Swbf2 => Player::from_join_2005(join, &held.root, Duration::ZERO),
    }.unwrap();

    // Measure the authoritative body reported by the server, excluding jumps
    // between lives. Local turns alone can continue after the server stalls.
    let start = Instant::now();
    let limit = Duration::from_secs(60) + Duration::from_millis(50) * ticks;
    let mut spawn = None;
    let mut previous: Option<[f64; 3]> = None;
    let mut life = 0.;
    let mut moved = 0.;
    let mut alive = 0u32;
    while start.elapsed() < limit {
        assert!(!server.worker_stopped(), "server stopped during {entry}");
        if !player.turn(|r| {
            let mut command = ClientCommand::default();
            if r.own.alive {
                command.held = 1 << ClientHeld::Forward as u8;
                if alive.is_multiple_of(15) {
                    command.primary_count = 1;
                    command.actions = 1 << ClientAction::FirePrimary as u8;
                }
            }
            (command, ClientLook { x: 3., y: 0. })
        }) { continue; }
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        let own = &player.receiver.own;
        if !own.alive {
            previous = None;
            continue;
        }
        let (first, ack) = *spawn.get_or_insert((own.tick, player.receiver.ack));
        alive += 1;
        assert!(own.position.iter().all(|p| p.is_finite()));
        if let Some(last) = previous.filter(|_| life == own.generation) {
            moved += (own.position[0] - last[0]).hypot(own.position[2] - last[2]);
        }
        previous = Some(own.position);
        life = own.generation;
        if own.tick - first >= f64::from(ticks) {
            println!("MODJOIN {entry} mods={ids} team={} ticks={} alive_frames={alive} moved={moved:.2}m ack={} fire_edges={}",
                own.team, own.tick - first, player.receiver.ack, player.sender.fire_edges);
            assert!(player.started && player.receiver.welcomed);
            assert!(player.receiver.ack > ack, "no input acknowledged after spawn");
            assert!(player.sender.fire_edges > 0, "no fire input sent");
            assert!(moved > 0.1, "no movement reported by the server");
            return;
        }
    }
    panic!("{entry} timed out waiting for {ticks} server ticks, spawn={spawn:?}, alive frames={alive}, last tick={}", player.receiver.own.tick);
}
