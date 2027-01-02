//! Server configuration loading, saving, defaults, and prepared content inspection.

use crate::identity::write_mode_600;
use bfe_content::files::DirFiles;
use bfe_content::layout::{family_dir, is_swbf2_marked_dir};
use bfe_content_admission::fingerprint;
use bfe_family::{swbf2, GameFamily};
use bfe_online::gameplay_rules::{self, Rule};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Default online master directory URL (`defaults.master`).
pub const DEFAULT_MASTER_URL: &str = "https://online.battlefronteternal.com";
/// Default per-client outgoing snapshot budget in bytes/sec (`stateBytesPerSecond: 100000`).
pub const DEFAULT_STATE_BYTES_PER_SECOND: usize = 100_000;
/// Minimum valid per-client outgoing snapshot budget in bytes/sec.
pub const MIN_STATE_BYTES_PER_SECOND: usize = 1024;
/// Maximum valid per-client outgoing snapshot budget in bytes/sec.
pub const MAX_STATE_BYTES_PER_SECOND: usize = 10_000_000;

/// Embedded schema version manifest (`tools/content-version.json`) used to verify prepared data compatibility.
const CONTENT_VERSION_JSON: &str = include_str!("../../../tools/content-version.json");

#[derive(Clone, Debug, Deserialize)]
struct ContentVersion {
    #[allow(dead_code)]
    state: u32,
    maps: u32,
    sides: u32,
    common: u32,
}

fn content_version() -> &'static ContentVersion {
    static VERSION: OnceLock<ContentVersion> = OnceLock::new();
    VERSION.get_or_init(|| {
        serde_json::from_str(CONTENT_VERSION_JSON).expect("valid tools/content-version.json")
    })
}

/// The server state directory when `--dir` is not given: `BFE_STATE_DIR`, else
/// `$XDG_DATA_HOME/bfeserver`, else `~/.local/share/bfeserver`.
pub fn state_dir() -> PathBuf {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = set("BFE_STATE_DIR") {
        return dir;
    }
    if let Some(dir) = set("XDG_DATA_HOME") {
        return dir.join("bfeserver");
    }
    set("HOME").unwrap_or_else(|| PathBuf::from(".")).join(".local/share/bfeserver")
}

/// Returns the path to `config.json` inside `dir` (`join(directory, "config.json")`).
pub fn config_path_in(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

/// Returns `true` if `config.json` exists inside `dir` (`existsSync(file)`).
pub fn config_exists_in(dir: &Path) -> bool {
    config_path_in(dir).exists()
}

/// Returns the default playlist (`defaults.rotation = ["swbf1/nab2:rep:conquest"]`).
pub fn default_rotation() -> Vec<String> {
    vec!["swbf1/nab2:rep:conquest".to_string()]
}

fn check_hosted(dir: &Path, id: &str) -> Result<(), String> {
    let entry = swbf2::Entry::parse_complete(id).ok_or_else(|| format!("invalid rotation entry: {id}"))?;
    let files = DirFiles::from_resolved_root(dir, GameFamily::Swbf2);
    bfe_content_admission::missions::hosted(dir, &files, &entry)?;
    files.check_budget()
}

/// The initial playlist when an operator selects a library for a new server.
pub fn library_rotation(data: &str) -> Vec<String> {
    if data.is_empty() || resolve_content_root(data).is_ok() {
        return default_rotation();
    }
    let Ok(library) = resolve_content_root_for(data, GameFamily::Swbf2) else {
        return default_rotation();
    };
    if let Some(lists) = bfe_content_admission::missions::lists(&library.root, &library.root) {
        return lists.hosted.into_iter().find(|id| check_hosted(&library.root, id).is_ok()).into_iter().collect();
    }
    // Older prepared libraries have the mission scripts before they have a menu catalog.
    for map in library.maps {
        let map_dir = library.root.join("maps").join(&map);
        if !map_dir.join("map.json").is_file() {
            continue;
        }
        let Ok(scripts) = fs::read_dir(map_dir.join("scripts")) else { continue };
        let first = scripts.flatten().filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let (era, mode) = name.strip_suffix(".json")?.split_once('-')?;
            let id = format!("swbf2/{map}:{era}:{mode}");
            check_hosted(&library.root, &id).is_ok().then_some(id)
        }).min();
        if let Some(id) = first {
            return vec![id];
        }
    }
    Vec::new()
}

/// Complete dedicated server configuration (`defaults` merged with `config.json`).
///
/// Unknown top-level JSON keys are preserved in `extra` so round-tripping `config.json` through
/// the interactive menu (`save()`) never strips operator-added fields.
/// The environment variable a hosting client's server reads its password from
/// (`bfe_desktop::host::PASSWORD_ENV` sets it).
pub const PASSWORD_ENV: &str = "BFE_SERVER_PASSWORD";

/// A server password: compared, never printed (its `Debug` says only that one
/// is set), 1 to 64 characters.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(text: &str) -> Option<Self> {
        (1..=64).contains(&text.chars().count()).then(|| Self(text.to_string()))
    }

    /// Whether `given` is this password: every byte is compared, wherever the
    /// first difference is.
    pub fn matches(&self, given: &str) -> bool {
        let (ours, theirs) = (self.0.as_bytes(), given.as_bytes());
        ours.len() == theirs.len() && ours.iter().zip(theirs).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(set)")
    }
}

/// A Battlefront II mode's own values from the host's settings pages
/// (`modeRules` in `config.json`): unset values keep the battle's own. Timers
/// are minutes (0: off), reinforcements a percentage of the battle's own count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModeRules {
    pub conquest_ai_units: Option<u32>,
    pub conquest_timer: Option<u32>,
    pub conquest_reinforcements: Option<u32>,
    pub ctf_ai_units: Option<u32>,
    pub ctf_score: Option<u32>,
    pub ctf_timer: Option<u32>,
    pub hero_assault_score: Option<u32>,
    pub xl_score: Option<u32>,
    pub assault_ai_units: Option<u32>,
    pub assault_score: Option<u32>,
    pub hunt_timer: Option<u32>,
    pub hunt_score: Option<u32>,
    /// The Hero page (a Battlefront II battle's): heroes 1 on / 0 off, unlock 0 by points / 1 by
    /// the timer, the points and the timer's seconds, assign 0 best / 1 worst / 2 random, and the
    /// seconds before a fallen hero returns (0: never).
    pub heroes: Option<u32>,
    pub hero_unlock: Option<u32>,
    pub hero_points: Option<u32>,
    pub hero_seconds: Option<u32>,
    pub hero_assign: Option<u32>,
    pub hero_humans_only: Option<u32>,
    pub hero_return: Option<u32>,
}

impl ModeRules {
    // (key, field, lowest, highest), in the order they are read and written.
    fn fields(&mut self) -> [(&'static str, &mut Option<u32>, u32, u32); 19] {
        [
            ("conquestAiUnits", &mut self.conquest_ai_units, 0, 64),
            ("conquestTimer", &mut self.conquest_timer, 0, 600),
            ("conquestReinforcements", &mut self.conquest_reinforcements, 1, 1000),
            ("ctfAiUnits", &mut self.ctf_ai_units, 0, 64),
            ("ctfScore", &mut self.ctf_score, 1, 100_000),
            ("ctfTimer", &mut self.ctf_timer, 0, 600),
            ("heroAssaultScore", &mut self.hero_assault_score, 1, 100_000),
            ("xlScore", &mut self.xl_score, 1, 100_000),
            ("assaultAiUnits", &mut self.assault_ai_units, 0, 64),
            ("assaultScore", &mut self.assault_score, 1, 100_000),
            ("huntTimer", &mut self.hunt_timer, 0, 600),
            ("huntScore", &mut self.hunt_score, 1, 100_000),
            ("heroes", &mut self.heroes, 0, 1),
            ("heroUnlock", &mut self.hero_unlock, 0, 1),
            ("heroPoints", &mut self.hero_points, 0, 1000),
            ("heroSeconds", &mut self.hero_seconds, 0, 3600),
            ("heroAssign", &mut self.hero_assign, 0, 2),
            ("heroHumansOnly", &mut self.hero_humans_only, 0, 1),
            ("heroReturn", &mut self.hero_return, 0, 3600),
        ]
    }

    fn read(value: &Value, bad: &mut Vec<String>, extra: &mut Map<String, Value>) -> Self {
        let mut rules = Self::default();
        let Some(object) = value.as_object() else {
            bad.push("\"modeRules\" must be an object".to_string());
            return rules;
        };
        let mut known = HashSet::new();
        for (key, field, low, high) in rules.fields() {
            known.insert(key);
            match object.get(key) {
                None => {}
                Some(v) => match serde_json::from_value::<u32>(v.clone()).ok().filter(|n| (low..=high).contains(n)) {
                    Some(n) => *field = Some(n),
                    None => bad.push(format!("\"modeRules.{key}\" must be a whole number from {low} to {high}")),
                },
            }
        }
        for (k, v) in object {
            if !known.contains(k.as_str()) {
                extra.insert(k.clone(), v.clone());
            }
        }
        rules
    }

    fn to_json(mut self) -> Option<Value> {
        let mut map = Map::new();
        for (key, field, _, _) in self.fields() {
            if let Some(n) = *field {
                map.insert(key.to_string(), json!(n));
            }
        }
        (!map.is_empty()).then_some(Value::Object(map))
    }
}

#[derive(Clone, Debug, PartialEq)]
/// Resolved dedicated-server configuration matching the normalized runtime shape produced by
/// `loadConfig(dir)` and consumed by.
pub struct ServerConfig {
    /// Server display name shown in `/info`, LAN discovery, and the online browser (`defaults.name`).
    pub name: String,
    /// Legacy engine path field preserved for `config.json` compatibility (`defaults.engine`).
    pub engine: String,
    /// Path to the prepared game data directory (`defaults.data` / `BFE_DATA_DIR`).
    pub data: String,
    /// In rotation order, or empty for a plain playlist. Only the first entry supplies
    /// overrides to a battle. The host's global mode rules stay unchanged.
    pub scenarios: bfe_online::scenario::BoundScenarios,
    pub map_vote: bfe_online::vote::MapVote,
    /// Ordered mission playlist, e.g. `["swbf1/nab2:rep:conquest"]` (`defaults.rotation`).
    pub rotation: Vec<String>,
    /// HTTPS URL of the master directory and signaling service (`defaults.master`).
    pub master: String,
    /// Whether the operator has accepted the online processing notice (`defaults.onlineNoticeAccepted`).
    pub online_notice_accepted: bool,
    /// Relay policy: auto, never, always, or external.
    pub relay_policy: String,
    /// Public UDP address of a tunnel terminating on IPv4 loopback.
    pub external_endpoint: Option<SocketAddrV4>,
    /// Optional shared session limit for forwarded players, independent of TURN.
    pub tunnel_session_limit: Option<usize>,
    /// Runtime-only error. A bad override must not open a tunnel with unintended settings.
    pub external_env_error: Option<&'static str>,
    /// Whether to enforce the signed master ban list (`defaults.honorGlobalBans`).
    pub honor_global_bans: bool,
    pub moderation: crate::trust::Moderation,
    pub local_moderation: crate::local_moderation::Rules,
    /// Maximum simultaneous human players (`config.maxPlayers ?? 64`).
    pub max_players: Option<usize>,
    /// Maximum simultaneous sessions from a single IPv4 `/32` or IPv6 `/64` (`config.maxPlayersPerAddress ?? 8`).
    pub max_players_per_address: Option<usize>,
    /// Per-client snapshot state budget in bytes/sec (`config.stateBytesPerSecond ?? 100000`).
    pub state_bytes_per_second: usize,
    /// Whether joining players spawn immediately instead of opening the spawn screen (`config.autoSpawn === true`).
    pub auto_spawn: bool,
    /// Whether joining players are assigned a team automatically (`config.autoAssignTeams === true`).
    pub auto_assign_teams: bool,
    /// The bots' difficulty (`aiDifficulty`: easy, medium, hard), when the
    /// operator set one; the battle query then carries it (`tier`).
    pub ai_difficulty: Option<String>,
    /// The AI units each team fields in a Battlefront II battle (`aiUnitsPerTeam`,
    /// 0 to 64), when set; the battle query then carries it (`bots`).
    pub ai_units_per_team: Option<u32>,
    /// The password a joining player must give (`password`); none: anyone may join.
    pub password: Option<Password>,
    /// The password came from the environment ([`PASSWORD_ENV`], a hosting client's): it is
    /// never written back to `config.json`.
    pub password_from_env: bool,
    /// The Battlefront II mode pages' values (`modeRules`).
    pub mode_rules: ModeRules,
    /// Bot mode: `"enhanced"` (the default for a new config), `"classic"` or `"off"`, the words
    /// the client's Instant Action gives its world (`aiMode`). A config.json written before
    /// Enhanced was the default has no `"ai"` key and keeps the Classic bots it ran.
    pub ai: String,
    /// Whether a hit from the victim's own team hurts (`friendlyFire`, on by default as in the
    /// 2004 game). Off adds `ff=0` to the battle query, which the world's admission reads.
    pub friendly_fire: bool,
    /// Seconds a player's soldier takes no damage after it enters a battle (`spawnProtection`,
    /// the 2004 host's Spawn Invincibility, 0 to 10). 0, the default, is none, as in both games
    /// until a host sets it. Above 0 it adds `sp=<seconds>` to the battle query.
    pub spawn_protection: u8,
    /// Play the rotation in a random order (`randomize`, both games' dedicated-server option): shuffled
    /// once each time the service starts; config.json keeps the operator's order. Off by default.
    pub randomize: bool,
    /// Seconds between the spawn waves of a Battlefront II battle (`spawnWave`, 0 to 30). The 2005
    /// game spawns every team of a network battle in waves 15 s apart, the default here; 0 lets a
    /// player spawn as soon as he is ready (bots keep the mission's own wave). Other than 15 it adds
    /// `wave=<seconds>` to a 2005 battle's query; a 2004 battle has no wave.
    pub spawn_wave: u8,
    /// Record who plays (`recordPlayers`, on by default): a journal line per join, leave and battle
    /// end, and a row per player per battle in operator.sqlite's `scores` table (see `players`).
    pub record_players: bool,
    /// How many players must be in a battle before it starts (`minPlayers`, the game's
    /// "Min Players to Start"): below it the battle's world waits, as the game's dedicated host
    /// does, and its players are told "Waiting for players ...". 0, the default, starts at once.
    pub min_players: u32,
    /// Whether a battle's world waits at its start so players can load in and choose a class
    /// before any bot spawns (`botHold`): `"off"` (the default, the battle starts as it always
    /// did), `"firstPlayer"` (the world waits until the first player asks to spawn) or
    /// `"countdown"` (it waits `botHoldSeconds` from the first player in who will play, not watch).
    /// While the world waits nothing in it advances: no match clock, tickets, post or flag
    /// progress. `botHoldMaxSeconds` bounds the wait, so a server nobody joins starts its
    /// battles anyway and keeps rotating.
    pub bot_hold: String,
    /// The countdown of a `botHold` of `"countdown"`, in seconds (1 to 60).
    pub bot_hold_seconds: u32,
    /// The longest a `botHold` waits for its first player, and then for his spawn, in seconds
    /// (10 to 3600).
    pub bot_hold_max_seconds: u32,
    /// Whether players see the names of other players over them (`showNames`, the game's "Show
    /// Player Names", on by default): a session flag every client's drawing reads.
    pub show_names: bool,
    /// Let spectators see both armies and fly a camera. Otherwise send only the lobby table.
    pub world_spectators: bool,
    pub record_replays: bool,
    /// Retain recordings in a bounded, private subdirectory.
    pub manage_replays: bool,
    /// Enable the measured rewind budget and aim guard after qualification.
    pub enforce_view_limits: bool,
    /// Experimental 2004 infantry replication policy, off on unqualified maps.
    pub distance_pilot: bool,
    /// Resolved by the operator when loading this configuration.
    pub replay_directory: Option<PathBuf>,
    /// The optional gameplay rules turned on for this server's battles, each a switch of its
    /// own name in `config.json`; a playlist entry may choose differently.
    pub gameplay_rules: gameplay_rules::Rules,
    /// UDP game port and `/info` HTTP port (`config.gamePort ?? 18451`).
    pub game_port: Option<u16>,
    /// Optional bind address for the UDP game port and `/info` HTTP listener (`config.bind ?? null`).
    pub bind: Option<String>,
    /// Whether to run the `BFE-LAN/1` UDP discovery responder (`config.discovery !== false`).
    pub discovery: bool,
    /// UDP port for `BFE-LAN/1` discovery (`config.discoveryPort ?? 18452`).
    pub discovery_port: u16,
    /// Optional STUN server `host:port` override (`config.stun ?? "relay.battlefronteternal.com:3478"`).
    pub stun: Option<String>,
    /// Post-battle scoreboard pause in milliseconds before advancing the rotation (`config.rotationDelayMs`).
    pub rotation_delay_ms: Option<u64>,
    /// Whether the network endpoint runs on its own worker thread (`config.networkThread !== false`).
    pub network_thread: bool,
    /// Active content fingerprint override (`config.content`).
    pub content: Option<String>,
    /// Optional server description shown in the server browser (`config.description`, max 280 chars).
    pub description: Option<String>,
    /// Optional server sponsor block `{ name, url, logo }` (`config.sponsor`).
    pub sponsor: Option<Value>,
    /// Optional server geographic region/location tag (`config.location`, max 80 chars).
    pub location: Option<String>,
    /// The folder of the server's mods (`config.modsDir`; `<data>/mods` when absent), laid out
    /// as a player's (docs/mods-internals.md). A rotation entry on a map an enabled mod there offers is
    /// played from that mod's prepared root, and the server lists the mod.
    pub mods_dir: Option<String>,
    /// Whether players may keep their own cosmetic mods on this server (`config.allowClientMods`,
    /// true when absent). Published only when false.
    pub allow_client_mods: bool,
    /// Unrecognized JSON properties preserved verbatim across `save_to_dir`.
    pub extra: Map<String, Value>,
    /// Unrecognized keys inside `modeRules`, preserved across `save_to_dir` and named at start.
    pub mode_rules_extra: Map<String, Value>,
    /// The games this server may host: [`bfe_family::Gate::BUILT`], which
    /// only code that starts a server can replace; never read from or written
    /// to `config.json`.
    pub gate: bfe_family::Gate,
}

impl Default for ServerConfig {
    /// Returns the default configuration, reading `BFE_ENGINE_DIR` and `BFE_DATA_DIR` from the
    /// process environment when present (docs/native-server.md lists every key):
    /// - `name`: `"Battlefront Eternal server"`
    /// - `game_port` and `discovery_port`: unset, so `18451` (UDP game and `/info`) and `18452`
    ///   (LAN discovery); the loopback operator port is `PORT`, default `18450`
    /// - `max_players` and `max_players_per_address`: unset, so `64` and `8`
    /// - `state_bytes_per_second`: [`DEFAULT_STATE_BYTES_PER_SECOND`]
    /// - `rotation`: [`default_rotation`] (`swbf1/nab2:rep:conquest`)
    fn default() -> Self {
        let engine = std::env::var("BFE_ENGINE_DIR").unwrap_or_default();
        let data = std::env::var("BFE_DATA_DIR").unwrap_or_default();
        Self {
            name: "Battlefront Eternal server".to_string(),
            engine,
            data,
            rotation: default_rotation(),
            scenarios: Default::default(),
            map_vote: Default::default(),
            master: DEFAULT_MASTER_URL.to_string(),
            online_notice_accepted: false,
            relay_policy: "auto".to_string(),
            external_endpoint: None,
            tunnel_session_limit: None,
            external_env_error: None,
            honor_global_bans: true,
            moderation: Default::default(),
            local_moderation: Default::default(),
            max_players: None,
            max_players_per_address: None,
            state_bytes_per_second: DEFAULT_STATE_BYTES_PER_SECOND,
            auto_spawn: false,
            auto_assign_teams: false,
            ai_difficulty: None,
            ai_units_per_team: None,
            password: None,
            password_from_env: false,
            mode_rules: ModeRules::default(),
            ai: "enhanced".to_string(),
            friendly_fire: true,
            spawn_protection: 0,
            randomize: false,
            spawn_wave: DEFAULT_SPAWN_WAVE,
            record_players: true,
            min_players: 0,
            bot_hold: "off".to_string(),
            bot_hold_seconds: DEFAULT_BOT_HOLD_SECONDS,
            bot_hold_max_seconds: DEFAULT_BOT_HOLD_MAX_SECONDS,
            show_names: true,
            world_spectators: false,
            record_replays: false,
            manage_replays: false,
            enforce_view_limits: false,
            distance_pilot: false,
            replay_directory: None,
            gameplay_rules: Default::default(),
            game_port: None,
            bind: None,
            discovery: true,
            discovery_port: 18452,
            stun: None,
            rotation_delay_ms: None,
            network_thread: true,
            content: None,
            description: None,
            sponsor: None,
            location: None,
            mods_dir: None,
            allow_client_mods: true,
            extra: Map::new(),
            mode_rules_extra: Map::new(),
            gate: bfe_family::Gate::BUILT,
        }
    }
}

const ENDPOINT_ERROR: &str = "externalEndpoint must be a public IPv4 address and nonzero UDP port (IPv4:port)";

/// The configured tunnel is published verbatim to each joining player. Refuse
/// special-purpose ranges here without changing ordinary ICE candidate handling.
/// This checks the address class only. Ownership and reachability need a real join.
fn valid_external_endpoint(addr: &SocketAddrV4) -> bool {
    addr.port() != 0 && bfe_online::relay_ping::public_ipv4(*addr.ip())
}

/// Parse a tunnel provider's fixed UDP endpoint without resolving hostnames.
pub fn parse_external_endpoint(text: &str) -> Result<SocketAddrV4, String> {
    text.parse::<SocketAddrV4>()
        .ok()
        .filter(valid_external_endpoint)
        .ok_or_else(|| ENDPOINT_ERROR.to_string())
}

impl ServerConfig {
    /// Preserve a stricter per-address default unless the host opts into a separate cap.
    pub fn tunnel_limit(&self) -> usize {
        self.tunnel_session_limit.unwrap_or(self.max_players_per_address.unwrap_or(8).min(8))
    }

    /// Check the effective policy after all overrides, including on restart.
    pub fn check_external(&self) -> Result<(), String> {
        if let Some(error) = self.external_env_error {
            return Err(error.into());
        }
        if self.relay_policy != "external" {
            if self.external_endpoint.is_some() {
                return Err("externalEndpoint requires relayPolicy external".into());
            }
            if self.tunnel_session_limit.is_some() {
                return Err("tunnelSessionLimit requires relayPolicy external".into());
            }
            return Ok(());
        }
        if !(1..=64).contains(&self.tunnel_limit()) {
            return Err("tunnelSessionLimit must be between 1 and 64".into());
        }
        let addr = self.external_endpoint.ok_or("external requires externalEndpoint")?;
        if !valid_external_endpoint(&addr) {
            return Err(ENDPOINT_ERROR.into());
        }
        if self.bind.as_deref() != Some("127.0.0.1") || self.discovery {
            return Err("external requires bind 127.0.0.1 and discovery false".into());
        }
        // The forwarder hides the originating network, so a network block
        // cannot be enforced for everyone who might join.
        let now = crate::players::now_seconds();
        if self.local_moderation.blocked_networks.iter().any(|block| block.expires > now) {
            return Err("external cannot enforce active localModeration.blockedNetworks".into());
        }
        Ok(())
    }

    /// The existing directory contract understands relay-only listings.
    pub(crate) fn listed_policy(&self) -> &str {
        match self.relay_policy.as_str() {
            "auto" => "auto",
            "never" => "never",
            _ => "always",
        }
    }

    /// Merges a parsed `config.json` value over `ServerConfig::default()`
    /// (`{ ...defaults, ...JSON.parse(readFileSync(file, "utf8")) }`).
    /// A known key with a value of the wrong type or out of range is an error naming the key,
    /// never a silent fall back to its default; a JSON `null` counts as absent.
    pub fn from_json_value(value: &Value) -> Result<Self, String> {
        let mut cfg = Self::default();
        let Some(obj) = value.as_object() else {
            return Err("the configuration is not a JSON object".to_string());
        };
        let mut bad = Vec::new();
        let get = |key: &str| obj.get(key).filter(|v| !v.is_null());
        let text = |key: &str, bad: &mut Vec<String>| match get(key) {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) if matches!(key, "externalEndpoint" | "password" | "relayPolicy" | "bind") => {
                bad.push(format!("\"{key}\" must be a string"));
                None
            }
            Some(v) => {
                bad.push(format!("\"{key}\" must be a string, not {v}"));
                None
            }
        };
        let flag = |key: &str, bad: &mut Vec<String>| match get(key) {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(v) => {
                bad.push(format!("\"{key}\" must be true or false, not {v}"));
                None
            }
        };
        // A whole number in `range`; 64.0 is 64, 1.9 is an error.
        let number = |key: &str, range: std::ops::RangeInclusive<u64>, bad: &mut Vec<String>| {
            let v = get(key)?;
            let n = v.as_u64().or_else(|| {
                v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f <= u64::MAX as f64).map(|f| f as u64)
            });
            match n {
                Some(n) if range.contains(&n) => Some(n),
                _ => {
                    bad.push(format!(
                        "\"{key}\" must be a whole number from {} to {}, not {v}",
                        range.start(),
                        range.end()
                    ));
                    None
                }
            }
        };
        if let Some(s) = text("name", &mut bad) {
            cfg.name = s;
        }
        if let Some(s) = text("engine", &mut bad) {
            cfg.engine = s;
        }
        if let Some(s) = text("data", &mut bad) {
            cfg.data = s;
        }
        match get("rotation") {
            None => cfg.rotation = library_rotation(&cfg.data),
            Some(Value::Array(arr)) if arr.len() > 1024 => bad.push("rotation exceeds 1024 entries".into()),
            Some(Value::Array(arr)) if arr.iter().all(Value::is_string) => {
                cfg.rotation = arr.iter().filter_map(Value::as_str).map(str::to_string).collect();
            }
            Some(v) => bad.push(format!("\"rotation\" must be a list of playlist entries (strings), not {v}")),
        }
        if let Some(value) = get("mapVote") {
            match serde_json::from_value(value.clone()) {
                Ok(option) => cfg.map_vote = option,
                Err(_) => bad.push("mapVote must be off, maps, playAgain, random or both".into()),
            }
        }
        if let Some(value) = get("rotationScenarios") {
            if get("rotation").is_none() {
                bad.push("rotationScenarios requires an explicit rotation".into());
            }
            match serde_json::from_value(value.clone()) {
                Ok(grouped) => match bfe_online::scenario::bind(&cfg.rotation, &grouped) {
                    Ok(slots) => cfg.scenarios = slots,
                    Err(error) => bad.push(error),
                },
                Err(error) => bad.push(format!("invalid rotationScenarios: {error}")),
            }
        }
        if let Some(s) = text("master", &mut bad) {
            cfg.master = s;
        }
        if let Some(b) = flag("onlineNoticeAccepted", &mut bad) {
            cfg.online_notice_accepted = b;
        }
        if let Some(s) = text("relayPolicy", &mut bad) {
            if matches!(s.as_str(), "auto" | "never" | "always" | "external") {
                cfg.relay_policy = s;
            } else {
                bad.push("\"relayPolicy\" must be auto, never, always or external".into());
            }
        }
        if let Some(endpoint) = text("externalEndpoint", &mut bad) {
            match parse_external_endpoint(&endpoint) {
                Ok(addr) => cfg.external_endpoint = Some(addr),
                Err(error) => bad.push(error),
            }
        }
        if let Some(b) = flag("honorGlobalBans", &mut bad) {
            cfg.honor_global_bans = b;
        }
        if let Some(n) = number("maxPlayers", 1..=64, &mut bad) {
            cfg.max_players = Some(n as usize);
        }
        if let Some(n) = number("tunnelSessionLimit", 1..=64, &mut bad) {
            cfg.tunnel_session_limit = Some(n as usize);
        }
        if let Some(n) = number("maxPlayersPerAddress", 1..=u32::MAX as u64, &mut bad) {
            cfg.max_players_per_address = Some(n as usize);
        }
        if let Some(n) = number(
            "stateBytesPerSecond",
            MIN_STATE_BYTES_PER_SECOND as u64..=MAX_STATE_BYTES_PER_SECOND as u64,
            &mut bad,
        ) {
            cfg.state_bytes_per_second = n as usize;
        }
        if let Some(b) = flag("autoSpawn", &mut bad) {
            cfg.auto_spawn = b;
        }
        if let Some(b) = flag("autoAssignTeams", &mut bad) {
            cfg.auto_assign_teams = b;
        }
        // Older servers wrote no "ai" for their default, Classic.
        cfg.ai = match text("ai", &mut bad) {
            Some(mode) if matches!(mode.as_str(), "enhanced" | "classic" | "off") => mode,
            Some(mode) => {
                bad.push(format!("\"ai\" must be enhanced, classic or off, not \"{mode}\""));
                "classic".to_string()
            }
            None => "classic".to_string(),
        };
        if let Some(b) = flag("friendlyFire", &mut bad) {
            cfg.friendly_fire = b;
        }
        // 0 (none) to the 2004 options screen's 10 seconds.
        if let Some(n) = number("spawnProtection", 0..=10, &mut bad) {
            cfg.spawn_protection = n as u8;
        }
        if let Some(b) = flag("randomize", &mut bad) {
            cfg.randomize = b;
        }
        if let Some(n) = number("spawnWave", 0..=30, &mut bad) {
            cfg.spawn_wave = n as u8;
        }
        if let Some(b) = flag("recordPlayers", &mut bad) {
            cfg.record_players = b;
        }
        // 0 to the game's 64 player slots.
        if let Some(n) = number("minPlayers", 0..=64, &mut bad) {
            cfg.min_players = n as u32;
        }
        // Absent is off: a config written before the hold existed starts its battles as it did.
        cfg.bot_hold = match text("botHold", &mut bad) {
            Some(mode) if matches!(mode.as_str(), "off" | "firstPlayer" | "countdown") => mode,
            Some(mode) => {
                bad.push(format!("\"botHold\" must be off, firstPlayer or countdown, not \"{mode}\""));
                "off".to_string()
            }
            None => "off".to_string(),
        };
        if let Some(n) = number("botHoldSeconds", 1..=60, &mut bad) {
            cfg.bot_hold_seconds = n as u32;
        }
        if let Some(n) = number("botHoldMaxSeconds", 10..=3600, &mut bad) {
            cfg.bot_hold_max_seconds = n as u32;
        }
        if let Some(b) = flag("distancePilot", &mut bad) { cfg.distance_pilot = b; }
        if let Some(b) = flag("enforceViewLimits", &mut bad) { cfg.enforce_view_limits = b; }
        if let Some(b) = flag("manageReplays", &mut bad) { cfg.manage_replays = b; }
        if let Some(b) = flag("recordReplays", &mut bad) { cfg.record_replays = b; }
        if let Some(b) = flag("worldSpectators", &mut bad) {
            cfg.world_spectators = b;
        }
        if let Some(b) = flag("showNames", &mut bad) {
            cfg.show_names = b;
        }
        cfg.gameplay_rules = Rule::ALL.into_iter().filter(|rule| flag(rule.key(), &mut bad) == Some(true)).collect();
        cfg.ai_difficulty = match text("aiDifficulty", &mut bad) {
            Some(tier) if matches!(tier.as_str(), "easy" | "medium" | "hard") => Some(tier),
            Some(tier) => {
                bad.push(format!("\"aiDifficulty\" must be easy, medium or hard, not \"{tier}\""));
                None
            }
            None => None,
        };
        if let Some(n) = number("aiUnitsPerTeam", 0..=64, &mut bad) {
            cfg.ai_units_per_team = Some(n as u32);
        }
        if let Some(rules) = get("modeRules") {
            cfg.mode_rules = ModeRules::read(rules, &mut bad, &mut cfg.mode_rules_extra);
        }
        cfg.password = match text("password", &mut bad) {
            Some(text) if text.is_empty() => None,
            Some(text) => Password::new(&text).or_else(|| {
                bad.push("\"password\" must be 1 to 64 characters".to_string());
                None
            }),
            None => None,
        };
        if let Some(n) = number("gamePort", 1..=65535, &mut bad) {
            cfg.game_port = Some(n as u16);
        }
        if let Some(s) = text("bind", &mut bad) {
            cfg.bind = Some(s);
        }
        if let Some(b) = flag("discovery", &mut bad) {
            cfg.discovery = b;
        }
        if let Some(n) = number("discoveryPort", 1..=65535, &mut bad) {
            cfg.discovery_port = n as u16;
        }
        match get("stun") {
            None => {}
            Some(Value::String(s)) => cfg.stun = Some(s.clone()),
            Some(Value::Array(arr)) if arr.iter().all(Value::is_string) => {
                cfg.stun = arr.first().and_then(Value::as_str).map(str::to_string);
            }
            Some(v) => bad.push(format!("\"stun\" must be a host:port string, not {v}")),
        }
        if let Some(n) = number("rotationDelayMs", 0..=u32::MAX as u64, &mut bad) {
            cfg.rotation_delay_ms = Some(n);
        }
        if let Some(b) = flag("networkThread", &mut bad) {
            cfg.network_thread = b;
        }
        cfg.content = text("content", &mut bad);
        cfg.description = text("description", &mut bad);
        cfg.sponsor = get("sponsor").cloned();
        cfg.location = text("location", &mut bad);
        cfg.mods_dir = text("modsDir", &mut bad).filter(|dir| !dir.trim().is_empty());
        if let Some(b) = flag("allowClientMods", &mut bad) {
            cfg.allow_client_mods = b;
        }
        // Preserve any custom/future JSON keys in `extra` so `save_to_dir` is lossless.
        let known: HashSet<&str> = [
            "name",
            "engine",
            "data",
            "rotation",
            "rotationScenarios",
            "master",
            "onlineNoticeAccepted",
            "relayPolicy",
            "externalEndpoint",
            "tunnelSessionLimit",
            "honorGlobalBans",
            "maxPlayers",
            "maxPlayersPerAddress",
            "stateBytesPerSecond",
            "autoSpawn",
            "autoAssignTeams",
            "ai",
            "friendlyFire",
            "spawnProtection",
            "randomize",
            "spawnWave",
            "recordPlayers",
            "minPlayers",
            "botHold",
            "botHoldSeconds",
            "botHoldMaxSeconds",
            "worldSpectators",
            "localModeration",
            "recordReplays",
            "manageReplays",
            "enforceViewLimits",
            "distancePilot",
            "showNames",
            "aiDifficulty",
            "aiUnitsPerTeam",
            "password",
            "modeRules",
            "gamePort",
            "bind",
            "discovery",
            "discoveryPort",
            "stun",
            "rotationDelayMs",
            "mapVote",
            "networkThread",
            "content",
            "description",
            "sponsor",
            "location",
            "modsDir",
            "allowClientMods",
        ]
        .into_iter()
        .chain(Rule::ALL.map(Rule::key))
        .collect();
        for (k, v) in obj {
            if !known.contains(k.as_str()) && !crate::trust::SETTINGS.contains(&k.as_str()) {
                cfg.extra.insert(k.clone(), v.clone());
            }
        }
        if let Some(value) = obj.get("localModeration") {
            match crate::local_moderation::Rules::read(value, cfg.max_players.unwrap_or(64), cfg.record_players) {
                Ok(rules) => cfg.local_moderation = rules,
                Err(error) => bad.push(error),
            }
        }
        match crate::trust::Moderation::read(obj, cfg.record_players, cfg.honor_global_bans) {
            Ok(moderation) => cfg.moderation = moderation,
            Err(error) => bad.push(error),
        }
        if bad.is_empty() {
            Ok(cfg)
        } else {
            Err(bad.join("; "))
        }
    }

    /// The lines to say for `config.json` keys this server does not know (a misspelt setting is
    /// kept in the file but does nothing, so the operator is told rather than left guessing).
    pub fn unknown_settings(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .extra
            .keys()
            .map(|key| {
                let cut: String = key.chars().filter(|c| !c.is_control()).take(48).collect();
                format!("\"{cut}\" is not a setting this server knows; it is kept in the file but does nothing (a misspelling?)")
            })
            .collect();
        for key in self.mode_rules_extra.keys() {
            let cut: String = key.chars().filter(|c| !c.is_control()).take(48).collect();
            lines.push(format!(
                "\"modeRules.{cut}\" is not a setting this server knows; it is kept in the file but does nothing (a misspelling?)"
            ));
        }
        lines
    }

    /// The text menu edits battle strings. Reassociate by battle and reject a partial
    /// deletion of repeated variants, which cannot be identified by battle alone.
    pub fn replace_rotation(&mut self, rotation: Vec<String>) -> Result<(), String> {
        let mut grouped = self.scenarios.grouped(&self.rotation);
        grouped.retain(|battle, _| rotation.contains(battle));
        self.scenarios = bfe_online::scenario::bind(&rotation, &grouped)?;
        self.rotation = rotation;
        Ok(())
    }

    pub fn rotate_to(&mut self, index: usize) {
        self.rotation.rotate_left(index);
        self.scenarios.rotate_left(index);
    }

    pub fn active_scenario(&self) -> Option<&bfe_online::scenario::Scenario> {
        self.scenarios.get(0)
    }

    /// Serializes the configuration back to a JSON object for `config.json` (`save()`).
    /// Serializes `self` into the exact camelCase JSON layout written to `<state_dir>/config.json`
    /// by `saveConfig(dir, cfg)`.
    pub fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_string(), Value::String(self.name.clone()));
        map.insert("engine".to_string(), Value::String(self.engine.clone()));
        map.insert("data".to_string(), Value::String(self.data.clone()));
        map.insert(
            "rotation".to_string(),
            Value::Array(
                self.rotation
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        if self.map_vote != bfe_online::vote::MapVote::Off {
            map.insert("mapVote".into(), json!(self.map_vote));
        }
        if !self.scenarios.is_empty() {
            map.insert("rotationScenarios".into(), json!(self.scenarios.grouped(&self.rotation)));
        }
        map.insert("master".to_string(), Value::String(self.master.clone()));
        map.insert(
            "onlineNoticeAccepted".to_string(),
            Value::Bool(self.online_notice_accepted),
        );
        map.insert(
            "relayPolicy".to_string(),
            Value::String(self.relay_policy.clone()),
        );
        if let Some(endpoint) = self.external_endpoint {
            map.insert("externalEndpoint".into(), Value::String(endpoint.to_string()));
        }
        map.insert(
            "honorGlobalBans".to_string(),
            Value::Bool(self.honor_global_bans),
        );
        if self.local_moderation != crate::local_moderation::Rules::default() {
            map.insert("localModeration".into(), json!(&self.local_moderation));
        }
        if self.moderation != crate::trust::Moderation::default() {
            if let Value::Object(settings) = json!(&self.moderation) {
                map.extend(settings);
            }
        }
        if let Some(max_players) = self.max_players {
            map.insert("maxPlayers".to_string(), json!(max_players));
        }
        if let Some(limit) = self.tunnel_session_limit {
            map.insert("tunnelSessionLimit".into(), json!(limit));
        }
        if let Some(max_per_addr) = self.max_players_per_address {
            map.insert("maxPlayersPerAddress".to_string(), json!(max_per_addr));
        }
        if self.state_bytes_per_second != DEFAULT_STATE_BYTES_PER_SECOND {
            map.insert(
                "stateBytesPerSecond".to_string(),
                json!(self.state_bytes_per_second),
            );
        }
        if self.auto_spawn {
            map.insert("autoSpawn".to_string(), Value::Bool(true));
        }
        if self.auto_assign_teams {
            map.insert("autoAssignTeams".to_string(), Value::Bool(true));
        }
        if !self.friendly_fire {
            map.insert("friendlyFire".to_string(), Value::Bool(false));
        }
        if self.spawn_protection != 0 {
            map.insert("spawnProtection".to_string(), json!(self.spawn_protection));
        }
        if self.randomize {
            map.insert("randomize".to_string(), Value::Bool(true));
        }
        if self.spawn_wave != DEFAULT_SPAWN_WAVE {
            map.insert("spawnWave".to_string(), json!(self.spawn_wave));
        }
        if !self.record_players {
            map.insert("recordPlayers".to_string(), Value::Bool(false));
        }
        if self.min_players != 0 {
            map.insert("minPlayers".to_string(), json!(self.min_players));
        }
        if self.bot_hold != "off" {
            map.insert("botHold".to_string(), Value::String(self.bot_hold.clone()));
        }
        if self.bot_hold_seconds != DEFAULT_BOT_HOLD_SECONDS {
            map.insert("botHoldSeconds".to_string(), json!(self.bot_hold_seconds));
        }
        if self.bot_hold_max_seconds != DEFAULT_BOT_HOLD_MAX_SECONDS {
            map.insert("botHoldMaxSeconds".to_string(), json!(self.bot_hold_max_seconds));
        }
        if self.distance_pilot { map.insert("distancePilot".into(), Value::Bool(true)); }
        if self.enforce_view_limits { map.insert("enforceViewLimits".into(), Value::Bool(true)); }
        if self.manage_replays { map.insert("manageReplays".into(), Value::Bool(true)); }
        if self.record_replays { map.insert("recordReplays".into(), Value::Bool(true)); }
        if self.world_spectators {
            map.insert("worldSpectators".into(), Value::Bool(true));
        }
        if !self.show_names {
            map.insert("showNames".to_string(), Value::Bool(false));
        }
        for rule in &self.gameplay_rules {
            map.insert(rule.key().to_string(), Value::Bool(true));
        }
        if let Some(tier) = &self.ai_difficulty {
            map.insert("aiDifficulty".to_string(), Value::String(tier.clone()));
        }
        if let Some(units) = self.ai_units_per_team {
            map.insert("aiUnitsPerTeam".to_string(), json!(units));
        }
        if let Some(password) = self.password.as_ref().filter(|_| !self.password_from_env) {
            map.insert("password".to_string(), Value::String(password.as_str().to_string()));
        }
        let mut mode_rules = match self.mode_rules.to_json() {
            Some(Value::Object(rules)) => rules,
            _ => Map::new(),
        };
        for (k, v) in &self.mode_rules_extra {
            mode_rules.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if !mode_rules.is_empty() {
            map.insert("modeRules".to_string(), Value::Object(mode_rules));
        }
        // Always written: a file without it reads as an older server's Classic.
        map.insert("ai".to_string(), Value::String(self.ai.clone()));
        if let Some(port) = self.game_port {
            map.insert("gamePort".to_string(), json!(port));
        }
        if let Some(bind) = &self.bind {
            map.insert("bind".to_string(), Value::String(bind.clone()));
        }
        if !self.discovery {
            map.insert("discovery".to_string(), Value::Bool(false));
        }
        if self.discovery_port != 18452 {
            map.insert("discoveryPort".to_string(), json!(self.discovery_port));
        }
        if let Some(stun) = &self.stun {
            map.insert("stun".to_string(), Value::String(stun.clone()));
        }
        if let Some(delay) = self.rotation_delay_ms {
            map.insert("rotationDelayMs".to_string(), json!(delay));
        }
        if !self.network_thread {
            map.insert("networkThread".to_string(), Value::Bool(false));
        }
        if let Some(content) = &self.content {
            map.insert("content".to_string(), Value::String(content.clone()));
        }
        if let Some(description) = &self.description {
            map.insert(
                "description".to_string(),
                Value::String(description.clone()),
            );
        }
        if let Some(sponsor) = &self.sponsor {
            map.insert("sponsor".to_string(), sponsor.clone());
        }
        if let Some(location) = &self.location {
            map.insert("location".to_string(), Value::String(location.clone()));
        }
        if let Some(dir) = &self.mods_dir {
            map.insert("modsDir".to_string(), Value::String(dir.clone()));
        }
        if !self.allow_client_mods {
            map.insert("allowClientMods".to_string(), Value::Bool(false));
        }
        for (k, v) in &self.extra {
            map.insert(k.clone(), v.clone());
        }
        Value::Object(map)
    }

    /// Loads `config.json` from `dir`: the defaults when the file does not exist, an error naming
    /// the file when it exists but cannot be read, is not a JSON object, or holds an unusable value.
    pub fn load_checked(dir: &Path) -> Result<Self, String> {
        Self::load_for_data(dir, None)
    }

    /// Load the operator's playlist. Choose the first available battle only when
    /// the operator has not saved a rotation and the service supplies its library.
    pub fn load_for_data(dir: &Path, data: Option<String>) -> Result<Self, String> {
        let data = data.filter(|value| !value.trim().is_empty());
        let path = config_path_in(dir);
        let raw = match bfe_content::files::read_file(&path, 1024 * 1024) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(match data {
                    Some(data) => Self { rotation: library_rotation(&data), data, ..Self::default() },
                    None => Self::default(),
                });
            }
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        match serde_json::from_slice::<Value>(&raw) {
            Ok(val) if val.is_object() => {
                let mut config = Self::from_json_value(&val).map_err(|e| format!("{}: {e}", path.display()))?;
                if let Some(data) = data {
                    if val.get("rotation").is_none_or(Value::is_null) {
                        config.rotation = library_rotation(&data);
                    }
                    config.data = data;
                }
                Ok(config)
            }
            Ok(_) => Err(format!("{} is not a JSON object", path.display())),
            Err(e) => Err(format!("{} is not valid JSON: {e}", path.display())),
        }
    }

    /// Applies the documented environment overrides (`BFE_DATA_DIR`, `BFE_GAME_PORT`, `BFE_BIND`,
    /// `BFE_DISCOVERY_PORT`, `BFE_MASTER_URL`, `BFE_ACCEPT_ONLINE=1`, `BFE_RELAY_POLICY`) through
    /// `get`. Returns the variables that were set but not usable.
    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) -> Vec<String> {
        let mut bad = Vec::new();
        self.external_env_error = None;
        let var = |name: &str| get(name).filter(|v| !v.trim().is_empty());
        if let Some(v) = var("BFE_RELAY_POLICY") {
            let policy = v.trim();
            if self.relay_policy == "external" && policy != "external" {
                self.external_env_error = Some("BFE_RELAY_POLICY conflicts with external routing");
                bad.push("BFE_RELAY_POLICY".into());
            } else if matches!(policy, "auto" | "never" | "always" | "external") {
                self.relay_policy = policy.to_string();
            } else {
                bad.push("BFE_RELAY_POLICY".into());
            }
        }
        let external = self.relay_policy == "external";
        let mut port = |name: &str, bad: &mut Vec<String>| {
            let raw = var(name)?;
            match raw.trim().parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ if external => {
                    if name == "BFE_GAME_PORT" {
                        self.external_env_error = Some("invalid BFE_GAME_PORT for external routing");
                    }
                    bad.push(name.to_string());
                    None
                }
                _ => {
                    bad.push(format!("{name}={raw}"));
                    None
                }
            }
        };
        if let Some(v) = var("BFE_DATA_DIR") {
            self.data = v;
        }
        if let Some(p) = port("BFE_GAME_PORT", &mut bad) {
            self.game_port = Some(p);
        }
        if let Some(v) = var("BFE_BIND") {
            self.bind = Some(v);
        }
        if let Some(p) = port("BFE_DISCOVERY_PORT", &mut bad) {
            self.discovery_port = p;
        }
        if let Some(v) = var("BFE_MASTER_URL") {
            self.master = v;
        }
        if let Some(v) = var("BFE_ACCEPT_ONLINE") {
            match v.trim() {
                "1" => self.online_notice_accepted = true,
                "0" => self.online_notice_accepted = false,
                _ if external => {
                    self.external_env_error = Some("invalid BFE_ACCEPT_ONLINE for external routing");
                    bad.push("BFE_ACCEPT_ONLINE".into());
                }
                _ => bad.push(format!("BFE_ACCEPT_ONLINE={v}")),
            }
        }
        // A hosting client hands its server the password here, never in a file; a bad one is
        // named, never printed.
        if let Some(text) = get(PASSWORD_ENV).filter(|text| external || !text.is_empty()) {
            match Password::new(&text) {
                Some(password) => {
                    self.password = Some(password);
                    self.password_from_env = true;
                }
                None => {
                    if external {
                        self.external_env_error = Some("invalid BFE_SERVER_PASSWORD for external routing");
                    }
                    bad.push(format!("{PASSWORD_ENV} (it must be 1 to 64 characters)"));
                }
            }
        }
        bad
    }

    /// Writes `config.json` into `dir` with mode `0600` (`save()`:
    /// `writeFileSync(file, JSON.stringify(config, null, 2) + "\n", { mode: 0o600 })`).
    pub fn save_to_dir(&self, dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| format!("failed to create state dir: {e}"))?;
        let mut json = serde_json::to_vec_pretty(&self.to_json_value())
            .map_err(|e| format!("failed to serialize config.json: {e}"))?;
        json.push(b'\n');
        write_mode_600(&config_path_in(dir), &json)
    }
}

/// The per-client snapshot budget in bytes per second: the default when unset, an error outside
/// `MIN_STATE_BYTES_PER_SECOND..=MAX_STATE_BYTES_PER_SECOND`.
pub fn check_state_budget(value: Option<usize>) -> Result<usize, String> {
    let raw = value.unwrap_or(DEFAULT_STATE_BYTES_PER_SECOND);
    if !(MIN_STATE_BYTES_PER_SECOND..=MAX_STATE_BYTES_PER_SECOND).contains(&raw) {
        return Err(format!(
            "stateBytesPerSecond {raw} is outside {MIN_STATE_BYTES_PER_SECOND} to {MAX_STATE_BYTES_PER_SECOND}"
        ));
    }
    Ok(raw)
}

/// Resolves a rotation entry like `"swbf1/nab2:rep:conquest"` or `"swbf1/nab2/cw"` into a battle
/// query (`launch()` and `battleQuery(map, side)`).
pub fn with_friendly_fire(query: &str, friendly_fire: bool) -> String {
    if friendly_fire { query.to_string() } else { format!("{query}&ff=0") }
}

/// The battle query with the operator's bot settings: the difficulty (`tier`,
/// left out when it is the default, medium) and a Battlefront II battle's AI
/// units per team (`bots`). A server that sets neither sends its query unchanged.
/// The 2005 game's network spawn wave in seconds.
pub const DEFAULT_SPAWN_WAVE: u8 = 15;

/// The countdown a `botHold` of `"countdown"` gives players to choose a class, unless the
/// host set `botHoldSeconds`: the ten seconds the feature was asked for with.
pub const DEFAULT_BOT_HOLD_SECONDS: u32 = 10;

/// The longest a `botHold` waits for its first player, unless the host set
/// `botHoldMaxSeconds`: two minutes, then the battle starts without one so an empty
/// server's playlist keeps turning over.
pub const DEFAULT_BOT_HOLD_MAX_SECONDS: u32 = 120;

pub fn with_ai_settings(query: &str, config: &ServerConfig) -> String {
    with_slot_settings(query, config, 0)
}

/// The same query for a preview and for the slot actually admitted.
pub fn with_slot_settings(query: &str, config: &ServerConfig, slot: usize) -> String {
    let field = |key: &str| {
        query.trim_start_matches('?').split('&').find_map(|pair| pair.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v))
    };
    // A Battlefront II battle also gets its mode page's values; a 2004 battle's query is as before.
    let mode = field("map").filter(|map| map.starts_with("swbf2/")).map(|_| field("mode").unwrap_or("con"));
    let mut rules = config.mode_rules;
    if let Some(scenario) = config.scenarios.get(slot) {
        if let Some(heroes) = scenario.heroes {
            rules.heroes = Some(u32::from(heroes));
        }
        if scenario.ctf_score.is_some() {
            rules.ctf_score = scenario.ctf_score;
        }
    }
    let mut out = query.to_string();
    for rule in gameplay_rules::effective(&config.gameplay_rules, config.scenarios.get(slot).map(|own| &own.gameplay_rules)) {
        out.push_str(&format!("&{}=1", rule.key()));
    }
    // A Battlefront II battle's spawn wave seconds, when not the game's 15.
    if mode.is_some() && config.spawn_wave != DEFAULT_SPAWN_WAVE { out.push_str(&format!("&wave={}", config.spawn_wave)); }
    // Spawn protection in whole seconds, for a battle of either game; left out while off.
    if config.spawn_protection > 0 { out.push_str(&format!("&sp={}", config.spawn_protection)); }
    if let Some(tier) = config.ai_difficulty.as_deref().filter(|tier| *tier != "medium") {
        out.push_str("&tier=");
        out.push_str(tier);
    }
    let mode_units = match mode {
        Some("con" | "conquest") => rules.conquest_ai_units,
        Some("ctf" | "1flag") => rules.ctf_ai_units,
        Some("ass") => rules.assault_ai_units,
        _ => None,
    };
    if let Some(units) = mode_units.or(config.ai_units_per_team) {
        out.push_str(&format!("&bots={units}"));
    }
    let (time, limit, reinforcements) = match mode {
        Some("con" | "conquest") => (rules.conquest_timer, None, rules.conquest_reinforcements.filter(|pct| *pct != 100)),
        None => (None, None, rules.conquest_reinforcements.filter(|pct| *pct != 100)),
        Some("ctf" | "1flag") => (rules.ctf_timer, rules.ctf_score, None),
        Some("eli") => (None, rules.hero_assault_score, None),
        Some("xl") => (None, rules.xl_score, None),
        Some("ass") => (None, rules.assault_score, None),
        Some("hunt") => (rules.hunt_timer, rules.hunt_score, None),
        _ => (None, None, None),
    };
    if let Some(minutes) = time {
        out.push_str(&format!("&time={minutes}"));
    }
    if let Some(points) = limit {
        out.push_str(&format!("&limit={points}"));
    }
    if let Some(percent) = reinforcements {
        out.push_str(&format!("&reinf={percent}"));
    }
    // The Hero page: heroes on or off and, when on, the award's rule (a 2004 battle as before).
    if mode.is_some() {
        if let Some(on) = rules.heroes {
            out.push_str(&format!("&heroes={on}"));
        }
        if rules.heroes == Some(1) {
            for (key, value) in [("heroUnlock", rules.hero_unlock), ("heroPoints", rules.hero_points),
                ("heroSeconds", rules.hero_seconds), ("heroAssign", rules.hero_assign),
                ("heroHumansOnly", rules.hero_humans_only), ("heroReturn", rules.hero_return)] {
                if let Some(value) = value {
                    out.push_str(&format!("&{key}={value}"));
                }
            }
        }
    }
    out
}

/// A bot mode word as the world's admission reads it: `"enhanced"`, `"off"`, else `"classic"`.
pub fn ai_mode(ai: &str) -> &'static str {
    match ai {
        "enhanced" => "enhanced",
        "off" => "off",
        _ => "classic",
    }
}

/// The game a rotation entry belongs to. The server has always read an entry
/// with the literal prefix `swbf2/` as the 2005 game and every other entry,
/// whatever its spelling, as the 2004 game. The entry's family is decided here
/// once and travels with it (admission, publication); nothing reads it again
/// from the battle query, which a 2004 entry can fill with any text.
pub fn rotation_family(entry: &str) -> GameFamily {
    if swbf2::is_entry(entry) {
        GameFamily::Swbf2
    } else {
        GameFamily::Swbf1
    }
}

/// The games a rotation plays, as family ids in a fixed order (`["swbf1",
/// "swbf2"]` for a playlist of both), published as `games` in the directory
/// entry, `/info` and the LAN reply. Readers that predate it ignore the key.
pub fn rotation_games(rotation: &[String]) -> Vec<&'static str> {
    [GameFamily::Swbf1, GameFamily::Swbf2]
        .into_iter()
        .filter(|family| rotation.iter().any(|entry| rotation_family(entry) == *family))
        .map(GameFamily::as_str)
        .collect()
}

/// The games published as `games` (directory entry, `/info`, the welcome, the LAN
/// reply): only when the rotation reaches the 2005 game. A server of the 2004
/// game alone publishes exactly what it always did, since an entry without
/// `games` has always meant the 2004 game.
pub fn published_games(rotation: &[String]) -> Option<Vec<&'static str>> {
    let games = rotation_games(rotation);
    games.contains(&GameFamily::Swbf2.as_str()).then_some(games)
}

/// The one family check of a server rotation: every entry must belong to a
/// game `gate` lets the server host. It reads no content, so it can run first.
pub fn check_families(rotation: &[String], gate: bfe_family::Gate) -> Result<(), String> {
    for entry in rotation {
        gate.require(rotation_family(entry)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The menu's check of an edited playlist entry (`choice === "3"` in
/// `menu()`): a 2004 entry as `/^swbf1\/[a-z0-9_-]+:[a-z0-9_-]+:[a-z0-9_-]+$/`, a
/// 2005 entry in the complete form of `bfe_family::swbf2`.
pub fn valid_playlist_entry(entry: &str) -> bool {
    if rotation_family(entry) == GameFamily::Swbf2 {
        return swbf2::Entry::parse_complete(entry).is_some();
    }
    let Some(rest) = entry.strip_prefix("swbf1/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3 {
        return false;
    }
    parts.iter().all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    })
}

/// The rotation entry a battle plays from the prepared content under `data`. A
/// complete 2005 entry that left its era empty (`swbf2/tat2::eli`, which a
/// saved playlist keeps as written) plays the first era, `cw` then `gcw`, that
/// has a mission of its mode in that content (`maps/<map>/scripts/<era>-<mode>.json`;
/// the default mode takes any), so an entry that played before plays the same;
/// without one, the era its side fights in ([`swbf2::Entry::played_era`]). A
/// 2005 entry whose mode is spelled `conquest`, as a 2004 entry spells it,
/// plays the map's Conquest mission, which the 2005 game names `con`, when the
/// content holds that one and none named `conquest`: its battle has the
/// mission's teams, classes and rules, where the bare spelling used to start a
/// battle with no mission, in which a joining player was never offered a team,
/// class or post. The battle query, the battle and the online directory all
/// read the result, so the directory lists the battle with all three parts.
/// Any other entry is returned as written.
pub fn played_entry(data: &str, entry: &str) -> String {
    let Some(parsed) = swbf2::Entry::parse_complete(entry) else {
        return entry.to_string();
    };
    let default_mode = parsed.mode == bfe_family::DEFAULT_MODE;
    if parsed.era.is_some() && !default_mode {
        return entry.to_string();
    }
    let scripts = match resolve_content_root(data) {
        Ok(resolved) => Some(GameFamily::Swbf2.content_dir(&resolved.root)),
        Err(_) => resolve_content_root_for(data, GameFamily::Swbf2).ok().map(|resolved| resolved.root),
    }
    .map(|dir| dir.join("maps").join(&parsed.map).join("scripts"));
    let mission = |era: &str, mode: &str| scripts.as_ref().is_some_and(|scripts| scripts.join(format!("{era}-{mode}.json")).is_file());
    let has = |era: &str| {
        if default_mode {
            scripts.as_ref().is_some_and(|scripts| fs::read_dir(scripts).is_ok_and(|files| files.flatten().take(256).any(|file| {
                file.file_name().to_str().is_some_and(|name| name.starts_with(&format!("{era}-")) && name.ends_with(".json"))
            })))
        } else {
            mission(era, &parsed.mode)
        }
    };
    let era = match parsed.era.as_deref() {
        Some(era) => era,
        None => ["cw", "gcw"].into_iter().find(|era| has(era)).unwrap_or(parsed.played_era()),
    };
    let mode = if default_mode && !mission(era, &parsed.mode) && mission(era, swbf2::CONQUEST) {
        swbf2::CONQUEST
    } else {
        parsed.mode.as_str()
    };
    format!("{}{}:{era}:{mode}", swbf2::PREFIX, parsed.map)
}

/// The battle query of a rotation entry. A 2004 entry's map and side are
/// copied as written, as they always were. A 2005 entry (complete form) names
/// its map by the qualified id, so a released client refuses the battle before
/// it reads content: `?map=swbf2/tat2&side=all&ai=enhanced&seed=1&mode=eli`.
pub fn query_for_rotation(entry: &str, ai: &str) -> Result<String, String> {
    query_for_rotation_family(rotation_family(entry), entry, ai)
}

pub fn query_for_rotation_family(family: GameFamily, entry: &str, ai: &str) -> Result<String, String> {
    if family == GameFamily::Swbf2 {
        let parsed = swbf2::Entry::parse_complete(entry).ok_or_else(|| format!("invalid rotation entry: {entry}"))?;
        let mut query = format!("?map={}&side={}&ai={}&seed=1", parsed.qualified_map(), parsed.side(), ai_mode(ai));
        // Stock eras are implied by the starting side. A custom era can
        // share that side while loading a completely different script.
        if let Some(era) = parsed.era.as_deref().filter(|era| !matches!(*era, "cw" | "gcw")) {
            query.push_str("&era=");
            query.push_str(era);
        }
        if parsed.mode != bfe_family::DEFAULT_MODE {
            query.push_str("&mode=");
            query.push_str(&parsed.mode);
        }
        return Ok(query);
    }
    let ai_mode = ai_mode(ai);
    let stripped = entry.strip_prefix("swbf1/").unwrap_or(entry);
    if stripped.contains(':') {
        let parts: Vec<&str> = stripped.split(':').collect();
        let map = parts.first().copied().unwrap_or("");
        let side = parts.get(1).copied().unwrap_or("");
        if map.is_empty() || side.is_empty() {
            return Err(format!("invalid rotation entry: {entry}"));
        }
        return Ok(format!("?map={map}&side={side}&ai={ai_mode}&seed=1"));
    }
    let parts: Vec<&str> = entry.split('/').collect();
    if parts.len() == 3 && parts[0] == "swbf1" {
        let map = parts[1];
        let era = parts[2];
        let side = if era == "cw" { "rep" } else { "all" };
        return Ok(format!("?map={map}&side={side}&ai={ai_mode}&seed=1"));
    }
    Err(format!("invalid rotation entry: {entry}"))
}

/// Resolved prepared game data directory and list of available map IDs (`dataReader`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentRoot {
    pub root: PathBuf,
    pub maps: Vec<String>,
}

fn maps_in(family_root: &Path) -> Option<Vec<String>> {
    let maps_path = family_root.join("maps.json");
    if let Ok(raw) = bfe_content::files::read_file(&maps_path, 4 * 1024 * 1024) {
        if let Ok(parsed) = serde_json::from_slice::<Value>(&raw) {
            if let Some(arr) = parsed.as_array() {
                let maps: Vec<String> = arr
                    .iter()
                    .filter_map(|entry| {
                        entry
                            .get("id")
                            .and_then(Value::as_str)
                            .or_else(|| entry.as_str())
                            .map(|s| s.to_ascii_lowercase())
                    })
                    .collect();
                if !maps.is_empty() {
                    return Some(maps);
                }
            }
        }
    }
    let maps_dir = family_root.join("maps");
    if let Ok(entries) = fs::read_dir(&maps_dir) {
        let mut maps = Vec::new();
        for (i, entry) in entries.enumerate() {
            if i >= 65_536 { return None; }
            let Ok(entry) = entry else { continue };
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                maps.push(entry.file_name().to_string_lossy().to_ascii_lowercase());
            }
        }
        if !maps.is_empty() {
            maps.sort();
            return Some(maps);
        }
    }
    None
}

/// Resolves the prepared content directory for `family` under `dir`.
///
/// Accepts either the direct prepared content folder or its parent directory
/// containing a `data/` subdirectory. For `swbf1` the family root is the
/// content root itself; for `swbf2` it is `<root>/swbf2/.content` or a
/// standalone 2005-marked folder directly.
pub fn resolve_content_root_for(dir: &str, family: GameFamily) -> Result<ContentRoot, String> {
    if dir.trim().is_empty() {
        return Err("missing content path".to_string());
    }
    let base = PathBuf::from(dir);
    let candidates = [base.clone(), base.join("data")];
    for candidate in &candidates {
        if !candidate.exists() {
            continue;
        }
        if family == GameFamily::Swbf1 && is_swbf2_marked_dir(candidate) {
            continue;
        }
        let family_root = family_dir(candidate, family);
        if let Some(maps) = maps_in(&family_root) {
            return Ok(ContentRoot {
                root: family_root,
                maps,
            });
        }
        if family == GameFamily::Swbf2 && is_swbf2_marked_dir(candidate) {
            if let Some(maps) = maps_in(candidate) {
                return Ok(ContentRoot {
                    root: candidate.clone(),
                    maps,
                });
            }
        }
    }
    Err(format!("no prepared content found under {dir}"))
}

/// Resolves the prepared 2004 (`swbf1`) content directory (`workerData.data`).
pub fn resolve_content_root(dir: &str) -> Result<ContentRoot, String> {
    resolve_content_root_for(dir, GameFamily::Swbf1)
}

/// The verified content digest of a battle: for a 2004 battle the released
/// fingerprint of its query over the content root; for a 2005 battle the
/// approved 2005 fingerprint of its content query (map, mode and mission) over
/// the 2005 content folder.
pub fn battle_digest(root: &Path, family: GameFamily, query: &str) -> Result<String, String> {
    let (files, digest) = match family {
        GameFamily::Swbf1 => {
            let files = DirFiles::from_resolved_root(root, family);
            let digest = fingerprint::hash(&files, query);
            (files, digest)
        }
        GameFamily::Swbf2 => {
            let (folder, content_query) = swbf2_content(root, query)?;
            let files = DirFiles::from_resolved_root(&folder, family);
            let digest = fingerprint::hash_for_family(&files, family, &content_query);
            (files, digest)
        }
    };
    files.check_budget()?;
    digest
}

/// The play digest and parts of a 2004 battle (`fingerprint::play::hello_field`), which a
/// client of this version sends beside its released digest: None for a 2005 battle, or when it
/// cannot be computed (the released digest still admits as released).
pub fn battle_play(root: &Path, family: GameFamily, query: &str) -> Option<serde_json::Value> {
    if family != GameFamily::Swbf1 {
        return None;
    }
    let files = DirFiles::from_resolved_root(root, family);
    fingerprint::play::hello_field(&files, query).ok()
}

/// Where a 2005 battle's content is read and with which query: the 2005
/// content folder, and the battle query naming the bare map. A standalone
/// 2005-marked folder is already that folder and is not nested a second time.
pub fn swbf2_content(root: &Path, query: &str) -> Result<(PathBuf, String), String> {
    let bare = bfe_family::owner::query_map(query).and_then(swbf2::bare_map).ok_or("invalid Battlefront II battle query")?;
    let content_query = swbf2::content_query(query, bare).ok_or("invalid Battlefront II battle query")?;
    let folder = if is_swbf2_marked_dir(root) {
        root.to_path_buf()
    } else {
        GameFamily::Swbf2.content_dir(root)
    };
    Ok((folder, content_query))
}

/// Validated content root, rotation queries, and initial content fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedContent {
    /// The game of `rotation[0]`, the battle this content starts.
    pub family: GameFamily,
    pub root: PathBuf,
    pub maps: Vec<String>,
    pub rotation: Vec<String>,
    pub queries: Vec<String>,
    /// The content digest of the battle the rotation starts with. None for a
    /// 2005 battle: its world load computes the one digest its start uses.
    pub fingerprint: Option<String>,
    pub first_query: String,
    /// The enabled mod whose map the rotation starts with (its name, version and authors, as a
    /// player is told it): `root` is its prepared root.
    pub battle_mod: Option<String>,
    /// The library's root (`root` unless the rotation starts on a mod's map).
    pub library: PathBuf,
}

/// The root a rotation entry's battle is played from: the prepared root of the enabled mod
/// under `mods` that offers its map, with any enabled prepared replacement mods overlaid
/// in load order, else `library`. Of the worlds of a map, the one its mission plays.
pub fn entry_root(mods: &Path, library: &Path, entry: &str, ai: &str) -> PathBuf {
    entry_map(entry, ai)
        .map(|(family, map)| bfe_content::mods::battle_content_root(mods, library, family, &map, entry_mission(entry, ai).as_deref(), None))
        .unwrap_or_else(|| library.to_path_buf())
}

/// The game and map id (the 2005 map's bare id) a rotation entry plays, if its query builds.
pub fn entry_map(entry: &str, ai: &str) -> Option<(GameFamily, String)> {
    let query = query_for_rotation(entry, ai).ok()?;
    let map = query.trim_start_matches('?').split('&').find_map(|p| p.strip_prefix("map="))?;
    let family = rotation_family(entry);
    let map = match family {
        GameFamily::Swbf2 => swbf2::bare_map(map)?.to_string(),
        GameFamily::Swbf1 => map.to_string(),
    };
    Some((family, map))
}

/// The mission a 2005 rotation entry plays (`bfe_content::mods::mission_id`), as a joining
/// player reads it from the battle's query.
fn entry_mission(entry: &str, ai: &str) -> Option<String> {
    bfe_content::mods::query_mission_id(&query_for_rotation(entry, ai).ok()?)
}

impl ServerConfig {
    /// The folder of the server's mods: `modsDir`, else `<data>/mods`.
    pub fn mods_path(&self) -> PathBuf {
        self.mods_dir.as_ref().map_or_else(|| Path::new(&self.data).join("mods"), PathBuf::from)
    }

    /// The enabled, prepared mods this server's rotation plays, each once, in the server's own
    /// load order (its enabled list) for each game family in its rotation: those each of its
    /// battles is played with, as the battle composes them (`bfe_content::mods::battle_mods`):
    /// every mod laid over its battles (one that replaces the game's files or has options), the
    /// mod a map the library lacks is played from, and on a map of the library every mod adding
    /// missions to it. What it lists in `/info`, the directory and LAN replies, and the order a
    /// joining player composes its copies in. Empty for a server without mods (only the absence
    /// of `mods/state.json` is looked at).
    pub fn rotation_mods(&self) -> Vec<bfe_content::mods::ModRecord> {
        let mods = self.mods_path();
        let mut out: Vec<bfe_content::mods::ModRecord> = Vec::new();
        if !mods.join(bfe_content::mods::MOD_STATE_FILE).is_file() {
            return out;
        }
        let mut played: Vec<(GameFamily, String)> = Vec::new();
        for entry in self.rotation.iter().filter_map(|entry| entry_map(entry, &self.ai)) {
            if !played.contains(&entry) {
                played.push(entry);
            }
        }
        let mut families: Vec<GameFamily> = Vec::new();
        for (family, _) in &played {
            if !families.contains(family) {
                families.push(*family);
            }
        }
        for family in families {
            let active = bfe_content::mods::enabled_prepared(&mods, family, None);
            let library = library_of(&self.data, family).map_or_else(|_| PathBuf::from(&self.data), |(root, ..)| root);
            let mut chosen: Vec<&str> = Vec::new();
            for (_, map) in played.iter().filter(|(of, _)| *of == family) {
                for (record, _) in bfe_content::mods::battle_mods(&library, family, map, &active).1 {
                    if !chosen.contains(&record.id.as_str()) {
                        chosen.push(&record.id);
                    }
                }
            }
            for record in &active {
                if chosen.contains(&record.id.as_str()) && !out.iter().any(|known| known.id == record.id) {
                    out.push(record.clone());
                }
            }
        }
        out
    }

    /// [`check_content_with`] for this server's data, mods, rotation and AI. A server does not
    /// start with a mod updated but not prepared again (`prepared_stale`): its battles would
    /// play the earlier install's prepared files while it declares the new one's.
    pub fn check(&self) -> Result<CheckedContent, String> {
        self.check_held().map(|(checked, _)| checked)
    }

    /// [`Self::check`], with the hold on the root the first battle is played from, taken as it is
    /// composed ([`check_content_held`]).
    pub fn check_held(&self) -> Result<(CheckedContent, Option<bfe_content::mods::OverlayHold>), String> {
        self.check_external()?;
        if let Some(stale) = self.unprepared_update() {
            return Err(format!(
                "mod '{}' was updated and is not prepared yet: prepare it again (bfeserver mods prepare {}) before hosting",
                stale.name, stale.id
            ));
        }
        check_content_held(&self.data, &self.mods_path(), &self.rotation, &self.ai, self.gate)
    }

    /// [`Self::check_held`] of the first battle alone: a later entry that broke is found when its
    /// own turn comes, and does not keep this one from being played.
    pub fn check_first_held(&self) -> Result<(CheckedContent, Option<bfe_content::mods::OverlayHold>), String> {
        let first = self.rotation.iter().take(1).cloned().collect();
        let alone = Self { rotation: first, scenarios: Default::default(), ..self.clone() };
        let (mut checked, hold) = alone.check_held()?;
        checked.rotation = self.rotation.iter().map(|entry| played_entry(&self.data, entry)).collect();
        Ok((checked, hold))
    }

    /// Whether this server can play `entry` now, checked as the start of its battle checks it.
    pub fn check_entry(&self, entry: &str) -> Result<(), String> {
        if !valid_playlist_entry(entry) {
            return Err("That is not a battle this server knows.".into());
        }
        let alone = Self { rotation: vec![entry.to_string()], scenarios: Default::default(), ..self.clone() };
        crate::local_server::check_world(alone)
    }

    /// A dedicated server must not silently host the stock game in place of the
    /// configured mods. Check for an incompatible stack before rotation_mods
    /// filters it out, then check for pending updates to individual mods.
    pub fn unprepared_update(&self) -> Option<bfe_content::mods::ModRecord> {
        if names_swbf2(&self.rotation) {
            let enabled = bfe_content::mods::enabled_records(&self.mods_path(), GameFamily::Swbf2, None);
            if let Some(old) = enabled.into_iter().find(bfe_content::mods::ModRecord::needs_swbf2_refresh) {
                return Some(old);
            }
        }
        self.rotation_mods().into_iter().find(|record| record.prepared_stale)
    }
}

/// Whether a rotation names a 2005 battle. Such a rotation passes over the
/// entries a server has no prepared content for; a 2004-only one is checked
/// and scheduled as released.
pub fn names_swbf2(rotation: &[String]) -> bool {
    rotation.iter().any(|entry| rotation_family(entry) == GameFamily::Swbf2)
}

/// [`entry_has_content`], where an enabled, prepared mod under `mods` that offers the
/// entry's map holds it too.
pub fn entry_has_content_with(data: &str, mods: &Path, entry: &str, ai: &str) -> bool {
    let offered = entry_map(entry, ai)
        .is_some_and(|(family, map)| bfe_content::mods::map_mod(mods, family, &map, None).is_some());
    offered || entry_has_content(data, entry, ai)
}

/// Whether the prepared content under `data` holds the map of one rotation
/// entry: a 2004 map in the flat root's map list, a 2005 map as a folder in
/// the 2005 content folder. An entry whose query cannot be built has no
/// content a battle could start from.
pub fn entry_has_content(data: &str, entry: &str, ai: &str) -> bool {
    let Ok(query) = query_for_rotation(entry, ai) else { return false };
    let map = query.trim_start_matches('?').split('&').find_map(|p| p.strip_prefix("map=")).unwrap_or("");
    // A content root that cannot be resolved at all decides nothing here: the
    // battle load reports it as before, so the entry counts as present.
    if rotation_family(entry) == GameFamily::Swbf2 {
        let Some(bare) = swbf2::bare_map(map) else { return false };
        let mut resolved_any = false;
        if let Ok(resolved) = resolve_content_root(data) {
            resolved_any = true;
            if GameFamily::Swbf2.content_dir(&resolved.root).join("maps").join(bare).join("map.json").is_file() {
                return true;
            }
        }
        if let Ok(resolved) = resolve_content_root_for(data, GameFamily::Swbf2) {
            resolved_any = true;
            if resolved.root.join("maps").join(bare).join("map.json").is_file() {
                return true;
            }
        }
        return !resolved_any;
    }
    match resolve_content_root(data) {
        Ok(resolved) => resolved.maps.iter().any(|m| m == map),
        // A folder holding only the 2005 game resolves for that game: it
        // plainly has no 2004 map. Only a folder that resolves for neither
        // game decides nothing here.
        Err(_) => resolve_content_root_for(data, GameFamily::Swbf2).is_err(),
    }
}

/// Whether a 2004 map's prepared battles (`missions.<name>.mission.sides` in its `map.json`) have
/// `side`; Err with the sides they have when they do not. A map file that cannot be read
/// decides nothing (the battle's own load reports it).
fn swbf1_side_plays(map_json: &Path, side: &str) -> Result<(), Vec<String>> {
    // Only a regular file is read here: anything else is the battle load's to report.
    if !map_json.is_file() {
        return Ok(());
    }
    // Every entry of the rotation is judged at each battle change: the plants a map places,
    // nearly all of a large file, are not read here.
    let Some(map) = bfe_content::files::read_played_file(map_json, 512 * 1024 * 1024).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) else {
        return Ok(());
    };
    let mut sides: Vec<String> = Vec::new();
    for battle in map.get("missions").and_then(Value::as_object).into_iter().flat_map(|m| m.values()) {
        let mission = battle.get("mission").unwrap_or(battle);
        for name in mission.get("sides").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !sides.iter().any(|s| s == name) {
                sides.push(name.to_owned());
            }
        }
    }
    if sides.is_empty() || sides.iter().any(|s| s == side) {
        Ok(())
    } else {
        Err(sides)
    }
}

/// The `map.json` a 2004 rotation entry's side is judged by: the one its battle plays, a mod's
/// prepared copy when a mod serves the map (stock sides may differ), else the library's when the
/// map is there; None for a 2005 entry or a map with no content here.
fn swbf1_side_map(mods: &Path, library: &Path, entry: &str, ai: &str, present: bool) -> Option<PathBuf> {
    let (family, map) = entry_map(entry, ai).filter(|(family, _)| *family == GameFamily::Swbf1)?;
    let root = match bfe_content::mods::map_mod(mods, family, &map, None) {
        Some(record) => record.active_prepared_dir(mods)?,
        None => present.then(|| library.to_path_buf())?,
    };
    Some(root.join("maps").join(map).join("map.json"))
}

/// Validates the prepared content directory and rotation, and computes the opening mission's
/// `bfe-content-sha256-...` digest (`contentHash(workerData.query)`).
/// Verifies that the content directory contains `version.json`, all required maps referenced by
/// `rotation`, and valid mode/bot descriptors, porting `checkContent(data, rotation, ai)`.
/// Mods are looked for in `<data>/mods` ([`check_content_with`]).
pub fn check_content(data: &str, rotation: &[String], ai: &str, gate: bfe_family::Gate) -> Result<CheckedContent, String> {
    check_content_with(data, &Path::new(data).join("mods"), rotation, ai, gate)
}

/// The library a server's `data` names for a rotation starting with a battle of `family`: its
/// root, its 2004 maps and its 2005 content folder.
pub fn library_of(data: &str, family: GameFamily) -> Result<(PathBuf, Vec<String>, PathBuf), String> {
    // The flat 2004 root and its map list stay separate from the 2005 content
    // folder. A 2005-only folder has no 2004 maps, and a standalone 2005 folder
    // already points directly at its prepared content without another
    // `swbf2/.content` appended beneath it.
    match resolve_content_root(data) {
        Ok(resolved) => {
            let swbf2_dir = GameFamily::Swbf2.content_dir(&resolved.root);
            Ok((resolved.root, resolved.maps, swbf2_dir))
        }
        Err(error) if family == GameFamily::Swbf2 => {
            let resolved = resolve_content_root_for(data, GameFamily::Swbf2).map_err(|_| error)?;
            let swbf2_dir = resolved.root.clone();
            let root = resolved
                .root
                .parent()
                .and_then(|p| p.parent())
                .filter(|_| resolved.root.ends_with(Path::new("swbf2").join(".content")))
                .map_or_else(|| resolved.root.clone(), Path::to_path_buf);
            Ok((root, Vec::new(), swbf2_dir))
        }
        Err(error) => Err(error),
    }
}

/// [`check_content`] with the server's mods in `mods`: a map an enabled, prepared mod there
/// offers is present, and a rotation that starts with one is played from that mod's prepared
/// root (`CheckedContent::root`, laid out as the library is; `battle_mod` names the mod).
/// With no mod installed nothing but the absence of `mods/state.json` is looked at.
pub fn check_content_with(data: &str, mods: &Path, rotation: &[String], ai: &str, gate: bfe_family::Gate) -> Result<CheckedContent, String> {
    check_content_held(data, mods, rotation, ai, gate).map(|(checked, _)| checked)
}

/// [`check_content_with`], with the hold on the root the first battle is played from taken as it
/// is composed (none for the library or a mod's prepared root): kept while the battle runs, no
/// trim or prune takes the root away, not even between the check and the battle's start.
pub fn check_content_held(
    data: &str,
    mods: &Path,
    rotation: &[String],
    ai: &str,
    gate: bfe_family::Gate,
) -> Result<(CheckedContent, Option<bfe_content::mods::OverlayHold>), String> {
    // A missing content folder must not hide that a game cannot be played.
    check_families(rotation, gate)?;
    let family = rotation.first().map(|entry| rotation_family(entry)).unwrap_or_default();
    let (root, maps, swbf2_dir) = library_of(data, family)?;
    if rotation.is_empty() {
        return Err("rotation must contain at least one map".to_string());
    }
    let map_set: HashSet<&str> = maps.iter().map(String::as_str).collect();
    let ver = content_version();
    let _ = (ver.common, ver.sides, ver.maps);
    let passes_over = names_swbf2(rotation);
    // A 2005 entry that left its era empty plays, and is reported, with the era it plays.
    let rotation: Vec<String> = rotation.iter().map(|entry| played_entry(data, entry)).collect();
    let mut queries = Vec::with_capacity(rotation.len());
    let mut later_swbf2 = Vec::new();
    for (at, entry) in rotation.iter().enumerate() {
        let query = query_for_rotation(entry, ai)?;
        let map = query
            .trim_start_matches('?')
            .split('&')
            .find_map(|p| p.strip_prefix("map="))
            .unwrap_or("");
        // A 2005 map lives in the 2005 content folder under its bare id.
        // The battle this content starts must be present. A later entry of a
        // rotation that names a 2005 battle may have no content here: the
        // rotation skips it, with a log line, when its turn comes. A 2004-only
        // rotation keeps the released check of every entry.
        let absent = if let Some(bare) = swbf2::bare_map(map).filter(|_| rotation_family(entry) == GameFamily::Swbf2) {
            (!swbf2_dir.join("maps").join(bare).join("map.json").is_file()).then(|| swbf2_dir.clone())
        } else {
            (!map_set.contains(map)).then(|| root.clone())
        };
        let offered = || {
            entry_map(entry, ai).is_some_and(|(family, map)| bfe_content::mods::map_mod(mods, family, &map, None).is_some())
        };
        let present = absent.is_none();
        if let Some(folder) = absent.filter(|_| !offered()) {
            if at == 0 || !passes_over {
                return Err(format!("map {map} is not present in {}", folder.display()));
            }
        } else if at > 0 && rotation_family(entry) == GameFamily::Swbf2 {
            later_swbf2.push(at);
        }
        // A 2004 side the map has no battle for would start a battle with no one in it.
        if let Some(map_json) = swbf1_side_map(mods, &root, entry, ai, present) {
            let side = query.split('&').find_map(|p| p.strip_prefix("side=")).unwrap_or("");
            if let Err(sides) = swbf1_side_plays(&map_json, side) {
                return Err(format!(
                    "rotation entry {entry}: map {map} has no side {side:?} (its sides: {})",
                    sides.join(", ")
                ));
            }
        }
        queries.push(query);
    }
    let first_query = queries[0].clone();
    // A battle on a mod's map or with enabled replacement mods is played from its composed
    // prepared root, laid out as the library.
    let first_entry = entry_map(&rotation[0], ai);
    let battle_mod = first_entry
        .as_ref()
        .and_then(|(family, map)| {
            bfe_content::mods::map_mod(mods, *family, map, None)
                .filter(|record| record.active_prepared_dir(mods).is_some())
                .or_else(|| bfe_content::mods::replacement_overlays(mods, *family, None).pop())
        });
    let library = root.clone();
    let held = first_entry
        .as_ref()
        .map(|(family, map)| bfe_content::mods::battle_content_root_held(mods, &library, *family, map, entry_mission(&rotation[0], ai).as_deref(), None))
        .unwrap_or_else(|| bfe_content::mods::HeldRoot { root, hold: None });
    let root = held.root;
    if family == GameFamily::Swbf2 {
        check_hosted(&swbf2_content(&root, &first_query)?.0, &rotation[0])?;
    }
    if !later_swbf2.is_empty() {
        // Validate later entries with their own mods. Keep these temporary
        // compositions out of the battle cache that holds the first map.
        use bfe_content::mods::{enabled_prepared, measure_battle_root, read_mod_state, MeasureOverlays};
        let active = enabled_prepared(mods, GameFamily::Swbf2, None);
        let options = read_mod_state(mods).unwrap_or_default().default.options;
        let mut measure = None;
        for at in later_swbf2 {
            let dir = if active.is_empty() {
                swbf2_dir.clone()
            } else {
                let (_, map) = entry_map(&rotation[at], ai).ok_or("invalid Battlefront II entry")?;
                let measure = measure.get_or_insert_with(|| MeasureOverlays::new(mods));
                let mission = entry_mission(&rotation[at], ai);
                let (composed, _) = measure_battle_root(measure, mods, &library, GameFamily::Swbf2, &map, mission.as_deref(), &active, &options)?;
                swbf2_content(&composed, &queries[at])?.0
            };
            check_hosted(&dir, &rotation[at])?;
        }
    }
    let battle_mod = battle_mod.as_ref().map(bfe_content::mods::ModRecord::credit);
    let fp = match rotation_family(&rotation[0]) {
        GameFamily::Swbf1 => Some(battle_digest(&root, GameFamily::Swbf1, &first_query)?),
        GameFamily::Swbf2 => None,
    };
    let checked = CheckedContent {
        family,
        root,
        maps,
        rotation,
        queries,
        fingerprint: fp,
        first_query,
        battle_mod,
        library,
    };
    Ok((checked, held.hold))
}

#[cfg(test)]
#[path = "../../bfe-content-admission/tests/common/mission.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;

    // A password is read and written with the config; what a server publishes says only that one is
    // needed (`/info`, the listing, the LAN reply), never the password; a bad one is refused.
    // The mode pages' values reach only the Battlefront II battles of their mode; a 2004 battle's
    // query is the one it always was, and a mode's AI units win over the Global count.
    #[test]
    fn flag_and_score_overrides_are_scoped_to_their_modes() {
        let config = ServerConfig::from_json_value(&json!({"modeRules": {
            "ctfAiUnits": 18, "ctfTimer": 12, "ctfScore": 7, "heroAssaultScore": 80, "xlScore": 470
        }})).unwrap();
        assert_eq!(ServerConfig::from_json_value(&config.to_json_value()).unwrap().mode_rules, config.mode_rules);
        for (mode, suffix) in [("ctf", "&bots=18&time=12&limit=7"), ("1flag", "&bots=18&time=12&limit=7"),
            ("eli", "&limit=80"), ("xl", "&limit=470"), ("ass", "")] {
            let query = format!("?map=swbf2/loom&mode={mode}");
            assert_eq!(with_ai_settings(&query, &config), format!("{query}{suffix}"));
        }
    }

    #[test]
    fn a_battle_gets_its_own_modes_values() {
        let config = ServerConfig::from_json_value(&serde_json::json!({"name": "Modes", "aiUnitsPerTeam": 12, "modeRules": {
            "conquestAiUnits": 20, "conquestTimer": 15, "conquestReinforcements": 150, "assaultScore": 250, "huntTimer": 5, "huntScore": 40
        }})).unwrap();
        assert_eq!(ServerConfig::from_json_value(&config.to_json_value()).unwrap().mode_rules, config.mode_rules);
        let q = |query: &str| with_ai_settings(query, &config);
        assert_eq!(q("?map=nab2&side=rep&ai=enhanced&seed=1"), "?map=nab2&side=rep&ai=enhanced&seed=1&bots=12&reinf=150");
        assert_eq!(q("?map=swbf2/kas2&side=rep&ai=enhanced&seed=1&mode=con"), "?map=swbf2/kas2&side=rep&ai=enhanced&seed=1&mode=con&bots=20&time=15&reinf=150");
        assert_eq!(q("?map=swbf2/spa6&side=rep&ai=enhanced&seed=1&mode=ass"), "?map=swbf2/spa6&side=rep&ai=enhanced&seed=1&mode=ass&bots=12&limit=250");
        assert_eq!(q("?map=swbf2/geo1&side=rep&ai=enhanced&seed=1&mode=hunt"), "?map=swbf2/geo1&side=rep&ai=enhanced&seed=1&mode=hunt&bots=12&time=5&limit=40");
        assert_eq!(q("?map=swbf2/tat2&side=all&ai=enhanced&seed=1&mode=eli"), "?map=swbf2/tat2&side=all&ai=enhanced&seed=1&mode=eli&bots=12");
        // The battle's own count (100 %) writes nothing in either game; a bad value is refused.
        let own = ServerConfig::from_json_value(&serde_json::json!({"modeRules": {"conquestReinforcements": 100}})).unwrap();
        assert_eq!(with_ai_settings("?map=nab2&side=rep&ai=enhanced&seed=1", &own), "?map=nab2&side=rep&ai=enhanced&seed=1");
        assert_eq!(with_ai_settings("?map=swbf2/kas2&mode=con", &own), "?map=swbf2/kas2&mode=con");
        assert!(ServerConfig::from_json_value(&serde_json::json!({"modeRules": {"huntScore": 0}})).is_err());
        assert!(ServerConfig::from_json_value(&serde_json::json!({"modeRules": 3})).is_err());
    }

    // Min Players to Start and Show Player Names: read from config.json with their ranges, kept
    // on save, and absent at the game's start values (0, on), so an unchanged file is unchanged;
    // Show Player Names off is the session flag in the server's reply, absent when on.
    #[test]
    fn controller_slowdown_is_an_explicit_match_setting_for_both_games() {
        let on = ServerConfig::from_json_value(&json!({"padAimAssist": true})).unwrap();
        assert_eq!(on.to_json_value()["padAimAssist"], true);
        assert!(ServerConfig::from_json_value(&json!({"padAimAssist": "yes"})).is_err());
        for query in ["?map=nab2", "?map=swbf2/kas2&mode=con"] {
            assert_eq!(with_ai_settings(query, &on), format!("{query}&padAimAssist=1"));
            assert_eq!(with_ai_settings(query, &ServerConfig::default()), query);
        }
    }

    // Off writes nothing: the file and the battle query are the ones of a server without the
    // rules. On is one key in each, whatever bots the server fields, and a playlist entry's
    // own choice is for its battle only.
    #[test]
    fn gameplay_rules_are_off_unless_set_and_do_not_depend_on_the_bots() {
        for rule in Rule::ALL {
            let key = rule.key();
            for ai in ["classic", "enhanced", "off"] {
                let read = |on: Value| ServerConfig::from_json_value(&json!({"ai": ai, key: on})).unwrap();
                let absent = ServerConfig::from_json_value(&json!({"ai": ai})).unwrap();
                let (off, on) = (read(json!(false)), read(json!(true)));
                assert_eq!(off.to_json_value().to_string(), absent.to_json_value().to_string());
                assert!(absent.to_json_value().get(key).is_none());
                assert!(on.unknown_settings().is_empty());
                assert_eq!(ServerConfig::from_json_value(&on.to_json_value()).unwrap().gameplay_rules, on.gameplay_rules);
                for query in ["?map=nab2&match=1", "?map=swbf2/kas2&mode=con&match=1"] {
                    assert_eq!(with_ai_settings(query, &off), with_ai_settings(query, &absent));
                    assert_eq!(with_ai_settings(query, &on), format!("{query}&{key}=1"));
                }
            }
            let mut config = ServerConfig::from_json_value(&json!({
                key: true, "rotation": ["swbf2/yard:cw:con", "swbf2/yard:cw:con", "swbf1/hill:rep:conquest"],
                "rotationScenarios": {
                    "swbf2/yard:cw:con": [{"id": 1, "gameplayRules": {key: false}}, null],
                    "swbf1/hill:rep:conquest": [{"id": 2, "gameplayRules": {key: true}}]
                }
            })).unwrap();
            for host in [true, false] {
                if !host { config.gameplay_rules.clear(); }
                let mut config = ServerConfig::from_json_value(&config.to_json_value()).unwrap();
                for on in [false, host, true, false] {
                    assert_eq!(with_ai_settings("?map=yard", &config).contains(key), on);
                    config.rotate_to(1);
                }
            }
            // The LAN reply carries the query's first 128 characters: a rule is within them on the
            // longest map name with every other setting on.
            let full = ServerConfig::from_json_value(&json!({key: true, "friendlyFire": false, "spawnWave": 30, "spawnProtection": 10})).unwrap();
            let query = query_for_rotation(&format!("swbf2/{}:gcw:1flag", "m".repeat(32)), "enhanced").unwrap();
            let query = with_ai_settings(&with_friendly_fire(&query, false), &full);
            assert!(gameplay_rules::in_query(&query[..query.len().min(128)]).contains(&rule), "{query}");
            assert!(ServerConfig::from_json_value(&json!({"rotation": ["swbf1/hill:rep:conquest"],
                "rotationScenarios": {"swbf1/hill:rep:conquest": [{"id": 2, "gameplayRules": {"unknownRule": true}}]}})).is_err());
        }
    }

    #[test]
    fn dedicated_fair_play_switches_are_opt_in_and_round_trip() {
        let defaults = ServerConfig::default().to_json_value();
        for name in ["enforceViewLimits", "distancePilot", "manageReplays"] {
            assert!(defaults.get(name).is_none());
            let cfg = ServerConfig::from_json_value(&serde_json::json!({(name): true})).unwrap();
            assert_eq!(cfg.to_json_value()[name], true);
            assert!(cfg.unknown_settings().is_empty());
            assert!(ServerConfig::from_json_value(&serde_json::json!({(name): "true"})).is_err());
        }
    }

    // A misspelt setting is told, not silent: it is kept in the file but named on start.
    #[test]
    fn a_misspelt_setting_is_told() {
        let cfg = ServerConfig::from_json_value(&serde_json::json!({
            "name": "S",
            "spawnProection": 5,
            "recordPlayer": false,
            "friendlyFire": false,
            "modeRules": {"heroPoint": 10, "heroPoints": 12}
        })).unwrap();
        assert!(!cfg.friendly_fire);
        assert_eq!(cfg.mode_rules.hero_points, Some(12));
        let told = cfg.unknown_settings();
        assert_eq!(told.len(), 3, "{told:?}");
        assert!(told.iter().any(|line| line.starts_with("\"spawnProection\" is not a setting")), "{told:?}");
        assert!(told.iter().any(|line| line.starts_with("\"recordPlayer\" is not a setting")), "{told:?}");
        assert!(told.iter().any(|line| line.starts_with("\"modeRules.heroPoint\" is not a setting")), "{told:?}");
        assert_eq!(cfg.to_json_value()["modeRules"]["heroPoint"], serde_json::json!(10));
        assert!(ServerConfig::from_json_value(&serde_json::json!({"name": "S"})).unwrap().unknown_settings().is_empty());
    }

    #[test]
    fn min_players_and_show_names_are_read_kept_and_told() {
        let config = ServerConfig::from_json_value(&json!({"minPlayers": 4, "showNames": false})).unwrap();
        assert_eq!((config.min_players, config.show_names), (4, false));
        let saved = config.to_json_value();
        assert_eq!((saved["minPlayers"].clone(), saved["showNames"].clone()), (json!(4), json!(false)));
        let start = ServerConfig::from_json_value(&json!({})).unwrap();
        assert_eq!((start.min_players, start.show_names), (0, true));
        let saved = start.to_json_value();
        assert!(saved.get("minPlayers").is_none() && saved.get("showNames").is_none());
        for (bad, key) in [(json!({"minPlayers": 65}), "minPlayers"), (json!({"minPlayers": -1}), "minPlayers"), (json!({"showNames": "no"}), "showNames")] {
            let error = ServerConfig::from_json_value(&bad).unwrap_err();
            assert!(error.contains(key), "{error}");
        }
        let names = std::collections::HashMap::new();
        let told = crate::browser_info::browser_info(&config, "?map=nab2&side=rep", 0, &names, 0);
        assert_eq!(serde_json::to_value(&told).unwrap()["showNames"], json!(false));
        let told = crate::browser_info::browser_info(&start, "?map=nab2&side=rep", 0, &names, 0);
        assert!(serde_json::to_value(&told).unwrap().get("showNames").is_none());
    }

    // The bot hold reads and writes back only what a host set: absent, and a server of an older
    // config, is off with the ten-second countdown and the two-minute longest wait, and writes
    // nothing; a mode outside the three, or seconds outside their ranges, is refused by name.
    #[test]
    fn bot_hold_is_read_kept_and_off_by_default() {
        let start = ServerConfig::from_json_value(&json!({})).unwrap();
        assert_eq!((start.bot_hold.as_str(), start.bot_hold_seconds, start.bot_hold_max_seconds), ("off", 10, 120));
        let saved = start.to_json_value();
        assert!(saved.get("botHold").is_none() && saved.get("botHoldSeconds").is_none() && saved.get("botHoldMaxSeconds").is_none());
        for mode in ["firstPlayer", "countdown"] {
            let config = ServerConfig::from_json_value(&json!({"botHold": mode, "botHoldSeconds": 25, "botHoldMaxSeconds": 300})).unwrap();
            assert_eq!((config.bot_hold.as_str(), config.bot_hold_seconds, config.bot_hold_max_seconds), (mode, 25, 300));
            let saved = config.to_json_value();
            assert_eq!((saved["botHold"].clone(), saved["botHoldSeconds"].clone(), saved["botHoldMaxSeconds"].clone()), (json!(mode), json!(25), json!(300)));
            assert!(config.unknown_settings().is_empty());
        }
        // The countdown's own ten seconds and the longest wait's two minutes write nothing.
        let plain = ServerConfig::from_json_value(&json!({"botHold": "countdown"})).unwrap().to_json_value();
        assert_eq!(plain["botHold"], json!("countdown"));
        assert!(plain.get("botHoldSeconds").is_none() && plain.get("botHoldMaxSeconds").is_none());
        for (bad, key) in [(json!({"botHold": "later"}), "botHold"), (json!({"botHold": true}), "botHold"),
            (json!({"botHoldSeconds": 0}), "botHoldSeconds"), (json!({"botHoldSeconds": 61}), "botHoldSeconds"),
            (json!({"botHoldMaxSeconds": 9}), "botHoldMaxSeconds"), (json!({"botHoldMaxSeconds": 3601}), "botHoldMaxSeconds")] {
            let error = ServerConfig::from_json_value(&bad).unwrap_err();
            assert!(error.contains(key), "{error}");
        }
    }

    // The host's Hero page reaches a Battlefront II battle's query (heroes on, and then the award's
    // rule); a 2004 battle's query never carries it; heroes off writes only that.
    #[test]
    fn the_hero_page_reaches_a_2005_battle_only() {
        let on = ServerConfig::from_json_value(&serde_json::json!({"modeRules": {
            "heroes": 1, "heroUnlock": 1, "heroPoints": 10, "heroSeconds": 45, "heroAssign": 2, "heroReturn": 0
        }})).unwrap();
        assert_eq!(ServerConfig::from_json_value(&on.to_json_value()).unwrap().mode_rules, on.mode_rules);
        assert!(on.to_json_value()["modeRules"].get("heroHumansOnly").is_none());
        assert_eq!(with_ai_settings("?map=nab2&side=rep&ai=enhanced&seed=1", &on), "?map=nab2&side=rep&ai=enhanced&seed=1");
        assert_eq!(with_ai_settings("?map=swbf2/kas2&mode=con", &on),
            "?map=swbf2/kas2&mode=con&heroes=1&heroUnlock=1&heroPoints=10&heroSeconds=45&heroAssign=2&heroReturn=0");
        let off = ServerConfig::from_json_value(&serde_json::json!({"modeRules": {"heroes": 0, "heroPoints": 10, "heroHumansOnly": 1}})).unwrap();
        assert_eq!(with_ai_settings("?map=swbf2/kas2&mode=con", &off), "?map=swbf2/kas2&mode=con&heroes=0");
        assert!(ServerConfig::from_json_value(&serde_json::json!({"modeRules": {"heroAssign": 3}})).is_err());
        assert!(ServerConfig::from_json_value(&serde_json::json!({"modeRules": {"heroHumansOnly": 2}})).is_err());
    }

    #[test]
    fn a_password_is_kept_and_only_its_presence_is_published() {
        let locked = ServerConfig::from_json_value(&serde_json::json!({"name": "Locked", "password": "open sesame"})).unwrap();
        assert!(locked.password.as_ref().is_some_and(|p| p.matches("open sesame")));
        assert_eq!(locked.to_json_value()["password"], "open sesame");
        assert_eq!(ServerConfig::from_json_value(&locked.to_json_value()).unwrap().password, locked.password);
        assert!(!format!("{locked:?}").contains("sesame"), "the config's debug text hides it");
        let open = ServerConfig::from_json_value(&serde_json::json!({"name": "Open", "password": ""})).unwrap();
        assert!(open.password.is_none() && open.to_json_value().get("password").is_none());
        assert!(ServerConfig::from_json_value(&serde_json::json!({"password": "x".repeat(65)})).is_err());
        let names = std::collections::HashMap::new();
        let rotation = vec!["swbf1/nab2:rep:conquest".to_string()];
        let info = |config: &ServerConfig| {
            let browser = crate::browser_info::browser_info(config, "?map=nab2&side=rep", 0, &names, 0);
            crate::local_server::build_info_json("id", &config.name, "c", &rotation, 0, 8, "f", "?map=nab2", 18461, &browser)
        };
        let shown = info(&locked);
        assert_eq!(shown["password"], serde_json::json!(true));
        assert!(!shown.to_string().contains("sesame"));
        assert!(info(&open).get("password").is_none(), "a server without one publishes what it always did");
        // The released row reader takes a locked server's entry as any other.
        let row: bfe_online::browser::ServerEntry = serde_json::from_value(shown).unwrap();
        assert_eq!(row.name, "Locked");
    }

    // A hosting client's password arrives in the environment: the server asks for it, says only
    // that one is needed, never writes it to config.json, and names a bad one without printing it.
    #[test]
    fn a_password_from_the_environment_is_used_and_never_saved() {
        let mut cfg = ServerConfig::from_json_value(&serde_json::json!({"name": "Hosted"})).unwrap();
        let bad = cfg.apply_env(|name| (name == PASSWORD_ENV).then(|| "open sesame".to_string()));
        assert!(bad.is_empty());
        assert!(cfg.password.as_ref().is_some_and(|p| p.matches("open sesame")));
        assert!(cfg.to_json_value().get("password").is_none(), "never written back");
        assert!(!cfg.to_json_value().to_string().contains("open sesame") && !format!("{cfg:?}").contains("open sesame"));
        let mut long = ServerConfig::default();
        let bad = long.apply_env(|name| (name == PASSWORD_ENV).then(|| "y".repeat(65)));
        assert!(long.password.is_none() && bad.len() == 1 && !bad[0].contains("yyy"));
    }

    #[test]
    fn the_games_of_a_playlist_are_published_and_the_released_row_reader_ignores_them() {
        let both: Vec<String> = ["swbf1/nab2:rep:conquest", "swbf2/tat2:gcw:eli", "kas2:rep:conquest"].map(String::from).to_vec();
        assert_eq!(rotation_games(&both), ["swbf1", "swbf2"]);
        assert_eq!(rotation_games(&both[1..2]), ["swbf2"]);
        assert_eq!(rotation_games(&both[2..]), ["swbf1"], "an entry with no prefix has always been the 2004 game's");
        let info = crate::local_server::build_info_json(
            "id", "Both games", "c", &both, 1, 8, "f", "?map=nab2", 18461, &crate::browser_info::BrowserInfo::default(),
        );
        assert_eq!(info["games"], serde_json::json!(["swbf1", "swbf2"]));
        // A server of the 2004 game alone writes no `games`: its information is what it always was.
        assert_eq!(published_games(&both[2..]), None);
        assert_eq!(published_games(&both[1..2]), Some(vec!["swbf2"]));
        let only_2004 = crate::local_server::build_info_json(
            "id", "Naboo", "c", &both[..1], 1, 8, "f", "?map=nab2", 18461, &crate::browser_info::BrowserInfo::default(),
        );
        assert!(only_2004.get("games").is_none());
        // The browser's row reader has no `games` field: it takes the entry as it always did.
        let row: bfe_online::browser::ServerEntry = serde_json::from_value(info).unwrap();
        assert_eq!((row.name.as_str(), row.max_players), ("Both games", 8));
    }

    #[test]
    fn external_endpoint_accepts_only_a_public_ipv4_literal_and_nonzero_port() {
        for text in [
            "localhost:31143", "[::1]:31143", "[::ffff:1.1.1.1]:80", "1.1.1.1:0", "1.1.1.1:65536",
            "0.1.2.3:1", "10.0.0.1:1", "100.64.0.1:1", "100.127.255.255:1", "127.23.0.1:1",
            "169.254.10.2:1", "172.31.1.1:1", "192.0.0.1:1", "192.0.2.9:1", "192.88.99.1:1",
            "192.168.1.1:1", "198.18.0.1:1", "198.19.0.1:1", "198.51.100.1:1", "203.0.113.1:1",
            "224.0.0.1:1", "240.0.0.1:1", "255.255.255.255:1",
        ] {
            assert_eq!(parse_external_endpoint(text).unwrap_err(), ENDPOINT_ERROR, "{text}");
        }
        assert_eq!(parse_external_endpoint("1.1.1.1:65535").unwrap().port(), u16::MAX);
        for key in ["externalEndpoint", "password", "bind", "relayPolicy"] {
            let error = ServerConfig::from_json_value(&json!({(key): ["private-value"]})).unwrap_err();
            assert!(error.contains(key) && !error.contains("private-value"));
        }
    }

    #[test]
    fn external_rejects_stale_settings_and_bad_overrides_before_content_loading() {
        let config = ServerConfig::from_json_value(&json!({
            "relayPolicy":"external", "externalEndpoint":"1.1.1.1:31143",
            "bind":"127.0.0.1", "discovery":false
        })).unwrap();
        config.check_external().unwrap();
        for policy in ["auto", "never", "always"] {
            let mut stale = config.clone();
            stale.relay_policy = policy.into();
            assert!(stale.check_external().unwrap_err().contains("externalEndpoint"));
        }
        for (name, value) in [
            ("BFE_RELAY_POLICY", "auto"), ("BFE_RELAY_POLICY", "always"),
            ("BFE_RELAY_POLICY", "private-value"), ("BFE_GAME_PORT", "private-value"),
            ("BFE_ACCEPT_ONLINE", "private-value"), ("BFE_BIND", "0.0.0.0"), (PASSWORD_ENV, ""),
        ] {
            let mut cfg = config.clone();
            let warnings = cfg.apply_env(|k| (k == name).then(|| value.into()));
            let error = cfg.check_external().unwrap_err();
            assert!(!warnings.join(" ").contains("private-value") && !error.contains("private-value"));
            assert_eq!(cfg.check().unwrap_err(), error);
        }
        let mut cfg = config;
        cfg.local_moderation.blocked_networks.push(crate::local_moderation::Block {
            address: "10.0.0.0".parse().unwrap(), prefix: 8, expires: u32::MAX,
        });
        assert!(cfg.check_external().unwrap_err().contains("blockedNetworks"));
        cfg.local_moderation.blocked_networks[0].expires = 1;
        cfg.check_external().unwrap();
    }

    #[test]
    fn environment_overrides_config_values() {
        let mut cfg = ServerConfig { data: "/old".into(), game_port: Some(1), ..Default::default() };
        let env = |name: &str| {
            match name {
                "BFE_DATA_DIR" => Some("/new"),
                "BFE_GAME_PORT" => Some("19000"),
                "BFE_DISCOVERY_PORT" => Some("nope"),
                "BFE_ACCEPT_ONLINE" => Some("1"),
                "BFE_RELAY_POLICY" => Some("never"),
                _ => None,
            }
            .map(str::to_string)
        };
        let bad = cfg.apply_env(env);
        assert_eq!(cfg.data, "/new");
        assert_eq!(cfg.game_port, Some(19000));
        assert_eq!(cfg.discovery_port, 18452);
        assert!(cfg.online_notice_accepted);
        assert_eq!(cfg.relay_policy, "never");
        assert_eq!(bad, vec!["BFE_DISCOVERY_PORT=nope".to_string()]);
    }

    #[test]
    fn broken_config_file_is_an_error_and_missing_is_defaults() {
        let dir = std::env::temp_dir().join(format!("bfe-config-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(ServerConfig::load_checked(&dir).is_ok());
        fs::write(config_path_in(&dir), "{\"data\": ").unwrap();
        assert!(ServerConfig::load_checked(&dir).unwrap_err().contains("not valid JSON"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_content_root_reads_flat_swbf1_and_nested_swbf2_without_moving() {
        let dir = std::env::temp_dir().join(format!(
            "bfe-server-layout-families-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("maps/qq7")).unwrap();
        fs::write(dir.join("maps/qq7/map.json"), b"{}").unwrap();
        fs::create_dir_all(dir.join("common")).unwrap();
        fs::write(dir.join("common/common.json"), b"{}").unwrap();

        let bf2_dir = family_dir(&dir, GameFamily::Swbf2);
        fs::create_dir_all(bf2_dir.join("maps/zz1")).unwrap();
        fs::write(bf2_dir.join("maps/zz1/map.json"), b"{}").unwrap();

        let resolved1 = resolve_content_root(&dir.to_string_lossy()).unwrap();
        assert_eq!(resolved1.root, dir);
        assert_eq!(resolved1.maps, vec!["qq7".to_string()]);
        assert!(!dir.join("swbf1").exists());

        let resolved2 = resolve_content_root_for(&dir.to_string_lossy(), GameFamily::Swbf2).unwrap();
        assert_eq!(resolved2.root, bf2_dir);
        assert_eq!(resolved2.maps, vec!["zz1".to_string()]);
        // Passing the already-resolved family root to DirFiles::from_resolved_root reads once without double-nesting.
        use bfe_content::files::Files as _;
        let bf2_files = DirFiles::from_resolved_root(&resolved2.root, GameFamily::Swbf2);
        assert_eq!(
            bf2_files.read("maps/zz1/map.json").as_deref(),
            Some(&b"{}"[..])
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_content_root_reads_read_only_2004_folder() {
        use std::os::unix::fs::PermissionsExt;
        if fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(str::to_string))
            .is_some_and(|line| line.split_whitespace().nth(2) == Some("0"))
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "bfe-server-layout-ro-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("maps/qq7")).unwrap();
        fs::write(dir.join("maps/qq7/map.json"), b"{}").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();

        let resolved = resolve_content_root(&dir.to_string_lossy()).unwrap();
        assert_eq!(resolved.root, dir);
        assert_eq!(resolved.maps, vec!["qq7".to_string()]);

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unusable_values_are_errors_naming_the_key() {
        for (bad, key) in [
            (json!({"ai": "Enhanced"}), "\"ai\""),
            (json!({"ai": "enahnced"}), "\"ai\""),
            (json!({"ai": false}), "\"ai\""),
            (json!({"gamePort": 0}), "gamePort"),
            (json!({"gamePort": 70000}), "gamePort"),
            (json!({"gamePort": "18451"}), "gamePort"),
            (json!({"discoveryPort": 0}), "discoveryPort"),
            (json!({"maxPlayers": 1.9}), "maxPlayers"),
            (json!({"maxPlayers": 0}), "maxPlayers"),
            (json!({"stateBytesPerSecond": 0}), "stateBytesPerSecond"),
            (json!({"stateBytesPerSecond": 100}), "stateBytesPerSecond"),
            (json!({"stateBytesPerSecond": 20_000_000}), "stateBytesPerSecond"),
            (json!({"rotation": ["swbf1/nab2:rep:conquest", 3]}), "rotation"),
            (json!({"friendlyFire": "no"}), "friendlyFire"),
            (json!({"spawnProtection": 11}), "spawnProtection"),
            (json!({"spawnProtection": -1}), "spawnProtection"),
            (json!({"relayPolicy": "sometimes"}), "relayPolicy"),
        ] {
            let err = ServerConfig::from_json_value(&bad).unwrap_err();
            assert!(err.contains(key), "{bad}: {err}");
        }
        // Whole numbers written as floats and nulls are fine.
        let ok = ServerConfig::from_json_value(&json!({"maxPlayers": 64.0, "bind": null, "gamePort": 18451})).unwrap();
        assert_eq!((ok.max_players, ok.bind, ok.game_port), (Some(64), None, Some(18451)));
    }

    // Spawn protection: off by default and then written nowhere (config.json and the battle
    // query as before); set, it is kept in config.json and the battle query carries its seconds.
    #[test]
    fn spawn_protection_is_kept_and_reaches_the_battle_query_only_when_set() {
        let plain = ServerConfig::from_json_value(&json!({})).unwrap();
        assert_eq!(plain.spawn_protection, 0);
        assert!(plain.to_json_value().get("spawnProtection").is_none());
        let query = "?map=nab2&side=rep&ai=classic&seed=1";
        assert_eq!(with_ai_settings(query, &plain), query);
        let set = ServerConfig::from_json_value(&json!({"spawnProtection": 5})).unwrap();
        assert_eq!(set.spawn_protection, 5);
        assert_eq!(set.to_json_value()["spawnProtection"], 5);
        assert_eq!(with_ai_settings(query, &set), format!("{query}&sp=5"));
    }

    // The spawn wave: the game's 15 is written nowhere; other seconds are kept and reach a
    // Battlefront II battle's query only (a 2004 battle has no wave); out of range is refused.
    #[test]
    fn the_spawn_wave_reaches_only_a_2005_battles_query() {
        let plain = ServerConfig::from_json_value(&json!({})).unwrap();
        assert_eq!(plain.spawn_wave, 15);
        assert!(plain.to_json_value().get("spawnWave").is_none());
        let two = "?map=swbf2/tat2&side=all&era=gcw&mode=con&ai=classic&seed=1";
        let one = "?map=nab2&side=rep&ai=classic&seed=1";
        assert!(!with_ai_settings(two, &plain).contains("wave="));
        for seconds in [0, 5, 30] {
            let set = ServerConfig::from_json_value(&json!({"spawnWave": seconds})).unwrap();
            assert_eq!(set.to_json_value()["spawnWave"], seconds);
            assert!(with_ai_settings(two, &set).contains(&format!("&wave={seconds}")));
            assert!(!with_ai_settings(one, &set).contains("wave="));
        }
        assert!(ServerConfig::from_json_value(&json!({"spawnWave": 31})).unwrap_err().contains("spawnWave"));
    }

    #[test]
    fn a_config_file_with_an_unusable_value_does_not_load() {
        let dir = std::env::temp_dir().join(format!("bfe-config-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(config_path_in(&dir), "{\"ai\": \"Enhanced\"}").unwrap();
        let err = ServerConfig::load_checked(&dir).unwrap_err();
        assert!(err.contains("config.json") && err.contains("\"ai\""), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_budget_outside_its_bounds_is_an_error() {
        assert_eq!(check_state_budget(None), Ok(DEFAULT_STATE_BYTES_PER_SECOND));
        assert_eq!(check_state_budget(Some(MIN_STATE_BYTES_PER_SECOND)), Ok(MIN_STATE_BYTES_PER_SECOND));
        for bad in [0, MIN_STATE_BYTES_PER_SECOND - 1, MAX_STATE_BYTES_PER_SECOND + 1] {
            assert!(check_state_budget(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn unusable_environment_values_are_reported() {
        let mut cfg = ServerConfig { online_notice_accepted: true, ..Default::default() };
        let env = |name: &str| {
            match name {
                "BFE_ACCEPT_ONLINE" => Some("yes"),
                "BFE_RELAY_POLICY" => Some(" never "),
                _ => None,
            }
            .map(str::to_string)
        };
        let bad = cfg.apply_env(env);
        assert!(cfg.online_notice_accepted, "unchanged by an unusable value");
        assert_eq!(cfg.relay_policy, "never");
        assert_eq!(bad, vec!["BFE_ACCEPT_ONLINE=yes".to_string()]);
    }

    #[test]
    fn new_configs_field_enhanced_bots_and_old_ones_keep_theirs() {
        // A new server: Enhanced, written out, read back the same.
        let fresh = ServerConfig::default();
        assert_eq!(fresh.ai, "enhanced");
        assert_eq!(ServerConfig::from_json_value(&fresh.to_json_value()).unwrap().ai, "enhanced");
        // A config.json from before: Classic was its unwritten default.
        assert_eq!(ServerConfig::from_json_value(&json!({"name": "Old"})).unwrap().ai, "classic");
        for mode in ["enhanced", "classic", "off"] {
            assert_eq!(ServerConfig::from_json_value(&json!({"ai": mode})).unwrap().ai, mode);
            let query = query_for_rotation("swbf1/nab2:rep:conquest", mode).unwrap();
            assert!(query.contains(&format!("&ai={mode}&")), "{query}");
        }
    }

    #[test]
    fn a_mods_multiplayer_era_survives_the_server_rotation() {
        let query = query_for_rotation("swbf2/loom:m:con", "classic").unwrap();
        assert_eq!(
            swbf2::content_query(&query, "loom").as_deref(),
            Some("?map=loom&side=rep&ai=classic&seed=1&era=m&mode=con")
        );
        assert_eq!(
            query_for_rotation("swbf2/loom:cw:con", "classic").unwrap(),
            "?map=swbf2/loom&side=rep&ai=classic&seed=1&mode=con"
        );
    }

    // Released outputs of the rotation query builder and the menu check for
    // 2004 entries, including entries whose side field carries query text and
    // entries that spell a family other than with the literal `swbf2/` prefix.
    #[test]
    fn a_2004_rotation_entry_keeps_the_released_query_and_menu_answer() {
        for (entry, query, menu) in [
            ("swbf1/nab2:rep:conquest", "?map=nab2&side=rep&ai=enhanced&seed=1", true),
            ("swbf1/nab2:cw:conquest", "?map=nab2&side=cw&ai=enhanced&seed=1", true),
            ("swbf1/nab2:rep:duel", "?map=nab2&side=rep&ai=enhanced&seed=1", true),
            ("swbf1/end1:ewk:conquest", "?map=end1&side=ewk&ai=enhanced&seed=1", true),
            ("swbf1/nab2/cis", "?map=nab2&side=all&ai=enhanced&seed=1", false),
            ("swbf1/hot1/XYZ", "?map=hot1&side=all&ai=enhanced&seed=1", false),
            ("swbf1/nab2:cis:conquest:backup", "?map=nab2&side=cis&ai=enhanced&seed=1", false),
            ("swbf1/nab2:imp&side=rep:duel", "?map=nab2&side=imp&side=rep&ai=enhanced&seed=1", false),
            ("swbf1/tat2:all&family=swbf2:duel", "?map=tat2&side=all&family=swbf2&ai=enhanced&seed=1", false),
            ("swbf1/nab2:r%65p:conquest", "?map=nab2&side=r%65p&ai=enhanced&seed=1", false),
            ("SWBF1/NAB2:REP:CONQUEST", "?map=SWBF1/NAB2&side=REP&ai=enhanced&seed=1", false),
            ("SWBF2/kam9:gcw:hunt", "?map=SWBF2/kam9&side=gcw&ai=enhanced&seed=1", false),
            (" swbf2/kam9:rep:hunt", "?map= swbf2/kam9&side=rep&ai=enhanced&seed=1", false),
        ] {
            assert_eq!(rotation_family(entry), GameFamily::Swbf1, "{entry}");
            assert_eq!(query_for_rotation(entry, "enhanced").as_deref(), Ok(query), "{entry}");
            assert_eq!(valid_playlist_entry(entry), menu, "{entry}");
        }
        // The menu trims an edited entry before it checks it.
        assert!(valid_playlist_entry(" swbf2/kam9:gcw:hunt".trim()));
    }

    #[test]
    fn all_present_rotation_entries_must_be_online_and_ready() {
        let root = std::env::temp_dir().join(format!("bfe-later-hosted-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let game = family_dir(&root, GameFamily::Swbf2);
        fixture::write(&game, "loom", "cw", "spin", "loomc_spin");
        fixture::write(&game, "loom", "k", "xl", "loomk_xl");
        fs::write(game.join(bfe_content::layout::SWBF2_MARKER_FILE), bfe_content::layout::SWBF2_MARKER_BODY).unwrap();
        let rotation = ["swbf2/loom:cw:spin".to_string(), "swbf2/loom:k:xl".to_string()];
        let check = || check_content(&root.to_string_lossy(), &rotation, "off", OPEN);
        let catalog = |online| {
            fs::write(game.join("missions.json"), json!({"missions": [
                {"id": rotation[0], "map": "loom", "era": "cw", "mode": "spin",
                 "script": "loomc_spin", "prepared": true, "online": true},
                {"id": rotation[1], "map": "loom", "era": "k", "mode": "xl",
                 "script": "loomk_xl", "prepared": true, "online": online}
            ]}).to_string()).unwrap();
        };
        catalog(false);
        assert!(check().unwrap_err().contains("swbf2/loom:k:xl is not listed for multiplayer"));
        catalog(true);
        check().unwrap();
        fs::remove_file(game.join("maps/loom/scripts/k-xl.json")).unwrap();
        assert!(check().unwrap_err().contains("missing mission manifest"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_server_chooses_from_its_library_and_keeps_a_saved_playlist() {
        let dir = std::env::temp_dir().join(format!("bfe-default-playlist-{}", std::process::id()));
        let game = dir.join("swbf2/.content");
        let state = dir.join("server");
        fs::create_dir_all(game.join("maps/loom")).unwrap();
        fs::write(game.join("maps/loom/map.json"), b"{}").unwrap();
        fs::create_dir_all(&state).unwrap();
        let id = "swbf2/loom:cw:spin";
        fixture::write(&game, "loom", "cw", "spin", "loomc_spin");
        fs::write(game.join("missions.json"), serde_json::json!({"missions": [
            {"id": id, "prepared": true, "map": "loom", "era": "cw", "mode": "spin",
             "script": "loomc_spin", "online": true, "plays": false, "drawn": false}
        ]}).to_string()).unwrap();
        let data = dir.to_string_lossy().into_owned();
        assert_eq!(library_rotation(&data), [id]);
        assert_eq!(ServerConfig::load_for_data(&state, Some(data.clone())).unwrap().rotation, [id]);
        fs::write(config_path_in(&state), serde_json::json!({"data": data}).to_string()).unwrap();
        assert_eq!(ServerConfig::load_checked(&state).unwrap().rotation, [id]);
        fs::write(config_path_in(&state), serde_json::json!({"rotation": default_rotation()}).to_string()).unwrap();
        assert_eq!(ServerConfig::load_for_data(&state, Some(data.clone())).unwrap().rotation, default_rotation());
        fs::remove_file(game.join("missions.json")).unwrap();
        assert_eq!(library_rotation(&data), [id]);
        fs::create_dir_all(dir.join("maps/nab2")).unwrap();
        fs::write(dir.join("maps/nab2/map.json"), b"{}").unwrap();
        assert_eq!(library_rotation(&data), default_rotation());
        fs::remove_dir_all(dir).unwrap();
    }

    // A 2005 entry spelled `conquest`, as the 2004 entries are, plays the map's Conquest mission
    // (the 2005 game names it `con`): the battle then has its mission, so a joining player is
    // offered his team, class and post. Content with a mission named `conquest`, or with no
    // Conquest mission for that era, plays the entry as written.
    #[test]
    fn a_2005_entry_spelled_conquest_plays_the_maps_conquest_mission() {
        let dir = std::env::temp_dir().join(format!("bfe-config-conquest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let standalone = dir.join("standalone-bf2");
        for (map, missions) in [("tat2", &["cw-con.json", "gcw-con.json", "gcw-eli.json"]), ("end1", &["gcw-conquest.json", "gcw-con.json", "gcw-hunt.json"])] {
            let scripts = standalone.join("maps").join(map).join("scripts");
            fs::create_dir_all(&scripts).unwrap();
            fs::write(standalone.join("maps").join(map).join("map.json"), b"{}").unwrap();
            for mission in missions {
                fs::write(scripts.join(mission), b"{}").unwrap();
            }
        }
        fs::write(standalone.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();
        let data = standalone.to_string_lossy().into_owned();
        assert_eq!(played_entry(&data, "swbf2/tat2:cw:conquest"), "swbf2/tat2:cw:con");
        assert_eq!(played_entry(&data, "swbf2/tat2:gcw:conquest"), "swbf2/tat2:gcw:con");
        assert_eq!(played_entry(&data, "swbf2/tat2:cw:con"), "swbf2/tat2:cw:con");
        assert_eq!(played_entry(&data, "swbf2/end1:gcw:conquest"), "swbf2/end1:gcw:conquest", "a mission of that name is played");
        assert_eq!(played_entry(&data, "swbf2/end1:cw:conquest"), "swbf2/end1:cw:conquest", "no Conquest mission in that era");
        assert_eq!(played_entry(&data, "swbf2/kam9:cw:conquest"), "swbf2/kam9:cw:conquest", "no such map here");
        assert_eq!(played_entry(&data, "swbf1/tat2:rep:conquest"), "swbf1/tat2:rep:conquest");
        fixture::write(&standalone, "tat2", "cw", "con", "tat2c_con");
        let checked = check_content(&data, &["swbf2/tat2:cw:conquest".to_string()], "off", OPEN).unwrap();
        assert_eq!(checked.rotation, ["swbf2/tat2:cw:con"]);
        assert_eq!(checked.first_query, "?map=swbf2/tat2&side=rep&ai=off&seed=1&mode=con");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_2005_entry_uses_the_shared_grammar_and_a_qualified_map() {
        assert_eq!(rotation_family("swbf2/kam9:gcw:hunt"), GameFamily::Swbf2);
        assert_eq!(
            query_for_rotation("swbf2/kam9:gcw:hunt", "enhanced").as_deref(),
            Ok("?map=swbf2/kam9&side=all&ai=enhanced&seed=1&mode=hunt")
        );
        assert_eq!(
            query_for_rotation("swbf2/kam9::conquest", "classic").as_deref(),
            Ok("?map=swbf2/kam9&side=rep&ai=classic&seed=1")
        );
        for bad in ["swbf2/kam9:rep:hunt", "swbf2/kam9:gcw", "swbf2/Kam9:gcw:hunt", "swbf2/kam9:gcw:hu-nt"] {
            assert_eq!(query_for_rotation(bad, "enhanced"), Err(format!("invalid rotation entry: {bad}")));
            assert!(!valid_playlist_entry(bad), "{bad}");
        }
        assert!(valid_playlist_entry("swbf2/kam9::hunt"));
    }

    #[test]
    fn the_family_check_comes_first_and_keeps_the_released_order_for_2004() {
        use bfe_family::{Availability, GameFamily, Gate};
        struct Only2004;
        impl Availability for Only2004 {
            fn plays(&self, family: GameFamily) -> bool { family == GameFamily::Swbf1 }
            fn name(&self) -> &'static str { "the 2004 game only" }
        }
        let only_2004 = Gate::new(&Only2004);
        let unavailable = "Battlefront II (2005) is not available in this build".to_string();
        // A missing content folder does not hide a gate's refusal; the build's
        // own gate plays both games and goes on to the content.
        for data in ["", "/nonexistent/content", " "] {
            let rotation = ["swbf1/nab2:rep:conquest".to_string(), "swbf2/kam9:gcw:hunt".to_string()];
            assert_eq!(check_content(data, &rotation, "enhanced", only_2004).err(), Some(unavailable.clone()));
            assert_eq!(check_families(&rotation, only_2004), Err(unavailable.clone()));
            assert_eq!(check_families(&rotation, Gate::BUILT), Ok(()));
            assert_eq!(check_families(&rotation, ServerConfig::default().gate), Ok(()));
            assert!(check_content(data, &rotation, "enhanced", Gate::BUILT).err().is_some_and(|e| e != unavailable));
        }
        // A 2004 rotation reports what the released server reported, in its order.
        assert_eq!(check_content("", &[], "enhanced", Gate::BUILT).err().as_deref(), Some("missing content path"));
        assert_eq!(check_content("", &["swbf1/nab2:rep:conquest".to_string()], "enhanced", Gate::BUILT).err().as_deref(), Some("missing content path"));
        assert_eq!(check_families(&["SWBF2/kam9:gcw:hunt".to_string()], Gate::BUILT), Ok(()));
    }

    struct OpenGate;
    impl bfe_family::Availability for OpenGate {
        fn plays(&self, _: GameFamily) -> bool { true }
        fn name(&self) -> &'static str { "test-open" }
    }
    const OPEN: bfe_family::Gate = bfe_family::Gate::new(&OpenGate);

    #[test]
    fn a_2004_side_its_map_has_no_battle_for_is_refused_with_the_sides_it_has() {
        let dir = std::env::temp_dir().join(format!("bfe-config-sides-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let map = dir.join("map.json");
        fs::write(&map, json!({"missions": {
            "nab2a": {"mission": {"sides": ["all", "imp"]}}, "nab2c": {"mission": {"sides": ["rep", "cis"]}}, "nab2h": {"mission": {"sides": ["gar", "cis"]}}
        }}).to_string()).unwrap();
        for side in ["rep", "imp", "gar"] {
            assert_eq!(swbf1_side_plays(&map, side), Ok(()), "{side}");
        }
        assert_eq!(swbf1_side_plays(&map, "cw"), Err(vec!["all".into(), "imp".into(), "rep".into(), "cis".into(), "gar".into()]));
        // A file that cannot be read or lists no sides decides nothing.
        assert_eq!(swbf1_side_plays(&dir.join("absent.json"), "cw"), Ok(()));
        fs::write(&map, b"{}").unwrap();
        assert_eq!(swbf1_side_plays(&map, "cw"), Ok(()));
        let _ = fs::remove_dir_all(&dir);
    }

    // A mod's map is judged by the mod's own map.json.
    #[test]
    fn a_2004_side_is_judged_by_the_map_its_battle_plays() {
        use bfe_content::mods::{ModKind, ModMission, ModRecord, ModState, MOD_RECORD_FILE, MOD_RECORD_SCHEMA, MOD_STATE_FILE};
        let dir = std::env::temp_dir().join(format!("bfe-config-side-mod-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (library, mods) = (dir.join("data"), dir.join("mods"));
        let entry = "swbf1/nab2:cw:conquest";
        // No mods: the library's map when it is there, nothing when it is not, never a 2005 entry.
        assert_eq!(swbf1_side_map(&mods, &library, entry, "off", true), Some(library.join("maps/nab2/map.json")));
        assert_eq!(swbf1_side_map(&mods, &library, entry, "off", false), None);
        assert_eq!(swbf1_side_map(&mods, &library, "swbf2/nab2:cw:con", "off", true), None);
        let mission = ModMission {
            id: entry.into(), map: "nab2".into(), map_name: "Naboo".into(), era: "cw".into(), era_name: String::new(),
            map_color: None,
            map_name_key: None, mode_description: None, missing: Vec::new(),
            mode: "conquest".into(), mode_name: String::new(), script: "nab2c".into(), singleplayer: true, online: true,
        };
        let record = ModRecord {
            schema: MOD_RECORD_SCHEMA, id: "naboo-sides".into(), name: "Naboo Sides".into(), version: "1.0".into(),
            authors: vec!["Invented Author".into()], game: GameFamily::Swbf1, kinds: vec![ModKind::Map],
            source_url: None, page_url: None, archive_sha256: Some("a".repeat(64)), archive_bytes: 1024.0, licence: None,
            description: String::new(), addon_dirs: Vec::new(), data_roots: vec![".".into()], missions: vec![mission],
            replaces: Vec::new(), problems: Vec::new(), requires: Vec::new(), provides: Vec::new(), prepared_hash: Some("b".repeat(64)), content_sha256: None,
            prepared_generation: Some(3), prepared_bytes: 64.0, prepared_stale: false, kept_prepared: None, local_picture: None, installed_at: None,
            options: Vec::new(), parts: Vec::new(), package_parts: Vec::new(), package_version: None,
        };
        let prepared = mods.join("naboo-sides/prepared/3");
        fs::create_dir_all(prepared.join("maps/nab2")).unwrap();
        fs::write(mods.join("naboo-sides").join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["naboo-sides".into()];
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        // Served by the mod, present in the library or not: the mod's own copy.
        for present in [true, false] {
            assert_eq!(swbf1_side_map(&mods, &library, entry, "off", present), Some(prepared.join("maps/nab2/map.json")));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_content_does_not_leak_2005_maps_into_2004_map_list() {
        let dir = std::env::temp_dir().join(format!("bfe-config-2005-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let bf2 = family_dir(&dir, GameFamily::Swbf2);
        fs::create_dir_all(bf2.join("maps/tat2")).unwrap();
        fixture::write(&bf2, "tat2", "gcw", "eli", "tat2g_eli");
        fs::write(bf2.join(bfe_content::layout::SWBF2_MARKER_FILE), bfe_content::layout::SWBF2_MARKER_BODY).unwrap();

        let data = dir.to_string_lossy().into_owned();
        let rotation = vec!["swbf2/tat2:gcw:eli".to_string(), "swbf1/tat2:all:conquest".to_string()];
        let checked = check_content(&data, &rotation, "off", OPEN).unwrap();
        assert_eq!(checked.family, GameFamily::Swbf2);
        assert!(checked.maps.is_empty(), "2005 maps leaked into 2004 map list: {:?}", checked.maps);
        assert!(entry_has_content(&data, "swbf2/tat2:gcw:eli", "off"));
        assert!(!entry_has_content(&data, "swbf1/tat2:all:conquest", "off"));

        let _ = fs::remove_dir_all(&dir);
    }

    // A hand-written 2005 entry that left its era empty is played, checked and listed with the
    // era whose mission of its mode the content holds, cw first, so an entry that played before
    // plays the same; the saved playlist keeps it as written.
    #[test]
    fn an_entry_without_an_era_plays_the_era_that_has_its_mode() {
        let dir = std::env::temp_dir().join(format!("bfe-config-empty-era-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let standalone = dir.join("standalone-bf2");
        let scripts = standalone.join("maps/tat2/scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(standalone.join("maps/tat2/map.json"), b"{}").unwrap();
        fs::write(standalone.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();
        for script in ["cw-con.json", "gcw-con.json", "gcw-eli.json"] {
            fs::write(scripts.join(script), b"{}").unwrap();
        }
        let data = standalone.to_string_lossy().into_owned();
        assert_eq!(played_entry(&data, "swbf2/tat2::eli"), "swbf2/tat2:gcw:eli");
        assert_eq!(played_entry(&data, "swbf2/tat2::con"), "swbf2/tat2:cw:con");
        assert_eq!(played_entry(&data, "swbf2/tat2::conquest"), "swbf2/tat2:cw:con");
        assert_eq!(played_entry(&data, "swbf2/tat2::hunt"), "swbf2/tat2:cw:hunt", "no mission: its side's era, as before");
        for entry in ["swbf2/tat2:cw:eli", "swbf1/nab2:rep:conquest", "swbf2/kam9"] {
            assert_eq!(played_entry(&data, entry), entry);
        }
        fixture::write(&standalone, "tat2", "gcw", "eli", "tat2g_eli");
        let checked = check_content(&data, &["swbf2/tat2::eli".to_string()], "off", OPEN).unwrap();
        assert_eq!(checked.rotation, ["swbf2/tat2:gcw:eli"]);
        assert_eq!(checked.first_query, "?map=swbf2/tat2&side=all&ai=off&seed=1&mode=eli");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_content_accepts_standalone_2005_folder_without_double_nesting() {
        let dir = std::env::temp_dir().join(format!("bfe-config-standalone-2005-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let standalone = dir.join("standalone-bf2");
        fs::create_dir_all(standalone.join("maps/tat2")).unwrap();
        fixture::write(&standalone, "tat2", "gcw", "eli", "tat2g_eli");
        fs::write(standalone.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();

        let data = standalone.to_string_lossy().into_owned();
        let rotation = vec!["swbf2/tat2:gcw:eli".to_string()];
        let checked = check_content(&data, &rotation, "off", OPEN).unwrap();
        assert_eq!(checked.family, GameFamily::Swbf2);
        assert!(checked.maps.is_empty(), "standalone 2005 folder must not populate 2004 maps: {:?}", checked.maps);
        let (folder, query) = swbf2_content(&checked.root, &checked.first_query).unwrap();
        assert_eq!(folder, standalone);
        assert_eq!(query, "?map=tat2&side=all&ai=off&seed=1&mode=eli&era=gcw");
        assert!(entry_has_content(&data, "swbf2/tat2:gcw:eli", "off"));
        assert!(!entry_has_content(&data, "swbf1/tat2:all:conquest", "off"));

        // Pointing directly at a nested swbf2/.content folder also avoids double nesting.
        let nested_parent = dir.join("nested");
        let nested_bf2 = family_dir(&nested_parent, GameFamily::Swbf2);
        fs::create_dir_all(nested_bf2.join("maps/tat2")).unwrap();
        fixture::write(&nested_bf2, "tat2", "gcw", "eli", "tat2g_eli");
        fs::write(nested_bf2.join(bfe_content::layout::SWBF2_MARKER_FILE), bfe_content::layout::SWBF2_MARKER_BODY).unwrap();
        let nested_checked = check_content(&nested_bf2.to_string_lossy(), &rotation, "off", OPEN).unwrap();
        assert!(nested_checked.maps.is_empty());
        assert_eq!(swbf2_content(&nested_checked.root, &nested_checked.first_query).unwrap().0, nested_bf2);

        // A 2004-only folder with a map of the same bare id must never be read as 2005.
        let flat_2004 = dir.join("flat-2004");
        fs::create_dir_all(flat_2004.join("maps/tat2")).unwrap();
        fs::write(flat_2004.join("maps/tat2/map.json"), b"{}").unwrap();
        assert!(check_content(&flat_2004.to_string_lossy(), &rotation, "off", OPEN).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    // A mod that remade a map of the game for its own missions leaves the game's missions there on
    // the game's map: a server plays both in one rotation, whichever comes first.
    #[test]
    fn a_rotation_plays_the_games_and_a_mods_missions_of_a_remade_map() {
        use bfe_content::mods::{ModState, MOD_RECORD_FILE, MOD_STATE_FILE};
        let dir = std::env::temp_dir().join(format!("bfe-config-remade-map-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let bf2 = family_dir(&data, GameFamily::Swbf2);
        fs::create_dir_all(bf2.join("maps/tat2")).unwrap();
        fixture::write(&bf2, "tat2", "gcw", "eli", "tat2g_eli");
        fs::write(bf2.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();
        let mods = dir.join("mods");
        let prepared = mods.join("remade/prepared/2/swbf2/.content");
        fs::create_dir_all(prepared.join("maps/tat2")).unwrap();
        fs::write(prepared.join("maps/tat2/map.json"), br#"{"world":"remade"}"#).unwrap();
        fixture::write(&prepared, "tat2", "k", "con", "tat2k_con");
        let record = json!({"id": "remade", "name": "Invented", "game": "swbf2", "preparedHash": "b".repeat(64), "preparedGeneration": 2,
            "replaces": [{"kind": "side", "target": "side/aaa.lvl"}],
            "missions": [{"id": "swbf2/tat2:k:con", "map": "tat2", "mapName": "Invented", "era": "k", "mode": "con", "script": "tat2k_con", "online": true}]});
        fs::write(mods.join("remade").join(MOD_RECORD_FILE), record.to_string()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["remade".into()];
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let data = data.to_string_lossy().into_owned();
        let (game, own) = ("swbf2/tat2:gcw:eli".to_string(), "swbf2/tat2:k:con".to_string());
        for (first, later, world) in [(&game, &own, Value::Null), (&own, &game, json!("remade"))] {
            let checked = check_content_with(&data, &mods, &[first.clone(), later.clone()], "off", OPEN).unwrap();
            let map = |root: &Path| -> Value { serde_json::from_slice(&fs::read(family_dir(root, GameFamily::Swbf2).join("maps/tat2/map.json")).unwrap()).unwrap() };
            assert_eq!(map(&checked.root)["world"], world, "{first}");
            assert_eq!(entry_root(&mods, &checked.library, first, "off"), checked.root);
            assert_ne!(map(&entry_root(&mods, &checked.library, later, "off"))["world"], world, "{later}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // A server lists the mods it plays in its own load order (a player composes its copies in
    // that order, so a file two of them replace is the same one), with its choices of their
    // server-chosen options; a mod whose map is off the rotation is not listed.
    #[test]
    fn a_server_declares_its_mods_in_its_load_order_with_its_choices() {
        use bfe_content::mods::{ModRecord, ModState, MOD_RECORD_FILE, MOD_STATE_FILE};
        let dir = std::env::temp_dir().join(format!("bfe-config-mod-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let bf2 = family_dir(&data, GameFamily::Swbf2);
        fs::create_dir_all(bf2.join("maps/tat2")).unwrap();
        fs::write(bf2.join("maps/tat2/map.json"), b"{}").unwrap();
        fs::write(bf2.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();
        let mods = dir.join("mods");
        let install = |id: &str, extra: Value| {
            let mut record = json!({"id": id, "name": format!("Invented {id}"), "game": "swbf2", "preparedHash": "b".repeat(64), "preparedGeneration": 2});
            for (key, value) in extra.as_object().unwrap() {
                record[key] = value.clone();
            }
            let record: ModRecord = serde_json::from_value(record).unwrap();
            let prepared = mods.join(id).join("prepared/2/swbf2/.content/sides/aaa");
            fs::create_dir_all(&prepared).unwrap();
            fs::write(prepared.join("units.json"), id.as_bytes()).unwrap();
            fs::write(mods.join(id).join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        };
        let mission = |map: &str| json!([{"id": format!("swbf2/{map}:gcw:eli"), "map": map, "mapName": "Invented", "era": "gcw", "mode": "eli", "script": format!("{map}g_eli")}]);
        let side = json!([{"kind": "side", "target": "side/aaa.lvl"}]);
        let bonus = json!([{"id": "bonus", "label": "Bonus script", "scope": "server-choice", "default": "on",
            "choices": [{"id": "on", "label": "On"}, {"id": "off", "label": "Off"}]}]);
        install("side-pack", json!({"replaces": side, "options": bonus}));
        install("elsewhere-pack", json!({"missions": mission("qq9")}));
        install("tat-pack", json!({"missions": mission("tat2"), "replaces": side}));
        let mut state = ModState::default();
        state.default.enabled = vec!["side-pack".into(), "elsewhere-pack".into(), "tat-pack".into()];
        state.default.options.insert("side-pack".into(), [("bonus".to_string(), "off".to_string())].into());
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let cfg = ServerConfig {
            data: data.to_string_lossy().into_owned(),
            mods_dir: Some(mods.to_string_lossy().into_owned()),
            rotation: vec!["swbf2/tat2:gcw:eli".to_string()],
            gate: OPEN,
            ..ServerConfig::default()
        };
        let listed: Vec<String> = cfg.rotation_mods().into_iter().map(|record| record.id).collect();
        assert_eq!(listed, ["side-pack", "tat-pack"], "the server's order, not map mods first");

        let declared = crate::browser_info::declared_mods(&cfg, &cfg.rotation_mods());
        let ids: Vec<&str> = declared.iter().map(|info| info.id.as_str()).collect();
        assert_eq!(ids, ["side-pack", "tat-pack"]);
        assert_eq!(declared[0].choices, [("bonus".to_string(), "off".to_string())].into());
        assert!(declared[1].choices.is_empty());
        // The default choice is not declared: a player composes with it unless told otherwise.
        state.default.options.clear();
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(crate::browser_info::declared_mods(&cfg, &cfg.rotation_mods())[0].choices.is_empty());

        // An update not prepared again plays the earlier install's files: not declared, not hosted.
        install("tat-pack", json!({"missions": mission("tat2"), "replaces": side, "preparedStale": true}));
        let declared = crate::browser_info::declared_mods(&cfg, &cfg.rotation_mods());
        assert_eq!(declared.iter().map(|info| info.id.as_str()).collect::<Vec<_>>(), ["side-pack"]);
        let refused = cfg.check().unwrap_err();
        assert!(refused.contains("'Invented tat-pack' was updated") && refused.contains("mods prepare tat-pack"), "{refused}");

        install("tat-pack", json!({"installedAt": "2026-12-19", "replaces": side}));
        assert!(cfg.rotation_mods().is_empty());
        let refused = cfg.check().unwrap_err();
        assert!(refused.contains("bfeserver mods prepare tat-pack"), "{refused}");
        state.default.classic_only = true;
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(cfg.unprepared_update().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    // Two packs adding eras to a map of the game both play its battles (each lays its files over the
    // game's), so the server declares both, whether its library is a data folder or the 2005 folder.
    #[test]
    fn a_server_declares_every_era_pack_of_a_map_of_the_game() {
        use bfe_content::mods::{ModRecord, ModState, MOD_RECORD_FILE, MOD_STATE_FILE};
        let dir = std::env::temp_dir().join(format!("bfe-config-era-packs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let bf2 = family_dir(&data, GameFamily::Swbf2);
        fs::create_dir_all(bf2.join("maps/tat2")).unwrap();
        fs::write(bf2.join("maps/tat2/map.json"), b"{}").unwrap();
        fs::write(bf2.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();
        let mods = dir.join("mods");
        for (id, era) in [("first-era", "xa"), ("second-era", "ya")] {
            let record: ModRecord = serde_json::from_value(json!({"id": id, "name": format!("Invented {id}"), "game": "swbf2",
                "preparedHash": "b".repeat(64), "preparedGeneration": 2, "addonDirs": [format!("addon/{id}")],
                "missions": [{"id": format!("swbf2/tat2:{era}:con"), "map": "tat2", "mapName": "Invented", "era": era,
                    "mode": "con", "script": format!("tat2{}_con", &era[..1])}]}))
            .unwrap();
            let prepared = mods.join(id).join("prepared/2/swbf2/.content/maps/tat2");
            fs::create_dir_all(&prepared).unwrap();
            fs::write(prepared.join("map.json"), b"{}").unwrap();
            fs::write(mods.join(id).join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        }
        let mut state = ModState::default();
        state.default.enabled = vec!["first-era".into(), "second-era".into()];
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        for library in [data.clone(), bf2.clone()] {
            let cfg = ServerConfig {
                data: library.to_string_lossy().into_owned(),
                mods_dir: Some(mods.to_string_lossy().into_owned()),
                rotation: vec!["swbf2/tat2:cw:con".to_string()],
                gate: OPEN,
                ..ServerConfig::default()
            };
            let listed: Vec<String> = cfg.rotation_mods().into_iter().map(|record| record.id).collect();
            assert_eq!(listed, ["first-era", "second-era"], "{}", library.display());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // A server measures what its mods do to every battle of its rotation as it starts: the
    // measuring never evicts the root its first battle is played from, however many maps the
    // rotation plays (it composes apart from the battle cache).
    #[test]
    fn measuring_a_long_rotation_keeps_the_first_battles_root() {
        use bfe_content::mods::{ModRecord, ModState, MOD_RECORD_FILE, MOD_STATE_FILE};
        let dir = std::env::temp_dir().join(format!("bfe-config-long-rotation-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let bf2 = family_dir(&data, GameFamily::Swbf2);
        let maps: Vec<String> = (0..10).map(|n| format!("qq{n}")).collect();
        let mut missions = Vec::new();
        for map in &maps {
            fs::create_dir_all(bf2.join("maps").join(map)).unwrap();
            fixture::write(&bf2, map, "gcw", "eli", &format!("{map}g_eli"));
            missions.push(json!({"id": format!("swbf2/{map}:gcw:eli"), "online": true, "prepared": true, "map": map, "era": "gcw", "mode": "eli", "script": format!("{map}g_eli")}));
        }
        fs::write(bf2.join("missions.json"), serde_json::to_vec(&json!({"version": 2, "missions": missions})).unwrap()).unwrap();
        fs::write(bf2.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();
        let mods = dir.join("mods");
        let record: ModRecord = serde_json::from_value(json!({"id": "side-pack", "name": "Invented side pack", "game": "swbf2",
            "preparedHash": "b".repeat(64), "preparedGeneration": 2, "replaces": [{"kind": "side", "target": "side/aaa.lvl"}]}))
        .unwrap();
        let prepared = mods.join("side-pack/prepared/2/swbf2/.content/sides/aaa");
        fs::create_dir_all(&prepared).unwrap();
        fs::write(prepared.join("units.json"), b"mod-side").unwrap();
        fs::write(mods.join("side-pack").join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["side-pack".into()];
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let cfg = ServerConfig {
            data: data.to_string_lossy().into_owned(),
            mods_dir: Some(mods.to_string_lossy().into_owned()),
            rotation: maps.iter().map(|map| format!("swbf2/{map}:gcw:eli")).collect(),
            gate: OPEN,
            ..ServerConfig::default()
        };
        let checked = cfg.check().unwrap();
        assert!(checked.root.starts_with(mods.join(bfe_content::mods_overlay::OVERLAY_CACHE_DIR)), "{}", checked.root.display());
        let declared = crate::browser_info::declared_mods(&cfg, &cfg.rotation_mods());
        assert_eq!(declared.len(), 1);
        let first = family_dir(&checked.root, GameFamily::Swbf2);
        assert_eq!(fs::read(first.join("sides/aaa/units.json")).unwrap(), b"mod-side", "the first battle's root is still there");
        assert!(first.join("maps/qq0/map.json").is_file());
        let cached = fs::read_dir(mods.join(bfe_content::mods_overlay::OVERLAY_CACHE_DIR)).unwrap().count();
        assert_eq!(cached, 1, "the measures were composed apart");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_with_replacement_mod_lists_it_and_plays_from_composed_root() {
        use bfe_content::mods::{
            ModKind, ModRecord, ModReplacement, ModState, MOD_RECORD_FILE, MOD_RECORD_SCHEMA, MOD_STATE_FILE,
        };
        let dir = std::env::temp_dir().join(format!("bfe-config-repl-mod-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let bf2 = family_dir(&data, GameFamily::Swbf2);
        fs::create_dir_all(bf2.join("maps/tat2")).unwrap();
        fs::create_dir_all(bf2.join("sides/cis")).unwrap();
        fixture::write(&bf2, "tat2", "gcw", "eli", "tat2g_eli");
        fs::write(bf2.join("sides/cis/units.json"), b"stock-cis").unwrap();
        fs::write(bf2.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE), b"{}").unwrap();

        let mods = dir.join("mods");
        let rec = ModRecord {
            schema: MOD_RECORD_SCHEMA,
            id: "cis-overhaul".into(),
            name: "CIS Overhaul".into(),
            version: "1.0".into(),
            authors: vec!["Invented Author".into()],
            game: GameFamily::Swbf2,
            kinds: vec![ModKind::Side],
            source_url: None,
            page_url: None,
            archive_sha256: Some("a".repeat(64)),
            archive_bytes: 1024.0,
            licence: None,
            description: String::new(),
            addon_dirs: Vec::new(),
            data_roots: vec![".".into()],
            missions: Vec::new(),
            replaces: vec![ModReplacement { kind: ModKind::Side, target: "side/cis.lvl".into() }],
            problems: Vec::new(),
            requires: Vec::new(),
            provides: Vec::new(),
            prepared_hash: Some("b".repeat(64)),
            content_sha256: None,
            prepared_generation: Some(14),
            prepared_bytes: 64.0,
            prepared_stale: false,
            kept_prepared: None,
            local_picture: None,
            installed_at: None,
            options: Vec::new(),
            parts: Vec::new(),
            package_parts: Vec::new(),
            package_version: None,
        };
        let prep = mods.join("cis-overhaul/prepared/14/swbf2/.content/sides/cis");
        fs::create_dir_all(&prep).unwrap();
        fs::write(prep.join("units.json"), b"mod-cis").unwrap();
        fs::write(mods.join("cis-overhaul").join(MOD_RECORD_FILE), serde_json::to_vec(&rec).unwrap()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["cis-overhaul".into()];
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();

        let cfg = ServerConfig {
            data: data.to_string_lossy().into_owned(),
            mods_dir: Some(mods.to_string_lossy().into_owned()),
            rotation: vec!["swbf2/tat2:gcw:eli".to_string()],
            gate: OPEN,
            ..ServerConfig::default()
        };
        let listed = cfg.rotation_mods();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "cis-overhaul");

        let checked = cfg.check().unwrap();
        assert_eq!(checked.battle_mod.as_deref(), Some("CIS Overhaul 1.0 by Invented Author"));
        assert_eq!(fs::read(family_dir(&checked.root, GameFamily::Swbf2).join("sides/cis/units.json")).unwrap(), b"mod-cis");
        assert_eq!(fs::read(bf2.join("sides/cis/units.json")).unwrap(), b"stock-cis", "library untouched");

        let _ = fs::remove_dir_all(&dir);
    }

}
