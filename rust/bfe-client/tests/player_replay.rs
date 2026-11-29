use bfe_client::local::{
    tape::{self, Track},
    thread::WorldMessage,
};
use bfe_storage::replay::{Header, Recorder, Records, Source, Tape};

#[global_allocator]
static ALLOC: bfe_test_alloc::Allocator<false> = bfe_test_alloc::Allocator::new();

fn header() -> Header {
    Header {
        source: Source::InstantAction,
        family: "swbf1".into(),
        map: "yard".into(),
        query: "?map=yard".into(),
        simulation: "test".into(),
        protocol: 4,
        fingerprint: "yard".into(),
        tick_rate: 60,
        setup: serde_json::Value::Null,
    }
}
fn command() -> WorldMessage {
    use bfe_sim::{
        space::{flight::SpacePilotInput, local::PilotControls},
        units::infantry::Controls,
    };
    WorldMessage::Step {
        command: Default::default(),
        look: Default::default(),
        flight: Default::default(),
        view_tick: 21.125,
        fire_aim: Some([-0., 2.12]),
        flight_mode: true,
        infantry: Some(Controls {
            block_pressed: true,
            melee_held: 2,
            ..Default::default()
        }),
        pilot: Some(PilotControls {
            mouse: [3.5, -8.],
            cycle_weapon: -1,
            flight: SpacePilotInput {
                roll: 0.99999999,
                aim: Some([1., 2., 3.]),
                weapon_index: Some(0),
                spread_scale: Some(0.625),
                fire_secondary: true,
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

#[test]
fn authored_actions_and_inputs_round_trip_without_quantization() {
    for message in [
        command(),
        WorldMessage::Spawn {
            team: 2,
            class_name: "scout".into(),
            post_name: "depot".into(),
        },
        WorldMessage::DeclineHero(33),
        WorldMessage::Respawn,
        WorldMessage::FriendlyFire(false),
    ] {
        let mut before = Vec::new();
        let kind = tape::encode(&message, &mut before).unwrap().unwrap();
        let after = tape::decode(kind, &before).unwrap();
        let mut bytes = Vec::new();
        assert_eq!(tape::encode(&after, &mut bytes).unwrap(), Some(kind));
        assert_eq!(bytes, before);
        before.push(0);
        assert!(tape::decode(kind, &before).is_err());
    }
}

#[test]
fn recording_a_tick_allocates_nothing_and_completed_segments_can_be_read_separately() {
    let dir = std::env::temp_dir().join(format!("bfe-replay-fixture-{}", std::process::id()));
    let mut writer = Recorder::create(&dir, &header()).unwrap();
    let path = writer.path.clone();
    writer.segment(0, true).unwrap();
    let message = command();
    let mut track = Track::Record(writer);
    let start = std::time::Instant::now();
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        for tick in 1..=300 {
            track.record(tick, &message).unwrap();
        }
    });
    let micros = start.elapsed().as_secs_f64() * 1_000_000. / 300.;
    assert_eq!(calls, 0);
    let Track::Record(mut writer) = track else {
        unreachable!()
    };
    writer.segment(301, true).unwrap();
    writer.record(301, 3, &[]).unwrap();
    writer.finish(301).unwrap();
    let tape = Tape::open(&path).unwrap();
    assert_eq!(tape.duration, 301);
    assert_eq!(tape.segments.len(), 2);
    let mut rows = Records::new(tape);
    rows.restart(1);
    assert_eq!(rows.take().unwrap(), Some((301, 3, &[][..])));
    rows.restart(0);
    assert_eq!(rows.peek().unwrap(), Some((1, 1)));
    let mut bytes = std::fs::read(&path).unwrap();
    println!("Invented flight: {calls} allocations, {micros:.3} us per recorded command, {} bytes for 301 ticks",bytes.len());
    bytes.pop();
    std::fs::write(&path, &bytes).unwrap();
    assert!(Tape::open(&path).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Compare every publication of a played tape with recording off, on, and in playback.
/// The input is issued at the same authority boundary as the desktop world thread.
#[test]
#[ignore = "requires BFE_CONTENT_DIR"]
fn recorded_local_battle_is_byte_identical() {
    use bfe_client::local::{
        launch::Prepared, options::Options, runtime::Runtime, thread::PublicationSlot,
    };
    use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
    use sha2::{Digest, Sha256};
    use std::time::Instant;

    const TICKS: u32 = 3600;
    let root = std::env::var("BFE_CONTENT_DIR").unwrap();
    let args = [
        "--local", "nab2", &root, "--side", "rep", "--seed", "7", "--ai", "classic",
    ]
    .map(String::from);
    let options = Options::parse(&args, None).unwrap().unwrap();
    let dir = std::env::temp_dir().join(format!("bfe-replay-battle-{}", std::process::id()));
    let mut path = None;
    let mut expected = None;
    for mode in ["off", "record", "play"] {
        let prepared = Prepared::new(&options).unwrap();
        let mut slot = PublicationSlot::new_preallocated();
        let mut world = Runtime::new_into_slot(
            *prepared.engine,
            *prepared.admission,
            CLOCK_START_MS,
            CLOCK_UNIX_MS,
            &mut slot,
        )
        .unwrap();
        let mut track = match mode {
            "record" => {
                let mut writer = Recorder::create(&dir, &header()).unwrap();
                writer.segment(0, true).unwrap();
                path = Some(writer.path.clone());
                Some(Track::Record(writer))
            }
            "play" => Some(Track::Play(Records::new(
                Tape::open(path.as_ref().unwrap()).unwrap(),
            ))),
            _ => None,
        };
        let mut digest = Sha256::new();
        let mut costs = Vec::with_capacity(TICKS as usize);
        let mut world_cost = std::time::Duration::ZERO;
        for tick in 1..=TICKS {
            let mut input = WorldMessage::Step {
                command: bfe_client::generated_input::ClientCommand {
                    sequence: tick.into(),
                    tick: tick.into(),
                    generation: world.own.generation,
                    ..Default::default()
                },
                look: Default::default(),
                flight: Default::default(),
                view_tick: (tick - 1).into(),
                fire_aim: None,
                flight_mode: false,
                infantry: None,
                pilot: None,
            };
            let start = Instant::now();
            if let Some(track) = &mut track {
                if mode == "play" {
                    input = track.next(tick).unwrap().unwrap();
                } else {
                    let (_, n) =
                        bfe_test_alloc::measure_thread(|| track.record(tick, &input).unwrap());
                    assert_eq!(n, 0, "command {tick}");
                }
            }
            let command_cost = start.elapsed();
            let WorldMessage::Step {
                command,
                look,
                flight,
                view_tick,
                fire_aim,
                flight_mode,
                ..
            } = input
            else {
                unreachable!()
            };
            world
                .submit(&command, &look, &flight, view_tick, fire_aim, flight_mode)
                .unwrap();
            world.step_into_slot(&mut slot).unwrap();
            let check = Instant::now();
            if let Some(track) = &mut track {
                let (_, n) = bfe_test_alloc::measure_thread(|| {
                    track.checkpoint(tick, &slot).unwrap();
                    world.replay_image(tick, track).unwrap();
                });
                if mode == "record" {
                    assert_eq!(n, 0, "checkpoint {tick}");
                }
            }
            costs.push((command_cost + check.elapsed()).as_secs_f64() * 1e6);
            world_cost += start.elapsed();
            digest.update(&slot.bytes);
            for word in &slot.block.words {
                digest.update(word.to_le_bytes());
            }
        }
        world.close();
        if let Some(Track::Record(writer)) = track {
            writer.finish(TICKS).unwrap();
        }
        let digest = digest.finalize();
        if let Some(reference) = expected {
            assert_eq!(digest, reference, "{mode}");
        } else {
            expected = Some(digest);
        }
        costs.sort_by(f64::total_cmp);
        println!("Naboo {mode} over {TICKS} ticks: tick mean {:.2} us, recorder mean {:.3}, p95 {:.3}, max {:.3} us, publication SHA256 {digest:x}",
            world_cost.as_secs_f64() * 1e6 / f64::from(TICKS), costs.iter().sum::<f64>() / f64::from(TICKS),
            costs[costs.len()*95/100], costs.last().unwrap());
    }
    for tick in [300, 1800, 3300] {
        let tape = Tape::open(path.as_ref().unwrap()).unwrap();
        let image = tape::read_image(tape, tick).unwrap();
        assert!(
            image.len() >= 2 && image.last().unwrap().starts_with(b"BNO1"),
            "missing independent local key at {tick}"
        );
        let mut receive = bfe_presentation::network::Session::new();
        receive.reserve_receive();
        for part in image {
            receive
                .receive_with_bounds(&part, &bfe_sim::wire::PositionBounds::LEGACY)
                .unwrap();
        }
        assert_eq!(receive.recorded_snapshot().unwrap().tick(), tick);
    }
    println!(
        "Naboo controlled-input tape {} bytes/min",
        std::fs::metadata(path.unwrap()).unwrap().len()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_client_records_complete_public_images_and_seeks_without_a_prior_packet() {
    use bfe_presentation::network::{position::PositionBounds, Session};
    use bfe_sim::{
        gen::{WireClass, WireEntry, WireSlot, WireSnapshot},
        wire::{codec, recording::Observed},
    };
    use bfe_storage::replay::stream::{Stream, ENTITIES};
    let dir = std::env::temp_dir().join(format!("bfe-replay-stream-{}", std::process::id()));
    let mut h = header();
    h.source = Source::Client;
    let mut record = Stream::create(&dir, &h).unwrap();
    let mut source = Session::new();
    source.reserve_receive();
    let bounds = PositionBounds::LEGACY;
    let mut observed = Observed::new(bfe_family::GameFamily::Swbf1, bounds);
    let mut expected = Vec::new();
    let mut cost = std::time::Duration::ZERO;
    for i in 0..=120u32 {
        let tick = i * 3 + 90;
        let frame = WireSnapshot {
            epoch: 3.,
            tick: tick.into(),
            slots: vec![WireSlot {
                slot: 5.,
                entry: WireEntry {
                    cls: WireClass::Soldier,
                    entity_id: 9.,
                    generation: 2.,
                    class_id: 3.,
                    team: 1.,
                    pos: [(1200 + i).into(), 100., 120.],
                    seat_slot: -1.,
                    ..Default::default()
                },
            }],
            world: vec![],
        };
        let parts = codec::encode_entities(&frame, None, 3., bounds.width()).unwrap();
        for part in &parts {
            source.receive_with_bounds(part, &bounds).unwrap();
        }
        let mut marker = [0; 21];
        marker[..15].copy_from_slice(&parts[0][..15]);
        marker[..4].copy_from_slice(b"BNO1");
        marker[15] = 1;
        source.receive_with_bounds(&marker, &bounds).unwrap();
        let frame = source.recorded_snapshot().unwrap();
        let start = std::time::Instant::now();
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            let parts = observed.encode(frame, record.needs_key(tick)).unwrap();
            record.frame(tick, parts).unwrap();
        });
        cost += start.elapsed();
        assert_eq!(allocations, 0, "snapshot {i}");
        expected.push(
            source
                .recorded_snapshot()
                .unwrap()
                .slots()
                .next()
                .unwrap()
                .2,
        );
    }
    drop(record);
    let path = std::fs::read_dir(&dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let tape = Tape::open(&path).unwrap();
    assert_eq!(tape.segments.len(), 2);
    assert_eq!(tape.segments[1].tick, 300);
    let mut rows = Records::new(tape);
    for start in [0, 1] {
        rows.restart(start);
        let mut player = Session::new();
        player.reserve_receive();
        let mut decoded = 0;
        while let Some((at, kind, data)) = rows.take().unwrap() {
            assert_eq!(kind, ENTITIES);
            player.receive_with_bounds(data, &bounds).unwrap();
            if data.starts_with(b"BNO1") {
                let image = player.recorded_snapshot().unwrap();
                assert_eq!(image.tick(), 90 + at);
                assert_eq!(image.slots().next().unwrap().2, expected[at as usize / 3]);
                decoded += 1;
            }
        }
        assert_eq!(decoded, if start == 0 { 121 } else { 21 });
    }
    println!(
        "Invented stream: 0 allocations per snapshot, {:.3} us/frame, {} bytes in 6 seconds",
        cost.as_secs_f64() * 1e6 / 121.,
        std::fs::metadata(&path).unwrap().len()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn score_recordings_retain_only_the_public_table_and_restart_at_each_key() {
    use bfe_client::online::lobby::{Board, Team};
    use bfe_storage::replay::stream::{battle_query, Stream, BOARD};
    let dir = std::env::temp_dir().join(format!("bfe-score-replay-{}", std::process::id()));
    let mut h = header();
    h.source = Source::Client;
    h.query = battle_query("?map=yard&match=secret&side=rep&password=hidden");
    assert_eq!(h.query, "?map=yard&side=rep");
    let mut writer = Stream::create(&dir, &h).unwrap();
    let mut scratch = Vec::with_capacity(65536);
    for tick in [180, 240, 480] {
        let board = Board {
            match_token: "Private session".into(),
            tick,
            phase: 1,
            winner: 0,
            teams: vec![Team {
                team: 1,
                label: "Republic".into(),
                score: tick as i32,
                limit: 500,
            }],
            rows: vec![],
        };
        let (_, calls) = bfe_test_alloc::measure_thread(|| {
            scratch.clear();
            serde_json::to_writer(&mut scratch, &board).unwrap();
            writer.scores(tick, &scratch).unwrap();
        });
        assert_eq!(calls, 0);
    }
    drop(writer);
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut rows = Records::new(Tape::open(&file).unwrap());
    assert_eq!(rows.tape.segments.len(), 2);
    for segment in [0, 1] {
        rows.restart(segment);
        let mut count = 0;
        while let Some((at, tag, bytes)) = rows.take().unwrap() {
            assert_eq!(tag, BOARD);
            let value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(value.as_object().unwrap().len(), 5);
            assert_eq!(value["tick"], 180 + at);
            assert!(value.get("match_token").is_none());
            count += 1;
        }
        assert_eq!(count, if segment == 0 { 3 } else { 1 });
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Feed a completed service file through the client's public image recorder.
#[test]
#[ignore = "requires BFE_REPLAY_STREAM"]
fn a_real_client_snapshot_path_allocates_nothing() {
    use bfe_presentation::network::Session;
    use bfe_sim::wire::{recording::Observed, PositionBounds};
    use bfe_storage::replay::stream::{Stream, COSMETIC, ENTITIES, GAMEPLAY};
    let input = std::env::var_os("BFE_REPLAY_STREAM").unwrap();
    let tape = Tape::open(std::path::Path::new(&input)).unwrap();
    let bounds = PositionBounds::LEGACY;
    let mut observed = Observed::new(bfe_family::GameFamily::Swbf1, bounds);
    let dir = std::env::temp_dir().join(format!("bfe-client-capture-real-{}", std::process::id()));
    let mut target = Stream::create(&dir, &tape.header).unwrap();
    let mut rows = Records::new(tape);
    let mut receiver = Session::new();
    receiver.reserve_receive();
    let mut costs = Vec::new();
    while let Some((_, kind, bytes)) = rows.take().unwrap() {
        if kind == ENTITIES {
            receiver.receive_with_bounds(bytes, &bounds).unwrap();
            if bytes.starts_with(b"BNO1") {
                let frame = receiver.recorded_snapshot().unwrap();
                let tick = frame.tick();
                let start = std::time::Instant::now();
                let (_, calls) = bfe_test_alloc::measure_thread(|| {
                    let parts = observed.encode(frame, target.needs_key(tick)).unwrap();
                    target.frame(tick, parts).unwrap();
                });
                costs.push(start.elapsed().as_secs_f64() * 1e6);
                assert_eq!(calls, 0, "snapshot {tick}");
            }
        } else {
            assert!(matches!(kind, GAMEPLAY | COSMETIC));
            let tick = target.last().unwrap();
            let (_, calls) =
                bfe_test_alloc::measure_thread(|| target.event(tick, kind, bytes).unwrap());
            assert_eq!(calls, 0, "event at {tick}");
        }
    }
    drop(target);
    assert!(costs.len() >= 300);
    costs.sort_by(f64::total_cmp);
    println!("Naboo client re-encode: {} snapshots with zero allocations, mean {:.3} us, p95 {:.3}, max {:.3}",costs.len(),costs.iter().sum::<f64>()/costs.len() as f64,costs[costs.len()*95/100],costs.last().unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_local_camera_key_opens_without_reading_the_input_history() {
    use bfe_sim::{
        gen::WireSnapshot,
        wire::{codec, PositionBounds},
    };
    let dir = std::env::temp_dir().join(format!("bfe-local-key-{}", std::process::id()));
    let mut writer = Recorder::create(&dir, &header()).unwrap();
    let path = writer.path.clone();
    writer.segment(0, true).unwrap();
    writer.record(1, 3, &[]).unwrap();
    writer.segment(300, true).unwrap();
    writer.record(300, tape::CHECK, &[0; 32]).unwrap();
    let snap = WireSnapshot {
        tick: 300.,
        epoch: 1.,
        slots: vec![],
        world: vec![]
    };
    let bounds = PositionBounds::LEGACY;
    let parts = codec::encode_entities(&snap, None, 3., bounds.width()).unwrap();
    let (_, calls) =
        bfe_test_alloc::measure_thread(|| tape::write_image(&mut writer, 300, &parts).unwrap());
    assert_eq!(calls, 0);
    writer.finish(300).unwrap();
    let image = tape::read_image(Tape::open(&path).unwrap(), 300).unwrap();
    let mut receiver = bfe_presentation::network::Session::new();
    receiver.reserve_receive();
    for part in image {
        receiver.receive_with_bounds(&part, &bounds).unwrap();
    }
    assert_eq!(receiver.recorded_snapshot().unwrap().tick(), 300);
    std::fs::remove_dir_all(dir).unwrap();
}
