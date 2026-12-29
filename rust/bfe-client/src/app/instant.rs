//! Family selection for local Instant Action: each game's battles load from
//! its own prepared game data (a map the player has not prepared is not
//! offered; its loading would refuse it).
use bfe_family::GameFamily;
use bfe_shell::launch::PlannedBattle;
use std::{borrow::Cow, path::Path};

pub(crate) fn check(battle: PlannedBattle<'_>) -> Result<(), bfe_family::UnavailableFamily> {
    battle.family.require_available()
}

pub(crate) fn content_root(root: &Path, family: GameFamily) -> Cow<'_, Path> {
    match family {
        GameFamily::Swbf1 => Cow::Borrowed(root),
        GameFamily::Swbf2 => Cow::Owned(root.join(family.as_str()).join(".content")),
    }
}

/// The family's prepared folder the `planned` battle is played from: the enabled mod's that
/// offers the map, on the world its mission plays (docs/mods-internals.md), else the library's
/// under `root`. With no mod installed or "Classic only" on it is [`content_root`] itself. A root
/// composed for it is held from the moment it is composed for as long as the battle keeps the hold.
pub(crate) fn battle_root(root: &Path, planned: PlannedBattle<'_>) -> bfe_content::mods::HeldRoot {
    let PlannedBattle { family, map, era, mode } = planned;
    let mission = (family == GameFamily::Swbf2).then(|| bfe_content::mods::mission_id(map, era.unwrap_or("cw"), mode));
    let mods = super::settings::current_desktop_paths().user_data.join("mods");
    let chosen = bfe_content::mods::battle_content_root_held(&mods, root, family, map, mission.as_deref(), None);
    bfe_content::mods::HeldRoot { root: content_root(&chosen.root, family).into_owned(), hold: chosen.hold }
}
