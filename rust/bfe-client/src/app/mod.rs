//! Standalone native game application (`bfe-client` with no arguments).

//! ## State Machine Transitions
//! ```text
//! [Startup: run_bounded_update_check + HostController::attach]
//!        |
//!        v
//! [AppState::StartupLoader] --(content ready)--> [AppState::Shell]
//!                                                   |          ^
//!                    +------------------------------+          |
//!                    | (LAUNCH / JOIN / CREATE)                | (Quit / Leave / Playlist end)
//!                    v                                         |
//!        [AppState::HostStarting]                              |
//!                    | (/info answers)                         |
//!                    v                                         |
//!        [AppState::BattleLoading] ----------------------------> [AppState::Battle]
//!                    |    ^
//!                    v    | (the server runs its next battle)
//!        [AppState::SitOut] (a 2005 battle this client does not play)
//! ```
pub mod battle;
pub(crate) mod bench;
mod bug_report;
pub mod cli;
mod control_strings;
mod control_capture;
mod display_libraries;
mod replays;
mod replay_browser;
mod replay_seek;
mod loading;
mod curtain;
mod folder_dialog;
mod gpu_probe;
mod host_check;
mod host_manage;
mod host_watch;
mod instance;
mod content_manage;
mod first_run;
mod language_picker;
mod mac_steam;
pub(crate) mod gamepad;
mod touch;
pub mod games;
mod pace;
pub(crate) mod instant;
mod platform_smoke;
mod pointer_gate;
mod slint_battle;
mod slint_battle_stats;
mod spawn_count;
mod slint_ia;
mod slint_models;
mod slint_motion;
mod slint_pictures;
mod slint_setup;
mod slint_ui;
mod slint_vote;
mod sound_repair;
mod battle_fault;
mod content_additions;
mod optional_later;
mod sound_stage;
pub(crate) mod text_language;
mod slint_options;
mod slint_mp;
mod slint_mods;
mod mods_manager;
mod moved;
mod next_battle;
mod renderer_restart;
pub mod script;
pub mod settings;
pub mod shell;
mod leaving;
mod page_font;
mod page_backdrop;
mod page_blur;
mod page_integrations;
mod presence;
pub(crate) mod page_battle;
mod page_pause;
mod page_browser;
pub(crate) mod page_surfaces;
mod frame_log;
mod icon_bake;
mod icon_host;
mod frame_pacer;
mod resize_guard;
mod display_mode;
#[cfg(target_os = "macos")]
mod mac_menu;
pub mod startup;
mod updates;
mod page_updates;

use crate::{
    app::{
        battle::{BattleAuthority, BattleController, BattleTransition},
        cli::{parse_args, CliDispatch, StandaloneOptions},
        script::{GateDriver, GatePhase},
        settings::{current_desktop_paths, AppSettingsStore},
        shell::{ShellHost, ShellTransition},
        startup::{run_bounded_update_check, StartupContentState, UpdateCheckOutcome},
    },
    audio::{follow::AudioFollower, SharedAudioRouter},
};
use bfe_desktop::host::{
    resolve_server_executable, ClosePrompt, HostController, HostControllerConfig, HostJoinInfo,
    HostOptions, HostStartError,
};
use bfe_shell::{
    audio::ShellAudioMixer,
    launch::BattleRequest,
    screens::{MultiplayerLaunch, PopupState, ScreenId},
};
mod text_input;

use glow::HasContext;
use glutin::{
    config::ConfigTemplateBuilder,
    context::{ContextApi, ContextAttributesBuilder, Version},
    display::{GetGlDisplay, GlDisplay},
    prelude::*,
    surface::SwapInterval,
};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{DeviceEvent, DeviceId, ElementState, Ime, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

#[cfg(target_os = "linux")]
mod wayland_reader;
#[cfg(target_os = "linux")]
mod x11_pointer;


/// Target battle to load during [`AppState::BattleLoading`].
#[derive(Clone, Debug)]
pub enum BattleLoadTarget {
    Replay(replays::Target),
    /// Local Instant Action battle (`BattleRequest` and current index in its playlist rotation).
    InstantAction {
        /// Mission and playlist configuration selected on `ScreenId::InstantAction`.
        request: BattleRequest,
        /// Zero-based index into `request.playlist` for the battle being loaded.
        playlist_index: usize,
    },
    /// Online or locally hosted multiplayer battle joined over UDP (`online::client::Client`).
    Online {
        /// Target server address, port, map, era, and player name.
        launch: MultiplayerLaunch,
    },
}

impl BattleLoadTarget {
    /// Identify the selected round in the report even when loading stopped before the world opened.
    fn log_label(&self) -> String {
        match self {
            Self::InstantAction { request, playlist_index } => {
                let battle = request.battle_at(*playlist_index);
                let era = battle.era.or(request.era.as_deref()).unwrap_or("cw");
                let name = format!("instant action {}/{}:{era}:{}", battle.family.as_str(), battle.map, battle.mode);
                match request.playlist.as_ref() {
                    Some(list) if list.entries.len() > 1 => {
                        format!("{name} (round {} of {})", playlist_index + 1, list.entries.len())
                    }
                    _ => name,
                }
            }
            Self::Replay(target) => format!("replay {}/{}", target.family.as_str(), target.map),
            Self::Online { .. } => "online join".into(),
        }
    }

    /// Only skip a missing mission in this run. Removing one entry on every
    /// failure also bounds the work when the whole list is unavailable.
    fn after_missing_mission(&self, error: &str) -> Option<BattleRequest> {
        let Self::InstantAction { request, playlist_index } = self else { return None };
        let list = request.playlist.as_ref()?;
        let battle = request.battle_at(*playlist_index);
        if list.entries.len() < 2 || *playlist_index >= list.entries.len()
            || battle.family != bfe_family::GameFamily::Swbf2
        {
            return None;
        }
        let era = battle.era.unwrap_or("cw");
        let path = format!("maps/{}/scripts/{era}-{}.json", battle.map, battle.mode);
        if error.strip_prefix("Content: prepared mission scripts: missing mission manifest ")? != path {
            return None;
        }
        let mut entries = list.entries.clone();
        entries.remove(*playlist_index);
        // The following battle now occupies this index. The last wraps to zero.
        let mut next = BattleRequest::from_rotation(None, None, entries, *playlist_index as isize, list.random).ok()?;
        next.ai = request.ai.clone();
        next.seed = request.seed;
        Some(next)
    }

    /// Returns the map identifier (`"nab2"`, `"tat1"`, `"bes1"`, etc.) for the battle being loaded.
    pub fn map_id(&self) -> &str {
        match self {
            Self::Replay(target) => &target.map,
            Self::InstantAction {
                request,
                playlist_index,
            } => request
                .playlist
                .as_ref()
                .and_then(|p| p.entries.get(*playlist_index))
                .map(|e| e.map.as_str())
                .unwrap_or(request.map.as_str()),
            Self::Online { launch } => {
                if launch.map.is_empty() {
                    "nab2"
                } else {
                    launch.map.as_str()
                }
            }
        }
    }
}

impl AppState {
    fn hides_mission_cursor(&self) -> bool {
        use bfe_family::GameFamily::Swbf2;
        match self {
            Self::BattleLoading { target, .. } => match target {
                BattleLoadTarget::Replay(target) => target.family == Swbf2,
                BattleLoadTarget::InstantAction { request, playlist_index } =>
                    request.battle_at(*playlist_index).family == Swbf2,
                BattleLoadTarget::Online { launch } => launch.family == Swbf2,
            },
            // The pointer goes too while only the spawn wave count shows (nothing to point at), and returns
            // when the scoreboard or chat opens over the wait.
            Self::Battle(battle) => {
                (battle.authority.family() == Swbf2 && battle.wants_pointer_lock())
                    || (battle.spawn_waiting_hidden() && !battle.any_board_open() && !battle.chat.is_open())
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod mission_cursor_tests {
    use super::*;

    #[test]
    fn loading_uses_the_selected_game_and_shell_restores_the_pointer() {
        for (map, hidden) in [("swbf2/valley", true), ("swbf1/valley", false)] {
            let target = BattleLoadTarget::InstantAction {
                request: BattleRequest::single(map, None::<&str>).unwrap(),
                playlist_index: 0,
            };
            assert_eq!(AppState::BattleLoading {
                target, frames_drawn: 0, work: Default::default(),
            }.hides_mission_cursor(), hidden);
        }
        assert!(!AppState::Shell.hides_mission_cursor());
    }
}

/// Top-level standalone game state machine.
pub enum AppState {
    /// Startup content discovery and background preparation loader screen.
    StartupLoader(StartupContentState),
    /// Front-end shell (`Gate`, `Main`, `InstantAction`, `bfe-interface` `Options`, `Multiplayer`, `HostDialog`).
    Shell,
    /// Progress screen displayed while `HostController::start` spawns `bfeserver` and polls `/info`.
    HostStarting {
        /// Validated host configuration from `SET GAME OPTIONS`.
        options: HostOptions,
        /// Online launch descriptor that will be updated with `HostJoinInfo` once `/info` responds.
        launch: MultiplayerLaunch,
        /// A failed start can name the mission to select on the Host Server screen.
        rx: mpsc::Receiver<Result<HostJoinInfo, HostStartError>>,
        /// Number of loading frames rendered while waiting for `/info`.
        frames_drawn: u32,
    },
    /// Animated planet zoom loading screen rendered before admitting/connecting a battle.
    BattleLoading {
        /// Instant Action or Online battle target to initialize once loading frames complete.
        target: BattleLoadTarget,
        /// Number of loading frames rendered so far.
        frames_drawn: u32,
        work: Box<loading::Work>,
    },
    /// Active 3D battle with `bfe-battle-ui` overlays (`Spawn`, `HUD`, `Scoreboard`, `Pause`).
    Battle(Box<BattleController>),
    /// A 2005 battle this client sits out: the loading screen says why, the
    /// map-free connection stays up, and the next battle loads on its own.
    SitOut {
        session: Box<crate::online::sitout::SitOut>,
        /// The launch that carries on to the next battle.
        launch: MultiplayerLaunch,
    },
}

/// Main entry point for `bfe-client`.
///
/// Parses command-line arguments first so `--help` / `--version` exit 0 immediately
/// before touching any display server or audio device, then runs [`run_standalone_game`].
pub fn run(with_audio: bool) {
    let _ = frame_log::PROCESS_START.set(Instant::now());
    bfe_render::hitch::init_from_env();
    keep_large_allocations_mapped();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(args) {
        Ok(CliDispatch::Help(text)) => {
            // Print usage text to stdout and exit 0 cleanly.
            println!("{text}");
            std::process::exit(0);
        }
        Ok(CliDispatch::Version(ver)) => {
            // Print package version to stdout and exit 0 cleanly.
            println!("{ver}");
            std::process::exit(0);
        }
        Ok(CliDispatch::Standalone(opts)) => {
            // The system the menus name on exit ("EXIT TO FEDORA"): its files read once, here.
            let _ = bfe_battle_ui::system_name::system_name();
            // Launch the default standalone native game lifecycle.
            // Scripted and bench runs have nobody to click a dialog away.
            // Nor a start another version handed off to (BFE_LAUNCH_TOKEN): it waits for
            // this one to exit on an error and then runs itself, which a dialog would hold up.
            // Nor the icon bake, which must never show anything.
            let player = opts.script.is_none() && opts.bake_icon.is_none() && std::env::var_os("BFE_BENCH").is_none();
            let handed_off = std::env::var_os("BFE_LAUNCH_TOKEN").is_some();
            let attended = player && !handed_off;
            // Before the first dialog a start can show.
            bfe_render::hud_model2::catalog::init_language_preference(&bfe_desktop::paths::user_data_dir());
            // One game at a time per player's data folder: a second start would prepare into the
            // same library as the one already running.
            if attended && !instance::claim(&bfe_desktop::paths::user_data_dir()) {
                // The running game brings its window forward; one that does not answer (an older
                // version) is named in words instead.
                if instance::ask_focus(&bfe_desktop::paths::user_data_dir()) {
                    eprintln!("game: brought the running game's window forward");
                    std::process::exit(0);
                }
                eprintln!("{}", instance::ALREADY_RUNNING);
                folder_dialog::fatal_message(&text_language::told(instance::ALREADY_RUNNING));
                std::process::exit(0);
            }
            if player && handed_off {
                instance::claim_after_handoff(&bfe_desktop::paths::user_data_dir());
            }
            if let Err(err) = run_standalone_game(opts, with_audio) {
                eprintln!("{err}");
                if attended { folder_dialog::fatal_message(&text_language::told(&err)); }
                std::process::exit(1);
            }
        }
        Err(err) => {
            // Report invalid CLI arguments to stderr and exit 1.
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}

/// The window's event loop, on a window system whose libraries this system has
/// (Linux: `display_libraries`); a player without them reads which to install.
fn new_event_loop() -> Result<EventLoop<()>, String> {
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "linux")]
    match display_libraries::choose() {
        Ok(display_libraries::Backend::Default) => {}
        Ok(display_libraries::Backend::X11) => {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        }
        Ok(display_libraries::Backend::Wayland) => {
            use winit::platform::wayland::EventLoopBuilderExtWayland;
            builder.with_wayland();
        }
        // The caller prints it and shows it in a dialog.
        Err(message) => return Err(message),
    }
    // The menu bar is the game's own (mac_menu), set once the window opens.
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_default_menu(false);
    }
    builder.build().map_err(|e| e.to_string())
}

/// Runs the standalone native game (`Startup` -> `StartupLoader` -> `Shell` -> `Battle`).
pub fn run_standalone_game(opts: StandaloneOptions, with_audio: bool) -> Result<(), String> {
    // The icon bake (`--bake-icon`): its own hidden window, nothing else of the game starts.
    if let Some(dir) = &opts.bake_icon {
        return icon_bake::run(&opts, dir);
    }
    // 1. Resolve application data paths and load `DesktopSettings`, `bfe_interface::Settings`,
    //    and `PersistedPlayerSettings`.
    let paths = current_desktop_paths();
    bfe_render::hud_model2::catalog::init_language_preference(&paths.user_data_dir);
    let ask_language = opts.script.is_none() && std::env::var_os("BFE_BENCH").is_none()
        && language_picker::first_start(&paths, opts.content_dir.as_deref());
    if ask_language { language_picker::begin_question(&paths.user_data_dir); }
    let mut settings = AppSettingsStore::load(paths);
    if let Some(fullscreen) = opts.fullscreen_override(std::env::var_os("BFE_BENCH").is_some()) {
        settings.interface.override_value("fullscreen", fullscreen);
    }
    settings.apply_online_preferences();
    settings.enable_async_player_save();
    bfe_desktop::linux_integration::integrate_in_background();
    // Reconcile interrupted removals before any profile can be read or
    // changed. Only the old folders go to the background worker.
    let mods = bfe_desktop::mods::ModContext::new(&settings.paths.user_data_dir, &settings.paths.content_root);
    let removals = mods.interrupted_removals();
    // An import the last session did not finish (the window closed, the computer stopped) left
    // its staging folder: it goes, in the background, so it never holds disk space for long.
    let imports = settings.paths.user_data.join("content-imports");
    std::thread::spawn(move || {
        let removed = bfe_desktop::pack::clean_interrupted_imports(&imports);
        if removed > 0 {
            eprintln!("content import: removed {removed} unfinished import folder(s)");
        }
        if let Err(error) = removals.and_then(|work| work.map_or(Ok(()), |old| old.finish())) {
            eprintln!("mods: {error}");
        }
    });

    // 2. Bounded startup update handoff/check before opening the window (<= 1.5s timeout).
    if let UpdateCheckOutcome::UpdateAvailable { version, kind } =
        run_bounded_update_check(&settings, opts.skip_update_check)
    {
        eprintln!("update available: {version} ({kind})");
    }
    // The updater of this run (no newer installed version took over above): it looks at the
    // feed now and every half hour, and the menus show what it does (app/updates.rs).
    let updates = updates::UpdateUi::start(
        &settings.paths.user_data,
        settings.desktop.auto_check_updates,
        opts.skip_update_check || opts.script.is_some(),
    );
    // A player coming from the Electron build keeps their player ID and consent.
    let adopted = bfe_online::adopt_desktop_profile(&settings.paths.user_data);
    if !adopted.is_empty() {
        eprintln!("adopted from the previous build: {}", adopted.join(", "));
    }
    // The consent file records the online notice; the menus read this flag.
    if bfe_online::default_consent_path().is_some_and(|path| bfe_online::read_online_consent(&path)) {
        settings.player.privacy_notice_accepted = true;
    }

    // 3. Resolve prepared content or start a background `PrepareSession`.
    let startup_content = StartupContentState::begin(opts.content_dir.as_deref(), &settings);

    // 4. Wire `bfe_desktop::host::HostController` and re-attach to any surviving hosted
    //    server (`attach()`) at startup.
    let env_map: BTreeMap<String, String> = std::env::vars().collect();
    let current_exe = std::env::current_exe().ok();
    let mut host_cfg = HostControllerConfig::new(
        settings.paths.user_data.join("server"),
        settings.paths.content_root.clone(),
    );
    host_cfg.executable = resolve_server_executable(
        &env_map,
        current_exe.as_deref(),
        Some(&settings.paths.project_root),
    );
    host_cfg.online_consent = settings.player.privacy_notice_accepted;
    // A hosted game registers with the master this client lists from.
    host_cfg.master_url = bfe_online::master::resolve_master_url();
    // A user folder that cannot be written must not stop the program before its first screen,
    // which says so in plain words: the hosting state then lives in the system's temporary folder.
    let host_controller = match HostController::new(host_cfg.clone()) {
        Ok(controller) => controller,
        Err(error) => {
            eprintln!("host controller: {error}; using the temporary folder for hosting state");
            host_cfg.state_root = std::env::temp_dir().join("battlefront-eternal-server");
            HostController::new(host_cfg).map_err(|e| format!("host controller init: {e}"))?
        }
    };
    if let Err(err) = host_controller.attach() {
        eprintln!("host controller attach warning: {err}");
    }
    let host_controller = Arc::new(Mutex::new(host_controller));

    // 5. Initialize the shared audio router (`ShellAudioMixer` <-> live battle `Stream`),
    //    falling back to headless quantum pumping if no audio output device is available.
    let audio_router = SharedAudioRouter::new();
    let audio_output = AudioFollower::start(audio_router.clone(), with_audio && opts.audio);

    // 6. The `--script ia:<MAP>` driver, when asked for.
    let gate = opts
        .script
        .as_deref()
        .and_then(|name| name.strip_prefix("ia:").or((name == "online").then_some("online")))
        .filter(|map| !map.trim().is_empty())
        .map(|map| GateDriver::new(map, opts.shots_dir.clone()));

    // 7. Create the `winit` event loop in continuous `Poll` mode for 60 Hz rendering.
    let event_loop = new_event_loop()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    #[cfg(target_os = "linux")]
    let _wayland_reader = wayland_reader::start(event_loop.owned_display_handle());

    let platform_smoke = (opts.script.as_deref() == Some("platform-smoke"))
        .then(|| platform_smoke::Smoke::new(opts.shots_dir.clone()));
    // A scripted run and a measurement draw every frame they can.
    let unpaced = std::env::var_os("BFE_FRAME_UNPACED").is_some() || opts.script.is_some();
    let pad = gamepad::Pad::new(&settings.paths.user_data, &settings.player.profile_name);
    let mut app = StandaloneWindowApp {
        ask_language,
        platform_smoke,
        folder_dialog: None,
        dialog_use: DialogUse::Folder,
        score_replay: None,
        opts,
        gpu_driver: String::new(),
        settings,
        host_controller,
        host_watch: host_watch::HostWatch::default(),
        host_manage: Default::default(),
        sound_session: None,
        additions: Default::default(),
        later: None,
        later_session: optional_later::Session::default(),
        later_reload: None,
        sound_content: None,
        sound_left: Vec::new(),
        menu_after_add: false,
        updates,
        in_battle: false,
        audio_router,
        _audio_output: audio_output,
        window_size: winit::dpi::PhysicalSize::new(0, 0),
        state: AppState::StartupLoader(startup_content),
        shell: None,
        #[cfg(target_os = "linux")]
        x11_grab: None,
        slint_ui: None,
        window: None,
        context: None,
        gl: None,
        pad,
        focused: true,
        hidden: false,
        pointer_locked: false,
        touch: touch::TouchScreen::new(),
        mission_cursor_hidden: false,
        pointer_icon: winit::window::CursorIcon::Default,
        cursor_physical: [0.0; 2],
        cursor_seen: false,
        hover_screen: None,
        hover_frames: 0,
        text_input: text_input::TextInput::default(),
        modifiers: ModifiersState::empty(),
        ime_preedit: false,
        clipboard: arboard::Clipboard::new().ok(),
        window_mode: Default::default(),
        display_mode: Default::default(),
        resize_guard: Default::default(),
        started: Instant::now(),
        last_frame: Instant::now(),
        frame_log: frame_log::FrameLog::default(),
        startup_log: frame_log::StartupLog::default(),
        icon: icon_host::IconHost::default(),
        frame_phase: frame_log::Phase::Other,
        pacer: frame_pacer::FramePacer::new(0.),
        display: Default::default(),
        unpaced,
        pace_revision: u64::MAX,
        paced: false,
        swap_waits: false,
        loading_drawn: 0.,
        curtain: curtain::Curtain::default(),
        held_shell: None,
        held_battle: None,
        music_rise: false,
        wayland: false,
        last_chance: Instant::now(),
        last_present: Instant::now(),
        redraw_asked: None,
        refresh_read: None,
        presence: presence::RichPresence::new(),
        gate,
        bench: bench::Bench::from_env(),
        restart: None,
        start_guard: None,
        error: None,
    };

    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    if let Some(err) = app.error.take() {
        return Err(err);
    }
    if let Some(command) = app.restart.take() {
        // Normal exit has restored the display mode and drained profile writes.
        // Release the old window and graphics resources before opening a new session.
        drop(app);
        return renderer_restart::launch(command);
    }
    Ok(())
}

/// Top-level `winit` [`ApplicationHandler`] owning the OS window, EGL/GLX surface,
/// OpenGL context, [`ShellHost`], [`HostController`], Discord presence, and [`AppState`].
/// What the answer of the open chooser is for.
enum DialogUse {
    /// A game install or prepared content folder (first run, `CHOOSE GAME FOLDER`).
    Folder,
    /// An archive to import; the content folder in use is carried along (none on a first run).
    Import(Option<PathBuf>),
    /// Where to write the export of these games of this content folder.
    Export(PathBuf, Vec<bfe_family::GameFamily>),
}

/// Opens a web page in the player's browser.
fn open_page(url: &str) {
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    }
}

/// The command that shows a folder in the system's file browser: Explorer on Windows, Finder on
/// macOS, the desktop's own file manager elsewhere.
fn folder_command(dir: &Path) -> std::process::Command {
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("/usr/bin/open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    command.arg(dir);
    command
}

/// Opens a folder in the system's file browser.
fn open_folder(dir: &Path) {
    let _ = folder_command(dir).spawn();
}

thread_local! {
    /// The clipboard COPY DETAILS writes to, kept for the program's life: on Linux a clipboard's
    /// text is served by its owner and would vanish with it.
    static CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
}

/// Puts `text` on the system clipboard; whether it took.
fn copy_text(text: &str) -> bool {
    CLIPBOARD.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = arboard::Clipboard::new().ok();
        }
        slot.as_mut().is_some_and(|clipboard| clipboard.set_text(text.to_string()).is_ok())
    })
}

/// Whether a content folder was prepared by this version of the importers.
fn content_is_current(dir: &Path) -> bool {
    bfe_desktop::prepare::checkout_content_version().is_ok_and(|version| {
        bfe_desktop::prepare::prepared_content_current(
            bfe_desktop::prepare::read_prepare_state(Some(dir)).as_ref(),
            &version,
        )
    })
}

struct StandaloneWindowApp {
    ask_language: bool,
    // Physical window coordinates are mapped once into the active interface plane.
    cursor_physical: [f64; 2],
    // Whether the pointer has been seen over the window, and the front-end screen it last lit a row on.
    cursor_seen: bool,
    hover_screen: Option<bfe_shell::screens::ScreenId>,
    hover_frames: u8,
    text_input: text_input::TextInput,
    modifiers: ModifiersState,
    ime_preedit: bool,
    clipboard: Option<arboard::Clipboard>,
    /// Parsed command-line options (`--width`, `--height`, `--script`, `--server`, etc.).
    opts: StandaloneOptions,
    /// How this start's graphics driver is given the shaders (`bfe_render::shader::driver_line`),
    /// for the logs.
    gpu_driver: String,
    score_replay: Option<replays::ScorePlayback>,
    /// Persistent desktop, `bfe-interface`, and player settings store.
    settings: AppSettingsStore,
    /// Thread-safe handle to `bfe_desktop::host::HostController` for local server hosting.
    host_controller: Arc<Mutex<HostController>>,
    /// The hosted server's status as the Host Server screen last read it.
    host_watch: host_watch::HostWatch,
    host_manage: host_manage::HostManage,
    sound_session: Option<bfe_desktop::prepare::PrepareSession>,
    /// Files added to prepared content since it was prepared, added in the menus.
    additions: content_additions::Additions,
    /// The optional work PLAY NOW left for later, running while the player is in the menus.
    later: Option<optional_later::Later>,
    /// Failed background jobs and notices awaiting a free menu.
    later_session: optional_later::Session,
    /// A game prepared in the background is in: the menu reloads with it once, at the main menu.
    later_reload: Option<PathBuf>,
    sound_content: Option<PathBuf>,
    /// The games of the library whose sound the menu has still to look after this start, each
    /// with the library: one session at a time, the next when the one before it has ended.
    sound_left: Vec<(PathBuf, bfe_family::GameFamily)>,
    /// ADD A GAME opened the first run from the main menu: when the menus are loaded again,
    /// they open on the main menu, not on the title screen.
    menu_after_add: bool,
    /// The updater and what the menus show of it (app/updates.rs).
    updates: updates::UpdateUi,
    /// A battle (or its loading, or a hosted start) has the window: no download starts.
    in_battle: bool,
    /// Shared audio router switching cleanly between `ShellAudioMixer` and battle `Stream`.
    audio_router: Arc<SharedAudioRouter>,
    /// The sound output, on a thread of its own.
    _audio_output: AudioFollower,
    /// The window's physical size from its last resize or scale event.
    window_size: winit::dpi::PhysicalSize<u32>,
    /// Active top-level state (`StartupLoader`, `Shell`, `HostStarting`, `BattleLoading`, `Battle`).
    state: AppState,
    /// Front-end shell and loading screen renderer (`bfe-shell` + `bfe-interface`).
    shell: Option<Box<ShellHost>>,
    /// Release the X11 device grab before dropping its borrowed window connection.
    #[cfg(target_os = "linux")]
    x11_grab: Option<x11_pointer::Grab>,
    /// UI releases its graphics resources before the shared context and surface.
    slint_ui: Option<slint_ui::SlintHost>,
    /// The shared device and its surface must be released before the native window.
    context: Option<Rc<crate::graphics::Context>>,
    window: Option<Arc<Window>>,
    /// `glow` function pointer table bound to the current GL context.
    gl: Option<glow::Context>,
    /// Whether the OS window currently has input focus.
    pad: gamepad::Pad,
    touch: touch::TouchScreen,
    focused: bool,
    /// Whether the compositor says the window cannot be seen (minimized or
    /// covered): the client's `document.hidden`, which suspends a local battle.
    hidden: bool,
    /// Whether the cursor is currently locked and hidden for 3D combat mouselook.
    pointer_locked: bool,
    mission_cursor_hidden: bool,
    pointer_icon: winit::window::CursorIcon,
    /// Borderless or exclusive fullscreen, shared by Video Options and F11.
    window_mode: display_mode::WindowMode,
    /// VIDEO OPTIONS RESOLUTION: the display mode set while full screen (display_mode.rs).
    display_mode: display_mode::DisplayMode,
    /// Ends a size the window and the compositor keep handing back and forth.
    resize_guard: resize_guard::ResizeGuard,
    /// When the window was made, for the guard's clock.
    started: Instant,
    /// Timestamp of the previous rendered frame for computing `dt`.
    last_frame: Instant,
    frame_log: frame_log::FrameLog,
    /// The frames from the first to the menu (`startup:` lines in the log).
    startup_log: frame_log::StartupLog,
    /// The icon made from the player's game files (started after the menu's first frame).
    icon: icon_host::IconHost,
    frame_phase: frame_log::Phase,
    /// The frameLimit setting's deadlines, and the settings revision they
    /// were read at.
    pacer: frame_pacer::FramePacer,
    pace_revision: u64,
    /// Whether the display is seen to pace the frames presented.
    display: frame_pacer::Display,
    /// Draw every frame the machine can: `BFE_FRAME_UNPACED`, or a script.
    unpaced: bool,
    /// Whether the last chance to present fell under the frame limit.
    paced: bool,
    /// Whether the surface's swap waits for the display now.
    swap_waits: bool,
    /// What drawing and presenting the last battle loading frame took (s).
    loading_drawn: f64,
    /// The window's fade through black between menus, loading screen and battle, and the change it
    /// holds until the window is black (none while a scripted gate or smoke run drives the window).
    curtain: curtain::Curtain,
    held_shell: Option<ShellTransition>,
    held_battle: Option<BattleTransition>,
    /// The menu music comes back up out of the fade once the menus draw again.
    music_rise: bool,
    /// A Wayland surface, whose compositor says when a frame can be shown.
    wayland: bool,
    /// The last chance to present a frame and the last frame presented.
    last_chance: Instant,
    last_present: Instant,
    /// When the window was asked for a redraw it has not delivered yet.
    redraw_asked: Option<Instant>,
    /// When the monitor's refresh rate was last read.
    refresh_read: Option<Instant>,
    presence: presence::RichPresence,
    /// Optional automated `--script ia:<MAP>` driver.
    gate: Option<GateDriver>,
    /// `BFE_BENCH`: one battle started directly and logged (`bench.rs`).
    bench: Option<bench::Bench>,
    platform_smoke: Option<platform_smoke::Smoke>,
    folder_dialog: Option<mpsc::Receiver<Result<Option<PathBuf>,String>>>,
    /// What the open chooser's answer is for.
    dialog_use: DialogUse,
    /// Prepared only after confirmation and a successful synchronous settings save.
    restart: Option<std::process::Command>,
    /// An experimental renderer's start marker and the frames shown so far
    /// (`graphics::start_guard`). None on OpenGL and once the start has settled.
    start_guard: Option<(std::path::PathBuf, u32)>,
    /// Fatal error message captured during frame stepping or GL initialization.
    error: Option<String>,
}

impl StandaloneWindowApp {
    /// A screen that comes up under a parked pointer lights the row there at once
    /// (it sends a pointer move after the client changes); winit only reports real motion.
    fn hover_where_the_pointer_is(&mut self) {
        let screen = match (&self.state, &self.shell) {
            (AppState::Shell, Some(shell)) => Some(shell.app.current_screen()),
            _ => None,
        };
        if screen != self.hover_screen {
            self.hover_screen = screen;
            // The screen settles over a few frames (its rows are rebuilt as it comes up).
            self.hover_frames = 4;
        }
        if self.hover_frames == 0 {
            return;
        }
        self.hover_frames -= 1;
        if screen.is_some() && self.cursor_seen {
            let [x, y] = self.interface_cursor();
            let takes = self.pointer_takes_focus();
            if let Some(shell) = self.shell.as_mut().filter(|_| takes) {
                shell.handle_cursor_move(x, y);
            }
            // The screen hears where the pointer is (its hover drawn under a parked pointer);
            // the highlight stays with whichever input had it: a screen opening is not movement.
            if let Some(ui) = &mut self.slint_ui {
                ui.repeat_pointer();
            }
        }
    }

    /// Whether a pointer move may move a menu's selection now: the pointer has the highlight
    /// (it really moved since the last key or pad press, pointer_gate.rs).
    fn pointer_takes_focus(&self) -> bool {
        self.slint_ui.as_ref().is_none_or(|ui| ui.pointer_has_highlight())
    }

    pub(super) fn ui_scale(&self) -> f64 {
        let display = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        let setting = self.settings.interface.get_string("interfaceScale");
        bfe_interface::effective_interface_scale(self.opts.size, display, &setting)
    }

    fn interface_cursor(&self) -> [f64; 2] {
        let size = match &self.state {
            AppState::Battle(battle) => battle.size,
            _ => self
                .shell
                .as_ref()
                .map_or(self.opts.size, |shell| shell.layout_size),
        };
        [
            self.cursor_physical[0] * size[0] as f64 / self.opts.size[0].max(1) as f64,
            self.cursor_physical[1] * size[1] as f64 / self.opts.size[1].max(1) as f64,
        ]
    }

    fn text_field(&mut self) -> Option<(&'static str, &mut String, usize)> {
        match &mut self.state {
            AppState::Battle(battle) if battle.chat.is_open() => {
                let limit = if battle.authority.family() == bfe_family::GameFamily::Swbf2 {
                    bfe_battle_ui::chat::SWBF2_CHAT_LIMIT
                } else {
                    bfe_battle_ui::chat::CHAT_LIMIT
                };
                Some(("chat", &mut battle.chat.draft, limit))
            }
            _ => None,
        }
    }

    fn insert_text(&mut self, value: &str) {
        let mut editor = std::mem::take(&mut self.text_input);
        if let Some((field, text, limit)) = self.text_field() {
            editor.focus(Some(field), text);
            editor.insert(text, value, limit);
        } else {
            editor.focus(None, "");
        }
        self.text_input = editor;
        self.refresh_text_field();
    }

    fn refresh_text_field(&mut self) {}

    fn edit_key(&mut self, event: &winit::event::KeyEvent) -> bool {
        let Some(key) = map_shell_key(&event.logical_key) else {
            return false;
        };
        let command = self.modifiers.control_key() || self.modifiers.super_key();
        let shift = self.modifiers.shift_key();
        let paste = if command && key.eq_ignore_ascii_case("v") {
            self.clipboard
                .as_mut()
                .and_then(|clipboard| clipboard.get_text().ok())
        } else {
            None
        };
        let mut editor = std::mem::take(&mut self.text_input);
        let preedit = self.ime_preedit;
        let handled = if let Some((field, text, limit)) = self.text_field() {
            editor.focus(Some(field), text);
            if editor.key(text, &key, shift, command) {
                true
            } else if command && key.eq_ignore_ascii_case("v") {
                if let Some(value) = paste {
                    editor.insert(text, &value, limit);
                }
                true
            } else if !command && !preedit && !matches!(key.as_str(), "Enter" | "Escape" | "Tab") {
                if let Some(value) = &event.text {
                    editor.insert(text, value, limit);
                }
                // Up/down remain host row navigation. Printable keys never reach WASD.
                !matches!(key.as_str(), "ArrowUp" | "ArrowDown")
            } else {
                false
            }
        } else {
            editor.focus(None, "");
            false
        };
        self.text_input = editor;
        if handled {
            self.refresh_text_field();
        }
        handled
    }

    /// The input method rests for the whole of live play, from the battle's
    /// first frame: it has no field to serve there, and left on it can keep
    /// movement keys (a hold-for-accents popup eats the raw key). Live play is
    /// the battle wanting the pointer, so a grab the compositor refuses changes
    /// nothing. On the battle's other screens (spawn, board, the wait for a
    /// wave) only the chat line or the report's text field wakes it, so their
    /// keys are safe too; the shell follows its focused fields. The window
    /// library carries this to text-input on Wayland and to the input context
    /// on X11 alike.
    fn sync_ime_now(&self) {
        if let Some(ui) = &self.slint_ui {
            let bug_text = ui.bug_text_focused();
            let (rest, in_battle, battle_text) = match &self.state {
                AppState::Battle(battle) => (
                    self.focused && battle.wants_pointer_lock(),
                    true,
                    battle.chat.is_open() || bug_text,
                ),
                _ => (false, false, false),
            };
            ui.sync_ime(rest, in_battle, battle_text);
        }
    }

    /// Synchronizes OS cursor grab (`Locked` / `Confined` vs `None`) and cursor visibility
    /// with the active state: locked during 3D combat when no battle UI overlay is open,
    /// and unlocked whenever the shell, spawn screen, scoreboard, or pause menu is active.
    fn sync_pointer_lock(&mut self) {
        self.sync_released_pointer_lock();
        self.sync_ime_now();
        let hidden = self.focused && self.state.hides_mission_cursor();
        if let Some(window) = &self.window {
            if hidden && (!self.mission_cursor_hidden || !self.pointer_locked) {
                window.set_cursor_visible(false);
            } else if !hidden && self.mission_cursor_hidden {
                window.set_cursor_visible(!self.pointer_locked);
            }
        }
        self.mission_cursor_hidden = hidden;
    }

    fn sync_released_pointer_lock(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let icon = self.slint_ui.as_ref().and_then(|ui| ui.cursor()).unwrap_or_else(|| {
            match &self.state {
                AppState::Battle(battle) => battle.cursor_icon(),
                _ => winit::window::CursorIcon::Default,
            }
        });
        if icon != self.pointer_icon {
            window.set_cursor(icon);
            self.pointer_icon = icon;
        }
        let want_lock = match &self.state {
            // Touch play needs no captured mouse, and an X11 grab would keep its fingers.
            AppState::Battle(battle) => self.focused && battle.wants_pointer_lock() && !self.touch.active(),
            _ => false,
        };
        #[cfg(target_os = "linux")]
        if let Some(grab) = &self.x11_grab {
            if let Err(error) = grab.keep_inside(window, self.cursor_physical, self.opts.size) {
                eprintln!("cursor recenter failed: {error}");
            }
        }
        if want_lock == self.pointer_locked {
            return;
        }
        if want_lock {
            let locked = window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined))
                .is_ok();
            #[cfg(target_os = "linux")]
            let locked = if locked {
                match x11_pointer::correct_grab(window, self.touch.enabled) {
                    Ok(grab) => {
                        self.x11_grab = grab;
                        true
                    }
                    Err(error) => {
                        let _ = window.set_cursor_grab(CursorGrabMode::None);
                        eprintln!("cursor confinement failed: {error}");
                        false
                    }
                }
            } else {
                false
            };
            window.set_cursor_visible(!locked);
            self.pointer_locked = locked;
        } else {
            self.release_pointer_lock();
        }
    }

    fn release_pointer_lock(&mut self) {
        #[cfg(target_os = "linux")]
        self.x11_grab.take();
        if let Some(window) = &self.window {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
        self.pointer_locked = false;
    }

    /// Mirror F11 and compositor changes into the controller's copy too. The
    /// next options edit must never restore a stale window preference.
    fn record_window_mode(&mut self, fullscreen: bool, save: bool) {
        let update = |settings: &mut bfe_interface::Settings| {
            if save {
                settings.set("fullscreen", fullscreen);
            } else {
                settings.override_value("fullscreen", fullscreen);
            }
        };
        update(&mut self.settings.interface);
        if let Some(shell) = &mut self.shell {
            let ctrl = &mut shell.options_ctrl;
            update(&mut ctrl.settings);
            if ctrl.display_trial.is_some() {
                ctrl.cancel_display_trial();
            } else if ctrl.stack.top().is_some_and(|page| page.id == "options-video") {
                ctrl.refresh_active_screen();
            }
        }
        if save {
            if let Err(error) = self.settings.save_player() {
                eprintln!("fullscreen preference not saved: {error}");
            }
        }
    }

    /// Whether the current surface is ready for the fullscreen resolution.
    fn sync_window_mode(&mut self, now: Instant) -> bool {
        use display_mode::ModeChange;
        let Some(window) = &self.window else { return false };
        let actual = window.fullscreen().is_some();
        let selected = self.settings.interface.get_bool("fullscreen");
        let change = self.window_mode.sync(selected, actual, now);
        if change == ModeChange::None {
            return selected && actual;
        }
        // Rebuild confinement on the new surface and discard any alternating
        // sizes the compositor reported for the old one.
        self.resize_guard = Default::default();
        if self.pointer_locked {
            self.release_pointer_lock();
        }
        if change == ModeChange::Desktop {
            self.record_window_mode(actual, false);
        } else if let Some(window) = &self.window {
            let monitor = display_mode::monitor_choice(&self.settings.interface);
            window.set_fullscreen(selected.then(|| display_mode::borderless(window.available_monitors(), monitor)));
        }
        self.sync_pointer_lock();
        self.window_mode.fullscreen && actual
    }

    fn toggle_fullscreen(&mut self) {
        let now = Instant::now();
        self.sync_window_mode(now);
        self.record_window_mode(!self.window_mode.fullscreen, true);
        self.sync_window_mode(now);
    }

    /// Open the platform chooser, keeping the setup page responsive while
    /// the selected game or prepared-content directory is validated.
    fn choose_content_folder(&mut self) {
        if self.folder_dialog.is_none() {
            self.dialog_use = DialogUse::Folder;
            if !self.choose_with_pad(gamepad::Purpose::Folder, None, String::new()) {
                self.folder_dialog = Some(folder_dialog::choose());
            }
        }
    }

    fn selected_content_folder(&mut self, folder: PathBuf) {
        use bfe_desktop::discover::resolve_chosen_install;
        let (prev_back, prev_only, prev_manage, prev_copies) = match &self.state {
            AppState::StartupLoader(StartupContentState::FirstRun(model)) => (
                model.back.clone(),
                model.only,
                model.manage.is_some(),
                model.copies.clone(),
            ),
            _ => (None, None, false, Vec::new()),
        };
        let install = resolve_chosen_install(&folder, bfe_family::GameFamily::Swbf1);
        if let Some(install) = install {
            if prev_manage {
                let _ = self.settings.save_game_dir_for(
                    install.family,
                    Some(install.dir.to_string_lossy().into_owned()),
                );
                self.open_game_content(Some(format!(
                    "Found {} in the folder you chose.",
                    games::game_name(install.family)
                )));
                return;
            }
            let copy = bfe_desktop::discover::GameInstall {
                dir: install.dir,
                family: install.family,
                source: "chosen".into(),
                how: "the folder you chose".into(),
                chosen: true,
            };
            let mut setup = first_run::Setup::confirm(vec![copy], &self.settings);
            setup.back = prev_back;
            setup.only = prev_only;
            self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
        } else if let Some(install) = bfe_family::GameFamily::Swbf2
            .is_available()
            .then(|| resolve_chosen_install(&folder, bfe_family::GameFamily::Swbf2))
            .flatten()
        {
            if prev_manage {
                let _ = self.settings.save_game_dir_for(
                    install.family,
                    Some(install.dir.to_string_lossy().into_owned()),
                );
                self.open_game_content(Some(format!(
                    "Found {} in the folder you chose.",
                    games::game_name(install.family)
                )));
                return;
            }
            // A 2005 copy chosen by hand joins the 2004 copy already shown, if any.
            let copy = bfe_desktop::discover::GameInstall {
                dir: install.dir,
                family: install.family,
                source: "chosen".into(),
                how: "the folder you chose".into(),
                chosen: true,
            };
            let mut setup = first_run::Setup::confirm_games(prev_copies, vec![copy], &self.settings);
            setup.back = prev_back;
            setup.only = prev_only;
            self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
        } else if !bfe_content::layout::is_swbf2_marked_dir(&folder)
            && folder.join("common/common.json").is_file()
        {
            self.settings.desktop.chosen_content_dir = Some(folder.to_string_lossy().into_owned());
            self.settings.desktop.preparing_content_dir = None;
            let _ = self.settings.save_desktop();
            self.state = AppState::StartupLoader(StartupContentState::begin(None, &self.settings));
        } else {
            let reason = text_language::told(&bfe_desktop::discover::diagnose_unrecognized_folder(
                &folder,
                bfe_family::GameFamily::Swbf2.is_available(),
            ));
            if !self.choose_with_pad(gamepad::Purpose::Folder, Some(folder.clone()), reason.clone()) {
                self.folder_dialog = Some(folder_dialog::warning(reason, folder));
            }
        }
    }

    /// Opens YOUR GAME CONTENT from the Main Menu, Options, or any setup error
    /// screen: inspects receipts against files on disk, shows free space, and
    /// offers CHECK MY CONTENT, REPAIR CONTENT, ADD ENHANCED SOUND, or a safe
    /// beside-and-swap rebuild of either or both games.
    pub(crate) fn open_game_content(&mut self, notice: Option<String>) {
        // The optional work running in the menus stops first: this page reads the folders it writes.
        self.later = None;
        let content = self
            .shell
            .as_ref()
            .and_then(|s| s.content_dir.clone())
            .or_else(|| match &self.state {
                AppState::StartupLoader(StartupContentState::FirstRun(model)) => model
                    .back
                    .clone()
                    .or_else(|| model.manage.as_ref().map(|m| m.content_root.clone())),
                _ => None,
            })
            .or_else(|| {
                self.host_controller
                    .lock()
                    .ok()
                    .map(|host| host.config().content_root.clone())
            })
            .unwrap_or_else(|| self.settings.paths.managed_content_dir.clone());
        let env: BTreeMap<String, String> = std::env::vars().collect();
        let home = env.get("HOME").or_else(|| env.get("USERPROFILE")).map(PathBuf::from);
        let platform = settings::current_platform_str();
        let find = |family| {
            let options = bfe_desktop::discover::FindGameOptions {
                platform: platform.into(),
                home: home.clone(),
                env: env.clone(),
                extra: self
                    .settings
                    .desktop
                    .game_dir_for(family)
                    .map(PathBuf::from)
                    .into_iter()
                    .collect(),
            };
            bfe_desktop::discover::find_game_installs_for(&options, family)
        };
        let copies = find(bfe_family::GameFamily::Swbf1);
        let copies2 = if bfe_family::GameFamily::Swbf2.is_available() {
            find(bfe_family::GameFamily::Swbf2)
        } else {
            Vec::new()
        };
        let mut setup =
            first_run::Setup::manage_content(content.clone(), copies, copies2, &self.settings, notice);
        let user_data = &self.settings.paths.user_data;
        if setup.enhanced_sound && matches!(sound_stage::peek(user_data), sound_stage::Next::Width(_)) {
            if let Some(manager) = &mut setup.manage {
                manager.pending_sound = optional_later::pending(user_data, &content).into_iter()
                    .filter(|family| self.later_session.can_run(&content, *family)).collect();
            }
        }
        let tools = games::tools_dir(&self.settings);
        let prepared = games::prepared_games(&content, tools.as_deref());
        let has_playable =
            self.shell.as_ref().and_then(|s| s.content_dir.as_ref()).is_some()
                || prepared.swbf1
                || prepared.swbf2;
        if !has_playable {
            setup.back = None;
        } else {
            self.silence_menu_music();
            self.menu_after_add = true;
        }
        eprintln!("game content: opened for {}", content.display());
        self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
    }

    /// Stops the optional work and the added files; the menus continue them.
    fn pause_optional_work(additions: &mut content_additions::Additions, later: &mut Option<optional_later::Later>) {
        additions.stop();
        if let Some(later) = later.take() {
            later.session.note("paused: the menus were left or MODS was opened; the menus continue it");
            eprintln!("optional work: paused ({})", later.family.as_str());
        }
    }

    /// Before the menus are synced: MODS prepares mods from there, so on the frame or input that
    /// opened it the optional work stops first.
    fn pause_optional_work_for_mods(&mut self) {
        if self.shell.as_ref().is_some_and(|shell| shell.mods.is_some()) {
            Self::pause_optional_work(&mut self.additions, &mut self.later);
        }
    }

    /// Work left after a fresh preparation or PLAY NOW ([`optional_later`]) runs at a low priority while
    /// the player is in the menus, stops when they leave them (a battle, a replay, the start-up
    /// screens), and is told on the main menu's update line.
    fn step_optional_later(&mut self) {
        let content = self.shell.as_ref().and_then(|shell| shell.content_dir.clone());
        let in_menus = matches!(self.state, AppState::Shell)
            && self.sound_session.is_none()
            && self.sound_content.is_none()
            && self.sound_left.is_empty()
            && !self.in_battle
            // An update that is starting opens the same library.
            && !self.updates.restarting()
            // One preparation at a time: MODS has the content for the whole visit.
            && !self.shell.as_ref().is_some_and(|shell| shell.mods.is_some());
        if !in_menus {
            Self::pause_optional_work(&mut self.additions, &mut self.later);
            return;
        }
        // Players may be on a server this computer hosts while its owner is in the menus.
        let user_data = self.settings.paths.user_data.clone();
        let wanted = self.later.is_some()
            || content.as_ref().is_some_and(|content| self.later_session.next(&user_data, content).is_some());
        let hosting = wanted && self.host_watch.hosting(&self.host_controller) != Some(false);
        if hosting && self.later.is_some() {
            Self::pause_optional_work(&mut self.additions, &mut self.later);
        }
        if let Some(folder) = self.shell.as_ref().and_then(|shell| shell.late_look()) {
            eprintln!("mods: reloading the menu with their look");
            self.menu_after_add = true;
            self.state = AppState::StartupLoader(StartupContentState::Ready(folder));
            return;
        }
        // Files added since the content was prepared come first: seconds of work, under the
        // preparation's lock like the optional work.
        if let Some(folder) = content.as_ref().filter(|_| self.later.is_none() && self.later_reload.is_none()) {
            if self.additions.step(folder, &self.settings) {
                return;
            }
        }
        if let Some(later) = &mut self.later {
            let mut media = optional_later::MenuMedia::default();
            let result = later.poll(&mut media);
            if let Some(shell) = self.shell.as_mut() {
                if media.movies {
                    shell.refresh_backdrop(&self.settings);
                }
                if media.music {
                    shell.refresh_menu_music();
                }
            }
            let Some(finished) = result else {
                // Silent as long as a stalled preparation: stopped, and not started by itself
                // again (the sound stage's record says it was far too slow).
                let quiet = later.heard.elapsed().as_secs_f64();
                if quiet >= first_run::STALL_SECONDS {
                    later.session.note(&format!("no progress reported for {quiet:.0} s: stopped; not started by itself again"));
                    eprintln!("optional work: {} reported nothing for {quiet:.0} s; stopped", later.family.as_str());
                    later.sound.slow(&later.latest.steps);
                    self.later_session.fail(&later.content, later.family, later.whole, None);
                    self.later = None;
                }
                return;
            };
            let (family, folder, whole) = (later.family, later.content.clone(), later.whole);
            if finished && whole {
                // The queued game's core is in: it joins the menu (reloaded once, at the main
                // menu), and its optional work follows in the background like the first game's.
                eprintln!("optional work: {} prepared in the background; the menu shows it next", family.as_str());
                optional_later::unqueue(&self.settings.paths.user_data, &folder, family);
                optional_later::remember(&self.settings.paths.user_data, &folder, family);
                self.later_reload = Some(folder);
            } else if finished {
                eprintln!("optional work: {} finished in the background", family.as_str());
                self.later_session.finish_extras(&self.settings.paths.user_data, &folder, family, &later.latest);
                if family == bfe_family::GameFamily::Swbf2 {
                    // Sides and maps it could not build optional packs for are not asked for again at every start.
                    let generation = optional_later::tools_generation(&self.settings.paths.project_root);
                    optional_later::pieces_tried(&self.settings.paths.user_data, &folder, generation);
                    optional_later::attached_tried(&self.settings.paths.user_data, &folder, generation);
                    optional_later::haze_tried(&self.settings.paths.user_data, &folder, generation);
                    optional_later::domes_tried(&self.settings.paths.user_data, &folder, generation);
                    optional_later::movies_tried(&self.settings.paths.user_data, &folder, generation);
                    optional_later::reticles_tried(&self.settings.paths.user_data, &folder, generation);
                    let music_ready = optional_later::music_tried(&self.settings.paths.user_data, &folder, generation);
                    // The menu's movies follow what is prepared now, without a restart.
                    if let Some(shell) = self.shell.as_mut() {
                        if !media.movies {
                            shell.refresh_backdrop(&self.settings);
                        }
                        // Its music too, where the 2005 game's is the only one: read with the menu.
                        if music_ready && shell.app.data.missing && shell.app.data.music.is_empty() {
                            self.later_reload = Some(folder.clone());
                        }
                    }
                }
                startup::record_sound_update(&folder, &self.settings);
            } else if self.later_session.wait_for_folder(later.latest.error.as_deref()) {
                eprintln!("optional work: the folder of {} is in use; tried again in a moment", family.as_str());
            } else {
                eprintln!("optional work: {} ended without finishing; tried again next start", family.as_str());
                self.later_session.fail(&folder, family, whole, Some(&later.latest));
            }
            self.later = None;
            return;
        }
        let Some(content) = content else {
            return;
        };
        // A queued game that is in now joins the menu: once, at the main menu with nothing open.
        if self.later_reload.is_some() {
            let at_main = self.shell.as_ref().is_some_and(|shell| {
                shell.app.popup.is_none() && matches!(shell.app.current_screen(), ScreenId::Main)
            });
            if at_main {
                if let Some(folder) = self.later_reload.take() {
                    eprintln!("optional work: reloading the menu with the game prepared in the background");
                    self.menu_after_add = true;
                    self.state = AppState::StartupLoader(StartupContentState::Ready(folder));
                }
            }
            return;
        }
        if hosting {
            return;
        }
        let Some((family, copy)) = self.later_session.next(&user_data, &content) else {
            return;
        };
        let whole = copy.is_some();
        let Some(game) = copy.or_else(|| self.settings.desktop.game_dir_for(family).map(PathBuf::from)) else {
            // Content from another computer: there is no copy here to finish it from, and nothing to say.
            self.later_session.rest(&content, family);
            return;
        };
        let mut options = first_run::options_for(family, &game, &content, &self.settings, false);
        let (sound, left_out) = optional_later::configure(&mut options, &user_data, whole);
        if let Some(reason) = left_out {
            self.later_session.notices.push_back(reason.into());
            self.settings.desktop.enhanced_sound = Some(false);
            if self.settings.save_desktop().is_ok() {
                let _ = std::fs::remove_file(user_data.join(sound_stage::FILE));
            }
        }
        let log = self.settings.paths.prepare_log_file.with_file_name(optional_later::LOG);
        match bfe_desktop::prepare::PrepareSession::start_with_timings(options, None, Some(log)) {
            Ok(session) => {
                eprintln!("optional work: {} continues in the background{}", family.as_str(), if whole { " (whole game)" } else { "" });
                let latest = bfe_desktop::prepare::create_snapshot();
                self.later = Some(optional_later::Later { session, sound, latest, family, content, heard: Instant::now(), whole });
            }
            Err(error) if self.later_session.wait_for_folder(Some(&error)) => {
                eprintln!("optional work: {error}; tried again in a moment");
            }
            Err(error) => {
                eprintln!("optional work: {} could not start: {error}", family.as_str());
                self.later_session.fail(&content, family, whole, None);
            }
        }
    }

    /// A button of the preparing screen, by its place in the row.
    pub(crate) fn preparing_action(&mut self, index: usize) {
        let action = match &self.state {
            AppState::StartupLoader(StartupContentState::Preparing { latest, queue, .. }) => {
                first_run::preparing_actions(latest, queue).get(index).map(|(_, action)| *action)
            }
            _ => None,
        };
        match action {
            Some(first_run::PrepAction::PlayNow | first_run::PrepAction::Cancel) => self.cancel_preparing(),
            Some(first_run::PrepAction::CopyDetails) => {
                let log = self.settings.paths.prepare_log_file.clone();
                if let AppState::StartupLoader(StartupContentState::Preparing { latest, queue, target_dir, .. }) = &mut self.state {
                    let text = first_run::preparation_details(latest, queue, target_dir, &log);
                    if copy_text(&text) {
                        queue.copied = Some(Instant::now());
                    } else {
                        eprintln!("preparation: the clipboard could not be written; opening the log's folder instead");
                        if let Some(dir) = log.parent() {
                            open_folder(dir);
                        }
                    }
                }
            }
            Some(first_run::PrepAction::OpenLogs) => {
                if let Some(dir) = self.settings.paths.prepare_log_file.parent() {
                    open_folder(dir);
                }
            }
            None => {}
        }
    }

    pub(crate) fn cancel_preparing(&mut self) {
        // With the core done, stopping keeps it: the optional work waits and the game starts.
        if let AppState::StartupLoader(loader) = &mut self.state {
            if loader.play_now() {
                return;
            }
        }
        let result = match &mut self.state {
            AppState::StartupLoader(loader) => loader.cancel_preparing(&mut self.settings),
            _ => None,
        };
        let Some((back, from_manage, had_staging)) = result else {
            return;
        };
        if from_manage {
            let notice = if had_staging {
                "Preparation cancelled. Your existing library was not changed."
            } else {
                "Preparation cancelled."
            };
            self.open_game_content(Some(notice.into()));
        } else if let Some(content) = back {
            self.state = AppState::StartupLoader(StartupContentState::Ready(content));
        } else {
            self.state = AppState::StartupLoader(StartupContentState::begin(None, &self.settings));
        }
    }

    /// Opens the first run for `family` from the menu (the launcher's "prepare Battlefront II"):
    /// its copies are looked for and checked, PREPARE prepares it into the content folder the menu
    /// plays from, and the menu comes back with that content loaded again; BACK TO MENU leaves
    /// without a change. No restart.
    pub(crate) fn add_game(&mut self, family: bfe_family::GameFamily) {
        self.later = None;
        let content = self
            .host_controller
            .lock()
            .map(|host| host.config().content_root.clone())
            .unwrap_or_else(|_| self.settings.paths.managed_content_dir.clone());
        let env: BTreeMap<String, String> = std::env::vars().collect();
        let home = env.get("HOME").or_else(|| env.get("USERPROFILE")).map(PathBuf::from);
        let platform = settings::current_platform_str();
        let options = bfe_desktop::discover::FindGameOptions {
            platform: platform.into(),
            home: home.clone(),
            env: env.clone(),
            extra: self.settings.desktop.game_dir_for(family).map(PathBuf::from).into_iter().collect(),
        };
        let found = bfe_desktop::discover::find_game_installs_for(&options, family);
        let (copies, copies2) = match family {
            bfe_family::GameFamily::Swbf1 => (found, Vec::new()),
            bfe_family::GameFamily::Swbf2 => (Vec::new(), found),
        };
        let mut setup = if copies.is_empty() && copies2.is_empty() {
            first_run::Setup::missing(false)
        } else {
            first_run::Setup::confirm_games(copies, copies2, &self.settings)
        };
        setup.back = Some(content);
        self.menu_after_add = true;
        eprintln!("first run: opened from the menu for {}", family.as_str());
        setup.only = Some(family);
        setup.offer_steam(&self.settings);
        self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
    }

    fn first_run_action(&mut self, index: usize) {
        if self.folder_dialog.is_some() {
            return;
        }
        let AppState::StartupLoader(StartupContentState::FirstRun(model)) = &mut self.state else {
            return;
        };
        let Some((_, action)) = model.actions().get(index).cloned() else {
            return;
        };
        use first_run::Action;
        match action {
            Action::Mac(step) => model.steam_action(step),
            Action::Choose => self.choose_content_folder(),
            Action::Import => {
                // The content in use stays what MAIN MENU returns to if this import fails.
                let content = model
                    .transfer
                    .as_ref()
                    .and_then(|t| t.content.clone())
                    .or_else(|| model.back.clone())
                    .or_else(|| model.manage.as_ref().map(|m| m.content_root.clone()));
                self.dialog_use = DialogUse::Import(content);
                if !self.choose_with_pad(gamepad::Purpose::Import, None, String::new()) {
                    self.folder_dialog = Some(folder_dialog::import_file());
                }
            }
            Action::MainMenu => {
                // Opened from the menu to add a game: back to the menu, nothing changed.
                if let Some(content) = model.back.clone() {
                    self.state = AppState::StartupLoader(StartupContentState::Ready(content));
                    return;
                }
                // One game is ready and the other stopped: the menu opens with the one.
                if matches!(model.stop, first_run::StopKind::Partial { .. }) {
                    let content = self.settings.paths.managed_content_dir.clone();
                    self.settings.desktop.preparing_content_dir = None;
                    let _ = self.settings.save_desktop();
                    self.state = AppState::StartupLoader(StartupContentState::Ready(content));
                    return;
                }
                // `play`: reload the menu, with the startup check deciding first.
                let Some(content) = model.transfer.as_ref().and_then(|t| t.content.clone()) else {
                    return;
                };
                // Either game counts: an imported folder may hold the 2005 game alone.
                let tools = games::tools_dir(&self.settings);
                let plays = content_is_current(&content)
                    || games::prepared_games(&content, tools.as_deref()).swbf2;
                self.state = AppState::StartupLoader(if plays {
                    StartupContentState::Ready(content)
                } else {
                    StartupContentState::FirstRun(Box::new(first_run::Setup::missing(true)))
                });
            }
            Action::Export(choice) => {
                let Some(content) = model.export_games.clone() else {
                    return;
                };
                let games = match choice {
                    Some(family) => vec![family],
                    None => bfe_family::GameFamily::ALL.to_vec(),
                };
                self.dialog_use = DialogUse::Export(content, games);
                self.folder_dialog = Some(folder_dialog::export_file());
            }
            Action::Search => {
                self.state =
                    AppState::StartupLoader(StartupContentState::begin(None, &self.settings))
            }
            Action::Check => model.recheck(&self.settings),
            Action::Prepare | Action::Retry => {
                let back = model.back.clone();
                let games = if model.retry.is_empty() {
                    model.games_to_prepare()
                } else {
                    model.retry.clone()
                };
                if games.is_empty() {
                    // The released screens: TRY AGAIN after a failure prepares the shown copy.
                    let Some(copy) = model.copies.get(model.selected) else {
                        return;
                    };
                    let game = copy.dir.clone();
                    let target = moved::library_or_default(&self.settings);
                    self.state = AppState::StartupLoader(
                        match StartupContentState::start_prepare(&game, &target, &mut self.settings) {
                            Ok(state) => state,
                            Err(error) => {
                                let mut setup =
                                    first_run::Setup::failure(error, Some(game), Vec::new());
                                setup.back = back;
                                StartupContentState::FirstRun(Box::new(setup))
                            }
                        },
                    );
                    return;
                }
                // Not opened from the menu: the saved library, continued or brought up to date where the
                // player keeps it (a drive of its own, a folder they chose), else the default data folder.
                let target = back.clone().unwrap_or_else(|| moved::library_or_default(&self.settings));
                let seconds = |family| model.expected_seconds(family);
                let resumed = model.resume || !model.retry.is_empty();
                let is_fresh_family = |family: bfe_family::GameFamily| match family {
                    bfe_family::GameFamily::Swbf1 => !target.join(".prepare.json").exists(),
                    bfe_family::GameFamily::Swbf2 => !target.join("swbf2").exists(),
                };
                let needed: f64 = games
                    .iter()
                    .filter(|(family, _)| !resumed && is_fresh_family(*family))
                    .map(|(family, _)| model.expected_bytes(*family))
                    .sum();
                let fresh = needed > 0.;
                // A run that continues or updates a library does part of the work: the time a whole
                // preparation takes is not its time, so none is said until the tools have planned
                // (their plan says which steps are done already).
                let seconds = |family| if resumed { 0. } else { seconds(family) };
                let mut queue = first_run::PrepQueue {
                    running: games[0].0,
                    next: games[1..].iter().map(|(f, g)| (*f, g.clone(), seconds(*f))).collect(),
                    resumed,
                    expected: seconds(games[0].0),
                    book: pace::load_book(&self.settings.paths.user_data),
                    back: back.clone(),
                    finish_first: pace::finishes_first(),
                    ..Default::default()
                };
                if let Err(error) = games::can_write(&target) {
                    eprintln!("game data folder not writable: {error}");
                    let mut setup = first_run::Setup::stopped_with(
                        first_run::StopKind::ReadOnly { folder: target },
                        vec![error.to_string()],
                    );
                    setup.back = back;
                    self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
                    return;
                }
                // A fresh preparation (for any family not yet on disk) that cannot fit is stopped
                // before it starts; one that continues has part of its files already.
                let free = games::free_bytes(&target);
                eprintln!(
                    "preparing {}: about {} to write, {} free{}",
                    games.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(" then "),
                    games::size_text(if fresh { needed } else { games.iter().map(|(f, _)| model.expected_bytes(*f)).sum() }),
                    free.map_or_else(|| "unknown".into(), games::size_text),
                    if fresh { "" } else { " (continuing)" }
                );
                queue.needed = model.expected_bytes(games[0].0);
                if let Some(free) = free.filter(|free| fresh && *free < needed) {
                    let mut setup = first_run::Setup::stopped_with(
                        first_run::StopKind::Space { game: games[0].0, needed: Some(needed), free: Some(free), folder: target, started: false },
                        Vec::new(),
                    );
                    setup.retry = games;
                    setup.back = back;
                    self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
                    return;
                }
                let (family, game) = games[0].clone();
                queue.running = family;
                self.state = AppState::StartupLoader(
                    match StartupContentState::start_games(queue, &game, &target, &mut self.settings) {
                        Ok(state) => state,
                        Err(error) => {
                            let mut setup = first_run::Setup::failure(startup::plain_failure(&error), Some(game), Vec::new());
                            setup.retry = games;
                            setup.back = back;
                            StartupContentState::FirstRun(Box::new(setup))
                        }
                    },
                );
            }
            Action::ManageContent => self.open_game_content(None),
            Action::VerifyContent => {
                if let Some(mgr) = &mut model.manage {
                    mgr.start_verify();
                    model.cursor = model.primary_action();
                    model.focus = None;
                }
            }
            Action::SelectReprepare(target) => {
                if let Some(mgr) = &mut model.manage {
                    mgr.confirm = Some(target);
                    mgr.notice = None;
                    model.cursor = model.primary_action();
                    model.focus = None;
                }
            }
            Action::BackToContent => {
                if let Some(mgr) = &mut model.manage {
                    mgr.confirm = None;
                    mgr.notice = None;
                    model.cursor = model.primary_action();
                    model.focus = None;
                }
            }
            Action::ConfirmReprepare => {
                let hosting = self
                    .host_controller
                    .lock()
                    .map(|hc| hc.status().active)
                    .unwrap_or(false);
                let Some((target, content_root, needed, games, back, in_library_only)) = model.manage.as_ref().and_then(|mgr| {
                    let target = mgr.confirm?;
                    let games: Vec<(bfe_family::GameFamily, PathBuf)> = target
                        .families()
                        .into_iter()
                        .filter_map(|family| {
                            mgr.runnable_copy(model, family)
                                .map(|dir| (family, dir.to_path_buf()))
                        })
                        .collect();
                    Some((
                        target,
                        mgr.content_root.clone(),
                        mgr.space_needed(model, target),
                        games,
                        model.back.clone(),
                        mgr.is_in_library_normalize_only(model, target),
                    ))
                }) else {
                    return;
                };
                if hosting {
                    if let Some(mgr) = &mut model.manage {
                        mgr.confirm = None;
                        mgr.notice = Some("Stop your hosted server before changing prepared content.".into());
                        model.cursor = model.primary_action();
                        model.focus = None;
                    }
                    return;
                }
                if in_library_only {
                    match bfe_desktop::reprepare::normalize_swbf2_library_in_place(&content_root) {
                        Ok(changed) => {
                            if let Some(mgr) = &mut model.manage {
                                mgr.confirm = None;
                                mgr.start_verify();
                                mgr.notice = Some(if changed > 0 {
                                    counted!(
                                        "Updated {n} Battlefront II files in place to match the current format. No game copy was needed.",
                                        "Updated {n} Battlefront II file in place to match the current format. No game copy was needed.",
                                        changed
                                    )
                                } else {
                                    "Battlefront II files already match the current format.".into()
                                });
                                model.cursor = model.primary_action();
                                model.focus = None;
                            }
                        }
                        Err(err) => {
                            if let Some(mgr) = &mut model.manage {
                                mgr.confirm = None;
                                mgr.notice = Some(format!("Could not update files in place: {err}"));
                                model.cursor = model.primary_action();
                                model.focus = None;
                            }
                        }
                    }
                    return;
                }
                if games.is_empty() {
                    if let Some(mgr) = &mut model.manage {
                        mgr.confirm = None;
                        mgr.notice = Some("Choose a valid game folder before preparing.".into());
                        model.cursor = model.primary_action();
                        model.focus = None;
                    }
                    return;
                }
                if let Err(error) = games::can_write(&content_root) {
                    eprintln!("game data folder not writable: {error}");
                    let mut setup = first_run::Setup::stopped_with(
                        first_run::StopKind::ReadOnly { folder: content_root },
                        vec![error.to_string()],
                    );
                    setup.back = back;
                    self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
                    return;
                }
                let free = games::free_bytes(&content_root);
                if let Some(free) = free.filter(|free| needed > 0. && *free < needed) {
                    let mut setup = first_run::Setup::stopped_with(
                        first_run::StopKind::Space {
                            game: games[0].0,
                            needed: Some(needed),
                            free: Some(free),
                            folder: content_root,
                            started: false,
                        },
                        Vec::new(),
                    );
                    setup.retry = games;
                    setup.back = back;
                    self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
                    return;
                }
                if matches!(target, content_manage::ReprepareTarget::AddSound(_)) {
                    let _ = std::fs::remove_file(self.settings.paths.user_data.join(sound_stage::FILE));
                    self.settings.desktop.enhanced_sound = Some(true);
                    let _ = self.settings.save_desktop();
                }
                // Work on the library in place does part of a preparation (the Enhanced sound added,
                // what is missing made): no whole preparation's time is said for it.
                let in_place = !target.is_beside_and_swap();
                let seconds = |family| if in_place { 0. } else { model.expected_seconds(family) };
                let queue = first_run::PrepQueue {
                    running: games[0].0,
                    next: games[1..]
                        .iter()
                        .map(|(f, g)| (*f, g.clone(), seconds(*f)))
                        .collect(),
                    resumed: in_place,
                    expected: seconds(games[0].0),
                    needed: model.expected_bytes(games[0].0),
                    book: pace::load_book(&self.settings.paths.user_data),
                    back: back.clone(),
                    staging: None,
                    rebuild_beside: target.is_beside_and_swap(),
                    from_manage: true,
                    ..Default::default()
                };
                let (_family, game) = games[0].clone();
                eprintln!(
                    "game content: starting {:?} for {} ({} needed, {} free)",
                    target,
                    games.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(" then "),
                    games::size_text(needed),
                    free.map_or_else(|| "unknown".into(), games::size_text),
                );
                self.state = AppState::StartupLoader(
                    match StartupContentState::start_games(queue, &game, &content_root, &mut self.settings) {
                        Ok(state) => state,
                        Err(error) => {
                            let mut setup = first_run::Setup::failure(
                                startup::plain_failure(&error),
                                Some(game),
                                Vec::new(),
                            );
                            setup.retry = games;
                            setup.back = back;
                            StartupContentState::FirstRun(Box::new(setup))
                        }
                    },
                );
            }
            Action::Sound => {
                model.enhanced_sound = !model.enhanced_sound;
                self.settings.desktop.enhanced_sound = Some(model.enhanced_sound);
                let _ = self.settings.save_desktop();
            }
            Action::Pick(i) => {
                model.selected = i;
                model.recheck(&self.settings);
            }
            Action::Details => model.show_details = !model.show_details,
            Action::OpenLogs => {
                if let Some(dir) = self.settings.paths.prepare_log_file.parent() {
                    open_folder(dir);
                }
            }
            Action::Dismiss => {
                model.message = None;
                model.cursor = 0;
                model.focus = None;
            }
            Action::Steam | Action::Gog => {
                let store = usize::from(matches!(action, Action::Gog));
                // A build that plays both games opens both games' pages; the released one the 2004 game's.
                if let Some(family) = model.only {
                    open_page(games::store_pages(family)[store]);
                    return;
                }
                if model.two_games {
                    for url in [games::store_pages(bfe_family::GameFamily::Swbf1)[store], games::store_pages(bfe_family::GameFamily::Swbf2)[store]] {
                        open_page(url);
                    }
                    return;
                }
                let url = if matches!(action, Action::Steam) {
                    "https://store.steampowered.com/app/1058020/"
                } else {
                    "https://www.gog.com/game/star_wars_battlefront"
                };
                open_page(url);
            }
        }
    }

    fn load_playlist_round(&mut self, request: BattleRequest) {
        let playlist_index = request.playlist.as_ref().map_or(0, |p| p.round);
        let planned = request.battle_at(playlist_index);
        if let Err(refused) = instant::check(planned) {
            self.leave_failed_battle(false, refused.to_string());
            return;
        }
        if let Some(shell) = &mut self.shell {
            if let Err(message) = shell.prepare_instant_loading(planned, &self.audio_router) {
                self.leave_failed_battle(false, message);
                return;
            }
        }
        self.state = AppState::BattleLoading {
            target: BattleLoadTarget::InstantAction {
                request,
                playlist_index,
            },
            frames_drawn: 0,
            work: Box::default(),
        };
    }

    /// Disconnects the live battle audio stream and re-installs a [`ShellAudioMixer`]
    /// when returning from a battle to the front-end shell.
    ///
    /// Detaches the battle `Stream` (`audio_router.set_live(None)`) and constructs a
    /// fresh [`ShellAudioMixer`] configured with the user's persisted `master_volume`,
    /// `music_volume`, and `interface_volume`.
    /// A battle that cannot go on: back to the main menu (Multiplayer for an online
    /// battle) with the reason in a notice the player closes like any other.
    /// Back to the menus from a battle that cannot go on, with `error` shown: a sentence for the
    /// player (an error in the program's or the driver's own text goes through
    /// [`Self::battle_stopped`] first).
    fn leave_failed_battle(&mut self, online: bool, error: String) {
        eprintln!("battle stopped: {error}; back to the menu");
        let content_dir = self
            .shell
            .as_ref()
            .and_then(|s| s.content_dir.clone())
            .unwrap_or_else(|| self.settings.paths.content_root.clone());
        self.close_departing_battle_options();
        self.state = AppState::Shell;
        self.restore_shell_audio(&content_dir);
        if let Some(shell) = &mut self.shell {
            shell.app.settings.menu_theme = self.settings.player.shell.menu_theme.clone();
            shell.app.stack = vec![ScreenId::Main];
            if online {
                shell.app.stack.push(ScreenId::Multiplayer);
            }
            shell.app.rebuild_cached_rows();
            shell.app.popup = Some(PopupState::Notice { message: error });
        }
        release_freed_memory();
    }

    /// What a bug report says of this program and this computer (the battle adds its own
    /// part): build, simulation and game data, system, graphics, display, settings and games,
    /// and where the logs are. Public credit is a separate choice on the report sheet.
    fn bug_env(
        settings: &AppSettingsStore,
        shell: Option<&ShellHost>,
        gpu_driver: &str,
        window_line: &str,
        hosting_log: Option<std::path::PathBuf>,
        public_credit: Option<&str>,
    ) -> bug_report::Env {
        let release = cli::release_version();
        let own_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
        // The release's commit, from the file the release build puts beside the program.
        let commit = own_dir.as_ref().and_then(|dir| {
            ["resources/bfe-release.json", "bfe-release.json"].iter().find_map(|file| {
                let value: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(file)).ok()?).ok()?;
                Some(value.get("commit")?.as_str()?.to_string())
            })
        });
        // The content folder in use (a start may name another than the settings').
        let content = shell.and_then(|shell| shell.content_dir.as_ref()).unwrap_or(&settings.paths.content_root);
        let about = bfe_shell::version::AboutInfo::from_content_dir(
            &bfe_content::layout::family_dir(content, bfe_family::GameFamily::Swbf1),
            release.as_deref(),
        );
        let line = bfe_shell::version::version_line(Some(&about), None);
        let build = line.split("   ").next().unwrap_or("").to_lowercase();
        let client = format!(
            "{build} (version {}), commit {}",
            release.as_deref().unwrap_or(concat!(env!("CARGO_PKG_VERSION"), " source build")),
            commit.as_deref().unwrap_or("not recorded"),
        );
        // The preparations' own records (their generations) are read by the send, off the frame:
        // the 2005 game's is a large file.
        let simulation = format!(
            "{}; {}",
            bfe_shell::version::DEFAULT_SIMULATION,
            line.split("   ").skip(2).collect::<Vec<_>>().join(" "),
        );
        let records = vec![
            ("2004 content record".to_string(), content.join(".prepare.json")),
            (
                "2005 content record".to_string(),
                bfe_content::layout::family_dir(content, bfe_family::GameFamily::Swbf2).join(".prepare-swbf2.json"),
            ),
        ];
        let system = format!(
            "{} {}, {} logical cores",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, usize::from),
        );
        let graphics = format!("{}; {gpu_driver}", shell.map_or("", |shell| shell.gpu_renderer()));
        let look = settings.player.shell.menu_theme.as_str();
        let display = format!(
            "{window_line}, menu look {}, text language {}",
            match look {
                "bf1" => "Battlefront (2004)",
                "bf2" => "Battlefront II (2005)",
                _ => "Eternal",
            },
            text_language::code(),
        );
        // Every setting with a short value (graphics, sound, play); key bindings are lists
        // and stay out, and so does anything that names the player.
        let mut options = String::new();
        for (key, value) in &settings.interface.values {
            if bug_report::names_the_player(key) {
                continue;
            }
            let short = match value.to_json() {
                serde_json::Value::Number(number) => number.to_string(),
                serde_json::Value::Bool(flag) => flag.to_string(),
                serde_json::Value::String(text) if text.len() <= 32 => text,
                _ => continue,
            };
            options.push_str(&format!("{key}={short} "));
        }
        let prepared = shell.map_or([false; 2], |shell| shell.app.data.prepared_games());
        let game = |family: bfe_family::GameFamily, name: &str| {
            format!(
                "{name}: {}, game folder {}",
                if prepared[usize::from(family == bfe_family::GameFamily::Swbf2)] { "prepared" } else { "not prepared" },
                settings.desktop.game_dir_for(family).unwrap_or("not set"),
            )
        };
        let games = format!(
            "{}; {}; content folder {}",
            game(bfe_family::GameFamily::Swbf1, "Battlefront (2004)"),
            game(bfe_family::GameFamily::Swbf2, "Battlefront II (2005)"),
            content.display(),
        );
        // Every log the game writes: the log folder, the user folder and the folders in it
        // (their `*.log` files, not their contents' contents), the updater's and a hosted server's.
        let logs = settings.paths.prepare_log_file.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        let mut log_places = vec![logs.clone(), settings.paths.user_data.clone()];
        log_places.extend(
            std::fs::read_dir(&settings.paths.user_data)
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.is_dir() && *path != logs && path != content),
        );
        // The launcher icon's bakes keep their log a folder deeper.
        log_places.extend(
            std::fs::read_dir(bfe_desktop::icon::icon_root(&settings.paths.user_data))
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.is_dir()),
        );
        log_places.extend(settings.paths.update_root.clone());
        log_places.extend(hosting_log);
        bug_report::Env {
            public_credit: public_credit.map(str::to_owned),
            facts: vec![
                ("client".to_string(), client),
                ("simulation".to_string(), simulation),
                ("system".to_string(), system),
                ("graphics".to_string(), graphics),
                ("display".to_string(), display),
                ("settings".to_string(), options.trim_end().to_string()),
                ("games".to_string(), games),
            ],
            build,
            records,
            log_places,
            save_dir: logs,
        }
    }

    /// A running battle stopped on `error`, the program's or the graphics driver's own text: it
    /// is kept in battle-errors.log (this program has no console on Windows) and the player
    /// reads what happened in plain words.
    fn battle_stopped(&mut self, error: &str) -> String {
        let renderer = self.shell.as_ref().map_or("", |shell| shell.gpu_renderer()).to_owned();
        battle_fault::record(
            &self.settings.paths.prepare_log_file.with_file_name(battle_fault::LOG),
            &bfe_desktop::prepare::run_header(&self.settings.paths.content_root),
            "a battle that was running",
            &renderer,
            &self.gpu_driver,
            error,
        );
        battle_fault::stopped_message(battle_fault::fault(error))
    }
    /// Leaves a battle sat out for the server list, with the reason when the
    /// session ended on its own.
    fn leave_sit_out(&mut self, reason: Option<String>) {
        let content_dir = self
            .shell
            .as_ref()
            .and_then(|s| s.content_dir.clone())
            .unwrap_or_else(|| self.settings.paths.content_root.clone());
        self.state = AppState::Shell;
        self.restore_shell_audio(&content_dir);
        if let Some(shell) = &mut self.shell {
            shell.app.return_to_battle_menu(ScreenId::Multiplayer);
            if let Some(message) = reason {
                shell.app.popup = Some(PopupState::NamedNotice { message: String::new(), names: battle_fault::disconnected(&message) });
            }
        }
        release_freed_memory();
    }

    /// Whether Escape (or the controller's back) leaves the loading screen now: an online join the
    /// server has not admitted yet (it may be waiting for the server's next battle).
    fn join_can_be_left(&self) -> bool {
        matches!(&self.state, AppState::BattleLoading { target: BattleLoadTarget::Online { .. }, work, .. } if work.awaiting_admission())
    }

    /// Leaves an online join's loading screen at once, back to the server list: the join's waits on
    /// the server end and its answer is not taken.
    fn leave_join_loading(&mut self) {
        if let AppState::BattleLoading { work, .. } = &mut self.state {
            work.cancel();
        }
        eprintln!("online join: left the loading screen; {}", battle::JOIN_CANCELLED);
        let content_dir = self
            .shell
            .as_ref()
            .and_then(|s| s.content_dir.clone())
            .unwrap_or_else(|| self.settings.paths.content_root.clone());
        self.state = AppState::Shell;
        self.restore_shell_audio(&content_dir);
        if let Some(shell) = &mut self.shell {
            shell.app.return_to_battle_menu(ScreenId::Multiplayer);
        }
        release_freed_memory();
    }

    /// Leaves a battle sat out for lacking the server's mods to the server list, with the
    /// server's mods over it (the Get and join sheet the browser's join shows): get them and
    /// join, or back. A server whose battle now needs none the player lacks says so instead.
    pub(crate) fn leave_sit_out_to_mods(&mut self, launch: bfe_shell::screens::MultiplayerLaunch) {
        self.leave_sit_out(None);
        if let Some(shell) = &mut self.shell {
            if !shell.prepare_online_mods(&launch, &self.settings) {
                shell.app.popup = Some(PopupState::Notice {
                    message: "This server's battle needs no mod you lack now. Join it again from the server list.".into(),
                });
            }
        }
    }

    pub(crate) fn leave_sit_out_to_content(&mut self, notice: String) {
        self.state = AppState::Shell;
        if let Some(shell) = &mut self.shell {
            shell.app.stack = vec![ScreenId::Main];
            shell.app.rebuild_cached_rows();
        }
        release_freed_memory();
        self.open_game_content(Some(notice));
    }
    fn restore_shell_audio(&self, content_dir: &Path) {
        if let Some(shell) = &self.shell {
            let family_dir = bfe_content::layout::family_dir(
                content_dir,
                bfe_family::GameFamily::Swbf1,
            );
            let mut mixer = ShellAudioMixer::new(&shell.app.data, Some(&family_dir));
            mixer.start_background_preload();
            mixer.set_volumes(
                shell.app.settings.master_volume,
                shell.app.settings.music_volume,
                shell.app.settings.interface_volume,
            );
            self.audio_router.set_live(None);
            self.audio_router.set_shell(Some(mixer));
            // The menus play stereo.
            crate::audio::want_channels(2);
        }
    }

    /// Handles window/application close requests, consulting `HostController::close_prompt()`
    /// first when a hosted server is active.
    fn request_app_close(&mut self, event_loop: &ActiveEventLoop) {
        // When not running an automated gate script, check if `HostController` has a running
        // hosted server that requires the 3-choice close prompt (`KeepRunning`, `StopAndQuit`, `Cancel`).
        if self.gate.is_none() {
            let maybe_prompt = self
                .host_controller
                .lock()
                .ok()
                .and_then(|hc| hc.close_prompt());
            if let Some(prompt) = maybe_prompt {
                let content_dir = self
                    .shell
                    .as_ref()
                    .and_then(|s| s.content_dir.clone())
                    .unwrap_or_else(|| self.settings.paths.content_root.clone());
                if !matches!(self.state, AppState::Shell) {
                    self.close_departing_battle_options();
                    self.restore_shell_audio(&content_dir);
                    self.state = AppState::Shell;
                }
                if let Some(shell) = &mut self.shell {
                    shell.show_host_close_prompt(&prompt);
                }
                return;
            }
        }
        if let Some(gate) = &self.gate {
            let _ = gate.write_summary_report();
        }
        event_loop.exit();
    }

    /// Blits the offscreen FBO (`src_fb`) of the active shell or battle pass into the
    /// default window framebuffer (`0`) and swaps buffers.
    ///
    /// Uses `glBlitFramebuffer` with `GL_LINEAR` filtering from `READ_FRAMEBUFFER = src_fb`
    /// to `DRAW_FRAMEBUFFER = 0` (the default window surface) and immediately swaps the
    /// window backbuffer through the active renderer.
    fn blit_framebuffer_to_window(&mut self, src_fb: glow::Framebuffer, src_size: [i32; 2]) -> Result<(), String> {
        let (Some(ui), Some(context)) = (&self.slint_ui, &self.context)
        else {
            return Err("window presentation resources missing".into());
        };
        // Both Slint adapters paint before the host's sole window swap.
        let timer = match &mut self.state { AppState::Battle(b) => { let c = &mut b.scene.bridge.r.core; c.profile.begin(&c.gl) } _ => None };
        ui.render(src_fb, src_size)?;
        if let AppState::Battle(battle)=&mut self.state{
            context.capture_ui(&mut battle.scene);
            let c = &mut battle.scene.bridge.r.core; c.profile.end(&c.gl, "window composite", timer);
            let inactive = context.frame_clock().hidden(self.hidden || !self.focused);
            battle.scene.resolution_presented(battle.pause_menu.is_open || inactive)?;
        }
        let swap = match &self.state { AppState::Battle(b) => b.scene.bridge.r.core.profile.clock(), _ => None };
        let swapped = context.present();
        if let AppState::Battle(b) = &mut self.state { b.scene.bridge.r.core.profile.cpu("window swap", swap); }
        swapped
    }

    /// Polls `glGetError()` after each frame and increments `gate.gl_errors` if non-zero.
    ///
    /// Invoked at the end of every rendered frame in [`Self::step_frame`]. Any non-zero
    /// `glGetError()` code increments `gate.gl_errors` so `--script ia:<MAP>` can assert
    /// `glErrors == 0` across all 24 shell and battle phases.
    fn check_gl_errors(&mut self) {
        if let Some(gl) = &self.gl {
            let err = crate::headless::gl_error(gl);
            if err != glow::NO_ERROR {
                if matches!(self.state, AppState::BattleLoading { .. }) {
                    eprintln!("battle loading: graphics error {err:#x} after presenting the loading screen");
                }
                if let Some(gate) = &mut self.gate {
                    gate.gl_errors += 1;
                }
                if self.platform_smoke.is_some() {
                    self.error = Some(format!("platform smoke GL error {err}"));
                }
            }
        }
    }
}

/// A window with its current OpenGL context, as the game and the icon bake open it.
pub(crate) struct GlFrame {
    pub window: Window,
    pub display: glutin::display::Display,
    pub context: glutin::context::PossiblyCurrentContext,
    pub surface: glutin::surface::Surface<glutin::surface::WindowSurface>,
    pub wayland: bool,
}

/// Opens `attrs` as a window with an 8-bit RGBA, 24-bit depth, 8-bit stencil single-sample
/// config and an OpenGL ES 3.0 context (desktop OpenGL 3.3 when asked or as the fallback).
pub(crate) fn open_gl_window(event_loop: &ActiveEventLoop, attrs: winit::window::WindowAttributes, desktop_gl: bool) -> Result<GlFrame, String> {
    let template = ConfigTemplateBuilder::new()
        .with_alpha_size(8)
        .with_depth_size(24)
        .with_stencil_size(8);
    let (window, config) = DisplayBuilder::new()
        .with_window_attributes(Some(attrs))
        .build(event_loop, template, |configs| {
            configs
                .reduce(|a, b| {
                    if b.num_samples() == 0 && a.num_samples() != 0 {
                        b
                    } else {
                        a
                    }
                })
                .expect("GL config")
        })
        .map_err(|e| e.to_string())?;
    let window = window.ok_or("window was not created")?;
    eprintln!("startup: window {:.3} s after start", frame_log::since_start(Instant::now()));
    let raw_handle = window.window_handle().map_err(|e| e.to_string())?.as_raw();
    let wayland = matches!(raw_handle, raw_window_handle::RawWindowHandle::Wayland(_));
    let display = config.display();

    // Prefer OpenGL ES 3.0 (the shaders are GLSL ES 3.00), falling back to desktop OpenGL 3.3.
    let context_api = if desktop_gl {
        ContextApi::OpenGl(Some(Version::new(3, 3)))
    } else {
        ContextApi::Gles(Some(Version::new(3, 0)))
    };
    let ctx_attrs = ContextAttributesBuilder::new()
        .with_context_api(context_api)
        .build(Some(raw_handle));
    let fallback_attrs = ContextAttributesBuilder::new()
        .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
        .build(Some(raw_handle));

    let not_current = unsafe {
        display
            .create_context(&config, &ctx_attrs)
            .or_else(|_| display.create_context(&config, &fallback_attrs))
    }
    .map_err(|e| format!("The graphics driver offers neither OpenGL ES 3.0 nor OpenGL 3.3, which the game needs ({e}). Update the graphics driver; a GPU older than OpenGL 3.3 cannot run it."))?;

    let surface_attrs = window
        .build_surface_attributes(Default::default())
        .map_err(|e| e.to_string())?;
    let surface = unsafe { display.create_window_surface(&config, &surface_attrs) }
        .map_err(|e| e.to_string())?;
    let context = not_current
        .make_current(&surface)
        .map_err(|e| e.to_string())?;
    let _ = surface.set_swap_interval(&context, SwapInterval::DontWait);
    Ok(GlFrame { window, display, context, surface, wayland })
}

/// The stages of the programs the window compiles itself, outside the renderer's catalog (the
/// first-run fill probe and the blur behind a page), for an OpenGL ES context or a desktop one:
/// name, vertex, fragment. For the shader checks (`render-smoke --dump-shaders`).
pub fn own_shader_stages(es: bool) -> Vec<(&'static str, String, String)> {
    let [probe_vertex, probe_fragment] = gpu_probe::stages(es);
    let [blur_vertex, blur_fragment] = page_blur::stages(es);
    vec![("fill-probe", probe_vertex, probe_fragment), ("page-blur", blur_vertex, blur_fragment)]
}

/// A `glow` handle on the display's current context.
pub(crate) fn gl_context(display: &glutin::display::Display) -> glow::Context {
    unsafe { glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name)) }
}

impl ApplicationHandler for StandaloneWindowApp {
    /// Initializes the OS window, GL surface/context, and [`ShellHost`] on first resume.
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // From here on, before the graphics driver is asked for anything, this start's lines are on disk.
        if let Some(logs) = self.settings.paths.prepare_log_file.parent() {
            crate::client_log::write_to(logs, &bfe_desktop::prepare::run_header(&self.settings.paths.content_root));
        }
        let init_result = (|| -> Result<(), String> {
            let fullscreen = self.settings.interface.get_bool("fullscreen");
            let mut attrs = Window::default_attributes()
                .with_title("Battlefront Eternal")
                .with_inner_size(PhysicalSize::new(
                    self.opts.size[0] as u32,
                    self.opts.size[1] as u32,
                ))
                .with_visible(true);
            // A Mac's display has two device pixels to the point. The window nobody sized is
            // 1280x720 points there, the size it has to the eye elsewhere, not a quarter of it.
            #[cfg(target_os = "macos")]
            if !self.opts.size_given {
                attrs = attrs.with_inner_size(winit::dpi::LogicalSize::new(
                    self.opts.size[0] as f64,
                    self.opts.size[1] as f64,
                ));
            }
            // Launchers match the window to the desktop entry (StartupWMClass, app id) by this name.
            #[cfg(target_os = "linux")]
            {
                use winit::platform::{wayland::WindowAttributesExtWayland, x11::WindowAttributesExtX11};
                attrs = WindowAttributesExtX11::with_name(attrs, "battlefront-eternal", "battlefront-eternal");
                attrs = WindowAttributesExtWayland::with_name(attrs, "battlefront-eternal", "battlefront-eternal");
            }
            let monitor = display_mode::monitor_choice(&self.settings.interface).to_owned();
            if fullscreen {
                attrs = attrs.with_fullscreen(Some(display_mode::borderless(event_loop.available_monitors(), &monitor)));
            }

            let marker = self.settings.paths.user_data_dir.join(crate::graphics::start_guard::MARKER);
            let crate::graphics::Frame { window, context, wayland, requested } = crate::graphics::open(
                event_loop, attrs, &self.settings.interface.get_string("renderer"), self.opts.desktop_gl,
                &marker,
            )?;
            if context.id() == "opengl" {
                // Nothing experimental is running: also clears a marker left by a choice since changed.
                crate::graphics::start_guard::settled(&marker);
            } else {
                self.start_guard = Some((marker, 0));
            }
            self.wayland = wayland;
            eprintln!("startup: active renderer {}", context.id());
            bfe_interface::options::set_renderer_session(requested, context.id());
            let make_gl = || context.gl();
            if bench::capture_world(&self.opts, &context)? {
                context.present()?;
                event_loop.exit();
                return Ok(());
            }
            let gl = make_gl();
            // gl_PointSize is always live in OpenGL ES; desktop GL needs it switched on.
            if !gl.version().is_embedded { unsafe { gl.enable(glow::PROGRAM_POINT_SIZE); } }
            // Which driver this start got and how the shaders go to it, said before the game
            // compiles anything: a driver that refuses a shader is then known by more than its name.
            let [renderer, vendor, version, glsl] =
                [glow::RENDERER, glow::VENDOR, glow::VERSION, glow::SHADING_LANGUAGE_VERSION].map(|name| unsafe { gl.get_parameter_string(name) });
            self.gpu_driver = bfe_render::shader::driver_line(&vendor, &version, &glsl, gl.version().is_embedded, |name| gl.supported_extensions().contains(name));
            // And what it draws into and takes (a battle asks again for its own context): a
            // battle that looks different on one machine is then explained by its log.
            let limits = bfe_render::driver::Limits::ask(&gl, bfe_render::driver::Without::from_environment());
            self.gpu_driver = format!("{}; {}", self.gpu_driver, limits.line());
            let active = context.adapter_info();
            let (name, device_vendor) = if let Some(info) = &active {
                self.gpu_driver = format!(
                    "wgpu {:?} {} {} | compatibility GL {renderer} {}",
                    info.backend, info.driver, info.driver_info, self.gpu_driver
                );
                (info.name.as_str(), format!("0x{:04x}", info.vendor))
            } else {
                (renderer.as_str(), vendor.clone())
            };
            eprintln!("startup: graphics {name}: {}", self.gpu_driver);
            battle_fault::record_driver(
                &self.settings.paths.prepare_log_file.with_file_name(battle_fault::DRIVER_LOG),
                &bfe_desktop::prepare::run_header(&self.settings.paths.content_root),
                name,
                &self.gpu_driver,
            );
            // A GL fill measurement only predicts work on that device.
            let fill = if active.is_none() && self.settings.interface.fresh {
                gpu_probe::fill_ms_per_mpix(&gl)
            } else {
                None
            };
            self.settings.adopt_gpu_preset(name, &device_vendor, fill)?;
            if !bfe_render::driver::second_context(&vendor, limits.without) {
                eprintln!("particles: readied in the window's own context (not a second one on this driver)");
                crate::particle_worker::withhold();
            }
            crate::resources::Ranges::install_multi_draw(&gl,context.get_proc_address(std::ffi::CStr::from_bytes_with_nul(if gl.version().is_embedded{b"glMultiDrawElementsEXT\0"}else{b"glMultiDrawElements\0"}).unwrap()),bfe_render::driver::multi_draw_draws(&vendor,limits.without));
            let physical = window.inner_size();
            self.window_size = physical;
            self.opts.size = [physical.width as i32, physical.height as i32];
            let mut shell = Box::new(ShellHost::new(
                self.opts.size,
                &self.settings,
                self.opts.server_target.clone(),
                make_gl,
            )?);
            if std::mem::take(&mut self.ask_language) {
                shell.language_picker = Some(language_picker::Picker::new(true));
            }
            shell.use_native_menu(context.clone(), name);
            shell.options_ctrl.context.can_restart_renderer = renderer_restart::available(&self.opts);

            window.set_ime_allowed(true);
            #[cfg(target_os = "macos")]
            mac_menu::install();
            self.slint_ui = Some(slint_ui::SlintHost::new(
                window.clone(),
                context.clone(),
            )?);
            let monitors = display_mode::monitors(&window);
            eprintln!("monitors: {monitors:?}, chosen {monitor}");
            bfe_interface::options::set_monitors(&monitors);
            let modes = display_mode::modes(&window, &monitor);
            eprintln!("startup: graphics and interface ready {:.3} s after start", frame_log::since_start(Instant::now()));
            eprintln!("display modes: {} offered (desktop {:?})", modes.len(), display_mode::desktop(&window, &monitor));
            bfe_interface::options::set_display_modes(&modes, display_mode::desktop(&window, &monitor));
            self.display_mode.monitor = monitor;
            self.window_mode = display_mode::WindowMode::opening(fullscreen);
            self.window = Some(window);
            let initial_ui_scale = self.ui_scale();
            if let Some(ui) = &mut self.slint_ui {
                ui.set_scale_factor(initial_ui_scale);
            }
            self.context = Some(context);
            self.gl = Some(gl);
            self.shell = Some(shell);
            self.last_frame = Instant::now();
            Ok(())
        })();

        if let Err(err) = init_result {
            self.error = Some(err);
            event_loop.exit();
        }
    }

    /// Routes raw hardware mouse motion deltas into `battle.input` while pointer-locked.
    ///
    /// Forwards raw hardware mouse motion deltas `(dx, dy)` to `battle.input.motion(dx, dy)`
    /// when `self.pointer_locked` and `self.focused` are both `true`.
    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            if self.pointer_locked && self.focused {
                if dx != 0. || dy != 0. { self.pad_keyboard_mouse(); }
                if let AppState::Battle(battle) = &mut self.state {
                    if let Some(observer) = &mut battle.scene.spectator {
                        observer.motion(dx, dy);
                    } else {
                        battle.input.motion(dx, dy);
                        let sender = match &battle.authority {
                            BattleAuthority::InstantAction { sender, .. } => &**sender,
                            BattleAuthority::Online { client, .. } => &*client.sender,
                        };
                        sender.limit_pitch(battle.authority.receiver(), &mut battle.input.device);
                    }
                }
            }
        }
    }

    /// Routes window lifecycle, focus, resize, pointer, and keyboard events to the active state.
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        // The preview uses a hidden drawable for the legacy interface.
        if self.window.as_ref().is_some_and(|window| window.id() != window_id) {
            return;
        }
        // A screenshot is independent of the input device. Claim both edges
        // before switching devices, which would release held controller inputs.
        if let (AppState::Battle(battle), WindowEvent::KeyboardInput { event, is_synthetic, .. }) = (&mut self.state, &event) {
            if let PhysicalKey::Code(key) = event.physical_key {
                if let Some(code) = keycode_to_dom_code(key).filter(|code| {
                    self.score_replay.is_none() && battle.screenshot_key(code, &self.settings)
                }) {
                    let down = event.state == ElementState::Pressed;
                    battle.keyboard_key(code, down, event.repeat || *is_synthetic, &mut self.settings);
                    return;
                }
            }
        }
        if self.language_touch(&event, event_loop) { return; }
        if self.touch.enabled && self.touch_event(&event, event_loop) {
            return;
        }
        // Who has the menus' highlight, settled before the screen hears of this event: a pad that
        // hid the cursor keeps it from a mouse motion (the motion only shows the cursor again), and
        // a key press takes it before the screen applies anything the pointer queued.
        if let Some(ui) = &mut self.slint_ui {
            ui.set_pad_hides_cursor(self.pad.hides_cursor());
            if let WindowEvent::KeyboardInput { event: key, is_synthetic: false, .. } = &event {
                if key.state == ElementState::Pressed && self.score_replay.is_none() {
                    ui.set_keyboard_nav(true);
                }
            }
        }
        if matches!(event, WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. } | WindowEvent::KeyboardInput { is_synthetic: false, .. }) {
            self.pad_keyboard_mouse();
        }
        if let WindowEvent::KeyboardInput { event: key, is_synthetic, .. } = &event {
            if matches!(self.state, AppState::Shell)
                && self.shell.as_ref().is_some_and(|s| {
                    shell::ignore_join_repeat(&s.app, key.repeat)
                        || map_shell_key(&key.logical_key)
                            .is_some_and(|name| shell::ignore_direct_repeat(&s.app, &name, key.repeat))
                })
            {
                return;
            }
            // F11 is reserved even in text fields and binding prompts. Consume both
            // edges before Slint, setup or combat input can act on the same key.
            if key.physical_key == PhysicalKey::Code(KeyCode::F11) {
                if key.state == ElementState::Pressed && !key.repeat && !*is_synthetic {
                    self.toggle_fullscreen();
                }
                return;
            }
        }
        if self.choosing_language() {
            if let WindowEvent::KeyboardInput { event: key, is_synthetic, .. } = &event {
                if !*is_synthetic && !key.repeat && key.state == ElementState::Pressed {
                    if let Some(code) = map_shell_key(&key.logical_key) {
                        self.language_key(&code, self.modifiers.shift_key());
                    }
                }
                return;
            }
        }
        if let Some(shell) = self.shell.as_mut().filter(|shell| {
            shell.options_ctrl.stack.top().is_some_and(|screen| screen.key_capture.is_some())
                && control_capture::visible(&self.state, shell.is_interface_options_active())
        }) {
            let captured = match &event {
                WindowEvent::KeyboardInput { event, is_synthetic, .. }
                    if shell.options_ctrl.capturing_swbf2_binding() || shell.options_ctrl.capturing_utility() => {
                    let Some(code) = control_capture::key(event.physical_key, event.state, event.repeat, *is_synthetic) else { return };
                    shell.options_ctrl.on_key_down(code, self.modifiers.shift_key());
                    true
                }
                _ => control_capture::capture_pointer(&mut shell.options_ctrl, &event),
            };
            if captured {
                shell.flush_options_controller(&mut self.settings);
                self.sync_battle_options();
                self.sync_pointer_lock();
                return;
            }
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            if self.context.as_ref().is_some_and(|c| c.mirror_redraw(self.hidden)) {
                return;
            }
            self.redraw(event_loop);
            // After the frame: the client's hit regions are those of the screen just drawn.
            self.hover_where_the_pointer_is();
            return;
        }
        self.sync_slint_setup();
        if matches!(self.state, AppState::Shell)
            && matches!(event, WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) | WindowEvent::MouseInput { .. })
        {
            if let (Some(ui), Some(shell)) = (&mut self.slint_ui, &mut self.shell) {
                if slint_mp::direct_changed(&ui.root, &shell.app) {
                    ui.sync_shell(shell, true);
                }
            }
        }
        let consumed = self.slint_ui.as_mut()
            .is_some_and(|ui| ui.event(&event, self.pointer_locked));
        if let Some(ui) = &self.slint_ui {
            ui.vote_click(&mut self.state);
        }
        let transition = if let (Some(ui), Some(shell)) = (&mut self.slint_ui, &mut self.shell) {
            ui.drain_actions(shell, &mut self.settings, &self.audio_router)
        } else {
            None
        };
        if transition.is_some() {
            self.apply_shell_transition(transition, event_loop);
        }
        self.drain_slint_setup_actions();
        let in_shell = matches!(self.state, AppState::Shell);
        if !matches!(event, WindowEvent::CursorMoved { .. }) {
            self.pause_optional_work_for_mods();
            if let (Some(ui), Some(shell)) = (&mut self.slint_ui, &mut self.shell) {
                ui.sync_shell(shell, in_shell);
            }
        }
        self.sync_slint_setup();
        if self.handle_setup_window_event(&event) {
            self.sync_slint_setup();
            self.sync_pointer_lock();
            return;
        }
        if let (Some(ui), AppState::Battle(battle)) = (&mut self.slint_ui, &mut self.state) {
            ui.drain_battle_actions(battle, &mut self.settings);
        }
        self.sync_battle_options();
        if let (Some(ui), AppState::Battle(battle)) = (&mut self.slint_ui, &mut self.state) {
            ui.sync_battle(battle);
        }
        if consumed {
            self.sync_pointer_lock();
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                // Consult `HostController::close_prompt()` before exiting the event loop.
                self.request_app_close(event_loop);
            }
            WindowEvent::Occluded(hidden) => {
                self.hidden = hidden && self.gate.is_none() && self.platform_smoke.is_none();
            }
            // A mod's archive or folder dropped onto the window in the menus goes to the mod manager.
            WindowEvent::DroppedFile(path) => {
                if matches!(self.state, AppState::Shell) {
                    if let Some(shell) = &mut self.shell {
                        shell.drop_mod(path, &self.settings);
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(focused) => {
                // Keep focus active during headless Xorg `--script ia:<MAP>` runs; otherwise
                // clear held combat inputs and open the pause menu on focus loss.
                let focused = if self.gate.is_some() || self.platform_smoke.is_some() {
                    true
                } else {
                    focused
                };
                self.focused = focused;
                if !focused {
                    self.pad.silence();
                    self.pad_keyboard_mouse();
                    self.release_pad_menu_keys();
                    if let AppState::Battle(battle) = &mut self.state {
                        battle.input.clear();
                        if let Some(observer) = &mut battle.scene.spectator { observer.release(); }
                        if !battle.spawn_ctrl.is_open()
                            && !battle.scoreboard_ctrl.model.is_open()
                            && !battle.pause_menu.is_open
                        {
                            battle.pause_menu.open("focus", battle.height);
                        }
                    }
                }
                self.sync_pointer_lock();
            }
            WindowEvent::Resized(mut phys) => {
                // A compositor that sizes a floating window to its client's
                // last frame can trade two sizes with it forever. Ask for the
                // one kept in place of the one refused.
                if let Some(window) = &self.window {
                    let monitor = window
                        .fullscreen()
                        .and_then(|_| window.current_monitor())
                        .map(|monitor| [monitor.size().width, monitor.size().height]);
                    let now = self.started.elapsed().as_secs_f64();
                    if let Some(keep) = self.resize_guard.observe(now, [phys.width, phys.height], monitor) {
                        phys = winit::dpi::PhysicalSize::new(keep[0], keep[1]);
                        let _ = window.request_inner_size(phys);
                    }
                }
                self.window_size = phys;
                // Resize the EGL/GLX window surface when physical dimensions change.
                if phys.width > 0 && phys.height > 0 {
                    let new_size = [phys.width as i32, phys.height as i32];
                    self.opts.size = new_size;
                    if let Some(context) = &self.context {
                        if let (Some(w), Some(h)) =
                            (NonZeroU32::new(phys.width), NonZeroU32::new(phys.height))
                        {
                            context.resize(w, h);
                        }
                    }
                    let ui_scale = self.ui_scale();
                    if let Some(ui) = &mut self.slint_ui {
                        ui.set_scale_factor(ui_scale);
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                // Winit already expresses inner_size and CursorMoved in physical pixels.
                // Query the current extent after a monitor scale change; never divide
                // the pointer alone by scale_factor (that would apply scaling twice).
                if let Some(window) = &self.window {
                    let size = window.inner_size();
                    self.window_size = size;
                    if size.width > 0 && size.height > 0 {
                        self.opts.size = [size.width as i32, size.height as i32];
                        if let Some(context) = &self.context {
                            if let (Some(w), Some(h)) =
                                (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                            {
                                context.resize(w, h);
                            }
                        }
                    }
                }
                let ui_scale = self.ui_scale();
                if let Some(ui) = &mut self.slint_ui {
                    ui.set_scale_factor(ui_scale);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::Ime(Ime::Preedit(text, _)) => self.ime_preedit = !text.is_empty(),
            // Switched off mid-composition some backends send only this, and a
            // stuck flag would eat plain letters in the next chat.
            WindowEvent::Ime(Ime::Disabled) => self.ime_preedit = false,
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.ime_preedit = false;
                self.insert_text(&text);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_physical = [position.x, position.y];
                let first_position = !self.cursor_seen;
                self.cursor_seen = true;
                if self.choosing_language() {
                    // A parked pointer can appear over a choice on the first frame.
                    if first_position {
                        if let Some(ui) = &mut self.slint_ui { ui.set_keyboard_nav(true); }
                    }
                    return;
                }
                // The highlight goes to the pointer only after real movement (pointer_gate.rs,
                // checked as the screen hears of the move).
                let [x, y] = self.interface_cursor();
                let takes = self.pointer_takes_focus();
                // Forward cursor coordinates to `ShellHost` (including `bfe-interface` hit regions)
                // or to the active `BattleController` overlays; they move a selection only while
                // the pointer has the highlight.
                match &mut self.state {
                    AppState::Shell => {
                        if let Some(shell) = self.shell.as_mut().filter(|_| takes) {
                            shell.handle_cursor_move(x, y);
                        }
                    }
                    AppState::Battle(battle) => {
                        battle.handle_cursor_move(x, y);
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if self.score_replay.is_some() { return; }
                let down = state == ElementState::Pressed;
                let [x, y] = self.interface_cursor();
                if down && matches!(&self.state, AppState::Shell)
                    && std::env::var_os("BFE_MENU_INPUT_TRACE").is_some()
                {
                    eprintln!("[menu pointer] screen={:?} window={:?} framebuffer={:?} physical={:?} mapped={:?} scale={}",
                        self.shell.as_ref().map(|shell| shell.app.current_screen()),
                        self.opts.size, self.shell.as_ref().map(|shell| shell.size),
                        self.cursor_physical, [x,y], self.window.as_ref().map_or(1., |window| window.scale_factor()));
                }
                match &mut self.state {
                    AppState::Shell => {
                        if down {
                            let code = match button {
                                MouseButton::Left => Some(0),
                                MouseButton::Middle => Some(1),
                                MouseButton::Right => Some(2),
                                MouseButton::Back => Some(3),
                                MouseButton::Forward => Some(4),
                                _ => None,
                            };
                            if let (Some(b), Some(shell)) = (code, &mut self.shell) {
                                let transition = shell.handle_mouse_button(
                                    b,
                                    x,
                                    y,
                                    &mut self.settings,
                                    &self.audio_router,
                                );
                                self.apply_shell_transition(transition, event_loop);
                            }
                        }
                    }
                    AppState::Battle(battle) => {
                        let code = match button {
                            MouseButton::Left => Some(0),
                            MouseButton::Middle => Some(1),
                            MouseButton::Right => Some(2),
                            MouseButton::Back => Some(3),
                            MouseButton::Forward => Some(4),
                            _ => None,
                        };
                        if let Some(b) = code {
                            battle.handle_mouse_button(b, down, &mut self.settings);
                        }
                        self.sync_pointer_lock();
                    }
                    AppState::SitOut { session, launch }
                        if down
                            && button == MouseButton::Left
                            && session.client.lobby.voting.sit_out_shortcuts() && session.lacks_mods() =>
                    {
                        let launch = launch.clone();
                        self.leave_sit_out_to_mods(launch);
                    }
                    AppState::SitOut { session, .. }
                        if down
                            && button == MouseButton::Left
                            && session.client.lobby.voting.sit_out_shortcuts() && session.offers_content() =>
                    {
                        let note = session.mismatch_notice();
                        self.leave_sit_out_to_content(note);
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.score_replay.is_some() { return; }
                let [x, y] = self.interface_cursor();
                match &mut self.state {
                    AppState::Battle(battle) => {
                        let dy = control_capture::battle_scroll_y(delta, battle.authority.family(), battle.is_overlay_open());
                        battle.handle_wheel(dy, &mut self.settings);
                    }
                    AppState::Shell => {
                        if let Some(shell) = &mut self.shell {
                            shell.handle_wheel(x, y, control_capture::menu_scroll_y(delta), &mut self.settings);
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                // Before the battle's first key: entering it may not have passed a
                // lock sync yet, and the input method must already rest.
                self.sync_ime_now();
                let down = event.state == ElementState::Pressed;
                if let Some(board)=&mut self.score_replay {
                    if down && !event.repeat {
                        if let PhysicalKey::Code(code)=event.physical_key {
                            if board.key(keycode_to_dom_code(code).unwrap_or("")) {
                                self.score_replay=None;
                                if let Some(ui)=&self.slint_ui {ui.root.set_score_spectator(false);ui.root.set_spectator_board_tick(-1);}
                            }
                        }
                    }
                    return;
                }
                if !is_synthetic {
                    if let PhysicalKey::Code(code) = event.physical_key {
                        if let Some(key) = keycode_to_dom_code(code) {
                            if self.slint_ui.as_mut().is_some_and(|ui| ui.vote_key(&mut self.state, key, down, event.repeat)) {
                                return;
                            }
                        }
                    }
                }
                let key_capture_active = matches!(self.state, AppState::Shell)
                    && self
                        .shell
                        .as_ref()
                        .is_some_and(|s| s.is_key_capture_active());
                // F9 is bindable and must reach the capture modal.
                if down && !event.repeat && event.physical_key == PhysicalKey::Code(KeyCode::F9)
                    && !key_capture_active && !matches!(&self.state, AppState::Battle(_))
                {
                    self.choose_content_folder();
                    return;
                }

                // Editing consumes navigation/deletion before menu or combat bindings.
                // KeyEvent.text handles layout/compose output; IME commits arrive separately.
                if down && self.edit_key(&event) {
                    return;
                }

                let leave_join = down && !event.repeat
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape) && self.join_can_be_left();
                match &mut self.state {
                    AppState::Shell => {
                        if down && !is_synthetic {
                            let shift = self.modifiers.shift_key();
                            let options_active = self
                                .shell
                                .as_ref()
                                .is_some_and(|s| s.is_interface_options_active());
                            if key_capture_active && event.repeat {
                                return;
                            }
                            let key_str = if options_active {
                                match event.physical_key {
                                    PhysicalKey::Code(code) => keycode_to_dom_code(code)
                                        .map(str::to_string)
                                        .or_else(|| map_shell_key(&event.logical_key)),
                                    _ => map_shell_key(&event.logical_key),
                                }
                            } else {
                                map_shell_key(&event.logical_key)
                            };
                            if let (Some(key_str), Some(shell)) = (key_str, &mut self.shell) {
                                let transition = shell.handle_key_with_shift(
                                    &key_str,
                                    shift,
                                    &mut self.settings,
                                    &self.audio_router,
                                );
                                self.apply_shell_transition(transition, event_loop);
                                self.pause_optional_work_for_mods();
                                let in_shell = matches!(self.state, AppState::Shell);
                                if let (Some(ui), Some(shell)) = (&mut self.slint_ui, &mut self.shell) {
                                    ui.sync_shell(shell, in_shell);
                                }
                            }
                        }
                    }
                    AppState::Battle(battle) if battle.options_open => {
                        // An option page is open over the paused battle: its keys belong to the client
                        // (the key-capture prompt included), not to the pause menu or to combat.
                        if down && !is_synthetic {
                            if let (PhysicalKey::Code(code), Some(shell)) =
                                (event.physical_key, &mut self.shell)
                            {
                                if let Some(dom_code) = keycode_to_dom_code(code) {
                                    shell
                                        .options_ctrl
                                        .on_key_down(dom_code, self.modifiers.shift_key());
                                    shell.flush_options_controller(&mut self.settings);
                                }
                            }
                        }
                        self.sync_battle_options();
                        self.sync_pointer_lock();
                    }
                    AppState::Battle(battle) => {
                        battle.set_modifiers(
                            self.modifiers.shift_key() || self.modifiers.control_key(),
                            self.modifiers.control_key()
                                || self.modifiers.alt_key()
                                || self.modifiers.super_key(),
                        );
                        if let PhysicalKey::Code(code) = event.physical_key {
                            if let Some(dom_code) = keycode_to_dom_code(code) {
                                // Focus replays can restore holds, never a shortcut press.
                                battle.keyboard_key(dom_code, down, event.repeat || is_synthetic, &mut self.settings);
                            }
                        }
                        self.sync_battle_options();
                        self.sync_pointer_lock();
                    }
                    // Escape leaves a battle sat out, back to the server list; C or Enter on
                    // a content mismatch jumps straight to YOUR GAME CONTENT.
                    AppState::SitOut { session, launch } => {
                        if launch.spectate && down && !event.repeat && event.physical_key == PhysicalKey::Code(KeyCode::F6) {
                            let mut launch = launch.clone();
                            launch.spectate = false;
                            if let Some(shell) = &mut self.shell { shell.prepare_map_loading(&launch.map, &self.audio_router); }
                            self.state = AppState::BattleLoading {
                                target: BattleLoadTarget::Online { launch }, frames_drawn: 0, work: Box::default(),
                            };
                        } else if down
                            && !event.repeat
                            && session.client.lobby.voting.sit_out_shortcuts() && session.lacks_mods()
                            && matches!(event.physical_key, PhysicalKey::Code(KeyCode::KeyM | KeyCode::Enter))
                        {
                            let launch = launch.clone();
                            self.leave_sit_out_to_mods(launch);
                        } else if down
                            && !event.repeat
                            && session.client.lobby.voting.sit_out_shortcuts() && session.offers_content()
                            && matches!(
                                event.physical_key,
                                PhysicalKey::Code(KeyCode::KeyC | KeyCode::Enter)
                            )
                        {
                            let note = session.mismatch_notice();
                            self.leave_sit_out_to_content(note);
                        } else if down && !event.repeat && event.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                            let note = session.is_content_mismatch().then(|| session.mismatch_notice());
                            self.leave_sit_out(note);
                        }
                    }
                    // Escape leaves an online join's loading screen while the server has not admitted
                    // it (a server loading its next battle can keep a join waiting for up to 90 s).
                    AppState::BattleLoading { .. } if leave_join => {
                        self.leave_join_loading();
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw(event_loop);
                // After the frame: the client's hit regions are those of the screen just drawn.
                self.hover_where_the_pointer_is();
            }
            _ => {}
        }
    }

    /// Asks for the next frame when it can be shown. While something loads,
    /// and in an unpaced run, that is at once, every turn of the loop.
    /// Otherwise the loop sleeps until the frame limit's deadline, and until
    /// the next refresh where the loop counts those itself.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.pad.shutdown();
        // A start that ends in an error keeps its marker: the next one opens on OpenGL.
        if self.error.is_none() {
            if let Some((marker, _)) = self.start_guard.take() {
                crate::graphics::start_guard::settled(&marker);
            }
        }
        if let Some(window) = &self.window {
            self.display_mode.restore(window);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Quit in the menu bar and Command-Q leave the way the window's close button does:
        // with the question first while this computer hosts a server, shown in a window
        // the player can see.
        #[cfg(target_os = "macos")]
        if mac_menu::quit_asked() {
            if let Some(window) = &self.window {
                window.set_minimized(false);
                window.focus_window();
            }
            self.request_app_close(event_loop);
        }
        let Some(window) = &self.window else {
            return;
        };
        // A second start of the game asked for this window.
        if instance::focus_asked() {
            window.set_minimized(false);
            window.focus_window();
        }
        if self.context.as_ref().is_some_and(|c| c.frame_clock().runtime) {
            // The compositor owns this clock. A slow monitor or a hidden
            // Wayland surface may deliver no RedrawRequested at all.
            event_loop.set_control_flow(ControlFlow::Poll);
            if !event_loop.exiting() {
                if !self.hidden {
                    window.request_redraw();
                }
                self.redraw(event_loop);
                self.hover_where_the_pointer_is();
            }
            return;
        }
        if self.unpaced || self.loading() {
            event_loop.set_control_flow(ControlFlow::Poll);
            window.request_redraw();
            return;
        }
        let now = Instant::now();
        let mut due = now;
        if self.paced {
            due = due.max(self.last_chance + Duration::from_secs_f64(self.pacer.wait()));
        }
        if self.display.timed {
            // Half a millisecond early: a timer that fires a hair late must
            // not cost a refresh.
            due = due.max(self.last_present + Duration::from_secs_f64((self.display.interval() - 0.0005).max(0.)));
        }
        if now < due {
            event_loop.set_control_flow(ControlFlow::WaitUntil(due));
            return;
        }
        match self.redraw_asked {
            None => {
                window.request_redraw();
                self.redraw_asked = Some(now);
                event_loop.set_control_flow(ControlFlow::WaitUntil(now + HIDDEN_FRAME));
            }
            // A surface that is not on screen is sent no redraw (a Wayland
            // compositor holds its frame callbacks back). The battle still
            // has packets to read and sound to feed, so it steps without one.
            Some(asked) if now.duration_since(asked) >= HIDDEN_FRAME => self.redraw(event_loop),
            Some(asked) => event_loop.set_control_flow(ControlFlow::WaitUntil(asked + HIDDEN_FRAME)),
        }
    }
}

/// How long a frame is waited for before one is stepped unseen.
const HIDDEN_FRAME: Duration = Duration::from_millis(100);

impl StandaloneWindowApp {
    /// Whether a startup or hosting screen is up. Their frames are slices of
    /// the load's own work, so they are never held back for the display. The
    /// battle loading screen is paced like any screen: its load runs for a
    /// time budget each frame (loading.rs), and a slow PC's other cores keep
    /// the time the extra frames took.
    fn loading(&self) -> bool {
        matches!(self.state, AppState::StartupLoader(_) | AppState::HostStarting { .. })
    }

    /// A chance to present a frame: the window's redraw, or the loop's own
    /// step for a hidden window. In a battle the frameLimit setting may let
    /// the chance pass (frameBody).
    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(error) = self.context.as_ref().map_or(Ok(()), |ctx| ctx.check_device()) {
            self.error = Some(error);
            event_loop.exit();
            return;
        }
        if self.score_replay.is_none() && !matches!(&self.state, AppState::SitOut { launch, session }
            if launch.spectate || session.client.lobby.voting.ballot.is_some()) {
            if let Some(ui) = &self.slint_ui {
                if ui.root.get_score_spectator() {
                    ui.root.set_score_spectator(false);
                    ui.root.set_spectator_board_tick(-1);
                }
            }
        }
        let now = Instant::now();
        // The restart into an update: once the new version's window is up, this one leaves.
        if !self.choosing_language() && self.updates.poll() == updates::Next::Exit {
            self.settings.flush_player_saves();
            if let Some(gate) = &self.gate {
                let _ = gate.write_summary_report();
            }
            event_loop.exit();
            return;
        }
        if self.prepare_renderer_restart() {
            event_loop.exit();
            return;
        }
        if let Some(shell) = &self.shell {
            self.updates.set_compact(shell.layout_size[1] < 520);
        }
        let in_battle = !matches!(self.state, AppState::Shell | AppState::StartupLoader(_));
        if in_battle != self.in_battle {
            self.in_battle = in_battle;
            self.updates.set_in_battle(in_battle);
        }
        self.poll_pad(event_loop, now);
        self.step_touch();
        self.step_optional_later();
        if let Some(progress) = self.sound_session.as_ref().and_then(|s| s.events.try_iter().last()) {
            if matches!(progress.status.as_str(), "done" | "failed" | "cancelled") {
                self.sound_session = None;
                if let Some(window) = &self.window {
                    window.set_title("Battlefront Eternal");
                }
            } else if let (Some(window), Some(step)) = (&self.window, progress.current_step.as_ref()) {
                if let Some(active) = progress.steps.iter().find(|entry| &entry.id == step) {
                    let detail = active.detail.as_deref().unwrap_or(&active.label);
                    window.set_title(&format!("Battlefront Eternal - {detail}"));
                }
            }
        }
        self.redraw_asked = None;
        self.watch_host();
        let free = self.unpaced || self.loading()
            || self.context.as_ref().is_some_and(|c| c.frame_clock().runtime);
        // Where the loop counts the refreshes itself the swap must not wait
        // for one as well: the two together can halve the frame rate.
        self.set_swap_wait(!free && !self.wayland && !self.display.timed);
        if !free {
            // Where the loop counts the refreshes, a redraw that comes
            // before the next one is no chance to present: the interface
            // layer and the window system ask for redraws of their own.
            if self.display.timed
                && now < self.last_present + Duration::from_secs_f64((self.display.interval() - 0.0005).max(0.))
            {
                return;
            }
            let revision = self.settings.interface.revision;
            if revision != self.pace_revision {
                self.pace_revision = revision;
                let limit = self.settings.interface.get_string("frameLimit").parse().unwrap_or(0.);
                if limit != self.pacer.limit {
                    self.pacer.set_limit(limit);
                }
            }
            let paced = matches!(self.state, AppState::Battle(_) | AppState::Shell);
            if paced && !self.paced {
                self.pacer.reset();
            }
            self.paced = paced;
            let wall = now.duration_since(self.last_chance).as_secs_f64();
            self.last_chance = now;
            if paced && self.pacer.advance(wall).is_none() {
                return;
            }
            if let Some(window) = &self.window {
                // The monitor is asked once a second: the answer is a copy
                // of its record, and it only changes when the window moves.
                if self.refresh_read.is_none_or(|read| now.duration_since(read) >= Duration::from_secs(1)) {
                    self.refresh_read = Some(now);
                    self.display.set_refresh(window.current_monitor().and_then(|monitor| monitor.refresh_rate_millihertz()));
                }
                // The compositor's next frame callback is the next chance.
                window.pre_present_notify();
            }
            self.display.presented(now.duration_since(self.last_present).as_secs_f64());
        } else {
            self.paced = false;
            self.last_chance = now;
        }
        self.last_present = now;
        self.step_frame(event_loop);
        if let Some((marker, frames)) = self.start_guard.as_mut() {
            *frames += 1;
            if *frames >= crate::graphics::start_guard::SETTLED_FRAMES {
                crate::graphics::start_guard::settled(marker);
                self.start_guard = None;
            }
        }
    }

    /// While the Host Server screen shows, keeps its connection facts current: the
    /// form's plan before hosting, the running server's own facts while it runs.
    fn watch_host(&mut self) {
        let Some(shell) = self.shell.as_mut() else { return };
        if shell.app.current_screen() != bfe_shell::screens::ScreenId::HostDialog {
            self.host_watch.leave();
            return;
        }
        self.host_watch.poll(&self.host_controller);
        let port = self
            .host_controller
            .try_lock()
            .map(|hc| hc.config().game_port)
            .unwrap_or(bfe_desktop::host::DEFAULT_GAME_PORT);
        let status = self.host_watch.latest();
        let running = status.as_ref().is_some_and(|s| s.active);
        // The check before START: an internet server, the online notice accepted, none running.
        let wanted = !shell.app.host_config.lan_only && !shell.app.mp_needs_notice && !running;
        if wanted {
            self.host_watch.check();
        }
        let result = self.host_watch.check_result();
        let check = wanted.then_some(result.as_ref());
        let facts = host_watch::connection_facts(&shell.app.host_config, status.as_ref(), port, check);
        if shell.app.host_form.connection != facts {
            shell.app.host_form.connection = facts;
        }
    }

    /// Has the surface's swap wait for the display's refresh, or not. On
    /// Wayland it never waits: a swap that waits blocks for as long as the
    /// window is hidden, and the frame callbacks already pace the redraws.
    fn set_swap_wait(&mut self, wait: bool) {
        if wait == self.swap_waits {
            return;
        }
        if let Some(context) = &self.context {
            context.wait_for_display(wait);
            self.swap_waits = wait;
        }
    }

    /// Opens the option page the pause menu's OPTIONS asked for, over the paused battle, and closes it
    /// again once the client's stack is empty (BACK or Escape), returning to the pause menu's hub.
    fn sync_battle_options(&mut self) {
        if let AppState::Battle(battle) = &mut self.state {
            Self::sync_battle_options_of(battle, &mut self.shell, &mut self.slint_ui, &self.settings);
            if let Some(kind) = self.shell.as_mut().and_then(|shell| shell.speaker_request.take()) {
                self.audio_router.speaker_test(Some(&kind));
            } else if !battle.options_open && self.audio_router.testing() {
                self.audio_router.speaker_test(None);
            }
        }
    }

    fn close_departing_battle_options(&mut self) {
        let (AppState::Battle(battle), Some(shell)) = (&mut self.state, &mut self.shell) else { return };
        if battle.options_open && shell.finish_battle_options(Some(battle.authority.family())) {
            battle.options_open = false;
            if let Some(ui) = &mut self.slint_ui {
                ui.sync_battle_options(shell, false);
            }
        }
    }

    fn sync_battle_options_of(
        battle: &mut BattleController,
        shell: &mut Option<Box<ShellHost>>,
        ui: &mut Option<slint_ui::SlintHost>,
        settings: &AppSettingsStore,
    ) {
        let Some(shell) = shell.as_mut() else {
            return;
        };
        if let Some(row) = battle.pause_menu.options_request.take() {
            if let Some(page) = ["game", "video", "audio", "controls", "controller"].get(row) {
                shell.open_battle_options(page, battle.authority.family(), battle.first_person(), settings);
                battle.options_open = true;
                battle.options_viewpoint = battle.first_person();
            }
        }
        if battle.options_open {
            let chosen = shell.options_ctrl.context.viewpoint.filter(|first| *first != battle.options_viewpoint);
            if let Some(first) = chosen {
                battle.set_first_person(first);
                // Aboard a craft the choice is STARFIGHTER COCKPIT VIEW's too, as the perspective key's is.
                if battle.authority.receiver().uses_flight_controls() {
                    shell.options_ctrl.settings.set("flightFirstPerson", first);
                    shell.options_ctrl.refresh_active_screen();
                }
            }
            // Another row (STARFIGHTER COCKPIT VIEW) may have moved the camera: VIEWPOINT then shows the new view.
            battle.options_viewpoint = battle.first_person();
            shell.options_ctrl.show_viewpoint(battle.options_viewpoint);
            if shell.finish_battle_options(None) {
                battle.options_open = false;
            }
        }
        if let Some(ui) = ui.as_mut() {
            ui.sync_battle_options(shell, battle.options_open);
        }
    }

    fn open_replay(&mut self, target: replays::Target) {
        if let Some(shell) = &mut self.shell { shell.prepare_map_loading(&target.map, &self.audio_router); }
        self.state = AppState::BattleLoading { target: BattleLoadTarget::Replay(target), frames_drawn: 0, work: Box::default() };
    }

    /// Applies a [`ShellTransition`] emitted by [`ShellHost`] (`StartInstantAction`,
    /// `StartOnline`, `StartHost`, `HostCloseDecision`, or `Exit`).
    fn apply_shell_transition(
        &mut self,
        transition: Option<ShellTransition>,
        event_loop: &ActiveEventLoop,
    ) {
        let Some(transition) = transition else {
            return;
        };
        // Going into a battle: the menus fade to black (their music with them) before the
        // loading screen comes up out of black.
        let into_battle = matches!(
            transition,
            ShellTransition::StartInstantAction(_) | ShellTransition::StartOnline(_) | ShellTransition::StartHost(..)
        );
        if into_battle && self.fades() && !self.curtain.closed() {
            if self.held_shell.is_none() {
                self.held_shell = Some(transition);
                self.dip_menu_music(0., curtain::CLOSE);
            }
            return;
        }
        match transition {
            ShellTransition::PlayReplay(path) => {
                match replays::ScorePlayback::open(&path) {
                    Ok(Some(board))=>{eprintln!("Watching recorded public scores");self.score_replay=Some(board);return;}
                    Ok(None)=>{}
                    Err(error)=>{if let Some(shell)=&mut self.shell {shell.app.popup=Some(bfe_shell::screens::PopupState::Notice{message:error});}return;}
                }
                match replays::Target::open(path, 0) {
                    Ok(target) => self.open_replay(target),
                    Err(error) => if let Some(shell) = &mut self.shell {
                        shell.app.popup = Some(bfe_shell::screens::PopupState::Notice { message: error });
                    },
                }
            }
            ShellTransition::StartInstantAction(request) => {
                // The loading screen shows the battle the preparation will play
                // (`BattleRequest::battle_at`); a game this build cannot play is refused
                // here, before the loading screen reads anything.
                let planned = request.battle_at(0);
                // A battle that cannot be played or loaded is named in words; the reason goes to the log.
                let refuse = |shell: &mut ShellHost, why: &str| {
                    eprintln!("instant action: {} not played: {why}", planned.map);
                    shell.app.popup = Some(PopupState::Notice { message: shell.app.cannot_play_message(planned.family, planned.map) });
                };
                if let Err(refused) = instant::check(planned) {
                    if let Some(shell) = &mut self.shell {
                        refuse(shell, &refused.to_string());
                    }
                    return;
                }
                // Configure the planet loading screen and transition to `AppState::BattleLoading`.
                if let Some(shell) = &mut self.shell {
                    if let Err(message) = shell.prepare_instant_loading(planned, &self.audio_router) {
                        refuse(shell, &message);
                        return;
                    }
                }
                self.state = AppState::BattleLoading {
                    target: BattleLoadTarget::InstantAction {
                        request,
                        playlist_index: 0,
                    },
                    frames_drawn: 0,
                    work: Box::default(),
                };
            }
            ShellTransition::StartOnline(launch) => {
                // Configure the planet loading screen for the selected online server and transition.
                // Which battle runs is known once the server itself answers (a direct join has no
                // battle, and the list's may be a minute behind a battle change): the neutral
                // backdrop until then (the loading worker names the map).
                if let Some(shell) = &mut self.shell {
                    shell.prepare_map_loading("", &self.audio_router);
                }
                self.state = AppState::BattleLoading {
                    target: BattleLoadTarget::Online { launch },
                    frames_drawn: 0,
                    work: Box::default(),
                };
            }
            ShellTransition::StartHost(options, launch) => {
                // Synchronize `content_root` and `online_consent` on `HostController`, then spawn
                // `"bfe-host-start"` to run `HostController::start(&options)` until `/info` answers.
                let content_dir = self
                    .shell
                    .as_ref()
                    .and_then(|s| s.content_dir.clone())
                    .unwrap_or_else(|| self.settings.paths.content_root.clone());
                let consent = self
                    .shell
                    .as_ref()
                    .map(|s| !s.app.mp_needs_notice)
                    .unwrap_or(self.settings.player.privacy_notice_accepted);
                if let Ok(mut hc) = self.host_controller.lock() {
                    hc.set_content_root(content_dir);
                    hc.set_online_consent(consent);
                }
                let hc_arc = self.host_controller.clone();
                let opts_for_thread = options.clone();
                let (tx, rx) = mpsc::channel();
                let _ = std::thread::Builder::new()
                    .name("bfe-host-start".to_string())
                    .spawn(move || {
                        // A large rotation loads for minutes. Closing the window meanwhile needs the lock.
                        let hc = hc_arc
                            .lock()
                            .map(|hc| hc.clone())
                            .map_err(|e| HostStartError::from(format!("host controller lock poisoned: {e}")));
                        let res = hc.and_then(|hc| hc.start_from_menu(&opts_for_thread));
                        let _ = tx.send(res);
                    });
                self.state = AppState::HostStarting {
                    options,
                    launch,
                    rx,
                    frames_drawn: 0,
                };
            }
            ShellTransition::HostCloseDecision(index) => {
                // Map the 3-button close dialog index (`0` = KeepRunning, `1` = StopAndQuit, `2` = Cancel)
                // via `ClosePrompt::choice_for_index` and apply it on `HostController`.
                let choice = ClosePrompt::new().choice_for_index(index);
                let decision = self
                    .host_controller
                    .lock()
                    .map_err(|e| format!("host controller lock poisoned: {e}"))
                    .and_then(|hc| hc.apply_close_choice(choice).map_err(|e| e.to_string()));
                match decision {
                    Ok(true) => {
                        if let Some(gate) = &self.gate {
                            let _ = gate.write_summary_report();
                        }
                        event_loop.exit();
                    }
                    Ok(false) => {}
                    Err(err) => {
                        if let Some(shell) = &mut self.shell {
                            shell.app.popup = Some(PopupState::Notice {
                                message: format!("HOST STOP ERROR: {err}"),
                            });
                        }
                    }
                }
            }
            ShellTransition::Exit => {
                self.request_app_close(event_loop);
            }
            ShellTransition::Choice(kind, button) => {
                // A restart may follow: what the player changed is on the disk before it.
                self.settings.flush_player_saves();
                let (popup, page) = self.updates.answer(&kind, button);
                if let Some(url) = page {
                    open_page(&url);
                }
                if let (Some(popup), Some(shell)) = (popup, &mut self.shell) {
                    shell.app.popup = Some(popup);
                }
            }
            ShellTransition::ContentTransfer(kind) => self.begin_content_transfer(kind),
            ShellTransition::AddGame(family) => self.add_game(family),
            ShellTransition::ManageContent => self.open_game_content(None),
        }
    }

    /// `EXPORT CONTENT` and `IMPORT CONTENT` on the main menu: ask for the file the way
    /// `runContentTransfer` does (the menu keeps running behind the dialog; cancelling the
    /// dialog changes nothing), then the work and its progress take over the window.
    fn begin_content_transfer(&mut self, kind: bfe_shell::screens::TransferKind) {
        use bfe_shell::screens::TransferKind;
        if self.folder_dialog.is_some() {
            return;
        }
        let content = self.shell.as_ref().and_then(|s| s.content_dir.clone());
        match kind {
            TransferKind::Import => {
                let hosting = self
                    .host_controller
                    .lock()
                    .map(|hc| hc.status().active)
                    .unwrap_or(false);
                if hosting {
                    self.show_transfer_error(
                        kind,
                        content,
                        "Stop your hosted server before importing content.".into(),
                    );
                    return;
                }
                self.dialog_use = DialogUse::Import(content);
                if !self.choose_with_pad(gamepad::Purpose::Import, None, String::new()) {
                    self.folder_dialog = Some(folder_dialog::import_file());
                }
            }
            TransferKind::Export => {
                let Some(content) = content else {
                    return;
                };
                // Both games prepared: the player chooses both in one file or one of them first;
                // BACK TO MENU leaves without a change.
                let tools = games::tools_dir(&self.settings);
                let prepared = games::prepared_games(&content, tools.as_deref());
                if prepared.swbf1 && prepared.swbf2 {
                    self.silence_menu_music();
                    let mut setup = first_run::Setup::missing(false);
                    setup.export_games = Some(content.clone());
                    setup.back = Some(content);
                    self.state =
                        AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
                    return;
                }
                let only = if prepared.swbf2 && !prepared.swbf1 {
                    bfe_family::GameFamily::Swbf2
                } else {
                    bfe_family::GameFamily::Swbf1
                };
                self.dialog_use = DialogUse::Export(content, vec![only]);
                if !self.choose_with_pad(gamepad::Purpose::Export, None, String::new()) {
                    self.folder_dialog = Some(folder_dialog::export_file());
                }
            }
        }
    }

    /// The menu page is gone while a transfer runs, and its music with it; the music volume
    /// comes back when the menu is loaded again (`load_prepared_content` sets the volumes).
    fn silence_menu_music(&mut self) {
        let Some(shell) = &self.shell else {
            return;
        };
        if let Ok(mut guard) = self.audio_router.shell.lock() {
            if let Some(mixer) = guard.as_mut() {
                mixer.set_volumes(
                    shell.app.settings.master_volume,
                    0.0,
                    shell.app.settings.interface_volume,
                );
            }
        }
    }

    /// The transfer notice screen for a failure (`transfer-error`).
    fn show_transfer_error(
        &mut self,
        operation: bfe_shell::screens::TransferKind,
        content: Option<PathBuf>,
        message: String,
    ) {
        let mut setup = first_run::Setup::missing(false);
        setup.message = Some(message);
        setup.transfer = Some(first_run::TransferEnd {
            failed: true,
            operation,
            file: None,
            content,
        });
        self.state = AppState::StartupLoader(StartupContentState::FirstRun(Box::new(setup)));
    }

    /// Advances the active [`AppState`] by one frame, renders into the offscreen FBO,
    /// blits to the window surface, and checks for OpenGL errors.
    /// The window fades between screens, except under a scripted gate or smoke run (their pictures
    /// and frame counts are fixed).
    fn fades(&self) -> bool {
        self.gate.is_none() && self.platform_smoke.is_none()
    }

    /// The fade's black over everything the window draws.
    fn show_curtain(&self) {
        if let Some(ui) = &self.slint_ui {
            ui.root.set_curtain(self.curtain.level() as f32);
        }
    }

    /// The menu music's level under the fade: down with the picture before a battle, back up
    /// once the menus are back.
    fn dip_menu_music(&self, level: f64, seconds: f64) {
        if let Ok(mut guard) = self.audio_router.shell.lock() {
            if let Some(mixer) = guard.as_mut() {
                mixer.fade_bus("shellmusic", level, seconds);
            }
        }
    }

    fn step_frame(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let elapsed_dt = (now - self.last_frame).as_secs_f64();
        let dt = elapsed_dt.clamp(0.001, 0.1);
        self.last_frame = now;
        self.frame_log.frame(now, self.frame_phase);
        match &self.state {
            AppState::StartupLoader(StartupContentState::FirstRun(model)) => {
                self.startup_log.frame(now, model.primary_action() != first_run::NO_ACTION)
            }
            AppState::StartupLoader(StartupContentState::Preparing { .. } | StartupContentState::Transfer(_)) => {
                self.startup_log.frame(now, true)
            }
            AppState::StartupLoader(_) => self.startup_log.frame(now, false),
            _ => {
                self.startup_log.menu(now);
                // Only after the menu has drawn: the bake runs in a process of its own.
                let content = self.shell.as_ref().and_then(|s| s.content_dir.clone());
                self.icon.on_menu_frame(content.as_deref(), &self.settings.paths.user_data);
            }
        }
        if let Some(window) = &self.window {
            self.icon.apply(window);
        }
        self.frame_phase = match &self.state {
            AppState::BattleLoading { .. } => frame_log::Phase::Loading,
            AppState::Battle(battle) if battle.spawn_ctrl.is_open() => frame_log::Phase::Spawn,
            AppState::Battle(_) => frame_log::Phase::Play,
            _ => frame_log::Phase::Other,
        };
        // The window's fade: toward black while a change waits for it, else back up out of black
        // (a loading screen steps its own, by its clock).
        if !self.fades() {
            self.curtain = curtain::Curtain::default();
        } else if !matches!(self.state, AppState::BattleLoading { .. }) {
            let close = match &self.state {
                AppState::Shell => self.held_shell.is_some(),
                AppState::Battle(_) => self.held_battle.is_some(),
                _ => false,
            };
            self.curtain.step(close, elapsed_dt);
        }
        self.show_curtain();
        // A menu row under the resting pointer is highlighted as the menus come up out of black:
        // no tick for it (back from a battle it clicked twice as the menus appeared).
        if let Some(shell) = &mut self.shell {
            shell.app.quiet_selection = self.curtain.level() > 0.;
        }

        // RESOLUTION and MONITOR: count down an untried choice's 15 seconds, then put the chosen mode on the display
        // while full screen and focused (the desktop's otherwise).
        if let Some(shell) = &mut self.shell {
            if shell.options_ctrl.tick_display_trial(elapsed_dt) {
                shell.flush_options_controller(&mut self.settings);
            }
        }
        let fullscreen = self.sync_window_mode(now);
        if let Some(window) = &self.window {
            let settings = self.shell.as_ref()
                .filter(|shell| shell.options_ctrl.display_trial.is_some())
                .map_or(&self.settings.interface, |shell| &shell.options_ctrl.settings);
            let moved = self.display_mode.update(window, fullscreen, self.focused, display_mode::choice(settings), display_mode::monitor_choice(settings));
            if let Some(ctrl) = self.shell.as_mut().map(|shell| &mut shell.options_ctrl) {
                // RESOLUTION lists the new monitor's modes.
                if moved && ctrl.stack.top().is_some_and(|page| page.id == "options-video") {
                    ctrl.refresh_active_screen();
                }
            }
        }

        if let Some(result) = self
            .folder_dialog
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.folder_dialog = None;
            match result {
                Ok(Some(path)) => match std::mem::replace(&mut self.dialog_use, DialogUse::Folder) {
                    DialogUse::Folder => self.selected_content_folder(path),
                    DialogUse::Import(content) => {
                        self.silence_menu_music();
                        self.state = AppState::StartupLoader(StartupContentState::Transfer(
                            Box::new(first_run::TransferWork::start_import(
                                path,
                                &self.settings,
                                content,
                            )),
                        ));
                    }
                    DialogUse::Export(content, games) => {
                        self.silence_menu_music();
                        self.state = AppState::StartupLoader(StartupContentState::Transfer(
                            Box::new(first_run::TransferWork::start_export(
                                content,
                                games,
                                path,
                                &self.settings,
                            )),
                        ));
                    }
                },
                Err(error) => match std::mem::replace(&mut self.dialog_use, DialogUse::Folder) {
                    // A dialog that cannot open ends a transfer like any other error (`beginTransfer`).
                    DialogUse::Import(content) => self.show_transfer_error(
                        bfe_shell::screens::TransferKind::Import,
                        content,
                        error,
                    ),
                    DialogUse::Export(content, _) => self.show_transfer_error(
                        bfe_shell::screens::TransferKind::Export,
                        Some(content),
                        error,
                    ),
                    DialogUse::Folder => {
                        if let AppState::StartupLoader(StartupContentState::FirstRun(model)) =
                            &mut self.state
                        {
                            model.message = Some(error);
                        }
                    }
                },
                Ok(None) => self.dialog_use = DialogUse::Folder,
            }
        }
        self.presence.update(self.settings.desktop.discord_detail(), &self.state, self.shell.as_deref_mut());
        self.drain_slint_setup_actions();
        self.sync_slint_setup();
        if let Some(ui) = &mut self.slint_ui {
            if !matches!(&self.state, AppState::Shell) {
                ui.set_shell_visible(false);
            }
            ui.update(matches!(&self.state, AppState::Battle(_)));
            if ui.wants_quit() {
                self.request_app_close(event_loop);
            }
        }
        self.sync_pointer_lock();
        // FemtoVG shares the context and changes its state between game frames.
        if let Some(shell) = &mut self.shell {
            shell.core.state.reset();
        }
        if let AppState::Battle(battle) = &mut self.state {
            battle.scene.bridge.r.core.state.reset();
        }

        if self.window.is_some() {
            // The size the window's last resize event gave (asking the window each frame
            // is a round trip to the X server on X11).
            let phys = self.window_size;
            if phys.width > 0 && phys.height > 0 {
                let new_size = [phys.width as i32, phys.height as i32];
                if new_size != self.opts.size {
                    self.opts.size = new_size;
                    if let Some(context) = &self.context {
                        if let (Some(w), Some(h)) =
                            (NonZeroU32::new(phys.width), NonZeroU32::new(phys.height))
                        {
                            context.resize(w, h);
                        }
                    }
                    if let Some(ui) = &mut self.slint_ui {
                        ui.resize();
                    }
                }
            }
            let ui_scale = self.ui_scale();
            if let Some(ui) = &mut self.slint_ui {
                ui.set_scale_factor(ui_scale);
            }
        }

        let ui_scale = self.ui_scale();
        let frame_res: Result<(), String> = (|| {
            if let (Some(shell), Some(context)) = (&mut self.shell, &self.context) {
                shell.resize(self.opts.size, ui_scale, || context.gl())?;
            }
            if let (AppState::Battle(battle), Some(context)) = (&mut self.state, &self.context) {
                battle.resize(self.opts.size, ui_scale, || context.gl())?;
            }
            // A scripted run answers the first run's confirm screen itself: its lit action once the
            // copy is checked (PREPARE), as a player pressing Enter does, pictured before and during.
            if let (Some(gate), Some(shell)) = (&mut self.gate, &self.shell) {
                let mut press = None;
                match &self.state {
                    // A start that stopped (a failed preparation, no room on the drive): pictured
                    // once its page is drawn, and the scripted run ends there with what it says.
                    AppState::StartupLoader(StartupContentState::FirstRun(model)) if model.stopped => {
                        if gate.stopped_seen.get_or_insert_with(Instant::now).elapsed().as_secs_f64() >= 1. {
                            gate.save_shell_shot(shell, "00-first-run-stopped.png")?;
                            let view = model.view();
                            return Err(format!("the start stopped on \"{}\": {}", view.title, view.detail));
                        }
                    }
                    AppState::StartupLoader(StartupContentState::FirstRun(model)) if !gate.confirmed => {
                        let primary = model.primary_action();
                        if matches!(model.actions().get(primary), Some((_, first_run::Action::Prepare))) {
                            if gate.confirm_seen.get_or_insert_with(Instant::now).elapsed().as_secs_f64() >= 2. {
                                gate.save_shell_shot(shell, "00-first-run-confirm.png")?;
                                gate.confirmed = true;
                                press = Some(primary);
                            }
                        }
                    }
                    AppState::StartupLoader(StartupContentState::Preparing { started_at, .. })
                        if !gate.preparing_shot && started_at.elapsed().as_secs_f64() >= 20. =>
                    {
                        gate.save_shell_shot(shell, "00-first-run-preparing.png")?;
                        gate.preparing_shot = true;
                    }
                    _ => {}
                }
                // `BFE_GATE_PLAY_NOW=1`: PLAY NOW as soon as the core is done, as a player would.
                let play_now = std::env::var("BFE_GATE_PLAY_NOW").is_ok_and(|v| v == "1")
                    && matches!(&self.state, AppState::StartupLoader(StartupContentState::Preparing { latest, queue, .. })
                        if first_run::core_ready(latest) && !queue.starting(latest));
                if play_now {
                    gate.save_shell_shot(shell, "00-first-run-play-now.png")?;
                    eprintln!("[gate] PLAY NOW at core done");
                }
                if let Some(index) = press {
                    self.first_run_action(index);
                }
                if play_now {
                    self.cancel_preparing();
                }
            }
            // A preparation stopped before it finished continues by itself once its copies are
            // checked: the player asked for it already.
            if let AppState::StartupLoader(StartupContentState::FirstRun(model)) = &self.state {
                if model.resume_now() {
                    if let Some(index) = model.actions().iter().position(|(_, a)| matches!(a, first_run::Action::Prepare)) {
                        self.first_run_action(index);
                    }
                }
            }
            if let Some(ui) = &mut self.slint_ui {
                ui.sync_vote(&mut self.state, self.shell.as_deref());
            }
            // The sit-out panel is the sit-out screen's only: gone once that screen is.
            if !matches!(self.state, AppState::SitOut { .. }) {
                if let Some(shell) = &mut self.shell {
                    shell.sit_out = None;
                }
            }
            match &mut self.state {
                AppState::StartupLoader(loader_state) => {
                    // Poll background `PrepareSession` progress and render the loader screen.
                    let stepped = Instant::now();
                    // A published update takes the start first: its screen shows the download
                    // and the game restarts into it; meanwhile the loader starts no step.
                    // Discovery keeps running. Leave its result on the channel until the
                    // language is accepted, even if it found a game before the first frame.
                    let choosing = self.shell.as_ref().is_some_and(|s| s.language_picker.is_some());
                    let update_view = if choosing { None } else { self.updates.startup_view() };
                    if !choosing && update_view.is_none() {
                        // PLAY NOW can return to an earlier game without completing this one.
                        let preparing = match loader_state {
                            StartupContentState::Preparing { queue, .. } if !queue.play_now => Some(queue.running),
                            _ => None,
                        };
                        if let (Some(family), Some(folder)) = (preparing, loader_state.poll(&mut self.settings)) {
                            self.later_session.prepared(&folder, family);
                        }
                    } else {
                        startup::window_up();
                    }
                    let blit_info = if let Some(shell) = &mut self.shell {
                        shell.draw_startup_loader(dt, loader_state);
                        if let Some(ui) = &mut self.slint_ui {
                            match &update_view {
                                Some(view) => ui.show_setup_view(shell, view, 0, None),
                                None => ui.sync_setup(shell, loader_state),
                            }
                            ui.sync_shell(shell, false);
                        }
                        Some((shell.canvas.framebuffer, shell.size))
                    } else {
                        None
                    };
                    let step_ms = stepped.elapsed().as_secs_f32() * 1000.;
                    let ready_dir = match loader_state {
                        StartupContentState::Ready(dir) if !choosing && update_view.is_none() => Some(dir.clone()),
                        _ => None,
                    };
                    // The mods are read off this thread, and the menus wait for them only briefly.
                    let ready_dir = ready_dir.filter(|dir| {
                        self.shell.as_mut().is_none_or(|shell| shell.mods_ready(dir, &self.settings))
                    });
                    let presented = Instant::now();
                    if let Some((fb, sz)) = blit_info {
                        self.blit_framebuffer_to_window(fb, sz)?;
                    }
                    let present_ms = presented.elapsed().as_secs_f32() * 1000.;
                    bench::drawn_menu("setup", "setup", "", step_ms, present_ms);
                    // Once content is ready, load `common.json` / `shell.json` into `ShellHost`
                    // and transition into `AppState::Shell`.
                    if let Some(content_dir) = ready_dir {
                        if let Ok(mut hc) = self.host_controller.lock() {
                            hc.set_content_root(content_dir.clone());
                            hc.set_online_consent(self.settings.player.privacy_notice_accepted);
                        }
                        if let Some(shell) = &mut self.shell {
                            shell.load_prepared_content(
                                &content_dir,
                                &self.settings,
                                &self.audio_router,
                            )?;
                            // Back from ADD A GAME (prepared or not): the main menu, one step back.
                            if std::mem::take(&mut self.menu_after_add) {
                                shell.app.unlock_gate();
                            }
                            shell.draw_startup_loader(
                                0.016,
                                &StartupContentState::Ready(content_dir.clone()),
                            );
                            if let Some(ui) = &mut self.slint_ui {
                                ui.sync_shell(shell, false);
                                let _ = ui.render(shell.canvas.framebuffer, shell.size);
                            }
                            if let Some(smoke) = &mut self.platform_smoke {
                                smoke.capture("startup", shell.size, &shell.pixels()?)?;
                                smoke.startup = true;
                            }
                            if let Some(gate) = &mut self.gate {
                                if gate.phase == GatePhase::StartupLoader {
                                    gate.save_shell_shot(shell, "01-startup-loader.png")?;
                                    gate.transition_to(GatePhase::GateScreen);
                                }
                            }
                        }
                        self.state = AppState::Shell;
                        self.sound_content = Some(content_dir);
                    }
                }
                AppState::Shell => {
                    // Render the active shell or `bfe-interface` options screen and step `--script ia:<MAP>`.
                    let mut transition = if let Some(shell) = &mut self.shell {
                        let stepped = Instant::now();
                        let mut t = if let Some(ui) = &mut self.slint_ui {
                            ui.drain_actions(shell, &mut self.settings, &self.audio_router)
                        } else {
                            None
                        };
                        if t.is_none() && self.held_shell.is_none() {
                            shell.poll_mod_maps(&self.settings);
                        }
                        shell.prepare_frame(dt, &self.settings);
                        // The updater in the menus: its line, its questions, Options > UPDATES,
                        // and what the version before this one asked for (app/updates.rs).
                        {
                            let line = self.updates.menu_line();
                            // The optional work running in the background has the line while the
                            // updater has nothing to say.
                            let later = self.later.as_ref().map(optional_later::Later::note);
                            let line = match later {
                                Some(note) if line.is_empty() || line == "UP TO DATE" => note,
                                _ => line.to_string(),
                            };
                            if shell.update_line != line {
                                shell.update_line = line;
                            }
                            self.updates.refresh_popup(&mut shell.app.popup);
                            let free = shell.app.popup.is_none()
                                && !shell.app.profile.editing
                                && !shell.is_interface_options_active()
                                && matches!(
                                    shell.app.current_screen(),
                                    ScreenId::Main | ScreenId::Multiplayer | ScreenId::MultiplayerList(_)
                                );
                            if let Some(popup) = self.updates.dialog_due(free) {
                                shell.app.popup = Some(popup);
                            } else if free {
                                if let Some(message) = self.later_session.notices.pop_front() {
                                    shell.app.popup = Some(PopupState::Notice { message });
                                }
                            }
                            shell.show_mod_refresh_notice();
                            if let Some(request) = shell.update_request.take() {
                                match request.as_str() {
                                    "update-check" => self.updates.service.check_now(),
                                    "update-restart" => {
                                        self.settings.flush_player_saves();
                                        if let Some(popup) = self.updates.restart_now() {
                                            shell.app.popup = Some(popup);
                                        }
                                    }
                                    "update-automatic" => {
                                        let on = !self.settings.desktop.auto_check_updates;
                                        self.settings.desktop.auto_check_updates = on;
                                        let _ = self.settings.save_desktop();
                                        self.updates.service.set_automatic(on);
                                    }
                                    _ => {}
                                }
                                let rows = self.updates.options_rows(self.settings.desktop.auto_check_updates);
                                let notes = self.updates.options_notes();
                                shell.show_updates(&rows, notes, true);
                                let _ = self.updates.page_changed();
                            } else if shell.updates_page_open() && self.updates.page_changed() {
                                let rows = self.updates.options_rows(self.settings.desktop.auto_check_updates);
                                let notes = self.updates.options_notes();
                                shell.show_updates(&rows, notes, false);
                            }
                            self.updates.resume(shell);
                        }
                        let mut score_tape = false;
                        if shell.mods.is_some() {
                            Self::pause_optional_work(&mut self.additions, &mut self.later);
                        }
                        if let Some(ui) = &mut self.slint_ui {
                            ui.sync_shell_frame(shell, true);
                            if let Some(board)=&mut self.score_replay {
                                match board.advance(dt) {
                                    Ok(()) => {
                                        ui.sync_spectator_scores(board.board.as_ref(), false);
                                        let hint = board.label();
                                        if ui.root.get_spectator_hint().as_str() != hint {
                                            ui.root.set_spectator_hint(hint.into());
                                        }
                                    }
                                    Err(error)=>{self.score_replay=None;ui.root.set_score_spectator(false);shell.app.popup=Some(bfe_shell::screens::PopupState::Notice{message:error});}
                                }
                                score_tape = true;
                            }
                        }
                        if let Some(shell_t) = shell.draw_and_flush(&mut self.settings, &self.audio_router) {
                            t = t.or(Some(shell_t));
                        }
                        // A score tape shows over the menu and starts no screen change while it plays.
                        if score_tape {
                            t = None;
                        }
                        let step_ms = stepped.elapsed().as_secs_f32() * 1000.;
                        shell.frame_parts[0] = step_ms;
                        let screen_key = shell.motion.key().unwrap_or("");
                        let leaving_key = shell.motion.leaving_instance().or_else(|| shell.motion.leaving_panel()).unwrap_or("");
                        let fb = shell.canvas.framebuffer;
                        let sz = shell.size;
                        let presented = Instant::now();
                        let two_pass = self
                            .slint_ui
                            .as_ref()
                            .map(|ui| ui.modal_open())
                            .unwrap_or(false);
                        if two_pass {
                            if let Some(ui) = &self.slint_ui {
                                ui.render_pass(fb, sz, 1)?;
                            }
                            shell.apply_modal_blur();
                            let (Some(ui), Some(context)) =
                                (&self.slint_ui, &self.context)
                            else {
                                return Err("window presentation resources missing".into());
                            };
                            ui.render_pass(fb, sz, 2)?;
                            context.present()?;
                        } else {
                            self.blit_framebuffer_to_window(fb, sz)?;
                        }
                        let present_ms = presented.elapsed().as_secs_f32() * 1000.;
                        if let Some(shell) = &mut self.shell {
                            shell.frame_parts[1] = present_ms;
                        }
                        bench::drawn_menu("menu", screen_key, leaving_key, step_ms, present_ms);
                        t
                    } else {
                        None
                    };
                    // The menu keeps the prepared sound of each game of the library up to date
                    // behind itself, one game after the other (the Enhanced sound's verification
                    // is here, never in front of the menu).
                    if let Some(content_dir) = self.sound_content.take() {
                        self.sound_left = startup::menu_sound_families(&content_dir, &self.settings)
                            .into_iter()
                            .map(|family| (content_dir.clone(), family))
                            .collect();
                    }
                    if self.sound_session.is_none() && !self.sound_left.is_empty() {
                        let (content_dir, family) = self.sound_left.remove(0);
                        self.sound_session = startup::menu_sound_session(&content_dir, family, &self.settings);
                    }
                    let automatic = self.gate.is_some() || self.opts.replay.is_some() || self.bench.is_some();
                    if automatic && self.shell.as_deref().map_or(Ok(true), ShellHost::automatic_start_ready)? {
                        if transition.is_none() {
                            if let (Some(gate), Some(shell)) = (&mut self.gate, &mut self.shell) {
                                transition = gate.step_shell(shell, &mut self.settings)?;
                            }
                        }
                        if let Some(path) = self.opts.replay.take() { transition = Some(ShellTransition::PlayReplay(path)); }
                        if let Some(bench) = &mut self.bench {
                            transition = bench.launch(self.shell.as_ref().map(|shell| &shell.core.gl)).or(transition);
                        }
                    }
                    // A change held for the fade is made once the window is black; nothing else starts meanwhile.
                    let released = self.held_shell.is_some() && self.curtain.closed();
                    if self.held_shell.is_some() {
                        transition = if released { self.held_shell.take() } else { None };
                    }
                    if std::mem::take(&mut self.music_rise) {
                        self.dip_menu_music(1., curtain::OPEN);
                    }
                    self.apply_shell_transition(transition, event_loop);
                    // A held battle that could not start leaves the menus: their music comes back up.
                    if released && matches!(self.state, AppState::Shell) {
                        self.music_rise = true;
                    }
                    if let (Some(smoke), Some(shell), Some(context)) =
                        (&mut self.platform_smoke, &mut self.shell, &self.context)
                    {
                        if !smoke.startup {
                            return Err("platform smoke missed startup rendering".into());
                        }
                        if let Some(scene) = smoke.advance(shell, context)? {
                            let ui = self.slint_ui.as_mut().ok_or("Slint host missing")?;
                            let input = ui.prove_input()?;
                            ui.render(scene.canvas.framebuffer, scene.size)?;
                            smoke.record_ui(scene.size, &ui.pixels(&scene)?, input)?;
                            self.blit_framebuffer_to_window(scene.canvas.framebuffer, scene.size)?;
                        }
                    }
                }
                AppState::HostStarting {
                    options,
                    launch,
                    rx,
                    frames_drawn,
                } => {
                    // Render progress while `HostController::start` waits for `/admin` and `/info`.
                    *frames_drawn += 1;
                    let server_name = options.name.clone();
                    let launch_clone = launch.clone();
                    let poll_res = rx.try_recv();
                    if let Some(shell) = &mut self.shell {
                        shell.draw_host_starting(dt, &server_name);
                        if let Some(ui) = &mut self.slint_ui {
                            ui.sync_shell(shell, false);
                        }
                        let fb = shell.canvas.framebuffer;
                        let sz = shell.size;
                        self.blit_framebuffer_to_window(fb, sz)?;
                    }
                    match poll_res {
                        Ok(Ok(join_info)) => {
                            // `/info` answered! Join the local player through the normal online path.
                            let mut join_launch = launch_clone;
                            join_launch.address = Some(join_info.address.clone());
                            join_launch.port = Some(join_info.port);
                            join_launch.server_id =
                                format!("{}:{}", join_info.address, join_info.port);
                            if let Some(shell) = &mut self.shell {
                                let map_id = if join_launch.map.is_empty() {
                                    "nab2"
                                } else {
                                    join_launch.map.as_str()
                                };
                                shell.prepare_map_loading(map_id, &self.audio_router);
                            }
                            self.state = AppState::BattleLoading {
                                target: BattleLoadTarget::Online {
                                    launch: join_launch,
                                },
                                frames_drawn: 0,
                                work: Box::default(),
                            };
                        }
                        Ok(Err(err)) => {
                            // Surface any startup/readiness error on `ScreenId::HostDialog`.
                            if let Some(shell) = &mut self.shell {
                                if shell.app.current_screen() != ScreenId::HostDialog {
                                    shell.app.push_screen(ScreenId::HostDialog);
                                }
                                if let Some(mission) = err.mission {
                                    shell.app.select_host_mission(&mission);
                                }
                                shell.app.popup = Some(PopupState::Notice {
                                    message: format!("The server could not start: {}", err.message),
                                });
                            }
                            self.state = AppState::Shell;
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                        Err(mpsc::TryRecvError::Disconnected) => {
                            if let Some(shell) = &mut self.shell {
                                shell.app.push_screen(ScreenId::HostDialog);
                                shell.app.popup = Some(PopupState::Notice {
                                    message: "The server could not start: it stopped while it was starting. Try again; if it happens again, please report it."
                                        .to_string(),
                                });
                            }
                            self.state = AppState::Shell;
                        }
                    }
                }
                AppState::BattleLoading {
                    target,
                    frames_drawn,
                    work,
                } => {
                    *frames_drawn += 1;
                    let current_frames = *frames_drawn;
                    let error_screen = if matches!(target, BattleLoadTarget::Online { .. }) {
                        ScreenId::Multiplayer
                    } else {
                        ScreenId::InstantAction
                    };
                    let joined = match &*target {
                        BattleLoadTarget::Online { launch } => Some(launch.clone()),
                        BattleLoadTarget::InstantAction { .. } | BattleLoadTarget::Replay(_) => None,
                    };
                    // The Instant Action battle being loaded: (game, map), for a refusal in words.
                    let planned = match &*target {
                        BattleLoadTarget::Replay(target) => Some((target.family, target.map.clone())),
                        BattleLoadTarget::InstantAction { request, playlist_index } => {
                            let battle = request.battle_at(*playlist_index);
                            Some((battle.family, battle.map.to_string()))
                        }
                        BattleLoadTarget::Online { .. } => None,
                    };
                    let root = self
                        .shell
                        .as_ref()
                        .and_then(|s| s.content_dir.clone())
                        .unwrap_or_else(|| self.settings.paths.content_root.clone());
                    let context = self.context.clone().ok_or("missing graphics context")?;
                    let pace = loading::Pace {
                        interval: self.display.interval(),
                        due: self.shell.as_ref().is_some_and(|shell| shell.battle_loading_complete()),
                        drawn: self.loading_drawn,
                        left: self.shell.as_ref().map_or(f64::INFINITY, |shell| shell.battle_loading_left()),
                    };
                    let result = self.shell.as_mut().map_or(Ok(None), |shell| shell.poll_loading(&self.audio_router)).and_then(|played| {
                        if matches!(target, BattleLoadTarget::InstantAction { .. }) && self.shell.as_deref().is_some_and(ShellHost::resolving_map) {
                            return Ok(());
                        }
                        work.advance(
                            &root,
                            played,
                            target,
                            self.opts.size,
                            &self.settings,
                            Arc::clone(&self.audio_router),
                            &self.opts.server_target,
                            self.opts.record || replays::enabled(&self.settings),
                            pace,
                            move || context.gl(),
                        )
                    }).map_err(|error| {
                        let next = target.after_missing_mission(&error);
                        (error, target.log_label(), next)
                    });
                    let mut handover = None;
                    let drawing = Instant::now();
                    let frame = if let Some(shell) = self.shell.as_mut().filter(|_| result.is_ok()) {
                        if let Some(map) = work.map.take() {
                            shell.show_online_map(map, &self.audio_router);
                        }
                        // The loading screen comes up out of black, and goes back to black over its last
                        // half second once the battle is ready (the battle comes up out of black).
                        let fades = self.gate.is_none() && self.platform_smoke.is_none();
                        let ready = work.ready();
                        let left = shell.battle_loading_left();
                        // A join stays black until the server names its battle (a 2005 battle showed the
                        // 2004 backdrop for a moment), for a few seconds at most.
                        let unknown = shell.loading_map_unknown() && shell.loading_time < curtain::UNNAMED;
                        if fades {
                            self.curtain.step(unknown || (ready && left < curtain::CLOSE), elapsed_dt);
                            if left >= 0. {
                                self.curtain.at_least(curtain::Curtain::loading_end(left, ready));
                            }
                        }
                        shell.draw_battle_loading(dt);
                        if let Some(ui) = &mut self.slint_ui {
                            ui.sync_shell(shell, false);
                            ui.root.set_curtain(self.curtain.level() as f32);
                        }
                        handover = work.handover(
                            shell.battle_loading_complete() && (!fades || self.curtain.closed()),
                            &self.audio_router,
                        );
                        if matches!(handover, Some(loading::Handover::Battle(_))) {
                            eprintln!(
                                "battle loading: frames={} peakFrameMs={:.3} elapsed={:.3}s",
                                shell.loading_frames, shell.loading_peak_ms, shell.loading_time
                            );
                        }
                        Some((shell.canvas.framebuffer, shell.size))
                    } else {
                        None
                    };
                    // A swap that waits for the refresh is not drawing; elsewhere
                    // the swap is where a software renderer draws.
                    let drawn = drawing.elapsed();
                    if let Some((fb, size)) = frame {
                        self.blit_framebuffer_to_window(fb, size)?;
                    }
                    self.loading_drawn = if self.swap_waits { drawn } else { drawing.elapsed() }.as_secs_f64();
                    if current_frames == 6 {
                        if let (Some(gate), Some(shell)) = (&mut self.gate, &mut self.shell) {
                            if !gate
                                .screenshots_written
                                .iter()
                                .any(|s| s == "08-ia-loading.png")
                            {
                                gate.save_shell_shot(shell, "08-ia-loading.png")?;
                            }
                        }
                    }
                    if let Err((error, what, next)) = result {
                        // A battle whose sound files are damaged says so in plain words, by whether the start-up
                        // sound step is still repairing them or what would let it; the error itself goes to the log.
                        let plain = sound_repair::for_failure(
                            &error,
                            self.sound_session.is_some(),
                            &root,
                            self.settings.desktop.game_dir.as_deref(),
                        );
                        if self.gate.is_some() {
                            return Err(match plain {
                                Some(plain) => format!("battle admission failed: {plain} ({error})"),
                                None => format!("battle admission failed: {error}"),
                            });
                        }
                        eprintln!("battle admission failed: {error}");
                        if next.is_none() {
                            self.restore_shell_audio(&root);
                        }
                        if let Some(shell) = &mut self.shell {
                            if next.is_none() {
                                shell.app.return_to_battle_menu(error_screen);
                            }
                            // A server that refused the password: its prompt again, saying why.
                            let asked = joined.as_ref().is_some_and(|launch| shell.app.password_refused(launch, &error));
                            if !asked {
                                // The error itself (a driver's compiler line, a file name) is kept in a
                                // log beside the preparation's: this program has no console on Windows.
                                // A mission whose own script stopped it: the script's reason goes with it.
                                let reason = bfe_sim::battle::script::take_setup_fault().filter(|_| planned.is_some());
                                let logged = reason.map_or_else(|| error.clone(), |reason| format!("{error}\nreason: {reason}"));
                                battle_fault::record(
                                    &self.settings.paths.prepare_log_file.with_file_name(battle_fault::LOG),
                                    &bfe_desktop::prepare::run_header(&root),
                                    &what,
                                    shell.gpu_renderer(),
                                    &self.gpu_driver,
                                    &logged,
                                );
                                if let Some(request) = next {
                                    eprintln!("skipping {what}: {error}");
                                    self.load_playlist_round(request);
                                    return Ok(());
                                }
                                // Damaged sound files say so in plain words. A battle that stopped while
                                // loading is named with what happened, never as one this version does not
                                // play (it does) and never in the loader's or the driver's own text.
                                let fault = battle_fault::fault(&error);
                                let message = match (plain, &planned) {
                                    (Some(plain), _) => plain.to_owned(),
                                    (None, Some((family, map))) => {
                                        eprintln!("instant action: {map} not played: {error}");
                                        battle_fault::battle_message(fault, &shell.app.battle_title(*family, map))
                                    }
                                    (None, None) => battle_fault::join_message(fault, &error),
                                };
                                // A server that runs a newer version: the refusal offers the
                                // update and the join in one step instead of a dead end.
                                shell.app.popup = Some(
                                    self.updates
                                        .join_refused(&error, joined.as_ref())
                                        .unwrap_or(PopupState::Notice { message }),
                                );
                            }
                        }
                        self.state = AppState::Shell;
                    } else if let Some(loading::Handover::SitOut(session, launch)) = handover {
                        eprintln!("online join: sitting this battle out; waiting for the next one");
                        self.state = AppState::SitOut { session, launch };
                    } else if let Some(loading::Handover::Battle(battle)) = handover {
                        eprintln!(
                            "battle loading: timeline and admission complete; entering battle"
                        );
                        // A restart or map change can skip the shell entirely.
                        if let Some(ui) = &mut self.slint_ui {
                            ui.start_battle();
                        }
                        self.state = AppState::Battle(battle);
                        // What loading decoded and built on the CPU side and then dropped.
                        release_freed_memory();
                        // The pointer may not move during admission; initialize the new
                        // overlay's hover and cursor icon from its actual window position.
                        let [x, y] = self.interface_cursor();
                        if let AppState::Battle(battle) = &mut self.state {
                            battle.handle_cursor_move(x, y);
                        }
                    }
                }
                AppState::SitOut { session, launch } => {
                    // The map-free connection, then the next battle once the server runs it:
                    // the loading screen stays up and says why this battle is sat out.
                    let launch = launch.clone();
                    let step = session.step();
                    let message = session.message();
                    let panel = session.panel();
                    let frame = if let Some(shell) = &mut self.shell {
                        shell.loading_text = message;
                        // The panel over whichever loading screen is up: the 2005 screen and the
                        // fallback card draw no slanted line.
                        shell.sit_out = panel;
                        shell.draw_battle_loading(dt);
                        if let Some(ui) = &mut self.slint_ui {
                            ui.sync_shell(shell, false);
                            if launch.spectate || session.client.lobby.voting.ballot.is_some() {
                                ui.sync_spectator_scores(session.client.lobby.board.as_ref(), launch.spectate);
                            }
                        }
                        Some((shell.canvas.framebuffer, shell.size))
                    } else {
                        None
                    };
                    if let Some((fb, size)) = frame {
                        self.blit_framebuffer_to_window(fb, size)?;
                    }
                    match step {
                        Ok(None) => {}
                        Ok(Some(next)) => {
                            let mut launch = launch;
                            match next {
                                crate::online::sitout::Next::Announced(query) => {
                                    let query = bfe_content::mission::Query::parse(&query);
                                    launch.map = query.get("map").into();
                                    launch.side = query.get("side").into();
                                }
                                // The server changed battle: the loading screen follows it once it answers.
                                crate::online::sitout::Next::Current => launch.map.clear(),
                            }
                            eprintln!("online match ready: map={} side={}", launch.map, launch.side);
                            if let Some(shell) = &mut self.shell {
                                shell.prepare_map_loading(&launch.map, &self.audio_router);
                            }
                            self.state = AppState::BattleLoading {
                                target: BattleLoadTarget::Online { launch },
                                frames_drawn: 0,
                                work: Box::default(),
                            };
                        }
                        Err(error) => {
                            if self.gate.is_some() {
                                return Err(format!("Online battle failed during gate: {error}"));
                            }
                            self.leave_sit_out(Some(error));
                        }
                    }
                }
                AppState::Battle(battle) => {
                    // Step `--script ia:<MAP>` combat inputs, render the 3D battle + HUD overlays,
                    // and handle post-battle playlist progression or pause menu exits.
                    if let Some(gate) = &mut self.gate {
                        gate.step_battle(battle, &mut self.settings)?;
                    }
                    if let Some(bench) = &mut self.bench {
                        bench.step_battle(battle, self.pointer_locked);
                    }
                    // Plain play with nothing of the interface over it draws straight into the
                    // window (Scene::set_direct). The battle decides just before it draws, once
                    // it knows whether this frame opened a spawn screen or scoreboard; a frame
                    // that returns before drawing keeps the canvas.
                    battle.direct_allowed = self.platform_smoke.is_none()
                        && self.gate.as_ref().is_none_or(|gate| gate.allows_direct())
                        && self.slint_ui.as_ref().is_some_and(|ui| !ui.battle_overlay_visible())
                        // The fade is drawn over the battle by the interface layer.
                        && self.curtain.level() == 0.;
                    // The battle's sound goes down and comes up with the fade.
                    if let Some(replicas) = &mut battle.scene.online {
                        replicas.sound.set_fade(1. - self.curtain.level());
                    }
                    battle.scene.set_direct(false);
                    let stepped = Instant::now();
                    let hitch_step = bfe_render::hitch::span("battle step and draw");
                    let context = self.context.as_deref().ok_or("missing graphics context")?;
                    let clock = context.frame_clock();
                    let transition = match battle.step_and_draw(
                        context,
                        elapsed_dt,
                        self.focused,
                        clock.hidden(self.hidden),
                        &mut self.settings,
                        &self.audio_router,
                    ) {
                        Ok(transition) => transition,
                        // A scripted run fails on it; a player goes back to the menu
                        // with the reason on screen, never to a window that is stuck.
                        Err(error) if self.gate.is_some() => return Err(error),
                        Err(error) => {
                            let online = matches!(battle.authority, BattleAuthority::Online { .. });
                            eprintln!("battle error: {error}");
                            let message = self.battle_stopped(&error);
                            self.leave_failed_battle(online, message);
                            return Ok(());
                        }
                    };
                    drop(hitch_step);
                    self.pad.drain_battle_rumble(battle, self.focused);
                    let hitch_ui = bfe_render::hitch::span("interface sync");
                    if let Some(ui) = &mut self.slint_ui {
                        ui.drain_battle_actions(battle, &mut self.settings);
                    }
                    Self::sync_battle_options_of(
                        battle,
                        &mut self.shell,
                        &mut self.slint_ui,
                        &self.settings,
                    );
                    self.host_manage.step(battle, self.shell.as_deref().map(|shell| &shell.app.data), &self.host_controller);
                    // SEND on the bug report sheet: what this program knows goes with the
                    // battle's moment to a thread that sends it; the frame only starts it.
                    if battle.take_bug_send() {
                        let hosting_log = self.host_controller.try_lock().ok().map(|host| host.log_path());
                        let window_line = format!(
                            "window {} x {}, {}, via {}",
                            self.window_size.width,
                            self.window_size.height,
                            if self.window_mode.fullscreen { "full screen" } else { "windowed" },
                            display_server_name(self.window.as_deref()),
                        );
                        let mut env = Self::bug_env(
                            &self.settings,
                            self.shell.as_deref(),
                            &self.gpu_driver,
                            &window_line,
                            hosting_log,
                            battle.pause_menu.bug_credit(),
                        );
                        env.facts.push(("controller".into(), self.pad.report_device()));
                        battle.bug.send(env);
                    }
                    battle.step_bug_report();
                    if let Some(ui) = &mut self.slint_ui {
                        ui.sync_battle(battle);
                    }
                    drop(hitch_ui);
                    let step_ms = stepped.elapsed().as_secs_f32() * 1000.;
                    let fb = battle.scene.canvas.framebuffer;
                    let sz = battle.size;
                    let two_pass = self
                        .slint_ui
                        .as_ref()
                        .is_some_and(|ui| ui.battle_modal_open());
                    if !two_pass {
                        battle.pause_page.modal = None;
                    }
                    let paused_kept = battle.pause_menu.is_open && battle.pause_page.kept.is_some();
                    let hitch_tag = (battle.frames, battle.elapsed_s, battle.player_spawns);
                    let presented = Instant::now();
                    if battle.scene.direct {
                        battle.scene.resolution_presented(battle.pause_menu.is_open || clock.hidden(self.hidden || !self.focused))?;
                        let Some(context) = &self.context else {
                            return Err("window presentation resources missing".into());
                        };
                        let swap = battle.scene.bridge.r.core.profile.clock();
                        context.present()?;
                        battle.scene.bridge.r.core.profile.cpu("window swap", swap);
                    } else if two_pass {
                        // Over a kept pause backdrop the dialog's backdrop cannot change either,
                        // once the menu under it and its 4px modal blur fade have settled.
                        let blur_factor = self
                            .slint_ui
                            .as_ref()
                            .map_or(1.0, |ui| ui.battle_modal_blur());
                        let settled = blur_factor >= 0.999
                            && self.slint_ui.as_ref().is_some_and(|ui| !ui.animating());
                        let key = battle.pause_page.kept.clone();
                        let Some(context) = &self.context else {
                            return Err("window presentation resources missing".into());
                        };
                        let dialog = crate::graphics::Page::Dialog;
                        let reuse = settled && key.is_some() && battle.pause_page.modal == key;
                        let cached = if reuse && battle.scene.modern.is_some() {
                            context.reuse_page(&mut battle.scene, dialog)?
                        } else if reuse {
                            battle.pause_page.blur.show_blurred(fb);
                            true
                        } else {
                            false
                        };
                        if !cached {
                            if let Some(ui) = &self.slint_ui {
                                ui.render_pass(fb, sz, 1)?;
                            }
                            let sigma = 4.0 * f64::from(blur_factor);
                            if sigma > 0.05 && !context.blur_page(&mut battle.scene, dialog, sigma)? {
                                battle.pause_page.blur.apply(fb, sigma);
                            }
                            battle.pause_page.modal = key.filter(|_| settled);
                        }
                        battle.scene.bridge.r.core.state.reset();
                        let Some(ui) = &self.slint_ui else {
                            return Err("window presentation resources missing".into());
                        };
                        ui.render_pass(fb, sz, 2)?;
                        context.capture_ui(&mut battle.scene);
                        battle.scene.resolution_presented(battle.pause_menu.is_open || clock.hidden(self.hidden || !self.focused))?;
                        context.present()?;
                    } else {
                        let _hitch = bfe_render::hitch::span("present blit");
                        self.blit_framebuffer_to_window(fb, sz)?;
                    }
                    bfe_render::hitch::end_frame(
                        now.elapsed().as_secs_f64() * 1000.,
                        elapsed_dt * 1000.,
                        format_args!("frame {} t={:.2}s spawns={}", hitch_tag.0, hitch_tag.1, hitch_tag.2),
                    );
                    if paused_kept {
                        let present_ms = presented.elapsed().as_secs_f32() * 1000.;
                        bench::drawn_menu("pause", "pause", "", step_ms, present_ms);
                    }

                    // Leaving the battle (the next battle, a restart, the menus): it fades to black first, the
                    // battle going on meanwhile; the change is made once the window is black. Closing the
                    // program and sitting a battle out do not wait.
                    let fades = self.gate.is_none() && self.platform_smoke.is_none();
                    let transition = match transition {
                        Some(t) if fades && !matches!(t, BattleTransition::ExitToWindows | BattleTransition::SitOutOnline) => {
                            if self.held_battle.is_none() {
                                self.held_battle = Some(t);
                            }
                            None
                        }
                        other => other,
                    };
                    let transition = transition.or_else(|| if self.curtain.closed() { self.held_battle.take() } else { None });
                    if let Some(t) = transition {
                        self.pad.silence();
                        self.close_departing_battle_options();
                        let content_dir = self
                            .shell
                            .as_ref()
                            .and_then(|s| s.content_dir.clone())
                            .unwrap_or_else(|| self.settings.paths.content_root.clone());
                        match t {
                            // nextUrl wraps and optionally reshuffles
                            // an Instant Action playlist; quitting is a separate menu action.
                            BattleTransition::NextPlaylistBattle { request } => self.load_playlist_round(request),
                            // When the player confirms `RESTART MISSION` in the Escape pause menu,
                            // re-enter `AppState::BattleLoading` for the same `playlist_index` so
                            // `BattleController::prepare_instant_action` re-admits the mission from tick 0.
                            BattleTransition::RestartMission {
                                request,
                                playlist_index,
                            } => {
                                let planned = request.battle_at(playlist_index);
                                if let Err(refused) = instant::check(planned) {
                                    self.leave_failed_battle(false, refused.to_string());
                                    return Ok(());
                                }
                                if let Some(shell) = &mut self.shell {
                                    if let Err(message) = shell.prepare_instant_loading(planned, &self.audio_router) {
                                        self.leave_failed_battle(false, message);
                                        return Ok(());
                                    }
                                }
                                self.state = AppState::BattleLoading {
                                    target: BattleLoadTarget::InstantAction {
                                        request,
                                        playlist_index,
                                    },
                                    frames_drawn: 0,
                                    work: Box::default(),
                                };
                            }
                            // Restore front-end shell audio, reset the screen stack to `ScreenId::Main`,
                            // and transition back to `AppState::Shell`.
                            BattleTransition::QuitToMainMenu => {
                                self.restore_shell_audio(&content_dir);
                                // The menu music comes up with the menus out of the fade.
                                if fades {
                                    self.dip_menu_music(0., 0.);
                                    self.music_rise = true;
                                }
                                if let Some(shell) = &mut self.shell {
                                    shell.app.restart_menu_music();
                                }
                                if let Some(shell) = &mut self.shell {
                                    shell.app.settings.menu_theme=self.settings.player.shell.menu_theme.clone();
                                    shell.app.stack = vec![ScreenId::Main];
                                    shell.app.rebuild_cached_rows();
                                }
                                self.state = AppState::Shell;
                            }
                            // The server's signed answer gave this join the sit-out role:
                            // the battle is sat out with the battle's own connection.
                            BattleTransition::SitOutOnline => {
                                self.host_manage = Default::default();
                                let handed = match &mut self.state {
                                    AppState::Battle(battle) => battle.hand_over_sit_out(),
                                    _ => None,
                                };
                                let Some((session, launch)) = handed else {
                                    self.leave_sit_out(Some("the battle could not be sat out".into()));
                                    return Ok(());
                                };
                                eprintln!("online join: this battle uses other game data; sitting it out");
                                if let Some(shell) = &mut self.shell {
                                    // The sat-out battle's own loading screen, as the next battle's: a 2005
                                    // battle showed the 2004 card under the launch's map (another battle's name).
                                    // The query names it with its game ("swbf2/tat2"); the screens take the bare map.
                                    let query = bfe_content::mission::Query::parse(&session.query);
                                    let raw = query.get("map");
                                    let bare = raw
                                        .split_once('/')
                                        .filter(|(game, _)| bfe_family::GameFamily::parse(game).is_some())
                                        .map_or(raw, |(_, map)| map);
                                    let map = Some(bare).filter(|m| !m.is_empty()).unwrap_or(&launch.map).to_string();
                                    let family = session.client.game();
                                    let own = family == bfe_family::GameFamily::Swbf2
                                        && !map.is_empty()
                                        && shell.prepare_family_loading(family, &map, &self.audio_router).is_ok();
                                    if !own {
                                        shell.prepare_map_loading(&map, &self.audio_router);
                                    }
                                }
                                self.state = AppState::SitOut { session: Box::new(session), launch };
                            }
                            BattleTransition::NextOnlineBattle { launch } => {
                                self.host_manage = Default::default();
                                if let Some(shell) = &mut self.shell {
                                    // The announced battle's own game's loading screen at once: a 2005
                                    // battle showed the 2004 planet screen (and its first sound) for a
                                    // moment before its own replaced it.
                                    let own = launch.family == bfe_family::GameFamily::Swbf2
                                        && !launch.map.is_empty()
                                        && shell.prepare_family_loading(launch.family, &launch.map, &self.audio_router).is_ok();
                                    if !own {
                                        shell.prepare_map_loading(&launch.map, &self.audio_router);
                                    }
                                }
                                self.state = AppState::BattleLoading {
                                    target: BattleLoadTarget::Online { launch },
                                    frames_drawn: 0,
                                    work: Box::default(),
                                };
                            }
                            // Restore front-end shell audio, return to `ScreenId::Multiplayer`, and
                            // display a `DISCONNECTED` notice popup if the session ended with a network fault.
                            BattleTransition::LeaveOnline { reason } => {
                                let shut_down = self.host_manage.take_shut_down();
                                if self.gate.is_some() {
                                    if let Some(message) = reason.as_ref() {
                                        return Err(format!(
                                            "Online battle failed during gate: {message}"
                                        ));
                                    }
                                }
                                self.restore_shell_audio(&content_dir);
                                if fades {
                                    self.dip_menu_music(0., 0.);
                                    self.music_rise = true;
                                }
                                if let Some(shell) = &mut self.shell {
                                    shell.app.restart_menu_music();
                                }
                                let joined = match &self.state {
                                    AppState::Battle(battle) => battle.online_launch().cloned(),
                                    _ => None,
                                };
                                if let Some(shell) = &mut self.shell {
                                    shell.app.return_to_battle_menu(ScreenId::Multiplayer);
                                    if shut_down {
                                        shell.app.popup = Some(PopupState::Notice { message: "YOUR SERVER IS SHUT DOWN. YOU CAN HOST AGAIN AT ANY TIME.".into() });
                                    } else if let Some(msg) = reason {
                                        // A server that refused the password (its answer comes once the
                                        // battle opens the connection): its prompt again, saying why.
                                        let asked = joined.as_ref().is_some_and(|launch| shell.app.password_refused(launch, &msg));
                                        if !asked {
                                            shell.app.popup = Some(PopupState::NamedNotice {
                                                message: String::new(),
                                                names: battle_fault::disconnected(&msg),
                                            });
                                        }
                                    }
                                }
                                self.state = AppState::Shell;
                            }
                            BattleTransition::ExitToWindows => {
                                self.request_app_close(event_loop);
                            }
                        }
                        if !matches!(self.state, AppState::Battle(_)) {
                            release_freed_memory();
                        }
                    }
                }
            }
            Ok(())
        })();

        self.check_gl_errors();
        if self.error.is_some() || self.platform_smoke.as_ref().is_some_and(|s| s.done) {
            event_loop.exit();
        }

        if let Err(err) = frame_res {
            self.error = Some(err);
            event_loop.exit();
        }
    }
}

/// Keeps every allocation over 128 KiB in its own mapping, returned to the system when freed.
/// glibc otherwise raises that limit to the largest block freed so far (up to 32 MiB), so after
/// the first battle its large buffers went into the heap arenas, fragmented, and stayed resident:
/// each battle sat higher than the one before (bes2: 1.2, 1.4, 1.6 GB; with this 1.13, 1.17, 1.19).
fn keep_large_allocations_mapped() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        const M_MMAP_THRESHOLD: std::ffi::c_int = -3;
        // SAFETY: mallopt only changes the allocator's policy; called before other threads start.
        unsafe { mallopt(M_MMAP_THRESHOLD, 128 * 1024) };
    }
}

/// Hands freed heap pages back to the system, after a battle's loading and when a battle ends.
/// glibc keeps freed memory in its per-thread arenas, and the next battle's threads allocate from
/// other arenas, so without this each battle's heap and its loading's scratch stayed resident
/// (resident memory grew about 0.4 to 0.8 GB per battle on bes2).
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        let start = std::time::Instant::now();
        // SAFETY: glibc's malloc_trim only releases free pages; any thread may call it.
        unsafe { malloc_trim(0) };
        eprintln!("freed memory released in {:.0} ms", start.elapsed().as_secs_f64() * 1000.);
    }
}

/// Maps a `winit` logical [`Key`] to the string key identifier expected by `bfe-shell`
/// and `bfe-interface` (`"ArrowUp"`, `"Enter"`, `"Escape"`, or printable character).
fn map_shell_key(key: &Key) -> Option<String> {
    match key {
        Key::Named(NamedKey::ArrowUp) => Some("ArrowUp".to_string()),
        Key::Named(NamedKey::ArrowDown) => Some("ArrowDown".to_string()),
        Key::Named(NamedKey::ArrowLeft) => Some("ArrowLeft".to_string()),
        Key::Named(NamedKey::ArrowRight) => Some("ArrowRight".to_string()),
        Key::Named(NamedKey::Enter) => Some("Enter".to_string()),
        Key::Named(NamedKey::Escape) => Some("Escape".to_string()),
        Key::Named(NamedKey::Backspace) => Some("Backspace".to_string()),
        Key::Named(NamedKey::Home) => Some("Home".to_string()),
        Key::Named(NamedKey::End) => Some("End".to_string()),
        Key::Named(NamedKey::PageUp) => Some("PageUp".to_string()),
        Key::Named(NamedKey::PageDown) => Some("PageDown".to_string()),
        Key::Named(NamedKey::Delete) => Some("Delete".to_string()),
        Key::Named(NamedKey::Tab) => Some("Tab".to_string()),
        Key::Named(NamedKey::Space) => Some(" ".to_string()),
        Key::Character(s) => {
            let ch = s.chars().next()?;
            if ch.is_control() {
                None
            } else {
                Some(ch.to_string())
            }
        }
        _ => None,
    }
}

/// Maps a physical [`KeyCode`] to its DOM `KeyboardEvent.code` string (`"KeyW"`, `"Space"`,
/// `"ArrowUp"`, etc.) for `BattleController::handle_key` and `bfe-battle-ui`.
fn keycode_to_dom_code(code: KeyCode) -> Option<&'static str> {
    crate::input::keycode_to_dom_code(code)
}

/// The display server the window actually sits on, for a bug report: window and
/// input behaviour differs between them, and a session can offer both.
fn display_server_name(window: Option<&Window>) -> &'static str {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    let Some(window) = window else { return "no window" };
    match window.display_handle().map(|handle| handle.as_raw()) {
        Ok(RawDisplayHandle::Wayland(_)) => "Wayland",
        Ok(RawDisplayHandle::Xlib(_)) | Ok(RawDisplayHandle::Xcb(_)) => "X11",
        Ok(RawDisplayHandle::Windows(_)) => "Windows",
        Ok(RawDisplayHandle::AppKit(_)) => "AppKit",
        Ok(_) => "another display server",
        Err(_) => "unknown",
    }
}

/// BFE_HUD_TRACE: the server's last corrected aim (and its tick) beside the
/// aim this client predicts and sends, each drawn frame.
pub(crate) fn trace_own_aim(receiver: &crate::online::receiver::Receiver, sender: &crate::online::input::Sender, replay: &crate::online::replay::Replay) {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*TRACE.get_or_init(|| std::env::var_os("BFE_HUD_TRACE").is_some()) || !receiver.own.alive {
        return;
    }
    eprintln!(
        "[aim-own] latest={} corrected={} ack={} seq={} server=({:.6},{:.6}) sender=({:.6},{:.6}) loose=({:.3},{:.3}) speed_xz={:.2} air={} posture={} tumble={} lock={:.3} displayed={:?} server_locks={:?} predicted_locks={:?}",
        receiver.latest, receiver.own.tick, receiver.corrected_sequence, sender.command_sequence(),
        receiver.own.yaw, receiver.own.pitch, sender.yaw, sender.pitch,
        sender.history.loose.x, sender.history.loose.y,
        receiver.own.velocity[0].hypot(receiver.own.velocity[2]),
        receiver.own.air, receiver.own.posture, u8::from(replay.swbf2_state().is_some_and(|s| s.is_tumble_look())), receiver.own.lock,
        replay.displayed.as_ref().map(|b| ((b.aim_yaw * 1e4).round() / 1e4, (b.aim_pitch * 1e4).round() / 1e4)),
        replay.restored_locks(),
        replay.weapons().map(|w| (w.lock_target_id, w.lock_generation, (w.lock_elapsed * 100.).round() / 100.)).collect::<Vec<_>>(),
    );
}

// A panic unwinds through here too: give the desktop its display mode back before the window goes.
impl Drop for StandaloneWindowApp {
    fn drop(&mut self) {
        if let Some(window) = &self.window {
            self.display_mode.restore(window);
        }
    }
}

#[cfg(test)]
mod preparing_help_tests {
    use super::*;

    #[test]
    fn a_report_includes_the_failed_round_and_its_reason() {
        use bfe_desktop::bug_report::{prepare, Report, Scrubber};
        use bfe_shell::launch::{parse_rotation, BattleRequest};

        let entries = parse_rotation(Some("swbf2/geo1:cw:con,swbf2/cor1:gcw:ctf"));
        let request = BattleRequest::from_rotation(None, None, entries, 0, false).unwrap();
        let target = BattleLoadTarget::InstantAction { request, playlist_index: 1 };
        let dir = tempfile::tempdir().unwrap();
        battle_fault::record(&dir.path().join(battle_fault::LOG), "build", &target.log_label(), "gpu", "driver",
            "Content: prepared mission scripts: missing mission manifest maps/cor1/scripts/gcw-ctf.json");
        let report = Report { log_places: vec![dir.path().to_owned()], ..Default::default() };
        let prepared = prepare(&report, &Scrubber::default(), "");
        let (_, log) = prepared.fields.iter().find(|(name, _)| name == "log battle-errors.log").unwrap();
        assert!(log.contains("instant action swbf2/cor1:gcw:ctf (round 2 of 2)"), "{log}");
        assert!(log.contains("error: Content: prepared mission scripts: missing mission manifest maps/cor1/scripts/gcw-ctf.json"), "{log}");
    }

    #[test]
    fn a_missing_mission_skips_only_that_entry_and_cannot_loop() {
        use bfe_shell::launch::parse_rotation;
        let entries = parse_rotation(Some("swbf2/geo1:cw:con,swbf2/cor1:gcw:ctf,swbf2/geo1:gcw:con"));
        let mut request = BattleRequest::from_rotation(None, None, entries, 1, false).unwrap();
        request.seed = Some(37);
        let target = BattleLoadTarget::InstantAction { request, playlist_index: 1 };
        let missing = "Content: prepared mission scripts: missing mission manifest maps/cor1/scripts/gcw-ctf.json";
        assert!(target.after_missing_mission("battle admission worker stopped").is_none());
        assert!(target.after_missing_mission(&missing.replace("missing", "invalid")).is_none());
        assert!(target.after_missing_mission(&missing.replace("gcw", "cw")).is_none());
        let next = target.after_missing_mission(missing).unwrap();
        assert_eq!(next.format_prefixed(), "swbf2/geo1:gcw:con");
        assert_eq!(next.seed, Some(37));
        let target = BattleLoadTarget::InstantAction { request: next, playlist_index: 1 };
        let missing = "Content: prepared mission scripts: missing mission manifest maps/geo1/scripts/gcw-con.json";
        let last = target.after_missing_mission(missing).unwrap();
        assert_eq!(last.format_prefixed(), "swbf2/geo1:cw:con");
        assert_eq!(last.playlist.as_ref().unwrap().round, 0);
        let target = BattleLoadTarget::InstantAction { request: last, playlist_index: 0 };
        assert!(target.after_missing_mission(&missing.replace("gcw", "cw")).is_none());
    }

    /// OPEN LOG FOLDER starts the system's own file browser on the logs folder.
    #[test]
    fn open_log_folder_names_the_system_file_browser_and_the_folder() {
        let dir = Path::new("logs-folder");
        let command = folder_command(dir);
        let expected = if cfg!(target_os = "windows") {
            "explorer.exe"
        } else if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        assert_eq!(command.get_program(), expected);
        assert_eq!(command.get_args().collect::<Vec<_>>(), [dir.as_os_str()]);
    }

    /// COPY DETAILS' text reaches the system clipboard and reads back the same (needs a desktop
    /// session: run it with `--ignored` where one exists, under Wine with a display for Windows).
    #[test]
    #[ignore = "needs a desktop clipboard"]
    fn copy_details_text_reaches_the_system_clipboard() {
        let text = "Battlefront Eternal preparation details\nLog file: C:\\Users\\Player\\AppData\\Roaming\\Battlefront Eternal\\logs\\prepare.log\nline two";
        assert!(copy_text(text), "the clipboard could not be written");
        let read = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text());
        assert_eq!(read.map(|t| t.replace("\r\n", "\n")).ok().as_deref(), Some(text));
    }
}
