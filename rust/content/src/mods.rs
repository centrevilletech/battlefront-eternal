//! On-disk mod records (`bfe-mod.json`) and activation state (`mods/state.json`)
//! shared by the desktop manager, the client and the dedicated server
//! (docs/mods-internals.md).
//!
//! The game's prepared library is never modified: a prepared mod keeps a
//! complete content root of its own under `mods/<id>/prepared/<generation>/`,
//! and a battle on one of its maps is played from that root
//! ([`battle_content_root`]). With no mod enabled, or "Classic only" on, every
//! battle is played from the library as before.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bfe_family::GameFamily;
use serde::{Deserialize, Serialize, Serializer};

use crate::files::read_file;
pub use crate::mods_overlay::prune_overlay_cache;
use crate::mods_overlay::{compose_root, OverlayLayer};

/// Schema version of `bfe-mod.json`.
pub const MOD_RECORD_SCHEMA: u32 = 1;

/// Schema version of `mods/state.json`.
pub const MOD_STATE_SCHEMA: u32 = 1;

/// Filename of a mod's metadata record inside `mods/<id>/`.
pub const MOD_RECORD_FILE: &str = "bfe-mod.json";

/// Filename of the activation and load-order record inside `mods/`.
pub const MOD_STATE_FILE: &str = "state.json";

/// Maximum size of a mod JSON record read from disk (4 MiB).
const MAX_RECORD_BYTES: u32 = 4 * 1024 * 1024;

fn default_record_schema() -> u32 {
    MOD_RECORD_SCHEMA
}

fn default_state_schema() -> u32 {
    MOD_STATE_SCHEMA
}

/// Serializes a non-negative finite byte count stored in `f64` as a whole JSON
/// integer when possible so JSON records stay clean and readable.
pub fn serialize_whole_f64<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    let clamped = if value.is_finite() && *value >= 0.0 {
        value.trunc()
    } else {
        0.0
    };
    let digits = format!("{clamped:.0}");
    if let Ok(number) = digits.parse::<serde_json::Number>() {
        number.serialize(serializer)
    } else {
        0u32.serialize(serializer)
    }
}

/// Category of content carried by a mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModKind {
    Map,
    Side,
    Sound,
    Interface,
    TotalConversion,
    Other,
}

/// Whether a mod can change simulation state or is strictly client-side cosmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModImpact {
    /// Sound or interface only: cannot change collision, weapons, classes, or maps.
    CosmeticOnly,
    /// Maps, sides, models/collision, weapons, common/scripts, or total conversions.
    SimulationAffecting,
}

/// One mission added by a map mod or total conversion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModMission {
    /// Canonical playlist identifier, e.g. `"swbf2/abc1:cw:con"` or `"swbf1/tat3:cw:conquest"`.
    pub id: String,
    /// Lowercase map identifier, e.g. `"abc1"`.
    pub map: String,
    /// Localized display title from the mod's localization table or script.
    pub map_name: String,
    /// Era code (`"cw"`, `"gcw"`, or a custom era code).
    pub era: String,
    /// Localized era display name.
    #[serde(default)]
    pub era_name: String,
    /// Mode code (`"con"`, `"ctf"`, `"1flag"`, `"eli"`, `"ass"`, `"hunt"`, `"xl"`, `"conquest"`).
    pub mode: String,
    /// Localized mode display name.
    #[serde(default)]
    pub mode_name: String,
    /// Mission script identifier inside the mod's `mission.lvl`.
    pub script: String,
    /// Whether the mod listed this mission for multiplayer as well as Instant Action.
    #[serde(default)]
    pub online: bool,
}

/// One stock asset tree or archive replaced by a mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModReplacement {
    pub kind: ModKind,
    /// Normalized lowercase path relative to `data/_lvl_pc` (e.g. `"side/rep.lvl"`).
    pub target: String,
}

/// On-disk record stored at `mods/<id>/bfe-mod.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModRecord {
    #[serde(default = "default_record_schema")]
    pub schema: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    pub game: GameFamily,
    #[serde(default)]
    pub kinds: Vec<ModKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_sha256: Option<String>,
    #[serde(default, serialize_with = "serialize_whole_f64")]
    pub archive_bytes: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    #[serde(default)]
    pub description: String,
    /// Relative addon directories found inside `source/` (e.g. `["addon/abc"]`).
    #[serde(default)]
    pub addon_dirs: Vec<String>,
    /// Relative replacement data roots found inside `source/` (e.g. `["data/_lvl_pc"]`).
    #[serde(default)]
    pub data_roots: Vec<String>,
    #[serde(default)]
    pub missions: Vec<ModMission>,
    #[serde(default)]
    pub replaces: Vec<ModReplacement>,
    #[serde(default)]
    pub problems: Vec<String>,
    /// Ids of mods this one needs installed and enabled with it (the catalogue's `requires`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// Deterministic SHA-256 digest over the mod's prepared gameplay files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_hash: Option<String>,
    /// Generation number of `mods/<id>/prepared/<generation>/` when prepared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_generation: Option<u32>,
    #[serde(default, serialize_with = "serialize_whole_f64")]
    pub prepared_bytes: f64,
    /// Relative path inside `prepared/<gen>/` or `source/` to a local card picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_picture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<String>,
}

impl ModRecord {
    /// Classifies whether this mod can alter simulation state or is strictly
    /// client-side cosmetic (sound and interface only).
    pub fn impact(&self) -> ModImpact {
        classify_impact(&self.kinds, &self.replaces, !self.missions.is_empty() || !self.addon_dirs.is_empty())
    }

    /// Directory holding this mod's prepared files for `generation`.
    pub fn prepared_dir(&self, mods_dir: &Path, generation: u32) -> PathBuf {
        mods_dir
            .join(&self.id)
            .join("prepared")
            .join(generation.to_string())
    }

    /// Directory holding this mod's currently recorded prepared generation, if any.
    pub fn active_prepared_dir(&self, mods_dir: &Path) -> Option<PathBuf> {
        let gen = self.prepared_generation?;
        let dir = self.prepared_dir(mods_dir, gen);
        dir.is_dir().then_some(dir)
    }

    /// The hash a server declares for this mod and a player's copy is compared with: the
    /// SHA-256 of the archive it was installed from, else that of its prepared files.
    pub fn declared_hash(&self) -> Option<&str> {
        self.archive_sha256.as_deref().or(self.prepared_hash.as_deref())
    }

    /// Its name as a player is told it: name, version and authors.
    pub fn credit(&self) -> String {
        let mut text = self.name.clone();
        if !self.version.trim().is_empty() {
            text = format!("{text} {}", self.version.trim());
        }
        if !self.authors.is_empty() {
            text = format!("{text} by {}", self.authors.join(", "));
        }
        text
    }
}

/// Classifies a mod's simulation impact from its detected kinds, replaced
/// targets, and whether it adds addon maps.
pub fn classify_impact(
    kinds: &[ModKind],
    replaces: &[ModReplacement],
    has_maps_or_addons: bool,
) -> ModImpact {
    if has_maps_or_addons || kinds.is_empty() {
        return ModImpact::SimulationAffecting;
    }
    for kind in kinds {
        match kind {
            ModKind::Sound | ModKind::Interface => {}
            ModKind::Map | ModKind::Side | ModKind::TotalConversion | ModKind::Other => {
                return ModImpact::SimulationAffecting;
            }
        }
    }
    for rep in replaces {
        let target = rep.target.to_ascii_lowercase();
        let cosmetic_target = target.starts_with("sound/")
            || target.starts_with("movies/")
            || target.starts_with("load/")
            || target.starts_with("shell/")
            || target == "shell.lvl"
            || target == "inshell.lvl"
            || target == "core.lvl"
            || target.ends_with("/shell.lvl")
            || target.ends_with("/core.lvl")
            || target.ends_with(".mvs")
            || target.ends_with(".bnk");
        if !cosmetic_target {
            return ModImpact::SimulationAffecting;
        }
    }
    ModImpact::CosmeticOnly
}

/// Activation state for one profile (or the default profile).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileModState {
    /// Disables all mods so the game runs strictly as the unmodded original.
    #[serde(default)]
    pub classic_only: bool,
    /// Ordered list of enabled mod IDs (later entries win on replacement conflicts).
    #[serde(default)]
    pub enabled: Vec<String>,
}

/// Persistent mod activation state stored at `mods/state.json`.
///
/// Never created while no mod is installed, so a default profile stays
/// byte-identical until the player installs a mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModState {
    #[serde(default = "default_state_schema")]
    pub schema: u32,
    #[serde(flatten)]
    pub default: ProfileModState,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, ProfileModState>,
}

impl Default for ModState {
    fn default() -> Self {
        Self {
            schema: MOD_STATE_SCHEMA,
            default: ProfileModState::default(),
            profiles: BTreeMap::new(),
        }
    }
}

impl ModState {
    /// Returns the active [`ProfileModState`] for `profile`, falling back to
    /// the default state when `profile` is `None` or has no override yet.
    pub fn for_profile(&self, profile: Option<&str>) -> &ProfileModState {
        profile
            .filter(|name| !name.trim().is_empty())
            .and_then(|name| self.profiles.get(name))
            .unwrap_or(&self.default)
    }

    /// Returns a mutable [`ProfileModState`] for `profile`, cloning the default
    /// state on first profile-specific edit.
    pub fn for_profile_mut(&mut self, profile: Option<&str>) -> &mut ProfileModState {
        match profile.filter(|name| !name.trim().is_empty()) {
            Some(name) => {
                if !self.profiles.contains_key(name) {
                    let seed = self.default.clone();
                    self.profiles.insert(name.to_string(), seed);
                }
                self.profiles.get_mut(name).expect("profile inserted above")
            }
            None => &mut self.default,
        }
    }
}

/// Validates a mod slug identifier: 1..=64 ASCII lowercase alphanumeric, `-`, or `_`,
/// starting with an alphanumeric character and never a reserved Windows device name.
pub fn validate_mod_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 {
        return Err("Mod identifier must be 1 to 64 characters long.".to_string());
    }
    let bytes = id.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err(format!("Invalid mod identifier: {id}"));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(format!("Invalid mod identifier: {id}"));
    }
    let reserved = matches!(id, "con" | "prn" | "aux" | "nul")
        || ((id.starts_with("com") || id.starts_with("lpt"))
            && id.len() == 4
            && bytes[3].is_ascii_digit()
            && bytes[3] != b'0');
    if reserved {
        return Err(format!("Reserved mod identifier: {id}"));
    }
    Ok(())
}

/// Normalizes an arbitrary display name or archive stem into a valid mod slug.
pub fn slugify_mod_id(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace() || ch == '.')
            && !out.is_empty()
            && !last_dash
        {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() || validate_mod_id(&out).is_err() {
        format!("mod-{}", if out.is_empty() { "pack" } else { &out })
            .chars()
            .take(64)
            .collect()
    } else {
        out
    }
}

/// Reads `mods/<id>/bfe-mod.json` from `mod_dir`.
pub fn read_mod_record(mod_dir: &Path) -> Result<ModRecord, String> {
    let path = mod_dir.join(MOD_RECORD_FILE);
    let raw = read_file(&path, MAX_RECORD_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let record: ModRecord = serde_json::from_slice(&raw)
        .map_err(|e| format!("Invalid {}: {e}", path.display()))?;
    validate_mod_id(&record.id)?;
    Ok(record)
}

/// Reads `mods/state.json` under `mods_dir`, returning the default empty state
/// if the file does not exist.
pub fn read_mod_state(mods_dir: &Path) -> Result<ModState, String> {
    let path = mods_dir.join(MOD_STATE_FILE);
    match read_file(&path, MAX_RECORD_BYTES) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map_err(|e| format!("Invalid {}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ModState::default()),
        Err(e) => Err(format!("Failed reading {}: {e}", path.display())),
    }
}

/// Scans `mods_dir` for installed `bfe-mod.json` records sorted by id.
/// Missing `mods_dir` returns an empty list without creating the folder.
pub fn scan_installed_records(mods_dir: &Path) -> Result<Vec<ModRecord>, String> {
    let entries = match fs::read_dir(mods_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Failed reading {}: {e}", mods_dir.display())),
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') || name == "cache" || validate_mod_id(&name).is_err() {
            continue;
        }
        let path = entry.path();
        if !path.join(MOD_RECORD_FILE).is_file() {
            continue;
        }
        if let Ok(record) = read_mod_record(&path) {
            if record.id == name {
                records.push(record);
            }
        }
    }
    records.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(records)
}

/// Resolves ordered prepared mod directories for an explicit list of mod IDs
/// (used by dedicated servers whose `config.json` lists `mods`).
pub fn prepared_dirs_for_ids(
    mods_dir: &Path,
    family: GameFamily,
    mod_ids: &[String],
    expected_generation: Option<u32>,
) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    for id in mod_ids {
        validate_mod_id(id)?;
        let mod_dir = mods_dir.join(id);
        let record = read_mod_record(&mod_dir)?;
        if record.game != family {
            continue;
        }
        if let Some(expected) = expected_generation {
            if record.prepared_generation != Some(expected) {
                return Err(format!(
                    "Mod '{}' is prepared for generation {:?}, expected {expected}.",
                    record.name, record.prepared_generation
                ));
            }
        }
        let prep_dir = record
            .active_prepared_dir(mods_dir)
            .ok_or_else(|| format!("Mod '{}' has not been prepared yet.", record.name))?;
        dirs.push(prep_dir);
    }
    Ok(dirs)
}

/// The enabled mods of `family` that are prepared, in load order (later wins), for
/// `profile`; none while "Classic only" is on or no mod is installed (nothing is read
/// but the absence of `mods/state.json`).
pub fn enabled_prepared(mods_dir: &Path, family: GameFamily, profile: Option<&str>) -> Vec<ModRecord> {
    if !mods_dir.join(MOD_STATE_FILE).is_file() {
        return Vec::new();
    }
    let Ok(state) = read_mod_state(mods_dir) else {
        return Vec::new();
    };
    let active = state.for_profile(profile);
    if active.classic_only {
        return Vec::new();
    }
    active
        .enabled
        .iter()
        .filter(|id| validate_mod_id(id).is_ok())
        .filter_map(|id| read_mod_record(&mods_dir.join(id)).ok())
        .filter(|record| record.game == family && record.active_prepared_dir(mods_dir).is_some())
        .collect()
}

/// The enabled, prepared replacement mods of `family` in load order (later wins);
/// empty while "Classic only" is on or no replacement mod is enabled.
pub fn replacement_overlays(mods_dir: &Path, family: GameFamily, profile: Option<&str>) -> Vec<ModRecord> {
    enabled_prepared(mods_dir, family, profile)
        .into_iter()
        .filter(|record| !record.replaces.is_empty())
        .collect()
}

/// The enabled, prepared mod that offers `map` of `family` (the last in load order when
/// two do), if any.
pub fn map_mod(mods_dir: &Path, family: GameFamily, map: &str, profile: Option<&str>) -> Option<ModRecord> {
    enabled_prepared(mods_dir, family, profile)
        .into_iter()
        .rev()
        .find(|record| record.missions.iter().any(|m| m.map == map))
}

/// The content root an online battle on `map` of `family` is played from: the prepared
/// root of an installed mod the server plays (`server`: its ids and declared hashes) that
/// offers the map and is the server's version, with any held server replacement mods
/// overlaid in server order, else `content_root`. A player's own mod the server does not
/// play is never read here.
pub fn session_content_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    server: &[(&str, &str)],
) -> PathBuf {
    session_battle_root(mods_dir, content_root, family, map, server, false, None)
}

/// [`session_content_root`] with optional client-only cosmetic replacement overlays
/// (`allow_client_mods`): when allowed by the server and "Classic only" is off, the
/// player's own enabled `CosmeticOnly` replacement mods apply only their cosmetic asset
/// paths (`audio/`, `common/shell/`, `common/hud/`) so simulation admission digests stay
/// untouched. Simulation-affecting client mods the server does not play are never read.
pub fn session_battle_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    server: &[(&str, &str)],
    allow_client_mods: bool,
    profile: Option<&str>,
) -> PathBuf {
    let held_server: Vec<(ModRecord, PathBuf)> = server
        .iter()
        .filter(|(id, _)| validate_mod_id(id).is_ok())
        .filter_map(|(id, hash)| read_mod_record(&mods_dir.join(id)).ok().map(|record| (record, *hash)))
        .filter(|(record, hash)| {
            record.game == family
                && record.declared_hash().is_some_and(|h| h.eq_ignore_ascii_case(hash))
        })
        .filter_map(|(record, _)| {
            let dir = record.active_prepared_dir(mods_dir)?;
            Some((record, dir))
        })
        .collect();

    let base_root = held_server
        .iter()
        .rev()
        .find(|(record, _)| record.missions.iter().any(|m| m.map == map))
        .map(|(_, dir)| dir.clone())
        .unwrap_or_else(|| content_root.to_path_buf());

    let client_cosmetics: Vec<(ModRecord, PathBuf)> = if allow_client_mods {
        enabled_prepared(mods_dir, family, profile)
            .into_iter()
            .filter(|record| {
                !record.replaces.is_empty()
                    && record.impact() == ModImpact::CosmeticOnly
                    && !server.iter().any(|(id, _)| *id == record.id)
            })
            .filter_map(|record| {
                let dir = record.active_prepared_dir(mods_dir)?;
                Some((record, dir))
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut layers: Vec<OverlayLayer<'_>> = Vec::new();
    for (record, dir) in &held_server {
        if !record.replaces.is_empty() {
            layers.push(OverlayLayer {
                record,
                prepared_dir: dir.clone(),
                cosmetic_only: false,
            });
        }
    }
    for (record, dir) in &client_cosmetics {
        layers.push(OverlayLayer {
            record,
            prepared_dir: dir.clone(),
            cosmetic_only: true,
        });
    }
    if layers.is_empty() {
        return base_root;
    }
    compose_root(mods_dir, &base_root, family, map, &layers)
}

/// The content root shell/menu assets of `family` are read from: when enabled prepared
/// replacement mods exist (and "Classic only" is off), an overlay root applying them in
/// load order; otherwise `content_root` directly.
pub fn shell_content_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    profile: Option<&str>,
) -> PathBuf {
    let active = replacement_overlays(mods_dir, family, profile);
    if active.is_empty() {
        return content_root.to_path_buf();
    }
    let layers: Vec<OverlayLayer<'_>> = active
        .iter()
        .filter_map(|record| {
            let dir = record.active_prepared_dir(mods_dir)?;
            Some(OverlayLayer {
                record,
                prepared_dir: dir,
                cosmetic_only: false,
            })
        })
        .collect();
    compose_root(mods_dir, content_root, family, "", &layers)
}

/// The content root a battle on `map` of `family` is played from: the prepared root of
/// the enabled mod that offers the map ([`map_mod`]), else `content_root` itself, with
/// any enabled prepared replacement mods of `family` overlaid in load order (later wins).
/// Under "Classic only" or with no enabled mods, returns `content_root` untouched.
pub fn battle_content_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    profile: Option<&str>,
) -> PathBuf {
    let active = enabled_prepared(mods_dir, family, profile);
    if active.is_empty() {
        return content_root.to_path_buf();
    }
    let base_root = active
        .iter()
        .rev()
        .find(|record| record.missions.iter().any(|m| m.map == map))
        .and_then(|record| record.active_prepared_dir(mods_dir))
        .unwrap_or_else(|| content_root.to_path_buf());
    let layers: Vec<OverlayLayer<'_>> = active
        .iter()
        .filter(|record| !record.replaces.is_empty())
        .filter_map(|record| {
            let dir = record.active_prepared_dir(mods_dir)?;
            Some(OverlayLayer {
                record,
                prepared_dir: dir,
                cosmetic_only: false,
            })
        })
        .collect();
    if layers.is_empty() {
        return base_root;
    }
    compose_root(mods_dir, &base_root, family, map, &layers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bfe-content-mods-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos())
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn invented_record(id: &str, game: GameFamily, kinds: Vec<ModKind>) -> ModRecord {
        ModRecord {
            schema: MOD_RECORD_SCHEMA,
            id: id.to_string(),
            name: format!("Invented {id}"),
            version: "1.0".to_string(),
            authors: vec!["Test Author".to_string()],
            game,
            kinds,
            source_url: None,
            page_url: Some("https://example.invalid/mod".to_string()),
            archive_sha256: None,
            archive_bytes: 2048.0,
            licence: Some("MIT".to_string()),
            description: "Synthetic test mod.".to_string(),
            addon_dirs: Vec::new(),
            data_roots: Vec::new(),
            missions: Vec::new(),
            replaces: Vec::new(),
            problems: Vec::new(),
            requires: Vec::new(),
            prepared_hash: Some("a".repeat(64)),
            prepared_generation: Some(14),
            prepared_bytes: 4096.0,
            local_picture: None,
            installed_at: None,
        }
    }

    #[test]
    fn record_round_trips_with_whole_integer_byte_counts() {
        let mut rec = invented_record("aurora-outpost", GameFamily::Swbf2, vec![ModKind::Map]);
        rec.archive_bytes = 5_368_709_120.0; // 5 GiB exact in f64
        rec.missions.push(ModMission {
            id: "swbf2/aur1:cw:con".to_string(),
            map: "aur1".to_string(),
            map_name: "Aurora Outpost".to_string(),
            era: "cw".to_string(),
            era_name: "Clone Wars".to_string(),
            mode: "con".to_string(),
            mode_name: "Conquest".to_string(),
            script: "aur1c_con".to_string(),
            online: true,
        });
        let text = serde_json::to_string(&rec).unwrap();
        assert!(text.contains("\"archiveBytes\":5368709120"), "{text}");
        assert!(!text.contains("5368709120.0"), "{text}");
        let parsed: ModRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, rec);
    }

    #[test]
    fn mod_id_validation_rejects_traversal_and_reserved_names() {
        assert!(validate_mod_id("kamino-night-v2").is_ok());
        assert!(validate_mod_id("abc_123").is_ok());
        assert!(validate_mod_id("").is_err());
        assert!(validate_mod_id("../escape").is_err());
        assert!(validate_mod_id("-leading-dash").is_err());
        assert!(validate_mod_id("UpperCase").is_err());
        assert!(validate_mod_id("con").is_err());
        assert!(validate_mod_id("com1").is_err());
        assert!(validate_mod_id("lpt9").is_err());
        assert_eq!(slugify_mod_id("My Cool Map v1.2!"), "my-cool-map-v1-2");
        assert!(validate_mod_id(&slugify_mod_id("CON")).is_ok());
    }

    #[test]
    fn impact_classification_separates_cosmetic_from_simulation_mods() {
        let sound_only = vec![ModReplacement {
            kind: ModKind::Sound,
            target: "sound/cw.lvl".to_string(),
        }];
        assert_eq!(
            classify_impact(&[ModKind::Sound], &sound_only, false),
            ModImpact::CosmeticOnly
        );
        let ui_only = vec![ModReplacement {
            kind: ModKind::Interface,
            target: "shell.lvl".to_string(),
        }];
        assert_eq!(
            classify_impact(&[ModKind::Interface], &ui_only, false),
            ModImpact::CosmeticOnly
        );
        let side_mod = vec![ModReplacement {
            kind: ModKind::Side,
            target: "side/rep.lvl".to_string(),
        }];
        assert_eq!(
            classify_impact(&[ModKind::Side], &side_mod, false),
            ModImpact::SimulationAffecting
        );
        assert_eq!(
            classify_impact(&[ModKind::Interface], &side_mod, false),
            ModImpact::SimulationAffecting
        );
        assert_eq!(
            classify_impact(&[ModKind::Sound], &sound_only, true),
            ModImpact::SimulationAffecting
        );
    }

    #[test]
    fn a_battle_on_a_mods_map_is_played_from_the_mods_root() {
        let mods_dir = temp_dir("battle-root");
        let library = mods_dir.join("library");
        for (id, map) in [("mod-one", "qq1"), ("mod-two", "qq1"), ("mod-three", "zz9")] {
            let mut rec = invented_record(id, GameFamily::Swbf2, vec![ModKind::Map]);
            rec.missions.push(ModMission {
                id: format!("swbf2/{map}:cw:con"),
                map: map.to_string(),
                map_name: map.to_uppercase(),
                era: "cw".to_string(),
                era_name: String::new(),
                mode: "con".to_string(),
                mode_name: String::new(),
                script: format!("{map}c_con"),
                online: true,
            });
            fs::create_dir_all(mods_dir.join(id).join("prepared/14")).unwrap();
            fs::write(mods_dir.join(id).join(MOD_RECORD_FILE), serde_json::to_vec(&rec).unwrap()).unwrap();
        }
        let root = |map: &str| battle_content_root(&mods_dir, &library, GameFamily::Swbf2, map, None);
        // Installed but nothing enabled: no state file, every battle from the library.
        assert_eq!(root("qq1"), library);
        assert!(!mods_dir.join(MOD_STATE_FILE).exists());

        let mut state = ModState::default();
        state.default.enabled = vec!["mod-two".into(), "mod-one".into(), "mod-three".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(root("qq1"), mods_dir.join("mod-one/prepared/14"), "the later of two mods wins");
        assert_eq!(root("zz9"), mods_dir.join("mod-three/prepared/14"));
        assert_eq!(root("tat2"), library, "a map no mod offers stays the library's");
        assert_eq!(battle_content_root(&mods_dir, &library, GameFamily::Swbf1, "zz9", None), library);
        assert_eq!(enabled_prepared(&mods_dir, GameFamily::Swbf2, None).len(), 3);

        fs::remove_dir_all(mods_dir.join("mod-one/prepared/14")).unwrap();
        assert_eq!(root("qq1"), mods_dir.join("mod-two/prepared/14"), "an unprepared mod is passed over");

        state.default.classic_only = true;
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(root("zz9"), library, "Classic only plays everything from the library");
        assert!(enabled_prepared(&mods_dir, GameFamily::Swbf2, None).is_empty());
        let _ = fs::remove_dir_all(&mods_dir);
    }

    #[test]
    fn an_online_battle_on_a_servers_mod_map_is_played_from_the_players_copy_of_that_version() {
        let mods_dir = temp_dir("session-root");
        let library = mods_dir.join("library");
        let mut rec = invented_record("city", GameFamily::Swbf1, vec![ModKind::Map]);
        rec.archive_sha256 = Some("a".repeat(64));
        rec.missions.push(ModMission {
            id: "swbf1/qq1:cw:conquest".into(), map: "qq1".into(), map_name: "QUARRY".into(), era: "cw".into(),
            era_name: String::new(), mode: "conquest".into(), mode_name: String::new(), script: "qq1c".into(), online: true,
        });
        rec.prepared_generation = Some(16);
        fs::create_dir_all(mods_dir.join("city/prepared/16")).unwrap();
        fs::write(mods_dir.join("city").join(MOD_RECORD_FILE), serde_json::to_vec(&rec).unwrap()).unwrap();
        let a = "A".repeat(64);
        let root = |map: &str, server: &[(&str, &str)]| session_content_root(&mods_dir, &library, GameFamily::Swbf1, map, server);
        assert_eq!(root("qq1", &[("city", &a)]), mods_dir.join("city/prepared/16"), "not enabled here, but the server plays it");
        assert_eq!(root("qq1", &[("city", &"b".repeat(64))]), library, "another version is not read");
        assert_eq!(root("qq1", &[]), library, "a mod the server does not play is never read");
        assert_eq!(root("nab2", &[("city", &a)]), library);
        assert_eq!(session_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[("city", &a)]), library);
        assert_eq!(rec.credit(), "Invented city 1.0 by Test Author");
        let _ = fs::remove_dir_all(&mods_dir);
    }

    #[test]
    fn replacement_overlays_apply_in_order_merge_manifests_and_respect_classic_only() {
        let root = temp_dir("repl-overlay");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);

        // Invented base library.
        for (rel, body) in [
            (".prepare-swbf2.json", r#"{"complete":true}"#),
            ("maps/qq1/map.json", r#"{"world":"base"}"#),
            ("maps/zz9/map.json", r#"{"world":"other"}"#),
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":100}}}"#),
            ("sides/aaa/textures/skin.png", "BASE_PNG"),
            ("sides/aaa/textures/other.png", "BASE_OTHER_PNG"),
            ("sides/aaa/textures/ktx2.json", r#"{"files":{"skin.png":{"ktx2":"skin.ktx2"},"other.png":{"ktx2":"other.ktx2"}}}"#),
            ("sides/bbb/units.json", r#"{"units":{"scout":{"hp":80}}}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw","qq1g_con":"qq1gcw"}}"#),
            ("audio/qq1cw/sound.json", r#"{"source":"base"}"#),
            ("audio/enhanced/qq1cw/manifest.json", r#"{"enhanced":"cw"}"#),
            ("audio/enhanced/qq1gcw/manifest.json", r#"{"enhanced":"gcw"}"#),
            ("common/common.json", r#"{"family":"swbf2","strings":{"00000001":"Base"},"animSkeletons":["human_0"]}"#),
            ("common/hud/presentation.json", r#"{"trees":{"1playerhud":"ingame/base/1.json"},"textures":{"base_tex":"common/base/t.png"}}"#),
            ("common/shell/load2.json", r#"{"display":{"backdrop":"common"},"maps":{"qq1":{"backdrop":"qq1","pictures":["load/qq1/base.png"]},"zz9":{"backdrop":"zz9"}},"languages":{"english":{"titles":{"qq1":"Base"},"tips":{}}}}"#),
            ("firstperson/manifest.json", r#"{"rigs":{"rig_a":{"model":"base"}},"classes":{"aaa/trooper":{"rig":"rig_a"}},"textures":{"t_a":"textures/t_a.png"}}"#),
        ] {
            let p = lib2.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }

        // Mod A: replaces side aaa (units + skin.png), replaces audio bank qq1cw, adds HUD texture & common string.
        let mut rec_a = invented_record("repl-a", GameFamily::Swbf2, vec![ModKind::Side, ModKind::Sound, ModKind::Interface]);
        rec_a.prepared_hash = Some("1".repeat(64));
        rec_a.replaces = vec![
            ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() },
            ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() },
            ModReplacement { kind: ModKind::Interface, target: "common.lvl".into() },
        ];
        let a_dir = mods_dir.join("repl-a/prepared/14/swbf2/.content");
        for (rel, body) in [
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":150}}}"#),
            ("sides/aaa/textures/skin.png", "MOD_A_PNG"),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw"}}"#),
            ("audio/qq1cw/sound.json", r#"{"source":"mod_a"}"#),
            ("common/common.json", r#"{"strings":{"00000002":"FromA"},"animSkeletons":["custom_0"]}"#),
            ("common/hud/presentation.json", r#"{"textures":{"mod_a_tex":"common/a/t.png"}}"#),
            ("firstperson/manifest.json", r#"{"rigs":{"rig_a":{"model":"mod_a"}}}"#),
        ] {
            let p = a_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        fs::write(mods_dir.join("repl-a").join(MOD_RECORD_FILE), serde_json::to_vec(&rec_a).unwrap()).unwrap();

        // Mod B: conflicts with Mod A on side/aaa.lvl, also replaces load2.json for qq1 and side bbb.
        let mut rec_b = invented_record("repl-b", GameFamily::Swbf2, vec![ModKind::Side, ModKind::Interface]);
        rec_b.prepared_hash = Some("2".repeat(64));
        rec_b.replaces = vec![
            ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() },
            ModReplacement { kind: ModKind::Interface, target: "load/qq1.lvl".into() },
        ];
        let b_dir = mods_dir.join("repl-b/prepared/14/swbf2/.content");
        for (rel, body) in [
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":250}}}"#),
            ("sides/aaa/textures/skin.png", "MOD_B_PNG"),
            ("common/shell/load2.json", r#"{"maps":{"qq1":{"backdrop":"qq1","pictures":["load/qq1/mod_b.png"]}},"languages":{"english":{"titles":{"qq1":"Mod B Title"}}}}"#),
            ("common/hud/presentation.json", r#"{"trees":{"1playerhud":"ingame/b/1.json"}}"#),
        ] {
            let p = b_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        fs::write(mods_dir.join("repl-b").join(MOD_RECORD_FILE), serde_json::to_vec(&rec_b).unwrap()).unwrap();

        // Order [repl-a, repl-b]: B wins conflicts on side/aaa, A's sound & HUD texture & common string stay!
        let mut state = ModState::default();
        state.default.enabled = vec!["repl-a".into(), "repl-b".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();

        let composed_ab = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        assert_ne!(composed_ab, library);
        let c_ab = crate::layout::family_dir(&composed_ab, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c_ab.join("sides/aaa/units.json")).unwrap(), r#"{"units":{"trooper":{"hp":250}}}"#);
        assert_eq!(fs::read_to_string(c_ab.join("sides/aaa/textures/skin.png")).unwrap(), "MOD_B_PNG");
        assert_eq!(fs::read_to_string(c_ab.join("sides/bbb/units.json")).unwrap(), r#"{"units":{"scout":{"hp":80}}}"#);
        assert_eq!(fs::read_to_string(c_ab.join("audio/qq1cw/sound.json")).unwrap(), r#"{"source":"mod_a"}"#);
        assert!(!c_ab.join("audio/enhanced/qq1cw").exists(), "replaced sound bank drops stock enhanced audio");
        assert!(c_ab.join("audio/enhanced/qq1gcw/manifest.json").is_file(), "unreplaced bank keeps enhanced audio");
        assert!(!c_ab.join("maps/zz9").exists(), "other maps stay out of composed root");

        // ktx2.json stripped overridden skin.png but kept unreplaced other.png.
        let ktx: serde_json::Value = serde_json::from_slice(&fs::read(c_ab.join("sides/aaa/textures/ktx2.json")).unwrap()).unwrap();
        assert!(ktx["files"].get("skin.png").is_none(), "overridden PNG dropped from ktx2.json");
        assert!(ktx["files"].get("other.png").is_some(), "unchanged PNG kept in ktx2.json");

        // Shared manifests merged cleanly across both mods and base.
        let common: serde_json::Value = serde_json::from_slice(&fs::read(c_ab.join("common/common.json")).unwrap()).unwrap();
        assert_eq!((common["strings"]["00000001"].as_str(), common["strings"]["00000002"].as_str()), (Some("Base"), Some("FromA")));
        assert_eq!(common["animSkeletons"].as_array().unwrap().len(), 2);

        let pres: serde_json::Value = serde_json::from_slice(&fs::read(c_ab.join("common/hud/presentation.json")).unwrap()).unwrap();
        assert_eq!(pres["trees"]["1playerhud"].as_str(), Some("ingame/b/1.json"));
        assert_eq!(pres["textures"]["base_tex"].as_str(), Some("common/base/t.png"));
        assert_eq!(pres["textures"]["mod_a_tex"].as_str(), Some("common/a/t.png"));

        let load2: serde_json::Value = serde_json::from_slice(&fs::read(c_ab.join("common/shell/load2.json")).unwrap()).unwrap();
        assert_eq!(load2["maps"]["qq1"]["pictures"][0].as_str(), Some("load/qq1/mod_b.png"));
        assert_eq!(load2["maps"]["zz9"]["backdrop"].as_str(), Some("zz9"));
        assert_eq!(load2["languages"]["english"]["titles"]["qq1"].as_str(), Some("Mod B Title"));

        let fp: serde_json::Value = serde_json::from_slice(&fs::read(c_ab.join("firstperson/manifest.json")).unwrap()).unwrap();
        assert_eq!(fp["rigs"]["rig_a"]["model"].as_str(), Some("mod_a"));
        assert_eq!(fp["classes"]["aaa/trooper"]["rig"].as_str(), Some("rig_a"));

        // Flip load order to [repl-b, repl-a]: A now wins conflicts on side/aaa!
        state.default.enabled = vec!["repl-b".into(), "repl-a".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let composed_ba = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        assert_ne!(composed_ba, composed_ab);
        let c_ba = crate::layout::family_dir(&composed_ba, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c_ba.join("sides/aaa/units.json")).unwrap(), r#"{"units":{"trooper":{"hp":150}}}"#);
        assert_eq!(fs::read_to_string(c_ba.join("sides/aaa/textures/skin.png")).unwrap(), "MOD_A_PNG");

        // Classic only returns the exact base library untouched.
        state.default.classic_only = true;
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), library);
        assert_eq!(fs::read_to_string(lib2.join("sides/aaa/units.json")).unwrap(), r#"{"units":{"trooper":{"hp":100}}}"#);
        assert_eq!(fs::read_to_string(lib2.join("sides/aaa/textures/skin.png")).unwrap(), "BASE_PNG");

        prune_overlay_cache(&mods_dir);
        assert!(!mods_dir.join(".overlay").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn online_session_overlays_server_replacements_and_only_cosmetic_client_mods_when_allowed() {
        let root = temp_dir("session-repl");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        fs::create_dir_all(lib2.join("sides/aaa")).unwrap();
        fs::create_dir_all(lib2.join("audio/qq1cw")).unwrap();
        fs::create_dir_all(lib2.join("maps/qq1")).unwrap();
        fs::write(lib2.join("maps/qq1/map.json"), b"{}").unwrap();
        fs::write(lib2.join("sides/aaa/units.json"), b"base-side").unwrap();
        fs::write(lib2.join("audio/qq1cw/sound.json"), b"base-sound").unwrap();

        // Cosmetic sound mod (enabled locally).
        let mut sound_mod = invented_record("sound-pack", GameFamily::Swbf2, vec![ModKind::Sound]);
        sound_mod.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
        sound_mod.prepared_hash = Some("3".repeat(64));
        let sp_dir = mods_dir.join("sound-pack/prepared/14/swbf2/.content");
        fs::create_dir_all(sp_dir.join("audio/qq1cw")).unwrap();
        fs::create_dir_all(sp_dir.join("sides/aaa")).unwrap();
        fs::write(sp_dir.join("audio/qq1cw/sound.json"), b"cosmetic-sound").unwrap();
        // Even if a rogue file sat under sides/ in a cosmetic mod, online cosmetic mode refuses it.
        fs::write(sp_dir.join("sides/aaa/units.json"), b"sneaky-side").unwrap();
        fs::write(mods_dir.join("sound-pack").join(MOD_RECORD_FILE), serde_json::to_vec(&sound_mod).unwrap()).unwrap();

        // Simulation-affecting side mod (enabled locally, NOT on server).
        let mut side_mod = invented_record("side-pack", GameFamily::Swbf2, vec![ModKind::Side]);
        side_mod.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        side_mod.prepared_hash = Some("4".repeat(64));
        let sd_dir = mods_dir.join("side-pack/prepared/14/swbf2/.content");
        fs::create_dir_all(sd_dir.join("sides/aaa")).unwrap();
        fs::write(sd_dir.join("sides/aaa/units.json"), b"local-side").unwrap();
        fs::write(mods_dir.join("side-pack").join(MOD_RECORD_FILE), serde_json::to_vec(&side_mod).unwrap()).unwrap();

        let mut state = ModState::default();
        state.default.enabled = vec!["sound-pack".into(), "side-pack".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();

        // Unmodded server with allow_client_mods = true: cosmetic sound applies, side does NOT.
        let allowed = session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[], true, None);
        let a2 = crate::layout::family_dir(&allowed, GameFamily::Swbf2);
        assert_eq!(fs::read(a2.join("audio/qq1cw/sound.json")).unwrap(), b"cosmetic-sound");
        assert_eq!(fs::read(a2.join("sides/aaa/units.json")).unwrap(), b"base-side");

        // Unmodded server with allow_client_mods = false: pure library.
        assert_eq!(session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[], false, None), library);

        // Modded server requiring side-pack: side-pack applies when hash matches!
        let server_hash = "4".repeat(64);
        let modded = session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[("side-pack", &server_hash)], false, None);
        let m2 = crate::layout::family_dir(&modded, GameFamily::Swbf2);
        assert_eq!(fs::read(m2.join("sides/aaa/units.json")).unwrap(), b"local-side");
        assert_eq!(fs::read(m2.join("audio/qq1cw/sound.json")).unwrap(), b"base-sound");

        let _ = fs::remove_dir_all(&root);
    }
}
