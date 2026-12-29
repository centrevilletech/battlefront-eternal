//! Seat weapons can fire locally before the corresponding server shot arrives.
//! Sound and rumble each track only the cues they actually played. A different
//! barrel channel, seat, or life must still get its own feedback.

use super::publications::Field;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};

type Seat = (u32, u32, usize);

/// A replicated round from a seat's or a fixed gun's weapon.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MountedShot<'a> {
    kind: &'a str,
    #[serde(default)]
    pub owner_id: u32,
    #[serde(default)]
    pub owner_generation: u32,
    #[serde(default)]
    pub mount_id: u32,
    #[serde(default)]
    pub mount_generation: u32,
    #[serde(default)]
    pub seat: usize,
    #[serde(default)]
    pub channel: usize,
    #[serde(default)]
    pub weapon_id: usize,
    #[serde(default)]
    pub position: Option<[f64; 3]>,
    #[serde(default)]
    repair: bool,
}
impl<'a> MountedShot<'a> {
    pub fn read(field: &'a Field) -> Option<Self> {
        if field.row[r::KIND] != k::COMBAT as f64 || field.row[r::SCHEMA] != 8. {
            return None;
        }
        let shot = serde_json::from_slice::<Self>(&field.bytes[..field.length]).ok()?;
        (shot.kind == "shot" && shot.mount_id != 0 && !shot.repair).then_some(shot)
    }
}

#[derive(Clone, Copy)]
struct Cue {
    life: u32,
    seat: Seat,
    weapon: usize,
    channel: usize,
    tick: f64,
}

#[derive(Default)]
pub(crate) struct MountedFeedback {
    recent: [Option<Cue>; 32],
    next: usize,
}

impl MountedFeedback {
    pub(crate) fn remember(&mut self, life: u32, seat: Seat, weapon: usize, channel: usize, tick: f64) {
        self.recent[self.next] = Some(Cue { life, seat, weapon, channel, tick });
        self.next = (self.next + 1) % self.recent.len();
    }

    /// Match the closest unclaimed shot. The authority may move a press a few
    /// ticks while catching up. Wall-clock arrival time includes network delay.
    pub(crate) fn claim(&mut self, life: u32, seat: Seat, weapon: usize, channel: usize, tick: f64) -> bool {
        let nearest = self.recent.iter_mut().filter_map(|slot| {
            let cue = (*slot)?;
            let distance = (cue.tick - tick).abs();
            (cue.life == life && cue.seat == seat && cue.weapon == weapon && cue.channel == channel && distance <= 8.)
                .then_some((slot, distance))
        }).min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((slot, _)) = nearest {
            *slot = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_seat_cue_only_claims_its_own_returning_shot_once() {
        let mut cues = MountedFeedback::default();
        let seat = (3, 2, 1);
        cues.remember(5, seat, 11, 1, 100.);
        assert!(!cues.claim(5, seat, 11, 0, 100.));
        assert!(!cues.claim(5, seat, 12, 1, 100.));
        assert!(!cues.claim(6, seat, 11, 1, 100.));
        assert!(!cues.claim(5, (3, 2, 0), 11, 1, 100.));
        assert!(!cues.claim(5, (3, 3, 1), 11, 1, 100.));
        assert!(!cues.claim(5, seat, 11, 1, 125.));
        assert!(cues.claim(5, seat, 11, 1, 102.));
        assert!(!cues.claim(5, seat, 11, 1, 102.));
    }

    #[test]
    fn a_burst_can_arrive_out_of_order_without_losing_an_earlier_cue() {
        let mut cues = MountedFeedback::default();
        let seat = (3, 2, 1);
        for tick in [100., 105., 110.] {
            cues.remember(5, seat, 11, 0, tick);
        }
        for tick in [106., 109., 96.] {
            assert!(cues.claim(5, seat, 11, 0, tick));
        }
        assert!(!cues.claim(5, seat, 11, 0, 114.));
    }
}
