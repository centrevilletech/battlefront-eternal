//! The server list's ping over every path a join can take, against real game
//! ports and a stand-in directory. It runs in a process of its own: the browser
//! reads the directory's address and the player's profile from the environment.
use crate::browser_info::BrowserInfo;
use crate::config::ServerConfig;
use crate::master_client::SignalEnvelope;
use crate::network_contract::NetworkContract;
use crate::online_server::OnlineServer;
use crate::udp_server::{CandidateEntry, ReflexiveMap, UdpGameServer};
use bfe_online::browser::{describe_server, PingState};
use bfe_online::relay_ping::BrowserPings;
use bfe_online::{ping_text, MasterClient, PlayerIdentity, ServerBrowser, ServerContract, ServerEntry};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

include!("../tests/support/mini_turn.rs");

fn run_alone(name: &str, wrap: &[&str]) {
    let dir = std::env::temp_dir().join(format!("bfe-ping-paths-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let exe = std::env::current_exe().unwrap();
    let mut words: Vec<std::ffi::OsString> = wrap.iter().map(Into::into).collect();
    words.push(exe.into());
    let out = std::process::Command::new(&words[0]).args(&words[1..])
        .args(["--ignored", "--exact", "--nocapture", &format!("lobby_ping::paths::{name}")])
        .env("BFE_MASTER_URL", format!("http://127.0.0.1:{port}"))
        .env("XDG_DATA_HOME", &dir)
        .output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    eprintln!("{text}");
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}

#[test]
fn direct_closed_lost_and_silent_servers() {
    run_alone("closed_ports", &[]);
}

/// Only addresses of the internet cross the relay, so this one needs a network of its own.
#[test]
#[ignore = "needs unprivileged network namespaces (unshare -rn)"]
fn relay_servers() {
    run_alone("relayed", &["unshare", "-rn", "sh", "-c",
        "ip link set lo up && ip addr add 11.12.13.1/32 dev lo && ip addr add 11.12.13.2/32 dev lo && exec \"$@\"", "sh"]);
}

struct Host {
    online: OnlineServer,
    game: Arc<Mutex<UdpGameServer>>,
    signals: Receiver<String>,
    port: u16,
}

impl Host {
    fn new(name: &str, policy: &str) -> Self {
        let dir = std::path::PathBuf::from(std::env::var("XDG_DATA_HOME").unwrap()).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        // The game port signs with the listed identity, as a running server's does.
        let identity = crate::identity::load_identity(&dir.join("identity.json")).unwrap();
        let game = UdpGameServer::bind(0, Some("127.0.0.1"), identity.inner, 8, 8, 100_000,
            "content".into(), "fingerprint".into()).unwrap();
        let port = game.port();
        let game = Arc::new(Mutex::new(game));
        let config = ServerConfig {
            online_notice_accepted: true, master: std::env::var("BFE_MASTER_URL").unwrap(), discovery: false,
            honor_global_bans: false, relay_policy: policy.into(), ..Default::default()
        };
        let online = OnlineServer::new(config, &dir, &NetworkContract::current().to_json(), "?map=nab2".into(),
            Some(game.clone()), Arc::new(BrowserInfo::default), Arc::new(|_| false)).unwrap();
        let signals = online.master.capture_signals();
        Self { online, game, signals, port }
    }

    fn row(&self, listed: &[u16]) -> Value {
        let mut row = self.online.listing();
        row["id"] = self.online.id.clone().into();
        row["endpoints"] = listed.iter().map(|p| json!({"address":"127.0.0.1","port":p,"transport":"udp"})).collect();
        row
    }
}

fn silent() -> UdpSocket {
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_nonblocking(true).unwrap();
    udp
}

/// The directory: the list, tickets, relay credentials and the signalling of one browser.
struct Directory {
    http: TcpListener,
    rows: Value,
    turn: Option<SocketAddr>,
    stun: UdpSocket,
    seen_as: SocketAddr,
    link: Option<tungstenite::WebSocket<TcpStream>>,
    offers: Vec<(String, Value)>,
}

impl Directory {
    fn new(seen_as: SocketAddr) -> Self {
        let at = std::env::var("BFE_MASTER_URL").unwrap();
        let http = TcpListener::bind(at.strip_prefix("http://").unwrap()).unwrap();
        http.set_nonblocking(true).unwrap();
        Self { http, rows: json!([]), turn: None, stun: silent(), seen_as, link: None, offers: Vec::new() }
    }

    fn step(&mut self, hosts: &[&Host]) {
        let mut buf = [0; 8192];
        if let Ok((n, from)) = self.stun.recv_from(&mut buf) {
            let request = bfe_transport::stun::decode_message(&buf[..n]).unwrap();
            let _ = self.stun.send_to(&bfe_transport::stun::encode_binding_response(&request.transaction, self.seen_as), from);
        }
        if let Ok((stream, _)) = self.http.accept() {
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let n = stream.peek(&mut buf).unwrap();
            if buf[..n].starts_with(b"GET /v1/signal?") {
                let link = tungstenite::accept(stream).unwrap();
                link.get_ref().set_nonblocking(true).unwrap();
                self.link = Some(link);
            } else {
                self.answer(stream, hosts);
            }
        }
        while let Some(link) = &mut self.link {
            let Ok(message) = link.read() else { break };
            let Ok(text) = message.to_text() else { continue };
            let Ok(offer) = serde_json::from_str::<Value>(text) else { continue };
            let to = offer["to"].as_str().unwrap().to_string();
            let payload = offer["payload"].as_str().unwrap().to_string();
            self.offers.push((to.clone(), serde_json::from_str(&payload).unwrap()));
            if let Some(host) = hosts.iter().find(|h| h.online.id == to) {
                host.online.handle_signal(&SignalEnvelope { from: "a".repeat(64), msg_type: "offer".into(), payload });
            }
        }
        for host in hosts {
            host.game.lock().unwrap().poll(|_| false);
            host.online.pump_relays();
            while let Ok(wire) = host.signals.try_recv() {
                let sent: Value = serde_json::from_str(&wire).unwrap();
                let text = json!({"from":host.online.id,"type":sent["type"],"payload":sent["payload"]}).to_string();
                if let Some(link) = &mut self.link { let _ = link.send(tungstenite::Message::Text(text.into())); }
            }
        }
    }

    fn answer(&self, mut stream: TcpStream, hosts: &[&Host]) {
        let mut request = Vec::new();
        let mut buf = [0; 4096];
        // Headers, then the JSON body of a POST.
        while !request.windows(4).any(|w| w == b"\r\n\r\n")
            || request.starts_with(b"POST") && !request.ends_with(b"}") {
            let n = stream.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            request.extend_from_slice(&buf[..n]);
        }
        let text = String::from_utf8_lossy(&request);
        let body = if text.starts_with("GET /v1/servers") {
            json!({"servers": self.rows})
        } else if text.starts_with("POST /v1/signal-ticket") {
            json!({"ticket":"t","expires":0})
        } else {
            assert!(text.starts_with("POST /v1/relay-credentials"), "{text}");
            let host = hosts.iter().any(|h| text.contains(&h.online.identity.public_key));
            let at = if host { self.turn.unwrap() } else { self.stun.local_addr().unwrap() };
            json!({"username":"player","credential":"secret","urls":[format!("turn:{at}?transport=udp")]})
        }.to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    fn list(&mut self, hosts: &[&Host]) -> Vec<ServerEntry> {
        let task = std::thread::spawn(|| MasterClient::new(std::env::var("BFE_MASTER_URL").unwrap(),
            PlayerIdentity::generate().unwrap()).list_servers().unwrap());
        while !task.is_finished() { self.step(hosts); std::thread::sleep(Duration::from_millis(1)); }
        task.join().unwrap()
    }
}

fn row<'a>(browser: &'a ServerBrowser, id: &str) -> &'a ServerEntry {
    browser.servers().iter().find(|s| s.id == id).unwrap()
}

fn info(server: &ServerEntry) -> String {
    describe_server(server, &[], &ServerContract::default()).facts.iter().find(|(k, _)| *k == "PING").unwrap().1.clone()
}

#[test]
#[ignore = "run by direct_closed_lost_and_silent_servers in its own process"]
fn closed_ports() {
    let mut directory = Directory::new("127.0.0.1:4000".parse().unwrap());
    // An open port. Its game check answers, so nothing else is asked of it.
    let open = Host::new("open", "never");
    let _info = TcpListener::bind(("127.0.0.1", open.port)).unwrap();
    let tcp_only = TcpListener::bind("127.0.0.1:0").unwrap();
    // The listed port is closed; the server's answer names the port its router opened.
    let closed = Host::new("closed", "never");
    let shut = silent();
    *closed.online.reflexive.lock().unwrap() = ReflexiveMap {
        ipv4: Some(CandidateEntry { address: "127.0.0.1".into(), port: closed.port, kind: None }), ipv6: None,
    };
    // Forwarded for the game only, deaf to signalling, and the first packet is lost.
    let lossy = Host::new("lossy", "never");
    let (front, back) = (silent(), silent());
    let (mut lost, mut browser_at) = (0, None);
    // Two servers that answer nothing.
    let (gone, gone_relay) = ("d".repeat(64), "e".repeat(64));

    let plain = |id: &str, policy: &str, ports: &[u16]| {
        let mut row = open.row(ports);
        (row["id"], row["relayPolicy"]) = (id.into(), policy.into());
        row
    };
    let port = |udp: &UdpSocket| udp.local_addr().unwrap().port();
    directory.rows = json!([
        open.row(&[open.port]), closed.row(&[port(&shut)]), lossy.row(&[port(&front)]),
        plain(&gone, "never", &[tcp_only.local_addr().unwrap().port()]), plain(&gone_relay, "always", &[]),
    ]);
    let hosts = [&open, &closed];
    let mut browser = ServerBrowser::default();
    let mut pings = BrowserPings::default();
    use bfe_online::relay_ping::{set_preferences, PingMode};
    set_preferences(PingMode::Disabled, false);
    let token = browser.begin_refresh(false).unwrap();
    browser.finish_refresh_ok(token, directory.list(&hosts), 0);
    pings.poll(&mut browser);
    assert!(browser.servers().iter().all(|r| ping_text(r) == "OFF"));
    assert_eq!(open.game.lock().unwrap().endpoint.counters.received, 0);
    assert!(directory.offers.is_empty() && directory.link.is_none());
    set_preferences(PingMode::Standard, false);
    let token = browser.begin_refresh(false).unwrap();
    browser.finish_refresh_ok(token, directory.list(&hosts), 0);
    assert!(row(&browser, &open.online.id).latency_ms.is_some());
    assert!(row(&browser, &gone).latency_ms.is_none(), "TCP alone cannot carry the game");
    pings.poll(&mut browser);
    assert_eq!(ping_text(row(&browser, &closed.online.id)), "\u{2026}");
    assert_eq!(info(row(&browser, &closed.online.id)), "CHECKING");
    let start = Instant::now();
    while row(&browser, &gone).ping != PingState::NoAnswer {
        assert!(start.elapsed() < Duration::from_secs(20), "no verdict");
        directory.step(&hosts);
        let mut buf = [0; 1500];
        while let Ok((n, from)) = front.recv_from(&mut buf) {
            browser_at = Some(from);
            lost += 1;
            if lost > 1 { back.send_to(&buf[..n], ("127.0.0.1", lossy.port)).unwrap(); }
        }
        lossy.game.lock().unwrap().poll(|_| false);
        while let Ok((n, _)) = back.recv_from(&mut buf) { front.send_to(&buf[..n], browser_at.unwrap()).unwrap(); }
        pings.poll(&mut browser);
        std::thread::sleep(Duration::from_millis(1));
    }
    for host in [&closed, &lossy] {
        let ms = row(&browser, &host.online.id).latency_ms.unwrap();
        // The time of one round trip, never of the wait for the second attempt.
        assert!(ms < 400, "{ms} ms on loopback");
        let game = host.game.lock().unwrap();
        assert_eq!((game.player_count(), game.endpoint.total_sessions()), (0, 0));
    }
    assert!(lost >= 2);
    for id in [&gone, &gone_relay] {
        assert_eq!((ping_text(row(&browser, id)).as_str(), info(row(&browser, id)).as_str()), ("NO ANSWER", "NO ANSWER"));
    }
    // The open server was never asked over signalling.
    assert!(directory.offers.iter().all(|(to, _)| *to != open.online.id));

    assert_eq!(closed.game.lock().unwrap().endpoint.handshakes.pending_count(), 0);
    assert!(directory.offers.iter().all(|(_, offer)| offer.get("udp").is_none()));
    assert!(closed.online.offers.lock().unwrap().is_empty(), "browsing spent a join offer");
    assert_eq!(directory.offers.iter().filter(|(id, _)| *id == gone).count(), 1);
    // A refresh keeps the readings on show while they are taken again.
    let before = row(&browser, &closed.online.id).latency_ms;
    let token = browser.begin_refresh(false).unwrap();
    browser.finish_refresh_ok(token, directory.list(&hosts), 1);
    assert!(row(&browser, &closed.online.id).latency_ms.is_none());
    pings.poll(&mut browser);
    let again = row(&browser, &closed.online.id);
    assert_eq!((again.latency_ms, again.ping), (before, PingState::Earlier));
}

#[test]
#[ignore = "run by relay_servers in a network of its own"]
fn relayed() {
    let mut directory = Directory::new("11.12.13.1:4000".parse().unwrap());
    // The players' relay sees every player at 11.12.13.1.
    let relay = || {
        let mut turn = MiniTurn::new();
        turn.peer_ip = "11.12.13.1".parse().unwrap();
        turn.relayed = UdpSocket::bind("11.12.13.2:0").unwrap();
        turn.relayed.set_nonblocking(true).unwrap();
        turn
    };
    let mut turn = relay();
    directory.turn = Some(turn.control.local_addr().unwrap());
    // Players join it directly; it must be measured without giving its address away.
    let auto = Host::new("auto", "auto");
    *auto.online.reflexive.lock().unwrap() = ReflexiveMap {
        ipv4: Some(CandidateEntry { address: "127.0.0.1".into(), port: auto.port, kind: None }), ipv6: None,
    };
    assert!(!auto.online.natted());
    directory.rows = json!([auto.row(&[])]);
    let hosts = [&auto];
    let mut browser = ServerBrowser::default();
    let mut pings = BrowserPings::default();
    let token = browser.begin_refresh(false).unwrap();
    browser.finish_refresh_ok(token, directory.list(&hosts), 0);
    let start = Instant::now();
    let mut lost = false;
    while row(&browser, &auto.online.id).latency_ms.is_none() {
        assert!(start.elapsed() < Duration::from_secs(40), "no reading");
        directory.step(&hosts);
        let mut buf = [0; 64];
        if !lost && turn.relayed.peek_from(&mut buf).is_ok_and(|_| buf.starts_with(b"BFP?")) {
            turn.relayed.recv_from(&mut buf).unwrap();
            lost = true;
        }
        turn.step();
        pings.poll(&mut browser);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(lost && start.elapsed() >= Duration::from_secs(26), "answered in the next browser window");
    let ms = row(&browser, &auto.online.id).latency_ms.unwrap();
    assert!(ms < 400, "{ms} ms on loopback");
    assert_eq!(directory.offers.len(), 2);
    assert!(directory.offers.iter().all(|(_, offer)| offer["latency"] == 1));
    assert_eq!(auto.game.lock().unwrap().player_count(), 0);
}
