//! Play a prepared modded ground battle through the local client without a window.
//! Set BFE_CONTENT_DIR to the prepared library (2004 at its root, 2005 in swbf2/.content),
//! BFE_USER_DATA_DIR to the user directory whose mods/ contains enabled, prepared mods,
//! BFE_MODS_IDS to the comma-separated mod IDs required in this battle, and BFE_MODS_ENTRY
//! to one rotation entry, e.g. swbf1/nab2:rep:conquest or swbf2/tat2:gcw:con.
//! Run `cargo test -p bfe-client --test client_suite -- mods_singleplayer:: --ignored --nocapture`.
use bfe_client::{
    generated_input::{ClientCommand, ClientFlightCommand, ClientHeld, ClientLook},
    local::{launch::Prepared, options::Options, runtime::Runtime},
};
use bfe_content::mods;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_family::GameFamily;
use bfe_shell::launch::{parse_rotation, PlaylistEntry};
use bfe_sim::world::admit::mission::MissionPreferences;
use std::{env, path::PathBuf};

fn admit(root: PathBuf, entry: &PlaylistEntry) -> Prepared {
    let era = entry.era.as_deref().expect("specify an era or side");
    let side = match era {
        "cw" => "rep",
        "gcw" => "all",
        side if entry.family == GameFamily::Swbf1 => side,
        _ => "all", // The default team for a custom 2005 era.
    };
    let options = Options {
        root,
        battle: [
            "--family", entry.family.as_str(), "--map", &entry.map, "--side", side,
            "--mode", &entry.mode,
        ].map(String::from).into(),
        audio: false,
        duration: None,
        name: None,
        bots: Default::default(),
    };
    match entry.family {
        GameFamily::Swbf1 => {
            assert_eq!(entry.mode, bfe_family::DEFAULT_MODE);
            Prepared::new(&options).unwrap()
        }
        GameFamily::Swbf2 => {
            let (prepared, _) = Prepared::developer_playlist_entry(
                &options.root,
                &options.world().unwrap(),
                entry,
                MissionPreferences { bots_per_team: Some(3), ..Default::default() },
            ).unwrap();
            assert_eq!(
                mods::query_mission_id(&prepared.admission.query),
                Some(mods::mission_id(&entry.map, era, &entry.mode))
            );
            prepared
        }
    }
}

#[test]
#[ignore = "requires a prepared library and enabled mods"]
fn play_a_modded_local_battle() {
    let content = PathBuf::from(env::var_os("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR"));
    let user = PathBuf::from(env::var_os("BFE_USER_DATA_DIR").expect("set BFE_USER_DATA_DIR"));
    let mods_dir = user.join("mods");
    let required = env::var("BFE_MODS_IDS").expect("set BFE_MODS_IDS");
    let mission = env::var("BFE_MODS_ENTRY").expect("set BFE_MODS_ENTRY");
    let entries = parse_rotation(Some(&mission));
    let [entry] = entries.as_slice() else { panic!("expected one rotation entry, got {mission}") };

    // An enabled mod may only offer other maps. Check the actual battle selection,
    // then reject the library fallback if composing the chosen layers failed.
    let active = mods::enabled_prepared(&mods_dir, entry.family, None);
    let (_, layers) = mods::battle_mods(&content, entry.family, &entry.map, &active);
    let ids: Vec<_> = layers.iter().map(|(record, _)| record.id.as_str()).collect();
    for id in required.split(',').map(str::trim) {
        assert!(ids.contains(&id), "{mission} requires {id:?}, selected {ids:?}");
    }
    let played_mission = (entry.family == GameFamily::Swbf2)
        .then(|| mods::mission_id(&entry.map, entry.era.as_deref().unwrap_or("cw"), &entry.mode));
    let played = mods::battle_content_root_held(&mods_dir, &content, entry.family, &entry.map, played_mission.as_deref(), None);
    assert_ne!(played.root, content, "fell back to the library for {mission}");
    let prepared = admit(entry.family.content_dir(&played.root), entry);
    assert_eq!(prepared.admission.family, entry.family);
    println!("Local {mission} mods={ids:?} query={}", prepared.admission.query);
    let context = prepared.engine.world_context();
    let mut runtime = Runtime::new(
        *prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS,
    ).unwrap();

    // The local engine confirms the admitted class on a scripted mission's spawn screen.
    // Wait for the simulation to report a living player before sending movement input.
    let body = || context.owned(|world| world.human_body()).unwrap()
        .filter(|human| human.alive && human.health > 0.);
    // The mailbox validates flight settings on every command, including on foot.
    // Zero sensitivity or curve rejects the entire command before movement.
    let flight = ClientFlightCommand { scale: 1., curve: 1., ..Default::default() };
    let mut step = |moving: bool| {
        let tick = runtime.tick() + 1.;
        let command = ClientCommand {
            tick, sequence: tick, generation: runtime.receiver().own.generation,
            held: if moving { 1 << ClientHeld::Forward as u32 } else { 0 },
            has_aspect: true, aspect: 16. / 9., has_mouse_scale: true, mouse_scale: 1.,
            look_count: 1, ..Default::default()
        };
        let look = ClientLook { x: if moving { 4. } else { 0. }, y: 0. };
        if entry.family == GameFamily::Swbf2 {
            runtime.infantry_input(tick, Default::default()).unwrap();
        }
        runtime.step(&command, &look, &flight).unwrap();
        assert_eq!(runtime.refusals(), 0, "input refused at tick {tick}");
        tick
    };
    let (spawn, start) = (0..1200).find_map(|_| {
        let tick = step(false);
        body().map(|human| (tick, human))
    }).unwrap_or_else(|| {
        context.owned(|world| {
            eprintln!("Teams {:?}", world.team_census());
            if let Some(view) = world.mission_view() {
                for error in view.host.diagnostics.errors.iter().rev().take(3) {
                    eprintln!("Script {error:?}");
                }
            }
            eprintln!("Mission {:?}, local spawn clock {:?}, awaiting choice {}",
                world.mission_view().map(|view| view.score()), world.local_mission_spawn_clock(),
                world.mission_deployment_choice().is_some());
        }).unwrap();
        panic!("no living player after 20 seconds");
    });
    let mut distance = 0.0_f64;
    for _ in 0..60 {
        let tick = step(true);
        let human = body().unwrap_or_else(|| panic!("lost the player at tick {tick}"));
        let [x, y, z] = human.position;
        assert!([x, y, z].into_iter().all(f64::is_finite));
        distance = distance.max((x - start.position[0]).hypot(z - start.position[2]));
    }
    assert!(distance > 0.1, "player did not move from {:?}", start.position);
    assert_eq!(runtime.tick(), spawn + 60.);
    assert_eq!(runtime.battle_faults(), Ok(0));
    assert_eq!(runtime.publication_faults(), (0, None));
    println!("Local {mission} spawned={spawn} team={} ticks={} moved={distance:.2}m", start.team, runtime.tick());
    runtime.close();
}
