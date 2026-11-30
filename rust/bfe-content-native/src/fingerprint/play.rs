//! The 2004 play digest: the released fingerprint's files, read without what
//! only names, draws or records where a file came from.
//!
//! The released fingerprint (`hash`) stays as it is, so released clients and
//! servers keep agreeing. It hashes whole files, and some of them carry text
//! in the copy's language and the checksums of the archives they were
//! prepared from. A copy sold in another language reads its shared archive
//! from its own language folder (`Common/FRE/common.lvl`, whose pictures and
//! text are French), so its fingerprint differs from an English copy's even
//! where every number the battle plays with is the same, and such a player
//! could never join.
//!
//! The play digest reads the same files, and leaves out:
//! - the archive records (`source`, `shared`, `sources`): which archive a
//!   file was prepared from and its checksum, never read by a battle;
//! - names and labels (`label`, `displayName`), and the shared file's text,
//!   fonts and pictures;
//! - the bots' name lists' words, keeping how many there are (drawing a name
//!   draws from the battle's random numbers);
//! - a world's and an army's lighting, sky colours, foliage and pictures.
//!
//! Everything else counts, as in the released fingerprint: units, weapons,
//! vehicles, collision, props, routes, scripts, the bots' settings, the
//! shared animations. A battle is simulated from exactly the same numbers on
//! both ends or the join is refused.
use super::{animation_bytes, digest, manifest_with, parsed, serialize, vehicle_bytes, without_keys};
use bfe_content::{files::Files, Value};
use std::rc::Rc;

/// What a 2004 play digest starts with; the number is its definition's revision.
pub const PREFIX: &str = "bfe-play1-sha256-";

/// Text and names, at any depth of any prepared JSON the digest reads.
const NAMES: [&str; 2] = ["label", "displayName"];
/// The archive records of the AI files.
const RECORDS: [&str; 3] = ["source", "shared", "sources"];
/// What the shared file holds only to draw and write.
const COMMON_PRESENTATION: [&str; 5] = ["strings", "fonts", "textures", "rasterHud", "holograms"];
/// What a world holds only to draw: no part of the battle reads these.
const WORLD_PRESENTATION: [&str; 10] = [
    "textures", "lighting", "lumi", "atmosphere", "weather", "minimap", "hologram", "foliage", "treeCanopies", "lightRegions",
];

/// The parts of the battle a digest's files belong to, as a player is told
/// which one differs: (key, files, the words).
pub const PARTS: [(&str, &str); 5] = [
    ("world", "maps"),
    ("armies", "units and weapons"),
    ("vehicles", "vehicles"),
    ("bots", "bots"),
    ("shared", "animations"),
];

fn part(path: &str) -> &'static str {
    if path.starts_with("/common/") {
        "shared"
    } else if path.ends_with("/ai.json") || path.contains("/ai-") {
        "bots"
    } else if path.starts_with("/sides/") {
        "armies"
    } else if path.contains("/vehicles/") {
        "vehicles"
    } else {
        "world"
    }
}

/// `value` with every string in it blank, arrays keeping their length.
fn blank(value: &Value) -> Value {
    match value {
        Value::String(_) => Value::str(""),
        Value::Array(items) => Value::Array(Rc::new(items.iter().map(blank).collect())),
        Value::Object(object) => Value::Object(Rc::new(bfe_content::value::Object::from_written(
            object.entries().map(|(key, v)| (Rc::from(key), blank(v))).collect(),
        ))),
        other => other.clone(),
    }
}

/// A prepared 2004 JSON file as the play digest reads it.
fn view(path: &str, value: &Value) -> Value {
    let value = without_keys(value, &NAMES, true);
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "ai.json" | "ai-nav.json" => without_keys(&value, &RECORDS, false),
        "ai-mission.json" => {
            let value = without_keys(&value, &RECORDS, false);
            match (value.as_object(), value.get("names")) {
                (Some(object), Some(names)) => {
                    let mut object = object.clone();
                    object.set(Rc::from("names"), blank(names));
                    Value::Object(Rc::new(object))
                }
                _ => value,
            }
        }
        "common.json" if path == "/common/common.json" => without_keys(&value, &COMMON_PRESENTATION, false),
        "map.json" => without_keys(&value, &WORLD_PRESENTATION, false),
        "units.json" | "vehicles.json" => without_keys(&value, &["textures"], false),
        _ => value,
    }
}

/// The bytes the play digest hashes for a file (`vehicles`: the battle's vehicle pack).
fn play_bytes(path: &str, vehicles: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
    if path == "/common/anims.json" {
        return animation_bytes(bytes);
    }
    if !path.ends_with(".json") {
        return Ok(bytes.to_vec());
    }
    let value = view(path, &parsed(bytes)?);
    let text = serialize(&value)?;
    if path == vehicles { vehicle_bytes(&text) } else { Ok(text) }
}

/// The play manifest of a 2004 battle's query: the released manifest's rows,
/// each file read as `play_bytes` reads it.
pub fn manifest(files: &dyn Files, query: &str) -> Result<Vec<(String, Option<String>)>, String> {
    manifest_with(files, query, &play_bytes)
}

/// The play digest of a 2004 battle's query over a prepared folder.
pub fn hash(files: &dyn Files, query: &str) -> Result<String, String> {
    Ok(of(&manifest(files, query)?)?.0)
}

/// A play digest and its parts (`PARTS`' keys, each the first 12 hex digits of its rows'
/// digest), from a play manifest.
pub fn of(rows: &[(String, Option<String>)]) -> Result<(String, Vec<(&'static str, String)>), String> {
    let whole = serde_json::to_vec(rows).map_err(|e| e.to_string())?;
    let parts = PARTS
        .iter()
        .map(|(key, _)| {
            let mine: Vec<_> = rows.iter().filter(|(path, _)| part(path) == *key).collect();
            let bytes = serde_json::to_vec(&mine).map_err(|e| e.to_string())?;
            Ok((*key, digest(&bytes)[..12].to_string()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((format!("{PREFIX}{}", digest(&whole)), parts))
}

/// The digest and its parts as a hello carries them: `{"digest": ..., "parts": {...}}`.
pub fn hello_field(files: &dyn Files, query: &str) -> Result<serde_json::Value, String> {
    let (whole, parts) = of(&manifest(files, query)?)?;
    let parts: serde_json::Map<String, serde_json::Value> =
        parts.into_iter().map(|(k, v)| (k.to_string(), serde_json::Value::String(v))).collect();
    Ok(serde_json::json!({ "digest": whole, "parts": parts }))
}

/// The words for the parts whose digests differ between a server's and a client's
/// (`theirs`, a hello's `parts`); empty when none can be told.
pub fn differing(ours: &serde_json::Value, theirs: Option<&serde_json::Value>) -> Vec<&'static str> {
    let Some(theirs) = theirs.and_then(serde_json::Value::as_object) else { return Vec::new() };
    PARTS
        .iter()
        .filter(|(key, _)| match (ours.get(*key).and_then(|v| v.as_str()), theirs.get(*key).and_then(|v| v.as_str())) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        })
        .map(|(_, words)| *words)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::files::MemFiles;

    const QUERY: &str = "?map=dune&side=blue";

    /// An invented 2004 battle prepared from an English copy: every file the
    /// fingerprint reads, carrying names, text, archive records and pictures as
    /// a prepared copy's do.
    fn english() -> MemFiles {
        let mut files = MemFiles::default();
        for (path, text) in [
            ("maps/dune/map.json", r#"{"name":"dune","mission":{"name":"dune_b","sides":["blue","red"]},
                "spawns":[{"post":"cp1","at":[1,2,3]}],"commandPosts":[{"name":"cp1","displayName":"Harbour","radius":8}],
                "textures":["sand"],"lighting":{"sun":[1,1,1]},"weather":{"rain":0},"foliage":{"grass":2}}"#),
            ("common/common.json", r#"{"strings":{"hud.ammo":"Ammo"},"fonts":{"small":12},"textures":["banner_win_eng"],
                "rasterHud":{"mask":"map_mask-a07a-4x.webp"},"holograms":{"icon":[1]},"cameraMotions":{"shake":[0.5]}}"#),
            ("sides/blue/units.json", r#"{"units":{"blue_soldier":{"label":"Soldier","displayName":"Blue Soldier","health":300,
                "weapons":[{"class":"blue_rifle","label":"Rifle","displayName":"Blaster Rifle"}]}},"textures":["blue_skin"]}"#),
            ("sides/blue/weapons.json", r#"{"models":{"blue_rifle":"rifle"},"firePoints":{"blue_rifle":[0,0.1,0.5]}}"#),
            ("sides/blue/ai.json", r#"{"schema":1,"source":{"path":"SIDE/blue.lvl","bytes":10,"sha256":"aa"},
                "shared":[{"path":"Common/ENG/common.lvl","bytes":20,"sha256":"bb"}],"classes":{"blue_soldier":{"label":"Soldier","MaxSpeed":6.5}}}"#),
            ("sides/red/units.json", r#"{"units":{"red_soldier":{"label":"Raider","health":280}}}"#),
            ("maps/dune/ai-nav.json", r#"{"schema":1,"source":{"path":"DUN/dune.lvl","bytes":30,"sha256":"cc"},"graph":{"hubs":[[0,0,0]]}}"#),
            ("maps/dune/ai-mission.json", r#"{"schema":1,"sources":{"Common/ENG/common.lvl":"bb","core.lvl":"dd"},"mission":"dune_b",
                "names":{"0":{"first":["Ann","Bo"],"last":["Cole"]},"local":"Dune"},"posts":[{"name":"cp1","values":{"atk":[1,2]}}]}"#),
            ("maps/dune/vehicles/vehicles.json", r#"{"version":1,"classes":{"skiff":{"base":"hover","label":"Skiff","speed":12}},"textures":["skiff"]}"#),
            ("maps/dune/props.json", r#"{"instances":[{"class":"crate","label":"Crate","at":[4,0,4]}]}"#),
        ] {
            files.insert(path, text.as_bytes().to_vec());
        }
        files.insert("maps/dune/collision.bin", vec![1, 2, 3, 4]);
        files.insert("common/anims.bin", vec![5, 6, 7, 8]);
        files
    }

    fn with(mut files: MemFiles, path: &str, text: &str) -> MemFiles {
        files.insert(path, text.as_bytes().to_vec());
        files
    }

    /// The same battle prepared from a copy sold in French: its shared archive
    /// read from Common/FRE (other checksums, French text and pictures), its
    /// names in French, the same numbers everywhere.
    fn french() -> MemFiles {
        let files = with(english(), "common/common.json", r#"{"strings":{"hud.ammo":"Munitions"},"fonts":{"small":12,"accents":1},
            "textures":["banner_win_fre"],"rasterHud":{"mask":"map_mask-5fd3-4x.webp"},"holograms":{"icon":[1,2]},"cameraMotions":{"shake":[0.5]}}"#);
        let files = with(files, "sides/blue/units.json", r#"{"units":{"blue_soldier":{"label":"Soldat","displayName":"Soldat bleu","health":300,
            "weapons":[{"class":"blue_rifle","label":"Fusil","displayName":"Fusil blaster"}]}},"textures":["blue_skin","blue_skin_fre"]}"#);
        let files = with(files, "sides/blue/ai.json", r#"{"schema":1,"source":{"path":"SIDE/blue.lvl","bytes":11,"sha256":"a1"},
            "shared":[{"path":"Common/ENG/common.lvl","bytes":21,"sha256":"b1"}],"classes":{"blue_soldier":{"label":"Soldat","MaxSpeed":6.5}}}"#);
        let files = with(files, "sides/red/units.json", r#"{"units":{"red_soldier":{"label":"Pillard","health":280}}}"#);
        let files = with(files, "maps/dune/ai-nav.json", r#"{"schema":1,"source":{"path":"DUN/dune.lvl","bytes":31,"sha256":"c1"},"graph":{"hubs":[[0,0,0]]}}"#);
        let files = with(files, "maps/dune/ai-mission.json", r#"{"schema":1,"sources":{"Common/ENG/common.lvl":"b1","core.lvl":"d1"},"mission":"dune_b",
            "names":{"0":{"first":["Anne","Bob"],"last":["Colette"]},"local":"Dune FR"},"posts":[{"name":"cp1","values":{"atk":[1,2]}}]}"#);
        let files = with(files, "maps/dune/vehicles/vehicles.json", r#"{"version":1,"classes":{"skiff":{"base":"hover","label":"Esquif","speed":12}},"textures":["skiff_fr"]}"#);
        let files = with(files, "maps/dune/props.json", r#"{"instances":[{"class":"crate","label":"Caisse","at":[4,0,4]}]}"#);
        with(files, "maps/dune/map.json", r#"{"name":"dune","mission":{"name":"dune_b","sides":["blue","red"]},
            "spawns":[{"post":"cp1","at":[1,2,3]}],"commandPosts":[{"name":"cp1","displayName":"Port","radius":8}],
            "textures":["sand_fr"],"lighting":{"sun":[1,1,0.9]},"weather":{"rain":1},"foliage":{"grass":3}}"#)
    }

    // The released fingerprint refuses a French copy of the same battle; the play digest admits it.
    #[test]
    fn a_copy_in_another_language_plays_the_same_digest() {
        assert_ne!(super::super::hash(&french(), QUERY).unwrap(), super::super::hash(&english(), QUERY).unwrap());
        assert_eq!(hash(&french(), QUERY).unwrap(), hash(&english(), QUERY).unwrap());
        assert!(hash(&english(), QUERY).unwrap().starts_with(PREFIX));
        let (_, en) = of(&manifest(&english(), QUERY).unwrap()).unwrap();
        let (_, fr) = of(&manifest(&french(), QUERY).unwrap()).unwrap();
        assert_eq!(en, fr);
    }

    // What the battle is simulated from still counts, and the part it belongs to is the one that differs.
    #[test]
    fn what_the_battle_plays_still_counts_and_names_its_part() {
        let base = hello_field(&english(), QUERY).unwrap();
        for (path, text, part) in [
            ("sides/blue/units.json", r#"{"units":{"blue_soldier":{"label":"Soldier","displayName":"Blue Soldier","health":310,
                "weapons":[{"class":"blue_rifle"}]}},"textures":["blue_skin"]}"#, "armies"),
            ("sides/blue/weapons.json", r#"{"models":{"blue_rifle":"rifle"},"firePoints":{"blue_rifle":[0,0.1,0.6]}}"#, "armies"),
            ("sides/blue/ai.json", r#"{"schema":1,"classes":{"blue_soldier":{"label":"Soldier","MaxSpeed":7}}}"#, "bots"),
            ("maps/dune/ai-nav.json", r#"{"schema":1,"graph":{"hubs":[[0,0,1]]}}"#, "bots"),
            // One name fewer: drawing names draws from the battle's random numbers.
            ("maps/dune/ai-mission.json", r#"{"schema":1,"mission":"dune_b","names":{"0":{"first":["Ann"],"last":["Cole"]},"local":"Dune"},
                "posts":[{"name":"cp1","values":{"atk":[1,2]}}]}"#, "bots"),
            ("maps/dune/vehicles/vehicles.json", r#"{"version":1,"classes":{"skiff":{"base":"hover","speed":13}}}"#, "vehicles"),
            ("maps/dune/props.json", r#"{"instances":[{"class":"crate","at":[4,0,5]}]}"#, "world"),
            ("maps/dune/map.json", r#"{"name":"dune","mission":{"name":"dune_b","sides":["blue","red"]},
                "spawns":[{"post":"cp1","at":[1,2,4]}],"commandPosts":[{"name":"cp1","radius":8}]}"#, "world"),
            ("common/common.json", r#"{"cameraMotions":{"shake":[0.6]}}"#, "shared"),
        ] {
            let changed = hello_field(&with(english(), path, text), QUERY).unwrap();
            assert_ne!(changed["digest"], base["digest"], "{path}");
            let words = differing(&base["parts"], Some(&changed["parts"]));
            let expected = PARTS.iter().find(|(k, _)| *k == part).unwrap().1;
            assert_eq!(words, vec![expected], "{path}");
        }
        for (path, bytes, part) in [("maps/dune/collision.bin", vec![1, 2, 3, 5], "world"), ("common/anims.bin", vec![5, 6, 7, 9], "shared")] {
            let mut files = english();
            files.insert(path, bytes);
            let changed = hello_field(&files, QUERY).unwrap();
            let expected = PARTS.iter().find(|(k, _)| *k == part).unwrap().1;
            assert_eq!(differing(&base["parts"], Some(&changed["parts"])), vec![expected], "{path}");
        }
        // A missing file counts as missing.
        let mut files = english();
        files.files.remove("maps/dune/collision.bin");
        assert_ne!(hash(&files, QUERY).unwrap(), base["digest"].as_str().unwrap());
    }

    // A hello's parts that cannot be read name nothing.
    #[test]
    fn unreadable_parts_name_nothing() {
        let base = hello_field(&english(), QUERY).unwrap();
        assert!(differing(&base["parts"], None).is_empty());
        assert!(differing(&base["parts"], Some(&serde_json::json!("x"))).is_empty());
        assert!(differing(&base["parts"], Some(&base["parts"])).is_empty());
    }
}

/// Prints the released and play digests of a prepared 2004 folder (`BFE_CONTENT_DIR`) for each
/// query of `BFE_PLAY_QUERIES` (separated by `;`, default three battles), to compare two copies.
#[cfg(test)]
mod prepared {
    #[test]
    #[ignore = "needs a prepared 2004 folder in BFE_CONTENT_DIR"]
    fn prints_the_released_and_play_digests_of_a_prepared_folder() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
        let queries = std::env::var("BFE_PLAY_QUERIES").unwrap_or_else(|_| "?map=nab2&side=rep;?map=tat2&side=all;?map=hot1&side=all".into());
        let files = bfe_content::files::DirFiles::new(std::path::Path::new(&root), bfe_content::GameFamily::Swbf1);
        for query in queries.split(';') {
            let released = super::super::hash(&files, query).unwrap();
            let play = super::hello_field(&files, query).unwrap();
            println!("PLAY {query} released {released} play {} parts {}", play["digest"].as_str().unwrap(), play["parts"]);
        }
    }
}
