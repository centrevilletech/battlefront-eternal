//! NEXT on the results, played against the real service over the real transport: invented 2005
//! battles that end by themselves after a few seconds, and what the players' connections are told.
mod common;

use bfe_server::{config::ServerConfig, identity::ServerIdentity, operator::operator_request};
use bfe_sim::wire::revisions::{Request, Supports, SUPPORTS};
use bfe_transport::{connection::Lane, crypto::Identity, endpoint::Endpoint, layout::network_contract as contract};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const YARD: &str = "swbf2/yard:cw:eli";

// Win on the first 40-point turn (1.5 s). Game over and the end sequence
// still take nine seconds of simulation before the 3.5 s wait for a ballot.
fn short_battle() -> bfe_server::config::ModeRules {
    bfe_server::config::ModeRules { hero_assault_score: Some(40), ..Default::default() }
}

/// The service binary on a rotation, on ports of its own.
struct Service {
    child: std::process::Child,
    dir: PathBuf,
    admin: u16,
    _reservation: UdpSocket,
    game: SocketAddr,
    key: [u8; 32],
}

impl Service {
    fn start(name: &str, rotation: &[&str]) -> Self {
        Self::with_settings(name, rotation, ServerConfig::default())
    }

    fn with_settings(name: &str, rotation: &[&str], settings: ServerConfig) -> Self {
        let dir = std::env::temp_dir().join(format!("bfe-next-battle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = common::minimal_content_dir(&dir);
        common::invented_mission(&bfe_family::GameFamily::Swbf2.content_dir(&root), &["cw", "gcw"]);
        Self::run(dir, &root, rotation, ServerConfig {
            ai: "off".into(),
            mode_rules: short_battle(),
            ..settings
        }, env!("CARGO_BIN_EXE_bfeserver").as_ref())
    }

    /// `binary` serving `rotation` from the prepared `root`, with the rules of `config`.
    fn run(dir: PathBuf, root: &std::path::Path, rotation: &[&str], config: ServerConfig, binary: &std::ffi::OsStr) -> Self {
        // Keep the pair reserved across processes on the one socket the child
        // never needs (admin UDP). Stay below the usual ephemeral range so an
        // outgoing /info connection cannot take the game port during startup.
        let (admin, game, reservation) = (20_000..30_000).step_by(2).find_map(|admin| {
            let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, admin)).ok()?;
            let game = SocketAddr::from((Ipv4Addr::LOCALHOST, admin + 1));
            TcpListener::bind((Ipv4Addr::LOCALHOST, admin)).ok()?;
            TcpListener::bind(game).ok()?;
            UdpSocket::bind(game).ok()?;
            Some((admin, game, reservation))
        }).expect("free operator and game ports");
        ServerConfig {
            data: root.to_string_lossy().into_owned(),
            rotation: rotation.iter().map(|entry| entry.to_string()).collect(),
            game_port: Some(game.port()),
            discovery: false,
            // Even an online test stays on this computer.
            master: format!("http://{}:1", Ipv4Addr::LOCALHOST),
            stun: Some(format!("{}:1", Ipv4Addr::LOCALHOST)),
            ..config
        }
        .save_to_dir(&dir)
        .unwrap();
        let key = ServerIdentity::load(&dir).unwrap().inner.id;
        let log = std::fs::File::create(dir.join("service.log")).unwrap();
        let child = std::process::Command::new(binary)
            .arg("--serve")
            .env("BFE_STATE_DIR", &dir)
            .env("PORT", admin.to_string())
            .env_remove("BFE_CONTENT_DIR")
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Self { child, dir, admin, game, key, _reservation: reservation }
    }

    fn info(&self) -> Option<Value> {
        let mut stream = TcpStream::connect_timeout(&self.game, Duration::from_millis(200)).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        stream.write_all(b"GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").ok()?;
        let mut text = String::new();
        stream.read_to_string(&mut text).ok()?;
        serde_json::from_str(text.split_once("\r\n\r\n")?.1).ok()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("service.log")).unwrap_or_default()
    }

    /// Joins the battle that runs, waiting until one does.
    fn join(&self, players: &mut [&mut Player]) -> Player {
        self.join_within(20, players)
    }

    fn join_within(&self, seconds: u32, players: &mut [&mut Player]) -> Player {
        let info = until(seconds, players, self, "a running battle", |_| self.info().filter(|info| info.get("state").is_none() && info.get("next").is_none()));
        self.join_as(&info)
    }

    fn join_as(&self, info: &Value) -> Player {
        let query = info["query"].as_str().unwrap();
        let fields = bfe_content::mission::Query::parse(query);
        let mut hello = json!({"name": "Player", "protocol": contract::PROTOCOL, "profile": contract::PROFILE,
            "simulation": contract::SIMULATION, "content": info["fingerprint"]});
        if fields.get("map").starts_with("swbf2/") {
            hello["battle"] = Request { mode: fields.get("mode").to_string(), map: fields.get("map").to_string(), token: fields.get("match").to_string(), supports: Supports::of(SUPPORTS) }.json();
        }
        let link = Endpoint::connect(&self.game.to_string(), Identity::generate().unwrap(), self.key, &serde_json::to_vec(&hello).unwrap()).unwrap();
        Player { link, token: fields.get("match").to_string(), told: Vec::new(), started: false }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !std::thread::panicking() { let _ = std::fs::remove_dir_all(&self.dir); }
    }
}

/// A joined player's connection, and each message it was sent with when it came.
struct Player {
    link: Endpoint,
    /// The match it joined.
    token: String,
    told: Vec<(Instant, Value)>,
    started: bool,
}

impl Player {
    fn send(&mut self, message: Value) {
        let _ = self.link.send(Lane::Events, true, message.to_string().as_bytes());
    }

    fn turn(&mut self) {
        let from = self.told.len();
        let told = &mut self.told;
        let _ = self.link.pump(&mut |_, text, bytes, _| {
            if let Some(message) = text.then(|| serde_json::from_slice(bytes).ok()).flatten() { told.push((Instant::now(), message)); }
        });
        for at in from..self.told.len() {
            let message = self.told[at].1.clone();
            match message["type"].as_str() {
                Some("ping") => self.send(json!({"type": "pong", "time": message["time"]})),
                Some("welcome") if !self.started => {
                    self.started = true;
                    self.send(json!({"type": "call", "id": 1, "method": "start", "args": {}}));
                }
                _ => {}
            }
        }
        let _ = self.link.flush();
    }

    fn last(&self, kind: &str) -> Option<&Value> {
        self.told.iter().rev().map(|(_, message)| message).find(|message| message["type"] == kind)
    }

    /// Ready and players of the last tally.
    fn tally(&self) -> Option<(u32, u32)> {
        let told = self.last("next-battle")?;
        Some((told["ready"].as_u64()? as u32, told["players"].as_u64()? as u32))
    }

    fn next(&self) -> String {
        let query = self.last("match").expect("announced")["query"].as_str().unwrap().to_string();
        bfe_content::mission::Query::parse(&query).get("match").to_string()
    }

    fn press(&mut self) {
        let token = self.next();
        self.send(json!({"type": "next-battle", "match": token}));
    }
}

/// Keeps `players` connected until `step` gives a value, for at most `seconds`.
fn until<T>(seconds: u32, players: &mut [&mut Player], service: &Service, what: &str, mut step: impl FnMut(&mut [&mut Player]) -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        for player in players.iter_mut() { player.turn(); }
        if let Some(value) = step(players) { return value; }
        assert!(start.elapsed() < Duration::from_secs(seconds.into()), "{what}: not within {seconds} s\n{}\n{}", service.log(), timeline(players, start));
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What each player was told about the vote and the next battle, and when (ms from `from`).
fn timeline(players: &[&mut Player], from: Instant) -> String {
    let mut text = String::new();
    for (index, player) in players.iter().enumerate() {
        for (at, message) in &player.told {
            let kind = message["type"].as_str().unwrap_or("");
            if matches!(kind, "map-ballot" | "match" | "next-battle") {
                let ms = at.checked_duration_since(from).map_or_else(|| format!("-{}", (from - *at).as_millis()), |d| d.as_millis().to_string());
                let detail = match kind {
                    "map-ballot" => {
                        let vote = &message["vote"];
                        format!("left {} set {} counts {}", vote["left"], vote["set"], vote["counts"])
                    }
                    "match" => format!("delayMs {}", message["delayMs"]),
                    _ => format!("delayMs {} ready {}/{} counted {} pressed {} loading {}",
                        message["delayMs"], message["ready"], message["players"],
                        message["counted"], message["pressed"], message["loading"]),
                };
                text += &format!("player {index} at {ms} ms: {kind} {detail}\n");
            }
        }
    }
    text
}

/// Until the results of the battle `players` are in come up and tell all `count` of them apart; when they came.
fn results(players: &mut [&mut Player], service: &Service, count: u32) -> Instant {
    until(20, players, service, "the results", |players| players.iter().all(|p| p.last("match").is_some() && p.tally() == Some((0, count))).then_some(()));
    players[0].told.iter().find(|(_, message)| message["type"] == "match").unwrap().0
}

/// Until the announced battle runs; how long after `from`.
fn next_runs(players: &mut [&mut Player], service: &Service, from: Instant) -> f32 {
    let token = players[0].next();
    until(20, players, service, "the next battle", |_| {
        service.info().filter(|info| info.get("state").is_none() && info["query"].as_str().unwrap().contains(&token))
    });
    from.elapsed().as_secs_f32()
}

#[test]
fn everyone_pressing_next_starts_the_next_battle_and_no_one_else_can() {
    let service = Service::start("both", &[YARD, "swbf1/nab2:rep:conquest"]);
    let mut one = service.join(&mut []);
    let mut two = service.join(&mut [&mut one]);
    let ended = results(&mut [&mut one, &mut two], &service, 2);
    assert_eq!(one.last("match").unwrap()["delayMs"].as_f64().map(|ms| ms > 9_000.), Some(true), "ten seconds by default");
    // Presses for the battle that ended and for none, and a flood of one player's own: he is one of two.
    let old = one.token.clone();
    one.send(json!({"type": "next-battle", "match": old}));
    one.send(json!({"type": "next-battle"}));
    for _ in 0..40 { one.press(); }
    // Someone who comes in now is neither waited for nor able to press for the others.
    let mut late = service.join_as(&service.info().unwrap());
    until(5, &mut [&mut one, &mut two, &mut late], &service, "the first press", |p| (p[1].tally() == Some((1, 2)) && p[2].last("match").is_some()).then_some(()));
    late.send(json!({"type": "call", "id": 1, "method": "start", "args": {}}));
    late.press();
    let quiet = Instant::now();
    until(5, &mut [&mut one, &mut two, &mut late], &service, "a second", |_| (quiet.elapsed() > Duration::from_secs(1)).then_some(()));
    assert_eq!(two.tally(), Some((1, 2)));
    assert_eq!(one.last("next-battle").unwrap()["pressed"], true);
    assert!(two.last("match").unwrap()["delayMs"].as_f64().unwrap() > 9_000., "still the full wait");
    two.press();
    let pressed = Instant::now();
    until(5, &mut [&mut one, &mut two], &service, "the shorter wait", |p| p.iter().all(|p| p.last("match").unwrap()["delayMs"].as_f64().unwrap() <= 3_000.).then_some(()));
    let took = next_runs(&mut [&mut one, &mut two], &service, pressed);
    println!("next battle {took:.1} s after the last press, {:.1} s after the end", ended.elapsed().as_secs_f32());
    assert!((2.5..6.5).contains(&took), "{took}");
    assert!(service.log().contains("every player is ready"));
    // A 2004 battle, loaded during the results like a 2005 one: a player joins it and is welcomed.
    let mut again = service.join(&mut []);
    until(10, &mut [&mut again], &service, "the welcome", |p| p[0].last("welcome").map(|_| ()));
    let stale = again.token.clone();
    again.send(json!({"type": "next-battle", "match": stale}));
    let calm = Instant::now();
    until(5, &mut [&mut again], &service, "a second in", |_| (calm.elapsed() > Duration::from_secs(1)).then_some(()));
    assert!(again.last("match").is_none() && again.last("next-battle").is_none(), "nothing of the old results reaches the new battle");
}

#[test]
fn a_player_who_leaves_is_not_waited_for_and_without_presses_the_wait_is_ten_seconds() {
    let service = Service::start("leaves", &[YARD, YARD]);
    let mut one = service.join(&mut []);
    let mut two = service.join(&mut [&mut one]);
    results(&mut [&mut one, &mut two], &service, 2);
    one.press();
    until(5, &mut [&mut one, &mut two], &service, "the first press", |p| (p[1].tally() == Some((1, 2))).then_some(()));
    two.link.close(0, b"leaving");
    let left = Instant::now();
    let took = next_runs(&mut [&mut one, &mut two], &service, left);
    assert!((2.5..6.5).contains(&took), "{took}");
    // The next battle's results, pressed by nobody.
    let mut one = service.join(&mut []);
    let ended = results(&mut [&mut one], &service, 1);
    let took = next_runs(&mut [&mut one], &service, ended);
    println!("next battle {took:.1} s after the end with nobody pressing");
    assert!((9.5..13.).contains(&took), "{took}");
}

#[test]
fn the_operators_skip_during_the_results_is_next_for_everyone() {
    let service = Service::start("skip", &[YARD, YARD]);
    let mut one = service.join(&mut []);
    let ended = results(&mut [&mut one], &service, 1);
    let ask = |step: &str, seen: &str| operator_request(&service.dir, &json!({"action": "change-battle", "step": step, "match": seen}), service.admin);
    assert!(ask("skip", "0123456789abcdef0123456789abcdef").is_err(), "for another battle");
    assert!(ask("restart", &one.token).is_err(), "the battle is over");
    assert_eq!(ask("skip", &one.token).unwrap()["ok"], true);
    let took = next_runs(&mut [&mut one], &service, ended);
    assert!((2.5..7.).contains(&took), "{took}");
}

#[test]
fn a_press_accepted_before_a_load_failure_is_kept_for_the_replacement() {
    use bfe_server::{next_battle::Tally, udp_server::UdpGameServer};

    let mut server = UdpGameServer::bind(
        0, Some("127.0.0.1"), Identity::generate().unwrap(), 1, 1, 100_000, String::new(), String::new(),
    ).unwrap();
    let mut tally = Tally::new("broken", [("player".into(), 1)].into_iter());
    assert!(tally.press("player", 1, "broken"));
    server.next_battle = Some(tally);
    server.await_next_battle("replacement");
    let kept = server.next_battle.unwrap();
    assert!(kept.everyone());
    let message = kept.message("player", 3000.);
    assert_eq!(message["match"], "replacement");
    assert_eq!(message["pressed"], true);
}

#[test]
fn a_next_battle_that_does_not_load_gives_way_to_the_one_after_it() {
    let service = Service::start("broken", &[YARD, "swbf1/nab2:rep:conquest", YARD]);
    let mut one = service.join(&mut []);
    // The map breaks while the battle before it is played.
    std::fs::write(service.dir.join("content/maps/nab2/map.json"), "{").unwrap();
    let ended = results(&mut [&mut one], &service, 1);
    let pressed = one.last("next-battle").unwrap()["match"].clone();
    one.send(json!({"type": "next-battle", "match": pressed}));
    until(10, &mut [&mut one], &service, "another battle", |p| {
        (p[0].announced("swbf2/yard") && p[0].last("next-battle")?["match"] == p[0].next()).then_some(())
    });
    // The load can fail before the press reaches the server. Only press for
    // the replacement if the first press was stale. If the server already
    // shortened the wait for that press, the replacement must keep it.
    if pressed != one.next() && one.tally() == Some((0, 1)) {
        assert!(!service.log().contains("every player is ready"), "lost an accepted press");
        one.press();
    }
    until(5, &mut [&mut one], &service, "the press kept", |p| {
        let tally = p[0].last("next-battle")?;
        (tally["match"] == p[0].next() && tally["pressed"] == true && p[0].tally() == Some((1, 1))).then_some(())
    });
    let took = next_runs(&mut [&mut one], &service, ended);
    println!("the battle after a broken one {took:.1} s after the end");
    assert!(took < 13., "{took}");
    let mut again = service.join(&mut []);
    until(10, &mut [&mut again], &service, "the welcome", |p| p[0].last("welcome").map(|_| ()));
}

#[test]
fn a_broken_later_entry_does_not_keep_the_battle_in_its_place_from_loading() {
    let service = Service::start("later", &[YARD, "swbf2/yard:gcw:eli"]);
    let mut one = service.join(&mut []);
    // The next battle's mission is gone. The one played instead is followed by it again.
    std::fs::remove_file(service.dir.join("content/swbf2/.content/maps/yard/scripts/gcw-eli.json")).unwrap();
    let ended = results(&mut [&mut one], &service, 1);
    until(10, &mut [&mut one], &service, "another battle", |p| {
        let query = p[0].last("match")?["query"].as_str()?;
        (bfe_content::mission::Query::parse(query).get("side") == "rep").then_some(())
    });
    let took = next_runs(&mut [&mut one], &service, ended);
    assert!((9.5..13.).contains(&took), "{took}");
}

#[test]
fn an_online_restart_can_reuse_the_port_after_every_battle_failed() {
    let service = Service::with_settings("all-broken", &[YARD, YARD], ServerConfig {
        online_notice_accepted: true,
        honor_global_bans: false,
        relay_policy: "never".into(),
        rotation_delay_ms: Some(3_000),
        ..Default::default()
    });
    let mut player = service.join(&mut []);
    let root = bfe_family::GameFamily::Swbf2.content_dir(&service.dir.join("content"));
    std::fs::write(root.join("maps/yard/map.json"), "{").unwrap();
    results(&mut [&mut player], &service, 1);
    until(15, &mut [&mut player], &service, "admission failure", |_| {
        service.log().contains("battle rotation admission failed").then_some(())
    });
    assert!(service.log().contains("Online server identity"));
    assert!(service.log().matches("the next battle did not load").count() <= 2);
    common::invented_mission(&root, &["cw", "gcw"]);
    operator_request(&service.dir, &json!({"action":"restart"}), service.admin).unwrap();
    let mut again = service.join(&mut []);
    until(5, &mut [&mut again], &service, "a fresh welcome", |p| p[0].last("welcome").map(|_| ()));
}

/// Not a check: the time from a battle's end to both players in the next one, and the server's
/// memory and pace meanwhile, on real prepared data. `BFE_MEASURE` names the rotation (commas),
/// `BFE_MEASURE_PRESS` how many of the two press NEXT, `BFE_MEASURE_BINARY` another server's.
#[test]
#[ignore = "measures a server on prepared data"]
fn the_wait_between_real_battles_is_measured() {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let rotation = var("BFE_MEASURE");
    let entries: Vec<&str> = rotation.split(',').collect();
    let press: usize = var("BFE_MEASURE_PRESS").parse().unwrap_or(0);
    let binary = std::env::var_os("BFE_MEASURE_BINARY").unwrap_or_else(|| env!("CARGO_BIN_EXE_bfeserver").into());
    let dir = std::env::temp_dir().join(format!("bfe-next-measured-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let service = Service::run(dir, var("BFE_CONTENT_DIR").as_ref(), &entries, ServerConfig {
        mode_rules: bfe_server::config::ModeRules { hero_assault_score: Some(2), conquest_timer: Some(1), ..Default::default() },
        ..Default::default()
    }, &binary);
    let memory = |line: &str| {
        let status = std::fs::read_to_string(format!("/proc/{}/status", service.child.id())).unwrap_or_default();
        status.lines().find_map(|text| text.strip_prefix(line)?.split_whitespace().next()?.parse::<u32>().ok()).unwrap_or(0) / 1024
    };
    let tick = || operator_request(&service.dir, &json!({"action": "status"}), service.admin).ok().and_then(|s| s["tick"].as_u64());
    let mut turns = 0;
    let rounds: u32 = var("BFE_MEASURE_ROUNDS").parse().unwrap_or(3);
    let mut one = service.join_within(120, &mut []);
    while turns < rounds {
        let mut two = service.join_within(120, &mut [&mut one]);
        until(3000, &mut [&mut one, &mut two], &service, "the end", |p| p.iter().all(|p| p.last("match").is_some()).then_some(()));
        let ended = Instant::now();
        let (before, first) = (memory("VmRSS:"), tick());
        until(9, &mut [&mut one, &mut two], &service, "a moment", |_| (ended.elapsed() > Duration::from_millis(500)).then_some(()));
        if press > 0 { one.press(); }
        if press > 1 { two.press(); }
        // The pace of the results: ticks in the seconds after the end.
        until(9, &mut [&mut one, &mut two], &service, "three seconds", |_| (ended.elapsed() > Duration::from_secs(3)).then_some(()));
        let pace = tick().zip(first).map(|(now, then)| (now.saturating_sub(then)) as f32 / ended.elapsed().as_secs_f32());
        let token = one.next();
        let mut most = 0;
        until(200, &mut [&mut one, &mut two], &service, "the next battle", |_| {
            most = most.max(memory("VmRSS:"));
            service.info().filter(|info| info.get("state").is_none() && info["query"].as_str().unwrap().contains(&token))
        });
        let ran = ended.elapsed().as_secs_f32();
        one = service.join_within(20, &mut []);
        let mut other = service.join_within(20, &mut [&mut one]);
        until(20, &mut [&mut one, &mut other], &service, "both welcomed", |p| p.iter().all(|p| p.last("welcome").is_some()).then_some(()));
        println!("measured {}: next battle runs {ran:.1} s after the end, both in it at {:.1} s; memory {before} MiB at the end, {most} at most, {} after; {:.0} ticks a second in the results",
            entries[turns as usize % entries.len()], ended.elapsed().as_secs_f32(), memory("VmRSS:"), pace.unwrap_or(0.));
        other.link.close(0, b"leaving");
        turns += 1;
    }
    println!("{}", service.log());
}

const DUEL: &str = "swbf2/yard:gcw:eli";
const FIRST: &str = "swbf1/nab2:rep:conquest";

/// A server that lets the players vote.
fn voting(name: &str, rotation: &[&str]) -> Service {
    Service::with_settings(name, rotation, ServerConfig { map_vote: bfe_online::vote::MapVote::Both, ..Default::default() })
}

/// Until all `players` have the cards of set `set`; when they had.
fn ballot(players: &mut [&mut Player], service: &Service, set: u32) -> Instant {
    until(20, players, service, "the ballot", |players| players.iter().all(|p| p.last("map-ballot").is_some_and(|b| b["vote"]["set"] == set)).then_some(()));
    Instant::now()
}

impl Player {
    /// The ID of the card whose battle contains `part`.
    fn card(&self, part: &str) -> u32 {
        self.told.iter().rev().find_map(|(_, m)| m["vote"]["offer"]["cards"].as_array()).unwrap().iter()
            .find(|card| card["battle"].as_str().unwrap().contains(part)).unwrap_or_else(|| panic!("no card for {part}"))["id"].as_u64().unwrap() as u32
    }

    fn vote(&mut self, set: u32, serial: u32, choice: Value) {
        let round = self.token.clone();
        self.send(json!({"type": "map-vote", "vote": {"round": round, "set": set, "serial": serial, "choice": choice}}));
    }

    fn announced(&self, part: &str) -> bool {
        self.last("match").is_some_and(|m| m["query"].as_str().unwrap().contains(part))
    }
}

#[test]
fn a_vote_is_short_and_its_winner_comes_without_a_second_wait() {
    let service = voting("vote", &[YARD, FIRST, DUEL]);
    let mut one = service.join(&mut []);
    let mut two = service.join(&mut [&mut one]);
    // Someone who comes in between the end and the first cards is not turned away.
    until(20, &mut [&mut one, &mut two], &service, "the end", |_| service.log().contains("battle ended").then_some(()));
    let ended = Instant::now();
    until(5, &mut [&mut one, &mut two], &service, "a moment", |_| (ended.elapsed() > Duration::from_millis(500)).then_some(()));
    assert!(one.last("map-ballot").is_none(), "the result comes first");
    let mut early = service.join_as(&service.info().unwrap());
    let opened = ballot(&mut [&mut one, &mut two, &mut early], &service, 1);
    assert!(one.last("match").is_none() && one.last("next-battle").is_none(), "no NEXT and nothing announced while they vote");
    let choice = json!({"entry": one.card("side=all")});
    // A flood of one player's, for old sets, unknown cards and with old serials: one vote.
    for serial in 1..60 { one.vote(1, serial, choice.clone()); }
    one.vote(2, 99, json!("other"));
    one.vote(1, 99, json!({"entry": 4_000_000}));
    one.vote(1, 3, json!("again"));
    one.send(json!({"type": "map-vote", "vote": "x"}));
    two.vote(1, 1, choice.clone());
    // Someone who comes in now may vote, and neither he nor his vote holds the others up.
    let mut late = service.join_as(&service.info().unwrap());
    until(5, &mut [&mut one, &mut two, &mut late, &mut early], &service, "both votes", |p| {
        let seen = &p[1].last("map-ballot")?["vote"];
        (seen["counts"]["votes"].as_array()?.iter().filter_map(Value::as_f64).sum::<f64>() == 2. && seen["left"].as_f64()? <= 2_000.).then_some(())
    });
    until(5, &mut [&mut one, &mut two, &mut late, &mut early], &service, "the winner", |p| p.iter().all(|p| p.announced("side=all")).then_some(()));
    let decided = opened.elapsed().as_secs_f32();
    assert!(decided < 4., "two seconds to change one's mind, then the winner: {decided}");
    for player in [&one, &two] {
        assert_eq!(player.told.iter().filter(|(_, m)| m["type"] == "match").count(), 1, "one announcement");
        assert_eq!(player.last("match").unwrap()["delayMs"], 3000);
        assert!(player.last("next-battle").is_none(), "no NEXT after a vote");
    }
    let took = next_runs(&mut [&mut one, &mut two], &service, opened);
    println!("voted battle {took:.1} s after the ballot opened");
    assert!(took < 9., "{took}");
    // The rotation goes on after the voted battle, and its results have a vote again.
    let mut again = service.join(&mut []);
    ballot(&mut [&mut again], &service, 1);
    until(12, &mut [&mut again], &service, "the battle after the voted one", |p| p[0].announced("side=rep").then_some(()));
    assert!(again.last("match").unwrap()["query"].as_str().unwrap().contains("map=swbf2/yard"));
}

#[test]
fn a_vote_nobody_answers_takes_about_as_long_as_the_results_do() {
    let service = voting("silent", &[YARD, DUEL]);
    let mut one = service.join(&mut []);
    let mut two = service.join(&mut [&mut one]);
    let opened = ballot(&mut [&mut one, &mut two], &service, 1);
    // One answers. The other leaves: he is not waited for.
    one.vote(1, 1, json!("abstain"));
    two.link.close(0, b"leaving");
    until(5, &mut [&mut one, &mut two], &service, "the shorter clock", |p| (p[0].last("map-ballot")?["vote"]["left"].as_f64()? <= 2_000.).then_some(()));
    let took = next_runs_after_vote(&mut one, &service, opened);
    assert!(took < 9., "{took}");
    let mut one = service.join(&mut []);
    let opened = ballot(&mut [&mut one], &service, 1);
    let took = next_runs_after_vote(&mut one, &service, opened);
    println!("unanswered vote: next battle {took:.1} s after the ballot opened");
    assert!((8.5..12.).contains(&took), "six seconds and three: {took}");
}

fn next_runs_after_vote(player: &mut Player, service: &Service, from: Instant) -> f32 {
    until(15, &mut [&mut *player], service, "the announcement", |p| p[0].last("match").map(|_| ()));
    next_runs(&mut [player], service, from)
}

#[test]
fn a_voted_battle_that_is_gone_or_refused_gives_way_and_the_rotation_goes_on() {
    // The schedule's next battle has its own rule, which it must be started with as the replacement.
    let rotation = [YARD, "swbf2/yard:cw:con", FIRST, "swbf2/field:cw:duel"];
    let config = ServerConfig::from_json_value(&json!({"rotation": rotation, "mapVote": "both",
        "rotationScenarios": {"swbf2/yard:cw:con": [{"id": 7, "label": "Patrol", "heroes": false}]}})).unwrap();
    for refused in [false, true] {
        let dir = std::env::temp_dir().join(format!("bfe-next-battle-voted-{refused}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = common::minimal_content_dir(&dir);
        let later = bfe_family::GameFamily::Swbf2.content_dir(&root);
        // A map which is all there as the preparation wrote it. Only the loading world finds its class unreadable.
        common::invented_battle_rolling(&later, 25, false);
        std::fs::rename(later.join("maps/yard"), later.join("maps/field")).unwrap();
        std::fs::rename(later.join("sides/rep"), later.join("sides/odd")).unwrap();
        let field = later.join("maps/field/map.json");
        let mut broken: Value = serde_json::from_slice(&std::fs::read(&field).unwrap()).unwrap();
        broken["name"] = json!("field");
        broken["missions"] = json!({"field_duel": {"legacyFixture": true, "mode": "duel", "era": "cw", "layers": [], "sides": {"odd": []}}});
        std::fs::write(field, broken.to_string()).unwrap();
        common::invented_mission(&later, &["cw", "gcw"]);
        let (map, scripts) = (later.join("maps/yard/map.json"), later.join("maps/yard/scripts"));
        let mut yard: Value = serde_json::from_slice(&std::fs::read(&map).unwrap()).unwrap();
        // The same script once more, as a Conquest mission.
        let conquest = |text: String| serde_json::from_str::<Value>(&text.replace("belfry_cw", "belfry_con").replace("cw-eli", "cw-con")).unwrap();
        let mut script = conquest(std::fs::read_to_string(scripts.join("cw-eli.json")).unwrap());
        script["mode"] = json!("con");
        std::fs::write(scripts.join("cw-con.json"), script.to_string()).unwrap();
        let mut mission = conquest(yard["missions"]["belfry_cw"].to_string());
        mission["mode"] = json!("con");
        yard["missions"]["belfry_con"] = mission;
        std::fs::write(&map, yard.to_string()).unwrap();
        let service = Service::run(dir, &root, &rotation, ServerConfig {
            ai: "off".into(),
            mode_rules: short_battle(),
            map_vote: config.map_vote, scenarios: config.scenarios.clone(), ..Default::default()
        }, env!("CARGO_BIN_EXE_bfeserver").as_ref());
        let saved = std::fs::read(bfe_server::config::config_path_in(&service.dir)).unwrap();
        let mut one = service.join(&mut []);
        let opened = ballot(&mut [&mut one], &service, 1);
        let choice = json!({"entry": one.card(if refused { "map=swbf2/field" } else { "map=nab2" })});
        one.vote(1, 1, choice);
        until(5, &mut [&mut one], &service, "the vote", |p| (p[0].last("map-ballot")?["vote"]["left"].as_f64()? <= 2_000.).then_some(()));
        if !refused { std::fs::remove_file(service.dir.join("content/maps/nab2/map.json")).unwrap(); }
        until(12, &mut [&mut one], &service, "the scheduled battle in its place", |p| p[0].announced("mode=con").then_some(()));
        assert_eq!(service.log().contains("did not load during the results"), refused, "{}", service.log());
        let replaced = one.last("match").unwrap();
        assert!(replaced["query"].as_str().unwrap().contains("heroes=0"), "{replaced}");
        assert_eq!(replaced["scenario"]["label"], "Patrol");
        let took = next_runs(&mut [&mut one], &service, opened);
        println!("voted battle {}: the scheduled one runs {took:.1} s after the ballot opened", if refused { "refused" } else { "gone" });
        assert!(took < 14., "{took}");
        // Players get in, and the rotation stands on that battle's slot.
        let mut again = service.join(&mut []);
        until(10, &mut [&mut again], &service, "the welcome", |p| p[0].last("welcome").map(|_| ()));
        let status = operator_request(&service.dir, &json!({"action": "status"}), service.admin).unwrap();
        assert_eq!(status["battle"]["entry"], "swbf2/yard:cw:con", "{status}");
        assert_eq!(status["battle"]["next"], FIRST, "{status}");
        assert_eq!(std::fs::read(bfe_server::config::config_path_in(&service.dir)).unwrap(), saved, "the saved playlist is untouched");
    }
}

#[test]
fn the_operators_skip_ends_a_vote_with_the_choice_so_far_and_a_restart_overrides_it() {
    let service = voting("vote-skip", &[YARD, FIRST, DUEL]);
    let mut one = service.join(&mut []);
    let mut two = service.join(&mut [&mut one]);
    let ask = |step: &str, seen: &str| operator_request(&service.dir, &json!({"action": "change-battle", "step": step, "match": seen}), service.admin);
    let opened = ballot(&mut [&mut one, &mut two], &service, 1);
    let choice = json!({"entry": one.card("side=all")});
    one.vote(1, 1, choice);
    until(5, &mut [&mut one, &mut two], &service, "the vote", |p| (p[1].last("map-ballot")?["vote"]["counts"]["votes"].as_array()?.iter().any(|n| n == 1)).then_some(()));
    assert!(ask("restart", &one.token).is_err(), "the battle is over");
    assert_eq!(ask("skip", &one.token).unwrap()["ok"], true);
    until(3, &mut [&mut one, &mut two], &service, "the choice so far", |p| p.iter().all(|player| player.announced("side=all")).then_some(()));
    assert!(opened.elapsed() < Duration::from_secs(3), "{:?}", opened.elapsed());
    next_runs(&mut [&mut one, &mut two], &service, opened);
    // The next vote, which the operator's restart of the battle ends.
    let mut one = service.join(&mut []);
    ballot(&mut [&mut one], &service, 1);
    operator_request(&service.dir, &json!({"action": "restart"}), service.admin).unwrap();
    until(3, &mut [&mut one], &service, "the restart", |p| p[0].announced("side=all").then_some(()));
    assert_eq!(one.last("match").unwrap()["delayMs"], 3000);
    next_runs(&mut [&mut one], &service, Instant::now());
}

#[test]
fn an_empty_server_with_voting_keeps_the_ordinary_wait() {
    let service = voting("vote-empty", &[YARD, DUEL]);
    let first = until(20, &mut [], &service, "a battle", |_| service.info())["query"].as_str().unwrap().to_string();
    until(30, &mut [], &service, "the next one", |_| service.info().filter(|i| i.get("state").is_none() && i.get("next").is_none() && i["query"] != first.as_str()));
    assert!(service.log().contains("delayMs=10000"), "{}", service.log());
}
