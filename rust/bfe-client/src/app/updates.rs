//! The menus' side of the updater (`bfe_desktop::update::service`): the update screen at start,
//! the main menu's update line, the "ready" dialog, the offer to update before joining a newer
//! server, the UPDATES page in Options, and the What's new panel after an update.
//!
//! The player never has to quit and start again for an update: at start a published update is
//! downloaded with a bar and the game restarts into it by itself; one that arrives while the
//! menus are open is offered with RESTART NOW and otherwise starts at the next start; a battle
//! is never interrupted.

use super::first_run::{SetupProgress, SetupView};
use super::text_language::told;
use bfe_render::hud_model2::message::uppercase;
use bfe_desktop::update::handoff::UpdaterContext;
use bfe_desktop::update::service::{
    display_version, read_notes_beside, Phase, ReleaseNotes, Status, UpdateService, AFTER_UPDATE_ENV,
};
use bfe_shell::screens::{MultiplayerKind, MultiplayerLaunch, PopupNotes, PopupState};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long the start waits for the feed's answer before the menus open (meanwhile the window
/// shows the page and its logo, as it does while the games are looked for).
const START_WAIT: Duration = Duration::from_millis(2500);

/// How long a failure stays on the start-up update screen before the menus open by themselves.
const FAILURE_SHOWN: Duration = Duration::from_secs(6);

/// The kinds of question this module asks (`PopupState::Choice`).
pub(super) const READY: &str = "update-ready";
pub(super) const JOIN: &str = "update-join";
pub(super) const JOIN_WAIT: &str = "update-join-wait";
pub(super) const WHATS_NEW: &str = "whats-new";

/// Where the version whose What's new panel was shown is recorded, in the user data folder.
const SHOWN_FILE: &str = "whats-new.json";

/// Where a release's full list of changes is.
const CHANGES_URL: &str = "https://github.com/centrevilletech/battlefront-eternal/releases";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// The start waits a moment for the feed.
    Deciding,
    /// The start-up update screen shows the download.
    Updating,
    /// The start goes on as usual.
    Released,
}

/// What the client should do after a frame of [`UpdateUi::poll`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Next {
    Nothing,
    /// The new version is up: end this process now (after saving).
    Exit,
}

pub(super) struct UpdateUi {
    pub(super) service: UpdateService,
    started: Instant,
    seen: u32,
    status: Status,
    gate: Gate,
    /// An update was already installed when this start began (the hand-off did not start it):
    /// it is offered in the menus, never restarted into on its own.
    ready_at_start: bool,
    failed_since: Option<Instant>,
    /// The version whose "ready" dialog was shown (it is not shown again).
    asked: String,
    /// The version the player chose to take at the next start (LATER).
    offered: String,
    /// The headlines of this version, to show once over the first menu.
    whats_new: Option<ReleaseNotes>,
    /// The headlines shipped with this running version (for Options > UPDATES when up to date).
    own_notes: ReleaseNotes,
    /// What the version before this one asked it to do once it is up (`join:...`).
    after: Option<String>,
    restarting: Option<mpsc::Receiver<Result<(), String>>>,
    /// The request offered by an open refusal dialog, before the player chooses UPDATE AND JOIN.
    join_offer: Option<String>,
    /// The request an UPDATE AND JOIN passes to the new version, once the player has chosen it.
    join_after: Option<String>,
    /// A server to join once the browser lists it again, and since when it is looked for.
    find_server: Option<(String, Instant)>,
    /// What Options > UPDATES was last drawn from.
    page_key: (u32, u32, u32),
    /// The main menu line and what it was made from.
    line: String,
    line_key: (u32, u32, u32),
    user_data: PathBuf,
    /// How this copy was installed, in the player's words, and what that means for updates.
    installed_as: (&'static str, &'static str),
    /// The window is small: the update screen and the dialogs leave the headlines out (the
    /// What's new panel and Options show them).
    compact: bool,
}

impl UpdateUi {
    /// Starts the updater of this client. `skip` (`--skip-update-check`) and source builds get
    /// one that never updates.
    pub(super) fn start(user_data: &Path, automatic: bool, skip: bool) -> Self {
        let ctx = UpdaterContext::from_current_process();
        let service = if skip { UpdateService::off() } else { UpdateService::start(ctx.clone(), automatic) };
        let status = service.status();
        let after = std::env::var(AFTER_UPDATE_ENV).ok().filter(|a| !a.is_empty());
        let own_notes = if status.running.is_empty() {
            ReleaseNotes::default()
        } else {
            std::env::current_exe().ok().map(|p| read_notes_beside(&p)).unwrap_or_default()
        };
        let whats_new = whats_new_due(user_data, &status.running, &ctx, &own_notes);
        Self {
            seen: service.generation(),
            ready_at_start: status.phase == Phase::Ready,
            gate: if skip || status.package_managed || status.launcher_managed { Gate::Released } else { Gate::Deciding },
            status,
            service,
            started: Instant::now(),
            failed_since: None,
            asked: String::new(),
            offered: String::new(),
            whats_new,
            own_notes,
            after,
            restarting: None,
            join_offer: None,
            join_after: None,
            find_server: None,
            page_key: (0, 0, 0),
            line: String::new(),
            line_key: (0, 0, u32::MAX),
            user_data: user_data.to_path_buf(),
            installed_as: installed_as(&ctx),
            compact: false,
        }
    }

    /// Reads what the updater did since the last frame; says when the client should end because
    /// the new version is up.
    pub(super) fn poll(&mut self) -> Next {
        let generation = self.service.generation();
        if generation != self.seen {
            self.seen = generation;
            self.status = self.service.status();
        }
        if let Some(rx) = &self.restarting {
            match rx.try_recv() {
                Ok(Ok(())) => return Next::Exit,
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    // The service now says Failed with the reason; this version goes on.
                    self.restarting = None;
                    self.join_after = None;
                    self.status = self.service.status();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        // An UPDATE AND JOIN whose download finished restarts into the update at once.
        if self.status.phase == Phase::Ready && self.restarting.is_none() {
            if let Some(after) = self.join_after.clone() {
                self.restart(Some(after));
            }
        }
        Next::Nothing
    }

    /// The new version is starting (the window says so and takes no other request).
    pub(super) fn restarting(&self) -> bool {
        self.restarting.is_some()
    }

    fn restart(&mut self, after: Option<String>) {
        if self.restarting.is_none() {
            self.restarting = Some(self.service.restart_in_background(after));
        }
    }

    /// Does in the menus what the version before this one asked for once it is up: joining
    /// the server the player wanted when they took the update (by its address, or found again
    /// in the server browser by its listing within half a minute; else the browser stays open).
    pub(super) fn resume(&mut self, shell: &mut super::shell::ShellHost) {
        use bfe_shell::screens::ScreenId;
        if let Some(after) = self.after.take() {
            shell.app.unlock_gate();
            if let Some(target) = after.strip_prefix("join-address:") {
                shell.app.push_screen(ScreenId::Multiplayer);
                match bfe_shell::screens::direct_connect_entry(target) {
                    // By its address, as DIRECT CONNECT joins it: the entry's battle is a placeholder.
                    Ok(server) => shell.app.join_direct_server(server, false),
                    Err(message) => shell.app.popup = Some(PopupState::Notice { message }),
                }
            } else if let Some(id) = after.strip_prefix("join-server:") {
                shell.app.push_screen(ScreenId::Multiplayer);
                shell.app.refresh_multiplayer_list(MultiplayerKind::Online, &mut shell.browser);
                shell.app.push_screen(ScreenId::MultiplayerList(MultiplayerKind::Online));
                shell.browser.trigger_refresh();
                self.find_server = Some((id.to_string(), Instant::now()));
            }
        }
        if let Some((id, since)) = &self.find_server {
            if let Some(server) = shell.app.mp_servers.iter().find(|s| &s.id == id).cloned() {
                self.find_server = None;
                shell.app.join_browser_server(server, MultiplayerKind::Online, &mut shell.browser);
            } else if since.elapsed() > Duration::from_secs(30) {
                self.find_server = None;
            }
        }
    }

    /// Whether Options > UPDATES would read differently from when it was last drawn.
    pub(super) fn page_changed(&mut self) -> bool {
        let key = self.rows_key();
        let changed = key != self.page_key;
        self.page_key = key;
        changed
    }

    /// Says whether the window is small (under 520 interface pixels high).
    pub(super) fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    /// While a battle runs no download starts.
    pub(super) fn set_in_battle(&self, in_battle: bool) {
        self.service.set_quiet(in_battle);
    }

    // ----- At start -----

    /// The start-up update screen, while it shows: the loader then starts nothing (no
    /// preparation or sound step for a version about to be replaced). `None` once the start
    /// goes on as usual.
    pub(super) fn startup_view(&mut self) -> Option<SetupView> {
        if self.gate == Gate::Deciding {
            let waiting = self.started.elapsed() < START_WAIT && self.status.automatic && !self.status.running.is_empty();
            self.gate = match self.status.phase {
                Phase::Downloading | Phase::Verifying => Gate::Updating,
                // Found installed by the look (another copy downloaded it): start it now.
                Phase::Ready if !self.ready_at_start => Gate::Updating,
                Phase::Off | Phase::Checking if waiting => Gate::Deciding,
                _ => Gate::Released,
            };
        }
        match self.gate {
            Gate::Released => None,
            Gate::Deciding => Some(SetupView { boot: true, busy: true, ..Default::default() }),
            Gate::Updating => {
                match self.status.phase {
                    Phase::Ready => self.restart(None),
                    Phase::Failed | Phase::CannotInstall => {
                        let since = *self.failed_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= FAILURE_SHOWN {
                            self.gate = Gate::Released;
                            return None;
                        }
                    }
                    Phase::Downloading | Phase::Verifying | Phase::Waiting => self.failed_since = None,
                    _ => {
                        self.gate = Gate::Released;
                        return None;
                    }
                }
                Some(self.updating_view())
            }
        }
    }

    /// The start-up update screen shows (it takes the keys and the button).
    pub(super) fn screen_up(&self) -> bool {
        self.gate == Gate::Updating
    }

    /// PLAY <THIS VERSION> NOW on the start-up update screen: the menus open; the download goes
    /// on and the "ready" dialog follows.
    pub(super) fn play_now(&mut self) {
        if !self.restarting() {
            self.gate = Gate::Released;
        }
    }

    fn updating_view(&self) -> SetupView {
        let target = display_version(&self.status.target);
        let running = display_version(&self.status.running);
        let progress = self.service.progress();
        let (fraction, label, numbers) = match self.status.phase {
            Phase::Downloading if self.status.elsewhere => (0., "DOWNLOADING IN ANOTHER WINDOW OF THE GAME".to_string(), String::new()),
            Phase::Downloading => (
                if progress.total > 0 { progress.done as f64 / progress.total as f64 } else { 0. },
                say!("DOWNLOADING {done} OF {total}", done = megabytes(progress.done), total = megabytes(progress.total)),
                progress.seconds_left.map(|s| say!("ABOUT {time} LEFT", time = told(&duration_words(s)))).unwrap_or_default(),
            ),
            Phase::Verifying => (0.999, "CHECKING THE FILES".to_string(), String::new()),
            Phase::Ready if self.restarting() => (1., say!("STARTING {version}", version = target.to_uppercase()), String::new()),
            Phase::Ready => (1., "READY".to_string(), String::new()),
            // Paused: the bar stays where the download stopped.
            _ => (
                if progress.total > 0 { progress.done as f64 / progress.total as f64 } else { 0. },
                "UPDATE PAUSED".to_string(),
                String::new(),
            ),
        };
        let mut detail = if self.compact {
            say!("{version} downloads now and starts by itself. Your settings and game files stay as they are.", version = target)
        } else {
            say!("{version} of Battlefront Eternal is out. It downloads now and the game starts it by itself in a moment. Your settings, profiles and game files stay as they are.", version = target)
        };
        if self.status.refreshes_content {
            detail.push_str(" After the update the prepared game data is refreshed once; the game says when.");
        }
        if matches!(self.status.phase, Phase::Failed | Phase::CannotInstall) {
            detail = format!("{} The menus open in a moment with {running}.", self.status.line);
        }
        let notes = if self.compact { ReleaseNotes::default() } else { self.status.notes.clone() };
        SetupView {
            busy: false,
            title: say!("UPDATING TO {version}", version = target.to_uppercase()),
            detail,
            progress: Some(SetupProgress {
                fraction: fraction.clamp(0., 1.),
                label,
                numbers,
                phases: [0; 7],
                show_phases: false,
                estimating: self.status.phase == Phase::Downloading && progress.total == 0,
            }),
            release_notes_title: if notes.is_empty() { String::new() } else { say!("NEW IN {version}", version = target.to_uppercase()) },
            release_notes_new: notes.new,
            release_notes_fixes: notes.fixes,
            actions: if self.restarting() { Vec::new() } else { vec![say!("PLAY {version} NOW", version = running.to_uppercase())] },
            error: matches!(self.status.phase, Phase::Failed | Phase::CannotInstall),
            ..Default::default()
        }
    }

    // ----- In the menus -----

    /// The main menu's update line, rebuilt only when what it says changes.
    pub(super) fn menu_line(&mut self) -> &str {
        let progress = self.service.progress();
        // Whole megabytes: the line changes a few times a second at most.
        let key = (self.seen, progress.done / (1024 * 1024), u32::from(self.offered == self.status.target) + 2 * bfe_render::hud_model2::language::active().index() as u32);
        if key != self.line_key {
            self.line_key = key;
            self.line = self.describe(true);
        }
        &self.line
    }

    /// What the updater does, in one line (`short` for the main menu, else for Options).
    fn describe(&self, short: bool) -> String {
        let s = &self.status;
        let target = display_version(&s.target).to_uppercase();
        let progress = self.service.progress();
        match s.phase {
            Phase::Off if s.running.is_empty() => String::new(),
            Phase::Off => "AUTOMATIC UPDATES ARE OFF".to_string(),
            Phase::Checking => "CHECKING FOR UPDATES".to_string(),
            Phase::UpToDate => "UP TO DATE".to_string(),
            Phase::Waiting => say!("{version} DOWNLOADS AFTER THE BATTLE", version = target),
            Phase::Downloading if s.elsewhere => say!("{version} IS DOWNLOADING IN ANOTHER WINDOW", version = target),
            Phase::Downloading => say!("DOWNLOADING {version}: {done} OF {total}", version = target, done = megabytes(progress.done), total = megabytes(progress.total)),
            Phase::Verifying => say!("CHECKING {version}", version = target),
            Phase::Ready if self.offered == s.target && short => say!("{version} IS READY: IT STARTS NEXT TIME", version = target),
            Phase::Ready => say!("{version} IS READY: RESTART TO UPDATE", version = target),
            Phase::Failed if short => "UPDATE PAUSED: IT IS TRIED AGAIN BY ITSELF".to_string(),
            Phase::CannotInstall if short => "UPDATES CANNOT INSTALL: SEE OPTIONS, UPDATES".to_string(),
            Phase::PackageManaged if s.launcher_managed => say!("{version} IS OUT: UPDATE IN YOUR LAUNCHER", version = target),
            Phase::PackageManaged if short => say!("{version} IS OUT: USE PACKAGE MANAGER", version = target),
            Phase::PackageManaged => say!("{version} IS OUT: UPDATE VIA PACKAGE MANAGER", version = target),
            Phase::Failed | Phase::CannotInstall => "PAUSED".to_string(),
        }
    }

    /// A question to put over the menus now, if one is due: the What's new panel once after an
    /// update, then the "ready" dialog once per version. `in_menus` is false while anything
    /// else has the player's attention (a battle, a popup, a text field).
    pub(super) fn dialog_due(&mut self, in_menus: bool) -> Option<PopupState> {
        if !in_menus || self.restarting() {
            return None;
        }
        if let Some(notes) = self.whats_new.take() {
            record_shown(&self.user_data, &self.status.running);
            let title = say!("NEW IN {version}", version = display_version(&self.status.running).to_uppercase());
            let message = plain_notes_message(&title, &notes, None);
            let structured = popup_notes(title, &notes, String::new());
            return Some(PopupState::Choice {
                kind: WHATS_NEW.to_string(),
                message,
                notes: structured,
                buttons: vec!["ALL CHANGES".to_string(), "OK".to_string()],
                selected: 1,
            });
        }
        if self.status.phase == Phase::Ready && self.asked != self.status.target && self.join_after.is_none() && self.join_offer.is_none() {
            self.asked = self.status.target.clone();
            let target = display_version(&self.status.target);
            let title = say!("{version} IS READY", version = target.to_uppercase());
            let mut footer = if self.compact {
                "Restart to update (a few seconds). Or play on: it starts by itself next time.".to_string()
            } else {
                "Restart to update: it takes a few seconds, and your settings and game files stay as they are. Or play on: it starts by itself next time.".to_string()
            };
            if self.status.refreshes_content {
                footer.push_str(" After the update the prepared game data is refreshed once.");
            }
            let (message, structured) = if self.compact || self.status.notes.is_empty() {
                (format!("{title}\n\n{footer}"), None)
            } else {
                (
                    plain_notes_message(&title, &self.status.notes, Some(&footer)),
                    popup_notes(title, &self.status.notes, footer),
                )
            };
            return Some(PopupState::Choice {
                kind: READY.to_string(),
                message,
                notes: structured,
                buttons: vec!["RESTART NOW".to_string(), "LATER".to_string()],
                selected: 0,
            });
        }
        None
    }

    /// The answer to one of this module's questions. Returns a popup to show next, if any, and
    /// a page to open in the browser.
    pub(super) fn answer(&mut self, kind: &str, button: usize) -> (Option<PopupState>, Option<String>) {
        match (kind, button) {
            (WHATS_NEW, 0) => (None, Some(CHANGES_URL.to_string())),
            (READY, 0) => {
                self.restart(None);
                (Some(self.starting_popup()), None)
            }
            (READY, _) => {
                self.offered = self.status.target.clone();
                (None, None)
            }
            (JOIN, 0) => {
                let Some(after) = self.join_offer.take() else {
                    return (None, None);
                };
                self.join_after = Some(after.clone());
                if self.status.phase == Phase::Ready {
                    self.restart(Some(after));
                    return (Some(self.join_wait_popup()), None);
                }
                if !matches!(self.status.phase, Phase::Downloading | Phase::Verifying) {
                    self.service.check_now();
                }
                (Some(self.join_wait_popup()), None)
            }
            (JOIN, _) => {
                self.join_offer = None;
                (None, None)
            }
            (JOIN_WAIT, _) => {
                if !self.restarting() {
                    self.join_after = None;
                }
                (None, None)
            }
            _ => (None, None),
        }
    }

    fn starting_popup(&self) -> PopupState {
        PopupState::Choice {
            kind: JOIN_WAIT.to_string(),
            message: format!(
                "STARTING {}\n\nThe game restarts into the update in a moment.",
                display_version(&self.status.target).to_uppercase()
            ),
            notes: None,
            buttons: vec!["CANCEL".to_string()],
            selected: 0,
        }
    }

    /// The waiting dialog of an UPDATE AND JOIN (also refreshed each frame while it shows).
    fn join_wait_popup(&self) -> PopupState {
        let target = display_version(&self.status.target).to_uppercase();
        let progress = self.service.progress();
        let body = match self.status.phase {
            _ if self.restarting() && self.join_after.is_none() => format!("STARTING {target}\n\nThe game restarts into the update in a moment."),
            _ if self.restarting() => format!("STARTING {target}\n\nThe game restarts into the update and joins the server."),
            Phase::Downloading => format!(
                "DOWNLOADING {target}\n\n{} of {}{}. The game then restarts into it and joins the server.",
                megabytes(progress.done),
                megabytes(progress.total),
                progress.seconds_left.map(|s| format!(", about {} left", duration_words(s).to_lowercase())).unwrap_or_default()
            ),
            Phase::Verifying => format!("CHECKING {target}\n\nThe game then restarts into it and joins the server."),
            Phase::Checking | Phase::Off => "LOOKING FOR THE NEW VERSION\n\nOne moment.".to_string(),
            Phase::UpToDate if !self.status.not_yet_here.is_empty() => not_yet_here_text(&self.status.not_yet_here),
            Phase::UpToDate => "NO NEWER VERSION YET\n\nThe newest version published for this computer runs already. The server may run a test build; try again later.".to_string(),
            Phase::Failed | Phase::CannotInstall => format!("UPDATE PAUSED\n\n{}", self.status.line),
            Phase::PackageManaged if self.status.launcher_managed => {
                format!("UPDATE IN YOUR LAUNCHER\n\n{}", self.status.line)
            }
            Phase::PackageManaged => format!("UPDATE WITH YOUR PACKAGE MANAGER\n\n{}", self.status.line),
            Phase::Ready | Phase::Waiting => format!("{target} IS READY\n\nThe game restarts into it and joins the server."),
        };
        PopupState::Choice { kind: JOIN_WAIT.to_string(), message: body, notes: None, buttons: vec!["CANCEL".to_string()], selected: 0 }
    }

    /// Keeps an open UPDATE AND JOIN dialog current (its bytes and phase).
    pub(super) fn refresh_popup(&self, popup: &mut Option<PopupState>) {
        if let Some(PopupState::Choice { kind, message, .. }) = popup {
            if kind == JOIN_WAIT {
                if let PopupState::Choice { message: fresh, .. } = self.join_wait_popup() {
                    if *message != fresh {
                        *message = fresh;
                    }
                }
            }
        }
    }

    /// A join refused because the server runs a newer version becomes an offer to update and
    /// join it. `None` for any other refusal (and for a build that does not update itself).
    pub(super) fn join_refused(&mut self, error: &str, launch: Option<&MultiplayerLaunch>) -> Option<PopupState> {
        if !server_is_newer(error) || self.status.running.is_empty() {
            return None;
        }
        self.join_offer = launch.map(join_request);
        let running = display_version(&self.status.running);
        let target = display_version(&self.status.target);
        let first = format!("THIS SERVER RUNS A NEWER VERSION OF BATTLEFRONT ETERNAL\n\nThis game is {running}.");
        let (message, offer) = match self.status.phase {
            Phase::PackageManaged if self.status.launcher_managed => (
                format!("{first} {target} is out. This copy was started by a launcher: update it there, then join again."),
                false,
            ),
            Phase::PackageManaged => (
                format!(
                    "{first} {target} is out. This copy was installed as a Debian package: update it with your package manager or download the new .deb."
                ),
                false,
            ),
            _ if self.status.launcher_managed => (
                format!("{first} This copy was started by a launcher: update it there, then join again."),
                false,
            ),
            _ if self.status.package_managed => (
                format!(
                    "{first} This copy was installed as a Debian package: update it with your package manager or download the new .deb."
                ),
                false,
            ),
            Phase::Ready => (format!("{first} {target} is downloaded and ready: the game restarts into it in a few seconds and joins the server."), true),
            Phase::Downloading | Phase::Verifying | Phase::Waiting => {
                (format!("{first} {target} is downloading now; when it is in, the game restarts into it and joins the server."), true)
            }
            Phase::UpToDate if !self.status.not_yet_here.is_empty() => {
                (format!("{first}\n\n{}", not_yet_here_text(&self.status.not_yet_here)), false)
            }
            _ => (format!("{first} The game looks for the new version, downloads it, restarts into it and joins the server."), true),
        };
        if !offer {
            self.join_offer = None;
            return Some(PopupState::Choice { kind: JOIN.to_string(), message, notes: None, buttons: vec!["OK".to_string()], selected: 0 });
        }
        Some(PopupState::Choice {
            kind: JOIN.to_string(),
            message,
            notes: None,
            buttons: vec!["UPDATE AND JOIN".to_string(), "CANCEL".to_string()],
            selected: 0,
        })
    }

    // ----- Options -----

    /// The rows of Options > UPDATES. Information rows cannot be selected (only their label and
    /// value show); a selected action row shows its note at the bottom of the page, so the
    /// longer sentences (a failure, a release set aside, the Mac build on its way) go there.
    pub(super) fn options_rows(&self, automatic: bool) -> Vec<OptionRow> {
        let s = &self.status;
        let mut rows = Vec::new();
        if s.running.is_empty() {
            rows.push(OptionRow::info("version", "VERSION", "DEVELOPMENT BUILD"));
            rows.push(OptionRow::info("source", "A BUILD MADE FROM THE SOURCE DOES NOT UPDATE ITSELF", ""));
            return rows;
        }
        rows.push(OptionRow::info("version", "VERSION", &display_version(&s.running).to_uppercase()));
        let status = match s.phase {
            Phase::Off => "AUTOMATIC UPDATES OFF",
            Phase::Checking => "CHECKING",
            Phase::UpToDate => "UP TO DATE",
            Phase::Waiting => "WAITING FOR THE BATTLE TO END",
            Phase::Downloading => "DOWNLOADING",
            Phase::Verifying => "CHECKING THE FILES",
            Phase::Ready => "READY TO START",
            Phase::Failed => "PAUSED",
            Phase::CannotInstall => "CANNOT INSTALL",
            Phase::PackageManaged if s.launcher_managed => "UPDATE IN YOUR LAUNCHER",
            Phase::PackageManaged => "UPDATE VIA PACKAGE MANAGER",
        };
        rows.push(OptionRow::info("status", "STATUS", status));
        let target = display_version(&s.target).to_uppercase();
        if s.phase == Phase::Downloading {
            let progress = self.service.progress();
            let value = if s.elsewhere {
                "IN ANOTHER WINDOW".to_string()
            } else {
                format!(
                    "{} OF {}{}",
                    megabytes(progress.done),
                    megabytes(progress.total),
                    progress.seconds_left.map(|v| format!(", {} LEFT", duration_words(v))).unwrap_or_default()
                )
            };
            rows.push(OptionRow::info("progress", &target, &value));
        }
        let checked = match s.checked {
            Some(at) => ago(at.elapsed()),
            None if s.phase == Phase::Checking => "NOW".to_string(),
            None => super::text_language::caption_in("LAST CHECKED", "NOT YET"),
        };
        rows.push(OptionRow::info("checked", "LAST CHECKED", &checked));
        if s.phase == Phase::Ready {
            let mut note = "TAKES A FEW SECONDS; YOUR SETTINGS AND GAME FILES STAY AS THEY ARE".to_string();
            if s.refreshes_content {
                note.push_str(". THE PREPARED GAME DATA IS REFRESHED ONCE AFTERWARDS");
            }
            rows.push(OptionRow::action("restart", "RESTART NOW", &say!("START {version}", version = target), &note, "update-restart"));
        }
        let note = match s.phase {
            Phase::Failed | Phase::CannotInstall | Phase::PackageManaged => uppercase(&told(&s.line)),
            _ if !s.set_aside.is_empty() => say!("{version} DID NOT START ON THIS COMPUTER AND WAS SET ASIDE. THE NEXT VERSION INSTALLS AS USUAL", version = display_version(&s.set_aside).to_uppercase()),
            _ if !s.not_yet_here.is_empty() => say!("{version} IS OUT; ITS BUILD FOR THIS COMPUTER IS ON ITS WAY AND INSTALLS BY ITSELF", version = display_version(&s.not_yet_here).to_uppercase()),
            _ => "LOOKS FOR A NEW VERSION NOW".to_string(),
        };
        rows.push(OptionRow::action("check", "CHECK NOW", &super::text_language::caption_in("BUTTON", "CHECK"), &note, "update-check"));
        let automatic_note = if s.launcher_managed {
            if automatic {
                "THE GAME CHECKS FOR NEW VERSIONS AT START AND EVERY HALF HOUR; INSTALL UPDATES IN THE LAUNCHER THAT STARTED THE GAME"
            } else {
                "THE GAME CHECKS ONLY WHEN YOU ASK"
            }
        } else if s.package_managed {
            if automatic {
                "THE GAME CHECKS FOR NEW VERSIONS AT START AND EVERY HALF HOUR; INSTALL UPDATES WITH YOUR PACKAGE MANAGER"
            } else {
                "THE GAME CHECKS ONLY WHEN YOU ASK"
            }
        } else if automatic {
            "THE GAME LOOKS FOR UPDATES AT START AND EVERY HALF HOUR, AND NEVER DURING A BATTLE"
        } else {
            "THE GAME UPDATES ONLY WHEN YOU CHECK"
        };
        let mut automatic_row = OptionRow::action(
            "automatic",
            "AUTOMATIC UPDATES",
            if automatic { "ON" } else { "OFF" },
            automatic_note,
            "update-automatic",
        );
        automatic_row.choice = true;
        rows.push(automatic_row);
        let mut installed = OptionRow::info("installed", "INSTALLED AS", self.installed_as.0);
        installed.note = self.installed_as.1.to_string();
        rows.push(installed);
        rows
    }

    /// The grouped release headlines shown below the option rows on Options > UPDATES:
    /// the coming release's notes when a newer release is available, or this version's own
    /// notes when already up to date.
    pub(super) fn options_notes(&self) -> Option<(String, ReleaseNotes)> {
        let s = &self.status;
        if !s.target.is_empty() && !s.notes.is_empty() {
            return Some((say!("NEW IN {version}", version = display_version(&s.target).to_uppercase()), s.notes.clone()));
        }
        if s.target.is_empty() && !s.running.is_empty() && !self.own_notes.is_empty() {
            return Some((say!("NEW IN {version}", version = display_version(&s.running).to_uppercase()), self.own_notes.clone()));
        }
        None
    }

    /// RESTART NOW in Options.
    pub(super) fn restart_now(&mut self) -> Option<PopupState> {
        if self.status.phase != Phase::Ready {
            return None;
        }
        self.asked = self.status.target.clone();
        self.restart(None);
        Some(self.starting_popup())
    }

    /// A key that changes whenever the Options rows would read differently.
    pub(super) fn rows_key(&self) -> (u32, u32, u32) {
        let checked = self.status.checked.map(|at| (at.elapsed().as_secs() / 60) as u32).unwrap_or(u32::MAX);
        (self.seen, self.service.progress().done / (256 * 1024), checked)
    }
}

/// One row of Options > UPDATES.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OptionRow {
    pub id: &'static str,
    pub label: String,
    pub value: String,
    pub note: String,
    /// The named action the row runs; `None` for a row that only informs.
    pub action: Option<&'static str>,
    /// Left and right step it (an on/off switch).
    pub choice: bool,
}

impl OptionRow {
    fn info(id: &'static str, label: &str, value: &str) -> Self {
        Self { id, label: label.to_string(), value: value.to_string(), note: String::new(), action: None, choice: false }
    }

    fn action(id: &'static str, label: &str, value: &str, note: &str, action: &'static str) -> Self {
        Self { id, label: label.to_string(), value: value.to_string(), note: note.to_string(), action: Some(action), choice: false }
    }
}

/// What a version refused at join time says when the server is newer
/// (`online::info::version_mismatch`).
fn server_is_newer(error: &str) -> bool {
    error.contains("This server runs a newer version of Battlefront Eternal")
        || error.contains("This server runs another version of Battlefront Eternal")
        || error.contains("Update Battlefront Eternal")
}

/// The request a relaunched version reads to join `launch`'s server: a direct address when the
/// join had one, else the listing's server id (found again in the server browser).
fn join_request(launch: &MultiplayerLaunch) -> String {
    match (&launch.kind, &launch.address, launch.port) {
        (MultiplayerKind::Lan, Some(address), Some(port)) => {
            let host = if address.contains(':') && !address.starts_with('[') { format!("[{address}]") } else { address.clone() };
            format!("join-address:{host}:{port}")
        }
        _ => format!("join-server:{}", launch.server_id),
    }
}

fn not_yet_here_text(version: &str) -> String {
    format!(
        "{} FOR THIS COMPUTER IS ON ITS WAY\n\nThe Mac build of a new version is signed after the others, usually within the hour. It installs by itself as soon as it is out; then this server can be joined.",
        display_version(version).to_uppercase()
    )
}

/// `12.3 MB` (one decimal under 10 MB, whole megabytes above).
fn megabytes(bytes: u32) -> String {
    let mb = bytes as f32 / (1024. * 1024.);
    if mb < 10. {
        format!("{mb:.1} MB")
    } else {
        format!("{mb:.0} MB")
    }
}

/// `8 S`, `2 MIN`.
fn duration_words(seconds: u32) -> String {
    if seconds < 90 {
        format!("{} S", seconds.max(1))
    } else {
        format!("{} MIN", seconds.div_ceil(60))
    }
}

/// `JUST NOW`, `5 MIN AGO`, `2 H AGO`.
fn ago(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => "JUST NOW".to_string(),
        1..=89 => say!("{n} MIN AGO", n = minutes),
        _ => say!("{n} H AGO", n = minutes / 60),
    }
}

fn popup_notes(title: String, notes: &ReleaseNotes, footer: String) -> Option<PopupNotes> {
    if notes.is_empty() {
        return None;
    }
    Some(PopupNotes {
        title,
        new_items: notes.new.clone(),
        fix_items: notes.fixes.clone(),
        footer,
    })
}

fn plain_notes_message(title: &str, notes: &ReleaseNotes, footer: Option<&str>) -> String {
    let mut message = title.to_string();
    if !notes.new.is_empty() {
        message.push_str("\n\nNEW");
        for note in &notes.new {
            message.push('\n');
            message.push_str(note);
        }
    }
    if !notes.fixes.is_empty() {
        message.push_str("\n\nBUG FIXES");
        for note in &notes.fixes {
            message.push('\n');
            message.push_str(note);
        }
    }
    if let Some(footer) = footer.filter(|f| !f.is_empty()) {
        message.push_str("\n\n");
        message.push_str(footer);
    }
    message
}

/// The headlines of this version when its What's new panel has not been shown yet and this
/// start is the first after an update. A copy started for the first time from its own package
/// (a new installation) records itself without the panel.
fn whats_new_due(user_data: &Path, running: &str, ctx: &UpdaterContext, own_notes: &ReleaseNotes) -> Option<ReleaseNotes> {
    if running.is_empty() {
        return None;
    }
    let shown: Option<String> = std::fs::read(user_data.join(SHOWN_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value["shown"].as_str().map(str::to_string));
    let updated = match shown.as_deref() {
        Some(version) if version == running => false,
        Some(version) => bfe_desktop::update::version::is_newer(running, version),
        // A build older than this panel ran before: this start follows an update when it runs
        // from the update folder or was handed off to by an older installed build.
        None => {
            ctx.own_dir.components().any(|c| c.as_os_str() == "versions")
                || ctx.env.get("BFE_BOOTSTRAP_VERSION").is_some_and(|boot| boot != running)
        }
    };
    if !updated {
        if shown.as_deref() != Some(running) {
            record_shown(user_data, running);
        }
        return None;
    }
    if own_notes.is_empty() {
        record_shown(user_data, running);
        return None;
    }
    Some(own_notes.clone())
}

fn record_shown(user_data: &Path, running: &str) {
    let body = serde_json::json!({ "shown": running }).to_string();
    let _ = bfe_storage::write_text_record(&user_data.join(SHOWN_FILE), body.as_bytes(), |text| {
        serde_json::from_str::<serde_json::Value>(text).is_ok()
    });
}

/// How this copy was installed, and what that means for its updates, in the player's words.
fn installed_as(ctx: &UpdaterContext) -> (&'static str, &'static str) {
    let boot = ctx.env.get("BFE_BOOTSTRAP_DIR").map(PathBuf::from).unwrap_or_else(|| ctx.own_dir.clone());
    let text = boot.to_string_lossy().replace('\\', "/");
    if ctx.is_launcher_managed() {
        ("LAUNCHER", "UPDATES ARE INSTALLED BY THE LAUNCHER THAT STARTED THE GAME")
    } else if ctx.env.contains_key("APPIMAGE") || ctx.env.contains_key("BFE_APPIMAGE") || text.contains("/appimage_extracted_") || text.starts_with("/tmp/.mount_") {
        ("APPIMAGE", "UPDATES INSTALL IN YOUR USER FOLDER; THE APPIMAGE ITSELF IS NEVER CHANGED")
    } else if ctx.is_package_managed() {
        ("DEBIAN PACKAGE", "UPDATES ARE INSTALLED BY YOUR PACKAGE MANAGER OR A NEW .DEB PACKAGE")
    } else if text.contains(".app/Contents/MacOS") {
        ("MACOS APP", "UPDATES ARE CHECKED AGAINST THE APP'S OWN SIGNATURE BEFORE THEY START")
    } else if cfg!(windows) {
        ("WINDOWS INSTALLER", "UPDATES INSTALL BESIDE THE GAME IN YOUR USER FOLDER; NO ADMINISTRATOR RIGHTS NEEDED")
    } else {
        ("FOLDER", "UPDATES INSTALL IN YOUR USER FOLDER")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times_read_as_a_player_reads_them() {
        assert_eq!(megabytes(12 * 1024 * 1024 + 300_000), "12 MB");
        assert_eq!(megabytes(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(duration_words(8), "8 S");
        assert_eq!(duration_words(0), "1 S");
        assert_eq!(duration_words(150), "3 MIN");
        assert_eq!(ago(Duration::from_secs(30)), "JUST NOW");
        assert_eq!(ago(Duration::from_secs(300)), "5 MIN AGO");
        assert_eq!(ago(Duration::from_secs(4 * 3600)), "4 H AGO");
    }

    #[test]
    fn a_refusal_by_a_newer_server_becomes_an_offer() {
        let newer = crate::online::info::version_mismatch("bfe-sim-9999");
        assert!(server_is_newer(&newer), "{newer}");
        let older = crate::online::info::version_mismatch("bfe-sim-1");
        assert!(!server_is_newer(&older), "an older server is not fixed by updating: {older}");
        assert!(!server_is_newer("This server needs a password."));
    }

    #[test]
    fn a_join_is_handed_to_the_new_version_by_address_or_listing() {
        let mut launch = MultiplayerLaunch {
            kind: MultiplayerKind::Lan,
            server_id: "made-up".into(),
            family: bfe_family::GameFamily::Swbf1,
            map: String::new(),
            side: String::new(),
            era: String::new(),
            mode: String::new(),
            address: Some("192.0.2.4".into()),
            port: Some(3658),
            relay_always: false,
            fallbacks: Vec::new(),
            player_name: String::new(),
            refused: None,
            password: None,
            spectate: false,
        };
        assert_eq!(join_request(&launch), "join-address:192.0.2.4:3658");
        launch.address = Some("2001:db8::4".into());
        assert_eq!(join_request(&launch), "join-address:[2001:db8::4]:3658");
        launch.kind = MultiplayerKind::Online;
        assert_eq!(join_request(&launch), "join-server:made-up");
    }

    #[test]
    fn a_join_refusal_waits_for_the_player_to_choose_update_and_join() {
        let launch = MultiplayerLaunch {
            kind: MultiplayerKind::Lan,
            server_id: "made-up".into(),
            family: bfe_family::GameFamily::Swbf1,
            map: String::new(),
            side: String::new(),
            era: String::new(),
            mode: String::new(),
            address: Some("192.0.2.4".into()),
            port: Some(3658),
            relay_always: false,
            fallbacks: Vec::new(),
            player_name: String::new(),
            refused: None,
            password: None,
            spectate: false,
        };
        let mut ui = UpdateUi::start(Path::new(""), true, true);
        ui.status.running = "0.1.0-preview.396".into();
        ui.status.target = "0.1.0-preview.397".into();
        ui.status.phase = Phase::Ready;
        let newer = crate::online::info::version_mismatch("bfe-sim-9999");

        let popup = ui.join_refused(&newer, Some(&launch));
        assert!(matches!(popup, Some(PopupState::Choice { ref kind, ref buttons, .. }) if kind == JOIN && buttons.len() == 2));
        // Showing the refusal popup must not restart until the player chooses UPDATE AND JOIN.
        ui.poll();
        assert!(!ui.restarting(), "poll must not restart before the player accepts the offer");
        assert!(ui.join_after.is_none());
        assert!(ui.join_offer.is_some());

        // Choosing CANCEL clears the offer without restarting.
        let (after_cancel, _) = ui.answer(JOIN, 1);
        assert!(after_cancel.is_none());
        assert!(!ui.restarting());
        assert!(ui.join_offer.is_none());
        ui.poll();
        assert!(!ui.restarting());

        // Choosing UPDATE AND JOIN restarts immediately when the update is ready.
        assert!(ui.join_refused(&newer, Some(&launch)).is_some());
        let (after_accept, _) = ui.answer(JOIN, 0);
        assert!(ui.restarting());
        assert!(ui.join_after.is_some());
        assert!(matches!(after_accept, Some(PopupState::Choice { ref kind, ref message, .. })
            if kind == JOIN_WAIT && message.contains("joins the server")));
    }

    #[test]
    fn debian_package_ui_defers_cleanly_to_package_manager() {
        let mut ui = UpdateUi::start(Path::new(""), true, true);
        ui.status.running = "0.1.0-preview.396".into();
        ui.status.target = "0.1.0-preview.397".into();
        ui.status.package_managed = true;
        ui.status.phase = Phase::PackageManaged;
        ui.status.line = "Installed as a Debian package: update with your package manager or download the new .deb.".into();
        ui.installed_as = ("DEBIAN PACKAGE", "UPDATES ARE INSTALLED BY YOUR PACKAGE MANAGER OR A NEW .DEB PACKAGE");

        assert!(ui.startup_view().is_none(), "package-managed install must not block startup");
        assert_eq!(ui.menu_line(), "PREVIEW 397 IS OUT: USE PACKAGE MANAGER");
        assert!(ui.dialog_due(true).is_none(), "must not pop up an in-app restart prompt");

        let rows = ui.options_rows(true);
        assert!(rows.iter().any(|r| r.id == "status" && r.value == "UPDATE VIA PACKAGE MANAGER"));
        assert!(!rows.iter().any(|r| r.id == "restart"), "must not offer RESTART NOW");
        assert!(rows.iter().any(|r| r.id == "installed" && r.value == "DEBIAN PACKAGE"));

        let newer = crate::online::info::version_mismatch("bfe-sim-9999");
        let popup = ui.join_refused(&newer, None);
        assert!(matches!(
            popup,
            Some(PopupState::Choice { ref kind, ref message, ref buttons, .. })
                if kind == JOIN && buttons == &["OK"] && message.contains("Debian package")
        ));
    }

    #[test]
    fn launcher_started_ui_defers_cleanly_to_the_launcher() {
        let mut ui = UpdateUi::start(Path::new(""), true, true);
        ui.status.running = "0.1.0-preview.396".into();
        ui.status.target = "0.1.0-preview.397".into();
        ui.status.launcher_managed = true;
        ui.status.phase = Phase::PackageManaged;
        ui.status.line = "Started by a launcher: update with that launcher.".into();
        ui.installed_as = ("LAUNCHER", "UPDATES ARE INSTALLED BY THE LAUNCHER THAT STARTED THE GAME");

        assert!(ui.startup_view().is_none(), "launcher-started install must not block startup");
        assert_eq!(ui.menu_line(), "PREVIEW 397 IS OUT: UPDATE IN YOUR LAUNCHER");
        assert!(ui.dialog_due(true).is_none(), "must not pop up an in-app restart prompt");

        let rows = ui.options_rows(true);
        assert!(rows.iter().any(|r| r.id == "status" && r.value == "UPDATE IN YOUR LAUNCHER"));
        assert!(!rows.iter().any(|r| r.id == "restart"), "must not offer RESTART NOW");
        assert!(rows.iter().any(|r| r.id == "installed" && r.value == "LAUNCHER"));

        let newer = crate::online::info::version_mismatch("bfe-sim-9999");
        let popup = ui.join_refused(&newer, None);
        assert!(matches!(
            popup,
            Some(PopupState::Choice { ref kind, ref message, ref buttons, .. })
                if kind == JOIN && buttons == &["OK"] && message.contains("started by a launcher")
        ));
    }

    #[test]
    fn whats_new_update_notice_and_options_group_new_and_bug_fixes() {
        // Showing the panel writes a record. Keep it out of the package Cargo watches.
        let user_data = tempfile::tempdir().unwrap();
        let mut ui = UpdateUi::start(user_data.path(), true, true);
        ui.status.running = "0.1.0-preview.404".into();
        ui.status.target = "0.1.0-preview.405".into();
        ui.status.phase = Phase::Ready;
        let sample = ReleaseNotes {
            new: vec!["Sharper aiming reticles".into()],
            fixes: vec!["Utapau lighting restored".into()],
        };
        ui.whats_new = Some(sample.clone());
        ui.status.notes = sample.clone();

        // First dialog_due shows What's new with grouped sections.
        let popup = ui.dialog_due(true).expect("whats-new popup");
        let record = std::fs::read(user_data.path().join(SHOWN_FILE)).unwrap();
        let shown: serde_json::Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(shown["shown"], ui.status.running.as_str());
        match popup {
            PopupState::Choice { kind, notes: Some(notes), buttons, selected, .. } => {
                assert_eq!(kind, WHATS_NEW);
                assert_eq!(notes.title, "NEW IN PREVIEW 404");
                assert_eq!(notes.new_items, ["Sharper aiming reticles"]);
                assert_eq!(notes.fix_items, ["Utapau lighting restored"]);
                assert!(notes.footer.is_empty());
                assert_eq!(buttons, ["ALL CHANGES", "OK"]);
                assert_eq!(selected, 1);
            }
            other => panic!("unexpected popup: {other:?}"),
        }

        // Next dialog_due shows the update-ready notice with grouped sections and footer.
        let notice = ui.dialog_due(true).expect("ready notice");
        match notice {
            PopupState::Choice { kind, notes: Some(notes), buttons, selected, .. } => {
                assert_eq!(kind, READY);
                assert_eq!(notes.title, "PREVIEW 405 IS READY");
                assert_eq!(notes.new_items, ["Sharper aiming reticles"]);
                assert_eq!(notes.fix_items, ["Utapau lighting restored"]);
                assert!(notes.footer.contains("Restart to update"));
                assert_eq!(buttons, ["RESTART NOW", "LATER"]);
                assert_eq!(selected, 0);
            }
            other => panic!("unexpected notice: {other:?}"),
        }

        // Options > UPDATES exposes the full grouped headlines for the target version.
        let (title, opt_notes) = ui.options_notes().expect("options notes");
        assert_eq!(title, "NEW IN PREVIEW 405");
        assert_eq!(opt_notes, sample);

        // Start-up updating_view exposes both groups too.
        let view = ui.updating_view();
        assert_eq!(view.release_notes_title, "NEW IN PREVIEW 405");
        assert_eq!(view.release_notes_new, ["Sharper aiming reticles"]);
        assert_eq!(view.release_notes_fixes, ["Utapau lighting restored"]);

        // Up to date with own_notes falls back to the running version's headlines in Options.
        ui.status.target.clear();
        ui.status.notes = ReleaseNotes::default();
        ui.own_notes = ReleaseNotes { new: Vec::new(), fixes: vec!["Stairs on Utapau".into()] };
        let (title, opt_notes) = ui.options_notes().expect("running options notes");
        assert_eq!(title, "NEW IN PREVIEW 404");
        assert!(opt_notes.new.is_empty());
        assert_eq!(opt_notes.fixes, ["Stairs on Utapau"]);
    }
}
