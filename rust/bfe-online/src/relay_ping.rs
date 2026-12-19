//! End-to-end lobby RTT for native directory rows without a public game port.
use crate::browser::{BrowserState, ServerBrowser, ServerBrowserService, ServerEntry, Source};
use crate::identity::{default_identity_path, is_lower_hex_64, PlayerIdentity};
use crate::master::{resolve_master_url, MasterClient, MasterIpFamily};
use crate::rendezvous::{self, Signalling};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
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
    if answer.latency != 1 || answer.nonce != item.nonce
        || answer.endpoint.port() == 0 || !public_ipv4(*answer.endpoint.ip())
        || !valid(&answer.query, "BFP?") || !valid(&answer.reply, "BFP!")
        || item.paths.len() >= 2 || item.paths.contains(&answer.endpoint) {
        return None;
    }
    item.paths.push(answer.endpoint);
    Some((envelope.from, answer))
}

// Start the timer at UDP send. Directory, STUN and TURN setup time is
// excluded. A connected socket accepts only the offered source. The reply
// must contain the independent server value, never just our echoed query.
fn round_trip(answer: Answer) -> Option<u32> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect(answer.endpoint).ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    let mut buf = [0; 37];
    let start = Instant::now();
    socket.send(answer.query.as_bytes()).ok()?;
    let n = socket.recv(&mut buf).ok()?;
    let elapsed = start.elapsed();
    (buf[..n] == *answer.reply.as_bytes() && elapsed <= Duration::from_secs(1))
        .then(|| elapsed.as_millis().max(1) as u32)
}

fn measure(ids: Vec<String>, tx: Sender<Measurement>) -> Option<()> {
    let identity = PlayerIdentity::load_or_create(&default_identity_path()?).ok()?;
    let master = MasterClient::with_options(resolve_master_url(), identity,
        Duration::from_secs(2), Duration::ZERO, MasterIpFamily::Any);
    // A single public mapping for this batch. Never send LAN addresses,
    // player names, passwords, or the game port to a lobby row.
    let ip = master.relay_credentials(Some(ids.first()?)).ok()
        .and_then(|cred| rendezvous::stun_from_turn_urls(&cred.urls))
        .and_then(|host| bfe_transport::resolve::address(&host, Instant::now()+Duration::from_secs(1)).ok())
        .and_then(|mut hosts| hosts.find(std::net::SocketAddr::is_ipv4))
        .and_then(|host| {
            let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
            rendezvous::reflexive(&socket, host, Duration::from_secs(1))
        }).and_then(|addr| match addr {
            std::net::SocketAddr::V4(addr) if public_ipv4(*addr.ip()) => Some(*addr.ip()),
            _ => None,
        });
    let mut socket = Signalling::for_browser(&master)?;
    let mut pending = Vec::new();
    for id in ids {
        let nonce = rendezvous::new_nonce().ok()?;
        let payload = serde_json::json!({"latency":1, "nonce":nonce, "ip":ip});
        socket.send(&id, "offer", &payload.to_string()).ok()?;
        pending.push(Pending { id, nonce, paths: Vec::new() });
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let Some(text) = socket.receive(Duration::from_millis(100)).ok()? else { continue };
        let Some((id, answer)) = ticket(&text, &mut pending) else { continue };
        let results = tx.clone();
        let _ = std::thread::Builder::new().name("bfe-udp-rtt".into()).spawn(move || {
            if let Some(ms) = round_trip(answer) { let _ = results.send((id, ms)); }
        });
    }
    socket.close();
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
            "from":entry(n).id,"type":"answer","payload":json!({"latency":1,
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
    fn measurement_includes_both_legs_beyond_the_relay_and_rejects_echoes() {
        for echo in [false, true] {
            let bind = || {
                let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                s
            };
            let relay = bind();
            let server = bind();
            let endpoint = match relay.local_addr().unwrap() {
                std::net::SocketAddr::V4(a) => a, _ => unreachable!()
            };
            let worker = std::thread::spawn(move || {
                let mut buf = [0; 64];
                let (n, player) = relay.recv_from(&mut buf).unwrap();
                if echo { relay.send_to(&buf[..n], player).unwrap(); return; }
                std::thread::sleep(Duration::from_millis(15));
                relay.send_to(&buf[..n], server.local_addr().unwrap()).unwrap();
                let (_, from) = server.recv_from(&mut buf).unwrap();
                server.send_to(b"BFP!answer", from).unwrap();
                let (n, _) = relay.recv_from(&mut buf).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                relay.send_to(&buf[..n], player).unwrap();
            });
            let ms = round_trip(Answer { endpoint, latency:1, nonce:String::new(),
                query:"BFP?sample".into(), reply:"BFP!answer".into() });
            worker.join().unwrap();
            if echo { assert!(ms.is_none()); } else { assert!(ms.unwrap() >= 35); }
        }
    }
}
