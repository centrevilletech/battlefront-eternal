//! Local dedicated server orchestrator.

use crate::browser_info::{browser_info, map_names_for, BrowserInfo};
use crate::config::{check_state_budget, ServerConfig};
use crate::identity::ServerIdentity;
use crate::lan::LanDiscoveryResponder;
use crate::udp_server::{UdpGameServer, WorldPeerEvent};
use crate::world_worker::{FaultWatch, NativeWorldHost};
use bfe_sim::abi::context_step::Publication;
use bfe_transport::crypto::random;
use bfe_transport::layout::{close_code, network_contract};
use serde_json::{json, Map, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Fixed 60 Hz simulation step interval (`1 / 60` s = `16,666,667` ns).
const TICK_DURATION: Duration = Duration::from_nanos(16_666_667);

/// Control commands sent from the main/operator thread to the 60 Hz world tick thread.
pub enum WorldCommand {
    /// Remove a kicked or disconnected player from `NativeWorldHost` (`leave(client)`).
    RemovePlayer(String),
    /// Enqueue a recorded `Publication` frame for deterministic transport/wire testing.
    PushPublication(Publication),
}

/// What the world thread's loop shares with the service, handed to it once
/// the service's sockets and listings exist.
struct WorldLoop {
    udp_c: Arc<Mutex<UdpGameServer>>,
    info_c: Arc<RwLock<Value>>,
    tick_c: Arc<AtomicU64>,
    health_tick_c: Arc<AtomicU32>,
    waiting_c: Arc<AtomicBool>,
    finished_c: Arc<AtomicBool>,
    world_ticks_c: Arc<WorldTickCounters>,
    stop_c: Arc<AtomicBool>,
    world_rx: mpsc::Receiver<WorldCommand>,
    server_id: String,
    server_name: String,
    content_for_tick: String,
    rotation: Vec<String>,
    auto_spawn: bool,
    auto_assign_teams: bool,
    browser_c: BrowserInfo,
    is_banned: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    max_players: usize,
    actual_port: u16,
    /// The host's Min Players to Start (0: at once).
    min_players: usize,
    /// The host's hold on the first bot spawn (`botHold`).
    bot_hold: BotHoldSettings,
    record_to: Option<std::path::PathBuf>,
    manage_replays: bool,
    show_names: bool,
}

/// The game's words to a player whose battle waits for more players.
pub const WAITING_FOR_PLAYERS: &str = "Waiting for players ...";

/// The host's hold on a battle's first bot spawn (`botHold` in `config.json`), so players can
/// load in and choose a class before any bot is on the field: until the first player asks to
/// spawn, or a set time on from the first player in for everyone to choose. Its longest wait
/// bounds both: a battle nobody joins starts without a player once it is over, so an empty
/// server's playlist keeps rotating, and so does one whose player never leaves the class
/// screen. Off, the default, holds nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BotHold {
    Off,
    FirstPlayer,
    Countdown(u32),
}

#[derive(Clone, Copy)]
struct BotHoldSettings {
    mode: BotHold,
    longest: Duration,
}

impl BotHoldSettings {
    fn of(config: &ServerConfig) -> Self {
        let mode = match config.bot_hold.as_str() {
            "firstPlayer" => BotHold::FirstPlayer,
            "countdown" => BotHold::Countdown(config.bot_hold_seconds.clamp(1, 60)),
            _ => BotHold::Off,
        };
        Self { mode, longest: Duration::from_secs(config.bot_hold_max_seconds.clamp(10, 3600).into()) }
    }
}

/// The host's "Min Players to Start" and bot hold for one battle: while either waits, the
/// battle's world does not advance (no clock, no bots, no timers, no tickets, posts or flags),
/// and once it has started it runs on whoever leaves. Every battle of the playlist starts the
/// same way, as the game's dedicated host checks again at each map. Players who are in while
/// it waits are told so, in the game's own words or with the countdown's seconds left, as a
/// server message every client shows. A late join or a respawn never holds a started battle.
struct StartHold {
    min: usize,
    hold: BotHoldSettings,
    started: bool,
    /// This battle's first interval: the bot hold's longest wait runs from it.
    born: Option<Instant>,
    /// When the first player who will play was in; his leaving does not restart it.
    first_in: Option<Instant>,
    /// The waiting line each player was last sent, so a changed line only is sent again.
    told: std::collections::BTreeMap<String, String>,
}

impl StartHold {
    fn new(min: usize, hold: BotHoldSettings) -> Self {
        Self { started: min == 0 && hold.mode == BotHold::Off, min, hold, born: None, first_in: None, told: Default::default() }
    }

    /// Whether the players in are sent the standing battle while it waits (the bot hold), so they
    /// can choose; Min Players to Start alone sends nothing, as the game's.
    fn shows(&self) -> bool {
        self.hold.mode != BotHold::Off
    }

    /// Whether every start condition is met with `playing` players in at `now`, one of whom has
    /// `asked` to spawn or not. The longest wait releases a held battle even with nobody in, and
    /// even below Min Players to Start: it is the host's own bound on how long either wait may
    /// last. It runs again from the first player in, so he gets all of his time to choose.
    fn ready(&mut self, playing: usize, asked: bool, now: Instant) -> bool {
        let born = *self.born.get_or_insert(now);
        if playing > 0 && self.first_in.is_none() {
            self.first_in = Some(now);
        }
        if self.shows() && now.saturating_duration_since(self.first_in.unwrap_or(born)) >= self.hold.longest {
            return true;
        }
        playing >= self.min && match self.hold.mode {
            BotHold::Off => true,
            BotHold::FirstPlayer => playing > 0 && asked,
            BotHold::Countdown(seconds) => self.first_in
                .is_some_and(|from| now.saturating_duration_since(from) >= Duration::from_secs(seconds.into())),
        }
    }

    /// The line for a player who is in while the battle waits: the countdown's whole seconds
    /// left while it runs, what starts the battle once enough players are in, else the game's
    /// waiting words.
    fn line(&self, playing: usize, now: Instant) -> String {
        match (self.hold.mode, self.first_in) {
            (BotHold::Countdown(seconds), Some(from)) => {
                let left = Duration::from_secs(seconds.into()).saturating_sub(now.saturating_duration_since(from));
                match left.as_millis().div_ceil(1000) {
                    0 => WAITING_FOR_PLAYERS.to_string(),
                    1 => "Battle starts in 1 second ...".to_string(),
                    whole => format!("Battle starts in {whole} seconds ..."),
                }
            }
            (BotHold::FirstPlayer, _) if playing >= self.min => "Spawn to start the battle ...".to_string(),
            _ => WAITING_FOR_PLAYERS.to_string(),
        }
    }

    /// Whether the world waits this tick. A player counts once in the battle: welcomed and started
    /// (the client's `start` after its welcome, so the battle's first messages never reach a client
    /// still taking its join); players sitting a 2005 battle out are not in it, and a player who
    /// only watches never releases the hold.
    fn waits(&mut self, u: &mut UdpGameServer, world: &NativeWorldHost, now: Instant) -> bool {
        if self.started {
            return false;
        }
        let playing: Vec<String> = u
            .peers
            .iter()
            .filter(|(_, p)| !p.watching && p.sitting_out.is_none() && p.session.started)
            .map(|(id, _)| id.clone())
            .collect();
        let asked = self.hold.mode == BotHold::FirstPlayer && playing.iter().any(|id| world.spawn_asked(id));
        if self.ready(playing.len(), asked, now) {
            self.started = true;
            eprintln!("battle starts with {} players in", playing.len());
            if self.shows() {
                // Its players were sent the battle while it waited, so they are told the wait is over.
                let mut line = server_message("The battle has started.");
                line["waiting"] = Value::Bool(false);
                for id in self.told.keys() { u.send_events(id, &line); }
            }
            return false;
        }
        if self.told.is_empty() && !playing.is_empty() && playing.len() < self.min {
            eprintln!("battle waits: {} of the {} players it needs are in", playing.len(), self.min);
        }
        let words = self.line(playing.len(), now);
        for id in playing {
            if self.told.get(&id) != Some(&words) {
                // Marked as the waiting line: a client of this version shows it in the middle of
                // the screen until the battle starts; every client shows it as a server line.
                let mut line = server_message(&words);
                line["waiting"] = Value::Bool(true);
                if self.shows() { line["held"] = Value::Bool(true); }
                u.send_events(&id, &line);
                self.told.insert(id, words.clone());
            }
        }
        true
    }
}

/// A line from the server to its players, as the operator's announcements are sent.
fn server_message(text: &str) -> Value {
    // A longer message makes the client reject the whole event. Count
    // UTF-16 units as the receiver does, stopping at a character boundary.
    const CHAT_UNITS: usize = 240;
    let mut units = 0;
    let end = text.char_indices().find_map(|(at, c)| {
        units += c.len_utf16();
        (units > CHAT_UNITS).then_some(at)
    }).unwrap_or(text.len());
    let text = &text[..end];
    json!({"type": "chat", "sender": "Server", "text": text, "team": false, "admin": true})
}

#[test]
fn operator_announcement_fits_the_chat_receiver_at_the_character_limit() {
    // The operator counts characters. The chat receiver counts UTF-16 units.
    const CHAT_LIMIT: usize = 240;
    let prefix = "a".repeat(CHAT_LIMIT - 1);
    let text = format!("{prefix}\u{1f600}");
    assert_eq!(text.chars().count(), CHAT_LIMIT);
    let line = server_message(&text);
    assert_eq!(line["text"].as_str(), Some(prefix.as_str()));
    let exact = format!("{}😀", "a".repeat(CHAT_LIMIT - 2));
    assert_eq!(server_message(&exact)["text"], exact);
    assert_eq!(server_message(&format!("{exact}!"))["text"], exact);
}

/// Generates a 16-byte (32-hex) random `match` token (`randomBytes(16).toString('hex')`).
///
/// The `match` token is appended to the battle query (`&match=<32-hex>`) so clients rotating into a
/// new battle can probe `matchProbe` over WebSocket signaling and verify `matchReady` before joining.
pub fn random_match_hex() -> String {
    let bytes = random::<16>().unwrap_or([0xaa; 16]);
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Appends or replaces `&match=<match_token>` on a battle query string (`battleQuery`).
pub fn with_match_param(query: &str, match_token: &str) -> String {
    let base = query.trim_start_matches('?');
    let mut pairs: Vec<String> = base
        .split('&')
        .filter(|s| !s.is_empty() && !s.starts_with("match="))
        .map(str::to_string)
        .collect();
    pairs.push(format!("match={match_token}"));
    format!("?{}", pairs.join("&"))
}

// Native authority outcomes stay separate from the publication clock: an
// accepted clock advance can still refuse an owner phase. Operator metrics
// read these counters on demand, without allocating on the tick path.
#[derive(Default)]
struct WorldTickCounters {
    attempted: AtomicU64,
    refused: AtomicU64,
    errors: AtomicU64,
    distant: std::sync::atomic::AtomicU32,
    suppressed: std::sync::atomic::AtomicU32,
    recording: AtomicBool,
    requested: AtomicBool,
}

impl WorldTickCounters {
    fn can_retry(&self, context: &bfe_sim::abi::context::Context, error: &str, already_logged: bool) -> bool {
        if error == "native world refused authoritative tick" {
            self.refused.fetch_add(1, Ordering::Relaxed);
        } else {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
        if !already_logged || context.is_poisoned() {
            eprintln!("authoritative world tick failed: {error}");
        }
        // A poisoned world rejects every later tick and admission. Exit the
        // battle loop so BattleReadiness drops and the service replaces it.
        !context.is_poisoned()
    }

    fn observe(&self, w: &NativeWorldHost, recording: bool) {
        self.recording.store(recording, Ordering::Relaxed);
        if !w.tick.is_multiple_of(60) { return; }
        if let Ok(Some((distant, suppressed))) = w.context.owned(|world| world.distance_totals(w.publication_session)) {
            self.distant.store(distant, Ordering::Relaxed);
            self.suppressed.store(suppressed, Ordering::Relaxed);
        }
    }
}

/// The game port of a running service: its UDP game socket and its `/info` route. One battle
/// hands it to the next (`LocalDedicatedServer::hand_over`), so the port stays open across a battle
/// change: a join arriving in between waits in the socket queue instead of meeting a closed port (a
/// reset or "port unreachable" at the client), and `/info` answers throughout (see [`InfoRoute`]).
pub struct GamePort {
    udp: Arc<Mutex<UdpGameServer>>,
    info: InfoRoute,
}

/// The `/info` route of a game port: a thread answering with whatever answer it is pointed at. A
/// running battle points it at its own answer; at a battle change the route goes with the port to the
/// next battle and answers through that battle's load (a map load took about 11 s on a busy server)
/// with the last battle's answer in its loading state ([`loading_info`]), until the next battle runs
/// and points it at its own answer. Dropped, it stops its thread (the listener closes with it).
pub struct InfoRoute {
    current: Arc<RwLock<Arc<RwLock<Value>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl InfoRoute {
    fn start(listener: TcpListener, answer: &Arc<RwLock<Value>>) -> Self {
        let current = Arc::new(RwLock::new(Arc::clone(answer)));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = start_info_http_listener(listener, Arc::clone(&current), Arc::clone(&stop));
        Self { current, stop, thread: Some(thread) }
    }

    /// Answer with `answer` from now on (a battle's own, which its world loop keeps current).
    fn serve(&self, answer: &Arc<RwLock<Value>>) {
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = Arc::clone(answer);
    }

    /// The answer given now.
    fn answer(&self) -> Value {
        let current = Arc::clone(&self.current.read().unwrap_or_else(|e| e.into_inner()));
        let answer = current.read().unwrap_or_else(|e| e.into_inner()).clone();
        answer
    }

    /// Answer with `answer` in its loading state while the battle `next` (a query, when known) loads.
    fn loading(&self, answer: Value, next: Option<&str>) {
        self.serve(&Arc::new(RwLock::new(loading_info(answer, next))));
    }
}

impl Drop for InfoRoute {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A server's last `/info` answer while its next battle loads: the same fields, and
/// `"state": "loading"`; with the loading battle's query known, `next` names it (in place of the
/// battle the end table announced: an operator's switch can load another) and `loadingMap` its map.
/// A client joining waits while `next` is there, as it does at the end table, and a client of this
/// build also while the state is loading; a ready server's answer has no `state`.
pub fn loading_info(mut answer: Value, next: Option<&str>) -> Value {
    if let Some(fields) = answer.as_object_mut() {
        fields.insert("state".to_string(), json!("loading"));
        if let Some(query) = next {
            fields.insert("next".to_string(), json!({"query": query, "delayMs": 0}));
            let map = bfe_content::mission::Query::parse(query).get("map").to_string();
            if !map.is_empty() {
                fields.insert("loadingMap".to_string(), json!(map));
            }
        }
    }
    answer
}

/// Running local dedicated server instance (`export async function startLocalServer`).
pub struct LocalDedicatedServer {
    pub family: bfe_family::GameFamily,
    pub id: String,
    pub port: u16,
    pub query: String,
    pub content: String,
    pub fingerprint: String,
    /// `true` if and only if the world thread is running AND `NativeWorldHost` admitted a real
    /// world via `Context::world_admit` (`multiplayerReady` on `/healthz`).
    pub ready: Arc<AtomicBool>,
    /// Current 60 Hz simulation tick (`tick`).
    pub tick: Arc<AtomicU64>,
    /// Live 60 Hz world-loop tick reported on `/healthz`: advances with the world and also while
    /// the battle loop waits for Min Players to Start, and stops if the loop hangs or stepping fails.
    pub health_tick: Arc<AtomicU32>,
    /// Whether the battle is waiting for players (Min Players to Start or bot hold).
    pub waiting: Arc<AtomicBool>,
    /// The active battle has finished; the service keeps its end table alive
    /// until the announced rotation deadline, then replaces this host.
    pub finished: Arc<AtomicBool>,
    world_ticks: Arc<WorldTickCounters>,
    info_snapshot: Arc<RwLock<Value>>,
    pub udp: Arc<Mutex<UdpGameServer>>,
    world_tx: Sender<WorldCommand>,
    /// The `/info` route, passed on by `hand_over` (None after it).
    info_route: Option<InfoRoute>,
    lan: Option<LanDiscoveryResponder>,
    tick_stop: Arc<AtomicBool>,
    tick_thread: Option<JoinHandle<()>>,
    /// The battle's hold on the composed root it is played from (none for an unmodded one): kept
    /// while the battle runs, so no trim or prune takes it away.
    root_hold: Option<bfe_content::mods::OverlayHold>,
}

// Leaving the battle thread invalidates readiness, including during unwinding.
struct BattleReadiness<'a>(&'a AtomicBool);

impl Drop for BattleReadiness<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

// Records one completed 60 Hz world-loop iteration on `/healthz`.
// While waiting for Min Players to Start without a bot hold the simulation does not step, so an
// admitted, unpoisoned world still counts live loop turns; once the battle runs (or publishes
// during a bot hold), only a successful tick advance counts, so a refused or stalled world is caught.
fn should_advance_health_tick(
    tick_advanced: bool,
    waits_without_step: bool,
    failed: bool,
    live_world: bool,
) -> bool {
    live_world && !failed && (waits_without_step || tick_advanced)
}

fn released_world_loop(w: &mut NativeWorldHost, state: WorldLoop) {
    let WorldLoop { udp_c, info_c, tick_c, health_tick_c, waiting_c, finished_c, world_ticks_c, stop_c, world_rx, server_id, server_name,
        content_for_tick, rotation, auto_spawn, auto_assign_teams, browser_c, is_banned, max_players, actual_port, min_players, bot_hold, record_to, manage_replays, show_names } = state;
    world_ticks_c.requested.store(record_to.is_some(), Ordering::Relaxed);
    let mut recording = record_to.as_deref().and_then(|dir|crate::replay::start(w, dir, show_names, manage_replays));
    let mut hold = StartHold::new(min_players, bot_hold);
    let mut next_tick = Instant::now();
    let mut world_tick_failed = false;
    let mut faults = FaultWatch::default();
    // The score table peers sitting the battle out were sent, and which.
    let mut board = crate::lobby::Board::default();
    let mut final_board = false;
    // Who played (crate::players): the battle this loop runs, and whether its end was told.
    let played = crate::players::Battle::of_query(&w.query);
    let mut end_told = false;
    while !stop_c.load(Ordering::Relaxed) {
        for cmd in world_rx.try_iter().take(128) {
            match cmd {
                WorldCommand::RemovePlayer(id) => w.remove_player(&id),
                WorldCommand::PushPublication(pub_frame) => {
                    w.recorded_publications.push(pub_frame);
                }
            }
        }

        let now = Instant::now();
        if now < next_tick {
            thread::sleep((next_tick - now).min(Duration::from_millis(2)));
            continue;
        }
        next_tick += TICK_DURATION;
        // Cap catch-up debt to 4 ticks (`count < 4` and `debt > 8 / 60`).
        // Any excess backlog beyond `4 * TICK_DURATION` is dropped and recorded in `w.dropped_ticks`
        // so `WireWorldFacts::DROPPED_TICKS` and `input-ack.dropped` reflect the late tick bound.
        if now > next_tick + TICK_DURATION * 4 {
            let overdue_ns = (now - (next_tick + TICK_DURATION * 4)).as_nanos();
            let dropped = ((overdue_ns / TICK_DURATION.as_nanos()) as u32).max(1);
            w.dropped_ticks = w.dropped_ticks.saturating_add(dropped);
            next_tick = now + TICK_DURATION;
        }

        let events = {
            let Ok(mut u) = udp_c.lock() else { return };
            let banned_fn = Arc::clone(&is_banned);
            u.poll(|peer_id| banned_fn(peer_id))
        };

        {
            let Ok(mut u) = udp_c.lock() else { return };
            let now_ms = u.now_ms();
            w.last_now_ms = w.last_now_ms.max(now_ms);
            for ev in events {
                match ev {
                    WorldPeerEvent::Joined { id, name, plan, spectator, seed, .. } => {
                        // While the finished battle's players vote, a newcomer waits to hear the winner with them.
                        if u.voting { continue; }
                        // The battle is over and the next one is announced: the finished
                        // world has no spawn for a newcomer, so send it on to the next battle.
                        if let Some(next) = u.joiner_match_event() {
                            u.send_events(&id, &next);
                            continue;
                        }
                        // Send `entity-registry` before `welcome` (`handle("join")`).
                        u.send_events(&id, &w.registry_message());
                        match w.add_seeded_player(
                            &id,
                            &name,
                            spectator,
                            auto_spawn && !spectator,
                            !auto_assign_teams && !spectator,
                            seed.0,
                        ) {
                            Ok(player_welcome) => {
                                crate::players::note(crate::players::Event::Join { battle: played.clone(), key: id.clone(), name: name.clone(),
                                    kind: if spectator { crate::players::Kind::Spectator } else { crate::players::Kind::Player } });
                                w.set_plan(&id, plan);
                                let cur_info = info_c.read().unwrap_or_else(|e| e.into_inner()).clone();
                                let welcome_msg = w.welcome_message(
                                    &cur_info,
                                    &server_id,
                                    &player_welcome,
                                );
                                u.send_events(&id, &welcome_msg);
                                // Joined during the end table: follow the announced battle.
                                if let Some(next) = u.joiner_match_event() {
                                    u.send_events(&id, &next);
                                }
                            }
                            Err(err) => {
                                // Refuse join with `gameplay-error` (`GameSession.refuse`).
                                u.send_events(
                                    &id,
                                    &json!({"type": "gameplay-error", "message": err}),
                                );
                                u.close_peer(
                                    &id,
                                    close_code::REJECTED as u16,
                                    &format!("admission failed: {err}"),
                                    now_ms,
                                );
                            }
                        }
                    }
                    WorldPeerEvent::SatOut { id, name, reason } => {
                        crate::players::note(crate::players::Event::Join { battle: played.clone(), key: id.clone(), name, kind: crate::players::Kind::SitOut });
                        // No world for this peer: the sit-out notice in place of the
                        // registry and welcome, the score table, and any announced next
                        // battle, which it may have content for.
                        let query = info_c.read().unwrap_or_else(|e| e.into_inner()).get("query").and_then(Value::as_str).unwrap_or("").to_string();
                        let token = crate::lobby::match_token(&query).to_string();
                        let notice = crate::lobby::sit_out_message(&token, &u.battle, reason);
                        u.send_events(&id, &notice);
                        let tick = w.tick;
                        // The current table at once, through the same cache every
                        // other peer is sent from.
                        if let Ok(table) = w.context.owned(|world| bfe_sim::world::lobby::table(world, tick)) {
                            board.update(&token, table, lobby_pings(w, &u));
                            board.forget(&id);
                            board.send(std::slice::from_ref(&id), |peer, bytes| u.send_events_bytes(peer, bytes));
                        }
                        if let Some(next) = u.joiner_match_event() {
                            u.send_events(&id, &next);
                        }
                    }
                    WorldPeerEvent::Left { id } => {
                        crate::players::note(crate::players::Event::Leave { battle: played.clone(), key: id.clone(), tally: tally_of(w, &id) });
                        hold.told.remove(&id);
                        board.forget(&id);
                        faults.forget(&id);
                        w.remove_player(&id);
                    }
                    WorldPeerEvent::Start { id, call_id, .. } => {
                        w.handle_start(&id, now_ms);
                        u.send_events(
                            &id,
                            &json!({
                                "type": "reply",
                                "id": call_id,
                                "ok": true,
                                "result": {"ok": true},
                            }),
                        );
                    }
                    WorldPeerEvent::Chat { id, text, team } => {
                        if !crate::review::command(&mut u, &played, w.tick, now_ms, &id, &text,
                            recording.as_ref().and_then(|s| s.filename())) {
                            crate::local_moderation::route(&mut u, w, now_ms, &id, &text, team);
                        }
                    }
                    WorldPeerEvent::EdgeAck { id, message } => {
                        w.handle_edge_ack(&id, &message, now_ms);
                    }
                    WorldPeerEvent::Record { id, kind, revision, body } => {
                        w.handle_record(&id, kind, revision, &body, now_ms);
                    }
                    WorldPeerEvent::Input { id, bytes } => {
                        if let Some(peer) = u.peers.get_mut(&id) {
                            peer.session.decisions = w.sample_player(&id, now_ms, peer.peer.timing_sample(now_ms));
                            if !w.tracked_input(&id, &bytes, now_ms, Some(&mut peer.controls)) {
                                peer.peer.drop_invalid_state();
                            }
                        }
                    }
                    WorldPeerEvent::Resync { id } => {
                        w.handle_resync(&id, now_ms);
                    }
                }
            }

            crate::review::sample(&mut u, w, &played);
            w.links.clear();
            for (id, peer) in &u.peers {
                if let Some(&native_id) = w.native_by_client.get(id) {
                    w.links.push(bfe_sim::gen::WirePublicationLink {
                        id: native_id,
                        discarded_actions: 0.,
                        rtt: peer.session.rtt.or(peer.peer.last_rtt).unwrap_or(f64::NAN),
                        has_kind: true,
                        relay: matches!(peer.peer.path.kind, "relay" | "tunnel"),
                        has_family: true,
                        family_six: peer.peer.path.address.is_ipv6(),
                    });
                }
            }
            let unix_ms = UdpGameServer::unix_ms();
            let prev_tick = w.tick;
            let waits = hold.waits(&mut u, w, now);
            waiting_c.store(waits, Ordering::Relaxed);
            if !waits { world_ticks_c.attempted.fetch_add(1, Ordering::Relaxed); }
            let publication = match if !waits { w.step(now_ms, unix_ms) } else if hold.shows() { w.step_held(now_ms, unix_ms as f64) } else { Ok(None) } {
                Ok(publication) => {
                    world_tick_failed = false;
                    publication
                }
                Err(error) => {
                    if !world_ticks_c.can_retry(&w.context, &error, world_tick_failed) {
                        break;
                    }
                    world_tick_failed = true;
                    None
                }
            };
            if !waits { crate::replay::sample(w, &mut recording); }
            world_ticks_c.observe(w, recording.is_some());
            if let Some(pub_out) = publication {
                // A player whose updates have failed for a second is told why and
                // leaves; the battle goes on for everyone else.
                for (id, reason) in faults.note(&pub_out.faults, unix_ms) {
                    eprintln!("ending player {id}'s session: their updates failed for a second: {reason}");
                    let now_ms = u.now_ms();
                    u.close_peer(&id, close_code::APPLICATION as u16, &format!("your updates failed: {reason}"), now_ms);
                    faults.forget(&id);
                    w.remove_player(&id);
                }
                for ev in pub_out.events {
                    match ev.message.get("type").and_then(serde_json::Value::as_str) {
                        Some("input-ack" | "entity-edge-results") => u.send_superseding(&ev.peer_id, &ev.message),
                        _ => u.send_events(&ev.peer_id, &ev.message),
                    };
                }
                // Shared baseline parts are sent before per-client own packets
                // (`sendSnapshot`).
                // A snapshot is only useful whole: once one of its parts cannot go to a
                // client, the rest of it is not sent to that client either. A player's own
                // datagram (its body, spawn answer, summaries) is never held back here.
                for group in pub_out.shared {
                    for cid in &group.clients {
                        for part in &group.parts {
                            if !u.send_state(cid, part, Some(group.captured_at_unix_ms), false) {
                                break;
                            }
                        }
                    }
                }
                for own in pub_out.own_packets {
                    u.send_state(&own.peer_id, &own.bytes, Some(own.captured_at_unix_ms), true);
                }
            }
            // Peers sitting the battle out see its score table once a second while
            // it changes, and again when the battle ends.
            // The end of the battle sends its final table at once.
            let final_table = w.ended && !final_board;
            if !w.ended { final_board = false; }
            if w.tick.is_multiple_of(60) || final_table {
                if final_table { final_board = true; }
                note_standings(w, &mut u);
                let peers = u.sit_out_peers();
                if !peers.is_empty() {
                    let tick = w.tick;
                    if let Ok(table) = w.context.owned(|world| bfe_sim::world::lobby::table(world, tick)) {
                        // The table and its pings sampled together: a change of either is
                        // a new revision, serialized once; each peer that has not taken it,
                        // or whose queue refused it, is sent it.
                        let query = info_c.read().unwrap_or_else(|e| e.into_inner()).get("query").and_then(Value::as_str).unwrap_or("").to_string();
                        board.update(crate::lobby::match_token(&query), table, lobby_pings(w, &u));
                    }
                }
                board.send(&peers, |peer, bytes| u.send_events_bytes(peer, bytes));
            }
            u.flush();

            tick_c.store(w.tick as u64, Ordering::Relaxed);
            if should_advance_health_tick(
                w.tick != prev_tick,
                waits && !hold.shows(),
                world_tick_failed,
                w.world_admitted && !w.context.is_poisoned(),
            ) {
                health_tick_c.fetch_add(1, Ordering::Relaxed);
            }
            finished_c.store(w.ended, Ordering::Release);
            if w.ended && !end_told {
                end_told = true;
                note_end(w, &played, false);
            }
            let mut updated_info = build_info_json(
                &server_id,
                &server_name,
                &content_for_tick,
                &rotation,
                u.player_count(),
                max_players,
                &w.fingerprint,
                &w.query,
                actual_port,
                &browser_c,
            );
            // After a battle ends, a joiner learns which battle comes next, so it loads
            // that one instead of the finished one.
            if let (Some(next), Some(fields)) = (u.pending_match_event(), updated_info.as_object_mut()) {
                fields.insert("next".to_string(), json!({"query": next["query"], "delayMs": next["delayMs"]}));
            }
            *info_c.write().unwrap_or_else(|e| e.into_inner()) = updated_info;
        }
    }
    // A battle the server stops before its end (a restart, a rotation, a shutdown) closes its visits.
    if !end_told {
        note_end(w, &played, true);
    }
}

fn swbf2_world_loop(w: &mut NativeWorldHost, state: WorldLoop) {
    let WorldLoop { udp_c, info_c, tick_c, health_tick_c, waiting_c, finished_c, world_ticks_c, stop_c, world_rx, server_id, server_name,
        content_for_tick, rotation, auto_spawn, auto_assign_teams, browser_c, is_banned, max_players, actual_port, min_players, bot_hold, record_to, manage_replays, show_names } = state;
    world_ticks_c.requested.store(record_to.is_some(), Ordering::Relaxed);
    let mut recording = record_to.as_deref().and_then(|dir|crate::replay::start(w, dir, show_names, manage_replays));
    let mut hold = StartHold::new(min_players, bot_hold);
    let mut next_tick = Instant::now();
    let mut world_tick_failed = false;
    let mut faults = FaultWatch::default();
    let mut board = crate::lobby::Board::default();
    let mut final_board = false;
    // Who played (crate::players): the battle this loop runs, and whether its end was told.
    let played = crate::players::Battle::of_query(&w.query);
    let mut end_told = false;
    while !stop_c.load(Ordering::Relaxed) {
        for cmd in world_rx.try_iter().take(128) {
            match cmd {
                WorldCommand::RemovePlayer(id) => w.remove_player(&id),
                WorldCommand::PushPublication(pub_frame) => {
                    w.recorded_publications.push(pub_frame);
                }
            }
        }

        let now = Instant::now();
        if now < next_tick {
            thread::sleep((next_tick - now).min(Duration::from_millis(2)));
            continue;
        }
        next_tick += TICK_DURATION;
        if now > next_tick + TICK_DURATION * 4 {
            let overdue_ns = (now - (next_tick + TICK_DURATION * 4)).as_nanos();
            let dropped = ((overdue_ns / TICK_DURATION.as_nanos()) as u32).max(1);
            w.dropped_ticks = w.dropped_ticks.saturating_add(dropped);
            next_tick = now + TICK_DURATION;
        }

        let events = {
            let Ok(mut u) = udp_c.lock() else { return };
            let banned_fn = Arc::clone(&is_banned);
            u.poll(|peer_id| banned_fn(peer_id))
        };

        {
            let Ok(mut u) = udp_c.lock() else { return };
            let now_ms = u.now_ms();
            w.last_now_ms = w.last_now_ms.max(now_ms);
            for ev in events {
                match ev {
                    WorldPeerEvent::Joined { id, name, plan, spectator, seed, .. } => {
                        // While the finished battle's players vote, a newcomer waits to hear the winner with them.
                        if u.voting { continue; }
                        if let Some(next) = u.joiner_match_event() {
                            u.send_events(&id, &next);
                            continue;
                        }
                        u.send_events(&id, &w.registry_message());
                        match w.add_seeded_player(
                            &id,
                            &name,
                            spectator,
                            auto_spawn && !spectator,
                            !auto_assign_teams && !spectator,
                            seed.0,
                        ) {
                            Ok(player_welcome) => {
                                crate::players::note(crate::players::Event::Join { battle: played.clone(), key: id.clone(), name: name.clone(),
                                    kind: if spectator { crate::players::Kind::Spectator } else { crate::players::Kind::Player } });
                                w.set_plan(&id, plan);
                                let cur_info = info_c.read().unwrap_or_else(|e| e.into_inner()).clone();
                                let welcome_msg = w.welcome_message(
                                    &cur_info,
                                    &server_id,
                                    &player_welcome,
                                );
                                u.send_events(&id, &welcome_msg);
                                if let Some(next) = u.joiner_match_event() {
                                    u.send_events(&id, &next);
                                }
                            }
                            Err(err) => {
                                u.send_events(
                                    &id,
                                    &json!({"type": "gameplay-error", "message": err}),
                                );
                                u.close_peer(
                                    &id,
                                    close_code::REJECTED as u16,
                                    &format!("admission failed: {err}"),
                                    now_ms,
                                );
                            }
                        }
                    }
                    WorldPeerEvent::SatOut { id, name, reason } => {
                        crate::players::note(crate::players::Event::Join { battle: played.clone(), key: id.clone(), name, kind: crate::players::Kind::SitOut });
                        let query = info_c.read().unwrap_or_else(|e| e.into_inner()).get("query").and_then(Value::as_str).unwrap_or("").to_string();
                        let token = crate::lobby::match_token(&query).to_string();
                        let notice = crate::lobby::sit_out_message(&token, &u.battle, reason);
                        u.send_events(&id, &notice);
                        let tick = w.tick;
                        if let Ok(table) = w.context.owned(|world| bfe_sim::world::lobby::table(world, tick)) {
                            board.update(&token, table, lobby_pings(w, &u));
                            board.forget(&id);
                            board.send(std::slice::from_ref(&id), |peer, bytes| u.send_events_bytes(peer, bytes));
                        }
                        if let Some(next) = u.joiner_match_event() {
                            u.send_events(&id, &next);
                        }
                    }
                    WorldPeerEvent::Left { id } => {
                        crate::players::note(crate::players::Event::Leave { battle: played.clone(), key: id.clone(), tally: tally_of(w, &id) });
                        hold.told.remove(&id);
                        board.forget(&id);
                        faults.forget(&id);
                        w.remove_player(&id);
                    }
                    WorldPeerEvent::Start { id, call_id, .. } => {
                        w.handle_start(&id, now_ms);
                        u.send_events(
                            &id,
                            &json!({
                                "type": "reply",
                                "id": call_id,
                                "ok": true,
                                "result": {"ok": true},
                            }),
                        );
                    }
                    WorldPeerEvent::Chat { id, text, team } => {
                        if !crate::review::command(&mut u, &played, w.tick, now_ms, &id, &text,
                            recording.as_ref().and_then(|s| s.filename())) {
                            crate::local_moderation::route(&mut u, w, now_ms, &id, &text, team);
                        }
                    }
                    WorldPeerEvent::EdgeAck { id, message } => {
                        w.handle_edge_ack(&id, &message, now_ms);
                    }
                    WorldPeerEvent::Record { id, kind, revision, body } => {
                        w.handle_record(&id, kind, revision, &body, now_ms);
                    }
                    WorldPeerEvent::Input { id, bytes } => {
                        if let Some(peer) = u.peers.get_mut(&id) {
                            peer.session.decisions = w.sample_player(&id, now_ms, peer.peer.timing_sample(now_ms));
                            if !w.tracked_input(&id, &bytes, now_ms, Some(&mut peer.controls)) {
                                peer.peer.drop_invalid_state();
                            }
                        }
                    }
                    WorldPeerEvent::Resync { id } => {
                        w.handle_resync(&id, now_ms);
                    }
                }
            }

            crate::review::sample(&mut u, w, &played);
            w.links.clear();
            for (id, peer) in &u.peers {
                if let Some(&native_id) = w.native_by_client.get(id) {
                    w.links.push(bfe_sim::gen::WirePublicationLink {
                        id: native_id,
                        discarded_actions: 0.,
                        rtt: peer.session.rtt.or(peer.peer.last_rtt).unwrap_or(f64::NAN),
                        has_kind: true,
                        relay: matches!(peer.peer.path.kind, "relay" | "tunnel"),
                        has_family: true,
                        family_six: peer.peer.path.address.is_ipv6(),
                    });
                }
            }
            let unix_ms = UdpGameServer::unix_ms();
            let prev_tick = w.tick;
            let waits = hold.waits(&mut u, w, now);
            waiting_c.store(waits, Ordering::Relaxed);
            if !waits { world_ticks_c.attempted.fetch_add(1, Ordering::Relaxed); }
            let publication = match if !waits { w.step(now_ms, unix_ms) } else if hold.shows() { w.step_held(now_ms, unix_ms as f64) } else { Ok(None) } {
                Ok(publication) => {
                    world_tick_failed = false;
                    publication
                }
                Err(error) => {
                    if !world_ticks_c.can_retry(&w.context, &error, world_tick_failed) {
                        break;
                    }
                    world_tick_failed = true;
                    None
                }
            };
            if !waits { crate::replay::sample(w, &mut recording); }
            world_ticks_c.observe(w, recording.is_some());
            if let Some(pub_out) = publication {
                for (id, reason) in faults.note(&pub_out.faults, unix_ms) {
                    eprintln!("ending player {id}'s session: their updates failed for a second: {reason}");
                    let now_ms = u.now_ms();
                    u.close_peer(&id, close_code::APPLICATION as u16, &format!("your updates failed: {reason}"), now_ms);
                    faults.forget(&id);
                    w.remove_player(&id);
                }
                for ev in pub_out.events {
                    match ev.message.get("type").and_then(serde_json::Value::as_str) {
                        Some("input-ack" | "entity-edge-results") => u.send_superseding(&ev.peer_id, &ev.message),
                        _ => u.send_events(&ev.peer_id, &ev.message),
                    };
                }
                for group in pub_out.shared {
                    for cid in &group.clients {
                        for part in &group.parts {
                            if !u.send_state(cid, part, Some(group.captured_at_unix_ms), false) {
                                break;
                            }
                        }
                    }
                }
                for own in pub_out.own_packets {
                    u.send_state(&own.peer_id, &own.bytes, Some(own.captured_at_unix_ms), true);
                }
            }
            w.send_notices(|peer, bytes| u.send_events_bytes(peer, bytes));
            let final_table = w.ended && !final_board;
            if !w.ended { final_board = false; }
            if w.tick.is_multiple_of(60) || final_table {
                if final_table { final_board = true; }
                note_standings(w, &mut u);
                let peers = u.sit_out_peers();
                if !peers.is_empty() {
                    let tick = w.tick;
                    if let Ok(table) = w.context.owned(|world| bfe_sim::world::lobby::table(world, tick)) {
                        let query = info_c.read().unwrap_or_else(|e| e.into_inner()).get("query").and_then(Value::as_str).unwrap_or("").to_string();
                        board.update(crate::lobby::match_token(&query), table, lobby_pings(w, &u));
                    }
                }
                board.send(&peers, |peer, bytes| u.send_events_bytes(peer, bytes));
            }
            u.flush();

            tick_c.store(w.tick as u64, Ordering::Relaxed);
            if should_advance_health_tick(
                w.tick != prev_tick,
                waits && !hold.shows(),
                world_tick_failed,
                w.world_admitted && !w.context.is_poisoned(),
            ) {
                health_tick_c.fetch_add(1, Ordering::Relaxed);
            }
            finished_c.store(w.ended, Ordering::Release);
            if w.ended && !end_told {
                end_told = true;
                note_end(w, &played, false);
            }
            let mut updated_info = build_info_json(
                &server_id,
                &server_name,
                &content_for_tick,
                &rotation,
                u.player_count(),
                max_players,
                &w.fingerprint,
                &w.query,
                actual_port,
                &browser_c,
            );
            if let (Some(next), Some(fields)) = (u.pending_match_event(), updated_info.as_object_mut()) {
                fields.insert("next".to_string(), json!({"query": next["query"], "delayMs": next["delayMs"]}));
            }
            *info_c.write().unwrap_or_else(|e| e.into_inner()) = updated_info;
        }
    }
    if !end_told {
        note_end(w, &played, true);
    }
}

/// A fresh round or the exact round already announced to connected players.
/// The battle query of `first` with the operator's rules: team damage, then the
/// bot settings (see [`crate::config::with_ai_settings`]).
fn battle_query(first: &str, config: &ServerConfig) -> String {
    crate::config::with_ai_settings(&crate::config::with_friendly_fire(first, config.friendly_fire), config)
}

#[derive(Clone, Copy)]
pub enum MatchStart<'a> {
    New(Option<&'a str>),
    Announced { family: bfe_family::GameFamily, token: &'a str, query: &'a str },
}

impl MatchStart<'_> {
    fn query(self, family: bfe_family::GameFamily, first: &str, config: &ServerConfig) -> Result<String, String> {
        let query = |token: &str| with_match_param(&battle_query(first, config), token);
        match self {
            Self::New(token) => {
                let token = token.map(str::to_owned).unwrap_or_else(random_match_hex);
                Ok(query(&token))
            }
            Self::Announced { family: previous, token, query: announced } => {
                if previous != family || query(token) != announced {
                    return Err("announced battle disagrees with the rotation".into());
                }
                Ok(announced.to_owned())
            }
        }
    }
}

/// Checking the mission files alone misses errors such as invalid soldier data.
/// Admit a temporary world before announcing a one-off choice. As at startup,
/// run its scripts on a battle thread and keep the composed content until it exits.
pub(crate) fn check_world(config: ServerConfig) -> Result<(), String> {
    thread::Builder::new().name("check-battle".into()).stack_size(4 << 20).spawn(move || {
        let (checked, _hold) = config.check_held()?;
        let query = MatchStart::New(None).query(checked.family, &checked.first_query, &config)?;
        let world = NativeWorldHost::load_battle(&checked.root, checked.family, &query, 1, config.gate)?;
        if !world.world_admitted || (checked.family == bfe_family::GameFamily::Swbf2 && world.record_table().is_none()) {
            return Err("The server could not load this battle.".to_string());
        }
        Ok(())
    }).map_err(|e| e.to_string())?.join().map_err(|_| "The battle check stopped unexpectedly.")?
}

/// What a loaded 2005 world gives its start: the content digest, what the signed answer tells of
/// the content, and the record table. A 2004 world gives none of them.
type LoadedWorld = Option<(String, Option<Value>, bfe_sim::wire::revisions::Table)>;

/// A battle thread whose world is loading or loaded, and which runs it once it is given its loop.
/// Dropped before that, the thread ends and frees the world.
struct BattleThread {
    ready: Arc<AtomicBool>,
    loaded: mpsc::Receiver<Result<LoadedWorld, String>>,
    go: Sender<WorldLoop>,
    thread: JoinHandle<()>,
}

impl BattleThread {
    fn spawn(root: &Path, family: bfe_family::GameFamily, query: &str, config: &ServerConfig, state_bytes_per_second: usize) -> Result<Self, String> {
        let (init_tx, loaded) = mpsc::sync_channel::<Result<LoadedWorld, String>>(1);
        let (go, go_rx) = mpsc::channel::<WorldLoop>();
        let ready = Arc::new(AtomicBool::new(false));
        let running = Arc::clone(&ready);
        let (root, query) = (root.to_path_buf(), query.to_owned());
        let (gate, enforce_view_limits, distance_pilot) = (config.gate, config.enforce_view_limits, config.distance_pilot);
        // A mission's callbacks re-enter the script interpreter, which a
        // debug build gives up to 4 MiB of stack.
        let thread = thread::Builder::new().name("battle".into()).stack_size(4 << 20).spawn(move || {
            let mut w = match NativeWorldHost::load_battle(&root, family, &query, 1, gate) {
                Ok(host) => host,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };
            w.enforce_view_limits = enforce_view_limits;
            w.set_state_budget(state_bytes_per_second as f64);
            let loaded = if family == bfe_family::GameFamily::Swbf2 {
                let Some(records) = w.record_table() else {
                    let _ = init_tx.send(Err("the Battlefront II battle's record table was not admitted".into()));
                    return;
                };
                Some((w.fingerprint.clone(), w.content_data.clone(), records))
            } else {
                let session = w.publication_session;
                let _ = w.context.owned(|world| world.measure_distance_filter(session, distance_pilot));
                None
            };
            running.store(w.world_admitted, Ordering::Release);
            let _ = init_tx.send(Ok(loaded));
            let Ok(state) = go_rx.recv() else { return };
            let _on_exit = BattleReadiness(&running);
            match family {
                bfe_family::GameFamily::Swbf1 => released_world_loop(&mut w, state),
                bfe_family::GameFamily::Swbf2 => swbf2_world_loop(&mut w, state),
            }
        }).map_err(|e| format!("world thread failed to start: {e}"))?;
        Ok(Self { ready, loaded, go, thread })
    }

    /// Waits until the world is loaded.
    fn loaded(&self) -> Result<LoadedWorld, String> {
        self.loaded.recv().map_err(|e| format!("world thread failed to initialize: {e}"))?
    }
}

/// The announced battle, loaded while the results of the one before are still up. It holds no
/// port and is told to nobody until [`LocalDedicatedServer::start_match`] runs it.
pub struct PreparedBattle {
    checked: crate::config::CheckedContent,
    root_hold: Option<bfe_content::mods::OverlayHold>,
    /// The mods in force when it was loaded: with others, it is not the battle announced any more.
    mods: Vec<bfe_content::mods::ModRecord>,
    query: String,
    /// A 2004 battle's released and play digests.
    digests: Option<(String, Option<Value>)>,
    world: LoadedWorld,
    battle: BattleThread,
}

impl PreparedBattle {
    /// Checks and loads the announced battle `config` starts with, as its start would.
    pub fn load(config: &ServerConfig, start: MatchStart<'_>) -> Result<Self, String> {
        let state_bytes_per_second = check_state_budget(Some(config.state_bytes_per_second))?;
        let mods = config.rotation_mods();
        let (checked, root_hold) = config.check_first_held()?;
        let query = start.query(checked.family, &checked.first_query, config)?;
        // Measured into the caches the start reads.
        crate::browser_info::declared_mods(config, &mods);
        let digests = match checked.family {
            bfe_family::GameFamily::Swbf1 => Some(released_digests(&checked, &query)?),
            bfe_family::GameFamily::Swbf2 => None,
        };
        let battle = BattleThread::spawn(&checked.root, checked.family, &query, config, state_bytes_per_second)?;
        let world = battle.loaded()?;
        Ok(Self { checked, root_hold, mods, query, digests, world, battle })
    }
}

/// A battle whose content is checked, and what is loaded of it already.
struct AdmittedBattle {
    checked: crate::config::CheckedContent,
    digests: Option<(String, Option<Value>)>,
    battle: Option<(BattleThread, LoadedWorld)>,
}

/// A next battle being loaded on a thread of its own.
pub struct Preparing {
    pub token: String,
    thread: JoinHandle<Result<PreparedBattle, String>>,
}

impl Preparing {
    pub fn start(config: &ServerConfig, family: bfe_family::GameFamily, token: &str, query: &str) -> Result<Self, String> {
        let (config, name, query) = (config.clone(), token.to_owned(), query.to_owned());
        let thread = thread::Builder::new().name("next-battle".into()).spawn(move || {
            PreparedBattle::load(&config, MatchStart::Announced { family, token: &name, query: &query })
        }).map_err(|e| format!("next battle's thread failed to start: {e}"))?;
        Ok(Self { token: token.to_owned(), thread })
    }

    pub fn done(&self) -> bool {
        self.thread.is_finished()
    }

    pub fn take(self) -> Result<PreparedBattle, String> {
        self.thread.join().map_err(|_| "its loading stopped unexpectedly".to_string())?
    }
}

/// The 64-hex content fingerprint of a 2004 battle (`fingerprint::hash`), and its play digest.
fn released_digests(checked: &crate::config::CheckedContent, query: &str) -> Result<(String, Option<Value>), String> {
    Ok((crate::config::battle_digest(&checked.root, checked.family, query)?, crate::config::battle_play(&checked.root, checked.family, query)))
}

impl LocalDedicatedServer {
    /// Starts the local dedicated server (`export async function startLocalServer`).
    pub fn start<B, S>(
        config: &ServerConfig,
        identity: &ServerIdentity,
        is_banned: B,
        on_score: S,
    ) -> Result<Self, String>
    where
        B: Fn(&str) -> bool + Send + Sync + 'static,
        S: Fn(&str, &str, &str, i64, i64, i64) + Send + Sync + 'static,
    {
        Self::start_with_match_token(config, identity, is_banned, on_score, None, None)
    }

    /// Starts a fresh round, or the round the service's `rotate` announced:
    /// that one must be the game and the exact query the rotation now names,
    /// or nothing starts. A `prepared` battle is used if it still is the one announced.
    pub fn start_match<B, S>(
        config: &ServerConfig,
        identity: &ServerIdentity,
        is_banned: B,
        on_score: S,
        start: MatchStart<'_>,
        port: Option<GamePort>,
        prepared: Option<PreparedBattle>,
    ) -> Result<Self, String>
    where
        B: Fn(&str) -> bool + Send + Sync + 'static,
        S: Fn(&str, &str, &str, i64, i64, i64) + Send + Sync + 'static,
    {
        let (token, prepared) = match start {
            MatchStart::New(token) => (token, None),
            MatchStart::Announced { family, token, query } => {
                config.gate.require(family).map_err(|err| err.to_string())?;
                let prepared = prepared.filter(|p| p.query == query && p.checked.family == family && p.mods == config.rotation_mods());
                if prepared.is_none() {
                    let checked = config.check()?;
                    start.query(checked.family, &checked.first_query, config)?;
                }
                (Some(token), prepared)
            }
        };
        let _ = on_score;
        Self::start_loaded(config, identity, is_banned, token, port, prepared)
    }

    /// Admit the exact match previously announced by the service's `rotate`.
    /// Readiness probes compare the complete query, including this token.
    pub fn start_with_match_token<B, S>(
        config: &ServerConfig,
        identity: &ServerIdentity,
        is_banned: B,
        on_score: S,
        match_token: Option<&str>,
        port: Option<GamePort>,
    ) -> Result<Self, String>
    where
        B: Fn(&str) -> bool + Send + Sync + 'static,
        S: Fn(&str, &str, &str, i64, i64, i64) + Send + Sync + 'static,
    {
        let _ = on_score;
        Self::start_loaded(config, identity, is_banned, match_token, port, None)
    }

    fn start_loaded<B>(
        config: &ServerConfig,
        identity: &ServerIdentity,
        is_banned: B,
        match_token: Option<&str>,
        port: Option<GamePort>,
        prepared: Option<PreparedBattle>,
    ) -> Result<Self, String>
    where
        B: Fn(&str) -> bool + Send + Sync + 'static,
    {
        config.check_external()?;
        // Validate outbound per-peer state budget (`checkStateBudget`).
        let state_bytes_per_second = check_state_budget(Some(config.state_bytes_per_second))?;
        // Verify prepared content manifest and map rotation (`checkContent`); a battle on an
        // enabled mod's map is played from the mod's prepared root.
        // The battle holds its composed root from the moment it is composed: no trim or prune
        // takes it away.
        let (admitted, root_hold) = match prepared {
            Some(p) => (AdmittedBattle { checked: p.checked, digests: p.digests, battle: Some((p.battle, p.world)) }, p.root_hold),
            None => {
                let (checked, root_hold) = config.check_held()?;
                (AdmittedBattle { checked, digests: None, battle: None }, root_hold)
            }
        };
        // What a player lacking one of its mods plays alike is measured now (apart from the
        // battle cache), not on the first reply.
        let declared = crate::browser_info::declared_mods(config, &config.rotation_mods());
        if declared.len() > crate::browser_info::LAN_MODS {
            eprintln!(
                "LAN replies name the first {} of this server's {} mods; a player joining reads them all from /info",
                crate::browser_info::LAN_MODS,
                declared.len()
            );
        }
        let mut server = match admitted.checked.family {
            bfe_family::GameFamily::Swbf1 => {
                Self::released_start_with_match_token(config, identity, is_banned, match_token, port, state_bytes_per_second, admitted)
            }
            bfe_family::GameFamily::Swbf2 => {
                Self::swbf2_start_with_match_token(config, identity, is_banned, match_token, port, state_bytes_per_second, admitted)
            }
        }?;
        server.root_hold = root_hold;
        Ok(server)
    }

    fn released_start_with_match_token<B>(
        config: &ServerConfig,
        identity: &ServerIdentity,
        is_banned: B,
        match_token: Option<&str>,
        port: Option<GamePort>,
        state_bytes_per_second: usize,
        AdmittedBattle { checked, digests, battle }: AdmittedBattle,
    ) -> Result<Self, String>
    where
        B: Fn(&str) -> bool + Send + Sync + 'static,
    {
        let match_token = match_token
            .map(str::to_owned)
            .unwrap_or_else(random_match_hex);
        let active_query = with_match_param(&battle_query(&checked.first_query, config), &match_token);
        // On a handed-over port `/info` answers through this battle's load, loading it.
        if let Some(port) = &port {
            port.info.loading(port.info.answer(), Some(&active_query));
        }

        // info() includes the active battle, bot and team policy.
        let browser = browser_info(config, &active_query, 0, &map_names_for(&config.data, checked.family), 0);

        // Compute the 64-hex content fingerprint for the active map query (`fingerprint::hash`).
        let (fp, play) = match digests {
            Some(digests) => digests,
            None => released_digests(&checked, &active_query)?,
        };
        let content_id = config.content.clone().unwrap_or_else(|| fp.clone());
        let max_players = config.max_players.unwrap_or(64);
        let max_per_addr = config.max_players_per_address.unwrap_or(8);
        let game_port = config.game_port.unwrap_or(18451);
        // A battle on a mod's map names the mod to a player whose data differs.
        let battle_mod = checked.battle_mod.clone();

        let bind_udp = |port: u16| {
            UdpGameServer::bind(
                port,
                config.bind.as_deref(),
                identity.inner.clone(),
                max_players,
                max_per_addr,
                state_bytes_per_second,
                content_id.clone(),
                fp.clone(),
            )
            .and_then(|mut udp| {
                udp.configure_routing(config)?;
                udp.password = config.password.clone();
                udp.world_spectators = config.world_spectators;
                udp.room.configure(&config.local_moderation);
                udp.access = crate::trust::Access::starting(config);
                udp.battle_mod = battle_mod.clone();
                udp.play = play.clone();
                Ok(udp)
            })
        };
        let (udp, info_start) = if let Some(port) = port {
            {
                let mut u = port.udp.lock().map_err(|_| "previous game port unavailable")?;
                u.content = content_id.clone();
                u.fingerprint = fp.clone();
                u.play = play.clone();
                u.configure_routing(config)?;
                u.password = config.password.clone();
                u.world_spectators = config.world_spectators;
                u.room.configure(&config.local_moderation);
                u.battle_mod = battle_mod.clone();
                // A battle started on a handed-over port is the one its predecessor announced.
                u.announced_running = u.pending_match.is_some();
                u.next_battle = None;
            }
            (port.udp, InfoStart::Kept(port.info))
        } else {
            let (udp, listener) = bind_game_port(game_port, config.bind.as_deref(), &bind_udp)?;
            (udp, InfoStart::Bind(listener))
        };
        udp.lock().map_err(|_| "game port unavailable")?.set_match(None);
        let actual_port = udp.lock().map_err(|_| "game port unavailable")?.port;

        let initial_info = build_info_json(
            &identity.id,
            &config.name,
            &content_id,
            &checked.rotation,
            0,
            max_players,
            &fp,
            &active_query,
            actual_port,
            &browser,
        );
        let info_snapshot = Arc::new(RwLock::new(initial_info));

        let tick = Arc::new(AtomicU64::new(0));
        let bot_hold = BotHoldSettings::of(config);
        let health_tick = Arc::new(AtomicU32::new(0));
        let waiting = Arc::new(AtomicBool::new(config.min_players > 0 || bot_hold.mode != BotHold::Off));
        let finished = Arc::new(AtomicBool::new(false));
        let world_ticks = Arc::new(WorldTickCounters::default());
        let tick_stop = Arc::new(AtomicBool::new(false));
        let (world_tx, world_rx) = mpsc::channel::<WorldCommand>();
        let state = WorldLoop {
            udp_c: Arc::clone(&udp),
            info_c: Arc::clone(&info_snapshot),
            tick_c: Arc::clone(&tick),
            health_tick_c: Arc::clone(&health_tick),
            waiting_c: Arc::clone(&waiting),
            finished_c: Arc::clone(&finished),
            world_ticks_c: Arc::clone(&world_ticks),
            stop_c: Arc::clone(&tick_stop),
            world_rx,
            server_id: identity.id.clone(),
            server_name: config.name.clone(),
            content_for_tick: content_id.clone(),
            rotation: checked.rotation.clone(),
            auto_spawn: config.auto_spawn,
            auto_assign_teams: config.auto_assign_teams,
            browser_c: browser.clone(),
            is_banned: Arc::new(is_banned),
            max_players,
            actual_port,
            min_players: config.min_players as usize,
            bot_hold,
            manage_replays: config.manage_replays,
            record_to: config.record_replays.then(||config.replay_directory.clone().unwrap_or_else(||crate::config::state_dir().join("replays"))),
            show_names: config.show_names,
        };
        let battle = match battle {
            Some((battle, _)) => battle,
            None => {
                let battle = BattleThread::spawn(&checked.root, checked.family, &active_query, config, state_bytes_per_second)?;
                battle.loaded()?;
                battle
            }
        };
        let BattleThread { ready, go, thread: tick_thread, .. } = battle;
        go.send(state).map_err(|_| "battle stopped before its first tick".to_string())?;
        let info_route = info_start.serve(&info_snapshot);

        let lan = if config.discovery {
            let info_for_lan = Arc::clone(&info_snapshot);
            Some(LanDiscoveryResponder::start(
                config.discovery_port,
                move || info_for_lan.read().unwrap_or_else(|e| e.into_inner()).clone(),
            ))
        } else {
            None
        };

        Ok(Self {
            family: checked.family,
            id: identity.id.clone(),
            port: actual_port,
            query: active_query,
            content: content_id,
            fingerprint: fp,
            ready,
            tick,
            health_tick,
            waiting,
            finished,
            world_ticks,
            info_snapshot,
            udp,
            world_tx,
            info_route: Some(info_route),
            lan,
            tick_stop,
            tick_thread: Some(tick_thread),
            root_hold: None,
        })
    }

    fn swbf2_start_with_match_token<B>(
        config: &ServerConfig,
        identity: &ServerIdentity,
        is_banned: B,
        match_token: Option<&str>,
        port: Option<GamePort>,
        state_bytes_per_second: usize,
        AdmittedBattle { checked, battle, .. }: AdmittedBattle,
    ) -> Result<Self, String>
    where
        B: Fn(&str) -> bool + Send + Sync + 'static,
    {
        let match_token = match_token
            .map(str::to_owned)
            .unwrap_or_else(random_match_hex);
        let active_query = with_match_param(&battle_query(&checked.first_query, config), &match_token);
        // On a handed-over port `/info` answers through this battle's load, loading it.
        if let Some(port) = &port {
            port.info.loading(port.info.answer(), Some(&active_query));
        }

        // A 2005 battle starts only after its one verified admission: its world
        // loads first and computes the battle's one content digest, and until
        // it is admitted nothing is bound, signed, listed or welcomed. Its
        // admission's refusal is this start's error.
        let (battle, world) = match battle {
            Some(prepared) => prepared,
            None => {
                let battle = BattleThread::spawn(&checked.root, checked.family, &active_query, config, state_bytes_per_second)?;
                let world = battle.loaded()?;
                (battle, world)
            }
        };
        let (fp, content_data, records) = world.ok_or("the Battlefront II battle's record table was not admitted")?;
        let BattleThread { ready, go: go_tx, thread: tick_thread, .. } = battle;
        let descriptor = match_descriptor_with_table(&checked, &match_token, records)
            .ok_or("the Battlefront II battle's descriptor was not admitted")?;

        let browser = browser_info(config, &active_query, 0, &map_names_for(&config.data, checked.family), 0);
        let content_id = config.content.clone().unwrap_or_else(|| fp.clone());
        let max_players = config.max_players.unwrap_or(64);
        let max_per_addr = config.max_players_per_address.unwrap_or(8);
        let game_port = config.game_port.unwrap_or(18451);
        // A battle on a mod's map names the mod to a player whose data differs.
        let battle_mod = checked.battle_mod.clone();

        let bind_udp = |port: u16| {
            UdpGameServer::bind(
                port,
                config.bind.as_deref(),
                identity.inner.clone(),
                max_players,
                max_per_addr,
                state_bytes_per_second,
                content_id.clone(),
                fp.clone(),
            )
            .and_then(|mut udp| {
                udp.configure_routing(config)?;
                udp.password = config.password.clone();
                udp.world_spectators = config.world_spectators;
                udp.room.configure(&config.local_moderation);
                udp.access = crate::trust::Access::starting(config);
                udp.battle_mod = battle_mod.clone();
                udp.play = content_data.clone();
                Ok(udp)
            })
        };
        let (udp, info_start) = if let Some(port) = port {
            {
                let mut u = port.udp.lock().map_err(|_| "previous game port unavailable")?;
                u.content = content_id.clone();
                u.fingerprint = fp.clone();
                u.play = content_data.clone();
                u.configure_routing(config)?;
                u.password = config.password.clone();
                u.world_spectators = config.world_spectators;
                u.room.configure(&config.local_moderation);
                u.battle_mod = battle_mod.clone();
                // A battle started on a handed-over port is the one its predecessor announced.
                u.announced_running = u.pending_match.is_some();
                u.next_battle = None;
            }
            (port.udp, InfoStart::Kept(port.info))
        } else {
            let (udp, listener) = bind_game_port(game_port, config.bind.as_deref(), &bind_udp)?;
            (udp, InfoStart::Bind(listener))
        };
        // A 2005 battle names its game, mode, map, match and record table in the signed hello.
        udp.lock().map_err(|_| "game port unavailable")?.set_match(Some(descriptor));
        let actual_port = udp.lock().map_err(|_| "game port unavailable")?.port;

        let initial_info = build_info_json(
            &identity.id,
            &config.name,
            &content_id,
            &checked.rotation,
            0,
            max_players,
            &fp,
            &active_query,
            actual_port,
            &browser,
        );
        let info_snapshot = Arc::new(RwLock::new(initial_info));
        let info_route = info_start.serve(&info_snapshot);

        let lan = if config.discovery {
            let info_for_lan = Arc::clone(&info_snapshot);
            Some(LanDiscoveryResponder::start(
                config.discovery_port,
                move || info_for_lan.read().unwrap_or_else(|e| e.into_inner()).clone(),
            ))
        } else {
            None
        };

        let tick = Arc::new(AtomicU64::new(0));
        let bot_hold = BotHoldSettings::of(config);
        let health_tick = Arc::new(AtomicU32::new(0));
        let waiting = Arc::new(AtomicBool::new(config.min_players > 0 || bot_hold.mode != BotHold::Off));
        let finished = Arc::new(AtomicBool::new(false));
        let world_ticks = Arc::new(WorldTickCounters::default());
        let tick_stop = Arc::new(AtomicBool::new(false));
        let (world_tx, world_rx) = mpsc::channel::<WorldCommand>();

        ready.store(true, Ordering::Release);
        go_tx.send(WorldLoop {
            udp_c: Arc::clone(&udp),
            info_c: Arc::clone(&info_snapshot),
            tick_c: Arc::clone(&tick),
            health_tick_c: Arc::clone(&health_tick),
            waiting_c: Arc::clone(&waiting),
            finished_c: Arc::clone(&finished),
            world_ticks_c: Arc::clone(&world_ticks),
            stop_c: Arc::clone(&tick_stop),
            world_rx,
            server_id: identity.id.clone(),
            server_name: config.name.clone(),
            content_for_tick: content_id.clone(),
            rotation: checked.rotation.clone(),
            auto_spawn: config.auto_spawn,
            auto_assign_teams: config.auto_assign_teams,
            browser_c: browser.clone(),
            is_banned: Arc::new(is_banned),
            max_players,
            actual_port,
            min_players: config.min_players as usize,
            bot_hold,
            manage_replays: config.manage_replays,
            record_to: config.record_replays.then(||config.replay_directory.clone().unwrap_or_else(||crate::config::state_dir().join("replays"))),
            show_names: config.show_names,
        }).map_err(|_| "battle stopped before its first tick".to_string())?;

        Ok(Self {
            family: checked.family,
            id: identity.id.clone(),
            port: actual_port,
            query: active_query,
            content: content_id,
            fingerprint: fp,
            ready,
            tick,
            health_tick,
            waiting,
            finished,
            world_ticks,
            info_snapshot,
            udp,
            world_tx,
            info_route: Some(info_route),
            lan,
            tick_stop,
            tick_thread: Some(tick_thread),
            root_hold: None,
        })
    }

    /// The service joins and replaces a battle that exited before a requested stop.
    pub fn worker_stopped(&self) -> bool {
        self.tick_thread.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Returns the latest `/info` JSON payload (`info()`).
    pub fn info(&self) -> Value {
        self.info_snapshot.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Sends a UDP hole-punch datagram from the game port to `host:port`.
    pub fn punch(&self, host: &str, port: u16) -> bool {
        self.udp.lock().is_ok_and(|mut u| u.punch_one(host, port))
    }

    /// Kicks `id` from the UDP game server and removes the player from the world (`kick(id)`).
    pub fn kick(&self, id: &str, reason: &str) {
        let Ok(mut u) = self.udp.lock() else { return };
        let now_ms = u.now_ms();
        if !u.has_peer(id) { return; }
        u.close_peer(id, close_code::KICKED as u16, reason, now_ms);
        let _ = self
            .world_tx
            .send(WorldCommand::RemovePlayer(id.to_string()));
    }

    /// [`Self::kick`] of one connection only: `false` when it has gone.
    pub fn kick_connection(&self, id: &str, number: u32, reason: &str) -> bool {
        let Ok(mut u) = self.udp.lock() else { return false };
        if !u.kick_connection(id, number, reason) { return false; }
        u.flush();
        true
    }

    /// Broadcasts an admin announcement chat message to all connected players
    /// (`notice(m.text)` for `m.type === "announcement"`).
    pub fn announce(&self, text: &str) {
        self.announce_chat(text, false);
    }

    /// Built-in announcements have English wording even on a translated host.
    pub fn announce_system(&self, text: &str) {
        self.announce_chat(text, true);
    }

    fn announce_chat(&self, text: &str, system: bool) {
        if text.is_empty() {
            return;
        }
        let Ok(mut u) = self.udp.lock() else { return };
        let mut line = server_message(text);
        // Explicit false distinguishes the operator's own words from older unmarked notices.
        line["system"] = Value::Bool(system);
        u.broadcast_events(&line);
        u.flush();
    }

    /// Broadcasts a `match` rotation event to all connected players (`match(value)`).
    /// A 2005 next battle is named by its query alone (`map=swbf2/...`): the client
    /// decides what it joins from the server's fresh reply when the battle starts.
    pub fn match_rotate(&self, query: &str, delay_ms: u64) {
        self.announce_rotation(query, delay_ms as f64, None);
    }

    /// Keep optional labels with this announcement, including for players joining the end table.
    pub fn announce_rotation(&self, query: &str, delay_ms: f64, labels: Option<bfe_online::scenario::Labels>) {
        let Ok(mut u) = self.udp.lock() else { return };
        let now = u.now_ms();
        // What comes next is decided, by the vote or by the operator: no ballot stays open.
        for id in crate::vote::participants(&u) {
            if let Some(peer) = u.peers.get_mut(&id) { peer.session.vote = Default::default(); }
        }
        u.pending_match = Some((query.to_string(), now + delay_ms, labels));
        u.voting = false;
        u.announced_running = false;
        if let Some(event) = u.match_event_at(now) {
            u.broadcast_events(&event);
        }
        u.flush();
    }

    /// Lets the players in the ended battle bring the announced one (`token`) forward with NEXT.
    pub fn await_next_battle(&self, token: &str) {
        if let Ok(mut u) = self.udp.lock() { u.await_next_battle(token); }
    }

    /// Whether everyone the results wait for has pressed NEXT.
    pub fn everyone_ready(&self) -> bool {
        self.udp.lock().is_ok_and(|u| u.next_battle.as_ref().is_some_and(crate::next_battle::Tally::everyone))
    }

    /// The announced battle comes `delay_ms` from now, if that is sooner than announced.
    pub fn hasten_match(&self, delay_ms: u32) {
        if let Ok(mut u) = self.udp.lock() { u.hasten_match(f64::from(delay_ms)); }
    }

    /// Tells the players on the results that the announced battle is still loading.
    pub fn next_battle_loading(&self) {
        if let Ok(mut u) = self.udp.lock() {
            if let Some(tally) = &mut u.next_battle { tally.set_loading(); }
        }
    }

    /// Returns per-player status and network diagnostics (`stats`).
    pub fn stats(&self) -> Vec<Value> {
        self.udp.lock().map(|mut u| u.stats()).unwrap_or_default()
    }

    /// Returns endpoint-wide transport counters (`metrics`).
    pub fn transport_metrics(&self, reset: bool) -> Value {
        let mut metrics = self.udp.lock().map(|mut u| u.transport_metrics(reset)).unwrap_or_else(|_| json!({}));
        // Like the world tick, lifetime authority totals do not reset when
        // the operator asks for a fresh transport sampling window.
        metrics["distantCandidates"] = json!(self.world_ticks.distant.load(Ordering::Relaxed));
        metrics["suppressedUnits"] = json!(self.world_ticks.suppressed.load(Ordering::Relaxed));
        metrics["replayRequested"] = json!(self.world_ticks.requested.load(Ordering::Relaxed));
        metrics["replayRecording"] = json!(self.world_ticks.recording.load(Ordering::Relaxed));
        metrics["worldTickAttempts"] = json!(self.world_ticks.attempted.load(Ordering::Relaxed));
        metrics["worldTicksRefused"] = json!(self.world_ticks.refused.load(Ordering::Relaxed));
        metrics["worldTickErrors"] = json!(self.world_ticks.errors.load(Ordering::Relaxed));
        metrics
    }

    /// Enqueues a synthetic or recorded `Publication` frame for wire/transport tests.
    pub fn push_recorded_publication(&self, pub_frame: Publication) {
        let _ = self.world_tx.send(WorldCommand::PushPublication(pub_frame));
    }

    /// Ends this battle and passes its game port to the next one: the world and LAN threads stop and
    /// this battle's sessions are closed as by `close`, but the UDP socket stays open and the `/info`
    /// route goes on answering, with this battle's last answer in its loading state (the battle
    /// announced next, if any, is the one loading) until the next battle points it at its own (see
    /// [`GamePort`], [`InfoRoute`]).
    pub fn hand_over(mut self) -> GamePort {
        let info = self.info_route.take();
        let next = self.udp.lock().ok().and_then(|u| u.pending_match.as_ref().map(|(query, ..)| query.clone()));
        if let Some(route) = &info {
            route.loading(self.info(), next.as_deref());
        }
        self.stop_threads();
        // The battle's sessions close (their players follow to the next battle), but relay
        // allocations stay: they belong to the online registration, which carries on.
        if let Ok(mut udp) = self.udp.lock() {
            let now_ms = udp.now_ms();
            for id in udp.players() {
                udp.close_peer(&id, close_code::SHUTDOWN as u16, "server stopping", now_ms);
            }
        }
        GamePort {
            udp: Arc::clone(&self.udp),
            // Both constructors store Some, and only this consuming method takes it.
            info: info.expect("the /info route is kept until hand_over"),
        }
    }

    fn stop_threads(&mut self) {
        self.ready.store(false, Ordering::SeqCst);
        self.tick_stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.tick_thread.take() {
            if handle.join().is_err() {
                eprintln!("battle thread panicked; discarding its world and sessions");
            }
        }
        if let Some(mut lan) = self.lan.take() {
            lan.close();
        }
    }

    /// Stops the 60 Hz tick thread, LAN discovery responder, `/info` HTTP server, and UDP game port
    /// (`async close()`).
    pub fn close(&mut self) {
        self.stop_threads();
        // After hand_over the socket, its relay allocations and the `/info` route belong to the next battle.
        if let Some(route) = self.info_route.take() {
            drop(route);
            if let Ok(mut udp) = self.udp.lock() {
                udp.close_all();
            }
        }
    }
}

/// How a battle's `/info` route starts: kept from the battle before (answering through the load), or
/// on a listener this battle bound.
enum InfoStart {
    Kept(InfoRoute),
    Bind(TcpListener),
}

impl InfoStart {
    /// The route answering with `answer`, this battle's own, from now on.
    fn serve(self, answer: &Arc<RwLock<Value>>) -> InfoRoute {
        match self {
            Self::Kept(route) => {
                route.serve(answer);
                route
            }
            Self::Bind(listener) => InfoRoute::start(listener, answer),
        }
    }
}

/// Binds a fresh game port: the UDP socket and the `/info` listener on one number. Port 0 takes a free
/// number for both, binding either first in turn, up to 20 tries.
fn bind_game_port(
    game_port: u16,
    bind: Option<&str>,
    bind_udp: &dyn Fn(u16) -> Result<UdpGameServer, String>,
) -> Result<(Arc<Mutex<UdpGameServer>>, TcpListener), String> {
    if game_port != 0 {
        let udp = bind_udp(game_port)?;
        let listener = bind_info_tcp(udp.port, bind)?;
        return Ok((Arc::new(Mutex::new(udp)), listener));
    }
    let mut attempt = 0;
    loop {
        attempt += 1;
        let pair = if attempt % 2 == 1 {
            let listener = bind_info_tcp(0, bind)?;
            let port = listener
                .local_addr()
                .map_err(|e| format!("/info listener address: {e}"))?
                .port();
            bind_udp(port).map(|udp| (udp, listener))
        } else {
            let udp = bind_udp(0)?;
            bind_info_tcp(udp.port, bind).map(|listener| (udp, listener))
        };
        match pair {
            Ok((udp, listener)) => return Ok((Arc::new(Mutex::new(udp)), listener)),
            Err(e) if attempt >= 20 => return Err(e),
            Err(_) => {}
        }
    }
}

impl Drop for LocalDedicatedServer {
    fn drop(&mut self) {
        self.close();
    }
}

/// Composes the `/info` JSON payload (`const info = () => ({ ... })` in `startLocalServer`).
#[allow(clippy::too_many_arguments)]
pub fn build_info_json(
    id: &str,
    name: &str,
    content: &str,
    rotation: &[String],
    players: usize,
    max_players: usize,
    fingerprint: &str,
    query: &str,
    port: u16,
    browser: &BrowserInfo,
) -> Value {
    let mut map = Map::new();
    map.insert("id".to_string(), Value::String(id.to_string()));
    map.insert("name".to_string(), Value::String(name.to_string()));
    map.insert("protocol".to_string(), json!(network_contract::PROTOCOL));
    map.insert(
        "profile".to_string(),
        Value::String(network_contract::PROFILE.to_string()),
    );
    map.insert(
        "simulation".to_string(),
        Value::String(network_contract::SIMULATION.to_string()),
    );
    map.insert("content".to_string(), Value::String(content.to_string()));
    map.insert(
        "rotation".to_string(),
        Value::Array(rotation.iter().cloned().map(Value::String).collect()),
    );
    if let Some(games) = crate::config::published_games(rotation) {
        map.insert("games".to_string(), json!(games));
    }
    map.insert("players".to_string(), json!(players));
    map.insert("maxPlayers".to_string(), json!(max_players));
    map.insert(
        "relayPolicy".to_string(),
        Value::String("never".to_string()),
    );
    map.insert(
        "fingerprint".to_string(),
        Value::String(fingerprint.to_string()),
    );
    map.insert("query".to_string(), Value::String(query.to_string()));
    map.insert("port".to_string(), json!(port));
    map.insert("transport".to_string(), Value::String("udp".to_string()));
    browser.insert_into(&mut map);
    Value::Object(map)
}

/// The signed-hello descriptor of a battle: for a 2005 battle its mode,
/// qualified map, this match's token and the record table this build writes;
/// none for a 2004 battle.
pub fn match_descriptor(checked: &crate::config::CheckedContent, token: &str) -> Option<bfe_sim::wire::revisions::Descriptor> {
    match_descriptor_for(checked, token, false)
}

/// The default descriptor for a given kind of map. Live battles use their
/// admitted record table, which can also require scripted asteroid state.
pub fn match_descriptor_for(
    checked: &crate::config::CheckedContent,
    token: &str,
    has_space: bool,
) -> Option<bfe_sim::wire::revisions::Descriptor> {
    use bfe_sim::wire::revisions::{Table, WRITES, WRITES_SPACE};
    match_descriptor_with_table(checked, token, Table::of(if has_space { WRITES_SPACE } else { WRITES }))
}

fn match_descriptor_with_table(
    checked: &crate::config::CheckedContent,
    token: &str,
    records: bfe_sim::wire::revisions::Table,
) -> Option<bfe_sim::wire::revisions::Descriptor> {
    use bfe_sim::wire::revisions::Descriptor;
    if checked.family != bfe_family::GameFamily::Swbf2 { return None; }
    let entry = bfe_family::swbf2::Entry::parse_complete(checked.rotation.first()?)?;
    Some(Descriptor { mode: entry.mode.clone(), map: entry.qualified_map(), token: token.to_string(), records })
}

/// Spawns the non-blocking HTTP server serving `GET /info` on the TCP game port
/// (`http.createServer` in `startLocalServer`).
fn start_info_http_listener(
    listener: TcpListener,
    info: Arc<RwLock<Arc<RwLock<Value>>>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    let _ = listener.set_nonblocking(true);
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Windows hands the listener's non-blocking mode on to the accepted stream (Linux
                    // does not): a request still in flight would read as WouldBlock and be reset.
                    let _ = stream.set_nonblocking(false);
                    let _ = handle_info_request(&mut stream, &info);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    })
}

/// Binds the `/info` TCP listener on `config.bind ?? "::"` with IPv4 fallback (`0.0.0.0`) when IPv6
/// is unavailable (`try { await listen(config.bind ?? '::'); } catch ... await listen('0.0.0.0')`).
fn bind_info_tcp(port: u16, bind_host: Option<&str>) -> Result<TcpListener, String> {
    if let Some(host) = bind_host {
        let addr: SocketAddr = format!("{host}:{port}")
            .parse()
            .or_else(|_| format!("[{host}]:{port}").parse())
            .map_err(|e| format!("invalid bind address {host}:{port}: {e}"))?;
        return crate::sockets::tcp(addr)
            .map_err(|e| format!("failed to bind /info HTTP listener on {addr}: {e}"));
    }
    if let Ok(l6) = crate::sockets::tcp(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port)) {
        return Ok(l6);
    }
    crate::sockets::tcp(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))
        .map_err(|e| format!("failed to bind /info HTTP listener on port {port}: {e}"))
}

/// Handles a single HTTP request on the game port (`GET /info` -> 200 JSON with CORS `*`,
/// anything else -> 404,).
fn handle_info_request(stream: &mut TcpStream, route: &Arc<RwLock<Arc<RwLock<Value>>>>) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    // Read the whole request header before answering: a client may send it in several segments,
    // and closing with request bytes still unread makes the system reset the connection, which
    // the client sees as "connection reset" instead of the answer.
    let mut buf = [0u8; 2048];
    let mut n = 0;
    while n < buf.len() && !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
        let got = bfe_transport::tcp::read_before(stream, &mut buf[n..], deadline)?;
        if got == 0 {
            break;
        }
        n += got;
    }
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();
    if method == "GET" && path == "/info" {
        // The answer the route points at when the request is read (a battle's own, or the last one loading).
        let info = Arc::clone(&route.read().unwrap_or_else(|e| e.into_inner()));
        let body = serde_json::to_vec(&*info.read().unwrap_or_else(|e| e.into_inner())).unwrap_or_else(|_| b"{}".to_vec());
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        bfe_transport::tcp::write_all_before(stream, header.as_bytes(), deadline)?;
        bfe_transport::tcp::write_all_before(stream, &body, deadline)?;
    } else {
        bfe_transport::tcp::write_all_before(stream, b"HTTP/1.1 404 Not Found\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", deadline)?;
    }
    Ok(())
}

/// Each battle peer's measured round trip in milliseconds, by the roster slot
/// of its character: the sit-out score table's ping column.
/// A connected peer's tally in this battle (its row of the score table), if it has a player there.
fn tally_of(w: &crate::world_worker::NativeWorldHost, peer: &str) -> Option<crate::players::Tally> {
    let player = *w.native_by_client.get(peer).and_then(|native| w.player_by_native.get(native))?;
    let tick = w.tick;
    w.context.owned(|world| {
        let slot = bfe_sim::world::lobby::player_slot(world, player)?;
        let table = bfe_sim::world::lobby::table(world, tick);
        table.rows.iter().find(|row| row.slot == slot).map(|row| crate::players::Tally { kills: row.kills, deaths: row.deaths, points: row.points })
    }).ok().flatten()
}

/// Tells the recorder a battle ended (or, `stopped`, that the server stopped it before its end):
/// how many human players it had, and each connected player's tally, all from one score table.
fn note_end(w: &crate::world_worker::NativeWorldHost, battle: &crate::players::Battle, stopped: bool) {
    let tick = w.tick;
    let players: Vec<(String, u32)> = (1u32..=256)
        .filter_map(|native| {
            let peer = w.client_by_native.get(&native)?;
            let player = *w.player_by_native.get(&native)?;
            Some((peer.clone(), player))
        })
        .collect();
    let (humans, tallies) = w.context.owned(|world| {
        let table = bfe_sim::world::lobby::table(world, tick);
        let humans = table.rows.iter().filter(|row| row.human).count();
        let tallies: Vec<(String, crate::players::Tally)> = players.iter().filter_map(|(peer, player)| {
            let slot = bfe_sim::world::lobby::player_slot(world, *player)?;
            table.rows.iter().find(|row| row.slot == slot)
                .map(|row| (peer.clone(), crate::players::Tally { kills: row.kills, deaths: row.deaths, points: row.points }))
        }).collect();
        (humans, tallies)
    }).unwrap_or_default();
    crate::players::note(crate::players::Event::End { battle: battle.clone(), humans: u32::try_from(humans).unwrap_or(u32::MAX), tallies, stopped });
}

/// Each player's team and score for the operator, who asked for them lately.
fn note_standings(w: &crate::world_worker::NativeWorldHost, u: &mut UdpGameServer) {
    if !u.standings_wanted() { return; }
    let tick = w.tick;
    let Ok(table) = w.context.owned(|world| bfe_sim::world::lobby::table(world, tick)) else { return };
    let mut ids = u.players();
    ids.sort_unstable();
    for id in ids {
        let player = w.native_by_client.get(&id).and_then(|native| w.player_by_native.get(native)).copied();
        let slot = player.and_then(|player| w.context.owned(|world| bfe_sim::world::lobby::player_slot(world, player)).ok().flatten());
        let standing = slot.and_then(|slot| table.rows.iter().find(|row| row.slot == slot))
            .map(|row| {
                let name = table.teams.iter().find(|team| team.team == row.team).map_or(String::new(), |team| team.label.clone());
                (row.team, name, crate::players::Tally { kills: row.kills, deaths: row.deaths, points: row.points })
            });
        if let Some(peer) = u.peers.get_mut(&id) { peer.standing = standing; }
    }
}

fn lobby_pings(w: &crate::world_worker::NativeWorldHost, u: &UdpGameServer) -> Vec<(u16, u16)> {
    let mut pings = Vec::with_capacity(w.native_by_client.len());
    for (id, peer) in &u.peers {
        let Some(player) = w.native_by_client.get(id).and_then(|native| w.player_by_native.get(native)) else { continue };
        let Some(rtt) = peer.session.rtt.or(peer.peer.last_rtt).filter(|rtt| rtt.is_finite() && *rtt >= 0.) else { continue };
        if let Ok(Some(slot)) = w.context.owned(|world| bfe_sim::world::lobby::player_slot(world, *player)) {
            pings.push((slot, rtt.round().min(65_534.) as u16));
        }
    }
    pings
}

#[cfg(test)]
mod bot_hold_tests {
    use super::{BotHold, BotHoldSettings, StartHold, WAITING_FOR_PLAYERS};
    use std::time::{Duration, Instant};

    fn hold(min: usize, mode: BotHold, longest: u32) -> (StartHold, Instant) {
        let mut hold = StartHold::new(min, BotHoldSettings { mode, longest: Duration::from_secs(longest.into()) });
        let born = Instant::now();
        hold.born = Some(born);
        (hold, born)
    }

    // Off holds nothing, with or without Min Players to Start met, exactly as before the
    // hold existed; its longest wait never releases a battle Min Players still waits for.
    #[test]
    fn off_holds_nothing_and_min_players_still_waits() {
        let (off, born) = hold(0, BotHold::Off, 10);
        assert!(off.started && !off.shows(), "a battle with neither wait starts at once");
        let (mut min, _) = hold(2, BotHold::Off, 10);
        assert!(!min.ready(1, false, born) && !min.shows());
        assert!(!min.ready(1, true, born + Duration::from_secs(60)), "no longest wait without a bot hold");
        assert!(min.ready(2, false, born));
        assert_eq!(min.line(1, born), WAITING_FOR_PLAYERS);
    }

    // The first player's spawn releases the hold, his being in does not; nobody in does not,
    // until the longest wait, which also releases a battle still short of Min Players to Start.
    #[test]
    fn the_first_spawn_releases_and_the_longest_wait_bounds_it() {
        let (mut first, born) = hold(0, BotHold::FirstPlayer, 30);
        assert!(!first.started);
        assert!(!first.ready(0, false, born + Duration::from_secs(29)));
        assert!(first.ready(0, false, born + Duration::from_secs(30)), "an empty server starts anyway");
        let (mut first, born) = hold(0, BotHold::FirstPlayer, 30);
        let came = born + Duration::from_secs(20);
        assert!(!first.ready(1, false, came), "he is still choosing");
        assert_eq!(first.line(1, came), "Spawn to start the battle ...");
        assert!(!first.ready(1, false, came + Duration::from_secs(29)), "the longest wait runs again from him");
        assert!(first.ready(1, true, came + Duration::from_secs(5)));
        assert!(first.ready(1, false, came + Duration::from_secs(30)), "a player who never chooses holds nobody up for good");
        let (mut both, born) = hold(4, BotHold::FirstPlayer, 30);
        assert!(!both.ready(1, true, born), "Min Players to Start still waits");
        assert_eq!(both.line(1, born), WAITING_FOR_PLAYERS);
        assert!(both.ready(4, true, born));
        assert!(both.ready(1, true, born + Duration::from_secs(30)), "the longest wait bounds the pair of them");
    }

    // The countdown runs from the first player in, not from the battle's load: a player who
    // takes longer than the countdown to load still gets all of it, even past the longest wait.
    // It does not restart when that player leaves, its line counts the whole seconds left, and a
    // later player does not begin it again.
    #[test]
    fn the_countdown_runs_from_the_first_player_in() {
        let (mut cd, born) = hold(0, BotHold::Countdown(10), 65);
        assert!(!cd.ready(0, false, born + Duration::from_secs(60)), "nobody in: the countdown has not begun");
        assert_eq!(cd.line(0, born + Duration::from_secs(60)), WAITING_FOR_PLAYERS);
        let first = born + Duration::from_secs(60);
        assert!(!cd.ready(1, true, first), "a spawn asked for early waits for the count");
        assert_eq!(cd.line(1, first), "Battle starts in 10 seconds ...");
        assert_eq!(cd.line(1, first + Duration::from_millis(9_500)), "Battle starts in 1 second ...");
        assert!(!cd.ready(0, true, first + Duration::from_secs(9)), "the first player left: it runs on");
        assert!(!cd.ready(2, true, first + Duration::from_secs(9)), "a second player does not restart it");
        assert!(cd.ready(2, false, first + Duration::from_secs(10)));
        assert_eq!(cd.line(2, first + Duration::from_secs(10)), WAITING_FOR_PLAYERS, "over: no countdown line");
    }

    // The settings read the config's words, with the config's own clamps for a value set
    // straight on the struct.
    #[test]
    fn the_hold_settings_read_the_config() {
        let of = |mode: &str, seconds: u32, longest: u32| {
            BotHoldSettings::of(&crate::config::ServerConfig { bot_hold: mode.into(), bot_hold_seconds: seconds, bot_hold_max_seconds: longest, ..Default::default() })
        };
        assert_eq!(of("off", 10, 120).mode, BotHold::Off);
        assert_eq!(of("firstPlayer", 10, 120).mode, BotHold::FirstPlayer);
        assert_eq!(of("countdown", 25, 300).mode, BotHold::Countdown(25));
        assert_eq!(of("countdown", 25, 300).longest, Duration::from_secs(300));
        assert_eq!(of("anything", 0, 0).mode, BotHold::Off);
        assert_eq!(of("countdown", 0, 99999).mode, BotHold::Countdown(1));
        assert_eq!(of("countdown", 0, 99999).longest, Duration::from_secs(3600));
    }

    #[test]
    fn health_tick_advances_while_waiting_only_for_a_live_admitted_world() {
        use super::should_advance_health_tick as adv;
        // Normal running battle or bot hold: advances on a real tick, stops on failure or stalled tick.
        assert!(adv(true, false, false, true));
        assert!(!adv(false, false, false, true));
        assert!(!adv(true, false, true, true));
        assert!(!adv(true, false, false, false));
        // Min Players to Start (no bot hold, world stays at tick 0): advances only while admitted and unpoisoned.
        assert!(adv(false, true, false, true));
        assert!(!adv(false, true, false, false));
        assert!(!adv(false, true, true, true));
    }
}

#[cfg(test)]
mod listed_query_capture {
    // The battle queries this server lists (the `query` of its /info, LAN reply and directory
    // heartbeat), built by the same calls a starting battle makes: the rotation entry's query,
    // the operator's rules, the match token, then the browser information. Run with
    // `--ignored --nocapture`; the directory's tests are made from these lines.
    #[test]
    #[ignore = "prints the battle queries bfeserver lists"]
    fn capture_listed_battle_queries() {
        use serde_json::json;
        let names = crate::browser_info::map_names("/nonexistent");
        let cases = [
            ("2004-default", "swbf1/nab2:rep:conquest", json!({})),
            ("2004-all-rules", "swbf1/bes2:imp:conquest", json!({"ai": "classic", "aiDifficulty": "hard", "aiUnitsPerTeam": 8,
                "padAimAssist": true, "friendlyFire": false, "spawnProtection": 5})),
            ("2005-con-all-rules", "swbf2/tat2:gcw:con", json!({"ai": "enhanced", "aiDifficulty": "easy", "padAimAssist": true,
                "friendlyFire": false, "spawnProtection": 10, "spawnWave": 5, "modeRules": {"conquestAiUnits": 20, "conquestTimer": 15,
                "conquestReinforcements": 150, "heroes": 1, "heroUnlock": 1, "heroPoints": 12, "heroSeconds": 45, "heroAssign": 2,
                "heroReturn": 90}})),
            ("2005-ass", "swbf2/spa6:cw:ass", json!({"ai": "classic", "modeRules": {"assaultAiUnits": 16, "assaultScore": 250, "heroes": 0}})),
            ("2005-hunt", "swbf2/geo1:cw:hunt", json!({"ai": "off", "spawnWave": 0, "modeRules": {"huntTimer": 5, "huntScore": 40}})),
            ("2005-eli-default", "swbf2/tat2:gcw:eli", json!({})),
        ];
        for (name, entry, rules) in cases {
            let mut value = rules;
            value["rotation"] = json!([entry]);
            let config = crate::config::ServerConfig::from_json_value(&value).unwrap();
            let first = crate::config::query_for_rotation(entry, &config.ai).unwrap();
            let query = super::with_match_param(&super::battle_query(&first, &config), &super::random_match_hex());
            let listed = crate::browser_info::browser_info(&config, &query, 0, &names, 0).query.unwrap();
            println!("LISTED {name} {listed}");
        }
    }
}

#[cfg(test)]
mod match_start_tests {
    use super::MatchStart;
    use bfe_family::GameFamily::{Swbf1, Swbf2};

    #[test]
    fn a_caught_simulation_panic_stops_retries_but_a_refused_tick_does_not() {
        use std::sync::atomic::Ordering;
        let context = bfe_sim::abi::context::Context::new();
        let ticks = super::WorldTickCounters::default();
        assert!(ticks.can_retry(&context, "native world refused authoritative tick", false));
        let error = context.owned(|_| panic!("test world failure")).unwrap_err();
        assert!(!ticks.can_retry(&context, &error.to_string(), true));
        assert_eq!(ticks.refused.load(Ordering::Relaxed), 1);
        assert_eq!(ticks.errors.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn battle_exit_clears_readiness_during_unwind() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let ready = AtomicBool::new(true);
        let result = std::thread::scope(|threads| {
            threads.spawn(|| {
                let _on_exit = super::BattleReadiness(&ready);
                std::panic::resume_unwind(Box::new("test battle failure"));
            }).join()
        });
        assert!(result.is_err());
        assert!(!ready.load(Ordering::Acquire));
    }

    #[test]
    fn announced_rotation_reuses_the_game_and_exact_query() {
        let first = "?map=co%75rt&side=imp&seed=2";
        let raw = "?map=co%75rt&side=imp&seed=2&ff=0&match=abc";
        let config = |friendly_fire: bool| crate::config::ServerConfig { friendly_fire, ..Default::default() };
        let announced = || MatchStart::Announced { family: Swbf1, token: "abc", query: raw };
        assert_eq!(announced().query(Swbf1, first, &config(false)).unwrap(), raw);
        assert!(announced().query(Swbf1, "?map=court&side=imp&seed=2", &config(false)).is_err());
        assert!(announced().query(Swbf1, first, &config(true)).is_err());
        assert!(announced().query(Swbf2, first, &config(false)).is_err());
        // The operator's bot settings are part of the announced battle.
        let rules = crate::config::ServerConfig { ai_difficulty: Some("hard".into()), ai_units_per_team: Some(24), ..Default::default() };
        let with_rules = "?map=co%75rt&side=imp&seed=2&tier=hard&bots=24&match=abc";
        let announced = MatchStart::Announced { family: Swbf1, token: "abc", query: with_rules };
        assert_eq!(announced.query(Swbf1, first, &rules).unwrap(), with_rules);
        assert!(announced.query(Swbf1, first, &config(true)).is_err());
    }
}
