//! One account of the rounds a piloted recon droid fired ahead of the world.
//! Each round the world sends back answers at most one of them. The bolt, the
//! sound and the flash all read that one answer, so they cannot disagree about
//! which round was already shown, however late the world fired it.
use crate::online::receiver::Receiver;
use bfe_presentation::network_layout::{net_kind as kind, net_record as row};
use bfe_sim::wire::cosmetics::{decode_bolt_into, Compact};

const ROUNDS: usize = 64;
/// How long (ticks) after its trigger press the world may still fire a round.
const LATEST: f64 = 120.;
/// How long (ticks) a round stays drawn after a correction has covered its
/// trigger press and no launch has come: the launch can travel separately.
const GRACE: f64 = 10.;

/// The wire identity of a round: its record's id and generation.
pub(crate) type RoundKey = (u32, u32);

#[derive(Clone, Copy)]
struct Round {
    serial: u32,
    life: f64,
    remote: Option<(u16, u32, usize)>,
    definition: usize,
    channel: u32,
    tick: f64,
    sequence: f64,
    latest_execution: f64,
    /// The world's tick and the newest one heard when it had taken the press.
    taken: Option<(f64, f64)>,
    answer: Option<RoundKey>,
    refused: bool,
}

/// What the display needs to know of one round.
#[derive(Clone, Copy)]
pub(crate) struct Answer {
    pub serial: u32,
    pub round: Option<RoundKey>,
    pub refused: bool,
}

pub(crate) struct ReconShots {
    battle: [f64; 2],
    serial: u32,
    rounds: Vec<Round>,
    bolt: Compact,
}
impl Default for ReconShots {
    fn default() -> Self {
        let mut bolt = Compact::default();
        bolt.offset.reserve(3);
        Self { battle: [f64::NAN; 2], serial: 0, rounds: Vec::with_capacity(ROUNDS), bolt }
    }
}
impl ReconShots {
    // Replay can fire before the first frame of the new battle.
    fn enter_battle(&mut self, r: &Receiver) {
        let battle = [r.epoch, r.own.id];
        if self.battle != battle {
            self.rounds.clear();
            self.battle = battle;
        }
    }

    /// Note a round shown at `tick`, fired after the command `sequence`.
    pub(in crate::online) fn fired(&mut self, r: &Receiver, definition: usize, channel: u32, tick: f64, sequence: f64) -> u32 {
        self.enter_battle(r);
        if self.rounds.len() == ROUNDS {
            self.rounds.remove(0);
        }
        self.serial = self.serial.wrapping_add(1).max(1);
        self.rounds.push(Round {
            serial: self.serial, life: r.own.generation, remote: r.own.remote, definition, channel, tick, sequence,
            latest_execution: tick + LATEST, taken: None, answer: None, refused: false,
        });
        self.serial
    }

    /// Take in the frame's publications and correction, after its replay.
    /// This runs whatever the player controls: the world's answer often comes
    /// after he has left the droid or lost it.
    pub(in crate::online) fn frame(&mut self, r: &Receiver) {
        self.enter_battle(r);
        self.rounds.retain(|round| round.tick + 2. * LATEST >= r.latest);
        if self.rounds.is_empty() {
            return;
        }
        for round in &mut self.rounds {
            let gone = !r.own.alive || r.own.generation != round.life || r.own.remote != round.remote;
            // A later launch by a replacement droid is a different press,
            // even when it uses the same gun and the pilot is still alive.
            if gone && r.own.tick > 0. {
                round.latest_execution = round.latest_execution.min(r.own.tick);
            }
            if round.taken.is_none() && (gone || r.corrected_sequence >= round.sequence) {
                round.taken = Some((r.own.tick, r.latest));
            }
        }
        for field in r.publications.iter() {
            // An impact can overtake its own launch: either one answers.
            if field.row[row::KIND] != kind::COMBAT as f64 || !matches!(field.row[row::SCHEMA], 1. | 2.) {
                continue;
            }
            let bytes = &field.bytes[..field.length];
            let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            if word(8).map(f64::from) != Some(r.own.id)
                || !self.rounds.iter().any(|round| round.answer.is_none() && word(4) == Some(round.definition as u32)) {
                continue;
            }
            let key = (field.row[row::ID] as u32, field.row[row::GENERATION] as u32);
            if self.answers(key) || decode_bolt_into(field.row[row::SCHEMA], field.row[row::TICK], bytes, &mut self.bolt).is_err() {
                continue;
            }
            let bolt = &self.bolt;
            // The world fires in the order the presses came, never before
            // them. One it must have refused gives way to the next.
            let answered = self.rounds.iter_mut()
                .filter(|round| round.answer.is_none() && round.life == bolt.owner_generation
                    && round.definition as f64 == bolt.definition && f64::from(round.channel) == bolt.channel
                    && (round.tick - 8. ..=round.latest_execution).contains(&bolt.execution_tick))
                .min_by_key(|round| {
                    let passed = round.refused || round.taken.is_some_and(|(tick, _)| tick < bolt.execution_tick);
                    (passed, round.serial)
                });
            if let Some(round) = answered {
                round.answer = Some(key);
            }
        }
        for round in &mut self.rounds {
            round.refused = round.answer.is_none()
                && round.taken.is_some_and(|(_, heard)| r.latest >= heard.max(round.tick) + GRACE);
        }
    }

    /// Whether the world's round `key` was already shown at the trigger.
    pub(crate) fn answers(&self, key: RoundKey) -> bool {
        self.rounds.iter().any(|round| round.answer == Some(key))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Answer> + '_ {
        self.rounds.iter().map(|round| Answer { serial: round.serial, round: round.answer, refused: round.refused })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A launch record of `owner`'s round, as the world publishes it.
    pub(crate) fn launch(id: u32, definition: u32, owner: [u32; 2], executed: u32) -> ([f64; row::STRIDE], [u8; 130]) {
        let mut record = [0.; row::STRIDE];
        record[row::KIND] = kind::COMBAT as f64;
        record[row::SCHEMA] = 1.;
        record[row::ID] = f64::from(id);
        record[row::TICK] = f64::from(executed);
        let mut bytes = [0u8; 130];
        bytes[..4].copy_from_slice(&(executed + 60).to_le_bytes());
        bytes[4..8].copy_from_slice(&definition.to_le_bytes());
        bytes[8..12].copy_from_slice(&owner[0].to_le_bytes());
        bytes[12..16].copy_from_slice(&owner[1].to_le_bytes());
        bytes[20..28].copy_from_slice(&f64::from(executed).to_le_bytes());
        bytes[117..125].copy_from_slice(&1f64.to_le_bytes());
        bytes[125..129].copy_from_slice(&executed.to_le_bytes());
        (record, bytes)
    }

    fn receiver() -> Receiver {
        let mut r = Receiver::new(serde_json::Value::Null);
        (r.own.id, r.own.generation, r.own.alive) = (7., 2., true);
        r
    }

    #[test]
    fn losing_the_droid_retires_a_press_even_without_an_ack() {
        let mut r = receiver();
        let mut shots = ReconShots::default();
        r.own.remote = Some((4, 3, 1));
        r.latest = 100.;
        shots.fired(&r, 5, 0, 101., 40.);
        shots.frame(&r);
        // The pilot lives, but the droid is gone before command 40 arrives.
        r.own.remote = None;
        r.latest = 105.;
        r.own.tick = 105.;
        shots.frame(&r);
        r.latest += GRACE;
        shots.frame(&r);
        assert!(shots.iter().next().unwrap().refused);
        // A subsequent unpredicted shot cannot answer the old press.
        let (row, bytes) = launch(2, 5, [7, 2], 111);
        r.publications.push(&row, &bytes);
        shots.frame(&r);
        assert!(!shots.answers((2, 0)));
        // Its answer can still catch up after the pilot is back on foot.
        let (row, bytes) = launch(1, 5, [7, 2], 103);
        for _ in 0..2 {
            r.publications.push(&row, &bytes);
            shots.frame(&r);
            r.publications.clear();
            assert!(shots.answers((1, 0)) && !shots.iter().next().unwrap().refused);
        }
    }

    #[test]
    fn repeated_snapshots_and_long_battles_keep_bounded_round_history() {
        let mut r = receiver();
        let mut shots = ReconShots::default();
        let capacities = (shots.rounds.capacity(), shots.bolt.offset.capacity());
        for i in 1..=5000 {
            r.latest = f64::from(i * 12);
            r.own.tick = r.latest;
            let (row, bytes) = launch(i, 5, [7, 2], i * 12);
            r.publications.push(&row, &bytes);
            shots.fired(&r, 5, 0, r.latest, f64::from(i));
            shots.frame(&r);
            shots.frame(&r);
            assert!(shots.answers((i, 0)));
            r.publications.clear();
        }
        assert_eq!((shots.rounds.capacity(), shots.bolt.offset.capacity()), capacities);
        assert!(!shots.answers((1, 0)));
        r.epoch += 1.;
        r.latest = 1.;
        let first = shots.fired(&r, 5, 0, 1., 1.);
        shots.frame(&r);
        assert_eq!(shots.iter().map(|a| a.serial).collect::<Vec<_>>(), [first]);
    }

    #[test]
    fn an_impact_before_its_launch_settles_only_one_press() {
        let mut r = receiver();
        let mut shots = ReconShots::default();
        shots.fired(&r, 5, 0, 100., 1.);
        shots.fired(&r, 5, 0, 112., 2.);
        let (mut record, bytes) = launch(1, 5, [7, 2], 109);
        let mut impact = bytes[..82].to_vec();
        impact[77..].copy_from_slice(&bytes[125..]);
        record[row::SCHEMA] = 2.;
        r.publications.push(&record, &impact);
        shots.frame(&r);
        assert!(shots.answers((1, 0)));
        record[row::SCHEMA] = 1.;
        r.publications.push(&record, &bytes);
        shots.frame(&r);
        assert_eq!(shots.iter().map(|a| a.round).collect::<Vec<_>>(), [Some((1, 0)), None]);
    }

    #[test]
    fn a_late_burst_answers_each_shown_round_once() {
        // The world runs nine ticks behind the trigger, so its first round
        // falls nearer to the second one shown. Every answer comes twice.
        let mut r = receiver();
        let mut shots = ReconShots::default();
        let shown: Vec<u32> = [200., 212., 224.].map(|tick| shots.fired(&r, 5, 0, tick, tick)).to_vec();
        r.latest = 235.;
        for (id, tick) in [(1, 209), (2, 221), (1, 209), (3, 233), (2, 221)] {
            let (row, bytes) = launch(id, 5, [7, 2], tick);
            r.publications.push(&row, &bytes);
            shots.frame(&r);
        }
        let answers: Vec<_> = shots.iter().map(|a| (a.serial, a.round)).collect();
        assert_eq!(answers, [(shown[0], Some((1, 0))), (shown[1], Some((2, 0))), (shown[2], Some((3, 0)))]);
        // Another player's round, another gun's and a fourth were never shown.
        for (id, definition, owner) in [(4, 5, [8, 2]), (5, 6, [7, 2]), (6, 5, [7, 3]), (7, 5, [7, 2])] {
            let (row, bytes) = launch(id, definition, owner, 234);
            r.publications.push(&row, &bytes);
            shots.frame(&r);
            assert!(!shots.answers((id, 0)));
        }
    }

    #[test]
    fn a_refused_round_is_retired_and_a_late_answer_brings_it_back() {
        let mut r = receiver();
        let mut shots = ReconShots::default();
        shots.fired(&r, 5, 0, 100., 40.);
        let refused = |shots: &ReconShots| shots.iter().next().unwrap().refused;
        for latest in [100., 130.] {
            r.latest = latest;
            shots.frame(&r);
            assert!(!refused(&shots), "the world has not taken the press yet");
        }
        r.corrected_sequence = 40.;
        for (latest, gone) in [(131., false), (140., false), (141., true)] {
            r.latest = latest;
            shots.frame(&r);
            assert_eq!(refused(&shots), gone, "tick {latest}");
        }
        let (row, bytes) = launch(1, 5, [7, 2], 128);
        r.publications.push(&row, &bytes);
        shots.frame(&r);
        assert!(!refused(&shots) && shots.answers((1, 0)));
        // A dead pilot takes no more commands: his unanswered round goes too.
        shots.fired(&r, 5, 0, 142., 90.);
        r.own.alive = false;
        shots.frame(&r);
        r.latest = 153.;
        shots.frame(&r);
        assert!(shots.iter().nth(1).unwrap().refused);
    }

    #[test]
    fn a_refused_press_leaves_the_next_round_its_own_answer() {
        let mut r = receiver();
        let mut shots = ReconShots::default();
        shots.fired(&r, 5, 0, 100., 1.);
        shots.fired(&r, 5, 0, 113., 2.);
        (r.latest, r.own.tick, r.corrected_sequence) = (105., 105., 1.);
        shots.frame(&r);
        let (row, bytes) = launch(1, 5, [7, 2], 114);
        r.publications.push(&row, &bytes);
        (r.latest, r.own.tick, r.corrected_sequence) = (117., 117., 2.);
        shots.frame(&r);
        let answers: Vec<_> = shots.iter().map(|a| (a.round, a.refused)).collect();
        assert_eq!(answers, [(None, true), (Some((1, 0)), false)]);
    }
}
