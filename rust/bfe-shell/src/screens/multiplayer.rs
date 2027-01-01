//! Instant Action playlist actions, multiplayer server browser synchronization,
//! join/host target resolution, and keyboard dispatch for [`ShellApp`].

use super::{
    OptionsPageId, PendingMpAction, PopupState, ScreenId, ShellAction, ShellApp,
    ShellSettings, TransferKind,
};
use crate::{
    launch::{BattleRequest, GameFamily, PlaylistEntry, DEFAULT_MODE},
    profile::{clean_player_name, has_profile, DEFAULT_PLAYER_NAME},
};
use bfe_online::{
    browser::{
        join_for, BattleSummary, BrowserState, JoinFor, RotationItem, ServerBrowser,
        ServerBrowserService, ServerContract, ServerEntry, Source,
    },
    direct::{parse_direct_target, DEFAULT_DIRECT_PORT},
    gameplay_rules::Rule,
};
use serde::{Deserialize, Serialize};
use super::{host, match_pages, picker};

/// Instant Action `AVAILABLE MAPS` game picker: each game and its label, in
/// game order. The picker lists the games the player has prepared a map of.
pub const GAME_PICKER_OPTIONS: [(GameFamily, &str); 2] = [
    (GameFamily::Swbf1, "BATTLEFRONT (2004)"),
    (GameFamily::Swbf2, "BATTLEFRONT II (2005)"),
];

/// Default operator name displayed in the online privacy notice.
pub const ONLINE_NOTICE_OPERATOR: &str = "Josh Lambert";

/// Source kind for a multiplayer session (`"LAN"` or `"ONLINE"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MultiplayerKind {
    /// Local network server discovery and direct IP/host connection (`"LAN"`).
    Lan,
    /// Master-server internet listing (`"ONLINE"`).
    Online,
}

impl MultiplayerKind {
    /// Returns the uppercase screen title (`"LAN"` or `"ONLINE"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "LAN",
            Self::Online => "ONLINE",
        }
    }

    /// Converts this [`MultiplayerKind`] into the corresponding
    /// [`bfe_online::browser::Source`] (`Source::Lan` or `Source::Internet`).
    pub fn to_source(self) -> Source {
        match self {
            Self::Lan => Source::Lan,
            Self::Online => Source::Internet,
        }
    }
}

/// The longest server name the online directory lists, counted as it counts: in UTF-16 units
/// (a character outside the Basic Multilingual Plane, such as most emoji, counts twice). A
/// longer name is refused there and the server is not listed at all.
pub const SERVER_NAME_MAX_UNITS: usize = 80;

/// `name` cut to the longest prefix of whole characters the directory accepts.
pub fn clip_server_name(name: &str) -> String {
    let mut units = 0;
    name.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= SERVER_NAME_MAX_UNITS
        })
        .collect()
}

/// The HOST A BATTLE form's choices,
/// mapped to `bfe_desktop::host::HostOptions` when the hosted server starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    /// Public server name shown in the LAN/online browser.
    pub server_name: String,
    /// Game family (`GameFamily::Swbf1` or `GameFamily::Swbf2`).
    pub family: GameFamily,
    /// Mission map identifier (e.g. `"nab2"`, `"geo1"`).
    pub map: String,
    /// Starting faction side (`"rep"`, `"cis"`, `"all"`, or `"imp"`).
    pub side: String,
    /// Era code (`"cw"` or `"gcw"`).
    pub era: String,
    /// Game mode identifier (default `"conquest"`).
    pub mode: String,
    /// Maximum human player slots (`2..=64`, default `8`).
    pub max_players: u32,
    /// Whether the server only listens on the local network (`true` = LAN only).
    pub lan_only: bool,
    /// Relay policy (`"auto"`, `"always"`, `"never"`).
    pub relay_policy: String,
    /// The battles the server plays in turn, of either game. The map, side,
    /// era, family and mode above are its first battle's when hosting starts.
    #[serde(default)]
    pub playlist: Vec<PlaylistEntry>,
    /// The settings pages' values (Global, Host, Hero, a page per mode), by
    /// control id; a control left alone keeps the game's starting value.
    #[serde(default)]
    pub settings: match_pages::Values,
    /// The session's password (PASSWORD on the page; empty: anyone may join).
    /// Held in memory only, until the game is closed: never saved with the
    /// host's other settings, never printed.
    #[serde(skip)]
    pub password: super::password::Secret,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            server_name: "My Battlefront server".to_string(),
            family: GameFamily::Swbf1,
            map: "nab2".to_string(),
            side: "rep".to_string(),
            era: "cw".to_string(),
            mode: DEFAULT_MODE.to_string(),
            max_players: 8,
            lan_only: true,
            relay_policy: "auto".to_string(),
            playlist: Vec::new(),
            settings: match_pages::Values::from([("maxPlayers".to_string(), FIRST_HOST_MAX_PLAYERS)]),
            password: super::password::Secret::default(),
        }
    }
}

/// The Host page's Max Players for a host who has never saved one: the
/// released page's 8, not the 2005 game's 64 (its CREATE screen was captured
/// at 64 on a LAN session only), so a first host on a home connection does not
/// open a 64-player server without choosing to. A remembered value wins.
pub const FIRST_HOST_MAX_PLAYERS: i32 = 8;

/// Draft and focus for hostDialog's native text inputs and selects.
#[derive(Clone, Debug)]
pub struct HostForm {
    pub players: String,
    pub focus: usize,
    pub choice: Option<usize>,
    pub choice_cursor: usize,
    pub error: Option<String>,
    pub pending_start: bool,
    /// Changes become part of the playlist only on Save or Save Copy.
    pub scenario: Option<bfe_online::scenario::Scenario>,
    /// The map, mode and era picker with its playlist cursor.
    pub picker: picker::PickerState,
    /// The settings page shown in place of the session (None: the session).
    pub page: Option<match_pages::Page>,
    /// What is known about how players reach the host (filled by the client).
    pub connection: host::ConnectionFacts,
}
impl Default for HostForm {
    fn default() -> Self {
        Self {
            players: "8".into(),
            focus: 0,
            choice: None,
            choice_cursor: 0,
            error: None,
            pending_start: false,
            scenario: None,
            picker: picker::PickerState::default(),
            page: None,
            connection: host::ConnectionFacts::default(),
        }
    }
}

/// The scenario editor's first optional gameplay rule, after its name, label, rule and buttons.
const GAMEPLAY_RULE_FIELD: usize = 19;

/// The Host Server screen's controls. Selects: 1 who can join, 5 relay, 9 the
/// game of the map list, 10 a ready-made list.
#[derive(Clone, Debug, PartialEq)]
pub enum HostControl {
    Field(usize),
    Select(usize),
    Choice(usize),
    /// A map of the list.
    Map(usize),
    /// SELECT ALL: every map of the list.
    SelectAll,
    /// Ticks or unticks a mode (by its place in the MODE panel).
    Mode(usize),
    /// Ticks or unticks an era (by its place in the ERA panel).
    Era(usize),
    /// ADD MAPS: the ticked battles of the highlighted map(s).
    AddMaps,
    /// A row of the playlist.
    Entry(usize),
    EditScenario,
    ScenarioName(String),
    ScenarioLabel(String),
    ScenarioRule(i32),
    /// Steps one optional gameplay rule of the edited battle: the host's choice, on, off.
    ScenarioGameplayRule(usize, i32),
    SaveScenario { copy: bool },
    /// Removes the playlist row under the cursor.
    Remove,
    /// Empties the playlist.
    RemoveAll,
    /// Moves the playlist row under the cursor up (negative) or down.
    Move(isize),
    /// Shows a settings page (by its place in the left column), or the session.
    Page(Option<usize>),
    /// Sets a settings control (by id) to a value.
    Setting(String, i32),
    Cancel,
    Start,
}

/// Resolved multiplayer join or host target launched by the shell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiplayerLaunch {
    /// Whether the session is `LAN` (direct address/port) or `ONLINE`.
    pub kind: MultiplayerKind,
    /// Server identifier (`server.id`).
    pub server_id: String,
    /// Resolved game family (`swbf1` or `swbf2`).
    pub family: GameFamily,
    /// Resolved mission map id (`"nab2"` fallback).
    pub map: String,
    /// Resolved starting faction side (`"rep"`, `"cis"`, `"all"`, or `"imp"`).
    pub side: String,
    /// Resolved era (`"cw"` for `rep`/`cis`/`cw`, else `"gcw"`).
    pub era: String,
    /// Resolved game mode (`"conquest"` fallback).
    pub mode: String,
    /// Direct UDP/WebRTC address when `kind == MultiplayerKind::Lan`.
    pub address: Option<String>,
    /// Direct port (`18451` fallback) when `kind == MultiplayerKind::Lan`.
    pub port: Option<u16>,
    /// True when `kind != MultiplayerKind::Lan` and `server.relay_policy == Some("always")`.
    pub relay_always: bool,
    /// Further `HOST:PORT` targets tried in order when `address` does not answer:
    /// the other endpoints an internet listing advertises (IPv4 before IPv6).
    #[serde(default)]
    pub fallbacks: Vec<String>,
    /// Cleaned player callsign (`clean_player_name(player_name)`).
    pub player_name: String,
    /// Why this build will not join the server, when its listing names a game
    /// it cannot play or names two games: the join is refused before the
    /// server is contacted or any content is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// The password the player typed for this server, sent in the join's hello;
    /// never written anywhere with the launch.
    #[serde(skip)]
    pub password: Option<super::password::Secret>,
    #[serde(skip)]
    pub spectate: bool,
}

impl MultiplayerLaunch {
    /// Uses the selected server's advertised game port for both HTTP and gameplay.
    /// Bracket IPv6 literals once so a LAN address is never parsed as a port.
    pub fn direct_target(&self) -> Option<String> {
        let address = self.address.as_deref()?.trim();
        if address.is_empty() {
            return None;
        }
        Some(host_port(address, self.port.unwrap_or(DEFAULT_DIRECT_PORT)))
    }

    /// Every `HOST:PORT` to try for this join, in order: `address` first, then
    /// the listing's other endpoints.
    pub fn direct_targets(&self) -> Vec<String> {
        self.targets_with_policy(bfe_online::relay_ping::always_relay())
    }

    fn targets_with_policy(&self, always_relay: bool) -> Vec<String> {
        // Both the mod preflight and admission use this list. Explicit
        // Direct Connect and LAN launches have kind Lan.
        if self.kind == MultiplayerKind::Online && always_relay {
            return Vec::new();
        }
        let mut targets: Vec<String> = self.direct_target().into_iter().collect();
        for target in &self.fallbacks {
            if !targets.contains(target) {
                targets.push(target.clone());
            }
        }
        targets
    }

    /// The server identity an internet listing names (64 hex digits), which
    /// the server at the chosen endpoint must announce before the client joins.
    pub fn listed_identity(&self) -> Option<&str> {
        let id = self.server_id.as_str();
        (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
    }
}

fn host_port(address: &str, port: u16) -> String {
    let host = address.trim().trim_start_matches('[').trim_end_matches(']');
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// An internet listing's direct endpoints as `HOST:PORT`, IPv4 before IPv6 and
/// otherwise in the master's order, at most four (as the latency probe uses).
fn listed_targets(server: &ServerEntry) -> Vec<String> {
    let mut endpoints: Vec<_> = server
        .endpoints
        .iter()
        .filter(|e| !e.address.trim().is_empty() && e.port != 0)
        .filter(|e| e.transport.as_deref().is_none_or(|t| t == "udp"))
        .take(4)
        .collect();
    endpoints.sort_by_key(|e| e.address.contains(':'));
    let mut targets: Vec<String> = Vec::new();
    for e in endpoints {
        let target = host_port(&e.address, e.port);
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}

/// Resolves a server's battle target (`family`, `map`, `side`, `era`, `mode`,
/// `address`, `port`, `relay_always`) from its [`ServerEntry`] `battle` summary
/// or `<family>/<map>:<side>:<mode>` rotation entry.
pub fn resolve_server_join(
    server: &ServerEntry,
    kind: MultiplayerKind,
    player_name: &str,
) -> MultiplayerLaunch {
    // Parse the fallback mission (`<family>/<map>:<side>:<mode>`) from the
    // server's first rotation item, defaulting to `swbf1/nab2:rep:conquest`.
    let (rot_family, rot_map, rot_side, rot_mode) = server
        .rotation
        .first()
        .and_then(parse_rotation_mission)
        .unwrap_or((GameFamily::Swbf1, "nab2", "rep", DEFAULT_MODE));

    // Prefer the server's live `battle` summary (`map`, `side`, `era`, `mode`)
    // when present, falling back to the parsed rotation mission (`joinServer`).
    let battle = server.battle.as_ref();
    let map = battle
        .map(|b| b.map.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(rot_map)
        .to_string();
    let side = battle
        .map(|b| b.side.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(rot_side)
        .to_string();
    // Derive `era` from `battle.era` when non-empty; otherwise infer `"cw"`
    // for `rep`/`cis`/`cw` sides and `"gcw"` for `imp`/`all`/`gcw` (`joinServer`).
    let era = battle
        .map(|b| b.era.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if matches!(side.as_str(), "rep" | "cis" | "cw") {
                "cw".to_string()
            } else {
                "gcw".to_string()
            }
        });
    let mode = battle
        .map(|b| b.mode.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(rot_mode)
        .to_string();

    // Only `ONLINE` sessions apply `relayPolicy === "always"` (`joinServer`).
    let relay_always =
        kind != MultiplayerKind::Lan && server.relay_policy.as_deref() == Some("always");
    // `LAN` joins use the server's `address` and `port` (defaulting to
    // `18451`). The native client has no relay or signaling session, so an
    // `ONLINE` join goes straight to the endpoints the master lists for the
    // server, unless its operator asked for the relay only. The listed server
    // id still pins the identity the server must announce.
    let (address, port, fallbacks) = if kind == MultiplayerKind::Lan {
        (
            server.address.clone(),
            Some(server.port.unwrap_or(DEFAULT_DIRECT_PORT)),
            Vec::new(),
        )
    } else if relay_always {
        (None, None, Vec::new())
    } else {
        let mut targets = listed_targets(server).into_iter();
        let first = targets.next();
        let (address, port) = match first.as_deref().and_then(|t| t.rsplit_once(':')) {
            Some((host, port)) => (Some(host.to_string()), port.parse().ok()),
            None => (None, None),
        };
        (address, port, targets.collect())
    };

    // Keep the rotation's launch defaults until the pinned server answers.
    let (family, refused) = match server.declared_family() {
        Ok(family) if battle.is_some_and(|b| !b.family.is_empty()) => (family, None),
        Ok(_) => (rot_family, None),
        Err(why) => (rot_family, Some(why)),
    };

    MultiplayerLaunch {
        kind,
        server_id: server.id.clone(),
        family,
        map,
        side,
        era,
        mode,
        address,
        port,
        relay_always,
        fallbacks,
        player_name: clean_player_name(player_name),
        refused,
        spectate: false,
        password: None,
    }
}

/// Parses a [`RotationItem`] (`"<family>/<map>:<side>:<mode>"` slug or
/// structured `{ map, era, mode }` entry) into `(family, map, side, mode)`.
fn parse_rotation_mission(item: &RotationItem) -> Option<(GameFamily, &str, &str, &str)> {
    match item {
        // String slug format `"<family>/<map>:<side>:<mode>"` (or `"<map>:<side>:<mode>"`
        // defaulting to `GameFamily::Swbf1`).
        RotationItem::Slug(slug) => {
            let (family, rest) = match slug.split_once('/') {
                Some((fam, tail)) => (GameFamily::parse(fam)?, tail),
                None => (GameFamily::Swbf1, slug.as_str()),
            };
            // Split `<map>:<side>[:<mode>]`, requiring non-empty `map` and `side`
            // and defaulting `mode` to `DEFAULT_MODE` (`"conquest"`).
            let mut parts = rest.split(':');
            let map = parts.next().filter(|s| !s.is_empty())?;
            let side = parts.next().filter(|s| !s.is_empty())?;
            let mode = parts
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_MODE);
            Some((family, map, side, mode))
        }
        // Structured `{ map, era, mode }` rotation object: maps `"gcw"` to
        // `"imp"` and `"cw"` to `"rep"`, defaulting empty `mode` to `DEFAULT_MODE`.
        RotationItem::Entry { map, era, mode, .. } => {
            if map.is_empty() {
                return None;
            }
            let side = if era == "gcw" { "imp" } else { "rep" };
            let mode_str = if mode.is_empty() {
                DEFAULT_MODE
            } else {
                mode.as_str()
            };
            Some((GameFamily::Swbf1, map.as_str(), side, mode_str))
        }
    }
}

/// Builds a [`ServerEntry`] for a direct connection target (`"host:port"`),
/// validating the address with [`bfe_online::direct::parse_direct_target`].
pub fn direct_connect_entry(address: &str) -> Result<ServerEntry, String> {
    let trimmed = address.trim();
    let default_port = DEFAULT_DIRECT_PORT.to_string();
    // Split bracketed IPv6 (`[fe80::1]:18451`) or `host:port` into `(host, port)`,
    // defaulting to `DEFAULT_DIRECT_PORT` (`18451`) when no port is given.
    let (host_str, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        match rest.split_once(']') {
            Some((h, after)) => {
                let p = after.strip_prefix(':').unwrap_or(default_port.as_str());
                (h, p)
            }
            None => (trimmed, default_port.as_str()),
        }
    } else {
        match trimmed.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, p),
            _ => (trimmed, default_port.as_str()),
        }
    };
    // Validate host and port through `bfe_online::direct::parse_direct_target`
    // and construct a synthetic `direct-<address>:<port>` `ServerEntry`.
    let target = parse_direct_target(host_str, port_str).map_err(|e| e.to_string())?;
    Ok(ServerEntry {
        id: format!("direct-{}:{}", target.address, target.port),
        name: target.host_port_string(),
        address: Some(target.address),
        port: Some(target.port),
        players: 0,
        max_players: 32,
        rotation: vec![RotationItem::Slug("swbf1/nab2:rep:conquest".to_string())],
        ..ServerEntry::default()
    })
}

/// Builds a local loopback (`127.0.0.1:18451`) [`ServerEntry`] from a
/// [`HostConfig`] so hosting uses the same `resolve_server_join` pipeline as
/// joining (`host()`).
pub fn hosted_server_entry(config: &HostConfig) -> ServerEntry {
    // Use the configured side when non-empty; otherwise default to Republic
    // (`"rep"`) in Clone Wars or Rebel Alliance (`"all"`) in Galactic Civil War.
    let side = if !config.side.is_empty() {
        config.side.as_str()
    } else if config.era == "cw" {
        "rep"
    } else {
        "all"
    };
    let mode = if config.mode.is_empty() {
        DEFAULT_MODE
    } else {
        config.mode.as_str()
    };
    ServerEntry {
        id: "local-host".to_string(),
        name: config.server_name.clone(),
        address: Some("127.0.0.1".to_string()),
        port: Some(DEFAULT_DIRECT_PORT),
        players: 1,
        max_players: config.max_players,
        relay_policy: Some(config.relay_policy.clone()),
        battle: Some(BattleSummary {
            map: config.map.clone(),
            side: side.to_string(),
            era: config.era.clone(),
            mode: mode.to_string(),
            // A hosted server always fills its teams with bots ("ai": "enhanced").
            bots: Some(true),
            ..BattleSummary::default()
        }),
        rotation: if config.playlist.is_empty() {
            vec![RotationItem::Slug(format!("{}/{}:{side}:{mode}", config.family.as_str(), config.map))]
        } else {
            config.playlist.iter().map(|entry| RotationItem::Slug(host::rotation_entry(entry))).collect()
        },
        latency_ms: Some(1),
        ..ServerEntry::default()
    }
}

impl ShellApp {
    /// Profile gating is shared by Create and the empty LAN hosting action.
    pub fn request_host(&mut self) {
        if self.require_profile_for(PendingMpAction::Host) {
            self.open_host_dialog();
        }
    }

    /// The choices of a select on the Host Server screen (see [`HostControl`]).
    pub fn host_choices(&self, field: usize) -> Vec<(String, String)> {
        let options: &[(&str, &str)] = match field {
            1 => &[("public", "Internet"), ("lan", "LAN")],
            5 => &[
                ("auto", "Relay when needed"),
                ("always", "Always through the relay"),
                ("never", "Direct only, no relay"),
            ],
            9 => {
                // The games this host has battles of: a player who owns one game is not offered
                // the other's (empty) map list. With neither, both stay listed.
                let (swbf1, swbf2) = self.host_offers();
                let has = |family: &GameFamily| match family {
                    GameFamily::Swbf1 => !swbf1.is_empty(),
                    GameFamily::Swbf2 => !swbf2.is_empty(),
                };
                let neither = swbf1.is_empty() && swbf2.is_empty();
                return [GameFamily::Swbf1, GameFamily::Swbf2]
                    .iter()
                    .filter(|family| neither || has(family))
                    .map(|family| (family.as_str().to_string(), host::game_name(*family).to_string()))
                    .collect();
            }
            10 => {
                return host::ReadyMade::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, ready)| (i.to_string(), ready.label().to_string()))
                    .collect();
            }
            _ => &[],
        };
        options
            .iter()
            .map(|(value, label)| ((*value).into(), (*label).into()))
            .collect()
    }

    /// The current value of a select on the Host Server screen.
    pub fn host_value(&self, field: usize) -> &str {
        match field {
            1 => {
                if self.host_config.lan_only {
                    "lan"
                } else {
                    "public"
                }
            }
            5 => &self.host_config.relay_policy,
            9 => self.host_form.picker.family.as_str(),
            _ => "",
        }
    }

    /// The maps the picker lists: every map of the game it shows, when this
    /// build hosts that game.
    pub fn host_maps(&self) -> Vec<picker::PickMap> {
        let family = self.host_form.picker.family;
        if host::hostable(family) {
            picker::host_maps_of(&self.data, family)
        } else {
            Vec::new()
        }
    }

    /// Every battle this computer can host, of each game.
    pub fn host_offers(&self) -> (Vec<PlaylistEntry>, Vec<PlaylistEntry>) {
        let of = |family: GameFamily| {
            if host::hostable(family) {
                host::playable_battles(&picker::host_maps_of(&self.data, family))
            } else {
                Vec::new()
            }
        };
        (of(GameFamily::Swbf1), of(GameFamily::Swbf2))
    }

    /// The pages of the left column, in order (the Host page included).
    pub fn host_pages() -> Vec<match_pages::Page> {
        match_pages::Page::of(true)
    }

    fn save_scenario(&mut self, copy: bool) {
        let index = self.host_form.picker.entry;
        let list = &mut self.host_config.playlist;
        let Some(entry) = list.get(index) else { return };
        if copy && list.len() >= host::MAX_HOST_PLAYLIST {
            self.host_form.error = Some("The playlist is full. Remove a battle before saving a copy.".into());
            return;
        }
        let Some(draft) = self.host_form.scenario.take() else { return };
        let mut edited = entry.clone();
        let mut scenario = draft.for_display();
        if copy || scenario.id == 0 {
            scenario.id = (1..=list.len() as u32 + 1)
                .find(|id| !list.iter().any(|e| e.scenario.as_ref().is_some_and(|s| s.id == *id)))
                .expect("one more ID than entries");
        }
        edited.scenario = (!scenario.display_name.is_empty() || !scenario.label.is_empty()
            || scenario.heroes.is_some() || scenario.ctf_score.is_some() || !scenario.gameplay_rules.is_empty()).then_some(scenario);
        if (copy || edited != *entry) && list.iter().enumerate().any(|(i, other)| {
            (copy || i != index) && host::same_variant(&edited, other, &self.host_config.settings)
        }) {
            self.host_form.error = Some("Change the name, label or rule to distinguish this battle.".into());
            self.host_form.scenario = Some(draft);
            return;
        }
        if copy {
            list.insert(index + 1, edited);
            self.host_form.picker.entry += 1;
        } else {
            list[index] = edited;
        }
        self.host_form.focus = 6;
    }

    /// The Host Server screen's controls share one form owner with the text editors.
    pub fn host_control(&mut self, control: HostControl) {
        self.host_form.error = None;
        if let Some(draft) = self.host_form.scenario.as_mut() {
            use bfe_online::scenario::{LABEL_LENGTH, TITLE_LENGTH};
            let text = |s: String, max: usize| s.chars().filter(|c| !bfe_online::text::is_hidden_control(*c)).take(max).collect();
            match control {
                HostControl::Field(field) if (14..GAMEPLAY_RULE_FIELD + Rule::ALL.len()).contains(&field) => self.host_form.focus = field,
                HostControl::ScenarioName(name) => draft.display_name = text(name, TITLE_LENGTH),
                HostControl::ScenarioLabel(label) => draft.label = text(label, LABEL_LENGTH),
                HostControl::ScenarioRule(delta) => {
                    if let Some(rule) = self.host_config.playlist.get(self.host_form.picker.entry).and_then(host::variant_rule) {
                        rule.step(draft, delta);
                        self.host_form.focus = 16;
                    }
                }
                HostControl::ScenarioGameplayRule(index, delta) => {
                    if let Some(rule) = Rule::ALL.get(index) {
                        host::step_gameplay_rule(draft, *rule, delta);
                        self.host_form.focus = GAMEPLAY_RULE_FIELD + index;
                    }
                }
                HostControl::SaveScenario { copy } => self.save_scenario(copy),
                HostControl::Cancel => {
                    self.host_form.scenario = None;
                    self.host_form.focus = 6;
                }
                _ => {}
            }
            return;
        }
        match control {
            HostControl::EditScenario => {
                if let Some(entry) = self.host_config.playlist.get(self.host_form.picker.entry) {
                    self.host_form.scenario = Some(entry.scenario.clone().unwrap_or_default());
                    self.host_form.choice = None;
                    self.host_form.focus = 14;
                }
            }
            HostControl::ScenarioName(_) | HostControl::ScenarioLabel(_) | HostControl::ScenarioRule(_)
            | HostControl::ScenarioGameplayRule(..) | HostControl::SaveScenario { .. } => {}
            HostControl::Field(field) => {
                self.host_form.focus = field;
                self.host_form.choice = None;
            }
            HostControl::Select(field) => {
                self.host_form.focus = field;
                self.host_form.choice = if self.host_form.choice == Some(field) {
                    None
                } else {
                    Some(field)
                };
                self.host_form.choice_cursor = self
                    .host_choices(field)
                    .iter()
                    .position(|(value, _)| value == self.host_value(field))
                    .unwrap_or(0);
            }
            HostControl::Choice(index) => {
                if let Some(field) = self.host_form.choice.take() {
                    if let Some((value, _)) = self.host_choices(field).get(index) {
                        match field {
                            1 => self.host_config.lan_only = value == "lan",
                            5 => self.host_config.relay_policy.clone_from(value),
                            9 => {
                                if let Some(family) = GameFamily::parse(value) {
                                    self.host_form.picker.family = family;
                                    self.host_form.picker.map = 0;
                                    self.host_form.picker.all = false;
                                    self.host_form.picker.help_mode = None;
                                }
                            }
                            10 => {
                                let (swbf1, swbf2) = self.host_offers();
                                let list = host::ReadyMade::ALL[index].build(&swbf1, &swbf2);
                                if list.is_empty() {
                                    self.host_form.error = Some(
                                        "That list needs maps you have not prepared yet.".into(),
                                    );
                                } else {
                                    self.host_config.playlist = list;
                                    self.host_form.picker.entry = 0;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            HostControl::Map(index) => {
                self.host_form.focus = 4;
                self.host_form.picker.map = index;
                self.host_form.picker.all = false;
                self.host_form.picker.help_mode = None;
            }
            HostControl::SelectAll => {
                self.host_form.picker.all = !self.host_form.picker.all;
                self.host_form.picker.help_mode = None;
            }
            HostControl::Mode(index) => {
                let maps = self.host_maps();
                if let Some(mode) = self.host_form.picker.modes(&maps).get(index).cloned() {
                    self.host_form.picker.help_mode = Some(mode.code.clone());
                    if !mode.playable.is_empty() {
                        self.host_form.picker.toggle_mode(&maps, &mode.code);
                    }
                }
            }
            HostControl::Era(index) => {
                let maps = self.host_maps();
                if let Some((code, _, playable)) = self.host_form.picker.eras(&maps).get(index).cloned() {
                    if playable {
                        self.host_form.picker.toggle_era(&maps, &code);
                    }
                }
            }
            HostControl::AddMaps => {
                let maps = self.host_maps();
                let mut battles = self.host_form.picker.battles(&maps);
                battles.retain(|b| !self.host_config.playlist.iter().any(|entry| host::same_mission(entry, b)));
                if battles.is_empty() {
                    self.host_form.error = Some("Tick a mode and an era this map can play.".into());
                } else {
                    let room = host::MAX_HOST_PLAYLIST.saturating_sub(self.host_config.playlist.len());
                    self.host_config.playlist.extend(battles.into_iter().take(room));
                    self.host_form.picker.entry = self.host_config.playlist.len().saturating_sub(1);
                    self.sound_queue.push("shell_select_change");
                }
            }
            HostControl::Entry(index) => {
                self.host_form.focus = 6;
                self.host_form.picker.entry = index;
            }
            HostControl::Remove => {
                let at = self.host_form.picker.entry;
                if at < self.host_config.playlist.len() {
                    self.host_config.playlist.remove(at);
                    self.host_form.picker.entry = at.min(self.host_config.playlist.len().saturating_sub(1));
                    self.sound_queue.push("shell_select_change");
                }
            }
            HostControl::RemoveAll => {
                self.host_config.playlist.clear();
                self.host_form.picker.entry = 0;
            }
            HostControl::Move(delta) => {
                self.host_form.picker.entry =
                    host::move_entry(&mut self.host_config.playlist, self.host_form.picker.entry, delta);
            }
            HostControl::Page(page) => {
                self.host_form.page = page.and_then(|i| Self::host_pages().get(i).copied());
                self.host_form.choice = None;
                if self.host_form.page.is_some() && matches!(self.host_form.focus, 4 | 6 | 9 | 10) {
                    self.host_form.focus = 5;
                }
                self.sound_queue.push("shell_select_change");
            }
            HostControl::Setting(id, value) => {
                if match_pages::control(&id).is_some_and(|c| c.wired) {
                    match_pages::set(&mut self.host_config.settings, &id, value);
                }
            }
            HostControl::Cancel => {
                if self.host_form.page.is_some() {
                    self.host_control(HostControl::Page(None));
                } else {
                    self.back();
                }
            }
            HostControl::Start => {
                self.host_form.focus = 13;
                if self.host_config.server_name.trim().is_empty() {
                    self.host_form.error = Some("Enter a session name.".into());
                    return;
                }
                if self.host_config.playlist.is_empty() {
                    self.host_form.error = Some("Add at least one map to the playlist.".into());
                    return;
                }
                self.host_config.max_players = match_pages::value(&self.host_config.settings, "maxPlayers") as u32;
                if !self.host_config.lan_only && self.mp_needs_notice {
                    self.host_form.pending_start = true;
                    self.popup = Some(Self::online_notice());
                    return;
                }
                self.execute_host();
            }
        }
    }

    /// Native select keys stay inside the screen; Tab visits the controls in order.
    pub fn host_key(&mut self, key: &str, shift: bool) -> bool {
        if self.host_form.scenario.is_some() {
            let focus = self.host_form.focus;
            let has_rule = self.host_config.playlist.get(self.host_form.picker.entry).and_then(host::variant_rule).is_some();
            let rules = GAMEPLAY_RULE_FIELD..GAMEPLAY_RULE_FIELD + Rule::ALL.len();
            let order: Vec<usize> = [14, 15].into_iter().chain(has_rule.then_some(16)).chain(rules.clone()).chain([17, 18]).collect();
            match key {
                "Escape" => self.host_control(HostControl::Cancel),
                "Tab" => {
                    let at = order.iter().position(|f| *f == focus).unwrap_or(0);
                    self.host_form.focus = order[(at + if shift { order.len() - 1 } else { 1 }) % order.len()];
                }
                "ArrowLeft" if focus == 16 => self.host_control(HostControl::ScenarioRule(-1)),
                "ArrowRight" | "Enter" if focus == 16 => self.host_control(HostControl::ScenarioRule(1)),
                "ArrowLeft" if rules.contains(&focus) => self.host_control(HostControl::ScenarioGameplayRule(focus - rules.start, -1)),
                "ArrowRight" | "Enter" if rules.contains(&focus) => self.host_control(HostControl::ScenarioGameplayRule(focus - rules.start, 1)),
                "Enter" if matches!(focus, 17 | 18) => self.host_control(HostControl::SaveScenario { copy: focus == 17 }),
                _ => {}
            }
            return true;
        }
        if let Some(field) = self.host_form.choice {
            let last = self.host_choices(field).len().saturating_sub(1);
            match key {
                "ArrowUp" => {
                    self.host_form.choice_cursor = self.host_form.choice_cursor.saturating_sub(1)
                }
                "ArrowDown" => {
                    self.host_form.choice_cursor = (self.host_form.choice_cursor + 1).min(last)
                }
                "Home" => self.host_form.choice_cursor = 0,
                "End" => self.host_form.choice_cursor = last,
                "Enter" | " " => {
                    self.host_control(HostControl::Choice(self.host_form.choice_cursor))
                }
                "Escape" | "Tab" => self.host_form.choice = None,
                _ => {}
            }
            return true;
        }
        // Network, session name, password, the session picker (game, maps, playlist, ready-made),
        // relay, back, start. A settings page replaces the picker.
        let order: &[usize] = if self.host_form.page.is_some() {
            &[1, 0, 2, 5, 12, 13]
        } else {
            &[1, 0, 2, 9, 4, 6, 10, 5, 12, 13]
        };
        let focus = self.host_form.focus;
        let at = order.iter().position(|f| *f == focus).unwrap_or(0);
        let selects = |f: usize| matches!(f, 1 | 5 | 9 | 10);
        match key {
            "Escape" => self.host_control(HostControl::Cancel),
            "Tab" => {
                let step = if shift { order.len() - 1 } else { 1 };
                self.host_form.focus = order[(at + step) % order.len()];
            }
            "ArrowUp" | "ArrowDown" if focus == 4 || focus == 6 => {
                let down = key == "ArrowDown";
                if focus == 4 {
                    let last = self.host_maps().len().saturating_sub(1);
                    let c = self.host_form.picker.map;
                    self.host_control(HostControl::Map(if down { (c + 1).min(last) } else { c.saturating_sub(1) }));
                } else if shift {
                    self.host_control(HostControl::Move(if down { 1 } else { -1 }));
                } else {
                    let last = self.host_config.playlist.len().saturating_sub(1);
                    let c = self.host_form.picker.entry;
                    self.host_form.picker.entry = if down { (c + 1).min(last) } else { c.saturating_sub(1) };
                }
            }
            "Delete" | "Backspace" if focus == 6 => self.host_control(HostControl::Remove),
            "ArrowUp" | "ArrowDown" | " " if selects(focus) => self.host_control(HostControl::Select(focus)),
            "Enter" => self.host_control(match focus {
                f if selects(f) => HostControl::Select(f),
                4 => HostControl::AddMaps,
                6 => HostControl::EditScenario,
                12 => HostControl::Cancel,
                13 => HostControl::Start,
                // Unfocused editors must never start a server.
                _ => return true,
            }),
            _ => {}
        }
        true
    }

    /// The Direct Connection dialog's own keys, from a keyboard or a pad: Tab steps through its
    /// controls (0 address, 1 port, 2 CONNECT, 3 WATCH, 4 CANCEL), the arrows move along the
    /// buttons and up to the port, and Enter does what the highlighted control says. False for
    /// a key that is not the dialog's, such as a typed character.
    pub fn direct_key(&mut self, key: &str, shift: bool) -> bool {
        const PORT: usize = 1;
        const CONNECT: usize = 2;
        const WATCH: usize = 3;
        const CANCEL: usize = 4;
        let at = self.direct_field;
        let on_button = at >= CONNECT;
        let next = match key {
            "Escape" => {
                self.back();
                return true;
            }
            "Enter" | " " if on_button || key == "Enter" => {
                match at {
                    WATCH => self.submit_direct(true),
                    CANCEL => self.back(),
                    // Return in either box connects too.
                    _ => self.submit_direct(false),
                }
                return true;
            }
            "Tab" => (at + if shift { CANCEL } else { 1 }) % (CANCEL + 1),
            "ArrowLeft" if on_button => (at - 1).max(CONNECT),
            "ArrowRight" if on_button => (at + 1).min(CANCEL),
            "ArrowUp" if on_button => PORT,
            _ => return false,
        };
        if next != at {
            self.direct_field = next;
            self.sound_queue.push("shell_select_change");
        }
        true
    }

    /// The review action can always reopen a dismissed notice without accepting it.
    pub fn online_notice() -> PopupState {
        Self::online_notice_for(&bfe_online::resolve_master_url())
    }

    /// Builds the online privacy notice popup for `master_url`.
    pub fn online_notice_for(master_url: &str) -> PopupState {
        PopupState::OnlineNotice {
            message: format!(
                "Before you play online\n\nOnline services are operated by {ONLINE_NOTICE_OPERATOR}.\n\nThe service sees your IP address and public player ID. Standard browser pings also share your IP with servers. Change this in Online Options. Relays forward encrypted game traffic. Servers marked REPORT CLIPS can share short movement recordings with moderators. Reports are kept for 30 days.\n\nAccept to contact {master_url}. Your choice is saved on this computer."
            ),
            selected_accept: false,
        }
    }

    /// Launches the current Instant Action playlist if non-empty via
    /// [`BattleRequest::launch`], playing `"shell_menu_accept"` and storing
    /// `Some(ShellAction::LaunchBattle(req))` in `self.pending_action`.
    ///
    /// Mirrors the `"launch"` button action in `instantAction()`.
    pub fn ia_launch<F>(&mut self, rand: F) -> Option<BattleRequest>
    where
        F: FnMut() -> f64,
    {
        if self.ia_entries.is_empty() {
            self.sound_queue.push("shell_menu_error");
            return None;
        }
        let mut req = BattleRequest::launch(&self.ia_entries, self.ia_random, rand).ok()?;
        req.ai = Some(self.ia_battle_ai());
        self.sound_queue.push("shell_menu_accept");
        self.pending_action = Some(ShellAction::LaunchBattle(req.clone()));
        Some(req)
    }

    /// Synchronizes `mp_servers`, `mp_status`, and `mp_needs_notice` from a
    /// [`ServerBrowserService`] implementation (`bfe_online::browser::ServerBrowser`).
    pub fn sync_from_browser(&mut self, browser: &dyn ServerBrowserService) {
        // Map `BrowserState` (`Notice`, `Error`, `Loading`/`Idle`/`Ready`) into
        // `ShellApp`'s multiplayer list fields (`network(kind)`).
        match browser.state() {
            BrowserState::Notice => {
                self.mp_needs_notice = true;
                self.mp_status = None;
                self.mp_servers.clear();
            }
            BrowserState::Error(msg) => {
                self.mp_status = Some(msg.clone());
                self.mp_servers.clear();
            }
            BrowserState::Loading | BrowserState::Idle | BrowserState::Ready => {
                self.mp_status = None;
                self.mp_servers = browser.rows().into_iter().cloned().collect();
            }
        }
        self.rebuild_cached_rows();
    }

    /// Activates the currently highlighted item on the active screen (`Enter` or
    /// primary click), driving `browser` (`ServerBrowserService`) for multiplayer
    /// screens.
    pub fn accept(&mut self, browser: &mut dyn ServerBrowserService) {
        // 1. Active modal popup (`Notice` `OK`, `ConfirmExit` `YES`/`NO`, or
        //    `HostClosePrompt` 3-button decision).
        if let Some(popup) = self.popup.clone() {
            match popup {
                PopupState::OnlineNotice {
                    selected_accept, ..
                } => {
                    self.popup = None;
                    let start_host = self.host_form.pending_start;
                    self.host_form.pending_start = false;
                    if selected_accept {
                        self.mp_needs_notice = false;
                        // hostDialog awaits this consent inside its submit handler.
                        if start_host {
                            self.host_control(HostControl::Start);
                        }
                    }
                    self.sound_queue.push(if selected_accept {
                        "shell_menu_accept"
                    } else {
                        "shell_menu_cancel"
                    });
                }
                PopupState::Notice { .. } | PopupState::NamedNotice { .. } => {
                    self.popup = None;
                    self.sound_queue.push("shell_menu_accept");
                }
                // Confirming `YES` on `EXIT TO <system>?` plays `"shell_menu_exit"`
                // and emits `ShellAction::ExitToWindows`; `NO` plays `"shell_menu_cancel"`.
                PopupState::ConfirmExit { selected_yes, .. } => {
                    self.popup = None;
                    if selected_yes {
                        self.sound_queue.push("shell_menu_exit");
                        self.pending_action = Some(ShellAction::ExitToWindows);
                    } else {
                        self.sound_queue.push("shell_menu_cancel");
                    }
                }
                // 3-button host server close prompt (`KeepServer` = 0, `StopServer` = 1, `Cancel` = 2).
                PopupState::HostClosePrompt { selected, .. } => {
                    self.popup = None;
                    if selected == 2 {
                        self.sound_queue.push("shell_menu_cancel");
                    } else {
                        self.sound_queue.push("shell_menu_exit");
                    }
                    self.pending_action = Some(ShellAction::HostCloseDecision(selected));
                }
                PopupState::Choice { kind, buttons, selected, .. } => {
                    self.popup = None;
                    let last = buttons.len().saturating_sub(1);
                    self.sound_queue.push(if selected == last && last > 0 { "shell_menu_cancel" } else { "shell_menu_accept" });
                    self.pending_action = Some(ShellAction::Choice(kind, selected.min(last)));
                }
            }
            return;
        }

        // 2. Profile callsign editor (`CREATE PROFILE` or multiplayer `requireProfile`
        //    gate): commits the cleaned name and resumes any pending `Host`/`Join`.
        if self.profile.editing {
            self.profile.submit();
            self.rebuild_cached_rows();
            self.sound_queue.push("shell_menu_accept");
            // If the profile dialog was opened by `require_profile_for` and the
            // submitted callsign is not `PLAYER 1`, resume the deferred `Host`/`Join`.
            if let Some(pending) = self.pending_mp_after_profile.take() {
                if self.profile.has_profile() {
                    match pending {
                        PendingMpAction::Host => {
                            self.open_host_dialog();
                        }
                        PendingMpAction::Join(server, kind, watch) => self.launch_join(&server, kind, watch),
                    }
                }
            }
            return;
        }

        // 3. Dispatch `Enter` / primary click for the topmost screen on `self.stack`.
        let screen = self.current_screen();
        match screen {
            // `Gate`: primary click or `Enter` unlocks into `MAIN MENU`.
            ScreenId::Gate => {
                self.unlock_gate();
            }
            // `MAIN MENU`: opens `Singleplayer`, `Multiplayer`, `Options`, or
            // `Profile`, shows the desktop notice for content transfer, or
            // opens the `EXIT TO <system>?` confirmation popup.
            ScreenId::Main => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                let Some(row) = rows.get(idx) else { return };
                match row.id.as_str() {
                    "sp" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::Singleplayer);
                    }
                    "mp" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::Multiplayer);
                    }
                    "mods" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::Mods);
                    }
                    "replays" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.pending_action = Some(ShellAction::OpenReplays);
                    }
                    "options" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::Options);
                    }
                    "profile" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::Profile);
                    }
                    // Both rows hand the transfer to the client, which owns the file
                    // dialogs and the work (`transferContent`).
                    "export-content" | "import-content" => {
                        self.sound_queue.push("shell_menu_accept");
                        self.pending_action = Some(ShellAction::ContentTransfer(
                            if row.id == "export-content" {
                                TransferKind::Export
                            } else {
                                TransferKind::Import
                            },
                        ));
                    }
                    // GAME CONTENT: verify, repair, add Enhanced Sound, or prepare again.
                    "game-content" => {
                        self.manage_content();
                    }
                    // ADD A GAME: the first run for the game the player has not prepared.
                    "add-game" => {
                        if let Some(family) = self.game_to_add() {
                            self.add_game(family);
                        }
                    }
                    // `EXIT TO <system>` opens the `YES`/`NO` confirmation dialog.
                    "quit" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.popup = Some(PopupState::ConfirmExit {
                            message: bfe_battle_ui::system_name::exit_question(),
                            selected_yes: false,
                        });
                    }
                    _ => {}
                }
            }
            // `SINGLEPLAYER`: opens `InstantAction` when `"instant"` is accepted
            // (`"campaign"` and `"conquest"` are disabled).
            ScreenId::Singleplayer => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                if let Some(row) = rows.get(idx) {
                    if row.id == "instant" && !row.disabled {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::InstantAction);
                    }
                }
            }
            // `INSTANT ACTION`: Enter launches the playlist (`ia_setup`).
            ScreenId::InstantAction => self.ia_control(super::ia_setup::IaControl::Launch),
            // `OPTIONS`: opens the selected options sub-page, `ONLINE` browser,
            // or the `CREDITS` notice popup.
            ScreenId::Options => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                let Some(row) = rows.get(idx) else { return };
                match row.id.as_str() {
                    "game" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::OptionsPage(OptionsPageId::Game));
                    }
                    "video" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::OptionsPage(OptionsPageId::Video));
                    }
                    "audio" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::OptionsPage(OptionsPageId::Audio));
                    }
                    // `CONTROL OPTIONS` opens the mouse sensitivity and invert-Y sub-page.
                    "controls" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::OptionsPage(OptionsPageId::Controls));
                    }
                    "online" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.open_multiplayer_list(MultiplayerKind::Online, browser);
                    }
                    // `CREDITS` opens a notice popup describing Battlefront Eternal.
                    "credits" => {
                        self.sound_queue.push("shell_menu_enter");
                        let message = "BATTLEFRONT ETERNAL\nA fan-made engine that plays\nStar Wars: Battlefront (2004) and Battlefront II (2005)\nfrom your own copies of the games.".to_string();
                        // The installed mods' authors are credited here too.
                        self.popup = Some(if self.mod_credits.is_empty() {
                            PopupState::Notice { message }
                        } else {
                            PopupState::NamedNotice { message: message + "\n\nMODS", names: self.mod_credits.join("\n") }
                        });
                    }
                    _ => {}
                }
            }
            // `OptionsPage`: `RESET TO DEFAULTS` restores `ShellSettings::default()`;
            // pressing `Enter` on any other option steps it forward by `+1`.
            ScreenId::OptionsPage(page) => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                if let Some(row) = rows.get(idx) {
                    if row.id == "reset" {
                        self.settings = ShellSettings::default();
                        self.rebuild_cached_rows();
                        self.sound_queue.push("shell_menu_accept");
                    } else {
                        self.adjust_option(page, 1);
                    }
                }
            }
            // `PROFILE MANAGEMENT`: `CREATE PROFILE` opens the callsign editor;
            // `DELETE PROFILE` resets the callsign to `DEFAULT_PLAYER_NAME` (`"PLAYER 1"`).
            ScreenId::Profile => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                let Some(row) = rows.get(idx) else { return };
                match row.id.as_str() {
                    // `CREATE PROFILE` opens the callsign input modal.
                    "new" => {
                        self.profile.begin_edit("");
                        self.sound_queue.push("shell_menu_enter");
                    }
                    // `DELETE PROFILE` resets the player name to `DEFAULT_PLAYER_NAME`.
                    "delete" => {
                        self.profile.delete_profile();
                        self.rebuild_cached_rows();
                        self.sound_queue.push("shell_menu_accept");
                    }
                    _ => {}
                }
            }
            // `MULTIPLAYER`: `HOST` checks `require_profile_for` before opening
            // `SET GAME OPTIONS` (`ScreenId::HostDialog`); `LAN` and `ONLINE`
            // open the corresponding server list.
            ScreenId::Multiplayer => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                let Some(row) = rows.get(idx) else { return };
                match row.id.as_str() {
                    // Hosting requires a non-default profile (`hasProfile()`),
                    // then pushes `SET GAME OPTIONS` (`ScreenId::HostDialog`).
                    "host" => {
                        if !self.require_profile_for(PendingMpAction::Host) {
                            return;
                        }
                        self.open_host_dialog();
                    }
                    // `LAN` opens the local discovery and direct-connection list.
                    "lan" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.open_multiplayer_list(MultiplayerKind::Lan, browser);
                    }
                    "online" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.open_multiplayer_list(MultiplayerKind::Online, browser);
                    }
                    _ => {}
                }
            }
            // `MultiplayerList`: handles privacy notice acceptance (`"notice"`),
            // list refresh (`"refresh"`), opening `DIRECT CONNECTION` (`"direct"`),
            // or joining the selected server (gated by `require_profile_for`).
            ScreenId::MultiplayerList(kind) => {
                let rows = self.rows_for(screen);
                let idx = self.selected_row_index(screen);
                let Some(row) = rows.get(idx) else { return };
                match row.id.as_str() {
                    // Accepting `"ACCEPT ONLINE PRIVACY NOTICE"` clears
                    // `mp_needs_notice` and populates the server rows.
                    "notice" => {
                        self.mp_needs_notice = false;
                        self.sync_from_browser(browser);
                        if self.mp_needs_notice {
                            // When the caller uses a `ServerBrowser` still in `Notice`
                            // state, clear `mp_needs_notice` and populate visible rows.
                            self.mp_needs_notice = false;
                            self.mp_servers = browser.rows().into_iter().cloned().collect();
                            self.rebuild_cached_rows();
                        }
                        self.sound_queue.push("shell_menu_accept");
                    }
                    // `REFRESH` / `RETRY` re-synchronizes the list from `browser`.
                    "refresh" => {
                        self.refresh_multiplayer_list(kind, browser);
                        self.sound_queue.push("shell_menu_accept");
                    }
                    // `DIRECT CONNECTION` opens the `host:port` input modal.
                    "direct" => {
                        self.sound_queue.push("shell_menu_enter");
                        self.push_screen(ScreenId::DirectConnect);
                    }
                    // Any other row id is a server id from `self.mp_servers`:
                    // select it in `browser`, verify a non-default profile via
                    // `require_profile_for`, and emit `ShellAction::LaunchMultiplayer`.
                    server_id => {
                        if let Some(server) =
                            self.mp_servers.iter().find(|s| s.id == server_id).cloned()
                        {
                            self.join_browser_server(server, kind, browser);
                        }
                    }
                }
            }
            // `DirectConnect`: validates `direct_connect_draft` via `direct_connect_entry`
            // and joins over `LAN` (or shows an error notice popup if invalid).
            ScreenId::DirectConnect => self.submit_direct(false),
            // `HostDialog`: Enter starts the hosted session with the form's choices.
            ScreenId::HostDialog => self.execute_host(),
            // The mod manager's keys are the client's (it owns the manager's model).
            ScreenId::Mods => {}
            ScreenId::Popup => {}
        }
    }

    /// Joins a server named by its address. Such an entry has no advertised playlist (its battle
    /// is a placeholder until the server names its own during admission), so nothing about the
    /// games it needs is read from it: the list's JOIN would take the placeholder for a server of
    /// the 2004 game and send a player who has only the 2005 game to add the other.
    pub fn join_direct_server(&mut self, server: ServerEntry, watch: bool) {
        if self.require_profile_for(PendingMpAction::Join(Box::new(server.clone()), MultiplayerKind::Lan, watch)) {
            self.launch_join(&server, MultiplayerKind::Lan, watch);
        }
    }

    /// The port box was edited. The text is kept as typed: the port the box shows is the port
    /// that is tried, or refused.
    pub fn direct_port_edited(&mut self, text: &str) {
        self.direct_port_draft = text.to_string();
        self.direct_field = 1;
    }

    /// Submit the address and choose a role before opening the authenticated connection.
    pub fn submit_direct(&mut self, watch: bool) {
        // Both boxes are read exactly as they are shown: nothing is dropped from either.
        let entry = parse_direct_target(&self.direct_connect_draft, &self.direct_port_draft)
            .map_err(|e| e.to_string())
            .and_then(|target| direct_connect_entry(&target.host_port_string()));
        match entry {
            Ok(server) => {
                self.stack.pop();
                self.rebuild_cached_rows();
                self.join_direct_server(server, watch);
            }
            Err(msg) => {
                self.sound_queue.push("shell_menu_error");
                self.popup = Some(PopupState::Notice { message: msg });
            }
        }
    }

    /// Opens the Host Server screen (`ScreenId::HostDialog`) with the host's
    /// saved settings and playlist. Keep the available battles in their saved
    /// order. Only an empty list starts with the ready-made selection.
    pub fn open_host_dialog(&mut self) {
        self.host_form = HostForm::default();
        if !self.mod_maps_pending {
            self.prepare_host_playlist();
        }
        self.sound_queue.push("shell_menu_enter");
        self.push_screen(ScreenId::HostDialog);
    }

    /// Drops the battles this computer cannot host, naming the first, and fills an empty list.
    pub(super) fn prepare_host_playlist(&mut self) {
        // A refreshed catalog can replace the selected entry while an editor is open.
        if self.host_form.scenario.take().is_some() {
            self.host_form.focus = 6;
        }
        // A saved form from before the Max Players setting existed gets the first-host count too.
        self.host_config.settings.entry("maxPlayers".to_string()).or_insert(FIRST_HOST_MAX_PLAYERS);
        let (swbf1, swbf2) = self.host_offers();
        let mut skipped = None;
        self.host_config.playlist.retain(|entry| {
            let available = swbf1.iter().chain(&swbf2).any(|battle| host::same_mission(entry, battle));
            if !available && skipped.is_none() {
                skipped = Some(host::rotation_entry(entry));
            }
            available
        });
        if let Some(id) = skipped {
            self.host_form.error = Some(format!("Skipped unavailable battle {id}. Check your games and mods."));
        }
        if self.host_config.playlist.is_empty() {
            let ready = match (swbf1.is_empty(), swbf2.is_empty()) {
                (false, false) => host::ReadyMade::Mixed,
                (true, false) => host::ReadyMade::AllSwbf2,
                _ => host::ReadyMade::AllSwbf1,
            };
            self.host_config.playlist = ready.build(&swbf1, &swbf2);
        }
        if swbf1.is_empty() && !swbf2.is_empty() {
            self.host_form.picker.family = GameFamily::Swbf2;
        }
    }

    /// Ensures the player has a custom profile (`name != "PLAYER 1"`) before
    /// hosting or joining multiplayer; if not, stores `action` and opens the
    /// profile editor with the multiplayer prompt message.
    ///
    /// Mirrors `requireProfile()`.
    fn require_profile_for(&mut self, action: PendingMpAction) -> bool {
        if has_profile(&self.profile.name) {
            return true;
        }
        self.pending_mp_after_profile = Some(action);
        self.profile.begin_edit(
            "Create a profile before playing multiplayer. Other players will see this name.",
        );
        self.sound_queue.push("shell_menu_enter");
        false
    }

    /// Show the failed battle in the editable list. The server's order may
    /// have been shuffled, so a position in its rotation is not enough.
    pub fn select_host_mission(&mut self, id: &str) {
        if let Some(index) = self.host_config.playlist.iter().position(|entry| host::rotation_entry(entry) == id) {
            self.host_form.page = None;
            self.host_control(HostControl::Entry(index));
        }
    }

    /// Builds a [`ServerEntry`] from `self.host_config` (its first battle is the
    /// playlist's first) and sets `pending_action = Some(ShellAction::LaunchMultiplayer(launch))`.
    pub fn execute_host(&mut self) {
        // A profile or mod refresh can change availability after the dialog opens.
        if let Some(id) = self.data.later_online.as_ref().and_then(|online| {
            self.host_config.playlist.iter().filter(|entry| entry.family == GameFamily::Swbf2)
                .map(host::rotation_entry).find(|id| !online.contains(id))
        }) {
            self.select_host_mission(&id);
            self.host_form.error = Some(format!("{id} is unavailable for multiplayer. Remove it or check Mods."));
            return;
        }
        if self.host_config.playlist.is_empty() {
            // An emptied playlist hosts the ready-made list of the games this host has, as the
            // screen opens with: the 2004 list for a host with the 2005 game alone was empty,
            // and the server then started on a 2004 battle he does not have.
            let (swbf1, swbf2) = self.host_offers();
            let ready = match (swbf1.is_empty(), swbf2.is_empty()) {
                (false, false) => host::ReadyMade::Mixed,
                (true, false) => host::ReadyMade::AllSwbf2,
                _ => host::ReadyMade::AllSwbf1,
            };
            self.host_config.playlist = ready.build(&swbf1, &swbf2);
        }
        if let Some(first) = self.host_config.playlist.first().cloned() {
            let era = first.era.clone().unwrap_or_else(|| "cw".to_string());
            self.host_config.side = if era == "gcw" { "all" } else { "rep" }.to_string();
            self.host_config.family = first.family;
            self.host_config.map = first.map;
            self.host_config.era = era;
            self.host_config.mode = first.mode;
        } else {
            self.host_config.family = GameFamily::Swbf1;
            self.host_config.map = "nab2".to_string();
        }
        let server = hosted_server_entry(&self.host_config);
        let mut launch = resolve_server_join(&server, MultiplayerKind::Lan, &self.profile.name);
        // The host joins its own locked server with the page's password: no prompt.
        launch.password = (!self.host_config.password.is_empty()).then(|| self.host_config.password.clone());
        self.sound_queue.push("shell_menu_accept");
        self.pending_action = Some(ShellAction::LaunchMultiplayer(launch));
    }

    /// Refreshes `browser` for `kind` (`LAN` or `ONLINE`) and pushes
    /// `ScreenId::MultiplayerList(kind)`.
    /// Both page and classic views dispatch through the same profile/join owner.
    pub fn join_browser_server(
        &mut self,
        server: ServerEntry,
        kind: MultiplayerKind,
        browser: &mut dyn ServerBrowserService,
    ) {
        self.join_browser_role(server, kind, browser, false);
    }

    pub fn join_browser_role(&mut self, server: ServerEntry, kind: MultiplayerKind,
        browser: &mut dyn ServerBrowserService, watch: bool) {
        browser.select(Some(&server.id));
        if watch && server.spectators.unavailable() { return; }
        // Every battle it plays needs a game this player has not prepared: JOIN
        // reads ADD BATTLEFRONT II and opens finding and preparing that game.
        if let JoinFor::NeedsGame(family) = join_for(&server, &ServerContract::current(), self.data.prepared_games()) {
            if !watch { self.add_game(family); return; }
        }
        if !self.require_profile_for(PendingMpAction::Join(Box::new(server.clone()), kind, watch)) {
            return;
        }
        self.launch_join(&server, kind, watch);
    }

    /// Joins `server` once the player has a profile, after the password prompt
    /// when its entry says it asks for one (nothing is remembered: every join
    /// of a locked server asks).
    fn launch_join(&mut self, server: &ServerEntry, kind: MultiplayerKind, watch: bool) {
        let mut launch = resolve_server_join(server, kind, &self.profile.name);
        launch.spectate = watch;
        if server.password {
            self.ask_password(launch, server.name.clone(), None);
            return;
        }
        self.sound_queue.push("shell_menu_accept");
        self.pending_action = Some(ShellAction::LaunchMultiplayer(launch));
    }

    fn open_multiplayer_list(
        &mut self,
        kind: MultiplayerKind,
        browser: &mut dyn ServerBrowserService,
    ) {
        self.refresh_multiplayer_list(kind, browser);
        self.push_screen(ScreenId::MultiplayerList(kind));
    }

    /// Synchronizes the multiplayer server list for `kind` from `browser`.
    pub fn refresh_multiplayer_list(
        &mut self,
        kind: MultiplayerKind,
        browser: &mut dyn ServerBrowserService,
    ) {
        // Switch `browser` between `Source::Lan` and `Source::Internet` if
        // needed before synchronizing its rows.
        let target_source = kind.to_source();
        if browser.source() != target_source {
            browser.set_source(target_source);
        }
        self.sync_from_browser(browser);
    }

    /// Handles a keyboard key event (`"Enter"`, `"Escape"`, `"ArrowUp"`,
    /// `"ArrowDown"`, `"ArrowLeft"`, `"ArrowRight"`, `"Delete"`, `"Backspace"`,
    /// or printable characters when editing a profile or direct-connect address).
    pub fn handle_key(
        &mut self,
        key: &str,
        ctrl: bool,
        meta: bool,
        alt: bool,
        browser: &mut dyn ServerBrowserService,
    ) -> bool {
        // 1. On the click gate (`ScreenId::Gate`), any non-modifier key that
        //    satisfies `gate::counts_as_press` unlocks into `ScreenId::Main`.
        if self.current_screen() == ScreenId::Gate {
            if crate::gate::counts_as_press("keydown", key, ctrl, meta, alt) {
                self.unlock_gate();
                return true;
            }
            return false;
        }

        // 2. While editing a profile callsign, route `Enter`, `Escape`,
        //    `Backspace`, and printable characters to `self.profile`.
        if self.profile.editing {
            if self.profile.edit_key(key) {
                return true;
            }
            match key {
                "Enter" => {
                    self.accept(browser);
                    return true;
                }
                "Escape" => {
                    self.back();
                    return true;
                }
                "Backspace" => {
                    self.profile.backspace();
                    self.sound_queue.push("shell_keyboard_backspace");
                    return true;
                }
                _ => {
                    // Append unmodified single-character keys to `profile.draft`.
                    if key.chars().count() == 1 && !ctrl && !meta && !alt {
                        if let Some(ch) = key.chars().next() {
                            self.profile.push_char(ch);
                            self.sound_queue.push("shell_keyboard_key");
                            return true;
                        }
                    }
                    return false;
                }
            }
        }

        // 3. On `DirectConnect`, its own keys go to `direct_key`; `Backspace` and
        //    printable characters edit the address or the port, whichever is focused.
        if self.current_screen() == ScreenId::DirectConnect {
            if self.direct_key(key, false) {
                return true;
            }
            if self.direct_field > 1 {
                return false;
            }
            match key {
                "Backspace" => {
                    if self.direct_field == 0 {
                        self.direct_connect_draft.pop();
                    } else {
                        self.direct_port_draft.pop();
                    }
                }
                _ if key.chars().count() == 1 && !ctrl && !meta && !alt => {
                    if self.direct_field == 0 {
                        self.direct_connect_draft.push_str(key);
                    } else {
                        self.direct_port_draft.push_str(key);
                    }
                }
                _ => return false,
            }
            return true;
        }

        // 4. Standard menu navigation keys (`bindMenuInput`):
        //    arrow keys / WASD move focus, `Enter`/`Space` accepts, `Escape`/`Backspace`
        //    goes back, and `Delete` removes the selected Instant Action entry.
        match key {
            "ArrowUp" | "w" | "W" => {
                self.move_vertical(-1);
                true
            }
            "ArrowDown" | "s" | "S" => {
                self.move_vertical(1);
                true
            }
            "ArrowLeft" | "a" | "A" => {
                self.move_horizontal(-1);
                true
            }
            "ArrowRight" | "d" | "D" => {
                self.move_horizontal(1);
                true
            }
            "Tab" if self.popup.is_some() => {
                self.move_horizontal(1);
                true
            }
            "Enter" | " " => {
                self.accept(browser);
                true
            }
            "Escape" | "Backspace" => {
                self.back();
                true
            }
            // `Delete` removes the highlighted playlist row in `INSTANT ACTION`.
            "Delete" if self.current_screen() == ScreenId::InstantAction => {
                self.ia_control(super::ia_setup::IaControl::Remove);
                true
            }
            _ => false,
        }
    }

    /// Resets the player profile to `DEFAULT_PLAYER_NAME` (`"PLAYER 1"`).
    pub fn reset_profile(&mut self) {
        self.profile.typed_default_name = false;
        self.profile.name = DEFAULT_PLAYER_NAME.to_string();
        self.rebuild_cached_rows();
    }
}

/// Convenience helper returning a default [`ServerBrowser`] configured with
/// the current network contract for callers and tests.
pub fn default_server_browser() -> ServerBrowser {
    ServerBrowser::default()
}

#[cfg(test)]
mod endpoint_tests {
    #[test]
    fn server_names_are_clipped_as_the_directory_counts() {
        let plain = "a".repeat(90);
        assert_eq!(clip_server_name(&plain).len(), 80);
        let wide = "\u{6226}".repeat(90);
        assert_eq!(clip_server_name(&wide).chars().count(), 80);
        // An emoji is two units: 39 of them and one more letter fill the 80.
        let astral = format!("{}xy", "\u{1F680}".repeat(39));
        assert_eq!(clip_server_name(&astral), format!("{}xy", "\u{1F680}".repeat(39)));
        let over = "\u{1F680}".repeat(41);
        assert_eq!(clip_server_name(&over).chars().count(), 40);
        assert_eq!(clip_server_name("Short"), "Short");
    }

    use super::*;
    #[test]
    fn lan_join_keeps_advertised_port_and_brackets_ipv6() {
        for address in ["127.0.0.1", "::1", "[::1]"] {
            let server = ServerEntry {
                address: Some(address.into()),
                port: Some(18461),
                ..ServerEntry::default()
            };
            let launch = resolve_server_join(&server, MultiplayerKind::Lan, "PLAYER TWO");
            assert_eq!(launch.port, Some(18461));
            assert_eq!(
                launch.direct_target().unwrap(),
                if address.contains(':') {
                    "[::1]:18461"
                } else {
                    "127.0.0.1:18461"
                }
            );
        }
    }

    #[test]
    fn internet_join_uses_listed_endpoints_ipv4_first() {
        let endpoint = |address: &str| bfe_online::browser::EndpointAddr {
            address: address.into(),
            port: 18452,
            ..Default::default()
        };
        let id = "ab".repeat(32);
        let mut server = ServerEntry {
            id: id.clone(),
            endpoints: vec![endpoint("2001:db8::44"), endpoint("203.0.113.44")],
            relay_policy: Some("never".into()),
            ..ServerEntry::default()
        };
        let launch = resolve_server_join(&server, MultiplayerKind::Online, "PLAYER TWO");
        assert_eq!(
            launch.direct_targets(),
            ["203.0.113.44:18452", "[2001:db8::44]:18452"]
        );
        assert_eq!(launch.listed_identity(), Some(id.as_str()));
        assert!(launch.targets_with_policy(true).is_empty());
        let mut manual = launch.clone();
        manual.kind = MultiplayerKind::Lan;
        assert_eq!(manual.targets_with_policy(true), launch.targets_with_policy(false));
        // A relay-only server lists nothing this client can join directly.
        server.relay_policy = Some("always".into());
        let launch = resolve_server_join(&server, MultiplayerKind::Online, "PLAYER TWO");
        assert!(launch.direct_targets().is_empty());
    }
}
