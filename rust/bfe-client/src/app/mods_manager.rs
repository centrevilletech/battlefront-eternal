//! The mod manager behind MODS on the main menu: what each tab shows, where the
//! keys are, and the work (inspecting, downloading, installing, preparing,
//! removing) done on a worker thread so the menus keep drawing. The screen
//! (`slint_mods.rs`) only shows this model and reports what was used; a pad
//! reaches every control through the same keys (A Enter, B Escape, X Space,
//! LB and RB the tabs, the D-pad the arrows).

use bfe_content::mods_overlay::{watched, ModWork};
use bfe_desktop::mods::archive_io::CANCELLED_MSG;
use bfe_desktop::mods::catalogue::{self, validate_url, MAX_DOWNLOAD_BYTES};
use bfe_desktop::mods::{
    download_arrived, size_text, CancelToken, Catalogue, CatalogueEntry, CatalogueFetchResult, CatalogueTestStatus,
    options::{built_in_text, flag_description}, InstalledMod, ModCleanup, ModConflict, ModContext, ModImpact, ModInspection, ModInstallMetadata,
    ModInstallPhase, ModInstallProgress, ModKind, ModRecord, SessionModPlan,
};
use bfe_content::mods::{ModOptionGroup, ModOptionScope};
use bfe_family::GameFamily;
use bfe_render::hud_model2::message;
use super::text_language::{caption, told};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// A credential-free https address, trimmed; anything else is refused.
pub(super) fn https_url(text: &str) -> Option<String> {
    validate_url(text, false).ok()
}

/// The mod's real title, shown as the mod's title.
pub(super) fn entry_display_name(entry: &CatalogueEntry) -> String {
    entry.name.clone()
}

/// Whether the game cannot load `entry` yet (and what it waits on).
pub(super) fn entry_coming(entry: &CatalogueEntry) -> Option<String> {
    (entry.support.as_deref() == Some("later"))
        .then(|| entry.support_note.clone().unwrap_or_else(|| caption("one more step in the game").to_string()))
}

/// The size a card shows: the pinned file's (`true`), else the host's listed size (`false`).
pub(super) fn entry_shown_size(entry: &CatalogueEntry) -> Option<(f64, bool)> {
    if entry.size_bytes > 0.0 {
        Some((entry.size_bytes, true))
    } else {
        entry.listed_size_bytes.filter(|s| *s > 0.0).map(|s| (s, false))
    }
}

/// The file name a pasted-link download is kept under while it is inspected.
fn download_name(url: &str) -> String {
    let last = url.split(['?', '#']).next().unwrap_or(url).rsplit('/').next().unwrap_or("");
    let clean: String = last.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).take(80).collect();
    if clean.is_empty() || clean.starts_with('.') { "mod-download".to_string() } else { clean }
}

/// Deletes the temporary file of a pasted-link download once the install has its own copy or stops.
fn discard_download(ctx: &ModContext, path: &Path) {
    if path.parent() == Some(ctx.mods_dir.join(".downloads").as_path()) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(ctx.mods_dir.join(".downloads"));
        let _ = std::fs::remove_dir(&ctx.mods_dir);
    }
}

/// Watches the player's Downloads folder for an archive arriving after a mod's page opened,
/// using the engine's `match_downloads` rule to tell whether the new file is the catalogue's.
#[derive(Debug)]
struct DownloadWatch {
    dir: PathBuf,
    before: BTreeMap<PathBuf, f64>,
    seen: BTreeMap<PathBuf, f64>,
}

fn archive_like(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
        super::folder_dialog::MOD_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known))
    })
}

fn file_size(path: &Path) -> Option<f64> {
    std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len() as f64)
}

impl DownloadWatch {
    fn new(dir: PathBuf) -> Self {
        let before = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| archive_like(p))
                    .filter_map(|p| file_size(&p).map(|s| (p, s)))
                    .collect()
            })
            .unwrap_or_default();
        Self { dir, before, seen: BTreeMap::new() }
    }

    /// One look at the folder: a new archive whose size held still since the last look.
    /// Uses the engine's `match_download` (the cached catalogue, else `entry` alone for a
    /// local catalogue file) to prefer a file that is `entry`'s by what it says or its name.
    fn scan(&mut self, ctx: &ModContext, entry: &CatalogueEntry) -> Option<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return None };
        let mut ready = Vec::new();
        for path in entries.flatten().map(|e| e.path()).filter(|p| archive_like(p)) {
            let Some(size) = file_size(&path) else { continue };
            if self.before.get(&path) == Some(&size) || size <= 0.0 {
                continue;
            }
            let stable = self.seen.get(&path) == Some(&size);
            self.seen.insert(path.clone(), size);
            if stable {
                ready.push(path);
            }
        }
        if ready.is_empty() {
            return None;
        }
        ready.sort();
        // A browser can finish an unrelated download while the mod is still coming.
        // Keep waiting for the requested file. A renamed download can still be dropped.
        for path in ready {
            if entry_matches_in(ctx, &path, entry) {
                return Some(path);
            }
            if let Some(size) = self.seen.remove(&path) {
                self.before.insert(path, size);
            }
        }
        None
    }
}

/// Whether the file at `path` is `entry`'s page download: by the cached catalogue, else (a
/// local catalogue file, or an entry the cache lacks) by `entry` alone; a file another
/// cached entry knows is that one's.
fn entry_matches_in(ctx: &ModContext, path: &Path, entry: &CatalogueEntry) -> bool {
    match ctx.match_download(path) {
        Some(found) => found.entry_id == entry.id,
        None => entry_matches_file(path, entry),
    }
}

fn entry_matches_file(path: &Path, entry: &CatalogueEntry) -> bool {
    catalogue::match_download(path, std::slice::from_ref(entry)).is_some_and(|m| m.entry_id == entry.id)
}

/// The latest download to arrive in `dir` of each installed catalogue mod (by `known`) that is
/// a new release of it ([`ModContext::is_update`]), by the mod's id. Release numbers are never
/// compared: they follow no one format.
fn find_updates(ctx: &ModContext, dir: &Path, known: &Catalogue) -> BTreeMap<String, PathBuf> {
    let mut best: BTreeMap<String, (catalogue::DownloadMatch, Option<std::time::SystemTime>)> = BTreeMap::new();
    for found in catalogue::match_downloads(dir, known).into_iter().filter(|m| m.by_name && ctx.is_update(m)) {
        let arrived = download_arrived(&found.path);
        if best.get(&found.entry_id).is_none_or(|(_, at)| arrived > *at) {
            best.insert(found.entry_id.clone(), (found, arrived));
        }
    }
    best.into_iter().map(|(id, (m, _))| (id, m.path)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Featured,
    Installed,
    Add,
}

impl Tab {
    pub(super) fn index(self) -> i32 {
        match self {
            Tab::Featured => 0,
            Tab::Installed => 1,
            Tab::Add => 2,
        }
    }
    fn from_index(index: usize) -> Self {
        match index {
            0 => Tab::Featured,
            2 => Tab::Add,
            _ => Tab::Installed,
        }
    }
}

/// Where the keys are (numbered as the screen's `focus-zone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Zone {
    Tabs,
    Classic,
    List,
    Add,
    Footer,
    Detail,
}

impl Zone {
    pub(super) fn index(self) -> i32 {
        match self {
            Zone::Tabs => 0,
            Zone::Classic => 1,
            Zone::List => 2,
            Zone::Add => 3,
            Zone::Footer => 4,
            Zone::Detail => 5,
        }
    }
}

/// The games in the order the screen offers them.
pub(super) const GAMES: [GameFamily; 2] = [GameFamily::Swbf2, GameFamily::Swbf1];

pub(super) fn game_label(game: GameFamily) -> &'static str {
    match game {
        GameFamily::Swbf1 => "BATTLEFRONT",
        GameFamily::Swbf2 => "BATTLEFRONT II",
    }
}

pub(super) fn game_tag(game: GameFamily) -> &'static str {
    match game {
        GameFamily::Swbf1 => "BF",
        GameFamily::Swbf2 => "BF II",
    }
}

/// A fact line of the detail panel or the sheet.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fact {
    pub label: String,
    pub value: String,
    pub warn: bool,
}

/// One projected option row for the selected installed mod's detail pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OptionRowState {
    pub section: String,
    pub label: String,
    pub value: String,
    pub note: String,
    pub changed: bool,
    pub disabled: bool,
    pub server_choice: bool,
}

fn fact(label: &str, value: impl Into<String>) -> Fact {
    Fact { label: label.to_string(), value: value.into(), warn: false }
}

/// The file and instructions are shared by Featured, the Downloads watch and Get and Join.
fn zip_guide(entry: &CatalogueEntry, pick: &str) -> Option<String> {
    let (file, _) = entry.main_zip()?;
    Some(format!("{}\n{file}\n{} {} {}", entry.version, entry.description, caption("Keep it zipped."), caption(pick)))
}

pub(super) fn featured_guide(entry: &CatalogueEntry) -> Option<String> {
    zip_guide(entry, "If missed, select the ZIP in ADD A MOD.")
}

/// Describe the combined selection, including neighbouring and previously
/// installed parts. An optional add-on can carry a different release.
pub(super) fn package_fact(entry: &CatalogueEntry, parts: &[bfe_desktop::mods::ModPart]) -> Option<Fact> {
    let (file, expected) = entry.main_zip()?;
    let mut found = Vec::new();
    let mut missing = Vec::new();
    let mut releases = std::collections::BTreeSet::new();
    for item in &entry.parts {
        let mut present = false;
        for part in parts {
            // An unlisted numbered part can occupy an optional add-on's slot.
            let name = match &part.listed_as {
                Some(name) => Some(name.as_str()),
                None if !item.optional => entry.part_name(part.part),
                None => None,
            };
            if name == Some(item.name.as_str()) {
                present = true;
                if !item.optional {
                    releases.insert(part.version.as_deref().unwrap_or_default());
                }
            }
        }
        if present {
            found.push(if item.optional { say!("{name} (optional)", name = item.name) } else { item.name.clone() });
        } else if !item.optional {
            missing.push(item.name.as_str());
        }
    }
    let mut line = if found.is_empty() {
        caption("No package parts recognized.").to_string()
    } else {
        say!("Found {names}.", names = found.join(", "))
    };
    if !missing.is_empty() {
        line.push_str(&format!(" {}", say!("Missing {names}.", names = missing.join(", "))));
    }
    let warn = !missing.is_empty() || releases.len() != 1 || !releases.contains(expected);
    if releases.len() > 1 {
        line.push(' ');
        line.push_str(caption("Main parts are from different releases. Preparation waits until they match."));
    } else if let Some(other) = releases.first().filter(|v| **v != expected) {
        line.push(' ');
        line.push_str(&if other.is_empty() {
            say!("Main parts give no release number. The featured release is {version}.", version = expected)
        } else {
            say!("Main parts report {found}. The featured release is {version}.", found = other, version = expected)
        });
    }
    if warn {
        line.push_str(&format!(" {}", say!("Put {file} in a folder by itself. Select it in ADD A MOD, still zipped.", file)));
    }
    Some(Fact { label: "PACKAGE".into(), value: line, warn })
}

/// The ZIP guide already names the missing parts and how to recover. Keep other
/// warnings, including mixed releases and any errors from a previous preparation.
pub(super) fn package_notes(notes: &[String], guided: bool) -> impl Iterator<Item = &String> {
    notes.iter().filter(move |note| !guided || !bfe_desktop::mods::is_missing_parts_note(note))
}

/// Where an install's files come from.
#[derive(Clone, Debug)]
pub(super) enum Source {
    Path(PathBuf),
    Downloaded(PathBuf, String),
}

impl Source {
    fn path(&self) -> &Path {
        match self {
            Source::Path(p) | Source::Downloaded(p, _) => p,
        }
    }
}

/// The steps a progress sheet names, in order.
const LOCAL_STEPS: [&str; 4] = ["CHECK", "UNPACK", "PREPARE", "DONE"];
const DOWNLOAD_STEPS: [&str; 6] = ["DOWNLOAD", "CHECK", "UNPACK", "PREPARE", "DONE", ""];

#[derive(Clone, Debug)]
pub(super) struct Progress {
    pub title: String,
    pub mark: String,
    pub steps: Vec<&'static str>,
    pub current: usize,
    pub fraction: f32,
    pub indeterminate: bool,
    pub detail: String,
    pub eta: Option<f64>,
    /// Why a preparation stopped, one reason per entry: the first few are shown on the
    /// sheet, the whole list is in the session log (it goes with a bug report).
    pub problems: Vec<String>,
    /// The tools found nothing to prepare (their marker through the progress reports).
    pub nothing_to_prepare: bool,
    /// `Some(Ok(name))` when installed, `Some(Err(reason))` when it stopped.
    pub outcome: Option<Result<String, String>>,
    pub cancelling: bool,
    pub installed_id: Option<String>,
    /// Why this started by itself, shown while it runs.
    pub why: String,
}

impl Progress {
    fn new(title: String, name: String, download: bool) -> Self {
        let steps: Vec<&'static str> = if download {
            DOWNLOAD_STEPS.iter().copied().filter(|s| !s.is_empty()).collect()
        } else {
            LOCAL_STEPS.to_vec()
        };
        Self {
            mark: initials(&name),
            title,
            current: if download { 0 } else { 1 },
            steps,
            fraction: 0.0,
            indeterminate: true,
            detail: String::new(),
            eta: None,
            problems: Vec::new(),
            nothing_to_prepare: false,
            outcome: None,
            cancelling: false,
            installed_id: None,
            why: String::new(),
        }
    }

    fn step_of(&self, phase: ModInstallPhase) -> usize {
        let name = match phase {
            ModInstallPhase::Downloading => "DOWNLOAD",
            ModInstallPhase::Verifying => "CHECK",
            ModInstallPhase::Extracting => "UNPACK",
            ModInstallPhase::Preparing | ModInstallPhase::Finishing => "PREPARE",
            ModInstallPhase::Done => "DONE",
            ModInstallPhase::Cancelled | ModInstallPhase::Failed => return self.current,
        };
        self.steps.iter().position(|s| *s == name).unwrap_or(self.current)
    }

    fn apply(&mut self, p: &ModInstallProgress) {
        self.nothing_to_prepare |= p.nothing_to_prepare;
        // Automatic preparation starts after the source has landed, even for an update
        // whose id was already installed. A stop from here can be continued.
        if p.phase == ModInstallPhase::Preparing {
            self.installed_id.clone_from(&p.mod_id);
        }
        let step = self.step_of(p.phase);
        if step >= self.current || (p.phase == ModInstallPhase::Downloading && p.done_bytes <= 0.0) {
            self.current = step;
        }
        self.indeterminate = p.total_bytes <= 0.0 && p.fraction <= 0.0;
        self.fraction = p.fraction;
        self.detail = if p.total_bytes > 0.0 && p.phase == ModInstallPhase::Downloading {
            say!("{done} of {total}", done = size_text(p.done_bytes), total = size_text(p.total_bytes))
        } else if p.phase == ModInstallPhase::Downloading && p.done_bytes > 0.0 {
            say!("{done} so far", done = size_text(p.done_bytes))
        } else if !p.detail.is_empty() {
            format!("{}: {}", told(&p.phase_label), told(&p.detail))
        } else {
            told(&p.phase_label)
        };
        self.eta = p.eta_seconds;
    }

    pub(super) fn eta_text(&self) -> String {
        match self.eta {
            Some(s) if s >= 90.0 => say!("About {n} min left", n = (s / 60.0).round() as u32),
            Some(s) if s >= 1.0 => caption("Less than a minute left").to_string(),
            _ => String::new(),
        }
    }
}

/// A text of a mod's option: a mod's author wrote it, unless it is one this program gives the group.
fn option_text(group: &ModOptionGroup, text: &str) -> String {
    if group.generated && built_in_text(&group.id, text) { told(text) } else { text.to_string() }
}

fn option_label(group: &ModOptionGroup) -> String {
    // A detected flag's name is supplied by the mod, even one named On or Off.
    if flag_description(group).is_some() { group.label.clone() } else { option_text(group, &group.label) }
}

/// The name of the option `id` of a mod and of its choice `value`, as the rows show them.
fn needed_option(record: &ModRecord, id: &str, value: &str) -> Option<(String, String)> {
    let group = record.options.iter().find(|g| g.id == id)?;
    let choice = group.choices.iter().find(|c| c.id == value);
    Some((option_label(group), choice.map_or_else(|| value.to_string(), |c| option_text(group, &c.label))))
}

#[derive(Clone, Debug)]
pub(super) enum Sheet {
    /// "About to install": what the core found, one confirm.
    Confirm {
        source: Source,
        inspection: Box<ModInspection>,
        meta: Option<Box<ModInstallMetadata>>,
        /// Catalogue entry when the file came from a featured mod's page (installed via `install_catalogue_file`).
        catalogue_entry: Option<Box<CatalogueEntry>>,
        /// Picked up from the Downloads folder: its file name and whether it is the file the catalogue lists.
        found: Option<(String, bool)>,
        /// Its files do not say which game it is for: the sheet asks first (button 0 the 2005
        /// game, 1 the 2004 game), then becomes the usual confirm.
        choose_game: bool,
        button: usize,
    },
    /// A featured mod needs others first: offered in the same flow.
    Requires { entry: Box<CatalogueEntry>, needs: Vec<CatalogueEntry>, button: usize },
    Progress(Progress),
    Message { eyebrow: String, title: String, text: String, error: bool },
    /// Removing a mod: `needed_by` names the enabled mods that need it.
    Remove { id: String, name: String, needed_by: Vec<String>, button: usize },
    /// A server needs mods the player lacks: named with credits and size, GET AND JOIN or back.
    Join { button: usize },
    /// A join waits for the one mod it lacks from the mod's page (the waiting banner, over the
    /// server browser): STOP gives up the join.
    JoinWait,
}

enum JobEvent {
    Progress(ModInstallProgress),
    /// A local file or a download looked at, ready for the "about to install" sheet.
    Inspected(Result<Box<Looked>, String>),
    Installed(Result<Box<InstalledMod>, String>),
}

struct Job {
    rx: Receiver<JobEvent>,
    cancel: CancelToken,
    /// The catalogue id being installed, for its card's state.
    catalogue_id: Option<String>,
    /// The installed mod this job prepares: it stays installed when the job stops.
    prepares: Option<String>,
}

/// What looking at a file found, with what is known of it from elsewhere.
struct Looked {
    source: Source,
    inspection: ModInspection,
    meta: Option<ModInstallMetadata>,
    catalogue_entry: Option<CatalogueEntry>,
    found: Option<(String, bool)>,
}

/// Picked files, drops and pasted links all go through the same catalogue and safety checks.
fn inspect_mod(
    ctx: &ModContext,
    source: Source,
    meta: Option<ModInstallMetadata>,
    catalogue_entry: Option<CatalogueEntry>,
    found: Option<(String, bool)>,
    cancel: &CancelToken,
) -> Result<Looked, String> {
    let path = source.path();
    let catalogue_entry = match catalogue_entry {
        // A drop during a page download may be a different mod, such as its prerequisite.
        Some(expected) if matches!(found, Some((_, false))) => {
            let identified = ctx.catalogue_part_entry(path);
            if let Some(other) = identified.as_ref().filter(|other| other.id != expected.id) {
                let retry = expected.main_zip().map_or(expected.name.as_str(), |(file, _)| file);
                return Err(say!("This file belongs to {name}. Add it separately, then try {file} again.", name = other.name, file = retry));
            }
            if let Some((file, _)) = expected.main_zip().filter(|_| identified.is_none()) {
                return Err(say!("This doesn't match {name}. Choose {file}, still zipped. To add another mod, use ADD A MOD separately.", name = expected.name, file));
            }
            Some(expected)
        }
        Some(entry) => Some(entry),
        None => ctx.catalogue_part_entry(path),
    };
    let inspection = ctx.inspect_for_install(catalogue_entry.as_ref(), path, cancel).map_err(|reason| {
        // This hint changes no identification or checks. The legacy Windows installer
        // is a different download from the checksum-pinned archive in Featured.
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".exe") && name.contains("patch") && name.contains("1.3") {
            format!("{reason} To get the verified ZIP directly, open FEATURED for Battlefront II, select Unofficial v1.3 Patch and choose INSTALL.")
        } else {
            reason
        }
    })?;
    Ok(Looked { source, inspection, meta, catalogue_entry, found })
}

/// A featured mod's page is open in the browser: the manager waits for its file.
pub(super) struct Waiting {
    pub(super) entry: CatalogueEntry,
    watch: Option<DownloadWatch>,
    last: std::time::Instant,
}

enum FeedEvent {
    Catalogue(CatalogueFetchResult),
    Picture(String, Result<PathBuf, String>),
    /// Newer releases of installed featured mods in the Downloads folder, by mod id.
    Updates(BTreeMap<String, PathBuf>),
}

/// What the screen should do for the client after a key or a click.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Stay,
    Leave,
}

const CLEANING: &str = "Clearing removed mod files in the background. You can keep using Mods.";

/// Deletes what removals left (`left`, which holds the mod just removed too). When that could
/// not be looked for, the mod just removed (`own`) still goes and the warning stays.
fn clear_removed(own: Option<ModCleanup>, left: Result<Option<ModCleanup>, String>) -> Result<(), String> {
    match left {
        Ok(left) => left.map_or(Ok(()), ModCleanup::finish),
        Err(error) => own.map_or(Ok(()), ModCleanup::finish).and(Err(error)),
    }
}

struct CheckedMods {
    installed: Result<Vec<InstalledMod>, String>,
    cleaning: bool,
    /// Whether the mods' files were gone through; the list comes first without that.
    checked: bool,
}

struct Opening {
    removing: bool,
    list: Receiver<CheckedMods>,
    dropped: Option<PathBuf>,
    /// The list is up, its mods' files still being checked.
    listed: bool,
    work: std::sync::Arc<ModWork>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        // Leaving the screen ends the check: nothing waits for its result.
        self.work.stop();
    }
}

pub(super) struct ModsManager {
    opening: Option<Opening>,
    // Closing the screen must not let another check race a worker still
    // preparing or moving a mod. Deleting a detached folder needs no hold.
    pub(super) reader: std::sync::Weak<()>,
    /// How the newest cleanup went. It tries again what an earlier one could not clear, so
    /// nothing waits for the earlier one's answer.
    cleanup: Option<Receiver<Result<(), String>>>,
    cleaning: bool,
    pub(super) changed: bool,
    pub(super) ctx: ModContext,
    pub(super) tab: Tab,
    pub(super) game: GameFamily,
    pub(super) zone: Zone,
    /// The item of the tab strip: 0-2 the tabs, 3-4 the games.
    pub(super) tab_cursor: usize,
    pub(super) row: usize,
    pub(super) action: usize,
    pub(super) card: usize,
    pub(super) card_columns: usize,
    pub(super) card_detail: bool,
    pub(super) detail_cursor: usize,
    pub(super) add_cursor: usize,
    pub(super) footer: usize,
    pub(super) link_draft: String,
    pub(super) installed: Vec<InstalledMod>,
    /// The order the rows show in while the screen is open: the core's order when it opened,
    /// kept when a mod is turned on or off (the core puts enabled mods first, which moved the
    /// row away from under the pointer and put another mod under the next click).
    row_order: Vec<String>,
    conflicts: Vec<ModConflict>,
    /// What preparing each mod looked at takes, by id, until the list is read again.
    needs: RefCell<BTreeMap<String, Option<String>>>,
    option_values: BTreeMap<String, BTreeMap<String, String>>,
    pub(super) classic_only: bool,
    pub(super) catalogue: Vec<CatalogueEntry>,
    pub(super) catalogue_loading: bool,
    pub(super) catalogue_note: Option<(String, bool)>,
    catalogue_asked: bool,
    feed_rx: Option<Receiver<FeedEvent>>,
    feed_tx: Option<mpsc::Sender<String>>,
    feed_cancel: CancelToken,
    pub(super) pictures: BTreeMap<String, Option<PathBuf>>,
    pub(super) sheet: Option<Sheet>,
    job: Option<Job>,
    pub(super) status: Option<(String, bool)>,
    pub(super) add_note: Option<(String, bool)>,
    pub(super) prepared: [bool; 2],
    dialog: Option<Receiver<Result<Option<PathBuf>, String>>>,
    /// Pages to open in the browser (taken by the client).
    pub(super) open_pages: Vec<String>,
    /// Ticks while a progress sheet is up, for its moving stripe.
    pub(super) tick: i32,
    pub(super) error_text: Option<String>,
    pub(super) waiting: Option<Waiting>,
    /// A newer release of an installed featured mod found in Downloads, by the mod's id.
    pub(super) updates: BTreeMap<String, PathBuf>,
    /// The featured mod to go on with once the one it needs is installed.
    then: Option<CatalogueEntry>,
    /// Joining a server that needs mods the player lacks (the manager is up over the browser).
    pub(super) join: Option<JoinGate>,
    /// Every mod the server needs is in: the client joins with this.
    pub(super) join_ready: Option<bfe_shell::screens::MultiplayerLaunch>,
    /// Mods to prepare again by themselves on this visit: outdated, or with damaged prepared files.
    repairs: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct JoinGate {
    pub(super) launch: bfe_shell::screens::MultiplayerLaunch,
    pub(super) server: String,
    pub(super) plan: SessionModPlan,
}

/// Up to two initials of a name, for a picture's placeholder ("Ember Ridge" -> "ER").
pub(super) fn initials(name: &str) -> String {
    const SKIP: [&str; 9] = ["THE", "OF", "A", "STAR", "WARS", "BATTLEFRONT", "MOD", "AND", "II"];
    let words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_uppercase())
        .collect();
    let picked: String = words
        .iter()
        .filter(|w| !SKIP.contains(&w.as_str()))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    if !picked.is_empty() {
        return picked;
    }
    words.first().map(|w| w.chars().take(2).collect()).unwrap_or_default()
}

pub(super) fn byline(authors: &[String]) -> String {
    match authors.len() {
        0 => String::new(),
        1 => say!("by {name}", name = authors[0]),
        2 => say!("by {first} and {second}", first = authors[0], second = authors[1]),
        3 => say!("by {first}, {second} and {third}", first = authors[0], second = authors[1], third = authors[2]),
        n => counted!("by {first}, {second} and {n} others", "by {first}, {second} and {n} other", n - 2, first = authors[0], second = authors[1]),
    }
}

pub(super) fn kinds_label(kinds: &[ModKind]) -> String {
    let names: Vec<&str> = kinds
        .iter()
        .map(|k| match k {
            ModKind::Map => "Maps",
            ModKind::Side => "Sides",
            ModKind::Sound => "Sound",
            ModKind::Interface => "Interface",
            ModKind::TotalConversion => "Total conversion",
            ModKind::Other => "Other files",
        })
        .collect();
    names.into_iter().map(super::text_language::caption).collect::<Vec<_>>().join(", ")
}

/// A replaced file as a player reads it: `side/rep.lvl` -> `rep`.
fn short_target(target: &str) -> String {
    let last = target.rsplit('/').next().unwrap_or(target);
    last.strip_suffix(".lvl").unwrap_or(last).to_string()
}

pub(super) fn part_line(part: &bfe_desktop::mods::ModPart) -> String {
    let version = part.version.as_deref().unwrap_or(caption("unversioned"));
    let file = part.inside.as_ref().map_or_else(|| part.file_name.clone(), |archive| say!("{names} in {archive}", names = part.file_name, archive));
    format!("{file} ({version})")
}

/// The first names of a list, and how many follow.
fn and_more(shown: &[&str], more: usize) -> String {
    let names = shown.join(", ");
    if more > 0 { say!("{names} and {n} more", names, n = more) } else { names }
}

pub(super) fn replaces_line(replaces: &[bfe_desktop::mods::ModReplacement]) -> String {
    let mut by_kind: BTreeMap<ModKind, Vec<String>> = BTreeMap::new();
    for r in replaces {
        let list = by_kind.entry(r.kind).or_default();
        let name = short_target(&r.target);
        if !list.contains(&name) {
            list.push(name);
        }
    }
    by_kind
        .into_iter()
        .map(|(kind, names)| {
            let shown: Vec<&str> = names.iter().take(8).map(String::as_str).collect();
            let more = names.len().saturating_sub(8);
            format!("{}: {}", kinds_label(&[kind]), and_more(&shown, more))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn missions_line(missions: &[bfe_desktop::mods::ModMission]) -> String {
    let mut maps: Vec<(String, Vec<String>)> = Vec::new();
    for m in missions {
        let mode = if m.mode_name.is_empty() { m.mode.to_uppercase() } else { m.mode_name.clone() };
        let name = if m.map_name.is_empty() { m.map.to_uppercase() } else { m.map_name.clone() };
        match maps.iter_mut().find(|(n, _)| *n == name) {
            Some((_, modes)) => {
                if !modes.contains(&mode) {
                    modes.push(mode);
                }
            }
            None => maps.push((name, vec![mode])),
        }
    }
    let mut lines: Vec<String> = maps.iter().take(6).map(|(n, modes)| format!("{n}: {}", modes.join(", "))).collect();
    if maps.len() > 6 {
        lines.push(counted!("and {n} more maps", "and {n} more map", maps.len() - 6));
    }
    lines.join("\n")
}

/// The mods of this player's profile for the library at `content_dir`, with what the
/// preparation tools need (the game folder and the tools, as the first run finds them).
pub(super) fn context_for(settings: &super::settings::AppSettingsStore, content_dir: Option<&Path>, prepared: [bool; 2]) -> ModContext {
    let content = content_dir.map(Path::to_path_buf).unwrap_or_else(|| settings.paths.user_data_dir.join("content"));
    let mut ctx = ModContext::new(&settings.paths.user_data_dir, &content);
    ctx.prepared = Some(prepared);
    let resources = super::settings::application_resources();
    ctx.toolchain = Some(bfe_desktop::prepare::ToolchainOptions {
        packaged: resources.is_some(),
        resources_path: resources,
        project_root: settings.paths.project_root.clone(),
        platform: super::settings::current_platform_str().into(),
        arch: super::settings::current_arch_str().into(),
    });
    if let Some(dir) = settings.desktop.game_dir_for(GameFamily::Swbf2) {
        ctx.game_dirs.insert(GameFamily::Swbf2, PathBuf::from(dir));
    }
    if let Some(dir) = settings.desktop.game_dir_for(GameFamily::Swbf1) {
        ctx.game_dirs.insert(GameFamily::Swbf1, PathBuf::from(dir));
    }
    // The 2005 preparation reads mission scripts through this program, as the first run does.
    let options = super::first_run::options_for(GameFamily::Swbf2, Path::new(""), &content, settings, false);
    ctx.tool_env = options.env;
    ctx.enhanced_sound = settings.desktop.enhanced_sound != Some(false) && settings.interface.get_bool("enhanceModAudio");
    // A prepared mod is measured against the library: where it plays a mission as the game
    // does, it keeps its looks on servers that do not play it.
    ctx.play_check = Some(bfe_content_native::mod_play::play_check);
    ctx
}

impl ModsManager {
    fn empty(ctx: ModContext, prepared: [bool; 2]) -> Self {
        Self {
            opening: None,
            reader: std::sync::Weak::new(),
            cleanup: None,
            cleaning: false,
            changed: false,
            ctx,
            tab: Tab::Installed,
            game: if prepared[1] || !prepared[0] { GameFamily::Swbf2 } else { GameFamily::Swbf1 },
            zone: Zone::List,
            tab_cursor: 1,
            row: 0,
            action: 0,
            card: 0,
            card_columns: 3,
            card_detail: false,
            detail_cursor: 0,
            add_cursor: 0,
            footer: 0,
            link_draft: String::new(),
            installed: Vec::new(),
            row_order: Vec::new(),
            conflicts: Vec::new(),
            needs: RefCell::default(),
            option_values: BTreeMap::new(),
            classic_only: false,
            catalogue: Vec::new(),
            catalogue_loading: false,
            catalogue_note: None,
            catalogue_asked: false,
            feed_rx: None,
            feed_tx: None,
            feed_cancel: CancelToken::new(),
            pictures: BTreeMap::new(),
            sheet: None,
            job: None,
            status: None,
            add_note: None,
            prepared,
            dialog: None,
            open_pages: Vec::new(),
            tick: 0,
            error_text: None,
            waiting: None,
            updates: BTreeMap::new(),
            then: None,
            join: None,
            join_ready: None,
            repairs: Vec::new(),
        }
    }

    pub(super) fn new(ctx: ModContext, prepared: [bool; 2]) -> Self {
        let mut manager = Self::empty(ctx, prepared);
        manager.reload();
        manager.select_initial_tab();
        manager
    }

    /// Let the player leave while a large installation is being checked.
    pub(super) fn open(ctx: ModContext, prepared: [bool; 2], reader: std::sync::Arc<()>) -> Self {
        let mut manager = Self::empty(ctx, prepared);
        manager.reader = std::sync::Arc::downgrade(&reader);
        manager.check_installed(None);
        manager
    }

    fn check_installed(&mut self, remove: Option<String>) {
        let ctx = self.ctx.clone();
        let reader = self.reader.upgrade();
        let removing = remove.is_some();
        let work = std::sync::Arc::new(ModWork::default());
        let watch = std::sync::Arc::clone(&work);
        let (tx, list) = mpsc::channel();
        let (done, cleanup) = mpsc::channel();
        if let Err(error) = std::thread::Builder::new().name("bfe-installed-mods".into()).spawn(move || {
            // Files still held from an earlier removal are tried again with this one, so the
            // cleanup is only called complete when nothing is left.
            let (own, left) = match remove {
                Some(id) => match ctx.detach_mod(&id) {
                    Ok(own) => (own, ctx.interrupted_removals()),
                    Err(error) => (None, Err(error)),
                },
                None => (None, ctx.interrupted_removals()),
            };
            let cleaning = own.is_some() || matches!(left, Ok(Some(_)));
            if !removing {
                let _ = tx.send(CheckedMods { installed: ctx.list_as_known(&[]), cleaning, checked: false });
            }
            let result = watched(&watch, || ctx.list_installed());
            drop(reader);
            let _ = tx.send(CheckedMods { installed: result, cleaning, checked: true });
            // No more reads of live mods or writes to profiles from here.
            let _ = done.send(clear_removed(own, left));
        }) {
            eprintln!("Cannot check installed mods: {error}");
        }
        self.cleanup = Some(cleanup);
        self.cleaning = false;
        self.opening = Some(Opening { list, dropped: None, removing, listed: false, work });
    }

    pub(super) fn removing(&self) -> bool {
        self.opening.as_ref().is_some_and(|o| o.removing)
    }

    /// Whether there is no list to show yet.
    pub(super) fn checking(&self) -> bool {
        self.opening.as_ref().is_some_and(|o| !o.listed)
    }

    /// Whether the listed mods' files are still being checked: mods can be turned on and off, not
    /// installed, prepared or removed.
    pub(super) fn settling(&self) -> bool {
        self.opening.is_some()
    }

    pub(super) fn check_note(&self) -> Option<String> {
        if self.cleaning { return Some(caption(CLEANING).to_owned()); }
        self.opening.as_ref().filter(|o| o.listed).map(|o| say!("Checking the files of your mods... {size} so far", size = o.work.files()))
    }

    fn select_initial_tab(&mut self) {
        if self.error_text.is_some() {
            return;
        }
        // With nothing installed the manager opens on what can be installed.
        if self.installed.is_empty() {
            self.tab = Tab::Featured;
            self.tab_cursor = 0;
            self.ensure_catalogue();
        } else if !self.installed.iter().any(|m| m.record.game == self.game) {
            self.set_game(self.installed[0].record.game);
        }
        self.settle_zone();
    }

    /// The player opened the screen: what only needs preparing again is prepared, one mod after the
    /// other, as if they had pressed PREPARE. Each mod is tried once a start.
    pub(super) fn prepare_what_needs_it(&mut self) {
        // Asked again once the check is through.
        if self.settling() {
            return;
        }
        self.repairs = self.ctx.repairs_among(&self.installed);
    }

    fn start_next_repair(&mut self) {
        static TRIED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
        if self.classic_only {
            self.repairs.clear();
            return;
        }
        // Since the queue was made the player may have turned a mod off, or an update of it failed.
        let repairable = self.ctx.repairs_among(&self.installed);
        while !self.repairs.is_empty() {
            let id = self.repairs.remove(0);
            let Some(m) = self.installed.iter().find(|m| m.record.id == id && repairable.contains(&id)) else { continue };
            let (name, dir, game, outdated) = (m.record.name.clone(), m.dir.clone(), m.record.game, m.record.needs_swbf2_refresh());
            let earlier = outdated || m.can_refresh_gameplay(&self.ctx.mods_dir);
            if TRIED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(dir) {
                eprintln!("mods: preparing {id} again, its prepared files are {}", if earlier { "from an earlier version" } else { "damaged or unfinished" });
                let why = if earlier {
                    "This mod was prepared by an earlier version and needs to be prepared again."
                } else {
                    "This mod's prepared files are damaged or unfinished, so it is prepared again."
                };
                let others = if outdated && self.waits_for(&id) { caption("Your other Battlefront II mods wait for it.") } else { "" };
                let why = message::sentences([caption(why), others]);
                // Its row is the one highlighted afterwards: a player who cancels can turn it off there.
                self.set_tab(Tab::Installed);
                self.set_game(game);
                self.row = self.shown_rows().iter().position(|m| m.record.id == id).unwrap_or(0);
                self.zone = Zone::List;
                self.action = 0;
                self.start_prepare(id, name);
                if let Some(Sheet::Progress(p)) = &mut self.sheet {
                    p.why = why;
                }
                return;
            }
        }
    }

    /// Whether other mods that are on wait for the outdated 2005 mod `id`.
    fn waits_for(&self, id: &str) -> bool {
        self.installed.iter().any(|m| m.enabled && m.record.id != id && m.record.game == GameFamily::Swbf2)
    }

    /// Whether the preparation tools run for a mod now.
    pub(super) fn preparing(&self) -> bool {
        self.job.is_some() && matches!(&self.sheet, Some(Sheet::Progress(p)) if p.outcome.is_none())
    }

    /// Reads the installed mods, their state and the conflicts again.
    pub(super) fn reload(&mut self) {
        self.apply_installed(self.ctx.list_installed());
    }

    /// [`Self::reload`] where only which mods play, or their order, changed: no file is read again.
    fn relist(&mut self) {
        self.apply_installed(self.ctx.list_as_known(&self.installed));
    }

    /// The disk space and time preparing `m` still takes, or would take again.
    pub(super) fn prepare_needs(&self, m: &InstalledMod) -> Option<String> {
        let mut needs = self.needs.borrow_mut();
        needs.entry(m.record.id.clone()).or_insert_with(|| self.ctx.prepare_needs(&m.record).map(|n| n.text())).clone()
    }

    fn apply_installed(&mut self, list: Result<Vec<InstalledMod>, String>) {
        self.needs.get_mut().clear();
        match list {
            Ok(list) => {
                self.installed = list;
                self.error_text = None;
                // Rows keep their places; a mod new to the list joins at its end.
                self.row_order.retain(|id| self.installed.iter().any(|m| m.record.id == *id));
                for m in &self.installed {
                    if !self.row_order.contains(&m.record.id) {
                        self.row_order.push(m.record.id.clone());
                    }
                }
                let order = &self.row_order;
                self.installed.sort_by_key(|m| order.iter().position(|id| *id == m.record.id));
            }
            Err(e) => {
                self.installed.clear();
                self.error_text = Some(e);
            }
        }
        let loaded_state = self.ctx.load_state().unwrap_or_default();
        let active_profile = loaded_state.for_profile(self.ctx.profile.as_deref());
        self.classic_only = active_profile.classic_only;
        self.option_values = active_profile.options.clone();
        self.conflicts = self.ctx.conflicts_among(self.game, &self.installed);
        let shown = self.shown_rows().len();
        self.row = self.row.min(shown.saturating_sub(1));
        self.clamp_installed_detail();
    }

    pub(super) fn selected_option_rows(&self) -> (Vec<OptionRowState>, bool) {
        if self.tab != Tab::Installed || self.card_detail {
            return (Vec::new(), false);
        }
        let rows = self.shown_rows();
        let Some(item) = rows.get(self.row) else {
            return (Vec::new(), false);
        };
        // The options of the files that play (an earlier install's while an update waits).
        let record = &item.record.clone().as_prepared();
        if record.options.is_empty() {
            return (Vec::new(), false);
        }
        let saved = self.option_values.get(&record.id);
        let resolved = record.resolve_options(saved, true);
        let mut out = Vec::with_capacity(record.options.len());
        let mut last_section = String::new();
        let mut any_changed = false;
        for group in &record.options {
            let section_upper = group.section.trim().to_ascii_uppercase();
            let section = if !section_upper.is_empty() && section_upper != last_section {
                last_section = section_upper.clone();
                section_upper
            } else {
                String::new()
            };
            let wanted = resolved.get(&group.id).map(String::as_str);
            let Some(choice) = group.resolve_choice(wanted) else {
                continue;
            };
            let active = ModRecord::option_group_active(group, &resolved);
            let disabled = self.classic_only || !active;
            let changed = choice.id != group.default;
            if changed {
                any_changed = true;
            }
            let note = if self.classic_only {
                caption("Turn Classic only off to change mod options.").to_string()
            } else if !active {
                group
                    .requires_option
                    .as_ref()
                    .and_then(|(req_id, req_val)| {
                        let (option, value) = needed_option(record, req_id, req_val)?;
                        Some(say!("Set {option} to {value} to change {name}.", option, value, name = option_label(group)))
                    })
                    .unwrap_or_else(|| caption("This option depends on another setting above.").to_string())
            } else {
                let english = if choice.description.is_empty() { &group.description } else { &choice.description };
                let text = match flag_description(group).filter(|_| choice.description.is_empty()) {
                    Some(sentence) => message::message(sentence, &[("name", &group.label)]),
                    None => option_text(group, english),
                };
                let server = group.scope == ModOptionScope::ServerChoice && !english.to_ascii_lowercase().contains("online");
                if server {
                    message::sentences([&text, caption("Server decides online.")])
                } else {
                    text
                }
            };
            out.push(OptionRowState {
                section: if group.generated && built_in_text(&group.id, group.section.trim()) { caption(&section).to_string() } else { section },
                label: option_label(group),
                value: option_text(group, &choice.label),
                note,
                changed,
                disabled,
                server_choice: group.scope == ModOptionScope::ServerChoice,
            });
        }
        (out, any_changed && !self.classic_only)
    }

    pub(super) fn installed_detail_slots(&self) -> (usize, bool, bool) {
        if self.tab != Tab::Installed || self.card_detail {
            return (0, false, false);
        }
        let rows = self.shown_rows();
        let Some(item) = rows.get(self.row) else {
            return (0, false, false);
        };
        let opts_len = item.record.clone().as_prepared().options.len();
        let has_reset = !self.classic_only
            && self
                .option_values
                .get(&item.record.id)
                .is_some_and(|m| !m.is_empty());
        let has_page = item
            .record
            .page_url
            .as_deref()
            .and_then(https_url)
            .is_some();
        (opts_len, has_reset, has_page)
    }

    fn installed_detail_total(&self) -> usize {
        let (opts, reset, page) = self.installed_detail_slots();
        opts + usize::from(reset) + usize::from(page)
    }

    fn clamp_installed_detail(&mut self) {
        if self.zone == Zone::Detail && !self.card_detail {
            let total = self.installed_detail_total();
            if total == 0 {
                self.zone = Zone::List;
                self.detail_cursor = 0;
            } else {
                self.detail_cursor = self.detail_cursor.min(total - 1);
            }
        }
    }

    pub(super) fn step_mod_option(&mut self, index: usize, delta: i32) {
        if self.classic_only {
            self.status = Some((caption("Turn Classic only off to change mod options.").to_string(), true));
            return;
        }
        let (mod_id, group_id, group_label, scope, next_id, next_label, is_default, inactive_msg) = {
            let rows = self.shown_rows();
            let Some(item) = rows.get(self.row) else { return };
            let record = &item.record.clone().as_prepared();
            let Some(group) = record.options.get(index) else { return };
            if group.choices.len() < 2 {
                return;
            }
            let saved = self.option_values.get(&record.id);
            let resolved = record.resolve_options(saved, true);
            if !ModRecord::option_group_active(group, &resolved) {
                let msg = group
                    .requires_option
                    .as_ref()
                    .and_then(|(req_id, req_val)| {
                        let (option, value) = needed_option(record, req_id, req_val)?;
                        Some(say!("Set {option} to {value} first.", option, value))
                    })
                    .unwrap_or_else(|| say!("{name} is currently disabled.", name = option_label(group)));
                (
                    record.id.clone(),
                    group.id.clone(),
                    option_label(group),
                    group.scope,
                    String::new(),
                    String::new(),
                    false,
                    Some(msg),
                )
            } else {
                let current_id = resolved
                    .get(&group.id)
                    .map(String::as_str)
                    .unwrap_or(group.default.as_str());
                let cur = group
                    .choices
                    .iter()
                    .position(|c| c.id == current_id)
                    .unwrap_or(0);
                let len = group.choices.len();
                let next_idx = if delta < 0 {
                    (cur + len - ((-delta) as usize % len)) % len
                } else {
                    (cur + (delta as usize % len)) % len
                };
                let next = &group.choices[next_idx];
                (
                    record.id.clone(),
                    group.id.clone(),
                    option_label(group),
                    group.scope,
                    next.id.clone(),
                    option_text(group, &next.label),
                    next.id == group.default,
                    None,
                )
            }
        };
        if let Some(msg) = inactive_msg {
            self.status = Some((msg, true));
            return;
        }
        match self.ctx.set_mod_option(&mod_id, &group_id, &next_id) {
            Ok(()) => {
                self.changed = true;
                if is_default {
                    if let Some(map) = self.option_values.get_mut(&mod_id) {
                        map.remove(&group_id);
                        if map.is_empty() {
                            self.option_values.remove(&mod_id);
                        }
                    }
                } else {
                    self.option_values
                        .entry(mod_id)
                        .or_default()
                        .insert(group_id, next_id);
                }
                let msg = if scope == ModOptionScope::ServerChoice {
                    say!("{option}: {value} (server decides online).", option = group_label, value = next_label)
                } else {
                    format!("{group_label}: {next_label}.")
                };
                self.status = Some((msg, false));
                self.clamp_installed_detail();
            }
            Err(e) => self.status = Some((told(&e), true)),
        }
    }

    pub(super) fn reset_selected_options(&mut self) {
        if self.classic_only {
            self.status = Some((caption("Turn Classic only off to change mod options.").to_string(), true));
            return;
        }
        let Some((mod_id, mod_name)) = self
            .shown_rows()
            .get(self.row)
            .map(|m| (m.record.id.clone(), m.record.name.clone()))
        else {
            return;
        };
        match self.ctx.reset_mod_options(&mod_id) {
            Ok(()) => {
                self.changed = true;
                self.option_values.remove(&mod_id);
                self.status = Some((say!("{name} options reset to defaults.", name = mod_name), false));
                self.clamp_installed_detail();
            }
            Err(e) => self.status = Some((told(&e), true)),
        }
    }

    /// The installed mods of the game shown, in the order the rows show while the screen is open
    /// (`row_order`: the core's order, enabled by load order first, when it opened or a mod moved).
    pub(super) fn shown_rows(&self) -> Vec<&InstalledMod> {
        self.installed.iter().filter(|m| m.record.game == self.game).collect()
    }

    /// The featured mods of the game shown: all catalogue entries for this game, what the
    /// game can play today first (one click before a page download, tested before untried),
    /// then what is coming.
    pub(super) fn shown_cards(&self) -> Vec<&CatalogueEntry> {
        let mut cards: Vec<(usize, &CatalogueEntry)> =
            self.catalogue.iter().enumerate().filter(|(_, m)| m.game == self.game).collect();
        let rank = |m: &CatalogueEntry| {
            let support = match m.support.as_deref() {
                Some("now") => 0,
                Some("later") => 2,
                _ => 1,
            };
            let tested = match m.test_status {
                CatalogueTestStatus::Works => 0,
                CatalogueTestStatus::WorksWithGaps => 1,
                CatalogueTestStatus::NotYet => 2,
            };
            (support, u8::from(!m.is_one_click()), tested)
        };
        cards.sort_by_key(|(i, m)| (rank(m), *i));
        cards.into_iter().map(|(_, m)| m).collect()
    }

    /// The catalogue entries `entry` needs that are not installed yet.
    pub(super) fn missing_requirements(&self, entry: &CatalogueEntry) -> Vec<CatalogueEntry> {
        entry
            .requires
            .iter()
            .filter(|id| !self.installed.iter().any(|m| m.record.game == entry.game && m.record.meets(id)))
            .filter_map(|id| self.catalogue.iter().find(|m| m.id == **id).cloned())
            .collect()
    }

    /// The names of what `entry` needs, for its card and detail.
    pub(super) fn requirement_names(&self, entry: &CatalogueEntry) -> Vec<String> {
        entry
            .requires
            .iter()
            .map(|id| self.catalogue.iter().find(|m| m.id == *id).map_or_else(|| id.clone(), entry_display_name))
            .collect()
    }

    pub(super) fn waiting_for(&self, id: &str) -> bool {
        self.waiting.as_ref().is_some_and(|w| w.entry.id == id)
    }

    /// Opens a featured mod's page and waits for its file in the Downloads folder.
    fn wait_for_download(&mut self, entry: CatalogueEntry) {
        if let Some(page) = entry.page_url.as_deref().and_then(https_url) {
            self.open_pages.push(page);
        }
        let watch = super::folder_dialog::downloads_dir().filter(|d| d.is_dir()).map(DownloadWatch::new);
        self.card_detail = false;
        if self.zone == Zone::Detail {
            self.zone = Zone::List;
        }
        self.waiting = Some(Waiting { entry, watch, last: std::time::Instant::now() });
    }

    pub(super) fn stop_waiting(&mut self) {
        if let Some(w) = self.waiting.take() {
            self.then = None;
            self.status = Some((say!("Stopped waiting for {name}.", name = entry_display_name(&w.entry)), false));
        }
    }

    /// What the waiting banner says.
    pub(super) fn waiting_text(&self) -> Option<(String, String)> {
        let w = self.waiting.as_ref()?;
        let pick = match (matches!(self.sheet, Some(Sheet::JoinWait)), w.watch.is_some()) {
            (true, true) => "Watching Downloads. You can also drop the ZIP here.",
            (true, false) => "Drop the ZIP onto this window.",
            (false, true) => "Watching Downloads. If missed, select the ZIP in ADD A MOD.",
            (false, false) => "Drop the ZIP here or select it in ADD A MOD.",
        };
        if let Some(text) = zip_guide(&w.entry, pick) {
            return Some((caption("WAITING FOR THE MAIN ZIP").to_string(), text));
        }
        let name = entry_display_name(&w.entry);
        let title = say!("WAITING FOR {name}", name = name.to_uppercase());
        let text = match &w.watch {
            Some(_) => caption("Its page is open in your browser: download it there. It is picked up from your Downloads folder the moment it lands, or drop the file onto this window.").to_string(),
            None => caption("Its page is open in your browser: download it there, then drop the file onto this window or choose it on ADD A MOD.").to_string(),
        };
        Some((title, text))
    }

    /// Goes on with a featured mod whose requirements are met.
    fn go(&mut self, entry: CatalogueEntry) {
        if let Some(reason) = entry_coming(&entry) {
            if let Some(page) = entry.page_url.as_deref().and_then(https_url) {
                self.open_pages.push(page);
            }
            self.status = Some((say!("{name} is coming: the game cannot load it yet (needs {reason}). Its page is open in your browser.", name = entry_display_name(&entry), reason), false));
        } else if entry.is_one_click() {
            self.install_featured(entry);
        } else {
            self.wait_for_download(entry);
        }
    }

    pub(super) fn is_installed(&self, id: &str) -> bool {
        self.installed.iter().any(|m| m.record.id == id)
    }

    pub(super) fn installing_id(&self) -> Option<&str> {
        self.job.as_ref().and_then(|j| j.catalogue_id.as_deref())
    }

    pub(super) fn conflicts_of(&self, id: &str) -> Vec<&ModConflict> {
        self.conflicts.iter().filter(|c| c.mod_ids.iter().any(|m| m == id)).collect()
    }

    pub(super) fn mod_name(&self, id: &str) -> String {
        self.installed.iter().find(|m| m.record.id == id).map_or_else(|| id.to_string(), |m| m.record.name.clone())
    }

    /// Asks for the featured list once per opening of the manager (cached copy offline).
    pub(super) fn ensure_catalogue(&mut self) {
        // Tests never reach the network.
        if self.catalogue_asked || cfg!(test) {
            return;
        }
        self.catalogue_asked = true;
        self.catalogue_loading = true;
        let cached = self.ctx.load_cached_catalogue();
        if !cached.mods.is_empty() {
            self.catalogue = cached.mods;
        }
        let (tx, rx) = mpsc::channel();
        let (pic_tx, pic_rx) = mpsc::channel::<String>();
        let ctx = self.ctx.clone();
        let feed_cancel = self.feed_cancel.clone();
        let _ = std::thread::Builder::new().name("bfe-mods-feed".into()).spawn(move || {
            let source = std::env::var("BFE_MODS_CATALOGUE").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let offline_note = || {
                if catalogue::catalogue_cache_path(&ctx.mods_dir).is_file() {
                    "Offline: showing the featured list saved the last time it could be reached."
                } else {
                    "Offline: showing the built-in featured list."
                }
            };
            let fetched = match source.as_deref() {
                Some(path) if !path.starts_with("https://") => match ctx.read_catalogue_file(Path::new(path)) {
                    Ok(catalogue) => CatalogueFetchResult { catalogue, from_remote: true, warning: None },
                    Err(_) => {
                        let catalogue = ctx.load_cached_catalogue();
                        let warning = if catalogue.mods.is_empty() {
                            "The featured list could not be read. Add a mod you already have from ADD A MOD."
                        } else {
                            offline_note()
                        };
                        CatalogueFetchResult { catalogue, from_remote: false, warning: Some(warning.to_string()) }
                    }
                },
                other => match ctx.fetch_catalogue(other) {
                    Ok(mut res) => {
                        if !res.from_remote && res.catalogue.mods.is_empty() {
                            res.warning = Some(
                                "The featured list could not be reached. Check your connection, or add a mod you already have from ADD A MOD.".to_string(),
                            );
                        } else if !res.from_remote {
                            res.warning = Some(offline_note().to_string());
                        }
                        res
                    }
                    Err(e) => CatalogueFetchResult {
                        catalogue: ctx.load_cached_catalogue(),
                        from_remote: false,
                        warning: Some(e),
                    },
                },
            };
            let known = fetched.catalogue.clone();
            if tx.send(FeedEvent::Catalogue(fetched)).is_err() {
                return;
            }
            // Newer releases of installed mods already downloaded (a few small reads per file).
            if let Some(dir) = super::folder_dialog::downloads_dir().filter(|d| d.is_dir()) {
                if tx.send(FeedEvent::Updates(find_updates(&ctx, &dir, &known))).is_err() {
                    return;
                }
            }
            while let Ok(url) = pic_rx.recv() {
                if feed_cancel.is_cancelled() {
                    break;
                }
                let result = ctx.fetch_picture(&url, &feed_cancel);
                if tx.send(FeedEvent::Picture(url, result)).is_err() {
                    break;
                }
            }
        });
        self.feed_rx = Some(rx);
        self.feed_tx = Some(pic_tx);
        // Pictures missed before the feed ran are asked for now.
        self.pictures.retain(|_, known| known.is_some());
    }

    /// A catalogue picture: asked for once, `None` while it comes or when there is none.
    pub(super) fn picture_for(&mut self, url: &str) -> Option<PathBuf> {
        if let Some(known) = self.pictures.get(url) {
            return known.clone();
        }
        // One fetched on an earlier visit shows at once, before the featured list is asked for;
        // one not fetched yet is asked for once the list's feed runs (a miss before is forgotten then).
        let saved = self.ctx.saved_picture(url);
        self.pictures.insert(url.to_string(), saved.clone());
        if saved.is_none() {
            if let Some(tx) = &self.feed_tx {
                let _ = tx.send(url.to_string());
            }
        }
        saved
    }

    /// The featured card's picture of the mod `id` of `game`, for an installed mod that brings
    /// none of its own. Until FEATURED asks for the current list, the one saved on an earlier
    /// visit (or the built-in one) names it.
    pub(super) fn featured_picture(&mut self, id: &str, game: GameFamily) -> Option<PathBuf> {
        if self.catalogue.is_empty() && !self.catalogue_asked {
            self.catalogue = self.ctx.load_cached_catalogue().mods;
        }
        let url = self.catalogue.iter().find(|e| e.id == id && e.game == game)?.picture_url.clone()?;
        self.picture_for(&url)
    }

    fn settle_zone(&mut self) {
        self.zone = match self.tab {
            Tab::Installed => Zone::List,
            Tab::Featured => Zone::List,
            Tab::Add => Zone::Add,
        };
        self.tab_cursor = self.tab.index() as usize;
        self.action = 0;
        self.card_detail = false;
        if self.tab == Tab::Installed && self.shown_rows().is_empty() {
            self.zone = Zone::Classic;
        }
    }

    /// The pointer is on a control: the keys' highlight moves there, so the pointer, the keys and
    /// a pad share one highlight. `zone` is `Zone::index`, `item` the control in it (-1 the zone
    /// alone). Over a card's detail only its own controls count. A sheet is a question: nothing
    /// the pointer passes over moves its highlight off the safe answer (only a click acts there).
    pub(super) fn point(&mut self, zone: i32, item: i32) {
        let item = usize::try_from(item).ok();
        if self.sheet.is_some() || (self.card_detail && zone != 5) {
            return;
        }
        match (zone, item) {
            (0, Some(i)) if i < 3 + GAMES.len() => {
                self.zone = Zone::Tabs;
                self.tab_cursor = i;
            }
            (1, _) if self.tab == Tab::Installed => self.zone = Zone::Classic,
            (2, _) if self.tab != Tab::Add => self.zone = Zone::List,
            (3, Some(i)) if self.tab == Tab::Add && i < 4 => {
                self.zone = Zone::Add;
                self.add_cursor = i;
            }
            (4, Some(i)) if i < 3 => {
                self.zone = Zone::Footer;
                self.footer = i;
            }
            (5, Some(i)) if self.card_detail && i < 3 => {
                self.zone = Zone::Detail;
                self.detail_cursor = i;
            }
            (5, Some(i))
                if !self.card_detail
                    && self.tab == Tab::Installed
                    && i < self.installed_detail_total() =>
            {
                self.zone = Zone::Detail;
                self.detail_cursor = i;
            }
            _ => {}
        }
    }

    /// The pointer is on installed row `row` (and on its control `control`: 0 switch, 1 earlier,
    /// 2 later, 3 remove; -1 the row itself): it becomes the row Enter and Space act on, as a
    /// featured card the pointer is on is, so the lit row and the acted row are one.
    pub(super) fn point_row(&mut self, row: i32, control: i32) {
        if self.sheet.is_some() || self.card_detail || self.tab != Tab::Installed {
            return;
        }
        let Some(row) = usize::try_from(row).ok().filter(|r| *r < self.shown_rows().len()) else { return };
        self.zone = Zone::List;
        self.row = row;
        if let Some(control) = usize::try_from(control).ok().filter(|c| *c < 4) {
            self.action = control;
        }
    }

    pub(super) fn set_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.status = None;
            self.settle_zone();
        }
        if tab == Tab::Featured {
            self.ensure_catalogue();
        }
    }

    pub(super) fn set_game(&mut self, game: GameFamily) {
        if self.game != game {
            self.game = game;
            self.row = 0;
            self.card = 0;
            self.card_detail = false;
            self.conflicts = self.ctx.conflicts_among(game, &self.installed);
        }
    }

    /// Work that finished, dialog answers, the featured list and pictures. Returns whether anything changed.
    pub(super) fn poll(&mut self) -> bool {
        if let Some(opening) = &mut self.opening {
            let CheckedMods { installed, cleaning, checked } = match opening.list.try_recv() {
                Ok(list) => list,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    CheckedMods { installed: Err("Checking installed mods stopped.".into()), cleaning: false, checked: true }
                }
            };
            if !checked {
                opening.listed = true;
                self.apply_installed(installed);
                if self.error_text.is_none() {
                    self.select_initial_tab();
                }
                return true;
            }
            let (removing, listed) = (opening.removing, opening.listed);
            let dropped = self.opening.take().and_then(|mut o| o.dropped.take());
            // The player may have turned mods on or off since the check began.
            self.apply_installed(installed.and_then(|checked| self.ctx.list_as_known(&checked)));
            if self.error_text.is_some() {
                return true;
            }
            self.cleaning = cleaning;
            if cleaning || removing {
                self.status = None;
            }
            if removing {
                if self.shown_rows().is_empty() {
                    self.zone = Zone::Classic;
                }
            } else {
                if !listed {
                    self.select_initial_tab();
                }
                self.prepare_what_needs_it();
            }
            if let Some(path) = dropped {
                self.inspect_path(path);
            }
            return true;
        }
        let mut changed = false;
        let cleaned = self.cleanup.as_ref().map(Receiver::try_recv);
        if let Some(result) = cleaned.filter(|result| *result != Err(TryRecvError::Empty)) {
            self.cleanup = None;
            let cleaning = std::mem::take(&mut self.cleaning);
            changed = true;
            match result {
                Err(_) => self.status = Some((caption("Cleanup stopped. Reopen Mods to retry.").to_string(), true)),
                Ok(Err(error)) => self.status = Some((told(&error), true)),
                Ok(Ok(())) if cleaning && self.status.is_none() => {
                    self.status = Some((caption("Cleanup complete. Your games were not touched.").to_string(), false));
                }
                Ok(Ok(())) => {}
            }
        }
        if matches!(self.sheet, Some(Sheet::Progress(ref p)) if p.outcome.is_none()) {
            self.tick = self.tick.wrapping_add(1);
            changed = true;
        }
        if let Some(w) = &mut self.waiting {
            self.tick = self.tick.wrapping_add(1);
            changed = true;
            let free = self.sheet.is_none() || matches!(self.sheet, Some(Sheet::JoinWait));
            if w.last.elapsed().as_millis() >= 1000 && free && self.job.is_none() && self.dialog.is_none() {
                w.last = std::time::Instant::now();
                let entry = w.entry.clone();
                let found = w.watch.as_mut().and_then(|watch| watch.scan(&self.ctx, &entry));
                if let Some(path) = found {
                    self.waiting = None;
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.inspect_with(path, None, Some(entry), Some((name, true)));
                }
            }
        }
        if let Some(rx) = &self.dialog {
            match rx.try_recv() {
                Ok(answer) => {
                    self.dialog = None;
                    match answer {
                        Ok(Some(path)) => self.inspect_path(path),
                        Ok(None) => {}
                        Err(e) => self.add_note = Some((say!("The file chooser could not open ({error}). Drop the file onto this window instead.", error = told(&e)), true)),
                    }
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => self.dialog = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let mut feed = Vec::new();
        if let Some(rx) = &self.feed_rx {
            while let Ok(event) = rx.try_recv() {
                feed.push(event);
            }
        }
        for event in feed {
            changed = true;
            match event {
                FeedEvent::Catalogue(result) => {
                    self.catalogue_loading = false;
                    if result.from_remote || self.catalogue.is_empty() {
                        self.catalogue = result.catalogue.mods;
                    }
                    self.catalogue_note = result.warning.map(|w| (w, true));
                    let count = self.shown_cards().len();
                    self.card = self.card.min(count.saturating_sub(1));
                }
                FeedEvent::Picture(url, result) => {
                    self.pictures.insert(url, result.ok());
                }
                FeedEvent::Updates(updates) => self.updates = updates,
            }
        }
        let mut events = Vec::new();
        if let Some(job) = &self.job {
            loop {
                match job.rx.try_recv() {
                    Ok(event) => {
                        let terminal = !matches!(event, JobEvent::Progress(_));
                        events.push(event);
                        // Handling completion may start a new job for the dependent mod.
                        if terminal { break; }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        events.push(JobEvent::Inspected(Err("The mod worker stopped unexpectedly. Please try again.".into())));
                        break;
                    }
                }
            }
        }
        for event in events {
            changed = true;
            self.job_event(event);
        }
        if !self.repairs.is_empty() && self.job.is_none() && self.sheet.is_none() && self.dialog.is_none() && self.waiting.is_none() {
            self.start_next_repair();
            changed = true;
        }
        changed
    }

    fn job_event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Progress(p) => {
                if let Some(Sheet::Progress(progress)) = &mut self.sheet {
                    progress.apply(&p);
                }
            }
            JobEvent::Inspected(Ok(looked)) => {
                self.job = None;
                self.status = None;
                self.show_confirm(*looked);
            }
            JobEvent::Inspected(Err(reason)) => {
                self.job = None;
                self.join = None;
                self.then = None;
                self.status = None;
                if reason == CANCELLED_MSG {
                    self.sheet = None;
                    self.status = Some((caption("Cancelled. Nothing was downloaded or installed.").to_string(), false));
                } else {
                    self.show_refusal(&reason);
                }
            }
            JobEvent::Installed(result) => {
                let (catalogue_id, prepares) = self.job.take().map_or((None, None), |job| (job.catalogue_id, job.prepares));
                match result {
                    Ok(installed) => {
                        self.changed = true;
                        let id = installed.record.id.clone();
                        self.updates.remove(&id);
                        // Only a new mod starts enabled. An update or a later part keeps
                        // the player's choice and position in the load order.
                        if !installed.enabled && !self.is_installed(&id) {
                            let _ = self.ctx.set_enabled(&id, true);
                        }
                        self.game = installed.record.game;
                        self.reload();
                        let name = installed.record.name.clone();
                        let current = self.installed.iter().find(|m| m.record.id == id).unwrap_or(&installed);
                        let needs_prep = current.needs_prepare();
                        let enabled = current.enabled;
                        if let Some(gate) = self.join.take().filter(|_| !needs_prep) {
                            // Everything the server needs is in and prepared: on to the join.
                            for m in &gate.plan.missing {
                                let _ = self.ctx.set_enabled(&m.server_mod.id, true);
                            }
                            self.sheet = None;
                            self.join_ready = Some(gate.launch);
                            return;
                        }
                        if let Some(next) = self.then.take() {
                            // What it needed is in: go on with the mod the player chose.
                            self.sheet = None;
                            self.status = Some((say!("{name} is installed. Now {step}.", name, step = entry_display_name(&next)), false));
                            self.go(next);
                            return;
                        }
                        if let Some(Sheet::Progress(p)) = &mut self.sheet {
                            p.current = p.steps.len() - 1;
                            p.fraction = 1.0;
                            p.indeterminate = false;
                            p.eta = None;
                            p.title = caption("INSTALLED").to_string();
                            let incomplete = current.release_conflict().is_some() || !current.missing_parts.is_empty();
                            let package = self.catalogue.iter().find(|entry| incomplete && entry.id == id)
                                .and_then(|entry| package_fact(entry, &current.record.parts));
                            p.detail = if let Some(problem) = package.filter(|f| f.warn) {
                                problem.value
                            } else if current.release_conflict().is_some() {
                                say!("{name} has parts from different releases. Use ADD A MOD to add the matching main package.", name)
                            } else if needs_prep {
                                say!("{name} is installed. It still needs preparing before it can be played: choose PREPARE on the Installed tab.", name)
                            } else if !enabled {
                                say!("{name} is installed and off. Turn it on in the Installed tab when you want to play it.", name)
                            } else if self.classic_only {
                                say!("{name} is installed and on. Classic only is set, so it waits until you turn Classic only off.", name)
                            } else {
                                say!("{name} is installed and on.", name)
                            };
                            let lost = current.record.problems.iter().filter(|p| p.starts_with(bfe_desktop::mods::MAP_LEFT_OUT)).count();
                            if lost > 0 {
                                let note = counted!("{n} maps were left out. See NOTES.", "{n} map was left out. See NOTES.", lost);
                                p.detail = bfe_render::hud_model2::message::sentences([&p.detail, &note]);
                            }
                            p.outcome = Some(Ok(name));
                            p.installed_id = Some(id.clone());
                        }
                        // The next mod that needs it follows by itself.
                        if prepares.is_some() && !needs_prep && !self.repairs.is_empty() {
                            self.sheet = None;
                        }
                    }
                    Err(reason) => {
                        self.then = None;
                        // A failed multi-part install can still have installed an earlier part.
                        let previous = std::mem::take(&mut self.installed);
                        self.reload();
                        self.changed |= self.installed != previous;
                        if reason == CANCELLED_MSG || reason.starts_with("Cancelled") {
                            self.join = None;
                            let preparing = match self.sheet.take() {
                                Some(Sheet::Progress(p)) => p.installed_id,
                                _ => None,
                            };
                            // A mod that was not here before was stopped while it was prepared: like one
                            // that finishes, it starts on, and PREPARE goes on with it.
                            let new = |m: &&InstalledMod| !previous.iter().any(|old| old.record.id == m.record.id);
                            let arrived = self.installed.iter().find(new).map(|m| (m.record.id.clone(), m.record.game));
                            if let Some((id, game)) = arrived.as_ref().filter(|_| prepares.is_none()) {
                                let _ = self.ctx.set_enabled(id, true);
                                self.game = *game;
                                self.reload();
                                self.set_tab(Tab::Installed);
                                self.row = self.shown_rows().iter().position(|m| m.record.id == *id).unwrap_or(self.row);
                            }
                            let stopped = prepares.or(preparing).or(arrived.map(|(id, _)| id));
                            let kept = stopped.as_ref().and_then(|id| self.installed.iter().find(|m| m.record.id == *id));
                            self.status = Some((match kept {
                                Some(m) if m.enabled && m.record.needs_swbf2_refresh() && self.waits_for(&m.record.id) => say!("Cancelled. {name} still needs preparing. To play your other Battlefront II mods without it, turn it off.", name = m.record.name),
                                Some(m) if m.needs_prepare() => say!("Stopped. {name} is installed and what is prepared so far is kept. Choose PREPARE on the Installed tab to continue.", name = m.record.name),
                                Some(m) => say!("Cancelled. {name} stays as it was. PREPARE AGAIN goes on from here.", name = m.record.name),
                                None => caption("Cancelled. Nothing was installed.").to_string(),
                            }, false));
                        } else {
                            let (headline, problems) = split_failure(&reason);
                            // The whole list goes in the session log, which a bug report sends.
                            eprintln!("mod install stopped: {headline}");
                            for problem in &problems {
                                eprintln!("mod install stopped: {problem}");
                            }
                            let kept = self
                                .installed
                                .iter()
                                .find(|m| {
                                    prepares.as_ref() == Some(&m.record.id) || m.record.problems.iter().any(|p| {
                                        p.strip_prefix("Preparation: ")
                                            .is_some_and(|rest| rest.lines().next().map(str::trim) == Some(headline.as_str()))
                                    })
                                })
                                .cloned();
                            let needs: Vec<String> = match &kept {
                                Some(m) => m
                                    .missing_requires
                                    .iter()
                                    .map(|id| {
                                        self.catalogue
                                            .iter()
                                            .find(|e| e.id == *id)
                                            .map_or_else(|| id.clone(), entry_display_name)
                                    })
                                    .collect(),
                                None => catalogue_id
                                    .as_ref()
                                    .and_then(|id| self.catalogue.iter().find(|e| e.id == *id).cloned())
                                    .map(|entry| {
                                        self.missing_requirements(&entry)
                                            .iter()
                                            .map(entry_display_name)
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                            };
                            if let Some(Sheet::Progress(p)) = &mut self.sheet {
                                p.title = caption("INSTALL STOPPED").to_string();
                                let text = failure_text(&headline, kept.is_some(), p.nothing_to_prepare);
                                // Headline first, then what it needs, then the reasons: the
                                // sheet shows the first few of these and counts the rest.
                                p.problems = Vec::new();
                                if !p.nothing_to_prepare && !headline.is_empty() && !text.contains(told(&headline).trim_end_matches(['.', '。'])) {
                                    p.problems.push(plain_reason(&headline));
                                }
                                if !needs.is_empty() {
                                    p.problems.push(
                                        caption("It needs {names} first.")
                                            .replace("{names}", &needs.join(", ")),
                                    );
                                }
                                p.problems.extend(problems.iter().map(|problem| plain_reason(problem)));
                                p.outcome = Some(Err(text));
                                p.indeterminate = false;
                                p.eta = None;
                            }
                        }
                    }
                }
            }
        }
    }

    fn free_bytes(&self) -> Option<f64> {
        if let Some(v) = std::env::var("BFE_DEV_MODS_FREE_BYTES").ok().and_then(|v| v.parse::<f64>().ok()) {
            return Some(v);
        }
        super::games::free_bytes(&self.ctx.mods_dir)
    }

    fn show_confirm(&mut self, looked: Looked) {
        let Looked { source, mut inspection, meta, catalogue_entry, found } = looked;
        // Mirror the installer's game choice before checking the prepared library.
        let known_game = catalogue_entry.as_ref().map(|e| e.game).or_else(|| meta.as_ref().and_then(|m| m.game));
        if let Some(game) = known_game.filter(|_| inspection.game_unknown) {
            inspection.game = game;
            inspection.game_unknown = false;
            inspection.needs_game_prepared = !self.prepared[usize::from(game == GameFamily::Swbf2)];
            inspection.warnings.retain(|w| w != bfe_desktop::mods::detect::GAME_UNKNOWN_NOTE);
        }
        let choose_game = inspection.game_unknown;
        if inspection.needs_game_prepared && !choose_game {
            self.prepare_first(&source, inspection.game);
            return;
        }
        self.sheet = Some(Sheet::Confirm {
            source,
            inspection: Box::new(inspection),
            meta: meta.map(Box::new),
            catalogue_entry: catalogue_entry.map(Box::new),
            found,
            choose_game,
            button: 0,
        });
    }

    fn prepare_first(&mut self, source: &Source, game: GameFamily) {
        let game = game.title();
        self.discard(source);
        // A join or a dependent install cannot proceed without its game.
        self.join = None;
        self.then = None;
        self.sheet = Some(Sheet::Message {
            eyebrow: caption("PREPARE THE GAME FIRST").to_string(),
            title: say!("This is a {game} mod", game),
            text: say!("{game} is not prepared on this computer yet. Choose ADD A GAME on the main menu to prepare it, then add this mod again.", game),
            error: true,
        });
    }

    /// Whether the sheet asks which game the mod is for.
    fn choosing_game(&self) -> bool {
        matches!(self.sheet, Some(Sheet::Confirm { choose_game: true, .. }))
    }

    /// The facts of the "about to install" sheet.
    pub(super) fn confirm_facts(&self) -> (Vec<Fact>, Vec<String>) {
        let Some(Sheet::Confirm { source, inspection, meta, catalogue_entry, found, choose_game, .. }) = &self.sheet else {
            return (Vec::new(), Vec::new());
        };
        let mut facts = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let package = catalogue_entry.as_ref().and_then(|entry| package_fact(entry, &inspection.parts));
        let guided = package.as_ref().is_some_and(|p| p.warn);
        facts.extend(package);
        if let Some((file, matched)) = found {
            facts.push(fact("FOUND", file.clone()));
            if !matched {
                warnings.push(caption("Its name and size are not the ones the catalogue lists for this mod: check it is the file you meant.").to_string());
            }
        }
        if let Some(installed) = catalogue_entry.as_ref().and_then(|e| self.installed.iter().find(|m| m.record.id == e.id)) {
            let incomplete = inspection.warnings.iter().any(|warning| bfe_desktop::mods::is_failure(warning));
            let line = match (&installed.record.package_version, inspection.release.clone().filter(|_| !incomplete)) {
                (Some(old), Some(new)) if old != &new => say!("Replaces the installed release ({old}) with release {new}.", old, new),
                _ => caption("Replaces the copy installed now.").to_string(),
            };
            facts.push(fact("UPDATE", format!("{line} {}", caption("Your choices for it are kept."))));
        }
        let kinds = kinds_label(&inspection.kinds);
        let game = if *choose_game { "a game its files do not name" } else { inspection.game.title() };
        facts.push(fact("WHAT IT IS", say!("{kind} for {game}", kind = if kinds.is_empty() { caption("A mod").to_string() } else { kinds }, game = caption(game))));
        if !inspection.addon_dirs.is_empty() {
            let names: Vec<String> = inspection.addon_dirs.iter().map(|d| short_target(d.trim_end_matches('/')).to_uppercase()).collect();
            let n = names.len();
            facts.push(fact("ADDS", counted!("{n} add-on folders ({names})", "{n} add-on folder ({names})", n, names = names.join(", "))));
        }
        for part in &inspection.parts {
            facts.push(fact("PART", part_line(part)));
        }
        if !inspection.replaces.is_empty() {
            facts.push(fact("REPLACES", replaces_line(&inspection.replaces)));
        }
        facts.push(fact("SIZE", counted!("{size} in {n} files", "{size} in {n} file", inspection.file_count, size = size_text(inspection.total_bytes))));
        let needs = self.ctx.install_needs(inspection);
        if let Some(needs) = &needs {
            facts.push(fact("NEEDS", told(&needs.text())));
        }
        let authors: &[String] = catalogue_entry
            .as_ref()
            .filter(|e| !e.authors.is_empty())
            .map(|e| e.authors.as_slice())
            .or_else(|| meta.as_ref().filter(|m| !m.authors.is_empty()).map(|m| m.authors.as_slice()))
            .unwrap_or(&[]);
        if !authors.is_empty() {
            facts.push(fact("AUTHORS", authors.join(", ")));
        } else {
            facts.push(fact("AUTHORS", caption("Not named in its files")));
        }
        let from = match source {
            Source::Path(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            Source::Downloaded(_, url) => url.clone(),
        };
        if found.is_none() {
            facts.push(fact("FROM", from));
        }
        if inspection.impact == ModImpact::SimulationAffecting {
            facts.push(fact("ONLINE", caption("Changes what a battle plays: on servers without it, it is turned off for you there.")));
        }
        warnings.extend(package_notes(&inspection.warnings, guided).map(|note| told(note)));
        if !inspection.left_out.is_empty() {
            let shown: Vec<&str> = inspection.left_out.iter().take(4).map(String::as_str).collect();
            let more = inspection.left_out.len().saturating_sub(4);
            warnings.push(say!("Left out, never installed (programs are never run): {names}", names = and_more(&shown, more)));
        }
        if let Some(free) = self.free_bytes() {
            let need = needs.map_or(0.0, |n| n.bytes).max(inspection.total_bytes * 2.0) + 256.0 * 1024.0 * 1024.0;
            if free < need {
                warnings.push(say!("Your disk is nearly full: {free} free, and about {needed} is needed. Free some space first or the install will stop.", free = size_text(free), needed = size_text(need)));
            }
        }
        (facts, warnings)
    }

    fn show_refusal(&mut self, reason: &str) {
        self.sheet = Some(Sheet::Message {
            eyebrow: caption("CAN'T ADD THIS").to_string(),
            title: caption("This can't be installed").to_string(),
            text: told(reason),
            error: true,
        });
    }

    fn discard(&self, source: &Source) {
        if let Source::Downloaded(path, _) = source {
            discard_download(&self.ctx, path);
        }
    }

    /// A file or folder dropped onto the window, picked, or named. While a featured mod's
    /// page download is awaited, the file is taken as that mod (its credits come with it).
    pub(super) fn inspect_path(&mut self, path: PathBuf) {
        if let Some(opening) = &mut self.opening {
            opening.dropped.get_or_insert(path);
            return;
        }
        if self.job.is_some() {
            self.add_note = Some((caption("One mod at a time: wait for the install on screen to finish.").to_string(), true));
            return;
        }
        let awaited = self.waiting.take().map(|w| {
            let matched = entry_matches_file(&path, &w.entry);
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (w.entry, (name, matched))
        });
        match awaited {
            Some((entry, found)) => self.inspect_with(path, None, Some(entry), Some(found)),
            None => self.inspect_with(path, None, None, None),
        }
    }

    fn inspect_with(
        &mut self,
        path: PathBuf,
        meta: Option<ModInstallMetadata>,
        catalogue_entry: Option<CatalogueEntry>,
        found: Option<(String, bool)>,
    ) {
        if found.is_none() {
            self.set_tab(Tab::Add);
        }
        self.add_note = None;
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let _ = std::thread::Builder::new().name("bfe-mods-inspect".into()).spawn(move || {
            let result = inspect_mod(&ctx, Source::Path(path), meta, catalogue_entry, found, &worker_cancel);
            let _ = tx.send(JobEvent::Inspected(result.map(Box::new)));
        });
        self.job = Some(Job { rx, cancel, catalogue_id: None, prepares: None });
        self.status = Some((caption("Looking inside...").to_string(), false));
    }

    /// A pasted link: downloaded through the engine's verified https downloader, then shown
    /// in the "about to install" sheet.
    pub(super) fn submit_link(&mut self, text: &str) {
        let Some(url) = https_url(text) else {
            self.add_note = Some((caption("That is not an https link. Copy the address of the mod's download (it starts with https://) and paste it here.").to_string(), true));
            return;
        };
        if self.job.is_some() {
            return;
        }
        // A direct link starts its own install, separate from any page download.
        self.stop_waiting();
        self.add_note = None;
        let mut progress = Progress::new(caption("DOWNLOADING").to_string(), url.clone(), true);
        progress.mark = "\u{2913}".to_string();
        self.sheet = Some(Sheet::Progress(progress));
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let _ = std::thread::Builder::new().name("bfe-mods-download".into()).spawn(move || {
            let progress_tx = tx.clone();
            let dest = ctx.mods_dir.join(".downloads").join(download_name(&url));
            let result = catalogue::download_file_verified(
                &url,
                &dest,
                None,
                None,
                None,
                MAX_DOWNLOAD_BYTES,
                false,
                &worker_cancel,
                |p| {
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                },
            )
            .inspect_err(|_| {
                let _ = std::fs::remove_dir(ctx.mods_dir.join(".downloads"));
                let _ = std::fs::remove_dir(&ctx.mods_dir);
            })
            .and_then(|(path, _, _)| {
                let source = Source::Downloaded(path.clone(), url.clone());
                let meta = ModInstallMetadata { source_url: Some(url), ..Default::default() };
                inspect_mod(&ctx, source, Some(meta), None, None, &worker_cancel).inspect_err(|_| discard_download(&ctx, &path))
            });
            let _ = tx.send(JobEvent::Inspected(result.map(Box::new)));
        });
        self.job = Some(Job { rx, cancel, catalogue_id: None, prepares: None });
    }

    fn start_install(
        &mut self,
        source: Source,
        inspection: &ModInspection,
        meta: Option<ModInstallMetadata>,
        catalogue_entry: Option<CatalogueEntry>,
    ) {
        let name = catalogue_entry
            .as_ref()
            .map(|e| e.name.clone())
            .or_else(|| meta.as_ref().and_then(|m| m.name.clone()))
            .unwrap_or_else(|| inspection.suggested_name.clone());
        let download = matches!(source, Source::Downloaded(..));
        let mut progress = Progress::new(say!("INSTALLING {name}", name = name.to_uppercase()), name, download);
        // Files are checked before unpacking. A folder goes straight to unpacking.
        progress.current = progress.steps.iter().position(|s| *s == "CHECK").unwrap_or(0);
        self.sheet = Some(Sheet::Progress(progress));
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let catalogue_id = catalogue_entry.as_ref().map(|e| e.id.clone());
        let reader = self.reader.upgrade();
        let _ = std::thread::Builder::new().name("bfe-mods-install".into()).spawn(move || {
            let _reading = reader;
            let progress_tx = tx.clone();
            let result = match catalogue_entry {
                Some(entry) => ctx.install_catalogue_file(&entry, source.path(), &worker_cancel, |p| {
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                }),
                None => ctx.install_from_path(source.path(), meta, &worker_cancel, |p| {
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                }),
            };
            if let Source::Downloaded(path, _) = &source {
                discard_download(&ctx, path);
            }
            let _ = tx.send(JobEvent::Installed(result.map(Box::new)));
        });
        self.job = Some(Job { rx, cancel, catalogue_id, prepares: None });
        self.status = None;
    }

    /// One click on a featured mod: download, check, install, prepare through the engine.
    pub(super) fn install_featured(&mut self, entry: CatalogueEntry) {
        if self.job.is_some() {
            return;
        }
        if !self.prepared[usize::from(entry.game == GameFamily::Swbf2)] {
            self.then = None;
            self.sheet = Some(Sheet::Message {
                eyebrow: caption("PREPARE THE GAME FIRST").to_string(),
                title: say!("{name} is a {game} mod", name = entry.name, game = entry.game.title()),
                text: say!("{game} is not prepared on this computer yet. Choose ADD A GAME on the main menu to prepare it, then install this mod.", game = entry.game.title()),
                error: true,
            });
            return;
        }
        let mut progress = Progress::new(say!("INSTALLING {name}", name = entry.name.to_uppercase()), entry.name.clone(), true);
        progress.mark = initials(&entry.name);
        self.sheet = Some(Sheet::Progress(progress));
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let id = entry.id.clone();
        let reader = self.reader.upgrade();
        let _ = std::thread::Builder::new().name("bfe-mods-install".into()).spawn(move || {
            let _reading = reader;
            let progress_tx = tx.clone();
            let result = ctx.install_from_catalogue(&entry, &worker_cancel, |p| {
                let _ = progress_tx.send(JobEvent::Progress(p.clone()));
            });
            let _ = tx.send(JobEvent::Installed(result.map(Box::new)));
        });
        self.job = Some(Job { rx, cancel, catalogue_id: Some(id), prepares: None });
    }

    /// Prepares or rebuilds an installed mod from the retained source.
    pub(super) fn prepare_selected(&mut self) {
        if self.settling() {
            return;
        }
        if self.job.is_some() {
            return;
        }
        let rows = self.shown_rows();
        let Some(selected) = rows.get(self.row) else { return };
        if let Some(problem) = selected.release_conflict() {
            self.status = Some((told(problem), true));
            return;
        }
        let (id, name) = (selected.record.id.clone(), selected.record.name.clone());
        self.start_prepare(id, name);
    }

    fn start_prepare(&mut self, id: String, name: String) {
        let mut progress = Progress::new(say!("PREPARING {name}", name = name.to_uppercase()), name, false);
        progress.current = 2;
        self.sheet = Some(Sheet::Progress(progress));
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let worker_id = id.clone();
        let reader = self.reader.upgrade();
        let _ = std::thread::Builder::new().name("bfe-mods-prepare".into()).spawn(move || {
            let _reading = reader;
            let progress_tx = tx.clone();
            let result = ctx.prepare_mod(&worker_id, &worker_cancel, |p| {
                let _ = progress_tx.send(JobEvent::Progress(p.clone()));
            });
            let _ = tx.send(JobEvent::Installed(result.map(Box::new)));
        });
        self.job = Some(Job { rx, cancel, catalogue_id: None, prepares: Some(id) });
    }

    /// The server the player chose needs mods: ask before anything is downloaded.
    pub(super) fn open_join(&mut self, gate: JoinGate) {
        self.join = Some(gate);
        self.sheet = Some(Sheet::Join { button: 0 });
    }

    /// Whether every missing mod is verified in the catalogue with a pinned one-click download.
    pub(super) fn join_gettable(&self) -> bool {
        self.join.as_ref().is_some_and(|g| {
            !g.plan.missing.is_empty()
                && g.plan.missing.iter().all(|m| {
                    m.verified_in_catalogue
                        && m.catalogue_entry.as_ref().is_some_and(CatalogueEntry::is_one_click)
                })
        })
    }

    /// The featured entry of the one mod a join lacks when the featured list knows it, offers
    /// no one-click download and names its page: the file the player gets from that page is
    /// recognised in the Downloads folder as that mod.
    pub(super) fn join_page_download(&self) -> Option<CatalogueEntry> {
        let gate = self.join.as_ref()?;
        let [missing] = gate.plan.missing.as_slice() else { return None };
        missing
            .catalogue_entry
            .clone()
            .filter(|entry| !entry.is_one_click() && entry.page_url.as_deref().and_then(https_url).is_some())
    }

    /// Https pages to open in the browser when one or more missing server mods are not
    /// one-click verified in the catalogue (the player gets them from their page if trusted).
    pub(super) fn join_openable_pages(&self) -> Vec<String> {
        let Some(gate) = &self.join else { return Vec::new() };
        let mut pages = Vec::new();
        for m in &gate.plan.missing {
            let can_auto = m.verified_in_catalogue
                && m.catalogue_entry.as_ref().is_some_and(CatalogueEntry::is_one_click);
            if can_auto {
                continue;
            }
            let url = m
                .catalogue_entry
                .as_ref()
                .and_then(|e| e.page_url.as_deref())
                .or(m.server_mod.page_url.as_deref())
                .or(m.server_mod.source_url.as_deref())
                .and_then(https_url);
            if let Some(url) = url {
                if !pages.contains(&url) {
                    pages.push(url);
                }
            }
        }
        pages
    }

    /// GET AND JOIN: installs each missing catalogue-verified mod through the engine, then joins.
    fn get_and_join(&mut self) {
        let Some(gate) = self.join.clone() else { return };
        let total = gate.plan.missing_total_bytes;
        let count = gate.plan.missing.len();
        let mut progress = Progress::new(
            counted!("GETTING {n} MODS", "GETTING {n} MOD", count),
            gate.server.clone(),
            true,
        );
        progress.detail = if total > 0.0 { say!("{size} in all", size = size_text(total)) } else { String::new() };
        self.sheet = Some(Sheet::Progress(progress));
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let reader = self.reader.upgrade();
        let _ = std::thread::Builder::new().name("bfe-mods-join".into()).spawn(move || {
            let _reading = reader;
            let progress_tx = tx.clone();
            let mut last = Err("Nothing to get.".to_string());
            for m in &gate.plan.missing {
                let Some(entry) = m.catalogue_entry.as_ref().filter(|e| m.verified_in_catalogue && e.is_one_click()) else {
                    last = Err(format!("{} is not verified in the featured list.", m.server_mod.name));
                    break;
                };
                last = ctx.install_from_catalogue(entry, &worker_cancel, |p| {
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                });
                if let Ok(installed) = &last {
                    if installed.needs_prepare() {
                        let problem = installed.release_conflict().map(str::to_owned).or_else(|| installed
                            .record
                            .problems
                            .iter()
                            .rev()
                            .find(|p| p.starts_with("Preparation: "))
                            .cloned())
                            .unwrap_or_else(|| format!("{} could not be prepared for this game.", installed.record.name));
                        last = Err(problem);
                    }
                }
                if last.is_err() {
                    break;
                }
            }
            let _ = tx.send(JobEvent::Installed(last.map(Box::new)));
        });
        self.job = Some(Job { rx, cancel, catalogue_id: None, prepares: None });
    }

    /// Whether the selected installed mod needs preparing before it can be played.
    pub(super) fn selected_needs_prepare(&self) -> bool {
        self.tab == Tab::Installed
            && self.shown_rows().get(self.row).is_some_and(|m| m.needs_prepare())
    }

    pub(super) fn toggle_row(&mut self, index: usize) {
        if self.classic_only {
            self.status = Some((caption("Classic only is on: turn it off to choose mods.").to_string(), true));
            return;
        }
        let Some((id, on, name)) = self.shown_rows().get(index).map(|m| (m.record.id.clone(), m.enabled, m.record.name.clone())) else { return };
        self.row = index;
        // Turning off a mod others need says so; turning one on may turn on what it needs.
        let needed_by = if on { self.needed_by_names(&id) } else { Vec::new() };
        let was_on: Vec<String> = self.installed.iter().filter(|m| m.enabled).map(|m| m.record.id.clone()).collect();
        let result = self.ctx.set_enabled(&id, !on);
        self.changed |= result.is_ok();
        match result {
            Ok(()) if !needed_by.is_empty() => {
                self.status = Some((match needed_by.as_slice() {
                    [other] => say!("{name} is off. {other} needs it: turn it on again to play that mod as made.", name, other),
                    names => say!("{name} is off. {names} need it: turn it on again to play them as made.", name, names = names.join(", ")),
                }, true));
            }
            Ok(()) => self.status = Some((if on { say!("{name} is off.", name) } else { say!("{name} is on.", name) }, false)),
            Err(e) => self.status = Some((told(&e), true)),
        }
        self.relist();
        if !on {
            let also: Vec<String> = self
                .installed
                .iter()
                .filter(|m| m.enabled && m.record.id != id && !was_on.contains(&m.record.id))
                .map(|m| m.record.name.clone())
                .collect();
            if !also.is_empty() {
                self.status = Some((say!("{name} is on, with {names}, which it needs.", name, names = also.join(", ")), false));
            }
        }
        if let Some(pos) = self.shown_rows().iter().position(|m| m.record.id == id) {
            self.row = pos;
        }
        // Without it, the mods left on may still wait for another outdated one.
        if on {
            self.prepare_what_needs_it();
        }
    }

    /// Moves an enabled mod one place earlier (`-1`) or later (`1`) in the load order.
    pub(super) fn move_row(&mut self, index: usize, delta: i32) {
        if self.classic_only {
            return;
        }
        let Some(id) = self.shown_rows().get(index).filter(|m| m.enabled).map(|m| m.record.id.clone()) else { return };
        let mut order: Vec<(u32, String)> = self
            .installed
            .iter()
            .filter_map(|m| m.order.map(|o| (o, m.record.id.clone())))
            .collect();
        order.sort();
        let mut ids: Vec<String> = order.into_iter().map(|(_, id)| id).collect();
        let Some(pos) = ids.iter().position(|i| *i == id) else { return };
        // The neighbour of the same game: mods of the other game do not compete with it.
        let game = self.game;
        let same_game = |i: &String| self.installed.iter().any(|m| m.record.id == *i && m.record.game == game);
        let target = if delta < 0 {
            ids[..pos].iter().rposition(same_game)
        } else {
            ids[pos + 1..].iter().position(same_game).map(|p| p + pos + 1)
        };
        let Some(target) = target else { return };
        ids.swap(pos, target);
        if let Err(e) = self.ctx.set_order(&ids) {
            self.status = Some((told(&e), true));
        } else {
            self.changed = true;
            self.status = Some((caption("Load order saved: a later mod wins where two replace the same file.").to_string(), false));
        }
        // Moving a mod is asking for the load order: the rows take the core's order again.
        self.row_order.clear();
        self.relist();
        if let Some(p) = self.shown_rows().iter().position(|m| m.record.id == id) {
            self.row = p;
        }
    }

    pub(super) fn ask_remove(&mut self, index: usize) {
        // A running preparation owns its progress sheet through cancellation
        // until the worker has stopped the tools and returned its result.
        if self.job.is_some() || self.settling() {
            return;
        }
        let Some((id, name)) = self.shown_rows().get(index).map(|m| (m.record.id.clone(), m.record.name.clone())) else { return };
        self.row = index;
        let needed_by = self.needed_by_names(&id);
        self.sheet = Some(Sheet::Remove { id, name, needed_by, button: 1 });
    }

    /// The names of the enabled mods that need the mod `id` (none it would leave without what they need).
    fn needed_by_names(&self, id: &str) -> Vec<String> {
        self.ctx.needed_by(id).unwrap_or_default().iter().map(|other| self.mod_name(other)).collect()
    }

    pub(super) fn toggle_classic(&mut self) {
        // With nothing installed the games already play as released: the switch writes nothing.
        if self.installed.is_empty() && !self.classic_only {
            self.status = Some((caption("No mods are installed: both games already play exactly as released.").to_string(), false));
            return;
        }
        let on = !self.classic_only;
        match self.ctx.set_classic_only(on) {
            Ok(()) => {
                self.changed = true;
                self.status = Some((
                    if on {
                        caption("Classic only: both games play exactly as released.").to_string()
                    } else {
                        caption("Mods are back as you set them.").to_string()
                    },
                    false,
                ))
            }
            Err(e) => self.status = Some((told(&e), true)),
        }
        self.classic_only = self.ctx.classic_only();
        // Nothing with Classic only on.
        self.prepare_what_needs_it();
    }

    pub(super) fn pick(&mut self, folder: bool) {
        if self.dialog.is_none() && self.job.is_none() {
            self.dialog = Some(if folder { super::folder_dialog::mod_folder() } else { super::folder_dialog::mod_archive() });
        }
    }

    /// The primary action of a featured mod: install, get it from its page (and wait for the
    /// file), stop waiting, update it from a newer release in Downloads, or show it installed.
    /// What it needs comes first, in the same flow.
    pub(super) fn card_primary(&mut self, index: usize) {
        let Some(entry) = self.shown_cards().get(index).map(|e| (*e).clone()) else { return };
        self.card = index;
        if let Some(path) = self.updates.get(&entry.id).filter(|_| self.is_installed(&entry.id)).cloned() {
            if self.job.is_none() {
                self.stop_waiting();
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.inspect_with(path, None, Some(entry), Some((name, true)));
            }
            return;
        }
        if self.is_installed(&entry.id) {
            self.card_detail = false;
            self.set_tab(Tab::Installed);
            if let Some(p) = self.shown_rows().iter().position(|m| m.record.id == entry.id) {
                self.row = p;
                self.zone = Zone::List;
            }
            return;
        }
        if self.waiting_for(&entry.id) {
            self.stop_waiting();
            return;
        }
        if self.job.is_some() {
            return;
        }
        self.stop_waiting();
        let needs = self.missing_requirements(&entry);
        if !needs.is_empty() && entry_coming(&entry).is_none() {
            self.sheet = Some(Sheet::Requires { entry: Box::new(entry), needs, button: 0 });
            return;
        }
        self.go(entry);
    }

    pub(super) fn card_primary_label(&self, entry: &CatalogueEntry) -> &'static str {
        if self.is_installed(&entry.id) && self.updates.contains_key(&entry.id) {
            if self.installing_id() == Some(entry.id.as_str()) { "INSTALLING" } else { "UPDATE FROM DOWNLOADS" }
        } else if self.is_installed(&entry.id) {
            "SHOW IN INSTALLED"
        } else if self.installing_id() == Some(entry.id.as_str()) {
            "INSTALLING"
        } else if self.waiting_for(&entry.id) {
            "STOP WAITING"
        } else if entry_coming(entry).is_some() {
            "OPEN ITS PAGE"
        } else if entry.is_one_click() {
            "INSTALL"
        } else {
            "GET IT FROM ITS PAGE"
        }
    }

    pub(super) fn open_detail_page(&mut self) {
        let page = match self.tab {
            Tab::Featured => self.shown_cards().get(self.card).and_then(|e| e.page_url.clone()),
            _ => self.shown_rows().get(self.row).and_then(|m| m.record.page_url.clone()),
        };
        if let Some(page) = page.as_deref().and_then(https_url) {
            self.open_pages.push(page);
            self.status = Some((caption("Opened in your browser.").to_string(), false));
        }
    }

    /// The sheet's buttons: 0 the accept button, 1 the cancel button.
    pub(super) fn sheet_choose(&mut self, button: usize) {
        let Some(sheet) = self.sheet.take() else { return };
        match sheet {
            Sheet::Requires { entry, needs, .. } => {
                if button == 0 {
                    let first = needs[0].clone();
                    self.then = Some(*entry);
                    if first.is_one_click() {
                        self.install_featured(first);
                    } else {
                        self.wait_for_download(first);
                    }
                }
            }
            Sheet::Confirm { source, mut inspection, meta, catalogue_entry, found, choose_game: true, .. } => {
                // 0 the 2005 game, 1 the 2004 game, anything else (Escape) cancels.
                let game = match button {
                    0 => GameFamily::Swbf2,
                    1 => GameFamily::Swbf1,
                    _ => {
                        self.discard(&source);
                        self.status = Some((caption("Nothing was installed.").to_string(), false));
                        return;
                    }
                };
                if !self.ctx.prepared_games()[usize::from(game == GameFamily::Swbf2)] {
                    self.prepare_first(&source, game);
                    return;
                }
                inspection.game = game;
                inspection.game_unknown = false;
                inspection.needs_game_prepared = false;
                inspection.warnings.retain(|w| w != bfe_desktop::mods::detect::GAME_UNKNOWN_NOTE);
                let mut meta = meta.unwrap_or_default();
                meta.game = Some(game);
                self.sheet = Some(Sheet::Confirm { source, inspection, meta: Some(meta), catalogue_entry, found, choose_game: false, button: 0 });
            }
            Sheet::Confirm { source, inspection, meta, catalogue_entry, .. } => {
                if button == 0 {
                    self.start_install(source, &inspection, meta.map(|m| *m), catalogue_entry.map(|e| *e));
                } else {
                    self.discard(&source);
                    self.join = None;
                    self.then = None;
                    self.status = Some((caption("Nothing was installed.").to_string(), false));
                }
            }
            Sheet::Progress(p) => match &p.outcome {
                None => {
                    // The only button while it runs is CANCEL: the other repairs wait for the next visit too.
                    self.repairs.clear();
                    if let Some(job) = &self.job {
                        job.cancel.cancel();
                    }
                    let mut p = p;
                    p.cancelling = true;
                    let preparing = p.steps.get(p.current) == Some(&"PREPARE");
                    p.detail = caption(if preparing { "Stopping. What is prepared so far is kept..." } else { "Stopping and putting everything back..." }).to_string();
                    self.sheet = Some(Sheet::Progress(p));
                }
                Some(Ok(_)) => {
                    self.set_tab(Tab::Installed);
                    if let Some(id) = &p.installed_id {
                        if let Some(pos) = self.shown_rows().iter().position(|m| m.record.id == *id) {
                            self.row = pos;
                            self.zone = Zone::List;
                        }
                    }
                }
                Some(Err(_)) => self.join = None,
            },
            Sheet::Message { .. } => {}
            Sheet::JoinWait => {
                self.stop_waiting();
                self.join = None;
            }
            Sheet::Join { .. } => {
                if button == 0 && self.join_gettable() {
                    self.get_and_join();
                } else if let Some(entry) = self.join_page_download().filter(|_| button == 0) {
                    // One mod published on its page only: its page opens and its download is
                    // awaited; once it is in and prepared, the join goes on.
                    self.wait_for_download(entry);
                    self.sheet = Some(Sheet::JoinWait);
                } else if button == 0 {
                    let pages = self.join_openable_pages();
                    self.open_pages.extend(pages);
                    self.join = None;
                } else {
                    self.join = None;
                }
            }
            Sheet::Remove { id, name, .. } => {
                if button == 0 {
                    self.changed = true;
                    self.status = Some((say!("Removing {name}...", name), false));
                    self.repairs.retain(|queued| queued != &id);
                    self.installed.retain(|m| m.record.id != id);
                    self.row = self.row.min(self.shown_rows().len().saturating_sub(1));
                    self.check_installed(Some(id));
                }
            }
        }
    }

    fn sheet_buttons(&self) -> usize {
        match &self.sheet {
            Some(Sheet::Confirm { .. }) | Some(Sheet::Remove { .. }) | Some(Sheet::Requires { .. }) => 2,
            Some(Sheet::Join { .. }) if self.join_gettable() || !self.join_openable_pages().is_empty() => 2,
            Some(_) => 1,
            None => 0,
        }
    }

    pub(super) fn sheet_button(&self) -> usize {
        match &self.sheet {
            Some(Sheet::Confirm { button, .. }) | Some(Sheet::Remove { button, .. }) | Some(Sheet::Requires { button, .. }) | Some(Sheet::Join { button }) => *button,
            _ => 0,
        }
    }

    fn set_sheet_button(&mut self, b: usize) {
        if let Some(Sheet::Confirm { button, .. }) | Some(Sheet::Remove { button, .. }) | Some(Sheet::Requires { button, .. }) | Some(Sheet::Join { button }) = &mut self.sheet {
            *button = b;
        }
    }

    /// The footer's labels for the tab shown: (middle, right).
    pub(super) fn footer_labels(&self) -> (&'static str, &'static str) {
        let middle = if self.tab == Tab::Add { "" } else { "ADD A MOD" };
        let right = if self.waiting.is_some() {
            "STOP WAITING"
        } else if self.tab == Tab::Installed && self.shown_rows().get(self.row).is_some_and(|m| m.release_conflict().is_some()) {
            ""
        } else if self.selected_needs_prepare() {
            let selected = self.shown_rows()[self.row];
            if selected.record.needs_swbf2_refresh() || selected.can_refresh_2004() { "PREPARE AGAIN" } else { "PREPARE" }
        } else if self.tab == Tab::Installed && self.shown_rows().get(self.row)
            .is_some_and(|m| m.prepared_ready && m.dir.join("source").is_dir()) {
            "PREPARE AGAIN"
        } else {
            ""
        };
        (middle, right)
    }

    fn footer_items(&self) -> Vec<usize> {
        let (middle, right) = self.footer_labels();
        let mut items = vec![0];
        if !middle.is_empty() {
            items.push(1);
        }
        if !right.is_empty() {
            items.push(2);
        }
        items
    }

    pub(super) fn footer_activate(&mut self, item: usize) -> Outcome {
        match item {
            0 => return Outcome::Leave,
            1 => self.set_tab(Tab::Add),
            2 if self.waiting.is_some() => self.stop_waiting(),
            2 => self.prepare_selected(),
            _ => {}
        }
        Outcome::Stay
    }

    /// The zone under the tab strip for the tab shown.
    fn first_zone(&self) -> Zone {
        match self.tab {
            Tab::Installed => Zone::Classic,
            Tab::Featured => {
                if self.shown_cards().is_empty() {
                    Zone::Footer
                } else {
                    Zone::List
                }
            }
            Tab::Add => Zone::Add,
        }
    }

    fn list_len(&self) -> usize {
        match self.tab {
            Tab::Installed => self.shown_rows().len(),
            Tab::Featured => self.shown_cards().len(),
            Tab::Add => 0,
        }
    }

    fn zone_down(&mut self) {
        self.zone = match self.zone {
            Zone::Tabs => self.first_zone(),
            Zone::Classic => {
                if self.list_len() > 0 {
                    Zone::List
                } else {
                    Zone::Footer
                }
            }
            Zone::List | Zone::Add => Zone::Footer,
            other => other,
        };
        if self.zone == Zone::Footer {
            self.footer = 0;
        }
    }

    fn zone_up(&mut self) {
        self.zone = match self.zone {
            Zone::Footer => match self.tab {
                Tab::Installed if self.list_len() > 0 => Zone::List,
                Tab::Installed => Zone::Classic,
                Tab::Featured if self.list_len() > 0 => Zone::List,
                Tab::Add => Zone::Add,
                _ => Zone::Tabs,
            },
            Zone::List if self.tab == Tab::Installed => Zone::Classic,
            _ => Zone::Tabs,
        };
        if self.zone == Zone::Tabs {
            self.tab_cursor = self.tab.index() as usize;
        }
    }

    /// One key (as the shell names keys; a pad's buttons arrive as these too).
    pub(super) fn key(&mut self, key: &str, shift: bool) -> Outcome {
        if self.checking() {
            return if matches!(key, "Escape" | "Enter" | " ") { Outcome::Leave } else { Outcome::Stay };
        }
        // Nothing is installed or prepared until the check is through.
        let chooses = match self.zone {
            Zone::Tabs | Zone::Classic => true,
            Zone::Footer => self.footer < 2,
            _ => self.tab == Tab::Installed,
        };
        if self.settling() && matches!(key, "Enter" | " ") && !chooses {
            return Outcome::Stay;
        }
        if self.sheet.is_some() {
            self.sheet_key(key);
            return Outcome::Stay;
        }
        if key == "Tab" {
            let next = (self.tab.index() + if shift { 2 } else { 1 }) % 3;
            self.set_tab(Tab::from_index(next as usize));
            return Outcome::Stay;
        }
        if key == "Escape" {
            if self.card_detail {
                self.card_detail = false;
                self.zone = Zone::List;
                return Outcome::Stay;
            }
            if self.zone == Zone::Detail && self.tab == Tab::Installed {
                self.zone = Zone::List;
                return Outcome::Stay;
            }
            return Outcome::Leave;
        }
        match self.zone {
            Zone::Tabs => self.tabs_key(key),
            Zone::Classic => match key {
                "Enter" | " " => self.toggle_classic(),
                "ArrowUp" => self.zone_up(),
                "ArrowDown" => self.zone_down(),
                _ => {}
            },
            Zone::List => match self.tab {
                Tab::Installed => self.installed_key(key),
                Tab::Featured => self.cards_key(key),
                Tab::Add => {}
            },
            Zone::Add => self.add_key(key),
            Zone::Footer => {
                let items = self.footer_items();
                let at = items.iter().position(|i| *i == self.footer).unwrap_or(0);
                match key {
                    "ArrowLeft" => self.footer = items[at.saturating_sub(1)],
                    "ArrowRight" => self.footer = items[(at + 1).min(items.len() - 1)],
                    "ArrowUp" => self.zone_up(),
                    "Enter" | " " => return self.footer_activate(self.footer),
                    _ => {}
                }
            }
            Zone::Detail => {
                if self.card_detail {
                    match key {
                        "ArrowLeft" | "ArrowUp" => self.detail_cursor = self.detail_cursor.saturating_sub(1),
                        "ArrowRight" | "ArrowDown" => self.detail_cursor = (self.detail_cursor + 1).min(2),
                        "Enter" | " " => match self.detail_cursor {
                            0 => self.card_primary(self.card),
                            1 => self.open_detail_page(),
                            _ => {
                                self.card_detail = false;
                                self.zone = Zone::List;
                            }
                        },
                        _ => {}
                    }
                } else {
                    self.installed_detail_key(key);
                }
            }
        }
        Outcome::Stay
    }

    fn tabs_key(&mut self, key: &str) {
        let games = if self.tab == Tab::Add { 0 } else { GAMES.len() };
        let last = 2 + games;
        match key {
            "ArrowLeft" => self.tab_cursor = self.tab_cursor.saturating_sub(1),
            "ArrowRight" => self.tab_cursor = (self.tab_cursor + 1).min(last),
            "ArrowDown" => self.zone_down(),
            // The strip's item is chosen with A or Enter (LB and RB change tabs from anywhere).
            "Enter" | " " => match self.tab_cursor {
                t @ 0..=2 => {
                    self.set_tab(Tab::from_index(t));
                    self.zone = Zone::Tabs;
                    self.tab_cursor = t;
                }
                g => self.set_game(GAMES[(g - 3).min(1)]),
            },
            _ => {}
        }
    }

    fn installed_key(&mut self, key: &str) {
        let len = self.shown_rows().len();
        match key {
            "ArrowUp" => {
                if self.row == 0 {
                    self.zone_up();
                } else {
                    self.row -= 1;
                }
            }
            "ArrowDown" => {
                if self.row + 1 >= len {
                    self.zone_down();
                } else {
                    self.row += 1;
                }
            }
            "ArrowLeft" => self.action = self.action.saturating_sub(1),
            "ArrowRight" => {
                if self.action < 3 {
                    self.action += 1;
                } else if self.installed_detail_slots().0 > 0 {
                    self.zone = Zone::Detail;
                    self.detail_cursor = 0;
                }
            }
            "Enter" => match self.action {
                0 => self.toggle_row(self.row),
                1 => self.move_row(self.row, -1),
                2 => self.move_row(self.row, 1),
                _ => self.ask_remove(self.row),
            },
            " " => self.toggle_row(self.row),
            _ => {}
        }
    }

    fn installed_detail_key(&mut self, key: &str) {
        let (opts_len, has_reset, has_page) = self.installed_detail_slots();
        let total = opts_len + usize::from(has_reset) + usize::from(has_page);
        if total == 0 {
            self.zone = Zone::List;
            self.detail_cursor = 0;
            return;
        }
        self.detail_cursor = self.detail_cursor.min(total - 1);
        match key {
            "ArrowUp" => {
                if self.detail_cursor == 0 {
                    self.zone = Zone::Classic;
                } else {
                    self.detail_cursor -= 1;
                }
            }
            "ArrowDown" => {
                if self.detail_cursor + 1 < total {
                    self.detail_cursor += 1;
                } else {
                    self.zone = Zone::Footer;
                    self.footer = 0;
                }
            }
            "ArrowLeft" => {
                if self.detail_cursor < opts_len {
                    self.step_mod_option(self.detail_cursor, -1);
                } else {
                    self.zone = Zone::List;
                }
            }
            "ArrowRight" => {
                if self.detail_cursor < opts_len {
                    self.step_mod_option(self.detail_cursor, 1);
                }
            }
            "Enter" | " " => {
                if self.detail_cursor < opts_len {
                    self.step_mod_option(self.detail_cursor, 1);
                } else if has_reset && self.detail_cursor == opts_len {
                    self.reset_selected_options();
                } else if has_page {
                    self.open_detail_page();
                }
            }
            _ => {}
        }
    }

    fn cards_key(&mut self, key: &str) {
        let cards = self.shown_cards();
        let len = cards.len();
        // Space normally acts straight from the grid. Show which ZIP to
        // download before leaving the game for a multipart file page.
        let show_guide = key == " " && cards.get(self.card).is_some_and(|entry| {
            entry.main_zip().is_some() && !self.is_installed(&entry.id) && !self.waiting_for(&entry.id)
        });
        let cols = self.card_columns.max(1);
        match if show_guide { "Enter" } else { key } {
            "ArrowLeft" => self.card = self.card.saturating_sub(1),
            "ArrowRight" => self.card = (self.card + 1).min(len.saturating_sub(1)),
            "ArrowUp" => {
                if self.card < cols {
                    self.zone_up();
                } else {
                    self.card -= cols;
                }
            }
            "ArrowDown" => {
                if self.card + cols < len {
                    self.card += cols;
                } else if self.card / cols < len.saturating_sub(1) / cols {
                    self.card = len - 1;
                } else {
                    self.zone_down();
                }
            }
            "Enter" => {
                if len > 0 {
                    self.card_detail = true;
                    self.zone = Zone::Detail;
                    self.detail_cursor = 0;
                }
            }
            " " => self.card_primary(self.card),
            _ => {}
        }
    }

    fn add_key(&mut self, key: &str) {
        match key {
            "ArrowLeft" => self.add_cursor = self.add_cursor.saturating_sub(1),
            "ArrowRight" => self.add_cursor = (self.add_cursor + 1).min(3),
            "ArrowUp" => {
                if self.add_cursor >= 2 {
                    self.add_cursor = 0;
                } else {
                    self.zone_up();
                }
            }
            "ArrowDown" => {
                if self.add_cursor < 2 {
                    self.add_cursor = 2;
                } else {
                    self.zone_down();
                }
            }
            "Enter" | " " => match self.add_cursor {
                0 => self.pick(false),
                1 => self.pick(true),
                2 => {
                    // On the link field a press pastes what was copied and goes for it.
                    if self.link_draft.trim().is_empty() {
                        if let Some(text) = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()) {
                            self.link_draft = text.trim().to_string();
                        }
                    }
                    let draft = self.link_draft.clone();
                    if draft.trim().is_empty() {
                        self.add_note = Some((caption("Copy the link of the mod's download in your browser first, then choose this again.").to_string(), false));
                    } else {
                        self.submit_link(&draft);
                    }
                }
                _ => {
                    let draft = self.link_draft.clone();
                    self.submit_link(&draft);
                }
            },
            _ => {}
        }
    }

    fn sheet_key(&mut self, key: &str) {
        let buttons = self.sheet_buttons();
        match key {
            "ArrowLeft" | "ArrowRight" | "Tab" | "ArrowUp" | "ArrowDown" => {
                if buttons == 2 {
                    let b = self.sheet_button();
                    self.set_sheet_button(1 - b.min(1));
                }
            }
            "Enter" | " " => {
                let b = self.sheet_button();
                self.sheet_choose(b);
            }
            "Escape" => {
                // Escape is the cancel button of every sheet (and stops a running job); asking
                // which game, both buttons choose one, so Escape cancels on its own.
                let cancel = if self.choosing_game() { 2 } else if buttons == 2 { 1 } else { 0 };
                self.sheet_choose(cancel);
            }
            _ => {}
        }
    }

    /// Stops any work in flight (the player left the menus).
    pub(super) fn cancel_all(&self) {
        self.feed_cancel.cancel();
        if let Some(job) = &self.job {
            job.cancel.cancel();
        }
    }
}

impl Drop for ModsManager {
    fn drop(&mut self) {
        self.cancel_all();
        // The worker stops the tools' own processes: closing the program must not leave them running.
        if self.preparing() {
            if let Some(job) = &self.job {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                    if !matches!(job.rx.recv_timeout(left), Ok(JobEvent::Progress(_))) {
                        break;
                    }
                }
            }
        }
    }
}

/// A failure as the tools and the installer report it: its headline and the reasons
/// after it, one per line (a leading "Preparation: " of the record is not the player's).
fn split_failure(reason: &str) -> (String, Vec<String>) {
    let mut lines = reason.lines().map(str::trim).filter(|line| !line.is_empty());
    let headline = lines.next().unwrap_or_default();
    let headline = headline.strip_prefix("Preparation: ").unwrap_or(headline).to_string();
    (headline, lines.map(str::to_string).collect())
}

/// How many lines the stopped sheet shows (headline, needs, then reasons); the whole
/// list is in the session log.
const FAILURE_REASONS_SHOWN: usize = 5;

/// The reasons shown on the stopped sheet: the first few, each cut short, with a last
/// line saying where the rest is when there are more.
pub(super) fn shown_reasons(problems: &[String]) -> Vec<String> {
    let mut shown: Vec<String> = problems
        .iter()
        .take(FAILURE_REASONS_SHOWN)
        .map(|problem| {
            if problem.chars().count() > 180 {
                format!("{}...", problem.chars().take(177).collect::<String>())
            } else {
                problem.clone()
            }
        })
        .collect();
    if problems.len() > shown.len() {
        shown.push(
            caption(
                "And {n} more in the log. Send a bug report from the main menu to include them.",
            )
            .replace("{n}", &(problems.len() - FAILURE_REASONS_SHOWN).to_string()),
        );
    }
    shown
}

/// One reason as the player reads it on the sheet: the few common ones in plain
/// words, the rest as the tools said them (the log always keeps the tools' words).
fn plain_reason(reason: &str) -> String {
    let say = |text: &str, name: &str| caption(text).replace("{name}", name);
    if let Some((script, rest)) = reason.split_once(": listed by ") {
        if let Some((mod_folder, _)) = rest.split_once(" but not in its mission.lvl") {
            return bfe_render::hud_model2::message::message(
                "{name} is listed by {mod} but is missing from the mod's battle files.",
                &[("name", &script), ("mod", &mod_folder)],
            );
        }
    }
    const COMMON: [(&str, &str); 5] = [
        (": its addme script could not be read", "{name}: its setup script could not be read."),
        (": its setup script adds no battles this version can find", "{name}: its setup script adds no battles this version can find."),
        (": its setup could not be recorded", "{name}: its setup could not be read."),
        (": no mission uses this world archive", "No battle in the mod uses the {name} map files."),
        (": skipped mission with missing world layers", "{name}: left out, because map files it needs are missing."),
    ];
    for (found, text) in COMMON {
        if let Some((name, _)) = reason.split_once(found) {
            return say(text, name);
        }
    }
    if let Some(side) = reason.strip_prefix("side/").and_then(|rest| rest.strip_suffix(".lvl: no battle reads this army.")) {
        return say("No battle uses the {name} army.", side);
    }
    told(reason)
}

/// A failure as the player reads it: what happened and what to do next, saying whether
/// the mod is still installed. The reasons themselves are on the sheet under it.
fn failure_text(headline: &str, kept: bool, nothing: bool) -> String {
    let lower = headline.to_ascii_lowercase();
    if lower.contains("disk") && (lower.contains("space") || lower.contains("full")) {
        return message::sentences([told(headline).as_str(), caption("Free some space on this drive and try again. Nothing was installed.")]);
    }
    caption(match (nothing, kept) {
        (true, false) => "Nothing in this mod could be made ready to play, so nothing was installed. Check that you have the complete mod, install anything it needs first, then add it again.",
        (true, true) => "Nothing in this mod could be made ready to play. The mod stays installed: install anything it needs first and choose PREPARE again, or remove it in the Installed tab.",
        (false, true) => "This stopped before it finished. The mod stays installed: choose PREPARE again in the Installed tab, or remove it there. If it stops again, send a bug report from the main menu: these details go with it.",
        (false, false) => "This stopped before it finished and nothing was installed. Try again, and if it stops again, send a bug report from the main menu: these details go with it.",
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_desktop::mods::{ModRecord, ModReplacement};

    fn record(id: &str, name: &str, game: GameFamily, replaces: &[&str]) -> ModRecord {
        ModRecord {
            schema: 1,
            id: id.to_string(),
            name: name.to_string(),
            version: "1.0".to_string(),
            authors: vec!["Invented Author".to_string()],
            game,
            kinds: if replaces.is_empty() { vec![ModKind::Map] } else { vec![ModKind::Side] },
            source_url: None,
            page_url: Some("https://mods.example.org/page".to_string()),
            archive_sha256: None,
            archive_bytes: 1024.0 * 1024.0,
            licence: None,
            description: String::new(),
            addon_dirs: Vec::new(),
            data_roots: Vec::new(),
            missions: Vec::new(),
            replaces: replaces.iter().map(|t| ModReplacement { kind: ModKind::Side, target: t.to_string() }).collect(),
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
        }
    }

    fn temp_profile(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-mods-ui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn install_record(ctx: &ModContext, record: &ModRecord) {
        let dir = ctx.mods_dir.join(&record.id);
        std::fs::create_dir_all(dir.join("source")).unwrap();
        bfe_desktop::mods::write_mod_record(&dir, record).unwrap();
    }

    #[test]
    fn placeholders_bylines_and_kinds_read_plainly() {
        assert_eq!(initials("Ember Ridge"), "ER");
        assert_eq!(initials("The Glass Canyon of Vesper"), "GC");
        assert_eq!(initials("Star Wars Battlefront II"), "ST");
        assert_eq!(byline(&["Ann".into()]), "by Ann");
        assert_eq!(byline(&["Ann".into(), "Bo".into(), "Cy".into(), "Di".into(), "Ed".into()]), "by Ann, Bo and 3 others");
        assert_eq!(kinds_label(&[ModKind::Map, ModKind::Sound]), "Maps, Sound");
        let reps = vec![
            ModReplacement { kind: ModKind::Side, target: "side/rep.lvl".into() },
            ModReplacement { kind: ModKind::Side, target: "side/imp.lvl".into() },
        ];
        assert_eq!(replaces_line(&reps), "Sides: rep, imp");
    }

    #[test]
    fn a_stopped_install_says_what_happened_what_next_and_shows_only_a_few_reasons() {
        let reason = "Preparation: No battle in this mod could be made ready to play.\nqq1c_con: listed by QQ1 but not in its mission.lvl\nqq1: no mission uses this world archive.\nextra one\nextra two";
        let (headline, problems) = split_failure(reason);
        assert_eq!(headline, "No battle in this mod could be made ready to play.");
        assert_eq!(problems.len(), 4);
        assert_eq!(
            failure_text(&headline, false, true),
            "Nothing in this mod could be made ready to play, so nothing was installed. Check that you have the complete mod, install anything it needs first, then add it again."
        );
        assert!(failure_text(&headline, true, true).contains("The mod stays installed"));
        // The marker, not the wording, chooses the text: any headline with it reads the same.
        assert!(failure_text("Wording changed completely", false, true).contains("nothing was installed"));
        assert!(failure_text(&headline, false, false).contains("This stopped before it finished"));
        assert!(failure_text("The tools stopped", true, false).contains("choose PREPARE again"));
        assert!(failure_text("The tools stopped", false, false).contains("nothing was installed"));
        assert!(failure_text("No space left on disk", false, false).contains("Free some space"));

        assert_eq!(
            plain_reason("qq1c_con: listed by QQ1 but not in its mission.lvl"),
            "qq1c_con is listed by QQ1 but is missing from the mod's battle files."
        );
        assert_eq!(plain_reason("qq1: no mission uses this world archive."), "No battle in the mod uses the qq1 map files.");
        assert_eq!(
            plain_reason("QQ1: its addme script could not be read (invented)"),
            "QQ1: its setup script could not be read."
        );
        assert_eq!(plain_reason("side/cis.lvl: no battle reads this army."), "No battle uses the cis army.");
        assert_eq!(plain_reason("something else entirely"), "something else entirely");

        let shown = shown_reasons(&problems.iter().map(|problem| plain_reason(problem)).collect::<Vec<_>>());
        assert_eq!(shown.len(), problems.len(), "{shown:?}");
        assert_eq!(shown[0], "qq1c_con is listed by QQ1 but is missing from the mod's battle files.");
        let many: Vec<String> = (0..7).map(|n| format!("reason {n}")).collect();
        let shown = shown_reasons(&many);
        assert_eq!(shown.len(), FAILURE_REASONS_SHOWN + 1, "{shown:?}");
        assert!(shown.last().unwrap().contains("And 2 more in the log"), "{shown:?}");
        assert_eq!(shown_reasons(&problems[..2]).len(), 2);
        let long = shown_reasons(&["x".repeat(240)]);
        assert_eq!(long[0].chars().count(), 180);
    }

    #[test]
    fn back_works_while_the_installed_list_is_still_being_checked() {
        let dir = temp_profile("pending-list");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::empty(ctx, [true, true]);
        let (tx, list) = mpsc::channel();
        manager.opening = Some(Opening { list, dropped: None, removing: false, listed: false, work: Default::default() });
        assert!(!manager.poll());
        assert_eq!(manager.key("Escape", false), Outcome::Leave);
        assert_eq!(manager.key("Enter", false), Outcome::Leave);
        assert!(!manager.changed);
        tx.send(CheckedMods { installed: Ok(Vec::new()), cleaning: false, checked: true }).unwrap();
        assert!(manager.poll());
        assert!(!manager.checking());
        assert_eq!(manager.tab, Tab::Featured);
    }

    #[test]
    fn a_mod_can_be_turned_off_before_the_check_of_its_files_is_through() {
        let dir = temp_profile("listed-first");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut pack = record("era-pack", "Era Pack", GameFamily::Swbf2, &[]);
        pack.addon_dirs.push("ERA".into());
        install_record(&ctx, &pack);
        ctx.set_enabled("era-pack", true).unwrap();
        let mut manager = ModsManager::empty(ctx.clone(), [true, true]);
        let (tx, list) = mpsc::channel();
        let work = std::sync::Arc::new(ModWork::default());
        manager.opening = Some(Opening { list, dropped: None, removing: false, listed: false, work: work.clone() });
        tx.send(CheckedMods { installed: ctx.list_as_known(&[]), cleaning: false, checked: false }).unwrap();
        assert!(manager.poll());
        assert!(!manager.checking() && manager.settling() && manager.check_note().is_some());
        assert_eq!(manager.shown_rows().len(), 1);
        // The check began with the mod on. It is off when the check is through.
        let checked = ctx.list_installed();
        manager.zone = Zone::List;
        manager.key(" ", false);
        assert!(manager.changed && !manager.shown_rows()[0].enabled);
        assert!(ctx.load_state().unwrap().default.enabled.is_empty());
        // Nothing that writes to the mod's folder starts meanwhile.
        manager.ask_remove(0);
        manager.prepare_selected();
        assert!(manager.sheet.is_none() && manager.job.is_none());
        tx.send(CheckedMods { installed: checked, cleaning: false, checked: true }).unwrap();
        assert!(manager.poll());
        assert!(!manager.settling() && !manager.shown_rows()[0].enabled);
        assert!(work.is_stopped(), "a check that is let go of ends");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_check_stays_on_installed_and_does_not_refresh_maps() {
        let dir = temp_profile("failed-list");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::empty(ctx, [true, true]);
        let (tx, list) = mpsc::channel();
        manager.opening = Some(Opening { list, dropped: None, removing: false, listed: false, work: Default::default() });
        drop(tx);
        assert!(manager.poll());
        assert_eq!(manager.tab, Tab::Installed);
        assert!(manager.error_text.is_some());
        assert!(!manager.changed);
    }

    #[test]
    fn an_empty_profile_opens_on_featured_and_writes_nothing() {
        let dir = temp_profile("empty");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::new(ctx, [true, true]);
        assert_eq!(manager.tab, Tab::Featured);
        // Moving about and leaving changes no file of the profile.
        for key in ["ArrowDown", "Tab", "Tab", "ArrowUp", "ArrowRight", "Enter"] {
            manager.key(key, false);
        }
        manager.set_tab(Tab::Installed);
        assert_eq!(manager.zone, Zone::Classic);
        manager.toggle_classic();
        manager.toggle_classic();
        assert_eq!(manager.key("Escape", false), Outcome::Leave);
        assert!(!dir.join("mods").join("state.json").exists(), "no state while no mod is installed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_removal_clears_leftovers_but_keeps_a_reinstall() {
        let dir = temp_profile("retry-reinstall");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        for id in ["ridge", "cove"] {
            install_record(&ctx, &record(id, id, GameFamily::Swbf2, &[]));
            ctx.set_enabled(id, true).unwrap();
        }
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        let old = ctx.mods_dir.join(".removing-cove-0123456789abcdef");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("old.lvl"), b"left").unwrap();
        let row = manager.shown_rows().iter().position(|m| m.record.id == "ridge").unwrap();
        manager.ask_remove(row);
        manager.sheet_choose(0);
        finish_cleanup(&mut manager);
        assert!(!old.exists(), "{:?}", manager.status);
        assert!(ctx.mods_dir.join("cove/source").is_dir());
        assert_eq!(ctx.load_state().unwrap().default.enabled, ["cove"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn finish_cleanup(manager: &mut ModsManager) {
        let start = std::time::Instant::now();
        let mut slowest = std::time::Duration::ZERO;
        let mut polls = 0;
        while manager.settling() || manager.cleanup.is_some() {
            assert!(start.elapsed().as_secs() < 30, "cleanup did not finish");
            let tick = std::time::Instant::now();
            manager.poll();
            slowest = slowest.max(tick.elapsed());
            polls += 1;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        eprintln!("cleanup {:?}, {polls} polls, longest {slowest:?}", start.elapsed());
    }

    #[test]
    fn reopening_mods_recovers_a_removal_interrupted_before_the_profile_save() {
        let dir = temp_profile("reopen-removal");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("ridge", "Ridge", GameFamily::Swbf2, &[]));
        install_record(&ctx, &record("cove", "Cove", GameFamily::Swbf2, &[]));
        ctx.set_order(&["ridge".into(), "cove".into()]).unwrap();
        let old = ctx.mods_dir.join(".removing-ridge-0123456789abcdef");
        std::fs::rename(ctx.mods_dir.join("ridge"), &old).unwrap();
        let reader = std::sync::Arc::new(());
        let mut manager = ModsManager::open(ctx.clone(), [true, true], reader.clone());
        finish_cleanup(&mut manager);
        assert_eq!(std::sync::Arc::strong_count(&reader), 1);
        assert_eq!(ctx.load_state().unwrap().default.enabled, ["cove"]);
        assert_eq!(manager.shown_rows()[0].order, Some(0));
        assert!(!old.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn removal_after_late_failure_keeps_the_menu_responsive() {
        let dir = temp_profile("failed-removal");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut patch = record("base-patch", "Base Patch", GameFamily::Swbf2, &[]);
        patch.version = "1.3".into();
        install_record(&ctx, &patch);
        ctx.set_enabled("base-patch", true).unwrap();
        let mut pack = record("era-pack", "Era Pack", GameFamily::Swbf2, &[]);
        pack.version = "2.0".into();
        pack.requires.push(patch.id.clone());
        let failure = "Prepared files changed or went missing during mod preparation.";
        pack.problems.push(format!("Preparation: {failure}"));
        pack.addon_dirs.push("ERA".into());
        install_record(&ctx, &pack);
        ctx.set_enabled("era-pack", true).unwrap();
        let work = ctx.mods_dir.join("era-pack/prepared/25.work");
        std::fs::create_dir_all(&work).unwrap();
        for i in 0..4096 {
            std::fs::write(work.join(i.to_string()), b"unfinished").unwrap();
        }
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        manager.sheet = Some(Sheet::Progress(Progress::new("PREPARING".into(), pack.name.clone(), false)));
        let (tx, rx) = mpsc::channel();
        manager.job = Some(Job { rx, cancel: CancelToken::new(), catalogue_id: None, prepares: Some(pack.id.clone()) });
        manager.ask_remove(1);
        assert!(manager.preparing(), "Remove must wait for the tools to stop");
        tx.send(JobEvent::Installed(Err(failure.into()))).unwrap();
        manager.poll();
        assert!(!manager.preparing());
        manager.sheet_choose(0);
        manager.ask_remove(1);
        let start = std::time::Instant::now();
        manager.sheet_choose(0);
        eprintln!("Remove returned in {:?}", start.elapsed());
        assert!(!manager.is_installed("era-pack"));
        assert!(manager.checking(), "the menu must return before waiting for the worker");
        assert_eq!(manager.key("Escape", false), Outcome::Leave);
        finish_cleanup(&mut manager);
        assert!(manager.status.as_ref().is_some_and(|(_, warn)| !warn));
        assert_eq!(ctx.load_state().unwrap().default.enabled, ["base-patch"]);
        assert!(manager.is_installed("base-patch"));
        assert!(ctx.mods_dir.join("base-patch/source").is_dir());
        assert!(ctx.interrupted_removals().unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_later_removal_retries_files_still_held_from_an_earlier_one() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp_profile("held-leftover");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        for id in ["cove", "ridge", "vale"] {
            install_record(&ctx, &record(id, id, GameFamily::Swbf2, &[]));
            ctx.set_enabled(id, true).unwrap();
        }
        let old = ctx.mods_dir.join(".removing-dune-0123456789abcdef");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("held.lvl"), b"held").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(old.join("held.lvl")).unwrap();
        let mut manager = ModsManager::open(ctx.clone(), [true, true], std::sync::Arc::new(()));
        finish_cleanup(&mut manager);
        let warned = |m: &ModsManager| m.status.as_ref().is_some_and(|(_, warn)| *warn);
        assert!(warned(&manager));
        let remove = |manager: &mut ModsManager, id: &str| {
            let row = manager.shown_rows().iter().position(|m| m.record.id == id).unwrap();
            manager.ask_remove(row);
            manager.sheet_choose(0);
            finish_cleanup(manager);
        };
        // The old files are still there: the cleanup is not complete.
        remove(&mut manager, "ridge");
        assert!(old.exists() && warned(&manager), "{:?}", manager.status);
        // Once they are let go, the next removal clears them too.
        drop(held);
        remove(&mut manager, "cove");
        assert!(!old.exists() && !warned(&manager), "{:?}", manager.status);
        let left: Vec<_> = manager.installed.iter().map(|m| m.record.id.as_str()).collect();
        assert_eq!(left, ["vale"]);
        assert_eq!(ctx.load_state().unwrap().default.enabled, ["vale"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_removed_mod_is_deleted_even_when_earlier_ones_cannot_be_looked_for() {
        let dir = temp_profile("failed-scan");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        for id in ["cove", "ridge"] {
            install_record(&ctx, &record(id, id, GameFamily::Swbf2, &[]));
            ctx.set_enabled(id, true).unwrap();
        }
        let old = ctx.mods_dir.join(".removing-dune-0123456789abcdef");
        std::fs::create_dir_all(&old).unwrap();
        let own = ctx.detach_mod("ridge").unwrap();
        let state = ctx.mods_dir.join("state.json");
        let saved = std::fs::read(&state).unwrap();
        std::fs::write(&state, "broken").unwrap();
        let left = ctx.interrupted_removals();
        let warning = left.as_ref().err().cloned().unwrap();
        assert_eq!(clear_removed(own, left), Err(warning));
        std::fs::write(&state, saved).unwrap();
        // Only the earlier folder waits, for the next time Mods opens.
        let waiting = || {
            std::fs::read_dir(&ctx.mods_dir).unwrap().flatten().map(|e| e.path())
                .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(".removing-")).collect::<Vec<_>>()
        };
        assert_eq!(waiting(), [old]);
        let mut manager = ModsManager::open(ctx.clone(), [true, true], std::sync::Arc::new(()));
        finish_cleanup(&mut manager);
        assert!(waiting().is_empty());
        assert_eq!(manager.installed.iter().map(|m| m.record.id.as_str()).collect::<Vec<_>>(), ["cove"]);
        assert_eq!(ctx.load_state().unwrap().default.enabled, ["cove"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cleanup_completion_survives_a_language_change() {
        crate::app::text_language::in_german(|| {
            let dir = temp_profile("cleanup-language");
            let ctx = ModContext::new(&dir, &dir.join("content"));
            let mut manager = ModsManager::empty(ctx, [true, true]);
            let (done, rx) = mpsc::channel();
            manager.cleanup = Some(rx);
            let (tx, list) = mpsc::channel();
            manager.opening = Some(Opening {
                list, dropped: None, removing: true, listed: false, work: Default::default(),
            });
            tx.send(CheckedMods { installed: Ok(vec![]), cleaning: true, checked: true }).unwrap();
            manager.poll();
            use bfe_render::hud_model2::language;
            language::preview(language::ALL[0]);
            assert_eq!(manager.check_note().as_deref(), Some(CLEANING));
            done.send(Ok(())).unwrap();
            manager.poll();
            assert_eq!(manager.status, Some(("Cleanup complete. Your games were not touched.".into(), false)));
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn only_the_newest_cleanup_says_how_it_went_whichever_ends_first() {
        for earlier_ends_first in [true, false] {
            let dir = temp_profile("newest-cleanup");
            let ctx = ModContext::new(&dir, &dir.join("content"));
            install_record(&ctx, &record("ridge", "Ridge", GameFamily::Swbf2, &[]));
            let mut manager = ModsManager::new(ctx, [true, true]);
            let (earlier, rx) = mpsc::channel();
            manager.cleanup = Some(rx);
            if earlier_ends_first {
                earlier.send(Err("held".into())).unwrap();
            }
            manager.ask_remove(0);
            manager.sheet_choose(0);
            finish_cleanup(&mut manager);
            let _ = earlier.send(Err("held".into()));
            manager.poll();
            assert_eq!(manager.status, Some(("Cleanup complete. Your games were not touched.".into(), false)));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn keys_toggle_order_and_remove_installed_mods_with_a_confirm() {
        let dir = temp_profile("rows");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &[]));
        install_record(&ctx, &record("cobalt-skins", "Cobalt Skins", GameFamily::Swbf2, &["side/rep.lvl"]));
        install_record(&ctx, &record("vesper-sides", "Vesper Sides", GameFamily::Swbf2, &["side/rep.lvl"]));
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        assert_eq!(manager.tab, Tab::Installed);
        assert_eq!(manager.shown_rows().len(), 3);
        // Turn on the two replacement packs with Space (a pad's X): they conflict, the later wins.
        let row_of = |m: &ModsManager, id: &str| m.shown_rows().iter().position(|r| r.record.id == id).unwrap();
        manager.row = row_of(&manager, "cobalt-skins");
        manager.key(" ", false);
        manager.row = row_of(&manager, "vesper-sides");
        manager.key(" ", false);
        let conflicts = manager.conflicts_of("cobalt-skins");
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].winner_id, "vesper-sides");
        // Move the winner earlier: Cobalt Skins now wins.
        manager.row = row_of(&manager, "vesper-sides");
        manager.action = 1;
        manager.key("Enter", false);
        assert_eq!(manager.conflicts_of("cobalt-skins")[0].winner_id, "cobalt-skins");
        // Remove asks first; KEEP IT is the default answer and keeps it.
        manager.row = row_of(&manager, "ember-ridge");
        manager.action = 3;
        manager.key("Enter", false);
        assert!(matches!(manager.sheet, Some(Sheet::Remove { .. })));
        manager.key("Enter", false);
        assert!(manager.is_installed("ember-ridge"));
        manager.action = 3;
        manager.key("Enter", false);
        manager.key("ArrowLeft", false);
        manager.key("Enter", false);
        assert!(!manager.is_installed("ember-ridge"));
        finish_cleanup(&mut manager);
        // Classic only turns every mod off without forgetting them.
        manager.toggle_classic();
        assert!(ctx.classic_only());
        manager.toggle_row(0);
        assert!(manager.status.as_ref().is_some_and(|(_, warn)| *warn));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turning_off_or_removing_a_mod_others_need_names_them() {
        let dir = temp_profile("needed");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut package = record("big-package", "Big Package", GameFamily::Swbf2, &[]);
        package.provides = vec!["base-patch".into()];
        install_record(&ctx, &package);
        let mut era = record("era-pack", "Era Pack", GameFamily::Swbf2, &[]);
        era.requires = vec!["base-patch".into()];
        install_record(&ctx, &era);
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        let row_of = |m: &ModsManager, id: &str| m.shown_rows().iter().position(|r| r.record.id == id).unwrap();
        // Turning on the mod turns on what carries what it needs, before it.
        let era_row = row_of(&manager, "era-pack");
        manager.toggle_row(era_row);
        assert_eq!(manager.status.as_ref().map(|(text, _)| text.as_str()), Some("Era Pack is on, with Big Package, which it needs."));
        let wants = catalogue_entry(r#"{"id":"dune-pack","game":"swbf2","name":"Dune Pack","requires":["base-patch"],"page_url":"https://mods.example.org/dune","file_names":["Dune.7z"]}"#);
        assert!(manager.missing_requirements(&wants).is_empty(), "an installed mod carrying it meets it");
        // Removing what it needs asks with its name.
        manager.ask_remove(row_of(&manager, "big-package"));
        assert!(matches!(&manager.sheet, Some(Sheet::Remove { needed_by, .. }) if *needed_by == ["Era Pack"]), "{:?}", manager.sheet.is_some());
        manager.sheet = None;
        // Turning it off says who needs it.
        let package_row = row_of(&manager, "big-package");
        manager.toggle_row(package_row);
        let (text, warn) = manager.status.clone().unwrap();
        assert!(warn && text.contains("Era Pack needs it"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_toggled_row_stays_under_the_pointer_and_the_pointer_moves_the_highlight() {
        let dir = temp_profile("pointer");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        for (id, name) in [("ember-ridge", "Ember Ridge"), ("cobalt-skins", "Cobalt Skins"), ("vesper-sides", "Vesper Sides")] {
            install_record(&ctx, &record(id, name, GameFamily::Swbf2, &[]));
        }
        let mut manager = ModsManager::new(ctx, [true, true]);
        let ids = |m: &ModsManager| m.shown_rows().iter().map(|r| r.record.id.clone()).collect::<Vec<_>>();
        let before = ids(&manager);
        // Two clicks on the same switch: the same mod both times, on and then off again.
        let at = before.iter().position(|id| id == "vesper-sides").unwrap();
        manager.toggle_row(at);
        assert_eq!(ids(&manager), before, "turning a mod on keeps every row in its place");
        assert!(manager.shown_rows()[at].enabled);
        manager.toggle_row(at);
        assert_eq!(ids(&manager), before);
        assert!(!manager.shown_rows()[at].enabled);
        // The pointer on a control takes the keys' highlight there; on the sheet, only its buttons.
        manager.point(4, 2);
        assert_eq!((manager.zone, manager.footer), (Zone::Footer, 2));
        manager.point(0, 4);
        assert_eq!((manager.zone, manager.tab_cursor), (Zone::Tabs, 4));
        manager.point(1, -1);
        assert_eq!(manager.zone, Zone::Classic);
        manager.point(2, -1);
        assert_eq!(manager.zone, Zone::List);
        // The pointer on a row (or on one of its controls) makes it the row the keys act on.
        manager.point(4, 0);
        manager.point_row(2, 0);
        assert_eq!((manager.zone, manager.row, manager.action), (Zone::List, 2, 0));
        let before = manager.shown_rows()[2].enabled;
        manager.key(" ", false);
        assert_ne!(manager.shown_rows()[2].enabled, before, "Space toggles the row the pointer lit");
        manager.point_row(1, -1);
        assert_eq!((manager.row, manager.action), (1, 0), "the row itself keeps the control the keys had");
        manager.point_row(1, 3);
        assert_eq!(manager.action, 3);
        manager.point_row(9, 0);
        assert_eq!(manager.row, 1, "a row that is not there changes nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remove_sheet_keeps_its_safe_answer_whatever_the_pointer_does() {
        let dir = temp_profile("sheet-safe");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &[]));
        install_record(&ctx, &record("cobalt-skins", "Cobalt Skins", GameFamily::Swbf2, &[]));
        let mut manager = ModsManager::new(ctx, [true, true]);
        // The pointer on a row's remove cross, a click: the sheet asks, KEEP IT lit.
        manager.point_row(0, 3);
        manager.ask_remove(0);
        assert_eq!(manager.sheet_button(), 1);
        // Whatever the pointer reports under the sheet (the zones behind it, the rows, the
        // cards, any zone at all) moves nothing: the sheet is only answered by a click or keys.
        for zone in -1..8 {
            for item in -1..5 {
                manager.point(zone, item);
            }
        }
        manager.point_row(1, 3);
        assert_eq!(manager.sheet_button(), 1);
        assert_eq!(manager.row, 0);
        // Enter takes the safe answer: the mod is kept.
        manager.key("Enter", false);
        assert!(manager.sheet.is_none());
        assert!(manager.is_installed("ember-ridge"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn catalogue_entry(json: &str) -> CatalogueEntry {
        serde_json::from_str(json).unwrap()
    }

    // This client reads the built-in entry of Harrisonfog's package as supported (it says "later"
    // to clients from before catalogue levels); an entry for a later client is coming, needing
    // the update.
    #[test]
    fn an_entry_for_a_later_client_is_coming_and_needs_the_update() {
        let dir = temp_profile("levels");
        let manager = ModsManager::new(ModContext::new(&dir, &dir.join("content")), [true, true]);
        let bundled = manager.ctx.load_cached_catalogue();
        let package = bundled.mods.iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        assert_eq!((entry_coming(package), manager.card_primary_label(package)), (None, "GET IT FROM ITS PAGE"));
        let later = serde_json::json!({"schema": 1, "mods": [{"id": "swbf2-later", "game": "swbf2", "name": "Later",
            "support": "later", "support_note": catalogue::UPDATE_NOTE, "supported_from_level": catalogue::CATALOGUE_LEVEL + 1}]});
        let parsed = catalogue::parse_and_sanitize_catalogue(later.to_string().as_bytes()).unwrap();
        let entry = &parsed.mods[0];
        assert_eq!(entry_coming(entry).as_deref(), Some("the latest Battlefront Eternal update"));
        assert_eq!(manager.card_primary_label(entry), "OPEN ITS PAGE");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn featured_puts_what_plays_today_first_shows_all_entries_and_offers_what_a_mod_needs() {
        let dir = temp_profile("featured");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::new(ctx, [true, true]);
        let pin = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        manager.catalogue = vec![
            catalogue_entry(r#"{"id":"far-reach","game":"swbf2","name":"Far Reach","support":"later","support_note":"an installer folder","page_url":"https://mods.example.org/far"}"#),
            catalogue_entry(r#"{"id":"legacy-mod","game":"swbf2","name":"Legacy Mod Title","featured":false,"name_quoted":true}"#),
            catalogue_entry(r#"{"id":"ember-ridge","game":"swbf2","name":"Ember Ridge","requires":["script-base"],"page_url":"https://mods.example.org/ember","file_names":["Ember.7z"]}"#),
            catalogue_entry(&format!(r#"{{"id":"script-base","game":"swbf2","name":"Script Base","support":"now","download_urls":["https://mods.example.org/base.zip"],"sha256":"{pin}"}}"#)),
            catalogue_entry(r#"{"id":"glass-canyon","game":"swbf1","name":"Glass Canyon"}"#),
        ];
        let ids: Vec<&str> = manager.shown_cards().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["script-base", "legacy-mod", "ember-ridge", "far-reach"], "all catalogue entries appear in Featured, plays today first, coming last");
        assert_eq!(entry_display_name(&manager.catalogue[1]), "Legacy Mod Title", "real title shown directly without added quotes");
        // A coming mod only opens its page; nothing waits for it.
        manager.card_primary(3);
        assert_eq!(manager.open_pages, ["https://mods.example.org/far"]);
        assert!(manager.waiting.is_none());
        // A page mod that needs a one-click mod: both are offered in one step; NOT NOW changes nothing.
        manager.card_primary(2);
        assert!(matches!(&manager.sheet, Some(Sheet::Requires { needs, .. }) if needs[0].id == "script-base"));
        manager.key("Escape", false);
        assert!(manager.sheet.is_none() && manager.waiting.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remaster_names_the_one_zip_before_and_during_the_download_and_on_a_bad_file() {
        let dir = temp_profile("remaster-guide");
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::new(ctx, [true, true]);
        let entry = catalogue::bundled_catalogue().mods.into_iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let file = "BF2_Remaster_Installer_November_Update.zip";
        let check = |text: &str| {
            for expected in ["Battlefront 2 Remaster Installer (NOV 2026)", file, "all three", "Keep it zipped", "ADD A MOD", "Umbara DLC is optional"] {
                assert!(text.contains(expected), "{text}");
            }
        };
        check(&featured_guide(&entry).unwrap());
        assert_eq!(manager.card_primary_label(&entry), "GET IT FROM ITS PAGE");
        manager.catalogue = vec![entry.clone()];
        manager.set_tab(Tab::Featured);
        manager.key(" ", false);
        assert!(manager.card_detail && manager.open_pages.is_empty() && manager.waiting.is_none());
        manager.key(" ", false);
        assert_eq!(manager.open_pages, [entry.page_url.clone().unwrap()]);
        assert!(manager.waiting_for(&entry.id));
        for watch in [None, Some(DownloadWatch::new(dir.clone()))] {
            let watching = watch.is_some();
            manager.waiting = Some(Waiting { entry: entry.clone(), watch, last: std::time::Instant::now() });
            let (_, text) = manager.waiting_text().unwrap();
            check(&text);
            assert_eq!(text.contains("Watching Downloads"), watching);
            manager.sheet = Some(Sheet::JoinWait);
            let (_, join) = manager.waiting_text().unwrap();
            assert!(join.contains(file) && join.to_ascii_lowercase().contains("drop the zip"));
            assert!(!join.contains("ADD A MOD"));
            manager.sheet = None;
        }
        let other = dir.join("Another mod");
        std::fs::create_dir_all(other.join("side")).unwrap();
        std::fs::write(other.join("side/aaa.lvl"), b"ucfb invented").unwrap();
        let source = Source::Path(other.clone());
        let mut looked = inspect_mod(&manager.ctx, source.clone(), None, None, None, &CancelToken::new()).unwrap();
        assert!(looked.catalogue_entry.is_none());
        // A partial download used to ask for separate files and a PREPARE button
        // that does not exist on the confirmation sheet.
        let missing = "Still to add from the mod's page: Part 2: sides. Choose PREPARE to try the parts you already have.";
        assert!(bfe_desktop::mods::is_failure(missing));
        looked.inspection.warnings = vec![missing.into(), "Preparation: example error".into()];
        assert_eq!(package_notes(&looked.inspection.warnings, false).count(), 2);
        looked.catalogue_entry = Some(entry.clone());
        manager.show_confirm(looked);
        let (facts, warnings) = manager.confirm_facts();
        assert!(facts.iter().any(|p| p.warn && p.value.contains(file) && p.value.contains("Part 2: sides")));
        assert!(warnings.iter().any(|w| w == "Preparation: example error"));
        assert!(!warnings.iter().any(|w| w == missing));
        let found = Some(("Another mod".into(), entry_matches_file(&other, &entry)));
        let refusal = inspect_mod(&manager.ctx, source, None, Some(entry.clone()), found, &CancelToken::new()).err().unwrap();
        assert!(refusal.contains(file) && refusal.contains("separately"));
        let bad = dir.join(file);
        std::fs::write(&bad, b"truncated").unwrap();
        let err = inspect_mod(&manager.ctx, Source::Path(bad), None, None, None, &CancelToken::new()).err().unwrap();
        assert!(err.contains(file) && err.contains("ADD A MOD"), "{err}");
        assert!(manager.ctx.list_installed().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remaster_distinguishes_optional_missing_and_mixed_parts_from_a_different_complete_release() {
        let entry = catalogue::bundled_catalogue().mods.into_iter().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let mut parts: Vec<bfe_desktop::mods::ModPart> = serde_json::from_value(serde_json::json!([
            {"part":1,"order":1,"fileName":"maps.bin","kind":"7z","title":"Maps","version":"231126"},
            {"part":2,"order":1,"fileName":"sides.bin","kind":"7z","title":"Sides","version":"231126"},
            {"part":3,"order":1,"fileName":"space.bin","kind":"7z","title":"Space","version":"231126"},
            {"part":5,"order":1,"fileName":"extra.exe","kind":"7z","title":"Extra","listedAs":"Umbara DLC","version":"100326"}
        ])).unwrap();
        let status = |parts: &[_]| package_fact(&entry, parts).unwrap();
        let base = status(&parts[..3]);
        assert!(!base.warn && !base.value.contains("Umbara"));
        let both = status(&parts);
        assert!(!both.warn && both.value.contains("Umbara DLC (optional)"));
        let dlc = status(&parts[3..]);
        assert!(dlc.warn && dlc.value.contains("Missing Part 1: maps and menu, Part 2: sides, Part 3: space"));
        assert!(dlc.value.contains(&entry.file_names[0]));
        parts[3].listed_as = None;
        parts[3].part = 4;
        assert!(!status(&parts).value.contains("Umbara"), "a new fourth part is not the DLC");
        parts[0].version = Some("010526".into());
        let mixed = status(&parts[..2]);
        assert!(mixed.warn && mixed.value.contains("different releases") && mixed.value.contains("Missing Part 3: space"));
        for part in &mut parts[..3] {
            part.version = Some("010526".into());
        }
        let older = status(&parts);
        assert!(older.warn && older.value.contains("010526") && older.value.contains("231126") && !older.value.contains("Missing"));
        // The installers of May 2026 are programs that say no release.
        for part in &mut parts[..3] {
            part.version = None;
        }
        assert!(status(&parts).value.contains("Main parts give no release number."));
    }

    #[test]
    fn a_page_download_is_awaited_and_stopped_from_the_card_or_the_footer() {
        let dir = temp_profile("waiting");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::new(ctx, [true, true]);
        manager.catalogue = vec![catalogue_entry(
            r#"{"id":"ember-ridge","game":"swbf2","name":"Ember Ridge","page_url":"https://mods.example.org/ember","listed_size_bytes":48000000}"#,
        )];
        manager.set_tab(Tab::Featured);
        manager.key(" ", false);
        assert_eq!(manager.open_pages, ["https://mods.example.org/ember"]);
        assert!(manager.waiting_for("ember-ridge"));
        assert_eq!(manager.footer_labels().1, "STOP WAITING");
        assert_eq!(manager.card_primary_label(&manager.catalogue[0].clone()), "STOP WAITING");
        assert!(manager.waiting_text().is_some_and(|(title, _)| title == "WAITING FOR EMBER RIDGE"));
        manager.footer_activate(2);
        assert!(manager.waiting.is_none());
        manager.card_primary(0);
        manager.card_primary(0);
        assert!(manager.waiting.is_none(), "the card's own button stops it too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pad_reaches_every_tab_and_back_by_its_shoulders_and_dpad() {
        let dir = temp_profile("pad");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &[]));
        let mut manager = ModsManager::new(ctx, [true, true]);
        assert_eq!(manager.tab, Tab::Installed);
        manager.key("Tab", false);
        assert_eq!(manager.tab, Tab::Add);
        manager.key("Tab", true);
        manager.key("Tab", true);
        assert_eq!(manager.tab, Tab::Featured);
        manager.key("Tab", false);
        // Up from the list reaches Classic only, then the strip; the strip's last items are the games.
        manager.key("ArrowUp", false);
        assert_eq!(manager.zone, Zone::Classic);
        manager.key("ArrowUp", false);
        assert_eq!(manager.zone, Zone::Tabs);
        for _ in 0..4 {
            manager.key("ArrowRight", false);
        }
        assert_eq!(manager.tab, Tab::Installed, "moving along the strip changes nothing");
        manager.key("Enter", false);
        assert_eq!(manager.game, GameFamily::Swbf1);
        manager.key("ArrowLeft", false);
        manager.key("Enter", false);
        assert_eq!(manager.game, GameFamily::Swbf2);
        manager.key("ArrowDown", false);
        manager.key("ArrowDown", false);
        manager.key("ArrowDown", false);
        assert_eq!(manager.zone, Zone::Footer);
        assert_eq!(manager.key("Enter", false), Outcome::Leave);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unsupported_patch_installer_points_to_the_verified_zip() {
        let dir = temp_profile("legacy-patch");
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let path = dir.join("SWBF2-v1.3patch-r130.EXE");
        std::fs::write(&path, b"placeholder").unwrap();
        let err = inspect_mod(&ctx, Source::Path(path), None, None, None, &CancelToken::new()).err().unwrap();
        assert!(err.contains("FEATURED") && err.contains("INSTALL") && err.contains("ZIP"), "{err}");
        let patch = ctx.load_cached_catalogue().mods.into_iter().find(|e| e.id == "swbf2-unofficial-v13-patch").unwrap();
        assert!(patch.is_one_click() && patch.download_urls[0].ends_with(".zip"));
        assert!(ctx.list_installed().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_catalogue_download_checks_its_own_game_before_offering_install() {
        let dir = temp_profile("catalogue-game");
        let mut ctx = ModContext::new(&dir, &dir.join("content"));
        ctx.prepared = Some([true, false]);
        let path = dir.join("neutral");
        std::fs::create_dir_all(path.join("side")).unwrap();
        std::fs::write(path.join("side/aaa.lvl"), b"ucfb invented").unwrap();
        let entry = catalogue_entry(r#"{"id":"pack","game":"swbf2","name":"Pack"}"#);
        let looked = inspect_mod(&ctx, Source::Path(path), None, Some(entry), None, &CancelToken::new()).unwrap();
        let mut manager = ModsManager::new(ctx, [true, false]);
        manager.show_confirm(looked);
        assert!(matches!(manager.sheet, Some(Sheet::Message { ref eyebrow, .. }) if eyebrow == "PREPARE THE GAME FIRST"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_prepare_of_an_installed_mod_says_that_the_mod_stays() {
        let dir = temp_profile("prepare-stopped");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &[]));
        let mut manager = ModsManager::new(ctx, [true, true]);
        for (prepares, says) in [(Some("ember-ridge".to_string()), "The mod stays installed"), (None, "nothing was installed")] {
            manager.sheet = Some(Sheet::Progress(Progress::new("PREPARING".into(), "Ember Ridge".into(), false)));
            let (_tx, rx) = mpsc::channel();
            manager.job = Some(Job { rx, cancel: CancelToken::new(), catalogue_id: None, prepares });
            manager.job_event(JobEvent::Installed(Err("The add-on scripts have no game data to prepare.".into())));
            assert!(matches!(manager.sheet, Some(Sheet::Progress(ref p)) if p.outcome.as_ref().is_some_and(|o| o.as_ref().is_err_and(|text| text.contains(says)))));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_install_stopped_while_it_is_prepared_stays_on_and_says_how_to_continue() {
        let dir = temp_profile("install-stopped");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut manager = ModsManager::new(ctx, [true, true]);
        let mut progress = Progress::new("INSTALLING".into(), "Ember Ridge".into(), false);
        progress.current = progress.steps.iter().position(|s| *s == "PREPARE").unwrap();
        manager.sheet = Some(Sheet::Progress(progress));
        manager.sheet_choose(0);
        assert!(matches!(&manager.sheet, Some(Sheet::Progress(p)) if p.detail.contains("so far is kept")));
        install_record(&manager.ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &["side/rep.lvl"]));
        manager.job_event(JobEvent::Installed(Err(CANCELLED_MSG.into())));
        let says = manager.status.clone().unwrap().0;
        assert_eq!(says, "Stopped. Ember Ridge is installed and what is prepared so far is kept. Choose PREPARE on the Installed tab to continue.");
        assert!(manager.sheet.is_none() && manager.installed[0].enabled);
        assert_eq!((manager.tab, manager.footer_labels().1), (Tab::Installed, "PREPARE"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_an_update_after_unpacking_offers_to_continue_and_preserves_off() {
        let dir = temp_profile("update-stopped");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut updated = record("ridge", "Ridge", GameFamily::Swbf1, &["side/rep.lvl"]);
        install_record(&ctx, &updated);
        let mut manager = ModsManager::new(ctx, [true, true]);
        updated.version = "2.0".into();
        updated.prepared_stale = true;
        install_record(&manager.ctx, &updated);
        manager.sheet = Some(Sheet::Progress(Progress::new("INSTALLING".into(), "Ridge".into(), false)));
        let mut report = ModInstallProgress::online_check("ridge", 0, 1);
        report.phase = ModInstallPhase::Preparing;
        manager.job_event(JobEvent::Progress(report));
        manager.job_event(JobEvent::Installed(Err(CANCELLED_MSG.into())));
        assert!(manager.status.as_ref().unwrap().0.contains("Choose PREPARE"));
        assert!(!manager.installed[0].enabled);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_player_sees_what_a_mod_needs_before_it_starts() {
        let dir = temp_profile("needs");
        let mut ctx = ModContext::new(&dir, &dir.join("content"));
        ctx.toolchain = repair_context(&dir).toolchain;
        let source = ctx.mods_dir.join("ember-ridge/source/data/_lvl_pc/sound");
        std::fs::create_dir_all(&source).unwrap();
        // An empty file of 20 GB takes no room, except on Windows, where a build machine cannot hold it.
        let (gb, prepares, installs) = if cfg!(windows) {
            (1, "About 1.3 GB of free disk space and 5 to 10 minutes.", "About 2.3 GB of free disk space and 5 to 10 minutes.")
        } else {
            (20, "About 26.0 GB of free disk space and 1 to 3 hours.", "About 46.0 GB of free disk space and 1 to 3 hours.")
        };
        std::fs::File::create(source.join("rep.lvl")).unwrap().set_len(gb << 30).unwrap();
        install_record(&ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &["sound/rep.lvl"]));
        let inspection = ctx.inspect_source(&ctx.mods_dir.join("ember-ridge/source")).unwrap();
        let mut manager = ModsManager::new(ctx, [true, true]);
        let shown = manager.prepare_needs(&manager.installed[0]).unwrap();
        assert_eq!(shown, format!("{prepares} You can stop and continue later."));
        manager.sheet = Some(Sheet::Confirm {
            source: Source::Path(dir.clone()), inspection: Box::new(inspection), meta: None, catalogue_entry: None, found: None,
            choose_game: false, button: 0,
        });
        let facts = manager.confirm_facts().0;
        let needs = facts.iter().find(|f| f.label == "NEEDS").unwrap();
        assert!(needs.value.starts_with(installs), "{}", needs.value);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_partial_install_names_the_loss_on_the_finished_sheet() {
        partial_install_detail("1 map was left out. See NOTES.");
        crate::app::text_language::in_german(|| {
            partial_install_detail("1 Karte wurde ausgelassen. Siehe HINWEISE.");
        });
    }

    fn partial_install_detail(expected: &str) {
        let dir = temp_profile("partial-install");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut pack = record("ridge", "Ridge", GameFamily::Swbf2, &[]);
        pack.problems = vec!["Missing optional sound".into(), "Map left out: lake. Missing lake.lvl".into()];
        install_record(&ctx, &pack);
        let mut manager = ModsManager::new(ctx, [true, true]);
        let installed = manager.installed[0].clone();
        manager.sheet = Some(Sheet::Progress(Progress::new("INSTALLING".into(), "Ridge".into(), false)));
        manager.job_event(JobEvent::Installed(Ok(Box::new(installed))));
        let Some(Sheet::Progress(progress)) = &manager.sheet else { panic!("finished install") };
        assert_eq!(progress.title, crate::app::text_language::caption("INSTALLED"));
        assert!(progress.detail.ends_with(expected), "{}", progress.detail);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_later_package_part_keeps_a_disabled_mod_off() {
        let dir = temp_profile("part-update");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("ember-ridge", "Ember Ridge", GameFamily::Swbf2, &[]));
        let mut manager = ModsManager::new(ctx, [true, true]);
        let installed = manager.installed[0].clone();
        assert!(!installed.enabled);
        manager.sheet = Some(Sheet::Progress(Progress::new("INSTALLING".into(), "Ember Ridge".into(), false)));
        manager.job_event(JobEvent::Installed(Ok(Box::new(installed))));
        assert!(!manager.installed[0].enabled);
        assert!(matches!(manager.sheet, Some(Sheet::Progress(ref p)) if p.detail.contains("installed and off")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_a_dependency_download_or_losing_its_worker_cancels_the_followup() {
        let dir = temp_profile("stopped-download");
        let mut manager = ModsManager::new(ModContext::new(&dir, &dir.join("content")), [true, true]);
        let entry = catalogue_entry(r#"{"id":"pack","game":"swbf2","name":"Pack"}"#);
        let base = catalogue_entry(r#"{"id":"base","game":"swbf2","name":"Base"}"#);
        manager.then = Some(entry.clone());
        manager.waiting = Some(Waiting { entry: base, watch: None, last: std::time::Instant::now() });
        manager.stop_waiting();
        assert!(manager.then.is_none());
        manager.then = Some(entry);
        let (tx, rx) = mpsc::channel();
        manager.job = Some(Job { rx, cancel: CancelToken::new(), catalogue_id: None, prepares: None });
        drop(tx);
        manager.poll();
        assert!(manager.then.is_none() && manager.job.is_none());
        assert!(matches!(manager.sheet, Some(Sheet::Message { error: true, .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downloads_watch_uses_engine_match_downloads_once_file_size_holds_still() {
        let dir = temp_profile("watch-real");
        let dl = dir.join("downloads");
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::write(dl.join("already-here.zip"), b"old").unwrap();
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let entry = catalogue_entry(
            r#"{"id":"ember-ridge","game":"swbf2","name":"Ember Ridge","file_names":["Ember_Ridge_v2.7z"],"listed_size_bytes":1000}"#,
        );
        let mut watch = DownloadWatch::new(dl.clone());
        assert_eq!(watch.scan(&ctx, &entry), None, "existing files never count");
        std::fs::write(dl.join("Ember_Ridge_v2.7z.part"), b"partial").unwrap();
        std::fs::write(dl.join("unrelated.EXE"), b"other download").unwrap();
        assert_eq!(watch.scan(&ctx, &entry), None);
        assert_eq!(watch.scan(&ctx, &entry), None, "a different download cannot claim the mod's identity");
        std::fs::write(dl.join("Ember_Ridge_v2.7z"), vec![0u8; 995]).unwrap();
        assert_eq!(watch.scan(&ctx, &entry), None, "waits until size holds still");
        assert_eq!(watch.scan(&ctx, &entry), Some(dl.join("Ember_Ridge_v2.7z")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn join_gate_auto_gets_only_catalogue_verified_mods_and_offers_page_only_for_unverified() {
        let dir = temp_profile("join-real");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let pin = "a".repeat(64);
        let other = "b".repeat(64);
        let cache = ctx.mods_dir.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("catalogue.json"),
            format!(
                r#"{{"schema":1,"updated_at":"2099-01-01T00:00:00Z","mods":[{{"id":"ember-ridge","game":"swbf1","name":"Ember Ridge","authors":["Invented Author"],"download_urls":["https://mods.example.org/ember.zip"],"sha256":"{pin}","size_bytes":4096}}]}}"#
            ),
        )
        .unwrap();
        let verified_server = vec![bfe_online::ServerModInfo {
            id: "ember-ridge".into(),
            name: "Ember Ridge".into(),
            version: "1.0".into(),
            authors: vec!["Invented Author".into()],
            content_hash: pin.clone(),
            size_bytes: 4096.0,
            source_url: Some("https://mods.example.org/ember.zip".into()),
            maps: vec!["em1".into()],
            page_url: None,
            replaces: false,
            same_play: Vec::new(),
            files_hash: None,
            choices: Default::default(),
            game: None,
        }];
        let plan = ctx.effective_session_mods(GameFamily::Swbf1, &verified_server, true).unwrap();
        let launch = bfe_shell::screens::MultiplayerLaunch {
            kind: bfe_shell::screens::MultiplayerKind::Lan,
            server_id: "srv-1".into(),
            family: GameFamily::Swbf1,
            map: "em1".into(),
            side: "rep".into(),
            era: "cw".into(),
            mode: "conquest".into(),
            address: Some("127.0.0.1".into()),
            port: Some(18471),
            relay_always: false,
            fallbacks: Vec::new(),
            player_name: "BENCH".into(),
            refused: None,
            password: None,
            spectate: false,
        };
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        manager.open_join(JoinGate { launch: launch.clone(), server: "Test".into(), plan });
        assert!(manager.join_gettable(), "verified one-click catalogue mod is gettable");
        assert!(manager.join_openable_pages().is_empty());

        let unverified_server = vec![bfe_online::ServerModInfo {
            id: "unknown-mod".into(),
            name: "Unknown Mod".into(),
            version: "1.0".into(),
            authors: vec!["Invented Author".into()],
            content_hash: other,
            size_bytes: 1024.0,
            source_url: Some("https://mods.example.org/unknown".into()),
            maps: vec!["un1".into()],
            page_url: None,
            replaces: false,
            same_play: Vec::new(),
            files_hash: None,
            choices: Default::default(),
            game: None,
        }];
        let plan = ctx.effective_session_mods(GameFamily::Swbf1, &unverified_server, true).unwrap();
        manager.open_join(JoinGate { launch, server: "Test".into(), plan });
        assert!(!manager.join_gettable(), "unverified mod is never auto-downloaded");
        assert_eq!(manager.join_openable_pages(), ["https://mods.example.org/unknown"]);
        manager.sheet_choose(0);
        assert_eq!(manager.open_pages, ["https://mods.example.org/unknown"]);
        assert!(manager.join.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_join_waits_for_a_page_only_mods_download_and_stop_gives_it_up() {
        let dir = temp_profile("join-page");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let pin = "c".repeat(64);
        let cache = ctx.mods_dir.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("catalogue.json"),
            format!(
                r#"{{"schema":1,"updated_at":"2099-01-01T00:00:00Z","mods":[{{"id":"far-reach","game":"swbf1","name":"Far Reach","authors":["Invented Author"],"page_url":"https://mods.example.org/far","file_names":["Far_Reach.7z"],"sha256":"{pin}","size_bytes":4096}}]}}"#
            ),
        )
        .unwrap();
        let server = vec![bfe_online::ServerModInfo {
            id: "far-reach".into(),
            name: "Far Reach".into(),
            version: "1.0".into(),
            authors: vec!["Invented Author".into()],
            content_hash: pin,
            size_bytes: 4096.0,
            source_url: None,
            maps: vec!["fr1".into()],
            page_url: Some("https://mods.example.org/far".into()),
            replaces: false,
            same_play: Vec::new(),
            files_hash: None,
            choices: Default::default(),
            game: None,
        }];
        let plan = ctx.effective_session_mods(GameFamily::Swbf1, &server, true).unwrap();
        let launch = bfe_shell::screens::MultiplayerLaunch {
            kind: bfe_shell::screens::MultiplayerKind::Lan,
            server_id: "srv-2".into(),
            family: GameFamily::Swbf1,
            map: "fr1".into(),
            side: "rep".into(),
            era: "cw".into(),
            mode: "conquest".into(),
            address: Some("127.0.0.1".into()),
            port: Some(18472),
            relay_always: false,
            fallbacks: Vec::new(),
            player_name: "BENCH".into(),
            refused: None,
            password: None,
            spectate: false,
        };
        let mut manager = ModsManager::new(ctx, [true, true]);
        manager.open_join(JoinGate { launch, server: "Test".into(), plan });
        assert!(!manager.join_gettable() && manager.join_page_download().is_some());
        manager.sheet_choose(0);
        assert!(manager.join.is_some() && manager.waiting_for("far-reach"), "the join waits for its download");
        assert_eq!(manager.open_pages, ["https://mods.example.org/far"]);
        assert!(matches!(manager.sheet, Some(Sheet::JoinWait)));
        manager.sheet_choose(0);
        assert!(manager.join.is_none() && !manager.waiting_for("far-reach"), "STOP gives up the join");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playable_previous_2004_maps_offer_an_update_without_claiming_a_fresh_install() {
        let dir = temp_profile("older-map");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut old = record("cove", "Cove", GameFamily::Swbf1, &[]);
        old.addon_dirs = vec!["COV".into()];
        let generation = ctx.current_generation(GameFamily::Swbf1) - 1;
        old.prepared_generation = Some(generation);
        install_record(&ctx, &old);
        let build = old.prepared_dir(&ctx.mods_dir, generation);
        std::fs::create_dir_all(&build).unwrap();
        let mut manager = ModsManager::new(ctx, [true, false]);
        manager.set_game(GameFamily::Swbf1);
        assert!(manager.shown_rows()[0].can_refresh_2004());
        assert_eq!(manager.footer_labels().1, "PREPARE AGAIN");
        assert!(build.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both games prepared, with an empty game folder: every preparation starts and stops.
    fn repair_context(dir: &Path) -> ModContext {
        let mut ctx = ModContext::new(dir, &dir.join("content"));
        ctx.prepared = Some([true, true]);
        ctx.toolchain = Some(bfe_desktop::prepare::ToolchainOptions {
            packaged: true,
            resources_path: Some(dir.join("res")),
            project_root: dir.join("res"),
            platform: "linux".into(),
            arch: "x64".into(),
        });
        let game = dir.join("game");
        std::fs::create_dir_all(&game).unwrap();
        ctx.game_dirs.insert(GameFamily::Swbf2, game);
        ctx
    }

    /// A 2005 mod prepared by an earlier version, on.
    fn install_outdated(ctx: &ModContext, id: &str, name: &str) {
        let mut old = record(id, name, GameFamily::Swbf2, &["side/all.lvl"]);
        old.installed_at = Some("2026-12-20".into());
        old.prepared_generation = Some(bfe_content::mods::SWBF2_LAYOUT_GENERATION - 1);
        install_record(ctx, &old);
        ctx.set_enabled(id, true).unwrap();
    }

    fn preparing(manager: &ModsManager) -> Option<String> {
        manager.job.as_ref().and_then(|job| job.prepares.clone())
    }

    fn finish(manager: &mut ModsManager) {
        while manager.preparing() {
            manager.poll();
            std::thread::yield_now();
        }
    }

    #[test]
    fn mods_to_repair_are_prepared_one_after_the_other_and_once_a_start() {
        let dir = temp_profile("repairs");
        let ctx = repair_context(&dir);
        install_record(&ctx, &record("good-sides", "Good Sides", GameFamily::Swbf2, &["side/all.lvl"]));
        for id in ["cobalt-sides", "umber-sides"] {
            install_outdated(&ctx, id, id);
        }
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        manager.prepare_what_needs_it();
        assert_eq!(manager.repairs, ["cobalt-sides", "umber-sides"]);
        manager.sheet = Some(Sheet::Message { eyebrow: String::new(), title: String::new(), text: String::new(), error: false });
        manager.poll();
        assert!(!manager.preparing(), "an open sheet comes first");
        manager.sheet = None;
        manager.poll();
        assert!(manager.preparing());
        assert_eq!(preparing(&manager).as_deref(), Some("cobalt-sides"));
        // The game's folder is empty here: it stops, says so, and the next one follows its answer.
        finish(&mut manager);
        assert!(matches!(&manager.sheet, Some(Sheet::Progress(p)) if matches!(p.outcome, Some(Err(_)))));
        manager.poll();
        assert_eq!(manager.repairs, ["umber-sides"]);
        manager.sheet_choose(0);
        manager.poll();
        assert_eq!(preparing(&manager).as_deref(), Some("umber-sides"));
        finish(&mut manager);
        manager.sheet_choose(0);

        let mut again = ModsManager::new(ctx, [true, true]);
        again.prepare_what_needs_it();
        again.poll();
        assert!(!again.preparing() && again.sheet.is_none() && again.repairs.is_empty(), "each is tried once a start");
        // CANCEL stops the others of this visit too.
        again.prepare_what_needs_it();
        assert!(!again.repairs.is_empty());
        again.start_prepare("cobalt-sides".into(), "Cobalt".into());
        again.sheet_choose(0);
        assert!(again.repairs.is_empty());
        drop(again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classic_only_stops_the_mods_still_to_prepare() {
        let dir = temp_profile("repairs-classic");
        let ctx = repair_context(&dir);
        for id in ["cobalt-sides", "umber-sides"] {
            install_outdated(&ctx, id, id);
        }
        let mut manager = ModsManager::new(ctx, [true, true]);
        manager.prepare_what_needs_it();
        manager.poll();
        finish(&mut manager);
        assert_eq!(manager.repairs, ["umber-sides"]);
        manager.toggle_classic();
        assert!(manager.classic_only && manager.repairs.is_empty());
        manager.sheet_choose(0);
        manager.repairs = vec!["umber-sides".into()];
        manager.poll();
        assert!(!manager.preparing() && manager.repairs.is_empty(), "nothing plays, so nothing is prepared");
        manager.toggle_classic();
        manager.poll();
        assert_eq!(preparing(&manager).as_deref(), Some("umber-sides"));
        finish(&mut manager);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mod_whose_install_fails_while_it_waits_is_not_prepared_again() {
        let dir = temp_profile("repairs-install");
        let ctx = repair_context(&dir);
        for id in ["cobalt-sides", "umber-sides"] {
            install_outdated(&ctx, id, id);
        }
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        manager.set_game(GameFamily::Swbf1);
        manager.prepare_what_needs_it();
        manager.set_tab(Tab::Add);
        // The player's own archive updates the first one, and its preparation fails.
        let mut failed = ctx.list_installed().unwrap().into_iter().find(|m| m.record.id == "cobalt-sides").unwrap().record;
        failed.problems.push("Preparation: the tools stopped".into());
        install_record(&ctx, &failed);
        manager.sheet = Some(Sheet::Progress(Progress::new(String::new(), String::new(), false)));
        manager.job_event(JobEvent::Installed(Err("the tools stopped".into())));
        manager.sheet_choose(0);
        manager.poll();
        assert_eq!(preparing(&manager).as_deref(), Some("umber-sides"), "the failed one waits for the player");
        assert!(manager.tab == Tab::Installed && manager.zone == Zone::List && manager.game == GameFamily::Swbf2);
        assert_eq!(manager.shown_rows()[manager.row].record.id, "umber-sides");
        finish(&mut manager);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_outdated_mod_says_why_it_is_prepared_and_can_be_cancelled_and_turned_off() {
        let dir = temp_profile("outdated");
        let ctx = repair_context(&dir);
        install_record(&ctx, &record("good-sides", "Good Sides", GameFamily::Swbf2, &["side/rep.lvl"]));
        ctx.set_enabled("good-sides", true).unwrap();
        install_outdated(&ctx, "old-patch", "Old Patch");
        let mut manager = ModsManager::new(ctx, [true, true]);
        manager.set_game(GameFamily::Swbf1);
        manager.prepare_what_needs_it();
        manager.poll();
        let why = |manager: &ModsManager| match &manager.sheet {
            Some(Sheet::Progress(p)) => p.why.clone(),
            _ => panic!("no preparation"),
        };
        assert_eq!(why(&manager), "This mod was prepared by an earlier version and needs to be prepared again. \
            Your other Battlefront II mods wait for it.");
        // CANCEL, then the worker's answer.
        manager.sheet_choose(0);
        let (_tx, rx) = mpsc::channel();
        manager.job = Some(Job { rx, cancel: CancelToken::new(), catalogue_id: None, prepares: Some("old-patch".into()) });
        manager.job_event(JobEvent::Installed(Err(CANCELLED_MSG.into())));
        manager.poll();
        assert!(manager.sheet.is_none() && manager.job.is_none(), "nothing starts again by itself");
        assert!(manager.status.as_ref().is_some_and(|(text, _)| text.contains("Old Patch still needs preparing") && text.contains("turn it off")));
        assert_eq!(manager.shown_rows()[manager.row].record.id, "old-patch");
        manager.toggle_row(manager.row);
        let on: Vec<&str> = manager.installed.iter().filter(|m| m.enabled).map(|m| m.record.id.as_str()).collect();
        assert_eq!(on, ["good-sides"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preparable_replacement_mods_offer_prepare_while_menu_only_and_prepared_do_not() {
        let dir = temp_profile("prep-repl");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        install_record(&ctx, &record("cobalt-sides", "Cobalt Sides", GameFamily::Swbf2, &["side/rep.lvl"]));
        install_record(&ctx, &record("menu-skin", "Menu Skin", GameFamily::Swbf2, &["inshell.lvl"]));
        install_record(&ctx, &record("new-missions", "New Missions", GameFamily::Swbf2, &["shell.lvl"]));
        let mut ready = record("ready-sides", "Ready Sides", GameFamily::Swbf2, &["side/cis.lvl"]);
        let generation = ctx.current_generation(GameFamily::Swbf2);
        ready.prepared_generation = Some(generation);
        install_record(&ctx, &ready);
        let mut old = record("old-sides", "Old Sides", GameFamily::Swbf2, &["side/all.lvl"]);
        old.installed_at = Some("2026-12-19".into());
        old.prepared_generation = Some(bfe_content::mods::SWBF2_LAYOUT_GENERATION - 1);
        install_record(&ctx, &old);
        std::fs::create_dir_all(ctx.mods_dir.join("ready-sides").join("prepared").join(generation.to_string())).unwrap();

        let mut manager = ModsManager::new(ctx, [true, true]);
        assert_eq!(manager.tab, Tab::Installed);
        let row_of = |m: &ModsManager, id: &str| m.shown_rows().iter().position(|r| r.record.id == id).unwrap();

        manager.row = row_of(&manager, "old-sides");
        assert!(manager.selected_needs_prepare());
        assert_eq!(manager.footer_labels().1, "PREPARE AGAIN");

        manager.row = row_of(&manager, "cobalt-sides");
        assert!(manager.selected_needs_prepare());
        assert_eq!(manager.footer_labels().1, "PREPARE");

        manager.row = row_of(&manager, "new-missions");
        assert!(manager.selected_needs_prepare());
        assert_eq!(manager.footer_labels().1, "PREPARE");

        manager.row = row_of(&manager, "menu-skin");
        assert!(!manager.selected_needs_prepare());
        assert_eq!(manager.footer_labels().1, "");

        manager.row = row_of(&manager, "ready-sides");
        assert!(!manager.selected_needs_prepare());
        let source = manager.ctx.mods_dir.join("ready-sides/source");
        std::fs::create_dir_all(&source).unwrap();
        assert_eq!(manager.footer_labels().1, "PREPARE AGAIN");
        std::fs::remove_dir_all(source).unwrap();
        assert_eq!(manager.footer_labels().1, "");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checking_missions_shows_progress_after_the_tool_has_finished() {
        let mut progress = Progress::new("PREPARE".into(), "Example".into(), false);
        progress.apply(&ModInstallProgress::online_check("example", 0, 4));
        assert!(progress.indeterminate);
        progress.apply(&ModInstallProgress::online_check("example", 1, 4));
        assert!(!progress.indeterminate);
        assert_eq!(progress.fraction, 0.25);
        assert!(progress.detail.contains("1 of 4 missions"));
        assert_eq!(progress.steps[progress.current], "PREPARE");
    }

    #[test]
    fn mixed_main_parts_require_matching_files_but_partial_downloads_can_prepare() {
        let dir = temp_profile("mixed-releases");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut pack = record("mixed", "Mixed", GameFamily::Swbf2, &["side/rep.lvl"]);
        pack.package_parts = vec!["Maps".into(), "Sides".into(), "Space".into()];
        pack.parts = serde_json::from_value(serde_json::json!([
            {"part":1,"order":1,"fileName":"maps.bin","kind":"7z","title":"Maps","version":"123"},
            {"part":2,"order":1,"fileName":"sides.bin","kind":"7z","title":"Sides","version":"456"}
        ])).unwrap();
        install_record(&ctx, &pack);
        let mut manager = ModsManager::new(ctx, [true, true]);
        assert_eq!(manager.footer_labels(), ("ADD A MOD", ""));
        manager.prepare_selected();
        assert!(manager.job.is_none());
        assert!(manager.status.as_ref().is_some_and(|(message, _)| message.contains("different releases")));
        pack.parts[1].version = Some("123".into());
        install_record(&manager.ctx, &pack);
        manager.reload();
        assert_eq!(manager.footer_labels().1, "PREPARE");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_waiting_update_shows_and_sets_the_options_of_its_kept_files() {
        use bfe_desktop::mods::{KeptPrepared, ModOptionChoice, ModOptionGroup};

        let dir = temp_profile("kept-options");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let choice = |id: &str| ModOptionChoice {
            id: id.into(),
            label: id.into(),
            description: String::new(),
            files: Vec::new(),
            prepared_overlay: None,
            omit_prepared: Vec::new(),
            restore_stock_banks: Vec::new(),
            conditional_overlays: Vec::new(),
        };
        let group = |id: &str, label: &str| ModOptionGroup {
            generated: false,
            id: id.into(),
            label: label.into(),
            section: "Audio".into(),
            description: String::new(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "on".into(),
            choices: vec![choice("on"), choice("off")],
        };
        let mut rec = record("wait-pack", "Wait Pack", GameFamily::Swbf2, &["sound/common.bnk"]);
        // The update offers a new option; the kept files that play offer theirs.
        rec.options = vec![group("new-sound", "New sound")];
        rec.prepared_stale = true;
        rec.kept_prepared = Some(KeptPrepared {
            replaces: rec.replaces.clone(),
            options: vec![group("old-sound", "Old sound")],
            ..KeptPrepared::default()
        });
        install_record(&ctx, &rec);
        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        let (rows, _) = manager.selected_option_rows();
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Old sound"]);
        for _ in 0..5 {
            manager.key("ArrowRight", false);
        }
        assert_eq!(ctx.mod_options("wait-pack").unwrap().get("old-sound").map(String::as_str), Some("off"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detail_options_step_persist_gate_dependencies_reset_and_respect_classic_only() {
        use bfe_desktop::mods::{ModOptionChoice, ModOptionGroup};

        let dir = temp_profile("detail-options");
        let ctx = ModContext::new(&dir, &dir.join("content"));
        let mut rec = record("aurora-pack", "Aurora Pack", GameFamily::Swbf2, &["sound/common.bnk"]);
        let opt_choice = |id: &str, label: &str| ModOptionChoice {
            id: id.into(),
            label: label.into(),
            description: String::new(),
            files: Vec::new(),
            prepared_overlay: None,
            omit_prepared: Vec::new(),
            restore_stock_banks: Vec::new(),
            conditional_overlays: Vec::new(),
        };
        rec.options = vec![
            ModOptionGroup {
                generated: false,
                id: "sound-effects".into(),
                label: "Sound effects".into(),
                section: "Audio".into(),
                description: "Choose mod or original sounds.".into(),
                scope: ModOptionScope::PlayerChoice,
                requires_option: None,
                default: "mod-pack".into(),
                choices: vec![
                    opt_choice("mod-pack", "Mod pack"),
                    opt_choice("original", "Original 2005"),
                ],
            },
            ModOptionGroup {
                generated: false,
                id: "extra-script".into(),
                label: "Extra script".into(),
                section: "Scripts".into(),
                description: "Optional battle script.".into(),
                scope: ModOptionScope::ServerChoice,
                requires_option: None,
                default: "on".into(),
                choices: vec![opt_choice("on", "On"), opt_choice("off", "Off")],
            },
            ModOptionGroup {
                generated: false,
                id: "unit-skin".into(),
                label: "Trooper skin".into(),
                section: "Skins".into(),
                description: "Visual trooper appearance.".into(),
                scope: ModOptionScope::PlayerChoice,
                requires_option: Some(("extra-script".into(), "on".into())),
                default: "auto".into(),
                choices: vec![
                    opt_choice("auto", "Auto by map"),
                    opt_choice("cobalt", "Cobalt"),
                ],
            },
        ];
        install_record(&ctx, &rec);

        let mut manager = ModsManager::new(ctx.clone(), [true, true]);
        assert_eq!(manager.zone, Zone::List);
        let (rows, can_reset) = manager.selected_option_rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].section, "AUDIO");
        assert_eq!(rows[0].value, "Mod pack");
        assert!(!can_reset);

        // ArrowRight past row action 3 enters Zone::Detail on option 0.
        for _ in 0..4 {
            manager.key("ArrowRight", false);
        }
        assert_eq!((manager.zone, manager.detail_cursor), (Zone::Detail, 0));

        // Step sound-effects to Original 2005 and verify persistence.
        manager.key("ArrowRight", false);
        assert_eq!(
            ctx.mod_options("aurora-pack").unwrap().get("sound-effects").map(String::as_str),
            Some("original")
        );
        let (rows, can_reset) = manager.selected_option_rows();
        assert_eq!(rows[0].value, "Original 2005");
        assert!(rows[0].changed);
        assert!(can_reset);

        // Turn extra-script off -> dependent unit-skin becomes disabled and refuses stepping.
        manager.key("ArrowDown", false);
        assert_eq!(manager.detail_cursor, 1);
        manager.key("Enter", false);
        let (rows, _) = manager.selected_option_rows();
        assert_eq!(rows[1].value, "Off");
        assert!(rows[2].disabled, "dependent skin dimmed when script is off");
        manager.key("ArrowDown", false);
        manager.key("ArrowRight", false);
        assert_eq!(
            ctx.mod_options("aurora-pack").unwrap().get("unit-skin").map(String::as_str),
            Some("auto"),
            "disabled dependent option does not change"
        );

        // ArrowDown reaches Reset Defaults (index 3), Enter resets all options!
        manager.key("ArrowDown", false);
        assert_eq!(manager.detail_cursor, 3);
        manager.key("Enter", false);
        let (rows, can_reset) = manager.selected_option_rows();
        assert_eq!(rows[0].value, "Mod pack");
        assert_eq!(rows[1].value, "On");
        assert!(!rows[2].disabled);
        assert!(!can_reset);

        // Mouse hover highlights detail option; Escape backs out to List, second Escape leaves.
        manager.point(5, 2);
        assert_eq!((manager.zone, manager.detail_cursor), (Zone::Detail, 2));
        assert_eq!(manager.key("Escape", false), Outcome::Stay);
        assert_eq!(manager.zone, Zone::List);
        assert_eq!(manager.key("Escape", false), Outcome::Leave);

        // Classic only disables all option rows and blocks stepping.
        manager.toggle_classic();
        let (rows, can_reset) = manager.selected_option_rows();
        assert!(rows.iter().all(|r| r.disabled));
        assert!(!can_reset);
        manager.step_mod_option(0, 1);
        assert_eq!(
            ctx.mod_options("aurora-pack").unwrap().get("sound-effects").map(String::as_str),
            Some("mod-pack")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_can_reuse_a_detected_option_id_and_its_words() {
        crate::app::text_language::in_german(|| {
            use bfe_desktop::mods::options::{detect_mod_options, OPTIONS_MANIFEST};
            let dir = temp_profile("option-manifest");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(OPTIONS_MANIFEST), br#"[{
                "id":"hero-voice-over", "label":"Hero voice-over", "generated":true,
                "default":"on", "choices":[{"id":"on","label":"On"}]
            }]"#).unwrap();
            let groups = detect_mod_options(&dir, GameFamily::Swbf2).unwrap();
            let group = &groups[0];
            assert_eq!(option_label(group), "Hero voice-over");
            assert_eq!(option_text(group, &group.choices[0].label), "On");
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn only_options_of_this_program_are_translated() {
        crate::app::text_language::in_german(|| {
            use bfe_desktop::mods::ModOptionChoice;
            let authored = "Archive is truncated. Keep it zipped.";
            let group = |id: &str, label: &str, section: &str, description: &str, value: &str| ModOptionGroup {
                generated: true,
                id: id.into(),
                label: label.into(),
                section: section.into(),
                description: description.into(),
                scope: ModOptionScope::ServerChoice,
                requires_option: None,
                default: "a".into(),
                choices: vec![ModOptionChoice {
                    id: "a".into(),
                    label: value.into(),
                    description: String::new(),
                    files: Vec::new(),
                    prepared_overlay: None,
                    omit_prepared: Vec::new(),
                    restore_stock_banks: Vec::new(),
                    conditional_overlays: Vec::new(),
                }],
            };
            let dir = temp_profile("option-words");
            let ctx = ModContext::new(&dir, &dir.join("content"));
            let mut rec = record("word-pack", "Word Pack", GameFamily::Swbf2, &["sound/common.bnk"]);
            rec.options = vec![
                group("battles", "SPACE", "Audio", authored, "Original 2005"),
                group("hero-voice-over", "Hero voice-over", "Battle", "Play hero voice lines during battle.", "On"),
                group("skin-flag-space", "SPACE", "Skins", "Toggle the SPACE skin flag. Server decides online.", "Off"),
                group("skin-flag-on", "On", "Skins", "Toggle the On skin flag. Server decides online.", "On"),
            ];
            install_record(&ctx, &rec);
            let mut manager = ModsManager::new(ctx, [true, true]);
            let (rows, _) = manager.selected_option_rows();
            let server = caption("Server decides online.");
            assert_ne!(server, "Server decides online.");
            assert_eq!([&rows[0].section, &rows[0].label, &rows[0].value], ["AUDIO", "SPACE", "Original 2005"]);
            assert_eq!(rows[0].note, format!("{authored} {server}"));
            assert_eq!(rows[1].label, caption("Hero voice-over"));
            assert_eq!(rows[1].value, caption("On"));
            assert_eq!(rows[1].note, format!("{} {server}", caption("Play hero voice lines during battle.")));
            assert_ne!(rows[1].label, "Hero voice-over");
            assert_eq!(rows[2].label, "SPACE");
            assert_eq!(rows[3].label, "On");
            assert_eq!(rows[3].value, caption("On"));
            assert_eq!(rows[2].value, caption("Off"));
            assert!(rows[2].note.contains("SPACE") && !rows[2].note.contains("Toggle"), "{}", rows[2].note);

            // A status that holds a mod's name is final: the page draws it as it is.
            manager.toggle_row(0);
            assert_eq!(manager.status.as_ref().unwrap().0, say!("{name} is on.", name = "Word Pack"));
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_script_name_can_contain_the_mod_placeholder() {
        let shown = plain_reason("East. {mod}: listed by West but not in its mission.lvl");
        assert!(shown.starts_with("East. {mod} is listed by West"), "{shown}");
    }
}
