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
pub mod identify;
pub mod installer;
pub mod needs;
pub mod options;
pub mod package;
pub mod prepare;
pub mod rar;
mod removal;
pub(crate) mod script_options;
pub mod session;
pub mod volumes;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

pub use removal::ModCleanup;
pub use bfe_content::mods::{
    battle_content_root, classify_impact, compare_versions, enabled_prepared, map_mod, newest_version, prune_overlay_cache,
    read_mod_record, read_mod_state, replacement_overlays, scan_installed_records,
    session_battle_root, shell_content_root, slugify_mod_id, validate_mod_id,
    KeptPrepared, ModConditionalOverlay, ModFileAction, ModFileSubstitution, ModImpact, ModKind, ModMission,
    ModOptionChoice, ModOptionGroup, ModOptionScope, ModPart, ModRecord, ModReplacement, ModState,
    ProfileModState, COMPOSED_OPTIONS_FILE, MOD_RECORD_FILE, MOD_RECORD_SCHEMA, MOD_STATE_FILE,
};
use bfe_content::mods_overlay::{overlay_error, validate_prepared, DAMAGED_FILE, TOOL_INPUT_FILES};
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
    /// A Windows installer program whose files are read as data (never run).
    Installer,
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
    /// Files that will be installed after exclusions.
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
    /// Nothing in its files says which game it is for: the player chooses
    /// ([`ModInstallMetadata::game`]); until then `game` is the prepared one.
    #[serde(default)]
    pub game_unknown: bool,
    /// Paths omitted at extraction, including programs and bundled optional files.
    #[serde(default)]
    pub left_out: Vec<String>,
    /// The installer programs (or a package's parts) its files come from, in install order.
    #[serde(default)]
    pub parts: Vec<ModPart>,
    /// The package release the given files are of ([`ModRecord::package_version`] once
    /// installed): the first one a given part says, the chosen download's first, else the one
    /// the installed parts kept with it say.
    #[serde(default)]
    pub release: Option<String>,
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
    /// Ids this mod requires that no installed mod meets (is, or provides).
    #[serde(default)]
    pub missing_requires: Vec<String>,
    /// For an enabled mod, the requirements an installed mod meets only once it is on, prepared
    /// or earlier in the load order.
    #[serde(default)]
    pub waiting_requires: Vec<ModRequireWait>,
    /// The parts of a package published as several downloads that are not installed yet.
    #[serde(default)]
    pub missing_parts: Vec<String>,
}

/// Preparation lists lost maps separately from missing optional pieces.
pub const MAP_LEFT_OUT: &str = "Map left out: ";

impl InstalledMod {
    /// Only offer the optional map or soldier update to a working mod. A broken copy
    /// still needs the ordinary repair, even when its sides folder survived.
    pub fn can_refresh_gameplay(&self, mods_dir: &Path) -> bool {
        (self.prepared_ready || self.can_refresh_2004()) && self.record.gameplay_outdated(mods_dir)
    }

    /// Whether this mod has add-on maps, preparable replacements or a Shader Patch look whose
    /// prepared overlay for the current generation is not ready yet.
    pub fn needs_prepare(&self) -> bool {
        is_preparable(&self.record) && !self.prepared_ready
    }

    /// Older 2004 map builds remain playable while awaiting a map update.
    /// A missing or broken build still needs the ordinary repair instructions.
    pub fn can_refresh_2004(&self) -> bool {
        self.record.game == GameFamily::Swbf1
            && self.needs_prepare()
            && self.record.prepared_generation.is_some()
            && !self.record.prepared_stale
            && !self.record.problems.iter().any(|p| is_failure(p))
    }

    /// The main parts need replacing before preparation can safely resume.
    pub fn release_conflict(&self) -> Option<&str> {
        self.record.problems.iter().find(|p| p.starts_with(PARTS_FROM_RELEASES)).map(String::as_str)
    }
}

/// Whether battles leave `record`'s mod out because its prepared files are missing or damaged, and
/// preparing it again can help: not while parts of its package are missing or do not match. A 2005 mod
/// of another generation is told apart by `ModRecord::needs_swbf2_refresh`.
pub fn is_left_out(record: &ModRecord, mods_dir: &Path) -> bool {
    is_preparable(record)
        && !record.needs_swbf2_refresh()
        && record.missing_parts().is_empty()
        && !record.problems.iter().any(|p| p.starts_with(PARTS_FROM_RELEASES))
        && record.clone().as_prepared().active_prepared_dir(mods_dir).is_none()
}

/// Whether `record` has anything to prepare: add-on maps, preparable replacements or a Shader
/// Patch look.
fn is_preparable(record: &ModRecord) -> bool {
    !record.addon_dirs.is_empty()
        || detect::has_preparable_replacements(&record.replaces, record.game)
        || record.has_shader_patch_look()
}

/// The enabled mods of `of`'s game meeting a requirement `of` does not meet itself, in load order.
fn enabled_providers<'a>(of: &ModRecord, id: &str, all: &'a [ModRecord], enabled: &[String]) -> Vec<&'a ModRecord> {
    enabled
        .iter()
        .filter_map(|on| all.iter().find(|other| other.id == *on))
        .filter(|other| other.id != of.id && other.game == of.game && other.meets(id))
        .collect()
}

/// Whether `from` needs `target`: it requires something `target` meets, itself or through the
/// enabled mods meeting what it requires.
fn needs_transitively(from: &ModRecord, target: &ModRecord, all: &[ModRecord], enabled: &[String]) -> bool {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut stack = vec![from];
    while let Some(at) = stack.pop() {
        if !seen.insert(at.id.as_str()) {
            continue;
        }
        for id in at.requires.iter().filter(|id| !at.meets(id)) {
            if at.id != target.id && target.game == at.game && target.meets(id) {
                return true;
            }
            stack.extend(enabled_providers(at, id, all, enabled));
        }
    }
    false
}

/// Orders the enabled mods so each comes after a mod meeting each of its requirements (one
/// already earlier, else the required mod itself, else the first that meets it), moving only
/// what is out of that order; mods needing each other (no order meets both) stay as they are.
fn order_by_requirements(enabled: &mut Vec<String>, all: &[ModRecord]) {
    let at = |id: &str| enabled.iter().position(|on| on == id).unwrap_or(usize::MAX);
    let mut needs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for record in enabled.iter().filter_map(|on| all.iter().find(|other| other.id == *on)) {
        let mine = at(&record.id);
        for id in record.requires.iter().filter(|id| !record.meets(id)) {
            let providers = enabled_providers(record, id, all, enabled);
            let chosen = providers
                .iter()
                .find(|other| at(&other.id) < mine)
                .or_else(|| providers.iter().find(|other| other.id == *id))
                .or_else(|| providers.first());
            if let Some(provider) = chosen {
                if !needs_transitively(provider, record, all, enabled) {
                    needs.entry(record.id.clone()).or_default().push(provider.id.clone());
                }
            }
        }
    }
    fn place(id: &str, needs: &BTreeMap<String, Vec<String>>, placed: &mut Vec<String>, seen: &mut BTreeSet<String>) {
        if !seen.insert(id.to_string()) {
            return;
        }
        for first in needs.get(id).into_iter().flatten() {
            place(first, needs, placed, seen);
        }
        placed.push(id.to_string());
    }
    for list in needs.values_mut() {
        list.sort_by_key(|id| at(id));
    }
    let mut placed = Vec::with_capacity(enabled.len());
    let mut seen = BTreeSet::new();
    for id in enabled.iter() {
        place(id, &needs, &mut placed, &mut seen);
    }
    *enabled = placed;
}

/// A requirement of an enabled mod that an installed mod meets once something is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModRequireWait {
    /// The required id (a mod's, or what a mod provides).
    pub id: String,
    /// The installed mod that meets it.
    pub provider: String,
    pub why: ModRequireWhy,
}

/// Why an installed mod does not meet a requirement yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModRequireWhy {
    /// It is off.
    Off,
    /// It is on but its files are not prepared for this version.
    NotPrepared,
    /// It is on but later in the load order than the mod that needs it, so that mod's files
    /// do not go over its own.
    LoadsAfter,
    /// It is on and later in the load order, and it needs the mod that needs it (or a mod that
    /// does): no load order puts each before the other.
    Cycle,
}

/// Two or more enabled mods bringing the same thing: shown, never guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModConflict {
    /// The file replaced (`side/rep.lvl`), or the add-on folder's, map's or mission's name.
    pub target: String,
    pub kind: ModKind,
    /// Enabled mod ids bringing `target`, in load order (the last one wins).
    pub mod_ids: Vec<String>,
    pub winner_id: String,
    #[serde(default)]
    pub over: ModConflictOver,
}

/// What two mods both bring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModConflictOver {
    /// A game file both replace: the later one's plays.
    #[default]
    File,
    /// An add-on folder of the same name both carry.
    AddOnFolder,
    /// A map the library lacks both offer: the later one's plays whole.
    Map,
    /// A mission on a map of the library both offer: the later one's plays.
    Mission,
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
    /// The preparation tools found nothing to prepare (their own marker, not the wording).
    #[serde(default)]
    pub nothing_to_prepare: bool,
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub done_bytes: f64,
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub total_bytes: f64,
    pub fraction: f32,
    pub eta_seconds: Option<f64>,
}

impl ModInstallProgress {
    /// Report the measured part of the final check without treating missions as bytes.
    pub fn online_check(mod_id: &str, completed: usize, total: usize) -> Self {
        let mut report = Self::new(mod_id, ModInstallPhase::Finishing, "Checking how it plays online", "");
        if total > 0 {
            report.fraction = completed as f32 / total as f32;
            report.detail = format!("{completed} of {total} missions");
        }
        report
    }

    fn new(mod_id: &str, phase: ModInstallPhase, label: &str, detail: &str) -> Self {
        Self {
            mod_id: Some(mod_id.to_string()),
            phase,
            phase_label: label.to_string(),
            detail: detail.to_string(),
            nothing_to_prepare: false,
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
    /// Ids of mods whose files this one carries (the catalogue's `provides`).
    pub provides: Vec<String>,
    /// The game the mod is for, as the player chose it (or the catalogue says) when its files
    /// do not say ([`ModInspection::game_unknown`]).
    pub game: Option<GameFamily>,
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

/// The play check [`ModContext::play_check`] runs on a prepared mod: `(mods_dir, content_root,
/// record, progress)`. Progress receives the completed and total mission counts.
pub type PlayCheck = fn(&Path, &Path, &ModRecord, &mut dyn FnMut(usize, usize)) -> Result<(), String>;

/// The mods of one user data folder (or one server's data folder).
#[derive(Debug, Clone)]
pub struct ModContext {
    pub mods_dir: PathBuf,
    pub content_root: PathBuf,
    /// A dedicated server may point directly at a standalone 2005 library.
    pub standalone_swbf2: bool,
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
    /// Measures what a freshly prepared mod does to the play of the game's own missions
    /// (`bfe_content::mods::ModPlay`): the client and the server give the gameplay
    /// fingerprint's check here; none measures nothing.
    pub play_check: Option<PlayCheck>,
    /// Tests serve downloads from a loopback `http://` server.
    #[cfg(test)]
    pub(crate) allow_loopback_http: bool,
    /// The free disk space a test pretends to have.
    #[cfg(test)]
    pub(crate) free_for_tests: Option<f64>,
}

impl ModContext {
    /// The mods of `<user_data_dir>/mods` for the library at `content_root`.
    pub fn new(user_data_dir: &Path, content_root: &Path) -> Self {
        Self {
            mods_dir: user_data_dir.join("mods"),
            content_root: content_root.to_path_buf(),
            standalone_swbf2: false,
            game_dirs: BTreeMap::new(),
            toolchain: None,
            timings_file: Some(user_data_dir.join("prepare-timings.json")),
            enhanced_sound: false,
            profile: None,
            prepared: None,
            tool_env: BTreeMap::new(),
            play_check: None,
            #[cfg(test)]
            allow_loopback_http: false,
            #[cfg(test)]
            free_for_tests: None,
        }
    }

    fn tools_dir(&self) -> Option<PathBuf> {
        self.toolchain.as_ref().map(|t| crate::prepare::toolchain_paths(t).tools)
    }

    fn swbf2_library(&self) -> Result<PathBuf, String> {
        if self.standalone_swbf2 {
            let tools = swbf2_tree::swbf2_tools(self.tools_dir().as_deref())?;
            return swbf2_tree::standalone_mod_library(&self.content_root, &tools);
        }
        Ok(swbf2_tree::locate(&self.content_root)?.dir)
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
        if self.standalone_swbf2 {
            return [false, self.swbf2_library().is_ok()];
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
        self.list(None)
    }

    /// [`ModContext::list_installed`] without going through every mod's prepared files: each is as
    /// `known`, an earlier list, found it, and one not in it as its record says. Turning a mod on or
    /// off, or showing the list before the check of a large mod is through, needs no more.
    pub fn list_as_known(&self, known: &[InstalledMod]) -> Result<Vec<InstalledMod>, String> {
        self.list(Some(known))
    }

    fn list(&self, known: Option<&[InstalledMod]>) -> Result<Vec<InstalledMod>, String> {
        let records = scan_installed_records(&self.mods_dir)?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let state = self.load_state()?;
        let enabled = &state.for_profile(self.profile.as_deref()).enabled;
        let mut out: Vec<InstalledMod> = records
            .iter()
            .map(|record| {
                let order = enabled.iter().position(|id| id == &record.id);
                self.installed_among(record.clone(), order.and_then(|i| u32::try_from(i).ok()), &records, enabled, known)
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
        let all = scan_installed_records(&self.mods_dir).unwrap_or_default();
        let enabled = self.load_state().map(|state| state.for_profile(self.profile.as_deref()).enabled.clone()).unwrap_or_default();
        self.installed_among(record, order, &all, &enabled, None)
    }

    /// `record` as the manager lists it, among every installed mod (`all`) with `enabled` on. With
    /// `known` its files are not checked ([`ModContext::list_as_known`]).
    fn installed_among(
        &self,
        mut record: ModRecord,
        order: Option<u32>,
        all: &[ModRecord],
        enabled: &[String],
        known: Option<&[InstalledMod]>,
    ) -> InstalledMod {
        if let Some(found) = known.and_then(|known| known.iter().find(|m| m.record.id == record.id)) {
            let (missing_requires, waiting_requires) = self.requirements(&found.record, all, enabled, known);
            return InstalledMod { enabled: order.is_some(), order, missing_requires, waiting_requires, ..found.clone() };
        }
        // What an earlier generation with the same layout prepared is as good as today's.
        let generation = record.prepared_generation
            .filter(|&g| record.game == GameFamily::Swbf2 && bfe_content::mods::swbf2_layout_matches(g))
            .unwrap_or_else(|| self.current_generation(record.game));
        let prep_dir = record.prepared_dir(&self.mods_dir, generation);
        // An earlier install's prepared files still play, but this install is not prepared.
        let mut prepared_ready = record.prepared_generation == Some(generation) && prep_dir.is_dir() && !record.prepared_stale;
        // An incompatible generation has its own OUT OF DATE status. Avoid
        // reporting the same thing as an additional failed preparation.
        if let Some(active) = record.prepared_generation.filter(|_| !record.needs_swbf2_refresh()) {
            let root = record.prepared_dir(&self.mods_dir, active);
            let check = if root.is_dir() && known.is_some() {
                Ok(None)
            } else if root.is_dir() {
                bfe_content::mods_overlay::validated_preparation_version(&record.clone().as_prepared(), &root)
            } else {
                Err(format!("Missing prepared generation {active}."))
            };
            if let Err(error) = check {
                prepared_ready = false;
                record.problems.push(format!("{PREPARATION_FAILED}{error}{SKIPPED_FOR_NOW}"));
            } else if let Some(error) = overlay_error(&root) {
                record.problems.push(format!("{PREPARATION_FAILED}{error}"));
            } else if prepared_ready && !record.addon_dirs.is_empty() {
                // Earlier map packs still play. Only a new preparation can
                // recover a mission's sounds overwritten by another mission.
                if record.game == GameFamily::Swbf2
                    && matches!(check, Ok(Some(..14)))
                    && (record.missions.len() > 1 || record.addon_dirs.len() > 1)
                {
                    record.problems.push("Choose Prepare Again if units on some maps are missing sounds.".into());
                }
                match (record.game, check) {
                    (GameFamily::Swbf2, Ok(Some(..12))) | (GameFamily::Swbf1, Ok(Some(..4))) => {
                        record.problems.push("Choose Prepare Again if soldiers are missing or the server reports different map content.".into());
                    }
                    _ => {}
                }
            }
        }
        let picture_path = record.local_picture.as_ref().and_then(|rel| {
            [prep_dir.join(rel), self.mods_dir.join(&record.id).join(rel)].into_iter().find(|p| p.is_file())
        });
        if record.replaces.iter().any(|r| r.target == "shell.lvl") {
            detect::refresh_shell_notes(&mut record.problems);
        }
        let missing_parts = refresh_package_notes(&mut record);
        let (missing_requires, waiting_requires) = self.requirements(&record, all, enabled, known);
        InstalledMod {
            // What plays decides: an earlier install's files while an update waits to be prepared.
            impact: record.clone().as_prepared().impact(),
            dir: self.mods_dir.join(&record.id),
            record,
            enabled: order.is_some(),
            order,
            prepared_ready,
            picture_path,
            missing_requires,
            waiting_requires,
            missing_parts,
        }
    }

    /// Whether `record`'s files play: it has nothing to prepare, or prepared files (an earlier
    /// install's while an update waits).
    fn plays(&self, record: &ModRecord, known: Option<&[InstalledMod]>) -> bool {
        if !is_preparable(record) {
            return true;
        }
        let Some(known) = known else {
            return record.clone().as_prepared().active_prepared_dir(&self.mods_dir).is_some();
        };
        let skipped = |m: &InstalledMod| m.record.id == record.id && m.record.problems.iter().any(|p| p.ends_with(SKIPPED_FOR_NOW));
        !record.needs_swbf2_refresh()
            && record.prepared_generation.is_some_and(|generation| record.prepared_dir(&self.mods_dir, generation).is_dir())
            && !known.iter().any(skipped)
    }

    /// What `record` requires that no installed mod meets, and, when it is on, what an
    /// installed mod meets only once it is on, prepared or earlier in the load order. A
    /// requirement is met by a mod of the same game that is it or provides it.
    fn requirements(
        &self,
        record: &ModRecord,
        all: &[ModRecord],
        enabled: &[String],
        known: Option<&[InstalledMod]>,
    ) -> (Vec<String>, Vec<ModRequireWait>) {
        let position = |id: &str| enabled.iter().position(|on| on == id);
        let mine = position(&record.id);
        let (mut missing, mut waiting) = (Vec::new(), Vec::new());
        for id in &record.requires {
            if record.meets(id) {
                continue;
            }
            let mut providers: Vec<&ModRecord> =
                all.iter().filter(|other| other.id != record.id && other.game == record.game && other.meets(id)).collect();
            if validate_mod_id(id).is_err() || providers.is_empty() {
                missing.push(id.clone());
                continue;
            }
            let Some(mine) = mine else { continue };
            // The mod itself before one that carries it, and those that are on in load order.
            providers.sort_by_key(|other| (position(&other.id).is_none(), position(&other.id), other.id != *id, other.id.clone()));
            let earlier = |other: &&ModRecord| position(&other.id).is_some_and(|at| at < mine);
            if providers.iter().any(|other| earlier(other) && self.plays(other, known) && (*other).clone().as_prepared().meets(id)) {
                continue;
            }
            let (provider, why) = match providers.iter().find(|other| earlier(other)) {
                Some(other) => (other, ModRequireWhy::NotPrepared),
                None => match providers.iter().find(|other| position(&other.id).is_some()) {
                    Some(other) if needs_transitively(other, record, all, enabled) => (other, ModRequireWhy::Cycle),
                    Some(other) => (other, ModRequireWhy::LoadsAfter),
                    None => (&providers[0], ModRequireWhy::Off),
                },
            };
            waiting.push(ModRequireWait { id: id.clone(), provider: provider.id.clone(), why });
        }
        (missing, waiting)
    }

    /// The enabled mods that need `mod_id`: each requires something it meets that no other
    /// enabled mod meets, so turning it off or removing it leaves them without it.
    pub fn needed_by(&self, mod_id: &str) -> Result<Vec<String>, String> {
        let all = scan_installed_records(&self.mods_dir)?;
        let Some(this) = all.iter().find(|record| record.id == mod_id) else {
            return Ok(Vec::new());
        };
        let state = self.load_state()?;
        let on: Vec<&ModRecord> = state
            .for_profile(self.profile.as_deref())
            .enabled
            .iter()
            .filter_map(|id| all.iter().find(|record| record.id == *id))
            .filter(|record| record.game == this.game)
            .collect();
        Ok(on
            .iter()
            .filter(|record| record.id != mod_id)
            .filter(|record| {
                record.requires.iter().any(|id| {
                    this.meets(id) && !record.meets(id) && !on.iter().any(|other| other.id != mod_id && other.id != record.id && other.meets(id))
                })
            })
            .map(|record| record.id.clone())
            .collect())
    }

    /// Turns one installed mod on or off. Turned on, it joins the load order at the end (so it
    /// wins its conflicts), or before the first enabled mod that requires what it meets (so that
    /// mod's files go over its own); each mod it requires that no enabled mod meets is turned on
    /// before it when an installed one meets it (the required mod itself before one carrying it).
    pub fn set_enabled(&self, mod_id: &str, enabled: bool) -> Result<(), String> {
        validate_mod_id(mod_id)?;
        let record = read_mod_record(&self.mods_dir.join(mod_id))?;
        let mut state = self.load_state()?;
        let profile = state.for_profile_mut(self.profile.as_deref());
        profile.enabled.retain(|id| id != mod_id);
        if enabled {
            let all = scan_installed_records(&self.mods_dir)?;
            let find = |id: &str| all.iter().find(|other| other.id == id);
            // What it needs first, then what they need, each before what needs it.
            let mut turn_on: Vec<&ModRecord> = vec![&record];
            let mut at = 0;
            while let Some(next) = turn_on.get(at).copied() {
                at += 1;
                for id in &next.requires {
                    let met = |other: &&ModRecord| other.game == record.game && other.meets(id);
                    if next.meets(id) || profile.enabled.iter().filter_map(|on| find(on)).any(|other| met(&other)) || turn_on.iter().any(met) {
                        continue;
                    }
                    let mut providers: Vec<&ModRecord> =
                        all.iter().filter(|other| other.game == record.game && other.meets(id)).collect();
                    providers.sort_by_key(|other| (other.id != *id, other.id.clone()));
                    if let Some(provider) = providers.first() {
                        turn_on.push(provider);
                    }
                }
            }
            for other in turn_on.iter().rev() {
                let before = profile.enabled.iter().position(|on| {
                    find(on).is_some_and(|needs| {
                        needs.game == other.game && needs.requires.iter().any(|id| other.meets(id) && !needs.meets(id))
                    })
                });
                match before {
                    Some(at) => profile.enabled.insert(at, other.id.clone()),
                    None => profile.enabled.push(other.id.clone()),
                }
            }
            order_by_requirements(&mut profile.enabled, &all);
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

    /// What more than one enabled mod of `family` brings, each with the mods in load order (the
    /// last one wins): a game file they replace, an add-on folder of one name they carry, a map
    /// the library lacks they offer, a mission they offer on a map of the library (their own
    /// missions there are no conflict). A mod whose update waits to be prepared counts as its
    /// kept prepared files ([`ModRecord::as_prepared`]).
    pub fn detect_conflicts(&self, family: GameFamily) -> Result<Vec<ModConflict>, String> {
        Ok(self.conflicts_among(family, &self.list_installed()?))
    }

    /// The manager already checked the files when it read the installed list.
    /// Rows stay put after a reorder, so use their load order for the winner.
    pub fn conflicts_among(&self, family: GameFamily, installed: &[InstalledMod]) -> Vec<ModConflict> {
        type Found = BTreeMap<(ModConflictOver, String), (ModKind, String, Vec<String>)>;
        fn bring(found: &mut Found, over: ModConflictOver, key: String, target: &str, kind: ModKind, id: &str) {
            let (_, _, ids) = found.entry((over, key)).or_insert_with(|| (kind, target.to_string(), Vec::new()));
            if !ids.iter().any(|have| have == id) {
                ids.push(id.to_string());
            }
        }
        let library = if self.standalone_swbf2 {
            self.content_root.clone()
        } else {
            bfe_content::layout::family_dir(&self.content_root, family)
        };
        let mut found = Found::new();
        let mut ordered: Vec<_> = installed.iter().collect();
        ordered.sort_by_key(|item| item.order);
        for item in ordered {
            if !item.enabled || item.record.game != family {
                continue;
            }
            let record = item.record.clone().as_prepared();
            let id = record.id.as_str();
            for rep in &record.replaces {
                // One game file however a mod spells it (`User_Script_10.lvl` is `user_script_10.lvl`).
                let target = rep.target.to_ascii_lowercase();
                bring(&mut found, ModConflictOver::File, target.clone(), &target, rep.kind, id);
            }
            for dir in &record.addon_dirs {
                let name = dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
                if !name.is_empty() {
                    bring(&mut found, ModConflictOver::AddOnFolder, name.to_ascii_lowercase(), name, ModKind::Map, id);
                }
            }
            for mission in &record.missions {
                if validate_mod_id(&mission.map).is_ok() && library.join("maps").join(&mission.map).is_dir() {
                    bring(&mut found, ModConflictOver::Mission, mission.id.clone(), &mission.id, ModKind::Map, id);
                } else {
                    bring(&mut found, ModConflictOver::Map, mission.map.clone(), &mission.map, ModKind::Map, id);
                }
            }
        }
        found
            .into_iter()
            .filter(|(_, (_, _, ids))| ids.len() > 1)
            .map(|((over, _), (kind, target, mod_ids))| ModConflict {
                winner_id: mod_ids.last().cloned().unwrap_or_default(),
                target,
                kind,
                mod_ids,
                over,
            })
            .collect()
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

    /// Installs a mod from an archive (`.zip`, `.7z`, `.rar`), folder or installer program
    /// into `mods/<id>/source/` with its `bfe-mod.json`. An installer program, or an archive
    /// holding installer programs, is opened as data and never run ([`package`]).
    ///
    /// The files are extracted into a staging folder and moved into place at the
    /// end; a cancel or any failure removes the staging folder, so nothing is left
    /// half installed, and an earlier install of the same id stays as it was. Stopped while
    /// it is prepared, the mod stays installed and its preparation goes on from there next time.
    pub fn install_from_path(
        &self,
        path: &Path,
        metadata: Option<ModInstallMetadata>,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        self.install_from_path_inner(path, metadata, cancel, &mut on_progress)
    }

    fn install_from_path_inner(
        &self,
        path: &Path,
        metadata: Option<ModInstallMetadata>,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        if let Some(layers) = package::open_layers(path, 1, cancel)? {
            let meta = metadata.unwrap_or_default();
            return self.install_package(path, layers, None, meta, Vec::new(), &BTreeMap::new(), cancel, on_progress);
        }
        let prepared = self.prepared_games();
        let (mut inspection, _) = detect::inspect_with_cancel(path, prepared, cancel)?;
        let meta = metadata.unwrap_or_default();
        settle_game(&mut inspection, meta.game, prepared);
        if inspection.needs_game_prepared {
            return Err(format!("Prepare {} before installing this mod.", inspection.game.title()));
        }
        let (archive_bytes, archive_sha256) = if path.is_file() {
            let (size, sha) = check_download(path, &inspection.suggested_id, cancel, on_progress)?;
            (size, Some(sha))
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

        self.check_room(self.needs_after_install(&inspection), inspection.total_bytes, "add it again")?;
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
            let detected_options = options::detect_mod_options(&staging.join("source"), inspection.game)?;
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
                provides: meta.provides.clone(),
                prepared_hash: None,
                content_sha256: None,
                prepared_generation: None,
                prepared_bytes: 0.0,
                prepared_stale: false,
                kept_prepared: None,
                local_picture: None,
                installed_at: Some(iso_timestamp(SystemTime::now())),
                options: detected_options,
                parts: Vec::new(),
                package_parts: Vec::new(),
                package_version: None,
            };
            on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Extracting, "Saving the mod's record", MOD_RECORD_FILE)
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
        self.place_install(&staging, record, true, inspection.total_bytes, started, cancel, on_progress)
    }

    /// Moves a finished staging folder into place as its record's mod (an earlier install of
    /// the same id goes only once the new one is in place), then prepares it when the tools are
    /// here, it has something to prepare and `prepare_now`. An update keeps the earlier
    /// install's prepared files, marked stale, until its own preparation succeeds
    /// ([`carry_prepared`]).
    #[allow(clippy::too_many_arguments)]
    fn place_install(
        &self,
        staging: &Path,
        mut record: ModRecord,
        prepare_now: bool,
        total_bytes: f64,
        started: Instant,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        let mod_id = record.id.clone();
        // Last chance to stop before the old source and its prepared files move.
        if cancel.is_cancelled() {
            let _ = fs::remove_dir_all(staging);
            on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Cancelled, "Cancelled", CANCELLED_MSG));
            return Err(CANCELLED_MSG.to_string());
        }
        let target = self.mods_dir.join(&mod_id);
        let new_mod = !target.exists();
        let previous = if target.exists() {
            let aside = self.mods_dir.join(format!(".replacing-{mod_id}-{}", random_hex_suffix()));
            fs::rename(&target, &aside).map_err(|e| {
                let _ = fs::remove_dir_all(staging);
                format!("Failed replacing the installed mod {mod_id}: {e}")
            })?;
            Some(aside)
        } else {
            None
        };
        let carried = previous.as_deref().and_then(|aside| carry_prepared(aside, staging, &mut record));
        if let Err(e) = fs::rename(staging, &target) {
            if let (Some(aside), Some(name)) = (&previous, &carried) {
                let _ = fs::rename(staging.join("prepared").join(name), aside.join("prepared").join(name));
            }
            if let Some(aside) = &previous {
                let _ = fs::rename(aside, &target);
            }
            let _ = fs::remove_dir_all(staging);
            return Err(format!("Failed installing mod {mod_id}: {e}"));
        }
        if let Some(aside) = previous {
            // Battles composed with the earlier files are made again; no other mod's files are touched.
            prune_overlay_cache(&self.mods_dir, std::time::SystemTime::now());
            let _ = fs::remove_dir_all(aside);
        }
        if self.toolchain.is_some() && is_preparable(&record) && prepare_now {
            // A failed preparation keeps the install; the record says why and the manager offers it again.
            return match self.prepare_mod(&mod_id, cancel, &mut *on_progress) {
                Ok(prepared) => Ok(prepared),
                // Stopped while it was prepared: the mod stays with the work done so far, and
                // PREPARE goes on from there.
                Err(err) if err == CANCELLED_MSG => Err(err),
                Err(err) => {
                    // The tools looked and found nothing that can be played: a new mod
                    // like that leaves nothing behind. An update keeps its files, and
                    // every other failure keeps the install for the next try.
                    if new_mod && self.nothing_playable(&record) {
                        let _ = self.remove_mod(&mod_id);
                        return Err(err);
                    }
                    let record = read_mod_record(&self.mods_dir.join(&mod_id))?;
                    Ok(self.installed(record, None))
                }
            };
        }
        on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Done, "Installed", &record.name)
            .bytes(total_bytes, total_bytes, started));
        let order = self
            .load_state()?
            .for_profile(self.profile.as_deref())
            .enabled
            .iter()
            .position(|id| id == &mod_id)
            .and_then(|i| u32::try_from(i).ok());
        Ok(self.installed(record, order))
    }

    /// Whether the tools' record of `record`'s last preparation carries their own
    /// "found nothing to prepare" marker. Mid-run records never carry it, so a run
    /// that stopped halfway (a full disk, a crash, one failed step) never counts.
    fn nothing_playable(&self, record: &ModRecord) -> bool {
        let generation = self.current_generation(record.game);
        let work = self.mods_dir.join(&record.id).join("prepared").join(format!("{generation}.work"));
        let output = bfe_content::layout::family_dir(&work, record.game);
        match prepare::read_receipt(&output) {
            Ok((_, _, _, nothing)) => nothing,
            Err(_) => false,
        }
    }

    /// Installs the parts of a package published as several downloads (`files`: each with
    /// the part it was found as, when known) into one mod with the catalogue entry's id and
    /// credit, each part numbered by the package itself (`catalogue_layers`). Each part's files
    /// are laid over the parts before it, as running its installers in order would, whatever
    /// order the parts arrive in. A part given again (the same part number from its package,
    /// the same archive, or for an add-on the same catalogue part) replaces its earlier copy;
    /// every other part installed before stays, so a new release of the main package keeps an
    /// installed add-on, and the record says what was kept. The player's choices, kept by the
    /// mod's id, stay. The mod is prepared once every part the entry lists is in (or when the
    /// player chooses PREPARE). Callable without the manager (a server's own install command).
    pub fn install_parts(
        &self,
        entry: &CatalogueEntry,
        files: &[(Option<u32>, PathBuf)],
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        let files: Vec<PackageFile> =
            files.iter().map(|(part, path)| PackageFile { path: path.clone(), part: *part, keys: Vec::new() }).collect();
        self.install_package_files(entry, &files, cancel, &mut on_progress)
    }

    fn install_package_files(
        &self,
        entry: &CatalogueEntry,
        files: &[PackageFile],
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        validate_mod_id(&entry.id)?;
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let first = files.first().ok_or("No part of the package was given.")?;
        let (layers, pins) = catalogue_layers(entry, files, cancel)?;
        let names = entry.required_part_names();
        self.install_package(&first.path, layers, Some(entry), catalogue_metadata(entry), names, &pins, cancel, on_progress)
    }

    /// Installs `new_layers` (installers, or a package's parts) as one mod: their files are
    /// unpacked into `parts/<part>-<order>/` and laid out in `source/` in order. With the
    /// catalogue entry of a package (`package`), the mod's parts installed before that the new
    /// ones do not replace stay, from the mod's own kept folders, and all are laid out in
    /// package order (`kept_parts`, `arrange_parts`). `pins` are the SHA-256 each given file
    /// must have.
    #[allow(clippy::too_many_arguments)]
    fn install_package(
        &self,
        source_path: &Path,
        mut new_layers: Vec<package::Layer>,
        package: Option<&CatalogueEntry>,
        meta: ModInstallMetadata,
        package_parts: Vec<String>,
        pins: &BTreeMap<PathBuf, String>,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        let prepared = self.prepared_games();
        let (first_look, _) = detect::inspect_layers(source_path, &new_layers, prepared)?;
        // The files the player gave, each hashed once: checked against the catalogue and recorded.
        let mut downloads: BTreeMap<PathBuf, (f64, String)> = BTreeMap::new();
        for layer in &new_layers {
            let path = match &layer.source {
                package::LayerSource::Installer(p) | package::LayerSource::Plain(p) => p,
                package::LayerSource::Inside { archive, .. }
                | package::LayerSource::Inno { archive, .. }
                | package::LayerSource::InnoSet { archive, .. } => archive,
                package::LayerSource::Installed(_) => continue,
            };
            if path.is_file() && !downloads.contains_key(path) {
                if cancel.is_cancelled() {
                    return Err(CANCELLED_MSG.to_string());
                }
                let (size, sha) = check_download(path, &first_look.suggested_id, cancel, on_progress)?;
                if pins.get(path).is_some_and(|pinned| !pinned.eq_ignore_ascii_case(&sha)) {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    return Err(format!(
                        "{name} is not the file the catalogue lists for {}. Download it again from the mod's page.",
                        meta.name.as_deref().unwrap_or("this mod")
                    ));
                }
                downloads.insert(path.clone(), (size, sha));
            }
        }
        let single = (downloads.len() == 1 && package_parts.is_empty()).then(|| downloads.values().next().map(|d| d.1.clone())).flatten();
        let mod_id = self.install_id(meta.id.as_deref(), &first_look.suggested_id, single.as_deref())?;
        let mod_dir = self.mods_dir.join(&mod_id);

        // The parts installed before that stay, then every layer in its order.
        let mut layers = Vec::new();
        let mut kept_from_installed = None;
        let release = match package {
            Some(entry) => {
                let (kept, replaced) = kept_parts(&mod_dir, &mut new_layers, entry)?;
                // An update that keeps parts it does not bring says so.
                if replaced {
                    kept_from_installed = kept_note(&kept);
                }
                let release = package_release(&new_layers, &kept);
                layers.extend(kept);
                layers.extend(new_layers);
                arrange_parts(entry, &mut layers);
                release
            }
            None => {
                let release = package_release(&new_layers, &[]);
                layers.extend(new_layers);
                layers.sort_by_key(|l| (l.part.part, l.part.order));
                release
            }
        };
        for layer in &mut layers {
            if let package::LayerSource::Inside { archive, .. }
                | package::LayerSource::Inno { archive, member: Some(_) }
                | package::LayerSource::InnoSet { archive, .. } = &layer.source {
                layer.part.download_sha256 = downloads.get(archive).map(|(_, hash)| hash.clone());
            }
            if let package::LayerSource::Installer(p) | package::LayerSource::Plain(p)
                | package::LayerSource::Inno { archive: p, member: None } = &layer.source {
                if let Some((size, sha)) = downloads.get(p) {
                    layer.part.sha256 = Some(sha.clone());
                    layer.part.bytes = *size;
                }
            }
        }
        let (mut inspection, _) = detect::inspect_layers(source_path, &layers, prepared)?;
        settle_game(&mut inspection, meta.game, prepared);
        if inspection.needs_game_prepared {
            return Err(format!("Prepare {} before installing this mod.", inspection.game.title()));
        }
        let name = meta
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| inspection.suggested_name.clone(), str::to_string);

        fs::create_dir_all(&self.mods_dir).map_err(|e| format!("Failed creating {}: {e}", self.mods_dir.display()))?;
        let staging = self.mods_dir.join(format!(".staging-{mod_id}-{}", random_hex_suffix()));
        let started = Instant::now();
        let total: f64 = layers
            .iter()
            .filter(|l| !matches!(l.source, package::LayerSource::Installed(_)))
            .map(|l| package::layer_bytes(l, &package::layer_skip(l, &inspection.left_out)))
            .sum();
        // A package with parts still to come is prepared once they are in.
        if bfe_content::mods::missing_parts_of(&package_parts, &inspection.parts).is_empty() {
            let kept = total.min(inspection.total_bytes);
            self.check_room(self.needs_after_install(&inspection), kept, "add it again")?;
        }
        let work = (|| -> Result<ModRecord, String> {
            archive_io::check_free_space(&self.mods_dir, total)?;
            let label = "Unpacking the mod";
            on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Extracting, label, "").bytes(0.0, total, started));
            package::unpack_layers(&mut layers, &inspection.left_out, &staging.join("parts"), &staging.join(".installers"), cancel, &mut |rel, done| {
                on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Extracting, label, rel).bytes(done, total.max(done), started));
            })?;
            if cancel.is_cancelled() {
                return Err(CANCELLED_MSG.to_string());
            }
            on_progress(&ModInstallProgress::new(&mod_id, ModInstallPhase::Extracting, "Laying out the mod's files", "").bytes(total, total, started));
            let source = staging.join("source");
            package::compose(&layers, &staging.join("parts"), &source)?;
            // What the files are, now their scripts can be read.
            let (mut unpacked, _) = detect::inspect_with_cancel(&source, prepared, cancel)?;
            settle_game(&mut unpacked, meta.game, prepared);
            if unpacked.needs_game_prepared {
                return Err(format!("Prepare {} before installing this mod.", unpacked.game.title()));
            }
            let parts: Vec<ModPart> = layers.iter().map(|l| l.part.clone()).collect();
            let mixed = releases_note(&parts, &package_parts);
            let mut provides = meta.provides.clone();
            if mod_id == "swbf2-bf2-remaster-harrisonfog" && !parts.iter().any(|p| {
                own_number(p) == Some(1) || p.listed_as.as_ref().is_some_and(|name| Some(name) == package_parts.first())
            }) {
                provides.retain(|id| id != "swbf2-unofficial-v13-patch");
            }
            let mut record = ModRecord {
                schema: MOD_RECORD_SCHEMA,
                id: mod_id.clone(),
                name: name.clone(),
                version: if mixed.is_some() {
                    "Mixed releases".into()
                } else if !package_parts.is_empty() {
                    release.as_ref().map_or_else(|| "Unversioned installer".into(), |v| format!("Release {v}"))
                } else {
                    meta.version.clone().unwrap_or_default()
                },
                authors: meta.authors.clone(),
                game: unpacked.game,
                kinds: unpacked.kinds.clone(),
                source_url: meta.source_url.clone(),
                page_url: meta.page_url.clone(),
                archive_sha256: single.clone(),
                archive_bytes: parts.iter().map(|p| p.bytes).sum(),
                licence: meta.licence.clone(),
                description: meta.description.clone().unwrap_or_default(),
                addon_dirs: unpacked.addon_dirs.clone(),
                data_roots: unpacked.data_roots.clone(),
                missions: Vec::new(),
                replaces: unpacked.replaces.clone(),
                problems: Vec::new(),
                requires: meta.requires.clone(),
                provides,
                prepared_hash: None,
                content_sha256: None,
                prepared_generation: None,
                prepared_bytes: 0.0,
                prepared_stale: false,
                kept_prepared: None,
                local_picture: None,
                installed_at: Some(iso_timestamp(SystemTime::now())),
                options: options::detect_mod_options(&source, unpacked.game)?,
                package_version: release.clone().filter(|_| mixed.is_none()),
                parts,
                package_parts: package_parts.clone(),
            };
            let notes = mixed.or_else(|| parts_note(&record.missing_parts()))
                .into_iter()
                .chain(kept_from_installed.clone());
            for note in inspection.warnings.iter().chain(&unpacked.warnings).cloned().chain(notes) {
                if !record.problems.contains(&note) {
                    record.problems.push(note);
                }
            }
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
        let complete = record.missing_parts().is_empty() && !record.problems.iter().any(|p| p.starts_with(PARTS_FROM_RELEASES));
        self.place_install(&staging, record, complete, total, started, cancel, on_progress)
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
        on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        let mut tools_finished = false;
        let result = {
            let mut on_progress = on_progress;
            self.prepare_and_land(mod_id, cancel, &mut on_progress, &mut tools_finished)
        };
        // What goes wrong after the tools is the record's to say too.
        if let Some(err) = result.as_ref().err().filter(|err| tools_finished && *err != CANCELLED_MSG) {
            let mod_dir = self.mods_dir.join(mod_id);
            if let Ok(mut record) = read_mod_record(&mod_dir) {
                record.problems.retain(|p| !p.starts_with(PREPARATION_FAILED));
                record.problems.push(format!("{PREPARATION_FAILED}{err}"));
                let _ = write_mod_record(&mod_dir, &record);
            }
        }
        result
    }

    /// [`ModContext::prepare_mod`]; `tools_finished` once the tools are done and only their result is left to take in.
    fn prepare_and_land(
        &self,
        mod_id: &str,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
        tools_finished: &mut bool,
    ) -> Result<InstalledMod, String> {
        validate_mod_id(mod_id)?;
        let mod_dir = self.mods_dir.join(mod_id);
        let mut record = read_mod_record(&mod_dir)?;
        // Manual retries and server preparation must enforce the same rule
        // as automatic preparation, even for records made before the warning.
        refresh_package_notes(&mut record);
        if let Some(conflict) = record.problems.iter().find(|p| p.starts_with(PARTS_FROM_RELEASES)) {
            return Err(conflict.clone());
        }
        let family = record.game;
        let source_dir = mod_dir.join("source");
        let missing_source = |record: &mut ModRecord, path: &str| -> Result<InstalledMod, String> {
            let error = format!("{path} is missing from {}. Reinstall the mod to restore the file.", record.name);
            record.problems.retain(|p| !p.starts_with(PREPARATION_FAILED));
            record.problems.push(format!("{PREPARATION_FAILED}{error}"));
            write_mod_record(&mod_dir, record)?;
            Err(error)
        };
        for dir in &record.addon_dirs {
            let present = fs::read_dir(source_dir.join(dir)).is_ok_and(|entries| entries.flatten().any(|entry| {
                entry.file_name().to_str().is_some_and(|s| s.eq_ignore_ascii_case("addme.script")) && entry.path().is_file()
            }));
            if !present {
                let script = format!("{dir}/addme.script");
                return missing_source(&mut record, &script);
            }
        }
        // Only add-ons with their own game data need a full library linked into
        // the result. A companion addme script can ship alongside a replacement shell.
        let has_addons = record.addon_dirs.iter().any(|dir| detect::addon_has_game_files(&source_dir, dir));
        let has_replaces = detect::has_preparable_replacements(&record.replaces, family);
        // The Shader Patch's settings: their effects are prepared as the mod's post effects.
        let shader_patch = match family {
            GameFamily::Swbf2 => prepare::shader_patch_settings(&mod_dir.join("source")),
            GameFamily::Swbf1 => None,
        };
        if !has_addons && !has_replaces && shader_patch.is_none() {
            if !record.addon_dirs.is_empty() {
                return Err(detect::SCRIPT_ONLY_NOT_YET.to_string());
            }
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
            GameFamily::Swbf2 => (swbf2_tree::identify_install(game)?.root, self.swbf2_library()?),
        };
        self.check_room(self.prepare_needs(&record), 0.0, "choose PREPARE again")?;
        let generation = self.current_generation(family);
        let prepared_root = mod_dir.join("prepared");
        let finished = prepared_root.join(generation.to_string());
        let work = prepared_root.join(format!("{generation}.work"));
        // The tools write the mod's own files where a content root keeps its game's.
        let output = bfe_content::layout::family_dir(&work, family);
        fs::create_dir_all(&output).map_err(|e| format!("Failed creating {}: {e}", output.display()))?;
        // What the tools are told lies beside the work folder: a 2004 work folder is the content
        // root itself, whose every file the tools list as the mod's.
        let [replaces_input, options_input] = TOOL_INPUT_FILES.map(|name| {
            let _ = crate::busy::remove_file(&work.join(name));
            prepared_root.join(format!("{generation}{name}"))
        });

        let is_win = toolchain.platform == "win32" || toolchain.platform == "windows";
        let addons: Vec<String> = record
            .addon_dirs
            .iter()
            .map(|dir| mod_dir.join("source").join(dir).to_string_lossy().into_owned())
            .collect();
        let previous_generation = record.prepared_generation;
        let mut candidate = record.clone();
        candidate.options = options::detect_mod_options(&source_dir, family)?;
        let replaces_file = if has_replaces {
            let mut sources = detect::resolve_replacement_sources(&source_dir, &record.addon_dirs, &record.data_roots)?;
            if let Some(missing) = record.replaces.iter().find(|r| !sources.contains_key(&r.target)) {
                let target = missing.target.clone();
                return missing_source(&mut record, &target);
            }
            // Check the recorded sources first. A later part may replace a
            // missing target, but the original install still needs repairing.
            if detect::recover_expanded_parts(&source_dir, &mut candidate)? {
                sources = detect::resolve_replacement_sources(&source_dir, &candidate.addon_dirs, &candidate.data_roots)?;
            }
            prepare::write_replaces_map(&replaces_input, &sources)?;
            Some(replaces_input)
        } else {
            None
        };
        let options_file = if !candidate.options.is_empty() {
            options::write_options_spec(&options_input, &source_dir, &record.id, &candidate.options)?;
            Some(options_input)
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
        for key in ["BFE_PREPARE_LOCK", "BFE_SKIP_ADDONS", "BFE_MOD_ADDONS", "BFE_MOD_REPLACES", "BFE_MOD_OPTIONS", "BFE_INTERFACE_ADDON_DIR", "BFE_MOD_SHADER_PATCH", "BFE_MOD_NAME"] {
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
        if let Some(file) = &options_file {
            env.insert("BFE_MOD_OPTIONS".into(), file.to_string_lossy().into_owned());
        }
        if let Some(file) = &shader_patch {
            env.insert("BFE_MOD_SHADER_PATCH".into(), file.to_string_lossy().into_owned());
            // The look names its mod, so a battle's log says whose look it draws.
            env.insert("BFE_MOD_NAME".into(), record.name.clone());
        }
        let jobs = std::thread::available_parallelism().map_or(1, usize::from);
        let mut cmd = std::process::Command::new(&paths.python);
        cmd.arg("-u").arg(&paths.script).arg("--mod").arg("--jobs").arg(jobs.to_string()).env_clear().envs(&env);

        if !self.enhanced_sound {
            cmd.arg("--no-enhanced-sound");
        }

        let mut progress = prepare::RunProgress::default();
        on_progress(&prepare::report(mod_id, &progress, Instant::now()));
        let ran = prepare::run_tools(cmd, cancel, |line| {
            if progress.line(line, Instant::now()) {
                on_progress(&prepare::report(mod_id, &progress, Instant::now()));
            }
        });
        // The tools' reasons ride with their headline, one per line, so the screen and the
        // record can show why nothing could be prepared (the full list stays in the receipt).
        let detailed_error = |headline: String| -> String {
            if progress.busy {
                return headline;
            }
            let mut all: Vec<String> = progress.problems.clone();
            if let Ok((_, _, receipt_problems, _)) = prepare::read_receipt(&output) {
                for problem in receipt_problems {
                    let problem = problem.trim().to_string();
                    if !problem.is_empty() && problem != headline && !all.contains(&problem) {
                        all.push(problem);
                    }
                }
            }
            if all.is_empty() { headline } else { format!("{headline}\n{}", all.join("\n")) }
        };
        let outcome = ran.and_then(|(status, tail)| {
            let reported_error = || progress.error.clone().or_else(|| progress.failures.first().cloned()).map(detailed_error);
            if !status.success() {
                return Err(reported_error().unwrap_or_else(|| match tail.last() {
                    Some(line) => format!("The preparation tools stopped ({status}). {line}"),
                    None => format!("The preparation tools stopped ({status})."),
                }));
            }
            // An optional asset warning can be the last line of a successful run.
            // Report the receipt error that actually blocks activation.
            if !prepare::read_receipt(&output)?.0 {
                return Err(reported_error().unwrap_or_else(|| "The preparation record is incomplete.".into()));
            }
            options::apply_prepared_options(&mut candidate.options, &output)?;
            // Validate the new preparation, even if the previous install is still on disk.
            candidate.prepared_generation = Some(generation);
            validate_prepared(&candidate, &work)
        });
        if let Err(err) = outcome {
            let (phase, label) = if err == CANCELLED_MSG {
                (ModInstallPhase::Cancelled, "Cancelled")
            } else if progress.busy {
                // The other run can still finish this mod: a failure on its record would keep
                // MODS from picking the finished files up.
                (ModInstallPhase::Failed, "Preparation failed")
            } else {
                record.problems.retain(|p| !p.starts_with(PREPARATION_FAILED));
                record.problems.push(format!("{PREPARATION_FAILED}{err}"));
                write_mod_record(&mod_dir, &record)?;
                (ModInstallPhase::Failed, "Preparation failed")
            };
            let mut report = ModInstallProgress::new(mod_id, phase, label, &err);
            // The tools' own marker, from their event or their record: never the wording.
            report.nothing_to_prepare = progress.nothing_to_prepare
                || prepare::read_receipt(&output).map(|receipt| receipt.3).unwrap_or(false);
            on_progress(&report);
            return Err(err);
        }
        if let Some(file) = &replaces_file {
            let _ = crate::busy::remove_file(file);
        }
        if let Some(file) = &options_file {
            let _ = crate::busy::remove_file(file);
        }
        *tools_finished = true;
        let mut record = candidate;

        // The mod's own files make its record; an add-on map root then links the library's
        // other files in so its missions play directly from it, while a pure replacement mod
        // keeps only its own delta files for ordered overlay composition.
        record.problems.retain(|p| !p.starts_with(PREPARATION_FAILED));
        // The last finished run's notes go with it: only this run's notes (added by
        // prepared_record next) and the notes from inspecting the package stay.
        if let Some(old_generation) = previous_generation {
            let old_output =
                bfe_content::layout::family_dir(&prepared_root.join(old_generation.to_string()), record.game);
            if let Ok((_, _, old_problems, _)) = prepare::read_receipt(&old_output) {
                record.problems.retain(|p| !old_problems.contains(p));
            }
        }
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        // The files the mod plays with, so a server and a player match on them however each
        // installed it: from an archive or a folder, wrapped or not, under any id.
        record.content_sha256 = None;
        let mut checking = |label, done: usize, total: usize| {
            let mut report = ModInstallProgress::new(mod_id, ModInstallPhase::Finishing, label, "");
            if total != 0 {
                report.fraction = done as f32 / total as f32;
                report.detail = format!("{done} of {total} files");
            }
            on_progress(&report);
        };
        if source_dir.is_dir() {
            record.content_sha256 = Some(prepare::source_digest_with_progress(
                &source_dir, &record.addon_dirs, &record.data_roots, cancel,
                |done, total| checking("Checking the mod's files", done, total),
            )?);
        }
        let record = prepare::prepared_record(record, &output, generation, cancel, |done, total| {
            checking("Checking prepared files", done, total);
        })?;
        if has_addons {
            on_progress(&ModInstallProgress::new(mod_id, ModInstallPhase::Finishing, "Linking the game's files", ""));
            prepare::fill_from_library(&output, &base, family, &record.missions, cancel)?;
            if family == GameFamily::Swbf2 {
                // A 2004 root's menu catalog and sound index are written by its tools.
                prepare::write_root_missions(&output, &record.missions)?;
                prepare::write_root_loading(&output, &record.missions)?;
            }
        }
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        // Keep the previous generation until the new files and their record have both landed.
        validate_prepared(&record, &work)?;
        let aside = prepared_root.join(format!(".previous-{}", random_hex_suffix()));
        if finished.exists() {
            crate::busy::rename(&finished, &aside).map_err(|e| format!("Failed replacing {}: {e}", finished.display()))?;
        }
        if let Err(error) = crate::busy::rename(&work, &finished) {
            if aside.exists() {
                crate::busy::rename(&aside, &finished).map_err(|e| format!("Failed restoring {}: {e}", finished.display()))?;
            }
            return Err(format!("Failed finishing {}: {error}", finished.display()));
        }
        if let Err(error) = write_mod_record(&mod_dir, &record) {
            crate::busy::rename(&finished, &work).map_err(|e| format!("Failed rolling back {}: {e}", finished.display()))?;
            if aside.exists() {
                crate::busy::rename(&aside, &finished).map_err(|e| format!("Failed restoring {}: {e}", finished.display()))?;
            }
            return Err(error);
        }
        for path in fs::read_dir(&prepared_root).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| *path != finished) {
            let _ = if path.is_dir() { crate::busy::remove_dir_all(&path) } else { crate::busy::remove_file(&path) };
        }
        prune_overlay_cache(&self.mods_dir, std::time::SystemTime::now());
        if let Some(check) = self.play_check.filter(|_| !record.replaces.is_empty()) {
            let mut report = |done, total| on_progress(&ModInstallProgress::online_check(mod_id, done, total));
            // A mod never measured is simply not a looks-only layer online; the install stands.
            if let Err(err) = check(&self.mods_dir, &self.content_root, &record, &mut report) {
                eprintln!("Mod {mod_id}: play check failed: {err}");
            }
        }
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

    /// The mods that are on and only need preparing again from their kept files, with nothing for the
    /// player to decide or fetch, the smallest first: a 2005 mod of another generation (every 2005
    /// mod waits for it), one whose prepared files are damaged, and one whose preparation once
    /// finished but never landed (previews 479 to 496 left every 2004 mod that replaces the game's
    /// files so, with no reason in its record). A mod whose record says why its preparation failed
    /// waits for the player, and with Classic only on nothing needs them.
    pub fn repairable(&self) -> Vec<String> {
        if self.toolchain.is_none() || self.classic_only() {
            return Vec::new();
        }
        self.repair_candidates(&self.list_installed().unwrap_or_default())
    }

    /// Initial repair candidates from the same checked list the player sees.
    pub fn repairs_among(&self, installed: &[InstalledMod]) -> Vec<String> {
        if self.toolchain.is_none() || self.classic_only() {
            return Vec::new();
        }
        self.repair_candidates(installed)
    }

    fn repair_candidates(&self, installed: &[InstalledMod]) -> Vec<String> {
        let prepared = self.prepared_games();
        let damaged = |p: &str| p.starts_with(DAMAGED_FILE) && p.ends_with(SKIPPED_FOR_NOW);
        let mut found: Vec<_> = installed.iter()
            .filter(|m| {
                let update = m.can_refresh_gameplay(&self.mods_dir);
                let mut failures = m.record.problems.iter().filter_map(|p| p.strip_prefix(PREPARATION_FAILED)).peekable();
                let to_repair = match m.record.prepared_generation {
                    Some(_) if m.record.needs_swbf2_refresh() || update => failures.peek().is_none(),
                    Some(_) => failures.peek().is_some() && failures.all(damaged),
                    None => failures.peek().is_none() && self.finished_but_never_landed(m),
                };
                m.enabled
                    && to_repair
                    && (m.needs_prepare() || update)
                    && m.release_conflict().is_none()
                    && m.missing_parts.is_empty()
                    && prepared[usize::from(m.record.game == GameFamily::Swbf2)]
                    && self.game_dirs.get(&m.record.game).is_some_and(|dir| dir.is_dir())
            })
            .collect();
        let size = |m: &InstalledMod| m.record.prepared_bytes.max(m.record.archive_bytes);
        found.sort_by(|a, b| size(a).total_cmp(&size(b)));
        found.into_iter().map(|m| m.record.id.clone()).collect()
    }

    /// Whether a work folder of the mod, of any generation, holds a finished preparation.
    fn finished_but_never_landed(&self, m: &InstalledMod) -> bool {
        fs::read_dir(m.dir.join("prepared")).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry.file_name().to_str().is_some_and(|name| name.ends_with(".work"))
                    && prepare::read_receipt(&bfe_content::layout::family_dir(&entry.path(), m.record.game)).is_ok_and(|receipt| receipt.0)
            })
        })
    }

    /// Effective option choices for `mod_id` in the active profile (defaults filled in).
    pub fn mod_options(&self, mod_id: &str) -> Result<BTreeMap<String, String>, String> {
        validate_mod_id(mod_id)?;
        // The options of the files that play (an earlier install's while an update waits).
        let record = read_mod_record(&self.mods_dir.join(mod_id))?.as_prepared();
        if record.options.is_empty() {
            return Ok(BTreeMap::new());
        }
        let state = self.load_state()?;
        let selected = state.for_profile(self.profile.as_deref()).options.get(mod_id);
        Ok(record.resolve_options(selected, true))
    }

    /// Sets one configurable option of an installed mod for the active profile.
    /// Choices equal to the group's default are omitted from `mods/state.json`.
    pub fn set_mod_option(
        &self,
        mod_id: &str,
        group_id: &str,
        choice_id: &str,
    ) -> Result<(), String> {
        validate_mod_id(mod_id)?;
        let record = read_mod_record(&self.mods_dir.join(mod_id))?.as_prepared();
        let group = record
            .options
            .iter()
            .find(|g| g.id == group_id)
            .ok_or_else(|| format!("Mod '{mod_id}' has no option '{group_id}'."))?;
        if !group.choices.iter().any(|c| c.id == choice_id) {
            return Err(format!(
                "Option '{group_id}' of mod '{mod_id}' has no choice '{choice_id}'."
            ));
        }
        let mut state = self.load_state()?;
        let profile = state.for_profile_mut(self.profile.as_deref());
        if choice_id == group.default {
            if let Some(entries) = profile.options.get_mut(mod_id) {
                entries.remove(group_id);
                if entries.is_empty() {
                    profile.options.remove(mod_id);
                }
            }
        } else {
            profile
                .options
                .entry(mod_id.to_string())
                .or_default()
                .insert(group_id.to_string(), choice_id.to_string());
        }
        self.save_state(&state)
    }

    /// Resets every configurable option of `mod_id` back to its default for the active profile.
    pub fn reset_mod_options(&self, mod_id: &str) -> Result<(), String> {
        validate_mod_id(mod_id)?;
        read_mod_record(&self.mods_dir.join(mod_id))?;
        let mut state = self.load_state()?;
        state
            .for_profile_mut(self.profile.as_deref())
            .options
            .remove(mod_id);
        self.save_state(&state)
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
        battle_content_root(&self.mods_dir, &self.content_root, family, map, None, self.profile.as_deref())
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

    /// A card picture fetched on an earlier visit, without the network.
    pub fn saved_picture(&self, url: &str) -> Option<PathBuf> {
        catalogue::saved_picture(&self.mods_dir, url, self.allow_loopback())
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
        self.download_catalogue_entry_inner(entry, dest, cancel, &mut on_progress)
    }

    fn download_catalogue_entry_inner(
        &self,
        entry: &CatalogueEntry,
        dest: &Path,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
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
                &mut *on_progress,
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
        self.install_from_catalogue_inner(entry, cancel, &mut on_progress)
    }

    fn install_from_catalogue_inner(
        &self,
        entry: &CatalogueEntry,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        validate_mod_id(&entry.id)?;
        let metadata = catalogue_metadata(entry);
        let first = entry.download_urls.first().cloned().unwrap_or_default();
        self.install_downloaded(&first, Some(metadata), cancel, on_progress, |dest, progress| {
            self.download_catalogue_entry_inner(entry, dest, cancel, progress)
        })
    }

    /// The files in `dir` (the player's Downloads folder) that are catalogue mods' page
    /// downloads, from the cached catalogue ([`catalogue::match_downloads`]): a few small
    /// parts of each file are read, nothing is run.
    pub fn match_downloads(&self, dir: &Path) -> Vec<catalogue::DownloadMatch> {
        catalogue::match_downloads(dir, &self.load_cached_catalogue())
    }

    /// Which cached catalogue mod the file at `path` is a page download of, if any
    /// ([`catalogue::match_download`]). The manager asks it of a file that has just arrived.
    pub fn match_download(&self, path: &Path) -> Option<catalogue::DownloadMatch> {
        catalogue::match_download(path, &self.load_cached_catalogue().mods)
    }

    /// Whether a page download (`found`) is a new release of a mod installed under its
    /// entry's id, to offer as an update of that mod: it says a release other than the one
    /// installed and came after the install (or the install's time is not known); or, when it
    /// says none (a zip whose parts cannot be read cheaply), it is not a file the mod was
    /// installed from and it came after the install. Releases are never ordered by their
    /// numbers, which follow no one format (the November 2026 parts say 231126, day first):
    /// the latest to arrive is the newest. The update sheet names both releases, and the update
    /// installs under the same id, so the player's choices for the mod stay.
    pub fn is_update(&self, found: &catalogue::DownloadMatch) -> bool {
        if validate_mod_id(&found.entry_id).is_err() {
            return false;
        }
        let Ok(mut record) = read_mod_record(&self.mods_dir.join(&found.entry_id)) else { return false };
        let missing = refresh_package_notes(&mut record);
        let came_after = |unknown: bool| match (download_arrived(&found.path).map(iso_timestamp), &record.installed_at) {
            (Some(arrived), Some(installed)) => arrived.as_str() >= installed.as_str(),
            _ => unknown,
        };
        let offers_missing = found.part.iter().chain(&found.parts_inside).any(|number| {
            record.package_parts.get(number.saturating_sub(1) as usize).is_some_and(|name| missing.contains(name))
        });
        if offers_missing || (!found.parts_inside.is_empty() && record.problems.iter().any(|p| p.starts_with(PARTS_FROM_RELEASES))) {
            return came_after(true);
        }
        match (&found.version, &record.package_version) {
            (Some(new), old) => old.as_ref() != Some(new) && came_after(true),
            (None, _) => {
                let name = found.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let installed_from = record.parts.iter().any(|p| {
                    p.file_name.eq_ignore_ascii_case(name) || p.inside.as_deref().is_some_and(|i| i.eq_ignore_ascii_case(name))
                });
                !installed_from && came_after(false)
            }
        }
    }

    /// Installs a file the player downloaded from a catalogue mod's page as that mod (its
    /// name, authors, page and `requires` from the entry). When the entry pins a SHA-256 the
    /// file must have it; the file itself is left where it is.
    ///
    /// A part of a mod published in several files installs with every other part found
    /// beside it, into the one mod ([`Self::install_parts`]).
    pub fn install_catalogue_file(
        &self,
        entry: &CatalogueEntry,
        path: &Path,
        cancel: &CancelToken,
        mut on_progress: impl FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        self.install_catalogue_file_inner(entry, path, cancel, &mut on_progress)
    }

    fn install_catalogue_file_inner(
        &self,
        entry: &CatalogueEntry,
        path: &Path,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        validate_mod_id(&entry.id)?;
        if let Some(files) = catalogue_parts_beside(entry, path) {
            return self.install_package_files(entry, &files, cancel, on_progress);
        }
        not_the_main_zip(entry)?;
        if let Some(pinned) = entry.sha256.as_deref() {
            let (_, sha) = check_download(path, &entry.id, cancel, on_progress)?;
            if !sha.eq_ignore_ascii_case(pinned) {
                return Err(format!(
                    "This file is not the one the catalogue lists for {}. Download it again from the mod's page.",
                    entry.name
                ));
            }
        }
        self.install_from_path_inner(path, Some(catalogue_metadata(entry)), cancel, on_progress)
    }

    /// What a file downloaded from a catalogue mod's page will install as: for a part of a
    /// mod published in several files, every part found beside it with the ones installed
    /// before, as one mod (the inspection names the parts still missing).
    pub fn inspect_catalogue_file(&self, entry: &CatalogueEntry, path: &Path) -> Result<ModInspection, String> {
        self.inspect_for_install(Some(entry), path, &CancelToken::new())
    }

    /// Check the download before confirmation, including a setup program inside an archive.
    pub fn inspect_for_install(
        &self, entry: Option<&CatalogueEntry>, path: &Path, cancel: &CancelToken,
    ) -> Result<ModInspection, String> {
        let prepared = self.prepared_games();
        let Some(entry) = entry else {
            return Ok(detect::inspect_with_cancel(path, prepared, cancel)?.0);
        };
        let Some(files) = catalogue_parts_beside(entry, path) else {
            not_the_main_zip(entry)?;
            let (mut inspection, _) = detect::inspect_with_cancel(path, prepared, cancel)?;
            settle_game(&mut inspection, Some(entry.game), prepared);
            return Ok(inspection);
        };
        let (mut layers, _) = catalogue_layers(entry, &files, cancel)?;
        let (kept, replaced) = kept_parts(&self.mods_dir.join(&entry.id), &mut layers, entry)?;
        let note = if replaced { kept_note(&kept) } else { None };
        let release = package_release(&layers, &kept);
        layers.extend(kept);
        arrange_parts(entry, &mut layers);
        let (mut inspection, _) = detect::inspect_layers(path, &layers, prepared)?;
        settle_game(&mut inspection, Some(entry.game), prepared);
        inspection.release = release;
        inspection.suggested_id = entry.id.clone();
        inspection.suggested_name = entry.name.clone();
        let names = entry.required_part_names();
        let missing = bfe_content::mods::missing_parts_of(&names, &inspection.parts);
        let issue = releases_note(&inspection.parts, &names).or_else(|| parts_note(&missing));
        inspection.warnings.extend(issue.into_iter().chain(note));
        Ok(inspection)
    }

    /// Identify a manually added package, a named single file or a verified copy of a pinned download.
    /// A size match only shortlists candidates. Never assign a dependency id by size alone.
    pub fn catalogue_part_entry(&self, path: &Path) -> Option<CatalogueEntry> {
        let mods = self.load_cached_catalogue().mods;
        let meta = fs::symlink_metadata(path).ok()?;
        if meta.is_dir() {
            let (id, _) = loose_package(path, &mods)?;
            return mods.into_iter().find(|e| e.id == id);
        }
        let size = meta.is_file().then_some(meta.len() as f64)?;
        let candidate = |entry: &CatalogueEntry| entry.parts.is_empty() && entry.sha256.is_some() && entry.size_bytes == size;
        if mods.iter().any(candidate) {
            let (_, sha) = hash_file(path).ok()?;
            if let Some(entry) = mods.iter().find(|e| candidate(e) && e.sha256.as_ref() == Some(&sha)) {
                return Some(entry.clone());
            }
        }
        let found = catalogue::match_download(path, &mods).filter(|m| m.by_name)?;
        let entry = mods.into_iter().find(|e| e.id == found.entry_id)?;
        let name = path.file_name()?.to_str()?;
        let listed = entry.sha256.is_none() && entry.file_names.iter().any(|n| catalogue::matches_file_name(name, n));
        (listed || !entry.parts.is_empty() || found.part.is_some() || !found.parts_inside.is_empty()).then_some(entry)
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
        self.install_from_url_inner(url, expected_sha256, max_bytes, metadata, cancel, &mut on_progress)
    }

    fn install_from_url_inner(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
        max_bytes: Option<f64>,
        metadata: Option<ModInstallMetadata>,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(&ModInstallProgress),
    ) -> Result<InstalledMod, String> {
        let clean = catalogue::validate_url(url, self.allow_loopback())?;
        let mut meta = metadata.unwrap_or_default();
        meta.source_url.get_or_insert_with(|| clean.clone());
        let id = meta.id.clone();
        self.install_downloaded(&clean, Some(meta), cancel, on_progress, |dest, progress| {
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
            .and_then(|archive| self.install_from_path_inner(&archive, metadata, cancel, on_progress));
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
                crate::busy::remove_file(&path).map_err(|e| format!("Failed removing {}: {e}", path.display()))?;
            }
            return Ok(());
        }
        self.write_state(state)
    }

    fn write_state(&self, state: &ModState) -> Result<(), String> {
        fs::create_dir_all(&self.mods_dir).map_err(|e| format!("Failed creating {}: {e}", self.mods_dir.display()))?;
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| format!("Failed writing the mod state: {e}"))?;
        write_atomic(&self.mods_dir, MOD_STATE_FILE, &bytes)
    }
}

/// What an install from a catalogue entry records: the entry's id, credit, addresses, licence,
/// description, `requires` and `provides`.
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
        provides: entry.provides.clone(),
        game: Some(entry.game),
    }
}

/// The game of a mod whose files do not say it: the one the player chose (or the catalogue
/// says), `chosen`, whose library must then be prepared (`prepared`: `[2004, 2005]`).
fn settle_game(inspection: &mut ModInspection, chosen: Option<GameFamily>, prepared: [bool; 2]) {
    let Some(game) = chosen.filter(|_| inspection.game_unknown) else { return };
    inspection.game = game;
    inspection.game_unknown = false;
    inspection.warnings.retain(|w| w != detect::GAME_UNKNOWN_NOTE);
    inspection.needs_game_prepared = !prepared[usize::from(game == GameFamily::Swbf2)];
}

/// Moves the prepared files of the install being replaced (moved aside to `old_dir`) into the
/// new one (`staging`), so an update never leaves the player without a working mod before its
/// own preparation succeeds: the new record keeps what those files are (`prepared_generation`,
/// `prepared_hash`, `prepared_bytes`, `missions`, and what they replace and offer in
/// `kept_prepared`), marked `prepared_stale`. Nothing is carried
/// when the new install is for the other game or has nothing to prepare. Returns the folder
/// name carried (below `prepared/`).
fn carry_prepared(old_dir: &Path, staging: &Path, record: &mut ModRecord) -> Option<String> {
    let old = read_mod_record(old_dir).ok()?;
    let played = old.clone().as_prepared();
    let generation = old.prepared_generation?;
    let name = generation.to_string();
    let from = old_dir.join("prepared").join(&name);
    if old.game != record.game || !is_preparable(record) || !from.is_dir() {
        return None;
    }
    fs::create_dir_all(staging.join("prepared")).ok()?;
    fs::rename(&from, staging.join("prepared").join(&name)).ok()?;
    record.prepared_generation = Some(generation);
    record.prepared_hash = old.prepared_hash;
    record.prepared_bytes = old.prepared_bytes;
    record.missions = old.missions;
    record.prepared_stale = true;
    record.kept_prepared = Some(KeptPrepared {
        replaces: played.replaces,
        options: played.options,
        addon_dirs: Some(played.addon_dirs),
        kinds: Some(played.kinds),
        provides: Some(played.provides),
    });
    if record.local_picture.is_none() {
        record.local_picture = old.local_picture.filter(|rel| staging.join("prepared").join(&name).join(rel).is_file());
    }
    if write_mod_record(staging, record).is_err() {
        let _ = fs::rename(staging.join("prepared").join(&name), &from);
        return None;
    }
    Some(name)
}

/// A download of a catalogue package: the part it was found as, and the identities of the
/// parts it is or holds as far as its names tell ([`catalogue::part_keys`]). One whose parts
/// are all given before it is not opened.
struct PackageFile {
    path: PathBuf,
    part: Option<u32>,
    keys: Vec<String>,
}

/// When a download arrived where it is ([`ModContext::is_update`]): the later of when the file
/// was made there and when it was last written, as a file unpacked or copied into a folder
/// can keep the older time it was written elsewhere.
pub fn download_arrived(path: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(path).ok()?;
    let written = meta.modified().ok();
    meta.created().ok().max(written)
}

/// An explicitly selected folder containing a launcher and its loose part archives.
/// Require a flat package, a real launcher and parts of one mod. Keep the parts as
/// separate downloads so their pins, version checks and normal extraction still apply.
fn loose_package(dir: &Path, entries: &[CatalogueEntry]) -> Option<(String, Vec<PackageFile>)> {
    let mut launcher = None;
    let mut parts = Vec::new();
    for (index, item) in fs::read_dir(dir).ok()?.enumerate() {
        let item = item.ok()?;
        if index >= 64 || !item.file_type().ok()?.is_file() {
            return None;
        }
        let path = item.path();
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "exe" if launcher.is_none() && identify::read(&path).kind == identify::SaidKind::Launcher => {
                launcher = Some(catalogue::match_download(&path, entries)?.entry_id);
            }
            "bin" if identify::read(&path).kind == identify::SaidKind::Part => {
                parts.push(catalogue::match_download(&path, entries)?);
            }
            "txt" | "html" | "htm" | "pdf" | "md" => {}
            _ => return None,
        }
    }
    let id = launcher?;
    let entry = entries.iter().find(|e| e.id == id)?;
    if entry.parts.is_empty() || entry.sha256.is_some() || parts.is_empty() || parts.len() > 16
        || parts.iter().any(|p| !p.by_name || p.entry_id != id)
        || parts.iter().filter_map(|p| p.version.as_ref()).collect::<BTreeSet<_>>().len() > 1 {
        return None;
    }
    parts.sort_by(|a, b| a.path.cmp(&b.path));
    let files = parts.into_iter().map(|m| PackageFile { path: m.path, part: m.part, keys: m.keys }).collect();
    Some((id, files))
}

/// For a download of a catalogue mod published in several files (or of a package whose parts
/// say which they are), that download and the mod's other downloads in the same folder whose
/// parts are known, the chosen one first ([`catalogue::match_download`]): the latest release to
/// arrive first (a release arrives with the latest of its files, a download that says none on
/// its own), and never one of another release than the chosen download's when both say theirs.
/// `None` for any other file (it installs by itself).
fn catalogue_parts_beside(entry: &CatalogueEntry, path: &Path) -> Option<Vec<PackageFile>> {
    let entries = std::slice::from_ref(entry);
    if fs::symlink_metadata(path).ok()?.is_dir() {
        return loose_package(path, entries).map(|(_, files)| files);
    }
    let chosen = catalogue::match_download(path, entries).filter(|m| m.by_name)?;
    if entry.parts.is_empty() && chosen.part.is_none() && chosen.parts_inside.is_empty() {
        return None;
    }
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut beside: Vec<(catalogue::DownloadMatch, Option<SystemTime>)> = fs::read_dir(dir)
        .map(|read| {
            read.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name() != path.file_name())
                .filter_map(|p| catalogue::match_download(&p, entries))
                .filter(|m| m.by_name && !m.keys.is_empty())
                .filter(|m| match (&chosen.version, &m.version) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                })
                .map(|m| {
                    let arrived = download_arrived(&m.path);
                    (m, arrived)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut release_arrived: BTreeMap<String, SystemTime> = BTreeMap::new();
    for (m, arrived) in &beside {
        if let (Some(release), Some(arrived)) = (&m.version, arrived) {
            let latest = release_arrived.entry(release.clone()).or_insert(*arrived);
            *latest = (*latest).max(*arrived);
        }
    }
    let release_time = |m: &catalogue::DownloadMatch, own: &Option<SystemTime>| {
        m.version.as_ref().and_then(|release| release_arrived.get(release).copied()).or(*own)
    };
    // Prefer a complete main download or complete loose release over an
    // unrelated loose part that happened to arrive later beside the add-on.
    let required: Vec<u32> = entry.parts.iter().enumerate().filter(|(_, p)| !p.optional).map(|(i, _)| i as u32 + 1).collect();
    let mut versions: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for (m, _) in &beside {
        if let (Some(version), Some(part)) = (&m.version, m.part) {
            versions.entry(version.clone()).or_default().insert(part);
        }
    }
    let complete = |m: &catalogue::DownloadMatch| !required.is_empty() && (required.iter().all(|p| m.parts_inside.contains(p))
        || m.version.as_ref().and_then(|v| versions.get(v)).is_some_and(|parts| required.iter().all(|p| parts.contains(p))));
    beside.sort_by(|(a, a_time), (b, b_time)| {
        complete(b).cmp(&complete(a)).then_with(|| release_time(b, b_time).cmp(&release_time(a, a_time)))
            .then_with(|| b_time.cmp(a_time)).then_with(|| a.path.cmp(&b.path))
    });
    let file = |m: catalogue::DownloadMatch| PackageFile { path: m.path, part: m.part, keys: m.keys };
    // A launcher has no payload. Use its companion parts, just as when the whole
    // enclosing ZIP is chosen. A lone launcher still gives the missing-parts error.
    let launcher = !beside.is_empty() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && identify::read(path).kind == identify::SaidKind::Launcher;
    let mut files = if launcher { Vec::new() } else { vec![file(chosen)] };
    files.extend(beside.into_iter().map(|(m, _)| file(m)));
    Some(files)
}

/// Refuses a file that is not `entry`'s when all its required parts come in one ZIP, so another
/// mod never installs under its name.
fn not_the_main_zip(entry: &CatalogueEntry) -> Result<(), String> {
    entry.main_zip().map_or(Ok(()), |(main, _)| {
        Err(format!("This doesn't match {}. In ADD A MOD, select the complete {main}, still zipped.", entry.name))
    })
}

/// The release an install of a package's layers is of: the first one the given layers say (in
/// the order given, the player's chosen download first), else the first one the installed
/// layers kept with them say.
fn package_release(given: &[package::Layer], kept: &[package::Layer]) -> Option<String> {
    given.iter().chain(kept).find_map(|l| l.part.version.clone())
}

/// The part number a package gives its part (its title, else its file's name).
fn own_number(part: &ModPart) -> Option<u32> {
    installer::part_number(&part.title).or_else(|| installer::part_number(&part.file_name))
}

/// A part's identities ([`catalogue::part_keys`]); a part that has none (a plain part the
/// catalogue does not know) is known by its number.
fn layer_keys(part: &ModPart) -> Vec<String> {
    let keys = catalogue::part_keys(own_number(part), part.archive.as_deref(), part.listed_as.as_deref());
    if keys.is_empty() {
        vec![format!("number {}", part.part)]
    } else {
        keys
    }
}

/// The layers of a catalogue package's downloads (`files`, the one the player chose first)
/// and the SHA-256 each download must have when pinned. Each layer gets the name of the
/// catalogue part that knows it (by a listed name, its archive's name, its title's words, a
/// pattern; else its download's, when that is listed as a part its package does not number)
/// and a first number: the part number its title or name gives, else that catalogue part's
/// place, else its download's part, else the next after the catalogue's parts, so a part the
/// catalogue does not list still installs. A part two downloads both give (one of its
/// identities) is taken from the first, and a download whose known parts are all given before
/// it is not opened. The numbers are then laid out in package order (`arrange_parts`).
fn catalogue_layers(
    entry: &CatalogueEntry,
    files: &[PackageFile],
    cancel: &CancelToken,
) -> Result<(Vec<package::Layer>, BTreeMap<PathBuf, String>), String> {
    let count = u32::try_from(entry.parts.len()).unwrap_or(0);
    let mut layers: Vec<package::Layer> = Vec::new();
    let mut pins = BTreeMap::new();
    for PackageFile { path, part: hint, keys } in files {
        let given: BTreeSet<String> = layers.iter().flat_map(|l| layer_keys(&l.part)).collect();
        if !layers.is_empty() && !keys.is_empty() && keys.iter().all(|k| given.contains(k)) {
            continue;
        }
        let first = hint.unwrap_or(1);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        // Diagnose the file that failed, which can be a neighbouring add-on.
        // A name pattern alone must not turn an ordinary mod into this package.
        let problem = |reason: String| {
            let Some((main, _)) = entry.main_zip().filter(|_| reason != CANCELLED_MSG) else { return reason };
            // A future numbered part can share the optional add-on's position.
            let said = identify::read(path);
            let addon = entry.part_known_as(name, said.title.as_deref(), said.archive.as_deref())
                .and_then(|n| entry.parts.get(n as usize - 1)).filter(|p| p.optional);
            if let Some(extra) = addon.and_then(|p| p.file_names.first()) {
                format!("{name}: {reason} Replace this add-on with a complete {extra} beside {main}, then select the main ZIP.")
            } else {
                format!("{name}: {reason} In ADD A MOD, select the complete {main} by itself, still zipped.")
            }
        };
        let found = match package::open_layers(path, first, cancel).map_err(problem)? {
            Some(found) => found,
            None if entry.main_zip().is_some() => return Err(problem("No package installers or parts found.".into())),
            None => vec![package::plain_layer(path, first)?],
        };
        let download_listed = entry.listed_name(name, None, None);
        let taken: BTreeSet<u32> = layers.iter().map(|l| l.part.part).collect();
        let mut numbered = Vec::new();
        for mut layer in found {
            let own = own_number(&layer.part);
            let known = entry.part_known_as(&layer.part.file_name, Some(&layer.part.title), layer.part.archive.as_deref());
            if entry.main_zip().is_some() {
                // open_layers also opens ordinary nested archives. A matching outer name and
                // "Part 1.zip" inside it are not evidence of a part of the listed package.
                let part = &layer.part;
                let described = layer.has_embedded_title || part.archive.is_some() || part.version.is_some();
                let listed = (layer.is_installer() || described) && entry.part_of(&part.file_name).is_some();
                let identified = entry.identify.as_ref().is_some_and(|id| {
                    (layer.has_embedded_title && id.titles.iter().chain(&id.products).any(|t| identify::says_words(&part.title, t)))
                        || part.archive.as_ref().is_some_and(|a| id.archives.iter().any(|n| n.eq_ignore_ascii_case(a)))
                });
                if !listed && !identified {
                    return Err(problem(format!("{} is not a recognized part of {}.", part.file_name, entry.name)));
                }
            }
            layer.part.listed_as =
                known.and_then(|n| entry.part_name(n)).map(str::to_string).or_else(|| own.is_none().then(|| download_listed.clone()).flatten());
            numbered.push((own.or(known).or(*hint), layer));
        }
        let mut next = numbered.iter().filter_map(|(n, _)| *n).chain(taken.iter().copied()).fold(count, u32::max);
        for (number, mut layer) in numbered {
            layer.part.part = number.unwrap_or_else(|| {
                next = next.saturating_add(1);
                next
            });
            if !layer_keys(&layer.part).iter().any(|k| given.contains(k)) {
                layers.push(layer);
            }
        }
        // A pin is the listed file's: a release known by what it says is not that file.
        let pinned = match entry.part_of(name) {
            Some(n) => usize::try_from(n).ok().and_then(|n| entry.parts.get(n.wrapping_sub(1))).and_then(|p| p.sha256.clone()),
            None if entry.identify.is_none() || entry.file_names.iter().any(|n| catalogue::matches_file_name(name, n)) => entry.sha256.clone(),
            None => None,
        };
        if let Some(sha) = pinned {
            pins.insert(path.clone(), sha);
        }
    }
    arrange_parts(entry, &mut layers);
    Ok((layers, pins))
}

/// The parts installed before in `mod_dir` that `new_layers` do not replace, as layers read from
/// the mod's own kept folders, and whether any installed part is replaced. A new part replaces
/// an installed one when they share an identity ([`catalogue::part_keys`]): the same part
/// number from their package, the same archive, or, for an add-on its package does not number,
/// the same catalogue part. A new part the catalogue does not know takes the catalogue name of
/// the part it replaces; an installed part recorded without one gets it from `entry`.
fn kept_parts(
    mod_dir: &Path,
    new_layers: &mut [package::Layer],
    entry: &CatalogueEntry,
) -> Result<(Vec<package::Layer>, bool), String> {
    let Ok(old) = read_mod_record(mod_dir) else { return Ok((Vec::new(), false)) };
    let mut kept = Vec::new();
    let mut replaced = false;
    for installed in &old.parts {
        let mut part = installed.clone();
        if part.listed_as.is_none() {
            part.listed_as = entry.listed_name(&part.file_name, Some(&part.title), part.archive.as_deref());
        }
        let keys = layer_keys(&part);
        let mut replacing = false;
        for layer in new_layers.iter_mut().filter(|l| layer_keys(&l.part).iter().any(|k| keys.contains(k))) {
            replacing = true;
            if layer.part.listed_as.is_none() {
                layer.part.listed_as.clone_from(&part.listed_as);
            }
        }
        if replacing {
            replaced = true;
            continue;
        }
        let dir = mod_dir.join("parts").join(format!("{}-{}", installed.part, installed.order));
        if !dir.is_dir() {
            let addon = entry.parts.iter().find(|p| p.optional && part.listed_as.as_ref() == Some(&p.name));
            if let (Some((main, _)), Some(addon)) = (entry.main_zip(), addon.filter(|p| !p.file_names.is_empty())) {
                return Err(format!(
                    "Missing installed part {}. The main ZIP keeps installed add-ons. Put {} beside {main} and select the main ZIP again.",
                    addon.name, addon.file_names[0]
                ));
            }
            return Err(format!("Missing installed part {}. Add it again with this update.", part.file_name));
        }
        kept.push(package::installed_layer(part, &dir)?);
    }
    Ok((kept, replaced))
}

/// The note an update carries for the installed parts it kept.
fn kept_note(kept: &[package::Layer]) -> Option<String> {
    let mut names: Vec<&str> = Vec::new();
    for layer in kept {
        let name = layer.part.listed_as.as_deref().unwrap_or(&layer.part.title);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    (!names.is_empty()).then(|| format!("Kept from your installed copy: {}.", names.join(", ")))
}

/// Numbers a package's layers (with the installed parts kept) in package order: at the part
/// number its package gives a part, else at the place of the catalogue part it is listed as,
/// else at the number it had. At one place a part its package numbers comes before an add-on,
/// and a part whose place is taken goes after the one taking it, so an add-on listed fourth
/// follows a package's own part 4 instead of sharing its number. The layers of one part keep
/// their order.
fn arrange_parts(entry: &CatalogueEntry, layers: &mut [package::Layer]) {
    let place = |part: &ModPart| {
        own_number(part)
            .or_else(|| {
                let name = part.listed_as.as_deref()?;
                let index = entry.parts.iter().position(|p| p.name == name)?;
                u32::try_from(index + 1).ok()
            })
            .unwrap_or(part.part)
    };
    let primary = |part: &ModPart| layer_keys(part).swap_remove(0);
    layers.sort_by_cached_key(|l| (place(&l.part), own_number(&l.part).is_none(), primary(&l.part), l.part.part, l.part.order));
    let mut last: Option<(String, u32, u32)> = None;
    for layer in layers.iter_mut() {
        let key = primary(&layer.part);
        let at = place(&layer.part).max(1);
        let (number, order) = match &last {
            Some((k, n, o)) if *k == key => (*n, o.saturating_add(1)),
            Some((_, n, _)) => (at.max(n.saturating_add(1)), 1),
            None => (at, 1),
        };
        layer.part.part = number;
        layer.part.order = order;
        last = Some((key, number, order));
    }
}

/// Earlier installers could count an optional add-on as required or report its
/// separate version as a mixed release. Only migrate an exact catalogue list.
fn refresh_package_notes(record: &mut ModRecord) -> Vec<String> {
    if !record.package_parts.is_empty() {
        if let Some(entry) = bundled_catalogue().mods.iter().find(|entry| {
            entry.id == record.id && entry.parts.iter().any(|p| p.optional)
                && entry.parts.iter().map(|p| &p.name).eq(&record.package_parts)
        }) {
            record.package_parts = entry.required_part_names();
        }
    }
    let missing = record.missing_parts();
    record.problems.retain(|note| !note.starts_with(PARTS_STILL_TO_ADD) && !note.starts_with(PARTS_FROM_RELEASES));
    if let Some(note) = releases_note(&record.parts, &record.package_parts).or_else(|| parts_note(&missing)) {
        record.problems.insert(0, note);
    }
    missing
}

/// The note a mod published in several files carries while parts are missing.
fn parts_note(missing: &[String]) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "{PARTS_STILL_TO_ADD}{}. Choose PREPARE to try the parts you already have.",
        missing.join(", ")
    ))
}

/// The note a package carries while its parts come from different releases.
fn releases_note(parts: &[ModPart], required: &[String]) -> Option<String> {
    // A separately named add-on can have no release at all. Numbered
    // main installers, including earlier self-extractors, must agree.
    let main = |p: &&ModPart| (p.version.is_some() || own_number(p).is_some() || p.archive.is_some())
        && (required.is_empty() || match p.listed_as.as_ref() {
        Some(name) => required.contains(name),
        None => required.get(p.part.saturating_sub(1) as usize).is_some_and(|name| !name.is_empty()),
    });
    let versions: BTreeSet<Option<&str>> = parts.iter().filter(main).map(|p| p.version.as_deref()).collect();
    (versions.len() > 1).then(|| {
        let detail = parts.iter().filter(main).map(|p| {
            format!("{} ({})", p.file_name, p.version.as_deref().unwrap_or("unversioned"))
        }).collect::<Vec<_>>().join(", ");
        format!("{PARTS_FROM_RELEASES}. {detail}. Add matching main parts before preparing.")
    })
}

/// How a record's entry starts when the mod's preparation failed.
const PREPARATION_FAILED: &str = "Preparation: ";
/// Ends what listing the mods finds wrong with prepared files; a record never holds it.
const SKIPPED_FOR_NOW: &str = " This mod is skipped until prepared again.";
/// How a package's note starts while parts of it are still to add.
const PARTS_STILL_TO_ADD: &str = "Still to add from the mod's page: ";
/// How a package's note starts while its parts come from different releases.
const PARTS_FROM_RELEASES: &str = "Its parts come from different releases of the package";

/// A generic request to add missing parts. A catalogue can give more specific instructions.
pub fn is_missing_parts_note(entry: &str) -> bool {
    entry.starts_with(PARTS_STILL_TO_ADD)
}

/// Whether `entry`, one of a record's `problems`, keeps the mod from playing as made: its
/// preparation failed, or parts of its package are still to add or come from different
/// releases. The others are notes on how it was read (programs never run, menus this engine
/// draws itself, files no battle reads): shown with the mod, but nothing wrong with it.
pub fn is_failure(entry: &str) -> bool {
    is_missing_parts_note(entry) || entry.starts_with(PREPARATION_FAILED) || entry.starts_with(PARTS_FROM_RELEASES)
}

/// The size and SHA-256 of a file the player gave; a large one takes a while, so it reports and can be stopped.
fn check_download(
    path: &Path, mod_id: &str, cancel: &CancelToken, on_progress: &mut dyn FnMut(&ModInstallProgress),
) -> Result<(f64, String), String> {
    let (started, total) = (Instant::now(), fs::metadata(path).map_or(0.0, |m| m.len() as f64));
    let mut said = None;
    crate::archive::hash_file_with(path, |done| {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        if said.is_none_or(|at: Instant| at.elapsed().as_millis() >= 250) {
            said = Some(Instant::now());
            on_progress(&ModInstallProgress::new(mod_id, ModInstallPhase::Verifying, "Checking the download", "").bytes(done, total, started));
        }
        Ok(())
    })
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
    crate::busy::rename(&tmp, &dir.join(name)).map_err(|e| {
        let _ = crate::busy::remove_file(&tmp);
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
        zip_raw(path, name, 14, &payload, data);
    }

    /// A ZIP archive of one entry: `payload` as stored for compression `method`, `data`
    /// what it unpacks to.
    fn zip_raw(path: &Path, name: &str, method: u16, payload: &[u8], data: &[u8]) {
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(data);
        let crc = hasher.finalize().to_le_bytes();
        let (packed, plain) = (u32::try_from(payload.len()).unwrap(), u32::try_from(data.len()).unwrap());
        let name_len = u16::try_from(name.len()).unwrap().to_le_bytes();
        let common = |out: &mut Vec<u8>| {
            out.extend_from_slice(&63u16.to_le_bytes());
            out.extend_from_slice(&2u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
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
        out.extend_from_slice(payload);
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

    // Synthetic Inno 5.2.1 data, encoded with Python's raw LZMA1 and a 4 KiB
    // dictionary. The two entries hold "ucfb invented" and "left out". The
    // second path is either tool.exe or a case-colliding variant of side/rep.lvl.
    fn invented_inno(duplicate: bool) -> Vec<u8> {
        use crate::mods::installer::tests::program;
        let info: &[u8] = if duplicate { &[
            93, 0, 16, 0, 0, 0, 0, 111, 56, 69, 164, 52, 159, 146, 73, 156, 116, 228, 163, 182,
            67, 26, 165, 119, 79, 38, 143, 248, 230, 248, 243, 198, 81, 125, 217, 226, 152, 255, 148, 147,
            160, 8, 29, 198, 239, 23, 176, 69, 20, 36, 255, 255, 253, 212, 96, 0,
        ] } else { &[
            93, 0, 16, 0, 0, 0, 0, 111, 56, 69, 164, 52, 159, 146, 73, 156, 116, 228, 163, 182,
            67, 26, 165, 119, 79, 38, 143, 248, 230, 248, 243, 198, 81, 125, 217, 226, 152, 245, 93, 81,
            91, 231, 82, 247, 132, 97, 66, 113, 25, 202, 32, 32, 112, 228, 245, 236, 20, 255, 255, 248,
            16, 224, 0,
        ] };
        let locations: &[u8] = &[
            93, 0, 16, 0, 0, 0, 0, 110, 0, 85, 140, 34, 78, 227, 126, 83, 182, 220, 37, 254,
            158, 153, 135, 169, 100, 85, 93, 72, 143, 138, 113, 19, 246, 164, 18, 199, 103, 1, 96, 236,
            67, 247, 42, 135, 206, 77, 110, 150, 124, 57, 149, 233, 69, 196, 165, 173, 172, 101, 165, 73,
            21, 241, 28, 255, 255, 249, 220, 0, 0,
        ];
        let payload: &[u8] = &[
            93, 0, 16, 0, 0, 0, 58, 152, 201, 6, 80, 114, 196, 181, 176, 254, 52, 98, 139, 191,
            254, 56, 245, 210, 24, 229, 193, 184, 116, 103, 156, 255, 254, 43, 56, 0,
        ];
        let mut out = program(&[(".text", 0x200, 0x200)], &[]);
        out[0x300..0x30a].copy_from_slice(b"Inno Setup");
        let start = out.len();
        out.extend(b"zlb\x1a");
        out.extend(payload);
        let header = out.len();
        out.extend(b"Inno Setup Setup Data (5.2.1)");
        out.resize(header + 64, 0);
        for block in [info, locations] {
            let mut head = u32::try_from(block.len() + 4).unwrap().to_le_bytes().to_vec();
            head.push(1);
            out.extend(crc32fast::hash(&head).to_le_bytes());
            out.extend(head);
            out.extend(crc32fast::hash(block).to_le_bytes());
            out.extend(block);
        }
        let len = out.len();
        let loader = &mut out[0x210..0x210 + 44];
        loader[..12].copy_from_slice(b"rDlPtS\xcd\xe6\xd7\x7b\x0b\x2a");
        for (at, value) in [(12, 1), (16, len), (20, len), (32, header), (36, start)] {
            loader[at..at + 4].copy_from_slice(&u32::try_from(value).unwrap().to_le_bytes());
        }
        let crc = crc32fast::hash(&loader[..40]);
        loader[40..].copy_from_slice(&crc.to_le_bytes());
        out
    }

    #[test]
    fn legacy_inno_data_installs_alone_or_inside_a_zip_without_the_secondary_patch() {
        let root = temp("inno-data");
        let ctx = context(&root, [true, true]);
        let exe = root.join("ConvoPackInstaller.exe");
        let bytes = invented_inno(false);
        fs::write(&exe, &bytes).unwrap();
        let bundle = root.join("dark-times.zip");
        zip(&bundle, &[("RisingSon.exe", &bytes), ("SWBF2-v1.3patch r129.exe", b"never opened")]);
        for (path, id, patch) in [(&exe, "standalone", false), (&bundle, "zip-package", true)] {
            let seen = ctx.inspect_source(path).unwrap();
            assert_eq!((seen.parts.len(), seen.parts[0].kind.as_str()), (1, "inno"));
            assert_eq!(seen.warnings.iter().any(|w| w.contains("r129")), patch);
            assert_eq!(seen.file_count, 1);
            let installed = install(&ctx, path, Some(id));
            assert_eq!(fs::read(installed.dir.join("source/side/rep.lvl")).unwrap(), b"ucfb invented");
            assert!(!installed.dir.join("source/tool.exe").exists());
            assert!(!installed.dir.join(".installers").exists());
        }
        let cancel = CancelToken::new();
        let result = ctx.install_from_path(&exe, None, &cancel, |progress| {
            if progress.phase == ModInstallPhase::Extracting && progress.done_bytes > 0. {
                cancel.cancel();
            }
        });
        assert_eq!(result.unwrap_err(), CANCELLED_MSG);
        assert_eq!(ctx.list_installed().unwrap().len(), 2);
        assert!(fs::read_dir(&ctx.mods_dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".staging-")));
        zip(&bundle, &[("RisingSon.exe", &bytes), ("unknown.exe", &bytes)]);
        assert!(ctx.inspect_source(&bundle).unwrap_err().contains("additional installers"));
        fs::write(&exe, invented_inno(true)).unwrap();
        assert!(ctx.inspect_source(&exe).unwrap_err().contains("r130 ZIP"));
        let _ = fs::remove_dir_all(root);
    }

    /// An invented Inno Setup program and its three data files, holding `files` (path, bytes,
    /// components). The list is packed with LZMA and the files with LZMA2 as one run.
    fn invented_inno_set(files: &[(&str, &[u8], &str)]) -> (Vec<u8>, Vec<Vec<u8>>) {
        use crate::mods::installer::tests::program;
        use sha1::Digest as _;
        use std::io::Write as _;
        fn le(out: &mut Vec<u8>, n: usize) {
            out.extend(u32::try_from(n).unwrap().to_le_bytes());
        }
        fn long(out: &mut Vec<u8>, n: usize) {
            le(out, n);
            le(out, 0);
        }
        fn text(out: &mut Vec<u8>, text: &str) {
            le(out, text.encode_utf16().count() * 2);
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        }
        let options = lzma_rust2::Lzma2Options::with_preset(1);
        let window = options.lzma_options.dict_size;
        let mut packer = lzma_rust2::Lzma2Writer::new(Vec::new(), options);
        files.iter().for_each(|(_, data, _)| packer.write_all(data).unwrap());
        let mut run = vec![u8::try_from((window.ilog2() - 12) * 2).unwrap()];
        run.extend(packer.finish().unwrap());

        let (mut list, mut places, mut at) = (Vec::new(), Vec::new(), 0);
        for index in 0..34 {
            text(&mut list, if index == 1 { "Invented Overhaul v2" } else { "" });
        }
        for count in [0, 0, 0, 0, 0, 0, 0, files.len(), files.len()] {
            le(&mut list, count);
        }
        list.extend([7; 90]);
        for (index, (path, data, components)) in files.iter().enumerate() {
            for field in ["", &format!("{{app}}\\{path}"), "", "", components, "", "", "", "", ""] {
                text(&mut list, field);
            }
            list.extend([0; 20]);
            le(&mut list, index);
            list.extend([0; 19]);
            for n in [0, 2, 12] {
                le(&mut places, n);
            }
            for n in [at, data.len(), run.len()] {
                long(&mut places, n);
            }
            places.extend(sha1::Sha1::digest(data));
            places.extend([0; 16]);
            places.extend([if path.ends_with("dll") { 0x90 } else { 0x80 }, 0]);
            at += data.len();
        }
        let mut lzma = lzma_rust2::LzmaWriter::new_no_header(Vec::new(), &lzma_rust2::LzmaOptions::with_preset(1), true).unwrap();
        lzma.write_all(&list).unwrap();
        let mut packed = vec![lzma.props()];
        packed.extend(window.to_le_bytes());
        packed.extend(lzma.finish().unwrap());

        let mut setup = program(&[(".text", 0x200, 0x200)], &[]);
        setup[0x300..0x30a].copy_from_slice(b"Inno Setup");
        let header = setup.len();
        setup.extend(b"Inno Setup Setup Data (6.1.0) (u)");
        setup.resize(header + 64, 0);
        for (block, flag) in [(packed, 1), (places, 0)] {
            let mut body = Vec::new();
            for part in block.chunks(4096) {
                body.extend(crc32fast::hash(part).to_le_bytes());
                body.extend(part);
            }
            let mut head = u32::try_from(body.len()).unwrap().to_le_bytes().to_vec();
            head.push(flag);
            setup.extend(crc32fast::hash(&head).to_le_bytes());
            setup.extend(head);
            setup.extend(body);
        }
        let mut loader = b"rDlPtS\xcd\xe6\xd7\x7b\x0b\x2a".to_vec();
        for n in [1, setup.len(), setup.len(), 0, 0, header, 0] {
            le(&mut loader, n);
        }
        loader.extend(crc32fast::hash(&loader).to_le_bytes());
        setup[0x210..0x210 + 44].copy_from_slice(&loader);

        let stream = [b"zlb\x1a", &run[..]].concat();
        let slices = stream.chunks(stream.len().div_ceil(3)).map(|part| {
            let mut slice = b"idska32\x1a".to_vec();
            le(&mut slice, part.len() + 12);
            slice.extend(part);
            slice
        });
        (setup, slices.collect())
    }

    #[test]
    fn an_inno_package_with_data_files_beside_it_installs_without_its_launcher() {
        let root = temp("inno-set");
        let ctx = context(&root, [true, true]);
        let noise: Vec<u8> = (0..70_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect();
        let files: [(&str, &[u8], &str); 9] = [
            ("crashlog.dll", b"MZ invented", ""),
            ("Launcher.exe", b"MZ invented", ""),
            ("GameData\\AddOn\\abc\\addme.script", b"ucfb \x1bLua\x40 invented", ""),
            ("GameData\\AddOn\\abc\\Data\\_lvl_pc\\abc\\abc.lvl", &noise, ""),
            ("GameData\\Plugins\\Colours.dll", b"MZ invented", ""),
            ("GameData\\Data\\_LVL_PC\\SIDE\\rep.lvl", b"ucfb invented", ""),
            ("GameData\\Data\\_LVL_PC\\Common\\ENG\\common.lvl", b"ucfb words", ""),
            ("GameData\\Data\\_LVL_PC\\FPM\\ALL\\allfalcon.lvl", b"ucfb hands", ""),
            ("GameData\\Data\\_LVL_PC\\FPM\\IMP\\imptroop.lvl", b"ucfb hands", ""),
        ];
        let (setup, slices) = invented_inno_set(&files);
        assert_eq!(slices.len(), 3);
        let names = ["My Mod/Setup v2.exe", "My Mod/Setup v2-1.bin", "My Mod/Setup v2-2.bin", "My Mod/Setup v2-3.bin"];
        let entries: Vec<(&str, &[u8])> = names.into_iter().zip([&setup[..], &slices[0], &slices[1], &slices[2]]).collect();
        let archive = root.join("my download.7z");
        seven_zip(&archive, &entries);
        let folder = root.join("unpacked");
        fs::create_dir_all(folder.join("My Mod")).unwrap();
        entries.iter().for_each(|(name, data)| fs::write(folder.join(name), data).unwrap());

        // From the download, its unpacked folder, or the setup program picked by itself.
        for (path, id) in [(&archive, "archive"), (&folder, "folder"), (&folder.join(names[0]), "program")] {
            let seen = ctx.inspect_source(path).unwrap();
            assert_eq!((seen.game, seen.parts.len(), seen.parts[0].title.as_str()), (GameFamily::Swbf1, 1, "Invented Overhaul v2"));
            assert_eq!((seen.addon_dirs.len(), seen.replaces.len(), seen.left_out.len()), (1, 4, 3), "{id}");
            let installed = install(&ctx, path, Some(id));
            let source = installed.dir.join("source");
            assert_eq!(fs::read(source.join("GameData/AddOn/abc/Data/_lvl_pc/abc/abc.lvl")).unwrap(), noise);
            assert_eq!(fs::read(source.join("GameData/Data/_LVL_PC/SIDE/rep.lvl")).unwrap(), b"ucfb invented");
            assert_eq!(archive_io::list_source_files(&source).unwrap().files.len(), 6);
            assert!(!installed.dir.join(".installers").exists());
        }

        // A cancelled install, a damaged data file and a missing one leave the mods as they were.
        let cancel = CancelToken::new();
        let stopped = ctx.install_from_path(&archive, None, &cancel, |p| {
            if p.phase == ModInstallPhase::Extracting && p.done_bytes > 0. {
                cancel.cancel();
            }
        });
        assert_eq!(stopped.unwrap_err(), CANCELLED_MSG);
        let mut damaged = slices[1].clone();
        let middle = damaged.len() / 2;
        damaged[middle] ^= 0x55;
        fs::write(folder.join(names[2]), &damaged).unwrap();
        ctx.install_from_path(&folder, None, &CancelToken::new(), |_| {}).unwrap_err();
        fs::write(folder.join(names[2]), &slices[1][..middle]).unwrap();
        assert!(ctx.install_from_path(&folder, None, &CancelToken::new(), |_| {}).unwrap_err().contains("incomplete"));
        fs::remove_file(folder.join(names[3])).unwrap();
        assert!(ctx.inspect_source(&folder).unwrap_err().contains("3 data files, and 2"));
        assert_eq!(ctx.list_installed().unwrap().len(), 3);
        assert!(fs::read_dir(&ctx.mods_dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".staging-")));

        // Files that depend on a setup choice are never guessed at.
        let (setup, _) = invented_inno_set(&[files[2], files[3], ("GameData\\Data\\_LVL_PC\\SIDE\\rep.lvl", b"ucfb", "loud")]);
        fs::write(folder.join(names[0]), setup).unwrap();
        assert!(ctx.inspect_source(&folder).unwrap_err().contains("setup choices"));
        let _ = fs::remove_dir_all(root);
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
        assert_eq!(phases.first(), Some(&ModInstallPhase::Verifying));
        assert!(phases.contains(&ModInstallPhase::Extracting));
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
    fn removal_recovers_profiles_before_deleting_and_preserves_a_reinstall() {
        let root = temp("remove-interrupted");
        let ctx = context(&root, [true, true]);
        put_record(&ctx, "base-patch", serde_json::json!({}));
        ctx.set_enabled("base-patch", true).unwrap();
        let package = root.join("era-pack.exe");
        fs::write(&package, invented_inno(false)).unwrap();
        let add = || ctx.install_from_path(&package, Some(ModInstallMetadata {
            id: Some("era-pack".into()), version: Some("2.0".into()), game: Some(GameFamily::Swbf2),
            requires: vec!["base-patch".into()], ..Default::default()
        }), &CancelToken::new(), |_| {}).unwrap();
        let installed = add();
        assert_eq!(installed.record.requires, ["base-patch"]);
        ctx.set_enabled("era-pack", true).unwrap();
        let mut state = ctx.load_state().unwrap();
        for id in ["base-patch", "era-pack"] {
            state.default.options.entry(id.into()).or_default().insert("look".into(), "blue".into());
        }
        state.for_profile_mut(Some("pilot")).classic_only = true;
        ctx.save_state(&state).unwrap();
        let old = ctx.mods_dir.join(".removing-era-pack-0123456789abcdef");
        fs::rename(ctx.mods_dir.join("era-pack"), &old).unwrap();
        let cleanup = ctx.interrupted_removals().unwrap().unwrap();
        let repaired = ctx.load_state().unwrap();
        assert!(repaired.profiles["pilot"].classic_only);
        for profile in [&repaired.default, &repaired.profiles["pilot"]] {
            assert_eq!(profile.enabled, ["base-patch"]);
            assert_eq!(profile.options["base-patch"]["look"], "blue");
            assert!(!profile.options.contains_key("era-pack"));
        }
        fs::remove_file(old.join(MOD_RECORD_FILE)).unwrap();
        assert!(ctx.interrupted_removals().unwrap().is_some());
        let reinstalled = add();
        assert_eq!(reinstalled.record.id, "era-pack");
        ctx.set_enabled("era-pack", true).unwrap();
        let retry = ctx.interrupted_removals().unwrap().unwrap();
        cleanup.finish().unwrap();
        retry.finish().unwrap();
        assert!(!old.exists());
        assert!(package.is_file() && reinstalled.dir.join("source").is_dir());
        assert_eq!(enabled_ids(&ctx), ["base-patch", "era-pack"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removal_rolls_back_if_the_state_cannot_be_saved() {
        let root = temp("remove-rollback");
        let ctx = context(&root, [true, true]);
        put_record(&ctx, "ridge", serde_json::json!({}));
        fs::write(ctx.mods_dir.join(MOD_STATE_FILE), "broken").unwrap();
        assert!(ctx.remove_mod("ridge").unwrap_err().contains("Kept"));
        assert!(ctx.mods_dir.join("ridge").join(MOD_RECORD_FILE).is_file());
        assert!(ctx.interrupted_removals().unwrap().is_none());
        fs::remove_file(ctx.mods_dir.join(MOD_STATE_FILE)).unwrap();
        ctx.remove_mod("ridge").unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removal_cleans_only_real_staging_folders_and_never_follows_links() {
        let root = temp("remove-links");
        let ctx = context(&root, [true, true]);
        let old = ctx.mods_dir.join(".removing-test-0123456789abcdef");
        let deep = old.join("a-long-folder-name/".repeat(18));
        fs::create_dir_all(&deep).unwrap();
        let file = deep.join("read-only");
        fs::write(&file, b"old").unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(file, perms).unwrap();
        let keep = [
            ".removing-test-a", ".removing-test-0123456789abcdeG", ".removing-.hidden-0123456789abcdef",
            ".replacing-test-0123456789abcdef", "test/.removing-test-0123456789abcdef",
        ];
        for name in keep {
            fs::create_dir_all(ctx.mods_dir.join(name)).unwrap();
        }
        let ordinary = ctx.mods_dir.join(".removing-file-0123456789abcdef");
        fs::write(&ordinary, b"keep").unwrap();
        let original = ctx.content_root.join("original");
        fs::write(&original, b"keep").unwrap();
        let planted = ctx.mods_dir.join(".removing-link-0123456789abcdef");
        for link in [&planted, &old.join("linked"), &ctx.mods_dir.join("linked-mod")] {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&ctx.content_root, link).unwrap();
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
                .arg(link).arg(&ctx.content_root).status().unwrap().success());
        }
        assert!(ctx.remove_mod("linked-mod").is_err());
        ctx.interrupted_removals().unwrap().unwrap().finish().unwrap();
        assert!(!old.exists());
        assert!(planted.is_dir() && original.is_file() && ordinary.is_file());
        assert!(keep.iter().all(|name| ctx.mods_dir.join(name).is_dir()));
        assert!(ctx.interrupted_removals().unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removal_works_in_a_linked_mods_folder_and_clears_a_vanished_mod() {
        let root = temp("remove-linked-root");
        let ctx = context(&root, [true, true]);
        let drive = root.join("other drive");
        fs::create_dir_all(&drive).unwrap();
        fs::create_dir_all(ctx.mods_dir.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&drive, &ctx.mods_dir).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
            .arg(&ctx.mods_dir).arg(&drive).status().unwrap().success());
        for id in ["cove", "ridge", "vale"] {
            put_record(&ctx, id, serde_json::json!({}));
            ctx.set_enabled(id, true).unwrap();
        }
        fs::write(drive.join("keep.txt"), b"keep").unwrap();
        ctx.remove_mod("ridge").unwrap();
        assert_eq!(enabled_ids(&ctx), ["cove", "vale"]);
        let old = drive.join(".removing-vale-0123456789abcdef");
        fs::rename(drive.join("vale"), &old).unwrap();
        ctx.interrupted_removals().unwrap().unwrap().finish().unwrap();
        assert_eq!(enabled_ids(&ctx), ["cove"]);
        fs::remove_dir_all(drive.join("cove")).unwrap();
        ctx.remove_mod("cove").unwrap();
        assert!(ctx.load_state().unwrap().default.enabled.is_empty());
        assert!(!old.exists() && !drive.join("ridge").exists() && drive.join("keep.txt").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn removal_waits_for_permission_to_clear_the_old_files() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp("remove-permission");
        let ctx = context(&root, [true, true]);
        put_record(&ctx, "ridge", serde_json::json!({}));
        ctx.set_enabled("ridge", true).unwrap();
        let cleanup = ctx.detach_mod("ridge").unwrap().unwrap();
        let old = fs::read_dir(&ctx.mods_dir).unwrap().next().unwrap().unwrap().path();
        fs::set_permissions(&old, fs::Permissions::from_mode(0o500)).unwrap();
        // A privileged test runner can still delete from a read-only directory.
        if fs::write(old.join("probe"), b"").is_err() {
            assert!(cleanup.finish().unwrap_err().contains("reopen Mods"));
            assert!(ctx.load_state().unwrap().default.enabled.is_empty());
            fs::set_permissions(&old, fs::Permissions::from_mode(0o700)).unwrap();
            ctx.interrupted_removals().unwrap().unwrap().finish().unwrap();
            assert!(!old.exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn removal_retries_after_a_windows_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = temp("remove-held");
        let ctx = context(&root, [true, true]);
        put_record(&ctx, "ridge", serde_json::json!({}));
        ctx.set_enabled("ridge", true).unwrap();
        let state = fs::OpenOptions::new().read(true).share_mode(1).open(ctx.mods_dir.join(MOD_STATE_FILE)).unwrap();
        assert!(ctx.remove_mod("ridge").is_err());
        drop(state);
        assert_eq!(enabled_ids(&ctx), ["ridge"]);
        let cleanup = ctx.detach_mod("ridge").unwrap().unwrap();
        let old = fs::read_dir(&ctx.mods_dir).unwrap().next().unwrap().unwrap().path();
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(old.join(MOD_RECORD_FILE)).unwrap();
        assert!(cleanup.finish().is_err());
        assert!(ctx.load_state().unwrap().default.enabled.is_empty());
        drop(held);
        ctx.remove_mod("ridge").unwrap();
        assert!(!old.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removal_retries_an_interrupted_delete() {
        let root = temp("remove-retry");
        let ctx = context(&root, [true, true]);
        let old = ctx.mods_dir.join(".removing-glass-canyon-abcdef0123456789");
        fs::create_dir_all(&old).unwrap();
        ctx.remove_mod("glass-canyon").unwrap();
        let finished = !old.exists();
        fs::remove_dir_all(root).unwrap();
        assert!(finished, "retry left the interrupted removal on disk");
    }

    #[test]
    fn addon_folder_zip_and_collection_install_for_both_games() {
        for (game, script) in [(GameFamily::Swbf1, LUA40), (GameFamily::Swbf2, LUA50)] {
            let root = temp("map-layouts");
            let ctx = context(&root, [true, true]);
            let collection = root.join("AddOn");
            let files = [("addme.script", script), ("Data/_LVL_PC/mission.lvl", script)];
            for name in ["ABC", "DEF"] {
                let folder = collection.join(name);
                fs::create_dir_all(folder.join("Data/_LVL_PC")).unwrap();
                for (path, data) in files {
                    fs::write(folder.join(path), data).unwrap();
                }
            }
            let archive = root.join("single.zip");
            zip(&archive, &files);
            for (path, dirs) in [(collection.join("ABC"), vec!["."]), (archive, vec!["."]), (collection, vec!["ABC", "DEF"])] {
                let installed = install(&ctx, &path, None);
                assert_eq!(installed.record.game, game);
                assert_eq!(installed.record.addon_dirs, dirs);
                assert!(installed.record.replaces.is_empty());
                for dir in dirs {
                    assert!(detect::addon_has_game_files(&installed.dir.join("source"), dir));
                }
            }
            let _ = fs::remove_dir_all(&root);
        }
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

    /// Writes an installed 2005 mod's record: `more` holds its other fields as the record file has them.
    fn put_record(ctx: &ModContext, id: &str, more: serde_json::Value) {
        let mut record = serde_json::json!({"id": id, "name": id, "game": "swbf2"});
        for (key, value) in more.as_object().unwrap() {
            record[key] = value.clone();
        }
        write_mod_record(&ctx.mods_dir.join(id), &serde_json::from_value(record).unwrap()).unwrap();
    }

    fn enabled_ids(ctx: &ModContext) -> Vec<String> {
        ctx.list_installed().unwrap().into_iter().filter(|m| m.enabled).map(|m| m.record.id).collect()
    }

    #[test]
    fn listing_mods_as_known_reads_none_of_their_files() {
        let root = temp("as-known");
        let ctx = context(&root, [true, true]);
        put_record(&ctx, "base-patch", serde_json::json!({
            "addonDirs": ["PATCH"], "installedAt": "2026-01-01", "preparedGeneration": ctx.current_generation(GameFamily::Swbf2)}));
        put_record(&ctx, "era-pack", serde_json::json!({"requires": ["base-patch"]}));
        ctx.set_enabled("era-pack", true).unwrap();
        let prepared = read_mod_record(&ctx.mods_dir.join("base-patch")).unwrap().prepared_dir(&ctx.mods_dir, ctx.current_generation(GameFamily::Swbf2));
        let game = bfe_content::layout::family_dir(&prepared, GameFamily::Swbf2);
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join(".prepare-mod.json"), br#"{"complete":true,"family":"swbf2","overlayFiles":["maps/qq1/map.json"]}"#).unwrap();
        let of = |list: &[InstalledMod], id: &str| list.iter().find(|m| m.record.id == id).unwrap().clone();

        // Before the check: a mod is as its record says.
        let listed = ctx.list_as_known(&[]).unwrap();
        assert!(of(&listed, "base-patch").prepared_ready && of(&listed, "era-pack").waiting_requires.is_empty());
        // The check finds the missing file, and what was found stays while mods are turned on and off.
        let checked = ctx.list_installed().unwrap();
        assert!(!of(&checked, "base-patch").prepared_ready);
        assert_eq!(of(&checked, "era-pack").waiting_requires.len(), 1);
        ctx.set_enabled("base-patch", false).unwrap();
        assert_eq!(ctx.list_as_known(&checked).unwrap(), ctx.list_installed().unwrap());
        ctx.set_enabled("base-patch", true).unwrap();
        assert_eq!(ctx.list_as_known(&checked).unwrap(), ctx.list_installed().unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn requirements_count_mods_that_are_on_prepared_and_earlier_and_what_they_provide() {
        let root = temp("requires");
        let ctx = context(&root, [true, true]);
        let wait = |id: &str, provider: &str, why| ModRequireWait { id: id.into(), provider: provider.into(), why };
        let era = |ctx: &ModContext| ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == "era-pack").unwrap();
        put_record(&ctx, "era-pack", serde_json::json!({"requires": ["base-patch"]}));
        ctx.set_enabled("era-pack", true).unwrap();
        assert_eq!(era(&ctx).missing_requires, vec!["base-patch".to_string()], "nothing installed meets it");

        // A package that bundles the patch says so: installed but off, it is the one to turn on.
        put_record(&ctx, "big-package", serde_json::json!({"provides": ["base-patch"]}));
        let waiting = era(&ctx);
        assert!(waiting.missing_requires.is_empty(), "{:?}", waiting.missing_requires);
        assert_eq!(waiting.waiting_requires, vec![wait("base-patch", "big-package", ModRequireWhy::Off)]);

        // Turned on, it goes before the mod that needs it.
        ctx.set_enabled("big-package", true).unwrap();
        assert_eq!(enabled_ids(&ctx), ["big-package", "era-pack"]);
        assert!(era(&ctx).waiting_requires.is_empty());
        assert_eq!(ctx.needed_by("big-package").unwrap(), vec!["era-pack".to_string()]);
        assert!(ctx.needed_by("era-pack").unwrap().is_empty());

        // Loaded after the mod that needs it, the mod's files would not go over the patch's.
        ctx.set_order(&["era-pack".into(), "big-package".into()]).unwrap();
        assert_eq!(era(&ctx).waiting_requires, vec![wait("base-patch", "big-package", ModRequireWhy::LoadsAfter)]);

        // With the patch itself on as well, neither alone is needed.
        put_record(&ctx, "base-patch", serde_json::json!({}));
        ctx.set_order(&["base-patch".into(), "big-package".into(), "era-pack".into()]).unwrap();
        assert!(era(&ctx).waiting_requires.is_empty());
        assert!(ctx.needed_by("big-package").unwrap().is_empty());
        assert!(ctx.needed_by("base-patch").unwrap().is_empty());

        // Turning a mod on turns on what it needs that is installed and off, before it: the mod itself first.
        ctx.set_order(&[]).unwrap();
        ctx.set_enabled("era-pack", true).unwrap();
        assert_eq!(enabled_ids(&ctx), ["base-patch", "era-pack"]);

        // A mod that meets it but is not prepared yet does not meet it yet.
        put_record(&ctx, "map-base", serde_json::json!({"provides": ["map-kit"], "addonDirs": ["addon/MKB"]}));
        put_record(&ctx, "map-user", serde_json::json!({"requires": ["map-kit"]}));
        ctx.set_order(&["map-base".into(), "map-user".into()]).unwrap();
        let user = ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == "map-user").unwrap();
        assert_eq!(user.waiting_requires, vec![wait("map-kit", "map-base", ModRequireWhy::NotPrepared)]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn requirements_keep_to_their_game_turn_on_in_an_order_that_meets_them_and_name_a_cycle() {
        let root = temp("requires-order");
        let ctx = context(&root, [true, true]);
        let waits = |ctx: &ModContext, id: &str| ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == id).unwrap().waiting_requires;
        // A mod of the other game providing the name meets nothing of this one's.
        put_record(&ctx, "old-patch", serde_json::json!({"game": "swbf1", "provides": ["base-patch"]}));
        put_record(&ctx, "base-patch", serde_json::json!({}));
        put_record(&ctx, "era-pack", serde_json::json!({"requires": ["base-patch"]}));
        ctx.set_enabled("old-patch", true).unwrap();
        ctx.set_enabled("era-pack", true).unwrap();
        let on = enabled_ids(&ctx);
        let at = |id: &str| on.iter().position(|on| on == id);
        assert!(at("base-patch").is_some_and(|patch| at("era-pack").is_some_and(|era| patch < era)), "{on:?}");
        assert!(waits(&ctx, "era-pack").is_empty());

        // Turned on, a mod goes before the mod that needs it and after the mod it needs: the mod
        // needing it moves after it.
        put_record(&ctx, "mod-a", serde_json::json!({"requires": ["mod-b"]}));
        put_record(&ctx, "mod-b", serde_json::json!({"requires": ["mod-c"]}));
        put_record(&ctx, "mod-c", serde_json::json!({}));
        ctx.set_order(&["mod-a".into(), "mod-c".into()]).unwrap();
        ctx.set_enabled("mod-b", true).unwrap();
        assert_eq!(enabled_ids(&ctx), ["mod-c", "mod-b", "mod-a"]);

        // Two mods needing each other: no order meets both, and it is said so.
        put_record(&ctx, "ring-one", serde_json::json!({"requires": ["ring-two"]}));
        put_record(&ctx, "ring-two", serde_json::json!({"requires": ["ring-one"]}));
        let cycle = |id: &str, provider: &str| vec![ModRequireWait { id: id.into(), provider: provider.into(), why: ModRequireWhy::Cycle }];
        ctx.set_order(&["ring-one".into(), "ring-two".into()]).unwrap();
        assert_eq!(waits(&ctx, "ring-one"), cycle("ring-two", "ring-two"));
        ctx.set_order(&["ring-two".into(), "ring-one".into()]).unwrap();
        assert_eq!(waits(&ctx, "ring-two"), cycle("ring-one", "ring-one"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn conflicts_name_add_on_folders_maps_and_missions_two_mods_both_bring() {
        let root = temp("conflicts-more");
        let ctx = context(&root, [true, true]);
        let library = bfe_content::layout::family_dir(&ctx.content_root, GameFamily::Swbf2);
        fs::create_dir_all(library.join("maps/qq1")).unwrap();
        let mission = |map: &str, era: &str| {
            serde_json::json!({"id": format!("swbf2/{map}:{era}:con"), "map": map, "mapName": map, "era": era,
                               "eraName": "", "mode": "con", "modeName": "", "script": format!("{map}{era}_con"), "online": true})
        };
        put_record(&ctx, "pack-one", serde_json::json!({"addonDirs": ["addon/ABC"], "missions": [mission("zz1", "cw"), mission("qq1", "xa"), mission("qq1", "xb")]}));
        put_record(&ctx, "pack-two", serde_json::json!({"addonDirs": ["addon/abc"], "missions": [mission("zz1", "gcw"), mission("qq1", "xa")]}));
        put_record(&ctx, "pack-three", serde_json::json!({"addonDirs": ["addon/QRS"], "missions": [mission("qq1", "xc")]}));
        ctx.set_order(&["pack-one".into(), "pack-two".into(), "pack-three".into()]).unwrap();
        let found: Vec<(ModConflictOver, String, Vec<String>, String)> = ctx
            .detect_conflicts(GameFamily::Swbf2)
            .unwrap()
            .into_iter()
            .map(|c| (c.over, c.target, c.mod_ids, c.winner_id))
            .collect();
        let both = vec!["pack-one".to_string(), "pack-two".to_string()];
        assert_eq!(found, vec![
            (ModConflictOver::AddOnFolder, "ABC".to_string(), both.clone(), "pack-two".to_string()),
            (ModConflictOver::Map, "zz1".to_string(), both.clone(), "pack-two".to_string()),
            (ModConflictOver::Mission, "swbf2/qq1:xa:con".to_string(), both, "pack-two".to_string()),
        ], "missions of their own on a map of the library are no conflict");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_update_waiting_to_be_prepared_conflicts_as_its_kept_files_and_clears_composed_battles() {
        let root = temp("update-kept");
        let ctx = context(&root, [true, true]);
        let generation = ctx.current_generation(GameFamily::Swbf2);
        let replaces = |target: &str| serde_json::json!([{"kind": "side", "target": target}]);
        put_record(&ctx, "pack-a", serde_json::json!({"replaces": replaces("side/aaa.lvl")}));
        // The update brings new files (side/bbb.lvl); the kept prepared files replace side/aaa.lvl.
        put_record(&ctx, "pack-b", serde_json::json!({"replaces": replaces("side/bbb.lvl"), "preparedStale": true,
            "preparedGeneration": generation, "keptPrepared": {"replaces": replaces("side/aaa.lvl")}}));
        ctx.set_order(&["pack-a".into(), "pack-b".into()]).unwrap();
        let conflicts = ctx.detect_conflicts(GameFamily::Swbf2).unwrap();
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!((conflicts[0].target.as_str(), conflicts[0].winner_id.as_str()), ("side/aaa.lvl", "pack-b"));

        // Installing an update of a mod: its kept files say what they replace, composed battles go,
        // and no other mod is touched.
        let other = ctx.mods_dir.join("pack-a");
        fs::create_dir_all(other.join(format!("prepared/{generation}/swbf2/.content/sides/aaa"))).unwrap();
        fs::write(other.join(format!("prepared/{generation}/swbf2/.content/sides/aaa/units.json")), b"A").unwrap();
        let before = fs::read(other.join(MOD_RECORD_FILE)).unwrap();
        fs::create_dir_all(ctx.mods_dir.join(".overlay/battle-key/swbf2")).unwrap();
        fs::create_dir_all(ctx.mods_dir.join(format!("pack-b/prepared/{generation}/swbf2/.content"))).unwrap();
        let mut old: ModRecord = read_mod_record(&ctx.mods_dir.join("pack-b")).unwrap();
        (old.prepared_stale, old.kept_prepared, old.addon_dirs) = (false, None, vec!["addon/BBB".into()]);
        write_mod_record(&ctx.mods_dir.join("pack-b"), &old).unwrap();
        let staging = ctx.mods_dir.join(".staging-pack-b");
        fs::create_dir_all(staging.join("source")).unwrap();
        let mut new = old.clone();
        new.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/ccc.lvl".into() }];
        write_mod_record(&staging, &new).unwrap();
        let updated = ctx.place_install(&staging, new, false, 0.0, Instant::now(), &CancelToken::new(), &mut |_| {}).unwrap();
        assert!(updated.record.prepared_stale);
        assert_eq!(updated.record.kept_prepared.map(|kept| kept.replaces), Some(old.replaces));
        assert!(!ctx.mods_dir.join(".overlay").exists(), "composed battles of the earlier files go");
        assert_eq!(fs::read(other.join(MOD_RECORD_FILE)).unwrap(), before);
        assert_eq!(fs::read(other.join(format!("prepared/{generation}/swbf2/.content/sides/aaa/units.json"))).unwrap(), b"A");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_update_waiting_to_be_prepared_offers_its_kept_options_and_a_look_keeps_its_prepared_look() {
        let root = temp("update-kept-options");
        let ctx = context(&root, [true, true]);
        let generation = ctx.current_generation(GameFamily::Swbf2);
        let group = |id: &str| serde_json::json!({"id": id, "label": id, "default": "on",
            "choices": [{"id": "on", "label": "On"}, {"id": "off", "label": "Off"}]});
        put_record(&ctx, "pack-b", serde_json::json!({"kinds": ["map"], "addonDirs": ["addon/NEW"], "options": [group("new-look")],
            "preparedStale": true, "preparedGeneration": generation,
            "keptPrepared": {"options": [group("old-look")], "addonDirs": [], "kinds": ["sound"],
                "replaces": [{"kind": "sound", "target": "sound/aaa.lvl"}]}}));
        // The options offered and set are those of the files that play.
        assert_eq!(ctx.mod_options("pack-b").unwrap().into_keys().collect::<Vec<_>>(), ["old-look"]);
        ctx.set_mod_option("pack-b", "old-look", "off").unwrap();
        assert!(ctx.set_mod_option("pack-b", "new-look", "off").is_err());
        let listed = ctx.list_installed().unwrap();
        let item = listed.iter().find(|m| m.record.id == "pack-b").unwrap();
        assert_eq!(item.impact, ModImpact::CosmeticOnly, "it plays as its kept sound files");
        assert!(item.needs_prepare(), "the update itself still waits");

        // A Shader Patch look's update keeps the look made from the earlier files until its own is made.
        let look_group = serde_json::json!({"id": bfe_content::mods::SHADER_PATCH_LOOK_OPTION, "label": "Look", "default": "on",
            "choices": [{"id": "on", "label": "On"}, {"id": "off", "label": "Off"}]});
        put_record(&ctx, "look", serde_json::json!({"kinds": ["interface"], "options": [look_group], "preparedGeneration": generation}));
        let prepared = ctx.mods_dir.join(format!("look/prepared/{generation}/swbf2/.content/common"));
        fs::create_dir_all(&prepared).unwrap();
        fs::write(prepared.join("post-effects.json"), b"{}").unwrap();
        let mut new = read_mod_record(&ctx.mods_dir.join("look")).unwrap();
        new.version = "2".into();
        let staging = ctx.mods_dir.join(".staging-look");
        fs::create_dir_all(staging.join("source")).unwrap();
        write_mod_record(&staging, &new).unwrap();
        let updated = ctx.place_install(&staging, new, false, 0.0, Instant::now(), &CancelToken::new(), &mut |_| {}).unwrap();
        assert!(updated.record.prepared_stale, "the earlier look plays until the update's is made");
        assert!(ctx.mods_dir.join(format!("look/prepared/{generation}/swbf2/.content/common/post-effects.json")).is_file());
        assert!(updated.needs_prepare());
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
        assert!(by_id("pack-b").record.problems.iter().any(|p| p == detect::GAME_UNKNOWN_NOTE));
        assert_eq!(by_id("pack-b").record.game, GameFamily::Swbf2, "nobody chose: the prepared game");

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

    #[test]
    fn anniversary_update_is_one_featured_2004_zip_with_an_addon_and_replacements() {
        let root = temp("anniversary");
        let ctx = context(&root, [true, false]);
        let entry = bundled_catalogue().mods.into_iter().find(|m| m.id == "swbf1-anniversary-edition").unwrap();
        assert!(entry.is_featured() && !entry.is_one_click());
        assert_eq!(entry.expected_size_bytes(), Some(2_210_348_874.0));
        let name = "Star_Wars_Battlefront_Anniversary_Edition_2.0_Update.zip";
        assert!(entry.file_names.iter().any(|n| n == name));
        let archive = root.join(name);
        zip(&archive, &[
            ("Addon/AnniDLC/addme.script", LUA40),
            ("Addon/AnniDLC/Data/_lvl_pc/mission.lvl", LUA40),
            ("Addon/AnniDLC/Data/_lvl_pc/Movies/AnniDLC.mvs", b"invented"),
            ("Addon/AnniDLC/Data/_lvl_pc/sound/annidlc.lvl", b"invented"),
            ("Data/_LVL_PC/mission.lvl", LUA40),
            ("Data/_LVL_PC/ingame.lvl", b"invented"),
            ("Data/_LVL_PC/FPM/ALL/alleng.lvl", b"invented"),
            ("Data/_LVL_PC/Load/load.lvl", b"invented"),
            ("Data/_LVL_PC/TAT/tat3.lvl", b"invented"),
            ("Data/_LVL_PC/SIDE/rep.lvl", b"invented"),
            ("Data/_LVL_PC/Sound/common.bnk", b"invented"),
        ]);
        let found = ctx.match_download(&archive).unwrap();
        assert_eq!(found.entry_id, entry.id);
        assert_eq!(found.part, None);
        let renamed = root.join("download.zip");
        fs::rename(&archive, &renamed).unwrap();
        let found = ctx.match_download(&renamed).unwrap();
        assert!(found.by_content && found.entry_id == entry.id);
        // Lua 4 headers take precedence over the FPM and ingame.lvl layout hints.
        let seen = ctx.inspect_catalogue_file(&entry, &renamed).unwrap();
        assert_eq!((seen.game, seen.game_unknown), (GameFamily::Swbf1, false));
        assert_eq!(seen.addon_dirs, ["Addon/AnniDLC"]);
        assert_eq!(seen.data_roots, ["Data/_LVL_PC"]);
        assert!(seen.kinds.contains(&ModKind::TotalConversion));
        let targets: Vec<&str> = seen.replaces.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(targets, [
            "fpm/all/alleng.lvl", "ingame.lvl", "load/load.lvl", "mission.lvl", "side/rep.lvl", "sound/common.bnk", "tat/tat3.lvl",
        ]);
        let installed = ctx.install_catalogue_file(&entry, &renamed, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(installed.record.id, entry.id);
        assert_eq!(installed.record.version, "2.0 Update");
        let other = root.join("other.zip");
        zip(&other, &[("UPDATE_README.txt", b"invented"), ("Data/_LVL_PC/mission.lvl", LUA40)]);
        assert!(ctx.match_download(&other).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    // An installer program is opened as data: its files install, a separate tool's folder is
    // left out, a library the game would load refuses, and a package whose numbers do not fit
    // the file refuses as damaged.
    #[test]
    fn an_installer_program_installs_as_data_and_never_runs() {
        use crate::mods::installer::tests::{paquet, program, seven};
        let root = temp("installer");
        let ctx = context(&root, [true, true]);
        let payload = seven(&[
            ("data/_lvl_pc/side/aaa.lvl", b"ucfb invented side"),
            ("data/_lvl_pc/Sound/zzz.lvl", b"ucfb invented sound"),
            ("Tool/Configurator.exe", b"MZ invented"),
            ("Tool/helper_cor3.dll", b"MZ invented"),
            ("Tool/update.txt", b""),
        ]);
        let package = root.join("Invented Pack Part 1 - Maps.exe");
        fs::write(&package, paquet(&payload, "Invented Pack Part 1 - Maps", &seven(&[("dialog.dat", b"x")]))).unwrap();
        let seen = ctx.inspect_source(&package).unwrap();
        assert_eq!((seen.format, seen.game), (SourceFormat::Installer, GameFamily::Swbf2));
        assert_eq!(seen.suggested_name, "Invented Pack Part 1 - Maps");
        assert_eq!(seen.left_out, vec!["Tool/Configurator.exe", "Tool/helper_cor3.dll"]);
        assert!(seen.warnings.iter().any(|w| w.contains("Paquet Builder package") && w.contains("never run")), "{:?}", seen.warnings);
        assert!(seen.warnings.iter().any(|w| w.starts_with("Shortcuts or settings")), "{:?}", seen.warnings);
        assert_eq!(seen.parts.len(), 1);

        let installed = install(&ctx, &package, Some("invented-pack"));
        let source = installed.dir.join("source");
        assert_eq!(fs::read(source.join("data/_lvl_pc/side/aaa.lvl")).unwrap(), b"ucfb invented side");
        assert!(source.join("Tool/update.txt").is_file());
        assert!(!source.join("Tool/Configurator.exe").exists() && !source.join("Tool/helper_cor3.dll").exists());
        assert!(!source.join("dialog.dat").exists(), "the installer's own window files are not the mod's");
        let part = &installed.record.parts[0];
        assert_eq!((part.part, part.order, part.kind.as_str(), part.title.as_str()), (1, 1, "paquet-builder", "Invented Pack Part 1 - Maps"));
        assert!(part.sha256.as_deref().is_some_and(|s| s.len() == 64));
        assert!(installed.missing_parts.is_empty());
        assert!(installed.record.archive_sha256.is_some(), "one download, one checksum");
        let left: Vec<_> = fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["invented-pack"], "no staging or unpacked installer left behind");
        assert!(package.is_file(), "the player's file stays where it is");

        // A plain 7-Zip self-extractor.
        let mut sfx = program(&[(".text", 0x200, 0x200)], &[]);
        sfx.extend_from_slice(&seven(&[("data/_lvl_pc/side/bbb.lvl", b"ucfb other side")]));
        let sfx_path = root.join("other-sides.exe");
        fs::write(&sfx_path, &sfx).unwrap();
        let installed = install(&ctx, &sfx_path, None);
        assert_eq!(installed.record.parts[0].kind, "7z-sfx");
        assert!(installed.dir.join("source/data/_lvl_pc/side/bbb.lvl").is_file());

        // Libraries the game would load, anywhere a proxy name would load or beside the game.
        let cases: [(&str, Entries, &str); 4] = [
            ("proxy", &[("Tool/d3d9.dll", b"MZ"), ("data/_lvl_pc/side/aaa.lvl", b"ucfb")], "d3d9.dll"),
            ("top", &[("helper.dll", b"MZ"), ("data/_lvl_pc/side/aaa.lvl", b"ucfb")], "helper.dll"),
            ("plugin", &[("Tool/fov.asi", b"MZ"), ("data/_lvl_pc/side/aaa.lvl", b"ucfb")], "fov.asi"),
            ("game", &[("BattlefrontII.exe", b"MZ"), ("data/_lvl_pc/side/aaa.lvl", b"ucfb")], "game's own program"),
        ];
        for (name, entries, expected) in cases {
            let path = root.join(format!("{name}.exe"));
            fs::write(&path, paquet(&seven(entries), name, &[])).unwrap();
            let err = ctx.install_from_path(&path, None, &CancelToken::new(), |_| {}).unwrap_err();
            assert!(err.contains(expected), "{name}: {err}");
        }

        // Numbers that do not fit the file.
        let mut long = paquet(&payload, "Invented", &[]);
        long.push(0);
        let mut short = paquet(&payload, "Invented", &[]);
        short.truncate(short.len() - 1);
        for (name, bytes) in [("long.exe", long), ("short.exe", short)] {
            let path = root.join(name);
            fs::write(&path, bytes).unwrap();
            let err = ctx.inspect_source(&path).unwrap_err();
            assert!(err.contains("damaged or incomplete"), "{name}: {err}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    // Installers in one download, or a package's parts downloaded apart and given in any
    // order, make one mod whose files are laid as running the installers in order would.
    #[test]
    fn installers_and_parts_make_one_mod_in_package_order() {
        use crate::mods::installer::tests::{paquet, seven};
        let root = temp("parts");
        let ctx = context(&root, [true, true]);
        let one = paquet(
            &seven(&[("Data/_LVL_PC/Side/CCC.lvl", b"one"), ("data/_lvl_pc/side/aaa.lvl", b"one"), ("data/_lvl_pc/side/bbb.lvl", b"one")]),
            "Invented Pack Part 1",
            &[],
        );
        let two = paquet(&seven(&[("data/_lvl_pc/side/aaa.lvl", b"two"), ("data/_lvl_pc/side/ccc.lvl", b"two")]), "Invented Pack Part 2", &[]);
        let extra = paquet(&seven(&[("addon/XTR/addme.script", LUA50), ("addon/XTR/data/_lvl_pc/xtr/xtr.lvl", b"ucfb")]), "Invented Extra", &[]);

        // One zip, the second part first in it.
        let bundle = root.join("bundle.zip");
        zip(&bundle, &[("Pack/Invented Pack Part 2.exe", &two), ("Pack/Invented Pack Part 1.exe", &one), ("Pack/Manual.html", b"<p>invented</p>")]);
        let seen = ctx.inspect_source(&bundle).unwrap();
        assert_eq!(seen.parts.iter().map(|p| (p.part, p.order)).collect::<Vec<_>>(), [(1, 1), (1, 2)]);
        assert_eq!((seen.parts[0].file_name.as_str(), seen.parts[0].inside.as_deref()), ("Invented Pack Part 1.exe", Some("bundle.zip")));
        let installed = install(&ctx, &bundle, Some("bundle"));
        let side = installed.dir.join("source/Data/_LVL_PC/Side");
        assert_eq!(fs::read(side.join("aaa.lvl")).unwrap(), b"two", "part 2 lays over part 1 whatever the zip's order");
        assert_eq!(fs::read(side.join("bbb.lvl")).unwrap(), b"one");
        assert_eq!(fs::read(side.join("CCC.lvl")).unwrap(), b"two", "one file, its first spelling, the later content");
        assert!(!installed.dir.join("source/Pack").exists() && !installed.dir.join(".installers").exists());
        let left: Vec<_> = fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["bundle"], "the inner installers are deleted once read");

        // The same package published as three downloads.
        let downloads = root.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let catalog = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-invented-pack", "game": "swbf2", "name": "Invented Pack", "download_urls": [],
             "parts": [
                {"name": "Part 1", "file_names": ["Invented Pack Part 1.exe"]},
                {"name": "Part 2", "file_names": ["Invented Pack Part 2.exe"], "sha256": "  "},
                {"name": "Extra", "file_names": ["Invented_Extra.zip"]},
                {"name": " ", "file_names": ["dropped.exe"]}]}]});
        let parsed = catalogue::parse_and_sanitize_catalogue(catalog.to_string().as_bytes()).unwrap();
        let entry = &parsed.mods[0];
        assert_eq!(entry.parts.len(), 3, "a part with no name is dropped");
        fs::write(downloads.join("Invented Pack Part 2.exe"), &two).unwrap();
        fs::write(downloads.join("setup.exe"), &one).unwrap();
        let found = catalogue::match_downloads(&downloads, &parsed);
        assert_eq!(found.iter().map(|m| (m.path.file_name().unwrap().to_str().unwrap(), m.part)).collect::<Vec<_>>(),
                   [("Invented Pack Part 2.exe", Some(2))], "a program is known by its name only");

        let first = ctx.install_catalogue_file(entry, &downloads.join("Invented Pack Part 2.exe"), &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(first.record.id, "swbf2-invented-pack");
        assert_eq!(first.missing_parts, ["Part 1", "Extra"]);
        assert!(first.record.problems.iter().any(|p| p.contains("Still to add from the mod's page: Part 1, Extra")), "{:?}", first.record.problems);
        assert_eq!(first.record.archive_sha256, None, "a package's parts each keep their own checksum");

        let later = root.join("Later");
        fs::create_dir_all(&later).unwrap();
        fs::write(later.join("Invented Pack Part 1.exe"), &one).unwrap();
        zip(&later.join("Invented_Extra.zip"), &[("Invented Extra/Invented Extra.exe", &extra), ("Manual.html", b"<p>invented</p>")]);
        let seen = ctx.inspect_catalogue_file(entry, &later.join("Invented Pack Part 1.exe")).unwrap();
        assert_eq!(seen.parts.iter().map(|p| p.part).collect::<Vec<_>>(), [1, 2, 3], "the parts beside it and the one installed");
        assert!(!seen.warnings.iter().any(|w| w.contains("Still to add")));
        let whole = ctx.install_catalogue_file(entry, &later.join("Invented Pack Part 1.exe"), &CancelToken::new(), |_| {}).unwrap();
        assert!(whole.missing_parts.is_empty());
        assert!(!whole.record.problems.iter().any(|p| p.contains("Still to add")));
        assert_eq!(whole.record.addon_dirs, ["addon/XTR"]);
        let side = whole.dir.join("source/Data/_LVL_PC/Side");
        assert_eq!(fs::read(side.join("aaa.lvl")).unwrap(), b"two", "part 2, installed first, still lays over part 1");
        assert_eq!(fs::read(side.join("bbb.lvl")).unwrap(), b"one");
        assert!(whole.dir.join("parts/2-1/data/_lvl_pc/side/aaa.lvl").is_file(), "the part installed before stays");
        assert_eq!(ctx.list_installed().unwrap().len(), 2, "one mod for the package");
        let _ = fs::remove_dir_all(&root);
    }

    // A package whose parts come as plain 7z archives (any name) beside an installer program
    // that holds no files: the parts install in their order, the program is never run, an
    // extra packed after a part is not installed, and a separately published part joins them.
    #[test]
    fn part_archives_beside_their_installer_install_as_one_mod() {
        use crate::mods::installer::tests::{launcher, paquet, part_bin, seven};
        let root = temp("part-archives");
        let ctx = context(&root, [true, true]);
        // Part 1 packs a Shader Patch after its archive (its data is kept, its programs never)
        // and another extra that is not installed.
        let main = seven(&[("data/_lvl_pc/side/aaa.lvl", b"maps"), ("data/_lvl_pc/core.lvl", b"maps")]);
        let shader = seven(&[
            ("shader patch.yml", b"Enable User Effects Config: yes\n"),
            ("invented_preset.spfx", b"invented"),
            ("data/shaderpatch/shaders.lvl", b"ucfb"),
            ("data/shaderpatch/bin/redist.exe", b"MZ"),
            ("d3d9.dll", b"MZ"),
            ("Shader Patch Installer.exe", b"MZ"),
            ("shader patch readme.txt", b"invented"),
        ]);
        let info = format!(
            "Archive=maps.7z\nTitle=Invented Pack Part 1 - Maps\nExtra=shaderpatch.7z|{}|{}|7|Shaderpatch\n\
             Extra=extra.7z|1|2|7|Invented Extra\n",
            main.len(),
            shader.len()
        );
        let maps = part_bin(&main, &info, &[shader.as_slice(), &[0u8; 64]].concat());
        let sides = part_bin(&seven(&[("data/_lvl_pc/side/aaa.lvl", b"sides")]), "Archive=sides.7z\nTitle=Invented Pack Part 2: Sides\n", &[]);
        let bundle = root.join("Downloads").join("Invented_Pack_Bundle.zip");
        fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        zip(&bundle, &[
            ("Invented Pack Installer.exe", &launcher()),
            ("Invented Pack Part 2 - Sides.bin", &sides),
            ("Invented Pack Part 1 - Maps.bin", &maps),
            ("Manual.html", b"<p>invented</p>"),
        ]);

        // On its own (no catalogue): one mod, the parts in their order.
        let seen = ctx.inspect_source(&bundle).unwrap();
        assert_eq!(seen.parts.iter().map(|p| (p.kind.as_str(), p.title.as_str())).collect::<Vec<_>>(),
                   [("7z", "Invented Pack Part 1 - Maps"), ("7z", "Invented Pack Part 2: Sides")]);
        assert!(seen.warnings.iter().any(|w| w.contains("\"Invented Pack Installer.exe\") is never run")), "{:?}", seen.warnings);
        assert!(seen.warnings.iter().any(|w| w.contains("optional extra \"Invented Extra\"")), "{:?}", seen.warnings);
        assert!(seen.warnings.iter().any(|w| w.contains("Shader Patch packed with \"Invented Pack Part 1 - Maps\"")), "{:?}", seen.warnings);
        assert!(seen.left_out.is_empty() && seen.file_count == 5, "{:?} {}", seen.left_out, seen.file_count);
        assert!(!seen.replaces.iter().any(|r| r.target.contains("shaders")), "{:?}", seen.replaces);
        let shader_data = ["shader patch.yml", "invented_preset.spfx", "data/shaderpatch/shaders.lvl"];
        let shader_programs = ["d3d9.dll", "Shader Patch Installer.exe", "data/shaderpatch/bin/redist.exe", "shader patch readme.txt"];
        let alone = install(&ctx, &bundle, Some("alone"));
        assert_eq!(fs::read(alone.dir.join("source/data/_lvl_pc/side/aaa.lvl")).unwrap(), b"sides");
        assert!(!alone.dir.join("source/Invented Pack Installer.exe").exists());
        assert!(shader_data.iter().all(|f| alone.dir.join("source").join(f).is_file()));
        assert!(!shader_programs.iter().any(|f| alone.dir.join("source").join(f).exists()));

        // A part given by itself is known by its description, and keeps the same files.
        let part_alone = root.join("Invented Pack Part 1 - Maps.bin");
        fs::write(&part_alone, &maps).unwrap();
        let single = install(&ctx, &part_alone, Some("single"));
        assert_eq!(single.record.parts.iter().map(|p| p.kind.as_str()).collect::<Vec<_>>(), ["7z"]);
        assert_eq!(fs::read(single.dir.join("source/data/shaderpatch/shaders.lvl")).unwrap(), b"ucfb");
        assert!(shader_data.iter().all(|f| single.dir.join("source").join(f).is_file()));
        assert!(!shader_programs.iter().any(|f| single.dir.join("source").join(f).exists()));

        // As a catalogue package: the bundle gives parts 1 and 2, the extra part comes apart.
        let catalog = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-invented-pack", "game": "swbf2", "name": "Invented Pack", "download_urls": [],
             "file_names": ["Invented_Pack_Bundle.zip", "Invented Pack Installer.exe"],
             "identify": {"archives": ["maps.7z", "sides.7z"]},
             "parts": [
                {"name": "Maps", "file_names": ["Invented Pack Part 1 - Maps.exe"]},
                {"name": "Sides", "file_names": ["Invented Pack Part 2 - Sides.exe"]},
                {"name": "Extra", "optional": true, "file_names": ["Invented_Extra.zip"]}]}]});
        let entry = &catalogue::parse_and_sanitize_catalogue(catalog.to_string().as_bytes()).unwrap().mods[0];
        let first = ctx.install_catalogue_file(entry, &bundle, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(first.record.parts.iter().map(|p| (p.part, p.order)).collect::<Vec<_>>(), [(1, 1), (2, 1)]);
        assert!(first.missing_parts.is_empty());
        assert_eq!(first.record.package_parts, ["Maps", "Sides"]);
        assert!(!first.record.problems.iter().any(|note| note.starts_with(PARTS_STILL_TO_ADD)));

        let loose = root.join("loose");
        fs::create_dir_all(&loose).unwrap();
        let exe = loose.join("Invented Pack Installer.exe");
        fs::write(&exe, launcher()).unwrap();
        assert!(ctx.inspect_catalogue_file(entry, &exe).unwrap_err().contains(".bin files"));
        fs::write(loose.join("Invented Pack Part 1 - Maps.bin"), &maps).unwrap();
        fs::write(loose.join("Invented Pack Part 2 - Sides.bin"), &sides).unwrap();
        assert_eq!(ctx.inspect_catalogue_file(entry, &loose).unwrap().suggested_id, entry.id);
        assert_eq!(loose_package(&loose, std::slice::from_ref(entry)).unwrap().1.len(), 2);
        let inspection = ctx.inspect_catalogue_file(entry, &exe).unwrap();
        assert_eq!(inspection.parts.len(), 2);
        assert!(!inspection.warnings.iter().any(|note| note.starts_with(PARTS_STILL_TO_ADD)));
        let again = ctx.install_catalogue_file(entry, &exe, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(again.record.parts.len(), 2);
        assert!(again.missing_parts.is_empty());
        assert!(!again.dir.join("source/Invented Pack Installer.exe").exists());
        let extra = root.join("Later").join("Invented_Extra.zip");
        fs::create_dir_all(extra.parent().unwrap()).unwrap();
        let program = paquet(&seven(&[("addon/XTR/addme.script", LUA50), ("addon/XTR/data/_lvl_pc/xtr/xtr.lvl", b"ucfb")]), "Invented Extra", &[]);
        zip(&extra, &[("Invented Extra.exe", &program)]);
        let whole = ctx.install_catalogue_file(entry, &extra, &CancelToken::new(), |_| {}).unwrap();
        assert!(whole.missing_parts.is_empty());
        assert_eq!(whole.record.parts.iter().map(|p| p.part).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(fs::read(whole.dir.join("source/data/_lvl_pc/side/aaa.lvl")).unwrap(), b"sides");
        assert!(whole.dir.join("source/addon/XTR/addme.script").is_file());

        // The installer alone, without its parts, says what to add.
        let lone = root.join("lone.zip");
        zip(&lone, &[("Invented Pack Installer.exe", &launcher()), ("Manual.html", b"<p>invented</p>")]);
        assert!(ctx.inspect_source(&lone).unwrap_err().contains(".bin files"));
        let _ = fs::remove_dir_all(&root);
    }

    // A new release whose parts are renamed and resized is known by what its files say: found
    // in Downloads, offered as an update of the installed mod, numbered by the package itself
    // (a part the catalogue does not list installs too), and installed under the same id with
    // the player's choices kept. A lookalike name that says nothing is not taken as a part.
    #[test]
    fn a_renamed_new_release_is_found_and_updates_the_installed_mod() {
        use crate::mods::installer::tests::{launcher, part_bin, seven};
        let root = temp("new-release");
        let ctx = context(&root, [true, true]);
        let downloads = root.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let part = |file: &str, body: &[u8], info: &str| {
            part_bin(&seven(&[(file, body)]), info, &[])
        };
        let november = downloads.join("Invented_Pack_November.zip");
        zip(&november, &[
            ("Invented Pack Installer.exe", &launcher()),
            ("Invented Pack Part 1 - Maps.bin", &part("data/_lvl_pc/side/aaa.lvl", b"maps 1", "Archive=maps.7z\nTitle=Invented Pack Part 1 - Maps\nVersion=231126\n")),
            ("Invented Pack Part 2 - Sides.bin", &part("data/_lvl_pc/side/bbb.lvl", b"sides 1", "Archive=sides.7z\nTitle=Invented Pack Part 2 - Sides\nVersion=231126\n")),
        ]);
        let listed = fs::metadata(&november).unwrap().len() as f64;
        let catalog = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-invented-pack", "game": "swbf2", "name": "Invented Pack", "download_urls": [],
             "listed_size_bytes": listed, "file_names": ["Invented_Pack_November.zip"],
             "identify": {"titles": ["Invented Pack"], "products": ["Invented Pack"], "archives": ["maps.7z", "sides.7z"],
                          "file_names": ["Invented_Pack_*", "Invented Pack *"]},
             "parts": [
                {"name": "Maps", "file_names": ["Invented Pack Part 1 - Maps.bin"], "identify": {"archives": ["maps.7z"]}},
                {"name": "Sides", "file_names": ["Invented Pack Part 2 - Sides.bin"], "identify": {"archives": ["sides.7z"]}}]}]});
        let parsed = catalogue::parse_and_sanitize_catalogue(catalog.to_string().as_bytes()).unwrap();
        let entry = &parsed.mods[0];
        let first = ctx.install_catalogue_file(entry, &november, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(first.record.package_version.as_deref(), Some("231126"));
        ctx.set_enabled(&entry.id, true).unwrap();
        let state = fs::read(ctx.mods_dir.join(MOD_STATE_FILE)).unwrap();

        // June 2027: other names, other sizes, the parts in another order, one part whose title
        // gives no number (its archive's name does) and a third the catalogue does not list.
        let june = downloads.join("Invented_Pack_June_2027.zip");
        // Bytes that do not pack smaller.
        let mut seed = 0x9e37_79b9_u32;
        let filler: Vec<u8> = (0..64 * 1024)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed.to_le_bytes()[0]
            })
            .collect();
        zip(&june, &[
            ("Invented_Pack_Setup_June_2027.exe", &launcher()),
            ("ip_2027_c.bin", &part("data/_lvl_pc/side/ccc.lvl", b"space 2", "Archive=space.7z\nTitle=Invented Pack Part 3 - Space\nVersion=010627\n")),
            ("ip_2027_b.bin", &part("data/_lvl_pc/side/bbb.lvl", b"sides 2", "Archive=sides.7z\nTitle=Invented Pack Sides\nVersion=010627\n")),
            ("ip_2027_a.bin", &part("data/_lvl_pc/side/aaa.lvl", &[b"maps 2".as_slice(), &filler].concat(), "Archive=maps.7z\nTitle=Invented Pack Part 1 - Maps\nVersion=010627\n")),
        ]);
        assert!((fs::metadata(&june).unwrap().len() as f64) > listed * 1.5, "not near the listed size");
        // A lookalike name with no part description after it (an ordinary archive), and one with nothing in it.
        fs::write(downloads.join("Invented_Pack_June_2027_Part4.bin"), seven(&[("data/_lvl_pc/side/zzz.lvl", b"not a part")])).unwrap();
        fs::write(downloads.join("Invented_Pack_June_2027_Part5.bin"), vec![0u8; 4096]).unwrap();

        let found = catalogue::match_downloads(&downloads, &parsed);
        let names: Vec<(&str, bool)> = found.iter().map(|m| (m.path.file_name().unwrap().to_str().unwrap(), m.by_content)).collect();
        assert_eq!(names, [("Invented_Pack_June_2027.zip", true), ("Invented_Pack_November.zip", true)], "lookalikes are not parts");
        let update = found.iter().find(|m| m.path == june).unwrap();
        assert!(ctx.is_update(update), "a release the mod did not come from, downloaded after it");
        assert!(!ctx.is_update(found.iter().find(|m| m.path == november).unwrap()), "the release it came from");
        // A part given loose says its release: another than the installed one, come after it
        // (010627, day first, is a smaller number than 231126).
        let loose = root.join("Loose").join("ip_2027_a.bin");
        fs::create_dir_all(loose.parent().unwrap()).unwrap();
        fs::write(&loose, part("data/_lvl_pc/side/aaa.lvl", b"maps 2", "Archive=maps.7z\nTitle=Invented Pack Maps\nVersion=010627\n")).unwrap();
        let said = catalogue::match_download(&loose, &parsed.mods).unwrap();
        assert_eq!((said.part, said.version.as_deref(), said.by_content), (Some(1), Some("010627"), true));
        assert!(ctx.is_update(&said));

        let seen = ctx.inspect_catalogue_file(entry, &june).unwrap();
        assert_eq!(seen.parts.iter().map(|p| p.part).collect::<Vec<_>>(), [1, 2, 3], "numbered by the package");
        let updated = ctx.install_catalogue_file(entry, &june, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(updated.record.id, entry.id, "an update of the installed mod");
        assert_eq!(updated.record.package_version.as_deref(), Some("010627"));
        assert_eq!(updated.record.parts.iter().map(|p| (p.part, p.archive.as_deref())).collect::<Vec<_>>(),
                   [(1, Some("maps.7z")), (2, Some("sides.7z")), (3, Some("space.7z"))]);
        assert!(updated.missing_parts.is_empty() && !updated.record.problems.iter().any(|p| p.contains("releases")), "{:?}", updated.record.problems);
        let side = updated.dir.join("source/data/_lvl_pc/side");
        assert!(fs::read(side.join("aaa.lvl")).unwrap().starts_with(b"maps 2"));
        assert_eq!(fs::read(side.join("bbb.lvl")).unwrap(), b"sides 2");
        assert_eq!(fs::read(side.join("ccc.lvl")).unwrap(), b"space 2");
        assert_eq!(fs::read(ctx.mods_dir.join(MOD_STATE_FILE)).unwrap(), state, "the player's choices are kept");
        let listed = ctx.list_installed().unwrap();
        assert_eq!((listed.len(), listed[0].enabled), (1, true));
        assert!(!ctx.is_update(&catalogue::match_download(&june, &parsed.mods).unwrap()), "installed from it now");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_matching_download_name_cannot_turn_an_ordinary_nested_zip_into_a_remaster_part() {
        let root = temp("unrelated-zip");
        let ctx = context(&root, [true, true]);
        let entry = bundled_catalogue().mods.into_iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let unrelated = root.join("BF2_Remaster_Compatibility.zip");
        zip(&unrelated, &[("side/aaa.lvl", b"invented")]);
        let nested = fs::read(&unrelated).unwrap();
        // Named after the Remaster, or holding a file that is: still mods of their own.
        let own: [&[(&str, &[u8])]; 3] = [
            &[("side/aaa.lvl", b"invented")],
            &[("side/aaa.lvl", b"invented"), ("BF2 Remaster Configurator.exe", b"MZ")],
            &[("Part 1.zip", &nested)],
        ];
        for files in own {
            zip(&unrelated, files);
            assert!(ctx.catalogue_part_entry(&unrelated).is_none());
            assert_ne!(ctx.inspect_source(&unrelated).unwrap().suggested_id, entry.id);
        }
        // Picked while the Remaster is awaited, or under its exact file name, it is refused.
        let refusal = ctx.inspect_catalogue_file(&entry, &unrelated).unwrap_err();
        assert!(refusal.contains("doesn't match") && refusal.contains(&entry.file_names[0]), "{refusal}");
        assert!(ctx.install_catalogue_file(&entry, &unrelated, &CancelToken::new(), |_| {}).is_err());
        let exact = root.join(&entry.file_names[0]);
        zip(&exact, &[("side/aaa.lvl", b"invented")]);
        assert_eq!(ctx.catalogue_part_entry(&exact).unwrap().id, entry.id);
        assert!(ctx.inspect_catalogue_file(&entry, &exact).unwrap_err().contains("No package installers"));
        zip(&exact, &[("Part 1.zip", &nested)]);
        assert!(ctx.inspect_catalogue_file(&entry, &exact).unwrap_err().contains("Part 1.zip is not a recognized part"));
        assert!(ctx.list_installed().unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_numbered_part_is_not_the_optional_addon_even_when_its_archive_is_damaged() {
        use crate::mods::installer::tests::{part_bin, seven};
        let root = temp("future-part");
        let ctx = context(&root, [true, true]);
        let entry = bundled_catalogue().mods.into_iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let path = root.join("new.bin");
        let archive = seven(&[("side/aaa.lvl", b"invented")]);
        let title = "Battlefront 2 Remaster Part 4";
        let outer = root.join("BF2_Remaster_Future.zip");
        let inner = format!("{title}.bin");
        // Identical display titles. Only the second one comes from a part's trailer.
        zip(&outer, &[(&inner, &archive)]);
        assert!(ctx.inspect_catalogue_file(&entry, &outer).is_err());
        let titled = part_bin(&archive, &format!("Title={title}\n"), &[]);
        zip(&outer, &[(&inner, &titled)]);
        let seen = ctx.inspect_catalogue_file(&entry, &outer).unwrap();
        assert_eq!(seen.parts[0].title, title);
        assert_eq!(seen.parts[0].listed_as, None);
        fs::remove_file(outer).unwrap();
        fs::write(&path, titled).unwrap();
        assert_eq!(ctx.inspect_catalogue_file(&entry, &path).unwrap().parts[0].title, title);
        let info = "Archive=extra.7z\nTitle=Battlefront 2 Remaster Part 4\nVersion=150327\n";
        fs::write(&path, part_bin(&archive, info, &[])).unwrap();
        let seen = ctx.inspect_catalogue_file(&entry, &path).unwrap();
        assert_eq!(seen.parts[0].listed_as, None);
        fs::write(&path, part_bin(&archive[..10], info, &[])).unwrap();
        assert_eq!(catalogue::match_download(&path, std::slice::from_ref(&entry)).unwrap().part, Some(4));
        let refusal = ctx.inspect_catalogue_file(&entry, &path).unwrap_err();
        assert!(refusal.contains(&entry.file_names[0]) && !refusal.contains("Umbara") && !refusal.contains("add-on"), "{refusal}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_complete_main_download_beats_a_loose_unversioned_neighbor_and_mixed_updates_are_flagged() {
        use crate::mods::installer::tests::{paquet, part_bin, seven};
        let root = temp("mixed-main");
        let ctx = context(&root, [true, true]);
        let entry = bundled_catalogue().mods.into_iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let downloads = root.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let bundle = downloads.join(&entry.file_names[0]);
        let bins: Vec<_> = ["maps", "sides", "spacemaps"].iter().enumerate().map(|(index, name)| {
            let info = format!("Archive={name}.7z\nTitle=Battlefront 2 Remaster Part {}\nVersion=231126\n", index + 1);
            part_bin(&seven(&[(&format!("data/_lvl_pc/side/{name}.lvl"), b"new")]), &info, &[])
        }).collect();
        let entries: Vec<(&str, &[u8])> = bins.iter().enumerate().map(|(index, bytes)| {
            let name = entry.parts[index].file_names.iter().find(|name| name.ends_with(".bin")).unwrap();
            (name.as_str(), bytes.as_slice())
        }).collect();
        zip(&bundle, &entries);
        // A fresh profile with just the one Featured download. The synthetic
        // payload exercises inspection and installation without game files.
        let clean = context(&root.join("clean"), [true, true]);
        assert_eq!(clean.catalogue_part_entry(&bundle).unwrap().id, entry.id);
        let seen = clean.inspect_catalogue_file(&entry, &bundle).unwrap();
        assert_eq!(seen.parts.len(), 3);
        assert!(!seen.warnings.iter().any(|w| is_failure(w)));
        let base = clean.install_catalogue_file(&entry, &bundle, &CancelToken::new(), |_| {}).unwrap();
        assert!(base.missing_parts.is_empty() && base.release_conflict().is_none());
        assert_eq!(base.record.package_version.as_deref(), Some("231126"));
        assert_eq!(base.record.parts.len(), 3);
        let dlc = downloads.join(&entry.parts[3].file_names[0]);
        let extra = seven(&[("addon/UMB/addme.script", LUA50), ("addon/UMB/data/_lvl_pc/umb/umb.lvl", b"ucfb")]);
        zip(&dlc, &[("BF2 Remaster DLC Installer - Umbara Update.exe", &paquet(&extra, "Battlefront 2 Remaster DLC", &[]))]);
        let both = ctx.inspect_catalogue_file(&entry, &bundle).unwrap();
        assert_eq!(both.parts.len(), 4);
        assert_eq!(both.parts[3].listed_as.as_deref(), Some("Umbara DLC"));
        assert!(!both.warnings.iter().any(|w| is_failure(w)));
        let older = downloads.join(&entry.parts[1].file_names[0]);
        fs::write(&older, paquet(&seven(&[("data/_lvl_pc/side/sides.lvl", b"old")]), "Battlefront 2 Remaster Part 2", &[])).unwrap();
        let full = ctx.install_catalogue_file(&entry, &dlc, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(full.record.package_version.as_deref(), Some("231126"), "{:?}", full.record.parts);
        assert_eq!(fs::read(full.dir.join("source/data/_lvl_pc/side/sides.lvl")).unwrap(), b"new");
        assert!(full.record.parts.iter().all(|p| p.sha256.is_some() && p.download_sha256.is_some()));
        assert!(!full.record.provides.is_empty());
        assert!(full.release_conflict().is_none(), "optional DLC can have no version");
        let generation = ctx.current_generation(GameFamily::Swbf2);
        let prior = full.dir.join("prepared").join(generation.to_string());
        fs::create_dir_all(&prior).unwrap();
        fs::write(prior.join("keep"), b"prepared").unwrap();
        let mut active = full.record.clone();
        active.prepared_generation = Some(generation);
        write_mod_record(&full.dir, &active).unwrap();
        let mixed = ctx.install_catalogue_file(&entry, &older, &CancelToken::new(), |_| {}).unwrap();
        assert!(mixed.record.problems.iter().any(|s| s.starts_with(PARTS_FROM_RELEASES) && s.contains("unversioned")));
        assert_eq!(mixed.record.package_version, None);
        assert_eq!(mixed.record.version, "Mixed releases");
        assert!(mixed.record.prepared_stale);
        let mut legacy = mixed.record.clone();
        legacy.problems.clear();
        write_mod_record(&mixed.dir, &legacy).unwrap();
        let problem = ctx.prepare_mod(&legacy.id, &CancelToken::new(), |_| panic!("must not start")).unwrap_err();
        assert_eq!(mixed.release_conflict(), Some(problem.as_str()));
        assert_eq!(ctx.list_installed().unwrap()[0].release_conflict(), Some(problem.as_str()));
        assert_eq!(fs::read(prior.join("keep")).unwrap(), b"prepared");
        assert!(!prior.with_extension("work").exists());
        let restored = ctx.install_catalogue_file(&entry, &bundle, &CancelToken::new(), |_| {}).unwrap();
        assert!(restored.release_conflict().is_none());
        assert_eq!(fs::read(prior.join("keep")).unwrap(), b"prepared");
        fs::remove_dir_all(mixed.dir.join("parts/4-1")).unwrap();
        fs::remove_file(&dlc).unwrap();
        let missing = ctx.inspect_catalogue_file(&entry, &bundle).unwrap_err();
        assert!(missing.contains("Missing installed part Umbara DLC") && missing.contains(&entry.parts[3].file_names[0]));
        assert!(!missing.contains("by itself"), "{missing}");
        fs::write(&dlc, b"unfinished").unwrap();
        let damaged = ctx.inspect_catalogue_file(&entry, &bundle).unwrap_err();
        assert!(damaged.contains(&entry.parts[3].file_names[0]) && damaged.contains("Replace this add-on"), "{damaged}");
        assert!(!damaged.contains("by itself"));

        let partial = context(&root.join("partial"), [true, true]);
        let side = root.join(entries[1].0);
        fs::write(&side, &bins[1]).unwrap();
        let installed = partial.install_catalogue_file(&entry, &side, &CancelToken::new(), |_| {}).unwrap();
        assert!(installed.record.provides.is_empty());
        let maps = root.join(entries[0].0);
        fs::write(&maps, &bins[0]).unwrap();
        // The missing part arrived later. A filesystem timestamp can round
        // down to before the install even when the write happened after it.
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        fs::File::options().write(true).open(&maps).unwrap().set_modified(later).unwrap();
        assert!(partial.is_update(&catalogue::match_download(&maps, &[entry]).unwrap()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_legacy_warning_for_an_independently_versioned_addon_does_not_block_preparation() {
        let root = temp("legacy-addon-version");
        let ctx = context(&root, [true, true]);
        let entry = bundled_catalogue().mods.into_iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let all: Vec<_> = entry.parts.iter().map(|part| part.name.clone()).collect();
        let mut parts: Vec<_> = all.iter().enumerate().map(|(i, name)| serde_json::json!({
            "part": i + 1, "order": 1, "fileName": format!("part-{}.bin", i + 1), "title": name,
            "kind": "7z", "listedAs": name, "version": if entry.parts[i].optional { "100326" } else { "231126" }
        })).collect();
        let old_note = format!("{PARTS_FROM_RELEASES} (100326, 231126): add the other parts of the newest release from the mod's page.");
        let prepare = || ctx.prepare_mod(&entry.id, &CancelToken::new(), |_| panic!("no toolchain")).unwrap_err();
        for names in [entry.required_part_names(), all.clone()] {
            put_record(&ctx, &entry.id, serde_json::json!({
                "packageParts": names, "parts": parts, "problems": [old_note, "Other note"],
                "replaces": [{"kind": "side", "target": "side/rep.lvl"}]
            }));
            let listed = ctx.list_installed().unwrap().remove(0);
            assert_eq!(listed.record.problems, ["Other note"]);
            assert!(listed.release_conflict().is_none() && listed.missing_parts.is_empty() && listed.needs_prepare());
            assert_eq!(prepare(), "The preparation tools are not available.");
        }
        parts[1]["version"] = serde_json::json!("010526");
        put_record(&ctx, &entry.id, serde_json::json!({"packageParts": all, "parts": parts, "problems": [old_note]}));
        let blocked = prepare();
        assert!(blocked.contains("010526") && !blocked.contains("100326"));
        assert_eq!(ctx.list_installed().unwrap()[0].release_conflict(), Some(blocked.as_str()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn expanded_parts_resolve_in_install_order_and_keep_unique_files() {
        let root = temp("expanded-parts");
        let ctx = context(&root, [true, true]);
        for (index, names) in [["Part 2 - Sides", "Part 3 - Space"], ["sides", "spacemaps"]].iter().enumerate() {
            let folder = root.join(index.to_string());
            for (name, bytes) in names.iter().zip([b"two".as_slice(), b"three"]) {
                let at = folder.join(name).join("data/_lvl_pc/fpm/all");
                fs::create_dir_all(&at).unwrap();
                fs::write(at.join("allfalcon.lvl"), bytes).unwrap();
                fs::write(at.join(format!("{name}.lvl")), bytes).unwrap();
            }
            let skins = folder.join(names[0]).join("data/_lvl_pc/SIDE/Skinchanger");
            fs::create_dir_all(&skins).unwrap();
            fs::write(skins.join("scout.texture"), b"picture").unwrap();
            let seen = ctx.inspect_source(&folder).unwrap();
            assert!(seen.warnings.iter().any(|w| w.contains("Skinchanger .texture")));
            assert!(seen.warnings.iter().any(|w| w.contains("allfalcon.lvl") && w.contains(names[1])));
            let resolved = detect::resolve_replacement_sources(&folder, &[], &seen.data_roots).unwrap();
            assert_eq!(resolved.len(), 3);
            assert_eq!(fs::read(&resolved["fpm/all/allfalcon.lvl"]).unwrap(), b"three");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_expanded_upgrade_respects_a_chosen_root_and_separate_packages() {
        let root = temp("expanded-choice");
        let sides = "A/Sides/data/_lvl_pc";
        for folder in [sides, "B/SpaceMaps/data/_lvl_pc"] {
            let dir = root.join(folder).join("side");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("rep.lvl"), folder).unwrap();
        }
        let mut chosen: ModRecord = serde_json::from_value(serde_json::json!({
            "id": "chosen", "name": "Chosen", "game": "swbf2", "preparedGeneration": 20,
            "dataRoots": [sides], "replaces": [{"kind": "side", "target": "side/rep.lvl"}],
            "problems": ["Used the files in \"A/Sides\". Not used: \"B/SpaceMaps\", another copy of the same files."]
        })).unwrap();
        assert!(!detect::recover_expanded_parts(&root, &mut chosen).unwrap(), "unrelated folders");
        fs::rename(root.join("B/SpaceMaps"), root.join("A/SpaceMaps")).unwrap();
        assert!(!detect::recover_expanded_parts(&root, &mut chosen).unwrap(), "a new sibling was never set aside");
        chosen.problems = vec!["Used the files in \"A/SpaceMaps\". Not used: \"A/Sides\", another copy of the same files.".into()];
        assert!(!detect::recover_expanded_parts(&root, &mut chosen).unwrap(), "the user changed the original choice");
        chosen.problems.clear();
        assert!(!detect::recover_expanded_parts(&root, &mut chosen).unwrap(), "an explicit root selection");
        assert_eq!(chosen.data_roots, [sides]);
        let _ = fs::remove_dir_all(root);
    }

    // An update keeps the installed parts it does not bring: a new release of the main package
    // given alone keeps the installed add-on and says so, and a later package that numbers its
    // own part 4 adds it beside the add-on the catalogue lists fourth instead of replacing it.
    #[test]
    fn an_update_keeps_installed_parts_it_does_not_bring() {
        use crate::mods::installer::tests::{launcher, paquet, part_bin, seven};
        fn parts(m: &InstalledMod) -> Vec<(u32, &str)> {
            m.record.parts.iter().map(|p| (p.part, p.listed_as.as_deref().unwrap_or(""))).collect()
        }
        let root = temp("keep-parts");
        let ctx = context(&root, [true, true]);
        let catalog = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-invented-pack", "game": "swbf2", "name": "Invented Pack", "download_urls": [],
             "identify": {"titles": ["Invented Pack"], "file_names": ["Invented_Pack_*"]},
             "parts": [
                {"name": "Part 1: maps", "identify": {"archives": ["maps.7z"]}},
                {"name": "Part 2: sides", "identify": {"archives": ["sides.7z"]}},
                {"name": "Part 3: space", "identify": {"archives": ["space.7z"]}},
                {"name": "Umbara DLC", "file_names": ["Invented_Pack_DLC_Umbara.zip"], "identify": {"titles": ["DLC"]}}]}]});
        let entry = &catalogue::parse_and_sanitize_catalogue(catalog.to_string().as_bytes()).unwrap().mods[0];
        // A release of the main package: its parts beside its installer program, in one zip.
        let release = |dir: &str, version: &str, archives: &[&str]| {
            let bins: Vec<(String, Vec<u8>)> = archives
                .iter()
                .enumerate()
                .map(|(index, archive)| {
                    let (n, stem) = (index + 1, archive.trim_end_matches(".7z"));
                    let info = format!("Archive={archive}\nTitle=Invented Pack Part {n} - {stem}\nVersion={version}\n");
                    let body = seven(&[(&format!("data/_lvl_pc/side/{stem}.lvl"), version.as_bytes())]);
                    (format!("Invented Pack Part {n} - {stem}.bin"), part_bin(&body, &info, &[]))
                })
                .collect();
            let program = launcher();
            let mut entries: Vec<(&str, &[u8])> = vec![("Invented Pack Installer.exe", program.as_slice())];
            entries.extend(bins.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())));
            let path = root.join(dir).join(format!("Invented_Pack_{version}.zip"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            zip(&path, &entries);
            path
        };
        let main = ["maps.7z", "sides.7z", "space.7z"];
        let november = release("November", "231126", &main);
        ctx.install_catalogue_file(entry, &november, &CancelToken::new(), |_| {}).unwrap();
        let dlc = root.join("DLC").join("Invented_Pack_DLC_Umbara.zip");
        fs::create_dir_all(dlc.parent().unwrap()).unwrap();
        let umbara = seven(&[("addon/UMB/addme.script", LUA50), ("addon/UMB/data/_lvl_pc/umb/umb.lvl", b"ucfb umbara")]);
        zip(&dlc, &[("Invented Pack DLC Installer.exe", &paquet(&umbara, "Invented Pack DLC Installer Umbara", &[]))]);
        let with_dlc = ctx.install_catalogue_file(entry, &dlc, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(parts(&with_dlc), [(1, "Part 1: maps"), (2, "Part 2: sides"), (3, "Part 3: space"), (4, "Umbara DLC")]);
        assert!(with_dlc.missing_parts.is_empty());
        assert!(!with_dlc.record.problems.iter().any(|p| p.starts_with("Kept from")), "adding a part is not an update");

        // A new release of the main package, alone in its folder: the add-on stays.
        let june = release("June", "010627", &main);
        let updated = ctx.install_catalogue_file(entry, &june, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(parts(&updated), [(1, "Part 1: maps"), (2, "Part 2: sides"), (3, "Part 3: space"), (4, "Umbara DLC")]);
        assert_eq!(updated.record.package_version.as_deref(), Some("010627"));
        assert!(updated.record.problems.iter().any(|p| p == "Kept from your installed copy: Umbara DLC."), "{:?}", updated.record.problems);
        let source = updated.dir.join("source");
        assert_eq!(fs::read(source.join("data/_lvl_pc/side/maps.lvl")).unwrap(), b"010627");
        assert_eq!(fs::read(source.join("addon/UMB/data/_lvl_pc/umb/umb.lvl")).unwrap(), b"ucfb umbara");

        // A future package with a part 4 of its own: a new part, after which the add-on goes.
        let future = release("Future", "150128", &["maps.7z", "sides.7z", "space.7z", "vehicles.7z"]);
        let seen = ctx.inspect_catalogue_file(entry, &future).unwrap();
        assert_eq!(seen.parts.iter().map(|p| p.part).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert!(seen.warnings.iter().any(|w| w == "Kept from your installed copy: Umbara DLC."), "{:?}", seen.warnings);
        let five = ctx.install_catalogue_file(entry, &future, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(parts(&five), [(1, "Part 1: maps"), (2, "Part 2: sides"), (3, "Part 3: space"), (4, ""), (5, "Umbara DLC")]);
        assert!(five.missing_parts.is_empty(), "{:?}", five.missing_parts);
        let source = five.dir.join("source");
        assert_eq!(fs::read(source.join("data/_lvl_pc/side/vehicles.lvl")).unwrap(), b"150128");
        assert_eq!(fs::read(source.join("addon/UMB/data/_lvl_pc/umb/umb.lvl")).unwrap(), b"ucfb umbara");
        assert_eq!(ctx.list_installed().unwrap().len(), 1);

        // The add-on downloaded beside such a package is not taken for its part 4 either.
        let beside = root.join("Again");
        fs::create_dir_all(&beside).unwrap();
        fs::copy(&future, beside.join("Invented_Pack_150128.zip")).unwrap();
        fs::copy(&dlc, beside.join("Invented_Pack_DLC_Umbara.zip")).unwrap();
        let both = ctx.inspect_catalogue_file(entry, &beside.join("Invented_Pack_150128.zip")).unwrap();
        let listed: Vec<(u32, &str)> = both.parts.iter().map(|p| (p.part, p.listed_as.as_deref().unwrap_or(""))).collect();
        assert_eq!(listed, [(1, "Part 1: maps"), (2, "Part 2: sides"), (3, "Part 3: space"), (4, ""), (5, "Umbara DLC")]);
        assert!(!both.warnings.iter().any(|w| w.starts_with("Kept from")), "the add-on comes from beside it: {:?}", both.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    // Releases go by when they arrive, never by their numbers, which follow no one format: the
    // November 2026 parts say 231126 (day first), so a March 2027 release says 150327 and a
    // December 2027 one 011227. Each new release is an update of the one installed and an older
    // one downloaded before the install is not; among downloads side by side the latest release
    // to arrive is the one installed; the record keeps the release installed.
    #[test]
    fn releases_go_by_arrival_not_by_their_numbers() {
        use crate::mods::installer::tests::{part_bin, seven};
        let root = temp("arrival");
        let ctx = context(&root, [true, true]);
        let catalog = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-invented-pack", "game": "swbf2", "name": "Invented Pack", "download_urls": [],
             "identify": {"titles": ["Invented Pack"], "file_names": ["Invented_Pack_*"]},
             "parts": [
                {"name": "Part 1: maps", "identify": {"archives": ["maps.7z"]}},
                {"name": "Part 2: sides", "identify": {"archives": ["sides.7z"]}},
                {"name": "Part 3: space", "identify": {"archives": ["space.7z"]}}]}]});
        let parsed = catalogue::parse_and_sanitize_catalogue(catalog.to_string().as_bytes()).unwrap();
        let entry = &parsed.mods[0];
        let start = SystemTime::now();
        let at = |minutes: u32| start + std::time::Duration::from_secs(60) * minutes;
        // A release's parts 1 and 2 as loose files in `dir`, arriving `minutes` after the start;
        // its part 1.
        let release = |dir: &Path, version: &str, minutes: u32| -> PathBuf {
            fs::create_dir_all(dir).unwrap();
            let mut paths = Vec::new();
            for (n, stem) in [(1, "maps"), (2, "sides")] {
                let info = format!("Archive={stem}.7z\nTitle=Invented Pack Part {n} - {stem}\nVersion={version}\n");
                let body = seven(&[(&format!("data/_lvl_pc/side/{stem}.lvl"), version.as_bytes())]);
                let path = dir.join(format!("Invented_Pack_{version}_Part{n}.bin"));
                fs::write(&path, part_bin(&body, &info, &[])).unwrap();
                fs::File::options().write(true).open(&path).unwrap().set_modified(at(minutes)).unwrap();
                paths.push(path);
            }
            paths.swap_remove(0)
        };
        // The install took place `minutes` after the start.
        let installed_at = |minutes: u32| {
            let dir = ctx.mods_dir.join(&entry.id);
            let mut record = read_mod_record(&dir).unwrap();
            record.installed_at = Some(iso_timestamp(at(minutes)));
            write_mod_record(&dir, &record).unwrap();
        };
        let found = |path: &Path| catalogue::match_download(path, &parsed.mods).unwrap();
        let maps = |m: &InstalledMod| fs::read(m.dir.join("source/data/_lvl_pc/side/maps.lvl")).unwrap();

        let downloads = root.join("Downloads");
        let november = release(&downloads, "231126", 60);
        let first = ctx.install_catalogue_file(entry, &november, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(first.record.package_version.as_deref(), Some("231126"));
        installed_at(90);
        let march = release(&downloads, "150327", 120);
        assert!(ctx.is_update(&found(&march)), "a smaller number, a later release");
        assert!(!ctx.is_update(&found(&november)), "the release installed");
        let seen = ctx.inspect_catalogue_file(entry, &march).unwrap();
        assert_eq!(seen.release.as_deref(), Some("150327"), "the sheet's new release");
        let second = ctx.install_catalogue_file(entry, &march, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!((second.record.package_version.as_deref(), maps(&second)), (Some("150327"), b"150327".to_vec()));
        installed_at(150);
        assert!(!ctx.is_update(&found(&november)), "a larger number, downloaded before the release installed");
        let december = release(&downloads, "011227", 180);
        assert!(ctx.is_update(&found(&december)));
        let third = ctx.install_catalogue_file(entry, &december, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!((third.record.package_version.as_deref(), maps(&third)), (Some("011227"), b"011227".to_vec()));
        assert!(!third.record.problems.iter().any(|p| p.contains("releases")), "{:?}", third.record.problems);

        // Side by side, chosen through a part that says no release: the latest release to arrive.
        let side = root.join("Side");
        for (version, minutes) in [("231126", 60), ("150327", 120), ("011227", 180)] {
            release(&side, version, minutes);
        }
        let space = side.join("Invented_Pack_Part3_space.bin");
        let body = seven(&[("data/_lvl_pc/side/space.lvl", b"space".as_slice())]);
        fs::write(&space, part_bin(&body, "Archive=space.7z\nTitle=Invented Pack Part 3 - space\n", &[])).unwrap();
        let fresh = context(&root.join("fresh"), [true, true]);
        let both = fresh.inspect_catalogue_file(entry, &space).unwrap();
        let releases: BTreeSet<Option<&str>> = both.parts.iter().map(|p| p.version.as_deref()).collect();
        assert_eq!((both.release.as_deref(), releases), (Some("011227"), BTreeSet::from([None, Some("011227")])));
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

    #[test]
    fn only_a_failed_preparation_or_a_package_still_incomplete_is_a_failure_and_notes_are_not() {
        let part = |version: &str| ModPart {
            part: 1,
            order: 1,
            file_name: "invented.7z".to_string(),
            inside: None,
            kind: "archive".to_string(),
            title: "Invented".to_string(),
            download_sha256: None,
            sha256: None,
            bytes: 0.0,
            version: Some(version.to_string()),
            archive: None,
            listed_as: None,
        };
        let failures = [
            parts_note(&["Invented Part 2".to_string()]).unwrap(),
            releases_note(&[part("1"), part("2")], &[]).unwrap(),
            format!("{PREPARATION_FAILED}the tools stopped"),
        ];
        assert!(failures.iter().all(|f| is_failure(f)), "{failures:?}");
        let notes = [detect::SHADER_PATCH_NOTE, detect::GAME_UNKNOWN_NOTE, "side/invented.lvl: no battle reads this army."];
        assert!(!notes.iter().any(|n| is_failure(n)), "{notes:?}");
    }

    // Windows' own zipping writes large files as Deflate64 (method 9).
    #[test]
    fn a_deflate64_zip_installs() {
        use std::io::Write as _;
        let root = temp("deflate64");
        let ctx = context(&root, [true, true]);
        let body: Vec<u8> = (0..150_000u32).map(|i| (i % 253) as u8 ^ (i / 1009) as u8).collect();
        // Stored deflate blocks read the same in Deflate64.
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::none());
        encoder.write_all(&body).unwrap();
        let path = root.join("windows-zipped.zip");
        zip_raw(&path, "data/_lvl_pc/side/aaa.lvl", 9, &encoder.finish().unwrap(), &body);
        let installed = install(&ctx, &path, None);
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/side/aaa.lvl")).unwrap(), body);
        let _ = fs::remove_dir_all(&root);
    }

    /// `zip` with its offsets moved on by `by` bytes, as a self-extractor's are when its
    /// writer counts them from the start of the program.
    fn moved_zip(zip: &[u8], by: u32) -> Vec<u8> {
        let mut out = zip.to_vec();
        let end = out.len() - 22;
        let le32 = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let le16 = |b: &[u8], at: usize| usize::from(u16::from_le_bytes(b[at..at + 2].try_into().unwrap()));
        let mut pos = usize::try_from(le32(&out, end + 16)).unwrap();
        for _ in 0..le16(&out, end + 10) {
            let offset = le32(&out, pos + 42) + by;
            out[pos + 42..pos + 46].copy_from_slice(&offset.to_le_bytes());
            pos += 46 + le16(&out, pos + 28) + le16(&out, pos + 30) + le16(&out, pos + 32);
        }
        let central = le32(&out, end + 16) + by;
        out[end + 16..end + 20].copy_from_slice(&central.to_le_bytes());
        out
    }

    // WinRAR's and ZIP self-extracting programs, an archive split into pieces and archives
    // inside a download are read as data: no program runs.
    #[test]
    fn self_extractors_split_archives_and_archives_inside_install() {
        use crate::mods::installer::tests::program;
        let root = temp("formats");
        let ctx = context(&root, [true, true]);
        let exe = |name: &str, archive: &[u8]| {
            let mut out = program(&[(".text", 0x200, 0x200)], &[]);
            out.extend_from_slice(archive);
            fs::write(root.join(name), out).unwrap();
            root.join(name)
        };
        let rar = root.join("inner.rar");
        rar5_stored(&rar, &[("data/_lvl_pc/side/aaa.lvl", b"ucfb rar")], false);
        let installed = install(&ctx, &exe("rar-sfx.exe", &fs::read(&rar).unwrap()), None);
        assert_eq!(installed.record.parts[0].kind, "rar-sfx");
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/side/aaa.lvl")).unwrap(), b"ucfb rar");

        // A ZIP self-extractor, its offsets counted from the archive or from the program.
        let plain = root.join("inner.zip");
        zip(&plain, &[("data/_lvl_pc/side/bbb.lvl", b"ucfb zip")]);
        let bytes = fs::read(&plain).unwrap();
        let installed = install(&ctx, &exe("zip-sfx.exe", &bytes), None);
        assert_eq!(installed.record.parts[0].kind, "zip-sfx");
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/side/bbb.lvl")).unwrap(), b"ucfb zip");
        let moved = exe("zip-sfx-moved.exe", &moved_zip(&bytes, 0x400));
        let installed = install(&ctx, &moved, None);
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/side/bbb.lvl")).unwrap(), b"ucfb zip");

        // A 7z archive split into pieces, added by any of them; a missing piece is named.
        let whole = root.join("whole.7z");
        let body: Vec<u8> = (0..60_000u32).map(|i| (i % 251) as u8 ^ (i / 997) as u8).collect();
        seven_zip(&whole, &[("data/_lvl_pc/side/ccc.lvl", &body)]);
        let bytes = fs::read(&whole).unwrap();
        let (one, two) = bytes.split_at(bytes.len() / 2);
        fs::write(root.join("pieces.7z.001"), one).unwrap();
        fs::write(root.join("pieces.7z.002"), two).unwrap();
        let installed = install(&ctx, &root.join("pieces.7z.002"), None);
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/side/ccc.lvl")).unwrap(), body);
        fs::remove_file(root.join("pieces.7z.002")).unwrap();
        let err = ctx.inspect_source(&root.join("pieces.7z.001")).unwrap_err();
        assert!(err.contains("A piece of this split archive may be missing"), "{err}");
        fs::remove_file(root.join("pieces.7z.001")).unwrap();
        fs::write(root.join("pieces.7z.002"), two).unwrap();
        assert!(ctx.inspect_source(&root.join("pieces.7z.002")).unwrap_err().contains("add the first (pieces.7z.001)"));

        // A zip and a RAR archive inside a download.
        let inner_zip = root.join("maps.zip");
        zip(&inner_zip, &[("data/_lvl_pc/side/ddd.lvl", b"ucfb inner zip")]);
        let inner_rar = root.join("sounds.rar");
        rar5_stored(&inner_rar, &[("data/_lvl_pc/sound/eee.lvl", b"ucfb inner rar")], false);
        let outer = root.join("bundle.zip");
        let (zip_bytes, rar_bytes) = (fs::read(&inner_zip).unwrap(), fs::read(&inner_rar).unwrap());
        zip(&outer, &[("Pack/maps.zip", &zip_bytes), ("Pack/sounds.rar", &rar_bytes), ("Pack/readme.txt", b"invented")]);
        let seen = ctx.inspect_source(&outer).unwrap();
        let targets: Vec<&str> = seen.replaces.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(targets, ["side/ddd.lvl", "sound/eee.lvl"]);
        let installed = install(&ctx, &outer, Some("bundle"));
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/side/ddd.lvl")).unwrap(), b"ucfb inner zip");
        assert_eq!(fs::read(installed.dir.join("source/data/_lvl_pc/sound/eee.lvl")).unwrap(), b"ucfb inner rar");
        let _ = fs::remove_dir_all(&root);
    }

    // The Shader Patch with a mod (or on its own) keeps its settings and data and leaves its
    // programs out; a pack of its effects presets is a mod too.
    #[test]
    fn the_shader_patch_and_its_presets_are_kept_for_the_look() {
        let root = temp("shaderpatch");
        let ctx = context(&root, [true, true]);
        let bundled = root.join("with-look.zip");
        zip(&bundled, &[
            ("GameData/d3d9.dll", b"MZ"),
            ("GameData/shader patch.yml", b"invented: settings"),
            ("GameData/data/shaderpatch/shaders/core.bin", b"invented"),
            ("GameData/data/_lvl_pc/side/aaa.lvl", b"ucfb"),
        ]);
        let seen = ctx.inspect_source(&bundled).unwrap();
        assert_eq!(seen.left_out, ["GameData/d3d9.dll"]);
        assert_eq!(seen.replaces.len(), 1);
        assert!(seen.warnings.iter().any(|w| w == detect::SHADER_PATCH_NOTE), "{:?}", seen.warnings);
        let alone = root.join("shader-patch.zip");
        zip(&alone, &[("d3d9.dll", b"MZ"), ("shader patch.yml", b"invented: settings"), ("data/shaderpatch/x.bin", b"invented")]);
        let seen = ctx.inspect_source(&alone).unwrap();
        assert_eq!((seen.game, seen.kinds.clone(), seen.impact), (GameFamily::Swbf2, vec![ModKind::Interface], ModImpact::CosmeticOnly));
        let presets = root.join("presets.zip");
        zip(&presets, &[("Presets/Evening.spfx", b"invented preset"), ("Presets/readme.txt", b"invented")]);
        let installed = install(&ctx, &presets, None);
        assert!(installed.dir.join("source/Presets/Evening.spfx").is_file());
        // A preset alone is a mod of its own: preparing writes its look, which plays online too.
        assert!(installed.needs_prepare() && installed.record.look_only());
        assert_eq!(installed.record.impact(), ModImpact::CosmeticOnly);
        // A library the game would load is still refused outside the Shader Patch's folder.
        let proxy = root.join("proxy.zip");
        zip(&proxy, &[("shader patch.yml", b"x"), ("Tools/d3d9.dll", b"MZ"), ("data/_lvl_pc/side/aaa.lvl", b"ucfb")]);
        assert!(ctx.inspect_source(&proxy).unwrap_err().contains("loading a library"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bundled_optional_scripts_and_addon_overlays_stay_out_of_the_main_mod() {
        let root = temp("optional-addons");
        let ctx = context(&root, [true, true]);
        let archive = root.join("maps.zip");
        zip(&archive, &[
            ("DLC/addme.script", LUA50),
            ("DLC/data/_LVL_PC/mission.lvl", LUA50),
            ("UPDATE/addme.script", LUA50),
            ("UPDATE/data/_LVL_PC/mission.lvl", LUA50),
            ("z-OPTIONAL FILES-/Modded Hero Assault/DLC/addme.script", LUA40),
            ("z-OPTIONAL FILES-/Sound Fix/UPDATE/data/_LVL_PC/mission.lvl", LUA40),
            ("z-OPTIONAL FILES-/Loadscreens/DLC/data/_lvl_pc/LOAD/abc.lvl", b"ucfb"),
            ("z-OPTIONAL FILES-/Loadscreens/DLC/data/_lvl_pc/LOAD/def.lvl", b"ucfb"),
        ]);
        let seen = ctx.inspect_source(&archive).unwrap();
        assert_eq!(seen.addon_dirs, ["DLC", "UPDATE"]);
        assert!(seen.replaces.is_empty() && seen.data_roots.is_empty());
        assert_eq!(seen.kinds, [ModKind::Map]);
        assert_eq!(seen.game, GameFamily::Swbf2);
        assert!(!seen.game_unknown);
        assert_eq!((seen.file_count, seen.left_out.len()), (4, 4));
        assert_eq!(seen.total_bytes, (4 * LUA50.len()) as f64);
        assert_eq!(seen.warnings.len(), 1, "{:?}", seen.warnings);
        for name in ["Modded Hero Assault", "Sound Fix", "Loadscreens"] {
            assert_eq!(seen.warnings[0].matches(name).count(), 1);
        }
        let installed = install(&ctx, &archive, None);
        assert_eq!(installed.record.problems, seen.warnings);
        let source = installed.dir.join("source");
        assert!(!source.join("z-OPTIONAL FILES-").exists());
        assert_eq!(fs::read(source.join("UPDATE/data/_LVL_PC/mission.lvl")).unwrap(), LUA50);
        assert!(detect::resolve_replacement_sources(&source, &seen.addon_dirs, &[]).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn optional_labels_respect_standalone_mods_game_paths_and_declared_choices() {
        let root = temp("optional-labels");
        let ctx = context(&root, [true, true]);
        let archive = root.join("standalone.zip");
        zip(&archive, &[
            ("Read Me.txt", b"notes"),
            ("Optional skin changer/common.lvl", LUA40),
        ]);
        let seen = ctx.inspect_source(&archive).unwrap();
        assert_eq!(seen.replaces[0].target, "common.lvl");
        assert!(seen.left_out.is_empty());

        let pack = root.join("pack.zip");
        zip(&pack, &[
            ("Old Republic/addme.script", LUA50),
            ("Old Republic/data/_lvl_pc/Optional/optional.lvl", LUA50),
            ("Optionality/addme.script", LUA50),
            ("Optionality/data/_lvl_pc/mission.lvl", LUA50),
            ("bfe-mod-options.json", b"[]"),
            ("Optional/Sounds/sound/abc.lvl", b"ucfb"),
        ]);
        let installed = install(&ctx, &pack, None);
        assert_eq!(installed.record.addon_dirs, ["Old Republic", "Optionality"]);
        assert!(installed.record.replaces.is_empty());
        let source = installed.dir.join("source");
        assert!(source.join("Old Republic/data/_lvl_pc/Optional/optional.lvl").is_file());
        assert!(source.join("Optional/Sounds/sound/abc.lvl").is_file());
        assert!(detect::resolve_replacement_sources(&source, &installed.record.addon_dirs, &[]).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    // An archive's backup or optional copy of the files is never mixed in; map folders,
    // another world of a stock planet and add-ons adding missions to stock maps are kept.
    #[test]
    fn one_set_of_files_is_used_and_planet_folders_are_trees() {
        let root = temp("roots");
        let ctx = context(&root, [true, true]);
        let archive = root.join("sets.zip");
        zip(&archive, &[
            ("Mod/GameData/data/_lvl_pc/side/aaa.lvl", b"ucfb main"),
            ("Mod/GameData/data/_lvl_pc/side/ccc.lvl", b"ucfb main"),
            ("Mod/Backup/data/_lvl_pc/side/aaa.lvl", b"ucfb backup"),
            ("Mod/Optional/data/_lvl_pc/side/bbb.lvl", b"ucfb optional"),
        ]);
        let seen = ctx.inspect_source(&archive).unwrap();
        let targets: Vec<&str> = seen.replaces.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(targets, ["side/aaa.lvl", "side/ccc.lvl"]);
        assert_eq!(seen.data_roots, ["Mod/GameData/data/_lvl_pc"]);
        assert!(seen.warnings.iter().any(|w| w.contains("\"Mod/Backup\"")), "{:?}", seen.warnings);
        assert!(seen.warnings.iter().any(|w| w.contains("Mod/Optional")), "{:?}", seen.warnings);
        let installed = install(&ctx, &archive, None);
        let source = installed.dir.join("source");
        let sources = detect::resolve_replacement_sources(&source, &[], &installed.record.data_roots).unwrap();
        assert_eq!(fs::read(&sources["side/aaa.lvl"]).unwrap(), b"ucfb main");
        assert!(!sources.contains_key("side/bbb.lvl"));

        let worlds = root.join("worlds.zip");
        zip(&worlds, &[
            ("Pack/tat/tat2_prop.lvl", b"ucfb"),
            ("Pack/spa_sky.lvl", b"ucfb"),
            ("Pack/addon/HXA/addme.script", LUA50),
        ]);
        let seen = ctx.inspect_source(&worlds).unwrap();
        let targets: Vec<&str> = seen.replaces.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(targets, ["spa/spa_sky.lvl", "tat/tat2_prop.lvl"]);
        assert!(seen.kinds.contains(&ModKind::Map));
        assert_eq!(seen.addon_dirs, ["Pack/addon/HXA"]);
        assert!(seen.warnings.iter().any(|w| w.contains("addme.script") && w.contains("separate add-on")), "{:?}", seen.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_listed_side_pack_uses_its_game_when_the_files_are_shared() {
        let root = temp("listed-sides");
        let ctx = context(&root, [true, true]);
        let archive = root.join("Gistechs_Visual_Sides_Mod.1 (1).zip");
        zip(&archive, &[
            ("Pack/SIDE/rep.lvl", b"ucfb invented"),
            ("Pack/core.lvl", b"ucfb invented"),
            ("Pack/Sound/Custom/common.bnk", b"invented"),
        ]);
        let entry = ctx.catalogue_part_entry(&archive).unwrap();
        let seen = ctx.inspect_source(&archive).unwrap();
        assert_eq!((seen.game, seen.game_unknown), (GameFamily::Swbf1, false));
        assert!(!seen.warnings.iter().any(|w| w == detect::GAME_UNKNOWN_NOTE));
        let installed = ctx.install_catalogue_file(&entry, &archive, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(installed.record.game, GameFamily::Swbf1);

        // A renamed file remains ambiguous unless the user chose its catalogue entry.
        let renamed = root.join("download.zip");
        fs::copy(&archive, &renamed).unwrap();
        let only_2005 = context(&root.join("newer"), [false, true]);
        assert!(only_2005.inspect_source(&renamed).unwrap().game_unknown);
        let seen = only_2005.inspect_catalogue_file(&entry, &renamed).unwrap();
        assert_eq!((seen.game, seen.game_unknown, seen.needs_game_prepared), (GameFamily::Swbf1, false, true));

        // The name must never overrule a compiled script.
        zip(&archive, &[("Pack/SIDE/rep.lvl", LUA50)]);
        let seen = ctx.inspect_catalogue_file(&entry, &archive).unwrap();
        assert_eq!((seen.game, seen.game_unknown), (GameFamily::Swbf2, false));
        let _ = fs::remove_dir_all(&root);
    }

    // When nothing in its files says which game a mod is for, the player says it.
    #[test]
    fn the_player_chooses_the_game_a_mod_does_not_name() {
        let root = temp("game-choice");
        let ctx = context(&root, [true, true]);
        let unnamed = root.join("sides-pack.zip");
        zip(&unnamed, &[("side/aaa.lvl", b"ucfb invented")]);
        let seen = ctx.inspect_source(&unnamed).unwrap();
        assert!(seen.game_unknown && seen.warnings.iter().any(|w| w == detect::GAME_UNKNOWN_NOTE));
        let only_2004 = context(&root.join("older"), [true, false]);
        assert_eq!(only_2004.inspect_source(&unnamed).unwrap().game, GameFamily::Swbf1, "the prepared game until then");
        let meta = ModInstallMetadata { game: Some(GameFamily::Swbf1), ..Default::default() };
        let installed = ctx.install_from_path(&unnamed, Some(meta), &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(installed.record.game, GameFamily::Swbf1);
        assert!(!installed.record.problems.iter().any(|p| p == detect::GAME_UNKNOWN_NOTE));

        // A compiled script in one of its archives, or its name, says it.
        let scripted = root.join("scripted.zip");
        zip(&scripted, &[("side/aaa.lvl", LUA40)]);
        let seen = ctx.inspect_source(&scripted).unwrap();
        assert_eq!((seen.game, seen.game_unknown), (GameFamily::Swbf1, false));
        for (name, game) in [("Battlefront 2004 sides.zip", GameFamily::Swbf1), ("battlefront ii sides.zip", GameFamily::Swbf2)] {
            let named = root.join(name);
            fs::copy(&unnamed, &named).unwrap();
            let seen = ctx.inspect_source(&named).unwrap();
            assert_eq!((seen.game, seen.game_unknown), (game, false), "{name}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// Stands in for the preparation tools: writes an invented map and the record of one
    /// mission into the folder it is given; an add-on folder named FAIL... fails, SLOW... waits.
    #[cfg(unix)]
    const STAND_IN_TOOLS: &[u8] = br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
case " $* " in
  *" --no-enhanced-sound "*) ;;
  *) mkdir -p "$out/audio/enhanced/qq1"; printf '{}' > "$out/audio/enhanced/qq1/manifest.json";;
esac
case "$BFE_MOD_ADDONS" in *BADREC*) mkdir -p "$out"; printf '{' > "$out/.prepare-mod.json"; echo 'optional picture missing'; exit 0;; esac
case "$BFE_MOD_ADDONS" in *FAIL*) echo '@@{"event":"error","message":"invented failure"}'; exit 1;; esac
echo '@@{"event":"plan","steps":[{"key":"map:qq1","weight":8},{"key":"side:zz","weight":2}]}'
echo '@@{"event":"step","key":"map:qq1","status":"start","label":"qq1"}'
case "$BFE_MOD_ADDONS" in *SLOW*) sleep 30;; esac
mkdir -p "$out/maps/qq1"; printf '{}' > "$out/maps/qq1/map.json"
case "$BFE_FAMILY" in
  swbf1) id=swbf1/qq1:cw:conquest; mode=conquest; mkdir -p "$out/common/shell"; printf 'mod catalog' > "$out/common/shell/shell.json";;
  *) id=swbf2/qq1:cw:con; mode=con;;
esac
printf '{"complete": true, "family": "%s", "overlayFiles": ["maps/qq1/map.json"], "problems": [], "missions": [{"id": "%s", "map": "qq1", "era": "cw", "mode": "%s", "script": "qq1c_con", "online": true, "mapName": "Quarry", "plays": true}]}' "$BFE_FAMILY" "$id" "$mode" > "$out/.prepare-mod.json"
echo '@@{"event":"step","key":"side:zz","status":"done","cached":true,"weight":2}'
echo '@@{"event":"step","key":"map:qq1","status":"done","weight":8}'
echo '@@{"event":"finished"}'
"#;

    #[cfg(unix)]
    fn preparation_context(root: &Path) -> ModContext {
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
        let mut ctx = context(root, [true, true]);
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
        ctx
    }

    #[cfg(unix)]
    #[test]
    fn an_outdated_2005_mod_holds_the_others_until_it_is_prepared_or_off() {
        let root = temp("outdated2");
        let ctx = preparation_context(&root);
        let generation = ctx.current_generation(GameFamily::Swbf2);
        for (id, bytes) in [("good", 10.0), ("old", 900.0), ("older", 50.0), ("off", 1.0)] {
            let file = ctx.mods_dir.join(id).join("source/Pack/data/_LVL_PC/side/rep.lvl");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, id).unwrap();
            put_record(&ctx, id, serde_json::json!({
                "game": "swbf2", "installedAt": "2026-12-20", "archiveBytes": bytes, "dataRoots": ["Pack/data/_LVL_PC"], "kinds": ["side"],
                "replaces": [{"kind": "side", "target": "side/rep.lvl"}]
            }));
            ctx.prepare_mod(id, &CancelToken::new(), |_| {}).unwrap();
        }
        let outdate = |id: &str| {
            let dir = ctx.mods_dir.join(id);
            let mut record = read_mod_record(&dir).unwrap();
            let earlier = bfe_content::mods::SWBF2_LAYOUT_GENERATION - 1;
            record.prepared_generation = Some(earlier);
            write_mod_record(&dir, &record).unwrap();
            fs::rename(dir.join(format!("prepared/{generation}")), dir.join(format!("prepared/{earlier}"))).unwrap();
        };
        let playing = || -> Vec<String> {
            bfe_content::mods::enabled_prepared(&ctx.mods_dir, GameFamily::Swbf2, None).into_iter().map(|r| r.id).collect()
        };
        for id in ["old", "older", "off"] {
            outdate(id);
        }
        ctx.set_enabled("good", true).unwrap();
        assert_eq!(playing(), ["good"]);
        assert!(ctx.repairable().is_empty(), "an outdated mod that is off is left alone");
        ctx.set_enabled("old", true).unwrap();
        ctx.set_enabled("older", true).unwrap();
        assert!(playing().is_empty(), "the battle runs on the game's own files");
        assert_eq!(ctx.repairable(), ["older", "old"], "the smallest first");
        for id in ctx.repairable() {
            ctx.prepare_mod(&id, &CancelToken::new(), |_| {}).unwrap();
        }
        assert_eq!(playing(), ["good", "old", "older"]);
        assert!(ctx.repairable().is_empty());

        // Cancelled and turned off, the others play.
        outdate("old");
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(ctx.prepare_mod("old", &cancel, |_| {}).unwrap_err(), CANCELLED_MSG);
        assert!(playing().is_empty());
        assert_eq!(ctx.repairable(), ["old"], "the next start offers it again");
        ctx.set_enabled("old", false).unwrap();
        assert_eq!(playing(), ["good", "older"]);
        assert!(ctx.repairable().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_2005_mod_of_an_earlier_generation_with_the_same_layout_plays_on() {
        let root = temp("same-layout");
        let ctx = preparation_context(&root);
        let generation = ctx.current_generation(GameFamily::Swbf2);
        let earlier = bfe_content::mods::SWBF2_LAYOUT_GENERATION;
        assert!(earlier < generation, "nothing to accept: drop this test with the next change of layout");
        let file = ctx.mods_dir.join("kept/source/Pack/data/_LVL_PC/side/rep.lvl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "kept").unwrap();
        put_record(&ctx, "kept", serde_json::json!({
            "game": "swbf2", "installedAt": "2026-12-20", "archiveBytes": 1.0, "dataRoots": ["Pack/data/_LVL_PC"], "kinds": ["side"],
            "replaces": [{"kind": "side", "target": "side/rep.lvl"}]
        }));
        ctx.prepare_mod("kept", &CancelToken::new(), |_| {}).unwrap();
        ctx.set_enabled("kept", true).unwrap();
        let dir = ctx.mods_dir.join("kept");
        let mut record = read_mod_record(&dir).unwrap();
        record.prepared_generation = Some(earlier);
        write_mod_record(&dir, &record).unwrap();
        fs::rename(dir.join(format!("prepared/{generation}")), dir.join(format!("prepared/{earlier}"))).unwrap();
        let receipt = dir.join(format!("prepared/{earlier}/swbf2/.content/.prepare-mod.json"));
        let text = fs::read_to_string(&receipt).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["swbf2Version"] = earlier.into();
        fs::write(&receipt, value.to_string()).unwrap();

        let listed = ctx.list_installed().unwrap();
        assert!(!listed[0].needs_prepare() && !listed[0].record.needs_swbf2_refresh(), "{:?}", listed[0].record.problems);
        assert_eq!(bfe_content::mods::enabled_prepared(&ctx.mods_dir, GameFamily::Swbf2, None).len(), 1);
        // A map or armies need updating. Both together get just one preparation.
        let mut map = listed[0].clone();
        map.record.addon_dirs.push("Pack".into());
        assert_eq!(ctx.repairs_among(&[map]), ["kept"]);
        assert!(ctx.repairable().is_empty());
        fs::create_dir_all(receipt.with_file_name("sides")).unwrap();
        assert!(!ctx.list_installed().unwrap()[0].needs_prepare(), "it plays until then");
        assert_eq!(ctx.repairable(), ["kept"]);
        // A missing file still calls for repair even when the armies also have an update.
        fs::remove_file(receipt.with_file_name("maps").join("qq1/map.json")).unwrap();
        let damaged = ctx.list_installed().unwrap();
        assert!(damaged[0].needs_prepare());
        assert!(!damaged[0].can_refresh_gameplay(&ctx.mods_dir));
        assert_eq!(ctx.repairs_among(&damaged), ["kept"], "{:?}", damaged[0].record.problems);
        ctx.prepare_mod("kept", &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(read_mod_record(&dir).unwrap().prepared_generation, Some(generation));
        assert!(ctx.repairable().is_empty());
        assert_eq!(bfe_content::mods::enabled_prepared(&ctx.mods_dir, GameFamily::Swbf2, None).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn preparing_an_expanded_generation_20_install_recovers_only_its_sibling_parts() {
        let root = temp("expanded-upgrade");
        let ctx = preparation_context(&root);
        let dir = ctx.mods_dir.join("expanded");
        let source = dir.join("source");
        let sides = "Pack/Sides/data/_LVL_PC";
        let space = "Pack/SpaceMaps/data/_LVL_PC";
        let shared = "fpm/all/allfalcon.lvl";
        for (part, unique) in [(sides, "user_script_9.lvl"), (space, "spa/spa1.lvl"),
                                ("Pack/Backup/SpaceMaps/data/_LVL_PC", "side/backup.lvl")] {
            for name in [shared, unique] {
                let file = source.join(part).join(name);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, part).unwrap();
            }
        }
        let previous = dir.join("prepared/20/swbf2/.content");
        fs::create_dir_all(&previous).unwrap();
        fs::write(previous.join(".prepare-mod.json"),
                  br#"{"complete":true,"family":"swbf2","swbf2Version":20,"overlayFiles":[]}"#).unwrap();
        put_record(&ctx, "expanded", serde_json::json!({
            "installedAt": "2026-01-01", "preparedGeneration": 20, "dataRoots": [sides],
            "kinds": ["side", "other"], "replaces": [{"kind": "side", "target": shared},
                                                       {"kind": "other", "target": "user_script_9.lvl"}],
            "options": options::detect_mod_options(&source, GameFamily::Swbf2).unwrap(),
            "problems": ["Used the files in \"Pack/Sides\". Not used: \"Pack/SpaceMaps\", \"Pack/Backup/SpaceMaps\", another copy of the same files (an optional, alternative or backup set). To use one of those instead, unpack the archive and add that folder on its own."]
        }));
        ctx.set_enabled("expanded", true).unwrap();
        ctx.set_mod_option("expanded", "user-script-9", "off").unwrap();
        let state = fs::read(ctx.mods_dir.join(MOD_STATE_FILE)).unwrap();
        let fresh = ctx.inspect_source(&source).unwrap();
        assert_eq!(fresh.data_roots, [sides, space]);
        let generation = ctx.current_generation(GameFamily::Swbf2);
        let prepare = || ctx.prepare_mod("expanded", &CancelToken::new(), |_| {});

        let original = source.join(sides).join(shared);
        fs::remove_file(&original).unwrap();
        assert!(prepare().unwrap_err().contains(shared), "the later part cannot hide a missing original");
        fs::write(original, sides).unwrap();
        let tool = root.join("res/toolchain/python/bin/python3");
        crate::test_programs::write(&tool, b"#!/bin/sh\nexit 1\n");
        assert!(prepare().is_err());
        let kept = read_mod_record(&dir).unwrap();
        assert_eq!(kept.data_roots, [sides]);
        assert!(previous.join(".prepare-mod.json").is_file(), "the previous files are kept for recovery");
        assert_eq!(kept.prepared_generation, Some(20));
        assert!(kept.active_prepared_dir(&ctx.mods_dir).is_none(), "old layouts cannot overlay the updated game");
        let inputs = dir.join(format!("prepared/{generation}.replaces.json"));
        let resolved: BTreeMap<String, PathBuf> = serde_json::from_slice(&fs::read(inputs).unwrap()).unwrap();
        assert_eq!(resolved[shared], source.join(space).join(shared));
        assert_eq!(resolved.len(), 3);

        crate::test_programs::write(&tool, STAND_IN_TOOLS);
        let upgraded = prepare().unwrap();
        assert!(upgraded.prepared_ready && upgraded.enabled);
        let saved = read_mod_record(&dir).unwrap();
        assert_eq!(saved.data_roots, fresh.data_roots);
        assert_eq!(saved.replaces, fresh.replaces);
        assert_eq!(saved.kinds, fresh.kinds);
        assert_eq!(saved.content_sha256, Some(prepare::source_digest(&source, &[], &fresh.data_roots).unwrap()));
        assert_eq!(saved.problems, fresh.warnings);
        assert_eq!(fs::read(ctx.mods_dir.join(MOD_STATE_FILE)).unwrap(), state);
        assert_eq!(ctx.mod_options("expanded").unwrap()["user-script-9"], "off");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn older_army_receipts_suggest_prepare_again_without_disabling_playable_maps() {
        let root = temp("army-refresh");
        let ctx = preparation_context(&root);
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let installed = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap();
        let record = installed.record;
        let dir = record.active_prepared_dir(&ctx.mods_dir).unwrap();
        let path = bfe_content::layout::family_dir(&dir, record.game).join(".prepare-mod.json");
        let mut receipt: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for version in [10, 11, 12, 13, 14] {
            receipt["version"] = version.into();
            fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
            let listed = ctx.installed(record.clone(), None);
            assert!(listed.prepared_ready);
            let reminder = listed.record.problems.iter().any(|p| p.contains("Prepare Again if soldiers are missing"));
            assert_eq!(reminder, version < 12);
            let mut pack = record.clone();
            pack.addon_dirs.push("QQ2".into());
            let listed = ctx.installed(pack, None);
            assert!(listed.prepared_ready);
            assert_eq!(listed.record.problems.iter().any(|p| p.contains("missing sounds")), version < 14);
        }
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn an_addon_is_prepared_beside_the_library_kept_on_failure_and_stopped_on_cancel() {
        let root = temp("prepare");
        let mut ctx = preparation_context(&root);
        let library = bfe_content::layout::family_dir(&ctx.content_root, GameFamily::Swbf2);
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
        assert!(!root.join("maps/stock").exists(), "other maps stay out");
        assert!(!root.join("audio/enhanced").exists(), "unrelated library banks stay out");
        let listed: serde_json::Value = serde_json::from_slice(&fs::read(root.join("missions.json")).unwrap()).unwrap();
        assert_eq!(listed["missions"][0]["id"], "swbf2/qq1:cw:con");
        assert!(!prepared.join(format!("{generation}.work")).exists());
        assert!(seen.contains(&(ModInstallPhase::Preparing, 0.2)), "{seen:?}");
        assert_eq!(seen.last(), Some(&(ModInstallPhase::Done, 1.0)));
        assert_eq!(fs::read(library.join("missions.json")).unwrap(), b"{}", "nothing is written into the library");

        ctx.enhanced_sound = true;
        ctx.prepare_mod(&installed.record.id, &CancelToken::new(), |_| {}).unwrap();
        assert!(root.join("audio/enhanced/qq1/manifest.json").is_file());
        ctx.enhanced_sound = false;
        let rebuilt = ctx.prepare_mod(&installed.record.id, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(rebuilt.record.prepared_hash, installed.record.prepared_hash);
        assert!(!root.join("audio/enhanced").exists());
        assert!(root.join("maps/qq1/map.json").is_file());

        let broken = root.join("broken.zip");
        zip(&broken, &[("FAILQ/addme.script", LUA50), ("FAILQ/data/_lvl_pc/fq1/fq1.lvl", b"ucfb")]);
        let kept = ctx.install_from_path(&broken, None, &CancelToken::new(), |_| {}).unwrap();
        assert!(!kept.prepared_ready);
        assert!(kept.record.problems.iter().any(|p| p == "Preparation: invented failure"), "{:?}", kept.record.problems);
        assert!(kept.dir.join("prepared").join(format!("{generation}.work")).is_dir(), "kept for the next run");

        let invalid = root.join("badreceipt.zip");
        zip(&invalid, &[("BADREC/addme.script", LUA50), ("BADREC/data/_lvl_pc/qr1/qr1.lvl", b"ucfb")]);
        let bad = ctx.install_from_path(&invalid, None, &CancelToken::new(), |_| {}).unwrap();
        assert!(!bad.prepared_ready);
        assert!(bad.record.problems.iter().any(|p| p.contains("preparation record is damaged")), "{:?}", bad.record.problems);

        // An update whose preparation fails keeps the prepared files that work until one succeeds.
        let update = ctx.mods_dir.with_file_name("quarry-2.zip");
        zip(&update, &[("FAILQ/addme.script", LUA50), ("FAILQ/data/_lvl_pc/fq1/fq1.lvl", b"ucfb")]);
        let meta = ModInstallMetadata { id: Some(installed.record.id.clone()), ..Default::default() };
        let stale = ctx.install_from_path(&update, Some(meta), &CancelToken::new(), |_| {}).unwrap();
        assert!(stale.record.prepared_stale && !stale.prepared_ready && stale.needs_prepare(), "{:?}", stale.record);
        assert_eq!(stale.record.missions[0].id, "swbf2/qq1:cw:con", "what the kept files hold");
        let kept_dir = stale.record.active_prepared_dir(&ctx.mods_dir).unwrap();
        assert!(kept_dir.join("swbf2/.content/maps/qq1/map.json").is_file());
        assert!(stale.dir.join("source/FAILQ/addme.script").is_file(), "the new files are in");
        assert!(stale.record.problems.iter().any(|p| p == "Preparation: invented failure"), "{:?}", stale.record.problems);
        fs::remove_file(stale.dir.join("source/FAILQ/addme.script")).unwrap();
        let missing = ctx.prepare_mod(&stale.record.id, &CancelToken::new(), |_| {}).unwrap_err();
        assert!(missing.contains("FAILQ/addme.script"), "{missing}");
        assert!(kept_dir.join("swbf2/.content/maps/qq1/map.json").is_file());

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
        // Stopped while it was prepared: the mod and the work done so far stay, off, and PREPARE goes on.
        let stopped = ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == "slow").unwrap();
        assert!(stopped.needs_prepare() && !stopped.enabled && stopped.record.problems.is_empty(), "{stopped:?}");
        let work = stopped.dir.join("prepared").join(format!("{generation}.work"));
        fs::write(work.join("finished-step"), b"kept").unwrap();
        let cancel = CancelToken::new();
        ctx.prepare_mod("slow", &cancel, |p| if p.detail == "qq1" { cancel.cancel() }).unwrap_err();
        assert_eq!(fs::read(work.join("finished-step")).unwrap(), b"kept", "the next run goes on in the same folder");
        assert!(ctx.repairable().is_empty(), "it waits for the player");
        let _ = fs::remove_dir_all(&root);
    }

    /// A source file of `bytes` that takes no room on the disk.
    #[cfg(unix)]
    fn hollow(path: &Path, bytes: u32) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::File::create(path).unwrap().set_len(bytes.into()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_disk_that_cannot_hold_the_prepared_files_is_refused_before_anything_starts() {
        const GB: u32 = 1 << 30;
        let gb = |n: f64| Some(n * f64::from(GB));
        let root = temp("room");
        let mut ctx = preparation_context(&root);
        let folder = root.join("Big");
        fs::create_dir_all(folder.join("QQ1")).unwrap();
        fs::write(folder.join("QQ1/addme.script"), LUA50).unwrap();
        hollow(&folder.join("QQ1/data/_lvl_pc/qq1/qq1.lvl"), 2 * GB);
        let seen = ctx.inspect_source(&folder).unwrap();
        let needs = ctx.install_needs(&seen).unwrap();
        assert_eq!(needs.text(), "About 4.6 GB of free disk space and 5 to 20 minutes. You can stop and continue later.");
        // Room for its files, not for what is prepared from them.
        ctx.free_for_tests = gb(3.0);
        let refused = ctx.install_from_path(&folder, None, &CancelToken::new(), |_| panic!("nothing starts")).unwrap_err();
        assert_eq!(refused, "Not enough free disk space. About 4.6 GB is needed to prepare this mod, and 3.0 GB is free. \
            Free some space, then add it again.");
        assert!(ctx.list_installed().unwrap().is_empty());

        // An installed mod, prepared or not: the same, less the work already done.
        let dir = ctx.mods_dir.join("big");
        fs::create_dir_all(dir.join("source/QQ1")).unwrap();
        fs::write(dir.join("source/QQ1/addme.script"), LUA50).unwrap();
        hollow(&dir.join("source/QQ1/data/_lvl_pc/qq1/qq1.lvl"), 2 * GB);
        put_record(&ctx, "big", serde_json::json!({"game": "swbf2", "installedAt": "2026-12-29", "addonDirs": ["QQ1"], "kinds": ["map"]}));
        ctx.free_for_tests = gb(2.0);
        let refused = ctx.prepare_mod("big", &CancelToken::new(), |_| panic!("nothing starts")).unwrap_err();
        assert!(refused.contains("About 2.6 GB is needed") && refused.ends_with("then choose PREPARE again."), "{refused}");
        let work = dir.join("prepared").join(format!("{}.work", ctx.current_generation(GameFamily::Swbf2)));
        hollow(&work.join("earlier"), GB - 1000);
        assert!(ctx.prepare_needs(&read_mod_record(&dir).unwrap()).unwrap().text().starts_with("About 1.6 GB of free disk space and 5 to 10 minutes."));
        let fits = |ctx: &ModContext| ctx.check_room(ctx.prepare_needs(&read_mod_record(&dir).unwrap()), 0.0, "choose PREPARE");
        assert_eq!(fits(&ctx), Ok(()));
        fs::remove_dir_all(&work).unwrap();

        // A virtual game left by a stopped 2004 preparation is made of links, not finished work.
        let mut earlier = read_mod_record(&dir).unwrap();
        earlier.game = GameFamily::Swbf1;
        let scratch = dir.join("prepared").join(format!("{}.work", ctx.current_generation(earlier.game)));
        hollow(&scratch.join("replace-old/virtual-game/archive.lvl"), 2 * GB);
        let remaining = || ctx.prepare_needs(&earlier).unwrap();
        assert!(remaining().bytes > 2.5 * f64::from(GB));
        hollow(&scratch.join("maps/finished"), 2 * GB);
        let left = remaining();
        assert!(left.bytes > 0.0 && left.bytes < f64::from(GB));
        ctx.free_for_tests = Some(0.0);
        assert!(ctx.check_room(Some(left), 0.0, "choose PREPARE").is_err());
        ctx.free_for_tests = gb(2.0);

        // Prepared Again beside the files that play: what they took is what it needs.
        let mut record = read_mod_record(&dir).unwrap();
        record.prepared_bytes = 3.0 * f64::from(GB);
        write_mod_record(&dir, &record).unwrap();
        let refused = ctx.prepare_mod("big", &CancelToken::new(), |_| panic!("nothing starts")).unwrap_err();
        assert!(refused.contains("About 3.9 GB is needed"), "{refused}");
        // An estimate under a GB refuses nothing.
        record.prepared_bytes = 1000.0;
        write_mod_record(&dir, &record).unwrap();
        ctx.free_for_tests = Some(0.0);
        assert_eq!(fits(&ctx), Ok(()));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_mod_with_nothing_playable_leaves_nothing_behind() {
        let root = temp("nothing-playable");
        let ctx = preparation_context(&root);
        let tool = root.join("res/toolchain/python/bin/python3");
        crate::test_programs::write(&tool, br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
mkdir -p "$out"
printf '{"complete": false, "nothingToPrepare": true, "problems": ["qq1c_con: listed by QQ1 but not in its mission.lvl", "qq1: no mission uses this world archive."], "missions": []}' > "$out/.prepare-mod.json"
echo '@@{"event":"error","message":"No battle in this mod could be made ready to play.","problems":["qq1c_con: listed by QQ1 but not in its mission.lvl","qq1: no mission uses this world archive."],"nothingToPrepare":true}'
exit 1
"#);
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let id = ctx.inspect_source(&archive).unwrap().suggested_id;
        let mut reports = Vec::new();
        let err = ctx
            .install_from_path(&archive, None, &CancelToken::new(), |p| reports.push((p.phase, p.nothing_to_prepare)))
            .unwrap_err();
        assert!(reports.contains(&(ModInstallPhase::Failed, true)), "{reports:?}");
        assert!(err.starts_with("No battle in this mod could be made ready to play."), "{err}");
        assert!(err.contains("qq1c_con: listed by QQ1 but not in its mission.lvl"), "{err}");
        assert!(err.contains("qq1: no mission uses this world archive."), "{err}");
        assert!(!ctx.mods_dir.join(&id).exists(), "the failed install is gone");
        assert!(ctx.list_installed().unwrap().is_empty());
        assert!(
            fs::read_dir(&ctx.mods_dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".staging-")),
            "no staging folder is left"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_zip_cut_short_asks_for_another_download() {
        let root = temp("cut-zip");
        let ctx = ModContext::new(&root, &root.join("library"));
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let bytes = fs::read(&archive).unwrap();
        fs::write(&archive, &bytes[..bytes.len() / 2]).unwrap();
        assert_eq!(ctx.inspect_source(&archive).unwrap_err(), "This ZIP is damaged or incomplete: download it again.");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_mod_another_run_still_prepares_says_so_and_records_no_failure() {
        let root = temp("still-preparing");
        let ctx = preparation_context(&root);
        crate::test_programs::write(&root.join("res/toolchain/python/bin/python3"), br#"#!/bin/sh
echo '@@{"event":"busy","message":"Another preparation is already running in /x"}'
exit 3
"#);
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let kept = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap();
        assert!(!kept.prepared_ready);
        assert!(!kept.record.problems.iter().any(|p| p.starts_with(PREPARATION_FAILED)), "{:?}", kept.record.problems);
        let error = ctx.prepare_mod(&kept.record.id, &CancelToken::new(), |_| {}).unwrap_err();
        assert!(error.contains("still being prepared") && !error.contains("exit status"), "{error}");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_stops_halfway_with_notes_keeps_the_mod() {
        let root = temp("halfway");
        let ctx = preparation_context(&root);
        let tool = root.join("res/toolchain/python/bin/python3");
        // A normal run's mid-run record: not complete, no missions yet, a harmless
        // note, and no "found nothing" marker. A retry could finish this run.
        crate::test_programs::write(&tool, br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
mkdir -p "$out"
printf '{"complete": false, "problems": ["ingame.lvl: holds no HUD definitions; the game interface is kept."], "missions": []}' > "$out/.prepare-mod.json"
echo '@@{"event":"error","message":"The preparation tools stopped.","problems":["ingame.lvl: holds no HUD definitions; the game interface is kept."]}'
exit 1
"#);
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let mut reports = Vec::new();
        let kept = ctx
            .install_from_path(&archive, None, &CancelToken::new(), |p| reports.push((p.phase, p.nothing_to_prepare)))
            .unwrap();
        assert!(!kept.prepared_ready);
        assert!(kept.dir.is_dir(), "a halfway run keeps the mod for the next try");
        assert!(reports.contains(&(ModInstallPhase::Failed, false)), "{reports:?}");
        assert!(
            kept.record.problems.iter().any(|p| p.starts_with("Preparation: The preparation tools stopped.")),
            "{:?}",
            kept.record.problems
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_marked_nothing_with_no_reasons_still_leaves_nothing_behind() {
        let root = temp("nothing-no-reasons");
        let ctx = preparation_context(&root);
        let tool = root.join("res/toolchain/python/bin/python3");
        crate::test_programs::write(&tool, br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
mkdir -p "$out"
printf '{"complete": false, "nothingToPrepare": true, "problems": [], "missions": []}' > "$out/.prepare-mod.json"
echo '@@{"event":"error","message":"No battle in this mod could be made ready to play.","problems":[],"nothingToPrepare":true}'
exit 1
"#);
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let id = ctx.inspect_source(&archive).unwrap().suggested_id;
        let err = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap_err();
        assert_eq!(err, "No battle in this mod could be made ready to play.");
        assert!(!ctx.mods_dir.join(&id).exists(), "the marked install is gone even with no reasons");
        assert!(ctx.list_installed().unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_successful_prepare_again_keeps_only_its_own_notes() {
        let root = temp("fresh-notes");
        let ctx = preparation_context(&root);
        let note_file = root.join("note.txt");
        fs::write(&note_file, "qq1c_con: its setup could not be recorded (first try)").unwrap();
        let tool = root.join("res/toolchain/python/bin/python3");
        let script = format!(
            "#!/bin/sh\nout=\"$BFE_CONTENT_DIR\"\nmkdir -p \"$out/maps/qq1\"\nnote=$(cat \"{}\")\nprintf '{{\"complete\": true, \"family\": \"swbf2\", \"overlayFiles\": [], \"problems\": [\"%s\"], \"missions\": [{{\"id\": \"qq1c_con\", \"map\": \"qq1\", \"era\": \"cw\", \"mode\": \"con\", \"script\": \"qq1c_con\", \"online\": true, \"mapName\": \"Quarry\", \"plays\": true}}]}}' \"$note\" > \"$out/.prepare-mod.json\"\necho x > \"$out/maps/qq1/map.json\"\nexit 0\n",
            note_file.display()
        );
        crate::test_programs::write(&tool, script.as_bytes());
        let archive = root.join("quarry.zip");
        zip(&archive, &[("QQ1/addme.script", LUA50), ("QQ1/data/_lvl_pc/qq1/qq1.lvl", b"ucfb")]);
        let installed = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap();
        assert!(installed.prepared_ready, "{:?}", installed.record.problems);
        assert!(
            installed.record.problems.iter().any(|p| p.contains("could not be recorded")),
            "{:?}",
            installed.record.problems
        );
        fs::write(&note_file, "A note from the second run.").unwrap();
        let again = ctx.prepare_mod(&installed.record.id, &CancelToken::new(), |_| {}).unwrap();
        assert!(again.prepared_ready, "{:?}", again.record.problems);
        assert!(again.record.problems.iter().any(|p| p == "A note from the second run."), "{:?}", again.record.problems);
        assert!(
            !again.record.problems.iter().any(|p| p.contains("could not be recorded")),
            "the first run's notes are gone: {:?}",
            again.record.problems
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_2004_addon_is_prepared_into_a_root_of_its_own() {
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
        let path = mod_root.join(".prepare-mod.json");
        let original = fs::read(&path).unwrap();
        let mut receipt: serde_json::Value = serde_json::from_slice(&original).unwrap();
        for version in [3, 4] {
            receipt["version"] = version.into();
            fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
            let listed = ctx.installed(installed.record.clone(), None);
            assert!(listed.prepared_ready);
            assert_eq!(listed.record.problems.iter().any(|p| p.contains("different map content")), version == 3);
        }
        fs::write(&path, original).unwrap();
        assert_eq!(fs::read(mod_root.join("common/shell/shell.json")).unwrap(), b"mod catalog", "its own menu catalog stays");
        assert_eq!(fs::read(mod_root.join("common/common.json")).unwrap(), b"library", "the library's files are linked in");
        assert_eq!(fs::read(mod_root.join("sides/rep/units.json")).unwrap(), b"library side");
        assert!(!mod_root.join("maps/stock").exists(), "other maps stay out");
        assert!(!mod_root.join("audio/enhanced").exists(), "unrelated library banks stay out");
        assert!(!mod_root.join("missions.json").exists(), "a 2004 root lists its maps in its menu catalog");
        assert!(!mod_root.join("swbf2").exists(), "the 2005 game's tree beside the 2004 library stays out");
        assert!(mod_root.join(".prepare.json").is_file());
        assert_eq!(fs::read(library.join("common/shell/shell.json")).unwrap(), b"library catalog", "nothing is written into the library");
        assert_eq!(bfe_content::mods::battle_content_root(&ctx.mods_dir, &ctx.content_root, GameFamily::Swbf1, "qq1", None, None), ctx.content_root,
                   "installed, not enabled: the library");
        ctx.set_enabled(&installed.record.id, true).unwrap();
        assert_eq!(bfe_content::mods::battle_content_root(&ctx.mods_dir, &ctx.content_root, GameFamily::Swbf1, "qq1", None, None), mod_root);
        assert_eq!(bfe_content::mods::battle_content_root(&ctx.mods_dir, &ctx.content_root, GameFamily::Swbf1, "stock", None, None), ctx.content_root);

        // The previous map build still plays while the charged turret update waits.
        let mut old = installed.record;
        old.prepared_generation = Some(20);
        fs::rename(&mod_root, old.prepared_dir(&ctx.mods_dir, 20)).unwrap();
        write_mod_record(&installed.dir, &old).unwrap();
        assert_eq!(ctx.repairable(), [old.id.clone()]);
        ctx.prepare_mod(&old.id, &CancelToken::new(), |_| {}).unwrap();
        assert!(mod_root.join("maps/qq1/map.json").is_file());
        assert!(ctx.repairable().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// Lists every file of its output as the mod's, as the real tools do.
    #[cfg(unix)]
    const STAND_IN_SIDE_TOOLS: &[u8] = br#"#!/bin/sh
out="$BFE_CONTENT_DIR"
[ -f "$BFE_MOD_REPLACES" ] || exit 1
mkdir -p "$out/sides/rep"
printf '{"units":{"trooper":{}}}' > "$out/sides/rep/units.json"
files=$(cd "$out" && find . -type f ! -name .prepare-mod.json | sed 's|^\./|"|; s|$|"|' | paste -sd, -)
printf '{"complete":true,"family":"swbf1","missions":[],"problems":[],"overlayFiles":[%s]}' "$files" > "$out/.prepare-mod.json"
echo '@@{"event":"finished"}'
"#;

    #[cfg(unix)]
    #[test]
    fn a_2004_side_mod_prepares_and_a_damaged_one_is_repaired_from_its_kept_files() {
        let root = temp("sides1");
        let res = root.join("res");
        fs::create_dir_all(res.join("toolchain/python/bin")).unwrap();
        fs::create_dir_all(res.join("tools")).unwrap();
        crate::test_programs::write(&res.join("toolchain/python/bin/python3"), STAND_IN_SIDE_TOOLS);
        fs::write(res.join("tools/prepare.py"), b"").unwrap();
        fs::write(res.join("tools/content-version.json"), crate::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();
        let game = root.join("game1");
        fs::create_dir_all(game.join("GameData/Data/_LVL_PC/SIDE")).unwrap();
        fs::create_dir_all(game.join("GameData/Data/_LVL_PC/Common/ENG")).unwrap();
        fs::write(game.join("GameData/Data/_LVL_PC/Common/ENG/common.lvl"), b"invented").unwrap();
        let mut ctx = context(&root, [true, true]);
        ctx.toolchain = Some(ToolchainOptions {
            packaged: true,
            resources_path: Some(res.clone()),
            project_root: res,
            platform: "linux".into(),
            arch: "x64".into(),
        });
        ctx.game_dirs.insert(GameFamily::Swbf1, game);
        let archive = root.join("sides.zip");
        zip(&archive, &[("Better Sides/Data/_LVL_PC/SIDE/rep.lvl", b"ucfb"), ("Better Sides/Data/_LVL_PC/Common/ENG/common.lvl", b"ucfb")]);
        let installed = ctx.install_from_path(&archive, None, &CancelToken::new(), |_| {}).unwrap();
        let id = installed.record.id.clone();
        assert_eq!(installed.record.game, GameFamily::Swbf1);
        assert!(installed.prepared_ready, "{:?}", installed.record.problems);
        assert!(ctx.repairable().is_empty());

        let generation = ctx.current_generation(GameFamily::Swbf1);
        let units = installed.dir.join(format!("prepared/{generation}/sides/rep/units.json"));
        fs::remove_file(&units).unwrap();
        assert!(ctx.repairable().is_empty(), "a mod that is off waits for the player");
        ctx.set_enabled(&id, true).unwrap();
        assert_eq!(ctx.repairable(), std::slice::from_ref(&id));
        assert!(ctx.prepare_mod(&id, &CancelToken::new(), |_| {}).unwrap().prepared_ready);
        assert!(units.is_file() && ctx.repairable().is_empty());

        // What previews 479 to 496 left on disk (looked at after a real install with one): the work
        // finished, its receipt lists the tools' input, that input is gone, and the record names no
        // reason and no generation.
        let mut record = read_mod_record(&installed.dir).unwrap();
        record.prepared_generation = None;
        write_mod_record(&installed.dir, &record).unwrap();
        assert!(!record.problems.iter().any(|p| is_failure(p)), "{:?}", record.problems);
        let prepared = installed.dir.join("prepared");
        let old_work = prepared.join(format!("{}.work", generation - 1));
        fs::rename(prepared.join(generation.to_string()), &old_work).unwrap();
        fs::write(old_work.join(".prepare-mod.json"),
            br#"{"complete":true,"family":"swbf1","missions":[],"problems":[],"overlayFiles":[".replaces.json","sides/rep/units.json"]}"#).unwrap();
        fs::write(prepared.join(format!("{}.replaces.json", generation - 1)), b"{}").unwrap();
        assert!(is_left_out(&record, &ctx.mods_dir), "the menus tell the player");
        let mut parts = record.clone();
        parts.package_parts = vec!["Part 1".into(), "Part 2".into()];
        assert!(!is_left_out(&parts, &ctx.mods_dir), "it cannot be prepared before its parts are in");
        let mut mixed = record.clone();
        mixed.problems.push(format!("{PARTS_FROM_RELEASES}."));
        assert!(!is_left_out(&mixed, &ctx.mods_dir), "it needs other parts, not preparing");
        ctx.set_enabled(&id, false).unwrap();
        assert!(ctx.repairable().is_empty(), "a mod that is off waits for the player");
        ctx.set_enabled(&id, true).unwrap();
        ctx.set_classic_only(true).unwrap();
        assert!(ctx.repairable().is_empty(), "nothing plays, so nothing is needed");
        ctx.set_classic_only(false).unwrap();
        assert_eq!(ctx.repairable(), std::slice::from_ref(&id));
        let repaired = ctx.prepare_mod(&id, &CancelToken::new(), |_| {}).unwrap();
        assert!(repaired.prepared_ready && !repaired.record.problems.iter().any(|p| is_failure(p)), "{:?}", repaired.record.problems);
        assert_eq!(fs::read_dir(&prepared).unwrap().count(), 1, "nothing but the prepared folder is left");
        // A stopped or never finished preparation is not a finished one.
        fs::rename(prepared.join(generation.to_string()), &old_work).unwrap();
        write_mod_record(&installed.dir, &record).unwrap();
        fs::write(old_work.join(".prepare-mod.json"), br#"{"complete":false,"family":"swbf1","missions":[],"problems":[]}"#).unwrap();
        assert!(ctx.repairable().is_empty());

        // What goes wrong after the tools is in the record, and is the player's to see, not repeated at every start.
        let res = root.join("res");
        crate::test_programs::write(&res.join("toolchain/python/bin/python3"),
            br#"#!/bin/sh
printf '{"complete":true,"family":"swbf1","missions":[],"problems":[],"overlayFiles":["lost.json"]}' > "$BFE_CONTENT_DIR/.prepare-mod.json"
printf x > "$BFE_CONTENT_DIR/lost.json"
echo '@@{"event":"finished"}'
"#);
        let dir = installed.dir.clone();
        let error = ctx.prepare_mod(&id, &CancelToken::new(), |p| {
            // The file goes once the tools are done with it.
            if p.phase == ModInstallPhase::Finishing {
                let _ = fs::remove_file(dir.join(format!("prepared/{generation}.work/lost.json")));
            }
        }).unwrap_err();
        assert!(read_mod_record(&installed.dir).unwrap().problems.contains(&format!("{PREPARATION_FAILED}{error}")), "{error}");
        assert!(ctx.repairable().is_empty());

        // So does a mod whose prepared files are damaged and whose own files are bad too.
        record.prepared_generation = Some(generation);
        record.problems = vec![format!("{PREPARATION_FAILED}rep: The mod's file side/rep.lvl is cut short.")];
        write_mod_record(&installed.dir, &record).unwrap();
        fs::create_dir_all(prepared.join(generation.to_string())).unwrap();
        ctx.set_enabled(&id, true).unwrap();
        assert!(ctx.list_installed().unwrap()[0].record.problems.iter().filter(|p| is_failure(p)).count() == 2);
        assert!(ctx.repairable().is_empty());
        record.problems.clear();
        write_mod_record(&installed.dir, &record).unwrap();
        fs::write(prepared.join(format!("{generation}/.prepare-mod.json")),
            br#"{"complete":true,"family":"swbf1","missions":[],"problems":[],"overlayFiles":["sides/rep/units.json"]}"#).unwrap();
        assert_eq!(ctx.repairable(), std::slice::from_ref(&id), "{:?}", ctx.list_installed().unwrap()[0].record.problems);
        ctx.game_dirs.insert(GameFamily::Swbf1, root.join("unplugged"));
        assert!(ctx.repairable().is_empty(), "the game's folder is not there");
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

    // A fetched catalogue older than the built-in one gives way to it, and the cache keeps the
    // bytes as served (a client of another version sharing the folder reads the list as
    // published); one published since is used.
    #[test]
    fn a_fetched_catalogue_older_than_the_built_in_one_is_passed_over() {
        let root = temp("catalogue-age");
        let mut ctx = context(&root, [true, true]);
        ctx.allow_loopback_http = true;
        let list = |at: &str| {
            serde_json::json!({"schema": 1, "updated_at": at, "mods": [{"id": "swbf2-served", "game": "swbf2", "name": "Served"}]})
                .to_string()
                .into_bytes()
        };
        let old = list("2026-11-30T05:05:00Z");
        let (port, server) = serve(vec![("/old.json", old.clone()), ("/new.json", list("2099-01-01T00:00:00Z"))], 2);
        let fetched = ctx.fetch_catalogue(Some(&format!("http://127.0.0.1:{port}/old.json"))).unwrap();
        assert_eq!((fetched.from_remote, &fetched.catalogue), (true, &catalogue::bundled_catalogue()));
        assert_eq!(fs::read(catalogue::catalogue_cache_path(&ctx.mods_dir)).unwrap(), old, "cached as served");
        assert_eq!(ctx.load_cached_catalogue(), catalogue::bundled_catalogue());
        let fetched = ctx.fetch_catalogue(Some(&format!("http://127.0.0.1:{port}/new.json"))).unwrap();
        assert_eq!(fetched.catalogue.mods.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["swbf2-served"]);
        assert_eq!(ctx.load_cached_catalogue().mods[0].id, "swbf2-served");
        server.join().unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_manually_added_patch_is_known_by_digest_even_when_renamed() {
        let root = temp("manual-patch");
        let ctx = context(&root, [true, true]);
        let named = root.join("ADDON_XBOX.24 (2).rar");
        fs::write(&named, b"synthetic file name match").unwrap();
        assert_eq!(ctx.catalogue_part_entry(&named).unwrap().id, "swbf2-xbox-dlc-content");
        assert!(ctx.inspect_source(&named).is_err());
        let archive = root.join("Patch(1).zip");
        zip(&archive, &[
            ("GameData/addon/AAA-sample/addme.script", LUA50),
            ("GameData/data/_lvl_pc/common.lvl", b"ucfb"),
            ("GameData/data/_lvl_pc/shell.lvl", b"ucfb"),
            ("GameData/data/_lvl_pc/v1.3patch_strings.lvl", b"ucfb"),
        ]);
        let (size, sha) = hash_file(&archive).unwrap();
        let catalog = serde_json::json!({"schema": 1, "updated_at": "2099-01-01T00:00:00Z", "mods": [{
            "id": "swbf2-sample-patch", "game": "swbf2", "name": "Sample Patch", "size_bytes": size, "sha256": sha
        }]});
        let cache = catalogue::catalogue_cache_path(&ctx.mods_dir);
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::write(&cache, catalog.to_string()).unwrap();
        let seen = ctx.inspect_source(&archive).unwrap();
        assert!(seen.warnings.iter().any(|w| w == detect::SHELL_NOTE));
        assert!(!seen.warnings.iter().any(|w| w.contains("addme.script") || w.contains("not used")));
        let entry = ctx.catalogue_part_entry(&archive).unwrap();
        let installed = ctx.install_catalogue_file(&entry, &archive, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(installed.record.id, "swbf2-sample-patch");
        let mut old = installed.record.clone();
        old.problems = vec![
            "Its add-on script (addon/sample/addme.script) brings no game files of its own: it only adds missions to the game's own maps, which Battlefront Eternal cannot prepare yet. It is kept with the mod.".into(),
            "Battlefront Eternal draws its own menus: this mod's menu files (shell.lvl) are not used.".into(),
            "Preparation: invented failure".into(),
        ];
        assert_eq!(ctx.installed(old, None).record.problems, [detect::SHELL_NOTE, "Preparation: invented failure"]);
        assert!(installed.dir.join("source/GameData/addon/AAA-sample/addme.script").is_file());
        assert!(installed.dir.join("source/GameData/data/_lvl_pc/v1.3patch_strings.lvl").is_file());
        let mut altered = fs::read(&archive).unwrap();
        altered[0] ^= 1;
        fs::write(&archive, altered).unwrap();
        assert!(ctx.catalogue_part_entry(&archive).is_none());
        let _ = fs::remove_dir_all(&root);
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

    /// Installs a real installer package (`BFE_REAL_PACKAGE`: an installer, or an archive of
    /// installers or part archives) into `BFE_REAL_USER`'s mods folder and prints what it
    /// made; with `BFE_REAL_ENTRY` (a bundled catalogue id) the file installs as that entry's
    /// download, with every part found beside it. Nothing is prepared. Skipped without them.
    #[test]
    #[ignore]
    fn a_real_package_installs() {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        // What the Downloads watch makes of a real folder, and how long its reads take.
        if let Some(dir) = var("BFE_REAL_DOWNLOADS") {
            let started = Instant::now();
            for m in catalogue::match_downloads(&dir, &bundled_catalogue()) {
                let name = m.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                println!(
                    "MATCH {} \"{name}\" part={:?} inside={:?} keys={:?} version={:?} content={}",
                    m.entry_id, m.part, m.parts_inside, m.keys, m.version, m.by_content
                );
            }
            println!("matched in {:.2}s", started.elapsed().as_secs_f64());
        }
        let (Some(package), Some(user), Some(content)) = (var("BFE_REAL_PACKAGE"), var("BFE_REAL_USER"), var("BFE_REAL_CONTENT")) else {
            return;
        };
        let ctx = ModContext { prepared: Some([true, true]), ..ModContext::new(&user, &content) };
        let started = Instant::now();
        let mut last = String::new();
        let mut report = |p: &ModInstallProgress| {
            let line = format!("{:?} {}", p.phase, p.detail);
            if line != last && (p.phase != ModInstallPhase::Extracting || !p.detail.contains('/')) {
                println!("{:7.1}s {line} {:.0}%", started.elapsed().as_secs_f64(), p.fraction * 100.0);
                last = line;
            }
        };
        let entry_id = std::env::var("BFE_REAL_ENTRY").ok();
        let result = match entry_id.and_then(|id| bundled_catalogue().mods.into_iter().find(|e| e.id == id)) {
            Some(entry) => {
                println!("inspect: {:?}", ctx.inspect_catalogue_file(&entry, &package).map(|i| (i.parts.len(), i.warnings)));
                ctx.install_catalogue_file(&entry, &package, &CancelToken::new(), &mut report)
            }
            None => ctx.install_from_path(&package, None, &CancelToken::new(), &mut report),
        };
        match result {
            Ok(m) => {
                println!(
                    "INSTALLED {} in {:.1}s game={:?} kinds={:?} release={:?}",
                    m.record.id,
                    started.elapsed().as_secs_f64(),
                    m.record.game,
                    m.record.kinds,
                    m.record.package_version
                );
                for part in &m.record.parts {
                    println!(
                        "  part {}-{} {} [{}] \"{}\" archive={:?} release={:?} inside={:?} {:.0} bytes",
                        part.part, part.order, part.file_name, part.kind, part.title, part.archive, part.version, part.inside, part.bytes
                    );
                }
                println!("  missing={:?} addons={:?} replaces={}", m.missing_parts, m.record.addon_dirs, m.record.replaces.len());
                for problem in &m.record.problems {
                    println!("  note: {problem}");
                }
            }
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
        assert_eq!(ctx.inspect_for_install(None, &path, &cancel).unwrap_err(), CANCELLED_MSG);

        // A stop on the final record write must still discard staging.
        let cancel = CancelToken::new();
        let err = ctx.install_from_path(&path, None, &cancel, |p| {
            if p.detail == MOD_RECORD_FILE {
                assert_eq!(p.phase, ModInstallPhase::Extracting);
                cancel.cancel();
            }
        }).unwrap_err();
        assert_eq!(err, CANCELLED_MSG);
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
case "$BFE_CONTENT_DIR" in
  */shell-missions/*)
    [ -f "$BFE_MOD_ADDONS/addme.script" ] || exit 1
    case "$body" in *'"shell.lvl":'*'/SHELL.LVL"'*) ;; *) exit 1;; esac
    case "$body" in *'"v1.3patch_strings.lvl":'*) ;; *) exit 1;; esac
    ;;
esac
case "$body" in
  *mod-two*) printf '{"units":{"droid":{"hp":222}}}' > "$out/sides/cis/units.json";;
  *)         printf '{"units":{"droid":{"hp":111}}}' > "$out/sides/cis/units.json";;
esac
printf '{"complete": true, "family": "%s", "replacement": true, "problems": [], "missions": [], "overlayFiles": ["sides/cis/units.json"]}' "$BFE_FAMILY" > "$out/.prepare-mod.json"
echo '@@{"event":"step","key":"side:cis","status":"done","weight":3}'
echo '@@{"event":"finished"}'
"#;

    #[cfg(unix)]
    #[test]
    fn replacement_mods_prepare_beside_library_overlay_in_order_and_respect_classic_only() {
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
        zip(&menu_zip, &[("GameData/data/_lvl_pc/inshell.lvl", b"ucfb menu")]);
        let shell_zip = root.join("shell-missions.zip");
        zip(&shell_zip, &[
            ("GameData/addon/companion/addme.script", LUA50),
            ("GameData/data/_lvl_pc/SHELL.LVL", b"ucfb invented"),
            ("GameData/data/_lvl_pc/v1.3patch_strings.lvl", b"ucfb strings"),
        ]);

        let one = install(&ctx, &one_zip, Some("mod-one"));
        let two = install(&ctx, &two_zip, Some("mod-two"));
        let menu = install(&ctx, &menu_zip, Some("menus-only"));
        assert!(one.prepared_ready, "{:?}", one.record.problems);
        assert!(two.prepared_ready, "{:?}", two.record.problems);
        assert!(!menu.prepared_ready, "2005 menu-only inshell.lvl is not prepared");
        let shell = install(&ctx, &shell_zip, Some("shell-missions"));
        assert!(shell.prepared_ready, "{:?}", shell.record.problems);
        assert!(shell.record.problems.iter().any(|w| w == detect::SHELL_NOTE));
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

        // One missing replacement must fail before starting the tools, even
        // when another target is still available. The last good copy stays active.
        fs::remove_file(shell.dir.join("source/GameData/data/_lvl_pc/SHELL.LVL")).unwrap();
        let error = ctx.prepare_mod("shell-missions", &CancelToken::new(), |_| {}).unwrap_err();
        assert!(error.contains("shell.lvl"), "{error}");
        let retained = ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == "shell-missions").unwrap();
        assert!(retained.prepared_ready && retained.record.problems.iter().any(|p| p.contains("shell.lvl") && is_failure(p)));
        fs::remove_file(one.dir.join("prepared").join(&gen).join("swbf2/.content/sides/cis/units.json")).unwrap();
        let damaged = ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == "mod-one").unwrap();
        assert!(!damaged.prepared_ready && damaged.record.problems.iter().any(|p| p.contains("units.json")));
        let remaining = ctx.battle_root(GameFamily::Swbf2, "nab2");
        let units = fs::read_to_string(bfe_content::layout::family_dir(&remaining, GameFamily::Swbf2).join("sides/cis/units.json")).unwrap();
        assert!(units.contains("222"), "{units}");

        // Classic only returns the exact base library untouched.
        ctx.set_classic_only(true).unwrap();
        assert_eq!(ctx.battle_root(GameFamily::Swbf2, "nab2"), ctx.content_root);
        assert_eq!(fs::read_to_string(library.join("sides/cis/units.json")).unwrap(), r#"{"units":{"droid":{"hp":100}}}"#);

        for id in ["mod-one", "mod-two", "menus-only", "shell-missions"] {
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
            provides: Vec::new(),
            prepared_hash: None,
            content_sha256: None,
            prepared_generation: None,
            prepared_bytes: 0.0,
            prepared_stale: false,
            kept_prepared: None,
            local_picture: None,
            installed_at: None,
            options: Vec::new(),
            parts: Vec::new(),
            package_parts: Vec::new(),
            package_version: None,
        };
        let make =|record: ModRecord, prepared_ready: bool| InstalledMod {
            impact: record.impact(),
            record,
            enabled: false,
            order: None,
            prepared_ready,
            picture_path: None,
            dir: PathBuf::new(),
            missing_requires: Vec::new(),
            waiting_requires: Vec::new(),
            missing_parts: Vec::new(),
        };

        let addon = make(base_record("glass-canyon", GameFamily::Swbf2, &["GLC"], &[]), false);
        assert!(addon.needs_prepare());
        assert!(!make(addon.record.clone(), true).needs_prepare());

        let rep = make(base_record("cobalt-sides", GameFamily::Swbf2, &[], &["side/rep.lvl"]), false);
        assert!(rep.needs_prepare());
        assert!(!make(rep.record.clone(), true).needs_prepare());

        let swbf1_rep = make(base_record("quarry-sides", GameFamily::Swbf1, &[], &["side/cis.lvl"]), false);
        assert!(swbf1_rep.needs_prepare());

        let shell = make(base_record("missions", GameFamily::Swbf2, &[], &["shell.lvl"]), false);
        assert!(shell.needs_prepare());
        let menu_only = make(base_record("menu-skin", GameFamily::Swbf2, &[], &["inshell.lvl"]), false);
        assert!(!menu_only.needs_prepare());

        let slot10 = make(base_record("slot10-script", GameFamily::Swbf2, &[], &["user_script_10.lvl"]), false);
        assert!(slot10.needs_prepare(), "user_script_10.lvl is preparable");

        let empty = make(base_record("empty-pack", GameFamily::Swbf2, &[], &[]), false);
        assert!(!empty.needs_prepare());
    }
    #[test]
    fn detect_conflicts_reports_user_script_slot_clashes_across_enabled_mods() {
        let root = temp("user-script-clash");
        let ctx = ModContext::new(&root.join("user"), &root.join("content"));
        let make_script_mod = |id: &str, target: &str| {
            let dir = ctx.mods_dir.join(id);
            fs::create_dir_all(&dir).unwrap();
            let rec = ModRecord {
                schema: MOD_RECORD_SCHEMA,
                id: id.into(),
                name: format!("Script {id}"),
                version: "1.0".into(),
                authors: vec!["Invented Author".into()],
                game: GameFamily::Swbf2,
                kinds: vec![ModKind::Other],
                source_url: None,
                page_url: None,
                archive_sha256: None,
                content_sha256: None,
                archive_bytes: 128.0,
                licence: None,
                description: String::new(),
                addon_dirs: Vec::new(),
                data_roots: Vec::new(),
                missions: Vec::new(),
                replaces: vec![ModReplacement {
                    kind: ModKind::Other,
                    target: target.into(),
                }],
                problems: Vec::new(),
                requires: Vec::new(),
                provides: Vec::new(),
                prepared_hash: None,
                prepared_generation: None,
                prepared_bytes: 0.0,
                prepared_stale: false,
                kept_prepared: None,
                local_picture: None,
                installed_at: None,
                options: Vec::new(),
                parts: Vec::new(),
                package_parts: Vec::new(),
                package_version: None,
            };
            write_mod_record(&dir, &rec).unwrap();
        };
        make_script_mod("script-a", "user_script_10.lvl");
        make_script_mod("script-b", "User_Script_10.lvl");
        ctx.set_order(&["script-a".into(), "script-b".into()]).unwrap();

        let conflicts = ctx.detect_conflicts(GameFamily::Swbf2).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].target, "user_script_10.lvl");
        assert_eq!(conflicts[0].mod_ids, vec!["script-a", "script-b"]);
        assert_eq!(conflicts[0].winner_id, "script-b");

        ctx.set_order(&["script-b".into(), "script-a".into()]).unwrap();
        let reversed = ctx.detect_conflicts(GameFamily::Swbf2).unwrap();
        assert_eq!(reversed.len(), 1);
        assert_eq!(reversed[0].winner_id, "script-a");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_detects_mod_options_skips_idle_backups_and_persists_choices() {
        use crate::mods::script_options::test_util::*;
        use bfe_script::opcode::OpCode;

        let root = temp("mod-options-state");
        let ctx = context(&root, [false, true]);
        let src = root.join("aurora-pack");
        let mut script_root = ProtoSpec::new(0, 16);
        emit_flag_branch(&mut script_root, "Auto-Legions-REP-Disable", 0.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_auto");
        });
        emit_flag_branch(&mut script_root, "501st", 1.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_501");
        });
        script_root.code.push(ins_abc(OpCode::Return, 0, 1, 0));
        let script9_bytes = encode_script_lvl(&[("user_script_9", &script_root)]);

        for (rel, body) in [
            ("data/_lvl_pc/sound/common.bnk", &b"mod-bnk"[..]),
            ("data/_lvl_pc/sound/common_og.bnk", &b"stock-bnk"[..]),
            ("data/_lvl_pc/sound/global.lvl", LUA50),
            ("data/_lvl_pc/sound/global_ogvo.lvl", LUA50),
            ("data/_lvl_pc/user_script_9.lvl", script9_bytes.as_slice()),
            ("data/_lvl_pc/side/Skinchanger/CW.lvl", LUA50),
        ] {
            let p = src.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }

        let installed = ctx
            .install_from_path(&src, None, &CancelToken::new(), |_| {})
            .unwrap();
        let targets: Vec<&str> = installed
            .record
            .replaces
            .iter()
            .map(|r| r.target.as_str())
            .collect();
        assert!(targets.contains(&"sound/common.bnk"));
        assert!(targets.contains(&"sound/global.lvl"));
        assert!(!targets.contains(&"sound/common_og.bnk"), "idle backup excluded from replaces");
        assert!(!targets.contains(&"sound/global_ogvo.lvl"), "idle VO backup excluded from replaces");
        assert!(installed.record.options.iter().any(|g| g.id == "sound-effects"));
        assert!(installed.record.options.iter().any(|g| g.id == "clone-voice-over"));
        assert!(installed.record.options.iter().any(|g| g.id == "user-script-9"));
        assert!(installed.record.options.iter().any(|g| g.id == "republic-skins"));

        let id = &installed.record.id;
        assert_eq!(ctx.mod_options(id).unwrap().get("sound-effects").map(String::as_str), Some("mod-pack"));
        assert!(ctx.set_mod_option(id, "sound-effects", "bogus").is_err());
        assert!(ctx.set_mod_option(id, "no-such-group", "original").is_err());

        ctx.set_mod_option(id, "sound-effects", "original").unwrap();
        ctx.set_mod_option(id, "republic-skins", "501st").unwrap();
        // Inject a stale saved choice for a removed option group into state.json and
        // verify mod_options ignores it cleanly without error.
        let mut with_stale = ctx.load_state().unwrap();
        with_stale
            .default
            .options
            .entry(id.clone())
            .or_default()
            .insert("removed-legacy-flag".into(), "on".into());
        ctx.save_state(&with_stale).unwrap();

        let opts = ctx.mod_options(id).unwrap();
        assert_eq!(opts.get("sound-effects").map(String::as_str), Some("original"));
        assert_eq!(opts.get("republic-skins").map(String::as_str), Some("501st"));
        assert!(!opts.contains_key("removed-legacy-flag"));

        // Setting back to default removes the entry from state.json.
        ctx.set_mod_option(id, "sound-effects", "mod-pack").unwrap();
        let saved = ctx.load_state().unwrap();
        assert!(!saved.default.options.get(id).unwrap().contains_key("sound-effects"));

        ctx.reset_mod_options(id).unwrap();
        assert!(!ctx.load_state().unwrap().default.options.contains_key(id));

        ctx.set_mod_option(id, "clone-voice-over", "original").unwrap();
        ctx.remove_mod(id).unwrap();
        assert!(!ctx.mods_dir.join(MOD_STATE_FILE).exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_does_not_invent_revert_options_for_2004_sound_or_2005_total_conversion() {
        let root = temp("no-invented-revert-options");
        let ctx = context(&root, [true, true]);

        // Invented 2004 sound mod replacing Data/_LVL_PC/Sound/common.bnk without backups.
        let swbf1_src = root.join("swbf1-blaster-sfx");
        for (rel, body) in [
            ("Data/_LVL_PC/Sound/common.bnk", &b"custom-2004-sfx"[..]),
            ("Data/_LVL_PC/Common/ENG/common.lvl", LUA40),
        ] {
            let p = swbf1_src.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        let swbf1_mod = ctx
            .install_from_path(&swbf1_src, None, &CancelToken::new(), |_| {})
            .unwrap();
        assert_eq!(swbf1_mod.record.game, GameFamily::Swbf1);
        assert!(
            swbf1_mod.record.options.is_empty(),
            "2004 sound mod must not get 2005 revert options: {:?}",
            swbf1_mod.record.options
        );

        // Invented 2005 total conversion replacing common.bnk and global.lvl without backups.
        let swbf2_tc = root.join("galactic-conversion");
        for (rel, body) in [
            ("data/_lvl_pc/sound/common.bnk", &b"tc-sfx"[..]),
            ("data/_lvl_pc/sound/global.lvl", LUA50),
            ("data/_lvl_pc/side/rep.lvl", LUA50),
            ("data/_lvl_pc/ingame.lvl", LUA50),
        ] {
            let p = swbf2_tc.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        let tc_mod = ctx
            .install_from_path(&swbf2_tc, None, &CancelToken::new(), |_| {})
            .unwrap();
        assert_eq!(tc_mod.record.game, GameFamily::Swbf2);
        assert!(
            tc_mod.record.options.is_empty(),
            "2005 total conversion without backups must not get revert options: {:?}",
            tc_mod.record.options
        );

        let _ = fs::remove_dir_all(&root);
    }
}
