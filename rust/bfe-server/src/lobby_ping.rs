//! A browser measures one round trip to this process. No handshake, world
//! slot, game route, password check or per-browser TURN allocation is needed.
use crate::master_client::MasterClient;
use crate::udp_server::UdpGameServer;
use bfe_online::rendezvous::new_nonce;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Impossible as a signed player's 64-hex identity. Traffic on this allocation
// is handled separately and is never forwarded to the game transport.
pub(crate) const LOBBY: &str = "lobby";
const WINDOW: Duration = Duration::from_secs(25);
const VALID: Duration = Duration::from_secs(5);
const LIMIT: usize = bfe_transport::turn::MAX_PERMISSIONS;
// A browser whose query or answer was lost asks again in the same window.
const AGAIN: Duration = Duration::from_secs(2);
const ASKS: u8 = 3;

#[derive(Clone, Copy)]
pub(crate) enum BrowserSource {
    Standard(Option<Ipv4Addr>),
    Private(Ipv4Addr),
}

impl BrowserSource {
    pub(crate) fn parse(signal: &serde_json::Value) -> Option<Self> {
        let address = |name: &str| signal.get(name)?.as_str()?.parse::<Ipv4Addr>().ok()
            .filter(|ip| bfe_online::relay_ping::public_ipv4(*ip));
        match signal.get("latency")?.as_u64()? {
            1 if signal.get("relayIp").is_none() => Some(Self::Standard(
                if signal["ip"].is_null() { None } else { Some(address("ip")?) }
            )),
            2 if signal.get("ip").is_none() => Some(Self::Private(address("relayIp")?)),
            _ => None,
        }
    }
    pub(crate) fn ip(self) -> Option<Ipv4Addr> {
        match self { Self::Standard(ip) => ip, Self::Private(ip) => Some(ip) }
    }
}

struct Request {
    version: u8,
    peer: String,
    nonce: String,
    ip: Option<Ipv4Addr>,
    until: Instant,
    waiting: bool,
    asks: u8,
}

struct Ticket {
    ip: Option<Ipv4Addr>,
    query: String,
    reply: String,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct Lobby {
    window: Option<Instant>,
    requests: Vec<Request>,
    tickets: Vec<Ticket>,
}

impl Lobby {
    // One fixed-size reply for a challenge delivered over authenticated
    // signalling. Never echo arbitrary data. TURN must match the permitted
    // browser source IP, while a local tunnel hides that IP.
    pub fn take(&mut self, request: &[u8], ip: Option<Ipv4Addr>) -> Option<String> {
        if request.len() != 36 || !request.starts_with(b"BFP?") { return None; }
        let index = self.tickets.iter().position(|t|
            t.ip == ip && request == t.query.as_bytes() && Instant::now() < t.until)?;
        Some(self.tickets.swap_remove(index).reply)
    }

    fn answer(&mut self, master: &MasterClient, i: usize, addr: SocketAddr, turn: bool) {
        let req = &self.requests[i];
        let (Ok(query), Ok(reply)) = (new_nonce(), new_nonce()) else { return };
        let ticket = Ticket {
            ip: if turn { req.ip } else { None },
            query: format!("BFP?{query}"),
            reply: format!("BFP!{reply}"),
            until: req.until,
        };
        if master.signal(&req.peer, &serde_json::json!({
            "type":"answer", "latency":req.version, "nonce":req.nonce, "endpoint":addr,
            "query":ticket.query, "reply":ticket.reply
        })) {
            self.tickets.push(ticket);
        }
    }
}

impl UdpGameServer {
    pub(crate) fn browser_request(
        &mut self, master: &MasterClient, peer: &str, nonce: &str, source: BrowserSource,
        endpoint: Option<SocketAddr>, now: Instant,
    ) -> bool {
        let ip = source.ip();
        let version = match source { BrowserSource::Standard(_) => 1, BrowserSource::Private(_) => 2 };
        let lobby = &mut self.lobby;
        let first = *lobby.window.get_or_insert(now);
        if now.duration_since(first) >= WINDOW { return false; }
        if let Some(i) = lobby.requests.iter().position(|r| r.peer == peer) {
            let r = &mut lobby.requests[i];
            // The same browser from the same address only: its relay permission stands.
            if r.asks >= ASKS || r.ip != ip || r.version != version || now + VALID < r.until + AGAIN { return false; }
            r.asks += 1;
            r.nonce = nonce.into();
            r.until = now + VALID;
            r.waiting = ip.is_some();
            if let Some(addr) = endpoint { lobby.answer(master, i, addr, false); }
            return false;
        }
        if lobby.requests.len() >= LIMIT { return false; }
        let i = lobby.requests.len();
        lobby.requests.push(Request {
            peer: peer.into(), nonce: nonce.into(), version, ip, until: now + VALID, waiting: ip.is_some(), asks: 1,
        });
        if let Some(addr) = endpoint {
            lobby.answer(master, i, addr, false);
        }
        ip.is_some() && !lobby.requests[..i].iter().any(|req| req.ip.is_some())
    }

    pub(crate) fn browser_ready(&mut self, master: &MasterClient, now: Instant) {
        let Some(first) = self.lobby.window else { return };
        if now.duration_since(first) >= WINDOW && !self.lobby.requests.iter().any(|r| r.until > now) {
            self.close_relay(LOBBY);
            self.lobby = Lobby::default();
            return;
        }
        for i in 0..self.lobby.requests.len() {
            let req = &self.lobby.requests[i];
            if !req.waiting || req.until <= now { continue; }
            let Some(ip) = req.ip else { continue };
            if let Some(addr) = self.lobby_relay(ip) {
                self.lobby.requests[i].waiting = false;
                self.lobby.answer(master, i, addr, true);
            }
        }
    }
}

// The directory request and name resolution never hold a game lock or
// block a real offer. Only one request per window can start this work.
pub(crate) fn allocate(
    master: Arc<MasterClient>, id: String, port: Arc<Mutex<UdpGameServer>>, started: Instant,
) {
    let _ = std::thread::Builder::new().name("bfe-lobby-turn".into()).spawn(move || {
        let Ok(servers) = master.credentials(&id, None) else { return };
        let Some(server) = servers.iter().find(|s| s.relay_type == "TurnUdp") else { return };
        let Ok(addr) = crate::online_server::resolve_relay(&server.hostname, server.port) else { return };
        let Ok(mut udp) = port.lock() else { return };
        if started.elapsed() >= VALID || udp.lobby.window.is_none_or(|first| first > started) { return; }
        let peers: Vec<_> = udp.lobby.requests.iter().filter_map(|r| r.ip.map(Into::into)).collect();
        let _ = udp.open_relay(LOBBY, addr, &server.username, &server.password, &peers);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_signals_cannot_mix_direct_and_private_fields() {
        use serde_json::json;
        for invalid in [
            json!({"latency":1,"relayIp":"1.1.1.1"}),
            json!({"latency":2,"ip":"1.1.1.1","relayIp":"1.1.1.1"}),
            json!({"latency":2}), json!({"latency":3}),
            json!({"latency":1,"ip":"10.0.0.1"}),
            json!({"latency":2,"relayIp":"127.0.0.1"}),
        ] { assert!(BrowserSource::parse(&invalid).is_none()); }
        assert!(matches!(BrowserSource::parse(&json!({"latency":1,"ip":null})),
            Some(BrowserSource::Standard(None))));
    }
    use crate::identity::ServerIdentity;
    use std::net::{IpAddr, UdpSocket};

    include!("../tests/support/mini_turn.rs");

    #[test]
    fn browser_packets_reach_the_game_through_turn_without_creating_a_session() {
        let id = ServerIdentity::generate().unwrap();
        let master = MasterClient::new("http://127.0.0.1:1", id.clone(), true).unwrap();
        let answers = master.capture_signals();
        let mut game = UdpGameServer::bind(0, Some("127.0.0.1"), id.inner, 8, 1, 100_000,
            "content".into(), "fingerprint".into()).unwrap();
        let mut turn = MiniTurn::new();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client.set_nonblocking(true).unwrap();
        let now = Instant::now();
        let peer = "1".repeat(64);
        let nonce = "2".repeat(32);
        assert!(game.browser_request(&master, &peer, &nonce, BrowserSource::Private(Ipv4Addr::LOCALHOST), None, now));
        assert!(!game.browser_request(&master, &peer, &nonce, BrowserSource::Private(Ipv4Addr::LOCALHOST), None, now));
        game.open_relay(LOBBY, turn.control.local_addr().unwrap(), "player", "secret", &[turn.peer_ip]).unwrap();
        let ticket = loop {
            assert!(now.elapsed() < Duration::from_secs(3));
            turn.step();
            game.poll(|_| false);
            game.browser_ready(&master, Instant::now());
            if let Ok(wire) = answers.try_recv() {
                let msg: serde_json::Value = serde_json::from_str(&wire).unwrap();
                let payload: serde_json::Value = serde_json::from_str(msg["payload"].as_str().unwrap()).unwrap();
                assert_eq!(msg["to"], peer);
                assert_eq!(payload["nonce"], nonce);
                break payload;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let route = turn.relayed.local_addr().unwrap();
        assert_eq!(ticket["latency"], 2);
        assert_eq!(ticket["endpoint"], route.to_string());
        let query = ticket["query"].as_str().unwrap().as_bytes();
        client.send_to(query, route).unwrap();
        turn.step();
        let mut buf = [0; 64];
        // Even though the relay has the packet, the game hasn't answered yet.
        assert!(client.recv_from(&mut buf).is_err());
        loop {
            assert!(now.elapsed() < Duration::from_secs(4));
            game.poll(|_| false);
            turn.step();
            if let Ok((len, from)) = client.recv_from(&mut buf) {
                assert_eq!(route, from);
                assert_eq!(&buf[..len], ticket["reply"].as_str().unwrap().as_bytes());
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(game.lobby.take(query, Some(Ipv4Addr::LOCALHOST)).is_none());
        assert_eq!(game.player_count(), 0);
        assert_eq!(game.endpoint.total_sessions(), 0);
        assert!(answers.try_recv().is_err());
        // A later browser needs its own permission on the existing relay.
        let second = Ipv4Addr::new(192, 0, 2, 88);
        assert!(!game.browser_request(&master, &"3".repeat(64), &nonce, BrowserSource::Standard(Some(second)), None, Instant::now()));
        game.browser_ready(&master, Instant::now());
        assert!(answers.try_recv().is_err());
        loop {
            assert!(now.elapsed() < Duration::from_secs(5));
            game.poll(|_| false);
            turn.step();
            game.browser_ready(&master, Instant::now());
            if answers.try_recv().is_ok() { break; }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(turn.permitted.contains(&second.into()));
        assert_eq!(game.relay_count(), 1);
        game.browser_ready(&master, now + WINDOW);
        assert_eq!(game.relay_count(), 0);
        // The release datagram can reach the loopback socket after the first poll.
        let sent = Instant::now();
        while !turn.released && sent.elapsed() < Duration::from_secs(1) {
            turn.step();
            if !turn.released {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(turn.released);
    }
}

#[cfg(test)]
#[path = "lobby_route_test.rs"]
mod routing;

#[cfg(test)]
#[path = "lobby_paths_test.rs"]
mod paths;
