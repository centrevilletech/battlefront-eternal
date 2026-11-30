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

/// The family's prepared folder a battle on `map` is played from: the enabled mod's that
/// offers the map (docs/mods-internals.md), else the library's under `root`. With no mod installed
/// or "Classic only" on it is [`content_root`] itself.
pub(crate) fn battle_root(root: &Path, family: GameFamily, map: &str) -> std::path::PathBuf {
    let mods = super::settings::current_desktop_paths().user_data.join("mods");
    let chosen = bfe_content::mods::battle_content_root(&mods, root, family, map, None);
    content_root(&chosen, family).into_owned()
}
