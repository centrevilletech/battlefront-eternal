//! When the player entered the ground hull he holds a seat of, and when he took that seat: the
//! seating chart shows from taking a seat, the seat-change hint from entering the hull.

/// The battle ticks the player entered his hull and took his seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Seated {
    pub boarded_at: u32,
    pub seated_at: u32,
}

/// The hull life and seat the player held at the last observed tick, with their ticks.
#[derive(Default)]
pub(super) struct SeatMemory {
    held: Option<((u32, u32), usize, Seated)>,
}

impl SeatMemory {
    /// Remember `now` (the hull's id and life, and the seat) at battle tick `tick`: another
    /// seat of the same hull keeps the boarding tick; another hull starts both.
    pub(super) fn observe(&mut self, now: Option<((u32, u32), usize)>, tick: u32) -> Seated {
        let Some((hull, seat)) = now else {
            self.held = None;
            return Seated::default();
        };
        let seated = match self.held {
            Some((held, at, seated)) if held == hull && at == seat => seated,
            Some((held, _, seated)) if held == hull => Seated { seated_at: tick, ..seated },
            _ => Seated { boarded_at: tick, seated_at: tick },
        };
        self.held = Some((hull, seat, seated));
        seated
    }

    /// The ticks last remembered (input between two frames reads them without a new tick).
    pub(super) fn last(&self) -> Seated {
        self.held.map_or(Seated::default(), |(_, _, seated)| seated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_seat_of_the_same_hull_keeps_the_boarding_and_another_hull_starts_again() {
        let mut memory = SeatMemory::default();
        let tank = (4, 1);
        assert_eq!(memory.observe(Some((tank, 0)), 100), Seated { boarded_at: 100, seated_at: 100 });
        assert_eq!(memory.observe(Some((tank, 0)), 160), Seated { boarded_at: 100, seated_at: 100 });
        assert_eq!(memory.observe(Some((tank, 1)), 220), Seated { boarded_at: 100, seated_at: 220 });
        assert_eq!(memory.last(), Seated { boarded_at: 100, seated_at: 220 });
        // The same hull id in a new life is another hull.
        assert_eq!(memory.observe(Some(((4, 2), 1)), 300), Seated { boarded_at: 300, seated_at: 300 });
        assert_eq!(memory.observe(None, 360), Seated::default());
        assert_eq!(memory.observe(Some((tank, 1)), 420), Seated { boarded_at: 420, seated_at: 420 });
    }
}
