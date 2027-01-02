//! One `.bfepack` file for the prepared content of one game or of both, written and read by
//! the desktop app itself (`docs/desktop.md`, "Moving prepared content to another computer").
//!
//! A pack of one game is the archive released builds write and read ([`crate::archive`]): a
//! stored ZIP whose first entry, `bfe-content-manifest.json`, lists every file with its size and
//! SHA-256, and whose files sharing their bytes (hard links, case variants) are stored once and
//! listed as aliases of the first path. A pack of several games keeps each game's archive whole
//! under a folder named after the game (`swbf1/`, `swbf2/`), its own manifest first, behind a
//! small index at the top:
//!
//! ```json
//! {"format":"battlefront-eternal-content-pack","version":2,"created":"…",
//!  "games":[{"family":"swbf1","files":41508,"bytes":…,"stored":…},
//!           {"family":"swbf2","files":152244,"bytes":…,"stored":…}]}
//! ```
//!
//! The index's format is neither released format, and every entry of such a pack sits under a
//! game's folder, so a released build declines it cleanly before it writes anything.
//!
//! An import reads any of the three kinds. It stages everything in a new folder beside the
//! earlier imports, makes each shared file a hard link where the file system takes one and a
//! copy (or a clone, where the file system makes one for a copy) where it does not, checks every
//! stored file, and only then renames the folder into place for the caller to select. A game
//! the pack does not hold but the content in use has prepared is brought into the new folder
//! too (hard links where possible), so importing one game never takes away the other.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use bfe_content::layout::{family_dir, SWBF2_PREPARE_STATE_FILE};
use bfe_family::GameFamily;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::archive::{
    export_content_with_progress_for, export_destination, free_space,
    gigabytes, iso_timestamp, list_content_files, manifest_json, manifest_maps, plan_game_export,
    random_hex_suffix, read_entry_bytes, read_zip_entries_up_to, restore_files, safe_path,
    safe_path_for, validate_manifest_for, write_archive, write_game_files, ArchiveManifest,
    ContentFileRecord, GameExport, ZipEntryInfo, ARCHIVE_FORMAT, ARCHIVE_FORMAT_SWBF2,
    MANIFEST_NAME, MAX_BYTES, MAX_FILES, MAX_MANIFEST, RECEIPT_NAME,
};
use crate::paths::resolve_from;
use crate::prepare::{
    checkout_content_version, prepared_content_current, read_content_version, read_prepare_state,
};
use crate::swbf2_tree::{self, Swbf2Session, Swbf2Tools};

/// Format identifier of the index of a pack holding several games.
pub const PACK_FORMAT: &str = "battlefront-eternal-content-pack";

/// The pack layout this build writes and reads. Version 1 is the released one-game archive.
pub const PACK_VERSION: u32 = 2;

/// The most games one pack may hold: each game once.
const MAX_GAMES: usize = GameFamily::ALL.len();

const INVALID: &str = "Unsupported or invalid content export";
const NEWER: &str = "This file was saved by a newer version of Battlefront Eternal. Update Battlefront Eternal, then import it again.";
const MISMATCH: &str = "Archive files do not match the manifest";

/// The index at the top of a pack of several games.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackIndex {
    format: String,
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    games: Vec<PackIndexGame>,
}

/// One game of a pack's index: its id, file count, its bytes as plain files and as stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackIndexGame {
    family: String,
    files: usize,
    bytes: u64,
    stored: u64,
}

/// One game's part of an archive, checked: where its entries are, its manifest, its bytes.
pub(crate) struct Section {
    pub(crate) family: GameFamily,
    /// The folder its entries are under (`swbf2/`), empty for a one-game archive.
    pub(crate) prefix: String,
    pub(crate) manifest: ArchiveManifest,
    /// Every file's bytes, aliases included: what a copy without links needs.
    pub(crate) total: u64,
    /// The bytes of the stored files: what an import with hard links needs.
    pub(crate) stored: u64,
}

/// The name a player knows a game by.
pub fn game_name(family: GameFamily) -> &'static str {
    family.title()
}

fn cannot_play(family: GameFamily) -> String {
    format!(
        "This file holds prepared {} content, which this version of Battlefront Eternal cannot play. Nothing was changed.",
        game_name(family)
    )
}

/// Checks every entry kind, method and extent, the manifest or index, every game's manifest,
/// and that the stored entries are exactly the files the manifests store. Nothing is written.
pub(crate) fn read_pack(
    file: &mut File,
) -> Result<(BTreeMap<String, ZipEntryInfo>, Vec<Section>), String> {
    let entries = read_zip_entries_up_to(file, MAX_FILES * MAX_GAMES + 1 + MAX_GAMES)?;
    let archive_len = file
        .metadata()
        .map_err(|e| format!("Failed to stat archive: {}", e))?
        .len();
    for entry in entries.values() {
        // Only regular files: the high half of the external attributes is the Unix mode.
        let kind = (entry.external_attrs >> 16) & 0o170000;
        if kind != 0 && kind != 0o100000 {
            return Err("Only regular files are allowed in content exports".to_string());
        }
        if entry.flags & 1 != 0 {
            return Err("Encrypted content exports are not supported".to_string());
        }
        if entry.method != 0 && entry.method != 8 {
            return Err(format!(
                "Unsupported archive compression method for {}",
                entry.name
            ));
        }
        // A stored entry is as long as its file, and no entry reaches past the archive's end:
        // an absurd size is refused here, before a byte is written.
        let inside = entry
            .offset
            .checked_add(entry.compressed_size)
            .is_some_and(|end| end <= archive_len);
        if (entry.method == 0 && entry.compressed_size != entry.size) || !inside {
            return Err(format!("Archive entry is out of bounds: {}", entry.name));
        }
    }
    let top = entries
        .get(MANIFEST_NAME)
        .ok_or_else(|| "This file is not a Battlefront Eternal content export".to_string())?;
    let raw = read_entry_bytes(file, top, MAX_MANIFEST)?;
    let value: Value = serde_json::from_slice(&raw).map_err(|_| INVALID.to_string())?;
    let format = value.get("format").and_then(Value::as_str).unwrap_or("");
    let sections = if format == PACK_FORMAT {
        read_index(file, &entries, value)?
    } else if format == ARCHIVE_FORMAT || format == ARCHIVE_FORMAT_SWBF2 {
        let manifest: ArchiveManifest =
            serde_json::from_value(value).map_err(|_| INVALID.to_string())?;
        let family = manifest.family().ok_or_else(|| INVALID.to_string())?;
        let section = check_section(&entries, String::new(), manifest, family)?;
        // Every entry but the manifest is one of the game's files.
        let stored = section.manifest.files.iter().filter(|f| f.link_to.is_none()).count();
        if entries.len() - 1 != stored {
            return Err(MISMATCH.to_string());
        }
        vec![section]
    } else if format.starts_with("battlefront-eternal") {
        return Err(NEWER.to_string());
    } else {
        return Err(INVALID.to_string());
    };
    let mut bytes = 0u64;
    for section in &sections {
        bytes = bytes.saturating_add(section.total);
    }
    if bytes > MAX_BYTES {
        return Err("Content export is too large".to_string());
    }
    Ok((entries, sections))
}

/// The games of a pack of several games, each checked as a one-game archive under its folder.
fn read_index(
    file: &mut File,
    entries: &BTreeMap<String, ZipEntryInfo>,
    value: Value,
) -> Result<Vec<Section>, String> {
    let newer = value.get("version").and_then(Value::as_u64).is_some_and(|v| v > PACK_VERSION.into());
    if newer {
        return Err(NEWER.to_string());
    }
    let index: PackIndex = serde_json::from_value(value).map_err(|_| INVALID.to_string())?;
    if index.version != PACK_VERSION || index.games.is_empty() || index.games.len() > MAX_GAMES {
        return Err(INVALID.to_string());
    }
    let mut sections: Vec<Section> = Vec::new();
    for game in &index.games {
        let Some(family) = GameFamily::parse(&game.family).filter(|f| f.as_str() == game.family)
        else {
            return Err(format!(
                "This file holds a game this version of Battlefront Eternal does not know ({}). Update Battlefront Eternal, then import it again.",
                game.family
            ));
        };
        if sections.iter().any(|s| s.family == family) {
            return Err(INVALID.to_string());
        }
        let prefix = format!("{}/", family.as_str());
        let entry = entries
            .get(&format!("{prefix}{MANIFEST_NAME}"))
            .ok_or_else(|| INVALID.to_string())?;
        let raw = read_entry_bytes(file, entry, MAX_MANIFEST)?;
        let manifest: ArchiveManifest =
            serde_json::from_slice(&raw).map_err(|_| INVALID.to_string())?;
        if manifest.family() != Some(family) {
            return Err(INVALID.to_string());
        }
        let section = check_section(entries, prefix, manifest, family)?;
        if section.manifest.files.len() != game.files
            || section.total != game.bytes
            || section.stored != game.stored
        {
            return Err(MISMATCH.to_string());
        }
        sections.push(section);
    }
    // The index and the games' folders are the whole archive.
    let mut counted = 1usize;
    for section in &sections {
        let stored = section.manifest.files.iter().filter(|f| f.link_to.is_none()).count();
        counted += stored + 1;
    }
    if counted != entries.len() {
        return Err(MISMATCH.to_string());
    }
    for name in entries.keys() {
        if name != MANIFEST_NAME && !sections.iter().any(|s| name.starts_with(&s.prefix)) {
            return Err(MISMATCH.to_string());
        }
    }
    Ok(sections)
}

/// Checks one game's manifest and the entries under `prefix`: every entry a safe path of the
/// game's content, every stored file present at its size, aliases only of stored files (no
/// chains, no loops: `validate_manifest_for`).
fn check_section(
    entries: &BTreeMap<String, ZipEntryInfo>,
    prefix: String,
    manifest: ArchiveManifest,
    family: GameFamily,
) -> Result<Section, String> {
    let total = validate_manifest_for(&manifest, family)?;
    let own_manifest = format!("{prefix}{MANIFEST_NAME}");
    for name in entries.keys() {
        if *name == own_manifest || (prefix.is_empty() && name == MANIFEST_NAME) {
            continue;
        }
        if let Some(path) = name.strip_prefix(prefix.as_str()) {
            safe_path_for(path, true, family)?;
        }
    }
    let mut stored = 0u64;
    for record in manifest.files.iter().filter(|f| f.link_to.is_none()) {
        let present = entries
            .get(&format!("{prefix}{}", record.path))
            .is_some_and(|e| e.size == record.size);
        if !present {
            return Err(MISMATCH.to_string());
        }
        stored = stored.saturating_add(record.size);
    }
    Ok(Section {
        family,
        prefix,
        manifest,
        total,
        stored,
    })
}

/// What an archive holds, as an import screen names it before anything is written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    pub archive_path: PathBuf,
    /// Whether it is a pack of several games (version 2) rather than a one-game archive.
    pub several: bool,
    pub created: Option<String>,
    pub games: Vec<PackGameInfo>,
}

/// One game of an archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackGameInfo {
    pub family: GameFamily,
    pub files: usize,
    /// Its bytes as plain files.
    pub bytes: u64,
    /// Its bytes as stored, each shared file once.
    pub stored: u64,
    pub maps: Vec<String>,
}

/// Checks an archive of any kind this build reads, without extracting anything.
pub fn inspect_pack(archive_path: &Path) -> Result<PackInfo, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let resolved = resolve_from(&cwd, archive_path);
    let mut file = File::open(&resolved)
        .map_err(|e| format!("Failed to open archive {}: {}", resolved.display(), e))?;
    let (_, sections) = read_pack(&mut file)?;
    Ok(PackInfo {
        archive_path: resolved,
        several: sections.iter().any(|s| !s.prefix.is_empty()),
        created: sections.first().and_then(|s| s.manifest.created.clone()),
        games: sections
            .iter()
            .map(|s| PackGameInfo {
                family: s.family,
                files: s.manifest.files.len(),
                bytes: s.total,
                stored: s.stored,
                maps: manifest_maps(&s.manifest),
            })
            .collect(),
    })
}

/// How far one game of a transfer is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameProgress {
    pub family: GameFamily,
    /// Bytes done of `total` in the current phase.
    pub done: u64,
    pub total: u64,
    /// A game the content in use had prepared and the import brings along.
    pub kept: bool,
}

/// One progress report of an export or import, sent at least every 64 KiB of data. An `Err`
/// from the callback cancels the work, removes what it wrote and is returned unchanged.
pub struct PackReport<'a> {
    /// What happens now, in the words of the released screens: `Checking content`, `Recording
    /// original source hashes`, `Exporting content`, `Importing and verifying`, `Restoring shared
    /// content`, `Keeping prepared content`.
    pub phase: &'a str,
    /// The file it is on, relative to its game's folder.
    pub file: &'a str,
    /// The game it is on.
    pub game: GameFamily,
    /// Every game of the transfer, in order.
    pub games: &'a [GameProgress],
    /// Bytes done of `total`, over all games, in the current phase.
    pub done: u64,
    pub total: u64,
}

fn sums(games: &[GameProgress]) -> (u64, u64) {
    games.iter().fold((0, 0), |(d, t), g| (d + g.done, t + g.total))
}

/// What an export wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackExportSummary {
    pub archive_path: PathBuf,
    pub games: Vec<GameFamily>,
    pub files: usize,
    /// The games' bytes as plain files.
    pub bytes: u64,
    /// The archive's size.
    pub archive_bytes: u64,
}

/// Exports the prepared content of `families` (in game order, each once) from `content_dir` to
/// one archive. One game gives the released archive of that game, which released builds
/// import; several give a pack of several games. Writes a hidden `.part` sibling first and
/// renames it into place at the end.
pub fn export_pack_with_progress(
    content_dir: &Path,
    families: &[GameFamily],
    archive_path: &Path,
    tools_dir: Option<&Path>,
    mut progress: impl FnMut(&PackReport) -> Result<(), String>,
) -> Result<PackExportSummary, String> {
    export_pack_with_progress_inner(content_dir, families, archive_path, tools_dir, &mut progress)
}

fn export_pack_with_progress_inner(
    content_dir: &Path,
    families: &[GameFamily],
    archive_path: &Path,
    tools_dir: Option<&Path>,
    progress: &mut dyn FnMut(&PackReport) -> Result<(), String>,
) -> Result<PackExportSummary, String> {
    let games: Vec<GameFamily> = GameFamily::ALL
        .into_iter()
        .filter(|f| families.contains(f))
        .collect();
    let mut state: Vec<GameProgress> = games
        .iter()
        .map(|&family| GameProgress { family, done: 0, total: 0, kept: false })
        .collect();
    match games.as_slice() {
        [] => return Err("Choose a game to export.".to_string()),
        [family] => {
            let family = *family;
            let summary = export_content_with_progress_for(
                content_dir,
                family,
                archive_path,
                tools_dir,
                |phase, file, done, total| {
                    state[0].done = done;
                    state[0].total = total;
                    progress(&PackReport { phase, file, game: family, games: &state, done, total })
                },
            )?;
            return Ok(PackExportSummary {
                archive_path: summary.archive_path,
                games,
                files: summary.files,
                bytes: summary.bytes,
                archive_bytes: summary.archive_bytes,
            });
        }
        _ => {}
    }
    let content_version = match tools_dir {
        Some(dir) => read_content_version(dir)?,
        None => checkout_content_version()?,
    };
    let out = export_destination(content_dir, &games, archive_path, tools_dir, &mut |prior| {
        read_pack(prior).is_ok()
    })?;
    // Every game is checked and hashed (and a 2005 tree locked) before a byte is written.
    let mut planned: Vec<GameExport> = Vec::new();
    for (i, &family) in games.iter().enumerate() {
        let game = plan_game_export(
            content_dir,
            family,
            tools_dir,
            &content_version,
            &mut |phase, file, done, total| {
                state[i].done = done;
                state[i].total = total;
                let (done, total) = sums(&state);
                progress(&PackReport { phase, file, game: family, games: &state, done, total })
            },
        )?;
        planned.push(game);
    }
    let index = PackIndex {
        format: PACK_FORMAT.to_string(),
        version: PACK_VERSION,
        created: Some(iso_timestamp(std::time::SystemTime::now())),
        games: planned
            .iter()
            .map(|g| PackIndexGame {
                family: g.family.as_str().to_string(),
                files: g.manifest.files.len(),
                bytes: g.total,
                stored: g.stored,
            })
            .collect(),
    };
    let index_bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    let mut manifests = Vec::new();
    for game in &planned {
        manifests.push(manifest_json(&game.manifest)?);
    }
    let mut needed = index_bytes.len() as u64;
    for (game, manifest) in planned.iter().zip(&manifests) {
        needed += game.stored + manifest.len() as u64;
    }
    for (slot, game) in state.iter_mut().zip(&planned) {
        slot.done = 0;
        slot.total = game.total;
    }
    let archive_bytes = write_archive(&out, needed, &mut |writer| {
        writer.add_bytes(MANIFEST_NAME, &index_bytes, 0o100664)?;
        for (i, (game, manifest)) in planned.iter().zip(&manifests).enumerate() {
            let prefix = format!("{}/", game.family.as_str());
            writer.add_bytes(&format!("{prefix}{MANIFEST_NAME}"), manifest, 0o100664)?;
            let mut written = 0u64;
            write_game_files(writer, &prefix, game, &mut written, &mut |file, written| {
                state[i].done = written;
                let (done, total) = sums(&state);
                progress(&PackReport {
                    phase: "Exporting content",
                    file,
                    game: game.family,
                    games: &state,
                    done,
                    total,
                })
            })?;
        }
        Ok(())
    })?;
    Ok(PackExportSummary {
        archive_path: out,
        games,
        files: planned.iter().map(|g| g.manifest.files.len()).sum(),
        bytes: planned.iter().map(|g| g.total).sum(),
        archive_bytes,
    })
}

/// What an import made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackImportSummary {
    /// The new content folder (`<destination_parent>/content-<id>`), for the caller to select.
    pub content_dir: PathBuf,
    /// The games the archive held, each now in the new folder.
    pub games: Vec<ImportedGame>,
    /// The games the content in use had prepared and the new folder keeps.
    pub kept: Vec<GameFamily>,
}

/// One game an import restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedGame {
    pub family: GameFamily,
    pub files: usize,
    pub bytes: u64,
    pub maps: Vec<String>,
}

/// What an import may do, for tests that need another answer than the build's.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct ImportOptions {
    /// Whether this build plays a game ([`GameFamily::is_available`]).
    pub playable: fn(GameFamily) -> bool,
    /// Whether the destination takes hard links: `None` asks the file system.
    pub links: Option<bool>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { playable: GameFamily::is_available, links: None }
    }
}

/// Imports an archive of any kind this build reads into a new folder under
/// `destination_parent` (see the module comment). `current` is the content folder in use: a
/// game the archive does not hold but `current` has completely prepared is kept in the new
/// folder. Leftovers of an interrupted import there are removed first.
pub fn import_pack_with_progress(
    archive_path: &Path,
    destination_parent: &Path,
    current: Option<&Path>,
    tools_dir: Option<&Path>,
    progress: impl FnMut(&PackReport) -> Result<(), String>,
) -> Result<PackImportSummary, String> {
    import_pack_with(
        archive_path,
        destination_parent,
        current,
        tools_dir,
        ImportOptions::default(),
        progress,
    )
}

/// [`import_pack_with_progress`] with [`ImportOptions`].
#[doc(hidden)]
pub fn import_pack_with(
    archive_path: &Path,
    destination_parent: &Path,
    current: Option<&Path>,
    tools_dir: Option<&Path>,
    options: ImportOptions,
    mut progress: impl FnMut(&PackReport) -> Result<(), String>,
) -> Result<PackImportSummary, String> {
    import_pack_with_inner(
        archive_path,
        destination_parent,
        current,
        tools_dir,
        options,
        &mut progress,
    )
}

fn import_pack_with_inner(
    archive_path: &Path,
    destination_parent: &Path,
    current: Option<&Path>,
    tools_dir: Option<&Path>,
    options: ImportOptions,
    progress: &mut dyn FnMut(&PackReport) -> Result<(), String>,
) -> Result<PackImportSummary, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let resolved = resolve_from(&cwd, archive_path);
    let mut file = File::open(&resolved)
        .map_err(|e| format!("Failed to open archive {}: {}", resolved.display(), e))?;
    let (entries, sections) = read_pack(&mut file)?;
    if let Some(section) = sections.iter().find(|s| !(options.playable)(s.family)) {
        return Err(cannot_play(section.family));
    }
    let holds = |family| sections.iter().any(|s: &Section| s.family == family);
    let tools2 = if holds(GameFamily::Swbf2) {
        Some(swbf2_tree::swbf2_tools(tools_dir)?)
    } else {
        swbf2_tree::swbf2_tools(tools_dir).ok()
    };
    if let (Some(section), Some(tools)) =
        (sections.iter().find(|s| s.family == GameFamily::Swbf2), &tools2)
    {
        check_swbf2_record(&mut file, &entries, section, tools)?;
    }
    let content_version = match tools_dir {
        Some(dir) => read_content_version(dir)?,
        None => checkout_content_version()?,
    };
    let parent = match &tools2 {
        Some(tools) => swbf2_tree::archive_destination(destination_parent, tools, true)?,
        None => resolve_from(&cwd, destination_parent),
    };
    fs::create_dir_all(&parent)
        .map_err(|e| format!("Failed creating {}: {}", parent.display(), e))?;
    clean_interrupted_imports(&parent);

    // The staging folder `.import-<id>` belongs to this import while `.import-<id>.lock` is
    // locked; it becomes `content-<id>` only when everything in it is checked.
    let id = random_hex_suffix();
    let staging = parent.join(format!(".import-{id}"));
    let target = parent.join(format!("content-{id}"));
    let lock_path = parent.join(format!(".import-{id}.lock"));
    let lock = File::create(&lock_path)
        .map_err(|e| format!("Failed creating {}: {}", lock_path.display(), e))?;
    if lock.try_lock().is_err() {
        return Err("Another import is using the same folder. Try again.".to_string());
    }
    let two = holds(GameFamily::Swbf2);
    let made = (|| -> Result<(), String> {
        if two {
            swbf2_tree::require_new_tree(&target)?;
            swbf2_tree::require_new_tree(&staging)?;
        }
        fs::create_dir(&staging).map_err(|e| format!("Failed creating {}: {e}", staging.display()))
    })();
    if let Err(error) = made {
        drop(lock);
        let _ = fs::remove_file(&lock_path);
        return Err(error);
    }

    let result = (|| -> Result<PackImportSummary, String> {
        let links = options.links.unwrap_or_else(|| links_work(&staging));
        let kept = plan_kept(current, &sections, tools2.as_ref(), &content_version, &options, &staging, links)?;
        let mut needed = 0u64;
        for section in &sections {
            needed += if links { section.stored } else { section.total };
        }
        for game in &kept {
            needed += game.needed;
        }
        check_space(&parent, needed, links, &sections)?;

        // The 2005 tree's marker goes in before any 2004 file lands at the folder's top.
        let swbf2_here = two || kept.iter().any(|k| k.family == GameFamily::Swbf2);
        if swbf2_here {
            swbf2_tree::mark_new_tree(&family_dir(&staging, GameFamily::Swbf2))?;
        }
        let mut state: Vec<GameProgress> = sections
            .iter()
            // Counted in bytes written: with links, a shared file's other names cost nothing.
            .map(|s| GameProgress {
                family: s.family,
                done: 0,
                total: if links { s.stored } else { s.total },
                kept: false,
            })
            .chain(kept.iter().map(|k| GameProgress {
                family: k.family,
                done: 0,
                total: k.work,
                kept: true,
            }))
            .collect();
        progress(&PackReport {
            phase: "Starting…",
            file: "",
            game: state[0].family,
            games: &state,
            done: 0,
            total: sums(&state).1,
        })?;
        for (i, section) in sections.iter().enumerate() {
            let dest = family_dir(&staging, section.family);
            fs::create_dir_all(&dest)
                .map_err(|e| format!("Failed creating staging dir: {}", e))?;
            restore_files(
                &mut file,
                &entries,
                &section.prefix,
                &section.manifest,
                section.family,
                &dest,
                links,
                &mut |phase, path, done| {
                    state[i].done = done.min(state[i].total);
                    let (done, total) = sums(&state);
                    progress(&PackReport {
                        phase,
                        file: path,
                        game: section.family,
                        games: &state,
                        done,
                        total,
                    })
                },
            )?;
            // Provenance outside the playable roots, as the game's manifest itself: relocating
            // to an installed copy later reads `source` from it.
            let receipt = serde_json::to_vec(&section.manifest).map_err(|e| e.to_string())?;
            fs::write(dest.join(RECEIPT_NAME), receipt)
                .map_err(|e| format!("Failed writing {}: {}", RECEIPT_NAME, e))?;
        }
        let first_kept = sections.len();
        for (j, game) in kept.iter().enumerate() {
            let dest = family_dir(&staging, game.family);
            keep_game(game, &dest, links, &mut |path, done| {
                state[first_kept + j].done = done.min(state[first_kept + j].total);
                let (done, total) = sums(&state);
                progress(&PackReport {
                    phase: "Keeping prepared content",
                    file: path,
                    game: game.family,
                    games: &state,
                    done,
                    total,
                })
            })?;
        }
        // A 2005 tree counts only when it is complete by the test verification uses.
        if swbf2_here {
            if let Some(tools) = &tools2 {
                swbf2_tree::check_restored(&family_dir(&staging, GameFamily::Swbf2), tools)?;
            }
        }
        fs::rename(&staging, &target)
            .map_err(|e| format!("Failed moving imported content into place: {}", e))?;
        Ok(PackImportSummary {
            content_dir: target.clone(),
            games: sections
                .iter()
                .map(|s| ImportedGame {
                    family: s.family,
                    files: s.manifest.files.len(),
                    bytes: s.total,
                    maps: manifest_maps(&s.manifest),
                })
                .collect(),
            kept: kept.iter().map(|k| k.family).collect(),
        })
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    drop(lock);
    let _ = fs::remove_file(&lock_path);
    result
}

/// The fields of a 2005 preparation record that decide whether this build's tools accept it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordHead {
    family: Option<String>,
    version: Option<u32>,
    map_import_version: Option<u32>,
    muzzle_version: Option<u32>,
    common_version: Option<u32>,
    swbf2_version: Option<u32>,
    complete: Option<bool>,
}

/// Refuses a 2005 pack prepared by other tools before anything is written: its record must
/// name this build's 2005 generation and content versions, and say it finished.
fn check_swbf2_record(
    file: &mut File,
    entries: &BTreeMap<String, ZipEntryInfo>,
    section: &Section,
    tools: &Swbf2Tools,
) -> Result<(), String> {
    let other = |why: &str| {
        format!(
            "This file holds Battlefront II (2005) content prepared by another version of Battlefront Eternal ({why}). Export it again with this version, or prepare the game on this computer. Nothing was changed."
        )
    };
    let record = section
        .manifest
        .files
        .iter()
        .find(|f| f.path == SWBF2_PREPARE_STATE_FILE)
        .ok_or_else(|| other("it has no preparation record"))?;
    let path = record.link_to.as_deref().unwrap_or(&record.path);
    let entry = entries
        .get(&format!("{}{path}", section.prefix))
        .ok_or_else(|| MISMATCH.to_string())?;
    let raw = read_entry_bytes(file, entry, MAX_MANIFEST)?;
    let head: RecordHead =
        serde_json::from_slice(&raw).map_err(|_| other("its record cannot be read"))?;
    if head.family.as_deref() != Some(GameFamily::Swbf2.as_str()) {
        return Err(other("its record is not a 2005 record"));
    }
    // An older generation this build plays lands as it is and is brought up to date when the
    // game is found (`Swbf2Record::Upgradable`).
    if !head.swbf2_version.is_some_and(|generation| swbf2_tree::importable(generation, tools.generation)) {
        return Err(other("another generation of the 2005 tools"));
    }
    let versions = [
        head.version == Some(tools.content.state),
        swbf2_tree::maps_compatible(head.map_import_version, tools.content.maps),
        head.muzzle_version == Some(tools.content.sides),
        head.common_version == Some(tools.content.common),
    ];
    if versions.contains(&false) {
        return Err(other("other content versions"));
    }
    if head.complete != Some(true) {
        return Err(other("its preparation did not finish"));
    }
    Ok(())
}

/// Whether `dir` takes hard links between its files (exFAT and FAT do not).
fn links_work(dir: &Path) -> bool {
    let first = dir.join(".link-check-1");
    let second = dir.join(".link-check-2");
    let works = fs::write(&first, b"1").is_ok() && fs::hard_link(&first, &second).is_ok();
    let _ = fs::remove_file(&second);
    let _ = fs::remove_file(&first);
    works
}

fn check_space(parent: &Path, needed: u64, links: bool, sections: &[Section]) -> Result<(), String> {
    let Some(free) = free_space(parent) else {
        return Ok(());
    };
    if free >= needed.saturating_add(32 * 1024 * 1024) {
        return Ok(());
    }
    let mut message = format!(
        "Not enough free disk space. About {} GB is needed and {} GB is free.",
        gigabytes(needed),
        free / (1024 * 1024 * 1024)
    );
    let shared: u64 = sections.iter().map(|s| s.total - s.stored).sum();
    if !links && shared > 0 {
        message.push_str(&format!(
            " This drive cannot share one file between folders (exFAT and FAT drives cannot), so {} GB of shared files are copied; on a drive that can, the import needs about {} GB less.",
            gigabytes(shared),
            gigabytes(shared)
        ));
    }
    Err(message)
}

/// What a hard link costs on the progress bar: about one block written.
const LINK_COST: u32 = 4096;

/// A game the content in use has completely prepared, to keep in the new folder.
struct Kept {
    family: GameFamily,
    /// Its files (`(relative, full, size, link identity)`), as an export lists them.
    files: Vec<ContentFileRecord>,
    /// Its import receipt, when it came from an archive itself.
    receipt: Option<PathBuf>,
    /// Its work for the progress bar: a hard-linked name counts as one block
    /// ([`LINK_COST`]), a copied file as its bytes.
    work: u64,
    /// Whether its files can be hard linked into the new folder (the same volume).
    across: bool,
    /// The bytes the new folder needs for it.
    needed: u64,
    /// A 2005 tree stays locked while it is read.
    _lock: Option<Swbf2Session>,
}

/// The games `current` has completely prepared that the archive does not hold.
fn plan_kept(
    current: Option<&Path>,
    sections: &[Section],
    tools2: Option<&Swbf2Tools>,
    content_version: &bfe_content::prepare::ContentVersion,
    options: &ImportOptions,
    staging: &Path,
    links: bool,
) -> Result<Vec<Kept>, String> {
    let Some(current) = current else {
        return Ok(Vec::new());
    };
    let mut kept = Vec::new();
    for family in GameFamily::ALL {
        if sections.iter().any(|s| s.family == family) || !(options.playable)(family) {
            continue;
        }
        let (dir, files, lock) = match family {
            GameFamily::Swbf1 => {
                let state = read_prepare_state(Some(current));
                if !current.is_dir() || !prepared_content_current(state.as_ref(), content_version) {
                    continue;
                }
                (current.to_path_buf(), list_content_files(current)?, None)
            }
            GameFamily::Swbf2 => {
                let Some(tools) = tools2 else { continue };
                let Ok(tree) = swbf2_tree::locate(current) else { continue };
                if !swbf2_tree::inspect(&tree.dir, tools, None).is_ok_and(|found| found.plays()) {
                    continue;
                }
                // Locked like an export: a preparation cannot change it while it is read.
                let session = swbf2_tree::complete_session(current, tools)?;
                let files = swbf2_tree::content_files(&session.tree.dir)?;
                (session.tree.dir.clone(), files, Some(session))
            }
        };
        let receipt = Some(dir.join(RECEIPT_NAME)).filter(|p| p.is_file());
        let total: u64 = files.iter().map(|f| f.2).sum();
        let mut seen = BTreeSet::new();
        let (mut unique, mut firsts) = (0u64, 0usize);
        for (_, _, size, key) in &files {
            if key.is_none_or(|k| seen.insert(k)) {
                unique += size;
                firsts += 1;
            }
        }
        let across = files
            .first()
            .is_some_and(|(_, full, _, _)| {
                let probe = staging.join(".link-check-across");
                let works = fs::hard_link(full, &probe).is_ok();
                let _ = fs::remove_file(&probe);
                works
            });
        let needed = if across { 0 } else if links { unique } else { total };
        let link: u64 = LINK_COST.into();
        let names = files.len() as u64;
        let work = if across {
            names * link
        } else if links {
            unique + (names - firsts as u64) * link
        } else {
            total
        };
        kept.push(Kept { family, files, receipt, work, across, needed, _lock: lock });
    }
    Ok(kept)
}

/// Brings a kept game into `dest`: each file a hard link to the one in use where the volume
/// allows, else a copy whose other names are hard links to it where `links`, else copies.
fn keep_game(
    game: &Kept,
    dest: &Path,
    links: bool,
    progress: &mut dyn FnMut(&str, u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut firsts: BTreeMap<(u64, u64), PathBuf> = BTreeMap::new();
    let mut done = 0u64;
    for (relative, full, size, key) in &game.files {
        let mut target = dest.to_path_buf();
        target.extend(safe_path(relative, false)?);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating {}: {}", parent.display(), e))?;
        }
        let linked = (game.across && fs::hard_link(full, &target).is_ok())
            || (links
                && key
                    .and_then(|k| firsts.get(&k))
                    .is_some_and(|first| fs::hard_link(first, &target).is_ok()));
        if !linked {
            fs::copy(full, &target)
                .map_err(|e| format!("Failed copying {}: {}", relative, e))?;
            let copied = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
            if copied != *size {
                return Err(format!("Content changed while importing: {}", relative));
            }
        }
        if let Some(key) = key {
            firsts.entry(*key).or_insert(target);
        }
        done += if linked { LINK_COST.into() } else { *size };
        progress(relative, done)?;
    }
    if let Some(receipt) = &game.receipt {
        fs::copy(receipt, dest.join(RECEIPT_NAME))
            .map_err(|e| format!("Failed copying {}: {}", RECEIPT_NAME, e))?;
    }
    Ok(())
}

/// Removes what interrupted imports left under `parent`: each `.import-<id>` staging folder
/// (and its `.import-<id>.lock`) whose lock no running import holds. Returns how many folders
/// it removed. Released builds left their staging folders without a lock file; those go too.
pub fn clean_interrupted_imports(parent: &Path) -> usize {
    let Ok(list) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in list.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_prefix(".import-") else { continue };
        let id = id.strip_suffix(".lock").unwrap_or(id);
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let lock_path = parent.join(format!(".import-{id}.lock"));
        let Ok(lock) = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)
        else {
            continue;
        };
        if lock.try_lock().is_err() {
            continue;
        }
        let staging = parent.join(format!(".import-{id}"));
        if staging.is_dir() && fs::remove_dir_all(&staging).is_ok() {
            removed += 1;
        }
        drop(lock);
        if !staging.exists() {
            let _ = fs::remove_file(&lock_path);
        }
    }
    removed
}

#[cfg(test)]
mod tests;
