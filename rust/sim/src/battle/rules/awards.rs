//! Impact-time facts for 2005 mission callbacks and scoreboard awards.
use crate::gen::{Attacker, Character, Store, Unit};
use crate::store::Ref;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credit {
    pub character: Option<Ref<Character>>,
    pub team: i32,
    pub human: bool,
}

impl Credit {
    pub(crate) fn capture(s: &Store, local: Option<Ref<Unit>>, attacker: Attacker) -> Option<Self> {
        if let Attacker::OwnerSnapshot(r) = attacker {
            let owner = s.owner_snapshot.get(r)?;
            return Some(Self {
                character: owner.character,
                team: owner.team as i32,
                human: owner.human,
            });
        }
        let r = if let Attacker::Vehicle(r) = attacker {
            s.vehicle.get(r)?.seats.iter().find_map(|seat| {
                s.seat_lease
                    .get(seat.lease?)?
                    .unit
                    .and_then(|u| s.unit.get(u)?.character)
            })?
        } else {
            super::super::native_actions::character(s, local, attacker)?
        };
        let c = s.character.get(r)?;
        Some(Self {
            character: Some(r),
            team: c.team as i32,
            human: c.human,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destroyed {
    Soldier { human: bool, hero: bool },
    OccupiedVehicle { victim_kind: u8, killer_kind: u8 },
    EligibleEmptyVehicle,
    SelfPilotedTurret,
    Other,
}

impl Destroyed {
    pub fn points(self) -> i32 {
        match self {
            Self::Soldier { hero: true, .. } => 5,
            Self::Soldier { human: true, .. } => 2,
            Self::Soldier { .. } | Self::SelfPilotedTurret | Self::EligibleEmptyVehicle => 1,
            Self::OccupiedVehicle { victim_kind: 8, .. } => 10,
            Self::OccupiedVehicle {
                victim_kind,
                killer_kind: k @ 1..=3,
            } => {
                if victim_kind < k {
                    1
                } else {
                    2
                }
            }
            Self::OccupiedVehicle { .. } => 3,
            Self::Other => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemTransition {
    Damage,
    Kill,
    Respawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersonalScore {
    pub character: Ref<Character>,
    pub points: i32,
}

/// The 2005 game's medals, in its own order (the Personal Stats medal list and the award table).
pub const MEDALS: usize = 9;

/// A player's tallies the 2005 boards show beside his points: the flags he captured (the
/// game's flags column counts its flag capture award), the points he scored while he was a
/// hero (Personal Stats' Hero Points; the rest are his Player Points), and each medal he
/// earned this battle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerTally {
    pub character: Ref<Character>,
    pub flags: u16,
    pub hero_points: i32,
    pub medals: [u8; MEDALS],
    /// A person's points scored in his present life, toward the medals for points.
    pub life_points: i32,
}

/// The 2005 game's medals for points scored in one life (Endurance, Guardian, War Hero):
/// each one's place in the medal list and the points it takes.
pub const POINT_MEDALS: [(usize, i32); 3] = [(6, 12), (7, 24), (8, 36)];

impl PlayerTally {
    pub fn new(character: Ref<Character>) -> Self {
        Self { character, flags: 0, hero_points: 0, medals: [0; MEDALS], life_points: 0 }
    }

    /// A person scored `points` (above nought) in this life: each medal for points whose
    /// threshold the points cross is earned once.
    pub fn score_in_life(&mut self, points: i32) {
        if points <= 0 {
            return;
        }
        let before = self.life_points;
        self.life_points = before.saturating_add(points);
        for (medal, threshold) in POINT_MEDALS {
            if before < threshold && threshold <= self.life_points {
                self.medals[medal] = self.medals[medal].saturating_add(1);
            }
        }
    }
}

/// The tally of `who` in `rows`, a fresh one if his place had another character's.
pub(crate) fn tally_of(rows: &mut Vec<PlayerTally>, who: Ref<Character>) -> &mut PlayerTally {
    let index = match rows.iter().position(|row| row.character.slot == who.slot) {
        Some(index) => {
            if rows[index].character != who {
                rows[index] = PlayerTally::new(who);
            }
            index
        }
        None => {
            rows.push(PlayerTally::new(who));
            rows.len() - 1
        }
    };
    &mut rows[index]
}

use super::events::{Event, ObjectHandle, ObjectProperty, ObjectState, RuleError, RuleResult};
use crate::world::owner::World;

impl World {
    fn require_mission(&self) -> RuleResult<()> {
        self.battle
            .rule_events
            .as_ref()
            .filter(|q| q.mission_events())
            .map(|_| ())
            .ok_or(RuleError::NotAvailable)
    }
    /// The current life of a placed, named mission object.
    pub fn mission_system(&self, name: &str) -> RuleResult<ObjectHandle> {
        self.require_mission()?;
        let h = self
            .event_rules()
            .ok_or(RuleError::NotAvailable)?
            .named_objects()
            .find(name)?;
        super::super::native_actions::current(self, &self.sim.store, h)
    }
    /// Resolve a retained goal subject to its present life at the same placement.
    pub fn current_mission_object(&self, subject: &ObjectHandle) -> RuleResult<ObjectHandle> {
        self.require_mission()?;
        super::super::native_actions::current(self, &self.sim.store, subject)
    }
    pub fn mission_system_state(&self, h: &ObjectHandle) -> RuleResult<ObjectState> {
        self.require_mission()?;
        super::super::native_actions::object_state(self, &self.sim.store, h)
    }
    pub fn mission_system_shields(&self, h: &ObjectHandle) -> RuleResult<(f64, f64, f64)> {
        self.require_mission()?;
        super::super::native_actions::shields(self, &self.sim.store, h)
    }
    /// Change a native building's ownership or shielding on its current life.
    pub fn change_mission_system(
        &mut self,
        h: &ObjectHandle,
        property: ObjectProperty,
    ) -> RuleResult<()> {
        self.mission_system_state(h)?;
        let ObjectHandle::Prop(handle) = h else {
            return Err(RuleError::NotAvailable);
        };
        match property {
            ObjectProperty::Team(n) if !(0.0..8.0).contains(&n) || n.fract() != 0.0 => {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::Team(_)
            | ObjectProperty::CurrentShield(_)
            | ObjectProperty::MaxShield(_)
            | ObjectProperty::AddShield(_) => (),
            _ => return Err(RuleError::NotAvailable),
        }
        let index = crate::units::f3_props::building_of_in(&self.units, handle)
            .ok_or(RuleError::NotAvailable)?;
        crate::units::f3_props::rule_property(self, index, property)
    }
    /// Capture the attacker while the impact and its owner are still current.
    pub fn mission_credit(&self, attacker: Attacker) -> Option<Credit> {
        Credit::capture(
            &self.sim.store,
            super::super::f4_core::local_unit(&self.battle),
            attacker,
        )
    }
    /// Submit a transition from an additional native object owner before recycling its life.
    pub fn mission_object_event(
        &mut self,
        object: ObjectHandle,
        transition: SystemTransition,
        team: i32,
        kind: Destroyed,
        credit: Option<Credit>,
    ) -> RuleResult<()> {
        self.require_mission()?;
        if !(0..8).contains(&team) {
            return Err(RuleError::InvalidValue);
        }
        if super::super::native_actions::current(self, &self.sim.store, &object)? != object {
            return Err(RuleError::StaleHandle);
        }
        self.battle
            .rule_events
            .as_mut()
            .unwrap()
            .push(Event::MissionObject {
                object,
                transition,
                team,
                kind,
                credit,
                absorbed: 0.0,
            })
            .then_some(())
            .ok_or(RuleError::LimitReached)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_medals_for_points_come_once_a_life_at_twelve_twenty_four_and_thirty_six() {
        let mut tally = PlayerTally::new(Ref::new(4, 1));
        for _ in 0..11 {
            tally.score_in_life(1);
        }
        assert_eq!(tally.medals[6..], [0, 0, 0]);
        tally.score_in_life(1);
        assert_eq!(tally.medals[6..], [1, 0, 0]);
        // A loss takes nothing back and counts for nothing; a big award crosses two at once.
        tally.score_in_life(-5);
        tally.score_in_life(24);
        assert_eq!((tally.life_points, tally.medals[6..].to_vec()), (36, vec![1, 1, 1]));
        tally.score_in_life(50);
        assert_eq!(tally.medals[6..], [1, 1, 1]);
        // The next life starts again.
        tally.life_points = 0;
        tally.score_in_life(12);
        assert_eq!(tally.medals[6..], [2, 1, 1]);
        assert_eq!(tally.medals[..6], [0; 6]);
    }

    #[test]
    fn a_place_taken_by_another_character_starts_a_fresh_tally() {
        let mut rows = Vec::new();
        tally_of(&mut rows, Ref::new(2, 1)).flags = 3;
        assert_eq!(tally_of(&mut rows, Ref::new(2, 1)).flags, 3);
        assert_eq!(tally_of(&mut rows, Ref::new(2, 2)).flags, 0);
        assert_eq!(rows.len(), 1);
    }
}
