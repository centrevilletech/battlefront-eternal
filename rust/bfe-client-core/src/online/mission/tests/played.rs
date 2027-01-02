//! A scripted 2005 battle on a real server, played by a client with the
//! battle's content: the mission is an invented one that scores and ends by
//! itself (`tests/fixtures/mission-scripts/belfry.lua`).
use super::super::*;
use crate::generated_input::{ClientAction, ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use crate::online::{info, input::Sender, match2005};
use bfe_family::GameFamily;
use bfe_server::{config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer};
use bfe_sim::battle::script::state::CompactOutcome;
use bfe_sim::wire::revisions::Checks;
use bfe_transport::{connection::Lane, endpoint::Endpoint};
use std::{collections::VecDeque, time::{Duration, Instant}};

#[path = "../../../../../bfe-server/tests/common/mod.rs"]
mod common;

/// The parts of a HUD the observation reads, without one: the player's spawn
/// summary as the HUD takes it from the summaries the server sends him.
#[derive(Default)]
struct Plain(HudOwnSummary);
impl Panel for Plain {
    fn summary(&self) -> &HudOwnSummary { &self.0 }
    fn health(&self, _: usize) -> f64 { 300. }
    fn loadout(&self, _: u32) -> Option<(Loadout, usize)> { None }
}
impl Plain {
    fn read(&mut self, receiver: &Receiver) {
        for field in receiver.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::SUMMARY) && f.row[r::SCHEMA] == 3. && f.length >= 24) {
            self.0.read(&field.bytes[..field.length]);
        }
    }
}

/// What one player's client saw of the battle.
#[derive(Default)]
struct Seen {
    alive: bool,
    scores: Vec<[u32; 2]>,
    phases: Vec<(bool, bool, bool)>,
    outcome: Option<CompactOutcome>,
    messages: Vec<String>,
    cues: Vec<(bool, String)>,
    due: Vec<u32>,
    objectives: Vec<Vec<(i32, String)>>,
    last: Option<Box<Observation>>,
}

/// `work` on a thread of its own, `turn` again and again until it is done.
fn meanwhile<T: Send>(work: impl FnOnce() -> T + Send, mut turn: impl FnMut()) -> T {
    std::thread::scope(|scope| {
        let worker = scope.spawn(work);
        while !worker.is_finished() {
            turn();
            std::thread::yield_now();
        }
        worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// A turn of each player who is in already, with nothing pressed.
fn idle_turns(players: &mut [Player]) {
    for player in players { player.turn(|_| (ClientCommand::default(), ClientLook::default())); }
}

/// A battle's content, by the query it was loaded for: players of one battle need it read only once.
type Loaded = Option<(String, bfe_content_native::BattleContent)>;

/// A client in `server`'s battle with the content of `root`, driven as the
/// client's loop drives it, from the server's signed answer on.
struct Player {
    endpoint: Box<Endpoint>,
    receiver: Box<Receiver>,
    sender: Box<Sender>,
    replay: Replay,
    started: bool,
    next: Instant,
    /// What the server sent and when it is let in: `delay` after it came, and
    /// on a rough way some snapshots and corrections later than what follows
    /// them, and some never.
    delay: Duration,
    rough: bool,
    states: u64,
    due: VecDeque<(Instant, bool, Vec<u8>, f64)>,
    /// Bytes received on every lane, and the `entity-edge-results` messages and their bytes.
    received: usize,
    results: [usize; 2],
    /// A fault the receiver met ends this player's turns instead of failing
    /// the test: the join matrix records it.
    lenient: bool,
}

type PreparedJoin = (info::Server, crate::online::selection::Selection, Box<Endpoint>);

impl Player {
    fn join(server: &LocalDedicatedServer, root: &std::path::Path, key: &std::path::Path, delay: Duration) -> Self {
        Self::join_at(&format!("127.0.0.1:{}", server.port), root, key, delay)
    }

    fn join_at(address: &str, root: &std::path::Path, key: &std::path::Path, delay: Duration) -> Self {
        Self::try_join_at(address, root, key, delay).unwrap()
    }

    /// A 2004 battle's join as the client makes it (the released hello, no
    /// signed match), every refusal as its text.
    fn try_join_2004(address: &str, root: &std::path::Path, key: &std::path::Path) -> Result<Self, String> {
        let join = info::prepare(address, root, key, "Pilot", None, None, bfe_test_gate::OPEN).map_err(|e| e.to_string())?;
        Self::from_join_2004(join, root)
    }

    fn from_join_2004((reply, selection, endpoint): PreparedJoin, root: &std::path::Path) -> Result<Self, String> {
        if selection.family != GameFamily::Swbf1 || selection.sits_out() { return Err("not a 2004 battle the client plays".into()); }
        let query = bfe_content::mission::Query::parse(&reply.query);
        let (mut loader, map) = bfe_content_native::loader::Loader::for_map(root, query.get("map"));
        (loader.compressed, loader.max_texture_size) = (false, 4096);
        let content = loader.load_for_family(GameFamily::Swbf1, map, &reply.query)?;
        let replay = Replay::new(&content)?;
        let defs = content.defs()?;
        let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf1);
        let bounds = bfe_sim::wire::bounds::for_battle(GameFamily::Swbf1, &content.content.battle.map_data).map_err(|e| e.to_string())?;
        let mut receiver = Box::new(Receiver::with_bounds(descriptor, bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = GameFamily::Swbf1;
        let sender = Box::new(Sender::new(&[]));
        Ok(Self { endpoint, receiver, sender, replay, started: false, next: Instant::now(), delay: Duration::ZERO, rough: false, states: 0, due: VecDeque::new(), received: 0, results: [0; 2], lenient: false })
    }

    /// A join as the client makes it, every refusal as its text.
    fn try_join_at(address: &str, root: &std::path::Path, key: &std::path::Path, delay: Duration) -> Result<Self, String> {
        Self::try_join_beside(address, root, key, delay, &mut [], &mut None)
    }

    /// `try_join_at` while the players in `beside` play on, idle: the server lets go of a player it hears nothing
    /// from, and another one's join can take that long on a busy machine. The first one's content is `loaded` for the next.
    fn try_join_beside(address: &str, root: &std::path::Path, key: &std::path::Path, delay: Duration, beside: &mut [Player], loaded: &mut Loaded) -> Result<Self, String> {
        let prepare = || info::prepare(address, root, key, "Pilot", None, None, bfe_test_gate::OPEN).map_err(|e| e.to_string());
        let join = meanwhile(prepare, || idle_turns(beside))?;
        Self::from_join_beside(join, root, delay, beside, loaded)
    }

    fn from_join_2005(join: PreparedJoin, root: &std::path::Path, delay: Duration) -> Result<Self, String> {
        Self::from_join_beside(join, root, delay, &mut [], &mut None)
    }

    fn from_join_beside((reply, mut selection, mut endpoint): PreparedJoin, root: &std::path::Path, delay: Duration, beside: &mut [Player], loaded: &mut Loaded) -> Result<Self, String> {
        if selection.sits_out() { return Err("a client with the map sits the battle out".into()); }
        let query = bfe_family::swbf2::content_query(&reply.query, &selection.map).ok_or("no content query")?;
        if loaded.as_ref().is_none_or(|(battle, _)| *battle != query) {
            let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
            let folder = GameFamily::Swbf2.content_dir(root);
            let content = crate::scene::Scene::online_content_swbf2(&folder, &selection.map, &query, textures, selection.pinned.take())?;
            *loaded = Some((query, content));
        }
        let Some((_, content)) = &*loaded else { return Err("no content".into()) };
        let mut replay = Replay::new(content)?;
        idle_turns(beside);
        let defs = content.defs()?;
        let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
        let bounds = bfe_sim::wire::bounds::for_battle(GameFamily::Swbf2, &content.content.battle.map_data).map_err(|e| e.to_string())?;
        let mut receiver = Box::new(Receiver::with_bounds(descriptor, bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = GameFamily::Swbf2;
        receiver.ground_doors = replay.ground_doors.take();
        if let Some(space) = &replay.space {
            let meta = space.meta.clone();
            receiver.space = Some(crate::local::space::History::new(meta.counts));
            receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(
                meta,
                bounds,
            )));
        }
        let sender = Box::new(Sender::with_inputs(&[], crate::input_family::WireInputs::new(GameFamily::Swbf2)));

        // The signed answer before anything the server sends is read.
        let expected = selection.join.clone().ok_or("no 2005 join")?;
        let mut held = match2005::Held::default();
        let start = Instant::now();
        while !endpoint.ready() {
            idle_turns(beside);
            let mut kept = true;
            endpoint.pump(&mut |lane, text, bytes, now| if text || lane == Lane::State { kept &= held.hold(text, bytes, now); }).map_err(|e| e.to_string())?;
            if !kept { return Err("more than the client holds before the signed answer".into()); }
            if start.elapsed() >= Duration::from_secs(20) { return Err("no signed answer within 20 s".into()); }
            std::thread::sleep(Duration::from_millis(2));
        }
        let joined = match2005::accept(&endpoint.server_hello, &expected).map_err(|e| format!("{e:?}"))?;
        if joined.role != match2005::Role::Battle { return Err(format!("joined as {:?}", joined.role)); }
        receiver.network.borrow_mut().check_records(Box::new(Checks::new(joined.plan.clone(), replay.swbf2_classes.clone())));
        receiver.swbf2_plan = Some(joined.plan.clone());
        for (text, bytes, now) in held.drain() { receiver.message(text, &bytes, now); }
        Ok(Self { endpoint, receiver, sender, replay, started: false, next: Instant::now(), delay, rough: false, states: 0, due: VecDeque::new(), received: 0, results: [0; 2], lenient: false })
    }

    /// Takes what has arrived and, every sixtieth of a second, sends the
    /// command given for it; whether this turn sent one.
    fn turn(&mut self, command: impl FnOnce(&Receiver) -> (ClientCommand, ClientLook)) -> bool {
        self.turn_flight(|r| {
            let (cmd, look) = command(r);
            (cmd, look, ClientFlightCommand::default())
        })
    }

    fn turn_flight(
        &mut self,
        command: impl FnOnce(&Receiver) -> (ClientCommand, ClientLook, ClientFlightCommand),
    ) -> bool {
        let Self { endpoint, receiver, sender, replay, due, delay, rough, states, received, results, lenient, .. } = self;
        if *lenient && receiver.error().is_some() { return false; }
        endpoint.pump(&mut |lane, text, bytes, now| if text || lane == Lane::State {
            *received += bytes.len();
            if text && bytes.windows(21).any(|w| w == b"\"entity-edge-results\"") {
                results[0] += 1;
                results[1] += bytes.len();
            }
            let mut late = *delay;
            if !text && *rough {
                *states += 1;
                if *states % 11 == 7 { return; }
                if *states % 5 == 3 { late += Duration::from_millis(45); }
                if *states % 7 == 5 { late += Duration::from_millis(90); }
            }
            due.push_back((Instant::now() + late, text, bytes.to_vec(), now + late.as_secs_f64() * 1000.));
        }).unwrap();
        // In the order they arrive, which on a rough way is not the one they left in.
        due.make_contiguous().sort_by_key(|(at, ..)| *at);
        while due.front().is_some_and(|(at, ..)| *at <= Instant::now()) {
            let (_, text, bytes, now) = due.pop_front().unwrap();
            receiver.message(text, &bytes, now);
        }
        if *lenient && receiver.error().is_some() { return false; }
        assert_eq!(receiver.error(), None);
        while let Some(bytes) = receiver.pong() {
            if !endpoint.send(Lane::Events, true, bytes).unwrap() { break; }
            receiver.pong_sent();
        }
        replay.apply_flight_welcome(receiver).unwrap();
        if receiver.welcomed && !self.started {
            self.started = endpoint.send(Lane::Events, true, br#"{"type":"call","id":1,"method":"start","args":{}}"#).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
        let now = Instant::now();
        if now < self.next { return false; }
        self.next = (self.next + Duration::from_micros(16_667)).max(now);
        sender.feedback(receiver);
        receiver.clock.advance(1. / 60.).unwrap();
        let (command, look, flight) = command(receiver);
        sender.tick(&command, &look, &flight, receiver, 30. + delay.as_secs_f64() * 1000., endpoint.now());
        sender.spawn(receiver);
        sender.send(endpoint, receiver).unwrap();
        endpoint.flush().unwrap();
        true
    }
}

/// One client driven against an in-process `NativeWorldHost` on a deterministic
/// 60 Hz virtual clock: the same wire encoding, `Checks`, `Receiver`, `Sender`,
/// `Replay`, `Clock`, and simulated latency/loss/reordering as a live battle,
/// without wall-clock timeouts or OS thread scheduling under machine load.
struct SteppedClient {
    id: String,
    receiver: Box<Receiver>,
    sender: Box<Sender>,
    replay: Replay,
    delay_ms: f64,
    rough: bool,
    states: u32,
    to_client: VecDeque<(f64, bool, Vec<u8>)>,
    to_server: VecDeque<(f64, bool, Vec<u8>)>,
    /// What the client sends arrives `up_ms` later, held back to the next
    /// multiple of `up_batch_ms` when that is set (several input packets in
    /// one server tick); inside `burst` (virtual ms) every state packet and
    /// input packet is lost both ways; until `states_lost_until` the state
    /// packets the server sends him are lost.
    up_ms: f64,
    up_batch_ms: f64,
    burst: Option<(f64, f64)>,
    states_lost_until: f64,
    /// A planned link of his own in place of all the above (`poor_link`).
    link: Option<poor_link::Link>,
    /// When kept: every message his receiver was given, in order.
    tape: Option<Tape>,
}

/// Received messages in order: text or not, arrival time, bytes.
type Tape = Vec<(bool, f64, Vec<u8>)>;

/// What scripted players need of a 2005 battle's content, loaded once for all of them: the content (each builds
/// its own replay from it, which they never run), the registry their receivers check records against, the
/// battle's bounds and the classes' movement.
struct LightKit {
    content: bfe_content_native::BattleContent,
    descriptor: serde_json::Value,
    bounds: bfe_sim::wire::PositionBounds,
    classes: Vec<Option<bfe_sim::movement::soldier::swbf2::Tuning>>,
}

impl LightKit {
    fn load(root: &std::path::Path, entry: &str, ai: &str) -> Self {
        let query = bfe_server::config::query_for_rotation(entry, ai).unwrap();
        let bare_map = bfe_family::swbf2::Entry::parse_complete(entry).unwrap().map;
        let content_query = bfe_family::swbf2::content_query(&query, &bare_map).unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let folder = GameFamily::Swbf2.content_dir(root);
        let content = crate::scene::Scene::online_content_swbf2(&folder, &bare_map, &content_query, textures, None).unwrap();
        let classes = Replay::new(&content).unwrap().swbf2_classes;
        let defs = content.defs().unwrap();
        let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
        let bounds = bfe_sim::wire::bounds::for_battle(GameFamily::Swbf2, &content.content.battle.map_data).unwrap();
        Self { content, descriptor, bounds, classes }
    }
}

/// Pre-loaded client content shared across read-only test runs for the same fixture.
struct LoadedKit {
    family: GameFamily,
    content: bfe_content_native::BattleContent,
    descriptor: serde_json::Value,
    bounds: bfe_sim::wire::PositionBounds,
}

impl LoadedKit {
    fn load(root: &std::path::Path, entry: &str, ai: &str, family: GameFamily) -> Self {
        let query = bfe_server::config::query_for_rotation(entry, ai).unwrap();
        let content = match family {
            GameFamily::Swbf1 => {
                let map = bfe_content::mission::Query::parse(&query);
                let (mut loader, map) = bfe_content_native::loader::Loader::for_map(root, map.get("map"));
                (loader.compressed, loader.max_texture_size) = (false, 4096);
                loader.load_for_family(family, map, &query).unwrap()
            }
            GameFamily::Swbf2 => {
                let bare_map = bfe_family::swbf2::Entry::parse_complete(entry).unwrap().map;
                let content_query = bfe_family::swbf2::content_query(&query, &bare_map).unwrap();
                let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
                let folder = family.content_dir(root);
                crate::scene::Scene::online_content_swbf2(&folder, &bare_map, &content_query, textures, None).unwrap()
            }
        };
        let defs = content.defs().unwrap();
        let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, family);
        let bounds = bfe_sim::wire::bounds::for_battle(family, &content.content.battle.map_data).unwrap();
        Self { family, content, descriptor, bounds }
    }
}

/// An in-process authoritative battle and its connected clients, stepped
/// tick by tick on a virtual clock (`now += 1000 / 60` ms).
struct SteppedBattle {
    host: bfe_server::world_worker::NativeWorldHost,
    now: f64,
    clients: Vec<SteppedClient>,
    /// The players whose received messages are kept from their join on (`SteppedClient::tape`).
    taping: std::collections::HashSet<&'static str>,
}

impl SteppedBattle {
    fn start(root: &std::path::Path, entry: &str, ai: &str) -> Self {
        Self::start_with(root, entry, ai, true)
    }

    /// [`SteppedBattle::start`] with the host's friendly fire on or off.
    fn start_with(root: &std::path::Path, entry: &str, ai: &str, friendly_fire: bool) -> Self {
        let query = bfe_server::config::query_for_rotation(entry, ai).unwrap();
        let query = bfe_server::config::with_friendly_fire(&query, friendly_fire);
        let host = bfe_server::world_worker::NativeWorldHost::load_battle(
            root, bfe_server::config::rotation_family(entry), &query, 1, bfe_test_gate::OPEN,
        ).unwrap_or_else(|why| panic!("test battle refused: {why}"));
        Self { host, now: 1000., clients: Vec::new(), taping: Default::default() }
    }

    fn join(
        &mut self,
        root: &std::path::Path,
        entry: &str,
        ai: &str,
        id: &str,
        auto_spawn: bool,
        auto_assign_teams: bool,
        delay_ms: f64,
        rough: bool,
    ) -> usize {
        self.join_with_support(root, entry, ai, id, auto_spawn, auto_assign_teams, delay_ms, rough, bfe_sim::wire::revisions::SUPPORTS)
    }

    fn join_with_support(
        &mut self, root: &std::path::Path, entry: &str, ai: &str, id: &str,
        auto_spawn: bool, auto_assign_teams: bool, delay_ms: f64, rough: bool,
        supports: &[bfe_sim::wire::revisions::Support],
    ) -> usize {
        use bfe_sim::wire::revisions::{self, Supports, Table, WRITES, WRITES_SPACE};
        let query = bfe_server::config::query_for_rotation(entry, ai).unwrap();
        let family = self.host.family;
        let content = match family {
            GameFamily::Swbf1 => {
                let map = bfe_content::mission::Query::parse(&query);
                let (mut loader, map) = bfe_content_native::loader::Loader::for_map(root, map.get("map"));
                (loader.compressed, loader.max_texture_size) = (false, 4096);
                loader.load_for_family(family, map, &query).unwrap()
            }
            GameFamily::Swbf2 => {
                let bare_map = bfe_family::swbf2::Entry::parse_complete(entry).unwrap().map;
                let content_query = bfe_family::swbf2::content_query(&query, &bare_map).unwrap();
                let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
                let folder = family.content_dir(root);
                crate::scene::Scene::online_content_swbf2(&folder, &bare_map, &content_query, textures, None).unwrap()
            }
        };
        let replay = Replay::new(&content).unwrap();
        let defs = content.defs().unwrap();
        let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, family);
        let bounds = bfe_sim::wire::bounds::for_battle(family, &content.content.battle.map_data).unwrap();
        let mut receiver = Box::new(Receiver::with_bounds(descriptor, bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = family;
        if let Some(space) = &replay.space {
            let meta = space.meta.clone();
            receiver.space = Some(crate::local::space::History::new(meta.counts));
            receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(meta, bounds)));
        }
        if family == GameFamily::Swbf2 {
            let table = Table::of(if self.host.has_space() { WRITES_SPACE } else { WRITES });
            let plan = revisions::plan(&table, &Supports::of(supports)).unwrap();
            receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), replay.swbf2_classes.clone())));
            receiver.swbf2_plan = Some(plan);
        }
        let now = self.now;
        let mut tape = self.taping.contains(id).then(Vec::new);
        let registry = serde_json::to_vec(&self.host.registry_message()).unwrap();
        receiver.message(true, &registry, now);
        let welcome = self.host.add_player(id, id, false, auto_spawn, !auto_assign_teams).unwrap();
        if let Some(plan) = &receiver.swbf2_plan {
            self.host.set_plan(id, Some(plan.clone()));
        }
        let welcome = serde_json::to_vec(&self.host.welcome_message(&serde_json::json!({}), "server", &welcome)).unwrap();
        receiver.message(true, &welcome, now);
        if let Some(tape) = &mut tape {
            tape.extend([(true, now, registry), (true, now, welcome)]);
        }
        self.host.handle_start(id, now);
        assert_eq!(receiver.error(), None);
        let sender = Box::new(Sender::with_inputs(&[], crate::input_family::WireInputs::new(family)));
        self.clients.push(SteppedClient {
            id: id.to_owned(),
            receiver,
            sender,
            replay,
            delay_ms,
            rough,
            states: 0,
            to_client: VecDeque::new(),
            to_server: VecDeque::new(),
            up_ms: 0.,
            up_batch_ms: 0.,
            burst: None,
            states_lost_until: 0.,
            link: None,
            tape,
        });
        self.clients.len() - 1
    }

    /// Joins a client using pre-loaded immutable content (`LoadedKit`) without reloading from disk.
    fn join_loaded(
        &mut self,
        kit: &LoadedKit,
        id: &str,
        auto_spawn: bool,
        auto_assign_teams: bool,
        delay_ms: f64,
        rough: bool,
    ) -> usize {
        use bfe_sim::wire::revisions::{self, Supports, Table, SUPPORTS, WRITES, WRITES_SPACE};
        let family = kit.family;
        let replay = Replay::new(&kit.content).unwrap();
        let mut receiver = Box::new(Receiver::with_bounds(kit.descriptor.clone(), kit.bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = family;
        if let Some(space) = &replay.space {
            let meta = space.meta.clone();
            receiver.space = Some(crate::local::space::History::new(meta.counts));
            receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(meta, kit.bounds)));
        }
        if family == GameFamily::Swbf2 {
            let table = Table::of(if self.host.has_space() { WRITES_SPACE } else { WRITES });
            let plan = revisions::plan(&table, &Supports::of(SUPPORTS)).unwrap();
            receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), replay.swbf2_classes.clone())));
            receiver.swbf2_plan = Some(plan);
        }
        let now = self.now;
        let mut tape = self.taping.contains(id).then(Vec::new);
        let registry = serde_json::to_vec(&self.host.registry_message()).unwrap();
        receiver.message(true, &registry, now);
        let welcome = self.host.add_player(id, id, false, auto_spawn, !auto_assign_teams).unwrap();
        if let Some(plan) = &receiver.swbf2_plan {
            self.host.set_plan(id, Some(plan.clone()));
        }
        let welcome = serde_json::to_vec(&self.host.welcome_message(&serde_json::json!({}), "server", &welcome)).unwrap();
        receiver.message(true, &welcome, now);
        if let Some(tape) = &mut tape {
            tape.extend([(true, now, registry), (true, now, welcome)]);
        }
        self.host.handle_start(id, now);
        assert_eq!(receiver.error(), None);
        let sender = Box::new(Sender::with_inputs(&[], crate::input_family::WireInputs::new(family)));
        self.clients.push(SteppedClient {
            id: id.to_owned(),
            receiver,
            sender,
            replay,
            delay_ms,
            rough,
            states: 0,
            to_client: VecDeque::new(),
            to_server: VecDeque::new(),
            up_ms: 0.,
            up_batch_ms: 0.,
            burst: None,
            states_lost_until: 0.,
            link: None,
            tape,
        });
        self.clients.len() - 1
    }

    /// A scripted player with no prediction: its receiver and sender only, on the content `kit` loaded once.
    fn join_light(&mut self, kit: &LightKit, id: &str, delay_ms: f64) {
        use bfe_sim::wire::revisions::{self, Supports, Table, SUPPORTS, WRITES, WRITES_SPACE};
        let mut receiver = Box::new(Receiver::with_bounds(kit.descriptor.clone(), kit.bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = GameFamily::Swbf2;
        let table = Table::of(if self.host.has_space() { WRITES_SPACE } else { WRITES });
        let plan = revisions::plan(&table, &Supports::of(SUPPORTS)).unwrap();
        receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), kit.classes.clone())));
        receiver.swbf2_plan = Some(plan.clone());
        let now = self.now;
        receiver.message(true, &serde_json::to_vec(&self.host.registry_message()).unwrap(), now);
        let welcome = self.host.add_player(id, id, false, true, false).unwrap();
        self.host.set_plan(id, Some(plan));
        receiver.message(true, &serde_json::to_vec(&self.host.welcome_message(&serde_json::json!({}), "server", &welcome)).unwrap(), now);
        self.host.handle_start(id, now);
        assert_eq!(receiver.error(), None);
        let sender = Box::new(Sender::with_inputs(&[], crate::input_family::WireInputs::new(GameFamily::Swbf2)));
        self.clients.push(SteppedClient {
            id: id.to_owned(), receiver, sender, replay: Replay::new(&kit.content).unwrap(), delay_ms, rough: false, states: 0,
            to_client: VecDeque::new(), to_server: VecDeque::new(), up_ms: 0., up_batch_ms: 0., burst: None, states_lost_until: 0.,
            link: None, tape: None,
        });
    }

    /// A message on a reliable lane to him.
    fn enqueue_text(client: &mut SteppedClient, now: f64, bytes: Vec<u8>) {
        let at = client.link.as_mut().map_or(now + client.delay_ms, |link| link.message(now, false));
        client.to_client.push_back((at, true, bytes));
    }

    fn enqueue_state(client: &mut SteppedClient, now: f64, bytes: &[u8]) {
        if let Some(link) = &mut client.link {
            if let Some(at) = link.packet(now, false) { client.to_client.push_back((at, false, bytes.to_vec())); }
            return;
        }
        if client.burst.is_some_and(|(from, to)| (from..to).contains(&now)) || now < client.states_lost_until { return; }
        let mut late = client.delay_ms;
        if client.rough {
            client.states = client.states.wrapping_add(1);
            if client.states % 11 == 7 { return; }
            if client.states % 5 == 3 { late += 45.; }
            if client.states % 7 == 5 { late += 90.; }
        }
        client.to_client.push_back((now + late, false, bytes.to_vec()));
    }

    /// Advances the authoritative world and every connected client by one 60 Hz
    /// virtual tick, delivering due packets on both sides.
    fn step(&mut self, command: impl FnMut(usize, &Receiver) -> (ClientCommand, ClientLook)) {
        self.step_with_rtt(None, command);
    }

    /// An explicit RTT lets the sender and host use the same measured link
    /// time. Existing loss/jitter scenarios retain their conservative estimates.
    fn step_host(&mut self, rtt: Option<f64>) {
        self.now += 1000. / 60.;
        let now = self.now;
        // 1. Server drains client inputs and edge ACKs due by `now`.
        for client in &mut self.clients {
            if client.link.is_some() { client.to_server.make_contiguous().sort_by(|a, b| a.0.total_cmp(&b.0)); }
            while client.to_server.front().is_some_and(|(at, ..)| *at <= now) {
                let (_, text, bytes) = client.to_server.pop_front().unwrap();
                if !text {
                    self.host.handle_input(&client.id, &bytes, now);
                } else if let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if msg.get("type").and_then(serde_json::Value::as_str) == Some("entity-edge-ack") {
                        self.host.handle_edge_ack(&client.id, &msg, now);
                    }
                }
            }
        }
        // 2. Authoritative 60 Hz world step.
        self.host.links.clear();
        for client in &self.clients {
            if let Some(&native_id) = self.host.native_by_client.get(&client.id) {
                self.host.links.push(bfe_sim::gen::WirePublicationLink {
                    id: native_id,
                    discarded_actions: 0.,
                    rtt: rtt.unwrap_or(client.delay_ms.max(1.)),
                    has_kind: true,
                    relay: false,
                    has_family: true,
                    family_six: false,
                });
            }
        }
        let publication = self.host.step(now, (1_700_000_000_000. + now) as _)
            .unwrap_or_else(|error| { println!("\ntest server refused tick {}: {error}", self.host.tick); panic!("{error}") });
        if let Some(pub_out) = publication {
            assert!(pub_out.faults.is_empty(), "{:?}", pub_out.faults);
            for ev in pub_out.events {
                if let Some(client) = self.clients.iter_mut().find(|c| c.id == ev.peer_id) {
                    let bytes = serde_json::to_vec(&ev.message).unwrap();
                    Self::enqueue_text(client, now, bytes);
                }
            }
            for group in pub_out.shared {
                for cid in &group.clients {
                    if let Some(client) = self.clients.iter_mut().find(|c| c.id == *cid) {
                        for part in &group.parts {
                            Self::enqueue_state(client, now, part);
                        }
                    }
                }
            }
            for own in pub_out.own_packets {
                if let Some(client) = self.clients.iter_mut().find(|c| c.id == own.peer_id) {
                    Self::enqueue_state(client, now, &own.bytes);
                }
            }
        }
        let clients = &mut self.clients;
        self.host.send_notices(|peer, bytes| {
            if let Some(client) = clients.iter_mut().find(|c| c.id == peer) {
                Self::enqueue_text(client, now, bytes.to_vec());
            }
            true
        });
    }

    fn step_with_rtt(&mut self, rtt: Option<f64>, command: impl FnMut(usize, &Receiver) -> (ClientCommand, ClientLook)) {
        self.step_host(rtt);
        self.step_clients(rtt, command);
    }

    /// The clients' part of a tick. Alone it is a tick on which the server stands still.
    fn step_clients(&mut self, rtt: Option<f64>, mut command: impl FnMut(usize, &Receiver) -> (ClientCommand, ClientLook)) {
        let now = self.now;
        // 3. Each client receives due packets (reordered by arrival time on a rough link),
        //    ticks its clock and sender, and sends its next command packet.
        for (i, client) in self.clients.iter_mut().enumerate() {
            client.to_client.make_contiguous().sort_by(|a, b| a.0.total_cmp(&b.0));
            while client.to_client.front().is_some_and(|(at, ..)| *at <= now) {
                let (at, text, bytes) = client.to_client.pop_front().unwrap();
                client.receiver.message(text, &bytes, at);
                if let Some(tape) = &mut client.tape {
                    tape.push((text, at, bytes));
                }
            }
            assert_eq!(client.receiver.error(), None);
            client.sender.feedback(&mut client.receiver);
            client.receiver.clock.advance(1. / 60.).unwrap();
            let (cmd, look) = command(i, &client.receiver);
            let measured = client.link.as_mut().and_then(|link| link.round_trip(now))
                .unwrap_or(rtt.unwrap_or(30. + client.delay_ms + client.up_ms));
            client.sender.tick(&cmd, &look, &ClientFlightCommand::default(), &client.receiver, measured, now);
            client.sender.spawn(&client.receiver);
            let (to_server, link) = (&mut client.to_server, &mut client.link);
            let lost = client.burst.is_some_and(|(from, to)| (from..to).contains(&now));
            let mut at = now + client.up_ms;
            if client.up_batch_ms > 0. {
                at = (at / client.up_batch_ms).ceil() * client.up_batch_ms;
            }
            let send = |_lane, text: bool, bytes: &[u8]| {
                if let Some(link) = link.as_mut() {
                    let at = if text { Some(link.message(now, true)) } else { link.packet(now, true) };
                    if let Some(at) = at { to_server.push_back((at, text, bytes.to_vec())); }
                } else if !(lost && !text) {
                    to_server.push_back((at, text, bytes.to_vec()));
                }
                Ok(true)
            };
            match client.receiver.control_family {
                GameFamily::Swbf1 => client.sender.released_send_with(now, &mut client.receiver, send),
                GameFamily::Swbf2 => client.sender.swbf2_send_with(now, &mut client.receiver, send),
            }.unwrap();
        }
    }
}

/// Two independently decoded clients on a symmetric link. Only positioning
/// uses the test probes. Turning, boarding and firing cross the input wire.
mod latency {
    use super::*;
    use std::{collections::BTreeMap, path::PathBuf};

    const RTT: f64 = 85.;

    fn step(battle: &mut SteppedBattle, command: ClientCommand, look: ClientLook) {
        for c in &mut battle.clients { c.receiver.publications.clear(); }
        battle.step_with_rtt(Some(RTT), |i, _| {
            if i == 0 { (command.clone(), look.clone()) } else { Default::default() }
        });
        for c in &mut battle.clients {
            c.sender.preview(&c.receiver);
            c.replay.frame(&c.receiver, &c.sender);
        }
    }

    fn idle(battle: &mut SteppedBattle, ticks: usize) {
        for _ in 0..ticks { step(battle, Default::default(), Default::default()); }
    }

    fn start(family: GameFamily, emplacement: bool) -> SteppedBattle {
        let (root, entry) = match family {
            GameFamily::Swbf1 => {
                // Theed has tanks but no manned emplacements.
                let entry = if emplacement { "swbf1/geo1:rep:conquest" } else { "swbf1/nab2:rep:conquest" };
                (PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR")), entry)
            }
            GameFamily::Swbf2 => {
                let data = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
                (data.parent().and_then(|p| p.parent()).unwrap().to_path_buf(), "swbf2/kas2:cw:con")
            }
        };
        let mut battle = SteppedBattle::start(&root, entry, "off");
        for id in ["driver", "watcher"] {
            let i = battle.join(&root, entry, "off", id, true, true, RTT / 2., false);
            battle.clients[i].up_ms = RTT / 2.;
        }
        for _ in 0..900 {
            idle(&mut battle, 1);
            if battle.clients.iter().all(|c| c.receiver.own.alive && c.replay.body.is_some()) {
                idle(&mut battle, 60);
                return battle;
            }
        }
        panic!("{entry}: both players must deploy and predict");
    }

    // A 2004 network player need not have a named character on the roster.
    // Use his wire slot after confirming this is still the same soldier life.
    fn stand(battle: &SteppedBattle, client: usize, feet: [f64; 3], yaw: f64) {
        let own = battle.clients[client].receiver.own;
        let slot = own.id as u32;
        let soldier = server_soldier(&battle.host, slot).expect("living network soldier");
        assert_eq!(soldier.generation, own.generation, "stale life for soldier {slot}");
        let placed = battle.host.context.owned(|w| w.probe_stand(slot, feet, yaw, 0, None)).unwrap();
        assert!(placed, "could not stand soldier {slot} at {feet:?}");
    }

    fn board(battle: &mut SteppedBattle) -> u32 {
        let (slot, at) = battle.host.context.owned(|w| {
            let mut tank = None;
            w.vehicle_positions(|slot, name, alive, at, _| {
                if alive && name.iter().copied().eq("rep_hover_fightertank".encode_utf16()) {
                    tank.get_or_insert((slot, at));
                }
            });
            tank
        }).unwrap().expect("live Republic fighter tank");
        // Approach the parked hull from an open side. Ground and line of
        // sight are still the server's to check when Use arrives.
        for side in 0..4 {
            let yaw = f64::from(side) * std::f64::consts::FRAC_PI_2;
            stand(battle, 0, [at[0] - 4.5 * yaw.sin(), at[1], at[2] - 4.5 * yaw.cos()], yaw);
            stand(battle, 1, [at[0] + 10., at[1], at[2]], yaw);
            idle(battle, 40);
            step(battle, ClientCommand { actions: 1 << ClientAction::Use as u8, ..Default::default() }, Default::default());
            idle(battle, 30);
            let driver = &battle.clients[0];
            if let Some((id, generation, seat)) = driver.receiver.own.mount {
                assert_eq!((driver.receiver.own.mount_kind, seat), (k::VEHICLE, 0));
                assert_eq!(driver.replay.fleet.identity, Some((f64::from(id), f64::from(generation))));
                assert!(driver.replay.fleet.prediction_tick > driver.receiver.own.tick);
                return slot;
            }
        }
        panic!("could not board fighter tank {slot} at {at:?}");
    }

    fn fired(battle: &SteppedBattle, hull: u32, slot: usize) -> u32 {
        let (_, _, occupied) = battle.clients[0].receiver.own.mount.expect("still in the tank");
        battle.host.context.owned(|w| {
            let mut rounds = None;
            w.vehicle_weapons(hull, |seat, weapon, fired, _, _| {
                if seat == occupied && weapon == slot { rounds = Some(fired); }
            });
            rounds
        }).unwrap().expect("fighter tank seat's weapon")
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Launch {
        owner: (u32, u32),
        channel: u32,
        definition: u32,
        tick: u32,
        grenade: bool,
    }

    // Every position of a missile or grenade shares its launch's identity.
    type Launches = BTreeMap<(u32, u32, u32), Launch>;

    fn receive(rx: &Receiver, launches: &mut Launches) {
        use bfe_sim::wire::cosmetics::{decode_bolt_into, Compact};
        for f in rx.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::COMBAT)) {
            let schema = f.row[r::SCHEMA] as u32;
            let bytes = &f.bytes[..f.length];
            let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
            let (who, button, tick) = match schema {
                1 => {
                    let mut bolt = Compact::default();
                    decode_bolt_into(1., f.row[r::TICK], bytes, &mut bolt).unwrap();
                    ((bolt.view.owner.value as u32, bolt.owner_generation as u32), bolt.channel as u32, bolt.execution_tick as u32)
                }
                6 => {
                    assert_eq!(bytes.len(), 82);
                    ((word(9), word(13)), u32::from(bytes[81]), word(21))
                }
                _ => continue,
            };
            let grenade = schema == 6 && u32::from(bytes[8]) == bfe_presentation::ordnance_layout::net_type::GRENADE;
            let key = (schema, f.row[r::ID] as u32, f.row[r::GENERATION] as u32);
            let launch = Launch { owner: who, channel: button, definition: word(4), tick, grenade };
            assert_eq!(*launches.entry(key).or_insert(launch), launch);
        }
    }

    // A selected index counts weapons on that channel only. The 2004 CIS
    // soldier starts with a wrist rocket in the secondary slot on Theed.
    fn selected_grenade(battle: &SteppedBattle, player: usize) -> Option<usize> {
        let replay = &battle.clients[player].replay;
        let defs = &battle.host.defs;
        let index = replay.weapons().filter_map(|weapon| {
            let index = weapon.def.0.checked_sub(1)? as usize;
            let record = &defs.weapons.get(index)?.record;
            (record.get("channel")?.as_f64()? == 1.).then_some(index)
        }).nth(replay.selected()[1] as usize)?;
        let record = &defs.weapons[index].record;
        matches!(record.get("ordnance")?.get("base")?.as_str()?, "grenade" | "sticky").then_some(index)
    }

    fn tap(battle: &mut SteppedBattle, hull: Option<u32>, channel: u32) {
        let own = battle.clients[0].receiver.own;
        let owner = (own.id as u32, own.generation as u32);
        let grenade = own.mount.is_none().then(|| selected_grenade(battle, 0).expect("thrower has a grenade selected"));
        let before = hull.map(|slot| fired(battle, slot, channel as usize));
        // Resolve the notice's weapon index the way Combat builds its
        // tracer and launcher tables. Both fixtures use uncharged weapons.
        let defs = &battle.host.defs;
        let rounds: Vec<_> = defs.weapons.iter().map(|w| &w.record)
            .chain(crate::online::checkpoint::mounted_weapon_defs(defs))
            .map(|weapon| {
                let id = weapon.get("ordnance").and_then(|round| defs.combat_id(round)).map(u32::from);
                // A gunner's first trigger may credit another channel. For
                // example, the 2005 tank laser fires from slot 0 on channel 1.
                let wire = weapon.get("channel").and_then(|c| c.as_f64()).map_or(channel, |c| c as u32);
                (id, wire)
            })
            .collect();
        let (action, held) = if channel == 0 { (ClientAction::FirePrimary, ClientHeld::Primary) }
            else { (ClientAction::FireSecondary, ClientHeld::Secondary) };
        let press = ClientCommand {
            actions: 1 << action as u8, held: 1 << held as u8,
            primary_count: u32::from(channel == 0), secondary_count: u32::from(channel == 1),
            ..Default::default()
        };
        let press_tick = battle.host.tick + 1;
        let mut launches = [Launches::new(), Launches::new()];
        let mut live_rounds = BTreeMap::new();
        let mut predicted = Vec::new();
        let mut first_received = None;
        for frame in 0..90 {
            step(battle, if frame == 0 { press.clone() } else { Default::default() }, Default::default());
            let now = battle.host.tick;
            let driver = &mut battle.clients[0];
            if let Some(index) = grenade.filter(|_| frame == 0) {
                let w = driver.replay.weapons().find(|w| w.def.0 as usize == index + 1).expect("selected grenade");
                assert!(w.throw_time >= 0., "throw windup on the press frame for weapon {index}, clip {}, wait {}, charging {}", w.clip, w.wait, w.charging);
            }
            for shot in &driver.replay.shots {
                let (definition, wire) = rounds[shot.weapon];
                assert_eq!(shot.button, wire, "prediction must keep the authored attribution");
                assert_eq!(shot.mount_key(), own.mount);
                if let Some(index) = grenade { assert_eq!(shot.weapon, index); }
                if let Some(gun) = shot.vehicle { assert_eq!((gun.kind, gun.slot), (own.mount_kind, channel as usize)); }
                let definition = definition.expect("predicted weapon has a registered round");
                predicted.push((now, shot.tick as u32, definition, shot.button));
            }
            // A redraw of the same command must not play the muzzle or throw again.
            if !driver.replay.shots.is_empty() {
                driver.replay.frame(&driver.receiver, &driver.sender);
                assert!(driver.replay.shots.is_empty(), "replayed the same shot twice");
            }
            assert!(battle.clients[1].replay.shots.is_empty(), "observer predicted someone else's shot");
            if hull.is_some() && channel == 1 && frame < 15 {
                for (id, life, at, shooter, spent) in battle.host.context.owned(|w| w.probe_rounds()).unwrap() {
                    live_rounds.entry((id, life)).or_insert((now, shooter, at, spent));
                }
            }
            for (c, seen) in battle.clients.iter().zip(&mut launches) {
                receive(&c.receiver, seen);
                if seen.values().any(|shot| shot.owner == owner && shot.tick >= press_tick) { first_received.get_or_insert(now); }
            }
        }
        for seen in &mut launches {
            seen.retain(|_, shot| shot.owner == owner && shot.tick >= press_tick);
        }
        // A placed turret can fire an authored burst from one press. It
        // has no vehicle counter, so count its distinct authoritative rounds
        // on the watcher's stream, independently of the shooter's prediction.
        let count = match hull.zip(before) {
            Some((slot, old)) => fired(battle, slot, channel as usize) - old,
            None if own.mount_kind == k::TURRET => launches[1].len() as u32,
            None => 1,
        };
        eprintln!("owner {owner:?}, channel {channel}: press {press_tick}, predicted (host, replay, round, wire) {predicted:?}, server {count}, first delivery {first_received:?}, launches {launches:?}");
        assert!(count > 0, "a tap must fire");
        assert_eq!(predicted.len(), count as usize, "one prediction per server shot");
        assert_eq!(launches[0], launches[1], "shooter and watcher agree on every projectile");
        assert_eq!(launches[0].len(), count as usize, "server rounds (tick, shooter, position, spent) {live_rounds:?}");
        let received = first_received.unwrap();
        let one_way = (RTT / 2. * 60. / 1000.).ceil() as u32;
        assert!(received >= press_tick + 2 * one_way, "combat record bypassed a delayed leg");
        assert!(predicted[0].0 < received, "feedback waited for the echo");
        let mut confirmed: Vec<_> = launches[0].values().copied().collect();
        confirmed.sort_unstable_by_key(|shot| shot.tick);
        for ((shown, predicted_tick, round, wire), shot) in predicted.into_iter().zip(confirmed) {
            let tick = shot.tick;
            assert_eq!(shot.channel, wire, "the shooter and server must attribute the round to the same channel");
            assert_eq!(shot.grenade, grenade.is_some());
            assert_eq!(round, shot.definition, "the server must confirm the predicted tracer or launcher");
            assert!(shown < tick, "feedback waited for the server to fire");
            assert!(predicted_tick.abs_diff(tick) <= 1, "predicted {predicted_tick}, fired {tick}");
        }
    }

    fn mounted(family: GameFamily) {
        let mut battle = start(family, false);
        let hull = board(&mut battle);
        tap(&mut battle, Some(hull), 0);
        tap(&mut battle, Some(hull), 1);
        // The passenger's weapon uses the seat lease and a separate replay
        // path. The hull and the shooter's own soldier life stay unchanged.
        let (id, life, _) = battle.clients[0].receiver.own.mount.unwrap();
        step(&mut battle, ClientCommand { actions: 1 << ClientAction::NextPrimary as u8, ..Default::default() }, Default::default());
        idle(&mut battle, 40);
        assert_eq!(battle.clients[0].receiver.own.mount, Some((id, life, 1)), "switched to the gunner");
        tap(&mut battle, Some(hull), 0);
    }

    /// The side every client is told and predicts for a tank, against the server's: nobody's while it stands empty, its
    /// crew's from the first seat taken to the last one left, whichever side the driver is on.
    fn side(family: GameFamily) {
        let mut battle = start(family, false);
        assert_ne!(battle.clients[0].receiver.own.team, battle.clients[1].receiver.own.team, "the players are enemies");
        let agree = |battle: &SteppedBattle, slot: u32, (id, generation): (u32, u32), side: f64, when: &str| {
            let held = battle.host.context.owned(|w| w.vehicle_team(slot)).unwrap();
            assert_eq!(held, Some(side), "the server, {when}");
            for c in &battle.clients {
                let row = c.receiver.record(k::VEHICLE, id.into(), generation.into()).expect("both see the tank");
                assert_eq!(row[r::TEAM], side, "{}, {when}", c.id);
            }
        };
        for _ in 0..2 {
            assert_eq!(battle.clients[1].receiver.active().filter(|row| row[r::KIND] == f64::from(k::VEHICLE) && row[r::TEAM] != 0.).count(), 0,
                "nobody has boarded anything");
            let slot = board(&mut battle);
            let (id, life, _) = battle.clients[0].receiver.own.mount.unwrap();
            let team = f64::from(battle.clients[0].receiver.own.team);
            agree(&battle, slot, (id, life), team, "driven");
            let predicted = battle.clients[0].replay.fleet.state.as_ref().expect("he predicts his tank");
            assert_eq!(predicted.team, Some(team), "his own prediction");
            step(&mut battle, ClientCommand { actions: 1 << ClientAction::NextPrimary as u8, ..Default::default() }, Default::default());
            idle(&mut battle, 40);
            assert_eq!(battle.clients[0].receiver.own.mount, Some((id, life, 1)), "switched to the gunner");
            agree(&battle, slot, (id, life), team, "with only a gunner");
            step(&mut battle, ClientCommand { actions: 1 << ClientAction::Use as u8, ..Default::default() }, Default::default());
            idle(&mut battle, 40);
            assert_eq!(battle.clients[0].receiver.own.mount, None, "out");
            agree(&battle, slot, (id, life), 0., "empty");
            // The other side's player takes the same tank next.
            battle.clients.swap(0, 1);
        }
    }

    fn emplacement(family: GameFamily) {
        let mut battle = start(family, true);
        let sites = battle.host.context.owned(|w| {
            let mut sites = Vec::new();
            w.turret_aims(|_, at, alive, gunner, _| {
                if alive && gunner.is_none() { sites.push(at); }
            });
            sites
        }).unwrap();
        for at in &sites {
            for side in 0..4 {
                let yaw = f64::from(side) * std::f64::consts::FRAC_PI_2;
                stand(&battle, 0, [at[0] - 2. * yaw.sin(), at[1], at[2] - 2. * yaw.cos()], yaw);
                stand(&battle, 1, [at[0] + 10., at[1], at[2]], yaw);
                idle(&mut battle, 40);
                step(&mut battle, ClientCommand { actions: 1 << ClientAction::Use as u8, ..Default::default() }, Default::default());
                idle(&mut battle, 30);
                let own = battle.clients[0].receiver.own;
                if let Some((id, generation, _)) = own.mount {
                    assert_eq!(own.mount_kind, k::TURRET);
                    let watcher = &battle.clients[1].receiver;
                    let gun = watcher.record(k::TURRET, id.into(), generation.into()).expect("the manned gun is visible");
                    let soldier = watcher.record(k::SOLDIER, own.id, own.generation).expect("the watcher sees the operator");
                    assert_eq!(soldier[r::SEAT_VEHICLE_ID], gun[r::ID]);
                    assert_eq!(soldier[r::SEAT_VEHICLE_GENERATION], gun[r::GENERATION]);
                    tap(&mut battle, None, 0);
                    return;
                }
            }
        }
        panic!("could not man any of {} emplacements", sites.len());
    }

    fn infantry(family: GameFamily) {
        let mut battle = start(family, false);
        let thrower = (0..2).find(|&i| selected_grenade(&battle, i).is_some())
            .expect("one of the two starting loadouts must have a grenade selected");
        // Put the thrower's complete endpoint first, preserving both players'
        // identities, input histories and packets already in flight.
        battle.clients.swap(0, thrower);
        let p = battle.clients[0].receiver.own;
        let feet = [p.position[0] - 6. * p.yaw.sin(), p.position[1], p.position[2] - 6. * p.yaw.cos()];
        stand(&battle, 1, feet, p.yaw);
        idle(&mut battle, 30);
        let distance = |a: f64, b: f64| (a - b).sin().atan2((a - b).cos()).abs();
        let before = battle.clients[0].receiver.own;
        step(&mut battle, Default::default(), ClientLook { x: 30., y: 0. });
        let driver = &battle.clients[0];
        let predicted = driver.replay.body.as_ref().unwrap().aim_yaw;
        assert!(distance(predicted, before.yaw) > 0.01, "turn on the input frame");
        assert!(distance(driver.receiver.own.yaw, before.yaw) < 0.001);
        idle(&mut battle, 30);
        let own = battle.clients[0].receiver.own;
        let seen = battle.clients[1].receiver.record(k::SOLDIER, own.id, own.generation).expect("watcher sees the thrower");
        assert!(distance(predicted, own.yaw) < 0.01 && distance(seen[r::YAW], own.yaw) < 0.01,
            "predicted {predicted}, corrected {}, watcher {}", own.yaw, seen[r::YAW]);
        tap(&mut battle, None, 1);
    }

    /// What each player's HUD counts: the whole seconds and whether his side is about to lose.
    fn counted(battle: &mut SteppedBattle, huds: &mut [crate::online::hud::Hud; 2]) -> [Option<(u32, bool)>; 2] {
        step(battle, Default::default(), Default::default());
        std::array::from_fn(|i| {
            let (client, hud) = (&mut battle.clients[i], &mut huds[i]);
            client.receiver.observe_mission(&Plain::default(), &client.replay);
            for field in client.receiver.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::SUMMARY) && f.row[r::SCHEMA] == 1.) {
                // The battle summary: a row of four numbers a team, five flags, the time since its end
                // and two clocks that may be absent.
                let bytes = &field.bytes[..field.length];
                let number = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
                let flags = 1 + usize::from(bytes[0]) * 33;
                for row in (1..flags).step_by(33) {
                    hud.teams[usize::from(bytes[row])] = std::array::from_fn(|n| number(row + 1 + n * 8));
                }
                (hud.over, hud.losing) = (bytes[flags] != 0, bytes[flags + 3] != 0);
                let shown = flags + 14 + if bytes[flags + 13] != 0 { 8 } else { 0 };
                hud.countdown = if bytes[shown] != 0 { number(shown + 1) } else { f64::NAN };
            }
            hud.end_countdown(&client.receiver, client.receiver.own.team)
        })
    }

    /// One side takes every post while an enemy lives, loses one, takes it back and holds to the end.
    fn last_post(family: GameFamily, holder: usize) {
        let mut battle = start(family, false);
        let mut huds = std::array::from_fn(|_| {
            let mut hud = crate::online::hud::heading_tests::empty_hud();
            hud.countdown = f64::NAN;
            hud
        });
        let team = |battle: &SteppedBattle, i: usize| f64::from(battle.clients[i].receiver.own.team);
        let (own, foe) = (team(&battle, holder), team(&battle, 1 - holder));
        assert_eq!(own + foe, 3.);
        // Clear of every post: a player may deploy inside one. He is put back before he can land.
        let away: [[f64; 3]; 2] = std::array::from_fn(|i| {
            let [x, y, z] = battle.clients[i].receiver.own.position;
            [x, y + 40., z]
        });
        let posts = |battle: &SteppedBattle| battle.host.context.owned(|w| {
            let mut posts = Vec::new();
            w.post_census(|name, team, at, active| if active && team <= 2. { posts.push((String::from_utf16_lossy(name), team, at)); });
            posts
        }).unwrap();
        let take = |battle: &mut SteppedBattle, huds: &mut _, who: usize, name: &str, side: f64| {
            for tick in 0..3600 {
                let (_, held, [x, y, z]) = posts(battle).into_iter().find(|p| p.0 == name).unwrap();
                if held == side { return; }
                if tick % 15 == 0 {
                    stand(battle, who, [x, y, z + 1.5], 0.);
                    stand(battle, 1 - who, away[1 - who], 0.);
                }
                counted(battle, huds);
            }
            panic!("{name} was not taken by team {side}");
        };
        for (name, ..) in posts(&battle).into_iter().filter(|p| p.1 != own) {
            assert_eq!(counted(&mut battle, &mut huds), [None; 2], "{name} is still to take");
            take(&mut battle, &mut huds, holder, &name, own);
        }
        let last = posts(&battle)[0].0.clone();
        // Both see the same second, each from his own side.
        let hold = |battle: &mut SteppedBattle, huds: &mut _, ticks: usize| {
            let mut seconds = Vec::new();
            for tick in 0..ticks {
                if tick % 15 == 0 { stand(battle, 1 - holder, away[1 - holder], 0.); }
                let seen = counted(battle, huds);
                let Some((left, _)) = seen[holder] else { if seconds.is_empty() { continue } else { break } };
                let mut wanted = [Some((left, true)); 2];
                wanted[holder] = Some((left, false));
                assert_eq!(seen, wanted);
                if seconds.last() != Some(&left) { seconds.push(left); }
            }
            seconds
        };
        let first = hold(&mut battle, &mut huds, 300);
        println!("{family:?}, team {own} holds every post: {first:?}");
        assert!(first.len() >= 4 && first.windows(2).all(|pair| pair[0] == pair[1] + 1), "{first:?}");
        take(&mut battle, &mut huds, 1 - holder, &last, foe);
        for _ in 0..30 { counted(&mut battle, &mut huds); }
        assert_eq!(counted(&mut battle, &mut huds), [None; 2], "a post taken back ends the countdown");
        take(&mut battle, &mut huds, holder, &last, own);
        let again = hold(&mut battle, &mut huds, 2400);
        println!("{family:?}, team {own} again: {again:?}");
        assert_eq!(again.first(), first.first(), "taken again, it starts over");
        assert_eq!(again.last(), Some(&0));
        for _ in 0..30 { assert_eq!(counted(&mut battle, &mut huds), [None; 2], "the result takes the countdown off"); }
        for (client, hud) in battle.clients.iter().zip(&huds) {
            assert!(hud.over || client.receiver.mission_view.as_deref().is_some_and(|view| view.score.over), "the match ends with the countdown");
        }
    }

    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn swbf1_last_post_countdown_reaches_both_sides() { for holder in [0, 1] { last_post(GameFamily::Swbf1, holder); } }
    #[test]
    #[ignore = "requires BFE_SWBF2_PREPARED"]
    fn swbf2_last_post_countdown_reaches_both_sides() { for holder in [0, 1] { last_post(GameFamily::Swbf2, holder); } }

    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn swbf1_mounted_fire_at_85ms() { mounted(GameFamily::Swbf1); }
    #[test]
    #[ignore = "requires BFE_SWBF2_PREPARED"]
    fn swbf2_mounted_fire_at_85ms() { mounted(GameFamily::Swbf2); }
    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn swbf1_a_tanks_side_is_its_crews_on_both_ends() { side(GameFamily::Swbf1); }
    #[test]
    #[ignore = "requires BFE_SWBF2_PREPARED"]
    fn swbf2_a_tanks_side_is_its_crews_on_both_ends() { side(GameFamily::Swbf2); }
    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn swbf1_emplacement_fire_at_85ms() { emplacement(GameFamily::Swbf1); }
    #[test]
    #[ignore = "requires BFE_SWBF2_PREPARED"]
    fn swbf2_emplacement_fire_at_85ms() { emplacement(GameFamily::Swbf2); }
    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn swbf1_turn_and_grenade_at_85ms() { infantry(GameFamily::Swbf1); }
    #[test]
    #[ignore = "requires BFE_SWBF2_PREPARED"]
    fn swbf2_turn_and_grenade_at_85ms() { infantry(GameFamily::Swbf2); }
}

fn observe(receiver: &mut Receiver, seen: &mut Seen, team: &mut u8) {
    let Some(view) = receiver.mission_view.as_deref() else { return };
    seen.alive |= receiver.own.alive;
    if receiver.own.alive { *team = receiver.own.team; }
    if seen.scores.last() != Some(&view.score.teams) { seen.scores.push(view.score.teams); }
    let phase = (view.score.over, view.score.game_over, view.score.finished);
    if seen.phases.last() != Some(&phase) { seen.phases.push(phase); }
    seen.outcome = view.score.outcome;
    for notice in &view.notices {
        if let Notice::Message { key, .. } = notice.value {
            let key = format!("{} {key}", notice.sequence);
            if !seen.messages.contains(&key) { seen.messages.push(key); }
        }
        if let Notice::Voice { sound, .. } = notice.value {
            let heard = (true, sound.to_string());
            if !seen.cues.contains(&heard) { seen.cues.push(heard); }
        }
    }
    if let Some((name, due)) = view.timer {
        assert_eq!(name.as_str(), "winch");
        if seen.due.last() != Some(&due) { seen.due.push(due); }
    }
    let objectives: Vec<(i32, String)> = view.objectives.iter().map(|o| (o.team, o.key.to_string())).collect();
    if seen.objectives.last() != Some(&objectives) { seen.objectives.push(objectives); }
    view.copy_into(&mut seen.last);
}

// Two players on opposite teams see the score move and the match end, the
// timer run and the objectives change, and each what the script told everyone
// or his own team, and nothing of the other's.
#[test]
fn playing_clients_see_the_score_move_and_the_match_end() {
    let dir = std::env::temp_dir().join(format!("bfe-client-mission-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut battle = SteppedBattle::start(&root, "swbf2/yard:cw:eli", "off");
    for id in ["one", "two"] {
        battle.join(&root, "swbf2/yard:cw:eli", "off", id, true, true, 0., false);
    }
    let mut panels = [Plain::default(), Plain::default()];
    let mut seen = [Seen::default(), Seen::default()];
    let mut teams_seen = [0u8, 0u8];
    for _ in 0..3600u32 {
        if seen.iter().all(|s| s.phases.last().is_some_and(|(_, _, finished)| *finished)) {
            break;
        }
        battle.step(|_, _| (ClientCommand { held: 1 << ClientHeld::Forward as u8, ..Default::default() }, ClientLook::default()));
        for i in 0..2 {
            let client = &mut battle.clients[i];
            panels[i].read(&client.receiver);
            client.receiver.observe_mission(&panels[i], &client.replay);
            observe(&mut client.receiver, &mut seen[i], &mut teams_seen[i]);
            client.receiver.publications.clear();
        }
    }
    assert!(seen.iter().all(|s| s.phases.last().is_some_and(|(_, _, finished)| *finished)),
        "the match ends: {:?} {:?}", seen[0].scores, seen[1].scores);
    let players: Vec<(u8, Seen)> = teams_seen.into_iter().zip(seen).collect();
    let mut teams: Vec<u8> = players.iter().map(|(team, _)| *team).collect();
    teams.sort_unstable();
    assert_eq!(teams, [1, 2]);
    for (team, seen) in players {
        println!("team {team}, scores {:?}, phases {:?}, messages {:?}, cues {:?}, objectives {:?}", seen.scores, seen.phases, seen.messages, seen.cues, seen.objectives);
        assert!(seen.alive, "the client plays a soldier");
        // Every turn of the belfry the client was there for, and the last one.
        assert!(seen.scores.len() >= 4, "{:?}", seen.scores);
        assert!(seen.scores.iter().all(|[blue, gold]| *blue == 4 * gold) && seen.scores.is_sorted());
        assert_eq!(seen.scores.last(), Some(&[200, 50]));
        assert_eq!(seen.outcome, Some(CompactOutcome::Victory(1)));
        assert_eq!((seen.phases.first(), seen.phases.last()), (Some(&(false, false, false)), Some(&(true, true, true))));
        // Its timer was due again after each turn, a second and a half apart.
        assert!(seen.due.len() >= 3 && seen.due.windows(2).all(|pair| pair[1] - pair[0] == 90), "{:?}", seen.due);
        // Both active objectives, then the one the bell did not complete.
        assert_eq!(seen.objectives.first().unwrap(), &[(1, "belfry.wind".to_string()), (0, "belfry.listen".to_string())]);
        assert_eq!(seen.objectives.last().unwrap(), &[(0, "belfry.listen".to_string())]);
        // What the script told everyone reached this player, what it told the
        // other team did not.
        let to = |key: &str| seen.messages.iter().filter(|message| message.ends_with(key)).count();
        assert!(to("belfry.everyone") >= 2, "{:?}", seen.messages);
        assert_eq!(to("belfry.turn") > 0, team == 1);
        assert_eq!(seen.cues.iter().any(|(voice, sound)| *voice && sound == "belfry_creak"), team == 2);
        assert!(seen.cues.iter().all(|(voice, _)| *voice));

        // The rest of the observation: the roster by its registry names, the
        // tickets, what the script shows, and the player's own soldier among
        // the two.
        let last = seen.last.unwrap();
        let teams = &last.admission.teams;
        assert_eq!((teams[0].name.as_str(), teams[0].icon.as_str(), teams[1].name.as_str()), ("blue", "badge_blue", "gold"));
        assert_eq!(teams.iter().map(|t| t.classes.iter().map(|c| c.to_string()).collect::<Vec<_>>()).collect::<Vec<_>>(), [["rep_winder"], ["cis_winder"]]);
        assert_eq!((last.score.target, last.show_points, last.map_hidden, last.posts_hidden), (Some(180), [true, true], false, false));
        assert!(last.reinforcements.iter().zip([50, 100]).all(|(left, most)| left.is_some_and(|left| (0..=most).contains(&left))), "{:?}", last.reinforcements);
        assert_eq!(last.local_character.map(|(_, team)| team), Some(team));
        assert!(last.roster.iter().flatten().any(|p| p.class.is_some()), "roster rows carry replicated class ids");
        assert_eq!(last.class_has_room(1, "rep_winder"), Some(true));
        assert_eq!(last.class_has_room(2, "cis_winder"), Some(true));
        assert_eq!(last.bodies.iter().filter(|body| body.human && body.team == team && body.max_health == 300.).count(), 1);
    }
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An invented battle whose soldiers carry a gun and a stealth field, his two primaries.
fn stealth_content(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("bfe-client-{name}-{}", std::process::id()));
    let root = common::minimal_content_dir(&dir);
    let content = GameFamily::Swbf2.content_dir(&root);
    common::invented_mission(&content, &["cw"]);
    for side in ["rep", "cis"] {
        let path = content.join(format!("sides/{side}/units.json"));
        let mut data: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let gun = format!("{side}_gun");
        let field = format!("{side}_field");
        data["units"][format!("{side}_winder")]["weapons"] = serde_json::json!([
            {"slot":1,"weapon":gun,"class":gun,"base":"cannon","channel":0,"ammo":4,
             "RoundsPerClip":"8","ShotDelay":"0.3","properties":[],"ordnance":{"class":"pulse","base":"bolt","properties":[]}},
            {"slot":2,"weapon":field,"class":field,"base":"invisibility","channel":0,"ammo":0,
             "InitialEnergyDrain":"10","EnergyDrain":"12","InitialSalvoDelay":"0.3",
             "InvisibilityPersistTime":"1","TriggerSingle":"1","properties":[]}
        ]);
        std::fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
    }
    (dir, root)
}

// A real input stream and correction stream, with one state packet in eleven
// lost, others delayed, and a burst lost both ways during a switch. Compare
// the first prediction for each tick with what the server later spends.
#[test]
fn a_stealth_field_keeps_the_servers_stamina_through_packet_loss() {
    let (dir, root) = stealth_content("stealth");
    let entry = "swbf2/yard:cw:eli";
    let mut battle = SteppedBattle::start(&root, entry, "off");
    battle.join(&root, entry, "off", "one", true, false, 50., true);
    battle.clients[0].up_ms = 50.;
    let mut first = std::collections::BTreeMap::new();
    let mut server = std::collections::BTreeMap::new();
    let mut lived = 0;
    for _ in 0..2400 {
        if battle.clients[0].receiver.own.alive { lived += 1; }
        let mut cmd = ClientCommand::default();
        if [60, 160, 192, 258, 265].contains(&lived) { cmd.actions |= 1 << ClientAction::NextPrimary as u8; }
        if [75, 82, 175, 250].contains(&lived) {
            cmd.actions |= 1 << ClientAction::FirePrimary as u8;
            cmd.held |= 1 << ClientHeld::Primary as u8;
            cmd.primary_count = 1;
        }
        if (110..145).contains(&lived) { cmd.held |= 1 << ClientHeld::Forward as u8; }
        if lived == 160 { battle.clients[0].burst = Some((battle.now, battle.now + 20.)); }
        battle.step(|_, _| (cmd.clone(), ClientLook::default()));
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        if lived < 40 { continue; }
        let energy = battle.host.context.owned(|w| {
            w.probe_human_places().into_iter().find_map(|place| w.probe_body(place)?.energy)
        }).unwrap().unwrap_or_else(|| panic!("no living player at tick {} (alive for {lived})", battle.host.tick)).0;
        server.insert(battle.host.tick, energy);
        let tick = player.replay.predicted_tick() as u32;
        first.entry(tick).or_insert(player.replay.swbf2_state().unwrap().energy);
        if lived == 330 { break; }
    }
    let start = *server.keys().next().unwrap();
    assert!(server.values().any(|&e| e < 35.), "the field spent stamina");
    for tick in start + 20..=start + 290 {
        assert_eq!(first.get(&tick), Some(&server[&tick]), "first prediction at tick {tick}");
    }
    drop(battle);
    std::fs::remove_dir_all(dir).unwrap();
}

// A 2005 soldier on a connection with a tenth of a second between the server
// and what it says runs, sprints, jumps, strafes, crouches and rolls in this
// client's prediction as the server has him do it, to the bit, well ahead of
// the server's newest correction. While he turns, the server takes two
// commands' looks together and the prediction one by one: a difference of
// millimetres, eased away.
#[test]
fn an_online_soldier_is_predicted_as_the_server_moves_him() { predicted("smooth", false); }

// The same while snapshots and corrections come out of order and one in eleven
// not at all: a correction older than the one applied changes nothing, and the
// prediction from the newest is the server's.
#[test]
fn an_online_soldier_is_predicted_through_lost_and_reordered_corrections() { predicted("rough", true); }

fn predicted(way: &str, rough: bool) {
    let dir = std::env::temp_dir().join(format!("bfe-client-predicted-{way}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut battle = SteppedBattle::start(&root, "swbf2/yard:cw:eli", "off");
    battle.join(&root, "swbf2/yard:cw:eli", "off", "one", true, false, 100., rough);
    let (mut lived, mut predicted, mut moved, mut lead, mut straight) = (0u32, 0u32, 0f64, 0f64, 0f64);
    let (mut sprinted, mut crouched, mut flew, mut rolled, mut last) = (0, 0, 0, 0, None::<[f64; 3]>);
    let press = |action: ClientAction| 1u32 << action as u8;
    let hold = |held: ClientHeld| 1u32 << held as u8;
    for _ in 0..2400u32 {
        if lived >= 350 { break; }
        let alive = battle.clients[0].receiver.own.alive;
        battle.step(|_, _| {
            let mut command = ClientCommand { held: hold(ClientHeld::Forward), ..Default::default() };
            if (30..80).contains(&lived) { command.held |= hold(ClientHeld::Sprint); }
            if (150..190).contains(&lived) { command.held |= hold(ClientHeld::Right); }
            if lived == 100 { command.actions |= press(ClientAction::Jump); }
            if lived == 195 || lived == 235 { command.actions |= press(ClientAction::Crouch); }
            if lived == 245 { command.actions |= press(ClientAction::Roll); }
            (command, ClientLook { x: if lived >= 310 { 12. } else { 0. }, y: 0. })
        });
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        if !alive { continue; }
        lived += 1;
        if lived == 310 { straight = player.replay.correction_metres; }
        let Some(body) = &player.replay.body else { continue };
        predicted += 1;
        if let Some(last) = last { moved += ((body.position[0] - last[0]).powi(2) + (body.position[2] - last[2]).powi(2)).sqrt(); }
        last = Some(body.position);
        crouched += u32::from(body.posture == bfe_sim::gen::Posture::Crouch);
        flew += u32::from(body.air.is_some());
        let state = player.replay.swbf2_state().expect("a 2005 soldier's own movement");
        sprinted += u32::from(state.sprint_time.is_some());
        rolled += u32::from(state.roll.is_some());
        lead = lead.max(player.replay.predicted_tick() - player.receiver.own.tick);
    }
    assert_eq!(lived, 350, "alive for {lived} ticks");
    let player = &battle.clients[0];
    let replay = &player.replay;
    println!("{way}: {predicted} of {lived} ticks predicted, up to {lead} ticks ahead, {moved:.1} m moved, {straight} m corrected before he turned and {} m in all, \
        {} snaps, {} commands late; sprinted {sprinted}, crouched {crouched}, in the air {flew}, rolled {rolled}", replay.correction_metres, replay.snaps, player.sender.late);
    assert!(predicted + 12 >= lived, "{predicted} of {lived}");
    assert!(lead >= 6. && moved > 15.);
    assert!(sprinted >= 40 && crouched >= 80 && flew >= 10 && rolled >= 40);
    // A command the server took late or a tick it dropped is a correction no client can foresee.
    if player.sender.late == 0 && player.receiver.server_dropped == 0. {
        assert_eq!(straight, 0.);
        assert!(replay.correction_metres < 0.2, "{} m", replay.correction_metres);
    }
    assert_eq!(replay.snaps, 0);
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
}

// The roll button is a level beside the movement keys. Pressed a tick before
// its direction key (stock: that rolls along the key) the roll starts on the
// key's tick on both sides; held with a direction for ten seconds he rolls
// again as each roll ends, on the same ticks on both sides; after the release
// neither side starts another. The same with three input packets arriving in
// one server tick, and with a 300 ms round trip and half a second in which
// every packet is lost both ways round the release.
#[test]
fn a_held_roll_button_rolls_on_the_same_ticks_on_both_sides_and_never_after_its_release() {
    rolls_with_the_button_held("plain", 100., 0., 0., None);
    rolls_with_the_button_held("three a tick", 100., 0., 50., None);
    rolls_with_the_button_held("far", 150., 150., 0., Some(785));
}

fn rolls_with_the_button_held(way: &str, down_ms: f64, up_ms: f64, batch_ms: f64, burst_at: Option<u32>) {
    use crate::input_family::SoldierInput;
    use std::collections::BTreeMap;
    let dir = std::env::temp_dir().join(format!("bfe-client-held-roll-{}-{}", way.replace(' ', "-"), std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut battle = SteppedBattle::start(&root, "swbf2/yard:cw:eli", "off");
    battle.join(&root, "swbf2/yard:cw:eli", "off", "one", true, false, down_ms, false);
    battle.clients[0].up_ms = up_ms;
    battle.clients[0].up_batch_ms = batch_ms;
    let press = |action: ClientAction| 1u32 << action as u8;
    let hold = |held: ClientHeld| 1u32 << held as u8;
    let (mut predicted, mut server) = (BTreeMap::<i32, bool>::new(), BTreeMap::<i32, bool>::new());
    let (mut lived, mut pressed_at, mut released_at) = (0u32, None, None);
    for _ in 0..3000u32 {
        if lived >= 1000 { break; }
        let alive = battle.clients[0].receiver.own.alive;
        let l = lived;
        // The button: down for commands 60-65 (Left from 61), and 200-799 with Forward held to 899.
        let button = alive && ((60..66).contains(&l) || (200..800).contains(&l));
        battle.clients[0].sender.soldier = SoldierInput { roll: button, ..Default::default() };
        if alive && burst_at == Some(l) {
            battle.clients[0].burst = Some((battle.now, battle.now + 500.));
        }
        battle.step(|_, _| {
            let mut command = ClientCommand::default();
            if alive && (61..120).contains(&l) { command.held |= hold(ClientHeld::Left); }
            if alive && (200..900).contains(&l) { command.held |= hold(ClientHeld::Forward); }
            if alive && (l == 60 || l == 200) { command.actions |= press(ClientAction::Roll); }
            (command, ClientLook::default())
        });
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        if !alive { continue; }
        lived += 1;
        let tick = player.replay.predicted_tick() as i32;
        if let Some(state) = player.replay.swbf2_state() {
            predicted.entry(tick).or_insert(state.roll.is_some());
        }
        // The server's soldier rolls crouched; this script never crouches him otherwise.
        server.insert(player.receiver.own.tick as i32, player.receiver.own.posture == bfe_sim::gen::Posture::Crouch as usize);
        if l == 60 { pressed_at = Some(tick); }
        if l == 800 { released_at = Some(tick); }
    }
    assert_eq!(lived, 1000, "{way}: alive for {lived} ticks");
    // Roll starts: a tick seen rolling whose last tick seen before it was standing (the server's own state comes
    // with its corrections, which may skip ticks: such a start is up to the gap late).
    let starts = |seen: &BTreeMap<i32, bool>| -> Vec<i32> {
        seen.iter().zip(seen.iter().skip(1)).filter(|((_, was), (_, on))| **on && !**was).map(|(_, (t, _))| *t).collect()
    };
    let (ours, theirs) = (starts(&predicted), starts(&server));
    let gap = server.keys().zip(server.keys().skip(1)).map(|(a, b)| b - a).max().unwrap_or(0);
    let (pressed, released) = (pressed_at.unwrap(), released_at.unwrap());
    let player = &battle.clients[0];
    println!("{way}: press at {pressed}, release at {released}; predicted starts {ours:?}; server starts {theirs:?} \
        (server seen {} ticks, widest gap {gap}); corrected {:.3} m, {} snaps, {} commands late",
        server.len(), player.replay.correction_metres, player.replay.snaps, player.sender.late);
    // A roll the client did not predict (or one it predicted the server did not make) moves him about 8.5 m.
    assert!(player.replay.snaps == 0 && player.replay.correction_metres < 0.5, "{way}: {} m corrected", player.replay.correction_metres);
    let matched = |server_start: &i32| ours.iter().any(|t| (0..=gap.max(1) - 1).contains(&(server_start - t)));
    // Pressed a tick before the direction: the roll starts with the direction, on both sides.
    assert_eq!(ours.first(), Some(&(pressed + 1)), "{way}");
    assert!(ours.iter().filter(|t| **t > pressed + 100).count() >= 3, "{way}: held, he rolls again as each roll ends");
    assert!(ours.iter().chain(&theirs).all(|t| *t < released), "{way}: no roll starts after the release");
    // Every roll the server started is one the client predicted; without a burst, also the other way round.
    assert!(theirs.iter().all(matched), "{way}: every server roll was predicted");
    if burst_at.is_none() {
        assert_eq!(ours.len(), theirs.len(), "{way}: the server rolls as often as predicted");
    }
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn first_person_arms_and_side_roll_follow_predicted_camera_online() {
    use crate::input_family::SoldierInput;
    use crate::online::first_person2::{synthetic_roll_curves, synthetic_views_for_class, RollInput};
    use bfe_presentation::cameras::motion::Motion;
    let dir = std::env::temp_dir().join(format!("bfe-client-366-online-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut battle = SteppedBattle::start(&root, "swbf2/yard:cw:eli", "off");
    battle.join(&root, "swbf2/yard:cw:eli", "off", "one", true, false, 100., false);
    let press = |action: ClientAction| 1u32 << action as u8;
    let hold = |held: ClientHeld| 1u32 << held as u8;
    let mut views = None;
    let mut roll_input = RollInput::default();
    let mut motion = Motion::new();
    let keys = synthetic_roll_curves();
    let identity = three::Matrix4::default().elements;
    let (mut lived, mut settled_at) = (0u32, None::<u32>);
    let mut baseline: Option<([f64; 3], [f64; 16])> = None;
    let mut first = [None::<u32>; 3]; // [camera, arms, roll_tilt]
    let mut peak_tilt = 0.0_f64;
    let mut prev_tilt = three::Vector3::default();
    for _ in 0..800u32 {
        let alive = battle.clients[0].receiver.own.alive;
        let l = lived;
        let trigger = settled_at.is_some_and(|at| l == at);
        let rolling_hold = settled_at.is_some_and(|at| (at..at + 6).contains(&l));
        battle.clients[0].sender.soldier = SoldierInput { roll: rolling_hold, ..Default::default() };
        battle.step(|_, _| {
            let mut command = ClientCommand::default();
            if rolling_hold { command.held |= hold(ClientHeld::Left); }
            if trigger { command.actions |= press(ClientAction::Roll); }
            (command, ClientLook::default())
        });
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.replay.present(0.5, 1. / 60., &player.sender.history.loose, &player.receiver.own);
        if !alive || player.receiver.own.class == 0 {
            player.receiver.publications.clear();
            continue;
        }
        let v = views.get_or_insert_with(|| synthetic_views_for_class(player.receiver.own.class));
        v.observe_predicted(&player.receiver, &player.replay, None);
        let shown = player
            .replay
            .swbf2_predicted_ticks()
            .map_or(player.receiver.clock.shown, |(_, s)| s);
        let (dive, clock) = roll_input.frame(v.side_roll(shown));
        motion.roll = clock;
        if let Some(body) = &player.replay.displayed {
            motion.update(
                1. / 60.,
                body.posture as usize,
                body.air.map_or(0, |a| a as usize + 1),
                dive,
                three::Vector3::new(body.velocity[0], body.velocity[1], body.velocity[2]),
                true,
                &keys,
            );
        }
        v.frame_predicted(&player.receiver, &player.replay, &identity, 0., 1. / 60., false);
        player.receiver.publications.clear();
        lived += 1;
        if let Some((body, hand)) = (settled_at.is_none() && lived >= 60)
            .then(|| player.replay.displayed.as_ref().zip(v.hand_world()))
            .flatten()
        {
            settled_at = Some(lived);
            baseline = Some((body.position, hand));
            prev_tilt = motion.offset();
            continue;
        }
        if let (Some(at), Some((cam0, hand0))) = (settled_at, baseline) {
            let elapsed = l.saturating_sub(at);
            let cam = player.replay.displayed.as_ref().unwrap().position;
            let cam_moved = (cam[0] - cam0[0]).hypot(cam[2] - cam0[2]) > 0.001;
            let hand = v.hand_world().unwrap();
            let arms_moved = (0..16).any(|i| (hand[i] - hand0[i]).abs() > 1e-4);
            let tilt = motion.offset();
            let tilted = tilt.length() > 1e-4;
            peak_tilt = peak_tilt.min(tilt.y);
            assert!(tilt.distance_to(&prev_tilt) < 0.2, "online roll tilt jumped at elapsed {elapsed}");
            prev_tilt = tilt;
            for (slot, changed) in first.iter_mut().zip([cam_moved, arms_moved, tilted]) {
                if changed && slot.is_none() { *slot = Some(elapsed); }
            }
            if elapsed >= 50 { break; }
        }
    }
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(first, [Some(0), Some(0), Some(0)], "online [camera, arms, roll_tilt] tick lag: {first:?}");
    assert!(peak_tilt < -0.35, "online roll camera tilt did not reach peak: {peak_tilt}");
    assert!(prev_tilt.length() < 1e-9, "online roll camera tilt did not settle cleanly: {}", prev_tilt.length());
}

/// One press of a 2005 soldier's primary fire, as his own prediction and the
/// server answered it.
#[derive(Debug, Default)]
struct FirePress {
    /// Whether the test measures this press (else it only sets the weapon up).
    measured: bool,
    /// The tick of the command that carried the press.
    tick: f64,
    /// His prediction on the frame before the press: sprinting, rolling, his
    /// launcher reloading; and sprinting on the press's own.
    sprinting: bool,
    rolling: bool,
    reloading: bool,
    sprinting_after: bool,
    /// The tick his prediction first fired the round on, every tick it did
    /// (a correction can make it fire one again), and the tick the server's
    /// world fired it on (its copy of his weapon spent the round).
    predicted: Option<f64>,
    predicted_all: Vec<f64>,
    server: Option<f64>,
    /// Whether, after the press and before the next one, his prediction and the
    /// server started the round's wind-up, and his prediction rolled.
    wound_up: bool,
    server_wound_up: bool,
    rolled_after: bool,
    /// At the press: the server's soldier thrown by a blast, his prediction's not.
    server_thrown: bool,
    predicted_thrown: bool,
}

/// What the server's world has of a player's living soldier.
#[derive(Clone, Copy, Debug, Default)]
struct ServerSoldier {
    generation: f64,
    /// Weapon 0's clip and the rounds of its salvo still to come.
    clip: f64,
    salvos: f64,
    thrown: bool,
}

/// `id`'s living soldier in the server's world.
fn server_soldier(host: &bfe_server::world_worker::NativeWorldHost, id: u32) -> Option<ServerSoldier> {
    use bfe_sim::gen::BlockHeader as B;
    let block = host.context.export(u32::from(bfe_sim::gen::KIND_UNIT), 1).ok()?;
    let (stride, rows, heap_at) = (block[B::STRIDE] as usize, block[B::ROWS] as usize, block[B::HEAP] as usize);
    let heap = &block[heap_at..heap_at + block[B::HEAP_WORDS] as usize];
    (0..rows).find_map(|i| {
        let row = &block[B::WORDS + i * stride..B::WORDS + (i + 1) * stride];
        if row[0] as u32 != id { return None; }
        let mut unit = bfe_sim::gen::Unit::default();
        unit.take_full(row, heap);
        let thrown = matches!(&unit.soldier, bfe_sim::gen::UnitBody::Soldier(s) if s.air == Some(bfe_sim::gen::Air::Thrown));
        let weapon = unit.combat.weapons.first()?;
        unit.alive.then_some(ServerSoldier { generation: unit.generation, clip: weapon.clip, salvos: weapon.salvos_left, thrown })
    })
}

/// What a trial's script asks for on one of its commands: the command, the roll
/// button's level, a measured press (the button then stays down for the trial's
/// count of commands), a press that only sets the weapon up (one command down),
/// a press of the secondary trigger (one command down), the server's state
/// packets to this client lost for the next ticks, and whether the trial is over.
#[derive(Default)]
struct FireStep {
    command: ClientCommand,
    look: ClientLook,
    roll: bool,
    press: bool,
    setup: bool,
    secondary: bool,
    lose_states: u32,
    /// With a press: the server's state packets of the ticks before the press's own are lost.
    lose_until_press: bool,
    done: bool,
}

/// A soldier of the 2005 class whose name holds `class`, on geo1's Conquest with
/// no bots, joined to the real server 60 ms each way with his own prediction,
/// plays one trial for each of `downs` whenever his first weapon is ready:
/// `script(trial, step, replay, server)` drives it, and its measured press
/// keeps the button down for `downs[trial]` commands. Each measured press as
/// both sides answered it, and the prediction's snaps and corrected metres.
fn fire_presses(class: &str, downs: &[u32], script: impl FnMut(usize, u32, &Replay, Option<ServerSoldier>) -> FireStep) -> (Vec<FirePress>, u32, f64) {
    fire_presses_in("swbf2/geo1:cw:con", true, class, downs, script)
}

/// [`fire_presses`] in the battle `entry`, the host's friendly fire on or
/// off: a soldier of `class` on whichever team has it.
fn fire_presses_in(entry: &str, friendly_fire: bool, class: &str, downs: &[u32],
    mut script: impl FnMut(usize, u32, &Replay, Option<ServerSoldier>) -> FireStep) -> (Vec<FirePress>, u32, f64) {
    let prepared = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(|p| p.parent()).expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content").to_path_buf();
    let mut battle = SteppedBattle::start_with(&root, entry, "off", friendly_fire);
    let ids = battle.host.registry_message()["registry"]["classes"].as_array().unwrap().clone();
    let id_of = |name: &str| ids.iter().find(|row| row[1].as_str() == Some(name)).and_then(|row| row[0].as_u64()).unwrap() as usize;
    battle.join(&root, entry, "off", "one", false, true, 60., false);
    battle.clients[0].up_ms = 60.;
    battle.clients[0].sender.auto_spawn = false;
    let mut panel = Plain::default();
    let (mut requested, mut team, mut born, mut step_no, mut asked_team) = (false, 0u8, None::<u32>, 0u32, false);
    let (mut trial, mut step, mut in_trial, mut idle, mut down) = (0usize, 0u32, false, 0u32, 0u32);
    let mut presses: Vec<FirePress> = Vec::new();
    let (mut server, mut last) = (None::<ServerSoldier>, String::new());
    for _ in 0..30_000u32 {
        if trial == downs.len() && idle > 200 { break; }
        step_no += 1;
        let player = &battle.clients[0];
        let alive = player.receiver.own.alive;
        let weapons: Vec<_> = player.replay.weapons().collect();
        let ready = alive && born.is_some_and(|b| step_no > b + 120)
            && weapons.first().is_some_and(|w| w.clip >= 0.99 && w.reload_left <= 0. && w.wait <= 1e-6)
            && weapons.iter().all(|w| w.throw_time < 0. && w.salvos_left <= 0. && !w.firing);
        let state = player.replay.swbf2_state();
        let thrown = player.replay.body.as_ref().is_some_and(|b| b.air == Some(bfe_sim::gen::Air::Thrown));
        let before = (state.is_some_and(|s| s.sprint_time.is_some()), state.is_some_and(|s| s.roll.is_some()),
            weapons.first().is_some_and(|w| w.reload_left > 0.), thrown);
        let (mut command, mut look, mut roll, mut pressed, mut lose_states) = (ClientCommand::default(), ClientLook::default(), false, None, 0.);
        if !in_trial && trial < downs.len() && ready {
            (in_trial, step) = (true, 0);
        }
        if in_trial && alive {
            let s = script(trial, step, &player.replay, server);
            (command, look, roll, lose_states) = (s.command, s.look, s.roll, f64::from(s.lose_states));
            if s.lose_until_press {
                // The press's command is for the tick after the replay's newest; the
                // server's ticks from its next one up to the press's are lost.
                lose_states = (player.replay.predicted_tick() + 1. - f64::from(battle.host.tick) - 1.).max(1.);
            }
            if s.press || s.setup {
                down = if s.press { downs[trial] } else { 1 };
                command.actions |= 1 << ClientAction::FirePrimary as u8;
                pressed = Some(s.press);
            }
            if s.secondary {
                command.actions |= 1 << ClientAction::FireSecondary as u8;
                command.held |= 1 << ClientHeld::Secondary as u8;
            }
            step += 1;
            if s.done {
                (in_trial, trial, idle) = (false, trial + 1, 0);
            }
        } else {
            idle += 1;
        }
        if down > 0 {
            command.held |= 1 << ClientHeld::Primary as u8;
            down -= 1;
        }
        battle.clients[0].sender.soldier = crate::input_family::SoldierInput { roll, ..Default::default() };
        if lose_states > 0. {
            // The server's state packets to him on their way and for the next
            // ticks are lost, as on a link that drops them.
            let client = &mut battle.clients[0];
            client.to_client.retain(|(_, text, _)| *text);
            client.states_lost_until = battle.now + (lose_states + 0.5) * 1000. / 60.;
        }
        battle.step(|_, _| (command.clone(), ClientLook { x: look.x, y: look.y }));
        let player = &mut battle.clients[0];
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        if !player.receiver.own.alive {
            assert!(born.is_none() || trial == downs.len(), "he lives through the trials");
            if let Some(view) = player.receiver.mission_view.as_deref() {
                if let Some((_, t)) = view.local_character { team = t; }
                if !requested && view.deploy_ready && player.receiver.complete && player.receiver.corrections > 0 && team != 0 {
                    let classes = &view.admission.teams[usize::from(team - 1)].classes;
                    match classes.iter().find(|c| c.contains(class)) {
                        Some(name) => {
                            player.sender.request_spawn(&player.receiver, team, id_of(name), 0);
                            requested = true;
                        }
                        // The class is the other team's: ask to join it.
                        None if !asked_team => {
                            player.sender.request_team(&player.receiver, 3 - team);
                            asked_team = true;
                        }
                        None => {}
                    }
                }
            }
        } else if born.is_none() {
            born = Some(step_no);
        }
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        if let Some(measured) = pressed {
            let after = player.replay.swbf2_state().is_some_and(|s| s.sprint_time.is_some());
            let (sprinting, rolling, reloading, predicted_thrown) = before;
            presses.push(FirePress { measured, tick: player.replay.predicted_tick(), sprinting, rolling, reloading, sprinting_after: after,
                server_thrown: server.is_some_and(|s| s.thrown), predicted_thrown, ..FirePress::default() });
        }
        // The rounds this frame's prediction fired, each to the latest press made before it.
        for shot in player.replay.shots.iter().filter(|shot| shot.button == 0) {
            if let Some(press) = presses.iter_mut().rev().find(|p| p.tick <= shot.tick) {
                press.predicted.get_or_insert(shot.tick);
                press.predicted_all.push(shot.tick);
            }
        }
        if let Some(press) = presses.last_mut() {
            press.wound_up |= player.replay.weapons().next().is_some_and(|w| w.salvos_left > 0.);
            press.rolled_after |= player.replay.swbf2_state().is_some_and(|s| s.roll.is_some());
        }
        player.receiver.publications.clear();
        // The server's rounds: a tick its world's copy of his weapon spent one.
        let own = &battle.clients[0].receiver.own;
        let now = own.alive.then(|| server_soldier(&battle.host, own.id as u32)).flatten();
        let tick = f64::from(battle.host.tick);
        if let Some(press) = presses.iter_mut().rev().find(|p| p.tick <= tick) {
            if let (Some(was), Some(now)) = (server, now) {
                if now.clip < was.clip - 1e-6 {
                    press.server.get_or_insert(tick);
                }
            }
            press.server_wound_up |= now.is_some_and(|s| s.salvos > 0.);
        }
        server = now;
        let player = &battle.clients[0];
        last = format!("alive {} born {born:?} server {server:?} weapons {:?}", player.receiver.own.alive,
            player.replay.weapons().map(|w| (w.clip, w.reload_left, w.wait, w.throw_time, w.salvos_left, w.firing)).collect::<Vec<_>>());
    }
    assert_eq!(trial, downs.len(), "every trial was played: {last}");
    let replay = &battle.clients[0].replay;
    let (snaps, corrected) = (count(replay.snaps), replay.correction_metres);
    let measured: Vec<FirePress> = presses.into_iter().filter(|p| p.measured).collect();
    for press in &measured { println!("{class}: {press:?}"); }
    println!("{class}: {snaps} snaps, {corrected:.3} m corrected; at the end {last}");
    (measured, snaps, corrected)
}

/// The ticks from a press made standing to the launcher's round: its own wind-up (0.25 s).
const WIND_UP: f64 = 15.;

// A 2005 rocketeer who presses fire while he sprints ends the sprint and fires
// at once: his round leaves after the launcher's own wind-up, as it does from a
// stand, on the same tick in his prediction and on the server, whether he taps
// the button or holds it.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_press_while_sprinting_ends_the_sprint_and_fires_at_once_on_both_sides() {
    let forward = 1 << ClientHeld::Forward as u8;
    let sprint = 1 << ClientHeld::Sprint as u8;
    let mut pressed_at = None;
    let (presses, snaps, corrected) = fire_presses("rocketeer", &[2, 1, 8, 1, 8], |trial, step, replay, _| {
        if step == 0 { pressed_at = None; }
        if trial == 0 {
            // Standing: the launcher's own wind-up.
            return FireStep { press: step == 10, done: step == 60, ..FireStep::default() };
        }
        let mut command = ClientCommand { held: forward, ..ClientCommand::default() };
        if pressed_at.is_none_or(|at| step < at + 40) { command.held |= sprint; }
        let sprinting = replay.swbf2_state().is_some_and(|s| s.sprint_time.is_some_and(|t| t > 0.3));
        let press = pressed_at.is_none() && step >= 40 && sprinting;
        if press { pressed_at = Some(step); }
        let done = pressed_at.is_some_and(|at| step == at + 60) || step == 400;
        FireStep { command, press, done, ..FireStep::default() }
    });
    assert_eq!(presses.len(), 5, "{presses:?}");
    assert_eq!((presses[0].predicted, presses[0].server),(Some(presses[0].tick + WIND_UP), Some(presses[0].tick + WIND_UP)), "standing");
    for press in &presses[1..] {
        assert!(press.sprinting && !press.sprinting_after, "the press ends the sprint on its own tick: {press:?}");
        assert_eq!(press.predicted, Some(press.tick + WIND_UP), "the press fires at once: {press:?}");
        assert_eq!(press.server, press.predicted, "the server fires on the tick his prediction does: {press:?}");
    }
    assert!(snaps == 0 && corrected < 0.5, "the server moved him as he was predicted: {snaps} snaps, {corrected} m");
}

// A 2005 rocketeer who presses fire during a roll and keeps the button down
// fires when the roll lets his gun go, on the same tick in his prediction and
// on the server. A press let go before then is gone on both sides. A rocket
// clicked just before a roll is in its wind-up when the roll holds the gun: it
// is not fired, on either side.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_press_held_through_a_roll_fires_when_it_ends_and_a_released_one_is_lost_on_both_sides() {
    let forward = 1 << ClientHeld::Forward as u8;
    let mut pressed_at = None;
    let (presses, snaps, corrected) = fire_presses("rocketeer", &[90, 2, 90, 2, 2], |trial, step, replay, _| {
        if step == 0 { pressed_at = None; }
        // The last trial clicks first and rolls two ticks later.
        let roll_at = if trial == 4 { 4 } else { 2 };
        let mut command = ClientCommand::default();
        if step < roll_at + 10 { command.held |= forward; }
        if step == roll_at { command.actions |= 1 << ClientAction::Roll as u8; }
        let rolling = replay.swbf2_state().is_some_and(|s| s.roll.is_some());
        let press = pressed_at.is_none() && if trial == 4 { step == 2 } else { step >= 6 && rolling };
        if press { pressed_at = Some(step); }
        let done = pressed_at.is_some_and(|at| step == at + 150) || step == 300;
        FireStep { command, roll: step == roll_at, press, done, ..FireStep::default() }
    });
    assert_eq!(presses.len(), 5, "{presses:?}");
    let cut = &presses[4];
    assert!(!cut.rolling, "clicked before the roll: {cut:?}");
    // The click started the wind-up on both sides and the roll came after it: the cut is the roll's.
    assert!(cut.wound_up && cut.server_wound_up && cut.rolled_after, "a wind-up, then a roll: {cut:?}");
    assert_eq!((cut.predicted, cut.server), (None, None), "a wind-up the roll cuts fires nothing: {cut:?}");
    for (n, press) in presses[..4].iter().enumerate() {
        assert!(press.rolling, "pressed in the roll: {press:?}");
        if n % 2 == 0 {
            let fired = press.predicted.expect("a held press fires");
            assert!(fired > press.tick + WIND_UP, "it waits for the roll's end: {press:?}");
            assert_eq!(press.server, press.predicted, "the server fires on the tick his prediction does: {press:?}");
        } else {
            assert_eq!((press.predicted, press.server), (None, None), "a press let go in the roll is lost: {press:?}");
        }
    }
    assert!(snaps == 0 && corrected < 0.5, "the server moved him as he was predicted: {snaps} snaps, {corrected} m");
}

// A 2005 rocketeer who presses fire as his launcher's reload runs out and keeps
// the button down fires when the reload ends, on the same tick in his prediction
// and on the server. A press let go before then is gone on both sides.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_press_held_through_the_reloads_end_fires_then_and_a_released_one_is_lost_on_both_sides() {
    let mut pressed_at = None;
    let (presses, snaps, corrected) = fire_presses("rocketeer", &[60, 2, 60, 2], |_, step, replay, _| {
        if step == 0 { pressed_at = None; }
        // A round to start the reload, then a press in its last fifth of a second.
        let left = replay.weapons().next().map_or(0., |w| w.reload_left);
        let press = pressed_at.is_none() && step > 30 && left > 0. && left <= 0.2;
        if press { pressed_at = Some(step); }
        let done = pressed_at.is_some_and(|at| step == at + 120) || step == 600;
        FireStep { setup: step == 2, press, done, ..FireStep::default() }
    });
    assert_eq!(presses.len(), 4, "{presses:?}");
    for (n, press) in presses.iter().enumerate() {
        assert!(press.reloading, "pressed in the reload: {press:?}");
        if n % 2 == 0 {
            let fired = press.predicted.expect("a held press fires");
            assert!(fired > press.tick + WIND_UP, "it waits for the reload's end: {press:?}");
            assert_eq!(press.server, press.predicted, "the server fires on the tick his prediction does: {press:?}");
        } else {
            assert_eq!((press.predicted, press.server), (None, None), "a press let go in the reload is lost: {press:?}");
        }
    }
    assert!(snaps == 0 && corrected < 0.5, "the server moved him as he was predicted: {snaps} snaps, {corrected} m");
}

// A 2005 rocketeer throws his thermal detonator at his feet (friendly fire off:
// it spares his health and still pushes him); its blast throws him on the
// server. He presses fire as it does and keeps the button down, on a tick his
// prediction had him free (it learns of the blast only from a correction), and
// the corrections of the ticks before the press are lost on the way to him.
// The server's press waits for him to get up and fires then, and his
// prediction fires on that same tick. (The case where his own past alone would
// have lost the press: `client::swbf2_tests::thrown`.)
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_press_held_through_a_blast_the_prediction_did_not_see_fires_on_the_servers_tick() {
    let mut pressed_at = None;
    let (presses, _, _) = fire_presses_in("swbf2/geo1:cw:con", false, "rocketeer", &[240], |_, step, _, server| {
        if step == 0 { pressed_at = None; }
        let mut look = ClientLook::default();
        // Look down, then toss the detonator at his feet.
        if step < 30 { look.y = 40.; }
        let press = pressed_at.is_none() && step > 32 && server.is_some_and(|s| s.thrown);
        if press { pressed_at = Some(step); }
        let done = pressed_at.is_some_and(|at| step == at + 300) || step == 900;
        FireStep { look, secondary: step == 32, press, lose_until_press: press, done, ..FireStep::default() }
    });
    assert_eq!(presses.len(), 1, "the blast threw him: {presses:?}");
    let press = &presses[0];
    assert!(press.server_thrown && !press.predicted_thrown, "the server had him thrown, his prediction not: {press:?}");
    let fired = press.server.expect("the server fires the waiting press when he is up");
    assert!(fired > press.tick + WIND_UP, "the press waited: {press:?}");
    assert!(press.predicted_all.contains(&fired), "his prediction fires it on the server's tick: {press:?}");
}

// A 2005 officer (the hunt's, open from the start) presses his secondary, a
// power, and his gun's trigger on the same tick: the power is the soldier's,
// never the arsenal's, so the gun fires, on the same tick in his prediction and
// on the server.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_power_pressed_with_the_gun_leaves_the_gun_free_on_both_sides() {
    let (presses, snaps, corrected) = fire_presses_in("swbf2/kas2:cw:hunt", true, "officer_hunt", &[4], |_, step, _, _| {
        FireStep { press: step == 10, secondary: step == 10, done: step == 120, ..FireStep::default() }
    });
    assert_eq!(presses.len(), 1, "{presses:?}");
    let press = &presses[0];
    let fired = press.predicted.expect("the gun fires");
    assert_eq!(press.server, Some(fired), "the server fires on the tick his prediction does: {press:?}");
    assert!(snaps == 0 && corrected < 0.5, "the server moved him as he was predicted: {snaps} snaps, {corrected} m");
}

/// What a 2005 hero's guard did in a played battle, on the server and in his own prediction.
#[derive(Debug, Default)]
struct GuardRun {
    /// Each guard's first and last tick: on the server, and as his prediction drew it frame by frame.
    server: Vec<(u32, u32)>,
    predicted: Vec<(u32, u32)>,
    /// Guards that ended on a tick his block button was held (by the command of that tick): on the server and drawn.
    server_dropped_held: u32,
    predicted_dropped_held: u32,
    snaps: u32,
    /// The corrections he took while living as the hero, and those his own combo record (kind 38) did not come with,
    /// by their tick less the tick of the first correction of his life.
    corrections: u32,
    without_record: Vec<f64>,
}

/// The first and last tick of each run of guarding ticks in `seq` (in the order drawn or stepped).
fn guard_intervals(seq: impl Iterator<Item = (u32, bool)>) -> Vec<(u32, u32)> {
    let (mut out, mut open) = (Vec::new(), None::<(u32, u32)>);
    for (tick, guard) in seq {
        match (guard, open) {
            (true, None) => open = Some((tick, tick)),
            (true, Some((first, _))) => open = Some((first, tick)),
            (false, Some(run)) => {
                out.push(run);
                open = None;
            }
            (false, None) => {}
        }
    }
    out.extend(open);
    out
}

/// How many times in `seq` a guard ended on a tick `held` says the block button was held.
fn guard_dropped_held(seq: &[(u32, bool)], held: &std::collections::HashMap<u32, bool>) -> u32 {
    count(seq.windows(2).filter(|w| w[0].1 && !w[1].1 && held.get(&w[1].0) == Some(&true)).count())
}

/// A 2005 saber hero whose class name holds `class`, on `entry` with no bots and the hold-to-block setting on,
/// joined to the real server `delay_ms` each way, what he sends held back to `batch_ms` bunches, his state
/// packets rough or not. For each of `trials`, 150 ticks apart, he taps block, and everything he sends and is
/// sent is lost for the next 5 ticks, so the tap reaches the server after the tick his prediction took it on
/// and a correction must bring his guard's clock to the server's; on odd trials he presses block again inside
/// the guard's minimum and holds it 60 ticks. Each guard on both sides.
fn guard_taps(entry: &str, class: &str, delay_ms: f64, batch_ms: f64, rough: bool, trials: u32) -> GuardRun {
    let prepared = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(|p| p.parent()).expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content").to_path_buf();
    let mut battle = SteppedBattle::start(&root, entry, "off");
    let ids = battle.host.registry_message()["registry"]["classes"].as_array().unwrap().clone();
    let id_of = |name: &str| ids.iter().find(|row| row[1].as_str() == Some(name)).and_then(|row| row[0].as_u64()).unwrap() as usize;
    battle.join(&root, entry, "off", "one", false, true, delay_ms, rough);
    battle.clients[0].up_ms = delay_ms;
    battle.clients[0].up_batch_ms = batch_ms;
    battle.clients[0].sender.auto_spawn = false;
    let mut panel = Plain::default();
    let (mut requested, mut team, mut asked_team, mut born) = (false, 0u8, false, None::<u32>);
    // His block button by the tick of the command that carried it; the server's guard by tick; the drawn tick
    // and combo state by frame; and whether each state of his combo guards (the server's word).
    let mut held: std::collections::HashMap<u32, bool> = Default::default();
    let mut server: Vec<(u32, bool)> = Vec::new();
    let mut drawn: Vec<(u32, u16)> = Vec::new();
    let mut guards: std::collections::HashMap<u16, bool> = Default::default();
    const PERIOD: u32 = 150;
    let mut was_down = false;
    let (mut corrected, mut corrections, mut without_record, mut first) = (0., 0, Vec::new(), None);
    for step in 0..40_000u32 {
        if born.is_some_and(|b| step > b + 120 + trials * PERIOD + 120) { break; }
        let (tap, down) = born.and_then(|b| step.checked_sub(b + 120)).map_or((false, false), |t| {
            let (k, at) = (t / PERIOD, t % PERIOD);
            let tap = k % 5;
            let again = tap + 12 + (k * 5) % 15;
            let tapped = k < trials && at == tap;
            (tapped, tapped || (k < trials && k % 2 == 1 && (again..again + 60).contains(&at)))
        });
        if tap {
            // Lost both ways for 5 ticks: the tap reaches the server two or three ticks after its own tick.
            battle.clients[0].burst = Some((battle.now, battle.now + 5.5 * 1000. / 60.));
        }
        let mut command = ClientCommand::default();
        if down {
            command.held |= 1 << ClientHeld::Block as u8;
        }
        battle.clients[0].sender.soldier =
            crate::input_family::SoldierInput { block_pressed: down && !was_down, hold_to_block: true, ..Default::default() };
        was_down = down;
        battle.step(|_, _| (command.clone(), ClientLook::default()));
        let player = &mut battle.clients[0];
        held.insert(player.sender.command_tick() as u32, down);
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        if !player.receiver.own.alive {
            assert!(born.is_none(), "he lives through the trials");
            if let Some(view) = player.receiver.mission_view.as_deref() {
                if let Some((_, t)) = view.local_character { team = t; }
                if !requested && view.deploy_ready && player.receiver.complete && player.receiver.corrections > 0 && team != 0 {
                    let classes = &view.admission.teams[usize::from(team - 1)].classes;
                    match classes.iter().find(|c| c.contains(class)) {
                        Some(name) => {
                            player.sender.request_spawn(&player.receiver, team, id_of(name), 0);
                            requested = true;
                        }
                        None if !asked_team => {
                            player.sender.request_team(&player.receiver, 3 - team);
                            asked_team = true;
                        }
                        None => {}
                    }
                }
            }
        } else if born.is_none() {
            born = Some(step);
        }
        if born.is_some() && player.receiver.own.alive && player.receiver.own.tick > corrected {
            corrected = player.receiver.own.tick;
            corrections += 1;
            let first = *first.get_or_insert(corrected);
            if player.receiver.swbf2_own_melee().is_none() {
                without_record.push(corrected - first);
            }
        }
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        if born.is_some() {
            if let Some(melee) = player.replay.swbf2_melee() {
                drawn.push((player.replay.predicted_tick() as u32, melee.state));
            }
        }
        player.receiver.publications.clear();
        let slot = battle.clients[0].receiver.own.id as u32;
        let tick = battle.host.tick;
        let (mut guard, mut state) = (None, None);
        battle.host.context.owned(|w| {
            w.probe_guard(|s, _, _, g, _, _| if s == slot { guard = Some(g); });
            w.probe_melee(f64::from(tick), |s, _, pose| if s == slot { state = Some(pose.state); });
        }).unwrap();
        if let (Some(g), Some(s), Some(_)) = (guard, state, born) {
            guards.insert(s, g);
            server.push((tick, g));
        }
    }
    assert!(born.is_some(), "he took the hero");
    let drawn: Vec<(u32, bool)> = drawn.into_iter().map(|(t, s)| (t, guards.get(&s).copied().unwrap_or(false))).collect();
    GuardRun {
        server: guard_intervals(server.iter().copied()),
        predicted: guard_intervals(drawn.iter().copied()),
        server_dropped_held: guard_dropped_held(&server, &held),
        predicted_dropped_held: guard_dropped_held(&drawn, &held),
        snaps: count(battle.clients[0].replay.snaps),
        corrections,
        without_record,
    }
}

/// Every guard of a played run ends on the same tick on the server and in his prediction, none is dropped
/// while the block button is held, and some taps reached the server late (the corrections did the work); his own
/// combo record came with every correction he took as the hero but the first of his life (the server writes neither
/// his record nor his shared display for the tick his life began), so the record did the work, not the display.
fn check_guards(run: &GuardRun, trials: usize) {
    println!("{run:?}");
    assert!(run.corrections > 0 && run.without_record.iter().all(|&after| after == 0.), "his combo record with every correction: {run:?}");
    assert_eq!(run.server.len(), trials, "one guard a trial on the server: {run:?}");
    assert_eq!(run.predicted.len(), run.server.len(), "no guard drawn dropped and raised again: {run:?}");
    for (server, predicted) in run.server.iter().zip(&run.predicted) {
        assert_eq!(server.1, predicted.1, "the guard ends on the same tick: server {server:?}, drawn {predicted:?}");
        assert!(server.1 + 1 - server.0 >= 40, "the minimum: {server:?}");
    }
    assert_eq!((run.server_dropped_held, run.predicted_dropped_held), (0, 0), "no guard ended while held");
    let late = run.server.iter().zip(&run.predicted).filter(|(s, p)| s.0 != p.0).count();
    println!("guards {} late taps {late} snaps {}", run.server.len(), run.snaps);
    assert!(late > 0, "some taps reached the server after their tick: {run:?}");
}

// A 2005 saber hero with the hold-to-block setting taps block (and on every
// other trial presses it again inside the guard's minimum and holds it) over a
// 60 ms round trip whose uplink arrives in 50 ms bunches, each tap reaching the
// server late: his prediction draws each guard ending on the tick the server's
// ends, never drops one while the button is held, and never drops one early to
// raise it again.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_guard_ends_on_the_same_tick_in_the_prediction_and_on_the_server_at_60_ms() {
    check_guards(&guard_taps("swbf2/tat2:gcw:eli", "obiwan", 30., 50., false, 12), 12);
}

// The same over a 120 ms round trip with a rough downlink (late, reordered and lost state packets).
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_2005_guard_ends_on_the_same_tick_in_the_prediction_and_on_the_server_at_120_ms_with_jitter() {
    check_guards(&guard_taps("swbf2/tat2:gcw:eli", "obiwan", 60., 50., true, 12), 12);
}

/// One player of a played battle and what reached him over the measured seconds: the bytes of his own datagrams,
/// and the hero combo records (kind 38) and their removals his receiver read.
#[derive(Debug, Default)]
struct ComboBytes {
    class: String,
    seconds: f64,
    own_bytes: usize,
    records: u32,
    /// The records' own bytes (each record as long as what it carries).
    record_bytes: usize,
    removals: u32,
}

/// Plays `entry` with one player for each of `classes` (the first class of his team's list that contains the
/// name), each on a 30 ms way each direction, each pressing fire every 25 ticks and tapping block every 90 once
/// born, for `seconds` after the last is born. With `tape`, the first player's received messages are written
/// there after the server's record table (`BFET`, the table's length and text, then each message: text flag,
/// arrival time, length, bytes).
fn combo_bytes(entry: &str, classes: &[&str], seconds: u32, tape: Option<&std::path::Path>) -> Vec<ComboBytes> {
    const IDS: [&str; 3] = ["one", "two", "three"];
    let prepared = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(|p| p.parent()).expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content").to_path_buf();
    let mut battle = SteppedBattle::start(&root, entry, "off");
    battle.taping.extend(IDS.iter().take(classes.len()));
    let ids = battle.host.registry_message()["registry"]["classes"].as_array().unwrap().clone();
    let id_of = |name: &str| ids.iter().find(|row| row[1].as_str() == Some(name)).and_then(|row| row[0].as_u64()).unwrap() as usize;
    for id in IDS.iter().take(classes.len()) {
        let at = battle.join(&root, entry, "off", id, false, true, 30., false);
        battle.clients[at].up_ms = 30.;
        battle.clients[at].sender.auto_spawn = false;
    }
    let mut panels: Vec<Plain> = classes.iter().map(|_| Plain::default()).collect();
    /// One player's way in: spawn asked for, his team, the other team asked for, the step he was born on, and his
    /// block button on the last tick.
    #[derive(Clone, Copy, Default)]
    struct Way { requested: bool, team: u8, asked_team: bool, born: Option<u32>, block: bool }
    let mut players = vec![Way::default(); classes.len()];
    let mut out: Vec<ComboBytes> = classes.iter().map(|c| ComboBytes { class: (*c).into(), ..ComboBytes::default() }).collect();
    let (mut from, mut until) = (None::<(u32, f64)>, f64::INFINITY);
    for step in 0..40_000u32 {
        if from.is_some_and(|(s, _)| step > s + seconds * 60) {
            until = battle.now;
            break;
        }
        let presses: Vec<(bool, bool)> = players.iter().map(|p| p.born.map_or((false, false), |b| {
            let t = step - b;
            (t % 25 < 2, t % 90 == 45)
        })).collect();
        for (client, (&(_, block), player)) in battle.clients.iter_mut().zip(presses.iter().zip(players.iter_mut())) {
            client.sender.soldier = crate::input_family::SoldierInput { block_pressed: block && !player.block, hold_to_block: true, ..Default::default() };
            player.block = block;
        }
        battle.step(|i, _| {
            let mut command = ClientCommand::default();
            if presses[i].0 {
                command.held |= 1 << ClientHeld::Primary as u8;
            }
            if presses[i].1 {
                command.held |= 1 << ClientHeld::Block as u8;
            }
            (command, ClientLook::default())
        });
        for (i, ((client, panel), way)) in battle.clients.iter_mut().zip(panels.iter_mut()).zip(players.iter_mut()).enumerate() {
            panel.read(&client.receiver);
            client.receiver.observe_mission(&*panel, &client.replay);
            if !client.receiver.own.alive {
                if let Some(view) = client.receiver.mission_view.as_deref() {
                    if let Some((_, t)) = view.local_character { way.team = t; }
                    if !way.requested && view.deploy_ready && client.receiver.complete && client.receiver.corrections > 0 && way.team != 0 {
                        let list = &view.admission.teams[usize::from(way.team - 1)].classes;
                        match list.iter().find(|c| c.contains(classes[i])) {
                            Some(name) => {
                                client.sender.request_spawn(&client.receiver, way.team, id_of(name), 0);
                                way.requested = true;
                            }
                            None if !way.asked_team => {
                                client.sender.request_team(&client.receiver, 3 - way.team);
                                way.asked_team = true;
                            }
                            None => {}
                        }
                    }
                }
            } else if way.born.is_none() {
                way.born = Some(step);
            }
            client.sender.preview(&client.receiver);
            client.replay.frame(&client.receiver, &client.sender);
            if from.is_some() {
                for f in client.receiver.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::SUMMARY) && f.row[r::SCHEMA] == bfe_sim::wire::own_melee::SCHEMA) {
                    if f.length == 0 {
                        out[i].removals += 1;
                    } else {
                        out[i].records += 1;
                        out[i].record_bytes += f.length;
                    }
                }
            }
            client.receiver.publications.clear();
        }
        if from.is_none() && players.iter().all(|p| p.born.is_some()) {
            from = Some((step, battle.now));
        }
    }
    let (_, start) = from.expect("every player was born");
    for (client, row) in battle.clients.iter().zip(out.iter_mut()) {
        row.seconds = (until - start) / 1000.;
        row.own_bytes = client.tape.as_ref().unwrap().iter()
            .filter(|(text, at, bytes)| !*text && (start..until).contains(at) && bytes.starts_with(b"BNO1"))
            .map(|(_, _, bytes)| bytes.len())
            .sum();
    }
    if let Some(path) = tape {
        let table = bfe_sim::wire::revisions::Table::of(bfe_sim::wire::revisions::WRITES).text();
        let mut file = Vec::from(&b"BFET"[..]);
        file.extend((table.len() as u32).to_le_bytes());
        file.extend(table.as_bytes());
        for (text, at, bytes) in battle.clients[0].tape.as_ref().unwrap() {
            file.push(u8::from(*text));
            file.extend(at.to_le_bytes());
            file.extend((bytes.len() as u32).to_le_bytes());
            file.extend(bytes);
        }
        std::fs::write(path, file).unwrap();
    }
    out
}

// Two saber heroes fight on (a fire press every 25 ticks, a block tap every 90): each reads his own combo
// record (kind 38) from his own datagrams, at the cost its encoding has, and a soldier who is no hero reads
// none. BFE_COMBO_TAPE=<file> also keeps the first hero's received stream for an older build's reader.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn two_saber_heroes_read_their_own_combo_records_and_a_trooper_none() {
    use bfe_sim::{gen::WireField, wire::{codec::{world_section_into, Writer}, own_melee::{OwnMelee, SCHEMA}}};
    // What a record and its removal cost in a datagram's summaries, by the codec itself.
    let cost = |current: &[WireField], baseline: &[WireField]| {
        let (mut with, mut without) = (Writer::default(), Writer::default());
        world_section_into(&mut with, current, baseline).unwrap();
        world_section_into(&mut without, &[], &[]).unwrap();
        with.0.len() - without.0.len()
    };
    let mut payload = Vec::new();
    OwnMelee::plain(3, 1000, 200).encode_into(&mut payload);
    let shortest = payload.len();
    let field = WireField { id: 100_001., schema: SCHEMA, generation: 1., payload };
    // A record's field beside its own bytes, and a removal.
    let (record, removal) = (cost(std::slice::from_ref(&field), &[]) - shortest, cost(&[], std::slice::from_ref(&field)));
    let tape = std::env::var_os("BFE_COMBO_TAPE").map(std::path::PathBuf::from);
    let heroes = combo_bytes("swbf2/tat2:gcw:eli", &["obiwan", "darthvader"], 30, tape.as_deref());
    let trooper = combo_bytes("swbf2/tat2:gcw:con", &["rifleman"], 15, None);
    for row in heroes.iter().chain(&trooper) {
        let bytes = row.records as usize * record + row.record_bytes + row.removals as usize * removal;
        println!(
            "COMBOBYTES {} | {:.1} s | {} records ({:.1} bytes each on average), {} removals | {} B, {:.0} B/s | own datagrams {:.0} B/s ({:.2}%)",
            row.class, row.seconds, row.records, row.record_bytes as f64 / f64::from(row.records.max(1)), row.removals, bytes,
            bytes as f64 / row.seconds, row.own_bytes as f64 / row.seconds, 100. * bytes as f64 / row.own_bytes.max(1) as f64
        );
    }
    println!("COMBOBYTES a record's field {record} bytes beside its own, a removal {removal}");
    for row in &heroes {
        assert!(row.records > 0, "{} read his combo records: {row:?}", row.class);
        // Never more than one record a tick: a state that runs costs nothing.
        assert!(f64::from(row.records) < row.seconds * 60. / 2., "{row:?}");
    }
    assert_eq!((trooper[0].records, trooper[0].removals), (0, 0), "no hero, no record");
}

// A stream a server of this build sent a saber hero (kept by the test above, in BFE_COMBO_TAPE when that names one,
// else kept afresh), read again by a receiver with the plan this build makes of the server's table and with the
// plan of a client that does not know kind 38 (it skips the record): every message read, every own datagram's
// correction taken, no fault, and the records read only by the client that knows them.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_kept_hero_stream_reads_without_fault_with_and_without_kind_38() {
    use bfe_sim::wire::revisions::{self, Supports, Table, OWN_MELEE, SUPPORTS};
    let prepared = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(|p| p.parent()).expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content").to_path_buf();
    let path = std::env::var_os("BFE_COMBO_TAPE").map(std::path::PathBuf::from).unwrap_or_else(|| {
        let path = std::env::temp_dir().join(format!("bfe-combo-tape-{}", std::process::id()));
        combo_bytes("swbf2/tat2:gcw:eli", &["obiwan", "darthvader"], 10, Some(&path));
        path
    });
    let file = std::fs::read(&path).unwrap();
    assert_eq!(&file[..4], b"BFET");
    let n = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
    let table = Table::read(std::str::from_utf8(&file[8..8 + n]).unwrap()).unwrap();
    let kit = LightKit::load(&root, "swbf2/tat2:gcw:eli", "off");
    for older in [false, true] {
        let supports: Vec<revisions::Support> = SUPPORTS.iter().copied().filter(|s| !older || s.kind != OWN_MELEE).collect();
        let plan = revisions::plan(&table, &Supports::of(&supports)).unwrap();
        let mut receiver = Box::new(Receiver::with_bounds(kit.descriptor.clone(), kit.bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = GameFamily::Swbf2;
        receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), kit.classes.clone())));
        receiver.swbf2_plan = Some(plan.clone());
        let (mut at, mut messages, mut own, mut combos) = (8 + n, 0, 0, 0);
        while at < file.len() {
            let text = file[at] != 0;
            let when = f64::from_le_bytes(file[at + 1..at + 9].try_into().unwrap());
            let len = u32::from_le_bytes(file[at + 9..at + 13].try_into().unwrap()) as usize;
            let bytes = &file[at + 13..at + 13 + len];
            receiver.message(text, bytes, when);
            assert_eq!(receiver.error(), None, "message {messages}");
            own += usize::from(!text && bytes.starts_with(b"BNO1"));
            combos += receiver.publications.iter().filter(|f| f.row[r::SCHEMA] == bfe_sim::wire::own_melee::SCHEMA).count();
            receiver.publications.clear();
            messages += 1;
            at += 13 + len;
        }
        println!("COMBOTAPE kind 38 {:?} | {messages} messages, {own} own datagrams, {} corrections, own tick {}, records read {combos}",
            plan.of(OWN_MELEE), receiver.corrections, receiver.own.tick);
        assert_eq!(usize::try_from(receiver.corrections).unwrap(), own, "every own datagram's correction taken");
        assert_eq!(combos > 0, !older, "records read only by a client that knows the kind");
    }
}

// A player on a rough way deploys when he chooses to, falls, chooses again once
// his own wait is over, and deploys with the wave his view has counted down to
// since he fell. His body is predicted in both lives: what still comes in of
// the life before never moves the one after it.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED with a prepared 2005 Conquest mission"]
fn specialist_deployment_uses_the_server_rule_for_current_and_older_clients() {
    use bfe_sim::wire::revisions::{SPECIALISTS, SUPPORTS};
    let folder = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let root = folder.parent().unwrap().parent().unwrap();
    let entry = "swbf2/tat2:gcw:con";
    let mut battle = SteppedBattle::start(root, entry, "classic");
    let ids = battle.host.registry_message()["registry"]["classes"].as_array().unwrap().clone();
    let id_of = |name: &str| serde_json::from_value::<u16>(ids.iter().find(|row| row[1].as_str() == Some(name)).unwrap()[0].clone()).unwrap() as usize;
    battle.join(root, entry, "classic", "new", false, true, 0., false);
    let older: Vec<_> = SUPPORTS.iter().copied().filter(|s| s.kind != SPECIALISTS).collect();
    battle.join_with_support(root, entry, "classic", "old", false, true, 0., false, &older);
    // The spawn screen owns these two picks. The normal automatic starting-class input stays off.
    for player in &mut battle.clients { player.sender.auto_spawn = false; }
    let mut panels = [Plain::default(), Plain::default()];
    let mut requested = [None; 2];
    let mut fallback = [false; 2];
    let mut living = [false; 2];
    let mut bot_specialist = false;
    for _ in 0..2200 {
        battle.step(|_, _| (ClientCommand::default(), ClientLook::default()));
        for (index, player) in battle.clients.iter_mut().enumerate() {
            let (receiver, sender) = (&mut player.receiver, &mut player.sender);
            panels[index].read(receiver);
            receiver.observe_mission(&panels[index], &player.replay);
            receiver.publications.clear();
            let Some(view) = receiver.mission_view.as_deref() else { continue };
            let Some((place, team)) = view.local_character else { continue };
            let side = usize::from(team - 1);
            if index == 0 {
                let Some(row) = view.specialists[side][4] else { continue };
                assert_eq!((row.points, row.maximum), (8, Some(4)));
                assert_eq!(view.specialists[side][5].unwrap().points, 12);
                bot_specialist |= view.specialists.iter().flatten().flatten().any(|row| row.alive > 0);
            } else {
                assert!(view.specialists.iter().flatten().all(Option::is_none));
            }
            let classes = &view.admission.teams[side].classes;
            if let Some(sent) = requested[index] {
                if !fallback[index] {
                    assert!(!receiver.own.alive && !view.deploying,
                        "client {index}, tick {}, requested at {sent}, alive {}, queued {}, class {}",
                        view.tick, receiver.own.alive, view.deploying, receiver.own.class);
                    if view.tick.saturating_sub(sent) >= 90 {
                        sender.request_spawn(receiver, team, id_of(&classes[0]), 0);
                        fallback[index] = true;
                    }
                } else if receiver.own.alive {
                    assert_eq!(receiver.own.class, id_of(&classes[0]));
                    living[index] = true;
                }
            } else if view.deploy_ready && receiver.complete && receiver.corrections > 0 {
                assert_eq!(view.personal.iter().find(|(slot, _)| *slot == place).map_or(0, |row| row.1), 0);
                sender.request_spawn(receiver, team, id_of(&classes[4]), 0);
                requested[index] = Some(view.tick);
            }
        }
        if living == [true, true] && bot_specialist { break; }
    }
    assert_eq!(living, [true, true], "both players can still deploy the starting class");
    assert!(bot_specialist, "the server lets a bot take an available specialist place");
}

/// A network player chooses the walker's published pad, first on joining,
/// then on Hoth again at the other AT-AT after a death and respawn wave.
fn online_walker_deployment(entry: &str, walker: &str, count: usize) {
    let folder = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let root = folder.parent().unwrap().parent().unwrap();
    let mut battle = SteppedBattle::start(root, entry, "off");
    battle.join(root, entry, "off", "one", false, true, 40., false);
    battle.clients[0].sender.auto_spawn = false;
    let posts = battle.host.defs.registry.posts.clone();
    let classes = battle.host.defs.registry.classes.clone();
    let class_id = |name: &str| classes.iter().position(|n| n.eq_ignore_ascii_case(name)).unwrap() + 1;
    let hull_class = class_id(walker);
    let mut panel = Plain::default();
    let mut picked: Option<(usize, f64, f64)> = None;
    let mut deployed = 0;
    for _ in 0..1800 {
        battle.step(|_, _| (ClientCommand::default(), ClientLook::default()));
        let SteppedClient { receiver, sender, replay, .. } = &mut battle.clients[0];
        panel.read(receiver);
        receiver.observe_mission(&panel, replay);
        receiver.publications.clear();
        let Some(view) = receiver.mission_view.as_deref() else { continue };
        if receiver.own.alive {
            let Some((id, x, z)) = picked.take() else { continue };
            let me = receiver.own.position;
            let distance = (me[0] - x).hypot(me[2] - z);
            assert_eq!(receiver.own.team, 1);
            assert!(receiver.own.mount.is_none());
            assert!((6.0..=10.0).contains(&distance), "{entry} post {id} spawned {distance} m from {walker}");
            deployed += 1;
            if deployed == count { return; }
            sender.request_suicide(receiver);
            continue;
        }
        if picked.is_some() || !view.deploy_ready || !receiver.complete || receiver.corrections == 0 { continue; }
        let Some(listed) = panel.0.listed_posts(1) else { continue };
        let mut hulls = receiver.active().filter(|row| {
            row[r::KIND] == f64::from(k::VEHICLE) && row[r::CLASS_ID] as usize == hull_class
                && row[r::TEAM] == 1. && row[r::HEALTH] > 0. && row[r::STATE] != 6.
        }).collect::<Vec<_>>();
        if hulls.len() != count { continue; }
        hulls.sort_by_key(|row| row[r::SLOT] as usize);
        let row = hulls[deployed];
        let pad = format!("transport-{}", row[r::SLOT] as usize);
        let id = posts.iter().position(|name| *name == pad).unwrap() + 1;
        if !listed.contains(&(id as u16)) { continue; }
        let soldier = &view.admission.teams[0].classes[0];
        picked = Some((id, row[r::POSITION], row[r::POSITION + 2]));
        sender.request_spawn(receiver, 1, class_id(soldier), id);
    }
    panic!("{entry} deployed at {deployed}/{count} walkers, pending {picked:?}, summary {:?}", panel.0);
}

#[test]
#[ignore = "requires prepared 2005 Hoth content in BFE_SWBF2_PREPARED"]
fn online_walker_deployment_hot1() {
    online_walker_deployment("swbf2/hot1:gcw:con", "imp_walk_atat", 2);
}

#[test]
#[ignore = "requires prepared 2005 Geonosis content in BFE_SWBF2_PREPARED"]
fn online_walker_deployment_geo1() {
    online_walker_deployment("swbf2/geo1:cw:con", "rep_walk_atte", 1);
}

#[test]
fn a_player_redeploys_with_the_wave_his_view_shows() {
    let dir = std::env::temp_dir().join(format!("bfe-client-redeploys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    let content = GameFamily::Swbf2.content_dir(&root);
    common::invented_mission(&content, &["cw"]);
    common::replace_mission_script(&content, "cw", include_bytes!("../../../../../../tests/fixtures/mission-scripts/vigil.luac"));
    let mut battle = SteppedBattle::start(&root, "swbf2/yard:cw:eli", "off");
    battle.join(&root, "swbf2/yard:cw:eli", "off", "one", false, true, 40., true);
    let mut panel = Plain::default();
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stage { Arriving, Deploying, Living(u32), Falling, Down { fell: f64, due: u32 }, Chosen { due: u32 }, Back(u32) }
    let mut stage = Stage::Arriving;
    let mut predicted = 0;
    // From the wave that brings him back: the metres his prediction was corrected and the commands taken late.
    let mut back_from = None;
    for _ in 0..3600u32 {
        if matches!(stage, Stage::Back(60)) { break; }
        battle.step(|_, _| (ClientCommand { held: 1 << ClientHeld::Forward as u8, ..Default::default() }, ClientLook::default()));
        let player = &mut battle.clients[0];
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        let SteppedClient { receiver, sender, replay, .. } = player;
        let Some(view) = receiver.mission_view.as_deref() else { continue };
        let facts = (view.deploy_ready, view.deploying, view.wave);
        let alive = receiver.own.alive;
        predicted += u32::from(replay.body.is_some());
        stage = match stage {
            Stage::Arriving if view.deploy_ready && !alive => {
                // Nothing holds his place back but the battle's opening slot.
                assert!(!view.deploying && view.wave.is_none_or(|due| due <= 36), "{facts:?}");
                sender.request_spawn(receiver, receiver.own.team, receiver.own.class, 0);
                Stage::Deploying
            }
            Stage::Deploying if alive => Stage::Living(0),
            Stage::Living(40) => { sender.request_suicide(receiver); Stage::Falling }
            Stage::Living(ticks) => Stage::Living(ticks + 1),
            Stage::Falling if !alive => match view.wave {
                Some(due) => { assert!(!view.deploy_ready && !view.deploying, "{facts:?}"); Stage::Down { fell: receiver.own.tick, due } }
                None => stage,
            },
            Stage::Down { fell, due } if view.deploy_ready => {
                assert_eq!(facts, (true, false, Some(due)));
                assert!((215. ..290.).contains(&(receiver.own.tick - fell)), "{} ticks down", receiver.own.tick - fell);
                sender.request_spawn(receiver, receiver.own.team, receiver.own.class, 0);
                Stage::Chosen { due }
            }
            Stage::Down { due, .. } => { assert_eq!(facts, (false, false, Some(due))); stage }
            Stage::Chosen { due } if alive => {
                let late = receiver.own.tick - due as f64;
                assert!((0. ..20.).contains(&late), "{late} ticks after his wave");
                predicted = 0;
                back_from = Some((replay.correction_metres, sender.late));
                Stage::Back(0)
            }
            Stage::Chosen { due } => {
                if view.deploying { assert_eq!(facts, (true, true, Some(due)), "at {}", view.tick); }
                stage
            }
            Stage::Back(ticks) => {
                assert!(alive);
                if ticks > 30 { assert_eq!(facts, (false, false, None)); }
                Stage::Back(ticks + 1)
            }
            _ => stage,
        };
    }
    assert_eq!(stage, Stage::Back(60), "{stage:?}");
    assert!(predicted >= 50, "predicted on {predicted} of 60 ticks of his second life");
    assert_eq!(battle.clients[0].replay.snaps, 0);
    // Moving the moment the wave brings him in, he is neither pulled back nor are his commands taken late: the
    // server takes his new life's commands from the tick it spawns him.
    let (metres, late) = back_from.expect("he came back with a wave");
    let player = &battle.clients[0];
    assert!(player.replay.correction_metres - metres < 0.05, "pulled back {:.2} m after the wave", player.replay.correction_metres - metres);
    assert_eq!(player.sender.late - late, 0, "commands taken late after the wave");
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
}

// How long a joined player waits for a body on a real 2005 battle (BFE_PLAYED_WAIT, default Mos Eisley Conquest),
// measured in server ticks on the stepped server: a battle's opening spawn, then BFE_PLAYED_WAIT_LIVES (20)
// deaths, each followed at once by the same choice as soon as his screen may take one. Per life: the ticks from the
// death to his screen opening, from his choice to his body, and the due tick his view showed when he chose.
// (The Classic bots of bfe-sim-38 end this battle after about 29 lives of the probe, so 30 no longer fit in it.)
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_joined_players_spawn_waits_are_measured() {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let entry = std::env::var("BFE_PLAYED_WAIT").unwrap_or("swbf2/tat2:gcw:con".into());
    let lives: usize = std::env::var("BFE_PLAYED_WAIT_LIVES").ok().and_then(|n| n.parse().ok()).unwrap_or(20);
    let mut battle = SteppedBattle::start(&root, &entry, "classic");
    battle.join(&root, &entry, "classic", "one", false, true, 40., false);
    let mut panel = Plain::default();
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stage { Arriving, Chosen { opened: u32, chose: u32, due: Option<u32> }, Living(u32), Falling, Down { fell: u32 } }
    let mut stage = Stage::Arriving;
    let (mut rows, mut opened_at) = (Vec::new(), None);
    for _ in 0..(lives as u32 + 2) * 60 * 120 {
        if rows.len() > lives { break; }
        battle.step(|_, _| (ClientCommand::default(), ClientLook::default()));
        let player = &mut battle.clients[0];
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        player.receiver.publications.clear();
        let SteppedClient { receiver, sender, .. } = player;
        let Some(view) = receiver.mission_view.as_deref() else { continue };
        let (tick, alive) = (view.tick, receiver.own.alive);
        let ready = view.deploy_ready && !alive && receiver.complete && receiver.corrections > 0;
        stage = match stage {
            Stage::Arriving | Stage::Down { .. } if ready => {
                let opened = match stage { Stage::Down { fell } => { opened_at = Some(tick - fell); tick } _ => tick };
                sender.request_spawn(receiver, receiver.own.team, receiver.own.class, 0);
                Stage::Chosen { opened, chose: tick, due: None }
            }
            Stage::Chosen { opened, chose, due } if alive => {
                let first = rows.is_empty();
                eprintln!("SPAWN WAIT | {} | {} | open after death {} | chose->alive {} ticks | due {:?}",
                    rows.len(), if first { "first" } else { "respawn" }, opened_at.map_or(-1, |t| t as i32), tick - chose,
                    due.map(|d| d as i32 - chose as i32));
                rows.push((first, opened_at.take(), tick - chose, tick - opened));
                Stage::Living(0)
            }
            Stage::Chosen { opened, chose, due: None } => Stage::Chosen { opened, chose, due: view.wave.filter(|_| view.deploying) },
            // Lives of different lengths, so the deaths fall at every point of the battle's wave.
            Stage::Living(ticks) if ticks >= 40 + (rows.len() as u32 * 337) % 900 => { sender.request_suicide(receiver); Stage::Falling }
            Stage::Living(ticks) => Stage::Living(ticks + 1),
            Stage::Falling if !alive => Stage::Down { fell: tick },
            other => other,
        };
    }
    let waits: Vec<f64> = rows.iter().skip(1).map(|r| f64::from(r.2) / 60.).collect();
    let mut sorted = waits.clone();
    sorted.sort_by(f64::total_cmp);
    let mean = sorted.iter().sum::<f64>() / sorted.len().max(1) as f64;
    eprintln!("SPAWN WAIT SUMMARY | {entry} | first chose->alive {:.2} s | respawns {} | open after death {:?} s | chose->alive min {:.2} median {:.2} mean {:.2} max {:.2} s",
        rows.first().map_or(-1., |r| f64::from(r.2) / 60.), waits.len(),
        rows.iter().skip(1).filter_map(|r| r.1).map(|t| f64::from(t) / 60.).fold((f64::MAX, 0f64), |(a, b), t| (a.min(t), b.max(t))),
        sorted.first().copied().unwrap_or(-1.), sorted.get(sorted.len() / 2).copied().unwrap_or(-1.), mean, sorted.last().copied().unwrap_or(-1.));
    assert!(rows.len() > lives, "{} spawns measured of {}", rows.len(), lives + 1);
    drop(battle);
}

// The class room a client sees is the battle's: a human may take any class
// his team lists, whatever its bots hold (the 2005 game limits him only in a
// class with points to unlock, and no prepared class has any), so with bots
// filling both teams' classes every listed class stays open to him on either
// team, alive or down (`Observation::class_room`).
#[test]
fn online_player_sees_every_listed_class_open_on_both_teams() {
    let dir = std::env::temp_dir().join(format!("bfe-client-classroom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    // belfry.lua sets unit count 4 and max_units 4 for rep_winder (team 1) and
    // cis_winder (team 2); classic bots fill them.
    let mut battle = SteppedBattle::start(&root, "swbf2/yard:cw:eli", "classic");
    battle.join(&root, "swbf2/yard:cw:eli", "classic", "one", true, true, 0., false);
    let mut panel = Plain::default();
    let (mut seen_alive, mut seen_down) = (0u32, 0u32);
    // At least 12 s of simulated ticks (720 ticks at 60 Hz), up to 60 s.
    for tick in 0..3600u32 {
        if tick >= 720 && seen_alive > 0 && seen_down > 0 {
            break;
        }
        battle.step(|_, _| (ClientCommand::default(), ClientLook::default()));
        let player = &mut battle.clients[0];
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        player.receiver.publications.clear();
        let SteppedClient { receiver, sender, .. } = player;
        let Some(view) = receiver.mission_view.as_deref() else { continue };
        let own_team = if receiver.own.team != 0 { receiver.own.team } else { panel.0.team };
        if own_team != 1 && own_team != 2 {
            continue;
        }
        let rooms = [view.class_has_room(1, "rep_winder"), view.class_has_room(2, "cis_winder")];
        if rooms.contains(&None) {
            continue;
        }
        assert_eq!(rooms, [Some(true); 2], "a listed class closed to a human");
        if receiver.own.alive {
            seen_alive += 1;
            if seen_alive >= 40 && seen_down == 0 {
                sender.request_suicide(receiver);
            }
        } else {
            seen_down += 1;
        }
    }
    assert!(seen_alive > 0 && seen_down > 0, "alive {seen_alive} down {seen_down}");
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
}

// A 2005 walker online: on a dedicated server with 100 ms RTT one player
// walks to the nearest hull (Utapau's AT-RT pads stand by the Republic's
// first post), boards it and drives it with the keys, turning stopped and
// walking, while a second player watches. The driver's own prediction tracks
// the server's hull without a snap, the watcher is shown the hull where the
// server has it, and both see it turn at the walker class's turn speeds.
// `BFE_WALKER_MISSION` names another battle. One `WALKER {json}` line.
// Hoth's one-flag mission destroys its shields at its start (`echoback2` and
// five more). A joined client's own collision must not keep a building the
// server destroyed: its prediction would stop where the server's soldier runs
// on, and pull him back. `BFE_BUILDINGS_MISSION` names another battle. One
// `BUILDINGS {json}` line: what the server destroyed, and how many of those still
// stand in the client's collision.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_joined_client_collides_only_with_buildings_the_server_has_standing() {
    use std::collections::BTreeMap;
    let prepared = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(|p| p.parent()).expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content").to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-buildings-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let identity = ServerIdentity::load(&dir).unwrap();
    let mission = std::env::var("BFE_BUILDINGS_MISSION").unwrap_or_else(|_| "swbf2/hot1:gcw:1flag".into());
    let config = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec![mission.clone()],
        ai: "off".into(),
        game_port: Some(0),
        discovery: false,
        gate: bfe_test_gate::OPEN,
        auto_spawn: true,
        auto_assign_teams: true,
        ..Default::default()
    };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut player = Player::join(&server, &root, &dir.join("player.key"), Duration::from_millis(50));
    // Each building's state as the server's summaries say it (`200000` plus its number).
    let mut states: BTreeMap<usize, String> = BTreeMap::new();
    let (start, mut ticks) = (Instant::now(), 0u32);
    while ticks < 600 {
        assert!(start.elapsed() < Duration::from_secs(90), "the player plays 600 ticks: {ticks}");
        if !player.turn(|_| (ClientCommand::default(), ClientLook::default())) { continue; }
        for field in player.receiver.publications.iter() {
            if field.row[r::KIND] != f64::from(k::SUMMARY) || field.row[r::SCHEMA] != 7. { continue; }
            let Ok(serde_json::Value::Array(row)) = serde_json::from_slice::<serde_json::Value>(&field.bytes[..field.length]) else { continue };
            if let (Some(index), Some(state)) = (row.first().and_then(serde_json::Value::as_f64), row.get(1).and_then(serde_json::Value::as_str)) {
                if field.row[r::ID] == 200_000. + index && (0.0..65536.0).contains(&index) { states.insert(index as usize, state.to_string()); }
            }
        }
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        if player.receiver.own.alive { ticks += 1; }
    }
    let destroyed: Vec<usize> = states.iter().filter(|(_, s)| *s == "destroyed").map(|(i, _)| *i).collect();
    let collision = player.replay.collision.borrow();
    let standing: Vec<usize> = destroyed.iter().copied()
        .filter(|&i| player.replay.props().built_body(i).is_some_and(|body| collision.body_enabled(body))).collect();
    println!("BUILDINGS {{\"mission\":\"{mission}\",\"summaries\":{},\"destroyed\":{destroyed:?},\"stillStandingForTheClient\":{standing:?}}}", states.len());
    assert!(!destroyed.is_empty(), "the mission destroys buildings at its start");
    assert!(standing.is_empty(), "the client's collision keeps buildings the server destroyed: {standing:?}");
    drop(collision);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn an_online_walker_driver_is_predicted_and_a_watcher_sees_it_turn() {
    use std::collections::BTreeMap;
    let prepared = std::path::PathBuf::from(std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(|p| p.parent()).expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content").to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-walker-pred-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let identity = ServerIdentity::load(&dir).unwrap();
    let mission = std::env::var("BFE_WALKER_MISSION").unwrap_or_else(|_| "swbf2/uta1:cw:con".into());
    let config = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec![mission.clone()],
        ai: "off".into(),
        game_port: Some(0),
        discovery: false,
        gate: bfe_test_gate::OPEN,
        auto_spawn: true,
        auto_assign_teams: true,
        ..Default::default()
    };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut driver = Player::join(&server, &root, &dir.join("driver.key"), Duration::from_millis(50));
    let mut watcher = Player::join(&server, &root, &dir.join("watcher.key"), Duration::from_millis(50));
    // The teams are the server's to give: whoever deploys nearer a hull drives, the other watches.
    let nearest_hull = |rx: &Receiver| {
        let me = rx.own.position;
        rx.active().filter(|row| row[r::KIND] == f64::from(k::VEHICLE)).map(|row| (row[r::POSITION] - me[0]).hypot(row[r::POSITION + 2] - me[2])).fold(f64::INFINITY, f64::min)
    };
    let deployed = Instant::now();
    while !(driver.receiver.own.alive && watcher.receiver.own.alive) {
        assert!(deployed.elapsed() < Duration::from_secs(30), "both players deploy");
        driver.turn(|_| (ClientCommand::default(), ClientLook::default()));
        watcher.turn(|_| (ClientCommand::default(), ClientLook::default()));
    }
    for _ in 0..30 {
        driver.turn(|_| (ClientCommand::default(), ClientLook::default()));
        watcher.turn(|_| (ClientCommand::default(), ClientLook::default()));
    }
    if nearest_hull(&watcher.receiver) < nearest_hull(&driver.receiver) { std::mem::swap(&mut driver, &mut watcher); }
    let press = |a: ClientAction| 1u32 << a as u8;
    let hold = |h: ClientHeld| 1u32 << h as u8;
    let turn = |mut a: f64| {
        while a > std::f64::consts::PI { a -= std::f64::consts::TAU; }
        while a < -std::f64::consts::PI { a += std::f64::consts::TAU; }
        a
    };
    // The drive after boarding: the keys, the tick they are let go, and how far left of the view the walker
    // then faces, in degrees. It turns to walk where they point, at most its class's 87 degrees off the view.
    let (w, a, d) = (hold(ClientHeld::Forward), hold(ClientHeld::Left), hold(ClientHeld::Right));
    let legs = [(0, 60, 0.), (w, 240, 0.), (w | d, 420, -45.), (d, 600, -87.), (w | a, 840, 45.), (w, 1020, 0.), (0, 1080, 0.)];
    let script = |t: u32| legs.iter().find(|leg| t < leg.1).map_or(0, |leg| leg.0);
    let mut predicted: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
    let mut errors: Vec<f64> = Vec::new();
    let mut watched: Vec<(f64, [f64; 3], f64)> = Vec::new();
    // Off the driver's view, by the tick of his drive.
    let mut faced: Vec<(u32, f64)> = Vec::new();
    let mut shown_apart: Vec<f64> = Vec::new();
    let (mut walk, mut stood, mut detour, mut side, mut boarded_at) = (0u32, [0.; 3], 0u32, 1.0_f64, None::<u32>);
    let (mut drive, mut ticks) = (0u32, 0u32);
    let mut heading = String::new();
    let trace = std::env::var_os("BFE_WALKER_TRACE").is_some();
    let start = Instant::now();
    while drive < 1080 {
        assert!(start.elapsed() < Duration::from_secs(120), "timed out: walked {walk} ticks, boarded {boarded_at:?}, drove {drive}; {heading}");
        let sent = driver.turn(|rx| {
            let mut cmd = ClientCommand::default();
            let mut look = ClientLook::default();
            if rx.own.mount.is_some() {
                cmd.held = script(drive);
            } else if rx.own.alive {
                walk += 1;
                let me = rx.own.position;
                let apart = |row: &[f64; r::STRIDE]| (row[r::POSITION] - me[0]).hypot(row[r::POSITION + 2] - me[2]);
                if let Some(row) = rx.active().filter(|row| row[r::KIND] == f64::from(k::VEHICLE)).min_by(|a, b| apart(a).total_cmp(&apart(b))) {
                    let (dx, dz) = (row[r::POSITION] - me[0], row[r::POSITION + 2] - me[2]);
                    let distance = dx.hypot(dz);
                    heading = format!("team {} at {me:.1?} to hull {} class {} team {} at {:.1?}, {distance:.1} m", rx.own.team, row[r::ID], row[r::CLASS_ID], row[r::TEAM], [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]]);
                    if trace && walk % 300 == 0 { eprintln!("WALKER walking {walk}: {heading}"); }
                    if walk % 60 == 59 {
                        if detour == 0 && distance > 7. && (me[0] - stood[0]).hypot(me[2] - stood[2]) < 0.5 { (side, detour) = (-side, 90); }
                        stood = me;
                    }
                    let off = if detour > 0 { side * std::f64::consts::FRAC_PI_2 } else { 0. };
                    detour = detour.saturating_sub(1);
                    let wanted = turn(dx.atan2(dz) + off - rx.own.yaw);
                    look.x = (-wanted * 80.0).clamp(-40.0, 40.0);
                    if (distance > 3. || off != 0.) && wanted.abs() < 0.8 { cmd.held |= hold(ClientHeld::Forward); }
                    if distance < 7. && walk % 30 == 1 { cmd.actions |= press(ClientAction::Use); }
                }
            }
            (cmd, look)
        });
        watcher.turn(|_| (ClientCommand::default(), ClientLook::default()));
        if !sent { continue; }
        ticks += 1;
        driver.sender.preview(&driver.receiver);
        driver.replay.frame(&driver.receiver, &driver.sender);
        driver.receiver.publications.clear();
        watcher.receiver.publications.clear();
        if driver.receiver.own.mount.is_none() { continue; }
        boarded_at.get_or_insert(ticks);
        drive += 1;
        let fleet = &driver.replay.fleet;
        if let Some(state) = fleet.state.as_ref() {
            predicted.insert(fleet.prediction_tick as u32, state.position);
            while predicted.len() > 512 { predicted.pop_first(); }
        }
        let (id, generation) = (driver.receiver.own.vehicle, driver.receiver.own.vehicle_generation);
        let row_of = |receiver: &Receiver| receiver.active().find(|row| row[r::KIND] == f64::from(k::VEHICLE) && row[r::ID] == id && row[r::GENERATION] == generation).copied();
        if let Some(row) = row_of(&watcher.receiver) {
            let at = [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]];
            if let Some(p) = predicted.get(&(row[r::TICK] as u32)) {
                let d = [p[0] - at[0], p[1] - at[1], p[2] - at[2]];
                errors.push((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt());
            }
            // A hull row's heading is its quaternion's: where it turns the forward axis.
            let [x, y, z, w] = [row[r::QUATERNION], row[r::QUATERNION + 1], row[r::QUATERNION + 2], row[r::QUATERNION + 3]];
            let yaw = (2. * (x * z + w * y)).atan2(1. - 2. * (x * x + y * y));
            if watched.last().is_none_or(|v| v.0 != row[r::TICK]) { watched.push((row[r::TICK], at, yaw)); }
            faced.push((drive, turn(yaw - driver.receiver.own.yaw).to_degrees()));
            if let Some(own) = row_of(&driver.receiver).filter(|own| own[r::TICK] == row[r::TICK]) {
                shown_apart.push((own[r::POSITION] - at[0]).hypot(own[r::POSITION + 2] - at[2]));
            }
        }
    }
    let walked = watched.windows(2).map(|w| (w[1].1[0] - w[0].1[0]).hypot(w[1].1[2] - w[0].1[2])).sum::<f64>();
    errors.sort_by(f64::total_cmp);
    let median = errors.get(errors.len() / 2).copied().unwrap_or(f64::NAN);
    let worst = errors.last().copied().unwrap_or(f64::NAN);
    let apart = shown_apart.iter().copied().fold(0.0_f64, f64::max);
    let fleet = &driver.replay.fleet;
    // What the watcher saw over the last half second of each leg: the least and the most.
    let settled = legs.map(|(_, end, wanted)| {
        let span = faced.iter().filter(|f| (end - 30..end).contains(&f.0)).map(|f| f.1);
        (wanted, span.clone().fold(f64::INFINITY, f64::min), span.fold(f64::NEG_INFINITY, f64::max))
    });
    println!("WALKER {{\"mission\":\"{mission}\",\"boardedAfter\":{},\"samples\":{},\"medianError\":{median:.4},\"worstError\":{worst:.4},\"snaps\":{},\"correctionMetres\":{:.3},\"watched\":{},\"metres\":{walked:.1},\"driverWatcherApart\":{apart:.4},\"facedWantedLeastMost\":\"{settled:.2?}\",\"late\":{},\"dropped\":{}}}",
        boarded_at.unwrap_or(0), errors.len(), fleet.snaps, fleet.correction_metres, watched.len(), driver.sender.late, driver.receiver.server_dropped);
    assert!(errors.len() >= 300, "too few compared ticks: {}", errors.len());
    assert!(walked > 15., "the walker walked: {walked:.1} m");
    assert_eq!(fleet.snaps, 0, "no snap of the driver's walker");
    assert!(median < 0.05, "median prediction error {median:.4} m");
    assert!(apart < 1e-6, "driver and watcher are shown the same hull rows: {apart}");
    // Until the first key it keeps the heading it was boarded at.
    for (wanted, least, most) in settled.into_iter().skip(1) {
        assert!((least - wanted).abs() < 1. && (most - wanted).abs() < 1., "it turns to {wanted} degrees off the view and stays: {least:.2} to {most:.2}");
    }
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// A real Space pilot on a dedicated server with 100 ms RTT boards a parked
// craft, takes off, and maneuvers through continuous stick and boost inputs
// while client-side tick-scheduled prediction tracks the server's pose with
// sub-5 cm median error and zero snaps.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn space_pilot_prediction_matches_real_server_at_latency() {
    use bfe_sim::space::flight::SpaceFlightState;
    use bfe_sim::wire::space::OwnSpaceBody;
    use std::collections::BTreeMap;

    let prepared = std::path::PathBuf::from(
        std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"),
    );
    let root = prepared
        .parent()
        .and_then(|p| p.parent())
        .expect("BFE_SWBF2_PREPARED should be <root>/swbf2/.content")
        .to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-space-pred-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        // BFE_SPACE_PAIR_MISSION runs it on another Space mission (default Space Mygeeto).
        rotation: vec![std::env::var("BFE_SPACE_PAIR_MISSION").unwrap_or_else(|_| "swbf2/spa6:cw:ass".into())],
        ai: "off".into(),
        game_port: Some(0),
        discovery: false,
        gate: bfe_test_gate::OPEN,
        auto_spawn: true,
        auto_assign_teams: true,
        ..Default::default()
    };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut player = Player::join(&server, &root, &dir.join("pilot.key"), Duration::from_millis(50));

    let press = |a: ClientAction| 1u32 << a as u8;
    let hold = |h: ClientHeld| 1u32 << h as u8;
    let fpress = |a: bfe_sim::gen::ClientFlightAction| 1u32 << a as u8;
    let fhold = |h: bfe_sim::gen::ClientFlightHeld| 1u32 << h as u8;
    let mut predicted_by_tick: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
    let mut pure_fly_errors: Vec<f64> = Vec::new();
    let mut last_own_rev = 0u32;
    let mut fly_ticks = 0u32;
    let mut walk_ticks = 0u32;
    let start = Instant::now();

    while fly_ticks < 240 {
        assert!(
            start.elapsed() < Duration::from_secs(45),
            "timed out before completing flight (fly_ticks={fly_ticks}, mounted={}, alive={})",
            player.receiver.space_mounted(),
            player.receiver.own.alive
        );
        let sent = player.turn_flight(|r| {
            let mut cmd = ClientCommand::default();
            let mut look = ClientLook::default();
            let mut fl = ClientFlightCommand { scale: 1.0, ..Default::default() };
            if let Some(OwnSpaceBody::Pilot(own)) = r.space_online.as_deref().and_then(|s| s.own_body.as_ref()) {
                match own.state {
                    0 => {
                        if walk_ticks % 10 == 0 {
                            fl.actions |= fpress(bfe_sim::gen::ClientFlightAction::Takeoff);
                        }
                        walk_ticks += 1;
                    }
                    1 => {
                        fl.held |= fhold(bfe_sim::gen::ClientFlightHeld::Throttle);
                    }
                    _ => {
                        fl.held |= fhold(bfe_sim::gen::ClientFlightHeld::Throttle);
                        // Clear the hangar mouth straight ahead, then climb gently into open space.
                        if fly_ticks >= 70 {
                            let t = f64::from(fly_ticks - 70) / 60.0;
                            if ((fly_ticks - 70) % 90) < 30 {
                                fl.held |= fhold(bfe_sim::gen::ClientFlightHeld::Boost);
                            }
                            fl.pad_axes = [
                                0.45 * (t * 1.4).sin(),
                                -0.35 + 0.15 * (t * 0.9).sin(),
                                0.25 * (t * 0.8).cos(),
                                0.0,
                            ];
                            look.x = 3.0 * (t * 1.1).cos();
                        }
                    }
                }
            } else if r.own.alive {
                walk_ticks += 1;
                let my_pos = r.own.position;
                let my_yaw = r.own.yaw;
                let target = r
                    .space
                    .as_ref()
                    .and_then(|h| h.latest())
                    .and_then(|frame| {
                        frame
                            .hulls
                            .iter()
                            .filter(|h| h.team == r.own.team && h.state == SpaceFlightState::Landed)
                            .min_by(|a, b| {
                                let da = (a.current.position[0] - my_pos[0]).hypot(a.current.position[2] - my_pos[2]);
                                let db = (b.current.position[0] - my_pos[0]).hypot(b.current.position[2] - my_pos[2]);
                                da.total_cmp(&db)
                            })
                            .map(|h| h.current.position)
                    });
                if let Some(tp) = target {
                    let dx = tp[0] - my_pos[0];
                    let dz = tp[2] - my_pos[2];
                    let dist = dx.hypot(dz);
                    let want_yaw = dx.atan2(dz);
                    let mut dyaw = want_yaw - my_yaw;
                    while dyaw > std::f64::consts::PI { dyaw -= std::f64::consts::TAU; }
                    while dyaw < -std::f64::consts::PI { dyaw += std::f64::consts::TAU; }
                    look.x = (-dyaw * 80.0).clamp(-40.0, 40.0);
                    if dist > 3.5 && dyaw.abs() < 0.7 {
                        cmd.held |= hold(ClientHeld::Forward);
                        if dist > 10.0 {
                            cmd.held |= hold(ClientHeld::Sprint);
                        }
                    }
                    if dist < 8.5 && walk_ticks % 45 == 1 {
                        cmd.actions |= press(ClientAction::Use);
                    }
                }
            }
            (cmd, look, fl)
        });
        if !sent {
            continue;
        }
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();

        if let Some(space) = player.receiver.space_online.as_deref() {
            if space.own_revision != last_own_rev {
                last_own_rev = space.own_revision;
                if let Some(OwnSpaceBody::Pilot(own)) = space.own_body.as_ref() {
                    if own.state == 2 {
                        if let Some(&pred_pos) = predicted_by_tick.get(&space.own_ack_tick) {
                            let dx = pred_pos[0] - own.position[0];
                            let dy = pred_pos[1] - own.position[1];
                            let dz = pred_pos[2] - own.position[2];
                            pure_fly_errors.push((dx * dx + dy * dy + dz * dz).sqrt());
                        }
                    }
                }
            }
        }
        if let Some(sp) = player.replay.space.as_deref() {
            if let Some((ptick, ppos, state)) = sp.predicted_pilot_state() {
                if state == SpaceFlightState::Flying {
                    fly_ticks += 1;
                    predicted_by_tick.insert(ptick, ppos);
                    while predicted_by_tick.len() > 256 {
                        predicted_by_tick.pop_first();
                    }
                }
            }
        }
    }

    assert!(pure_fly_errors.len() >= 50, "too few flying samples: {}", pure_fly_errors.len());
    pure_fly_errors.sort_by(f64::total_cmp);
    let median = pure_fly_errors[pure_fly_errors.len() / 2];
    let mean = pure_fly_errors.iter().sum::<f64>() / pure_fly_errors.len() as f64;
    let snaps = player.replay.space.as_deref().map_or(0, |s| s.snaps);
    println!(
        "space prediction (100 ms RTT): samples={}, median={median:.5} m, mean={mean:.5} m, snaps={snaps}, late={}, srv_dropped={}",
        pure_fly_errors.len(),
        player.sender.late,
        player.receiver.server_dropped
    );
    assert_eq!(snaps, 0, "unexpected snap during steady flight");
    assert!(median < 0.05, "median pure flying error {median:.4} m exceeds 0.05 m");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// A Hero Assault battle of the prepared 2005 content on a real server, with
// bots, watched by a client with the same content: the heroes' combat
// displays (kind 5) and thrown sabers (kind 6) are world fields the match names
// and its receiver checks and stores, and the powers the heroes use reach the
// client as power events.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hero_assault_client_reads_the_hero_records_and_power_events() {
    use bfe_sim::wire::revisions::{COMBAT_DISPLAY, HERO_DECLINE, THROWN};
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-heroes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/tat2:gcw:eli".into()], ai: "classic".into(),
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, auto_spawn: true, auto_assign_teams: true, ..Default::default() };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut player = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    let plan = player.receiver.swbf2_plan.clone().unwrap();
    assert_eq!(
        (plan.revision(COMBAT_DISPLAY), plan.revision(THROWN), plan.revision(HERO_DECLINE)),
        (Ok(bfe_sim::wire::melee::REVISION), Ok(bfe_sim::wire::thrown::REVISION), Ok(1))
    );
    let (mut displays, mut throws, mut powers, mut contacts, mut tumbles, start) = (0u32, 0u32, 0u32, 0u32, 0u32, Instant::now());
    while start.elapsed() < Duration::from_secs(120) && (displays == 0 || powers == 0 || contacts == 0) {
        if !player.turn(|_| (ClientCommand::default(), ClientLook::default())) { continue; }
        for field in player.receiver.publications.iter() {
            let (schema, bytes) = (field.row[r::SCHEMA], &field.bytes[..field.length]);
            if schema == bfe_sim::wire::melee::SCHEMA {
                displays += 1;
                if let Some(d) = bfe_sim::wire::melee::Display::decode(bytes) {
                    if d.tumble.is_some() { tumbles += 1; }
                }
            }
            if schema == bfe_sim::wire::thrown::SCHEMA { throws += 1; }
            if schema == 8. && bytes.windows(14).any(|w| w == br#""kind":"power""#) { powers += 1; }
            if schema == 8. && bytes.windows(16).any(|w| w == br#""kind":"contact""#) { contacts += 1; }
        }
        player.receiver.publications.clear();
    }
    println!("hero records online: {displays} combat displays ({tumbles} tumbling), {throws} thrown sabers, {powers} power events, {contacts} contact events in {:.0} s",
        start.elapsed().as_secs_f64());
    assert!(displays > 0, "no combat display reached the client");
    assert!(powers > 0, "no power event reached the client");
    assert!(contacts > 0, "no melee contact event reached the client");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What one hosted battle showed its one player: the reinforcement counts and scores when the
/// mission first showed them, the score at the end, the most bodies alive at once besides the
/// player's own (the player's counted only while the client says it lives), and how long it ran
/// (wall seconds).
#[derive(Debug, Default)]
struct Hosted {
    first: Option<([Option<i32>; 2], [u32; 2])>,
    end: Option<bfe_sim::battle::script::MissionScore>,
    last_reinforcements: [Option<i32>; 2],
    others: usize,
    seconds: f64,
    /// Turns, after the score first showed, on which the client had no score view (0: shown all along).
    gaps: u32,
    /// The battle was over (the server's own `/info` names the next battle, its end table up, or
    /// the client was told of the next battle), at this server tick (as the client last read it)
    /// and wall second.
    announced: Option<(u32, f64)>,
    /// Each command post's owner and whether it stands, as the world summary last gave it, by id.
    posts: std::collections::BTreeMap<u16, (u8, bool)>,
    /// Every timer the mission showed (its name), in order.
    timers: Vec<String>,
    /// Every message the mission told this player (its key), in order.
    messages: Vec<String>,
    /// The wall second the server marked its battle finished (what the service rotates on).
    server_end: Option<f64>,
}

impl Hosted {
    /// Active posts held by each team (index 0 neutral).
    fn held(&self) -> [usize; 3] {
        let mut held = [0; 3];
        for (team, _) in self.posts.values().filter(|(_, active)| *active) {
            held[usize::from(*team).min(2)] += 1;
        }
        held
    }
}

/// One hosted battle of the prepared 2005 game, as a host's server runs it: `rotation` and the host's
/// values in the server's config as the host page writes them (`ai`, `modeRules`), one real client
/// joined (transport, signed answer, receiver) and idle until the battle ends or `bound` passes.
/// Prints one line of the played-proof table.
fn hosted(case: &str, rotation: &str, ai: &str, rules: serde_json::Value, bound: Duration) -> Hosted {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-hosted-{case}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let mut config = ServerConfig::from_json_value(&serde_json::json!({"rotation": [rotation], "ai": ai, "modeRules": rules})).unwrap();
    config.data = root.to_string_lossy().into_owned();
    (config.game_port, config.discovery, config.gate, config.auto_spawn, config.auto_assign_teams) = (Some(0), false, bfe_test_gate::OPEN, true, true);
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut player = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    let (mut panel, mut out, start) = (Plain::default(), Hosted::default(), Instant::now());
    let mut asked = Instant::now();
    while start.elapsed() < bound {
        if !player.turn(|_| (ClientCommand::default(), ClientLook::default())) { continue; }
        // The battle is over once the server's own reply names the next one, or the client is told.
        let over = asked.elapsed() >= Duration::from_secs(1) && {
            asked = Instant::now();
            server.info().get("next").is_some_and(|next| !next.is_null())
        };
        if (over || player.receiver.next_match.is_some()) && out.announced.is_none() {
            out.announced = Some((player.receiver.latest.max(0.) as u32, start.elapsed().as_secs_f64()));
            break;
        }
        panel.read(&player.receiver);
        // The world summary's post records: id, owner, ..., whether the post stands.
        for field in player.receiver.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::SUMMARY) && f.row[r::SCHEMA] == 2. && f.length >= 23) {
            let bytes = &field.bytes[..field.length];
            out.posts.insert(u16::from_le_bytes([bytes[0], bytes[1]]), (bytes[2], bytes[21] != 0));
        }
        player.receiver.observe_mission(&panel, &player.replay);
        player.receiver.publications.clear();
        if let Some(view) = player.receiver.mission_view.as_deref() {
            if let Some((name, _)) = view.timer.filter(|(name, _)| out.timers.last().is_none_or(|last| last != name.as_str())) {
                out.timers.push(name.to_string());
            }
            for notice in &view.notices {
                if let Notice::Message { key, .. } = notice.value {
                    if !out.messages.iter().any(|seen| seen == key.as_str()) { out.messages.push(key.to_string()); }
                }
            }
        }
        let Some(view) = player.receiver.mission_view.as_deref() else {
            out.gaps += u32::from(out.first.is_some());
            continue;
        };
        if out.first.is_none() && view.score.script_tick > 0 {
            out.first = Some((view.reinforcements, view.score.teams));
        }
        let alive = view.bodies.iter().filter(|body| body.alive).count();
        let others = alive.saturating_sub(usize::from(player.receiver.own.alive));
        (out.others, out.end, out.last_reinforcements) = (out.others.max(others), Some(view.score), view.reinforcements);
        if view.score.finished || view.score.game_over {
            break;
        }
    }
    // The server's own end of the battle, which the service rotates on: a battle is finished the end sequence's
    // seven seconds after its game over.
    let wait = Instant::now();
    while out.end.is_some_and(|score| score.finished || score.game_over) && wait.elapsed() < Duration::from_secs(20)
        && !server.finished.load(std::sync::atomic::Ordering::Acquire) {
        player.turn(|_| (ClientCommand::default(), ClientLook::default()));
    }
    if server.finished.load(std::sync::atomic::Ordering::Acquire) { out.server_end = Some(start.elapsed().as_secs_f64()); }
    out.seconds = start.elapsed().as_secs_f64();
    let r = &player.receiver;
    eprintln!("PLAYED {case} | {rotation} | ai={ai} rules={rules} | first {:?} | end {:?} | reinforcements at end {:?} | others alive at most {} | {:.0} s wall | next battle announced at (server tick, s) {:?} | score missing on {} turns after it showed | welcomed {} mission {} alive {} team {}",
        out.first, out.end, out.last_reinforcements, out.others, out.seconds, out.announced, out.gaps, r.welcomed, r.mission.is_some(), r.own.alive, r.own.team);
    eprintln!("PLAYED {case} | posts held at the end (neutral, team 1, team 2) {:?} of {} {:?} | timers {:?} | messages {:?} | server finished at {:?} s",
        out.held(), out.posts.len(), out.posts, out.timers, out.messages, out.server_end);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn ended(out: &Hosted) -> bool {
    out.announced.is_some() || out.end.is_some_and(|score| score.finished || score.game_over)
}

// The played proof of the host's mode values: each changed value ends a hosted
// battle (or, for reinforcements, sets what each team starts with); AI units 0 fields nobody but
// the players. Conquest needs a tree whose Conquest battles play.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hosted_space_assault_ends_at_the_hosts_score_limit() {
    let out = hosted("space-assault-limit", "swbf2/spa6:cw:ass", "classic", serde_json::json!({"assaultScore": 10}), Duration::from_secs(900));
    let end = out.end.expect("the battle showed its score");
    assert!(ended(&out) && end.target == Some(10) && end.teams.iter().any(|points| *points >= 10), "{out:?}");
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hosted_hunt_ends_at_the_hosts_timer() {
    let map = std::env::var("BFE_PLAYED_HUNT").unwrap_or("swbf2/geo1:cw:hunt".into());
    let out = hosted("hunt-timer", &map, "classic", serde_json::json!({"huntTimer": 1, "huntScore": 100000}), Duration::from_secs(300));
    assert!(ended(&out), "{out:?}");
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hosted_hunt_ends_at_the_hosts_score_limit() {
    let map = std::env::var("BFE_PLAYED_HUNT").unwrap_or("swbf2/geo1:cw:hunt".into());
    let out = hosted("hunt-limit", &map, "classic", serde_json::json!({"huntTimer": 0, "huntScore": 5}), Duration::from_secs(600));
    let end = out.end.expect("the battle showed its score");
    assert!(ended(&out) && end.teams.iter().any(|points| *points >= 5), "{out:?}");
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and a tree whose Conquest battles play"]
fn a_hosted_conquest_ends_at_the_hosts_timer() {
    let out = hosted("conquest-timer", &std::env::var("BFE_PLAYED_CONQUEST").unwrap_or("swbf2/tat2:gcw:con".into()), "classic",
        serde_json::json!({"conquestTimer": 2}), Duration::from_secs(420));
    assert!(ended(&out), "{out:?}");
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and a tree whose Conquest battles play"]
fn a_hosted_conquest_at_half_reinforcements_starts_each_team_at_half_and_ends() {
    let map = std::env::var("BFE_PLAYED_CONQUEST").unwrap_or("swbf2/tat2:gcw:con".into());
    let full = hosted("conquest-reinforcements-100", &map, "classic", serde_json::json!({"conquestReinforcements": 100}), Duration::from_secs(90));
    let half = hosted("conquest-reinforcements-50", &map, "classic", serde_json::json!({"conquestReinforcements": 50}), Duration::from_secs(1200));
    let (Some((full, _)), Some((half_first, _))) = (full.first, half.first) else { panic!("no counts: {half:?}") };
    for team in 0..2 {
        assert_eq!(half_first[team], full[team].map(|count| count * 50 / 100), "team {} starts at half", team + 1);
    }
    assert!(ended(&half), "{half:?}");
}

// Holding every command post starts the opposing team's defeat timer; a hosted Conquest
// battle with bots may instead end when the opposing team runs out of reinforcements before
// the last post falls. Check that whichever Conquest rule ended the battle matches the winner
// and the final post and reinforcement counts.
// Naboo: twelve Classic battles of it ended in 5 to 11 minutes (294 to 644 s), most with one
// team holding every post, well inside the bound. Kashyyyk's ran from 8 to 22 minutes, its
// longest (the ones won by holding every post) close to the bound, so the test failed by time.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and a tree whose Conquest battles play"]
fn a_hosted_conquest_ends_when_one_team_holds_every_post() {
    let map = std::env::var("BFE_PLAYED_POSTS").unwrap_or("swbf2/nab2:cw:con".into());
    let out = hosted("conquest-all-posts", &map, "classic", serde_json::json!({}), Duration::from_secs(1500));
    assert!(ended(&out), "{out:?}");
    let winner = match out.end.and_then(|score| score.outcome) {
        Some(CompactOutcome::Victory(team)) => team as usize,
        Some(CompactOutcome::Defeat(team)) => 3 - team as usize,
        other => panic!("no winner: {other:?}"),
    };
    let loser = 3 - winner;
    let held = out.held();
    let total = held[0] + held[1] + held[2];
    assert!(total > 0, "no active command posts observed: {out:?}");
    let loser_reinforcements = out.last_reinforcements[loser - 1];
    if loser_reinforcements != Some(0) {
        // Without a host timer or reinforcement depletion, Conquest ends only when the winner
        // holds every active command post.
        assert_eq!(
            (held[winner], held[loser]),
            (total, 0),
            "battle ended with loser reinforcements {loser_reinforcements:?}, so the winner must hold every post: {held:?} ({out:?})",
        );
    } else {
        // Ended by the losing team running out of reinforcements before the last post fell
        // (or on the same tick). Verify the winner still had reinforcements.
        assert_ne!(
            out.last_reinforcements[winner - 1],
            Some(0),
            "winner also had 0 reinforcements: {out:?}",
        );
    }
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hosted_battle_with_no_ai_units_has_only_its_players() {
    let out = hosted("no-ai", "swbf2/tat2:gcw:eli", "off", serde_json::json!({}), Duration::from_secs(60));
    assert!(out.end.is_some() && out.others == 0, "{out:?}");
}

/// A UDP relay between one client and `server`, keeping every datagram the client sent.
fn recording_relay(server: std::net::SocketAddr, stop: std::sync::Arc<std::sync::atomic::AtomicBool>)
    -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<Vec<u8>>>) {
    let relay = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    relay.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    let address = relay.local_addr().unwrap();
    let thread = std::thread::spawn(move || {
        let (mut sent, mut client, mut buffer) = (Vec::new(), None, vec![0u8; 65536]);
        while !stop.load(std::sync::atomic::Ordering::SeqCst) {
            let Ok((n, from)) = relay.recv_from(&mut buffer) else { continue };
            if from == server {
                if let Some(client) = client { let _ = relay.send_to(&buffer[..n], client); }
            } else {
                client = Some(from);
                sent.push(buffer[..n].to_vec());
                let _ = relay.send_to(&buffer[..n], server);
            }
        }
        sent
    });
    (address, thread)
}

// The server checks the password before loading. A wrong password
// is answered at once and the right one lets the join go on; nothing of the password
// crosses the network in the clear (every datagram the client sent, recorded by a relay, holds no
// byte string of it); the server keeps nothing (no player, no session after any check); and a
// recording of a check, replayed from another socket, admits nobody.
#[test]
fn a_password_check_answers_before_loading_and_leaves_nothing() {
    let dir = std::env::temp_dir().join(format!("bfe-client-check-{}", std::process::id()));
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/yard:cw:eli".into()], ai: "off".into(),
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, password: bfe_server::config::Password::new("open sesame"),
        ..Default::default() };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let address = format!("127.0.0.1:{}", server.port);
    let key = dir.join("pilot.key");

    // Whole joins: the wrong password ends at its check; the right one goes on.
    let started = Instant::now();
    let wrong = info::prepare(&address, &root, &key, "Pilot", Some("open sesamE"), None, bfe_test_gate::OPEN).err();
    // A wait here would last until a time limit. A busy test machine needs more than the usual fraction of a second.
    assert!(started.elapsed() < Duration::from_secs(10), "answered in {:?}", started.elapsed());
    assert!(matches!(&wrong, Some(info::PrepareError::Refused(text)) if text.contains("Wrong password.")), "{wrong:?}");
    assert!(info::prepare(&address, &root, &key, "Pilot", Some("open sesame"), None, bfe_test_gate::OPEN).is_ok());

    // The check alone, through a recording relay: nothing of the password in any datagram.
    let reply = info::Server::read(&address).unwrap();
    let hello = info::with_password(info::Server::hello("bfe-content-sha256-x", "Pilot"), Some("open sesame"));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (relay, recorder) = recording_relay(address.parse().unwrap(), stop.clone());
    let answer = info::check_password(&relay.to_string(), &key, &reply, &hello);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let sent = recorder.join().unwrap();
    assert!(answer.is_ok(), "{answer:?}");
    assert!(!sent.is_empty());
    for secret in [&b"open sesame"[..], b"open", b"sesame"] {
        assert!(sent.iter().all(|datagram| !datagram.windows(secret.len()).any(|w| w == secret)), "a datagram carries {secret:?}");
    }
    assert!(server.stats().is_empty(), "no check leaves a player or a session");

    // The recording, replayed from another socket: nobody is admitted.
    let replayer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    for datagram in &sent {
        replayer.send_to(datagram, &address).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(server.stats().is_empty(), "a replayed check admits nobody");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// The first draw blocks both clients while the server keeps advancing.
// Each player commits once, without automatic spawning or a UI retry.
#[test]
fn two_first_deployments_survive_a_slow_draw_at_85ms() {
    let dir = std::env::temp_dir().join(format!("bfe-client-first-draw-{}", std::process::id()));
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let entry = "swbf2/yard:cw:eli";
    let mut battle = SteppedBattle::start(&root, entry, "off");
    for id in ["one", "two"] {
        let i = battle.join(&root, entry, "off", id, false, true, 42.5, false);
        battle.clients[i].sender.auto_spawn = false;
        battle.clients[i].up_ms = 42.5;
    }
    let idle = |_: usize, _: &Receiver| (ClientCommand::default(), ClientLook::default());
    for _ in 0..180 {
        battle.step_with_rtt(Some(85.), idle);
        if battle.clients.iter().all(|c| c.receiver.has_player_state()) {
            break;
        }
    }
    for client in &mut battle.clients {
        let r = &client.receiver;
        assert!(r.has_player_state() && !r.own.alive && r.own.team != 0);
        client.sender.request_spawn(r, r.own.team, r.own.class, 0);
    }
    for _ in 0..60 {
        battle.step_host(Some(85.));
    }
    let deployed = |b: &SteppedBattle| b.clients.iter().all(|c| c.receiver.own.alive);
    for _ in 0..360 {
        battle.step_with_rtt(Some(85.), idle);
        if deployed(&battle) {
            break;
        }
    }
    assert!(deployed(&battle), "a deployment was lost while receiving the backlog");
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
}

// One bot-held battle of the invented yard on a real server, as the min-players
// battle below: its scratch folder, content root and starting server.
fn held_battle(case: &str, bot_hold: &str, bot_hold_seconds: u32, bot_hold_max_seconds: u32, min_players: u32) -> (LocalDedicatedServer, std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("bfe-client-bot-hold-{case}-{}", std::process::id()));
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/yard:cw:eli".into()], ai: "classic".into(),
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, auto_spawn: false, auto_assign_teams: true,
        bot_hold: bot_hold.into(), bot_hold_seconds, bot_hold_max_seconds, min_players, ..Default::default() };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    (server, root, dir)
}

/// How often the battle's world has stepped: a held one publishes its standing world and steps nothing.
/// The world takes every step it is given: a refused one would start the battle late.
fn steps_of(server: &LocalDedicatedServer) -> usize {
    let metrics = server.transport_metrics(false);
    assert_eq!((&metrics["worldTicksRefused"], &metrics["worldTickErrors"]), (&0.into(), &0.into()), "{metrics}");
    usize::try_from(metrics["worldTickAttempts"].as_u64().unwrap()).unwrap()
}

// Hold Bots at Start on First Player: with nobody in, the battle's world does not advance at
// all (no bots, no clock). The first player in is shown the battle as it stands, so his spawn
// screen opens, and it still waits while he chooses; his spawn starts it, and it then runs on
// whoever leaves, never holding again.
#[test]
fn a_battle_holds_its_bots_until_the_first_player_spawns() {
    let (server, root, dir) = held_battle("first", "firstPlayer", 10, 600, 0);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(steps_of(&server), 0, "an empty held battle does not advance");

    let idle = |_: &Receiver| (ClientCommand::default(), ClientLook::default());
    let mut one = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    one.sender.auto_spawn = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) { one.turn(idle); }
    assert!(one.receiver.has_player_state(), "his spawn screen has what it opens on");
    assert_eq!(steps_of(&server), 0, "it waits while he chooses");
    assert_eq!(one.receiver.waiting_for_players.as_deref(), Some("Spawn to start the battle ..."));
    one.sender.auto_spawn = true;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(6) && !one.receiver.own.alive { one.turn(idle); }
    assert!(one.receiver.own.alive, "the first player deploys");
    assert_eq!(one.receiver.waiting_for_players, None);
    let steps = steps_of(&server);
    assert!(steps > 0, "his spawn started the battle");
    drop(one);
    std::thread::sleep(Duration::from_secs(1));
    assert!(steps_of(&server) > steps, "once started it runs on whoever leaves");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// The only player who asked to deploy leaves before the minimum is met.
// Two new players reaching that minimum still get to choose before bots play.
#[test]
fn a_held_battle_waits_for_a_current_player_to_spawn() {
    let (server, root, dir) = held_battle("left", "firstPlayer", 10, 600, 2);
    let idle = |_: &Receiver| (ClientCommand::default(), ClientLook::default());
    let mut one = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    let until = Instant::now() + Duration::from_secs(10);
    while !one.sender.spawned {
        assert!(Instant::now() < until, "the first client never asked to spawn");
        one.turn(idle);
    }
    // Let the server receive the choice and publish the standing battle again.
    let sent = one.receiver.latest;
    while one.receiver.latest <= sent + 6. {
        assert!(Instant::now() < until);
        one.turn(idle);
    }
    assert_eq!(steps_of(&server), 0);
    one.endpoint.close(0, b"leaving");
    one.endpoint.flush().unwrap();
    while server.udp.lock().unwrap().player_count() != 0 {
        assert!(Instant::now() < until, "the first player never left");
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(one);

    let mut two = Player::join(&server, &root, &dir.join("two.key"), Duration::ZERO);
    let mut three = Player::join(&server, &root, &dir.join("three.key"), Duration::ZERO);
    two.sender.auto_spawn = false;
    three.sender.auto_spawn = false;
    let choosing = |p: &Player| p.receiver.has_player_state()
        && p.receiver.waiting_for_players.as_deref() == Some("Spawn to start the battle ...");
    let until = Instant::now() + Duration::from_secs(10);
    while !choosing(&two) || !choosing(&three) {
        assert!(Instant::now() < until);
        two.turn(idle);
        three.turn(idle);
        assert_eq!(steps_of(&server), 0, "the departed player's choice started the battle");
    }
    two.sender.auto_spawn = true;
    while !two.receiver.own.alive {
        assert!(Instant::now() < until, "the new player's choice did not release the hold");
        two.turn(idle);
        three.turn(idle);
    }
    assert!(steps_of(&server) > 0);
    drop((two, three, server));
    let _ = std::fs::remove_dir_all(&dir);
}

// Hold Bots at Start on Countdown: the countdown runs from the first player in, not from the
// battle's load. Both players in during it are told the seconds left, the world does not step
// until it is over even with both their spawns asked for, and then both deploy: each asked once,
// too long before the start for the world to take a request that old.
#[test]
fn a_held_battle_counts_down_from_its_first_player() {
    let (server, root, dir) = held_battle("countdown", "countdown", 5, 600, 0);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(steps_of(&server), 0, "no player, no countdown, no battle");

    let idle = |_: &Receiver| (ClientCommand::default(), ClientLook::default());
    let mut one = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    let mut two = Player::join(&server, &root, &dir.join("two.key"), Duration::ZERO);
    let start = Instant::now();
    let (mut shown_at, mut counted) = (None, false);
    while start.elapsed() < Duration::from_secs(15) && steps_of(&server) == 0 {
        one.turn(idle);
        two.turn(idle);
        if one.receiver.has_player_state() && shown_at.is_none() { shown_at = Some(Instant::now()); }
        counted |= [&one.receiver, &two.receiver].iter()
            .all(|r| r.has_player_state() && r.waiting_for_players.as_deref().is_some_and(|words| words.starts_with("Battle starts in ")));
    }
    assert!(counted, "both players saw the standing battle and the countdown's seconds left");
    let waited = shown_at.expect("player one was shown the battle").elapsed();
    assert!(waited >= Duration::from_secs(4), "the first ready player got the countdown (waited {waited:?})");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) && !(one.receiver.own.alive && two.receiver.own.alive) {
        one.turn(idle);
        two.turn(idle);
    }
    assert!(one.receiver.own.alive && two.receiver.own.alive, "both deploy once it starts");
    assert!(steps_of(&server) > 0);
    assert_eq!(one.receiver.waiting_for_players, None, "the line goes once the battle is under way");
    drop(one);
    drop(two);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// The longest wait: a held battle nobody joins starts anyway once it is over,
// so an empty server's playlist keeps rotating (bots play it without a human).
#[test]
fn a_held_battle_starts_without_a_player_after_its_longest_wait() {
    let (server, _root, dir) = held_battle("longest", "firstPlayer", 10, 10, 0);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(steps_of(&server), 0, "still waiting within its longest wait");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) && steps_of(&server) == 0 {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(steps_of(&server) > 0, "the longest wait started the empty battle");
    std::thread::sleep(Duration::from_secs(1));
    assert!(steps_of(&server) > 30, "and it runs at its pace");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// The same hold on a 2004 battle, whose world loop is the released game's
// own: it does not advance while empty however long the load takes, and the
// first player's spawn starts it. Run with `--ignored`
// and BFE_CONTENT_DIR at a prepared 2004 library; BFE_HOLD_ENTRY picks the
// battle (default swbf1/nab2:rep:conquest).
#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn a_2004_battle_holds_its_bots_until_the_first_player_spawns() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"));
    let entry = std::env::var("BFE_HOLD_ENTRY").unwrap_or_else(|_| "swbf1/nab2:rep:conquest".into());
    let dir = std::env::temp_dir().join(format!("bfe-client-bot-hold-2004-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec![entry], ai: "classic".into(),
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, auto_spawn: false, auto_assign_teams: true,
        bot_hold: "firstPlayer".into(), bot_hold_max_seconds: 600, ..Default::default() };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(steps_of(&server), 0, "an empty held 2004 battle does not advance");
    let idle = |_: &Receiver| (ClientCommand::default(), ClientLook::default());
    let mut one = Player::try_join_2004(&format!("127.0.0.1:{}", server.port), &root, &dir.join("one.key")).unwrap();
    one.sender.auto_spawn = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) { one.turn(idle); }
    assert!(one.receiver.has_player_state() && !one.receiver.own.alive, "he is shown the battle to choose in");
    assert_eq!(steps_of(&server), 0, "it waits while he chooses");
    one.sender.auto_spawn = true;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) && !one.receiver.own.alive {
        one.turn(idle);
    }
    assert!(one.receiver.welcomed && one.receiver.own.alive, "the first player deploys");
    assert!(steps_of(&server) > 0, "his spawn started the battle");
    drop(one);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// Min Players to Start, the game's rule: a battle set to two does not start
// with one player in it (no tick, nothing published), its player is told
// "Waiting for players ..." once, in the game's words, and stays connected;
// the second player's arrival starts it for both, and it then runs on.
#[test]
fn a_battle_waits_for_its_min_players_then_starts() {
    let dir = std::env::temp_dir().join(format!("bfe-client-min-players-{}", std::process::id()));
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/yard:cw:eli".into()], ai: "off".into(),
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, auto_spawn: true, auto_assign_teams: true, min_players: 2, ..Default::default() };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let idle = |_: &Receiver| (ClientCommand::default(), ClientLook::default());
    let told = |player: &Player| player.receiver.chat.messages.iter()
        .filter(|m| m.text == bfe_server::local_server::WAITING_FOR_PLAYERS && m.channel == bfe_battle_ui::chat::ChatChannel::Server).count();

    let mut one = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        one.turn(idle);
    }
    assert!(one.receiver.welcomed, "player one is in the battle");
    assert_eq!(server.tick.load(std::sync::atomic::Ordering::Relaxed), 0, "the battle waits: its world has not advanced");
    assert!(one.receiver.publications.iter().next().is_none() && !one.receiver.own.alive, "nothing is published while it waits");
    assert_eq!(told(&one), 1, "the waiting player is told once, in the game's words");
    assert_eq!(one.receiver.waiting_for_players.as_deref(), Some(bfe_server::local_server::WAITING_FOR_PLAYERS), "shown in the middle of the screen");

    let mut two = Player::join(&server, &root, &dir.join("two.key"), Duration::ZERO);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        one.turn(idle);
        two.turn(idle);
    }
    let tick = server.tick.load(std::sync::atomic::Ordering::Relaxed);
    assert!(tick > 60, "the second player starts the battle (tick {tick})");
    assert!(one.receiver.own.alive && two.receiver.own.alive, "both play");
    assert_eq!(told(&two), 0, "a player who arrives as it starts is not told to wait");
    assert_eq!(one.receiver.waiting_for_players, None, "the line goes once the battle is under way");

    // Once started it runs on whoever leaves.
    drop(two);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        one.turn(idle);
    }
    assert!(server.tick.load(std::sync::atomic::Ordering::Relaxed) > tick + 60, "the battle runs on");
    drop(one);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// A hosted battle with the battle's own rules (no host page values) ends, the score shows on every turn after it
// first showed, and the server marks the battle finished, which the service rotates on.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hosted_hunt_ends_at_its_own_score_limit() {
    let out = hosted("hunt-own", &std::env::var("BFE_PLAYED_HUNT").unwrap_or("swbf2/geo1:cw:hunt".into()), "classic", serde_json::json!({}), Duration::from_secs(1200));
    let end = out.end.expect("the battle showed its score");
    // Hunt's own score limit when the host sets none (`PROVISIONAL_HUNT_SCORE_LIMIT`).
    assert!(ended(&out) && out.server_end.is_some() && out.gaps == 0 && end.teams.iter().any(|points| *points >= 50), "{out:?}");
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and a tree whose Conquest battles play"]
fn a_hosted_conquest_ends_by_its_own_rules() {
    let out = hosted("conquest-own", &std::env::var("BFE_PLAYED_CONQUEST").unwrap_or("swbf2/kas2:cw:con".into()), "classic", serde_json::json!({}), Duration::from_secs(2400));
    assert!(ended(&out) && out.server_end.is_some() && out.gaps == 0, "{out:?}");
}

/// Two players joined to one hosted battle of the prepared 2005 game, each through its own transport, signed
/// answer and receiver, both idle (the battle's bots play), the host's mode values `rules`: the server, the two
/// players and the scratch folder.
fn two_joined(case: &str, rotation: &str, rules: serde_json::Value) -> (LocalDedicatedServer, Player, Player, std::path::PathBuf) {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-two-{case}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let mut config = ServerConfig::from_json_value(&serde_json::json!({"rotation": [rotation], "ai": "classic", "modeRules": rules})).unwrap();
    config.data = root.to_string_lossy().into_owned();
    (config.game_port, config.discovery, config.gate, config.auto_spawn, config.auto_assign_teams) = (Some(0), false, bfe_test_gate::OPEN, true, true);
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let first = Player::join(&server, &root, &dir.join("first.key"), Duration::ZERO);
    let second = Player::join(&server, &root, &dir.join("second.key"), Duration::ZERO);
    (server, first, second, dir)
}

/// One turn of an idle joined player: what arrived, read as the HUD reads it. The mission view afterwards, if any.
fn idle_turn<'a>(player: &'a mut Player, panel: &mut Plain) -> Option<&'a Observation> {
    player.turn(|_| (ClientCommand::default(), ClientLook::default()));
    panel.read(&player.receiver);
    player.receiver.observe_mission(&*panel, &player.replay);
    player.receiver.publications.clear();
    player.receiver.mission_view.as_deref()
}

/// A flag event as a joined player's HUD shows it, from the flags its client last read: taken, dropped, gone home
/// from where it lay, or carried home by the other team (a capture: their points rose).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlagEvent { Taken, Dropped, Returned, Captured }

/// What one joined player saw of the flags: each event with its flag's team and the server tick its client had
/// then, and how many of its turns showed flags.
#[derive(Debug, Default)]
struct FlagWatch { events: Vec<(FlagEvent, u8, u32)>, last: Vec<(Option<(usize, u8)>, bool)>, points: [u32; 2], turns: u32 }

impl FlagWatch {
    fn see(&mut self, view: &Observation, tick: u32) {
        let flags = view.flags();
        if flags.is_empty() { return; }
        self.turns += 1;
        let points = view.score.teams;
        if self.last.len() == flags.len() {
            for (flag, &(carrier, dropped)) in flags.iter().zip(&self.last) {
                let event = match (carrier.is_some(), dropped, flag.carrier.is_some(), flag.dropped) {
                    (false, _, true, _) => Some(FlagEvent::Taken),
                    (true, _, false, true) => Some(FlagEvent::Dropped),
                    (true, _, false, false) if points.iter().zip(&self.points).any(|(now, was)| now > was) => Some(FlagEvent::Captured),
                    (true, _, false, false) | (false, true, false, false) => Some(FlagEvent::Returned),
                    _ => None,
                };
                if let Some(event) = event { self.events.push((event, flag.team, tick)); }
            }
        }
        self.last = flags.iter().map(|flag| (flag.carrier, flag.dropped)).collect();
        self.points = points;
    }
    fn count(&self, kind: FlagEvent) -> usize { self.events.iter().filter(|(event, _, _)| *event == kind).count() }
}

// The online Capture the Flag battle with two joined players: the battle's bots take, carry, drop and capture the
// flags, and dropped flags go home; each player's client derives every event from the flags it was sent, as its HUD
// shows them. Both players see the same events, flag by flag, in the same order. Bound by BFE_PLAYED_CTF_SECONDS
// (default 40 minutes) or every kind seen twice.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn two_joined_players_see_the_same_flag_events_of_a_hosted_capture_the_flag_battle() {
    let rotation = std::env::var("BFE_PLAYED_CTF").unwrap_or("swbf2/kas2:cw:ctf".into());
    let bound = Duration::from_secs(std::env::var("BFE_PLAYED_CTF_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(2400));
    let (server, mut first, mut second, dir) = two_joined("ctf", &rotation, serde_json::json!({}));
    let (mut panels, mut watches, start) = ([Plain::default(), Plain::default()], [FlagWatch::default(), FlagWatch::default()], Instant::now());
    let kinds = [FlagEvent::Taken, FlagEvent::Dropped, FlagEvent::Returned, FlagEvent::Captured];
    let mut settle = None;
    while settle.is_none_or(|at: Instant| at.elapsed() < Duration::from_secs(3)) {
        if settle.is_none() && (start.elapsed() >= bound || kinds.iter().all(|kind| watches[0].count(*kind) >= 2)) { settle = Some(Instant::now()); }
        for (i, player) in [&mut first, &mut second].into_iter().enumerate() {
            let tick = player.receiver.latest.max(0.) as u32;
            if let Some(view) = idle_turn(player, &mut panels[i]) { watches[i].see(view, tick); }
        }
    }
    for (name, watch) in ["first", "second"].iter().zip(&watches) {
        eprintln!("CTF {name} | {rotation} | turns with flags {} | taken {} dropped {} returned {} captured {} | points {:?} | {:.0} s",
            watch.turns, watch.count(FlagEvent::Taken), watch.count(FlagEvent::Dropped), watch.count(FlagEvent::Returned),
            watch.count(FlagEvent::Captured), watch.points, start.elapsed().as_secs_f64());
        for (event, team, tick) in &watch.events { eprintln!("CTF {name} | tick {tick} | flag of team {team} | {event:?}"); }
    }
    let kinds_of = |watch: &FlagWatch| watch.events.iter().map(|(event, team, _)| (*event, *team)).collect::<Vec<_>>();
    let (a, b) = (kinds_of(&watches[0]), kinds_of(&watches[1]));
    let shared = a.len().min(b.len());
    assert!(watches[0].turns > 0 && watches[1].turns > 0, "both players were sent the flags");
    assert_eq!(a[..shared], b[..shared], "both players see the same flag events in the same order");
    assert!(a.len().abs_diff(b.len()) <= 1, "{a:?} {b:?}");
    assert!(watches[0].count(FlagEvent::Taken) > 0, "a flag was taken");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// The hero offer online with two joined players, one on each team: the host's Hero page unlocks heroes by time
// (20 s), for the best of each team, a human before any bot, so each team's human is offered its hero; the SECOND
// player's client shows his own offer (at his roster slot) and its seconds count down as the game's "Play as %s?"
// does.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn the_hero_offer_and_its_countdown_reach_the_second_joined_player() {
    let rotation = std::env::var("BFE_PLAYED_HERO").unwrap_or("swbf2/kas2:cw:con".into());
    let rules = serde_json::json!({"heroes": 1, "heroUnlock": 1, "heroSeconds": 20});
    let (server, mut first, mut second, dir) = two_joined("hero", &rotation, rules);
    let (mut panels, start) = ([Plain::default(), Plain::default()], Instant::now());
    // Each player's own offer as his client showed it: (wall second, hero, class, seconds left) per turn it showed.
    let mut own: [Vec<(f64, String, String, f64)>; 2] = [Vec::new(), Vec::new()];
    let mut teams = [None, None];
    while start.elapsed() < Duration::from_secs(240) && own[1].first().is_none_or(|(at, ..)| start.elapsed().as_secs_f64() - at < 6.0) {
        for (i, player) in [&mut first, &mut second].into_iter().enumerate() {
            let Some(view) = idle_turn(player, &mut panels[i]) else { continue };
            let Some((place, team)) = view.local_character else { continue };
            teams[i] = Some(team);
            if let Some(offer) = view.hero_offers.iter().find(|offer| offer.place == place) {
                own[i].push((start.elapsed().as_secs_f64(), offer.hero.clone(), offer.class.clone(), offer.seconds));
            }
        }
    }
    for (name, (offers, team)) in ["first", "second"].iter().zip(own.iter().zip(teams)) {
        eprintln!("HERO {name} | {rotation} | team {team:?} | offer first shown {:?} | last {:?} | turns shown {}", offers.first(), offers.last(), offers.len());
    }
    let (Some((t0, hero, class, s0)), Some((t1, .., s1))) = (own[1].first(), own[1].last()) else { panic!("the second player was offered no hero: {own:?}") };
    assert!(!hero.is_empty() && !class.is_empty() && s0 > s1 && (s0 - s1 - (t1 - t0)).abs() < 1.0, "the countdown runs with the clock: {:?}", own[1]);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// Two humans on the same team (team 1, via three auto-assigned joins on kas2:cw:con with timed
// hero unlock): the offered human declines via `HERO_DECLINE` (F2) on the reliable Events lane,
// his offer closes, and the authority immediately passes the hero offer on to his teammate.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn two_same_team_players_pass_a_declined_hero_offer_on() {
    use bfe_sim::wire::revisions::{record_message, HERO_DECLINE};
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let rotation = std::env::var("BFE_PLAYED_HERO").unwrap_or("swbf2/kas2:cw:con".into());
    let map_id = rotation.strip_prefix("swbf2/").unwrap_or(&rotation).split(':').next().unwrap_or("kas2");
    if !prepared.join("maps").join(map_id).is_dir() {
        eprintln!("HERO DECLINE | skipped: maps/{map_id} not in {prepared:?}");
        return;
    }
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-hero-decline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let rules = serde_json::json!({"heroes": 1, "heroUnlock": 1, "heroSeconds": 20});
    let mut config = ServerConfig::from_json_value(&serde_json::json!({"rotation": [rotation], "ai": "classic", "modeRules": rules})).unwrap();
    config.data = root.to_string_lossy().into_owned();
    (config.game_port, config.discovery, config.gate, config.auto_spawn, config.auto_assign_teams) = (Some(0), false, bfe_test_gate::OPEN, true, true);
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut p0 = Player::join(&server, &root, &dir.join("p0.key"), Duration::ZERO);
    let mut p1 = Player::join(&server, &root, &dir.join("p1.key"), Duration::ZERO);
    let mut p2 = Player::join(&server, &root, &dir.join("p2.key"), Duration::ZERO);
    let mut panels = [Plain::default(), Plain::default(), Plain::default()];
    let mut places = [None::<(usize, u8)>; 3];
    let mut first_offered: Option<(usize, u8, String)> = None;
    let mut passed_to: Option<(usize, u8, String)> = None;
    let mut first_closed_after_decline = false;
    // The player who held the offer when the stray decline went, and when; when the real decline went, and how
    // long after it the offer closed and passed on.
    let mut stray_at: Option<(usize, Instant)> = None;
    let mut declined_at: Option<Instant> = None;
    let (mut closed_in, mut passed_in) = (None::<Duration>, None::<Duration>);
    let start = Instant::now();
    let decline_bytes = record_message(HERO_DECLINE, 1, serde_json::json!({})).to_string();
    let players = [&mut p0, &mut p1, &mut p2];
    while start.elapsed() < Duration::from_secs(120) && (passed_to.is_none() || !first_closed_after_decline) {
        for i in 0..3 {
            let Some(view) = idle_turn(players[i], &mut panels[i]) else { continue };
            let Some((place, team)) = view.local_character else { continue };
            places[i] = Some((place, team));
            let has_own = view.hero_offers.iter().find(|o| o.place == place).map(|o| o.hero.clone());
            // Find which team has two humans (team 1 with 3 auto-assigned players).
            let same_team_other = (0..3).find(|&j| j != i && places[j].is_some_and(|(_, t)| t == team));
            if let (None, Some(hero), Some(other)) = (&first_offered, &has_own, same_team_other) {
                // First an unsolicited decline from `other` (who has no offer), to prove it is ignored. It is sent
                // and flushed, and given a second to reach the server, before `i` answers: sent unflushed with
                // `i`'s decline, it could arrive after the offer had passed on to `other` and decline that one
                // (the failure seen whenever player 0 was offered before player 2). A real client sends a decline
                // only while its own offer is open.
                let Some((holder, at)) = stray_at else {
                    let sent = players[other].endpoint.send(Lane::Events, true, decline_bytes.as_bytes()).unwrap();
                    assert!(sent, "the stray HERO_DECLINE was queued");
                    let _ = players[other].endpoint.flush();
                    stray_at = Some((i, Instant::now()));
                    continue;
                };
                if at.elapsed() < Duration::from_secs(1) {
                    continue;
                }
                // The stray decline left the offer with the player who held it.
                assert_eq!(i, holder, "the stray decline moved the offer from player {holder} to player {i}");
                // Now decline from the offered player `i`, whose offer the stray decline left open.
                let sent = players[i].endpoint.send(Lane::Events, true, decline_bytes.as_bytes()).unwrap();
                assert!(sent, "HERO_DECLINE reliable message queued");
                let _ = players[i].endpoint.flush();
                declined_at = Some(Instant::now());
                first_offered = Some((i, team, hero.clone()));
            } else if let Some((orig, orig_team, _)) = &first_offered {
                if i == *orig && has_own.is_none() && !first_closed_after_decline {
                    first_closed_after_decline = true;
                    closed_in = declined_at.map(|t| t.elapsed());
                }
                if i != *orig && team == *orig_team && passed_to.is_none() {
                    if let Some(hero) = has_own {
                        passed_to = Some((i, team, hero));
                        passed_in = declined_at.map(|t| t.elapsed());
                    }
                }
            }
        }
    }
    eprintln!("HERO DECLINE | places={places:?} | first={first_offered:?} | closed={first_closed_after_decline} in {closed_in:?} | passed={passed_to:?} in {passed_in:?} | {:.1}s",
        start.elapsed().as_secs_f64());
    assert!(first_offered.is_some(), "no same-team human was offered a hero");
    assert!(first_closed_after_decline, "declining human's hero offer did not close");
    assert!(passed_to.is_some(), "declined hero offer did not pass on to same-team teammate");
    // The decline closed it and passed it on, well inside the offer's 30 s (its expiry would do both too).
    let soon = |d: Option<Duration>| d.is_some_and(|d| d < Duration::from_secs(10));
    assert!(soon(closed_in) && soon(passed_in), "the offer closed in {closed_in:?} and passed on in {passed_in:?} after the decline");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// Taking the hero online (`HERO_ACCEPT`, the Accept key) while playing: the server takes the soldier off at once
// (without a death: the sim test taking_the_hero_offer_leaves_the_soldier_without_a_death), and the player's offer
// turns into a taken hero, listed for his next spawn without the question.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hero_taken_online_removes_the_soldier_without_a_death() {
    use bfe_sim::wire::revisions::{record_message, HERO_ACCEPT};
    let rotation = std::env::var("BFE_PLAYED_HERO").unwrap_or("swbf2/kas2:cw:con".into());
    let rules = serde_json::json!({"heroes": 1, "heroUnlock": 1, "heroSeconds": 20});
    let (server, mut first, mut second, dir) = two_joined("hero-accept", &rotation, rules);
    let mut panels = [Plain::default(), Plain::default()];
    let accept = record_message(HERO_ACCEPT, 1, serde_json::json!({})).to_string();
    let start = Instant::now();
    let mut sent: Option<(usize, Instant)> = None;
    let mut seen = (false, false);
    let mut last = None;
    while start.elapsed() < Duration::from_secs(330) && !(seen.0 && seen.1) {
        for (i, player) in [&mut first, &mut second].into_iter().enumerate() {
            let alive = player.receiver.own.alive;
            let Some(view) = idle_turn(player, &mut panels[i]) else { continue };
            let Some((place, _)) = view.local_character else { continue };
            let own = view.hero_offers.iter().find(|o| o.place == place).map(|o| o.taken);
            match sent {
                None if own == Some(false) && alive => {
                    // A 2005 client never spawns by itself after a death (its mission screen deploys him).
                    player.sender.auto_spawn = false;
                    assert!(player.endpoint.send(Lane::Events, true, accept.as_bytes()).unwrap());
                    let _ = player.endpoint.flush();
                    sent = Some((i, Instant::now()));
                }
                Some((who, at)) if who == i => {
                    seen.0 |= own == Some(true);
                    seen.1 |= !player.receiver.own.alive;
                    let now = (own, player.receiver.own.alive, player.receiver.own.generation);
                    if last != Some(now) {
                        eprintln!("HERO ACCEPT after {:.2}s: offer {own:?} alive {} generation {}", at.elapsed().as_secs_f64(), now.1, now.2);
                        last = Some(now);
                    }
                }
                _ => {}
            }
        }
    }
    eprintln!("HERO ACCEPT | {rotation} | sent {:?} | taken {} | soldier off {} | {:.1}s", sent.map(|(i, at)| (i, at.elapsed().as_secs_f64())), seen.0, seen.1, start.elapsed().as_secs_f64());
    assert!(sent.is_some(), "no living player was offered the hero");
    assert!(seen.0, "the taken hero is listed for the player");
    assert!(seen.1, "the soldier left the field");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// Two real clients on Mos Eisley Hero Assault (with a late-joining second client) driving real
// prepared 2005 audio purely from wire records (`hero_audio == None`, `contacts == None`,
// `infantry == None`, `powers == None`): proves remote & own sabers, powers, and contacts start
// real audio voices online and clean up without leaking loops across late join and epoch reset.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn two_clients_on_hero_assault_drive_wire_only_hero_audio_late_join_and_cleanup() {
    use crate::online::{sound::Sound, sound_data_swbf2};
    let prepared_dir = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
    let root = prepared_dir.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let dir = std::env::temp_dir().join(format!("bfe-client-hero-audio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec!["swbf2/tat2:gcw:eli".into()],
        ai: "classic".into(),
        game_port: Some(0),
        discovery: false,
        gate: bfe_test_gate::OPEN,
        auto_spawn: true,
        auto_assign_teams: true,
        ..Default::default()
    };
    let server = LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let mut first = Player::join(&server, &root, &dir.join("one.key"), Duration::ZERO);
    // Load the prepared 2005 audio bank for tat2:gcw:eli once and drive it purely from `first.receiver`.
    let folder = GameFamily::Swbf2.content_dir(&root);
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    let content = crate::scene::Scene::online_content_swbf2(&folder, "tat2", "era=gcw&mode=eli", textures, None).unwrap();
    let prepared_sound = sound_data_swbf2::prepare(&content).unwrap();
    let hero_class_count = prepared_sound.swbf2_hero_classes.iter().filter(|c| c.is_some()).count();
    assert!(hero_class_count >= 10, "expected Hero Assault saber classes in prepared sound metadata, got {hero_class_count}");
    let collision = std::rc::Rc::new(std::cell::RefCell::new(Box::new(bfe_sim::collision::CollisionOwner::new())));
    let mut sound1 = Sound::new(prepared_sound, collision, 0);
    sound1.output = None;
    let listener = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
    let (mut active_sabers_peak, mut displays_seen, mut powers_seen, mut contacts_seen) = (0usize, 0u32, 0u32, 0u32);
    let start = Instant::now();
    // Run client 1 until sabers + powers + contacts have fired online (up to 90 s).
    while start.elapsed() < Duration::from_secs(90)
        && (active_sabers_peak == 0 || powers_seen == 0 || contacts_seen == 0)
    {
        if !first.turn(|_| (ClientCommand::default(), ClientLook::default())) { continue; }
        assert!(first.receiver.hero_audio.is_none() && first.receiver.contacts.is_none() && first.receiver.infantry.is_none());
        for field in first.receiver.publications.iter() {
            let (schema, bytes) = (field.row[r::SCHEMA], &field.bytes[..field.length]);
            if schema == bfe_sim::wire::melee::SCHEMA { displays_seen += 1; }
            if schema == 8. && bytes.windows(14).any(|w| w == br#""kind":"power""#) { powers_seen += 1; }
            if schema == 8. && bytes.windows(16).any(|w| w == br#""kind":"contact""#) { contacts_seen += 1; }
        }
        sound1.advance_test_clock(800);
        sound1.frame_for_test(&first.receiver, &listener, 1.0 / 60.0, Some(&first.replay), ([100., 100., 100., 100.], false, 0));
        sound1.drain_test_mailbox();
        first.receiver.publications.clear();
        active_sabers_peak = active_sabers_peak.max(sound1.active_swbf2_sabers());
    }
    // Late-join client 2 mid-battle and verify it activates sabers from live COMBAT_DISPLAY without stale state.
    let mut second = Player::join(&server, &root, &dir.join("two.key"), Duration::ZERO);
    let prepared_sound2 = sound_data_swbf2::prepare(&content).unwrap();
    let collision2 = std::rc::Rc::new(std::cell::RefCell::new(Box::new(bfe_sim::collision::CollisionOwner::new())));
    let mut sound2 = Sound::new(prepared_sound2, collision2, 0);
    sound2.output = None;
    let (mut late_sabers_peak, late_start) = (0usize, Instant::now());
    while late_start.elapsed() < Duration::from_secs(10) && late_sabers_peak == 0 {
        let _ = first.turn(|_| (ClientCommand::default(), ClientLook::default()));
        first.receiver.publications.clear();
        if !second.turn(|_| (ClientCommand::default(), ClientLook::default())) { continue; }
        sound2.advance_test_clock(800);
        sound2.frame_for_test(&second.receiver, &listener, 1.0 / 60.0, Some(&second.replay), ([100., 100., 100., 100.], false, 0));
        sound2.drain_test_mailbox();
        second.receiver.publications.clear();
        late_sabers_peak = late_sabers_peak.max(sound2.active_swbf2_sabers());
    }
    // Simulate a mission epoch transition on client 2: every saber/hold/throw loop must clear.
    second.receiver.epoch += 1.0;
    sound2.advance_test_clock(800);
    sound2.frame_for_test(&second.receiver, &listener, 1.0 / 60.0, Some(&second.replay), ([100., 100., 100., 100.], false, 0));
    sound2.drain_test_mailbox();
    let after_epoch_sabers = sound2.active_swbf2_sabers();
    eprintln!("HERO AUDIO ONLINE | hero_classes={hero_class_count} | displays={displays_seen} powers={powers_seen} contacts={contacts_seen} | c1_sabers_peak={active_sabers_peak} | late_c2_sabers_peak={late_sabers_peak} | after_epoch={after_epoch_sabers}");
    assert!(displays_seen > 0 && powers_seen > 0 && contacts_seen > 0);
    assert!(active_sabers_peak > 0, "client 1 wire-only hero audio must ignite active sabers");
    assert!(late_sabers_peak > 0, "late-joining client 2 wire-only hero audio must ignite active sabers");
    assert_eq!(after_epoch_sabers, 0, "epoch reset must extinguish every saber cleanly");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_hosted_space_assault_ends_at_its_own_score_limit() {
    let out = hosted("space-own", "swbf2/spa6:cw:ass", "classic", serde_json::json!({}), Duration::from_secs(1500));
    assert!(ended(&out) && out.server_end.is_some() && out.gaps == 0, "{out:?}");
}

/// What re-sent edge results cost one client of a busy 2005 battle: a real client joined to a hosted battle
/// (`BFE_EDGE_ACK_MAP`, default Tatooine Conquest, Enhanced bots), spawned, pressing fire every sixth of a second and
/// jumping every two seconds for `BFE_EDGE_ACK_SECONDS` (default 60) from when it first lives. It acknowledges results
/// on `state`, as clients up to Preview 395 did, then on `events`. With `BFE_EDGE_ACK_SERVER` (host:port of a server
/// hosting that battle from the same prepared content, such as a released bfeserver) it plays that server instead.
/// Prints the `entity-edge-results` and all bytes the client received a second.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn edge_result_resends_per_client_by_acknowledgement_lane() {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let map = std::env::var("BFE_EDGE_ACK_MAP").unwrap_or("swbf2/tat2:gcw:con".into());
    let seconds = std::env::var("BFE_EDGE_ACK_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60u32);
    let external = std::env::var("BFE_EDGE_ACK_SERVER").ok();
    let lanes = match std::env::var("BFE_EDGE_ACK_LANES").as_deref() { Ok("state") => vec![Lane::State], Ok("events") => vec![Lane::Events], _ => vec![Lane::State, Lane::Events] };
    let press = |action: ClientAction| 1u32 << action as u8;
    for lane in lanes {
        let dir = std::env::temp_dir().join(format!("bfe-client-edge-ack-{lane:?}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let server = external.is_none().then(|| {
            let identity = ServerIdentity::load(&dir).unwrap();
            let mut config = ServerConfig::from_json_value(&serde_json::json!({"rotation": [map], "ai": "enhanced"})).unwrap();
            config.data = root.to_string_lossy().into_owned();
            (config.game_port, config.discovery, config.gate, config.auto_spawn, config.auto_assign_teams) = (Some(0), false, bfe_test_gate::OPEN, true, true);
            LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap()
        });
        let address = external.clone().unwrap_or_else(|| format!("127.0.0.1:{}", server.as_ref().unwrap().port));
        let mut player = Player::join_at(&address, &root, &dir.join("one.key"), Duration::ZERO);
        player.sender.edge_ack_lane = lane;
        let (start, mut frame) = (Instant::now(), 0u32);
        // When the soldier first lived, with the counters then.
        let mut since: Option<(Instant, usize, [usize; 2], _)> = None;
        while start.elapsed() < Duration::from_secs((seconds + 120).into()) {
            if !player.turn(|r| {
                frame += 1;
                let mut command = ClientCommand::default();
                if r.own.alive && frame % 10 == 0 { command.primary_count = 1; }
                if r.own.alive && frame % 120 == 60 { command.actions |= press(ClientAction::Jump); }
                (command, ClientLook { x: if frame % 4 == 0 { 3. } else { 0. }, y: 0. })
            }) { continue; }
            player.receiver.publications.clear();
            if since.is_none() && player.receiver.own.alive {
                since = Some((Instant::now(), player.received, player.results, player.sender.fire_edges));
            }
            if since.is_some_and(|(at, ..)| at.elapsed() >= Duration::from_secs(seconds.into())) { break; }
        }
        let (at, received, results, fired) = since.expect("the player spawned");
        let wall = at.elapsed().as_secs_f64();
        let fired = player.sender.fire_edges - fired;
        eprintln!(
            "EDGE-ACK lane={lane:?} server={} map={map} | {wall:.1} s from first spawn | fire edges {fired} | entity-edge-results {:.1}/s, {:.0} B/s | all received {:.0} B/s",
            if external.is_some() { address.as_str() } else { "this tree" },
            (player.results[0] - results[0]) as f64 / wall,
            (player.results[1] - results[1]) as f64 / wall,
            (player.received - received) as f64 / wall,
        );
        assert!(fired > 0 && player.results[0] > results[0], "the player fired and was told the results");
        drop(player);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A count the client keeps, as the matrix reports it (at most `u32::MAX`).
fn count(n: impl TryInto<u32>) -> u32 { n.try_into().unwrap_or(u32::MAX) }

/// What one player of the join matrix did in its battle.
#[derive(Debug, Default)]
struct Joined {
    refusal: Option<String>,
    fault: Option<String>,
    turns: u32,
    alive: u32,
    team: u8,
    moved: f64,
    fired: u32,
    /// Snaps of the prediction (a correction too large to smooth) once settled:
    /// three seconds after the player's turns began and half a second into a life.
    snaps: u32,
    /// Snaps within a second of a command the server took late: a correction
    /// no client can foresee (the prediction tests excuse them the same way).
    late_snaps: u32,
    /// Metres corrected once settled.
    corrected: f64,
    late: u32,
    /// The turns of snaps not yet sorted, and the last turn a late command was told.
    pending: Vec<u32>,
    late_turn: Option<u32>,
    /// The replay's counts last seen, the life they were seen in and its turns.
    seen_late: u32,
    seen_snaps: u32,
    seen_metres: f64,
    life: f64,
    life_turns: u32,
}

/// The join matrix's check of one 2005 mission: `BFE_JOIN_ENTRY` (a rotation
/// entry such as `swbf2/myg1:cw:con`) hosted by a real server as a host's
/// rotation runs it, two players joined over the transport (one on team
/// 1, one on team 2), each walking, turning, jumping and firing for
/// `BFE_JOIN_TICKS` sixtieths (default 1800). One `JOINALL` line says, per
/// player, whether it joined (else the refusal), any fault its receiver met,
/// how long it lived, and whether its prediction stayed with the server (no
/// snap, the metres it was corrected by). The test fails on a refusal, a fault
/// or a snap.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and BFE_JOIN_ENTRY"]
fn a_joined_player_on_each_side_plays_one_hosted_mission() {
    let entry = std::env::var("BFE_JOIN_ENTRY").expect("BFE_JOIN_ENTRY");
    let ticks: u32 = std::env::var("BFE_JOIN_TICKS").ok().and_then(|t| t.parse().ok()).unwrap_or(1800);
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    join_matrix_case(&entry, &root, ticks);
}

/// The same for a 2004 battle (`BFE_JOIN_ENTRY` such as `swbf1/geo1:rep`, the
/// 2004 game's prepared content at `BFE_CONTENT_DIR`): the control of the matrix.
#[test]
#[ignore = "requires BFE_CONTENT_DIR and BFE_JOIN_ENTRY"]
fn a_joined_player_on_each_side_plays_one_hosted_2004_battle() {
    let entry = std::env::var("BFE_JOIN_ENTRY").expect("BFE_JOIN_ENTRY");
    let ticks: u32 = std::env::var("BFE_JOIN_TICKS").ok().and_then(|t| t.parse().ok()).unwrap_or(1800);
    let root = std::path::PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"));
    join_matrix_case(&entry, &root, ticks);
}

/// Every 2005 map can be joined: with the prepared 2005 game present
/// (`BFE_SWBF2_PREPARED`), one offered mission of each map is hosted on a
/// real server and played by a joined player on each side for 300 ticks, four
/// maps at a time. Without the game's files (public CI) there is nothing to
/// host and the test says so. The whole matrix (every mission, both games):
/// `build/join-matrix.sh`.
#[test]
fn every_2005_map_is_joined_and_played_when_the_game_is_present() {
    let Some(prepared) = std::env::var_os("BFE_SWBF2_PREPARED").map(std::path::PathBuf::from) else {
        println!("SKIPPED: no prepared 2005 game (BFE_SWBF2_PREPARED is not set), so no map was joined or played");
        return;
    };
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let listed: serde_json::Value = serde_json::from_slice(&std::fs::read(prepared.join("missions.json")).unwrap()).unwrap();
    let mut entries: Vec<String> = Vec::new();
    for mission in listed["missions"].as_array().unwrap().iter().filter(|m| m["plays"] == true) {
        let (id, map) = (mission["id"].as_str().unwrap(), mission["map"].as_str().unwrap());
        if !entries.iter().any(|e| e.starts_with(&format!("swbf2/{map}:"))) { entries.push(id.to_string()); }
    }
    let failed: Vec<String> = entries.chunks(4).flat_map(|chunk| {
        let handles: Vec<_> = chunk.iter().map(|entry| {
            let (entry, root) = (entry.clone(), root.clone());
            (entry.clone(), std::thread::spawn(move || join_matrix_case(&entry, &root, 300)))
        }).collect();
        handles.into_iter().filter_map(|(entry, handle)| handle.join().is_err().then_some(entry)).collect::<Vec<_>>()
    }).collect();
    assert!(failed.is_empty(), "{} of {} maps could not be joined and played: {failed:?}", failed.len(), entries.len());
}

/// One row of the join matrix: `entry` hosted from `root`, two players joined, `ticks` played each.
fn join_matrix_case(entry: &str, root: &std::path::Path, ticks: u32) {
    let (entry, root) = (entry.to_string(), root.to_path_buf());
    let swbf2 = entry.starts_with("swbf2/");
    let dir = std::env::temp_dir().join(format!("bfe-client-joinall-{}-{}", std::process::id(), entry.replace(['/', ':'], "-")));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let config = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec![entry.clone()], ai: "classic".into(),
        game_port: Some(0), discovery: false, gate: bfe_test_gate::OPEN, auto_spawn: true, auto_assign_teams: true, ..Default::default() };
    let start = Instant::now();
    let server = match LocalDedicatedServer::start(&config, &identity, |_| false, |_, _, _, _, _, _| {}) {
        Ok(server) => server,
        Err(why) => {
            println!("JOINALL {entry} | host refused: {why}");
            panic!("{entry}: the server refused to host it: {why}");
        }
    };
    let address = format!("127.0.0.1:{}", server.port);
    let mut out: Vec<Joined> = Vec::new();
    let mut players: Vec<Option<Player>> = Vec::new();
    let mut content: Loaded = None;
    for i in 0..2 {
        let key = dir.join(format!("p{i}.key"));
        // The first player plays on while the second joins, or on a slow machine the server stops hearing from them and lets them go.
        let joined = if swbf2 {
            let beside = players.first_mut().map(Option::as_mut_slice).unwrap_or_default();
            Player::try_join_beside(&address, &root, &key, Duration::ZERO, beside, &mut content)
        } else {
            Player::try_join_2004(&address, &root, &key)
        };
        match joined {
            Ok(mut player) => {
                player.lenient = true;
                players.push(Some(player));
                out.push(Joined::default());
            }
            Err(why) => {
                players.push(None);
                out.push(Joined { refusal: Some(why), ..Default::default() });
            }
        }
    }
    drop(content);
    let loaded = start.elapsed().as_secs_f64();
    let press = |action: ClientAction| 1u32 << action as u8;
    let hold = |held: ClientHeld| 1u32 << held as u8;
    let mut last: Vec<Option<[f64; 3]>> = vec![None; 2];
    let bound = Duration::from_secs_f32((ticks / 60 * 3 + 120) as f32);
    let begun = Instant::now();
    while begun.elapsed() < bound && players.iter().zip(&out).any(|(p, o)| p.is_some() && o.fault.is_none() && o.turns < ticks) {
        for (i, slot) in players.iter_mut().enumerate() {
            let Some(player) = slot else { continue };
            let seen = &mut out[i];
            if seen.fault.is_some() || seen.turns >= ticks { continue; }
            let frame = seen.turns;
            let took = player.turn(|r| {
                let mut command = ClientCommand::default();
                if r.own.alive {
                    command.held = hold(ClientHeld::Forward);
                    if frame % 600 < 120 { command.held |= hold(ClientHeld::Sprint); }
                    if (200..260).contains(&(frame % 400)) { command.held |= hold(ClientHeld::Right); }
                    // A shot as a real click sends it (`press_fire`): the press and the fire action together.
                    if frame.is_multiple_of(15) {
                        command.primary_count = 1;
                        command.actions |= press(ClientAction::FirePrimary);
                    }
                    if frame % 240 == 120 { command.actions |= press(ClientAction::Jump); }
                    if frame % 900 == 450 || frame % 900 == 500 { command.actions |= press(ClientAction::Crouch); }
                }
                (command, ClientLook { x: if frame.is_multiple_of(3) { 4. } else { 0. }, y: 0. })
            });
            if let Some(fault) = player.receiver.error() {
                seen.fault = Some(fault);
                continue;
            }
            if !took { continue; }
            seen.turns += 1;
            player.sender.preview(&player.receiver);
            player.replay.frame(&player.receiver, &player.sender);
            // The drawn frame, which eases a correction away as the game's does.
            player.replay.present(1., 1. / 60., &player.sender.history.loose, &player.receiver.own);
            player.receiver.publications.clear();
            let own = &player.receiver.own;
            if own.generation != seen.life { (seen.life, seen.life_turns) = (own.generation, 0); }
            seen.life_turns += 1;
            let settled = seen.turns > 180 && seen.life_turns > 30;
            let turn = seen.turns;
            if count(player.sender.late) > seen.seen_late { seen.late_turn = Some(turn); }
            if settled {
                let new = count(player.replay.snaps) - seen.seen_snaps;
                seen.pending.extend(std::iter::repeat_n(turn, new as usize));
                seen.corrected += player.replay.correction_metres - seen.seen_metres;
            }
            // A snap is a desync unless a late command was told within a second of it.
            let near_late = |at: u32| seen.late_turn.is_some_and(|late| late.abs_diff(at) <= 60);
            let (late_snaps, rest): (Vec<u32>, Vec<u32>) = seen.pending.iter().partition(|&&at| near_late(at));
            let (old, rest): (Vec<u32>, Vec<u32>) = rest.into_iter().partition(|&at| turn - at > 60);
            (seen.late_snaps, seen.snaps, seen.pending) = (seen.late_snaps + count(late_snaps.len()), seen.snaps + count(old.len()), rest);
            (seen.seen_snaps, seen.seen_metres, seen.seen_late) = (count(player.replay.snaps), player.replay.correction_metres, count(player.sender.late));
            if own.alive {
                seen.alive += 1;
                seen.team = own.team;
                if let Some(was) = last[i] { seen.moved += (own.position[0] - was[0]).hypot(own.position[2] - was[2]); }
                last[i] = Some(own.position);
            } else {
                last[i] = None;
            }
        }
    }
    for (player, seen) in players.iter().zip(out.iter_mut()) {
        let Some(player) = player else { continue };
        (seen.fired, seen.late) = (count(player.sender.fire_edges), count(player.sender.late));
        // Snaps still unsorted at the end: a desync unless a late command was near.
        let near = seen.pending.iter().filter(|&&at| seen.late_turn.is_some_and(|late| late.abs_diff(at) <= 60)).count();
        (seen.late_snaps, seen.snaps) = (seen.late_snaps + count(near), seen.snaps + count(seen.pending.len() - near));
    }
    let wall = begun.elapsed().as_secs_f64();
    let line: Vec<String> = out.iter().enumerate().map(|(i, o)| match &o.refusal {
        Some(why) => format!("p{} REFUSED: {why}", i + 1),
        None => format!("p{} joined team {} | fault {} | {} turns, alive {} | moved {:.1} m | fire edges {} | snaps {} | corrected {:.2} m | late commands {} | snaps after a late command {}",
            i + 1, o.team, o.fault.as_deref().unwrap_or("none"), o.turns, o.alive, o.moved, o.fired, o.snaps, o.corrected, o.late, o.late_snaps),
    }).collect();
    println!("JOINALL {entry} | loaded {loaded:.1} s, played {wall:.1} s | {}", line.join(" | "));
    let there = server.stats().len();
    drop(players);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
    for (i, o) in out.iter().enumerate() {
        assert!(o.refusal.is_none(), "{entry} p{}: refused: {:?}", i + 1, o.refusal);
        assert!(o.fault.is_none(), "{entry} p{}: fault: {:?}", i + 1, o.fault);
        assert!(o.turns >= ticks, "{entry} p{}: {} of {ticks} turns", i + 1, o.turns);
        assert_eq!(o.snaps, 0, "{entry} p{}: prediction snapped", i + 1);
    }
    // A player the server let go can still play on against the last state it sent, and show no fault.
    assert_eq!(there, out.len(), "{entry}: players the server still has at the end");
}

/// The bot table with players: one 2005 battle on the in-process stepped server with `BFE_TABLE_PLAYERS` (16)
/// scripted players joined to both sides, who walk, turn, strafe, fire and jump the whole battle, so the bots hear
/// and see moving people as on a busy server. BFE_SWBF2_PREPARED, BFE_MISSION (`map:era:mode`), BFE_MISSION_AI
/// (classic or enhanced), BFE_MISSION_TIER (easy, medium or hard), BFE_MISSION_SEED, BFE_MISSION_TICKS (72,000).
/// Prints a MISSION line with the result and a BOTSTATES line with the AI's counted cost, as the missions harness
/// does, so the table's tools read both.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_battle_with_scripted_players_for_the_bot_table() {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let mission = std::env::var("BFE_MISSION").expect("BFE_MISSION is map:era:mode");
    let entry = format!("swbf2/{mission}");
    let ai = std::env::var("BFE_MISSION_AI").unwrap_or("classic".into());
    let tier = std::env::var("BFE_MISSION_TIER").unwrap_or("medium".into());
    let seed: u32 = std::env::var("BFE_MISSION_SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let ticks: u32 = std::env::var("BFE_MISSION_TICKS").ok().and_then(|n| n.parse().ok()).unwrap_or(72_000);
    let players: usize = std::env::var("BFE_TABLE_PLAYERS").ok().and_then(|n| n.parse().ok()).unwrap_or(16);
    let mut query = bfe_server::config::query_for_rotation(&entry, &ai).unwrap().replace("seed=1", &format!("seed={seed}"));
    if tier != "medium" { query.push_str(&format!("&tier={tier}")); }
    let host = bfe_server::world_worker::NativeWorldHost::load_battle(&root, GameFamily::Swbf2, &query, 1, bfe_test_gate::OPEN).unwrap();
    assert!(!host.has_space(), "a ground battle");
    let mut battle = SteppedBattle { host, now: 1000., clients: Vec::new(), taping: Default::default() };
    let kit = LightKit::load(&root, &entry, &ai);
    for i in 0..players {
        battle.join_light(&kit, &format!("p{i}"), 40. + (i % 4) as f64 * 20.);
    }
    let mut states = bfe_sim::host::bot_states::BotStates::default();
    let (mut outcome, mut alive, mut moved) = (String::new(), 0u32, 0.0);
    let mut last: Vec<Option<[f64; 3]>> = vec![None; players];
    for tick in 1..=ticks {
        battle.step(|i, _| {
            let phase = (tick + 37 * i as u32) % 400;
            let mut held = 1u32 << ClientHeld::Forward as u8;
            if (100..160).contains(&phase) { held |= 1 << ClientHeld::Left as u8; }
            if (200..260).contains(&phase) { held |= 1 << ClientHeld::Right as u8; }
            let mut command = ClientCommand { held, ..Default::default() };
            if tick % 15 == i as u32 % 15 { command.primary_count = 1; }
            if phase == 300 { command.actions |= 1 << ClientAction::Jump as u8; }
            (command, ClientLook { x: if (tick + i as u32).is_multiple_of(3) { 4. } else { 0. }, y: 0. })
        });
        for (i, client) in battle.clients.iter_mut().enumerate() {
            let own = &client.receiver.own;
            if own.alive {
                alive += 1;
                if let Some(was) = last[i] { moved += (own.position[0] - was[0]).hypot(own.position[2] - was[2]); }
                last[i] = Some(own.position);
            } else {
                last[i] = None;
            }
            client.receiver.publications.clear();
        }
        states.sample(&battle.host.context, tick).unwrap();
        let over = battle.host.context.owned(|world| {
            let view = world.mission_view()?;
            let score = view.score();
            outcome = format!("{:?}", score.outcome);
            Some(score.over)
        });
        if matches!(over, Ok(Some(true))) {
            println!("MISSION {{\"mission\":{mission:?},\"seed\":{seed},\"ticks\":{tick},\"outcome\":{outcome:?},\"players\":{players},\"playerTicksAlive\":{alive},\"playerMetres\":{moved:.0}}}");
            println!("BOTSTATES {{\"mission\":{mission:?},\"seed\":{seed},\"ticks\":{tick},\"account\":{}}}", states.json());
            return;
        }
    }
    println!("MISSION {{\"mission\":{mission:?},\"seed\":{seed},\"ticks\":{ticks},\"outcome\":{outcome:?},\"players\":{players},\"playerTicksAlive\":{alive},\"playerMetres\":{moved:.0}}}");
    println!("BOTSTATES {{\"mission\":{mission:?},\"seed\":{seed},\"ticks\":{ticks},\"account\":{}}}", states.json());
}

mod creatures;
mod flight;
mod herospawn;
mod modded;
mod poor_link;

#[test]
fn probe_soldier_truth_matches_full_unit_export_in_2004_and_2005() {
    poor_link::verify_probe_soldier_truth_matches_full_export();
}
mod poses;
mod repair;
mod saber_trail;
mod ship_pieces;
mod shipguns;
mod spacesnap;
mod stealth;
