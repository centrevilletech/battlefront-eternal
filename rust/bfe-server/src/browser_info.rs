//! Server browser metadata validation and sanitization.

use crate::config::ServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
#[cfg(test)]
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// Sanitized operator sponsor block (`sponsorOf(value)`).
///
/// A sponsor entry requires a non-empty `name` (clipped to 60 characters); `url` and `logo`
/// are validated by [`https_url`] so a player's browser only ever opens or fetches credential-free
/// `https:` URLs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SponsorInfo {
    pub name: String,
    pub url: Option<String>,
    pub logo: Option<String>,
}

/// Active battle summary inside `BrowserInfo` (`battle` object in `browserInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleInfo {
    /// Written only for a 2005 battle (`"swbf2"`); a 2004 battle has no such
    /// field, also when one was read.
    #[serde(default, skip_serializing_if = "no_2005_family")]
    pub family: Option<bfe_family::GameFamily>,
    /// The map, its title, side and era are never written as null: a released client reads
    /// strings here and refuses the whole server list over a null (an unknown one is left out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub era: Option<String>,
    pub mode: String,
}

// Whether a battle's family is written: only another game than the 2004 one.
fn no_2005_family(family: &Option<bfe_family::GameFamily>) -> bool {
    family.is_none_or(|family| family.is_default())
}

/// Complete server browser metadata payload (`browserInfo`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moderation: Option<bfe_online::browser::ModerationInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sponsor: Option<SponsorInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battle: Option<BattleInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_assign_teams: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friendly_fire: Option<bool>,
    /// Seconds a player's soldier takes no damage after it enters (0: none). Absent on an older
    /// server, which has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawn_protection: Option<u8>,
    /// Seconds between the spawn waves of its Battlefront II battles (0: a player spawns once ready);
    /// said only by a server whose playlist has a 2005 battle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawn_wave: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime: Option<u64>,
    /// `true` when joining needs a password (never the password itself); absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<bool>,
    /// `false` when the host turned Show Player Names off (the game's session flag); absent
    /// when on, the game's start value, so an unchanged server's reply stays as it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_names: Option<bool>,
    /// Spectator view offered by this server. Absent on earlier versions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spectators: Option<String>,
    /// The mods whose maps this server's rotation plays (docs/mods-internals.md "Online"). Absent on a
    /// server without mods, so its reply stays as it was.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mods: Vec<bfe_online::mods::ServerModInfo>,
    /// `false` when the host forbids players' own mods; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_client_mods: Option<bool>,
}

/// Sanitizes and clips an optional string (`const clip = (value, length) => ...`).
///
/// Control characters (`\x00-\x1f` and `\x7f`) are replaced with spaces before trimming and
/// slicing to `length` characters; empty or whitespace-only strings return `None`.
pub fn clip_text(value: Option<&str>, length: usize) -> Option<String> {
    let raw = value?;
    if raw.trim().is_empty() {
        return None;
    }
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let code = ch as u32;
        if code <= 0x1f || code == 0x7f {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(length).collect())
    }
}

/// Validates an `https:` URL with no username or password (`export function httpsUrl(value)`).
///
/// Rejects strings longer than 512 bytes, non-HTTPS schemes, and URLs containing `@` in the
/// authority (`!url.username && !url.password`), because the client UI fetches sponsor logos and
/// links directly from this field.
pub fn https_url(value: Option<&str>) -> Option<String> {
    let raw = value?;
    if raw.len() > 512 {
        return None;
    }
    let rest = raw.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if rest.contains('/') || rest.contains('?') || rest.contains('#') {
        Some(raw.to_string())
    } else {
        Some(format!("{raw}/"))
    }
}

/// Parses and sanitizes `config.sponsor` (`export function sponsorOf(value)`).
///
/// Requires a non-empty sponsor `name` (clipped to 60 characters); `url` and `logo` are optional
/// and filtered through [`https_url`].
pub fn sponsor_of(value: Option<&Value>) -> Option<SponsorInfo> {
    let val = value?;
    if let Some(s) = val.as_str() {
        let name = clip_text(Some(s), 60)?;
        return Some(SponsorInfo {
            name,
            url: None,
            logo: None,
        });
    }
    let obj = val.as_object()?;
    let name = clip_text(obj.get("name").and_then(Value::as_str), 60)?;
    let url = https_url(obj.get("url").and_then(Value::as_str));
    let logo = https_url(obj.get("logo").and_then(Value::as_str));
    Some(SponsorInfo { name, url, logo })
}

use bfe_content::layout::family_dir;
use bfe_family::GameFamily;

/// Loads map IDs to display names (e.g. `"BESPIN: CLOUD CITY"`) from `common/shell/shell.json`
/// in the prepared game data of `family` (`export function mapNames(data)`).
///
/// A row is keyed by its `id` as written, as always. A row with a `family`
/// field (which the 2004 preparation never writes) is keyed by the map id a
/// battle of that game publishes: its own id for the 2004 game, the qualified
/// `swbf2/<map>` for the 2005 game. A row whose `family` this build does not
/// know, or whose `family` contradicts its id, names no map at all. A `family`
/// of JSON `null` is a row without the field.
pub fn map_names_for(data_dir: &str, family: GameFamily) -> HashMap<String, String> {
    if data_dir.trim().is_empty() {
        return HashMap::new();
    }
    let base = Path::new(data_dir);
    for root in [base.to_path_buf(), base.join("data")] {
        let dir = if family == GameFamily::Swbf2 && bfe_content::layout::is_swbf2_marked_dir(&root) {
            root
        } else {
            family_dir(&root, family)
        };
        let candidate = dir.join("common/shell/shell.json");
        if let Ok(raw) = bfe_content::files::read_file(&candidate, 32 * 1024 * 1024) {
            if let Ok(parsed) = serde_json::from_slice::<Value>(&raw) {
                if let Some(maps) = parsed.get("maps").and_then(Value::as_array) {
                    let mut out = HashMap::with_capacity(maps.len());
                    for entry in maps {
                        if let (Some(id), Some(name)) = (
                            entry.get("id").and_then(Value::as_str),
                            entry.get("name").and_then(Value::as_str),
                        ) {
                            let key = match entry.get("family").filter(|tag| !tag.is_null()) {
                                None => Some(id.to_string()),
                                Some(tag) => published_id(tag, id),
                            };
                            if let Some(key) = key {
                                out.insert(key, name.to_string());
                            }
                        }
                    }
                    return out;
                }
            }
        }
    }
    HashMap::new()
}

// The map id a battle publishes for a catalog row that names its game, or
// None when the row's game is unknown or disagrees with its id.
fn published_id(tag: &Value, id: &str) -> Option<String> {
    let family = tag.as_str().and_then(bfe_family::GameFamily::parse)?;
    let qualified = id.contains('/');
    match family {
        bfe_family::GameFamily::Swbf1 => (!bfe_family::swbf2::names_swbf2(id)).then(|| id.to_string()),
        bfe_family::GameFamily::Swbf2 if bfe_family::swbf2::bare_map(id).is_some() => Some(id.to_string()),
        bfe_family::GameFamily::Swbf2 => (!qualified).then(|| format!("{}{id}", bfe_family::swbf2::PREFIX)),
    }
}

/// Loads 2004 (`swbf1`) map IDs to display names (e.g. `"BESPIN: CLOUD CITY"`) from
/// `common/shell/shell.json` in the prepared game data (`export function mapNames(data)`).
pub fn map_names(data_dir: &str) -> HashMap<String, String> {
    map_names_for(data_dir, GameFamily::Swbf1)
}

/// A rotation entry in words, for a line to the players: `Naboo: Theed (Clone Wars, Conquest)`.
pub fn entry_title(data_dir: &str, entry: &str) -> String {
    let (game, rest) = entry.split_once('/').unwrap_or(("", entry));
    let mut parts = rest.split(':');
    let (map, era, mode) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let family = crate::config::rotation_family(entry);
    let names = map_names_for(data_dir, family);
    let name = names.get(map).or_else(|| names.get(&format!("{game}/{map}"))).map(String::as_str)
        .or_else(|| bfe_family::swbf2::map_title(map).filter(|_| family == GameFamily::Swbf2)).unwrap_or(map);
    let era = match era {
        "cw" | "rep" | "cis" => "Clone Wars",
        "gcw" | "all" | "imp" => "Galactic Civil War",
        other => other,
    };
    let mode = if family == GameFamily::Swbf1 { "Conquest" } else { bfe_family::swbf2::mode_name(mode).unwrap_or(mode) };
    format!("{name} ({era}, {mode})")
}

/// Builds the full server browser metadata (`export function browserInfo`).
pub fn browser_info(
    config: &ServerConfig,
    query: &str,
    started_at_ms: u64,
    names: &HashMap<String, String>,
    now_ms: u64,
) -> BrowserInfo {
    let family = config.rotation.first().map_or(bfe_family::GameFamily::Swbf1,
        |entry| crate::config::rotation_family(entry));
    browser_info_for_family(config, family, query, started_at_ms, names, now_ms)
}

/// Describe the current match using the checked rotation slot.
pub fn browser_info_for_family(
    config: &ServerConfig, family: bfe_family::GameFamily, query: &str, started_at_ms: u64,
    names: &HashMap<String, String>, now_ms: u64,
) -> BrowserInfo {
    let map = query_param(query, "map");
    let side = query_param(query, "side");
    let ai = query_param(query, "ai");
    let mode = config
        .rotation
        .first()
        .and_then(|r| r.split(':').nth(2))
        .filter(|s| !s.is_empty())
        .unwrap_or("conquest")
        .to_string();
    let era = match side.as_deref() {
        Some("rep") | Some("cis") => Some("cw".to_string()),
        Some("all") | Some("imp") => Some("gcw".to_string()),
        _ => query_param(query, "era"),
    };
    // The title the prepared game data gives the map, else the 2005 game's own title of
    // it (its prepared data names none), else its id: every listed battle has a title a
    // released client can show.
    // A mod's map is titled as its mod names it: the last in load order that offers it, the one
    // its battles are played from.
    let mods = config.rotation_mods();
    let mod_title = |m: &str| {
        let bare = bfe_family::swbf2::bare_map(m).unwrap_or(m);
        mods.iter().rev().flat_map(|r| &r.missions).find(|x| x.map == bare && !x.map_name.trim().is_empty()).map(|x| x.map_name.as_str())
    };
    let map_name = map.as_deref().and_then(|m| {
        names
            .get(m)
            .map(String::as_str)
            .or_else(|| mod_title(m))
            .or_else(|| bfe_family::swbf2::bare_map(m).and_then(bfe_family::swbf2::map_title))
            .and_then(|n| clip_text(Some(n), 60))
            .or_else(|| clip_text(Some(m), 60))
    });
    let uptime = now_ms.saturating_sub(started_at_ms) / 1000;
    BrowserInfo {
        moderation: (!config.moderation.moderation_network.is_empty()).then(|| {
            let policy = &config.moderation;
            bfe_online::browser::ModerationInfo {
                network: policy.moderation_network.clone(),
                verified_only: policy.verified_only,
                minimum_account_days: policy.minimum_account_days,
                minimum_standing_days: policy.minimum_standing_days,
                share_reports: policy.share_reports,
            }
        }),
        description: clip_text(config.description.as_deref(), 280),
        sponsor: sponsor_of(config.sponsor.as_ref()),
        location: clip_text(config.location.as_deref(), 80),
        query: Some(query.to_string()),
        battle: Some(BattleInfo {
            // The game of the battle is the game of its rotation entry.
            family: (family != bfe_family::GameFamily::Swbf1).then_some(family),
            map,
            map_name,
            side,
            era,
            mode,
        }),
        bots: Some(ai.as_deref() != Some("off")),
        auto_assign_teams: Some(config.auto_assign_teams),
        friendly_fire: Some(config.friendly_fire),
        spawn_protection: Some(config.spawn_protection),
        spawn_wave: crate::config::names_swbf2(&config.rotation).then_some(config.spawn_wave),
        uptime: Some(uptime),
        password: config.password.as_ref().map(|_| true),
        show_names: (!config.show_names).then_some(false),
        spectators: Some(if config.world_spectators { "world" } else { "scores" }.into()),
        mods: declared_mods(config, &mods),
        allow_client_mods: (!config.allow_client_mods).then_some(false),
    }
}

/// The mods a server declares (`mods` of `/info` and its listing), in its load order: each with
/// the server's choices of its server-chosen options, and the missions of its rotation the
/// server plays alike without it (measured over the server's whole composition), where a
/// player lacking it joins with the rest.
pub fn declared_mods(config: &ServerConfig, mods: &[bfe_content::mods::ModRecord]) -> Vec<bfe_online::mods::ServerModInfo> {
    if mods.is_empty() {
        return Vec::new();
    }
    let rotation: Vec<String> = config
        .rotation
        .iter()
        .filter_map(|entry| crate::config::query_for_rotation(&crate::config::played_entry(&config.data, entry), &config.ai).ok())
        .filter_map(|query| bfe_content::mods::query_mission_id(&query))
        .collect();
    let dir = config.mods_path();
    let options = bfe_content::mods::chosen_options(&dir, None);
    let same_play = rotation_same_play(config, &dir, mods, &options, &rotation);
    mods.iter()
        .filter_map(|record| {
            let choices = record.server_choices(options.get(&record.id));
            let same = same_play.get(&record.id).map_or(&[][..], Vec::as_slice);
            bfe_online::mods::server_mod_info_for(record, same, &rotation, &choices)
        })
        .collect()
}

/// For each of a server's mods, by id, the missions of its rotation it plays alike without it.
type SamePlay = BTreeMap<String, Vec<String>>;

/// [`bfe_content_admission::mod_play::server_same_play`] for a server's 2005 mods, measured once
/// for each library, set of prepared mods, choices and rotation, and kept: the first reply
/// (made as the server starts) measures, later ones read it.
fn rotation_same_play(
    config: &ServerConfig,
    dir: &Path,
    mods: &[bfe_content::mods::ModRecord],
    options: &BTreeMap<String, BTreeMap<String, String>>,
    rotation: &[String],
) -> SamePlay {
    static MEASURED: OnceLock<Mutex<BTreeMap<String, SamePlay>>> = OnceLock::new();
    let Ok((library, ..)) = crate::config::library_of(&config.data, GameFamily::Swbf2) else {
        return BTreeMap::new();
    };
    let layers: Vec<String> = mods
        .iter()
        .map(|record| format!("{}@{}:{:?}", record.id, record.prepared_hash.as_deref().unwrap_or(""), options.get(&record.id)))
        .collect();
    let key = format!("{}|{}|{}|{}", library.display(), dir.display(), layers.join(","), rotation.join(","));
    let mut measured = MEASURED.get_or_init(Default::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(known) = measured.get(&key) {
        return known.clone();
    }
    let play = bfe_content_admission::mod_play::server_same_play(dir, &library, mods, options, rotation).unwrap_or_default();
    if measured.len() >= 8 {
        measured.clear();
    }
    measured.insert(key, play.clone());
    play
}

/// Sanitizes operator-provided `description`, `sponsor`, and `location` fields from `config.json`.
/// Sanitizes untrusted server-browser metadata received from LAN discovery or the master directory,
/// porting `cleanBrowserInfo(raw)`.
///
/// Enforces character-length caps (`clip_text`) and `https://`-only URL validation (`https_url`) so
/// malicious server listings cannot inject `javascript:` or `http://` tracking URLs into the client UI.
pub fn clean_browser_info(
    description: Option<&str>,
    sponsor: Option<&Value>,
    location: Option<&str>,
) -> Result<BrowserInfo, String> {
    Ok(BrowserInfo {
        description: clip_text(description, 280),
        sponsor: sponsor_of(sponsor),
        location: clip_text(location, 80),
        ..BrowserInfo::default()
    })
}

impl BrowserInfo {
    /// Merges the serialized `BrowserInfo` fields into a `/info` or online listing JSON object.
    pub fn insert_into(&self, map: &mut Map<String, Value>) {
        if let Ok(Value::Object(obj)) = serde_json::to_value(self) {
            for (k, v) in obj {
                map.insert(k, v);
            }
        }
    }

    /// Strips `description` and `sponsor` for single-datagram LAN discovery responses
    /// (`getInfo` in `startLocalServer`).
    pub fn insert_lan_into(&self, map: &mut Map<String, Value>) {
        if let Some(view) = &self.spectators { map.insert("spectators".into(), Value::String(view.clone())); }
        map.remove("description");
        map.remove("sponsor");
        // A LAN reply is one datagram (2048 bytes at most): it lists the first four mods by what
        // the browser shows of them (id, name, version, hash and size). A player joining a server
        // that lists mods reads its /info, which declares them all with their maps, what they
        // replace, where the server plays alike without them, their files' digest and the
        // server's choices.
        if !self.mods.is_empty() {
            let mods: Vec<Value> = self.mods.iter().take(LAN_MODS).map(|m| serde_json::json!({
                "id": m.id, "name": m.name, "version": m.version, "contentHash": m.content_hash, "sizeBytes": m.size_bytes,
            })).collect();
            map.insert("mods".to_string(), Value::Array(mods));
        }
        if let Some(location) = &self.location {
            map.insert("location".to_string(), Value::String(location.clone()));
        }
    }
}

/// The mods a LAN reply names ([`BrowserInfo::insert_lan_into`]): the first of a server's, all
/// that fit its one datagram.
pub const LAN_MODS: usize = 4;

/// Extracts a single query parameter value from a `?k=v&...` battle query string.
fn query_param(query: &str, key: &str) -> Option<String> {
    let trimmed = query.trim_start_matches('?');
    for pair in trimmed.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names_from(rows: Value) -> HashMap<String, String> {
        static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bfe-map-names-{}-{run}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("common/shell")).unwrap();
        fs::write(dir.join("common/shell/shell.json"), serde_json::json!({ "maps": rows }).to_string()).unwrap();
        let names = map_names(dir.to_str().unwrap());
        let _ = fs::remove_dir_all(&dir);
        names
    }

    #[test]
    fn catalog_rows_name_only_the_map_of_their_own_game() {
        let plain = serde_json::json!({"id": "kam1", "name": "First title"});
        let tagged_old = serde_json::json!({"id": "kam1", "family": "swbf1", "name": "Tagged title"});
        let unknown = serde_json::json!({"id": "kam1", "family": "swbf9", "name": "Unknown title"});
        let contradictory = serde_json::json!({"id": "swbf2/kam1", "family": "swbf1", "name": "Contradictory title"});
        let later = serde_json::json!({"id": "kam1", "family": "swbf2", "name": "Later title"});
        for rows in [
            vec![plain.clone(), unknown.clone(), contradictory.clone(), later.clone()],
            vec![later.clone(), contradictory.clone(), unknown.clone(), plain.clone()],
        ] {
            let names = names_from(Value::Array(rows));
            assert_eq!(names.get("kam1").map(String::as_str), Some("First title"));
            assert_eq!(names.get("swbf2/kam1").map(String::as_str), Some("Later title"));
            assert_eq!(names.len(), 2);
        }
        // Rows without a family keep the released rule: the last row of an id names it.
        let names = names_from(serde_json::json!([plain, {"id": "kam1", "name": "Second title"}, tagged_old]));
        assert_eq!(names.get("kam1").map(String::as_str), Some("Tagged title"));
        // A family of null is no family.
        let names = names_from(serde_json::json!([{"id": "tat2", "name": "Fiction", "family": null}]));
        assert_eq!(names.get("tat2").map(String::as_str), Some("Fiction"));
    }

    // A summary read with the 2004 game named writes no family back; the 2005 game's is kept.
    #[test]
    fn a_2004_summary_never_writes_its_family() {
        let read: BattleInfo = serde_json::from_str(r#"{"family":"swbf1","map":"kam1","mapName":null,"side":"rep","era":"cw","mode":"conquest"}"#).unwrap();
        assert_eq!(read.family, Some(bfe_family::GameFamily::Swbf1), "kept in memory");
        assert_eq!(serde_json::to_string(&read).unwrap(), r#"{"map":"kam1","side":"rep","era":"cw","mode":"conquest"}"#);
        let later = BattleInfo { family: Some(bfe_family::GameFamily::Swbf2), ..read };
        assert!(serde_json::to_string(&later).unwrap().starts_with(r#"{"family":"swbf2","#));
    }

    #[test]
    fn a_2004_battle_summary_is_the_released_summary() {
        let names = HashMap::from([("kam1".to_string(), "First title".to_string()), ("swbf2/kam1".to_string(), "Later title".to_string())]);
        let config = ServerConfig { rotation: vec!["swbf1/kam1:rep:ConQuest".into()], ..ServerConfig::default() };
        let info = browser_info(&config, "?map=kam1&side=rep&ai=enhanced&seed=1&match=00", 0, &names, 0);
        assert_eq!(
            serde_json::to_string(&info.battle).unwrap(),
            r#"{"map":"kam1","mapName":"First title","side":"rep","era":"cw","mode":"ConQuest"}"#
        );
        // A 2004 entry's query can hold any text; the summary still describes a 2004 battle.
        let config = ServerConfig { rotation: vec!["swbf1/kam1:all&family=swbf2:duel".into()], ..ServerConfig::default() };
        let info = browser_info(&config, "?map=kam1&side=all&family=swbf2&ai=enhanced&seed=1", 0, &names, 0);
        assert_eq!(
            serde_json::to_string(&info.battle).unwrap(),
            r#"{"map":"kam1","mapName":"First title","side":"all","era":"gcw","mode":"duel"}"#
        );

        let config = ServerConfig { rotation: vec!["swbf2/kam1:gcw:hunt".into()], ..ServerConfig::default() };
        let query = crate::config::query_for_rotation(&config.rotation[0], "enhanced").unwrap();
        let info = browser_info(&config, &query, 0, &names, 0);
        assert_eq!(
            serde_json::to_string(&info.battle).unwrap(),
            r#"{"family":"swbf2","map":"swbf2/kam1","mapName":"Later title","side":"all","era":"gcw","mode":"hunt"}"#
        );
    }

    // A battle whose prepared game data names no title for its map (a 2005 map can) lists the
    // 2005 game's own title of it, else the map's id: never a null, which a released client's
    // list reader refuses together with every other server in the list.
    #[test]
    fn a_battle_without_a_map_title_lists_its_map_id_never_a_null() {
        let names = HashMap::new();
        let config = ServerConfig { rotation: vec!["swbf2/tat2:gcw:eli".into()], ..ServerConfig::default() };
        let query = crate::config::query_for_rotation(&config.rotation[0], "classic").unwrap();
        let info = browser_info(&config, &query, 0, &names, 0);
        let written = serde_json::to_value(&info.battle).unwrap();
        assert_eq!((&written["family"], &written["map"], &written["mapName"]), (&serde_json::json!("swbf2"), &serde_json::json!("swbf2/tat2"), &serde_json::json!("Mos Eisley")), "{written}");
        let config = ServerConfig { rotation: vec!["swbf2/zzz9:gcw:con".into()], ..ServerConfig::default() };
        let query = crate::config::query_for_rotation(&config.rotation[0], "classic").unwrap();
        let written = serde_json::to_value(&browser_info(&config, &query, 0, &names, 0).battle).unwrap();
        assert_eq!(written["mapName"], serde_json::json!("swbf2/zzz9"), "{written}");
        let config = ServerConfig { rotation: vec!["swbf1/kam1:rep:conquest".into()], ..ServerConfig::default() };
        let info = browser_info(&config, "?map=kam1&side=rep&ai=enhanced&seed=1", 0, &names, 0);
        assert!(serde_json::to_string(&info.battle).unwrap().contains(r#""mapName":"kam1""#));
        let unknown = BattleInfo { map: None, map_name: None, side: None, era: None, ..info.battle.unwrap() };
        assert_eq!(serde_json::to_string(&unknown).unwrap(), r#"{"mode":"conquest"}"#, "no null is written");
    }
}
