//! Offline console commands travel only through the Instant Action owner.
use bfe_client::local::{tape, thread::WorldMessage};
use bfe_sim::units::infantry::fake_console::Request;

fn select_command(life: [u32; 2], index: usize) -> Request {
    use bfe_battle_ui::pause::{PauseMenu, PauseRowId};
    let mut menu = PauseMenu::new();
    let surface = bfe_battle_ui::OwnedUiSurface::new(1024, 768);
    let settings = std::collections::BTreeMap::<String, String>::new();
    menu.show_free_camera = true;
    menu.offer_console(Some(life));
    let press = |menu: &mut PauseMenu, code| {
        assert!(menu.handle_key(code, true, false, &surface, &settings));
        menu.handle_key(code, false, false, &surface, &settings);
    };
    press(&mut menu, "Escape");
    let row = menu
        .visible_rows(&surface)
        .iter()
        .position(|r| r.0 == PauseRowId::FakeConsole)
        .unwrap();
    for _ in menu.focused_row..row {
        press(&mut menu, "ArrowDown");
    }
    press(&mut menu, "Enter");
    for _ in 0..index {
        press(&mut menu, "ArrowDown");
    }
    press(&mut menu, "Space");
    for _ in index..5 {
        press(&mut menu, "ArrowDown");
    }
    press(&mut menu, "Enter");
    assert!(menu.is_open);
    let request = menu.take_console_request().unwrap();
    let WorldMessage::FakeConsole(supplies) = WorldMessage::console_supplies(request).unwrap()
    else {
        panic!()
    };
    menu.close(true);
    assert_eq!(menu.close_events, [true]);
    assert_eq!(menu.respawn_triggered, 0);
    supplies
}

#[test]
fn fake_console_keeps_legacy_tape_commands_and_records_each_menu_choice() {
    let mut bytes = Vec::new();
    let legacy = tape::decode(4, &[1]).unwrap();
    assert!(matches!(legacy, WorldMessage::FriendlyFire(true)));
    assert_eq!(tape::encode(&legacy, &mut bytes).unwrap(), Some(4));
    assert_eq!(bytes, [1]);
    for index in 0..4 {
        let message = WorldMessage::FakeConsole(select_command([7, 2], index));
        bytes.clear();
        assert_eq!(tape::encode(&message, &mut bytes).unwrap(), Some(11));
        assert_eq!(bytes, [7, 0, 0, 0, 2, 0, 0, 0, 1 << index]);
    }
    assert!(tape::encode(&WorldMessage::FakeConsole(Request::default()), &mut bytes).is_err());
}

#[test]
fn fake_console_recordings_keep_the_life_and_exact_selection() {
    for bits in 1..=15 {
        let request = Request {
            life: [917, 25],
            health: bits & 1 != 0,
            ammo: bits & 2 != 0,
            energy: bits & 4 != 0,
            cool: bits & 8 != 0,
        };
        let mut bytes = Vec::new();
        let kind = tape::encode(&WorldMessage::FakeConsole(request), &mut bytes)
            .unwrap()
            .unwrap();
        let WorldMessage::FakeConsole(decoded) = tape::decode(kind, &bytes).unwrap() else {
            panic!()
        };
        assert_eq!(decoded, request);
        assert!(tape::decode(kind, &bytes[..8]).is_err());
        for invalid in [0, 16, 255] {
            bytes[8] = invalid;
            assert!(tape::decode(kind, &bytes).is_err());
        }
    }
}

/// The mission of the original report, with two bots a side.
fn coruscant() -> bfe_client::local::launch::Prepared {
    use bfe_sim::world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    };
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let selection = MissionSelection {
        family: bfe_family::GameFamily::Swbf2,
        map: "cor1".into(),
        mode: "con".into(),
        era: "cw".into(),
        seed: 7,
    };
    let options = Options {
        family: selection.family,
        map: selection.map.clone(),
        mode: selection.mode.clone(),
        side: "rep".into(),
        seed: selection.seed,
        enhanced: true,
        bots: Bots::read("enhanced", "hard", "full"),
        ..Default::default()
    };
    bfe_client::local::launch::Prepared::developer_mission(
        &root,
        &options,
        &selection,
        MissionPreferences {
            bots_per_team: Some(2),
            ..Default::default()
        },
    )
    .unwrap()
    .0
}

#[test]
#[ignore = "requires prepared Battlefront II Coruscant Clone Wars Conquest"]
fn fake_console_restores_only_the_deployed_soldier_in_coruscant() {
    use bfe_client::{generated_input::ClientCommand, local::runtime::Runtime};
    use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
    let prepared = coruscant();
    let context = prepared.engine.world_context();
    let mut rt = Runtime::new(
        *prepared.engine,
        *prepared.admission,
        CLOCK_START_MS,
        CLOCK_UNIX_MS,
    )
    .unwrap();
    let step = |rt: &mut Runtime<_>| {
        let tick = rt.tick() + 1.;
        let cmd = ClientCommand {
            sequence: tick,
            tick,
            generation: rt.receiver().own.generation,
            ..Default::default()
        };
        rt.step(&cmd, &Default::default(), &Default::default())
            .unwrap();
    };
    for _ in 0..600 {
        step(&mut rt);
        if rt.receiver().own.alive
            && context
                .owned(|w| w.local_infantry_sample().is_some())
                .unwrap()
        {
            break;
        }
    }
    let own = &rt.receiver().own;
    assert!(own.alive);
    let life = [own.id as u32, own.generation as u32];
    // The first human place can be parked. Match the local connection to its
    // roster character, then locate the deployed human in the spawn list.
    let (local, unit, character, place) = context
        .owned(|w| {
            let local = w.screen_local_character();
            let unit = w.local_mission_connection().and_then(|c| c.unit);
            let character = unit.and_then(|r| {
                w.screen_character(bfe_sim::units::infantry::contact::LifeId {
                    slot: r.slot,
                    slab: r.gen,
                    generation: life[1],
                })
            });
            let place = w.probe_human_places().into_iter().find(|&p| {
                w.probe_soldier(p).is_some_and(|s| {
                    s.generation == own.generation
                        && local.is_some_and(|(_, team)| s.team == f64::from(team))
                })
            });
            (local, unit.map(|r| r.slot), character, place)
        })
        .unwrap();
    assert_eq!(unit, Some(life[0]));
    assert_eq!(character, Some(local.expect("connected local player").0));
    let place = place.expect("deployed human soldier");
    let soldier = || context.owned(|w| w.probe_soldier(place)).unwrap().unwrap();
    let body = || context.owned(|w| w.probe_body(place)).unwrap().unwrap();
    let before = soldier();
    assert!(!before.ammo.is_empty());
    context
        .owned(|w| {
            assert!(w.probe_load(place, Some(before.max_health / 2.), |_, _, _, _| (0., 0.)));
            assert!(w.probe_wear(place));
        })
        .unwrap();
    let worn = soldier();
    let hot = body();
    let tick = rt.tick();
    assert!(!rt
        .fake_console(Request {
            life: [life[0], life[1] + 1],
            health: true,
            ..Default::default()
        })
        .unwrap());
    assert_eq!(soldier(), worn);
    assert!(rt.fake_console(select_command(life, 0)).unwrap());
    assert_eq!(soldier().health, before.max_health);
    assert_eq!(soldier().ammo, worn.ammo);
    assert_eq!(body(), hot);
    assert!(rt.fake_console(select_command(life, 1)).unwrap());
    assert!(soldier()
        .ammo
        .iter()
        .all(|&(reserve, clip, most, _)| reserve == most && clip == 0.));
    assert!(rt.fake_console(select_command(life, 2)).unwrap());
    let (energy, max) = body().energy.unwrap();
    assert_eq!(energy, max);
    assert_eq!(body().heat, hot.heat);
    assert!(!hot.heat.is_empty());
    assert!(rt.fake_console(select_command(life, 3)).unwrap());
    assert!(body()
        .heat
        .iter()
        .all(|&(heat, locked, _)| heat == 0. && !locked));
    assert_eq!(rt.tick(), tick);
    let after = soldier();
    assert_eq!(after.position, before.position);
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.deaths, before.deaths);
    assert_eq!(after.tickets, before.tickets);
    step(&mut rt);
    assert_eq!(rt.tick(), tick + 1.);
    assert!(rt.receiver().own.alive);
    assert_eq!(rt.battle_faults(), Ok(0));
    rt.close();
}

/// Commands reach the world at the same tick in a recording and in its playback, so every
/// publication agrees; those the world refuses (an old life, no body, a remote, a decided
/// battle) are recorded too and refused again.
#[test]
#[ignore = "requires prepared Battlefront II Coruscant Clone Wars Conquest"]
fn fake_console_recording_plays_back_the_same_battle() {
    use bfe_client::{
        generated_input::ClientCommand,
        local::{runtime::Runtime, tape::Track, thread::PublicationSlot},
    };
    use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
    use bfe_storage::replay::{Header, Recorder, Records, Source, Tape};
    use sha2::{Digest, Sha256};

    const FIRST: u32 = 400;
    const RESPAWN: u32 = 480;
    const REMOTE: u32 = 900;
    const DECIDED: u32 = 960;
    const TICKS: u32 = 1200;
    let dir = std::env::temp_dir().join(format!("bfe-console-replay-{}", std::process::id()));
    let mut path = None;
    let mut digests = Vec::new();
    let mut answers = Vec::new();
    for mode in ["plain", "record", "play"] {
        let prepared = coruscant();
        let context = prepared.engine.world_context();
        let mut slot = PublicationSlot::new_preallocated();
        let mut rt = Runtime::new_into_slot(
            *prepared.engine,
            *prepared.admission,
            CLOCK_START_MS,
            CLOCK_UNIX_MS,
            &mut slot,
        )
        .unwrap();
        let mut track = match mode {
            "record" => {
                let header = Header {
                    source: Source::InstantAction,
                    family: "swbf2".into(),
                    map: "cor1".into(),
                    query: "?map=cor1".into(),
                    simulation: "test".into(),
                    protocol: 4,
                    fingerprint: "cor1".into(),
                    tick_rate: 60,
                    setup: serde_json::Value::Null,
                };
                let mut writer = Recorder::create(&dir, &header).unwrap();
                writer.segment(0, true).unwrap();
                path = Some(writer.path.clone());
                Some(Track::Record(writer))
            }
            "play" => Some(Track::Play(Records::new(Tape::open(path.as_ref().unwrap()).unwrap()))),
            _ => None,
        };
        let mut hash = Sha256::new();
        let mut granted = Vec::new();
        let mut life = [0; 2];
        for tick in 1..=TICKS {
            let place = |w: &mut bfe_sim::world::owner::World| {
                let generation = rt.own.generation;
                w.probe_human_places()
                    .into_iter()
                    .find(|&p| w.probe_soldier(p).is_some_and(|s| s.generation == generation))
            };
            // The same wear in every run: the commands have something to give back.
            context
                .owned(|w| match tick {
                    FIRST | REMOTE => {
                        let p = place(w).expect("deployed soldier");
                        let half = w.probe_soldier(p).unwrap().max_health / 2.;
                        assert!(w.probe_load(p, Some(half), |_, _, clip, _| (0., clip)));
                        assert!(w.probe_wear(p));
                        if tick == REMOTE {
                            assert!(w.probe_incapacitate(p, "recon"));
                        }
                    }
                    DECIDED => w.probe_decide_battle(),
                    _ => {}
                })
                .unwrap();
            let mut messages = Vec::new();
            if mode == "play" {
                while let Some(message) = track.as_mut().unwrap().next(tick).unwrap() {
                    messages.push(message);
                }
            } else {
                messages.push(WorldMessage::Step {
                    command: ClientCommand {
                        sequence: tick.into(),
                        tick: tick.into(),
                        generation: rt.own.generation,
                        ..Default::default()
                    },
                    look: Default::default(),
                    flight: Default::default(),
                    view_tick: (tick - 1).into(),
                    fire_aim: None,
                    flight_mode: false,
                    infantry: None,
                    pilot: None,
                });
                let now = context
                    .owned(|w| w.local_mission_connection().and_then(|c| c.unit).map(|r| r.slot))
                    .unwrap();
                if tick == FIRST || tick == REMOTE || tick == DECIDED {
                    life = [now.expect("deployed soldier"), rt.own.generation as u32];
                }
                let all = Request { life, health: true, ammo: true, energy: true, cool: true };
                let old = Request { life: [life[0], life[1] + 1], ..all };
                let health = Request { life, health: true, ..Default::default() };
                let requests: &[Request] = match tick {
                    // Several at once: one of a life that is not his, then each supply only once.
                    FIRST => &[old, health, all, all],
                    // The last life's menu, just after the body is gone and after the next one came.
                    RESPAWN => &[],
                    _ if tick == RESPAWN + 2 || tick == REMOTE - 1 => &[all],
                    REMOTE | DECIDED => &[all],
                    _ => &[],
                };
                if tick == RESPAWN {
                    messages.push(WorldMessage::Respawn);
                }
                if mode == "record" {
                    messages.extend(requests.iter().copied().map(WorldMessage::FakeConsole));
                }
                if let Some(track) = &mut track {
                    for message in &messages {
                        track.record(tick, message).unwrap();
                    }
                }
            }
            for message in messages {
                match message {
                    WorldMessage::Step { command, look, flight, view_tick, fire_aim, flight_mode, .. } => {
                        rt.submit(&command, &look, &flight, view_tick, fire_aim, flight_mode).unwrap();
                    }
                    WorldMessage::Respawn => rt.respawn_human().unwrap(),
                    WorldMessage::FakeConsole(request) => {
                        granted.push((tick, rt.fake_console(request).unwrap()));
                    }
                    _ => panic!("unexpected message at {tick}"),
                }
            }
            rt.step_into_slot(&mut slot).unwrap();
            if let Some(track) = &mut track {
                track.checkpoint(tick, &slot).unwrap();
            }
            hash.update(&slot.bytes);
            for word in &slot.block.words {
                hash.update(word.to_le_bytes());
            }
        }
        assert_eq!(rt.battle_faults(), Ok(0), "{mode}");
        rt.close();
        if let Some(Track::Record(writer)) = track {
            writer.finish(TICKS).unwrap();
        }
        println!("{mode}: {granted:?}");
        digests.push(hash.finalize());
        answers.push(granted);
    }
    assert_ne!(digests[0], digests[1], "the supplies changed nothing");
    assert_eq!(digests[1], digests[2]);
    assert_eq!(answers[1], answers[2]);
    assert_eq!(
        answers[1],
        [
            (FIRST, false),
            (FIRST, true),
            (FIRST, true),
            (FIRST, false),
            (RESPAWN + 2, false),
            (REMOTE - 1, false),
            (REMOTE, false),
            (DECIDED, false),
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}
