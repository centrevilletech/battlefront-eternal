//! Optional mod metadata carried in server `/info` replies and directory listings.
//!
//! Unmodded servers omit these fields completely so older clients and servers
//! see byte-identical JSON payloads.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// One active mod advertised by a dedicated server in `/info` and directory listings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerModInfo {
    /// Stable lowercase slug identifier (matching `bfe-mod.json`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Author-supplied version string, if any.
    #[serde(default)]
    pub version: String,
    /// Mod authors credited in the join dialog.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Prepared gameplay hash or archive SHA-256 declared by the server.
    #[serde(default)]
    pub content_hash: String,
    /// Download or archive size in bytes (stored as exact integer `f64`).
    #[serde(default, serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub size_bytes: f64,
    /// Credential-free `https://` source URL where the player can obtain the mod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// The ids of the maps the mod adds that the server's rotation can play (a 2005 map's
    /// bare id), so a player without it is told which mod a battle needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<String>,
    /// Credential-free `https://` page the mod is got from by hand (its author's page), for a
    /// mod with no direct download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    /// The mod replaces some of the game's own files, so every battle of the rotation reads
    /// it, not only the battles on maps it adds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replaces: bool,
    /// The missions of the server's rotation (`swbf2/tat2:gcw:con`) that play with the mod as
    /// they do without it (their gameplay fingerprints are equal): there it changes only looks
    /// and sounds, and a player without it joins with the game's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub same_play: Vec<String>,
    /// The digest of the mod's files (`bfe_content::mods::ModRecord::content_sha256`): a
    /// player's copy with these files is the server's, whatever it was installed from or named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_hash: Option<String>,
    /// The server's choices of the mod's server-chosen options that differ from their
    /// defaults (option group id to choice id): a player composes the mod with them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub choices: BTreeMap<String, String>,
    /// The game the mod is for: a server whose rotation plays both games declares the mods of
    /// both, and a battle needs only those of its own game. None from a server that does not
    /// say (any battle's game), or one naming a game this build does not know.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_game")]
    pub game: Option<bfe_family::GameFamily>,
}

/// Lenient deserializer for [`ServerModInfo::game`]: a game this build does not know is none.
fn deserialize_game<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bfe_family::GameFamily>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_str().and_then(|text| serde_json::from_value(Value::String(text.to_string())).ok()))
}

/// The game of the battle on `map` with `mission` (a 2005 battle's map or mission id carries the
/// 2005 prefix).
fn battle_game(map: &str, mission: Option<&str>) -> bfe_family::GameFamily {
    let swbf2 = |id: &str| bfe_family::swbf2::bare_map(id).is_some();
    if swbf2(map) || mission.is_some_and(swbf2) {
        bfe_family::GameFamily::Swbf2
    } else {
        bfe_family::GameFamily::Swbf1
    }
}

impl ServerModInfo {
    /// Whether the mod is one of `game`'s (or the server does not say).
    pub fn is_for(&self, game: bfe_family::GameFamily) -> bool {
        self.game.is_none_or(|own| own == game)
    }

    /// This mod as the content root of a session matches and composes it.
    pub fn as_server_mod(&self) -> bfe_content::mods::ServerMod<'_> {
        bfe_content::mods::ServerMod {
            id: &self.id,
            hash: &self.content_hash,
            files: self.files_hash.as_deref(),
            choices: (!self.choices.is_empty()).then_some(&self.choices),
        }
    }

    /// Whether a player needs this mod to play the battle of `map` and `mission` (a
    /// `bfe_content::mods::mission_id`, when the battle has one): a battle of its game on a map
    /// it adds, or any battle of its game it changes the play of, by its files or by the
    /// server's choices of its options; unless the server says the mission plays the same
    /// without it (another mod's version of the map is played, or it changes nothing read).
    pub fn needed_for(&self, map: &str, mission: Option<&str>) -> bool {
        let bare = map.rsplit('/').next().unwrap_or(map);
        self.is_for(battle_game(map, mission))
            && (self.maps.iter().any(|known| known == bare) || self.replaces || !self.choices.is_empty())
            && !mission.is_some_and(|m| self.same_play.iter().any(|same| same == m))
    }
}

/// Server browser filter for modded vs classic servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModsFilter {
    #[default]
    All,
    ClassicOnly,
    ModdedOnly,
}

impl ModsFilter {
    pub const ALL: [ModsFilter; 3] = [
        ModsFilter::All,
        ModsFilter::ClassicOnly,
        ModsFilter::ModdedOnly,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::ClassicOnly => "classic",
            Self::ModdedOnly => "modded",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "ALL SERVERS",
            Self::ClassicOnly => "CLASSIC ONLY",
            Self::ModdedOnly => "MODDED ONLY",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "all" => Some(Self::All),
            "classic" => Some(Self::ClassicOnly),
            "modded" => Some(Self::ModdedOnly),
            _ => None,
        }
    }
}

/// Sanitizes an optional credential-free `https://` URL (max 512 chars).
pub fn sanitize_https_url(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() || raw.len() > 512 {
        return None;
    }
    if raw.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f) {
        return None;
    }
    let rest = raw.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(raw.to_string())
}

fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            let code = c as u32;
            if code <= 0x1f || code == 0x7f {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(max_chars).collect())
    }
}

/// The mod a server advertises for an installed, prepared record (`/info`, the directory and
/// LAN replies): its credit, the hash a player's copy is compared with
/// ([`bfe_content::mods::ModRecord::declared_hash`]), its download size and source. None when
/// the record has no hash to compare with yet, or is an update not prepared again
/// (`prepared_stale`): its hashes are not those of the prepared files in use.
pub fn server_mod_info(record: &bfe_content::mods::ModRecord) -> Option<ServerModInfo> {
    if record.prepared_stale {
        return None;
    }
    let content_hash = record.declared_hash()?.to_ascii_lowercase();
    let mut maps: Vec<String> = Vec::new();
    for mission in &record.missions {
        if !maps.contains(&mission.map) {
            maps.push(mission.map.clone());
        }
    }
    sanitize_server_mod(ServerModInfo {
        id: record.id.clone(),
        name: record.name.clone(),
        version: record.version.clone(),
        authors: record.authors.clone(),
        content_hash,
        size_bytes: record.archive_bytes,
        source_url: record.source_url.clone(),
        maps,
        page_url: record.page_url.clone(),
        replaces: !record.replaces.is_empty(),
        same_play: Vec::new(),
        files_hash: record.content_sha256.clone(),
        choices: BTreeMap::new(),
        game: Some(record.game),
    })
}

/// [`server_mod_info`] for a server whose rotation plays `rotation` (its entries' mission ids):
/// with the rotation's missions its battles play as the game does (`same_play`, measured over the
/// server's own composition of all its mods) and the server's `choices` of the mod's options
/// (`bfe_content::mods::ModRecord::server_choices`).
pub fn server_mod_info_for(
    record: &bfe_content::mods::ModRecord,
    same_play: &[String],
    rotation: &[String],
    choices: &BTreeMap<String, String>,
) -> Option<ServerModInfo> {
    let info = server_mod_info(record)?;
    let same_play = rotation.iter().filter(|id| same_play.contains(id)).fold(Vec::new(), |mut out, id| {
        if !out.contains(id) {
            out.push(id.clone());
        }
        out
    });
    sanitize_server_mod(ServerModInfo { same_play, choices: choices.clone(), ..info })
}

/// The mod of `mods` a player needs for the battle of `map` and is told about when sitting it
/// out: the first of [`mods_needed_for`].
pub fn mod_needed_for<'a>(mods: &'a [ServerModInfo], map: &str, mission: Option<&str>) -> Option<&'a ServerModInfo> {
    mods_needed_for(mods, map, mission).into_iter().next()
}

/// Every mod of `mods` the battle of `map` needs (for a 2005 `mission`, the one it has): the
/// last one offering the map first, then, in the server's order, each other the battle needs
/// ([`ServerModInfo::needed_for`]). On a map of the game the last mod offering it is named only
/// where it is needed as well (the server says a mission it plays the same without it); a 2004
/// battle (no mission) needs the mod adding its map.
pub fn mods_needed_for<'a>(mods: &'a [ServerModInfo], map: &str, mission: Option<&str>) -> Vec<&'a ServerModInfo> {
    let base = map_mod_of(mods, map, battle_game(map, mission)).filter(|base| mission.is_none() || base.needed_for(map, mission));
    let mut out: Vec<&ServerModInfo> = base.into_iter().collect();
    if let Some(mission) = mission {
        out.extend(mods.iter().filter(|info| base.is_none_or(|b| !std::ptr::eq(*info, b)) && info.needed_for(map, Some(mission))));
    }
    out
}

/// Sanitizes one untrusted [`ServerModInfo`] received over the network.
pub fn sanitize_server_mod(raw: ServerModInfo) -> Option<ServerModInfo> {
    let id = raw.id.trim().to_ascii_lowercase();
    bfe_content::mods::validate_mod_id(&id).ok()?;
    let name = clean_text(&raw.name, 80)?;
    let version = clean_text(&raw.version, 32).unwrap_or_default();
    let authors: Vec<String> = raw
        .authors
        .iter()
        .filter_map(|a| clean_text(a, 60))
        .take(16)
        .collect();
    let content_hash = clean_text(&raw.content_hash, 128).unwrap_or_default();
    let size_bytes = if raw.size_bytes.is_finite() && raw.size_bytes >= 0.0 {
        raw.size_bytes.trunc()
    } else {
        0.0
    };
    let source_url = sanitize_https_url(raw.source_url.as_deref());
    // Map ids as the game spells them: lower-case letters, digits and underscores.
    let maps: Vec<String> = raw
        .maps
        .iter()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty() && m.len() <= 32 && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .take(64)
        .collect();
    // Mission ids as the game's mission list writes them: `swbf2/<map>:<era>:<mode>`.
    let same_play: Vec<String> = raw
        .same_play
        .iter()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| {
            m.len() <= 64
                && m.strip_prefix("swbf2/").is_some_and(|rest| {
                    let fields: Vec<&str> = rest.split(':').collect();
                    fields.len() == 3
                        && fields.iter().all(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                })
        })
        .take(256)
        .collect();
    let files_hash = raw
        .files_hash
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    // Option ids and choices as a mod's options name them.
    let token = |t: &str| !t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let choices: BTreeMap<String, String> = raw
        .choices
        .into_iter()
        .filter(|(group, choice)| token(group) && token(choice))
        .take(64)
        .collect();
    Some(ServerModInfo {
        id,
        name,
        version,
        authors,
        content_hash,
        size_bytes,
        source_url,
        maps,
        page_url: sanitize_https_url(raw.page_url.as_deref()),
        replaces: raw.replaces,
        same_play,
        files_hash,
        choices,
        game: raw.game,
    })
}

/// The server's mod that adds `map` (a 2005 map's id, prefixed or bare), if any: of the
/// battle's game, the last in the server's order when two do (the one its battles are played
/// from).
pub fn mod_for_map<'a>(mods: &'a [ServerModInfo], map: &str) -> Option<&'a ServerModInfo> {
    map_mod_of(mods, map, battle_game(map, None))
}

/// [`mod_for_map`] for a battle of `game`.
fn map_mod_of<'a>(mods: &'a [ServerModInfo], map: &str, game: bfe_family::GameFamily) -> Option<&'a ServerModInfo> {
    let bare = map.rsplit('/').next().unwrap_or(map);
    mods.iter().rev().find(|m| m.is_for(game) && m.maps.iter().any(|known| known == bare))
}

/// Lenient deserializer for `ServerEntry::mods`: ignores null, non-array, or
/// malformed entries so unknown or corrupt mod metadata never breaks a listing.
pub fn deserialize_server_mods<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ServerModInfo>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in items.iter().take(32) {
        if let Ok(parsed) = serde_json::from_value::<ServerModInfo>(item.clone()) {
            if let Some(clean) = sanitize_server_mod(parsed) {
                out.push(clean);
            }
        }
    }
    Ok(out)
}

/// Lenient deserializer for optional `allowClientMods` boolean.
pub(crate) fn deserialize_optional_bool<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_bool())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{FilterUpdate, ServerBrowser, ServerBrowserService, ServerEntry};

    #[test]
    fn unmodded_server_entry_omits_mod_fields_when_serialized() {
        let entry = ServerEntry {
            id: "a".repeat(64),
            name: "Classic Server".to_string(),
            ..ServerEntry::default()
        };
        let encoded = serde_json::to_string(&entry).unwrap();
        assert!(!encoded.contains("\"mods\""), "{encoded}");
        assert!(!encoded.contains("allowClientMods"), "{encoded}");
    }

    #[test]
    fn modded_server_entry_sanitizes_urls_and_filters_cleanly() {
        let raw = r#"{
            "id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "name": "Modded Outpost",
            "mods": [
                {
                    "id": "aurora-map",
                    "name": "Aurora Outpost",
                    "version": "1.2",
                    "authors": ["Mapper One"],
                    "contentHash": "sha256:abcd",
                    "sizeBytes": 123456,
                    "sourceUrl": "https://mods.example.invalid/aurora.zip"
                },
                {
                    "id": "bad-scheme",
                    "name": "Bad Scheme",
                    "sourceUrl": "http://insecure.example.invalid/mod.zip"
                },
                {
                    "id": "../traversal",
                    "name": "Dropped"
                }
            ],
            "allowClientMods": false
        }"#;
        let parsed: ServerEntry = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.mods.len(), 2);
        assert_eq!(
            parsed.mods[0].source_url.as_deref(),
            Some("https://mods.example.invalid/aurora.zip")
        );
        assert_eq!(parsed.mods[1].source_url, None);
        assert_eq!(parsed.allow_client_mods, Some(false));

        let classic = ServerEntry {
            id: "a".repeat(64),
            name: "Stock Server".to_string(),
            ..ServerEntry::default()
        };
        let mut browser = ServerBrowser::default();
        let tok = browser.begin_refresh(false).unwrap();
        browser.finish_refresh_ok(tok, vec![classic, parsed], 1000);
        assert_eq!(browser.rows().len(), 2);

        browser.set_filter(FilterUpdate::Mods(ModsFilter::ClassicOnly));
        assert_eq!(browser.rows().len(), 1);
        assert_eq!(browser.rows()[0].name, "Stock Server");

        browser.set_filter(FilterUpdate::Mods(ModsFilter::ModdedOnly));
        assert_eq!(browser.rows().len(), 1);
        assert_eq!(browser.rows()[0].name, "Modded Outpost");

        browser.set_filter(FilterUpdate::Mods(ModsFilter::All));
        assert_eq!(browser.rows().len(), 2);
    }

    #[test]
    fn a_mod_that_plays_some_missions_the_same_is_needed_only_for_the_others() {
        let raw = r#"{"id":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","name":"Finer Looks","mods":[{
            "id": "finer-looks", "name": "Finer Looks", "version": "2", "contentHash": "e", "sizeBytes": 10,
            "pageUrl": "https://mods.example.invalid/finer", "maps": ["qq9"], "replaces": true,
            "samePlay": ["swbf2/qq1:cw:con", "SWBF2/qq2:gcw:ctf", "swbf2/../x:cw:con", "nab2:rep", "swbf2/qq3:cw"]}]}"#;
        let parsed: ServerEntry = serde_json::from_str(raw).unwrap();
        let finer = &parsed.mods[0];
        assert_eq!(finer.page_url.as_deref(), Some("https://mods.example.invalid/finer"));
        assert_eq!(finer.same_play, ["swbf2/qq1:cw:con", "swbf2/qq2:gcw:ctf"], "mission ids only");
        assert!(!finer.needed_for("swbf2/qq1", Some("swbf2/qq1:cw:con")), "plays the same: looks only");
        assert!(finer.needed_for("swbf2/qq1", Some("swbf2/qq1:gcw:con")), "changes this mission's play");
        assert!(finer.needed_for("qq1", None), "a battle without a mission id");
        assert!(finer.needed_for("swbf2/qq9", Some("swbf2/qq9:cw:con")), "a map it adds");
        assert_eq!(mod_needed_for(&parsed.mods, "swbf2/qq1", Some("swbf2/qq1:gcw:con")).map(|m| m.id.as_str()), Some("finer-looks"));
        assert!(mod_needed_for(&parsed.mods, "swbf2/qq1", Some("swbf2/qq1:cw:con")).is_none());

        let mut maps_only = finer.clone();
        (maps_only.replaces, maps_only.same_play) = (false, Vec::new());
        assert!(!maps_only.needed_for("swbf2/qq1", None), "a map mod is needed on its own maps only");
        let text = serde_json::to_string(&maps_only).unwrap();
        assert!(!text.contains("replaces") && !text.contains("samePlay"), "{text}");
    }

    #[test]
    fn a_battle_needs_its_own_games_mods_that_change_it_the_map_from_the_last_adding_it() {
        let raw = r#"{"id":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","name":"Both Games","mods":[
            {"id": "older-qq1", "name": "Older Qq1", "contentHash": "a", "maps": ["qq1"], "game": "swbf2",
             "samePlay": ["swbf2/qq1:cw:con", "swbf2/qq2:cw:con"]},
            {"id": "newer-qq1", "name": "Newer Qq1", "contentHash": "b", "maps": ["qq1"], "game": "swbf2",
             "samePlay": ["swbf2/qq2:cw:con"]},
            {"id": "old-units", "name": "Old Units", "contentHash": "c", "replaces": true, "game": "swbf1"},
            {"id": "harder-bots", "name": "Harder Bots", "contentHash": "d", "choices": {"bots": "hard"}, "game": "swbf2"},
            {"id": "any-game", "name": "Any Game", "contentHash": "e", "replaces": true, "game": "swbf9",
             "samePlay": ["swbf2/qq2:cw:con"]}]}"#;
        let parsed: ServerEntry = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.mods[4].game, None, "a game this build does not know is any game");
        let needs = |map: &str, mission: Option<&str>| {
            mods_needed_for(&parsed.mods, map, mission).iter().map(|m| m.id.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(needs("swbf2/qq1", Some("swbf2/qq1:cw:con")), ["newer-qq1", "harder-bots", "any-game"]);
        assert_eq!(needs("swbf2/qq2", Some("swbf2/qq2:cw:con")), ["harder-bots"], "options the server chooses");
        assert_eq!(needs("qq1", None), Vec::<&str>::new(), "a 2004 battle on a map of the same name");
        assert!(parsed.mods[2].needed_for("bes1", None) && !parsed.mods[2].needed_for("swbf2/qq2", Some("swbf2/qq2:cw:con")));
    }

    // Two mods adding missions to a map of the game (their scripts alone): the server says which of
    // its missions each plays the same without, the map's last one included.
    #[test]
    fn the_last_mod_adding_missions_to_a_map_of_the_game_is_needed_only_where_the_server_says_so() {
        let raw = r#"{"id":"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff","name":"Eras","mods":[
            {"id": "first-era", "name": "First Era", "contentHash": "a", "maps": ["qq1"], "game": "swbf2",
             "samePlay": ["swbf2/qq1:cw:con", "swbf2/qq1:ya:con"]},
            {"id": "second-era", "name": "Second Era", "contentHash": "b", "maps": ["qq1"], "game": "swbf2",
             "samePlay": ["swbf2/qq1:cw:con", "swbf2/qq1:xa:con"]}]}"#;
        let parsed: ServerEntry = serde_json::from_str(raw).unwrap();
        let needs = |mission: &str| {
            mods_needed_for(&parsed.mods, "swbf2/qq1", Some(mission)).iter().map(|m| m.id.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(needs("swbf2/qq1:cw:con"), Vec::<&str>::new(), "the game's own mission needs neither pack");
        assert_eq!(needs("swbf2/qq1:xa:con"), ["first-era"]);
        assert_eq!(needs("swbf2/qq1:ya:con"), ["second-era"], "the map's last pack only where it plays otherwise");
    }

    #[test]
    fn malformed_mods_field_does_not_reject_listing() {
        let raw = r#"{"id":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","name":"Weird","mods":"not-an-array","allowClientMods":"yes"}"#;
        let parsed: ServerEntry = serde_json::from_str(raw).unwrap();
        assert!(parsed.mods.is_empty());
        assert_eq!(parsed.allow_client_mods, None);
    }
}
