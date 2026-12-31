//! A single break owned by the service thread. Nothing here edits the
//! operator's rotation or starts a second world.
use super::{random_below, Rotation, ServerConfig};
use bfe_online::{
    scenario::Labels,
    vote::{Card, Choice, MapVote, Offer, AGAIN, CARDS, OTHER, RANDOM, REFRESHES, SLOTS},
};
use bfe_server::{
    config::{
        battle_digest, check_content_with, check_families, entry_has_content_with, played_entry, query_for_rotation,
        with_slot_settings, with_friendly_fire,
    },
    lobby::match_token,
    local_server::LocalDedicatedServer,
    udp_server::UdpGameServer,
    vote::{has_voters, Poll},
};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Entry {
    index: usize,
    card: Card,
}

/// Rotation order, starting one past the current slot. The index is private:
/// the client only ever selects an ID, including for unedited entries.
struct Deck {
    entries: Vec<Entry>,
    current: Option<Entry>,
    scheduled: Option<Entry>,
    replay: bool,
    random: bool,
    seen: usize,
    set: u8,
}

impl Deck {
    fn new(config: &ServerConfig, current: usize, mut present: impl FnMut(&str) -> bool) -> Option<Self> {
        let used: BTreeSet<_> = (0..config.rotation.len())
            .filter_map(|i| config.scenarios.get(i).map(|s| s.id))
            .collect();
        let mut legacy = (1..).filter(|id| !used.contains(id));
        let mut scheduled = None;
        let ids: Vec<_> = (0..config.rotation.len())
            .map(|i| config.scenarios.get(i).map_or_else(|| legacy.next().unwrap(), |s| s.id))
            .collect();
        let mut entries = Vec::new();
        let mut played = None;
        let mut seen = BTreeSet::new();
        for step in 0..config.rotation.len() {
            let index = (current + step) % config.rotation.len();
            let entry = &config.rotation[index];
            if !present(entry) || check_families(std::slice::from_ref(entry), config.gate).is_err() {
                continue;
            }
            let entry = played_entry(&config.data, entry);
            let Ok(query) = query_for_rotation(&entry, &config.ai) else {
                continue;
            };
            let battle = with_slot_settings(&with_friendly_fire(&query, config.friendly_fire), config, index);
            let card = Card {
                id: ids[index],
                battle,
                labels: Labels::from_scenario(config.scenarios.get(index)),
            };
            if !card.valid() {
                continue;
            }
            let item = Entry { index, card };
            // Abstention follows the real schedule even when an operator
            // deliberately repeats the current battle in the next slot.
            if step != 0 && scheduled.is_none() {
                scheduled = Some(item.clone());
            }
            let key = item.card.battle.strip_suffix("&heroes=0").unwrap_or(&item.card.battle);
            if !seen.insert(key.to_string()) {
                continue;
            }
            if step == 0 {
                played = Some(item);
            } else {
                entries.push(item);
            }
        }
        let replay = matches!(config.map_vote, MapVote::PlayAgain | MapVote::Both);
        if config.map_vote == MapVote::Off || entries.len() + usize::from(replay && played.is_some()) < 2 {
            return None;
        }
        Some(Self {
            entries,
            current: played,
            scheduled,
            replay,
            random: matches!(config.map_vote, MapVote::Random | MapVote::Both),
            seen: 0,
            set: 0,
        })
    }

    fn deal(&mut self) -> Offer {
        let n = self.entries.len();
        // A partial last set starts with all the unseen entries and wraps
        // to fill the empty seats. No repeat inside a set.
        let cards = self
            .entries
            .iter()
            .cycle()
            .skip(self.seen)
            .take(n.min(CARDS))
            .map(|e| e.card.clone())
            .collect();
        self.seen = (self.seen + CARDS).min(n);
        self.set += 1;
        Offer {
            cards,
            again: self.current.as_ref().filter(|_| self.replay).map(|e| e.card.clone()),
            random: self.random,
            refreshes: (n - self.seen)
                .div_ceil(CARDS)
                .min(usize::from(1 + REFRESHES - self.set)) as u8,
        }
    }

    fn decide(&self, offer: &Offer, votes: [u16; SLOTS], draw: impl FnOnce(usize) -> usize) -> Choice {
        let best = votes.into_iter().max().unwrap_or(0);
        if best == 0 {
            return Choice::Abstain;
        }
        // Even when the last deal wraps, the scheduled order breaks ties.
        for entry in &self.entries {
            let choice = Choice::Entry(entry.card.id);
            if offer.slot(choice).is_some_and(|slot| votes[slot] == best) {
                return choice;
            }
        }
        if votes[AGAIN] == best && offer.again.is_some() {
            return Choice::Again;
        }
        if votes[OTHER] == best && offer.refreshes > 0 {
            return Choice::Other;
        }
        if votes[RANDOM] == best && offer.random {
            return Choice::Entry(offer.cards[draw(offer.cards.len())].id);
        }
        Choice::Abstain
    }

    fn resolve(&self, choice: Choice, mut playable: impl FnMut(&Entry) -> bool) -> Option<&Entry> {
        let selected = match choice {
            Choice::Entry(id) => self.entries.iter().find(|e| e.card.id == id),
            Choice::Again => self.current.as_ref(),
            _ => None,
        };
        selected.filter(|e| playable(e)).or_else(|| {
            self.scheduled
                .iter()
                .chain(&self.entries)
                .chain(&self.current)
                .find(|e| playable(e))
        })
    }
}

/// A missing later map can also invalidate an otherwise playable launch
/// (for example a 2004-only rotation). Recheck that exceptional case one
/// slot at a time. Only the copy for this handover loses unavailable slots.
pub(super) fn keep_available(active: &mut ServerConfig) -> Result<(), String> {
    let mods = active.mods_path();
    let check = |entries: &[String]| check_content_with(&active.data, &mods, entries, &active.ai, active.gate).is_ok();
    if check(&active.rotation) {
        return Ok(());
    }
    let available: Vec<_> = active
        .rotation
        .iter()
        .enumerate()
        .filter(|(i, battle)| *i == 0 || check(std::slice::from_ref(*battle)))
        .map(|(i, battle)| (battle, active.scenarios.get(i)))
        .collect();
    let grouped = bfe_online::scenario::group(available.iter().copied());
    let rotation: Vec<_> = available.into_iter().map(|(battle, _)| battle.clone()).collect();
    active.scenarios = bfe_online::scenario::bind(&rotation, &grouped)?;
    active.rotation = rotation;
    Ok(())
}

pub struct Voting {
    udp: Arc<Mutex<UdpGameServer>>,
    round: String,
    family: bfe_family::GameFamily,
    reveal: Option<(Instant, Deck)>,
    election: Option<Election>,
}

struct Election {
    deck: Deck,
    poll: Poll,
    winner: Option<(usize, Instant)>,
}

pub enum Decision {
    Scheduled,
    Selected(usize),
}

impl Voting {
    /// Take only these handles under the service lock. Discovering and
    /// hashing maps must leave health checks and operator commands available.
    pub fn new(local: &LocalDedicatedServer) -> Self {
        Self {
            udp: Arc::clone(&local.udp),
            round: match_token(&local.query).to_owned(),
            family: local.family,
            reveal: None,
            election: None,
        }
    }

    /// None keeps the old world on screen. Only after a decision does the
    /// service reserve the rotation and issue its one reliable match notice.
    pub fn advance(&mut self, config: &ServerConfig, rotation: &Rotation, now: Instant) -> Option<Decision> {
        if config.map_vote == MapVote::Off {
            return Some(Decision::Scheduled);
        }
        let playable = |entry: &Entry| {
            let battle = &config.rotation[entry.index];
            let mods = config.mods_path();
            let Ok(checked) = check_content_with(
                &config.data,
                &mods,
                std::slice::from_ref(battle),
                &config.ai,
                config.gate,
            ) else {
                return false;
            };
            let query = with_slot_settings(
                &with_friendly_fire(&checked.first_query, config.friendly_fire),
                config,
                entry.index,
            );
            // An omitted era may now resolve to a different mission. Never
            // substitute that silently for the card everyone chose.
            query == entry.card.battle
                && (checked.fingerprint.is_some() || battle_digest(&checked.root, checked.family, &query).is_ok())
        };
        let round = &self.round;
        if self.election.is_none() && self.reveal.is_none() {
            let mods = config.mods_path();
            let Some(deck) = Deck::new(config, rotation.index, |entry| {
                entry_has_content_with(&config.data, &mods, entry, &config.ai)
            }) else {
                return Some(Decision::Scheduled);
            };
            let delay = if self.family == bfe_family::GameFamily::Swbf2 {
                8_600
            } else {
                0
            };
            self.reveal = Some((now + Duration::from_millis(delay), deck));
        }
        // Skip the vote and result delay when nobody can vote, but still
        // validate the scheduled map. Keep a winner already announced.
        if self.election.as_ref().is_none_or(|e| e.winner.is_none())
            && !has_voters(&*self.udp.lock().ok()?)
        {
            let deck = self.election.as_ref().map(|e| &e.deck)
                .or_else(|| self.reveal.as_ref().map(|(_, deck)| deck))?;
            return Some(deck.resolve(Choice::Abstain, playable)
                .map_or(Decision::Scheduled, |entry| Decision::Selected(entry.index)));
        }
        if self.election.is_none() {
            if self.reveal.as_ref().is_some_and(|(at, _)| now < *at) {
                return None;
            }
            let (_, mut deck) = self.reveal.take()?;
            let offer = deck.deal();
            let clock = self.udp.lock().ok()?.now_ms();
            let poll = Poll::start(round, deck.set, offer, clock);
            self.election = Some(Election {
                deck,
                poll,
                winner: None,
            });
        }
        let Election { deck, poll, winner } = self.election.as_mut()?;
        let votes = poll.sync(&mut *self.udp.lock().ok()?);
        let entry = if let Some((index, until)) = *winner {
            if now < until {
                return None;
            }
            let selected = deck
                .scheduled
                .iter()
                .chain(&deck.entries)
                .chain(&deck.current)
                .find(|e| e.index == index)?;
            if playable(selected) {
                return Some(Decision::Selected(index));
            }
            // A removed winner gets replaced before any readiness probe
            // learns a match token. Show the replacement to everyone.
            deck.resolve(Choice::Abstain, playable)
        } else {
            let choice = deck.decide(poll.offer(), votes?, random_below);
            if choice == Choice::Other {
                let offer = deck.deal();
                let mut udp = self.udp.lock().ok()?;
                *poll = Poll::start(round, deck.set, offer, udp.now_ms());
                poll.sync(&mut udp);
                return None;
            }
            deck.resolve(choice, playable)
        };
        let Some(entry) = entry else {
            return Some(Decision::Scheduled);
        };
        poll.finish(entry.card.clone());
        poll.sync(&mut *self.udp.lock().ok()?);
        *winner = Some((entry.index, Instant::now() + Duration::from_secs(2)));
        None
    }
}

#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vote_rechecks_the_winner_before_reserving_the_handover() {
        use bfe_family::GameFamily;
        use bfe_server::identity::ServerIdentity;
        let dir = std::env::temp_dir().join(format!("bfe-vote-{}", bfe_server::local_server::random_match_hex()));
        let root = common::minimal_content_dir(&dir);
        let later = GameFamily::Swbf2.content_dir(&root);
        common::invented_battle(&later);
        let config = ServerConfig {
            data: root.to_string_lossy().into_owned(),
            rotation: vec!["swbf1/nab2:rep:conquest".into(), "swbf2/yard:cw:duel".into()],
            map_vote: MapVote::Both,
            game_port: Some(0),
            discovery: false,
            gate: bfe_test_gate::OPEN,
            ..Default::default()
        };
        let identity = ServerIdentity::generate().unwrap();
        let token = "a".repeat(32);
        let local = LocalDedicatedServer::start_with_match_token(
            &config,
            &identity,
            |_| false,
            |_, _, _, _, _, _| {},
            Some(&token),
            None,
        )
        .unwrap();
        let mut rotation = Rotation::default();
        // Bots alone never open a vote, even before the 2005 result fade.
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut vote = Voting::new(&local);
            vote.family = family;
            assert!(matches!(vote.advance(&config, &rotation, Instant::now()), Some(Decision::Selected(1))));
            assert!(vote.election.is_none());
        }
        // Presence alone is insufficient. A broken scheduled map still
        // exists on disk but cannot win by default in an empty room.
        let map = later.join("maps/yard/map.json");
        let original = std::fs::read(&map).unwrap();
        std::fs::write(&map, b"{").unwrap();
        assert!(entry_has_content_with(&config.data, &config.mods_path(), &config.rotation[1], &config.ai));
        let mut empty = Voting::new(&local);
        assert!(matches!(empty.advance(&config, &rotation, Instant::now()), Some(Decision::Selected(0))));
        std::fs::write(map, original).unwrap();
        let mut vote = Voting::new(&local);
        // A result already announced before the last player left is still
        // checked at the end of its reveal, just as for a populated room.
        let mut deck = Deck::new(&config, 0, |_| true).unwrap();
        let offer = deck.deal();
        assert_eq!(offer.cards.len(), 1);
        assert!(offer.again.is_some());
        let mut poll = Poll::start(&token, deck.set, offer, 0.);
        poll.finish(deck.entries[0].card.clone());
        let until = Instant::now() + Duration::from_secs(2);
        vote.election = Some(Election { deck, poll, winner: Some((1, until)) });
        assert!(vote.advance(&config, &rotation, Instant::now()).is_none());
        assert!(!rotation.pending());
        std::fs::remove_file(later.join("maps/yard/map.json")).unwrap();
        assert!(vote.advance(&config, &rotation, until).is_none());
        let (replacement, until) = vote.election.as_ref().unwrap().winner.unwrap();
        assert_eq!(replacement, 0);
        assert!(matches!(
            vote.advance(&config, &rotation, until),
            Some(Decision::Selected(0))
        ));
        let match_plan = rotation.selected(&config, replacement, until).unwrap();
        assert_eq!(match_plan.family, GameFamily::Swbf1);
        assert!(match_plan.config.check().is_ok());
        assert_ne!(match_plan.token, token);
        assert_eq!(config.rotation.len(), 2);
        drop(vote);
        drop(local);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn mixed() -> ServerConfig {
        let mut config = ServerConfig::from_json_value(&json!({
            "rotation": ["swbf1/grove:all:conquest", "swbf2/yard:cw:con", "swbf2/yard:cw:con",
                "swbf2/yard:cw:1flag", "swbf1/grove:all:conquest"],
            "rotationScenarios": {
                "swbf2/yard:cw:con": [{"id":1,"label":"First","heroes":true},{"id":2,"label":"Second","heroes":false}],
                "swbf2/yard:cw:1flag": [{"id":3,"ctfScore":5}]
            }, "mapVote":"both"
        }))
        .unwrap();
        config.gate = bfe_test_gate::OPEN;
        config
    }

    #[test]
    fn vote_loads_one_exact_variant_and_continues_after_it_without_saving() {
        let config = mixed();
        let saved = config.to_json_value();
        let mut deck = Deck::new(&config, 0, |_| true).unwrap();
        let offer = deck.deal();
        assert!(offer.valid());
        assert_eq!(offer.cards.len(), 3);
        assert!(offer.cards[0].battle.contains("&heroes=1"));
        assert!(offer.cards[1].battle.contains("&heroes=0"));
        assert!(offer.cards[2].battle.contains("&limit=5"));
        assert_eq!(offer.refreshes, 0);
        let mut votes = [0; SLOTS];
        let decide = |v| deck.decide(&offer, v, |n| n - 1);
        assert_eq!(decide(votes), Choice::Abstain);
        assert_eq!(deck.resolve(decide(votes), |_| true).unwrap().index, 1);
        votes[RANDOM] = 2;
        assert_eq!(decide(votes), Choice::Entry(3));
        votes[AGAIN] = 2;
        assert_eq!(decide(votes), Choice::Again);
        assert_eq!(deck.resolve(decide(votes), |_| true).unwrap().index, 0);
        votes[0] = 2;
        votes[1] = 2;
        assert_eq!(decide(votes), Choice::Entry(1));
        votes[1] += 1;
        let choice = decide(votes);
        assert_eq!(choice, Choice::Entry(2));
        assert_eq!(deck.resolve(choice, |e| e.index != 2).unwrap().index, 1);
        let entry = deck.resolve(choice, |_| true).unwrap();
        let mut rotation = Rotation::default();
        let now = Instant::now();
        let query = rotation.selected(&config, entry.index, now).unwrap().query.clone();
        assert!(query.starts_with(&format!("{}&match=", entry.card.battle)));
        assert!(rotation.selected(&config, 0, now).is_err());
        assert!(rotation.take_ready(now).is_none());
        let ready = rotation.take_ready(now + Duration::from_secs(1)).unwrap();
        assert_eq!(ready.config.active_scenario().unwrap().id, 2);
        let mut recovered = config.clone();
        let mut running = ready.config.clone();
        running.rotation.truncate(1);
        super::super::recover_playlist(&mut recovered, &running, rotation.index());
        assert_eq!(recovered.rotation.len(), config.rotation.len());
        assert_eq!(recovered.active_scenario().unwrap().id, 2);
        assert_eq!(recovered.scenarios.get(1).unwrap().id, 3);
        assert!(!bfe_server::world_worker::parse_admit_options(&ready.query, "").heroes);
        assert!(rotation.take_ready(now + Duration::from_secs(2)).is_none());
        assert!(rotation
            .schedule(&config, true, now)
            .unwrap()
            .query
            .contains("&limit=5"));
        assert_eq!(config.to_json_value(), saved);
    }

    #[test]
    fn vote_skips_missing_and_short_rotations_and_limits_refreshes() {
        let mut config = mixed();
        config.map_vote = MapVote::Off;
        assert!(Deck::new(&config, 0, |_| true).is_none());
        assert!(config.to_json_value().get("mapVote").is_none());
        assert!(ServerConfig::from_json_value(&json!({"mapVote":"typo"})).is_err());
        config.map_vote = MapVote::Maps;
        assert!(Deck::new(&config, 0, |s| !s.ends_with(":con")).is_none());
        let mut long = ServerConfig {
            map_vote: MapVote::Both,
            ..Default::default()
        };
        long.rotation = (0..26).map(|i| format!("swbf1/field{i}:rep:conquest")).collect();
        let mut deck = Deck::new(&long, 0, |entry| !entry.contains("field2:")).unwrap();
        let mut seen = BTreeSet::new();
        for left in (0..=2).rev() {
            let offer = deck.deal();
            assert_eq!(offer.refreshes, left);
            assert!(offer.cards.iter().all(|card| seen.insert(card.id)));
            let mut votes = [0; SLOTS];
            votes[OTHER] = 1;
            assert_eq!(
                deck.decide(&offer, votes, |_| 0),
                if left > 0 { Choice::Other } else { Choice::Abstain }
            );
        }
        long.rotation.truncate(8);
        let mut deck = Deck::new(&long, 0, |_| true).unwrap();
        let first = deck.deal();
        let last = deck.deal();
        assert_eq!((first.refreshes, last.refreshes), (1, 0));
        assert!(!first.cards.contains(&last.cards[0]));
        let mut votes = [0; SLOTS];
        votes[..2].fill(1);
        assert_eq!(deck.decide(&last, votes, |_| 0), Choice::Entry(first.cards[0].id));
    }
}
