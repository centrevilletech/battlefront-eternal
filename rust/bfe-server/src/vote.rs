//! The service opens a poll between battles. Each authenticated connection
//! owns its ballot. Replacing or dropping the session drops its vote too.
use crate::udp_server::UdpGameServer;
use bfe_online::vote::{Cast, Choice, Counts, Offer, Update, SLOTS, VOTE_MS};
use std::sync::Arc;

/// All connected identities, including spectators and clients sitting out.
/// Use the same order for tallying, sending updates and clearing ballots.
pub(crate) fn participants(udp: &UdpGameServer) -> Vec<String> {
    let mut ids = udp.players();
    ids.sort_unstable();
    ids
}

/// Count the same authenticated connections as the ballot, including those
/// sitting out of this map. Do not wait for a closing session or a bot.
pub fn has_voters(udp: &UdpGameServer) -> bool {
    udp.peers.values().any(|peer| !peer.session.closed)
}

struct Window {
    round: String,
    set: u8,
    offer: Offer,
}

#[derive(Default)]
pub(crate) struct Ballot {
    window: Option<Arc<Window>>,
    serial: u32,
    choice: Choice,
    ends: f64,
    sent: Option<(Counts, f64)>,
}

impl Ballot {
    pub(crate) fn cast(&mut self, cast: Cast, now: f64) {
        let Some(window) = &self.window else { return };
        if now >= self.ends
            || cast.round != window.round
            || cast.set != window.set
            || cast.serial <= self.serial
            || (cast.choice != Choice::Abstain && window.offer.slot(cast.choice).is_none())
        {
            return;
        }
        self.choice = cast.choice;
        self.serial = cast.serial;
    }

    fn current(&self, window: &Arc<Window>) -> bool {
        self.window.as_ref().is_some_and(|w| Arc::ptr_eq(w, window))
    }
}

/// The players the ended battle waits for, by key and session: the same ones as for NEXT
/// (`UdpGameServer::played`). Everyone else may vote, but the vote never waits for them.
pub type Waited = Arc<[(String, u32)]>;

pub struct Poll {
    window: Arc<Window>,
    waited: Waited,
    ends: f64,
    publish_at: f64,
}

impl Poll {
    pub fn start(round: &str, set: u8, offer: Offer, now: f64, waited: Waited) -> Self {
        Self {
            window: Arc::new(Window {
                round: round.into(),
                set,
                offer,
            }),
            waited,
            ends: now + f64::from(VOTE_MS),
            publish_at: now,
        }
    }

    pub fn offer(&self) -> &Offer {
        &self.window.offer
    }

    /// Ends the set now: the next [`Self::sync`] gives its votes.
    pub fn close(&mut self) {
        self.ends = f64::NEG_INFINITY;
    }

    /// Whether everyone waited for who is still here has answered. An explicit abstention is an
    /// answer: serial zero means there was none.
    fn answered(&self, udp: &UdpGameServer) -> bool {
        let mut here = self.waited.iter().filter_map(|(id, session)| {
            udp.peers.get(id).filter(|peer| peer.peer.session_id == *session && !peer.session.closed)
        }).peekable();
        here.peek().is_some() && here.all(|peer| {
            let ballot = &peer.session.vote;
            ballot.current(&self.window) && ballot.serial != 0
        })
    }

    /// Coalesce changes, including several clicks in one poll, into at most
    /// ten small updates a second. A slow peer gets the latest complete tally
    /// when its events backlog drains. No work on the world tick.
    /// Gives the votes once the set is over.
    pub fn sync(&mut self, udp: &mut UdpGameServer) -> Option<[u16; SLOTS]> {
        let now = udp.now_ms();
        let closed = now >= self.ends;
        if now < self.publish_at && !closed {
            return None;
        }
        self.publish_at = now + 100.;
        let ids = participants(udp);
        let mut votes = [0; SLOTS];
        for id in &ids {
            let peer = &udp.peers[id];
            let ballot = &peer.session.vote;
            if peer.session.closed || !ballot.current(&self.window) {
                continue;
            }
            if let Some(slot) = self.offer().slot(ballot.choice) {
                votes[slot] += 1;
            }
        }
        if closed {
            return Some(votes);
        }
        if self.answered(udp) {
            // Leave a short correction window. Changes of mind, late arrivals
            // and reconnects cannot restart or extend it.
            self.ends = self.ends.min(now + 2_000.);
        }
        for id in ids {
            let Some(peer) = udp.peers.get_mut(&id) else { continue };
            if peer.session.closed {
                continue;
            }
            // Players cannot send normal gameplay controls on the results
            // screen. Keep them out of idle moderation while they vote.
            peer.controls.waiting(now);
            let ballot = &mut peer.session.vote;
            if !ballot.current(&self.window) {
                *ballot = Ballot {
                    window: Some(self.window.clone()),
                    ..Default::default()
                };
            }
            // Enforce the cutoff on receipt even if the countdown update
            // has to be retried once the reliable queue drains.
            ballot.ends = self.ends;
            let counts = Counts {
                votes,
                yours: ballot.choice,
            };
            if ballot.sent == Some((counts, self.ends)) {
                continue;
            }
            let vote = Update {
                round: self.window.round.clone(),
                set: self.window.set,
                left: ms_left(self.ends, now),
                counts,
                offer: ballot.sent.is_none().then(|| self.offer().clone()),
            };
            let event = serde_json::json!({"type": "map-ballot", "vote": vote});
            if udp.send_superseding(&id, &event) {
                udp.peers.get_mut(&id).unwrap().session.vote.sent = Some((counts, self.ends));
            }
        }
        None
    }
}

/// The whole milliseconds left until `ends`, rounded up (at most [`VOTE_MS`]). The difference is
/// rounded to the microsecond first: `now + 2_000.` less `now` comes back a hair over 2000 when
/// the sum crosses a power of two, and rounding that up told the players 2001 ms.
fn ms_left(ends: f64, now: f64) -> u32 {
    if now >= ends {
        return 0;
    }
    ((((ends - now) * 1000.).round() / 1000.).ceil() as u32).clamp(1, VOTE_MS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_session::GameSessionState;
    use bfe_online::vote::Card;
    use serde_json::json;

    #[test]
    fn a_two_second_window_is_two_thousand_milliseconds_whenever_it_starts() {
        // Across the 2 s before 2^14 ms (where `now + 2000.` loses its last bit) and at ordinary
        // moments: the shortened window reads 2000, never 2001.
        let mut rounded_up = 0;
        for step in 0..200_000u32 {
            for base in [16_384. - 2_000., 5_000.] {
                let now = base + f64::from(step) * 0.010_007;
                let ends = now + 2_000.;
                rounded_up += usize::from(((ends - now).ceil() as u32) != 2_000);
                assert_eq!(ms_left(ends, now), 2_000, "at {now}");
            }
        }
        assert!(rounded_up > 0, "the sweep no longer meets the rounding it guards against");
        assert_eq!(ms_left(0.000_1, 0.), 1, "an open vote still takes input");
        assert_eq!(ms_left(1., 1.), 0);
        assert_eq!(ms_left(1_000.5, 0.), 1_001, "a part of a millisecond still counts");
        assert_eq!(ms_left(0., 10.), 0);
        assert_eq!(ms_left(f64::from(VOTE_MS) * 2., 0.), VOTE_MS);
    }

    #[test]
    fn vote_uses_the_session_deadline_round_and_monotonic_serial() {
        let mut session = GameSessionState::new("one".into(), 0.);
        let window = Poll::start(
            "round",
            2,
            Offer {
                cards: vec![Card {
                    id: 42,
                    battle: "?map=yard".into(),
                    labels: Default::default(),
                }],
                random: false,
                again: None,
                refreshes: 1,
            },
            0.,
            Waited::from([]),
        )
        .window;
        session.vote.window = Some(window);
        session.vote.ends = f64::from(VOTE_MS);
        let mut oversized = json!({"type":"map-vote","vote":{
            "round":"round","set":2,"serial":10,"choice":"other"
        }})
        .to_string();
        oversized.push_str(&" ".repeat(257));
        for raw in [
            oversized.as_bytes(),
            br#"{"type":"map-vote","vote":{"choice":"newer"}}"#,
            br#"{"type":"newer-event"}"#,
        ] {
            assert!(session.on_events_message(raw, 0.).is_empty());
            assert_eq!(session.vote.serial, 0);
            assert!(!session.closed);
        }
        let mut click = |round: &str, set: u8, serial: u32, choice: Choice, at: f64| {
            let msg = json!({"type":"map-vote","vote": Cast { round: round.into(), set, serial, choice }});
            assert!(session.on_events_message(msg.to_string().as_bytes(), at).is_empty());
            session.vote.choice
        };
        let first = Choice::Entry(42);
        assert_eq!(click("round", 2, 2, first, 0.), first);
        for (round, set, serial, choice) in [
            ("old", 2, 3, Choice::Other),
            ("round", 1, 3, Choice::Other),
            ("round", 2, 1, Choice::Abstain),
            ("round", 2, 2, Choice::Other),
            ("round", 2, 3, Choice::Entry(41)),
            ("round", 2, 3, Choice::Again),
            ("round", 2, 3, Choice::Random),
        ] {
            assert_eq!(click(round, set, serial, choice, 1.), first);
        }
        assert_eq!(click("round", 2, 3, Choice::Other, 20.), Choice::Other);
        assert_eq!(click("round", 2, 4, Choice::Abstain, 21.), Choice::Abstain);
        assert_eq!(click("round", 2, 5, first, f64::from(VOTE_MS)), Choice::Abstain);
        session.vote.ends = 2_100.;
        let late = Cast { round: "round".into(), set: 2, serial: 5, choice: first };
        session.vote.cast(late, 2_100.);
        assert_eq!(session.vote.serial, 4, "the shortened deadline also rejects late input");
        let replacement = GameSessionState::new("one".into(), 22.);
        assert!(replacement.vote.window.is_none());
    }
}
