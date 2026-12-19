/// A TURN server just big enough for one allocation: long-term auth (401 first), permissions,
/// channels, Send indications and ChannelData out, Data indications and ChannelData in. `control`
/// is its TURN port, `relayed` the relayed address players send to.
struct MiniTurn {
    control: std::net::UdpSocket,
    relayed: std::net::UdpSocket,
    // The address TURN reports for the player. All real sockets stay on loopback.
    peer_ip: IpAddr,
    key: [u8; 16],
    client: Option<SocketAddr>,
    permitted: Vec<IpAddr>,
    channels: Vec<(u16, SocketAddr)>,
    released: bool,
}

impl MiniTurn {
    fn new() -> Self {
        let bind = || {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
            socket.set_nonblocking(true).expect("nonblocking");
            socket
        };
        Self {
            control: bind(),
            relayed: bind(),
            peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            key: bfe_transport::turn::long_term_key("player", b"mini", "secret"),
            client: None,
            permitted: Vec::new(),
            channels: Vec::new(),
            released: false,
        }
    }

    fn step(&mut self) {
        use bfe_transport::stun::{self, attr, class, method};
        use bfe_transport::turn::{check_integrity, encode};
        let mut buf = [0u8; 1600];
        while let Ok((n, from)) = self.control.recv_from(&mut buf) {
            let packet = &buf[..n];
            self.client = Some(from);
            if stun::is_channel_data(packet) {
                let number = u16::from_be_bytes([packet[0], packet[1]]);
                let length = u16::from_be_bytes([packet[2], packet[3]]) as usize;
                if let Some((_, peer)) = self.channels.iter().find(|(c, _)| *c == number) {
                    let _ = self.relayed.send_to(&packet[4..4 + length], (Ipv4Addr::LOCALHOST, peer.port()));
                }
                continue;
            }
            let Some(m) = stun::decode_message(packet) else { continue };
            if m.method == method::SEND && m.klass == class::INDICATION {
                if let (Some(peer), Some(data)) = (m.address(attr::XOR_PEER_ADDRESS), m.attr(attr::DATA)) {
                    if self.permitted.contains(&peer.ip()) {
                        let _ = self.relayed.send_to(data, (Ipv4Addr::LOCALHOST, peer.port()));
                    }
                }
                continue;
            }
            if m.klass != class::REQUEST {
                continue;
            }
            if !check_integrity(&m, &self.key) {
                let error = [0u8, 0, 4, 1];
                let reply = encode(m.method, class::ERROR, &m.transaction, &[(attr::ERROR_CODE, &error), (attr::REALM, b"mini"), (attr::NONCE, b"n1")], None);
                let _ = self.control.send_to(&reply, from);
                continue;
            }
            let mut fields: Vec<(u16, Vec<u8>)> = Vec::new();
            match m.method {
                method::ALLOCATE => {
                    let relayed = self.relayed.local_addr().expect("relayed address");
                    fields.push((attr::XOR_RELAYED_ADDRESS, stun::encode_address(relayed, &m.transaction, true)));
                    fields.push((attr::LIFETIME, 600u32.to_be_bytes().to_vec()));
                }
                method::CREATE_PERMISSION => {
                    if let Some(peer) = m.address(attr::XOR_PEER_ADDRESS) {
                        self.permitted.push(peer.ip());
                    }
                }
                method::CHANNEL_BIND => {
                    if let (Some(number), Some(peer)) = (m.attr(attr::CHANNEL_NUMBER), m.address(attr::XOR_PEER_ADDRESS)) {
                        self.channels.push((u16::from_be_bytes([number[0], number[1]]), peer));
                        self.permitted.push(peer.ip());
                    }
                }
                method::REFRESH if m.attr(attr::LIFETIME) == Some(&[0u8, 0, 0, 0][..]) => self.released = true,
                _ => {}
            }
            let list: Vec<(u16, &[u8])> = fields.iter().map(|(t, v)| (*t, v.as_slice())).collect();
            let reply = encode(m.method, class::SUCCESS, &m.transaction, &list, Some(&self.key));
            let _ = self.control.send_to(&reply, from);
        }
        while let Ok((n, peer)) = self.relayed.recv_from(&mut buf) {
            let peer = SocketAddr::new(self.peer_ip, peer.port());
            let (Some(client), true) = (self.client, self.permitted.contains(&peer.ip())) else { continue };
            let data = &buf[..n];
            if let Some((number, _)) = self.channels.iter().find(|(_, p)| *p == peer) {
                let mut out = number.to_be_bytes().to_vec();
                out.extend_from_slice(&(data.len() as u16).to_be_bytes());
                out.extend_from_slice(data);
                let _ = self.control.send_to(&out, client);
            } else {
                let tx = [9u8; 12];
                let indication = bfe_transport::turn::encode(
                    bfe_transport::stun::method::DATA,
                    bfe_transport::stun::class::INDICATION,
                    &tx,
                    &[(bfe_transport::stun::attr::XOR_PEER_ADDRESS, &bfe_transport::stun::encode_address(peer, &tx, true)), (bfe_transport::stun::attr::DATA, data)],
                    None,
                );
                let _ = self.control.send_to(&indication, client);
            }
        }
    }
}
