//! Dedicated server CLI entrypoint, interactive configuration/admin menus, and `--serve` supervisor.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bfe_server::browser_info::{browser_info_for_family, map_names};
use bfe_server::cli::{self, Command};
use bfe_server::config::{state_dir, ServerConfig};
use bfe_server::identity::ServerIdentity;
use bfe_server::local_server::{LocalDedicatedServer, PreparedBattle, Preparing};
use bfe_server::next_battle::{room_for_two, READY_DELAY_MS};

use bfe_server::network_contract::NetworkContract;
use bfe_server::online_server::OnlineServer;
use bfe_server::operator::{operator_request, OperatorControl, OperatorHttpServer, OperatorStore};
use serde_json::{json, Value};

mod rotation;

/// Process-wide shutdown flag set by `SIGINT`, `SIGTERM`, or `POST /admin {"action": "stop"}`
/// (`shutdown()`).
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Async-signal-safe handler for `SIGINT` and `SIGTERM` (`for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, shutdown)`).
extern "C" fn handle_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// Shared service state connecting `OperatorHttpServer` (`/admin` and `/healthz`) to the active
/// `LocalDedicatedServer` and `OnlineServer` (`serve()`).
struct ServiceControl {
    started_at: u64,
    status: RwLock<String>,
    error: RwLock<Option<String>>,
    /// Game data and mods an older version prepared.
    warnings: RwLock<Vec<String>>,
    local: Mutex<Option<LocalDedicatedServer>>,
    online: Mutex<Option<Arc<OnlineServer>>>,
    restart_requested: AtomicBool,
    rotating: AtomicBool,
    battles: Mutex<Battles>,
    /// The players are voting for the next battle, and the operator's SKIP has ended that.
    voting: AtomicBool,
    vote_closed: AtomicBool,
}

/// The rotation as configured and where it stands.
#[derive(Default)]
struct Battles {
    config: ServerConfig,
    rotation: rotation::Rotation,
}

/// A change asked for while another is on its way, or for a battle that is no longer the one running.
const CHANGE_PENDING: &str = "The next battle is already on its way.";
const BATTLE_OVER: &str = "That battle is over. Look at the server again before changing it.";

impl ServiceControl {
    fn battles(&self) -> std::sync::MutexGuard<'_, Battles> {
        self.battles.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl OperatorControl for ServiceControl {
    /// Returns the service lifecycle state (`status` in `serve()`).
    fn status(&self) -> String {
        self.status.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Returns the active 60 Hz world simulation tick (`tick` in `serve()`).
    fn tick(&self) -> u64 {
        self.local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.tick.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    /// Returns the live 60 Hz world-loop tick for `GET /healthz`.
    fn health_tick(&self) -> Option<u32> {
        self.local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.health_tick.load(Ordering::Relaxed))
    }

    /// Reports whether an admitted, running battle is waiting for players before starting.
    fn waiting_for_players(&self) -> bool {
        if self.status() != "running" {
            return false;
        }
        self.local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|l| l.ready.load(Ordering::Acquire) && !l.worker_stopped() && l.waiting.load(Ordering::Relaxed))
    }

    /// Returns the Unix millisecond timestamp when `serve()` started (`startedAt`).
    fn started_at(&self) -> u64 {
        self.started_at
    }

    /// Returns the latest startup or online registration error (`lastError`).
    fn error(&self) -> Option<String> {
        self.error.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn warnings(&self) -> Vec<String> {
        self.warnings.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Reports `multiplayerReady` for `GET /healthz`.
    ///
    /// Returns `true` if and only if `status == "running"` AND `local.ready` is `true`
    /// (`NativeWorldHost` admitted a real world through `Context::world_admit`).
    /// A server that serves an empty or unadmitted world must never report `multiplayerReady: true`.
    fn multiplayer_ready(&self) -> bool {
        let st = self.status.read().unwrap_or_else(|e| e.into_inner()).clone();
        if st != "running" {
            return false;
        }
        self.local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.ready.load(Ordering::Acquire) && !l.worker_stopped())
            .unwrap_or(false)
    }

    /// Returns the active `NETWORK_CONTRACT` object when `LocalDedicatedServer` is running,
    /// or `Value::Null` in `"setup"` / `"fault"` mode (`networkContract` in `serve()`).
    fn network_contract(&self) -> Value {
        if self.local.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            NetworkContract::current().to_json()
        } else {
            Value::Null
        }
    }

    /// Returns connected player status entries (`network?.stats() ?? []` in `handleOperator`).
    fn players(&self) -> Vec<Value> {
        self.local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.stats())
            .unwrap_or_default()
    }

    /// Returns UDP endpoint transport counters (`network?.metrics()` in `handleOperator`).
    fn transport_metrics(&self, reset: bool) -> Option<Value> {
        let local = self.local.lock().unwrap_or_else(|e| e.into_inner());
        let l = local.as_ref()?;
        Some(l.transport_metrics(reset))
    }

    /// The online service's reachability facts, `null` without one (`OnlineServer::reachability`).
    fn network(&self) -> Value {
        let online = self.online.lock().unwrap_or_else(|e| e.into_inner()).clone();
        online.map_or(Value::Null, |online| online.reachability())
    }

    fn set_tunnel_offers(&self, enabled: bool) -> Result<(), String> {
        let online = self.online.lock().map_err(|_| "Online service unavailable")?;
        online.as_ref().ok_or("No online server running")?.set_tunnel_offers(enabled)
    }

    /// Kicks a player from the active UDP game server (`network?.kick(cmd.id, cmd.reason)`).
    fn kick(&self, id: &str, reason: &str) {
        if let Some(l) = self.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            l.kick(id, reason);
        }
    }

    fn kick_connection(&self, id: &str, number: u32, reason: &str) -> bool {
        self.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|l| l.kick_connection(id, number, reason))
    }

    fn battle(&self) -> Value {
        let battles = self.battles();
        let local = self.local.lock().unwrap_or_else(|e| e.into_inner());
        let Some(local) = local.as_ref() else { return Value::Null };
        let seen = battles.rotation.outlook(&battles.config);
        bfe_desktop::host::HostBattle {
            seen: bfe_server::lobby::match_token(&local.query).into(),
            entry: seen.entry,
            next: seen.next,
            previous: seen.previous,
            scenario: seen.scenario,
            next_scenario: seen.next_scenario,
            previous_scenario: seen.previous_scenario,
            resume_scenario: seen.resume_scenario,
            resume: Some(seen.resume),
            pending: seen.pending || self.rotating.load(Ordering::Acquire),
        }.into_status(seen.once)
    }

    fn change_battle(&self, step: &str, entry: Option<&str>, seen: &str) -> Result<Value, String> {
        use rotation::Step;
        let chosen = || entry.map(str::to_string).ok_or("Choose a battle first.");
        let (step, queue) = match step {
            "skip" => (Step::Skip, false),
            "restart" => (Step::Restart, false),
            "previous" => (Step::Previous, false),
            "play" => (Step::Play(chosen()?), false),
            "queue" => (Step::Play(chosen()?), true),
            _ => return Err("Unknown change".into()),
        };
        // The content is read before anything is announced: a battle that cannot start must not
        // end the one running.
        if let Step::Play(entry) = &step {
            let config = self.battles().config.clone();
            config.check_entry(entry).map_err(|err| format!("This server cannot play that battle: {err}"))?;
        }
        let mut battles = self.battles();
        let local = self.local.lock().unwrap_or_else(|e| e.into_inner());
        let Some(local) = local.as_ref().filter(|_| self.status() == "running") else {
            return Err(BATTLE_OVER.into());
        };
        // On the results the operator's skip is NEXT for everyone.
        if step == Step::Skip && bfe_server::lobby::match_token(&local.query) == seen {
            let Battles { config, rotation } = &mut *battles;
            if rotation.hasten(std::time::Instant::now() + Duration::from_millis(READY_DELAY_MS.into())) {
                local.hasten_match(READY_DELAY_MS);
                return Ok(json!({"ok": true, "entry": rotation.outlook(config).next}));
            }
        }
        // While the players vote, it closes the vote: the choice so far comes next.
        if step == Step::Skip && bfe_server::lobby::match_token(&local.query) == seen && self.voting.load(Ordering::Acquire) {
            self.vote_closed.store(true, Ordering::Release);
            return Ok(json!({"ok": true}));
        }
        // The world can end before the service loop schedules its successor.
        if !local.ready.load(Ordering::Acquire) || local.worker_stopped()
            || local.finished.load(Ordering::Acquire) || bfe_server::lobby::match_token(&local.query) != seen
        {
            return Err(BATTLE_OVER.into());
        }
        let Battles { config, rotation } = &mut *battles;
        if queue {
            if rotation.pending() || self.rotating.load(Ordering::Acquire) {
                return Err(CHANGE_PENDING.into());
            }
            if let Step::Play(entry) = step {
                rotation.queue(entry);
            }
            return Ok(json!({"ok": true}));
        }
        if self.rotating.swap(true, Ordering::AcqRel) {
            return Err(CHANGE_PENDING.into());
        }
        let restart = step == Step::Restart;
        let next = match rotation.plan(config, step, std::time::Instant::now()) {
            Ok(next) => next,
            Err(err) => {
                self.rotating.store(false, Ordering::Release);
                return Err(err);
            }
        };
        let mut title = bfe_server::browser_info::entry_title(&config.data, &next.config.rotation[0]);
        if let Some(scenario) = next.config.active_scenario() {
            let name = scenario.for_display().display_name;
            if !name.is_empty() { title = format!("{name} ({title})"); }
        }
        local.announce_system(&if restart { "The host is restarting this battle.".to_string() }
            else { format!("The host is changing the battle. Next: {title}") });
        next.announce(local);
        eprintln!("battle change by the operator: query={} delayMs={}", next.query, next.delay_ms);
        Ok(json!({"ok": true, "entry": next.config.rotation[0]}))
    }

    /// Broadcasts a server-wide administrative announcement (`worker.postMessage({ type: "announcement", text })`).
    fn announce(&self, text: &str) {
        if let Some(l) = self.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            l.announce(text);
        }
    }

    /// Validates that a running match exists for `restart` (`rotate(0, RESTART_DELAY_MS)`).
    fn restart(&self) -> Result<(), String> {
        let st = self.status.read().unwrap_or_else(|e| e.into_inner()).clone();
        if st != "fault" && (st != "running" || self.local.lock().unwrap_or_else(|e| e.into_inner()).is_none()) {
            return Err("No running match to restart".to_string());
        }
        if self.rotating.swap(true, Ordering::AcqRel) {
            return Err("No running match to restart".to_string());
        }
        self.restart_requested.store(true, Ordering::Release);
        Ok(())
    }

    fn idle_for_update(&self, stop: bool) -> bool {
        let Ok(local) = self.local.lock() else { return false };
        let Some(server) = local.as_ref() else { return false };
        if self.status() != "running" || self.rotating.load(Ordering::Acquire)
            || !server.ready.load(Ordering::Acquire) || server.finished.load(Ordering::Acquire)
            || server.worker_stopped()
        {
            return false;
        }
        let Ok(mut udp) = server.udp.lock() else { return false };
        if !udp.idle_for_update(stop) {
            return false;
        }
        if stop {
            self.stop();
        }
        true
    }

    /// Triggers graceful server shutdown (`shutdown()`). From here `/admin` and `/healthz` report
    /// `"stopping"` until the operator endpoint closes, last: a host that started this server must not
    /// take it for one still running while it unregisters and closes its sessions.
    fn stop(&self) {
        *self.status.write().unwrap_or_else(|e| e.into_inner()) = "stopping".to_string();
        SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
    }
}

/// Returns current Unix epoch time in milliseconds (`Date.now()`).
fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Prints `label` and reads a single line from `stdin` (`io.question(label)`).
fn prompt(stdin: &mut io::StdinLock<'_>, label: &str) -> io::Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut line = String::new();
    let n = stdin.read_line(&mut line)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Validates an edited playlist entry (`choice === "3"` in `menu()`), porting
/// `validPlaylistEntry(entry)`: see [`bfe_server::config::valid_playlist_entry`].
fn valid_playlist_entry(entry: &str) -> bool {
    bfe_server::config::valid_playlist_entry(entry)
}

/// Why a first match could not start, in plain words for the admin reading the console: what the
/// game data holds, what the playlist asks for, and the one thing to do. Other errors as they are.
fn plain_admission(err: &str, config: &ServerConfig) -> String {
    use bfe_family::GameFamily;
    use bfe_server::config::{resolve_content_root_for, rotation_family};
    let has = |family| resolve_content_root_for(&config.data, family).is_ok();
    let menu = "the menu (run bfeserver without arguments)";
    if err.starts_with("no prepared content found under") || err.starts_with("map ") && err.contains(" is not present in ") {
        let wanted = config.rotation.first().map(|entry| rotation_family(entry)).unwrap_or_default();
        let name = |family| match family {
            GameFamily::Swbf1 => "Battlefront (2004)",
            GameFamily::Swbf2 => "Battlefront II (2005)",
        };
        let other = match wanted {
            GameFamily::Swbf1 => GameFamily::Swbf2,
            GameFamily::Swbf2 => GameFamily::Swbf1,
        };
        if !has(GameFamily::Swbf1) && !has(GameFamily::Swbf2) {
            return format!(
                "the game data folder {} holds no prepared game files. Run the server archive's install-server.sh with --game set to your copy of the game (the folder holding GameData), or set \"data\" to a folder Battlefront Eternal prepared.",
                config.data
            );
        }
        if !has(wanted) && has(other) {
            return format!(
                "the playlist starts with a {} battle, and this server's game data has only {}. Put {} battles first in the playlist with {menu}, or prepare the {} game's files too.",
                name(wanted),
                name(other),
                name(other),
                name(wanted)
            );
        }
        let first = config.rotation.first().map(String::as_str).unwrap_or("");
        return format!(
            "the playlist's first battle ({first}) is not in this server's prepared game data. Start the playlist with a battle that is there, with {menu}, or prepare that map's game."
        );
    }
    if err == "rotation must contain at least one map" {
        return format!("the playlist is empty. Add a battle to it with {menu}.");
    }
    if let Some(entry) = err.strip_prefix("invalid rotation entry: ") {
        return format!(
            "the playlist names \"{entry}\", which is not a battle (a battle reads like swbf1/nab2:rep:conquest). Correct it or take it out with {menu}."
        );
    }
    err.to_string()
}

/// Interactive live server administration submenu (`async function adminMenu(io)`).
fn admin_menu(stdin: &mut io::StdinLock<'_>, directory: &Path, port: u16) -> io::Result<()> {
    println!(
        "1  Status and players\n2  Kick player\n3  Ban identity\n4  Unban identity\n5  Player statistics\n6  Server message\n7  Restart match\n8  Player reports\n9  Resolve report\nt  Pause or resume tunnel offers"
    );
    let choice = prompt(stdin, "Admin choice: ")?;
    let request = match choice.as_str() {
        "1" => Some(json!({"action": "status"})),
        "2" => {
            let id = prompt(stdin, "Identity: ")?;
            Some(json!({"action": "kick", "id": id}))
        }
        "3" => {
            let id = prompt(stdin, "Identity: ")?;
            let hours_raw = prompt(stdin, "Hours (0 permanent): ")?;
            let hours: f64 = hours_raw.parse().unwrap_or(0.0);
            let reason = prompt(stdin, "Reason: ")?;
            Some(json!({"action": "ban", "id": id, "hours": hours, "reason": reason}))
        }
        "4" => {
            let id = prompt(stdin, "Identity: ")?;
            Some(json!({"action": "unban", "id": id}))
        }
        "5" => {
            let id = prompt(stdin, "Identity (blank for recent players): ")?;
            if id.is_empty() {
                Some(json!({"action": "stats"}))
            } else {
                Some(json!({"action": "stats", "id": id}))
            }
        }
        "6" => {
            let text = prompt(stdin, "Message: ")?;
            Some(json!({"action": "message", "text": text}))
        }
        "7" => Some(json!({"action": "restart"})),
        "8" => {
            let number = prompt(stdin, "Report number (blank for open reports) ")?;
            if number.is_empty() { Some(json!({"action":"reports"})) }
            else { Some(json!({"action":"reports","number":number.parse::<u32>().unwrap_or(0)})) }
        }
        "9" => {
            let number = prompt(stdin, "Report number ")?.parse::<u32>().unwrap_or(0);
            let decision = prompt(stdin, "Decision (reviewed, dismissed, inconclusive) ")?;
            Some(json!({"action":"resolve-report","number":number,"decision":decision}))
        }
        "t" => match prompt(stdin, "New joins only. Type pause for TURN only, or resume for tunnel and TURN: ")?.as_str() {
            "pause" => Some(json!({"action":"tunnel-offers","enabled":false})),
            "resume" => Some(json!({"action":"tunnel-offers","enabled":true})),
            _ => None,
        },
        _ => None,
    };
    if let Some(req) = request {
        match operator_request(directory, &req, port) {
            Ok(resp) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{}".to_string())
                );
            }
            Err(err) => {
                eprintln!("{err}");
            }
        }
    }
    Ok(())
}

/// Treat policy, tunnel endpoint and listeners as one edit. A cancelled prompt
/// or invalid endpoint must leave the previous routing settings intact.
fn edit_relay(config: &mut ServerConfig, mut ask: impl FnMut(&str) -> Option<String>) -> Result<(), String> {
    let choice = ask("Relay policy (auto, never, always, external): ").ok_or("Cancelled")?;
    let policy = choice.trim();
    let mut next = config.clone();
    next.relay_policy = policy.into();
    match policy {
        "external" => {
            let endpoint = ask(
                "External mode binds the game and /info to 127.0.0.1 and disables LAN discovery.\n\
                 Players receive the tunnel address. Never enter your home address.\n\
                 Tunnel provider's public UDP address (IPv4:port): ",
            ).ok_or("Cancelled")?;
            let endpoint = bfe_server::config::parse_external_endpoint(endpoint.trim())?;
            let confirm = format!("Joining players will receive {endpoint}. Check it against the provider dashboard. Type yes to save: ");
            if ask(&confirm).as_deref() != Some("yes") {
                return Err("Cancelled".into());
            }
            next.external_endpoint = Some(endpoint);
            next.bind = Some("127.0.0.1".into());
            next.discovery = false;
        }
        "auto" | "never" | "always" => {
            if config.relay_policy == "external" || config.external_endpoint.is_some() {
                let warning = if policy == "always" {
                    "Stop the tunnel agent first. Remove the tunnel and keep loopback-only listeners with LAN discovery off? Type yes: "
                } else {
                    "Stop the tunnel agent first. This can reveal your host address to players. Remove the tunnel and listen on all interfaces with LAN discovery off? Type yes: "
                };
                if ask(warning).as_deref() != Some("yes") {
                    return Err("Cancelled".into());
                }
                next.external_endpoint = None;
                next.tunnel_session_limit = None;
                next.bind = (policy == "always").then(|| "127.0.0.1".into());
                next.discovery = false;
            }
        }
        _ => return Err("Unknown relay policy".into()),
    }
    next.check_external()?;
    *config = next;
    Ok(())
}

/// Interactive dedicated server configuration and control menu (`async function menu()`).
/// Interactive top-level TUI menu porting `menu(dir, port)`.
///
/// Displays current `ServerConfig` values (server name, ports, visibility, master directory URL,
/// content directory, rotation) and lets the operator edit settings, start `serve()`, or enter
/// `admin_menu()`.
fn menu(directory: &Path, operator_port: u16) -> Result<(), String> {
    // The menu saves after every choice: a config.json it cannot read is reported, never
    // replaced with the defaults.
    let mut config = ServerConfig::load_checked(directory)
        .map_err(|e| format!("{e}\nFix or move the file; the menu does not overwrite it."))?;
    if !bfe_server::config::config_exists_in(directory) {
        config.save_to_dir(directory)?;
    }
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    loop {
        println!(
            "\nBattlefront Eternal Dedicated Server\n1  Server name: {}\n2  Data directory: {}\n3  Playlist: {}\n4  Online listing: {}\n5  Relay policy: {}\n6  Global bans: {}\n7  Show config file\n9  Live server admin\na  Bots: {}\n0  Start server\nq  Quit",
            config.name,
            if config.data.is_empty() {
                "(not configured)"
            } else {
                &config.data
            },
            config.rotation.join(", "),
            if config.online_notice_accepted {
                &config.master
            } else {
                "off"
            },
            config.relay_policy,
            if config.honor_global_bans { "on" } else { "off" },
            config.ai
        );
        let Ok(choice) = prompt(&mut handle, "Choice: ") else {
            break;
        };
        if choice == "q" {
            break;
        }
        if choice == "0" {
            config.save_to_dir(directory)?;
            if let Err(err) = serve(directory, operator_port, &cli::RuleFlags::default()) {
                eprintln!("{err}");
            }
            break;
        }
        match choice.as_str() {
            "1" => {
                if let Ok(name) = prompt(&mut handle, "Server name: ") {
                    let trimmed: String = name.trim().chars().take(80).collect();
                    if !trimmed.is_empty() {
                        config.name = trimmed;
                    }
                }
            }
            "2" => {
                if let Ok(d) = prompt(&mut handle, "Prepared game data directory: ") {
                    if !d.trim().is_empty() {
                        if config.scenarios.is_empty() && config.data.is_empty() && config.rotation == bfe_server::config::default_rotation() {
                            config.rotation = bfe_server::config::library_rotation(d.trim());
                        }
                        config.data = fs::canonicalize(d.trim())
                            .unwrap_or_else(|_| PathBuf::from(d.trim()))
                            .to_string_lossy()
                            .into_owned();
                    }
                }
            }
            "3" => {
                if let Ok(r) = prompt(
                    &mut handle,
                    "Comma-separated game/map:side:mode entries (for example swbf1/nab2:rep:conquest or swbf2/tat2:gcw:eli): ",
                ) {
                    let entries: Vec<String> = r
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !entries.is_empty() && entries.iter().all(|e| valid_playlist_entry(e)) {
                        if let Err(error) = config.replace_rotation(entries) {
                            println!("{error}. Edit the playlist and its scenarios together in config.json.");
                        }
                    } else {
                        println!("Invalid playlist entry.");
                    }
                }
            }
            "4" => {
                println!(
                    "Online play processes your IP for connectivity and abuse prevention. Independent hosts and relays process connection metadata. Location sharing remains off."
                );
                if let Ok(ans) = prompt(&mut handle, "Accept online processing? Type yes: ") {
                    config.online_notice_accepted = ans == "yes";
                    if config.online_notice_accepted {
                        if let Ok(u) = prompt(&mut handle, "Master URL: ") {
                            if !u.starts_with("https://") {
                                eprintln!("HTTPS required");
                            } else {
                                config.master = u;
                            }
                        }
                    }
                }
            }
            "5" => {
                if let Err(err) = edit_relay(&mut config, |label| prompt(&mut handle, label).ok()) {
                    eprintln!("{err}. Relay settings unchanged.");
                    continue;
                }
                if config.relay_policy == "external" {
                    println!("Forward UDP only to 127.0.0.1:{} (BFE_GAME_PORT overrides this port).", config.game_port.unwrap_or(18451));
                    println!("Tunnel players share a limit of {} sessions (tunnelSessionLimit).", config.tunnel_limit());
                    println!("Use option 4 for online listing. TURN may also carry game traffic.");
                }
            }
            "6" => {
                if let Ok(ans) = prompt(&mut handle, "Honor global bans? yes/no: ") {
                    config.honor_global_bans = ans == "yes";
                }
            }
            "7" => {
                if let Ok(pretty) = serde_json::to_string_pretty(&config.to_json_value()) {
                    println!("{pretty}");
                }
            }
            "9" => {
                let _ = admin_menu(&mut handle, directory, operator_port);
                config = ServerConfig::load_checked(directory)?;
                continue;
            }
            "a" => {
                if let Ok(mode) = prompt(&mut handle, "Bots: enhanced, classic, or off: ") {
                    if matches!(mode.as_str(), "enhanced" | "classic" | "off") {
                        config.ai = mode;
                    } else {
                        println!("Unknown bot mode {mode:?}: unchanged.");
                    }
                }
            }
            _ => {}
        }
        config.save_to_dir(directory)?;
    }
    Ok(())
}

/// Launch each round through the same admission, LAN and online setup.
/// rotate closes the previous listeners before invoking launch again;
/// the fresh host must advertise the token sent in the match notification.
fn launch_match(
    directory: &Path,
    config: &ServerConfig,
    operator: &Arc<OperatorStore>,
    control: &Arc<ServiceControl>,
    started_at: u64,
    start: bfe_server::local_server::MatchStart<'_>,
    // What the ended battle left: its game port, and this one if it was loaded meanwhile.
    (port, prepared): (Option<bfe_server::local_server::GamePort>, Option<PreparedBattle>),
) -> Result<(), String> {
    *control.status.write().unwrap_or_else(|e| e.into_inner()) = "loading".to_string();
    let identity = ServerIdentity::load(directory)?;
    let op_for_ban = Arc::clone(operator);
    // The game port separately checks its verified online snapshots on every path.
    let is_banned = move |peer_id: &str| op_for_ban.banned(peer_id);
    let op_for_score = Arc::clone(operator);
    let on_score =
        move |match_id: &str, id: &str, name: &str, kills: i64, deaths: i64, points: i64| {
            let _ = op_for_score.scores(
                match_id,
                &[bfe_server::operator::ScoreInput {
                    id: id.to_string(),
                    name: Some(name.to_string()),
                    kills,
                    deaths,
                    points,
                }],
            );
        };

    match LocalDedicatedServer::start_match(
        config,
        &identity,
        is_banned,
        on_score,
        start,
        port,
        prepared,
    ) {
        Ok(local) => {
            let family = local.family;
            let query = local.query.clone();
            let content = local.content.clone();
            let udp = Arc::clone(&local.udp);
            // The previous battle's announcement of this one stays until the online registration
            // names this battle too: a player who asks in between hears "next", never the old one.
            let announced = Arc::clone(&local.udp);
            let settle = move || {
                if let Ok(mut udp) = announced.lock() { udp.pending_match = None; }
            };
            *control.local.lock().unwrap_or_else(|e| e.into_inner()) = Some(local);
            *control.status.write().unwrap_or_else(|e| e.into_inner()) = "running".to_string();

            // When the operator has accepted the online processing notice, start `OnlineServer`
            // directory heartbeats and WebSocket rendezvous signaling (`if (config.onlineNoticeAccepted)`).
            if config.online_notice_accepted {
                let mut active_cfg = config.clone();
                let content_for_listing = content.clone();
                active_cfg.content = Some(content);
                let names = map_names(&config.data);
                // What the listing says of this battle is read once, as it starts: a heartbeat
                // never reads the mods' state again (an operator's change takes effect from the
                // next battle, as `/info` does) nor measures them on its own thread.
                let listed = browser_info_for_family(&active_cfg, family, &query, started_at, &names, now_unix_ms());
                let browser_fn = Arc::new(move || {
                    let mut info = listed.clone();
                    info.uptime = Some(now_unix_ms().saturating_sub(started_at) / 1000);
                    info
                });
                let kept = control.online.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(online) = kept {
                    online.next_battle(query, content_for_listing, active_cfg.rotation.clone(), browser_fn);
                    settle();
                    return Ok(());
                }
                let op_ban = Arc::clone(operator);
                let is_local_banned = Arc::new(move |id: &str| op_ban.banned(id));
                let contract_json = NetworkContract::current().to_json();
                match OnlineServer::new(
                    active_cfg,
                    directory,
                    &contract_json,
                    query,
                    Some(Arc::clone(&udp)),
                    browser_fn,
                    is_local_banned,
                ) {
                    Ok(online_srv) => {
                        let online_arc = Arc::new(online_srv);
                        match online_arc.start() {
                            Ok(()) => {
                                println!("Online server identity: {}", online_arc.id);
                                *control.online.lock().unwrap_or_else(|e| e.into_inner()) = Some(online_arc);
                            }
                            Err(err) => {
                                *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(err.clone());
                                eprintln!("Online registration: {err}");
                            }
                        }
                    }
                    Err(err) => {
                        if let Ok(mut game) = udp.lock() { game.directory_unavailable(config); }
                        *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(err.clone());
                        eprintln!("Online registration: {err}");
                    }
                }
            }
            settle();
        }
        Err(err) => {
            return Err(err);
        }
    }
    Ok(())
}

/// Use the effective listener settings for preflight, launch and fault recovery alike.
fn apply_environment(config: &mut ServerConfig) -> Result<(), String> {
    // Preserve the distinction between absent and unreadable overrides. In
    // particular, a non-Unicode password must never open a public tunnel game.
    let unreadable = std::cell::Cell::new(None);
    for bad in config.apply_env(|name| match std::env::var(name) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            unreadable.set(Some(name.to_owned()));
            None
        }
    }) {
        eprintln!("bfeserver: unusable environment value {bad}");
    }
    if config.relay_policy == "external" {
        if let Some(name) = unreadable.take() {
            return Err(format!("Invalid {name} for external routing"));
        }
    }
    config.check_external()
}

/// Has `SIGINT` and `SIGTERM` ask for a shutdown instead of ending the program.
fn catch_signals() {
    // SAFETY: `handle_signal` is an `extern "C"` function that only performs an atomic store to
    // `SHUTDOWN_REQUESTED`, which is async-signal-safe under POSIX for `SIGINT` and `SIGTERM`.
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
    }
}

/// Runs the headless dedicated server (`bfeserver --serve` or the menu's Start server).
fn serve(directory: &Path, operator_port: u16, rules: &cli::RuleFlags) -> Result<(), String> {
    catch_signals();

    let started_at = now_unix_ms();
    // Why no match can start, for stderr and the health page; `fault` when the config is broken.
    let mut not_started: Option<(&str, String)> = None;
    let mut config = match ServerConfig::load_for_data(directory, std::env::var("BFE_DATA_DIR").ok()) {
        Ok(config) => {
            for line in config.unknown_settings() {
                eprintln!("bfeserver: {}: {line}", bfe_server::config::config_path_in(directory).display());
            }
            config
        }
        Err(err) => {
            not_started = Some(("fault", err));
            ServerConfig::default()
        }
    };
    config.replay_directory=Some(directory.join("replays"));
    if not_started.is_none() {
        if let Err(error) = apply_environment(&mut config)
            .and_then(|()| config.moderation.check_online(config.online_notice_accepted))
        {
            not_started = Some(("fault", error));
        }
    }
    // Whether the config file loaded; a broken one serves the defaults but never records players.
    let config_loaded = not_started.is_none();
    rules.apply(&mut config);
    // The gate is never read from a file: it is the one this program was built
    // with, which plays both games.
    config.gate = bfe_family::Gate::BUILT;
    // A game this build cannot play is refused before anything else, even before
    // the content folder is known (the same check admission makes).
    if not_started.is_none() {
        if let Err(err) = bfe_server::config::check_families(&config.rotation, config.gate) {
            not_started = Some(("fault", err));
        }
    }
    if not_started.is_none() && config.data.trim().is_empty() {
        not_started = Some((
            "setup",
            format!(
                "no prepared game data yet. Run the server archive's install-server.sh with --game set to either installation or the folder holding both games to prepare it, or set \"data\" in {} (or BFE_DATA_DIR) to a folder of game files Battlefront Eternal prepared for Battlefront (2004), Battlefront II (2005) or both",
                bfe_server::config::config_path_in(directory).display()
            ),
        ));
    }
    eprintln!("bfeserver: state directory {}", directory.display());
    let operator = Arc::new(OperatorStore::open(directory).map_err(|err| {
        format!(
            "bfeserver can't write its state folder {} ({err}). Run it as the user that owns that folder, or set BFE_STATE_DIR to a folder it can write.",
            directory.display()
        )
    })?);
    // Who plays: journal lines and operator.sqlite rows, written off the world thread
    // (`recordPlayers`), by a recorder that starts only after the store has made the file.
    let mut players_handle = if bfe_server::players::wanted(config_loaded, config.record_players, operator.is_open()) {
        bfe_server::players::install(directory)
    } else {
        None
    };

    let control = Arc::new(ServiceControl {
        started_at,
        status: RwLock::new("setup".to_string()),
        error: RwLock::new(None),
        warnings: RwLock::default(),
        local: Mutex::new(None),
        online: Mutex::new(None),
        restart_requested: AtomicBool::new(false),
        rotating: AtomicBool::new(false),
        battles: Mutex::default(),
        voting: AtomicBool::new(false),
        vote_closed: AtomicBool::new(false),
    });

    // Bind loopback `/admin` and `/healthz` before launching the world so health probes work during `"setup"` and `"loading"`.
    let mut op_http = OperatorHttpServer::start(
        operator_port,
        directory,
        Arc::clone(&operator),
        Arc::clone(&control) as Arc<dyn OperatorControl>,
    )?;

    if not_started.is_none() {
        rotation::randomize_order(&mut config, rotation::random_below);
        rotation::skip_missing_first(&mut config);
        *control.warnings.write().unwrap_or_else(|e| e.into_inner()) = bfe_server::stale_data::warn(&config, directory);
    }
    control.battles().config = config.clone();
    if let Some((status, why)) = not_started {
        *control.status.write().unwrap_or_else(|e| e.into_inner()) = status.to_string();
        *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(why.clone());
        eprintln!("bfeserver: not hosting a match: {why}");
    } else if let Err(err) =
        launch_match(directory, &config, &operator, &control, started_at, bfe_server::local_server::MatchStart::New(None), (None, None))
    {
        *control.status.write().unwrap_or_else(|e| e.into_inner()) = "fault".to_string();
        *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(err.clone());
        eprintln!("bfeserver: not hosting a match: {}", plain_admission(&err, &config));
    }

    println!("bfeserver service started; control menu: bfeserver");
    let _ = io::stdout().flush();

    let mut active_config = config;
    let mut last_recovery = None;
    // The announced battle, loading while the results of the one before are up.
    let mut preparing: Option<Preparing> = None;
    let mut prepared: Option<(String, PreparedBattle)> = None;
    // The vote for it, before it is announced.
    let mut voting: Option<rotation::vote::Voting> = None;
    while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
        let now = std::time::Instant::now();
        let restart = control.restart_requested.swap(false, Ordering::AcqRel);
        if control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(LocalDedicatedServer::worker_stopped) {
            *control.status.write().unwrap_or_else(|e| e.into_inner()) = "fault".into();
            let online = control.online.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(online) = online { online.close(); }
            let previous = control.local.lock().unwrap_or_else(|e| e.into_inner()).take();
            drop(previous);
            (preparing, prepared) = (None, None);
            voting = None;
            control.voting.store(false, Ordering::Release);
            control.battles().rotation.abandon();
            control.rotating.store(false, Ordering::Release);
            if last_recovery.is_some_and(|at| now.duration_since(at) < Duration::from_secs(60)) {
                let error = "battle stopped twice within one minute; use restart after correcting the server configuration";
                eprintln!("bfeserver: {error}");
                *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(error.into());
            } else {
                last_recovery = Some(now);
                eprintln!("bfeserver: battle stopped unexpectedly; restarting with a fresh world and sessions");
                *control.error.write().unwrap_or_else(|e| e.into_inner()) = None;
                if let Err(err) = launch_match(directory, &active_config, &operator, &control, started_at,
                    bfe_server::local_server::MatchStart::New(None), (None, None)) {
                    eprintln!("bfeserver: battle recovery failed: {err}");
                    *control.status.write().unwrap_or_else(|e| e.into_inner()) = "fault".into();
                    *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(err);
                }
            }
            continue;
        }
        if restart && control.status() == "fault" {
            let retry = ServerConfig::load_checked(directory).and_then(|mut saved| {
                for line in saved.unknown_settings() {
                    eprintln!("bfeserver: {}: {line}", bfe_server::config::config_path_in(directory).display());
                }
                apply_environment(&mut saved)?;
                saved.moderation.check_online(saved.online_notice_accepted)?;
                rules.apply(&mut saved);
                saved.gate = bfe_family::Gate::BUILT;
                bfe_server::config::check_families(&saved.rotation, saved.gate)?;
                // As at startup: the random order, then an initial entry with content.
                rotation::randomize_order(&mut saved, rotation::random_below);
                rotation::skip_missing_first(&mut saved);
                *control.warnings.write().unwrap_or_else(|e| e.into_inner()) = bfe_server::stale_data::warn(&saved, directory);
                if !saved.record_players {
                    bfe_server::players::close(players_handle.take());
                } else if players_handle.is_none() && bfe_server::players::wanted(true, saved.record_players, operator.is_open()) {
                    players_handle = bfe_server::players::install(directory);
                }
                launch_match(directory, &saved, &operator, &control, started_at,
                    bfe_server::local_server::MatchStart::New(None), (None, None))?;
                *control.battles() = Battles { config: saved.clone(), rotation: Default::default() };
                active_config = saved;
                Ok(())
            });
            control.rotating.store(false, Ordering::Release);
            match retry {
                Ok(()) => {
                    last_recovery = None;
                    *control.error.write().unwrap_or_else(|e| e.into_inner()) = None;
                    eprintln!("bfeserver: operator restarted the battle");
                }
                Err(error) => {
                    eprintln!("bfeserver: operator restart failed: {error}");
                    *control.status.write().unwrap_or_else(|e| e.into_inner()) = "fault".into();
                    *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(error);
                }
            }
            continue;
        }
        let finished = control
            .local
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|local| local.finished.load(Ordering::Acquire));
        // The players choose first, where the host lets them. The operator's restart ends their vote.
        let mut decision = rotation::vote::Decision::Scheduled;
        if finished && !restart {
            if voting.is_none() {
                let battles = control.battles();
                voting = control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                    .and_then(|local| rotation::vote::Voting::new(local, &battles.config, &battles.rotation, now));
                control.vote_closed.store(false, Ordering::Release);
                control.voting.store(voting.is_some(), Ordering::Release);
            }
            if let Some(vote) = &mut voting {
                let Some(choice) = vote.advance(now, control.vote_closed.load(Ordering::Acquire)) else {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                };
                decision = choice;
            }
        }
        voting = None;
        // Reading the maps for a vote takes its time.
        let now = std::time::Instant::now();
        // Schedule under the same lock as operator changes. Release it while loading the world.
        let mut battles = control.battles();
        let Battles { config, rotation } = &mut *battles;
        if !rotation.pending() && (restart || finished) {
            // The players' choice, or where they had none or it cannot be announced the rotation's own.
            let voted = match decision {
                rotation::vote::Decision::Selected(slot) if !restart => rotation.selected(config, slot, now).is_ok(),
                _ => false,
            };
            let next = if voted { rotation.announced().ok_or_else(|| "No battle was scheduled".to_string()) } else { rotation.schedule(config, !restart, now) };
            match next {
                Ok(next) => {
                    control.rotating.store(true, Ordering::Release);
                    if let Some(local) = control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        next.announce(local);
                        // With nobody there to wait, the finished world is freed before the next loads.
                        let watched = local.udp.lock().is_ok_and(|udp| !udp.peers.is_empty());
                        if next.after_a_battle() && watched {
                            if room_for_two() {
                                match Preparing::start(&next.config, next.family, &next.token, &next.query) {
                                    Ok(started) => preparing = Some(started),
                                    Err(err) => eprintln!("battle rotation: {err}"),
                                }
                            } else {
                                eprintln!("battle rotation: too little free memory to load the next battle during the results");
                            }
                        }
                    }
                    eprintln!(
                        "battle rotation scheduled: query={} delayMs={}",
                        next.query, next.delay_ms
                    );
                }
                Err(err) => {
                    control.rotating.store(false, Ordering::Release);
                    *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(err.clone());
                    eprintln!("battle rotation failed: {err}");
                }
            }
        }
        control.voting.store(false, Ordering::Release);
        if rotation.pending() {
            if let Some(local) = control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                if local.everyone_ready() && rotation.hasten(now + Duration::from_millis(READY_DELAY_MS.into())) {
                    local.hasten_match(READY_DELAY_MS);
                    eprintln!("battle rotation: every player is ready");
                }
            }
        }
        if let Some(done) = preparing.take_if(|p| p.done()) {
            let token = done.token.clone();
            match done.take() {
                Ok(battle) => prepared = Some((token, battle)),
                Err(err) => {
                    eprintln!("battle rotation: the next battle did not load during the results: {err}");
                    // The old battle is still up: the one after it is announced instead. With no
                    // other the start below tries it once more.
                    if let (Some(next), Some(local)) = (rotation.pass_over(config, now), control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref()) {
                        next.announce(local);
                        eprintln!("battle rotation: {} comes instead, delayMs={}", next.query, next.delay_ms);
                        if room_for_two() {
                            preparing = Preparing::start(&next.config, next.family, &next.token, &next.query).ok();
                        }
                    }
                }
            }
        }
        // A mod of the next battle updated and not prepared again yet holds that battle back (the
        // one ending keeps the game port and shows its end) until it is prepared, rather than
        // closing the port on a refused start.
        let ready = match rotation.ready(now).and_then(|next| next.config.unprepared_update()) {
            Some(stale) => {
                let wait = format!(
                    "waiting to start the next battle: mod '{}' was updated and is not prepared yet (bfeserver mods prepare {})",
                    stale.name, stale.id
                );
                let mut error = control.error.write().unwrap_or_else(|e| e.into_inner());
                if error.as_deref() != Some(wait.as_str()) {
                    eprintln!("battle rotation {wait}");
                    *error = Some(wait);
                }
                rotation.postpone(now + Duration::from_secs(10));
                // It was loaded, if at all, from the files before the update.
                (preparing, prepared) = (None, None);
                None
            }
            // Its world is still loading: the ended battle keeps the port and its results stay up.
            None if rotation.ready(now).is_some() && preparing.is_some() => {
                if let Some(local) = control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    local.next_battle_loading();
                }
                None
            }
            None => rotation.ready(now).cloned(),
        };
        drop(battles);
        if let Some(mut next) = ready {
            let mut prepared = prepared.take().filter(|(token, _)| *token == next.token).map(|(_, battle)| battle);
            *control.status.write().unwrap_or_else(|e| e.into_inner()) = "loading".to_string();
            // No old snapshot baseline or own-player mapping crosses rounds, but the game port
            // outlives the battle (the next battle takes it over), and so do the online
            // registration, its signalling connection and its relay allocations.
            let online = control.online.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(online) = online {
                online.hold_relays();
            }
            let mut port = control.local.lock().unwrap_or_else(|e| e.into_inner()).take().map(LocalDedicatedServer::hand_over);
            loop {
                if next.voted && prepared.is_none() {
                    // A later battle that went missing is no reason to refuse the chosen one.
                    let _ = rotation::vote::keep_available(&mut next.config);
                }
                let started = launch_match(
                    directory,
                    &next.config,
                    &operator,
                    &control,
                    started_at,
                    bfe_server::local_server::MatchStart::Announced {
                        family: next.family, token: &next.token, query: &next.query,
                    },
                    (port.take(), prepared.take()),
                );
                let err = match started {
                    Ok(()) => {
                        control.battles().rotation.take_ready(now);
                        active_config = next.config;
                        eprintln!("battle rotation ready: query={}", next.query);
                        let mut error = control.error.write().unwrap_or_else(|e| e.into_inner());
                        if error.as_deref().is_some_and(|text| text.starts_with("waiting to start the next battle")) {
                            *error = None;
                        }
                        break;
                    }
                    Err(err) => err,
                };
                // The handover closed the old battle. Its registration still owns the
                // game socket, which a restart from fault must be able to bind again.
                let online = control.online.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(online) = online { online.close(); }
                eprintln!("battle rotation admission failed: {err}");
                // A battle the players voted for was not on the operator's schedule: one that could
                // not be loaded beside the results, for want of memory, gives way to the schedule.
                if next.voted {
                    let mut battles = control.battles();
                    let Battles { config, rotation } = &mut *battles;
                    if let Some(other) = rotation.pass_over(config, now) {
                        next = other.clone();
                        rotation.postpone(now);
                        eprintln!("battle rotation: {} comes instead", next.query);
                        continue;
                    }
                }
                *control.status.write().unwrap_or_else(|e| e.into_inner()) = "fault".to_string();
                *control.error.write().unwrap_or_else(|e| e.into_inner()) = Some(err);
                control.battles().rotation.abandon();
                break;
            }
            control.rotating.store(false, Ordering::Release);
        }
        thread::sleep(Duration::from_millis(50));
    }

    // Record graceful shutdown and unregistration (`shutdown()`) so `<state>/hosting.log`
    // captures the unregistration of online directory and LAN discovery listeners when `HostController::stop`
    // (`POST /admin {"action": "stop"}` on the operator HTTP endpoint) or `SIGINT`/`SIGTERM` terminates the service.
    // A signal stops the service too: say so on `/admin` and `/healthz` while it winds down.
    *control.status.write().unwrap_or_else(|e| e.into_inner()) = "stopping".to_string();
    println!("bfeserver stopping: unregistering service and closing sessions");
    if let Some(local) = control.local.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        local.announce_system("This server is shutting down.");
    }
    // Step 1: If registered with the online master directory, send `DELETE /v1/servers/:id` and close the signaling WebSocket.
    let online = control.online.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(online) = online {
        online.close();
        println!("bfeserver unregistered from online master directory");
    }
    // Step 2: Stop the 60 Hz world tick thread, `BFE-LAN/1` UDP discovery responder, `/info` HTTP listener, and UDP game port.
    if let Some(mut local) = control.local.lock().unwrap_or_else(|e| e.into_inner()).take() {
        local.close();
        println!("bfeserver unregistered local game and LAN discovery listeners");
    }
    // Step 3: Close the loopback `/admin` + `/healthz` listener, drain player records, and flush `operator.sqlite` (`OperatorStore::close`).
    op_http.close();
    bfe_server::players::close(players_handle);
    operator.close();
    println!("bfeserver stopped");
    let _ = io::stdout().flush();
    Ok(())
}

/// Check the same library and playlist the service will open before switching releases.
fn check_saved_content(directory: &Path) -> Result<(), String> {
    use bfe_server::config::{battle_digest, config_exists_in, entry_has_content_with, entry_root, rotation_family};
    if !config_exists_in(directory) {
        return Err(format!("No config.json under {}", directory.display()));
    }
    let mut config = ServerConfig::load_for_data(directory, std::env::var("BFE_DATA_DIR").ok())?;
    apply_environment(&mut config)?;
    rotation::skip_missing_first(&mut config);
    // Before the check: older data can be why it fails. The data still plays, so the answer stays the same.
    bfe_server::stale_data::warn(&config, directory);
    let checked = config.check()?;
    let mods = config.mods_path();
    for (index, (entry, query)) in checked.rotation.iter().zip(&checked.queries).enumerate() {
        if index == 0 && checked.fingerprint.is_some() {
            continue;
        }
        if entry_has_content_with(&config.data, &mods, entry, &config.ai) {
            battle_digest(&entry_root(&mods, &checked.library, entry, &config.ai), rotation_family(entry), query)?;
        }
    }
    Ok(())
}

/// The allocator setting the server runs under: glibc gives threads their own malloc
/// arenas, and every battle is built on a new battle thread, so a finished battle's freed
/// memory stayed resident in an arena the next battle did not use (hundreds of MB at each
/// battle change while players were connected). Two arenas serve the server's few threads.
/// None when the setting, or another arena limit, is already in place, or when this
/// process is already the one restart.
#[cfg(any(test, all(target_os = "linux", target_env = "gnu")))]
fn arena_tunables(existing: Option<&str>, restarted: bool) -> Option<String> {
    if restarted {
        return None;
    }
    match existing {
        Some(text) if text.contains("glibc.malloc.arena_max") => None,
        Some(text) if !text.is_empty() => Some(format!("{text}:glibc.malloc.arena_max=2")),
        _ => Some("glibc.malloc.arena_max=2".to_string()),
    }
}

/// Set on the one restart. The loader can drop GLIBC_TUNABLES from the environment (a
/// program started with file capabilities or set-id runs in its secure mode), so the
/// restart is recognised by this mark rather than by the setting surviving.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const ARENA_RESTART_MARK: &str = "BFE_SERVER_ARENA_RESTART";

/// glibc reads its tunables only at start: run this program again, once, with them.
/// If the server cannot run itself again it carries on without the limit.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn limit_allocator_arenas() {
    use std::os::unix::process::CommandExt;
    let restarted = std::env::var_os(ARENA_RESTART_MARK).is_some();
    let Some(tunables) = arena_tunables(std::env::var("GLIBC_TUNABLES").ok().as_deref(), restarted) else {
        return;
    };
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let mut args = std::env::args_os();
    let name = args.next().unwrap_or_else(|| program.clone().into_os_string());
    let error = std::process::Command::new(&program)
        .arg0(name)
        .args(args)
        .env("GLIBC_TUNABLES", tunables)
        .env(ARENA_RESTART_MARK, "1")
        .exec();
    eprintln!("bfeserver: running without the allocator arena limit: {error}");
}

/// CLI entry point: parses the flags in `bfe_server::cli::USAGE` and dispatches.
fn main() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    limit_allocator_arenas();
    let cli = match cli::parse(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("bfeserver: {err}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    match cli.command {
        Command::Help => {
            print!("{}", cli::USAGE);
            return;
        }
        Command::Version => {
            println!("bfeserver 0.1.0 (pre-release)");
            return;
        }
        Command::MissionRecorder(arguments) => {
            if let Err(error) = bfe_script::tool::run(&arguments) {
                eprintln!("bfeserver: {error}");
                std::process::exit(1);
            }
            return;
        }
        Command::Players(since) => {
            match bfe_server::players::report(&cli.dir.unwrap_or_else(state_dir), since.as_deref()) {
                Ok(text) => print!("{text}"),
                Err(error) => {
                    eprintln!("bfeserver: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Command::CheckContent => {
            if let Err(error) = check_saved_content(&cli.dir.unwrap_or_else(state_dir)) {
                eprintln!("bfeserver: {error}");
                std::process::exit(1);
            }
            return;
        }
        Command::Contract => {
            println!("{}", NetworkContract::current().to_json());
            return;
        }
        Command::Mods(arguments) => {
            let cancel = bfe_desktop::mods::CancelToken::new();
            let outcome = bfe_server::mods_cli::parse(&arguments).and_then(|args| {
                if args.command.can_stop() {
                    // Ctrl+C stops it where it can go on, not in the middle of a file.
                    catch_signals();
                    let stop = cancel.clone();
                    std::thread::spawn(move || {
                        while !SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        stop.cancel();
                    });
                }
                bfe_server::mods_cli::run(&cli.dir.clone().unwrap_or_else(state_dir), args, &cancel, &mut std::io::stdout())
            });
            if let Err(error) = outcome {
                eprintln!("bfeserver: {error}");
                if error.starts_with("unknown") || error.starts_with("missing") || error.starts_with("name ") {
                    eprintln!("\n{}", bfe_server::mods_cli::USAGE);
                }
                std::process::exit(1);
            }
            return;
        }
        _ => {}
    }

    let rules = cli.rules.clone();
    let directory = cli.dir.unwrap_or_else(state_dir);
    let _ = fs::create_dir_all(&directory);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&directory, fs::Permissions::from_mode(0o700));
    }

    let operator_port = match cli::operator_port(std::env::var("PORT").ok()) {
        Ok(port) => port,
        Err(err) => {
            eprintln!("bfeserver: {err}");
            std::process::exit(2);
        }
    };

    match cli.command {
        Command::Admin(raw_json) => {
            let cmd: Value = match serde_json::from_str(&raw_json) {
                Ok(v) => v,
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            };
            match operator_request(&directory, &cmd, operator_port) {
                Ok(resp) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&resp).unwrap_or_else(|_| "{}".to_string())
                    );
                }
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }
        Command::Serve => {
            if let Err(err) = serve(&directory, operator_port, &rules) {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        _ => {
            if let Err(err) = menu(&directory, operator_port) {
                eprintln!("bfeserver: {err}");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(config: &mut ServerConfig, answers: &[&str]) -> Result<(), String> {
        let mut answers = answers.iter();
        edit_relay(config, |_| answers.next().map(|answer| answer.to_string()))
    }

    #[test]
    fn tunnel_menu_updates_listener_and_policy_together_without_enabling_listing() {
        let mut config = ServerConfig::default();
        let before = config.to_json_value();
        for answers in [&["external"][..], &["external", "127.0.0.1:12"], &["external", "8.8.8.8:31143", "no"], &["unknown"]] {
            assert!(edit(&mut config, answers).is_err());
            assert_eq!(config.to_json_value(), before);
        }
        edit(&mut config, &["external", " 8.8.8.8:31143 ", "yes"]).unwrap();
        assert_eq!(config.relay_policy, "external");
        assert_eq!(config.external_endpoint, Some("8.8.8.8:31143".parse().unwrap()));
        assert_eq!(config.bind.as_deref(), Some("127.0.0.1"));
        assert!(!config.discovery && !config.online_notice_accepted);
    }

    #[test]
    fn leaving_a_tunnel_needs_confirmation_and_removes_the_endpoint() {
        for policy in ["auto", "never", "always"] {
            let mut config = ServerConfig::default();
            edit(&mut config, &["external", "8.8.8.8:31143", "yes"]).unwrap();
            config.tunnel_session_limit = Some(16);
            let before = config.to_json_value();
            assert!(edit(&mut config, &[policy, "no"]).is_err());
            assert_eq!(config.to_json_value(), before);
            edit(&mut config, &[policy, "yes"]).unwrap();
            assert_eq!(config.relay_policy, policy);
            assert_eq!(config.bind.as_deref(), (policy == "always").then_some("127.0.0.1"));
            assert!(!config.discovery);
            let saved = config.to_json_value();
            assert!(saved.get("externalEndpoint").is_none());
            ServerConfig::from_json_value(&saved).unwrap().check_external().unwrap();
        }
    }

    #[test]
    fn the_arena_limit_joins_other_allocator_settings_once() {
        assert_eq!(arena_tunables(None, false).as_deref(), Some("glibc.malloc.arena_max=2"));
        assert_eq!(arena_tunables(Some(""), false).as_deref(), Some("glibc.malloc.arena_max=2"));
        assert_eq!(
            arena_tunables(Some("glibc.malloc.tcache_count=4"), false).as_deref(),
            Some("glibc.malloc.tcache_count=4:glibc.malloc.arena_max=2")
        );
        // After the restart, or when the operator chose a limit, nothing changes.
        assert_eq!(arena_tunables(Some("glibc.malloc.arena_max=2"), false), None);
        assert_eq!(arena_tunables(Some("glibc.malloc.arena_max=6:glibc.malloc.tcache_count=4"), false), None);
        // The restarted program stops even when the loader removed the setting it was given.
        assert_eq!(arena_tunables(None, true), None);
        assert_eq!(arena_tunables(Some("glibc.malloc.tcache_count=4"), true), None);
    }

    #[test]
    fn a_stop_request_reports_stopping_at_once() {
        let control = ServiceControl {
            started_at: 0,
            status: RwLock::new("running".to_string()),
            error: RwLock::new(None),
            warnings: RwLock::default(),
            local: Mutex::new(None),
            online: Mutex::new(None),
            restart_requested: AtomicBool::new(false),
            rotating: AtomicBool::new(false),
            battles: Mutex::default(),
            voting: AtomicBool::new(false),
            vote_closed: AtomicBool::new(false),
        };
        assert_eq!(control.status(), "running");
        control.stop();
        // Before the service loop has even seen the request.
        assert_eq!(control.status(), "stopping");
        assert!(SHUTDOWN_REQUESTED.load(Ordering::SeqCst));
    }

    #[test]
    fn start_up_problems_read_in_plain_words() {
        let config = ServerConfig { data: String::new(), rotation: vec!["zzz9".to_string()], ..ServerConfig::default() };
        let said = plain_admission("invalid rotation entry: zzz9", &config);
        assert!(said.starts_with("the playlist names \"zzz9\", which is not a battle"), "{said}");
        assert!(plain_admission("rotation must contain at least one map", &config).starts_with("the playlist is empty."));
        assert_eq!(plain_admission("something else", &config), "something else");
    }
}
