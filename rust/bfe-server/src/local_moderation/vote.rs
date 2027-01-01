//! A vote is a temporary removal from this connection. It cannot create a
//! sanction, affect a different connection or change the directory.
use super::{active, audit, code, target};
use crate::{review::private, udp_server::UdpGameServer};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const TENURE: f64 = 60_000.;
const DURATION: f64 = 30_000.;
const COOLDOWN: f64 = 300_000.;

pub(super) struct Ballot {
    subject: String,
    number: u32,
    deadline: f64,
    electorate: HashMap<u32, String>,
    votes: HashMap<String, bool>,
    quorum: usize,
}

impl Ballot {
    fn start(u: &UdpGameServer, subject: String, now: f64) -> Option<Self> {
        let target = u.peers.get(&subject)?;
        if !active(target) {
            return None;
        }
        let excluded = target.peer.path.network_prefix();
        let electorate: HashMap<_, _> = u
            .peers
            .values()
            .filter(|p| {
                active(p) && !p.controls.silenced && now - p.session.review.joined >= TENURE
            })
            .map(|p| (code(p), p.peer.path.network_prefix()))
            .filter(|(_, prefix)| prefix != &excluded)
            .collect();
        let voters = electorate.values().collect::<HashSet<_>>().len();
        if voters < 3 {
            return None;
        }
        Some(Self {
            subject,
            number: code(target),
            deadline: now + DURATION,
            electorate,
            votes: HashMap::new(),
            quorum: (3 * voters).div_ceil(4).max(3),
        })
    }

    fn cast(&mut self, connection: u32, prefix: &str, answer: bool) -> bool {
        if self
            .electorate
            .get(&connection)
            .is_none_or(|network| network != prefix)
            || self.votes.contains_key(prefix)
        {
            return false;
        }
        self.votes.insert(prefix.to_owned(), answer);
        true
    }

    fn yes(&self) -> usize {
        self.votes.values().filter(|&&v| v).count()
    }
}

fn announce(u: &mut UdpGameServer, text: &str) {
    u.broadcast_events(
        &json!({"type":"chat", "admin":true,"system":true, "sender":"Server", "text":text, "team":false}),
    );
}

pub(crate) fn expire(u: &mut UdpGameServer, now: f64) {
    let Some(vote) = &u.room.ballot else { return };
    let left = u
        .peers
        .get(&vote.subject)
        .is_none_or(|p| code(p) != vote.number || !active(p));
    if !left && now < vote.deadline {
        return;
    }
    let vote = u.room.ballot.take().unwrap();
    let outcome = if left { "target left" } else { "expired" };
    audit(
        "vote-end",
        &vote.subject,
        format!("{outcome} {}/{} required", vote.yes(), vote.quorum),
    );
    announce(u, "Kick vote closed without removing a player.");
}

pub(super) fn command(u: &mut UdpGameServer, id: &str, now: f64, args: &[&str]) {
    if !u.room.rules.vote_to_kick {
        private(u, id, "Vote to kick is off.");
        return;
    }
    expire(u, now);
    let sender = &u.peers[id];
    if !active(sender) || sender.controls.silenced {
        return;
    }
    let voter = code(sender);
    let network = sender.peer.path.network_prefix();
    match args {
        ["kick", number] => {
            if u.room.ballot.is_some() || now < u.room.next_vote {
                private(
                    u,
                    id,
                    "A vote is underway or the five-minute cooldown is active.",
                );
                return;
            }
            let Some(mut vote) = target(u, id, number).and_then(|k| Ballot::start(u, k, now))
            else {
                private(u, id, "Choose an active non-admin. Three other networks need a player connected for a minute.");
                return;
            };
            if !vote.cast(voter, &network, true) {
                private(
                    u,
                    id,
                    "You need a minute in this match on a separate network.",
                );
                return;
            }
            if !audit(
                "vote-start",
                &vote.subject,
                format!("initiator {id} need {}", vote.quorum),
            ) {
                private(u, id, "Audit log unavailable. Vote cancelled.");
                return;
            }
            u.room.next_vote = now + COOLDOWN;
            announce(u, &format!("Remove {} (player {}) from this match? /vote yes or /vote no within 30 seconds. {} yes votes needed.", u.peers[&vote.subject].peer.name, vote.number, vote.quorum));
            u.room.ballot = Some(vote);
        }
        [answer @ ("yes" | "no")] => {
            let Some(vote) = u.room.ballot.as_mut() else {
                private(u, id, "There is no open vote.");
                return;
            };
            if !vote.cast(voter, &network, *answer == "yes") {
                private(
                    u,
                    id,
                    "One vote per eligible network from the original roster.",
                );
                return;
            }
            if vote.yes() < vote.quorum {
                private(u, id, "Vote received.");
                return;
            }
            let vote = u.room.ballot.take().unwrap();
            if !audit(
                "vote-kick",
                &vote.subject,
                format!("{} votes for {} required", vote.yes(), vote.quorum),
            ) {
                announce(u, "Audit log unavailable. Vote cancelled.");
                return;
            }
            u.kick(&vote.subject, "Removed from this match by a player vote.");
            announce(u, "Vote passed. The player has left the match.");
        }
        _ => {
            if let Some(vote) = &u.room.ballot {
                private(
                    u,
                    id,
                    &format!(
                        "Kick player {}. {} yes votes of {} required. /vote yes or /vote no",
                        vote.number,
                        vote.yes(),
                        vote.quorum
                    ),
                );
            } else {
                private(
                    u,
                    id,
                    "Choose an active player with /players, then /vote kick NUMBER.",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{operator::OperatorStore, players, udp_peer::PeerPath};
    use bfe_transport::{crypto::Identity, endpoint::Endpoint, layout::network_contract as net};
    use std::time::{Duration, Instant};

    // Only the source grouping and the policy clock are simulated. Sessions
    // prove their keys over loopback and close through the real game port.
    #[test]
    fn vote_freezes_connections_counts_a_prefix_once_and_only_removes_the_original_target() {
        let _writer = players::TEST_WRITER.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("bfe-ballot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let operator = OperatorStore::open(&dir).unwrap();
        let writer = players::install(&dir);
        assert!(writer.is_some());
        let id = Identity::from_seed([41; 32]);
        let mut server = UdpGameServer::bind(
            0,
            Some("127.0.0.1"),
            id.clone(),
            12,
            12,
            100_000,
            "content".into(),
            "fingerprint".into(),
        )
        .unwrap();
        server.room.rules.vote_to_kick = true;
        let hello = json!({"protocol":net::PROTOCOL,"profile":net::PROFILE,
            "simulation":net::SIMULATION,"content":"fingerprint"})
        .to_string();
        let mut keys = Vec::new();
        let mut clients = Vec::new();
        for seed in 1..=7 {
            let client = Identity::from_seed([seed; 32]);
            let key: String = client.id.iter().map(|b| format!("{b:02x}")).collect();
            let mut ep = Endpoint::connect(
                &format!("127.0.0.1:{}", server.port),
                client,
                id.id,
                hello.as_bytes(),
            )
            .unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while !ep.ready() || !server.has_peer(&key) {
                ep.pump(&mut |_, _, _, _| {}).unwrap();
                server.poll(|_| false);
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(2));
            }
            let peer = server.peers.get_mut(&key).unwrap();
            peer.session.started = true;
            peer.session.review.joined = 0.;
            let net = seed.min(6);
            peer.peer.path = PeerPath::direct(format!("192.0.2.{net}:1234").parse().unwrap());
            clients.push(ep);
            keys.push(key);
        }
        // The recorder opens its database on its own thread, slowly on a busy machine.
        let until = Instant::now() + Duration::from_secs(30);
        while !players::reports_ready() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        let original = code(&server.peers[&keys[0]]).to_string();
        let call = ["kick", &original];
        // Five other prefixes. Two people share the last one.
        command(&mut server, &keys[1], 59_999., &call);
        assert!(server.room.ballot.is_none());
        command(&mut server, &keys[1], 60_000., &call);
        assert_eq!(server.room.ballot.as_ref().unwrap().quorum, 4);
        command(&mut server, &keys[5], 60_001., &["yes"]);
        command(&mut server, &keys[6], 60_002., &["yes"]);
        command(&mut server, &keys[0], 60_003., &["yes"]);
        assert_eq!(server.room.ballot.as_ref().unwrap().yes(), 2);
        command(&mut server, &keys[2], 60_004., &["no"]);
        command(&mut server, &keys[2], 60_005., &["yes"]);
        assert_eq!(server.room.ballot.as_ref().unwrap().yes(), 2);
        // A reconnect by the target invalidates the vote. No other late
        // connection may vote in it and the room cooldown still applies.
        let subject = server.peers.get_mut(&keys[0]).unwrap();
        subject.session.review = crate::review::Review::new(60_010.);
        command(&mut server, &keys[3], 60_011., &["yes"]);
        assert!(server.room.ballot.is_none());
        assert!(server.has_peer(&keys[0]));
        let fresh = code(&server.peers[&keys[0]]).to_string();
        command(&mut server, &keys[1], 61_000., &["kick", &fresh]);
        assert!(server.room.ballot.is_none());
        command(&mut server, &keys[1], 360_000., &["kick", &fresh]);
        assert!(server.room.ballot.is_some());
        expire(&mut server, 390_000.);
        assert!(server.room.ballot.is_none());
        command(&mut server, &keys[1], 660_000., &["kick", &fresh]);
        server.peers.get_mut(&keys[5]).unwrap().session.review =
            crate::review::Review::new(660_001.);
        command(&mut server, &keys[5], 660_002., &["yes"]);
        assert_eq!(server.room.ballot.as_ref().unwrap().yes(), 1);
        for key in &keys[2..=4] {
            command(&mut server, key, 660_003., &["yes"]);
        }
        assert!(server.room.ballot.is_none());
        assert!(!server.has_peer(&keys[0]));
        assert_eq!(server.peers.len(), 6);
        players::close(writer);
        operator.close();
        let db = rusqlite::Connection::open(dir.join("operator.sqlite")).unwrap();
        let count: u32 = db
            .query_row(
                "SELECT count(*) FROM audit WHERE action='local-vote-kick' AND id=?",
                [&keys[0]],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
