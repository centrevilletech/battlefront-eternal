//! The Host Server screen's check before START, for a server on the internet:
//! from a free UDP port (never the game port, which the server may be about to
//! take) it sends one STUN Binding Request (20 bytes) for each of
//! IPv4 and IPv6 to the relay service (`relay.battlefronteternal.com:3478`, the
//! address check the server itself makes when it starts) and reads back the
//! public address and port the service saw. An address that is one of this
//! computer's own has no router in front of it; any other is a router's. It
//! runs only after the player accepted the online notice, and never while the
//! hosted server runs (the server then reports its own facts).
use bfe_shell::screens::host::SeenAddress;
use bfe_transport::stun;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// What the check found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CheckResult {
    pub ipv4: Option<SeenAddress>,
    pub ipv6: Option<SeenAddress>,
}

/// Runs the check against `server` (`host:port`). Blocks for at most about
/// three seconds: run it on a thread of its own.
pub(super) fn run(server: &str) -> CheckResult {
    let (host, service) = match server.rsplit_once(':') {
        Some((host, p)) => (host.trim_matches(|c| c == '[' || c == ']'), p.parse().unwrap_or(3478)),
        None => (server, 3478),
    };
    let targets: Vec<SocketAddr> = (host, service).to_socket_addrs().map(|a| a.collect()).unwrap_or_default();
    let first = |v6: bool| targets.iter().copied().find(|t| t.is_ipv6() == v6);
    CheckResult {
        ipv4: first(false).and_then(ask),
        ipv6: first(true).and_then(ask),
    }
}

// One Binding Request to `target` from a free port, sent twice at most, read
// back within 1.4 s.
fn ask(target: SocketAddr) -> Option<SeenAddress> {
    let any = if target.is_ipv6() { "::" } else { "0.0.0.0" };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    let tx = stun::new_transaction().ok()?;
    let request = stun::encode_binding_request(&tx);
    let mut buf = [0u8; 576];
    for _ in 0..2 {
        socket.send_to(&request, target).ok()?;
        let until = Instant::now() + Duration::from_millis(700);
        while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            socket.set_read_timeout(Some(left)).ok()?;
            let Ok((len, from)) = socket.recv_from(&mut buf) else { break };
            if from.ip() != target.ip() {
                continue;
            }
            let Some(answer) = stun::decode_message(&buf[..len]) else { continue };
            if answer.transaction != tx || answer.klass != stun::class::SUCCESS {
                continue;
            }
            let mapped = answer.mapped_address()?;
            let own = own_address(target).is_some_and(|ip| ip == mapped.ip().to_string());
            return Some(SeenAddress { address: mapped.ip().to_string(), port: mapped.port(), own });
        }
    }
    None
}

// The local address this computer sends from towards `target` (no packet is sent).
fn own_address(target: SocketAddr) -> Option<String> {
    let any = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let socket = UdpSocket::bind(any).ok()?;
    socket.connect(target).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then(|| ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A stand-in relay service on this computer that answers each Binding Request with `seen`.
    fn stand_in(seen: Option<SocketAddr>) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = socket.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut buf = [0u8; 576];
            if let Ok((len, from)) = socket.recv_from(&mut buf) {
                let request = stun::decode_message(&buf[..len]).unwrap();
                let answer = stun::encode_binding_response(&request.transaction, seen.unwrap_or(from));
                socket.send_to(&answer, from).unwrap();
            }
        });
        (at, handle)
    }

    #[test]
    fn an_address_seen_from_outside_is_this_computers_own_or_a_routers() {
        let (at, served) = stand_in(Some("198.51.100.4:40211".parse().unwrap()));
        let routed = run(&at.to_string());
        served.join().unwrap();
        assert_eq!(routed.ipv4, Some(SeenAddress { address: "198.51.100.4".into(), port: 40211, own: false }));
        assert_eq!(routed.ipv6, None, "the stand-in has no IPv6 address");

        let (at, served) = stand_in(None);
        let own = run(&at.to_string());
        served.join().unwrap();
        assert!(own.ipv4.as_ref().is_some_and(|seen| seen.own && seen.address == "127.0.0.1"));
    }

    #[test]
    fn no_answer_reports_nothing() {
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let result = run(&silent.local_addr().unwrap().to_string());
        assert_eq!(result, CheckResult::default());
    }

    // The check against the real relay service, from the machine it runs on (not run by default).
    #[test]
    #[ignore = "contacts the relay service"]
    fn the_relay_service_answers_this_machine() {
        let result = run(bfe_online::rendezvous::DEFAULT_STUN);
        eprintln!("HOST CHECK {result:?}");
    }
}
