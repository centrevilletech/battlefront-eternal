//! Boot-time version handoff (`handOff`), CLI argument forwarding (`passedArguments`),
//! and background update check/install (`createUpdater` / `check_and_install`).
//!
//! Mirrors the desktop host (`passedArguments`, `readReleaseInfo`,
//! `handOff`, `createUpdater`).

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use crate::launch::{
    append_update_log, launch_version, read_release_info, LaunchOptions, LaunchTarget,
    DEFAULT_READY_TIMEOUT_MS,
};
use crate::paths::{home_dir_from_env, normalize_lexical};
use crate::update::feed::{fetch_channel, fetch_manifest, DEFAULT_TIMEOUT_MS};
use crate::update::bundle::{bundle_of, version_bundle};
use crate::update::install::{
    install_release, InstallProgress, InstallReleaseOptions, DEFAULT_BLOB_TIMEOUT_MS,
    DEFAULT_CONCURRENCY, REFUSED,
};
use crate::update::keys::{default_keys, FEED};
use crate::update::signer::{check_bundle, signer_of, Signer};
use crate::update::state::{
    choose_launch, installed_versions, platform_key, read_state, record_attempt, record_bad,
    resolve_update_root, InstalledVersion,
};
use crate::update::version::{is_newer, parse_version};

/// Default delay in milliseconds (`5_000`) after startup before running the
/// background update check.
///
/// Mirrors `setTimeout(() => updater.check().catch(() => {}), 5000)` in the desktop host.
pub const DEFAULT_CHECK_DELAY_MS: u64 = 5 * 1000;

/// Extracts the command-line arguments to forward to a handed-off child version.
///
/// Mirrors `passedArguments` in the desktop host.
pub fn passed_arguments(argv: &[String], is_packaged: bool) -> Vec<String> {
    if is_packaged {
        return argv.get(1..).unwrap_or(&[]).to_vec();
    }
    if argv.len() >= 2 && !argv[1].starts_with('-') {
        return argv.get(2..).unwrap_or(&[]).to_vec();
    }
    argv.get(1..).unwrap_or(&[]).to_vec()
}

/// Configuration for [`hand_off`] and [`check_and_install`].
///
/// Mirrors the parameter object of `handOff` and `createUpdater` in
/// the desktop host.
#[derive(Debug, Clone)]
pub struct UpdaterContext {
    /// Directory containing the running executable.
    pub own_dir: PathBuf,
    /// Optional explicit version override.
    pub own_version: Option<String>,
    /// Optional explicit channel override.
    pub own_channel: Option<String>,
    /// Optional explicit update root override.
    pub root: Option<PathBuf>,
    /// Optional explicit feed base URL override (`BFE_UPDATE_FEED` or `FEED`).
    pub feed_url: Option<String>,
    /// Trusted Ed25519 public keys (`key_id -> PEM`).
    pub keys: BTreeMap<String, String>,
    /// Target OS (`"linux"`, `"win32"` or `"darwin"`).
    pub platform: String,
    /// Target CPU architecture (`"x64"` or `"arm64"`).
    pub arch: String,
    /// Command-line arguments (`std::env::args()`).
    pub argv: Vec<String>,
    /// Whether the build is packaged (`true` for native installed/packaged binaries).
    pub is_packaged: bool,
    /// Process environment variables.
    pub env: BTreeMap<String, String>,
    /// User home directory.
    pub home: PathBuf,
    /// Readiness timeout in milliseconds when launching a child version (`DEFAULT_READY_TIMEOUT_MS`).
    pub launch_timeout_ms: u64,
    /// HTTP timeout in milliseconds for channel and manifest fetches (`DEFAULT_TIMEOUT_MS`).
    pub fetch_timeout_ms: u64,
    /// HTTP timeout in milliseconds for blob downloads (`DEFAULT_BLOB_TIMEOUT_MS`).
    pub blob_timeout_ms: u64,
    /// Maximum concurrent blob downloads (`DEFAULT_CONCURRENCY`).
    pub concurrency: usize,
    /// macOS: who has to have signed an update. `None` reads it from the running app's own
    /// signature (`update/signer.rs`), which is what every real start does.
    pub signer: Option<Signer>,
}

impl UpdaterContext {
    /// Whether this copy was installed by a system package manager (such as the Debian
    /// package under `/opt/Battlefront Eternal` or `/usr/`) rather than as an AppImage or
    /// user-folder install. Package-managed copies still check the feed so the player knows
    /// when a new version is out, but defer installation to the package manager instead of
    /// writing updates into the user folder.
    pub fn is_package_managed(&self) -> bool {
        let boot = self
            .env
            .get("BFE_BOOTSTRAP_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.own_dir.clone());
        is_package_managed_path(&self.platform, &self.env, &boot)
    }

    /// Whether a launcher that installs and updates the game itself started this copy.
    /// Launchers following the `recomplauncher.json` convention (Quiver Launcher among
    /// them) start the programs they keep with `RECOMPLAUNCHER=1`, or with only
    /// `RECOMPLAUNCHER_DATA`, so a game's own updater stays off: the launcher replaces the installation, and a second updater
    /// writing versions into the user folder would only install over it from the other
    /// side. Such copies still check the feed, as package-managed ones do, so the
    /// player knows when a new version is out, but never hand off, download or restart
    /// into one; starting the same installation without those variables updates as usual.
    pub fn is_launcher_managed(&self) -> bool {
        is_launcher_managed_env(&self.env)
    }

    /// Whether anything outside the game installs its updates for it: a system package
    /// manager ([`UpdaterContext::is_package_managed`]) or the launcher that started it
    /// ([`UpdaterContext::is_launcher_managed`]). Either way the game's own updater
    /// reports a new version and leaves the installing to that other program.
    pub fn is_externally_managed(&self) -> bool {
        self.is_package_managed() || self.is_launcher_managed()
    }

    /// Why this updater installs nothing itself, in one line for the log and the menus;
    /// empty when it does install. A launcher-managed start says so even for an
    /// installation a package manager also owns, because the launcher is what the
    /// player will update through.
    pub fn external_manager_line(&self) -> &'static str {
        if self.is_launcher_managed() {
            "started by a launcher: update with that launcher"
        } else if self.is_package_managed() {
            "installed as a Debian package: update with your package manager"
        } else {
            ""
        }
    }

    /// macOS: who has to have signed a build that updates the running app, read from the
    /// app's own signature unless the context names it. An error means that signature could
    /// not be read; no update is then fetched or started.
    pub(crate) fn required_signer(&self, plat: &str) -> Result<Signer, String> {
        match (&self.signer, bundle_of(&self.own_dir)) {
            (Some(signer), _) => Ok(signer.clone()),
            (None, Some(bundle)) if plat.starts_with("darwin-") => signer_of(&bundle),
            (None, _) => Ok(Signer::Anyone),
        }
    }

    /// Captures [`UpdaterContext`] from the current process environment and executable location.
    pub fn from_current_process() -> Self {
        let env_map: BTreeMap<String, String> = env::vars().collect();
        let env_hash: HashMap<String, String> = env_map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let home = home_dir_from_env(&env_hash);
        let own_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .or_else(|| env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            own_dir,
            own_version: None,
            own_channel: None,
            root: None,
            feed_url: None,
            keys: default_keys(),
            platform: env::consts::OS.to_string(),
            arch: env::consts::ARCH.to_string(),
            argv: env::args().collect(),
            is_packaged: true,
            env: env_map,
            home,
            launch_timeout_ms: DEFAULT_READY_TIMEOUT_MS,
            fetch_timeout_ms: DEFAULT_TIMEOUT_MS,
            blob_timeout_ms: DEFAULT_BLOB_TIMEOUT_MS,
            concurrency: DEFAULT_CONCURRENCY,
            signer: None,
        }
    }

    pub(crate) fn resolve_active(&self) -> Option<ResolvedUpdaterEnv> {
        if self.env.get("BFE_DISABLE_UPDATES").map(|s| s.as_str()) == Some("1")
            || self.env.get("BFE_NO_UPDATE").map(|s| s.as_str()) == Some("1")
        {
            return None;
        }
        let info = read_release_info(&self.own_dir);
        let own_version = self
            .own_version
            .clone()
            .or(info.version)
            .filter(|v| parse_version(v).is_some())?;
        let own_channel = self
            .env
            .get("BFE_UPDATE_CHANNEL")
            .filter(|c| !c.is_empty())
            .cloned()
            .or_else(|| self.own_channel.clone().filter(|c| !c.is_empty()))
            .or(info.channel)
            .filter(|c| !c.is_empty())?;
        let env_hash: HashMap<String, String> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let root = self
            .root
            .clone()
            .or_else(|| resolve_update_root(&self.platform, &env_hash, &self.home))?;
        let plat = platform_key(&self.platform, &self.arch)?;
        let feed_url = self
            .feed_url
            .clone()
            .or_else(|| self.env.get("BFE_UPDATE_FEED").cloned())
            .or_else(|| self.env.get("BFE_UPDATE_FEED_URL").cloned())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| FEED.to_string());
        let bootstrap_dir = self
            .env
            .get("BFE_BOOTSTRAP_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.own_dir.clone());
        let bootstrap_version = self
            .env
            .get("BFE_BOOTSTRAP_VERSION")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| own_version.clone());

        Some(ResolvedUpdaterEnv {
            own_version,
            own_channel,
            root,
            plat,
            feed_url,
            bootstrap_dir,
            bootstrap_version,
        })
    }
}

/// What a release build of the client knows about its own updates (none for a source build).
pub(crate) struct ResolvedUpdaterEnv {
    pub(crate) own_version: String,
    pub(crate) own_channel: String,
    pub(crate) root: PathBuf,
    pub(crate) plat: &'static str,
    pub(crate) feed_url: String,
    pub(crate) bootstrap_dir: PathBuf,
    pub(crate) bootstrap_version: String,
}

/// Outcome returned by [`hand_off`].
///
/// Mirrors `{ handedOff, target }` returned by `handOff` in the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffOutcome {
    /// True if a newer installed version was spawned and signalled readiness.
    pub handed_off: bool,
    /// Installed version that took over execution when `handed_off` is `true`.
    pub target: Option<InstalledVersion>,
}

/// Why [`start_candidate`] did not start a version.
enum NotStarted {
    /// This app's own signature cannot be read (macOS): nothing can be checked, so nothing is
    /// started; this copy goes on as it is.
    OwnSignature(String),
    /// The version is not a build signed by the developer of this app: it was removed and set aside.
    Refused(String),
    /// It was started and did not show its window (it exited, or took too long).
    Failed(String),
}

/// Starts the installed version `candidate` with this process's arguments and environment
/// (plus `extra_env`) and waits for its first frame. macOS: only a build signed by the
/// developer of this app is started. The attempt is counted (two unconfirmed attempts set a
/// version aside, `update/state.rs`).
fn start_candidate(
    ctx: &UpdaterContext,
    resolved: &ResolvedUpdaterEnv,
    candidate: &InstalledVersion,
    extra_env: &[(String, String)],
) -> Result<(), NotStarted> {
    // macOS: whatever put this version into the folder, it is started only as a build
    // signed by the developer of this app (update/signer.rs). The check at installation
    // already refused anything else that came through the channel; this one costs a
    // fraction of a second and also covers a folder that something else wrote into.
    let signer = ctx.required_signer(resolved.plat).map_err(NotStarted::OwnSignature)?;
    let checked = match &signer {
        Signer::Anyone => Ok(()),
        // The version's own bundle, never one nested inside it: the signature that is
        // checked has to seal everything the version runs from.
        Signer::Requirement(_) => version_bundle(&candidate.dir, &candidate.executable)
            .ok_or_else(|| "its program is not directly in the MacOS folder of the version's own app bundle".to_string())
            .and_then(|bundle| check_bundle(&bundle, &signer)),
    };
    if let Err(reason) = checked {
        let _ = record_bad(&resolved.root, &candidate.version);
        let _ = std::fs::remove_dir_all(&candidate.dir);
        return Err(NotStarted::Refused(reason));
    }

    let _ = record_attempt(&resolved.root, &candidate.version);
    let mut env = ctx.env.clone();
    for (key, value) in extra_env {
        env.insert(key.clone(), value.clone());
    }
    let result = launch_version(&LaunchOptions {
        target: LaunchTarget {
            version: candidate.version.clone(),
            dir: candidate.dir.clone(),
            executable: candidate.executable.clone(),
        },
        args: passed_arguments(&ctx.argv, ctx.is_packaged),
        env,
        bootstrap_dir: Some(resolved.bootstrap_dir.clone()),
        bootstrap_version: Some(resolved.bootstrap_version.clone()),
        root: resolved.root.clone(),
        timeout_ms: ctx.launch_timeout_ms,
    });
    if result.ok {
        return Ok(());
    }
    let detail = result.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default();
    Err(NotStarted::Failed(format!("{}{detail}", result.reason)))
}

/// Checks whether `dir` on `platform` belongs to a Linux system package manager installation
/// (`/opt/...` or `/usr/...`, excluding AppImage launches).
pub(crate) fn is_package_managed_path(
    platform: &str,
    env: &BTreeMap<String, String>,
    dir: &std::path::Path,
) -> bool {
    if platform != "linux" {
        return false;
    }
    if env.get("APPIMAGE").is_some_and(|v| !v.is_empty())
        || env.get("BFE_APPIMAGE").is_some_and(|v| !v.is_empty())
    {
        return false;
    }
    let text = dir.to_string_lossy().replace('\\', "/");
    if text.contains("/appimage_extracted_") || text.starts_with("/tmp/.mount_") {
        return false;
    }
    text.starts_with("/opt/") || text.starts_with("/usr/")
}

/// Whether `env` says a launcher keeping the game itself started this copy, which it
/// does with `RECOMPLAUNCHER=1` (see [`UpdaterContext::is_launcher_managed`]). Only
/// that exact value counts, so a variable another program happened to leave set to
/// anything else never turns the updater off by accident.
///
/// `1` also tells a game to skip its own first window, so Quiver Launcher leaves the
/// variable out when the player wants that window (its default) and passes only the
/// convention's folder, `RECOMPLAUNCHER_DATA`. That copy is kept by the launcher too.
pub(crate) fn is_launcher_managed_env(env: &BTreeMap<String, String>) -> bool {
    match env.get("RECOMPLAUNCHER") {
        Some(value) => value == "1",
        None => env.get("RECOMPLAUNCHER_DATA").is_some_and(|folder| !folder.is_empty()),
    }
}

/// Checks `<root>/versions` for a newer eligible version than the running build.
pub fn hand_off(ctx: &UpdaterContext) -> HandoffOutcome {
    if ctx.is_externally_managed() {
        return HandoffOutcome {
            handed_off: false,
            target: None,
        };
    }
    let Some(resolved) = ctx.resolve_active() else {
        return HandoffOutcome {
            handed_off: false,
            target: None,
        };
    };

    for _ in 0..4 {
        let Some(candidate) = choose_launch(
            &resolved.root,
            &resolved.own_version,
            Some(resolved.plat),
            Some(&ctx.own_dir),
        ) else {
            break;
        };
        let log = |message: String| append_update_log(&resolved.root, Some(&resolved.own_version), &message);
        match start_candidate(ctx, &resolved, &candidate, &[]) {
            Ok(()) => {
                log(format!("handed off to {}", candidate.version));
                return HandoffOutcome {
                    handed_off: true,
                    target: Some(candidate),
                };
            }
            Err(NotStarted::OwnSignature(reason)) => {
                // This app's own signature cannot be read: nothing is wrong with the
                // candidate, and nothing can be checked. This copy starts as it is.
                log(format!("no hand-off to {}: {reason}", candidate.version));
                break;
            }
            Err(NotStarted::Refused(reason)) => log(format!(
                "not starting {}: it is not a build signed by the developer of this app ({reason}); removed",
                candidate.version
            )),
            Err(NotStarted::Failed(reason)) => log(format!("handoff to {} failed ({reason})", candidate.version)),
        }
    }

    HandoffOutcome {
        handed_off: false,
        target: None,
    }
}

/// Starts the installed `version` from a running client that will exit once it is up: the
/// relaunch that takes a player into an update without quitting. `extra_env` reaches the new
/// version only (what it should do once it is up, `update/service.rs`). Ok means the new
/// version's window is up and this process should end now; an error says why it did not
/// start, and this process carries on.
pub fn start_version(ctx: &UpdaterContext, version: &str, extra_env: &[(String, String)]) -> Result<(), String> {
    if ctx.is_externally_managed() {
        return Err(ctx.external_manager_line().to_string());
    }
    let resolved = ctx.resolve_active().ok_or("this build does not update itself")?;
    let candidate = installed_versions(&resolved.root, Some(resolved.plat))
        .into_iter()
        .find(|v| v.version == version)
        .ok_or_else(|| format!("{version} is not installed"))?;
    let log = |message: String| append_update_log(&resolved.root, Some(&resolved.own_version), &message);
    match start_candidate(ctx, &resolved, &candidate, extra_env) {
        Ok(()) => {
            log(format!("restarted into {version}"));
            Ok(())
        }
        Err(NotStarted::OwnSignature(reason)) => {
            log(format!("no restart into {version}: {reason}"));
            Err(reason)
        }
        Err(NotStarted::Refused(reason)) => {
            log(format!("not starting {version}: it is not a build signed by the developer of this app ({reason}); removed"));
            Err(reason)
        }
        Err(NotStarted::Failed(reason)) => {
            log(format!("restart into {version} failed ({reason})"));
            Err(reason)
        }
    }
}

/// Runs [`hand_off`] for the current process and exits with status `0` if a newer
/// installed version took over execution.
///
/// Mirrors the `handOff()` check in the desktop host.
pub fn boot_handoff_or_continue() {
    let ctx = UpdaterContext::from_current_process();
    let outcome = hand_off(&ctx);
    if outcome.handed_off {
        std::process::exit(0);
    }
}

/// Result of [`check_and_install`].
///
/// Mirrors the state transitions of `updater.check()` and `updater.install()` in
/// the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// Auto-updates are disabled (unpackaged build or `BFE_DISABLE_UPDATES=1` / `BFE_NO_UPDATE=1`).
    Disabled,
    /// Running build is already at or newer than the channel's published release.
    UpToDate {
        /// Running build version.
        version: String,
    },
    /// Channel release is already installed in `<root>/versions/<version>` awaiting restart.
    AlreadyInstalled {
        /// Installed target version.
        version: String,
    },
    /// The channel's newest release has no build for this platform (a platform's build can
    /// follow the others); nothing to do until it has.
    NoBuildYet {
        /// The release that lacks this platform's build.
        version: String,
    },
    /// Running copy is managed from outside the game (a system package manager, such
    /// as the Debian package, or the launcher that started it): a newer release is
    /// out, and that other program installs it instead of this updater.
    PackageManaged {
        /// Newer published version string.
        version: String,
    },
    /// Channel release was previously marked `bad`: it failed its launch attempts or was
    /// refused as it arrived.
    SkippedBad {
        /// Skipped version string.
        version: String,
    },
    /// macOS: the release was fetched, and its app bundle is not a build signed by the
    /// developer of the running app. Nothing of it is kept and it is not fetched again.
    Refused {
        /// Refused version string.
        version: String,
        /// What the signature check said.
        reason: String,
    },
    /// Channel release was downloaded, verified, and installed into `<root>/versions/<version>`.
    Installed {
        /// Newly installed version string.
        version: String,
        /// Path to `<root>/versions/<version>`.
        dir: PathBuf,
        /// Number of files reused from local trees.
        reused: usize,
        /// Number of files downloaded from `.zst` blobs.
        downloaded: usize,
    },
    /// Update check or installation failed with an error message (logged to `<root>/update.log`).
    Failed(String),
}

/// Queries `<feed_url>/updates/<channel>.json`, verifies the Ed25519 signature, and
/// if a newer release is published and not marked `bad`, downloads and stages its
/// platform manifest and missing blobs into `<root>/versions/<version>`.
///
/// Mirrors `updater.check()` and `updater.install()` in the desktop host.
pub fn check_and_install<F>(ctx: &UpdaterContext, on_progress: Option<F>) -> CheckOutcome
where
    F: FnMut(InstallProgress),
{
    let Some(resolved) = ctx.resolve_active() else {
        return CheckOutcome::Disabled;
    };

    let step: Result<CheckOutcome, String> = (|| {
        let channel_data = fetch_channel(
            &resolved.feed_url,
            &resolved.own_channel,
            &ctx.keys,
            ctx.fetch_timeout_ms,
        )?;
        let release = &channel_data.release;
        if !is_newer(&release.version, &resolved.own_version) {
            return Ok(CheckOutcome::UpToDate {
                version: resolved.own_version.clone(),
            });
        }

        if !release.platforms.contains_key(resolved.plat) {
            return Ok(CheckOutcome::NoBuildYet {
                version: release.version.clone(),
            });
        }

        if ctx.is_externally_managed() {
            return Ok(CheckOutcome::PackageManaged {
                version: release.version.clone(),
            });
        }

        let existing = installed_versions(&resolved.root, Some(resolved.plat));
        if let Some(found) = existing.iter().find(|v| v.version == release.version) {
            let _ = found;
            return Ok(CheckOutcome::AlreadyInstalled {
                version: release.version.clone(),
            });
        }

        let state = read_state(&resolved.root);
        if state.bad.contains(&release.version) {
            append_update_log(
                &resolved.root,
                Some(&resolved.own_version),
                &format!("skipping bad release {}", release.version),
            );
            return Ok(CheckOutcome::SkippedBad {
                version: release.version.clone(),
            });
        }

        // macOS: only a build signed by this app's developer may update it. Read before
        // anything is fetched: an app whose own signature cannot be read takes no update.
        let signer = ctx.required_signer(resolved.plat)?;

        append_update_log(
            &resolved.root,
            Some(&resolved.own_version),
            &format!("downloading {} ({})", release.version, release.id),
        );

        let manifest = fetch_manifest(
            &resolved.feed_url,
            release,
            resolved.plat,
            ctx.fetch_timeout_ms,
        )?;

        let mut local_trees = vec![ctx.own_dir.clone()];
        if normalize_lexical(&resolved.bootstrap_dir) != normalize_lexical(&ctx.own_dir) {
            local_trees.push(resolved.bootstrap_dir.clone());
        }
        for v in existing {
            local_trees.push(v.dir);
        }

        let result = install_release(
            &InstallReleaseOptions {
                root: resolved.root.clone(),
                manifest,
                base_url: resolved.feed_url.clone(),
                local_trees,
                concurrency: ctx.concurrency,
                timeout_ms: ctx.blob_timeout_ms,
                signer,
                meter: None,
                cancel: None,
            },
            on_progress,
        )?;

        if result.reason == REFUSED {
            let reason = result.detail.unwrap_or_default();
            // Marked so that the next start does not fetch it again; a later release is
            // looked at afresh.
            let _ = record_bad(&resolved.root, &release.version);
            append_update_log(
                &resolved.root,
                Some(&resolved.own_version),
                &format!(
                    "refused {}: it is not a build signed by the developer of this app ({reason}); nothing of it is kept",
                    release.version
                ),
            );
            return Ok(CheckOutcome::Refused {
                version: release.version.clone(),
                reason,
            });
        }

        append_update_log(
            &resolved.root,
            Some(&resolved.own_version),
            &format!(
                "installed {} ({} reused, {} downloaded)",
                release.version, result.reused, result.downloaded
            ),
        );

        Ok(CheckOutcome::Installed {
            version: release.version.clone(),
            dir: result.dir,
            reused: result.reused,
            downloaded: result.downloaded,
        })
    })();

    match step {
        Ok(outcome) => outcome,
        Err(err) => {
            if !ctx.is_externally_managed() {
                append_update_log(
                    &resolved.root,
                    Some(&resolved.own_version),
                    &format!("update check failed: {err}"),
                );
            }
            CheckOutcome::Failed(err)
        }
    }
}

/// Schedules [`check_and_install`] on a background thread after [`DEFAULT_CHECK_DELAY_MS`]
/// (5 seconds, or `BFE_CHECK_DELAY_MS` if set in the environment).
///
/// The new version is only installed here; the next start hands off to it ([`hand_off`]).
/// The player may be in a battle by the time the download finishes, and an update never
/// ends a running game.
pub fn schedule_background_check() {
    let delay_ms = env::var("BFE_CHECK_DELAY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_CHECK_DELAY_MS);
    let _ = thread::Builder::new()
        .name("bfe-update-check".to_string())
        .spawn(move || {
            thread::sleep(Duration::from_millis(delay_ms));
            let ctx = UpdaterContext::from_current_process();
            if let CheckOutcome::Installed { version, .. } =
                check_and_install::<fn(InstallProgress)>(&ctx, None)
            {
                if let Some(active) = ctx.resolve_active() {
                    append_update_log(
                        &active.root,
                        Some(&active.own_version),
                        &format!("{version} starts at the next launch"),
                    );
                }
            }
        });
}
