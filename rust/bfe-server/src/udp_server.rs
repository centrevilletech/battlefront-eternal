//! UDP game server listener, client authentication, per-prefix player caps, and session routing
//! (and `WorldRouter`).

use crate::game_session::{GameSessionState, SessionAction};
use crate::udp_peer::{valid_incoming_state_payload, PeerPath, UdpPeerState};
use bfe_family::Selection;
use bfe_sim::wire::revisions::{self, Descriptor, Request};
use bfe_transport::connection::{Closed, Lane};
use bfe_transport::crypto::{Identity, RetryTokens};
use bfe_transport::layout::{close_code, network_contract};
use bfe_transport::server::{
    normalize_socket_addr, valid_peer_ip, AdmitDecision, ClientInfo,
    ServerEndpoint, ServerSink,
};
use bfe_transport::stun;
use bfe_transport::turn::{TurnClient, TurnEvent, TurnState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum UDP datagram buffer length read on the game port (`1500` bytes Ethernet MTU).
/// Any `BFE-UDP/1` datagram exceeding `PACKET_MAX_BYTES` (`1200` bytes) is rejected before parsing
/// (and `crates/bfe-transport/src/server.rs`).
const MAX_PACKET: usize = 1500;
// Give the battle clock a turn even when a socket always has more data.
const GAME_PACKETS_PER_TICK: usize = 256;
const RELAY_PACKETS_PER_TICK: usize = 32;

/// Signaling candidate descriptor (`hostCandidates` and `parseCandidates`).
///
/// Why `kind` is optional:
/// Direct LAN / configured host entries carry `kind: Some("host")`, STUN bindings carry
/// `kind: Some("srflx")`, and raw operator or client candidates omit `kind` when unspecified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateEntry {
    /// IPv4 or IPv6 literal address (`"203.0.113.10"` or `"2001:db8::1"`).
    pub address: String,
    /// UDP port in `1..=65535`.
    pub port: u16,
    /// Candidate type (`"host"`, `"srflx"`, or `"relay"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Discovered STUN reflexive addresses per IP family (`this.reflexive`).
///
/// Tracks IPv4 and IPv6 public NAT mappings independently so dual-stack servers advertise both
/// `srflx` candidates to the master coordinator (`candidates()`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReflexiveMap {
    /// Public IPv4 `srflx` mapping discovered via STUN (`0x0001`), if reachable.
    pub ipv4: Option<CandidateEntry>,
    /// Public IPv6 `srflx` mapping discovered via STUN (`0x0001`), if reachable.
    pub ipv6: Option<CandidateEntry>,
}

/// Paired transport peer state (`UdpPeer`) and game session state
/// (`GameSession`) for one connected player.
///
/// Keeping `UdpPeerState` and `GameSessionState` paired by 64-hex Ed25519 identity mirrors
/// `peers.set(id, peer)` + `sessions.set(id, session)` and `src/game-session.js`.
pub struct ConnectedPeer {
    /// Per-peer `BFE-UDP/1` token bucket, congestion watermark, and `NetMetrics` tracker.
    pub peer: UdpPeerState,
    pub(crate) controls: crate::local_moderation::Participant,
    /// Per-peer input/control rate limiters, ping/pong RTT tracker, and 15 s silence timer.
    pub session: GameSessionState,
    /// The last edge-results message sent and when, so a repeat of it is not queued again at once.
    last_edges: Option<(Vec<u8>, f64)>,
    /// Superseding messages not queued because the reliable lane was backed up, or repeated.
    pub superseded: u64,
    /// Set for a peer admitted to sit the battle out (`"missing-content"` or
    /// `"content-mismatch"`): it has chat and the lobby scoreboard, no world.
    pub watching: bool,
    pub sitting_out: Option<&'static str>,
    /// Its team (number and name) and score, while the operator looks ([`UdpGameServer::standings_wanted`]).
    pub(crate) standing: Option<(u8, String, crate::players::Tally)>,
}

/// Reliable bytes pending for a player above which superseding messages wait (see
/// [`UdpGameServer::send_superseding`]).
const SUPERSEDING_BACKLOG_BYTES: usize = 8_192;

/// Private input supplied by the server at authenticated admission. Never
/// serialize this value or include it in diagnostics for a world event.
#[derive(Clone)]
pub struct AdmissionSeed(pub(crate) [u8; 32]);

impl std::fmt::Debug for AdmissionSeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdmissionSeed([redacted])")
    }
}

/// Events emitted by [`UdpGameServer::poll`] for the world loop (`WorldRouter`).
#[derive(Clone, Debug)]
pub enum WorldPeerEvent {
    /// A client completed the `BFE-UDP/1` handshake and was admitted (`admitSession`).
    Joined {
        seed: AdmissionSeed,
        id: String,
        name: String,
        address: String,
        prefix: String,
        path: PeerPath,
        /// A 2005 match's plan with this client: what its input packets may
        /// carry, as its sender decides by the same plan. None in a 2004 battle.
        plan: Option<revisions::Plan>,
        spectator: bool,
    },
    /// A client admitted to sit the battle out: it lacks the active map's
    /// content. Only a server whose rotation includes the 2005 game does this.
    SatOut {
        id: String,
        name: String,
        reason: &'static str,
    },
    /// A client session closed or was evicted (`peer.once("closed", ...)`).
    Left {
        id: String,
    },
    /// A client called the `start` RPC (`m.method === "start"`).
    Start {
        id: String,
        call_id: Option<Value>,
        args: Value,
    },
    /// A client submitted a chat message (`m.type === "chat"`).
    Chat {
        id: String,
        text: String,
        team: bool,
    },
    /// A client submitted a 2005 versioned reliable record (`m.type === "record"`).
    Record {
        id: String,
        kind: u8,
        revision: u16,
        body: Value,
    },
    /// A client acknowledged reliable entity-edge results (`entity-edge-ack`, on `events`, or as text on
    /// `state` from a client up to Preview 395).
    EdgeAck {
        id: String,
        message: Value,
    },
    /// A client sent a validated, rate-limited `BNI1` or `BNA1` binary datagram (`GameSession.binary`).
    Input {
        id: String,
        bytes: Vec<u8>,
    },
    /// A client requested or requires a snapshot delta baseline reset (`resync`).
    Resync {
        id: String,
    },
}

/// What became of a relay allocation opened with [`UdpGameServer::open_relay`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayEvent {
    /// The relayed address is allocated and the player's addresses are permitted.
    Ready { peer_id: String, relayed: SocketAddr },
    /// The allocation failed or expired; it is gone.
    Failed { peer_id: String, reason: String },
}

/// Peer addresses one relay allocation may carry at once (see `Relays::route`).
const ROUTES_PER_RELAY: usize = 8;

/// One player's TURN allocation. Each has its own UDP socket: a TURN server tells allocations
/// apart by the client's address and port, so one game socket could hold only one.
struct RelayAllocation {
    peer_id: String,
    socket: UdpSocket,
    turn: TurnClient,
}

/// The relay allocations, and which peer addresses currently reach the game through which one.
/// A peer address is routed through a relay from the moment a packet arrives from it through
/// that relay until one arrives from it directly (the last path heard from wins, as for direct
/// path changes).
#[derive(Default)]
struct Relays {
    local_tunnel: bool,
    allocations: HashMap<u32, RelayAllocation>,
    next_id: u32,
    routes: HashMap<SocketAddr, u32>,
    events: Vec<RelayEvent>,
    buf: Vec<u8>,
}

impl Relays {
    fn via_tunnel(&self, address: SocketAddr) -> bool {
        self.local_tunnel && matches!(normalize_socket_addr(address).ip(), IpAddr::V4(ip) if ip.is_loopback())
    }

    /// Sends a game datagram to `to`: through its relay when it is routed through one.
    fn send(&mut self, socket: &UdpSocket, bytes: &[u8], to: SocketAddr, now_ms: f64) {
        if !self.routes.is_empty() {
            if let Some(id) = self.routes.get(&normalize_socket_addr(to)) {
                if let Some(relay) = self.allocations.get_mut(id) {
                    if relay.turn.send_to(to, bytes, &mut self.buf, now_ms) {
                        crate::sockets::send_to(&relay.socket, &self.buf, relay.turn.server());
                    }
                    return;
                }
            }
        }
        if !self.local_tunnel || self.via_tunnel(to) {
            crate::sockets::send_to(socket, bytes, to);
        }
    }

    /// Routes `peer` through allocation `id`. A player's packets arrive from a few addresses at
    /// most; one allocation keeps at most [`ROUTES_PER_RELAY`], dropping its others for a new one.
    fn route(&mut self, peer: SocketAddr, id: u32) {
        if self.routes.get(&peer) == Some(&id) {
            return;
        }
        if self.routes.values().filter(|routed| **routed == id).count() >= ROUTES_PER_RELAY {
            self.routes.retain(|_, routed| *routed != id);
        }
        self.routes.insert(peer, id);
    }

    fn find(&self, peer_id: &str) -> Option<u32> {
        self.allocations.iter().find(|(_, r)| r.peer_id == peer_id).map(|(id, _)| *id)
    }

    /// Sends what each allocation has queued and collects its events; failed ones are removed.
    fn pump(&mut self, now_ms: f64) {
        let mut failed = Vec::new();
        for (id, relay) in &mut self.allocations {
            relay.turn.poll(now_ms);
            let server = relay.turn.server();
            for packet in relay.turn.transmit() {
                crate::sockets::send_to(&relay.socket, &packet, server);
            }
            for event in relay.turn.events() {
                self.events.push(match event {
                    TurnEvent::Ready { relayed, .. } => RelayEvent::Ready { peer_id: relay.peer_id.clone(), relayed },
                    TurnEvent::Failed(reason) => RelayEvent::Failed { peer_id: relay.peer_id.clone(), reason },
                });
            }
            if relay.turn.state() == TurnState::Failed {
                failed.push(*id);
            }
        }
        for id in failed {
            self.remove(id);
        }
    }

    /// Releases an allocation (a Refresh with lifetime 0) and forgets its routes.
    fn remove(&mut self, id: u32) {
        if let Some(mut relay) = self.allocations.remove(&id) {
            relay.turn.close();
            let server = relay.turn.server();
            for packet in relay.turn.transmit() {
                crate::sockets::send_to(&relay.socket, &packet, server);
            }
        }
        self.routes.retain(|_, routed| *routed != id);
    }
}

/// `ServerSink` implementation used when flushing outbound packets or closing a session outside `poll()`.
///
/// Admission and message callbacks are no-ops because no inbound datagrams are fed through
/// `SendOnlySink`. Closes are kept: the transport's idle timeout can fire inside `flush()`, and it
/// reports each close once, so `poll()` retires those players later.
struct SendOnlySink<'a> {
    socket: &'a UdpSocket,
    relays: &'a mut Relays,
    closed: &'a mut Vec<u32>,
    now_ms: f64,
}

impl ServerSink for SendOnlySink<'_> {
    fn send_packet(&mut self, bytes: &[u8], to: SocketAddr) {
        self.relays.send(self.socket, bytes, to, self.now_ms);
    }

    fn on_hello(&mut self) -> Value {
        Value::Null
    }

    fn on_admit(&mut self, _client: &ClientInfo, _remote: SocketAddr) -> AdmitDecision {
        AdmitDecision::reject(close_code::REJECTED as u64, "unavailable")
    }

    fn on_session(&mut self, _session_id: u32, _client: &ClientInfo, _remote: SocketAddr, _rtt: f64) {}

    fn on_message(&mut self, _session_id: u32, _lane: Lane, _text: bool, _bytes: &[u8]) {}

    fn on_path(&mut self, _session_id: u32, _new_path: SocketAddr, _old_path: SocketAddr) {}

    fn on_close(&mut self, session_id: u32, _closed: Closed) {
        self.closed.push(session_id);
    }
}

/// `ServerSink` implementation used during [`UdpGameServer::poll`] to collect newly admitted
/// sessions, incoming lane messages, path migrations, and closed sessions from `ServerEndpoint`.
#[derive(Default)]
struct MessageBudget {
    messages: usize,
    bytes: usize,
    refused: bool,
}

struct PollSink<'a, F: FnMut(&str) -> bool> {
    socket: &'a UdpSocket,
    relays: &'a mut Relays,
    bindings: &'a mut Bindings,
    now_ms: f64,
    content: &'a str,
    fingerprint: &'a str,
    /// The running 2004 battle's play digest and its parts (`fingerprint::play::hello_field`), or what
    /// a 2005 match's copy tells of itself (`fingerprint::compare::describe`); None when neither is known.
    play: Option<&'a Value>,
    /// The active 2005 match; None while a 2004 battle runs.
    descriptor: Option<&'a Descriptor>,
    max_players: usize,
    active_players: usize,
    // On external servers an authenticated rejoin can replace a stalled route.
    existing: Option<&'a HashMap<String, ConnectedPeer>>,
    active_spectators: usize,
    world_spectators: bool,
    /// The password a joining player must give, when the server has one.
    password: Option<&'a crate::config::Password>,
    /// The mod whose map the battle is on, as a player is told it (`UdpGameServer::battle_mod`).
    battle_mod: Option<&'a str>,
    is_banned: &'a mut F,
    access: &'a crate::trust::Access,
    room: &'a mut crate::local_moderation::Room,
    ordinary_players: usize,
    admitted: Vec<(u32, ClientInfo, SocketAddr, f64, Option<&'static str>)>,
    messages: Vec<(u32, Lane, bool, Vec<u8>)>,
    message_budget: HashMap<u32, MessageBudget>,
    paths: Vec<(u32, SocketAddr)>,
    closed: Vec<u32>,
}

/// A refusal with the transport's REJECTED close code (a wire field: it keeps the transport's width).
fn refused(reason: &str) -> AdmitDecision {
    AdmitDecision::reject(close_code::REJECTED as u64, reason)
}

/// The refusal a player sees joining a server with a password without giving one.
pub const NEEDS_PASSWORD: &str = "This server needs a password.";
/// The refusal a player sees giving a password that is not the server's.
pub const WRONG_PASSWORD: &str = "Wrong password.";
/// The answer to a password check (a hello with `"check": true`) whose password is right: the
/// check is closed with it, never admitted.
pub const PASSWORD_ACCEPTED: &str = "Password accepted.";

/// The refusal a player sees when their game and this server differ: which side is out of date and
/// what to do. A client of the same version whose game data differs is told so.
pub fn version_refusal(protocol: usize, profile: &str, simulation: &str) -> String {
    let number = |sim: &str| sim.strip_prefix("bfe-sim-").and_then(|n| n.parse::<u64>().ok());
    let ours = number(network_contract::SIMULATION).unwrap_or(0);
    let theirs = number(simulation);
    let older = if protocol != network_contract::PROTOCOL {
        Some(protocol < network_contract::PROTOCOL)
    } else if simulation != network_contract::SIMULATION {
        theirs.map(|n| n < ours)
    } else if profile != network_contract::PROFILE {
        None
    } else {
        return data_refusal(&Value::Null, None);
    };
    let versions = match theirs {
        Some(n) if n != ours => format!(" (your game: simulation {n}, this server: {ours})"),
        _ => String::new(),
    };
    match older {
        Some(true) => format!(
            "Your game is older than this server{versions}. Update Battlefront Eternal to join."
        ),
        Some(false) => format!(
            "This server runs an older version of Battlefront Eternal{versions}. \
             It can be joined once the server updates."
        ),
        None => format!("Your game and this server are different versions{versions}."),
    }
}

/// Whether a 2004 hello's play digest (`play.digest`, sent by clients of this version) is the
/// running battle's (`play`).
pub fn plays_same(hello: &Value, play: Option<&Value>) -> bool {
    let theirs = hello.get("play").and_then(|p| p.get("digest")).and_then(Value::as_str);
    let ours = play.and_then(|p| p.get("digest")).and_then(Value::as_str);
    matches!((theirs, ours), (Some(a), Some(b)) if a == b)
}

/// The longest refusal a client shows whole: the transport carries the first 200 bytes.
pub const MAX_REFUSAL: usize = 200;

/// The refusal of a player of the same version whose 2004 game data differs from the running
/// battle's. A client that sent its play digest is told which parts of the battle differ and
/// to update first; copies that still differ are different releases of the game (a disc copy
/// without its last official update plays other numbers). A client that sent none (an
/// earlier version, which also refuses a copy in another language) is told to update.
pub fn data_refusal(hello: &Value, play: Option<&Value>) -> String {
    const LEGACY: &str = "Your game data differs from this server's. Update Battlefront Eternal: newer versions also \
                          join with a copy of the game in another language. A disc copy needs the game's update 1.2.";
    let (Some(theirs), Some(ours)) = (hello.get("play"), play) else { return LEGACY.to_string() };
    let parts = bfe_content_admission::fingerprint::play::differing(
        ours.get("parts").unwrap_or(&Value::Null),
        theirs.get("parts"),
    );
    let tell = |what: &str| {
        format!(
            "Your game differs from this server's{what}. Update Battlefront Eternal, then join again. A disc copy \
             needs the game's update 1.2."
        )
    };
    let named = match parts.as_slice() {
        [] => String::new(),
        [one] => format!(" in its {one}"),
        [rest @ .., last] => format!(" in its {} and {last}", rest.join(", ")),
    };
    let text = tell(&named);
    if text.len() <= MAX_REFUSAL { text } else { tell("") }
}

/// The refusal of a player whose game data differs from a battle on a mod's map: the mod's
/// name, version and authors (`credit`), and what to do.
pub fn mod_refusal(credit: &str) -> String {
    format!(
        "This battle is on a map from the mod {credit}. Your game does not have that mod in the server's \
         version. Get it from the server's Mods, then join again."
    )
}

/// The `match` announcement of the next battle: `query` and `delayMs`, as released for
/// both games (a 2005 battle's query names its game).
pub fn match_event(query: &str, delay_ms: u64) -> Value {
    json!({ "type": "match", "query": query, "delayMs": delay_ms })
}

/// The refusal of a client whose discovery described a match that has ended.
pub const MATCH_CHANGED: &str = "match-changed";

/// Whether a client asks to sit a 2004 battle out: a client of this build
/// that has not prepared the 2004 game says so (`"sitOut": true`, which no
/// released client sends), and the battle admits it with no world, as a 2005
/// match admits a client without its map. Every other hello is decided as
/// released.
pub fn asks_to_sit_out(hello: &Value) -> bool {
    hello.get("sitOut") == Some(&Value::Bool(true))
}

/// Whether an admitted client sits the battle out, and why. A 2005 match
/// sits out every client without its verified digest (an operator's content
/// label never stands for it); a 2004 battle only a client that asked to (it
/// refuses content that differs, as released).
pub fn sit_out(hello: &Value, fingerprint: &str, swbf2: bool) -> Option<&'static str> {
    if !swbf2 { return asks_to_sit_out(hello).then_some("missing-content"); }
    match hello.get("content") {
        Some(Value::String(c)) if c == fingerprint => None,
        Some(Value::Null) | None => Some("missing-content"),
        Some(_) => Some("content-mismatch"),
    }
}

impl<F: FnMut(&str) -> bool> PollSink<'_, F> {
    // Only reclaim a slot of the same role. All admission checks still run.
    fn replaces_slot(&self, client: &ClientInfo) -> bool {
        self.existing.and_then(|peers| peers.get(&client.id_hex))
            .is_some_and(|p| p.watching == client.hello.get("spectate").is_some())
    }
}

impl<F: FnMut(&str) -> bool> ServerSink for PollSink<'_, F> {
    fn send_packet(&mut self, bytes: &[u8], to: SocketAddr) {
        self.relays.send(self.socket, bytes, to, self.now_ms);
    }

    /// Builds the server handshake `hello` payload (`server.hello` in `startUdpServer`).
    ///
    /// Includes only the compact version/digest fields (`protocol`, `profile`, `simulation`, `content`,
    /// `fingerprint`) so the encrypted `RESPONSE` packet stays well below the 1200-byte UDP MTU.
    fn on_hello(&mut self) -> Value {
        let mut hello = json!({
            "protocol": network_contract::PROTOCOL,
            "profile": network_contract::PROFILE,
            "simulation": network_contract::SIMULATION,
            "content": self.content,
            "fingerprint": self.fingerprint,
        });
        // A 2005 match names itself and its record table, and its content is
        // its verified digest, so an operator's label of any length never
        // enters its signed answer. A 2004 hello keeps its keys and values.
        if let (Some(descriptor), Some(object)) = (self.descriptor, hello.as_object_mut()) {
            object.insert("content".into(), Value::from(self.fingerprint));
            object.insert("battle".into(), descriptor.json());
            // A client whose digest differs reads here which side must act, and on what.
            if let Some(data) = self.play { object.insert("data".into(), data.clone()); }
        }
        hello
    }

    /// Evaluates handshake admission policy, after the transport's session and per-network limits:
    /// 1. Wire compatibility (`protocol`, `profile`, `simulation`), and for a 2004 battle the content digest
    ///    unless the client asks to sit out (`close_code::VERSION`).
    /// 2. The password, when the server has one, and a password check, answered and never admitted.
    /// 3. Local and global ban check (`close_code::REJECTED`, `"You are banned from this server."`).
    /// 4. Spectator view and slots, or player capacity (`close_code::REJECTED`, `"The server is full."`).
    /// 5. A 2005 battle: the match the client names and the record revisions it reads.
    fn on_admit(&mut self, client: &ClientInfo, remote: SocketAddr) -> AdmitDecision {
        let hello = &client.hello;
        let hello_protocol = hello.get("protocol").and_then(Value::as_u64).unwrap_or(0) as usize;
        let hello_profile = hello
            .get("profile")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let hello_sim = hello
            .get("simulation")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let hello_content = hello
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = hello_protocol == network_contract::PROTOCOL
            && hello_profile == network_contract::PROFILE
            && hello_sim == network_contract::SIMULATION;
        let swbf1 = self.descriptor.is_none();
        // A 2004 client of this version also sends its play digest: its copy plays this battle
        // when that matches, whatever its released digest (a copy in another language).
        let plays = swbf1 && plays_same(hello, self.play);
        let content = hello_content == self.fingerprint || hello_content == self.content || plays;
        if swbf1 {
            // A 2004 battle admits as released, on any rotation, and a
            // client of this version that asks to sit it out in that role.
            // Reject clients running a mismatched wire protocol, snapshot profile, simulation build, or content pack.
            if !version || !content && !asks_to_sit_out(hello) {
                // Earlier games show this text as it is, so it says which side is out of date;
                // a battle on a mod's map names the mod a player of this version lacks; data that
                // differs says what to do about it.
                let reason = match self.battle_mod.filter(|_| version) {
                    Some(credit) => mod_refusal(credit),
                    None if version => data_refusal(hello, self.play),
                    None => version_refusal(hello_protocol, hello_profile, hello_sim),
                };
                return AdmitDecision::reject(close_code::VERSION as u64, &reason);
            }
        } else if !version {
            let reason = version_refusal(hello_protocol, hello_profile, hello_sim);
            return AdmitDecision::reject(close_code::VERSION as u64, &reason);
        }
        // TURN delivers the remote peer address here, just as the direct path does.
        if self.room.rules.blocked(remote.ip(), crate::players::now_seconds()) {
            return refused("This network is temporarily blocked by the operator.");
        }
        // A server with a password admits only a player who gives it (the hello's `password`, sealed in
        // the handshake). A game that sends none, a released one included, is told what is needed.
        if let Some(password) = self.password {
            // All loopback aliases share the same hold. Never trust a forwarded client IP.
            let network = if self.relays.via_tunnel(remote) { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { remote.ip() };
            match hello.get("password").and_then(Value::as_str) {
                None => return refused(NEEDS_PASSWORD),
                Some(given) if !self.room.password(network, self.now_ms, || password.matches(given)) => return refused(WRONG_PASSWORD),
                Some(_) => {}
            }
        }
        // A password check (the client asks before it loads, only of a server that says it is
        // locked) is answered here and closed, never admitted: it holds no slot, starts no session
        // and leaves nothing behind; the hello it came in was sealed in the handshake like any join's.
        if hello.get("check") == Some(&Value::Bool(true)) {
            return refused(PASSWORD_ACCEPTED);
        }
        // Reject locally or globally banned Ed25519 player identities (`isBanned(client.id)`).
        if (self.is_banned)(&client.id_hex) {
            return AdmitDecision::reject(
                close_code::REJECTED as u64,
                "You are banned from this server.",
            );
        }
        if let Some(reason) = self.access.refusal(&client.id_hex, false, crate::bans::now()) {
            return refused(reason.message());
        }
        // Reject new joins once active player count reaches `maxPlayers` (`peers.size >= maxPlayers`).
        if let Some(request) = hello.get("spectate") {
            match request.as_str() {
                Some("world") if !self.world_spectators => return refused("This server allows only scoreboard spectators."),
                Some("world") if !self.room.rules.viewer(&client.id_hex) => return refused("Live view is limited to approved observers. Choose the scoreboard."),
                Some("world" | "scores") => {}
                _ => return refused("Unknown spectator view."),
            }
            if self.active_spectators >= 8 && !self.replaces_slot(client) { return refused("The spectator slots are full."); }
        } else if self.active_players >= self.max_players && !self.replaces_slot(client) {
            return AdmitDecision::reject(close_code::REJECTED as u64, "The server is full.");
        } else if self.room.rules.slot_reserved(&client.id_hex, self.ordinary_players, self.max_players) && !self.replaces_slot(client) {
            return refused("Remaining slots are reserved for local moderators.");
        }
        // A 2005 client names the match discovery described and the record
        // revisions it reads. Any other match, including another match of the
        // same selection, has ended: discovery is stale. A required record
        // the client cannot read refuses this match alone, as a version.
        if let Some(descriptor) = self.descriptor {
            let request = match hello.get("battle").map(Request::read) {
                None => return AdmitDecision::reject(close_code::REJECTED as u64, MATCH_CHANGED),
                Some(Err(error)) => return AdmitDecision::reject(close_code::PROTOCOL as u64, error),
                Some(Ok(request)) => request,
            };
            if !request.names(descriptor) {
                return AdmitDecision::reject(close_code::REJECTED as u64, MATCH_CHANGED);
            }
            if let Err(unreadable) = revisions::check(&descriptor.records, &request.supports) {
                return AdmitDecision::reject(close_code::VERSION as u64, unreadable.text());
            }
        }
        AdmitDecision::accept()
    }

    fn on_session(&mut self, session_id: u32, client: &ClientInfo, remote: SocketAddr, rtt: f64) {
        let mut reason = sit_out(&client.hello, self.fingerprint, self.descriptor.is_some());
        if let Some(view) = client.hello.get("spectate") {
            if !self.replaces_slot(client) { self.active_spectators += 1; }
            if view == "scores" || reason.is_some() { reason = Some("spectator"); }
        } else if !self.replaces_slot(client) {
            self.active_players += 1;
            if !self.room.rules.admin(&client.id_hex) { self.ordinary_players += 1; }
        }
        self.admitted.push((session_id, client.clone(), remote, rtt, reason));
    }

    fn on_message(&mut self, session_id: u32, lane: Lane, text: bool, bytes: &[u8]) {
        let budget = self.message_budget.entry(session_id).or_default();
        if budget.messages >= 256 || bytes.len() > 2 * 1024 * 1024 - budget.bytes {
            budget.refused = true;
        }
        if budget.refused { return; }
        budget.messages += 1;
        budget.bytes += bytes.len();
        self.messages
            .push((session_id, lane, text, bytes.to_vec()));
    }

    fn on_path(&mut self, session_id: u32, new_path: SocketAddr, _old_path: SocketAddr) {
        self.paths.push((session_id, new_path));
    }

    fn on_close(&mut self, session_id: u32, _closed: Closed) {
        self.closed.push(session_id);
    }

    fn on_stun_response(&mut self, msg: &stun::StunMessage<'_>, _from: SocketAddr) {
        self.bindings.answer(msg);
    }
}

/// STUN Binding requests sent from the game socket and their answers, which arrive through
/// [`UdpGameServer::poll`] like every other datagram (nothing else may read the game socket).
#[derive(Default)]
struct Bindings {
    pending: Vec<[u8; 12]>,
    answers: Vec<([u8; 12], SocketAddr)>,
}

impl Bindings {
    fn answer(&mut self, msg: &stun::StunMessage<'_>) {
        if msg.klass != stun::class::SUCCESS {
            return;
        }
        if let Some(i) = self.pending.iter().position(|tx| *tx == msg.transaction) {
            self.pending.swap_remove(i);
            if let Some(mapped) = msg.mapped_address() {
                self.answers.push((msg.transaction, normalize_socket_addr(mapped)));
            }
        }
    }
}

/// Authoritative UDP game port server (`export async function startUdpServer`).
/// Authoritative UDP game server porting `createUdpServer(options)`.
pub struct UdpGameServer {
    /// Non-blocking dual-stack UDP socket bound to the game port (`18451`).
    socket: UdpSocket,
    /// Actual bound UDP port (`bound.port`).
    pub port: u16,
    /// Bound socket address family (`"IPv6"` dual-stack or `"IPv4"` fallback).
    pub family: &'static str,
    /// Underlying `BFE-UDP/1` transport server endpoint (`bfe_transport::server::ServerEndpoint`).
    pub endpoint: ServerEndpoint,
    /// Connected players keyed by 64-hex Ed25519 identity (`peers` map).
    pub peers: HashMap<String, ConnectedPeer>,
    /// Set under the same lock as admission, only for a graceful idle shutdown.
    closing_for_update: bool,
    pub(crate) lobby: crate::lobby_ping::Lobby,
    pub(crate) recent: crate::review::Recent,
    pub(crate) access: crate::trust::Access,
    removed_by_policy: Vec<String>,
    /// Reverse lookup from `ServerEndpoint` session ID (`u32`) to 64-hex player identity.
    pub by_session: HashMap<u32, String>,
    /// Active session count per IPv4 `/32` or IPv6 `/64` prefix (`byPrefix`).
    pub by_prefix: HashMap<String, usize>,
    /// Maximum simultaneous players allowed on the server (`maxPlayers`).
    pub max_players: usize,
    /// The password a joining player must give (`password` in the config); none: anyone may join.
    pub password: Option<crate::config::Password>,
    pub world_spectators: bool,
    /// Maximum simultaneous sessions allowed from one network prefix (`maxPlayersPerAddress`).
    pub max_players_per_address: usize,
    /// Per-client outbound `state` lane token-bucket rate in bytes/sec (`stateBytesPerSecond`).
    pub state_bytes_per_second: usize,
    /// Content identifier string advertised in the handshake `hello`.
    pub content: String,
    /// `bfe-content-sha256-...` digest verified during `on_admit`.
    pub fingerprint: String,
    /// The running 2004 battle's play digest and parts: a client of this version whose released
    /// digest differs (another language's copy) is admitted when this matches. For a 2005 match, what the
    /// signed answer tells of the server's copy (`fingerprint::compare::describe`).
    pub play: Option<Value>,
    /// The mod whose map the running battle is on, as a player is told it (name, version,
    /// authors); a player of this version whose data differs is refused with it named.
    pub battle_mod: Option<String>,
    /// The active battle's game and mode, as its hellos and announcements name it.
    pub battle: Selection,
    /// The active 2005 match, named in its signed hello; None for a 2004 battle.
    pub descriptor: Option<Descriptor>,
    /// The announced next battle (`query`, deadline in `now_ms` time) once this battle has
    /// ended: players who join during the end table are told it too, so they follow it.
    pub pending_match: Option<(String, f64, Option<bfe_online::scenario::Labels>)>,
    /// The announced battle is the one running on this port: it started on the handed-over port
    /// before the service cleared the announcement (it waits for the online registration to name
    /// the new battle). `/info` may still name it as the next one; a player who joins is
    /// welcomed to it.
    pub announced_running: bool,
    /// Who the ended battle's results wait for (`next_battle`); None while a battle runs.
    pub next_battle: Option<crate::next_battle::Tally>,
    /// The players of the ended battle are voting for the next one (`crate::vote`).
    pub voting: bool,
    /// When the operator last asked who plays: the score table is read for him only then.
    stats_asked: Option<f64>,
    /// Sessions the transport closed during a flush or an explicit close (see `SendOnlySink`).
    closed_outside_poll: Vec<u32>,
    /// Monotonic start instant for `now_ms()` (`performance.now()`).
    start_instant: Instant,
    /// Reusable 1500-byte UDP receive buffer.
    recv_buf: [u8; MAX_PACKET],
    /// TURN allocations for players who reach this server through a relay.
    relays: Relays,
    /// Reflexive address queries in flight on the game socket.
    bindings: Bindings,
    /// Completed `poll` calls, so a waiting caller knows answers can arrive.
    polls: u64,
    /// What each source address may send in either game.
    pub inbound: crate::inbound::Inbound,
    pub(crate) room: crate::local_moderation::Room,
}

impl UdpGameServer {
    /// Binds the UDP game server socket (`startUdpServer` and `attachNetwork`).
    ///
    /// Computes `maxSessions = (maxPlayers * 2 + 32).max(32)` matching
    /// `Math.max(32, (config.maxPlayers ?? 64) * 2 + 32)` in `src/main.js` so transport session
    /// slots have headroom for concurrent reconnects and handshakes while `maxPlayers` caps admitted
    /// players.
    #[allow(clippy::too_many_arguments)]
    /// Binds a non-blocking dual-stack UDP socket (`[::]:port` with `IPV6_V6ONLY = 0`, falling back
    /// to `0.0.0.0:port` when IPv6 is disabled on the host) and initializes `bfe_transport::Server`,
    /// porting `createUdpServer(options)`.
    pub fn bind(
        port: u16,
        bind_host: Option<&str>,
        identity: Identity,
        max_players: usize,
        max_players_per_address: usize,
        state_bytes_per_second: usize,
        content: String,
        fingerprint: String,
    ) -> Result<Self, String> {
        if max_players > 64 { return Err("maxPlayers exceeds the 64 battle slots".into()); }
        let (socket, family) = bind_dual_stack_udp(port, bind_host)?;
        let actual_port = socket.local_addr().map(|a| a.port()).unwrap_or(port);
        eprintln!("server UDP bound local={:?} family={family}", socket.local_addr());
        socket.set_nonblocking(true).map_err(|e| format!("game socket mode: {e}"))?;
        let retry = RetryTokens::new().map_err(|e| format!("failed to init retry tokens: {e}"))?;
        let max_sessions = (max_players * 2 + 32).max(32);
        let endpoint = ServerEndpoint::new(
            identity,
            retry,
            actual_port,
            max_sessions,
            Some(max_players_per_address),
            8.0,
        );
        Ok(Self {
            socket,
            port: actual_port,
            family,
            endpoint,
            peers: HashMap::new(),
            closing_for_update: false,
            lobby: Default::default(),
            recent: Default::default(),
            access: Default::default(),
            removed_by_policy: Vec::new(),
            by_session: HashMap::new(),
            by_prefix: HashMap::new(),
            max_players,
            password: None,
            world_spectators: false,
            max_players_per_address,
            state_bytes_per_second,
            content,
            fingerprint,
            play: None,
            battle_mod: None,
            battle: Selection::swbf1(),
            descriptor: None,
            pending_match: None,
            announced_running: false,
            next_battle: None,
            voting: false,
            stats_asked: None,
            closed_outside_poll: Vec::new(),
            start_instant: Instant::now(),
            recv_buf: [0u8; MAX_PACKET],
            relays: Relays::default(),
            bindings: Bindings::default(),
            polls: 0,
            inbound: crate::inbound::Inbound::default(),
            room: Default::default(),
        })
    }

    /// Directory construction failed before the first refresh. Leave the
    /// startup state while respecting requireFresh and verified membership.
    pub fn directory_unavailable(&mut self, config: &crate::config::ServerConfig) {
        self.access = crate::trust::Access::ready(config, "", None, None);
    }

    /// Returns the bound UDP game port (`bound.port`).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns the list of currently connected 64-hex player identities (`players: () => [...peers.keys()]`).
    pub fn player_count(&self) -> usize { self.peers.values().filter(|peer| !peer.watching).count() }

    /// Include spectators and clients still joining. Once committed, no poll can
    /// admit a late arrival while the service unregisters and closes its sockets.
    pub fn idle_for_update(&mut self, stop: bool) -> bool {
        if self.closing_for_update || !self.peers.is_empty() || self.endpoint.live_sessions() != 0 {
            return false;
        }
        self.closing_for_update = stop;
        true
    }

    pub fn players(&self) -> Vec<String> {
        self.peers.keys().cloned().collect()
    }

    // A client commits to its first successful handshake. Don't invite it to a
    // full tunnel when TURN may still work. Admission rechecks the actual identity.
    pub(crate) fn tunnel_available(&self, peer: &str) -> bool {
        let Some(limit) = self.endpoint.loopback_proxy_limit else { return false };
        self.peers.iter()
            .filter(|(id, p)| id.as_str() != peer && p.peer.path.kind == "tunnel")
            .count() < limit
    }

    pub(crate) fn tunnel_sessions(&self) -> usize {
        self.peers.values().filter(|p| p.peer.path.kind == "tunnel").count()
    }

    /// Returns direct host candidates for this socket (`export function hostCandidates`).
    pub fn candidates(&self) -> Vec<CandidateEntry> {
        if self.relays.local_tunnel { return Vec::new(); }
        let mut out = Vec::new();
        if let Ok(local) = self.socket.local_addr() {
            let ip = local.ip();
            if !ip.is_unspecified() {
                out.push(CandidateEntry {
                    address: ip.to_string(),
                    port: self.port,
                    kind: Some("host".to_string()),
                });
            }
        }
        out
    }

    /// Sends a STUN Binding request to `server` from the game socket; its answer arrives through
    /// [`Self::poll`] and is read with [`Self::binding_answer`]. At most four are in flight.
    pub fn send_binding(&mut self, server: SocketAddr) -> Option<[u8; 12]> {
        if self.relays.local_tunnel { return None; }
        let tx = stun::new_transaction().ok()?;
        if self.bindings.pending.len() >= 4 {
            self.bindings.pending.remove(0);
        }
        self.bindings.pending.push(tx);
        self.bindings.answers.retain(|(t, _)| self.bindings.pending.contains(t));
        crate::sockets::send_to(&self.socket, &stun::encode_binding_request(&tx), server);
        Some(tx)
    }

    /// The reflexive address answered to a [`Self::send_binding`] request, once it has arrived.
    pub fn binding_answer(&mut self, tx: &[u8; 12]) -> Option<SocketAddr> {
        let i = self.bindings.answers.iter().position(|(t, _)| t == tx)?;
        Some(self.bindings.answers.swap_remove(i).1)
    }

    /// Completed [`Self::poll`] calls.
    pub fn polls(&self) -> u64 {
        self.polls
    }

    /// Performs an RFC 5389 STUN Binding Request over the game port socket to discover the server's
    /// public reflexive address (`endpoint.reflexive`), reading the socket itself: only for a
    /// server whose game socket nobody polls (it drops anything else that arrives).
    pub fn reflexive(&self, server: SocketAddr, timeout: Duration) -> Result<ReflexiveMap, String> {
        if self.relays.local_tunnel { return Err("STUN disabled for relayed game port".into()); }
        let tx = stun::new_transaction().map_err(|e| e.to_string())?;
        let req = stun::encode_binding_request(&tx);
        crate::sockets::send_to(&self.socket, &req, server);
        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; 512];
        while Instant::now() < deadline {
            match crate::sockets::recv_from(&self.socket, &mut buf) {
                Ok((n, _from)) => {
                    if let Some(msg) = stun::decode_message(&buf[..n]) {
                        if msg.klass == stun::class::SUCCESS && msg.transaction == tx {
                            if let Some(mapped) = msg.mapped_address() {
                                let mut out = ReflexiveMap::default();
                                let entry = CandidateEntry {
                                    address: mapped.ip().to_string(),
                                    port: mapped.port(),
                                    kind: Some("srflx".to_string()),
                                };
                                if mapped.is_ipv4() {
                                    out.ipv4 = Some(entry);
                                } else {
                                    out.ipv6 = Some(entry);
                                }
                                return Ok(out);
                            }
                        }
                    }
                }
                Err(e)
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(ReflexiveMap::default())
    }

    /// Monotonic milliseconds elapsed since server bind (`performance.now()`).
    pub fn now_ms(&self) -> f64 {
        self.start_instant.elapsed().as_secs_f64() * 1000.0
    }

    /// Current Unix epoch time in milliseconds (`Date.now()`).
    pub fn unix_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    /// Updates the active content fingerprint on map rotation (`setBattle`).
    pub fn set_fingerprint(&mut self, fingerprint: String) {
        self.fingerprint = fingerprint;
    }

    /// The peers sitting the battle out.
    pub fn sit_out_peers(&self) -> Vec<String> {
        self.peers.iter().filter(|(_, p)| p.sitting_out.is_some()).map(|(id, _)| id.clone()).collect()
    }

    /// The active battle, on admission and at every map change: a 2005
    /// match's descriptor, or None for a 2004 battle.
    pub fn set_match(&mut self, descriptor: Option<Descriptor>) {
        self.recent = Default::default();
        self.battle = match &descriptor {
            Some(d) => Selection::swbf2(&d.mode).unwrap_or_else(Selection::swbf1),
            None => Selection::swbf1(),
        };
        self.descriptor = descriptor;
    }

    // Only the dedicated external policy changes game-socket routing. In particular,
    // ordinary "always" servers keep their existing LAN and local-host behavior.
    pub(crate) fn configure_routing(&mut self, config: &crate::config::ServerConfig) -> Result<(), String> {
        config.check_external()?;
        let external = config.relay_policy == "external";
        if self.relays.local_tunnel && !external {
            return Err("Changing tunnel mode requires a fresh game port".into());
        }
        if external && !self.socket.local_addr().is_ok_and(|a| a.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST)) {
            return Err("The tunnel requires a game socket bound to 127.0.0.1".into());
        }
        self.relays.local_tunnel = external;
        self.endpoint.loopback_proxy_limit = external.then(|| config.tunnel_limit());
        Ok(())
    }

    /// Schedules UDP hole-punch datagrams (`0xb8`, `endpoint.punch`).
    pub fn punch(&mut self, candidates: &[CandidateEntry]) {
        if self.relays.local_tunnel { return; }
        let mut addrs = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let Ok(ip) = candidate.address.parse::<IpAddr>() else {
                continue;
            };
            if !valid_peer_ip(ip) {
                continue;
            }
            addrs.push(SocketAddr::new(ip, candidate.port));
        }
        let now_ms = self.now_ms();
        self.endpoint.punch(&addrs, now_ms);
    }

    /// Schedules a single UDP hole-punch datagram to `host:port`.
    pub fn punch_one(&mut self, host: &str, port: u16) -> bool {
        if self.relays.local_tunnel { return false; }
        let Ok(ip) = host.parse::<IpAddr>() else {
            return false;
        };
        if !valid_peer_ip(ip) {
            return false;
        }
        let target = SocketAddr::new(ip, port);
        let now_ms = self.now_ms();
        self.endpoint.punch(&[target], now_ms);
        true
    }

    /// Closes a player's session with `CLOSE_CODE.KICKED` (`kick(id, message)`).
    pub fn kick(&mut self, peer_id: &str, reason: &str) {
        if !self.has_peer(peer_id) { return; }
        // Explicit close removes the session lookup. Notify the world before
        // processing a possible reconnect with the same authenticated identity.
        self.removed_by_policy.push(peer_id.to_string());
        let now_ms = self.now_ms();
        self.close_peer(peer_id, close_code::KICKED as u16, reason, now_ms);
    }

    /// [`Self::kick`] of the connection numbered `number` only, never of a later one that took its
    /// place. Whether it was there.
    pub fn kick_connection(&mut self, peer_id: &str, number: u32, reason: &str) -> bool {
        if self.peers.get(peer_id).is_none_or(|peer| peer.session.review.code != number) { return false; }
        self.kick(peer_id, reason);
        true
    }

    /// Whether the operator asked for the players within the last few seconds.
    pub(crate) fn standings_wanted(&self) -> bool {
        self.stats_asked.is_some_and(|at| self.now_ms() - at < 5_000.)
    }

    /// Drains pending UDP datagrams from the non-blocking socket, advances `ServerEndpoint`
    /// handshakes and sessions, runs `GameSessionState` input/control/liveness logic, and returns
    /// [`WorldPeerEvent`] items for the world tick thread (`startUdpServer` + `WorldRouter`).
    /// Drains all available UDP datagrams from the socket, advances the `bfe_transport::Server`
    /// handshake/session state machine, enforces per-peer rate limits and idle timeouts, and
    /// returns the ordered list of `WorldPeerEvent`s for `NativeWorldHost`, porting the socket
    /// receive + timer callbacks.
    pub fn poll<F>(&mut self, mut is_banned: F) -> Vec<WorldPeerEvent>
    where
        F: FnMut(&str) -> bool,
    {
        if self.closing_for_update {
            return Vec::new();
        }
        let now_ms = self.now_ms();
        let mut events = Vec::new();
        events.extend(self.removed_by_policy.drain(..).map(|id| WorldPeerEvent::Left { id }));

        let mut admitted = Vec::new();
        // Sources over the inbound limit too long: closed once the sockets are drained.
        let active_players = self.player_count();
        let mut over_limit: Vec<SocketAddr> = Vec::new();
        let mut messages = Vec::new();
        let refused;
        let mut paths = Vec::new();
        let mut closed = Vec::new();

        {
            let mut sink = PollSink {
                socket: &self.socket,
                relays: &mut self.relays,
                bindings: &mut self.bindings,
                now_ms,
                content: &self.content,
                fingerprint: &self.fingerprint,
                play: self.play.as_ref(),
                descriptor: self.descriptor.as_ref(),
                max_players: self.max_players,
                active_players,
                existing: self.endpoint.loopback_proxy_limit.is_some().then_some(&self.peers),
                active_spectators: self.peers.len() - active_players,
                world_spectators: self.world_spectators,
                password: self.password.as_ref(),
                battle_mod: self.battle_mod.as_deref(),
                is_banned: &mut is_banned,
                access: &self.access,
                ordinary_players: if self.room.rules.reserved_admin_slots == 0 { 0 } else {
                    self.peers.iter().filter(|(id, p)| !p.watching && !self.room.rules.admin(id)).count()
                },
                room: &mut self.room,
                admitted: Vec::new(),
                messages: Vec::new(), message_budget: HashMap::new(),
                paths: Vec::new(),
                closed: Vec::new(),
            };

            for _ in 0..GAME_PACKETS_PER_TICK {
                match crate::sockets::recv_from(&self.socket, &mut self.recv_buf) {
                    Ok((len, rinfo)) => {
                        // Drop before accounting, route changes, or any transport reply.
                        if sink.relays.local_tunnel && !sink.relays.via_tunnel(rinfo) {
                            continue;
                        }
                        // `BFE-UDP/1` datagrams are capped at 1200 bytes (`PACKET_MAX_BYTES`).
                        // Oversize or zero-length datagrams are dropped before touching the crypto or session tables.
                        if len == 0 || len > 1200 {
                            self.endpoint.counters.malformed = self.endpoint.counters.malformed.saturating_add(1);
                            continue;
                        }
                        // Apply the same per-address budget on both paths and in both games.
                        match self.inbound.check(normalize_socket_addr(rinfo), len, now_ms) {
                            crate::inbound::Verdict::Take => {}
                            crate::inbound::Verdict::Drop => continue,
                            crate::inbound::Verdict::Close => {
                                over_limit.push(normalize_socket_addr(rinfo));
                                continue;
                            }
                        }
                        let packet = &self.recv_buf[..len];
                        if packet.starts_with(b"BFP?") {
                            if let Some(reply) = self.lobby.take(packet, None) {
                                crate::sockets::send_to(&self.socket, reply.as_bytes(), rinfo);
                            }
                            continue;
                        }
                        // A packet straight from a relayed peer's address moves it back to the direct path.
                        if !sink.relays.routes.is_empty() {
                            sink.relays.routes.remove(&normalize_socket_addr(rinfo));
                        }
                        self.endpoint.receive(packet, rinfo, now_ms, &mut sink);
                    }
                    Err(e)
                        if e.kind() == ErrorKind::WouldBlock
                            || e.kind() == ErrorKind::TimedOut =>
                    {
                        break;
                    }
                    Err(_) => break,
                }
            }

            // Datagrams from the TURN servers: responses go to their allocation, relayed game
            // packets to the transport with the peer's address as their path.
            let ids: Vec<u32> = sink.relays.allocations.keys().copied().collect();
            for id in ids {
                for _ in 0..RELAY_PACKETS_PER_TICK {
                    let Some(relay) = sink.relays.allocations.get_mut(&id) else { break };
                    let Ok((len, from)) = crate::sockets::recv_from(&relay.socket, &mut self.recv_buf) else {
                        break;
                    };
                    if normalize_socket_addr(from) != relay.turn.server() {
                        continue;
                    }
                    let Some((peer, data)) = relay.turn.handle(&self.recv_buf[..len], now_ms) else {
                        continue;
                    };
                    if relay.peer_id == crate::lobby_ping::LOBBY {
                        if let IpAddr::V4(ip) = peer.ip() {
                            if let Some(reply) = self.lobby.take(data, Some(ip)) {
                                if relay.turn.send_to(peer, reply.as_bytes(), &mut sink.relays.buf, now_ms) {
                                    crate::sockets::send_to(&relay.socket, &sink.relays.buf, relay.turn.server());
                                }
                            }
                        }
                        continue;
                    }
                    // In external mode the loopback namespace belongs exclusively to the
                    // local forwarder. A TURN path cannot be allowed to alias it.
                    if sink.relays.local_tunnel && peer.ip().to_canonical().is_loopback() {
                        continue;
                    }
                    if data.is_empty() || data.len() > 1200 {
                        self.endpoint.counters.malformed = self.endpoint.counters.malformed.saturating_add(1);
                        continue;
                    }
                    match self.inbound.check(normalize_socket_addr(peer), data.len(), now_ms) {
                        crate::inbound::Verdict::Take => {}
                        crate::inbound::Verdict::Drop => continue,
                        crate::inbound::Verdict::Close => {
                            over_limit.push(normalize_socket_addr(peer));
                            continue;
                        }
                    }
                    sink.relays.route(peer, id);
                    self.endpoint.receive(data, peer, now_ms, &mut sink);
                }
            }
            sink.relays.pump(now_ms);

            // Advance transport timers (handshake expirations, punch bursts, keepalives, retransmit timers).
            self.endpoint.poll(now_ms, &mut sink);

            admitted.append(&mut sink.admitted);
            messages.append(&mut sink.messages);
            refused = sink.message_budget;
            paths.append(&mut sink.paths);
            closed.append(&mut sink.closed);
        }

        // A source over the inbound limit for five seconds in a row is closed.
        over_limit.sort_unstable();
        over_limit.dedup();
        for address in over_limit {
            let ids: Vec<String> = self.peers.iter()
                .filter(|(_, p)| normalize_socket_addr(p.peer.path.address) == address)
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                eprintln!("inbound limit: closing {address}, over it in {} seconds in a row", crate::inbound::OVER_SECONDS);
                self.close_peer(&id, close_code::KICKED as u16, "inbound rate over the limit", now_ms);
                events.push(WorldPeerEvent::Left { id });
            }
            self.inbound.forget(address);
        }

        // Admit newly established sessions (`admitSession`).
        for (sid, client, remote, rtt, sitting_out) in admitted {
            let peer_id = client.id_hex.clone();
            let path = self.path_to(remote);
            let address = remote.ip().to_string();
            let prefix = path.network_prefix();

            // A reconnect replaces a stale session of the same identity at once (`peers.get(session.id)?.close("replaced")`).
            if let Some(old) = self.peers.remove(&peer_id) {
                self.by_session.remove(&old.peer.session_id);
                self.dec_prefix(&old.peer.prefix);
                let mut sink = SendOnlySink {
                    socket: &self.socket,
                    relays: &mut self.relays,
                    closed: &mut self.closed_outside_poll,
                    now_ms,
                };
                self.endpoint.close_session(
                    old.peer.session_id,
                    close_code::REJECTED as u64,
                    b"reconnected",
                    now_ms,
                    &mut sink,
                );
                self.recent.remember(old, now_ms);
                events.push(WorldPeerEvent::Left {
                    id: peer_id.clone(),
                });
            }

            let name = self.room.name(client.hello.get("name").and_then(Value::as_str).unwrap_or("Player"),
                self.peers.values().map(|p| p.peer.name.as_str()));
            *self.by_prefix.entry(prefix.clone()).or_insert(0) += 1;
            self.by_session.insert(sid, peer_id.clone());
            let mut udp_peer = UdpPeerState::new(
                peer_id.clone(),
                name.clone(),
                sid,
                address.clone(),
                path,
                self.state_bytes_per_second,
                now_ms,
            );
            udp_peer.metrics.record_rtt(rtt);
            let game_session = GameSessionState::new(peer_id.clone(), now_ms);
            self.peers.insert(
                peer_id.clone(),
                ConnectedPeer {
                    peer: udp_peer,
                    controls: crate::local_moderation::Participant::new(now_ms),
                    session: game_session,
                    last_edges: None,
                    superseded: 0,
                    watching: client.hello.get("spectate").is_some(),
                    sitting_out,
                    standing: None,
                },
            );
            if let Some(reason) = sitting_out {
                events.push(WorldPeerEvent::SatOut { id: peer_id, name, reason });
            } else {
                // The plan both ends computed from the signed table and this
                // client's offer at admission.
                let plan = self.descriptor.as_ref().and_then(|descriptor| {
                    let request = client.hello.get("battle").map(Request::read)?.ok()?;
                    revisions::plan(&descriptor.records, &request.supports).ok()
                });
                let mut seed = AdmissionSeed([0; 32]);
                if getrandom::getrandom(&mut seed.0).is_err() {
                    self.close_peer(&peer_id, close_code::REJECTED as u16, "session unavailable", now_ms);
                    continue;
                }
                events.push(WorldPeerEvent::Joined {
                    seed,
                    id: peer_id,
                    name,
                    address,
                    prefix,
                    path,
                    plan,
                    spectator: client.hello.get("spectate").is_some(),
                });
            }
        }

        // Update peer path on NAT rebinding (`session.on("path", ...)`).
        for (sid, new_addr) in paths {
            if self.room.rules.blocked(new_addr.ip(), crate::players::now_seconds()) {
                if let Some(id) = self.by_session.get(&sid).cloned() {
                    self.close_peer(&id, close_code::REJECTED as u16, "This network is temporarily blocked by the operator.", now_ms);
                    events.push(WorldPeerEvent::Left { id });
                }
                continue;
            }
            let path = self.path_to(new_addr);
            if let Some(peer) = self.by_session.get(&sid).and_then(|id| self.peers.get_mut(id)) {
                peer.peer.path = path;
                peer.peer.address = new_addr.ip().to_string();
                let prefix = path.network_prefix();
                if prefix != peer.peer.prefix {
                    let old = std::mem::replace(&mut peer.peer.prefix, prefix.clone());
                    self.dec_prefix(&old);
                    *self.by_prefix.entry(prefix).or_default() += 1;
                }
            }
        }

        // A failed, released or evicted route invalidates only sessions using it.
        // Check the actual path after processing admissions and NAT rebinding.
        if self.relays.local_tunnel {
            let lost: Vec<_> = self.peers.iter().filter_map(|(id, connected)| {
                let addr = normalize_socket_addr(connected.peer.path.address);
                if self.relays.via_tunnel(addr) { return None; }
                let route = self.relays.routes.get(&addr);
                (!route.is_some_and(|key| self.relays.allocations.contains_key(key)))
                    .then(|| id.clone())
            }).collect();
            for id in lost {
                self.close_peer(&id, close_code::SHUTDOWN as u16, "relay unavailable", now_ms);
                events.push(WorldPeerEvent::Left { id });
            }
        }

        for (sid, budget) in refused {
            if !budget.refused { continue; }
            self.endpoint.counters.malformed = self.endpoint.counters.malformed.saturating_add(1);
            if let Some(id) = self.by_session.get(&sid).cloned() {
                self.close_peer(&id, close_code::PROTOCOL as u16, "inbound message queue exceeded", now_ms);
                events.push(WorldPeerEvent::Left { id });
            }
        }

        // Route incoming `state` and `events` lane messages through `UdpPeerState` and `GameSessionState`.
        for (sid, lane, text, payload) in messages {
            let Some(peer_id) = self.by_session.get(&sid).cloned() else {
                continue;
            };
            let mut close_req: Option<(u16, String)> = None;
            if let Some(connected) = self.peers.get_mut(&peer_id) {
                connected.peer.metrics.record_in(payload.len(), now_ms as u64);
                if let Some(ts) = self.endpoint.session_mut(sid) {
                    connected.peer.update_congestion(&mut ts.connection, now_ms);
                }
                if !text && lane == Lane::State {
                    // A peer sitting the battle out has no world: its state lane is dropped.
                    if connected.sitting_out.is_some() {
                        connected.peer.metrics.record_drop("state");
                        continue;
                    }
                    // Reject any binary state payload that is not a valid `BNI1` input or `BNA1` ack keepalive.
                    // A spectator has no player: only its ack keepalives pass.
                    if !valid_incoming_state_payload(&payload) || connected.watching && crate::world_worker::decode_snapshot_ack_keepalive(&payload).is_err() {
                        connected.peer.drop_invalid_state();
                        continue;
                    }
                    // Enforce the 75 packets/sec input rate limit (`GameSession.binary`).
                    if let Some(SessionAction::ForwardInput(bytes)) =
                        connected.session.on_state_datagram(&payload, now_ms)
                    {
                        events.push(WorldPeerEvent::Input {
                            id: peer_id.clone(),
                            bytes,
                        });
                    }
                } else if text && lane == Lane::State {
                    // A client up to Preview 395 sends its `entity-edge-ack` here, as text: read under
                    // its own rate cap, like the same message on `events`.
                    if connected.sitting_out.is_some() {
                        connected.peer.metrics.record_drop("state");
                        continue;
                    }
                    match connected.session.on_state_text(&payload, now_ms) {
                        Some(SessionAction::EdgeAck(message)) => events.push(WorldPeerEvent::EdgeAck {
                            id: peer_id.clone(),
                            message,
                        }),
                        _ => connected.peer.metrics.record_drop("state"),
                    }
                } else if text && lane == Lane::Events {
                    // Charge the control budget before parsing JSON.
                    let actions = connected.session.on_events_message(&payload, now_ms);
                    for action in actions {
                        match action {
                            SessionAction::SendEvents(reply) => {
                                if let Some(ts) = self.endpoint.session_mut(sid) {
                                    connected.peer.send_lane(
                                        &mut ts.connection,
                                        Lane::Events,
                                        true,
                                        reply.as_bytes(),
                                        None,
                                        Self::unix_ms(),
                                        now_ms,
                                        false,
                                    );
                                }
                            }
                            SessionAction::Close { code, reason } => {
                                close_req = Some((code, reason));
                                break;
                            }
                            SessionAction::ClientStart { call_id, args } => {
                                if connected.sitting_out.is_some() {
                                    // Gameplay calls are refused while sitting out.
                                    connected.session.started = false;
                                    let reply = json!({"type": "reply", "id": call_id, "ok": false, "error": "sitting-out"}).to_string();
                                    if let Some(ts) = self.endpoint.session_mut(sid) {
                                        connected.peer.send_lane(&mut ts.connection, Lane::Events, true, reply.as_bytes(),
                                            None, Self::unix_ms(), now_ms, false);
                                    }
                                    continue;
                                }
                                events.push(WorldPeerEvent::Start {
                                    id: peer_id.clone(),
                                    call_id,
                                    args,
                                });
                            }
                            SessionAction::ClientChat { text, team } => {
                                // A peer sitting out has no team channel.
                                if (connected.watching || connected.sitting_out.is_some()) && team {
                                    continue;
                                }
                                events.push(WorldPeerEvent::Chat {
                                    id: peer_id.clone(),
                                    text,
                                    team,
                                });
                            }
                            SessionAction::ForwardInput(_) | SessionAction::ClientRecord { .. } if connected.watching => {}
                            SessionAction::NextBattle(token) => {
                                if let Some(tally) = &mut self.next_battle {
                                    tally.press(&peer_id, sid, &token);
                                }
                            }
                            SessionAction::EdgeAck(_)
                            | SessionAction::ResyncState
                            | SessionAction::ForwardInput(_)
                            | SessionAction::ClientRecord { .. }
                                if connected.sitting_out.is_some() => {}
                            SessionAction::ClientRecord { kind, revision, body } => {
                                events.push(WorldPeerEvent::Record {
                                    id: peer_id.clone(),
                                    kind,
                                    revision,
                                    body,
                                });
                            }
                            SessionAction::EdgeAck(message) => {
                                events.push(WorldPeerEvent::EdgeAck {
                                    id: peer_id.clone(),
                                    message,
                                });
                            }
                            SessionAction::ResyncState => {
                                events.push(WorldPeerEvent::Resync {
                                    id: peer_id.clone(),
                                });
                            }
                            SessionAction::ForwardInput(bytes) => {
                                events.push(WorldPeerEvent::Input {
                                    id: peer_id.clone(),
                                    bytes,
                                });
                            }
                        }
                    }
                }
            }
            if let Some((code, reason)) = close_req {
                self.close_peer(&peer_id, code, &reason, now_ms);
                events.push(WorldPeerEvent::Left { id: peer_id });
            }
        }

        // Poll session silence timeouts (`SESSION_TIMEOUT_MS`), application ping timers (`PING_INTERVAL_MS`),
        // and congestion recovery transitions (`wasCongested && !congested` -> `resync`).
        let session_ids: Vec<u32> = self.by_session.keys().copied().collect();
        for sid in session_ids {
            let Some(peer_id) = self.by_session.get(&sid).cloned() else {
                continue;
            };
            let mut close_req: Option<(u16, String)> = None;
            if let Some(connected) = self.peers.get_mut(&peer_id) {
                if let Some(ts) = self.endpoint.session_mut(sid) {
                    connected.peer.update_congestion(&mut ts.connection, now_ms);
                    if !connected.session.started {
                        connected.controls.waiting(now_ms);
                    } else if !connected.watching && connected.sitting_out.is_none() {
                        let fresh_rtt = ts.connection.rtt_sample_at
                            .filter(|at| (0.0..2000.0).contains(&(now_ms - at)))
                            .map(|_| ts.connection.rtt);
                        if let Some(reason) = connected.controls.removal(&self.room.rules, now_ms, fresh_rtt) {
                            close_req = Some((close_code::KICKED as u16, reason.into()));
                        }
                    }
                    if connected
                        .session
                        .check_congestion_transition(connected.peer.state_congested)
                        && connected.session.allow_resync(now_ms)
                    {
                        events.push(WorldPeerEvent::Resync {
                            id: peer_id.clone(),
                        });
                    }
                    for action in connected.session.poll_timer(now_ms) {
                        match action {
                            SessionAction::SendEvents(text) => {
                                connected.peer.send_lane(
                                    &mut ts.connection,
                                    Lane::Events,
                                    true,
                                    text.as_bytes(),
                                    None,
                                    Self::unix_ms(),
                                    now_ms,
                                    false,
                                );
                            }
                            SessionAction::Close { code, reason } => {
                                close_req = Some((code, reason));
                            }
                            _ => {}
                        }
                    }
                }
            }
            if let Some((code, reason)) = close_req {
                self.close_peer(&peer_id, code, &reason, now_ms);
                events.push(WorldPeerEvent::Left { id: peer_id });
            }
        }

        // Clean up transport sessions closed by the remote peer or transport idle timer, wherever
        // the transport noticed it, and any player whose transport session no longer exists.
        closed.append(&mut self.closed_outside_poll);
        closed.extend(
            self.by_session
                .keys()
                .copied()
                .filter(|sid| self.endpoint.session_mut(*sid).is_none()),
        );
        for sid in closed {
            if let Some(peer_id) = self.by_session.remove(&sid) {
                if let Some(removed) = self.peers.remove(&peer_id) {
                    self.dec_prefix(&removed.peer.prefix);
                    self.recent.remember(removed, now_ms);
                    events.push(WorldPeerEvent::Left { id: peer_id });
                }
            }
        }

        crate::local_moderation::expire(self, now_ms);
        self.tell_next_battle(now_ms);
        self.flush();
        self.polls = self.polls.saturating_add(1);
        events
    }

    /// Decrements the active session count for `prefix` (`by_prefix`).
    fn dec_prefix(&mut self, prefix: &str) {
        if let Some(count) = self.by_prefix.get_mut(prefix) {
            if *count <= 1 {
                self.by_prefix.remove(prefix);
            } else {
                *count -= 1;
            }
        }
    }

    /// Serializes `payload` as JSON and queues it on `peer_id`'s reliable `events` lane
    /// (`peer.send("events", value)`).
    /// Queues a message that replaces the previous one of its kind (an input acknowledgement,
    /// the edges received so far): the next one carries the same news, so such a message is not
    /// queued while the player's reliable lane is backed up (a slow or lossy link then gets
    /// fewer of them instead of an ever longer queue), and an edge-results message equal to the
    /// one queued less than 100 ms ago is not queued again.
    pub fn send_superseding(&mut self, peer_id: &str, payload: &Value) -> bool {
        let now_ms = self.now_ms();
        let Some(connected) = self.peers.get_mut(peer_id) else {
            return false;
        };
        let backlog = self
            .endpoint
            .session_mut(connected.peer.session_id)
            .map_or(0, |s| s.connection.backlog());
        if backlog > SUPERSEDING_BACKLOG_BYTES {
            connected.superseded = connected.superseded.saturating_add(1);
            return false;
        }
        let Ok(bytes) = serde_json::to_vec(payload) else {
            return false;
        };
        if payload.get("type").and_then(Value::as_str) == Some("entity-edge-results") {
            if connected.last_edges.as_ref().is_some_and(|(last, at)| *last == bytes && now_ms - at < 100.) {
                connected.superseded = connected.superseded.saturating_add(1);
                return false;
            }
            connected.last_edges = Some((bytes.clone(), now_ms));
        }
        self.send_events_bytes(peer_id, &bytes)
    }

    pub fn send_events(&mut self, peer_id: &str, payload: &Value) -> bool {
        let Ok(bytes) = serde_json::to_vec(payload) else {
            return false;
        };
        self.send_events_bytes(peer_id, &bytes)
    }

    /// Queues pre-serialized JSON `bytes` on `peer_id`'s reliable `events` lane
    /// (`peer.sendEncoded("events", data)`).
    pub fn send_events_bytes(&mut self, peer_id: &str, bytes: &[u8]) -> bool {
        let now_ms = self.now_ms();
        let unix_ms = Self::unix_ms();
        let Some(connected) = self.peers.get_mut(peer_id) else {
            return false;
        };
        let sid = connected.peer.session_id;
        let Some(ts) = self.endpoint.session_mut(sid) else {
            return false;
        };
        connected
            .peer
            .send_lane(&mut ts.connection, Lane::Events, true, bytes, None, unix_ms, now_ms, false)
    }

    /// Queues a binary `BNS1` or `BNO1` snapshot datagram on `peer_id`'s unordered `state` lane
    /// (`GameSession.entityPacket`).
    /// Sends an unreliable sequenced `bni1` state snapshot (or baseline fragment) to `peer_id`
    /// on `Lane::State` (Channel 2) if its size is within `state_budget_bytes` (default 1200 B),
    /// porting `sendState(peerId, bytes)`.
    /// `own`: the player's own datagram, which congestion and staleness never hold back.
    pub fn send_state(
        &mut self,
        peer_id: &str,
        bytes: &[u8],
        captured_at_unix_ms: Option<u64>,
        own: bool,
    ) -> bool {
        let now_ms = self.now_ms();
        let unix_ms = Self::unix_ms();
        let Some(connected) = self.peers.get_mut(peer_id) else {
            return false;
        };
        if connected.sitting_out.is_some() { return false; }
        let sid = connected.peer.session_id;
        let Some(ts) = self.endpoint.session_mut(sid) else {
            return false;
        };
        connected.peer.send_lane(
            &mut ts.connection,
            Lane::State,
            false,
            bytes,
            captured_at_unix_ms,
            unix_ms,
            now_ms,
            own,
        )
    }

    /// Serializes `payload` once and sends it to all connected peers on the `events` lane
    /// (`WorldRouter.broadcastEvents` and `match(value)`).
    /// The pending rotation as the `match` event a newly welcomed player needs, with the
    /// delay that is left of it.
    pub fn pending_match_event(&self) -> Option<Value> {
        self.match_event_at(self.now_ms())
    }

    pub(crate) fn match_event_at(&self, now: f64) -> Option<Value> {
        let (query, deadline, labels) = self.pending_match.as_ref()?;
        let left = (deadline - now).max(0.).round() as u64;
        let mut event = match_event(query, left);
        if let Some(labels) = labels {
            event["scenario"] = json!(labels);
        }
        Some(event)
    }

    /// The announced next battle for a player who joins now: the one the ended battle's end
    /// table sends him on to. None once that battle is the one running here: he joins it.
    pub fn joiner_match_event(&self) -> Option<Value> {
        if self.announced_running {
            return None;
        }
        self.pending_match_event()
    }

    /// Who the results of an ended battle wait for, by key and session: each player who was in it.
    /// Not spectators, players sitting it out or those still joining.
    pub fn played(&self) -> Vec<(String, u32)> {
        self.peers.iter()
            .filter(|(_, p)| p.session.started && !p.watching && p.sitting_out.is_none())
            .map(|(id, p)| (id.clone(), p.peer.session_id))
            .collect()
    }

    /// Opens the wait for NEXT on the results of the ended battle: for each player who was in it.
    /// Spectators and players sitting it out are told the tally but not waited for.
    pub fn await_next_battle(&mut self, token: &str) {
        if let Some(tally) = &mut self.next_battle {
            tally.instead(token);
            return;
        }
        let played = self.played();
        self.next_battle = Some(crate::next_battle::Tally::new(token, played.into_iter()));
    }

    /// Brings the announced battle forward to `delay_ms` from now, and tells everyone.
    pub fn hasten_match(&mut self, delay_ms: f64) {
        let now = self.now_ms();
        let Some((_, deadline, _)) = &mut self.pending_match else { return };
        *deadline = deadline.min(now + delay_ms);
        if let Some(event) = self.match_event_at(now) {
            self.broadcast_events(&event);
        }
        self.flush();
    }

    /// Drops players who left from the wait and tells everyone a tally that changed.
    fn tell_next_battle(&mut self, now_ms: f64) {
        let Some(mut tally) = self.next_battle.take() else { return };
        tally.keep(|id, session| self.peers.get(id).is_some_and(|p| p.peer.session_id == session));
        if let Some((_, deadline, _)) = self.pending_match.as_ref().filter(|_| tally.tell(now_ms)) {
            let left = deadline - now_ms;
            for id in self.peers.keys().cloned().collect::<Vec<_>>() {
                self.send_events(&id, &tally.message(&id, left));
            }
        }
        self.next_battle = Some(tally);
    }

    pub fn broadcast_events(&mut self, payload: &Value) {
        let Ok(bytes) = serde_json::to_vec(payload) else {
            return;
        };
        let ids: Vec<String> = self.peers.keys().cloned().collect();
        for id in ids {
            self.send_events_bytes(&id, &bytes);
        }
    }

    /// Flushes all pending encrypted packets across all active sessions to the UDP socket
    /// (`UdpPeer.flush()`).
    pub fn flush(&mut self) {
        let now_ms = self.now_ms();
        let mut sink = SendOnlySink {
            socket: &self.socket,
            relays: &mut self.relays,
            closed: &mut self.closed_outside_poll,
            now_ms,
        };
        let sids: Vec<u32> = self.by_session.keys().copied().collect();
        for sid in sids {
            let _ = self.endpoint.flush_session(sid, now_ms, &mut sink);
        }
        self.endpoint.poll(now_ms, &mut sink);
    }

    pub fn has_peer(&self, id: &str) -> bool { self.peers.contains_key(id) }

    /// Sends a `CLOSE` frame and removes `peer_id` from the server (`peer.close`).
    pub fn close_peer(&mut self, peer_id: &str, code: u16, reason: &str, now_ms: f64) {
        let Some(removed) = self.peers.remove(peer_id) else {
            return;
        };
        self.by_session.remove(&removed.peer.session_id);
        self.dec_prefix(&removed.peer.prefix);
        let mut sink = SendOnlySink {
            socket: &self.socket,
            relays: &mut self.relays,
            closed: &mut self.closed_outside_poll,
            now_ms,
        };
        self.endpoint.close_session(
            removed.peer.session_id,
            code as u64,
            reason.as_bytes(),
            now_ms,
            &mut sink,
        );
        self.recent.remember(removed, now_ms);
    }

    /// Closes all connected peers with `CLOSE_CODE.SHUTDOWN` (`clearBattle` / `close`), then
    /// releases every relay allocation.
    pub fn close_all(&mut self) {
        let now_ms = self.now_ms();
        let ids: Vec<String> = self.peers.keys().cloned().collect();
        for id in ids {
            self.close_peer(&id, close_code::SHUTDOWN as u16, "server stopping", now_ms);
        }
        let relays: Vec<u32> = self.relays.allocations.keys().copied().collect();
        for id in relays {
            self.relays.remove(id);
        }
    }

    /// The path descriptor for a peer address: relayed when it currently arrives through a relay.
    fn path_to(&self, address: SocketAddr) -> PeerPath {
        let mut path = PeerPath::direct(address);
        if self.relays.via_tunnel(address) {
            path.kind = "tunnel";
        } else if self.relays.routes.contains_key(&normalize_socket_addr(address)) {
            path.kind = "relay";
        }
        path
    }

    /// Opens a TURN allocation for `peer_id` on the relay server `server` with the given
    /// credentials (the Node server's `allocateRelay`), permitting `permit`. Its outcome arrives
    /// as a [`RelayEvent`] from [`UdpGameServer::relay_events`].
    pub fn open_relay(
        &mut self,
        peer_id: &str,
        server: SocketAddr,
        username: &str,
        password: &str,
        permit: &[IpAddr],
    ) -> Result<(), String> {
        if self.relays.find(peer_id).is_some() {
            return Err("a relay is already open for this player".to_string());
        }
        let local = if server.is_ipv6() {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
        } else {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
        };
        let socket = crate::sockets::udp(local, server.is_ipv6())
            .map_err(|e| format!("relay socket: {e}"))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| format!("relay socket: {e}"))?;
        let now_ms = self.now_ms();
        let mut turn = TurnClient::new(server, username, password);
        turn.allocate(now_ms);
        turn.permit(permit, now_ms);
        for packet in turn.transmit() {
            crate::sockets::send_to(&socket, &packet, server);
        }
        let id = self.relays.next_id;
        self.relays.next_id = self.relays.next_id.wrapping_add(1);
        self.relays.allocations.insert(
            id,
            RelayAllocation {
                peer_id: peer_id.to_string(),
                socket,
                turn,
            },
        );
        Ok(())
    }

    pub(crate) fn lobby_relay(&mut self, ip: Ipv4Addr) -> Option<SocketAddr> {
        let id = self.relays.find(crate::lobby_ping::LOBBY)?;
        let now = self.now_ms();
        let turn = &mut self.relays.allocations.get_mut(&id)?.turn;
        if turn.state() != TurnState::Ready { return None; }
        turn.permit(&[ip.into()], now);
        if turn.permission_ready(ip.into()) { turn.relayed() } else { None }
    }

    /// Permits more of a player's addresses on its relay (ports do not matter).
    pub fn permit_relay(&mut self, peer_id: &str, addresses: &[IpAddr]) {
        let now_ms = self.now_ms();
        if let Some(id) = self.relays.find(peer_id) {
            if let Some(relay) = self.relays.allocations.get_mut(&id) {
                relay.turn.permit(addresses, now_ms);
            }
        }
    }

    /// Releases a player's relay allocation, if it has one.
    pub fn close_relay(&mut self, peer_id: &str) {
        if let Some(id) = self.relays.find(peer_id) {
            self.relays.remove(id);
        }
    }

    /// The players that have a relay allocation open now, with its relayed address once allocated.
    pub fn relayed_players(&self) -> Vec<(String, Option<SocketAddr>)> {
        self.relays
            .allocations
            .values()
            .map(|a| (a.peer_id.clone(), a.turn.relayed()))
            .collect()
    }

    /// Relay allocations open now.
    pub fn relay_count(&self) -> usize {
        self.relays.allocations.len()
    }

    /// Relay outcomes since the last call.
    pub fn relay_events(&mut self) -> Vec<RelayEvent> {
        std::mem::take(&mut self.relays.events)
    }

    /// Returns per-player status and transport metrics for the operator `status` action
    /// (`diagnostics`).
    pub fn stats(&mut self) -> Vec<Value> {
        let now_ms = self.now_ms();
        self.stats_asked = Some(now_ms);
        let mut out = Vec::with_capacity(self.peers.len());
        for (id, connected) in &mut self.peers {
            let sid = connected.peer.session_id;
            if let Some(ts) = self.endpoint.session_mut(sid) {
                let net = connected.peer.stats(&mut ts.connection, now_ms);
                out.push(json!({
                    "id": id,
                    "name": connected.peer.name,
                    "connectionNumber": connected.session.review.code,
                    "keyPrefix": id.get(..12),
                    "localModerator": self.room.rules.admin(id),
                    "address": connected.peer.address,
                    "rtt": connected.session.rtt,
                    "team": connected.standing.as_ref().map(|(team, ..)| team),
                    "teamName": connected.standing.as_ref().map(|(_, name, _)| name),
                    "kills": connected.standing.as_ref().map(|(.., tally)| tally.kills),
                    "deaths": connected.standing.as_ref().map(|(.., tally)| tally.deaths),
                    "points": connected.standing.as_ref().map(|(.., tally)| tally.points),
                    "watching": connected.watching || connected.sitting_out.is_some(),
                    "droppedInputs": connected.session.dropped_inputs,
                    "droppedControls": connected.session.dropped_controls,
                    "droppedStateText": connected.session.dropped_state_text,
                    "limitedResyncs": connected.session.limited_resyncs,
                    "fairPlay": connected.session.decisions.map(crate::game_session::decision_summary),
                    "reviewWindow": connected.session.review.window(),
                    "supersededEvents": connected.superseded,
                    "net": net,
                }));
            }
        }
        crate::review::mark_high_counts(&mut out);
        out
    }

    /// Returns endpoint-wide packet and rate-limit counters (`endpoint.stats()`).
    pub fn transport_metrics(&mut self, reset: bool) -> Value {
        let c = &mut self.endpoint.counters;
        let mut out = json!({
            "received": c.received,
            "sent": c.sent,
            "unknownSession": c.unknown_session,
            "strayReplies": c.stray_replies,
            "rateLimited": c.rate_limited,
            "malformed": c.malformed,
            "sendErrors": c.send_errors,
            "initiations": c.initiations,
            "stalled": c.stalled,
            "sessionsActive": self.peers.len(),
        });
        if reset {
            *c = Default::default();
        }
        // The inbound limit (lifetime totals, like the world tick's).
        out["inboundDropped"] = json!(self.inbound.dropped);
        out["inboundDroppedBytes"] = json!(self.inbound.dropped_bytes);
        out
    }
}

/// Binds a dual-stack UDP socket on `[::]:port` (`IPV6_V6ONLY = 0`) with fallback to `0.0.0.0:port`
/// (`endpoint.listen({ port, host })`).
fn bind_dual_stack_udp(
    port: u16,
    bind_host: Option<&str>,
) -> Result<(UdpSocket, &'static str), String> {
    if let Some(host) = bind_host {
        let addr: SocketAddr = format!("{host}:{port}")
            .parse()
            .or_else(|_| format!("[{host}]:{port}").parse())
            .map_err(|e| format!("invalid bind address {host}:{port}: {e}"))?;
        let family = if addr.is_ipv6() { "IPv6" } else { "IPv4" };
        let sock = crate::sockets::udp(addr, false)
            .map_err(|e| format!("failed to bind UDP {addr}: {e}"))?;
        return Ok((sock, family));
    }
    if let Ok(sock6) = crate::sockets::udp(
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port),
        false,
    ) {
        return Ok((sock6, "IPv6"));
    }
    let sock4 = crate::sockets::udp(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port), false)
        .map_err(|e| format!("failed to bind UDP port {port}: {e}"))?;
    Ok((sock4, "IPv4"))
}

#[cfg(test)]
#[path = "admission_corpus.rs"]
mod admission_corpus;

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[test]
    fn admission_seeds_are_redacted_in_diagnostics() {
        assert_eq!(format!("{:?}", AdmissionSeed([117; 32])), "AdmissionSeed([redacted])");
    }
    use super::admission_corpus::{cases, summary, Case, CONTENT, FINGERPRINT};
    use bfe_sim::wire::revisions::{Entry, Support, Supports, Table, SOLDIER, SUPPORTS, WRITES};

    const TOKEN: &str = "5eed0000000000000000000000000000";
    const OTHER: &str = "5eef0000000000000000000000000000";

    fn decide(case: &Case, descriptor: Option<&Descriptor>) -> (bool, u64, String, Option<&'static str>) {
        let decision = admit_with(case, descriptor, None);
        let role = if decision.accept { sit_out(&case.hello, FINGERPRINT, descriptor.is_some()) } else { None };
        (decision.accept, decision.code, decision.reason, role)
    }

    fn admit_with(case: &Case, descriptor: Option<&Descriptor>, password: Option<&crate::config::Password>) -> AdmitDecision {
        admit_on(case, descriptor, password, None)
    }

    fn admit_on(case: &Case, descriptor: Option<&Descriptor>, password: Option<&crate::config::Password>, battle_mod: Option<&str>) -> AdmitDecision {
        admit_played(case, descriptor, password, battle_mod, None)
    }

    /// A loopback socket for one decision. These tests open one for every case while the rest of the
    /// suite runs beside them, and Windows now and then answers that it has no buffer space left for
    /// another socket: wait a moment and ask again instead of failing the test on the machine's load.
    fn loopback_socket() -> UdpSocket {
        let mut last = None;
        for _ in 0..30 {
            match UdpSocket::bind("127.0.0.1:0") {
                Ok(socket) => return socket,
                Err(error) => last = Some(error),
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("no loopback socket after thirty tries: {last:?}");
    }

    fn admit_played(case: &Case, descriptor: Option<&Descriptor>, password: Option<&crate::config::Password>, battle_mod: Option<&str>,
        play: Option<&Value>) -> AdmitDecision {
        let socket = loopback_socket();
        let (mut relays, mut bindings) = (Relays::default(), Bindings::default());
        let banned = case.banned;
        let mut is_banned = |_: &str| banned;
        let mut sink = PollSink { existing: None, room: &mut Default::default(), ordinary_players: 0, access: &Default::default(), socket: &socket, relays: &mut relays, bindings: &mut bindings, now_ms: 0., content: CONTENT,
            fingerprint: FINGERPRINT, play, descriptor, max_players: 8, active_spectators: 0, world_spectators: false, active_players: case.active, password, battle_mod, is_banned: &mut is_banned,
            admitted: Vec::new(), messages: Vec::new(), message_budget: HashMap::new(), paths: Vec::new(), closed: Vec::new() };
        let client = ClientInfo { id: [7; 32], id_hex: "07".repeat(32), public_key: String::new(), hello: case.hello.clone() };
        sink.on_admit(&client, "127.0.0.1:9".parse().unwrap())
    }

    // A 2004 battle on a mod's map refuses a player of this version whose data differs with the
    // mod named, admits one with the server's digest, and tells an older game what it always did.
    #[test]
    fn a_battle_on_a_mods_map_names_the_mod_a_player_lacks() {
        let credit = "Coruscant: City 1.1 by Rends";
        let hello = |content: &str, protocol: usize| serde_json::json!({"protocol": protocol, "profile": network_contract::PROFILE,
            "simulation": network_contract::SIMULATION, "content": content});
        let case = |hello: Value| Case { hello, banned: false, active: 0 };
        let lacking = case(hello("bfe-content-sha256-other", network_contract::PROTOCOL));
        let refused = admit_on(&lacking, None, None, Some(credit));
        assert!(!refused.accept);
        assert_eq!(refused.reason, mod_refusal(credit));
        assert!(refused.reason.contains("Coruscant: City 1.1 by Rends"));
        let holding = case(hello(FINGERPRINT, network_contract::PROTOCOL));
        assert!(admit_on(&holding, None, None, Some(credit)).accept);
        let older = case(hello("bfe-content-sha256-other", network_contract::PROTOCOL - 1));
        assert!(admit_on(&older, None, None, Some(credit)).reason.contains("older"), "a version gap is said as before");
        assert_eq!(admit_on(&lacking, None, None, None).reason, version_refusal(network_contract::PROTOCOL, network_contract::PROFILE, network_contract::SIMULATION));
    }

    fn play_of(digest: &str, armies: &str, vehicles: &str) -> Value {
        json!({"digest": digest, "parts": {"world": "aaaaaaaaaaaa", "armies": armies, "vehicles": vehicles, "bots": "bbbbbbbbbbbb", "shared": "cccccccccccc"}})
    }

    // A copy whose released digest differs only in what it names and draws (a copy in another
    // language) sends the battle's play digest and is admitted; the released digest still admits
    // as released, with or without a play digest.
    #[test]
    fn a_2004_battle_admits_a_copy_in_another_language_by_its_play_digest() {
        let ours = play_of("bfe-play1-sha256-11", "dddddddddddd", "eeeeeeeeeeee");
        let hello = |content: &str, play: Option<Value>| {
            let mut hello = json!({"protocol": network_contract::PROTOCOL, "profile": network_contract::PROFILE,
                "simulation": network_contract::SIMULATION, "content": content});
            if let Some(play) = play { hello["play"] = play; }
            Case { hello, banned: false, active: 0 }
        };
        let french = hello("bfe-content-sha256-french", Some(ours.clone()));
        assert!(admit_played(&french, None, None, None, Some(&ours)).accept);
        assert!(admit_played(&hello(FINGERPRINT, None), None, None, None, Some(&ours)).accept);
        assert!(admit_played(&hello(FINGERPRINT, Some(play_of("bfe-play1-sha256-22", "x", "y"))), None, None, None, Some(&ours)).accept);
        // A server that computed no play digest admits by the released digest alone.
        assert!(!admit_played(&french, None, None, None, None).accept);
        // A 2005 match never reads it: a play digest is no 2005 content.
        assert!(!plays_same(&french.hello, None));
        // Another version hears about its version first, whatever its play digest.
        let mut older = hello("bfe-content-sha256-french", Some(ours.clone()));
        older.hello["protocol"] = json!(network_contract::PROTOCOL - 1);
        assert!(admit_played(&older, None, None, None, Some(&ours)).reason.contains("older"));
    }

    // A copy whose play digest differs is refused with the parts that differ named and with what
    // to do, since preparing again cannot help; a client that sent none (an earlier version) is
    // told to update. Every text fits what the transport carries whole.
    #[test]
    fn a_2004_refusal_says_what_differs_and_what_to_do() {
        let ours = play_of("bfe-play1-sha256-11", "dddddddddddd", "eeeeeeeeeeee");
        let case = |play: Option<Value>| {
            let mut hello = json!({"protocol": network_contract::PROTOCOL, "profile": network_contract::PROFILE,
                "simulation": network_contract::SIMULATION, "content": "bfe-content-sha256-disc"});
            if let Some(play) = play { hello["play"] = play; }
            Case { hello, banned: false, active: 0 }
        };
        let one = admit_played(&case(Some(play_of("bfe-play1-sha256-22", "ffffffffffff", "eeeeeeeeeeee"))), None, None, None, Some(&ours));
        assert!(!one.accept);
        assert_eq!(one.code as usize, close_code::VERSION);
        assert!(one.reason.contains("in its units and weapons. Update Battlefront Eternal"), "{}", one.reason);
        assert!(one.reason.contains("update 1.2"));
        let two = admit_played(&case(Some(play_of("bfe-play1-sha256-22", "ffffffffffff", "999999999999"))), None, None, None, Some(&ours));
        assert!(two.reason.contains("in its units and weapons and vehicles."), "{}", two.reason);
        let mut all = play_of("bfe-play1-sha256-22", "1", "2");
        for key in ["world", "bots", "shared"] { all["parts"][key] = json!("0"); }
        let every = admit_played(&case(Some(all)), None, None, None, Some(&ours));
        let unnamed = admit_played(&case(Some(json!({"digest": "bfe-play1-sha256-22"}))), None, None, None, Some(&ours));
        assert!(unnamed.reason.starts_with("Your game differs from this server's. Update Battlefront Eternal"), "{}", unnamed.reason);
        let legacy = admit_played(&case(None), None, None, None, Some(&ours));
        assert!(legacy.reason.starts_with("Your game data differs from this server's. Update Battlefront Eternal"), "{}", legacy.reason);
        assert!(!legacy.reason.contains("prepare"), "preparing again sends a player in a circle");
        for reason in [&one.reason, &two.reason, &every.reason, &unnamed.reason, &legacy.reason] {
            assert!(reason.len() <= MAX_REFUSAL, "{} bytes: {reason}", reason.len());
        }
    }

    #[test]
    fn hello_slot_claims_cannot_replace_the_authenticated_peer() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (mut relays, mut bindings) = (Relays::default(), Bindings::default());
        let mut sink = PollSink { existing: None, room: &mut Default::default(), ordinary_players: 0, access: &Default::default(), socket: &socket, relays: &mut relays, bindings: &mut bindings, now_ms: 0.,
            content: CONTENT, fingerprint: FINGERPRINT, play: None, descriptor: None, max_players: 8, active_players: 0,
            active_spectators: 0, world_spectators: false,
            password: None, battle_mod: None, is_banned: &mut |_| false, admitted: Vec::new(), messages: Vec::new(),
            message_budget: HashMap::new(), paths: Vec::new(), closed: Vec::new() };
        let remote = SocketAddr::from(([127, 0, 0, 1], 18451));
        for seed in [1, 2] {
            let client = ClientInfo { id: [seed; 32], id_hex: format!("{seed:02x}").repeat(32),
                public_key: String::new(), hello: serde_json::json!({"slot":1, "playerId":1, "id":"01".repeat(32)}) };
            sink.on_session(u32::from(seed), &client, remote, 1.);
        }
        assert_ne!(sink.admitted[0].1.id, sink.admitted[1].1.id);
        assert_eq!(sink.admitted[1].1.id_hex, "02".repeat(32));
        for _ in 0..257 { sink.on_message(1, Lane::Events, true, b"{}"); }
        sink.on_message(2, Lane::Events, true, b"{}");
        assert!(sink.message_budget[&1].refused);
        assert!(!sink.message_budget[&2].refused);
        assert_eq!(sink.messages.len(), 257);
    }

    #[test]
    fn spectator_capacity_and_visibility_are_independent_of_player_slots() {
        let mut hello = json!({
            "protocol": network_contract::PROTOCOL, "profile": network_contract::PROFILE,
            "simulation": network_contract::SIMULATION, "content": FINGERPRINT,
        });
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (mut relays, mut bindings) = (Relays::default(), Bindings::default());
        let mut no = |_: &str| false;
        let mut sink = PollSink { existing: None, room: &mut Default::default(), ordinary_players: 0, access: &Default::default(),
            socket: &socket, relays: &mut relays, bindings: &mut bindings, now_ms: 0., content: CONTENT,
            fingerprint: FINGERPRINT, play: None, descriptor: None, max_players: 1, active_players: 1,
            active_spectators: 0, world_spectators: false, password: None, battle_mod: None, is_banned: &mut no,
            admitted: Vec::new(), messages: Vec::new(), message_budget: HashMap::new(), paths: Vec::new(), closed: Vec::new(),
        };
        let mut client = ClientInfo { id: [1; 32], id_hex: "01".repeat(32), public_key: String::new(), hello: hello.clone() };
        let remote = socket.local_addr().unwrap();
        assert!(!sink.on_admit(&client, remote).accept);
        hello["spectate"] = json!("world");
        client.hello = hello.clone();
        assert!(!sink.on_admit(&client, remote).accept);
        hello["spectate"] = json!("scores");
        client.hello = hello;
        for id in 1..=8 {
            assert!(sink.on_admit(&client, remote).accept);
            sink.on_session(id, &client, remote, 0.);
            assert_eq!(sink.admitted.last().unwrap().4, Some("spectator"));
        }
        assert!(!sink.on_admit(&client, remote).accept);
        assert_eq!(sink.active_players, 1);
        sink.active_spectators = 0;
        sink.world_spectators = true;
        client.hello["spectate"] = json!("world");
        assert!(sink.on_admit(&client, remote).accept);
        sink.on_session(9, &client, remote, 0.);
        assert!(sink.admitted.last().unwrap().4.is_none());
    }

    fn eli(records: &[Entry]) -> Descriptor {
        Descriptor { mode: "eli".into(), map: "swbf2/kam9".into(), token: TOKEN.into(), records: Table::of(records) }
    }
    fn request(token: &str, supports: Supports) -> Value {
        Request { mode: "eli".into(), map: "swbf2/kam9".into(), token: token.into(), supports }.json()
    }

    // Captured from the released build's admission with this corpus. Every count and code is the
    // released one; the digest, which also covers the reasons' words, moved once when the words of
    // "Your game data differs" changed to say what to do (no longer "prepare again", which cannot help
    // a copy of another release).
    const RELEASED: &str = "3:This server runs an olde=676;3:Your game and this serve=367;3:Your game data differs f=233;3:Your game is older than =2521;4:The server is full.=16;4:You are banned from this=12;accept=175;digest=61e474322a309936";

    // A server with a password: every corpus hello the released admission accepts is refused
    // with a plain reason when it gives no password (as a released game, which sends none) or
    // a wrong one, and admitted with the right one; every other answer is the released one, and
    // a server without a password ignores a hello's password.
    #[test]
    fn a_server_with_a_password_admits_only_the_players_who_give_it() {
        let password = crate::config::Password::new("open sesame").unwrap();
        let rejected = refused("").code;
        let (mut needs, mut wrong, mut admitted) = (0, 0, 0);
        for case in cases() {
            let released = admit_with(&case, None, None);
            let with = |given: Option<&str>| {
                let mut hello = case.hello.clone();
                if let (Some(given), Some(object)) = (given, hello.as_object_mut()) {
                    object.insert("password".into(), json!(given));
                }
                Case { hello, banned: case.banned, active: case.active }
            };
            let answer = |d: AdmitDecision| (d.accept, d.code, d.reason);
            let none = answer(admit_with(&with(None), None, Some(&password)));
            let bad = answer(admit_with(&with(Some("open sesamE")), None, Some(&password)));
            let good = answer(admit_with(&with(Some("open sesame")), None, Some(&password)));
            let released = answer(released);
            if released.0 {
                assert_eq!(none, (false, rejected, NEEDS_PASSWORD.to_string()));
                assert_eq!(bad, (false, rejected, WRONG_PASSWORD.to_string()));
                assert_eq!(good, released);
                needs += 1; wrong += 1; admitted += 1;
            } else if released.1 != rejected {
                // A game of another version hears about its version first.
                assert_eq!((&none, &bad, &good), (&released, &released, &released));
            } else {
                // A banned player or a full server: the password is asked first, then the released answer.
                assert_eq!(none, (false, rejected, NEEDS_PASSWORD.to_string()));
                assert_eq!(good, released, "the right password changes no other answer");
            }
            assert_eq!(answer(admit_with(&with(Some("anything")), None, None)), released, "no password on the server: the key is ignored");
        }
        assert!(needs > 0 && wrong > 0 && admitted > 0);
    }

    // A password check is answered by the same admission and never admitted: a right password
    // hears "Password accepted.", a wrong one "Wrong password.", none "This server needs a
    // password."; on a server without a password the check is still closed, never a session; a
    // game of another version hears about its version first; no check takes a slot.
    #[test]
    fn a_password_check_is_answered_and_never_admitted() {
        let password = crate::config::Password::new("open sesame").unwrap();
        let rejected = refused("").code;
        let mut checked = 0;
        for case in cases() {
            let released = admit_with(&case, None, None);
            let check = |given: Option<&str>| {
                let mut hello = case.hello.clone();
                if let Some(object) = hello.as_object_mut() {
                    object.insert("check".into(), json!(true));
                    if let Some(given) = given {
                        object.insert("password".into(), json!(given));
                    }
                }
                Case { hello, banned: case.banned, active: case.active }
            };
            let answer = |d: AdmitDecision| (d.accept, d.code, d.reason);
            let right = answer(admit_with(&check(Some("open sesame")), None, Some(&password)));
            let wrong = answer(admit_with(&check(Some("open sesamE")), None, Some(&password)));
            let none = answer(admit_with(&check(None), None, Some(&password)));
            let open = answer(admit_with(&check(Some("anything")), None, None));
            if released.code as usize == close_code::VERSION {
                let released = answer(released);
                assert_eq!((&right, &wrong, &none), (&released, &released, &released));
                continue;
            }
            assert_eq!(right, (false, rejected, PASSWORD_ACCEPTED.to_string()));
            assert_eq!(wrong, (false, rejected, WRONG_PASSWORD.to_string()));
            assert_eq!(none, (false, rejected, NEEDS_PASSWORD.to_string()));
            assert_eq!(open, (false, rejected, PASSWORD_ACCEPTED.to_string()), "never a session, even without a password");
            checked += 1;
        }
        assert!(checked > 0);
    }

    #[test]
    fn a_password_is_compared_whole_and_never_printed() {
        let password = crate::config::Password::new("open sesame").unwrap();
        assert!(password.matches("open sesame"));
        assert!(!password.matches("open sesam") && !password.matches("open sesame!") && !password.matches(""));
        assert_eq!(format!("{password:?}"), "Password(set)");
        assert!(crate::config::Password::new("").is_none() && crate::config::Password::new(&"x".repeat(65)).is_none());
    }

    #[test]
    fn a_2004_battle_admits_exactly_as_released() {
        let summary = summary(|case| { let (a, c, r, _) = decide(case, None); (a, c, r) });
        println!("admission corpus {summary}");
        assert_eq!(summary, RELEASED);
    }

    // Every corpus hello, asking for this match, another one, a malformed
    // one, or none, against a 2005 match.
    #[test]
    fn a_2005_match_admits_only_its_own_requests_and_sits_out_missing_content() {
        let match_ = eli(WRITES);
        let mut roles = std::collections::BTreeMap::<String, u32>::new();
        for (i, mut case) in cases().into_iter().enumerate() {
            let asked = match i % 5 {
                0 => None,
                1 => Some(request(OTHER, Supports::of(SUPPORTS))),
                2 => Some(json!({"family": "swbf2"})),
                _ => Some(request(TOKEN, Supports::of(SUPPORTS))),
            };
            if let (Some(asked), Some(object)) = (&asked, case.hello.as_object_mut()) { object.insert("battle".into(), asked.clone()); }
            let (accept, code, reason, role) = decide(&case, Some(&match_));
            let version = case.hello.get("protocol") == Some(&json!(network_contract::PROTOCOL))
                && case.hello.get("profile") == Some(&json!(network_contract::PROFILE))
                && case.hello.get("simulation") == Some(&json!(network_contract::SIMULATION));
            if !version { assert!(!accept && code == close_code::VERSION as u64, "{}", case.hello); continue; }
            if case.banned || case.active >= 8 { assert!(!accept && code == close_code::REJECTED as u64); continue; }
            match i % 5 {
                0 | 1 => assert_eq!((accept, code, reason.as_str()), (false, close_code::REJECTED as u64, MATCH_CHANGED)),
                2 => assert!(!accept && code == close_code::PROTOCOL as u64),
                _ => {
                    assert!(accept);
                    // Only the verified digest gives the battle role; the
                    // configured label sits out like any other digest.
                    let digest = case.hello.get("content") == Some(&json!(FINGERPRINT));
                    assert_eq!(role.is_none(), digest);
                    if case.hello.get("content") == Some(&json!(CONTENT)) { assert_eq!(role, Some("content-mismatch")); }
                    *roles.entry(role.unwrap_or("battle").to_string()).or_default() += 1;
                }
            }
        }
        // Every role is reached by the corpus.
        assert_eq!(roles.len(), 3, "{roles:?}");
    }

    // A 2004 battle admits a client of this version that asks to sit it out (it has not prepared the 2004 game), in
    // that role alone; the same hello without the request, or of another version, is decided as released.
    #[test]
    fn a_2004_battle_admits_a_client_that_asks_to_sit_it_out_in_that_role() {
        let hello = |content: Value, sit_out: bool, protocol: usize| {
            let mut hello = json!({"protocol": protocol, "profile": network_contract::PROFILE, "simulation": network_contract::SIMULATION,
                "content": content, "name": "P"});
            if sit_out { hello["sitOut"] = json!(true); }
            Case { hello, banned: false, active: 0 }
        };
        let (accept, _, _, role) = decide(&hello(Value::Null, true, network_contract::PROTOCOL), None);
        assert_eq!((accept, role), (true, Some("missing-content")));
        let (accept, code, reason, _) = decide(&hello(Value::Null, false, network_contract::PROTOCOL), None);
        assert_eq!((accept, code as usize), (false, close_code::VERSION), "without the request, as released: {reason}");
        let (accept, code, _, _) = decide(&hello(Value::Null, true, network_contract::PROTOCOL - 1), None);
        assert_eq!((accept, code as usize), (false, close_code::VERSION), "another version is refused first");
        let (accept, _, _, role) = decide(&hello(json!(FINGERPRINT), false, network_contract::PROTOCOL), None);
        assert_eq!((accept, role), (true, None), "a client with the battle's content plays it");
    }

    // A server one revision ahead, and a client one revision ahead.
    #[test]
    fn a_future_revision_refuses_one_match_with_the_update_text() {
        let ours = json!({"protocol": network_contract::PROTOCOL, "profile": network_contract::PROFILE,
            "simulation": network_contract::SIMULATION, "content": FINGERPRINT, "name": "P"});
        let joining = |supports: Supports| { let mut hello = ours.clone(); hello["battle"] = request(TOKEN, supports); Case { hello, banned: false, active: 0 } };
        let future_server = eli(&[WRITES[0], Entry { kind: SOLDIER, revision: 3, required: true }]);
        let version_refusal = (false, close_code::VERSION as u64);
        let (accept, code, reason, _) = decide(&joining(Supports::of(SUPPORTS)), Some(&future_server));
        assert_eq!((accept, code), version_refusal);
        assert!(reason.starts_with("Your game is older than this server's Battlefront II battle"), "{reason}");
        // The same refusal applies to a client that only predicts the old soldier movement.
        let mut old = Supports::of(SUPPORTS);
        *old.kinds.iter_mut().find(|s| s.kind == SOLDIER).unwrap() = Support { kind: SOLDIER, min: 1, max: 1 };
        let (accept, code, reason, _) = decide(&joining(old), Some(&eli(WRITES)));
        assert_eq!((accept, code), version_refusal);
        assert!(reason.starts_with("Your game is older than this server's Battlefront II battle"), "{reason}");
        // The same client still joins the server's 2004 battle, as released.
        assert!(decide(&Case { hello: ours.clone(), banned: false, active: 0 }, None).0);
        // A future optional record does not refuse; a required one does.
        let optional = eli(&[WRITES[0], WRITES[1], Entry { kind: 99, revision: 1, required: false }]);
        assert!(decide(&joining(Supports::of(SUPPORTS)), Some(&optional)).0);
        let required = eli(&[WRITES[0], WRITES[1], Entry { kind: 99, revision: 1, required: true }]);
        assert_eq!(decide(&joining(Supports::of(SUPPORTS)), Some(&required)).1, close_code::VERSION as u64);
        // A newer client that still implements this build's revisions joins it.
        let support = |kind, min, max| Support { kind, min, max };
        let newer = Supports::of(&[support(1, 1, 2), support(SOLDIER, 2, 3), support(3, 2, 2), support(24, 1, 2), support(26, 1, 1), support(28, 1, 1), support(99, 1, 1)]);
        assert!(decide(&joining(newer), Some(&eli(WRITES))).0);
        // One that no longer implements them is told the server is older.
        let (accept, _, reason, _) = decide(&joining(Supports::of(&[support(1, 2, 2), support(SOLDIER, 3, 3), support(26, 2, 2)])), Some(&eli(WRITES)));
        assert!(!accept && reason.contains("once the server updates"), "{reason}");
    }

    #[test]
    fn only_a_2005_match_names_itself_in_the_server_hello() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (mut relays, mut bindings) = (Relays::default(), Bindings::default());
        let mut no = |_: &str| false;
        let match_ = eli(WRITES);
        for (descriptor, keys) in [(None, 5), (Some(&match_), 6)] {
            let mut sink = PollSink { existing: None, room: &mut Default::default(), ordinary_players: 0, access: &Default::default(), socket: &socket, relays: &mut relays, bindings: &mut bindings, now_ms: 0., content: CONTENT,
                fingerprint: FINGERPRINT, play: None, descriptor, max_players: 8, active_spectators: 0, world_spectators: false, active_players: 0, password: None, battle_mod: None, is_banned: &mut no,
                admitted: Vec::new(), messages: Vec::new(), message_budget: HashMap::new(), paths: Vec::new(), closed: Vec::new() };
            let hello = sink.on_hello();
            assert_eq!(hello.as_object().unwrap().len(), keys);
            assert_eq!(hello.get("battle").map(|b| Descriptor::read(b).unwrap()), descriptor.cloned());
            assert_eq!(hello["content"], if descriptor.is_some() { FINGERPRINT } else { CONTENT });
        }
        assert_eq!(match_event("?map=a", 5).to_string(), r#"{"delayMs":5,"query":"?map=a","type":"match"}"#);
        assert_eq!(match_event("?map=swbf2/kam9&match=00", 5).to_string(), r#"{"delayMs":5,"query":"?map=swbf2/kam9&match=00","type":"match"}"#);
    }

    // The largest answer a 2005 match writes, whatever the operator's content
    // label, through the real signed handshake.
    #[test]
    fn the_largest_2005_answer_fits_the_signed_handshake() {
        use bfe_transport::{crypto::{Identity, RetryTokens}, handshake::{ClientHandshake, Event, ServerHandshakes}, layout::limits};
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (mut relays, mut bindings) = (Relays::default(), Bindings::default());
        let mut no = |_: &str| false;
        let table: Vec<Entry> = (1..=32).map(|kind| Entry { kind, revision: u16::MAX, required: true }).collect();
        let longest = Descriptor { mode: "m".repeat(32), map: format!("swbf2/{}", "k".repeat(32)), token: "f".repeat(32),
            records: Table::of(&table) };
        let label = "l".repeat(4_000);
        let mut files = bfe_content::files::MemFiles::default();
        files.insert("maps/yard/map.json", br#"{"family":"swbf2","missions":{"yard_c":{"sides":["blue"]}}}"#.to_vec());
        let (_, mut data) = bfe_content_admission::fingerprint::compare::describe(&files, "?map=yard&mission=yard_c&side=blue").unwrap();
        data["prepared"] = u32::MAX.into();
        let mut sink = PollSink { existing: None, room: &mut Default::default(), ordinary_players: 0, access: &Default::default(), socket: &socket, relays: &mut relays, bindings: &mut bindings, now_ms: 0., content: &label,
            fingerprint: FINGERPRINT, play: Some(&data), descriptor: Some(&longest), max_players: 8, active_spectators: 0, world_spectators: false, active_players: 0, password: None, battle_mod: None, is_banned: &mut no,
            admitted: Vec::new(), messages: Vec::new(), message_budget: HashMap::new(), paths: Vec::new(), closed: Vec::new() };
        let answer = sink.on_hello();
        let length = serde_json::to_vec(&answer).unwrap().len();
        println!("largest 2005 answer {length} bytes, limit {}", limits::MAX_HELLO);
        assert!(answer["content"] == FINGERPRINT && answer["data"] == data && length <= limits::MAX_HELLO - 100, "{length}");
        let (server_id, client_id) = (Identity::from_seed([5; 32]), Identity::from_seed([6; 32]));
        let mut server = ServerHandshakes::new(server_id.clone(), RetryTokens::from_secret([7; 32], 10_000.));
        let hello = serde_json::to_vec(&json!({"protocol": bfe_transport::layout::network_contract::PROTOCOL})).unwrap();
        let mut client = ClientHandshake::new(client_id, server_id.id, &hello).unwrap();
        let mut initiation = [0; limits::INITIATION_BYTES];
        client.initiation(&[], &mut initiation).unwrap();
        let response = server.initiation(&initiation, "127.0.0.1:40000", "127.0.0.1", false, &answer, 100., |_| false).unwrap();
        assert_eq!(client.receive(&response), Event::Established);
        assert_eq!(serde_json::from_slice::<Value>(&client.server_hello).unwrap(), answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_refusal_says_which_side_is_out_of_date() {
        let ours: u64 = network_contract::SIMULATION.trim_start_matches("bfe-sim-").parse().unwrap();
        let p = network_contract::PROTOCOL;
        let older = version_refusal(p, network_contract::PROFILE, &format!("bfe-sim-{}", ours - 1));
        assert!(older.starts_with("Your game is older than this server"), "{older}");
        assert!(older.contains(&format!("simulation {}, this server: {ours}", ours - 1)), "{older}");
        let newer = version_refusal(p, network_contract::PROFILE, &format!("bfe-sim-{}", ours + 1));
        assert!(newer.starts_with("This server runs an older version"), "{newer}");
        assert!(version_refusal(p - 1, "old", "").starts_with("Your game is older"));
        let data = version_refusal(p, network_contract::PROFILE, network_contract::SIMULATION);
        assert!(data.starts_with("Your game data differs"), "{data}");
        assert!(older.len() < 200 && newer.len() < 200);
    }
}

#[cfg(test)]
#[path = "external_routing_tests.rs"]
mod external_routing_tests;
