//! One-shot requests from the offline pause menu. No command takes a target,
//! an amount, a script name or text. The local connection owns the soldier.
use crate::{
    gen::{Unit, UnitBody},
    world::owner::World,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// Reject an old menu's request after death, redeployment or a class change.
    pub life: [u32; 2],
    pub health: bool,
    pub ammo: bool,
    pub energy: bool,
    pub cool: bool,
}

fn on_foot(unit: &Unit) -> bool {
    unit.human
        && unit.alive
        && !unit.dead
        && !unit.combat.dead
        && !unit.removed
        && unit.seat.is_none()
        && unit.remotes_active != Some(true)
        && matches!(unit.soldier, UnitBody::Soldier(_))
}

impl World {
    /// Called on the Instant Action owner between ticks. Health goes directly
    /// to the soldier's maximum, including heroes. Ammo and energy use the
    /// existing supply helpers and their class limits.
    pub fn apply_fake_console(&mut self, request: Request) -> bool {
        if self.network.is_some()
            || self.movement.family() != bfe_family::GameFamily::Swbf2
            || self.screen_local_character().is_none()
            || self.sim.store.battle.over
        {
            return false;
        }
        let Some(view) = self.mission_view() else {
            return false;
        };
        let score = view.score();
        if score.outcome.is_some()
            || score.over
            || score.game_over
            || score.finished
            || score.faulted
        {
            return false;
        }
        let Some(r) = self
            .local_mission_connection()
            .filter(|c| !c.ended)
            .and_then(|c| c.unit)
        else {
            return false;
        };
        if self.in_space_craft(r) || r.slot != request.life[0] {
            return false;
        }
        let Some(unit) = self.sim.store.unit.get_mut(r) else {
            return false;
        };
        if !on_foot(unit) || unit.generation != f64::from(request.life[1]) {
            return false;
        }
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let mut changed = restore(unit, &defs.weapons, request);
        if request.energy {
            if let Some(infantry) = self.units.infantry.as_mut() {
                changed |= infantry.give_energy(
                    &mut self.movement.swbf2,
                    r.slot,
                    r.gen,
                    unit.generation,
                    f64::MAX,
                );
            }
        }
        if changed {
            crate::units::f3::changed_in(self, r);
        }
        changed
    }
}

fn restore(unit: &mut Unit, defs: &crate::combat::defs::WeaponDefs, request: Request) -> bool {
    let mut changed = false;
    if request.health
        && unit.combat.max_health.is_finite()
        && unit.combat.health < unit.combat.max_health
    {
        unit.combat.health = unit.combat.max_health;
        changed = true;
    }
    if request.ammo || request.cool {
        for weapon in &mut unit.combat.weapons {
            if request.ammo {
                let level = weapon.level(defs.class(weapon.def));
                let amount = level.get(crate::combat::defs::K::Ammo).num();
                if amount.is_finite() {
                    changed |= crate::combat::weapons::supply(weapon, level, amount, false);
                }
            }
            if request.cool && (weapon.heat > 0.0 || weapon.overheated) {
                weapon.heat = 0.0;
                weapon.overheated = false;
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::defs::{Js, JsObj, WeaponClass, WeaponDefs};
    use crate::gen::Weapon;
    use crate::store::DefId;
    use std::rc::Rc;

    #[test]
    fn fake_console_cannot_raise_a_dead_soldier_or_supply_a_bot_or_driver() {
        let mut unit = Unit {
            human: true,
            alive: true,
            ..Default::default()
        };
        assert!(on_foot(&unit));
        unit.combat.dead = true;
        assert!(!on_foot(&unit));
        unit.combat.dead = false;
        unit.human = false;
        assert!(!on_foot(&unit));
        unit.human = true;
        unit.seat = Some(crate::store::Ref::new(2, 1));
        assert!(!on_foot(&unit));
        unit.seat = None;
        unit.remotes_active = Some(true);
        assert!(!on_foot(&unit));
        let mut world = World::new();
        assert!(!world.apply_fake_console(Request {
            health: true,
            ..Default::default()
        }));
    }

    #[test]
    fn fake_console_uses_the_class_limits_without_reloading_or_resetting_timers() {
        let mut defs = WeaponDefs::default();
        let fields = vec![
            (Rc::from("RoundsPerClip"), Js::Num(8.)),
            (Rc::from("ammo"), Js::Num(5.)),
        ];
        defs.set(
            DefId(0),
            WeaponClass::new_for_family(
                bfe_family::GameFamily::Swbf2,
                Rc::new(JsObj { fields, def: None }),
            ),
        );
        let mut unit = Unit::default();
        unit.combat.health = 19.;
        unit.combat.max_health = 41.;
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        weapon.heat = 0.75;
        weapon.overheated = true;
        weapon.clip = 0.5;
        weapon.wait = 2.;
        weapon.reserve = 0.;
        unit.combat.weapons.push(weapon);
        assert!(restore(
            &mut unit,
            &defs,
            Request {
                health: true,
                ..Default::default()
            }
        ));
        assert_eq!(unit.combat.health, 41.);
        assert_eq!(unit.combat.weapons[0].reserve, 0.);
        assert!(restore(
            &mut unit,
            &defs,
            Request {
                ammo: true,
                ..Default::default()
            }
        ));
        assert_eq!(unit.combat.weapons[0].reserve, 4.);
        assert!(unit.combat.weapons[0].overheated);
        let cool = Request {
            cool: true,
            ..Default::default()
        };
        assert!(restore(&mut unit, &defs, cool));
        assert!(!restore(&mut unit, &defs, cool));
        let weapon = &unit.combat.weapons[0];
        assert!(!weapon.overheated);
        assert_eq!((weapon.heat, weapon.clip, weapon.wait), (0., 0.5, 2.));
    }
}
