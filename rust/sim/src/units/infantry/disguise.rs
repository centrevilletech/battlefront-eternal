//! A disguise changes the apparent uniform and allegiance for one life.
//! Damage, scoring, capture and deployment still use the wearer's real team.
use crate::{
    combat::{defs::WeaponClass, powers::LifeKey},
    gen::{Unit, UnitBody},
    store::{Ref, StrId},
    world::owner::World,
};

#[derive(Clone, Copy)]
pub(in crate::units) struct Press {
    channel: usize,
    selection: f64,
    seconds: Option<f64>,
}

impl Press {
    pub(super) fn of(class: &WeaponClass, channel: usize, selection: f64) -> Option<Self> {
        let def = &class.base().obj;
        if !def.get("base").str()?.eq_ignore_ascii_case("disguise") { return None; }
        let duration = def.get("Duration").num();
        let seconds = (duration.is_finite() && duration > 0.).then_some(duration);
        Some(Self { channel, selection, seconds })
    }
}

pub(crate) const WITNESSES: usize = 5;

pub(crate) struct Active {
    pub(crate) wearer: LifeKey,
    class: StrId,
    team: f64,
    kit: Press,
    /// Sampled once at the next perception pass. A new life cannot inherit
    /// another observer's knowledge of the uniform change.
    pub(crate) witnesses: Option<[Option<LifeKey>; WITNESSES]>,
}

fn eligible(unit: &Unit) -> bool {
    unit.alive && !unit.dead && !unit.removed && !unit.combat.dead
        && unit.seat.is_none() && matches!(unit.soldier, UnitBody::Soldier(_))
        && matches!(unit.team, 1. | 2.)
}

impl Active {
    fn holds(&self, unit: &Unit) -> bool {
        eligible(unit) && self.wearer.life == unit.generation && self.class == unit.class_name
            && self.team == unit.team && unit.combat.selected[self.kit.channel] == self.kit.selection
    }

    fn advance(&mut self, unit: &Unit, dt: f64) -> bool {
        if !self.holds(unit) { return false; }
        if let Some(left) = &mut self.kit.seconds {
            *left -= dt;
            return *left > 0.;
        }
        true
    }

    pub(crate) fn fools(&self, observer: Option<LifeKey>) -> bool {
        !observer.is_some_and(|key| self.witnesses.is_some_and(|seen| seen.contains(&Some(key))))
    }
}

pub(crate) fn active<'a>(units: &'a crate::units::owner::Units, r: Ref<Unit>, unit: &Unit) -> Option<&'a Active> {
    units.disguises.iter().find(|d| d.wearer.reference() == r && d.holds(unit))
}

pub(in crate::units) fn action(w: &mut World, slot: u32, unit: &Unit, press: Option<Press>, fired: bool) {
    let list = &mut w.units.disguises;
    if let Some(i) = list.iter().position(|d| d.wearer.slot == slot) {
        let was_active = list.swap_remove(i);
        if was_active.holds(unit) { return; }
    }
    let Some(kit) = press else { return };
    if fired || !eligible(unit) { return; }
    let Some(team) = w.sim.store.spawning.teams.get(3 - unit.team as usize) else { return };
    let Some(first) = team.classes.first() else { return };
    let Some(infantry) = &w.units.infantry else { return };
    if !infantry.classes.iter().any(|c| c.name == first.name) { return; }
    let Some(r) = w.sim.store.unit.reference(slot) else { return };
    w.units.disguises.push(Active {
        wearer: LifeKey::of(r, unit), team: unit.team, class: unit.class_name, kit, witnesses: None,
    });
}

pub(in crate::units) fn pass(w: &mut World, dt: f64) {
    w.units.disguises.retain_mut(|d| d.wearer.unit(&w.sim.store).is_some_and(|u| d.advance(u, dt)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESS: Press = Press { channel: 1, selection: 0., seconds: None };

    fn soldier() -> (Box<World>, Ref<Unit>) {
        let mut world = World::new();
        let name = world.sim.strings.intern_str("soldier");
        world.sim.store.spawning.teams = crate::battle::spawning::make_teams(8.);
        world.sim.store.spawning.teams[2].classes.push(crate::gen::SpawnClass { name, target: 1., hero: false });
        let r = world.sim.store.unit.insert(Unit {
            alive: true, team: 1., generation: 7., class_name: name, soldier: UnitBody::Soldier(Default::default()),
            ..Default::default()
        });
        super::super::admit_test_soldier(&mut world, name);
        (world, r)
    }

    fn use_kit(w: &mut World, r: Ref<Unit>, press: Option<Press>, fired: bool) {
        let unit = w.sim.store.unit.lend(r).unwrap();
        action(w, r.slot, &unit, press, fired);
        assert!(w.sim.store.unit.restore(r, unit).is_ok());
    }

    fn disguised(w: &World, r: Ref<Unit>) -> bool {
        active(&w.units, r, w.sim.store.unit.get(r).unwrap()).is_some()
    }

    fn wearing() -> (Box<World>, Ref<Unit>) {
        let (mut w, r) = soldier();
        use_kit(&mut w, r, Some(PRESS), false);
        assert!(disguised(&w, r));
        (w, r)
    }

    #[test]
    fn disguise_ends_on_a_shot_even_with_a_simultaneous_press() {
        let (mut w, r) = wearing();
        use_kit(&mut w, r, None, true);
        assert!(!disguised(&w, r));
        use_kit(&mut w, r, Some(PRESS), true);
        assert!(!disguised(&w, r));
    }

    #[test]
    fn disguise_ends_on_death_before_the_next_combat_pass() {
        let (mut w, r) = wearing();
        w.sim.store.unit.get_mut(r).unwrap().combat.dead = true;
        assert!(!disguised(&w, r));
        pass(&mut w, 1. / 60.);
        assert!(w.units.disguises.is_empty());
    }

    #[test]
    fn disguise_is_lost_on_class_team_or_life_change() {
        for change in [0, 1, 2] {
            let (mut w, r) = wearing();
            let unit = w.sim.store.unit.get_mut(r).unwrap();
            match change {
                0 => unit.class_name = StrId(77),
                1 => unit.team = 2.,
                _ => unit.generation += 1.,
            }
            assert!(!disguised(&w, r));
        }
    }

    #[test]
    fn disguise_expires_only_with_a_duration() {
        let (mut w, r) = wearing();
        pass(&mut w, 180.);
        assert!(disguised(&w, r));
        use_kit(&mut w, r, Some(PRESS), false);
        assert!(!disguised(&w, r));
        use_kit(&mut w, r, Some(Press { seconds: Some(0.5), ..PRESS }), false);
        pass(&mut w, 0.25);
        assert!(disguised(&w, r));
        pass(&mut w, 0.25);
        assert!(!disguised(&w, r));
    }

    #[test]
    fn disguise_ends_only_when_its_channel_puts_it_away() {
        let (mut w, r) = wearing();
        w.sim.store.unit.get_mut(r).unwrap().combat.selected[0] = 1.;
        pass(&mut w, 1. / 60.);
        assert!(disguised(&w, r));
        w.sim.store.unit.get_mut(r).unwrap().combat.selected[1] = 1.;
        pass(&mut w, 1. / 60.);
        assert!(!disguised(&w, r));
    }

    #[test]
    fn disguise_requires_a_soldier_and_an_opposing_uniform() {
        let (mut w, r) = soldier();
        w.sim.store.unit.get_mut(r).unwrap().soldier = UnitBody::Droideka(Default::default());
        use_kit(&mut w, r, Some(PRESS), false);
        assert!(!disguised(&w, r));
        w.sim.store.unit.get_mut(r).unwrap().soldier = UnitBody::Soldier(Default::default());
        w.sim.store.spawning.teams[2].classes.clear();
        use_kit(&mut w, r, Some(PRESS), false);
        assert!(!disguised(&w, r));
    }

    #[test]
    fn a_disguise_witness_recognizes_the_wearer_for_one_life() {
        let (mut w, _) = wearing();
        let kit = &mut w.units.disguises[0];
        let bot = LifeKey { slot: 8, generation: 1, life: 2. };
        kit.witnesses = Some([Some(bot), None, None, None, None]);
        assert!(!kit.fools(Some(bot)));
        assert!(kit.fools(Some(LifeKey { life: 3., ..bot })));
        assert!(kit.fools(Some(LifeKey { slot: 9, ..bot })));
    }
}
