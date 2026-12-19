//! End-to-end lobby RTT for native directory rows without a public game port.
use bfe_transport::turn::{TurnClient, TurnEvent, TurnState};
use crate::browser::{BrowserState, ServerBrowser, ServerBrowserService, ServerEntry, Source};
use crate::identity::{default_identity_path, is_lower_hex_64, PlayerIdentity};
use crate::master::{resolve_master_url, MasterClient, MasterIpFamily};
use crate::rendezvous::{self, Signalling};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender};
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
type Measurement = (String, u32);

pub(crate) fn eligible(s: &ServerEntry) -> bool {
    s.latency_ms.is_none() && s.address.is_none() && s.endpoints.is_empty()
        && matches!(s.relay_policy.as_deref(), Some("always" | "auto"))
        && is_lower_hex_64(&s.id)
}

#[derive(Default)]
pub struct BrowserPings {
    policy: Policy,
    token: crate::browser::RefreshToken,
    attempted: std::collections::HashSet<String>,
    more: bool,
    cursor: usize,
    last: Option<Instant>,
    rx: Option<Receiver<Measurement>>,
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
        if changed_mode {
            self.policy = policy;
            self.rx = None;
            self.attempted.clear();
            self.more = true;
            if browser.active_load_token() == self.token || !policy.direct() {
                browser.clear_internet_pings();
            }
        }
        if policy.mode() == PingMode::Disabled { return changed_mode; }
        let token = browser.active_load_token();
        if token != self.token {
            self.token = token;
            self.rx = None;
            self.attempted.clear();
            self.more = true;
        }
        if self.more && self.last.is_none_or(|t| t.elapsed() >= INTERVAL) {
            let ids = self.targets(browser);
            if !ids.is_empty() {
                self.last = Some(Instant::now());
                let (tx, rx) = mpsc::channel();
                self.rx = Some(rx);
                let _ = std::thread::Builder::new().name("bfe-lobby-ping".into()).spawn(move || {
                    let _ = measure(policy, ids, tx);
                });
            }
        }
        let mut changed = changed_mode;
        if let Some(rx) = &self.rx {
            for (id, ms) in rx.try_iter() {
                changed |= browser.apply_ping(self.token, &id, ms);
            }
        }
        changed
    }
}

impl BrowserPings {
    // Keep advancing through long directories across refreshes. A numeric
    // filter can hide unmeasured rows, so those are still considered last.
    fn targets(&mut self, browser: &ServerBrowser) -> Vec<String> {
        let rows = browser.rows();
        let mut ids = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in rows.into_iter().chain(browser.servers()) {
            if eligible(row) && !self.attempted.contains(&row.id) && seen.insert(&row.id) {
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
    let item = pending.iter_mut().find(|p| p.id == envelope.from)?;
    let answer: Answer = serde_json::from_str(&envelope.payload).ok()?;
    let valid = |s: &str, prefix: &str| s.len() == 36 && s.strip_prefix(prefix)
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_hexdigit()));
    if answer.latency != version || answer.nonce != item.nonce
        || answer.endpoint.port() == 0 || !public_ipv4(*answer.endpoint.ip())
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
    Standard(UdpSocket),
    Private(Box<PrivateRoute>),
}

impl Route {
    fn step(&mut self, probes: &mut [Probe]) -> Option<()> {
        match self {
            Self::Private(route) => route.step(probes),
            Self::Standard(udp) => {
                let mut buf = [0; 37];
                if let Ok((n, from)) = udp.recv_from(&mut buf) {
                    let at = Instant::now();
                    for probe in probes { probe.receive(from, &buf[..n], at); }
                }
                Some(())
            }
        }
    }

    fn send(&mut self, p: &mut Probe, policy: Policy) {
        let peer = SocketAddr::V4(p.answer.endpoint);
        let query = p.answer.query.as_bytes();
        match self {
            Self::Standard(udp) if policy.direct() => {
                p.sent = Some(Instant::now());
                let _ = udp.send_to(query, peer);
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

    fn run(&mut self, policy: Policy, rx: Receiver<(String, Answer)>, tx: Sender<Measurement>) -> Option<()> {
        let mut probes = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut receiving = true;
        while policy == Policy::current() && Instant::now() < deadline && (receiving || !probes.is_empty()) {
            loop {
                match rx.try_recv() {
                    Ok((id, answer)) => {
                        if let Self::Private(route) = self {
                            route.turn.permit(&[(*answer.endpoint.ip()).into()], route.now());
                        }
                        probes.push(Probe { id, answer, sent: None, result: None });
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => { receiving = false; break; }
                }
            }
            for p in &mut probes {
                if p.sent.is_none() { self.send(p, policy); }
            }
            self.step(&mut probes)?;
            for p in &probes {
                if let Some(ms) = p.result { tx.send((p.id.clone(), ms)).ok()?; }
            }
            probes.retain(|p| p.result.is_none() && p.sent.is_none_or(|t| t.elapsed() < Duration::from_secs(1)));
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
            && elapsed <= Duration::from_secs(1) {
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

fn measure(policy: Policy, ids: Vec<String>, tx: Sender<Measurement>) -> Option<()> {
    if policy.mode() == PingMode::Disabled || policy != Policy::current() { return None; }
    let identity = PlayerIdentity::load_or_create(&default_identity_path()?).ok()?;
    let master = MasterClient::with_options(resolve_master_url(), identity,
        Duration::from_secs(2), Duration::ZERO, MasterIpFamily::Any);
    let credentials = master.relay_credentials(Some(ids.first()?)).ok();
    let server = credentials.as_ref().and_then(|c| rendezvous::stun_from_turn_urls(&c.urls))
        .and_then(|host| bfe_transport::resolve::address(&host, Instant::now() + Duration::from_secs(1))
            .ok()?.find(SocketAddr::is_ipv4));
    if policy != Policy::current() { return None; }
    let (mut route, offer) = match policy.mode() {
        PingMode::Standard => {
            let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
            // TURN on the host needs this permission. A tunnel can still answer without STUN.
            let ip = server.and_then(|s| rendezvous::reflexive(&udp, s, Duration::from_secs(1)))
                .and_then(|addr| match addr {
                    SocketAddr::V4(v4) if public_ipv4(*v4.ip()) => Some(*v4.ip()),
                    _ => None,
                });
            udp.set_read_timeout(Some(Duration::from_millis(3))).ok()?;
            (Route::Standard(udp), Offer::Standard(ip))
        }
        PingMode::Private => {
            let credentials = credentials?;
            let (route, relay) = PrivateRoute::open(server?, &credentials.username, &credentials.credential)?;
            (Route::Private(Box::new(route)), Offer::Private(relay))
        }
        PingMode::Disabled => return None,
    };
    if policy != Policy::current() { return None; }
    let mut socket = Signalling::for_browser(&master)?;
    let mut pending = Vec::new();
    for id in ids {
        let nonce = rendezvous::new_nonce().ok()?;
        if policy != Policy::current() { return None; }
        socket.send(&id, "offer", &offer.payload(&nonce)).ok()?;
        pending.push(Pending { id, nonce, paths: Vec::new() });
    }
    // Signalling reads can wait tens of milliseconds. Keep them off the RTT clock.
    let (paths, rx) = mpsc::sync_channel(BATCH * 2);
    let worker = std::thread::Builder::new().name("bfe-browser-rtt".into())
        .spawn(move || route.run(policy, rx, tx)).ok()?;
    let start = Instant::now();
    while policy == Policy::current() && start.elapsed() < Duration::from_secs(3) {
        let text = match socket.receive(Duration::from_millis(100)) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(_) => break,
        };
        if let Some(path) = ticket(&text, &mut pending, offer.version()) {
            if paths.try_send(path).is_err() { break; }
        }
    }
    drop(paths);
    socket.close();
    worker.join().ok()?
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
        p.receive(peer.into(), b"BFP!answer", at + Duration::from_secs(1));
        assert!(p.result.is_none());
        p.receive(peer.into(), b"BFP!answer", at);
        assert_eq!(p.result, Some(35));
    }
}
