//! Bytes a connected player sends reach a battle only through the server's
//! decoders and handlers. A seeded stream of input datagrams (well formed with
//! extreme values, out of order, for a removed or unknown player, truncated,
//! mutated or random) and of edge acknowledgements, client records and
//! resynchronisations runs through those handlers into a live battle that
//! steps between them. The battle keeps stepping, every body the decoder
//! refuses is reported, and afterwards a player still spawns.
use bfe_server::game_session::{GameSessionState, SessionAction};
use bfe_server::udp_peer::{ACK_MAGIC, INPUT_MAGIC};
use bfe_server::world_worker::NativeWorldHost;
use bfe_test_gate::OPEN;
use serde_json::{json, Value};
use std::path::Path;

use crate::common;

/// xorshift32: a fixed, platform-independent sequence.
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}

/// A finite value an honest client never sends, or an ordinary one.
fn extreme(r: &mut Rng) -> f64 {
    match r.below(12) {
        0 => f64::MAX,
        1 => -f64::MAX,
        2 => 1e300,
        3 => f64::MIN_POSITIVE,
        4 => -0.0,
        5 => 4_294_967_296.0,
        6 => -1e9,
        7 => f64::from(r.next()),
        8 => f64::NAN,
        _ => (f64::from(r.below(2000)) - 1000.0) / 7.0,
    }
}

/// The battle a stream is aimed at: its input tables and spawn classes.
struct Aim {
    codes: u32,
    actions: u32,
    classes: Vec<u16>,
}

fn tick_near(r: &mut Rng, tick: u32) -> u32 {
    match r.below(10) {
        0 => 0,
        1 => u32::MAX,
        2 => r.next(),
        3 => tick.saturating_sub(r.below(400)),
        _ => tick.saturating_add(r.below(8)),
    }
}

/// One input datagram in the released layout, mostly well formed so the
/// battle reads it, with values chosen to be awkward.
fn datagram(r: &mut Rng, aim: &Aim, tick: u32, generation: u32, sequence: &mut u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(1100);
    p.extend_from_slice(&INPUT_MAGIC.to_le_bytes());
    let epoch = if r.chance(90) { 1 } else { r.below(3) };
    p.extend_from_slice(&epoch.to_le_bytes());
    let life = if r.chance(80) { generation } else { r.next() };
    p.extend_from_slice(&life.to_le_bytes());
    let nc = r.below(4);
    let ne = if r.chance(80) { r.below(4) } else { r.below(33) };
    let na = r.below(2);
    p.extend_from_slice(&[1, nc as u8, ne as u8, na as u8]);
    let flags: u16 = [32 | 64 | 128, 32, 16 | 32, 0, 4 | 32 | 256 | 512][r.below(5) as usize];
    p.extend_from_slice(&flags.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    for (bit, value) in [(32, 1.0), (64, 1.7), (128, f64::from(tick)), (256, 2.0), (512, 1.35)] {
        if flags & bit != 0 {
            p.extend_from_slice(&f64::to_le_bytes(if bit == 128 && r.chance(30) { 4_294_967_295.0 } else { value }));
        }
    }
    if flags & 16 != 0 {
        for _ in 0..4 {
            p.extend_from_slice(&f64::to_le_bytes([-1.0, 1.0, 0.0, 0.25][r.below(4) as usize]));
        }
        p.extend_from_slice(&(r.next() as u16).to_le_bytes());
    }
    for _ in 0..nc {
        *sequence = match r.below(10) {
            0 => r.next(),
            1 => *sequence,
            2 => sequence.wrapping_sub(5),
            _ => sequence.wrapping_add(1),
        };
        p.extend_from_slice(&sequence.to_le_bytes());
        p.extend_from_slice(&tick_near(r, tick).to_le_bytes());
        p.push(0);
        let mut mask = [0u8; 16];
        for _ in 0..r.below(6) {
            let code = r.below(aim.codes) as usize;
            mask[code / 8] |= 1 << (code % 8);
        }
        p.extend_from_slice(&mask);
        p.extend_from_slice(&extreme(r).to_le_bytes());
        p.extend_from_slice(&extreme(r).to_le_bytes());
    }
    for _ in 0..ne {
        let id = if r.chance(90) { 1 + r.below(64) } else { r.next() };
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&tick_near(r, tick).to_le_bytes());
        let kind = r.below(6) as u8;
        p.push(kind);
        match kind {
            0 => p.push(r.below(aim.actions) as u8),
            1 => {
                p.push(r.below(4) as u8);
                p.extend_from_slice(&f64::to_le_bytes(if r.chance(70) { f64::from(tick) } else { f64::from(r.next()) }));
                p.extend_from_slice(&extreme(r).to_le_bytes());
                p.extend_from_slice(&extreme(r).to_le_bytes());
            }
            2 => p.push(1 + r.below(7) as u8),
            3 => {
                let class = if r.chance(60) && !aim.classes.is_empty() {
                    aim.classes[r.below(aim.classes.len() as u32) as usize]
                } else {
                    r.next() as u16
                };
                p.extend_from_slice(&class.to_le_bytes());
                p.extend_from_slice(&(if r.chance(60) { 0 } else { r.next() as u16 }).to_le_bytes());
            }
            _ => {}
        }
    }
    if na == 1 {
        p.extend_from_slice(&(epoch as u16).to_le_bytes());
        p.extend_from_slice(&tick_near(r, tick).to_le_bytes());
    }
    p
}

/// Damages a datagram the way a broken or hostile sender might.
fn mutate(r: &mut Rng, mut p: Vec<u8>) -> Vec<u8> {
    match r.below(6) {
        0 => {
            let keep = r.below(p.len() as u32 + 1) as usize;
            p.truncate(keep);
        }
        1 => {
            for _ in 0..1 + r.below(8) {
                let at = r.below(p.len() as u32) as usize;
                p[at] ^= 1 << r.below(8);
            }
        }
        2 => {
            for _ in 0..1 + r.below(16) {
                p.push(r.next() as u8);
            }
        }
        3 => {
            // Counts that promise more than the datagram holds.
            if p.len() > 15 {
                p[12 + r.below(4) as usize] = r.next() as u8;
            }
        }
        4 => {
            let at = 16.min(p.len());
            p.truncate(at);
            while p.len() < 16 + r.below(1100) as usize {
                p.push(r.next() as u8);
            }
        }
        _ => {
            p = (0..r.below(1200)).map(|_| r.next() as u8).collect();
        }
    }
    p
}

#[test]
fn mixed_control_streams_preserve_session_invariants() {
    let messages: &[&[u8]] = &[
        br#"{"type":"call","method":"start","id":1}"#,
        br#"{"type":"resync"}"#,
        br#"{"type":"pong","time":-3000}"#,
        br#"{"type":"player-report","text":"hello"}"#,
        br#"{"type":"player-report","text":" /REPORT list 1"}"#,
        br#"{"type":"edge-ack","ack":[]}"#,
    ];
    let mut r = Rng(0x4d3e_7da1);
    let mut starts = 0;
    let mut resets = 0;
    let mut closes = 0;
    for _ in 0..1000 {
        let mut session = GameSessionState::new("test".into(), 0.);
        let mut started = false;
        let mut last_reset = -500.;
        let mut now = 0.;
        for _ in 0..256 {
            now += f64::from(r.below(36));
            let frame = messages[r.below(messages.len() as u32) as usize];
            let altered;
            let input = if r.chance(2) {
                altered = mutate(&mut r, frame.to_vec());
                &altered[..]
            } else {
                frame
            };
            for action in session.on_events_message(input, now) {
                match action {
                    SessionAction::ClientStart { .. } => {
                        assert!(!started);
                        started = true;
                        starts += 1;
                    }
                    SessionAction::ResyncState => {
                        assert!(started && now - last_reset >= 500.);
                        last_reset = now;
                        resets += 1;
                    }
                    SessionAction::ClientChat { text, .. } => {
                        assert!(text.split_whitespace().next().unwrap().eq_ignore_ascii_case("/report"));
                    }
                    SessionAction::Close { .. } => closes += 1,
                    _ => {}
                }
            }
            assert_eq!(session.rtt, None);
            if session.closed {
                assert!(session.on_events_message(messages[0], now).is_empty());
                break;
            }
        }
    }
    assert!(starts > 500 && resets > 500 && closes > 500);
}

/// A snapshot acknowledgement keepalive.
fn keepalive(r: &mut Rng, tick: u32) -> Vec<u8> {
    let mut p = ACK_MAGIC.to_le_bytes().to_vec();
    p.extend_from_slice(&(if r.chance(80) { 1u16 } else { r.next() as u16 }).to_le_bytes());
    p.extend_from_slice(&tick_near(r, tick).to_le_bytes());
    p
}

fn random_json(r: &mut Rng) -> Value {
    match r.below(8) {
        0 => Value::Null,
        1 => json!(r.next()),
        2 => json!(if extreme(r).is_finite() { extreme(r) } else { 0.0 }),
        3 => json!("x".repeat(r.below(300) as usize)),
        4 => json!([r.next(), -1, 1e300, "id"]),
        5 => json!({"a": r.next()}),
        6 => json!(true),
        _ => json!(-(f64::from(r.below(1000)))),
    }
}

fn edge_ack(r: &mut Rng) -> Value {
    let mut message = serde_json::Map::new();
    message.insert("type".into(), json!("entity-edge-ack"));
    for key in ["epoch", "generation", "ids"] {
        if r.chance(70) {
            let value = match (key, r.below(3)) {
                ("ids", 0) => json!((0..r.below(80)).map(|_| f64::from(r.below(70))).collect::<Vec<_>>()),
                ("epoch", 0) => json!(1),
                _ => random_json(r),
            };
            message.insert(key.into(), value);
        }
    }
    Value::Object(message)
}

/// Runs the stream against a started battle with two players and returns
/// how many datagrams the battle read and how many it refused.
fn barrage(host: &mut NativeWorldHost, aim: &Aim, seed: u32, steps: u32) -> (u32, u32, f64) {
    // The extended run stays deterministic and exercises the enforcement path too.
    let steps = std::env::var("BFE_INPUT_STEPS").ok().and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(steps).clamp(steps, 100_000);
    host.enforce_view_limits = true;
    let mut r = Rng(seed);
    let mut now = 1000.0;
    let mut sequence = 1u32;
    let (mut read, mut refused) = (0, 0);
    let mut generation = host.add_seeded_player("human", "Human", false, false, false, [42; 32]).unwrap().generation;
    host.add_seeded_player("watcher", "Watcher", false, false, false, [73; 32]).unwrap();
    host.handle_start("human", now);
    host.handle_start("watcher", now);
    for step in 0..steps {
        // A player leaves and comes back mid-stream; its datagrams keep arriving.
        if step % 700 == 350 {
            host.remove_player("human");
        } else if step % 700 == 400 {
            generation = host.add_seeded_player("human", "Human", false, false, false, [42; 32]).unwrap().generation;
            host.handle_start("human", now);
        }
        for _ in 0..1 + r.below(3) {
            let peer = ["human", "human", "human", "watcher", "nobody"][r.below(5) as usize];
            let tick = host.tick;
            let bytes = match r.below(10) {
                0 => keepalive(&mut r, tick),
                1 | 2 => {
                    let p = datagram(&mut r, aim, tick, generation, &mut sequence);
                    mutate(&mut r, p)
                }
                _ => datagram(&mut r, aim, tick, generation, &mut sequence),
            };
            let sample = host.sample_player(peer, now, (step % 500 == 0, Some(f64::from(step % 400))));
            if let Some(s) = sample { assert!(s.enforcing && s.budget <= 24.); }
            if host.handle_input(peer, &bytes, now) {
                read += 1;
            } else {
                refused += 1;
            }
        }
        match r.below(20) {
            0 => host.handle_edge_ack("human", &edge_ack(&mut r), now),
            1 => {
                let body = if r.chance(50) { json!({}) } else { random_json(&mut r) };
                host.handle_record("human", r.next() as u8, r.next() as u16, &body, now);
            }
            2 => host.handle_resync(["human", "watcher", "nobody"][r.below(3) as usize], now),
            3 => host.handle_start("human", now),
            _ => {}
        }
        now += 1000.0 / 60.0;
        host.step(now, (1_700_000_000_000.0 + now) as _).unwrap();
    }
    (read, refused, now)
}

/// A player of the battle spawns from a clean datagram after the stream.
fn still_spawns(host: &mut NativeWorldHost, mut now: f64) {
    let unit_rows = |host: &NativeWorldHost| -> Vec<(u32, bfe_sim::gen::Unit)> {
        use bfe_sim::gen::BlockHeader as B;
        let units = host.context.export(u32::from(bfe_sim::gen::KIND_UNIT), 1).unwrap();
        let (stride, rows, heap_at) = (units[B::STRIDE] as usize, units[B::ROWS] as usize, units[B::HEAP] as usize);
        let heap = &units[heap_at..heap_at + units[B::HEAP_WORDS] as usize];
        (0..rows)
            .map(|i| {
                let row = &units[B::WORDS + i * stride..B::WORDS + (i + 1) * stride];
                let mut unit = bfe_sim::gen::Unit::default();
                unit.take_full(row, heap);
                (row[0] as u32, unit)
            })
            .collect()
    };
    // The stream's players leave, so a full roster cannot hold the newcomer back.
    host.remove_player("human");
    host.remove_player("watcher");
    let welcome = host.add_player("fresh", "Fresh", false, false, false).unwrap();
    let class = host.registry_descriptor["classes"]
        .as_array()
        .and_then(|classes| classes.iter().find(|entry| entry[1].as_str() == Some(welcome.class_name.as_str())))
        .and_then(|entry| entry[0].as_u64())
        .expect("the welcome names a class of the battle") as u16;
    host.handle_start("fresh", now);
    let mut p = INPUT_MAGIC.to_le_bytes().to_vec();
    p.extend_from_slice(&1u32.to_le_bytes());
    p.extend_from_slice(&welcome.generation.to_le_bytes());
    p.extend_from_slice(&[0, 0, 1, 0]);
    p.extend_from_slice(&900u32.to_le_bytes());
    p.extend_from_slice(&(host.tick + 1).to_le_bytes());
    p.push(3);
    p.extend_from_slice(&class.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    assert!(host.handle_input("fresh", &p, now));
    for _ in 0..240 {
        now += 1000.0 / 60.0;
        host.step(now, (1_700_000_000_000.0 + now) as _).unwrap();
        if unit_rows(host).iter().any(|(id, unit)| *id == welcome.unit_id && unit.alive) {
            return;
        }
    }
    panic!("a player no longer spawns after the stream");
}

fn spawn_classes(host: &NativeWorldHost) -> Vec<u16> {
    host.registry_descriptor["classes"]
        .as_array()
        .map(|classes| classes.iter().filter_map(|entry| entry[0].as_u64()).map(|id| id as u16).collect())
        .unwrap_or_default()
}

#[test]
fn a_2005_battle_survives_hostile_input() {
    use bfe_transport::layout::{SWBF2_INPUT_ACTIONS, SWBF2_INPUT_CODES};
    let root = std::env::temp_dir().join(format!("bfe-server-test-received-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    common::invented_battle(&root);
    let query = "?map=yard&side=rep&ai=off&seed=1&mode=duel&era=cw";
    let mut host = NativeWorldHost::load_for(&root, query, 1, bfe_family::GameFamily::Swbf2, OPEN).unwrap();
    assert!(host.world_admitted);
    let classes = spawn_classes(&host);
    assert!(!classes.is_empty());
    let aim = Aim { codes: SWBF2_INPUT_CODES.len() as u32, actions: SWBF2_INPUT_ACTIONS.len() as u32, classes };
    let (read, refused, now) = barrage(&mut host, &aim, 0x5eed_2005, 2400);
    eprintln!("2005 battle: read {read}, refused {refused}");
    assert!(read > 1000 && refused > 500, "read {read}, refused {refused}");
    still_spawns(&mut host, now);
    let _ = std::fs::remove_dir_all(&root);
}

/// The 2004 battle needs the prepared 2004 content (`BFE_CONTENT_DIR`).
#[test]
fn a_2004_battle_survives_hostile_input() {
    use bfe_transport::layout::{INPUT_ACTIONS, INPUT_CODES};
    let Ok(content) = std::env::var("BFE_CONTENT_DIR") else {
        eprintln!("Skipping prepared 2004 barrage. Set BFE_CONTENT_DIR to run it.");
        return;
    };
    let mut host = NativeWorldHost::load_from_content(Path::new(&content), "?map=nab2&side=rep&seed=1", 1).unwrap();
    assert!(host.world_admitted);
    let classes = spawn_classes(&host);
    let aim = Aim { codes: INPUT_CODES.len() as u32, actions: INPUT_ACTIONS.len() as u32, classes };
    let (read, refused, now) = barrage(&mut host, &aim, 0x5eed_2004, 2400);
    eprintln!("2004 battle: read {read}, refused {refused}");
    assert!(read > 1000 && refused > 500, "read {read}, refused {refused}");
    still_spawns(&mut host, now);
}
