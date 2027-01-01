//! Dispatch 2005 abilities separately from ordinary gun triggers.
use crate::combat::{defs::{Level, WeaponBase, WeaponClass, WeaponDefs, K}, weapons::Arsenal};
use crate::gen::{Combat, Unit, Weapon};

/// A weapon that is a soldier's ability: melee, a thrown blade, stealth field,
/// or a power. Its trigger is the soldier's, never the arsenal's.
pub(crate) fn special_action(class: &WeaponClass) -> bool {
    class.base().obj.get("base").str().is_some_and(|base| {
        base.eq_ignore_ascii_case("melee")
            || base.eq_ignore_ascii_case("meleethrow")
            || base.eq_ignore_ascii_case("areaeffectweapon")
            || base.eq_ignore_ascii_case("invisibility")
            || base.eq_ignore_ascii_case("disguise")
    })
}

/// A 2005 stealth field, by its authored base.
pub(crate) fn stealth_field(class: &WeaponClass) -> bool {
    class.base().obj.get("base").str().is_some_and(|base| base.eq_ignore_ascii_case("invisibility"))
}

/// Whether the soldier's stealth field is put away: the weapon selected on the
/// field's own channel is another one. The other channel's selection never
/// counts, and an arsenal without a field has put nothing away.
pub(crate) fn stealth_field_put_away(weapons: &[Weapon], selected: [f64; 2], defs: &WeaponDefs) -> bool {
    let mut put_away = false;
    for (channel, selected) in [0.0, 1.0].into_iter().zip(selected) {
        let weapons = weapons.iter().filter(|w| w.in_channel(defs, channel));
        for (n, weapon) in weapons.enumerate() {
            if stealth_field(defs.class(weapon.def)) {
                if n as f64 == selected { return false; }
                put_away = true;
            }
        }
    }
    put_away
}

/// A weapon on `channel` that the powers pass casts (a hero's Force power, an
/// officer's aura): the rule the power kits are built by
/// (`powers::def::is_power`), read from the weapon's class.
pub(crate) fn power_weapon(class: &WeaponClass, channel: usize) -> bool {
    let obj = &class.base().obj;
    channel == 1 && crate::combat::powers::def::is_power(obj.get("base").str().unwrap_or(""), obj.get("ordnance").get("base").str().unwrap_or(""))
}

/// A 2005 detpack: its press sets off the packs it has out. The player's
/// prediction configures authored weapons through the legacy class
/// constructor, which leaves the base kind Other, so the authored base string
/// counts beside the family-aware kind (here and for the shield).
pub(crate) fn detonator_trigger_all(level: &Level) -> bool {
    (level.kind == WeaponBase::Detonator || level.get(K::Base).is_str("detonator")) && level.get(K::TriggerAll).truthy()
}

/// Whether a 2005 soldier may start a reload this tick: not while a landing's
/// lock holds him, nor on the tick it runs out (`locked_before`: the lock held
/// as the tick began; `lock`: what is left after his movement step). The
/// battle and his own prediction both ask this.
pub(crate) fn reload_allowed(locked_before: bool, lock: f64) -> bool {
    !locked_before && lock == 0.0
}

/// What answers a 2005 soldier's press of a trigger, by the weapon the channel
/// holds once this tick's switch is made (the gun controller samples fire,
/// changes the equipped weapon, then fires). The battle and the player's own
/// prediction both ask this, in that order, and [`takes_press`] whether it
/// answers now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PressTaker {
    /// Melee, a thrown blade or a power: the soldier's ability, never the arsenal's.
    Ability,
    /// A remote whose droid is out: the press flies the droid again.
    Droid,
    /// A detpack with packs out: the press sets them off.
    Detonation,
    /// A droideka's shield: the press raises or lowers it.
    Shield,
    /// The weapon itself.
    Arsenal,
}

pub(crate) fn press_taker(defs: &WeaponDefs, weapon: &Weapon, channel: usize) -> PressTaker {
    let class = defs.class(weapon.def);
    let level = weapon.level(class);
    if special_action(class) || power_weapon(class, channel) {
        PressTaker::Ability
    } else if weapon.deployed && level.get(K::Droid).truthy() {
        PressTaker::Droid
    } else if weapon.deployed && detonator_trigger_all(level) {
        PressTaker::Detonation
    } else if level.kind == WeaponBase::Shield || level.get(K::Base).is_str("shield") {
        PressTaker::Shield
    } else {
        PressTaker::Arsenal
    }
}

/// Whether `taker` answers a press now. Nothing does while the soldier's
/// movement refuses to fire (a sprint, a roll, a landing's lock, a tumble) or
/// he sits in a Space seat: `refused`, where the press waits. An ability or a
/// flown droid answers whatever else holds his guns; a detonation, a shield
/// and the arsenal also wait while his body cannot fire (thrown, diving, a
/// rolled droideka, crawling prone, his gun under water): `blocked`, which
/// includes `refused`.
pub(crate) fn takes_press(taker: PressTaker, refused: bool, blocked: bool) -> bool {
    match taker {
        PressTaker::Ability | PressTaker::Droid => !refused,
        PressTaker::Detonation | PressTaker::Shield | PressTaker::Arsenal => !blocked,
    }
}

/// The gun controller samples fire, then changes the equipped weapon before
/// firing. Resolve that same selection for simultaneous switch/fire input.
/// A special ability without a solver consumes its trigger on this tick.
pub(in crate::units) fn mask_special_actions(
    combat: &mut Combat,
    unit: &mut Unit,
    defs: &WeaponDefs,
    offhand_edge: bool,
    powers: &[Option<(usize, u8)>],
) -> (bool, Option<u8>, bool, Option<super::disguise::Press>) {
    let mut throw = false;
    let mut power = None;
    let mut cloak_toggle = false;
    let mut disguise = None;
    let mut selected = combat.selected;
    let arsenal = Arsenal {
        weapons: &mut combat.weapons,
        selected: &mut selected,
    };
    for channel in 0..2 {
        if unit.intent.buttons[channel] == 0.
            && !unit.controls.pressed[channel]
            && !(channel == 1 && offhand_edge)
        {
            continue;
        }
        let forward = if channel == 0 {
            unit.intent.next_primary
        } else {
            unit.intent.next_secondary
        };
        let backward = channel == 0 && unit.intent.previous_primary;
        // The switch the battle makes this tick (`Arsenal::switched`), on the copy.
        for direction in [f64::from(u8::from(forward)), -f64::from(u8::from(backward))] {
            if direction != 0.0 {
                if let Some(next) = arsenal.switched(defs, channel, direction) {
                    arsenal.selected[channel] = next;
                }
            }
        }
        if let Some(i) = arsenal.current(defs, channel) {
            let class = defs.class(arsenal.weapons[i].def);
            if channel == 1 && class.base().obj.get("base").str() == Some("meleethrow") {
                throw = offhand_edge;
            }
            let pressed_here = unit.controls.pressed.get(channel) == Some(&true)
                || (channel == 1 && !unit.human && offhand_edge);
            if pressed_here {
                cloak_toggle |= stealth_field(class);
                disguise = super::disguise::Press::of(class, channel, arsenal.selected[channel]).or(disguise);
            }
            // An offhand hero power runs in the powers pass, never on the gun path.
            let kit = (channel == 1).then(|| powers.iter().flatten().find(|(w, _)| *w == i).map(|(_, k)| *k)).flatten();
            if kit.is_some() {
                power = kit;
            }
            // This pass runs only while his movement lets him fire, and an
            // ability answers whatever else holds his guns (`takes_press`). The
            // class's kit holds exactly its weapons `press_taker` calls powers
            // (both by `powers::def::is_power`).
            if kit.is_some() || press_taker(defs, &arsenal.weapons[i], channel) == PressTaker::Ability {
                unit.intent.buttons[channel] = 0.;
                unit.controls.pressed[channel] = false;
            }
        }
    }
    (throw, power, cloak_toggle, disguise)
}

/// The kit index of the power selected on the offhand channel, read from the
/// equipped selection alone.
pub(in crate::units) fn offhand_power(combat: &Combat, defs: &WeaponDefs, powers: &[Option<(usize, u8)>]) -> Option<u8> {
    let selected = combat.selected.get(1).copied()?;
    if !(selected >= 0.0 && selected.fract() == 0.0) {
        return None;
    }
    let index = combat
        .weapons
        .iter()
        .enumerate()
        .filter(|(_, w)| w.in_channel(defs, 1.0))
        .nth(selected as usize)
        .map(|(i, _)| i)?;
    powers.iter().flatten().find(|(w, _)| *w == index).map(|(_, k)| *k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        combat::defs::{Js, JsObj, WeaponClass},
        gen::Weapon,
        store::DefId,
    };
    use std::rc::Rc;

    #[test]
    fn a_disguise_press_belongs_to_the_ability_even_while_holding_a_gun() {
        let mut defs = WeaponDefs::default();
        let mut combat = Combat::default();
        for (i, base) in ["cannon", "disguise"].into_iter().enumerate() {
            let id = DefId(i as u32);
            let fields = vec![("base".into(), Js::Str(base.into())), ("channel".into(), Js::Num(i as f64))];
            defs.set(id, WeaponClass::new(Rc::new(JsObj { fields, def: None })));
            combat.weapons.push(Weapon::create(id, &defs, false));
        }
        let mut unit = Unit::default();
        unit.intent.buttons = [1., 1.];
        unit.controls.pressed = vec![true, true];
        mask_special_actions(&mut combat, &mut unit, &defs, false, &[]);
        assert_eq!(unit.controls.pressed, [true, false]);
        assert_eq!(unit.intent.buttons, [1., 0.]);
        assert_eq!(press_taker(&defs, &combat.weapons[1], 1), PressTaker::Ability);
    }

    #[test]
    fn special_actions_leave_the_other_channel_and_selection_intact() {
        let mut defs = WeaponDefs::default();
        let mut combat = Combat::default();
        for (i, (channel, base)) in [
            (0., "cannon"),
            (1., "meleethrow"),
            (1., "cannon"),
            (1., "areaeffectweapon"),
        ]
        .into_iter()
        .enumerate()
        {
            let id = DefId(i as u32);
            let fields = vec![
                ("base".into(), Js::Str(base.into())),
                ("channel".into(), Js::Num(channel)),
            ];
            defs.set(id, WeaponClass::new(Rc::new(JsObj { fields, def: None })));
            combat.weapons.push(Weapon::create(id, &defs, false));
        }
        let mut unit = Unit::default();
        for (selected, cycle, allowed) in [
            (0., false, false),
            (0., true, true),
            (1., false, true),
            (1., true, false),
            (2., false, false),
        ] {
            combat.selected = [0., selected];
            unit.intent.buttons = [1., 1.];
            unit.controls.pressed = vec![true, true];
            unit.intent.next_secondary = cycle;
            mask_special_actions(&mut combat, &mut unit, &defs, false, &[]);
            assert_eq!(unit.controls.pressed, [true, allowed]);
            assert_eq!(unit.intent.buttons, [1., f64::from(u8::from(allowed))]);
            assert_eq!(combat.selected, [0., selected]);
            assert_eq!(unit.intent.next_secondary, cycle);
        }
        // An offhand weapon that is a hero power leaves the gun path and is
        // reported with its kit index; a primary emitter stays with the gun.
        combat.selected = [0., 1.];
        unit.intent.buttons = [1., 1.];
        unit.controls.pressed = vec![true, true];
        unit.intent.next_secondary = false;
        let (_, power, _, _) = mask_special_actions(&mut combat, &mut unit, &defs, false, &[Some((2, 7)), Some((0, 3))]);
        assert_eq!(power, Some(7));
        assert_eq!(unit.controls.pressed, [true, false]);
        assert_eq!(unit.intent.buttons, [1., 0.]);
        // The selected offhand power is known with the trigger up too.
        combat.selected = [0., 1.];
        assert_eq!(offhand_power(&combat, &defs, &[Some((2, 7)), Some((3, 4))]), Some(7));
        combat.selected = [0., 0.];
        assert_eq!(offhand_power(&combat, &defs, &[Some((2, 7)), Some((3, 4))]), None, "a blade throw is no power");
        combat.selected = [0., 2.];
        assert_eq!(offhand_power(&combat, &defs, &[Some((2, 7)), Some((3, 4))]), Some(4));
        // A returning blade on the offhand channel is thrown on a fresh press only: a trigger
        // held over from another weapon (the wheel turned while it was down) throws nothing.
        combat.selected = [0., 0.];
        unit.intent.buttons = [0., 1.];
        unit.controls.pressed = vec![false, false];
        let (thrown, power, cloak, _) = mask_special_actions(&mut combat, &mut unit, &defs, false, &[Some((3, 4))]);
        assert_eq!((thrown, power, cloak), (false, None, false), "a held trigger throws nothing");
        unit.intent.buttons = [0., 1.];
        let (thrown, _, _, _) = mask_special_actions(&mut combat, &mut unit, &defs, true, &[Some((3, 4))]);
        assert!(thrown, "a fresh press throws");
    }

    #[test]
    fn invisibility_weapon_toggles_cloak_as_ability_and_keeps_primary_free() {
        let mut defs = WeaponDefs::default();
        let mut combat = Combat::default();
        for (i, (channel, base)) in [(0., "cannon"), (1., "invisibility"), (1., "dispenser")]
            .into_iter()
            .enumerate()
        {
            let id = DefId(i as u32);
            let fields = vec![
                ("base".into(), Js::Str(base.into())),
                ("channel".into(), Js::Num(channel)),
            ];
            defs.set(id, WeaponClass::new(Rc::new(JsObj { fields, def: None })));
            combat.weapons.push(Weapon::create(id, &defs, false));
        }
        assert_eq!(press_taker(&defs, &combat.weapons[1], 1), PressTaker::Ability);
        // A field on the second trigger answers to that channel's selection.
        for (selected, away) in [([0., 0.], false), ([0., 1.], true)] {
            combat.selected = selected;
            assert_eq!(stealth_field_put_away(&combat.weapons, combat.selected, &defs), away, "{selected:?}");
        }

        let mut unit = Unit { human: true, ..Unit::default() };
        combat.selected = [0., 0.];
        unit.intent.buttons = [1., 1.];
        unit.controls.pressed = vec![true, true];
        let (thrown, power, cloak, _) = mask_special_actions(&mut combat, &mut unit, &defs, true, &[]);
        assert_eq!((thrown, power, cloak), (false, None, true));
        assert_eq!(unit.controls.pressed, [true, false]);
        assert_eq!(unit.intent.buttons, [1., 0.]);

        // Holding without a fresh press still masks the arsenal but does not re-toggle.
        unit.intent.buttons = [0., 1.];
        unit.controls.pressed = vec![false, false];
        let (_, _, cloak, _) = mask_special_actions(&mut combat, &mut unit, &defs, false, &[]);
        assert!(!cloak);
        assert_eq!(unit.intent.buttons, [0., 0.]);
    }

    #[test]
    fn the_spys_stealth_field_toggles_on_the_primary_channel() {
        // The stock Bothan loadout: Incinerator and stealth field are both
        // primaries (channel 0); the field is the second one.
        let mut defs = WeaponDefs::default();
        let mut combat = Combat::default();
        for (i, (channel, base)) in [(0., "cannon"), (0., "invisibility"), (1., "dispenser")]
            .into_iter()
            .enumerate()
        {
            let id = DefId(i as u32);
            let fields = vec![
                ("base".into(), Js::Str(base.into())),
                ("channel".into(), Js::Num(channel)),
            ];
            defs.set(id, WeaponClass::new(Rc::new(JsObj { fields, def: None })));
            combat.weapons.push(Weapon::create(id, &defs, false));
        }
        assert_eq!(press_taker(&defs, &combat.weapons[1], 0), PressTaker::Ability);

        let mut unit = Unit { human: true, ..Unit::default() };
        combat.selected = [1., 0.];
        unit.intent.buttons = [1., 0.];
        unit.controls.pressed = vec![true, false];
        let (thrown, power, cloak, _) = mask_special_actions(&mut combat, &mut unit, &defs, false, &[]);
        assert_eq!((thrown, power, cloak), (false, None, true), "the press toggles the field");
        assert_eq!(unit.controls.pressed, [false, false], "the arsenal never sees the press");
        assert_eq!(unit.intent.buttons, [0., 0.]);

        // Switching to the field and pressing on the same tick toggles it too.
        combat.selected = [0., 0.];
        unit.intent.buttons = [1., 0.];
        unit.controls.pressed = vec![true, false];
        unit.intent.next_primary = true;
        let (_, _, cloak, _) = mask_special_actions(&mut combat, &mut unit, &defs, false, &[]);
        assert!(cloak, "switch and press in one tick still toggles");
        assert_eq!(unit.controls.pressed, [false, false]);

        // Only the other primary puts the field away, whatever the other trigger holds.
        for (selected, away) in [([1., 0.], false), ([1., 1.], false), ([0., 0.], true), ([0., 1.], true)] {
            combat.selected = selected;
            assert_eq!(stealth_field_put_away(&combat.weapons, combat.selected, &defs), away, "{selected:?}");
        }
        // A mod's class can carry a second field beside the one it inherits: either one takes the
        // press, and with either in hand the field is not put away.
        let second = combat.weapons[1].clone();
        combat.weapons.push(second);
        for (selected, away) in [([1., 0.], false), ([2., 0.], false), ([0., 0.], true)] {
            combat.selected = selected;
            assert_eq!(stealth_field_put_away(&combat.weapons, combat.selected, &defs), away, "{selected:?}");
            unit.intent.next_primary = false;
            unit.intent.buttons = [1., 0.];
            unit.controls.pressed = vec![true, false];
            let (_, _, cloak, _) = mask_special_actions(&mut combat, &mut unit, &defs, false, &[]);
            assert_eq!(cloak, !away, "{selected:?}");
        }
        // A soldier who carries no field has none to put away.
        combat.weapons.retain(|weapon| !stealth_field(defs.class(weapon.def)));
        combat.selected = [0., 0.];
        assert!(!stealth_field_put_away(&combat.weapons, combat.selected, &defs));
    }
}
