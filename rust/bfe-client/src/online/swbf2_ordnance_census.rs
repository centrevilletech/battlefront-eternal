//! Every 2005 ordnance's drawn visual, mission by mission (`#[ignore]`).
//!
//! Walks the offered missions of the prepared 2005 content under `BFE_SWBF2_PREPARED`, loads each the
//! way a battle does, and for every round the battle can fire (bolts, beams, rockets, missiles, bombs,
//! grenades, mines, thrown items, emitters) prints what the client finds to draw it with: the model it
//! names, its laser texture, its trail or flight effect and its explosion effect. A round that names a
//! visual the client cannot find, or that has nothing at all to draw, is listed.
//!
//! `BFE_SWBF2_PREPARED=<path> cargo test -p bfe-client --lib online::swbf2_ordnance_census -- --ignored --nocapture`
//! (`CENSUS_MISSIONS=map:era:mode,...` narrows it.)

use crate::local::launch::Prepared;
use crate::online::particles;
use bfe_content::Value;
use bfe_content_native::loader::Loader;
use bfe_family::GameFamily;
use bfe_sim::abi::context::Context;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use bfe_sim::world::admit::{Bots, Options};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn missions(root: &Path) -> Vec<(String, String, String)> {
    if let Ok(list) = std::env::var("CENSUS_MISSIONS") {
        return list
            .split(',')
            .filter_map(|item| {
                let parts: Vec<&str> = item.trim().split(':').collect();
                (parts.len() == 3).then(|| (parts[0].into(), parts[1].into(), parts[2].into()))
            })
            .collect();
    }
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("missions.json")).unwrap_or_default()).unwrap_or_default();
    doc["missions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["map"].as_str()?.into(), m["era"].as_str()?.into(), m["mode"].as_str()?.into())))
        .collect()
}

fn text<'a>(def: &'a Value, key: &str) -> Option<&'a str> {
    def.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

#[derive(Default)]
struct Row {
    base: String,
    model: Option<(String, bool)>,
    laser: Option<(String, bool)>,
    trail: Option<(String, bool)>,
    explosion: Option<(String, bool)>,
    missions: Vec<String>,
}

fn cell(v: &Option<(String, bool)>) -> String {
    match v {
        None => "-".into(),
        Some((name, true)) => name.clone(),
        Some((name, false)) => format!("{name}(MISSING)"),
    }
}

#[test]
#[ignore]
fn swbf2_ordnance_visual_census() {
    let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED names the prepared 2005 .content folder"));
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    let mut loaded = 0;
    for (map, era, mode) in missions(&root) {
        let id = format!("{map}:{era}:{mode}");
        let selection = MissionSelection { family: GameFamily::Swbf2, map: map.clone(), era: era.clone(), mode: mode.clone(), seed: 7 };
        let side = if era == "cw" { "rep" } else { "all" };
        let options = Options {
            family: GameFamily::Swbf2,
            map: map.clone(),
            side: side.into(),
            mode: mode.clone(),
            seed: 7,
            heroes: true,
            bots: Bots::read("classic", "medium", "full"),
            ..Default::default()
        };
        let preferences = MissionPreferences { bots_per_team: Some(0), direct_spawn: false, ..Default::default() };
        let journal = match Prepared::developer_mission_in(Context::new(), &root, &options, &selection, preferences) {
            Ok((_, journal)) => journal,
            Err(e) => {
                println!("MISSION_FAILED\t{id}\tadmission: {e}");
                continue;
            }
        };
        let mut content = match Loader::detect(&root).load_scripted_mission(&selection.map, &journal.resources.query, &journal.resources.mission_json) {
            Ok(content) => content,
            Err(e) => {
                println!("MISSION_FAILED\t{id}\tload: {e}");
                continue;
            }
        };
        let prepared = match particles::Prepared::new(&mut content) {
            Ok(p) => p,
            Err(e) => {
                println!("MISSION_FAILED\t{id}\tparticles: {e}");
                continue;
            }
        };
        loaded += 1;
        let handles: Vec<String> = content.effects.iter().find(|(n, _)| n == "battle").map(|(_, e)| e.handles.iter().map(|(n, _)| n.clone()).collect()).unwrap_or_default();
        let effect = |name: &str| (name.to_string(), handles.iter().any(|n| n == name));
        let model = |name: &str| {
            let prefix = format!("{name}/");
            (name.to_string(), content.content.weapon_models.get(name).is_some() || content.models.iter().any(|m| m.name.starts_with(&prefix)))
        };
        let defs = content.defs().expect("defs");
        for (_, def) in &defs.registry.combat {
            let name = text(def, "class").or_else(|| text(def, "name")).unwrap_or("?").to_string();
            let row = rows.entry(name).or_default();
            if row.missions.is_empty() {
                row.base = text(def, "base").unwrap_or("?").into();
                row.model = text(def, "GeometryName").map(model);
                row.laser = text(def, "LaserTexture").map(|t| (t.to_string(), prepared.textures.contains_key(t)));
                row.trail = text(def, "TrailEffect").or_else(|| text(def, "OrdnanceEffect")).map(effect);
                row.explosion = text(def, "Effect").map(effect);
            }
            row.missions.push(id.clone());
        }
    }
    println!("ORDNANCE\tbase\tmodel\tlaser\ttrail\texplosion\tmissions");
    let mut nothing = Vec::new();
    let mut missing = Vec::new();
    for (name, row) in &rows {
        println!("ORDNANCE\t{name}\t{}\t{}\t{}\t{}\t{}\t{}", row.base, cell(&row.model), cell(&row.laser), cell(&row.trail), cell(&row.explosion), row.missions.len());
        let drawn = |v: &Option<(String, bool)>| v.as_ref().is_some_and(|(_, found)| *found);
        // An explosion class draws its effect; a beam and an arc emitter draw their own geometry.
        let own_geometry = matches!(row.base.as_str(), "beam" | "emitter" | "explosion");
        if !drawn(&row.model) && !drawn(&row.laser) && !drawn(&row.trail) && !(own_geometry && (row.base != "explosion" || drawn(&row.explosion))) {
            nothing.push(format!("{name} ({})", row.base));
        }
        for (what, v) in [("model", &row.model), ("laser", &row.laser), ("trail", &row.trail), ("explosion", &row.explosion)] {
            if let Some((visual, false)) = v {
                missing.push(format!("{name} {what} {visual}"));
            }
        }
    }
    println!("CENSUS missions_loaded={loaded} ordnance={} draws_nothing={} visuals_missing={}", rows.len(), nothing.len(), missing.len());
    for n in &nothing {
        println!("DRAWS_NOTHING\t{n}");
    }
    for m in &missing {
        println!("VISUAL_MISSING\t{m}");
    }
    assert!(loaded > 0, "no mission loaded");
}

/// The draw batch each particle definition of an effect gets in a mission (`CENSUS_EFFECT`, default the
/// bombs' trail), mission by mission (`CENSUS_MISSIONS`).
#[test]
#[ignore]
fn swbf2_effect_batches_census() {
    let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED names the prepared 2005 .content folder"));
    let wanted = std::env::var("CENSUS_EFFECT").unwrap_or_else(|_| "com_sfx_protontorpedo".into());
    for (map, era, mode) in missions(&root) {
        let selection = MissionSelection { family: GameFamily::Swbf2, map: map.clone(), era: era.clone(), mode: mode.clone(), seed: 7 };
        let options = Options { family: GameFamily::Swbf2, map: map.clone(), side: if era == "cw" { "rep" } else { "all" }.into(), mode: mode.clone(), seed: 7, ..Default::default() };
        let Ok((_, journal)) = Prepared::developer_mission_in(Context::new(), &root, &options, &selection, MissionPreferences { bots_per_team: Some(0), ..Default::default() }) else { continue };
        let Ok(mut content) = Loader::detect(&root).load_scripted_mission(&selection.map, &journal.resources.query, &journal.resources.mission_json) else { continue };
        let Ok(prepared) = particles::Prepared::new(&mut content) else { continue };
        let Some((_, library)) = content.effects.iter().find(|(n, _)| n == "battle") else { continue };
        let Some(&(_, group)) = library.handles.iter().find(|(n, _)| *n == wanted) else {
            println!("BATCH {map}:{era}:{mode} {wanted} absent");
            continue;
        };
        let defs: Vec<usize> = library.descriptor["groups"][group].as_array().into_iter().flatten().filter_map(|d| d.as_f64()).map(|d| d as usize).collect();
        for d in defs {
            let def = &library.descriptor["definitions"][d];
            println!(
                "BATCH {map}:{era}:{mode} {wanted} def={d} name={} type={} blend={} texture={} gpu={} batch={:?} texture_loaded={}",
                def["name"], def["geometry"]["type"], def["geometry"]["blend"], def["geometry"]["texture"], def["gpu"],
                prepared.effect_batches.get(d).copied().flatten(),
                def["geometry"]["texture"].as_str().is_some_and(|t| prepared.textures.contains_key(t))
            );
        }
    }
}
