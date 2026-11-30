//! The mod manager's engine side: what a mod is, installing it beside the
//! game's prepared library, which mods are on and in what order, and removing
//! it again (docs/mods-internals.md).
//!
//! Layout under `<user data>/mods/` (or a server's `<data>/mods/`):
//! - `mods/<id>/source/`: the mod's files as its author published them, less
//!   any program file (never installed);
//! - `mods/<id>/bfe-mod.json`: its [`ModRecord`];
//! - `mods/<id>/prepared/<generation>/`: its content prepared by the game's own
//!   preparation tools, beside (never inside) the prepared library;
//! - `mods/state.json`: which mods are on, their order and "Classic only";
//!   never written while no mod is installed.

pub mod archive_io;
pub mod catalogue;
pub mod detect;
pub mod prepare;
pub mod rar;
pub mod session;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

pub use bfe_content::mods::{
    battle_content_root, classify_impact, enabled_prepared, map_mod, prune_overlay_cache,
    read_mod_record, read_mod_state, replacement_overlays, scan_installed_records,
    session_battle_root, shell_content_root, slugify_mod_id, validate_mod_id, ModImpact, ModKind,
    ModMission, ModRecord, ModReplacement, ModState, ProfileModState, MOD_RECORD_FILE,
    MOD_RECORD_SCHEMA, MOD_STATE_FILE,
};
use bfe_family::GameFamily;
use serde::{Deserialize, Serialize};

pub use crate::mods::catalogue::{
    bundled_catalogue, is_valid_sha256, Catalogue, CatalogueEntry, CatalogueFetchResult, CatalogueTestStatus,
    DEFAULT_CATALOGUE_URL,
};
pub use crate::mods::session::{server_mod_info, MissingServerMod, SessionModPlan};
pub use bfe_online::mods::ServerModInfo;

use crate::archive::{hash_file, iso_timestamp, random_hex_suffix};
use crate::discover::inspect_content;
use crate::mods::archive_io::{extract_source_to, CANCELLED_MSG};
use crate::mods::detect::inspect_mod_source;
use crate::prepare::{
    checkout_content_version, prepared_content_current, read_content_version, read_prepare_state,
    ToolchainOptions,
};
use crate::swbf2_tree;

/// Archive or directory container format recognized during inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceFormat {
    Directory,
    Zip,
    SevenZip,
    Rar,
}

/// What a mod archive or folder is, worked out before anything is extracted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModInspection {
    pub source_path: PathBuf,
    pub format: SourceFormat,
    pub suggested_id: String,
    pub suggested_name: String,
    pub game: GameFamily,
    pub kinds: Vec<ModKind>,
    pub impact: ModImpact,
    /// Files that will be installed (program files left out).
    pub file_count: u32,
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub total_bytes: f64,
    /// Add-on folders (each with `addme.script` and its game files), relative to the source.
    pub addon_dirs: Vec<String>,
    /// Folders laid out like the game's `data/_lvl_pc`, relative to the source.
    pub data_roots: Vec<String>,
    pub replaces: Vec<ModReplacement>,
    /// Plain notes for the player (programs left out, files that have no effect).
    pub warnings: Vec<String>,
    /// The mod's game is not prepared yet: installing it is refused until it is.
    pub needs_game_prepared: bool,
    /// Program files in the source that are never installed.
    #[serde(default)]
    pub left_out: Vec<String>,
}

/// An installed mod as the manager lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledMod {
    pub record: ModRecord,
    pub enabled: bool,
    /// Zero-based load order among enabled mods (later wins); `None` when disabled.
    pub order: Option<u32>,
    pub impact: ModImpact,
    /// True when `mods/<id>/prepared/<current generation>/` is complete.
    pub prepared_ready: bool,
    /// A picture of the mod from its own files, once one is known.
    pub picture_path: Option<PathBuf>,
    /// Folder `mods/<id>` on disk.
    pub dir: PathBuf,
    /// Ids of the mods this one requires that are not installed.
    #[serde(default)]
    pub missing_requires: Vec<String>,
}

impl InstalledMod {
    /// Whether this mod has add-on maps or preparable replacements whose
    /// prepared overlay for the current generation is not ready yet.
    pub fn needs_prepare(&self) -> bool {
        let preparable = !self.record.addon_dirs.is_empty()
            || detect::has_preparable_replacements(&self.record.replaces, self.record.game);
        preparable && !self.prepared_ready
    }
}

/// Two or more enabled mods replacing the same file: shown, never guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModConflict {
    pub target: String,
    pub kind: ModKind,
    /// Enabled mod ids touching `target`, in load order (the last one wins).
    pub mod_ids: Vec<String>,
    pub winner_id: String,
}

/// Phase of a download, install or preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModInstallPhase {
    Downloading,
    Verifying,
    Extracting,
    Preparing,
    Finishing,
    Done,
    Cancelled,
    Failed,
}

/// One progress report of a download, install or preparation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModInstallProgress {
    pub mod_id: Option<String>,
    pub phase: ModInstallPhase,
    pub phase_label: String,
    pub detail: String,
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub done_bytes: f64,
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub total_bytes: f64,
    pub fraction: f32,
    pub eta_seconds: Option<f64>,
}

impl ModInstallProgress {
    fn new(mod_id: &str, phase: ModInstallPhase, label: &str, detail: &str) -> Self {
        Self {
            mod_id: Some(mod_id.to_string()),
            phase,
            phase_label: label.to_string(),
            detail: detail.to_string(),
            done_bytes: 0.0,
            total_bytes: 0.0,
            fraction: 0.0,
            eta_seconds: None,
        }
    }

    /// The same report with `done` of `total` bytes, its fraction and a time
    /// left estimated from the rate since `started` (none in the first half second).
    fn bytes(mut self, done: f64, total: f64, started: Instant) -> Self {
        self.done_bytes = done;
        self.total_bytes = total;
        self.fraction = if total > 0.0 { (done / total).clamp(0.0, 1.0) as f32 } else { 1.0 };
        let elapsed = started.elapsed().as_secs_f64();
        self.eta_seconds = (elapsed >= 0.5 && done > 0.0 && total >= done)
            .then(|| elapsed * (total - done) / done);
        self
    }
}

/// Cooperative cancellation shared with a long download, install or preparation.
#[derive(Clone, Default, Debug)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the player or the catalogue knows about a mod being installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModInstallMetadata {
    /// A stable id (the catalogue's): installing again under it updates the mod.
    pub id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub authors: Vec<String>,
    pub source_url: Option<String>,
    pub page_url: Option<String>,
    pub licence: Option<String>,
    pub description: Option<String>,
    /// Ids of mods this one needs (the catalogue's `requires`).
    pub requires: Vec<String>,
}

/// A byte count for cards and dialogs (`"1.4 GB"`, `"245 MB"`, `"12 KB"`).
pub fn size_text(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 MB".to_string();
    }
    let gb = bytes / (1024.0 * 1024.0 * 1024.0);
    if gb >= 1.0 {
        return format!("{gb:.1} GB");
    }
    let mb = bytes / (1024.0 * 1024.0);
    if mb >= 1.0 {
        return format!("{mb:.0} MB");
    }
    format!("{:.0} KB", (bytes / 1024.0).max(1.0))
}

/// The mods of one user data folder (or one server's data folder).
#[derive(Debug, Clone)]
pub struct ModContext {
    pub mods_dir: PathBuf,
    pub content_root: PathBuf,
    pub game_dirs: BTreeMap<GameFamily, PathBuf>,
    pub toolchain: Option<ToolchainOptions>,
    pub timings_file: Option<PathBuf>,
    pub enhanced_sound: bool,
    pub profile: Option<String>,
    /// Which games are prepared (`[2004, 2005]`) when the caller already knows;
    /// `None` checks the prepared library.
    pub prepared: Option<[bool; 2]>,
    /// The environment the preparation tools start from (the client names itself as the
    /// mission recorder in it); empty: this program's own environment.
    pub tool_env: BTreeMap<String, String>,
    /// Tests serve downloads from a loopback `http://` server.
    #[cfg(test)]
    pub(crate) allow_loopback_http: bool,
}

impl ModContext {
    /// The mods of `<user_data_dir>/mods` for the library at `content_root`.
    pub fn new(user_data_dir: &Path, content_root: &Path) -> Self {
        Self {
            mods_dir: user_data_dir.join("mods"),
            content_root: content_root.to_path_buf(),
            game_dirs: BTreeMap::new(),
            toolchain: None,
            timings_file: Some(user_data_dir.join("prepare-timings.json")),
            enhanced_sound: true,
            profile: None,
            prepared: None,
            tool_env: BTreeMap::new(),
            #[cfg(test)]
            allow_loopback_http: false,
        }
    }

    fn tools_dir(&self) -> Option<PathBuf> {
        self.toolchain.as_ref().map(|t| crate::prepare::toolchain_paths(t).tools)
    }

    /// The generation of prepared content the tools write for `family`: a mod's
    /// prepared folder is named by it and made again when it changes.
    pub fn current_generation(&self, family: GameFamily) -> u32 {
        let tools = self.tools_dir();
        match family {
            GameFamily::Swbf1 => tools
                .as_deref()
                .and_then(|d| read_content_version(d).ok())
                .or_else(|| checkout_content_version().ok())
                .map_or(1, |v| v.maps),
            GameFamily::Swbf2 => swbf2_tree::swbf2_tools(tools.as_deref()).map_or(1, |t| t.generation),
        }
    }

    /// Which games are prepared in the library: `[2004, 2005]`.
    pub fn prepared_games(&self) -> [bool; 2] {
        if let Some(known) = self.prepared {
            return known;
        }
        let tools = self.tools_dir();
        let swbf1 = inspect_content(&self.content_root).is_some()
            && tools
                .as_deref()
                .and_then(|d| read_content_version(d).ok())
                .or_else(|| checkout_content_version().ok())
                .is_some_and(|v| prepared_content_current(read_prepare_state(Some(&self.content_root)).as_ref(), &v));
        let swbf2 = swbf2_tree::swbf2_tools(tools.as_deref()).is_ok_and(|t| {
            swbf2_tree::locate(&self.content_root)
                .ok()
                .and_then(|tree| swbf2_tree::inspect(&tree.dir, &t, None).ok())
                == Some(swbf2_tree::Swbf2Record::Complete)
        });
        [swbf1, swbf2]
    }

    /// `mods/state.json`, or the default state when there is none (nothing is created).
    pub fn load_state(&self) -> Result<ModState, String> {
        read_mod_state(&self.mods_dir)
    }

    /// Whether "Classic only" is on for the current profile.
    pub fn classic_only(&self) -> bool {
        self.load_state()
            .map(|s| s.for_profile(self.profile.as_deref()).classic_only)
            .unwrap_or(false)
    }

    /// Turns "Classic only" on or off. Writes nothing while no mod is installed
    /// and the switch stays off.
    pub fn set_classic_only(&self, enabled: bool) -> Result<(), String> {
        let mut state = self.load_state()?;
        state.for_profile_mut(self.profile.as_deref()).classic_only = enabled;
        self.save_state(&state)
    }

    /// Every installed mod: enabled ones in load order first, then the rest by name.
    pub fn list_installed(&self) -> Result<Vec<InstalledMod>, String> {
        let records = scan_installed_records(&self.mods_dir)?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let state = self.load_state()?;
        let active = state.for_profile(self.profile.as_deref());
        let mut out: Vec<InstalledMod> = records
            .into_iter()
            .map(|record| {
                let order = active.enabled.iter().position(|id| id == &record.id);
                self.installed(record, order.and_then(|i| u32::try_from(i).ok()))
            })
            .collect();
        out.sort_by(|a, b| match (a.order, b.order) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.record.name.to_ascii_lowercase().cmp(&b.record.name.to_ascii_lowercase()),
        });
        Ok(out)
    }

    fn installed(&self, record: ModRecord, order: Option<u32>) -> InstalledMod {
        let generation = self.current_generation(record.game);
        let prep_dir = record.prepared_dir(&self.mods_dir, generation);
        let prepared_ready = record.prepared_generation == Some(generation) && prep_dir.is_dir();
        let picture_path = record.local_picture.as_ref().and_then(|rel| {
            [prep_dir.join(rel), self.mods_dir.join(&record.id).join(rel)].into_iter().find(|p| p.is_file())
        });
        let missing_requires = record
            .requires
            .iter()
            .filter(|id| validate_mod_id(id).is_err() || !self.mods_dir.join(id).join(MOD_RECORD_FILE).is_file())
            .cloned()
            .collect();
        InstalledMod {
            impact: record.impact(),
            dir: self.mods_dir.join(&record.id),
            record,
            enabled: order.is_some(),
            order,
            prepared_ready,
            picture_path,
            missing_requires,
        }
    }

    /// Turns one installed mod on (it joins the end of the load order, so it wins
    /// its conflicts) or off.
    pub fn set_enabled(&self, mod_id: &str, enabled: bool) -> Result<(), String> {
        validate_mod_id(mod_id)?;
        read_mod_record(&self.mods_dir.join(mod_id))?;
        let mut state = self.load_state()?;
        let profile = state.for_profile_mut(self.profile.as_deref());
        profile.enabled.retain(|id| id != mod_id);
        if enabled {
            profile.enabled.push(mod_id.to_string());
        }
        self.save_state(&state)
    }

    /// Sets the enabled mods and their load order (later wins). An id that is not
    /// installed refuses the whole change; a repeated id counts once.
    pub fn set_order(&self, enabled_ids: &[String]) -> Result<(), String> {
        let installed: BTreeSet<String> = scan_installed_records(&self.mods_dir)?.into_iter().map(|r| r.id).collect();
        let mut seen = BTreeSet::new();
        let mut clean = Vec::with_capacity(enabled_ids.len());
        for id in enabled_ids {
            validate_mod_id(id)?;
            if !installed.contains(id) {
                return Err(format!("Mod '{id}' is not installed."));
            }
            if seen.insert(id.clone()) {
                clean.push(id.clone());
            }
        }
        let mut state = self.load_state()?;
        state.for_profile_mut(self.profile.as_deref()).enabled = clean;
        self.save_state(&state)
    }

    /// Files replaced by more than one enabled mod of `family`, in load order.
    pub fn detect_conflicts(&self, family: GameFamily) -> Result<Vec<ModConflict>, String> {
        let mut by_target: BTreeMap<String, (ModKind, Vec<String>)> = BTreeMap::new();
        for item in self.list_installed()? {
            if !item.enabled || item.record.game != family {
                continue;
            }
            for rep in &item.record.replaces {
                by_target
                    .entry(rep.target.clone())
                    .or_insert_with(|| (rep.kind, Vec::new()))
                    .1
                    .push(item.record.id.clone());
            }
        }
        Ok(by_target
            .into_iter()
            .filter(|(_, (_, ids))| ids.len() > 1)
            .map(|(target, (kind, mod_ids))| ModConflict {
                winner_id: mod_ids.last().cloned().unwrap_or_default(),
                target,
                kind,
                mod_ids,
            })
            .collect())
    }

    /// What an archive (`.zip`, `.7z`) or folder is, without extracting anything.
    pub fn inspect_source(&self, path: &Path) -> Result<ModInspection, String> {
        Ok(inspect_mod_source(path, self.prepared_games())?.0)
    }

    /// The folder name a new install takes: the metadata's id (an update when it
    /// is installed already), else the suggested one, numbered when another mod
    /// already has it.
    fn install_id(&self, explicit: Option<&str>, suggested: &str, archive_sha256: Option<&str>) -> Result<String, String> {
        if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            validate_mod_id(id)?;
            return Ok(id.to_string());
        }
        for n in 1u32..1000 {
            let candidate = if n == 1 { suggested.to_string() } else { format!("{}-{n}", suggested.chars().take(58).collect::<String>()) };
            let dir = self.mods_dir.join(&candidate);
            if !dir.exists() {
                return Ok(candidate);
            }
            let same = read_mod_record(&dir)
                .ok()
                .is_some_and(|r| archive_sha256.is_some() && r.archive_sha256.as_deref() == archive_sha256);
            if same {
                return Ok(candidate);
            }
        }
        Err("Too many mods share this name.".to_string())
    }

    /// Installs a mod from an archive (`.zip`, `.7z`) or folder into
    /// `mods/<id>/source/` with its `bfe-mod.json`.
    ///
    /// The files are extracted into a staging folder and moved into place at the
    /// end; a cancel or any failure removes the staging folder, so nothing is left
    /// half installed, and an earlier install of the same id stays as it was.
    pub fn install_from_path(
        &self,
        path: &Path,
        metadata: Option<ModInstallMetadata>,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let (inspection, _) = inspect_mod_source(path, self.prepared_games())?;
        if inspection.needs_game_prepared {
            return Err(format!("Prepare {} before installing this mod.", inspection.game.title()));
        }
        let meta = metadata.unwrap_or_default();
        let (archive_bytes, archive_sha256) = if path.is_file() {
            let (size, sha) = hash_file(path)?;
            (size as f64, Some(sha))
        } else {
            (inspection.total_bytes, None)
        };
        let mod_id = self.install_id(meta.id.as_deref(), &inspection.suggested_id, archive_sha256.as_deref())?;
        let name = meta
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| inspection.suggested_name.clone(), str::to_string);

        fs::create_dir_all(&self.mods_dir).map_err(|e| format!("Failed creating {}: {e}", self.mods_dir.display()))?;
        let staging = self.mods_dir.join(format!(".staging-{mod_id}-{}", random_hex_suffix()));
        let started = Instant::now();
        let skip: BTreeSet<String> = inspection.left_out.iter().cloned().collect();
        let work = (|| -> Result<ModRecord, String> {
            let label = "Unpacking the mod";
            on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Extracting, label, "")
                .bytes(0.0, inspection.total_bytes, started));
            extract_source_to(path, &staging.join("source"), &skip, cancel, |rel, done, total| {
                on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Extracting, label, rel)
                    .bytes(done, total.min(inspection.total_bytes).max(done), started));
            })?;
            if cancel.is_cancelled() {
                return Err(CANCELLED_MSG.to_string());
            }
            let record = ModRecord {
                schema: MOD_RECORD_SCHEMA,
                id: mod_id.clone(),
                name: name.clone(),
                version: meta.version.clone().unwrap_or_default(),
                authors: meta.authors.clone(),
                game: inspection.game,
                kinds: inspection.kinds.clone(),
                source_url: meta.source_url.clone(),
                page_url: meta.page_url.clone(),
                archive_sha256: archive_sha256.clone(),
                archive_bytes,
                licence: meta.licence.clone(),
                description: meta.description.clone().unwrap_or_default(),
                addon_dirs: inspection.addon_dirs.clone(),
                data_roots: inspection.data_roots.clone(),
                missions: Vec::new(),
                replaces: inspection.replaces.clone(),
                problems: inspection.warnings.clone(),
                requires: meta.requires.clone(),
                prepared_hash: None,
                prepared_generation: None,
                prepared_bytes: 0.0,
                local_picture: None,
                installed_at: Some(iso_timestamp(SystemTime::now())),
            };
            on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Finishing, "Saving the mod's record", MOD_RECORD_FILE)
                .bytes(inspection.total_bytes, inspection.total_bytes, started));
            write_mod_record(&staging, &record)?;
            Ok(record)
        })();
        let record = match work {
            Ok(record) => record,
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                let (phase, label) = if err == CANCELLED_MSG {
                    (ModInstallPhase::Cancelled, "Cancelled")
                } else {
                    (ModInstallPhase::Failed, "Install failed")
                };
                on_progress(&ModInstallProgress::new(&mod_id, phase, label, &err));
                return Err(err);
            }
        };

        // Swap the new install in; an earlier install of the same id goes only once
        // the new one is in place.
        let target = self.mods_dir.join(&mod_id);
        let new_mod = !target.exists();
        let previous = if target.exists() {
            let aside = self.mods_dir.join(format!(".replacing-{mod_id}-{}", random_hex_suffix()));
            fs::rename(&target, &aside).map_err(|e| {
                let _ = fs::remove_dir_all(&staging);
                format!("Failed replacing the installed mod {mod_id}: {e}")
            })?;
            Some(aside)
        } else {
            None
        };
        if let Err(e) = fs::rename(&staging, &target) {
            if let Some(aside) = &previous {
                let _ = fs::rename(aside, &target);
            }
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("Failed installing mod {mod_id}: {e}"));
        }
        if let Some(aside) = previous {
            let _ = fs::remove_dir_all(aside);
        }
        let can_prepare = !record.addon_dirs.is_empty()
            || detect::has_preparable_replacements(&record.replaces, record.game);
        if self.toolchain.is_some() && can_prepare {
            // A failed preparation keeps the install; the record says why and the manager offers it again.
            return match self.prepare_mod(&mod_id, cancel, &mut on_progress) {
                Ok(prepared) => Ok(prepared),
                Err(err) if err == CANCELLED_MSG => {
                    // A cancelled install leaves nothing behind; an update keeps its new files.
                    if new_mod {
                        self.remove_mod(&mod_id)?;
                    }
                    Err(err)
                }
                Err(_) => {
                    let record = read_mod_record(&self.mods_dir.join(&mod_id))?;
                    Ok(self.installed(record, None))
                }
            };
        }
        on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Done, "Installed", &record.name)
            .bytes(inspection.total_bytes, inspection.total_bytes, started));
        let order = self
            .load_state()?
            .for_profile(self.profile.as_deref())
            .enabled
            .iter()
            .position(|id| id == &mod_id)
            .and_then(|i| u32::try_from(i).ok());
        Ok(self.installed(record, order))
    }

    /// Prepares an installed mod (add-on maps, replacement overlays, or both) with the game's
    /// own preparation tools into `mods/<id>/prepared/<generation>/`, beside the library and
    /// never in it. Needs the tools (`toolchain`) and the mod's game's folder (`game_dirs`).
    /// A cancel or failure keeps the work done so far for the next run; the failure's reason
    /// goes into the record.
    pub fn prepare_mod(
        &self,
        mod_id: &str,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        validate_mod_id(mod_id)?;
        let mod_dir = self.mods_dir.join(mod_id);
        let mut record = read_mod_record(&mod_dir)?;
        let family = record.game;
        let has_addons = !record.addon_dirs.is_empty();
        let has_replaces = detect::has_preparable_replacements(&record.replaces, family);
        if !has_addons && !has_replaces {
            if !record.replaces.is_empty() {
                return Err("This mod only replaces menu files that Battlefront Eternal does not use.".to_string());
            }
            return Err("This mod has no add-on maps or replacements to prepare.".to_string());
        }
        let toolchain = self.toolchain.as_ref().ok_or("The preparation tools are not available.")?;
        let paths = crate::prepare::toolchain_paths(toolchain);
        let title = crate::discover::game_profile(family).display_name;
        let game = self.game_dirs.get(&family).ok_or_else(|| format!("{title} is not set up."))?;
        let (game_root, base) = match family {
            GameFamily::Swbf1 => {
                if crate::discover::inspect_install_for(game, family).is_none() {
                    return Err(format!("That folder does not look like a {title} install."));
                }
                (game.clone(), self.content_root.clone())
            }
            GameFamily::Swbf2 => (swbf2_tree::identify_install(game)?.root, swbf2_tree::locate(&self.content_root)?.dir),
        };
        let generation = self.current_generation(family);
        let prepared_root = mod_dir.join("prepared");
        let finished = prepared_root.join(generation.to_string());
        let work = prepared_root.join(format!("{generation}.work"));
        // The tools write the mod's own files where a content root keeps its game's.
        let output = bfe_content::layout::family_dir(&work, family);
        fs::create_dir_all(&output).map_err(|e| format!("Failed creating {}: {e}", output.display()))?;

        let is_win = toolchain.platform == "win32" || toolchain.platform == "windows";
        let addons: Vec<String> = record
            .addon_dirs
            .iter()
            .map(|dir| mod_dir.join("source").join(dir).to_string_lossy().into_owned())
            .collect();
        let replaces_file = if has_replaces {
            let sources = detect::resolve_replacement_sources(&mod_dir.join("source"), &record.addon_dirs)?;
            if sources.is_empty() && !has_addons {
                return Err("This mod's replacement files could not be found in its installed folder.".to_string());
            }
            let file = work.join(".replaces.json");
            prepare::write_replaces_map(&file, &sources)?;
            Some(file)
        } else {
            None
        };
        let base_env = if self.tool_env.is_empty() { std::env::vars().collect() } else { self.tool_env.clone() };
        let mut env = crate::prepare::tool_env(&crate::prepare::ToolEnvOptions {
            family,
            toolchain: paths.toolchain.clone(),
            game: Some(game_root),
            content: None,
            env: base_env,
            platform: toolchain.platform.clone(),
        });
        for key in ["BFE_PREPARE_LOCK", "BFE_SKIP_ADDONS", "BFE_MOD_ADDONS", "BFE_MOD_REPLACES"] {
            env.remove(key);
        }
        env.insert("BFE_CONTENT_DIR".into(), output.to_string_lossy().into_owned());
        env.insert("BFE_BASE_CONTENT".into(), base.to_string_lossy().into_owned());
        if !addons.is_empty() {
            env.insert("BFE_MOD_ADDONS".into(), addons.join(if is_win { ";" } else { ":" }));
        }
        if let Some(file) = &replaces_file {
            env.insert("BFE_MOD_REPLACES".into(), file.to_string_lossy().into_owned());
        }
        let jobs = std::thread::available_parallelism().map_or(1, usize::from);
        let mut cmd = std::process::Command::new(&paths.python);
        cmd.arg("-u").arg(&paths.script).arg("--mod").arg("--jobs").arg(jobs.to_string()).env_clear().envs(&env);

        let mut progress = prepare::RunProgress::default();
        on_progress(&prepare::report(mod_id, &progress, Instant::now()));
        let ran = prepare::run_tools(cmd, cancel, |line| {
            if progress.line(line, Instant::now()) {
                on_progress(&prepare::report(mod_id, &progress, Instant::now()));
            }
        });
        let outcome = ran.and_then(|(status, tail)| {
            let complete = prepare::read_receipt(&output).map(|r| r.0).unwrap_or(false);
            if status.success() && complete {
                Ok(())
            } else {
                Err(progress
                    .error
                    .clone()
                    .or_else(|| progress.failures.first().cloned())
                    .or_else(|| tail.last().cloned())
                    .unwrap_or_else(|| format!("The preparation tools stopped ({status}).")))
            }
        });
        if let Err(err) = outcome {
            let (phase, label) = if err == CANCELLED_MSG {
                (ModInstallPhase::Cancelled, "Cancelled")
            } else {
                record.problems.retain(|p| !p.starts_with("Preparation: "));
                record.problems.push(format!("Preparation: {err}"));
                write_mod_record(&mod_dir, &record)?;
                (ModInstallPhase::Failed, "Preparation failed")
            };
            on_progress(&ModInstallProgress::new(mod_id, phase, label, &err));
            return Err(err);
        }
        if let Some(file) = &replaces_file {
            let _ = fs::remove_file(file);
        }

        // The mod's own files make its record; an add-on map root then links the library's
        // other files in so its missions play directly from it, while a pure replacement mod
        // keeps only its own delta files for ordered overlay composition.
        record.problems.retain(|p| !p.starts_with("Preparation: "));
        let record = prepare::prepared_record(record, &output, generation)?;
        if has_addons {
            let mut linking = ModInstallProgress::new(mod_id, ModInstallPhase::Finishing, "Linking the game's files", "");
            linking.fraction = 1.0;
            on_progress(&linking);
            prepare::fill_from_library(&output, &base, family)?;
            if family == GameFamily::Swbf2 {
                // A 2004 root's menu catalog and sound index are written by its tools.
                prepare::write_root_missions(&output, &record.missions)?;
                prepare::write_root_loading(&output, &record.missions)?;
            }
        }
        // The finished folder replaces any earlier one; other generations and stale overlays go.
        if finished.exists() {
            fs::remove_dir_all(&finished).map_err(|e| format!("Failed replacing {}: {e}", finished.display()))?;
        }
        fs::rename(&work, &finished).map_err(|e| format!("Failed finishing {}: {e}", finished.display()))?;
        for entry in fs::read_dir(&prepared_root).map_err(|e| format!("Failed reading {}: {e}", prepared_root.display()))?.flatten() {
            if entry.path() != finished {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        prune_overlay_cache(&self.mods_dir);
        write_mod_record(&mod_dir, &record)?;
        let mut done = ModInstallProgress::new(mod_id, ModInstallPhase::Done, "Ready to play", &record.name);
        done.fraction = 1.0;
        done.eta_seconds = Some(0.0);
        on_progress(&done);
        let order = self
            .load_state()?
            .for_profile(self.profile.as_deref())
            .enabled
            .iter()
            .position(|id| id == mod_id)
            .and_then(|i| u32::try_from(i).ok());
        Ok(self.installed(record, order))
    }

    /// Removes an installed mod: its folder `mods/<id>/` and its place in
    /// `mods/state.json`, nothing else. With the last mod gone and "Classic only"
    /// off, `mods/state.json` goes too.
    pub fn remove_mod(&self, mod_id: &str) -> Result<(), String> {
        validate_mod_id(mod_id)?;
        let target = self.mods_dir.join(mod_id);
        if target.exists() {
            // Move it aside first so a half-removed folder is never read as a mod.
            let aside = self.mods_dir.join(format!(".removing-{mod_id}-{}", random_hex_suffix()));
            fs::rename(&target, &aside).map_err(|e| format!("Failed removing mod '{mod_id}': {e}"))?;
            fs::remove_dir_all(&aside).map_err(|e| format!("Failed removing mod '{mod_id}': {e}"))?;
        }
        let state_path = self.mods_dir.join(MOD_STATE_FILE);
        if state_path.exists() {
            let mut state = self.load_state()?;
            state.default.enabled.retain(|id| id != mod_id);
            for profile in state.profiles.values_mut() {
                profile.enabled.retain(|id| id != mod_id);
            }
            // With the last mod gone the state file goes too (save_state writes nothing then).
            self.save_state(&state)?;
        }
        prune_overlay_cache(&self.mods_dir);
        Ok(())
    }

    /// The content roots of the enabled, prepared mods of `family`, in load order; none
    /// while "Classic only" is on.
    pub fn active_overlays(&self, family: GameFamily) -> Result<Vec<PathBuf>, String> {
        Ok(enabled_prepared(&self.mods_dir, family, self.profile.as_deref())
            .iter()
            .filter_map(|record| record.active_prepared_dir(&self.mods_dir))
            .collect())
    }

    /// The content root a battle on `map` of `family` is played from: the enabled mod's
    /// that offers the map, else the library's (`content_root`).
    pub fn battle_root(&self, family: GameFamily, map: &str) -> PathBuf {
        battle_content_root(&self.mods_dir, &self.content_root, family, map, self.profile.as_deref())
    }

    /// What a session on a server that plays `server_mods` (its `/info` or directory entry)
    /// plays with: the server's mods the player lacks or holds in another version (with the
    /// catalogue's entry and whether it pins the server's archive), the player's enabled mods
    /// turned off for the session, and the prepared roots it plays from (docs/mods-internals.md "Online").
    pub fn effective_session_mods(
        &self,
        family: GameFamily,
        server_mods: &[ServerModInfo],
        allow_client_mods: bool,
    ) -> Result<SessionModPlan, String> {
        let records = scan_installed_records(&self.mods_dir)?;
        let state = self.load_state()?;
        let active = state.for_profile(self.profile.as_deref());
        let enabled: &[String] = if active.classic_only { &[] } else { &active.enabled };
        Ok(session::plan(&self.mods_dir, &records, enabled, &self.load_cached_catalogue(), family, server_mods, allow_client_mods))
    }

    fn allow_loopback(&self) -> bool {
        #[cfg(test)]
        {
            self.allow_loopback_http
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Fetches the remote catalogue (https only, 4 MB at most) and caches it; offline or on
    /// an error, the cached copy or the one built into the client, with a warning.
    pub fn fetch_catalogue(&self, url: Option<&str>) -> Result<CatalogueFetchResult, String> {
        catalogue::fetch_catalogue_with(&self.mods_dir, url.unwrap_or(DEFAULT_CATALOGUE_URL), self.allow_loopback())
    }

    /// The cached catalogue, else the one built into the client.
    pub fn load_cached_catalogue(&self) -> Catalogue {
        catalogue::load_cached_catalogue(&self.mods_dir)
    }

    /// A catalogue read from a local file (4 MB at most), checked as a fetched one is; the
    /// cache is not touched. For a catalogue a tester or an operator names by path.
    pub fn read_catalogue_file(&self, path: &Path) -> Result<Catalogue, String> {
        let bytes = bfe_content::files::read_file(path, catalogue::MAX_CATALOGUE_BYTES)
            .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
        catalogue::parse_and_sanitize_catalogue(&bytes)
    }

    /// Fetches and caches a card picture (https only, 8 MB at most), as PNG or JPEG.
    pub fn fetch_picture(&self, url: &str, cancel: &CancelToken) -> Result<PathBuf, String> {
        catalogue::fetch_picture_with(&self.mods_dir, url, cancel, self.allow_loopback())
    }

    /// Downloads a one-click catalogue entry to `dest`, trying each listed https address until
    /// one gives the file whose SHA-256 the entry pins.
    pub fn download_catalogue_entry(
        &self,
        entry: &CatalogueEntry,
        dest: &Path,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<PathBuf, String> {
        if !entry.is_one_click_with(self.allow_loopback()) {
            return Err(format!("'{}' has no one-click download: get it from its page.", entry.name));
        }
        let sha = entry.sha256.as_deref().ok_or("The catalogue entry has no SHA-256.")?;
        let cap = if entry.size_bytes > 0.0 {
            (entry.size_bytes * 1.05).max(entry.size_bytes + 65536.0)
        } else {
            catalogue::MAX_DOWNLOAD_BYTES
        };
        let mut last = "No download address is listed.".to_string();
        for url in &entry.download_urls {
            if cancel.is_cancelled() {
                return Err(CANCELLED_MSG.to_string());
            }
            match catalogue::download_file_verified(
                url,
                dest,
                Some(&entry.id),
                Some(sha),
                (entry.size_bytes > 0.0).then_some(entry.size_bytes),
                cap,
                self.allow_loopback(),
                cancel,
                &mut on_progress,
            ) {
                Ok((path, _, _)) => return Ok(path),
                Err(err) if err == CANCELLED_MSG => return Err(err),
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    /// Downloads a one-click catalogue entry (its SHA-256 verified) and installs it under the
    /// catalogue's id, name, authors, links, licence and `requires`; installing it again updates it.
    pub fn install_from_catalogue(
        &self,
        entry: &CatalogueEntry,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        validate_mod_id(&entry.id)?;
        let metadata = catalogue_metadata(entry);
        let first = entry.download_urls.first().cloned().unwrap_or_default();
        self.install_downloaded(&first, Some(metadata), cancel, &mut on_progress, |dest, progress| {
            self.download_catalogue_entry(entry, dest, cancel, progress)
        })
    }

    /// The files in `dir` (the player's Downloads folder) that are catalogue mods' page
    /// downloads, from the cached catalogue ([`catalogue::match_downloads`]). The manager calls
    /// it when the folder changes; nothing is read but names and sizes.
    pub fn match_downloads(&self, dir: &Path) -> Vec<catalogue::DownloadMatch> {
        catalogue::match_downloads(dir, &self.load_cached_catalogue())
    }

    /// Installs a file the player downloaded from a catalogue mod's page as that mod (its
    /// name, authors, page and `requires` from the entry). When the entry pins a SHA-256 the
    /// file must have it; the file itself is left where it is.
    pub fn install_catalogue_file(
        &self,
        entry: &CatalogueEntry,
        path: &Path,
        cancel: &CancelToken,
        on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        validate_mod_id(&entry.id)?;
        if let Some(pinned) = entry.sha256.as_deref() {
            let (_, sha) = hash_file(path)?;
            if !sha.eq_ignore_ascii_case(pinned) {
                return Err(format!(
                    "This file is not the one the catalogue lists for {}. Download it again from the mod's page.",
                    entry.name
                ));
            }
        }
        self.install_from_path(path, Some(catalogue_metadata(entry)), cancel, on_progress)
    }

    /// Downloads an archive from an https address the player gives (its SHA-256 checked when
    /// known, `max_bytes` at most) and installs it.
    pub fn install_from_url(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
        max_bytes: Option<f64>,
        metadata: Option<ModInstallMetadata>,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        let clean = catalogue::validate_url(url, self.allow_loopback())?;
        let mut meta = metadata.unwrap_or_default();
        meta.source_url.get_or_insert_with(|| clean.clone());
        let id = meta.id.clone();
        self.install_downloaded(&clean, Some(meta), cancel, &mut on_progress, |dest, progress| {
            let cap = max_bytes.unwrap_or(catalogue::MAX_DOWNLOAD_BYTES);
            catalogue::download_file_verified(
                &clean, dest, id.as_deref(), expected_sha256, max_bytes, cap, self.allow_loopback(), cancel, progress,
            )
            .map(|(path, _, _)| path)
        })
    }

    /// Downloads into a folder of its own under `mods/` and installs from there; the download
    /// goes whatever the outcome.
    fn install_downloaded(
        &self,
        url: &str,
        metadata: Option<ModInstallMetadata>,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
        download: impl FnOnce(&Path, &mut dyn FnMut(&ModInstallProgress)) -> Result<PathBuf, String>,
    ) -> Result<InstalledMod, String> {
        fs::create_dir_all(&self.mods_dir).map_err(|e| format!("Failed creating {}: {e}", self.mods_dir.display()))?;
        let folder = self.mods_dir.join(format!(".download-{}", random_hex_suffix()));
        fs::create_dir_all(&folder).map_err(|e| format!("Failed creating {}: {e}", folder.display()))?;
        let result = download(&folder.join(archive_file_name(url)), on_progress)
            .and_then(|archive| self.install_from_path(&archive, metadata, cancel, &mut *on_progress));
        let _ = fs::remove_dir_all(&folder);
        result
    }

    /// Writes `mods/state.json`, but only while a mod is installed: with none, nothing is
    /// written whatever the caller asked (a profile at its defaults stays byte for byte as it
    /// was), and a state file left over is removed.
    fn save_state(&self, state: &ModState) -> Result<(), String> {
        if scan_installed_records(&self.mods_dir)?.is_empty() {
            let path = self.mods_dir.join(MOD_STATE_FILE);
            if path.exists() {
                fs::remove_file(&path).map_err(|e| format!("Failed removing {}: {e}", path.display()))?;
            }
            return Ok(());
        }
        fs::create_dir_all(&self.mods_dir).map_err(|e| format!("Failed creating {}: {e}", self.mods_dir.display()))?;
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| format!("Failed writing the mod state: {e}"))?;
        write_atomic(&self.mods_dir, MOD_STATE_FILE, &bytes)
    }
}

/// What an install from a catalogue entry records: the entry's id, credit, addresses, licence,
/// description and `requires`.
fn catalogue_metadata(entry: &CatalogueEntry) -> ModInstallMetadata {
    ModInstallMetadata {
        id: Some(entry.id.clone()),
        name: Some(entry.name.clone()),
        version: Some(entry.version.clone()),
        authors: entry.authors.clone(),
        source_url: entry.download_urls.first().cloned(),
        page_url: entry.page_url.clone(),
        licence: entry.licence.clone(),
        description: Some(entry.description.clone()),
        requires: entry.requires.clone(),
    }
}

/// The name a downloaded archive is saved under, from its address's extension.
fn archive_file_name(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    if path.ends_with(".7z") {
        "download.7z"
    } else if path.ends_with(".rar") {
        "download.rar"
    } else {
        "download.zip"
    }
}

/// Writes `name` in `dir` through a temporary file renamed over it.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = dir.join(format!(".{name}.{}.tmp", random_hex_suffix()));
    fs::write(&tmp, bytes).map_err(|e| format!("Failed writing {name}: {e}"))?;
    fs::rename(&tmp, dir.join(name)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed saving {name}: {e}")
    })
}

/// Writes `bfe-mod.json` in `mod_dir`.
pub fn write_mod_record(mod_dir: &Path, record: &ModRecord) -> Result<(), String> {
    validate_mod_id(&record.id)?;
    fs::create_dir_all(mod_dir).map_err(|e| format!("Failed creating {}: {e}", mod_dir.display()))?;
    let bytes = serde_json::to_vec_pretty(record).map_err(|e| format!("Failed writing {MOD_RECORD_FILE}: {e}"))?;
    write_atomic(mod_dir, MOD_RECORD_FILE, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::ZipStoreWriter;

    /// An archive's entries as (path, bytes).
    type Entries<'a> = &'a [(&'a str, &'a [u8])];

    /// A compiled-script stand-in: a chunk header of the 2005 game's Lua and nothing usable.
    const LUA50: &[u8] = b"ucfb\x10\x00\x00\x00\x1bLua\x50\x01\x04\x04invented";
    /// The same for the 2004 game's Lua.
    const LUA40: &[u8] = b"ucfb\x10\x00\x00\x00\x1bLua\x40\x01\x04\x04invented";

    fn temp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-mods-{label}-{}-{}", std::process::id(), random_hex_suffix()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn context(root: &Path, prepared: [bool; 2]) -> ModContext {
        let content = root.join("content");
        fs::create_dir_all(&content).unwrap();
        ModContext { prepared: Some(prepared), ..ModContext::new(&root.join("user"), &content) }
    }

    fn zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = ZipStoreWriter::create(path).unwrap();
        for (name, data) in entries {
            writer.add_bytes(name, data, 0o100644).unwrap();
        }
        writer.finish().unwrap();
    }

    fn seven_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = sevenz_rust2::ArchiveWriter::create(path).unwrap();
        for (name, data) in entries {
            writer.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(*data)).unwrap();
        }
        writer.finish().unwrap();
    }

    /// A ZIP archive of one LZMA-compressed entry (method 14, with an end marker),
    /// as 7-Zip writes one.
    fn zip_lzma(path: &Path, name: &str, data: &[u8]) {
        use std::io::Write as _;
        let options = lzma_rust2::LzmaOptions::with_preset(6);
        let mut encoder = lzma_rust2::LzmaWriter::new_no_header(Vec::new(), &options, true).unwrap();
        encoder.write_all(data).unwrap();
        let props = encoder.props();
        let mut payload = vec![9, 20, 5, 0, props];
        payload.extend_from_slice(&options.dict_size.to_le_bytes());
        payload.extend_from_slice(&encoder.finish().unwrap());
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(data);
        let crc = hasher.finalize().to_le_bytes();
        let (packed, plain) = (u32::try_from(payload.len()).unwrap(), u32::try_from(data.len()).unwrap());
        let name_len = u16::try_from(name.len()).unwrap().to_le_bytes();
        let common = |out: &mut Vec<u8>| {
            out.extend_from_slice(&63u16.to_le_bytes());
            out.extend_from_slice(&2u16.to_le_bytes());
            out.extend_from_slice(&14u16.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc);
            out.extend_from_slice(&packed.to_le_bytes());
            out.extend_from_slice(&plain.to_le_bytes());
            out.extend_from_slice(&name_len);
        };
        let mut out = 0x0403_4b50u32.to_le_bytes().to_vec();
        common(&mut out);
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&payload);
        let central = u32::try_from(out.len()).unwrap();
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&63u16.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(name.as_bytes());
        let size = u32::try_from(out.len()).unwrap() - central;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&central.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        fs::write(path, out).unwrap();
    }

    fn install(ctx: &ModContext, path: &Path, id: Option<&str>) -> InstalledMod {
        let meta = id.map(|id| ModInstallMetadata { id: Some(id.to_string()), name: Some(id.to_string()), ..Default::default() });
        ctx.install_from_path(path, meta, &CancelToken::new(), |_| {}).unwrap()
    }

    #[test]
    fn a_2005_addon_installs_from_zip_and_7z_and_removal_takes_only_its_folder() {
        let root = temp("addon");
        let ctx = context(&root, [false, true]);
        assert!(ctx.list_installed().unwrap().is_empty());
        let archive = root.join("glass-canyon.zip");
        zip(&archive, &[
            ("Read me.txt", b"invented notes"),
            ("pack/GLC/addme.script", LUA50),
            ("pack/GLC/data/_LVL_PC/mission.lvl", LUA50),
            ("pack/GLC/data/_LVL_PC/GLC/glc.lvl", b"ucfb world"),
            ("pack/GLC/data/_LVL_PC/GLC/glc.lvl.req", b"ucft"),
            ("pack/GLC/data/_LVL_PC/SIDE/qqq.lvl", b"ucfb side"),
            ("pack/tools/launcher.exe", b"MZ"),
        ]);
        let seen = ctx.inspect_source(&archive).unwrap();
        assert_eq!((seen.format, seen.game), (SourceFormat::Zip, GameFamily::Swbf2));
        assert_eq!(seen.kinds, vec![ModKind::Map]);
        assert_eq!(seen.impact, ModImpact::SimulationAffecting);
        assert_eq!(seen.addon_dirs, vec!["pack/GLC"]);
        assert!(seen.replaces.is_empty(), "an add-on's own sides replace nothing: {:?}", seen.replaces);
        assert_eq!(seen.left_out, vec!["pack/tools/launcher.exe"]);
        assert_eq!(seen.file_count, 6);

        let mut phases = Vec::new();
        let meta = ModInstallMetadata { authors: vec!["Invented Author".into()], version: Some("2".into()), ..Default::default() };
        let installed = ctx.install_from_path(&archive, Some(meta), &CancelToken::new(), |p| phases.push(p.phase)).unwrap();
        assert_eq!(installed.record.id, "glass-canyon");
        assert_eq!(installed.record.authors, vec!["Invented Author"]);
        assert!(installed.record.archive_sha256.as_deref().is_some_and(|s| s.len() == 64));
        assert!(installed.dir.join("source/pack/GLC/addme.script").is_file());
        assert!(installed.dir.join("source/Read me.txt").is_file());
        assert!(!installed.dir.join("source/pack/tools/launcher.exe").exists(), "programs are never installed");
        assert!(!installed.enabled && !installed.prepared_ready);
        assert_eq!(phases.first(), Some(&ModInstallPhase::Extracting));
        assert_eq!(phases.last(), Some(&ModInstallPhase::Done));
        assert!(!ctx.mods_dir.join(MOD_STATE_FILE).exists(), "installing writes no state");

        let packed = root.join("frost-hold.7z");
        seven_zip(&packed, &[("FRH/addme.script", LUA50), ("FRH/data/_lvl_pc/frh/frh.lvl", b"ucfb world")]);
        let seen = ctx.inspect_source(&packed).unwrap();
        assert_eq!((seen.format, seen.game, seen.addon_dirs.clone()), (SourceFormat::SevenZip, GameFamily::Swbf2, vec!["FRH".to_string()]));
        let second = install(&ctx, &packed, None);
        assert!(second.dir.join("source/FRH/data/_lvl_pc/frh/frh.lvl").is_file());

        // Installing the same archive again reuses its folder; another archive with
        // the same name gets a numbered one.
        assert_eq!(install(&ctx, &archive, None).record.id, "glass-canyon");
        let other = root.join("other").join("glass-canyon.zip");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        zip(&other, &[("GLD/addme.script", LUA50), ("GLD/data/_lvl_pc/gld/gld.lvl", b"ucfb other")]);
        assert_eq!(install(&ctx, &other, None).record.id, "glass-canyon-2");

        ctx.set_enabled("frost-hold", true).unwrap();
        ctx.remove_mod("glass-canyon").unwrap();
        assert!(!ctx.mods_dir.join("glass-canyon").exists());
        assert!(ctx.mods_dir.join("frost-hold").is_dir() && ctx.mods_dir.join("glass-canyon-2").is_dir());
        assert!(ctx.content_root.is_dir());
        ctx.remove_mod("frost-hold").unwrap();
        assert!(ctx.load_state().unwrap().default.enabled.is_empty());
        ctx.remove_mod("glass-canyon-2").unwrap();
        assert!(!ctx.mods_dir.join(MOD_STATE_FILE).exists(), "the last removal takes the state file too");
        let left: Vec<_> = fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.is_empty(), "nothing left behind: {left:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_2004_addon_is_told_apart_and_waits_for_its_game() {
        let root = temp("swbf1");
        let ctx = context(&root, [false, true]);
        let folder = root.join("dune-sea");
        fs::create_dir_all(folder.join("DUN/Data/_LVL_PC/DUN")).unwrap();
        fs::write(folder.join("DUN/addme.script"), LUA40).unwrap();
        fs::write(folder.join("DUN/Data/_LVL_PC/mission.lvl"), LUA40).unwrap();
        fs::write(folder.join("DUN/Data/_LVL_PC/DUN/dun1.lvl"), b"ucfb").unwrap();
        let seen = ctx.inspect_source(&folder).unwrap();
        assert_eq!((seen.format, seen.game), (SourceFormat::Directory, GameFamily::Swbf1));
        assert!(seen.needs_game_prepared);
        let err = ctx.install_from_path(&folder, None, &CancelToken::new(), |_| {}).unwrap_err();
        assert!(err.contains("Prepare Battlefront (2004)"), "{err}");
        assert!(!ctx.mods_dir.exists(), "a refused install writes nothing");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refused_sources_say_why_in_plain_words() {
        let root = temp("refusals");
        let ctx = context(&root, [true, true]);
        let rar = root.join("pack.rar");
        fs::write(&rar, b"Rar!\x1A\x07\x01\x00payload").unwrap();
        assert!(ctx.inspect_source(&rar).unwrap_err().starts_with("This RAR archive cannot be read"));
        let exe = root.join("setup.exe");
        fs::write(&exe, b"MZ").unwrap();
        assert!(ctx.inspect_source(&exe).unwrap_err().contains("installer program"));

        let cases: [(&str, Entries, &str); 5] = [
            ("library.zip", &[("d3d9.dll", b"MZ"), ("data/_lvl_pc/side/aaa.lvl", b"ucfb")], "never loads libraries"),
            ("program.zip", &[("GameData/BattlefrontII.exe", b"MZ"), ("GameData/data/_lvl_pc/side/aaa.lvl", b"ucfb")], "game's own program"),
            ("notes.zip", &[("readme.txt", b"hello"), ("inner/real-mod.rar", b"Rar!")], "unpack that first"),
            ("escape.zip", &[("../outside.lvl", b"ucfb")], "Unsafe archive path"),
            ("twins.zip", &[("side/Aaa.lvl", b"a"), ("side/aaa.lvl", b"b")], "duplicate"),
        ];
        for (name, entries, expected) in cases {
            let path = root.join(name);
            zip(&path, entries);
            let err = ctx.inspect_source(&path).unwrap_err();
            assert!(err.contains(expected), "{name}: {err}");
        }
        assert!(!ctx.mods_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn replacements_order_conflicts_and_classic_only() {
        let root = temp("replacements");
        let ctx = context(&root, [true, true]);
        let packs: [(&str, Entries); 4] = [
            ("pack-a", &[("GameData/data/_lvl_pc/side/aaa.lvl", b"a"), ("GameData/data/_lvl_pc/ingame.lvl", b"a")]),
            ("pack-b", &[("Mod B/side/aaa.lvl", b"b")]),
            ("pack-c", &[("sound/zzz.lvl", b"c")]),
            ("pack-d", &[("menus/shell.lvl", b"d")]),
        ];
        for (id, entries) in packs {
            let path = root.join(format!("{id}.zip"));
            zip(&path, entries);
            install(&ctx, &path, Some(id));
        }
        let listed = ctx.list_installed().unwrap();
        let by_id = |id: &str| listed.iter().find(|m| m.record.id == id).unwrap().clone();
        assert_eq!(by_id("pack-a").record.game, GameFamily::Swbf2, "ingame.lvl is the 2005 game's");
        assert_eq!(by_id("pack-a").record.kinds, vec![ModKind::Side, ModKind::Other]);
        assert_eq!(by_id("pack-b").record.replaces[0].target, "side/aaa.lvl");
        assert_eq!(by_id("pack-c").impact, ModImpact::CosmeticOnly);
        assert!(by_id("pack-d").record.problems.iter().any(|p| p.contains("shell.lvl")));
        assert!(by_id("pack-b").record.problems.iter().any(|p| p.contains("treated as a Battlefront II")));

        assert!(ctx.set_order(&["pack-a".into(), "missing".into()]).is_err());
        assert!(!ctx.mods_dir.join(MOD_STATE_FILE).exists(), "a refused change writes nothing");
        ctx.set_order(&["pack-a".into(), "pack-b".into(), "pack-c".into(), "pack-a".into()]).unwrap();
        let conflicts = ctx.detect_conflicts(GameFamily::Swbf2).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!((conflicts[0].target.as_str(), conflicts[0].winner_id.as_str()), ("side/aaa.lvl", "pack-b"));
        assert_eq!(conflicts[0].mod_ids, vec!["pack-a", "pack-b"]);
        assert!(ctx.detect_conflicts(GameFamily::Swbf1).unwrap().is_empty());
        let orders: Vec<_> = ctx.list_installed().unwrap().iter().map(|m| (m.record.id.clone(), m.order)).collect();
        assert_eq!(orders[..3], [("pack-a".to_string(), Some(0)), ("pack-b".to_string(), Some(1)), ("pack-c".to_string(), Some(2))]);

        ctx.set_enabled("pack-a", true).unwrap();
        assert_eq!(ctx.detect_conflicts(GameFamily::Swbf2).unwrap()[0].winner_id, "pack-a", "turning a mod on puts it last");
        assert!(!ctx.classic_only());
        ctx.set_classic_only(true).unwrap();
        assert!(ctx.classic_only());
        let profile = ModContext { profile: Some("second".into()), ..ctx.clone() };
        profile.set_classic_only(false).unwrap();
        assert!(!profile.classic_only() && ctx.classic_only(), "profiles keep their own switch");
        for id in ["pack-a", "pack-b", "pack-c", "pack-d"] {
            ctx.remove_mod(id).unwrap();
        }
        assert!(!ctx.mods_dir.join(MOD_STATE_FILE).exists(), "the last mod gone, the state goes too, Classic only or not");
        let _ = fs::remove_dir_all(&root);
    }

    // A mod's file the player downloaded from its page is known in Downloads by one of the
    // catalogue's names (or, with none listed, by its size) and installs as that mod.
    #[test]
    fn a_page_download_is_known_by_its_name_or_size_and_installs_as_its_mod() {
        let root = temp("downloads");
        let ctx = context(&root, [true, true]);
        let downloads = root.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let named = downloads.join("Glade_v2.ZIP");
        zip(&named, &[("GLD/addme.script", LUA50), ("GLD/data/_lvl_pc/gld/gld.lvl", b"ucfb")]);
        let size = fs::metadata(&named).unwrap().len() as f64;
        fs::write(downloads.join("other.7z"), vec![0u8; 5000]).unwrap();
        fs::write(downloads.join("glade_v2.zip.crdownload"), b"partial").unwrap();
        fs::write(downloads.join("notes.txt"), vec![0u8; 5000]).unwrap();
        let catalog = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-glade", "game": "swbf2", "name": "Glade", "file_names": ["glade_v2.zip", "bad/name.zip"],
             "listed_size_bytes": size, "support": "NOW", "support_note": "  ", "featured": false, "name_quoted": true,
             "requires": ["swbf2-base"], "download_urls": []},
            {"id": "swbf2-by-size", "game": "swbf2", "name": "By Size", "listed_size_bytes": 5050, "support": "maybe",
             "support_note": "the RAR reader", "download_urls": []}]});
        let parsed = catalogue::parse_and_sanitize_catalogue(catalog.to_string().as_bytes()).unwrap();
        let file = root.join("catalog.json");
        fs::write(&file, catalog.to_string()).unwrap();
        assert_eq!(ctx.read_catalogue_file(&file).unwrap(), parsed, "a catalogue named by path reads as a fetched one");
        assert!(!ctx.mods_dir.join("cache").exists(), "and leaves the cache alone");
        let (glade, by_size) = (&parsed.mods[0], &parsed.mods[1]);
        assert_eq!((glade.support.as_deref(), glade.support_note.as_deref(), glade.is_featured(), glade.name_quoted),
                   (Some("now"), None, false, true));
        assert_eq!(glade.file_names, vec!["glade_v2.zip".to_string()], "a name with a folder in it is dropped");
        assert_eq!((by_size.support.as_deref(), by_size.support_note.as_deref(), by_size.is_featured()), (None, Some("the RAR reader"), true));
        let found = catalogue::match_downloads(&downloads, &parsed);
        let seen: Vec<(&str, bool)> = found.iter().map(|m| (m.entry_id.as_str(), m.by_name)).collect();
        assert_eq!(seen, [("swbf2-glade", true), ("swbf2-by-size", false)], "partial downloads and other files are passed over");

        let installed = ctx.install_catalogue_file(glade, &named, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!((installed.record.id.as_str(), installed.record.name.as_str()), ("swbf2-glade", "Glade"));
        assert_eq!(installed.record.requires, vec!["swbf2-base".to_string()]);
        assert!(named.is_file(), "the player's file stays where it is");
        let mut pinned = glade.clone();
        pinned.sha256 = Some("0".repeat(64));
        let refused = ctx.install_catalogue_file(&pinned, &named, &CancelToken::new(), |_| {}).unwrap_err();
        assert!(refused.contains("not the one the catalogue lists"), "{refused}");
        let _ = fs::remove_dir_all(&root);
    }

    // With no mod installed nothing is written, whatever the caller asks (the default
    // profile stays byte for byte as it was).
    #[test]
    fn no_mod_installed_writes_nothing_whatever_is_asked() {
        let root = temp("no-mods");
        let ctx = context(&root, [true, true]);
        ctx.set_classic_only(true).unwrap();
        ctx.set_classic_only(false).unwrap();
        ctx.set_order(&[]).unwrap();
        assert!(ctx.set_enabled("absent", true).is_err());
        let profile = ModContext { profile: Some("second".into()), ..ctx.clone() };
        profile.set_classic_only(true).unwrap();
        assert!(!ctx.mods_dir.join(MOD_STATE_FILE).exists() && !ctx.mods_dir.exists(), "nothing written");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rar_archive_is_recognised_and_a_later_part_names_the_first() {
        let root = temp("rar");
        let ctx = context(&root, [true, true]);
        let sets = root.join("sets");
        fs::create_dir_all(&sets).unwrap();
        for name in ["glade.part01.rar", "glade.part02.rar", "old.rar", "old.r00", "lone.part3.rar"] {
            fs::write(sets.join(name), b"Rar!\x1a\x07\x01\x00").unwrap();
        }
        assert_eq!(archive_io::detect_source_format(&sets.join("old.r00")).unwrap(), SourceFormat::Rar);
        assert_eq!(rar::first_volume(&sets.join("glade.part02.rar")).unwrap(), sets.join("glade.part01.rar"));
        assert_eq!(rar::first_volume(&sets.join("old.r00")).unwrap(), sets.join("old.rar"));
        assert_eq!(rar::first_volume(&sets.join("old.rar")).unwrap(), sets.join("old.rar"));
        let missing = ctx.inspect_source(&sets.join("lone.part3.rar")).unwrap_err();
        assert!(missing.contains("lone.part1.rar") && missing.contains("one folder"), "{missing}");
        let refused = ctx.inspect_source(&sets.join("glade.part02.rar")).unwrap_err();
        assert!(refused.contains("empty"), "the first part (a bare signature) is read: {refused}");
        assert!(!ctx.mods_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// A RAR 5 archive of stored (uncompressed) files, written as the format describes it.
    fn rar5_stored(path: &Path, entries: &[(&str, &[u8])], encrypted_flag: bool) {
        fn vint(mut n: usize, out: &mut Vec<u8>) {
            loop {
                let byte = (n & 0x7f) as u8;
                n >>= 7;
                if n == 0 {
                    out.push(byte);
                    return;
                }
                out.push(byte | 0x80);
            }
        }
        fn header(fields: &[u8], out: &mut Vec<u8>) {
            let mut sized = Vec::new();
            vint(fields.len(), &mut sized);
            sized.extend_from_slice(fields);
            let mut crc = crc32fast::Hasher::new();
            crc.update(&sized);
            out.extend_from_slice(&crc.finalize().to_le_bytes());
            out.extend_from_slice(&sized);
        }
        let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
        header(&[1, 0, 0], &mut out); // main archive header: type 1, no flags, archive flags 0
        for (name, data) in entries {
            let mut crc = crc32fast::Hasher::new();
            crc.update(data);
            let mut fields = vec![2, 0x02]; // file header, a data area follows
            vint(data.len(), &mut fields); // data size
            fields.push(0x04); // file flags: CRC32 present
            vint(data.len(), &mut fields); // unpacked size
            fields.push(0x20); // attributes: archive
            fields.extend_from_slice(&crc.finalize().to_le_bytes());
            fields.push(0); // compression: version 0, store
            fields.push(0); // host OS: Windows
            vint(name.len(), &mut fields);
            fields.extend_from_slice(name.as_bytes());
            if encrypted_flag {
                // An encryption record in the extra area: type 1, version 0, flags 0, KDF 15, salt, IV.
                let record: Vec<u8> = [&[1u8, 0, 0, 15][..], &[7; 16], &[9; 16]].concat();
                let mut extra = Vec::new();
                vint(record.len(), &mut extra);
                extra.extend_from_slice(&record);
                fields[1] |= 0x01;
                let mut sized = vec![2, fields[1]];
                vint(extra.len(), &mut sized);
                sized.extend_from_slice(&fields[2..]);
                sized.extend_from_slice(&extra);
                fields = sized;
            }
            header(&fields, &mut out);
            out.extend_from_slice(data);
        }
        header(&[5, 0, 0], &mut out); // end of archive
        fs::write(path, out).unwrap();
    }

    #[test]
    fn a_rar_archive_installs_like_a_zip_and_a_locked_one_says_so() {
        let root = temp("rar-install");
        let ctx = context(&root, [true, true]);
        let archive = root.join("glade.rar");
        rar5_stored(&archive, &[("GLD/addme.script", LUA50), ("GLD/data/_lvl_pc/gld/gld.lvl", b"ucfb world")], false);
        let seen = ctx.inspect_source(&archive).unwrap();
        assert_eq!((seen.format, seen.addon_dirs.clone()), (SourceFormat::Rar, vec!["GLD".to_string()]));
        let installed = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(fs::read(installed.dir.join("source/GLD/data/_lvl_pc/gld/gld.lvl")).unwrap(), b"ucfb world");
        let locked = root.join("locked.rar");
        rar5_stored(&locked, &[("GLD/addme.script", LUA50)], true);
        assert_eq!(ctx.inspect_source(&locked).unwrap_err(), rar::RAR_ENCRYPTED_MSG);
        let escape = root.join("escape.rar");
        rar5_stored(&escape, &[("../outside.lvl", b"ucfb")], false);
        assert!(ctx.inspect_source(&escape).unwrap_err().contains("Unsafe archive path"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_lzma_compressed_zip_installs() {
        let root = temp("lzma");
        let ctx = context(&root, [true, true]);
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8 ^ (i / 997) as u8).collect();
        let path = root.join("dense-pack.zip");
        zip_lzma(&path, "GameData/data/_lvl_pc/side/aaa.lvl", &body);
        assert_eq!(ctx.inspect_source(&path).unwrap().replaces[0].target, "side/aaa.lvl");
        let installed = install(&ctx, &path, None);
        assert_eq!(fs::read(installed.dir.join("source/GameData/data/_lvl_pc/side/aaa.lvl")).unwrap(), body);
        let _ = fs::remove_dir_all(&root);
    }

    /// Stands in for the preparation tools: writes an invented map and the record of one
    /// mission into the folder it is given; an add-on folder named FAIL... fails, SLOW... waits.
    #[cfg(unix)]
    const STAND_IN_TOOLS: &[u8] = br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
case "$BFE_MOD_ADDONS" in *FAIL*) echo '@@{"event":"error","message":"invented failure"}'; exit 1;; esac
echo '@@{"event":"plan","steps":[{"key":"map:qq1","weight":8},{"key":"side:zz","weight":2}]}'
echo '@@{"event":"step","key":"map:qq1","status":"start","label":"qq1"}'
case "$BFE_MOD_ADDONS" in *SLOW*) sleep 30;; esac
mkdir -p "$out/maps/qq1"; printf '{}' > "$out/maps/qq1/map.json"
case "$BFE_FAMILY" in
  swbf1) id=swbf1/qq1:cw:conquest; mode=conquest; mkdir -p "$out/common/shell"; printf 'mod catalog' > "$out/common/shell/shell.json";;
  *) id=swbf2/qq1:cw:con; mode=con;;
esac
printf '{"complete": true, "problems": [], "missions": [{"id": "%s", "map": "qq1", "era": "cw", "mode": "%s", "script": "qq1c_con", "online": true, "mapName": "Quarry", "plays": true}]}' "$id" "$mode" > "$out/.prepare-mod.json"
echo '@@{"event":"step","key":"side:zz","status":"done","cached":true,"weight":2}'
echo '@@{"event":"step","key":"map:qq1","status":"done","weight":8}'
echo '@@{"event":"finished"}'
"#;

    #[cfg(unix)]
    #[test]
    fn an_addon_is_prepared_beside_the_library_kept_on_failure_and_stopped_on_cancel() {
        let _starting = crate::test_programs::STARTING.lock().unwrap_or_else(|e| e.into_inner());
        let root = temp("prepare");
        let res = root.join("res");
        fs::create_dir_all(res.join("toolchain/python/bin")).unwrap();
        fs::create_dir_all(res.join("tools")).unwrap();
        crate::test_programs::write(&res.join("toolchain/python/bin/python3"), STAND_IN_TOOLS);
        fs::write(res.join("tools/prepare.py"), b"").unwrap();
        fs::write(res.join("tools/content-version.json"), crate::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();
        let game = root.join("game");
        let lvl = game.join("GameData/data/_lvl_pc");
        fs::create_dir_all(lvl.join("side")).unwrap();
        fs::write(game.join("GameData/BattlefrontII.exe"), b"invented").unwrap();
        for name in ["common.lvl", "core.lvl", "mission.lvl", "ingame.lvl", "shell.lvl"] {
            fs::write(lvl.join(name), b"invented").unwrap();
        }
        let mut ctx = context(&root, [true, true]);
        let library = bfe_content::layout::family_dir(&ctx.content_root, GameFamily::Swbf2);
        for (rel, data) in [(".prepare-swbf2.json", &b"{}"[..]), ("common/common.json", b"library"), ("sides/zz/units.json", b"library side"),
                            ("maps/stock/map.json", b"{}"), ("audio/enhanced/x/manifest.json", b"{}"), ("missions.json", b"{}")] {
            fs::create_dir_all(library.join(rel).parent().unwrap()).unwrap();
            fs::write(library.join(rel), data).unwrap();
        }
        ctx.toolchain = Some(ToolchainOptions {
            packaged: true,
            resources_path: Some(res.clone()),
            project_root: res.clone(),
            platform: "linux".into(),
            arch: "x64".into(),
        });
        ctx.game_dirs.insert(GameFamily::Swbf2, game);
        let generation = ctx.current_generation(GameFamily::Swbf2).to_string();

        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let mut seen = Vec::new();
        let installed = ctx.install_from_path(&archive, None, &CancelToken::new(), |p| seen.push((p.phase, p.fraction))).unwrap();
        assert!(installed.prepared_ready, "{:?}", installed.record.problems);
        assert_eq!(installed.record.missions[0].id, "swbf2/qq1:cw:con");
        assert_eq!(installed.record.missions[0].map_name, "Quarry");
        assert!(installed.record.prepared_hash.as_deref().is_some_and(|h| h.len() == 64));
        assert_eq!(installed.record.prepared_bytes, 2.0);
        let prepared = installed.dir.join("prepared");
        let root = prepared.join(&generation).join("swbf2/.content");
        assert!(root.join("maps/qq1/map.json").is_file());
        assert_eq!(fs::read(root.join("common/common.json")).unwrap(), b"library", "the library's files are linked in");
        assert_eq!(fs::read(root.join("sides/zz/units.json")).unwrap(), b"library side");
        assert!(!root.join("maps/stock").exists() && !root.join("audio/enhanced").exists(), "other maps and Enhanced sound stay out");
        let listed: serde_json::Value = serde_json::from_slice(&fs::read(root.join("missions.json")).unwrap()).unwrap();
        assert_eq!(listed["missions"][0]["id"], "swbf2/qq1:cw:con");
        assert!(!prepared.join(format!("{generation}.work")).exists());
        assert!(seen.contains(&(ModInstallPhase::Preparing, 0.2)), "{seen:?}");
        assert_eq!(seen.last(), Some(&(ModInstallPhase::Done, 1.0)));
        assert_eq!(fs::read(library.join("missions.json")).unwrap(), b"{}", "nothing is written into the library");

        let broken = root.join("broken.zip");
        zip(&broken, &[("FAILQ/addme.script", LUA50), ("FAILQ/data/_lvl_pc/fq1/fq1.lvl", b"ucfb")]);
        let kept = ctx.install_from_path(&broken, None, &CancelToken::new(), |_| {}).unwrap();
        assert!(!kept.prepared_ready);
        assert!(kept.record.problems.iter().any(|p| p == "Preparation: invented failure"), "{:?}", kept.record.problems);
        assert!(kept.dir.join("prepared").join(format!("{generation}.work")).is_dir(), "kept for the next run");

        let slow = root.join("slow.zip");
        zip(&slow, &[("SLOWQ/addme.script", LUA50), ("SLOWQ/data/_lvl_pc/sq1/sq1.lvl", b"ucfb")]);
        let cancel = CancelToken::new();
        let begun = Instant::now();
        let err = ctx
            .install_from_path(&slow, None, &cancel, |p| {
                if p.phase == ModInstallPhase::Preparing && p.detail == "qq1" {
                    cancel.cancel();
                }
            })
            .unwrap_err();
        assert_eq!(err, CANCELLED_MSG);
        assert!(begun.elapsed().as_secs() < 20, "the stand-in was stopped");
        assert!(!ctx.mods_dir.join("slow").exists(), "a cancelled install leaves nothing");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_2004_addon_is_prepared_into_a_root_of_its_own() {
        let _starting = crate::test_programs::STARTING.lock().unwrap_or_else(|e| e.into_inner());
        let root = temp("prepare1");
        let res = root.join("res");
        fs::create_dir_all(res.join("toolchain/python/bin")).unwrap();
        fs::create_dir_all(res.join("tools")).unwrap();
        crate::test_programs::write(&res.join("toolchain/python/bin/python3"), STAND_IN_TOOLS);
        fs::write(res.join("tools/prepare.py"), b"").unwrap();
        fs::write(res.join("tools/content-version.json"), crate::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();
        let game = root.join("game1");
        let lvl = game.join("GameData/Data/_LVL_PC");
        fs::create_dir_all(lvl.join("SIDE")).unwrap();
        fs::create_dir_all(lvl.join("Common/ENG")).unwrap();
        fs::write(lvl.join("Common/ENG/common.lvl"), b"invented").unwrap();
        let mut ctx = context(&root, [true, true]);
        let library = ctx.content_root.clone();
        for (rel, data) in [("common/shell/shell.json", &b"library catalog"[..]), ("common/common.json", b"library"),
                            ("sides/rep/units.json", b"library side"), ("maps/stock/map.json", b"{}"), ("audio/enhanced/x/manifest.json", b"{}"),
                            ("swbf2/.content/common/common.json", b"2005 library"), (".prepare.json", b"{}")] {
            fs::create_dir_all(library.join(rel).parent().unwrap()).unwrap();
            fs::write(library.join(rel), data).unwrap();
        }
        ctx.toolchain = Some(ToolchainOptions {
            packaged: true,
            resources_path: Some(res.clone()),
            project_root: res.clone(),
            platform: "linux".into(),
            arch: "x64".into(),
        });
        ctx.game_dirs.insert(GameFamily::Swbf1, game);
        let generation = ctx.current_generation(GameFamily::Swbf1).to_string();

        let archive = root.join("city.zip");
        zip(&archive, &[("QQ1/addme.script", LUA40), ("QQ1/Data/_LVL_PC/qq1/qq1.lvl", b"ucfb")]);
        let installed = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(installed.record.game, GameFamily::Swbf1);
        assert!(installed.prepared_ready, "{:?}", installed.record.problems);
        assert_eq!(installed.record.missions[0].id, "swbf1/qq1:cw:conquest");
        let mod_root = installed.dir.join("prepared").join(&generation);
        assert!(mod_root.join("maps/qq1/map.json").is_file(), "a 2004 root is the prepared folder itself");
        assert_eq!(fs::read(mod_root.join("common/shell/shell.json")).unwrap(), b"mod catalog", "its own menu catalog stays");
        assert_eq!(fs::read(mod_root.join("common/common.json")).unwrap(), b"library", "the library's files are linked in");
        assert_eq!(fs::read(mod_root.join("sides/rep/units.json")).unwrap(), b"library side");
        assert!(!mod_root.join("maps/stock").exists() && !mod_root.join("audio/enhanced").exists(), "other maps and Enhanced sound stay out");
        assert!(!mod_root.join("missions.json").exists(), "a 2004 root lists its maps in its menu catalog");
        assert!(!mod_root.join("swbf2").exists(), "the 2005 game's tree beside the 2004 library stays out");
        assert!(mod_root.join(".prepare.json").is_file());
        assert_eq!(fs::read(library.join("common/shell/shell.json")).unwrap(), b"library catalog", "nothing is written into the library");
        assert_eq!(bfe_content::mods::battle_content_root(&ctx.mods_dir, &ctx.content_root, GameFamily::Swbf1, "qq1", None), ctx.content_root,
                   "installed, not enabled: the library");
        ctx.set_enabled(&installed.record.id, true).unwrap();
        assert_eq!(bfe_content::mods::battle_content_root(&ctx.mods_dir, &ctx.content_root, GameFamily::Swbf1, "qq1", None), mod_root);
        assert_eq!(bfe_content::mods::battle_content_root(&ctx.mods_dir, &ctx.content_root, GameFamily::Swbf1, "stock", None), ctx.content_root);
        let _ = fs::remove_dir_all(&root);
    }

    /// Serves `bodies` by path over loopback HTTP, one connection each, `count` connections in all.
    fn serve(bodies: Vec<(&'static str, Vec<u8>)>, count: usize) -> (u16, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..count {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let body = bodies.iter().find(|(path, _)| request.contains(path)).map_or(&[][..], |(_, b)| b.as_slice());
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        (port, server)
    }

    #[test]
    fn a_catalogue_entry_downloads_verified_and_installs_and_pictures_come_as_png() {
        let root = temp("catalogue");
        let mut ctx = context(&root, [true, true]);
        ctx.allow_loopback_http = true;
        let archive = root.join("served.zip");
        zip(&archive, &[("CTL/addme.script", LUA50), ("CTL/data/_lvl_pc/ctl/ctl.lvl", b"ucfb world")]);
        let bytes = fs::read(&archive).unwrap();
        let (_, sha) = hash_file(&archive).unwrap();
        let mut picture = Vec::new();
        image_webp::WebPEncoder::new(&mut picture).encode(&[200, 40, 40, 255].repeat(4), 2, 2, image_webp::ColorType::Rgba8).unwrap();
        let mut catalog = serde_json::json!({"schema": 1, "updated_at": "2026-11-29T00:00:00Z", "mods": [{
            "id": "swbf2-cliff-town", "game": "swbf2", "name": "Cliff Town", "version": "2", "authors": ["Invented Author"],
            "kinds": ["map"], "page_url": "https://example.invalid/cliff", "download_urls": [], "sha256": sha,
            "size_bytes": bytes.len(), "md5": "0123456789ABCDEF0123456789abcdef", "archive_format": "zip",
            "requires": ["swbf2-base-patch", "../bad"], "licence": "invented", "picture_url": null,
            "description": "An invented map.", "adds": ["Cliff Town, Conquest"], "tested_with": null,
            "test_status": "works", "gaps": []}]});
        // The server is up first: the catalogue names its address.
        let (port, server) = serve(vec![("/mod.zip", bytes.clone()), ("/card.png", picture), ("/catalog.json", Vec::new())], 4);
        catalog["mods"][0]["download_urls"] = serde_json::json!([format!("http://127.0.0.1:{port}/mod.zip")]);
        let parsed = catalogue::parse_and_sanitize_catalogue(&serde_json::to_vec(&catalog).unwrap()).unwrap();
        let entry = parsed.mods[0].clone();
        assert!(entry.is_one_click_with(true) && !entry.is_one_click());
        assert_eq!(entry.md5.as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!((entry.requires.clone(), entry.archive_format.as_deref()), (vec!["swbf2-base-patch".to_string()], Some("zip")));
        assert_eq!(entry.test_status, CatalogueTestStatus::Works);

        let mut wrong = entry.clone();
        wrong.sha256 = Some("0".repeat(64));
        let err = ctx.install_from_catalogue(&wrong, &CancelToken::new(), |_| {}).unwrap_err();
        assert!(err.contains("checksum mismatch"), "{err}");
        assert!(ctx.list_installed().unwrap().is_empty());

        let mut phases = Vec::new();
        let installed = ctx.install_from_catalogue(&entry, &CancelToken::new(), |p| phases.push(p.phase)).unwrap();
        assert_eq!((installed.record.id.as_str(), installed.record.name.as_str()), ("swbf2-cliff-town", "Cliff Town"));
        assert_eq!(installed.record.requires, vec!["swbf2-base-patch".to_string()]);
        assert_eq!(installed.missing_requires, vec!["swbf2-base-patch".to_string()], "the required mod is not installed");
        assert_eq!(installed.record.archive_sha256.as_deref(), Some(sha.as_str()));
        assert!(phases.contains(&ModInstallPhase::Downloading) && phases.contains(&ModInstallPhase::Verifying));
        let card = ctx.fetch_picture(&format!("http://127.0.0.1:{port}/card.png"), &CancelToken::new()).unwrap();
        assert_eq!(card.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(&fs::read(&card).unwrap()[..8], b"\x89PNG\r\n\x1a\n", "a WebP picture is kept as PNG");
        assert_eq!(ctx.fetch_picture(&format!("http://127.0.0.1:{port}/card.png"), &CancelToken::new()).unwrap(), card, "cached");
        assert!(catalogue::validate_url("http://example.invalid/mod.zip", false).is_err());
        assert!(catalogue::validate_url("https://someone:secret@example.invalid/mod.zip", false).is_err());
        let left: Vec<_> = fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.')).collect();
        assert!(left.is_empty(), "no download folder left: {left:?}");
        drop(server);
        let _ = fs::remove_dir_all(&root);
    }

    /// Installs one entry of a real catalogue through the whole path (download with its hash,
    /// unpack, prepare with the real tools and game) and prints each step: BFE_REAL_CATALOGUE
    /// (catalog.json), BFE_REAL_ENTRY (its id), BFE_REAL_USER, BFE_REAL_CONTENT, BFE_REAL_GAME,
    /// BFE_REAL_RESOURCES (a folder holding `tools/` and `toolchain/`). Skipped without them.
    #[test]
    #[ignore]
    fn a_real_catalogue_entry_installs_end_to_end() {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let (Some(catalog), Some(user), Some(content), Some(game), Some(resources)) = (
            var("BFE_REAL_CATALOGUE"), var("BFE_REAL_USER"), var("BFE_REAL_CONTENT"), var("BFE_REAL_GAME"), var("BFE_REAL_RESOURCES"),
        ) else {
            return;
        };
        let id = std::env::var("BFE_REAL_ENTRY").unwrap();
        let parsed = catalogue::parse_and_sanitize_catalogue(&fs::read(catalog).unwrap()).unwrap();
        let entry = parsed.mods.iter().find(|m| m.id == id).expect("entry").clone();
        let mut ctx = ModContext::new(&user, &content);
        ctx.prepared = Some([true, true]);
        ctx.toolchain = Some(ToolchainOptions {
            packaged: true,
            resources_path: Some(resources.clone()),
            project_root: resources,
            platform: "linux".into(),
            arch: "x64".into(),
        });
        ctx.game_dirs.insert(entry.game, game);
        let started = Instant::now();
        let mut last = (ModInstallPhase::Failed, String::new());
        let result = ctx.install_from_catalogue(&entry, &CancelToken::new(), |p| {
            let key = (p.phase, p.detail.clone());
            if key.0 != last.0 || (p.phase == ModInstallPhase::Preparing && key.1 != last.1) {
                println!("{:7.1}s {:?} {} {} {:.0}% eta {:?}", started.elapsed().as_secs_f64(), p.phase, p.phase_label, p.detail, p.fraction * 100.0, p.eta_seconds.map(|e| e.round()));
                last = key;
            }
        });
        match result {
            Ok(m) => println!("INSTALLED {} prepared_ready={} missions={:?} bytes={} problems={:?} dir={}", m.record.id, m.prepared_ready,
                m.record.missions.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), m.record.prepared_bytes, m.record.problems, m.dir.display()),
            Err(e) => println!("FAILED {e}"),
        }
    }

    /// Installs (and prepares) one real archive or folder, `BFE_REAL_ARCHIVE`, with the same
    /// BFE_REAL_USER / CONTENT / GAME / RESOURCES as the catalogue test. Skipped without them.
    #[test]
    #[ignore]
    fn a_real_archive_installs_end_to_end() {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let (Some(archive), Some(user), Some(content), Some(game), Some(resources)) = (
            var("BFE_REAL_ARCHIVE"), var("BFE_REAL_USER"), var("BFE_REAL_CONTENT"), var("BFE_REAL_GAME"), var("BFE_REAL_RESOURCES"),
        ) else {
            return;
        };
        let mut ctx = ModContext::new(&user, &content);
        ctx.prepared = Some([true, true]);
        ctx.toolchain = Some(ToolchainOptions {
            packaged: true,
            resources_path: Some(resources.clone()),
            project_root: resources,
            platform: "linux".into(),
            arch: "x64".into(),
        });
        let game_family = ctx.inspect_source(&archive).map(|seen| seen.game).unwrap_or(GameFamily::Swbf2);
        ctx.game_dirs.insert(game_family, game);
        let started = Instant::now();
        let mut last = (ModInstallPhase::Failed, String::new());
        let result = ctx.install_from_path(&archive, None, &CancelToken::new(), |p| {
            let key = (p.phase, p.detail.clone());
            if key.0 != last.0 || (p.phase == ModInstallPhase::Preparing && key.1 != last.1) {
                println!("{:7.1}s {:?} {} {} {:.0}%", started.elapsed().as_secs_f64(), p.phase, p.phase_label, p.detail, p.fraction * 100.0);
                last = key;
            }
        });
        match result {
            Ok(m) => println!("INSTALLED {} prepared_ready={} missions={:?} problems={:?}", m.record.id, m.prepared_ready,
                m.record.missions.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), m.record.problems),
            Err(e) => println!("FAILED {e}"),
        }
    }

    /// Prints what each archive or folder in `BFE_REAL_MODS` is (a player's real
    /// mods, never part of the repository). Skipped without it.
    #[test]
    #[ignore]
    fn real_mods_are_told_apart() {
        let Some(dir) = std::env::var_os("BFE_REAL_MODS") else { return };
        let ctx = ModContext { prepared: Some([true, true]), ..ModContext::new(&temp("real"), &temp("real-content")) };
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().map(|e| e.path().canonicalize().unwrap()).collect();
        entries.sort();
        for path in entries {
            match ctx.inspect_source(&path) {
                Ok(seen) => println!(
                    "{}: {:?} {:?} {:?} addons={:?} roots={:?} replaces={} files={} left_out={} warnings={:?}",
                    path.display(), seen.game, seen.kinds, seen.impact, seen.addon_dirs, seen.data_roots,
                    seen.replaces.len(), seen.file_count, seen.left_out.len(), seen.warnings
                ),
                Err(err) => println!("{}: refused: {err}", path.display()),
            }
        }
        let _ = fs::remove_dir_all(ctx.mods_dir.parent().unwrap());
        let _ = fs::remove_dir_all(&ctx.content_root);
    }

    #[test]
    fn a_cancelled_install_leaves_nothing_behind() {
        let root = temp("cancel");
        let ctx = context(&root, [true, true]);
        let path = root.join("big-pack.zip");
        let body = vec![7u8; 300 * 1024];
        zip(&path, &[("side/aaa.lvl", &body), ("side/bbb.lvl", &body)]);
        let cancel = CancelToken::new();
        let mut last = None;
        let err = ctx
            .install_from_path(&path, None, &cancel, |p| {
                if p.phase == ModInstallPhase::Extracting && p.done_bytes > 0.0 {
                    cancel.cancel();
                }
                last = Some(p.phase);
            })
            .unwrap_err();
        assert_eq!(err, CANCELLED_MSG);
        assert_eq!(last, Some(ModInstallPhase::Cancelled));
        let left: Vec<_> = fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    const STAND_IN_REPLACE_TOOLS: &[u8] = br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
[ -n "$BFE_MOD_REPLACES" ] || { echo '@@{"event":"error","message":"missing BFE_MOD_REPLACES"}'; exit 1; }
echo '@@{"event":"plan","steps":[{"key":"side:cis","weight":3}]}'
echo '@@{"event":"step","key":"side:cis","status":"start","label":"cis"}'
mkdir -p "$out/sides/cis"
body=$(cat "$BFE_MOD_REPLACES")
case "$body" in
  *mod-two*) printf '{"units":{"droid":{"hp":222}}}' > "$out/sides/cis/units.json";;
  *)         printf '{"units":{"droid":{"hp":111}}}' > "$out/sides/cis/units.json";;
esac
printf '{"complete": true, "replacement": true, "problems": [], "missions": [], "overlayFiles": ["sides/cis/units.json"]}' > "$out/.prepare-mod.json"
echo '@@{"event":"step","key":"side:cis","status":"done","weight":3}'
echo '@@{"event":"finished"}'
"#;

    #[cfg(unix)]
    #[test]
    fn replacement_mods_prepare_beside_library_overlay_in_order_and_respect_classic_only() {
        let _starting = crate::test_programs::STARTING.lock().unwrap_or_else(|e| e.into_inner());
        let root = temp("prepare-replace");
        let res = root.join("res");
        fs::create_dir_all(res.join("toolchain/python/bin")).unwrap();
        fs::create_dir_all(res.join("tools")).unwrap();
        crate::test_programs::write(&res.join("toolchain/python/bin/python3"), STAND_IN_REPLACE_TOOLS);
        fs::write(res.join("tools/prepare.py"), b"").unwrap();
        fs::write(res.join("tools/content-version.json"), crate::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();

        let game = root.join("game");
        let lvl = game.join("GameData/data/_lvl_pc");
        fs::create_dir_all(lvl.join("side")).unwrap();
        fs::write(game.join("GameData/BattlefrontII.exe"), b"invented").unwrap();
        for name in ["common.lvl", "core.lvl", "mission.lvl", "ingame.lvl", "shell.lvl"] {
            fs::write(lvl.join(name), b"invented").unwrap();
        }
        let mut ctx = context(&root, [true, true]);
        let library = bfe_content::layout::family_dir(&ctx.content_root, GameFamily::Swbf2);
        for (rel, data) in [
            (".prepare-swbf2.json", &b"{}"[..]),
            ("maps/nab2/map.json", b"{}"),
            ("sides/cis/units.json", br#"{"units":{"droid":{"hp":100}}}"#),
        ] {
            fs::create_dir_all(library.join(rel).parent().unwrap()).unwrap();
            fs::write(library.join(rel), data).unwrap();
        }
        ctx.toolchain = Some(ToolchainOptions {
            packaged: true,
            resources_path: Some(res.clone()),
            project_root: res.clone(),
            platform: "linux".into(),
            arch: "x64".into(),
        });
        ctx.game_dirs.insert(GameFamily::Swbf2, game);

        // Mod one ships a loose `cis.lvl` (no `side/` folder); mod two ships `data/_lvl_pc/side/cis.lvl`.
        let one_zip = root.join("mod-one.zip");
        zip(&one_zip, &[("pack/cis.lvl", b"ucfb one")]);
        let two_zip = root.join("mod-two.zip");
        zip(&two_zip, &[("GameData/data/_lvl_pc/side/cis.lvl", b"ucfb two")]);
        let menu_zip = root.join("menus-only.zip");
        zip(&menu_zip, &[("GameData/data/_lvl_pc/shell.lvl", b"ucfb menu")]);

        let one = install(&ctx, &one_zip, Some("mod-one"));
        let two = install(&ctx, &two_zip, Some("mod-two"));
        let menu = install(&ctx, &menu_zip, Some("menus-only"));
        assert!(one.prepared_ready, "{:?}", one.record.problems);
        assert!(two.prepared_ready, "{:?}", two.record.problems);
        assert!(!menu.prepared_ready, "2005 menu-only shell.lvl is not prepared");
        assert_eq!(one.record.replaces[0].target, "side/cis.lvl", "loose cis.lvl normalizes to side/cis.lvl");
        assert_eq!(two.record.replaces[0].target, "side/cis.lvl");
        // Pure replacement mod keeps only its own overlay files (does not duplicate maps/).
        let gen = ctx.current_generation(GameFamily::Swbf2).to_string();
        assert!(!one.dir.join("prepared").join(&gen).join("swbf2/.content/maps").exists());

        ctx.set_order(&["mod-one".into(), "mod-two".into()]).unwrap();
        let conflicts = ctx.detect_conflicts(GameFamily::Swbf2).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!((conflicts[0].target.as_str(), conflicts[0].winner_id.as_str()), ("side/cis.lvl", "mod-two"));

        let root_12 = ctx.battle_root(GameFamily::Swbf2, "nab2");
        let units_12 = fs::read_to_string(bfe_content::layout::family_dir(&root_12, GameFamily::Swbf2).join("sides/cis/units.json")).unwrap();
        assert!(units_12.contains("222"), "{units_12}");

        ctx.set_order(&["mod-two".into(), "mod-one".into()]).unwrap();
        assert_eq!(ctx.detect_conflicts(GameFamily::Swbf2).unwrap()[0].winner_id, "mod-one");
        let root_21 = ctx.battle_root(GameFamily::Swbf2, "nab2");
        let units_21 = fs::read_to_string(bfe_content::layout::family_dir(&root_21, GameFamily::Swbf2).join("sides/cis/units.json")).unwrap();
        assert!(units_21.contains("111"), "{units_21}");

        // Classic only returns the exact base library untouched.
        ctx.set_classic_only(true).unwrap();
        assert_eq!(ctx.battle_root(GameFamily::Swbf2, "nab2"), ctx.content_root);
        assert_eq!(fs::read_to_string(library.join("sides/cis/units.json")).unwrap(), r#"{"units":{"droid":{"hp":100}}}"#);

        for id in ["mod-one", "mod-two", "menus-only"] {
            ctx.remove_mod(id).unwrap();
        }
        let left: Vec<_> = fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.is_empty(), "removing all mods clears overlay cache too: {left:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installed_mod_needs_prepare_covers_addons_and_preparable_replacements() {
        let base_record = |id: &str, game: GameFamily, addons: &[&str], replaces: &[&str]| ModRecord {
            schema: MOD_RECORD_SCHEMA,
            id: id.into(),
            name: id.into(),
            version: "1.0".into(),
            authors: vec!["Author".into()],
            game,
            kinds: vec![ModKind::Side],
            source_url: None,
            page_url: None,
            archive_sha256: None,
            archive_bytes: 1.0,
            licence: None,
            description: String::new(),
            addon_dirs: addons.iter().map(|s| (*s).to_string()).collect(),
            data_roots: Vec::new(),
            missions: Vec::new(),
            replaces: replaces
                .iter()
                .map(|t| ModReplacement { kind: ModKind::Side, target: (*t).to_string() })
                .collect(),
            problems: Vec::new(),
            requires: Vec::new(),
            prepared_hash: None,
            prepared_generation: None,
            prepared_bytes: 0.0,
            local_picture: None,
            installed_at: None,
        };
        let make = |record: ModRecord, prepared_ready: bool| InstalledMod {
            impact: record.impact(),
            record,
            enabled: false,
            order: None,
            prepared_ready,
            picture_path: None,
            dir: PathBuf::new(),
            missing_requires: Vec::new(),
        };

        let addon = make(base_record("glass-canyon", GameFamily::Swbf2, &["GLC"], &[]), false);
        assert!(addon.needs_prepare());
        assert!(!make(addon.record.clone(), true).needs_prepare());

        let rep = make(base_record("cobalt-sides", GameFamily::Swbf2, &[], &["side/rep.lvl"]), false);
        assert!(rep.needs_prepare());
        assert!(!make(rep.record.clone(), true).needs_prepare());

        let swbf1_rep = make(base_record("quarry-sides", GameFamily::Swbf1, &[], &["side/cis.lvl"]), false);
        assert!(swbf1_rep.needs_prepare());

        let menu_only = make(base_record("menu-skin", GameFamily::Swbf2, &[], &["shell.lvl"]), false);
        assert!(!menu_only.needs_prepare());

        let empty = make(base_record("empty-pack", GameFamily::Swbf2, &[], &[]), false);
        assert!(!empty.needs_prepare());
    }
}
