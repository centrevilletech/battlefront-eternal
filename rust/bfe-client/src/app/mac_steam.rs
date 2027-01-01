//! Mac setup offers commands to the player. Only Steam reads credentials or installs files.
use super::first_run::{Action, Setup, SetupFact, SetupView};
use super::games::{game_name, store_pages};
use super::settings::AppSettingsStore;
use bfe_desktop::discover::{find_game_install_for, game_profile, FindGameOptions, GameInstall};
use bfe_family::GameFamily::{self, Swbf1, Swbf2};
use std::{env, fs, path::PathBuf, process::Command, thread, time::{Duration, Instant}};

const CONSOLE: &str = "steam://open/console";
const RESET: &str = "When finished or cancelling, quit and reopen Steam to restore normal Mac downloads.";
const MANUAL: &str = "https://github.com/centrevilletech/battlefront-eternal/blob/main/docs/desktop.md#macos";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Select(Option<GameFamily>), Console, Copy(usize), Wait, Other, Tools, Terminal,
    Open(&'static str), Check, Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page { Choice, Store, Console, Waiting, Tools, Ready }

#[derive(Default, PartialEq, Eq)]
struct Tools {
    steamcmd: Option<PathBuf>,
    brew: Option<PathBuf>,
    package: bool,
    rosetta: bool,
}

struct Scan {
    found: Vec<GameInstall>,
    steam: Option<bool>,
    tools: Option<Tools>,
}

pub struct Flow {
    page: Page,
    pending: Vec<GameFamily>,
    steam: Option<bool>,
    tools: Tools,
    used_console: bool,
    notice: &'static str,
    saved: PathBuf,
    scan: Option<thread::JoinHandle<Scan>>,
    next: Instant,
}

impl Setup {
    /// Discovery always wins, including on relaunch while the other game downloads.
    pub fn offer_steam(&mut self, store: &AppSettingsStore) {
        if !cfg!(target_os = "macos") { return; }
        let saved = store.paths.user_data.join("steam-setup");
        let found = !self.copies.is_empty() || !self.copies2.is_empty();
        if found && !saved.is_file() { return; }
        let mut flow = Flow::new(saved, self.only);
        if found { flow.ready(&self.copies, &self.copies2); }
        self.steam = Some(Box::new(flow));
    }

    pub fn steam_action(&mut self, step: Step) {
        let Some(flow) = &mut self.steam else { return };
        self.cursor = 0;
        self.focus = None;
        flow.notice = "";
        match step {
            Step::Select(game) => {
                flow.used_console = false;
                flow.pending = game.map_or_else(|| GameFamily::ALL.to_vec(), |g| vec![g]);
                flow.page = Page::Store;
                flow.save();
            }
            Step::Back if flow.page == Page::Store => {
                flow.page = if self.copies.is_empty() && self.copies2.is_empty() {
                    flow.pending.clear();
                    flow.save();
                    Page::Choice
                } else { Page::Ready };
            }
            Step::Back | Step::Other => flow.page = Page::Store,
            Step::Console => flow.page = Page::Console,
            Step::Wait => flow.page = Page::Waiting,
            Step::Tools => flow.page = Page::Tools,
            Step::Check => flow.notice = "Checking again...",
            Step::Open(url) => super::open_page(url),
            Step::Terminal => {
                if !open(&["-a", "Terminal"]) {
                    flow.notice = "Open Terminal from Applications > Utilities.";
                }
            }
            Step::Copy(index) => {
                let commands = flow.commands();
                let Some(command) = commands.get(index) else { return };
                if !super::copy_text(command) {
                    flow.notice = "Could not copy. Try again or use the manual guide.";
                } else if flow.page == Page::Tools {
                    flow.notice = "Copied. Paste into Terminal and press Return.";
                } else if open(&["-b", "com.valvesoftware.steam", CONSOLE]) {
                    flow.used_console = true;
                    flow.save();
                    if index + 1 == commands.len() {
                        flow.page = Page::Waiting;
                    } else {
                        self.cursor = index + 1;
                    }
                } else {
                    flow.notice = "Could not open Steam Console. Open Steam, sign in and retry, or choose SteamCMD help.";
                }
            }
        }
        flow.next = Instant::now();
    }

    pub fn poll_steam(&mut self, store: &AppSettingsStore) {
        let Some(flow) = &mut self.steam else { return };
        if self.message.is_some() || self.stopped { return; }
        if flow.scan.as_ref().is_some_and(|scan| !scan.is_finished()) { return; }
        // One worker at a time, even if an external drive takes longer than the interval.
        if let Some(scan) = flow.scan.take() {
            let Ok(scan) = scan.join() else { return };
            if scan.steam.is_some_and(|steam| flow.steam != Some(steam))
                || scan.tools.as_ref().is_some_and(|tools| flow.tools != *tools)
            {
                self.cursor = 0;
                self.focus = None;
                flow.notice = "";
            }
            if let Some(steam) = scan.steam { flow.steam = Some(steam); }
            if let Some(tools) = scan.tools { flow.tools = tools; }
            if flow.notice == "Checking again..." { flow.notice = "No new copy ready yet."; }
            let mut changed = false;
            for copy in scan.found {
                if !flow.pending.contains(&copy.family) { continue; }
                match copy.family {
                    Swbf1 => self.copies.push(copy),
                    Swbf2 => self.copies2.push(copy),
                }
                changed = true;
            }
            if changed {
                flow.ready(&self.copies, &self.copies2);
                self.outdated = false;
                self.enhanced_sound = store.desktop.enhanced_sound.unwrap_or(true);
                self.recheck(store);
                return;
            }
        }
        if !flow.waiting() || Instant::now() < flow.next { return; }
        let page = flow.page;
        let games: Vec<_> = flow.pending.iter().map(|&g| (g, store.desktop.game_dir_for(g).map(PathBuf::from))).collect();
        flow.next = Instant::now() + Duration::from_secs(5);
        flow.scan = Some(thread::spawn(move || {
            let home = env::var_os("HOME").map(PathBuf::from);
            let mut opts = FindGameOptions {
                platform: "darwin".into(), home, env: env::vars().collect(), extra: vec![],
            };
            let mut found = Vec::new();
            for (game, folder) in games {
                opts.extra = folder.into_iter().collect();
                if let Some(copy) = find_game_install_for(&opts, game) {
                    found.push(copy);
                }
            }
            Scan {
                found,
                steam: (page == Page::Store).then(steam_installed),
                tools: (page == Page::Tools).then(detect_tools),
            }
        }));
    }
}

impl Flow {
    fn new(saved: PathBuf, only: Option<GameFamily>) -> Self {
        let saved_games = fs::read_to_string(&saved).unwrap_or_default();
        let pending: Vec<_> = GameFamily::ALL.into_iter().filter(|&g| {
            only.map_or_else(|| saved_games.split_whitespace().any(|s| s == g.as_str()), |one| one == g)
        }).collect();
        // The Console was opened for the saved games, not for another one added later.
        let used_console = saved_games.split_whitespace().any(|s| s == "console")
            && pending.iter().any(|g| saved_games.split_whitespace().any(|s| s == g.as_str()));
        Self {
            page: if pending.is_empty() { Page::Choice } else if used_console { Page::Waiting } else { Page::Store },
            pending, saved, steam: None, tools: Tools::default(), used_console,
            notice: "", scan: None, next: Instant::now(),
        }
    }

    fn ready(&mut self, one: &[GameInstall], two: &[GameInstall]) {
        self.pending.retain(|&game| if game == Swbf1 { one.is_empty() } else { two.is_empty() });
        self.page = Page::Ready;
        self.save();
    }

    fn save(&self) {
        if self.pending.is_empty() {
            let _ = fs::remove_file(&self.saved);
        } else {
            if let Some(dir) = self.saved.parent() { let _ = fs::create_dir_all(dir); }
            let mut words: Vec<_> = self.pending.iter().map(|g| g.as_str()).collect();
            if self.used_console { words.push("console"); }
            let _ = fs::write(&self.saved, words.join(" "));
        }
    }

    pub fn visible(&self) -> bool { self.page != Page::Ready }
    pub fn waiting(&self) -> bool { !self.pending.is_empty() }
    pub fn expects(&self, game: GameFamily) -> bool { self.pending.contains(&game) }

    pub fn remind(&self, view: &mut SetupView) {
        if self.waiting() {
            view.detail.push_str("\nChoose OTHER DOWNLOAD for Steam instructions, or prepare this game now and add the other later.");
        }
        if self.used_console { view.detail.push_str(&format!("\n{RESET}")); }
    }

    fn commands(&self) -> Vec<String> {
        if self.page != Page::Tools {
            let mut lines = vec!["@sSteamCmdForcePlatformType windows".into()];
            lines.extend(self.pending.iter().map(|&g| format!("app_install {}", game_profile(g).steam_app)));
            return lines;
        }
        let quote = |p: &std::path::Path| format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"));
        let Some(cmd) = &self.tools.steamcmd else {
            return self.tools.brew.iter().map(|brew| format!("{} install --cask steamcmd", quote(brew))).collect();
        };
        self.pending.iter().map(|&g| {
            let folder = game_profile(g).steamcmd_folder;
            // mkdir without -p for the destination also protects a copy created after Copy. rmdir
            // only takes an empty folder, which a failed sign-in leaves behind.
            format!(r#"(d="$HOME/Games/{folder}" && mkdir -p "$HOME/Games" && {{ rmdir "$d" 2>/dev/null; mkdir "$d"; }} && printf 'Steam account name: ' && read -r account && {} +@sSteamCmdForcePlatformType windows +force_install_dir "$d" +login "$account" +app_update {} validate +quit)"#, quote(cmd), game_profile(g).steam_app)
        }).collect()
    }

    pub fn page(&self, setup: &Setup) -> (SetupView, Vec<(String, Action)>) {
        let mut v = SetupView::default();
        let mut actions: Vec<(String, Action)> = Vec::new();
        let mut button = |label: &str, step| actions.push((label.into(), Action::Mac(step)));
        let title = match self.pending.as_slice() {
            [game] => game_name(*game),
            _ => "Both classic games",
        };
        match self.page {
            Page::Choice => {
                v.title = "WHICH GAME DO YOU WANT TO PLAY?".into();
                v.detail = "Either game works on its own. Steam lists the originals as Windows games. We can help you download the files to play on your Mac.".into();
                if setup.outdated {
                    v.warning = true;
                    v.title = "GAME DATA NEEDS AN UPDATE".into();
                    v.detail = "These game files were prepared by a different version. Choose a game to download its files from Steam, choose the folder of your copy, or copy current prepared files from your other computer.".into();
                }
                for game in GameFamily::ALL {
                    button(game_name(game), Step::Select(Some(game)));
                }
                button("BOTH GAMES", Step::Select(None));
            }
            Page::Store => {
                v.title = title.to_uppercase();
                match self.steam {
                    Some(true) => {
                        v.detail = "Sign in to Steam with the account that owns the game. Install with Steam shows you what to paste in its Console tab.".into();
                        button("INSTALL WITH STEAM", Step::Console);
                    }
                    Some(false) => {
                        v.detail = "Already own it? Install Steam, sign in and come back. If you need a copy, you can buy either classic game on Steam.".into();
                        button("GET STEAM FOR MAC", Step::Open("https://store.steampowered.com/about/"));
                    }
                    None => v.detail = "Looking for Steam on this Mac...".into(),
                }
                for &g in &self.pending {
                    button(if g == Swbf1 { "VIEW 2004 ON STEAM" } else { "VIEW 2005 ON STEAM" }, Step::Open(store_pages(g)[0]));
                }
            }
            Page::Console => {
                v.title = "INSTALL WITH STEAM".into();
                v.detail = say!("{game}. Copy each line in order. In Steam's Console tab, press Command-V, then Return. Come back here for the next line.", game = title);
                for (i, line) in self.commands().into_iter().enumerate() {
                    v.facts.push(SetupFact { name: format!("{}", i + 1), value: line, monospace: true, status: "" });
                    if i == 0 { button("1. COPY & OPEN STEAM CONSOLE", Step::Copy(i)); }
                    else { button(&say!("{n}. COPY & SWITCH TO STEAM", n = i + 1), Step::Copy(i)); }
                }
                v.help = format!("This changes other Steam downloads too. {RESET}");
                button("WAIT FOR STEAM", Step::Wait);
            }
            Page::Waiting => {
                v.title = "WAITING FOR STEAM".into();
                v.detail = say!("{game}. Follow progress in Steam > Downloads. Leave your library drive connected. Setup checks the files automatically and offers Prepare as soon as a game is ready.", game = title);
                v.help = "Stuck? Sign in with the account that owns the game. Free space on the library drive and resume the download. If it never started, try the Console steps again.".into();
                button("CONSOLE STEPS", Step::Console);
            }
            Page::Tools => {
                v.title = "STEAMCMD HELP".into();
                if self.tools.steamcmd.is_some() {
                    v.detail = "Copy one command at a time. Paste in Terminal and press Return. Enter your account name there. Give your password and Steam Guard code only to SteamCMD.".into();
                    v.help = "Setup checks automatically. If the folder already has files, use Choose Game Folder or move it aside first. Nothing there will be replaced.".into();
                } else if self.tools.brew.is_some() {
                    v.detail = "Copy the command to install SteamCMD. Open Terminal, press Command-V and Return, then come back here.".into();
                } else if self.tools.package {
                    v.detail = "Open the Homebrew release, download its .pkg installer and run it. Return here for the next step.".into();
                    button("GET HOMEBREW", Step::Open("https://github.com/Homebrew/brew/releases/latest"));
                } else {
                    v.detail = "Looking for SteamCMD and Homebrew. If neither is available, follow the manual guide.".into();
                }
                if self.tools.rosetta { v.help.push_str(" SteamCMD needs Rosetta. Accept the Mac's prompt if asked."); }
                for (i, line) in self.commands().into_iter().enumerate() {
                    let label = if self.tools.steamcmd.is_none() { "STEAMCMD" } else if self.pending[i] == Swbf1 { "2004" } else { "2005" };
                    v.facts.push(SetupFact { name: label.into(), value: line, monospace: true, status: "" });
                    button(&say!("COPY {name} COMMAND", name = label), Step::Copy(i));
                }
                button("OPEN TERMINAL", Step::Terminal);
                button("MANUAL GUIDE", Step::Open(MANUAL));
            }
            Page::Ready => unreachable!(),
        }
        if !matches!(self.page, Page::Choice | Page::Tools) {
            button("STEAMCMD HELP", Step::Tools);
        }
        if self.page != Page::Choice {
            button("CHECK AGAIN", Step::Check);
            if self.page != Page::Store || setup.only.is_none() { button("BACK", Step::Back); }
        } else {
            actions.push(("SEARCH AGAIN".into(), Action::Search));
        }
        if self.used_console && self.page != Page::Console { v.repair = RESET.into(); }
        if !self.notice.is_empty() { v.problems.push(self.notice.into()); }
        if matches!(self.page, Page::Choice | Page::Store) {
            v.help = "Already have the files? Choose a game folder, including GOG, CrossOver or Whisky, or import a .bfepack from another computer.".into();
            actions.push(("CHOOSE GAME FOLDER".into(), Action::Choose));
            actions.push(("COPY FROM ANOTHER COMPUTER".into(), Action::Import));
            actions.push(("GOG STORE".into(), Action::Gog));
            if setup.back.is_some() { actions.push(("BACK TO MENU".into(), Action::MainMenu)); }
        }
        v.actions = actions.iter().map(|(label, _)| label.clone()).collect();
        (v, actions)
    }
}

// Only reached on macOS. Ask Launch Services about the app, even when it is closed.
fn steam_installed() -> bool {
    Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e",
        "ObjC.import('AppKit'); $.NSWorkspace.sharedWorkspace.URLForApplicationWithBundleIdentifier('com.valvesoftware.steam').path.js"])
        .output().is_ok_and(|out| out.status.success() && std::path::Path::new(String::from_utf8_lossy(&out.stdout).trim()).is_dir())
}

fn open(args: &[&str]) -> bool {
    Command::new("/usr/bin/open").args(args).output().is_ok_and(|out| out.status.success())
}

fn detect_tools() -> Tools {
    let path = env::var_os("PATH").unwrap_or_default();
    let find = |name: &str| [PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]
        .into_iter().chain(env::split_paths(&path)).map(|dir| dir.join(name))
        .find(|p| p.is_absolute() && p.is_file());
    let steamcmd = find("steamcmd").or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join("steamcmd/steamcmd.sh")).filter(|p| p.is_file()));
    let brew = find("brew");
    let apple = cfg!(target_arch = "aarch64");
    let package = apple && brew.is_none() && steamcmd.is_none() &&
        Command::new("/usr/bin/sw_vers").arg("-productVersion").output().is_ok_and(|out| {
            String::from_utf8_lossy(&out.stdout).split('.').next().and_then(|s| s.parse::<u32>().ok()).is_some_and(|v| v >= 15)
        });
    let rosetta = apple && steamcmd.is_some() && !std::path::Path::new("/Library/Apple/usr/libexec/oah/libRosettaRuntime").exists();
    Tools { steamcmd, brew, package, rosetta }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_survives_relaunch_and_add_a_game_only_offers_the_missing_game() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("choice");
        let mut setup = Setup::missing(false);
        setup.steam = Some(Box::new(Flow::new(saved.clone(), None)));
        assert!(setup.view().actions.iter().any(|s| s == "COPY FROM ANOTHER COMPUTER"));
        setup.steam_action(Step::Select(None));
        let mut flow = Flow::new(saved.clone(), None);
        assert_eq!(flow.pending, GameFamily::ALL);
        flow.steam = Some(false);
        assert_eq!(flow.page(&setup).0.actions[0], "GET STEAM FOR MAC");
        flow.steam = Some(true);
        assert_eq!(flow.page(&setup).0.actions[0], "INSTALL WITH STEAM");
        setup.steam_action(Step::Console);
        let console = setup.view();
        let lines: Vec<_> = console.facts.iter().map(|f| f.value.as_str()).collect();
        assert_eq!(lines, ["@sSteamCmdForcePlatformType windows", "app_install 1058020", "app_install 6060"]);
        assert!(console.help.contains("other Steam downloads"));
        for (game, command) in [(Swbf1, "app_install 1058020"), (Swbf2, "app_install 6060")] {
            let single = Flow::new(saved.clone(), Some(game));
            assert_eq!(single.commands(), ["@sSteamCmdForcePlatformType windows", command]);
        }
        fs::write(&saved, "swbf1 console").unwrap();
        assert_eq!(Flow::new(saved.clone(), Some(Swbf1)).page, Page::Waiting);
        assert_eq!(Flow::new(saved.clone(), Some(Swbf2)).page, Page::Store);
        setup.steam_action(Step::Back);
        setup.steam_action(Step::Back);
        assert!(!saved.exists());
        setup.outdated = true;
        assert_eq!(setup.view().title, "GAME DATA NEEDS AN UPDATE");
        assert_eq!(setup.actions()[0].1, Action::Mac(Step::Select(Some(Swbf1))));
    }

    #[test]
    fn either_game_can_be_prepared_while_the_other_is_still_downloading() {
        for first in GameFamily::ALL {
            let dir = tempfile::tempdir().unwrap();
            let saved = dir.path().join("choice");
            let mut flow = Flow::new(saved.clone(), None);
            flow.pending = GameFamily::ALL.to_vec();
            flow.used_console = true;
            flow.save();
            let mut flow = Flow::new(saved.clone(), None);
            assert_eq!(flow.page, Page::Waiting);
            let mut setup = Setup::missing(false);
            let copy = GameInstall {
                family: first, dir: dir.path().into(), chosen: false,
                source: "steam".into(), how: "your Steam library".into(),
            };
            let check = Some(serde_json::json!({"ok":true}));
            let other = if first == Swbf1 {
                setup.copies.push(copy);
                setup.check = check;
                Swbf2
            } else {
                setup.copies2.push(copy);
                setup.check2 = check;
                Swbf1
            };
            flow.ready(&setup.copies, &setup.copies2);
            assert_eq!(Flow::new(saved, None).pending, [other]);
            setup.steam = Some(Box::new(flow));
            assert_eq!(setup.actions()[0].1, Action::Prepare);
            assert!(setup.view().detail.contains(RESET));
            setup.steam_action(Step::Other);
            setup.steam_action(Step::Console);
            let steps = setup.view().facts;
            assert_eq!(steps.len(), 2);
            assert_eq!(steps[1].value, format!("app_install {}", game_profile(other).steam_app));
        }
    }

    #[test]
    fn fallback_skips_installed_tools_and_guards_each_destination() {
        let dir = tempfile::tempdir().unwrap();
        let mut flow = Flow::new(dir.path().join("choice"), None);
        flow.page = Page::Tools;
        flow.pending = GameFamily::ALL.to_vec();
        assert!(flow.commands().is_empty());
        flow.tools.brew = Some("/opt/homebrew/bin/brew".into());
        assert_eq!(flow.commands(), ["'/opt/homebrew/bin/brew' install --cask steamcmd"]);
        flow.tools.steamcmd = Some("a user's folder/steamcmd".into());
        let lines = flow.commands();
        for (i, year, id) in [(0, "2004", "1058020"), (1, "2005", "6060")] {
            let line = &lines[i];
            assert!(line.contains(&format!(r#""$HOME/Games/Battlefront{year}""#)));
            assert!(line.contains(r#"'a user'\''s folder/steamcmd'"#));
            assert!(line.contains(r#"+@sSteamCmdForcePlatformType windows +force_install_dir "$d" +login "$account""#));
            assert!(line.ends_with(&format!("+app_update {id} validate +quit)")));
        }
    }

    /// Runs the copied command against a stand-in SteamCMD.
    #[cfg(unix)]
    #[test]
    fn copied_command_runs_and_never_touches_a_folder_with_files() {
        use std::{io::Write, os::unix::fs::PermissionsExt, process::Stdio};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("a user's home");
        fs::create_dir_all(&home).unwrap();
        let tool = home.join("steamcmd");
        fs::write(&tool, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/ran\"\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let mut flow = Flow::new(dir.path().join("choice"), Some(Swbf2));
        flow.page = Page::Tools;
        flow.tools.steamcmd = Some(tool);
        let line = flow.commands().remove(0);
        let run = || {
            let _ = fs::remove_file(home.join("ran"));
            let mut shell = Command::new("/bin/sh").args(["-c", &line]).env("HOME", &home)
                .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            let _ = shell.stdin.take().unwrap().write_all(b"player\n");
            shell.wait().unwrap();
            fs::read_to_string(home.join("ran")).ok()
        };
        let game = home.join("Games/Battlefront2005");
        let expected = format!("+@sSteamCmdForcePlatformType\nwindows\n+force_install_dir\n{}\n+login\nplayer\n+app_update\n6060\nvalidate\n+quit\n", game.display());
        assert_eq!(run(), Some(expected.clone()));
        // A failed sign-in leaves the folder empty: the same command works again.
        assert_eq!(run(), Some(expected));
        fs::write(game.join("mod.txt"), "mine").unwrap();
        assert_eq!(run(), None);
        assert_eq!(fs::read_to_string(game.join("mod.txt")).unwrap(), "mine");
    }
}
