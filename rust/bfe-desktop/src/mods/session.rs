//! What an online session plays with (docs/mods-internals.md "Online"): the server's mods the player
//! lacks or holds in another version, and the player's own mods turned off for the session.

use std::path::{Path, PathBuf};

use bfe_content::mods::{ModImpact, ModRecord};
use bfe_family::GameFamily;
use bfe_online::mods::ServerModInfo;
use serde::Serialize;

use crate::mods::catalogue::{Catalogue, CatalogueEntry};

/// A mod the server plays that the player lacks, has not prepared, or holds in another version.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingServerMod {
    pub server_mod: ServerModInfo,
    /// The catalogue's entry with the server's id for this game, when the catalogue has one.
    pub catalogue_entry: Option<CatalogueEntry>,
    /// Whether that entry pins the very archive the server declared (its SHA-256).
    pub verified_in_catalogue: bool,
    /// Whether the player has a mod of that id installed (another version, or not prepared).
    pub local_mismatch: bool,
}

/// What a session on one server plays with.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModPlan {
    /// The server's mods the player must get (or get again) before joining.
    pub missing: Vec<MissingServerMod>,
    /// Their download size: what the server declares, else the catalogue's.
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub missing_total_bytes: f64,
    /// The player's enabled mods turned off for this session, by name (told once).
    pub auto_disabled_names: Vec<String>,
    /// The prepared roots the session plays from: the server's mods the player holds in the
    /// server's version, then the player's own cosmetic mods where the server allows them.
    pub active_overlays: Vec<PathBuf>,
}

pub use bfe_online::mods::server_mod_info;

/// The session plan for `family` on a server that plays `server_mods`, from the player's
/// installed `records`, the ids `enabled` in load order (empty under "Classic only") and the
/// cached `catalogue`. Every enabled mod of the player's that the server does not play is off
/// for the session, except a cosmetic one where the server allows client mods.
pub(crate) fn plan(
    mods_dir: &Path,
    records: &[ModRecord],
    enabled: &[String],
    catalogue: &Catalogue,
    family: GameFamily,
    server_mods: &[ServerModInfo],
    allow_client_mods: bool,
) -> SessionModPlan {
    let mut out = SessionModPlan::default();
    for server_mod in server_mods {
        let local = records.iter().find(|r| r.id == server_mod.id && r.game == family);
        let same = local.filter(|r| r.declared_hash().is_some_and(|h| h.eq_ignore_ascii_case(&server_mod.content_hash)));
        if let Some(root) = same.and_then(|r| r.active_prepared_dir(mods_dir)) {
            out.active_overlays.push(root);
            continue;
        }
        let entry = catalogue.mods.iter().find(|e| e.id == server_mod.id && e.game == family).cloned();
        let verified = entry
            .as_ref()
            .and_then(|e| e.sha256.as_deref())
            .is_some_and(|h| h.eq_ignore_ascii_case(&server_mod.content_hash));
        out.missing_total_bytes += if server_mod.size_bytes > 0.0 {
            server_mod.size_bytes
        } else {
            entry.as_ref().map_or(0.0, |e| e.size_bytes)
        };
        out.missing.push(MissingServerMod {
            server_mod: server_mod.clone(),
            catalogue_entry: entry,
            verified_in_catalogue: verified,
            local_mismatch: local.is_some(),
        });
    }
    for id in enabled {
        if server_mods.iter().any(|m| &m.id == id) {
            continue;
        }
        let Some(record) = records.iter().find(|r| &r.id == id && r.game == family) else { continue };
        if allow_client_mods && record.impact() == ModImpact::CosmeticOnly {
            out.active_overlays.extend(record.active_prepared_dir(mods_dir));
        } else {
            out.auto_disabled_names.push(record.name.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn record(id: &str, game: &str, kinds: &[&str], sha: &str, generation: u32) -> ModRecord {
        serde_json::from_value(json!({"id": id, "name": format!("Invented {id}"), "version": "1.0", "authors": ["Invented Author"],
            "game": game, "kinds": kinds, "archiveSha256": sha, "archiveBytes": 1000, "sourceUrl": "https://example.invalid/m.zip",
            "preparedGeneration": generation})).unwrap()
    }

    fn server(id: &str, sha: &str, size: f64) -> ServerModInfo {
        ServerModInfo { id: id.into(), name: format!("Invented {id}"), version: "1.0".into(), authors: vec!["Invented Author".into()],
                        content_hash: sha.into(), size_bytes: size, source_url: None, maps: vec!["qq1".into()] }
    }

    #[test]
    fn a_session_plays_the_servers_mods_the_player_holds_and_names_what_is_missing_or_off() {
        let mods = std::env::temp_dir().join(format!("bfe-mods-session-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let records = vec![record("held", "swbf1", &["map"], &a, 16), record("old", "swbf1", &["map"], &a, 16),
                           record("mine", "swbf1", &["map"], &a, 16), record("voices", "swbf1", &["sound"], &a, 16),
                           record("other-game", "swbf2", &["map"], &a, 14)];
        for r in &records {
            fs::create_dir_all(r.prepared_dir(&mods, r.prepared_generation.unwrap())).unwrap();
        }
        let catalogue: Catalogue = serde_json::from_value(json!({"mods": [
            {"id": "fresh", "game": "swbf1", "name": "Fresh", "sha256": b, "size_bytes": 5000, "download_urls": []},
            {"id": "old", "game": "swbf1", "name": "Old", "sha256": a, "size_bytes": 700, "download_urls": []}]})).unwrap();
        let on_server = [server("held", &a, 1000.0), server("old", &b, 0.0), server("fresh", &b, 0.0)];
        let enabled: Vec<String> = ["mine", "voices", "held", "other-game"].iter().map(|s| s.to_string()).collect();
        let plan = plan(&mods, &records, &enabled, &catalogue, GameFamily::Swbf1, &on_server, true);
        assert_eq!(plan.active_overlays, vec![records[0].prepared_dir(&mods, 16), records[3].prepared_dir(&mods, 16)],
                   "the server's mod held in its version, then the player's cosmetic one");
        let missing: Vec<(&str, bool, bool)> = plan.missing.iter()
            .map(|m| (m.server_mod.id.as_str(), m.verified_in_catalogue, m.local_mismatch)).collect();
        assert_eq!(missing, [("old", false, true), ("fresh", true, false)]);
        assert_eq!(plan.missing_total_bytes, 5000.0 + 700.0, "the catalogue's sizes where the server gives none");
        assert_eq!(plan.auto_disabled_names, ["Invented mine"], "a map mod the server does not play is off");

        let strict = super::plan(&mods, &records, &enabled, &catalogue, GameFamily::Swbf1, &on_server, false);
        assert_eq!(strict.auto_disabled_names, ["Invented mine", "Invented voices"], "no client mods at all on this server");
        let classic = super::plan(&mods, &records, &[], &catalogue, GameFamily::Swbf1, &[], true);
        assert_eq!(classic, SessionModPlan::default(), "an unmodded server and no enabled mods: nothing");
        let _ = fs::remove_dir_all(&mods);
    }

    #[test]
    fn a_server_advertises_the_archive_its_mod_came_from() {
        let sha = "C".repeat(64);
        let info = server_mod_info(&record("city", "swbf1", &["map"], &sha, 16)).unwrap();
        assert_eq!((info.id.as_str(), info.content_hash.as_str(), info.size_bytes), ("city", "c".repeat(64).as_str(), 1000.0));
        assert_eq!(info.source_url.as_deref(), Some("https://example.invalid/m.zip"));
        let mut bare = record("folder", "swbf1", &["map"], &sha, 16);
        bare.archive_sha256 = None;
        assert!(server_mod_info(&bare).is_none(), "nothing to compare with before it is prepared");
        bare.prepared_hash = Some("d".repeat(64));
        assert_eq!(server_mod_info(&bare).unwrap().content_hash, "d".repeat(64));
    }
}
