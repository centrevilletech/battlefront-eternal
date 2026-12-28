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

impl MissingServerMod {
    /// Whether the featured list stands behind this mod: its entry pins the very archive the
    /// server declared, or pins none (a mod got from its page, whose download is known by what
    /// its files say; the player's copy joins only when its files are the server's).
    pub fn in_featured_list(&self) -> bool {
        self.verified_in_catalogue || self.catalogue_entry.as_ref().is_some_and(|e| e.sha256.is_none())
    }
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
    /// The player's own enabled mods that change how the battle being joined plays, kept for
    /// their sound and looks only (`ModRecord::presentation_dir`), by name (told once).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presentation_only_names: Vec<String>,
    /// The server's mods the player lacks that the battle being joined plays as the game does
    /// (they change only its looks): the player joins it with the game's own, and may get them later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub looks_only: Vec<ServerModInfo>,
    /// The server's mods the player lacks that only add maps the battle being joined does not
    /// play from them (another map, or a map a later mod adds too): the player joins it without
    /// them, and needs them for the battles that do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_maps: Vec<ServerModInfo>,
    /// The server's mods the player holds but has switched off: the session plays them, as
    /// the server does (named, so the player is told).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switched_on: Vec<String>,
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
    plan_for_battle(mods_dir, records, enabled, catalogue, family, server_mods, allow_client_mods, None)
}

/// [`plan`] for the battle the server is on (`battle_query`, its `/info` or listing query):
/// a server's mod the player lacks that plays this battle as the game does ([`ServerModInfo::same_play`])
/// is not needed to join it (it changes only its looks, or only adds other maps), and the
/// player's own enabled mod that plays it the same ([`ModRecord::plays_same`]) keeps its looks
/// where the server allows client mods. A server's mod of the other game (a server whose
/// rotation plays both) is not this battle's.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_for_battle(
    mods_dir: &Path,
    records: &[ModRecord],
    enabled: &[String],
    catalogue: &Catalogue,
    family: GameFamily,
    server_mods: &[ServerModInfo],
    allow_client_mods: bool,
    battle_query: Option<&str>,
) -> SessionModPlan {
    let mission = battle_query.and_then(bfe_content::mods::query_mission_id);
    let map = battle_query.map(|q| bfe_content::mission::Query::parse(q).get("map").to_string()).unwrap_or_default();
    // Keep optional local overlays in sync with the single-player Classic fallback.
    // Required server mods still need their own compatible copy.
    let enabled = if records.iter().any(|r| r.game == family && r.needs_swbf2_refresh() && enabled.contains(&r.id)) {
        &[][..]
    } else {
        enabled
    };
    let mut out = SessionModPlan::default();
    let server_mods: Vec<&ServerModInfo> = server_mods.iter().filter(|m| m.is_for(family)).collect();
    // The player's copy of each server mod: the same files, under the server's id or another.
    let copies: Vec<Option<&ModRecord>> =
        server_mods.iter().map(|m| bfe_content::mods::server_copy(records, family, &m.as_server_mod())).collect();
    for (&server_mod, same) in server_mods.iter().zip(&copies) {
        let local = records.iter().find(|r| r.id == server_mod.id && r.game == family);
        if let Some((copy, root)) = same.and_then(|r| Some((r, r.active_prepared_dir(mods_dir)?))) {
            out.active_overlays.push(root);
            if !enabled.contains(&copy.id) {
                out.switched_on.push(server_mod.name.clone());
            }
            continue;
        }
        if mission.as_deref().is_some_and(|m| server_mod.same_play.iter().any(|s| s == m)) && !server_mod.needed_for(&map, mission.as_deref()) {
            if server_mod.replaces || server_mod.maps.is_empty() {
                out.looks_only.push(server_mod.clone());
            } else {
                out.other_maps.push(server_mod.clone());
            }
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
        if server_mods.iter().any(|m| &m.id == id) || copies.iter().flatten().any(|copy| &copy.id == id) {
            continue;
        }
        let Some(record) = records.iter().find(|r| &r.id == id && r.game == family) else { continue };
        let looks = mission.as_deref().is_some_and(|m| record.plays_same(mods_dir, m));
        if allow_client_mods && (record.impact() == ModImpact::CosmeticOnly || looks) {
            out.active_overlays.extend(record.active_prepared_dir(mods_dir));
        } else if allow_client_mods && mission.is_some() && !record.replaces.is_empty() {
            out.presentation_only_names.push(record.name.clone());
        } else {
            out.auto_disabled_names.push(record.name.clone());
        }
    }
    out
}

impl crate::mods::ModContext {
    /// [`crate::mods::ModContext::effective_session_mods`] for the battle the server is on
    /// (`battle_query`, its `/info` or listing query; [`plan_for_battle`]).
    pub fn session_mods_for_battle(
        &self,
        family: GameFamily,
        server_mods: &[ServerModInfo],
        allow_client_mods: bool,
        battle_query: Option<&str>,
    ) -> Result<SessionModPlan, String> {
        let records = bfe_content::mods::scan_installed_records(&self.mods_dir)?;
        let state = self.load_state()?;
        let active = state.for_profile(self.profile.as_deref());
        let enabled: &[String] = if active.classic_only { &[] } else { &active.enabled };
        let catalogue = self.load_cached_catalogue();
        Ok(plan_for_battle(&self.mods_dir, &records, enabled, &catalogue, family, server_mods, allow_client_mods, battle_query))
    }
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
                        content_hash: sha.into(), size_bytes: size, source_url: None, maps: vec!["qq1".into()],
                        page_url: None, replaces: false, same_play: Vec::new(), files_hash: None, choices: Default::default(), game: None }
    }

    #[test]
    fn a_mod_the_featured_list_offers_from_its_page_is_in_it_and_one_pinned_to_another_archive_is_not() {
        let mods = std::env::temp_dir().join("bfe-mods-session-featured-unread");
        let catalogue: Catalogue = serde_json::from_value(json!({"mods": [
            {"id": "page", "game": "swbf2", "name": "Page", "page_url": "https://example.invalid/page"},
            {"id": "pinned", "game": "swbf2", "name": "Pinned", "sha256": "a".repeat(64)}]})).unwrap();
        let b = "b".repeat(64);
        let on_server = [server("page", &b, 0.0), server("pinned", &b, 0.0), server("unlisted", &b, 0.0)];
        let plan = plan(&mods, &[], &[], &catalogue, GameFamily::Swbf2, &on_server, true);
        let listed: Vec<(&str, bool)> = plan.missing.iter().map(|m| (m.server_mod.id.as_str(), m.in_featured_list())).collect();
        assert_eq!(listed, [("page", true), ("pinned", false), ("unlisted", false)]);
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
        assert!(plan.switched_on.is_empty(), "the server's mod is on here too");
        let off: Vec<String> = enabled.iter().filter(|id| *id != "held").cloned().collect();
        let off = super::plan(&mods, &records, &off, &catalogue, GameFamily::Swbf1, &on_server, true);
        assert_eq!(off.active_overlays, plan.active_overlays, "played as the server plays it");
        assert_eq!(off.switched_on, ["Invented held"], "and the player is told");

        let strict = super::plan(&mods, &records, &enabled, &catalogue, GameFamily::Swbf1, &on_server, false);
        assert_eq!(strict.auto_disabled_names, ["Invented mine", "Invented voices"], "no client mods at all on this server");
        let classic = super::plan(&mods, &records, &[], &catalogue, GameFamily::Swbf1, &[], true);
        assert_eq!(classic, SessionModPlan::default(), "an unmodded server and no enabled mods: nothing");
        let _ = fs::remove_dir_all(&mods);
    }

    #[test]
    fn an_old_battlefront_ii_mod_pauses_client_overlays_without_satisfying_a_server_requirement() {
        let mods = std::env::temp_dir().join(format!("bfe-session-classic-{}", crate::archive::random_hex_suffix()));
        let generation = bfe_content::mods::swbf2_prepared_generation();
        let hash = "a".repeat(64);
        let mut old = record("old", "swbf2", &["map"], &hash, bfe_content::mods::SWBF2_LAYOUT_GENERATION - 1);
        old.installed_at = Some("2026-12-19".into());
        let voices = record("voices", "swbf2", &["sound"], &"b".repeat(64), generation);
        let ready = voices.prepared_dir(&mods, generation);
        fs::create_dir_all(&ready).unwrap();
        let records = [old, voices];
        let catalogue: Catalogue = serde_json::from_value(json!({"mods": []})).unwrap();
        let enabled = vec!["voices".into(), "old".into()];
        let family = GameFamily::Swbf2;
        let local = |ids: &[String]| plan(&mods, &records, ids, &catalogue, family, &[], true);
        assert_eq!(local(&enabled), SessionModPlan::default());
        assert_eq!(local(&enabled[..1]).active_overlays, [ready]);
        let mut required = server("old", &hash, 1000.);
        required.game = Some(family);
        let remote = plan(&mods, &records, &enabled, &catalogue, family, &[required], true);
        assert_eq!(remote.missing.len(), 1);
        assert!(remote.active_overlays.is_empty());
        let _ = fs::remove_dir_all(&mods);
    }

    #[test]
    fn a_battle_a_mod_plays_the_same_needs_no_copy_of_it_and_keeps_the_players_own_looks() {
        let mods = std::env::temp_dir().join(format!("bfe-mods-session-looks-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let a = "a".repeat(64);
        let mut finer = record("finer", "swbf2", &["side"], &a, 16);
        finer.replaces = vec![bfe_content::mods::ModReplacement { kind: bfe_content::mods::ModKind::Side, target: "side/aaa.lvl".into() }];
        let prepared = finer.prepared_dir(&mods, 16);
        fs::create_dir_all(&prepared).unwrap();
        let fingerprint = |c: char| format!("bfe-content-sha256-{}", c.to_string().repeat(64));
        let mut play = bfe_content::mods::ModPlay::default();
        play.missions.insert("swbf2/qq1:cw:con".into(), bfe_content::mods::MissionPlay { stock: fingerprint('1'), with_mod: fingerprint('1'), differs: vec![] });
        play.missions.insert("swbf2/qq1:gcw:con".into(), bfe_content::mods::MissionPlay { stock: fingerprint('1'), with_mod: fingerprint('2'), differs: vec!["/sides/aaa/units.json".into()] });
        bfe_content::mods::write_mod_play(&prepared, &play).unwrap();
        let catalogue: Catalogue = serde_json::from_value(json!({"mods": []})).unwrap();
        let enabled = vec!["finer".to_string()];
        let records = vec![finer.clone()];
        let cw = Some("?map=swbf2/qq1&side=rep&ai=enhanced&seed=1");
        let gcw = Some("?map=swbf2/qq1&side=all&ai=enhanced&seed=1");

        // A stock server: the player's mod keeps its looks where it plays the same.
        let own = |query, allow| plan_for_battle(&mods, &records, &enabled, &catalogue, GameFamily::Swbf2, &[], allow, query);
        assert_eq!(own(cw, true).active_overlays, vec![prepared.clone()]);
        assert!(own(cw, true).auto_disabled_names.is_empty());
        let changed = own(gcw, true);
        assert_eq!(changed.presentation_only_names, ["Invented finer"], "it changes this battle's play: its looks only");
        assert!(changed.auto_disabled_names.is_empty() && changed.active_overlays.is_empty());
        assert_eq!(own(cw, false).auto_disabled_names, ["Invented finer"], "the server forbids client mods");
        assert_eq!(own(None, true).auto_disabled_names, ["Invented finer"], "no battle named: as before");

        // A server playing a mod this player lacks: needed only where it changes the play.
        let mut on_server = server("finer-server", &"f".repeat(64), 5000.0);
        (on_server.maps, on_server.replaces, on_server.same_play) = (Vec::new(), true, vec!["swbf2/qq1:cw:con".into()]);
        let joining = |query| plan_for_battle(&mods, &[], &[], &catalogue, GameFamily::Swbf2, std::slice::from_ref(&on_server), true, query);
        let looks = joining(cw);
        assert!(looks.missing.is_empty() && looks.missing_total_bytes == 0.0, "{looks:?}");
        assert_eq!(looks.looks_only.len(), 1);
        assert_eq!(joining(gcw).missing.len(), 1);
        assert_eq!(joining(None).missing.len(), 1);
        let _ = fs::remove_dir_all(&mods);
    }

    // A server's mod that only adds a map is not this battle's on another map (said as such, not
    // as looks), and is needed on its own; a server whose rotation plays both games needs only
    // the battle's game's mods.
    #[test]
    fn a_battle_needs_only_its_own_games_mods_and_not_a_map_it_is_not_on() {
        let mods = std::env::temp_dir().join(format!("bfe-mods-session-maps-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let catalogue: Catalogue = serde_json::from_value(json!({"mods": []})).unwrap();
        let mut map_mod = server("qq9-map", &"9".repeat(64), 100.0);
        (map_mod.maps, map_mod.same_play, map_mod.game) = (vec!["qq9".into()], vec!["swbf2/qq1:cw:con".into()], Some(GameFamily::Swbf2));
        let mut old_map = server("old-map", &"8".repeat(64), 100.0);
        (old_map.maps, old_map.game) = (vec!["om1".into()], Some(GameFamily::Swbf1));
        let on_server = [old_map, map_mod];
        let joining = |family, query| plan_for_battle(&mods, &[], &[], &catalogue, family, &on_server, true, query);

        let other = joining(GameFamily::Swbf2, Some("?map=swbf2/qq1&side=rep&ai=enhanced&seed=1"));
        assert!(other.missing.is_empty() && other.looks_only.is_empty(), "{other:?}");
        assert_eq!(other.other_maps.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["qq9-map"]);
        let own = joining(GameFamily::Swbf2, Some("?map=swbf2/qq9&side=rep&ai=enhanced&seed=1"));
        assert_eq!(own.missing.iter().map(|m| m.server_mod.id.as_str()).collect::<Vec<_>>(), ["qq9-map"], "its own map");
        let old = joining(GameFamily::Swbf1, Some("?map=om1&side=rep&ai=enhanced&seed=1"));
        assert_eq!(old.missing.iter().map(|m| m.server_mod.id.as_str()).collect::<Vec<_>>(), ["old-map"], "the other game's mod is not this battle's");
        assert_eq!(bfe_online::mods::mod_needed_for(&on_server, "om1", None).map(|m| m.id.as_str()), Some("old-map"));
        assert!(bfe_online::mods::mod_needed_for(&on_server, "swbf2/qq1", Some("swbf2/qq1:cw:con")).is_none());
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
