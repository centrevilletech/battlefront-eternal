//! Player and map-free sessions use the same ballot. Only a server receipt
//! changes the recorded choice. The cursor and the scoreboard are local.
use bfe_online::vote::{Card, Cast, Choice, Counts, Offer, Update, LONGEST_MS, MAX_BYTES, REFRESHES, SLOTS};
use bfe_transport::{connection::Lane, endpoint::Endpoint};

pub const ABSTAIN: usize = SLOTS;
pub const SCORE: usize = SLOTS + 1;

#[derive(Default)]
pub struct Voting {
    round: String,
    pub ballot: Option<Ballot>,
}

pub struct Ballot {
    pub round: String,
    pub set: u8,
    pub counts: Counts,
    pub offer: Option<Offer>,
    pub winner: Option<Card>,
    pub focus: usize,
    pub scores: bool,
    pub failed: bool,
    serial: u32,
    // A held key belongs to the set in which it went down. The new
    // ballot created on refresh has no pressed key, just like a rejoin.
    pressed: Option<(&'static str, usize)>,
    ends: f64,
}

impl Voting {
    /// The ballot and its scoreboard cover the setup panel. A click or
    /// confirmation there must never trigger a hidden mod or content exit.
    pub fn sit_out_shortcuts(&self) -> bool {
        self.ballot.is_none()
    }

    pub fn new(round: &str) -> Self {
        Self {
            round: round.into(),
            ballot: None,
        }
    }

    pub fn receive(&mut self, bytes: &[u8], now: f64) {
        #[derive(serde::Deserialize)]
        struct Event {
            vote: Update,
        }
        if bytes.len() > MAX_BYTES || self.round.len() != 32 {
            return;
        }
        let Ok(Event { vote }) = serde_json::from_slice(bytes) else {
            return;
        };
        if vote.round != self.round
            || !(1..=REFRESHES + 1).contains(&vote.set)
            || vote.left > LONGEST_MS
            || vote.counts.votes.iter().map(|n| u32::from(*n)).sum::<u32>() > 256
            || self
                .ballot
                .as_ref()
                .is_some_and(|b| vote.set < b.set || b.winner.is_some())
        {
            return;
        }
        let ends = now + f64::from(vote.left);
        let current = self.ballot.as_ref().filter(|b| b.set == vote.set);
        if current.is_some() == vote.offer.is_some() {
            return;
        }
        let Some(offer) = vote.offer.as_ref().or_else(|| current?.offer.as_ref()) else {
            return;
        };
        if !offer.valid()
            || vote.set + offer.refreshes > 1 + REFRESHES
            || (vote.counts.yours != Choice::Abstain
                && offer
                    .slot(vote.counts.yours)
                    .is_none_or(|slot| vote.counts.votes[slot] == 0))
            || vote
                .counts
                .votes
                .iter()
                .enumerate()
                .any(|(i, &n)| n != 0 && offer.choice(i).is_none())
        {
            return;
        }
        if let Some(b) = self.ballot.as_mut().filter(|b| b.set == vote.set) {
            b.ends = b.ends.min(ends);
            b.counts = vote.counts;
            return;
        }
        self.ballot = Some(Ballot {
            round: vote.round,
            set: vote.set,
            counts: vote.counts,
            offer: vote.offer,
            focus: 0,
            winner: None,
            scores: false,
            failed: false,
            serial: 0,
            pressed: None,
            ends,
        });
    }

    pub fn announced(&mut self, bytes: &[u8]) {
        // Seal the round even if a late ballot follows the match notice.
        self.round.clear();
        let Some(ballot) = &mut self.ballot else { return };
        // Show an operator override on the same screen, including in the
        // map-free lobby. The normal match reader alone decides what to join.
        #[derive(serde::Deserialize)]
        struct Announcement {
            query: String,
            #[serde(default)]
            scenario: bfe_online::scenario::Labels,
        }
        let Some(next) = (bytes.len() <= 4096)
            .then(|| serde_json::from_slice::<Announcement>(bytes).ok())
            .flatten()
        else {
            self.ballot = None;
            return;
        };
        let battle = next.query.split("&match=").next().unwrap_or_default();
        if ballot.winner.as_ref().is_some_and(|card| card.battle == battle) {
            return;
        }
        ballot.winner = Some(Card {
            id: 0,
            battle: battle.into(),
            labels: next.scenario,
        });
        ballot.offer = None;
        ballot.pressed = None;
        ballot.failed = false;
        ballot.scores = false;
        ballot.focus = SCORE;
    }
}

impl Ballot {
    pub fn seconds(&self, now: f64) -> u32 {
        super::rotation::countdown_seconds(self.ends, now)
    }

    fn command(&mut self, slot: usize, now: f64) -> Option<Vec<u8>> {
        if self.seconds(now) == 0 {
            return None;
        }
        let offer = self.offer.as_ref()?;
        let choice = if slot == ABSTAIN {
            Choice::Abstain
        } else {
            offer.choice(slot)?
        };
        self.serial = self.serial.checked_add(1)?;
        let vote = Cast {
            round: self.round.clone(),
            set: self.set,
            serial: self.serial,
            choice,
        };
        serde_json::to_vec(&serde_json::json!({"type":"map-vote", "vote":vote})).ok()
    }

    pub fn activate(&mut self, set: u8, slot: usize, endpoint: &mut Endpoint) {
        if set != self.set {
            return;
        }
        self.pressed = None;
        if slot == SCORE {
            self.scores = !self.scores;
            return;
        }
        if self.scores {
            return;
        }
        if let Some(bytes) = self.command(slot, endpoint.now()) {
            self.focus = slot;
            self.failed = !matches!(endpoint.send(Lane::Events, true, &bytes), Ok(true)) || endpoint.flush().is_err();
        }
    }

    // Holding a ballot key cannot move the hidden results table, confirm
    // another choice, or toggle between the two views a second time.
    pub fn blocks_repeat(&self, code: &str) -> bool {
        code == "KeyV" || (!self.scores && matches!(code,
            "Tab" | "Escape" | "PageUp" | "PageDown" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
            | "Enter" | "NumpadEnter" | "Space" | "Digit1" | "Digit2" | "Digit3" | "Digit4" | "Digit5" | "Digit6"))
    }

    pub fn key(&mut self, code: &'static str, down: bool, columns: usize, endpoint: &mut Endpoint) -> bool {
        // In an online 2004 battle Start becomes Escape on the end table,
        // which leaves the server. Only pass it on when the table is visible.
        if code == "PadStart" {
            return !self.scores;
        }
        if !down {
            let Some((_, slot)) = self.pressed.filter(|(held, _)| *held == code) else {
                return false;
            };
            self.activate(self.set, slot, endpoint);
            return true;
        }
        // The table keeps its own keys, so only V (West on a controller) leads
        // back. Tab turns the 2005 results' pages, as the top face button does.
        if code == "KeyV" || (!self.scores && matches!(code, "Tab" | "Escape")) {
            self.pressed = None;
            self.scores = !self.scores;
            return true;
        }
        if self.scores {
            return false;
        }
        match code {
            "Enter" | "NumpadEnter" | "Space" | "PadConfirm" => self.pressed = Some((code, self.focus)),
            "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => self.navigate(code, columns.max(1)),
            "Digit1" | "Digit2" | "Digit3" | "Digit4" | "Digit5" | "Digit6" => {
                self.pressed = Some((code, usize::from(code.as_bytes()[5] - b'1')));
            }
            // A button the ballot has no use for must not turn the hidden table.
            "PadOther" | "PageUp" | "PageDown" => {}
            _ => return false,
        }
        true
    }

    fn navigate(&mut self, code: &str, columns: usize) {
        let Some(offer) = &self.offer else { return };
        let enabled = |i| i >= ABSTAIN || offer.choice(i).is_some();
        let n = offer.cards.len();
        let i = self.focus;
        self.focus = match code {
            "ArrowUp" if i >= n => n - 1,
            "ArrowUp" if i >= columns => i - columns,
            "ArrowUp" => SCORE,
            "ArrowDown" if i >= n => 0,
            "ArrowDown" if i + columns < n => i + columns,
            "ArrowDown" => (n..=SCORE).find(|&s| enabled(s)).unwrap_or(ABSTAIN),
            "ArrowLeft" => (0..i).rev().find(|&s| enabled(s)).unwrap_or(SCORE),
            _ => (i + 1..=SCORE).find(|&s| enabled(s)).unwrap_or(0),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_online::vote::VOTE_MS;
    use serde_json::json;

    fn round() -> String {
        "a".repeat(32)
    }

    fn offer() -> Offer {
        let cards = (11..=16)
            .map(|id| Card {
                id,
                battle: format!("?map=field{id}&side=rep"),
                labels: bfe_online::scenario::Labels {
                    display_name: "界".repeat(40),
                    label: "🌠".repeat(28),
                },
            })
            .collect();
        Offer {
            cards,
            again: None,
            random: true,
            refreshes: 2,
        }
    }

    fn event(set: u8, offer: Option<Offer>, counts: Counts) -> Vec<u8> {
        serde_json::to_vec(&json!({"type":"map-ballot", "vote": Update {
            round: round(), set, left: VOTE_MS, counts, offer,
        }}))
        .unwrap()
    }

    #[test]
    fn the_vote_keeps_its_last_fraction_of_a_second() {
        let mut voting = Voting::new(&round());
        let now = 14_384.020_014;
        voting.receive(&event(1, Some(offer()), Counts::default()), now);
        let b = voting.ballot.as_mut().unwrap();
        b.ends = now + 2_000.;
        assert_eq!(b.seconds(now), 2);
        assert!(b.command(0, b.ends - 0.000_1).is_some());
        assert!(b.command(0, b.ends).is_none());
    }

    #[test]
    fn vote_blocks_sit_out_setup_shortcuts_on_the_cards_and_the_scoreboard() {
        let mut voting = Voting::new(&round());
        assert!(voting.sit_out_shortcuts());
        voting.receive(&event(1, Some(offer()), Counts::default()), 0.);
        assert!(!voting.sit_out_shortcuts());
        let mut endpoint = Endpoint::detached();
        voting.ballot.as_mut().unwrap().activate(1, SCORE, &mut endpoint);
        assert!(voting.ballot.as_ref().unwrap().scores);
        assert!(!voting.sit_out_shortcuts());
        voting.ballot = None;
        assert!(voting.sit_out_shortcuts());
    }

    #[test]
    fn vote_keeps_focus_independent_rejects_old_sets_and_never_renews_the_clock() {
        let mut voting = Voting::new(&round());
        let first = event(1, Some(offer()), Counts::default());
        voting.receive(&first, 0.);
        let b = voting.ballot.as_mut().unwrap();
        let mut endpoint = Endpoint::detached();
        assert!(b.key("ArrowDown", true, 3, &mut endpoint));
        assert_eq!(b.focus, 3);
        let first_vote = b.command(0, 1.).unwrap();
        let cast: serde_json::Value = serde_json::from_slice(&first_vote).unwrap();
        assert_eq!(cast["vote"]["choice"], json!({"entry":11}));
        assert_eq!(b.counts.yours, Choice::Abstain);
        let mut counts = Counts {
            yours: Choice::Entry(11),
            ..Default::default()
        };
        counts.votes[0] = 1;
        voting.receive(&event(1, None, counts), 3000.);
        let b = voting.ballot.as_mut().unwrap();
        assert_eq!((b.focus, b.counts.yours, b.seconds(3000.)), (3, Choice::Entry(11), 3));
        assert!(b.command(1, f64::from(VOTE_MS)).is_none());
        assert!(b.key("Tab", true, 3, &mut endpoint) && b.scores);
        assert!(!b.key("Enter", true, 3, &mut endpoint));
        assert!(b.key("KeyV", true, 3, &mut endpoint) && !b.scores);
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            for _ in 0..120 {
                b.navigate("ArrowRight", 3);
                assert_eq!(b.seconds(4000.), 2);
            }
        });
        assert_eq!(allocations, 0);
        let second = event(
            2,
            Some(Offer {
                refreshes: 1,
                ..offer()
            }),
            Counts::default(),
        );
        voting.receive(&second, 10_000.);
        voting.receive(&first, 10_001.);
        voting.receive(&event(1, None, counts), 10_002.);
        let b = voting.ballot.as_mut().unwrap();
        b.activate(1, 3, &mut endpoint);
        assert_eq!((b.set, b.focus, b.serial, b.counts.yours), (2, 0, 0, Choice::Abstain));
        voting.announced(b"{}");
        voting.receive(&first, 15_000.);
        assert!(voting.ballot.is_none());
    }

    #[test]
    fn vote_keeps_start_off_the_hidden_2004_end_table() {
        let mut voting = Voting::new(&round());
        let mut endpoint = Endpoint::detached();
        voting.receive(&event(1, Some(offer()), Counts::default()), 0.);
        let b = voting.ballot.as_mut().unwrap();
        assert!(b.key("PadStart", true, 3, &mut endpoint));
        assert!(b.key("PadStart", false, 3, &mut endpoint));
        assert_eq!(b.serial, 0);
        assert!(!b.scores);
        assert!(b.key("Tab", true, 3, &mut endpoint));
        assert!(b.scores);
        assert!(!b.key("PadStart", true, 3, &mut endpoint));
        assert_eq!(b.serial, 0);
    }

    #[test]
    fn vote_leaves_the_results_their_own_keys_and_returns_on_v_or_a_click() {
        let mut voting = Voting::new(&round());
        let mut endpoint = Endpoint::detached();
        voting.receive(&event(1, Some(offer()), Counts::default()), 0.);
        let b = voting.ballot.as_mut().unwrap();
        // The top face button and shoulders cannot open Details behind the ballot.
        // A release still reaches the table, which may have seen the press.
        assert!(b.key("PadOther", true, 3, &mut endpoint) && !b.scores);
        assert!(!b.key("PadOther", false, 3, &mut endpoint));
        for key in ["PageUp", "PageDown"] {
            assert!(b.key(key, true, 3, &mut endpoint) && !b.scores);
        }
        for key in ["KeyV", "PageUp", "PageDown", "ArrowDown", "Enter", "Tab"] {
            assert!(b.blocks_repeat(key));
        }
        assert!(!b.blocks_repeat("KeyT"));
        for open in ["KeyV", "Tab", "Escape"] {
            assert!(b.key(open, true, 3, &mut endpoint) && b.scores, "{open} shows the results");
            assert!(!b.key(open, false, 3, &mut endpoint));
            assert!(b.blocks_repeat("KeyV"));
            assert!(!b.blocks_repeat("ArrowDown"));
            for own in ["PadOther", "Tab", "Escape", "PadConfirm", "Enter", "ArrowUp", "ArrowDown", "PageUp", "PageDown", "Digit1"] {
                assert!(!b.key(own, true, 3, &mut endpoint) && b.scores, "{own} is the results' own");
                assert!(!b.key(own, false, 3, &mut endpoint) && b.scores);
            }
            assert!(b.key("KeyV", true, 3, &mut endpoint) && !b.scores);
            assert!(!b.key("KeyV", false, 3, &mut endpoint) && !b.scores);
        }
        b.activate(1, SCORE, &mut endpoint);
        assert!(b.scores);
        b.activate(1, SCORE, &mut endpoint);
        assert!(!b.scores);
        // A press begun on the ballot is not a vote once the results were opened.
        assert!(b.key("PadConfirm", true, 3, &mut endpoint));
        assert!(b.key("KeyV", true, 3, &mut endpoint) && b.scores);
        assert!(!b.key("PadConfirm", false, 3, &mut endpoint));
        assert_eq!((b.serial, b.focus), (0, 0));
    }

    #[test]
    fn vote_requires_a_press_and_release_on_the_same_set_and_device() {
        for code in ["Enter", "NumpadEnter", "Space", "PadConfirm", "Digit3"] {
            let mut voting = Voting::new(&round());
            let mut endpoint = Endpoint::detached();
            voting.receive(&event(1, Some(offer()), Counts::default()), 0.);
            let b = voting.ballot.as_mut().unwrap();
            assert!(!b.key(code, false, 3, &mut endpoint), "release from gameplay");
            assert!(b.key(code, true, 3, &mut endpoint));
            assert_eq!(b.serial, 0);
            voting.receive(
                &event(
                    2,
                    Some(Offer {
                        refreshes: 1,
                        ..offer()
                    }),
                    Counts::default(),
                ),
                100.,
            );
            let b = voting.ballot.as_mut().unwrap();
            assert!(!b.key(code, false, 3, &mut endpoint), "old release after refresh");
            assert_eq!(b.serial, 0);
            assert!(b.key(code, true, 3, &mut endpoint));
            let other = if code == "Enter" { "PadConfirm" } else { "Enter" };
            assert!(!b.key(other, false, 3, &mut endpoint));
            assert!(b.key(code, false, 3, &mut endpoint));
            assert_eq!(b.serial, 1);
            assert_eq!(b.focus, if code == "Digit3" { 2 } else { 0 });
        }
    }

    #[test]
    fn vote_ignores_unsupported_or_truncated_ballots_and_supersedes_on_match() {
        let mut receiver = super::super::receiver::Receiver::new(json!({}));
        receiver.voting = Voting::new(&round());
        receiver.message(true, br#"{"type":"future-vote","unknown":1}"#, 0.);
        let mut invalid = offer();
        invalid.cards[0].id = invalid.cards[1].id;
        receiver.message(true, &event(1, Some(invalid), Counts::default()), 1.);
        assert!(receiver.voting.ballot.is_none());
        let bytes = event(1, Some(offer()), Counts::default());
        let mut wrong = Voting::new(&"b".repeat(32));
        wrong.receive(&bytes, 0.);
        assert!(wrong.ballot.is_none());
        receiver.message(true, &bytes, 2.);
        let voting = &mut receiver.voting;
        for end in [0, 1, bytes.len() / 2, bytes.len() - 1] {
            voting.receive(&bytes[..end], 0.);
        }
        voting.receive(&vec![b' '; MAX_BYTES + 1], 0.);
        let b = voting.ballot.as_ref().unwrap();
        assert_eq!(b.offer.as_ref().unwrap().cards[0].labels.label.chars().count(), 28);
        let matched = json!({"type":"match","query":format!("?map=field&match={}", "c".repeat(32)), "scenario":{"label":"Admin"}});
        receiver.message(true, matched.to_string().as_bytes(), 3.);
        assert!(receiver.error().is_none());
        let ballot = receiver.voting.ballot.as_ref().unwrap();
        assert!(ballot.offer.is_none());
        assert_eq!(ballot.winner.as_ref().unwrap().labels.label, "Admin");
        assert_eq!(
            receiver.next_match.as_ref().unwrap().scenario.as_ref().unwrap().label,
            "Admin"
        );
    }
}
