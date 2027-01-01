//! Native front-end host over the existing shell and options screen stacks.

mod loading_art;
mod map_load;
use crate::{
    app::{
        settings::AppSettingsStore,
        startup::{build_fallback_ascii_font, StartupContentState},
    },
    audio::SharedAudioRouter,
    canvas::Canvas,
    resources::Ranges,
};
use bfe_content::mods_overlay::{trim_overlay_cache, watched, ModWork};
use bfe_content_native::textures::Library;
use bfe_desktop::host::{
    AiDifficulty, ClosePrompt, HostMode, HostOptions, RelayPolicy,
};
use bfe_interface::{
    OptionsContext, OptionsController, Surface as InterfaceSurfaceState,
};
use bfe_online::{
    default_identity_path, discover_lan, ping_host_port, resolve_host_port, resolve_master_url,
    BattleSummary, BrowserKey, BrowserState, FilterUpdate, Filters, GameInfo, LanDiscoveryOptions,
    MapCatalogEntry, MasterClient, PlayerIdentity, RefreshKind, RotationItem, ServerBrowser,
    ServerBrowserService, ServerEntry, SortColumn, SortSpec, Source, DIRECT_INFO_TIMEOUT, LAN_PORT,
    PING_TIMEOUT,
};
use bfe_render::{
    core::Core,
    hud::{
        HudPass, GROUP, IN_CAMERA, IN_FIRST_GROUP, IN_GROUPS, IN_PROGRAM, IN_SLOTS, IN_UPLOAD,
        IN_VIEWPORT, MAX_GROUPS, QUADS,
    },
    interface::{Batch, Font, Glyph},
    post::UNIFORM,
};
use bfe_shell::{
    audio::ShellAudioMixer,
    data::{load_shell_data_from_roots, ShellData, ShellMap},
    launch::{BattleRequest, GameFamily},
    loading::{planet_name, LoadingTimeline, LookId},
    loading2::{loading_screen_for, LoadingScreenKind},
    render::{
        draw_loading, draw_loading_screen, ShellFonts, ShellTextures, StageTexture,
    },
    screens::{
        HostConfig, MultiplayerLaunch, OptionsPageId, PopupState,
        ScreenId, ShellAction, ShellApp,
    },
    version::{AboutInfo, DEFAULT_SIMULATION},
};
use glow::HasContext;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};
use three::{CoordinateSystem, Matrix4};

/// Active player profile name for mod state lookup (`None` when blank).
fn active_mod_profile(settings: &AppSettingsStore) -> Option<&str> {
    let name = settings.player.profile_name.trim();
    (!name.is_empty()).then_some(name)
}

/// The roots the shell reads each game's menus from (`bfe_content::mods::shell_content_root`),
/// the 2004 game's first, with the holds on those composed for them.
fn shell_roots(mods_dir: &Path, content_dir: &Path, profile: Option<&str>) -> (PathBuf, PathBuf, Vec<bfe_content::mods::OverlayHold>) {
    let swbf1 = bfe_content::mods::shell_content_root_held(mods_dir, content_dir, bfe_family::GameFamily::Swbf1, profile);
    let swbf2 = bfe_content::mods::shell_content_root_held(mods_dir, content_dir, bfe_family::GameFamily::Swbf2, profile);
    (swbf1.root, swbf2.root, swbf1.hold.into_iter().chain(swbf2.hold).collect())
}

fn prepared_voice_languages<const N: usize>(family_dir: &Path, codes: [&str; N]) -> [bool; N] {
    let voices = family_dir.join("audio/voices");
    codes.map(|code| voices.join(code).join("ready.json").is_file())
}

/// Named UI chrome, backdrop, faction icon, and loading screen textures uploaded
/// from `common/common.json` and `shell/shell.json` into both [`ShellTextures`]
/// and [`bfe_interface::Surface`].
const NAMED_TEXTURES: &[&str] = &[
    "his_brief_bg",
    "iface_bgmeta_space",
    "buttonleft",
    "buttonmid",
    "buttonright",
    "headerbuttonleft",
    "headerbuttonmid",
    "headerbuttonright",
    "border_3_pieces",
    "border_3_pieces_Selected",
    "listbox_cursor",
    "listbox_hilight",
    "slider_bg",
    "slider_fg",
    "slider_sound",
    "rep_icon",
    "cis_icon",
    "imp_icon",
    "all_icon",
    "load_rotating_disk",
    "load_led_0",
    "load_led_1",
    "load_led_2",
    "load_edge_horz",
    "load_edge_vert",
    "load_edge_corner",
];

/// Converts [`ShellTextures`] and viewport dimensions into [`bfe_interface::Surface`]
/// with the shell's GL texture handles.
fn shell_textures_to_interface_surface(
    textures: &ShellTextures,
    size: [i32; 2],
) -> InterfaceSurfaceState {
    let mut surf = InterfaceSurfaceState::from_viewport(size[0] as f64, size[1] as f64);
    surf.solid = textures.solid;
    for (k, &v) in &textures.by_name {
        surf.set_texture(k.clone(), v);
    }
    surf
}

/// Map the Host Server screen to the bundled server's options: its playlist is
/// the server's rotation (both games in one list; Random Order shuffles it
/// once); the opening battle names the map, side, game and mode; the settings
/// pages give the rules the server honours (players, AI count, type and
/// difficulty, team damage, teams).
pub fn host_options_from_shell(cfg: &HostConfig) -> HostOptions {
    use bfe_shell::screens::match_pages::value;
    let s = &cfg.settings;
    let mut entries: Vec<_> = cfg.playlist.iter().collect();
    if value(s, "mapOrder") == 1 {
        shuffle(&mut entries);
    }
    let playlist: Vec<String> = entries.iter().map(|entry| bfe_shell::screens::host::rotation_entry(entry)).collect();
    let rotation_scenarios = bfe_online::scenario::group(playlist.iter().zip(entries.iter().map(|entry| entry.scenario.as_ref())));
    let units = value(s, "aiUnits").max(0) as u32;
    let hero = bfe_shell::screens::match_pages::hero_rule(s);
    let bots = match (units, value(s, "aiType")) {
        (0, _) => "off",
        (_, 1) => "classic",
        _ => "enhanced",
    };
    HostOptions {
        playlist,
        rotation_scenarios,
        map_vote: match value(s, "mapVote") {
            1 => bfe_online::vote::MapVote::Maps,
            2 => bfe_online::vote::MapVote::PlayAgain,
            3 => bfe_online::vote::MapVote::Random,
            4 => bfe_online::vote::MapVote::Both,
            _ => bfe_online::vote::MapVote::Off,
        },
        bots: Some(bots.to_string()),
        // At the game's own 16 nothing is written, so a host left at the game's settings sends the
        // battle query it always sent.
        ai_units_per_team: (units != 16).then_some(units),
        ai_difficulty: Some(if value(s, "aiDifficulty") == 1 { AiDifficulty::Hard } else { AiDifficulty::Medium }),
        friendly_fire: Some(value(s, "teamDamage") == 0),
        team_assignment: Some(if value(s, "teams") == 0 {
            bfe_desktop::host::TeamAssignment::AutoAssign
        } else {
            bfe_desktop::host::TeamAssignment::PlayerSelect
        }),
        name: bfe_shell::screens::clip_server_name(&cfg.server_name),
        mode: if cfg.lan_only {
            HostMode::Lan
        } else {
            HostMode::Public
        },
        map: cfg.map.clone(),
        side: cfg.side.clone(),
        max_players: value(s, "maxPlayers").max(2) as u32,
        relay: match cfg.relay_policy.as_str() {
            "always" => RelayPolicy::Always,
            "never" => RelayPolicy::Never,
            _ => RelayPolicy::Auto,
        },
        // A 2004 host hosts conquest whatever mode the form carries, as it always did.
        family: cfg.family,
        game_mode: (cfg.family == bfe_family::GameFamily::Swbf2).then(|| cfg.mode.clone()),
        // The Battlefront II mode pages: limits as the pages show them; a mode's AI units only once
        // the host changed them there (until then the Global count, the page's own rule).
        mode_rules: bfe_desktop::host::ModeRules {
            conquest_ai_units: s.get("conAiUnits").map(|_| value(s, "conAiUnits").max(0) as u32),
            conquest_timer: Some(value(s, "conTimer").max(0) as u32),
            conquest_reinforcements: Some(value(s, "conReinforcements").max(1) as u32),
            ctf_ai_units: s.get("ctfAiUnits").map(|_| value(s, "ctfAiUnits").max(0) as u32),
            ctf_score: s.get("ctfScore").map(|_| value(s, "ctfScore").max(1) as u32),
            ctf_timer: s.get("ctfTimer").map(|_| value(s, "ctfTimer").max(0) as u32),
            assault_ai_units: s.get("assAiUnits").map(|_| value(s, "assAiUnits").max(0) as u32),
            assault_score: Some(value(s, "assScore").max(1) as u32),
            hunt_timer: Some(value(s, "huntTimer").max(0) as u32),
            hunt_score: Some(value(s, "huntScore").max(1) as u32),
            heroes: Some(u32::from(hero.on)),
            hero_unlock: Some(u32::from(!hero.by_points)),
            hero_points: Some(hero.points),
            hero_seconds: Some(hero.seconds),
            hero_assign: Some(u32::from(hero.assign)),
            hero_humans_only: hero.humans_only.then_some(1),
            hero_return: Some(hero.respawn.unwrap_or(0)),
        },
        // The game's start values (0, On) write nothing, so the server's config stays as it was.
        min_players: Some(value(s, "minPlayers").max(0) as u32).filter(|n| *n > 0),
        show_names: (value(s, "nameTags") == 1).then_some(false),
        // Off (the game's start) writes nothing; seconds reach the server's spawnProtection.
        spawn_protection: Some(value(s, "spawnProtection").clamp(0, 10) as u8).filter(|n| *n > 0),
        // The game's 15 s writes nothing; other seconds reach the server's spawnWave.
        spawn_wave: Some(value(s, "spawnWave").clamp(0, 30) as u8).filter(|n| *n != 15),
        // Off (our start) writes nothing; the other choices reach the server's botHold.
        bot_hold: match value(s, "botHold") {
            1 => Some("firstPlayer".to_string()),
            2 => Some("countdown".to_string()),
            _ => None,
        },
        bot_hold_seconds: (value(s, "botHold") == 2).then_some(value(s, "botHoldSeconds").clamp(1, 60) as u32),
        gameplay_rules: bfe_shell::screens::match_pages::gameplay_rules(s),
        // In the server's environment only (`bfe_desktop::host::PASSWORD_ENV`).
        password: bfe_desktop::host::HostPassword::new(cfg.password.reveal()),
        ..HostOptions::default()
    }
}

// Random Order: the playlist once in a random order (a small generator seeded
// from the clock is enough to deal a playlist).
fn shuffle<T>(list: &mut [T]) {
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(1)
        | 1;
    for i in (1..list.len()).rev() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        list.swap(i, (state >> 8) as usize % (i + 1));
    }
}

/// Transition requested by the front-end shell.
#[derive(Clone, Debug)]
pub enum ShellTransition {
    PlayReplay(std::path::PathBuf),
    /// Enter an Instant Action battle (`BattleRequest` with optional playlist).
    StartInstantAction(BattleRequest),
    /// Start a local hosted `bfeserver` via `HostController::start(&HostOptions)`
    /// and join it through the normal online path once `/info` answers.
    StartHost(HostOptions, MultiplayerLaunch),
    /// Join a remote or LAN server (`MultiplayerLaunch`).
    StartOnline(MultiplayerLaunch),
    /// User decision on the 3-button hosted server close dialog (`0` = KeepRunning,
    /// `1` = StopAndQuit, `2` = Cancel).
    HostCloseDecision(usize),
    /// The answer to a question the client asked (`PopupState::Choice`): its kind and button.
    Choice(String, usize),
    /// Close the application (`EXIT TO <system>` confirmed).
    Exit,
    /// `EXPORT CONTENT` or `IMPORT CONTENT` on the main menu.
    ContentTransfer(bfe_shell::screens::TransferKind),
    /// Find and prepare one game, then back to the menus (`StandaloneWindowApp::add_game`).
    AddGame(bfe_family::GameFamily),
    /// Open YOUR GAME CONTENT from the main menu or Options (`StandaloneWindowApp::open_game_content`).
    ManageContent,
}

/// Asynchronous server browser refresh payload (`(refresh_token, Result<Vec<ServerEntry>, String>)`).
type BrowserRefreshMessage = (u64, Result<Vec<ServerEntry>, String>);

/// Non-blocking wrapper around [`bfe_online::ServerBrowser`] that executes
/// master server HTTP queries, LAN UDP broadcast discovery, and TCP `/info` probes
/// on background worker threads so the 60 Hz render loop never stalls.
pub struct LiveServerBrowser {
    /// Underlying stateful server list model (`bfe-online`).
    pub inner: ServerBrowser,
    relay_pings: bfe_online::relay_ping::BrowserPings,
    /// Receiver for the currently in-flight background discovery/list task.
    rx: Option<mpsc::Receiver<BrowserRefreshMessage>>,
    /// Optional explicit `HOST:PORT` target injected from `--server` or `BFE_SERVER_TARGET`.
    server_target: Option<String>,
    /// Consent survives source changes, which reset the client presentation state.
    pub privacy_accepted: bool,
}

impl LiveServerBrowser {
    /// Creates a new [`LiveServerBrowser`] with optional direct target override.
    pub fn new(server_target: Option<String>, privacy_accepted: bool) -> Self {
        let mut inner = ServerBrowser::default();
        if !privacy_accepted {
            if let Some(token) = inner.begin_refresh(false) {
                inner.finish_refresh_notice(token);
            }
        }
        Self {
            inner,
            relay_pings: Default::default(),
            rx: None,
            server_target,
            privacy_accepted,
        }
    }

    /// Returns the explicit `--server` target (`HOST:PORT`), if configured.
    pub fn server_target(&self) -> Option<&str> {
        self.server_target.as_deref()
    }

    pub fn is_refresh_in_flight(&self) -> bool {
        self.rx.is_some()
    }

    /// Starts an asynchronous refresh of either the LAN broadcast list or the Internet
    /// master directory without blocking the render thread.
    pub fn trigger_refresh(&mut self) {
        let source = self.inner.source();
        if source == Source::Internet && !self.privacy_accepted {
            self.rx = None;
            if let Some(token) = self.inner.begin_refresh(false) {
                self.inner.finish_refresh_notice(token);
            }
            return;
        }
        let Some(token) = self.inner.begin_refresh(false) else {
            return;
        };
        let target_override = self
            .server_target
            .clone()
            .or_else(|| std::env::var("BFE_SERVER_TARGET").ok());
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);

        thread::spawn(move || {
            let res = match source {
                Source::Lan => Self::fetch_lan(target_override.as_deref()),
                Source::Internet => Self::fetch_online(target_override.as_deref()),
            };
            let _ = tx.send((token, res));
        });
    }

    /// Probes an explicit `HOST:PORT` server via `GET /info` (`ping_host_port`), falling
    /// back to a UDP latency probe (`measure_latency`) if `/info` is unreachable.
    fn probe_direct_target(target: &str) -> Option<ServerEntry> {
        if let Ok((entry, _)) = ping_host_port(target, DIRECT_INFO_TIMEOUT) {
            return Some(entry);
        }
        let (host, addr) = resolve_host_port(target).ok()?;
        let ping = bfe_online::measure_latency(addr.ip(), addr.port(), PING_TIMEOUT)?;
        Some(ServerEntry {
            id: format!("{host}:{}", addr.port()),
            name: format!("BFESERVER ({host}:{})", addr.port()),
            address: Some(host),
            port: Some(addr.port()),
            location: "Direct".to_string(),
            country: "US".to_string(),
            simulation: Some(DEFAULT_SIMULATION.to_string()),
            players: 1,
            max_players: 32,
            bots: Some(true),
            latency_ms: Some(ping),
            battle: Some(BattleSummary {
                map: "nab2".to_string(),
                side: "rep".to_string(),
                era: "cw".to_string(),
                mode: "conquest".to_string(),
                ..BattleSummary::default()
            }),
            rotation: vec![RotationItem::Slug("swbf1/nab2:rep:conquest".to_string())],
            ..ServerEntry::default()
        })
    }

    /// Discovers LAN servers via UDP broadcast (`discover_lan`) and merges any direct target.
    ///
    /// Broadcasts a LAN discovery probe on `LAN_PORT` (`250 ms` timeout, `measure_ping: true`)
    /// and prepends any direct `target_override` server entry if not already in the list.
    fn fetch_lan(target_override: Option<&str>) -> Result<Vec<ServerEntry>, String> {
        let mut servers = discover_lan(LanDiscoveryOptions {
            port: LAN_PORT,
            timeout: Duration::from_millis(250),
            targets: None,
            measure_ping: true,
        })
        .unwrap_or_default();

        if let Some(target) = target_override {
            if let Some(probed) = Self::probe_direct_target(target) {
                if !servers.iter().any(|s| {
                    s.address == probed.address && s.port == probed.port || s.id == probed.id
                }) {
                    servers.insert(0, probed);
                }
            }
        }
        Ok(servers)
    }

    /// Queries the online master server directory (`MasterClient::list_servers`) and merges
    /// any direct `--server` target.
    ///
    /// Loads or creates the player's Ed25519 identity (`default_identity_path`), queries
    /// `MasterClient::list_servers()` against `resolve_master_url()`, and merges any
    /// direct `target_override` server entry at index `0`.
    fn fetch_online(target_override: Option<&str>) -> Result<Vec<ServerEntry>, String> {
        let mut servers = Vec::new();
        if let Some(id_path) = default_identity_path() {
            if let Ok(identity) = PlayerIdentity::load_or_create(&id_path) {
                let url = resolve_master_url();
                let client = MasterClient::new(url, identity);
                if let Ok(list) = client.list_servers() {
                    servers = list;
                }
            }
        }
        if let Some(target) = target_override {
            if let Some(probed) = Self::probe_direct_target(target) {
                if !servers.iter().any(|s| {
                    s.address == probed.address && s.port == probed.port || s.id == probed.id
                }) {
                    servers.insert(0, probed);
                }
            }
        }
        Ok(servers)
    }

    /// Polls background discovery/list completion without blocking.
    ///
    /// Checks `self.rx` via `try_recv()`. When the background worker finishes, commits
    /// the server list via `finish_refresh_ok` (or `finish_refresh_err`) and returns `true`
    /// so `ShellHost::step_and_draw` re-synchronizes `ShellApp`.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else {
            return false;
        };
        match rx.try_recv() {
            Ok((token, Ok(entries))) => {
                self.rx = None;
                self.inner.finish_refresh_ok(token, entries, 1000)
            }
            Ok((token, Err(err))) => {
                self.rx = None;
                self.inner.finish_refresh_err(token, false, &err, 1000)
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                false
            }
        }
    }
}

impl ServerBrowserService for LiveServerBrowser {
    /// Returns the active server list source (`Source::Internet` or `Source::Lan`).
    fn source(&self) -> Source {
        self.inner.source()
    }

    /// Switches between `Source::Internet` and `Source::Lan`, triggering an async refresh.
    fn set_source(&mut self, source: Source) -> bool {
        let changed = self.inner.set_source(source);
        if changed {
            self.trigger_refresh();
        }
        changed
    }

    /// Returns the current server browser filter criteria.
    fn filters(&self) -> &Filters {
        self.inner.filters()
    }

    /// Applies a single filter update and recomputes the visible server rows.
    fn set_filter(&mut self, update: FilterUpdate) -> bool {
        self.inner.set_filter(update)
    }

    /// Resets all server browser filters to their defaults.
    fn clear_filters(&mut self) {
        self.inner.clear_filters();
    }

    /// Returns the active sort column and direction.
    fn sort_spec(&self) -> SortSpec {
        self.inner.sort_spec()
    }

    /// Toggles or changes the active sort column.
    fn sort_by(&mut self, column: SortColumn) {
        self.inner.sort_by(column);
    }

    /// Returns the filtered and sorted server entries.
    fn rows(&self) -> Vec<&ServerEntry> {
        self.inner.rows()
    }

    /// Returns the currently highlighted server entry, if any.
    fn selected(&self) -> Option<&ServerEntry> {
        self.inner.selected()
    }

    /// Selects a server entry by its identifier.
    fn select(&mut self, server_id: Option<&str>) {
        self.inner.select(server_id);
    }

    /// Handles keyboard navigation (`Up`, `Down`, `PageUp`, `PageDown`, `Home`, `End`) in the server table.
    fn key(&mut self, key: BrowserKey, shown_rows: usize) -> bool {
        self.inner.key(key, shown_rows)
    }

    /// Formats detailed map/era/mode metadata for the selected server entry.
    fn describe(&self, server: &ServerEntry, maps: &[MapCatalogEntry]) -> GameInfo {
        self.inner.describe(server, maps)
    }

    /// Returns the current browser lifecycle state (`Notice`, `Loading`, `Ready`, `Error`).
    fn state(&self) -> &BrowserState {
        self.inner.state()
    }

    /// Checks whether a periodic background refresh is due at `now_ms`.
    fn needs_refresh(&self, now_ms: u64) -> Option<RefreshKind> {
        self.inner.needs_refresh(now_ms)
    }
}

/// Scripted proof runs (`--script`) never get the one-time Discord offer. The
/// arguments are read once, not on every frame.
fn scripted_run() -> bool {
    static SCRIPTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SCRIPTED.get_or_init(|| std::env::args().any(|a| a == "--script"))
}

/// Front-end renderer and controller for the startup loader, click gate, shell menus,
/// and `bfe-interface` options pages.
#[derive(Debug, Clone)]
pub struct SteamOfferState {
    pub open: bool,
    pub asked: bool,
    pub cursor: usize,
    pub paragraphs: Vec<String>,
    pub accept_label: String,
    pub status_text: String,
    pub status_error: bool,
    pub busy: bool,
}

impl Default for SteamOfferState {
    fn default() -> Self {
        Self {
            open: false,
            asked: false,
            cursor: 0,
            paragraphs: vec![
                "Battlefront Eternal is added to your Steam library as a non-Steam game. With Steam open, the game then starts through Steam, so your friends see “Playing Battlefront Eternal” and Steam counts your play time.".into(),
                "You can remove it again in Options, Steam & Discord.".into(),
            ],
            accept_label: "Add to Steam".into(),
            status_text: String::new(),
            status_error: false,
            busy: false,
        }
    }
}

/// The longest stretch of wall time one menu frame may advance the backdrop movies by (a quarter second).
const MOVIE_STEP_MAX: f64 = 0.25;

/// With `BFE_MENU_INPUT_TRACE` set, once a second: the movie frames decoded since the last line and the wall time
/// they took, so the playback rate of the backdrop can be read against the file's own.
fn trace_movie_rate(trace: &mut (std::time::Instant, u64), decoded: u64, now: std::time::Instant) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("BFE_MENU_INPUT_TRACE").is_some()) {
        return;
    }
    let wall = now.duration_since(trace.0).as_secs_f64();
    if wall >= 1. {
        eprintln!("[menu movie] decoded {} in {wall:.2} s ({:.1} per s)", decoded - trace.1, (decoded - trace.1) as f64 / wall);
        *trace = (now, decoded);
    }
}

/// Where the player's game folder may be, for its movie archives: `BFE_GAME_DIR`, the folder the player
/// picked, the folder this content was prepared from (the desktop record, then the content's own record),
/// then every copy of the game this computer has (Steam, GOG, a games folder), as first-run setup finds
/// them: content imported or named with `--content-dir` has no record of a game folder.
fn movie_game_candidates(content_dir: &Path, settings: &AppSettingsStore) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::env::var_os("BFE_GAME_DIR").map(PathBuf::from).into_iter().collect();
    candidates.extend(settings.desktop.game_dir.as_ref().map(PathBuf::from));
    candidates.extend(
        settings.desktop.preparations.iter()
            .filter(|(dir, _)| Path::new(dir.as_str()) == content_dir)
            .map(|(_, record)| PathBuf::from(&record.game_dir)),
    );
    candidates.extend(
        bfe_desktop::prepare::read_prepare_state(Some(content_dir)).and_then(|state| state.game).map(PathBuf::from),
    );
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let home = env.get("HOME").or_else(|| env.get("USERPROFILE")).map(PathBuf::from);
    let installs = bfe_desktop::discover::find_game_installs(&bfe_desktop::discover::FindGameOptions {
        platform: super::settings::current_platform_str().to_string(),
        home,
        env,
        extra: Vec::new(),
    });
    candidates.extend(installs.into_iter().map(|install| install.dir));
    candidates
}

/// The 2005 game's menu movies: its archives, named by the list its preparation wrote
/// (`swbf2/.content/movies/manifest.json`). Empty when the 2005 game is not here or that list is
/// not prepared yet (the menu then plays the 2004 game's movies, as before).
fn open_movies_2005(content_dir: &Path, settings: &AppSettingsStore) -> bfe_shell::movies::MovieLibrary {
    let family = bfe_family::GameFamily::Swbf2;
    let listed = bfe_content::layout::family_dir(content_dir, family).join("movies/manifest.json");
    if !listed.is_file() {
        return Default::default();
    }
    let library = bfe_shell::movies::MovieLibrary::open(
        family,
        Some(content_dir),
        &movie_game_candidates_for(content_dir, family, settings),
    );
    match library.game_dir() {
        Some(game) => eprintln!("Movies: 2005 menu movies: {} in {}", library.backdrop().len(), game.display()),
        None => eprintln!("Movies: the 2005 game's movie archives were not found; the menus play the 2004 movies"),
    }
    library
}

/// The movie search for `family`: the 2004 game's is [`movie_game_candidates`] itself.
fn movie_game_candidates_for(
    content_dir: &Path,
    family: bfe_family::GameFamily,
    settings: &AppSettingsStore,
) -> Vec<PathBuf> {
    match family {
        bfe_family::GameFamily::Swbf1 => movie_game_candidates(content_dir, settings),
        bfe_family::GameFamily::Swbf2 => movie_game_candidates_2005(
            content_dir,
            settings,
            std::env::var_os("BFE_GAME_DIR"),
            std::env::var_os("BFE_FAMILY"),
            || {
                let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
                let home = env.get("HOME").or_else(|| env.get("USERPROFILE")).map(PathBuf::from);
                bfe_desktop::discover::find_game_installs_for(
                    &bfe_desktop::discover::FindGameOptions {
                        platform: super::settings::current_platform_str().to_string(),
                        home,
                        env,
                        extra: Vec::new(),
                    },
                    family,
                )
            },
        ),
    }
}

/// The 2005 game's candidates: `BFE_GAME_DIR` unless `BFE_FAMILY` names the other game, then the 2005
/// settings, records and copies.
fn movie_game_candidates_2005(
    content_dir: &Path,
    settings: &AppSettingsStore,
    env_game_dir: Option<std::ffi::OsString>,
    env_family: Option<std::ffi::OsString>,
    installs: impl FnOnce() -> Vec<bfe_desktop::discover::GameInstall>,
) -> Vec<PathBuf> {
    let family = bfe_family::GameFamily::Swbf2;
    let named = env_family
        .as_deref()
        .and_then(std::ffi::OsStr::to_str)
        .and_then(bfe_family::GameFamily::parse);
    let mut candidates: Vec<PathBuf> = if named.is_none_or(|named| named == family) {
        env_game_dir.map(PathBuf::from).into_iter().collect()
    } else {
        Vec::new()
    };
    candidates.extend(settings.desktop.game_dir_for(family).map(PathBuf::from));
    candidates.extend(
        settings
            .desktop
            .preparations_for(family)
            .into_iter()
            .filter(|(dir, _)| Path::new(dir.as_str()) == content_dir)
            .map(|(_, record)| PathBuf::from(record.game_dir)),
    );
    candidates.extend(
        bfe_desktop::prepare::read_prepare_state_for(Some(content_dir), family)
            .and_then(|state| state.game)
            .map(PathBuf::from),
    );
    candidates.extend(installs().into_iter().map(|install| install.dir));
    candidates
}

fn planet_overlay(kind: LoadingScreenKind, planet: &str, word: &str) -> Option<(String, String)> {
    (kind == LoadingScreenKind::PlanetZoom).then(|| (planet.to_owned(), word.to_owned()))
}

/// Lives until its content, font set or loading sequence is retired.
enum LoadingTexture {
    Gl(glow::Texture),
    Native(u32),
}

#[derive(Clone)]
struct ModStatus {
    credits: Vec<String>,
    classic_only: bool,
    outdated: Vec<String>,
    left_out: Vec<String>,
    /// Playable mods with map or soldier fixes waiting.
    to_update: Vec<String>,
}

impl ModStatus {
    /// `files`: whether to go through every prepared file for the mods battles leave out.
    fn read(data: &ShellData, mods_dir: &Path, profile: Option<&str>, files: bool) -> Self {
        let records = bfe_desktop::mods::scan_installed_records(mods_dir).unwrap_or_default();
        let state = bfe_desktop::mods::read_mod_state(mods_dir).unwrap_or_default();
        let active = state.for_profile(profile);
        let classic_only = !records.is_empty() && active.classic_only;
        let prepared = |family| data.maps.iter().any(|m| m.family == family);
        let prepared = [prepared(bfe_family::GameFamily::Swbf1), prepared(bfe_family::GameFamily::Swbf2)];
        let (mut outdated, mut left_out, mut to_update) = (Vec::new(), Vec::new(), Vec::new());
        for r in records.iter().filter(|r| !active.classic_only && active.enabled.contains(&r.id)) {
            if !prepared[usize::from(r.game == bfe_family::GameFamily::Swbf2)] {
                continue;
            }
            let name = || if r.name.trim().is_empty() { r.id.clone() } else { r.name.clone() };
            if r.needs_swbf2_refresh() {
                outdated.push(name());
            } else if files && bfe_desktop::mods::is_left_out(r, mods_dir) {
                left_out.push(name());
            } else if r.gameplay_outdated(mods_dir) {
                to_update.push(name());
            }
        }
        let credits = records
            .iter()
            .map(|r| {
                let by = super::mods_manager::byline(&r.authors);
                if by.is_empty() { r.name.clone() } else { format!("{}, {by}", r.name) }
            })
            .collect();
        Self { credits, classic_only, outdated, left_out, to_update }
    }
}

/// Queue the warning behind the updater or any other open dialog. Returning
/// from Mods without changing anything should not prompt the player again.
#[derive(Default)]
struct ModRefreshNotice {
    /// The outdated mods, the ones battles leave out, then the ones that only gain from it.
    affected: [Vec<String>; 3],
    pending: Option<String>,
}

impl ModRefreshNotice {
    /// `outdated`: 2005 mods of another generation. `left_out`: mods of either game that are not ready.
    /// `to_update`: playable mods with map or soldier fixes waiting.
    fn update(&mut self, outdated: Vec<String>, left_out: Vec<String>, to_update: Vec<String>) {
        let affected = [outdated, left_out, to_update];
        if affected == self.affected {
            return;
        }
        self.affected = affected;
        // Mod names are supplied by the package. Keep the notice short enough for a small window.
        let short = |name: &String| {
            let mut name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some((end, _)) = name.char_indices().nth(32) {
                name.truncate(end);
                name.push_str("...");
            }
            name
        };
        let told = |mods: &[String]| match mods {
            [] => None,
            [one] => Some((short(one), true)),
            [one, two] => Some((say!("{first} and {second}", first = short(one), second = short(two)), false)),
            [one, two, more @ ..] => Some((counted!(
                "{first}, {second} and {n} other mods", "{first}, {second} and one other mod",
                more.len(), first = short(one), second = short(two)
            ), false)),
        };
        let outdated = told(&self.affected[0]).map(|(names, one)| if one {
            say!("Battlefront II plays in Classic mode until {name} is prepared again. Open MODS to prepare it or turn it off.", name = names)
        } else {
            say!("Battlefront II plays in Classic mode until {names} are prepared again. Open MODS to prepare them or turn them off.", names)
        });
        let left_out = told(&self.affected[1])
            .map(|(names, one)| if one {
                say!("{name} is not ready and left out of battles. Open MODS to prepare it.", name = names)
            } else {
                say!("{names} are not ready and left out of battles. Open MODS to prepare them.", names)
            });
        let to_update = told(&self.affected[2])
            .map(|(names, one)| if one {
                say!("This version updates maps or soldiers in {name}. Open MODS to prepare it again.", name = names)
            } else {
                say!("This version updates maps or soldiers in {names}. Open MODS to prepare them again.", names)
            });
        let lines: Vec<String> = outdated.into_iter().chain(left_out).chain(to_update).collect();
        self.pending = (!lines.is_empty()).then(|| bfe_render::hud_model2::message::sentences(&lines));
    }
}

/// How long the loader waits for the mods before the menus open without them: enough for most.
/// The menus take a larger mod's maps and texts once they are read.
const MODS_WAIT: Duration = Duration::from_secs(3);

/// What the menus show with the player's mods on.
struct ModMenus {
    data: ShellData,
    status: ModStatus,
    /// The roots each game's menus are read from (the 2004 game's first), with their holds.
    roots: Option<[PathBuf; 2]>,
    holds: Vec<bfe_content::mods::OverlayHold>,
}

impl ModMenus {
    /// Goes through every prepared file of the mods that are on and puts together the roots the
    /// menus read: minutes with a large mod on a slow disk, so never on the drawing thread.
    fn read(content_dir: Option<&Path>, listed: ShellData, mods_dir: &Path, profile: Option<&str>) -> Self {
        let (mut data, roots, holds) = if let Some(dir) = content_dir {
            let (first, second, holds) = shell_roots(mods_dir, dir, profile);
            let family = bfe_content::layout::family_dir(&first, GameFamily::Swbf1);
            (load_shell_data_from_roots(dir, &family, &second), Some([first, second]), holds)
        } else {
            let mut data = listed;
            data.maps.retain(|m| m.mod_id.is_none());
            (data, None, Vec::new())
        };
        // Enabled mods' maps, eras, and modes join the list under their mods' names (docs/mods-internals.md).
        bfe_shell::data::add_mod_maps(&mut data, mods_dir, profile);
        let status = ModStatus::read(&data, mods_dir, profile, true);
        Self { data, status, roots, holds }
    }
}

struct MapRefresh {
    generation: u32,
    work: Arc<ModWork>,
    rx: mpsc::Receiver<ModMenus>,
}

/// The window is the only place that starts a reader. A reader keeps a
/// reference until its last file is closed, even if Back dropped its receiver.
#[derive(Default)]
struct ModMaps {
    reader: Arc<()>,
    generation: u32,
    active: Option<MapRefresh>,
    /// Read, and to be shown when the menus next load.
    ready: Option<ModMenus>,
    /// When the loader began to wait for the mods.
    waited: Option<Instant>,
    /// The menus loaded without the mods' fonts, pictures and sounds, which came too late.
    plain: bool,
    changed: bool,
    dirty: bool,
    failed: bool,
    dropped: Option<PathBuf>,
    /// The maps the enabled mods remade, compared off the window thread once for each list.
    remade: Option<(u32, mpsc::Receiver<RemadeMaps>)>,
    remade_done: bool,
}

type RemadeMaps = std::collections::BTreeMap<String, Vec<String>>;

/// The game's maps each enabled mod remade for its own missions, by map id with the mods' names.
fn remade_maps(content: &Path, mods_dir: &Path, profile: Option<&str>) -> RemadeMaps {
    let mut remade = RemadeMaps::new();
    let options = bfe_content::mods::chosen_options(mods_dir, profile);
    for (record, prepared) in bfe_content::mods::enabled_prepared_dirs(mods_dir, GameFamily::Swbf2, profile) {
        for map in bfe_content::mods::own_worlds(content, &record, &prepared, options.get(&record.id)) {
            remade.entry(map).or_default().push(record.name.clone());
        }
    }
    remade
}

/// Describe only missions offered in this picker. Instant Action and Host Server
/// can offer different battles on the same map.
pub(super) fn map_note(app: &ShellApp, map: Option<&bfe_shell::screens::picker::PickMap>) -> Option<String> {
    let map = map.filter(|m| m.family == GameFamily::Swbf2)?;
    let mut notes = Vec::new();
    let gaps = &app.data.later_texts.missing_features;
    if !gaps.is_empty() {
        let mut groups = BTreeMap::new();
        for mode in &map.modes {
            for era in &mode.playable {
                let id = bfe_content::mods::mission_id(&map.id, era, &mode.code);
                if let Some((name, features)) = gaps.get(&id) {
                    let label = map.eras.iter().find(|(code, _)| code == era).map_or(era, |(_, label)| label);
                    groups.entry((name, features)).or_insert_with(Vec::new).push(format!("{} ({label})", mode.label));
                }
            }
        }
        for ((name, features), missions) in groups {
            let words = super::text_language::caption("Some features may not work in {missions} from {mod}. This version does not support {features}.");
            // Fill from the end so braces in a mod or mission name stay literal.
            notes.push(words.replacen("{features}", features, 1).replacen("{mod}", name, 1).replacen("{missions}", &missions.join(", "), 1));
        }
    }
    if let Some(mods) = app.remade_maps.get(&map.id) {
        let words = super::text_language::caption("Missions from {mod} use a separate version of this map. The original missions use the original map.");
        notes.push(words.replace("{mod}", &mods.join(", ")));
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

fn local_host(mp: &MultiplayerLaunch) -> bool {
    matches!(mp.server_id.as_str(), "local-host" | "host:local")
}

fn pending_join(app: &ShellApp) -> bool {
    matches!(&app.pending_action, Some(ShellAction::LaunchMultiplayer(mp)) if !local_host(mp))
}

/// Holding the key that submitted the password must not activate Back.
pub(super) fn ignore_join_repeat(app: &ShellApp, repeat: bool) -> bool {
    repeat && pending_join(app)
}

/// Direct Connection takes one press of Enter (or Space, on a button) as one answer. Held on,
/// the press that opened the dialog or closed its message must not connect as well.
pub(super) fn ignore_direct_repeat(app: &ShellApp, key: &str, repeat: bool) -> bool {
    repeat
        && app.stack.last() == Some(&ScreenId::DirectConnect)
        && (key == "Enter" || key == " " && app.direct_field > 1)
}

impl ModMaps {
    /// What is being read no longer counts: it stops at its next file, and the list is read anew.
    fn invalidate(&mut self) {
        if let Some(active) = &self.active {
            active.work.stop();
        }
        self.ready = None;
        self.generation = self.generation.wrapping_add(1);
        self.dirty = true;
        self.failed = false;
        self.remade_done = false;
    }

    /// Collects the comparison [`Self::start_remade`] started, once it is done. MODS waits for it,
    /// since it reads the mods' files. A battle need not.
    fn take_remade(&mut self) -> Option<RemadeMaps> {
        let (generation, rx) = self.remade.as_ref()?;
        let result = rx.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return None;
        }
        let current = *generation == self.generation;
        self.remade = None;
        self.remade_done = current;
        result.ok().filter(|_| current)
    }

    /// Starts comparing the maps the enabled mods remade, once for each list.
    fn start_remade(&mut self, content: Option<&Path>, mods_dir: PathBuf, profile: Option<&str>) {
        if self.remade.is_some() || std::mem::replace(&mut self.remade_done, true) {
            return;
        }
        let Some(content) = content.map(Path::to_path_buf) else { return };
        let profile = profile.map(str::to_owned);
        let (tx, rx) = mpsc::channel();
        let worker = thread::Builder::new().name("bfe-remade-maps".into()).spawn(move || {
            let _ = tx.send(remade_maps(&content, &mods_dir, profile.as_deref()));
        });
        match worker {
            Ok(_) => self.remade = Some((self.generation, rx)),
            Err(error) => eprintln!("Cannot compare mod maps: {error}"),
        }
    }

    /// Makes way for what needs the mods folder now. The list is read once that is through.
    fn pause(&mut self) {
        if self.active.as_ref().is_some_and(|active| !active.work.is_stopped()) {
            self.invalidate();
        }
    }

    fn start(&mut self, content_dir: Option<PathBuf>, listed: ShellData, mods_dir: PathBuf, profile: Option<String>) {
        self.dirty = false;
        let (tx, rx) = mpsc::channel();
        let work = Arc::new(ModWork::default());
        let (watch, reader) = (Arc::clone(&work), Arc::clone(&self.reader));
        let began = Instant::now();
        let worker = thread::Builder::new().name("bfe-mod-maps".into()).spawn(move || {
            let read = watched(&watch, || ModMenus::read(content_dir.as_deref(), listed, &mods_dir, profile.as_deref()));
            drop(reader);
            let done = if watch.is_stopped() { "stopped" } else { "read" };
            eprintln!("mods: {done} for the menus after {:.1} s, {} files", began.elapsed().as_secs_f32(), watch.files());
            let _ = tx.send(read);
            // Starts that were ended early can have left a great many files, which nobody waits for.
            trim_overlay_cache(&mods_dir, std::time::SystemTime::now());
        });
        if let Err(error) = worker {
            eprintln!("Cannot refresh mod maps: {error}");
        }
        self.active = Some(MapRefresh { generation: self.generation, work, rx });
    }

    /// Whether the menus wait no longer: the mods are read, or have taken [`MODS_WAIT`].
    fn menus_can_load(&mut self) -> bool {
        if self.ready.is_some() {
            return true;
        }
        let since = *self.waited.get_or_insert_with(Instant::now);
        self.ready = self.take_update();
        let ready = self.active.is_none() || since.elapsed() >= MODS_WAIT;
        if ready {
            self.waited = None;
        }
        ready
    }

    /// Whether a removal or a check of the Mods screen still has the mods folder.
    fn held_elsewhere(&self) -> bool {
        Arc::strong_count(&self.reader) > 1 + usize::from(self.active.is_some())
    }

    fn busy(&self) -> bool {
        self.active.is_some() || Arc::strong_count(&self.reader) > 1
    }

    fn status(&self) -> Option<&'static str> {
        if self.failed {
            Some("Could not update maps. Open Mods and go back to retry.")
        } else if self.dirty || self.active.is_some() {
            Some("Updating the map list...")
        } else if self.busy() {
            Some("Checking installed mods...")
        } else {
            None
        }
    }

    fn blocks_launch(&self, action: &ShellAction) -> bool {
        let needs_list = match action {
            ShellAction::LaunchBattle(_) => true,
            ShellAction::LaunchMultiplayer(mp) => local_host(mp),
            _ => false,
        };
        needs_list && self.status().is_some()
    }

    /// Leave the original join (including its password) on the shell until
    /// the reader finishes. The server supplies its own list of maps.
    fn take_action(&self, app: &mut ShellApp) -> Option<ShellAction> {
        if pending_join(app) && self.busy() {
            return None;
        }
        app.take_action()
    }

    fn take_update(&mut self) -> Option<ModMenus> {
        let active = self.active.as_ref()?;
        let result = active.rx.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return None;
        }
        let current = active.generation == self.generation;
        self.active = None;
        if !current {
            return None;
        }
        self.failed = result.is_err();
        result.ok()
    }
}

pub struct ShellHost {
    /// The shared wgpu device and canvas when the window uses the native renderer.
    pub(super) native_menu: Option<std::rc::Rc<crate::graphics::Context>>,
    native_images: Option<crate::graphics::menu_backdrop::LoadingImages>,
    pub(super) replay_browser: Option<super::replay_browser::Browser>,
    /// The mod manager while MODS is open (made when the screen opens, dropped when it closes).
    pub(super) mods: Option<super::mods_manager::ModsManager>,
    /// Installed mods at a glance (how many, Classic only), read when content loads and when
    /// the manager closes, so no screen reads the disk per frame.
    pub(super) mod_status: (usize, bool),
    mod_refresh: ModRefreshNotice,
    mod_maps: ModMaps,
    /// The map a battle is loading, for its mod's credit on the loading screen.
    pub(super) loading_map: Option<String>,
    /// Said once per server on its loading screen: the player's mods turned off for the session.
    pub(super) session_note: Option<String>,
    /// The optional gameplay rules of the online battle being loaded.
    pub(super) loading_rules: bfe_online::gameplay_rules::Rules,
    /// The sit-out screen's panel while a battle is sat out (`SitOut::panel`), drawn over the
    /// loading screen behind it.
    pub(super) sit_out: Option<crate::online::sitout::Panel>,
    told_mods_off: std::collections::BTreeSet<String>,
    /// The front end's movies for 2004 (`swbf1`), in the player's own game archives.
    pub(super) movie_library: bfe_shell::movies::MovieLibrary,
    pub(super) pictures_changed: bool,
    /// The 2005 game's menu movies (`swbf2`), once its preparation has listed them: the backdrop's
    /// sides follow which of the two games have movies (`page_backdrop::plan`).
    movie_library_2005: bfe_shell::movies::MovieLibrary,
    pub movies: bfe_shell::movies::MoviePlayer,
    right_movies: bfe_shell::movies::MoviePlayer,
    backdrop: super::page_backdrop::PageBackdrop,
    right_texture: bfe_shell::movie_gpu::MovieTexture,
    right_handle: u32,
    pub preview_movies: bfe_shell::movies::MoviePlayer,
    /// The menu movies are stopped while a battle loads and plays (`suspend_movies`).
    movies_suspended: bool,
    /// The screen the side movies last saw: a new one tries a side whose movies failed again.
    backdrop_screen: Option<ScreenId>,
    movie_clock: std::time::Instant,
    /// Moves between menu screens (bfe_shell::transition), timed by wall time from `motion_epoch`.
    pub motion: bfe_shell::transition::ScreenMotion,
    pub motion_epoch: std::time::Instant,
    /// The screen the last move left or arrived at, to tell the next move's direction.
    pub motion_shown: Option<ScreenId>,
    /// A forward move began: its whoosh goes out with this frame's sounds.
    pub motion_whoosh: bool,
    /// Milliseconds of this frame's shell step and of the last frame's presentation (the menu move trace).
    pub frame_parts: [f32; 2],
    /// How far the blur behind an open popup has come up (0 to 1).
    pub modal_blur: f32,
    /// The option pages' panel blur has run once (its first use costs a software renderer a frame).
    blur_warmed: bool,
    /// Last options panel rectangle so the backdrop blur fades out cleanly with the leaving panel.
    last_options_panel_rect: Option<[f64; 4]>,
    movie_trace: (std::time::Instant, u64),
    movie_texture: bfe_shell::movie_gpu::MovieTexture,
    pub preview_texture: bfe_shell::movie_gpu::MovieTexture,
    /// Offscreen RGBA8 + Depth/Stencil framebuffer target.
    pub canvas: Canvas,
    /// `bfe-render` GL core owning compiled shader programs and textures.
    pub core: Core<glow::Context, Ranges>,
    /// 2D/3D-anchored HUD/interface quad pass (`post-hud/hud`).
    pub hud: HudPass<glow::Context>,
    /// CPU-side quad batch: the client backdrop (`Page::draw`) or the loading screen (`draw_loading`).
    pub batch: Batch,
    /// Bitmap fonts (`large`, `medium`, `small`, `tiny`) for `bfe-shell`.
    pub fonts: ShellFonts,
    /// Uploaded texture handles and map-loading zoom stages for `bfe-shell`.
    pub textures: ShellTextures,
    /// Viewport and texture handle table for `bfe-interface`.
    pub interface_surface: InterfaceSurfaceState,
    /// Stateful `bfe-interface` controller driving `OPTIONS` and its 4 sub-pages (`GAME`, `VIDEO`, `AUDIO`, `CONTROLS`).
    pub options_ctrl: OptionsController,
    /// The front-end options context set aside while the same controller serves an option page opened
    /// over a paused battle (`open_battle_options` / `close_battle_options`).
    front_end_options: Option<OptionsContext>,
    /// The speaker test the battle's AUDIO DETAILS asked for (`left`, `right`, `all`, `around`), for the window to play.
    pub(super) speaker_request: Option<String>,
    /// The active adapter name for the GPU note under QUALITY PRESET.
    gpu_renderer: String,
    /// Front-end shell state machine (`Gate`, `Main`, `Singleplayer`, `InstantAction`, `Profile`, `Multiplayer`, `HostDialog`).
    pub app: ShellApp,
    pub page: bfe_shell::page::Page,
    pub steam_offer: SteamOfferState,
    /// The main menu's update line under the version line (app/updates.rs): empty, or what the
    /// updater does ("DOWNLOADING PREVIEW 396: 12 OF 31 MB").
    pub update_line: String,
    /// Grouped release headlines displayed on Options > UPDATES (title, NEW and BUG FIXES).
    pub(super) updates_notes: Option<(String, bfe_desktop::update::service::ReleaseNotes)>,
    /// Pending vertical scroll request for a release-notes popup (`Some(0.0)` resets to top).
    pub(super) popup_scroll_delta: Option<f32>,
    /// Pending vertical scroll request for Options > UPDATES (`Some(0.0)` resets to top).
    pub(super) options_scroll_delta: Option<f32>,
    /// Mirrored from `OptionsModel`: whether the Options > UPDATES panel has more content below.
    pub(super) options_can_scroll_down: bool,
    /// The open option page's panel (left, top, right, bottom in logical pixels), as `OptionsModel` lays it out.
    pub(super) options_panel: Option<[f64; 4]>,
    /// Mirrored from `OptionsModel`: whether the Options > UPDATES panel is scrolled into notes.
    pub(super) options_scrolled_into_notes: bool,
    /// An Options > UPDATES request for the window app ("updates", "update-check" ...).
    pub update_request: Option<String>,
    /// The choice the player confirmed on the Video page. A later change cancels it.
    pub(super) renderer_restart: Option<String>,
    blur: super::page_blur::PageBlur,
    /// Last rendered menu target, used to recognize a double click.
    last_page_click: Option<(bfe_shell::page::Hit, Instant)>,
    /// Non-blocking LAN and Internet server browser service.
    pub browser: LiveServerBrowser,
    /// Animated planet zoom and stage crossfade timeline for loading screens.
    pub loading_timeline: LoadingTimeline,
    battle_loading_kind: LoadingScreenKind,
    map_load: Option<map_load::MapLoad>,
    pending_load: Option<map_load::Pending>,
    /// Uppercase planet title displayed on the loading screen (e.g. `"NABOO"`).
    pub loading_planet: String,
    /// Localized status text displayed on the loading screen (e.g. `"LOADING"`).
    pub loading_text: String,
    /// Elapsed seconds within the current loading timeline animation.
    pub loading_time: f64,
    pub loading_frames: u64,
    pub loading_peak_ms: f64,
    pub(super) loading_overlay: Option<(String, String)>,
    /// The interface overlay writes the planet screen's name and word (no bitmap lettering).
    pub(super) loading_vector: bool,
    /// The loading word's painted width as the overlay measured it, in 2005 frame units.
    pub(super) loading_word_width: f32,
    loading_art: loading_art::LoadingArt,
    battle_loading_started: Instant,
    // The map whose loading pictures are in `textures.loading_stages`, and
    // their textures, one map at a time (four 1024-pixel images).
    stage_map: Option<(String, Vec<LoadingTexture>)>,
    // The frame of the map's flyover its loading screen ends on, while it is decoded.
    level_view: Option<std::sync::mpsc::Receiver<bfe_shell::movies::Still>>,
    // The current menu theme's full-window pattern (`page.patterns`).
    pattern: Option<glow::Texture>,
    // Loading pictures and font pages retire when other content replaces them.
    content_textures: Vec<LoadingTexture>,
    content_fonts: Vec<LoadingTexture>,
    /// The holds on the composed roots the shell reads its menus, music and pictures from (of each
    /// game; none for the library), kept while they are the shell's: no trim or prune takes them.
    shell_roots: Vec<bfe_content::mods::OverlayHold>,
    /// The same for the map list, which is read again when the mods change.
    list_roots: Vec<bfe_content::mods::OverlayHold>,
    /// Path to the prepared content directory once loaded.
    pub content_dir: Option<PathBuf>,
    controls_content_root: Option<PathBuf>,
    /// Current viewport dimensions `[width, height]` in physical pixels.
    pub size: [i32; 2],
    /// Compositor logical pixels used by menu geometry and pointer hit regions.
    pub layout_size: [i32; 2],
    /// Count of frames rendered by `ShellHost`.
    pub frames: u64,
}

/// A server being joined, as the browser lists it or its `/info` answers.
struct JoinServer {
    key: String,
    name: String,
    family: bfe_family::GameFamily,
    mods: Vec<bfe_online::ServerModInfo>,
    allow_client_mods: bool,
    /// Its battle query, when known.
    battle: Option<String>,
}

/// Restore the shell context when leaving the paused Options screens.
fn finish_battle_options(
    options: &mut OptionsController,
    front_end: &mut Option<OptionsContext>,
    departing: Option<bfe_family::GameFamily>,
) -> bool {
    match departing {
        None if !options.stack.is_empty() => return false,
        Some(family) if !options.context.in_battle || (family == bfe_family::GameFamily::Swbf1
            && options.controls_family() == bfe_family::GameFamily::Swbf1) => return false,
        _ => {}
    }
    if let Some(context) = front_end.take() { options.context = context; }
    options.stack.clear();
    true
}

impl ShellHost {
    /// Desktop and headset windows share the same menu target. Standalone
    /// OpenGL hosts (including the screenshot examples) keep their canvas.
    pub(super) fn use_native_menu(&mut self, context: std::rc::Rc<crate::graphics::Context>, adapter: &str) {
        if let Some(images) = context.loading_images() {
            adapter.clone_into(&mut self.gpu_renderer);
            adapter.clone_into(&mut self.options_ctrl.context.gpu_renderer);
            self.native_images = Some(images);
            self.native_menu = Some(context);
        }
    }

    /// Upload the decoded pixels once, to the active renderer.
    fn loading_picture(
        core: &mut Core<glow::Context, Ranges>,
        native: &mut Option<crate::graphics::menu_backdrop::LoadingImages>,
        size: [u32; 2],
        pixels: &[u8],
    ) -> Result<(u32, LoadingTexture), String> {
        if let Some(images) = native {
            let handle = images.upload(size, pixels)?;
            return Ok((handle, LoadingTexture::Native(handle)));
        }
        let texture = Self::upload_rgba(&core.gl, size[0] as i32, size[1] as i32, pixels)?;
        Ok((core.add_texture(texture), LoadingTexture::Gl(texture)))
    }

    fn retire_pictures(&mut self, made: Vec<LoadingTexture>) {
        for texture in made {
            match texture {
                LoadingTexture::Gl(texture) => unsafe { self.core.gl.delete_texture(texture) },
                LoadingTexture::Native(id) => {
                    if let Some(images) = &mut self.native_images {
                        images.remove(id);
                    }
                }
            }
        }
    }

    /// The graphics driver's name of this computer's adapter, for a fault's log.
    pub(crate) fn gpu_renderer(&self) -> &str {
        &self.gpu_renderer
    }

    /// Initializes the front-end GL pass with a built-in fallback font so the
    /// startup loader can render immediately before `common.json` is loaded.
    pub fn new(
        size: [i32; 2],
        settings: &AppSettingsStore,
        server_target: Option<String>,
        mut make_gl: impl FnMut() -> glow::Context,
    ) -> Result<Self, String> {
        let canvas = Canvas::new(make_gl(), size)?;
        let mut core = Core::new(make_gl(), Ranges::new(make_gl()), 0, 0);
        core.canvas_framebuffer = Some(canvas.framebuffer);
        let mut hud = HudPass::new(&mut core);
        Self::init_hud_pass(&mut core, &mut hud, size)?;

        // Slot 0 = dummy texture, Slot 1 = 1x1 solid white texture (`textures.solid = 1`).
        let dummy_tex = Self::upload_rgba(&core.gl, 1, 1, &[255, 255, 255, 255])?;
        core.add_texture(dummy_tex);
        let solid_tex = Self::upload_rgba(&core.gl, 1, 1, &[255, 255, 255, 255])?;
        core.add_texture(solid_tex);

        // Slot 2 = built-in 5x7 ASCII fallback font texture.
        let (font_rgba, fw, fh, fonts) = build_fallback_ascii_font(2);
        let font_tex = Self::upload_rgba(&core.gl, fw as i32, fh as i32, &font_rgba)?;
        core.add_texture(font_tex);

        let movie_texture = bfe_shell::movie_gpu::MovieTexture::new(make_gl())?;
        let preview_texture = bfe_shell::movie_gpu::MovieTexture::new(make_gl())?;
        let right_texture = bfe_shell::movie_gpu::MovieTexture::new(make_gl())?;
        let movie_handle = core.add_texture(movie_texture.texture);
        let right_handle = core.add_texture(right_texture.texture);
        let preview_handle = core.add_texture(preview_texture.texture);
        let textures = ShellTextures {
            movie: movie_handle,
            movie_preview: preview_handle,
            solid: 1,
            by_name: HashMap::new(),
            loading_stages: Vec::new(),
        };

        // Initialize `bfe-interface` fonts, surface, and `OptionsController` from `settings.interface`.
        let interface_surface = shell_textures_to_interface_surface(&textures, size);
        let gpu_renderer = unsafe { core.gl.get_parameter_string(glow::RENDERER) };
        let mut opt_ctx = OptionsContext::default();
        opt_ctx.has_integrations = true;
        opt_ctx.has_content = true;
        opt_ctx.gpu_renderer = gpu_renderer.clone();
        opt_ctx.surface_height = interface_surface.height;
        opt_ctx.viewport = Some([size[0].max(1) as u32, size[1].max(1) as u32]);
        let options_ctrl = OptionsController::new(settings.interface.clone(), opt_ctx);

        let data = ShellData::default();
        let mut app = ShellApp::new(data, None);
        settings.apply_to_shell_app(&mut app);

        let loading_timeline = LoadingTimeline::new(
            3.5,
            1.2,
            0.5,
            vec![
                Some([0.2, 0.3, 0.25, 0.35]),
                Some([0.3, 0.4, 0.35, 0.45]),
                Some([0.25, 0.35, 0.3, 0.4]),
                None,
            ],
        );

        let browser =
            LiveServerBrowser::new(server_target, settings.player.privacy_notice_accepted);

        let blur = super::page_blur::PageBlur::new(canvas.shared_gl(), size)?;
        core.state.reset();
        let mut host = Self {
            native_menu: None,
            native_images: None,
            replay_browser: None,
            mods: None,
            mod_status: (0, false),
            mod_refresh: ModRefreshNotice::default(),
            mod_maps: ModMaps::default(),
            loading_map: None,
            session_note: None,
            loading_rules: Default::default(),
            sit_out: None,
            told_mods_off: std::collections::BTreeSet::new(),
            movie_library: Default::default(),
            pictures_changed: false,
            movie_library_2005: Default::default(),
            movies: Default::default(),
            right_movies: Default::default(),
            backdrop: Default::default(),
            right_texture,
            right_handle,
            preview_movies: Default::default(),
            movies_suspended: false,
            backdrop_screen: None,
            movie_clock: std::time::Instant::now(),
            motion: Default::default(),
            motion_epoch: std::time::Instant::now(),
            motion_shown: None,
            motion_whoosh: false,
            frame_parts: [0.; 2],
            modal_blur: 0.,
            blur_warmed: false,
            last_options_panel_rect: None,
            movie_trace: (std::time::Instant::now(), 0),
            movie_texture,
            preview_texture,
            blur,
            canvas,
            core,
            hud,
            batch: Batch::new(),
            page: bfe_shell::page::Page::new(Font::default(), Font::default()),
            steam_offer: SteamOfferState::default(),
            update_line: String::new(),
            updates_notes: None,
            popup_scroll_delta: None,
            options_scroll_delta: None,
            options_can_scroll_down: false,
            options_panel: None,
            options_scrolled_into_notes: false,
            update_request: None,
            renderer_restart: None,
            last_page_click: None,
            fonts,
            textures,
            interface_surface,
            options_ctrl,
            front_end_options: None,
            speaker_request: None,
            gpu_renderer,
            app,
            browser,
            loading_timeline,
            map_load: None,
            pending_load: None,
            battle_loading_kind: loading_screen_for(GameFamily::Swbf1),
            loading_planet: "BATTLEFRONT ETERNAL".to_string(),
            loading_text: "PREPARING CONTENT".to_string(),
            loading_time: 0.0,
            loading_frames: 0,
            loading_peak_ms: 0.,
            loading_overlay: None,
            loading_vector: false,
            loading_word_width: 0.,
            loading_art: Default::default(),
            battle_loading_started: Instant::now(),
            stage_map: None,
            level_view: None,
            pattern: None,
            content_textures: Vec::new(),
            content_fonts: Vec::new(),
            shell_roots: Vec::new(),
            list_roots: Vec::new(),
            content_dir: None,
            controls_content_root: None,
            size,
            layout_size: size,
            frames: 0,
        };
        host.initialize_page_graphics()?;
        Ok(host)
    }

    fn initialize_page_graphics(&mut self) -> Result<(), String> {
        let mut page_fonts = Vec::with_capacity(7);
        for bytes in [
            include_bytes!("../../assets/fonts/saira-700.ttf").as_slice(),
            include_bytes!("../../assets/fonts/saira-900.ttf").as_slice(),
            include_bytes!("../../assets/fonts/saira-800.ttf").as_slice(),
            include_bytes!("../../assets/fonts/saira-800-normal.ttf").as_slice(),
            include_bytes!("../../assets/fonts/saira-400.ttf").as_slice(),
            include_bytes!("../../assets/fonts/saira-600.ttf").as_slice(),
            include_bytes!("../../assets/fonts/saira-500.ttf").as_slice(),
        ] {
            let (alpha, mut font) = super::page_font::atlas(bytes)?;
            let texture = Self::upload_page_font(&self.core.gl, &alpha)?;
            let handle = self.core.add_texture(texture);
            for glyph in font.glyphs.values_mut() {
                glyph.page = handle;
            }
            page_fonts.push(font);
        }
        let prose = page_fonts.pop().unwrap();
        let medium = page_fonts.pop().unwrap();
        let regular = page_fonts.pop().unwrap();
        let bold = page_fonts.pop().unwrap();
        let title = page_fonts.pop().unwrap();
        let logo = page_fonts.pop().unwrap();
        self.page = bfe_shell::page::Page::new(page_fonts.pop().unwrap(), logo);
        self.page.title = title;
        self.page.bold = bold;
        self.page.regular = regular;
        self.page.medium = medium;
        self.page.prose = prose;
        // CSS's monospace fallback is supplied by the desktop on both hosts.
        #[cfg(target_os = "linux")]
        let mono = Some(std::path::PathBuf::from(
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ));
        #[cfg(target_os = "windows")]
        let mono = std::env::var_os("WINDIR")
            .map(|root| std::path::PathBuf::from(root).join("Fonts/consola.ttf"));
        #[cfg(target_os = "macos")]
        let mono = Some(std::path::PathBuf::from("/System/Library/Fonts/Menlo.ttc"));
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let mono: Option<std::path::PathBuf> = None;
        if let Some(bytes) = mono.and_then(|p| std::fs::read(p).ok()) {
            if let Ok((alpha, mut font)) = super::page_font::atlas(&bytes) {
                let texture = Self::upload_page_font(&self.core.gl, &alpha)?;
                let handle = self.core.add_texture(texture);
                for glyph in font.glyphs.values_mut() {
                    glyph.page = handle;
                }
                self.page.mono = font;
            }
        }
        let button_w = ((self.layout_size[0] as f64 * 0.30).min(400.) - 16.)
            .round()
            .max(28.) as usize;
        let button_h = (self.layout_size[1] as f64 * 0.056).clamp(38., 56.).round() as usize;
        self.page.button_source = [button_w as f64, button_h as f64];
        for look in 0..3 {
            for selected in [false, true] {
                let rgba = super::page_surfaces::button(button_w, button_h, look, selected);
                let texture =
                    Self::upload_rgba(&self.core.gl, button_w as i32, button_h as i32, &rgba)?;
                self.page.buttons[look * 2 + usize::from(selected)] =
                    self.core.add_texture(texture);
            }
        }

        Ok(())
    }

    /// Whether the menus of `content_dir` can load. The mods are read first, on a thread of their
    /// own; after [`MODS_WAIT`] the menus open without them and take them later
    /// ([`Self::poll_mod_maps`]).
    pub(super) fn mods_ready(&mut self, content_dir: &Path, settings: &AppSettingsStore) -> bool {
        if self.mod_maps.ready.is_none() && self.mod_maps.waited.is_none() {
            self.mod_maps.invalidate();
            self.mod_maps.changed = false;
            // Before the mods' menus are composed from the library's.
            match bfe_desktop::menu_music::restore_menu_music(content_dir) {
                Ok(true) => eprintln!("game content: listed the menu music again, which an earlier preparation had lost"),
                Ok(false) => {}
                Err(error) => eprintln!("game content: the menu music could not be listed again: {error}"),
            }
            // Without a state file there are no enabled mods. Load the library just once.
            if self.mod_maps.active.is_none() && !settings.paths.user_data.join("mods").join(bfe_content::mods::MOD_STATE_FILE).is_file() {
                self.mod_maps.dirty = false;
                return true;
            }
            self.start_mod_maps(Some(content_dir.to_path_buf()), settings);
        }
        self.mod_maps.menus_can_load()
    }

    fn start_mod_maps(&mut self, content_dir: Option<PathBuf>, settings: &AppSettingsStore) {
        let listed = if content_dir.is_none() { self.app.data.clone() } else { ShellData::default() };
        let profile = active_mod_profile(settings).map(str::to_owned);
        self.mod_maps.start(content_dir, listed, settings.paths.user_data.join("mods"), profile);
    }

    /// Loads `common.json` and `shell.json` from `content_dir`, uploading bitmap
    /// fonts, backdrops, map previews, and stage textures, and installing a
    /// [`ShellAudioMixer`] into `audio_router`.
    pub fn load_prepared_content(
        &mut self,
        content_dir: &Path,
        settings: &AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Result<(), String> {
        let mut retired = std::mem::take(&mut self.content_textures);
        retired.extend(self.stage_map.take().into_iter().flat_map(|(_, made)| made));
        self.loading_art.forget_stock();
        let made = std::cell::RefCell::new(Vec::new());
        let mods_dir = settings.paths.user_data.join("mods");
        let profile = active_mod_profile(settings);
        // Read by now, or the menus start as the library alone has them.
        let read = self.mod_maps.ready.take();
        self.mod_maps.plain = read.is_none() && self.mod_maps.status().is_some();
        let (read, status, roots, holds) = match read {
            Some(ModMenus { data, status, roots, holds }) => (Some(data), Some(status), roots, holds),
            None => (None, None, None, Vec::new()),
        };
        let [swbf1_root, swbf2_root] = roots.unwrap_or_else(|| [content_dir.to_path_buf(), content_dir.to_path_buf()]);
        let family_dir = bfe_content::layout::family_dir(
            &swbf1_root,
            bfe_family::GameFamily::Swbf1,
        );
        super::text_language::load_prepared(&bfe_content::layout::family_dir(content_dir, bfe_family::GameFamily::Swbf2));
        let data = read.unwrap_or_else(|| load_shell_data_from_roots(content_dir, &family_dir, &swbf2_root));
        let mut lib = Library::new(&family_dir, false, 4096, 0)?;

        // Deduplicate texture uploads by relative asset URL.
        let mut uploaded_paths: HashMap<String, (u32, u32, u32)> = HashMap::new();
        let (core, native) = (&mut self.core, &mut self.native_images);
        let mut upload_path = |rel_url: &str| -> Option<(u32, u32, u32)> {
            let clean = rel_url.trim_start_matches('/');
            if let Some(&cached) = uploaded_paths.get(clean) {
                return Some(cached);
            }
            let img_idx = lib.load(clean).ok()?;
            let img = &lib.images[img_idx];
            let (handle, tex) =
                Self::loading_picture(core, native, [img.width, img.height], &img.data).ok()?;
            made.borrow_mut().push(tex);
            let entry = (handle, img.width, img.height);
            uploaded_paths.insert(clean.to_string(), entry);
            Some(entry)
        };

        // Upload bitmap font atlas pages and build glyph metrics.
        let mut loaded_fonts = Self::load_fonts(&data, &mut upload_path);
        if Self::sanitize_shell_fonts("shell fonts", &mut loaded_fonts) {
            self.fonts = loaded_fonts;
            let pages = made.borrow_mut().drain(..).collect();
            retired.extend(std::mem::replace(&mut self.content_fonts, pages));
        } else if !data.fonts.is_empty() || !data.pages.is_empty() {
            eprintln!("shell fonts: prepared common.json has no usable bitmap font atlases; keeping fallback font");
            retired.extend(made.borrow_mut().drain(..));
        }

        let mut textures = ShellTextures {
            movie: self.textures.movie,
            movie_preview: self.textures.movie_preview,
            solid: 1,
            by_name: HashMap::new(),
            loading_stages: Vec::new(),
        };

        // Upload all named UI chrome and backdrop textures (`NAMED_TEXTURES`).
        for &name in NAMED_TEXTURES {
            if let Some(url) = data.textures.get(name) {
                if let Some((handle, _, _)) = upload_path(&url) {
                    textures.by_name.insert(name.to_string(), handle);
                }
            }
        }
        // Upload loading screen disk, edge, and LED textures.
        if let Some(disk_url) = &data.load.disk {
            if let Some((handle, _, _)) = upload_path(disk_url) {
                textures
                    .by_name
                    .insert("load_rotating_disk".to_string(), handle);
            }
        }
        if let Some(horz_url) = &data.load.edges.horz {
            if let Some((handle, _, _)) = upload_path(horz_url) {
                textures
                    .by_name
                    .insert("load_edge_horz".to_string(), handle);
            }
        }
        if let Some(vert_url) = &data.load.edges.vert {
            if let Some((handle, _, _)) = upload_path(vert_url) {
                textures
                    .by_name
                    .insert("load_edge_vert".to_string(), handle);
            }
        }
        if let Some(led_url) = data.load.leds.first() {
            if let Some((handle, _, _)) = upload_path(led_url) {
                textures.by_name.insert("load_led_0".to_string(), handle);
            }
        }

        // Upload multi-stage planet zoom textures for the loading screen.
        let load_map = data
            .maps
            .iter()
            .find(|m| m.family == bfe_family::GameFamily::Swbf1 && m.id == "nab2")
            .or_else(|| data.maps.first());
        if let Some(map) = load_map {
            let made = Self::upload_stages(&mut self.core, &mut self.native_images, &mut lib, Some(map), data.load.backdrop.as_deref(), &mut textures);
            self.stage_map = Some((map.id.clone(), made));
        }
        let mut stage_targets = Self::stage_targets(&textures.loading_stages);
        if stage_targets.is_empty() {
            stage_targets = vec![
                Some([0.2, 0.3, 0.25, 0.35]),
                Some([0.3, 0.4, 0.35, 0.45]),
                Some([0.25, 0.35, 0.3, 0.4]),
                None,
            ];
        }
        if let Some(url) = &data.load.disk {
            if let Ok(index) = lib.load(url.trim_start_matches('/')) {
                let image = &lib.images[index];
                for (name, look) in [
                    (
                        "load_rotating_disk_eternal",
                        bfe_shell::loading::LookId::Eternal,
                    ),
                    ("load_rotating_disk_bf2", bfe_shell::loading::LookId::Bf2),
                ] {
                    let mut rgba = image.data.clone();
                    bfe_shell::loading::recolor_disk_rgba(
                        &mut rgba,
                        image.width as usize,
                        image.height as usize,
                        look,
                    );
                    let (handle, texture) = Self::loading_picture(
                        &mut self.core, &mut self.native_images, [image.width, image.height], &rgba,
                    )?;
                    made.borrow_mut().push(texture);
                    textures.by_name.insert(name.into(), handle);
                }
            }
        }
        self.loading_timeline = LoadingTimeline::new(
            data.load.track,
            data.load.zoom,
            data.load.hold,
            stage_targets,
        );
        self.loading_planet = load_map
            .map(|m| loading_planet_name(m, &data.strings))
            .unwrap_or_else(|| "NABOO".to_string());
        self.loading_text = data
            .strings
            .get(&data.load.text)
            .cloned()
            .unwrap_or_else(|| "LOADING".to_string());
        self.textures = textures;

        // Rebuild `bfe-interface` fonts, surface, and `OptionsController` with loaded localization strings.
        self.interface_surface = shell_textures_to_interface_surface(&self.textures, self.layout_size);
        let mut opt_ctx = OptionsContext::default();
        opt_ctx.has_integrations = true;
        opt_ctx.has_content = true;
        opt_ctx.can_restart_renderer = self.options_ctrl.context.can_restart_renderer;
        opt_ctx.gpu_renderer = self.gpu_renderer.clone();
        if data.maps.iter().any(|map| map.family == bfe_family::GameFamily::Swbf1) {
            opt_ctx.swbf1_voice_languages = Some(prepared_voice_languages(&family_dir, ["en", "de", "fr", "it", "es"]));
        }
        if bfe_family::GameFamily::Swbf2.is_available() {
            opt_ctx.swbf2_control_strings = super::control_strings::load(&swbf2_root);
            self.controls_content_root = Some(swbf2_root.clone());
            if data.maps.iter().any(|map| map.family == bfe_family::GameFamily::Swbf2) {
                let dir = bfe_content::layout::family_dir(&swbf2_root, bfe_family::GameFamily::Swbf2);
                opt_ctx.swbf2_voice_languages = Some(prepared_voice_languages(&dir, ["de", "fr"]));
            }
        }
        opt_ctx.strings = data
            .strings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        opt_ctx.surface_height = self.interface_surface.height;
        opt_ctx.viewport = Some(self.size.map(|v| v.max(1) as u32));
        self.options_ctrl = OptionsController::new(settings.interface.clone(), opt_ctx);

        // The release's own version (PREVIEW N on the version line); a source
        // build has none and the line says DEVELOPMENT BUILD.
        let release = super::cli::release_version();
        let about = AboutInfo::from_content_dir(&family_dir, release.as_deref());
        let mut app = ShellApp::new(data.clone(), Some(&about));
        app.mod_maps_pending = self.mod_maps.status().is_some();
        // A late reload of the same menus keeps the comparison that already finished.
        if self.mod_maps.remade_done {
            app.remade_maps = std::mem::take(&mut self.app.remade_maps);
        }
        settings.apply_to_shell_app(&mut app);
        // A game never chosen is not mentioned on the version line.
        app.set_added_games([bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2]
            .map(|family| settings.desktop.game_dir_for(family).is_some()));

        // Start front-end shell audio mixer and queue initial transition cues.
        let mut shell_audio = ShellAudioMixer::new(&data, Some(&family_dir));
        shell_audio.start_background_preload();
        shell_audio.set_volumes(
            app.settings.master_volume,
            app.settings.music_volume,
            app.settings.interface_volume,
        );
        for snd in app.drain_sounds() {
            shell_audio.play(snd);
        }
        let media = app.drain_media_events();
        shell_audio.apply_media_events(&media, &data);
        audio_router.set_shell(Some(shell_audio));

        // PageTheme's MovieBackdrop is independent of SCREEN_MEDIA. Its two
        // side sequences keep playing when Multiplayer has no screen movie.
        self.movie_library = bfe_shell::movies::MovieLibrary::open(
            bfe_family::GameFamily::Swbf1,
            Some(content_dir),
            &movie_game_candidates_for(content_dir, bfe_family::GameFamily::Swbf1, settings),
        );
        match self.movie_library.game_dir() {
            Some(game) => eprintln!("Movies: {} archives in {}", self.movie_library.archive_count(), game.display()),
            None => eprintln!("Movies: no game folder with Movies/shell.mvs found; the menus play without movies"),
        }
        bfe_shell::data::prefer_clear_pictures(&mut app.data, &self.movie_library);
        self.pictures_changed = true;
        self.movie_library_2005 = open_movies_2005(content_dir, settings);
        self.backdrop.start(
            [&self.movie_library, &self.movie_library_2005],
            &mut self.movies,
            &mut self.right_movies,
        );
        self.movie_clock = std::time::Instant::now();
        self.app = app;
        let status = status.unwrap_or_else(|| ModStatus::read(&self.app.data, &mods_dir, profile, false));
        self.apply_mod_status(status);
        self.content_dir = Some(content_dir.to_path_buf());
        self.frames = 0;
        self.content_textures = made.into_inner();
        // The roots just read are the shell's now; those of the content they replace go.
        self.shell_roots = holds;
        self.list_roots.clear();
        self.retire_pictures(retired);
        Ok(())
    }

    /// Returns `true` when the active screen is `OPTIONS` (or one of its sub-pages)
    /// and should be rendered and driven by `bfe-interface`'s [`OptionsController`].
    ///
    /// Returns `false` when a modal popup (`self.app.popup.is_some()`) or profile
    /// text-entry box (`self.app.profile.editing`) is active so modal popups retain focus.
    pub fn is_interface_options_active(&self) -> bool {
        self.app.popup.is_none()
            && !self.app.profile.editing
            && matches!(
                self.app.current_screen(),
                ScreenId::Options | ScreenId::OptionsPage(_)
            )
    }

    /// Synchronizes [`Self::options_ctrl`] with `self.app.current_screen()` and `settings`.
    ///
    /// Ensures `self.options_ctrl.stack` is populated with the root `"options"` screen
    /// when `ScreenId::Options` is active, or pushes the matching `bfe-interface` sub-page
    /// (`"game"`, `"video"`, `"audio"`, `"controls"`) when `ScreenId::OptionsPage(_)` is active.
    pub(super) fn sync_options_controller(&mut self, settings: &AppSettingsStore) {
        if self.options_ctrl.stack.is_empty() {
            let mut ctx = self.options_ctrl.context.clone();
            ctx.surface_height = self.interface_surface.height;
            ctx.viewport = Some(self.size.map(|v| v.max(1) as u32));
            self.options_ctrl = OptionsController::new(settings.interface.clone(), ctx);
        }
        if let ScreenId::OptionsPage(page) = self.app.current_screen() {
            let target_id = match page {
                OptionsPageId::Game => "options-game",
                OptionsPageId::Video => "options-video",
                OptionsPageId::Audio => "options-audio",
                OptionsPageId::Controls => "options-controls",
            };
            let current_top = self
                .options_ctrl
                .stack
                .top()
                .map(|s| s.id.as_str())
                .unwrap_or("");
            if current_top == "options" {
                let page_key = match page {
                    OptionsPageId::Game => "game",
                    OptionsPageId::Video => "video",
                    OptionsPageId::Audio => "audio",
                    OptionsPageId::Controls => "controls",
                };
                self.options_ctrl.open_page(page_key);
                self.options_ctrl.stack.sounds.drain();
            } else if current_top != target_id && !current_top.starts_with("popup") {
                self.options_ctrl.refresh_active_screen();
            }
        }
    }

    /// Opens option page `page` (`"game"`, `"video"`, `"audio"`, `"controls"`) over a paused battle, as the
    /// pause menu's OPTIONS does (`optionsMenu({ inBattle: true, viewpoint })`).
    ///
    /// The controller is rebuilt from the live settings with `in_battle` set, so the notes and the VIEWPOINT
    /// row read as they do in the client; the client is its root, so BACK or Escape empties the stack.
    pub(super) fn open_battle_options(
        &mut self,
        page: &str,
        family: bfe_family::GameFamily,
        first_person: bool,
        settings: &AppSettingsStore,
    ) {
        let front_end = self.options_ctrl.context.clone();
        let mut ctx = front_end.clone();
        ctx.in_battle = true;
        ctx.battle_family = Some(family);
        ctx.viewpoint = Some(first_person);
        // The in-battle hub offers only the four pages (no online, Steam and Discord, or credits rows).
        ctx.has_online = false;
        ctx.has_integrations = false;
        ctx.has_content = false;
        ctx.has_credits = false;
        ctx.has_audio_panel = true;
        ctx.audio_output = crate::online::sound_output::details();
        ctx.surface_height = self.interface_surface.height;
        ctx.viewport = Some(self.size.map(|v| v.max(1) as u32));
        self.front_end_options.get_or_insert(front_end);
        self.options_ctrl = OptionsController::new(settings.interface.clone(), ctx);
        if page == "controls" {
            self.options_ctrl.open_battle_controls(family);
        } else {
            self.options_ctrl.open_page(page);
        }
        if self.options_ctrl.stack.screens.len() > 1 {
            self.options_ctrl.stack.screens.remove(0);
        }
        self.options_ctrl.stack.sounds.drain();
    }

    pub(super) fn finish_battle_options(&mut self, departing: Option<bfe_family::GameFamily>) -> bool {
        finish_battle_options(&mut self.options_ctrl, &mut self.front_end_options, departing)
    }

    /// Drains sound cues and named actions from [`Self::options_ctrl`] and persists
    /// any modified settings into `settings` and `self.app`.
    pub(super) fn flush_options_controller(&mut self, settings: &mut AppSettingsStore) {
        for cue in self.options_ctrl.stack.sounds.drain() {
            let name = cue.cue_name();
            if self.app.sound_queue.last().copied() != Some(name) {
                self.app.sound_queue.push(name);
            }
        }
        // Keep an unconfirmed display mode out of the profile, including on quit or a crash.
        if self.options_ctrl.display_trial.is_none() {
            let _ = settings.capture_from_interface_settings(&self.options_ctrl.settings, &mut self.app);
        }

        if let Some(action) = self.options_ctrl.last_named_action.take() {
            if action == bfe_interface::option_pages::RESTART_RENDERER {
                self.renderer_restart = Some(self.options_ctrl.settings.get_string("renderer"));
            } else if action == "text-language" {
                use bfe_render::hud_model2::language;
                let next = language::available().find(|l| l.index() > language::active().index()).unwrap_or(language::ALL[0]);
                if let Err(error) = language::save(next) {
                    eprintln!("text language not saved: {error}");
                } else if let Some(root) = &self.controls_content_root {
                    self.options_ctrl.context.swbf2_control_strings = super::control_strings::load(root);
                }
            } else if action == "integrations" {
                self.open_integrations(settings);
            } else if action == "updates" || action.starts_with("update-") {
                // Options > UPDATES and its rows: the window app holds the updater (app/updates.rs).
                self.update_request = Some(action);
            } else if action == "content" {
                self.app.manage_content();
            } else if action == "discord-cycle" {
                self.step_discord_detail(settings, false);
            } else if action == "steam-offer" {
                self.open_steam_offer(None, false, false);
            } else if let Some(kind) = action.strip_prefix("speaker:") {
                self.speaker_request = Some(kind.to_string());
            }
        }

        if self.options_ctrl.stack.is_empty() {
            while matches!(
                self.app.stack.last(),
                Some(ScreenId::Options | ScreenId::OptionsPage(_))
            ) && self.app.stack.len() > 1
            {
                // Return through normal shell navigation so its backdrop and
                // music also leave Options, just like the client onEmpty hook.
                self.app.back();
            }
            self.app.rebuild_cached_rows();
        }
    }

    /// Records the answer to the one-time Discord offer ("off", "game" or "full") and saves it.
    pub(super) fn save_discord_offer(&mut self, settings: &mut AppSettingsStore, detail: &str) {
        self.page.discord_offer = false;
        self.page.discord_asked = true;
        settings
            .desktop
            .presence
            .get_or_insert_with(Default::default)
            .discord = Some(detail.into());
        settings.desktop.discord_presence = detail != "off";
        let _ = settings.save_desktop();
    }

    pub fn open_steam_offer(
        &mut self,
        account_name: Option<&str>,
        running: bool,
        needs_access: bool,
    ) {
        let mut paragraphs = vec![
            "Battlefront Eternal is added to your Steam library as a non-Steam game. With Steam open, the game then starts through Steam, so your friends see “Playing Battlefront Eternal” and Steam counts your play time.".into(),
        ];
        if let Some(name) = account_name.filter(|s| !s.is_empty()) {
            paragraphs.push(say!("Steam account: {name}.", name));
        }
        if running {
            paragraphs.push(
                "Steam closes and opens again to add it. Downloads in Steam pause for a moment."
                    .into(),
            );
        }
        if needs_access {
            paragraphs.push(
                "You use the Flatpak version of Steam. It can start Battlefront Eternal only with permission to start programs outside its sandbox, which applies to everything Steam starts. The game asks you for it next.".into(),
            );
        }
        paragraphs.push("You can remove it again in Options, Steam & Discord.".into());
        self.steam_offer = SteamOfferState {
            open: true,
            asked: true,
            cursor: 0,
            paragraphs,
            accept_label: if running {
                "Restart Steam and add".into()
            } else {
                "Add to Steam".into()
            },
            status_text: String::new(),
            status_error: false,
            busy: false,
        };
    }

    fn steam_resolve_options(&self) -> (bfe_desktop::steam::shortcut::ResolveTargetOptions, Option<PathBuf>) {
        let platform = if cfg!(target_os = "windows") {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        let exec_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("bfe-client"));
        let project_root = self
            .content_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        (
            bfe_desktop::steam::shortcut::ResolveTargetOptions {
                platform: platform.into(),
                env,
                exec_path,
                packaged: true,
                project_root,
                resources_path: None,
                baked_icon: bfe_desktop::icon::current(&bfe_desktop::paths::user_data_dir()),
            },
            home,
        )
    }

    pub fn maybe_open_steam_offer(&mut self, settings: &AppSettingsStore) {
        if self.steam_offer.asked {
            return;
        }
        if std::env::var_os("BFE_FORCE_STEAM_OFFER").is_some() {
            let running = std::env::var("BFE_FORCE_STEAM_RUNNING").as_deref() == Ok("1");
            let needs_access = std::env::var("BFE_FORCE_STEAM_FLATPAK").as_deref() == Ok("1");
            let account = std::env::var("BFE_FORCE_STEAM_ACCOUNT").ok();
            self.open_steam_offer(account.as_deref(), running, needs_access);
            return;
        }
        if scripted_run()
            || settings
                .desktop
                .steam
                .as_ref()
                .and_then(|s| s.declined)
                .unwrap_or(false)
        {
            self.steam_offer.asked = true;
            return;
        }
        let (opts, home) = self.steam_resolve_options();
        let argv: Vec<String> = std::env::args().collect();
        if bfe_desktop::steam::client::launched_under_steam(&opts.env, &argv) {
            self.steam_offer.asked = true;
            return;
        }
        let status = bfe_desktop::steam::shortcut::inspect_steam_shortcut(
            &opts,
            home.as_deref(),
            &[],
        );
        if !status.steam_detected || status.registered {
            self.steam_offer.asked = true;
            return;
        }
        let running = bfe_desktop::steam::client::is_steam_client_running(
            &opts.platform,
            home.as_deref(),
            &opts.env,
        );
        self.open_steam_offer(None, running, false);
    }

    pub(super) fn decline_steam_offer(&mut self, settings: &mut AppSettingsStore) {
        self.steam_offer.open = false;
        self.steam_offer.asked = true;
        settings
            .desktop
            .steam
            .get_or_insert_with(Default::default)
            .declined = Some(true);
        let _ = settings.save_desktop();
    }

    pub(super) fn accept_steam_offer(&mut self, settings: &mut AppSettingsStore) {
        let (opts, home) = self.steam_resolve_options();
        let summary = bfe_desktop::steam::shortcut::ensure_steam_shortcut(
            &opts,
            home.as_deref(),
            &[],
        );
        if summary.ok {
            self.steam_offer.open = false;
            self.steam_offer.asked = true;
            let record = settings.desktop.steam.get_or_insert_with(Default::default);
            record.appid = Some(summary.app_id);
            record.exe = Some(summary.exe);
            record.declined = Some(false);
            record.launch = Some(true);
            let _ = settings.save_desktop();
        } else {
            self.steam_offer.status_text = summary
                .reason
                .unwrap_or_else(|| "Steam could not be changed.".into());
            self.steam_offer.status_error = true;
        }
    }

    /// Shows the 3-button hosted server close confirmation dialog from [`ClosePrompt`].
    ///
    /// Copies `prompt.title` (`"Hosted server is running"`), `prompt.message`
    /// (`"Other players can keep playing after you close the app."`), the 3 button
    /// labels (`"Keep server running and quit"`, `"Stop server and quit"`, `"Cancel"`),
    /// and `prompt.default_id` (`0`) into `PopupState::HostClosePrompt`.
    pub fn show_host_close_prompt(&mut self, prompt: &ClosePrompt) {
        self.app.popup = Some(PopupState::HostClosePrompt {
            title: prompt.title.to_string(),
            message: prompt.message.to_string(),
            buttons: [
                prompt.buttons[0].to_string(),
                prompt.buttons[1].to_string(),
                prompt.buttons[2].to_string(),
            ],
            selected: prompt.default_id,
        });
    }

    /// Configures the loading screen for a specific map (`map_id`) before transitioning
    /// into a battle.
    ///
    /// Resolves the localized planet title (`planet_name`) and loading prompt string
    /// (`data.load.text`), resets `self.loading_time = 0.0`, and schedules the loading
    /// screen sound effects (`loading_timeline.sounds()`) on `ShellAudioMixer`.
    /// The 2005 game's list of menu movies may have come in during the background run:
    /// opens it again and moves the backdrop's sides to what is prepared now, without a restart.
    pub(super) fn refresh_backdrop(&mut self, settings: &AppSettingsStore) {
        let Some(content_dir) = self.content_dir.clone() else {
            return;
        };
        self.movie_library_2005 = open_movies_2005(&content_dir, settings);
        let libraries = [&self.movie_library, &self.movie_library_2005];
        if self.backdrop.follow(libraries, &mut self.movies, &mut self.right_movies) {
            eprintln!("Movies: the menu's sides follow the games prepared now");
        }
    }

    /// The 2005-only menu's mixer already reads from this game's core audio folder.
    /// Give it the new playlist without closing the menu or stopping preparation.
    pub(super) fn refresh_menu_music(&mut self) {
        let data = &mut self.app.data;
        if !data.missing || !data.music.is_empty() {
            return;
        }
        let Some(dir) = &data.sound_dir else { return };
        let Ok(bytes) = std::fs::read(dir.join("music/music.json")) else { return };
        let Ok(record) = serde_json::from_slice(&bytes) else { return };
        let found = bfe_shell::data::read_shell_data(Some(&record), None, None);
        if !found.music.is_empty() {
            data.music = found.music;
            data.whooshes = found.whooshes;
            self.app.media.music = bfe_shell::music::ShellMusic::new(data.music.clone(), bfe_shell::music::INTERVAL);
            self.app.restart_menu_music();
        }
    }

    /// A battle shows no menu movie: its decoder threads end and their frames are freed until
    /// the menus are back (`step_and_draw` resumes them).
    fn suspend_movies(&mut self) {
        self.movies.suspend();
        self.right_movies.suspend();
        self.preview_movies.suspend();
        self.movies_suspended = true;
    }

    /// Only the menu theme on screen keeps its full-window pattern; another
    /// theme's is made when the player picks it.
    fn ensure_theme_pattern(&mut self) {
        let look = bfe_shell::page::look_index(&self.app.settings.menu_theme);
        if self.page.patterns[look] != 0 {
            return;
        }
        if let Some(old) = self.pattern.take() {
            unsafe { self.core.gl.delete_texture(old) };
        }
        self.page.patterns = [0; 3];
        let w = self.layout_size[0].max(1) as usize;
        let h = self.layout_size[1].max(1) as usize;
        let rgba = super::page_surfaces::pattern(w, h, look);
        if let Ok(texture) = Self::upload_rgba(&self.core.gl, w as i32, h as i32, &rgba) {
            self.pattern = Some(texture);
            self.page.patterns[look] = self.core.add_texture(texture);
        }
    }

    /// Decodes and uploads one map's loading pictures (the last stage zooms
    /// nowhere) into `textures`; a map without pictures (an add-on's) gets
    /// load.lvl's simple backdrop instead. Returns the textures made.
    fn upload_stages(
        core: &mut Core<glow::Context, Ranges>,
        native: &mut Option<crate::graphics::menu_backdrop::LoadingImages>,
        images: &mut Library,
        map: Option<&bfe_shell::data::ShellMap>,
        backdrop: Option<&str>,
        textures: &mut ShellTextures,
    ) -> Vec<LoadingTexture> {
        let (mut stages, mut made) = (Vec::new(), Vec::new());
        let pictures = map.and_then(|m| m.load.as_ref()).map_or(&[][..], |load| &load.stages[..]);
        for (index, stage) in pictures.iter().enumerate() {
            let Ok(id) = images.load(stage.url.trim_start_matches('/')) else { continue };
            let image = &images.images[id];
            let Ok((handle, texture)) =
                Self::loading_picture(core, native, [image.width, image.height], &image.data)
            else { continue };
            made.push(texture);
            stages.push(StageTexture {
                texture: handle,
                width: image.width.max(1) as f64,
                height: image.height.max(1) as f64,
                target: if index + 1 < pictures.len() { stage.target } else { None },
            });
        }
        textures.by_name.remove(bfe_shell::render::LOADING_BACKDROP);
        if stages.is_empty() {
            let image = backdrop.and_then(|url| images.load(url.trim_start_matches('/')).ok()).map(|id| &images.images[id]);
            if let Some((handle, texture)) = image.and_then(|i| {
                Self::loading_picture(core, native, [i.width, i.height], &i.data).ok()
            }) {
                made.push(texture);
                textures.by_name.insert(bfe_shell::render::LOADING_BACKDROP.into(), handle);
            }
        }
        textures.loading_stages = stages;
        made
    }

    /// Each stage's zoom target as a fraction of its picture.
    fn stage_targets(stages: &[StageTexture]) -> Vec<Option<[f64; 4]>> {
        stages
            .iter()
            .map(|stage| {
                stage.target.map(|rect| {
                    [
                        rect[0] / stage.width,
                        rect[1] / stage.height,
                        (rect[0] + rect[2]) / stage.width,
                        (rect[1] + rect[3]) / stage.height,
                    ]
                })
            })
            .collect()
    }

    fn clear_planet_pictures(&mut self) {
        self.level_view = None;
        if let Some((_, made)) = self.stage_map.take() {
            self.retire_pictures(made);
        }
        self.textures.loading_stages.clear();
        self.textures.by_name.remove(bfe_shell::render::LOADING_BACKDROP);
    }

    /// The loading screen's planet name and pictures for `map_id`. A map not known (a direct
    /// join before the server has said which battle it runs) gets the neutral backdrop and no
    /// planet name. The timeline is the same length for every map.
    fn load_map_pictures(&mut self, map_id: &str, root: Option<&Path>, planet: Option<ShellMap>) {
        let known = self.app.data.maps.iter().find(|m| m.has_browser_id(map_id));
        // The menu already resolved the localized planet name. The server
        // may have chosen different pictures, or a map the menu lacks.
        let map = planet.or_else(|| known.cloned());
        self.loading_planet = match known.or(map.as_ref()) {
            Some(map) => loading_planet_name(map, &self.app.data.strings),
            None => map_id.to_ascii_uppercase(),
        };
        if root.is_some() || self.stage_map.as_ref().is_none_or(|(id, _)| id != map_id) {
            self.clear_planet_pictures();
            if let Some(root) = root.or(self.content_dir.as_deref()) {
                if let Ok(mut images) = Library::new(root, false, 4096, 0) {
                    let made = Self::upload_stages(
                        &mut self.core, &mut self.native_images, &mut images, map.as_ref(),
                        self.app.data.load.backdrop.as_deref(), &mut self.textures,
                    );
                    self.stage_map = Some((map_id.to_string(), made));
                }
            }
        }
        self.request_level_view(map.as_ref(), root);
        let targets = Self::stage_targets(&self.textures.loading_stages);
        self.loading_timeline = LoadingTimeline::new(
            self.app.data.load.track,
            self.app.data.load.zoom,
            self.app.data.load.hold,
            targets,
        );
    }

    /// An online join whose server has not yet said which battle it runs: the window stays black
    /// (the battle may be the other game's, with a loading screen of its own).
    pub(crate) fn loading_map_unknown(&self) -> bool {
        self.loading_map.as_deref() == Some("")
    }

    /// An announcement starts the clock. The selected folder may follow
    /// later, including when the local host joins its own server.
    pub(super) fn show_online_map(&mut self, map: super::loading::OnlineMap, audio: &SharedAudioRouter) {
        let root = map.root.as_deref();
        match map.family {
            GameFamily::Swbf1 if self.loading_map_unknown() || self.map_load.is_some() => {
                self.start_planet_loading(&map.id, root, map.planet.map(|m| *m), audio);
            }
            GameFamily::Swbf1 => {
                // Retarget the pictures without replaying the opening sounds.
                self.loading_map = Some(map.id.clone());
                self.load_map_pictures(&map.id, root, map.planet.map(|m| *m));
            }
            GameFamily::Swbf2 => {
                if let Err(error) = self.online_backdrop(&map.id, root, audio) {
                    // A client sitting out a game may lack its data.
                    eprintln!("battle loading: no Battlefront II loading screen here ({error})");
                    self.loading_map = Some(map.id);
                }
            }
        }
        self.loading_rules = map.rules;
    }

    pub fn prepare_map_loading(&mut self, map_id: &str, audio_router: &SharedAudioRouter) {
        self.pending_load = None;
        self.loading_rules.clear();
        self.start_planet_loading(map_id, None, None, audio_router);
    }

    fn start_planet_loading(
        &mut self, map_id: &str, root: Option<&Path>, planet: Option<ShellMap>, audio_router: &SharedAudioRouter,
    ) {
        self.release_map_load();
        self.suspend_movies();
        self.loading_map = Some(map_id.to_string());
        self.load_map_pictures(map_id, root, planet);
        self.prepare_loading_art();
        self.loading_text = self
            .app
            .data
            .strings
            .get(&self.app.data.load.text)
            .cloned()
            .unwrap_or_else(|| "LOADING".to_string());
        self.loading_time = 0.0;
        self.loading_frames = 0;
        self.loading_peak_ms = 0.;
        self.battle_loading_kind = loading_screen_for(GameFamily::Swbf1);
        let sounds = self.battle_loading_kind.sound_plan(&self.loading_timeline);
        audio_router.set_live(None);
        if let Ok(mut guard) = audio_router.shell.lock() {
            let mixer = guard.get_or_insert_with(|| {
                let family_dir = self.content_dir.as_deref().map(|d| {
                    bfe_content::layout::family_dir(d, bfe_family::GameFamily::Swbf1)
                });
                let mut mixer = ShellAudioMixer::new(&self.app.data, family_dir.as_deref());
                mixer.start_background_preload();
                mixer
            });
            // A battle straight after a battle (restart, playlist, next online
            // battle) makes a fresh mixer here: it plays at the player's volumes too.
            mixer.set_volumes(
                self.app.settings.master_volume,
                self.app.settings.music_volume,
                self.app.settings.interface_volume,
            );
            mixer.fade_bus("shellmusic", 0., 0.1);
            // An online join before the server has named its battle: no planet sounds yet (the
            // battle may be the other game's); they start with the named map's screen.
            if !map_id.is_empty() {
                let start = mixer.current_time() + bfe_shell::loading::LEAD;
                mixer.schedule_loading_plan(&sounds, start);
            }
        }
        self.battle_loading_started = Instant::now();
        eprintln!(
            "battle loading: map={} stages={} duration={:.3}s",
            map_id,
            self.loading_timeline.stages(),
            self.loading_timeline.duration()
        );
    }

    /// The frames before the menu show the setup page, its logo and loading disk, over the shell
    /// (`slint_setup`): the shell draws nothing of its own then, so no half-loaded loading screen
    /// comes between the first frame and the menu.
    pub fn draw_startup_loader(&mut self, dt: f64, _state: &StartupContentState) {
        if let Some(graphics) = &self.native_menu {
            graphics.setup_page();
        }
        self.loading_time += dt.clamp(0.0, 0.1);
        self.loading_overlay = None;
    }

    pub(crate) fn resolving_map(&self) -> bool {
        self.pending_load.is_some()
    }

    pub fn battle_loading_complete(&self) -> bool {
        if self.resolving_map() { return false; }
        if let Some(done) = self.map_load_done() { return done; }
        self.loading_time >= self.loading_timeline.duration()
    }
    /// Seconds of the loading screen's fixed length still to run (negative
    /// once it is over), as of the last loading frame drawn.
    pub fn battle_loading_left(&self) -> f64 {
        if self.resolving_map() { return f64::INFINITY; }
        if let Some(left) = self.map_load_left() { return left; }
        self.loading_timeline.duration() - self.loading_time
    }
    pub fn draw_battle_loading(&mut self, dt: f64) {
        if self.resolving_map() {
            let dots = (self.loading_time * 2.) as usize % 4;
            return self.draw_loading_status(dt, &format!("{}{}", super::text_language::caption("LOADING"), ".".repeat(dots)));
        }
        if self.map_load.is_some() { return self.draw_map_load(); }
        // Sound and pictures share wall time even if a shader upload delayed
        // one display frame. Gameplay's dt clamp must not stretch the sequence.
        let time = (self.battle_loading_started.elapsed().as_secs_f64() - bfe_shell::loading::LEAD)
            .max(0.);
        self.loading_peak_ms = self.loading_peak_ms.max((time - self.loading_time) * 1000.);
        self.loading_time = time;
        self.loading_frames += 1;
        self.take_level_view();
        let at = self.loading_timeline.at(self.loading_time);
        let w = self.layout_size[0] as f64;
        let h = self.layout_size[1] as f64;
        let kind = self.battle_loading_kind;
        // The overlay's tilted word belongs to the 2004 disk; only the
        // planet screen asks it to draw.
        let skin = self.loading_art.skin(&self.app.settings.menu_theme, self.textures.get("load_led_0"));
        self.loading_vector = skin.lettering(&self.fonts).is_none();
        self.loading_overlay =
            planet_overlay(kind, &skin.cased(&self.loading_planet), &skin.cased(&self.loading_text));
        draw_loading_screen(
            &mut self.batch,
            &self.fonts,
            &self.textures,
            kind,
            &at,
            None,
            self.loading_time,
            &self.loading_planet,
            &self.loading_text,
            skin,
            w,
            h,
        );
        self.upload_and_draw_batch();
    }

    /// Renders the progress screen while `HostController::start` spawns `bfeserver`
    /// and polls `/admin` and `/info` until ready.
    pub fn draw_host_starting(&mut self, dt: f64, server_name: &str) {
        // The status is one line across the loading picture: a long name ends in an ellipsis.
        let shown: String = if server_name.chars().count() > 32 {
            format!("{}\u{2026}", server_name.chars().take(31).collect::<String>().trim_end())
        } else {
            server_name.to_string()
        };
        self.draw_loading_status(dt, &format!("STARTING HOSTED SERVER: {shown}"));
    }

    fn draw_loading_status(&mut self, dt: f64, status: &str) {
        self.loading_time += dt.clamp(0.0, 0.1);
        let at = self.loading_timeline.at(self.loading_time);
        let w = self.layout_size[0] as f64;
        let h = self.layout_size[1] as f64;
        self.prepare_loading_art();
        let skin = self.loading_art.skin(&self.app.settings.menu_theme, self.textures.get("load_led_0"));
        self.loading_vector = skin.lettering(&self.fonts).is_none();
        self.loading_overlay = Some((skin.cased(&self.loading_planet), status.to_string()));
        draw_loading(
            &mut self.batch,
            &self.fonts,
            &self.textures,
            &at,
            self.loading_time,
            &self.loading_planet,
            status,
            skin,
            w,
            h,
        );
        self.upload_and_draw_batch();
    }

    /// Share the live composited movie with both Page side backdrops and
    /// its live map flyover. Page owns each panel's crop and placement.
    fn page_media_textures(&self) -> bfe_shell::page::MediaTextures {
        use bfe_shell::page::{FrameTexture, MediaTextures};
        MediaTextures {
            backdrops: self.backdrop.frames([self.textures.movie,self.right_handle],self.size),
            preview: Some(FrameTexture::new(self.textures.movie_preview)),
        }
    }

    /// Advances clocks, polls the server browser, and ensures Options state is ready
    /// before Slint projects the frame's UI and motion state.
    pub fn prepare_frame(&mut self, dt: f64, settings: &AppSettingsStore) {
        self.pending_load = None;
        self.release_map_load();
        self.loading_overlay = None;
        let refreshed = self.browser.poll();
        let ping_changed = self.browser_page() && self.browser.privacy_accepted
            && !self.browser.is_refresh_in_flight()
            && self.browser.relay_pings.poll(&mut self.browser.inner);
        if refreshed || ping_changed || (self.browser_page() && self.page.browser.source.is_none()) {
            self.sync_page_browser();
        }
        // The menus' clocks and their music's: the silence after a track counts down to the next
        // track (the clocks were stepped here by hand, the music's never, so the menus stayed
        // silent after their first track).
        self.app.tick(dt);
        if self.is_interface_options_active() {
            self.sync_options_controller(settings);
            if dt.is_finite() && dt > 0.0 {
                self.options_ctrl.stack.update(dt);
            }
        }
    }

    /// Updates and renders the active shell screen (`Gate`, `Main`, `InstantAction`,
    /// `bfe-interface` `Options`, `Profile`, `Multiplayer`, `HostDialog`, etc.).
    pub fn step_and_draw(
        &mut self,
        dt: f64,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        self.prepare_frame(dt, settings);
        self.draw_and_flush(settings, audio_router)
    }

    /// Renders the shell backdrop (movies, wide parting, dim, options blur) and flushes
    /// audio/media/settings events. Call after `prepare_frame` and `SlintHost::sync_shell_frame`
    /// so backdrop state and Slint UI always agree on the same frame.
    pub fn draw_and_flush(
        &mut self,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        // Movie timestamps use wall time, independent of the simulation/UI dt clamp. Time the menu was not
        // stepped (a battle, a file dialog, a stalled frame) is not playback time: taken whole it made the
        // backdrop race through that many seconds of film on the way back, at several times its speed.
        let libraries = [&self.movie_library, &self.movie_library_2005];
        if std::mem::take(&mut self.movies_suspended) {
            self.movies.resume(self.backdrop.library(0, libraries));
            self.right_movies.resume(self.backdrop.library(1, libraries));
            self.preview_movies.resume(&self.movie_library);
        }
        let screen = self.app.current_screen();
        if self.backdrop_screen != Some(screen) {
            self.backdrop_screen = Some(screen);
            self.backdrop.retry();
        }
        let now = std::time::Instant::now();
        let movie_dt = now.duration_since(self.movie_clock).as_secs_f64().min(MOVIE_STEP_MAX);
        self.movie_clock = now;
        trace_movie_rate(&mut self.movie_trace, self.movies.stats.decoded + self.right_movies.stats.decoded, now);
        self.backdrop.update(libraries, movie_dt, &mut self.movies, &mut self.right_movies);
        self.preview_movies.update(&self.movie_library, movie_dt);
        if std::mem::take(&mut self.movies.intro_ended) {
            let (_, events) = self.app.media.finish_intro(None);
            self.app.media_events.extend(events);
        }
        let rect = bfe_shell::media::preview_rect(self.layout_size[0] as f64, self.layout_size[1] as f64);
        let sizes = [
            self.backdrop.output_size(0, self.size),
            self.backdrop.output_size(1, self.size),
            [rect[2].max(1.) as i32, rect[3].max(1.) as i32],
        ];
        if self.native_menu.is_none() {
            self.movie_texture.draw(&self.movies, sizes[0]);
            self.right_texture.draw(&self.right_movies, sizes[1]);
            self.preview_texture.draw(&self.preview_movies, sizes[2]);
            self.core.state.reset();
        }
        // Page consumes current textures/crops and never assumes a still image.
        self.page.media = self.page_media_textures();
        if !self.page.input_matches(&self.app) && std::env::var_os("BFE_MENU_INPUT_TRACE").is_some()
        {
            eprintln!(
                "[menu paint] {:?} layout={:?}",
                self.app.current_screen(),
                self.layout_size
            );
        }
        if (settings
            .desktop
            .presence
            .as_ref()
            .and_then(|p| p.discord.as_ref())
            .is_some()
            || scripted_run())
            && std::env::var_os("BFE_FORCE_DISCORD_OFFER").is_none()
        {
            self.page.discord_asked = true;
        }
        let look = bfe_shell::page::look_index(&self.app.settings.menu_theme);
        if self.native_menu.is_some() {
            self.page.patterns = [0; 3];
            self.page.patterns[look] = crate::graphics::menu_backdrop::PATTERN;
        } else {
            self.ensure_theme_pattern();
        }
        // While the option hub is idle, run the option pages' panel blur once on this frame's canvas
        // (drawn over just below), so a page's first frame does not pay for its first use.
        if self.native_menu.is_none()
            && !self.blur_warmed
            && self.app.current_screen() == ScreenId::Options
            && !self.motion.playing(self.motion_epoch.elapsed().as_secs_f64())
        {
            self.blur_warmed = true;
            self.blur.apply(self.canvas.framebuffer, 10.);
            self.core.state.reset();
        }
        // The backdrop's moves between screens run on the wall clock, as the screens' own do.
        self.page.clock = self.motion_epoch.elapsed().as_secs_f64();
        let motion_key = self.motion.key();
        self.page.wide = motion_key.is_some_and(|key| {
            key == "ia"
                || key.starts_with("ia:")
                || key == "mp"
                || key == "host"
                || key.starts_with("host:")
                || key.starts_with("options:")
        });
        let options_dim = self.is_interface_options_active() && super::slint_options::dim_behind(self);
        self.page.dimmed = Some(
            options_dim
                || motion_key.is_some_and(|key| {
                    key == "profile"
                        || key == "ia"
                        || key.starts_with("ia:")
                        || key == "mp"
                        || key == "host"
                        || key.starts_with("host:")
                }),
        );
        let sub_depth = usize::from(motion_key.is_some_and(|key| {
            key.starts_with("options:") || key.starts_with("ia:") || key.starts_with("host:")
        }));
        self.page.depth = Some(
            self.app
                .stack
                .len()
                .saturating_sub(1)
                .saturating_add(sub_depth)
                .min(4) as f64,
        );
        let active_opt_rect = self
            .is_interface_options_active()
            .then(|| super::slint_options::panel_rect(self))
            .flatten();
        if active_opt_rect.is_some() {
            self.last_options_panel_rect = active_opt_rect;
        }
        let leaving_opt_panel = self
            .motion
            .leaving_panel()
            .is_some_and(|panel| panel.starts_with("options:"))
            || (self.motion.leaving_instance() == Some("options")
                && self.last_options_panel_rect.is_some());
        let (options_blur_rect, options_blur_factor) = if let Some(rect) = active_opt_rect {
            (Some(rect), f64::from(self.motion.curves().body_in))
        } else if leaving_opt_panel {
            (
                self.last_options_panel_rect,
                f64::from(1.0 - self.motion.curves().body_out),
            )
        } else {
            self.last_options_panel_rect = None;
            (None, 0.0)
        };
        self.page.draw(
            &mut self.batch,
            &self.textures,
            &self.app,
            self.layout_size[0] as f64,
            self.layout_size[1] as f64,
        );
        if options_blur_rect.is_some() && options_blur_factor > 0.005 {
            self.page.modal_start = Some(self.batch.count);
        }

        if self.app.current_screen() == ScreenId::Main
            && self.page.discord_asked
            && !self.page.discord_offer
            && !self.steam_offer.asked
            && (self.app.pulse_elapsed - self.page.entered) >= 1.5
            && self.app.popup.is_none()
            && !self.app.profile.editing
        {
            self.maybe_open_steam_offer(settings);
        }
        if let Some(graphics) = &self.native_menu {
            let frame = crate::graphics::menu_backdrop::Frame {
                batch: &self.batch,
                players: [&self.movies, &self.right_movies, &self.preview_movies],
                sizes,
                media: self.page.media,
                solid: self.textures.solid,
                look,
                layout_size: self.layout_size,
                panel: options_blur_rect
                    .filter(|_| options_blur_factor > 0.005)
                    .map(|rect| (rect, 10. * options_blur_factor as f32)),
            };
            graphics.with_menu(|menu, target| menu.draw(target, frame)).expect("native shell canvas");
            self.frames += 1;
        } else if let Some(modal) = self.page.modal_start {
            if let Some(rect) = options_blur_rect.filter(|_| options_blur_factor > 0.005) {
                self.draw_options_backdrop(modal, rect, 10. * options_blur_factor);
            } else {
                self.draw_range(0, modal, true);
                self.blur.apply(self.canvas.framebuffer, 4.);
                self.core.state.reset();
                self.draw_range(modal, self.batch.count, false);
            }
        } else {
            self.upload_and_draw_batch();
        }
        self.flush_events(settings, audio_router)
    }

    /// Flushes queued shell sound cues, media transitions, settings changes,
    /// and screen transition actions.
    pub fn flush_events(
        &mut self,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        let sounds = self.app.drain_sounds();
        if !sounds.is_empty() && std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
            eprintln!("[menu sound] {sounds:?}");
        }
        let mut media = self.app.drain_media_events();
        // Every forward move between screens comes with the next whoosh, and only then (the earlier
        // build's page menus): a screen's intro clip no longer brings one of its own.
        media.retain(|event| !matches!(event, bfe_shell::media::MediaEvent::Whoosh));
        if std::mem::take(&mut self.motion_whoosh) {
            media.push(bfe_shell::media::MediaEvent::Whoosh);
        }
        // PAGE_MEDIA starts music immediately; there is no blocking screen intro.
        if media.iter().any(|event| {
            matches!(event, bfe_shell::media::MediaEvent::PlayMovie { .. })
        }) {
            let (_, events) = self.app.media.finish_intro(None);
            media.extend(events);
        }
        let root = &self.movie_library;
        for event in &media {
            use bfe_shell::{data::ScreenMovie, media::MediaEvent};
            match event {
                MediaEvent::PlayMovie { .. } => {
                    // Screen changes cannot replace the independent side movies.
                    // Instant Action queues its preview before the screen's
                    // empty backdrop event. Keep that preview alive.
                    if !matches!(
                        self.app.current_screen(),
                        ScreenId::InstantAction
                            | ScreenId::Multiplayer | ScreenId::MultiplayerList(_)
                            | ScreenId::HostDialog | ScreenId::DirectConnect
                    ) {
                        self.preview_movies.play(
                            root,
                            ScreenMovie {
                                intro: None,
                                loop_clip: None,
                            },
                            false,
                            0.,
                        );
                    }
                }
                MediaEvent::PreviewMovie { loop_url, delay } => {
                    let clip = loop_url.as_ref().and_then(|url| {
                        self.app
                            .data
                            .maps
                            .iter()
                            .filter_map(|m| m.fly.as_ref())
                            .find(|c| c.url == *url)
                            .cloned()
                    });
                    self.preview_movies.play(
                        root,
                        ScreenMovie {
                            intro: None,
                            loop_clip: clip,
                        },
                        false,
                        *delay,
                    );
                }
                _ => (),
            }
        }
        self.browser.privacy_accepted = !self.app.mp_needs_notice;
        let _ = settings.capture_from_shell_app(&self.app);

        // Menu tracks that came to their end (or could not be played): the music cycle moves on.
        let mut ended = Vec::new();
        if !sounds.is_empty() || !media.is_empty() {
            if let Ok(mut guard) = audio_router.shell.lock() {
                if let Some(mixer) = guard.as_mut() {
                    mixer.poll_preloads();
                    mixer.set_volumes(
                        self.app.settings.master_volume,
                        self.app.settings.music_volume,
                        self.app.settings.interface_volume,
                    );
                    for snd in sounds {
                        mixer.play(snd);
                    }
                    mixer.apply_media_events(&media, &self.app.data);
                    ended = mixer.take_ended_music();
                }
            }
        } else if let Ok(mut guard) = audio_router.shell.try_lock() {
            if let Some(mixer) = guard.as_mut() {
                mixer.poll_preloads();
                ended = mixer.take_ended_music();
            }
        }
        for handle in ended {
            self.app.music_ended(handle);
        }

        if let Some(action) = self.mod_maps.take_action(&mut self.app) {
            // A click may already have queued a launch when the list changed.
            if self.mod_maps.blocks_launch(&action) {
                if let Some(message) = self.mod_maps.status() {
                    self.app.popup = Some(PopupState::Notice { message: message.into() });
                }
                return None;
            }
            match action {
                ShellAction::OpenReplays => {
                    self.replay_browser = Some(super::replay_browser::Browser::open(settings,self.content_dir.clone()));
                }
                ShellAction::LaunchBattle(req) => {
                    self.session_note = None;
                    return Some(ShellTransition::StartInstantAction(
                        super::battle::seed_instant_action_launch(req),
                    ));
                }
                ShellAction::LaunchMultiplayer(mp) => {
                    if local_host(&mp) {
                        let host_opts =
                            host_options_from_shell(&self.app.host_config);
                        return Some(ShellTransition::StartHost(host_opts, mp));
                    }
                    // A server that needs mods this player lacks asks first (Get and join);
                    // otherwise record once per server which of the player's mods are off there.
                    if self.prepare_online_mods(&mp, settings) {
                        return None;
                    }
                    return Some(ShellTransition::StartOnline(mp));
                }
                ShellAction::HostCloseDecision(idx) => {
                    return Some(ShellTransition::HostCloseDecision(idx));
                }
                ShellAction::Choice(kind, idx) => {
                    return Some(ShellTransition::Choice(kind, idx));
                }
                ShellAction::ExitToWindows => {
                    return Some(ShellTransition::Exit);
                }
                ShellAction::ContentTransfer(kind) => {
                    return Some(ShellTransition::ContentTransfer(kind));
                }
                ShellAction::AddGame(family) => {
                    return Some(ShellTransition::AddGame(family));
                }
                ShellAction::ManageContent => {
                    return Some(ShellTransition::ManageContent);
                }
            }
        }
        None
    }

    fn resolve_join_server(&self, mp: &MultiplayerLaunch) -> Option<JoinServer> {
        let listed = self.browser.inner.servers().iter().find(|s| s.id == mp.server_id);
        // A server listing mods is asked for its own `/info`: a LAN reply names at most four, by
        // name and hash only, and a listing may leave out what a player composes its copies with
        // (their files' digest, where the server plays alike without them, its choices).
        if listed.is_none_or(|server| !server.mods.is_empty()) {
            for target in mp.direct_targets() {
                if let Ok(info) = crate::online::info::Server::read(&target) {
                    let key = if info.id.is_empty() { target.clone() } else { info.id.clone() };
                    let name = if info.name.is_empty() { target } else { info.name.clone() };
                    let family = info.selection().map(|s| s.family).unwrap_or(bfe_family::GameFamily::Swbf1);
                    let allow_client_mods = info.allow_client_mods != Some(false);
                    return Some(JoinServer { key, name, family, mods: info.mods, allow_client_mods, battle: Some(info.query) });
                }
            }
        }
        let server = listed?;
        let family = bfe_online::browser::current_game(server).unwrap_or(bfe_family::GameFamily::Swbf1);
        Some(JoinServer {
            key: server.id.clone(),
            name: server.name.clone(),
            family,
            mods: server.mods.clone(),
            allow_client_mods: server.allow_client_mods != Some(false),
            battle: server.query.clone(),
        })
    }

    /// Joining `mp`'s server: runs the engine's `effective_session_mods`. When the server runs
    /// mods this player lacks or holds in another version, the manager comes up over the browser
    /// with the Get and join sheet (returns `true`); otherwise records the once-per-server
    /// notice for any of the player's mods turned off for the session.
    pub(super) fn prepare_online_mods(&mut self, mp: &MultiplayerLaunch, settings: &AppSettingsStore) -> bool {
        self.session_note = None;
        let Some(JoinServer { key, name, family, mods: server_mods, allow_client_mods, battle }) = self.resolve_join_server(mp) else {
            return false;
        };
        if server_mods.is_empty() && self.map_status().is_none() && (self.mod_status.0 == 0 || self.mod_status.1) {
            return false;
        }
        let prepared = [
            self.app.data.maps.iter().any(|m| m.family == bfe_family::GameFamily::Swbf1),
            self.app.data.maps.iter().any(|m| m.family == bfe_family::GameFamily::Swbf2),
        ];
        let ctx = super::mods_manager::context_for(settings, self.content_dir.as_deref(), prepared);
        if !server_mods.is_empty()
            && !cfg!(test)
            && !bfe_desktop::mods::catalogue::catalogue_cache_path(&ctx.mods_dir).is_file()
        {
            let source = std::env::var("BFE_MODS_CATALOGUE").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            match source.as_deref() {
                Some(path) if !path.starts_with("https://") => {}
                other => {
                    let _ = ctx.fetch_catalogue(other);
                }
            }
        }
        let Ok(plan) = ctx.session_mods_for_battle(family, &server_mods, allow_client_mods, battle.as_deref()) else {
            return false;
        };
        if !plan.missing.is_empty() {
            let mut manager = super::mods_manager::ModsManager::new(ctx, prepared);
            manager.reader = Arc::downgrade(&self.mod_maps.reader);
            manager.open_join(super::mods_manager::JoinGate { launch: mp.clone(), server: name, plan });
            self.mods = Some(manager);
            return true;
        }
        self.record_mods_off_note(&key, server_mods.is_empty(), allow_client_mods, &plan.auto_disabled_names);
        // A server's mod the player holds but has switched off plays here, as the server plays it: told once.
        if self.session_note.is_none() {
            if let Some(first) = plan.switched_on.first().filter(|_| self.told_mods_off.insert(format!("{key} on"))) {
                self.session_note = Some(match plan.switched_on.len() {
                    1 => say!("{name} is switched off in your mods. This server plays it, so you play with it here. Back when you leave.", name = first),
                    n => say!("{names} are switched off in your mods. This server plays them, so you play with them here. Back when you leave.",
                        names = say!("{names} and {n} more", names = first, n = n - 1)),
                });
            }
        }
        // The player's own mod that changes this battle's play keeps its sound and looks: told once.
        if self.session_note.is_none() {
            if let Some(first) = plan.presentation_only_names.first().filter(|_| self.told_mods_off.insert(format!("{key} presentation"))) {
                self.session_note = Some(say!(
                    "{name} changes how this battle plays, so you play it as the game does, with the mod's sound and looks. Back when you leave.", name = first
                ));
            }
        }
        // A server's mod this battle does not need (it changes only its looks): told once.
        if self.session_note.is_none() {
            if let Some(first) = plan.looks_only.first().filter(|_| self.told_mods_off.insert(format!("{key} looks"))) {
                self.session_note = Some(say!(
                    "{name} changes only the looks of this battle, so you play it with the game's own. Get it from the server's Mods to see them.",
                    name = first.name
                ));
            }
        }
        // A server's mod that adds maps this battle does not play from it: told once.
        if self.session_note.is_none() {
            if let Some(first) = plan.other_maps.first().filter(|_| self.told_mods_off.insert(format!("{key} maps"))) {
                self.session_note = Some(say!(
                    "{name} adds maps this server plays. This battle does not use it, so you join without it. Get it from the server's Mods before its battles.",
                    name = first.name
                ));
            }
        }
        false
    }

    /// Records the once-per-server mods-off notice after a Get and join finishes.
    pub(super) fn note_mods_off(&mut self, mp: &MultiplayerLaunch, settings: &AppSettingsStore) {
        self.session_note = None;
        let Some(JoinServer { key, family, mods: server_mods, allow_client_mods, battle, .. }) = self.resolve_join_server(mp) else {
            return;
        };
        let ctx = super::mods_manager::context_for(settings, self.content_dir.as_deref(), [true, true]);
        if let Ok(plan) = ctx.session_mods_for_battle(family, &server_mods, allow_client_mods, battle.as_deref()) {
            self.record_mods_off_note(&key, server_mods.is_empty(), allow_client_mods, &plan.auto_disabled_names);
        }
    }

    fn record_mods_off_note(&mut self, server_key: &str, unmodded: bool, allow_client_mods: bool, disabled: &[String]) {
        if disabled.is_empty() || !self.told_mods_off.insert(server_key.to_string()) {
            return;
        }
        let names = match disabled {
            few @ ([_] | [_, _] | [_, _, _]) => bfe_render::hud_model2::message::listed(few),
            many => say!("{names} and {n} more", names = many[..2].join(", "), n = many.len() - 2),
        };
        let reason = if !allow_client_mods {
            "it forbids client mods"
        } else if unmodded {
            "it plays the game as released"
        } else {
            "this server does not play it"
        };
        let reason = if !unmodded && allow_client_mods && disabled.len() > 1 {
            "this server does not play them"
        } else {
            reason
        };
        let reason = super::text_language::caption(reason);
        self.session_note = Some(if disabled.len() == 1 {
            say!("{name} is off for this server: {reason}. Back when you leave.", name = names, reason)
        } else {
            say!("{names} are off for this server: {reason}. Back when you leave.", names, reason)
        });
    }

    /// Makes the mod manager when MODS opens and drops it when the screen is gone (it stays
    /// while a Get and join sheet is up over the server browser).
    pub(super) fn sync_mods(&mut self, settings: &AppSettingsStore) {
        if self.mods.as_ref().is_some_and(|m| m.join.is_some()) {
            return;
        }
        let open = self.app.stack.contains(&ScreenId::Mods);
        if open && self.mods.is_none() && !self.mod_maps.busy() && self.mod_maps.remade.is_none() {
            let prepared = [
                self.app.data.maps.iter().any(|m| m.family == bfe_family::GameFamily::Swbf1),
                self.app.data.maps.iter().any(|m| m.family == bfe_family::GameFamily::Swbf2),
            ];
            let ctx = super::mods_manager::context_for(settings, self.content_dir.as_deref(), prepared);
            let mut manager = super::mods_manager::ModsManager::open(ctx, prepared, Arc::clone(&self.mod_maps.reader));
            if let Some(path) = self.mod_maps.dropped.take() {
                manager.inspect_path(path);
            }
            self.mods = Some(manager);
        } else if !open {
            self.close_mods();
        }
    }

    pub(super) fn close_mods(&mut self) {
        self.mod_maps.dropped = None;
        if let Some(mods) = self.mods.take() {
            if mods.changed || self.mod_maps.failed {
                self.app.mod_maps_pending = true;
                self.mod_maps.changed |= mods.changed;
                self.mod_maps.invalidate();
            }
        }
    }

    pub(super) fn leave_mods(&mut self) {
        if self.app.current_screen() == ScreenId::Mods {
            self.app.back();
        }
        self.close_mods();
    }

    /// Scripted starts bypass the menu actions. Wait for the list before taking a
    /// screenshot, consuming a replay argument or starting a benchmark.
    pub(super) fn automatic_start_ready(&self) -> Result<bool, String> {
        if self.mod_maps.failed {
            return Err("Could not read installed mods for automatic start.".into());
        }
        Ok(self.mod_maps.status().is_none())
    }

    pub(super) fn map_status(&self) -> Option<String> {
        let status = self.mod_maps.status()?;
        Some(match self.mod_maps.active.as_ref().map(|active| active.work.files()) {
            Some(files) if files > 0 => format!("{} {}", super::text_language::caption(status), counted!("{n} mod files checked", "{n} mod file checked", files)),
            _ => status.to_string(),
        })
    }

    /// Whether a wait for the mods can end by playing without them (CLASSIC ONLY).
    pub(super) fn can_skip_mods(&self, screen: ScreenId) -> bool {
        matches!(screen, ScreenId::InstantAction | ScreenId::HostDialog)
            && self.mod_maps.active.is_some()
            && self.mod_status.0 > 0
            && !self.mod_status.1
            && !self.mod_maps.held_elsewhere()
    }

    /// CLASSIC ONLY where a screen waits for the mods.
    pub(super) fn skip_mods(&mut self, settings: &AppSettingsStore) {
        if self.can_skip_mods(self.app.current_screen()) {
            self.toggle_classic_only(settings);
        }
    }

    pub(super) fn mod_wait(&self, screen: ScreenId) -> Option<String> {
        if pending_join(&self.app) {
            return Some("Checking installed mods before joining...".into());
        }
        match screen {
            ScreenId::Mods if self.mods.as_ref().is_some_and(|m| m.removing()) => Some("Removing mod...".into()),
            ScreenId::Mods if self.mods.as_ref().is_none_or(|m| m.checking()) => Some("Checking installed mods...".into()),
            ScreenId::InstantAction | ScreenId::HostDialog if self.can_skip_mods(screen) => self
                .map_status()
                .map(|status| format!("{status}\n\n{}", super::text_language::caption("Classic only plays without mods now. They stay installed, and you can turn them back on at any time."))),
            ScreenId::InstantAction | ScreenId::HostDialog => self.map_status(),
            _ => None,
        }
    }

    /// CLASSIC ONLY from outside the manager (Instant Action): turned over, lists refreshed.
    pub(super) fn toggle_classic_only(&mut self, settings: &AppSettingsStore) {
        // A removal still saving the same choices would undo this, or this it.
        if self.mod_maps.held_elsewhere() {
            return;
        }
        let ctx = super::mods_manager::context_for(settings, self.content_dir.as_deref(), [true, true]);
        let classic = !ctx.classic_only();
        if ctx.set_classic_only(classic).is_ok() {
            self.mod_status.1 = classic;
            self.app.mod_maps_pending = true;
            self.mod_maps.changed = true;
            self.mod_maps.invalidate();
            self.app.sound_queue.push("shell_menu_accept");
        }
    }

    /// Only run in interactive menus. Get and join leaves a dirty list for
    /// the return to the menus, so admission reads the mods folder alone.
    pub(super) fn poll_mod_maps(&mut self, settings: &AppSettingsStore) {
        if self.mods.is_some() {
            return;
        }
        // The Mods screen and a join never wait for the list: it is read again after them.
        if pending_join(&self.app) || self.app.stack.contains(&ScreenId::Mods) {
            self.mod_maps.pause();
        }
        if let Some(ModMenus { data: fresh, status, roots, holds }) = self.mod_maps.take_update() {
            if let Some([first, second]) = roots {
                if GameFamily::Swbf2.is_available() {
                    self.options_ctrl.context.swbf2_control_strings = super::control_strings::load(&second);
                    self.controls_content_root = Some(second.clone());
                }
                // Menus that opened before their mods were read take a mod's own look by loading
                // once more, at the main menu.
                if std::mem::take(&mut self.mod_maps.plain) && self.content_dir.as_deref().is_some_and(|dir| dir != first) {
                    self.mod_maps.ready = Some(ModMenus { data: fresh.clone(), status: status.clone(), roots: Some([first, second]), holds });
                } else {
                    self.list_roots = holds;
                }
            }
            self.app.data.maps = fresh.maps;
            self.app.data.later_texts = fresh.later_texts;
            self.app.data.later_playable = fresh.later_playable;
            self.app.data.later_online = fresh.later_online;
            self.app.data.later_library = fresh.later_library;
            self.app.data.swbf2_pictures = fresh.swbf2_pictures;
            self.app.data.map_pictures = fresh.map_pictures;
            self.app.data.picture_movies.clear();
            bfe_shell::data::prefer_clear_pictures(&mut self.app.data, &self.movie_library);
            self.pictures_changed = true;
            if std::mem::take(&mut self.mod_maps.changed) {
                self.app.settle_mod_maps();
            } else {
                self.app.finish_mod_read();
            }
            self.apply_mod_status(status);
        }
        if let Some(remade) = self.mod_maps.take_remade() {
            self.app.remade_maps = remade;
        }
        if self.mod_maps.busy() || pending_join(&self.app) {
            return;
        }
        if self.app.stack.contains(&ScreenId::Mods) {
            self.sync_mods(settings);
            return;
        }
        if self.mod_maps.dirty {
            self.start_mod_maps(self.content_dir.clone(), settings);
        } else if !self.mod_maps.failed && !self.mod_maps.remade_done {
            let mods_dir = settings.paths.user_data.join("mods");
            self.mod_maps.start_remade(self.content_dir.as_deref(), mods_dir, active_mod_profile(settings));
        }
    }

    /// The content to load the menus again from, at the main menu, for the look of mods that were
    /// not read when they opened.
    pub(super) fn late_look(&self) -> Option<PathBuf> {
        let at_main = self.app.popup.is_none() && self.app.current_screen() == ScreenId::Main;
        self.content_dir.clone().filter(|_| at_main && self.mod_maps.ready.is_some())
    }

    fn apply_mod_status(&mut self, status: ModStatus) {
        self.mod_status = (status.credits.len(), status.classic_only);
        self.mod_refresh.update(status.outdated, status.left_out, status.to_update);
        self.app.mod_credits = status.credits;
    }

    pub(super) fn show_mod_refresh_notice(&mut self) {
        if self.app.popup.is_none() && !self.app.profile.editing && !self.is_interface_options_active()
            && matches!(self.app.current_screen(), ScreenId::Main | ScreenId::InstantAction)
        {
            if let Some(message) = self.mod_refresh.pending.take() {
                self.app.popup = Some(PopupState::Notice { message });
            }
        }
    }

    /// "<mod> by <authors>" while a mod's map loads; nothing for the game's own maps.
    /// The loading screen's notice: its heading and words, none when there is nothing to say.
    /// The server's rules follow a mod's credit or a note about the player's mods.
    pub(super) fn loading_notice(&self) -> Option<(&'static str, String)> {
        let first = self.loading_mod_credit().map(|credit| ("A MOD", credit))
            .or_else(|| self.session_note.clone().map(|note| ("YOUR MODS", note)));
        let rules = super::text_language::gameplay_rules(self.loading_rules.iter().map(|rule| (*rule, true)));
        match first {
            _ if rules.is_empty() => first,
            None => Some(("SERVER RULES", rules)),
            Some((heading, words)) => Some((heading, format!("{words}\n{rules}"))),
        }
    }

    pub(super) fn loading_mod_credit(&self) -> Option<String> {
        let map = self.loading_map.as_deref()?;
        let id = map.rsplit('/').next().unwrap_or(map);
        let id = id.split(':').next().unwrap_or(id);
        let shown = self.app.data.maps.iter().find(|m| m.id.eq_ignore_ascii_case(id) && m.mod_id.is_some())?;
        let name = shown.mod_name.clone()?;
        let by = super::mods_manager::byline(&shown.mod_authors);
        Some(if by.is_empty() { name } else { format!("{name} {by}") })
    }

    /// A file or folder dropped onto the window in the menus: the mod manager looks at it.
    pub(super) fn drop_mod(&mut self, path: PathBuf, settings: &AppSettingsStore) {
        // GET AND JOIN waits over the server browser and offers a drop just like Featured.
        if let Some(mods) = self.mods.as_mut().filter(|m| m.join.is_some()) {
            if matches!(mods.sheet, Some(super::mods_manager::Sheet::JoinWait)) && mods.waiting.is_some() {
                mods.inspect_path(path);
            }
            return;
        }
        if !matches!(self.app.current_screen(), ScreenId::Main | ScreenId::Mods) || self.app.popup.is_some() {
            return;
        }
        if self.app.current_screen() == ScreenId::Main {
            self.app.push_screen(ScreenId::Mods);
        }
        self.sync_mods(settings);
        if let Some(mods) = self.mods.as_mut() {
            if mods.sheet.is_none() {
                mods.inspect_path(path);
            }
        } else {
            self.mod_maps.dropped = Some(path);
        }
    }

    /// Handles a keyboard input event in the front-end shell.
    pub fn is_key_capture_active(&self) -> bool {
        self.is_interface_options_active()
            && self
                .options_ctrl
                .stack
                .top()
                .is_some_and(|s| s.key_capture.is_some())
    }

    /// Handles a keyboard input event in the front-end shell (`shift = false`).
    pub fn handle_key(
        &mut self,
        key: &str,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        self.handle_key_with_shift(key, false, settings, audio_router)
    }

    /// Handles a keyboard input event in the front-end shell with explicit `shift` state.
    pub fn handle_key_with_shift(
        &mut self,
        key: &str,
        shift: bool,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        if self.app.popup.is_none() {
            if let Some(browser) = &mut self.replay_browser {
                let (leave, transition) = browser.key(key, settings);
                if leave { self.replay_browser = None; }
                return transition;
            }
        }
        if std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
            eprintln!("[menu input] {:?} key={key:?}", self.app.current_screen());
        }
        // The theme picker is above the entire shell, including the mod
        // manager and its sheets. Its confirmation must not activate a mod.
        if let Some(selection) = self.page.dropdown_key(key) {
            if let Some(index) = selection {
                self.app.settings.menu_theme = ["bf1", "bf2", "eternal"][index].into();
                self.options_ctrl
                    .settings
                    .set("menuTheme", self.app.settings.menu_theme.clone());
            }
            return self.flush_events(settings, audio_router);
        }
        // A Get and join sheet over the server browser holds the keys until it is answered.
        if let Some(mods) = self.mods.as_mut().filter(|m| m.join.is_some()) {
            mods.key(key, shift);
            if mods.join.is_none() && mods.join_ready.is_none() && mods.sheet.is_none() && mods.open_pages.is_empty() {
                self.close_mods();
            }
            return self.flush_events(settings, audio_router);
        }
        let screen = self.app.current_screen();
        if self.app.popup.is_none() && self.mod_wait(screen).is_some() {
            if key == "Tab" {
                self.skip_mods(settings);
            }
            if matches!(key, "Escape" | "Enter" | " ") {
                if pending_join(&self.app) {
                    self.app.pending_action = None;
                } else if screen == ScreenId::Mods {
                    self.leave_mods();
                } else {
                    self.app.back();
                }
            }
            return self.flush_events(settings, audio_router);
        }
        // The mod manager owns its keys (a pad's buttons arrive as these keys too).
        if self.app.current_screen() == ScreenId::Mods && self.app.popup.is_none() && !self.app.profile.editing {
            self.sync_mods(settings);
            let outcome = self.mods.as_mut().map(|m| m.key(key, shift));
            if outcome == Some(super::mods_manager::Outcome::Leave) {
                self.leave_mods();
            }
            return self.flush_events(settings, audio_router);
        }
        if let Some(choice) = self.page.discord_key(key) {
            if let Some(detail) = choice {
                self.save_discord_offer(settings, detail);
            }
            return self.flush_events(settings, audio_router);
        }
        if self.steam_offer.open {
            match key {
                "ArrowRight" | "ArrowDown" | "End" => self.steam_offer.cursor = 1,
                "ArrowLeft" | "ArrowUp" | "Home" => self.steam_offer.cursor = 0,
                "Tab" => self.steam_offer.cursor = (self.steam_offer.cursor + 1) % 2,
                "Enter" | " " => {
                    if self.steam_offer.cursor == 1 {
                        self.accept_steam_offer(settings);
                    } else {
                        self.decline_steam_offer(settings);
                    }
                }
                "Escape" => self.decline_steam_offer(settings),
                _ => {}
            }
            return self.flush_events(settings, audio_router);
        }
        if key == "Tab"
            && matches!(
                self.app.current_screen(),
                ScreenId::Main | ScreenId::Singleplayer | ScreenId::Profile
            )
            && !self.app.profile.editing
            && self.app.popup.is_none()
        {
            self.page.open_theme_picker(&self.app.settings.menu_theme);
            return self.flush_events(settings, audio_router);
        }
        if self.app.current_screen() == ScreenId::HostDialog
            && self.app.popup.is_none()
            && !self.app.profile.editing
        {
            self.app.host_key(key, shift);
            return self.flush_events(settings, audio_router);
        }
        // The password prompt holds the keys: Escape closes it, Enter is its field's.
        if self.app.password_prompt.is_some() {
            if key == "Escape" {
                self.app.password_cancel();
            }
            return self.flush_events(settings, audio_router);
        }
        if self.app.current_screen() == ScreenId::InstantAction
            && self.app.popup.is_none()
            && !self.app.profile.editing
        {
            // Tab (a pad's Y) is CLASSIC ONLY there while a mod is installed.
            if key == "Tab" && !shift && self.mod_status.0 > 0 {
                self.toggle_classic_only(settings);
                return self.flush_events(settings, audio_router);
            }
            self.app.ia_setup_key(key);
            return self.flush_events(settings, audio_router);
        }
        if self.browser_page() && self.page_browser_key(key) {
            return self.flush_events(settings, audio_router);
        }
        // Grouped release-notes popups (What's new and Update ready): Up, Down, PageUp, PageDown, Home and End
        // scroll the notes list, while Left/Right/Tab switch buttons and Enter/Escape act or close.
        if matches!(self.app.popup, Some(PopupState::Choice { notes: Some(_), .. })) {
            match key {
                "ArrowUp" | "w" | "W" => {
                    self.popup_scroll_delta = Some(-48.0);
                    return self.flush_events(settings, audio_router);
                }
                "ArrowDown" | "s" | "S" => {
                    self.popup_scroll_delta = Some(48.0);
                    return self.flush_events(settings, audio_router);
                }
                "PageUp" => {
                    self.popup_scroll_delta = Some(-200.0);
                    return self.flush_events(settings, audio_router);
                }
                "PageDown" => {
                    self.popup_scroll_delta = Some(200.0);
                    return self.flush_events(settings, audio_router);
                }
                "Home" => {
                    self.popup_scroll_delta = Some(-10_000.0);
                    return self.flush_events(settings, audio_router);
                }
                "End" => {
                    self.popup_scroll_delta = Some(10_000.0);
                    return self.flush_events(settings, audio_router);
                }
                "Tab" => {
                    self.app.move_horizontal(if shift { -1 } else { 1 });
                    return self.flush_events(settings, audio_router);
                }
                _ => {}
            }
        }
        if self.is_interface_options_active() {
            self.sync_options_controller(settings);
            if matches!(key, "ArrowLeft" | "ArrowRight")
                && self
                    .options_ctrl
                    .stack
                    .top()
                    .is_some_and(|s| s.id == "options-integrations")
            {
                self.step_discord_detail(settings, key == "ArrowLeft");
                return self.flush_events(settings, audio_router);
            }
            if matches!(key, "ArrowLeft" | "ArrowRight") && self.updates_page_open() && self.updates_row_selected("automatic") {
                self.update_request = Some("update-automatic".to_string());
                return self.flush_events(settings, audio_router);
            }
            if self.updates_page_open() && self.updates_notes.is_some() {
                match key {
                    "PageDown" => {
                        self.options_scroll_delta = Some(180.0);
                        return self.flush_events(settings, audio_router);
                    }
                    "PageUp" => {
                        self.options_scroll_delta = Some(-180.0);
                        return self.flush_events(settings, audio_router);
                    }
                    "ArrowDown" if self.updates_last_selectable_focused() && self.options_can_scroll_down => {
                        self.options_scroll_delta = Some(72.0);
                        return self.flush_events(settings, audio_router);
                    }
                    "ArrowUp" if self.updates_last_selectable_focused() && self.options_scrolled_into_notes => {
                        self.options_scroll_delta = Some(-72.0);
                        return self.flush_events(settings, audio_router);
                    }
                    _ => {}
                }
            }
            self.options_ctrl.on_key_down(key, shift);
            self.flush_options_controller(settings);
            return self.flush_events(settings, audio_router);
        }
        let was_notice = self.app.mp_needs_notice;
        let prev_screen = self.app.current_screen();
        let refresh_requested = matches!(key, "Enter" | " ")
            && matches!(prev_screen, ScreenId::MultiplayerList(_))
            && self
                .app
                .active_rows()
                .get(self.app.selected_row_index(prev_screen))
                .is_some_and(|row| row.id == "refresh");
        // Shift+Tab, and a pad's left shoulder, step the Direct Connection dialog backwards.
        let stepped = shift
            && key == "Tab"
            && prev_screen == ScreenId::DirectConnect
            && self.app.popup.is_none()
            && !self.app.profile.editing
            && self.app.direct_key(key, true);
        if !stepped {
            self.app
                .handle_key(key, false, false, false, &mut self.browser);
        }
        self.sync_mods(settings);
        // The key that lifts the title gate is consumed: the main menu opens with SINGLEPLAYER
        // highlighted and acts on the next key only.
        if !matches!(prev_screen, ScreenId::Options | ScreenId::OptionsPage(_))
            && matches!(
                self.app.current_screen(),
                ScreenId::Options | ScreenId::OptionsPage(_)
            )
        {
            self.options_ctrl.stack.clear();
            self.sync_options_controller(settings);
        }
        // The client fetches the list as the screen is entered (`onEnter`), not on a timer.
        let entered_list = prev_screen != self.app.current_screen()
            && matches!(
                self.app.current_screen(),
                ScreenId::Multiplayer | ScreenId::MultiplayerList(_)
            );
        self.browser.privacy_accepted = !self.app.mp_needs_notice;
        if (was_notice && !self.app.mp_needs_notice)
            || refresh_requested
            || (entered_list && self.browser.rx.is_none())
        {
            self.browser.trigger_refresh();
            self.sync_page_browser();
        }
        self.flush_events(settings, audio_router)
    }

    /// Updates hover focus when the mouse cursor moves to `(x_px, y_px)`.
    fn page_active(&self) -> bool {
        matches!(
            self.app.stack.last().copied().unwrap_or(ScreenId::Gate),
            ScreenId::Gate
                | ScreenId::Main
                | ScreenId::Singleplayer
                | ScreenId::Profile
                | ScreenId::InstantAction
                | ScreenId::Multiplayer
                | ScreenId::MultiplayerList(_)
                | ScreenId::HostDialog
                | ScreenId::DirectConnect
        )
    }

    pub fn handle_cursor_move(&mut self, x_px: f64, y_px: f64) {
        if self.replay_browser.is_some() { return; }
        if self.page_active() {
            match self.page.hit(x_px, y_px) {
                Some(bfe_shell::page::Hit::Look(i)) => self.page.dropdown_cursor = i,
                _ => {}
            }
            if let Some(bfe_shell::page::Hit::Row(row)) = self.page.hit(x_px, y_px) {
                self.app
                    .set_selected_row_index(self.app.current_screen(), row);
            }
            return;
        }
        if self.is_interface_options_active() {
            return;
        }
        if self.app.popup.is_some() || self.app.profile.editing {
            return;
        }
        let w = self.layout_size[0].max(1) as f64;
        let h = self.layout_size[1].max(1) as f64;

        let screen = self.app.current_screen();
        if matches!(screen, ScreenId::Gate | ScreenId::Main | ScreenId::Profile) {
            return;
        }

        if let Some(index) =
            bfe_shell::render::hit_player_menu(&self.app, &self.fonts, w, h, x_px, y_px)
        {
            self.app.set_selected_row_index(screen, index);
        }
    }

    /// Handles a primary mouse button click at `(x_px, y_px)`.
    pub fn handle_mouse_button(
        &mut self,
        button: u8,
        x_px: f64,
        y_px: f64,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        if self.is_key_capture_active() {
            self.sync_options_controller(settings);
            let ev = self
                .options_ctrl
                .input
                .on_mouse_button(&mut self.options_ctrl.stack, button);
            self.options_ctrl.apply_event(ev);
            self.flush_options_controller(settings);
            return self.flush_events(settings, audio_router);
        }
        if button == 0 {
            self.handle_mouse_click(x_px, y_px, settings, audio_router)
        } else {
            None
        }
    }

    pub fn handle_mouse_click(
        &mut self,
        x_px: f64,
        y_px: f64,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        if self.replay_browser.is_some() && self.app.popup.is_none() { return None; }
        if !self.page.input_matches(&self.app) {
            return self.flush_events(settings, audio_router);
        }
        match self.page.hit(x_px, y_px) {
            Some(bfe_shell::page::Hit::Theme) => {
                if self.page.dropdown {
                    self.page.dropdown = false;
                } else {
                    self.page.open_theme_picker(&self.app.settings.menu_theme);
                }
                return self.flush_events(settings, audio_router);
            }
            Some(bfe_shell::page::Hit::Look(index)) => {
                self.app.settings.menu_theme = ["bf1", "bf2", "eternal"][index].into();
                self.options_ctrl
                    .settings
                    .set("menuTheme", self.app.settings.menu_theme.clone());
                self.page.dropdown = false;
                return self.flush_events(settings, audio_router);
            }
            _ => {}
        }
        self.page.dropdown = false;
        let hit = self.page.hit(x_px, y_px);
        let _double = self.last_page_click.is_some_and(|(previous, time)| {
            Some(previous) == hit && time.elapsed().as_secs_f64() < 0.35
        });
        self.last_page_click = hit.map(|hit| (hit, Instant::now()));
        if self.page_active() {
            let was_notice = self.app.mp_needs_notice;
            use bfe_shell::page::Hit;
            match self.page.hit(x_px, y_px) {
                Some(Hit::Theme) => self.page.dropdown = !self.page.dropdown,
                Some(Hit::Look(i)) => {
                    self.app.settings.menu_theme = ["bf1", "bf2", "eternal"][i].into();
                    self.page.dropdown = false;
                }
                Some(Hit::Back) => self.app.back(),
                Some(Hit::Popup(index)) => {
                    match self.app.popup.as_mut() {
                        Some(
                            bfe_shell::screens::PopupState::ConfirmExit { selected_yes, .. }
                            | bfe_shell::screens::PopupState::OnlineNotice {
                                selected_accept: selected_yes,
                                ..
                            },
                        ) => *selected_yes = index == 0,
                        Some(bfe_shell::screens::PopupState::HostClosePrompt {
                            selected, ..
                        }) => *selected = index,
                        Some(bfe_shell::screens::PopupState::Choice { selected, buttons, .. }) => {
                            *selected = index.min(buttons.len().saturating_sub(1))
                        }
                        _ => {}
                    }
                    self.app.accept(&mut self.browser);
                }
                Some(Hit::Row(i)) => {
                    self.app
                        .set_selected_row_index(self.app.current_screen(), i);
                    self.app.accept(&mut self.browser);
                }
                None if self.app.current_screen() == ScreenId::Gate => self.app.unlock_gate(),
                _ => {}
            }
            self.browser.privacy_accepted = !self.app.mp_needs_notice;
            if was_notice && !self.app.mp_needs_notice {
                if let Some(token) = self.browser.inner.begin_refresh(false) {
                    self.browser
                        .inner
                        .finish_refresh_ok(token, Vec::new(), 1000);
                }
                self.browser.trigger_refresh();
                self.sync_page_browser();
            }
            return self.flush_events(settings, audio_router);
        }
        if self.is_interface_options_active() {
            return self.flush_events(settings, audio_router);
        }
        self.handle_cursor_move(x_px, y_px);
        let w = self.layout_size[0].max(1) as f64;
        let h = self.layout_size[1].max(1) as f64;
        let ix = (x_px / w) * 1024.0;
        let iy = (y_px / h) * 768.0;

        let (_, _, height) = bfe_shell::gate::gate_layout(w, h);
        let local_x = ix - 512.0;
        let local_y = (y_px / h - 0.5) * height;
        if self.app.popup.is_some()
            || self.app.profile.editing
            || self.app.current_screen() == ScreenId::DirectConnect
        {
            // Input lines retain focus; only the visible action row submits/cancels.
            if let Some(PopupState::HostClosePrompt { selected, .. }) = &mut self.app.popup {
                let pitch = self.fonts.medium.height + 4.0;
                let row = ((local_y - 10.0) / pitch).round() as isize;
                if !(0..3).contains(&row) || local_x.abs() > 240.0 {
                    return None;
                }
                *selected = row as usize;
            } else if (local_y - 63.0).abs() > 24.0 || local_x.abs() > 180.0 {
                return None;
            }
            if local_x > 5.0
                && (self.app.profile.editing
                    || self.app.current_screen() == ScreenId::DirectConnect)
            {
                self.app.back();
                return self.flush_events(settings, audio_router);
            }
            if let Some(PopupState::ConfirmExit { selected_yes, .. }) = &mut self.app.popup {
                *selected_yes = local_x < 5.0;
            }
            if let Some(PopupState::Choice { selected, buttons, .. }) = &mut self.app.popup {
                *selected = if local_x < 5.0 { 0 } else { buttons.len().saturating_sub(1) };
            }
        } else if self.app.current_screen() != ScreenId::Gate
            && iy < 690.0
            && self.app.current_screen() != ScreenId::InstantAction
            && bfe_shell::render::hit_player_menu(&self.app, &self.fonts, w, h, x_px, y_px)
                .is_none()
        {
            return None;
        }

        if self.app.popup.is_none()
            && !self.app.profile.editing
            && self.app.current_screen() != ScreenId::Gate
            && iy >= 690.0
            && ix < 220.0
        {
            self.app.back();
            return self.flush_events(settings, audio_router);
        }

        let was_notice = self.app.mp_needs_notice;
        let prev_screen = self.app.current_screen();
        let refresh_requested = matches!(prev_screen, ScreenId::MultiplayerList(_))
            && self
                .app
                .active_rows()
                .get(self.app.selected_row_index(prev_screen))
                .is_some_and(|row| row.id == "refresh");
        if self.app.current_screen() == ScreenId::Gate {
            self.app.unlock_gate();
        } else {
            self.app.accept(&mut self.browser);
        }
        if !matches!(prev_screen, ScreenId::Options | ScreenId::OptionsPage(_))
            && matches!(
                self.app.current_screen(),
                ScreenId::Options | ScreenId::OptionsPage(_)
            )
        {
            self.options_ctrl.stack.clear();
            self.sync_options_controller(settings);
        }
        // The client fetches the list as the screen is entered (`onEnter`), not on a timer.
        let entered_list = prev_screen != self.app.current_screen()
            && matches!(
                self.app.current_screen(),
                ScreenId::Multiplayer | ScreenId::MultiplayerList(_)
            );
        self.browser.privacy_accepted = !self.app.mp_needs_notice;
        if (was_notice && !self.app.mp_needs_notice)
            || refresh_requested
            || (entered_list && self.browser.rx.is_none())
        {
            self.browser.trigger_refresh();
            self.sync_page_browser();
        }
        self.flush_events(settings, audio_router)
    }

    pub fn handle_wheel(&mut self, _x_px: f64, _y_px: f64, dy: f64, settings: &mut AppSettingsStore) {
        if self.replay_browser.is_some() { return; }
        if self.is_interface_options_active() {
            let event = self
                .options_ctrl
                .input
                .on_wheel(&mut self.options_ctrl.stack, if dy < 0. { -1 } else { 1 });
            self.options_ctrl.apply_event(event);
            self.flush_options_controller(settings);
        } else if self.app.current_screen() == ScreenId::HostDialog && self.app.popup.is_none() {
            if self.app.host_form.choice.is_some() {
                self.app.host_key(if dy < 0. { "ArrowUp" } else { "ArrowDown" }, false);
            }
        } else if self.browser_page() {
            self.page_browser_key(if dy < 0. { "ArrowUp" } else { "ArrowDown" });
        }
    }

    /// CSS filters the options panel's background, not its text or the whole
    /// page. Restore the sharp background outside that panel after filtering.
    fn draw_options_backdrop(&mut self, first: usize, rect: [f64; 4], sigma: f64) {
        self.draw_range(0, first, true);
        if sigma > 0.05 {
            self.blur.apply(self.canvas.framebuffer, sigma);
            let [w, h] = self.size;
            let [x0, y0, x1, y1] = std::array::from_fn(|i| {
                let axis = i % 2;
                (rect[i] * self.size[axis] as f64 / self.layout_size[axis] as f64).round() as i32
            });
            for clip in [
                [0, 0, x0, h],
                [x1, 0, w - x1, h],
                [x0, 0, x1 - x0, h - y1],
                [x0, h - y0, x1 - x0, y0],
            ] {
                if clip[2] > 0 && clip[3] > 0 {
                    self.draw_range_clipped(0, first, false, Some(clip));
                }
            }
        }
        self.draw_range(first, self.batch.count, false);
    }

    /// Uploads changed quads from `self.batch` to `self.hud` and renders them into
    /// `self.canvas.framebuffer`.
    pub fn apply_modal_blur(&mut self) {
        let sigma = 4. * f64::from(self.modal_blur.clamp(0., 1.));
        if let Some(graphics) = &self.native_menu {
            if sigma > 0.05 {
                graphics.with_menu(|menu, target| menu.blur(target, sigma as f32)).expect("native shell canvas");
            }
            return;
        }
        if sigma > 0.05 {
            self.blur.apply(self.canvas.framebuffer, sigma);
        }
        self.core.state.reset();
    }
    pub fn upload_and_draw_batch(&mut self) {
        if let (Some(graphics), Some(images)) = (&self.native_menu, &self.native_images) {
            graphics.with_menu(|menu, target| {
                menu.draw_loading(target, &self.batch, self.textures.solid, images);
            }).expect("native loading canvas");
            self.frames += 1;
        } else {
            self.draw_range(0, self.batch.count, true);
        }
    }
    fn draw_range(&mut self, first: usize, last: usize, clear: bool) {
        self.draw_range_clipped(first, last, clear, None);
    }
    fn draw_range_clipped(
        &mut self,
        first: usize,
        last: usize,
        clear: bool,
        clip: Option<[i32; 4]>,
    ) {
        {
            let b = &self.batch;
            let hud = &mut self.hud;
            // Page composites base and modal ranges and reuses animated row
            // snapshots. Keep the small shell mirror complete across those
            // passes; the battle HUD retains its independent dirty-span path.
            let (start, end) = (0, (b.count * 4).min(QUADS * 4));
            if end > start {
                hud.position[start * 3..end * 3].copy_from_slice(&b.position[start * 3..end * 3]);
                hud.uv[start * 2..end * 2].copy_from_slice(&b.uv[start * 2..end * 2]);
                hud.mask_uv[start * 2..end * 2].copy_from_slice(&b.mask_uv[start * 2..end * 2]);
                hud.tint[start * 4..end * 4].copy_from_slice(&b.tint[start * 4..end * 4]);
            }
            hud.input[IN_UPLOAD] = start as f64;
            hud.input[IN_UPLOAD + 1] = end as f64;
            let mut groups = 0;
            for draw in &b.draws {
                let lo = draw.first.max(first * 6);
                let hi = (draw.first + draw.count).min(last * 6);
                if hi <= lo || groups == MAX_GROUPS {
                    continue;
                }
                let o = IN_FIRST_GROUP + groups * GROUP;
                groups += 1;
                hud.input[o] = lo as f64;
                hud.input[o + 1] = (hi - lo) as f64;
                hud.input[o + 2] = draw.texture as f64;
                hud.input[o + 3] = if draw.mask == 0 {
                    draw.texture
                } else {
                    draw.mask
                } as f64;
                hud.input[o + 4] = u8::from(draw.mask != 0) as f64;
            }
            hud.input[IN_GROUPS] = groups as f64;
        }

        unsafe {
            let gl = &self.core.gl;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.canvas.framebuffer));
            if let Some([x, y, w, h]) = clip {
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(x, y, w, h);
            } else {
                gl.disable(glow::SCISSOR_TEST);
            }
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            if clear {
                gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            }
        }
        // The blur compositor and window presentation issue raw GL calls.
        // Re-establish the HUD phase's state rather than trusting that cache.
        self.core.state.reset();
        self.hud.draw(&mut self.core);
        self.frames += 1;
    }

    /// Reads the active renderer's menu canvas for a screenshot (bottom-up RGBA8).
    pub fn pixels(&self) -> Result<Vec<u8>, String> {
        if let Some(graphics) = &self.native_menu {
            if let Some(pixels) = graphics.menu_pixels(self.size) {
                return pixels;
            }
        }
        use crate::graphics::diagnostics::{read_rgba8, Target};
        read_rgba8(&self.core.gl, self.canvas.framebuffer, self.size, Target::Shell)
    }

    /// Resizes the front-end framebuffer and HUD viewport.
    ///
    /// Recreates the offscreen `Canvas` FBO at `new_size`, updates `IN_VIEWPORT` on
    /// `self.hud`, and updates `self.interface_surface` and `self.options_ctrl.context`
    /// so `bfe-interface` screens re-layout for the new aspect ratio.
    pub fn resize(
        &mut self,
        new_size: [i32; 2],
        scale_factor: f64,
        mut make_gl: impl FnMut() -> glow::Context,
    ) -> Result<(), String> {
        if new_size[0] <= 0 || new_size[1] <= 0 {
            return Ok(());
        }
        // Wayland first configures a logical extent, then sends its buffer scale.
        // Keep the render target physical while CSS-like menu layout stays logical.
        let layout_size = new_size.map(|v| (v as f64 / scale_factor).round().max(1.) as i32);
        if new_size == self.size && layout_size == self.layout_size {
            return Ok(());
        }
        if new_size != self.size {
            self.size = new_size;
            self.blur.resize(new_size)?;
            self.core.state.reset();
            self.canvas = Canvas::new(make_gl(), new_size)?;
            self.core.canvas_framebuffer = Some(self.canvas.framebuffer);
            self.hud.input[IN_VIEWPORT] = new_size[0] as f64;
            self.hud.input[IN_VIEWPORT + 1] = new_size[1] as f64;
        }
        self.layout_size = layout_size;
        self.interface_surface = shell_textures_to_interface_surface(&self.textures, layout_size);
        self.options_ctrl.context.surface_height = self.interface_surface.height;
        self.options_ctrl.context.viewport = Some(new_size.map(|v| v as u32));
        self.options_ctrl.refresh_active_screen();
        self.frames = 0;
        Ok(())
    }

    /// Compiles the `post-hud/hud` shader program, uploads the static quad index buffer,
    /// and initializes the 3D perspective camera uniforms (`FOV = 30 deg`) on `hud`.
    fn init_hud_pass(
        core: &mut Core<glow::Context, Ranges>,
        hud: &mut HudPass<glow::Context>,
        size: [i32; 2],
    ) -> Result<(), String> {
        let key = "post-hud/hud";
        let program = core.add_owned_program(key).map_err(|e| e.to_string())?;
        let mut index = Vec::with_capacity(QUADS * 6);
        for i in 0..QUADS as u32 {
            let a = i * 4;
            index.extend([a, a + 1, a + 2, a + 2, a + 1, a + 3]);
        }
        hud.init(core, &index);
        let spec = bfe_render::programs::spec(key).map_err(|e| e.to_string())?;
        hud.prepare_program(program as usize, spec.uniforms);
        hud.resources.program = Some(program);
        hud.resources.slots = [-1; 3];
        hud.resources.cameras.clear();
        for (i, (name, _)) in spec.uniforms.iter().enumerate() {
            match *name {
                "map" => hud.resources.slots[0] = i as i32,
                "mask" => hud.resources.slots[1] = i as i32,
                "masked" => hud.resources.slots[2] = i as i32,
                "projectionMatrix" => hud.resources.cameras.push((i, 0)),
                "modelViewMatrix" => hud.resources.cameras.push((i, 1)),
                _ => return Err("unknown HUD uniform".into()),
            }
        }

        let mut projection = Matrix4::default();
        let tan = (std::f64::consts::PI / 6.0).tan();
        projection.make_perspective(
            -tan,
            tan,
            0.75 * tan,
            -0.75 * tan,
            1.0,
            10000.0,
            CoordinateSystem::WebGL,
        );
        let view = Matrix4::default();
        hud.input[IN_PROGRAM] = program as f64;
        for i in 0..2 {
            let at = IN_CAMERA + i * UNIFORM;
            hud.input[at] = -1.0;
            if let Some(&(slot, kind)) = hud.resources.cameras.get(i) {
                hud.input[at] = slot as f64;
                hud.input[at + 1] = 16.0;
                hud.input[at + 2..at + 18].copy_from_slice(if kind == 0 {
                    &projection.elements
                } else {
                    &view.elements
                });
            }
        }
        for i in 0..3 {
            hud.input[IN_SLOTS + i] = hud.resources.slots[i] as f64;
        }
        hud.input[IN_VIEWPORT] = size[0] as f64;
        hud.input[IN_VIEWPORT + 1] = size[1] as f64;
        Ok(())
    }

    /// Uploads font atlas pages from `data.pages` and constructs [`ShellFonts`] (`large`, `medium`, `small`, `tiny`).
    ///
    /// Iterates over `data.pages` to upload each font atlas PNG once, then converts
    /// the 11-element glyph metric rows (`[code, page_idx, advance, x0, x1, y0, y1, u0, v0, u1, v1]`)
    /// for `gamefont_large`, `gamefont_medium`, `gamefont_small`, and `gamefont_tiny`.
    pub fn load_fonts(
        data: &ShellData,
        upload_path: &mut impl FnMut(&str) -> Option<(u32, u32, u32)>,
    ) -> ShellFonts {
        let mut page_handles: HashMap<String, u32> = HashMap::new();
        for (page_name, page_url) in &data.pages {
            if let Some((handle, _, _)) = upload_path(page_url) {
                page_handles.insert(page_name.clone(), handle);
            }
        }

        let lookup_page = |name: &str| -> Option<u32> {
            if name.is_empty() {
                return None;
            }
            page_handles.get(name).copied().or_else(|| {
                page_handles
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, &h)| h)
            })
        };

        let lookup_font = |names: &[&str]| {
            let find = |name: &str| {
                data.fonts.get(name).or_else(|| {
                    data.fonts
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(name))
                        .map(|(_, v)| v)
                })
            };
            names
                .iter()
                .filter_map(|name| find(name))
                .find(|sf| !sf.glyphs.is_empty())
                .or_else(|| names.iter().find_map(|name| find(name)))
        };

        let build_font = |names: &[&str], default_h: f64| -> Font {
            let Some(sf) = lookup_font(names) else {
                return Font {
                    height: default_h,
                    glyphs: HashMap::new(),
                };
            };
            let first_valid_page = sf
                .pages
                .iter()
                .find_map(|p| lookup_page(p).filter(|&h| h > 1));
            let mut glyphs = HashMap::with_capacity(sf.glyphs.len());
            for row in &sf.glyphs {
                if row.len() >= 11 {
                    let code = row[0] as u16;
                    let bounds = [row[3], row[5], row[4], row[6]];
                    let blank = bounds[0] >= bounds[2] || bounds[1] >= bounds[3];
                    let page_idx = (row[1].is_finite() && row[1] >= 0.0).then_some(row[1] as usize);
                    let resolved = page_idx
                        .and_then(|idx| sf.pages.get(idx))
                        .and_then(|p| lookup_page(p));
                    let page_tex = match resolved {
                        Some(handle) => handle,
                        // Blank / whitespace glyphs draw no quad (only advance); keep
                        // their advance without falsely binding them to solid slot 1.
                        None if blank => first_valid_page.unwrap_or(0),
                        None => 1,
                    };
                    glyphs.insert(
                        code,
                        Glyph {
                            page: page_tex,
                            advance: row[2],
                            bounds,
                            uv: [row[7], row[8], row[9], row[10]],
                        },
                    );
                }
            }
            Font {
                height: sf.line_height.max(1.0),
                glyphs,
            }
        };

        ShellFonts {
            large: build_font(&["gamefont_large", "gamefont_large_rema"], 28.0),
            medium: build_font(&["gamefont_medium", "gamefont_medium_rema"], 20.0),
            small: build_font(&["gamefont_small", "gamefont_small_rema"], 16.0),
            tiny: build_font(&["gamefont_tiny", "gamefont_super_tiny"], 14.0),
        }
    }

    /// Drop visible glyphs whose atlas page could not be uploaded (preventing solid white
    /// boxes from slot 1) and fill any missing role from the nearest valid sibling role.
    /// Returns `false` when none of the four roles has any backed visible glyph.
    pub(crate) fn sanitize_shell_fonts(context: &str, fonts: &mut ShellFonts) -> bool {
        const NAMES: [&str; 4] = [
            "gamefont_tiny",
            "gamefont_small",
            "gamefont_medium",
            "gamefont_large",
        ];
        const FALLBACK_ORDER: [[usize; 3]; 4] = [
            [1, 2, 3], // tiny <- small, medium, large
            [2, 0, 3], // small <- medium, tiny, large
            [1, 3, 0], // medium <- small, large, tiny
            [2, 1, 0], // large <- medium, small, tiny
        ];
        let is_visible = |g: &Glyph| g.bounds[0] < g.bounds[2] && g.bounds[1] < g.bounds[3];
        let mut roles = [
            &mut fonts.tiny,
            &mut fonts.small,
            &mut fonts.medium,
            &mut fonts.large,
        ];
        let mut valid = [false; 4];
        for (idx, font) in roles.iter_mut().enumerate() {
            let before = font.glyphs.len();
            font.glyphs.retain(|_, g| g.page > 1 || !is_visible(g));
            let dropped = before - font.glyphs.len();
            if dropped > 0 {
                eprintln!(
                    "{context}: {} dropped {dropped} glyph(s) with missing atlas page",
                    NAMES[idx]
                );
            }
            if let Some(first_page) = font
                .glyphs
                .values()
                .find(|g| is_visible(g) && g.page > 1)
                .map(|g| g.page)
            {
                for g in font.glyphs.values_mut() {
                    if !is_visible(g) && g.page <= 1 {
                        g.page = first_page;
                    }
                }
                valid[idx] = true;
            }
        }
        if !valid.iter().any(|&ok| ok) {
            return false;
        }
        for idx in 0..4 {
            if valid[idx] {
                continue;
            }
            if let Some(donor) = FALLBACK_ORDER[idx].into_iter().find(|&d| valid[d]) {
                eprintln!(
                    "{context}: {} missing usable bitmap atlas; using {}",
                    NAMES[idx], NAMES[donor]
                );
                let cloned = Font {
                    height: roles[donor].height,
                    glyphs: roles[donor].glyphs.clone(),
                };
                *roles[idx] = cloned;
            }
        }
        true
    }

    /// Creates a linear-filtered `CLAMP_TO_EDGE` 2D OpenGL texture from raw RGBA8 bytes.
    /// A client font's coverage as one channel (a quarter of RGBA's memory),
    /// sampled as white with that alpha; mip levels for its smaller sizes.
    pub(super) fn upload_page_font(
        gl: &glow::Context,
        alpha: &[u8],
    ) -> Result<glow::Texture, String> {
        unsafe {
            let texture = gl.create_texture().map_err(|e| e.to_string())?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R8 as i32,
                1024,
                1024,
                0,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(alpha)),
            );
            for (channel, source) in [
                (glow::TEXTURE_SWIZZLE_R, glow::ONE),
                (glow::TEXTURE_SWIZZLE_G, glow::ONE),
                (glow::TEXTURE_SWIZZLE_B, glow::ONE),
                (glow::TEXTURE_SWIZZLE_A, glow::RED),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, channel, source as i32);
            }
            for (name, value) in [
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
            gl.generate_mipmap(glow::TEXTURE_2D);
            gl.bind_texture(glow::TEXTURE_2D, None);
            Ok(texture)
        }
    }

    pub fn upload_rgba(
        gl: &glow::Context,
        width: i32,
        height: i32,
        rgba: &[u8],
    ) -> Result<glow::Texture, String> {
        Self::write_rgba(gl, None, width, height, rgba)
    }

    /// Replace a live HUD atlas in place, or create a new clamped image.
    pub(super) fn write_rgba(
        gl: &glow::Context,
        existing: Option<glow::Texture>,
        width: i32,
        height: i32,
        rgba: &[u8],
    ) -> Result<glow::Texture, String> {
        unsafe {
            let tex = match existing {
                Some(texture) => texture,
                None => gl.create_texture().map_err(|e| e.to_string())?,
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            Ok(tex)
        }
    }
}

impl Drop for ShellHost {
    fn drop(&mut self) {
        self.release_map_load();
    }
}

#[cfg(test)]
mod multiplayer_form_tests {
    use super::*;

    #[test]
    fn stale_map_lists_block_both_instant_action_and_host() {
        let mut maps = ModMaps::default();
        let mut app = ShellApp::new(ShellData::default(), None);
        app.profile.name = "AMBER".into();
        app.execute_host();
        let host = app.take_action().unwrap();
        let solo = ShellAction::LaunchBattle(bfe_shell::launch::BattleRequest::single("abc1", Some("cw")).unwrap());
        let reader = Arc::clone(&maps.reader);
        assert!(maps.blocks_launch(&solo));
        drop(reader);
        assert!(!maps.blocks_launch(&solo));
        maps.invalidate();
        assert!(maps.blocks_launch(&host));
        assert!(maps.blocks_launch(&solo));
    }

    // The map box says which missions play on which version of a map a mod remade, and nothing of a
    // map no mod remade.
    #[test]
    fn a_remade_map_says_which_missions_use_it() {
        let root = tempfile::tempdir().unwrap();
        let (library, mods) = (root.path().join("library"), root.path().join("mods"));
        let write = |path: PathBuf, text: String| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let mut missions = Vec::new();
        for (map, world) in [("qq1", "remade"), ("qq2", "stock")] {
            let file = |world: &str, script: &str| format!(r#"{{"family":"swbf2","world":"{world}","missions":{{"{script}":{{}}}}}}"#);
            write(library.join(format!("swbf2/.content/maps/{map}/map.json")), file("stock", &format!("{map}c_con")));
            write(mods.join(format!("invented/prepared/1/swbf2/.content/maps/{map}/map.json")), file(world, &format!("{map}k_con")));
            missions.push(serde_json::json!({"id": format!("swbf2/{map}:k:con"), "map": map, "mapName": map, "era": "k", "mode": "con", "script": format!("{map}k_con")}));
        }
        let record = serde_json::json!({"id": "invented", "name": "Invented Pack", "game": "swbf2", "preparedHash": "a".repeat(64), "preparedGeneration": 1, "missions": missions});
        write(mods.join("invented").join(bfe_content::mods::MOD_RECORD_FILE), record.to_string());
        write(mods.join(bfe_content::mods::MOD_STATE_FILE), r#"{"schema":1,"enabled":["invented"]}"#.into());

        let mut maps = ModMaps::default();
        let compared = |maps: &mut ModMaps| (0..500).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let remade = maps.take_remade();
            maps.remade.is_none().then_some(remade)
        }).expect("the comparison ends");
        // A battle never waits for it, and a list made anew meanwhile has it done again.
        maps.start_remade(Some(&library), mods.clone(), None);
        assert!(maps.remade.is_some() && maps.status().is_none());
        maps.invalidate();
        assert_eq!(compared(&mut maps), None);
        assert!(maps.remade.is_none());
        maps.start_remade(Some(&library), mods.clone(), None);
        let remade = compared(&mut maps).expect("the maps were compared");
        let mut app = ShellApp::new(ShellData::default(), None);
        app.remade_maps = remade;
        let note = |family: GameFamily, id: &str| {
            map_note(&app, Some(&bfe_shell::screens::picker::PickMap {
                family, id: id.into(), name: String::new(), label_color: None, title: String::new(), line: String::new(),
                eras: Vec::new(), modes: Vec::new(), mod_name: None, picture: None,
            }))
        };
        let expected = super::super::text_language::caption(
            "Missions from {mod} use a separate version of this map. The original missions use the original map."
        );
        assert_eq!(note(GameFamily::Swbf2, "qq1"), Some(expected.replace("{mod}", "Invented Pack")));
        assert_eq!(note(GameFamily::Swbf2, "qq2"), None);
        assert_eq!(note(GameFamily::Swbf1, "qq1"), None);
    }

    #[test]
    fn map_notes_follow_the_missions_this_menu_offers() {
        use bfe_shell::screens::picker::{PickMap, PickMode};
        let mut app = ShellApp::new(ShellData::default(), None);
        for mode in ["con", "ctf"] {
            app.data.later_texts.missing_features.insert(
                format!("swbf2/qq3:k:{mode}"), ("Invented {features} Pack".into(), "changing the fog (SetFogEnable)".into()),
            );
        }
        let mut map = PickMap {
            family: GameFamily::Swbf2, id: "qq3".into(), name: String::new(), label_color: None,
            title: String::new(), line: String::new(), mod_name: None, picture: None,
            eras: vec![("k".into(), "K".into())], modes: Vec::new(),
        };
        for (code, label) in [("con", "CON"), ("ctf", "Flags {mod}")] {
            map.modes.push(PickMode {
                code: code.into(), label: label.into(), help: String::new(),
                eras: vec!["k".into()], playable: vec!["k".into()],
            });
        }
        let note = map_note(&app, Some(&map)).unwrap();
        for part in ["Invented {features} Pack", "CON (K), Flags {mod} (K)", "changing the fog (SetFogEnable)"] {
            assert_eq!(note.matches(part).count(), 1, "{note}");
        }
        map.modes[1].playable.clear();
        assert!(!map_note(&app, Some(&map)).unwrap().contains("Flags"));
        map.modes[0].playable = vec!["cw".into()];
        assert_eq!(map_note(&app, Some(&map)), None);
    }

    #[test]
    fn a_held_enter_answers_direct_connection_once() {
        let mut browser = bfe_online::browser::ServerBrowser::default();
        let mut app = ShellApp::new(ShellData::default(), None);
        app.unlock_gate();
        app.push_screen(ScreenId::Multiplayer);
        assert!(!ignore_direct_repeat(&app, "Enter", true));
        app.push_screen(ScreenId::DirectConnect);
        app.direct_connect_draft = "127.0.0.1".into();
        app.direct_port_draft = "0".into();
        // As the window sends them: the first press, then its repeats.
        let mut hold = |app: &mut ShellApp, key: &str| {
            for repeat in [false, true, true] {
                if !ignore_direct_repeat(app, key, repeat) {
                    app.handle_key(key, false, false, false, &mut browser);
                }
            }
        };
        for (field, key) in [(0, "Enter"), (1, "Enter"), (2, "Enter"), (2, " "), (3, " ")] {
            app.direct_field = field;
            hold(&mut app, key);
            assert!(app.popup.is_some(), "{field}: the refused port has its message");
            hold(&mut app, key);
            assert!(app.popup.is_none(), "{field}: the key that closed the message connected again");
            assert_eq!(app.current_screen(), ScreenId::DirectConnect);
        }
        // Other held keys still repeat: deleting, and a space in a box.
        app.direct_field = 1;
        assert!(!ignore_direct_repeat(&app, "Backspace", true) && !ignore_direct_repeat(&app, " ", true));
    }

    #[test]
    fn a_password_join_survives_a_running_and_failed_refresh() {
        use bfe_shell::screens::password::Secret;
        let mut maps = ModMaps::default();
        let mut app = ShellApp::new(ShellData::default(), None);
        app.execute_host();
        let Some(ShellAction::LaunchMultiplayer(mut remote)) = app.take_action() else { panic!() };
        remote.server_id = "listed-server".into();
        for during in [true, false] {
            app.ask_password(remote.clone(), "Locked".into(), None);
            app.password_edited("let me in");
            app.password_submit();
            if during {
                let (tx, rx) = mpsc::channel();
                maps.active = Some(MapRefresh { generation: maps.generation, work: Default::default(), rx });
                assert!(maps.take_action(&mut app).is_none());
                assert!(pending_join(&app));
                assert!(ignore_join_repeat(&app, true));
                assert!(!ignore_join_repeat(&app, false));
                drop(tx);
                assert!(maps.take_update().is_none());
            }
            assert!(maps.failed);
            let action = maps.take_action(&mut app).expect("original join");
            assert!(!ignore_join_repeat(&app, true));
            assert!(!maps.blocks_launch(&action));
            let ShellAction::LaunchMultiplayer(join) = action else { panic!() };
            assert_eq!(join.server_id, remote.server_id);
            assert_eq!(join.password, Some(Secret::new("let me in")));
            assert!(maps.take_action(&mut app).is_none());
        }
        maps.invalidate();
        let action = ShellAction::LaunchMultiplayer(remote);
        assert!(!maps.blocks_launch(&action));
    }

    #[test]
    fn only_the_current_map_generation_can_publish() {
        let mut maps = ModMaps::default();
        for obsolete in [true, false] {
            let (tx, rx) = mpsc::channel();
            maps.dirty = false;
            maps.active = Some(MapRefresh { generation: maps.generation, work: Default::default(), rx });
            if obsolete {
                maps.invalidate();
            }
            let status = ModStatus { credits: vec![], classic_only: false, outdated: vec![], left_out: vec![], to_update: vec![] };
            tx.send(ModMenus { data: ShellData::default(), status, roots: None, holds: Vec::new() }).unwrap();
            assert_eq!(maps.take_update().is_none(), obsolete);
            assert_eq!(maps.status().is_some(), obsolete);
        }
    }

    #[test]
    fn the_menus_open_while_a_large_mod_is_still_read() {
        let update = || ModMenus {
            data: ShellData::default(),
            status: ModStatus { credits: vec!["Pack".into()], classic_only: false, outdated: vec![], left_out: vec![], to_update: vec![] },
            roots: None,
            holds: Vec::new(),
        };
        let mut maps = ModMaps::default();
        let (tx, rx) = mpsc::channel();
        maps.active = Some(MapRefresh { generation: 0, work: Default::default(), rx });
        assert!(!maps.menus_can_load(), "a small mod is waited for");
        maps.waited = Instant::now().checked_sub(MODS_WAIT);
        assert!(maps.menus_can_load() && maps.ready.is_none(), "a large one is not");
        // Its maps come later: until then what needs the list waits and online play does not.
        assert_eq!(maps.status(), Some("Updating the map list..."));
        tx.send(update()).unwrap();
        assert!(maps.take_update().is_some() && maps.status().is_none());

        let (tx, rx) = mpsc::channel();
        maps.active = Some(MapRefresh { generation: 0, work: Default::default(), rx });
        assert!(!maps.menus_can_load());
        tx.send(update()).unwrap();
        assert!(maps.menus_can_load() && maps.ready.is_some(), "read in time: shown from the first frame");
        maps.invalidate();
        assert!(maps.ready.is_none(), "not once the mods changed");
    }

    #[test]
    fn the_mods_screen_and_a_join_stop_a_running_read_of_the_mods() {
        let mut maps = ModMaps::default();
        maps.pause();
        assert!(!maps.dirty, "nothing to stop");
        let work = Arc::new(ModWork::default());
        let (tx, rx) = mpsc::channel::<ModMenus>();
        let reader = Arc::clone(&maps.reader);
        maps.active = Some(MapRefresh { generation: 0, work: Arc::clone(&work), rx });
        assert!(!maps.held_elsewhere(), "its own reader is no reason to keep Classic only from the player");
        maps.pause();
        assert!(work.is_stopped() && maps.dirty && maps.busy(), "read again afterwards, and not before it has let go");
        let generation = maps.generation;
        maps.pause();
        assert_eq!(maps.generation, generation);
        drop((tx, reader));
        assert!(maps.take_update().is_none() && !maps.busy() && maps.dirty);
        let _removal = Arc::clone(&maps.reader);
        assert!(maps.held_elsewhere());
    }

    #[test]
    fn voice_languages_require_a_marker_for_the_selected_game() {
        let root = tempfile::tempdir().unwrap();
        let later = root.path().join("swbf2/.content");
        let voices = later.join("audio/voices");
        std::fs::create_dir_all(voices.join("de/ready.json")).unwrap();
        std::fs::create_dir_all(voices.join("fr")).unwrap();
        assert_eq!(prepared_voice_languages(&later, ["de", "fr"]), [false, false]);
        std::fs::write(voices.join("fr/ready.json"), "{}").unwrap();
        let first = root.path().join("audio/voices/es");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::write(first.join("ready.json"), "{}").unwrap();
        assert_eq!(prepared_voice_languages(&later, ["de", "fr"]), [false, true]);
        assert_eq!(prepared_voice_languages(root.path(), ["en", "de", "fr", "it", "es"]), [false, false, false, false, true]);
    }

    #[test]
    fn leaving_a_battle_closes_capture_and_restores_the_shell_options() {
        use bfe_interface::{widgets::WidgetAction, MenuInputEvent, Settings};
        let mut options = OptionsController::new(Settings::new(), OptionsContext { in_battle: true, ..Default::default() });
        options.open_page("controls");
        options.apply_event(MenuInputEvent::Action(WidgetAction::StartRebind {
            tab: "infantry".into(), action: "presses.jump".into(), label: "Test jump".into(),
        }));
        assert!(options.stack.top().unwrap().key_capture.is_some());
        let mut front = Some(OptionsContext::default());
        assert!(!finish_battle_options(&mut options, &mut front, None));
        assert!(!finish_battle_options(&mut options, &mut front, Some(bfe_family::GameFamily::Swbf1)));
        assert!(finish_battle_options(&mut options, &mut front, Some(bfe_family::GameFamily::Swbf2)));
        assert!(options.stack.is_empty() && front.is_none());
        assert!(!options.context.in_battle);
    }

    #[test]
    fn declining_notice_then_changing_source_never_queries_online() {
        let mut browser = LiveServerBrowser::new(None, false);
        // Source changes reset presentation state; they must not grant consent.
        browser.inner.set_source(Source::Lan);
        browser.inner.set_source(Source::Internet);
        browser.trigger_refresh();
        assert_eq!(browser.state(), &BrowserState::Notice);
        assert!(browser.rx.is_none());
    }
    #[test]
    fn host_launch_uses_the_browser_fields_and_one_mission() {
        let cfg = HostConfig {
            server_name: "Custom battle".into(),
            side: "imp".into(),
            relay_policy: "never".into(),
            ..HostConfig::default()
        };
        let options = host_options_from_shell(&cfg);
        assert_eq!(options.name, "Custom battle");
        assert_eq!(options.max_players, 8, "a host who never chose a player count gets the released page's 8");
        assert_eq!(options.relay, RelayPolicy::Never);
        assert_eq!(options.effective_rotation(), vec!["swbf1/nab2:imp:conquest"]);
        assert_eq!(options.ai_units_per_team, None, "the game's 16 is not written");
    }

    // The host page's password reaches the server's options (for its environment) and the host's
    // own join; no value that holds a password prints it, in a log line (Debug, either form) or in
    // the message a panic prints (what a crash report is made of here: no crash reporter collects
    // more than that message and a backtrace of function names).
    #[test]
    fn a_password_is_never_printed_in_a_log_or_a_crash_message() {
        use bfe_shell::screens::password::Secret;
        const TYPED: &str = "open sesame";
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        app.profile.name = "AMBER".into();
        app.host_config.password = Secret::new(TYPED);
        let options = host_options_from_shell(&app.host_config);
        assert_eq!(options.password.as_ref().map(|p| p.reveal()), Some(TYPED));
        app.execute_host();
        let Some(bfe_shell::screens::ShellAction::LaunchMultiplayer(own)) = app.take_action() else {
            panic!("the host joins its own server");
        };
        assert_eq!(own.password.as_ref().map(Secret::reveal), Some(TYPED), "no prompt for the host's own server");
        app.ask_password(own.clone(), "Locked".into(), None);
        app.password_edited(TYPED);
        let action = super::super::slint_mp::MpAction::HostPasswordEdited(Secret::new(TYPED));
        let shown = [
            format!("{own:?}{own:#?}"),
            format!("{:?}{:#?}", app.password_prompt, app.password_prompt),
            format!("{:?}{:#?}", app.host_config, app.host_config),
            format!("{options:?}{options:#?}"),
            format!("{action:?}"),
            serde_json::to_string(&own).unwrap(),
            serde_json::to_string(&app.host_config).unwrap(),
        ];
        for text in &shown {
            assert!(!text.contains(TYPED), "printed: {}", text.len());
        }
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| panic!("crashed while joining {own:?} from {:?}", app.host_config)));
        let message = crashed.err().and_then(|payload| payload.downcast::<String>().ok()).expect("a panic message");
        assert!(message.contains("crashed while joining") && !message.contains(TYPED));
    }

    #[test]
    fn the_human_only_hero_setting_reaches_local_battles_and_the_host_config() {
        use bfe_shell::screens::match_pages::{hero_rule, set};
        use std::path::Path;
        let mut cfg = HostConfig::default();
        let rules = |cfg: &HostConfig| {
            let options = host_options_from_shell(cfg);
            options.to_server_config_json(Path::new("engine"), Path::new("content"), 18451, "")["modeRules"].clone()
        };
        assert!(!crate::app::battle::hero_settings(&hero_rule(&cfg.settings)).humans_only);
        assert!(rules(&cfg).get("heroHumansOnly").is_none());
        set(&mut cfg.settings, "heroHumansOnly", 0);
        set(&mut cfg.settings, "heroAssign", 1);
        let local = crate::app::battle::hero_settings(&hero_rule(&cfg.settings));
        assert!(local.humans_only);
        assert_eq!(local.assign, bfe_sim::battle::rules::hero_award::HeroAssign::Worst);
        let hosted = rules(&cfg);
        assert_eq!(hosted["heroHumansOnly"], 1);
        assert_eq!(hosted["heroAssign"], 1);
    }

    #[test]
    fn scenario_rules_follow_host_shuffle_into_the_dedicated_config() {
        use bfe_online::scenario::Scenario;
        use bfe_shell::{launch::PlaylistEntry, screens::match_pages::set};
        let make = |id, label: &str, heroes| {
            let mut entry = PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "yard", Some("gcw"), "con");
            entry.scenario = Some(Scenario { id, label: label.into(), heroes: Some(heroes), ..Scenario::default() });
            entry
        };
        let mut cfg = HostConfig {
            playlist: vec![make(1, "Day", true), make(2, "Night", false), PlaylistEntry::new("hill", Some("cw"))],
            ..HostConfig::default()
        };
        for shuffle in [0, 1] {
            set(&mut cfg.settings, "mapOrder", shuffle);
            let host = host_options_from_shell(&cfg);
            host.validate().unwrap();
            let wire = serde_json::to_string(&host).unwrap();
            assert_eq!(host, serde_json::from_str::<HostOptions>(&wire).unwrap());
            let saved = host.to_server_config_json(Path::new("."), Path::new("."), 18451, "");
            let mut server = bfe_server::config::ServerConfig::from_json_value(&saved).unwrap();
            assert_eq!(server.rotation, host.playlist);
            for _ in 0..server.rotation.len() {
                let entry = &server.rotation[0];
                let base = bfe_server::config::query_for_rotation(entry, &server.ai).unwrap();
                let query = bfe_server::config::with_ai_settings(&base, &server);
                match server.active_scenario() {
                    None => assert!(entry.contains("hill") && !query.contains("heroes=")),
                    Some(s) => {
                        assert!(entry.contains("yard"));
                        assert_eq!(s.label, if s.id == 1 { "Day" } else { "Night" });
                        assert_eq!(bfe_server::world_worker::parse_admit_options(&query, "").heroes, s.id == 1);
                    }
                }
                server.rotate_to(1);
            }
        }
        cfg.playlist = vec![PlaylistEntry::new("hill", Some("cw"))];
        let plain = host_options_from_shell(&cfg).to_server_config_json(Path::new("."), Path::new("."), 18451, "");
        assert!(plain.get("rotationScenarios").is_none());
        assert!(plain.get("mapVote").is_none());
        for (i, name) in [(1, "maps"), (2, "playAgain"), (3, "random"), (4, "both")] {
            set(&mut cfg.settings, "mapVote", i);
            let host = host_options_from_shell(&cfg);
            let saved = host.to_server_config_json(Path::new("."), Path::new("."), 18451, "");
            assert_eq!(saved["mapVote"], name);
            let server = bfe_server::config::ServerConfig::from_json_value(&saved).unwrap();
            assert_eq!(server.map_vote, host.map_vote);
            assert_eq!(server.to_json_value()["mapVote"], name);
        }
    }

    #[test]
    fn a_playlist_of_both_games_becomes_the_servers_rotation_with_its_rules() {
        use bfe_shell::{launch::PlaylistEntry, screens::match_pages::set};
        let mut cfg = HostConfig {
            playlist: vec![
                PlaylistEntry::new("moss", Some("gcw")),
                PlaylistEntry::with_family_and_mode(bfe_family::GameFamily::Swbf2, "dune7", Some("gcw"), "eli"),
            ],
            ..HostConfig::default()
        };
        for (id, value) in [("aiType", 1), ("teamDamage", 1), ("teams", 1), ("aiDifficulty", 1), ("maxPlayers", 12), ("aiUnits", 8)] {
            set(&mut cfg.settings, id, value);
        }
        let options = host_options_from_shell(&cfg);
        assert_eq!(options.effective_rotation(), vec!["swbf1/moss:all:conquest", "swbf2/dune7:gcw:eli"]);
        assert_eq!(options.bots.as_deref(), Some("classic"));
        assert_eq!((options.friendly_fire, options.max_players, options.ai_units_per_team), (Some(false), 12, Some(8)));
        // Spawn protection: Off writes nothing; seconds reach the server.
        assert_eq!(options.spawn_protection, None);
        set(&mut cfg.settings, "spawnProtection", 5);
        assert_eq!(options.spawn_wave, None);
        set(&mut cfg.settings, "spawnWave", 5);
        assert_eq!(host_options_from_shell(&cfg).spawn_wave, Some(5));
        set(&mut cfg.settings, "spawnWave", 0);
        assert_eq!(host_options_from_shell(&cfg).spawn_wave, Some(0));
        set(&mut cfg.settings, "spawnWave", 15);
        assert_eq!(host_options_from_shell(&cfg).spawn_protection, Some(5));
        set(&mut cfg.settings, "spawnProtection", 0);
        // Hold Bots at Start: Off writes nothing; the two holds and the countdown's seconds
        // reach the server, the seconds with the countdown only.
        assert_eq!((options.bot_hold.as_deref(), options.bot_hold_seconds), (None, None));
        set(&mut cfg.settings, "botHold", 1);
        let first = host_options_from_shell(&cfg);
        assert_eq!((first.bot_hold.as_deref(), first.bot_hold_seconds), (Some("firstPlayer"), None));
        set(&mut cfg.settings, "botHold", 2);
        let countdown = host_options_from_shell(&cfg);
        assert_eq!((countdown.bot_hold.as_deref(), countdown.bot_hold_seconds), (Some("countdown"), Some(10)));
        set(&mut cfg.settings, "botHoldSeconds", 25);
        assert_eq!(host_options_from_shell(&cfg).bot_hold_seconds, Some(25));
        set(&mut cfg.settings, "botHold", 0);
        // The mode pages: limits as shown; a mode's AI units only once changed on its page.
        assert_eq!((options.mode_rules.conquest_timer, options.mode_rules.conquest_reinforcements, options.mode_rules.hunt_timer), (Some(0), Some(100), Some(5)));
        assert_eq!((options.mode_rules.conquest_ai_units, options.mode_rules.assault_ai_units), (None, None));
        set(&mut cfg.settings, "assAiUnits", 4);
        assert_eq!(host_options_from_shell(&cfg).mode_rules.assault_ai_units, Some(4));
        set(&mut cfg.settings, "ctfAiUnits", 9);
        set(&mut cfg.settings, "ctfScore", 7);
        set(&mut cfg.settings, "ctfTimer", 3);
        let flags = host_options_from_shell(&cfg).mode_rules;
        assert_eq!((flags.ctf_ai_units, flags.ctf_score, flags.ctf_timer), (Some(9), Some(7), Some(3)));
        assert_eq!(options.team_assignment, Some(bfe_desktop::host::TeamAssignment::PlayerSelect));
        assert_eq!(options.ai_difficulty, Some(AiDifficulty::Hard));
        set(&mut cfg.settings, "aiUnits", 0);
        assert_eq!(host_options_from_shell(&cfg).bots.as_deref(), Some("off"), "no AI units: no bots at all");
        set(&mut cfg.settings, "mapOrder", 1);
        let mut shuffled = host_options_from_shell(&cfg).playlist;
        shuffled.sort();
        assert_eq!(shuffled, vec!["swbf1/moss:all:conquest", "swbf2/dune7:gcw:eli"], "Random Order keeps every battle");
    }

    /// Runs the released 2004 movie search in a child process whose environment and home
    /// this test sets, so that only the function's external inputs are controlled.
    #[cfg(unix)]
    #[test]
    fn the_2004_movie_candidates_keep_the_released_order_with_a_given_environment() {
        const CHILD: &str = "BFE_TEST_MOVIE_CANDIDATES_ROOT";
        // Where the child writes its answer (the test harness's own lines share its output).
        const ANSWER: &str = "BFE_TEST_MOVIE_CANDIDATES_ANSWER";
        let paths = |root: &Path| {
            let user_data = root.join("user-data");
            bfe_desktop::paths::DesktopPaths {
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
            }
        };
        if let (Some(root), Some(answer)) = (std::env::var_os(CHILD), std::env::var_os(ANSWER)) {
            let root = PathBuf::from(root);
            let store = AppSettingsStore::load(paths(&root));
            let lines: Vec<String> = movie_game_candidates(&root.join("content"), &store)
                .iter()
                .map(|candidate| candidate.display().to_string())
                .collect();
            std::fs::write(answer, lines.join("\n")).unwrap();
            return;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "bfe-shell-movie-candidates-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("user-data")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("content")).unwrap();
        std::fs::write(
            root.join("user-data").join("desktop-settings.json"),
            serde_json::json!({"gameDir": root.join("picked")}).to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("content").join(".prepare.json"),
            serde_json::json!({"game": root.join("recorded")}).to_string(),
        )
        .unwrap();
        let name = format!(
            "{}::the_2004_movie_candidates_keep_the_released_order_with_a_given_environment",
            module_path!().split_once("::").unwrap().1
        );
        let run = |game_dir: Option<&Path>, answer: &str| {
            let answer = root.join(answer);
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([name.as_str(), "--exact", "--test-threads=1"])
                .env_clear()
                .env(CHILD, &root)
                .env(ANSWER, &answer)
                .env("HOME", root.join("home"));
            if let Some(dir) = game_dir {
                child.env("BFE_GAME_DIR", dir);
            }
            let output = child.output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let candidates: Vec<PathBuf> = std::fs::read_to_string(&answer)
                .unwrap_or_default()
                .lines()
                .map(PathBuf::from)
                .collect();
            (candidates, text)
        };
        let (with_env, text) = run(Some(&root.join("from-environment")), "answer-with-environment");
        let (without, _) = run(None, "answer-without");
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            with_env,
            vec![root.join("from-environment"), root.join("picked"), root.join("recorded")],
            "{text}"
        );
        assert_eq!(without, vec![root.join("picked"), root.join("recorded")]);
    }

}

/// Planet title shown on the 2004 loading screen. Stock maps keep `planet_name`
/// unchanged; a 2004 mod map whose id does not match a stock planet falls back
/// to its display name instead of its raw short map id.
fn loading_planet_name(map: &ShellMap, strings: &BTreeMap<String, String>) -> String {
    let name = planet_name(&map.id, strings, map.load.as_ref());
    if map.mod_id.is_some() && name.eq_ignore_ascii_case(&map.id) && !map.name.is_empty() {
        map.name.to_ascii_uppercase()
    } else {
        name
    }
}

#[cfg(test)]
mod loading_overlay_tests {
    use super::*;
    use bfe_shell::data::MapLoad;

    #[test]
    fn mod_refresh_notice_names_the_mod_once_and_clears_when_the_player_fixes_it() {
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let mut notice = ModRefreshNotice::default();
        notice.update(names(&["Example\nPatch", "Example Map"]), vec![], vec![]);
        assert_eq!(notice.pending.take().unwrap(), "Battlefront II plays in Classic mode until Example Patch and Example Map are prepared again. \
            Open MODS to prepare them or turn them off.");
        notice.update(names(&["Example\nPatch", "Example Map"]), vec![], vec![]);
        assert!(notice.pending.is_none(), "told once");
        notice.update(vec![], names(&["Better Sides"]), vec![]);
        assert_eq!(notice.pending.take().unwrap(), "Better Sides is not ready and left out of battles. Open MODS to prepare it.");
        notice.update(names(&["A"]), names(&["B", "C", "D", "E"]), vec![]);
        let both = notice.pending.take().unwrap();
        assert!(both.contains("until A is prepared") && both.contains("B, C and 2 other mods are not ready"), "{both}");
        notice.update(vec!["雪".repeat(500)], vec![], vec![]);
        assert!(notice.pending.as_ref().unwrap().chars().count() < 250);
        notice.update(vec![], vec![], names(&["Hero Pack"]));
        assert_eq!(notice.pending.take().unwrap(), "This version updates maps or soldiers in Hero Pack. Open MODS to prepare it again.");
        notice.update(vec![], vec![], vec![]);
        assert!(notice.pending.is_none());
    }

    fn shell_map(id: &str, name: &str, mod_id: Option<&str>, planet: Option<&str>) -> ShellMap {
        ShellMap {
            family: GameFamily::Swbf1,
            id: id.into(),
            name: name.into(),
            title_resolved: !name.is_empty(),
            name_key: None,
            extracted: Some(true),
            eras: BTreeMap::new(),
            fly: None,
            load: planet.map(|p| MapLoad {
                planet: Some(p.into()),
                planet_key: None,
                stages: Vec::new(),
            }),
            mod_id: mod_id.map(str::to_string),
            mod_name: mod_id.map(|_| "Invented Mod".to_string()),
            mod_authors: Vec::new(),
        }
    }

    #[test]
    fn battle_loading_retains_both_planet_labels_including_before_online_retarget() {
        for title in ["", "WORLD"] {
            assert_eq!(planet_overlay(loading_screen_for(GameFamily::Swbf1), title, "LOADING"),
                       Some((title.into(), "LOADING".into())));
            assert_eq!(planet_overlay(loading_screen_for(GameFamily::Swbf2), title, "LOADING"), None);
        }
    }

    #[test]
    fn shell_fonts_recover_mixed_case_blank_sentinels_partial_pages_and_missing_roles() {
        let common = serde_json::json!({
            "textures": {
                "sheet0": "textures/sheet0.png"
            },
            "fonts": {
                "GameFont_Medium": {
                    "lineHeight": 23,
                    "pages": ["Sheet0", "MissingSheet"],
                    "glyphs": [
                        [65, 0, 10, 0, 8, 2, 16, 0.0, 0.0, 0.5, 0.5],
                        [32, 255, 5, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0],
                        [228, 1, 10, 0, 8, 2, 16, 0.0, 0.0, 0.5, 0.5]
                    ]
                }
            }
        });
        let data = bfe_shell::data::read_shell_data(None, Some(&common), None);
        let mut fonts = ShellHost::load_fonts(&data, &mut |url| {
            (url == "/common/textures/sheet0.png").then_some((19, 64, 64))
        });
        assert!(ShellHost::sanitize_shell_fonts("test", &mut fonts));
        for role in [&fonts.tiny, &fonts.small, &fonts.medium, &fonts.large] {
            assert_eq!(role.glyphs[&65].page, 19);
            assert_eq!(role.glyphs[&32].advance, 5.0);
            assert_eq!(role.glyphs[&32].page, 19);
            assert!(!role.glyphs.contains_key(&228), "unbacked visible glyph must not bind to solid slot 1");
        }

        // Completely unbacked fonts return false so the caller keeps its built-in fallback.
        let mut broken = ShellHost::load_fonts(&data, &mut |_| None);
        assert!(!ShellHost::sanitize_shell_fonts("test", &mut broken));
    }

    #[test]
    fn mod_map_loading_planet_falls_back_to_display_name_without_affecting_stock() {
        let strings = BTreeMap::new();
        assert_eq!(
            loading_planet_name(&shell_map("bes2", "Bespin: Cloud City", None, None), &strings),
            "BESPIN"
        );
        assert_eq!(
            loading_planet_name(&shell_map("zz1", "Unknown Stock", None, None), &strings),
            "ZZ1",
            "stock map fallback stays unchanged"
        );
        assert_eq!(
            loading_planet_name(&shell_map("qq1", "Quarry: Outpost", Some("quarry-mod"), None), &strings),
            "QUARRY: OUTPOST"
        );
        assert_eq!(
            loading_planet_name(&shell_map("nab9", "Naboo: Palace Yard", Some("naboo-mod"), None), &strings),
            "NABOO"
        );
        assert_eq!(
            loading_planet_name(&shell_map("qq2", "", Some("empty-name-mod"), None), &strings),
            "QQ2"
        );
        assert_eq!(
            loading_planet_name(&shell_map("qq3", "Quarry: Mesa", Some("planet-mod"), Some("QUARRY PRIME")), &strings),
            "QUARRY PRIME"
        );
    }
}
