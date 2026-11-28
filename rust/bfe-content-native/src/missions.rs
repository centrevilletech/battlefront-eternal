//! The Battlefront II mission catalog in an owned library.
use bfe_family::swbf2::{mission_on_hold, Entry};
use serde_json::Value;
use std::path::Path;

/// Prepared missions this release can play, in the order of the game's mission list.
pub fn playable(root: &Path) -> Option<Vec<String>> {
    let bytes = std::fs::read(root.join("missions.json")).ok()?;
    let catalog: Value = serde_json::from_slice(&bytes).ok()?;
    Some(
        catalog
            .get("missions")?
            .as_array()?
            .iter()
            .filter_map(playable_id)
            .collect(),
    )
}

fn playable_id(row: &Value) -> Option<String> {
    let id = row.get("id")?.as_str()?;
    let entry = Entry::parse_complete(id)?;
    if mission_on_hold(id) {
        return None;
    }
    let ready = match row.get("prepared") {
        // This field describes the installed data. The plays and drawn fields in an
        // older full catalog described the program that originally prepared it.
        Some(value) => {
            value.as_bool()?
                && row.get("map")?.as_str()? == entry.map
                && row.get("era")?.as_str()? == entry.era.as_deref().unwrap_or("")
                && row.get("mode")?.as_str()? == entry.mode
                && !row.get("script")?.as_str()?.is_empty()
        }
        None => {
            row.get("plays").and_then(Value::as_bool) == Some(true)
                && row.get("drawn").and_then(Value::as_bool) != Some(false)
        }
    };
    ready.then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_prepared_mission_uses_this_releases_rules() {
        let id = "swbf2/loom:cw:spin";
        let mut row = json!({"id": id, "prepared": true, "map": "loom", "era": "cw",
            "mode": "spin", "script": "loomc_spin", "plays": false, "drawn": false});
        assert_eq!(playable_id(&row).as_deref(), Some(id));
        row["prepared"] = Value::Bool(false);
        row["plays"] = Value::Bool(true);
        assert_eq!(playable_id(&row), None);
        row["prepared"] = Value::Bool(true);
        row["map"] = json!("reed");
        assert_eq!(playable_id(&row), None);
    }
}
