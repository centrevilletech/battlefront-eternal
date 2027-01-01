//! When an empty vehicle breaks down, in both games: never while somebody's or manned, not while it stands in the
//! ground of the post it was made for, else a number of seconds after it was left. A pad's own expiry times have no
//! part in it; its decay time says how long the breaking down takes.

/// Counted seconds a vehicle stands in its post's ground once the post makes another vehicle, or none.
pub(crate) const UNWANTED: f64 = 10.0;
/// Counted seconds it stands anywhere else.
pub(crate) const AWAY: f64 = 20.0;
/// How near a person who could board holds the count: this much between his sphere and the vehicle's.
pub(crate) const REACH: f64 = 10.0;
/// Seconds a vehicle takes to break down where its pad names none.
const DECAY_TIME: f64 = 10.0;

/// How an empty or manned vehicle stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Standing {
    /// Manned, or somebody's, or of a pad without a post: its count starts afresh.
    Kept,
    /// In the ground of its pad's post, which still makes this vehicle: its count rests.
    Home,
    /// Left: it breaks down past this many counted seconds.
    Left(f64),
}

/// A vehicle's count of the seconds it was left, taken once a second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Clock {
    pub idle: f64,
    pub sample: f64,
}

impl Clock {
    /// One step. `near`, asked once a second of a vehicle left: whether a person who could board stands near, whom
    /// the count waits for. True when the vehicle takes this second's share of its breaking down.
    pub(crate) fn step(&mut self, standing: Standing, dt: f64, near: impl FnOnce() -> bool) -> bool {
        let limit = match standing {
            Standing::Kept => {
                self.idle = 0.0;
                return false;
            }
            Standing::Home => return false,
            Standing::Left(limit) => limit,
        };
        self.sample -= dt;
        if self.sample >= 0.0 {
            return false;
        }
        self.sample += 1.0;
        if near() {
            return false;
        }
        self.idle += 1.0;
        self.idle > limit
    }
}

/// A second's share of a vehicle's health while it breaks down.
pub(crate) fn share(max_health: f64, decay_time: Option<f64>) -> f64 {
    max_health / decay_time.filter(|time| *time > 0.0).unwrap_or(DECAY_TIME)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first second (of `seconds`) in which the vehicle takes damage.
    fn breaks(clock: &mut Clock, seconds: u32, mut standing: impl FnMut(u32) -> Standing, mut near: impl FnMut(u32) -> bool) -> Option<u32> {
        (0..seconds * 64).find(|tick| clock.step(standing(tick / 64), 1.0 / 64.0, || near(tick / 64))).map(|tick| tick / 64)
    }

    #[test]
    fn a_vehicle_left_breaks_down_after_its_seconds_and_one_at_home_never() {
        for (standing, at) in [(Standing::Left(AWAY), Some(20)), (Standing::Left(UNWANTED), Some(10)), (Standing::Home, None), (Standing::Kept, None)] {
            assert_eq!(breaks(&mut Clock::default(), 120, |_| standing, |_| false), at, "{standing:?}");
        }
    }

    #[test]
    fn its_count_rests_at_home_and_near_a_boarder_and_starts_afresh_when_manned() {
        let left = Standing::Left(AWAY);
        let during = |other: Standing| move |s: u32| if (15..45).contains(&s) { other } else { left };
        assert_eq!(breaks(&mut Clock::default(), 120, during(Standing::Home), |_| false), Some(50));
        assert_eq!(breaks(&mut Clock::default(), 120, during(Standing::Kept), |_| false), Some(65));
        assert_eq!(breaks(&mut Clock::default(), 120, |_| left, |s| (15..45).contains(&s)), Some(50));
        assert_eq!(breaks(&mut Clock::default(), 120, |_| left, |_| true), None);
    }

    #[test]
    fn it_breaks_down_over_its_pads_time_or_ten_seconds() {
        assert_eq!([Some(4.0), None, Some(0.0)].map(|time| share(1000.0, time)), [250.0, 100.0, 100.0]);
    }
}
