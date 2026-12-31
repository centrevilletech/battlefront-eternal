// Classic in-battle pause menu (`ifs_pausemenu`), confirm popups, and `still_command`.
//
// Ports `src/pause/index.js`,
// `src/menus/popup.js`, and `stillCommand`.
//
// Key design invariants from the 2004 game (`ifs_pausemenu`):
// - The main pause menu stack sits at safe-area anchor `(0.6, 0.5)` with `y = 20` and a
//   25-degree Y-axis 3D tilt (`rot_y_deg = 25.0`), without dimming the frozen world behind it.
// - Its horizontal container offset (`rows_shift`) is computed from `LIST_COUNT = 11` (which
//   includes the 5 hidden PC debug/console/friends rows in the original Lua script) rather than
//   the number of visible rows, while individual button bar widths (`row_bars`) step outward
//   to the vertical midpoint and back in across the `n` visible rows.
// - Every destructive choice (`RESPAWN`, `RESTART MISSION`, `QUIT`, `EXIT TO <system>`) pushes a
//   `Confirm` popup with `focused_button = 1` (`NO`) focused by default (`focus = "no"` in
//   `src/menus/popup.js`) so an accidental double-tap on `Enter` or `Space` never aborts a match.
// - Pressing `Escape` to close the main pause menu sets `resume_on_release = true` and waits for
//   the `Escape` keyup before closing (`LOCK_GRACE = 0.25s` also ignores an `Escape` keydown that
//   arrived right after a client pointer-unlock caused by that same physical key press).

use super::overrides::{with_settings, PauseSettingsLookup};
use crate::scoreboard::PlayerListRow;
use crate::shapes::{
    inside_quad, BattleUiSurface, GameFamily, GameFamilyError, TitleIntro, FONT_NAME_MEDIUM, W,
};

/// Pause menu layout constants (`LAYOUT`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PauseLayoutConfig {
    /// Safe-area anchor `[rx, ry]` (`[0.6, 0.5]` in `ifs_pausemenu`).
    pub at: [f64; 2],
    /// Vertical offset in interface units below the safe-area anchor (`20.0`).
    pub y: f64,
    /// Y-axis 3D rotation in degrees (`25.0`), tilting the button stack in perspective.
    pub rot_y_deg: f64,
    /// Font name used for the title bar and menu rows (`"gamefont_medium"`).
    pub font: &'static str,
    /// Base width of the top and bottom row bars before per-row pitch stepping (`260.0`).
    pub width: f64,
    /// Vertical spacing added to the font line height to form the row pitch (`5.0`).
    pub y_spacing: f64,
}

/// Default Classic pause menu layout (`LAYOUT`).
pub const LAYOUT: PauseLayoutConfig = PauseLayoutConfig {
    at: [0.6, 0.5],
    y: 20.0,
    rot_y_deg: 25.0,
    font: FONT_NAME_MEDIUM,
    width: 260.0,
    y_spacing: 5.0,
};

/// Selects the pause menu layout for `family` (`MULTIPLAYER.md`).
///
/// Only [`GameFamily::Swbf1`] (2004) is implemented; [`GameFamily::Swbf2`] returns an
/// explicit [`GameFamilyError`] and never silently falls back to the 2004 layout.
pub fn pause_layout_for_family(family: GameFamily) -> Result<PauseLayoutConfig, GameFamilyError> {
    family.require_available()?;
    Ok(LAYOUT)
}

/// Total row count of the 2004 pause menu container, including the 5 hidden console/debug rows (`LIST_COUNT = 11`).
///
/// The original `ifs_pausemenu` defines 11 buttons (5 of which, free camera, player list, console,
/// friends, recent players, are hidden in single-player PC), and `AddVerticalButtons` sizes the
/// container shift from all 11 entries.
pub const LIST_COUNT: usize = 11;

/// Seconds after pointer-unlock during which an `Escape` keydown is treated as the same press (`LOCK_GRACE = 250ms`).
///
/// When the player presses `Escape` while pointer-locked, the client releases pointer lock first
/// (which opens the menu with `opened_by = Some("pointer")`) and then delivers the `Escape` keydown;
/// ignoring `Escape` within `0.25s` prevents that single press from immediately closing the menu.
pub const LOCK_GRACE: f64 = 0.25;

/// Seconds before `"CLICK TO RESUME"` renders while waiting for pointer lock (`PROMPT_DELAY = 0.15s`).
///
/// Avoids flashing `"CLICK TO RESUME"` on a single frame when pointer lock is reacquired immediately.
pub const PROMPT_DELAY: f64 = 0.15;

/// Stagger delay in seconds between consecutive menu row `TitleIntro` animations (`ROW_INTRO = 0.1`).
const ROW_INTRO: f64 = 0.1;

/// Neutral input command packet sent each tick while paused in a network game (`stillCommand`).
///
/// In a multiplayer match the world continues ticking while the local pause menu is open.
/// Sending an explicit neutral command (rather than omitting gamepad axes) is required because
/// the server's `InputMailbox` retains the last gamepad state when a packet omits gamepad data,
/// which would otherwise leave a stick held when entering the menu deflecting the player's unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StillCommand {
    pub kind: &'static str,
    pub tick: u32,
    pub seq: u32,
}

/// Builds a neutral human command sent each tick while paused in a network game (`stillCommand`).
#[inline]
pub const fn still_command(tick: u32, seq: u32) -> StillCommand {
    StillCommand {
        kind: "input",
        tick,
        seq,
    }
}

/// Computes the horizontal container shift for a stack of `count` rows (`rowsShift`).
///
/// Replicates the original `AddVerticalButtons` width progression: starting from `width` (plus
/// one `pitch` when `count` is odd), the bar width grows by `pitch` for each row above `count / 2`
/// and shrinks by `pitch` below `count / 2`. The container is shifted left by `-widest / 2.0`.
pub fn rows_shift(width: f64, pitch: f64, count: usize) -> f64 {
    let mut w = width + if count % 2 == 1 { pitch } else { 0.0 };
    let mut widest = 0.0_f64;
    let half = count / 2;
    for i in 1..=count {
        if i < half {
            w += pitch;
        } else if i > half {
            w -= pitch;
        }
        widest = widest.max(w);
    }
    -widest / 2.0
}

/// Computed bar width and right-end flip flag for a visible row (`rowBars`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowBarSpec {
    /// Width of the stretched middle bar piece (`buttonmid`) before adding the 5-unit pad.
    pub width: f64,
    /// Whether the right-end diagonal cap (`buttonright`) is vertically flipped (`i > n / 2`),
    /// forming a convex chevron silhouette along the right edge of the button stack.
    pub flipped: bool,
}

/// Computes bar widths and flip flags for `n` visible rows (`rowBars`).
///
/// Mirrors `ShowHideVerticalButtons`: rows `1..=n/2` widen by `pitch` per row with an unflipped
/// right cap, the middle row holds peak width, and rows past `n / 2` narrow by `pitch` per row
/// with a vertically flipped right cap.
pub fn row_bars(width: f64, pitch: f64, n: usize) -> Vec<RowBarSpec> {
    let half = n / 2;
    let mut out = Vec::with_capacity(n);
    let mut w = width;
    for i in 1..=n {
        out.push(RowBarSpec {
            width: w,
            flipped: i > half,
        });
        if i < half {
            w += pitch;
        } else if i > half {
            w -= pitch;
        }
    }
    out
}

/// Identifies a row on the main pause menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseRowId {
    /// `SUBMIT BUG REPORT`: this program's own row, above the game's.
    BugReport,
    Resume,
    Options,
    FreeCamera,
    FakeConsole,
    Suicide,
    Restart,
    PlayerList,
    /// `MANAGE SERVER`, for the player whose computer runs the server.
    Manage,
    Quit,
    Exit,
}

/// Identifies a confirmation popup question (`QUESTIONS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    Suicide,
    Restart,
    Quit,
    Exit,
    /// A choice of the MANAGE SERVER pages ([`super::manage::ManageState::asked`]).
    Manage,
}

impl ConfirmKind {
    /// Returns the screen ID matching `src/pause/index.js` (`"confirm-suicide"`, etc.).
    pub fn screen_id(self) -> &'static str {
        match self {
            ConfirmKind::Suicide => "confirm-suicide",
            ConfirmKind::Restart => "confirm-restart",
            ConfirmKind::Quit => "confirm-quit",
            ConfirmKind::Exit => "confirm-exit",
            ConfirmKind::Manage => "confirm-manage",
        }
    }
}

/// The pause OPTIONS sub-menu: GAME, VIDEO, AUDIO, CONTROL and CONTROLLER OPTIONS.
pub const OPTION_ROWS: usize = 5;

/// Active screen on top of the pause menu stack.
///
/// Mirrors the `ScreenStack`: `Main` sits at the bottom of the stack,
/// and activating a row pushes `Confirm`, `Options`, or `PlayerList` on top of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PauseScreenState {
    /// Main angled pause menu (`id: "pause"`).
    Main,
    /// `YES`/`NO` confirmation popup (`id: "confirm-*"`).
    Confirm {
        kind: ConfirmKind,
        message: String,
        /// `0` = `YES`, `1` = `NO` (`NO` is focused by default).
        focused_button: usize,
    },
    /// Options sub-menu (`id: "options"`).
    Options { focused_row: usize },
    FakeConsole(super::FakeConsole),
    /// Network `PLAYER LIST` sub-screen (`id: "playerlist"`).
    PlayerList { selected: usize, first: usize },
    /// Consent and the editable nickname belong to this one visit to the sheet.
    BugReport { focus: usize, credit: bool, nickname: String },
    /// The MANAGE SERVER pages.
    Manage(super::manage::ManagePage),
}

/// Tab order on the report sheet. Skip the nickname when credit is off.
pub const BUG_MESSAGE: usize = 0;
pub const BUG_CREDIT: usize = 1;
pub const BUG_NICKNAME: usize = 2;
pub const BUG_SEND: usize = 3;
pub const BUG_CANCEL: usize = 4;

/// What leaving his own server means for the player who runs it.
pub const LEAVE_HOSTED: &str = "LEAVE THIS BATTLE? YOUR SERVER KEEPS RUNNING FOR THE OTHER PLAYERS.";

/// The row RESUME GAME stands on: the menu opens with it lit, under the bug report row.
pub const RESUME_ROW: usize = 1;

impl PauseScreenState {
    /// Screen identifier matching `MenuScreen.id`.
    pub fn id(&self) -> &'static str {
        match self {
            PauseScreenState::Main => "pause",
            PauseScreenState::Confirm { kind, .. } => kind.screen_id(),
            PauseScreenState::Options { .. } => "options",
            PauseScreenState::FakeConsole(_) => "console",
            PauseScreenState::PlayerList { .. } => "playerlist",
            PauseScreenState::BugReport { .. } => "bugreport",
            PauseScreenState::Manage(_) => "manage",
        }
    }
}

/// Configuration for the `RESTART MISSION` row (`restart` option in `createPauseMenu`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PauseRestartMode {
    /// Default single-player / local battle behavior: navigates to `with_settings(restart_url, settings)`.
    Url(String),
    /// Custom host restart action with optional custom row label and prompt.
    Custom {
        label: Option<String>,
        prompt: Option<String>,
    },
    /// Hidden (`restart: false` for a client connected to a remote server).
    Hidden,
}

/// Configuration for the `RESPAWN` row (`enableRespawn`).
///
/// Supplied by the spawn controller (`pauseRespawn`) to override the row label/prompt if needed
/// and to report whether the local player currently has a living soldier that can suicide/respawn.
#[derive(Clone, Debug, Default)]
pub struct PauseRespawnConfig {
    pub label: Option<String>,
    pub prompt: Option<String>,
    pub available: bool,
}

/// Record of a client navigation triggered by `RESTART MISSION`, `QUIT`, or `EXIT TO <system>` (`menu.leaving`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeavingRecord {
    pub url: String,
    pub why: &'static str,
}

/// Hotspot recorded during `PauseMenu::draw` for pointer hover and clicks.
///
/// Stores the 4 projected screen-plane corners (`[[x, y]; 4]`) after applying the row container's
/// 25-degree Y-axis 3D rotation so [`inside_quad`] hit-tests accurately against angled buttons.
#[derive(Clone, Debug)]
pub struct PauseHotspot {
    pub target: PauseHitTarget,
    pub corners: [[f64; 2]; 4],
}

/// Target of a pause menu hotspot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseHitTarget {
    MainRow(usize),
    OptionRow(usize),
    PlayerRow(usize),
    ConfirmButton(usize),
    BackButton,
}

/// Classic in-battle pause menu (`createPauseMenu`).
pub struct PauseMenu {
    /// Active game family (`Swbf1` 2004 layout; `Swbf2` returns `GameFamilyError`).
    pub family: GameFamily,
    /// Whether the pause menu overlay is currently open (`isOpen`).
    pub is_open: bool,
    /// Timestamp (`self.time`) when `open()` was last called, used with [`LOCK_GRACE`].
    pub opened_at: f64,
    /// Reason string passed to `open(why)` (`"key"` or `"pointer"`).
    pub opened_by: Option<String>,
    /// Set on `Escape` keydown while on `Main`; the menu closes only on the matching `Escape`
    /// keyup so the client does not immediately drop a newly reacquired pointer lock.
    pub resume_on_release: bool,
    /// Elapsed seconds waiting for a pointer-lock click after `close(true)`, or `None`.
    pub waiting_time: Option<f64>,
    /// Accumulated animation clock in seconds (`stack.time`).
    pub time: f64,
    /// Index of the focused row on `PauseScreenState::Main`.
    pub focused_row: usize,
    /// Whether the bottom-left `BACK` button currently holds hover/selection focus.
    pub back_focused: bool,
    /// Active screen stack (`Main` at index 0, plus optional `Confirm`, `Options`, or `PlayerList`).
    pub stack: Vec<PauseScreenState>,
    /// Cursor position in `1024xH` interface coordinates (`stack.pointer`).
    pub pointer: [f64; 2],
    /// Whether the Classic `mousecursor` quad is visible (`stack.pointer.visible`).
    pub pointer_visible: bool,
    /// Master toggle for drawing the software cursor (`stack.showPointer`).
    pub show_pointer: bool,
    /// Optional `RESPAWN` row configuration supplied by the spawn screen (`enableRespawn`).
    pub respawn: Option<PauseRespawnConfig>,
    /// Controls whether `RESTART MISSION` reloads a URL, runs a custom host callback, or hides.
    pub restart_mode: PauseRestartMode,
    /// Target URL navigated to when confirming `QUIT` or falling back from `EXIT TO <system>`.
    pub main_menu_url: String,
    /// Whether the network `PLAYER LIST` row is included on the main pause screen.
    pub show_player_list: bool,
    /// Whether this player runs the server he plays on (the client knows): MANAGE SERVER shows.
    pub show_manage: bool,
    pub manage: super::manage::ManageState,
    /// The client offers a detached view to an on-foot player in offline Battlefront II.
    pub show_free_camera: bool,
    /// Keep the menu paused until the client takes this request and owns the camera.
    pub free_camera_requested: bool,
    /// The life the client offers Fake Console to, only in a live offline 2005 mission.
    pub(super) console_life: Option<[u32; 2]>,
    /// Connected human players displayed on the `PLAYER LIST` sub-screen.
    pub players: Vec<PlayerListRow>,
    // Roster slots live for a match. Names alone aren't unique, and slots can be reused.
    friends: std::collections::BTreeMap<usize, String>,
    /// True while the DOM `#audio-panel` modal is open (`audioPanelOpen()`),
    /// which takes precedence over pause menu `Escape` handling.
    pub audio_panel_open: bool,
    /// The `OPTIONS` hub row (`0..4`: game, video, audio, controls) the player just chose, taken by the
    /// client, which opens that option page over the paused battle.
    pub options_request: Option<usize>,
    /// True while another screen in `setEscapeOwners` (spawn screen or scoreboard) owns `Escape`.
    pub escape_owner_open: bool,
    /// Most recent navigation triggered by `RESTART MISSION`, `QUIT`, or `EXIT TO <system>`.
    pub leaving: Option<LeavingRecord>,
    /// Count of confirmed `RESPAWN` (suicide) actions executed.
    pub respawn_triggered: usize,
    /// Count of confirmed custom host `RESTART MISSION` actions executed.
    pub custom_restart_triggered: usize,
    /// Count of confirmed `EXIT TO <system>` `closeWindow()` calls executed.
    pub window_close_triggered: usize,
    /// Count of SEND presses on the bug report sheet, taken by the client (which sends, or
    /// says why it will not yet).
    pub bug_send_triggered: usize,
    /// A suggestion from the local game profile. The player can change it for one report.
    pub bug_credit_suggestion: String,
    /// A report is being sent (kept by the client): its credit and nickname no longer change.
    pub bug_busy: bool,
    /// Total number of times the pause menu has transitioned from closed to open.
    pub open_events: usize,
    /// History of `resume` booleans passed to each `close(resume)` call.
    pub close_events: Vec<bool>,
    /// Queued UI sound names (`"shell_menu_enter"`, `"shell_menu_accept"`, `"shell_menu_cancel"`, etc.).
    pub sounds: Vec<&'static str>,
    /// `FlashyText` intro animation for the orange `"GAME PAUSED"` header bar.
    pub(crate) title_intro: TitleIntro,
    /// Staggered `FlashyText` intro animations for the up to `LIST_COUNT` (`11`) menu rows.
    pub(crate) row_intros: [TitleIntro; LIST_COUNT],
    /// `FlashyText` intro animation for the bottom-left `"BACK"` button.
    pub(crate) back_intro: TitleIntro,
    /// `FlashyText` intro animation for `"YES"` inside confirmation popups.
    pub(crate) popup_yes_intro: TitleIntro,
    /// `FlashyText` intro animation for `"NO"` inside confirmation popups.
    pub(crate) popup_no_intro: TitleIntro,
    /// Screen-plane bounding quads recorded during the most recent `PauseMenu::draw` pass.
    pub(crate) hotspots: Vec<PauseHotspot>,
}

impl Default for PauseMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl PauseMenu {
    /// Creates a new closed `PauseMenu` with default Classic layout and URLs.
    pub fn new() -> Self {
        Self {
            family: GameFamily::Swbf1,
            is_open: false,
            opened_at: f64::NEG_INFINITY,
            opened_by: None,
            resume_on_release: false,
            waiting_time: None,
            time: 0.0,
            focused_row: 0,
            back_focused: false,
            stack: Vec::with_capacity(4),
            pointer: [512.0, 384.0],
            pointer_visible: true,
            show_pointer: true,
            respawn: None,
            restart_mode: PauseRestartMode::Url("http://localhost/?map=nab2".to_string()),
            main_menu_url: "http://localhost/".to_string(),
            show_player_list: false,
            show_manage: false,
            manage: Default::default(),
            show_free_camera: false,
            free_camera_requested: false,
            console_life: None,
            players: Vec::new(),
            friends: Default::default(),
            audio_panel_open: false,
            options_request: None,
            escape_owner_open: false,
            leaving: None,
            respawn_triggered: 0,
            custom_restart_triggered: 0,
            window_close_triggered: 0,
            bug_send_triggered: 0,
            bug_credit_suggestion: String::new(),
            bug_busy: false,
            open_events: 0,
            close_events: Vec::new(),
            sounds: Vec::with_capacity(8),
            title_intro: TitleIntro::default(),
            row_intros: [TitleIntro::default(); LIST_COUNT],
            back_intro: TitleIntro::default(),
            popup_yes_intro: TitleIntro::default(),
            popup_no_intro: TitleIntro::default(),
            hotspots: Vec::with_capacity(16),
        }
    }

    /// Constructs a `PauseMenu` for `family`, returning [`GameFamilyError`]
    /// if `family` is [`GameFamily::Swbf2`].
    pub fn try_with_family(family: GameFamily) -> Result<Self, GameFamilyError> {
        let _layout = pause_layout_for_family(family)?;
        Ok(Self::new())
    }

    /// Pulse wave `0..1` used by focused Classic buttons and `"CLICK TO RESUME"` (`stack.pulse`).
    #[inline]
    pub fn pulse(&self) -> f64 {
        0.5 + 0.5 * (self.time * 4.0).sin()
    }

    /// Whether `RESUME` is currently waiting for pointer lock (`waiting`).
    #[inline]
    pub fn waiting(&self) -> bool {
        self.waiting_time.is_some()
    }

    /// Whether the HUD should be hidden by the pause overlay (`overlay.hidesHud`).
    ///
    /// While `is_open` is `true`, the HUD hides; while `waiting()` is `true` (`CLICK TO RESUME`),
    /// the HUD remains visible.
    #[inline]
    pub fn hides_hud(&self) -> bool {
        self.is_open
    }

    /// Top screen on the pause stack, if open.
    pub fn top(&self) -> Option<&PauseScreenState> {
        self.stack.last()
    }

    /// Keep selection and private friend marks attached to the same people across respawns.
    pub fn set_players(&mut self, players: Vec<PlayerListRow>) {
        if let Some(PauseScreenState::PlayerList { selected, .. }) = self.stack.last_mut() {
            *selected = self.players.get(*selected)
                .and_then(|old| players.iter().position(|p| p.slot == old.slot && p.name == old.name))
                .unwrap_or_else(|| (*selected).min(players.len().saturating_sub(1)));
        }
        self.friends.retain(|slot, name| {
            players.iter().any(|p| p.slot == *slot && p.human && !p.local && p.name.trim() == name)
        });
        self.players = players;
    }

    /// A friend marker never follows a name to a different slot or another match.
    pub fn is_friend(&self, slot: usize, name: &str) -> bool {
        self.friends.get(&slot).is_some_and(|friend| friend == name.trim())
    }

    /// The human player the action on the player list would affect.
    pub fn friend_target(&self) -> Option<&PlayerListRow> {
        let PauseScreenState::PlayerList { selected, .. } = self.top()? else { return None };
        self.players.get(*selected).filter(|p| p.human && !p.local && !p.name.trim().is_empty())
    }

    /// Ignore a queued click if the selection or the roster changed under the pointer.
    pub fn toggle_friend(&mut self, slot: usize, name: &str) {
        if !self.friend_target().is_some_and(|p| p.slot == slot && p.name == name) {
            return;
        }
        if self.friends.remove(&slot).is_none() {
            self.friends.insert(slot, name.trim().to_owned());
        }
        self.sounds.push("shell_menu_accept");
    }

    /// Visible rows on the main pause screen (`visibleRows`).
    ///
    /// Builds the ordered row list (`SUBMIT BUG REPORT`, `RESUME GAME`, `OPTIONS`, optional `FREE CAMERA` and `FAKE CONSOLE`, `RESPAWN`,
    /// optional `RESTART MISSION`, optional network `PLAYER LIST`, `QUIT`, `EXIT TO <system>`)
    /// localized via `surface`. The bug report row is this program's own, in every language.
    pub fn visible_rows(&self, surface: &dyn BattleUiSurface) -> Vec<(PauseRowId, String)> {
        let mut out = Vec::with_capacity(9);
        out.push((PauseRowId::BugReport, "SUBMIT BUG REPORT".to_string()));
        out.push((
            PauseRowId::Resume,
            surface.string("common.resume", "RESUME GAME").to_string(),
        ));
        out.push((
            PauseRowId::Options,
            surface.string("ifs.main.options", "OPTIONS").to_string(),
        ));
        if self.show_free_camera {
            out.push((PauseRowId::FreeCamera, "FREE CAMERA".to_string()));
        }
        if self.console_life.is_some() {
            out.push((PauseRowId::FakeConsole, "FAKE CONSOLE".to_string()));
        }
        let suicide_label = self
            .respawn
            .as_ref()
            .and_then(|r| r.label.clone())
            .unwrap_or_else(|| surface.string("game.pause.suicide", "RESPAWN").to_string());
        out.push((PauseRowId::Suicide, suicide_label));

        match &self.restart_mode {
            PauseRestartMode::Url(_) => {
                out.push((
                    PauseRowId::Restart,
                    surface
                        .string("common.restart", "RESTART MISSION")
                        .to_string(),
                ));
            }
            PauseRestartMode::Custom { label, .. } => {
                out.push((
                    PauseRowId::Restart,
                    label.clone().unwrap_or_else(|| {
                        surface
                            .string("common.restart", "RESTART MISSION")
                            .to_string()
                    }),
                ));
            }
            PauseRestartMode::Hidden => {}
        }

        if self.show_player_list {
            out.push((
                PauseRowId::PlayerList,
                surface
                    .string("ifs.pause.playerlist", "PLAYER LIST")
                    .to_string(),
            ));
        }

        if self.show_manage {
            out.push((PauseRowId::Manage, "MANAGE SERVER".to_string()));
        }

        // The host leaves his server running: the game's word for it would not say so.
        out.push((
            PauseRowId::Quit,
            if self.show_manage { "LEAVE SERVER" } else { surface.string("common.quit", "QUIT") }.to_string(),
        ));
        // The system's own name, never the game's "EXIT TO WINDOWS" string.
        out.push((PauseRowId::Exit, crate::system_name::exit_label().to_string()));
        out
    }

    /// Configures `RESPAWN` (`enableRespawn`).
    pub fn enable_respawn(&mut self, config: Option<PauseRespawnConfig>) {
        self.respawn = config;
    }

    /// Sets whether `"CLICK TO RESUME"` is waiting for a pointer-lock click (`awaitPointer`).
    pub fn await_pointer(&mut self, on: bool) {
        self.waiting_time = if on { Some(0.0) } else { None };
    }

    /// Opens the pause menu (`open(why)`).
    ///
    /// Warps the menu pointer to `(512, height / 2)` (matching the 2004 game's center warp),
    /// resets focus to `RESUME GAME` (the game's own top row, [`RESUME_ROW`]: Escape and Enter
    /// still resume), and starts the staggered `TitleIntro` animations.
    pub fn open(&mut self, why: &str, height: f64) {
        if self.is_open {
            return;
        }
        self.is_open = true;
        self.resume_on_release = false;
        self.opened_at = self.time;
        self.opened_by = Some(why.to_string());
        self.waiting_time = None;
        self.stack.clear();
        self.stack.push(PauseScreenState::Main);
        self.focused_row = RESUME_ROW;
        self.back_focused = false;
        self.pointer = [512.0, height / 2.0];
        self.pointer_visible = true;
        self.start_main_intros();
        self.open_events += 1;
    }

    /// Starts the title bar, `BACK` button, and staggered `(k + 1) * 0.1s` row intro animations.
    fn start_main_intros(&mut self) {
        self.title_intro.start(0.0);
        for (k, intro) in self.row_intros.iter_mut().enumerate() {
            intro.start((k as f64 + 1.0) * ROW_INTRO);
        }
        self.back_intro.start(0.0);
    }

    /// Closes the pause menu (`close(resume)`).
    pub fn close(&mut self, resume: bool) {
        if !self.is_open {
            return;
        }
        self.is_open = false;
        self.free_camera_requested = false;
        self.stack.clear();
        self.hotspots.clear();
        self.close_events.push(resume);
    }

    /// Opens a confirmation popup (`ask(kind)`) with `NO` (`1`) focused first.
    ///
    /// Opening the popup is intentionally silent (`confirmPopup`);
    /// sound effects play only when the user answers `YES` (`shell_menu_accept`) or `NO`/`Escape`
    /// (`shell_menu_cancel`).
    pub fn ask(&mut self, kind: ConfirmKind, surface: &dyn BattleUiSurface) {
        let message = match kind {
            ConfirmKind::Suicide => self
                .respawn
                .as_ref()
                .and_then(|r| r.prompt.clone())
                .unwrap_or_else(|| {
                    surface
                        .string(
                            "game.pause.suicide_prompt",
                            "DO YOU REALLY WISH TO KILL YOUR CURRENT PLAYER?",
                        )
                        .to_string()
                }),
            ConfirmKind::Restart => match &self.restart_mode {
                PauseRestartMode::Custom {
                    prompt: Some(p), ..
                } => p.clone(),
                _ => surface
                    .string(
                        "ifs.pause.warn_restart",
                        "DO YOU REALLY WANT TO RESTART THIS BATTLE?",
                    )
                    .to_string(),
            },
            ConfirmKind::Quit if self.show_manage => LEAVE_HOSTED.to_string(),
            ConfirmKind::Quit => surface
                .string(
                    "ifs.pause.warn_host_quit",
                    "LEAVING THE GAME NOW WILL END THIS SESSION. ARE YOU SURE YOU WANT TO LEAVE?",
                )
                .to_string(),
            ConfirmKind::Exit => crate::system_name::exit_really_question(),
            ConfirmKind::Manage => return,
        };
        self.popup_yes_intro.start(0.0);
        self.popup_no_intro.start(0.0);
        self.back_focused = false;
        self.stack.push(PauseScreenState::Confirm {
            kind,
            message,
            focused_button: 1, // NO focused by default (`focus = "no"` in `src/menus/popup.js`)
        });
    }

    /// Activates a row on the main pause screen.
    ///
    /// Plays `shell_menu_enter` and either closes the menu (`Resume`), pushes a sub-screen
    /// (`Options`, `PlayerList`), or pushes a `Confirm` popup (`Suicide`, `Restart`, `Quit`, `Exit`).
    pub fn activate_main_row(
        &mut self,
        row_index: usize,
        surface: &dyn BattleUiSurface,
        settings: &dyn PauseSettingsLookup,
    ) {
        let rows = self.visible_rows(surface);
        let Some(&(row_id, _)) = rows.get(row_index) else {
            return;
        };
        self.sounds.push("shell_menu_enter");
        match row_id {
            PauseRowId::BugReport => {
                self.back_focused = false;
                self.stack.push(PauseScreenState::BugReport {
                    focus: BUG_MESSAGE,
                    credit: false,
                    nickname: self.bug_credit_suggestion.clone(),
                });
            }
            PauseRowId::Resume => self.close(true),
            PauseRowId::FreeCamera => self.free_camera_requested = true,
            PauseRowId::FakeConsole => {
                if let Some(life) = self.console_life {
                    self.back_focused = false;
                    self.hotspots.clear();
                    self.stack.push(PauseScreenState::FakeConsole(super::FakeConsole::new(life)));
                }
            }
            PauseRowId::Options => {
                self.stack.push(PauseScreenState::Options { focused_row: 0 });
            }
            PauseRowId::Suicide => self.ask(ConfirmKind::Suicide, surface),
            PauseRowId::Restart => self.ask(ConfirmKind::Restart, surface),
            PauseRowId::PlayerList => {
                self.stack.push(PauseScreenState::PlayerList {
                    selected: 0,
                    first: 0,
                });
            }
            PauseRowId::Manage => {
                self.back_focused = false;
                self.stack.push(PauseScreenState::Manage(super::manage::ManagePage::Overview { row: 0 }));
            }
            PauseRowId::Quit => self.ask(ConfirmKind::Quit, surface),
            PauseRowId::Exit => self.ask(ConfirmKind::Exit, surface),
        }
        let _ = settings;
    }

    /// Confirms (`yes = true`) or cancels (`yes = false`) the active confirmation popup (`QUESTIONS`).
    ///
    /// Canceling pops the popup and plays `shell_menu_cancel`. Confirming plays `shell_menu_accept`
    /// and executes the corresponding action: triggering soldier suicide + resume (`Suicide`),
    /// rewriting the battle URL via [`with_settings`] or running the host restart hook (`Restart`),
    /// navigating to the main menu (`Quit`), or requesting window close with main-menu fallback (`Exit`).
    pub fn answer_confirm(&mut self, yes: bool, settings: &dyn PauseSettingsLookup) {
        let Some(PauseScreenState::Confirm { kind, .. }) = self.stack.last().cloned() else {
            return;
        };
        self.stack.pop();
        let managed = self.manage.asked.take();
        if !yes {
            self.sounds.push("shell_menu_cancel");
            return;
        }
        self.sounds.push("shell_menu_accept");
        match kind {
            ConfirmKind::Manage => self.manage.requests.extend(managed),
            ConfirmKind::Suicide => {
                if let Some(respawn) = &self.respawn {
                    if respawn.available {
                        self.respawn_triggered += 1;
                    }
                }
                self.close(true);
            }
            ConfirmKind::Restart => match &self.restart_mode {
                PauseRestartMode::Url(url) => {
                    let target = with_settings(url, settings);
                    self.leaving = Some(LeavingRecord {
                        url: target,
                        why: "restart",
                    });
                }
                PauseRestartMode::Custom { .. } => {
                    self.custom_restart_triggered += 1;
                    self.close(true);
                }
                PauseRestartMode::Hidden => {}
            },
            ConfirmKind::Quit => {
                self.leaving = Some(LeavingRecord {
                    url: self.main_menu_url.clone(),
                    why: "quit",
                });
            }
            ConfirmKind::Exit => {
                self.window_close_triggered += 1;
                self.leaving = Some(LeavingRecord {
                    url: self.main_menu_url.clone(),
                    why: "exit",
                });
            }
        }
    }

    /// Handles a key press or release (`onKey` / `onKeyUp` + `ScreenStack` navigation).
    pub fn handle_key(
        &mut self,
        code: &str,
        down: bool,
        repeat: bool,
        surface: &dyn BattleUiSurface,
        settings: &dyn PauseSettingsLookup,
    ) -> bool {
        if code == "Escape" {
            if down {
                if repeat {
                    return false;
                }
                if self.is_open {
                    if self.audio_panel_open {
                        return false;
                    }
                    if self.stack.len() > 1 {
                        // Subscreen or confirm popup: pop back to main screen.
                        let was_confirm =
                            matches!(self.stack.last(), Some(PauseScreenState::Confirm { .. }));
                        self.stack.pop();
                        self.sounds.push(if was_confirm {
                            "shell_menu_cancel"
                        } else {
                            "shell_menu_exit"
                        });
                        return true;
                    }
                    // Ignore `Escape` keydown if pointer-unlock opened the menu within `LOCK_GRACE`.
                    if self.opened_by.as_deref() == Some("pointer")
                        && self.time - self.opened_at < LOCK_GRACE
                    {
                        return true;
                    }
                    self.resume_on_release = true;
                    return true;
                }
                if self.escape_owner_open || self.audio_panel_open {
                    return false;
                }
                self.open("key", surface.height());
                return true;
            } else {
                self.opened_by = None;
                if !self.resume_on_release {
                    return false;
                }
                self.resume_on_release = false;
                if self.is_open && self.stack.len() == 1 {
                    self.close(true);
                    return true;
                }
                return false;
            }
        }

        if !down || !self.is_open || self.audio_panel_open {
            return false;
        }

        // Dispatch navigation keys to whichever screen currently sits at the top of `self.stack`.
        match self.stack.last_mut() {
            // Main pause menu: Up/Down/W/S cycle `focused_row` with wrap-around and clear `back_focused`;
            // Enter/Space activates either the focused main row or the bottom-left `BACK` button.
            Some(PauseScreenState::Main) => {
                let row_count = self.visible_rows(surface).len();
                match code {
                    "ArrowUp" | "KeyW" => {
                        if row_count > 0 {
                            self.back_focused = false;
                            self.focused_row = (self.focused_row + row_count - 1) % row_count;
                            self.sounds.push("shell_select_change");
                        }
                        true
                    }
                    "ArrowDown" | "KeyS" => {
                        if row_count > 0 {
                            self.back_focused = false;
                            self.focused_row = (self.focused_row + 1) % row_count;
                            self.sounds.push("shell_select_change");
                        }
                        true
                    }
                    "Enter" | "NumpadEnter" | "Space" if !repeat => {
                        if self.back_focused {
                            self.close(true);
                        } else {
                            let idx = self.focused_row;
                            self.activate_main_row(idx, surface, settings);
                        }
                        true
                    }
                    _ => false,
                }
            }
            Some(PauseScreenState::FakeConsole(_)) => self.console_key(code, repeat),
            // Confirmation popup: Left/Right/A/D toggle between `YES` (`0`) and `NO` (`1`),
            // while Enter/Space answers the prompt with the currently focused button.
            Some(PauseScreenState::Confirm { focused_button, .. }) => match code {
                "ArrowLeft" | "KeyA" | "ArrowRight" | "KeyD" => {
                    *focused_button = if *focused_button == 0 { 1 } else { 0 };
                    self.sounds.push("shell_select_change");
                    true
                }
                "Enter" | "NumpadEnter" | "Space" if !repeat => {
                    let yes = *focused_button == 0;
                    self.answer_confirm(yes, settings);
                    true
                }
                _ => false,
            },
            // Options sub-screen: Up/Down/W/S cycle the option category buttons (`0..OPTION_ROWS`),
            // and `Backspace` pops back to the main pause screen.
            Some(PauseScreenState::Options { focused_row }) => match code {
                "ArrowUp" | "KeyW" => {
                    *focused_row = (*focused_row + OPTION_ROWS - 1) % OPTION_ROWS;
                    self.sounds.push("shell_select_change");
                    true
                }
                "ArrowDown" | "KeyS" => {
                    *focused_row = (*focused_row + 1) % OPTION_ROWS;
                    self.sounds.push("shell_select_change");
                    true
                }
                "Enter" | "NumpadEnter" | "Space" if !repeat => {
                    // The hub comes back with its first row lit, as the client's options menu does.
                    self.options_request = Some(std::mem::take(focused_row));
                    self.sounds.push("shell_menu_enter");
                    true
                }
                "Backspace" if !repeat => {
                    self.stack.pop();
                    self.sounds.push("shell_menu_exit");
                    true
                }
                _ => false,
            },
            // Navigation is separate from marking a friend, including on a held key.
            Some(PauseScreenState::PlayerList { selected, .. }) => {
                let count = self.players.len();
                match code {
                    "Enter" | "NumpadEnter" | "Space" if !repeat => {
                        if let Some(p) = self.friend_target() {
                            self.toggle_friend(p.slot, &p.name.clone());
                        }
                        true
                    }
                    "ArrowUp" | "KeyW" => {
                        if count > 0 {
                            *selected = selected.saturating_sub(1);
                            self.sounds.push("shell_select_change");
                        }
                        true
                    }
                    "ArrowDown" | "KeyS" => {
                        if count > 0 {
                            *selected = (*selected + 1).min(count - 1);
                            self.sounds.push("shell_select_change");
                        }
                        true
                    }
                    "Backspace" if !repeat => {
                        self.stack.pop();
                        self.sounds.push("shell_menu_exit");
                        true
                    }
                    _ => false,
                }
            }
            // The client handles typing. A space or newline in either field must never send.
            Some(PauseScreenState::BugReport { focus, credit, .. }) => {
                let was = *focus;
                match code {
                    "Tab" if *focus == BUG_CREDIT && !*credit => *focus = BUG_SEND,
                    "Tab" => *focus = (*focus + 1) % (BUG_CANCEL + 1),
                    "ArrowDown" if *focus == BUG_MESSAGE => *focus = BUG_CREDIT,
                    "ArrowDown" if matches!(*focus, BUG_CREDIT | BUG_NICKNAME) => *focus = BUG_SEND,
                    "ArrowUp" if matches!(*focus, BUG_SEND | BUG_CANCEL) => *focus = BUG_CREDIT,
                    "ArrowUp" => *focus = BUG_MESSAGE,
                    "ArrowRight" if *focus == BUG_CREDIT && *credit => *focus = BUG_NICKNAME,
                    "ArrowLeft" | "ArrowRight" if matches!(*focus, BUG_SEND | BUG_CANCEL) => {
                        *focus = if *focus == BUG_SEND { BUG_CANCEL } else { BUG_SEND };
                    }
                    "Enter" | "NumpadEnter" | "Space" if !repeat => match *focus {
                        BUG_CREDIT if self.bug_busy => {}
                        BUG_CREDIT => {
                            *credit = !*credit;
                            self.sounds.push("shell_menu_accept");
                        }
                        BUG_SEND => {
                            self.bug_send_triggered += 1;
                            self.sounds.push("shell_menu_accept");
                        }
                        BUG_CANCEL => self.leave_bug_report(),
                        _ => {}
                    },
                    _ => {}
                }
                if matches!(self.stack.last(), Some(PauseScreenState::BugReport { focus, .. }) if *focus != was) {
                    self.sounds.push("shell_select_change");
                }
                true
            }
            Some(PauseScreenState::Manage(_)) => self.manage_key(code, repeat),
            None => false,
        }
    }

    /// Leaves the bug report sheet for the pause menu (CANCEL, or the report has gone).
    pub fn leave_bug_report(&mut self) {
        if matches!(self.stack.last(), Some(PauseScreenState::BugReport { .. })) {
            self.stack.pop();
            self.sounds.push("shell_menu_exit");
        }
    }

    /// Only an explicit choice on the open sheet authorizes a public credit.
    pub fn bug_credit(&self) -> Option<&str> {
        match self.top() {
            Some(PauseScreenState::BugReport { credit: true, nickname, .. }) => Some(nickname),
            _ => None,
        }
    }

    pub fn set_bug_credit(&mut self, enabled: bool) {
        if self.bug_busy {
            return;
        }
        if let Some(PauseScreenState::BugReport { focus, credit, .. }) = self.stack.last_mut() {
            *focus = BUG_CREDIT;
            *credit = enabled;
        }
    }

    pub fn edit_bug_nickname(&mut self, text: String) {
        if self.bug_busy {
            return;
        }
        if let Some(PauseScreenState::BugReport { credit: true, nickname, .. }) = self.stack.last_mut() {
            *nickname = text;
        }
    }

    /// Moves keyboard focus to an available part of the sheet.
    pub fn focus_bug_report(&mut self, part: usize) {
        if let Some(PauseScreenState::BugReport { focus, credit, .. }) = self.stack.last_mut() {
            if part != BUG_NICKNAME || *credit {
                *focus = part.min(BUG_CANCEL);
            }
        }
    }

    /// Presses SEND (`true`) or CANCEL of the bug report sheet, as a click does.
    pub fn press_bug_report(&mut self, send: bool) {
        if !matches!(self.stack.last(), Some(PauseScreenState::BugReport { .. })) {
            return;
        }
        if send {
            self.focus_bug_report(BUG_SEND);
            self.bug_send_triggered += 1;
            self.sounds.push("shell_menu_accept");
        } else {
            self.leave_bug_report();
        }
    }

    /// Moves the menu pointer in interface coordinates (`512, 384` center) and updates hover focus.
    ///
    /// Clamps the cursor to `[0..1024, 0..height]` and checks [`Self::hit`] against the most
    /// recently drawn quad hotspots so hovering a row or `BACK` focuses it. `takes_focus`: the
    /// pointer has the menus' highlight (it really moved since the last key or pad press);
    /// otherwise it only moves. A confirm's buttons never take focus from hover: the question
    /// keeps its safe answer focused, and only a click (or the keys) answers it.
    pub fn move_pointer(&mut self, x: f64, y: f64, height: f64, takes_focus: bool) {
        self.pointer[0] = x.clamp(0.0, W);
        self.pointer[1] = y.clamp(0.0, height);
        self.pointer_visible = true;
        if !takes_focus {
            return;
        }
        if let Some(target) = self.hit(self.pointer[0], self.pointer[1]) {
            match target {
                PauseHitTarget::MainRow(idx) => {
                    self.back_focused = false;
                    self.focused_row = idx;
                }
                PauseHitTarget::OptionRow(idx) => {
                    self.back_focused = false;
                    if let Some(PauseScreenState::Options { focused_row }) = self.stack.last_mut() {
                        *focused_row = idx;
                    }
                }
                PauseHitTarget::PlayerRow(idx) => {
                    self.back_focused = false;
                    if let Some(PauseScreenState::PlayerList { selected, .. }) =
                        self.stack.last_mut()
                    {
                        *selected = idx;
                    }
                }
                PauseHitTarget::ConfirmButton(_) => {}
                PauseHitTarget::BackButton => {
                    self.back_focused = true;
                }
            }
        }
    }

    /// Clicks at interface coordinates `(x, y)` (`bindMenuInput`).
    ///
    /// Moves the pointer to `(x, y)` first, then dispatches the topmost hit hotspot (`MainRow`,
    /// `OptionRow`, `PlayerRow`, `ConfirmButton`, or `BackButton`).
    pub fn click(
        &mut self,
        x: f64,
        y: f64,
        surface: &dyn BattleUiSurface,
        settings: &dyn PauseSettingsLookup,
    ) -> Option<PauseHitTarget> {
        self.move_pointer(x, y, surface.height(), true);
        let target = self.hit(x, y)?;
        match target {
            PauseHitTarget::MainRow(idx) => {
                self.focused_row = idx;
                self.activate_main_row(idx, surface, settings);
            }
            PauseHitTarget::OptionRow(idx) => {
                if let Some(PauseScreenState::Options { focused_row }) = self.stack.last_mut() {
                    *focused_row = idx;
                    self.options_request = Some(idx);
                }
            }
            PauseHitTarget::PlayerRow(idx) => {
                if let Some(PauseScreenState::PlayerList { selected, .. }) = self.stack.last_mut() {
                    *selected = idx;
                }
            }
            PauseHitTarget::ConfirmButton(idx) => {
                self.answer_confirm(idx == 0, settings);
            }
            PauseHitTarget::BackButton => {
                if self.stack.len() > 1 {
                    let was_confirm =
                        matches!(self.stack.last(), Some(PauseScreenState::Confirm { .. }));
                    self.stack.pop();
                    self.sounds.push(if was_confirm {
                        "shell_menu_cancel"
                    } else {
                        "shell_menu_exit"
                    });
                } else {
                    self.close(true);
                }
            }
        }
        Some(target)
    }

    /// Hit-tests interface point `(x, y)` against the most recently drawn hotspots (`ClassicTheme.hit`).
    ///
    /// Iterates in reverse draw order so topmost widgets win when bounding quads overlap.
    /// A theme replaces the presentation's hit geometry; actions stay here.
    pub fn set_theme_hotspots(&mut self, hotspots: &mut Vec<PauseHotspot>) {
        std::mem::swap(&mut self.hotspots,hotspots);
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<PauseHitTarget> {
        for hotspot in self.hotspots.iter().rev() {
            if inside_quad(x, y, &hotspot.corners) {
                return Some(hotspot.target);
            }
        }
        None
    }

    /// Steps animations and timers by `dt` seconds (`update`).
    /// Steps animations and timers by `dt` seconds (`update`).
    ///
    /// While `is_open` or `waiting_time.is_some()` (`"CLICK TO RESUME"`), advances `self.time`
    /// (driving `self.pulse()`) and all active `TitleIntro` state machines.
    pub fn update(&mut self, dt: f64) {
        if self.is_open || self.waiting_time.is_some() {
            self.time += dt;
            self.title_intro.update(dt);
            for intro in &mut self.row_intros {
                intro.update(dt);
            }
            self.back_intro.update(dt);
            self.popup_yes_intro.update(dt);
            self.popup_no_intro.update(dt);
        }
        if let Some(w) = &mut self.waiting_time {
            *w += dt;
        }
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::*;

    fn square(target: PauseHitTarget, x: f64, y: f64) -> PauseHotspot {
        PauseHotspot { target, corners: [[x, y], [x + 50.0, y], [x + 50.0, y + 20.0], [x, y + 20.0]] }
    }

    fn focused_button(menu: &PauseMenu) -> Option<usize> {
        match menu.stack.last() {
            Some(PauseScreenState::Confirm { focused_button, .. }) => Some(*focused_button),
            _ => None,
        }
    }

    #[test]
    fn free_camera_is_opt_in_and_both_input_paths_keep_the_battle_paused() {
        let surface = crate::OwnedUiSurface::new(1024, 768);
        let settings = std::collections::BTreeMap::<String, String>::new();
        let mut menu = PauseMenu::new();
        assert!(!menu.visible_rows(&surface).iter().any(|r| r.0 == PauseRowId::FreeCamera));
        menu.show_free_camera = true;
        menu.open("key", 768.);
        let rows = menu.visible_rows(&surface);
        let row = rows.iter().position(|r| r.0 == PauseRowId::FreeCamera).unwrap();
        assert_eq!(rows[row].1, "FREE CAMERA");
        for _ in RESUME_ROW..row {
            menu.handle_key("ArrowDown", true, false, &surface, &settings);
        }
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert!(menu.free_camera_requested && menu.is_open);
        menu.close(false);
        assert!(!menu.free_camera_requested);
        menu.open("key", 768.);
        assert_eq!(menu.focused_row, RESUME_ROW);
        let mut spots = vec![square(PauseHitTarget::MainRow(row), 100., 100.)];
        menu.set_theme_hotspots(&mut spots);
        menu.click(110., 110., &surface, &settings);
        assert!(menu.free_camera_requested && menu.is_open);
        assert_eq!(menu.respawn_triggered, 0);
    }

    #[test]
    fn hover_never_moves_a_confirm_off_its_safe_answer_and_rows_follow_only_a_pointer_in_use() {
        let mut menu = PauseMenu::new();
        let mut spots = vec![square(PauseHitTarget::MainRow(3), 100.0, 100.0)];
        menu.set_theme_hotspots(&mut spots);
        // Rows: a pointer that has not really moved since the keys (takes_focus false) moves nothing.
        menu.focused_row = 0;
        menu.move_pointer(110.0, 110.0, 768.0, false);
        assert_eq!(menu.focused_row, 0);
        menu.move_pointer(111.0, 110.0, 768.0, true);
        assert_eq!(menu.focused_row, 3);
        // A confirm: NO (1) focused; the pointer resting or moving over YES leaves it on NO.
        menu.stack.push(PauseScreenState::Confirm { kind: ConfirmKind::Quit, message: String::new(), focused_button: 1 });
        let mut spots = vec![square(PauseHitTarget::ConfirmButton(0), 300.0, 300.0)];
        menu.set_theme_hotspots(&mut spots);
        for takes_focus in [false, true] {
            menu.move_pointer(310.0, 305.0, 768.0, takes_focus);
            menu.move_pointer(311.0, 305.0, 768.0, takes_focus);
            assert_eq!(focused_button(&menu), Some(1));
        }
    }
}
