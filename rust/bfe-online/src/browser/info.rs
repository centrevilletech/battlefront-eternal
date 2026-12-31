//! Server compatibility, battle query sanitization, country/flag resolution,
//! sponsor sanitization, and `GAME INFO` panel description.

use std::collections::BTreeMap;

use bfe_family::owner::{self, Namespace, Owner, Owners, Verdict};
use bfe_family::GameFamily;

use super::{
    BattleSummary, GameInfo, MapCatalogEntry, PingQuality, PingState, RawSponsor, RotationItem, ServerContract,
    ServerEntry, SponsorInfo,
};

// Ports `compatible(server, contract)`:
//   (server?.simulation ?? contract.simulation) === contract.simulation &&
//   (server?.protocol ?? contract.protocol) === contract.protocol
// Also falls back to `server.contract` when a dedicated server nests its
// wire contract inside `/info` instead of repeating top-level fields.
// Servers that omit both top-level and nested contract metadata default to
// the client's own contract values so minimal LAN or development beacons are
// not falsely marked incompatible ("a server that doesn't say is taken at its
// word").
/// The revision number of a simulation contract name (`"bfe-sim-29"` -> 29).
pub fn sim_number(sim: &str) -> Option<u32> {
    sim.rsplit('-').next()?.parse().ok()
}

/// The badge after a row's name: why JOIN will not work, or empty.
pub fn row_tag(server: &ServerEntry, contract: &ServerContract) -> &'static str {
    if !same_version(server, contract) {
        "OTHER VERSION"
    } else if !server.playable() {
        "NOT AVAILABLE"
    } else {
        ""
    }
}

/// What a server's row says to this player about joining it, from the games
/// its playlist needs, the game of its current battle and the games the
/// player has prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinFor {
    /// The player can join and play its battles.
    Now,
    /// The player can join and sits out its battles of this game, which is
    /// not prepared (and plays the others).
    SitsOut(GameFamily),
    /// The player cannot join yet: every battle it plays is of this game,
    /// which is not prepared. ADD (see [`add_game_label`]) prepares it.
    NeedsGame(GameFamily),
    /// It runs another version of the program.
    OtherVersion,
    /// It names a game this build does not know, or two at once.
    Unknown,
}

/// The games a server's playlist needs, `[2004, 2005]`: each rotation entry's
/// game and its current battle's (an entry or battle that names none is the
/// 2004 game, as every released one). An entry naming a game this build does
/// not know adds nothing.
pub fn playlist_games(server: &ServerEntry) -> [bool; 2] {
    let mut games = [false; 2];
    let mut add = |owners: Owners<'_>| match owners.verdict() {
        Verdict::Unstated => games[0] = true,
        Verdict::One(Owner::Known(family)) => games[usize::from(family == GameFamily::Swbf2)] = true,
        Verdict::Two(first, other) => {
            for owner in [first, other] {
                if let Owner::Known(family) = owner {
                    games[usize::from(family == GameFamily::Swbf2)] = true;
                }
            }
        }
        Verdict::One(Owner::Unknown(_)) => {}
    };
    for item in &server.rotation {
        add(item.owners());
    }
    if server.battle.is_some() || server.rotation.is_empty() {
        add(server.listing_owners());
    }
    games
}

/// The game of a server's current battle, when its row names one this build
/// knows (a row that names none plays the 2004 game).
pub fn current_game(server: &ServerEntry) -> Option<GameFamily> {
    match server.family_reading() {
        super::FamilyReading::Known(family) => Some(family),
        _ => None,
    }
}

/// What the row says to a player who has prepared `prepared` (`[2004, 2005]`).
pub fn join_for(server: &ServerEntry, contract: &ServerContract, prepared: [bool; 2]) -> JoinFor {
    if !same_version(server, contract) {
        return JoinFor::OtherVersion;
    }
    let Some(listed) = current_game(server).filter(|_| server.playable()) else { return JoinFor::Unknown };
    let has = |family: GameFamily| prepared[usize::from(family == GameFamily::Swbf2)];
    let needs = playlist_games(server);
    let lacking = GameFamily::ALL.into_iter().find(|&family| needs[usize::from(family == GameFamily::Swbf2)] && !has(family));
    let plays_one = GameFamily::ALL.into_iter().any(|family| needs[usize::from(family == GameFamily::Swbf2)] && has(family));
    // A directory row may carry no battle (the directory leaves out what it cannot check, a 2005
    // battle among it): its playlist alone says what the player can do, never a guessed battle.
    let current = if server.battle.is_none() && !server.rotation.is_empty() { None } else { Some(listed) };
    match (current, lacking) {
        (Some(current), _) if !has(current) => {
            if plays_one { JoinFor::SitsOut(current) } else { JoinFor::NeedsGame(current) }
        }
        (None, Some(family)) if !plays_one => JoinFor::NeedsGame(family),
        (_, Some(family)) => JoinFor::SitsOut(family),
        (_, None) => JoinFor::Now,
    }
}

/// The neutral badge naming the games a playlist needs: `2004`, `2005` or
/// `2004 + 2005`.
pub fn games_badge(games: [bool; 2]) -> &'static str {
    match games {
        [true, true] => "2004 + 2005",
        [false, true] => "2005",
        _ => "2004",
    }
}

/// The badge after a row's name for this player: what stops or limits the
/// join, or empty.
pub fn join_tag(join: JoinFor) -> &'static str {
    match join {
        JoinFor::Now => "",
        JoinFor::SitsOut(GameFamily::Swbf2) => "SOME MAPS NEED BATTLEFRONT II",
        JoinFor::SitsOut(GameFamily::Swbf1) => "SOME MAPS NEED BATTLEFRONT (2004)",
        JoinFor::NeedsGame(GameFamily::Swbf2) => "NEEDS BATTLEFRONT II",
        JoinFor::NeedsGame(GameFamily::Swbf1) => "NEEDS BATTLEFRONT (2004)",
        JoinFor::OtherVersion => "OTHER VERSION",
        JoinFor::Unknown => "NOT AVAILABLE",
    }
}

/// The GAME INFO sentence for this player, said before joining.
pub fn join_sentence(join: JoinFor) -> String {
    match join {
        JoinFor::Now => "You can join.".into(),
        JoinFor::SitsOut(family) => format!(
            "You can join. Its {} maps are not prepared on this computer: you sit those battles out and play the others.",
            family.title()
        ),
        JoinFor::NeedsGame(family) => format!(
            "Every battle here is {}, which is not prepared on this computer. {} finds and prepares it.",
            family.title(),
            add_game_label(family)
        ),
        JoinFor::OtherVersion => "This server runs another version of Battlefront Eternal.".into(),
        JoinFor::Unknown => "This server runs a game this version does not know.".into(),
    }
}

/// The browser's JOIN button for a server whose every battle needs `family`,
/// not prepared on this computer: it opens finding and preparing that game.
pub fn add_game_label(family: GameFamily) -> &'static str {
    match family {
        GameFamily::Swbf2 => "ADD BATTLEFRONT II",
        GameFamily::Swbf1 => "ADD BATTLEFRONT (2004)",
    }
}

/// Whether JOIN can work: the same release, and a game this build can play
/// (every 2004 battle; see `ServerEntry::family_reading`).
pub fn compatible(server: &ServerEntry, contract: &ServerContract) -> bool {
    same_version(server, contract) && server.playable()
}

fn same_version(server: &ServerEntry, contract: &ServerContract) -> bool {
    let sim = server
        .simulation
        .as_deref()
        .or_else(|| {
            server
                .contract
                .as_ref()
                .map(|c| c.sim.as_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(contract.sim.as_str());
    let proto = server
        .protocol
        .or_else(|| {
            server
                .contract
                .as_ref()
                .map(|c| c.protocol)
                .filter(|&p| p != 0)
        })
        .unwrap_or(contract.protocol);
    sim == contract.sim && proto == contract.protocol
}

// Ports `battleParams(query)`: filters a
// raw query string down to the first valid occurrence of each allowed battle
// key (`map`, `side`, `mission`, `era`, `ai`, `seed`, `match`).
//
// Dedicated servers advertise battle queries in master listings, welcome
// packets, and map rotations. Filtering to this strict allowlist prevents an
// untrusted server operator from injecting engine flags (`noreload`, `shell`,
// or path traversal segments) into the client's launch parameters.
pub fn battle_params(query: Option<&str>) -> String {
    let Some(raw) = query else {
        return String::new();
    };
    let trimmed = raw.strip_prefix('?').unwrap_or(raw);
    if trimmed.is_empty() {
        return String::new();
    }
    let mut seen = Vec::<String>::new();
    let mut pairs = Vec::<(String, String)>::new();
    for part in trimmed.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        // Matches `!out.has(key)`: the first
        // valid value for a given key wins and later duplicates are ignored so
        // trailing parameters cannot override an earlier validated setting.
        if seen.iter().any(|existing| existing == k) {
            continue;
        }
        if valid_battle_param(k, v) {
            seen.push(k.to_string());
            pairs.push((k.to_string(), v.to_string()));
        }
    }
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

// Enforces the per-key regexes in `BATTLE_KEYS`:
// - `map`, `side`, `mission`: `/^[a-z0-9_-]{1,64}$/i` (alphanumeric, `_`, `-`)
// - `era`: `/^(cw|gcw)$/` (Clone Wars or Galactic Civil War)
// - `ai`: `/^(classic|off)$/` (bot fill mode)
// - `seed`: `/^\d{1,10}$/` (deterministic PRNG seed)
// - `match`: `/^[a-f0-9]{32}$/` (128-bit lowercase hex match token)
fn valid_battle_param(key: &str, value: &str) -> bool {
    match key {
        "map" | "side" | "mission" => {
            (1..=64).contains(&value.len())
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }
        "era" => matches!(value, "cw" | "gcw"),
        "ai" => matches!(value, "classic" | "off"),
        "seed" => (1..=10).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit()),
        "match" => {
            value.len() == 32
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        _ => false,
    }
}

// Builds a deterministic `BTreeMap` of validated launch parameters from a
// structured `BattleSummary` when a server entry provides structured battle
// metadata instead of (or in addition to) a raw query string.
// Reuses `valid_battle_param` so structured fields obey the same identifier
// and enum constraints as raw query strings.
pub fn battle_summary_params(battle: Option<&BattleSummary>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let b = battle.cloned().unwrap_or_default();
    if !b.map.is_empty() && valid_battle_param("map", &b.map) {
        out.insert("map".to_string(), b.map);
    }
    if !b.side.is_empty() && valid_battle_param("side", &b.side) {
        out.insert("side".to_string(), b.side);
    }
    if !b.era.is_empty() && valid_battle_param("era", &b.era) {
        out.insert("era".to_string(), b.era);
    }
    if !b.mode.is_empty() {
        out.insert("mode".to_string(), b.mode);
    }
    if let Some(bots) = b.bots {
        out.insert("ai".to_string(), if bots { "classic" } else { "off" }.to_string());
    }
    out
}

// Ports `errorText(error)`: strips the desktop host's
// `"Error invoking remote method '...': "` IPC wrapper prefix and any leading
// JavaScript error constructor prefix (`"Error: "`, `"TypeError: "`, etc.) so
// the player sees only the actionable failure sentence in the client banner.
pub fn error_text(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("Error invoking remote method '") {
        if let Some((_, after_quote)) = rest.split_once("': ") {
            s = after_quote.trim();
        }
    }
    if let Some((prefix, rest)) = s.split_once(": ") {
        if prefix.ends_with("Error") && prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
            s = rest.trim();
        }
    }
    s.to_string()
}

// Ports `ERAS` lookup in `src/shell/server-browser.js` (`cw` -> `"CLONE WARS"`,
// `gcw` -> `"GALACTIC CIVIL WAR"`). Unknown non-empty era identifiers fall back
// to uppercase so custom or future era codes still render legibly in chips.
pub fn era_label(era: &str) -> String {
    match era {
        "cw" => "CLONE WARS".to_string(),
        "gcw" => "GALACTIC CIVIL WAR".to_string(),
        "" => String::new(),
        other => other.to_ascii_uppercase(),
    }
}

// Ports `MODES` lookup in `src/shell/server-browser.js` (`conquest` ->
// `"CONQUEST"`), defaulting empty mode strings to `"CONQUEST"` and uppercasing
// any other mode identifier for badge display.
pub fn mode_label(mode: &str) -> String {
    match mode {
        "conquest" | "" => "CONQUEST".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

// Resolves a map slug (`nab2`, `hot1`, ...) against the client's known map
// catalog (`this.maps.find(entry => entry.id === next)` in
// `src/shell/server-browser-view.js`), falling back to the uppercased slug when
// the map is not in the local catalog or `"UNKNOWN"` when empty.
pub fn map_name(id: &str, maps: &[MapCatalogEntry]) -> String {
    if let Some(found) = maps.iter().find(|m| m.id == id) {
        return found.name.clone();
    }
    if !id.is_empty() {
        id.to_ascii_uppercase()
    } else {
        "UNKNOWN".to_string()
    }
}

// Ports `uptimeText(seconds)`: formats a
// server's uptime in seconds into compact `"XD YH"`, `"XH YM"`, or `"XM"` text
// for the `UP FOR` fact in `GAME INFO`, clamping sub-minute uptimes to `"1M"`.
pub fn uptime_text(seconds: Option<u64>) -> String {
    let Some(secs) = seconds else {
        return String::new();
    };
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}D {hours}H")
    } else if hours > 0 {
        format!("{hours}H {minutes}M")
    } else {
        format!("{}M", minutes.max(1))
    }
}

// Ports `countryOf(location)`
// (`/,\s*([A-Z]{2})$/.exec(String(location || "").trim())?.[1] || ""`, e.g.
// `"Alabama, US"` -> `"US"`), and falls back to `server.country` when the
// master or server provides an explicit two-letter ISO 3166-1 alpha-2 code.
pub fn country_of(server: &ServerEntry) -> String {
    let loc = server.location.trim();
    if let Some((_, tail)) = loc.rsplit_once(',') {
        let code = tail.trim();
        if is_two_ascii_upper(code) {
            return code.to_string();
        }
    }
    let direct = server.country.trim();
    if is_two_ascii_upper(direct) {
        return direct.to_string();
    }
    String::new()
}

// Ports `flagOf(location)`: maps a
// two-letter uppercase ISO country code (either passed directly as `"US"` or
// extracted from the trailing `", US"` suffix of a location string) to its pair
// of Unicode Regional Indicator Symbol letters (`U+1F1E6`..=`U+1F1FF`).
pub fn flag_of(country_or_location: &str) -> String {
    let code = if is_two_ascii_upper(country_or_location.trim()) {
        country_or_location.trim()
    } else if let Some((_, tail)) = country_or_location.trim().rsplit_once(',') {
        let trimmed = tail.trim();
        if is_two_ascii_upper(trimmed) {
            trimmed
        } else {
            return String::new();
        }
    } else {
        return String::new();
    };
    // Regional Indicator Symbol Letter A starts at U+1F1E6; adding `byte - b'A'`
    // maps each ASCII uppercase letter of the 2-char ISO country code to its
    // regional indicator scalar so font shapers render the country flag glyph.
    let bytes = code.as_bytes();
    let (Some(first), Some(second)) = (
        char::from_u32(0x1F1E6 + u32::from(bytes[0] - b'A')),
        char::from_u32(0x1F1E6 + u32::from(bytes[1] - b'A')),
    ) else {
        return String::new();
    };
    let mut out = String::with_capacity(8);
    out.push(first);
    out.push(second);
    out
}

// Checks that `s` is an exact two-byte ASCII uppercase ISO 3166-1 alpha-2
// code (`"AA"`..=`"ZZ"`), which guarantees `b - b'A'` is in `0..=25` when
// computing regional indicator code points.
fn is_two_ascii_upper(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase())
}

// Ports `quality(ms)` signal bar levels:
// 4 bars (`Good`) under 60ms, 3 (`Fair`) under 100ms, 2 (`Slow`) under 160ms,
// 1 (`Poor`) at or above 160ms, and 0 (`Dead`, displayed as `"-"`) when no TCP
// probe answered.
pub fn ping_quality(latency_ms: Option<u32>) -> (PingQuality, String) {
    match latency_ms {
        None => (PingQuality::Dead, "-".to_string()),
        Some(ms) if ms < 60 => (PingQuality::Good, format!("{ms} MS")),
        Some(ms) if ms < 100 => (PingQuality::Fair, format!("{ms} MS")),
        Some(ms) if ms < 160 => (PingQuality::Slow, format!("{ms} MS")),
        Some(ms) => (PingQuality::Poor, format!("{ms} MS")),
    }
}

/// The list's PING cell: the measured milliseconds, or in words why there are none.
pub fn ping_text(server: &ServerEntry) -> String {
    match (server.latency_ms, server.ping) {
        (Some(ms), PingState::Earlier) => format!("~{ms}"),
        (Some(ms), _) => ms.to_string(),
        (None, PingState::NoAnswer) => "NO ANSWER".to_string(),
        (None, PingState::Off) => "OFF".to_string(),
        (None, _) => "\u{2026}".to_string(),
    }
}

// A missed ping cannot establish whether a join would succeed.
fn ping_fact(server: &ServerEntry) -> String {
    match (server.latency_ms, server.ping) {
        (Some(_), _) => format!("{} MS", ping_text(server)),
        (None, PingState::NoAnswer) => "NO ANSWER".to_string(),
        (None, PingState::Off) => "OFF (BROWSER PRIVACY)".to_string(),
        (None, _) => "CHECKING".to_string(),
    }
}

// Validates and formats optional hosting sponsor attribution for the `GAME INFO`
// panel (`"Hosting Generously Donated By"`).
// Trims and caps the operator-supplied sponsor name to 60 characters and
// restricts both site and logo URLs to clean `https://` links without embedded
// credentials or whitespace.
pub fn clean_sponsor(raw: Option<&RawSponsor>) -> Option<SponsorInfo> {
    let raw = raw?;
    let trimmed_name = raw.name.trim();
    if trimmed_name.is_empty() {
        return None;
    }
    let name: String = trimmed_name.chars().take(60).collect();
    let url_parts = raw.url.as_deref().and_then(clean_https_url);
    let logo = raw
        .logo
        .as_deref()
        .and_then(clean_https_url)
        .map(|(href, _)| href);
    let (url, display_link) = match url_parts {
        Some((href, display)) => (Some(href), Some(display)),
        None => (None, None),
    };
    Some(SponsorInfo {
        name,
        url,
        logo,
        display_link,
    })
}

// Sanitizes an untrusted sponsor URL into a canonical `https://` `href` and a
// compact human-readable `display` label (`hostname + pathname + " ↗"`, with
// leading `"www."` and trailing `"/"` stripped, matching
// `site.hostname.replace(/^www\./, "") + site.pathname.replace(/\/$/, "")`).
// Rejects non-HTTPS schemes, URLs over 240 bytes, userinfo (`@`), and
// whitespace so sponsor links cannot execute `javascript:`/`data:` URIs or
// spoof hostnames.
fn clean_https_url(value: &str) -> Option<(String, String)> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 240 {
        return None;
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))?;
    let (authority, path_and_more) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return None;
    }
    // Normalize the authority to lowercase and strip any explicit `:port` suffix
    // when computing `host_only` (preserving bracketed IPv6 literals) so the
    // display label shows the clean hostname while `href` keeps the full authority.
    let host_port = authority.to_ascii_lowercase();
    let host_only = if host_port.starts_with('[') {
        host_port.split(']').next()?.to_string() + "]"
    } else {
        host_port.split(':').next()?.to_string()
    };
    if host_only.is_empty() {
        return None;
    }
    let normalized_path = if path_and_more.is_empty() {
        "/".to_string()
    } else if path_and_more.starts_with('/') {
        path_and_more.to_string()
    } else {
        format!("/{path_and_more}")
    };
    let href = format!("https://{host_port}{normalized_path}");
    let pathname = normalized_path
        .split(['?', '#'])
        .next()
        .unwrap_or("/")
        .trim_end_matches('/');
    let display_host = host_only.strip_prefix("www.").unwrap_or(&host_only);
    let display = format!("{display_host}{pathname} \u{2197}");
    Some((href, display))
}

// The NEXT caption of a rotation entry. A 2004 entry shows the released caption,
// `map_name` of its id, except that a title the catalog has for the map its
// server plays under another id (`RotationItem::played_id`) is shown instead,
// and a player whose catalog lacks the map reads the 2004 game's own title.
// An entry of the 2005 game is looked up by its qualified id (a bare id its
// `family` member gives to that game too, never as a 2004 map); a player who
// has not prepared that map reads the game's own title, a map the game does
// not have its id and the game's year (`TAT2 (2005)`); its mode follows in the
// game's words (`MOS EISLEY, ASSAULT`). An id of another shape keeps the
// released caption. An entry naming a game this build does not know, or two
// games, takes no title.
/// The title of a server's current battle when it is a 2005 battle: the
/// player's prepared title of that map, else the server's title unless it is
/// only the map's id (a server whose 2005 data names no map publishes the id),
/// else the game's own title, else the id. `None` for any other battle, whose
/// title stays the released one.
pub fn swbf2_battle_title(server: &ServerEntry, maps: &[MapCatalogEntry]) -> Option<String> {
    if current_game(server) != Some(GameFamily::Swbf2) {
        return None;
    }
    let battle = server.battle.as_ref()?;
    let bare = bfe_family::swbf2::bare_map(&battle.map).unwrap_or(&battle.map);
    let published = battle.map_name.trim();
    maps.iter()
        .find(|m| m.id == battle.map)
        .map(|m| m.name.clone())
        .or_else(|| (!published.is_empty() && published != battle.map && published != bare).then(|| published.to_string()))
        .or_else(|| bfe_family::swbf2::map_title(bare).map(str::to_ascii_uppercase))
        .or_else(|| (!bare.is_empty()).then(|| bare.to_ascii_uppercase()))
}

fn next_caption(item: &RotationItem, maps: &[MapCatalogEntry]) -> String {
    let Some(id) = item.map_id() else {
        return "-".to_string();
    };
    match item.owners().verdict() {
        Verdict::Unstated | Verdict::One(Owner::Known(GameFamily::Swbf1)) => item
            .played_id()
            .and_then(|played| maps.iter().find(|m| m.id == played))
            .filter(|found| found.title_resolved)
            .map(|found| found.name.clone())
            .or_else(|| {
                // A player without the 2004 game's titles reads the game's own.
                (!maps.iter().any(|m| m.id == id))
                    .then(|| bfe_family::swbf1::map_title(id).or_else(|| item.played_id().and_then(bfe_family::swbf1::map_title)))
                    .flatten()
                    .map(str::to_ascii_uppercase)
            })
            .unwrap_or_else(|| map_name(id, maps)),
        Verdict::One(Owner::Known(GameFamily::Swbf2)) => {
            let qualified = match owner::namespace(id) {
                Namespace::Bare => GameFamily::Swbf2.qualify(id),
                Namespace::Family(_) | Namespace::Other => id.to_string(),
            };
            // Only a well-formed 2005 entry is named by the game's words; any other
            // keeps the released caption.
            let named = match item {
                RotationItem::Slug(slug) => bfe_family::swbf2::Entry::parse_complete(slug)
                    .or_else(|| bfe_family::swbf2::Entry::parse_short(slug))
                    .map(|entry| (entry.map, Some(entry.mode))),
                RotationItem::Entry { mode, .. } => bfe_family::swbf2::bare_map(&qualified)
                    .filter(|bare| bfe_family::swbf2::valid_field(bare))
                    .map(|bare| (bare.to_string(), Some(mode.clone()).filter(|m| !m.is_empty()))),
            };
            let Some((bare, mode)) = named else {
                return map_name(id, maps);
            };
            let title = maps
                .iter()
                .find(|m| m.id == qualified)
                .map(|found| found.name.clone())
                .or_else(|| bfe_family::swbf2::map_title(&bare).map(str::to_ascii_uppercase))
                .unwrap_or_else(|| format!("{} (2005)", bare.to_ascii_uppercase()));
            match mode.as_deref().and_then(bfe_family::swbf2::mode_name) {
                Some(mode) => format!("{title}, {}", mode.to_ascii_uppercase()),
                None => title,
            }
        }
        Verdict::One(Owner::Unknown(_)) | Verdict::Two(..) => id.to_ascii_uppercase(),
    }
}

// Ports `ServersView.describe(server)`:
// assembles the complete `GAME INFO` inspector view model for the selected
// server, including map flyover caption, uppercase mode/era/bot/team chips,
// the 8 ordered `<dl>` fact pairs (`PLAYERS`, `PING`, `LOCATION`, `NEXT`,
// `ROTATION`, `UP FOR`, `VERSION`, `LINK`), and sanitized sponsor metadata.
pub fn describe_server(
    server: &ServerEntry,
    maps: &[MapCatalogEntry],
    contract: &ServerContract,
) -> GameInfo {
    let ok = compatible(server, contract);
    let battle = server.battle.as_ref();
    let map_id = battle.map(|b| b.map.as_str()).unwrap_or("");
    // Prefer the server's explicit `battle.mapName` caption when non-empty;
    // otherwise look up the map's display title in `maps` (`server.battle?.mapName
    // || map?.name || ""`).
    // A 2005 battle's title: see `swbf2_battle_title`.
    let preview_caption = swbf2_battle_title(server, maps).or_else(|| battle
        .and_then(|b| {
            let trimmed = b.map_name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .or_else(|| {
            maps.iter()
                .find(|m| m.id == map_id)
                .map(|m| m.name.clone())
        }))
        .unwrap_or_default();

    // Build the 4 optional rule chips shown under the server description in
    // mode, era, bot fill policy, and team
    // assignment policy. Top-level server flags take precedence over nested
    // `battle` summary flags when both are present.
    let mut chips = Vec::with_capacity(4);
    if let Some(policy) = &server.moderation {
        if policy.verified_only { chips.push("VERIFIED ONLY".into()); }
        if policy.share_reports { chips.push("REPORT CLIPS".into()); }
    }
    let mode_str = battle.map(|b| b.mode.as_str()).unwrap_or("");
    if !mode_str.is_empty() {
        chips.push(mode_label(mode_str));
    }
    let era_str = battle.map(|b| b.era.as_str()).unwrap_or("");
    let era_chip = era_label(era_str);
    if !era_chip.is_empty() {
        chips.push(era_chip);
    }
    let bots_flag = server.bots.or_else(|| battle.and_then(|b| b.bots));
    if let Some(bots) = bots_flag {
        chips.push(if bots {
            "BOTS FILL TEAMS".to_string()
        } else {
            "NO BOTS".to_string()
        });
    }
    let auto_teams_flag = server
        .auto_assign_teams
        .or_else(|| battle.and_then(|b| b.auto_assign_teams));
    if let Some(auto_teams) = auto_teams_flag {
        chips.push(if auto_teams {
            "TEAMS ASSIGNED".to_string()
        } else {
            "PICK YOUR TEAM".to_string()
        });
    }
    // The host's damage rules, in the 2004 options screen's words: said only by a server that
    // announces them.
    if let Some(on) = server.friendly_fire.or_else(|| battle.and_then(|b| b.friendly_fire)) {
        chips.push(if on { "TEAM DAMAGE ON" } else { "TEAM DAMAGE OFF" }.to_string());
    }
    match server.spawn_protection {
        Some(0) => chips.push("SPAWN PROTECTION OFF".to_string()),
        Some(seconds @ 1..=10) => chips.push(format!("SPAWN PROTECTION {seconds} S")),
        _ => {}
    }
    // A Battlefront II spawn wave other than the game's 15 s.
    match server.spawn_wave {
        Some(0) => chips.push("SPAWN AT ONCE".to_string()),
        Some(seconds @ 1..=30) if seconds != 15 => chips.push(format!("SPAWN WAVES {seconds} S")),
        _ => {}
    }
    // The optional gameplay rules its battle is played by.
    for rule in crate::gameplay_rules::in_query(server.query.as_deref().unwrap_or_default()) {
        chips.push(rule.label().to_uppercase());
    }
    if !server.mods.is_empty() {
        chips.push("MODS".to_string());
    }
    if server.allow_client_mods == Some(false) {
        chips.push("NO CLIENT MODS".to_string());
    }

    let country = country_of(server);
    let flag = flag_of(&country);

    // In `src/shell/server-browser-view.js`, `rotation[1]` is the upcoming
    // battle in the server's rotation queue (`rotation[0]` is the current
    // battle); a single-entry rotation repeats `"SAME BATTLE"`.
    let next_battle = if let Some(second) = server.rotation.get(1) {
        next_caption(second, maps)
    } else if server.rotation.len() == 1 {
        "SAME BATTLE".to_string()
    } else {
        "-".to_string()
    };

    // Singular/plural `"1 BATTLE"` vs `"N BATTLES"` matches
    // `${rotation.length} ${rotation.length === 1 ? "BATTLE" : "BATTLES"}` in
    // `src/shell/server-browser-view.js`, or `"-"` when no rotation is listed.
    let rotation_len = server.rotation.len();
    let rotation_text = if rotation_len > 0 {
        format!(
            "{rotation_len} {}",
            if rotation_len == 1 {
                "BATTLE"
            } else {
                "BATTLES"
            }
        )
    } else {
        "-".to_string()
    };

    let up = uptime_text(server.uptime);
    let up_text = if up.is_empty() { "-".to_string() } else { up };

    // Compatible servers display `"SIM <number> ✓"` (extracting the simulation
    // revision digits, e.g. `"bfe-sim-1"` -> `"SIM 1 ✓"`), whereas mismatched
    // servers display `"UPDATE TO JOIN"`.
    let sim_source = server
        .simulation
        .as_deref()
        .or_else(|| server.contract.as_ref().map(|c| c.sim.as_str()))
        .unwrap_or(contract.sim.as_str());
    // A mismatch says which side is behind: a newer server needs a game update, an older
    // one cannot be joined until it updates itself.
    let version_text = if same_version(server, contract) && !ok {
        "NOT AVAILABLE".to_string()
    } else if ok {
        let digits: String = sim_source.chars().filter(|ch| ch.is_ascii_digit()).collect();
        let sim_num = if digits.is_empty() { "?" } else { &digits };
        format!("SIM {sim_num} \u{2713}")
    } else {
        match (sim_number(sim_source), sim_number(&contract.sim)) {
            (Some(theirs), Some(ours)) if theirs < ours => format!("OLDER SERVER (SIM {theirs})"),
            (Some(theirs), Some(ours)) if theirs > ours => format!("UPDATE TO JOIN (SIM {theirs})"),
            _ => "UPDATE TO JOIN".to_string(),
        }
    };

    // Maps `relayPolicy` and `address` to the `LINK` fact in `GAME INFO`:
    // `"always"` -> `"RELAYED"`, `"never"` -> `"DIRECT"`, LAN/direct entries
    // with an explicit IP -> `"LAN"`, and `"auto"`/default -> `"DIRECT OR RELAY"`.
    // A listing without an address is joined through the master (hole
    // punching, then the relay), so "auto" is DIRECT OR RELAY.
    let link_text = match server.relay_policy.as_deref() {
        Some("always") => "RELAYED",
        Some("never") => "DIRECT",
        _ if server.address.is_some() => "LAN",
        _ => "DIRECT OR RELAY",
    }
    .to_string();

    let loc_trimmed = server.location.trim();
    let location_fact = if loc_trimmed.is_empty() {
        "UNKNOWN".to_string()
    } else {
        loc_trimmed.to_string()
    };

    // Preserve the exact 8-item `<dl class="bfe-facts">` order expected by the
    // 3-column `GAME INFO` grid.
    let facts = vec![
        (
            "PLAYERS",
            format!("{} OF {}", server.players, server.max_players),
        ),
        ("PING", ping_fact(server)),
        ("LOCATION", location_fact),
        ("NEXT", next_battle),
        ("ROTATION", rotation_text),
        ("UP FOR", up_text),
        ("VERSION", version_text),
        ("LINK", link_text),
    ];

    GameInfo {
        map_id: map_id.to_string(),
        preview_caption,
        compatible: ok,
        country,
        flag,
        chips,
        facts,
        sponsor: clean_sponsor(server.sponsor.as_ref()),
    }
}

#[cfg(test)]
mod join_tests {
    use super::*;

    fn row(text: &str) -> ServerEntry {
        serde_json::from_str(text).unwrap()
    }

    // GAME INFO names an optional gameplay rule only while the server's battle has it on.
    #[test]
    fn game_info_names_the_optional_gameplay_rules_that_are_on() {
        for rule in crate::gameplay_rules::Rule::ALL {
            let label = rule.label().to_uppercase();
            for (query, on) in [("", false), ("?map=nab2", false), (&format!("?map=nab2&{}=1", rule.key()), true), (&format!("?map=nab2&{}=0", rule.key()), false)] {
                let server = row(&serde_json::json!({"id": "a", "battle": {"map": "nab2"}, "query": query}).to_string());
                let info = describe_server(&server, &[], &ServerContract::current());
                assert_eq!(info.chips.contains(&label), on, "{query}");
            }
        }
    }

    // GAME INFO says the host's damage rules a server announces, and nothing for one that does not.
    #[test]
    fn game_info_says_the_hosts_damage_rules() {
        let chips = |text: &str| describe_server(&row(text), &[], &ServerContract::current()).chips;
        let said = |chips: &[String], chip: &str| chips.iter().any(|c| c == chip);
        let old = chips(r#"{"id":"a","battle":{"map":"nab2"}}"#);
        assert!(!old.iter().any(|c| c.starts_with("TEAM DAMAGE") || c.starts_with("SPAWN PROTECTION")));
        let off = chips(r#"{"id":"a","battle":{"map":"nab2"},"friendlyFire":false,"spawnProtection":0}"#);
        assert!(said(&off, "TEAM DAMAGE OFF") && said(&off, "SPAWN PROTECTION OFF"));
        let on = chips(r#"{"id":"a","battle":{"map":"nab2"},"friendlyFire":true,"spawnProtection":5}"#);
        assert!(said(&on, "TEAM DAMAGE ON") && said(&on, "SPAWN PROTECTION 5 S"));
        // A 2005 spawn wave is said only when it is not the game's 15 s.
        let wave = |s: u8| chips(&format!(r#"{{"id":"a","battle":{{"map":"nab2"}},"spawnWave":{s}}}"#));
        assert!(!wave(15).iter().any(|c| c.starts_with("SPAWN")));
        assert!(said(&wave(5), "SPAWN WAVES 5 S") && said(&wave(0), "SPAWN AT ONCE"));
        // Out-of-range in-memory rule values never render chips.
        let bogus = ServerEntry {
            id: "a".into(),
            spawn_protection: Some(255),
            spawn_wave: Some(255),
            ..ServerEntry::default()
        };
        let bogus_chips = describe_server(&bogus, &[], &ServerContract::current()).chips;
        assert!(!bogus_chips.iter().any(|c| c.starts_with("SPAWN")), "{bogus_chips:?}");
    }

    // A row tells this player, before joining: the games its playlist needs,
    // and whether they join and play, join and sit out one game's battles
    // (the one not prepared), cannot join until they prepare the game
    // every battle needs, or cannot join another version or an unknown game.
    #[test]
    fn a_row_says_which_games_it_needs_and_what_this_player_can_do() {
        use GameFamily::{Swbf1, Swbf2};
        let contract = ServerContract::current();
        let only_2004 = row(r#"{"id":"a","rotation":["swbf1/nab2:rep:conquest"],"battle":{"map":"nab2"}}"#);
        let only_2005 = row(r#"{"id":"b","rotation":["swbf2/tat2:gcw:eli"],"battle":{"family":"swbf2","map":"swbf2/tat2"}}"#);
        let mixed = row(r#"{"id":"c","rotation":["nab2:rep",{"map":"swbf2/spa6","era":"cw","mode":"ass","family":"swbf2"}],"battle":{"map":"nab2"}}"#);
        let mixed_now_2005 = row(r#"{"id":"d","rotation":["nab2:rep","swbf2/spa6:cw:ass"],"battle":{"family":"swbf2","map":"swbf2/spa6"}}"#);
        let released = row(r#"{"id":"e","battle":{"map":"kas2"}}"#);
        assert_eq!([&only_2004, &only_2005, &mixed, &mixed_now_2005, &released].map(|r| games_badge(playlist_games(r))),
            ["2004", "2005", "2004 + 2005", "2004 + 2005", "2004"]);
        assert_eq!([&only_2004, &only_2005, &mixed, &mixed_now_2005].map(current_game),
            [Some(Swbf1), Some(Swbf2), Some(Swbf1), Some(Swbf2)]);
        let table = [
            (&only_2004, [true, false], JoinFor::Now), (&only_2004, [false, true], JoinFor::NeedsGame(Swbf1)),
            (&only_2005, [true, false], JoinFor::NeedsGame(Swbf2)), (&only_2005, [false, true], JoinFor::Now),
            (&mixed, [true, false], JoinFor::SitsOut(Swbf2)), (&mixed, [false, true], JoinFor::SitsOut(Swbf1)),
            (&mixed, [true, true], JoinFor::Now), (&mixed_now_2005, [true, false], JoinFor::SitsOut(Swbf2)),
            (&released, [true, false], JoinFor::Now),
        ];
        for (server, prepared, join) in table {
            assert_eq!(join_for(server, &contract, prepared), join, "{} with {prepared:?}", server.id);
        }
        // A directory row without its battle (the directory left it out): the playlist decides.
        let listed_2005 = row(r#"{"id":"j","rotation":["swbf2/tat2:gcw:eli"]}"#);
        let listed_mixed = row(r#"{"id":"k","rotation":["swbf1/nab2:rep:conquest","swbf2/tat2:gcw:eli"]}"#);
        assert_eq!(join_for(&listed_2005, &contract, [true, false]), JoinFor::NeedsGame(Swbf2));
        assert_eq!(join_for(&listed_2005, &contract, [false, true]), JoinFor::Now);
        assert_eq!(join_for(&listed_mixed, &contract, [true, false]), JoinFor::SitsOut(Swbf2));
        assert_eq!(join_for(&listed_mixed, &contract, [false, true]), JoinFor::SitsOut(Swbf1));
        assert_eq!(join_for(&listed_mixed, &contract, [true, true]), JoinFor::Now);
        let other = row(r#"{"id":"f","simulation":"bfe-sim-1","protocol":1,"battle":{"map":"nab2"}}"#);
        assert_eq!(join_for(&other, &contract, [true, true]), JoinFor::OtherVersion);
        let unknown = row(r#"{"id":"g","battle":{"family":"swbf9","map":"kam1"}}"#);
        assert_eq!(join_for(&unknown, &contract, [true, true]), JoinFor::Unknown);
        assert_eq!(join_tag(JoinFor::SitsOut(Swbf2)), "SOME MAPS NEED BATTLEFRONT II");
        assert_eq!(join_tag(JoinFor::NeedsGame(Swbf2)), "NEEDS BATTLEFRONT II");
        assert!(join_sentence(JoinFor::SitsOut(Swbf2)).contains("Battlefront II (2005) maps are not prepared"));
        // A 2005 battle is named by the player's title, else the server's (not a
        // bare id), else the game's own; a 2004 battle keeps its released title.
        let published_id = row(r#"{"id":"h","battle":{"family":"swbf2","map":"swbf2/tat2","mapName":"swbf2/tat2"}}"#);
        assert_eq!(swbf2_battle_title(&published_id, &[]).as_deref(), Some("MOS EISLEY"));
        let mine = [MapCatalogEntry::new("swbf2/tat2", "MY MOS EISLEY")];
        assert_eq!(swbf2_battle_title(&published_id, &mine).as_deref(), Some("MY MOS EISLEY"));
        let titled = row(r#"{"id":"i","battle":{"family":"swbf2","map":"swbf2/zzz9","mapName":"Far Moon"}}"#);
        assert_eq!(swbf2_battle_title(&titled, &[]).as_deref(), Some("Far Moon"));
        assert_eq!(swbf2_battle_title(&only_2004, &[]), None);
        // A server every battle of which needs a game not prepared: JOIN becomes ADD, said in GAME INFO.
        assert_eq!(add_game_label(Swbf2), "ADD BATTLEFRONT II");
        assert!(join_sentence(JoinFor::NeedsGame(Swbf2)).ends_with("ADD BATTLEFRONT II finds and prepares it."));
    }
}
