//! The ballot between two battles, run by the service thread. It only chooses: the winner is
//! announced, loaded and passed over like any other next battle.
use super::{random_below, Place, Rotation, ServerConfig};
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
    next_battle::SWBF2_RESULT_MS,
    vote::{has_voters, Poll, Waited},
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
    fn new(config: &ServerConfig, current: &super::Place, mut present: impl FnMut(&str) -> bool) -> Option<Self> {
        let used: BTreeSet<_> = (0..config.rotation.len())
            .filter_map(|i| config.scenarios.get(i).map(|s| s.id))
            .collect();
        let mut legacy = (1..).filter(|id| !used.contains(id));
        let mut scheduled = None;
        let mut ids: Vec<_> = (0..config.rotation.len())
            .map(|i| config.scenarios.get(i).map_or_else(|| legacy.next().unwrap(), |s| s.id))
            .collect();
        // A one-off battle has no playlist slot. Give it the extra position
        // for Play Again and offer the entire playlist from the resume point.
        let n = config.rotation.len();
        if current.once.is_some() {
            ids.push(legacy.next()?);
        }
        let mut entries = Vec::new();
        let mut played = None;
        let mut seen = BTreeSet::new();
        for step in 0..ids.len() {
            let index = if step == 0 && current.once.is_some() { n } else { (current.index + step) % n };
            let entry = config.rotation.get(index).or(current.once.as_ref())?;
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
pub fn keep_available(active: &mut ServerConfig) -> Result<(), String> {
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

/// The vote after one battle. It keeps its own copy of the playlist, so that reading the maps
/// holds no lock an operator's request or a health check waits for.
pub struct Voting {
    udp: Arc<Mutex<UdpGameServer>>,
    round: String,
    config: ServerConfig,
    current: Place,
    waited: Waited,
    opens: Instant,
    election: Option<(Deck, Option<Poll>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// No vote: the rotation goes on as it does without one.
    Scheduled,
    /// The players' choice, a slot of the rotation or one past it for a one-off battle again.
    Selected(usize),
}

impl Voting {
    /// The vote after the battle `local` ended at `now`. None with voting off, or where the
    /// operator already chose what comes next.
    pub fn new(local: &LocalDedicatedServer, config: &ServerConfig, rotation: &Rotation, now: Instant) -> Option<Self> {
        if config.map_vote == MapVote::Off || rotation.queued.is_some() || rotation.pending() {
            return None;
        }
        // A Battlefront II battle shows its result first, the short one.
        let shown = if local.family == bfe_family::GameFamily::Swbf2 { SWBF2_RESULT_MS } else { 0 };
        let waited = {
            let mut udp = local.udp.lock().ok()?;
            udp.voting = true;
            udp.played()
        };
        Some(Self {
            udp: Arc::clone(&local.udp),
            round: match_token(&local.query).to_owned(),
            config: config.clone(),
            current: rotation.now.clone(),
            waited: waited.into(),
            opens: now + Duration::from_millis(shown.into()),
            election: None,
        })
    }

    fn playable(&self, entry: &Entry) -> bool {
        let config = &self.config;
        let Some(battle) = config.rotation.get(entry.index).or(self.current.once.as_ref()) else { return false };
        let mods = config.mods_path();
        let Ok(checked) = check_content_with(&config.data, &mods, std::slice::from_ref(battle), &config.ai, config.gate) else {
            return false;
        };
        let query = with_slot_settings(&with_friendly_fire(&checked.first_query, config.friendly_fire), config, entry.index);
        // An omitted era may now resolve to a different mission. Never
        // substitute that silently for the card everyone chose.
        query == entry.card.battle
            && (checked.fingerprint.is_some() || battle_digest(&checked.root, checked.family, &query).is_ok())
    }

    /// None keeps the old world on screen. `hurry` is the operator's skip: the votes given so
    /// far decide at once.
    pub fn advance(&mut self, now: Instant, hurry: bool) -> Option<Decision> {
        if self.election.is_none() {
            let config = &self.config;
            let mods = config.mods_path();
            let Some(deck) = Deck::new(config, &self.current, |entry| {
                entry_has_content_with(&config.data, &mods, entry, &config.ai)
            }) else {
                return Some(Decision::Scheduled);
            };
            self.election = Some((deck, None));
        }
        let udp = Arc::clone(&self.udp);
        if !has_voters(&*udp.lock().ok()?) {
            return Some(Decision::Scheduled);
        }
        let (deck, poll) = self.election.as_mut()?;
        if poll.is_none() && !hurry {
            if now < self.opens {
                return None;
            }
            let offer = deck.deal();
            let clock = udp.lock().ok()?.now_ms();
            *poll = Some(Poll::start(&self.round, deck.set, offer, clock, self.waited.clone()));
        }
        let choice = match poll {
            // Skipped before anyone could vote.
            None => Choice::Abstain,
            Some(poll) => {
                if hurry {
                    poll.close();
                }
                let votes = poll.sync(&mut *udp.lock().ok()?)?;
                match deck.decide(poll.offer(), votes, random_below) {
                    Choice::Other if hurry => Choice::Abstain,
                    Choice::Other => {
                        let offer = deck.deal();
                        let mut udp = udp.lock().ok()?;
                        *poll = Poll::start(&self.round, deck.set, offer, udp.now_ms(), self.waited.clone());
                        poll.sync(&mut udp);
                        return None;
                    }
                    choice => choice,
                }
            }
        };
        let (deck, _) = self.election.as_ref()?;
        let Some(entry) = deck.resolve(choice, |entry| self.playable(entry)) else {
            return Some(Decision::Scheduled);
        };
        Some(Decision::Selected(entry.index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        let mut deck = Deck::new(&config, &Default::default(), |_| true).unwrap();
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
        let ready = rotation.take_ready(now + Duration::from_secs(3)).unwrap();
        assert_eq!(ready.config.active_scenario().unwrap().id, 2);
        // A worker restart drops only the pending change. The running slot
        // and full schedule are kept by the service.
        rotation.abandon();
        assert_eq!(rotation.now.index, 2);
        assert_eq!(rotation.now.scenario(&config).unwrap().id, 2);
        assert!(!bfe_server::world_worker::parse_admit_options(&ready.query, "").heroes);
        assert!(rotation.take_ready(now + Duration::from_secs(4)).is_none());
        assert!(rotation
            .schedule(&config, true, now)
            .unwrap()
            .query
            .contains("&limit=5"));
        assert_eq!(config.to_json_value(), saved);
    }

    #[test]
    fn vote_respects_a_queued_battle_and_replays_the_temporary_slot() {
        let config = mixed();
        let mut rotation = Rotation::default();
        let now = Instant::now();
        let temporary = "swbf1/field:rep:conquest";
        rotation.queue(temporary.into());
        assert!(rotation.queued.is_some(), "the operator chose: no vote opens");
        let at = rotation.schedule(&config, true, now).unwrap().at;
        assert_eq!(rotation.take_ready(at).unwrap().config.rotation[0], temporary);
        assert!(rotation.queued.is_none());
        let mut deck = Deck::new(&config, &rotation.now, |_| true).unwrap();
        let offer = deck.deal();
        assert!(offer.valid());
        assert_eq!(offer.cards[0].id, 1);
        let replay = deck.resolve(Choice::Again, |_| true).unwrap();
        let next = rotation.selected(&config, replay.index, at).unwrap();
        assert_eq!(next.config.rotation[0], temporary);
        assert!(next.config.active_scenario().is_none());
        let at = next.at;
        rotation.take_ready(at).unwrap();
        assert_eq!(rotation.schedule(&config, true, at).unwrap().config.active_scenario().unwrap().id, 1);
    }

    #[test]
    fn vote_distinguishes_the_same_battle_with_different_gameplay_rules() {
        let mut config = ServerConfig::from_json_value(&json!({
            "rotation": ["swbf1/grove:all:conquest", "swbf2/yard:cw:con", "swbf2/yard:cw:con"],
            "rotationScenarios": {
                "swbf2/yard:cw:con": [{"id":1,"gameplayRules":{"padAimAssist":false}},{"id":2}]
            }, "mapVote":"maps", "padAimAssist":true
        })).unwrap();
        config.gate = bfe_test_gate::OPEN;
        let mut deck = Deck::new(&config, &Default::default(), |_| true).unwrap();
        let offer = deck.deal();
        assert_eq!(offer.cards.len(), 2);
        for (index, card) in offer.cards.iter().enumerate() {
            assert_eq!(card.battle.contains("&padAimAssist=1"), index == 1);
            let mut rotation = Rotation::default();
            let next = rotation.selected(&config, index + 1, Instant::now()).unwrap();
            assert!(next.query.starts_with(&format!("{}&match=", card.battle)));
        }
    }

    #[test]
    fn vote_skips_missing_and_short_rotations_and_limits_refreshes() {
        let mut config = mixed();
        config.map_vote = MapVote::Off;
        assert!(Deck::new(&config, &Default::default(), |_| true).is_none());
        assert!(config.to_json_value().get("mapVote").is_none());
        assert!(ServerConfig::from_json_value(&json!({"mapVote":"typo"})).is_err());
        config.map_vote = MapVote::Maps;
        assert!(Deck::new(&config, &Default::default(), |s| !s.ends_with(":con")).is_none());
        let mut long = ServerConfig {
            map_vote: MapVote::Both,
            ..Default::default()
        };
        long.rotation = (0..26).map(|i| format!("swbf1/field{i}:rep:conquest")).collect();
        let mut deck = Deck::new(&long, &Default::default(), |entry| !entry.contains("field2:")).unwrap();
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
        let mut deck = Deck::new(&long, &Default::default(), |_| true).unwrap();
        let first = deck.deal();
        let last = deck.deal();
        assert_eq!((first.refreshes, last.refreshes), (1, 0));
        assert!(!first.cards.contains(&last.cards[0]));
        let mut votes = [0; SLOTS];
        votes[..2].fill(1);
        assert_eq!(deck.decide(&last, votes, |_| 0), Choice::Entry(first.cards[0].id));
    }
}
