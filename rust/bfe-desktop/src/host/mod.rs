//! Detached local server host controller (`HostController`) for `bfe-desktop`.

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bfe_content::layout::family_dir;
use bfe_family::{swbf2, GameFamily};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Default loopback TCP port for the hosted server's `/admin` and `/healthz` HTTP listener
/// (`const ADMIN_PORT = port('BFE_HOST_ADMIN_PORT', 18460)` in the desktop host).
pub const DEFAULT_ADMIN_PORT: u16 = 18460;

/// Default UDP gameplay and TCP `/info` port for a client-hosted server
/// (`const GAME_PORT = port('BFE_HOST_GAME_PORT', 18461)` in the desktop host).
pub const DEFAULT_GAME_PORT: u16 = 18461;

/// Maximum human player count allowed in a hosted match
/// (`MAX_MATCH_PLAYERS = 64`, imported by the desktop host).
pub const MAX_MATCH_PLAYERS: u32 = 64;

/// Maximum size in bytes (`8 MiB`) of `<state_root>/hosting.log` before `start()` truncates it
/// (`statSync(log).size > 8388608` in `createHostController` in the desktop host).
pub const LOG_ROTATE_BYTES: u64 = 8_388_608;

/// Default master directory URL written to `<state_root>/config.json`
/// (`master: 'https://online.battlefronteternal.com'` in `createHostController` in the desktop host).
pub const DEFAULT_MASTER_URL: &str = "https://online.battlefronteternal.com";

/// Default readiness poll count (`for (let i = 0; i < 120; i++)` in the desktop host).
pub const DEFAULT_READY_POLL_ATTEMPTS: usize = 120;

/// Default interval in milliseconds between readiness polls (`setTimeout(resolve, 500)` in the desktop host).
pub const DEFAULT_READY_POLL_INTERVAL_MS: u64 = 500;

/// Default loopback HTTP request timeout in milliseconds (`AbortSignal.timeout(3000)` in the desktop host).
pub const DEFAULT_HTTP_TIMEOUT_MS: u64 = 3000;

/// The longest `stop()` and `start()` wait for a stopping server's `/admin` to close (it closes last,
/// after the server has unregistered from the online directory and closed its sessions).
const STOP_WAIT: Duration = Duration::from_secs(20);
/// A change of battle: the server reads the chosen one's content before it answers.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(30);
/// No answer from the hosted server's operator endpoint.
pub const CANNOT_MANAGE: &str = "Cannot manage the hosted server";
/// How often that wait asks.
const STOP_POLL: Duration = Duration::from_millis(100);

/// Windows `DETACHED_PROCESS` creation flag (`0x00000008`), detaching the child from the parent's console.
pub const WINDOWS_DETACHED_PROCESS: u32 = 0x0000_0008;

/// Windows `CREATE_NEW_PROCESS_GROUP` creation flag (`0x00000200`), isolating `Ctrl+C` / console signals.
pub const WINDOWS_CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Windows `CREATE_NO_WINDOW` creation flag (`0x08000000`), preventing a console window from appearing
/// (`windowsHide: true` in the desktop host).
pub const WINDOWS_CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Combined Win32 process creation flags used when spawning `bfeserver.exe` on Windows so the
/// server runs detached in the background without flashing a console window.
pub const WINDOWS_HOST_CREATION_FLAGS: u32 =
    WINDOWS_DETACHED_PROCESS | WINDOWS_CREATE_NEW_PROCESS_GROUP | WINDOWS_CREATE_NO_WINDOW;

/// Resolves a TCP/UDP port from an environment variable map, falling back to `fallback` when the
/// variable is unset, non-numeric, or outside `1..=65535`
/// (`const port = (name, fallback) => ...` in the desktop host).
pub fn resolve_port_from_env(env_map: &BTreeMap<String, String>, name: &str, fallback: u16) -> u16 {
    // Parse the environment variable as an integer in 1..=65535 (`value > 0 && value < 65536`).
    env_map
        .get(name)
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .and_then(|val| {
            if (1..=65535).contains(&val) {
                Some(val as u16)
            } else {
                None
            }
        })
        .unwrap_or(fallback)
}

/// Resolves the loopback operator HTTP port (`BFE_HOST_ADMIN_PORT`, default `18460`)
/// (`ADMIN_PORT` in the desktop host).
pub fn resolve_admin_port(env_map: &BTreeMap<String, String>) -> u16 {
    // Delegate to `resolve_port_from_env` with `DEFAULT_ADMIN_PORT` (18460).
    resolve_port_from_env(env_map, "BFE_HOST_ADMIN_PORT", DEFAULT_ADMIN_PORT)
}

/// Resolves the hosted game UDP and `/info` TCP port (`BFE_HOST_GAME_PORT`, default `18461`)
/// (`GAME_PORT` in the desktop host).
pub fn resolve_game_port(env_map: &BTreeMap<String, String>) -> u16 {
    // Delegate to `resolve_port_from_env` with `DEFAULT_GAME_PORT` (18461).
    resolve_port_from_env(env_map, "BFE_HOST_GAME_PORT", DEFAULT_GAME_PORT)
}

/// Resolves the path to the bundled `bfeserver` binary (`bfeserver` on Unix, `bfeserver.exe` on Windows).
pub fn resolve_server_executable(
    env_map: &BTreeMap<String, String>,
    current_exe: Option<&Path>,
    project_root: Option<&Path>,
) -> PathBuf {
    // Check explicit environment override first (`BFE_HOST_SERVER_BIN`).
    if let Some(custom) = env_map.get("BFE_HOST_SERVER_BIN") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    // Select the platform-appropriate binary filename (`bfeserver.exe` on Windows, `bfeserver` on Unix).
    let bin_name = if cfg!(windows) {
        "bfeserver.exe"
    } else {
        "bfeserver"
    };

    let mut candidates = Vec::new();

    // Check alongside the running executable (`stage.py` places `bfeserver` next to `bfe-client`).
    if let Some(exe) = current_exe {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(bin_name));
        }
    }

    // Check workspace build directories (`rust/target/release` and `rust/target/debug`).
    if let Some(root) = project_root {
        candidates.push(root.join("rust").join("target").join("release").join(bin_name));
        candidates.push(root.join("rust").join("target").join("debug").join(bin_name));
        candidates.push(root.join("target").join("release").join(bin_name));
        candidates.push(root.join("target").join("debug").join(bin_name));
    }

    // Check standard Linux packaged locations from `build/native/linux.py`.
    if !cfg!(windows) {
        candidates.push(PathBuf::from("/opt/Battlefront Eternal/bfeserver"));
        candidates.push(PathBuf::from("/usr/bin/bfeserver"));
    }

    // Return the first candidate path that exists as a regular file on disk.
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }

    // Return the first candidate (sibling of `current_exe` or default binary name) so
    // `HostController::start` reports the missing-runtime error cleanly if nothing exists.
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(bin_name))
}

/// Visibility mode for a client-hosted server (`options.mode` in the desktop host).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostMode {
    /// Private / LAN-only server (`onlineNoticeAccepted: false`, `relayPolicy: "never"`).
    Lan,
    /// Publicly listed server registered with the online master directory (`onlineNoticeAccepted: true`).
    Public,
}

impl HostMode {
    /// Returns the wire/config string (`"lan"` or `"public"`).
    pub fn as_str(self) -> &'static str {
        // Match the exact mode strings validated in `createHostController.start` (the desktop host).
        match self {
            Self::Lan => "lan",
            Self::Public => "public",
        }
    }

    /// Parses `"lan"` or `"public"` (also accepting `"private"` as an alias for `Lan`).
    pub fn parse(value: &str) -> Option<Self> {
        // Normalize case and whitespace before matching `"lan"` / `"private"` or `"public"`.
        match value.trim().to_ascii_lowercase().as_str() {
            "lan" | "private" => Some(Self::Lan),
            "public" => Some(Self::Public),
            _ => None,
        }
    }
}

/// TURN relay policy for a hosted server (`options.relay` in the desktop host).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayPolicy {
    /// Automatically use TURN relay fallback when direct UDP hole-punching fails (`"auto"`).
    Auto,
    /// Route all player traffic exclusively through TURN relays (`"always"`).
    Always,
    /// Disable TURN relay usage (`"never"`).
    Never,
}

impl RelayPolicy {
    /// Returns the configuration string (`"auto"`, `"always"`, or `"never"`).
    pub fn as_str(self) -> &'static str {
        // Match the exact `relayPolicy` strings accepted by `ServerConfig` (`bfe-server/src/config.rs`).
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    /// Parses `"auto"`, `"always"`, or `"never"`.
    pub fn parse(value: &str) -> Option<Self> {
        // Normalize case and whitespace before matching `"auto"`, `"always"`, or `"never"`.
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "always" => Some(Self::Always),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

/// Bot difficulty preset from the `SET GAME OPTIONS` screen (`rust/bfe-shell/src/screens.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiDifficulty {
    /// Easy bot difficulty.
    Easy,
    /// Medium (default) bot difficulty.
    Medium,
    /// Hard bot difficulty.
    Hard,
}

/// Team assignment rule from the `SET GAME OPTIONS` screen (`rust/bfe-shell/src/screens.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TeamAssignment {
    /// Automatically assign joining players to balance teams (`autoAssignTeams: true`).
    AutoAssign,
    /// Allow joining players to choose their faction (`autoAssignTeams: false`).
    PlayerSelect,
}

/// Game and network options passed to [`HostController::start`], combining the desktop host
/// host dialog options (and the desktop host) with the
/// native client's `SET GAME OPTIONS` screen (`rust/bfe-shell/src/screens.rs`).
///
/// Written by the serializer below, which writes what these attributes say,
/// except that a 2004 host writes neither `family` nor `gameMode`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostOptions {
    /// Server display name (`1..=80` non-whitespace characters; `options.name` in the desktop host).
    pub name: String,
    /// Server visibility (`HostMode::Lan` for private/LAN, `HostMode::Public` for master listing).
    pub mode: HostMode,
    /// Primary map identifier matching `^[a-z0-9_-]{1,32}$` (e.g. `"nab2"`).
    pub map: String,
    /// Primary faction identifier (`"rep"`, `"cis"`, `"all"`, or `"imp"`).
    pub side: String,
    /// Maximum human players (`2..=64`; `options.maxPlayers` in the desktop host).
    pub max_players: u32,
    /// TURN relay policy (`RelayPolicy::Auto`, `RelayPolicy::Always`, or `RelayPolicy::Never`).
    pub relay: RelayPolicy,
    /// Optional multi-map rotation entries (e.g. `["swbf1/nab2:rep:conquest", "swbf1/tat1:imp:conquest"]`).
    /// When empty, `start()` constructs `["swbf1/<map>:<side>:conquest"]` exactly like the desktop host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playlist: Vec<String>,
    /// Custom playlist entries, grouped by their original battle string.
    #[serde(default)]
    pub rotation_scenarios: bfe_online::scenario::Scenarios,
    #[serde(default)]
    pub map_vote: bfe_online::vote::MapVote,
    /// Optional session password from the host page: the server then admits only players who
    /// give it. It reaches `bfeserver` in its environment ([`PASSWORD_ENV`]) only: never written
    /// to `config.json` or any other file, never serialized, never printed.
    #[serde(skip)]
    pub password: Option<HostPassword>,
    /// Optional bot count per team (`0..=32` from `SET GAME OPTIONS`). When `Some(0)`, writes `"ai": "off"`
    /// to `config.json`; otherwise `"enhanced"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_units_per_team: Option<u32>,
    /// Optional bot difficulty from `SET GAME OPTIONS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_difficulty: Option<AiDifficulty>,
    /// Optional reinforcement ticket percentage (`50..=500`) from `SET GAME OPTIONS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reinforcements_pct: Option<u32>,
    /// Optional capture point victory timer (`10..=60` seconds) from `SET GAME OPTIONS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victory_timer_sec: Option<u32>,
    /// Optional team damage toggle from `SET GAME OPTIONS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friendly_fire: Option<bool>,
    /// Optional hero spawn toggle from `SET GAME OPTIONS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heroes_enabled: Option<bool>,
    /// Optional team assignment rule (`AutoAssign` maps to `autoAssignTeams: true` in `config.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_assignment: Option<TeamAssignment>,
    /// Optional immediate spawn toggle (`autoSpawn: true` in `config.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_spawn: Option<bool>,
    /// The game of the hosted map: the 2004 game unless set; written only for
    /// the 2005 game. A host of a game this build cannot play is refused.
    #[serde(default, skip_serializing_if = "GameFamily::is_default")]
    pub family: GameFamily,
    /// The mode of a 2005 map (conquest when unset). A 2004 host ignores it, as
    /// it always hosted conquest whatever mode the shell carried, and does not
    /// write it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_mode: Option<String>,
    /// The bots the server fields: `"enhanced"`, `"classic"` or `"off"` (`ai` in `config.json`).
    /// Unset keeps the released rule: Enhanced bots unless `ai_units_per_team` is `Some(0)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<String>,
    /// The server's description in the browser (`description` in `config.json`, up to 280 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The Battlefront II mode pages' values (`modeRules` in `config.json`): each battle of a mode
    /// gets its own; a 2004 battle none.
    #[serde(default)]
    pub mode_rules: ModeRules,
    /// The host page's Min Players to Start (`minPlayers` in `config.json`): a battle waits
    /// until that many players are in. Unset or 0: it starts at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_players: Option<u32>,
    /// The host page's Show Player Names (`showNames` in `config.json`); unset: on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_names: Option<bool>,
    /// The host page's Spawn Protection in whole seconds (`spawnProtection` in `config.json`, 0 to
    /// 10): a player's soldier takes no damage that long after it enters. Unset or 0: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_protection: Option<u8>,
    /// The host page's Spawn Wave in seconds (`spawnWave` in `config.json`, 0 to 30) for Battlefront
    /// II battles. Unset: the game's 15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_wave: Option<u8>,
    /// The host page's Hold Bots at Start (`botHold` in `config.json`): `"firstPlayer"` waits
    /// for the first player to spawn, `"countdown"` gives `bot_hold_seconds` from the first
    /// player in to choose a class. Unset: off, the battle starts at once as it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_hold: Option<String>,
    /// The host page's start countdown in seconds (`botHoldSeconds` in `config.json`, 1 to
    /// 60), with a `bot_hold` of `"countdown"`. Unset: the server's ten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_hold_seconds: Option<u32>,
    /// The host page's optional gameplay rules that are on, each its own key in `config.json`.
    #[serde(default)]
    pub gameplay_rules: bfe_online::gameplay_rules::Rules,
}

/// The Conquest, Capture the Flag, Space Assault and Hunt pages' values a host passes to its
/// server; unset values keep the battle's own. Timers are minutes (0: off),
/// reinforcements a percentage of the battle's own count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeRules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conquest_ai_units: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conquest_timer: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conquest_reinforcements: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctf_ai_units: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctf_score: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctf_timer: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assault_ai_units: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assault_score: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunt_timer: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunt_score: Option<u32>,
    /// The Hero page (Battlefront II battles): 1 on / 0 off, unlock 0 points / 1 timer, points,
    /// timer seconds, assign 0 best / 1 worst / 2 random, return seconds (0: never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heroes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_unlock: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_points: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_assign: Option<u32>,
    /// 1 reserves hero awards for humans. Omit while off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_humans_only: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_return: Option<u32>,
}

impl ModeRules {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The environment variable that hands a hosted server its password. The
/// server reads it when it serves and never writes it back to its config.
pub const PASSWORD_ENV: &str = "BFE_SERVER_PASSWORD";

/// A hosted server's password (1 to 64 characters): its `Debug` prints nothing
/// of it and it has no serializer, so no log, panic message or file shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct HostPassword(String);

impl HostPassword {
    pub fn new(text: &str) -> Option<Self> {
        (1..=64).contains(&text.chars().count()).then(|| Self(text.to_string()))
    }

    /// The password itself, for the server's environment only.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for HostPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostPassword(..)")
    }
}

// The derived serializer's output for the fields above, in their order; the
// family and the mode only for a 2005 host, so 2004 options are written as the
// released build wrote them. The password is never written.
impl Serialize for HostOptions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let later = !self.family.is_default();
        let optional = [
            !self.playlist.is_empty(),
            !self.rotation_scenarios.is_empty(),
            self.ai_units_per_team.is_some(),
            self.ai_difficulty.is_some(),
            self.reinforcements_pct.is_some(),
            self.victory_timer_sec.is_some(),
            self.friendly_fire.is_some(),
            self.heroes_enabled.is_some(),
            self.team_assignment.is_some(),
            self.auto_spawn.is_some(),
            later,
            later && self.game_mode.is_some(),
            self.bots.is_some(),
            self.description.is_some(),
            !self.mode_rules.is_empty(),
            self.min_players.is_some_and(|n| n > 0),
            self.show_names.is_some(),
            self.spawn_protection.is_some_and(|n| (1..=10).contains(&n)),
            self.spawn_wave.is_some_and(|n| n <= 30 && n != 15),
            self.bot_hold.as_deref().is_some_and(|mode| matches!(mode, "firstPlayer" | "countdown")),
            self.bot_hold.as_deref() == Some("countdown") && self.bot_hold_seconds.is_some_and(|n| (1..=60).contains(&n) && n != 10),
            !self.gameplay_rules.is_empty(),
        ];
        let voting = self.map_vote != bfe_online::vote::MapVote::Off;
        let mut out = serializer.serialize_struct("HostOptions", 6 + usize::from(voting) + optional.iter().filter(|written| **written).count())?;
        out.serialize_field("name", &self.name)?;
        out.serialize_field("mode", &self.mode)?;
        out.serialize_field("map", &self.map)?;
        out.serialize_field("side", &self.side)?;
        out.serialize_field("maxPlayers", &self.max_players)?;
        out.serialize_field("relay", &self.relay)?;
        macro_rules! optional {
            ($written:expr, $key:literal, $value:expr) => {
                if $written {
                    out.serialize_field($key, $value)?;
                } else {
                    out.skip_field($key)?;
                }
            };
        }
        optional!(optional[0], "playlist", &self.playlist);
        optional!(optional[1], "rotationScenarios", &self.rotation_scenarios);
        optional!(voting, "mapVote", &self.map_vote);
        out.skip_field("password")?;
        optional!(optional[2], "aiUnitsPerTeam", &self.ai_units_per_team);
        optional!(optional[3], "aiDifficulty", &self.ai_difficulty);
        optional!(optional[4], "reinforcementsPct", &self.reinforcements_pct);
        optional!(optional[5], "victoryTimerSec", &self.victory_timer_sec);
        optional!(optional[6], "friendlyFire", &self.friendly_fire);
        optional!(optional[7], "heroesEnabled", &self.heroes_enabled);
        optional!(optional[8], "teamAssignment", &self.team_assignment);
        optional!(optional[9], "autoSpawn", &self.auto_spawn);
        optional!(optional[10], "family", &self.family);
        optional!(optional[11], "gameMode", &self.game_mode);
        optional!(optional[12], "bots", &self.bots);
        optional!(optional[13], "description", &self.description);
        optional!(optional[14], "modeRules", &self.mode_rules);
        optional!(optional[15], "minPlayers", &self.min_players);
        optional!(optional[16], "showNames", &self.show_names);
        optional!(optional[17], "spawnProtection", &self.spawn_protection);
        optional!(optional[18], "spawnWave", &self.spawn_wave);
        optional!(optional[19], "botHold", &self.bot_hold);
        optional!(optional[20], "botHoldSeconds", &self.bot_hold_seconds);
        optional!(optional[21], "gameplayRules", &self.gameplay_rules);
        out.end()
    }
}

impl Default for HostOptions {
    /// Returns default LAN host options
    /// (`name: "Battlefront Eternal LAN"`, `mode: Lan`, `map: "nab2"`, `side: "rep"`,
    /// `max_players: 8`, `relay: Auto`).
    fn default() -> Self {
        Self {
            name: "Battlefront Eternal LAN".to_string(),
            mode: HostMode::Lan,
            map: "nab2".to_string(),
            side: "rep".to_string(),
            max_players: 8,
            relay: RelayPolicy::Auto,
            playlist: Vec::new(),
            rotation_scenarios: Default::default(),
            map_vote: Default::default(),
            password: None,
            ai_units_per_team: None,
            ai_difficulty: None,
            reinforcements_pct: None,
            victory_timer_sec: None,
            friendly_fire: None,
            heroes_enabled: None,
            team_assignment: None,
            auto_spawn: None,
            family: GameFamily::Swbf1,
            game_mode: None,
            bots: None,
            description: None,
            mode_rules: ModeRules::default(),
            min_players: None,
            show_names: None,
            spawn_protection: None,
            spawn_wave: None,
            bot_hold: None,
            bot_hold_seconds: None,
            gameplay_rules: Default::default(),
        }
    }
}

impl HostOptions {
    /// Validates host options against the exact rules in `createHostController.start` (the desktop host).
    ///
    /// Returns `Err("Invalid host settings")` if any field fails validation.
    pub fn validate(&self) -> Result<(), String> {
        // Reject blank names or names exceeding 80 characters (`!options.name.trim() || options.name.length > 80`).
        let trimmed = self.name.trim();
        if trimmed.is_empty() || self.name.chars().count() > 80 {
            return Err("Invalid host settings".to_string());
        }
        // Enforce `maxPlayers` bounds (`options.maxPlayers < 2 || options.maxPlayers > MAX_MATCH_PLAYERS`).
        if self.max_players < 2 || self.max_players > MAX_MATCH_PLAYERS {
            return Err("Invalid host settings".to_string());
        }
        // A battle that waits for more players than may join would never start.
        if self.min_players.is_some_and(|n| n > self.max_players) {
            return Err("Min Players to Start is more than Max Players.".to_string());
        }
        // The host rules' ranges, as the Host page offers them.
        if self.spawn_protection.is_some_and(|n| n > 10) || self.spawn_wave.is_some_and(|n| n > 30) {
            return Err("Invalid host settings".to_string());
        }
        if self.bot_hold.as_deref().is_some_and(|mode| !matches!(mode, "off" | "firstPlayer" | "countdown"))
            || self.bot_hold_seconds.is_some_and(|n| !(1..=60).contains(&n)) {
            return Err("Invalid host settings".to_string());
        }
        // A 2005 map follows the shared 2005 field rules (its side names its era).
        if self.family == GameFamily::Swbf2 && self.swbf2_entry().is_none() {
            return Err("Invalid host settings".to_string());
        }
        // Validate map ID against `/^[a-z0-9_-]{1,32}$/` and faction ID against `['rep', 'cis', 'all', 'imp']`.
        if !is_valid_map_id(&self.map) {
            return Err("Invalid host settings".to_string());
        }
        if !matches!(self.side.as_str(), "rep" | "cis" | "all" | "imp") {
            return Err("Invalid host settings".to_string());
        }
        if self.bots.as_deref().is_some_and(|bots| !matches!(bots, "enhanced" | "classic" | "off")) {
            return Err("Invalid host settings".to_string());
        }
        if self.description.as_deref().is_some_and(|text| text.chars().count() > 280) {
            return Err("Invalid host settings".to_string());
        }
        bfe_online::scenario::bind(&self.playlist, &self.rotation_scenarios)?;
        // Validate any explicit playlist rotation entries (`swbf1/<map>:<side>:<mode>`).
        for entry in &self.playlist {
            if !is_valid_rotation_entry(entry) {
                return Err("Invalid host settings".to_string());
            }
        }
        Ok(())
    }

    /// Returns the effective mission rotation array written to `config.json`
    /// (`rotation: [`swbf1/${options.map}:${options.side}:conquest`]` in the desktop host).
    pub fn effective_rotation(&self) -> Vec<String> {
        // Default to a single conquest entry when no multi-map playlist is specified.
        if !self.playlist.is_empty() {
            return self.playlist.clone();
        }
        let entry = match self.family {
            GameFamily::Swbf1 => None,
            GameFamily::Swbf2 => self.swbf2_entry().map(|entry| entry.format()),
        };
        vec![entry.unwrap_or_else(|| format!("swbf1/{}:{}:conquest", self.map, self.side))]
    }

    // The 2005 entry these options name: the map, the era of the side, the mode.
    fn swbf2_entry(&self) -> Option<swbf2::Entry> {
        let era = if matches!(self.side.as_str(), "all" | "imp") { "gcw" } else { "cw" };
        swbf2::Entry::from_fields(&self.map, Some(era), self.game_mode.as_deref())
    }

    /// Builds the `config.json` JSON object for `bfeserver` using strictly valid keys from
    /// `rust/bfe-server/src/config.rs` and the desktop host.
    pub fn to_server_config_json(
        &self,
        engine_root: &Path,
        content_root: &Path,
        game_port: u16,
        master_url: &str,
    ) -> Value {
        // Construct the base 10 keys written by `createHostController.start` in the desktop host.
        let mut obj = Map::new();
        obj.insert("name".to_string(), Value::String(self.name.trim().to_string()));
        obj.insert(
            "engine".to_string(),
            Value::String(engine_root.to_string_lossy().into_owned()),
        );
        obj.insert(
            "data".to_string(),
            Value::String(content_root.to_string_lossy().into_owned()),
        );
        obj.insert(
            "rotation".to_string(),
            Value::Array(
                self.effective_rotation()
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        if self.map_vote != bfe_online::vote::MapVote::Off {
            obj.insert("mapVote".into(), json!(self.map_vote));
        }
        if !self.rotation_scenarios.is_empty() {
            obj.insert("rotationScenarios".into(), json!(self.rotation_scenarios));
        }
        obj.insert("maxPlayers".to_string(), json!(self.max_players));
        obj.insert(
            "onlineNoticeAccepted".to_string(),
            Value::Bool(self.mode == HostMode::Public),
        );
        obj.insert("master".to_string(), Value::String(master_url.to_string()));
        let relay_policy = if self.mode == HostMode::Lan {
            "never"
        } else {
            self.relay.as_str()
        };
        obj.insert(
            "relayPolicy".to_string(),
            Value::String(relay_policy.to_string()),
        );
        obj.insert("honorGlobalBans".to_string(), Value::Bool(true));
        obj.insert("gamePort".to_string(), json!(game_port));

        // Map optional `SET GAME OPTIONS` fields to real `ServerConfig` keys in `bfe-server/src/config.rs`.
        // Bots on with the Enhanced AI unless the host asked for none. Always written: a
        // config.json without "ai" reads as an older server's Classic.
        let ai_mode = match self.bots.as_deref() {
            Some(bots) => bots,
            None if self.ai_units_per_team == Some(0) => "off",
            None => "enhanced",
        };
        obj.insert("ai".to_string(), Value::String(ai_mode.to_string()));
        if let Some(friendly_fire) = self.friendly_fire {
            obj.insert("friendlyFire".to_string(), Value::Bool(friendly_fire));
        }
        // The bots' difficulty and a Battlefront II battle's AI units per team, when set
        // (the server leaves its battle query unchanged without them).
        match self.ai_difficulty {
            Some(AiDifficulty::Easy) => {
                obj.insert("aiDifficulty".to_string(), Value::String("easy".into()));
            }
            Some(AiDifficulty::Hard) => {
                obj.insert("aiDifficulty".to_string(), Value::String("hard".into()));
            }
            _ => {}
        }
        if let Some(units) = self.ai_units_per_team.filter(|n| (1..=64).contains(n)) {
            obj.insert("aiUnitsPerTeam".to_string(), json!(units));
        }
        if !self.mode_rules.is_empty() {
            obj.insert("modeRules".to_string(), json!(self.mode_rules));
        }
        if let Some(description) = self.description.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
            obj.insert("description".to_string(), Value::String(description.to_string()));
        }
        if let Some(assignment) = self.team_assignment {
            obj.insert(
                "autoAssignTeams".to_string(),
                Value::Bool(assignment == TeamAssignment::AutoAssign),
            );
        }
        if let Some(auto_spawn) = self.auto_spawn {
            obj.insert("autoSpawn".to_string(), Value::Bool(auto_spawn));
        }
        if let Some(players) = self.min_players.filter(|n| (1..=64).contains(n)) {
            obj.insert("minPlayers".to_string(), json!(players));
        }
        if self.show_names == Some(false) {
            obj.insert("showNames".to_string(), Value::Bool(false));
        }
        if let Some(seconds) = self.spawn_protection.filter(|n| (1..=10).contains(n)) {
            obj.insert("spawnProtection".to_string(), json!(seconds));
        }
        if let Some(seconds) = self.spawn_wave.filter(|n| *n <= 30 && *n != 15) {
            obj.insert("spawnWave".to_string(), json!(seconds));
        }
        if let Some(mode) = self.bot_hold.as_deref().filter(|mode| matches!(*mode, "firstPlayer" | "countdown")) {
            obj.insert("botHold".to_string(), Value::String(mode.to_string()));
            if mode == "countdown" {
                if let Some(seconds) = self.bot_hold_seconds.filter(|n| (1..=60).contains(n) && *n != 10) {
                    obj.insert("botHoldSeconds".to_string(), json!(seconds));
                }
            }
        }
        for rule in &self.gameplay_rules {
            obj.insert(rule.key().to_string(), Value::Bool(true));
        }

        Value::Object(obj)
    }
}

/// Validates a map identifier against `/^[a-z0-9_-]{1,32}$/` (the desktop host).
fn is_valid_map_id(map: &str) -> bool {
    // Reject empty strings, identifiers over 32 bytes, or characters outside `[a-z0-9_-]`.
    !map.is_empty()
        && map.len() <= 32
        && map
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Validates a rotation entry against `swbf1/<map>:<side>:<mode>` (`valid_playlist_entry` in `bfe-server`),
/// or a 2005 entry in the complete form of `bfe_family::swbf2`.
fn is_valid_rotation_entry(entry: &str) -> bool {
    if swbf2::is_entry(entry) {
        return swbf2::Entry::parse_complete(entry).is_some();
    }
    // Require the `swbf1/` family prefix (`BF2 simulation is not implemented` in `bfe-server`).
    let Some(rest) = entry.strip_prefix("swbf1/") else {
        return false;
    };
    // Split `<map>:<side>:<mode>` and validate each segment.
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3 {
        return false;
    }
    is_valid_map_id(parts[0])
        && matches!(parts[1], "rep" | "cis" | "all" | "imp")
        && is_valid_map_id(parts[2])
}

/// Extracts the map ID from a rotation entry (`"swbf1/nab2:rep:conquest"` -> `Some("nab2")`).
fn map_id_from_rotation_entry(entry: &str) -> Option<&str> {
    // Strip the `swbf1/` prefix and take the `<map>` component before the first colon.
    let rest = entry.strip_prefix("swbf1/")?;
    rest.split(':').next()
}

/// Connected player summary returned by `/admin` `{"action": "status"}` (`OperatorControl::players`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostedPlayer {
    /// 64-character lowercase SHA-256 hex player identity.
    pub id: String,
    /// Player display name.
    #[serde(default)]
    pub name: String,
    /// Remote peer socket address string.
    #[serde(default)]
    pub address: Option<String>,
    /// Smoothed round-trip time in milliseconds.
    #[serde(default)]
    pub rtt: Option<f64>,
    /// Count of dropped input frames.
    #[serde(default)]
    pub dropped_inputs: Option<u64>,
    /// Extra per-peer network counters preserved from `bfeserver`.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl HostedPlayer {
    /// How this player's packets arrive: whether through the relay, and over IPv6
    /// (`path.kind` and `path.family` of the server's peer status).
    pub fn path(&self) -> Option<(bool, bool)> {
        let path = self.extra.get("path")?;
        let relayed = path.get("kind")?.as_str()? == "relay";
        let ipv6 = path.get("family").and_then(Value::as_str) == Some("IPv6");
        Some((relayed, ipv6))
    }

    fn text(&self, name: &str) -> &str {
        self.extra.get(name).and_then(Value::as_str).unwrap_or_default()
    }

    fn number(&self, name: &str) -> Option<i32> {
        self.extra.get(name).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok())
    }

    /// The connection's number: never given twice while the server runs, so it names this player
    /// on this connection only.
    pub fn connection(&self) -> Option<u32> {
        self.number("connectionNumber").and_then(|n| u32::try_from(n).ok())
    }

    /// The start of the player's key, as moderators see it.
    pub fn key_prefix(&self) -> &str {
        self.text("keyPrefix")
    }

    /// The name of his team in the battle, empty for a spectator.
    pub fn team(&self) -> &str {
        self.text("teamName")
    }

    /// Kills, deaths and points, once he plays.
    pub fn score(&self) -> Option<(i32, i32, i32)> {
        Some((self.number("kills")?, self.number("deaths")?, self.number("points")?))
    }
}

/// The battle a hosted server plays and those around it (`/admin` `battle`), as rotation entries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostBattle {
    pub scenario: Option<bfe_online::scenario::Scenario>,
    pub next_scenario: Option<bfe_online::scenario::Scenario>,
    pub previous_scenario: Option<bfe_online::scenario::Scenario>,
    pub resume_scenario: Option<bfe_online::scenario::Scenario>,
    /// Names this run of the battle: a change asked for it is refused once it is over.
    #[serde(rename = "match")]
    pub seen: String,
    pub entry: String,
    pub next: String,
    /// The battle played before this one, if any.
    #[serde(default)]
    pub previous: Option<String>,
    /// Where the rotation goes on after a battle chosen once.
    #[serde(default)]
    pub resume: Option<String>,
    /// The next battle has been announced and is on its way.
    #[serde(default)]
    pub pending: bool,
}

impl HostBattle {
    fn scenarios(&mut self) -> impl Iterator<Item = &mut bfe_online::scenario::Scenario> {
        [&mut self.scenario, &mut self.next_scenario, &mut self.previous_scenario, &mut self.resume_scenario].into_iter().flatten()
    }

    /// Older Manage Server clients reject extra fields inside a scenario. Send the
    /// effective rules beside the scenarios, keyed by their stable playlist IDs.
    pub fn into_status(mut self, once: bool) -> Value {
        let mut rules = std::collections::BTreeMap::new();
        for scenario in self.scenarios() {
            if !scenario.gameplay_rules.is_empty() {
                rules.insert(scenario.id, std::mem::take(&mut scenario.gameplay_rules));
            }
        }
        let mut status = json!(self);
        status["once"] = json!(once);
        if !rules.is_empty() {
            status["gameplayRules"] = json!(rules);
        }
        status
    }

    fn from_status(status: &Value) -> Option<Self> {
        let mut battle: Self = serde_json::from_value(status.clone()).ok()?;
        // A server predating optional rules sends only the scenarios.
        if let Some(rules) = status.get("gameplayRules") {
            for scenario in battle.scenarios() {
                if let Some(values) = rules.get(scenario.id.to_string()) {
                    scenario.gameplay_rules = serde_json::from_value(values.clone()).unwrap_or_default();
                }
            }
        }
        Some(battle)
    }
}

/// Live status snapshot returned by [`HostController::status`], combining `/admin`
/// (`{"action": "status"}`) and `/info` on the game port.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatus {
    /// Whether the hosted server's `/admin` endpoint is reachable and active (`active` in the desktop host).
    pub active: bool,
    /// Whether `HostController::start` is currently polling for readiness (`starting` in the desktop host).
    pub starting: bool,
    /// Service lifecycle status reported by `bfeserver` (`"setup"`, `"loading"`, `"running"`, `"fault"`, or
    /// `"stopping"` from a stop request until its `/admin` closes; a stopping server is not `active`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The server's public identity from `/info`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The battle it plays and those around it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battle: Option<HostBattle>,
    /// OS process identifier reported by `bfeserver` (`/admin` `pid`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Current 60 Hz authoritative simulation tick (`/admin` `tick`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick: Option<u64>,
    /// Unix timestamp in milliseconds when the server started (`/admin` `startedAt`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// Whole-second server uptime computed from `started_at` or reported by `/info` (`uptime`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime: Option<u64>,
    /// Server display name from `/info`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Active map identifier from `/info` (`battle.map` or `query`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    /// Human-readable map title from `/info` (`battle.mapName`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_name: Option<String>,
    /// Active faction identifier from `/info` (`battle.side`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// Active game mode from `/info` (`battle.mode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Active battle query string from `/info` (`query`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Maximum human player capacity from `/info` (`maxPlayers`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_players: Option<u32>,
    /// Bound UDP game and TCP `/info` port.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Loopback TCP operator `/admin` port.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin_port: Option<u16>,
    /// Connected human players reported by `/admin` (`players`).
    #[serde(default)]
    pub players: Vec<HostedPlayer>,
    /// Active local bans reported by `/admin` (`bans`).
    #[serde(default)]
    pub bans: Vec<Value>,
    /// Transport metrics snapshot reported by `/admin` (`transport`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<Value>,
    /// How players reach the server, while it is listed online (`/admin` `network`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<HostNetwork>,
}

/// What a listed server knows about how players reach it (`/admin` `network`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostNetwork {
    /// `"auto"`, `"always"` or `"never"`.
    #[serde(default)]
    pub relay_policy: String,
    /// Whether the directory accepted the latest registration or heartbeat.
    #[serde(default)]
    pub listed: bool,
    /// The public IPv4 address and port the relay service's address check saw, if it answered.
    #[serde(default)]
    pub ipv4: Option<HostAddress>,
    /// The same for IPv6.
    #[serde(default)]
    pub ipv6: Option<HostAddress>,
}

/// A public address of the server as seen from outside.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAddress {
    pub address: String,
    pub port: u16,
    /// The address is this computer's own (no router in front of it).
    #[serde(default)]
    pub own: bool,
}

/// Join descriptor returned by [`HostController::start`], [`HostController::join_info`], and
/// [`HostController::attach`] (`joinInfo()` in the desktop host).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostJoinInfo {
    /// Loopback IPv4 address (`"127.0.0.1"`).
    pub address: String,
    /// Bound UDP gameplay and TCP `/info` port (default `18461`).
    pub port: u16,
    /// Server public key digest (`id` in `/info`).
    #[serde(default)]
    pub id: String,
    /// Server display name (`name` in `/info`).
    #[serde(default)]
    pub name: String,
    /// Active battle query string (`query` in `/info`, e.g. `"?map=nab2&side=rep&ai=classic&seed=1&match=..."`).
    #[serde(default)]
    pub query: String,
    /// Content SHA-256 fingerprint (`fingerprint` in `/info`).
    #[serde(default)]
    pub fingerprint: String,
    /// Content identifier (`content` in `/info`).
    #[serde(default)]
    pub content: String,
    /// Connected player count (`players` in `/info`).
    #[serde(default)]
    pub players: u32,
    /// Maximum human player count (`maxPlayers` in `/info`).
    #[serde(default)]
    pub max_players: u32,
    /// Server process ID when known from `/admin`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Additional `/info` fields (`protocol`, `profile`, `battle`, `rotation`, `uptime`, etc.).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Persistent attach metadata written to `<state_root>/attach.json` (mode `0600`) when a server
/// is started or kept running on client close so the next client startup can inspect or attach to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachRecord {
    /// Server OS process ID reported by `/admin`.
    pub pid: Option<u32>,
    /// Loopback TCP operator `/admin` port.
    pub admin_port: u16,
    /// UDP gameplay and TCP `/info` port.
    pub game_port: u16,
    /// Unix timestamp in milliseconds when the server started.
    pub started_at: Option<u64>,
    /// Optional `systemd --user` transient unit name when launched via [`start_outside`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Whether the user chose [`CloseChoice::KeepRunning`] when closing the client.
    pub kept_running: bool,
}

/// User choice when closing the client while a hosted server is running
/// (`before-quit` dialog in the desktop host, lines 1061-1068).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloseChoice {
    /// Leave the detached `bfeserver` running in the background and write the attach record
    /// (`choice === 0`: `"Keep server running"` in the desktop host).
    KeepRunning,
    /// Stop the hosted server gracefully via `/admin` (`{"action": "stop"}`) and quit the client
    /// (`choice === 1`: `"Stop server and quit"` in the desktop host).
    StopAndQuit,
    /// Abort closing the client and keep playing/hosting (`choice === 2`: `"Cancel"` in the desktop host).
    Cancel,
}

/// Dialog copy and button labels for the close confirmation prompt when a hosted server is active
/// (`dialog.showMessageBoxSync` in `before-quit` in the desktop host, lines 1061-1068).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosePrompt {
    /// Dialog window title (`"Hosted server is running"` in the desktop host).
    pub title: &'static str,
    /// Dialog body message (`"Other players can keep playing after you close the app."` in the desktop host).
    pub message: &'static str,
    /// Ordered button labels (`["Keep server running", "Stop server and quit", "Cancel"]` in the desktop host).
    pub buttons: [&'static str; 3],
    /// Ordered choices corresponding 1:1 with `buttons`.
    pub choices: [CloseChoice; 3],
    /// Default button index (`0` -> `CloseChoice::KeepRunning`).
    pub default_id: usize,
    /// Cancel button index (`2` -> `CloseChoice::Cancel`).
    pub cancel_id: usize,
}

impl Default for ClosePrompt {
    /// Returns the exact close confirmation prompt from the desktop host (`before-quit`).
    fn default() -> Self {
        Self::new()
    }
}

impl ClosePrompt {
    /// Constructs the close confirmation prompt with the exact strings from the desktop host (lines 1061-1068).
    pub const fn new() -> Self {
        Self {
            title: "Hosted server is running",
            message: "Other players can keep playing after you close the app.",
            buttons: [
                "Keep server running",
                "Stop server and quit",
                "Cancel",
            ],
            choices: [
                CloseChoice::KeepRunning,
                CloseChoice::StopAndQuit,
                CloseChoice::Cancel,
            ],
            default_id: 0,
            cancel_id: 2,
        }
    }

    /// Maps a button index (`0`, `1`, or `2`) to its corresponding [`CloseChoice`],
    /// defaulting to [`CloseChoice::Cancel`] for out-of-range indices.
    pub const fn choice_for_index(&self, index: usize) -> CloseChoice {
        match index {
            0 => CloseChoice::KeepRunning,
            1 => CloseChoice::StopAndQuit,
            _ => CloseChoice::Cancel,
        }
    }
}

/// Parameters for [`start_outside`] (`export function startOutside` in the desktop host).
#[derive(Clone, Debug)]
pub struct StartOutsideOptions {
    /// Path to the `bfeserver` binary.
    pub executable: PathBuf,
    /// Command-line arguments passed to `bfeserver` (e.g. `["--serve"]`).
    pub args: Vec<String>,
    /// Environment variables passed via `--setenv=KEY=VALUE`.
    pub env: BTreeMap<String, String>,
    /// The server's password: handed to `systemd-run` in its own environment and named
    /// by `--setenv=` without a value, so it is on no command line.
    pub password: Option<HostPassword>,
    /// Path to the hosting log file (`<state_root>/hosting.log`).
    pub log: PathBuf,
    /// Program used to launch transient user units (defaults to `"systemd-run"`).
    pub systemd_run_program: String,
}

/// Starts `bfeserver` outside the current process tree using the user's `systemd` instance
/// (`export function startOutside` in the desktop host).
pub fn start_outside(options: &StartOutsideOptions) -> Option<String> {
    // Generate a unique transient unit name stamped with current Unix epoch milliseconds.
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let unit = format!("battlefront-eternal-server-{now_ms}");
    let log_str = options.log.to_string_lossy();

    // Build `systemd-run --user --collect --quiet --unit=<unit>` with log redirection (the desktop host).
    let mut cmd = Command::new(&options.systemd_run_program);
    cmd.arg("--user")
        .arg("--collect")
        .arg("--quiet")
        .arg(format!("--unit={unit}"))
        .arg(format!("--property=StandardOutput=append:{log_str}"))
        .arg(format!("--property=StandardError=append:{log_str}"));

    // Forward each server environment variable via `--setenv=KEY=VALUE`.
    for (key, value) in &options.env {
        cmd.arg(format!("--setenv={key}={value}"));
    }
    // The password by name only: systemd-run passes on its own environment's value.
    if let Some(password) = &options.password {
        cmd.arg(format!("--setenv={PASSWORD_ENV}")).env(PASSWORD_ENV, password.reveal());
    }

    // Append the `bfeserver` executable and its `--serve` arguments.
    cmd.arg(&options.executable);
    for arg in &options.args {
        cmd.arg(arg);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(WINDOWS_HOST_CREATION_FLAGS);
    }

    // Resolve `Some(unit)` on exit code 0, or `None` on spawn error / non-zero exit (the desktop host).
    match cmd.status() {
        Ok(status) if status.success() => Some(unit),
        _ => None,
    }
}

/// Checks whether a transient `systemd --user` unit started by [`start_outside`] is currently active
/// (`const unitActive = unit => spawnSync('systemctl', ['--user', 'is-active', '--quiet', unit])` in the desktop host).
pub fn unit_active(unit: &str) -> bool {
    unit_active_with_program("systemctl", unit)
}

/// Testable helper for [`unit_active`] allowing a custom `systemctl` command path.
pub fn unit_active_with_program(systemctl_program: &str, unit: &str) -> bool {
    // Run `systemctl --user is-active --quiet <unit>` and check for exit status 0.
    Command::new(systemctl_program)
        .arg("--user")
        .arg("is-active")
        .arg("--quiet")
        .arg(unit)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Configuration for constructing a [`HostController`] (`createHostController` parameters in the desktop host).
#[derive(Clone, Debug)]
pub struct HostControllerConfig {
    /// Path to the `bfeserver` executable.
    pub executable: PathBuf,
    /// Legacy engine root path written to `config.json` (`engineRoot` in the desktop host).
    pub engine_root: PathBuf,
    /// Prepared game content directory (`contentRoot` in the desktop host).
    pub content_root: PathBuf,
    /// The player's mods, alongside the server state even when the library lives elsewhere.
    pub mods_dir: PathBuf,
    /// Host state directory (`<userData>/server` in the desktop host, containing `config.json`,
    /// `operator-token`, `operator.sqlite`, `hosting.log`, and `attach.json`).
    pub state_root: PathBuf,
    /// Loopback TCP operator `/admin` port (default `18460`, overridable via `BFE_HOST_ADMIN_PORT`).
    pub admin_port: u16,
    /// UDP gameplay and TCP `/info` port (default `18461`, overridable via `BFE_HOST_GAME_PORT`).
    pub game_port: u16,
    /// Master server base URL (default `"https://online.battlefronteternal.com"`).
    pub master_url: String,
    /// Whether the user has accepted the online privacy notice (`consent` callback in the desktop host).
    pub online_consent: bool,
    /// Whether to attempt launching via `systemd-run --user` (`outside` callback in the desktop host,
    /// true when launched under native Linux Steam).
    pub launch_outside: bool,
    /// Program name/path for `systemd-run` (defaults to `"systemd-run"`).
    pub systemd_run_program: String,
    /// Program name/path for `systemctl` (defaults to `"systemctl"`).
    pub systemctl_program: String,
    /// Number of readiness polls (defaults to `120`) without a reply that a battle is loading.
    pub ready_poll_attempts: usize,
    /// Delay between readiness poll iterations in milliseconds (defaults to `500` ms; `120 * 500 ms = 60 s`).
    pub ready_poll_interval: Duration,
    /// Socket read/write/connect timeout for loopback `/admin` and `/info` HTTP calls (defaults to `3000` ms).
    pub http_timeout: Duration,
}

impl HostControllerConfig {
    /// Creates a [`HostControllerConfig`] for `state_root` and `content_root`, resolving ports and
    /// the `bfeserver` binary path from the current environment.
    pub fn new(state_root: PathBuf, content_root: PathBuf) -> Self {
        // Snapshot the current environment to resolve ports, binary path, and Steam launch status.
        let env_map: BTreeMap<String, String> = env::vars().collect();
        let current_exe = env::current_exe().ok();
        let executable =
            resolve_server_executable(&env_map, current_exe.as_deref(), None);
        let engine_root = content_root.clone();
        let admin_port = resolve_admin_port(&env_map);
        let game_port = resolve_game_port(&env_map);
        // Enable `systemd-run --user` on Linux when the client was launched by Steam (the desktop host).
        let launch_outside = cfg!(target_os = "linux")
            && crate::steam::client::launched_under_steam(&env_map, &env::args().collect::<Vec<_>>());

        Self {
            executable,
            engine_root,
            content_root,
            mods_dir: state_root.with_file_name("mods"),
            state_root,
            admin_port,
            game_port,
            master_url: DEFAULT_MASTER_URL.to_string(),
            online_consent: false,
            launch_outside,
            systemd_run_program: "systemd-run".to_string(),
            systemctl_program: "systemctl".to_string(),
            ready_poll_attempts: DEFAULT_READY_POLL_ATTEMPTS,
            ready_poll_interval: Duration::from_millis(DEFAULT_READY_POLL_INTERVAL_MS),
            http_timeout: Duration::from_millis(DEFAULT_HTTP_TIMEOUT_MS),
        }
    }
}

/// Manages a client-hosted `bfeserver` instance across the native client's lifecycle,
/// porting `createHostController` from the desktop host and the quit/keep-running
/// integration from the desktop host.
#[derive(Clone, Debug)]
pub struct HostController {
    /// Immutable paths, ports, and timeouts for this controller.
    config: HostControllerConfig,
    /// Synchronized runtime state tracking in-flight startup and the last attached session.
    state: Arc<Mutex<ControllerInner>>,
}

#[derive(Debug, Default)]
struct ControllerInner {
    /// True while `start()` is actively spawning and waiting for readiness.
    starting: bool,
    /// Last attached or spawned server join info.
    attached: Option<HostJoinInfo>,
    /// Transient `systemd --user` unit name if started via `start_outside`.
    unit: Option<String>,
}

/// A failed start can point to a specific playlist entry, even with random order on.
#[derive(Debug, PartialEq, Eq)]
pub struct HostStartError {
    pub mission: Option<String>,
    pub message: String,
}

impl From<String> for HostStartError {
    fn from(message: String) -> Self {
        Self { mission: None, message }
    }
}

/// Check the rotation the server will play. Reconstructing its first battle
/// from the faction would lose custom eras. Check each game's receipts once,
/// leaving composition and full mission admission to the server.
fn check_host_content_present(content: &Path, mods: &Path, options: &HostOptions) -> Result<(), HostStartError> {
    use bfe_content::mods::{battle_mods, enabled_prepared, enabled_records, scan_installed_records, ModRecord};
    let mut games = BTreeMap::new();
    for id in options.effective_rotation() {
        let later = swbf2::Entry::parse_complete(&id);
        let (family, map) = match &later {
            Some(entry) => (GameFamily::Swbf2, entry.map.as_str()),
            None => (GameFamily::Swbf1, map_id_from_rotation_entry(&id).ok_or_else(|| "Invalid host settings".to_string())?),
        };
        let missing = |reason: String| HostStartError {
            mission: Some(id.clone()),
            message: format!("{id} {reason}"),
        };
        let root = family_dir(content, family);
        if !root.join("common/common.json").is_file() {
            return Err(missing(format!("needs {}. Import the game or remove this battle.", family.title())));
        }
        let (active, outdated) = games.entry(family).or_insert_with(|| {
            let active = enabled_prepared(mods, family, None);
            let outdated = if family == GameFamily::Swbf2 && active.is_empty() {
                enabled_records(mods, family, None).into_iter().find(ModRecord::needs_swbf2_refresh)
            } else {
                None
            };
            (active, outdated)
        });
        // The server refuses to advertise a new version while playing an old one.
        let (stock, layers) = battle_mods(content, family, map, active);
        if let Some(old) = outdated.as_ref().or_else(|| layers.iter().map(|(m, _)| *m).find(|m| m.prepared_stale)) {
            return Err(missing(format!("needs an updated mod. Prepare {} again in Mods.", old.name)));
        }

        // On a new map only the last provider plays. On an original map each
        // provider can add missions, borrowing the game's map and common files.
        let offers = |record: &ModRecord| record.game == family && record.missions.iter().any(|m| {
            m.map == map && later.as_ref().is_none_or(|entry| m.era == entry.played_era() && m.mode == entry.mode)
        });
        let provider = layers.iter().rev().find(|(m, plays)| (stock || *plays) && offers(m));
        let extra = provider.and_then(|(m, _)| {
            let dir = m.prepared_dir(mods, m.prepared_generation?);
            Some(family_dir(&dir, family).join("maps").join(map))
        });
        let folder = root.join("maps").join(map);
        let has = |file: &str| folder.join(file).is_file() || extra.as_ref().is_some_and(|dir| dir.join(file).is_file());
        let file = if !has("map.json") {
            "map"
        } else if later.as_ref().is_some_and(|entry| !has(&format!("scripts/{}-{}.json", entry.played_era(), entry.mode))) {
            "mission script"
        } else {
            continue;
        };
        let name = provider.map(|(m, _)| m.name.clone()).or_else(|| {
            scan_installed_records(mods).unwrap_or_default().into_iter().find(offers).map(|m| m.name)
        });
        let fix = name.map_or_else(|| format!("Import {}", family.title()), |name| format!("Enable and prepare {name} in Mods"));
        return Err(missing(format!("is missing its {file}. {fix} or remove this battle.")));
    }
    Ok(())
}

impl HostController {
    /// Creates a new [`HostController`] and ensures `<state_root>` exists with mode `0700` on Unix
    /// (`mkdirSync(stateRoot, { recursive: true, mode: 0o700 })` in `createHostController` in the desktop host).
    pub fn new(config: HostControllerConfig) -> Result<Self, String> {
        ensure_dir_mode_700(&config.state_root)?;
        Ok(Self {
            config,
            state: Arc::new(Mutex::new(ControllerInner::default())),
        })
    }

    /// Returns a reference to the controller's configuration.
    pub fn config(&self) -> &HostControllerConfig {
        &self.config
    }

    /// Updates the prepared content root directory used when validating maps and writing `config.json`.
    pub fn set_content_root(&mut self, content_root: PathBuf) {
        self.config.content_root = content_root;
    }

    /// Updates whether the user has accepted the online privacy notice (`consent` in the desktop host).
    pub fn set_online_consent(&mut self, accepted: bool) {
        self.config.online_consent = accepted;
    }

    /// Returns the path to `<state_root>/hosting.log` where `bfeserver` stdout and stderr are written.
    pub fn log_path(&self) -> PathBuf {
        self.config.state_root.join("hosting.log")
    }

    /// Returns the path to `<state_root>/config.json`.
    pub fn config_path(&self) -> PathBuf {
        self.config.state_root.join("config.json")
    }

    /// Returns the path to `<state_root>/operator-token`.
    pub fn token_path(&self) -> PathBuf {
        self.config.state_root.join("operator-token")
    }

    /// Returns the path to `<state_root>/attach.json`.
    pub fn attach_path(&self) -> PathBuf {
        self.config.state_root.join("attach.json")
    }

    /// Sends an authenticated `POST /admin` JSON request to `127.0.0.1:<admin_port>` using the
    /// bearer token in `<state_root>/operator-token` (`async function admin(value)` in the desktop host).
    ///
    /// Returns `Err("Cannot manage the hosted server")` if the token file cannot be read, the
    /// loopback HTTP request fails, or the server responds with a non-2xx HTTP status.
    pub fn admin(&self, value: &Value) -> Result<Value, String> {
        self.operator(value, self.config.http_timeout).map_err(|_| CANNOT_MANAGE.to_string())
    }

    /// As [`Self::admin`], with the server's own words when it refuses.
    fn operator(&self, value: &Value, timeout: Duration) -> Result<Value, String> {
        // Read the 64-hex operator token generated by `bfeserver` in `<state_root>/operator-token`.
        let token = bfe_content::files::read_text(&self.token_path(), 8192).map_err(|_| CANNOT_MANAGE.to_string())?;
        let token = token.trim();
        if token.is_empty() {
            return Err(CANNOT_MANAGE.to_string());
        }
        // Serialize the JSON command payload and send `POST /admin` with `Authorization: Bearer <token>`.
        let body = serde_json::to_vec(value).map_err(|_| CANNOT_MANAGE.to_string())?;
        let auth = format!("Bearer {token}");
        let headers = [
            ("Content-Type", "application/json"),
            ("Authorization", auth.as_str()),
        ];
        let (status, reply) = loopback_http_request(self.config.admin_port, "POST", "/admin", &headers, Some(&body), timeout)
            .map_err(|_| CANNOT_MANAGE.to_string())?;
        let reply = serde_json::from_slice::<Value>(&reply).map_err(|_| CANNOT_MANAGE.to_string())?;
        if (200..300).contains(&status) {
            return Ok(reply);
        }
        Err(reply.get("error").and_then(Value::as_str).unwrap_or(CANNOT_MANAGE).to_string())
    }

    /// Changes the hosted server's battle: `step` is `skip`, `restart`, `previous`, `play` or
    /// `queue` (the last two with the rotation entry to play), of the battle `seen`
    /// ([`HostBattle::seen`]). A refusal is in the server's words.
    pub fn change_battle(&self, step: &str, entry: Option<&str>, seen: &str) -> Result<Value, String> {
        // The server reads the chosen battle's content before it answers.
        let command = json!({ "action": "change-battle", "step": step, "entry": entry, "match": seen });
        self.operator(&command, CHANGE_TIMEOUT)
    }

    /// Kicks a player from the connection numbered `connection` and from no later one.
    pub fn kick_connection(&self, id: &str, connection: u32, reason: &str, seen: &str) -> Result<Value, String> {
        if !is_hex_64_lower(id) {
            return Err("Invalid player identity".to_string());
        }
        let reason: String = reason.chars().take(240).collect();
        let command = json!({ "action": "kick", "id": id, "connection": connection, "reason": reason, "match": seen });
        self.operator(&command, self.config.http_timeout)
    }

    /// Queries the hosted server's live status by calling `/admin` (`{"action": "status"}`) and,
    /// when running, enriching the result with `/info` from the game port (`status()` in the desktop host).
    ///
    /// Never fails: when no server is running or `/admin` is unreachable, returns a [`HostStatus`]
    /// with `active: false`.
    pub fn status(&self) -> HostStatus {
        // Snapshot whether a `start()` call is currently in progress.
        let starting = self
            .state
            .lock()
            .map(|g| g.starting)
            .unwrap_or(false);

        // Query `/admin` (`{"action": "status"}`); return `active: false` if unreachable.
        let Ok(admin_val) = self.admin(&json!({ "action": "status" })) else {
            return HostStatus {
                active: false,
                starting,
                ..HostStatus::default()
            };
        };

        // Extract `status`, `pid`, `tick`, `startedAt`, `players`, `bans`, and `transport` from `/admin`.
        let status_str = admin_val
            .get("status")
            .and_then(Value::as_str)
            .map(String::from);
        // A server winding down after a stop is no longer running: nothing joins or attaches to it.
        // (A server before this release answers "running" until its `/admin` closes; `stop()` waits for that.)
        if status_str.as_deref() == Some("stopping") {
            return HostStatus { active: false, starting, status: status_str, ..HostStatus::default() };
        }
        let pid = admin_val
            .get("pid")
            .and_then(Value::as_u64)
            .map(|v| v as u32);
        let tick = admin_val.get("tick").and_then(Value::as_u64);
        let started_at = admin_val.get("startedAt").and_then(Value::as_u64);
        let players: Vec<HostedPlayer> = admin_val
            .get("players")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let bans: Vec<Value> = admin_val
            .get("bans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let transport = admin_val.get("transport").cloned();
        let battle = admin_val.get("battle").and_then(HostBattle::from_status);
        let network = admin_val
            .get("network")
            .filter(|value| value.is_object())
            .and_then(|value| serde_json::from_value(value.clone()).ok());

        // Compute elapsed uptime in seconds from `startedAt` as a baseline before `/info` is queried.
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut uptime = started_at.map(|s| now_ms.saturating_sub(s) / 1000);

        let mut id = None;
        let mut name = None;
        let mut map = None;
        let mut map_name = None;
        let mut side = None;
        let mut mode = None;
        let mut query = None;
        let mut max_players = None;
        let mut port = Some(self.config.game_port);

        // Enrich with `GET /info` from the game port (`name`, `query`, `maxPlayers`, `uptime`, `battle`).
        if let Ok(info_val) = self.fetch_info_raw() {
            id = info_val.get("id").and_then(Value::as_str).map(String::from);
            name = info_val
                .get("name")
                .and_then(Value::as_str)
                .map(String::from);
            query = info_val
                .get("query")
                .and_then(Value::as_str)
                .map(String::from);
            max_players = info_val
                .get("maxPlayers")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            if let Some(p) = info_val.get("port").and_then(Value::as_u64) {
                port = Some(p as u16);
            }
            if let Some(u) = info_val.get("uptime").and_then(Value::as_u64) {
                uptime = Some(u);
            }
            if let Some(battle) = info_val.get("battle").and_then(Value::as_object) {
                map = battle.get("map").and_then(Value::as_str).map(String::from);
                map_name = battle
                    .get("mapName")
                    .and_then(Value::as_str)
                    .map(String::from);
                side = battle.get("side").and_then(Value::as_str).map(String::from);
                mode = battle.get("mode").and_then(Value::as_str).map(String::from);
            }
            // Fall back to parsing `?map=...&side=...` from `query` when `battle` is omitted.
            if map.is_none() {
                if let Some(ref q) = query {
                    map = extract_query_param(q, "map");
                }
            }
            if side.is_none() {
                if let Some(ref q) = query {
                    side = extract_query_param(q, "side");
                }
            }
        }

        HostStatus {
            active: true,
            starting,
            status: status_str,
            id,
            battle,
            pid,
            tick,
            started_at,
            uptime,
            name,
            map,
            map_name,
            side,
            mode,
            query,
            max_players,
            port,
            admin_port: Some(self.config.admin_port),
            players,
            bans,
            transport,
            network,
        }
    }

    /// Queries `/admin` (`{"action": "status"}`) and `GET /info` on the game port to build a
    /// [`HostJoinInfo`] for `127.0.0.1:<game_port>` (`async function joinInfo()` in the desktop host).
    pub fn join_info(&self) -> Result<HostJoinInfo, String> {
        // Verify `/admin` reports `status == "running"` (`if (current.status !== 'running') throw Error('Hosted server is still starting')`).
        let current = self.admin(&json!({ "action": "status" }))?;
        self.join_running(&current)
    }

    fn join_running(&self, current: &Value) -> Result<HostJoinInfo, String> {
        if current.get("status").and_then(Value::as_str) != Some("running") {
            return Err("Hosted server is still starting".to_string());
        }
        let pid = current
            .get("pid")
            .and_then(Value::as_u64)
            .map(|v| v as u32);
        let started_at = current.get("startedAt").and_then(Value::as_u64);

        // Fetch `GET http://127.0.0.1:<game_port>/info` (`if (!response.ok) throw Error('Hosted server is unavailable')`).
        let info_val = self
            .fetch_info_raw()
            .map_err(|_| "Hosted server is unavailable".to_string())?;
        let mut obj = info_val
            .as_object()
            .cloned()
            .ok_or_else(|| "Hosted server is unavailable".to_string())?;

        // Merge `address: "127.0.0.1"` and `port: GAME_PORT` (`{ ...await response.json(), address: '127.0.0.1', port: GAME_PORT }`).
        obj.insert(
            "address".to_string(),
            Value::String("127.0.0.1".to_string()),
        );
        obj.insert("port".to_string(), json!(self.config.game_port));
        if let Some(p) = pid {
            obj.insert("pid".to_string(), json!(p));
        }

        let join: HostJoinInfo = serde_json::from_value(Value::Object(obj))
            .map_err(|_| "Hosted server is unavailable".to_string())?;

        // Persist the attach record so subsequent startups or CLI tools know the active server details.
        let unit = self.state.lock().ok().and_then(|g| g.unit.clone());
        let _ = self.write_attach_record(&AttachRecord {
            pid,
            admin_port: self.config.admin_port,
            game_port: self.config.game_port,
            started_at,
            unit,
            kept_running: false,
        });
        if let Ok(mut guard) = self.state.lock() {
            guard.attached = Some(join.clone());
        }

        Ok(join)
    }

    /// Probes `<state_root>/operator-token`, `/admin` (`{"action": "status"}`), and `/info` on startup
    /// to attach to an already-running `bfeserver` left behind by a previous client session.
    ///
    /// Returns `Ok(Some(HostJoinInfo))` when an active running server is found and adopted,
    /// `Ok(None)` when no server is running, or `Err(message)` if a server is mid-startup or faulted.
    pub fn attach(&self) -> Result<Option<HostJoinInfo>, String> {
        // Without `<state_root>/operator-token`, no previous hosted server exists to attach to.
        if !self.token_path().is_file() {
            return Ok(None);
        }
        // Probe `/admin`; if connection fails, any previous server has already exited.
        let Ok(current) = self.admin(&json!({ "action": "status" })) else {
            return Ok(None);
        };
        let status_str = current
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if status_str != "running" {
            return Err("Hosted server is still starting".to_string());
        }
        let join = self.join_info()?;
        Ok(Some(join))
    }

    /// Starts a detached `bfeserver` instance with `options`, or attaches to the existing server if
    /// one is already running (`async function start(options)` in the desktop host).
    pub fn start(&self, options: &HostOptions) -> Result<HostJoinInfo, String> {
        self.start_from_menu(options).map_err(|error| error.message)
    }

    /// As [`Self::start`], returning the failed mission separately for the playlist editor.
    pub fn start_from_menu(&self, options: &HostOptions) -> Result<HostJoinInfo, HostStartError> {
        // Step 1: If a server is already active in `<state_root>`, attach to it instead of spawning a second `bfeserver`
        // (`const current = await status(); if (current.active) return joinInfo();` in the desktop host).
        let mut current = self.status();
        if current.status.as_deref() == Some("stopping") {
            // A server of this folder is winding down (stopped from elsewhere, or a stop whose wait ran
            // out): a new one must not start on its ports until it has gone.
            if !self.wait_until_gone() {
                return Err("The previous server is still stopping. Try again in a moment.".to_string().into());
            }
            current = self.status();
        }
        if current.active {
            return self.join_info().map_err(Into::into);
        }

        // Step 2: Validate `options` (`if (!options || ...) throw Error('Invalid host settings')`).
        options.validate()?;

        // Step 2b: a game this build cannot play is refused before anything is read or launched.
        options.family.require_available().map_err(|e| e.to_string())?;
        for entry in &options.playlist {
            if swbf2::is_entry(entry) {
                GameFamily::Swbf2.require_available().map_err(|e| e.to_string())?;
            }
        }

        // Step 3: Require online privacy notice consent before public hosting
        // (`if (options.mode === 'public' && !await consent()) throw Error('Accept the online privacy notice before hosting publicly.')`).
        if options.mode == HostMode::Public && !self.config.online_consent {
            return Err("Accept the online privacy notice before hosting publicly.".to_string().into());
        }

        check_host_content_present(&self.config.content_root, &self.config.mods_dir, options)?;
        self.spawn_server(options).map_err(Into::into)
    }

    fn spawn_server(&self, options: &HostOptions) -> Result<HostJoinInfo, String> {
        let content_root = &self.config.content_root;
        // Step 5: Verify that the bundled `bfeserver` executable exists
        // (`throw Error('The server runtime is missing. Install the complete desktop release.')`).
        if !self.config.executable.is_file() {
            return Err(
                "The server runtime is missing. Install the complete desktop release.".to_string(),
            );
        }
        let executable_abs =
            fs::canonicalize(&self.config.executable).unwrap_or_else(|_| self.config.executable.clone());

        ensure_dir_mode_700(&self.config.state_root)?;

        // Step 6: Write `<state_root>/config.json` with mode `0600` using strictly valid `bfeserver` config keys.
        let mut server_cfg = options.to_server_config_json(
            &self.config.engine_root,
            content_root,
            self.config.game_port,
            &self.config.master_url,
        );
        server_cfg["modsDir"] = json!(self.config.mods_dir.to_string_lossy());
        let cfg_bytes = serde_json::to_vec_pretty(&server_cfg)
            .map_err(|e| format!("Failed to serialize server config: {e}"))?;
        write_file_mode_600(&self.config_path(), &cfg_bytes)?;

        // Step 7: Open `<state_root>/hosting.log` (mode `0600`), truncating if over `LOG_ROTATE_BYTES` (8 MiB).
        let log_path = self.log_path();
        if let Ok(meta) = fs::metadata(&log_path) {
            if meta.len() > LOG_ROTATE_BYTES {
                write_file_mode_600(&log_path, b"")?;
            }
        }
        let log_stdout = open_log_append_600(&log_path)?;
        let log_stderr = log_stdout
            .try_clone()
            .map_err(|e| format!("Failed to clone hosting log descriptor: {e}"))?;

        // Step 8: Build the child environment (`BFE_STATE_DIR`, `BFE_ENGINE_DIR`, `BFE_DATA_DIR`, `PORT`).
        let mut server_env = BTreeMap::new();
        server_env.insert(
            "BFE_STATE_DIR".to_string(),
            self.config.state_root.to_string_lossy().into_owned(),
        );
        server_env.insert(
            "BFE_ENGINE_DIR".to_string(),
            self.config.engine_root.to_string_lossy().into_owned(),
        );
        server_env.insert(
            "BFE_DATA_DIR".to_string(),
            content_root.to_string_lossy().into_owned(),
        );
        server_env.insert("PORT".to_string(), self.config.admin_port.to_string());

        let args = vec!["--serve".to_string()];

        if let Ok(mut guard) = self.state.lock() {
            guard.starting = true;
            guard.unit = None;
        }

        // Ensure `starting` is reset when `start()` returns.
        struct StartingGuard(Arc<Mutex<ControllerInner>>);
        impl Drop for StartingGuard {
            fn drop(&mut self) {
                if let Ok(mut g) = self.0.lock() {
                    g.starting = false;
                }
            }
        }
        let _starting_guard = StartingGuard(Arc::clone(&self.state));

        // Step 9: Spawn outside via `systemd-run --user` when `launch_outside` is enabled, falling
        // back to a detached `std::process::Command` child (`if (outside()) unit = await startOutside(...)`).
        let mut unit: Option<String> = None;
        let mut child: Option<Child> = None;

        if self.config.launch_outside {
            unit = start_outside(&StartOutsideOptions {
                executable: executable_abs.clone(),
                args: args.clone(),
                env: server_env.clone(),
                password: options.password.clone(),
                log: log_path.clone(),
                systemd_run_program: self.config.systemd_run_program.clone(),
            });
            if let Ok(mut guard) = self.state.lock() {
                guard.unit = unit.clone();
            }
        }

        if unit.is_none() {
            drop(log_stdout);
            drop(log_stderr);
            let stdout_file = open_log_append_600(&log_path)?;
            let stderr_file = stdout_file
                .try_clone()
                .map_err(|e| format!("Failed to clone hosting log descriptor: {e}"))?;

            let mut cmd = Command::new(&executable_abs);
            cmd.args(&args)
                .current_dir(&self.config.state_root)
                .stdin(Stdio::null())
                .stdout(Stdio::from(stdout_file))
                .stderr(Stdio::from(stderr_file));

            for (k, v) in &server_env {
                cmd.env(k, v);
            }
            if let Some(password) = &options.password {
                cmd.env(PASSWORD_ENV, password.reveal());
            }

            // Place the child in its own process group on Unix (`detached: true` in Node)
            // so terminal signals sent to the client do not terminate `bfeserver`.
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }

            // Use `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW` on Windows
            // so `bfeserver.exe` survives client exit without opening a console window.
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(WINDOWS_HOST_CREATION_FLAGS);
            }

            let spawned = cmd
                .spawn()
                .map_err(|e| format!("Failed to start server process: {e}"))?;
            child = Some(spawned);
        }

        // The server checks every battle before opening the game port. A large mod
        // rotation can take minutes. Give it up to ten minutes while it answers
        // "loading", keeping the one-minute limit for an unresponsive server.
        let mut attempts = self.config.ready_poll_attempts;
        for i in 0..attempts.saturating_mul(10) {
            if let Some(ref unit_name) = unit {
                if i > 0
                    && !unit_active_with_program(&self.config.systemctl_program, unit_name)
                {
                    return Err("Server exited. See the hosting log.".to_string());
                }
            }
            if let Some(ref mut proc) = child {
                match proc.try_wait() {
                    Ok(Some(status)) => {
                        let code = status.code().unwrap_or(1);
                        return Err(format!("Server exited ({code}). See the hosting log."));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        return Err(format!("Server process error: {err}"));
                    }
                }
            }

            let current = self.admin(&json!({ "action": "status" }));
            if current.as_ref().is_ok_and(|s| s["status"] == "fault") {
                // It will not recover by itself, and left running it would keep the next start out.
                let reason = self.fault_reason();
                let _ = self.stop();
                return Err(reason.unwrap_or_else(|| "The server could not load the battle. See the hosting log.".to_string()));
            }
            if !current.as_ref().is_ok_and(|s| s["status"] == "loading") {
                if let Ok(info) = current.and_then(|s| self.join_running(&s)) {
                    return Ok(info);
                }
                attempts -= 1;
                if attempts == 0 {
                    break;
                }
            }

            thread::sleep(self.config.ready_poll_interval);
        }

        Err("The server is still starting. Check its status or hosting log.".to_string())
    }

    /// Why the server refused its rotation, from `GET /healthz`.
    fn fault_reason(&self) -> Option<String> {
        let (_, body) = loopback_http_request(self.config.admin_port, "GET", "/healthz", &[], None, self.config.http_timeout).ok()?;
        let health: Value = serde_json::from_slice(&body).ok()?;
        health["error"].as_str().map(str::to_string)
    }

    /// Stops the hosted server gracefully via `POST /admin` `{"action": "stop"}` using the
    /// bearer token in `<state_root>/operator-token` (`if (action === 'stop') return admin({ action: 'stop' })` in the desktop host).
    ///
    /// Removes `<state_root>/attach.json` once the stop command is accepted.
    pub fn stop(&self) -> Result<Value, String> {
        let resp = self.request_stop(None)?;
        // The server answers before it has stopped: it still unregisters from the online directory and
        // closes its sessions, its `/admin` last. Wait for that (bounded), so a `status()` or `start()`
        // right after sees no server, not one about to vanish.
        if !self.wait_until_gone() {
            eprintln!("hosted server still answering {} s after the stop request", STOP_WAIT.as_secs());
        }
        Ok(resp)
    }

    /// [`Self::stop`] for a player who waits for it: an error when the server still answers after
    /// the wait, as its ports are not free then.
    pub fn shut_down(&self, seen: &str) -> Result<(), String> {
        self.request_stop(Some(seen))?;
        if self.wait_until_gone() { Ok(()) } else { Err("The previous server is still stopping. Try again in a moment.".into()) }
    }

    /// Asks the hosted server to stop and clears the local attach state, without waiting for it to go:
    /// for a client that exits right after (nothing will start on its ports from here).
    fn request_stop(&self, seen: Option<&str>) -> Result<Value, String> {
        // Send `{"action": "stop"}` over loopback `/admin` and clear the local attach state.
        let mut command = json!({ "action": "stop" });
        if let Some(seen) = seen {
            command["match"] = json!(seen);
        }
        let resp = self.admin(&command)?;
        let _ = fs::remove_file(self.attach_path());
        if let Ok(mut guard) = self.state.lock() {
            guard.attached = None;
            guard.unit = None;
        }
        Ok(resp)
    }

    /// Waits, at most `STOP_WAIT`, until the hosted server's `/admin` no longer answers. Whether it went.
    fn wait_until_gone(&self) -> bool {
        let deadline = std::time::Instant::now() + STOP_WAIT;
        loop {
            if self.admin(&json!({ "action": "status" })).is_err() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            thread::sleep(STOP_POLL);
        }
    }

    /// Restarts the active match on the hosted server via `POST /admin` `{"action": "restart"}`
    /// (`if (action === 'restart') return admin({ action: 'restart' })` in the desktop host).
    pub fn restart(&self) -> Result<Value, String> {
        self.admin(&json!({ "action": "restart" }))
    }

    /// Kicks a player by 64-character lowercase hex identity (`action === 'kick'` in the desktop host).
    pub fn kick(&self, id: &str, reason: &str) -> Result<Value, String> {
        self.moderation_action("kick", id, reason)
    }

    /// Bans a player for 24 hours by 64-character lowercase hex identity (`action === 'ban'` in the desktop host).
    pub fn ban(&self, id: &str, reason: &str) -> Result<Value, String> {
        self.moderation_action("ban", id, reason)
    }

    /// Removes a local ban for a 64-character lowercase hex identity (`action === 'unban'` in the desktop host).
    pub fn unban(&self, id: &str, reason: &str) -> Result<Value, String> {
        self.moderation_action("unban", id, reason)
    }

    /// Shared moderation helper porting `if (action === 'kick' || action === 'ban' || action === 'unban')`
    /// from `createHostController` in the desktop host.
    fn moderation_action(&self, action: &str, id: &str, reason: &str) -> Result<Value, String> {
        // Require a 64-character lowercase hex player digest (`!/^[a-f0-9]{64}$/.test(value.id)`).
        if !is_hex_64_lower(id) {
            return Err("Invalid player identity".to_string());
        }
        // Clip the operator reason to 240 characters (`String(value.reason || '').slice(0, 240)`).
        let clipped_reason: String = reason.chars().take(240).collect();
        let mut payload = Map::new();
        payload.insert("action".to_string(), Value::String(action.to_string()));
        payload.insert("id".to_string(), Value::String(id.to_string()));
        if action == "ban" {
            payload.insert("hours".to_string(), json!(24));
        }
        payload.insert("reason".to_string(), Value::String(clipped_reason));
        self.admin(&Value::Object(payload))
    }

    /// Returns `Some(ClosePrompt)` when the hosted server is currently active so the client shell
    /// can prompt the user before closing, or `None` when no hosted server is running
    /// (`before-quit` handler in the desktop host, lines 1060-1071).
    pub fn close_prompt(&self) -> Option<ClosePrompt> {
        if self.status().active {
            Some(ClosePrompt::new())
        } else {
            None
        }
    }

    /// Applies the user's [`CloseChoice`] when closing the client while a hosted server is running
    /// (`before-quit` handler in the desktop host, lines 1061-1071):
    /// - [`CloseChoice::KeepRunning`]: leaves `bfeserver` running in the background, updates
    ///   `<state_root>/attach.json` with `kept_running: true`, and returns `Ok(true)` (allow client exit).
    /// - [`CloseChoice::StopAndQuit`]: sends `POST /admin {"action": "stop"}` to stop the server
    ///   and returns `Ok(true)` (allow client exit).
    /// - [`CloseChoice::Cancel`]: leaves the server running and returns `Ok(false)` (abort client exit).
    pub fn apply_close_choice(&self, choice: CloseChoice) -> Result<bool, String> {
        match choice {
            CloseChoice::KeepRunning => {
                // Record `kept_running: true` in `<state_root>/attach.json` so the next launch finds the server.
                let current = self.status();
                let unit = self.state.lock().ok().and_then(|g| g.unit.clone());
                let record = AttachRecord {
                    pid: current.pid,
                    admin_port: self.config.admin_port,
                    game_port: self.config.game_port,
                    started_at: current.started_at,
                    unit,
                    kept_running: true,
                };
                self.write_attach_record(&record)?;
                Ok(true)
            }
            CloseChoice::StopAndQuit => {
                // Stop the server (`host('stop')` in the desktop host) and allow the client to exit: the
                // client is going, so it does not wait for the server to wind down.
                let _ = self.request_stop(None);
                Ok(true)
            }
            CloseChoice::Cancel => {
                // Cancel the close event (`event.preventDefault()` in the desktop host).
                Ok(false)
            }
        }
    }

    /// Reads `<state_root>/attach.json` if present.
    pub fn read_attach_record(&self) -> Option<AttachRecord> {
        let raw = bfe_content::files::read_text(&self.attach_path(), 1024 * 1024).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Writes `<state_root>/attach.json` with mode `0600`.
    fn write_attach_record(&self, record: &AttachRecord) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|e| format!("Failed to serialize attach record: {e}"))?;
        write_file_mode_600(&self.attach_path(), &bytes)
    }

    /// Performs `GET http://127.0.0.1:<game_port>/info` and parses the JSON response.
    fn fetch_info_raw(&self) -> Result<Value, String> {
        let (status, body) = loopback_http_request(
            self.config.game_port,
            "GET",
            "/info",
            &[],
            None,
            self.config.http_timeout,
        )?;
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| e.to_string())
    }
}

/// Validates a 64-character lowercase hexadecimal identity (`/^[a-f0-9]{64}$/` in the desktop host).
fn is_hex_64_lower(value: &str) -> bool {
    // Check that the string is 64 ASCII lowercase hex characters (`0-9` or `a-f`).
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Extracts a single parameter from a `?k=v&...` query string.
fn extract_query_param(query: &str, key: &str) -> Option<String> {
    // Strip any leading `?` and scan `&`-delimited `key=value` pairs.
    let trimmed = query.trim_start_matches('?');
    for pair in trimmed.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key && !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Ensures `dir` exists and sets permissions to `0700` on Unix (`mkdirSync(stateRoot, { recursive: true, mode: 0o700 })`).
fn ensure_dir_mode_700(dir: &Path) -> Result<(), String> {
    // Create the directory hierarchy and restrict Unix permissions to owner rwx (`0700`).
    fs::create_dir_all(dir)
        .map_err(|e| format!("Failed to create host state directory {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
            format!(
                "Failed to set 0700 permissions on {}: {e}",
                dir.display()
            )
        })?;
    }
    Ok(())
}

/// Writes `content` to `path` and sets file permissions to `0600` on Unix (`mode: 0o600` in the desktop host).
fn write_file_mode_600(path: &Path, content: &[u8]) -> Result<(), String> {
    // Open `path` with create+truncate and mode `0600` on Unix so secrets and configs are owner-only.
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Failed to open {} for writing: {e}", path.display()))?;
    file.write_all(content)
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
    file.flush()
        .map_err(|e| format!("Failed to flush {}: {e}", path.display()))?;
    // Explicitly enforce `0600` even if the file already existed with broader permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Opens `path` in append mode with `0600` permissions on Unix (`openSync(log, 'a', 0o600)` in the desktop host).
fn open_log_append_600(path: &Path) -> Result<File, String> {
    // Open or create the log file in append mode with `0600` permissions on Unix.
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|e| format!("Failed to open hosting log {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Minimal HTTP/1.1 client over `std::net::TcpStream` for loopback `/admin` and `/info` requests.
///
/// Connects to `127.0.0.1:<port>` with `timeout`, sends the request headers and optional body,
/// and reads the response status code and body without pulling in any external HTTP crate.
fn loopback_http_request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    // Connect to `127.0.0.1:<port>` with bounded connect, read, and write timeouts.
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {addr}: {e}"))?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;

    // Format the HTTP/1.1 request line, headers, and `Content-Length` when a body is present.
    let body_bytes = body.unwrap_or(&[]);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    // Write the HTTP request headers and optional payload bytes to the loopback socket.
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write headers: {e}"))?;
    if !body_bytes.is_empty() {
        stream
            .write_all(body_bytes)
            .map_err(|e| format!("write body: {e}"))?;
    }
    let _ = stream.flush();

    // Read the complete response until EOF (`Connection: close`) and split headers from body at `\r\n\r\n`.
    let deadline = std::time::Instant::now().checked_add(timeout).ok_or("invalid HTTP timeout")?;
    let raw = bfe_transport::tcp::read_reply(&mut stream, deadline, 1024 * 1024)
        .map_err(|e| format!("read response: {e}"))?;

    let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("malformed HTTP response".to_string());
    };
    let header_str = String::from_utf8_lossy(&raw[..header_end]);
    let status_line = header_str.lines().next().unwrap_or_default();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;

    let payload = raw[header_end + 4..].to_vec();
    Ok((status_code, payload))
}

#[cfg(test)]
mod tests {
    // Rehearsal probe (not run by default): hosts a PUBLIC game exactly as the CREATE tab does
    // (BFE_HOST_SERVER_BIN, master BFE_MASTER_URL, state BFE_HOST_PROBE_STATE, content
    // BFE_HOST_PROBE_CONTENT), prints its identity and keeps it up BFE_HOST_PROBE_SECONDS.
    #[test]
    #[ignore]
    fn host_probe() -> Result<(), String> {
        let var = |name: &str| std::env::var(name).map_err(|_| format!("{name} not set"));
        let mut config = HostControllerConfig::new(
            PathBuf::from(var("BFE_HOST_PROBE_STATE")?),
            PathBuf::from(var("BFE_HOST_PROBE_CONTENT")?),
        );
        config.master_url = var("BFE_MASTER_URL")?;
        config.online_consent = true;
        let host = HostController::new(config)?;
        let options = HostOptions {
            name: "Hosted rehearsal (private)".to_string(),
            mode: HostMode::Public,
            ..HostOptions::default()
        };
        let info = host.start(&options)?;
        eprintln!("HOST UP id {} port {}", info.id, info.port);
        let seconds = var("BFE_HOST_PROBE_SECONDS")?.parse::<u64>().map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_secs(seconds));
        host.stop()?;
        Ok(())
    }

    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Creates a unique temporary directory under `std::env::temp_dir()` for a unit test.
    fn temp_test_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let dir = env::temp_dir().join(format!("bfe-host-test-{label}-{pid}-{n}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    /// Allocates an ephemeral loopback TCP port (`127.0.0.1:0`) for isolated controller tests.
    fn free_loopback_port() -> u16 {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    /// Populates a minimal prepared content directory with `common/common.json` and `maps/nab2/map.json`.
    fn create_fake_content_dir(root: &Path) {
        let common_dir = root.join("common");
        let map_dir = root.join("maps").join("nab2");
        fs::create_dir_all(&common_dir).unwrap();
        fs::create_dir_all(&map_dir).unwrap();
        fs::write(common_dir.join("common.json"), b"{}").unwrap();
        fs::write(map_dir.join("map.json"), b"{}").unwrap();
    }

    /// Verifies `resolve_admin_port` (`18460`) and `resolve_game_port` (`18461`) against
    /// `BFE_HOST_ADMIN_PORT` and `BFE_HOST_GAME_PORT` (`const port = (name, fallback) => ...` in the desktop host).
    #[test]
    fn port_resolution_honors_env_and_bounds() {
        // Verify default ports and `BFE_HOST_ADMIN_PORT` / `BFE_HOST_GAME_PORT` overrides (the desktop host).
        let mut env_map = BTreeMap::new();
        assert_eq!(resolve_admin_port(&env_map), 18460);
        assert_eq!(resolve_game_port(&env_map), 18461);

        env_map.insert("BFE_HOST_ADMIN_PORT".to_string(), "19460".to_string());
        env_map.insert("BFE_HOST_GAME_PORT".to_string(), "19461".to_string());
        assert_eq!(resolve_admin_port(&env_map), 19460);
        assert_eq!(resolve_game_port(&env_map), 19461);

        for invalid in ["0", "65536", "-1", "abc", ""] {
            env_map.insert("BFE_HOST_ADMIN_PORT".to_string(), invalid.to_string());
            assert_eq!(resolve_admin_port(&env_map), 18460);
        }
    }

    /// Verifies `HostOptions::validate` and `HostOptions::to_server_config_json` against the
    /// validation rules in the desktop host and the config schema in `bfe-server/src/config.rs`.
    #[test]
    fn host_options_validation_and_config_mapping_match_server_schema() {
        // Verify validation rules and strict `config.json` key mapping (`createHostController.start` in the desktop host).
        let mut opts = HostOptions::default();
        assert!(opts.validate().is_ok());

        opts.name = "   ".to_string();
        assert_eq!(opts.validate().unwrap_err(), "Invalid host settings");
        opts.name = "x".repeat(81);
        assert_eq!(opts.validate().unwrap_err(), "Invalid host settings");
        opts.name = "Echo Base".to_string();

        opts.max_players = 1;
        assert_eq!(opts.validate().unwrap_err(), "Invalid host settings");
        opts.max_players = 65;
        assert_eq!(opts.validate().unwrap_err(), "Invalid host settings");
        opts.max_players = 16;

        opts.map = "../bad".to_string();
        assert_eq!(opts.validate().unwrap_err(), "Invalid host settings");
        opts.map = "nab2".to_string();

        opts.side = "rebels".to_string();
        assert_eq!(opts.validate().unwrap_err(), "Invalid host settings");
        opts.side = "rep".to_string();

        let cfg_json = opts.to_server_config_json(
            Path::new("/opt/example/engine"),
            Path::new("/opt/example/content"),
            18461,
            DEFAULT_MASTER_URL,
        );
        let obj = cfg_json.as_object().unwrap();
        let expected_keys = [
            "name",
            "engine",
            "data",
            "rotation",
            "maxPlayers",
            "onlineNoticeAccepted",
            "master",
            "relayPolicy",
            "honorGlobalBans",
            "gamePort",
            "ai",
        ];
        assert_eq!(obj.len(), expected_keys.len());
        for k in expected_keys {
            assert!(obj.contains_key(k), "missing expected key {k}");
        }
        assert_eq!(obj["name"], "Echo Base");
        assert_eq!(obj["onlineNoticeAccepted"], false);
        assert_eq!(obj["relayPolicy"], "never");
        assert_eq!(obj["rotation"], json!(["swbf1/nab2:rep:conquest"]));
        // A hosted game fields Enhanced bots unless the host asks for none.
        assert_eq!(obj["ai"], "enhanced");
        opts.ai_units_per_team = Some(0);
        let off = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(off["ai"], "off");
    }

    // Min Players to Start and Show Player Names reach the server's config only when the host
    // changed them; a host asking for more players than may join is refused.
    #[test]
    fn min_players_and_show_names_reach_the_servers_config() {
        let mut opts = HostOptions { max_players: 8, ..HostOptions::default() };
        let start = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert!(start.get("minPlayers").is_none() && start.get("showNames").is_none());
        assert!(!serde_json::to_string(&opts).unwrap().contains("minPlayers"));
        (opts.min_players, opts.show_names) = (Some(4), Some(false));
        assert!(opts.validate().is_ok());
        let set = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!((set["minPlayers"].clone(), set["showNames"].clone()), (json!(4), json!(false)));
        let back: HostOptions = serde_json::from_str(&serde_json::to_string(&opts).unwrap()).unwrap();
        assert_eq!((back.min_players, back.show_names), (Some(4), Some(false)));
        opts.min_players = Some(9);
        assert_eq!(opts.validate().unwrap_err(), "Min Players to Start is more than Max Players.");
    }

    // Spawn Protection reaches the server's config only when the host sets seconds.
    #[test]
    fn spawn_protection_reaches_the_servers_config_only_when_set() {
        let mut opts = HostOptions { max_players: 8, ..HostOptions::default() };
        let start = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert!(start.get("spawnProtection").is_none());
        assert!(!serde_json::to_string(&opts).unwrap().contains("spawnProtection"));
        opts.spawn_protection = Some(5);
        let set = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(set["spawnProtection"], json!(5));
        let back: HostOptions = serde_json::from_str(&serde_json::to_string(&opts).unwrap()).unwrap();
        assert_eq!(back.spawn_protection, Some(5));
        // The spawn wave: the game's 15 writes nothing, other seconds (0 too) reach spawnWave.
        opts.spawn_wave = Some(15);
        assert!(opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL).get("spawnWave").is_none());
        opts.spawn_wave = Some(0);
        assert_eq!(opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL)["spawnWave"], json!(0));
        // In range it stands; out of range is refused, never written.
        assert_eq!(HostOptions { spawn_protection: Some(10), spawn_wave: Some(30), ..opts.clone() }.validate(), Ok(()));
        for (protection, wave) in [(Some(11), None), (None, Some(31)), (Some(255), Some(255))] {
            let odd = HostOptions { spawn_protection: protection, spawn_wave: wave, ..opts.clone() };
            assert_eq!(odd.validate(), Err("Invalid host settings".to_string()), "{protection:?} {wave:?}");
            let serialized = serde_json::to_string(&odd).unwrap();
            assert!(!serialized.contains("spawnProtection"), "{serialized}");
            assert!(!serialized.contains("spawnWave"), "{serialized}");
        }
    }

    // The bot hold reaches the server's config only when the host sets it: the countdown's own
    // ten seconds write nothing, other seconds reach botHoldSeconds next to the mode, and a
    // mode or seconds outside the Host page's ranges are refused and never written.
    #[test]
    fn bot_hold_reaches_the_servers_config_only_when_set() {
        let mut opts = HostOptions { max_players: 8, ..HostOptions::default() };
        let start = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert!(start.get("botHold").is_none() && start.get("botHoldSeconds").is_none());
        assert!(!serde_json::to_string(&opts).unwrap().contains("botHold"));
        opts.bot_hold = Some("firstPlayer".into());
        let set = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(set["botHold"], json!("firstPlayer"));
        assert!(set.get("botHoldSeconds").is_none(), "seconds belong to the countdown only");
        (opts.bot_hold, opts.bot_hold_seconds) = (Some("countdown".into()), Some(10));
        let set = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(set["botHold"], json!("countdown"));
        assert!(set.get("botHoldSeconds").is_none(), "the ten seconds the server starts from write nothing");
        opts.bot_hold_seconds = Some(25);
        let set = opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(set["botHoldSeconds"], json!(25));
        let back: HostOptions = serde_json::from_str(&serde_json::to_string(&opts).unwrap()).unwrap();
        assert_eq!((back.bot_hold.as_deref(), back.bot_hold_seconds), (Some("countdown"), Some(25)));
        for (mode, seconds) in [(Some("later".to_string()), None), (Some("countdown".into()), Some(0)), (Some("countdown".into()), Some(61))] {
            let odd = HostOptions { bot_hold: mode.clone(), bot_hold_seconds: seconds, ..opts.clone() };
            assert_eq!(odd.validate(), Err("Invalid host settings".to_string()), "{mode:?} {seconds:?}");
            let serialized = serde_json::to_string(&odd).unwrap();
            assert!(!serialized.contains("botHoldSeconds"), "{serialized}");
            if mode.as_deref() == Some("later") {
                assert!(!serialized.contains("botHold"), "{serialized}");
                assert!(odd.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL).get("botHold").is_none());
            }
        }
    }

    #[test]
    fn manage_server_reads_old_status_and_applies_rules_by_scenario_id() {
        use bfe_online::gameplay_rules::Rule;
        let mut status = json!({
            "match":"round", "entry":"yard", "next":"yard",
            "scenario":{"id":1}, "nextScenario":{"id":2}, "resumeScenario":{"id":1}
        });
        assert!(HostBattle::from_status(&status).unwrap().scenario.unwrap().gameplay_rules.is_empty());
        let rule = Rule::ControllerAimAssist;
        status["gameplayRules"] = json!({"1":{rule.key():false}, "2":{rule.key():true}});
        let battle = HostBattle::from_status(&status).unwrap();
        let wire = battle.clone().into_status(true);
        assert_eq!(wire["once"], true);
        assert_eq!(HostBattle::from_status(&wire).as_ref(), Some(&battle));
        assert_eq!(battle.scenario, battle.resume_scenario);
        assert!(!battle.scenario.unwrap().gameplay_rules[&rule]);
        assert!(battle.next_scenario.unwrap().gameplay_rules[&rule]);
        assert!(battle.previous_scenario.is_none());
    }

    // A rule the host turned on is one key of the server's config; none is written while off, so
    // the options and the file are the ones of a host without the rules.
    #[test]
    fn gameplay_rules_reach_the_servers_config_only_when_on() {
        use bfe_online::gameplay_rules::{Rule, Rules};
        let config = |opts: &HostOptions| opts.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        let off = HostOptions::default();
        assert!(!serde_json::to_string(&off).unwrap().contains("gameplayRules"));
        for rule in Rule::ALL {
            let on = HostOptions { gameplay_rules: Rules::from([rule]), ..HostOptions::default() };
            let mut written = config(&on);
            assert_eq!(written[rule.key()], json!(true));
            written.as_object_mut().unwrap().remove(rule.key());
            assert_eq!(written, config(&off));
            assert_eq!(serde_json::from_str::<HostOptions>(&serde_json::to_string(&on).unwrap()).unwrap(), on);
        }
    }

    /// Verifies that `HostController::start` returns the exact error strings from the desktop host
    /// when online consent, prepared map data, or the `bfeserver` binary is missing.
    #[test]
    fn start_enforces_consent_content_and_binary_errors() {
        // Verify exact error strings for missing consent, missing map, and missing binary.
        let dir = temp_test_dir("validation");
        let state_root = dir.join("state");
        let content_root = dir.join("content");
        let fake_bin = dir.join("bfeserver");

        let mut cfg = HostControllerConfig::new(state_root.clone(), content_root.clone());
        cfg.executable = fake_bin.clone();
        cfg.online_consent = false;
        let controller = HostController::new(cfg).unwrap();

        // Public mode without consent fails immediately.
        let mut pub_opts = HostOptions {
            mode: HostMode::Public,
            ..HostOptions::default()
        };
        assert_eq!(
            controller.start(&pub_opts).unwrap_err(),
            "Accept the online privacy notice before hosting publicly."
        );

        // LAN mode identifies the battle and the game data that is missing.
        pub_opts.mode = HostMode::Lan;
        let error = controller.start(&pub_opts).unwrap_err();
        assert!(error.contains("swbf1/nab2:rep:conquest") && error.contains("Battlefront (2004)"));

        // Create content; now missing server binary is reported.
        create_fake_content_dir(&content_root);
        assert_eq!(
            controller.start(&pub_opts).unwrap_err(),
            "The server runtime is missing. Install the complete desktop release."
        );

        let _ = fs::remove_dir_all(&dir);
    }

    // A 2004 host keeps the released options, checks and config whatever mode
    // the shell carried; a 2005 host is refused before content or the server.
    #[test]
    fn a_2004_host_is_the_released_host_and_a_2005_host_is_refused_first() {
        let released = serde_json::to_value(HostOptions::default()).unwrap();
        assert!(released.get("family").is_none() && released.get("gameMode").is_none(), "{released}");
        for mode in ["duel", "ConQuest", "../any"] {
            let options = HostOptions { game_mode: Some(mode.into()), ..HostOptions::default() };
            assert_eq!(options.validate(), Ok(()));
            assert_eq!(options.effective_rotation(), vec!["swbf1/nab2:rep:conquest"]);
        }
        let later = HostOptions { family: GameFamily::Swbf2, map: "kam9".into(), side: "imp".into(), game_mode: Some("hunt".into()), ..HostOptions::default() };
        assert_eq!(later.validate(), Ok(()));
        assert_eq!(later.effective_rotation(), vec!["swbf2/kam9:gcw:hunt"]);
        assert!(HostOptions { game_mode: Some("Hunt".into()), ..later.clone() }.validate().is_err());
        assert!(HostOptions { playlist: vec!["swbf2/kam9:rep:hunt".into()], ..HostOptions::default() }.validate().is_err());

        let dir = temp_test_dir("family");
        let cfg = HostControllerConfig::new(dir.join("state"), dir.join("content"));
        let controller = HostController::new(cfg).unwrap();
        // The build plays both games: what stops a host is game data not prepared.
        assert!(controller.start(&later).unwrap_err().contains("swbf2/kam9:gcw:hunt"));
        let mixed = HostOptions { playlist: vec!["swbf1/nab2:rep:conquest".into(), "swbf2/kam9:gcw:hunt".into()], ..HostOptions::default() };
        assert!(controller.start(&mixed).unwrap_err().contains("swbf1/nab2:rep:conquest"));
        let _ = fs::remove_dir_all(&dir);
    }

    // The options as the released build wrote them (its fields and attributes).
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ReleasedOptions {
        name: String,
        mode: HostMode,
        map: String,
        side: String,
        max_players: u32,
        relay: RelayPolicy,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        playlist: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ai_units_per_team: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ai_difficulty: Option<AiDifficulty>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reinforcements_pct: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        victory_timer_sec: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        friendly_fire: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heroes_enabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team_assignment: Option<TeamAssignment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_spawn: Option<bool>,
    }

    fn released(options: &HostOptions) -> String {
        let o = options.clone();
        serde_json::to_string(&ReleasedOptions {
            name: o.name,
            mode: o.mode,
            map: o.map,
            side: o.side,
            max_players: o.max_players,
            relay: o.relay,
            playlist: o.playlist,
            // Never written by this build: the released key stays out.
            password: None,
            ai_units_per_team: o.ai_units_per_team,
            ai_difficulty: o.ai_difficulty,
            reinforcements_pct: o.reinforcements_pct,
            victory_timer_sec: o.victory_timer_sec,
            friendly_fire: o.friendly_fire,
            heroes_enabled: o.heroes_enabled,
            team_assignment: o.team_assignment,
            auto_spawn: o.auto_spawn,
        })
        .unwrap()
    }

    // 2004 options are written byte for byte as the released build wrote them, whatever
    // family or mode they were read with; a 2005 host adds its family and mode.
    #[test]
    fn a_2004_host_writes_the_released_options() {
        let full = HostOptions {
            playlist: vec!["swbf1/nab2:rep:conquest".into()],
            password: HostPassword::new("pw"),
            ai_units_per_team: Some(4),
            ai_difficulty: Some(AiDifficulty::Hard),
            reinforcements_pct: Some(150),
            victory_timer_sec: Some(30),
            friendly_fire: Some(true),
            heroes_enabled: Some(false),
            team_assignment: Some(TeamAssignment::PlayerSelect),
            auto_spawn: Some(true),
            ..HostOptions::default()
        };
        for options in [HostOptions::default(), full.clone()] {
            for game_mode in [None, Some("duel".to_string())] {
                let options = HostOptions { game_mode, ..options.clone() };
                assert_eq!(serde_json::to_string(&options).unwrap(), released(&options));
            }
        }
        let read: HostOptions = serde_json::from_str(r#"{"name":"N","mode":"lan","map":"nab2","side":"rep","maxPlayers":8,"relay":"auto","family":"swbf1","gameMode":"duel"}"#).unwrap();
        assert_eq!((read.family, read.game_mode.as_deref()), (GameFamily::Swbf1, Some("duel")), "kept in memory");
        assert_eq!(serde_json::to_string(&read).unwrap(), r#"{"name":"N","mode":"lan","map":"nab2","side":"rep","maxPlayers":8,"relay":"auto"}"#);
        let later = HostOptions { family: GameFamily::Swbf2, game_mode: Some("hunt".into()), ..full };
        let written = serde_json::to_string(&later).unwrap();
        assert_eq!(written, format!(r#"{},"family":"swbf2","gameMode":"hunt"}}"#, released(&later).trim_end_matches('}')));
        // Everything comes back but the password, which is never written.
        assert_eq!(serde_json::from_str::<HostOptions>(&written).unwrap(), HostOptions { password: None, ..later });
    }

    /// Verifies `ClosePrompt` and `CloseChoice` against the `before-quit` dialog in the desktop host.
    #[test]
    fn close_prompt_matches_host_strings() {
        // Verify close dialog copy and button indices from the desktop host (`before-quit`).
        let prompt = ClosePrompt::new();
        assert_eq!(prompt.title, "Hosted server is running");
        assert_eq!(
            prompt.message,
            "Other players can keep playing after you close the app."
        );
        assert_eq!(
            prompt.buttons,
            ["Keep server running", "Stop server and quit", "Cancel"]
        );
        assert_eq!(prompt.choice_for_index(0), CloseChoice::KeepRunning);
        assert_eq!(prompt.choice_for_index(1), CloseChoice::StopAndQuit);
        assert_eq!(prompt.choice_for_index(2), CloseChoice::Cancel);
    }

    /// Verifies `start_outside` and `unit_active_with_program` (`startOutside` and `unitActive` in the desktop host).
    #[cfg(unix)]
    #[test]
    fn start_outside_builds_systemd_user_unit_and_checks_active() {
        // Verify `start_outside` and `unit_active_with_program`.
        let dir = temp_test_dir("outside");
        let args_out = dir.join("systemd-args.txt");
        let fake_systemd = dir.join("fake-systemd-run.sh");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nexit 0\n",
            args_out.display()
        );
        crate::test_programs::write(&fake_systemd, script.as_bytes());

        let mut env_map = BTreeMap::new();
        env_map.insert("PORT".to_string(), "18460".to_string());
        let log_path = dir.join("hosting.log");
        let unit = start_outside(&StartOutsideOptions {
            executable: PathBuf::from("/opt/example/bfeserver"),
            args: vec!["--serve".to_string()],
            env: env_map,
            password: HostPassword::new("open sesame"),
            log: log_path.clone(),
            systemd_run_program: fake_systemd.to_string_lossy().into_owned(),
        })
        .expect("systemd-run should return unit name");

        assert!(unit.starts_with("battlefront-eternal-server-"));
        let recorded = fs::read_to_string(&args_out).unwrap();
        assert!(recorded.contains("--user"));
        assert!(recorded.contains("--collect"));
        assert!(recorded.contains(&format!("--unit={unit}")));
        assert!(recorded.contains(&format!(
            "--property=StandardOutput=append:{}",
            log_path.display()
        )));
        assert!(recorded.contains("--setenv=PORT=18460"));
        // The password by name, its value in systemd-run's environment only.
        assert!(recorded.lines().any(|line| line == format!("--setenv={PASSWORD_ENV}")));
        assert!(!recorded.contains("open sesame"), "a password is on no command line");
        assert!(recorded.contains("/opt/example/bfeserver"));
        assert!(recorded.contains("--serve"));

        assert!(unit_active_with_program("true", &unit));
        assert!(!unit_active_with_program("false", &unit));

        let _ = fs::remove_dir_all(&dir);
    }

    /// Verifies the full `HostController` lifecycle (`start`, `status`, `attach`, `kick`, `ban`,
    /// `unban`, `restart`, `apply_close_choice`, and `stop`) against a fake server process.
    #[cfg(unix)]
    #[test]
    fn fake_server_lifecycle_spawn_attach_moderation_close_and_stop() {
        fake_server_lifecycle();
    }

    /// The fake `bfeserver` (`fake_bfeserver.py`): `stop_linger` seconds between a stop request and its
    /// listeners closing, with `/admin` status answering `stopping` meanwhile (`"running"`: a server of an
    /// earlier release, which said "running" until its `/admin` closed).
    #[cfg(unix)]
    fn fake_bfeserver(stop_linger: f64, stopping: &str) -> String {
        include_str!("fake_bfeserver.py")
            .replace("STOP_LINGER = 0.0", &format!("STOP_LINGER = {stop_linger:?}"))
            .replace("STOPPING_STATUS = \"running\"", &format!("STOPPING_STATUS = {stopping:?}"))
    }

    /// A controller hosting the fake server in a fresh folder, and LAN options for it. The fake is
    /// a Python program: on a busy computer it can take seconds to answer at all, so it has 400
    /// polls (20 s) to come up; a fake that answers is never waited for longer.
    #[cfg(unix)]
    fn fake_host(label: &str, stop_linger: f64, stopping: &str) -> (PathBuf, HostController, HostOptions) {
        fake_host_polling(label, stop_linger, stopping, 400, Duration::from_millis(50))
    }

    #[cfg(unix)]
    fn fake_host_polling(
        label: &str,
        stop_linger: f64,
        stopping: &str,
        polls: usize,
        interval: Duration,
    ) -> (PathBuf, HostController, HostOptions) {
        let dir = temp_test_dir(label);
        let state_root = dir.join("state");
        let content_root = dir.join("content");
        create_fake_content_dir(&content_root);
        fs::create_dir_all(&state_root).unwrap();
        let fake_server = dir.join("fake-bfeserver.py");
        crate::test_programs::write(&fake_server, fake_bfeserver(stop_linger, stopping).as_bytes());
        let mut cfg = HostControllerConfig::new(state_root, content_root);
        cfg.executable = fake_server;
        cfg.admin_port = free_loopback_port();
        cfg.game_port = free_loopback_port();
        cfg.launch_outside = false;
        cfg.ready_poll_attempts = polls;
        cfg.ready_poll_interval = interval;
        let opts = HostOptions {
            name: "Test LAN Host".to_string(),
            mode: HostMode::Lan,
            map: "nab2".to_string(),
            side: "rep".to_string(),
            max_players: 12,
            relay: RelayPolicy::Auto,
            ..HostOptions::default()
        };
        (dir, HostController::new(cfg).unwrap(), opts)
    }

    #[cfg(unix)]
    #[test]
    fn a_server_loading_the_playlist_gets_time_to_finish() {
        // The normal limit of 40 polls, which the fake's 42 "loading" answers outlast. The polls
        // before the fake answers at all count against that limit too: a quarter of a second apart,
        // they give it 10 s to come up.
        let (dir, controller, opts) = fake_host_polling("loading", 0.0, "stopping", 40, Duration::from_millis(250));
        let script = fake_bfeserver(0.0, "stopping").replace("LOADING_POLLS = 0", "LOADING_POLLS = 42");
        crate::test_programs::write(&controller.config.executable, script.as_bytes());
        // The fake answers "loading" for longer than the normal 40 polls.
        let result = controller.start(&opts);
        controller.stop().expect("stop");
        result.expect("join after loading");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_refuses_the_rotation_says_why_and_leaves_room_for_the_next() {
        let (dir, controller, opts) = fake_host("fault", 0.0, "stopping");
        let good = fs::read(&controller.config.executable).unwrap();
        let script = fake_bfeserver(0.0, "stopping").replace("FAULT = None", "FAULT = 'no battle on hill'");
        crate::test_programs::write(&controller.config.executable, script.as_bytes());
        assert_eq!(controller.start(&opts).unwrap_err(), "no battle on hill");
        assert!(!controller.status().active, "the refused server has gone");
        crate::test_programs::write(&controller.config.executable, &good);
        controller.start(&opts).expect("the next start is not kept out");
        controller.stop().expect("stop");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Stop, then host again at once: the second start must not attach to the server still winding down.
    /// The server here is one of an earlier release (it says "running" until its `/admin` closes), so this
    /// also holds for this client hosting such a server.
    #[cfg(unix)]
    #[test]
    fn a_start_right_after_a_stop_starts_a_new_server_instead_of_attaching_to_the_stopping_one() {
        let (dir, controller, opts) = fake_host("restart-earlier", 1.0, "running");
        let first = controller.start(&opts).expect("start").pid.expect("pid");
        controller.stop().expect("stop");
        // stop() returned once the old server's `/admin` had closed: nothing of it answers any more.
        assert!(!controller.status().active, "status() still finds the stopping server running");
        let second = controller.start(&opts).expect("start again").pid.expect("pid");
        assert_ne!(second, first, "start() attached to the server that was stopping");
        controller.stop().expect("stop");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A server of this release says "stopping" from the stop request on: it is not running, and a start
    /// (here after a stop sent from elsewhere) waits for it to go before starting a new one on its ports.
    #[cfg(unix)]
    #[test]
    fn a_stopping_server_is_not_running_and_a_start_waits_for_it_to_go() {
        let (dir, controller, opts) = fake_host("restart-stopping", 1.0, "stopping");
        let first = controller.start(&opts).expect("start").pid.expect("pid");
        controller.admin(&json!({ "action": "stop" })).expect("stop request");
        let st = controller.status();
        assert!(!st.active);
        assert_eq!(st.status.as_deref(), Some("stopping"));
        let began = std::time::Instant::now();
        let second = controller.start(&opts).expect("start after the stop").pid.expect("pid");
        assert_ne!(second, first);
        // It waited for the old server's listeners to close (the fake lingers a second), not failing on its ports.
        assert!(began.elapsed() >= Duration::from_millis(500), "{:?}", began.elapsed());
        controller.stop().expect("stop");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn fake_server_lifecycle() {
        // End-to-end test using a fake Python HTTP server script acting as `bfeserver --serve`.
        // Covers:
        // 1. Detached spawn, `config.json` (0600), `hosting.log` (0600) rotation, and readiness polling.
        // 2. Second `HostController` attaching via `attach()` and `start()` without spawning a second process.
        // 3. `status()`, `restart()`, `kick()`, `ban()`, and `unban()` moderation validation.
        // 4. `CloseChoice::KeepRunning` writing `attach.json` and `stop()` shutting down the server and logging unregistration.
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_test_dir("lifecycle");
        let state_root = dir.join("state");
        let content_root = dir.join("content");
        create_fake_content_dir(&content_root);

        let admin_port = free_loopback_port();
        let game_port = free_loopback_port();

        // Write a tiny Python fake `bfeserver` that reads `BFE_STATE_DIR` and `PORT`, writes `operator-token`,
        // serves `/admin` on `PORT` and `/info` on `gamePort` from `config.json`, logs every command to stdout,
        // and exits cleanly when `{"action": "stop"}` is received.
        let fake_server = dir.join("fake-bfeserver.py");
        let py_script = fake_bfeserver(0.0, "running");
        crate::test_programs::write(&fake_server, py_script.as_bytes());

        // Pre-populate a >8 MiB log file (`LOG_ROTATE_BYTES + 1024`) to verify log truncation on `start()`
        // (`if (existsSync(log) && statSync(log).size > 8388608) writeFileSync(log, '')` in the desktop host).
        fs::create_dir_all(&state_root).unwrap();
        let log_path = state_root.join("hosting.log");
        fs::write(&log_path, vec![b'x'; (LOG_ROTATE_BYTES as usize) + 1024]).unwrap();

        // Configure `HostController` to run against the temporary state directory, content root, and ports.
        let mut cfg = HostControllerConfig::new(state_root.clone(), content_root.clone());
        cfg.executable = fake_server.clone();
        cfg.admin_port = admin_port;
        cfg.game_port = game_port;
        cfg.launch_outside = false;
        // As at `fake_host`: 20 s for the Python fake to come up on a busy computer.
        cfg.ready_poll_attempts = 400;
        cfg.ready_poll_interval = Duration::from_millis(50);

        // Construct the controller and LAN `HostOptions` (`mode: Lan`, `map: "nab2"`, `side: "rep"`, `max_players: 12`).
        let controller = HostController::new(cfg.clone()).unwrap();
        let opts = HostOptions {
            name: "Test LAN Host".to_string(),
            mode: HostMode::Lan,
            map: "nab2".to_string(),
            side: "rep".to_string(),
            max_players: 12,
            relay: RelayPolicy::Auto,
            ..HostOptions::default()
        };

        // Start the detached fake server and verify `joinInfo()` returns `127.0.0.1:<game_port>` and the child PID.
        let join = controller.start(&opts).expect("fake server should start");
        assert_eq!(join.address, "127.0.0.1");
        assert_eq!(join.port, game_port);
        assert_eq!(join.name, "Test LAN Host");
        assert_eq!(join.max_players, 12);
        let first_pid = join.pid.expect("pid should be reported");
        let written: Value = serde_json::from_slice(&fs::read(controller.config_path()).unwrap()).unwrap();
        assert_eq!(written["modsDir"], json!(dir.join("mods")));
        assert_eq!(written["data"], json!(content_root));

        // Verify `config.json` and `hosting.log` permissions (`0600`) and log truncation.
        let cfg_mode = fs::metadata(controller.config_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let log_mode = fs::metadata(controller.log_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(cfg_mode, 0o600);
        assert_eq!(log_mode, 0o600);
        assert!(fs::metadata(controller.log_path()).unwrap().len() < LOG_ROTATE_BYTES);

        // Verify `status()` reports running state, player list, map, and PID.
        let st = controller.status();
        assert!(st.active);
        assert_eq!(st.status.as_deref(), Some("running"));
        assert_eq!(st.pid, Some(first_pid));
        assert_eq!(st.map.as_deref(), Some("nab2"));
        assert_eq!(st.players.len(), 1);
        assert_eq!(st.players[0].name, "PilotOne");

        // Simulate client exit with `CloseChoice::KeepRunning` (`before-quit` in the desktop host).
        assert!(controller.close_prompt().is_some());
        assert!(controller.apply_close_choice(CloseChoice::KeepRunning).unwrap());
        let attach_rec = controller
            .read_attach_record()
            .expect("attach record should be written");
        assert!(attach_rec.kept_running);
        assert_eq!(attach_rec.pid, Some(first_pid));

        // Create a second `HostController` representing a fresh client startup; verify `attach()`
        // and `start()` reuse the running server PID without spawning a second process.
        let mut second_cfg = cfg.clone();
        second_cfg.executable = dir.join("nonexistent-binary");
        let second_controller = HostController::new(second_cfg).unwrap();
        let attached = second_controller
            .attach()
            .expect("attach should succeed")
            .expect("running server should be found");
        assert_eq!(attached.pid, Some(first_pid));

        let joined_again = second_controller
            .start(&opts)
            .expect("start() on active server should attach instead of spawning");
        assert_eq!(joined_again.pid, Some(first_pid));

        // Verify moderation actions (`kick`, `ban`, `unban`, `restart`) and 64-hex player ID validation
        // (`if (action === 'kick' || action === 'ban' || action === 'unban')` in the desktop host).
        let valid_id = "b".repeat(64);
        assert_eq!(
            second_controller.kick("invalid-id", "reason").unwrap_err(),
            "Invalid player identity"
        );
        // Valid 64-character lowercase hex player IDs succeed over `/admin`.
        assert!(second_controller.kick(&valid_id, "afk").is_ok());
        assert!(second_controller.ban(&valid_id, "griefing").is_ok());
        assert!(second_controller.unban(&valid_id, "").is_ok());
        assert!(second_controller.restart().is_ok());

        // The running battle, the player's connection, and a refusal in the server's own words.
        let status = second_controller.status();
        let battle = status.battle.expect("battle");
        assert_eq!((battle.seen.as_str(), battle.previous.as_deref(), battle.pending), ("m1", Some("nab1:rep:conquest"), false));
        assert_eq!(status.id, Some("c".repeat(64)));
        let player = &status.players[0];
        assert_eq!((player.connection(), player.team(), player.score()), (Some(7), "Republic", Some((3, 1, 12))));
        assert!(second_controller.change_battle("skip", None, "m1").is_ok());
        assert_eq!(second_controller.change_battle("skip", None, "old").unwrap_err(), "That battle is over.");
        assert!(second_controller.kick_connection(&valid_id, 7, "", "m1").is_ok());
        assert_eq!(second_controller.kick_connection(&valid_id, 6, "", "m1").unwrap_err(), "That player has already left.");

        // Stop the server via `POST /admin {"action": "stop"}` and verify `<state_root>/hosting.log`
        // records the graceful shutdown and unregistration output.
        second_controller.stop().expect("stop should succeed");
        // `attach.json` goes with `stop()` itself.
        assert!(second_controller.read_attach_record().is_none());
        // The server writes its last lines only once its listeners have shut down, which takes up to a second
        // after the stop request (longer on a loaded machine): wait for them, within a bound, instead of reading
        // the log once.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let log_contents = loop {
            let text = fs::read_to_string(controller.log_path()).unwrap_or_default();
            if text.contains("bfeserver stopped") || std::time::Instant::now() >= deadline {
                break text;
            }
            thread::sleep(Duration::from_millis(50));
        };
        assert!(log_contents.contains("unregistering service"));
        assert!(log_contents.contains("bfeserver stopped"), "no \"bfeserver stopped\" within 10 s:\n{log_contents}");
        // Once the server has stopped, `status()` reports `active: false`.
        assert!(!second_controller.status().active);

        // Clean up temporary test directory.
        let _ = fs::remove_dir_all(&dir);
    }

    /// Verifies that `HostController::start` reports the exact error strings from the desktop host
    /// when the child process exits prematurely or when readiness polling times out.
    #[cfg(unix)]
    #[test]
    fn early_exit_and_readiness_timeout_report_exact_errors() {
        // Verify exact error strings when the child exits early (`Server exited (7). See the hosting log.`)
        // or never becomes ready (`The server is still starting. Check its status or hosting log.`).
        let dir = temp_test_dir("errors");
        let state_root = dir.join("state");
        let content_root = dir.join("content");
        create_fake_content_dir(&content_root);

        // 1. Early exit with code 7.
        let exit_bin = dir.join("exit7.sh");
        crate::test_programs::write(&exit_bin, b"#!/bin/sh\nexit 7\n");

        let mut cfg = HostControllerConfig::new(state_root.clone(), content_root.clone());
        cfg.executable = exit_bin;
        cfg.admin_port = free_loopback_port();
        cfg.game_port = free_loopback_port();
        cfg.launch_outside = false;
        cfg.ready_poll_attempts = 10;
        cfg.ready_poll_interval = Duration::from_millis(30);

        let controller = HostController::new(cfg.clone()).unwrap();
        let err = controller.start(&HostOptions::default()).unwrap_err();
        assert_eq!(err, "Server exited (7). See the hosting log.");

        // 2. Readiness timeout (child stays alive briefly without opening `/admin` or `/info`).
        let sleep_bin = dir.join("sleep.sh");
        crate::test_programs::write(&sleep_bin, b"#!/bin/sh\nsleep 1\n");

        cfg.executable = sleep_bin;
        cfg.ready_poll_attempts = 3;
        cfg.ready_poll_interval = Duration::from_millis(30);
        cfg.http_timeout = Duration::from_millis(20);
        let controller2 = HostController::new(cfg).unwrap();
        let err2 = controller2.start(&HostOptions::default()).unwrap_err();
        assert_eq!(
            err2,
            "The server is still starting. Check its status or hosting log."
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_start_checks_content_through_family_dir() {
        let dir = temp_test_dir("family-root");
        let state_root = dir.join("state");
        let content_root = dir.join("content");
        create_fake_content_dir(&content_root);

        // Missing server binary lets us verify Step 4 (content check) passed and reached Step 5.
        let mut cfg = HostControllerConfig::new(state_root, content_root.clone());
        cfg.executable = dir.join("missing-bfeserver");
        let controller = HostController::new(cfg).unwrap();

        let err = controller.start(&HostOptions::default()).unwrap_err();
        assert_eq!(
            err,
            "The server runtime is missing. Install the complete desktop release."
        );

        // Removing the map from the flat 2004 root fails Step 4 with the import error.
        fs::remove_file(content_root.join("maps/nab2/map.json")).unwrap();
        let err_missing = controller.start(&HostOptions::default()).unwrap_err();
        assert!(err_missing.contains("swbf1/nab2:rep:conquest") && err_missing.contains("map"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_content_check_resolves_swbf2_through_family_dir() {
        let dir = temp_test_dir("family-root-swbf2");
        let content_root = dir.join("content");
        let bf2_root = family_dir(&content_root, GameFamily::Swbf2);
        fs::create_dir_all(bf2_root.join("common")).unwrap();
        fs::create_dir_all(bf2_root.join("maps/testmap1")).unwrap();
        fs::write(bf2_root.join("common/common.json"), b"{}").unwrap();
        fs::write(bf2_root.join("maps/testmap1/map.json"), b"{}").unwrap();

        fs::create_dir_all(bf2_root.join("maps/testmap1/scripts")).unwrap();
        fs::write(bf2_root.join("maps/testmap1/scripts/cw-con.json"), b"{}").unwrap();
        let swbf2_opts = HostOptions {
            playlist: vec!["swbf2/testmap1:cw:con".to_string()],
            ..HostOptions::default()
        };
        assert!(check_host_content_present(&content_root, &dir.join("mods"), &swbf2_opts).is_ok());

        // Missing map in swbf2/.content fails even if flat 2004 has a map of the same id.
        fs::remove_file(bf2_root.join("maps/testmap1/map.json")).unwrap();
        fs::create_dir_all(content_root.join("common")).unwrap();
        fs::create_dir_all(content_root.join("maps/testmap1")).unwrap();
        fs::write(content_root.join("common/common.json"), b"{}").unwrap();
        fs::write(content_root.join("maps/testmap1/map.json"), b"{}").unwrap();
        let err = check_host_content_present(&content_root, &dir.join("mods"), &swbf2_opts).unwrap_err();
        assert!(err.message.contains("swbf2/testmap1:cw:con") && err.message.contains("map"));

        let _ = fs::remove_dir_all(&dir);
    }

    // Invented prepared folders: a 2004 map and a 2005 battle (with its mission file).
    fn mixed_content(label: &str) -> (PathBuf, PathBuf) {
        let dir = temp_test_dir(label);
        let content = dir.join("content");
        create_fake_content_dir(&content);
        let later = family_dir(&content, GameFamily::Swbf2);
        fs::create_dir_all(later.join("common")).unwrap();
        fs::create_dir_all(later.join("maps/dune7/scripts")).unwrap();
        fs::write(later.join("common/common.json"), b"{}").unwrap();
        fs::write(later.join("maps/dune7/map.json"), b"{}").unwrap();
        fs::write(later.join("maps/dune7/scripts/gcw-eli.json"), b"{}").unwrap();
        (dir, content)
    }

    #[test]
    fn host_checks_the_played_rotation_with_prepared_mods() {
        use bfe_content::mods::{MOD_RECORD_FILE, MOD_STATE_FILE};
        let (dir, content) = mixed_content("host-mod");
        let mods = dir.join("mods");
        let pack = mods.join("ridge");
        let root = family_dir(&pack.join("prepared/2"), GameFamily::Swbf2);
        fs::create_dir_all(root.join("common")).unwrap();
        fs::write(root.join("common/common.json"), "{}").unwrap();
        fs::create_dir_all(root.join("maps/hill/scripts")).unwrap();
        fs::write(root.join("maps/hill/map.json"), "{}").unwrap();
        fs::write(root.join("maps/hill/scripts/gcw-con.json"), "{}").unwrap();
        fs::create_dir_all(root.join("maps/dune7/scripts")).unwrap();
        fs::write(root.join("maps/dune7/scripts/k-con.json"), "{}").unwrap();
        let stock = "swbf2/dune7:gcw:eli";
        let battle = "swbf2/hill:gcw:con";
        let custom = "swbf2/dune7:k:con";
        let mut record = json!({"id":"ridge", "name":"Ridge", "game":"swbf2", "preparedGeneration":2,
            "missions":[{"id":battle,"map":"hill","mapName":"Hill","era":"gcw","mode":"con","script":"hillg_con"},
                        {"id":custom,"map":"dune7","mapName":"Dune","era":"k","mode":"con","script":"dune7k_con"}]});
        fs::write(pack.join(MOD_RECORD_FILE), record.to_string()).unwrap();
        let set = |classic| fs::write(mods.join(MOD_STATE_FILE), json!({"classicOnly":classic,"enabled":["ridge"]}).to_string()).unwrap();
        set(false);
        let played = crate::mods::ModContext::new(&dir, &content).battle_root(GameFamily::Swbf2, "hill");
        assert_eq!(played, pack.join("prepared/2"));
        // The form uses a stock faction even for a custom era. There is no cw-con mission here.
        let mut options = HostOptions {
            family: GameFamily::Swbf2, map: "dune7".into(), side: "rep".into(), game_mode: Some("con".into()),
            playlist: vec![custom.into(), stock.into(), battle.into(), "swbf1/nab2:rep:conquest".into()],
            ..HostOptions::default()
        };
        let check = |opts: &HostOptions| check_host_content_present(&content, &mods, opts);
        for _ in 0..options.playlist.len() {
            assert_eq!(options.validate(), Ok(()));
            assert_eq!(check(&options), Ok(()));
            options.playlist.rotate_left(1);
        }
        set(true);
        let mut stock_only = options.clone();
        stock_only.playlist = vec![stock.into()];
        assert_eq!(check(&stock_only), Ok(()));
        let err = check(&options).unwrap_err();
        assert_eq!(err.mission.as_deref(), Some(custom));
        assert!(err.message.contains("Ridge") && err.message.contains("mission script"));
        set(false);
        fs::remove_file(root.join("maps/hill/scripts/gcw-con.json")).unwrap();
        let err = check(&options).unwrap_err();
        assert_eq!(err.mission.as_deref(), Some(battle));
        assert!(err.message.contains(battle) && err.message.contains("Ridge"));
        options.playlist.remove(2);
        assert_eq!(check(&options), Ok(()));
        record["preparedStale"] = json!(true);
        fs::write(pack.join(MOD_RECORD_FILE), record.to_string()).unwrap();
        let err = check(&options).unwrap_err();
        assert!(err.message.contains("Prepare Ridge again"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_2004_map_is_hosted_from_the_enabled_mod() {
        use bfe_content::mods::{MOD_RECORD_FILE, MOD_STATE_FILE};
        let (dir, content) = mixed_content("host-first-game");
        let mods = dir.join("mods");
        let pack = mods.join("clearing");
        fs::create_dir_all(pack.join("prepared/1/maps/field")).unwrap();
        fs::write(pack.join("prepared/1/maps/field/map.json"), "{}").unwrap();
        let record = json!({"id":"clearing","name":"Clearing","game":"swbf1","preparedGeneration":1,
            "missions":[{"id":"swbf1/field:cw:conquest","map":"field","mapName":"Field","era":"cw","mode":"conquest","script":"fieldc"}]});
        fs::write(pack.join(MOD_RECORD_FILE), record.to_string()).unwrap();
        fs::write(mods.join(MOD_STATE_FILE), r#"{"enabled":["clearing"]}"#).unwrap();
        let options = HostOptions { map: "field".into(), ..HostOptions::default() };
        assert_eq!(check_host_content_present(&content, &mods, &options), Ok(()));
        fs::write(mods.join(MOD_STATE_FILE), "{}").unwrap();
        let err = check_host_content_present(&content, &mods, &options).unwrap_err();
        assert!(err.message.contains("Clearing") && err.message.contains("swbf1/field:rep:conquest"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_2005_host_map_is_looked_for_in_the_2005_folder() {
        let (dir, content) = mixed_content("later-primary");
        let later = HostOptions { family: GameFamily::Swbf2, map: "dune7".into(), side: "all".into(), game_mode: Some("eli".into()), ..HostOptions::default() };
        assert_eq!(check_host_content_present(&content, &dir.join("mods"), &later), Ok(()));
        let other_mode = HostOptions { game_mode: Some("ass".into()), ..later.clone() };
        assert!(check_host_content_present(&content, &dir.join("mods"), &other_mode).is_err(), "a battle whose mission is not prepared is refused");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mixed_playlist_is_checked_and_written_as_one_rotation() {
        let (dir, content) = mixed_content("mixed");
        let playlist: Vec<String> = ["swbf1/nab2:rep:conquest", "swbf2/dune7:gcw:eli", "swbf1/nab2:all:conquest"].map(String::from).to_vec();
        let options = HostOptions { playlist: playlist.clone(), ..HostOptions::default() };
        assert_eq!(options.validate(), Ok(()));
        assert_eq!(check_host_content_present(&content, &dir.join("mods"), &options), Ok(()));
        let config = options.to_server_config_json(Path::new("/engine"), &content, 18461, DEFAULT_MASTER_URL);
        assert_eq!(config["rotation"], json!(playlist));
        let missing = HostOptions { playlist: vec!["swbf1/nab2:rep:conquest".into(), "swbf2/dune7:cw:ass".into()], ..HostOptions::default() };
        assert!(check_host_content_present(&content, &dir.join("mods"), &missing).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_server_rules_of_the_form_reach_its_config() {
        let options = HostOptions {
            bots: Some("classic".into()),
            friendly_fire: Some(false),
            description: Some("  Weeknight battles  ".into()),
            ..HostOptions::default()
        };
        assert_eq!(options.validate(), Ok(()));
        let config = options.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(config["ai"], "classic");
        assert_eq!(config["friendlyFire"], false);
        assert_eq!(config["description"], "Weeknight battles");
        let bots = HostOptions { ai_units_per_team: Some(24), ai_difficulty: Some(AiDifficulty::Hard), ..HostOptions::default() };
        let config = bots.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!((config["aiUnitsPerTeam"].clone(), config["aiDifficulty"].clone()), (json!(24), json!("hard")));
        // A password never reaches the server's config (it goes in the server's environment), nor
        // the options' JSON, nor their Debug text.
        let locked = HostOptions { password: HostPassword::new("open sesame"), ..HostOptions::default() };
        let config = locked.to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert!(config.get("password").is_none() && !config.to_string().contains("open sesame"));
        assert!(!serde_json::to_string(&locked).unwrap().contains("open sesame"));
        assert!(!format!("{locked:?}").contains("open sesame"));
        assert!(HostPassword::new("").is_none() && HostPassword::new(&"x".repeat(65)).is_none());
        let plain = HostOptions::default().to_server_config_json(Path::new("/e"), Path::new("/c"), 18461, DEFAULT_MASTER_URL);
        assert_eq!(plain["ai"], "enhanced");
        assert!(plain.get("friendlyFire").is_none() && plain.get("description").is_none(), "unset rules are not written");
        assert!(HostOptions { bots: Some("smart".into()), ..HostOptions::default() }.validate().is_err());
        assert!(HostOptions { description: Some("x".repeat(281)), ..HostOptions::default() }.validate().is_err());
    }

    #[test]
    fn the_status_reads_the_network_facts_and_each_players_path() {
        let network: HostNetwork = serde_json::from_value(json!({
            "relayPolicy": "auto", "listed": true,
            "ipv4": {"address": "198.51.100.4", "port": 40211, "own": false}, "ipv6": null
        }))
        .unwrap();
        assert_eq!(network.ipv4.as_ref().map(|a| (a.port, a.own)), Some((40211, false)));
        assert!(network.listed && network.ipv6.is_none());
        let player: HostedPlayer = serde_json::from_value(json!({
            "id": "a".repeat(64), "name": "Amber", "path": {"kind": "relay", "family": "IPv4", "address": "x", "port": 1}
        }))
        .unwrap();
        assert_eq!(player.path(), Some((true, false)));
        let direct: HostedPlayer = serde_json::from_value(json!({"id": "b", "path": {"kind": "direct", "family": "IPv6"}})).unwrap();
        assert_eq!(direct.path(), Some((false, true)));
    }

    /// Optional integration check: when `BFE_HOST_REAL_SERVER` and `BFE_CONTENT_DIR`
    /// are provided, spawns the real `bfeserver` via `HostController::start` and stops it.
    #[cfg(unix)]
    #[test]
    fn host_starts_real_bfeserver_when_provided() {
        let (Some(bin), Some(content)) = (
            env::var_os("BFE_HOST_REAL_SERVER").map(PathBuf::from),
            env::var_os("BFE_CONTENT_DIR").map(PathBuf::from),
        ) else {
            return;
        };
        let dir = temp_test_dir("real-host");
        let state_root = dir.join("state");
        let mut cfg = HostControllerConfig::new(state_root, content);
        cfg.executable = bin;
        cfg.admin_port = free_loopback_port();
        cfg.game_port = free_loopback_port();
        cfg.launch_outside = false;
        cfg.ready_poll_attempts = 40;
        cfg.ready_poll_interval = Duration::from_millis(250);

        let controller = HostController::new(cfg).unwrap();
        let join = controller.start(&HostOptions::default()).unwrap();
        assert!(!join.address.is_empty());
        assert!(controller.status().active);
        let _ = controller.stop().unwrap();
        for _ in 0..50 {
            if !controller.status().active {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(!controller.status().active);
        let _ = fs::remove_dir_all(&dir);
    }
}
