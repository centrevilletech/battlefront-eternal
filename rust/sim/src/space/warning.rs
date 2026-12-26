//! The incoming-missile warning of a 2005 craft's crew.

use super::flight::SpaceLockTargetKind;
use super::SpaceBattlefield;
use crate::gen::Store;
use crate::ordnance::module::OrdnanceOwnerState;
use crate::units::target_lock::CRAFT_ID;
use crate::wire::missile_warning::{after, nearest};

impl SpaceBattlefield {
    /// How far away the nearest missile is that guides on the craft this
    /// player (by mailbox) flies or mans a gun of, or on the ship's gun he works
    /// from a chair, in metres. A rider without a gun has no warning.
    pub(crate) fn missile_warning(&self, mailbox: u32, store: &Store, ordnance: &OrdnanceOwnerState) -> Option<f32> {
        let human = self.pilot_connection_by_mailbox(mailbox)?;
        if let Some(chair) = human.terminal() {
            let chair = chair.receipt();
            let gun = self.buildings.get(self.building_slot(chair.turret)?)?;
            let works = gun.turret.as_ref()?.remote_operator.is_some_and(|p| p.owner == chair.owner);
            return works.then(|| nearest(gun.center, self.missiles_after(SpaceLockTargetKind::Object, chair.turret)))?;
        }
        let seat = human.mount()?;
        let f = self.fighters.get(seat.fighter)
            .filter(|f| f.alive && f.generation == seat.generation && f.occupant(seat.seat).is_some_and(|p| p.owner == seat.owner))?;
        let armed = seat.seat == 0 || self.profiles.get(f.profile_index)?.weapons.iter().any(|w| w.seat == seat.seat);
        armed.then(|| self.nearest_missile(f.id, store, ordnance))?
    }

    /// A soldier's launcher may guide on a craft too, from a hangar.
    fn nearest_missile(&self, fighter: usize, store: &Store, ordnance: &OrdnanceOwnerState) -> Option<f32> {
        let f = self.fighters.get(fighter)?;
        let rockets = after(store, ordnance, f64::from(CRAFT_ID) + f.id as f64, f64::from(f.generation));
        nearest(f.position, self.missiles_after(SpaceLockTargetKind::Fighter, f.id).chain(rockets))
    }

    /// The craft's missiles that guide on a target. One whose target has died or
    /// come back in a new life no longer names it.
    fn missiles_after(&self, kind: SpaceLockTargetKind, target: usize) -> impl Iterator<Item = [f64; 3]> + '_ {
        self.ordnance.slots.iter()
            .filter(move |p| p.active && p.turn_rate > 0.0 && p.lock_kind == kind && p.lock_target == target
                && (kind != SpaceLockTargetKind::Fighter
                    || self.fighters.get(target).is_some_and(|f| u32::try_from(p.lock_generation) == Ok(f.generation))))
            .map(|p| p.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::Round;
    use crate::space::combat::SpaceProjectile;
    use crate::space::flight::{SpaceFlightProfile, SpaceOrdnanceKind, SpaceWeaponSpec};
    use crate::space::tests::round_scene;

    // Invented craft and missiles: the nearest one that still guides on this life of the craft.
    #[test]
    fn a_craft_is_warned_of_the_nearest_missile_that_guides_on_it() {
        let profile = SpaceFlightProfile { weapons: vec![SpaceWeaponSpec::default()], ..Default::default() };
        let mut w = round_scene(profile, &[(1, [0.0, 10.0, 0.0]), (2, [0.0, 10.0, 300.0])], false, |_| vec![]);
        let rounds = OrdnanceOwnerState::with_rounds(&[("missile", 1.0)]);
        let mut store = std::mem::take(&mut w.sim.store);
        let space = w.space_mut().unwrap();
        let generation = space.fighters[1].generation.into();
        let missile = SpaceProjectile {
            active: true, kind: SpaceOrdnanceKind::Missile, turn_rate: 1.0, position: [0.0, 10.0, 100.0],
            lock_kind: SpaceLockTargetKind::Fighter, lock_target: 1, lock_generation: generation, ..Default::default()
        };
        assert_eq!(space.nearest_missile(1, &store, &rounds), None);
        for other in [
            SpaceProjectile { lock_target: 0, ..missile },
            SpaceProjectile { lock_generation: generation + 1, ..missile },
            SpaceProjectile { lock_kind: SpaceLockTargetKind::Object, ..missile },
            SpaceProjectile { lock_kind: SpaceLockTargetKind::None, ..missile },
            SpaceProjectile { turn_rate: 0.0, ..missile },
        ] {
            space.ordnance.spawn(other);
        }
        assert_eq!(space.nearest_missile(1, &store, &rounds), None);
        space.ordnance.spawn(missile);
        assert_eq!(space.nearest_missile(1, &store, &rounds), Some(200.0));
        space.ordnance.spawn(SpaceProjectile { position: [0.0, 10.0, 250.0], ..missile });
        assert_eq!(space.nearest_missile(1, &store, &rounds), Some(50.0));
        // A soldier's rocket after the craft counts, in this life of it only.
        for (life, position, left) in [(2.0, 299.0, 50.0), (1.0, 290.0, 10.0)] {
            let r = store.round.insert(Round {
                position: [0.0, 10.0, position], target_id: Some(f64::from(CRAFT_ID) + 1.0),
                target_generation: Some(life * generation as f64), ..Default::default()
            });
            store.ordnance.rounds.push(r);
            assert_eq!(space.nearest_missile(1, &store, &rounds), Some(left));
        }
    }

    // A missile after a ship's gun warns the one who works it, and no craft of the same number.
    #[test]
    fn a_missile_after_a_ships_gun_is_told_from_one_after_a_craft() {
        let mut w = round_scene(SpaceFlightProfile::default(), &[(1, [0.0, 10.0, 0.0])], false, |_| vec![]);
        let space = w.space_mut().unwrap();
        space.ordnance.spawn(SpaceProjectile {
            active: true, kind: SpaceOrdnanceKind::Missile, turn_rate: 1.0, position: [1.0, 2.0, 3.0],
            lock_kind: SpaceLockTargetKind::Object, lock_target: 0, lock_generation: 9, ..Default::default()
        });
        assert_eq!(space.missiles_after(SpaceLockTargetKind::Object, 0).collect::<Vec<_>>(), [[1.0, 2.0, 3.0]]);
        assert_eq!(space.missiles_after(SpaceLockTargetKind::Object, 1).count(), 0);
        assert_eq!(space.missiles_after(SpaceLockTargetKind::Fighter, 0).count(), 0);
    }
}
