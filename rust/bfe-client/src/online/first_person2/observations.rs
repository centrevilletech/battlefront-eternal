use super::{
    Quaternion, ThrowStyle, Vector3, WeaponGpu, MAX_BONES, SLOT_CHARGE, SLOT_HANDS_DOWN, SLOT_RELOAD,
    SLOT_REPAIR, SLOT_SHOOT, SLOT_SHOOT2,
};
use bfe_sim::gen::Weapon;
use bfe_sim::movement::soldier::swbf2::Roll;
use std::collections::VecDeque;

impl WeaponGpu {
    pub(super) fn holds_grenade_low(&self) -> bool {
        self.thrown == Some(ThrowStyle::QuickGrenade) && !self.no_fire_anim
    }

    pub(super) fn checkpoint_phase(&self, w: &Weapon) -> Option<(usize, f64)> {
        let (slot, elapsed) = if self.thrown.is_some() && w.charging {
            if self.holds_grenade_low() { return None; }
            (SLOT_CHARGE, w.held)
        } else if let Some(style) = self.thrown.filter(|_| w.throw_time >= 0.) {
            let slot = if self.no_fire_anim {
                SLOT_HANDS_DOWN
            } else if style == ThrowStyle::QuickGrenade {
                return None;
            } else if style.high(w.charge) {
                SLOT_SHOOT2
            } else {
                SLOT_SHOOT
            };
            (slot, w.throw_time)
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
    pub roll_start: Option<f64>,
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
            .is_some_and(|p| p.direction == roll.direction && roll.elapsed + 0.15 >= p.elapsed)
    }

    pub fn next_roll_start(&self, tick: f64, roll: Option<Roll>) -> Option<f64> {
        let roll = roll?;
        if let Some(start) = self.0.back().and_then(|p| p.roll_start).filter(|_| self.same_roll(roll)) {
            return Some(start);
        }
        Some(tick - roll.elapsed * 60.)
    }

    pub fn set_last_flash(&mut self, flash: Option<(usize, f64)>) {
        if let Some(last) = self.0.back_mut() {
            last.flash = flash;
        }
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
