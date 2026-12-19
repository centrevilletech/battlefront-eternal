//! This test owns its process so changing the live preferences cannot affect
//! the other browser tests running in parallel.
use bfe_online::identity::PlayerIdentity;
use bfe_online::master::MasterClient;
use bfe_online::relay_ping::{always_relay, set_preferences, BrowserPings, PingMode};
use bfe_online::ServerBrowser;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

#[test]
fn live_privacy_changes_clear_old_readings_and_gate_directory_connections() {
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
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

    let mut browser = ServerBrowser::default();
    let mut pings = BrowserPings::default();
    assert!(!always_relay());
    let token = browser.begin_refresh(false).unwrap();
    browser.finish_refresh_ok(token, client.list_servers().unwrap(), 0);
    pings.poll(&mut browser);
    assert!(browser.servers()[0].latency_ms.is_some());
    backend.accept().unwrap();

    for mode in [PingMode::Private, PingMode::Disabled] {
        set_preferences(mode, false);
        assert!(pings.poll(&mut browser));
        assert!(browser.servers()[0].latency_ms.is_none());
        assert!(client.list_servers().unwrap()[0].latency_ms.is_none());
        assert_eq!(backend.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
    set_preferences(PingMode::Standard, true);
    assert!(always_relay());
    assert!(client.list_servers().unwrap()[0].latency_ms.is_some());
    backend.accept().unwrap();
    master.join().unwrap();
}
