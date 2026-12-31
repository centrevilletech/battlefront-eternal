//! First-run choices and preflight checks: whether to ask before preparing,
//! checks of a chosen copy, and the setup screen's state text.
use super::text_language::caption;
use super::settings::{
    application_resources, current_arch_str, current_platform_str, AppSettingsStore,
};
use bfe_desktop::{
    discover::GameInstall,
    prepare::{
        toolchain_paths, PrepareSession, PrepareSnapshot, PrepareSpawnOptions, ToolchainOptions,
    },
};
use bfe_shell::screens::TransferKind;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct SetupProgress {
    pub fraction: f64,
    pub label: String,
    pub numbers: String,
    pub phases: [u8; 7],
    pub show_phases: bool,
    pub estimating: bool,
}

#[derive(Clone, Debug)]
pub struct SetupSound {
    pub action: usize,
    pub checked: bool,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct SetupFact {
    pub name: String,
    pub value: String,
    pub monospace: bool,
    pub status: &'static str,
}

#[derive(Clone, Debug)]
pub struct SetupCopy {
    pub index: usize,
    pub action: usize,
    pub dir: String,
    pub how: String,
}

#[derive(Clone, Debug, Default)]
pub struct SetupView {
    pub planet: String,
    pub title: String,
    pub detail: String,
    pub facts: Vec<SetupFact>,
    pub problems: Vec<String>,
    pub help: String,
    pub repair: String,
    pub other_copies: Vec<SetupCopy>,
    pub actions: Vec<String>,
    pub progress: Option<SetupProgress>,
    pub code: Option<String>,
    pub sound: Option<SetupSound>,
    pub left_out_title: String,
    pub left_out_items: Vec<String>,
    pub left_out_help: String,
    pub release_notes_title: String,
    pub release_notes_new: Vec<String>,
    pub release_notes_fixes: Vec<String>,
    pub listing: bool,
    pub busy: bool,
    pub logs: Vec<String>,
    pub link_action: Option<usize>,
    pub warning: bool,
    pub error: bool,
    /// The page and its logo without the panel: the first frames while the program looks for
    /// the games, and the frames while the menu loads.
    pub boot: bool,
}

/// How a content transfer ended, for the notice screen (`transfer-done` and
/// `transfer-error`).
#[derive(Clone, Debug)]
pub struct TransferEnd {
    /// The transfer stopped (an error or a cancel) rather than finished.
    pub failed: bool,
    /// Which way it went: an import or an export.
    pub operation: TransferKind,
    /// The file or folder the transfer wrote, shown under the message.
    pub file: Option<String>,
    /// The content folder the game uses now (`hasContent`), or none.
    pub content: Option<PathBuf>,
}

pub const NO_ACTION: usize = usize::MAX;

#[cfg(not(target_os = "macos"))]
pub const MISSING_DETAIL: &str = "Battlefront Eternal plays the battles from your own copy of Star Wars: Battlefront (2004). Copy the prepared files from your other computer, or install the original from Steam or GOG. If it is installed somewhere else, choose its folder.";
#[cfg(target_os = "macos")]
pub const MISSING_DETAIL: &str = "Battlefront Eternal plays the battles from your own copy of Star Wars: Battlefront (2004). Use your own Windows files, including a copy from Steam, GOG, CrossOver or Whisky, or copy prepared files from another computer.";
#[cfg(not(target_os = "macos"))]
const OUTDATED_DETAIL: &str = "These game files were prepared by a different version. Install Star Wars: Battlefront (2004) from Steam or GOG, or choose its folder, to update them automatically, or copy current prepared files from your other computer.";
#[cfg(target_os = "macos")]
const OUTDATED_DETAIL: &str = "These game files were prepared by a different version. Choose the folder of your copy of Star Wars: Battlefront (2004) to update them automatically, or copy current prepared files from your other computer.";
pub const REPAIR: &str = "In Steam: the game's Properties > Installed Files > Verify integrity of game files. In GOG Galaxy: the game's settings > Manage installation > Verify / Repair.";
/// Ports failureMessage: use the tool's saved receipt for `family`, including skipped tools.
pub fn failure_message_for(
    target: &Path,
    family: bfe_family::GameFamily,
    snapshot: &PrepareSnapshot,
) -> String {
    let state_path = bfe_content::layout::family_dir(target, family)
        .join(bfe_content::layout::prepare_state_file(family));
    let state: Value = std::fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let mut lines = Vec::new();
    let mut failures = state["failures"].as_array().cloned().unwrap_or_default();
    // Another extraction cannot resolve a file the 2005 tools could not account for.
    // Give the location once, with the same relative names the preparation log lists.
    if family == bfe_family::GameFamily::Swbf2 {
        let mut seen = std::collections::HashSet::new();
        let conflicts: Vec<_> = failures.iter()
            .filter(|item| item["cause"] == "conflict")
            .filter_map(|item| item["file"].as_str())
            .filter(|name| bfe_desktop::archive::safe_path(name, false).is_ok())
            .filter(|name| seen.insert(*name))
            .collect();
        if !conflicts.is_empty() {
            let dir = bfe_content::layout::family_dir(target, family);
            lines.push(format!("Preparation could not verify these files or folders in {} and left them in place.", dir.display()));
            lines.extend(conflicts.iter().take(3).map(|name| name.to_string()));
            if conflicts.len() > 3 {
                lines.push(format!(
                    "and {} more. SHOW DETAILS lists recent files. Choose OPEN LOG FOLDER for the full list in prepare.log.",
                    conflicts.len() - 3
                ));
            }
            lines.push("Move the listed files or folders to a backup outside the prepared folder, then choose TRY AGAIN.".into());
        }
        failures.retain(|item| item["cause"] != "conflict");
    }
    if let Some(skipped) = state["skipped"].as_array().filter(|s| !s.is_empty()) {
        let names = skipped
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let missing = format!("Some of the tools preparation needs are missing ({names}). See the preparation log for details.");
        if lines.is_empty() {
            return missing;
        }
        lines.push(missing);
    }
    if failures.is_empty() {
        if !lines.is_empty() {
            return lines.join("\n");
        }
        return snapshot.error.clone().unwrap_or_else(|| "Game data could not be fully updated. Retry preparation before playing. See the preparation log for details.".into());
    }
    // Whose fault each failure most likely is, as the tools say it (`cause`): the copy's (a file
    // of the game is missing, cut or unreadable), this computer's (no room, a file held by
    // another program) or the preparation's own. Only a fault of the copy is cured by repairing
    // the copy, so only then is the player sent to Steam or GOG to verify it. Tools that say no
    // cause (earlier versions) leave both possibilities open.
    let causes: Vec<&str> = failures.iter().map(|item| item["cause"].as_str().unwrap_or("")).collect();
    let blame = if causes.contains(&"copy") {
        Blame::Copy
    } else if causes.contains(&"computer") {
        Blame::Computer
    } else if causes.iter().all(|cause| *cause == "program") {
        Blame::Program
    } else {
        Blame::Unknown
    };
    lines.push(match blame {
        Blame::Copy => "These parts of the game could not be prepared from your copy:",
        _ => "These parts of the game could not be prepared:",
    }
    .to_string());
    for item in failures.iter().take(3) {
        // The 2004 receipt names a failure `key` and `reason`; the 2005 one `id` and `error`.
        let key = item["key"].as_str().or_else(|| item["id"].as_str()).unwrap_or("");
        let label = item["label"].as_str().filter(|label| !label.is_empty()).unwrap_or(key);
        let mut name = if label != key && !key.is_empty() {
            format!("{label} ({key})")
        } else if label.is_empty() {
            "Game data".into()
        } else {
            label.into()
        };
        let reason = item["reason"].as_str().or_else(|| item["error"].as_str());
        if let Some(reason) = reason.filter(|r| !r.is_empty()) {
            name.push_str(": ");
            name.push_str(reason);
        }
        lines.push(name);
    }
    if failures.len() > 3 {
        lines.push(format!("and {} more", failures.len() - 3));
    }
    match blame {
        Blame::Copy => {
            if causes.contains(&"computer") {
                lines.push("Check that the drive has free space and no other program is holding the game's files.".into());
            }
            lines.push("A game file is probably missing, changed or damaged, for example by a mod. Repair the copy, then choose TRY AGAIN, or CHOOSE FOLDER to use another copy.".into());
            lines.push(REPAIR.into());
        }
        Blame::Computer => lines.push("Something on this computer stopped the preparation. Check that the drive has free space and that no other program (an antivirus scan, a file sync) is holding the game's files, then choose TRY AGAIN. Your copy of the game is not the cause.".into()),
        Blame::Program => lines.push("This is a fault in Battlefront Eternal, not in your copy of the game: verifying the game's files will not help. Choose TRY AGAIN. If it stops again, please report it with the preparation log (SHOW DETAILS).".into()),
        Blame::Unknown => {
            lines.push("Choose TRY AGAIN. If it stops again at the same place, the cause is either a fault in Battlefront Eternal (please report it with the preparation log, SHOW DETAILS) or a missing or changed game file, which repairing the copy cures.".into());
            lines.push(REPAIR.into());
        }
    }
    lines.join("\n")
}

/// Whose fault a failed preparation most likely is, for the advice under the failures.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blame {
    Copy,
    Computer,
    Program,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Choose,
    Import,
    Steam,
    Mac(super::mac_steam::Step),
    Gog,
    Search,
    MainMenu,
    Check,
    Prepare,
    Retry,
    Sound,
    Pick(usize),
    Details,
    /// Open the folder of the preparation's logs in the system's file browser: the failure
    /// page says to see the log and had no way to it.
    OpenLogs,
    Dismiss,
    /// EXPORT CONTENT's choice: both games (`None`) or one.
    Export(Option<bfe_family::GameFamily>),
    /// Open YOUR GAME CONTENT from any stopped / content-needs-attention screen.
    ManageContent,
    /// Run a read-only check of prepared files against their receipts.
    VerifyContent,
    /// Pick a YOUR GAME CONTENT target to confirm before starting preparation.
    SelectReprepare(super::content_manage::ReprepareTarget),
    /// Start the confirmed re-preparation, repair, or Enhanced Sound addition.
    ConfirmReprepare,
    /// Return from the confirmation step back to YOUR GAME CONTENT.
    BackToContent,
}

/// What a stopped screen is about, so it can say what happened and offer the one thing to do.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum StopKind {
    /// The released failure screen: what could not be prepared, TRY AGAIN, CHOOSE FOLDER.
    #[default]
    General,
    /// The disk holding the content folder is full, or would be before preparation ends.
    Space {
        game: bfe_family::GameFamily,
        needed: Option<f64>,
        free: Option<f64>,
        folder: PathBuf,
        started: bool,
    },
    /// The content folder cannot be written.
    ReadOnly { folder: PathBuf },
    /// One game is ready and the other could not be prepared: the menu can open with the first.
    Partial { ready: bfe_family::GameFamily, failed: bfe_family::GameFamily },
}

pub struct Setup {
    pub steam: Option<Box<super::mac_steam::Flow>>,
    pub copies: Vec<GameInstall>,
    pub selected: usize,
    pub cursor: usize,
    /// The action the keyboard's focus is on, if any (the client's `:focus-visible` element).
    /// `cursor` is the lit button: the hovered one, the focused one, else the state's own choice.
    pub focus: Option<usize>,
    pub check: Option<Value>,
    check_session: Option<PrepareSession>,
    check_started: Instant,
    pub message: Option<String>,
    pub stopped: bool,
    /// Set when this screen reports the end of a content transfer: done, cancelled or failed.
    pub transfer: Option<TransferEnd>,
    pub outdated: bool,
    pub show_details: bool,
    pub logs: Vec<String>,
    pub enhanced_sound: bool,
    pub failed_snapshot: Option<Box<PrepareSnapshot>>,
    /// Whether this build looks for the 2005 game too: the screens then name both games.
    pub two_games: bool,
    /// The 2005 game's copies, the selected one first.
    pub copies2: Vec<GameInstall>,
    /// The read-only check of the first 2005 copy.
    pub check2: Option<Value>,
    check2_session: Option<PrepareSession>,
    /// A preparation that was stopped before it finished: it continues once the copies are
    /// checked, without asking again.
    pub resume: bool,
    /// The games with a whole library made by earlier tools in a folder this program prepares
    /// into, read when the page was made ([`whole_from_earlier_tools`]): a start that prepares
    /// one of them again by itself is bringing it up to date, and the page says that instead of
    /// "stopped".
    pub whole: Vec<bfe_family::GameFamily>,
    /// What a stopped screen is about.
    pub stop: StopKind,
    /// What TRY AGAIN prepares on a stopped screen: the game that stopped and those after it.
    pub retry: Vec<(bfe_family::GameFamily, PathBuf)>,
    /// Opened from the menu to add a game: the content folder the menu plays from, which a
    /// preparation writes into and BACK TO MENU returns to.
    pub back: Option<PathBuf>,
    /// The one game this screen is about (adding a game from the menu): its texts and store
    /// pages name that game alone.
    pub only: Option<bfe_family::GameFamily>,
    /// This computer finishes everything before the menus ([`super::pace::finishes_first`]).
    pub finish_first: bool,
    /// This computer's pace from its earlier preparations, for the time a preparation takes.
    pub book: super::pace::PaceBook,
    /// EXPORT CONTENT with both games prepared: the content folder whose games the player
    /// chooses between for one file.
    pub export_games: Option<PathBuf>,
    /// YOUR GAME CONTENT management view (verify, repair, add Enhanced Sound, prepare again).
    pub manage: Option<super::content_manage::ContentManager>,
}
impl Setup {
    pub fn missing(outdated: bool) -> Self {
        Self {
            steam: None,
            copies: Vec::new(),
            selected: 0,
            cursor: 0,
            focus: None,
            check: None,
            check_session: None,
            check_started: Instant::now(),
            message: None,
            stopped: false,
            transfer: None,
            outdated,
            show_details: false,
            logs: Vec::new(),
            enhanced_sound: true,
            finish_first: super::pace::finishes_first(),
            failed_snapshot: None,
            two_games: bfe_family::GameFamily::Swbf2.is_available(),
            copies2: Vec::new(),
            check2: None,
            check2_session: None,
            resume: false,
            whole: Vec::new(),
            stop: StopKind::General,
            retry: Vec::new(),
            back: None,
            only: None,
            book: Default::default(),
            export_games: None,
            manage: None,
        }
    }
    /// Opens YOUR GAME CONTENT for `content_root` with all discovered copies of both games.
    pub fn manage_content(
        content_root: PathBuf,
        copies: Vec<GameInstall>,
        copies2: Vec<GameInstall>,
        store: &AppSettingsStore,
        notice: Option<String>,
    ) -> Self {
        let mut model = Self::missing(false);
        model.copies = copies;
        model.copies2 = copies2;
        model.back = Some(content_root.clone());
        model.enhanced_sound = store.desktop.enhanced_sound.unwrap_or(true);
        let mut mgr = super::content_manage::ContentManager::open(
            content_root,
            super::games::tools_dir(store),
        );
        mgr.notice = notice;
        model.manage = Some(mgr);
        model.recheck(store);
        model.cursor = 0;
        model
    }
    /// The confirm screen for the copies of both games (either list may be empty, not both).
    pub fn confirm_games(copies: Vec<GameInstall>, copies2: Vec<GameInstall>, store: &AppSettingsStore) -> Self {
        let mut model = Self::missing(false);
        model.copies = copies;
        model.copies2 = copies2;
        model.enhanced_sound = store.desktop.enhanced_sound.unwrap_or(true);
        let folders: Vec<PathBuf> = store
            .desktop
            .chosen_content_dir
            .iter()
            .chain(store.desktop.content_dir.iter())
            .map(PathBuf::from)
            .chain([store.paths.managed_content_dir.clone()])
            .collect();
        let tools = super::games::tools_dir(store);
        model.whole = [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2]
            .into_iter()
            .filter(|family| folders.iter().any(|folder| whole_from_earlier_tools(folder, *family, tools.as_deref())))
            .collect();
        model.recheck(store);
        model
    }
    /// A stopped screen of `kind`, with the preparation log behind SHOW DETAILS.
    pub fn stopped_with(kind: StopKind, logs: Vec<String>) -> Self {
        let mut model = Self::missing(false);
        model.message = Some(String::new());
        model.stopped = true;
        model.stop = kind;
        model.logs = logs;
        model
    }
    /// Whether every copy shown has its check report.
    fn checked(&self) -> bool {
        (self.copies.is_empty() || self.check.is_some()) && (self.copies2.is_empty() || self.check2.is_some())
    }
    /// The games PREPARE prepares, in order: each shown copy whose check passed (a 2004 copy
    /// that could not be checked too, as the released PREPARE ANYWAY does).
    pub fn games_to_prepare(&self) -> Vec<(bfe_family::GameFamily, PathBuf)> {
        let mut games = Vec::new();
        if let (Some(copy), Some(check)) = (self.copies.get(self.selected), &self.check) {
            if check["ok"] == true || check["unavailable"] == true {
                games.push((bfe_family::GameFamily::Swbf1, copy.dir.clone()));
            }
        }
        if let (Some(copy), Some(check)) = (self.copies2.first(), &self.check2) {
            if check["ok"] == true || check["unavailable"] == true {
                games.push((bfe_family::GameFamily::Swbf2, copy.dir.clone()));
            }
        }
        games
    }
    /// The seconds a preparation of `family` is expected to take on this computer, from its
    /// check's counts and the measured step times.
    pub fn expected_seconds(&self, family: bfe_family::GameFamily) -> f64 {
        let check = match family {
            bfe_family::GameFamily::Swbf1 => self.check.as_ref(),
            bfe_family::GameFamily::Swbf2 => self.check2.as_ref(),
        };
        let Some(check) = check.filter(|c| c["counts"].is_object()) else { return 0. };
        if self.manage.is_some() || self.finish_first {
            return plan_seconds(family, check, self.enhanced_sound, &self.book);
        }
        let workers = check["workers"].as_f64().unwrap_or(1.).max(1.);
        super::pace::core_plan(family, &check["counts"], &self.book, super::pace::computer(), workers)
    }
    fn sound_option(&self, action: usize) -> SetupSound {
        let description = if self.resume {
            "Resample and sharpen the original sound for modern speakers. You can also add it later."
        } else if self.enhanced_sound && self.finish_first {
            "Resample and sharpen the original sound for modern speakers. PLAY NOW starts the game before it is finished."
        } else if self.enhanced_sound {
            "Made while you are in the menus, and paused during battles. You hear the Classic Sound until it is ready."
        } else {
            "The game plays the Classic Sound. You can add Enhanced Sound later in YOUR GAME CONTENT."
        };
        SetupSound { action, checked: self.enhanced_sound, description: caption(description).into() }
    }
    /// What a first preparation does, in the menu's language. No time is promised before it runs:
    /// the plan knows the cores but not a slow drive or what else is busy, while the next screen
    /// measures its own pace.
    fn first_words(&self, second: bool) -> String {
        let later = if self.finish_first {
            "PLAY NOW appears as soon as the maps, armies and menus are ready."
        } else {
            still_to_come(second, self.enhanced_sound)
        };
        [
            "Battlefront Eternal prepares the maps, armies and menus first. How long this takes depends on your computer: the next screen shows the time left.",
            later,
            "Your installation stays unchanged.",
        ].map(caption).join(" ")
    }
    /// The bytes a preparation of `family` is expected to write.
    pub fn expected_bytes(&self, family: bfe_family::GameFamily) -> f64 {
        let check = match family {
            bfe_family::GameFamily::Swbf1 => self.check.as_ref(),
            bfe_family::GameFamily::Swbf2 => self.check2.as_ref(),
        };
        check.map_or(0., |check| super::games::expected_bytes(family, &check["counts"], self.enhanced_sound))
    }
    pub fn confirm(copies: Vec<GameInstall>, store: &AppSettingsStore) -> Self {
        let mut model = Self::missing(false);
        model.copies = copies;
        model.enhanced_sound = store.desktop.enhanced_sound.unwrap_or(true);
        model.recheck(store);
        model
    }
    pub fn failure(message: String, game: Option<PathBuf>, logs: Vec<String>) -> Self {
        let mut model = Self::missing(false);
        model.message = Some(message);
        model.stopped = true;
        model.logs = logs;
        if let Some(dir) = game {
            model.copies.push(GameInstall {
                dir,
                family: bfe_family::GameFamily::Swbf1,
                source: "chosen".into(),
                how: "the folder you chose".into(),
                chosen: true,
            });
        }
        model
    }
    pub fn recheck(&mut self, store: &AppSettingsStore) {
        self.check = None;
        self.cursor = NO_ACTION;
        self.focus = None;
        self.book = super::pace::load_book(&store.paths.user_data);
        self.check_started = Instant::now();
        self.check2 = None;
        self.check2_session = None;
        if let Some(copy) = self.copies2.first() {
            match PrepareSession::start(options_for(
                bfe_family::GameFamily::Swbf2,
                &copy.dir,
                &store.paths.managed_content_dir,
                store,
                true,
            )) {
                Ok(session) => self.check2_session = Some(session),
                Err(error) => self.check2 = Some(unavailable(error)),
            }
        }
        let Some(copy) = self.copies.get(self.selected) else {
            if self.check2.is_some() {
                self.cursor = 0;
            }
            return;
        };
        match PrepareSession::start(options(
            &copy.dir,
            &store.paths.managed_content_dir,
            store,
            true,
        )) {
            Ok(session) => self.check_session = Some(session),
            Err(error) => {
                self.check = Some(unavailable(error));
                self.cursor = 0;
                self.focus = None;
            }
        }
    }
    pub fn poll(&mut self) {
        if let Some(mgr) = &mut self.manage {
            if mgr.poll() && self.cursor == NO_ACTION {
                self.cursor = 0;
            }
        }
        if let Some(session) = &self.check2_session {
            while let Ok(snap) = session.events.try_recv() {
                if let Some(check) = snap.check_report {
                    self.check2 = Some(check);
                } else if snap.status == "failed" {
                    self.check2 = Some(unavailable(snap.error.unwrap_or_else(|| {
                        "The preparation tools couldn't check this copy.".into()
                    })));
                }
            }
            if self.check2.is_none() && self.check_started.elapsed().as_secs() > 60 {
                session.cancel();
                self.check2 = Some(unavailable("Checking this copy took too long. Is it on a drive that's asleep or disconnected?".into()));
            }
            if self.check2.is_some() {
                self.check2_session = None;
                if self.checked() {
                    self.cursor = 0;
                    self.focus = None;
                }
            }
        }
        if let Some(session) = &self.check_session {
            while let Ok(snap) = session.events.try_recv() {
                if let Some(check) = snap.check_report {
                    self.check = Some(check);
                } else if snap.status == "failed" {
                    self.check = Some(unavailable(snap.error.unwrap_or_else(|| {
                        "The preparation tools couldn't check this copy.".into()
                    })));
                }
            }
            if self.check.is_none() && self.check_started.elapsed().as_secs() > 60 {
                session.cancel();
                self.check=Some(unavailable("Checking this copy took too long. Is it on a drive that's asleep or disconnected?".into()));
            }
            if self.check.is_some() && self.checked() {
                self.cursor = 0;
                self.focus = None;
            }
            if self.check.is_some() {
                self.check_session = None;
            }
        }
        // After the reports are in: an interrupted preparation goes on in the same frame ([`Self::resume_now`]).
        for check in [&self.check, &self.check2].into_iter().flatten() {
            super::pace::note_memory(check);
            self.finish_first = super::pace::finishes_first();
        }
    }
    /// An interrupted preparation continues by itself once its copies are checked and one passed.
    pub fn resume_now(&self) -> bool {
        self.resume && !self.stopped && self.message.is_none() && self.checked() && !self.games_to_prepare().is_empty()
    }
    /// Checking has no primary action until the read-only report arrives.
    pub fn primary_action(&self) -> usize {
        if self.manage.is_some() {
            return 0;
        }
        if !self.checked() && self.message.is_none() {
            NO_ACTION
        } else {
            0
        }
    }
    /// Whether an action is one of the front end's lit-together buttons (`#actions`); the
    /// sound option, the other-copy buttons and the details link sit outside that group.
    pub fn is_group_button(&self, index: usize) -> bool {
        !matches!(
            self.actions().get(index),
            Some((_, Action::Sound | Action::Pick(_) | Action::Details))
        )
    }
    /// Tab order of the client: the sound option, the other-copy buttons, the actions, then the
    /// details link, as prepare.js lays them out.
    fn focus_order(&self) -> Vec<usize> {
        let actions = self.actions();
        let rank = |a: &Action| match a {
            Action::Sound => 0,
            Action::Pick(_) => 1,
            Action::Details => 3,
            _ => 2,
        };
        let mut order: Vec<usize> = (0..actions.len()).collect();
        order.sort_by_key(|&i| rank(&actions[i].1));
        order
    }
    /// Tab (and the arrow keys) move the keyboard's focus; nothing holds it until the first
    /// press, which takes the first or, backwards, the last focusable item.
    /// What Escape does on this card: step back from confirm to YOUR GAME CONTENT, or back to the
    /// menu where the card offers one (BACK TO MENU, MAIN MENU); elsewhere nothing to go back to.
    pub fn escape_action(&self) -> Option<usize> {
        let actions = self.actions();
        if let Some(pos) = actions.iter().position(|(_, a)| matches!(a, Action::BackToContent | Action::Mac(super::mac_steam::Step::Back))) {
            return Some(pos);
        }
        actions.iter().position(|(_, action)| matches!(action, Action::MainMenu))
    }

    pub fn move_focus(&mut self, backwards: bool) {
        let order = self.focus_order();
        if order.is_empty() {
            return;
        }
        let at = self.focus.and_then(|f| order.iter().position(|&i| i == f));
        let next = match (at, backwards) {
            (None, false) => 0,
            (None, true) => order.len() - 1,
            (Some(p), false) => (p + 1) % order.len(),
            (Some(p), true) => (p + order.len() - 1) % order.len(),
        };
        let target = order[next];
        self.focus = Some(target);
        // lights a button when it takes the focus; focus leaving the
        // button group lights the state's own choice again.
        self.cursor = if self.is_group_button(target) {
            target
        } else {
            self.primary_action()
        };
    }
    pub fn actions(&self) -> Vec<(String, Action)> {
        let button = |label: &str, action| (label.into(), action);
        if self.export_games.is_some() {
            use bfe_family::GameFamily;
            return vec![
                button("BOTH GAMES", Action::Export(None)),
                button("BATTLEFRONT (2004) ONLY", Action::Export(Some(GameFamily::Swbf1))),
                button("BATTLEFRONT II (2005) ONLY", Action::Export(Some(GameFamily::Swbf2))),
                button("BACK TO MENU", Action::MainMenu),
            ];
        }
        if !self.stopped && self.message.is_none() {
            if let Some(mgr) = &self.manage {
                return mgr.actions(self);
            }
        }
        if self.stopped && self.stop != StopKind::General {
            let mut actions = match &self.stop {
                StopKind::Partial { .. } => vec![
                    button("MAIN MENU", Action::MainMenu),
                    button("TRY AGAIN", Action::Retry),
                ],
                _ => vec![button("TRY AGAIN", Action::Retry)],
            };
            if self.back.is_some() || matches!(self.stop, StopKind::Partial { .. }) {
                actions.push(button("GAME CONTENT", Action::ManageContent));
                if matches!(self.stop, StopKind::Partial { .. }) {
                    actions.push(button("OPEN LOG FOLDER", Action::OpenLogs));
                } else {
                    actions.push(button("BACK TO MENU", Action::MainMenu));
                }
            } else {
                actions.push(button("CHOOSE FOLDER", Action::Choose));
            }
            if !self.logs.is_empty() {
                actions.push(button(
                    if self.show_details { "HIDE DETAILS" } else { "SHOW DETAILS" },
                    Action::Details,
                ));
            }
            return actions;
        }
        if self.stopped {
            let mut actions = vec![
                button("TRY AGAIN", Action::Retry),
                button("CHOOSE FOLDER", Action::Choose),
            ];
            if self.back.is_some() {
                actions.push(button("GAME CONTENT", Action::ManageContent));
                actions.push(button("BACK TO MENU", Action::MainMenu));
            }
            // The page says to see the preparation log: the way to it, and to what to send.
            actions.push(button("OPEN LOG FOLDER", Action::OpenLogs));
            if !self.logs.is_empty() {
                actions.push(button(
                    if self.show_details {
                        "HIDE DETAILS"
                    } else {
                        "SHOW DETAILS"
                    },
                    Action::Details,
                ));
            }
            return actions;
        }
        if self.message.is_some() {
            if let Some(end) = &self.transfer {
                // MAIN MENU (primary) when there is content, COPY FROM ANOTHER COMPUTER,
                // CHOOSE GAME FOLDER when there is none.
                let mut actions = Vec::new();
                if end.content.is_some() {
                    actions.push(button("MAIN MENU", Action::MainMenu));
                }
                actions.push(button("COPY FROM ANOTHER COMPUTER", Action::Import));
                if end.content.is_none() {
                    actions.push(button("CHOOSE GAME FOLDER", Action::Choose));
                }
                return actions;
            }
            return vec![button("OK", Action::Dismiss)];
        }
        if let Some(flow) = self.steam.as_deref().filter(|f| f.visible()) {
            return flow.page(self).1;
        }
        if self.copies.is_empty() && self.copies2.is_empty() && self.two_games && !self.outdated {
            let mut actions = vec![
                button("CHOOSE GAME FOLDER", Action::Choose),
                button("COPY FROM ANOTHER COMPUTER", Action::Import),
                button("SEARCH AGAIN", Action::Search),
                button("STEAM STORE", Action::Steam),
                button("GOG STORE", Action::Gog),
            ];
            if self.back.is_some() {
                actions.push(button("BACK TO MENU", Action::MainMenu));
            }
            return actions;
        }
        if self.copies.is_empty() && self.copies2.is_empty() {
            let mut actions = if self.outdated {
                vec![
                    button("CHOOSE GAME FOLDER", Action::Choose),
                    button("COPY FROM ANOTHER COMPUTER", Action::Import),
                    button("SEARCH AGAIN", Action::Search),
                ]
            } else {
                vec![
                    button("COPY FROM ANOTHER COMPUTER", Action::Import),
                    button("CHOOSE GAME FOLDER", Action::Choose),
                    button("GET IT ON STEAM", Action::Steam),
                    button("GET IT ON GOG", Action::Gog),
                    button("SEARCH AGAIN", Action::Search),
                ]
            };
            if self.back.is_some() {
                actions.push(button("BACK TO MENU", Action::MainMenu));
            }
            return actions;
        }
        let mut actions = Vec::new();
        if !self.copies2.is_empty() {
            // Both lists: PREPARE takes every copy that passed its check; CHECK AGAIN follows
            // whenever one did not, and PREPARE ANYWAY is offered when a check could not run.
            if self.checked() {
                let passed = self.games_to_prepare().len();
                let shown = usize::from(!self.copies.is_empty()) + 1;
                let any_unchecked = self
                    .check
                    .as_ref()
                    .is_some_and(|c| c["unavailable"] == true)
                    || self
                        .check2
                        .as_ref()
                        .is_some_and(|c| c["unavailable"] == true);
                let any_ok = self.check.as_ref().is_some_and(|c| c["ok"] == true)
                    || self.check2.as_ref().is_some_and(|c| c["ok"] == true);
                if any_ok {
                    actions.push(button("PREPARE", Action::Prepare));
                } else if any_unchecked {
                    actions.push(button("CHECK AGAIN", Action::Check));
                    actions.push(button("PREPARE ANYWAY", Action::Prepare));
                }
                if (passed < shown || (any_ok && any_unchecked))
                    && !actions.iter().any(|(_, a)| matches!(a, Action::Check))
                {
                    actions.push(button("CHECK AGAIN", Action::Check));
                }
            }
        } else if let Some(check) = &self.check {
            if check["ok"] == true {
                actions.push(button("PREPARE", Action::Prepare));
            } else {
                actions.push(button("CHECK AGAIN", Action::Check));
                if check["unavailable"] == true {
                    actions.push(button("PREPARE ANYWAY", Action::Prepare));
                }
            }
        }
        if self.steam.as_deref().is_some_and(|flow| flow.waiting()) {
            actions.push(button("OTHER DOWNLOAD", Action::Mac(super::mac_steam::Step::Other)));
        }
        actions.push(button("CHOOSE ANOTHER FOLDER", Action::Choose));
        actions.push(button("COPY FROM ANOTHER COMPUTER", Action::Import));
        if self
            .check
            .as_ref()
            .is_some_and(|c| c["ok"] == true || c["unavailable"] == true)
            || self
                .check2
                .as_ref()
                .is_some_and(|c| c["ok"] == true || c["unavailable"] == true)
        {
            actions.push(button("ENHANCED SOUND", Action::Sound));
        }
        for i in 0..self.copies.len() {
            if i != self.selected {
                actions.push(button("USE THIS COPY", Action::Pick(i)));
            }
        }
        if self.back.is_some() {
            actions.push(button("BACK TO MENU", Action::MainMenu));
        }
        // The folders are a click away for whoever wants them; the screen says where in words.
        if self.two_games {
            actions.push(button(if self.show_details { "HIDE FOLDERS" } else { "SHOW FOLDERS" }, Action::Details));
        }
        actions
    }
    pub fn view(&self) -> SetupView {
        if self.message.is_none() && !self.stopped {
            if let Some(flow) = self.steam.as_deref().filter(|f| f.visible()) {
                return flow.page(self).0;
            }
        }
        let mut v = SetupView::default();
        let action_pairs = self.actions();
        v.actions = action_pairs.iter().map(|(label, _)| label.clone()).collect();
        if self.export_games.is_some() {
            v.title = "SAVE YOUR PREPARED FILES".into();
            v.detail = "Both games are prepared on this computer. One file with both is the easiest to bring to your other computer; choose COPY FROM ANOTHER COMPUTER or IMPORT CONTENT there.".into();
            v.help = "Shared files are saved once, so the file stays about the size the prepared files take here. Your settings, profile and saves are not included.".into();
            return v;
        }
        if !self.stopped && self.message.is_none() {
            if let Some(mgr) = &self.manage {
                return mgr.view(self, &action_pairs);
            }
        }
        if self.stopped && self.stop != StopKind::General {
            return self.stop_view(v);
        }
        if !self.stopped && self.message.is_none() && self.two_games && !self.outdated {
            if self.copies.is_empty() && self.copies2.is_empty() {
                return missing_games_view(v, self.only);
            }
            let mut view = self.games_view(v, &action_pairs);
            if let Some(flow) = &self.steam {
                flow.remind(&mut view);
            }
            return view;
        }
        if self.stopped {
            v.title = "SOMETHING WENT WRONG".into();
            v.detail = self.message.clone().unwrap_or_default();
            v.error = true;
            if let Some(snapshot) = self.failed_snapshot.as_ref() {
                let pv = progress_view(snapshot);
                v.progress = pv.progress;
                v.left_out_title = pv.left_out_title;
                v.left_out_items = pv.left_out_items;
                v.left_out_help = pv.left_out_help;
            }
            v.link_action = action_pairs
                .iter()
                .position(|(_, a)| matches!(a, Action::Details));
            if self.show_details {
                v.logs = self.logs.clone();
            }
            return v;
        }
        if let Some(message) = &self.message {
            v.detail = message.clone();
            if let Some(end) = &self.transfer {
                v.title = match (end.failed, end.operation) {
                    (true, _) => "COPY STOPPED",
                    (false, TransferKind::Export) => "PREPARED FILES SAVED",
                    (false, TransferKind::Import) => "READY FOR BATTLE",
                }
                .into();
                v.code = end.file.clone();
                // styles `error` for loader errors only; a stopped transfer keeps the plain title.
            } else {
                v.title = "SOMETHING WENT WRONG".into();
                v.error = true;
            }
            return v;
        }
        let Some(copy) = self.copies.get(self.selected) else {
            v.warning = true;
            v.title = if self.outdated {
                "GAME DATA NEEDS AN UPDATE"
            } else {
                "STAR WARS BATTLEFRONT NOT FOUND"
            }
            .into();
            v.detail = if self.outdated {
                OUTDATED_DETAIL.into()
            } else {
                MISSING_DETAIL.into()
            };
            return v;
        };
        v.listing = true;
        v.busy = self.check.is_none();
        let unchecked = self
            .check
            .as_ref()
            .is_some_and(|c| c["unavailable"] == true);
        let failed = self
            .check
            .as_ref()
            .is_some_and(|c| c["ok"] != true && !unchecked);
        v.title = if self.check.is_none() {
            "CHECKING YOUR COPY"
        } else if failed {
            "THIS COPY CAN'T BE PREPARED"
        } else if unchecked {
            "YOUR COPY COULDN'T BE CHECKED"
        } else {
            "STAR WARS BATTLEFRONT FOUND"
        }
        .into();
        v.detail=if failed{"Battlefront Eternal looked at this copy before converting anything, and found what would stop it."}else if unchecked{"Battlefront Eternal couldn't look at this copy before converting it, so it doesn't know yet whether anything is missing. CHECK AGAIN tries once more. PREPARE ANYWAY starts now, and says what stopped it if a file turns out to be missing or damaged."}else{"Battlefront Eternal converts the game's maps, armies, sound and movies into formats it can read. This happens once. Your installation is only read, never changed."}.into();
        if !failed && !unchecked {
            if let Some(check) = &self.check {
                if check["counts"].is_object() && !self.resume {
                    v.detail = self.first_words(false);
                }
            }
        }
        v.error = failed;
        v.warning = unchecked;
        v.facts.push(SetupFact {
            name: "FOLDER".into(),
            value: copy.dir.to_string_lossy().into_owned(),
            monospace: true,
            status: "",
        });
        v.facts.push(SetupFact {
            name: "FOUND".into(),
            value: found_in(copy),
            monospace: false,
            status: "",
        });
        let (check_text, check_status) = if let Some(check) = &self.check {
            if check["ok"] == true {
                ("Everything preparation needs is there.".into(), "good")
            } else if unchecked {
                (
                    check["problems"][0]["message"]
                        .as_str()
                        .unwrap_or("The check couldn't run.")
                        .into(),
                    "unchecked",
                )
            } else {
                let n = check["problems"].as_array().map_or(0, Vec::len);
                let text = if n == 1 {
                    "A problem found.".into()
                } else {
                    format!("{n} problems found.")
                };
                (text, "bad")
            }
        } else {
            ("Looking at what preparation needs.".into(), "busy")
        };
        v.facts.push(SetupFact {
            name: "CHECK".into(),
            value: check_text,
            monospace: false,
            status: check_status,
        });
        if let Some(check) = &self.check {
            if failed {
                if let Some(problems) = check["problems"].as_array() {
                    for p in problems.iter().take(6) {
                        if let Some(text) = p["message"].as_str() {
                            v.problems.push(text.into());
                        }
                    }
                    if problems.len() > 6 {
                        v.problems.push(format!("and {} more", problems.len() - 6));
                    }
                }
                v.help = if self.copies.len() > 1 {
                    "Use another copy below, or repair this one and choose CHECK AGAIN.".into()
                } else {
                    "Repair this one and choose CHECK AGAIN.".into()
                };
                if copy.source != "chosen" && !copy.chosen {
                    v.repair = REPAIR.into();
                }
            } else {
                if check["ok"] == true {
                    // The language the tools found the copy in, in their words.
                    if let Some(language) = check["language"]["message"].as_str() {
                        v.facts.push(SetupFact {
                            name: "LANGUAGE".into(),
                            value: language.into(),
                            monospace: false,
                            status: "",
                        });
                    }
                    let add_on_text = add_ons_text(&check["addOns"]);
                    v.facts.push(SetupFact {
                        name: "ADD-ON MAPS".into(),
                        value: add_on_text,
                        monospace: false,
                        status: "",
                    });
                }
                if let Some(index) = action_pairs
                    .iter()
                    .position(|(_, a)| matches!(a, Action::Sound))
                {
                    v.sound = Some(self.sound_option(index));
                }
            }
        }
        for (i, other) in self.copies.iter().enumerate() {
            if i != self.selected {
                let action_idx = action_pairs
                    .iter()
                    .position(|(_, a)| matches!(a, Action::Pick(idx) if *idx == i))
                    .unwrap_or(NO_ACTION);
                v.other_copies.push(SetupCopy {
                    index: i,
                    action: action_idx,
                    dir: other.dir.to_string_lossy().into_owned(),
                    how: found_in(other),
                });
            }
        }
        v
    }
}
impl Setup {
    /// A stopped screen that names what happened, what was kept and the one thing to do.
    fn stop_view(&self, mut v: SetupView) -> SetupView {
        use super::games::{game_name, size_text};
        v.link_action = v.actions.iter().position(|a| a.ends_with("DETAILS"));
        if self.show_details {
            v.logs = self.logs.clone();
        }
        match &self.stop {
            StopKind::Space { game, needed, free, folder, started } => {
                v.title = "NOT ENOUGH DISK SPACE".into();
                v.error = true;
                let need = match (needed, free) {
                    (Some(needed), Some(free)) if *started => format!(
                        "The drive that holds the folder below filled up while {} was being prepared. It needs about {} in all, and {} is free now.",
                        game_name(*game),
                        size_text(*needed),
                        size_text(*free)
                    ),
                    (Some(needed), Some(free)) => format!(
                        "Preparing {} needs about {} free on the drive that holds the folder below, and {} is free.",
                        game_name(*game),
                        size_text(*needed),
                        size_text(*free)
                    ),
                    _ => format!("The drive that holds the folder below filled up while {} was being prepared.", game_name(*game)),
                };
                let kept = if *started {
                    "The work done so far is kept."
                } else {
                    "Nothing was changed."
                };
                v.detail = format!("{need} {kept}");
                v.code = Some(folder.to_string_lossy().into_owned());
                v.help = "Free some space on that drive (empty the trash, or remove files or programs you no longer need), then choose TRY AGAIN. Preparation continues where it stopped.".into();
            }
            StopKind::ReadOnly { folder } => {
                v.title = "CAN'T SAVE THE GAME FILES".into();
                v.error = true;
                v.detail = "Battlefront Eternal keeps the prepared game files in its own folder, below, and that folder can't be written to. Nothing was changed.".into();
                v.code = Some(folder.to_string_lossy().into_owned());
                v.help = "Check that the folder is not read-only and that it belongs to your user account, then choose TRY AGAIN. Your game folder is not the problem: it is only ever read.".into();
            }
            StopKind::Partial { ready, failed } => {
                v.title = format!("{} IS READY", game_name(*ready).to_uppercase());
                v.warning = true;
                let why = self.message.as_deref().filter(|m| !m.is_empty()).unwrap_or("it stopped before it finished");
                v.detail = format!(
                    "{} could not be prepared: {why}\nYou can play {} now, and prepare {} later from the main menu.",
                    game_name(*failed),
                    game_name(*ready),
                    game_name(*failed)
                );
            }
            StopKind::General => {}
        }
        v
    }

    /// The confirm screen of a build that plays both games: what was found of each, what
    /// happens next and how long it takes.
    fn games_view(&self, mut v: SetupView, action_pairs: &[(String, Action)]) -> SetupView {
        use super::games::{found_where, game_name};
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let one = self.copies.get(self.selected);
        let two = self.copies2.first();
        let state = |check: &Option<Value>| match check {
            None => "busy",
            Some(c) if c["ok"] == true => "good",
            Some(c) if c["unavailable"] == true => "unchecked",
            Some(_) => "bad",
        };
        let (s1, s2) = (one.map(|_| state(&self.check)), two.map(|_| state(&self.check2)));
        let shown: Vec<_> = [s1, s2].into_iter().flatten().collect();
        let checked = self.checked();
        let failed = shown.contains(&"bad");
        let unchecked = !failed && shown.contains(&"unchecked") && !shown.contains(&"good");
        let preparing = self.games_to_prepare();
        // Every game this start prepares by itself has a whole library: this version brings it
        // up to date, and nothing stopped.
        let update = self.resume && !preparing.is_empty() && preparing.iter().all(|(family, _)| self.whole.contains(family));
        v.listing = true;
        v.busy = !checked;
        v.error = failed && preparing.is_empty();
        v.warning = unchecked || (failed && !preparing.is_empty());
        let capital = |text: String| {
            let mut letters = text.chars();
            letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
        };
        v.title = if !checked {
            if one.is_some() && two.is_some() { "CHECKING YOUR GAMES" } else { "CHECKING YOUR COPY" }.into()
        } else if failed && !preparing.is_empty() {
            let broken = if s1 == Some("bad") { Swbf1 } else { Swbf2 };
            format!("{} NEEDS A REPAIR", game_name(broken).to_uppercase())
        } else if failed {
            "THIS COPY CAN'T BE PREPARED".into()
        } else if unchecked {
            "YOUR COPY COULDN'T BE CHECKED".into()
        } else if one.is_some() && two.is_some() {
            "BOTH GAMES FOUND".into()
        } else if one.is_some() {
            "STAR WARS BATTLEFRONT FOUND".into()
        } else {
            "STAR WARS BATTLEFRONT II FOUND".into()
        };
        let mut found = Vec::new();
        match (one, two) {
            (Some(a), Some(b)) if found_where(a) == found_where(b) => {
                found.push(format!("{} and {} found {}.", game_name(Swbf1), game_name(Swbf2), found_where(a)))
            }
            _ => {
                for (family, copy) in [(Swbf1, one), (Swbf2, two)] {
                    if let Some(copy) = copy {
                        found.push(format!("{} found {}.", game_name(family), found_where(copy)));
                    }
                }
                // When one game is added or continued, the other is the one already prepared.
                for (family, copy) in [(Swbf1, one), (Swbf2, two)] {
                    if copy.is_none() && self.only.is_none_or(|only| only == family)
                        && !self.steam.as_ref().is_some_and(|flow| flow.expects(family))
                    {
                        found.push(format!("{} not found: that is fine, you can add it later from the main menu.", game_name(family)));
                    }
                }
            }
        }
        let plural = preparing.len() > 1;
        let next = if !checked {
            "Looking at what preparing needs. This takes a few seconds.".to_string()
        } else if unchecked {
            "Battlefront Eternal couldn't look at this copy before converting it, so it doesn't know yet whether anything is missing. CHECK AGAIN tries once more. PREPARE ANYWAY starts now, and says what stopped it if a file turns out to be missing or damaged.".into()
        } else if failed && preparing.is_empty() {
            "Battlefront Eternal looked at the game before converting anything, and found what would stop it. Nothing was changed.".into()
        } else {
            let mut text = if update {
                format!(
                    "This version of Battlefront Eternal prepares some of {} files anew. This happens once, now. The rest of your prepared files is kept, and nothing is changed in your game folder{}.",
                    if plural { "the games'" } else { "the game's" },
                    if plural { "s" } else { "" }
                )
            } else if self.resume {
                caption("Battlefront Eternal keeps the files already prepared. Nothing is changed in your game folder.").into()
            } else {
                self.first_words(plural)
            };
            if failed {
                let broken = if s1 == Some("bad") { Swbf1 } else { Swbf2 };
                text = format!(
                    "{} has missing or damaged files (below). PREPARE prepares {} now; {} can be added later from the main menu once it is repaired.",
                    game_name(broken),
                    game_name(preparing[0].0),
                    game_name(broken)
                );
            }
            text
        };
        if self.resume && checked && !failed && !update {
            found.insert(0, "Preparation stopped before it finished last time. The work done is kept, and it continues now where it stopped.".into());
        }
        v.detail = format!("{}\n{next}", found.join(" "));
        for (family, copy, check, status) in [(Swbf1, one, &self.check, s1), (Swbf2, two, &self.check2, s2)] {
            let Some(copy) = copy else {
                let ready = self.only.is_some_and(|only| only != family);
                v.facts.push(SetupFact {
                    name: game_name(family).to_uppercase(),
                    value: if ready { "Ready" } else if self.steam.as_ref().is_some_and(|flow| flow.expects(family)) { "Waiting for Steam" } else { "Not found" }.into(),
                    monospace: false,
                    status: "",
                });
                continue;
            };
            // One row per game: where it was found and what its check says, then its folder.
            let text = match (check, status) {
                (None, _) => "checking what preparation needs.".to_string(),
                (Some(_), Some("good")) => "everything preparation needs is there.".into(),
                (Some(c), Some("unchecked")) => c["problems"][0]["message"].as_str().unwrap_or("The check couldn't run.").into(),
                (Some(c), _) => {
                    let n = c["problems"].as_array().map_or(0, Vec::len);
                    if n == 1 { "a problem found.".into() } else { format!("{n} problems found.") }
                }
            };
            v.facts.push(SetupFact {
                name: game_name(family).to_uppercase(),
                value: capital(format!("found {}: {text}", found_where(copy))),
                monospace: false,
                status: status.unwrap_or("busy"),
            });
            if self.show_details {
                v.facts.push(SetupFact {
                    name: "FOLDER".into(),
                    value: copy.dir.to_string_lossy().into_owned(),
                    monospace: true,
                    status: "",
                });
            }
            if let Some(c) = check {
                if status == Some("bad") {
                    let prefix = if one.is_some() && two.is_some() { format!("{}: ", game_name(family)) } else { String::new() };
                    for p in c["problems"].as_array().into_iter().flatten().take(6) {
                        if let Some(text) = p["message"].as_str() {
                            v.problems.push(format!("{prefix}{text}"));
                        }
                    }
                }
                if family == Swbf1 && status == Some("good") {
                    if let Some(language) = c["language"]["message"].as_str() {
                        v.facts.push(SetupFact { name: "LANGUAGE".into(), value: language.into(), monospace: false, status: "" });
                    }
                    v.facts.push(SetupFact { name: "ADD-ON MAPS".into(), value: add_ons_text(&c["addOns"]), monospace: false, status: "" });
                }
            }
        }
        if failed {
            v.help = "Repair the game in Steam or GOG (it downloads only what is missing), then choose CHECK AGAIN.".into();
            v.repair = REPAIR.into();
        }
        v.link_action = action_pairs.iter().position(|(_, a)| matches!(a, Action::Details));
        if let Some(index) = action_pairs.iter().position(|(_, a)| matches!(a, Action::Sound)) {
            v.sound = Some(self.sound_option(index));
        }
        for (i, other) in self.copies.iter().enumerate() {
            if i != self.selected {
                let action_idx = action_pairs
                    .iter()
                    .position(|(_, a)| matches!(a, Action::Pick(idx) if *idx == i))
                    .unwrap_or(NO_ACTION);
                v.other_copies.push(SetupCopy {
                    index: i,
                    action: action_idx,
                    dir: other.dir.to_string_lossy().into_owned(),
                    how: found_in(other),
                });
            }
        }
        v
    }
}

/// The screen of a build that plays both games when neither was found: what the player needs and
/// where each way on is.
fn missing_games_view(mut v: SetupView, only: Option<bfe_family::GameFamily>) -> SetupView {
    v.title = "NO BATTLEFRONT GAME FOUND".into();
    v.warning = true;
    v.detail = "Battlefront Eternal plays the battles from your own copy of Star Wars: Battlefront (2004), Star Wars: Battlefront II (2005), or both. It looked in your Steam, GOG, EA / Origin, Amazon, and retail folders and found neither.".into();
    if let Some(family) = only {
        let full = match family {
            bfe_family::GameFamily::Swbf1 => "Star Wars: Battlefront (2004)",
            bfe_family::GameFamily::Swbf2 => "Star Wars: Battlefront II (2005)",
        };
        v.title = format!("{} NOT FOUND", super::games::game_name(family).to_uppercase());
        v.detail = format!("Battlefront Eternal looked in your Steam, GOG, EA / Origin, Amazon, and retail folders for {full} and did not find it. The game you have keeps working as it is.");
    }
    let fact = |name: &str, value: &str| SetupFact { name: name.into(), value: value.into(), monospace: false, status: "" };
    v.facts.push(fact("INSTALLED ELSEWHERE?", "Choose CHOOSE GAME FOLDER and pick the game's folder (holding GameData, or a mounted disc with Data/_LVL_PC)."));
    #[cfg(not(target_os = "macos"))]
    v.facts.push(fact("NOT INSTALLED YET?", if only.is_some() { "Get it from the Steam or GOG store and install it. Then choose SEARCH AGAIN." } else { "Get either game, or both, from the Steam or GOG store and install it. Then choose SEARCH AGAIN." }));
    v.facts.push(fact("ON ANOTHER COMPUTER?", "Already playing there? Choose EXPORT CONTENT in its main menu, bring the file it saves here, and choose COPY FROM ANOTHER COMPUTER."));
    v
}

/// The seconds a preparation of `family` takes on this computer, from its check report's counts
/// and this computer's pace ([`super::pace::plan`]).
pub fn plan_seconds(family: bfe_family::GameFamily, check: &Value, enhanced_sound: bool, book: &super::pace::PaceBook) -> f64 {
    if !check["counts"].is_object() {
        return 0.;
    }
    let workers = check["workers"].as_f64().unwrap_or(1.).max(1.);
    super::pace::plan(family, &check["counts"], enhanced_sound, book, super::pace::computer(), workers)
}

/// Ports `foundIn`: where a copy of the game came from.
fn found_in(copy: &GameInstall) -> String {
    match copy.source.as_str() {
        "chosen" => "The folder you chose".into(),
        "steam" | "gog" => format!("In {}", copy.how),
        _ => {
            let mut letters = copy.how.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        }
    }
}
fn unavailable(message: String) -> Value {
    json!({"ok":false,"unavailable":true,"problems":[{"code":"check","message":message}]})
}

pub fn options(
    game: &Path,
    target: &Path,
    store: &AppSettingsStore,
    check: bool,
) -> PrepareSpawnOptions {
    options_for(bfe_family::GameFamily::Swbf1, game, target, store, check)
}

/// The environment variable naming the 2005 mission recorder for the preparation tools, and the
/// one carrying the argument that makes this program act as it.
pub const SCRIPT_TOOL_ENV: &str = "BFE_SCRIPT_TOOL";
pub const SCRIPT_TOOL_ARG_ENV: &str = "BFE_SCRIPT_TOOL_ARG";
pub use crate::MISSION_RECORDER_ARG;

/// The preparation of `family` from `game` into the content folder `target`. A 2005 run reads the
/// mission scripts through this program as the recorder, unless one is named already.
pub fn options_for(
    family: bfe_family::GameFamily,
    game: &Path,
    target: &Path,
    store: &AppSettingsStore,
    check: bool,
) -> PrepareSpawnOptions {
    let resources = application_resources();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    if family == bfe_family::GameFamily::Swbf2 && !env.get(SCRIPT_TOOL_ENV).is_some_and(|tool| !tool.trim().is_empty()) {
        if let Some(exe) = std::env::current_exe().ok().and_then(|p| p.to_str().map(String::from)) {
            env.insert(SCRIPT_TOOL_ENV.into(), exe);
            env.insert(SCRIPT_TOOL_ARG_ENV.into(), MISSION_RECORDER_ARG.into());
        }
    }
    PrepareSpawnOptions {
        family,
        toolchain: toolchain_paths(&ToolchainOptions {
            packaged: resources.is_some(),
            resources_path: resources,
            project_root: store.paths.project_root.clone(),
            platform: current_platform_str().into(),
            arch: current_arch_str().into(),
        }),
        game_dir: game.into(),
        content_dir: target.into(),
        env,
        platform: current_platform_str().into(),
        include_add_ons: true,
        enhanced_sound: store.desktop.enhanced_sound.unwrap_or(true),
        plan_only: check,
    }
}

/// The once-per-release update of the prepared sound files, by name: what it is, the step
/// running and how far the steps are.
pub fn sound_update_view(snapshot: &PrepareSnapshot, elapsed: f64) -> SetupView {
    let steps: Vec<_> = snapshot.steps.iter().filter(|s| !IDLE_STEPS.contains(&s.status.as_str())).collect();
    let done = steps.iter().filter(|s| s.status == "done" || s.status == "failed").count();
    let running = snapshot
        .current_step
        .as_ref()
        .and_then(|key| steps.iter().find(|s| &s.id == key))
        .map(|s| s.detail.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| s.label.clone()));
    SetupView {
        // The bar is the one progress display: no loading disk beside it.
        busy: false,
        title: "UPDATING SOUND FILES".into(),
        detail: "This version of Battlefront Eternal brings fixes to the game's sounds. Your prepared sound files are updated once, now; this takes a few seconds. Nothing is changed in your game folder.".into(),
        progress: Some(SetupProgress {
            fraction: if steps.is_empty() { 0. } else { (done as f64 / steps.len() as f64).min(0.999) },
            label: running.unwrap_or_else(|| "Starting".into()).to_uppercase(),
            numbers: if elapsed >= 2. { format!("{} s", elapsed.floor()) } else { String::new() },
            phases: [0; 7],
            show_phases: false,
            estimating: steps.is_empty(),
        }),
        ..Default::default()
    }
}

/// Step states that are not work.
const IDLE_STEPS: &[&str] = bfe_desktop::prepare::IDLE_STATUSES;

/// The state of a phase of the progress row with a failed step in it (the row's other states:
/// 0 waiting, 1 done, 2 running, 3 off, 4 unavailable).
pub const PHASE_FAILED: u8 = 5;
/// The menu handles this phase. Omit it from the foreground row instead of labelling it OFF.
pub const PHASE_LATER: u8 = 6;

/// The games a preparation run works through: the ones done, the one running, the ones after it
/// (each with its expected seconds).
#[derive(Clone, Debug, Default)]
pub struct PrepQueue {
    pub done: Vec<bfe_family::GameFamily>,
    pub running: bfe_family::GameFamily,
    pub next: Vec<(bfe_family::GameFamily, PathBuf, f64)>,
    /// This run continues one that was stopped before it finished.
    pub resumed: bool,
    /// The running game's library was whole, the work of earlier tools, and this version prepares
    /// part of it again by itself ([`whole_from_earlier_tools`] when its run started): an update,
    /// which the screen calls one.
    pub updating: bool,
    /// The bytes the running game's preparation is expected to write in all.
    pub needed: f64,
    /// The time left last shown for the running game, and when ([`steady_left`]).
    pub shown_left: Option<ShownLeft>,
    /// When the progress was last written to the log (every half minute).
    pub logged: Option<std::time::Instant>,
    /// The largest share of the work shown so far: the bar never goes back when the tools plan
    /// more work after reading the game's catalog.
    pub shown_fraction: f64,
    /// This computer's pace per kind of step from its earlier preparations.
    pub book: super::pace::PaceBook,
    /// The seconds the running game was expected to take when it started (the found screen's
    /// estimate): its time left until the tools have planned their steps.
    pub expected: f64,
    /// The Enhanced sound was left out for now because this computer ran out of memory making it
    /// (`sound_stage`): the preparing screen says so.
    pub sound_left_out: bool,
    /// The Enhanced sound was left out for now because the last sound stage was far too slow on
    /// this computer and was stopped ([`super::sound_stage::Next::TooSlow`]).
    pub sound_too_slow: bool,
    /// Playable content folder to return to if cancelled or when done.
    pub back: Option<PathBuf>,
    /// Sibling staging folder for beside-and-swap re-preparation; swapped into `target_dir`
    /// only after verification succeeds, or removed on cancel/failure leaving `target_dir` intact.
    pub staging: Option<PathBuf>,
    /// Whether queued follow-up games also stage beside `target_dir` and swap individually.
    pub rebuild_beside: bool,
    /// True when launched from YOUR GAME CONTENT, so CANCEL returns there with a notice.
    pub from_manage: bool,
    /// The player chose PLAY NOW (or CANCEL once the core was done): the tools are stopping, and
    /// a short run then records the finished core as complete with the optional work left for
    /// later ([`PrepQueue::deferring`]).
    pub play_now: bool,
    /// Fresh preparation runs the core with normal progress and cancellation. The menu
    /// takes any remaining games and optional work once this game's receipt is complete.
    pub core_first: bool,
    /// This computer finishes everything before the menus ([`super::pace::finishes_first`]).
    pub finish_first: bool,
    /// Games of [`PrepQueue::next`] that follow on this screen instead of being left to the menu.
    pub here: Vec<bfe_family::GameFamily>,
    /// This run only records the finished core as complete, the optional work left for later
    /// (`BFE_DEFER_EXTRAS`): the game starts when it ends.
    pub deferring: bool,
    /// When the tools last reported anything (a step, its progress or a line of output).
    pub heard: Option<std::time::Instant>,
    /// When the time left shown last counted down ([`judge_slow`]).
    pub shown_moved: Option<std::time::Instant>,
    /// The seconds from the start the first measured estimate promised the work would take.
    pub promised: Option<f64>,
    /// Whether the run is taking longer than it said, or has stopped reporting.
    pub slow: Slow,
    /// When COPY DETAILS last put the details on the clipboard: its button says COPIED a moment.
    pub copied: Option<std::time::Instant>,
    /// The finished core is recorded so that nothing loses it (`startup.rs` poll): the staging
    /// folder's [`bfe_desktop::reprepare::CORE_DONE_FILE`], or the optional work left for later.
    pub core_marked: bool,
}

/// What COPY DETAILS puts on the clipboard: the program, system and drive, where the preparation
/// stands, where its log is, and the log's last lines (nothing the log does not already hold).
pub fn preparation_details(snapshot: &PrepareSnapshot, queue: &PrepQueue, content: &Path, log: &Path) -> String {
    let view = progress_view_with(snapshot, 0., queue.running, queue.shown_left.map(|s| s.left), true, Some(&queue.book));
    let progress = view.progress.as_ref();
    let running: Vec<_> = snapshot.steps.iter().filter(|s| s.status == "running").map(|s| s.id.as_str()).collect();
    let mut lines = vec![
        "Battlefront Eternal preparation details".to_string(),
        bfe_desktop::prepare::run_header(content),
        format!(
            "{}: {} {}; core done: {}; state: {}",
            super::games::game_name(queue.running),
            progress.map_or("", |p| p.label.as_str()),
            progress.map_or("", |p| p.numbers.as_str()),
            if core_ready(snapshot) { "yes" } else { "no" },
            match queue.slow {
                Slow::No => "on time",
                Slow::Overrun => "taking longer than expected",
                Slow::Stalled => "no progress reported",
            },
        ),
        format!("Running: {}", if running.is_empty() { "nothing".to_string() } else { running.join(", ") }),
        format!("Log file: {}", log.display()),
        "Last lines of the log:".to_string(),
    ];
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let tail: Vec<_> = text.lines().rev().take(40).collect();
    lines.extend(tail.into_iter().rev().map(|line| line.chars().take(240).collect::<String>()));
    lines.join("\n")
}

/// Whether a preparation keeps its word ([`judge_slow`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Slow {
    #[default]
    No,
    /// Far past the time it promised, or the time left has not counted down for minutes.
    Overrun,
    /// No step has reported anything for [`STALL_SECONDS`].
    Stalled,
}

/// The seconds without any report from the tools that count as stopped. The longest silence
/// between two reports in real logs: 37 s (a 2005 preparation on Linux) and 110 s (a player's
/// 2004 preparation on Windows, preview 390); ten minutes is over five times the longest.
pub const STALL_SECONDS: f64 = 600.;
/// The time left shown may hold still this long before the screen says the work is taking longer.
pub const HELD_SECONDS: f64 = 300.;

/// Whether the running preparation keeps its word, from what it said and when it last reported:
/// stalled when nothing came for [`STALL_SECONDS`]; overrun when the elapsed time is half again
/// past the time first promised (and five minutes past it), or the time left shown has not counted
/// down for [`HELD_SECONDS`].
pub fn judge_slow(quiet: f64, elapsed: f64, promised: Option<f64>, held: f64, measured: bool) -> Slow {
    if quiet >= STALL_SECONDS {
        return Slow::Stalled;
    }
    let past_promise = promised.is_some_and(|promised| elapsed > promised * 1.5 && elapsed - promised > 300.);
    if past_promise || (measured && held >= HELD_SECONDS) {
        Slow::Overrun
    } else {
        Slow::No
    }
}

fn core_finished(snapshot: &PrepareSnapshot) -> bool {
    let mut core = snapshot.steps.iter().filter(|s| s.kind == "core").peekable();
    core.peek().is_some() && core.all(|s| matches!(s.status.as_str(), "done" | "left-out"))
}

impl PrepQueue {
    /// Once a fresh core finishes, let the tools write its receipt without cancelling
    /// and starting a second run. The 2004 catalog alone isn't the full plan yet.
    pub fn starting(&self, snapshot: &PrepareSnapshot) -> bool {
        self.play_now || self.deferring
            || (self.core_first && snapshot.steps.iter().any(|s| s.id.starts_with("map:")) && core_finished(snapshot))
    }
}

/// Whether the game can play now and optional work is still running.
pub fn core_ready(snapshot: &PrepareSnapshot) -> bool {
    snapshot.finished_at.is_none() && core_finished(snapshot) && snapshot.steps.iter().any(|s| {
        s.kind == "extra" && !matches!(s.status.as_str(), "done" | "failed" | "off" | "unavailable" | "left-out")
    })
}

/// Whether an earlier game of this first run is ready to play while this one prepares: PLAY NOW
/// opens it, and this one continues in the background in the menus (not for a re-preparation
/// beside the library, whose games YOUR GAME CONTENT runs).
pub fn earlier_game_ready(queue: &PrepQueue) -> bool {
    !queue.done.is_empty() && queue.staging.is_none() && !queue.rebuild_beside && !queue.from_manage
}

/// What the preparing screen's buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepAction {
    /// Start the game with what is ready; the optional work waits.
    PlayNow,
    Cancel,
    /// The preparation's details and the log's last lines to the clipboard.
    CopyDetails,
    /// The folder with prepare.log in the system's file browser.
    OpenLogs,
}

/// The preparing screen's buttons: PLAY NOW once the core is done, CANCEL, and the two that hand
/// us the log once the run is slow or stopped reporting.
pub fn preparing_actions(snapshot: &PrepareSnapshot, queue: &PrepQueue) -> Vec<(&'static str, PrepAction)> {
    if queue.starting(snapshot) {
        return Vec::new();
    }
    // Once the core is done there is nothing to cancel that would not throw it away: the one way
    // on is the game (Escape and CANCEL's key do the same), the optional work waiting.
    let mut actions = vec![if core_ready(snapshot) || earlier_game_ready(queue) {
        ("PLAY NOW", PrepAction::PlayNow)
    } else {
        ("CANCEL", PrepAction::Cancel)
    }];
    if queue.slow != Slow::No {
        let copied = queue.copied.is_some_and(|at| at.elapsed().as_secs_f64() < 3.);
        actions.push((if copied { "COPIED" } else { "COPY DETAILS" }, PrepAction::CopyDetails));
        actions.push(("OPEN LOG FOLDER", PrepAction::OpenLogs));
    }
    actions
}

/// The screen while PLAY NOW stops the optional work and records the core as complete.
pub fn starting_view(snapshot: &PrepareSnapshot, queue: &PrepQueue) -> SetupView {
    use super::games::game_name;
    SetupView {
        title: format!("STARTING {}", game_name(queue.running).to_uppercase()),
        detail: "Saving what is prepared. The game starts in a moment; the rest is added later.".into(),
        progress: Some(SetupProgress {
            fraction: queue.shown_fraction.max(snapshot.percent.min(0.999)),
            label: "SAVING".into(),
            numbers: String::new(),
            phases: [0; 7],
            show_phases: false,
            estimating: true,
        }),
        ..Default::default()
    }
}

/// The preparing screen once the core is done: the game plays, the optional work can wait.
pub const READY_DETAIL: &str = "The battlefields, armies and menus are prepared. Enhanced Sound is still being made: you hear the Classic Sound until it is done.";
/// The line under the progress once the core is done.
pub const READY_HELP: &str = "PLAY NOW starts the game now. What is left is finished later, and nothing prepared is lost.";
/// What to do when the run is slow or silent and the game can already play.
const READY_SLOW: &str = "PLAY NOW starts the game now with what is ready; the rest is finished later.";
/// What to do when the run is slow or silent before the game can play.
const STILL_WORKING: &str = "It keeps going. COPY DETAILS copies what this computer did, to send with a bug report.";

/// The preparing screen of a library that was whole before this version: why it is at work again.
pub const UPDATING_DETAIL: &str = "This version of Battlefront Eternal prepares some of the game's files anew. This happens once, now. The rest of your prepared files is kept, and nothing is changed in your game folder.";

/// Whether the library of `family` in the content folder `root` is recorded as whole.
pub fn recorded_complete(root: &Path, family: bfe_family::GameFamily) -> bool {
    let record = bfe_content::layout::family_dir(root, family).join(bfe_content::layout::prepare_state_file(family));
    std::fs::read_to_string(record)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|record| record["complete"] == true)
}

/// Whether the library of `family` in the content folder `root` is recorded as whole and as the
/// work of other tools than this program's (`tools`: their folder, or none for the versions this
/// build carries). Read when a preparation of it starts by itself: such a library is being
/// brought up to date for this version (the tools mark it unfinished as they begin, so a stopped
/// update reads as a stopped preparation afterwards, which it is). A whole library of these very
/// tools that a start works on has lost files instead: that is not an update.
pub fn whole_from_earlier_tools(root: &Path, family: bfe_family::GameFamily, tools: Option<&Path>) -> bool {
    if !recorded_complete(root, family) {
        return false;
    }
    match family {
        bfe_family::GameFamily::Swbf2 => {
            let record = bfe_content::layout::family_dir(root, family).join(bfe_content::layout::prepare_state_file(family));
            let recorded = std::fs::read_to_string(record).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            match (recorded, bfe_desktop::swbf2_tree::swbf2_tools(tools)) {
                (Some(record), Ok(now)) => record["swbf2Version"] != json!(now.generation),
                _ => false,
            }
        }
        bfe_family::GameFamily::Swbf1 => {
            let now = match tools {
                Some(dir) => bfe_content::prepare::read_content_version(dir),
                None => bfe_content::prepare::checkout_content_version(),
            };
            match (bfe_content::prepare::read_prepare_state(Some(root)), now) {
                (Some(made), Ok(now)) => {
                    made.version != Some(now.state)
                        || made.map_import_version != Some(now.maps)
                        || made.muzzle_version != Some(now.sides)
                        || made.common_version != Some(now.common)
                }
                _ => false,
            }
        }
    }
}

/// What the player can do while preparation runs, and what closing the window does.
pub const MEANWHILE: &str ="You can use your computer meanwhile. If you close this window, the work done so far is kept and preparation continues where it stopped the next time you start Battlefront Eternal.";

/// The preparing screen: [`progress_view`] with the game's name, the games before and after it,
/// the time left for all of them, and what the player can do meanwhile.
pub fn preparing_view(snapshot: &PrepareSnapshot, queue: &PrepQueue) -> SetupView {
    use super::games::game_name;
    if queue.starting(snapshot) {
        return starting_view(snapshot, queue);
    }
    let shown = queue.shown_left.map(|shown| shown.left);
    // The games after this one, at the pace this run shows this computer has.
    let pace = work(snapshot, queue.running, Some(&queue.book));
    let extra: f64 = if queue.core_first { 0. } else { queue.next.iter().map(|(_, _, seconds)| seconds * pace.calibration).sum() };
    let mut v = progress_view_with(snapshot, extra, queue.running, shown, true, Some(&queue.book));
    // A run past its word says so instead of a time it does not keep: the elapsed time and what is
    // happening, never "about 3 min left" an hour on.
    let slow_words = match queue.slow {
        Slow::No => None,
        Slow::Overrun => Some("taking longer than expected".to_string()),
        Slow::Stalled => Some(format!("no progress for {}", clock(STALL_SECONDS))),
    };
    if let (Some(words), Some(progress)) = (&slow_words, v.progress.as_mut()) {
        let mut parts: Vec<String> = progress
            .numbers
            .split(" \u{00b7} ")
            .filter(|part| !part.is_empty() && (part.ends_with('%') || part.ends_with(" elapsed")))
            .map(String::from)
            .collect();
        if !parts.iter().any(|part| part.ends_with(" elapsed")) && pace.elapsed >= 60. {
            parts.push(format!("{} elapsed", clock(pace.elapsed)));
        }
        parts.push(words.clone());
        progress.numbers = parts.join(" \u{00b7} ");
    }
    // How long first: the running game's row says it from the first second, the found screen's
    // estimate counting down until the tools have planned their steps, then the time left shown.
    let numbers = v.progress.as_ref().map(|p| p.numbers.clone()).unwrap_or_default();
    // The found screen's estimate only until the tools have planned; then the time kept on screen,
    // or the work's own time left once that reaches nothing.
    let early = (!pace.measured && shown.is_none() && queue.expected > 0.).then(|| (queue.expected - pace.elapsed).max(60.));
    let left = shown.or(pace.measured.then_some(pace.left)).or(early);
    let doing = if queue.updating { "Updating now" } else { "Preparing now" };
    let running_now = if let Some(words) = &slow_words {
        format!("{doing} \u{00b7} {words}")
    } else if numbers.contains("taking longer than expected") {
        format!("{doing} \u{00b7} taking longer than expected")
    } else {
        match left {
            Some(left) if left > 0. => format!("{doing} \u{00b7} {}", left_text(left)),
            // Everything planned is done but the tools have not said they finished.
            Some(_) => format!("{doing} \u{00b7} almost done"),
            None => doing.to_string(),
        }
    };
    if early.is_some() {
        if let Some(progress) = v.progress.as_mut() {
            progress.numbers = progress
                .numbers
                .split(" \u{00b7} ")
                .filter(|part| *part != "working out the time left")
                .collect::<Vec<_>>()
                .join(" \u{00b7} ");
        }
    }
    let fact = |family, value: String, status| SetupFact {
        name: game_name(family).to_uppercase(),
        value,
        monospace: false,
        status,
    };
    if let Some(progress) = v.progress.as_mut() {
        if progress.fraction < queue.shown_fraction && progress.fraction < 1. {
            progress.fraction = queue.shown_fraction;
            let percent = format!("{}%", (queue.shown_fraction * 100.).floor() as u32);
            progress.numbers = match progress.numbers.split_once(" \u{00b7} ") {
                Some((_, rest)) => format!("{percent} \u{00b7} {rest}"),
                None if progress.numbers.ends_with('%') => percent,
                None => progress.numbers.clone(),
            };
        }
    }
    v.actions = preparing_actions(snapshot, queue).into_iter().map(|(label, _)| label.to_string()).collect();
    let ready = core_ready(snapshot);
    v.help = if queue.staging.is_some() || queue.rebuild_beside {
        "You can use your computer meanwhile. Choose CANCEL at any time: your current library is untouched and stays playable.".into()
    } else {
        MEANWHILE.into()
    };
    if ready {
        v.help = READY_HELP.into();
    } else if earlier_game_ready(queue) {
        let ready_now = queue.done.iter().map(|f| game_name(*f)).collect::<Vec<_>>().join(" and ");
        v.help = format!(
            "{ready_now} is ready. PLAY NOW starts it; {} keeps preparing in the background while you are in the menus.",
            game_name(queue.running)
        );
    }
    let playable = ready || earlier_game_ready(queue);
    match queue.slow {
        Slow::No => {}
        Slow::Overrun => {
            v.help = format!(
                "This is taking longer than expected on this computer. {}",
                if playable { READY_SLOW } else { STILL_WORKING }
            );
        }
        Slow::Stalled => {
            v.help = format!(
                "Nothing has reported progress for {}. {}",
                clock(STALL_SECONDS),
                if playable { READY_SLOW } else { STILL_WORKING }
            );
        }
    }
    if queue.core_first {
        if let Some(progress) = v.progress.as_mut() {
            // Sound, textures and menu movies do not hold up this screen.
            progress.phases[4..].fill(PHASE_LATER);
            if !snapshot.enhanced_sound {
                progress.phases[4] = 3;
            }
        }
        v.title = caption(if queue.updating { UPDATING_TITLE } else { PREPARING_TITLE })
            .replace("{game}", &game_name(queue.running).to_uppercase());
        v.detail = if queue.updating {
            UPDATING_DETAIL.into()
        } else {
            let second = queue.next.iter().any(|(family, ..)| !queue.here.contains(family));
            [
                "The game opens as soon as the maps, armies and menus are ready.",
                still_to_come(second, snapshot.enhanced_sound),
                if snapshot.enhanced_sound { "You hear the Classic Sound until the Enhanced Sound is ready." } else { "Enhanced Sound is off." },
            ].map(caption).join(" ")
        };
        v.facts.push(fact(queue.running, running_now, ""));
        for (family, _, _) in &queue.next {
            let when = if queue.here.contains(family) { "Right after this one" } else { "Next, while you are in the menus" };
            v.facts.push(fact(*family, caption(when).into(), "busy"));
        }
        return v;
    }
    if !bfe_family::GameFamily::Swbf2.is_available() {
        v.facts.push(fact(queue.running, running_now, ""));
        if queue.sound_left_out {
            v.detail = if queue.sound_too_slow { super::sound_stage::LEFT_OUT_SLOW } else { super::sound_stage::LEFT_OUT }.into();
        }
        return v;
    }
    if !snapshot.playable {
        v.title = format!("PREPARING {}", game_name(queue.running).to_uppercase());
        v.detail = if snapshot.enhanced_sound {
            "Preparing the game's own files for this engine: maps, armies, sound and movies. This happens once. Nothing is changed in your game folder."
        } else {
            "Preparing the game's own files for this engine: maps, armies and movies. This happens once. Nothing is changed in your game folder. Enhanced Sound is off: you can add it later."
        }
        .into();
        if queue.updating {
            // Nothing stopped: the library was whole, and this version makes some of its files anew.
            v.title = format!("UPDATING {}", game_name(queue.running).to_uppercase());
            v.detail = UPDATING_DETAIL.into();
        } else if queue.resumed {
            v.detail = format!("Continuing where the last preparation stopped: the work done before is kept. {}", v.detail);
        }
    }
    if queue.sound_left_out {
        v.detail = if queue.sound_too_slow { super::sound_stage::LEFT_OUT_SLOW } else { super::sound_stage::LEFT_OUT }.into();
    }
    if ready {
        v.title = format!("{} IS READY TO PLAY", game_name(queue.running).to_uppercase());
        v.detail = if snapshot.enhanced_sound { READY_DETAIL } else { "The battlefields, armies and menus are prepared. Only optional work is left." }.into();
    }
    for family in &queue.done {
        v.facts.push(fact(*family, "Ready".into(), "good"));
    }
    v.facts.push(fact(queue.running, running_now, ""));
    // The running game's row is the bright one: how long it takes is asked first.
    for (family, _, seconds) in &queue.next {
        let after = if *seconds > 0. { format!("Next, about {}", clock(*seconds)) } else { "Next".into() };
        v.facts.push(fact(*family, after, "busy"));
    }
    v
}

/// How far a preparation is: the share of its expected work done, the seconds left, and the
/// steps running.
pub struct Work<'a> {
    pub fraction: f64,
    /// Seconds left: from the expected step times corrected by this computer's measured speed at
    /// first, then more and more from the time the work done so far took.
    pub left: f64,
    /// This computer's speed against the expected step times (1 until three steps are measured).
    pub calibration: f64,
    pub over: bool,
    pub known: bool,
    pub elapsed: f64,
    pub running: Vec<&'a bfe_desktop::prepare::PrepareStep>,
    /// A running step has taken longer than expected: its end cannot be foretold.
    pub overrun: bool,
    /// The estimate rests on this run's own pace: about a tenth of the work is done. Before that
    /// no time is shown (three measured steps were not enough: the first film showed "27 min"
    /// at 3 % for under 5).
    pub measured: bool,
}

/// [`Work`] of a preparation of `family` from its snapshot.
pub fn work<'a>(snapshot: &'a PrepareSnapshot, family: bfe_family::GameFamily, book: Option<&super::pace::PaceBook>) -> Work<'a> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0., |d| d.as_secs_f64() * 1000.);
    let running: Vec<_> = snapshot
        .steps
        .iter()
        .filter(|s| s.status == "running" && !bfe_desktop::prepare::IDLE_STATUSES.contains(&s.status.as_str()))
        .collect();
    let known = snapshot.steps.iter().any(|s| s.id.starts_with("map:"));
    let over = snapshot.finished_at.is_some();
    let empty = super::pace::PaceBook::default();
    let pace = super::pace::estimate(snapshot, family, book.unwrap_or(&empty), super::pace::computer(), now);
    let fraction = if over { 1. } else if known { pace.fraction.min(0.999) } else { 0. };
    let elapsed = snapshot.started_at.map_or(0., |since| ((now - since as f64) / 1000.).max(0.));
    let left = if over { 0. } else { pace.left };
    Work {
        fraction,
        left,
        calibration: pace.factor,
        over,
        known,
        elapsed,
        running,
        overrun: pace.overrun,
        measured: known,
    }
}

/// The time left as the preparing screen shows it ([`steady_left`]).
#[derive(Clone, Copy, Debug)]
pub struct ShownLeft {
    /// The seconds shown.
    pub left: f64,
    /// When they were shown.
    pub at: std::time::Instant,
}

/// The time left as shown: it counts down with the clock, eases to a lower estimate within
/// seconds, and holds still while a higher estimate stands: it never rises. `shown` is what was
/// shown last.
pub fn steady_left(shown: Option<ShownLeft>, raw: f64, now: std::time::Instant) -> ShownLeft {
    let Some(last) = shown else {
        return ShownLeft { left: raw, at: now };
    };
    let dt = now.saturating_duration_since(last.at).as_secs_f64();
    let predicted = (last.left - dt).max(0.);
    if raw < predicted {
        // Good news comes in within seconds, faster the further off the shown time is (two
        // seconds a second more than the clock, and a twentieth of the gap): one low swing of an
        // estimate moves it little, a shown time well above the work comes down in half a minute.
        let gap = predicted - raw;
        let left = predicted - (gap * (dt / 5.).min(1.)).min(dt * (2. + gap / 20.));
        return ShownLeft { left, at: now };
    }
    // Worse news stops the count instead of raising it: the shown time holds still until the
    // work catches up with it.
    ShownLeft { left: predicted + (raw - predicted).min(dt), at: now }
}

/// The shown time after a frame: steadied toward the estimate where there is one; where there is
/// none for a moment (the planned work all done, the tools not yet finished or planning more) a
/// time already shown counts down by itself, so it never starts over above where it was.
pub fn keep_shown(shown: Option<ShownLeft>, estimate: Option<f64>, now: std::time::Instant) -> Option<ShownLeft> {
    match (estimate, shown) {
        (Some(raw), previous) => Some(steady_left(previous, raw, now)),
        (None, Some(previous)) => {
            let counted = (previous.left - now.saturating_duration_since(previous.at).as_secs_f64()).max(0.);
            Some(steady_left(Some(previous), counted, now))
        }
        (None, None) => None,
    }
}

/// estimate(snapshot) and drawProgress from the client: duration-weighted
/// work, capped running fractions, batched armies/maps and the same clock text.
pub fn progress_view(snapshot: &PrepareSnapshot) -> SetupView {
    progress_view_with(snapshot, 0., bfe_family::GameFamily::Swbf1, None, false, None)
}

/// [`progress_view`] of a preparation of `family`, with `extra` expected seconds of work queued
/// after it.
fn progress_view_with(
    snapshot: &PrepareSnapshot,
    extra: f64,
    family: bfe_family::GameFamily,
    shown_left: Option<f64>,
    steady: bool,
    book: Option<&super::pace::PaceBook>,
) -> SetupView {
    // The bar with its named steps is the one progress display: no loading disk beside it
    // (`busy` stays false).
    let mut v = SetupView::default();
    v.title = if snapshot.playable {
        "BATTLEFIELDS READY \u{00b7} FINISHING UP"
    } else {
        "PREPARING YOUR BATTLEFRONT"
    }
    .into();
    v.detail = if snapshot.enhanced_sound {"Preparing maps, armies, sound and movies from your copy. This happens once."} else {"Preparing maps, armies and movies from your copy. This happens once. Enhanced Sound is off: you can add it later."}.into();
    if snapshot.playable {
        v.detail=if snapshot.enhanced_sound {"Every battlefield is in. Now the HUD, Enhanced Sound, textures and the menu movies."}else{"Every battlefield is in. Now the HUD, textures and the menu movies."}.into();
    }
    let Work { fraction, left, over, known, elapsed, running, overrun, measured, .. } = work(snapshot, family, book);
    // A run that ended with failed steps did not do all its work: the bar shows the share of the
    // steps that finished, never the full bar and "100%" a failure page used to show.
    let failed = snapshot.steps.iter().filter(|s| s.status == "failed").count();
    let fraction = if over && failed > 0 {
        let counted = snapshot.steps.iter().filter(|s| !IDLE_STEPS.contains(&s.status.as_str())).count();
        let done = snapshot.steps.iter().filter(|s| s.status == "done").count();
        (done as f64 / counted.max(1) as f64).min(0.99)
    } else {
        fraction
    };
    let left = shown_left.unwrap_or(left);
    // The preparing screen shows a time only once it rests on this run's pace.
    let estimating_time = steady && !measured;
    let current = snapshot
        .current_step
        .as_ref()
        .and_then(|key| running.iter().find(|s| &s.id == key));
    let label = current.map_or_else(
        || {
            if over {
                String::new()
            } else {
                "STARTING".into()
            }
        },
        |s| {
            format!(
                "{}{}",
                step_label(s).to_uppercase(),
                if running.len() > 1 {
                    format!("  +{} MORE", running.len() - 1)
                } else {
                    String::new()
                }
            )
        },
    );
    let mut numbers = vec![format!("{}%", (fraction * 100.).floor() as u32)];
    if elapsed >= 60. && !over && extra <= 0. {
        numbers.push(format!("{} elapsed", clock(elapsed)));
    }
    if estimating_time && !over {
        numbers.push("working out the time left".into());
    } else if overrun && left < 90. && !over {
        // Saying "under a minute" for minutes would be wrong: the step is named and said to be slow.
        numbers.push("taking longer than expected".into());
    } else if left > 0. && !over {
        numbers.push(left_text(left));
    }
    if extra > 0. && !over && !estimating_time {
        numbers.push(format!("about {} in all", clock(left + extra)));
    }
    let groups = [
        "catalog", "armies", "shell", "maps", "audio", "textures", "movies",
    ];
    let mut phases = [0; 7];
    for (i, group) in groups.iter().enumerate() {
        let matching: Vec<_> = snapshot
            .steps
            .iter()
            .filter(|s| phase(&s.id) == *group)
            .collect();
        if matching.iter().any(|s| s.status == "running") {
            phases[i] = 2;
        } else if matching.iter().any(|s| s.status == "failed") {
            // Not done: the phase a failure page must point at (it was lit like a finished one).
            phases[i] = PHASE_FAILED;
        } else if !matching.is_empty() && matching.iter().all(|s| s.status == "off") {
            phases[i] = 3;
        } else if !matching.is_empty() && matching.iter().all(|s| s.status == "unavailable") {
            phases[i] = 4;
        } else if !matching.is_empty()
            && matching.iter().all(|s| {
                ["done", "failed", "off", "unavailable", "left-out"].contains(&s.status.as_str())
            })
        {
            phases[i] = 1;
        }
    }
    let left_out_steps: Vec<_> = snapshot
        .steps
        .iter()
        .filter(|s| s.status == "left-out")
        .collect();
    if !left_out_steps.is_empty() {
        v.left_out_title = if left_out_steps.len() == 1 {
            "AN ADD-ON MAP WAS LEFT OUT".into()
        } else {
            format!("{} ADD-ON MAPS WERE LEFT OUT", left_out_steps.len())
        };
        for item in left_out_steps.iter().take(4) {
            let short = item.id.strip_prefix("map:").unwrap_or(&item.id);
            let mut text = if !item.label.is_empty() && item.label != short {
                format!("{} ({short})", item.label)
            } else {
                short.to_string()
            };
            if let Some(reason) = item.detail.as_deref().filter(|r| !r.is_empty()) {
                text.push_str(": ");
                text.push_str(reason);
            }
            v.left_out_items.push(text);
        }
        if left_out_steps.len() > 4 {
            v.left_out_items
                .push(format!("and {} more", left_out_steps.len() - 4));
        }
        v.left_out_help = "The original battlefields are unaffected.".into();
    }
    v.progress = Some(SetupProgress {
        fraction,
        label,
        numbers: if known {
            // joins with two spaces each side; the client's `white-space: nowrap`
            // collapses them, so the drawn text has one.
            numbers.join(" \u{00b7} ")
        } else {
            String::new()
        },
        phases,
        show_phases: true,
        estimating: !known && !over,
    });
    v
}
/// A step's name as the player reads it. The 2005 tools name a map, army or effects step by its
/// bare id; the kind of work goes in front of it then.
fn step_label(step: &bfe_desktop::prepare::PrepareStep) -> String {
    let (kind, id) = step.id.split_once(':').unwrap_or(("", step.id.as_str()));
    let bare = step.label.is_empty() || step.label == id || step.label == format!("{id} effects");
    match kind {
        "map" if bare => format!("Battlefield {id}"),
        "side" if bare => format!("Army {id}"),
        "effects" if bare => format!("Effects of {id}"),
        _ if step.label.is_empty() => step.id.clone(),
        _ => step.label.clone(),
    }
}
fn phase(key: &str) -> &str {
    if key.starts_with("side:") || key == "common" {
        "armies"
    } else if key.starts_with("map:") || key.starts_with("effects:") {
        "maps"
    } else if key.starts_with("audio:") || key == "sound:enhanced" {
        "audio"
    } else if key.starts_with("movies:") {
        "movies"
    } else if key == "catalog-update" {
        "catalog"
    } else if ["hud", "environment"].contains(&key) {
        "shell"
    } else {
        key
    }
}

const PREPARING_TITLE: &str = "PREPARING {game}";
const UPDATING_TITLE: &str = "UPDATING {game}";

/// What the menus still make after the core, and when.
fn still_to_come(second_game: bool, sound: bool) -> &'static str {
    match (second_game, sound) {
        (true, true) => "The second game, Enhanced Sound, textures and movies follow only while you are in the menus, and pause during battles.",
        (true, false) => "The second game, textures and movies follow only while you are in the menus, and pause during battles.",
        (false, true) => "Enhanced Sound, textures and movies follow only while you are in the menus, and pause during battles.",
        (false, false) => "Textures and movies follow only while you are in the menus, and pause during battles.",
    }
}

/// A time left in words: "about 12 min left", or "under a minute left" (never "about under a
/// minute").
pub fn left_text(seconds: f64) -> String {
    let time = clock(seconds);
    if time == "under a minute" { format!("{time} left") } else { format!("about {time} left") }
}

pub fn clock(seconds: f64) -> String {
    let minutes = (seconds / 60.).round() as u64;
    if minutes < 1 {
        "under a minute".into()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {:02} min", minutes / 60, minutes % 60)
    }
}

/// File import uses the existing archive verifier and commits only after the
/// final checksum. The window receives progress without blocking on disk I/O.
pub struct TransferWork {
    operation: TransferKind,
    /// The content folder in use when the transfer began (none on a first run).
    content: Option<PathBuf>,
    result: std::sync::mpsc::Receiver<Result<PathBuf, String>>,
    progress: std::sync::mpsc::Receiver<TransferProgress>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    current: TransferProgress,
    /// The phase the bytes move in now, when it began and the bytes done then: the pace the
    /// time left is read from.
    pace: Option<(String, Instant, u64)>,
}

/// One progress report from an archive transfer: the phase the client's `onProgress` names
/// ("Importing and verifying", "Restoring shared content", "Exporting content"), the file, the
/// game it is on and every game's share, and bytes done of total.
#[derive(Clone, Debug, Default)]
struct TransferProgress {
    phase: String,
    file: String,
    game: Option<bfe_family::GameFamily>,
    games: Vec<bfe_desktop::pack::GameProgress>,
    done: u64,
    total: u64,
}

/// The reporting callback the pack code takes; an `Err` cancels the transfer and is its error.
type Report<'a> = dyn FnMut(&bfe_desktop::pack::PackReport) -> Result<(), String> + 'a;

const CANCELLED: &str = "Copy cancelled. Nothing was changed.";

impl TransferWork {
    /// Imports `file`, a pack of one game or of both, into a new folder under the user data
    /// directory (`importContent`). A game the content in use has prepared and the pack does
    /// not hold comes along into the new folder.
    pub fn start_import(
        file: PathBuf,
        store: &AppSettingsStore,
        content: Option<PathBuf>,
    ) -> Self {
        let parent = store.paths.user_data.join("content-imports");
        let tools = super::games::tools_dir(store);
        let in_use = content.clone();
        Self::spawn(TransferKind::Import, content, move |report| {
            bfe_desktop::pack::import_pack_with_progress(
                &file,
                &parent,
                in_use.as_deref(),
                tools.as_deref(),
                report,
            )
            .map(|result| result.content_dir)
        })
    }

    /// Exports `games` of the content folder `content` to the archive `file`
    /// (`exportContent`): one game as the released archive, both as one pack.
    pub fn start_export(
        content: PathBuf,
        games: Vec<bfe_family::GameFamily>,
        file: PathBuf,
        store: &AppSettingsStore,
    ) -> Self {
        let in_use = Some(content.clone());
        let tools = super::games::tools_dir(store);
        Self::spawn(TransferKind::Export, in_use, move |report| {
            bfe_desktop::pack::export_pack_with_progress(&content, &games, &file, tools.as_deref(), report)
                .map(|result| result.archive_path)
        })
    }

    fn spawn(
        operation: TransferKind,
        content: Option<PathBuf>,
        run: impl FnOnce(&mut Report<'_>) -> Result<PathBuf, String> + Send + 'static,
    ) -> Self {
        let (tx, result) = std::sync::mpsc::channel();
        let (progress_tx, progress) = std::sync::mpsc::channel();
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancelled.clone();
        std::thread::spawn(move || {
            // The archive code calls back every chunk (64 KiB), so a cancel lands within a
            // chunk; the UI only needs a report about every 50 ms.
            let mut last_sent = std::time::Instant::now() - std::time::Duration::from_secs(1);
            let out = run(&mut |report| {
                if flag.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(CANCELLED.into());
                }
                if last_sent.elapsed() >= std::time::Duration::from_millis(50)
                    || report.done >= report.total
                {
                    last_sent = std::time::Instant::now();
                    let _ = progress_tx.send(TransferProgress {
                        phase: report.phase.into(),
                        file: report.file.into(),
                        game: Some(report.game),
                        games: report.games.to_vec(),
                        done: report.done,
                        total: report.total,
                    });
                }
                Ok(())
            });
            // A cancel that came too late to stop the work still leaves nothing behind.
            if flag.load(std::sync::atomic::Ordering::Acquire) {
                if let Ok(path) = &out {
                    remove_transferred(operation, path);
                }
            }
            let _ = tx.send(out);
        });
        Self {
            operation,
            content,
            result,
            progress,
            cancelled,
            current: TransferProgress::default(),
            pace: None,
        }
    }

    pub fn operation(&self) -> TransferKind {
        self.operation
    }

    /// The content folder in use when the transfer began.
    pub fn content(&self) -> Option<&Path> {
        self.content.as_deref()
    }
    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        while let Ok(progress) = self.progress.try_recv() {
            self.current = progress;
        }
        // The time left is read from the pace of the phase the bytes move in now.
        if self.pace.as_ref().is_none_or(|(phase, _, _)| *phase != self.current.phase) {
            self.pace = Some((self.current.phase.clone(), Instant::now(), self.current.done));
        }
        self.result.try_recv().ok().map(|result| {
            if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
                if let Ok(path) = result {
                    remove_transferred(self.operation, &path);
                }
                Err(CANCELLED.into())
            } else {
                result
            }
        })
    }
    /// The seconds the transfer still needs at the pace of its current phase, once that phase
    /// has run for three seconds.
    fn seconds_left(&self) -> Option<f64> {
        let progress = &self.current;
        let (_, since, at_start) = self.pace.as_ref()?;
        let seconds = since.elapsed().as_secs_f64();
        let moved = progress.done.saturating_sub(*at_start) as f64;
        (seconds >= 3. && moved > 0. && progress.total > progress.done)
            .then(|| (progress.total - progress.done) as f64 * seconds / moved)
    }

    /// The transfer view: the title, the phase and its game as the detail line (or
    /// "Starting…"), the file under it, a bar of bytes done over total, the phase beside a
    /// percentage and the time left, one row per game when there are several, CANCEL.
    pub fn view(&self) -> SetupView {
        let progress = &self.current;
        let phase = match (progress.phase.as_str(), progress.game) {
            ("", _) => "Starting…".to_string(),
            (phase, Some(game)) if phase != "Starting…" => format!("{phase}: {}", game.title()),
            (phase, _) => phase.to_string(),
        };
        let mut view = SetupView {
            title: match self.operation {
                TransferKind::Export => "SAVING YOUR PREPARED FILES",
                TransferKind::Import => "COPYING PREPARED FILES",
            }
            .into(),
            detail: phase.clone(),
            actions: vec!["CANCEL".into()],
            ..Default::default()
        };
        view.code = (!progress.file.is_empty()).then(|| progress.file.clone());
        let fraction = if progress.total > 0 {
            (progress.done as f64 / progress.total as f64).min(1.)
        } else {
            0.
        };
        view.progress = Some(SetupProgress {
            fraction,
            label: if progress.phase.is_empty() { String::new() } else { phase },
            numbers: if progress.total > 0 {
                let mut numbers = vec![format!("{}%", (fraction * 100.).floor() as u32)];
                if let Some(left) = self.seconds_left() {
                    numbers.push(left_text(left));
                }
                numbers.join(" \u{00b7} ")
            } else {
                String::new()
            },
            phases: [0; 7],
            show_phases: false,
            estimating: progress.total == 0,
        });
        // One row per game when there are several, as the preparing screen has them.
        if progress.games.len() > 1 {
            let current = progress.games.iter().position(|g| Some(g.family) == progress.game);
            for (index, game) in progress.games.iter().enumerate() {
                let finished = current.is_some_and(|at| index < at)
                    || (game.total > 0 && game.done >= game.total);
                let share = if game.total > 0 {
                    (game.done as f64 / game.total as f64 * 100.).floor() as u32
                } else {
                    0
                };
                let (value, status) = match (finished, Some(index) == current, self.operation) {
                    (true, _, TransferKind::Import) => ("Ready".to_string(), "good"),
                    (true, _, TransferKind::Export) if progress.phase == "Exporting content" => {
                        ("Saved".to_string(), "good")
                    }
                    (true, _, TransferKind::Export) => ("Checked".to_string(), "good"),
                    (false, true, TransferKind::Import) => (format!("Copying now \u{00b7} {share}%"), ""),
                    (false, true, TransferKind::Export) if progress.phase == "Exporting content" => {
                        (format!("Saving now \u{00b7} {share}%"), "")
                    }
                    (false, true, TransferKind::Export) => (format!("Checking now \u{00b7} {share}%"), ""),
                    (false, false, _) => ("Next".to_string(), "busy"),
                };
                let value = if game.kept { format!("{value}, kept from this computer") } else { value };
                view.facts.push(SetupFact {
                    name: game.family.title().to_uppercase(),
                    value,
                    monospace: false,
                    status,
                });
            }
        }
        view
    }
}
/// Removes what a cancelled transfer finished writing: the imported folder or the archive.
fn remove_transferred(operation: TransferKind, path: &Path) {
    let _ = match operation {
        TransferKind::Import => std::fs::remove_dir_all(path),
        TransferKind::Export => std::fs::remove_file(path),
    };
}

impl Drop for TransferWork {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The setup screen's ADD-ON MAPS line from the installation check's `addOns`
/// (each `{ name, folder, maps: [{ id, name }] }`): up to four add-ons by name,
/// then how many more, or "None".
fn add_ons_text(add_ons: &serde_json::Value) -> String {
    let Some(add_ons) = add_ons.as_array().filter(|a| !a.is_empty()) else {
        return "None".into();
    };
    let names: Vec<String> = add_ons.iter().take(4).map(add_on_name).collect();
    let more = if add_ons.len() > 4 {
        format!(" and {} more", add_ons.len() - 4)
    } else {
        String::new()
    };
    format!("{}{more}, included automatically", names.join(", "))
}

/// An add-on as a player knows it: the official one (Jabba's Palace, the
/// `tat3` map in `AddOn/Tat3`) by its name; any other by its maps' own names,
/// else its folder.
fn add_on_name(add_on: &serde_json::Value) -> String {
    let text = |v: &serde_json::Value| v.as_str().unwrap_or("").trim().to_string();
    let maps: Vec<&serde_json::Value> = add_on["maps"].as_array().map(|m| m.iter().collect()).unwrap_or_default();
    let official = [text(&add_on["name"]), text(&add_on["folder"])]
        .iter()
        .chain(maps.iter().map(|m| text(&m["id"])).collect::<Vec<_>>().iter())
        .any(|id| id.eq_ignore_ascii_case("tat3"));
    if official {
        return "Jabba's Palace".into();
    }
    let map_names: Vec<String> = maps.iter().map(|m| text(&m["name"])).filter(|n| !n.is_empty()).collect();
    if !map_names.is_empty() {
        return map_names.join(" / ");
    }
    [text(&add_on["folder"]), text(&add_on["name"])]
        .into_iter()
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| "an add-on".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn add_ons_are_listed_by_name_without_a_dash() {
        use serde_json::json;
        let jabba = json!([{ "name": "tat3", "folder": "Tat3", "maps": [{ "id": "tat3", "name": "TATOOINE: JABBA" }] }]);
        assert_eq!(super::add_ons_text(&jabba), "Jabba's Palace, included automatically");
        let community = json!([
            { "name": "abc", "folder": "ABC", "maps": [{ "id": "abc1", "name": "NEW MAP" }] },
            { "name": "xyz", "folder": "XYZ", "maps": [] }
        ]);
        assert_eq!(super::add_ons_text(&community), "NEW MAP, XYZ, included automatically");
        assert_eq!(super::add_ons_text(&json!([])), "None");
        assert!(!super::add_ons_text(&jabba).contains('\u{2014}'));
    }

    use super::*;
    use serde_json::json;

    fn copy(dir: &str) -> GameInstall {
        GameInstall {
            dir: dir.into(),
            family: bfe_family::GameFamily::Swbf1,
            source: "steam".into(),
            how: "in your Steam library".into(),
            chosen: false,
        }
    }

    /// A checked copy with a second install: the sound option, the other copy's
    /// button and the three actions, in the order prepare.js puts them in the client.
    fn ready() -> Setup {
        let mut setup = Setup::missing(false);
        setup.copies = vec![copy("/opt/example/one"), copy("/opt/example/two")];
        setup.check = Some(json!({"ok": true}));
        setup.cursor = 0;
        setup
    }

    #[test]
    fn found_in_words_each_source_like_the_page() {
        let mut install = copy("/opt/example/one");
        install.how = "your Steam library".into();
        assert_eq!(found_in(&install), "In your Steam library");
        install.source = "chosen".into();
        assert_eq!(found_in(&install), "The folder you chose");
        install.source = "folder".into();
        install.how = "a folder next to the game".into();
        assert_eq!(found_in(&install), "A folder next to the game");
    }

    #[test]
    fn the_time_left_counts_down_and_never_creeps_up() {
        let t = Instant::now();
        let at = |s: f64| t + std::time::Duration::from_secs_f64(s);
        // The estimate holds: the shown time follows the clock.
        let mut shown = steady_left(None, 300., at(0.));
        for second in 1..=10 {
            shown = steady_left(Some(shown), 300. - second as f64, at(second as f64));
        }
        assert!((shown.left - 290.).abs() < 0.01, "{}", shown.left);
        // The estimate leaps up by 200 s for five seconds: the shown time holds still.
        let mut spike = shown;
        for second in 11..=15 {
            spike = steady_left(Some(spike), 490., at(second as f64));
            assert!((spike.left - 290.).abs() < 0.01, "{}", spike.left);
        }
        let after = steady_left(Some(spike), 285. - 1., at(16.));
        assert!(after.left <= 290. && after.left >= 284., "{}", after.left);
        // An estimate that stands 200 s higher for half a minute is not shown: the shown time holds
        // still (it never rises) while the work catches up.
        let mut long = shown;
        for second in 11..=40 {
            let next = steady_left(Some(long), 500. - second as f64, at(second as f64));
            assert!(next.left <= long.left + 0.01, "{} after {}", next.left, long.left);
            long = next;
        }
        assert!((long.left - 290.).abs() < 0.01, "{}", long.left);
        // A little higher (a tenth) is never believed: the shown time holds.
        let mut little = shown;
        for second in 11..=60 {
            little = steady_left(Some(little), 319., at(second as f64));
            assert!(little.left <= 290. + 0.01, "{}", little.left);
        }
        // It drops by 200 s: the shown time follows within forty seconds, never below it.
        let mut value = ShownLeft { left: 290., at: at(10.) };
        for second in 11..=50 {
            value = steady_left(Some(value), 80., at(second as f64));
            assert!(value.left >= 80. - 0.01);
        }
        assert!((value.left - 80.).abs() < 1., "{}", value.left);
        // A dip of 20 s for three seconds moves it about ten seconds, not all the way.
        let mut dip = ShownLeft { left: 290., at: at(10.) };
        for second in 11..=13 {
            dip = steady_left(Some(dip), 290. - second as f64 - 20., at(second as f64));
        }
        assert!(dip.left > 270., "{}", dip.left);
    }

    #[test]
    fn adding_one_game_from_the_menu_names_that_game_alone() {
        let mut setup = Setup::missing(false);
        setup.two_games = true;
        setup.only = Some(bfe_family::GameFamily::Swbf2);
        setup.back = Some("/opt/example/content".into());
        let view = setup.view();
        assert_eq!(view.title, "BATTLEFRONT II (2005) NOT FOUND");
        assert!(!view.detail.contains("found neither"));
        assert_eq!(view.actions.last().map(String::as_str), Some("BACK TO MENU"));
        // Escape takes that step back; a first start has none to take.
        assert_eq!(setup.escape_action(), Some(view.actions.len() - 1));
        assert_eq!(Setup::missing(false).escape_action(), None);
    }

    #[test]
    fn a_moment_without_an_estimate_does_not_start_the_shown_time_over() {
        let t = Instant::now();
        let at = |s: f64| t + std::time::Duration::from_secs_f64(s);
        let shown = keep_shown(None, Some(22.), at(0.));
        // The planned work is all done for a moment: the shown time counts down by itself.
        let gap = keep_shown(shown, None, at(5.));
        assert!((gap.unwrap().left - 17.).abs() < 0.01, "{:?}", gap);
        // Then an estimate of 32 s: the shown time holds, it does not start over at 32.
        let after = keep_shown(gap, Some(32.), at(6.));
        assert!(after.unwrap().left <= 17. + 0.01, "{:?}", after);
        // Nothing shown yet and no estimate: nothing to show.
        assert!(keep_shown(None, None, at(0.)).is_none());
    }

    #[test]
    fn the_running_game_says_its_time_left_from_the_first_second() {
        let snapshot = bfe_desktop::prepare::create_snapshot();
        let queue = PrepQueue { expected: 17. * 60., ..Default::default() };
        let row = |view: &SetupView| view.facts.iter().find(|f| f.value.starts_with("Preparing now")).map(|f| f.value.clone()).unwrap_or_default();
        // Before the tools have planned: the found screen's estimate, and no "working out" line.
        let view = preparing_view(&snapshot, &queue);
        assert_eq!(row(&view), "Preparing now \u{00b7} about 17 min left");
        assert!(!view.progress.as_ref().is_some_and(|p| p.numbers.contains("working out")), "{:?}", view.progress.as_ref().map(|p| &p.numbers));
        // Then the time left the screen keeps.
        let t = Instant::now();
        let queue = PrepQueue { expected: 17. * 60., shown_left: Some(steady_left(None, 9. * 60., t)), ..Default::default() };
        assert_eq!(row(&preparing_view(&snapshot, &queue)), "Preparing now \u{00b7} about 9 min left");
        assert_eq!(left_text(20.), "under a minute left");
        assert_eq!(left_text(125.), "about 2 min left");
        // Every planned step done, the tools not yet finished: no estimate from the found screen.
        let mut done = bfe_desktop::prepare::create_snapshot();
        done.steps = vec![bfe_desktop::prepare::PrepareStep {
            id: "map:tat2".into(),
            kind: "core".into(),
            label: "tat2".into(),
            status: "done".into(),
            detail: None,
            cached: false,
            seconds: Some(300.),
            started_at: Some(0),
            progress: Some(1.),
            size: None,
        }];
        let queue = PrepQueue { expected: 17. * 60., ..Default::default() };
        assert_eq!(row(&preparing_view(&done, &queue)), "Preparing now \u{00b7} almost done");
    }

    /// A whole library at work again because of this version: the screen calls it an update, not
    /// a preparation that stopped, and says no time until the tools have planned what is left
    /// (the page read "continuing where the last preparation stopped" and "about 32 min left"
    /// for an update of four minutes).
    #[test]
    fn an_update_is_called_one_and_is_not_given_a_whole_preparations_time() {
        if !bfe_family::GameFamily::Swbf2.is_available() {
            return;
        }
        let snapshot = bfe_desktop::prepare::create_snapshot();
        let row = |view: &SetupView| view.facts.iter().find(|f| f.value.contains(" now")).map(|f| f.value.clone()).unwrap_or_default();
        let updating = PrepQueue { running: bfe_family::GameFamily::Swbf2, resumed: true, updating: true, ..Default::default() };
        let view = preparing_view(&snapshot, &updating);
        assert_eq!(view.title, "UPDATING BATTLEFRONT II (2005)");
        assert_eq!(view.detail, UPDATING_DETAIL);
        assert!(!view.detail.contains("stopped"), "{}", view.detail);
        assert_eq!(row(&view), "Updating now");
        assert!(view.progress.as_ref().is_some_and(|p| p.estimating && !p.numbers.contains("left")), "{:?}", view.progress.as_ref().map(|p| &p.numbers));
        // A preparation that did stop still says so.
        let stopped = PrepQueue { running: bfe_family::GameFamily::Swbf2, resumed: true, ..Default::default() };
        let view = preparing_view(&snapshot, &stopped);
        assert_eq!(view.title, "PREPARING BATTLEFRONT II (2005)");
        assert!(view.detail.starts_with("Continuing where the last preparation stopped"), "{}", view.detail);
    }

    /// The failure page pointed at nothing: the phase of the failed step was lit like a finished
    /// one and the bar stood at 100%. And it says to see the log: it now has the way to it.
    #[test]
    fn a_failed_steps_phase_is_marked_the_bar_is_not_full_and_the_log_can_be_opened() {
        let mut snapshot = bfe_desktop::prepare::create_snapshot();
        let step = |id: &str, status: &str| bfe_desktop::prepare::PrepareStep {
            id: id.into(),
            kind: "core".into(),
            label: id.into(),
            status: status.into(),
            detail: None,
            cached: false,
            seconds: Some(1.),
            started_at: Some(0),
            progress: None,
            size: None,
        };
        snapshot.steps = vec![step("map:tat2", "done"), step("side:all", "done"), step("shell", "done"), step("common", "failed")];
        snapshot.finished_at = Some(10);
        snapshot.status = "failed".into();
        let progress = progress_view(&snapshot).progress.unwrap();
        // GALAXY, ARMIES (the armies and the shared step), INTERFACE, BATTLEFIELDS.
        assert_eq!(progress.phases[1], PHASE_FAILED, "{:?}", progress.phases);
        assert_eq!((progress.phases[2], progress.phases[3]), (1, 1), "{:?}", progress.phases);
        assert!(progress.fraction < 1., "{}", progress.fraction);
        assert!(progress.numbers.starts_with("75%"), "{}", progress.numbers);
        // A run that ended well still shows the whole bar.
        snapshot.steps[3].status = "done".into();
        assert_eq!(progress_view(&snapshot).progress.unwrap().fraction, 1.);

        let page = Setup::failure("It stopped.".into(), None, Vec::new());
        assert!(page.actions().iter().any(|(label, action)| label == "OPEN LOG FOLDER" && matches!(action, Action::OpenLogs)));
    }

    /// Text looked up after a name or a number went in never matches: these are looked up whole.
    #[test]
    fn the_first_starts_sentences_are_in_both_other_languages() {
        let tables = [include_str!("catalogue-fr.json"), include_str!("catalogue-de.json")]
            .map(|text| serde_json::from_str::<Value>(text).unwrap());
        let mut said = vec![UPDATING_TITLE, PREPARING_TITLE, super::super::sound_stage::LEFT_OUT, super::super::sound_stage::LEFT_OUT_SLOW];
        said.extend([(true, true), (true, false), (false, true), (false, false)].map(|(second, sound)| still_to_come(second, sound)));
        let mut setup = Setup::missing(false);
        for (first, sound, resume) in [(true, true, false), (false, true, false), (false, false, false), (false, true, true)] {
            (setup.finish_first, setup.enhanced_sound, setup.resume) = (first, sound, resume);
            let words = setup.sound_option(0).description;
            assert!(tables.iter().all(|table| table[&words].is_string()), "{words}");
            for sentence in setup.first_words(true).split_inclusive(". ") {
                let sentence = sentence.trim();
                assert!(tables.iter().all(|table| table.as_object().unwrap().keys().any(|key| key.contains(sentence))), "{sentence}");
            }
        }
        assert!(said.iter().all(|words| tables.iter().all(|table| table[*words].is_string())), "{said:?}");
    }

    #[test]
    fn the_first_page_names_what_follows_and_promises_no_time() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let mut setup = Setup::missing(false);
        setup.finish_first = false;
        setup.two_games = true;
        setup.copies = vec![copy("one")];
        let mut second = copy("two");
        second.family = Swbf2;
        setup.copies2 = vec![second];
        let report = json!({"ok":true, "counts":{"sides":8, "maps":16, "sublevels":30}, "workers":4});
        setup.check = Some(report.clone());
        setup.check2 = Some(report.clone());
        let first = setup.expected_seconds(Swbf1);
        let view = setup.view();
        assert!(first > 0. && !view.detail.contains(" min") && !view.detail.contains("cores"), "{}", view.detail);
        assert!(view.detail.contains(still_to_come(true, true)), "{}", view.detail);
        assert!(view.sound.unwrap().description.contains("paused during battles"));
        for family in [Swbf1, Swbf2] {
            setup.enhanced_sound = true;
            let core = setup.expected_seconds(family);
            assert!(core > 0. && core < plan_seconds(family, &report, true, &setup.book));
            setup.enhanced_sound = false;
            assert_eq!(setup.expected_seconds(family), core);
            assert!(!setup.view().sound.unwrap().checked);
        }
        // A small computer finishes everything first: nothing about the menus.
        setup.finish_first = true;
        setup.enhanced_sound = true;
        let view = setup.view();
        assert!(view.detail.contains("PLAY NOW") && !view.detail.contains(" min"), "{}", view.detail);
        assert!(!view.detail.contains("in the menus") && !view.sound.unwrap().description.contains("in the menus"));
    }

    #[test]
    fn a_library_is_whole_when_its_record_says_complete() {
        let root = std::env::temp_dir().join(format!("bfe-recorded-complete-{}", std::process::id()));
        for family in [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2] {
            let tree = bfe_content::layout::family_dir(&root, family);
            std::fs::create_dir_all(&tree).unwrap();
            let record = tree.join(bfe_content::layout::prepare_state_file(family));
            assert!(!recorded_complete(&root, family), "no record");
            for (text, whole) in [(r#"{"complete":true,"done":["common"]}"#, true), (r#"{"complete":false}"#, false), (r#"{"done":["common"]}"#, false), ("not a record", false)] {
                std::fs::write(&record, text).unwrap();
                assert_eq!(recorded_complete(&root, family), whole, "{text}");
            }
        }
        // Whole and the work of earlier tools: a start that prepares it again updates it. Whole
        // and of these tools (it has lost files), or not whole (it was stopped): no update.
        let record_of = |family| bfe_content::layout::family_dir(&root, family).join(bfe_content::layout::prepare_state_file(family));
        let now = bfe_desktop::swbf2_tree::swbf2_tools(None).unwrap().generation;
        for (generation, complete, update) in [(now - 1, true, true), (now, true, false), (now - 1, false, false)] {
            std::fs::write(record_of(bfe_family::GameFamily::Swbf2), json!({"complete": complete, "swbf2Version": generation}).to_string()).unwrap();
            assert_eq!(whole_from_earlier_tools(&root, bfe_family::GameFamily::Swbf2, None), update, "generation {generation}, complete {complete}");
        }
        let version = bfe_content::prepare::checkout_content_version().unwrap();
        let made = |maps: u32| json!({"complete": true, "version": version.state, "mapImportVersion": maps, "muzzleVersion": version.sides, "commonVersion": version.common}).to_string();
        std::fs::write(record_of(bfe_family::GameFamily::Swbf1), made(version.maps)).unwrap();
        assert!(!whole_from_earlier_tools(&root, bfe_family::GameFamily::Swbf1, None));
        std::fs::write(record_of(bfe_family::GameFamily::Swbf1), made(version.maps - 1)).unwrap();
        assert!(whole_from_earlier_tools(&root, bfe_family::GameFamily::Swbf1, None));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_game_added_or_continued_beside_a_ready_one_calls_that_one_ready() {
        let mut copy2 = copy("/opt/example/two");
        copy2.family = bfe_family::GameFamily::Swbf2;
        let mut setup = Setup::missing(false);
        setup.two_games = true;
        setup.copies2 = vec![copy2];
        setup.check2 = Some(json!({"ok": true}));
        setup.only = Some(bfe_family::GameFamily::Swbf2);
        setup.resume = true;
        let view = setup.view();
        assert!(!view.detail.contains("not found"), "{}", view.detail);
        assert!(view.detail.contains("continues now where it stopped"), "{}", view.detail);
        let row = view.facts.iter().find(|f| f.name == "BATTLEFRONT (2004)").map(|f| f.value.clone());
        assert_eq!(row.as_deref(), Some("Ready"));
        // A whole preparation's time is not the time of what is left of one.
        assert!(!view.detail.contains("takes about"), "{}", view.detail);
        // Without a game being added, a game that is not there is said so.
        setup.only = None;
        assert!(setup.view().detail.contains("Battlefront (2004) not found"));
        // The same start on a library that was whole: this version updates it, nothing stopped.
        setup.whole = vec![bfe_family::GameFamily::Swbf2];
        let detail = setup.view().detail;
        assert!(detail.contains("prepares some of the game's files anew") && !detail.contains("stopped") && !detail.contains("takes about"), "{detail}");
    }

    #[test]
    fn a_missing_game_names_what_is_needed_and_every_way_on() {
        let mut setup = Setup::missing(false);
        setup.two_games = true;
        let view = setup.view();
        assert_eq!(view.title, "NO BATTLEFRONT GAME FOUND");
        assert!(view.detail.contains("Battlefront (2004)") && view.detail.contains("Battlefront II (2005)"));
        assert_eq!(view.actions, ["CHOOSE GAME FOLDER", "COPY FROM ANOTHER COMPUTER", "SEARCH AGAIN", "STEAM STORE", "GOG STORE"]);
        setup.two_games = false;
        assert_eq!(setup.view().detail, MISSING_DETAIL);
        assert_eq!(Setup::missing(true).view().detail, OUTDATED_DETAIL);
    }

    fn notice(failed: bool, operation: TransferKind, content: Option<&str>) -> Setup {
        let mut setup = Setup::missing(false);
        setup.message = Some("message".into());
        setup.transfer = Some(TransferEnd {
            failed,
            operation,
            file: Some("/opt/example/out.bfepack".into()),
            content: content.map(PathBuf::from),
        });
        setup
    }

    #[test]
    fn a_finished_transfer_names_itself_and_offers_the_menus_actions() {
        // `transfer-done`: the title by operation, the file under the message,
        // MAIN MENU first when there is content, and no folder choice then.
        let done = notice(false, TransferKind::Export, Some("/opt/example/content"));
        let view = done.view();
        assert_eq!(view.title, "PREPARED FILES SAVED");
        assert_eq!(view.code.as_deref(), Some("/opt/example/out.bfepack"));
        assert!(!view.error);
        assert_eq!(view.actions, ["MAIN MENU", "COPY FROM ANOTHER COMPUTER"]);
        assert_eq!(notice(false, TransferKind::Import, Some("/x")).view().title, "READY FOR BATTLE");
        // `transfer-error`: a plain title, and without content a way to choose a folder.
        let stopped = notice(true, TransferKind::Import, None).view();
        assert_eq!(stopped.title, "COPY STOPPED");
        assert!(!stopped.error);
        assert_eq!(stopped.actions, ["COPY FROM ANOTHER COMPUTER", "CHOOSE GAME FOLDER"]);
    }

    #[test]
    fn nothing_is_focused_until_the_first_tab_takes_the_first_item() {
        let mut setup = ready();
        assert_eq!(setup.focus, None);
        setup.move_focus(false);
        let actions = setup.actions();
        assert!(matches!(actions[setup.focus.unwrap()].1, Action::Sound));
        // The sound option is outside the lit button group: the state's own choice stays lit.
        assert_eq!(setup.cursor, setup.primary_action());
    }

    #[test]
    fn tab_walks_sound_then_copies_then_the_actions_and_wraps() {
        let mut setup = ready();
        let mut seen = Vec::new();
        // A build that plays both games also offers SHOW FOLDERS last.
        let mut expected = vec!["sound", "copy", "prepare", "choose", "import"];
        if setup.two_games {
            expected.push("other");
        }
        expected.push("sound");
        for _ in 0..expected.len() {
            setup.move_focus(false);
            seen.push(setup.actions()[setup.focus.unwrap()].1);
        }
        let names: Vec<_> = seen
            .iter()
            .map(|a| match a {
                Action::Sound => "sound",
                Action::Pick(_) => "copy",
                Action::Prepare => "prepare",
                Action::Choose => "choose",
                Action::Import => "import",
                _ => "other",
            })
            .collect();
        assert_eq!(names, expected);
    }

    #[test]
    fn shift_tab_from_nothing_takes_the_last_item_and_lights_it() {
        let mut setup = ready();
        setup.move_focus(true);
        // A build that plays both games ends on SHOW FOLDERS, outside the button group:
        // one more Shift+Tab reaches the last button.
        if setup.two_games {
            assert!(matches!(setup.actions()[setup.focus.unwrap()].1, Action::Details));
            setup.move_focus(true);
        }
        let focus = setup.focus.unwrap();
        assert!(matches!(setup.actions()[focus].1, Action::Import));
        assert_eq!(setup.cursor, focus);
    }

    #[test]
    fn export_with_both_games_prepared_asks_which_and_escape_goes_back() {
        let mut setup = Setup::missing(false);
        setup.export_games = Some("/opt/example/content".into());
        setup.back = setup.export_games.clone();
        let view = setup.view();
        assert_eq!(view.title, "SAVE YOUR PREPARED FILES");
        assert_eq!(
            view.actions,
            ["BOTH GAMES", "BATTLEFRONT (2004) ONLY", "BATTLEFRONT II (2005) ONLY", "BACK TO MENU"]
        );
        assert!(matches!(setup.actions()[0].1, Action::Export(None)));
        assert!(matches!(
            setup.actions()[2].1,
            Action::Export(Some(bfe_family::GameFamily::Swbf2))
        ));
        assert_eq!(setup.primary_action(), 0);
        assert_eq!(setup.escape_action(), Some(3));
        assert!(!view.detail.contains('\u{2014}'));
    }

    #[test]
    fn a_transfer_of_two_games_names_the_game_and_shows_a_row_for_each() {
        use bfe_desktop::pack::{GameProgress, PackReport};
        use bfe_family::GameFamily;
        let games = vec![
            GameProgress { family: GameFamily::Swbf2, done: 50, total: 100, kept: false },
            GameProgress { family: GameFamily::Swbf1, done: 0, total: 10, kept: true },
        ];
        let mut work = TransferWork::spawn(TransferKind::Import, None, move |report| {
            report(&PackReport {
                phase: "Importing and verifying",
                file: "maps/zm1/map.json",
                game: GameFamily::Swbf2,
                games: &games,
                done: 50,
                total: 110,
            })?;
            Ok(PathBuf::from("/nowhere"))
        });
        finish(&mut work);
        let view = work.view();
        assert_eq!(view.detail, "Importing and verifying: Battlefront II (2005)");
        assert_eq!(view.code.as_deref(), Some("maps/zm1/map.json"));
        let rows: Vec<(String, String)> =
            view.facts.iter().map(|f| (f.name.clone(), f.value.clone())).collect();
        assert_eq!(
            rows,
            [
                ("BATTLEFRONT II (2005)".to_string(), "Copying now \u{00b7} 50%".to_string()),
                ("BATTLEFRONT (2004)".to_string(), "Next, kept from this computer".to_string()),
            ]
        );
        assert_eq!(view.progress.unwrap().numbers, "45%");

        // An export checks every game before it saves: the rows say which it is doing.
        let games = vec![
            GameProgress { family: GameFamily::Swbf1, done: 10, total: 10, kept: false },
            GameProgress { family: GameFamily::Swbf2, done: 1, total: 10, kept: false },
        ];
        let mut work = TransferWork::spawn(TransferKind::Export, None, move |report| {
            report(&PackReport {
                phase: "Checking content",
                file: "",
                game: GameFamily::Swbf2,
                games: &games,
                done: 11,
                total: 20,
            })?;
            Ok(PathBuf::from("/nowhere"))
        });
        finish(&mut work);
        let values: Vec<String> = work.view().facts.iter().map(|f| f.value.clone()).collect();
        assert_eq!(values, ["Checked", "Checking now \u{00b7} 10%"]);
    }

    /// Polls `work` to its end, then once more: a poll reads the reports and then the result, and a
    /// transfer that ends between the two leaves its last report for the next poll.
    fn finish(work: &mut TransferWork) {
        while work.poll().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let _ = work.poll();
    }

    #[test]
    fn failure_message_reads_prepare_receipt_through_family_dir() {
        let root = std::env::temp_dir().join(format!(
            "bfe-first-run-failmsg-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let bf2_dir = bfe_content::layout::family_dir(&root, bfe_family::GameFamily::Swbf2);
        std::fs::create_dir_all(&bf2_dir).unwrap();

        std::fs::write(
            root.join(".prepare.json"),
            r#"{"failures":[{"key":"map:qq7","label":"Made-up map","reason":"bad lvl"}]}"#,
        )
        .unwrap();
        std::fs::write(
            bf2_dir.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE),
            r#"{"skipped":["textures"]}"#,
        )
        .unwrap();

        let snap = bfe_desktop::prepare::create_snapshot();
        let msg1 = failure_message_for(&root, bfe_family::GameFamily::Swbf1, &snap);
        assert!(msg1.contains("Made-up map (map:qq7): bad lvl"), "{msg1}");
        let msg2 = failure_message_for(&root, bfe_family::GameFamily::Swbf2, &snap);
        assert!(msg2.contains("missing (textures)"), "{msg2}");
        // Tools that say no cause: both possibilities, and how to repair a copy.
        assert!(msg1.contains("either a fault in Battlefront Eternal") && msg1.contains(REPAIR), "{msg1}");

        // A 2005 receipt's failure (`id`, `error`) is named with its reason, never as "label ()".
        let receipt = |failures: &str| {
            std::fs::write(
                bf2_dir.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE),
                format!(r#"{{"failures":{failures}}}"#),
            )
            .unwrap();
            failure_message_for(&root, bfe_family::GameFamily::Swbf2, &snap)
        };
        // What preview 417 recorded for the player whose valid copy was blamed, with the cause the
        // tools now give: the reason is shown and nobody is sent to verify game files.
        let ours = receipt(r#"[{"id":"common","label":"Shared animations, loading screens and HUD","cause":"program",
            "error":"The loading screen or the battle interface: output path escapes the family root: common/shell/load/dea1/86/dea_1.png"}]"#);
        assert!(ours.contains("Shared animations, loading screens and HUD (common): The loading screen or the battle interface: output path escapes"), "{ours}");
        assert!(!ours.contains("()") && !ours.contains("from your copy"), "{ours}");
        assert!(ours.contains("a fault in Battlefront Eternal, not in your copy of the game"), "{ours}");
        assert!(!ours.contains("Verify integrity") && !ours.contains("damaged"), "{ours}");
        // A file of the game that is missing or cut: the copy, and how to repair it.
        let theirs = receipt(r#"[{"id":"side:rep","label":"rep","error":"GameData/data/_lvl_pc/side/rep.lvl: No such file or directory","cause":"copy"}]"#);
        assert!(theirs.starts_with("These parts of the game could not be prepared from your copy:\nrep (side:rep): GameData"), "{theirs}");
        assert!(theirs.contains("Repair the copy") && theirs.contains(REPAIR), "{theirs}");
        // The drive or another program: neither the copy nor a report.
        let computer = receipt(r#"[{"id":"effects:end1","label":"end1 effects","error":"no room on the drive","cause":"computer"}]"#);
        assert!(computer.contains("end1 effects (effects:end1): no room on the drive"), "{computer}");
        assert!(computer.contains("free space") && computer.contains("Your copy of the game is not the cause"), "{computer}");
        assert!(!computer.contains("Verify integrity"), "{computer}");
        // One failure of the copy among others decides: repairing it comes before a report.
        let mixed = receipt(r#"[{"id":"common","label":"Shared","error":"x","cause":"program"},{"id":"side:rep","label":"rep","error":"y","cause":"copy"}]"#);
        assert!(mixed.contains(REPAIR), "{mixed}");
        let conflict = receipt(r#"[{"id":"side:weave","cause":"conflict","file":"sides/weave/actors/extra.bin"},
            {"id":"map:loom","cause":"conflict","file":"../elsewhere"}]"#);
        assert!(conflict.contains(&bf2_dir.display().to_string()) && conflict.contains("sides/weave/actors/extra.bin"));
        assert!(conflict.contains("Move the listed files") && conflict.contains("TRY AGAIN"));
        assert!(!conflict.contains("elsewhere") && !conflict.contains(REPAIR));
        let several = receipt(r#"[{"id":"side:weave","cause":"conflict","file":"sides/weave/a.bin"},
            {"id":"side:weave","cause":"conflict","file":"sides/weave/b.bin"},
            {"id":"side:weave","cause":"conflict","file":"sides/weave/c.bin"},
            {"id":"map:loom","cause":"conflict","file":"audio/streams"},
            {"id":"map:spool","cause":"conflict","file":"audio/streams"},
            {"id":"map:loom","cause":"computer","error":"drive full"},
            {"id":"common","cause":"copy","error":"file missing"}]"#);
        assert!(several.contains("sides/weave/c.bin") && several.contains("and 1 more"), "{several}");
        assert!(several.contains("SHOW DETAILS") && several.contains("prepare.log"), "{several}");
        assert!(several.contains("drive full") && several.contains("free space"), "{several}");
        assert!(several.contains("file missing") && several.contains(REPAIR), "{several}");
        // A failure with no label (the game's list of battles) is still named.
        let bare = receipt(r#"[{"id":"missions","error":"mission.lvl: unexpected end"}]"#);
        assert!(bare.contains("\nmissions: mission.lvl: unexpected end\n"), "{bare}");
        assert!(receipt(r#"[{"error":"it stopped"}]"#).contains("\nGame data: it stopped\n"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_dead_ends_in_stopped_outdated_unavailable_and_preparing_states() {
        use bfe_desktop::discover::GameInstall;
        use bfe_family::GameFamily;
        use serde_json::json;

        // 1. Space shortfall before start with existing library keeps GAME CONTENT + BACK TO MENU + numbers.
        let mut space = Setup::stopped_with(
            StopKind::Space {
                game: GameFamily::Swbf2,
                needed: Some(5.5 * 1024. * 1024. * 1024.),
                free: Some(2.1 * 1024. * 1024. * 1024.),
                folder: PathBuf::from("/fake/game-data"),
                started: false,
            },
            Vec::new(),
        );
        space.back = Some(PathBuf::from("/fake/game-data"));
        let space_actions: Vec<Action> = space.actions().into_iter().map(|(_, a)| a).collect();
        assert!(space_actions.contains(&Action::Retry));
        assert!(space_actions.contains(&Action::ManageContent));
        assert!(space_actions.contains(&Action::MainMenu));
        let space_view = space.view();
        assert!(space_view.detail.contains("5.5 GB"), "{}", space_view.detail);
        assert!(space_view.detail.contains("2.1 GB"), "{}", space_view.detail);

        // 2. Read-only folder keeps TRY AGAIN, GAME CONTENT, BACK TO MENU.
        let mut ro = Setup::stopped_with(
            StopKind::ReadOnly { folder: PathBuf::from("/fake/ro") },
            vec!["permission denied".into()],
        );
        ro.back = Some(PathBuf::from("/fake/ro"));
        let ro_actions: Vec<Action> = ro.actions().into_iter().map(|(_, a)| a).collect();
        assert!(ro_actions.contains(&Action::Retry));
        assert!(ro_actions.contains(&Action::ManageContent));
        assert!(ro_actions.contains(&Action::MainMenu));

        // 3. Partial (one game ready, other failed) keeps PLAY, TRY AGAIN, GAME CONTENT.
        let partial = Setup::stopped_with(
            StopKind::Partial {
                ready: GameFamily::Swbf1,
                failed: GameFamily::Swbf2,
            },
            vec!["map:zq1 failed".into()],
        );
        let partial_actions: Vec<Action> = partial.actions().into_iter().map(|(_, a)| a).collect();
        assert!(partial_actions.contains(&Action::Retry));
        assert!(partial_actions.contains(&Action::MainMenu));
        assert!(partial_actions.contains(&Action::ManageContent));
        assert!(partial_actions.contains(&Action::OpenLogs));
        assert!(partial_actions.contains(&Action::Details));

        // 4. General failure with existing library offers TRY AGAIN, CHOOSE FOLDER, GAME CONTENT, BACK TO MENU.
        let mut general = Setup::stopped_with(
            StopKind::General,
            vec!["bad lvl".into()],
        );
        general.back = Some(PathBuf::from("/fake/game-data"));
        let general_actions: Vec<Action> = general.actions().into_iter().map(|(_, a)| a).collect();
        assert!(general_actions.contains(&Action::Retry));
        assert!(general_actions.contains(&Action::Choose));
        assert!(general_actions.contains(&Action::ManageContent));
        assert!(general_actions.contains(&Action::MainMenu));

        // 5. Outdated content with back keeps BACK TO MENU + CHOOSE GAME FOLDER + IMPORT.
        let mut outdated = Setup::missing(true);
        outdated.back = Some(PathBuf::from("/fake/game-data"));
        let outdated_actions: Vec<Action> = outdated.actions().into_iter().map(|(_, a)| a).collect();
        assert!(outdated_actions.contains(&Action::Choose));
        assert!(outdated_actions.contains(&Action::Import));
        assert!(outdated_actions.contains(&Action::MainMenu));

        // 6. 2005 check unavailable offers CHECK AGAIN and PREPARE ANYWAY.
        let mut unavail = Setup::missing(false);
        unavail.two_games = true;
        unavail.copies2 = vec![GameInstall {
            dir: PathBuf::from("/fake/swbf2"),
            family: GameFamily::Swbf2,
            source: "steam".into(),
            how: "your Steam library".into(),
            chosen: false,
        }];
        unavail.check2 = Some(json!({"ok": false, "unavailable": true, "problems": ["timed out"]}));
        let unavail_labels: Vec<String> = unavail.actions().into_iter().map(|(l, _)| l).collect();
        assert!(unavail_labels.iter().any(|l| l == "CHECK AGAIN"), "{unavail_labels:?}");
        assert!(unavail_labels.iter().any(|l| l == "PREPARE ANYWAY"), "{unavail_labels:?}");

        // 7. Active preparing view always offers CANCEL and explains beside-and-swap safety.
        let snap = bfe_desktop::prepare::create_snapshot();
        let queue = PrepQueue {
            running: GameFamily::Swbf2,
            rebuild_beside: true,
            from_manage: true,
            ..Default::default()
        };
        let prep_view = preparing_view(&snap, &queue);
        assert_eq!(prep_view.actions, vec!["CANCEL".to_string()]);
        assert!(prep_view.help.contains("current library"), "{}", prep_view.help);
    }

    /// A 2004 run as a player's log showed it: every core step done, the Enhanced sound
    /// running and silent. `sound` is the sound steps' status.
    fn core_done_snapshot(sound: &str) -> PrepareSnapshot {
        let mut snap = bfe_desktop::prepare::create_snapshot();
        snap.status = "running".into();
        snap.started_at = Some(1);
        let step = |id: &str, kind: &str, status: &str| -> bfe_desktop::prepare::PrepareStep {
            serde_json::from_value(json!({"key": id, "phase": kind, "status": status, "label": id})).unwrap()
        };
        snap.steps = vec![
            step("catalog", "core", "done"),
            step("side:rep", "core", "done"),
            step("map:tat1", "core", "done"),
            step("environment", "core", "done"),
            step("hud", "core", "done"),
            step("audio:bes1cw", "extra", sound),
            step("audio:bes2cw", "extra", "pending"),
            step("textures", "extra", "pending"),
        ];
        snap
    }

    #[test]
    fn fresh_cores_show_progress_until_saving_and_leave_the_second_game_out_of_the_countdown() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let mut snap = core_done_snapshot("off");
        snap.playable = true;
        for step in &mut snap.steps {
            if step.kind == "extra" {
                step.status = "off".into();
            }
        }
        for running in [Swbf1, Swbf2] {
            let queue = PrepQueue {
                running,
                core_first: true,
                next: vec![(Swbf2, PathBuf::from("copy"), 900.)],
                ..Default::default()
            };
            snap.steps[2].status = "pending".into();
            let view = preparing_view(&snap, &queue);
            assert!(view.title.starts_with("PREPARING"));
            assert_eq!(view.actions, ["CANCEL"]);
            assert!(view.detail.contains("Classic Sound") && view.detail.contains("second game"));
            let progress = view.progress.unwrap();
            assert!(!progress.numbers.contains("in all"));
            assert_eq!(progress.phases[4..], [PHASE_LATER; 3]);
            assert!(view.facts.last().unwrap().value.contains("in the menus"));
            snap.enhanced_sound = false;
            let classic = preparing_view(&snap, &queue);
            assert!(classic.detail.contains("Enhanced Sound is off"));
            assert_eq!(classic.progress.unwrap().phases[4], 3);
            snap.enhanced_sound = true;
            snap.steps[2].status = "done".into();
            let saving = preparing_view(&snap, &queue);
            assert!(saving.title.starts_with("STARTING") && saving.actions.is_empty());
            assert!(!saving.progress.unwrap().numbers.contains("100%"));
        }
    }

    #[test]
    fn the_game_plays_once_the_core_is_done_and_only_optional_work_is_left() {
        assert!(core_ready(&core_done_snapshot("running")));
        let mut core_running = core_done_snapshot("running");
        core_running.steps[3].status = "running".into();
        assert!(!core_ready(&core_running));
        let mut core_failed = core_done_snapshot("running");
        core_failed.steps[2].status = "failed".into();
        assert!(!core_ready(&core_failed));
        // Nothing optional left: the tools finish by themselves.
        let mut all_done = core_done_snapshot("done");
        for step in &mut all_done.steps {
            step.status = "done".into();
        }
        assert!(!core_ready(&all_done));
        // The 2005 tools' optional steps are only sound.
        let mut snap = core_done_snapshot("off");
        snap.steps.retain(|s| s.id != "textures" && s.id != "audio:bes2cw");
        assert!(!core_ready(&snap), "sound off and nothing else optional: nothing to wait for");

        // PLAY NOW is the one lit way on (CANCEL would throw the finished core away), in either
        // a first run or a re-preparation beside the library.
        for rebuild_beside in [false, true] {
            let queue = PrepQueue { running: bfe_family::GameFamily::Swbf1, rebuild_beside, ..Default::default() };
            let view = preparing_view(&core_done_snapshot("running"), &queue);
            assert_eq!(view.actions, vec!["PLAY NOW".to_string()]);
            assert_eq!(view.title, "BATTLEFRONT (2004) IS READY TO PLAY");
            assert!(view.help.starts_with("PLAY NOW starts the game now"), "{}", view.help);
            assert!(!view.help.contains('\u{2014}') && !view.detail.contains('\u{2014}'));
        }
        // Once chosen, the screen says the game is starting and offers nothing more.
        let queue = PrepQueue { running: bfe_family::GameFamily::Swbf1, play_now: true, ..Default::default() };
        assert!(preparing_actions(&core_done_snapshot("running"), &queue).is_empty());
        assert_eq!(preparing_view(&core_done_snapshot("running"), &queue).title, "STARTING BATTLEFRONT (2004)");
    }

    /// Both games chosen: once the 2004 game is ready, the 2005 game's preparation offers PLAY NOW
    /// before its own core is done, and says it keeps preparing in the background.
    #[test]
    fn with_an_earlier_game_ready_play_now_leaves_the_next_to_the_background() {
        let mut snap = core_done_snapshot("pending");
        snap.steps[2].status = "running".into();
        let queue = PrepQueue {
            running: bfe_family::GameFamily::Swbf2,
            done: vec![bfe_family::GameFamily::Swbf1],
            ..Default::default()
        };
        assert!(!core_ready(&snap) && earlier_game_ready(&queue));
        let view = preparing_view(&snap, &queue);
        assert_eq!(view.actions, vec!["PLAY NOW".to_string()]);
        assert_eq!(
            view.help,
            "Battlefront (2004) is ready. PLAY NOW starts it; Battlefront II (2005) keeps preparing in the background while you are in the menus."
        );
        assert!(!view.title.contains("READY TO PLAY"), "{}", view.title);
        // A re-preparation beside the library keeps its CANCEL: YOUR GAME CONTENT runs its games.
        let rebuild = PrepQueue { rebuild_beside: true, from_manage: true, ..queue };
        assert!(!earlier_game_ready(&rebuild));
        assert_eq!(preparing_view(&snap, &rebuild).actions, vec!["CANCEL".to_string()]);
    }

    #[test]
    fn a_run_past_its_word_says_so_and_never_shows_minutes_left() {
        // The stuck screen: an hour and 13 minutes in, about 3 minutes shown since long ago.
        assert_eq!(judge_slow(5., 4380., Some(1500.), 4000., true), Slow::Overrun);
        // The time left held still for five minutes: the estimate is not being met.
        assert_eq!(judge_slow(5., 900., Some(1500.), HELD_SECONDS, true), Slow::Overrun);
        // On time: counting down, reporting.
        assert_eq!(judge_slow(5., 900., Some(1500.), 2., true), Slow::No);
        // Before the work is planned nothing held can be judged.
        assert_eq!(judge_slow(5., 200., None, 400., false), Slow::No);
        // A little past a short promise is not yet slow.
        assert_eq!(judge_slow(5., 400., Some(200.), 0., true), Slow::No);
        // Ten minutes without a report from the tools.
        assert_eq!(judge_slow(STALL_SECONDS, 4380., Some(1500.), 4000., true), Slow::Stalled);
        assert_eq!(judge_slow(STALL_SECONDS - 1., 900., Some(1500.), 0., true), Slow::No);

        for (slow, words) in [(Slow::Overrun, "taking longer than expected"), (Slow::Stalled, "no progress for 10 min")] {
            // Before the core is done: no PLAY NOW, but the log is one click away.
            let mut snap = core_done_snapshot("running");
            snap.steps[4].status = "running".into();
            let queue = PrepQueue {
                running: bfe_family::GameFamily::Swbf1,
                slow,
                shown_left: Some(ShownLeft { left: 180., at: std::time::Instant::now() }),
                ..Default::default()
            };
            let view = preparing_view(&snap, &queue);
            let numbers = &view.progress.as_ref().unwrap().numbers;
            assert!(numbers.ends_with(words), "{numbers}");
            assert!(!numbers.contains("left"), "{numbers}");
            assert!(view.facts.iter().all(|f| !f.value.contains("left")), "{:?}", view.facts.iter().map(|f| &f.value).collect::<Vec<_>>());
            assert_eq!(view.actions, vec!["CANCEL", "COPY DETAILS", "OPEN LOG FOLDER"]);
            assert!(view.help.contains("COPY DETAILS"), "{}", view.help);
            // With the core done: PLAY NOW first, and why.
            let view = preparing_view(&core_done_snapshot("running"), &queue);
            assert_eq!(view.actions, vec!["PLAY NOW", "COPY DETAILS", "OPEN LOG FOLDER"]);
            assert!(view.help.contains("PLAY NOW starts the game now with what is ready"), "{}", view.help);
        }
    }

    #[test]
    fn copy_details_carries_the_state_the_log_path_and_its_last_lines() {
        let dir = std::env::temp_dir().join(format!("bfe-prep-details-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("prepare.log");
        let body: String = (0..60).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&log, body).unwrap();
        let queue = PrepQueue { running: bfe_family::GameFamily::Swbf1, slow: Slow::Stalled, ..Default::default() };
        let text = preparation_details(&core_done_snapshot("running"), &queue, &dir, &log);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(text.contains("Battlefront Eternal "), "{text}");
        assert!(text.contains("core done: yes; state: no progress reported"), "{text}");
        assert!(text.contains(&format!("Log file: {}", log.display())), "{text}");
        assert!(text.ends_with("line 59") && text.contains("line 20") && !text.contains("line 19\n"), "{text}");
    }
}
