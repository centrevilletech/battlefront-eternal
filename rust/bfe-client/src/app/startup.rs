//! Startup update check, content resolution, and background `PrepareSession` host.

use crate::app::settings::{current_arch_str, current_platform_str, AppSettingsStore};
use bfe_desktop::{
    paths::likely_content_dirs,
    prepare::{
        resolve_startup_content, toolchain_paths, PrepareSession, PrepareSnapshot,
        PrepareSpawnOptions, StartupMode, ToolchainOptions,
    },
    update::{
        feed::{join_url, normalize_channel, verify_envelope, ChannelPayload},
        handoff::boot_handoff_or_continue,
        keys::{default_keys, FEED},
        state::platform_key,
        version::is_newer,
    },
};
use bfe_render::interface::{Font, Glyph};
use bfe_shell::render::ShellFonts;
use std::{
    collections::{BTreeMap, HashMap},
    env,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Result of the non-blocking / bounded startup update check.
///
/// Returned by [`run_bounded_update_check`] before the OS window opens so that
/// offline or firewalled environments proceed straight into the game without stalling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// No update needed or check disabled (`--skip-update-check` or `auto_check_updates == false`).
    UpToDate,
    /// A newer Ed25519-signed release is available on the release feed.
    UpdateAvailable {
        /// Semantic version of the available release.
        version: String,
        /// Update delivery kind (`"installer"` or `"payload"`).
        kind: String,
    },
    /// Feed was unreachable or offline; proceeding directly to the game.
    OfflineSkipped(String),
}

/// Hands off to any newer installed version under `<root>/versions` and schedules
/// a bounded update check against the published channel (`<= 1.5s` timeout) so
/// offline hosts proceed to the game well within 5 seconds.
pub fn run_bounded_update_check(
    store: &AppSettingsStore,
    skip_network: bool,
) -> UpdateCheckOutcome {
    // Hand off to any newer installed version under `<root>/versions` before opening the window.
    boot_handoff_or_continue();

    // Honor `--skip-update-check` and the persisted `auto_check_updates` user preference.
    if skip_network || !store.desktop.auto_check_updates {
        return UpdateCheckOutcome::UpToDate;
    }

    // The background checks and downloads are the updater service's (app/updates.rs), started
    // by the caller once the window exists; here only the channel is read for the log line.

    let env_map: BTreeMap<String, String> = env::vars().collect();
    let channel = normalize_channel(Some(&store.desktop.update_channel)).to_string();
    if let Some(feed_file) = env_map.get("BFE_UPDATE_FEED_FILE").map(PathBuf::from) {
        return check_local_feed_file(&feed_file, &channel);
    }

    // Resolve the canonical channel feed URL (`BFE_UPDATE_FEED`, `BFE_UPDATE_FEED_URL`, or built-in `FEED`).
    let base_url = env_map
        .get("BFE_UPDATE_FEED")
        .or_else(|| env_map.get("BFE_UPDATE_FEED_URL"))
        .cloned()
        .unwrap_or_else(|| FEED.to_string());
    let Ok(feed_url) = join_url(&base_url, &format!("updates/{channel}.json")) else {
        return UpdateCheckOutcome::OfflineSkipped("invalid update feed URL".to_string());
    };

    // Perform feed verification on a detached worker thread with a strict 1500 ms recv timeout.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = fetch_and_check_feed(&feed_url, &channel);
        let _ = tx.send(res);
    });

    match rx.recv_timeout(Duration::from_millis(1500)) {
        Ok(outcome) => outcome,
        Err(_) => UpdateCheckOutcome::OfflineSkipped("update check timed out".to_string()),
    }
}

/// Whether the prepared `family` tree in `root` was made with the Enhanced sound (`extras.enhancedSound` in its
/// record), when the record says.
fn recorded_enhanced_sound(root: &Path, family: bfe_family::GameFamily) -> Option<bool> {
    let path = bfe_content::layout::family_dir(root, family).join(bfe_content::layout::prepare_state_file(family));
    let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    record["extras"]["enhancedSound"].as_bool()
}

/// Keep explicit maintenance and updates of completed libraries on their full plans.
/// A stopped first preparation can still take the same short path on resume.
/// So does a library that still had optional work left for the menus, whatever its record says:
/// this version may have changed its core, which then shows its progress like any other. A small
/// computer finishes everything first (`finish_first`), unless its player went on without it before.
fn core_first(queue: &super::first_run::PrepQueue, target: &Path, pending: bool) -> bool {
    !queue.from_manage && !queue.rebuild_beside && !queue.deferring
        && (pending || !queue.finish_first && !super::first_run::recorded_complete(target, queue.running))
}

fn queue_for_menu(store: &mut AppSettingsStore, target: &Path, family: bfe_family::GameFamily, game: &Path) {
    super::optional_later::queue_game(&store.paths.user_data, target, family, game);
    store.desktop.set_game_dir_for(family, Some(game.to_string_lossy().into_owned()));
}

fn has_prepared_sound(dir: &Path, swbf2: bool, enhanced: bool) -> bool {
    enhanced && dir.join("audio/enhanced").is_dir()
        || !swbf2 && (dir.join("audio/index.json").is_file()
            || dir.join(".prepare.json").is_file() && dir.join("audio").is_dir())
}

/// The games whose prepared sound the library `dir` keeps up to date, 2004 first: the 2004 game's
/// at its top, and the 2005 tree's (`swbf2/.content`, where its record and its Enhanced sound are).
fn sound_families(dir: &Path, enhanced: bool) -> Vec<bfe_family::GameFamily> {
    let tree = bfe_content::layout::family_dir(dir, bfe_family::GameFamily::Swbf2);
    let swbf2 = tree.join(".prepare-swbf2.json").is_file() && has_prepared_sound(&tree, true, enhanced);
    [
        has_prepared_sound(dir, false, enhanced).then_some(bfe_family::GameFamily::Swbf1),
        swbf2.then_some(bfe_family::GameFamily::Swbf2),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The games whose prepared sound the menu keeps up to date behind itself, 2004 first: it runs
/// [`menu_sound_session`] for each in turn at every start. The Enhanced sound is verified
/// there and never before the menu: on a library with no verification record on this computer
/// (copied from another one, moved, or its record lost) that reads every enhanced file,
/// seconds on a fast drive and minutes on a slow one, and the menu waited for it.
pub(super) fn menu_sound_families(dir: &Path, store: &AppSettingsStore) -> Vec<bfe_family::GameFamily> {
    sound_families(dir, store.desktop.enhanced_sound != Some(false))
}

/// The menu owns this optional preparation session. Dropping it also stops its encoders. It
/// keeps the sound of `family`'s tree in the library `dir`, its Enhanced sound included.
pub(super) fn menu_sound_session(dir: &Path, family: bfe_family::GameFamily, store: &AppSettingsStore) -> Option<PrepareSession> {
    sound_session_for(dir, family, store, store.desktop.enhanced_sound != Some(false))
}

/// The games of the library `content` whose sound update of this release has a part to run
/// before the menu, as a step the player sees by name: the battle sound's manifests, which the
/// 2004 game alone has and which take about a second. A game that is due and not named here
/// has nothing to wait for (its Enhanced sound is the menu's to verify).
fn sound_updates_before_the_menu(content: &Path, store: &AppSettingsStore) -> Vec<bfe_family::GameFamily> {
    let quick = sound_families(content, false);
    sound_updates_due(content, store).into_iter().filter(|family| quick.contains(family)).collect()
}

/// A session that keeps the sound of `family`'s tree in the library `dir` up to date; `enhanced`
/// says whether it verifies the Enhanced sound too.
fn sound_session_for(dir: &Path, family: bfe_family::GameFamily, store: &AppSettingsStore, enhanced: bool) -> Option<PrepareSession> {
    let swbf2 = family == bfe_family::GameFamily::Swbf2;
    let resources = super::settings::application_resources();
    let platform = current_platform_str().to_string();
    let tools = toolchain_paths(&ToolchainOptions {
        packaged: resources.is_some(), resources_path: resources,
        project_root: store.paths.project_root.clone(), platform: platform.clone(), arch: current_arch_str().to_string(),
    });
    let mut env: BTreeMap<_, _> = env::vars().collect();
    env.insert("BFE_FAMILY".into(), if swbf2 { "swbf2" } else { "swbf1" }.into());
    let options = PrepareSpawnOptions {
        // The copy of that game; the tools find its tree under the library (`swbf2/.content` for 2005).
        toolchain: tools, game_dir: store.desktop.game_dir_for(family).map(PathBuf::from).unwrap_or_default(),
        content_dir: dir.to_owned(), env, platform, include_add_ons: true, enhanced_sound: enhanced, plan_only: false,
        family,
    };
    let log = store.paths.prepare_log_file.with_file_name("sound-maintenance.log");
    PrepareSession::start_sound_maintenance(options, log).map_err(|error| {
        eprintln!("Sound maintenance deferred: {error}");
    }).ok()
}

/// Decides whether a verified release feed payload offers an update for `current_version`
/// on `platform`. A release whose build for `platform` has not been published yet (for
/// example, a signed macOS build that follows Windows and Linux) counts as up to date.
fn evaluate_feed_payload(
    payload: &ChannelPayload,
    current_version: &str,
    platform: Option<&str>,
) -> UpdateCheckOutcome {
    if !is_newer(&payload.release.version, current_version) {
        return UpdateCheckOutcome::UpToDate;
    }
    let Some(plat) = platform else {
        return UpdateCheckOutcome::UpToDate;
    };
    if !payload.release.platforms.contains_key(plat) {
        return UpdateCheckOutcome::UpToDate;
    }
    UpdateCheckOutcome::UpdateAvailable {
        version: payload.release.version.clone(),
        kind: "release".to_string(),
    }
}

/// Reads, parses, and verifies a local Ed25519-signed release feed JSON file (`path`)
/// and selects any newer update target for the running version and platform.
fn check_local_feed_file(path: &Path, _channel: &str) -> UpdateCheckOutcome {
    // Read the JSON text from disk; treat missing files as offline/skipped.
    let Ok(raw) = std::fs::read_to_string(path) else {
        return UpdateCheckOutcome::OfflineSkipped("missing feed file".to_string());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return UpdateCheckOutcome::OfflineSkipped("malformed feed JSON".to_string());
    };
    // Verify the Ed25519 envelope signature against `default_keys()` and compare versions.
    let Ok(payload) = verify_envelope(&val, &default_keys()) else {
        return UpdateCheckOutcome::OfflineSkipped(
            "feed signature verification failed".to_string(),
        );
    };
    let plat = platform_key(env::consts::OS, env::consts::ARCH);
    evaluate_feed_payload(&payload, &release_mark(), plat)
}

/// Fetches and verifies `feed_url` when pointed at a local `file://` URI, or skips
/// immediately when offline.
fn fetch_and_check_feed(feed_url: &str, channel: &str) -> UpdateCheckOutcome {
    // Only local `file://` endpoints are inspected synchronously here; remote
    // HTTP/HTTPS channels are handled by `schedule_background_check()`.
    if let Some(local_path) = feed_url.strip_prefix("file://") {
        return check_local_feed_file(Path::new(local_path), channel);
    }
    UpdateCheckOutcome::OfflineSkipped("offline or no local feed configured".to_string())
}

/// Checks for the common manifest required to load prepared 2004 content.
pub fn is_usable_content_dir(dir: &Path) -> bool {
    // Prepared 2004 content always contains a regular `common/common.json` file
    // and never carries a `swbf2` family marker.
    !bfe_content::layout::is_swbf2_marked_dir(dir)
        && dir.join("common").join("common.json").is_file()
}

/// High-level state of startup content resolution and background preparation.
///
/// Driven each frame by `AppState::StartupLoader` in `app/mod.rs` until `Ready(PathBuf)`
/// is reached and `ShellHost::load_prepared_content` transitions into `AppState::Shell`.
#[allow(clippy::large_enum_variant)]
pub enum StartupContentState {
    /// Discovery runs before any content exists, while the window paints.
    /// The search only changes desktop settings; it hands back those, never the whole store, so a choice made
    /// while it ran (the first run's measured graphics preset) is not undone.
    Searching(mpsc::Receiver<(Box<StartupContentState>, bfe_desktop::settings::DesktopSettings)>),
    /// Prepared content is ready at the given directory path.
    Ready(PathBuf),
    /// `PrepareSession` is actively building prepared content on a background worker thread.
    Preparing {
        /// Active background preparation session handle (`bfe-desktop`).
        session: PrepareSession,
        /// Most recent progress snapshot received from `session.events`.
        latest: PrepareSnapshot,
        /// Destination directory where prepared assets are being written.
        target_dir: PathBuf,
        /// Wall-clock timestamp when preparation started.
        started_at: Instant,
        /// The games this run prepares: the one running, the ones done and the ones after it.
        queue: super::first_run::PrepQueue,
        /// The record that the Enhanced sound stage runs, which only a run the system ends leaves.
        sound: super::sound_stage::Mark,
    },
    /// A checked content export is staged without blocking the window.
    /// An import or export running on a worker thread (`transfer`).
    Transfer(Box<super::first_run::TransferWork>),
    /// Interactive first-run discovery, confirmation, validation or failure.
    FirstRun(Box<super::first_run::Setup>),
    /// A new release updates the prepared sound files once, as a named step before the menu.
    UpdatingSound {
        session: PrepareSession,
        latest: PrepareSnapshot,
        content: PathBuf,
        /// The game whose sound this session updates; the library's other game follows it.
        family: bfe_family::GameFamily,
        started_at: Instant,
    },
}

/// The window exists and draws: says so to a version that started this one (`BFE_LAUNCH_TOKEN`,
/// the hand-off and the restart into an update wait for it) and schedules the 10-second update
/// settlement. Once per run; every frame of the start-up screens calls it.
pub fn window_up() {
    static LAUNCH_LIFECYCLE: std::sync::Once = std::sync::Once::new();
    LAUNCH_LIFECYCLE.call_once(|| {
        bfe_desktop::launch::ready();
        bfe_desktop::launch::schedule_settle();
    });
}

/// Where the release that last updated a content folder's sound files is recorded, in the user
/// folder: `{"content": <folder>, "release": <version>, "games": ["swbf1", "swbf2"]}`, the games
/// it updated (a mark without `games`, from before both games' sound was kept, covers both).
const SOUND_MARK_FILE: &str = "sound-maintenance.json";

/// The release this program is: the packaged release's version, else the crate's.
fn release_mark() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .and_then(|dir| bfe_desktop::launch::read_release_info(&dir).version)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

const BOTH_GAMES: [bfe_family::GameFamily; 2] = [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2];

/// The games whose sound files of `content` this release has updated.
fn sound_updated(content: &Path, store: &AppSettingsStore) -> Vec<bfe_family::GameFamily> {
    let mark: Option<serde_json::Value> = std::fs::read_to_string(store.paths.user_data.join(SOUND_MARK_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let Some(mark) = mark.filter(|mark| {
        mark["release"].as_str() == Some(release_mark().as_str())
            && mark["content"].as_str() == Some(content.to_string_lossy().as_ref())
    }) else {
        return Vec::new();
    };
    match mark["games"].as_array() {
        None => BOTH_GAMES.to_vec(),
        Some(games) => BOTH_GAMES.into_iter().filter(|family| games.iter().any(|g| g.as_str() == Some(family.as_str()))).collect(),
    }
}

/// The games of `content` whose prepared sound this release has not updated yet, 2004 first.
fn sound_updates_due(content: &Path, store: &AppSettingsStore) -> Vec<bfe_family::GameFamily> {
    let done = sound_updated(content, store);
    let enhanced = store.desktop.enhanced_sound != Some(false);
    sound_families(content, enhanced).into_iter().filter(|family| !done.contains(family)).collect()
}

fn write_sound_mark(content: &Path, games: &[bfe_family::GameFamily], store: &AppSettingsStore) {
    let games: Vec<&str> = games.iter().map(|family| family.as_str()).collect();
    let body = serde_json::json!({"content": content.to_string_lossy(), "release": release_mark(), "games": games});
    let _ = bfe_storage::write_text_record(
        &store.paths.user_data.join(SOUND_MARK_FILE),
        body.to_string().as_bytes(),
        |text| serde_json::from_str::<serde_json::Value>(text).is_ok(),
    );
}

/// Records that this release updated the sound files of every game of `content` (or prepared them itself).
pub fn record_sound_update(content: &Path, store: &AppSettingsStore) {
    write_sound_mark(content, &BOTH_GAMES, store);
}

/// Records that this release updated the sound files of `family` in `content`.
fn record_sound_family(content: &Path, family: bfe_family::GameFamily, store: &AppSettingsStore) {
    let mut games = sound_updated(content, store);
    if !games.contains(&family) {
        games.push(family);
    }
    write_sound_mark(content, &games, store);
}

impl StartupContentState {
    /// The sound update of the next game of `content` this release has not updated (the 2004
    /// game's, then the 2005 game's), or the menu when none is left. Only the part that is quick
    /// runs here ([`sound_updates_before_the_menu`]); a game with none, or whose update cannot
    /// start, is marked as done: the menu's own sessions verify every game's Enhanced sound.
    fn next_sound_update(content: PathBuf, store: &AppSettingsStore) -> Self {
        let before_the_menu = sound_updates_before_the_menu(&content, store);
        for family in sound_updates_due(&content, store) {
            let session = before_the_menu.contains(&family).then(|| sound_session_for(&content, family, store, false)).flatten();
            match session {
                Some(session) => {
                    let latest = bfe_desktop::prepare::create_snapshot();
                    return Self::UpdatingSound { session, latest, content, family, started_at: Instant::now() };
                }
                None => record_sound_family(&content, family, store),
            }
        }
        Self::Ready(content)
    }

    pub fn begin(cli_content_dir: Option<&Path>, store: &AppSettingsStore) -> Self {
        let (tx, rx) = mpsc::channel();
        let cli = cli_content_dir.map(Path::to_path_buf);
        let mut snapshot = store.clone();
        thread::spawn(move || {
            // This computer's speed, measured here so the drawing thread never waits for it.
            super::pace::computer();
            let state = Self::resolve(cli.as_deref(), &mut snapshot);
            // A prepared 2005 tree without the water records of its worlds, the pieces its units
            // break into or its energy materials' pulse values: the menu writes them, whichever way
            // the content was found.
            if let Self::Ready(dir) = &state {
                let generation = super::optional_later::tools_generation(&snapshot.paths.project_root);
                super::optional_later::note_swbf2_water(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_pieces(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_energy(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_attached(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_haze(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_domes(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_movies(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_reticles(&snapshot.paths.user_data, dir, generation);
                super::optional_later::note_swbf2_music(&snapshot.paths.user_data, dir, generation);
            }
            let _ = tx.send((Box::new(state), snapshot.desktop));
        });
        Self::Searching(rx)
    }

    /// Resolves startup content from CLI override, environment, `DesktopSettings`,
    /// or `bfe_desktop::prepare::resolve_startup_content`.
    pub fn resolve(cli_content_dir: Option<&Path>, store: &mut AppSettingsStore) -> Self {
        // Locate `tools/content-version.json` if present so `resolve_startup_content` can verify stamps.
        let tools_dir = store.paths.project_root.join("tools");
        let tools_opt = tools_dir
            .join("content-version.json")
            .is_file()
            .then_some(tools_dir.as_path());

        // 1. Honor an explicit `--content-dir` / positional CLI path if it is already usable: one
        //    with the 2004 game, or one holding only the 2005 game, which the saved library's
        //    checks below then take (an update first, when one is due).
        if let Some(explicit) = cli_content_dir {
            let with_2004 = is_usable_content_dir(explicit);
            if with_2004 || super::games::prepared_games(explicit, tools_opt).swbf2 {
                // A folder already saved (under either key) is not a change: nothing is written.
                let saved = store.desktop.chosen_content_dir.as_deref().or(store.desktop.content_dir.as_deref());
                if saved.map(Path::new) != Some(explicit) {
                    store.desktop.chosen_content_dir = Some(explicit.to_string_lossy().into_owned());
                    let _ = store.save_desktop();
                }
                if with_2004 {
                    return Self::Ready(explicit.to_path_buf());
                }
            }
        }

        // 2. Collect candidate content directories from `DesktopPaths` and development worktrees.
        let env_map: BTreeMap<String, String> = env::vars().collect();
        let home = env_map
            .get("HOME")
            .or_else(|| env_map.get("USERPROFILE"))
            .map(PathBuf::from);
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let exe_path = env::current_exe().unwrap_or_else(|_| cwd.join("bfe-client"));
        // Saved folders that are gone are looked for where they moved before anything reads them:
        // a library is never prepared again because a path changed.
        super::moved::repoint_saved(store, home.as_deref(), current_platform_str());
        let found_dir = store.desktop.found_content_dir.as_ref().map(PathBuf::from);
        let home_ref = home.as_deref().unwrap_or(cwd.as_path());
        let mut likely = likely_content_dirs(
            found_dir.as_deref(),
            false,
            &store.paths.project_root,
            &exe_path,
            None,
            home_ref,
        );
        // The default data folder too: a library that came there with the user folder (another
        // computer, a renamed user) while the settings name another folder is found and played.
        if !likely.contains(&store.paths.managed_content_dir) {
            likely.push(store.paths.managed_content_dir.clone());
        }

        // A re-preparation whose core was done when the app closed (or was ended, or the computer
        // went off) is finished now, as PLAY NOW would have: the core recorded as complete, swapped
        // in, the menu next, the optional work left for the menu.
        if let Some(state) = Self::finish_staged_core(store) {
            return state;
        }
        // Clean up any leftover sibling staging folders from an interrupted re-preparation.
        bfe_desktop::reprepare::cleanup_stale_staging(&store.paths.managed_content_dir);
        if let Some(dir) = store
            .desktop
            .chosen_content_dir
            .as_deref()
            .or(store.desktop.content_dir.as_deref())
            .map(Path::new)
        {
            bfe_desktop::reprepare::cleanup_stale_staging(dir);
        }

        // A saved library takes priority over other copies found on this computer.
        // The 2004 discovery below cannot recognize a library holding only the 2005 game.
        let saved = store.desktop.chosen_content_dir.as_deref()
            .or(store.desktop.content_dir.as_deref())
            .map(PathBuf::from);
        // A 2005 library whose record an earlier version left unfinished with every file there is
        // complete again before anything reads it: the saved one, and the one in the default place.
        for dir in saved.as_deref().into_iter().chain([store.paths.content_root.as_path(), store.paths.managed_content_dir.as_path()]) {
            super::games::restore_swbf2(dir, tools_opt);
        }
        if let Some(dir) = saved.as_deref() {
            if !is_usable_content_dir(dir) && super::games::prepared_games(dir, tools_opt).swbf2 {
                // Prepared by an older generation, with a copy of the game here: it is brought up to date by
                // itself, as a library holding both games is below (the older tree plays until then).
                let swbf2 = super::games::find_swbf2(
                    dir,
                    store.desktop.game_dir_for(bfe_family::GameFamily::Swbf2),
                    home.as_deref(),
                    current_platform_str(),
                    &env_map,
                    tools_opt,
                );
                super::moved::adopt_found(store, bfe_family::GameFamily::Swbf2, &swbf2.installs);
                if swbf2.continues()
                    && !super::optional_later::queued_for(&store.paths.user_data, dir, bfe_family::GameFamily::Swbf2)
                {
                    let mut setup = super::first_run::Setup::confirm_games(Vec::new(), swbf2.installs, store);
                    setup.resume = true;
                    setup.only = Some(bfe_family::GameFamily::Swbf2);
                    setup.back = Some(dir.to_path_buf());
                    return Self::FirstRun(Box::new(setup));
                }
                if let Ok(changed) = bfe_desktop::reprepare::normalize_swbf2_library_in_place(dir) {
                    if changed > 0 {
                        eprintln!("game content: normalized {changed} legacy 2005 file(s) in place");
                    }
                }
                return Self::Ready(dir.to_path_buf());
            }
        }

        // 3. Query `bfe_desktop::prepare::resolve_startup_content` to pick prepared content or raw install.
        match resolve_startup_content(
            &store.desktop_store,
            &likely,
            home.as_deref(),
            current_platform_str(),
            &env_map,
            tools_opt,
        ) {
            Ok(res) => {
                // The 2005 game, looked for beside the released 2004 search where this build
                // plays it. Its tree sits in the content folder the menu opens.
                let root = res.content.as_ref().map(|content| content.dir.as_path()).unwrap_or_else(|| {
                    // A library with only Battlefront II has no 2004 content record.
                    store.desktop.chosen_content_dir.as_deref().into_iter()
                        .chain(store.desktop.content_dir.as_deref())
                        .map(Path::new)
                        .chain([store.paths.content_root.as_path()])
                        .find(|path| bfe_content::layout::family_dir(path, bfe_family::GameFamily::Swbf2).is_dir())
                        .unwrap_or(&store.paths.managed_content_dir)
                }).to_path_buf();
                // (The folder the 2004 search found may be none of those looked at above.)
                super::games::restore_swbf2(&root, tools_opt);
                let swbf2 = super::games::find_swbf2(
                    &root,
                    store.desktop.game_dir_for(bfe_family::GameFamily::Swbf2),
                    home.as_deref(),
                    current_platform_str(),
                    &env_map,
                    tools_opt,
                );
                // A saved copy that is gone is the one the store search found now.
                super::moved::adopt_found(store, bfe_family::GameFamily::Swbf1, &res.installs);
                super::moved::adopt_found(store, bfe_family::GameFamily::Swbf2, &swbf2.installs);
                // A preparation that was started and did not finish, or content an update made
                // out of date for the copy it came from, continues without a question.
                let resume = store.desktop.preparing_content_dir.is_some()
                    || res.mode == StartupMode::Prepare
                    || swbf2.resumable;
                // The next start searches the folder found here first: saved only when it changes.
                if let Some(content) = res.content {
                    let found = content.dir.to_string_lossy().into_owned();
                    if store.desktop.found_content_dir.as_deref() != Some(found.as_str()) {
                        store.desktop.found_content_dir = Some(found);
                        let _ = store.save_desktop();
                    }
                    // A 2005 preparation stopped before it finished continues by itself, as a 2004
                    // one does: its copy is checked and prepared without a question, then the
                    // menu opens with both games.
                    // (One the player left to the menu's background work, PLAY NOW with both games, is
                    // continued there instead.)
                    if swbf2.continues()
                        && !super::optional_later::queued_for(&store.paths.user_data, &content.dir, bfe_family::GameFamily::Swbf2)
                    {
                        let mut setup = super::first_run::Setup::confirm_games(Vec::new(), swbf2.installs, store);
                        setup.resume = true;
                        setup.only = Some(bfe_family::GameFamily::Swbf2);
                        setup.back = Some(content.dir);
                        return Self::FirstRun(Box::new(setup));
                    }
                    if swbf2.prepared {
                        if let Ok(changed) =
                            bfe_desktop::reprepare::normalize_swbf2_library_in_place(&content.dir)
                        {
                            if changed > 0 {
                                eprintln!(
                                    "game content: normalized {changed} legacy 2005 file(s) in place"
                                );
                            }
                        }
                    }
                    return Self::Ready(content.dir);
                }
                // One game ready is enough for the menu: the other is added from there.
                if swbf2.prepared {
                    if let Ok(changed) =
                        bfe_desktop::reprepare::normalize_swbf2_library_in_place(&root)
                    {
                        if changed > 0 {
                            eprintln!(
                                "game content: normalized {changed} legacy 2005 file(s) in place"
                            );
                        }
                    }
                    return Self::Ready(root);
                }
                // Check newly detected copies first. Only the player's PREPARE reads archives.
                let copies = if res.installs.is_empty() { res.install.into_iter().collect() } else { res.installs };
                let mut setup = if copies.is_empty() && swbf2.installs.is_empty() {
                    super::first_run::Setup::missing(res.mode == StartupMode::Outdated)
                } else {
                    let mut setup = super::first_run::Setup::confirm_games(copies, swbf2.installs, store);
                    setup.resume = resume;
                    setup
                };
                setup.offer_steam(store);
                Self::FirstRun(Box::new(setup))
            }
            Err(err) => {
                let mut model = super::first_run::Setup::missing(false);
                model.message = Some(say!("Battlefront Eternal could not look for its game files: {error}", error = err));
                Self::FirstRun(Box::new(model))
            }
        }
    }

    /// The first staging folder beside the libraries this program knows whose core is done
    /// ([`bfe_desktop::reprepare::CORE_DONE_FILE`]), started on its short finishing run.
    fn finish_staged_core(store: &mut AppSettingsStore) -> Option<Self> {
        let mut roots = vec![store.paths.managed_content_dir.clone()];
        roots.extend(store.desktop.chosen_content_dir.as_deref().or(store.desktop.content_dir.as_deref()).map(PathBuf::from));
        roots.dedup();
        for root in roots {
            for (stage, record) in bfe_desktop::reprepare::take_finished_cores(&root) {
                let Some(family) = bfe_family::GameFamily::parse(&record.family) else { continue };
                let target = PathBuf::from(&record.target);
                let game = PathBuf::from(&record.game);
                eprintln!(
                    "game content: finishing {} in {} (its core was done when the app last closed; try {})",
                    family.as_str(), stage.display(), record.tries,
                );
                let queue = super::first_run::PrepQueue {
                    running: family,
                    resumed: true,
                    deferring: true,
                    rebuild_beside: true,
                    staging: Some(stage),
                    back: Some(target.clone()),
                    book: super::pace::load_book(&store.paths.user_data),
                    ..Default::default()
                };
                match Self::start_games(queue, &game, &target, store) {
                    Ok(state) => return Some(state),
                    Err(error) => eprintln!("game content: could not finish the staged {}: {error}", family.as_str()),
                }
            }
        }
        None
    }

    /// Starts a background [`PrepareSession`] from `game_dir` into `target_dir`.
    ///
    /// ## Background Preparation Pipeline
    /// - Resolves platform extraction binaries via [`bfe_desktop::prepare::toolchain_paths`].
    /// - Spawns [`PrepareSession::start`] with `include_add_ons: true` and persists
    ///   `game_dir` / `preparing_content_dir` into `DesktopSettings`.
    pub fn start_prepare(
        game_dir: &Path,
        target_dir: &Path,
        store: &mut AppSettingsStore,
    ) -> Result<Self, String> {
        Self::start_games(
            super::first_run::PrepQueue {
                running: bfe_family::GameFamily::Swbf1,
                finish_first: super::pace::finishes_first(),
                ..Default::default()
            },
            game_dir,
            target_dir,
            store,
        )
    }

    /// Starts preparing `queue.running` from `game_dir` into `target_dir`; the games in
    /// `queue.next` follow it, each when the one before is complete.
    pub fn start_games(
        mut queue: super::first_run::PrepQueue,
        game_dir: &Path,
        target_dir: &Path,
        store: &mut AppSettingsStore,
    ) -> Result<Self, String> {
        use super::sound_stage::{self, Next};
        let family = queue.running;
        if queue.rebuild_beside && queue.staging.is_none() {
            bfe_desktop::reprepare::cleanup_stale_staging(target_dir);
            let stage = bfe_desktop::reprepare::create_staging_dir(target_dir, family)?;
            queue.staging = Some(stage);
        }
        let pending = super::optional_later::pending_for(&store.paths.user_data, target_dir, family);
        queue.core_first = core_first(&queue, target_dir, pending);
        if queue.core_first && pending {
            eprintln!("preparation: {} has optional work left for later; the game opens after the core", family.as_str());
        }
        // A game that already played is brought up to date before the menus, never behind them, and a
        // small computer leaves no whole game to them.
        queue.here = queue.next.iter().map(|(next, ..)| *next)
            .filter(|next| queue.finish_first || super::first_run::recorded_complete(target_dir, *next)).collect();
        // A whole library of earlier tools that a start prepares again by itself: this version
        // changed what is prepared, and the screen says it is updating (what the player starts
        // from YOUR GAME CONTENT, a rebuild beside the library and PLAY NOW's short run are
        // something else, and so is a library of these tools that has lost files).
        queue.updating = !queue.deferring
            && !queue.from_manage
            && !queue.rebuild_beside
            && super::first_run::whole_from_earlier_tools(target_dir, family, super::games::tools_dir(store).as_deref());
        if queue.updating {
            eprintln!("preparation: the {} library was complete; this version updates it", family.as_str());
        }
        // After a sound stage the system ended, the stage runs narrower; at the floor the
        // Enhanced sound is left out for now and the game plays the Classic sound.
        let mut width = 1.;
        // A core run has no sound stage. Leave any backoff record for the menu.
        if store.desktop.enhanced_sound != Some(false) && !queue.deferring && !queue.core_first {
            match sound_stage::next(&store.paths.user_data) {
                Next::Width(w) => width = w,
                Next::LeaveOut => {
                    eprintln!("Enhanced sound left out for now: the system ended the last three sound stages");
                    store.desktop.enhanced_sound = Some(false);
                    queue.sound_left_out = true;
                }
                Next::TooSlow => {
                    eprintln!("Enhanced sound left out for now: the last sound stage was far too slow and was stopped");
                    store.desktop.enhanced_sound = Some(false);
                    queue.sound_left_out = true;
                    queue.sound_too_slow = true;
                }
            }
        }
        let write_dir = queue.staging.as_deref().unwrap_or(target_dir);
        let mut options = super::first_run::options_for(family, game_dir, write_dir, store, false);
        // A tree prepared without the Enhanced sound (its tools were not there) is brought up to date the same
        // way unless the player chose it since: asking again for steps this computer cannot run would end the
        // update on "tools missing" with a 2005 game that played before it.
        if store.desktop.enhanced_sound.is_none() && recorded_enhanced_sound(target_dir, family) == Some(false) {
            eprintln!("preparation: {} was prepared without the Enhanced sound; it stays so", family.as_str());
            options.enhanced_sound = false;
        }
        if queue.deferring || queue.core_first {
            options.env.insert("BFE_DEFER_EXTRAS".into(), "1".into());
        }
        if queue.from_manage && queue.resumed {
            options.env.insert("BFE_VERIFY_OUTPUTS".into(), "1".into());
        }
        if width < 1. {
            eprintln!("Enhanced sound stage at {width} of its width after a run the system ended");
            options.env.insert(sound_stage::WIDTH_ENV.into(), width.to_string());
        }
        // Spawn the background preparation pipeline and record its initial snapshot.
        let session = match PrepareSession::start_with_timings(
            options,
            Some(store.paths.timings_file.clone()),
            Some(store.paths.prepare_log_file.clone()),
        ) {
            Ok(session) => session,
            Err(err) => {
                if let Some(stage) = queue.staging.take() {
                    bfe_desktop::reprepare::discard_staging(&stage);
                }
                return Err(err);
            }
        };
        let latest = session
            .snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| bfe_desktop::prepare::create_snapshot());
        store.desktop.set_game_dir_for(
            family,
            Some(game_dir.to_string_lossy().into_owned()),
        );
        if queue.staging.is_none() {
            store.desktop.preparing_content_dir = Some(target_dir.to_string_lossy().into_owned());
        }
        let _ = store.save_desktop();
        Ok(Self::Preparing {
            session,
            latest,
            target_dir: target_dir.to_path_buf(),
            started_at: Instant::now(),
            queue,
            sound: sound_stage::Mark::new(&store.paths.user_data, width),
        })
    }

    /// Polls any running background `PrepareSession` without blocking.
    /// Returns `Some(ready_dir)` once preparation reaches a playable/complete state.
    pub fn poll(&mut self, store: &mut AppSettingsStore) -> Option<PathBuf> {
        window_up();

        if let Self::Searching(rx) = self {
            if let Ok((state, desktop)) = rx.try_recv() {
                store.adopt_desktop(desktop);
                *self = *state;
                // The first start of a new release updates the prepared sound files once, before
                // the menu, as a step the player sees by name: the part that is quick (the menu
                // then verifies the Enhanced sound behind itself, as at every start).
                if let Self::Ready(content) = self {
                    let content = content.clone();
                    *self = Self::next_sound_update(content, store);
                }
            }
            return None;
        }
        if let Self::UpdatingSound { session, latest, content, family, .. } = self {
            while let Ok(snap) = session.events.try_recv() {
                *latest = snap;
            }
            // The session reports the end only once its tools have exited, so letting it go
            // cannot stop them mid-write.
            let ended = latest.status.clone();
            if matches!(ended.as_str(), "done" | "failed" | "cancelled") {
                let content = content.clone();
                if ended == "done" {
                    record_sound_family(&content, *family, store);
                    // The library's other game, when it has sound this release has not updated.
                    *self = Self::next_sound_update(content, store);
                } else {
                    eprintln!("Sound update before the menu ended {ended}; the menu runs it again");
                    *self = Self::Ready(content);
                }
            }
            return None;
        }
        if let Self::Transfer(work) = self {
            if let Some(result) = work.poll() {
                use super::first_run::{Setup, TransferEnd};
                use bfe_shell::screens::TransferKind;
                let operation = work.operation();
                let in_use = work.content().map(Path::to_path_buf);
                let mut end = TransferEnd {
                    failed: false,
                    operation,
                    file: None,
                    content: in_use,
                };
                let message = match (result, operation) {
                    (Ok(path), TransferKind::Import) => {
                        // makes the imported folder the content in use; whether it is
                        // current is decided when MAIN MENU runs the startup check.
                        store.desktop.chosen_content_dir =
                            Some(path.to_string_lossy().into_owned());
                        store.desktop.preparing_content_dir = None;
                        let _ = store.save_desktop();
                        end.file = Some(path.to_string_lossy().into_owned());
                        end.content = Some(path);
                        "The prepared files are checked and in place. You can play without installing or preparing the original game on this computer.".to_string()
                    }
                    (Ok(path), TransferKind::Export) => {
                        end.file = Some(path.to_string_lossy().into_owned());
                        "Your prepared maps, enhanced media and preparation records are ready to copy to another computer.".to_string()
                    }
                    (Err(error), _) => {
                        end.failed = true;
                        error
                    }
                };
                let mut setup = Setup::missing(false);
                setup.message = Some(message);
                setup.transfer = Some(end);
                *self = Self::FirstRun(Box::new(setup));
            }
            return None;
        }
        if let Self::FirstRun(model) = self {
            model.poll_steam(store);
            model.poll();
            return None;
        }
        let Self::Preparing {
            session,
            latest,
            target_dir,
            queue,
            sound,
            ..
        } = self
        else {
            return None;
        };

        // Drain all queued progress snapshots from the background preparation worker.
        let mut changed = false;
        while let Ok(snap) = session.events.try_recv() {
            *latest = snap;
            changed = true;
        }
        if changed {
            sound.started(&latest.steps);
        }
        // The time left the screen shows moves steadily from frame to frame.
        let now = Instant::now();
        if changed || queue.heard.is_none() {
            queue.heard = Some(now);
        }
        // PLAY NOW: once the stopped tools have exited (and the 2005 tree's lock with them), a
        // short run records the finished core as complete, the optional work left for later.
        if queue.play_now {
            if session.exited() {
                let Some(game) = latest.game.as_ref().map(PathBuf::from) else {
                    let mut setup = super::first_run::Setup::failure(plain_failure("Preparation ended without a completion event"), None, latest.logs.clone());
                    setup.back = queue.back.clone();
                    *self = Self::FirstRun(Box::new(setup));
                    return None;
                };
                let target = target_dir.clone();
                let mut queue = std::mem::take(queue);
                let back = queue.back.clone();
                // The games chosen after this one are prepared in the background in the menus
                // (a re-preparation beside the library leaves them to YOUR GAME CONTENT).
                let core_done = super::first_run::core_ready(latest);
                let mut later: Vec<(bfe_family::GameFamily, PathBuf)> = queue.next.drain(..).map(|(f, g, _)| (f, g)).collect();
                if !core_done {
                    // PLAY NOW with an earlier game ready: this one goes to the background too.
                    later.insert(0, (queue.running, game.clone()));
                }
                if queue.staging.is_none() {
                    for (family, copy) in &later {
                        queue_for_menu(store, &target, *family, copy);
                    }
                } else if !later.is_empty() {
                    eprintln!("preparation: PLAY NOW leaves {} for YOUR GAME CONTENT",
                        later.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "));
                }
                if !later.is_empty() {
                    eprintln!("preparation: {} continue in the background in the menus",
                        later.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "));
                }
                if !core_done {
                    // Nothing of this game to record: the menu opens with the games already ready.
                    if let Some(stage) = queue.staging.take() {
                        bfe_desktop::reprepare::discard_staging(&stage);
                    }
                    store.desktop.preparing_content_dir = None;
                    let _ = store.save_desktop();
                    record_sound_update(&target, store);
                    *self = Self::Ready(target.clone());
                    return Some(target);
                }
                let _ = store.save_desktop();
                queue.play_now = false;
                queue.deferring = true;
                queue.resumed = true;
                queue.shown_left = None;
                queue.heard = None;
                queue.shown_moved = None;
                queue.promised = None;
                queue.slow = super::first_run::Slow::No;
                eprintln!("preparation: PLAY NOW, recording the finished core of {} as complete", queue.running.as_str());
                match Self::start_games(queue, &game, &target, store) {
                    Ok(state) => *self = state,
                    Err(error) => {
                        let mut setup = super::first_run::Setup::failure(plain_failure(&error), Some(game), Vec::new());
                        setup.back = back;
                        *self = Self::FirstRun(Box::new(setup));
                    }
                }
            }
            return None;
        }
        let work = super::first_run::work(latest, queue.running, Some(&queue.book));
        // The steady countdown starts once the tools have planned the work: before that there is
        // no estimate to hold to.
        let planned = work.measured && work.left > 0.;
        let before = queue.shown_left.map(|shown| shown.left);
        queue.shown_left = super::first_run::keep_shown(queue.shown_left, planned.then_some(work.left), now);
        let shown = queue.shown_left.map_or(work.left, |shown| shown.left);
        // Whether the run keeps its word: the time it first promised, whether the time left shown
        // still counts down, and when the tools last reported anything.
        match (before, queue.shown_left.map(|shown| shown.left)) {
            (Some(before), Some(after)) if after < before - 1e-3 => queue.shown_moved = Some(now),
            (None, Some(_)) => queue.shown_moved = Some(now),
            _ => {}
        }
        if planned && queue.promised.is_none() {
            queue.promised = Some(work.elapsed + shown);
        }
        if !queue.deferring && !latest.complete && latest.finished_at.is_none() {
            let quiet = queue.heard.map_or(0., |at| now.duration_since(at).as_secs_f64());
            let held = queue.shown_moved.map_or(0., |at| now.duration_since(at).as_secs_f64());
            let slow = super::first_run::judge_slow(quiet, work.elapsed, queue.promised, held, planned);
            if slow != queue.slow {
                let running: Vec<_> = work.running.iter().map(|step| step.id.as_str()).collect();
                let line = format!(
                    "preparation: {} after {:.0} s ({:.1}% done; first promised {:.0} s; time left shown {:.0} s, held {:.0} s; last report {:.0} s ago; running: {}; core done: {})",
                    match slow {
                        super::first_run::Slow::No => "back on time",
                        super::first_run::Slow::Overrun => "taking longer than expected",
                        super::first_run::Slow::Stalled => "no progress reported",
                    },
                    work.elapsed, work.fraction * 100., queue.promised.unwrap_or(0.), shown, held, quiet,
                    if running.is_empty() { "nothing".to_string() } else { running.join(", ") },
                    super::first_run::core_ready(latest),
                );
                eprintln!("{line}");
                session.note(&line);
                queue.slow = slow;
            }
            if queue.slow != super::first_run::Slow::No {
                sound.slow(&latest.steps);
            }
        }
        // The core is done: from now on no close, kill or power cut may cost it. A re-preparation's
        // staging folder says so in itself (no cleanup removes it, the next start finishes it); a
        // preparation in place leaves the optional work for later, so the next start records the
        // core and opens the menu as PLAY NOW does.
        if !queue.core_marked && !queue.deferring && (queue.starting(latest) || super::first_run::core_ready(latest)) {
            queue.core_marked = true;
            match (&queue.staging, latest.game.as_deref()) {
                (Some(stage), Some(game)) => {
                    match bfe_desktop::reprepare::mark_core_done(stage, queue.running, Path::new(game), target_dir) {
                        Ok(()) => session.note("core done: the staging folder is kept whatever happens next"),
                        Err(error) => eprintln!("preparation: could not mark the finished core in {}: {error}", stage.display()),
                    }
                }
                _ => super::optional_later::remember(&store.paths.user_data, target_dir, queue.running),
            }
        }
        if work.known {
            queue.shown_fraction = queue.shown_fraction.max(work.fraction.min(0.999));
        }
        if queue.logged.is_none_or(|at| now.duration_since(at).as_secs() >= 30) && work.known {
            queue.logged = Some(now);
            eprintln!(
                "preparation: {} {:.1}% after {:.0} s, about {:.0} s left shown (estimate {:.0} s)",
                queue.running.as_str(),
                work.fraction * 100.,
                work.elapsed,
                shown,
                work.left
            );
        }
        // The finished preparation is judged once, when its last report arrives.
        if !changed || !(latest.complete || latest.status == "failed" || latest.status == "cancelled") {
            return None;
        }
        // The finished event precedes cache cleanup and lock release. Wait for the final
        // snapshot after exit so dropping this session cannot kill cleanup or race the menu.
        if queue.core_first && latest.complete && !session.exited() {
            return None;
        }
        // Ended with this client watching: the sound stage's record goes.
        sound.finish();
        let family = queue.running;
        // What this run measured paces the next preparation on this computer, whatever its end. An
        // update's steps are not a whole preparation's (most are kept): it leaves the book as it was.
        if !queue.updating {
            super::pace::learn(&mut queue.book, latest, family);
            super::pace::save_book(&store.paths.user_data, &queue.book);
        }

        // Transition to `Self::Ready` once preparation completes and `write_dir` is usable.
        let write_dir = queue.staging.as_deref().unwrap_or(target_dir);
        let tools_res = super::settings::application_resources().map(|r| r.join("tools"));
        let tools_fallback = store.paths.project_root.join("tools");
        let tools_opt = tools_res
            .as_deref()
            .filter(|d| d.join("content-version.json").is_file())
            .or_else(|| {
                tools_fallback
                    .join("content-version.json")
                    .is_file()
                    .then_some(tools_fallback.as_path())
            });
        let complete = match family {
            bfe_family::GameFamily::Swbf1 => {
                let current = bfe_desktop::prepare::checkout_content_version().is_ok_and(|version| {
                    bfe_desktop::prepare::prepared_content_current(
                        bfe_desktop::prepare::read_prepare_state(Some(write_dir)).as_ref(),
                        &version,
                    )
                });
                latest.complete && current && is_usable_content_dir(write_dir)
            }
            bfe_family::GameFamily::Swbf2 => {
                latest.complete && super::games::prepared_games(write_dir, tools_opt).swbf2
            }
        };
        if complete {
            let ready = target_dir.clone();
            let mut queue = std::mem::take(queue);
            if let Some(stage_dir) = queue.staging.take() {
                if let Err(err) = bfe_desktop::reprepare::commit_staged_family(
                    &stage_dir, &ready, family, tools_opt,
                ) {
                    bfe_desktop::reprepare::discard_staging(&stage_dir);
                    let mut setup = super::first_run::Setup::failure(err, None, latest.logs.clone());
                    setup.back = queue.back.clone();
                    *self = Self::FirstRun(Box::new(setup));
                    return None;
                }
            }
            queue.done.push(family);
            super::optional_later::unqueue(&store.paths.user_data, &ready, family);
            // What is left for later: the menu finishes it ([`super::optional_later`]).
            if queue.deferring || queue.core_first {
                super::optional_later::remember(&store.paths.user_data, &ready, family);
            } else {
                super::optional_later::forget(&store.paths.user_data, &ready, family);
            }
            if family == bfe_family::GameFamily::Swbf1 {
                store.desktop.chosen_content_dir = Some(ready.to_string_lossy().into_owned());
            }
            // Open the first playable game immediately. As with PLAY NOW the menu prepares
            // the other game's core before it starts either game's optional work.
            if queue.core_first || queue.deferring {
                let (now, later): (Vec<_>, Vec<_>) = queue.next.drain(..).partition(|(next, ..)| queue.here.contains(next));
                queue.next = now;
                for (next, game, _) in later {
                    queue_for_menu(store, &ready, next, &game);
                }
            }
            queue.deferring = false;
            if !queue.next.is_empty() {
                let (next, game, seconds) = queue.next.remove(0);
                // The next game's time as the screen showed it: at this run's pace.
                queue.expected = seconds * super::first_run::work(latest, family, Some(&queue.book)).calibration;
                queue.running = next;
                queue.core_marked = false;
                queue.resumed = false;
                queue.needed = 0.;
                queue.shown_left = None;
                queue.shown_fraction = 0.;
                let done = queue.done.clone();
                let back = queue.back.clone();
                match Self::start_games(queue, &game, &ready, store) {
                    Ok(state) => *self = state,
                    Err(error) => {
                        let mut setup = super::first_run::Setup::stopped_with(
                            super::first_run::StopKind::Partial { ready: done[0], failed: next },
                            Vec::new(),
                        );
                        setup.message = Some(plain_failure(&error));
                        setup.retry = vec![(next, game)];
                        setup.back = back;
                        *self = Self::FirstRun(Box::new(setup));
                    }
                }
                return None;
            }
            store.desktop.preparing_content_dir = None;
            let _ = store.save_desktop();
            // The tools brought the sound files up to date at the end of the preparation.
            record_sound_update(&ready, store);
            *self = Self::Ready(ready.clone());
            return Some(ready);
        }

        // Only its Enhanced sound steps failed (the tools already tried them narrower): the game
        // plays with the Classic sound for now, and the Enhanced sound can be added later. A full
        // drive is not the sound's fault: its own screen says so below.
        let full = super::games::ran_out_of_space(&latest.logs, latest.error.as_deref());
        if !full && latest.status != "cancelled" && latest.enhanced_sound && super::sound_stage::only_sound_failed(&latest.steps) {
            if let Some(game) = latest.game.as_ref().map(PathBuf::from) {
                eprintln!("Enhanced sound left out for now: only its steps failed");
                store.desktop.enhanced_sound = Some(false);
                let target = target_dir.clone();
                let mut queue = std::mem::take(queue);
                let back = queue.back.clone();
                queue.sound_left_out = true;
                queue.resumed = true;
                queue.shown_left = None;
                match Self::start_games(queue, &game, &target, store) {
                    Ok(state) => *self = state,
                    Err(error) => {
                        let mut setup = super::first_run::Setup::failure(plain_failure(&error), Some(game), Vec::new());
                        setup.back = back;
                        *self = Self::FirstRun(Box::new(setup));
                    }
                }
                return None;
            }
        }
        // Surface preparation failures or cancellations on the loader screen.
        let msg = super::first_run::failure_message_for(write_dir, family, latest);
        if let Some(stage_dir) = queue.staging.take() {
            bfe_desktop::reprepare::discard_staging(&stage_dir);
        }
        let back = queue.back.clone();
        let game = latest.game.as_ref().map(PathBuf::from);
        let mut retry: Vec<(bfe_family::GameFamily, PathBuf)> = game.iter().map(|g| (family, g.clone())).collect();
        retry.extend(queue.next.iter().map(|(f, g, _)| (*f, g.clone())));
        let mut setup = if full {
            let mut setup = super::first_run::Setup::stopped_with(
                super::first_run::StopKind::Space {
                    game: family,
                    needed: (queue.needed > 0.).then_some(queue.needed),
                    free: super::games::free_bytes(target_dir),
                    folder: target_dir.clone(),
                    started: true,
                },
                latest.logs.clone(),
            );
            setup.retry = retry;
            setup
        } else if let Some(ready) = queue.done.first() {
            let mut setup = super::first_run::Setup::stopped_with(
                super::first_run::StopKind::Partial { ready: *ready, failed: family },
                latest.logs.clone(),
            );
            setup.message = Some(plain_failure(&msg));
            setup.retry = retry;
            setup
        } else {
            let mut setup = super::first_run::Setup::failure(plain_failure(&msg), game, latest.logs.clone());
            if family == bfe_family::GameFamily::Swbf2 {
                setup.copies.clear();
            }
            setup.retry = retry;
            setup.failed_snapshot = Some(Box::new(latest.clone()));
            setup
        };
        setup.back = back;
        *self = Self::FirstRun(Box::new(setup));
        None
    }

    /// PLAY NOW: once every core step is done, the optional work stops and the game starts with
    /// what is ready. The tools are stopped here; [`Self::poll`] starts the short run that records
    /// the core as complete once they have exited, in the same folder (a re-preparation's staging
    /// folder too, which is then swapped in as usual). True once the game is on its way (and
    /// then any later call does nothing); false, doing nothing, while the core is not done.
    pub fn play_now(&mut self) -> bool {
        let Self::Preparing { session, latest, queue, sound, .. } = self else {
            return false;
        };
        // Already on the way into the game: nothing more to do, and nothing to cancel either.
        if queue.starting(latest) {
            return true;
        }
        // The core of this game is done, or an earlier game of the queue is ready (a first run:
        // this one then continues in the background).
        if !super::first_run::core_ready(latest) && !super::first_run::earlier_game_ready(queue) {
            return false;
        }
        session.note("PLAY NOW: stopping the optional work; the finished core is recorded as complete next");
        eprintln!("preparation: PLAY NOW with the core of {} done", queue.running.as_str());
        session.cancel();
        // The player stopped it: no record, unless the stage was far too slow, which the next
        // automatic run should not walk into again.
        sound.stop();
        queue.play_now = true;
        true
    }

    /// Cancels an active preparation cleanly, removing any beside-and-swap staging
    /// folder so the existing library stays untouched and playable.
    /// Returns `(back_content_root, from_manage, had_staging)`.
    pub fn cancel_preparing(
        &mut self,
        store: &mut AppSettingsStore,
    ) -> Option<(Option<PathBuf>, bool, bool)> {
        let Self::Preparing {
            session,
            queue,
            sound,
            ..
        } = self
        else {
            return None;
        };
        session.cancel();
        sound.stop();
        let had_staging = queue.staging.is_some();
        if let Some(stage_dir) = queue.staging.take() {
            bfe_desktop::reprepare::discard_staging(&stage_dir);
        }
        if had_staging {
            store.desktop.preparing_content_dir = None;
            let _ = store.save_desktop();
        }
        Some((queue.back.clone(), queue.from_manage, had_staging))
    }
}

/// A failure in plain words: the tools' bare exit report becomes what happened, what was kept
/// and what to do; every other message is the tools' own.
pub fn plain_failure(message: &str) -> String {
    if message.starts_with("Preparation failed (exit") || message.starts_with("Preparation ended without a completion event") {
        "Preparation stopped before it finished. The work done so far is kept: TRY AGAIN continues where it stopped. If it stops again, SHOW DETAILS has the log to send with a bug report.".into()
    } else if message.starts_with("Preparation stopped with an error (") {
        // The tools ended without an error event: their last words, then what was kept.
        say!("{message} The work done so far is kept: TRY AGAIN continues where it stopped.", message)
    } else {
        message.to_string()
    }
}

/// Generates a 128x64 RGBA texture containing a crisp 5x7 ASCII bitmap font
/// (`0x20..=0x5F`, 16 columns x 4 rows of 8x16 cells) and a matching [`ShellFonts`]
/// table so `draw_loading` can render readable text before
/// `common/common.json` exists on disk.
pub fn build_fallback_ascii_font(page_handle: u32) -> (Vec<u8>, u32, u32, ShellFonts) {
    const TEX_W: u32 = 128;
    const TEX_H: u32 = 64;
    const CELL_W: u32 = 8;
    const CELL_H: u32 = 16;

    // Rasterize each 5x7 glyph bitmap into its 8x16 cell in the 128x64 RGBA8 texture.
    let mut rgba = vec![0u8; (TEX_W * TEX_H * 4) as usize];
    for code in 0x20u8..=0x5Fu8 {
        let idx = (code - 0x20) as u32;
        let col = idx % 16;
        let row = idx / 16;
        let base_x = col * CELL_W + 1;
        let base_y = row * CELL_H + 4;
        let bitmap = glyph_5x7(code as char);
        for (ry, bits) in bitmap.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 != 0 {
                    let px = base_x + rx;
                    let py = base_y + ry as u32;
                    let off = ((py * TEX_W + px) * 4) as usize;
                    rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
    }

    // Build scaled `Font` glyph tables mapping both uppercase and lowercase ASCII to the atlas.
    let make_font = |scale: f64, line_h: f64| -> Font {
        let mut glyphs = HashMap::new();
        for code in 0x20u16..=0x7Eu16 {
            let mapped = if (0x61..=0x7A).contains(&code) {
                code - 32
            } else {
                code.clamp(0x20, 0x5F)
            };
            let idx = (mapped - 0x20) as u32;
            let col = idx % 16;
            let row = idx / 16;
            let u0 = (col * CELL_W) as f64 / TEX_W as f64;
            let v0 = (row * CELL_H) as f64 / TEX_H as f64;
            let u1 = ((col + 1) * CELL_W) as f64 / TEX_W as f64;
            let v1 = ((row + 1) * CELL_H) as f64 / TEX_H as f64;
            glyphs.insert(
                code,
                Glyph {
                    page: page_handle,
                    advance: 7.0 * scale,
                    bounds: [0.0, -10.0 * scale, 7.0 * scale, 4.0 * scale],
                    uv: [u0, v0, u1, v1],
                },
            );
        }
        Font {
            height: line_h,
            glyphs,
            own: None,
        }
    };

    let fonts = ShellFonts {
        large: make_font(2.0, 26.0),
        medium: make_font(1.5, 20.0),
        small: make_font(1.2, 16.0),
        tiny: make_font(1.0, 14.0),
    };
    (rgba, TEX_W, TEX_H, fonts)
}

/// Returns the 7-row 5-bit scanline pattern for an uppercase ASCII character in the fallback font.
///
/// Each element of the returned `[u8; 7]` array encodes one 5-pixel horizontal row
/// (`bit 4` = leftmost pixel, `bit 0` = rightmost pixel).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        // Uppercase Latin letters A..Z.
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        // Decimal digits 0..9.
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        // Punctuation and status symbols.
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ',' => [0, 0, 0, 0, 0b00100, 0b00100, 0b01000],
        ':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '/' => [0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '%' => [0b11001, 0b11010, 0b00100, 0b00100, 0b01011, 0b10011, 0],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user folder, a 2004 copy and tools whose `prepare.py` is `script`.
    fn preparing_fixture(name: &str, script: &str) -> (PathBuf, AppSettingsStore, PathBuf) {
        use bfe_desktop::paths::{resolve_desktop_paths, DesktopPathsOptions};
        use std::fs;
        let root = env::temp_dir().join(format!("bfe-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = resolve_desktop_paths(&DesktopPathsOptions {
            home: Some(root.clone()), project_root: root.clone(), ..Default::default()
        });
        let store = AppSettingsStore::load(paths);
        fs::create_dir_all(&store.paths.user_data).unwrap();
        let game = root.join("game");
        let lvl = game.join("GameData/Data/_LVL_PC");
        fs::create_dir_all(lvl.join("SIDE")).unwrap();
        fs::create_dir_all(lvl.join("Common/ENG")).unwrap();
        fs::write(lvl.join("Common/ENG/common.lvl"), b"fixture").unwrap();
        let tools = root.join("tools");
        fs::create_dir_all(&tools).unwrap();
        fs::write(tools.join("content-version.json"), include_str!("../../../../tools/content-version.json")).unwrap();
        fs::write(tools.join("prepare.py"), script).unwrap();
        (root, store, game)
    }

    #[test]
    fn polling_a_finished_core_opens_it_and_queues_the_second_game() {
        use super::super::{first_run::PrepQueue, optional_later};
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        use std::fs;
        let (root, mut store, game) = preparing_fixture("poll-core", r#"import json, os, pathlib
assert os.environ["BFE_DEFER_EXTRAS"] == "1"
v = json.loads(pathlib.Path(__file__).with_name("content-version.json").read_text())
root = pathlib.Path(os.environ["BFE_CONTENT_DIR"])
(root / "common").mkdir(parents=True, exist_ok=True)
(root / "common/common.json").write_text("{}")
(root / ".prepare.json").write_text(json.dumps(dict(version=v["state"], mapImportVersion=v["maps"],
    muzzleVersion=v["sides"], commonVersion=v["common"], complete=True, failed=[], skipped=[])))
print('@@{"event":"finished","complete":true,"playable":true}', flush=True)
"#);
        let library = root.join("library");
        let second = root.join("game2");
        let queue = PrepQueue { running: Swbf1, next: vec![(Swbf2, second.clone(), 20.)], ..Default::default() };
        let mut state = StartupContentState::start_games(queue, &game, &library, &mut store).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while state.poll(&mut store).is_none() {
            assert!(matches!(state, StartupContentState::Preparing { .. }) && Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(state, StartupContentState::Ready(dir) if dir == library));
        let data = &store.paths.user_data;
        assert_eq!(optional_later::pending(data, &library), vec![Swbf1]);
        assert_eq!(optional_later::queued(data, &library), vec![(Swbf2, second)]);
        assert!(store.desktop.preparing_content_dir.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    /// The Enhanced Sound step the full drive stopped was the only one that failed: it read as a
    /// fault of the sound, which was then left out for good.
    #[test]
    fn a_full_drive_during_the_sound_says_so_and_keeps_the_choice_of_sound() {
        use super::super::first_run::{PrepQueue, StopKind};
        let (root, mut store, game) = preparing_fixture("full-drive", r#"
print('@@{"event":"step","key":"audio:tat1","phase":"extra","status":"failed"}', flush=True)
print('@@{"event":"error","message":"Preparation stopped while preparing the game: No space left on device."}', flush=True)
raise SystemExit(1)
"#);
        store.desktop.enhanced_sound = Some(true);
        let queue = PrepQueue { running: bfe_family::GameFamily::Swbf1, finish_first: true, ..Default::default() };
        let mut state = StartupContentState::start_games(queue, &game, &root.join("library"), &mut store).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while matches!(state, StartupContentState::Preparing { .. }) {
            assert!(state.poll(&mut store).is_none() && Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        let StartupContentState::FirstRun(setup) = &state else { panic!("no stop screen") };
        assert!(matches!(setup.stop, StopKind::Space { started: true, .. }));
        assert_eq!(store.desktop.enhanced_sound, Some(true));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// An interrupted first start goes on in the frame its copy's check arrives in: what the check
    /// says of the computer counts by then.
    #[test]
    fn a_resumed_preparation_knows_the_computer_before_it_goes_on() {
        use super::super::{first_run::Setup, pace};
        let (root, store, game) = preparing_fixture("resume-memory", r#"
print('@@{"event":"check","ok":true,"counts":{"sides":8,"maps":16,"sublevels":30},"workers":4,"memory":68719476736}', flush=True)
"#);
        let copy = bfe_desktop::discover::GameInstall { dir: game, family: bfe_family::GameFamily::Swbf1, source: "chosen".into(), how: String::new(), chosen: true };
        let mut setup = Setup::confirm(vec![copy], &store);
        setup.resume = true;
        setup.finish_first = true;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !setup.resume_now() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
            setup.poll();
        }
        assert_eq!(setup.finish_first, pace::computer().cores <= 2.);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Found while its optional work was still to do, a library of an earlier version read
    /// "the game starts in a moment" for the whole update, and a second game that already
    /// played left the menu until its own update ended behind it.
    #[test]
    fn an_update_with_optional_work_left_shows_its_progress_and_keeps_a_playing_second_game_here() {
        use super::super::{first_run::{preparing_view, PrepQueue}, optional_later};
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        use std::fs;
        let (root, mut store, game) = preparing_fixture("update-pending", "import time\ntime.sleep(20)\n");
        let library = root.join("library");
        for family in BOTH_GAMES {
            let tree = bfe_content::layout::family_dir(&library, family);
            fs::create_dir_all(&tree).unwrap();
            fs::write(tree.join(bfe_content::layout::prepare_state_file(family)), br#"{"complete":true,"version":1}"#).unwrap();
        }
        optional_later::remember(&store.paths.user_data, &library, Swbf1);
        let queue = PrepQueue { running: Swbf1, resumed: true, next: vec![(Swbf2, root.join("game2"), 0.)], ..Default::default() };
        let state = StartupContentState::start_games(queue, &game, &library, &mut store).unwrap();
        let StartupContentState::Preparing { latest, queue, .. } = &state else { panic!("not preparing") };
        assert_eq!((queue.core_first, queue.updating, queue.deferring), (true, true, false));
        assert_eq!(queue.here, [Swbf2]);
        let view = preparing_view(latest, queue);
        assert!(view.title.starts_with("UPDATING") && view.actions == ["CANCEL"], "{} {:?}", view.title, view.actions);
        assert_eq!(view.facts.last().unwrap().value, "Right after this one");
        drop(state);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fresh_games_open_after_the_core_and_leave_sound_to_the_menu_at_the_selected_width() {
        use super::super::{first_run, optional_later, sound_stage};
        use bfe_desktop::paths::{resolve_desktop_paths, DesktopPathsOptions};
        let root = env::temp_dir().join(format!("bfe-core-first-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = resolve_desktop_paths(&DesktopPathsOptions { home: Some(root.clone()), ..Default::default() });
        let mut store = AppSettingsStore::load(paths);
        let data = store.paths.user_data.clone();
        std::fs::create_dir_all(&data).unwrap();
        let library = root.join("library");
        let game = root.join("game");
        for running in BOTH_GAMES {
            let mut queue = first_run::PrepQueue { running, ..Default::default() };
            assert!(core_first(&queue, &library, false));
            queue.resumed = true;
            assert!(core_first(&queue, &library, false));
            queue.from_manage = true;
            assert!(!core_first(&queue, &library, true));
            queue.from_manage = false;
            // A small computer finishes everything first, unless its player already went on.
            queue.finish_first = true;
            assert!(!core_first(&queue, &library, false) && core_first(&queue, &library, true));
            queue.finish_first = false;
            let tree = bfe_content::layout::family_dir(&library, running);
            std::fs::create_dir_all(&tree).unwrap();
            std::fs::write(tree.join(bfe_content::layout::prepare_state_file(running)), br#"{"complete":true}"#).unwrap();
            assert!(!core_first(&queue, &library, false));
            // Whole, but its optional work was still to do when a new version came.
            assert!(core_first(&queue, &library, true));

            queue_for_menu(&mut store, &library, running, &game);
            assert!(optional_later::queued_for(&data, &library, running));
            assert_eq!(store.desktop.game_dir_for(running).map(Path::new), Some(game.as_path()));
            std::fs::write(data.join(sound_stage::FILE), br#"{"width":1.0}"#).unwrap();
            for preference in [None, Some(false), Some(true)] {
                store.desktop.enhanced_sound = preference;
                let mut options = first_run::options_for(running, &game, &library, &store, false);
                let (_, reason) = optional_later::configure(&mut options, &data, false);
                assert_eq!(reason, None);
                assert_eq!(options.env["BFE_KEEP_COMPLETE"], "1");
                assert_eq!(options.enhanced_sound, preference != Some(false));
                if options.enhanced_sound {
                    assert_eq!(options.env[sound_stage::WIDTH_ENV], "0.5");
                }
            }
            assert!(data.join(sound_stage::FILE).exists(), "a pause before sound keeps the record");
            for (record, message) in [
                (br#"{"width":0.25}"#.as_slice(), sound_stage::LEFT_OUT),
                (br#"{"width":1,"slow":true}"#.as_slice(), sound_stage::LEFT_OUT_SLOW),
            ] {
                std::fs::write(data.join(sound_stage::FILE), record).unwrap();
                let mut options = first_run::options_for(running, &game, &library, &store, false);
                let (_, reason) = optional_later::configure(&mut options, &data, false);
                assert!(!options.enhanced_sound);
                assert_eq!(reason, Some(message));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn original_sound_maintenance_can_restore_a_missing_battle_index() {
        let root = env::temp_dir().join(format!("bfe-sound-index-{}", std::process::id()));
        std::fs::create_dir_all(root.join("audio")).unwrap();
        std::fs::write(root.join(".prepare.json"), b"{}").unwrap();
        assert!(has_prepared_sound(&root, false, false));
        assert!(!has_prepared_sound(&root, true, false));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_2005_tree_says_whether_it_was_prepared_with_the_enhanced_sound() {
        let root = env::temp_dir().join(format!("bfe-recorded-sound-{}", std::process::id()));
        let tree = bfe_content::layout::family_dir(&root, bfe_family::GameFamily::Swbf2);
        std::fs::create_dir_all(&tree).unwrap();
        let record = tree.join(bfe_content::layout::prepare_state_file(bfe_family::GameFamily::Swbf2));
        assert_eq!(recorded_enhanced_sound(&root, bfe_family::GameFamily::Swbf2), None);
        for (text, want) in [(r#"{"extras":{"enhancedSound":false}}"#, Some(false)), (r#"{"extras":{"enhancedSound":true}}"#, Some(true)), ("{}", None)] {
            std::fs::write(&record, text).unwrap();
            assert_eq!(recorded_enhanced_sound(&root, bfe_family::GameFamily::Swbf2), want, "{text}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A library holding only the 2005 game keeps its record and its Enhanced sound in its 2005
    /// tree: the release's sound update runs there (it was marked done without running, as the
    /// library's top has no sound of its own).
    #[test]
    fn the_sound_update_finds_a_2005_only_librarys_sound_in_its_tree() {
        use bfe_family::GameFamily;
        let root = env::temp_dir().join(format!("bfe-sound-family-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tree = bfe_content::layout::family_dir(&root, GameFamily::Swbf2);
        std::fs::create_dir_all(tree.join("audio/enhanced")).unwrap();
        std::fs::write(tree.join(".prepare-swbf2.json"), b"{}").unwrap();
        // What the update looked at before: the library's top, which has neither.
        assert!(!root.join(".prepare-swbf2.json").is_file() && !has_prepared_sound(&root, false, true));
        assert_eq!(sound_families(&root, true), vec![GameFamily::Swbf2]);
        assert!(sound_families(&root, false).is_empty(), "the Classic 2005 sound has no update to run");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A library holding both games updates both games' sound, the 2004 game's then the 2005
    /// game's, each once per release (it updated only the 2004 game's before).
    #[test]
    fn the_sound_update_covers_both_games_of_a_library() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let root = env::temp_dir().join(format!("bfe-sound-both-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let library = root.join("game-data");
        let tree = bfe_content::layout::family_dir(&library, Swbf2);
        std::fs::create_dir_all(tree.join("audio/enhanced")).unwrap();
        std::fs::write(tree.join(".prepare-swbf2.json"), b"{}").unwrap();
        std::fs::create_dir_all(library.join("audio/enhanced")).unwrap();
        assert_eq!(sound_families(&library, true), vec![Swbf1, Swbf2]);
        let user_data = root.join("user-data");
        std::fs::create_dir_all(&user_data).unwrap();
        let store = AppSettingsStore::load(bfe_desktop::paths::DesktopPaths {
            user_data_dir: user_data.clone(),
            user_data: user_data.clone(),
            managed_content_dir: library.clone(),
            content_root: library.clone(),
            settings_file: user_data.join("desktop-settings.json"),
            player_settings_file: user_data.join("player-settings.json"),
            timings_file: user_data.join("prepare-timings.json"),
            prepare_log_file: user_data.join("logs").join("prepare.log"),
            update_root: None,
            project_root: user_data.clone(),
        });
        assert_eq!(sound_updates_due(&library, &store), vec![Swbf1, Swbf2]);
        record_sound_family(&library, Swbf1, &store);
        assert_eq!(sound_updates_due(&library, &store), vec![Swbf2], "the 2005 game's follows");
        record_sound_family(&library, Swbf2, &store);
        assert!(sound_updates_due(&library, &store).is_empty());
        // Another library is due again; a preparation marks both games of its library.
        let other = root.join("other");
        std::fs::create_dir_all(other.join("audio/enhanced")).unwrap();
        assert_eq!(sound_updates_due(&other, &store), vec![Swbf1]);
        record_sound_update(&library, &store);
        assert!(sound_updates_due(&library, &store).is_empty());
        // A mark of this release written before it named its games covers both.
        let old = serde_json::json!({"content": library.to_string_lossy(), "release": release_mark()});
        std::fs::write(user_data.join(SOUND_MARK_FILE), old.to_string()).unwrap();
        assert!(sound_updates_due(&library, &store).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Before the menu a new release updates the battle sound's manifests and nothing else: the
    /// 2004 game's, about a second. The Enhanced sound's verification read every enhanced file
    /// of a library with no record on this computer while the menu waited: the menu's own
    /// sessions do it behind the menu, for every game of the library.
    #[test]
    fn the_sound_update_before_the_menu_leaves_the_enhanced_sound_to_the_menu() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let root = env::temp_dir().join(format!("bfe-sound-before-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let library = root.join("game-data");
        let tree = bfe_content::layout::family_dir(&library, Swbf2);
        std::fs::create_dir_all(tree.join("audio/enhanced")).unwrap();
        std::fs::write(tree.join(".prepare-swbf2.json"), b"{}").unwrap();
        std::fs::create_dir_all(library.join("audio/enhanced")).unwrap();
        std::fs::write(library.join("audio/index.json"), b"{}").unwrap();
        let user_data = root.join("user-data");
        std::fs::create_dir_all(&user_data).unwrap();
        let store = AppSettingsStore::load(bfe_desktop::paths::DesktopPaths {
            user_data_dir: user_data.clone(),
            user_data: user_data.clone(),
            managed_content_dir: library.clone(),
            content_root: library.clone(),
            settings_file: user_data.join("desktop-settings.json"),
            player_settings_file: user_data.join("player-settings.json"),
            timings_file: user_data.join("prepare-timings.json"),
            prepare_log_file: user_data.join("logs").join("prepare.log"),
            update_root: None,
            project_root: user_data.clone(),
        });
        // Both games are due after an update; only the 2004 game's manifests hold the menu.
        assert_eq!(sound_updates_due(&library, &store), vec![Swbf1, Swbf2]);
        assert_eq!(sound_updates_before_the_menu(&library, &store), vec![Swbf1]);
        // The menu keeps both games' sound behind itself, the Enhanced sound included.
        assert_eq!(menu_sound_families(&library, &store), vec![Swbf1, Swbf2]);
        // A library with the 2005 game alone has nothing to wait for.
        std::fs::remove_dir_all(library.join("audio")).unwrap();
        assert_eq!(sound_updates_due(&library, &store), vec![Swbf2]);
        assert!(sound_updates_before_the_menu(&library, &store).is_empty());
        assert_eq!(menu_sound_families(&library, &store), vec![Swbf2]);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Verifies that the fallback font atlas produces valid non-empty RGBA pixels and glyph entries.
    #[test]
    fn fallback_font_builds_nonempty_glyphs_and_pixels() {
        let (rgba, w, h, fonts) = build_fallback_ascii_font(2);
        assert_eq!(w, 128);
        assert_eq!(h, 64);
        assert_eq!(rgba.len(), 128 * 64 * 4);
        assert!(rgba.iter().any(|&b| b != 0));
        assert!(fonts.large.glyphs.contains_key(&(b'A' as u16)));
        assert!(fonts.small.glyphs.contains_key(&(b'a' as u16)));
    }

    /// The first run picks its graphics preset while the content search runs; the search's result must not
    /// put the store it copied at start back over that choice.
    #[test]
    fn content_search_result_keeps_settings_chosen_while_it_ran() {
        let mut store = AppSettingsStore::load(crate::app::settings::current_desktop_paths());
        let (tx, rx) = mpsc::channel();
        let mut state = StartupContentState::Searching(rx);
        store.interface.set("performancePreset", "minimum");
        let mut desktop = store.desktop.clone();
        desktop.found_content_dir = Some("found".into());
        tx.send((Box::new(StartupContentState::Ready(PathBuf::from("found"))), desktop)).unwrap();
        state.poll(&mut store);
        assert!(matches!(state, StartupContentState::Ready(_)));
        assert_eq!(store.desktop.found_content_dir.as_deref(), Some("found"));
        assert_eq!(store.interface.get_f64("renderScale"), 0.5);
    }

    /// Verifies that `run_bounded_update_check` returns immediately when `skip_network` is true.
    #[test]
    fn bounded_update_check_skips_when_requested() {
        let store = AppSettingsStore::load(crate::app::settings::current_desktop_paths());
        let start = Instant::now();
        let outcome = run_bounded_update_check(&store, true);
        assert_eq!(outcome, UpdateCheckOutcome::UpToDate);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn is_usable_content_dir_requires_regular_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "bfe-usable-dir-check-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // An empty directory literally named `common/common.json` must NOT be accepted.
        std::fs::create_dir_all(dir.join("common/common.json")).unwrap();
        assert!(
            !is_usable_content_dir(&dir),
            "is_usable_content_dir must require common/common.json to be a regular file"
        );
        // A regular file under a swbf2-marked `.content` directory must be rejected as 2004,
        // while a genuine 2004 folder literally named `swbf2` stays accepted.
        let bf2_marked = dir.join("bf2-marked");
        let inner = bfe_content::layout::family_dir(&bf2_marked, bfe_family::GameFamily::Swbf2);
        bfe_desktop::swbf2_tree::mark_new_tree(&inner).unwrap();
        std::fs::create_dir_all(inner.join("common")).unwrap();
        std::fs::write(inner.join("common/common.json"), b"{}").unwrap();
        assert!(
            !is_usable_content_dir(&inner),
            "is_usable_content_dir must reject swbf2-marked .content dir"
        );
        let container = bf2_marked.join("swbf2");
        std::fs::create_dir_all(container.join("common")).unwrap();
        std::fs::write(container.join("common/common.json"), b"{}").unwrap();
        assert!(
            is_usable_content_dir(&container),
            "a 2004 folder literally named swbf2 must never be refused"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn client_import_takes_a_2005_archive_of_its_generation_and_keeps_settings_unchanged() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "bfe-client-import-swbf2-{}-{nanos}",
            std::process::id()
        ));
        let user_data = root.join("user-data");
        std::fs::create_dir_all(&user_data).unwrap();
        let paths = bfe_desktop::paths::DesktopPaths {
            user_data_dir: user_data.clone(),
            user_data: user_data.clone(),
            managed_content_dir: user_data.join("game-data"),
            content_root: user_data.join("game-data"),
            settings_file: user_data.join("desktop-settings.json"),
            player_settings_file: user_data.join("player-settings.json"),
            timings_file: user_data.join("prepare-timings.json"),
            prepare_log_file: user_data.join("logs").join("prepare.log"),
            update_root: None,
            project_root: user_data.clone(),
        };
        let saved_2004 = root.join("existing-2004");
        std::fs::create_dir_all(saved_2004.join("common")).unwrap();
        std::fs::write(saved_2004.join("common/common.json"), b"{}").unwrap();
        let initial_settings = serde_json::json!({
            "chosenContentDir": saved_2004.to_string_lossy(),
            "contentDir": saved_2004.to_string_lossy(),
        });
        let initial_bytes = serde_json::to_string_pretty(&initial_settings).unwrap();
        std::fs::write(&paths.settings_file, &initial_bytes).unwrap();
        let store = AppSettingsStore::load(paths.clone());

        // Export a synthetic 2005 archive.
        let src_root = root.join("src-swbf2");
        let bf2_dir = bfe_content::layout::family_dir(&src_root, bfe_family::GameFamily::Swbf2);
        let ver = bfe_desktop::prepare::checkout_content_version().unwrap();
        std::fs::create_dir_all(bf2_dir.join("common")).unwrap();
        std::fs::create_dir_all(bf2_dir.join("maps/testmap1")).unwrap();
        std::fs::write(bf2_dir.join("common/common.json"), b"{}").unwrap();
        std::fs::write(bf2_dir.join("maps/testmap1/map.json"), b"{}").unwrap();
        std::fs::write(bf2_dir.join("maps/testmap1/geom.bin"), [1]).unwrap();
        let prep = serde_json::json!({
            "family": "swbf2",
            "version": ver.state,
            "mapImportVersion": ver.maps,
            "muzzleVersion": ver.sides,
            "commonVersion": ver.common,
            "swbf2Version": 8,
            "complete": true,
            "game": "/games/test-swbf2/GameData/data/_lvl_pc",
            "addOns": [],
            "plan": ["map:testmap1", "common"],
            "done": ["common", "map:testmap1"],
            "outputs": {
                "map:testmap1": [["maps/testmap1/map.json", 2], ["maps/testmap1/geom.bin", 1]],
                "common": [["common/common.json", 2]],
                "*": [],
            },
            "failed": [],
            "skipped": [],
        });
        std::fs::write(
            bf2_dir.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE),
            serde_json::to_vec(&prep).unwrap(),
        )
        .unwrap();
        // Tools that prepare the 2005 game publish its generation, the lock handover and the
        // inventory format.
        let tools = root.join("tools");
        let mut published: serde_json::Value =
            serde_json::from_str(bfe_desktop::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();
        published["swbf2"] = serde_json::json!(8);
        published["swbf2Lock"] = serde_json::json!("stdin");
        published["swbf2Outputs"] = serde_json::json!(1);
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("content-version.json"), published.to_string()).unwrap();
        let archive = root.join("swbf2.bfecontent");
        bfe_desktop::archive::export_content_for(
            &src_root,
            bfe_family::GameFamily::Swbf2,
            &archive,
            Some(&tools),
        )
        .unwrap();

        // The client imports 2005 archives now. Tools of another 2005 generation (this build's
        // own) refuse this one before anything is written; tools of its generation take it.
        // Either way the work itself leaves the saved settings alone.
        let wait = |mut work: crate::app::first_run::TransferWork| loop {
            if let Some(done) = work.poll() {
                break done;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let refused = wait(crate::app::first_run::TransferWork::start_import(
            archive.clone(),
            &store,
            Some(saved_2004.clone()),
        ))
        .unwrap_err();
        assert!(refused.contains("another version"), "{refused}");
        assert!(!user_data.join("content-imports").read_dir().is_ok_and(|mut d| d.any(|e| e
            .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("content-")))));
        let mut with_tools = paths.clone();
        with_tools.project_root = root.clone();
        let imported = wait(crate::app::first_run::TransferWork::start_import(
            archive,
            &AppSettingsStore::load(with_tools),
            Some(saved_2004.clone()),
        ))
        .unwrap();
        // The import answers with the physical place, which on Windows may spell a parent
        // folder by its long name where the temporary folder's path used the short one.
        assert!(std::fs::canonicalize(&imported)
            .unwrap()
            .starts_with(std::fs::canonicalize(user_data.join("content-imports")).unwrap()));
        assert!(super::super::games::prepared_games(&imported, Some(&tools)).swbf2);
        assert_eq!(
            std::fs::read_to_string(&paths.settings_file).unwrap(),
            initial_bytes,
            "an import's work never repoints or modifies saved settings"
        );

        // A saved library also wins over a different 2004 library found on this computer.
        let classic = serde_json::json!({
            "version": ver.state, "mapImportVersion": ver.maps,
            "muzzleVersion": ver.sides, "commonVersion": ver.common,
            "complete": true, "failed": [], "skipped": []
        });
        std::fs::write(saved_2004.join(".prepare.json"), serde_json::to_vec(&classic).unwrap()).unwrap();
        assert!(super::super::games::prepared_games(&saved_2004, Some(&tools)).swbf1);
        assert!(super::super::games::prepared_games(&src_root, Some(&tools)).swbf2);
        let mut launch_paths = paths.clone();
        launch_paths.project_root = root.clone();
        for field in ["chosenContentDir", "contentDir"] {
            let saved = serde_json::json!({(field): src_root, "foundContentDir": saved_2004});
            std::fs::write(&paths.settings_file, serde_json::to_vec(&saved).unwrap()).unwrap();
            let mut saved_store = AppSettingsStore::load(launch_paths.clone());
            let StartupContentState::Ready(folder) = StartupContentState::resolve(None, &mut saved_store) else {
                panic!("The saved library in {field} should open the menu");
            };
            assert_eq!(folder, src_root, "{field}");
        }
        // A library holding only the 2005 game, named on the command line (--content-dir), opens
        // like a saved one and becomes the saved one, though another library is saved.
        let saved = serde_json::json!({"chosenContentDir": saved_2004, "foundContentDir": saved_2004});
        std::fs::write(&paths.settings_file, serde_json::to_vec(&saved).unwrap()).unwrap();
        let mut explicit_store = AppSettingsStore::load(launch_paths.clone());
        let StartupContentState::Ready(folder) = StartupContentState::resolve(Some(&src_root), &mut explicit_store) else {
            panic!("The library named on the command line should open the menu");
        };
        assert_eq!(folder, src_root);
        assert_eq!(explicit_store.desktop.chosen_content_dir.as_deref().map(Path::new), Some(src_root.as_path()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_feed_requires_current_platform_build() {
        use bfe_desktop::update::feed::{ChannelPlatformEntry, ChannelRelease};
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "linux-x64".to_string(),
            ChannelPlatformEntry {
                manifest: "preview-396/update-linux-x64.json.zst".to_string(),
                sha256: "0".repeat(64),
                size: 100,
                total_size: Some(100),
            },
        );
        let payload = ChannelPayload {
            channel: "development-preview".to_string(),
            published_at: Some("2026-11-30T00:00:00Z".to_string()),
            release: ChannelRelease {
                id: "preview-396".to_string(),
                version: "0.1.0-preview.396".to_string(),
                platforms,
                ..Default::default()
            },
        };
        assert_eq!(
            evaluate_feed_payload(&payload, "0.1.0-preview.395", Some("darwin-arm64")),
            UpdateCheckOutcome::UpToDate,
            "missing darwin-arm64 entry must not advertise an unavailable update"
        );
        assert_eq!(
            evaluate_feed_payload(&payload, "0.1.0-preview.395", Some("linux-x64")),
            UpdateCheckOutcome::UpdateAvailable {
                version: "0.1.0-preview.396".to_string(),
                kind: "release".to_string(),
            }
        );
        assert_eq!(
            evaluate_feed_payload(&payload, "0.1.0-preview.396", Some("linux-x64")),
            UpdateCheckOutcome::UpToDate
        );
        assert_eq!(
            evaluate_feed_payload(&payload, "0.1.0-preview.395", None),
            UpdateCheckOutcome::UpToDate
        );
    }
}
