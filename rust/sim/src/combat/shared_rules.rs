//! Rules the battle and the player's own prediction both ask, kept once: when a
//! soldier's guns are held, when his fire ends a sprint, when a zoom ends, and
//! when a press waits for the gun. Each side reads its own inputs (the battle
//! its unit and controls, the prediction its command words) and hands them
//! here; what a press goes to is `units::infantry::press_taker`.
use crate::gen::{Air, Weapon};

/// Whether an air state holds a soldier's guns: any but the jet, and in a 2005
/// battle (`allow_jump_fall`) a jump or a fall neither.
pub(crate) fn air_holds_guns(air: Option<Air>, allow_jump_fall: bool) -> bool {
    air.is_some_and(|air| if allow_jump_fall { !matches!(air, Air::Jet | Air::Jump | Air::Fall) } else { air != Air::Jet })
}

/// Whether a soldier's guns are held this tick: an air state that holds them, a
/// dive, a lock, a roll (or his movement's refusal to fire), crawling prone (lying
/// prone with the stick pushed), or a gun under water.
pub(crate) fn guns_held(air_held: bool, dive: bool, lock: f64, rolled: bool, prone: bool, stick: f64, underwater: bool) -> bool {
    air_held || dive || lock > 0.0 || rolled || (prone && stick > 0.1) || underwater
}

/// Whether a weapon of the arsenal is still busy with a shot, a throw or a charge.
pub(crate) fn weapons_busy(weapons: &[Weapon]) -> bool {
    weapons.iter().any(|w| w.busy() || w.charging)
}

/// Whether a 2005 player's fire ends his sprint this tick: a trigger held or
/// pressed on either channel, or a weapon still busy (`weapons_busy`).
pub(crate) fn fire_ends_sprint(held: [bool; 2], pressed: [bool; 2], busy: bool) -> bool {
    held[0] || held[1] || pressed[0] || pressed[1] || busy
}

/// Whether a weapon's zoom ends (or a zoom press is refused) this tick: in the
/// air out of the jet, diving, rolled up or refused fire, or the gun in hand
/// reloading.
pub(crate) fn zoom_ends(airborne: bool, dive: bool, refused: bool, reloading: bool) -> bool {
    airborne || dive || refused || reloading
}

/// Whether a 2005 player's press waits after this tick: pressed, its button
/// still down, and nothing spent it or took it (an ability, a flown droid, a
/// detonation, a shield).
pub(crate) fn press_waits(pressed: bool, down: bool, spent: bool, taken: bool) -> bool {
    pressed && down && !spent && !taken
}

/// Whether a waiting press is the tick's press again: while its button stays down.
pub(crate) fn pressed_again(waiting: bool, down: bool) -> bool {
    waiting && down
}
