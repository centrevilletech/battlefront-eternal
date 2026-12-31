//! Optional Events messages between rounds. Commands carry only an entry ID or
//! an action. The authority retains the playlist, query and rule overrides.
use crate::scenario::{Labels, LABEL_LENGTH, TITLE_LENGTH};
use serde::{Deserialize, Serialize};

pub const CARDS: usize = 6;
pub const OTHER: usize = CARDS;
pub const AGAIN: usize = OTHER + 1;
pub const RANDOM: usize = AGAIN + 1;
pub const SLOTS: usize = RANDOM + 1;
pub const REFRESHES: u8 = 2;
/// A set of cards. With the three seconds the winner is announced for, a vote takes about as
/// long as the results stay up without one.
pub const VOTE_MS: u32 = 6_000;
/// The longest set a player follows: a server may give more time than this version does.
pub const LONGEST_MS: u32 = 60_000;
pub const MAX_BYTES: usize = 24 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MapVote {
    #[default]
    Off,
    Maps,
    PlayAgain,
    Random,
    Both,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Choice {
    #[default]
    Abstain,
    Entry(u32),
    Other,
    Again,
    Random,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Card {
    pub id: u32,
    pub battle: String,
    pub labels: Labels,
}

impl Card {
    pub fn valid(&self) -> bool {
        self.id != 0
            && self.battle.len() <= 2048 - "&match=".len() - 32
            && self.battle.is_ascii()
            && self
                .battle
                .strip_prefix("?map=")
                .is_some_and(|s| !s.is_empty() && !s.starts_with('&'))
            && !self.battle.contains("&match=")
            && crate::declared::check_next(&self.battle).is_ok()
            && !self
                .battle
                .bytes()
                .any(|b| b.is_ascii_control() || matches!(b, b'"' | b'\\'))
            && self.labels.display_name.chars().count() <= TITLE_LENGTH
            && self.labels.label.chars().count() <= LABEL_LENGTH
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Offer {
    pub cards: Vec<Card>,
    pub again: Option<Card>,
    pub random: bool,
    pub refreshes: u8,
}

impl Offer {
    pub fn valid(&self) -> bool {
        let n = self.cards.len();
        (1..=CARDS).contains(&n)
            && (n >= 2 || self.again.is_some())
            && self.refreshes <= REFRESHES
            && self
                .cards
                .iter()
                .chain(&self.again)
                .enumerate()
                .all(|(i, c)| c.valid() && !self.cards[..i].iter().any(|other| other.id == c.id))
    }

    pub fn choice(&self, slot: usize) -> Option<Choice> {
        match slot {
            OTHER if self.refreshes != 0 => Some(Choice::Other),
            AGAIN if self.again.is_some() => Some(Choice::Again),
            RANDOM if self.random => Some(Choice::Random),
            _ => self.cards.get(slot).map(|card| Choice::Entry(card.id)),
        }
    }

    pub fn slot(&self, choice: Choice) -> Option<usize> {
        (0..SLOTS).find(|&slot| self.choice(slot) == Some(choice))
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cast {
    pub round: String,
    pub set: u8,
    pub serial: u32,
    pub choice: Choice,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
    pub votes: [u16; SLOTS],
    pub yours: Choice,
}

/// `offer` is sent once to each peer for each set. Subsequent changes carry
/// the whole tally and that recipient's own recorded choice, never voter IDs.
#[derive(Debug, Serialize, Deserialize)]
pub struct Update {
    pub round: String,
    pub set: u8,
    pub left: u32,
    pub counts: Counts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offer: Option<Offer>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vote_packet_fits_even_with_utf8_titles_and_the_longest_battles() {
        let card = |id| Card {
            id,
            battle: format!("?map={}", "x".repeat(2004)),
            labels: Labels {
                display_name: "🌠".repeat(TITLE_LENGTH),
                label: "界".repeat(LABEL_LENGTH),
            },
        };
        let mut offer = Offer {
            cards: (1..=6).map(card).collect(),
            again: Some(card(u32::MAX)),
            random: true,
            refreshes: 2,
        };
        assert!(offer.valid());
        let update = Update {
            round: "a".repeat(32),
            set: 1,
            left: VOTE_MS,
            counts: Counts::default(),
            offer: Some(offer.clone()),
        };
        let bytes = serde_json::to_vec(&serde_json::json!({"type":"map-ballot","vote":update})).unwrap();
        assert!(bytes.len() < MAX_BYTES);
        assert!(serde_json::from_slice::<serde_json::Value>(&bytes[..bytes.len() - 1]).is_err());
        offer.cards[0].id = u32::MAX;
        assert!(!offer.valid());
        offer.cards[0] = card(1);
        offer.cards[0].labels.label.push('!');
        assert!(!offer.valid());
    }
}
