//! The 2004 play digest: the released fingerprint's files, read without what
//! only draws or records where a file came from.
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
//! - the shared file's text, fonts and pictures;
//! - a world's and an army's lighting, sky colours, foliage and pictures;
//! - how the ground's pictures are laid over it (`GROUND_PRESENTATION`), which newer
//!   preparations write and older ones do not;
//! - the world's other meshes: a battle collides with the collision files, which count.
//!   A preparation that corrects a wall's material also regroups these.
//!
//! Everything else counts, as in the released fingerprint: units, weapons,
//! names and labels (the battle interns them; a copy reads them in English
//! where its core.lvl has English, as a French copy does),
//! vehicles, collision, props, routes, scripts, the bots' settings, the
//! shared animations. A battle is simulated from exactly the same numbers on
//! both ends or the join is refused.
use super::{digest, manifest_with, parsed, released_digest, serialize, vehicle_bytes, without_keys};
use bfe_content::{files::Files, Value};
use std::rc::Rc;

/// What a 2004 play digest starts with; the number is its definition's revision.
pub const PREFIX: &str = "bfe-play2-sha256-";

/// The archive records of the AI files.
const RECORDS: [&str; 3] = ["source", "shared", "sources"];
/// What the shared file holds only to draw and write.
const COMMON_PRESENTATION: [&str; 5] = ["strings", "fonts", "textures", "rasterHud", "holograms"];
/// What a world holds only to draw: no part of the battle reads these.
const WORLD_PRESENTATION: [&str; 10] = [
    "textures", "lighting", "lumi", "atmosphere", "weather", "minimap", "hologram", "foliage", "treeCanopies", "lightRegions",
];

/// What a world's ground meshes hold only to draw, added after the first play digests were
/// published. Copies prepared before have none of it, and servers that run on such a copy
/// stay up for months: what a preparation adds to a drawing must never change the digest.
/// Where a mesh lies in the drawing buffers moves with the meshes before it.
const GROUND_PRESENTATION: [&str; 6] = ["axes", "rotations", "layerSlots", "terrainBounds", "vertexOffset", "indexOffset"];

/// What a world's shared post settings hold only to draw: the hologram's logos and when it
/// turns on. Map generation 18 corrected them on a map whose first objective has no hologram.
const POST_PRESENTATION: [&str; 2] = ["holoTurnOnTime", "logos"];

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

/// A prepared 2004 JSON file as the play digest reads it.
fn view(path: &str, value: &Value) -> Value {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "ai.json" | "ai-nav.json" | "ai-mission.json" => without_keys(value, &RECORDS, false),
        "common.json" if path == "/common/common.json" => without_keys(value, &COMMON_PRESENTATION, false),
        "map.json" => without_drawn_meshes(&without_keys(value, &WORLD_PRESENTATION, false)),
        "units.json" | "vehicles.json" => without_keys(value, &["textures"], false),
        _ => value.clone(),
    }
}

/// A world without its meshes, but for what its ground's say beyond drawing, and without
/// its posts' holograms.
fn without_drawn_meshes(world: &Value) -> Value {
    let Value::Object(object) = world else { return world.clone() };
    let none = Value::Array(Rc::new(Vec::new()));
    let listed = object.get("meshes");
    let Value::Array(meshes) = listed.unwrap_or(&none) else { return world.clone() };
    let ground = |mesh: &Value| mesh.get("terrain").is_some();
    let meshes = Value::Array(Rc::new(
        meshes.iter().filter(|m| ground(m)).map(|m| without_keys(m, &GROUND_PRESENTATION, false)).collect(),
    ));
    Value::Object(Rc::new(bfe_content::value::Object::from_written(
        object.entries().map(|(key, v)| (Rc::from(key), match key {
            "meshes" => meshes.clone(),
            "commandPost" => without_keys(v, &POST_PRESENTATION, false),
            _ => v.clone(),
        })).collect(),
    )))
}

/// The digest the play digest takes of a file (`vehicles`: the battle's vehicle pack), none when
/// it is missing. The shared animations and every file that is not JSON count as released.
fn play_digest(files: &dyn Files, path: &str, vehicles: &str) -> Result<Option<String>, String> {
    if path == "/common/anims.json" || !path.ends_with(".json") {
        return released_digest(files, path, vehicles);
    }
    // The plants a map places are left out below: they need not be read first.
    let bytes = if path.ends_with("/map.json") { files.read_played(path) } else { files.read(path) };
    let Some(bytes) = bytes else { return Ok(None) };
    let text = serialize(&view(path, &parsed(&bytes)?))?;
    Ok(Some(digest(&if path == vehicles { vehicle_bytes(&text)? } else { text })))
}

/// The play manifest of a 2004 battle's query: the released manifest's rows,
/// each file read as `play_digest` reads it.
pub fn manifest(files: &dyn Files, query: &str) -> Result<Vec<(String, Option<String>)>, String> {
    manifest_with(files, query, &play_digest)
}

/// The play digest of a 2004 battle's query over a prepared folder.
pub fn hash(files: &dyn Files, query: &str) -> Result<String, String> {
    Ok(of(&manifest(files, query)?)?.0)
}

/// A play digest and its parts: (`PARTS`' key, the first 12 hex digits of its rows' digest).
pub type Digests = (String, Vec<(&'static str, String)>);

/// A play digest and its parts, from a play manifest.
pub fn of(rows: &[(String, Option<String>)]) -> Result<Digests, String> {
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
    /// read from Common/FRE (other checksums, French text and pictures), other
    /// pictures and lighting, the names in English (its core.lvl has English
    /// text, which the tools read), the same numbers everywhere.
    fn french() -> MemFiles {
        let files = with(english(), "common/common.json", r#"{"strings":{"hud.ammo":"Munitions"},"fonts":{"small":12,"accents":1},
            "textures":["banner_win_fre"],"rasterHud":{"mask":"map_mask-5fd3-4x.webp"},"holograms":{"icon":[1,2]},"cameraMotions":{"shake":[0.5]}}"#);
        let files = with(files, "sides/blue/units.json", r#"{"units":{"blue_soldier":{"label":"Soldier","displayName":"Blue Soldier","health":300,
            "weapons":[{"class":"blue_rifle","label":"Rifle","displayName":"Blaster Rifle"}]}},"textures":["blue_skin","blue_skin_fre"]}"#);
        let files = with(files, "sides/blue/ai.json", r#"{"schema":1,"source":{"path":"SIDE/blue.lvl","bytes":11,"sha256":"a1"},
            "shared":[{"path":"Common/ENG/common.lvl","bytes":21,"sha256":"b1"}],"classes":{"blue_soldier":{"label":"Soldier","MaxSpeed":6.5}}}"#);
        let files = with(files, "maps/dune/ai-nav.json", r#"{"schema":1,"source":{"path":"DUN/dune.lvl","bytes":31,"sha256":"c1"},"graph":{"hubs":[[0,0,0]]}}"#);
        let files = with(files, "maps/dune/ai-mission.json", r#"{"schema":1,"sources":{"Common/ENG/common.lvl":"b1","core.lvl":"d1"},"mission":"dune_b",
            "names":{"0":{"first":["Ann","Bo"],"last":["Cole"]},"local":"Dune"},"posts":[{"name":"cp1","values":{"atk":[1,2]}}]}"#);
        let files = with(files, "maps/dune/vehicles/vehicles.json", r#"{"version":1,"classes":{"skiff":{"base":"hover","label":"Skiff","speed":12}},"textures":["skiff_fr"]}"#);
        with(files, "maps/dune/map.json", r#"{"name":"dune","mission":{"name":"dune_b","sides":["blue","red"]},
            "spawns":[{"post":"cp1","at":[1,2,3]}],"commandPosts":[{"name":"cp1","displayName":"Harbour","radius":8}],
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

    // A server whose copy was prepared before the ground's texture axes were written admits a
    // player whose copy was prepared after; the ground's shape and layers still count.
    #[test]
    fn a_newer_preparation_of_the_ground_plays_the_same_digest() {
        let world = |ground: &str| with(english(), "maps/dune/map.json", &format!(r#"{{"name":"dune","meshes":[
            {{"texture":"wall","start":0,"count":9}},{{"texture":"sand","start":9,"count":6,"terrain":true,{ground}}}],"spawns":[]}}"#));
        let older = hash(&world(r#""layers":["sand"],"scales":[0.1],"detail":"grit""#), QUERY).unwrap();
        let newer = r#""layers":["sand"],"scales":[0.1],"axes":[2],"rotations":[0.5],"detail":"grit","layerSlots":[0],"terrainBounds":[0,1]"#;
        assert_eq!(hash(&world(newer), QUERY).unwrap(), older);
        let shape = hash(&world(r#""layers":["mud"],"scales":[0.1],"detail":"grit""#), QUERY).unwrap();
        assert_ne!(shape, older);
    }

    // A server whose copy still scrolls a wall admits a player whose newer preparation keeps it
    // still, and so draws it with the walls beside it. The world's collision still counts.
    #[test]
    fn a_corrected_wall_material_plays_the_same_digest() {
        let world = |walls: &str, at: u32| with(english(), "maps/dune/map.json", &format!(r#"{{"name":"dune","meshes":[
            {walls},{{"texture":"sand","vertexOffset":{at},"indexOffset":{at},"terrain":true,"layers":["sand"]}}],"spawns":[]}}"#));
        let older = world(r#"{"texture":"ice","indexCount":9},{"texture":"ice","indexCount":6,"scroll":[0.02,0.02]}"#, 640);
        let newer = world(r#"{"texture":"ice","indexCount":15}"#, 320);
        assert_eq!(hash(&newer, QUERY).unwrap(), hash(&older, QUERY).unwrap());
        assert_ne!(super::super::hash(&newer, QUERY).unwrap(), super::super::hash(&older, QUERY).unwrap());
        let still = hash(&newer, QUERY).unwrap();
        assert_ne!(hash(&with(newer, "maps/dune/collision.bin", "another wall"), QUERY).unwrap(), still);
    }

    // A server whose copy was prepared before a map's post holograms were corrected admits a
    // player whose copy has them; what a post's capture is played from still counts.
    #[test]
    fn corrected_post_holograms_play_the_same_digest() {
        for meshes in ["", r#""meshes":[],"#] {
            let world = |post: &str| with(english(), "maps/dune/map.json", &format!(r#"{{"name":"dune",{meshes}"commandPost":{{"neutralizeTime":12,{post}}},"spawns":[]}}"#));
            let older = hash(&world(r#""captureTime":10,"holoTurnOnTime":2,"mapScale":1,"logos":{}"#), QUERY).unwrap();
            let newer = world(r#""captureTime":10,"holoTurnOnTime":3.5,"mapScale":1,"logos":{"blue":"logo_blue"}"#);
            assert_eq!(hash(&newer, QUERY).unwrap(), older);
            assert_ne!(hash(&world(r#""captureTime":11,"holoTurnOnTime":2,"mapScale":1,"logos":{}"#), QUERY).unwrap(), older);
        }
    }

    #[test]
    fn the_fish_beside_a_map_change_neither_digest() {
        let mut files = english();
        let play = hash(&files, QUERY).unwrap();
        let released = super::super::hash(&files, QUERY).unwrap();
        files.insert("maps/dune/fish/fish.json", br#"{"missions":{"dune_b":[{"texture":"fish","size":0.8}]},"textures":{"fish":"0.png"}}"#.to_vec());
        assert_eq!(hash(&files, QUERY).unwrap(), play);
        assert_eq!(super::super::hash(&files, QUERY).unwrap(), released);
    }

    // What the battle is simulated from still counts, and the part it belongs to is the one that differs.
    #[test]
    fn what_the_battle_plays_still_counts_and_names_its_part() {
        let base = hello_field(&english(), QUERY).unwrap();
        for (path, text, part) in [
            ("sides/blue/units.json", r#"{"units":{"blue_soldier":{"label":"Soldier","displayName":"Blue Soldier","health":310,
                "weapons":[{"class":"blue_rifle","label":"Rifle","displayName":"Blaster Rifle"}]}},"textures":["blue_skin"]}"#, "armies"),
            ("sides/blue/weapons.json", r#"{"models":{"blue_rifle":"rifle"},"firePoints":{"blue_rifle":[0,0.1,0.6]}}"#, "armies"),
            ("sides/blue/ai.json", r#"{"schema":1,"classes":{"blue_soldier":{"label":"Soldier","MaxSpeed":7}}}"#, "bots"),
            ("maps/dune/ai-nav.json", r#"{"schema":1,"graph":{"hubs":[[0,0,1]]}}"#, "bots"),
            // Names count: the battle interns them.
            ("sides/blue/units.json", r#"{"units":{"blue_soldier":{"label":"Soldat","displayName":"Blue Soldier","health":300,
                "weapons":[{"class":"blue_rifle","label":"Rifle","displayName":"Blaster Rifle"}]}},"textures":["blue_skin"]}"#, "armies"),
            ("maps/dune/ai-mission.json", r#"{"schema":1,"mission":"dune_b","names":{"0":{"first":["Anne","Bo"],"last":["Cole"]},"local":"Dune"},
                "posts":[{"name":"cp1","values":{"atk":[1,2]}}]}"#, "bots"),
            ("maps/dune/ai-mission.json", r#"{"schema":1,"mission":"dune_b","names":{"0":{"first":["Ann"],"last":["Cole"]},"local":"Dune"},
                "posts":[{"name":"cp1","values":{"atk":[1,2]}}]}"#, "bots"),
            ("maps/dune/vehicles/vehicles.json", r#"{"version":1,"classes":{"skiff":{"base":"hover","label":"Skiff","speed":13}}}"#, "vehicles"),
            ("maps/dune/props.json", r#"{"instances":[{"class":"crate","label":"Crate","at":[4,0,5]}]}"#, "world"),
            ("maps/dune/map.json", r#"{"name":"dune","mission":{"name":"dune_b","sides":["blue","red"]},
                "spawns":[{"post":"cp1","at":[1,2,4]}],"commandPosts":[{"name":"cp1","displayName":"Harbour","radius":8}]}"#, "world"),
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
