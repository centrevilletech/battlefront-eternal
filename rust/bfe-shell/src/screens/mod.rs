//! Shell screens (`MAIN MENU`, `SINGLEPLAYER`, `INSTANT ACTION`, `OPTIONS`,
//! `PROFILE MANAGEMENT`, `MULTIPLAYER`, `EXIT TO <system>`) and integration with
//! [`bfe_online::browser::ServerBrowserService`].

use crate::{
    data::ShellData,
    launch::{BattleRequest, GameFamily, PlaylistEntry},
    media::{MediaEvent, ShellMedia},
    profile::ProfileState,
    version::{version_line, AboutInfo},
};
use bfe_online::browser::ServerEntry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod host;
pub mod ia_setup;
pub mod match_pages;
pub mod password;
pub mod picker;
mod multiplayer;
pub use self::multiplayer::*;

/// Identifiers for every screen and modal in the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenId {
    /// Click/key gate (`ifs_start`: `PRESS ANY KEY OR CLICK TO BEGIN`).
    Gate,
    /// `MAIN MENU` (`SINGLEPLAYER`, `MULTIPLAYER`, `OPTIONS`, `PROFILE MANAGEMENT`,
    /// `EXPORT CONTENT`, `IMPORT CONTENT`, `EXIT TO <system>`).
    Main,
    /// `SINGLEPLAYER` (`HISTORICAL CAMPAIGN` disabled, `GALACTIC CONQUEST`
    /// disabled, `INSTANT ACTION`).
    Singleplayer,
    /// `INSTANT ACTION` dual-list playlist builder (`AVAILABLE MAPS`,
    /// `SELECTED MAPS`, `ADD`/`REMOVE`, `PLAY IN ORDER`/`RANDOM ORDER`, `LAUNCH`).
    InstantAction,
    /// `OPTIONS` top menu (`GAME OPTIONS`, `VIDEO OPTIONS`, `AUDIO OPTIONS`,
    /// `CONTROL OPTIONS`, `ONLINE OPTIONS`, `CREDITS`).
    Options,
    /// Sub-page of `OPTIONS` (`GAME OPTIONS`, `VIDEO OPTIONS`, `AUDIO OPTIONS`,
    /// `CONTROL OPTIONS`).
    OptionsPage(OptionsPageId),
    /// `PROFILE MANAGEMENT` (`<playerName>`, `CREATE PROFILE`, `DELETE PROFILE`).
    Profile,
    /// `MULTIPLAYER` (`HOST`, `LAN`, `ONLINE`).
    Multiplayer,
    /// `LAN` or `ONLINE` server list screen (`mp-lan` / `mp-online`).
    MultiplayerList(MultiplayerKind),
    /// Direct connection address input modal (`DIRECT CONNECTION`).
    DirectConnect,
    /// Host server configuration screen (`SET GAME OPTIONS`).
    HostDialog,
    /// `MODS`: the mod manager (featured mods, installed mods, adding a mod). The
    /// client owns its model and keys; the shell only places it in the stack.
    Mods,
    /// Modal notice popup (`OK`), exit confirmation (`YES` / `NO`), or
    /// 3-button hosted server close prompt.
    Popup,
}

impl ScreenId {
    /// Returns the `SCREEN_MEDIA` key (`"start"`, `"main"`, `"sp"`, `"ia"`,
    /// `"options"`, `"profile"`, `"mp"`) for [`ShellMedia`].
    pub fn media_id(self) -> &'static str {
        match self {
            Self::Gate => "start",
            Self::Main => "main",
            Self::Singleplayer => "sp",
            Self::InstantAction => "ia",
            Self::Options | Self::OptionsPage(_) => "options",
            Self::Profile => "profile",
            Self::Multiplayer
            | Self::MultiplayerList(_)
            | Self::DirectConnect
            | Self::HostDialog => "mp",
            Self::Mods => "options",
            Self::Popup => "main",
        }
    }
}

/// Sub-pages of the `OPTIONS` screen (`bfe-interface` option pages).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OptionsPageId {
    /// `GAME OPTIONS` (`menuTheme`, `battleSize`, `difficulty`, `reset`).
    Game,
    /// `VIDEO OPTIONS` (`resolution`, `antialiasing`, `shadows`, `water`, `reset`).
    Video,
    /// `AUDIO OPTIONS` (`masterVolume`, `musicVolume`, `effectsVolume`, `interfaceVolume`, `reset`).
    Audio,
    /// `CONTROL OPTIONS` (`sensitivity`, `invertY`, `reset`).
    Controls,
}

impl OptionsPageId {
    /// Returns the uppercase screen header title for this options sub-page.
    pub fn title(self) -> &'static str {
        match self {
            Self::Game => "GAME OPTIONS",
            Self::Video => "VIDEO OPTIONS",
            Self::Audio => "AUDIO OPTIONS",
            Self::Controls => "CONTROL OPTIONS",
        }
    }
}

/// One row in a `Rows` menu screen (`id`, `label`, `disabled`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuRow {
    /// Stable action identifier (`"sp"`, `"mp"`, `"options"`, server id, etc.).
    pub id: String,
    /// Uppercase text rendered inside the row's bar.
    pub label: String,
    /// Whether the row is non-selectable and rendered in `GREY`.
    pub disabled: bool,
}

impl MenuRow {
    /// Constructs an enabled, selectable [`MenuRow`].
    pub fn enabled(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
        }
    }

    /// Constructs a disabled (`GREY`, non-selectable) [`MenuRow`].
    pub fn disabled(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: true,
        }
    }
}

/// Main menu rows that share a line when both are there, left then right.
const SHARED_LINES: [[&str; 2]; 2] = [["export-content", "import-content"], ["game-content", "add-game"]];

/// Which part of its line a menu row takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuPart {
    Whole,
    Left,
    Right,
}

/// Each row's line from the top and its part of that line, as the main menu draws
/// them and moves over them.
pub fn menu_places(rows: &[MenuRow]) -> impl Iterator<Item = (usize, MenuPart)> + '_ {
    let starts_pair = move |at: usize| {
        rows.get(at + 1).is_some_and(|next| {
            SHARED_LINES.iter().any(|[left, right]| rows[at].id == *left && next.id == *right)
        })
    };
    let mut line = 0;
    (0..rows.len()).map(move |at| {
        let part = if starts_pair(at) {
            MenuPart::Left
        } else if at > 0 && starts_pair(at - 1) {
            MenuPart::Right
        } else {
            MenuPart::Whole
        };
        if at > 0 && part != MenuPart::Right {
            line += 1;
        }
        (line, part)
    })
}

/// Structured release-notes body for a [`PopupState::Choice`] (What's new panel and
/// update-ready notice), grouped under `"NEW"` and `"BUG FIXES"`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupNotes {
    /// Heading shown at the top of the panel (e.g. `"NEW IN PREVIEW 405"`).
    pub title: String,
    /// Headlines shown under `"NEW"` (group hidden when empty).
    pub new_items: Vec<String>,
    /// Headlines shown under `"BUG FIXES"` (group hidden when empty).
    pub fix_items: Vec<String>,
    /// Optional closing note below the groups (e.g. the update notice's restart note).
    pub footer: String,
}

/// Modal popup kind (`Ok` notice, `ConfirmExit` `YES`/`NO`, or `HostClosePrompt` 3-button dialog).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PopupState {
    /// Single-button notice dialog (`okPopup`).
    Notice {
        /// Centered message text displayed above the `OK` button.
        message: String,
    },
    /// Two-button confirmation dialog (`confirmPopup`).
    ConfirmExit {
        /// Prompt text (`"EXIT TO <system>?"`, `system_name::exit_question`).
        message: String,
        /// Whether `YES` (`true`) or `NO` (`false`) currently has focus.
        selected_yes: bool,
    },
    /// Online service consent; cancel is selected until the player accepts.
    OnlineNotice { message: String, selected_accept: bool },
    /// Three-button close prompt when a hosted server is running (`bfe_desktop::host::ClosePrompt`).
    HostClosePrompt {
        /// Dialog title (`"Hosted server is running"`).
        title: String,
        /// Dialog message (`"<name> is currently hosting a match."`).
        message: String,
        /// Button labels (`["Keep server running", "Stop server and quit", "Cancel"]`).
        buttons: [String; 3],
        /// Currently highlighted button index (`0..3`).
        selected: usize,
    },
    /// A question the client asks with one to three answers (the updater's "ready" notice and
    /// its offer to update before a join, the What's new panel). The client learns the answer
    /// as [`ShellAction::Choice`]; Escape answers with the last button.
    Choice {
        /// What the question is about, for the client (`"update-ready"`, `"update-join"` ...).
        kind: String,
        /// The text: a first line that names it, then plain sentences.
        message: String,
        /// Structured release headlines, when the popup displays grouped release notes.
        #[serde(default)]
        notes: Option<PopupNotes>,
        /// The answers, first the one Enter takes by default (one to three).
        buttons: Vec<String>,
        /// The highlighted answer.
        selected: usize,
    },
}

/// Action returned to the host application when a shell action completes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellAction {
    /// Open the desktop recording library.
    OpenReplays,
    /// Launch a singleplayer/Instant Action battle (`BattleRequest`).
    LaunchBattle(BattleRequest),
    /// Launch or join a multiplayer session (`MultiplayerLaunch`).
    LaunchMultiplayer(MultiplayerLaunch),
    /// Close the application window (`EXIT TO <system>` confirmed).
    ExitToWindows,
    /// User decision on the 3-button `HostClosePrompt` (`0` = KeepServer, `1` = StopServer, `2` = Cancel).
    HostCloseDecision(usize),
    /// The answer to a [`PopupState::Choice`]: its kind and the index of the button taken.
    Choice(String, usize),
    /// `EXPORT CONTENT` or `IMPORT CONTENT` on the main menu: the client asks for the file,
    /// runs the transfer and shows its progress (`transferContent`).
    ContentTransfer(TransferKind),
    /// Find and prepare one game from the menus (the server browser's ADD for a
    /// server whose every battle needs a game not prepared): the first run for
    /// that game, then back to the menus with the content loaded again.
    AddGame(bfe_family::GameFamily),
    /// Open YOUR GAME CONTENT to check, repair, add Enhanced Sound, or prepare
    /// either or both games again from their copies.
    ManageContent,
}

/// Which way a content transfer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Write the prepared content to an archive.
    Export,
    /// Read an archive into a new content folder.
    Import,
}

/// Option value stored in [`ShellSettings`] for the `OPTIONS` pages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OptionItem {
    /// Setting key in `ShellSettings` (e.g. `"masterVolume"`, `"menuTheme"`).
    pub key: String,
    /// Display label on the left side of the option row.
    pub label: String,
    /// Formatted current value on the right side of the option row.
    pub value_text: String,
}

/// Player settings for volumes, theme, and options pages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellSettings {
    /// Master output volume (`0.0..=1.0`, default `1.0`).
    pub master_volume: f32,
    /// Shell and battle music volume (`0.0..=1.0`, default `1.0`).
    pub music_volume: f32,
    /// Menu interface and transition whoosh volume (`0.0..=1.0`, default `1.0`).
    pub interface_volume: f32,
    /// Battle sound effects volume (`0.0..=1.0`, default `1.0`).
    pub effects_volume: f32,
    /// Active front-end look (`"eternal"`, `"bf1"`, or `"bf2"`).
    pub menu_theme: String,
    /// AI unit count preset (`"full"`, `"large"`, or `"small"`).
    pub battle_size: String,
    /// AI difficulty preset (`"medium"`).
    pub difficulty: String,
    /// Mouse slider (`0.5..=10.0`, neutral `5.0`),.
    pub mouse_sensitivity: f32,
    /// Whether vertical mouse look is inverted (`false` by default).
    pub invert_y: bool,
}

impl Default for ShellSettings {
    /// Returns the default player settings.
    fn default() -> Self {
        Self {
            master_volume: 1.0,
            music_volume: 1.0,
            interface_volume: 1.0,
            effects_volume: 1.0,
            menu_theme: "eternal".to_string(),
            battle_size: "full".to_string(),
            difficulty: "medium".to_string(),
            mouse_sensitivity: 5.0,
            invert_y: false,
        }
    }
}

/// Complete state of the front-end shell (`createScreens`).
pub struct ShellApp {
    /// Loaded `shell.json`, `common.json`, and localization strings.
    pub data: ShellData,
    /// Screen movie, camera flythrough, whoosh, and music controller.
    pub media: ShellMedia,
    /// Current audio, video, game, and control settings.
    pub settings: ShellSettings,
    /// Player profile name and callsign editor state.
    pub profile: ProfileState,
    /// Formatted bottom-right `MAIN MENU` version string.
    pub version_text: String,
    /// Navigation stack of screens (`Gate` -> `Main` -> `Singleplayer` -> `InstantAction`, etc.).
    pub stack: Vec<ScreenId>,
    /// Selected row index per row-based screen.
    pub row_cursor: BTreeMap<&'static str, usize>,
    /// The half of a shared main menu line the highlight was last on (true: the right one).
    main_right: bool,
    /// Cached rows for the active base screen, updated when state changes.
    pub cached_rows: Vec<MenuRow>,
    /// Instant Action playlist entries (`[{ family, map, era, mode }]`, capped at `MAX_PLAYLIST`).
    pub ia_entries: Vec<PlaylistEntry>,
    /// Instant Action `RANDOM ORDER` toggle (`false` = `PLAY IN ORDER`, `true` = `RANDOM ORDER`).
    pub ia_random: bool,
    /// Instant Action's picker, settings page and Global values (`ia_setup`).
    pub ia_setup: ia_setup::IaSetup,
    /// The password prompt of a join, when one is open (`password`).
    pub password_prompt: Option<password::PasswordPrompt>,
    /// How many times a password was asked for: each ask starts with an empty field.
    pub password_asks: u32,
    /// Current options sub-page cursor.
    pub options_page_cursor: usize,
    /// Visible server entries synchronized from [`ServerBrowserService`].
    pub mp_servers: Vec<ServerEntry>,
    /// Status or error line synchronized from [`ServerBrowserService`].
    pub mp_status: Option<String>,
    /// Whether the online screen is waiting for privacy notice acceptance (`BrowserState::Notice`).
    pub mp_needs_notice: bool,
    /// The installed mods' names and authors, for CREDITS (empty without mods: the stock text).
    pub mod_credits: Vec<String>,
    /// The game's Battlefront II maps an enabled mod remade for its own missions alone, with the
    /// names of those mods (`bfe_content::mods::own_worlds`).
    pub remade_maps: BTreeMap<String, Vec<String>>,
    /// Direct connect draft address (`"127.0.0.1:18451"`).
    pub direct_connect_draft: String,
    pub direct_port_draft: String,
    pub direct_field: usize,
    /// Editable host modal drafts and list selections.
    pub host_form: HostForm,
    /// Host game configuration (`SET GAME OPTIONS` on `ScreenId::HostDialog`).
    pub host_config: HostConfig,
    /// While the map list is incomplete, opening Host must leave the saved rotation alone.
    pub mod_maps_pending: bool,
    /// Pending multiplayer action after the profile prompt finishes.
    pub(super) pending_mp_after_profile: Option<PendingMpAction>,
    /// Active modal popup (`Notice`, `ConfirmExit`, or `HostClosePrompt`), if any.
    pub popup: Option<PopupState>,
    /// Elapsed time on the click gate (for `gate::pulse`).
    pub gate_elapsed: f64,
    /// Elapsed time on the current screen (for button label pulse).
    pub pulse_elapsed: f64,
    /// Queued interface sound names (`"shell_select_change"`, `"shell_menu_accept"`, etc.).
    pub sound_queue: Vec<&'static str>,
    /// The window is still coming up out of black after a change (back from a battle): a row
    /// the pointer happens to rest on as the menus appear is highlighted without its tick.
    pub quiet_selection: bool,
    /// Queued media events from the latest screen transition.
    pub media_events: Vec<MediaEvent>,
    /// Latest [`ShellAction`] triggered by the user (`LaunchBattle`, `LaunchMultiplayer`, `ExitToWindows`).
    pub pending_action: Option<ShellAction>,
}

/// Multiplayer action deferred while `require_profile_for` prompts the player
/// to replace `DEFAULT_PLAYER_NAME` (`"PLAYER 1"`) with a custom callsign.
#[derive(Clone, Debug)]
pub(super) enum PendingMpAction {
    /// Resume hosting a local game once a profile callsign is saved.
    Host,
    /// Resume joining the selected [`ServerEntry`] once a profile callsign is saved.
    Join(Box<ServerEntry>, MultiplayerKind, bool),
}

impl ShellApp {
    /// The games the player has added, `[2004, 2005]`: a copy of the game chosen, or a map of it
    /// prepared. The version line speaks of the 2004 game's data only when that game was added; a
    /// player who never chose it is told nothing about it (its "NOT PREPARED" read like a fault).
    pub fn set_added_games(&mut self, added: [bool; 2]) {
        if !added[0] && !self.data.prepared_games()[0] {
            let kept: Vec<&str> = self.version_text.split("   ").filter(|part| !part.ends_with("NOT PREPARED")).collect();
            self.version_text = kept.join("   ");
        }
    }

    /// Creates a new `ShellApp` starting on the click gate (`ScreenId::Gate`),
    /// matching `createShell`.
    pub fn new(data: ShellData, about: Option<&AboutInfo>) -> Self {
        let mut media = ShellMedia::new(&data);
        let media_events = media.begin_enter(&data, "start", false);
        let mut version_text = version_line(about, None);
        // A player with only the 2005 game prepared: say which game's data is missing.
        if data.prepared_games() == [false, true] {
            version_text = version_text.replace("GAME DATA NOT PREPARED", "BATTLEFRONT (2004) NOT PREPARED");
        }
        let mut app = Self {
            data,
            media,
            settings: ShellSettings::default(),
            profile: ProfileState::default(),
            version_text,
            stack: vec![ScreenId::Gate],
            row_cursor: BTreeMap::new(),
            main_right: false,
            cached_rows: Vec::new(),
            ia_entries: Vec::new(),
            ia_random: false,
            ia_setup: ia_setup::IaSetup::default(),
            password_prompt: None,
            password_asks: 0,
            options_page_cursor: 0,
            mp_servers: Vec::new(),
            mp_status: None,
            mp_needs_notice: false,
            mod_credits: Vec::new(),
            remade_maps: BTreeMap::new(),
            direct_connect_draft: String::new(),
            direct_port_draft: bfe_online::direct::DEFAULT_DIRECT_PORT.to_string(),
            direct_field: 0,
            host_form: HostForm::default(),
            host_config: HostConfig::default(),
            mod_maps_pending: false,
            pending_mp_after_profile: None,
            popup: None,
            gate_elapsed: 0.0,
            pulse_elapsed: 0.0,
            sound_queue: Vec::new(),
            quiet_selection: false,
            media_events,
            pending_action: None,
        };
        app.rebuild_cached_rows();
        app
    }

    /// Rebuilds `self.cached_rows` for the current base screen.
    pub fn rebuild_cached_rows(&mut self) {
        let base = self.stack.last().copied().unwrap_or(ScreenId::Main);
        self.cached_rows = self.rows_for(base);
    }

    /// Returns the cached rows for the current base screen without allocating.
    pub fn active_rows(&self) -> &[MenuRow] {
        &self.cached_rows
    }

    /// Returns the currently highlighted row index in `self.cached_rows` for
    /// `screen` without allocating.
    pub fn selected_cached_row_index(&self, screen: ScreenId) -> usize {
        if self.cached_rows.is_empty() {
            return 0;
        }
        let key = Self::screen_key(screen);
        let raw = self
            .row_cursor
            .get(key)
            .copied()
            .unwrap_or(0)
            .min(self.cached_rows.len() - 1);
        // If the stored cursor row is enabled, return it directly; otherwise
        // fall back to the first enabled row in `cached_rows`.
        if !self.cached_rows[raw].disabled {
            return raw;
        }
        self.cached_rows
            .iter()
            .position(|r| !r.disabled)
            .unwrap_or(raw)
    }

    /// The game the main menu's ADD A GAME finds and prepares: the other one,
    /// when the player has prepared exactly one of the two.
    pub fn game_to_add(&self) -> Option<GameFamily> {
        match self.data.prepared_games() {
            [true, false] => Some(GameFamily::Swbf2),
            [false, true] => Some(GameFamily::Swbf1),
            _ => None,
        }
    }

    /// The games Instant Action's `AVAILABLE MAPS` picker offers, with their
    /// labels: each game the player has prepared a map of, in game order. A
    /// game the player has not prepared is not offered. With no map at all it offers
    /// the 2004 game, as it always did.
    pub fn ia_game_picker_options(&self) -> Vec<(GameFamily, &'static str)> {
        let offered: Vec<_> = GAME_PICKER_OPTIONS
            .iter()
            .filter(|(family, _)| self.data.maps.iter().any(|m| m.family == *family && m.extracted != Some(false)))
            .copied()
            .collect();
        if offered.is_empty() {
            GAME_PICKER_OPTIONS[..1].to_vec()
        } else {
            offered
        }
    }

    /// Returns the topmost active [`ScreenId`].
    pub fn current_screen(&self) -> ScreenId {
        // An active modal popup (`Notice`, `ConfirmExit`, or `HostClosePrompt`)
        // takes input priority over the navigation stack.
        if self.popup.is_some() {
            return ScreenId::Popup;
        }
        self.stack.last().copied().unwrap_or(ScreenId::Main)
    }

    /// Looks up a localized string in `data.strings`, falling back to `fallback`.
    /// Mirrors `say(key, fallback)`.
    pub fn say<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.data
            .strings
            .get(key)
            .map(String::as_str)
            .unwrap_or(fallback)
    }

    /// Advances the shell clocks (`gate_elapsed`, `pulse_elapsed`, and
    /// `media.update(dt)`).
    pub fn tick(&mut self, dt: f64) {
        if dt.is_finite() && dt > 0.0 {
            self.gate_elapsed += dt;
            self.pulse_elapsed += dt;
            // Step the shell media timeline (camera flythrough, bus dip, and
            // `ShellMusic` silence interval) and record any started track.
            if let Some(step) = self.media.update(dt) {
                self.media_events.push(MediaEvent::Music(step));
            }
        }
    }

    /// Drains queued interface sound cues (`"shell_select_change"`, etc.).
    pub fn drain_sounds(&mut self) -> Vec<&'static str> {
        let mut sounds = std::mem::take(&mut self.sound_queue);
        if self.quiet_selection {
            sounds.retain(|name| *name != "shell_select_change");
        }
        sounds
    }

    /// A menu track came to its end (or could not be played): the music waits its gap of silence,
    /// then plays the next track. Nothing reported the end before, so the menus fell silent after
    /// their first track.
    pub fn music_ended(&mut self, handle: crate::music::TrackHandle) {
        let step = self.media.music.ended(Some(handle));
        if step != crate::music::MusicStep::default() {
            self.media_events.push(MediaEvent::Music(step));
        }
    }

    /// Starts the menus' music again: a battle took the front end's mixer away, so the cue the
    /// menus last set plays nowhere in the new one (back from a battle the menus were silent).
    pub fn restart_menu_music(&mut self) {
        let halt = self.media.music.halt();
        self.media_events.push(MediaEvent::Music(halt));
        let step = self.media.music.set(Some(crate::music::SOUNDTRACK));
        if step != crate::music::MusicStep::default() {
            self.media_events.push(MediaEvent::Music(step));
        }
    }

    /// Drains queued [`MediaEvent`]s from recent transitions or music ticks.
    pub fn drain_media_events(&mut self) -> Vec<MediaEvent> {
        std::mem::take(&mut self.media_events)
    }

    /// Takes any pending [`ShellAction`] (`LaunchBattle`, `LaunchMultiplayer`,
    /// `ExitToWindows`, `HostCloseDecision`).
    pub fn take_action(&mut self) -> Option<ShellAction> {
        self.pending_action.take()
    }

    /// Asks the client to find and prepare `family` ([`ShellAction::AddGame`]).
    pub fn add_game(&mut self, family: bfe_family::GameFamily) {
        self.sound_queue.push("shell_menu_accept");
        self.pending_action = Some(ShellAction::AddGame(family));
    }

    /// Asks the client to open YOUR GAME CONTENT ([`ShellAction::ManageContent`]).
    pub fn manage_content(&mut self) {
        self.sound_queue.push("shell_menu_accept");
        self.pending_action = Some(ShellAction::ManageContent);
    }

    /// Returns the screen title for `screen` as a borrowed `&str` without
    /// heap allocation.
    pub fn screen_title_str(&self, screen: ScreenId) -> &str {
        match screen {
            ScreenId::Gate => "",
            ScreenId::Main => self.say("ifs.main.title", "MAIN MENU"),
            ScreenId::Singleplayer => self.say("ifs.main.sp", "SINGLEPLAYER"),
            ScreenId::InstantAction => "INSTANT ACTION",
            ScreenId::Options => "OPTIONS",
            ScreenId::OptionsPage(p) => p.title(),
            ScreenId::Profile => "PROFILE MANAGEMENT",
            ScreenId::Multiplayer => "MULTIPLAYER",
            ScreenId::MultiplayerList(kind) => kind.as_str(),
            ScreenId::DirectConnect => "DIRECT CONNECTION",
            ScreenId::HostDialog => "SET GAME OPTIONS",
            ScreenId::Mods => "MODS",
            ScreenId::Popup => "",
        }
    }

    /// Returns the screen title for `screen`.
    pub fn screen_title(&self, screen: ScreenId) -> String {
        self.screen_title_str(screen).to_string()
    }

    /// Returns the rows for any row-based screen (`Main`, `Singleplayer`,
    /// `Options`, `Profile`, `Multiplayer`, `MultiplayerList`, `HostDialog`).
    ///
    /// Mirrors the `rowScreen` definitions.
    pub fn rows_for(&self, screen: ScreenId) -> Vec<MenuRow> {
        let french = bfe_render::hud_model2::language::active().code() == "fr";
        match screen {
            // `main()`: the top-level rows, with ADD A GAME before EXIT when the
            // player has prepared one game of the two.
            ScreenId::Main => {
                let label = |english: &'static str, translated: &'static str| if french { translated } else { english };
                let mut rows = vec![
                    MenuRow::enabled("sp", label("SINGLEPLAYER", "SOLO")),
                    MenuRow::enabled("mp", label("MULTIPLAYER", "MULTIJOUEUR")),
                    MenuRow::enabled("mods", "MODS"),
                    MenuRow::enabled("replays", label("REPLAYS", "REDIFFUSIONS")),
                    MenuRow::enabled("options", "OPTIONS"),
                    MenuRow::enabled("profile", label("PROFILE MANAGEMENT", "GESTION DES PROFILS")),
                    MenuRow::enabled("export-content", label("EXPORT CONTENT", "EXPORTER")),
                    MenuRow::enabled("import-content", label("IMPORT CONTENT", "IMPORTER")),
                    MenuRow::enabled("game-content", label("GAME CONTENT", "CONTENU DU JEU")),
                ];
                if self.game_to_add().is_some() {
                    rows.push(MenuRow::enabled("add-game", label("ADD A GAME", "AJOUTER UN JEU")));
                }
                rows.push(MenuRow::enabled("quit", label(bfe_battle_ui::system_name::exit_label(), "QUITTER LE JEU")));
                rows
            }
            // `singleplayer()`: `HISTORICAL CAMPAIGN`
            // and `GALACTIC CONQUEST` are disabled; `INSTANT ACTION` is enabled.
            ScreenId::Singleplayer => vec![
                // Greyed with the reason in the row: this version does not have them yet.
                MenuRow::disabled("campaign", if french { "CAMPAGNE HISTORIQUE (PRÉVUE)" } else { "HISTORICAL CAMPAIGN (PLANNED)" }),
                MenuRow::disabled("conquest", if french { "CONQUÊTE GALACTIQUE (PRÉVUE)" } else { "GALACTIC CONQUEST (PLANNED)" }),
                MenuRow::enabled("instant", if french { "ACTION IMMÉDIATE" } else { "INSTANT ACTION" }),
            ],
            // `optionsMenu`: sub-page links and `CREDITS`.
            ScreenId::Options => vec![
                MenuRow::enabled("game", if french { "OPTIONS DE JEU" } else { "GAME OPTIONS" }),
                MenuRow::enabled("video", if french { "OPTIONS VIDÉO" } else { "VIDEO OPTIONS" }),
                MenuRow::enabled("audio", if french { "OPTIONS AUDIO" } else { "AUDIO OPTIONS" }),
                MenuRow::enabled("controls", if french { "COMMANDES" } else { "CONTROL OPTIONS" }),
                MenuRow::enabled("online", if french { "OPTIONS EN LIGNE" } else { "ONLINE OPTIONS" }),
                MenuRow::enabled("credits", if french { "GÉNÉRIQUE" } else { "CREDITS" }),
            ],
            ScreenId::OptionsPage(page) => self.option_rows(page),
            // `profile()`: current player name
            // (disabled header row), `CREATE PROFILE`, and `DELETE PROFILE`.
            ScreenId::Profile => vec![
                MenuRow::disabled("player", self.profile.name.clone()),
                MenuRow::enabled("new", if french { "CRÉER UN PROFIL" } else { "CREATE PROFILE" }),
                MenuRow::enabled("delete", if french { "SUPPRIMER LE PROFIL" } else { "DELETE PROFILE" }),
            ],
            // Classic `multiplayer()`: `HOST`, `LAN`, `ONLINE`.
            ScreenId::Multiplayer => vec![
                MenuRow::enabled("host", if french { "HÉBERGER" } else { "HOST" }),
                MenuRow::enabled("lan", "LAN"),
                MenuRow::enabled("online", if french { "EN LIGNE" } else { "ONLINE" }),
            ],
            ScreenId::MultiplayerList(kind) => {
                // Mirrors `network(kind)`: privacy notice
                // gate for `ONLINE`, error + `RETRY` on failure, or server rows
                // followed by `REFRESH` (and `DIRECT CONNECTION` on `LAN`).
                let mut rows = Vec::new();
                if self.mp_needs_notice && kind != MultiplayerKind::Lan {
                    rows.push(MenuRow::enabled("notice", if french { "ACCEPTER LA NOTICE DE CONFIDENTIALITÉ" } else { "ACCEPT ONLINE PRIVACY NOTICE" }));
                    return rows;
                }
                if let Some(err) = &self.mp_status {
                    rows.push(MenuRow::disabled("error", err.clone()));
                    rows.push(MenuRow::enabled("refresh", if french { "RÉESSAYER" } else { "RETRY" }));
                    return rows;
                }
                // Format each discovered or master-listed server as
                // `"<name>  <players>/<maxPlayers>"` (`network(kind)`).
                for srv in &self.mp_servers {
                    rows.push(MenuRow::enabled(
                        srv.id.clone(),
                        format!("{}  {}/{}", srv.name, srv.players, srv.max_players),
                    ));
                }
                // When no servers are returned, show a disabled placeholder row
                // before `REFRESH` (and `DIRECT CONNECTION` on `LAN`).
                if rows.is_empty() {
                    rows.push(MenuRow::disabled("empty", if french { "AUCUN SERVEUR DISPONIBLE" } else { "NO SERVERS AVAILABLE" }));
                }
                rows.push(MenuRow::enabled("refresh", if french { "ACTUALISER" } else { "REFRESH" }));
                if kind == MultiplayerKind::Lan {
                    rows.push(MenuRow::enabled("direct", if french { "CONNEXION DIRECTE" } else { "DIRECT CONNECTION" }));
                }
                rows
            }
            _ => Vec::new(),
        }
    }

    /// Builds the `LABEL: VALUE` rows and `RESET TO DEFAULTS` row for an
    /// [`OptionsPageId`] sub-page.
    fn option_rows(&self, page: OptionsPageId) -> Vec<MenuRow> {
        // Format each option sub-page's rows from `self.settings`.
        match page {
            OptionsPageId::Game => vec![
                MenuRow::enabled(
                    "menuTheme",
                    format!("MENU THEME: {}", self.settings.menu_theme.to_ascii_uppercase()),
                ),
                MenuRow::enabled(
                    "battleSize",
                    format!(
                        "BATTLE SIZE: {}",
                        self.settings.battle_size.to_ascii_uppercase()
                    ),
                ),
                MenuRow::enabled(
                    "difficulty",
                    format!(
                        "DIFFICULTY: {}",
                        self.settings.difficulty.to_ascii_uppercase()
                    ),
                ),
                MenuRow::enabled("reset", "RESET TO DEFAULTS"),
            ],
            // Video quality preset rows.
            OptionsPageId::Video => vec![
                MenuRow::enabled("resolution", "RESOLUTION: NATIVE"),
                MenuRow::enabled("antialiasing", "ANTIALIASING: HIGH"),
                MenuRow::enabled("shadows", "SHADOWS: HIGH"),
                MenuRow::enabled("water", "WATER QUALITY: ULTRA"),
                MenuRow::enabled("reset", "RESET TO DEFAULTS"),
            ],
            // Audio volume rows (`0%..=100%`) for master, music, effects, and interface.
            OptionsPageId::Audio => vec![
                MenuRow::enabled(
                    "masterVolume",
                    format!(
                        "MASTER VOLUME: {}%",
                        (self.settings.master_volume * 100.0).round() as u32
                    ),
                ),
                MenuRow::enabled(
                    "musicVolume",
                    format!(
                        "MUSIC VOLUME: {}%",
                        (self.settings.music_volume * 100.0).round() as u32
                    ),
                ),
                MenuRow::enabled(
                    "effectsVolume",
                    format!(
                        "EFFECTS VOLUME: {}%",
                        (self.settings.effects_volume * 100.0).round() as u32
                    ),
                ),
                MenuRow::enabled(
                    "interfaceVolume",
                    format!(
                        "INTERFACE VOLUME: {}%",
                        (self.settings.interface_volume * 100.0).round() as u32
                    ),
                ),
                MenuRow::enabled("reset", "RESET TO DEFAULTS"),
            ],
            // Keep the shell projection in the same slider units as the interface.
            OptionsPageId::Controls => vec![
                MenuRow::enabled(
                    "sensitivity",
                    format!("MOUSE SENSITIVITY: {:.1}", self.settings.mouse_sensitivity),
                ),
                MenuRow::enabled(
                    "invertY",
                    format!(
                        "INVERT Y AXIS: {}",
                        if self.settings.invert_y { "YES" } else { "NO" }
                    ),
                ),
                MenuRow::enabled("reset", "RESET TO DEFAULTS"),
            ],
        }
    }

    /// Returns the stable `row_cursor` map key for a [`ScreenId`].
    fn screen_key(screen: ScreenId) -> &'static str {
        match screen {
            ScreenId::Gate => "gate",
            ScreenId::Main => "main",
            ScreenId::Singleplayer => "sp",
            ScreenId::InstantAction => "ia",
            ScreenId::Options => "options",
            ScreenId::OptionsPage(OptionsPageId::Game) => "options-game",
            ScreenId::OptionsPage(OptionsPageId::Video) => "options-video",
            ScreenId::OptionsPage(OptionsPageId::Audio) => "options-audio",
            ScreenId::OptionsPage(OptionsPageId::Controls) => "options-controls",
            ScreenId::Profile => "profile",
            ScreenId::Multiplayer => "mp",
            ScreenId::MultiplayerList(MultiplayerKind::Lan) => "mp-lan",
            ScreenId::MultiplayerList(MultiplayerKind::Online) => "mp-online",
            ScreenId::DirectConnect => "direct",
            ScreenId::HostDialog => "host",
            ScreenId::Mods => "mods",
            ScreenId::Popup => "popup",
        }
    }

    /// Returns the currently highlighted row index for `screen`, ensuring it
    /// points at an enabled row when possible.
    pub fn selected_row_index(&self, screen: ScreenId) -> usize {
        // Fast path: reuse `cached_rows` when querying the active top-of-stack screen.
        if self.stack.last().copied() == Some(screen) && !self.cached_rows.is_empty() {
            return self.selected_cached_row_index(screen);
        }
        let rows = self.rows_for(screen);
        if rows.is_empty() {
            return 0;
        }
        let key = Self::screen_key(screen);
        let raw = self.row_cursor.get(key).copied().unwrap_or(0).min(rows.len() - 1);
        if !rows[raw].disabled {
            return raw;
        }
        rows.iter().position(|r| !r.disabled).unwrap_or(raw)
    }

    /// Sets the highlighted row index for `screen`.
    pub fn set_selected_row_index(&mut self, screen: ScreenId, index: usize) {
        let rows = self.rows_for(screen);
        if index < rows.len() && !rows[index].disabled {
            let key = Self::screen_key(screen);
            if screen == ScreenId::Main {
                match menu_places(&rows).nth(index) {
                    Some((_, MenuPart::Left)) => self.main_right = false,
                    Some((_, MenuPart::Right)) => self.main_right = true,
                    _ => {}
                }
            }
            // Queue `"shell_select_change"` whenever the highlighted row changes.
            let prev = self.row_cursor.insert(key, index);
            if prev != Some(index) {
                self.sound_queue.push("shell_select_change");
            }
        }
    }

    /// Return to the menu a battle left, including when it could not start.
    /// Replace an existing copy so Back leaves the menu in one press.
    /// Enter it normally to refresh the Instant Action picker.
    pub fn return_to_battle_menu(&mut self, screen: ScreenId) {
        if let Some(at) = self.stack.iter().rposition(|&page| page == screen) {
            self.stack.truncate(at);
        }
        self.push_screen(screen);
    }

    /// Pushes `screen` onto the navigation stack and updates [`ShellMedia`].
    pub fn push_screen(&mut self, screen: ScreenId) {
        let prev_media = self
            .stack
            .last()
            .map(|s| s.media_id())
            .unwrap_or("start");
        self.stack.push(screen);
        self.rebuild_cached_rows();
        // Initialize this screen's cursor to its first enabled row on first visit.
        let key = Self::screen_key(screen);
        if !self.row_cursor.contains_key(key) {
            let first_enabled = self
                .cached_rows
                .iter()
                .position(|r| !r.disabled)
                .unwrap_or(0);
            self.row_cursor.insert(key, first_enabled);
        }
        // Entering `INSTANT ACTION` keeps its picker on a game the player has prepared.
        if screen == ScreenId::InstantAction {
            self.ia_setup_settle();
        }
        // The Direct Connection dialog opens on its address, wherever it was left.
        if screen == ScreenId::DirectConnect {
            self.direct_field = 0;
        }
        // Transition background movie and music when entering a screen with a
        // different `media_id` (or when first arriving on `Main` from `Gate`).
        let new_media = screen.media_id();
        if new_media != prev_media || self.stack.len() == 2 {
            let evs = self.media.begin_enter(&self.data, new_media, false);
            self.media_events.extend(evs);
        }
    }

    /// Pops the current screen (or invokes `Main`'s `backAction` which pushes
    /// `Profile`, matching `screen.backAction = push(profile)`).
    pub fn back(&mut self) {
        // Dismissing a modal popup (`Notice`, `ConfirmExit`, or `HostClosePrompt`)
        // plays `"shell_menu_cancel"` without popping the underlying screen.
        if let Some(popup) = self.popup.take() {
            self.host_form.pending_start = false;
            self.sound_queue.push("shell_menu_cancel");
            if matches!(popup, PopupState::HostClosePrompt { .. }) {
                self.pending_action = Some(ShellAction::HostCloseDecision(2));
            }
            if let PopupState::Choice { kind, buttons, .. } = popup {
                self.pending_action = Some(ShellAction::Choice(kind, buttons.len().saturating_sub(1)));
            }
            return;
        }
        // Cancelling the profile callsign editor discards any pending
        // multiplayer host/join action (`requireProfile` returning `false`).
        if self.profile.editing {
            self.profile.cancel();
            self.pending_mp_after_profile = None;
            self.sound_queue.push("shell_menu_cancel");
            return;
        }
        match self.current_screen() {
            ScreenId::Gate => {}
            ScreenId::Main => {
                // In `src/shell/screens.js`: `screen.backAction = push(profile)`.
                self.sound_queue.push("shell_menu_enter");
                self.push_screen(ScreenId::Profile);
            }
            _ => {
                // Pop the current screen and notify `ShellMedia` with `back = true`
                // so returning to a screen triggers its camera return move.
                if self.stack.len() > 1 {
                    self.stack.pop();
                    self.rebuild_cached_rows();
                    // Coming back to a screen is `exit`; `cancel` is a popup's NO (`ScreenStack.pop`).
                    self.sound_queue.push("shell_menu_exit");
                    let top = self.current_screen();
                    let evs = self.media.begin_enter(&self.data, top.media_id(), true);
                    self.media_events.extend(evs);
                }
            }
        }
    }

    /// Unlocks the initial click gate (`ScreenId::Gate`) and transitions into
    /// `ScreenId::Main`.
    pub fn unlock_gate(&mut self) {
        if self.current_screen() == ScreenId::Gate {
            self.stack.clear();
            self.stack.push(ScreenId::Main);
            self.rebuild_cached_rows();
            let first_enabled = self
                .cached_rows
                .iter()
                .position(|r| !r.disabled)
                .unwrap_or(0);
            self.row_cursor
                .insert(Self::screen_key(ScreenId::Main), first_enabled);
            self.main_right = false;
            self.sound_queue.push("shell_menu_enter");
            let evs = self.media.begin_enter(&self.data, "main", false);
            self.media_events.extend(evs);
        }
    }

    /// Moves the selection cursor up (`delta = -1`) or down (`delta = 1`) on
    /// the active screen.
    pub fn move_vertical(&mut self, delta: isize) {
        if let Some(PopupState::HostClosePrompt { selected, .. }) = &mut self.popup {
            let next = (((*selected as isize + delta) % 3) + 3) % 3;
            *selected = next as usize;
            self.sound_queue.push("shell_select_change");
            return;
        }
        // Popups with grouped release notes use Up/Down to scroll the notes, and Left/Right/Tab
        // to switch buttons.
        if matches!(self.popup, Some(PopupState::Choice { notes: Some(_), .. })) {
            return;
        }
        if self.step_choice(delta) {
            return;
        }
        if self.popup.is_some() || self.profile.editing {
            return;
        }
        let screen = self.current_screen();
        // In `INSTANT ACTION`, Up/Down walks the picker's maps.
        if screen == ScreenId::InstantAction {
            self.ia_setup_key(if delta < 0 { "ArrowUp" } else { "ArrowDown" });
            return;
        }

        if screen == ScreenId::Main {
            self.move_main_vertical(delta);
            return;
        }

        // Wrap-around vertical navigation across enabled rows on row-based screens.
        let rows = self.rows_for(screen);
        let enabled_indices: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.disabled)
            .map(|(i, _)| i)
            .collect();
        if enabled_indices.is_empty() {
            return;
        }
        let current = self.selected_row_index(screen);
        let pos = enabled_indices
            .iter()
            .position(|&i| i == current)
            .unwrap_or(0);
        let len = enabled_indices.len() as isize;
        let next_pos = (((pos as isize + delta) % len) + len) % len;
        let next_idx = enabled_indices[next_pos as usize];
        self.set_selected_row_index(screen, next_idx);
    }

    /// Up/Down on the main menu goes a line at a time (wrapping), and on a shared
    /// line takes the half the highlight was last on.
    fn move_main_vertical(&mut self, delta: isize) {
        let rows = self.rows_for(ScreenId::Main);
        let places: Vec<_> = menu_places(&rows).collect();
        let Some(&(line, _)) = places.get(self.selected_row_index(ScreenId::Main)) else {
            return;
        };
        let lines = places.last().map_or(0, |place| place.0) + 1;
        let want = if self.main_right { MenuPart::Right } else { MenuPart::Left };
        for step in 1..=lines {
            let next = if delta < 0 { (line + lines - step) % lines } else { (line + step) % lines };
            let mut on = (0..rows.len()).filter(|&at| places[at].0 == next && !rows[at].disabled);
            let first = on.clone().next();
            if let Some(at) = on.find(|&at| places[at].1 == want).or(first) {
                self.set_selected_row_index(ScreenId::Main, at);
                return;
            }
        }
    }

    /// Moves the highlight across the answers of an open [`PopupState::Choice`] (wrapping).
    /// False when no choice is open.
    fn step_choice(&mut self, delta: isize) -> bool {
        let Some(PopupState::Choice { buttons, selected, .. }) = &mut self.popup else {
            return false;
        };
        let count = buttons.len().max(1) as isize;
        *selected = (((*selected as isize + delta) % count + count) % count) as usize;
        if count > 1 {
            self.sound_queue.push("shell_select_change");
        }
        true
    }

    /// Moves focus horizontally (`delta = -1` or `1`) on screens with multiple
    /// columns or buttons (`ConfirmExit` popup, `HostClosePrompt`,
    /// `OptionsPage` sliders, `HostDialog` options).
    pub fn move_horizontal(&mut self, delta: isize) {
        // Left/Right on `EXIT TO <system>?` toggles focus between `YES` and `NO`.
        if let Some(PopupState::ConfirmExit { selected_yes, .. } | PopupState::OnlineNotice {selected_accept:selected_yes,..}) = &mut self.popup {
            *selected_yes = !*selected_yes;
            self.sound_queue.push("shell_select_change");
            return;
        }
        // Left/Right on `HostClosePrompt` cycles across the 3 buttons (`0..3`).
        if let Some(PopupState::HostClosePrompt { selected, .. }) = &mut self.popup {
            let next = (((*selected as isize + delta) % 3) + 3) % 3;
            *selected = next as usize;
            self.sound_queue.push("shell_select_change");
            return;
        }
        if self.step_choice(delta) {
            return;
        }
        let screen = self.current_screen();
        // Left/Right on the main menu goes between the two rows of a shared line.
        if screen == ScreenId::Main && self.popup.is_none() && !self.profile.editing {
            let rows = self.rows_for(screen);
            let at = self.selected_row_index(screen);
            let place = menu_places(&rows).nth(at);
            match place {
                Some((_, MenuPart::Left)) if delta > 0 => self.set_selected_row_index(screen, at + 1),
                Some((_, MenuPart::Right)) if delta < 0 => self.set_selected_row_index(screen, at - 1),
                _ => {}
            }
        }
        // Left/Right on an options sub-page steps the selected slider or toggle.
        if let ScreenId::OptionsPage(page) = screen {
            self.adjust_option(page, delta);
        }
    }

    /// Steps the currently selected option on `page` left (`delta = -1`) or
    /// right (`delta = 1`), clamping volumes to `0.0..=1.0`, cycling
    /// `menu_theme` across `["eternal", "bf1", "bf2"]`, and queuing
    /// `"shell_select_change"`.
    pub(super) fn adjust_option(&mut self, page: OptionsPageId, delta: isize) {
        let rows = self.rows_for(ScreenId::OptionsPage(page));
        let idx = self.selected_row_index(ScreenId::OptionsPage(page));
        let Some(row) = rows.get(idx) else {
            return;
        };
        let step = (delta as f32) * 0.1;
        match (page, row.id.as_str()) {
            (OptionsPageId::Audio, "masterVolume") => {
                self.settings.master_volume = (self.settings.master_volume + step).clamp(0.0, 1.0);
                self.sound_queue.push("shell_select_change");
            }
            (OptionsPageId::Audio, "musicVolume") => {
                self.settings.music_volume = (self.settings.music_volume + step).clamp(0.0, 1.0);
                self.sound_queue.push("shell_select_change");
            }
            (OptionsPageId::Audio, "effectsVolume") => {
                self.settings.effects_volume =
                    (self.settings.effects_volume + step).clamp(0.0, 1.0);
                self.sound_queue.push("shell_select_change");
            }
            (OptionsPageId::Audio, "interfaceVolume") => {
                self.settings.interface_volume =
                    (self.settings.interface_volume + step).clamp(0.0, 1.0);
                self.sound_queue.push("shell_select_change");
            }
            // Cycle the front-end look across `"eternal"`, `"bf1"`, and `"bf2"`.
            (OptionsPageId::Game, "menuTheme") => {
                let themes = ["eternal", "bf1", "bf2"];
                let cur = themes
                    .iter()
                    .position(|&t| t == self.settings.menu_theme)
                    .unwrap_or(0) as isize;
                let next = (((cur + delta) % 3) + 3) % 3;
                self.settings.menu_theme = themes[next as usize].to_string();
                self.sound_queue.push("shell_select_change");
            }
            (OptionsPageId::Controls, "sensitivity") => {
                use bfe_interface::settings::{MOUSE_SENSITIVITY_RANGE, MOUSE_SENSITIVITY_STEP};
                let [min, max] = MOUSE_SENSITIVITY_RANGE;
                let ticks = (f64::from(self.settings.mouse_sensitivity) / MOUSE_SENSITIVITY_STEP).round();
                self.settings.mouse_sensitivity =
                    ((ticks + delta as f64) * MOUSE_SENSITIVITY_STEP).clamp(min, max) as f32;
                self.sound_queue.push("shell_select_change");
            }
            (OptionsPageId::Controls, "invertY") => {
                self.settings.invert_y = !self.settings.invert_y;
                self.sound_queue.push("shell_select_change");
            }
            _ => {}
        }
        self.rebuild_cached_rows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_online::browser::{RotationItem, ServerBrowser};
    use serde_json::json;

    // Builds minimal `ShellData` with one single-era map (`geo1`: `cw`) and
    // one dual-era map (`bes2`: `cw` + `gcw`) for navigation tests.
    fn test_shell_data() -> ShellData {
        let shell = json!({
            "maps": [
                {
                    "id": "geo1",
                    "name": "GEONOSIS: SPIRE",
                    "extracted": true,
                    "eras": { "cw": { "teams": ["rep", "cis"] } }
                },
                {
                    "id": "bes2",
                    "name": "BESPIN: CLOUD CITY",
                    "extracted": true,
                    "eras": {
                        "cw": { "teams": ["rep", "cis"] },
                        "gcw": { "teams": ["all", "imp"] }
                    }
                }
            ]
        });
        crate::data::read_shell_data(Some(&shell), None, None)
    }

    /// A prepared 2005 map with invented id and labels: `cw` in two modes,
    /// `gcw` in one.
    fn swbf2_test_map(id: &str, name: &str) -> crate::data::ShellMap {
        use crate::data::{MapEraInfo, MapMode};
        let mode = |code: &str, label: &str| MapMode { code: code.into(), label: label.into() };
        let era = |label: &str, modes| MapEraInfo { extracted: Some(true), label: Some(label.into()), modes, ..MapEraInfo::default() };
        crate::data::ShellMap {
            family: GameFamily::Swbf2,
            id: id.into(),
            name: name.into(),
            title_resolved: true,
            name_key: None,
            extracted: Some(true),
            eras: [("cw".to_string(), era("OLD WAR", vec![mode("con", "TAKE AND HOLD"), mode("ctf", "TWO BANNERS")])),
                ("gcw".to_string(), era("NEW WAR", vec![mode("eli", "CHAMPIONS")]))].into_iter().collect(),
            fly: None,
            load: None,
            mod_id: None,
            mod_name: None,
            mod_authors: Vec::new(),
        }
    }

    #[test]
    fn returning_to_the_battle_menu_does_not_stack_extra_pages() {
        let mut app = ShellApp::new(test_shell_data(), None);
        app.unlock_gate();
        // A direct join has no multiplayer menu in its history.
        app.return_to_battle_menu(ScreenId::Multiplayer);
        for _ in 0..2 {
            app.push_screen(ScreenId::MultiplayerList(MultiplayerKind::Online));
            app.return_to_battle_menu(ScreenId::Multiplayer);
            assert_eq!(app.current_screen(), ScreenId::Multiplayer);
        }
        app.popup = Some(PopupState::Notice { message: "Join refused".into() });
        app.back();
        assert_eq!(app.current_screen(), ScreenId::Multiplayer);
        app.back();
        assert_eq!(app.current_screen(), ScreenId::Main);
    }

    #[test]
    fn returning_to_the_battle_menu_settles_the_local_picker() {
        let mut app = ShellApp::new(test_shell_data(), None);
        app.unlock_gate();
        app.push_screen(ScreenId::Singleplayer);
        app.push_screen(ScreenId::InstantAction);
        // A launch can fail after the selected map is no longer available.
        app.ia_setup.picker.map = app.ia_maps().len();
        app.return_to_battle_menu(ScreenId::InstantAction);
        assert!(app.ia_setup.picker.map < app.ia_maps().len());
        app.back();
        assert_eq!(app.current_screen(), ScreenId::Singleplayer);
    }

    // Instant Action's game picker offers exactly the games the player has
    // prepared a map of: the 2004 game alone, both, or the 2005 game alone,
    // and a game the player lacks can never be chosen. The picker lists the
    // chosen game's maps; choosing a game moves it to its first map.
    #[test]
    fn the_game_picker_offers_only_the_games_the_player_has_prepared() {
        use ia_setup::IaControl;
        let mut app = ShellApp::new(test_shell_data(), None);
        app.ia_setup_settle();
        assert_eq!(app.ia_game_picker_options(), vec![(GameFamily::Swbf1, "BATTLEFRONT (2004)")]);
        app.ia_control(IaControl::Game(1));
        let ids = |app: &ShellApp| app.ia_maps().into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!((app.ia_setup.picker.family, ids(&app)), (GameFamily::Swbf1, vec!["geo1".to_string(), "bes2".to_string()]));

        app.data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        assert_eq!(app.ia_game_picker_options(),
            vec![(GameFamily::Swbf1, "BATTLEFRONT (2004)"), (GameFamily::Swbf2, "BATTLEFRONT II (2005)")]);
        app.ia_control(IaControl::Map(1));
        app.ia_control(IaControl::Game(1));
        assert_eq!((app.ia_setup.picker.family, app.ia_setup.picker.map, ids(&app)), (GameFamily::Swbf2, 0, vec!["zq1a".to_string()]));

        // Only the 2005 game prepared: Instant Action opens on it.
        app.data.maps.retain(|m| m.family == GameFamily::Swbf2);
        app.ia_setup.picker.family = GameFamily::Swbf1;
        app.ia_setup_settle();
        assert_eq!(app.ia_game_picker_options(), vec![(GameFamily::Swbf2, "BATTLEFRONT II (2005)")]);
        assert_eq!(app.ia_setup.picker.family, GameFamily::Swbf2);
    }

    // A greyed menu row says why it is greyed: the two single-player modes this
    // version does not have yet read PLANNED, as LEADERBOARD does.
    #[test]
    fn the_single_player_modes_not_built_yet_say_they_are_planned() {
        let app = ShellApp::new(test_shell_data(), None);
        let rows = app.rows_for(ScreenId::Singleplayer);
        let greyed: Vec<&str> = rows.iter().filter(|r| r.disabled).map(|r| r.label.as_str()).collect();
        let expected = if bfe_render::hud_model2::language::active().code() == "fr" {
            ["CAMPAGNE HISTORIQUE (PRÉVUE)", "CONQUÊTE GALACTIQUE (PRÉVUE)"]
        } else {
            ["HISTORICAL CAMPAIGN (PLANNED)", "GALACTIC CONQUEST (PLANNED)"]
        };
        assert_eq!(greyed, expected);
        assert!(rows.iter().any(|r| r.id == "instant" && !r.disabled));
    }

    // ADD A GAME sits before EXIT while the player has one game of the two and
    // opens finding and preparing the other; with both (or none) it is not there.
    #[test]
    fn add_a_game_offers_the_other_game_while_one_is_prepared() {
        let mut browser = ServerBrowser::default();
        let mut app = ShellApp::new(test_shell_data(), None);
        app.handle_key("Enter", false, false, false, &mut browser);
        let ids = |app: &ShellApp| app.rows_for(ScreenId::Main).into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(&app).iter().rev().take(2).map(String::as_str).collect::<Vec<_>>(), ["quit", "add-game"]);
        let at = ids(&app).iter().position(|id| id == "add-game").unwrap();
        app.set_selected_row_index(ScreenId::Main, at);
        app.accept(&mut browser);
        assert_eq!(app.take_action(), Some(ShellAction::AddGame(GameFamily::Swbf2)));
        app.data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        assert!(app.game_to_add().is_none() && !ids(&app).contains(&"add-game".to_string()));
        app.data.maps.retain(|m| m.family == GameFamily::Swbf2);
        assert_eq!(app.game_to_add(), Some(GameFamily::Swbf1));
    }

    // GAME CONTENT stays on the Main Menu even when both games are prepared
    // and ADD A GAME is hidden, opening YOUR GAME CONTENT via ManageContent.
    #[test]
    fn game_content_stays_reachable_when_both_games_are_prepared() {
        let mut browser = ServerBrowser::default();
        let mut data = test_shell_data();
        data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        let mut app = ShellApp::new(data, None);
        app.handle_key("Enter", false, false, false, &mut browser);
        let rows = app.rows_for(ScreenId::Main);
        assert!(!rows.iter().any(|r| r.id == "add-game"));
        let content_label = if bfe_render::hud_model2::language::active().code() == "fr" { "CONTENU DU JEU" } else { "GAME CONTENT" };
        let at = rows
            .iter()
            .position(|r| r.id == "game-content" && r.label == content_label && !r.disabled)
            .expect("GAME CONTENT must appear on Main Menu");
        app.set_selected_row_index(ScreenId::Main, at);
        app.accept(&mut browser);
        assert_eq!(app.take_action(), Some(ShellAction::ManageContent));
    }

    // Main menu omits PLAY NOW for every combination of prepared games (both,
    // 2004 only, 2005 only, neither) and opens with SINGLEPLAYER as the first
    // and default focused row; vertical navigation wraps cleanly across all rows.
    #[test]
    fn main_menu_opens_on_singleplayer_without_play_now() {
        let mut browser = ServerBrowser::default();
        let both = || {
            let mut data = test_shell_data();
            data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
            data
        };
        let only_2004 = test_shell_data;
        let only_2005 = || {
            let mut data = both();
            data.maps.retain(|m| m.family == GameFamily::Swbf2);
            data
        };
        let neither = || {
            let mut data = test_shell_data();
            data.maps.clear();
            data
        };
        for (name, data, expects_add) in [
            ("both games", both(), false),
            ("2004 only", only_2004(), true),
            ("2005 only", only_2005(), true),
            ("neither game", neither(), false),
        ] {
            let mut app = ShellApp::new(data, None);
            // The key that lifts the title is consumed: the menu opens on SINGLEPLAYER.
            app.handle_key("Enter", false, false, false, &mut browser);
            assert!(app.take_action().is_none(), "{name}: one Enter on the title stays on Main");
            assert_eq!(app.current_screen(), ScreenId::Main, "{name}");
            let rows = app.rows_for(ScreenId::Main);
            assert!(!rows.iter().any(|r| r.id == "play" || r.label == "PLAY NOW"), "{name}: PLAY NOW must be absent");
            assert_eq!(rows[0], MenuRow::enabled("sp", if bfe_render::hud_model2::language::active().code() == "fr" { "SOLO" } else { "SINGLEPLAYER" }), "{name}: SINGLEPLAYER is top row");
            // MODS follows the two ways to play: what a mod changes is what the player plays.
            assert_eq!(rows[2], MenuRow::enabled("mods", "MODS"), "{name}: MODS is the third row");
            assert_eq!(app.selected_row_index(ScreenId::Main), 0, "{name}: SINGLEPLAYER is focused by default");
            assert_eq!(rows.iter().any(|r| r.id == "add-game"), expects_add, "{name}: ADD A GAME presence");
            // Up wraps from row 0 to the exit row; Down wraps back to SINGLEPLAYER.
            app.move_vertical(-1);
            assert_eq!(rows[app.selected_row_index(ScreenId::Main)].id, "quit", "{name}: Up wraps to exit");
            app.move_vertical(1);
            assert_eq!(app.selected_row_index(ScreenId::Main), 0, "{name}: Down wraps back to SINGLEPLAYER");
            // Next Enter opens SINGLEPLAYER with INSTANT ACTION selected.
            app.accept(&mut browser);
            assert_eq!(app.current_screen(), ScreenId::Singleplayer, "{name}");
            let sp_rows = app.rows_for(ScreenId::Singleplayer);
            assert_eq!(sp_rows[app.selected_row_index(ScreenId::Singleplayer)].id, "instant", "{name}");
        }
    }

    // EXPORT and IMPORT CONTENT share a line, as do GAME CONTENT and ADD A GAME while
    // both are there: Left/Right goes between the two, Up/Down goes a line at a time
    // and keeps to the half last used, and every row can still be reached and chosen.
    #[test]
    fn main_menu_rows_sharing_a_line_are_all_reachable() {
        let mut browser = ServerBrowser::default();
        let mut both = test_shell_data();
        both.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        for (data, lines) in [(both, 9), (test_shell_data(), 9)] {
            let mut app = ShellApp::new(data, None);
            app.handle_key("Enter", false, false, false, &mut browser);
            let rows = app.rows_for(ScreenId::Main);
            let places: Vec<_> = menu_places(&rows).collect();
            assert_eq!(places.last().map(|p| p.0 + 1), Some(lines));
            let add = rows.iter().any(|r| r.id == "add-game");
            let at = |app: &ShellApp| rows[app.selected_row_index(ScreenId::Main)].id.clone();
            let press = |app: &mut ShellApp, browser: &mut ServerBrowser, key: &str| {
                app.handle_key(key, false, false, false, browser);
                at(app)
            };
            // Down the full-width lines to a shared one, entering on its left.
            for id in ["mp", "mods", "replays", "options", "profile", "export-content"] {
                assert_eq!(press(&mut app, &mut browser, "ArrowDown"), id);
            }
            assert_eq!(press(&mut app, &mut browser, "ArrowLeft"), "export-content");
            assert_eq!(press(&mut app, &mut browser, "ArrowRight"), "import-content");
            assert_eq!(press(&mut app, &mut browser, "ArrowRight"), "import-content");
            // The right half is kept on the way down and back up.
            let below = if add { "add-game" } else { "game-content" };
            assert_eq!(press(&mut app, &mut browser, "ArrowDown"), below);
            if add {
                assert_eq!(press(&mut app, &mut browser, "a"), "game-content");
                assert_eq!(press(&mut app, &mut browser, "d"), "add-game");
            }
            assert_eq!(press(&mut app, &mut browser, "ArrowDown"), "quit");
            // Left/Right does nothing on a row with a line to itself.
            assert_eq!(press(&mut app, &mut browser, "ArrowLeft"), "quit");
            assert_eq!(press(&mut app, &mut browser, "ArrowUp"), below);
            assert_eq!(press(&mut app, &mut browser, "ArrowUp"), "import-content");
            assert_eq!(press(&mut app, &mut browser, "ArrowUp"), "profile");
            assert_eq!(press(&mut app, &mut browser, "ArrowDown"), "import-content");
            // The pointer over the left half moves the kept half with it.
            let export = rows.iter().position(|r| r.id == "export-content").unwrap();
            app.set_selected_row_index(ScreenId::Main, export);
            assert_eq!(press(&mut app, &mut browser, "ArrowDown"), "game-content");
            for (key, id, action) in [
                ("ArrowUp", "export-content", TransferKind::Export),
                ("ArrowRight", "import-content", TransferKind::Import),
            ] {
                assert_eq!(press(&mut app, &mut browser, key), id);
                app.handle_key("Enter", false, false, false, &mut browser);
                assert_eq!(app.take_action(), Some(ShellAction::ContentTransfer(action)));
            }
        }
    }

    // MODS opens the mod manager as a screen of its own and BACK comes home to the
    // main menu with MODS still highlighted.
    #[test]
    fn mods_opens_the_manager_and_back_returns_to_the_main_menu() {
        let mut browser = ServerBrowser::default();
        let mut app = ShellApp::new(test_shell_data(), None);
        app.handle_key("Enter", false, false, false, &mut browser);
        let rows = app.rows_for(ScreenId::Main);
        let mods = rows.iter().position(|r| r.id == "mods").expect("MODS row");
        app.set_selected_row_index(ScreenId::Main, mods);
        app.accept(&mut browser);
        assert_eq!(app.current_screen(), ScreenId::Mods);
        assert_eq!(app.screen_title_str(ScreenId::Mods), "MODS");
        assert_eq!(crate::transition::shown(&app).1.key, "mods");
        app.back();
        assert_eq!(app.current_screen(), ScreenId::Main);
        assert_eq!(app.selected_row_index(ScreenId::Main), mods);
    }

    // Instant Action is the shared picker without the Host page: ADD MAPS adds
    // the highlighted map's ticked battles of either game, an unticked mode is
    // left out, and LAUNCH plays the playlist with the Global page's AI (No AI
    // turns it off; the game's 16 keeps each mission's own count).
    #[test]
    fn instant_action_adds_ticked_battles_of_both_games_and_launches_with_its_ai() {
        use ia_setup::IaControl;
        let mut data = test_shell_data();
        data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        let mut app = ShellApp::new(data, None);
        app.ia_entries.clear();
        app.ia_setup_settle();
        assert!(!ShellApp::ia_pages().contains(&match_pages::Page::Host));
        assert_eq!(app.ia_setup.picker.family, GameFamily::Swbf1);
        app.ia_control(IaControl::AddMaps);
        assert_eq!(app.ia_entries.len(), 1, "geo1 in its one era");
        app.ia_control(IaControl::Game(1));
        assert_eq!(app.ia_setup.picker.family, GameFamily::Swbf2);
        let ctf = app.ia_setup.picker.modes(&app.ia_maps()).iter().position(|m| m.code == "ctf").unwrap();
        app.ia_control(IaControl::Mode(ctf));
        app.ia_control(IaControl::AddMaps);
        let added: Vec<(&str, &str)> = app.ia_entries[1..].iter().map(|e| (e.era.as_deref().unwrap_or(""), e.mode.as_str())).collect();
        assert_eq!(added.len(), 2, "{added:?}");
        assert!(added.contains(&("cw", "con")) && added.contains(&("gcw", "eli")) && !added.iter().any(|(_, m)| *m == "ctf"));
        app.ia_control(IaControl::AddMaps);
        assert_eq!(app.ia_entries.len(), 3, "a battle already in the playlist is not added twice");

        app.ia_control(IaControl::Setting("aiDifficulty".into(), 1));
        app.ia_control(IaControl::Setting("aiUnits".into(), 8));
        app.ia_control(IaControl::Launch);
        match app.take_action() {
            Some(ShellAction::LaunchBattle(req)) => {
                assert_eq!(req.playlist.map(|p| p.entries.len()), Some(3));
                let ai = req.ai.expect("the Global page's AI");
                assert_eq!((ai.mode.as_str(), ai.difficulty.as_str(), ai.units_per_team), ("enhanced", "hard", Some(8)));
            }
            other => panic!("expected a launch, got {other:?}"),
        }
        app.ia_control(IaControl::Setting("aiUnits".into(), 0));
        assert_eq!(app.ia_battle_ai().mode, "off");
        app.ia_control(IaControl::Setting("aiUnits".into(), 16));
        assert_eq!(app.ia_battle_ai().units_per_team, None, "the game's own count");
        app.ia_control(IaControl::Setting("mapOrder".into(), 1));
        assert!(app.ia_random && app.ia_setting("mapOrder") == 1);
        app.ia_control(IaControl::RemoveAll);
        app.ia_control(IaControl::Launch);
        assert!(app.take_action().is_none() && app.ia_setup.error.is_some());
        // A battle takes its mode page's changed values only.
        use ia_setup::{mode_rules, ModeRules};
        assert_eq!(mode_rules(&app.ia_battle_ai().rules, "con"), ModeRules::default(), "nothing changed on the Conquest page");
        app.ia_control(IaControl::Setting("conTimer".into(), 20));
        app.ia_control(IaControl::Setting("conReinforcements".into(), 200));
        app.ia_control(IaControl::Setting("huntScore".into(), 80));
        let rules = app.ia_battle_ai().rules;
        assert_eq!(mode_rules(&rules, "con"), ModeRules { time_limit_minutes: Some(20), reinforcement_percent: Some(200), ..ModeRules::default() });
        assert_eq!(mode_rules(&rules, "hunt").score_limit, Some(80));
        assert_eq!(mode_rules(&rules, "eli"), ModeRules::default());
        // A battle that cannot load is named in words, never the loader's text.
        assert_eq!(app.cannot_play_message(GameFamily::Swbf2, "zq1a"), "FIELD OF ASH cannot be played yet in this version. Choose another battle.");
        assert!(app.cannot_play_message(GameFamily::Swbf2, "dea1").starts_with("DEATH STAR cannot"));
    }

    // SHUFFLE mixes the playlist's order and keeps every entry, a repeat
    // included, with its map, era and mode; under two entries it does nothing.
    #[test]
    fn shuffle_keeps_every_playlist_entry_in_a_new_order() {
        use ia_setup::IaControl;
        let seeded = |seed: u32| {
            let mut s = seed;
            move || {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                f64::from(s) / 4_294_967_296.0
            }
        };
        let mut app = ShellApp::new(test_shell_data(), None);
        let battle = |map: &str, era: &str, mode: &str| PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, map, Some(era), mode);
        app.ia_entries = vec![
            battle("zq1a", "cw", "con"),
            battle("zq1a", "gcw", "ctf"),
            battle("zq1a", "cw", "con"),
            battle("zq1b", "cw", "eli"),
            battle("zq1c", "gcw", "con"),
        ];
        let before = app.ia_entries.clone();
        app.shuffle_ia(seeded(7));
        assert_eq!(app.ia_entries, crate::launch::shuffle(&before, seeded(7)), "the battle queue's own shuffle");
        assert_ne!(app.ia_entries, before, "seed 7 changes this order");
        let sorted = |entries: &[PlaylistEntry]| {
            let mut text: Vec<String> = entries.iter().map(PlaylistEntry::format_prefixed).collect();
            text.sort();
            text
        };
        assert_eq!(sorted(&app.ia_entries), sorted(&before), "every entry stays, the repeat too");
        // The button and S reach the same shuffle; under two entries neither does anything.
        // (Both draw from the clock, so a press may land on the same order: some press changes it.)
        let press = |app: &mut ShellApp, key: bool| {
            let shown = app.ia_entries.clone();
            (0..64).any(|_| {
                if key { app.ia_setup_key("s") } else { app.ia_control(IaControl::Shuffle) };
                app.ia_entries != shown
            })
        };
        assert!(press(&mut app, true), "S shuffles");
        assert!(press(&mut app, false), "the button shuffles");
        assert_eq!(sorted(&app.ia_entries), sorted(&before), "both keep the same entries");
        app.ia_entries.truncate(1);
        let one = app.ia_entries.clone();
        app.ia_control(IaControl::Shuffle);
        app.ia_setup_key("S");
        assert_eq!(app.ia_entries, one);
        app.ia_entries.clear();
        app.ia_control(IaControl::Shuffle);
        assert!(app.ia_entries.is_empty());
        // LAUNCH plays the shown order (no random order chosen on its page).
        app.ia_entries = before.clone();
        app.shuffle_ia(seeded(7));
        let shown = app.ia_entries.clone();
        app.ia_control(IaControl::Launch);
        match app.take_action() {
            Some(ShellAction::LaunchBattle(req)) => {
                assert_eq!(req.playlist.map(|p| p.entries), Some(shown), "the shuffled order is the order played");
            }
            other => panic!("expected a launch, got {other:?}"),
        }
    }

    #[test]
    fn opening_host_while_mod_maps_are_pending_preserves_the_saved_rotation() {
        let mut app = ShellApp::new(test_shell_data(), None);
        let saved = vec![PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "zq1a", Some("cw"), "con")];
        app.host_config.playlist = saved.clone();
        app.mod_maps_pending = true;
        app.open_host_dialog();
        assert_eq!(app.host_config.playlist, saved, "the settings save sees the original playlist");
        app.data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        app.data.later_online = Some(["swbf2/zq1a:cw:con".into()].into());
        app.settle_mod_maps();
        assert_eq!(app.host_config.playlist, saved);
        assert!(!app.mod_maps_pending);

        app.mod_maps_pending = true;
        app.back();
        app.ia_entries = saved.clone();
        app.data.maps.retain(|map| map.id != "zq1a");
        app.finish_mod_read();
        assert_eq!(app.ia_entries, saved);
        assert_eq!(app.host_config.playlist, saved);
    }

    #[test]
    fn instant_action_and_host_recheck_playlists_after_a_mod_change() {
        let mut data = test_shell_data();
        data.maps.push(swbf2_test_map("zq1a", "FIELD OF ASH"));
        data.later_playable = Some(["swbf2/zq1a:cw:con".into()].into());
        data.later_online = Some(["swbf2/zq1a:cw:ctf".into()].into());
        let mut app = ShellApp::new(data, None);
        let entry = |mode: &str| PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "zq1a", Some("cw"), mode);
        app.host_config.playlist = vec![entry("con")];
        app.execute_host();
        assert!(app.host_form.error.is_some() && app.take_action().is_none());
        app.ia_entries = vec![entry("ctf")];
        app.ia_control(ia_setup::IaControl::Launch);
        assert!(app.ia_setup.error.is_some() && app.take_action().is_none());
        app.open_host_dialog();
        assert!(app.host_config.playlist.contains(&entry("ctf")));
        assert!(!app.host_config.playlist.contains(&entry("con")));
        app.ia_entries = vec![entry("con")];
        app.data.maps.retain(|map| map.name != "FIELD OF ASH");
        app.remade_maps.insert("zq1a".into(), vec!["Old pack".into()]);
        app.settle_mod_maps();
        assert!(app.remade_maps.is_empty(), "a new map list must drop the previous mods' map notes");
        assert!(app.ia_entries.is_empty());
        assert!(!app.host_config.playlist.contains(&entry("ctf")));
    }

    #[test]
    fn instant_action_uses_the_unit_count_shown_on_its_mode_page() {
        use ia_setup::{mode_rules, IaControl};
        for (mode, id) in [("con", "conAiUnits"), ("ass", "assAiUnits"), ("ctf", "ctfAiUnits"), ("1flag", "ctfAiUnits")] {
            let mut app = ShellApp::new(test_shell_data(), None);
            app.ia_control(IaControl::Setting("aiUnits".into(), 32));
            let chosen = app.ia_battle_ai();
            assert_eq!(mode_rules(&chosen.rules, mode).units_per_team, None);
            assert_eq!(chosen.units_per_team, Some(32));
            for units in [16, 0, 32] {
                app.ia_control(IaControl::Setting(id.into(), units));
                let chosen = app.ia_battle_ai();
                assert_eq!(app.ia_setting(id), units);
                assert_eq!(mode_rules(&chosen.rules, mode).units_per_team, Some(units as u32));
            }
        }
    }

    // JOIN on a server every battle of which needs a game this player has not
    // prepared opens finding and preparing that game (the button reads ADD
    // BATTLEFRONT II); with the game prepared, or a playlist that also has
    // battles of the player's game, JOIN joins.
    #[test]
    fn join_on_a_server_only_of_a_game_not_prepared_adds_that_game() {
        let mut browser = ServerBrowser::default();
        let mut app = ShellApp::new(test_shell_data(), None);
        app.profile.name = "PLAYER".to_string();
        let server = |text: &str| serde_json::from_str::<ServerEntry>(text).unwrap();
        let only_2005 = server(r#"{"id":"b","rotation":["swbf2/tat2:gcw:eli"],"battle":{"family":"swbf2","map":"swbf2/tat2"}}"#);
        let mixed = server(r#"{"id":"c","rotation":["geo1:cw","swbf2/tat2:gcw:eli"],"battle":{"family":"swbf2","map":"swbf2/tat2"}}"#);
        app.join_browser_server(only_2005.clone(), MultiplayerKind::Online, &mut browser);
        assert_eq!(app.take_action(), Some(ShellAction::AddGame(GameFamily::Swbf2)));
        app.join_browser_server(mixed, MultiplayerKind::Online, &mut browser);
        assert!(matches!(app.take_action(), Some(ShellAction::LaunchMultiplayer(_))), "joins, sits the 2005 battles out");
        app.data.maps.push(swbf2_test_map("tat2", "FIELD OF ASH"));
        app.join_browser_server(only_2005, MultiplayerKind::Online, &mut browser);
        assert!(matches!(app.take_action(), Some(ShellAction::LaunchMultiplayer(_))));
    }

    // The version line speaks of the 2004 game's data only to a player who added that game. To a
    // player with only the 2005 game, "BATTLEFRONT (2004) NOT PREPARED" read like a fault.
    #[test]
    fn the_version_line_names_only_the_games_the_player_added() {
        let mut data = test_shell_data();
        data.maps.retain(|map| map.family != GameFamily::Swbf1);
        data.maps.push(swbf2_test_map("tat2", "FIELD OF ASH"));
        let about = crate::version::AboutInfo { version: Some("0.1.0-preview.420".into()), wanted: None, prepared: None };
        let shown = ShellApp::new(data.clone(), Some(&about)).version_text;
        assert!(shown.ends_with("BATTLEFRONT (2004) NOT PREPARED"), "{shown}");
        // Never chosen: nothing said about it.
        let mut never = ShellApp::new(data.clone(), Some(&about));
        never.set_added_games([false, true]);
        assert_eq!(never.version_text, shown.rsplit_once("   ").unwrap().0);
        assert!(never.version_text.starts_with("PREVIEW 420   SIMULATION ") && !never.version_text.contains("2004"));
        // Chosen but not prepared (yet): still said.
        let mut chosen = ShellApp::new(data, Some(&about));
        chosen.set_added_games([true, true]);
        assert_eq!(chosen.version_text, shown);
        // A player with the 2004 game prepared keeps its data line whatever was chosen.
        let mut both = ShellApp::new(test_shell_data(), Some(&about));
        let before = both.version_text.clone();
        both.set_added_games([false, false]);
        assert_eq!(both.version_text, before);
    }

    // A direct address has no listed playlist: its entry carries a placeholder battle of the
    // 2004 game until the server names its own. A player with only the 2005 game joins it all
    // the same, as DIRECT CONNECT does and as a join taken up again after an update does.
    #[test]
    fn a_direct_address_is_joined_whatever_game_its_placeholder_battle_is_of() {
        let mut browser = ServerBrowser::default();
        let mut app = ShellApp::new(test_shell_data(), None);
        app.profile.name = "PLAYER".to_string();
        app.data.maps.retain(|map| map.family != GameFamily::Swbf1);
        app.data.maps.push(swbf2_test_map("tat2", "FIELD OF ASH"));
        assert_eq!(app.data.prepared_games(), [false, true]);
        let server = direct_connect_entry("192.0.2.7:3658").unwrap();
        // The list's JOIN reads the placeholder as a server of the other game.
        app.join_browser_server(server.clone(), MultiplayerKind::Lan, &mut browser);
        assert_eq!(app.take_action(), Some(ShellAction::AddGame(GameFamily::Swbf1)));
        app.join_direct_server(server, false);
        assert!(matches!(app.take_action(), Some(ShellAction::LaunchMultiplayer(_))));
    }

    // Verifies the end-to-end singleplayer flow: unlocking `Gate`, opening
    // `Singleplayer` -> `InstantAction`, adding a single-era map (`geo1:cw`)
    // and a two-era map (`bes2`, both eras ticked), and launching with Enter.
    #[test]
    fn gate_unlocks_to_main_menu_and_navigates_to_instant_action_and_launches()
    -> Result<(), Box<dyn std::error::Error>> {
        use ia_setup::IaControl;
        let mut browser = ServerBrowser::default();
        let mut app = ShellApp::new(test_shell_data(), None);
        assert_eq!(app.current_screen(), ScreenId::Gate);

        // Modifier keys don't unlock the gate; Enter unlocks to Main.
        assert!(!app.handle_key("F12", false, false, false, &mut browser));
        assert_eq!(app.current_screen(), ScreenId::Gate);
        assert!(app.handle_key("Enter", false, false, false, &mut browser));
        assert_eq!(app.current_screen(), ScreenId::Main);

        // Enter on SINGLEPLAYER (row 0, the default focused row) opens Singleplayer, where row 2 (INSTANT ACTION) is the first enabled row.
        assert_eq!(app.selected_row_index(ScreenId::Main), 0);
        app.accept(&mut browser);
        assert_eq!(app.current_screen(), ScreenId::Singleplayer);
        assert_eq!(app.selected_row_index(ScreenId::Singleplayer), 2);

        // Enter on INSTANT ACTION opens InstantAction.
        app.accept(&mut browser);
        assert_eq!(app.current_screen(), ScreenId::InstantAction);
        app.ia_entries.clear();

        // geo1 plays one era: ADD MAPS adds geo1:cw; Down walks to bes2, whose two eras are both added.
        app.ia_control(IaControl::AddMaps);
        assert_eq!(app.ia_entries, vec![PlaylistEntry::new("geo1", Some("cw"))]);
        app.move_vertical(1);
        app.ia_control(IaControl::AddMaps);
        assert_eq!(
            app.ia_entries,
            vec![
                PlaylistEntry::new("geo1", Some("cw")),
                PlaylistEntry::new("bes2", Some("cw")),
                PlaylistEntry::new("bes2", Some("gcw")),
            ]
        );

        // Enter launches the playlist -> emits ShellAction::LaunchBattle.
        app.accept(&mut browser);
        let action = app.take_action();
        match action {
            Some(ShellAction::LaunchBattle(req)) => {
                assert_eq!(req.family, GameFamily::Swbf1);
                assert_eq!(req.map, "geo1");
                assert_eq!(req.era.as_deref(), Some("cw"));
                assert_eq!(req.mode, "conquest");
                assert_eq!(req.playlist.ok_or("missing playlist")?.entries.len(), 3);
            }
            other => return Err(format!("expected LaunchBattle, got {other:?}").into()),
        }
        Ok(())
    }

    // Verifies that `ONLINE` requires accepting the privacy notice when
    // `ServerBrowser` is in `BrowserState::Notice`, and that joining a server
    // while still named `PLAYER 1` prompts for a custom profile callsign first.
    #[test]
    fn multiplayer_requires_profile_and_online_requires_privacy_notice()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut browser = ServerBrowser::default();
        let token = browser.begin_refresh(false).ok_or("missing refresh token")?;
        browser.finish_refresh_notice(token);

        let mut app = ShellApp::new(test_shell_data(), None);
        app.unlock_gate();

        // Navigate to MULTIPLAYER (row 1, after SINGLEPLAYER).
        app.move_vertical(1);
        app.accept(&mut browser);
        assert_eq!(app.current_screen(), ScreenId::Multiplayer);

        // Select ONLINE (row 2).
        app.move_vertical(2);
        app.accept(&mut browser);
        assert_eq!(
            app.current_screen(),
            ScreenId::MultiplayerList(MultiplayerKind::Online)
        );
        // While browser is in BrowserState::Notice, the only row is "ACCEPT ONLINE PRIVACY NOTICE".
        let rows = app.rows_for(app.current_screen());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "notice");

        // Transition the earlier build to Ready with one server and accept the notice row.
        let tok2 = browser.begin_refresh(false).ok_or("missing refresh token")?;
        browser.finish_refresh_ok(
            tok2,
            vec![ServerEntry {
                id: "srv-1".to_string(),
                name: "CLOUD CITY 24/7".to_string(),
                players: 12,
                max_players: 32,
                rotation: vec![RotationItem::Slug("swbf1/bes2:imp:conquest".to_string())],
                relay_policy: Some("always".to_string()),
                latency_ms: Some(25),
                ..ServerEntry::default()
            }],
            1000,
        );
        app.accept(&mut browser);
        let rows = app.rows_for(app.current_screen());
        assert_eq!(rows[0].id, "srv-1");

        // With DEFAULT_PLAYER_NAME ("PLAYER 1"), pressing Enter on srv-1 opens the profile prompt first.
        app.accept(&mut browser);
        assert!(app.profile.editing);
        assert!(app.take_action().is_none());

        // Type "JOSH" and press Enter -> completes profile creation and launches the server join!
        for ch in ['J', 'O', 'S', 'H'] {
            app.handle_key(&ch.to_string(), false, false, false, &mut browser);
        }
        app.handle_key("Enter", false, false, false, &mut browser);
        assert!(!app.profile.editing);
        assert_eq!(app.profile.name, "JOSH");
        match app.take_action() {
            Some(ShellAction::LaunchMultiplayer(mp)) => {
                assert_eq!(mp.kind, MultiplayerKind::Online);
                assert_eq!(mp.server_id, "srv-1");
                assert_eq!(mp.family, GameFamily::Swbf1);
                assert_eq!(mp.map, "bes2");
                assert_eq!(mp.side, "imp");
                assert_eq!(mp.era, "gcw");
                assert_eq!(mp.mode, "conquest");
                assert!(mp.relay_always);
                assert_eq!(mp.player_name, "JOSH");
            }
            other => return Err(format!("expected LaunchMultiplayer, got {other:?}").into()),
        }
        Ok(())
    }

    // Verifies the `MULTIPLAYER -> HOST` flow (`ScreenId::HostDialog`): the form's choices launch.
    #[test]
    fn multiplayer_host_opens_the_host_form_and_launches()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut browser = ServerBrowser::default();
        let mut app = ShellApp::new(test_shell_data(), None);
        app.profile.name = "JOSH".to_string();
        app.unlock_gate();

        // Navigate to MULTIPLAYER (row 1) -> HOST (row 0).
        app.move_vertical(1);
        app.accept(&mut browser);
        assert_eq!(app.current_screen(), ScreenId::Multiplayer);
        app.accept(&mut browser);
        assert_eq!(app.current_screen(), ScreenId::HostDialog);

        // The playlist's first battle is what launches.
        app.host_config.playlist = vec![PlaylistEntry::new("bes2", Some("cw"))];
        app.accept(&mut browser);
        match app.take_action() {
            Some(ShellAction::LaunchMultiplayer(mp)) => {
                assert_eq!(mp.server_id, "local-host");
                assert_eq!(mp.map, "bes2");
                assert_eq!(mp.player_name, "JOSH");
            }
            other => return Err(format!("expected LaunchMultiplayer, got {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn shell_controls_sensitivity_steps_down_to_0_1_and_clamps_cleanly() {
        let mut app = ShellApp::new(test_shell_data(), None);
        app.settings.mouse_sensitivity = 0.5;
        for expected in [0.4_f32, 0.3, 0.2, 0.1, 0.1] {
            app.adjust_option(OptionsPageId::Controls, -1);
            assert!(
                (app.settings.mouse_sensitivity - expected).abs() < 1e-6,
                "expected {expected}, got {}",
                app.settings.mouse_sensitivity
            );
        }
        let rows = app.rows_for(ScreenId::OptionsPage(OptionsPageId::Controls));
        assert_eq!(rows[0].id, "sensitivity");
        assert_eq!(rows[0].label, "MOUSE SENSITIVITY: 0.1");

        app.settings.mouse_sensitivity = 9.9;
        app.adjust_option(OptionsPageId::Controls, 1);
        assert!((app.settings.mouse_sensitivity - 10.0).abs() < 1e-6);
        app.adjust_option(OptionsPageId::Controls, 1);
        assert!((app.settings.mouse_sensitivity - 10.0).abs() < 1e-6);
    }
}
