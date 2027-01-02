//! The Battlefront II mission catalog in an owned library.
use bfe_family::swbf2::{mission_on_hold, Entry};
use serde_json::Value;
use std::path::Path;

use bfe_content::files::{read_file, DirFiles, Files};
use bfe_family::GameFamily;
use bfe_sim::world::admit::mission::MissionSelection;

#[derive(Default)]
pub struct Lists {
    pub instant: Vec<String>,
    pub hosted: Vec<String>,
}

fn selection(entry: &Entry) -> MissionSelection {
    MissionSelection {
        family: GameFamily::Swbf2, map: entry.map.clone(), era: entry.played_era().into(),
        mode: entry.mode.clone(), seed: 1,
    }
}

fn catalog(root: &Path) -> Result<Option<Vec<Value>>, String> {
    let path = root.join("missions.json");
    let bytes = match read_file(&path, 16 * 1024 * 1024) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    #[derive(serde::Deserialize)]
    struct Catalog { missions: Vec<Value> }
    serde_json::from_slice::<Catalog>(&bytes).map(|c| Some(c.missions))
        .map_err(|e| format!("invalid {}: {e}", path.display()))
}

// A shell overlay and a mod may omit unchanged manifests and script
// bodies. A corrupt replacement must never silently select a stock file.
struct MenuFiles {
    overlay: DirFiles,
    library: DirFiles,
}

impl Files for MenuFiles {
    fn read(&self, path: &str) -> Option<std::rc::Rc<[u8]>> {
        self.overlay.read(path).or_else(|| {
            if self.overlay.root == self.library.root || !matches!(self.overlay.root.join(path).try_exists(), Ok(false)) {
                return None;
            }
            self.library.read(path)
        })
    }
}

impl MenuFiles {
    fn new(root: &Path, library: &Path) -> Self {
        Self {
            overlay: DirFiles::from_resolved_root(root, GameFamily::Swbf2),
            library: DirFiles::from_resolved_root(library, GameFamily::Swbf2),
        }
    }
}

/// Check each chain once for both lists, before making it selectable.
pub fn lists(root: &Path, library: &Path) -> Option<Lists> {
    let rows = catalog(root).unwrap_or_else(|_| Some(Vec::new()))?;
    let mut lists = Lists::default();
    let files = MenuFiles::new(root, library);
    for row in rows {
        if bfe_content::mods_overlay::work_stopped() {
            return None;
        }
        let Some(id) = playable_id(&row) else { continue };
        let entry = Entry::parse_complete(&id)?;
        let Ok(script) = selection(&entry).verify_manifest(&files, None) else { continue };
        if row.get("script").is_some_and(|name| name != &script) {
            continue;
        }
        if row["online"] == true {
            lists.hosted.push(id.clone());
        }
        if row.get("singleplayer").is_none_or(|v| v == true) {
            lists.instant.push(id);
        }
    }
    Some(lists)
}

/// A pre-catalog library still needs the matching script for each offered mode.
pub fn legacy_lists(root: &Path, library: &Path, ids: impl Iterator<Item = String>) -> Lists {
    let files = MenuFiles::new(root, library);
    let instant: Vec<_> = ids.filter(|id| {
        !mission_on_hold(id) && Entry::parse_complete(id).is_some_and(|entry| {
            selection(&entry).verify_manifest(&files, None).is_ok()
        })
    }).collect();
    Lists { hosted: instant.clone(), instant }
}

/// Instant Action missions, in the order of the game's mission list.
pub fn playable(root: &Path) -> Option<Vec<String>> {
    lists(root, root).map(|lists| lists.instant)
}

/// Validate a hosted selection against the actual composed map. Older
/// libraries without a catalog still need their complete script chains.
/// Only a deliberately unscripted test fixture can use generic admission.
pub fn hosted(root: &Path, files: &dyn Files, entry: &Entry) -> Result<bool, String> {
    let id = entry.format();
    if mission_on_hold(&id) { return Err(format!("{id} is on hold")); }
    let rows = catalog(root)?;
    let listed = if let Some(rows) = &rows {
        let row = rows.iter().find(|row| row["id"] == id)
            .ok_or_else(|| format!("{id} is absent from missions.json"))?;
        if row["online"] != true { return Err(format!("{id} is not listed for multiplayer")); }
        if playable_id(row).is_none() { return Err(format!("{id} is not prepared")); }
        Some(row)
    } else { None };
    let path = format!("maps/{}/map.json", entry.map);
    let bytes = files.read(&path).ok_or_else(|| format!("missing {path}"))?;
    let map: Value = serde_json::from_slice(&bytes).map_err(|e| format!("invalid {path}: {e}"))?;
    if listed.is_none() && map["missions"].as_object().is_some_and(|missions| {
        missions.len() == 1 && missions.values().all(|m| {
            m["legacyFixture"] == true && m["mode"] == entry.mode && m["era"] == entry.played_era()
                && m.get("scripts").is_none() && m.get("scriptManifest").is_none()
        })
    })
    {
        return Ok(false);
    }
    let script = selection(entry).verify_manifest(files, Some(&map)).map_err(|e| format!("{id}: {e}"))?;
    if listed.and_then(|row| row.get("script")).is_some_and(|name| name != &script) {
        return Err(format!("{id} script {script} does not match missions.json"));
    }
    Ok(true)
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
#[path = "../tests/common/mission.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multiplayer_only_entries_do_not_leak_into_instant_action() {
        let root = std::env::temp_dir().join(format!("bfe-online-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        fixture::write(&root, "loom", "k", "spin", "loomk_spin");
        let id = "swbf2/loom:k:spin";
        let row = json!({"id": id, "prepared": true, "online": true, "singleplayer": false,
            "map": "loom", "era": "k", "mode": "spin", "script": "loomk_spin"});
        std::fs::write(root.join("missions.json"), json!({"missions": [row]}).to_string()).unwrap();
        let choices = lists(&root, &root).unwrap();
        assert!(choices.instant.is_empty());
        assert_eq!(choices.hosted, [id]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_catalog_flag_cannot_replace_the_mission_entry() {
        let root = std::env::temp_dir().join(format!("bfe-manifest-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let id = "swbf2/loom:cw:spin";
        let row = json!({"id": id, "prepared": true, "online": true, "map": "loom",
            "era": "cw", "mode": "spin", "script": "loomc_spin"});
        std::fs::write(root.join("missions.json"), json!({"missions": [row]}).to_string()).unwrap();
        let check = |available: bool| {
            let lists = lists(&root, &root).unwrap();
            assert_eq!(lists.instant == [id], available);
            assert_eq!(lists.hosted, lists.instant);
        };
        check(false);
        fixture::write(&root, "loom", "cw", "spin", "other");
        check(false);
        fixture::write(&root, "loom", "cw", "spin", "loomc_spin");
        check(true);
        let overlay = root.join("overlay");
        std::fs::create_dir_all(overlay.join("maps/loom/scripts")).unwrap();
        std::fs::copy(root.join("missions.json"), overlay.join("missions.json")).unwrap();
        assert_eq!(lists(&overlay, &root).unwrap().hosted, [id]);
        std::fs::write(overlay.join("maps/loom/scripts/cw-spin.json"), "{}").unwrap();
        assert!(lists(&overlay, &root).unwrap().hosted.is_empty());
        let path = root.join("maps/loom/scripts/cw-spin.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest["scripts"][0]["error"] = json!("entry unavailable");
        std::fs::write(&path, manifest.to_string()).unwrap();
        check(false);
        std::fs::write(path, "{").unwrap();
        check(false);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn split_world_missions_keep_authored_entries_in_menu_and_host_validation() {
        let root = std::env::temp_dir().join(format!("bfe-split-world-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let campaign = "swbf2/spa2:cw:c";
        let assault = "swbf2/spa2c:cw:ass";
        fixture::write(&root, "spa2", "cw", "c", "spa2c_c");
        fixture::write(&root, "spa2c", "cw", "ass", "spa2c_ass");
        std::fs::write(root.join("missions.json"), json!({"version": 2, "missions": [
            {"id":campaign, "map":"spa2", "era":"cw", "mode":"c", "script":"spa2c_c",
             "prepared":true, "online":false},
            {"id":assault, "map":"spa2c", "era":"cw", "mode":"ass", "script":"spa2c_ass",
             "prepared":true, "online":true}
        ]}).to_string()).unwrap();
        let choices = lists(&root, &root).unwrap();
        assert_eq!(choices.instant, [campaign, assault]);
        assert_eq!(choices.hosted, [assault]);
        let host = |id| hosted(&root, &DirFiles::from_resolved_root(&root, GameFamily::Swbf2),
                               &Entry::parse_complete(id).unwrap());
        assert!(host(campaign).is_err());
        assert_eq!(host(assault), Ok(true));
        std::fs::copy(root.join("maps/spa2/scripts/cw-c.json"),
                      root.join("maps/spa2c/scripts/cw-ass.json")).unwrap();
        let choices = lists(&root, &root).unwrap();
        assert_eq!(choices.instant, [campaign]);
        assert!(choices.hosted.is_empty());
        assert!(host(assault).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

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
