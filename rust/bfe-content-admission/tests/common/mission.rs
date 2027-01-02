//! Invented prepared missions for the catalog, shell and server tests.
use serde_json::{json, Value};
use std::{fs, path::Path};

pub fn write(game: &Path, map: &str, era: &str, mode: &str, script: &str) {
    let body = include_bytes!("../../../../tests/fixtures/mission-scripts/belfry.luac");
    let digest: String = bfe_content::dump::sha256(body).iter().map(|b| format!("{b:02x}")).collect();
    let file = format!("scripts/{digest}.luac");
    let manifest = format!("maps/{map}/scripts/{era}-{mode}.json");
    let scripts = json!([{"id": script, "name": script, "archive": "belfry.lvl",
        "file": file, "length": body.len(), "sha256": digest}]);
    fs::create_dir_all(game.join("scripts")).unwrap();
    fs::create_dir_all(game.join(&manifest).parent().unwrap()).unwrap();
    fs::write(game.join(file), body).unwrap();
    fs::write(game.join(&manifest), json!({"version": 1, "family": "swbf2", "map": map, "era": era,
        "mode": mode, "entry": script, "chunks": [script], "scripts": scripts}).to_string()).unwrap();
    let path = game.join(format!("maps/{map}/map.json"));
    let mut world: Value = fs::read(&path).ok().map(|bytes| serde_json::from_slice(&bytes).unwrap()).unwrap_or(json!({}));
    world["name"] = json!(map);
    world["family"] = json!("swbf2");
    world["missions"][script] = json!({"era": era, "mode": mode, "scriptManifest": manifest, "scripts": scripts});
    fs::write(path, world.to_string()).unwrap();
}
