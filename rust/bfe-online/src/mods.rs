//! Optional mod metadata carried in server `/info` replies and directory listings.
//!
//! Unmodded servers omit these fields completely so older clients and servers
//! see byte-identical JSON payloads.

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
/// the record has no hash to compare with yet.
pub fn server_mod_info(record: &bfe_content::mods::ModRecord) -> Option<ServerModInfo> {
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
    })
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
    Some(ServerModInfo {
        id,
        name,
        version,
        authors,
        content_hash,
        size_bytes,
        source_url,
        maps,
    })
}

/// The server's mod that adds `map` (a 2005 map's bare id), if any.
pub fn mod_for_map<'a>(mods: &'a [ServerModInfo], map: &str) -> Option<&'a ServerModInfo> {
    let bare = map.rsplit('/').next().unwrap_or(map);
    mods.iter().find(|m| m.maps.iter().any(|known| known == bare))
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
    fn malformed_mods_field_does_not_reject_listing() {
        let raw = r#"{"id":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","name":"Weird","mods":"not-an-array","allowClientMods":"yes"}"#;
        let parsed: ServerEntry = serde_json::from_str(raw).unwrap();
        assert!(parsed.mods.is_empty());
        assert_eq!(parsed.allow_client_mods, None);
    }
}
