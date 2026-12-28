//! End-to-end lobby RTT for native directory rows that a plain connection
//! does not measure: rows without a public game port, and direct-only rows
//! whose listed port did not answer (their router is opened as a join does).
use bfe_transport::turn::{TurnClient, TurnEvent, TurnState};
use crate::browser::{BrowserState, PingState, ServerBrowser, ServerBrowserService, ServerEntry, Source};
use crate::identity::{default_identity_path, is_lower_hex_64, PlayerIdentity};
use crate::master::{resolve_master_url, MasterClient, MasterIpFamily};
use crate::rendezvous::{self, Candidate, Signalling};
use bfe_transport::handshake::{ClientHandshake, Event};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Automatic measurements in the native Internet directory. LAN discovery,
/// explicit connections and the game transport have separate policies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(usize)]
pub enum PingMode {
    #[default]
    Standard,
    Private,
    Disabled,
}

// Upper bits distinguish old workers even after switching back to the same mode.
static POLICY: AtomicUsize = AtomicUsize::new(0);
static RELAY_GAME: AtomicBool = AtomicBool::new(false);

pub fn set_preferences(mode: PingMode, always_relay: bool) {
    RELAY_GAME.store(always_relay, Ordering::Release);
    let _ = POLICY.try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
        (old & 3 != mode as usize).then(|| (old & !3).wrapping_add(4) | mode as usize)
    });
}

pub fn always_relay() -> bool { RELAY_GAME.load(Ordering::Acquire) }

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Policy(usize);

impl Policy {
    pub(crate) fn current() -> Self { Self(POLICY.load(Ordering::Acquire)) }
    fn mode(self) -> PingMode {
        match self.0 & 3 {
            0 => PingMode::Standard,
            1 => PingMode::Private,
            _ => PingMode::Disabled,
        }
    }
    pub(crate) fn direct(self) -> bool { self.mode() == PingMode::Standard && self == Self::current() }
}


pub use bfe_transport::endpoint::public_ipv4;

const BATCH: usize = 12;
const INTERVAL: Duration = Duration::from_secs(26);
/// A failed check is repeated this many times per refresh, one interval apart.
const TRIES: u8 = 3;
/// The longest round trip shown. Every request is answered once and named in
/// its answer, so a late answer is never taken for a quick one.
const LATE: Duration = Duration::from_millis(2_500);
/// How long an earlier reading may stand in after a refresh.
const EARLIER: Duration = Duration::from_secs(300);
/// Openings sent to one direct-only server, and the time between two.
const KNOCKS: usize = 5;
const KNOCK_EVERY: Duration = Duration::from_millis(500);

enum Report {
    Measured(String, u32),
    /// The servers were asked: a row without a reading did not answer.
    Asked,
}

fn open(s: &ServerEntry) -> bool { s.latency_ms.is_none() || s.ping == PingState::Earlier }

// Answers over the server's relay or tunnel.
fn relayed(s: &ServerEntry) -> bool {
    s.address.is_none() && s.endpoints.is_empty() && is_lower_hex_64(&s.id)
        && matches!(s.relay_policy.as_deref(), Some("always" | "auto"))
}

// Lists its game port, and that port did not answer the plain check.
fn listed_direct(s: &ServerEntry) -> bool {
    s.relay_policy.as_deref() == Some("never") && !s.endpoints.is_empty() && is_lower_hex_64(&s.id)
}

pub(crate) fn eligible(s: &ServerEntry) -> bool { open(s) && (relayed(s) || listed_direct(s)) }

/// One row to measure; `paths` are the listed game ports of a direct-only server.
struct Target {
    id: String,
    paths: Vec<SocketAddr>,
}

impl Target {
    fn new(s: &ServerEntry) -> Self {
        let paths = if !listed_direct(s) { Vec::new() } else {
            s.endpoints.iter().take(crate::ping::MAX_PING_ENDPOINTS)
                .filter(|e| e.port != 0 && e.transport.as_deref().is_none_or(|t| t == "udp"))
                .filter_map(|e| Some(SocketAddr::new(crate::direct::strip_host_brackets(&e.address).parse().ok()?, e.port)))
                .collect()
        };
        Self { id: s.id.clone(), paths }
    }
}

#[derive(Default)]
pub struct BrowserPings {
    policy: Policy,
    token: crate::browser::RefreshToken,
    attempted: HashSet<String>,
    tries: HashMap<String, u8>,
    known: HashMap<String, (u32, Instant)>,
    more: bool,
    cursor: usize,
    last: Option<Instant>,
    asked: Vec<String>,
    rx: Option<Receiver<Report>>,
}

impl BrowserPings {
    /// Called from the lobby only after the directory has published its rows.
    pub fn poll(&mut self, browser: &mut ServerBrowser) -> bool {
        if browser.source() != Source::Internet || browser.state() != &BrowserState::Ready
            || browser.is_busy() || !browser.stale().is_empty() {
            return false;
        }
        let policy = Policy::current();
        let changed_mode = policy != self.policy;
        let token = browser.active_load_token();
        if changed_mode {
            self.policy = policy;
            self.rx = None;
            self.asked.clear();
            self.known.clear();
            if token == self.token || !policy.direct() {
                browser.clear_internet_pings();
            }
        }
        let mut changed = changed_mode;
        if changed_mode || token != self.token {
            self.token = token;
            // A batch still under way keeps its rows: its readings are this list's too.
            self.attempted = self.asked.iter().cloned().collect();
            self.tries.clear();
            self.more = true;
            changed |= self.label(browser);
        }
        if policy.mode() == PingMode::Disabled { return changed; }
        if self.more && self.rx.is_none() && self.last.is_none_or(|t| t.elapsed() >= INTERVAL) {
            let ids = self.targets(browser);
            if !ids.is_empty() {
                let targets = ids.iter()
                    .filter_map(|id| browser.servers().iter().find(|s| s.id == *id)).map(Target::new).collect();
                self.last = Some(Instant::now());
                self.asked = ids;
                let (tx, rx) = mpsc::channel();
                self.rx = Some(rx);
                let _ = std::thread::Builder::new().name("bfe-lobby-ping".into()).spawn(move || {
                    let _ = measure(policy, targets, tx);
                });
            }
        }
        changed | self.collect(browser)
    }

    // Every row of a new list starts with what is known: an earlier reading, or
    // why there will be none.
    fn label(&self, browser: &mut ServerBrowser) -> bool {
        let mode = self.policy.mode();
        let mut notes = Vec::new();
        for s in browser.servers().iter().filter(|s| s.latency_ms.is_none()) {
            let earlier = self.known.get(&s.id).filter(|(_, at)| at.elapsed() < EARLIER).map(|(ms, _)| *ms);
            let state = match mode {
                PingMode::Disabled => PingState::Off,
                PingMode::Private if !relayed(s) => PingState::Off,
                _ if !eligible(s) => PingState::NoAnswer,
                _ if earlier.is_some() => PingState::Earlier,
                _ => PingState::Open,
            };
            notes.push((s.id.clone(), earlier.filter(|_| state == PingState::Earlier), state));
        }
        let mut changed = false;
        for (id, ms, state) in notes { changed |= browser.note_ping(&id, ms, state); }
        changed
    }

    fn collect(&mut self, browser: &mut ServerBrowser) -> bool {
        let Some(rx) = &self.rx else { return false };
        let mut changed = false;
        let mut answered = false;
        loop {
            match rx.try_recv() {
                Ok(Report::Measured(id, ms)) => {
                    changed |= browser.apply_ping(self.token, &id, ms);
                    self.asked.retain(|asked| *asked != id);
                    self.known.insert(id, (ms, Instant::now()));
                }
                Ok(Report::Asked) => answered = true,
                Err(mpsc::TryRecvError::Empty) => {
                    // `Asked` is the last word of a batch.
                    if !answered { return changed; }
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
        self.rx = None;
        for id in std::mem::take(&mut self.asked) {
            let tries = self.tries.entry(id.clone()).or_default();
            *tries += 1;
            // One silent check may be a lost packet, so an earlier reading outlives it.
            let had = browser.servers().iter().any(|s| s.id == id && s.latency_ms.is_some());
            if *tries >= TRIES || answered && (*tries > 1 || !had) {
                self.known.remove(&id);
                changed |= browser.note_ping(&id, None, PingState::NoAnswer);
            }
            if *tries < TRIES {
                self.attempted.remove(&id);
                self.more = true;
            }
        }
        changed
    }
}

impl BrowserPings {
    // Keep advancing through long directories across refreshes. A numeric
    // filter can hide unmeasured rows, so those are still considered last.
    fn targets(&mut self, browser: &ServerBrowser) -> Vec<String> {
        let direct = self.policy.mode() == PingMode::Standard;
        let rows = browser.rows();
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for row in rows.into_iter().chain(browser.servers()) {
            if eligible(row) && (direct || relayed(row)) && !self.attempted.contains(&row.id) && seen.insert(&row.id) {
                ids.push(row.id.clone());
            }
        }
        self.more = ids.len() > BATCH;
        if !ids.is_empty() {
            let count = ids.len();
            let start = self.cursor % count;
            ids.rotate_left(start);
            if let Some(i) = ids.iter().position(|id| Some(id.as_str()) == browser.selected_id()) {
                let selected = ids.remove(i);
                ids.insert(0, selected);
            }
            if self.more { self.cursor = (start + BATCH - 1) % count; }
            ids.truncate(BATCH);
            self.attempted.extend(ids.iter().cloned());
        }
        ids
    }
}

#[derive(serde::Deserialize)]
struct Envelope {
    from: String,
    #[serde(rename = "type")]
    kind: String,
    payload: String,
}

#[derive(serde::Deserialize)]
struct Answer {
    latency: u8,
    nonce: String,
    endpoint: SocketAddrV4,
    query: String,
    reply: String,
}

struct Pending {
    id: String,
    nonce: String,
    paths: Vec<SocketAddrV4>,
}

fn ticket(text: &str, pending: &mut [Pending], version: u8) -> Option<(String, Answer)> {
    let envelope: Envelope = serde_json::from_str(text).ok()?;
    if envelope.kind != "answer" { return None; }
    let answer: Answer = serde_json::from_str(&envelope.payload).ok()?;
    let item = pending.iter_mut().find(|p| p.id == envelope.from && p.nonce == answer.nonce)?;
    let valid = |s: &str, prefix: &str| s.len() == 36 && s.strip_prefix(prefix)
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_hexdigit()));
    if answer.latency != version || answer.endpoint.port() == 0 || !public_ipv4(*answer.endpoint.ip())
        || !valid(&answer.query, "BFP?") || !valid(&answer.reply, "BFP!")
        || item.paths.len() >= 2 || item.paths.contains(&answer.endpoint) {
        return None;
    }
    item.paths.push(answer.endpoint);
    Some((envelope.from, answer))
}

// The browser has one socket connected exclusively to the directory's TURN
// service. A listing or signalling answer can never become a socket target.
struct PrivateRoute {
    udp: UdpSocket,
    turn: TurnClient,
    opened: Instant,
}

impl PrivateRoute {
    fn open(server: SocketAddr, user: &str, password: &str) -> Option<(Self, Ipv4Addr)> {
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        udp.connect(server).ok()?;
        udp.set_read_timeout(Some(Duration::from_millis(3))).ok()?;
        let mut route = Self {
            udp, turn: TurnClient::new(server, user, password), opened: Instant::now(),
        };
        route.turn.allocate(0.);
        while route.opened.elapsed() < Duration::from_secs(2) {
            route.step(&mut [])?;
            let event = route.turn.events().next();
            if let Some(event) = event {
                match event {
                    TurnEvent::Ready { relayed, mapped, .. } => {
                        let ip = relay_address(relayed, mapped)?;
                        return Some((route, ip));
                    }
                    TurnEvent::Failed(_) => return None,
                }
            }
        }
        None
    }

    fn now(&self) -> f64 { self.opened.elapsed().as_secs_f64() * 1000. }

    fn flush(&mut self) -> Option<()> {
        for packet in self.turn.transmit() {
            self.udp.send(&packet).ok()?;
        }
        Some(())
    }

    fn step(&mut self, probes: &mut [Probe]) -> Option<()> {
        let now = self.now();
        self.turn.poll(now);
        self.flush()?;
        let mut buf = [0; 1500];
        let n = match self.udp.recv(&mut buf) {
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Some(()),
            Err(_) => return None,
        };
        let received = Instant::now();
        let now = self.now();
        if let Some((from, data)) = self.turn.handle(&buf[..n], now) {
            for probe in probes {
                probe.receive(from, data, received);
            }
        }
        Some(())
    }

}

enum Route {
    Standard(Vec<UdpSocket>),
    Private(Box<PrivateRoute>),
}

/// What signalling learned for the measuring thread.
enum Path {
    Ticket(String, Answer),
    /// Addresses a direct-only server opened its router from.
    Punched(String, Vec<SocketAddr>),
}

/// The measurement of one direct-only server: the opening of a game handshake,
/// answered by the server's signed response. It is never confirmed, so no
/// session or player slot comes of it.
struct Knock {
    id: String,
    expected: [u8; 32],
    paths: Vec<SocketAddr>,
    sent: Vec<(SocketAddr, ClientHandshake, Instant)>,
    rounds: usize,
    next: Instant,
}

impl Knock {
    fn new(target: &Target) -> Option<Self> {
        let mut expected = [0; 32];
        for (i, byte) in expected.iter_mut().enumerate() {
            *byte = u8::from_str_radix(target.id.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Self { id: target.id.clone(), expected, paths: target.paths.clone(), sent: Vec::new(), rounds: 0, next: Instant::now() })
    }

    // Each opening is a handshake of its own, so its answer names the opening it
    // answers and a lost or late packet never distorts the time.
    fn send(&mut self, udp: &[UdpSocket], identity: &PlayerIdentity) {
        if self.rounds >= KNOCKS || Instant::now() < self.next { return; }
        self.rounds += 1;
        self.next = Instant::now() + KNOCK_EVERY;
        for path in &self.paths {
            let Some(udp) = udp.iter().find(|u| u.local_addr().is_ok_and(|a| a.is_ipv6() == path.is_ipv6())) else { continue };
            let Ok(hello) = ClientHandshake::new(identity.transport_identity(), self.expected, b"{}") else { continue };
            let mut packet = [0; bfe_transport::layout::limits::INITIATION_BYTES];
            if hello.initiation(&[], &mut packet).is_err() { continue; }
            let at = Instant::now();
            if udp.send_to(&packet, path).is_ok() { self.sent.push((*path, hello, at)); }
        }
    }

    fn receive(&mut self, from: SocketAddr, bytes: &[u8], at: Instant) -> Option<u32> {
        let (_, hello, sent) = self.sent.iter_mut().find(|(path, hello, _)| *path == from
            && bytes.get(2..6) == Some(hello.session.to_le_bytes().as_slice()))?;
        let elapsed = at.saturating_duration_since(*sent);
        (matches!(hello.receive(bytes), Event::Established | Event::Retry | Event::Version(_)) && elapsed <= LATE)
            .then(|| elapsed.as_millis().max(1) as u32)
    }
}

impl Route {
    fn step(&mut self, probes: &mut [Probe], knocks: &mut Vec<Knock>) -> Option<Vec<(String, u32)>> {
        let mut answered = Vec::new();
        match self {
            Self::Private(route) => route.step(probes)?,
            Self::Standard(sockets) => {
                let mut buf = [0; 1500];
                for udp in sockets {
                    let Ok((n, from)) = udp.recv_from(&mut buf) else { continue };
                    let at = Instant::now();
                    for probe in &mut *probes { probe.receive(from, &buf[..n], at); }
                    let Some((i, ms)) = knocks.iter_mut().enumerate()
                        .find_map(|(i, k)| Some((i, k.receive(from, &buf[..n], at)?))) else { continue };
                    answered.push((knocks.swap_remove(i).id, ms));
                }
            }
        }
        Some(answered)
    }

    fn send(&mut self, p: &mut Probe, policy: Policy) {
        let peer = SocketAddr::V4(p.answer.endpoint);
        let query = p.answer.query.as_bytes();
        match self {
            Self::Standard(udp) if policy.direct() => {
                p.sent = Some(Instant::now());
                let _ = udp[0].send_to(query, peer);
            }
            Self::Private(route) if route.turn.permission_ready(peer.ip()) => {
                let mut bytes = Vec::new();
                if route.turn.send_to(peer, query, &mut bytes, route.now()) {
                    p.sent = Some(Instant::now());
                    let _ = route.udp.send(&bytes);
                }
            }
            _ => {}
        }
    }

    /// `measured` names the servers that need no second offer.
    fn run(&mut self, policy: Policy, identity: &PlayerIdentity, mut knocks: Vec<Knock>, rx: Receiver<Path>,
        tx: &Sender<Report>, measured: &Mutex<HashSet<String>>) -> Option<()> {
        let mut probes: Vec<Probe> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut receiving = true;
        while policy == Policy::current() && Instant::now() < deadline
            && (receiving || !probes.is_empty() || !knocks.is_empty()) {
            loop {
                match rx.try_recv() {
                    Ok(Path::Ticket(id, answer)) => {
                        if let Self::Private(route) = self {
                            route.turn.permit(&[(*answer.endpoint.ip()).into()], route.now());
                        }
                        probes.push(Probe { id, answer, sent: None, result: None });
                    }
                    Ok(Path::Punched(id, paths)) => {
                        let Some(knock) = knocks.iter_mut().find(|k| k.id == id) else { continue };
                        for path in paths {
                            if knock.paths.len() < 8 && !knock.paths.contains(&path) { knock.paths.push(path); }
                        }
                        // The router is open now: do not wait for the next turn.
                        knock.next = Instant::now();
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => { receiving = false; break; }
                }
            }
            for p in &mut probes {
                if p.sent.is_none() { self.send(p, policy); }
            }
            if let Self::Standard(udp) = self {
                for knock in &mut knocks { knock.send(udp, identity); }
            }
            let answered = self.step(&mut probes, &mut knocks)?;
            for (id, ms) in answered.into_iter().chain(probes.iter().filter_map(|p| Some((p.id.clone(), p.result?)))) {
                // A server may answer on two paths; the first is shown.
                if measured.lock().ok()?.insert(id.clone()) {
                    tx.send(Report::Measured(id, ms)).ok()?;
                }
            }
            probes.retain(|p| p.result.is_none() && p.sent.is_none_or(|t| t.elapsed() < LATE));
            knocks.retain(|k| k.rounds < KNOCKS || k.sent.last().is_some_and(|(.., at)| at.elapsed() < LATE));
            if matches!(self, Self::Private(route) if route.turn.state() != TurnState::Ready) { break; }
        }
        Some(())
    }
}

impl Drop for PrivateRoute {
    fn drop(&mut self) {
        self.turn.close();
        let _ = self.flush();
    }
}

// Never advertise the mapped client address, even if a misconfigured
// relay returns the same address in both attributes.
fn relay_address(relayed: SocketAddr, mapped: Option<SocketAddr>) -> Option<Ipv4Addr> {
    let SocketAddr::V4(relay) = relayed else { return None };
    let ip = *relay.ip();
    (public_ipv4(ip) && relay.port() != 0 && mapped?.ip().to_canonical() != ip).then_some(ip)
}

struct Probe {
    id: String,
    answer: Answer,
    sent: Option<Instant>,
    result: Option<u32>,
}

impl Probe {
    fn receive(&mut self, from: SocketAddr, bytes: &[u8], at: Instant) {
        let Some(sent) = self.sent else { return };
        let elapsed = at.saturating_duration_since(sent);
        if from == SocketAddr::V4(self.answer.endpoint) && bytes == self.answer.reply.as_bytes()
            && elapsed <= LATE {
            self.result = Some(elapsed.as_millis().max(1) as u32);
        }
    }
}

enum Offer {
    Standard(Option<Ipv4Addr>),
    Private(Ipv4Addr),
}

impl Offer {
    fn version(&self) -> u8 {
        match self { Self::Standard(_) => 1, Self::Private(_) => 2 }
    }
    fn payload(&self, nonce: &str) -> String {
        match self {
            Self::Standard(ip) => serde_json::json!({"latency":1, "nonce":nonce, "ip":ip}),
            Self::Private(ip) => serde_json::json!({"latency":2, "nonce":nonce, "relayIp":ip}),
        }.to_string()
    }
}

// The addresses a direct-only server's answer adds: its game port as its router
// shows it, at an address the directory lists, or behind the router we share.
fn punched(text: &str, targets: &[Target], nonces: &[String], own: Option<IpAddr>) -> Option<Path> {
    targets.iter().filter(|t| !t.paths.is_empty()).find_map(|t| {
        let mut paths = rendezvous::parse_answer(text, &t.id, nonces)?;
        let shared = own.is_some_and(|ip| t.paths.iter().any(|p| p.ip() == ip));
        paths.retain(|p| t.paths.iter().any(|listed| listed.ip() == p.ip())
            || shared && matches!(p.ip(), IpAddr::V4(ip) if ip.is_private()));
        Some(Path::Punched(t.id.clone(), paths))
    })
}

fn measure(policy: Policy, targets: Vec<Target>, tx: Sender<Report>) -> Option<()> {
    if policy.mode() == PingMode::Disabled || policy != Policy::current() { return None; }
    let identity = PlayerIdentity::load_or_create(&default_identity_path()?).ok()?;
    let master = MasterClient::with_options(resolve_master_url(), identity.clone(),
        Duration::from_secs(2), Duration::ZERO, MasterIpFamily::Any);
    // The directory gives no relay for a direct-only server.
    let credentials = targets.iter().find(|t| t.paths.is_empty())
        .and_then(|t| master.relay_credentials(Some(&t.id)).ok());
    let host = credentials.as_ref().and_then(|c| rendezvous::stun_from_turn_urls(&c.urls));
    let server = host.or_else(|| rendezvous::default_stun(&master))
        .and_then(|host| bfe_transport::resolve::address(&host, Instant::now() + Duration::from_secs(1))
            .ok()?.find(SocketAddr::is_ipv4));
    if policy != Policy::current() { return None; }
    let mut candidates = Vec::new();
    let (mut route, offer) = match policy.mode() {
        PingMode::Standard => {
            let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
            // TURN on the host needs this permission. A tunnel can still answer without STUN.
            let mapped = server.and_then(|s| rendezvous::reflexive(&udp, s, Duration::from_secs(1)));
            let ip = mapped.and_then(|addr| match addr {
                    SocketAddr::V4(v4) if public_ipv4(*v4.ip()) => Some(*v4.ip()),
                    _ => None,
                });
            candidates.extend(mapped.map(|address| Candidate { address, kind: "srflx" }));
            let mut sockets = vec![udp];
            // An IPv6 server behind a firewall opens it for this address.
            if let Some(path) = targets.iter().flat_map(|t| &t.paths).find(|p| p.is_ipv6()) {
                if let (Some(ip), Ok(udp)) = (rendezvous::local_address(*path), UdpSocket::bind("[::]:0")) {
                    if let Ok(local) = udp.local_addr() {
                        candidates.push(Candidate { address: SocketAddr::new(ip, local.port()), kind: "host" });
                        sockets.push(udp);
                    }
                }
            }
            for udp in &sockets { udp.set_read_timeout(Some(Duration::from_millis(3))).ok()?; }
            (Route::Standard(sockets), Offer::Standard(ip))
        }
        PingMode::Private => {
            let credentials = credentials?;
            let (route, relay) = PrivateRoute::open(server?, &credentials.username, &credentials.credential)?;
            (Route::Private(Box::new(route)), Offer::Private(relay))
        }
        PingMode::Disabled => return None,
    };
    if policy != Policy::current() { return None; }
    let own = candidates.first().map(|c| c.address.ip());
    let version = offer.version();
    let mut pending: Vec<Pending> = Vec::new();
    let mut nonces = Vec::new();
    // Signalling reads can wait tens of milliseconds. Keep them off the RTT clock.
    let (paths, rx) = mpsc::sync_channel(BATCH * 4);
    let measured = Arc::new(Mutex::new(HashSet::new()));
    let knocks: Vec<Knock> = targets.iter().filter(|t| !t.paths.is_empty()).filter_map(Knock::new).collect();
    let mut socket = Signalling::for_browser(&master);
    // Without signalling a listed port can still be tried, but silence proves nothing.
    if socket.is_none() && knocks.is_empty() { return None; }
    let worker = {
        let (tx, measured) = (tx.clone(), measured.clone());
        std::thread::Builder::new().name("bfe-browser-rtt".into())
            .spawn(move || route.run(policy, &identity, knocks, rx, &tx, &measured)).ok()?
    };
    let start = Instant::now();
    // The second offer covers a lost offer, answer or query. A server from
    // before Preview 501 takes one per window and only answers the first.
    let mut offers = 0;
    let mut heard = true;
    while let Some(link) = socket.as_mut() {
        if policy != Policy::current() || start.elapsed() >= Duration::from_secs(5)
            || measured.lock().ok()?.len() >= targets.len() { break; }
        if offers == 0 || offers == 1 && start.elapsed() >= Duration::from_millis(2_200) {
            offers += 1;
            let done = measured.lock().ok()?.clone();
            for target in targets.iter().filter(|t| !done.contains(&t.id)) {
                let nonce = rendezvous::new_nonce().ok()?;
                let payload = if target.paths.is_empty() { offer.payload(&nonce) }
                    else { rendezvous::offer_payload(&nonce, &candidates) };
                heard &= link.send(&target.id, "offer", &payload).is_ok();
                if target.paths.is_empty() {
                    pending.push(Pending { id: target.id.clone(), nonce, paths: Vec::new() });
                } else { nonces.push(nonce); }
            }
        }
        let text = match link.receive(Duration::from_millis(100)) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(_) => { heard = false; break }
        };
        let path = match ticket(&text, &mut pending, version) {
            Some((id, answer)) => Some(Path::Ticket(id, answer)),
            None => punched(&text, &targets, &nonces, own),
        };
        if path.is_some_and(|path| paths.try_send(path).is_err()) { break; }
    }
    drop(paths);
    heard &= socket.is_some();
    if let Some(socket) = socket { socket.close(); }
    worker.join().ok()??;
    // A directory that broke off or a changed setting says nothing about the servers.
    if heard && policy == Policy::current() { let _ = tx.send(Report::Asked); }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(n: usize) -> ServerEntry {
        ServerEntry { id: format!("{n:064x}"), relay_policy: Some("always".into()), ..Default::default() }
    }

    #[test]
    fn selected_first_measurements_update_only_current_internet_rows() {
        let mut browser = ServerBrowser::default();
        let token = browser.begin_refresh(false).unwrap();
        let mut list: Vec<_> = (1..=20).map(entry).collect();
        list[0].relay_policy = Some("never".into());
        list[1].address = Some("127.0.0.1".into());
        list[2].latency_ms = Some(23);
        list[3].id = "community".into();
        browser.finish_refresh_ok(token, list, 1);
        let selected = entry(19).id;
        browser.select(Some(&selected));
        let mut pings = BrowserPings::default();
        let first = pings.targets(&browser);
        assert!(pings.more);
        let rest = pings.targets(&browser);
        assert_eq!(rest.len(), 4);
        assert!(!pings.more && rest.iter().all(|id| !first.contains(id)));
        assert_eq!(first.len(), BATCH);
        assert_eq!(first[0], selected);
        assert!((1..=4).all(|n| !first.contains(&entry(n).id)));
        assert!(browser.apply_ping(token, &selected, 42));
        assert_eq!(browser.selected().unwrap().latency_ms, Some(42));
        assert!(!browser.apply_ping(token, &selected, 9));
        let next = browser.begin_refresh(false).unwrap();
        browser.finish_refresh_ok(next, vec![entry(19)], 2);
        assert!(!browser.apply_ping(token, &selected, 55));
        assert!(browser.servers()[0].latency_ms.is_none());
        browser.set_source(Source::Lan);
        assert!(!browser.apply_ping(next, &selected, 55));
    }

    #[test]
    fn offers_match_the_requested_server_nonce_and_two_public_routes_only() {
        let mut pending = [Pending { id: entry(1).id, nonce: "a".repeat(32), paths: vec![] }];
        let msg = |n, value: &str, addr: &str| json!({
            "from":entry(n).id,"type":"answer","payload":json!({"latency":2,
            "nonce":value.repeat(32),"endpoint":addr,"query":format!("BFP?{}", "b".repeat(32)),
            "reply":format!("BFP!{}", "c".repeat(32))}).to_string()
        }).to_string();
        for (n, value, addr) in [(2,"a","1.1.1.1:42"),(1,"b","1.1.1.1:42"),(1,"a","127.0.0.1:42"),
            (1,"a","10.0.0.1:42"),(1,"a","1.1.1.1:0"),(1,"a","[::1]:42")] {
            assert!(ticket(&msg(n,value,addr), &mut pending, 2).is_none());
        }
        assert!(ticket(&msg(1,"a","1.1.1.1:42"), &mut pending, 2).is_some());
        assert!(ticket(&msg(1,"a","1.1.1.1:42"), &mut pending, 2).is_none());
        assert!(ticket(&msg(1,"a","1.1.1.1:43"), &mut pending, 2).is_some());
        assert!(ticket(&msg(1,"a","1.1.1.1:44"), &mut pending, 2).is_none());
    }

    #[test]
    fn standard_and_private_offers_are_distinct_and_version_pinned() {
        assert_eq!(PingMode::default(), PingMode::Standard);
        for mode in [PingMode::Standard, PingMode::Private, PingMode::Disabled] {
            let value = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<PingMode>(&value).unwrap(), mode);
        }
        let nonce = "b".repeat(32);
        let payload = Offer::Standard(Some("8.8.8.8".parse().unwrap())).payload(&nonce);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
            json!({"latency":1,"nonce":nonce,"ip":"8.8.8.8"}));
        let mut pending = [Pending { id:entry(1).id, nonce:nonce.clone(), paths:vec![] }];
        let response = json!({"from":entry(1).id,"type":"answer","payload":json!({
            "latency":1,"nonce":nonce,"endpoint":"1.1.1.1:31000",
            "query":format!("BFP?{nonce}"),"reply":format!("BFP!{nonce}")
        }).to_string()}).to_string();
        assert!(ticket(&response, &mut pending, 2).is_none());
        assert!(ticket(&response, &mut pending, 1).is_some());
    }

    #[test]
    fn only_a_distinct_public_relay_address_can_enter_an_offer() {
        let mapped: SocketAddr = "8.8.4.4:1234".parse().unwrap();
        let relay = "1.1.1.1:49161".parse().unwrap();
        let ip = relay_address(relay, Some(mapped)).unwrap();
        let payload = Offer::Private(ip).payload(&"a".repeat(32));
        assert!(!payload.contains("8.8.4.4"));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
            json!({"latency":2,"nonce":"a".repeat(32),"relayIp":"1.1.1.1"}));
        for addr in ["8.8.4.4:49000", "127.0.0.1:1", "10.1.2.3:99", "1.1.1.1:0"] {
            assert_eq!(relay_address(addr.parse().unwrap(), Some(mapped)), None);
        }
        assert!(relay_address(relay, None).is_none());
    }

    fn listed(rows: Vec<ServerEntry>) -> ServerBrowser {
        let mut browser = ServerBrowser::default();
        let token = browser.begin_refresh(false).unwrap();
        browser.finish_refresh_ok(token, rows, 1);
        browser
    }

    fn direct_only(n: usize) -> ServerEntry {
        serde_json::from_value(json!({"id": entry(n).id, "relayPolicy": "never",
            "endpoints": [{"address": "192.0.2.7", "port": 18461, "transport": "udp"}]})).unwrap()
    }

    // Every row says something: a number, a check under way, or why there is none.
    #[test]
    fn a_row_without_a_reading_says_why() {
        let text = |b: &ServerBrowser| -> Vec<_> { b.servers().iter().map(crate::ping_text).collect() };
        let mut browser = listed(vec![entry(1), direct_only(2)]);
        let mut pings = BrowserPings { policy: Policy::current(), ..Default::default() };
        pings.label(&mut browser);
        assert_eq!(text(&browser), ["\u{2026}", "\u{2026}"]);

        // The checks ended: one server answered and one did not.
        let (tx, rx) = mpsc::channel();
        pings.token = browser.active_load_token();
        pings.asked = vec![entry(1).id, entry(2).id];
        pings.rx = Some(rx);
        tx.send(Report::Measured(entry(1).id, 118)).unwrap();
        tx.send(Report::Asked).unwrap();
        assert!(pings.collect(&mut browser));
        assert_eq!(text(&browser), ["118", "NO ANSWER"]);
        assert!(pings.more, "the silent server is asked again");

        // A refresh keeps the reading on show while it is taken again.
        let token = browser.begin_refresh(false).unwrap();
        browser.finish_refresh_ok(token, vec![entry(1), direct_only(2)], 2);
        pings.token = token;
        pings.label(&mut browser);
        assert_eq!(text(&browser), ["118", "\u{2026}"]);
        assert!(eligible(&browser.servers()[0]));
        assert!(browser.apply_ping(token, &entry(1).id, 121));
        assert_eq!(text(&browser), ["121", "\u{2026}"]);

        // Private browsing measures nothing that would show the player's address.
        set_preferences(PingMode::Private, false);
        pings.policy = Policy::current();
        browser.clear_internet_pings();
        pings.label(&mut browser);
        let private = text(&browser);
        set_preferences(PingMode::Standard, false);
        assert_eq!(private, ["118", "OFF"]);
    }

    // A server may add the port its router shows, never an address the directory does not list.
    #[test]
    fn a_direct_only_answer_names_listed_addresses_only() {
        let row = direct_only(2);
        let targets = [Target::new(&row)];
        let nonce = "a".repeat(32);
        let answer = |address: &str| json!({"from": row.id, "type": "answer", "payload": json!({
            "type": "answer", "udp": 1, "nonce": nonce,
            "candidates": [{"address": address, "port": 40000, "kind": "srflx"}]}).to_string()}).to_string();
        let paths = |address: &str, own: Option<&str>| match punched(&answer(address), &targets,
            std::slice::from_ref(&nonce), own.map(|ip| ip.parse().unwrap())) {
            Some(Path::Punched(_, paths)) => paths,
            _ => Vec::new(),
        };
        assert_eq!(paths("192.0.2.7", None), ["192.0.2.7:40000".parse().unwrap()]);
        assert!(paths("192.0.2.8", None).is_empty());
        assert!(paths("10.0.0.5", None).is_empty());
        assert_eq!(paths("10.0.0.5", Some("192.0.2.7")), ["10.0.0.5:40000".parse().unwrap()]);
    }

    #[test]
    fn only_the_expected_server_reply_counts_after_permission_setup() {
        let peer = "1.1.1.1:49161".parse().unwrap();
        let sent = Instant::now();
        let mut p = Probe {
            id: entry(2).id, sent: None, result: None,
            answer: Answer { endpoint: peer, latency:2, nonce:String::new(),
                query:"BFP?sample".into(), reply:"BFP!answer".into() },
        };
        let at = sent + Duration::from_millis(35);
        p.receive(peer.into(), b"BFP!answer", at);
        assert!(p.result.is_none());
        p.sent = Some(sent);
        p.receive(peer.into(), b"BFP?sample", at);
        p.receive("1.1.1.1:49162".parse().unwrap(), b"BFP!answer", at);
        p.receive(peer.into(), b"BFP!answer", sent + LATE + Duration::from_millis(1));
        assert!(p.result.is_none());
        p.receive(peer.into(), b"BFP!answer", at);
        assert_eq!(p.result, Some(35));
    }
}
