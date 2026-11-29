use super::{
    Quaternion, Value, Vector3, WeaponGpu, MAX_BONES, SLOT_CHARGE, SLOT_RELOAD, SLOT_REPAIR,
    SLOT_SHOOT2,
};
use bfe_sim::gen::Weapon;
use bfe_sim::movement::soldier::swbf2::Roll;
use std::collections::VecDeque;

pub(super) fn release_delays(def: &Value) -> Result<Vec<f64>, String> {
    fn delay(row: &Value, fallback: f64) -> Result<f64, String> {
        let Some(value) = row.get("InitialSalvoDelay") else {
            return Ok(fallback);
        };
        value
            .as_f64()
            .or_else(|| value.as_str()?.parse().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.max(0.))
            .ok_or_else(|| "first-person: invalid throw release delay".into())
    }
    let base = delay(def, 0.)?;
    let mut result = vec![base];
    if let Some(charges) = def["charges"].as_array() {
        if charges.len() > u8::MAX as usize {
            return Err("first-person: too many throw charge levels".into());
        }
        for level in charges {
            result.push(delay(level, base)?);
        }
    }
    Ok(result)
}

impl WeaponGpu {
    pub(super) fn checkpoint_phase(&self, w: &Weapon) -> Option<(usize, f64)> {
        let (slot, elapsed) = if self.thrown && !self.charged && (w.charging || w.throw_time >= 0.) {
            // A throw that cannot be held plays no clip: the hand rests on the idle.
            return None;
        } else if self.thrown && w.charging {
            (SLOT_CHARGE, w.held)
        } else if self.thrown && w.throw_time >= 0. {
            if w.released {
                let delay = self.release_delays.get(w.level as usize)?;
                (SLOT_SHOOT2, w.throw_time - delay)
            } else {
                (SLOT_CHARGE, w.throw_time)
            }
        } else if self.repair && w.firing {
            (SLOT_REPAIR, w.timer)
        } else if w.reload_left > 0. {
            (SLOT_RELOAD, w.limit - w.reload_left)
        } else {
            return None;
        };
        elapsed.is_finite().then_some((slot, elapsed.max(0.)))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pose {
    pub tick: f64,
    pub feet: [f64; 3],
    pub weapon: usize,
    pub visible: bool,
    pub pos: [Vector3; MAX_BONES],
    pub rot: [Quaternion; MAX_BONES],
    pub lag: Quaternion,
    pub roll: Option<Roll>,
    pub flash: Option<(usize, f64)>,
}

pub(super) struct Poses(VecDeque<Pose>);

impl Poses {
    const COUNT: usize = 32;

    pub fn new() -> Self {
        Self(VecDeque::with_capacity(Self::COUNT))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn last_tick(&self) -> Option<f64> {
        self.0.back().map(|p| p.tick)
    }

    pub fn same_roll(&self, roll: Roll) -> bool {
        self.0
            .back()
            .and_then(|p| p.roll)
            .is_some_and(|p| p.direction == roll.direction && p.elapsed <= roll.elapsed)
    }

    pub fn discontinuity(&self, tick: f64, feet: [f64; 3]) -> bool {
        self.0.back().is_none_or(|p| {
            tick < p.tick
                || tick - p.tick > Self::COUNT as f64
                || feet
                    .into_iter()
                    .zip(p.feet)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f64>()
                    > 64.
        })
    }

    pub fn push(&mut self, pose: Pose) {
        if self.0.len() == Self::COUNT {
            self.0.pop_front();
        }
        self.0.push_back(pose);
    }

    pub fn bracket(&self, shown: f64) -> Option<(&Pose, &Pose, f64, f64)> {
        let mut left = self.0.front()?;
        let last = self.0.back()?;
        let shown = if shown.is_finite() {
            shown.clamp(left.tick, last.tick)
        } else {
            last.tick
        };
        for right in self.0.iter().skip(1) {
            if shown <= right.tick {
                return Some((left, right, (shown - left.tick) / (right.tick - left.tick), shown));
            }
            left = right;
        }
        Some((left, left, 0., shown))
    }
}
