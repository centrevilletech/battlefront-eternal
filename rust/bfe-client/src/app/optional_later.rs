//! Work left after a fresh preparation or PLAY NOW: optional sound, scenery and textures
//! and, when the player chose both games, the second game's whole preparation.
//!
//! The foreground records the finished core as complete and leaves the optional steps out. The record
//! here ([`FILE`] in the user data folder) says which games of which content folder still have
//! them to do, and which games were queued after the one running ([`queue_game`]). While the
//! player is in the menus, the menu runs those preparations in the background at a low priority
//! ([`Later`]): a queued game first (the player asked for it), then the optional work; the finished
//! steps are skipped and every step that ends is kept. It stops whenever the menus are left (a
//! battle, YOUR GAME CONTENT, closing the game) and starts again in the menus; a queued game that
//! finishes reloads the menu once, at the main menu, so it appears there. A preparation that
//! starts by itself on content with optional work left for later (the next start after the app
//! closed mid-way) only records the core again ([`pending_for`], `PrepQueue::deferring`), and a
//! queued game is not started in the foreground by itself ([`queued_for`]): the game opens in
//! seconds and the menu carries on. A stage that was far too slow on this computer
//! (`sound_stage::peek`) is not started by itself again. YOUR GAME CONTENT still adds it.

use super::text_language::caption;
use bfe_desktop::prepare::{PrepareSession, PrepareSnapshot};
use bfe_family::GameFamily;
use std::path::{Path, PathBuf};

/// The record's name in the user data folder.
pub const FILE: &str = "optional-later.json";
/// The log of the background runs, beside prepare.log (which the first run's log keeps).
pub const LOG: &str = "prepare-later.log";

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Record {
    content: String,
    /// Games whose optional work is left.
    families: Vec<String>,
    /// Games queued after the one PLAY NOW stopped at, each with its copy: prepared whole.
    #[serde(default)]
    games: Vec<Queued>,
    /// 2005 sides whose pieces a finished background run could not build: not asked for again
    /// at every start (a later preparation the player starts still builds them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pieces_tried: Vec<String>,
    /// 2005 maps whose attached set pieces a finished background run could not build: not asked
    /// for again at every start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attached_tried: Vec<String>,
    /// 2005 maps whose haze pack a finished background run could not build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    haze_tried: Vec<String>,
    /// 2005 maps whose sky colours a finished background run could not build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    domes_tried: Vec<String>,
    /// A finished background run could not write the list of the 2005 menu's movies: not asked
    /// for again at every start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    movies_tried: bool,
    /// A finished background run could not write the aiming reticle's shapes: not asked for
    /// again at every start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reticles_tried: bool,
    /// A finished background run could not write the 2005 menu's music: not asked for again at
    /// every start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    music_tried: bool,
}

impl Record {
    /// Whether this record is about the content folder `content`: the same folder however its
    /// path is spelled on a system that does not tell upper from lower case (Windows gives one
    /// folder as `C:\Users\...` and `c:\users\...`; told apart, the work left for later was
    /// forgotten and what a run could not build was asked for again at every start).
    fn is_for(&self, content: &Path) -> bool {
        bfe_desktop::paths::same_path(Some(Path::new(&self.content)), Some(content), super::settings::current_platform_str())
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct Queued {
    family: String,
    game: String,
}

fn read(user_data: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(user_data.join(FILE)).ok()?).ok()
}

fn write(user_data: &Path, record: &Record) {
    let path = user_data.join(FILE);
    if record.families.is_empty()
        && record.games.is_empty()
        && record.pieces_tried.is_empty()
        && record.attached_tried.is_empty()
        && record.haze_tried.is_empty()
        && record.domes_tried.is_empty()
        && !record.movies_tried
        && !record.reticles_tried
        && !record.music_tried
    {
        let _ = std::fs::remove_file(path);
    } else if let Ok(body) = serde_json::to_vec(record) {
        let _ = bfe_storage::write_text_record(&path, &body, |text| serde_json::from_str::<Record>(text).is_ok());
    }
}

fn record_for(user_data: &Path, content: &Path) -> Record {
    read(user_data)
        .filter(|record| record.is_for(content))
        .unwrap_or_else(|| Record { content: content.to_string_lossy().into_owned(), ..Default::default() })
}

/// The games of `content` with optional work left for later.
pub fn pending(user_data: &Path, content: &Path) -> Vec<GameFamily> {
    read(user_data)
        .filter(|record| record.is_for(content))
        .map(|record| record.families.iter().filter_map(|f| GameFamily::parse(f)).collect())
        .unwrap_or_default()
}

/// Whether `family` of `content` has optional work left for later.
pub fn pending_for(user_data: &Path, content: &Path, family: GameFamily) -> bool {
    pending(user_data, content).contains(&family)
}

/// The games queued for `content` (prepared whole in the background), each with its copy.
pub fn queued(user_data: &Path, content: &Path) -> Vec<(GameFamily, PathBuf)> {
    read(user_data)
        .filter(|record| record.is_for(content))
        .map(|record| {
            record.games.iter().filter_map(|q| Some((GameFamily::parse(&q.family)?, PathBuf::from(&q.game)))).collect()
        })
        .unwrap_or_default()
}

/// Whether `family` is queued for `content`: its stopped preparation is not continued in the
/// foreground at start; the menu does it.
pub fn queued_for(user_data: &Path, content: &Path, family: GameFamily) -> bool {
    queued(user_data, content).iter().any(|(f, _)| *f == family)
}

/// Whether anything is left for the menu to do for `content`.
pub fn anything_left(user_data: &Path, content: &Path) -> bool {
    !pending(user_data, content).is_empty() || !queued(user_data, content).is_empty()
}

/// Leave the optional work of `family` in `content` for later.
pub fn remember(user_data: &Path, content: &Path, family: GameFamily) {
    let mut record = record_for(user_data, content);
    if !record.families.iter().any(|f| f == family.as_str()) {
        record.families.push(family.as_str().to_string());
    }
    write(user_data, &record);
}

/// Leave `family` (from the copy at `game`) to be prepared in the background.
pub fn queue_game(user_data: &Path, content: &Path, family: GameFamily, game: &Path) {
    let mut record = record_for(user_data, content);
    record.games.retain(|q| q.family != family.as_str());
    record.games.push(Queued { family: family.as_str().to_string(), game: game.to_string_lossy().into_owned() });
    write(user_data, &record);
}

/// The optional work of `family` in `content` is done (or a whole preparation ran).
pub fn forget(user_data: &Path, content: &Path, family: GameFamily) {
    if let Some(mut record) = read(user_data).filter(|record| record.is_for(content)) {
        record.families.retain(|f| f != family.as_str());
        write(user_data, &record);
    }
}

/// `family` of `content` was prepared whole (in the background or the foreground).
pub fn unqueue(user_data: &Path, content: &Path, family: GameFamily) {
    if let Some(mut record) = read(user_data).filter(|record| record.is_for(content)) {
        record.games.retain(|q| q.family != family.as_str());
        write(user_data, &record);
    }
}

/// Count work left to this run. A resumed library can have hundreds of cached
/// scenery packs beside a single, long texture step that has barely begun.
pub fn optional_share(snapshot: &PrepareSnapshot) -> f64 {
    let mut count = 0.;
    let mut done = 0.;
    for step in &snapshot.steps {
        if step.kind != "extra" || step.cached || matches!(step.status.as_str(), "off" | "unavailable") {
            continue;
        }
        count += 1.;
        done += match step.status.as_str() {
            "done" | "failed" | "left-out" => 1.,
            "running" => step.progress.unwrap_or_default().clamp(0., 1.),
            _ => 0.,
        };
    }
    if count > 0. { done / count } else { 0. }
}

/// Whether a prepared 2005 tree in `content` has a map without the water record of its optional
/// step (prepared before the step existed, or the step stopped): the menu's background run writes
/// just those, and meanwhile the map shows what it showed before (Jabba's Palace's cistern dry).
/// As for the pieces, only a complete tree of the current tools generation (`generation`) is
/// asked: an older one would have its core prepared again behind the menu.
pub fn swbf2_water_missing(content: &Path, generation: u32) -> bool {
    let Ok(tree) = bfe_desktop::swbf2_tree::locate(content) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(tree.dir.join(".prepare-swbf2.json")) else {
        return false;
    };
    let Ok(record) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    if record.get("swbf2Version").and_then(serde_json::Value::as_f64) != Some(f64::from(generation))
        || record.get("complete").and_then(serde_json::Value::as_bool) != Some(true)
    {
        return false;
    }
    let done = record.get("done").and_then(serde_json::Value::as_array).map(Vec::as_slice).unwrap_or_default();
    done.iter().filter_map(serde_json::Value::as_str).filter_map(|step| step.strip_prefix("map:")).any(|map| {
        !tree.dir.join("water").join(map).join("water.json").is_file()
    })
}

/// Leaves the water records a prepared 2005 tree in `content` lacks to the menu's background run
/// ([`swbf2_water_missing`]).
pub fn note_swbf2_water(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    if swbf2_water_missing(content, generation) && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the water of the 2005 maps without terrain is written in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// Whether a prepared 2005 tree in `content` has a map without the pulse values of its energy
/// materials (prepared before the step existed, or the step stopped): the menu's background run
/// builds just those, and meanwhile those materials are drawn without a pulse. As for the water,
/// only a complete tree of the current tools generation (`generation`) is asked.
pub fn swbf2_energy_missing(content: &Path, generation: u32) -> bool {
    let Ok(tree) = bfe_desktop::swbf2_tree::locate(content) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(tree.dir.join(".prepare-swbf2.json")) else {
        return false;
    };
    let Ok(record) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    if record.get("swbf2Version").and_then(serde_json::Value::as_f64) != Some(f64::from(generation))
        || record.get("complete").and_then(serde_json::Value::as_bool) != Some(true)
    {
        return false;
    }
    let done = record.get("done").and_then(serde_json::Value::as_array).map(Vec::as_slice).unwrap_or_default();
    done.iter()
        .filter_map(serde_json::Value::as_str)
        .filter_map(|step| step.strip_prefix("map:"))
        .any(|map| !tree.dir.join("energy").join(format!("{map}.json")).is_file())
}

/// Leaves the energy pulse values a prepared 2005 tree in `content` lacks to the menu's
/// background run ([`swbf2_energy_missing`]).
pub fn note_swbf2_energy(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    if swbf2_energy_missing(content, generation) && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the pulse values of the 2005 energy materials are built in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// The receipt of a complete 2005 tree in `content` of tools generation `generation`, with the
/// tree's folder: only such a tree has its optional packs built by the menu's background run.
fn complete_swbf2_receipt(content: &Path, generation: u32) -> Option<(PathBuf, serde_json::Value)> {
    let tree = bfe_desktop::swbf2_tree::locate(content).ok()?;
    let text = std::fs::read_to_string(tree.dir.join(".prepare-swbf2.json")).ok()?;
    let record = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    (record.get("swbf2Version").and_then(serde_json::Value::as_f64) == Some(f64::from(generation))
        && record.get("complete").and_then(serde_json::Value::as_bool) == Some(true))
    .then_some((tree.dir, record))
}

/// Whether the receipt's shared rows list the files under `prefix` with `marker` among them, and
/// each is on disk in `dir` at its listed size.
fn pack_listed(dir: &Path, record: &serde_json::Value, prefix: &str, marker: &str) -> bool {
    let shared = record
        .pointer("/outputs/*")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let rows: Vec<(&str, f64)> = shared
        .iter()
        .filter_map(|row| Some((row.get(0)?.as_str()?, row.get(1)?.as_f64()?)))
        .filter(|(rel, _)| rel.starts_with(prefix))
        .collect();
    rows.iter().any(|(rel, _)| rel.strip_prefix(prefix) == Some(marker))
        && rows
            .iter()
            .all(|(rel, size)| std::fs::metadata(dir.join(rel)).is_ok_and(|m| m.is_file() && m.len() as f64 == *size))
}

fn swbf2_optional_missing(
    content: &Path,
    generation: u32,
    step_prefix: &str,
    dir_prefix: &str,
    marker: &str,
) -> Vec<String> {
    let Some((dir, record)) = complete_swbf2_receipt(content, generation) else {
        return Vec::new();
    };
    let listed = |name: &str| pack_listed(&dir, &record, &format!("{dir_prefix}{name}/"), marker);
    let done = record
        .get("done")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    done.iter()
        .filter_map(serde_json::Value::as_str)
        .filter_map(|step| step.strip_prefix(step_prefix))
        .filter(|name| !listed(name))
        .map(str::to_string)
        .collect()
}

/// Whether a prepared 2005 tree in `content` has a side without the pieces its units break into
/// (prepared before they existed, or their step stopped): the menu's background run builds just
/// those, and the game plays meanwhile as it did before them.
/// Only a complete tree of the current tools generation (`generation`) is asked: an older one
/// gets its pieces at its next preparation, never from a background run that would redo its
/// core. A side counts as having its pieces when the receipt lists its `pieces/<side>/` files
/// (with `pickups.json`, written last) and each is there at its listed size, so a damaged pack is
/// rebuilt, and so is a pack built before it held the models of the power-ups the side's soldiers
/// drop (`chunks.json` alone).
pub fn swbf2_pieces_missing(content: &Path, generation: u32) -> Vec<String> {
    swbf2_optional_missing(content, generation, "side:", "pieces/", "pickups.json")
}

/// Whether a prepared 2005 tree in `content` has a map without its optional drawing-only attached
/// set pieces (`attached/<map>/props.json` listed at exact sizes in the receipt).
pub fn swbf2_attached_missing(content: &Path, generation: u32) -> Vec<String> {
    swbf2_optional_missing(content, generation, "map:", "attached/", "props.json")
}

/// Whether a prepared 2005 tree in `content` has a map without its optional drawing-only haze
/// pack (`haze/<map>/haze.json` listed at exact sizes in the receipt).
pub fn swbf2_haze_missing(content: &Path, generation: u32) -> Vec<String> {
    swbf2_optional_missing(content, generation, "map:", "haze/", "haze.json")
}

/// Leaves the haze packs a prepared 2005 tree in `content` lacks to the menu's background run
/// ([`swbf2_haze_missing`]), unless a finished run already tried every such map. Meanwhile the
/// maps draw as they did before, without their haze.
pub fn note_swbf2_haze(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).haze_tried;
    let untried = swbf2_haze_missing(content, generation).into_iter().any(|map| !tried.contains(&map));
    if untried && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the 2005 maps' haze is built in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// A background 2005 run finished: the maps it still left without a haze pack are not asked for
/// again.
pub fn haze_tried(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let mut record = record_for(user_data, content);
    record.haze_tried = swbf2_haze_missing(content, generation);
    write(user_data, &record);
}

/// The maps of a prepared 2005 tree in `content` without the colours of their sky models
/// (`domes/<map>/colors.json` listed at its size in the receipt).
pub fn swbf2_domes_missing(content: &Path, generation: u32) -> Vec<String> {
    swbf2_optional_missing(content, generation, "map:", "domes/", "colors.json")
}

/// Leaves the sky colours a prepared 2005 tree in `content` lacks to the menu's background run
/// ([`swbf2_domes_missing`]), unless a finished run already tried every such map. Meanwhile the
/// skies draw their textures alone, as they did before.
pub fn note_swbf2_domes(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).domes_tried;
    let untried = swbf2_domes_missing(content, generation).into_iter().any(|map| !tried.contains(&map));
    if untried && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the 2005 skies' colours are built in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// A background 2005 run finished: the maps it still left without sky colours are not asked for
/// again.
pub fn domes_tried(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let mut record = record_for(user_data, content);
    record.domes_tried = swbf2_domes_missing(content, generation);
    write(user_data, &record);
}

/// Whether a prepared 2005 tree in `content` lacks the list of the menu's movies
/// (`movies/manifest.json` listed at its size in the receipt): prepared before the list existed, or its
/// step stopped. The menu's background run writes just that; meanwhile the menu plays the 2004
/// game's movies as before (or none, in a library of the 2005 game alone).
pub fn swbf2_movies_missing(content: &Path, generation: u32) -> bool {
    complete_swbf2_receipt(content, generation)
        .is_some_and(|(dir, record)| !pack_listed(&dir, &record, "movies/", "manifest.json"))
}

/// Leaves the list of the menu's movies a prepared 2005 tree in `content` lacks to the menu's
/// background run ([`swbf2_movies_missing`]), unless a finished run already tried it.
pub fn note_swbf2_movies(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).movies_tried;
    if !tried && swbf2_movies_missing(content, generation) && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the list of the 2005 menu's movies is written in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// A background 2005 run finished: a list of the menu's movies it still could not write is not
/// asked for again at every start.
pub fn movies_tried(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let mut record = record_for(user_data, content);
    record.movies_tried = swbf2_movies_missing(content, generation);
    write(user_data, &record);
}

/// Whether a prepared 2005 tree in `content` lacks the aiming reticle's shapes
/// (`reticles/shapes.json` listed at its size in the receipt): prepared before they existed, or
/// their step stopped. The menu's background run writes just that; meanwhile the Enhanced reticle
/// is drawn from the HUD's own pictures.
pub fn swbf2_reticles_missing(content: &Path, generation: u32) -> bool {
    complete_swbf2_receipt(content, generation)
        .is_some_and(|(dir, record)| !pack_listed(&dir, &record, "reticles/", "shapes.json"))
}

/// Leaves the aiming reticle's shapes a prepared 2005 tree in `content` lacks to the menu's
/// background run ([`swbf2_reticles_missing`]), unless a finished run already tried it.
pub fn note_swbf2_reticles(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).reticles_tried;
    if !tried && swbf2_reticles_missing(content, generation) && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the 2005 aiming reticle's shapes are written in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// A background 2005 run finished: reticle shapes it still could not write are not asked for
/// again at every start.
pub fn reticles_tried(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let mut record = record_for(user_data, content);
    record.reticles_tried = swbf2_reticles_missing(content, generation);
    write(user_data, &record);
}

/// Whether a complete 2005 tree has a music manifest and at least one
/// non-empty track verified against its receipt. None means the tree
/// itself still needs preparing before the menu can add optional sound.
fn swbf2_music_ready(content: &Path, generation: u32) -> Option<bool> {
    let (dir, record) = complete_swbf2_receipt(content, generation)?;
    if !pack_listed(&dir, &record, "music/", "music.json") {
        return Some(false);
    }
    // A copy without the sound archive produces an empty list. Don't
    // interrupt the player to reload a menu that still has no tracks.
    let manifest = std::fs::read(dir.join("music/music.json")).ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let rows = record.pointer("/outputs/*")?.as_array()?;
    Some(manifest.as_ref().and_then(|m| m["music"].as_array()).is_some_and(|tracks| {
        tracks.iter().filter_map(|t| t["file"].as_str()?.strip_prefix("/music/")).any(|file| {
            let path = format!("music/{file}");
            rows.iter().any(|row| row[0] == path && row[1].as_u64().is_some_and(|size| size > 0))
        })
    }))
}

/// Leaves the menu's music a prepared 2005 tree in `content` lacks to the menu's background run
/// ([`swbf2_music_ready`]), unless a finished run already tried it.
pub fn note_swbf2_music(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).music_tried;
    if !tried && swbf2_music_ready(content, generation) == Some(false) && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the 2005 menu's music is written in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// A background 2005 run finished: menu music it still could not write is not asked for again at
/// every start. Returns whether there is music to pick up on a menu reload.
pub fn music_tried(user_data: &Path, content: &Path, generation: Option<u32>) -> bool {
    let Some(ready) = generation.and_then(|v| swbf2_music_ready(content, v)) else { return false };
    let mut record = record_for(user_data, content);
    record.music_tried = !ready;
    write(user_data, &record);
    ready
}

/// The 2005 output generation of the tools in `project_root` (their content-version.json), or,
/// where `project_root` has no tools folder (an installed package keeps its tools under
/// `resources/`), the generation this build carries, as the startup check reads it
/// ([`super::games::tools_dir`]). Without this fallback an installed game never noted a
/// missing optional pack, so the menu never built one.
pub fn tools_generation(project_root: &Path) -> Option<u32> {
    let dir = project_root.join("tools");
    let dir = dir.join("content-version.json").is_file().then_some(dir);
    bfe_desktop::swbf2_tree::swbf2_tools(dir.as_deref()).ok().map(|tools| tools.generation)
}

/// Leaves the pieces of a prepared 2005 tree in `content` that lacks some to the menu's
/// background run ([`swbf2_pieces_missing`]), unless a finished run already tried every such side.
pub fn note_swbf2_pieces(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).pieces_tried;
    let untried = swbf2_pieces_missing(content, generation).into_iter().any(|side| !tried.contains(&side));
    if untried && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the 2005 pieces units break into are built in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// Leaves the optional attached set pieces of a prepared 2005 tree in `content` to the menu's
/// background run ([`swbf2_attached_missing`]), unless a finished run already tried every such map.
pub fn note_swbf2_attached(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let tried = record_for(user_data, content).attached_tried;
    let untried = swbf2_attached_missing(content, generation).into_iter().any(|map| !tried.contains(&map));
    if untried && !pending_for(user_data, content, GameFamily::Swbf2) {
        eprintln!("game content: the 2005 attached set pieces are built in the background");
        remember(user_data, content, GameFamily::Swbf2);
    }
}

/// A background 2005 run finished: the sides it still left without pieces are not asked for again.
pub fn pieces_tried(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let mut record = record_for(user_data, content);
    record.pieces_tried = swbf2_pieces_missing(content, generation);
    write(user_data, &record);
}

/// A background 2005 run finished: the maps it still left without attached set pieces are not
/// asked for again.
pub fn attached_tried(user_data: &Path, content: &Path, generation: Option<u32>) {
    let Some(generation) = generation else { return };
    let mut record = record_for(user_data, content);
    record.attached_tried = swbf2_attached_missing(content, generation);
    write(user_data, &record);
}

/// A failed preparation waits until the next launch without holding up another game.
#[derive(Default)]
pub struct Session {
    failed: Vec<(PathBuf, GameFamily)>,
    /// The folder was in use (tools just stopped still closing it): when it is tried again, and
    /// how often that happened in a row.
    waiting: Option<std::time::Instant>,
    waited: u32,
    pub notices: std::collections::VecDeque<String>,
}

impl Session {
    pub fn can_run(&self, content: &Path, family: GameFamily) -> bool {
        !self.failed.iter().any(|(root, f)| root == content && *f == family)
    }

    /// A successful manual preparation makes this game's extras eligible again.
    pub fn prepared(&mut self, content: &Path, family: GameFamily) {
        self.failed.retain(|(root, f)| root != content || *f != family);
    }

    /// KEEP_COMPLETE can finish successfully even when individual sound banks failed.
    /// Leave retries to YOUR GAME CONTENT so a bad bank cannot loop at every launch.
    pub fn finish_extras(&mut self, user_data: &Path, content: &Path, family: GameFamily, snapshot: &PrepareSnapshot) {
        self.waited = 0;
        forget(user_data, content, family);
        if snapshot.steps.iter().any(|step| step.id.starts_with("audio:") && step.status == "failed") {
            let name = super::games::game_name(family);
            self.notices.push_back(caption(
                "Some {game} battles use the Classic Sound because their Enhanced Sound could not be made. Choose ADD ENHANCED SOUND in YOUR GAME CONTENT to try again."
            ).replace("{game}", name));
        }
    }

    /// Not tried again before the next launch.
    pub fn rest(&mut self, content: &Path, family: GameFamily) {
        self.failed.push((content.to_path_buf(), family));
    }

    /// Whether a run ended because another one still holds the folder: it is tried again shortly,
    /// for a minute, before that counts as a failure.
    pub fn wait_for_folder(&mut self, error: Option<&str>) -> bool {
        if !error.is_some_and(|error| error.starts_with("Another preparation is already")) || self.waited >= 12 {
            return false;
        }
        self.waited += 1;
        self.waiting = Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
        true
    }

    pub fn fail(&mut self, content: &Path, family: GameFamily, whole: bool, last: Option<&PrepareSnapshot>) {
        self.rest(content, family);
        let name = super::games::game_name(family);
        let full = last.is_some_and(|last| super::games::ran_out_of_space(&last.logs, last.error.as_deref()));
        self.notices.push_back(caption(if full {
            "The drive that holds your prepared game content filled up while {game} was being prepared. The work done so far is kept, and what is ready still plays. Free some space on that drive (empty the trash, or remove files or programs you no longer need). Preparation continues the next time you start Battlefront Eternal."
        } else if whole {
            "{game} could not be prepared. What is ready still plays. Check your game copy and the free disk space. It is tried again the next time you start Battlefront Eternal."
        } else {
            "The rest of {game} could not be prepared. Everything still plays. Check your game copy and the free disk space. It is tried again the next time you start Battlefront Eternal."
        }).replace("{game}", name));
    }

    /// A queued copy takes priority over optional work for an already playable game.
    pub fn next(&self, user_data: &Path, content: &Path) -> Option<(GameFamily, Option<PathBuf>)> {
        if self.waiting.is_some_and(|at| std::time::Instant::now() < at) {
            return None;
        }
        queued(user_data, content).into_iter()
            .find(|(family, _)| self.can_run(content, *family))
            .map(|(family, game)| (family, Some(game)))
            .or_else(|| pending(user_data, content).into_iter()
                .find(|family| self.can_run(content, *family)).map(|family| (family, None)))
    }
}

/// A queued game needs its core first. Optional runs keep the core playable and respect
/// both the current sound preference and any interrupted sound stage's backoff.
pub fn configure(
    options: &mut bfe_desktop::prepare::PrepareSpawnOptions,
    user_data: &Path,
    whole: bool,
) -> (super::sound_stage::Mark, Option<&'static str>) {
    use super::sound_stage::{self, Next};
    options.env.insert("BFE_LOW_PRIORITY".into(), "1".into());
    if whole {
        options.env.insert("BFE_DEFER_EXTRAS".into(), "1".into());
        return Default::default();
    }
    options.env.insert("BFE_KEEP_COMPLETE".into(), "1".into());
    if options.enhanced_sound {
        match sound_stage::peek(user_data) {
            Next::Width(width) => {
                if width < 1. {
                    options.env.insert(sound_stage::WIDTH_ENV.into(), width.to_string());
                }
                return (sound_stage::Mark::new(user_data, width), None);
            }
            reason => {
                options.enhanced_sound = false;
                let message = if reason == Next::TooSlow { sound_stage::LEFT_OUT_SLOW } else { sound_stage::LEFT_OUT };
                return (sound_stage::Mark::default(), Some(message));
            }
        }
    }
    Default::default()
}

/// The tools install each pack before reporting it done. Pick it up once, even if
/// the Enhanced Sound steps will run for several more minutes.
#[derive(Default)]
pub struct MenuMedia {
    pub movies: bool,
    pub music: bool,
}

impl MenuMedia {
    fn observe(&mut self, previous: &PrepareSnapshot, current: &PrepareSnapshot) {
        let arrived = |id: &str| {
            let done = |s: &PrepareSnapshot| s.steps.iter().any(|step| step.id == id && step.status == "done");
            done(current) && !done(previous)
        };
        self.movies |= arrived("movies:shell");
        self.music |= arrived("music:shell");
    }
}

fn optional_note(snapshot: &PrepareSnapshot) -> String {
    let sound = snapshot.steps.iter().any(|s| s.status == "running" && (s.id.starts_with("audio:") || s.id == "sound:enhanced"));
    let textures = snapshot.steps.iter().any(|s| s.status == "running" && s.id == "textures");
    let what = caption(if sound { "ENHANCED SOUND" } else if textures { "COMPRESSING TEXTURES" } else { "FINISHING UP" });
    // Final checks and receipt writing can outlast the last reported step.
    let share = optional_share(snapshot).min(0.99);
    if share > 0. { format!("{what}: {}%", (share * 100.).floor() as u32) } else { what.to_string() }
}

/// A background run owned by the menu: the optional work of a game, or a queued game's whole
/// preparation (`whole`). Dropping it stops the tools.
pub struct Later {
    pub session: PrepareSession,
    pub sound: super::sound_stage::Mark,
    pub latest: PrepareSnapshot,
    pub family: GameFamily,
    pub content: PathBuf,
    /// When the tools last reported anything.
    pub heard: std::time::Instant,
    /// A queued game prepared whole, not only its optional work.
    pub whole: bool,
}

impl Later {
    /// The menu's line while it runs.
    pub fn note(&self) -> String {
        if self.whole {
            let what = caption("PREPARING {game}").replace("{game}", &super::games::game_name(self.family).to_uppercase());
            let share = self.latest.percent.clamp(0., 0.99);
            return if share > 0. { format!("{what}: {}%", (share * 100.).floor() as u32) } else { what };
        }
        optional_note(&self.latest)
    }

    /// Takes the session's news; `Some(true)` once it finished complete, `Some(false)` once it
    /// ended otherwise (its tools have exited either way).
    pub fn poll(&mut self, media: &mut MenuMedia) -> Option<bool> {
        while let Ok(snapshot) = self.session.events.try_recv() {
            if !self.whole && self.family == GameFamily::Swbf2 {
                media.observe(&self.latest, &snapshot);
            }
            self.sound.started(&snapshot.steps);
            self.latest = snapshot;
            self.heard = std::time::Instant::now();
        }
        let ended = matches!(self.latest.status.as_str(), "done" | "failed" | "cancelled");
        if !ended || !self.session.exited() {
            return None;
        }
        if self.latest.status != "cancelled" {
            self.sound.finish();
        }
        Some(self.latest.status == "done" && self.latest.complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_extras_report_failed_sound_once_and_leave_retries_to_the_player() {
        use bfe_desktop::prepare::{apply_event, create_snapshot};
        use serde_json::json;
        let dir = std::env::temp_dir().join(format!("bfe-optional-sound-failure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let content = dir.join("game-data");
        let mut session = Session::default();
        for (family, sound) in [(GameFamily::Swbf1, "failed"), (GameFamily::Swbf2, "done")] {
            remember(&dir, &content, family);
            let mut snapshot = create_snapshot();
            for (key, status) in [("textures", "failed"), ("audio:geo1cw", sound), ("audio:tat1", sound)] {
                apply_event(&mut snapshot, &json!({"event":"step", "key":key, "status":status}), 1);
            }
            apply_event(&mut snapshot, &json!({"event":"finished", "complete":true, "failed":[]}), 2);
            assert!(snapshot.complete && snapshot.status == "done");
            session.finish_extras(&dir, &content, family, &snapshot);
            assert!(!pending_for(&dir, &content, family));
        }
        assert_eq!(session.notices.len(), 1);
        let message = &session.notices[0];
        assert!(message.contains("2004") && message.contains("Classic Sound"));
        assert!(message.contains("ADD ENHANCED SOUND") && message.contains("YOUR GAME CONTENT"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_drive_is_named_in_every_language() {
        use bfe_desktop::prepare::{apply_event, create_snapshot};
        let mut last = create_snapshot();
        apply_event(&mut last, &serde_json::json!({"event":"error", "message":"Preparation stopped while preparing the game: broken."}), 1);
        let mut session = Session::default();
        let content = Path::new("game-data");
        session.fail(content, GameFamily::Swbf1, false, Some(&last));
        assert!(!session.notices.pop_front().unwrap().contains("filled up"));
        apply_event(&mut last, &serde_json::json!({"event":"error", "message":"Preparation stopped while preparing the game: No space left on device."}), 2);
        for whole in [false, true] {
            session.fail(content, GameFamily::Swbf2, whole, Some(&last));
            let notice = session.notices.pop_front().unwrap();
            assert!(notice.contains("filled up while Battlefront II (2005) was being prepared") && notice.contains("Free some space on that drive"), "{notice}");
            let words = notice.replace(super::super::games::game_name(GameFamily::Swbf2), "{game}");
            for table in [include_str!("catalogue-fr.json"), include_str!("catalogue-de.json")] {
                assert!(serde_json::from_str::<serde_json::Value>(table).unwrap()[&words].is_string(), "{words}");
            }
        }
    }

    #[test]
    fn menu_media_arrives_once_while_sound_is_still_running() {
        let mut snap = bfe_desktop::prepare::create_snapshot();
        let step = |key, status| serde_json::from_value(serde_json::json!({"key": key, "status": status})).unwrap();
        snap.steps = vec![step("movies:shell", "running"), step("music:shell", "running"), step("audio:tat", "running")];
        let mut movies = snap.clone();
        movies.steps[0].status = "done".into();
        let mut news = MenuMedia::default();
        news.observe(&snap, &movies);
        assert!(news.movies && !news.music);
        let mut music = movies.clone();
        music.steps[1].status = "done".into();
        news = MenuMedia::default();
        news.observe(&movies, &music);
        assert!(!news.movies && news.music);
        news = MenuMedia::default();
        news.observe(&music, &music);
        assert!(!news.movies && !news.music);
    }

    #[test]
    fn the_banner_shows_the_progress_of_textures_after_a_pause() {
        use bfe_desktop::prepare::{apply_event, create_snapshot};
        use serde_json::json;
        let mut snap = create_snapshot();
        apply_event(&mut snap, &json!({"event":"plan", "steps":[
            {"key":"water:qa", "phase":"extra", "status":"done", "cached":true},
            {"key":"audio:qa", "phase":"extra", "status":"off"},
            {"key":"textures", "phase":"extra"}
        ]}), 0);
        for (now, progress, expected) in [(1, 0.25, "COMPRESSING TEXTURES: 25%"), (2, 0.75, "COMPRESSING TEXTURES: 75%")] {
            apply_event(&mut snap, &json!({"event":"step", "key":"textures", "status":"running", "progress":progress}), now);
            assert_eq!(optional_note(&snap), expected);
        }
    }

    #[test]
    fn the_banner_waits_for_sound_verification_and_the_final_receipt() {
        let mut snap = bfe_desktop::prepare::create_snapshot();
        let step = |key, status| serde_json::from_value(serde_json::json!({
            "key": key, "phase": "extra", "status": status, "label": key
        })).unwrap();
        snap.steps = vec![step("textures", "off"), step("audio:tat1", "done"), step("sound:enhanced", "running")];
        assert_eq!(optional_note(&snap), "ENHANCED SOUND: 50%");
        snap.steps[2].status = "done".into();
        assert_eq!(optional_note(&snap), "FINISHING UP: 99%");
    }

    #[test]
    fn a_record_is_about_its_folder_however_the_system_spells_it() {
        let record = Record { content: "/Games/Battlefront Eternal/game-data".into(), ..Default::default() };
        assert!(record.is_for(Path::new("/Games/Battlefront Eternal/game-data")));
        assert!(record.is_for(Path::new("/Games/Battlefront Eternal/./game-data")));
        assert!(!record.is_for(Path::new("/Games/Battlefront Eternal/other")));
        // Windows and macOS do not tell upper from lower case in a path; Linux does.
        let other_case = record.is_for(Path::new("/games/battlefront eternal/GAME-DATA"));
        assert_eq!(other_case, !cfg!(target_os = "linux"));
    }

    #[test]
    fn the_record_follows_each_game_of_one_content_folder() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let content = dir.join("game-data");
        assert!(pending(&dir, &content).is_empty());
        remember(&dir, &content, GameFamily::Swbf1);
        remember(&dir, &content, GameFamily::Swbf2);
        remember(&dir, &content, GameFamily::Swbf2);
        assert_eq!(pending(&dir, &content), vec![GameFamily::Swbf1, GameFamily::Swbf2]);
        assert!(!pending_for(&dir, &dir.join("other"), GameFamily::Swbf1));
        forget(&dir, &content, GameFamily::Swbf1);
        assert!(pending_for(&dir, &content, GameFamily::Swbf2) && !pending_for(&dir, &content, GameFamily::Swbf1));
        forget(&dir, &content, GameFamily::Swbf2);
        assert!(!dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_queued_game_is_kept_with_its_copy_until_it_is_prepared() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-queued-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let content = dir.join("game-data");
        let copy = dir.join("Star Wars Battlefront II");
        // PLAY NOW on the 2004 game with the 2005 game queued after it.
        remember(&dir, &content, GameFamily::Swbf1);
        queue_game(&dir, &content, GameFamily::Swbf2, &copy);
        queue_game(&dir, &content, GameFamily::Swbf2, &copy);
        assert_eq!(queued(&dir, &content), vec![(GameFamily::Swbf2, copy.clone())]);
        assert!(queued_for(&dir, &content, GameFamily::Swbf2) && !queued_for(&dir, &content, GameFamily::Swbf1));
        assert!(!queued_for(&dir, &dir.join("elsewhere"), GameFamily::Swbf2));
        let mut session = Session::default();
        assert_eq!(session.next(&dir, &content), Some((GameFamily::Swbf2, Some(copy.clone()))));
        session.fail(&content, GameFamily::Swbf2, true, None);
        let notice = session.notices.pop_front().unwrap();
        // A folder still in use is not a failure: nothing is said, and it is tried again later.
        let mut busy = Session::default();
        assert!(!busy.wait_for_folder(None) && !busy.wait_for_folder(Some("No space left on device")));
        for _ in 0..12 {
            assert!(busy.wait_for_folder(Some("Another preparation is already running in /games")));
        }
        assert!(busy.next(&dir, &content).is_none() && busy.notices.is_empty() && busy.can_run(&content, GameFamily::Swbf2));
        assert!(!busy.wait_for_folder(Some("Another preparation is already running in /games")));
        assert!(notice.contains("2005") && notice.contains("the next time you start"));
        assert_eq!(session.next(&dir, &content), Some((GameFamily::Swbf1, None)));
        // The 2004 optional work ends first; the record stays for the queued game.
        forget(&dir, &content, GameFamily::Swbf1);
        assert_eq!(session.next(&dir, &content), None);
        assert_eq!(Session::default().next(&dir, &content), Some((GameFamily::Swbf2, Some(copy))));
        assert!(anything_left(&dir, &content) && dir.join(FILE).exists());
        // Its core is in: off the queue, its own optional work next.
        unqueue(&dir, &content, GameFamily::Swbf2);
        remember(&dir, &content, GameFamily::Swbf2);
        session.prepared(&content, GameFamily::Swbf2);
        assert_eq!(session.next(&dir, &content), Some((GameFamily::Swbf2, None)));
        assert!(queued(&dir, &content).is_empty() && pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        assert!(!anything_left(&dir, &content) && !dir.join(FILE).exists());
        // A record from before games were queued still reads.
        std::fs::write(dir.join(FILE), format!("{{\"content\":{:?},\"families\":[\"swbf1\"]}}", content.to_string_lossy())).unwrap();
        assert_eq!(pending(&dir, &content), vec![GameFamily::Swbf1]);
        assert!(queued(&dir, &content).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prepared_2005_map_without_its_water_record_is_left_to_the_background() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-water-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(tree.join("maps/tat3")).unwrap();
        // No receipt: nothing prepared, nothing to write.
        assert!(!swbf2_water_missing(&content, 15));
        // An older generation or an unfinished receipt is never asked: its core would be prepared again.
        std::fs::write(tree.join(".prepare-swbf2.json"), r#"{"swbf2Version":14,"complete":true,"done":["map:tat3"]}"#).unwrap();
        assert!(!swbf2_water_missing(&content, 15));
        std::fs::write(tree.join(".prepare-swbf2.json"), r#"{"swbf2Version":15,"complete":false,"done":["map:tat3"]}"#).unwrap();
        assert!(!swbf2_water_missing(&content, 15));
        note_swbf2_water(&dir, &content, None);
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        std::fs::write(tree.join(".prepare-swbf2.json"), r#"{"swbf2Version":15,"complete":true,"done":["map:tat3","map:geo1","side:imp"]}"#).unwrap();
        assert!(swbf2_water_missing(&content, 15));
        note_swbf2_water(&dir, &content, Some(15));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        for map in ["tat3", "geo1"] {
            std::fs::create_dir_all(tree.join("water").join(map)).unwrap();
            std::fs::write(tree.join("water").join(map).join("water.json"), r#"{"water":null}"#).unwrap();
        }
        assert!(!swbf2_water_missing(&content, 15));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prepared_2005_side_without_its_pieces_is_left_to_the_background() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-pieces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(tree.join("sides/cis")).unwrap();
        let receipt = |version: u32, complete: bool, rows: &str| {
            let text = format!(
                r#"{{"swbf2Version":{version},"complete":{complete},"done":["map:geo1","side:cis","side:rep"],"outputs":{{"*":[{rows}]}}}}"#
            );
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        // No receipt: nothing prepared, nothing to build.
        assert!(swbf2_pieces_missing(&content, 15).is_empty());
        receipt(15, true, "");
        assert_eq!(swbf2_pieces_missing(&content, 15), ["cis", "rep"]);
        // An older generation, or a tree not finished: never a background run.
        receipt(14, true, "");
        assert!(swbf2_pieces_missing(&content, 15).is_empty());
        receipt(15, false, "");
        assert!(swbf2_pieces_missing(&content, 15).is_empty());
        note_swbf2_pieces(&dir, &content, Some(15));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        note_swbf2_pieces(&dir, &content, None);
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        receipt(15, true, "");
        note_swbf2_pieces(&dir, &content, Some(15));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        // Packs on disk and listed at their sizes: nothing missing. Unlisted, or the wrong size
        // (damaged): missing again, so it is rebuilt.
        for side in ["cis", "rep"] {
            std::fs::create_dir_all(tree.join("pieces").join(side)).unwrap();
            std::fs::write(tree.join("pieces").join(side).join("chunks.json"), r#"{"models":{}}"#).unwrap();
        }
        // A pack built before it held the dropped power-ups' models (no pickups.json): built again.
        receipt(15, true, r#"["pieces/cis/chunks.json",13],["pieces/rep/chunks.json",13]"#);
        assert_eq!(swbf2_pieces_missing(&content, 15), ["cis", "rep"], "packs without the power-ups");
        for side in ["cis", "rep"] {
            std::fs::write(tree.join("pieces").join(side).join("pickups.json"), r#"{"models":[]}"#).unwrap();
        }
        assert_eq!(swbf2_pieces_missing(&content, 15), ["cis", "rep"], "files the receipt does not list");
        let both = r#"["pieces/cis/chunks.json",13],["pieces/rep/chunks.json",13],["pieces/cis/pickups.json",13],["pieces/rep/pickups.json",13]"#;
        receipt(15, true, both);
        assert!(swbf2_pieces_missing(&content, 15).is_empty());
        receipt(15, true, &format!(r#"{both},["pieces/rep/chunks.bin",40]"#));
        assert_eq!(swbf2_pieces_missing(&content, 15), ["rep"], "a listed file missing");
        // A finished run that could not build rep: not asked for again at the next start.
        pieces_tried(&dir, &content, Some(15));
        note_swbf2_pieces(&dir, &content, Some(15));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prepared_2005_map_without_its_attached_set_pieces_is_left_to_the_background() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-attached-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(tree.join("maps/tat3")).unwrap();
        let receipt = |version: u32, complete: bool, rows: &str| {
            let text = format!(
                r#"{{"swbf2Version":{version},"complete":{complete},"done":["map:tat3","map:geo1","side:cis"],"outputs":{{"*":[{rows}]}}}}"#
            );
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        assert!(swbf2_attached_missing(&content, 15).is_empty());
        receipt(15, true, "");
        assert_eq!(swbf2_attached_missing(&content, 15), ["tat3", "geo1"]);
        receipt(14, true, "");
        assert!(swbf2_attached_missing(&content, 15).is_empty());
        receipt(15, false, "");
        assert!(swbf2_attached_missing(&content, 15).is_empty());
        receipt(15, true, "");
        note_swbf2_attached(&dir, &content, Some(15));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        for map in ["tat3", "geo1"] {
            std::fs::create_dir_all(tree.join("attached").join(map)).unwrap();
            std::fs::write(tree.join("attached").join(map).join("props.json"), r#"{"instances":[]}"#).unwrap();
        }
        assert_eq!(swbf2_attached_missing(&content, 15), ["tat3", "geo1"], "unlisted files");
        receipt(15, true, r#"["attached/tat3/props.json",16],["attached/geo1/props.json",16]"#);
        assert!(swbf2_attached_missing(&content, 15).is_empty());
        receipt(15, true, r#"["attached/tat3/props.json",16],["attached/geo1/props.json",16],["attached/tat3/props.bin",40]"#);
        assert_eq!(swbf2_attached_missing(&content, 15), ["tat3"], "listed file missing");
        attached_tried(&dir, &content, Some(15));
        note_swbf2_attached(&dir, &content, Some(15));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prepared_2005_tree_without_the_menu_movies_list_is_left_to_the_background() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-movies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(&tree).unwrap();
        let receipt = |version: u32, complete: bool, rows: &str| {
            let text = format!(
                r#"{{"swbf2Version":{version},"complete":{complete},"done":["map:tat3"],"outputs":{{"*":[{rows}]}}}}"#
            );
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        assert!(!swbf2_movies_missing(&content, 15), "no record");
        receipt(15, true, "");
        assert!(swbf2_movies_missing(&content, 15));
        receipt(14, true, "");
        assert!(!swbf2_movies_missing(&content, 15), "an older generation is prepared again instead");
        receipt(15, false, "");
        assert!(!swbf2_movies_missing(&content, 15), "an unfinished preparation writes it itself");
        receipt(15, true, "");
        note_swbf2_movies(&dir, &content, Some(15));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        std::fs::create_dir_all(tree.join("movies")).unwrap();
        std::fs::write(tree.join("movies/manifest.json"), "{}").unwrap();
        assert!(swbf2_movies_missing(&content, 15), "on disk but not listed");
        receipt(15, true, r#"["movies/manifest.json",2]"#);
        assert!(!swbf2_movies_missing(&content, 15));
        receipt(15, true, r#"["movies/manifest.json",9]"#);
        assert!(swbf2_movies_missing(&content, 15), "listed at another size");
        // A finished run that could not write it: not asked for again at the next start.
        movies_tried(&dir, &content, Some(15));
        note_swbf2_movies(&dir, &content, Some(15));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A library prepared before the reticle's shapes existed gains them in the menu's background
    // run: it stays complete, nothing asks to prepare again.
    #[test]
    fn a_prepared_2005_tree_without_the_reticle_shapes_is_left_to_the_background() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-reticles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(&tree).unwrap();
        let receipt = |version: u32, complete: bool, rows: &str| {
            let text = format!(
                r#"{{"swbf2Version":{version},"complete":{complete},"done":["map:tat3"],"outputs":{{"*":[{rows}]}}}}"#
            );
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        assert!(!swbf2_reticles_missing(&content, 16), "no record");
        receipt(16, true, "");
        assert!(swbf2_reticles_missing(&content, 16));
        receipt(16, false, "");
        assert!(!swbf2_reticles_missing(&content, 16), "an unfinished preparation writes them itself");
        receipt(16, true, "");
        note_swbf2_reticles(&dir, &content, Some(16));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        std::fs::create_dir_all(tree.join("reticles")).unwrap();
        std::fs::write(tree.join("reticles/shapes.json"), "{}").unwrap();
        receipt(16, true, r#"["reticles/shapes.json",2]"#);
        assert!(!swbf2_reticles_missing(&content, 16));
        receipt(16, true, "");
        // A finished run that could not write them: not asked for again at the next start.
        reticles_tried(&dir, &content, Some(16));
        note_swbf2_reticles(&dir, &content, Some(16));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A library prepared before the 2005 menu's music existed gains them in the menu's background
    // run: it stays complete, nothing asks to prepare again.
    #[test]
    fn a_prepared_2005_tree_without_the_menu_music_is_left_to_the_background() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-music-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(&tree).unwrap();
        let receipt = |version: u32, complete: bool, rows: &str| {
            let text = format!(
                r#"{{"swbf2Version":{version},"complete":{complete},"done":["map:tat3"],"outputs":{{"*":[{rows}]}}}}"#
            );
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        assert_eq!(swbf2_music_ready(&content, 16), None, "no record");
        receipt(16, true, "");
        assert_eq!(swbf2_music_ready(&content, 16), Some(false));
        receipt(16, false, "");
        assert_eq!(swbf2_music_ready(&content, 16), None, "an unfinished preparation writes it itself");
        receipt(16, true, "");
        note_swbf2_music(&dir, &content, Some(16));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        std::fs::create_dir_all(tree.join("music")).unwrap();
        std::fs::write(tree.join("music/music.json"), "{}").unwrap();
        receipt(16, true, r#"["music/music.json",2]"#);
        assert!(!music_tried(&dir, &content, Some(16)), "no reload for an empty manifest");
        let music = br#"{"music":[{"file":"/music/main.opus"}]}"#;
        std::fs::write(tree.join("music/music.json"), music).unwrap();
        receipt(16, true, &format!(r#"["music/music.json",{}],["music/main.opus",5]"#, music.len()));
        assert!(!music_tried(&dir, &content, Some(16)), "no reload for a missing track");
        std::fs::write(tree.join("music/main.opus"), b"audio").unwrap();
        assert!(music_tried(&dir, &content, Some(16)), "load the new track");
        receipt(16, true, "");
        // A finished run that could not write it: not asked for again at the next start.
        music_tried(&dir, &content, Some(16));
        note_swbf2_music(&dir, &content, Some(16));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_installed_game_without_a_tools_folder_beside_it_reads_the_generation_it_carries() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("resources/tools")).unwrap();
        let carried = bfe_desktop::swbf2_tree::swbf2_tools(None).unwrap().generation;
        assert_eq!(tools_generation(&dir), Some(carried), "an installed package: tools under resources/");
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        std::fs::write(
            dir.join("tools/content-version.json"),
            r#"{"state":2,"maps":16,"sides":3,"common":2,"swbf2":9,"swbf2Lock":"stdin","swbf2Outputs":1}"#,
        )
        .unwrap();
        assert_eq!(tools_generation(&dir), Some(9), "a checkout's own tools");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prepared_2005_map_without_its_haze_is_left_to_the_background_once() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-haze-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(tree.join("haze/dag1")).unwrap();
        let receipt = |rows: &str| {
            let text = format!(r#"{{"swbf2Version":15,"complete":true,"done":["map:dag1","map:end1"],"outputs":{{"*":[{rows}]}}}}"#);
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        receipt("");
        assert_eq!(swbf2_haze_missing(&content, 15), ["dag1", "end1"]);
        assert!(swbf2_haze_missing(&content, 14).is_empty(), "an older tree is prepared again, not patched");
        note_swbf2_haze(&dir, &content, Some(15));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        std::fs::write(tree.join("haze/dag1/haze.json"), "{}").unwrap();
        receipt(r#"["haze/dag1/haze.json",2]"#);
        assert_eq!(swbf2_haze_missing(&content, 15), ["end1"]);
        haze_tried(&dir, &content, Some(15));
        note_swbf2_haze(&dir, &content, Some(15));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2), "a map a finished run could not build is not asked again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prepared_2005_map_without_its_sky_colors_is_left_to_the_background_once() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-domes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = dir.join("game-data");
        let tree = content.join("swbf2").join(".content");
        std::fs::create_dir_all(tree.join("domes/dag1")).unwrap();
        let receipt = |rows: &str| {
            let text = format!(r#"{{"swbf2Version":15,"complete":true,"done":["map:dag1","map:end1"],"outputs":{{"*":[{rows}]}}}}"#);
            std::fs::write(tree.join(".prepare-swbf2.json"), text).unwrap();
        };
        receipt("");
        assert_eq!(swbf2_domes_missing(&content, 15), ["dag1", "end1"]);
        assert!(swbf2_domes_missing(&content, 14).is_empty(), "an older tree is prepared again, not patched");
        note_swbf2_domes(&dir, &content, Some(15));
        assert!(pending_for(&dir, &content, GameFamily::Swbf2));
        forget(&dir, &content, GameFamily::Swbf2);
        std::fs::write(tree.join("domes/dag1/colors.json"), "{}").unwrap();
        receipt(r#"["domes/dag1/colors.json",2]"#);
        assert_eq!(swbf2_domes_missing(&content, 15), ["end1"]);
        domes_tried(&dir, &content, Some(15));
        note_swbf2_domes(&dir, &content, Some(15));
        assert!(!pending_for(&dir, &content, GameFamily::Swbf2), "a map a finished run could not build is not asked again");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
