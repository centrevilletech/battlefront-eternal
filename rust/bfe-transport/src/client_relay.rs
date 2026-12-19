//! A gameplay allocation for the player's optional relay-only connection.
//! The only socket is connected to the directory's TURN server. A candidate
//! can be a TURN peer but can never be a destination of a local UDP send.
use crate::turn::{TurnClient, TurnEvent, TurnState};
use crate::{Error, Result};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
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

const UNAVAILABLE: Error = Error("Always Use Relay is on, but no usable relay is available.");
const LOST: Error = Error("The relay connection was lost. Please rejoin.");

fn public_endpoint(address: SocketAddr) -> bool {
    matches!(address, SocketAddr::V4(a) if a.port() != 0 && public_ipv4(*a.ip()))
}

fn usable(relayed: SocketAddr, mapped: Option<SocketAddr>) -> bool {
    public_endpoint(relayed) && mapped.is_some_and(|a| a.ip().to_canonical() != relayed.ip())
}

pub struct ClientRelay {
    udp: UdpSocket,
    turn: TurnClient,
    opened: Instant,
    wire: Vec<u8>,
}

impl ClientRelay {
    /// Obtain the one address that may be sent to the game host. No address
    /// is exposed before the allocation has been checked.
    pub fn open(server: SocketAddr, user: &str, password: &str) -> Result<Self> {
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|_| UNAVAILABLE)?;
        udp.connect(server).map_err(|_| UNAVAILABLE)?;
        udp.set_nonblocking(true).map_err(|_| UNAVAILABLE)?;
        let mut relay = Self {
            udp,
            turn: TurnClient::new(server, user, password),
            opened: Instant::now(),
            wire: Vec::with_capacity(1600),
        };
        relay.turn.allocate(0.);
        let mut bytes = [0; 1600];
        while relay.opened.elapsed() < Duration::from_secs(5) {
            relay.poll().map_err(|_| UNAVAILABLE)?;
            match relay.receive(&mut bytes) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => return Err(UNAVAILABLE),
            }
            let event = relay.turn.events().next();
            match event {
                Some(TurnEvent::Ready { relayed, mapped, .. }) if usable(relayed, mapped) => {
                    return Ok(relay);
                }
                Some(_) => return Err(UNAVAILABLE),
                None => {}
            }
        }
        Err(UNAVAILABLE)
    }

    pub fn address(&self) -> SocketAddr {
        self.turn.relayed().expect("allocated before construction")
    }

    /// During a map load the endpoint isn't pumped yet. Refresh the router
    /// mapping to TURN alone. No peer punches are needed on this socket.
    pub fn keepalive(&self) -> Result<impl Fn() + Send + 'static> {
        let udp = self.udp.try_clone().map_err(|_| UNAVAILABLE)?;
        Ok(move || {
            if let Ok(tx) = crate::stun::new_transaction() {
                let _ = udp.send(&crate::stun::encode_binding_request(&tx));
            }
        })
    }

    fn now(&self) -> f64 {
        self.opened.elapsed().as_secs_f64() * 1000.
    }

    fn flush(&mut self) {
        for packet in self.turn.transmit() {
            let _ = self.udp.send(&packet);
        }
    }

    pub(super) fn poll(&mut self) -> Result<()> {
        self.turn.poll(self.now());
        self.flush();
        if self.turn.state() == TurnState::Failed {
            return Err(LOST);
        }
        Ok(())
    }

    pub(super) fn permit(&mut self, peer: SocketAddr) -> bool {
        if !public_endpoint(peer) {
            return false;
        }
        self.turn.permit(&[peer.ip()], self.now());
        self.flush();
        true
    }

    pub(super) fn send(&mut self, packet: &[u8], peer: SocketAddr) {
        let now = self.now();
        // CreatePermission left the connected socket before this initiation.
        // Handshake retries cover loss and reordering, so there is no need
        // to wait one whole handshake retry interval for its acknowledgement.
        if self.turn.permissions().contains(&peer.ip())
            && self.turn.send_to(peer, packet, &mut self.wire, now)
        {
            let _ = self.udp.send(&self.wire);
            self.flush();
        }
    }

    pub(super) fn receive<'p>(&mut self, bytes: &'p mut [u8]) -> std::io::Result<Option<(SocketAddr, &'p [u8])>> {
        let n = self.udp.recv(bytes)?;
        Ok(self.turn.handle(&bytes[..n], self.now()))
    }
}

impl Drop for ClientRelay {
    fn drop(&mut self) {
        self.turn.close();
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_and_late_candidates_stay_on_turn_and_drop_releases_it() {
        use crate::endpoint::{Endpoint, Rendezvous};
        use crate::stun::{attr, class, decode_message, encode_address, method};
        use crate::turn::encode;

        // Only the loopback control socket receives packets. The public
        // addresses below exist solely in TURN protocol attributes.
        for valid in [true, false] {
            let control = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            control.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let server = control.local_addr().unwrap();
            let allocation: SocketAddr = "11.12.13.2:49160".parse().unwrap();
            let mapped = if valid { "11.12.13.1:62345".parse().unwrap() } else { allocation };
            let worker = std::thread::spawn(move || ClientRelay::open(server, "test", "test"));
            let mut bytes = [0; 1600];
            let (n, from) = control.recv_from(&mut bytes).unwrap();
            let request = decode_message(&bytes[..n]).unwrap();
            assert_eq!(request.method, method::ALLOCATE);
            let tx = &request.transaction;
            let answer = encode(method::ALLOCATE, class::SUCCESS, tx, &[
                (attr::XOR_RELAYED_ADDRESS, &encode_address(allocation, tx, true)),
                (attr::XOR_MAPPED_ADDRESS, &encode_address(mapped, tx, true)),
            ], None);
            control.send_to(&answer, from).unwrap();
            let result = worker.join().unwrap();
            let peer = "11.12.13.3:31580".parse().unwrap();
            if valid {
                let relay = result.unwrap();
                assert_eq!(relay.address(), allocation);
                let (tx, candidates) = std::sync::mpsc::channel();
                let routes = Rendezvous { candidates, start: None, alive: Default::default() };
                let mut endpoint = Endpoint::relayed(
                    relay, crate::crypto::Identity::from_seed([1; 32]),
                    crate::crypto::Identity::from_seed([2; 32]).id, b"{}", routes,
                ).unwrap();
                assert!(!endpoint.add_candidate(server));
                tx.send(peer).unwrap();
                endpoint.pump(&mut |_, _, _, _| {}).unwrap();
            } else {
                assert_eq!(result.err(), Some(UNAVAILABLE));
            }
            let mut initiation = false;
            loop {
                let (n, source) = control.recv_from(&mut bytes).unwrap();
                assert_eq!(source, from);
                let msg = decode_message(&bytes[..n]).unwrap();
                if msg.method == method::REFRESH {
                    assert_eq!(msg.attr(attr::LIFETIME), Some(&[0; 4][..]));
                    break;
                }
                if msg.method == method::SEND {
                    assert_eq!(msg.address(attr::XOR_PEER_ADDRESS), Some(peer));
                    assert_eq!(msg.attr(attr::DATA).unwrap().len(), crate::layout::limits::INITIATION_BYTES);
                    initiation = true;
                }
            }
            assert_eq!(initiation, valid);
        }
    }

    #[test]
    fn only_a_distinct_public_relay_can_be_advertised() {
        let relay = "1.1.1.1:49152".parse().unwrap();
        let mapped = Some("8.8.8.8:12345".parse().unwrap());
        assert!(usable(relay, mapped));
        assert!(!usable(relay, None));
        assert!(!usable(relay, Some("[::ffff:1.1.1.1]:42".parse().unwrap())));
        for peer in ["8.8.8.8:1", "127.0.0.1:1234", "1.1.1.1:0", "10.0.0.1:1", "[::1]:1"] {
            assert!(!usable(peer.parse().unwrap(), mapped));
        }
    }
}
