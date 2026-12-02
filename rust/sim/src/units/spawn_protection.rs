//! The host's spawn protection, the 2004 game's SPAWN INVINCIBILITY: for a
//! number of whole seconds after a player's soldier enters a network battle,
//! nothing hurts it. The 2004 host sets 0 to 10 seconds, and starts with 0
//! (none); a bot never has it. The rule is the server's: the time a soldier
//! entered counts in whole world ticks (the world's tick, which runs on after a
//! battle ends; never a sum of float seconds), so every authority agrees on it.
//!
//! Every body's last entry is noted (a network player's body learns that it is
//! a player's only after it entered), and whether it is a player's is asked at
//! the hit. A body's last entry is always its current life: a dead body takes
//! no damage, and the next life enters again.

/// The most seconds a host can give, as the 2004 options screen allows.
pub const MAX_SECONDS: u8 = 10;
/// World ticks in a second.
const TICKS_PER_SECOND: u32 = 60;

/// The rule and when each body last entered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpawnProtection {
    seconds: u8,
    /// Each unit slot's last entry: the world tick it entered on.
    entered: Vec<Option<u32>>,
}

impl SpawnProtection {
    /// The host's seconds (above the most, the most). 0 turns it off and forgets every entry.
    pub fn set(&mut self, seconds: u8) {
        self.seconds = seconds.min(MAX_SECONDS);
        self.entered.clear();
    }

    pub fn seconds(&self) -> u8 {
        self.seconds
    }

    /// A body entered the battle on world tick `tick`. With the rule off nothing is kept.
    pub fn spawned(&mut self, slot: u32, tick: u32) {
        if self.seconds == 0 {
            return;
        }
        let slot = slot as usize;
        if slot >= self.entered.len() {
            self.entered.resize(slot + 1, None);
        }
        self.entered[slot] = Some(tick);
    }

    /// A slot's recorded entry: the world tick its body entered on, or none.
    pub fn entry(&self, slot: u32) -> Option<u32> {
        self.entered.get(slot as usize).copied().flatten()
    }

    /// Gives a slot exactly the entry another body had (a body that replaces his soldier in place, or his hero
    /// after a take): his protection runs on from that tick, or he has none; never a new window.
    pub fn carry(&mut self, slot: u32, entry: Option<u32>) {
        match entry {
            Some(tick) => self.spawned(slot, tick),
            None => self.clear(slot),
        }
    }

    /// Clears a slot's recorded entry (e.g. an awarded hero take gets no protection window).
    pub fn clear(&mut self, slot: u32) {
        if let Some(entry) = self.entered.get_mut(slot as usize) {
            *entry = None;
        }
    }

    /// Whether a hit on world tick `tick` finds this body protected: a player's, fewer than the
    /// host's seconds of ticks after it entered (5 covers the 300 ticks from its entry on).
    pub fn covers(&self, slot: u32, human: bool, tick: u32) -> bool {
        self.seconds > 0
            && human
            && self.entered.get(slot as usize).copied().flatten().is_some_and(|at| tick.saturating_sub(at) < u32::from(self.seconds) * TICKS_PER_SECOND)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Off (the default) covers nobody and keeps nothing; on, a player's body is covered until
    // its seconds have gone, a bot's never, and its next entry starts its own time, also when
    // the body learns it is a player's only after it entered.
    #[test]
    fn covers_a_players_new_life_for_the_hosts_seconds() {
        let mut rule = SpawnProtection::default();
        rule.spawned(3, 600);
        assert!(!rule.covers(3, true, 600));
        assert_eq!(rule, SpawnProtection::default());

        rule.set(5);
        rule.spawned(3, 600);
        rule.spawned(4, 600);
        assert!(rule.covers(3, true, 600));
        assert!(rule.covers(3, true, 899), "the 300th tick from the entry");
        assert!(!rule.covers(3, true, 900), "five seconds of ticks gone");
        assert!(!rule.covers(4, false, 630), "a bot is never covered");
        // The next entry of the same body starts its own time.
        rule.spawned(3, 1800);
        assert!(rule.covers(3, true, 2040));
        // Clearing a slot ends its protection window immediately.
        rule.clear(3);
        assert!(!rule.covers(3, true, 2040));
        // A body that never entered while the rule was on is not covered.
        assert!(!rule.covers(9, true, 1800));
        rule.set(30);
        assert_eq!(rule.seconds(), MAX_SECONDS);
        rule.set(0);
        rule.spawned(1, 0);
        assert!(!rule.covers(1, true, 0));
    }
}
