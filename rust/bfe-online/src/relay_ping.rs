//! End-to-end lobby RTT for native directory rows without a public game port.
use bfe_transport::turn::{TurnClient, TurnEvent, TurnState};
use crate::browser::{BrowserState, ServerBrowser, ServerBrowserService, ServerEntry, Source};
use crate::identity::{default_identity_path, is_lower_hex_64, PlayerIdentity};
use crate::master::{resolve_master_url, MasterClient, MasterIpFamily};
use crate::rendezvous::{self, Signalling};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// Only numeric public unicast addresses may be offered for a tunnel or a browser ping.
pub fn public_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..] // this network, multicast and reserved
                | [100, 64..=127, ..] // shared address space
                | [192, 0, 0, _] // protocol assignments
                | [192, 88, 99, _] // deprecated 6to4 relay
                | [198, 18..=19, ..] // benchmarking
        )
}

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
    token: u64,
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
                    let _ = measure(ids, tx);
                });
            }
        }
        let mut changed = false;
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

fn ticket(text: &str, pending: &mut [Pending]) -> Option<(String, Answer)> {
    let envelope: Envelope = serde_json::from_str(text).ok()?;
    if envelope.kind != "answer" { return None; }
    let item = pending.iter_mut().find(|p| p.id == envelope.from)?;
    let answer: Answer = serde_json::from_str(&envelope.payload).ok()?;
    let valid = |s: &str, prefix: &str| s.len() == 36 && s.strip_prefix(prefix)
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_hexdigit()));
    if answer.latency != 2 || answer.nonce != item.nonce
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

    fn run(&mut self, rx: Receiver<(String, Answer)>, tx: Sender<Measurement>) -> Option<()> {
        let mut probes = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut receiving = true;
        while Instant::now() < deadline && (receiving || !probes.is_empty()) {
            loop {
                match rx.try_recv() {
                    Ok((id, answer)) => {
                        self.turn.permit(&[(*answer.endpoint.ip()).into()], self.now());
                        probes.push(Probe { id, answer, sent: None, result: None });
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => { receiving = false; break; }
                }
            }
            for p in &mut probes {
                let peer = SocketAddr::V4(p.answer.endpoint);
                if p.sent.is_none() && self.turn.permission_ready(peer.ip()) {
                    let mut bytes = Vec::new();
                    if self.turn.send_to(peer, p.answer.query.as_bytes(), &mut bytes, self.now()) {
                        p.sent = Some(Instant::now());
                        self.udp.send(&bytes).ok()?;
                    }
                }
            }
            self.step(&mut probes)?;
            for p in &probes {
                if let Some(ms) = p.result { tx.send((p.id.clone(), ms)).ok()?; }
            }
            probes.retain(|p| p.result.is_none() && p.sent.is_none_or(|t| t.elapsed() < Duration::from_secs(1)));
            if self.turn.state() != TurnState::Ready { break; }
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

fn offer(nonce: &str, relay: Ipv4Addr) -> String {
    serde_json::json!({"latency":2, "nonce":nonce, "relayIp":relay}).to_string()
}

fn measure(ids: Vec<String>, tx: Sender<Measurement>) -> Option<()> {
    let identity = PlayerIdentity::load_or_create(&default_identity_path()?).ok()?;
    let master = MasterClient::with_options(resolve_master_url(), identity,
        Duration::from_secs(2), Duration::ZERO, MasterIpFamily::Any);
    let credentials = master.relay_credentials(Some(ids.first()?)).ok()?;
    let host = rendezvous::stun_from_turn_urls(&credentials.urls)?;
    let server = bfe_transport::resolve::address(&host, Instant::now() + Duration::from_secs(1))
        .ok()?.find(SocketAddr::is_ipv4)?;
    let (mut route, relay) = PrivateRoute::open(server, &credentials.username, &credentials.credential)?;
    let mut socket = Signalling::for_browser(&master)?;
    let mut pending = Vec::new();
    for id in ids {
        let nonce = rendezvous::new_nonce().ok()?;
        socket.send(&id, "offer", &offer(&nonce, relay)).ok()?;
        pending.push(Pending { id, nonce, paths: Vec::new() });
    }
    // Signalling reads can wait tens of milliseconds. Keep them off the RTT clock.
    let (paths, rx) = mpsc::sync_channel(BATCH * 2);
    let worker = std::thread::Builder::new().name("bfe-private-rtt".into())
        .spawn(move || route.run(rx, tx)).ok()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let text = match socket.receive(Duration::from_millis(100)) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(_) => break,
        };
        if let Some(path) = ticket(&text, &mut pending) {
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
            assert!(ticket(&msg(n,value,addr), &mut pending).is_none());
        }
        assert!(ticket(&msg(1,"a","1.1.1.1:42"), &mut pending).is_some());
        assert!(ticket(&msg(1,"a","1.1.1.1:42"), &mut pending).is_none());
        assert!(ticket(&msg(1,"a","1.1.1.1:43"), &mut pending).is_some());
        assert!(ticket(&msg(1,"a","1.1.1.1:44"), &mut pending).is_none());
    }

    #[test]
    fn only_a_distinct_public_relay_address_can_enter_an_offer() {
        let mapped: SocketAddr = "8.8.4.4:1234".parse().unwrap();
        let relay = "1.1.1.1:49161".parse().unwrap();
        let ip = relay_address(relay, Some(mapped)).unwrap();
        let payload = offer(&"a".repeat(32), ip);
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
