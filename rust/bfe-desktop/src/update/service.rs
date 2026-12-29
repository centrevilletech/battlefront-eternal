//! The updater as the menus see it: one worker per client that looks at the release feed when
//! the game starts and every half hour while it runs (and when the player asks), downloads a
//! newer release in the background, and reports what it does in a [`Status`] the menus read.
//!
//! Nothing here changes what is trusted: the channel is verified with the pinned keys, the
//! manifest by the hash the channel gives, every file by its own hash, and a Mac build by the
//! app's signature (`feed.rs`, `install.rs`, `signer.rs`). What changes is when the player
//! hears about it: the version that runs is told the moment an update is checking,
//! downloading, ready or stuck, so the menus can say so and offer the restart.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::launch::append_update_log;
use crate::paths::normalize_lexical;
use crate::update::feed::{
    decompress_zstd_bytes, fetch_buffer, fetch_channel, fetch_manifest, join_url, ChannelRelease,
    PlatformManifest,
};
use crate::update::handoff::{start_version, UpdaterContext};
use crate::update::install::{
    blob_path_for, install_release, InstallProgress, InstallReleaseOptions, Meter, BUSY, CANCELLED,
    NO_SPACE, REFUSED,
};
use crate::update::state::{installed_versions, read_state};
use crate::update::tree::sha256_bytes;
use crate::update::version::is_newer;

/// How long the worker waits between looks at the feed while the game runs.
pub const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);

/// [`CHECK_EVERY`], or `BFE_UPDATE_CHECK_EVERY_MS` when set (for trying the updater).
fn check_every() -> Duration {
    std::env::var("BFE_UPDATE_CHECK_EVERY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map(|ms| Duration::from_millis(ms.max(1000).into()))
        .unwrap_or(CHECK_EVERY)
}

/// The environment variable a relaunched version reads to know what the player was doing when
/// they took the update (`join:<address>`: join that server). Released builds ignore it; it is
/// never a command line flag, because released builds refuse flags they do not know.
pub const AFTER_UPDATE_ENV: &str = "BFE_AFTER_UPDATE";

/// The file in each build that holds the headlines of its release, one per line.
pub const WHATS_NEW_FILE: &str = "whats-new.txt";

/// Maximum headlines kept in each group (new features and bug fixes).
pub const MAX_NOTES_PER_GROUP: usize = 4;

/// Maximum characters kept in one headline (after any `New:` or `Fixed:` prefix).
pub const MAX_NOTE_CHARS: usize = 200;

/// The headlines of a release, split into new features and bug fixes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseNotes {
    /// New features and improvements (shown under `"NEW"`).
    pub new: Vec<String>,
    /// Bug fixes (shown under `"BUG FIXES"`).
    pub fixes: Vec<String>,
}

impl ReleaseNotes {
    /// True when neither group carries a headline.
    pub fn is_empty(&self) -> bool {
        self.new.is_empty() && self.fixes.is_empty()
    }

    /// Total number of headlines across both groups.
    pub fn total(&self) -> usize {
        self.new.len() + self.fixes.len()
    }
}

/// What the updater is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// This build does not update itself (a source build, or updates turned off with
    /// `BFE_NO_UPDATE`), or automatic updates are off and nobody asked yet.
    #[default]
    Off,
    /// Looking at the feed.
    Checking,
    /// The newest release for this computer runs (or the newest one could not start here and
    /// was set aside: [`Status::set_aside`]).
    UpToDate,
    /// A newer release is published and waits for the battle to end before it downloads.
    Waiting,
    /// Downloading [`Status::target`] ([`UpdateService::progress`] gives the bytes).
    Downloading,
    /// Every file is in place; the release is checked and written down.
    Verifying,
    /// [`Status::target`] is installed and starts at the next start, or now through
    /// [`UpdateService::restart`].
    Ready,
    /// The last attempt failed ([`Status::line`]); it is tried again by itself.
    Failed,
    /// Updates cannot be installed on this computer as it is ([`Status::line`] says what to do).
    CannotInstall,
    /// A newer release is out, and this copy is kept from outside the game (installed
    /// by a system package manager, or started by a launcher that updates it): updates
    /// install through that program rather than the user folder.
    PackageManaged,
}

/// What the menus show about updates. Changes only when [`UpdateService::generation`] does,
/// except the byte counts, which [`UpdateService::progress`] reads live.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub phase: Phase,
    /// This build's version (`0.1.0-preview.395`); empty for a build that does not update itself.
    pub running: String,
    /// The release the phase is about (`0.1.0-preview.396`).
    pub target: String,
    /// Its release id (`preview-396`), for the link to its notes.
    pub target_release: String,
    /// When the feed last answered.
    pub checked: Option<Instant>,
    /// One plain line about a failure or a reason updates cannot install.
    pub line: String,
    /// The headlines of [`Status::target`], up to four new and four fixes.
    pub notes: ReleaseNotes,
    /// Where its full notes are, when the channel says it.
    pub notes_url: String,
    /// The release changes the prepared game data: it refreshes after the update.
    pub refreshes_content: bool,
    /// A newer release exists whose build for this computer is not published yet (the Mac
    /// build is signed after the others): its version.
    pub not_yet_here: String,
    /// The newest release could not start on this computer and was set aside: its version.
    pub set_aside: String,
    /// Another copy of the game is downloading [`Status::target`].
    pub elsewhere: bool,
    /// The game checks and downloads by itself.
    pub automatic: bool,
    /// This copy was installed by a system package manager (such as the Debian package):
    /// checks still run so the player knows when a new version is out, while installation
    /// defers to the package manager.
    pub package_managed: bool,
    /// A launcher that installs and updates the game itself started this copy
    /// (`handoff::is_launcher_managed_env`): checks still run, as for a package-managed
    /// copy, while installation defers to that launcher. Started without it, the same
    /// installation updates itself as usual.
    pub launcher_managed: bool,
}

/// Bytes of the download and the time left, read without allocating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
    pub seconds_left: Option<u32>,
}

#[derive(Default)]
struct Requests {
    check: bool,
    quiet: bool,
    automatic: bool,
    stop: bool,
}

struct Shared {
    status: Mutex<Status>,
    generation: AtomicU32,
    requests: Mutex<Requests>,
    wake: Condvar,
    meter: Arc<Meter>,
    /// When the current download started and how much of it was on the disk then.
    download_start: Mutex<Option<(Instant, u32)>>,
    cancel: Arc<AtomicBool>,
}

impl Shared {
    fn set(&self, change: impl FnOnce(&mut Status)) {
        if let Ok(mut status) = self.status.lock() {
            let before = status.clone();
            change(&mut status);
            if *status != before {
                self.generation.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

/// The updater of a running client. Dropping it stops its worker; a download in progress is
/// kept on the disk for the next attempt.
pub struct UpdateService {
    shared: Arc<Shared>,
    ctx: Option<UpdaterContext>,
}

impl Drop for UpdateService {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        if let Ok(mut requests) = self.shared.requests.lock() {
            requests.stop = true;
        }
        self.shared.wake.notify_all();
    }
}

impl UpdateService {
    /// A service that never updates (source builds and tests).
    pub fn off() -> Self {
        Self { shared: Arc::new(shared(Status::default(), false)), ctx: None }
    }

    /// Starts the worker for the running client. With `automatic` it looks at the feed at once
    /// and every [`CHECK_EVERY`]; without it only when [`UpdateService::check_now`] asks.
    pub fn start(ctx: UpdaterContext, automatic: bool) -> Self {
        let Some(resolved) = ctx.resolve_active() else {
            return Self::off();
        };
        let package_managed = ctx.is_package_managed();
        let launcher_managed = ctx.is_launcher_managed();
        let mut status = Status {
            running: resolved.own_version.clone(),
            automatic,
            package_managed,
            launcher_managed,
            ..Default::default()
        };
        // An update installed earlier and not running yet (the player said Later, or the
        // hand-off could not start it): ready at once, before the feed answers. Builds
        // another program keeps (a package manager, or the launcher that started this
        // copy) defer to it and never hand off into the user folder.
        if !ctx.is_externally_managed() {
            if let Some(waiting) = waiting_version(&ctx) {
                status.phase = Phase::Ready;
                status.target = waiting.0;
                status.notes = waiting.1;
            }
        }
        let shared = Arc::new(shared(status, automatic));
        let worker = Worker { shared: shared.clone(), ctx: ctx.clone() };
        let _ = thread::Builder::new().name("bfe-updates".to_string()).spawn(move || worker.run());
        Self { shared, ctx: Some(ctx) }
    }

    /// Step one check and its download on the calling thread. The background
    /// worker waits for requests with automatic checks off.
    #[cfg(test)]
    pub(super) fn check_once(ctx: UpdaterContext) -> Self {
        let service = Self::start(ctx.clone(), false);
        let worker = Worker { shared: service.shared.clone(), ctx };
        let found = worker.look().expect("check the test feed");
        if let Some((release, manifest, notes)) = worker.settle_found(found) {
            worker.download(&release, *manifest, &notes)
                .unwrap_or_else(|_| panic!("update did not finish: {:?}", service.status()));
        }
        service
    }

    /// Changes whenever [`UpdateService::status`] does.
    pub fn generation(&self) -> u32 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// What the updater does now.
    pub fn status(&self) -> Status {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// The download's bytes and the time left, read without allocating.
    pub fn progress(&self) -> Progress {
        let done = self.shared.meter.done.load(Ordering::SeqCst);
        let total = self.shared.meter.total.load(Ordering::SeqCst);
        let seconds_left = self.shared.download_start.lock().ok().and_then(|mut start| {
            // The clock starts once the plan is made (what an earlier attempt kept is not speed).
            if let Some((since, at)) = start.as_mut() {
                if *at == u32::MAX && total > 0 {
                    *since = Instant::now();
                    *at = done;
                }
            }
            let (since, at) = (*start)?;
            if at == u32::MAX {
                return None;
            }
            let elapsed = since.elapsed().as_secs_f32();
            let moved = done.saturating_sub(at) as f32;
            (elapsed >= 1.5 && moved > 0.).then(|| ((total.saturating_sub(done)) as f32 * elapsed / moved).ceil() as u32)
        });
        Progress { done, total, seconds_left }
    }

    /// Looks at the feed now (and downloads a newer release, also with automatic updates off:
    /// the player asked).
    pub fn check_now(&self) {
        self.request(|r| r.check = true);
    }

    /// While `quiet` (a battle runs), no download starts; one that runs goes on.
    pub fn set_quiet(&self, quiet: bool) {
        self.request(|r| r.quiet = quiet);
    }

    /// Turns the automatic checks on or off.
    pub fn set_automatic(&self, automatic: bool) {
        self.shared.set(|s| s.automatic = automatic);
        self.request(|r| r.automatic = automatic);
    }

    /// Starts the ready release with this process's arguments and waits for its window. Ok
    /// means it is up and this process should end now (after saving what it has to save);
    /// `after` reaches the new version only ([`AFTER_UPDATE_ENV`]).
    pub fn restart(&self, after: Option<&str>) -> Result<(), String> {
        let ctx = self.ctx.as_ref().ok_or("this build does not update itself")?;
        restart_with(&self.shared, ctx, after)
    }

    /// [`UpdateService::restart`] on a thread of its own, so the window keeps drawing while the
    /// new version starts (up to the hand-off's 30 s). The answer arrives on the receiver.
    pub fn restart_in_background(&self, after: Option<String>) -> mpsc::Receiver<Result<(), String>> {
        let (tx, rx) = mpsc::channel();
        match self.ctx.clone() {
            None => {
                let _ = tx.send(Err("this build does not update itself".to_string()));
            }
            Some(ctx) => {
                let shared = self.shared.clone();
                let _ = thread::Builder::new().name("bfe-update-restart".to_string()).spawn(move || {
                    let _ = tx.send(restart_with(&shared, &ctx, after.as_deref()));
                });
            }
        }
        rx
    }

    fn request(&self, change: impl FnOnce(&mut Requests)) {
        if let Ok(mut requests) = self.shared.requests.lock() {
            change(&mut requests);
        }
        self.shared.wake.notify_all();
    }
}

fn restart_with(shared: &Shared, ctx: &UpdaterContext, after: Option<&str>) -> Result<(), String> {
    if ctx.is_externally_managed() {
        return Err(ctx.external_manager_line().to_string());
    }
    let status = shared.status.lock().map(|s| s.clone()).unwrap_or_default();
    if status.phase != Phase::Ready {
        return Err("no update is ready".to_string());
    }
    let mut extra = Vec::new();
    if let Some(after) = after {
        extra.push((AFTER_UPDATE_ENV.to_string(), after.to_string()));
    }
    let mut ctx = ctx.clone();
    // A request this process was started with is done; the new version gets only its own.
    ctx.env.remove(AFTER_UPDATE_ENV);
    let result = start_version(&ctx, &status.target, &extra);
    if let Err(reason) = &result {
        let target = status.target.clone();
        let reason = reason.clone();
        shared.set(|s| {
            s.phase = Phase::Failed;
            s.line = format!("{} did not start ({reason}); this version goes on.", display_version(&target));
        });
    }
    result
}

fn shared(status: Status, automatic: bool) -> Shared {
    Shared {
        status: Mutex::new(status),
        generation: AtomicU32::new(1),
        requests: Mutex::new(Requests { automatic, ..Default::default() }),
        wake: Condvar::new(),
        meter: Arc::new(Meter::default()),
        download_start: Mutex::new(None),
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

/// `0.1.0-preview.396` as a player reads it: `Preview 396`.
pub fn display_version(version: &str) -> String {
    match version.rsplit_once("preview.") {
        Some((_, number)) if !number.is_empty() => format!("Preview {number}"),
        _ => format!("Version {version}"),
    }
}

/// The newest installed version newer than the running one that is not set aside, with its
/// headlines: an update that waits for the next start.
fn waiting_version(ctx: &UpdaterContext) -> Option<(String, ReleaseNotes)> {
    let resolved = ctx.resolve_active()?;
    let state = read_state(&resolved.root);
    installed_versions(&resolved.root, Some(resolved.plat))
        .into_iter()
        .filter(|v| is_newer(&v.version, &resolved.own_version) && !state.bad.contains(&v.version))
        .filter(|v| normalize_lexical(&v.dir) != normalize_lexical(&ctx.own_dir))
        .map(|v| {
            let notes = read_notes_beside(&v.executable);
            (v.version, notes)
        })
        .next()
}

/// The headlines of a build, read from `resources/whats-new.txt` beside its program.
pub fn read_notes_beside(program: &Path) -> ReleaseNotes {
    let Some(dir) = program.parent() else {
        return ReleaseNotes::default();
    };
    std::fs::read(dir.join("resources").join(WHATS_NEW_FILE))
        .map(|bytes| parse_notes(&bytes))
        .unwrap_or_default()
}

/// Strips an ASCII case-insensitive prefix (`New:`, `Fixed:`, `Fix:`) and returns the remainder.
fn strip_ascii_prefix<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let head = line.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &line[prefix.len()..])
}

/// Parses headline lines (from `whats-new.txt` or a channel feed's `notes` list) into
/// [`ReleaseNotes`].
///
/// Non-empty lines not starting with `#` are classified by an optional case-insensitive prefix:
/// - `Fixed:` (or `Fix:`) goes under [`ReleaseNotes::fixes`].
/// - `New:` or no prefix goes under [`ReleaseNotes::new`] (so older unprefixed files work).
///
/// Each group keeps up to [`MAX_NOTES_PER_GROUP`] headlines, each capped at [`MAX_NOTE_CHARS`]
/// characters after stripping the prefix.
pub fn parse_note_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> ReleaseNotes {
    let mut notes = ReleaseNotes::default();
    for (index, raw) in lines.into_iter().enumerate() {
        let stripped = if index == 0 { raw.strip_prefix('\u{feff}').unwrap_or(raw) } else { raw };
        let line = stripped.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (is_fix, rest) = if let Some(after) = strip_ascii_prefix(line, "fixed:") {
            (true, after.trim())
        } else if let Some(after) = strip_ascii_prefix(line, "fix:") {
            (true, after.trim())
        } else if let Some(after) = strip_ascii_prefix(line, "new:") {
            (false, after.trim())
        } else {
            (false, line)
        };
        if rest.is_empty() {
            continue;
        }
        let target = if is_fix { &mut notes.fixes } else { &mut notes.new };
        if target.len() >= MAX_NOTES_PER_GROUP {
            continue;
        }
        let clipped: String = rest.chars().take(MAX_NOTE_CHARS).collect();
        let clipped = clipped.trim_end().to_string();
        if !clipped.is_empty() {
            target.push(clipped);
        }
    }
    notes
}

/// The headlines in a `whats-new.txt`: non-empty lines that are not comments (`#`), split into
/// up to four new items (`New:` or unprefixed) and four fixes (`Fixed:`), each at most 200
/// characters.
pub fn parse_notes(bytes: &[u8]) -> ReleaseNotes {
    let text = String::from_utf8_lossy(bytes);
    parse_note_lines(text.lines())
}

/// Whether a release's content generations differ from those of the build in `own_dir`
/// (`resources/tools/content-version.json`): the prepared game data then refreshes.
fn refreshes_content(release: &ChannelRelease, own_dir: &Path) -> bool {
    let Some(theirs) = &release.content else {
        return false;
    };
    let ours: BTreeMap<String, serde_json::Value> = std::fs::read(own_dir.join("resources/tools/content-version.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if ours.is_empty() {
        return false;
    }
    theirs
        .iter()
        .filter(|(_, value)| value.is_number())
        .any(|(key, value)| ours.get(key) != Some(value))
}

/// The headlines of a release not installed yet: its own `whats-new.txt`, fetched through its
/// verified manifest (the file's blob, checked by the hash the manifest gives).
fn fetch_notes(base_url: &str, manifest: &PlatformManifest) -> ReleaseNotes {
    let Some(entry) = manifest
        .files
        .iter()
        .find(|f| f.path.ends_with(&format!("esources/{WHATS_NEW_FILE}")) && f.size <= 16 * 1024)
    else {
        return ReleaseNotes::default();
    };
    let fetched = blob_path_for(entry)
        .and_then(|rel| join_url(base_url, &rel))
        .and_then(|url| fetch_buffer(&url, 64 * 1024, 15_000))
        .and_then(|compressed| decompress_zstd_bytes(&compressed, 16 * 1024, "notes are too long"));
    match fetched {
        Ok(bytes) if sha256_bytes(&bytes) == entry.sha256.to_ascii_lowercase() => parse_notes(&bytes),
        _ => ReleaseNotes::default(),
    }
}

/// A failure in the player's words, and whether it is one the updater cannot get past by
/// trying again (it then says what to do instead).
fn plain(error: &str, root: &Path) -> (String, bool) {
    if error.starts_with(NO_SPACE) {
        return (format!("Not enough free disk space for the update: {}.", error.trim_start_matches(NO_SPACE).trim_start_matches(": ")), true);
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("permission denied") || lower.contains("read-only file system") || lower.contains("access is denied") {
        return (
            format!("The update folder {} cannot be written. Give your user account write access to it, or free it from whatever locks it.", root.display()),
            true,
        );
    }
    if error.starts_with("Update request failed") || lower.contains("download interrupted") || lower.contains("timed out") || lower.contains("dns") || lower.contains("connect") {
        return ("No connection to the download site. The update is tried again by itself.".to_string(), false);
    }
    if lower.contains("sha-256 mismatch") || lower.contains("size mismatch") || lower.contains("longer than the release") {
        return ("The download arrived damaged. It is fetched again by itself.".to_string(), false);
    }
    (format!("The update stopped: {error}. It is tried again by itself."), false)
}

struct Worker {
    shared: Arc<Shared>,
    ctx: UpdaterContext,
}

/// What one look at the feed found.
enum Found {
    Nothing,
    NotYetHere(String),
    SetAside(String),
    Installed(String, ReleaseNotes),
    PackageManaged { release: ChannelRelease, notes: ReleaseNotes },
    Newer { release: ChannelRelease, manifest: Box<PlatformManifest>, notes: ReleaseNotes },
}

impl Worker {
    fn run(self) {
        let mut next_check = Some(Instant::now());
        let mut failures = 0u32;
        let mut pending: Option<(ChannelRelease, Box<PlatformManifest>, ReleaseNotes)> = None;
        loop {
            let (asked, quiet, automatic, stop) = {
                let Ok(mut r) = self.shared.requests.lock() else { return };
                let asked = std::mem::take(&mut r.check);
                (asked, r.quiet, r.automatic, r.stop)
            };
            if stop {
                return;
            }
            let due = next_check.is_some_and(|at| Instant::now() >= at) && automatic;
            if asked || due {
                next_check = Some(Instant::now() + check_every());
                match self.look() {
                    Ok(found) => {
                        failures = 0;
                        pending = self.settle_found(found);
                    }
                    Err(error) => {
                        let (line, _) = plain(&error, &self.root());
                        self.log(&format!("update check failed: {error}"));
                        self.shared.set(|s| {
                            // An update already installed stays offered; a failed look does not hide it.
                            if s.phase != Phase::Ready {
                                s.phase = Phase::Failed;
                                s.line = line;
                            }
                        });
                        failures += 1;
                        next_check = Some(Instant::now() + retry_after(failures));
                    }
                }
            }
            if let Some((release, manifest, notes)) = pending.take() {
                if quiet {
                    self.shared.set(|s| {
                        s.phase = Phase::Waiting;
                        s.target = release.version.clone();
                    });
                    pending = Some((release, manifest, notes));
                } else {
                    match self.download(&release, *manifest.clone(), &notes) {
                        Ok(()) => failures = 0,
                        Err(again) => {
                            if again == Some(Duration::ZERO) {
                                return;
                            }
                            failures += 1;
                            if let Some(again) = again {
                                next_check = Some(Instant::now() + again.min(retry_after(failures)));
                            } else {
                                next_check = Some(Instant::now() + check_every());
                            }
                        }
                    }
                }
            }
            // Sleep until the next look, a request, or (while a download waits for the battle
            // to end) a change of the quiet flag.
            let Ok(requests) = self.shared.requests.lock() else { return };
            let wait = next_check
                .filter(|_| automatic || failures > 0)
                .map(|at| at.saturating_duration_since(Instant::now()))
                .unwrap_or(check_every());
            let _ = self
                .shared
                .wake
                .wait_timeout_while(requests, wait.max(Duration::from_millis(50)), |r| {
                    !r.check && !r.stop && r.quiet == quiet && r.automatic == automatic
                });
        }
    }

    fn root(&self) -> PathBuf {
        self.ctx.resolve_active().map(|r| r.root).unwrap_or_default()
    }

    fn log(&self, message: &str) {
        if self.ctx.is_externally_managed() {
            return;
        }
        if let Some(resolved) = self.ctx.resolve_active() {
            append_update_log(&resolved.root, Some(&resolved.own_version), message);
        }
    }

    /// One look at the feed.
    fn look(&self) -> Result<Found, String> {
        let resolved = self.ctx.resolve_active().ok_or("this build does not update itself")?;
        self.shared.set(|s| {
            if s.phase != Phase::Ready {
                s.phase = Phase::Checking;
            }
        });
        let channel = fetch_channel(&resolved.feed_url, &resolved.own_channel, &self.ctx.keys, self.ctx.fetch_timeout_ms)?;
        let release = channel.release;
        self.shared.set(|s| s.checked = Some(Instant::now()));
        if !is_newer(&release.version, &resolved.own_version) {
            return Ok(Found::Nothing);
        }
        if !release.platforms.contains_key(resolved.plat) {
            return Ok(Found::NotYetHere(release.version));
        }
        if self.ctx.is_externally_managed() {
            let notes = if !release.notes.is_empty() {
                parse_note_lines(release.notes.iter().map(String::as_str))
            } else {
                fetch_manifest(&resolved.feed_url, &release, resolved.plat, self.ctx.fetch_timeout_ms)
                    .map(|manifest| fetch_notes(&resolved.feed_url, &manifest))
                    .unwrap_or_default()
            };
            return Ok(Found::PackageManaged { release, notes });
        }
        if let Some(found) = installed_versions(&resolved.root, Some(resolved.plat))
            .into_iter()
            .find(|v| v.version == release.version)
        {
            let notes = if release.notes.is_empty() {
                read_notes_beside(&found.executable)
            } else {
                parse_note_lines(release.notes.iter().map(String::as_str))
            };
            return Ok(Found::Installed(release.version, notes));
        }
        if read_state(&resolved.root).bad.contains(&release.version) {
            return Ok(Found::SetAside(release.version));
        }
        let manifest = fetch_manifest(&resolved.feed_url, &release, resolved.plat, self.ctx.fetch_timeout_ms)?;
        let notes = if release.notes.is_empty() {
            fetch_notes(&resolved.feed_url, &manifest)
        } else {
            parse_note_lines(release.notes.iter().map(String::as_str))
        };
        Ok(Found::Newer { release, manifest: Box::new(manifest), notes })
    }

    /// Shows what a look found; returns the release to download, if any.
    fn settle_found(&self, found: Found) -> Option<(ChannelRelease, Box<PlatformManifest>, ReleaseNotes)> {
        match found {
            Found::Nothing => self.shared.set(|s| {
                if s.phase != Phase::Ready {
                    s.phase = Phase::UpToDate;
                    s.line.clear();
                }
                s.not_yet_here.clear();
            }),
            Found::NotYetHere(version) => self.shared.set(|s| {
                if s.phase != Phase::Ready {
                    s.phase = Phase::UpToDate;
                    s.line.clear();
                }
                s.not_yet_here = version;
            }),
            Found::SetAside(version) => self.shared.set(|s| {
                if s.phase != Phase::Ready {
                    s.phase = Phase::UpToDate;
                }
                s.set_aside = version;
            }),
            Found::Installed(version, notes) => self.shared.set(|s| {
                s.phase = Phase::Ready;
                s.target = version;
                s.notes = notes;
                s.line.clear();
            }),
            Found::PackageManaged { release, notes } => self.shared.set(|s| {
                s.phase = Phase::PackageManaged;
                s.target = release.version;
                s.target_release = release.id;
                s.notes = notes;
                s.notes_url = release.notes_url.unwrap_or_default();
                s.not_yet_here.clear();
                s.line = if s.launcher_managed {
                    "Started by a launcher: update with that launcher.".to_string()
                } else {
                    "Installed as a Debian package: update with your package manager or download the new .deb.".to_string()
                };
            }),
            Found::Newer { release, manifest, notes } => return Some((release, manifest, notes)),
        }
        None
    }

    /// Downloads and installs `release`. Err(Some(pause)) asks for another attempt after the
    /// pause; Err(None) waits for the next regular look; Err(Some(ZERO)) means the service stopped.
    fn download(&self, release: &ChannelRelease, manifest: PlatformManifest, notes: &ReleaseNotes) -> Result<(), Option<Duration>> {
        // `look` never hands an externally kept copy a release to download; this keeps
        // that true whatever asks for one.
        if self.ctx.is_externally_managed() {
            return Err(None);
        }
        let Some(resolved) = self.ctx.resolve_active() else {
            return Err(None);
        };
        let signer = self.ctx.required_signer(resolved.plat).map_err(|reason| {
            self.shared.set(|s| {
                s.phase = Phase::CannotInstall;
                s.line = format!("This copy's own signature cannot be read, so it takes no update ({reason}).");
            });
            None
        })?;
        let refreshes = refreshes_content(release, &self.ctx.own_dir);
        self.shared.set(|s| {
            s.phase = Phase::Downloading;
            s.target = release.version.clone();
            s.target_release = release.id.clone();
            s.notes = notes.clone();
            s.notes_url = release.notes_url.clone().unwrap_or_default();
            s.refreshes_content = refreshes;
            s.elsewhere = false;
            s.line.clear();
        });
        self.log(&format!("downloading {} ({})", release.version, release.id));
        let mut local_trees = vec![self.ctx.own_dir.clone()];
        if normalize_lexical(&resolved.bootstrap_dir) != normalize_lexical(&self.ctx.own_dir) {
            local_trees.push(resolved.bootstrap_dir.clone());
        }
        local_trees.extend(installed_versions(&resolved.root, Some(resolved.plat)).into_iter().map(|v| v.dir));
        let options = InstallReleaseOptions {
            root: resolved.root.clone(),
            manifest,
            base_url: resolved.feed_url.clone(),
            local_trees,
            concurrency: self.ctx.concurrency,
            timeout_ms: self.ctx.blob_timeout_ms,
            signer,
            meter: Some(self.shared.meter.clone()),
            cancel: Some(self.shared.cancel.clone()),
        };
        // The bar starts where an earlier attempt stopped; the time left counts from the plan.
        self.shared.meter.done.store(0, Ordering::SeqCst);
        self.shared.meter.total.store(0, Ordering::SeqCst);
        if let Ok(mut start) = self.shared.download_start.lock() {
            *start = Some((Instant::now(), u32::MAX));
        }
        let result = loop {
            match install_release::<fn(InstallProgress)>(&options, None) {
                Err(error) if error == BUSY => {
                    // Another copy of the game downloads it: wait for its result.
                    self.shared.set(|s| s.elsewhere = true);
                    for _ in 0..40 {
                        if self.shared.cancel.load(Ordering::SeqCst) {
                            return Err(Some(Duration::ZERO));
                        }
                        thread::sleep(Duration::from_millis(250));
                    }
                    continue;
                }
                other => break other,
            }
        };
        if let Ok(mut start) = self.shared.download_start.lock() {
            *start = None;
        }
        match result {
            Ok(outcome) if outcome.reason == REFUSED => {
                let reason = outcome.detail.unwrap_or_default();
                let _ = crate::update::state::record_bad(&resolved.root, &release.version);
                self.log(&format!(
                    "refused {}: it is not a build signed by the developer of this app ({reason}); nothing of it is kept",
                    release.version
                ));
                self.shared.set(|s| {
                    s.phase = Phase::UpToDate;
                    s.set_aside = release.version.clone();
                    s.line = format!("{} was refused: it is not signed by the developer of this app.", display_version(&release.version));
                });
                Err(None)
            }
            Ok(outcome) => {
                self.log(&format!(
                    "installed {} ({} reused, {} downloaded); it starts at the next start or the restart",
                    release.version, outcome.reused, outcome.downloaded
                ));
                self.shared.set(|s| {
                    s.phase = Phase::Ready;
                    s.elsewhere = false;
                    s.line.clear();
                });
                Ok(())
            }
            Err(error) if error == CANCELLED => Err(Some(Duration::ZERO)),
            Err(error) => {
                self.log(&format!("update download stopped: {error}"));
                let (line, stuck) = plain(&error, &resolved.root);
                self.shared.set(|s| {
                    s.phase = if stuck { Phase::CannotInstall } else { Phase::Failed };
                    s.line = line;
                });
                // A full disk or an unwritable folder is looked at again at the next regular
                // check; a lost connection or a damaged download sooner.
                if stuck {
                    Err(None)
                } else {
                    Err(Some(Duration::from_secs(60)))
                }
            }
        }
    }
}

/// The pause before the next attempt after `failures` failed ones in a row: 1 min, 5 min, then
/// the regular half hour.
fn retry_after(failures: u32) -> Duration {
    match failures {
        0 | 1 => Duration::from_secs(60),
        2 => Duration::from_secs(5 * 60),
        _ => check_every(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_versions_and_headlines_as_a_player_reads_them() {
        assert_eq!(display_version("0.1.0-preview.396"), "Preview 396");
        assert_eq!(display_version("1.2.0"), "Version 1.2.0");
        // Old unprefixed format: treated as New, capped at four.
        let old = b"# headlines of this release\n\nSpace battles have their turrets back\n  Bots take command posts again  \nOne\nTwo\nThree\n";
        let parsed = parse_notes(old);
        assert_eq!(
            parsed,
            ReleaseNotes {
                new: vec![
                    "Space battles have their turrets back".into(),
                    "Bots take command posts again".into(),
                    "One".into(),
                    "Two".into(),
                ],
                fixes: Vec::new(),
            }
        );
    }

    #[test]
    fn parses_new_and_fixed_headlines_with_limits_comments_and_clipping() {
        let long_new = "A".repeat(250);
        let long_fix = "é".repeat(210);
        let input = format!(
            "\u{feff}# comment line\r\n\
             \r\n\
                \t  \r\n\
             New: First feature\r\n\
             NEW:   Second feature  \n\
             new: {long_new}\n\
             Unprefixed legacy line\n\
             New: Fifth feature dropped\n\
             New:   \n\
             Fixed: First fix\n\
             FIXED: Second fix\n\
             fix: {long_fix}\n\
             Fixed: Fourth fix\n\
             Fixed: Fifth fix dropped\n\
             Fixed:\n\
             # trailing comment\n"
        );
        let parsed = parse_notes(input.as_bytes());
        assert_eq!(parsed.new.len(), MAX_NOTES_PER_GROUP);
        assert_eq!(parsed.fixes.len(), MAX_NOTES_PER_GROUP);
        assert_eq!(parsed.total(), 8);
        assert_eq!(parsed.new[0], "First feature");
        assert_eq!(parsed.new[1], "Second feature");
        assert_eq!(parsed.new[2].chars().count(), MAX_NOTE_CHARS);
        assert_eq!(parsed.new[3], "Unprefixed legacy line");
        assert_eq!(parsed.fixes[0], "First fix");
        assert_eq!(parsed.fixes[1], "Second fix");
        assert_eq!(parsed.fixes[2].chars().count(), MAX_NOTE_CHARS);
        assert_eq!(parsed.fixes[3], "Fourth fix");

        // Interleaved order and fixes-only files work cleanly.
        let fixes_only = parse_notes(b"# only fixes\nFixed: Stairs on Utapau\nFixed: Menu music\n");
        assert!(fixes_only.new.is_empty());
        assert_eq!(fixes_only.fixes, ["Stairs on Utapau", "Menu music"]);
        assert!(!fixes_only.is_empty());

        // Blank and comment-only files yield empty notes.
        let empty = parse_notes(b"# comment\n   \nNew: \nFixed:\t\n");
        assert!(empty.is_empty());
        assert_eq!(empty.total(), 0);
    }

    #[test]
    fn repo_whats_new_file_parses_within_limits() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/native/whats-new.txt");
        let bytes = std::fs::read(&path).expect("build/native/whats-new.txt must exist");
        let text = std::str::from_utf8(&bytes).expect("build/native/whats-new.txt must be UTF-8");
        assert!(!text.contains('\u{2014}'), "build/native/whats-new.txt must not contain em dashes");
        let parsed = parse_notes(&bytes);
        assert!(!parsed.new.is_empty(), "build/native/whats-new.txt must contain New headlines");
        assert!(!parsed.fixes.is_empty(), "build/native/whats-new.txt must contain Fixed headlines");
        assert!(parsed.new.len() <= MAX_NOTES_PER_GROUP);
        assert!(parsed.fixes.len() <= MAX_NOTES_PER_GROUP);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let body = strip_ascii_prefix(line, "fixed:")
                .or_else(|| strip_ascii_prefix(line, "fix:"))
                .or_else(|| strip_ascii_prefix(line, "new:"))
                .unwrap_or(line)
                .trim();
            assert!(!body.is_empty(), "empty headline in whats-new.txt: {line:?}");
            assert!(
                body.chars().count() <= MAX_NOTE_CHARS,
                "headline exceeds {MAX_NOTE_CHARS} chars: {body:?}"
            );
        }
    }

    #[test]
    fn failures_read_in_plain_words() {
        let root = Path::new("/somewhere/battlefront-eternal");
        let (line, stuck) = plain("not enough free disk space: the update needs 400 MB free in /x, and there are 12 MB", root);
        assert!(stuck && line.starts_with("Not enough free disk space for the update: the update needs 400 MB"), "{line}");
        let (line, stuck) = plain("Update request failed (https://example.invalid/x): io: Connection refused", root);
        assert!(!stuck && line.starts_with("No connection"), "{line}");
        let (line, stuck) = plain("Permission denied (os error 13)", root);
        assert!(stuck && line.contains("/somewhere/battlefront-eternal cannot be written"), "{line}");
        assert_eq!(retry_after(1), Duration::from_secs(60));
        assert_eq!(retry_after(9), CHECK_EVERY);
    }

    #[test]
    fn a_release_that_changes_the_game_data_says_so() {
        let dir = std::env::temp_dir().join(format!("bfe-service-content-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("resources/tools")).unwrap();
        std::fs::write(dir.join("resources/tools/content-version.json"), r#"{"maps": 5, "sides": 2, "lock": "a"}"#).unwrap();
        let mut release = ChannelRelease::default();
        assert!(!refreshes_content(&release, &dir), "a channel that says nothing changes nothing");
        release.content = serde_json::from_str(r#"{"maps": 5, "sides": 2}"#).ok();
        assert!(!refreshes_content(&release, &dir));
        release.content = serde_json::from_str(r#"{"maps": 6, "sides": 2}"#).ok();
        assert!(refreshes_content(&release, &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
