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
