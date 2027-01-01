//! Ordered overlay composition of enabled mods (docs/mods-internals.md).
//!
//! Each prepared mod stores its own prepared files beside the library under
//! `mods/<id>/prepared/<generation>/`. When mods that change a battle are
//! enabled for a game (and "Classic only" is off), [`compose_root_held`] builds a
//! cached content root under `mods/.overlay/` by hard-linking the library's
//! files for the battle's map and applying each mod in load order (later
//! wins): the mod that plays the map and every replacement mod alike. Shared
//! index manifests (`audio/index.json`, `common/hud/presentation.json`,
//! `common/shell/load2.json`, `common/common.json`, `common/shell/shell.json`,
//! `firstperson/manifest.json`, `missions.json`) are merged with what of each
//! mod's differs from the library's; the first-person animations bank by bank
//! and the text tables word by word; the Enhanced sound item by item, each
//! sample and stream from the mod whose bytes play. No file of the library is
//! ever modified.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bfe_family::GameFamily;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::enhanced::{is_enhanced_stream, EnhancedSound, LinkFolder};
use crate::files::read_file;
use crate::layout::family_dir;
use crate::mods::{ModFileAction, ModKind, ModOptionScope, ModRecord, SHADER_PATCH_LOOK_FILE};
use crate::mods_changes::{ModChanges, CHANGES_FILE};
use crate::value::{Object as JsObject, Value as JsValue};

/// Hidden folder inside `mods/` holding materialized overlay roots.
pub const OVERLAY_CACHE_DIR: &str = ".overlay";

/// Filename written at a composed overlay family root when an active mod has
/// configurable options, recording the effective choices, disabled targets and
/// marker flags for runtime scripts.
pub const COMPOSED_OPTIONS_FILE: &str = "mod-options.json";

const READY_MARKER: &str = ".overlay-ready";
const MENU_KEY: &str = "menus1|";
const MENU_CATALOGS: &str = ".menu-catalogs";
const MOD_RECEIPT: &str = ".prepare-mod.json";
const MOD_OPTIONS_RECEIPT: &str = ".prepare-mod-options.json";
const OPTIONS_SUBDIR: &str = ".options";
const LOCK_FILE: &str = ".prepare.lock";
/// The installer's own notes to the preparation tools. Earlier versions wrote them where a 2004
/// mod's prepared files go, so its receipt lists them although they are gone once it is prepared.
pub const TOOL_INPUT_FILES: [&str; 2] = [".replaces.json", ".options-spec.json"];
/// How [`validate_prepared`] starts when a file a preparation finished with is gone or cut short:
/// preparing the mod again from its kept files puts it back.
pub const DAMAGED_FILE: &str = "Missing or damaged prepared file";
const MAX_MANIFEST_BYTES: u32 = 64 * 1024 * 1024;
const MAX_CACHED_OVERLAYS: usize = 8;

/// Directories copied/linked from the 2004 library root (which may sit beside
/// the 2005 tree or unrelated files).
const SWBF1_LIBRARY_DIRS: &[&str] = &["audio", "common", "sides"];

/// Relative path prefixes permitted when overlaying a player's own cosmetic-only
/// replacement mods in an online session: never anything the simulation reads (a 2005 mod's
/// Shader Patch look, [`SHADER_PATCH_LOOK_FILE`], is read by drawing alone).
const COSMETIC_PREFIXES: &[&str] = &["audio/", "common/shell/", "common/hud/", SHADER_PATCH_LOOK_FILE];

static WORK_SEQ: AtomicU32 = AtomicU32::new(1);

/// One replacement layer to apply on top of a base content root.
pub(crate) struct OverlayLayer<'a> {
    pub record: &'a ModRecord,
    pub prepared_dir: PathBuf,
    /// When true, only cosmetic asset paths (`audio/`, `common/shell/`,
    /// `common/hud/`, the Shader Patch look) are applied so simulation admission digests
    /// cannot change.
    pub cosmetic_only: bool,
    /// Player's saved option choices for this mod (`group_id -> choice_id`).
    pub selected_options: BTreeMap<String, String>,
    /// When false (online session), `ServerChoice` options stay at their default.
    pub allow_server_scope: bool,
    /// Whether this mod plays the battle's map (the last mod in load order that offers it): its
    /// missions and its map's loading entries come along, and on a map the library lacks no other
    /// layer's files of that map.
    pub plays_map: bool,
    /// Whether the battle's mission is played on another world of the map than this mod's: none of
    /// its files of the map are read ([`settle_worlds`]).
    pub other_world: bool,
    /// The id the server declares the mod by (a player's copy may be installed under another):
    /// what its server-chosen options are recorded under for the gameplay fingerprint.
    pub server_id: &'a str,
}

#[derive(Debug, Default)]
struct ResolvedLayerOptions {
    choices: BTreeMap<String, String>,
    omit_prepared: Vec<String>,
    restore_stock_banks: BTreeSet<String>,
    extra_overlays: Vec<String>,
    flag_files: BTreeMap<String, bool>,
    disabled_targets: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverlayReceipt {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    swbf2_version: Option<u32>,
    #[serde(default)]
    overlay_files: Option<Vec<String>>,
    #[serde(default)]
    complete: Option<bool>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    option_files: Vec<String>,
    #[serde(default)]
    overlay_sizes: Option<Vec<Option<usize>>>,
}

/// Work on the mods' files that a menu waits for ([`watched`]): how many files it has been
/// through, and whether to give it up.
#[derive(Debug, Default)]
pub struct ModWork {
    stop: AtomicBool,
    files: AtomicUsize,
}

impl ModWork {
    /// Gives the work up at its next file. What it had not finished is as if never begun.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Files checked and linked so far.
    pub fn files(&self) -> usize {
        self.files.load(Ordering::Relaxed)
    }
}

struct Watched {
    work: Arc<ModWork>,
    /// The prepared folders this work has checked: one read of the menus asks for each several times.
    checked: BTreeMap<PathBuf, Result<Option<u32>, String>>,
}

thread_local! {
    static WATCHED: std::cell::RefCell<Option<Watched>> = const { std::cell::RefCell::new(None) };
}

/// Runs `job` on this thread as `work`: it counts its files there and ends early once told to
/// stop, and each mod's prepared files are checked once however often it asks.
pub fn watched<T>(work: &Arc<ModWork>, job: impl FnOnce() -> T) -> T {
    struct Restore(Option<Watched>);
    impl Drop for Restore {
        fn drop(&mut self) {
            WATCHED.set(self.0.take());
        }
    }
    let _restore = Restore(WATCHED.replace(Some(Watched { work: Arc::clone(work), checked: BTreeMap::new() })));
    job()
}

/// Whether the work this thread runs ([`watched`]) was told to stop; never outside one.
pub fn work_stopped() -> bool {
    WATCHED.with_borrow(|watched| watched.as_ref().is_some_and(|w| w.work.is_stopped()))
}

/// One more file of the work this thread runs ([`watched`]); an error once it was told to stop.
fn next_file() -> Result<(), String> {
    WATCHED.with_borrow(|watched| match watched {
        Some(w) if w.work.is_stopped() => Err("Stopped.".to_string()),
        Some(w) => {
            w.work.files.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        None => Ok(()),
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Check the mod's own delta before any library files can hide a missing product.
/// Older standalone roots without an installer record can still be walked.
pub fn validate_prepared(record: &ModRecord, root: &Path) -> Result<(), String> {
    validated_preparation_version(record, root).map(|_| ())
}

/// The mod tools' receipt version is separate from the base library generation.
/// Return it with the checks so the manager can suggest a refresh without a second read.
pub fn validated_preparation_version(record: &ModRecord, root: &Path) -> Result<Option<u32>, String> {
    if let Some(known) = WATCHED.with_borrow(|watched| watched.as_ref()?.checked.get(root).cloned()) {
        return known;
    }
    let result = check_preparation(record, root);
    WATCHED.with_borrow_mut(|watched| {
        if let Some(watched) = watched.as_mut().filter(|w| !w.work.is_stopped()) {
            watched.checked.insert(root.to_path_buf(), result.clone());
        }
    });
    result
}

fn check_preparation(record: &ModRecord, root: &Path) -> Result<Option<u32>, String> {
    #[cfg(test)]
    CHECKS.set(CHECKS.get() + 1);
    let dir = family_dir(root, record.game);
    let path = dir.join(MOD_RECEIPT);
    let managed = record.installed_at.is_some();
    if record.needs_swbf2_refresh() {
        return Err(format!("{} was prepared for a different version of the Battlefront II game data.", record.name));
    }
    if !managed && !path.exists() {
        return Ok(None);
    }
    if !dir.is_dir() {
        return Err(format!("Missing prepared {} folder for {}.", record.game.as_str(), record.name));
    }
    let bytes = read_file(&path, MAX_MANIFEST_BYTES).map_err(|e| format!("Cannot read {} for {} ({e}).", path.display(), record.name))?;
    let receipt: OverlayReceipt = serde_json::from_slice(&bytes).map_err(|e| format!("Damaged {} for {} ({e}).", path.display(), record.name))?;
    if record.game == GameFamily::Swbf2
        && receipt.swbf2_version.is_some_and(|version| {
            !crate::mods::swbf2_layout_matches(version) || Some(version) != record.prepared_generation
        })
    {
        return Err(format!("The prepared Battlefront II files for {} need updating.", record.name));
    }
    if receipt.complete == Some(false)
        || (managed && (receipt.complete != Some(true) || receipt.family.is_none()))
        || receipt.family.as_deref().is_some_and(|game| game != record.game.as_str())
        || (receipt.family.is_some() && receipt.overlay_files.is_none())
    {
        return Err(format!("Incomplete or incompatible preparation record for {}.", record.name));
    }
    let files = receipt.overlay_files.unwrap_or_default();
    if receipt.overlay_sizes.as_ref().is_some_and(|sizes| sizes.len() != files.len()) {
        return Err(format!("Incomplete file list for {}.", record.name));
    }
    for (index, rel) in files.iter().chain(&receipt.option_files).enumerate() {
        next_file()?;
        if TOOL_INPUT_FILES.contains(&rel.as_str()) {
            continue;
        }
        let size = receipt.overlay_sizes.as_ref().and_then(|sizes| sizes.get(index)).copied().flatten();
        if !is_safe_rel_path(rel) {
            return Err(format!("{DAMAGED_FILE} {rel} in {}.", record.name));
        }
        // Query the file itself. On Windows a directory entry can still have
        // the old length after a write through another hard link.
        if !dir.join(rel).metadata().is_ok_and(|m| {
            m.is_file() && size.is_none_or(|n| usize::try_from(m.len()) == Ok(n))
        }) {
            return Err(format!("{DAMAGED_FILE} {rel} in {}.", record.name));
        }
    }
    // Only installed records promise every choice. Loose presentation roots
    // may have a file list without carrying the source mod's options.
    if !managed {
        return Ok(None);
    }
    for option in record.options.iter().flat_map(|group| &group.choices) {
        for sub in option.prepared_overlay.iter().chain(option.conditional_overlays.iter().filter_map(|c| c.prepared_overlay.as_ref())) {
            if !is_safe_rel_path(sub) || !dir.join(sub).is_dir() {
                return Err(format!("Missing prepared option {sub} in {}.", record.name));
            }
        }
    }
    Ok(receipt.version)
}

// Battle composition can fail independently of the prepared files. Report the
// last failure to the local manager without rewriting an install being updated.
static OVERLAY_ERRORS: std::sync::Mutex<BTreeMap<PathBuf, String>> = std::sync::Mutex::new(BTreeMap::new());

pub fn overlay_error(root: &Path) -> Option<String> {
    OVERLAY_ERRORS.lock().ok()?.get(root).cloned()
}

/// Each mod's entry of the [`COMPOSED_OPTIONS_FILE`] at `family_root` (a composed root's family
/// folder), in load order (the first loads first, so a reader that takes one value from several mods
/// takes the last); empty when there is no such file.
pub fn composed_options(family_root: &Path) -> Vec<(String, Value)> {
    let Some(Value::Object(mut root)) = read_file(&family_root.join(COMPOSED_OPTIONS_FILE), MAX_MANIFEST_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    else {
        return Vec::new();
    };
    let Some(Value::Object(mut mods)) = root.remove("mods") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(mods.len());
    for id in root.get("order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if let Some(entry) = mods.remove(id) {
            out.push((id.to_string(), entry));
        }
    }
    out.extend(mods);
    out
}

/// File in a composed root that a battle's hold locks shared ([`hold_overlay`]) and a removal
/// locks whole. It names the composition, as the ready marker does after the key, so a lock
/// taken on a root that was moved away meanwhile is told apart from one on the root at the path.
const HOLD_FILE: &str = ".overlay-hold";
/// File in a work folder that its builder locks while the composition is built in it.
const BUILD_LOCK: &str = ".overlay-build";
/// Start of the name of the file beside the roots of a cache folder (`.publishing-<instance>`)
/// that a builder locks while it publishes the root it built: from before the root is renamed onto
/// its name until the builder holds it by its hold file. Windows renames no folder with a file
/// open in it, so the builder cannot hold the root through the rename; this keeps a prune or trim
/// off it meanwhile ([`remove_root`]).
const PUBLISHING: &str = ".publishing-";
/// How long a work folder, a root being moved away or a publishing file is left alone without
/// its lock: made but not yet locked, or left but not yet published.
const PASSING_GRACE: Duration = Duration::from_secs(60);

/// The mods folder may live on another drive. Its cache must be a directory of
/// its own, never a link into the library or another folder.
fn cache_directory(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Removes the cached roots in `.overlay/` under `mods_dir`, except those a battle holds
/// ([`hold_overlay`]) and the folders a composition is being built in or moved away from: a server
/// playing one goes on reading it while a mod is prepared or removed beside it. `now` is the
/// caller's clock: the simulation's crates read none (docs/invariants.md rule 2).
pub fn prune_overlay_cache(mods_dir: &Path, now: SystemTime) {
    let dir = mods_dir.join(OVERLAY_CACHE_DIR);
    if !cache_directory(&dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut removed = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_passing(&name) {
            if !in_progress(&path, now) {
                removed |= fs::remove_dir_all(&path).is_ok();
            }
        } else if path.is_dir() {
            removed |= remove_root(&path, &dir.join(format!(".stale-{name}-{}", unique_suffix())));
        } else if name.starts_with(PUBLISHING) {
            // A builder's while it publishes; one a builder that stopped left goes once it is old.
            let locked = fs::File::open(&path).is_ok_and(|file| matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
            let young = fs::metadata(&path)
                .and_then(|m| m.modified())
                .is_ok_and(|made| now.duration_since(made).unwrap_or_default() <= PASSING_GRACE);
            if !locked && !young {
                removed |= fs::remove_file(&path).is_ok();
            }
        } else {
            removed |= fs::remove_file(&path).is_ok();
        }
    }
    // An already empty directory may be between the two mkdirs that start
    // a composition. Repeated prunes must not keep removing it under the
    // builder. Only the prune that cleared a cache tries to remove its shell.
    if removed {
        let _ = fs::remove_dir(&dir);
    }
}

/// Locks the publishing file of the root `instance` of `cache_dir` ([`PUBLISHING`]) until
/// [`end_publishing`]. On a file system without locks it keeps nothing off, as a hold does not.
pub(crate) fn start_publishing(cache_dir: &Path, instance: &str) -> Option<fs::File> {
    let file = fs::File::create(cache_dir.join(format!("{PUBLISHING}{instance}"))).ok()?;
    let _ = file.lock();
    Some(file)
}

/// Removes the publishing file of the root `instance` of `cache_dir` and lets its lock go.
pub(crate) fn end_publishing(cache_dir: &Path, instance: &str, lock: Option<fs::File>) {
    let _ = fs::remove_file(cache_dir.join(format!("{PUBLISHING}{instance}")));
    drop(lock);
}

/// Whether the builder of the root `instance` of `cache_dir` is publishing it ([`PUBLISHING`]).
fn being_published(cache_dir: &Path, instance: &[u8]) -> bool {
    // An instance is a process and a number (`unique_suffix`): nothing else names a file here.
    let Some(instance) = std::str::from_utf8(instance).ok().filter(|i| i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) else {
        return false;
    };
    fs::File::open(cache_dir.join(format!("{PUBLISHING}{instance}")))
        .is_ok_and(|file| matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

/// A battle's hold on the composed root it is played from ([`hold_overlay`]): while it is
/// kept, neither the battle cache's trim nor a prune takes the root away, in this process or
/// another (a shared lock on the root's hold file).
#[derive(Debug)]
pub struct OverlayHold {
    _lock: fs::File,
}

/// A root a battle is played from, with the hold that keeps it while the battle is played when
/// it is composed ([`hold_overlay`]); none for the library or a mod's prepared folder.
#[derive(Debug)]
pub struct HeldRoot {
    pub root: PathBuf,
    pub hold: Option<OverlayHold>,
}

impl HeldRoot {
    pub(crate) fn unheld(root: PathBuf) -> Self {
        Self { root, hold: None }
    }
}

/// Holds `root` for as long as the hold is kept, when it is a composed root; none for any other
/// root (the library, a mod's prepared folder) or one no longer there.
pub fn hold_overlay(root: &Path) -> Option<OverlayHold> {
    hold_composed(root, None)
}

/// [`hold_overlay`] when the root at `root` is the composition of `key` (any with none).
fn hold_composed(root: &Path, key: Option<&str>) -> Option<OverlayHold> {
    let lock = fs::File::open(root.join(HOLD_FILE)).ok()?;
    // Waits while a removal has it (a file system without locks holds nothing).
    let _ = lock.lock_shared();
    // A root is moved away only under the whole lock: the root at the path is the one locked
    // when its marker names the composition the locked file names.
    let instance = read_open(&lock)?;
    let marker = read_file(&root.join(READY_MARKER), 65_536).ok()?;
    let (composed, at_path) = split_marker(&marker)?;
    if key.is_some_and(|key| key.starts_with(MENU_KEY))
        && read_file(&root.join(MENU_CATALOGS), 1024).ok()?.as_slice() != menu_catalogs(root).as_bytes()
    {
        return None;
    }
    (at_path == instance.as_slice() && key.is_none_or(|key| composed == key.as_bytes())).then_some(OverlayHold { _lock: lock })
}

/// Whether a battle holds the composed root `dir` ([`hold_overlay`]).
fn is_held(dir: &Path) -> bool {
    fs::File::open(dir.join(HOLD_FILE)).is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

/// Whether the root at `root` is the composition of `key`.
fn composed_as(root: &Path, key: &str) -> bool {
    if key.starts_with(MENU_KEY) {
        return hold_composed(root, Some(key)).is_some();
    }
    read_file(&root.join(READY_MARKER), 65_536)
        .ok()
        .as_deref()
        .and_then(split_marker)
        .is_some_and(|(composed, _)| composed == key.as_bytes())
}

/// A ready marker's key and the composition it names (its last line).
fn split_marker(marker: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = marker.iter().rposition(|b| *b == b'\n')?;
    Some((&marker[..at], &marker[at + 1..]))
}

/// The bytes of the open file `file` (a hold file: a short name).
fn read_open(file: &fs::File) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(256).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// A name no other folder of this process or another has: the process and a sequence.
pub(crate) fn unique_suffix() -> String {
    format!("{}-{}", std::process::id(), WORK_SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Whether `name` in an overlay cache is a work folder or a root being moved away.
fn is_passing(name: &str) -> bool {
    name.starts_with(".work-") || name.starts_with(".stale-")
}

/// Whether `dir` (a work folder or a root being moved away) may still be in use: its builder or
/// its removal holds its lock, or it is younger than [`PASSING_GRACE`] by `reference`.
fn in_progress(dir: &Path, reference: SystemTime) -> bool {
    let locked = [BUILD_LOCK, HOLD_FILE].iter().any(|name| {
        fs::File::open(dir.join(name)).is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)))
    });
    locked
        || fs::metadata(dir)
            .and_then(|m| m.modified())
            .is_ok_and(|made| reference.duration_since(made).unwrap_or_default() <= PASSING_GRACE)
}

/// Removes the composed root `dir` unless a battle holds it ([`hold_overlay`]) or its builder is
/// publishing it ([`PUBLISHING`]). Under the whole lock of its hold file (no hold is taken
/// meanwhile) it is moved to `aside`, so a hold taken before finds it gone from the path, and
/// deleted there (where the lock keeps it from being moved, on Windows, deleted where it is). No
/// root is published without that file but an earlier version's, which its battles hold by a lock
/// on its ready marker. Whether it is gone.
fn remove_root(dir: &Path, aside: &Path) -> bool {
    let Ok(lock) = fs::File::open(dir.join(HOLD_FILE)) else {
        let held = fs::File::open(dir.join(READY_MARKER))
            .is_ok_and(|marker| matches!(marker.try_lock(), Err(fs::TryLockError::WouldBlock)));
        return !dir.exists() || (!held && fs::remove_dir_all(dir).is_ok());
    };
    if let Err(fs::TryLockError::WouldBlock) = lock.try_lock() {
        return false;
    }
    // Still the root at the path: none was moved away before the lock was taken.
    let at_path = read_file(&dir.join(READY_MARKER), 65_536).ok();
    let Some(instance) = read_open(&lock) else {
        return false;
    };
    if at_path.as_deref().and_then(split_marker).map(|(_, at)| at) != Some(instance.as_slice()) {
        return false;
    }
    // Its builder holds it once it is published; until then the builder's publishing file does.
    if dir.parent().is_some_and(|cache_dir| being_published(cache_dir, &instance)) {
        return false;
    }
    let gone = if fs::rename(dir, aside).is_ok() {
        let _ = fs::remove_dir_all(aside);
        true
    } else {
        fs::remove_dir_all(dir).is_ok()
    };
    drop(lock);
    gone
}

/// Composes (or reuses from cache) a content root under `mods_dir/.overlay/`
/// that layers `layers` (in load order, later wins) over `base_root` for
/// `family` and `map` (empty `map` for shell-only loading).
///
/// Falls back to `base_root` on any I/O error rather than breaking a battle.
/// Held from the moment it is composed ([`hold_overlay`]): no prune or trim takes it before
/// its battle does.
pub(crate) fn compose_root_held(
    mods_dir: &Path,
    base_root: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
) -> HeldRoot {
    if layers.is_empty() {
        return HeldRoot::unheld(base_root.to_path_buf());
    }
    let result = compose_root_checked(&mods_dir.join(OVERLAY_CACHE_DIR), true, base_root, family, map, layers);
    if let Some(mut errors) = OVERLAY_ERRORS.lock().ok().filter(|_| !work_stopped()) {
        for layer in layers {
            if let Err(error) = &result {
                let message = format!("Could not apply {} on {map}. {error} Using the game library.", layer.record.name);
                eprintln!("{message}");
                errors.insert(layer.prepared_dir.clone(), message);
            } else {
                errors.remove(&layer.prepared_dir);
            }
        }
    }
    result.unwrap_or_else(|_| HeldRoot::unheld(base_root.to_path_buf()))
}

/// Hidden folder inside `mods/` holding overlays composed only to be measured
/// ([`MeasureOverlays`]), apart from the battle cache.
pub const MEASURE_DIR: &str = ".overlay-measure";

/// A folder of its own under `mods/.overlay-measure/` for roots composed only to be measured
/// (what a mod or a server's mods do to the play of each battle): apart from the battle cache
/// `mods/.overlay/`, so measuring never evicts a root a battle is played from, and never
/// trimmed, so a root being read is never evicted by the next. Everything in it goes when it is
/// dropped or cleared.
pub struct MeasureOverlays {
    dir: PathBuf,
    checked: std::cell::RefCell<BTreeMap<PathBuf, ModRecord>>,
}

impl MeasureOverlays {
    /// A new, empty measuring folder in `mods_dir`. One an earlier run left (it stopped before
    /// dropping it) goes once it is a day older than this one, made now: the file system's time,
    /// as the trim's ([`trim_cache`]), since the simulation's crates read no clock.
    pub fn new(mods_dir: &Path) -> Self {
        let parent = mods_dir.join(MEASURE_DIR);
        let seq = WORK_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!("{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let made = fs::create_dir_all(&dir).and_then(|()| fs::metadata(&dir)).and_then(|m| m.modified());
        if let (Ok(made), Ok(entries)) = (made, fs::read_dir(&parent)) {
            for entry in entries.flatten() {
                let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| made.duration_since(t).ok());
                if age.is_some_and(|age| age > Duration::from_secs(24 * 60 * 60)) {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
        Self { dir, checked: Default::default() }
    }

    /// One rotation or play check can compose many maps with the same
    /// layers. Keep successful checks for that operation only, even as its
    /// temporary roots are cleared between maps. A new battle checks afresh.
    pub(crate) fn prepared_dir(&self, mods: &Path, record: &ModRecord) -> Option<PathBuf> {
        let dir = record.prepared_dir(mods, record.prepared_generation?);
        if self.checked.borrow().get(&dir) == Some(record) {
            return Some(dir);
        }
        let checked = record.active_prepared_dir(mods)?;
        self.checked.borrow_mut().insert(checked.clone(), record.clone());
        Some(checked)
    }

    /// [`compose_root_held`] into this folder; an error is the caller's (a measure must not read the
    /// base as if the mods were there).
    pub(crate) fn compose(
        &self,
        base_root: &Path,
        family: GameFamily,
        map: &str,
        layers: &[OverlayLayer<'_>],
    ) -> Result<PathBuf, String> {
        if layers.is_empty() {
            return Ok(base_root.to_path_buf());
        }
        // Its own folder is never pruned or trimmed: no hold is kept.
        compose_root_checked(&self.dir, false, base_root, family, map, layers).map(|held| held.root)
    }

    /// Removes every root composed in it so far.
    pub fn clear(&self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Drop for MeasureOverlays {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Composes into `cache_dir` and holds the root composed, trimming the folder to
/// [`MAX_CACHED_OVERLAYS`] when `trim` (the battle cache); a cached root reused counts as just
/// used.
fn compose_root_checked(
    cache_dir: &Path,
    trim: bool,
    base_root: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
) -> Result<HeldRoot, String> {
    if !cache_directory(cache_dir) {
        return Err("The mod cache is not a folder.".into());
    }
    let candidate = family_dir(base_root, family);
    let base_family = if candidate.is_dir() {
        candidate
    } else if family == GameFamily::Swbf2 && crate::layout::is_swbf2_marked_dir(base_root) {
        base_root.to_path_buf()
    } else {
        return Ok(HeldRoot::unheld(base_root.to_path_buf()));
    };
    let clean_map = safe_map_slug(map);
    let mut key = cache_key(&base_family, family, clean_map, layers);
    if map.is_empty() {
        key.insert_str(0, MENU_KEY);
    }
    validate_base(&base_family, family, layers)?;
    let slug = format!("{}-{}-{:08x}{:08x}", family.as_str(), if clean_map.is_empty() { "shell" } else { clean_map }, fnv1a_32(key.as_bytes(), 0x811c_9dc5), fnv1a_32(key.as_bytes(), 0x050c_5d1f));
    // Another composer of the key may publish first, or a prune take a root between its being
    // found and its hold: a few rounds settle it.
    for _ in 0..4 {
        if let Some((root, hold)) = find_composed(cache_dir, &slug, &key) {
            mark_used(cache_dir, &root);
            return Ok(HeldRoot { root, hold: Some(hold) });
        }
        let suffix = unique_suffix();
        let work = cache_dir.join(format!(".work-{slug}-{suffix}"));
        let _ = fs::remove_dir_all(&work);
        if let Err(err) = build_ready(&work, &base_family, family, clean_map, map.is_empty(), layers, &key, &suffix) {
            let _ = fs::remove_dir_all(&work);
            return Err(err);
        }
        // Kept from a prune or trim from before it is renamed onto its name until it is held.
        let publishing = start_publishing(cache_dir, &suffix);
        let held = publish(&work, cache_dir, &slug, &key, &suffix)
            .and_then(|name| hold_composed(&cache_dir.join(&name), Some(key.as_str())).map(|hold| (name, hold)));
        end_publishing(cache_dir, &suffix, publishing);
        if let Some((name, hold)) = held {
            // A menu's work hands over what it read first ([`trim_overlay_cache`]).
            if trim && !WATCHED.with_borrow(Option::is_some) {
                let made = fs::metadata(cache_dir.join(&name)).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
                trim_cache(cache_dir, Some(&name), made);
            }
            return Ok(HeldRoot { root: cache_dir.join(name), hold: Some(hold) });
        }
        let _ = fs::remove_dir_all(&work);
    }
    Err(format!("Failed publishing overlay {}", cache_dir.join(&slug).display()))
}

/// The root of `cache_dir` composing `key`, held: the one named `slug`, else one published
/// beside it while that name was held by another composition ([`publish`]).
fn find_composed(cache_dir: &Path, slug: &str, key: &str) -> Option<(PathBuf, OverlayHold)> {
    let target = cache_dir.join(slug);
    if let Some(hold) = hold_composed(&target, Some(key)) {
        return Some((target, hold));
    }
    let beside = format!("{slug}-");
    fs::read_dir(cache_dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        let named = entry.file_name().to_str().is_some_and(|name| name.starts_with(&beside));
        named.then(|| hold_composed(&path, Some(key))).flatten().map(|hold| (path, hold))
    })
}

/// Older libraries can still play on their own. Check that installed mods can borrow
/// the library's buffers even on a cache hit: a rewrite can keep the receipt's size and time.
fn validate_base(base_family: &Path, family: GameFamily, layers: &[OverlayLayer<'_>]) -> Result<(), String> {
    if family == GameFamily::Swbf2 && layers.iter().any(|layer| layer.record.installed_at.is_some()) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct BaseReceipt {
            swbf2_version: Option<u32>,
            complete: Option<bool>,
        }
        let path = base_family.join(crate::layout::SWBF2_PREPARE_STATE_FILE);
        if path.try_exists().map_err(|error| error.to_string())? {
            let bytes = read_file(&path, MAX_MANIFEST_BYTES).map_err(|error| error.to_string())?;
            let receipt: BaseReceipt = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
            if receipt.swbf2_version.is_some_and(|v| !crate::mods::swbf2_layout_matches(v))
                || receipt.complete == Some(false)
            {
                return Err("Prepare the Battlefront II game data with this version before playing with mods.".into());
            }
        }
    }
    Ok(())
}

/// Builds the composition of `key` in `work` under its build lock, naming it `instance`. Nothing
/// in it is left open: Windows renames no folder with a file open in it, so its builder holds it
/// once it is published ([`PUBLISHING`]); until then a prune or trim leaves it alone as a work
/// folder younger than [`PASSING_GRACE`].
#[allow(clippy::too_many_arguments)]
fn build_ready(
    work: &Path,
    base_family: &Path,
    family: GameFamily,
    map: &str,
    menus: bool,
    layers: &[OverlayLayer<'_>],
    key: &str,
    instance: &str,
) -> Result<(), String> {
    // A prune may take the emptied cache folder away meanwhile: it is made again.
    let mut made = fs::create_dir_all(work);
    for _ in 0..2 {
        if made.is_err() {
            made = fs::create_dir_all(work);
        }
    }
    made.map_err(|e| format!("Failed creating {}: {e}", work.display()))?;
    let build_lock = fs::File::create(work.join(BUILD_LOCK)).map_err(|e| format!("Failed creating {}: {e}", work.display()))?;
    let _ = build_lock.lock();
    build_overlay(work, base_family, family, map, menus, layers)?;
    if menus {
        write_new_file(&work.join(MENU_CATALOGS), menu_catalogs(work).as_bytes())?;
    }
    write_new_file(&work.join(HOLD_FILE), instance.as_bytes())?;
    write_new_file(&work.join(READY_MARKER), format!("{key}\n{instance}").as_bytes())?;
    drop(build_lock);
    let _ = fs::remove_file(work.join(BUILD_LOCK));
    Ok(())
}

/// Publishes the built `work` folder as the root `slug` of `cache_dir` composing `key`. It is
/// renamed onto the name only while the name is free (a folder never replaces another), so a
/// root of the key another composer published meanwhile is kept (none is returned: that one is
/// held instead). A root of another composition under the name (an older build's) gives way
/// unless a battle plays it; then this one is published beside it under a name of its own
/// (`suffix`). The name it is published under.
fn publish(work: &Path, cache_dir: &Path, slug: &str, key: &str, suffix: &str) -> Option<String> {
    let target = cache_dir.join(slug);
    if fs::rename(work, &target).is_ok() {
        return Some(slug.to_string());
    }
    if composed_as(&target, key) {
        return None;
    }
    if remove_root(&target, &cache_dir.join(format!(".stale-{slug}-{suffix}"))) {
        return fs::rename(work, &target).is_ok().then(|| slug.to_string());
    }
    if composed_as(&target, key) {
        return None;
    }
    let beside = format!("{slug}-{suffix}");
    fs::rename(work, cache_dir.join(&beside)).is_ok().then_some(beside)
}

/// One layer's files, its resolved options and what they do to the battle's sound.
struct LayerPlan {
    overlay_family: PathBuf,
    mod_id: String,
    has_options: bool,
    /// Whether the layer brings its class rules (`skins/<id>/rules.json`, crate::mod_rules).
    has_rules: bool,
    cosmetic_only: bool,
    /// Whether the layer is composed as the server's mod ([`OverlayLayer::allow_server_scope`]):
    /// only such a mod's class rules play (crate::mod_rules::PlayRules).
    server_scope: bool,
    /// The option groups the server chooses ([`crate::mods::ModOptionScope::ServerChoice`]), each
    /// with its default choice.
    server_groups: BTreeMap<String, String>,
    /// The id the server declares the mod by ([`OverlayLayer::server_id`]).
    server_id: String,
    base_files: Vec<String>,
    extra_overlays: Vec<(PathBuf, Vec<String>)>,
    options: ResolvedLayerOptions,
    /// Banks whose own sound the layer brings (`sound.json`, `bank.bin`: its own files and its
    /// options' extra overlays, less the banks an option restores to stock), lower case.
    banks: BTreeSet<String>,
    /// Banks of the library whose index (`sound.json`) the layer made for missions it adds to the
    /// battle's map, with the library's samples: the index adds what it names to the composed one
    /// ([`merge_bank_index`]), and the bank's sound is not the layer's. Lower case.
    indexed_banks: BTreeSet<String>,
}

/// Whether the menus read `rel` of a root composed for them. Of the mods' maps they read what the
/// maps and missions are, never the worlds: nearly every file of a mod with many maps is one of
/// those. The 2005 game's menus play their sound from the library, so its samples stay out too.
fn menus_read(family: GameFamily, rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    if lower.starts_with("maps/") {
        return lower.ends_with(".json") && !lower.ends_with("/ktx2.json");
    }
    !(family == GameFamily::Swbf2 && lower.starts_with("audio/") && lower.ends_with(".bin"))
}

/// `menus`: the root is composed for the menus alone ([`menus_read`]).
fn build_overlay(
    work: &Path,
    base_family: &Path,
    family: GameFamily,
    map: &str,
    menus: bool,
    layers: &[OverlayLayer<'_>],
) -> Result<(), String> {
    let work_family = family_dir(work, family);
    fs::create_dir_all(&work_family).map_err(|e| format!("Failed creating {}: {e}", work_family.display()))?;

    // Collect every overlay's file list, resolved options and sound up front, so whose sound each
    // item plays is known before anything is linked.
    let mut plans: Vec<LayerPlan> = Vec::with_capacity(layers.len());
    let mut any_mod_has_options = false;
    // Mods add missions to a map of the library each with its own files of it over the library's.
    let stock_map = !map.is_empty() && base_family.join("maps").join(map).is_dir();
    for layer in layers {
        let overlay_family = family_dir(&layer.prepared_dir, family);
        let has_options = !layer.record.options.is_empty();
        let resolved = resolve_layer_options(layer);
        if has_options {
            any_mod_has_options = true;
        }
        if !overlay_family.is_dir() {
            if has_options {
                plans.push(LayerPlan {
                    overlay_family,
                    mod_id: layer.record.id.clone(),
                    has_options,
                    has_rules: false,
                    cosmetic_only: layer.cosmetic_only,
                    server_scope: layer.allow_server_scope,
                    server_groups: server_groups(layer),
                    server_id: layer.server_id.to_string(),
                    base_files: Vec::new(),
                    extra_overlays: Vec::new(),
                    options: resolved,
                    banks: BTreeSet::new(),
                    indexed_banks: BTreeSet::new(),
                });
            }
            continue;
        }
        let (mut base_files, mut layer_banks) =
            collect_layer_files(&overlay_family, Some(base_family), layer.cosmetic_only)?;
        if menus {
            base_files.retain(|rel| menus_read(family, rel));
        }
        let offers_map = !map.is_empty() && layer.record.missions.iter().any(|m| m.map.eq_ignore_ascii_case(map));
        if layer.other_world {
            base_files.retain(|rel| !is_map_file(rel, map));
        } else if layer.plays_map || (stock_map && offers_map) {
            // A mod with missions on the battle's map brings them and its maps' loading entries
            // (written into a root of its own after its files were listed).
            for rel in ["missions.json", "common/shell/load2.json"] {
                if overlay_family.join(rel).is_file() && !base_files.iter().any(|have| have == rel) {
                    base_files.push(rel.to_string());
                }
            }
        } else if offers_map {
            // A map the library lacks that a later mod offers too: that mod's plays whole.
            base_files.retain(|rel| !is_map_file(rel, map));
        }
        if !resolved.omit_prepared.is_empty() {
            base_files.retain(|rel| !matches_omission(rel, &resolved.omit_prepared));
            layer_banks.retain(|bank| {
                !matches_omission(&format!("audio/{bank}/"), &resolved.omit_prepared)
            });
        }
        // Drop the Classic bank. Keep its Enhanced manifest available to the
        // streams this layer still owns, independently of the sample choice.
        if !resolved.restore_stock_banks.is_empty() {
            base_files.retain(|rel| {
                classic_bank_of(rel)
                    .is_none_or(|bank| !resolved.restore_stock_banks.contains(&bank))
            });
            for bank in &resolved.restore_stock_banks {
                layer_banks.remove(bank);
            }
        }
        add_banks_from_files(&base_files, &mut layer_banks);

        // An option's extra overlay counts as the layer's own files for banks and streams, a
        // restored bank's too (a cross-choice overlay of that bank's sound).
        let mut extra_overlays = Vec::new();
        for rel_sub in &resolved.extra_overlays {
            let sub_dir = overlay_family.join(rel_sub);
            if !sub_dir.is_dir() {
                return Err(format!("Missing prepared option {rel_sub} in {}.", layer.record.name));
            }
            let mut extra_files = collect_extra_overlay_files(&sub_dir, layer.cosmetic_only)?;
            if menus {
                extra_files.retain(|rel| menus_read(family, rel));
            }
            if layer.other_world {
                extra_files.retain(|rel| !is_map_file(rel, map));
            }
            if !extra_files.is_empty() {
                add_banks_from_files(&extra_files, &mut layer_banks);
                extra_overlays.push((sub_dir, extra_files));
            }
        }
        // A mod adding missions to a map of the library brings the index of the map's bank made
        // for its missions alone. Current deltas keep the matching bank.bin beside the index.
        // The bank's sound stays the library's, or an earlier mod's, and the index adds
        // what it names. A mod that replaces sound keeps its index whole.
        let mut indexed_banks = BTreeSet::new();
        if stock_map && offers_map && (layer.other_world || !layer.record.replaces.iter().any(|replaced| replaced.kind == ModKind::Sound)) {
            for bank in &layer_banks {
                let own = |file: &str| base_files.iter().any(|rel| rel.eq_ignore_ascii_case(&format!("audio/{bank}/{file}")));
                let in_extra = extra_overlays.iter().any(|(_, files)| {
                    files.iter().any(|rel| rel.to_ascii_lowercase().starts_with(&format!("audio/{bank}/")))
                });
                let samples = format!("audio/{bank}/bank.bin");
                let stock = base_family.join(&samples);
                if own("sound.json") && !in_extra && stock.is_file()
                    && (!own("bank.bin") || same_bytes(&overlay_family.join(&samples), &stock))
                {
                    indexed_banks.insert(bank.clone());
                    base_files.retain(|rel| !rel.eq_ignore_ascii_case(&samples));
                }
            }
            layer_banks.retain(|bank| !indexed_banks.contains(bank));
            if layer.other_world {
                // Made for the missions of a world that does not play here.
                base_files.retain(|rel| bank_index_of(&rel.to_ascii_lowercase()).is_none_or(|bank| !indexed_banks.contains(bank)));
                indexed_banks.clear();
            }
        }
        let rules_file = format!("{}/{}/rules.json", crate::mod_rules::SKINS_DIR, layer.record.id);
        let has_rules = base_files.contains(&rules_file);
        if !base_files.is_empty()
            || !extra_overlays.is_empty()
            || !resolved.flag_files.is_empty()
            || has_options
            || !layer_banks.is_empty()
        {
            plans.push(LayerPlan {
                overlay_family,
                mod_id: layer.record.id.clone(),
                has_options,
                has_rules,
                cosmetic_only: layer.cosmetic_only,
                server_scope: layer.allow_server_scope,
                server_groups: server_groups(layer),
                server_id: layer.server_id.to_string(),
                base_files,
                extra_overlays,
                options: resolved,
                banks: layer_banks,
                indexed_banks,
            });
        }
    }

    // The battle's sound banks: the base's for the map, and any a layer's own index gives it.
    let mut map_banks = if map.is_empty() { BTreeSet::new() } else { banks_for_map(base_family, map) };
    if !map.is_empty() {
        for plan in &plans {
            map_banks.extend(banks_for_map(&plan.overlay_family, map));
            for (extra_root, _) in &plan.extra_overlays {
                map_banks.extend(banks_for_map(extra_root, map));
            }
        }
    }
    // Whose bytes each sound item plays: a bank's samples are the last layer's that has the bank's
    // sound, a stream the last layer's that has the stream; the library's where no layer has them.
    let mut bank_owner: BTreeMap<String, usize> = BTreeMap::new();
    let mut stream_owner: BTreeMap<String, usize> = BTreeMap::new();
    // Treat each conditional overlay as a separate source. Its Classic
    // bytes need not match the default files from the same mod.
    let mut sources = Vec::<AudioSource>::new();
    for plan in &plans {
        let default = sources.len();
        for (root, files) in std::iter::once((&plan.overlay_family, &plan.base_files))
            .chain(plan.extra_overlays.iter().map(|(root, files)| (root, files)))
        {
            let index = sources.len();
            let mut banks = BTreeSet::new();
            add_banks_from_files(files, &mut banks);
            let mut enhanced = BTreeMap::new();
            for rel in files {
                if let Some(stream) = stream_of(rel) {
                    stream_owner.insert(stream, index);
                }
                if let Some((bank, folder)) = enhanced_manifest(rel) {
                    enhanced.insert(bank, folder.to_string());
                }
            }
            for bank in banks.intersection(&plan.banks) {
                // A cross-choice bank can change just the voice definitions.
                // Only reuse sample variants for the identical PCM and index.
                let alternate = index != default && !enhanced.contains_key(bank);
                if alternate && sources[default].enhanced.contains_key(bank)
                    && same_samples(root, &plan.overlay_family, bank)
                {
                    bank_owner.insert(bank.clone(), default);
                } else if alternate && same_samples(root, base_family, bank) {
                    bank_owner.remove(bank);
                } else {
                    bank_owner.insert(bank.clone(), index);
                }
            }
            sources.push(AudioSource { root, sound: EnhancedSound::at(root), enhanced });
        }
    }
    let mut shared = BTreeMap::new();
    for (name, &index) in &stream_owner {
        let path = sources[index].root.join("audio/streams").join(format!("{name}.json"));
        if let Some(Value::Array(keys)) = read_object(&path).and_then(|mut o| o.remove("librarySegments")) {
            let lines: BTreeSet<String> = keys.into_iter().filter_map(|v| v.as_str().map(String::from)).collect();
            if !lines.is_empty() {
                shared.insert(name.clone(), lines);
            }
        }
    }
    let sound = Sound {
        base_family,
        library: EnhancedSound::at(base_family),
        sources: &sources,
        shared: &shared,
        bank_owner: &bank_owner,
        stream_owner: &stream_owner,
        library_folders: enhanced_folders(base_family),
    };
    // A battle bank no layer touches, whose Enhanced version names no stream a layer replaced, keeps
    // the library's as it is; every other one is put together item by item once the files are in.
    let library_enhanced: BTreeSet<String> = map_banks
        .iter()
        .filter(|bank| !bank_owner.contains_key(*bank))
        .filter(|bank| {
            !sources.iter().any(|source| source.enhanced.contains_key(*bank))
                && sound.library_version(bank).is_none_or(|version| {
                    version.stream_names().iter().all(|stream| !stream_owner.contains_key(stream))
                })
        })
        .cloned()
        .collect();
    link_base(base_family, &work_family, family, map, menus, &library_enhanced, &stream_owner)?;
    sound.link_library_streams(&work_family, &library_enhanced)?;
    sound.link_shared_voices(&work_family)?;

    // On a map of the library the last layer making the map over plays its world: its manifests of
    // the map as they are, and the layers adding missions add theirs over them, before or after it.
    // An earlier layer's world of the map is gone, as the game takes a map's world whole from the
    // last mod that replaced it.
    let world: Vec<bool> = plans
        .iter()
        .map(|plan| {
            stock_map
                && (makes_map_over(&plan.overlay_family, &plan.base_files, base_family, map)
                    || plan.extra_overlays.iter().any(|(root, files)| makes_map_over(root, files, base_family, map)))
        })
        .collect();
    let world_layer = world.iter().rposition(|over| *over);
    if family == GameFamily::Swbf2 && world_layer.is_some() {
        // A replacement world prepared before sky colours existed must not inherit
        // the library's colours, even if its sky has the same vertex count.
        let pack = work_family.join("domes").join(map).join("colors.json");
        if pack.is_file() {
            fs::remove_file(pack).map_err(|e| format!("Failed clearing the replaced sky colours: {e}"))?;
        }
    }
    let mut applied: BTreeSet<String> = BTreeSet::new();
    let mut apply = ApplyFiles {
        work_family: &work_family,
        base_family,
        map,
        stock_map,
        world: &world,
        world_layer,
        map_manifests: BTreeMap::new(),
        twin_lists: BTreeMap::new(),
        applied: &mut applied,
        writers: BTreeMap::new(),
        passes: BTreeMap::new(),
        pass: 0,
        first_person: Vec::new(),
        tables: BTreeMap::new(),
    };
    for (index, plan) in plans.iter().enumerate() {
        apply.files(index, &plan.overlay_family, &plan.base_files, true, &plan.indexed_banks)?;
        for (extra_root, extra_files) in &plan.extra_overlays {
            apply.files(index, extra_root, extra_files, false, &BTreeSet::new())?;
        }
    }
    apply.lay_map_manifests()?;
    let ApplyFiles { writers, passes, first_person, tables, twin_lists, .. } = apply;
    write_twin_lists(&work_family, twin_lists, &passes)?;

    // The marker files of every layer's options: one is there when any layer's choice puts it there;
    // a choice that clears one clears only what its own mod (or the library) put there.
    let mut flags: BTreeMap<String, (bool, BTreeSet<usize>)> = BTreeMap::new();
    for (index, plan) in plans.iter().enumerate() {
        for (rel, present) in &plan.options.flag_files {
            if plan.cosmetic_only && !is_cosmetic_path(rel) {
                continue;
            }
            let entry = flags.entry(rel.clone()).or_default();
            if *present {
                entry.0 = true;
            } else {
                entry.1.insert(index);
            }
        }
    }
    for (rel, (present, clearing)) in &flags {
        let dest = work_family.join(rel);
        if *present {
            write_new_file(&dest, b"")?;
        } else if dest.is_file() && writers.get(&rel.to_ascii_lowercase()).is_none_or(|writer| clearing.contains(writer)) {
            let _ = fs::remove_file(&dest);
        }
    }

    // The battle's Shader Patch look is the last layer's own (later wins, above). A mod's own root
    // under the battle already holds that mod's look: when its option turned the look off and no
    // other layer brought one, the battle has none.
    let look_omitted = plans.iter().any(|plan| matches_omission(SHADER_PATCH_LOOK_FILE, &plan.options.omit_prepared));
    let look_brought = plans.iter().any(|plan| plan.base_files.iter().any(|rel| rel.eq_ignore_ascii_case(SHADER_PATCH_LOOK_FILE)));
    if look_omitted && !look_brought {
        let look = work_family.join(SHADER_PATCH_LOOK_FILE);
        if look.is_file() {
            fs::remove_file(&look).map_err(|e| format!("Failed removing {}: {e}", look.display()))?;
        }
    }

    if any_mod_has_options || plans.iter().any(|plan| plan.has_rules) {
        write_composed_options(&work_family, &plans)?;
    }

    if !first_person.is_empty() {
        compose_first_person(&work_family, base_family, &first_person)?;
    }
    for (language, chosen) in &tables {
        if let Some(rel) = compose_text_table(&work_family, base_family, language, chosen)? {
            applied.insert(rel);
        }
    }
    for bank in map_banks.difference(&library_enhanced) {
        sound.assemble(&work_family, bank)?;
    }

    // What the mods changed against the library, for the Enhanced looks to step aside from
    // (mods_changes.rs).
    ModChanges::compute(&work_family, base_family, applied.iter().take_while(|_| next_file().is_ok())).write(&work_family)?;
    next_file()?;
    Ok(())
}

/// Lays the layers' files over the composed root, keeping what the later steps need: the folders
/// whose textures a layer wrote and their lists of compressed twins, the layer that last wrote each
/// file, every file applied, the layers' first-person animations and their text tables.
struct ApplyFiles<'a> {
    work_family: &'a Path,
    base_family: &'a Path,
    map: &'a str,
    /// Whether the battle's map is the library's: the mods' files of it go over the library's.
    stock_map: bool,
    /// For each layer, whether it makes the battle's map of the library over ([`makes_map_over`]).
    world: &'a [bool],
    /// The last layer making the battle's map of the library over: its world plays.
    world_layer: Option<usize>,
    /// The manifests of the battle's map of the library the layers bring, by lower case path, laid
    /// once every file list is in ([`ApplyFiles::lay_map_manifests`]).
    map_manifests: BTreeMap<String, MapManifest>,
    /// For each folder a layer wrote a texture or a list of compressed twins (`ktx2.json`) into, the
    /// layers' lists merged entry by entry over the library's in load order (None while no layer's
    /// list came: the library's).
    twin_lists: BTreeMap<String, Option<Value>>,
    applied: &'a mut BTreeSet<String>,
    /// The layer that last wrote each file (lower case path).
    writers: BTreeMap<String, usize>,
    /// The file list ([`ApplyFiles::files`] call) that last wrote each file (lower case path): a
    /// picture and its compressed twin go together only when one list brought both (a layer's own
    /// files and an option's extra overlay of it are two).
    passes: BTreeMap<String, usize>,
    /// File lists laid so far.
    pass: usize,
    /// The folders a layer's first-person animations come from, in load order.
    first_person: Vec<PathBuf>,
    /// For each language, the text tables the layers named for it (under `common/hud/`), in load order.
    tables: BTreeMap<String, Vec<String>>,
}

impl ApplyFiles<'_> {
    /// One file list of layer `index`: its own files (`whole`: a manifest of them may hold the
    /// library's entries too, and only what differs from the library's is taken) or an option's
    /// extra overlay (taken as it is). The index of each of `indexed_banks` adds what it names
    /// ([`merge_bank_index`]).
    fn files(&mut self, index: usize, source_root: &Path, files: &[String], whole: bool, indexed_banks: &BTreeSet<String>) -> Result<(), String> {
        self.pass += 1;
        for rel in files {
            if !self.map.is_empty() && is_other_map_file(rel, self.map) {
                continue;
            }
            next_file()?;
            let lower = rel.to_ascii_lowercase();
            // Each battle bank's Enhanced sound is put together item by item afterwards.
            if lower.starts_with("audio/enhanced/") || lower.starts_with("audio/voices/") {
                continue;
            }
            let src = source_root.join(rel);
            if !src.is_file() {
                return Err(format!("Missing prepared file {}.", src.display()));
            }
            let dest = self.work_family.join(rel);
            if lower.starts_with("domes/") && self.world_layer.is_some_and(|owner| owner != index) {
                continue;
            }
            if self.stock_map && is_map_file(rel, self.map) {
                // The world of a layer making the map over that a later one makes over again.
                if self.world[index] && self.world_layer != Some(index) {
                    continue;
                }
                if let Some(by_entry) = map_manifest_entries(&lower, self.map) {
                    let manifest = self.map_manifests.entry(lower.clone()).or_insert_with(|| MapManifest {
                        rel: rel.clone(),
                        by_entry,
                        base: None,
                        added: Vec::new(),
                    });
                    if self.world_layer == Some(index) {
                        manifest.base = Some((index, src));
                    } else {
                        manifest.added.push((index, src));
                    }
                    continue;
                }
            }
            if self.stock_map {
                let library = self.base_family.join(rel);
                let laid = if bank_index_of(&lower).is_some_and(|bank| indexed_banks.contains(bank)) {
                    merge_bank_index(&src, &dest)?
                } else if is_world_file(&lower, self.map) && same_bytes(&src, &library) {
                    // The library's own world file, which a mod adding missions brings with its
                    // map's manifest: the world of the mod making the map over stays.
                    Laid::Nothing
                } else {
                    Laid::Whole
                };
                match laid {
                    Laid::Nothing => continue,
                    Laid::Merged => {
                        self.applied.insert(rel.clone());
                        continue;
                    }
                    Laid::Whole => {}
                }
            }
            let merged = if is_mergeable_manifest(rel) {
                let stock = whole.then(|| self.base_family.join(rel));
                match apply_merged_manifest(rel, &src, &dest, stock.as_deref())? {
                    Merged::Nothing => continue,
                    Merged::Entries(merged) => Some(merged),
                    // Taken whole below, as any other file.
                    Merged::Whole => None,
                }
            } else {
                None
            };
            if let Some(merged) = merged {
                self.applied.insert(rel.clone());
                if rel == "common/hud/presentation.json" {
                    for (language, table) in merged.get("languages").and_then(Value::as_object).into_iter().flatten() {
                        if let Some(table) = table.as_str() {
                            let chosen = self.tables.entry(language.clone()).or_default();
                            if chosen.last().is_none_or(|last| last != table) {
                                chosen.push(table.to_string());
                            }
                        }
                    }
                } else if rel == "firstperson/manifest.json" && merged.get("banks").is_some() {
                    self.first_person_from(source_root);
                }
                continue;
            }
            let (dir, name) = split_parent(rel);
            if name.eq_ignore_ascii_case("ktx2.json") {
                self.applied.insert(rel.clone());
                self.merge_twin_list(dir, &src);
                continue;
            }
            self.applied.insert(rel.clone());
            self.writers.insert(lower.clone(), index);
            self.passes.insert(lower.clone(), self.pass);
            replace_file_link(&src, &dest)?;
            if lower == "firstperson/anims.bin" {
                self.first_person_from(source_root);
            }
            if lower.ends_with(".png") || lower.ends_with(".ktx2") {
                self.twin_lists.entry(dir.to_string()).or_insert(None);
            }
        }
        Ok(())
    }

    /// Lays the manifests of the battle's map of the library: the one of the layer whose world plays
    /// as it is (the library's where it has none), then over it, in load order, what each layer
    /// adding missions brings that differs from the library's ([`merge_map_manifest`]). Of an entry
    /// both change, the later layer's stays.
    fn lay_map_manifests(&mut self) -> Result<(), String> {
        for (lower, manifest) in std::mem::take(&mut self.map_manifests) {
            let dest = self.work_family.join(&manifest.rel);
            let library = self.base_family.join(&manifest.rel);
            let mut laid = false;
            if let Some((index, base)) = &manifest.base {
                replace_file_link(base, &dest)?;
                self.writers.insert(lower.clone(), *index);
                laid = true;
            }
            for (index, src) in &manifest.added {
                // The world's layer comes later than this one: what it changed too stays its own, as
                // the files of both (a mission's scripts) are the later layer's.
                let later = manifest.base.as_ref().filter(|(world, _)| index < world).map(|(_, base)| base.as_path());
                match merge_map_manifest(src, &dest, &library, later, manifest.by_entry, lower.ends_with("/map.json"))? {
                    Laid::Nothing => {}
                    Laid::Merged => laid = true,
                    Laid::Whole => {
                        replace_file_link(src, &dest)?;
                        self.writers.insert(lower.clone(), *index);
                        laid = true;
                    }
                }
            }
            if laid {
                self.applied.insert(manifest.rel);
            }
        }
        Ok(())
    }

    /// Merges a layer's list of compressed twins of folder `dir` into the earlier ones (the
    /// library's first), entry by entry: a later layer's entry for a texture wins. A list that
    /// cannot be read, or holds no object of files, is left out (the textures it would name load
    /// from their PNGs).
    fn merge_twin_list(&mut self, dir: &str, src: &Path) {
        let slot = self.twin_lists.entry(dir.to_string()).or_insert(None);
        let Some(over) = read_object(src).filter(|over| over.get("files").is_some_and(Value::is_object)) else { return };
        let library = self.base_family.join(dir).join("ktx2.json");
        let mut merged = match slot.take() {
            Some(Value::Object(merged)) => merged,
            _ => read_object(&library).unwrap_or_default(),
        };
        for (key, value) in over {
            match (merged.get_mut(&key), value) {
                (Some(Value::Object(entries)), Value::Object(more)) if key == "files" => merge_map_entries(entries, &more),
                (_, value) => {
                    merged.insert(key, value);
                }
            }
        }
        *slot = Some(Value::Object(merged));
    }

    fn first_person_from(&mut self, root: &Path) {
        if !self.first_person.iter().any(|have| have == root) {
            self.first_person.push(root.to_path_buf());
        }
    }
}

/// Keep the bank's spelling on disk alongside its case-insensitive key.
fn enhanced_manifest(rel: &str) -> Option<(String, &str)> {
    let mut parts = rel.split('/');
    if !parts.next()?.eq_ignore_ascii_case("audio") || !parts.next()?.eq_ignore_ascii_case("enhanced") {
        return None;
    }
    let folder = parts.next()?;
    if !parts.next()?.eq_ignore_ascii_case("manifest.json") || parts.next().is_some() {
        return None;
    }
    let bank = folder.to_ascii_lowercase();
    (bank != "samples" && bank != "streams").then_some((bank, folder))
}

/// The bank of a file under `audio/<bank>/` (its bank, sound settings and missions' sound
/// settings; not the streams or Enhanced sound), lower case.
fn classic_bank_of(rel: &str) -> Option<String> {
    let lower = rel.to_ascii_lowercase();
    let (bank, file) = lower.strip_prefix("audio/")?.split_once('/')?;
    (bank != "streams" && bank != "enhanced" && !file.is_empty()).then(|| bank.to_string())
}

/// The stream a file of `audio/streams/` holds (`<name>.bin` or `<name>.json`), lower case.
fn stream_of(rel: &str) -> Option<String> {
    let lower = rel.to_ascii_lowercase();
    let rest = lower.strip_prefix("audio/streams/")?;
    let stem = rest.strip_suffix(".bin").or_else(|| rest.strip_suffix(".json"))?;
    (!stem.is_empty() && !stem.contains('/')).then(|| stem.to_string())
}

/// The bank folders of `audio/enhanced/` under `root`: lower case name to the name on disk.
fn enhanced_folders(root: &Path) -> BTreeMap<String, String> {
    fs::read_dir(root.join("audio/enhanced"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| !name.eq_ignore_ascii_case("samples") && !name.eq_ignore_ascii_case("streams"))
        .map(|name| (name.to_ascii_lowercase(), name))
        .collect()
}

fn read_object(path: &Path) -> Option<Map<String, Value>> {
    match serde_json::from_slice(&read_file(path, MAX_MANIFEST_BYTES).ok()?).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// One Enhanced version of a bank (`audio/enhanced/<bank>/`, tools/enhance_audio.py): the sound it
/// is in and its folder's name there, its manifest, and for a layer's the library's sound (with the
/// name of the same bank there, which it need not have), for the files the layer's preparation left
/// out because the library has them byte for byte.
struct Version<'a> {
    own: (&'a EnhancedSound, String),
    library: Option<(&'a EnhancedSound, String)>,
    manifest: Map<String, Value>,
}

impl Version<'_> {
    /// The file of the sample its manifest names `rel`: its own, else the library's.
    fn sample(&self, rel: &str) -> Option<PathBuf> {
        let (own, bank) = &self.own;
        own.sample(bank, rel).or_else(|| {
            let (library, bank) = self.library.as_ref()?;
            library.sample(bank, rel)
        })
    }

    /// The file of the stream its manifest names `rel`: its own, else the library's, each in the
    /// bank's folder or among those the banks share.
    fn stream_file(&self, rel: &str, allow_library: bool) -> Option<PathBuf> {
        let (own, bank) = &self.own;
        own.stream(bank, rel).or_else(|| {
            let (library, bank) = self.library.as_ref().filter(|_| allow_library)?;
            library.stream(bank, rel)
        })
    }

    /// The files of its streams' segments, as the manifest names them.
    fn stream_files(&self) -> impl Iterator<Item = &str> {
        let streams = self.manifest.get("streams").and_then(Value::as_object).into_iter().flatten();
        streams
            .filter_map(|(_, segments)| segments.as_object())
            .flat_map(Map::values)
            .filter_map(|segment| segment.get("files")?.as_object())
            .flat_map(Map::values)
            .filter_map(Value::as_str)
    }

    /// The streams the version names, lower case.
    fn stream_names(&self) -> BTreeSet<String> {
        self.manifest
            .get("streams")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect()
    }

    /// Its entry for the stream `lower` (any case), with the name it is written under.
    fn stream(&self, lower: &str) -> Option<(String, Value)> {
        self.manifest
            .get("streams")
            .and_then(Value::as_object)?
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(lower))
            .map(|(name, entry)| (name.clone(), entry.clone()))
    }
}

fn same_samples(selected: &Path, other: &Path, bank: &str) -> bool {
    let folder = format!("audio/{bank}");
    let samples = |root: &Path| {
        read_object(&root.join(&folder).join("sound.json"))?.remove("samples").filter(Value::is_object)
    };
    let Some(index) = samples(selected) else { return false };
    index == samples(other).unwrap_or(Value::Null)
        && same_bytes(&selected.join(&folder).join("bank.bin"), &other.join(&folder).join("bank.bin"))
}

struct AudioSource<'a> {
    root: &'a Path,
    sound: EnhancedSound,
    enhanced: BTreeMap<String, String>,
}

/// Puts the Enhanced sound of a battle bank together item by item: each sample's version is the
/// one of the layer whose bank plays (made from its sound when the mod was prepared,
/// tools/zero_mod_sound.py; none when it has none: its samples play as they are), each stream's the
/// one of the layer whose stream plays (from its version of this bank, else of any bank it made
/// one for: a stream's version is the same in every bank), and the library's for what no layer
/// replaced. A layer's version made with the library's sound never brings back a sample or stream
/// another layer replaced.
struct Sound<'a> {
    base_family: &'a Path,
    library: EnhancedSound,
    sources: &'a [AudioSource<'a>],
    shared: &'a BTreeMap<String, BTreeSet<String>>,
    bank_owner: &'a BTreeMap<String, usize>,
    stream_owner: &'a BTreeMap<String, usize>,
    library_folders: BTreeMap<String, String>,
}

impl Sound<'_> {
    // A changed stream may still contain unmodified lines. Expose only
    // those translations, preserving the language pack's own byte offsets.
    fn link_shared_voices(&self, work: &Path) -> Result<(), String> {
        for (stream, shared) in self.shared {
            for language in ["de", "fr"] {
                let rel = format!("audio/voices/{language}/{stream}");
                let Some(mut index) = read_object(&self.base_family.join(format!("{rel}.json"))) else { continue };
                let Some(lines) = index.get_mut("segments").and_then(Value::as_object_mut) else { continue };
                lines.retain(|id, _| shared.contains(id));
                if lines.is_empty() {
                    continue;
                }
                let bin = format!("{rel}.bin");
                let path = work.join(&bin);
                if fs::create_dir_all(work.join("audio/voices").join(language)).is_ok()
                    && fs::hard_link(self.base_family.join(bin), &path).is_ok()
                {
                    let encoded = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
                    write_new_file(&work.join(format!("{rel}.json")), &encoded)?;
                }
            }
        }
        Ok(())
    }

    /// The shared streams of the banks that stay as the library has them. (A bank put together item
    /// by item has its streams in its own folder, taken before these.)
    fn link_library_streams(&self, work_family: &Path, banks: &BTreeSet<String>) -> Result<(), String> {
        let enhanced = work_family.join("audio/enhanced");
        let mut links = LinkFolder::at(work_family).map_err(|e| format!("Failed reading {}: {e}", work_family.display()))?;
        for bank in banks {
            let Some(name) = self.library_folders.get(bank) else { continue };
            let dest = enhanced.join(name);
            if !dest.join("manifest.json").is_file() {
                continue;
            }
            let Some(version) = self.library_version(bank) else { continue };
            for rel in version.stream_files() {
                if !is_enhanced_stream(rel) || dest.join(rel).is_file() || enhanced.join(rel).is_file() {
                    continue;
                }
                let Some(source) = version.stream_file(rel, false) else { continue };
                next_file()?;
                let target = links
                    .target(&format!("audio/enhanced/{rel}"))
                    .map_err(|e| format!("Failed creating the folder of {rel}: {e}"))?;
                if fs::hard_link(source, &target).is_err() {
                    // Never copied across drives: the bank's Classic sound plays instead.
                    let _ = fs::remove_dir_all(&dest);
                    break;
                }
            }
        }
        Ok(())
    }

    fn library_version(&self, bank: &str) -> Option<Version<'_>> {
        let name = self.library_folders.get(bank)?;
        let manifest = read_object(&self.library.manifest(name)?)?;
        Some(Version { own: (&self.library, name.clone()), library: None, manifest })
    }

    fn layer_version(&self, index: usize, bank: &str) -> Option<Version<'_>> {
        let source = self.sources.get(index)?;
        let name = source.enhanced.get(bank)?;
        let manifest = read_object(&source.sound.manifest(name)?)?;
        // The library's streams are every bank's, one that only the layer has too.
        let library = (&self.library, self.library_folders.get(bank).unwrap_or(name).clone());
        Some(Version { own: (&source.sound, name.clone()), library: Some(library), manifest })
    }

    /// The version of stream `lower` that layer `index` made: from its version of `bank`, else of
    /// another bank.
    fn layer_stream(&self, index: usize, bank: &str, lower: &str) -> Option<(Version<'_>, String, Value)> {
        let banks = self.sources.get(index)?.enhanced.keys();
        std::iter::once(bank)
            .chain(banks.map(String::as_str).filter(|other| *other != bank))
            .filter_map(|other| self.layer_version(index, other))
            .find_map(|version| {
                let (name, entry) = version.stream(lower)?;
                Some((version, name, entry))
            })
    }

    /// The library's version of stream `lower`, which no layer replaced: as its version of `bank`
    /// names it, else (a bank the library does not have, or not with this stream) as the last
    /// layer's does, less the lines that layer has another recording of (one of its options can go
    /// back to the library's stream).
    fn library_stream(&self, bank: &str, lower: &str) -> Option<(Version<'_>, String, Value)> {
        if let Some(version) = self.library_version(bank) {
            if let Some((name, entry)) = version.stream(lower) {
                return Some((version, name, entry));
            }
        }
        (0..self.sources.len()).rev().filter_map(|index| self.layer_version(index, bank)).find_map(|version| {
            let (name, mut entry) = version.stream(lower)?;
            let (own, folder) = &version.own;
            let (library, library_folder) = version.library.as_ref()?;
            let segments = entry.as_object_mut()?;
            segments.retain(|_, segment| {
                segment.get("files").and_then(Value::as_object).into_iter().flat_map(Map::values).filter_map(Value::as_str).all(|rel| {
                    own.stream(folder, rel).is_none_or(|mine| library.stream(library_folder, rel).is_some_and(|theirs| same_bytes(&mine, &theirs)))
                })
            });
            if segments.is_empty() {
                return None;
            }
            Some((Version { own: version.library?, library: None, manifest: Map::new() }, name, entry))
        })
    }

    fn assemble(&self, work_family: &Path, bank: &str) -> Result<(), String> {
        let library = self.library_version(bank);
        let samples_from = match self.bank_owner.get(bank) {
            Some(&index) => self.layer_version(index, bank),
            None => self.library_version(bank),
        };
        // The manifest's own fields are those of the version whose samples play, else the library's.
        let mut out: Map<String, Value> =
            samples_from.as_ref().or(library.as_ref()).map(|version| version.manifest.clone()).unwrap_or_default();
        let mut links: BTreeMap<String, PathBuf> = BTreeMap::new();

        let mut samples = Map::new();
        if let Some(version) = &samples_from {
            for (sid, entry) in version.manifest.get("samples").and_then(Value::as_object).into_iter().flatten() {
                match entry.get("file").and_then(Value::as_str) {
                    Some(rel) => {
                        // A sample whose file is missing plays as it is.
                        if let Some(path) = version.sample(rel) {
                            links.insert(rel.to_string(), path);
                            samples.insert(sid.clone(), entry.clone());
                        }
                    }
                    None => {
                        samples.insert(sid.clone(), entry.clone());
                    }
                }
            }
        }

        let mut names: BTreeSet<String> = BTreeSet::new();
        for version in library.iter().chain(samples_from.iter()) {
            names.extend(version.stream_names());
        }
        for index in 0..self.sources.len() {
            if let Some(version) = self.layer_version(index, bank) {
                names.extend(version.stream_names());
            }
        }
        let mut streams = Map::new();
        for lower in &names {
            let chosen = match self.stream_owner.get(lower) {
                Some(&index) => self.layer_stream(index, bank, lower),
                None => self.library_stream(bank, lower),
            };
            // A stream replaced without an Enhanced version plays as that mod has it.
            let Some((version, name, mut entry)) = chosen else { continue };
            if let Some(segments) = entry.as_object_mut() {
                let had = segments.len();
                segments.retain(|key, segment| {
                    let Some(files) = segment.get("files").and_then(Value::as_object) else {
                        return true;
                    };
                    let mut found = Vec::new();
                    for rel in files.values().filter_map(Value::as_str) {
                        // A missing encode may only borrow the library file for
                        // a byte- and layout-identical Classic recording.
                        let shared = self.shared.get(lower).is_some_and(|set| set.contains(key));
                        match version.stream_file(rel, shared) {
                            Some(path) => found.push((rel.to_string(), path)),
                            None => return false,
                        }
                    }
                    links.extend(found);
                    true
                });
                if had > 0 && segments.is_empty() {
                    continue;
                }
            }
            streams.insert(name, entry);
        }

        if samples.is_empty() && streams.is_empty() {
            return Ok(());
        }
        out.insert("samples".into(), Value::Object(samples));
        out.insert("streams".into(), Value::Object(streams));
        let folder = self
            .library_folders
            .get(bank)
            .cloned()
            .or_else(|| self.bank_owner.get(bank).and_then(|&index| self.sources[index].enhanced.get(bank)).cloned())
            .unwrap_or_else(|| bank.to_string());
        let dest = work_family.join("audio/enhanced").join(&folder);
        let mut place = LinkFolder::at(work_family).map_err(|e| format!("Failed reading {}: {e}", work_family.display()))?;
        for (rel, path) in &links {
            let target = place
                .target(&format!("audio/enhanced/{folder}/{rel}"))
                .map_err(|e| format!("Failed creating the folder of {rel}: {e}"))?;
            if fs::hard_link(path, &target).is_err() {
                // Never copy thousands of Enhanced sound files across drives: the bank's Classic
                // sound plays instead.
                let _ = fs::remove_dir_all(&dest);
                return Ok(());
            }
        }
        let encoded = serde_json::to_vec(&Value::Object(out)).map_err(|e| format!("Failed encoding the Enhanced sound of {bank}: {e}"))?;
        let manifest = place
            .target(&format!("audio/enhanced/{folder}/manifest.json"))
            .map_err(|e| format!("Failed creating the Enhanced sound of {bank}: {e}"))?;
        write_new_file(&manifest, &encoded)
    }
}

/// The most bytes of samples a first-person sample file holds, read or composed.
const MAX_SAMPLE_BYTES: u32 = 512 * 1024 * 1024;

fn compose_first_person(work_family: &Path, base_family: &Path, providers: &[PathBuf]) -> Result<(), String> {
    compose_first_person_within(work_family, base_family, providers, MAX_SAMPLE_BYTES as usize)
}

/// The first-person animations of the composed root (`firstperson/manifest.json` banks and the
/// samples of their clips in one file, tools/zero_fp2.py): each bank from the last layer whose
/// version of it differs from the library's (its clips and their samples), else the library's,
/// written into one new sample file of at most `limit` bytes, since each layer's clip offsets
/// point into its own. A layer's bank with a clip reaching past its samples is left out, and a
/// bank that would take the file past `limit` is the library's (none when that does not fit
/// either): the other banks and mods play.
pub(crate) fn compose_first_person_within(work_family: &Path, base_family: &Path, providers: &[PathBuf], limit: usize) -> Result<(), String> {
    /// A version's banks, and its sample file unless its preparation left the library's to it.
    type BanksAndData = (Map<String, Value>, Option<Vec<u8>>);
    fn banks_and_data(root: &Path) -> Option<BanksAndData> {
        let manifest = read_object(&root.join("firstperson/manifest.json"))?;
        let banks = manifest.get("banks")?.as_object()?.clone();
        let name = manifest.get("animsData").and_then(Value::as_str).unwrap_or("anims.bin");
        let data = is_safe_rel_path(name)
            .then(|| read_file(&root.join("firstperson").join(name), MAX_SAMPLE_BYTES).ok())
            .flatten();
        Some((banks, data))
    }
    /// The bytes of samples a bank's clips take, None when one reaches past `data`.
    fn bank_bytes(bank: &Value, data: &[u8]) -> Option<usize> {
        let Some(clips) = bank.get("clips").and_then(Value::as_object) else { return Some(0) };
        clips.values().try_fold(0usize, |total, clip| total.checked_add(clip_samples(clip, data)?.len()))
    }
    let (stock_banks, stock_data) = banks_and_data(base_family).unwrap_or_default();
    let mut sources: Vec<Vec<u8>> = vec![stock_data.unwrap_or_default()];
    let mut banks: BTreeMap<String, (Value, usize)> =
        stock_banks.iter().map(|(name, bank)| (name.clone(), (bank.clone(), 0))).collect();
    for root in providers {
        let Some((layer_banks, data)) = banks_and_data(root) else { continue };
        // A layer whose sample file is the library's (left out by its preparation) reads the library's.
        let source = match data {
            Some(data) => {
                sources.push(data);
                sources.len() - 1
            }
            None => 0,
        };
        for (name, bank) in layer_banks {
            if stock_banks.get(&name).is_some_and(|stock| same_bank(&bank, &sources[source], stock, &sources[0])) {
                continue;
            }
            if bank_bytes(&bank, &sources[source]).is_none() {
                continue;
            }
            banks.insert(name, (bank, source));
        }
    }
    let mut data: Vec<u8> = Vec::new();
    let mut out = Map::new();
    for (name, chosen) in banks {
        let library = stock_banks.get(&name).map(|stock| (stock.clone(), 0));
        let fits = |(bank, source): &(Value, usize)| {
            bank_bytes(bank, &sources[*source]).is_some_and(|bytes| bytes <= limit.saturating_sub(data.len()))
        };
        let Some((mut bank, source)) = std::iter::once(chosen).chain(library).find(fits) else { continue };
        if let Some(clips) = bank.get_mut("clips").and_then(Value::as_object_mut) {
            for clip in clips.values_mut() {
                let Some(samples) = clip_samples(clip, &sources[source]) else { continue };
                let offset = data.len() / 4;
                data.extend_from_slice(samples);
                clip["offset"] = Value::from(offset);
            }
        }
        out.insert(name, bank);
    }
    let path = work_family.join("firstperson/manifest.json");
    let mut manifest = read_object(&path).unwrap_or_default();
    manifest.insert("banks".into(), Value::Object(out));
    manifest.insert("animsData".into(), Value::from("anims.bin"));
    write_new_file(&work_family.join("firstperson/anims.bin"), &data)?;
    let encoded = serde_json::to_vec(&Value::Object(manifest)).map_err(|e| format!("Failed encoding the first-person manifest: {e}"))?;
    write_new_file(&path, &encoded)
}

/// The samples of a first-person clip in its sample file: seven floats per track and frame from its offset.
fn clip_samples<'a>(clip: &Value, data: &'a [u8]) -> Option<&'a [u8]> {
    let offset = usize::try_from(u32::deserialize(clip.get("offset")?).ok()?).ok()?;
    let frames = usize::try_from(u32::deserialize(clip.get("frames")?).ok()?).ok()?;
    let tracks = clip.get("tracks")?.as_array()?.len();
    let start = offset.checked_mul(4)?;
    let length = tracks.checked_mul(frames)?.checked_mul(7)?.checked_mul(4)?;
    data.get(start..start.checked_add(length)?)
}

/// Whether two versions of a first-person bank are the same: the same clips, the same fields but
/// their offsets, and the same samples.
fn same_bank(a: &Value, a_data: &[u8], b: &Value, b_data: &[u8]) -> bool {
    fn without(value: &Value, key: &str) -> Value {
        let mut value = value.clone();
        if let Some(object) = value.as_object_mut() {
            object.remove(key);
        }
        value
    }
    let (Some(a_clips), Some(b_clips)) = (a.get("clips").and_then(Value::as_object), b.get("clips").and_then(Value::as_object)) else {
        return a == b;
    };
    without(a, "clips") == without(b, "clips")
        && a_clips.len() == b_clips.len()
        && a_clips.iter().all(|(name, clip)| {
            b_clips.get(name).is_some_and(|other| {
                without(clip, "offset") == without(other, "offset")
                    && clip_samples(clip, a_data).is_some_and(|samples| Some(samples) == clip_samples(other, b_data))
            })
        })
}

/// When two or more layers name text tables of their own for `language` (each holding the
/// library's words and the mod's, `common/hud/presentation.json`), one table with each layer's
/// own words over the library's, a later layer's over an earlier's, which the composed
/// presentation then names. Returns its path, or None when one table is enough.
fn compose_text_table(work_family: &Path, base_family: &Path, language: &str, tables: &[String]) -> Result<Option<String>, String> {
    let distinct: BTreeSet<&String> = tables.iter().collect();
    if distinct.len() < 2 || language.is_empty() || !language.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Ok(None);
    }
    let hud = |root: &Path| root.join("common/hud");
    let stock = read_object(&hud(base_family).join("presentation.json"))
        .and_then(|presentation| presentation.get("languages")?.get(language)?.as_str().map(str::to_string))
        .filter(|rel| is_safe_rel_path(rel))
        .and_then(|rel| read_object(&hud(base_family).join(rel)))
        .unwrap_or_default();
    let mut words = stock.clone();
    for table in tables.iter().filter(|table| is_safe_rel_path(table)) {
        for (key, text) in read_object(&hud(work_family).join(table)).unwrap_or_default() {
            if stock.get(&key) != Some(&text) {
                words.insert(key, text);
            }
        }
    }
    let path = hud(work_family).join("presentation.json");
    let Some(mut presentation) = read_object(&path) else {
        return Ok(None);
    };
    let rel = format!("core/mods/{language}.json");
    let encoded = serde_json::to_vec(&Value::Object(words)).map_err(|e| format!("Failed encoding the {language} text table: {e}"))?;
    write_new_file(&hud(work_family).join(&rel), &encoded)?;
    if let Some(languages) = presentation.get_mut("languages").and_then(Value::as_object_mut) {
        languages.insert(language.to_string(), Value::from(rel.as_str()));
    }
    let encoded = serde_json::to_vec(&Value::Object(presentation)).map_err(|e| format!("Failed encoding presentation.json: {e}"))?;
    write_new_file(&path, &encoded)?;
    Ok(Some(format!("common/hud/{rel}")))
}

/// A layer's option groups the server chooses, each with its default choice, for a mod composed
/// as the server's (with server-chosen options): none for a player's own mod.
fn server_groups(layer: &OverlayLayer<'_>) -> BTreeMap<String, String> {
    if !layer.allow_server_scope {
        return BTreeMap::new();
    }
    layer
        .record
        .options
        .iter()
        .filter(|group| group.scope == ModOptionScope::ServerChoice)
        .map(|group| (group.id.clone(), group.resolve_choice(None).map(|choice| choice.id.clone()).unwrap_or_default()))
        .collect()
}

/// Writes the effective option choices of every layer with options, with `order` listing the mods in
/// load order (the `mods` object's keys are sorted; a reader taking one value from several mods takes
/// the last in `order`, [`composed_options`]).
fn write_composed_options(work_family: &Path, plans: &[LayerPlan]) -> Result<(), String> {
    let mut mods = Map::new();
    let mut order = Vec::new();
    for plan in plans {
        if !plan.has_options && !plan.has_rules {
            continue;
        }
        let choices: Map<String, Value> = plan
            .options
            .choices
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let disabled: Vec<Value> = plan
            .options
            .disabled_targets
            .iter()
            .map(|t| Value::String(t.clone()))
            .collect();
        let flags: Vec<Value> = plan
            .options
            .flag_files
            .iter()
            .filter(|(rel, present)| **present && (!plan.cosmetic_only || is_cosmetic_path(rel)))
            .map(|(rel, _)| Value::String(rel.clone()))
            .collect();
        // The choices the server makes for its players that are not the defaults, apart, under
        // the id the server declares the mod by: the gameplay fingerprint reads them (a
        // player's own choices change only looks and sounds), alike on a player's copy
        // installed under another id, and a server at its defaults fingerprints as one that
        // records none.
        let server: Map<String, Value> = plan
            .options
            .choices
            .iter()
            .filter(|(group, choice)| plan.server_groups.get(*group).is_some_and(|default| default != *choice))
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let mut entry = Map::new();
        entry.insert("choices".into(), Value::Object(choices));
        if !server.is_empty() {
            entry.insert("server".into(), Value::Object(server));
            entry.insert("serverId".into(), Value::String(plan.server_id.clone()));
        }
        if !disabled.is_empty() {
            entry.insert("disabledTargets".into(), Value::Array(disabled));
        }
        if !flags.is_empty() {
            entry.insert("flagFiles".into(), Value::Array(flags));
        }
        // A mod composed as the server's: its play rules are the battle's (crate::mod_rules).
        if plan.server_scope {
            entry.insert("serverScope".into(), Value::Bool(true));
        }
        order.push(Value::String(plan.mod_id.clone()));
        mods.insert(plan.mod_id.clone(), Value::Object(entry));
    }
    let mut root = Map::new();
    root.insert("schema".into(), Value::from(1u32));
    root.insert("mods".into(), Value::Object(mods));
    root.insert("order".into(), Value::Array(order));
    let encoded = serde_json::to_vec_pretty(&Value::Object(root))
        .map_err(|e| format!("Failed encoding {COMPOSED_OPTIONS_FILE}: {e}"))?;
    write_new_file(&work_family.join(COMPOSED_OPTIONS_FILE), &encoded)
}

fn normalize_target(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

fn flag_rel_path(target: &str) -> Option<String> {
    let norm = normalize_target(target);
    let stripped = norm.strip_prefix("data/_lvl_pc/").unwrap_or(&norm);
    is_safe_rel_path(stripped).then(|| stripped.to_string())
}

fn matches_omission(rel: &str, patterns: &[String]) -> bool {
    let lower = rel.to_ascii_lowercase();
    patterns.iter().any(|pat| {
        if pat.ends_with('/') {
            lower.starts_with(pat)
        } else {
            lower == *pat
        }
    })
}

fn resolve_layer_options(layer: &OverlayLayer<'_>) -> ResolvedLayerOptions {
    let mut out = ResolvedLayerOptions::default();
    if layer.record.options.is_empty() {
        return out;
    }
    let all_choices = layer
        .record
        .resolve_options(Some(&layer.selected_options), layer.allow_server_scope);
    for group in &layer.record.options {
        if !group.valid_battle_scope() || !ModRecord::option_group_active(group, &all_choices) {
            continue;
        }
        let wanted = all_choices.get(&group.id).map(String::as_str);
        let Some(choice) = group.resolve_choice(wanted) else {
            continue;
        };
        out.choices.insert(group.id.clone(), choice.id.clone());
        apply_option_delta(
            &choice.omit_prepared,
            &choice.restore_stock_banks,
            choice.prepared_overlay.as_deref(),
            &mut out,
        );
        for cond in &choice.conditional_overlays {
            let matched = !cond.when.is_empty()
                && cond.when.iter().all(|(req_group, req_choice)| {
                    all_choices
                        .get(req_group)
                        .is_some_and(|actual| actual == req_choice)
                });
            if matched {
                apply_option_delta(
                    &cond.omit_prepared,
                    &cond.restore_stock_banks,
                    cond.prepared_overlay.as_deref(),
                    &mut out,
                );
            }
        }
        for sub in &choice.files {
            match &sub.action {
                ModFileAction::Disable => {
                    let norm = normalize_target(&sub.target);
                    if !norm.is_empty() && !out.disabled_targets.contains(&norm) {
                        out.disabled_targets.push(norm);
                    }
                }
                ModFileAction::FlagFile { present } => {
                    if let Some(rel) = flag_rel_path(&sub.target) {
                        out.flag_files.insert(rel, *present);
                    }
                }
                ModFileAction::KeepMod
                | ModFileAction::UseModFile { .. }
                | ModFileAction::UseStock => {}
            }
        }
    }
    out
}

fn apply_option_delta(
    omit_prepared: &[String],
    restore_stock_banks: &[String],
    prepared_overlay: Option<&str>,
    out: &mut ResolvedLayerOptions,
) {
    for pat in omit_prepared {
        let norm = normalize_target(pat);
        if !norm.is_empty() {
            out.omit_prepared.push(norm);
        }
    }
    for bank in restore_stock_banks {
        let lower = bank.trim().to_ascii_lowercase();
        if !lower.is_empty() && lower != "streams" && lower != "enhanced" {
            out.restore_stock_banks.insert(lower);
        }
    }
    if let Some(sub) = prepared_overlay {
        let norm = normalize_target(sub);
        if is_safe_rel_path(&norm) {
            out.extra_overlays.push(norm);
        }
    }
}

/// The banks whose own sound (`audio/<bank>/sound.json` or `bank.bin`) is among `files`: the
/// samples a battle plays from them. A mission's sound settings beside them (which music it plays)
/// leave the bank's samples as they were.
fn add_banks_from_files(files: &[String], banks: &mut BTreeSet<String>) {
    for rel in files {
        let lower = rel.to_ascii_lowercase();
        let Some((bank, file)) = lower.strip_prefix("audio/").and_then(|rest| rest.split_once('/')) else {
            continue;
        };
        if bank != "streams" && bank != "enhanced" && (file == "sound.json" || file == "bank.bin") {
            banks.insert(bank.to_string());
        }
    }
}

pub(crate) fn safe_map_slug(map: &str) -> &str {
    if !map.is_empty()
        && map.len() <= 64
        && map.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        map
    } else {
        ""
    }
}

/// A short digest of `text` (two FNV-1a hashes), for a key's parts that are long.
fn digest(text: &str) -> String {
    format!("{:08x}{:08x}", fnv1a_32(text.as_bytes(), 0x811c_9dc5), fnv1a_32(text.as_bytes(), 0x050c_5d1f))
}

/// A layer's Enhanced sound as it is now: each folder of its `audio/enhanced/` with its
/// manifest's size and time, digested (`-` when it has none).
fn enhanced_stamp(overlay_family: &Path) -> String {
    let Ok(entries) = fs::read_dir(overlay_family.join("audio/enhanced")) else {
        return "-".to_string();
    };
    let mut folders: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            format!("{name}={}", file_stamp(&entry.path().join("manifest.json")))
        })
        .collect();
    if folders.is_empty() {
        return "-".to_string();
    }
    folders.sort();
    digest(&folders.join(";"))
}

pub(crate) fn fnv1a_32(bytes: &[u8], mut hash: u32) -> u32 {
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// A ready marker can survive damage to a catalog. Check the files that
/// determine which games and missions the menus offer, without walking the worlds.
fn menu_catalogs(root: &Path) -> String {
    let second = family_dir(root, GameFamily::Swbf2);
    [
        root.join("common/common.json"),
        root.join("common/shell/shell.json"),
        second.join("common/shell/load2.json"),
        second.join("missions.json"),
    ].map(|path| file_stamp(&path)).join("|")
}

fn file_stamp(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return "-".to_string();
    };
    let len = meta.len();
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{len}:{nanos}")
}

/// A rename leaves existing hard links on the old file. Two changes can
/// share a directory timestamp, so include file identities from the directory
/// listing. Computing this stamp reads no file contents or other maps.
fn asset_directories(root: &Path, map: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut pending = [
        "sides", "common", "firstperson", "audio", ".options", "skins",
        "scripts", "attached", "energy", "haze", "pieces", "reticles", "water",
    ].map(|name| root.join(name)).to_vec();
    if !map.is_empty() {
        pending.push(root.join("maps").join(map));
        pending.push(root.join("domes").join(map));
    }
    let mut stamps = vec![file_stamp(&root.join("missions.json"))];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        // Whatever is composed or looked for under a key cut short is given up as well.
        if work_stopped() {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        files.clear();
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let path = entry.path();
                if !path.ends_with("audio/enhanced") && !path.ends_with("audio/voices") {
                    pending.push(path);
                }
            } else {
                #[cfg(unix)]
                let identity = std::os::unix::fs::DirEntryExt::ino(&entry);
                // Windows returns these fields with the directory listing.
                #[cfg(not(unix))]
                let identity = entry.metadata().ok().map(|m| (m.len(), m.created().ok(), m.modified().ok()));
                files.push((entry.file_name(), identity));
            }
        }
        files.sort_unstable();
        let mut hasher = DefaultHasher::new();
        files.hash(&mut hasher);
        stamps.push(format!("{}={}:{:x}", dir.display(), file_stamp(&dir), hasher.finish()));
    }
    stamps.sort_unstable();
    digest(&stamps.join("|"))
}

fn cache_key(
    base_family: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
) -> String {
    let base_canon = base_family
        .canonicalize()
        .unwrap_or_else(|_| base_family.to_path_buf());
    let receipt_name = match family {
        GameFamily::Swbf1 => ".prepare.json",
        GameFamily::Swbf2 => ".prepare-swbf2.json",
    };
    let voice_stamps = ["en", "de", "fr", "it", "es"].map(|code| {
        file_stamp(&base_family.join("audio/voices").join(code).join("ready.json"))
    });
    let base_stamp = format!(
        "{}|{}|{}|{}|{}",
        asset_directories(base_family, map),
        voice_stamps.join("|"),
        file_stamp(&base_family.join(receipt_name)),
        file_stamp(&base_family.join(MOD_RECEIPT)),
        if map.is_empty() { "-".to_string() } else { file_stamp(&base_family.join("maps").join(map).join("map.json")) }
    );
    let mut parts = Vec::with_capacity(layers.len());
    for layer in layers {
        // A layer that plays the map brings its files; a mod composed as the server's writes the
        // server's choices apart and marks its class rules as the battle's (serverScope), with
        // options or not.
        let server = layer.allow_server_scope;
        let world = if layer.other_world { "x" } else { "" };
        let mode = match (layer.cosmetic_only, layer.plays_map, server) {
            (true, _, _) => "c",
            (false, true, true) => "ms",
            (false, true, false) => "m",
            (false, false, true) => "s",
            (false, false, false) => "f",
        };
        let hash = layer.record.prepared_hash.as_deref().unwrap_or("");
        let gen = layer.record.prepared_generation.unwrap_or(0);
        let overlay_family = family_dir(&layer.prepared_dir, family);
        let stamp = format!("{hash}+{}+{}+{}", file_stamp(&overlay_family.join(MOD_RECEIPT)),
                            file_stamp(&overlay_family.join(MOD_OPTIONS_RECEIPT)), asset_directories(&overlay_family, map));
        let opts = resolve_layer_options(layer);
        // A copy under another id than the server's records the server's choices under the
        // server's id.
        let id = if server && layer.server_id != layer.record.id {
            format!("{}={}", layer.record.id, layer.server_id)
        } else {
            layer.record.id.clone()
        };
        // Outside the prepared hash: the folder played (an update waiting to be prepared plays
        // an earlier one), what the chosen options do and the server's groups (the record's
        // definitions), and the Enhanced sound made after preparing.
        let folder = layer.prepared_dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let deltas = digest(&format!("{opts:?}|{:?}", server_groups(layer)));
        let enhanced = enhanced_stamp(&overlay_family);
        let what = format!("{mode}{world}:{id}@{gen}:{stamp}/{folder}/{deltas}/{enhanced}");
        if opts.choices.is_empty() {
            parts.push(what);
        } else {
            let opt_sig: Vec<String> = opts
                .choices
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            parts.push(format!("{what}[{}]", opt_sig.join(";")));
        }
    }
    format!(
        "v11|family={}|map={}|base={}|stamp={}|layers={}",
        family.as_str(),
        map,
        base_canon.display(),
        base_stamp,
        parts.join(",")
    )
}

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && !rel.contains([':', '\0'])
        && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)))
}

fn is_internal_meta_path(rel: &str) -> bool {
    rel == MOD_RECEIPT
        || rel == MOD_OPTIONS_RECEIPT
        || rel == LOCK_FILE
        || TOOL_INPUT_FILES.contains(&rel)
        || rel == CHANGES_FILE
        || rel == ".locks"
        || rel.starts_with(".locks/")
        || rel == OPTIONS_SUBDIR
        || rel.starts_with(".options/")
}

/// A layer's own files and the banks whose sound they replace. The tools list a prepared mod's own
/// files in its receipt (`overlayFiles`, before a root of its own is filled with the library's); a
/// folder without that list is walked: all of it, or for a root of its own (it holds the library's
/// preparation receipt; told apart with the library `base_family` at hand) each file the library
/// does not have byte for byte at the same place.
fn collect_layer_files(
    overlay_family: &Path,
    base_family: Option<&Path>,
    cosmetic_only: bool,
) -> Result<(Vec<String>, BTreeSet<String>), String> {
    let receipt: OverlayReceipt = read_file(&overlay_family.join(MOD_RECEIPT), MAX_MANIFEST_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();

    let mut files = Vec::new();
    if let Some(listed) = receipt.overlay_files {
        for rel in listed {
            if is_safe_rel_path(&rel) && !is_internal_meta_path(&rel) {
                files.push(rel);
            }
        }
    } else {
        walk_regular_files(overlay_family, "", &mut files)?;
        // A root of its own holds the library's preparation receipt with the library's files: a
        // file of the library's there is no change of the mod's. In a folder of the mod's files
        // alone every file is its own, one the library has too included (it puts back what an
        // earlier mod changed).
        if let Some(base_family) = base_family {
            let full_root = [".prepare-swbf2.json", ".prepare.json"]
                .iter()
                .any(|receipt| same_bytes(&overlay_family.join(receipt), &base_family.join(receipt)));
            if full_root {
                files.retain(|rel| !same_bytes(&overlay_family.join(rel), &base_family.join(rel)));
            }
        }
    }
    files.sort();
    files.dedup();
    if cosmetic_only {
        files.retain(|rel| is_cosmetic_path(rel));
    }

    // The receipt's `replacedBanks` are the banks of its listed `sound.json` files.
    let mut banks = BTreeSet::new();
    add_banks_from_files(&files, &mut banks);
    Ok((files, banks))
}

/// Whether the files at `a` and `b` both exist and hold the same bytes.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(meta_a), Ok(meta_b)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    if !meta_a.is_file() || !meta_b.is_file() || meta_a.len() != meta_b.len() {
        return false;
    }
    #[cfg(unix)]
    {
        // A library file linked into a mod's root is the same file.
        use std::os::unix::fs::MetadataExt;
        if meta_a.dev() == meta_b.dev() && meta_a.ino() == meta_b.ino() {
            return true;
        }
    }
    let (Ok(mut x), Ok(mut y)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let (mut left, mut right) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let Ok(count) = x.read(&mut left) else { return false };
        if count == 0 {
            return true;
        }
        if y.read_exact(&mut right[..count]).is_err() || left[..count] != right[..count] {
            return false;
        }
    }
}

fn collect_extra_overlay_files(
    extra_dir: &Path,
    cosmetic_only: bool,
) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    walk_regular_files(extra_dir, "", &mut files)?;
    files.sort();
    files.dedup();
    if cosmetic_only {
        files.retain(|rel| is_cosmetic_path(rel));
    }
    Ok(files)
}

/// What a mod can change in a composed battle root ([`mod_footprint`]), as paths relative to the
/// game's folder in lowercase.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ModFootprint {
    paths: BTreeSet<String>,
    /// It has sound of its own, which settles the battle's sound indexes and Enhanced banks.
    sound: bool,
}

impl ModFootprint {
    /// Whether `path` (a battle's file, as the gameplay fingerprint reads it) is one the mod can
    /// change.
    pub fn touches(&self, path: &str) -> bool {
        let path = path.trim_start_matches('/');
        let lower = path.split('?').next().unwrap_or(path).to_ascii_lowercase();
        self.paths.contains(&lower) || (self.sound && lower.starts_with("audio/"))
    }
}

/// The [`ModFootprint`] of `record`, prepared in `prepared_dir`, in a composed root of `family`:
/// every file its prepared folder lays down (its own and every option's, whatever is chosen),
/// every marker an option writes or clears, and the files a composition rewrites for them (a
/// folder's compressed-picture list for a picture, the sound indexes for a sound, the record of
/// what mods changed). The composed options file is not one: the gameplay fingerprint reads only
/// the server's choices from it, those that are not the defaults. A mod whose footprint holds none
/// of the files a battle's fingerprint reads on a server's composition plays that battle the same
/// left out, whatever other such mods are left out with it.
pub fn mod_footprint(record: &ModRecord, prepared_dir: &Path, family: GameFamily) -> Result<ModFootprint, String> {
    let overlay_family = family_dir(prepared_dir, family);
    let mut files: Vec<String> = Vec::new();
    let mut sound = false;
    if overlay_family.is_dir() {
        // Without the library at hand a root of its own counts all its files: more than the mod
        // can change, never less.
        let (own, banks) = collect_layer_files(&overlay_family, None, false)?;
        sound |= !banks.is_empty();
        files.extend(own);
    }
    for group in &record.options {
        for choice in &group.choices {
            let conditional = choice.conditional_overlays.iter();
            let overlays = choice.prepared_overlay.iter().chain(conditional.clone().filter_map(|c| c.prepared_overlay.as_ref()));
            for sub in overlays {
                let norm = normalize_target(sub);
                let dir = overlay_family.join(&norm);
                if is_safe_rel_path(&norm) && dir.is_dir() {
                    files.extend(collect_extra_overlay_files(&dir, false)?);
                }
            }
            sound |= !choice.restore_stock_banks.is_empty() || conditional.clone().any(|c| !c.restore_stock_banks.is_empty());
            files.extend(choice.files.iter().filter_map(|sub| flag_rel_path(&sub.target)));
        }
    }
    let mut paths = BTreeSet::new();
    for rel in files {
        let lower = rel.to_ascii_lowercase();
        sound |= lower.starts_with("audio/");
        if lower.ends_with(".png") {
            let (dir, _) = split_parent(&lower);
            paths.insert(if dir.is_empty() { "ktx2.json".to_string() } else { format!("{dir}/ktx2.json") });
        }
        paths.insert(lower);
    }
    if !paths.is_empty() || sound {
        paths.insert(crate::mods_changes::CHANGES_FILE.to_string());
    }
    Ok(ModFootprint { paths, sound })
}

fn walk_regular_files(root: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), String> {
    let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
    let entries = fs::read_dir(&dir).map_err(|e| format!("Failed reading {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if is_internal_meta_path(&child) {
            continue;
        }
        if ft.is_dir() {
            walk_regular_files(root, &child, out)?;
        } else if ft.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

fn is_cosmetic_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    COSMETIC_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

/// Whether `rel` belongs to the map `map` or its sky colours.
fn is_map_file(rel: &str, map: &str) -> bool {
    rel.strip_prefix("maps/").or_else(|| rel.strip_prefix("domes/"))
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(folder, _)| folder.eq_ignore_ascii_case(map))
}

fn is_other_map_file(rel: &str, map: &str) -> bool {
    let Some(rest) = rel.strip_prefix("maps/").or_else(|| rel.strip_prefix("domes/")) else {
        return false;
    };
    let folder = rest.split('/').next().unwrap_or("");
    !folder.is_empty() && !folder.eq_ignore_ascii_case(map)
}

fn banks_for_map(base_family: &Path, map: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(bytes) = read_file(&base_family.join("audio/index.json"), MAX_MANIFEST_BYTES) else {
        return out;
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return out;
    };
    // A bank is a folder of its own under audio/ (its sound is put together in a folder of that
    // name): a name that is not one plain folder name is no bank.
    let mut add = |bank: &str| {
        let bank = bank.to_ascii_lowercase();
        if is_safe_rel_path(&bank) && !bank.contains('/') {
            out.insert(bank);
        }
    };
    if let Some(maps) = val.get("maps").and_then(Value::as_object) {
        for (key, bank) in maps {
            if let Some(bank) = bank.as_str().filter(|_| key.eq_ignore_ascii_case(map)) {
                add(bank);
            }
        }
    }
    if let Some(missions) = val.get("missions").and_then(Value::as_object) {
        let prefix = map.to_ascii_lowercase();
        for (script, bank) in missions {
            let Some(bank_str) = bank.as_str() else {
                continue;
            };
            let s_low = script.to_ascii_lowercase();
            let b_low = bank_str.to_ascii_lowercase();
            if s_low.starts_with(&prefix) || b_low.starts_with(&prefix) {
                add(bank_str);
            }
        }
    }
    out
}

fn link_base(
    base_family: &Path,
    work_family: &Path,
    family: GameFamily,
    map: &str,
    menus: bool,
    enhanced_banks: &BTreeSet<String>,
    stream_owner: &BTreeMap<String, usize>,
) -> Result<(), String> {
    let top_filter: &[&str] = match family {
        GameFamily::Swbf1 => SWBF1_LIBRARY_DIRS,
        GameFamily::Swbf2 => &[],
    };
    // A dedicated server can store its mods inside a standalone library.
    // Resolve both names once so the destination is recognizable below a
    // relative library path or a symlink to the same directory.
    let base = base_family.canonicalize().unwrap_or_else(|_| base_family.to_owned());
    let dest = work_family.canonicalize().unwrap_or_else(|_| work_family.to_owned());
    let mut enhanced_hardlink_ok = true;
    link_base_dir(
        &base,
        &dest,
        "",
        family,
        top_filter,
        map,
        menus,
        enhanced_banks,
        stream_owner,
        &mut enhanced_hardlink_ok,
    )
}

#[allow(clippy::too_many_arguments)]
fn link_base_dir(
    base: &Path,
    dest_root: &Path,
    rel: &str,
    family: GameFamily,
    top_filter: &[&str],
    map: &str,
    menus: bool,
    enhanced_banks: &BTreeSet<String>,
    stream_owner: &BTreeMap<String, usize>,
    enhanced_hardlink_ok: &mut bool,
) -> Result<(), String> {
    let from = if rel.is_empty() { base.to_path_buf() } else { base.join(rel) };
    let mut entries: Vec<_> = fs::read_dir(&from)
        .map_err(|e| format!("Failed reading {}: {e}", from.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if rel.is_empty() && kind.is_dir() {
            // Never link mod sources or recurse into the overlay being built.
            if name.eq_ignore_ascii_case("mods") || dest_root.starts_with(entry.path()) {
                continue;
            }
            if !top_filter.is_empty() && name != "maps" && !top_filter.contains(&name.as_str()) {
                continue;
            }
        }
        let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if child == LOCK_FILE || child == ".locks" || child.starts_with(".locks/") || child == READY_MARKER || child == HOLD_FILE || child == BUILD_LOCK {
            continue;
        }
        if kind.is_dir() {
            if child == "maps" && map.is_empty() {
                continue;
            }
            if matches!(rel, "maps" | "domes") && !name.eq_ignore_ascii_case(map) {
                continue;
            }
            if child == "audio/enhanced" && (!*enhanced_hardlink_ok || enhanced_banks.is_empty()) {
                continue;
            }
            if rel == "audio/enhanced" {
                let bank = name.to_ascii_lowercase();
                if !enhanced_banks.contains(&bank) {
                    continue;
                }
            }
            link_base_dir(
                base,
                dest_root,
                &child,
                family,
                top_filter,
                map,
                menus,
                enhanced_banks,
                stream_owner,
                enhanced_hardlink_ok,
            )?;
        } else if kind.is_file() {
            next_file()?;
            if menus && !menus_read(family, &child) {
                continue;
            }
            // The translated lines match the library's stream, never a mod's
            // replacement index or payload. Keep other streams selectable.
            let voice = child.starts_with("audio/voices/");
            if voice && name.rsplit_once('.').is_some_and(|(stem, _)| stream_owner.contains_key(&stem.to_ascii_lowercase())) {
                continue;
            }
            let target = dest_root.join(&child);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
            }
            let in_enhanced = child.starts_with("audio/enhanced/");
            if fs::hard_link(entry.path(), &target).is_err() {
                if voice {
                    // Never duplicate whole optional voice archives across drives.
                    continue;
                }
                if in_enhanced {
                    // Never copy thousands of Enhanced sound files across drives:
                    // Classic sound plays from the bank instead.
                    *enhanced_hardlink_ok = false;
                    return Ok(());
                }
                fs::copy(entry.path(), &target)
                    .map_err(|e| format!("Failed copying {}: {e}", entry.path().display()))?;
            }
        }
    }
    Ok(())
}

fn replace_file_link(src: &Path, dest: &Path) -> Result<(), String> {
    if dest.exists() {
        fs::remove_file(dest).map_err(|e| format!("Failed replacing {}: {e}", dest.display()))?;
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    if fs::hard_link(src, dest).is_err() {
        fs::copy(src, dest).map_err(|e| format!("Failed copying {}: {e}", src.display()))?;
    }
    Ok(())
}

fn write_new_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let seq = WORK_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_file_name(format!(
        ".tmp-{}-{}-{seq}",
        dest.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    fs::write(&tmp, bytes).map_err(|e| format!("Failed writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed replacing {}: {e}", dest.display())
    })
}

fn split_parent(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn is_mergeable_manifest(rel: &str) -> bool {
    matches!(
        rel,
        "audio/index.json"
            | "firstperson/manifest.json"
            | "common/hud/presentation.json"
            | "common/shell/load2.json"
            | "common/common.json"
            | "common/shell/shell.json"
            | "missions.json"
    ) || is_side_units(rel)
}

/// Settles which world of the library's `map` the battle of `mission` (a
/// [`crate::mods::mission_id`]) is played on, as its script reads it in the original game. An
/// add-on's missions read a world of the add-on's own (`dc:`), and every other mission the game's
/// world file, which a replacement mod can stand in for. So a mod's own world plays only in its
/// own missions ([`keeps_own_world`]): in any other the mod is laid without its files of the map,
/// or left out when it brings nothing else. The last mod offering the mission has it. Nothing
/// changes without a mission, or on a map the library lacks. The ids of the mods laid without
/// their files of the map.
pub(crate) fn settle_worlds(
    base_family: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    layers: &mut Vec<OverlayLayer<'_>>,
) -> BTreeSet<String> {
    let map = safe_map_slug(map);
    let mut apart = BTreeSet::new();
    let Some(mission) = mission.filter(|_| family == GameFamily::Swbf2 && !map.is_empty() && base_family.join("maps").join(map).is_dir()) else {
        return apart;
    };
    let own: Vec<bool> = layers.iter().map(|layer| keeps_own_world(layer, base_family, map)).collect();
    if !own.contains(&true) {
        return apart;
    }
    // A player's own mod on a server that lacks it never decides the mission.
    let offers = |layer: &OverlayLayer<'_>| layer.allow_server_scope && crate::mods::offers_mission(layer.record, mission);
    let owner = layers.iter().rposition(offers).filter(|at| own[*at]);
    for (index, layer) in layers.iter_mut().enumerate() {
        layer.other_world = match owner {
            Some(owner) => index != owner && (own[index] || layer_makes_map_over(layer, base_family, map)),
            None => own[index],
        };
        if layer.other_world {
            apart.insert(layer.record.id.clone());
        }
    }
    layers.retain(|layer| !layer.other_world || !layer.record.replaces.is_empty() || !layer.record.options.is_empty());
    apart
}

/// Whether the mod of `layer` makes the library's `map` over for its own missions alone
/// ([`lists_only_own`]).
fn keeps_own_world(layer: &OverlayLayer<'_>, base_family: &Path, map: &str) -> bool {
    lists_only_own(layer, map) && layer_makes_map_over(layer, base_family, map)
}

/// [`keeps_own_world`] where the world itself is another one, not only an object of an army the
/// mod changed that stands in it: what the menus tell a player.
pub(crate) fn remakes_world(layer: &OverlayLayer<'_>, base_family: &Path, map: &str) -> bool {
    let manifest = format!("maps/{map}/map.json");
    lists_only_own(layer, map) && map_world_differs(&family_dir(&layer.prepared_dir, GameFamily::Swbf2).join(&manifest), &base_family.join(&manifest))
}

/// Whether the manifest of `map` the mod of `layer` brings lists missions, each one the mod offers
/// itself. A mod that replaces the game's world file is prepared with the game's missions on it,
/// and its world plays in every mission.
fn lists_only_own(layer: &OverlayLayer<'_>, map: &str) -> bool {
    let own: BTreeSet<String> = layer.record.missions.iter().filter(|m| m.map.eq_ignore_ascii_case(map)).map(|m| m.script.to_ascii_lowercase()).collect();
    if own.is_empty() || layer.cosmetic_only {
        return false;
    }
    let manifest = read_ordered(&family_dir(&layer.prepared_dir, GameFamily::Swbf2).join("maps").join(map).join("map.json"));
    let Some(missions) = manifest.as_ref().and_then(|manifest| manifest.get("missions")).and_then(JsValue::as_object) else {
        return false;
    };
    !missions.is_empty() && missions.keys().all(|script| own.contains(&script.to_ascii_lowercase()))
}

/// [`makes_map_over`] for the files of `layer` with its chosen options.
fn layer_makes_map_over(layer: &OverlayLayer<'_>, base_family: &Path, map: &str) -> bool {
    let root = family_dir(&layer.prepared_dir, GameFamily::Swbf2);
    let options = resolve_layer_options(layer);
    let own = collect_layer_files(&root, Some(base_family), layer.cosmetic_only).is_ok_and(|(mut files, _)| {
        files.retain(|rel| !matches_omission(rel, &options.omit_prepared));
        makes_map_over(&root, &files, base_family, map)
    });
    own || options.extra_overlays.iter().any(|sub| {
        let dir = root.join(sub);
        collect_extra_overlay_files(&dir, layer.cosmetic_only).is_ok_and(|files| makes_map_over(&dir, &files, base_family, map))
    })
}

/// What became of a layer's file merged into the composed one.
enum Laid {
    /// Nothing of it differs from the library's.
    Nothing,
    /// What of it differs was merged.
    Merged,
    /// It is laid whole, as any other file.
    Whole,
}

/// Which keys of a manifest of the battle's map merge entry by entry ([`merge_map_manifest`]).
#[derive(Clone, Copy)]
enum ByEntry {
    /// These keys.
    Keys(&'static [&'static str]),
    /// Every key holding an object.
    Objects,
    /// The vehicle classes and the models their geometry and attachments require.
    Vehicles,
}

/// What mods adding missions to a map add to its manifest (`map.json`): their missions, and the
/// world layers they bring with the classes and textures those name. Every other key is the
/// world's.
const MAP_ENTRY_KEYS: &[&str] = &["missions", "layers", "layerIndex", "classes", "textures"];

/// How a manifest of the battle's `map` (lower case path) goes over the composed one on a map of
/// the library ([`merge_map_manifest`]): the map's own (`map.json`) and its lists of classes,
/// vehicles and pictures, which the tools write for a mod's own missions alone.
fn map_manifest_entries(lower: &str, map: &str) -> Option<ByEntry> {
    let (folder, file) = lower.strip_prefix("maps/")?.split_once('/')?;
    if !folder.eq_ignore_ascii_case(map) {
        return None;
    }
    match file {
        "map.json" => Some(ByEntry::Keys(MAP_ENTRY_KEYS)),
        "classes.json" | "hud/catalog.json" => Some(ByEntry::Objects),
        "vehicles/vehicles.json" => Some(ByEntry::Vehicles),
        _ => None,
    }
}

/// Whether `lower` is a file of the battle's map's own folder (not of a folder in it): its world.
fn is_world_file(lower: &str, map: &str) -> bool {
    lower
        .strip_prefix("maps/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(folder, file)| folder.eq_ignore_ascii_case(map) && !file.contains('/'))
}

/// A manifest of the battle's map of the library ([`map_manifest_entries`]) as the layers bring it:
/// that of the layer whose world plays, laid as it is, and those of the layers adding missions,
/// merged over it in load order (layer index and file).
struct MapManifest {
    rel: String,
    by_entry: ByEntry,
    base: Option<(usize, PathBuf)>,
    added: Vec<(usize, PathBuf)>,
}

/// Whether the files `files` under `root` make the battle's `map` of the library over: its manifest
/// (`map.json`) differs from the library's in the world ([`map_world_differs`]), or a file of the
/// map's own folder but its list of classes is one the library has with other bytes. A mod adding
/// missions to the map is prepared over the library's world and brings it as it is with its own
/// manifest; a mod making the map over (prepared from a world lvl of its own) changes it.
fn makes_map_over(root: &Path, files: &[String], base_family: &Path, map: &str) -> bool {
    files.iter().any(|rel| {
        let lower = rel.to_ascii_lowercase();
        let src = root.join(rel);
        if !is_world_file(&lower, map) || !src.is_file() {
            return false;
        }
        let library = base_family.join(rel);
        match split_parent(&lower).1 {
            "map.json" => map_world_differs(&src, &library),
            "classes.json" => false,
            _ => library.is_file() && !same_bytes(&src, &library),
        }
    })
}

/// Keys of a map's manifest that only record its preparation, which no battle reads: the stamp of the
/// vehicles list and the classes whose parents were not found (an add-on's classes give its own).
const MAP_RECORD_KEYS: [&str; 2] = ["vehiclePackSha256", "unresolvedParents"];

/// Whether the map's manifest at `src` differs from the library's at `library` in the world: a key
/// other than what mods adding missions add ([`MAP_ENTRY_KEYS`]) and the records of its preparation
/// ([`MAP_RECORD_KEYS`]) that is changed, added or left out. So when either is no JSON object.
fn map_world_differs(src: &Path, library: &Path) -> bool {
    let (Some(JsValue::Object(over)), Some(JsValue::Object(stock))) = (read_ordered(src), read_ordered(library)) else {
        return true;
    };
    let world = |key: &str| !MAP_ENTRY_KEYS.contains(&key) && !MAP_RECORD_KEYS.contains(&key);
    over.entries().any(|(key, value)| world(key) && stock.get(key).is_none_or(|theirs| !crate::json::same(theirs, value)))
        || stock.entries().any(|(key, _)| world(key) && !over.has(key))
}

/// The bank whose index (`audio/<bank>/sound.json`) `lower` is.
fn bank_index_of(lower: &str) -> Option<&str> {
    let (bank, file) = lower.strip_prefix("audio/")?.split_once('/')?;
    (file == "sound.json" && bank != "streams" && bank != "enhanced").then_some(bank)
}

fn read_ordered(path: &Path) -> Option<JsValue> {
    read_file(path, MAX_MANIFEST_BYTES).ok().and_then(|bytes| crate::json::parse_bytes(&bytes).ok())
}

/// A vehicle row can point at models the library also has. A replacement
/// world may not have carried them along. Keep the dependency with the class.
fn vehicle_dependencies(class: &JsValue, needed: &mut BTreeMap<String, bool>) {
    for key in ["model", "collisionModel"] {
        if let Some(name) = class.get(key).and_then(JsValue::as_str) {
            needed.entry(name.to_ascii_lowercase()).or_default();
        }
    }
    for point in class.get("points").and_then(JsValue::as_array).unwrap_or_default() {
        if let Some(name) = point.get("model").and_then(JsValue::as_str) {
            let joint = point.get("joint").is_some_and(|v| !v.is_null());
            *needed.entry(name.to_ascii_lowercase()).or_default() |= joint;
        }
    }
}

/// An empty rig records a name even when the world never needed the
/// skeleton. Real geometry, collision data and authored rigs always win.
fn empty_vehicle_model(model: &JsValue) -> bool {
    model.as_object().is_some_and(|o| o.entries().all(|(_, value)| match value {
        JsValue::Array(a) => a.is_empty(),
        JsValue::Object(o) => o.is_empty(),
        _ => false,
    }))
}

fn keep_vehicle_models(over: &JsObject, out: &mut JsObject, needed: &BTreeMap<String, bool>) {
    let Some(source) = over.get("models").and_then(JsValue::as_object) else { return };
    let mut models = match out.get("models") {
        Some(JsValue::Object(current)) => current.clone(),
        None => Rc::new(JsObject::new()),
        _ => return, // Keep malformed tables visible to validation.
    };
    let current: BTreeMap<_, _> = models.keys().map(|name| (name.to_ascii_lowercase(), name.to_owned())).collect();
    for (name, model) in source.entries() {
        let folded = name.to_ascii_lowercase();
        let Some(&joint) = needed.get(&folded) else { continue };
        let target = match current.get(&folded) {
            None => name,
            Some(key) if joint && models.get(key).is_some_and(empty_vehicle_model)
                && model.get("skeleton").and_then(JsValue::as_array).is_some_and(|s| !s.is_empty()) => key,
            Some(_) => continue,
        };
        Rc::make_mut(&mut models).set(Rc::from(target), model.clone());
    }
    out.set(Rc::from("models"), JsValue::Object(models));
}

/// Merges a layer's manifest of the battle's map at `src` into the composed one at `dest`, taking
/// what of it differs from the library's at `library`: the keys `by_entry` names entry by entry
/// (each entry whole), every other key whole, so each is the last layer's whose value differs
/// from the library's (a mod adding missions has the library's world). An entry or key it has as
/// the library's adds nothing: what a made-over map left out of the library's stays out. The records of
/// a map's preparation ([`MAP_RECORD_KEYS`]) stay the composed one's. Every object keeps its order
/// ([`crate::json::write`]): the play reads some in order (the first spawn path of a map without
/// command posts). An entry the manifest at `later` (that of a later layer) changed as well is
/// left to it. Laid whole when one of them is no JSON object.
fn merge_map_manifest(
    src: &Path,
    dest: &Path,
    library: &Path,
    later: Option<&Path>,
    by_entry: ByEntry,
    map_json: bool,
) -> Result<Laid, String> {
    let (Some(JsValue::Object(over)), Some(JsValue::Object(stock)), Some(JsValue::Object(composed))) =
        (read_ordered(src), read_ordered(library), read_ordered(dest))
    else {
        return Ok(Laid::Whole);
    };
    let later = later.and_then(read_ordered);
    let mut out: JsObject = (*composed).clone();
    let mut changed = false;
    let mut needed_models = BTreeMap::new();
    for (key, value) in over.entries() {
        if map_json && MAP_RECORD_KEYS.contains(&key) {
            continue;
        }
        let theirs = stock.get(key);
        if theirs.is_some_and(|theirs| crate::json::same(theirs, value)) {
            continue;
        }
        let entries = match by_entry {
            ByEntry::Keys(keys) => keys.contains(&key),
            ByEntry::Objects | ByEntry::Vehicles => true,
        };
        match (value, out.get(key)) {
            (JsValue::Object(more), Some(JsValue::Object(have))) if entries => {
                let library = theirs.and_then(JsValue::as_object);
                let later = later.as_ref().and_then(|later| later.get(key)).and_then(JsValue::as_object);
                let mut have = (**have).clone();
                for (name, entry) in more.entries() {
                    let theirs = library.and_then(|library| library.get(name));
                    let same = |other: &JsValue| theirs.is_some_and(|theirs| crate::json::same(theirs, other));
                    if same(entry) || later.and_then(|later| later.get(name)).is_some_and(|value| !same(value)) {
                        continue;
                    }
                    if matches!(by_entry, ByEntry::Vehicles) && key == "classes" {
                        vehicle_dependencies(entry, &mut needed_models);
                    }
                    have.set(Rc::from(name), entry.clone());
                    changed = true;
                }
                out.set(Rc::from(key), JsValue::Object(Rc::new(have)));
            }
            _ => {
                if matches!(by_entry, ByEntry::Vehicles) && key == "classes" {
                    if let Some(classes) = value.as_object() {
                        for (_, class) in classes.entries() {
                            vehicle_dependencies(class, &mut needed_models);
                        }
                    }
                }
                out.set(Rc::from(key), value.clone());
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(Laid::Nothing);
    }
    // Only copy from the layer that actually provided the new class. A
    // genuinely missing model must still fail the normal pack validation.
    if !needed_models.is_empty() {
        keep_vehicle_models(&over, &mut out, &needed_models);
    }
    write_new_file(dest, crate::json::write(&JsValue::Object(Rc::new(out))).as_bytes())?;
    Ok(Laid::Merged)
}

/// Merges the index of a bank of the library (`audio/<bank>/sound.json`) that a mod adding
/// missions made for its missions alone, with the library's samples, into the composed one (the
/// library's, or that of an earlier mod whose sound plays): the names, sound objects (by name, in
/// its order) and streams it has that the composed one lacks are added, the rest stays. Each of
/// its missions plays its own settings of the bank, from `<mission>.json` beside it.
fn merge_bank_index(src: &Path, dest: &Path) -> Result<Laid, String> {
    let (Some(JsValue::Object(over)), Some(JsValue::Object(composed))) = (read_ordered(src), read_ordered(dest)) else {
        return Ok(Laid::Whole);
    };
    let mut out: JsObject = (*composed).clone();
    let mut changed = false;
    if let (Some(JsValue::Object(more)), Some(JsValue::Object(have))) = (over.get("names"), out.get("names")) {
        let mut have = (**have).clone();
        for (name, value) in more.entries() {
            if !have.has(name) {
                have.set(Rc::from(name), value.clone());
                changed = true;
            }
        }
        out.set(Rc::from("names"), JsValue::Object(Rc::new(have)));
    }
    for key in ["objects", "streams"] {
        let (Some(JsValue::Array(more)), Some(JsValue::Array(have))) = (over.get(key), out.get(key)) else {
            continue;
        };
        let name = |item: &JsValue| item.get("Name").and_then(JsValue::as_str).map(str::to_string);
        let known: BTreeSet<String> = have.iter().filter_map(name).collect();
        let mut items = (**have).clone();
        for item in more.iter() {
            let fresh = match name(item) {
                Some(name) => !known.contains(&name),
                None => !items.iter().any(|have| crate::json::same(have, item)),
            };
            if fresh {
                items.push(item.clone());
                changed = true;
            }
        }
        out.set(Rc::from(key), JsValue::Array(Rc::new(items)));
    }
    if !changed {
        return Ok(Laid::Nothing);
    }
    write_new_file(dest, crate::json::write(&JsValue::Object(Rc::new(out))).as_bytes())?;
    Ok(Laid::Merged)
}

/// Whether `rel` is a side's units with the pictures its models name (`sides/<side>/units.json`):
/// a model one mod brings names its pictures in that list, which another mod's list may lack.
fn is_side_units(rel: &str) -> bool {
    rel.strip_prefix("sides/")
        .and_then(|rest| rest.strip_suffix("/units.json"))
        .is_some_and(|side| !side.is_empty() && !side.contains('/'))
}

/// The keys of a shared manifest that its merge takes entry by entry (each entry whole), and those
/// holding lists of entries with an `id`; every other key is taken whole.
fn merge_shape(rel: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match rel {
        "audio/index.json" => (&["maps", "missions"], &[]),
        "firstperson/manifest.json" => (&["rigs", "classes", "thirdPersonOnly", "textures", "banks", "cameraMotions"], &[]),
        "common/hud/presentation.json" => (&["trees", "textures", "meshes", "languages", "bounds"], &[]),
        "common/shell/load2.json" => (&["display", "maps"], &[]),
        "common/common.json" => (
            &["strings", "textures", "fonts", "animBanks", "holograms", "cameraMotions", "effects", "models", "animations"],
            &[],
        ),
        "common/shell/shell.json" => (&["movies", "load", "textures", "strings"], &["maps"]),
        "missions.json" => (&[], &["missions"]),
        _ if is_side_units(rel) => (&["textures"], &[]),
        _ => (&[], &[]),
    }
}

/// What of a layer's whole manifest `over` differs from the library's `stock`, at the depth its merge
/// takes entries: a mod prepared as a root of its own carries the library's entries beside its own,
/// and those must not undo what an earlier layer changed.
fn manifest_delta(rel: &str, over: Value, stock: &Value) -> Value {
    let Some(stock) = stock.as_object() else {
        return over;
    };
    let over = match over {
        Value::Object(over) => over,
        other => return other,
    };
    let (entry_keys, id_lists) = merge_shape(rel);
    let mut out = Map::new();
    for (key, value) in over {
        let Some(theirs) = stock.get(&key) else {
            out.insert(key, value);
            continue;
        };
        if *theirs == value {
            continue;
        }
        let changed = if rel == "common/shell/load2.json" && key == "languages" {
            languages_delta(value, theirs)
        } else if entry_keys.contains(&key.as_str()) {
            entries_delta(value, theirs, &[])
        } else if id_lists.contains(&key.as_str()) {
            list_delta(value, theirs)
        } else {
            Some(value)
        };
        if let Some(changed) = changed {
            out.insert(key, changed);
        }
    }
    Value::Object(out)
}

/// The entries of the object `value` that differ from `stock`'s; those named in `nested` compared
/// entry by entry in turn. None when none differs.
fn entries_delta(value: Value, stock: &Value, nested: &[&str]) -> Option<Value> {
    match (value, stock.as_object()) {
        (Value::Object(entries), Some(theirs)) => {
            let mut changed = Map::new();
            for (key, entry) in entries {
                match theirs.get(&key) {
                    Some(same) if *same == entry => {}
                    Some(other) if nested.contains(&key.as_str()) => {
                        if let Some(inner) = entries_delta(entry, other, &[]) {
                            changed.insert(key, inner);
                        }
                    }
                    _ => {
                        changed.insert(key, entry);
                    }
                }
            }
            (!changed.is_empty()).then_some(Value::Object(changed))
        }
        (value, _) => Some(value),
    }
}

/// The languages of a loading catalog that differ from the library's: each one's tips and titles
/// entry by entry, its other fields whole.
fn languages_delta(value: Value, stock: &Value) -> Option<Value> {
    match (value, stock.as_object()) {
        (Value::Object(languages), Some(theirs)) => {
            let mut changed = Map::new();
            for (language, entry) in languages {
                match theirs.get(&language) {
                    Some(same) if *same == entry => {}
                    Some(other) => {
                        if let Some(inner) = entries_delta(entry, other, &["tips", "titles"]) {
                            changed.insert(language, inner);
                        }
                    }
                    None => {
                        changed.insert(language, entry);
                    }
                }
            }
            (!changed.is_empty()).then_some(Value::Object(changed))
        }
        (value, _) => Some(value),
    }
}

/// The items of a list that the library's list does not hold as they are.
fn list_delta(value: Value, stock: &Value) -> Option<Value> {
    match (value, stock.as_array()) {
        (Value::Array(items), Some(theirs)) => {
            let changed: Vec<Value> = items.into_iter().filter(|item| !theirs.contains(item)).collect();
            (!changed.is_empty()).then_some(Value::Array(changed))
        }
        (value, _) => Some(value),
    }
}

/// What merging a layer's shared manifest did ([`apply_merged_manifest`]).
enum Merged {
    /// Nothing of it differs from the library's.
    Nothing,
    /// What of it was merged.
    Entries(Value),
    /// It, or the composed one, is no JSON object: the caller takes it whole, as any other file.
    Whole,
}

/// Merges the shared manifest at `src` into the composed one at `dest`: when `stock` names the
/// library's, only what of `src` differs from it.
fn apply_merged_manifest(rel: &str, src: &Path, dest: &Path, stock: Option<&Path>) -> Result<Merged, String> {
    let over_bytes = read_file(src, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", src.display()))?;
    let Ok(mut over @ Value::Object(_)) = serde_json::from_slice::<Value>(&over_bytes) else {
        return Ok(Merged::Whole);
    };
    // A mod prepared over a library that had lost its menu music copied the empty lists. They
    // name nothing of the mod's, and must not silence the library's once it has them again.
    if let Some(over) = over.as_object_mut().filter(|_| rel == "common/shell/shell.json") {
        over.retain(|key, value| !matches!(key.as_str(), "music" | "whooshes") || value.as_array().is_none_or(|rows| !rows.is_empty()));
    }
    if let Some(stock) = stock.and_then(|path| read_file(path, MAX_MANIFEST_BYTES).ok()) {
        if let Ok(stock) = serde_json::from_slice::<Value>(&stock) {
            over = manifest_delta(rel, over, &stock);
        }
    }
    if over.as_object().is_some_and(Map::is_empty) {
        return Ok(Merged::Nothing);
    }
    if !dest.is_file() {
        let encoded = serde_json::to_vec(&over).map_err(|e| format!("Failed encoding {rel}: {e}"))?;
        write_new_file(dest, &encoded)?;
        return Ok(Merged::Entries(over));
    }
    let base_bytes = read_file(dest, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", dest.display()))?;
    let Ok(mut base @ Value::Object(_)) = serde_json::from_slice::<Value>(&base_bytes) else {
        return Ok(Merged::Whole);
    };

    match rel {
        "audio/index.json" => merge_object_maps(&mut base, &over, &["maps", "missions"], &[]),
        "firstperson/manifest.json" => merge_firstperson(&mut base, &over),
        "common/hud/presentation.json" => merge_object_maps(
            &mut base,
            &over,
            &["trees", "textures", "meshes", "languages", "bounds"],
            &[],
        ),
        "common/shell/load2.json" => merge_load2(&mut base, &over),
        "common/common.json" => merge_common_json(&mut base, &over),
        "common/shell/shell.json" => merge_shell_json(&mut base, &over),
        "missions.json" => merge_by_id_list(&mut base, &over, "missions"),
        // A side's pictures name by name; its units, skeleton and the rest whole.
        _ if is_side_units(rel) => merge_object_maps(&mut base, &over, &["textures"], &[]),
        _ => base = over.clone(),
    }

    let encoded = serde_json::to_vec(&base).map_err(|e| format!("Failed encoding {rel}: {e}"))?;
    write_new_file(dest, &encoded)?;
    Ok(Merged::Entries(over))
}

fn merge_map_entries(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (k, v) in source {
        target.insert(k.clone(), v.clone());
    }
}

fn merge_object_maps(base: &mut Value, over: &Value, map_keys: &[&str], skip_keys: &[&str]) {
    let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) else {
        *base = over.clone();
        return;
    };
    for (k, v) in o {
        if skip_keys.contains(&k.as_str()) {
            continue;
        }
        if map_keys.contains(&k.as_str()) {
            if let (Some(bo), Some(oo)) = (b.get_mut(k).and_then(Value::as_object_mut), v.as_object()) {
                merge_map_entries(bo, oo);
                continue;
            }
        }
        b.insert(k.clone(), v.clone());
    }
}

fn merge_firstperson(base: &mut Value, over: &Value) {
    merge_object_maps(
        base,
        over,
        &["rigs", "classes", "thirdPersonOnly", "textures", "banks", "cameraMotions"],
        &[],
    );
    let Some(b) = base.as_object_mut() else {
        return;
    };
    let Some(o) = over.as_object() else {
        return;
    };
    if let Some(over_classes) = o.get("classes").and_then(Value::as_object) {
        if let Some(tpo) = b.get_mut("thirdPersonOnly").and_then(Value::as_object_mut) {
            for key in over_classes.keys() {
                tpo.remove(key);
            }
        }
    }
    if let Some(over_tpo) = o.get("thirdPersonOnly").and_then(Value::as_object) {
        if let Some(classes) = b.get_mut("classes").and_then(Value::as_object_mut) {
            for key in over_tpo.keys() {
                classes.remove(key);
            }
        }
    }
}

fn merge_load2(base: &mut Value, over: &Value) {
    let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) else {
        *base = over.clone();
        return;
    };
    if let Some(od) = o.get("display").and_then(Value::as_object) {
        if let Some(bd) = b.get_mut("display").and_then(Value::as_object_mut) {
            merge_map_entries(bd, od);
        } else {
            b.insert("display".into(), Value::Object(od.clone()));
        }
    }
    if let Some(om) = o.get("maps").and_then(Value::as_object) {
        if let Some(bm) = b.get_mut("maps").and_then(Value::as_object_mut) {
            merge_map_entries(bm, om);
        } else {
            b.insert("maps".into(), Value::Object(om.clone()));
        }
    }
    if let Some(lang) = o.get("language") {
        b.insert("language".into(), lang.clone());
    }
    if let Some(olangs) = o.get("languages").and_then(Value::as_object) {
        let blangs = b
            .entry("languages".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(blangs_obj) = blangs.as_object_mut() {
            for (lang, oval) in olangs {
                let entry = blangs_obj
                    .entry(lang.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                merge_object_maps(entry, oval, &["tips", "titles"], &[]);
            }
        }
    }
}

fn merge_common_json(base: &mut Value, over: &Value) {
    let list_keys = ["animSkeletons", "rasterHud"];
    merge_object_maps(
        base,
        over,
        &[
            "strings",
            "textures",
            "fonts",
            "animBanks",
            "holograms",
            "cameraMotions",
            "effects",
            "models",
            "animations",
        ],
        &list_keys,
    );
    if let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) {
        for list_key in list_keys {
            if let Some(oa) = o.get(list_key).and_then(Value::as_array) {
                let entry = b
                    .entry(list_key.to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(ba) = entry.as_array_mut() {
                    for item in oa {
                        if !ba.contains(item) {
                            ba.push(item.clone());
                        }
                    }
                } else {
                    *entry = Value::Array(oa.clone());
                }
            }
        }
    }
}

fn merge_shell_json(base: &mut Value, over: &Value) {
    merge_object_maps(base, over, &["movies", "load", "textures", "strings"], &["maps"]);
    let mut over = over.clone();
    keep_prepared_maps(base, &mut over);
    merge_by_id_list(base, &over, "maps");
}

/// A mod's catalog is written in a folder without the game's maps, so it calls every map it does not
/// bring unprepared. A map or era the catalog under it has prepared stays prepared.
fn keep_prepared_maps(base: &Value, over: &mut Value) {
    fn keep(under: &Value, entry: &mut Value) {
        if entry.get("extracted") == Some(&Value::Bool(false)) {
            if let Some(known) = under.get("extracted") {
                entry["extracted"] = known.clone();
            }
        }
    }
    let Some(under) = base.get("maps").and_then(Value::as_array) else { return };
    for entry in over.get_mut("maps").and_then(Value::as_array_mut).into_iter().flatten() {
        let Some(known) = under.iter().find(|known| known.get("id").is_some() && known.get("id") == entry.get("id")) else { continue };
        keep(known, entry);
        for (era, battle) in entry.get_mut("eras").and_then(Value::as_object_mut).into_iter().flatten() {
            if let Some(known) = known.get("eras").and_then(|eras| eras.get(era)).filter(|known| known.get("mission").is_some() && known.get("mission") == battle.get("mission")) {
                keep(known, battle);
            }
        }
    }
}

fn merge_by_id_list(base: &mut Value, over: &Value, key: &str) {
    let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) else {
        return;
    };
    let Some(oa) = o.get(key).and_then(Value::as_array) else {
        return;
    };
    let entry = b
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(ba) = entry.as_array_mut() else {
        *entry = Value::Array(oa.clone());
        return;
    };
    for item in oa {
        let id = item.get("id").and_then(Value::as_str);
        if let Some(id) = id {
            if let Some(pos) = ba.iter().position(|e| e.get("id").and_then(Value::as_str) == Some(id)) {
                ba[pos] = item.clone();
                continue;
            }
        }
        ba.push(item.clone());
    }
}

/// Writes the list of compressed twins (`ktx2.json`) of each folder a layer touched: the merged
/// lists (else the library's), keeping an entry only where its PNG and its twin came in the same
/// file list (`passes`: a layer's own files or an option's extra overlay of it), or are both the
/// library's, so a texture shows the picture of the last mod that changed it and never another's
/// twin of it. An entry the game would refuse (no twin named, or a name that is no file of the
/// folder) is left out, its texture loading from its PNG; a list without an object of files is
/// written empty.
fn write_twin_lists(work_family: &Path, lists: BTreeMap<String, Option<Value>>, passes: &BTreeMap<String, usize>) -> Result<(), String> {
    for (dir, list) in lists {
        let folder = work_family.join(&dir);
        let path = folder.join("ktx2.json");
        let merged = list.is_some();
        let Some(Value::Object(mut list)) = list.or_else(|| read_object(&path).map(Value::Object)) else {
            continue;
        };
        let emptied = !list.get("files").is_some_and(Value::is_object);
        if emptied {
            list.insert("files".to_string(), Value::Object(Map::new()));
        }
        let Some(files) = list.get_mut("files").and_then(Value::as_object_mut) else {
            continue;
        };
        let pass = |name: &str| {
            let rel = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
            passes.get(&rel.to_ascii_lowercase()).copied()
        };
        let named = |name: &str| is_safe_rel_path(name) && !name.contains('/');
        let before = files.len();
        files.retain(|png, entry| {
            entry.get("ktx2").and_then(Value::as_str).is_some_and(|twin| {
                named(png) && named(twin) && pass(png) == pass(twin) && folder.join(twin).is_file()
            })
        });
        if merged || emptied || files.len() != before {
            let encoded = serde_json::to_vec(&list).map_err(|e| format!("Failed encoding {}: {e}", path.display()))?;
            write_new_file(&path, &encoded)?;
        }
    }
    Ok(())
}

/// How far past the newest use in its folder a root used again is stamped ([`mark_used`]).
const USED_STEP: Duration = Duration::from_millis(1);

/// A cached root's last use as the trim ([`trim_cache`]) reads it: its ready marker's time (moved
/// on when it is used again, [`mark_used`]), else `made`, the folder's.
fn last_used(root: &Path, made: SystemTime) -> SystemTime {
    fs::metadata(root.join(READY_MARKER)).and_then(|m| m.modified()).unwrap_or(made)
}

/// Marks the cached root `root` used again: its marker's time goes just past the newest use of
/// anything in `cache_dir`, so the trim takes it last. The times are the file system's own (each
/// marker is stamped as it is written), since the simulation's crates read no clock
/// (docs/invariants.md rule 2).
fn mark_used(cache_dir: &Path, root: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let newest = entries
        .flatten()
        .filter_map(|entry| Some(last_used(&entry.path(), entry.metadata().and_then(|m| m.modified()).ok()?)))
        .max();
    if let Some(stamp) = newest.and_then(|newest| newest.checked_add(USED_STEP)) {
        let _ = fs::File::options().append(true).open(root.join(READY_MARKER)).and_then(|file| file.set_modified(stamp));
    }
}

/// Clears `.overlay/` under `mods_dir` of what stopped compositions left in it and of the roots used
/// longest ago, as composing one does outside [`watched`] work. `now` is the caller's clock.
pub fn trim_overlay_cache(mods_dir: &Path, now: SystemTime) {
    trim_cache(&mods_dir.join(OVERLAY_CACHE_DIR), None, now);
}

fn trim_cache(cache_dir: &Path, keep: Option<&str>, reference: SystemTime) {
    if !cache_directory(cache_dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut cached: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let path = entry.path();
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        let used = last_used(&path, mtime);
        if is_passing(&name) {
            if !in_progress(&path, reference) {
                let _ = fs::remove_dir_all(&path);
            }
            continue;
        }
        if keep == Some(name.as_str()) {
            continue;
        }
        // A root a battle is played from stays while the battle holds it.
        if path.is_dir() && !is_held(&path) {
            cached.push((used, path));
        }
    }
    // One more is in use: the one kept, or the menus', which they hold.
    if cached.len() < MAX_CACHED_OVERLAYS {
        return;
    }
    cached.sort_by_key(|(t, _)| *t);
    let drop_count = (cached.len() + 1) - MAX_CACHED_OVERLAYS;
    for (_, path) in cached.into_iter().take(drop_count) {
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        remove_root(&path, &cache_dir.join(format!(".stale-{name}-{}", unique_suffix())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_maps_banks_are_plain_folder_names_its_entry_named_in_any_case() {
        let dir = std::env::temp_dir().join(format!("bfe-map-banks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("audio")).unwrap();
        let index = serde_json::json!({
            "maps": {"QQ1": "qq1cw", "zz9": "zz9gcw"},
            "missions": {"qq1c_con": "qq1cw", "qq1g_con": "QQ1GCW", "qq1e_con": "../../escape",
                "qq1d_con": "qq1d/deep", "qq1v_con": "c:qq1v", "qq1w_con": "qq1\\w", "qq1n_con": "",
                "qq1p_con": ".", "zz9g_con": "zz9gcw"}
        });
        fs::write(dir.join("audio/index.json"), index.to_string()).unwrap();
        let banks = banks_for_map(&dir, "qq1");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(banks.into_iter().collect::<Vec<_>>(), vec!["qq1cw".to_string(), "qq1gcw".to_string()]);
    }
}
