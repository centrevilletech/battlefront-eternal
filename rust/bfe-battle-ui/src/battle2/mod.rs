//! Map admission selects one presentation for the lifetime of the battle.
mod end;
pub use end::EndShow;
mod playing;
mod screens;
mod space;
pub use screens::Screens;
mod paint;
pub use paint::{plane_unit, CAPTION_SCALE, TEXT_SCALE};
pub use playing::{ReticleStyle, FLAG_GOAL, FLAG_GOAL_SPACE, PLAIN_SCOPE, POST_CONTACT};
pub use space::{CHANGE_UNIT, ENTER_TURRET, ENTER_VEHICLE, SWITCH_SEATS};
pub mod tips;
pub use tips::{Hints, Tips};
mod state;
pub use state::*;
mod observation;
pub use observation::InfantrySample;

use bfe_family::GameFamily;

/// The closures may open the selected family's prepared assets or construct its controllers.
pub fn open_for_map<T>(
    family: GameFamily,
    classic: impl FnOnce() -> T,
    battlefront_ii: impl FnOnce() -> T,
) -> T {
    match family {
        GameFamily::Swbf1 => classic(),
        GameFamily::Swbf2 => battlefront_ii(),
    }
}

#[cfg(test)]
mod screens_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_only_opens_the_incoming_maps_screens() {
        assert_eq!(open_for_map(GameFamily::Swbf1, || 3, || panic!()), 3);
        assert_eq!(open_for_map(GameFamily::Swbf2, || panic!(), || 7), 7);
    }
}

#[cfg(test)]
mod layout_tests;
