//! What a mission asks of a script extension the original game can be run with.
//!
//! Battlefront Eternal never loads such an extension. A mission that uses one of its
//! functions without asking whether it is there loses what the call does, so the
//! recorder names it and the player is told before the battle.

use std::collections::BTreeSet;

/// The global table a script tests to learn whether the extension is there.
pub const TABLE: &str = "GameExt";

/// The documented functions the mission host does not serve, with what each is for.
/// A function leaves this list when the host serves it.
pub const FUNCTIONS: &[(&str, &str)] = &[
    ("GetCharacterWeapon", "reading a soldier's weapon"),
    ("SetCharacterWeapon", "changing a soldier's weapon"),
    ("GetWeaponAmmo", "reading a weapon's ammunition"),
    ("SetWeaponAmmo", "setting a weapon's ammunition"),
    ("RemoveUnitClass", "removing a class from the spawn menu"),
    ("SetInstanceProperty", "changing a placed object"),
    ("SetWorldKillBounds", "changing the map's outer limits"),
    ("GetWorldKillBounds", "reading the map's outer limits"),
    ("OnCharacterExitVehicle", "events when leaving a vehicle"),
    ("OnCharacterExitVehicleName", "events when leaving a vehicle"),
    ("OnCharacterExitVehicleTeam", "events when leaving a vehicle"),
    ("OnCharacterExitVehicleClass", "events when leaving a vehicle"),
    ("ReleaseCharacterExitVehicle", "events when leaving a vehicle"),
    ("SetLoadDisplayLevel", "its own loading screen"),
    ("GetMissionName", "reading the mission's name"),
    ("GetMetagameSaveSize", "large Galactic Conquest saves"),
    ("SetFogEnable", "changing the fog"),
    ("SetFogRange", "changing the fog"),
    ("HttpGet", "web requests"),
    ("HttpPut", "web requests"),
    ("HttpPost", "web requests"),
    ("HttpGetAsync", "web requests"),
    ("HttpPutAsync", "web requests"),
    ("HttpPostAsync", "web requests"),
];

/// Whether `name` is the extension's table or one of its functions.
pub(super) fn is_extension(name: &str) -> bool {
    name == TABLE || FUNCTIONS.iter().any(|(function, _)| *function == name)
}

/// What the named globals are for, each purpose once with the names it covers, in the
/// order of [`FUNCTIONS`].
pub(super) fn features(names: &BTreeSet<&str>) -> Vec<String> {
    let mut found: Vec<(&str, Vec<&str>)> = Vec::new();
    let table = (TABLE, "reading the extension's settings");
    for (name, purpose) in FUNCTIONS.iter().copied().chain([table]) {
        if !names.contains(name) {
            continue;
        }
        match found.last_mut().filter(|(last, _)| *last == purpose) {
            Some((_, covered)) => covered.push(name),
            None => found.push((purpose, vec![name])),
        }
    }
    found.iter().map(|(purpose, covered)| format!("{purpose} ({})", covered.join(", "))).collect()
}
