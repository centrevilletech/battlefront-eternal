//! This test owns its process so changing the live preferences cannot affect
//! the other browser tests running in parallel.
use bfe_online::identity::PlayerIdentity;
use bfe_online::master::MasterClient;
use bfe_online::relay_ping::{always_relay, set_preferences, BrowserPings, PingMode};
use bfe_online::ServerBrowser;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, UdpSocket};
use std::time::Duration;

/// One port held for both UDP and TCP. Windows reserves ports in blocks of a hundred or so, other
/// blocks for each protocol, and hands out free ones in order: every port asked for in a row can lie
/// in one such block, so the ports tried are far apart.
fn port_for_both() -> (UdpSocket, TcpListener) {
    (0..200)
        .find_map(|i| {
            let port = 20_000 + ((std::process::id() % 40_000 + i * 977) % 40_000) as u16;
            let udp = UdpSocket::bind(("127.0.0.1", port)).ok()?;
            let tcp = TcpListener::bind(("127.0.0.1", port)).ok()?;
            Some((udp, tcp))
        })
        .expect("a port free for both TCP and UDP")
}

#[test]
fn live_privacy_changes_clear_old_readings_and_gate_directory_connections() {
    let (udp, backend) = port_for_both();
    backend.set_nonblocking(true).unwrap();
    let directory = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = MasterClient::new(
        format!("http://{}", directory.local_addr().unwrap()),
        PlayerIdentity::generate().unwrap(),
    );
    let data = serde_json::json!({"servers":[{
        "id":"a".repeat(64), "relayPolicy":"never",
        "endpoints":[{"address":"127.0.0.1", "port":backend.local_addr().unwrap().port()}]
    }]}).to_string();
    let master = std::thread::spawn(move || {
        for _ in 0..4 {
            let (mut stream, _) = directory.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut request = BufReader::new(&stream);
            loop {
                let mut line = String::new();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" { break; }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", data.len(), data).unwrap();
        }
    });

    // Only Standard contacts the game port. Keep the TCP listener as a
    // witness that neither a probe nor a fallback opens /info.
    let standard = || std::thread::scope(|scope| {
        udp.set_nonblocking(false).unwrap();
        udp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let reply = scope.spawn(|| {
            use bfe_transport::crypto::{Identity, RetryTokens};
            use bfe_transport::handshake::ServerHandshakes;
            let mut server = ServerHandshakes::new(Identity::generate().unwrap(), RetryTokens::new().unwrap());
            let mut packet = [0; 1500];
            let (n, from) = udp.recv_from(&mut packet).unwrap();
            let bytes = server.initiation(&packet[..n], "local", "local", false,
                &serde_json::Value::Null, 0., |_| false).unwrap();
            assert_eq!(server.pending_count(), 0);
            udp.send_to(&bytes, from).unwrap();
        });
        let list = client.list_servers().unwrap();
        reply.join().unwrap();
        udp.set_nonblocking(true).unwrap();
        assert_eq!(backend.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        list
    });
    let mut browser = ServerBrowser::default();
    let mut pings = BrowserPings::default();
    assert!(!always_relay());
    let token = browser.begin_refresh(false).unwrap();
    browser.finish_refresh_ok(token, standard(), 0);
    pings.poll(&mut browser);
    assert!(browser.servers()[0].latency_ms.is_some());

    for mode in [PingMode::Private, PingMode::Disabled] {
        set_preferences(mode, false);
        assert!(pings.poll(&mut browser));
        assert!(browser.servers()[0].latency_ms.is_none());
        assert!(client.list_servers().unwrap()[0].latency_ms.is_none());
        assert_eq!(udp.recv_from(&mut [0; 1500]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(backend.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
    set_preferences(PingMode::Standard, true);
    assert!(always_relay());
    assert!(standard()[0].latency_ms.is_some());
    master.join().unwrap();
}
