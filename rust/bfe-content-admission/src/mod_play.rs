//! What a prepared mod does to the play of the game's own Battlefront II missions
//! (docs/mods-internals.md "Online"): each mission's gameplay fingerprint over the library
//! alone and over the library with the mod, and the gameplay files that make the two differ.
//! The fingerprint is the one a server and a client compare to admit a player to a battle, so
//! where the two are equal the mod changes only looks and sounds in that mission, and online
//! it is a looks-only layer there ([`bfe_content::mods::ModPlay`]).

use std::cell::RefCell;
use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use bfe_content::files::{read_file, DirFiles, Files};
use bfe_content::layout::{family_dir, is_swbf2_marked_dir};
use bfe_content::mods::{
    measure_battle_root, measure_single_mod_root, mission_id, mod_footprint, offers_mission, write_mod_play, MeasureOverlays,
    MissionPlay, ModPlay, ModRecord, MOD_PLAY_SCHEMA,
};
use bfe_content::GameFamily;

use crate::fingerprint::{manifest_for_family, manifest_hash};

/// One of the game's own missions a prepared 2005 library lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryMission {
    /// Its [`mission_id`] (`swbf2/tat2:gcw:con`).
    pub id: String,
    pub map: String,
    /// The query its battle's fingerprint is read with: map, side, era, mode and mission script.
    pub query: String,
}

/// The files of a side the simulation reads that the gameplay fingerprint leaves out: the craft
/// rigs a space battle's hangar floors come from. A measure compares them as well.
const SIDE_PLAY_FILES: &[&str] = &["craftrigs.json", "craftrigs.bin"];

/// Reads through `files` and keeps every path read, found or not.
struct ReadSet<'a> {
    files: &'a dyn Files,
    read: RefCell<BTreeSet<String>>,
}

impl<'a> ReadSet<'a> {
    fn new(files: &'a dyn Files) -> Self {
        Self { files, read: RefCell::default() }
    }

    /// The sides it read files of (`sides/<side>/...`).
    fn sides(&self) -> BTreeSet<String> {
        let read = self.read.borrow();
        read.iter().filter_map(|path| path.strip_prefix("sides/")?.split_once('/').map(|(side, _)| side.to_string())).collect()
    }

    /// Every path it read, with the files of [`SIDE_PLAY_FILES`] of each side it read.
    fn played(self) -> BTreeSet<String> {
        let sides = self.sides();
        let mut read = self.read.into_inner();
        for side in sides {
            read.extend(SIDE_PLAY_FILES.iter().map(|name| format!("sides/{side}/{name}")));
        }
        read
    }
}

impl Files for ReadSet<'_> {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        let clean = path.trim_start_matches('/');
        let clean = clean.split('?').next().unwrap_or(clean);
        // A mod's options and class rules are read for the play rules the fingerprint names
        // (`mod-play/...`): a mod touches a battle through those, not by having rules.
        if !bfe_content::mod_rules::rules_path(clean) {
            self.read.borrow_mut().insert(clean.to_string());
        }
        self.files.read(path)
    }
}

/// The 2005 content folder of a library root (laid out as the library, or a 2005 folder itself).
pub fn swbf2_folder(root: &Path) -> std::path::PathBuf {
    if is_swbf2_marked_dir(root) { root.to_path_buf() } else { family_dir(root, GameFamily::Swbf2) }
}

/// The [`mission_id`] and the battle query of a mission of `map` in `era` and `mode` run by `script`.
fn mission_query(map: &str, era: &str, mode: &str, script: &str) -> (String, String) {
    let side = if era == "gcw" { "all" } else { "rep" };
    let id = mission_id(&map.to_ascii_lowercase(), &era.to_ascii_lowercase(), &mode.to_ascii_lowercase());
    (id, format!("?map={map}&side={side}&era={era}&mode={mode}&mission={script}"))
}

/// The game's own missions of the 2005 library at `root` (its `missions.json`), each with the
/// query a battle of it is fingerprinted with.
pub fn library_missions(root: &Path) -> Result<Vec<LibraryMission>, String> {
    let path = swbf2_folder(root).join("missions.json");
    let raw = read_file(&path, 16 * 1024 * 1024).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let list: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| format!("Invalid {}: {e}", path.display()))?;
    let field = |entry: &serde_json::Value, key: &str| entry.get(key).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
    let valid = |text: &str| !text.is_empty() && text.len() <= 32 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let mut out = Vec::new();
    for entry in list.get("missions").and_then(serde_json::Value::as_array).map_or(&[][..], Vec::as_slice) {
        if entry.get("prepared") == Some(&serde_json::Value::Bool(false)) {
            continue;
        }
        let (map, era, mode, script) = (field(entry, "map"), field(entry, "era"), field(entry, "mode"), field(entry, "script"));
        if ![&map, &era, &mode, &script].iter().all(|text| valid(text)) {
            continue;
        }
        let (id, query) = mission_query(&map, &era, &mode, &script);
        out.push(LibraryMission { id, query, map });
    }
    Ok(out)
}

/// Whether two copies of a side's craft rigs play alike. The names of the materials a vehicle's
/// tracks scroll only draw: an army prepared before they were kept is the same army.
fn same_play(a: Option<Rc<[u8]>>, b: Option<Rc<[u8]>>) -> bool {
    if a == b {
        return true;
    }
    let unnamed = |bytes: Option<Rc<[u8]>>| {
        let mut rigs: serde_json::Value = serde_json::from_slice(&bytes?).ok()?;
        for model in rigs.get_mut("models")?.as_object_mut()?.values_mut() {
            for part in model.get_mut("parts")?.as_array_mut()? {
                part.as_object_mut()?.remove("materialName");
            }
        }
        Some(rigs)
    };
    unnamed(a).is_some_and(|a| Some(a) == unnamed(b))
}

/// One mission over `stock` and `modded`: both fingerprints and the manifest entries that
/// differ (a file of the mod's that cannot be read differs by its error), with the craft rigs of
/// the sides either reads ([`SIDE_PLAY_FILES`]), which the simulation reads and the fingerprint
/// does not.
pub fn compare_mission(stock: &dyn Files, modded: &dyn Files, query: &str) -> Result<MissionPlay, String> {
    let stock_reads = ReadSet::new(stock);
    let before = manifest_for_family(&stock_reads, GameFamily::Swbf2, query)?;
    let stock_hash = manifest_hash(&before)?;
    let modded_reads = ReadSet::new(modded);
    let after = match manifest_for_family(&modded_reads, GameFamily::Swbf2, query) {
        Ok(after) => after,
        Err(error) => return Ok(MissionPlay { stock: stock_hash, with_mod: String::new(), differs: vec![format!("error: {error}")] }),
    };
    let with_mod = manifest_hash(&after)?;
    let (a, b): (BTreeMap<_, _>, BTreeMap<_, _>) = (before.into_iter().collect(), after.into_iter().collect());
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let mut differs: Vec<String> = keys.into_iter().filter(|key| a.get(*key) != b.get(*key)).cloned().collect();
    let mut sides = stock_reads.sides();
    sides.extend(modded_reads.sides());
    for side in sides {
        for name in SIDE_PLAY_FILES {
            let path = format!("sides/{side}/{name}");
            if !same_play(stock.read(&path), modded.read(&path)) {
                differs.push(path);
            }
        }
    }
    Ok(MissionPlay { stock: stock_hash, with_mod, differs })
}

/// Every mission of the library at `stock_root` compared with the same mission over the root
/// `modded_root(mission)` gives for it.
pub fn compare_library(
    stock_root: &Path,
    missions: &[LibraryMission],
    mut modded_root: impl FnMut(&LibraryMission) -> Result<std::path::PathBuf, String>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<ModPlay, String> {
    let mut play = ModPlay { schema: MOD_PLAY_SCHEMA, missions: BTreeMap::new() };
    let mut maps: Vec<&str> = missions.iter().map(|m| m.map.as_str()).collect();
    maps.sort_unstable();
    maps.dedup();
    let mut completed = 0;
    progress(completed, missions.len());
    for map in maps {
        // Files are read afresh for each map: a reader keeps what it read.
        let stock = DirFiles::from_resolved_root(swbf2_folder(stock_root), GameFamily::Swbf2);
        let mut modded: Option<(std::path::PathBuf, DirFiles)> = None;
        for mission in missions.iter().filter(|m| m.map == map) {
            // Missions of one map mostly share a root: its reader is kept while they do.
            let root = modded_root(mission)?;
            if modded.as_ref().is_none_or(|(read, _)| *read != root) {
                let files = DirFiles::from_resolved_root(swbf2_folder(&root), GameFamily::Swbf2);
                modded = Some((root, files));
            }
            let Some((_, files)) = &modded else { continue };
            let measured = compare_mission(&stock, files, &mission.query)
                .map_err(|e| format!("{} on the library: {e}", mission.id))?;
            play.missions.insert(mission.id.clone(), measured);
            completed += 1;
            progress(completed, missions.len());
        }
        stock.check_budget()?;
    }
    Ok(play)
}

/// Measures the prepared mod `record` against the library at `content_root`, mission by
/// mission, and writes what it found in the mod's prepared folder. Only a 2005 mod that
/// replaces the game's files is measured; any other is left as it is (`None`). Its roots are
/// composed apart from the battle cache, one map at a time ([`MeasureOverlays`]).
pub fn measure_mod(
    mods_dir: &Path,
    content_root: &Path,
    record: &ModRecord,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<Option<ModPlay>, String> {
    if record.game != GameFamily::Swbf2 || record.replaces.is_empty() {
        return Ok(None);
    }
    let prepared = record
        .active_prepared_dir(mods_dir)
        .ok_or_else(|| format!("Mod '{}' has not been prepared yet.", record.name))?;
    let missions = library_missions(content_root)?;
    let measure = MeasureOverlays::new(mods_dir);
    // The roots of one map: for the missions the mod offers, and for the others.
    let mut composed = (String::new(), BTreeMap::new());
    let play = compare_library(content_root, &missions, |mission| {
        if composed.0 != mission.map {
            measure.clear();
            composed = (mission.map.clone(), BTreeMap::new());
        }
        let offered = offers_mission(record, &mission.id);
        if let Some(root) = composed.1.get(&offered) {
            return Ok(std::path::PathBuf::clone(root));
        }
        let root = measure_single_mod_root(&measure, mods_dir, content_root, GameFamily::Swbf2, &mission.map, Some(&mission.id), record)?;
        composed.1.insert(offered, root.clone());
        Ok(root)
    }, progress)?;
    write_mod_play(&prepared, &play)?;
    Ok(Some(play))
}

/// What each of a server's 2005 mods does to the play of the missions its rotation plays
/// (`rotation`, mission ids), on the server's own composition of all of them: `active` in its
/// load order with its `options`. For each mod, by id, the missions a player without it joins
/// as the server plays them, whichever of the others they lack as well: those whose battle's
/// gameplay fingerprint (and the craft rigs of its sides, [`SIDE_PLAY_FILES`]) reads none of
/// the files the mod can change ([`mod_footprint`]), for a mod the server chooses no options of
/// otherwise than the defaults. A player lacking a set of such mods reads, for every file the
/// battle reads, what the server reads. The mod a map the game lacks is played from (the last
/// offering it) is never one of them, and a mod that only adds maps plays every other
/// battle the same (another mod's version of a map the game lacks too); on a map of the game,
/// where each mod adding missions lays its files of the map (the last as well), it is weighed by
/// the files it can change there, as one that replaces the game's files is (the map's manifest
/// is read whole by every battle on the map). The game's missions are read from the
/// library at `content_root`, a mod's own from its record (a mod's mission of a game's mission
/// id in its place). Each map's root is composed apart from the battle cache
/// ([`MeasureOverlays`]), one map at a time.
pub fn server_same_play(
    mods_dir: &Path,
    content_root: &Path,
    active: &[ModRecord],
    options: &BTreeMap<String, BTreeMap<String, String>>,
    rotation: &[String],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let active: Vec<ModRecord> = active.iter().filter(|record| record.game == GameFamily::Swbf2).cloned().collect();
    let mut out: BTreeMap<String, Vec<String>> = active.iter().map(|record| (record.id.clone(), Vec::new())).collect();
    if active.is_empty() {
        return Ok(out);
    }
    let mut missions = library_missions(content_root).unwrap_or_default();
    for record in &active {
        for mission in &record.missions {
            let (id, query) = mission_query(&mission.map, &mission.era, &mission.mode, &mission.script);
            let own = LibraryMission { id, map: mission.map.clone(), query };
            match missions.iter_mut().find(|known| known.id == own.id) {
                Some(known) => *known = own,
                None => missions.push(own),
            }
        }
    }
    missions.retain(|mission| rotation.contains(&mission.id));
    // What each mod can change in a battle, when it is laid over one (it replaces files or has
    // options; it adds missions to a map of the game, whose battles it is laid over), and whether
    // the server chooses any of its options otherwise than the defaults (the fingerprint reads
    // those).
    let game_map = |map: &str| swbf2_folder(content_root).join("maps").join(map).is_dir();
    let mut traits = Vec::with_capacity(active.len());
    for record in &active {
        let laid_over = !record.replaces.is_empty() || !record.options.is_empty();
        let on_game_map = record.missions.iter().any(|m| game_map(&m.map));
        let footprint = match record.active_prepared_dir(mods_dir).filter(|_| laid_over || on_game_map) {
            Some(dir) => Some(mod_footprint(record, &dir, GameFamily::Swbf2)?),
            None => None,
        };
        let chooses = !record.server_choices(options.get(&record.id)).is_empty();
        traits.push((laid_over, footprint, chooses));
    }
    let mut maps: Vec<&str> = missions.iter().map(|m| m.map.as_str()).collect();
    maps.sort_unstable();
    maps.dedup();
    let measure = MeasureOverlays::new(mods_dir);
    for map in maps {
        // The mod the map is played from: the last offering it. On a map the game lacks an earlier
        // one's files of it are not read; on one of the game's each lays its own over the game's.
        let base_at = active.iter().rposition(|record| record.missions.iter().any(|m| m.map == map));
        let of_game = game_map(map);
        let map_folder = format!("maps/{}/", map.to_ascii_lowercase());
        let mut worlds = BTreeMap::new();
        let mut read_root: Option<(std::path::PathBuf, DirFiles)> = None;
        for mission in missions.iter().filter(|m| m.map == map) {
            // The mods whose world of the map this mission does not play change none of its files.
            let offering = active.iter().rposition(|record| offers_mission(record, &mission.id));
            let (root, apart) = match worlds.entry(offering) {
                Entry::Occupied(settled) => settled.into_mut(),
                Entry::Vacant(open) => open.insert(measure_battle_root(&measure, mods_dir, content_root, GameFamily::Swbf2, map, Some(&mission.id), &active, options)?),
            };
            if read_root.as_ref().is_none_or(|(read, _)| read != root) {
                if let Some((_, before)) = &read_root {
                    before.check_budget()?;
                }
                read_root = Some((root.clone(), DirFiles::from_resolved_root(swbf2_folder(root), GameFamily::Swbf2)));
            }
            let Some((_, whole)) = &read_root else { continue };
            let battle_options = bfe_content::mod_rules::battle::Rules::contributors(whole);
            let reads = ReadSet::new(whole);
            // A battle that cannot be read needs every mod.
            let Ok(manifest) = manifest_for_family(&reads, GameFamily::Swbf2, &mission.query) else {
                continue;
            };
            let read = reads.played();
            // The mods whose play rules the fingerprint names for this battle.
            let mission_name = manifest.iter().find(|(key, _)| key == "mission").and_then(|(_, name)| name.as_deref());
            let playing = match mission_name {
                Some(name) => bfe_content::mod_rules::PlayRules::read(whole, name)
                    .contributors(manifest.iter().map(|(key, _)| key.as_str()).filter(|key| key.starts_with("mod-play/"))),
                None => BTreeSet::new(),
            };
            for (at, (record, (laid_over, footprint, chooses))) in active.iter().zip(&traits).enumerate() {
                // Only on a map the game lacks is the last mod offering it always read; on one of the
                // game's it is weighed by its files as the others are.
                let base = !of_game && base_at == Some(at);
                // A map-only add-on on another world was left out entirely by settle_worlds.
                // Its side files can share names with the game's without being read here.
                let other_world = apart.contains(&record.id);
                let laid = *laid_over || (of_game && !other_world && record.missions.iter().any(|m| m.map == map));
                let untouched = !playing.contains(&record.id) && !battle_options.contains(&record.id)
                    && match footprint {
                        Some(footprint) if laid => !read.iter().any(|path| {
                            footprint.touches(path) && !(other_world && path.to_ascii_lowercase().starts_with(&map_folder))
                        }),
                        _ => !laid,
                    };
                if !base && !chooses && untouched {
                    out.entry(record.id.clone()).or_default().push(mission.id.clone());
                }
            }
        }
        if let Some((_, files)) = read_root {
            files.check_budget()?;
        }
        measure.clear();
    }
    Ok(out)
}

/// [`measure_mod`] as the mod manager's play check (`bfe_desktop::mods::PlayCheck`).
pub fn play_check(
    mods_dir: &Path,
    content_root: &Path,
    record: &ModRecord,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(), String> {
    measure_mod(mods_dir, content_root, record, progress).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::files::MemFiles;

    fn invented_world(walls: &[u8]) -> MemFiles {
        let mut files = MemFiles::default();
        files.insert(
            "maps/qq1/map.json",
            br#"{"family":"swbf2","name":"qq1","missions":{"qq1c_con":{"mode":"con","era":"cw","sides":{"aaa":[]}}}}"#.to_vec(),
        );
        files.insert("common/common.json", br#"{"family":"swbf2","strings":{"1":"Base"}}"#.to_vec());
        files.insert("sides/aaa/units.json", br#"{"units":{}}"#.to_vec());
        files.insert("maps/qq1/collision.bin", walls.to_vec());
        files.insert("sides/aaa/textures/skin.png", b"skin".to_vec());
        files
    }

    #[test]
    fn a_mission_plays_the_same_when_only_what_draws_or_names_things_changes() {
        let query = "?map=qq1&side=rep&era=cw&mode=con&mission=qq1c_con";
        let stock = invented_world(b"walls");
        let mut looks = invented_world(b"walls");
        looks.insert("sides/aaa/textures/skin.png", b"a finer skin".to_vec());
        looks.insert("common/common.json", br#"{"family":"swbf2","strings":{"1":"Finer"}}"#.to_vec());
        // A mod's sound, movies and renderer settings (its effects preset) are never part of it.
        looks.insert("audio/qq1/bank.json", b"{\"finer\":true}".to_vec());
        looks.insert("movies/qq1.mvs", b"finer".to_vec());
        looks.insert("render/effects.json", br#"{"bloom":{"enabled":true}}"#.to_vec());
        let same = compare_mission(&stock, &looks, query).unwrap();
        assert!(same.same() && same.differs.is_empty(), "{same:?}");
        assert!(same.stock.starts_with("bfe-content-sha256-"));
        assert_eq!(same.stock, crate::fingerprint::hash_for_family(&stock, GameFamily::Swbf2, query).unwrap(), "the digest a server compares");

        let mut tougher = invented_world(b"thicker walls");
        tougher.insert("sides/aaa/textures/skin.png", b"a finer skin".to_vec());
        let differs = compare_mission(&stock, &tougher, query).unwrap();
        assert!(!differs.same());
        assert_eq!(differs.differs, ["/maps/qq1/collision.bin"]);

        let mut broken = invented_world(b"walls");
        broken.insert("maps/qq1/map.json", b"not json".to_vec());
        let error = compare_mission(&stock, &broken, query).unwrap();
        assert!(!error.same() && error.with_mod.is_empty() && error.differs[0].starts_with("error: "), "{error:?}");
    }

    #[test]
    fn the_libraries_missions_carry_the_query_their_battles_are_fingerprinted_with() {
        let dir = std::env::temp_dir().join(format!("bfe-mod-play-list-{}", std::process::id()));
        let folder = dir.join("swbf2/.content");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("missions.json"), br#"{"version":2,"missions":[
            {"id":"swbf2/qq1:cw:con","map":"qq1","era":"cw","mode":"con","script":"qq1c_con","prepared":true},
            {"id":"swbf2/qq1:gcw:ctf","map":"qq1","era":"gcw","mode":"ctf","script":"qq1g_ctf"},
            {"id":"swbf2/zz9:cw:con","map":"zz9","era":"cw","mode":"con","script":"zz9c_con","prepared":false},
            {"id":"bad","map":"../x","era":"cw","mode":"con","script":"x"}]}"#).unwrap();
        let missions = library_missions(&dir).unwrap();
        let listed: Vec<(&str, &str)> = missions.iter().map(|m| (m.id.as_str(), m.query.as_str())).collect();
        assert_eq!(listed, [
            ("swbf2/qq1:cw:con", "?map=qq1&side=rep&era=cw&mode=con&mission=qq1c_con"),
            ("swbf2/qq1:gcw:ctf", "?map=qq1&side=all&era=gcw&mode=ctf&mission=qq1g_ctf"),
        ]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const QQ1: &str = "?map=qq1&side=rep&era=cw&mode=con&mission=qq1c_con";

    fn write_files(folder: &Path, files: &[(&str, &[u8])]) {
        for (rel, bytes) in files {
            let path = folder.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    /// An invented 2005 library of one map and mission.
    fn invented_library(root: &Path) {
        write_files(&root.join("swbf2/.content"), &[
            ("maps/qq1/map.json", br#"{"family":"swbf2","name":"qq1","missions":{"qq1c_con":{"mode":"con","era":"cw","sides":{"aaa":[]}}}}"#),
            ("common/common.json", br#"{"family":"swbf2","strings":{"1":"Base"}}"#),
            ("sides/aaa/units.json", br#"{"units":{}}"#),
            ("maps/qq1/collision.bin", b"walls"),
            ("sides/aaa/textures/skin.png", b"skin"),
            ("missions.json", br#"{"version":2,"missions":[{"id":"swbf2/qq1:cw:con","map":"qq1","era":"cw","mode":"con","script":"qq1c_con"}]}"#),
        ]);
    }

    /// An installed, prepared mod `id` under `mods` replacing the game's side with `files`.
    fn invented_mod(mods: &Path, id: &str, files: &[(&str, &[u8])], options: serde_json::Value) -> ModRecord {
        let record: ModRecord = serde_json::from_value(serde_json::json!({
            "id": id, "name": format!("Invented {id}"), "game": "swbf2", "kinds": ["side"],
            "replaces": [{"kind": "side", "target": "side/aaa.lvl"}],
            "preparedHash": "a".repeat(64), "preparedGeneration": 3, "options": options,
        }))
        .unwrap();
        write_files(&mods.join(id).join("prepared/3/swbf2/.content"), files);
        std::fs::write(mods.join(id).join(bfe_content::mods::MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        record
    }

    fn battle_digest(root: &Path) -> String {
        let files = DirFiles::from_resolved_root(swbf2_folder(root), GameFamily::Swbf2);
        crate::fingerprint::hash_for_family(&files, GameFamily::Swbf2, QQ1).unwrap()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-mod-play-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_online_check_reports_finished_missions_even_when_they_share_a_map() {
        let dir = scratch("check-progress");
        invented_library(&dir);
        let mut missions = library_missions(&dir).unwrap();
        let mut second = missions[0].clone();
        second.id = "swbf2/qq1:gcw:con".into();
        missions.push(second);
        let mut reports = Vec::new();
        let result = compare_library(&dir, &missions, |_| Ok(dir.clone()), &mut |done, total| reports.push((done, total))).unwrap();
        assert_eq!(reports, [(0, 2), (1, 2), (2, 2)]);
        assert_eq!(result.missions.len(), 2);
        assert!(result.missions.values().all(|m| m.same()));
        reports.clear();
        assert!(compare_library(&dir, &missions, |_| Err("bad map".into()), &mut |done, total| reports.push((done, total))).is_err());
        assert_eq!(reports, [(0, 2)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn battle_options_host_defaults_and_choices_agree_with_players_keeping_their_own_presentation() {
        use bfe_content::mod_rules::battle::{Presentation, Rules};
        use bfe_content::mods::{battle_content_root, session_battle_root, ModState, ServerMod, MOD_STATE_FILE};
        use serde_json::json;
        let dir = scratch("battle-options");
        let library = dir.join("library");
        invented_library(&library);
        let (server, player) = (dir.join("server"), dir.join("player"));
        let toggle = |id: &str, scope: &str, default: &str| json!({
            "id": id, "scope": scope, "label": id, "default": default,
            "choices": [{"id":"on","label":"On"},{"id":"off","label":"Off"}]
        });
        let options = json!([
            toggle("ai-heroes", "server-choice", "on"),
            toggle("award-weapons", "server-choice", "off"),
            toggle("custom-map-color", "player-choice", "on"),
            toggle("hero-voice-over", "player-choice", "on"),
            toggle("award-effects", "player-choice", "off")
        ]);
        let files: &[(&str, &[u8])] = &[("common/interface_scripts.json", br#"{"defaults":{"awardWeapons":false}}"#)];
        let record = invented_mod(&server, "settings", files, options.clone());
        invented_mod(&player, "settings", files, options);
        let save = |root: &Path, choices: &[(&str, &str)]| {
            let mut state = ModState::default();
            state.default.enabled = vec![record.id.clone()];
            state.default.options.insert(record.id.clone(), choices.iter().map(|&(k, v)| (k.to_string(), v.to_string())).collect());
            std::fs::write(root.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
            record.server_choices(state.default.options.get(&record.id))
        };
        let family = GameFamily::Swbf2;
        let open = |root: &Path| DirFiles::from_resolved_root(swbf2_folder(root), family);
        let mut digests = BTreeSet::new();
        for (ai, weapons) in [(true, false), (false, false), (true, true), (false, true)] {
            let on = |v| if v { "on" } else { "off" };
            let declared = save(&server, &[("ai-heroes", on(ai)), ("award-weapons", on(weapons))]);
            let host = battle_content_root(&server, &library, family, "qq1", None, None);
            let expected = Rules { ai_heroes: ai, award_weapons: weapons };
            assert_eq!(Rules::read(&open(&host), None), expected);
            let served = battle_digest(&host);
            assert!(digests.insert(served.clone()));
            if declared.is_empty() {
                assert_ne!(served, battle_digest(&library), "a restrictive default still changes play");
                let same = server_same_play(&server, &library, std::slice::from_ref(&record), &BTreeMap::new(), &["swbf2/qq1:cw:con".into()]).unwrap();
                assert!(same["settings"].is_empty(), "the player needs the non-stock default");
            }
            save(&player, &[("ai-heroes", on(!ai)), ("award-weapons", on(!weapons)),
                ("custom-map-color", "off"), ("hero-voice-over", "off"), ("award-effects", "on")]);
            let hash = "a".repeat(64);
            let supplied = ServerMod { id: "settings", hash: &hash, files: None, choices: Some(&declared) };
            let joined = session_battle_root(&player, &library, family, "qq1", None, &[supplied], true, None);
            assert_eq!(Rules::read(&open(&joined), None), expected);
            assert_eq!(Presentation::read(&open(&joined)), Presentation { hero_vo: false, custom_map_color: false, award_effects: true });
            assert_eq!(Presentation::read(&open(&host)), Presentation { hero_vo: true, custom_map_color: true, award_effects: false });
            assert_eq!(battle_digest(&joined), served);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    // A server that turns a server-chosen option off declares it; a joining player who holds the
    // mod composes it with that choice and offers the server's battle digest, and one told no
    // choice does not.
    #[test]
    fn a_joining_player_composes_the_servers_mods_with_its_choices() {
        use bfe_content::mods::{battle_content_root, chosen_options, session_battle_root, ModState, ServerMod};
        let dir = scratch("choices");
        let library = dir.join("library");
        invented_library(&library);
        let bonus = serde_json::json!([{"id": "bonus", "label": "Bonus script", "scope": "server-choice", "default": "on",
            "choices": [{"id": "on", "label": "On"}, {"id": "off", "label": "Off"}]}]);
        let files: &[(&str, &[u8])] = &[("sides/aaa/units.json", br#"{"units":{"bonus":{}}}"#)];
        let (server, player) = (dir.join("server-mods"), dir.join("player-mods"));
        let record = invented_mod(&server, "pack-a", files, bonus.clone());
        invented_mod(&player, "pack-a", files, bonus);
        let mut state = ModState::default();
        state.default.enabled = vec!["pack-a".into()];
        state.default.options.insert("pack-a".into(), [("bonus".to_string(), "off".to_string())].into());
        std::fs::write(server.join(bfe_content::mods::MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();

        let served = battle_digest(&battle_content_root(&server, &library, GameFamily::Swbf2, "qq1", None, None));
        let declared = record.server_choices(chosen_options(&server, None).get("pack-a"));
        assert_eq!(declared, [("bonus".to_string(), "off".to_string())].into());
        let hash = "a".repeat(64);
        let told = ServerMod { id: "pack-a", hash: &hash, files: None, choices: Some(&declared) };
        let joined = session_battle_root(&player, &library, GameFamily::Swbf2, "qq1", None, &[told], true, None);
        assert_eq!(battle_digest(&joined), served, "the server's choice");
        let untold = session_battle_root(&player, &library, GameFamily::Swbf2, "qq1", None, &[ServerMod::new("pack-a", &hash)], true, None);
        assert_ne!(battle_digest(&untold), served, "the default choice is not the server's");
        assert_ne!(served, battle_digest(&library));

        // A copy of the same files installed under another id records the server's choices
        // under the server's id.
        std::fs::remove_dir_all(player.join("pack-a")).unwrap();
        invented_mod(&player, "my-copy", files, serde_json::to_value(&record.options).unwrap());
        let renamed = session_battle_root(&player, &library, GameFamily::Swbf2, "qq1", None, &[told], true, None);
        assert_ne!(renamed, joined);
        assert_eq!(battle_digest(&renamed), served, "a copy under another id");

        // At its defaults a server records no choices: its battle is fingerprinted as one of a
        // server that records none.
        state.default.options.insert("pack-a".into(), [("bonus".to_string(), "on".to_string())].into());
        std::fs::write(server.join(bfe_content::mods::MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let at_defaults = battle_content_root(&server, &library, GameFamily::Swbf2, "qq1", None, None);
        let files = DirFiles::from_resolved_root(swbf2_folder(&at_defaults), GameFamily::Swbf2);
        let manifest = manifest_for_family(&files, GameFamily::Swbf2, QQ1).unwrap();
        assert!(manifest.iter().all(|(path, _)| path != "/mod-options.json"), "{manifest:?}");
        assert_eq!(battle_digest(&untold), battle_digest(&at_defaults), "a player told no choice plays the defaults");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A server's mod is not needed for a battle only when the battle reads none of the files it
    // can change, so a player lacking any set of such mods plays what the server plays: two mods
    // laying down the same walls are both needed (lacking both, a player plays other walls), a
    // mod changing the craft rigs a battle's sides read is needed, and a mod that only adds a
    // map plays every other map the same and is needed on its own.
    #[test]
    fn what_a_server_plays_alike_without_its_mods_holds_for_any_of_them_left_out() {
        let dir = scratch("combined");
        let library = dir.join("library");
        invented_library(&library);
        let mods = dir.join("mods");
        let none = serde_json::json!([]);
        let skins = invented_mod(&mods, "finer-skins", &[("sides/aaa/textures/skin.png", b"finer")], none.clone());
        let thick = invented_mod(&mods, "thick-walls", &[("maps/qq1/collision.bin", b"thicker walls")], none.clone());
        let also = invented_mod(&mods, "also-thick", &[("maps/qq1/collision.bin", b"thicker walls")], none.clone());
        let plain = invented_mod(&mods, "plain-walls", &[("maps/qq1/collision.bin", b"walls")], none.clone());
        let rigs = invented_mod(&mods, "landing-rigs", &[("sides/aaa/craftrigs.json", b"{\"floors\":[]}")], none);
        let map_mod = |id: &str, walls: &[u8]| -> ModRecord {
            write_files(&mods.join(id).join("prepared/3/swbf2/.content"), &[
                ("maps/qq2/map.json", br#"{"family":"swbf2","name":"qq2","missions":{"qq2c_con":{"mode":"con","era":"cw","sides":{"aaa":[]}}}}"#),
                ("common/common.json", br#"{"family":"swbf2","strings":{"1":"Base"}}"#),
                ("sides/aaa/units.json", br#"{"units":{}}"#),
                ("maps/qq2/collision.bin", walls),
            ]);
            serde_json::from_value(serde_json::json!({
                "id": id, "name": "Invented qq2", "game": "swbf2", "kinds": ["map"], "preparedHash": "b".repeat(64),
                "preparedGeneration": 3,
                "missions": [{"id": "swbf2/qq2:cw:con", "map": "qq2", "mapName": "Qq Two", "era": "cw", "mode": "con", "script": "qq2c_con"}],
            }))
            .unwrap()
        };
        let map = map_mod("qq2-map", b"other walls");
        let older = map_mod("older-qq2", b"older walls");
        let (qq1, qq2) = ("swbf2/qq1:cw:con".to_string(), "swbf2/qq2:cw:con".to_string());
        let rotation = vec![qq1.clone(), qq2.clone()];
        let options = BTreeMap::new();

        let play = server_same_play(&mods, &library, &[skins, thick.clone(), rigs, older, map], &options, &rotation).unwrap();
        assert_eq!(play["finer-skins"], [qq1.clone(), qq2.clone()], "only looks");
        assert_eq!(play["thick-walls"], std::slice::from_ref(&qq2), "its walls are qq1's only");
        assert!(play["landing-rigs"].is_empty(), "the craft rigs the simulation reads");
        assert_eq!(play["qq2-map"], std::slice::from_ref(&qq1), "not played on qq1, needed on its own map");
        assert_eq!(play["older-qq2"], [qq1.clone(), qq2.clone()], "the later mod's qq2 is played");

        let play = server_same_play(&mods, &library, &[thick.clone(), also], &options, &rotation).unwrap();
        assert!(play["thick-walls"].is_empty() && play["also-thick"].is_empty(), "lacking both plays other walls");
        let play = server_same_play(&mods, &library, &[thick, plain], &options, &rotation).unwrap();
        assert!(play["plain-walls"].is_empty() && play["thick-walls"].is_empty(), "both lay down walls the battle reads");
        assert!(!mods.join(bfe_content::mods_overlay::MEASURE_DIR).read_dir().is_ok_and(|mut d| d.next().is_some()), "measured apart, then gone");
        assert!(!mods.join(bfe_content::mods_overlay::OVERLAY_CACHE_DIR).exists(), "the battle cache is not touched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A mod's class rules count for a battle only through the play rules the fingerprint names
    // for it: a mod whose rules only draw plays it the same, one whose rules size a class the
    // battle loads does not, and neither changes the battle's fingerprint but by that entry.
    #[test]
    fn class_rules_touch_a_battle_only_through_the_play_they_give_it() {
        let dir = scratch("rules");
        let library = dir.join("library");
        invented_library(&library);
        write_files(&library.join("swbf2/.content"), &[(
            "sides/aaa/units.json",
            br#"{"units":{"scout":{"base":"soldier","model":"scout","properties":[["CollisionRootScale","1.0"]]}}}"#,
        )]);
        let mods = dir.join("mods");
        let rules = |rule: &str| {
            format!(
                r#"{{"schema":1,"groups":{{}},"clusters":[],"rules":[{rule}],"sets":[[0]],"missions":{{"qq1c_con":{{"base":0}}}}}}"#
            )
        };
        let looks = rules(r#"["scout","geometryname","scout_blue","look"]"#);
        let sized = rules(r#"["scout","collisionrootscale","1.30","play"]"#);
        let none = serde_json::json!([]);
        let drawn = invented_mod(&mods, "drawn-coats", &[("skins/drawn-coats/rules.json", looks.as_bytes())], none.clone());
        let tall = invented_mod(&mods, "tall-scouts", &[("skins/tall-scouts/rules.json", sized.as_bytes())], none);
        let qq1 = "swbf2/qq1:cw:con".to_string();
        let rotation = vec![qq1.clone()];
        let play = server_same_play(&mods, &library, &[drawn.clone(), tall.clone()], &BTreeMap::new(), &rotation).unwrap();
        assert_eq!(play["drawn-coats"], std::slice::from_ref(&qq1), "its rules only draw");
        assert!(play["tall-scouts"].is_empty(), "its rules size a class the battle loads");

        let measure = MeasureOverlays::new(&mods);
        let manifest = |record: &ModRecord| {
            let root = measure_single_mod_root(&measure, &mods, &library, GameFamily::Swbf2, "qq1", None, record).unwrap();
            let files = DirFiles::from_resolved_root(swbf2_folder(&root), GameFamily::Swbf2);
            manifest_for_family(&files, GameFamily::Swbf2, QQ1).unwrap()
        };
        let stock = manifest_for_family(&DirFiles::from_resolved_root(swbf2_folder(&library), GameFamily::Swbf2), GameFamily::Swbf2, QQ1).unwrap();
        assert_eq!(manifest(&drawn), stock, "a mod whose rules only draw");
        let mut with_size = stock.clone();
        with_size.push(("mod-play/scout/collisionrootscale".into(), Some("1.3".into())));
        with_size.sort_by(|a, b| bfe_content::mission::utf16_cmp(&a.0, &b.0));
        assert_eq!(manifest(&tall), with_size, "one entry, the size in one form");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // On a map of the game each mod adding missions there lays its files of the map over the
    // game's, an earlier one's as well as the last's: a player lacking an earlier one reads the
    // game's files where the server reads the mod's, so it is needed in a battle there that reads
    // them.
    #[test]
    fn a_mod_adding_missions_to_a_map_of_the_game_is_needed_where_its_files_are_read() {
        let dir = scratch("eras");
        let library = dir.join("library");
        invented_library(&library);
        let mods = dir.join("mods");
        let era_mod = |id: &str, era: &str, files: &[(&str, &[u8])]| -> ModRecord {
            write_files(&mods.join(id).join("prepared/3/swbf2/.content"), files);
            serde_json::from_value(serde_json::json!({
                "id": id, "name": format!("Invented {id}"), "game": "swbf2", "kinds": ["map"], "preparedHash": "c".repeat(64),
                "preparedGeneration": 3,
                "missions": [{"id": format!("swbf2/qq1:{era}:con"), "map": "qq1", "mapName": "Qq One", "era": era, "mode": "con",
                    "script": format!("qq1{era}_con")}],
            }))
            .unwrap()
        };
        let early = era_mod("early-era", "gcw", &[("maps/qq1/collision.bin", b"early walls")]);
        let late = era_mod("late-era", "xyz", &[("maps/qq1/qq1xyz_con.json", b"{}")]);
        let options = BTreeMap::new();

        let measure = MeasureOverlays::new(&mods);
        let compose = |active: &[ModRecord]| {
            battle_digest(&measure_battle_root(&measure, &mods, &library, GameFamily::Swbf2, "qq1", None, active, &options).unwrap().0)
        };
        assert_ne!(compose(&[early.clone(), late.clone()]), compose(std::slice::from_ref(&late)), "the earlier pack's walls are read");
        drop(measure);

        let qq1 = "swbf2/qq1:cw:con".to_string();
        let play = server_same_play(&mods, &library, &[early, late], &options, std::slice::from_ref(&qq1)).unwrap();
        assert!(play["early-era"].is_empty(), "a player without it would read the game's walls: {play:?}");
        assert_eq!(play["late-era"], [qq1.as_str()], "the map's last mod, weighed by its files as the others: {play:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Era packs on a map of the game, prepared as the tools prepare them (the map's manifest holds
    // the world and their own missions): every battle on the map reads its manifest whole (the
    // fingerprint digests all of it), which each pack adds its missions to, so each is needed in
    // every battle there, the game's own missions and the other pack's too.
    #[test]
    fn era_packs_on_a_map_of_the_game_are_needed_in_every_battle_there() {
        let dir = scratch("era-packs");
        let library = dir.join("library");
        invented_library(&library);
        let mods = dir.join("mods");
        let era_mod = |id: &str, era: &str| -> ModRecord {
            let script = format!("qq1{}_con", &era[..1]);
            let map = format!(
                r#"{{"family":"swbf2","name":"qq1","missions":{{"{script}":{{"mode":"con","era":"{era}","sides":{{"aaa":[]}}}}}}}}"#
            );
            let chain = format!("maps/qq1/scripts/{era}-con.json");
            write_files(&mods.join(id).join("prepared/3/swbf2/.content"), &[
                ("maps/qq1/map.json", map.as_bytes()),
                (chain.as_str(), b"{}"),
            ]);
            serde_json::from_value(serde_json::json!({
                "id": id, "name": format!("Invented {id}"), "game": "swbf2", "kinds": ["map"], "preparedHash": "d".repeat(64),
                "preparedGeneration": 3, "addonDirs": [format!("addon/{id}")],
                "missions": [{"id": format!("swbf2/qq1:{era}:con"), "map": "qq1", "mapName": "Qq One", "era": era, "mode": "con",
                    "script": script}],
            }))
            .unwrap()
        };
        let first = era_mod("first-era", "xa");
        let second = era_mod("second-era", "ya");
        let rotation = ["swbf2/qq1:cw:con", "swbf2/qq1:xa:con", "swbf2/qq1:ya:con"].map(String::from);
        let play = server_same_play(&mods, &library, &[first.clone(), second.clone()], &BTreeMap::new(), &rotation).unwrap();
        assert!(play["first-era"].is_empty() && play["second-era"].is_empty(), "the map's last pack as the first: {play:?}");
        let measure = MeasureOverlays::new(&mods);
        let compose = |active: &[ModRecord]| {
            battle_digest(&measure_battle_root(&measure, &mods, &library, GameFamily::Swbf2, "qq1", None, active, &BTreeMap::new()).unwrap().0)
        };
        assert_ne!(compose(&[first.clone(), second.clone()]), compose(std::slice::from_ref(&second)), "without the first pack the game's mission reads another manifest");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A mod that remade a map of the game for its own missions leaves the game's missions there as
    // they are: a player joins those without it, and its own only with it.
    #[test]
    fn a_remade_map_is_needed_only_in_its_mods_own_missions() {
        let dir = scratch("remade");
        let library = dir.join("library");
        invented_library(&library);
        let mods = dir.join("mods");
        write_files(&mods.join("remade/prepared/3/swbf2/.content"), &[
            ("maps/qq1/map.json", br#"{"family":"swbf2","name":"qq1","sky":"other","missions":{"qq1x_con":{"mode":"con","era":"xa","sides":{"aaa":[]}}}}"#),
            ("maps/qq1/collision.bin", b"other walls"),
            ("sides/aaa/textures/skin.png", b"finer"),
        ]);
        let record: ModRecord = serde_json::from_value(serde_json::json!({
            "id": "remade", "name": "Invented", "game": "swbf2", "kinds": ["map", "side"], "preparedHash": "e".repeat(64),
            "preparedGeneration": 3, "replaces": [{"kind": "side", "target": "side/aaa.lvl"}],
            "missions": [{"id": "swbf2/qq1:xa:con", "map": "qq1", "mapName": "Qq One", "era": "xa", "mode": "con", "script": "qq1x_con"}],
        }))
        .unwrap();
        let rotation = ["swbf2/qq1:cw:con", "swbf2/qq1:xa:con"].map(String::from);
        let play = server_same_play(&mods, &library, std::slice::from_ref(&record), &BTreeMap::new(), &rotation).unwrap();
        assert_eq!(play["remade"], ["swbf2/qq1:cw:con"]);
        let measured = measure_mod(&mods, &library, &record, &mut |_, _| ()).unwrap().unwrap();
        assert!(measured.plays_same("swbf2/qq1:cw:con"), "{measured:?}");
        // The same path affects the game's mission only if the add-on replaces game files.
        write_files(&mods.join("remade/prepared/3/swbf2/.content"), &[
            ("sides/aaa/units.json", br#"{"units":{"custom":{}}}"#),
        ]);
        let required = server_same_play(&mods, &library, std::slice::from_ref(&record), &BTreeMap::new(), &rotation).unwrap();
        assert!(required["remade"].is_empty());
        let mut addon = record;
        addon.replaces.clear();
        let optional = server_same_play(&mods, &library, &[addon], &BTreeMap::new(), &rotation).unwrap();
        assert_eq!(optional["remade"], ["swbf2/qq1:cw:con"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A mod changing only the craft rigs of a side a battle reads does not play it the same,
    // though the gameplay fingerprint leaves the rigs out.
    #[test]
    fn a_mission_compares_the_craft_rigs_of_its_sides() {
        let stock = invented_world(b"walls");
        let mut rigs = invented_world(b"walls");
        rigs.insert("sides/aaa/craftrigs.json", b"{\"floors\":[]}".to_vec());
        let play = compare_mission(&stock, &rigs, "?map=qq1&side=rep&era=cw&mode=con&mission=qq1c_con").unwrap();
        assert_eq!(play.stock, play.with_mod, "the fingerprint leaves them out");
        assert!(!play.same());
        assert_eq!(play.differs, ["sides/aaa/craftrigs.json"]);

        // The names its tracks scroll only draw: a library prepared before they were kept plays alike.
        let rigged = |stock_part: &str, mod_part: &str| {
            let with = |part: &str| {
                let mut files = invented_world(b"walls");
                files.insert("sides/aaa/craftrigs.json", format!(r#"{{"models":{{"sled":{{"parts":[{part}]}}}}}}"#).into_bytes());
                files
            };
            compare_mission(&with(stock_part), &with(mod_part), "?map=qq1&side=rep&era=cw&mode=con&mission=qq1c_con").unwrap().same()
        };
        assert!(rigged(r#"{"bone":1}"#, r#"{"bone":1,"materialName":"belt"}"#));
        assert!(!rigged(r#"{"bone":1}"#, r#"{"bone":2,"materialName":"belt"}"#));
    }
}
