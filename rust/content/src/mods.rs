//! On-disk mod records (`bfe-mod.json`) and activation state (`mods/state.json`)
//! shared by the desktop manager, the client and the dedicated server
//! (docs/mods-internals.md).
//!
//! The game's prepared library is never modified: a prepared mod keeps its files
//! under `mods/<id>/prepared/<generation>/`, and a battle is played from the
//! library with every enabled mod that changes it laid over it in the player's
//! load order ([`battle_content_root`]). With no mod enabled, or "Classic only"
//! on, every battle is played from the library as before.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bfe_family::GameFamily;
use serde::{Deserialize, Serialize, Serializer};

use crate::files::read_file;
pub use crate::mods_overlay::{prune_overlay_cache, COMPOSED_OPTIONS_FILE};
use crate::mods_overlay::{compose_root_held, fnv1a_32, remakes_world, settle_worlds, OverlayLayer};
pub use crate::mods_overlay::{hold_overlay, mod_footprint, HeldRoot, MeasureOverlays, ModFootprint, OverlayHold};

/// The release's 2005 tools and runtime must agree about the layout of packed assets.
pub fn swbf2_prepared_generation() -> u32 {
    #[derive(Deserialize)]
    struct Versions {
        swbf2: u32,
    }
    static VERSION: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *VERSION.get_or_init(|| {
        serde_json::from_str::<Versions>(crate::prepare::CHECKOUT_CONTENT_VERSION_JSON)
            .expect("embedded 2005 content generation")
            .swbf2
    })
}

/// The oldest 2005 generation whose map descriptions and buffers fit the current one's.
/// Generation 24 changed only the pictures of the weapons on the HUD.
pub const SWBF2_LAYOUT_GENERATION: u32 = 23;

/// The first map generations with charged turret bolts (2004) and path collision (2005).
/// The latter also corrects mod soldiers' loadouts, borrowed moves and first-person arms.
const SWBF1_TURRET_GENERATION: u32 = 21;
const SWBF2_PATHS_AND_SOLDIERS_GENERATION: u32 = 26;
const SWBF2_PLACEMENTS_GENERATION: u32 = 27;

/// Whether 2005 files prepared at `generation` can share buffers with the current one's.
pub fn swbf2_layout_matches(generation: u32) -> bool {
    (SWBF2_LAYOUT_GENERATION..=swbf2_prepared_generation()).contains(&generation)
}

/// Schema version of `bfe-mod.json`.
pub const MOD_RECORD_SCHEMA: u32 = 1;

/// Schema version of `mods/state.json`.
pub const MOD_STATE_SCHEMA: u32 = 1;

/// Filename of a mod's metadata record inside `mods/<id>/`.
pub const MOD_RECORD_FILE: &str = "bfe-mod.json";

/// Filename of the activation and load-order record inside `mods/`.
pub const MOD_STATE_FILE: &str = "state.json";

/// The option a 2005 mod with a Shader Patch look carries (`on` by default): the player's
/// switch for that look.
pub const SHADER_PATCH_LOOK_OPTION: &str = "shader-patch-look";

/// The prepared file holding a 2005 mod's Shader Patch look (tools/zero_post_effects.py): read
/// by drawing alone, never by a battle's play.
pub const SHADER_PATCH_LOOK_FILE: &str = "common/post-effects.json";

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
    /// Optional 2005 AddMe map-list styling, independent of the battle's HUD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_color: Option<MapListColors>,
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
    /// The map's original localization key, also for split worlds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_name_key: Option<String>,
    /// AddMe can supply a literal description or a text key for this mission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_description: Option<String>,
    /// What the mission uses that this engine does not have (`tools/zero_mod2.py`), told
    /// before the battle. It still plays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// Mission script identifier inside the mod's `mission.lvl`.
    pub script: String,
    /// Older catalogs implicitly listed every mission for Instant Action.
    #[serde(default = "singleplayer_default", skip_serializing_if = "is_singleplayer")]
    pub singleplayer: bool,
    /// Whether the mod listed this mission for multiplayer.
    #[serde(default)]
    pub online: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapListColor {
    pub mod_level: bool,
    pub rgb: [Option<u8>; 3],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapListColors {
    pub instant: Option<MapListColor>,
    pub hosted: Option<MapListColor>,
}

fn singleplayer_default() -> bool { true }
fn is_singleplayer(value: &bool) -> bool { *value }

/// One stock asset tree or archive replaced by a mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModReplacement {
    pub kind: ModKind,
    /// Normalized lowercase path relative to `data/_lvl_pc` (e.g. `"side/rep.lvl"`).
    pub target: String,
}

/// Who may choose an option when playing online.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModOptionScope {
    /// Changes only sound, interface or visual assets and never alters
    /// simulation admission digests: each player keeps their own choice online.
    #[default]
    PlayerChoice,
    /// Can change what the simulation reads (mission or user scripts, collision
    /// or vehicle rules): online, the server's choice wins.
    ServerChoice,
}

/// Action applied to one GameData-relative file path when an option choice is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ModFileAction {
    /// Keep the mod's default file as unpacked into `source/`.
    KeepMod,
    /// Substitute another file from the mod's `source/` tree (GameData-relative path).
    UseModFile { source: String },
    /// Revert the target to the base game library (omit the mod's replacement).
    UseStock,
    /// Disable or omit the target file (for example a toggleable user script).
    Disable,
    /// Write or clear a marker file read by a mod script (for example a skin flag).
    FlagFile {
        #[serde(default)]
        present: bool,
    },
}

/// One GameData-relative file substitution belonging to a [`ModOptionChoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModFileSubstitution {
    /// Normalized lowercase path relative to `GameData` (e.g. `"data/_lvl_pc/sound/common.bnk"`).
    pub target: String,
    pub action: ModFileAction,
}

/// Additional overlay delta applied only when other option groups match `when`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModConditionalOverlay {
    /// Required `(group_id -> choice_id)` values across the same mod's other option groups.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub when: BTreeMap<String, String>,
    /// Optional prepared overlay subfolder relative to `prepared/<gen>/<family>/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_overlay: Option<String>,
    /// Prepared files or folder prefixes (trailing `/`) omitted from the mod's base overlay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omit_prepared: Vec<String>,
    /// Stock sound bank names restored when this combination reverts them to the base library.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore_stock_banks: Vec<String>,
}

/// One selectable value inside a [`ModOptionGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModOptionChoice {
    /// Stable lowercase identifier (e.g. `"mod-pack"`, `"original"`, `"auto"`).
    pub id: String,
    /// Plain player-facing choice label.
    pub label: String,
    /// Optional short player-facing explanation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// GameData-relative file substitutions represented by this choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ModFileSubstitution>,
    /// Optional prepared overlay subfolder relative to `prepared/<gen>/<family>/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_overlay: Option<String>,
    /// Prepared files or folder prefixes (trailing `/`) omitted from the mod's base overlay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omit_prepared: Vec<String>,
    /// Stock sound bank names restored to the base library when this choice is active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore_stock_banks: Vec<String>,
    /// Extra overlays or restorations gated on other option choices of the same mod.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditional_overlays: Vec<ModConditionalOverlay>,
}

/// One configurable option group exposed for a mod in the MODS detail pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModOptionGroup {
    /// Only the game's detectors can supply translatable option text. A manifest
    /// and an older record without a known origin keep their own wording.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
    /// Stable lowercase identifier (e.g. `"sound-effects"`, `"clone-voice-over"`).
    pub id: String,
    /// Plain player-facing label (e.g. `"Sound effects"`).
    pub label: String,
    /// Optional section heading for grouping related options (e.g. `"Audio"`, `"Skins"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub section: String,
    /// Plain player-facing help text describing what the option changes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Whether players keep their own choice online or follow the server.
    #[serde(default)]
    pub scope: ModOptionScope,
    /// Optional `(group_id, required_choice_id)` dependency within the same mod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_option: Option<(String, String)>,
    /// Default choice identifier (matches what the mod's files ship with).
    pub default: String,
    /// Ordered selectable choices.
    pub choices: Vec<ModOptionChoice>,
}

impl ModOptionGroup {
    /// The built-in interface switches have fixed consumers. A player group
    /// with a reserved gameplay id cannot become a server rule by accident.
    pub(crate) fn valid_battle_scope(&self) -> bool {
        match self.id.as_str() {
            "ai-heroes" | "award-weapons" => self.scope == ModOptionScope::ServerChoice,
            "hero-voice-over" | "custom-map-color" | "award-effects" => self.scope == ModOptionScope::PlayerChoice,
            _ => true,
        }
    }

    /// Returns the choice matching `wanted` (if valid), else the group's default choice,
    /// else the first choice when the list is non-empty.
    pub fn resolve_choice(&self, wanted: Option<&str>) -> Option<&ModOptionChoice> {
        if let Some(id) = wanted {
            if let Some(found) = self.choices.iter().find(|c| c.id == id) {
                return Some(found);
            }
        }
        self.choices
            .iter()
            .find(|c| c.id == self.default)
            .or_else(|| self.choices.first())
    }
}

/// One file a mod's files came from when it was published as installer programs or as several
/// downloads: they are laid over each other in the record's order (a later one wins a file),
/// as running the installers in order would leave the game's folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModPart {
    /// The package part it belongs to (1 first); the installers of one download share it.
    pub part: u32,
    /// Its place among the installers of that download (1 first).
    pub order: u32,
    /// The installer's (or the archive's) file name.
    pub file_name: String,
    /// The downloaded archive that held the installer, when it came inside one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside: Option<String>,
    /// `paquet-builder` or `7z-sfx` for an installer program (opened as data, never run);
    /// `zip`, `7z`, `rar` or `folder` for a part that is a plain archive or folder.
    pub kind: String,
    /// The installer's own title (its product name), else the file's name.
    pub title: String,
    /// SHA-256 of the enclosing download when the installer is a member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_sha256: Option<String>,
    /// SHA-256 of this installer or archive itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Size of the installer or archive.
    #[serde(default, serialize_with = "serialize_whole_f64")]
    pub bytes: f64,
    /// The package's own version, as the part says it (`231126`), when it says one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The name the part's archive goes by in its package (`maps.7z`), when it says one: the
    /// same part across releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    /// The name the catalogue gives the part (`Umbara DLC`), when the catalogue knows it: an
    /// add-on its package does not number keeps its place by this name, whatever numbers the
    /// package gives its own parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_as: Option<String>,
}

/// The required parts named in `package_parts` (empty slots stand for optional parts) that none of `parts`
/// is: a part listed under a catalogue name is that part; one listed under none (the catalogue
/// does not know it, or the record is older than the names) is the part at its number (1 for
/// the first name).
pub fn missing_parts_of(package_parts: &[String], parts: &[ModPart]) -> Vec<String> {
    package_parts
        .iter()
        .enumerate()
        .filter(|(_, name)| !name.is_empty())
        .filter(|(index, name)| {
            !parts.iter().any(|p| match &p.listed_as {
                Some(listed) => listed == *name,
                None => usize::try_from(p.part).is_ok_and(|n| n == index + 1),
            })
        })
        .map(|(_, name)| name.clone())
        .collect()
}

/// Compares two version texts by their numbers in order (`231126` < `270601`, `1.9` < `1.10`);
/// text without numbers compares as nothing.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let numbers = |v: &str| -> Vec<u32> {
        v.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).map(|n| n.parse().unwrap_or(u32::MAX)).collect()
    };
    numbers(a).cmp(&numbers(b))
}

/// The newest of the versions the parts say.
pub fn newest_version(parts: &[ModPart]) -> Option<String> {
    parts.iter().filter_map(|p| p.version.clone()).max_by(|a, b| compare_versions(a, b))
}

/// What an earlier install of a mod replaced and offered, kept with its prepared files while an
/// update of the mod waits to be prepared ([`ModRecord::kept_prepared`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptPrepared {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<ModReplacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ModOptionGroup>,
    /// The earlier install's add-on folders; none when an earlier build kept the files (the
    /// record's own are taken then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addon_dirs: Option<Vec<String>>,
    /// The earlier install's kinds; none as [`Self::addon_dirs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<ModKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provides: Option<Vec<String>>,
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
    /// Ids of mods whose files this one carries (the catalogue's `provides`: a package that
    /// bundles a patch), so a mod requiring one of them is met by this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    /// Deterministic SHA-256 digest over the mod's prepared gameplay files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_hash: Option<String>,
    /// For a mod not installed from one archive (a folder, or a package of several parts):
    /// SHA-256 over the files it was installed with (each file of `source/` by path, size and
    /// checksum), so the same files declare the same hash however they were downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    /// Generation number of `mods/<id>/prepared/<generation>/` when prepared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_generation: Option<u32>,
    #[serde(default, serialize_with = "serialize_whole_f64")]
    pub prepared_bytes: f64,
    /// The prepared files (and `prepared_hash`, `prepared_bytes`, `missions`) are an earlier
    /// install's, kept working while this one's are made: an update never leaves the mod
    /// without them. Preparing the mod again replaces them and clears this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prepared_stale: bool,
    /// While [`Self::prepared_stale`]: what the earlier install whose prepared files are kept
    /// replaced and offered, which is what plays until this one is prepared ([`Self::as_prepared`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_prepared: Option<KeptPrepared>,
    /// Relative path inside `prepared/<gen>/` or `source/` to a local card picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_picture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<String>,
    /// Player-configurable option groups detected or declared for this mod.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ModOptionGroup>,
    /// Where its files came from when it was published as installer programs or as several
    /// downloads, in the order they are laid over each other; empty for one plain archive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ModPart>,
    /// The names of every part of a package published as several downloads (part 1 first),
    /// so the mod can say which are still to add; empty for a package in one download.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub package_parts: Vec<String>,
    /// The package's own version (the newest its parts say), when they say one: a download
    /// of the same mod saying a newer one is offered as an update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_version: Option<String>,
}

impl ModRecord {
    /// The names of the package's parts not installed yet.
    pub fn missing_parts(&self) -> Vec<String> {
        missing_parts_of(&self.package_parts, &self.parts)
    }

    /// Whether this mod meets the requirement `id`: it is that mod, or carries it ([`Self::provides`]).
    pub fn meets(&self, id: &str) -> bool {
        self.id == id || self.provides.iter().any(|p| p == id)
    }

    /// This record as its prepared files play: while an earlier install's are kept
    /// ([`Self::prepared_stale`]), with that install's replacements, options, add-on folders and
    /// kinds, so the files and what is decided from the record never come from two different
    /// installs. A waiting record that does not say what its kept files were (one an earlier
    /// build wrote) plays as it says.
    pub fn as_prepared(mut self) -> Self {
        if !self.prepared_stale {
            return self;
        }
        if let Some(kept) = self.kept_prepared.take() {
            self.replaces = kept.replaces;
            self.options = kept.options;
            if let Some(provides) = kept.provides {
                self.provides = provides;
            }
            if let Some(addon_dirs) = kept.addon_dirs {
                self.addon_dirs = addon_dirs;
            }
            if let Some(kinds) = kept.kinds {
                self.kinds = kinds;
            }
        }
        self
    }

    /// Classifies whether this mod can alter simulation state or is strictly
    /// client-side cosmetic (sound and interface only, or a Shader Patch look alone).
    pub fn impact(&self) -> ModImpact {
        if self.look_only() {
            return ModImpact::CosmeticOnly;
        }
        classify_impact(&self.kinds, &self.replaces, !self.missions.is_empty() || !self.addon_dirs.is_empty())
    }

    /// A 2005 mod with a Shader Patch look: its settings found when it was installed, offered as
    /// its [`SHADER_PATCH_LOOK_OPTION`].
    pub fn has_shader_patch_look(&self) -> bool {
        self.game == GameFamily::Swbf2 && self.options.iter().any(|group| group.id == SHADER_PATCH_LOOK_OPTION)
    }

    /// A mod that is a Shader Patch look and nothing else (a preset): no file a battle plays
    /// changes, so it plays as a look of the player's own, online too.
    pub fn look_only(&self) -> bool {
        self.has_shader_patch_look() && self.replaces.is_empty() && self.missions.is_empty() && self.addon_dirs.is_empty()
    }

    /// Directory holding this mod's prepared files for `generation`.
    pub fn prepared_dir(&self, mods_dir: &Path, generation: u32) -> PathBuf {
        mods_dir
            .join(&self.id)
            .join("prepared")
            .join(generation.to_string())
    }

    /// Installed 2005 mods are deltas against the game data they were prepared with.
    /// An older map manifest can address the wrong vertices in the refreshed index file.
    /// A pending update to the mod itself can still use its last *compatible* preparation.
    pub fn needs_swbf2_refresh(&self) -> bool {
        self.game == GameFamily::Swbf2
            && self.installed_at.is_some()
            && self.prepared_generation.is_some_and(|generation| !swbf2_layout_matches(generation))
    }

    /// A compatible preparation can keep playing while the mod waits for its map or soldier fixes.
    pub fn gameplay_outdated(&self, mods_dir: &Path) -> bool {
        let Some(generation) = self.prepared_generation else { return false };
        if self.installed_at.is_none() || self.needs_swbf2_refresh() {
            return false;
        }
        let maps = !self.addon_dirs.is_empty() || self.replaces.iter().any(|r| r.kind == ModKind::Map);
        match self.game {
            GameFamily::Swbf1 => maps && generation < SWBF1_TURRET_GENERATION,
            GameFamily::Swbf2 => (maps && generation < SWBF2_PLACEMENTS_GENERATION)
                || (generation < SWBF2_PATHS_AND_SOLDIERS_GENERATION
                    && crate::layout::family_dir(&self.prepared_dir(mods_dir, generation), self.game).join("sides").is_dir()),
        }
    }

    /// Directory holding this mod's currently recorded prepared generation, if any.
    pub fn active_prepared_dir(&self, mods_dir: &Path) -> Option<PathBuf> {
        let gen = self.prepared_generation?;
        let dir = self.prepared_dir(mods_dir, gen);
        if !dir.is_dir() {
            return None;
        }
        if let Err(error) = crate::mods_overlay::validate_prepared(self, &dir) {
            if crate::mods_overlay::work_stopped() {
                return None;
            }
            eprintln!("Skipping {}. {error} Using the remaining layers over the game library.", self.id);
            return None;
        }
        Some(dir)
    }

    /// The hash a server declares for this mod and a player's copy is compared with: the
    /// SHA-256 of the archive it was installed from, else that of the files it was installed
    /// with ([`ModRecord::content_sha256`]), else that of its prepared files.
    pub fn declared_hash(&self) -> Option<&str> {
        self.archive_sha256.as_deref().or(self.content_sha256.as_deref()).or(self.prepared_hash.as_deref())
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

    /// Resolves every option group of this mod to its effective choice id given
    /// the player's `selected` map. When `allow_server_scope` is false (online
    /// play without explicit server overrides), any [`ModOptionScope::ServerChoice`]
    /// group stays at its default so simulation digests never diverge.
    pub fn resolve_options(
        &self,
        selected: Option<&BTreeMap<String, String>>,
        allow_server_scope: bool,
    ) -> BTreeMap<String, String> {
        let mut resolved = BTreeMap::new();
        for group in &self.options {
            if !group.valid_battle_scope() {
                continue;
            }
            let wanted = if allow_server_scope || group.scope == ModOptionScope::PlayerChoice {
                selected.and_then(|m| m.get(&group.id).map(String::as_str))
            } else {
                None
            };
            if let Some(choice) = group.resolve_choice(wanted) {
                resolved.insert(group.id.clone(), choice.id.clone());
            }
        }
        resolved
    }

    /// The choices of this mod's server-chosen options ([`ModOptionScope::ServerChoice`]) that
    /// differ from their defaults, given the server's `selected` map: what a server declares so
    /// its players compose the mod as it does.
    pub fn server_choices(&self, selected: Option<&BTreeMap<String, String>>) -> BTreeMap<String, String> {
        let resolved = self.resolve_options(selected, true);
        self.options
            .iter()
            .filter(|group| group.scope == ModOptionScope::ServerChoice)
            .filter_map(|group| resolved.get(&group.id).filter(|choice| **choice != group.default).map(|choice| (group.id.clone(), choice.clone())))
            .collect()
    }

    /// The choices this mod, as a server's mod, is composed with on a player's side: the
    /// player's own (`player`) for the options each player chooses, the server's (`server`,
    /// [`ModRecord::server_choices`]) for those the server chooses, their defaults otherwise.
    pub fn choices_on_server(
        &self,
        player: Option<&BTreeMap<String, String>>,
        server: Option<&BTreeMap<String, String>>,
    ) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for group in &self.options {
            let from = match group.scope {
                ModOptionScope::PlayerChoice => player,
                ModOptionScope::ServerChoice => server,
            };
            if let Some(choice) = from.and_then(|m| m.get(&group.id)) {
                out.insert(group.id.clone(), choice.clone());
            }
        }
        out
    }

    /// Whether `group` is currently active given `resolved` option values for this mod.
    pub fn option_group_active(
        group: &ModOptionGroup,
        resolved: &BTreeMap<String, String>,
    ) -> bool {
        match &group.requires_option {
            Some((req_group, req_choice)) => {
                resolved.get(req_group).is_some_and(|v| v == req_choice)
            }
            None => true,
        }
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
    /// Selected option values per mod id (`mod_id -> (group_id -> choice_id)`).
    /// Entries equal to a group's default are omitted so default profiles stay clean.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, BTreeMap<String, String>>,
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

/// The enabled mods as installed, before testing whether they can play together.
pub fn enabled_records(mods_dir: &Path, family: GameFamily, profile: Option<&str>) -> Vec<ModRecord> {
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
        .filter(|record| record.game == family)
        .collect()
}

/// The enabled mods of this game in load order. Keep an incompatible 2005 stack
/// together and out of both the menus and the battle until it can be used as a whole.
/// Skipping only a patch could leave its dependent maps or options half enabled.
/// This does not change the saved Classic only switch, load order or mod choices.
pub fn enabled_prepared(mods_dir: &Path, family: GameFamily, profile: Option<&str>) -> Vec<ModRecord> {
    enabled_prepared_dirs(mods_dir, family, profile).into_iter().map(|(record, _)| record).collect()
}

/// Keep the checked directory with its record for the duration of one lookup.
/// Each new lookup, including a cache hit, checks the complete receipt again.
pub fn enabled_prepared_dirs(mods_dir: &Path, family: GameFamily, profile: Option<&str>) -> Vec<(ModRecord, PathBuf)> {
    enabled_prepared_matching(mods_dir, family, profile, |_| true)
}

fn enabled_prepared_matching(
    mods_dir: &Path,
    family: GameFamily,
    profile: Option<&str>,
    include: impl Fn(&ModRecord) -> bool,
) -> Vec<(ModRecord, PathBuf)> {
    let records = enabled_records(mods_dir, family, profile);
    if records.iter().any(ModRecord::needs_swbf2_refresh) {
        return Vec::new();
    }
    records
        .into_iter()
        .map(ModRecord::as_prepared)
        .filter(include)
        .filter_map(|record| record.active_prepared_dir(mods_dir).map(|dir| (record, dir)))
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

/// A mod a server plays, as its reply declares it (in the server's load order): what a
/// player's copy is matched with, and the server's choices of its server-chosen options.
#[derive(Debug, Clone, Copy)]
pub struct ServerMod<'a> {
    pub id: &'a str,
    /// Its declared hash ([`ModRecord::declared_hash`]).
    pub hash: &'a str,
    /// The digest of its files ([`ModRecord::content_sha256`]), when the server declares one.
    pub files: Option<&'a str>,
    /// The server's choices that differ from the defaults ([`ModRecord::server_choices`]).
    pub choices: Option<&'a BTreeMap<String, String>>,
}

impl<'a> ServerMod<'a> {
    /// A server's mod known by its id and declared hash only.
    pub fn new(id: &'a str, hash: &'a str) -> Self {
        Self { id, hash, files: None, choices: None }
    }

    /// Whether `record` holds this mod's very files: its archive's hash or the digest of its
    /// files is one the server declares (its hash or its files digest), whatever it was installed
    /// from or named. A server that declares no files digest (an earlier build) declares a mod
    /// installed from a folder by its prepared hash, which the record's then matches.
    pub fn same_files(&self, record: &ModRecord) -> bool {
        let equal = |a: Option<&str>, b: Option<&str>| a.zip(b).is_some_and(|(a, b)| !a.is_empty() && a.eq_ignore_ascii_case(b));
        let mut own = vec![record.archive_sha256.as_deref(), record.content_sha256.as_deref(), record.declared_hash()];
        if self.files.is_none() {
            own.push(record.prepared_hash.as_deref());
        }
        own.into_iter().any(|own| equal(own, Some(self.hash)) || equal(own, self.files))
    }
}

/// The player's copy of the server's mod among `records`, for `family`: the one of the
/// server's id with the server's files, else one with the server's files under another id
/// (the same files, installed from another archive or folder, or under another name). An update not
/// prepared again ([`ModRecord::prepared_stale`]) is none: its prepared files are an earlier
/// install's, not the ones its hashes describe.
pub fn server_copy<'r>(records: &'r [ModRecord], family: GameFamily, server: &ServerMod<'_>) -> Option<&'r ModRecord> {
    let same = |record: &&ModRecord| {
        record.game == family && !record.prepared_stale && !record.needs_swbf2_refresh() && server.same_files(record)
    };
    records.iter().filter(same).find(|record| record.id == server.id).or_else(|| records.iter().find(same))
}

/// The player's prepared copy of the server's mod ([`server_copy`] among the mods installed in
/// `mods_dir`), with its prepared folder; none when the player lacks it, holds another
/// version or has not prepared it.
pub fn held_server_mod(mods_dir: &Path, family: GameFamily, server: &ServerMod<'_>) -> Option<(ModRecord, PathBuf)> {
    held_server_mods(mods_dir, family, std::slice::from_ref(server)).pop().flatten()
}

/// [`held_server_mod`] for each of `server` in turn, reading the installed mods once.
pub fn held_server_mods(mods_dir: &Path, family: GameFamily, server: &[ServerMod<'_>]) -> Vec<Option<(ModRecord, PathBuf)>> {
    let records = if server.is_empty() { Vec::new() } else { scan_installed_records(mods_dir).unwrap_or_default() };
    server
        .iter()
        .map(|wanted| {
            let record = server_copy(&records, family, wanted)?.clone();
            let dir = record.active_prepared_dir(mods_dir)?;
            Some((record, dir))
        })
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

/// The content root an online battle on `map` of `family` is played from: the installed
/// mods the server plays (`server`, in the server's load order) that are the server's
/// version, laid over `content_root` in that order (the last that offers the map plays it;
/// see [`battle_content_root`]), else `content_root`. A player's own mod the server does not
/// play is never read here.
pub fn session_content_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    server: &[ServerMod<'_>],
) -> PathBuf {
    session_battle_root(mods_dir, content_root, family, map, None, server, false, None)
}

fn profile_options_map(
    mods_dir: &Path,
    profile: Option<&str>,
) -> BTreeMap<String, BTreeMap<String, String>> {
    if !mods_dir.join(MOD_STATE_FILE).is_file() {
        return BTreeMap::new();
    }
    let Ok(state) = read_mod_state(mods_dir) else {
        return BTreeMap::new();
    };
    let active = state.for_profile(profile);
    if active.classic_only {
        return BTreeMap::new();
    }
    active.options.clone()
}

/// [`session_content_root`] with optional client-only cosmetic replacement overlays
/// (`allow_client_mods`): when allowed by the server and "Classic only" is off, the
/// player's own enabled `CosmeticOnly` replacement mods apply only their cosmetic asset
/// paths (`audio/`, `common/shell/`, `common/hud/`) so simulation admission digests stay
/// untouched. Simulation-affecting client mods the server does not play are never read.
///
/// The server's mods are composed in the server's order, each with the player's choices of
/// the options each player chooses ([`ModOptionScope::PlayerChoice`]) and the server's of
/// those the server chooses ([`ServerMod::choices`], their defaults where it names none), so
/// simulation files are the server's. The player's own mods go under the server's: where a
/// server's mod has a file of its own, the server's is read. `mission` (a [`mission_id`]) settles
/// which mod's world of the map plays, as offline ([`battle_content_root`]).
#[allow(clippy::too_many_arguments)]
pub fn session_battle_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    server: &[ServerMod<'_>],
    allow_client_mods: bool,
    profile: Option<&str>,
) -> PathBuf {
    session_battle_root_held(mods_dir, content_root, family, map, mission, server, allow_client_mods, profile).root
}

/// [`session_battle_root`], held from the moment it is composed ([`hold_overlay`]).
#[allow(clippy::too_many_arguments)]
pub fn session_battle_root_held(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    server: &[ServerMod<'_>],
    allow_client_mods: bool,
    profile: Option<&str>,
) -> HeldRoot {
    session_root_of(mods_dir, content_root, family, map, mission, false, server, allow_client_mods, profile)
}

/// [`session_battle_root`] for the battle of `mission` (a [`mission_id`]): where the server
/// allows client mods, the player's own enabled replacement mods that play that mission as
/// the library does ([`ModRecord::plays_same`]) overlay it whole as well, as they change
/// only looks and sounds there, and any other keeps its presentation
/// ([`ModRecord::presentation_dir`], its pictures compared with the battle's base). Whether
/// the root truly plays the same is the gameplay fingerprint's to say: a caller compares the
/// root's with the battle's and falls back to [`session_battle_root`] when they differ.
#[allow(clippy::too_many_arguments)]
pub fn session_battle_root_with_looks(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    server: &[ServerMod<'_>],
    allow_client_mods: bool,
    profile: Option<&str>,
) -> PathBuf {
    session_battle_root_with_looks_held(mods_dir, content_root, family, map, mission, server, allow_client_mods, profile).root
}

/// [`session_battle_root_with_looks`], held from the moment it is composed ([`hold_overlay`]).
#[allow(clippy::too_many_arguments)]
pub fn session_battle_root_with_looks_held(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    server: &[ServerMod<'_>],
    allow_client_mods: bool,
    profile: Option<&str>,
) -> HeldRoot {
    session_root_of(mods_dir, content_root, family, map, mission, true, server, allow_client_mods, profile)
}

/// The root of an online battle, with the looks of the player's own mods in it (`looks`,
/// [`session_battle_root_with_looks`]) or their cosmetic paths alone ([`session_battle_root`]).
#[allow(clippy::too_many_arguments)]
fn session_root_of(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    looks: bool,
    server: &[ServerMod<'_>],
    allow_client_mods: bool,
    profile: Option<&str>,
) -> HeldRoot {
    let look_mission = mission.filter(|_| looks);
    // The player's copy of each of the server's mods, in the server's order, with the
    // server's choices of its options.
    let held_server: Vec<_> = server
        .iter()
        .zip(held_server_mods(mods_dir, family, server))
        .filter_map(|(wanted, held)| held.map(|(record, dir)| (record, dir, wanted.choices, wanted.id)))
        .collect();

    // Laid over the library as offline ([`battle_content_root`]): on a map of the library each
    // server mod that offers missions there brings its files of the map; a map the library lacks
    // is played by the last that offers it.
    let stock_map = library_has_map(content_root, family, map);
    let plays = held_server.iter().rposition(|(record, ..)| offers_map(record, map));
    // The battle's own files a player's presentation is compared with.
    let base_root = plays.map_or_else(|| content_root.to_path_buf(), |index| held_server[index].1.clone());

    // The player's own mods the server does not play: a cosmetic one gives only its cosmetic
    // paths, one that plays this mission the same gives all of its files, and in a named
    // battle any other gives its presentation ([`ModRecord::presentation_dir`]).
    let is_servers = |record: &ModRecord| {
        server.iter().any(|wanted| wanted.id == record.id) || held_server.iter().any(|(held, ..)| held.id == record.id)
    };
    let client_cosmetics: Vec<(ModRecord, PathBuf, bool)> = if allow_client_mods {
        // The server layers were checked above. Keep the whole-stack
        // compatibility check, but only walk receipts for other candidates.
        enabled_prepared_matching(mods_dir, family, profile, |record| {
            (!record.replaces.is_empty() || record.look_only()) && !is_servers(record)
        })
            .into_iter()
            .filter_map(|(record, dir)| {
                let whole = look_mission.is_some_and(|m| ModRecord::read_play_from(&dir).is_some_and(|play| play.plays_same(m)));
                if !whole && record.impact() != ModImpact::CosmeticOnly {
                    let dir = look_mission.and_then(|_| record.presentation_from(&dir, &base_root))?;
                    // Its own files, not the whole mod's: an overlay of them is cached apart.
                    // Without its options: their files and markers are not among them.
                    let mut looks = record;
                    looks.prepared_hash = Some(format!("{}-looks", looks.prepared_hash.unwrap_or_default()));
                    looks.options.clear();
                    return Some((looks, dir, false));
                }
                Some((record, dir, !whole))
            })
            .collect()
    } else {
        Vec::new()
    };

    let options_by_mod = profile_options_map(mods_dir, profile);

    let mut layers: Vec<OverlayLayer<'_>> = Vec::new();
    for (record, dir, cosmetic_only) in &client_cosmetics {
        layers.push(OverlayLayer {
            record,
            prepared_dir: dir.clone(),
            cosmetic_only: *cosmetic_only,
            selected_options: options_by_mod.get(&record.id).cloned().unwrap_or_default(),
            allow_server_scope: false,
            plays_map: false,
            other_world: false,
            server_id: &record.id,
        });
    }
    for (index, (record, dir, choices, server_id)) in held_server.iter().enumerate() {
        let plays_map = Some(index) == plays;
        if plays_map || (stock_map && offers_map(record, map)) || !record.replaces.is_empty() || !record.options.is_empty() {
            layers.push(OverlayLayer {
                record,
                prepared_dir: dir.clone(),
                cosmetic_only: false,
                selected_options: record.choices_on_server(options_by_mod.get(&record.id), *choices),
                allow_server_scope: true,
                plays_map,
                other_world: false,
                server_id,
            });
        }
    }
    played_root(mods_dir, content_root, family, map, mission, stock_map, layers)
}

/// Whether `record` offers missions on the map `map`.
fn offers_map(record: &ModRecord, map: &str) -> bool {
    !map.is_empty() && record.missions.iter().any(|m| m.map == map)
}

/// Whether the library at `content_root` (a 2005 folder of its own too) has the map `map` of
/// `family`: a map mods may add missions to, each laying its own files of the map over the
/// library's. A name that is not a plain map name is no map of it.
fn library_has_map(content_root: &Path, family: GameFamily, map: &str) -> bool {
    let map = crate::mods_overlay::safe_map_slug(map);
    !map.is_empty() && library_family(content_root, family).join("maps").join(map).is_dir()
}

/// The root a battle with `layers` (in load order) over the library at `content_root` is played
/// from without composing one: the library itself with none; the prepared root of the mod that
/// plays a map the library lacks (`stock_map` false) when it is the only layer and neither
/// replaces game files nor has options (that root is the library with the mod's own files, as
/// composing would make it). None when the layers are to be composed.
fn uncomposed_root(content_root: &Path, stock_map: bool, layers: &[OverlayLayer<'_>]) -> Option<PathBuf> {
    match layers {
        [] => Some(content_root.to_path_buf()),
        [only] if !stock_map && only.plays_map && !only.cosmetic_only && only.record.replaces.is_empty() && only.record.options.is_empty() => {
            Some(only.prepared_dir.clone())
        }
        _ => None,
    }
}

/// The root a battle on `map` is played from with `layers` (in load order) over the library at
/// `content_root`, each on the world `mission` plays ([`settle_worlds`]): [`uncomposed_root`],
/// else a root composed in the battle cache, held from the moment it is composed.
fn played_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    stock_map: bool,
    mut layers: Vec<OverlayLayer<'_>>,
) -> HeldRoot {
    settle_worlds(&library_family(content_root, family), family, map, mission, &mut layers);
    match uncomposed_root(content_root, stock_map, &layers) {
        Some(root) => HeldRoot::unheld(root),
        None => compose_root_held(mods_dir, content_root, family, map, &layers),
    }
}

/// The options chosen for each mod in `mods_dir`'s state for `profile` (mod id, then option
/// group id to choice id); none under "Classic only".
pub fn chosen_options(mods_dir: &Path, profile: Option<&str>) -> BTreeMap<String, BTreeMap<String, String>> {
    profile_options_map(mods_dir, profile)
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
    shell_content_root_held(mods_dir, content_root, family, profile).root
}

/// [`shell_content_root`], held while the shell reads it ([`hold_overlay`]).
pub fn shell_content_root_held(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    profile: Option<&str>,
) -> HeldRoot {
    let active: Vec<_> = enabled_prepared_dirs(mods_dir, family, profile)
        .into_iter()
        .filter(|(record, _)| !record.replaces.is_empty() || !record.options.is_empty())
        .collect();
    if active.is_empty() {
        return HeldRoot::unheld(content_root.to_path_buf());
    }
    let options_by_mod = profile_options_map(mods_dir, profile);
    let layers: Vec<OverlayLayer<'_>> = active
        .iter()
        .map(|(record, dir)| OverlayLayer {
            record,
            prepared_dir: dir.clone(),
            cosmetic_only: false,
            selected_options: options_by_mod.get(&record.id).cloned().unwrap_or_default(),
            allow_server_scope: true,
            plays_map: false,
            other_world: false,
            server_id: &record.id,
        })
        .collect();
    compose_root_held(mods_dir, content_root, family, "", &layers)
}

/// The content root a battle on `map` of `family` is played from: every enabled prepared
/// mod of `family` that changes the battle, laid over `content_root` in the player's load
/// order (later wins, `mods/state.json`): each mod that replaces game files or has options,
/// and the mods that offer missions on the map. On a map of the library every such mod lays
/// its files of the map over the library's; a map the library lacks is played by the last mod
/// that offers it, and no other mod's files of that map are read. That mod alone, with
/// neither replacements nor options, plays from its own prepared root. Where a mod made a map of
/// the library over for its own missions alone, its world plays in those, and the battle of any
/// other `mission` (a [`mission_id`]) keeps the map it was made for. Without a mission the last
/// such world is read. Under "Classic only" or with no enabled mods, returns `content_root`
/// untouched.
pub fn battle_content_root(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    profile: Option<&str>,
) -> PathBuf {
    battle_content_root_held(mods_dir, content_root, family, map, mission, profile).root
}

/// [`battle_content_root`], held from the moment it is composed for as long as the battle keeps
/// it ([`hold_overlay`]): no prune or trim takes it while the battle reads it.
pub fn battle_content_root_held(
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    profile: Option<&str>,
) -> HeldRoot {
    let active = enabled_prepared(mods_dir, family, profile);
    if active.is_empty() {
        return HeldRoot::unheld(content_root.to_path_buf());
    }
    let (stock_map, layers) = battle_layers(content_root, family, map, &active, &profile_options_map(mods_dir, profile),
        // enabled_prepared has just checked every file in this generation.
        |record| Some(record.prepared_dir(mods_dir, record.prepared_generation?)));
    played_root(mods_dir, content_root, family, map, mission, stock_map, layers)
}

/// The layers of a battle on `map` of `family` played with `active` (in load order, the prepared
/// mods of `family`) and `options` the choices of their options (mod id, then group id to choice
/// id), each laid over the library at `content_root`, and whether the library has the map: every
/// mod that replaces files or has options, and the mods that offer the map (each on a map of the
/// library; on a map it lacks, the last, which plays it).
fn battle_layers<'r>(
    content_root: &Path,
    family: GameFamily,
    map: &str,
    active: &'r [ModRecord],
    options: &BTreeMap<String, BTreeMap<String, String>>,
    directory: impl Fn(&ModRecord) -> Option<PathBuf>,
) -> (bool, Vec<OverlayLayer<'r>>) {
    let (stock_map, played) = battle_mods(content_root, family, map, active);
    let layers: Vec<OverlayLayer<'r>> = played
        .into_iter()
        .filter_map(|(record, plays_map)| {
            let dir = directory(record)?;
            Some(OverlayLayer {
                record,
                prepared_dir: dir,
                cosmetic_only: false,
                selected_options: options.get(&record.id).cloned().unwrap_or_default(),
                allow_server_scope: true,
                plays_map,
                other_world: false,
                server_id: &record.id,
            })
        })
        .collect();
    (stock_map, layers)
}

/// The mods of `active` (in load order) a battle on `map` of `family` is played with, in that
/// order, each with whether it plays the map, and whether the library at `content_root` has the
/// map: every mod that replaces files or has options, and the mods offering the map (each of them
/// on a map of the library; on a map the library lacks the last, which plays it). What
/// [`battle_content_root`] composes, and what a server declares for its rotation.
pub fn battle_mods<'r>(content_root: &Path, family: GameFamily, map: &str, active: &'r [ModRecord]) -> (bool, Vec<(&'r ModRecord, bool)>) {
    let active: Vec<&ModRecord> = active.iter().filter(|record| record.game == family).collect();
    let stock_map = library_has_map(content_root, family, map);
    let plays = active.iter().rposition(|record| offers_map(record, map));
    let played = active
        .into_iter()
        .enumerate()
        .filter(|(index, record)| {
            Some(*index) == plays || (stock_map && offers_map(record, map)) || !record.replaces.is_empty() || !record.options.is_empty()
        })
        .map(|(index, record)| (record, Some(index) == plays))
        .collect();
    (stock_map, played)
}

/// [`battle_content_root`] with `active` the prepared mods of `family` played (in load order)
/// and `options` the choices of their options, composed in `measure` to be measured, never in
/// the battle cache ([`MeasureOverlays`]): the battle a server plays with all its mods. With it
/// the ids of the mods whose files of the map `mission` does not read.
#[allow(clippy::too_many_arguments)]
pub fn measure_battle_root(
    measure: &MeasureOverlays,
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    active: &[ModRecord],
    options: &BTreeMap<String, BTreeMap<String, String>>,
) -> Result<(PathBuf, BTreeSet<String>), String> {
    let (stock_map, mut layers) = battle_layers(content_root, family, map, active, options, |record| measure.prepared_dir(mods_dir, record));
    let apart = settle_worlds(&library_family(content_root, family), family, map, mission, &mut layers);
    let root = match uncomposed_root(content_root, stock_map, &layers) {
        Some(root) => root,
        None => measure.compose(content_root, family, map, &layers)?,
    };
    Ok((root, apart))
}

/// The content root a battle on `map` of `family` would be played from with `record` alone
/// enabled over `content_root`: what [`battle_content_root`] gives for that one mod, whatever
/// the player has enabled, composed in `measure` ([`MeasureOverlays`]). The play check compares
/// the game's own missions on it with the library ([`ModPlay`]).
pub fn measure_single_mod_root(
    measure: &MeasureOverlays,
    mods_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    map: &str,
    mission: Option<&str>,
    record: &ModRecord,
) -> Result<PathBuf, String> {
    // The mod's own default choices: the measure of the mod itself.
    measure_battle_root(measure, mods_dir, content_root, family, map, mission, std::slice::from_ref(record), &BTreeMap::new()).map(|(root, _)| root)
}

/// The library's maps `record`, prepared in `prepared_dir`, made over for its own missions alone:
/// the game's missions there keep the game's map ([`battle_content_root`]).
pub fn own_worlds(content_root: &Path, record: &ModRecord, prepared_dir: &Path, options: Option<&BTreeMap<String, String>>) -> BTreeSet<String> {
    if record.game != GameFamily::Swbf2 {
        return BTreeSet::new();
    }
    let library = library_family(content_root, record.game);
    let layer = OverlayLayer {
        record,
        prepared_dir: prepared_dir.to_path_buf(),
        cosmetic_only: false,
        selected_options: options.cloned().unwrap_or_default(),
        allow_server_scope: true,
        plays_map: true,
        other_world: false,
        server_id: &record.id,
    };
    let maps: BTreeSet<&str> = record.missions.iter().map(|m| m.map.as_str()).collect();
    maps.into_iter()
        .filter(|map| library_has_map(content_root, record.game, map) && remakes_world(&layer, &library, map))
        .map(str::to_string)
        .collect()
}

/// Filename, in a mod's prepared generation folder, of what the mod does to the play of the
/// game's own missions ([`ModPlay`]). It goes with the folder: a new preparation measures again.
pub const MOD_PLAY_FILE: &str = "play.json";

/// Schema version of [`MOD_PLAY_FILE`].
pub const MOD_PLAY_SCHEMA: u32 = 1;

fn default_play_schema() -> u32 {
    MOD_PLAY_SCHEMA
}

/// One of the game's own missions with a prepared mod over the library: its gameplay
/// fingerprint (what a client and a server compare to admit a player to a battle) on the
/// library alone and with the mod, and the gameplay files that differ when the two do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionPlay {
    pub stock: String,
    #[serde(rename = "mod")]
    pub with_mod: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub differs: Vec<String>,
}

impl MissionPlay {
    /// The mod changes only looks and sounds in this mission: the same fingerprint, and none of
    /// the play files the fingerprint leaves out differs.
    pub fn same(&self) -> bool {
        !self.stock.is_empty() && self.stock == self.with_mod && self.differs.is_empty()
    }
}

/// What a prepared mod does to the play of the game's own missions, by [`mission_id`]. Where
/// a mission plays the same, the mod is a looks-only layer for it online: a player with it
/// keeps its looks on a server without it, and a player without it joins a server playing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModPlay {
    #[serde(default = "default_play_schema")]
    pub schema: u32,
    #[serde(default)]
    pub missions: BTreeMap<String, MissionPlay>,
}

impl Default for ModPlay {
    fn default() -> Self {
        Self { schema: MOD_PLAY_SCHEMA, missions: BTreeMap::new() }
    }
}

impl ModPlay {
    /// Whether `mission` plays the same with the mod as without it.
    pub fn plays_same(&self, mission: &str) -> bool {
        self.missions.get(mission).is_some_and(MissionPlay::same)
    }

    /// The missions that play the same, in id order.
    pub fn same_play(&self) -> Vec<String> {
        self.missions.iter().filter(|(_, m)| m.same()).map(|(id, _)| id.clone()).collect()
    }
}

impl ModRecord {
    /// [`MOD_PLAY_FILE`] of its current prepared folder, when the play check has written one.
    pub fn read_play(&self, mods_dir: &Path) -> Option<ModPlay> {
        Self::read_play_from(&self.active_prepared_dir(mods_dir)?)
    }

    fn read_play_from(prepared: &Path) -> Option<ModPlay> {
        let path = prepared.join(MOD_PLAY_FILE);
        let raw = read_file(&path, MAX_RECORD_BYTES).ok()?;
        serde_json::from_slice::<ModPlay>(&raw).ok().filter(|play| play.schema == MOD_PLAY_SCHEMA)
    }

    /// Whether its prepared files play `mission` as the library does (measured; false when
    /// never measured).
    pub fn plays_same(&self, mods_dir: &Path, mission: &str) -> bool {
        self.read_play(mods_dir).is_some_and(|play| play.plays_same(mission))
    }
}

/// Writes `play` as [`MOD_PLAY_FILE`] in `prepared_dir` (whole or not at all).
pub fn write_mod_play(prepared_dir: &Path, play: &ModPlay) -> Result<(), String> {
    let path = prepared_dir.join(MOD_PLAY_FILE);
    let work = prepared_dir.join(format!(".{MOD_PLAY_FILE}.{}", std::process::id()));
    let mut text = serde_json::to_vec_pretty(play).map_err(|e| e.to_string())?;
    text.push(b'\n');
    fs::write(&work, text).map_err(|e| format!("Failed writing {}: {e}", work.display()))?;
    fs::rename(&work, &path).map_err(|e| {
        let _ = fs::remove_file(&work);
        format!("Failed writing {}: {e}", path.display())
    })
}

/// Folders of a content root whose files only sound or look: the gameplay fingerprint never reads
/// them and no file it reads points into them. `render/` holds a mod's renderer settings (the
/// effects it is drawn with).
const PRESENTATION_FOLDERS: [&str; 5] = ["audio/", "common/shell/", "common/hud/", "movies/", "render/"];
/// Marks a finished presentation folder: its schema, then whether it holds any file.
const PRESENTATION_MARK: &str = ".presentation";
// 2: only the files its preparation receipt lists as its own, pictures never smaller.
const PRESENTATION_SCHEMA: &str = "2";
const PRESENTATION_MAX_FILES: usize = 1_000_000;

impl ModRecord {
    /// The part of its prepared files a player keeps in a battle whose play it changes (where the
    /// server allows client mods): its sound, interface, movies and renderer settings, and each
    /// picture (PNG) that replaces one of the battle's at the same path with the same shape, as an
    /// upscaled texture does (the model it is drawn on stays the battle's, so a picture of another
    /// shape is left out). `base` is the root the battle is composed on: the library, or a
    /// server's mod that adds the battle's map, whose own pictures are what the shapes are
    /// compared with. Linked once per preparation and base beside it
    /// (`prepared/<generation>-looks-<base>/`, gone with the next preparation); none when it has
    /// no such file or it cannot be made.
    pub fn presentation_dir(&self, mods_dir: &Path, base: &Path) -> Option<PathBuf> {
        self.presentation_from(&self.active_prepared_dir(mods_dir)?, base)
    }

    fn presentation_from(&self, prepared: &Path, base: &Path) -> Option<PathBuf> {
        let content_root = base;
        let canon = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
        let tag = fnv1a_32(canon.to_string_lossy().as_bytes(), 0x811c_9dc5);
        let out = prepared.with_file_name(format!("{}-looks-{tag:08x}", self.prepared_generation?));
        let wanted = |any: bool| format!("{PRESENTATION_SCHEMA} {}", if any { "some" } else { "none" });
        if let Ok(mark) = read_file(&out.join(PRESENTATION_MARK), 64) {
            if mark == wanted(true).as_bytes() {
                return Some(out);
            }
            if mark == wanted(false).as_bytes() {
                return None;
            }
        }
        // A work folder of this build alone (two threads of one process too).
        let work = prepared.with_file_name(format!(".{}-looks-{tag:08x}.{}", self.prepared_generation?, crate::mods_overlay::unique_suffix()));
        let made = presentation_files(&family_dir(prepared, self.game), &library_family(content_root, self.game))
            .and_then(|files| {
                let target = family_dir(&work, self.game);
                for rel in &files {
                    link_file(&family_dir(prepared, self.game).join(rel), &target.join(rel))?;
                }
                fs::create_dir_all(&work).map_err(|e| e.to_string())?;
                fs::write(work.join(PRESENTATION_MARK), wanted(!files.is_empty())).map_err(|e| e.to_string())?;
                // Published onto the name only while it is free: one another build finished
                // meanwhile is kept (this one goes), one of an older schema gives way.
                for _ in 0..2 {
                    if fs::rename(&work, &out).is_ok() {
                        return Ok(!files.is_empty());
                    }
                    let mark = read_file(&out.join(PRESENTATION_MARK), 64).unwrap_or_default();
                    if mark == wanted(true).as_bytes() || mark == wanted(false).as_bytes() {
                        let _ = fs::remove_dir_all(&work);
                        return Ok(mark == wanted(true).as_bytes());
                    }
                    let _ = fs::remove_dir_all(&out);
                }
                Err(format!("Failed publishing {}", out.display()))
            });
        match made {
            Ok(any) => any.then_some(out),
            Err(_) => {
                let _ = fs::remove_dir_all(&work);
                None
            }
        }
    }
}

fn family_dir(root: &Path, family: GameFamily) -> PathBuf {
    crate::layout::family_dir(root, family)
}

/// The library's folder for `family` (a library root, or a 2005 folder itself).
fn library_family(content_root: &Path, family: GameFamily) -> PathBuf {
    let candidate = family_dir(content_root, family);
    if !candidate.is_dir() && family == GameFamily::Swbf2 && crate::layout::is_swbf2_marked_dir(content_root) {
        return content_root.to_path_buf();
    }
    candidate
}

/// The presentation files of a prepared family folder over the library's (relative paths).
fn presentation_files(prepared: &Path, library: &Path) -> Result<Vec<String>, String> {
    fn walk(root: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), String> {
        let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
        for entry in fs::read_dir(&dir).map_err(|e| format!("Failed reading {}: {e}", dir.display()))?.flatten() {
            let (Some(name), Ok(kind)) = (entry.file_name().to_str().map(str::to_string), entry.file_type()) else { continue };
            let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            if kind.is_dir() {
                walk(root, &child, out)?;
            } else if kind.is_file() {
                if out.len() >= PRESENTATION_MAX_FILES {
                    return Err("too many files".into());
                }
                out.push(child);
            }
        }
        Ok(())
    }
    // Only the mod's own files: a mod with add-ons holds the library's beside them in its
    // prepared folder (its preparation receipt lists its own), and those are the battle's already.
    let receipt: Vec<String> = read_file(&prepared.join(".prepare-mod.json"), 64 * 1024 * 1024)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            let listed = value.get("overlayFiles")?.as_array()?;
            Some(listed.iter().filter_map(|rel| rel.as_str().map(str::to_string)).collect())
        })
        .unwrap_or_default();
    let mut files = Vec::new();
    if !receipt.is_empty() {
        let safe = |rel: &str| !rel.is_empty() && Path::new(rel).components().all(|part| matches!(part, std::path::Component::Normal(_)));
        files = receipt.into_iter().filter(|rel| safe(rel) && !rel.starts_with(".options/") && prepared.join(rel).is_file()).collect();
        if files.len() > PRESENTATION_MAX_FILES {
            return Err("too many files".into());
        }
    } else if prepared.is_dir() {
        walk(prepared, "", &mut files)?;
    }
    files.retain(|rel| {
        let lower = rel.to_ascii_lowercase();
        PRESENTATION_FOLDERS.iter().any(|folder| lower.starts_with(folder))
            || (lower.ends_with(".png") && same_picture_shape(&prepared.join(rel), &library.join(rel)))
    });
    Ok(files)
}

/// Whether two PNG pictures have the same shape (width to height), the first being the mod's,
/// and the mod's is at least as large (a finer picture of the same thing, never a smaller one).
fn same_picture_shape(a: &Path, b: &Path) -> bool {
    fn size(path: &Path) -> Option<(u32, u32)> {
        use std::io::Read;
        let mut head = [0_u8; 24];
        fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
        if &head[..8] != b"\x89PNG\r\n\x1a\n" || &head[12..16] != b"IHDR" {
            return None;
        }
        let number = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let (width, height) = (number(16), number(20));
        (width > 0 && height > 0).then_some((width, height))
    }
    match (size(a), size(b)) {
        (Some((wa, ha)), Some((wb, hb))) => {
            wa >= wb && ha >= hb && wa.checked_mul(hb).is_some_and(|left| wb.checked_mul(ha) == Some(left))
        }
        _ => false,
    }
}

fn link_file(source: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    if fs::hard_link(source, target).is_err() {
        fs::copy(source, target).map_err(|e| format!("Failed copying {}: {e}", source.display()))?;
    }
    Ok(())
}

/// The id of a 2005 mission as the game's mission list writes it: `swbf2/<map>:<era>:<mode>`,
/// Conquest as `con`.
pub fn mission_id(map: &str, era: &str, mode: &str) -> String {
    let mode = if mode.is_empty() || mode == bfe_family::DEFAULT_MODE { "con" } else { mode };
    format!("{}{map}:{era}:{mode}", bfe_family::swbf2::PREFIX)
}

/// Whether `record` offers the 2005 `mission` (a [`mission_id`]). The last mod offering it decides
/// which world of the map it is played on: missions of one map with the same one share a root.
pub fn offers_mission(record: &ModRecord, mission: &str) -> bool {
    record.missions.iter().any(|m| mission_id(&m.map, &m.era, &m.mode).eq_ignore_ascii_case(mission))
}

/// The [`mission_id`] of the 2005 battle a battle query plays (its map, its era or else its
/// side's, and its mode); none for a 2004 battle or a query that names no era or side.
pub fn query_mission_id(query: &str) -> Option<String> {
    let fields = crate::mission::Query::parse(query);
    let raw = fields.get("map");
    let map = match bfe_family::swbf2::bare_map(raw) {
        Some(bare) => bare,
        None if fields.get("family") == GameFamily::Swbf2.as_str() => raw,
        None => return None,
    };
    let valid = |text: &str| !text.is_empty() && text.len() <= 32 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let era = match fields.get("era") {
        "" => match fields.get("side") {
            "rep" | "cis" => "cw",
            "all" | "imp" => "gcw",
            _ => return None,
        },
        era => era,
    };
    let mode = fields.get("mode");
    (valid(map) && valid(era) && (mode.is_empty() || valid(mode))).then(|| mission_id(map, era, mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Most battles here name no mission: every world of the map is the one a mission of it plays.
    fn battle_content_root(mods: &Path, library: &Path, family: GameFamily, map: &str, profile: Option<&str>) -> PathBuf {
        super::battle_content_root(mods, library, family, map, None, profile)
    }

    fn session_battle_root(mods: &Path, library: &Path, family: GameFamily, map: &str, server: &[ServerMod<'_>], client: bool, profile: Option<&str>) -> PathBuf {
        super::session_battle_root(mods, library, family, map, None, server, client, profile)
    }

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
            provides: Vec::new(),
            prepared_hash: Some("a".repeat(64)),
            content_sha256: None,
            prepared_generation: Some(14),
            prepared_bytes: 4096.0,
            prepared_stale: false,
            kept_prepared: None,
            local_picture: None,
            installed_at: None,
            options: Vec::new(),
            parts: Vec::new(),
            package_parts: Vec::new(),
            package_version: None,
        }
    }

    #[test]
    fn generation_27_refreshes_mod_maps_without_requiring_unrelated_sound_to_be_prepared() {
        let mods = temp_dir("placements");
        let mut record = invented_record("quarry", GameFamily::Swbf2, vec![ModKind::Map]);
        record.installed_at = Some("2026-01-01".into());
        record.prepared_generation = Some(26);
        assert!(!record.gameplay_outdated(&mods));
        record.addon_dirs.push("QQ1".into());
        assert!(record.gameplay_outdated(&mods));
        assert!(!record.needs_swbf2_refresh());
        record.prepared_generation = Some(27);
        assert!(!record.gameplay_outdated(&mods));
        fs::remove_dir_all(mods).unwrap();
    }

    fn put(dir: &Path, files: &[(&str, &str)]) {
        for (rel, body) in files {
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
    }

    fn json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn text_of(dir: &Path, rel: &str) -> String {
        fs::read_to_string(dir.join(rel)).unwrap()
    }

    fn family(root: PathBuf) -> PathBuf {
        crate::layout::family_dir(&root, GameFamily::Swbf2)
    }

    fn invented_mission(map: &str, era: &str, mode: &str, name: &str) -> ModMission {
        ModMission {
            id: format!("swbf2/{map}:{era}:{mode}"),
            map: map.to_string(),
            map_name: name.to_string(),
            map_color: None,
            era: era.to_string(),
            era_name: String::new(),
            mode: mode.to_string(),
            map_name_key: None, mode_description: None, missing: Vec::new(),
            mode_name: String::new(),
            script: format!("{map}{}_{mode}", &era[..1]),
            singleplayer: true, online: true,
        }
    }

    fn option_choice(id: &str, omit: &[&str], files: Vec<ModFileSubstitution>) -> ModOptionChoice {
        ModOptionChoice {
            id: id.to_string(),
            label: id.to_string(),
            description: String::new(),
            files,
            prepared_overlay: None,
            omit_prepared: omit.iter().map(|s| s.to_string()).collect(),
            restore_stock_banks: Vec::new(),
            conditional_overlays: Vec::new(),
        }
    }

    fn option_group(id: &str, default: &str, choices: Vec<ModOptionChoice>) -> ModOptionGroup {
        ModOptionGroup {
            generated: false,
            id: id.to_string(),
            label: id.to_string(),
            section: String::new(),
            description: String::new(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: default.to_string(),
            choices,
        }
    }

    const STOCK_PRESENTATION: &str = r#"{"trees":{"1playerhud":"ingame/base/1.json"},"textures":{"base_tex":"common/base/t.png"},"languages":{"english":"core/stock/english.json"}}"#;

    /// An invented 2005 library: one stock map, one army, the shared manifests.
    fn invented_library(lib2: &Path) {
        put(lib2, &[
            (".prepare-swbf2.json", r#"{"complete":true}"#),
            ("missions.json", r#"{"version":2,"missions":[{"id":"swbf2/qq1:cw:con","map":"qq1","era":"cw","mode":"con","script":"qq1c_con","online":true,"prepared":true,"plays":true}]}"#),
            ("maps/qq1/map.json", r#"{"world":"base"}"#),
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":100}}}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw"}}"#),
            ("audio/qq1cw/sound.json", r#"{"source":"base"}"#),
            ("common/hud/presentation.json", STOCK_PRESENTATION),
            ("common/hud/core/stock/english.json", r#"{"a1":"Stock one","a2":"Stock two"}"#),
            ("common/shell/load2.json", r#"{"display":{"backdrop":"common"},"maps":{"qq1":{"backdrop":"qq1"}},"languages":{"english":{"titles":{"qq1":"Quarry"},"tips":{}}}}"#),
        ]);
    }

    /// Installs `record` with its prepared files as they are: a replacement mod's own files only.
    fn add_delta_mod(mods_dir: &Path, record: &ModRecord, own: &[(&str, &str)]) -> PathBuf {
        let prepared = record.prepared_dir(mods_dir, record.prepared_generation.unwrap());
        put(&family(prepared.clone()), own);
        fs::write(mods_dir.join(&record.id).join(MOD_RECORD_FILE), serde_json::to_vec(record).unwrap()).unwrap();
        prepared
    }

    /// Installs `record` with a prepared root of its own, as the desktop prepares a mod that adds maps
    /// (bfe-desktop mods/prepare.rs): its own files and the tools' list of them, the library's other
    /// files beside them (but the other maps, the Enhanced sound and the mission list), its missions,
    /// its maps' loading entries and its change record.
    fn add_root_mod(mods_dir: &Path, record: &ModRecord, lib2: &Path, own: &[(&str, &str)]) -> PathBuf {
        fn fill(lib: &Path, dir: &Path, rel: &str) {
            for entry in fs::read_dir(lib.join(rel)).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
                if child == "maps" || child == "missions.json" || child == "audio/enhanced" {
                    continue;
                }
                if entry.file_type().unwrap().is_dir() {
                    fill(lib, dir, &child);
                } else if !dir.join(&child).exists() {
                    fs::create_dir_all(dir.join(&child).parent().unwrap()).unwrap();
                    fs::copy(entry.path(), dir.join(&child)).unwrap();
                }
            }
        }
        let dir = mods_dir.join(&record.id).join("prepared/14/swbf2/.content");
        put(&dir, own);
        let mut listed: Vec<&str> = own.iter().map(|(rel, _)| *rel).collect();
        listed.sort_unstable();
        let receipt = serde_json::json!({"complete": true, "overlayFiles": listed});
        fs::write(dir.join(".prepare-mod.json"), serde_json::to_vec(&receipt).unwrap()).unwrap();
        fill(lib2, &dir, "");
        let rows: Vec<serde_json::Value> = record
            .missions
            .iter()
            .map(|m| serde_json::json!({"id": m.id, "map": m.map, "era": m.era, "mode": m.mode, "script": m.script,
                                        "online": m.online, "prepared": true, "plays": true}))
            .collect();
        fs::write(dir.join("missions.json"), serde_json::to_vec(&serde_json::json!({"version": 2, "missions": rows})).unwrap()).unwrap();
        let mut load2 = json(&dir.join("common/shell/load2.json"));
        for m in &record.missions {
            load2["maps"][m.map.as_str()] = serde_json::json!({"backdrop": "common"});
            load2["languages"]["english"]["titles"][m.map.as_str()] = serde_json::Value::from(m.map_name.as_str());
        }
        fs::write(dir.join("common/shell/load2.json"), serde_json::to_vec(&load2).unwrap()).unwrap();
        crate::mods_changes::ModChanges::compute(&dir, lib2, &listed).write(&dir).unwrap();
        fs::write(mods_dir.join(&record.id).join(MOD_RECORD_FILE), serde_json::to_vec(record).unwrap()).unwrap();
        mods_dir.join(&record.id).join("prepared/14")
    }

    /// Enables `order` (first loads first) with `choices` (mod, option group, choice).
    fn enable(mods_dir: &Path, order: &[&str], choices: &[(&str, &str, &str)]) {
        let mut state = ModState::default();
        state.default.enabled = order.iter().map(|s| s.to_string()).collect();
        for (id, group, choice) in choices {
            state.default.options.entry(id.to_string()).or_default().insert(group.to_string(), choice.to_string());
        }
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
    }

    #[test]
    fn record_round_trips_with_whole_integer_byte_counts() {
        let mut rec = invented_record("aurora-outpost", GameFamily::Swbf2, vec![ModKind::Map]);
        rec.archive_bytes = 5_368_709_120.0; // 5 GiB exact in f64
        rec.missions.push(ModMission {
            id: "swbf2/aur1:cw:con".to_string(),
            map: "aur1".to_string(),
            map_name: "Aurora Outpost".to_string(),
            map_color: None,
            era: "cw".to_string(),
            era_name: "Clone Wars".to_string(),
            mode: "con".to_string(),
            map_name_key: None, mode_description: None, missing: Vec::new(),
            mode_name: "Conquest".to_string(),
            script: "aur1c_con".to_string(),
            singleplayer: true, online: true,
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
                map_color: None,
                era: "cw".to_string(),
                era_name: String::new(),
                mode: "con".to_string(),
                map_name_key: None, mode_description: None, missing: Vec::new(),
                mode_name: String::new(),
                script: format!("{map}c_con"),
                singleplayer: true, online: true,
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
            map_color: None,
            map_name_key: None, mode_description: None, missing: Vec::new(),
            era_name: String::new(), mode: "conquest".into(), mode_name: String::new(), script: "qq1c".into(), singleplayer: true, online: true,
        });
        rec.prepared_generation = Some(16);
        rec.content_sha256 = Some("f".repeat(64));
        fs::create_dir_all(mods_dir.join("city/prepared/16")).unwrap();
        fs::write(mods_dir.join("city").join(MOD_RECORD_FILE), serde_json::to_vec(&rec).unwrap()).unwrap();
        let a = "A".repeat(64);
        let root = |map: &str, server: &[(&str, &str)]| {
            let server: Vec<ServerMod<'_>> = server.iter().map(|(id, hash)| ServerMod::new(id, hash)).collect();
            session_content_root(&mods_dir, &library, GameFamily::Swbf1, map, &server)
        };
        assert_eq!(root("qq1", &[("city", &a)]), mods_dir.join("city/prepared/16"), "not enabled here, but the server plays it");
        assert_eq!(root("qq1", &[("city", &"b".repeat(64))]), library, "another version is not read");
        assert_eq!(root("qq1", &[]), library, "a mod the server does not play is never read");
        assert_eq!(root("nab2", &[("city", &a)]), library);
        assert_eq!(session_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[ServerMod::new("city", &a)]), library);
        // The same files whatever they came from or were named: the server's copy came from another
        // archive (another declared hash) under another id, and its files' digest is this one's.
        let (other, files) = ("c".repeat(64), "F".repeat(64));
        let elsewhere = ServerMod { files: Some(&files), ..ServerMod::new("city-streets", &other) };
        assert_eq!(session_content_root(&mods_dir, &library, GameFamily::Swbf1, "qq1", &[elsewhere]), mods_dir.join("city/prepared/16"));
        assert_eq!(root("qq1", &[("city-streets", &a)]), mods_dir.join("city/prepared/16"), "the same archive under another id");
        let unlike = ServerMod { files: Some(&other), ..ServerMod::new("city", &other) };
        assert_eq!(session_content_root(&mods_dir, &library, GameFamily::Swbf1, "qq1", &[unlike]), library, "other files");
        // An update not prepared again: its prepared files are the earlier install's, not the ones its
        // hashes describe, so it is no copy of the server's mod until it is prepared.
        let mut stale = rec.clone();
        stale.prepared_stale = true;
        fs::write(mods_dir.join("city").join(MOD_RECORD_FILE), serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_eq!(root("qq1", &[("city", &a)]), library, "stale");
        assert!(held_server_mod(&mods_dir, GameFamily::Swbf1, &ServerMod::new("city", &a)).is_none());
        assert_eq!(rec.credit(), "Invented city 1.0 by Test Author");
        let _ = fs::remove_dir_all(&mods_dir);
    }

    #[test]
    fn standalone_battles_do_not_link_the_servers_mod_store_into_itself() {
        let root = temp_dir("standalone-mod-store");
        for store in ["mods", "custom-store"] {
            let library = root.join(store);
            let mods = library.join(store);
            invented_library(&library);
            let mut record = invented_record("only", GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() });
            add_delta_mod(&mods, &record, &[("sides/aaa/actors/test.bin", "replacement")]);
            put(&mods, &[("only/source/unprepared", "never link this")]);
            enable(&mods, &["only"], &[]);
            let battle = battle_content_root(&mods, &library, GameFamily::Swbf2, "qq1", None);
            assert_ne!(battle, library);
            let stage = family(battle);
            assert_eq!(text_of(&stage, "sides/aaa/actors/test.bin"), "replacement");
            assert_eq!(text_of(&stage, "maps/qq1/map.json"), r#"{"world":"base"}"#);
            assert!(!stage.join(store).exists());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_pre_update_map_delta_never_reads_the_new_index_buffer() {
        let root = temp_dir("map-generation");
        let mods = root.join("mods");
        let library = root.join("library");
        let base = family(library.clone());
        invented_library(&base);
        let map = "maps/qq1/map.json";
        let index = "maps/qq1/index.bin";
        put(&base, &[(map, r#"{"meshes":[{"vertexCount":6}]}"#), (index, "new indices")]);
        let game = GameFamily::Swbf2;
        let generation = swbf2_prepared_generation();
        let mut layer = invented_record("update", game, vec![ModKind::Map]);
        layer.installed_at = Some("2026-12-19".into());
        layer.replaces.push(ModReplacement { kind: ModKind::Other, target: "mission.lvl".into() });
        layer.prepared_generation = Some(SWBF2_LAYOUT_GENERATION - 1);
        let receipt = |v| serde_json::json!({
            "family":"swbf2", "complete":true, "swbf2Version":v, "overlayFiles":[map]
        }).to_string();
        let previous = add_delta_mod(&mods, &layer, &[
            (map, r#"{"meshes":[{"vertexCount":3}]}"#),
            (".prepare-mod.json", &receipt(SWBF2_LAYOUT_GENERATION - 1)),
        ]);
        let mut now = invented_record("compatible", game, vec![ModKind::Side]);
        now.installed_at = layer.installed_at.clone();
        now.prepared_hash = Some("b".repeat(64));
        now.prepared_generation = Some(generation);
        now.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() });
        add_delta_mod(&mods, &now, &[
            ("sides/aaa/marker.bin", "custom"),
            (".prepare-mod.json", r#"{"complete":true,"family":"swbf2","overlayFiles":["sides/aaa/marker.bin"]}"#),
        ]);
        enable(&mods, &["compatible", "update"], &[("update", "sound", "off")]);
        let mut state = read_mod_state(&mods).unwrap();
        state.for_profile_mut(Some("solo")).enabled.pop();
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let battle = || battle_content_root(&mods, &library, game, "qq1", None);
        assert_eq!(battle(), library);
        assert_eq!(shell_content_root(&mods, &library, game, None), library);
        assert!(enabled_prepared(&mods, game, None).is_empty());
        assert!(layer.active_prepared_dir(&mods).is_none());
        let remote = ServerMod::new(&layer.id, layer.declared_hash().unwrap());
        assert!(held_server_mod(&mods, game, &remote).is_none());
        // A compatible copy of the same files under another ID is still usable.
        let mut same = now.clone();
        same.prepared_hash = layer.prepared_hash.clone();
        let copies = [layer.clone(), same];
        assert_eq!(server_copy(&copies, game, &remote).unwrap().id, "compatible");
        let solo = battle_content_root(&mods, &library, game, "qq1", Some("solo"));
        assert_eq!(text_of(&family(solo), "sides/aaa/marker.bin"), "custom");
        assert_eq!(read_mod_state(&mods).unwrap(), state);
        assert!(family(previous).join(map).is_file());

        // Merely renaming a folder does not make the old receipt current.
        layer.prepared_generation = Some(generation);
        let prepared = add_delta_mod(&mods, &layer, &[
            (map, r#"{"meshes":[{"vertexCount":6}],"world":"updated"}"#),
            (".prepare-mod.json", &receipt(SWBF2_LAYOUT_GENERATION - 1)),
        ]);
        assert!(layer.active_prepared_dir(&mods).is_none());
        fs::write(family(prepared).join(".prepare-mod.json"), receipt(generation)).unwrap();
        let played = family(battle());
        assert_eq!(json(&played.join(map))["world"], "updated");
        assert_eq!(text_of(&played, index), "new indices");
        assert_eq!(text_of(&played, "sides/aaa/marker.bin"), "custom");
        assert_eq!(read_mod_state(&mods).unwrap(), state);
        assert_eq!(enabled_prepared(&mods, game, None).len(), 2);

        // The game data of a generation with the same layout carries the mods too.
        let base_receipt = |v: u32| fs::write(base.join(crate::layout::SWBF2_PREPARE_STATE_FILE),
            serde_json::json!({"swbf2Version":v,"complete":true}).to_string()).unwrap();
        base_receipt(SWBF2_LAYOUT_GENERATION);
        assert_ne!(battle(), library);

        // A portable library of an earlier layout still works on its own.
        base_receipt(SWBF2_LAYOUT_GENERATION - 1);
        assert_eq!(battle(), library);
        assert_eq!(read_mod_state(&mods).unwrap(), state);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_2004_side_mod_whose_receipt_lists_the_tools_inputs_still_plays() {
        let root = temp_dir("tool-inputs");
        let (mods, library) = (root.join("mods"), root.join("library"));
        put(&library, &[
            ("sides/rep/units.json", r#"{"units":{"trooper":{"hp":1}}}"#),
            ("common/shell/shell.json", r#"{"maps":[{"id":"qq1","extracted":true,"eras":{"cw":{"mission":"qq1r","extracted":true},"gcw":{"mission":"qq1a","extracted":true}}}]}"#),
        ]);
        let mut record = invented_record("looks", GameFamily::Swbf1, vec![ModKind::Side]);
        record.installed_at = Some("2026-01-01".into());
        record.prepared_generation = Some(16);
        record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/rep.lvl".into() });
        let prepared = mods.join("looks/prepared/16");
        put(&prepared, &[
            ("sides/rep/units.json", r#"{"units":{"trooper":{"hp":2}}}"#),
            // Written where none of the game's own maps are, as the tools write it.
            ("common/shell/shell.json", r#"{"maps":[{"id":"qq1","name":"New","extracted":false,"eras":{"cw":{"mission":"qq1r","extracted":false},"gcw":{"mission":"other","extracted":false}}}]}"#),
            (".prepare-mod.json", r#"{"complete":true,"family":"swbf1","overlayFiles":[".replaces.json",".options-spec.json","common/shell/shell.json","sides/rep/units.json"]}"#),
        ]);
        fs::write(mods.join("looks").join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        crate::mods_overlay::validate_prepared(&record, &prepared).unwrap();
        enable(&mods, &["looks"], &[]);
        let battle = battle_content_root(&mods, &library, GameFamily::Swbf1, "qq1", None);
        assert!(text_of(&battle, "sides/rep/units.json").contains(r#""hp":2"#));
        let catalog: serde_json::Value = serde_json::from_str(&text_of(&battle, "common/shell/shell.json")).unwrap();
        let map = &catalog["maps"][0];
        assert_eq!(map["name"], "New");
        assert_eq!((&map["extracted"], &map["eras"]["cw"]["extracted"]), (&true.into(), &true.into()), "the game's map stays prepared");
        assert_eq!(map["eras"]["gcw"]["extracted"], false, "another mission's battle is not the prepared one");
        // A file the mod does play is still required.
        fs::remove_file(prepared.join("sides/rep/units.json")).unwrap();
        let error = crate::mods_overlay::validate_prepared(&record, &prepared).unwrap_err();
        assert!(error.starts_with(crate::mods_overlay::DAMAGED_FILE) && error.contains("sides/rep/units.json"), "{error}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_mod_prepared_over_a_silent_library_does_not_silence_the_menus_again() {
        let root = temp_dir("silent-menus");
        let (mods, library) = (root.join("mods"), root.join("library"));
        let menu = |music: &str| format!(r#"{{"maps":[{{"id":"qq1"}}],"music":{music},"whooshes":{music}}}"#);
        put(&library, &[("common/shell/shell.json", &menu("[]"))]);
        let mut record = invented_record("looks", GameFamily::Swbf1, vec![ModKind::Side]);
        record.prepared_generation = Some(21);
        record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/rep.lvl".into() });
        put(&mods.join("looks/prepared/21"), &[
            ("sides/rep/units.json", "{}"),
            ("common/shell/shell.json", r#"{"maps":[{"id":"zz1"}],"music":[],"whooshes":[]}"#),
            (".prepare-mod.json", r#"{"complete":true,"family":"swbf1","overlayFiles":["common/shell/shell.json","sides/rep/units.json"]}"#),
        ]);
        fs::write(mods.join("looks").join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        enable(&mods, &["looks"], &[]);
        let shown = || json(&shell_content_root(&mods, &library, GameFamily::Swbf1, None).join("common/shell/shell.json"));
        assert_eq!(shown()["maps"].as_array().unwrap().len(), 2, "the menus are composed");
        // The library's file is replaced as its repair does, with the composed menus kept from before.
        fs::write(library.join("common/shell/new"), menu(r#"["a.opus"]"#)).unwrap();
        fs::rename(library.join("common/shell/new"), library.join("common/shell/shell.json")).unwrap();
        let shown = shown();
        assert_eq!((&shown["music"], &shown["whooshes"]), (&serde_json::json!(["a.opus"]), &serde_json::json!(["a.opus"])));
        assert_eq!(shown["maps"].as_array().unwrap().len(), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_cached_overlay_requires_a_compatible_complete_base_even_with_the_same_stamp() {
        let root = temp_dir("cached-base");
        let mods = root.join("mods");
        let library = root.join("library");
        let base = family(library.clone());
        invented_library(&base);
        let game = GameFamily::Swbf2;
        let generation = swbf2_prepared_generation();
        let mut record = invented_record("managed", game, vec![ModKind::Side]);
        record.installed_at = Some("2026-12-19".into());
        record.prepared_generation = Some(generation);
        record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() });
        let prepared = add_delta_mod(&mods, &record, &[
            ("sides/aaa/marker.bin", "custom"),
            (".prepare-mod.json", r#"{"complete":true,"family":"swbf2","overlayFiles":["sides/aaa/marker.bin"]}"#),
        ]);
        enable(&mods, &["managed"], &[]);
        let battle = || battle_content_root(&mods, &library, game, "qq1", None);
        let path = base.join(crate::layout::SWBF2_PREPARE_STATE_FILE);
        // Fixed widths keep the cache key even when the generation gains a digit.
        let receipt = |version: u32, complete: bool| {
            format!(r#"{{"swbf2Version":{version:10},"complete":{complete:5}}}"#)
        };
        let valid = receipt(generation, true);
        fs::write(&path, &valid).unwrap();
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        let warm = battle();
        assert_eq!(text_of(&family(warm.clone()), "sides/aaa/marker.bin"), "custom");
        let rewrite = |body: &str| {
            assert_eq!(body.len(), valid.len());
            fs::write(&path, body).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
            assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
        };
        for invalid in [receipt(22, true), receipt(generation, false)] {
            rewrite(&invalid);
            assert_eq!(battle(), library);
            assert!(crate::mods_overlay::overlay_error(&prepared).is_some());
            rewrite(&valid);
            assert_eq!(battle(), warm);
            assert!(crate::mods_overlay::overlay_error(&prepared).is_none());
        }
        let _ = fs::remove_dir_all(root);
    }

    /// A mod of invented maps, as the tools leave it: the worlds are nearly all of its files.
    fn invented_map_pack(mods: &Path) -> PathBuf {
        let mut record = invented_record("pack", GameFamily::Swbf2, vec![ModKind::Map, ModKind::Side]);
        record.installed_at = Some("2026-01-01".into());
        record.prepared_generation = Some(swbf2_prepared_generation());
        record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() });
        record.missions.push(invented_mission("zz1", "cw", "con", "Glade"));
        let own = [
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":123}}}"#),
            ("maps/zz1/map.json", r#"{"world":"pack"}"#),
            ("maps/zz1/scripts/cw-con.json", "{}"),
            ("maps/zz1/textures/ktx2.json", r#"{"files":{}}"#),
            ("maps/zz1/textures/a.png", "art"),
            ("maps/zz1/geometry.bin", "world"),
            ("audio/zz1cw/sound.json", "{}"),
            ("audio/zz1cw/bank.bin", "samples"),
            ("missions.json", r#"{"version":2,"missions":[]}"#),
        ];
        let listed: Vec<&str> = own.iter().map(|(rel, _)| *rel).collect();
        let receipt = serde_json::json!({"complete": true, "family": "swbf2", "overlayFiles": listed}).to_string();
        let prepared = add_delta_mod(mods, &record, &own);
        put(&family(prepared.clone()), &[(".prepare-mod.json", &receipt)]);
        enable(mods, &["pack"], &[]);
        prepared
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_mods_folder_is_allowed_but_a_link_inside_it_is_not_a_cache() {
        use crate::mods_overlay::{trim_overlay_cache, OVERLAY_CACHE_DIR};
        use std::os::unix::fs::symlink;
        let root = temp_dir("linked-menu-cache");
        let (mods, drive, other) = (root.join("mods"), root.join("drive"), root.join("other"));
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(120);
        fs::create_dir_all(&drive).unwrap();
        symlink(&drive, &mods).unwrap();
        put(&other, &[(".work-elsewhere/file", "kept")]);
        let cache = drive.join(OVERLAY_CACHE_DIR);
        symlink(&other, &cache).unwrap();
        trim_overlay_cache(&mods, later);
        assert!(other.join(".work-elsewhere/file").exists());
        fs::remove_file(&cache).unwrap();
        put(&cache, &[(".work-swbf2-shell-left/file", "old")]);
        trim_overlay_cache(&mods, later);
        assert!(!cache.join(".work-swbf2-shell-left").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_menu_catalog_is_rebuilt_even_with_a_ready_marker() {
        let root = temp_dir("menus-damaged");
        let (mods, library) = (root.join("mods"), root.join("library"));
        invented_library(&family(library.clone()));
        invented_map_pack(&mods);
        let menus = || family(shell_content_root(&mods, &library, GameFamily::Swbf2, None));
        let catalog = "common/shell/load2.json";
        let first = menus();
        assert_ne!(first, family(library.clone()));
        fs::remove_file(first.join(catalog)).unwrap();
        let second = menus();
        assert_ne!(second, family(library.clone()));
        assert!(second.join(catalog).is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_menus_root_leaves_out_the_worlds_and_samples_battles_read() {
        let root = temp_dir("menus-root");
        let (mods, library) = (root.join("mods"), root.join("library"));
        invented_library(&family(library.clone()));
        put(&family(library.clone()), &[("audio/qq1cw/bank.bin", "stock samples")]);
        invented_map_pack(&mods);
        let menus = family(shell_content_root(&mods, &library, GameFamily::Swbf2, None));
        assert_eq!(text_of(&menus, "maps/zz1/map.json"), r#"{"world":"pack"}"#);
        for read in ["maps/zz1/scripts/cw-con.json", "audio/zz1cw/sound.json", "sides/aaa/units.json", "common/shell/load2.json"] {
            assert!(menus.join(read).is_file(), "{read}");
        }
        for unread in ["maps/zz1/textures/a.png", "maps/zz1/textures/ktx2.json", "maps/zz1/geometry.bin", "audio/zz1cw/bank.bin", "audio/qq1cw/bank.bin"] {
            assert!(!menus.join(unread).exists(), "{unread}");
        }
        let battle = family(battle_content_root(&mods, &library, GameFamily::Swbf2, "zz1", None));
        assert_eq!(text_of(&battle, "maps/zz1/geometry.bin"), "world");
        assert_eq!(text_of(&battle, "maps/zz1/textures/a.png"), "art");
        assert_eq!(text_of(&battle, "audio/zz1cw/bank.bin"), "samples");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn work_on_the_mods_checks_each_once_and_stops_when_told() {
        use crate::mods_overlay::{overlay_error, watched, ModWork, CHECKS, OVERLAY_CACHE_DIR};
        let root = temp_dir("watched");
        let (mods, library) = (root.join("mods"), root.join("library"));
        invented_library(&family(library.clone()));
        let prepared = invented_map_pack(&mods);
        let menus = || shell_content_root(&mods, &library, GameFamily::Swbf2, None);
        let work = std::sync::Arc::new(ModWork::default());
        work.stop();
        // Told to stop: nothing is published, and nothing is said to be wrong with the mod.
        assert_eq!(watched(&work, menus), library);
        let built = || fs::read_dir(mods.join(OVERLAY_CACHE_DIR)).map_or(0, |entries| entries.count());
        assert_eq!((built(), work.files()), (0, 0));
        assert!(overlay_error(&prepared).is_none());

        let work = std::sync::Arc::new(ModWork::default());
        let before = CHECKS.get();
        let composed = watched(&work, || {
            let composed = menus();
            assert_eq!(enabled_prepared(&mods, GameFamily::Swbf2, None).len(), 1);
            composed
        });
        assert_eq!(CHECKS.get() - before, 1);
        assert!(composed != library && work.files() > 9, "{}", work.files());
        // What a killed start left waits until the menus have their list.
        let left = mods.join(OVERLAY_CACHE_DIR).join(".work-swbf2-shell-left");
        put(&left, &[("swbf2/a", "a")]);
        prune_overlay_cache(&mods, std::time::SystemTime::now() + std::time::Duration::from_secs(1));
        watched(&work, menus);
        assert!(left.is_dir());
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(120);
        crate::mods_overlay::trim_overlay_cache(&mods, later);
        assert!(!left.exists() && built() == 1);
        // Outside the work every lookup checks again.
        fs::remove_file(family(prepared).join("maps/zz1/geometry.bin")).unwrap();
        assert_eq!(menus(), library);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_promised_file_rejects_the_whole_layer_even_when_cached() {
        let root = temp_dir("missing-overlay");
        let mods = root.join("mods");
        let library = root.join("library");
        let base = family(library.clone());
        invented_library(&base);
        let actor = "sides/aaa/actors/trooper.bin";
        let other = "sides/aaa/actors/scout.bin";
        put(&base, &[(actor, "stock"), (other, "old")]);
        let mut record = invented_record("missing", GameFamily::Swbf2, vec![ModKind::Side]);
        record.installed_at = Some("2026-01-01".into());
        record.prepared_generation = Some(swbf2_prepared_generation());
        record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() });
        let prepared = add_delta_mod(&mods, &record, &[
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":123}}}"#),
            (actor, "custom"),
            (".prepare-mod.json", r#"{"complete":true,"family":"swbf2","overlayFiles":["sides/aaa/units.json","sides/aaa/actors/trooper.bin"]}"#),
        ]);
        enable(&mods, &["missing"], &[]);
        let battle = || battle_content_root(&mods, &library, GameFamily::Swbf2, "qq1", None);
        let cache = mods.join(crate::mods_overlay::OVERLAY_CACHE_DIR);
        fs::write(&cache, "blocked").unwrap();
        assert_eq!(battle(), library);
        assert!(crate::mods_overlay::overlay_error(&prepared).unwrap().contains("Using the game library"));
        fs::remove_file(&cache).unwrap();
        let warm = battle();
        assert_eq!(text_of(&family(warm), actor), "custom");
        assert!(crate::mods_overlay::overlay_error(&prepared).is_none());
        // Replacing a file between clock ticks can leave the directory stamp
        // unchanged. Reproduce that reliably even on high-resolution disks.
        #[cfg(unix)]
        let directory = fs::File::open(base.join(other).parent().unwrap()).unwrap();
        #[cfg(unix)]
        let original_stamp = directory.metadata().unwrap().modified().unwrap();
        fs::write(base.join("new-body"), b"new").unwrap();
        #[cfg(not(unix))]
        fs::File::options().write(true).open(base.join("new-body")).unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)).unwrap();
        fs::remove_file(base.join(other)).unwrap();
        fs::rename(base.join("new-body"), base.join(other)).unwrap();
        #[cfg(unix)]
        directory.set_modified(original_stamp).unwrap();
        assert_eq!(text_of(&family(battle()), other), "new");
        let dir = family(prepared.clone());
        fs::remove_file(dir.join(actor)).unwrap();
        assert_eq!(battle(), library);
        assert!(crate::mods_overlay::validate_prepared(&record, &prepared).unwrap_err().contains(actor));
        prune_overlay_cache(&mods, std::time::SystemTime::now());
        assert_eq!(battle(), library);
        fs::write(dir.join(actor), "restored").unwrap();
        assert_eq!(text_of(&family(battle()), actor), "restored");
        for body in [
            "{}", r#"{"complete":false}"#, r#"{"complete":true}"#, r#"{"complete":true,"family":"swbf2"}"#,
            r#"{"complete":true,"family":"swbf1","overlayFiles":[]}"#,
            r#"{"complete":true,"family":"swbf2","overlayFiles":["sides/aaa/actors/trooper.bin"],"overlaySizes":[1]}"#,
            r#"{"complete":true,"family":"swbf2","overlayFiles":[],"optionFiles":[".options/absent/picture.png"]}"#, "{",
        ] {
            fs::write(dir.join(".prepare-mod.json"), body).unwrap();
            assert_eq!(battle(), library);
        }
        fs::remove_file(dir.join(".prepare-mod.json")).unwrap();
        assert_eq!(battle(), library);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(battle(), library);
        let _ = fs::remove_dir_all(root);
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
            ("sides/aaa/textures/skin.ktx2", "BASE_KTX"),
            ("sides/aaa/textures/other.png", "BASE_OTHER_PNG"),
            ("sides/aaa/textures/other.ktx2", "BASE_OTHER_KTX"),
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

        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(!mods_dir.join(".overlay").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mods_own_enhanced_sound_plays_over_the_librarys_and_its_changes_are_recorded() {
        use crate::mods_changes::{ModChanges, CHANGES_FILE};
        let root = temp_dir("enh-sound");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        let write_all = |dir: &Path, files: &[(&str, &str)]| {
            for (rel, body) in files {
                let p = dir.join(rel);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, body).unwrap();
            }
        };
        write_all(&lib2, &[
            (".prepare-swbf2.json", r#"{"complete":true}"#),
            ("maps/qq1/map.json", r#"{"name":"qq1","sky":"qq_sky","lighting":{"sun":1}}"#),
            ("sides/aaa/classes.json", r#"{"ordc":{"aaa_bolt_ord":{"LaserTexture":"red"},"aaa_rocket_ord":{"Speed":1}}}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw"}}"#),
            ("audio/qq1cw/sound.json", r#"{"source":"base"}"#),
            ("audio/streams/vo.bin", "BASE_VO"),
            ("audio/voices/fr/ready.json", "{}"),
            ("audio/voices/fr/vo.json", "{}"),
            ("audio/voices/fr/vo.bin", "TRANSLATED"),
            ("audio/voices/fr/other.bin", "OTHER"),
            ("audio/streams/music.bin", "BASE_MUSIC"),
            ("audio/enhanced/qq1cw/manifest.json", r#"{"source":"library","samples":{"a":{"file":"samples/a.flac"},"b":{"file":"samples/b.flac"}},"streams":{"vo":{},"music":{}}}"#),
            ("audio/enhanced/qq1cw/samples/a.flac", "LIB_A"),
            ("audio/enhanced/qq1cw/samples/b.flac", "LIB_B"),
        ]);
        let add = |id: &str, files: &[(&str, &str)]| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Sound, ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
            fs::create_dir_all(mods_dir.join(id)).unwrap();
            fs::write(mods_dir.join(id).join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
            write_all(&mods_dir.join(id).join("prepared/14/swbf2/.content"), files);
        };
        // The mod's own Enhanced sound: its manifest and the one sample it changed (the other is the
        // library's byte for byte, so its preparation left it out); it also replaced a stream.
        add("own", &[
            ("audio/qq1cw/sound.json", r#"{"source":"own"}"#),
            ("audio/streams/music.bin", "OWN_MUSIC"),
            ("audio/enhanced/qq1cw/manifest.json", r#"{"source":"own","samples":{"a":{"file":"samples/a.flac"},"b":{"file":"samples/b.flac"}},"streams":{"vo":{},"music":{}}}"#),
            ("audio/enhanced/qq1cw/samples/b.flac", "OWN_B"),
            ("sides/aaa/classes.json", r#"{"ordc":{"aaa_bolt_ord":{"LaserTexture":"blue"},"aaa_rocket_ord":{"Speed":1}}}"#),
        ]);
        // A sound mod prepared without Enhanced sound, and one that only replaces a stream.
        add("plain", &[("audio/qq1cw/sound.json", r#"{"source":"plain"}"#)]);
        add("voice", &[("audio/streams/vo.bin", "VOICE_VO")]);
        let compose = |order: &[&str]| {
            let mut state = ModState::default();
            state.default.enabled = order.iter().map(|s| s.to_string()).collect();
            fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
            crate::layout::family_dir(&battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), GameFamily::Swbf2)
        };
        let manifest = |dir: &Path| -> serde_json::Value {
            serde_json::from_slice(&fs::read(dir.join("audio/enhanced/qq1cw/manifest.json")).unwrap()).unwrap()
        };

        let c = compose(&["own"]);
        assert_eq!(fs::read(c.join("audio/voices/fr/vo.bin")).unwrap(), b"TRANSLATED");
        assert_eq!(manifest(&c)["source"], "own", "the mod's own Enhanced sound plays");
        assert_eq!(fs::read_to_string(c.join("audio/enhanced/qq1cw/samples/a.flac")).unwrap(), "LIB_A", "what it left as is comes from the library");
        assert_eq!(fs::read_to_string(c.join("audio/enhanced/qq1cw/samples/b.flac")).unwrap(), "OWN_B");
        assert!(manifest(&c)["streams"].get("music").is_some(), "its own stream keeps its own Enhanced version");
        let changes = ModChanges::read(&c);
        assert!(changes.class("ordc", "aaa_bolt_ord") && !changes.class("ordc", "aaa_rocket_ord"));
        assert!(!changes.under("audio"), "the sound is not in the record");
        assert!(!changes.under("maps/qq1"));

        let c = compose(&["own", "plain"]);
        let found = manifest(&c);
        assert!(found["samples"].as_object().is_none_or(|samples| samples.is_empty()), "a later mod's bank without an Enhanced version plays as it is");
        assert!(found["streams"].get("vo").is_some() && found["streams"].get("music").is_some(), "the streams it left keep theirs");
        let c = compose(&["plain", "own"]);
        assert_eq!(manifest(&c)["source"], "own");
        let c = compose(&["own", "voice"]);
        assert!(manifest(&c)["streams"].get("vo").is_none(), "a stream a later mod replaced plays as that mod has it");
        assert!(manifest(&c)["streams"].get("music").is_some());
        let c = compose(&["voice", "own"]);
        assert!(manifest(&c)["streams"].get("vo").is_none(), "a stream an earlier mod replaced plays as that mod has it: the later bank's Enhanced version was made with the library's");
        assert_eq!(manifest(&c)["source"], "own");
        let c = compose(&["voice"]);
        assert!(!c.join("audio/voices/fr/vo.bin").exists());
        assert!(!c.join("audio/voices/fr/vo.json").exists());
        assert!(c.join("audio/voices/fr/other.bin").exists());
        assert!(c.join("audio/voices/fr/ready.json").exists());
        assert_eq!(manifest(&c)["source"], "library");
        assert!(manifest(&c)["streams"].get("vo").is_none() && manifest(&c)["streams"].get("music").is_some());
        assert!(!c.join(CHANGES_FILE).exists(), "a sound-only mod changes nothing the looks read");

        // Every mod off: the library itself, with no record, untouched.
        let mut state = ModState::default();
        state.default.enabled = Vec::new();
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), library);
        assert!(ModChanges::read(&lib2).is_empty());
        assert_eq!(fs::read_to_string(lib2.join("audio/enhanced/qq1cw/samples/b.flac")).unwrap(), "LIB_B");
        assert_eq!(manifest(&lib2)["source"], "library");
        let _ = fs::remove_dir_all(&root);
    }

    /// A battle's streams as the client reads them from the composed root, over a library and a mod
    /// that each have a stream for the bank itself or shared by its banks: the mod's own are looked
    /// for in both places before the library's, and nothing outside either is ever taken.
    #[test]
    fn a_mods_enhanced_streams_play_over_the_librarys_wherever_each_keeps_them() {
        use crate::enhanced::EnhancedSound;
        use crate::layout::family_dir;
        let segments = |stream: &str, keys: &[&str]| -> serde_json::Value {
            keys.iter()
                .map(|key| (key.to_string(), serde_json::json!({"files": {"1ch": format!("streams/{stream}/{key}.opus")}})))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        for (library_at, mod_at) in [("streams", "streams"), ("streams", "qq1cw/streams"), ("qq1cw/streams", "streams"), ("qq1cw/streams", "qq1cw/streams")] {
            let case = format!("library {library_at}, mod {mod_at}");
            let root = temp_dir("shared-streams");
            let (mods_dir, library) = (root.join("mods"), root.join("library"));
            let lib2 = family_dir(&library, GameFamily::Swbf2);
            let vo = segments("vo", &["changed", "same", "lost"]);
            let bank = serde_json::json!({"samples": {}, "streams": {"vo": vo, "music": segments("music", &["1"])}}).to_string();
            let library_file = |name: &str| format!("audio/enhanced/{library_at}/{name}.opus");
            put(&lib2, &[
                (".prepare-swbf2.json", r#"{"complete":true}"#),
                ("maps/qq1/map.json", r#"{"name":"qq1"}"#),
                ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw","qq1g_con":"qq1gcw"}}"#),
                ("audio/qq1cw/sound.json", r#"{"map":"qq1"}"#),
                ("audio/qq1gcw/sound.json", r#"{"map":"qq1"}"#),
                ("audio/streams/vo.bin", "LIB"),
                ("audio/enhanced/qq1cw/manifest.json", &bank),
                ("audio/enhanced/streams/unnamed/1.opus", "no bank names it"),
                (&library_file("vo/changed"), "LIB changed"),
                (&library_file("vo/same"), "LIB same"),
                (&library_file("vo/lost"), "LIB lost"),
                (&library_file("music/1"), "LIB music"),
            ]);
            let compose = |enabled: &[&str]| {
                let mut state = ModState::default();
                state.default.enabled = enabled.iter().map(|id| id.to_string()).collect();
                fs::create_dir_all(&mods_dir).unwrap();
                fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
                family_dir(&battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), GameFamily::Swbf2)
            };
            let played = |dir: &Path, file: &str| {
                let named = json(&dir.join("audio/enhanced/qq1cw/manifest.json"));
                let (stream, key) = file.split_once('/').unwrap();
                named["streams"][stream].get(key)?;
                EnhancedSound::at(dir).stream("qq1cw", &format!("streams/{file}.opus")).map(|path| fs::read_to_string(path).unwrap())
            };

            // A mod that leaves the sound alone: the library's bank as it is, with the streams it names.
            let mut plain = invented_record("plain", GameFamily::Swbf2, vec![ModKind::Side]);
            plain.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
            put(&mods_dir.join("plain/prepared/14/swbf2/.content"), &[("sides/aaa/units.json", "{}")]);
            fs::write(mods_dir.join("plain").join(MOD_RECORD_FILE), serde_json::to_vec(&plain).unwrap()).unwrap();
            let dir = compose(&["plain"]);
            assert_eq!(played(&dir, "vo/changed").as_deref(), Some("LIB changed"), "{case}");
            assert_eq!(played(&dir, "music/1").as_deref(), Some("LIB music"), "{case}");
            assert!(!dir.join("audio/enhanced/streams/unnamed").exists(), "{case}");

            // A mod's own version of the stream: its lines, the library's for one it left as it was,
            // and none for a changed line whose file is gone.
            let mut own = invented_record("own", GameFamily::Swbf2, vec![ModKind::Sound]);
            own.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
            let mut named = vo.clone();
            named["escape"] = serde_json::json!({"files": {"1ch": "streams/../../secret.opus"}});
            named["loose"] = serde_json::json!({"files": {"1ch": "loose.opus"}});
            named["sample"] = serde_json::json!({"files": {"1ch": "samples/1.flac"}});
            put(&mods_dir.join("own/prepared/14/swbf2/.content"), &[
                ("audio/streams/vo.bin", "MOD"),
                ("audio/streams/vo.json", r#"{"librarySegments":["same"]}"#),
                ("audio/enhanced/qq1cw/manifest.json", &serde_json::json!({"samples": {}, "streams": {"vo": named}}).to_string()),
                (&format!("audio/enhanced/{mod_at}/vo/changed.opus"), "MOD changed"),
                ("audio/secret.opus", "secret"),
                // Both there, in the bank's folder, and neither the name of a stream.
                ("audio/enhanced/qq1cw/loose.opus", "loose"),
                ("audio/enhanced/qq1cw/samples/1.flac", "sample"),
            ]);
            fs::write(mods_dir.join("own").join(MOD_RECORD_FILE), serde_json::to_vec(&own).unwrap()).unwrap();
            let dir = compose(&["plain", "own"]);
            assert_eq!(played(&dir, "vo/changed").as_deref(), Some("MOD changed"), "{case}");
            assert_eq!(played(&dir, "vo/same").as_deref(), Some("LIB same"), "{case}");
            assert_eq!(played(&dir, "music/1").as_deref(), Some("LIB music"), "{case}");
            let left = json(&dir.join("audio/enhanced/qq1cw/manifest.json"))["streams"]["vo"].as_object().unwrap().len();
            assert_eq!(left, 2, "{case}: neither the lost line nor those naming what is no stream");
            assert_eq!(fs::read_to_string(lib2.join(library_file("vo/changed"))).unwrap(), "LIB changed", "{case}");
            let _ = fs::remove_dir_all(&root);
        }
    }

    /// A mod gives the map a bank of its own, which names recordings of the library that its
    /// preparation left there. The library has no such bank, and need not have any.
    #[test]
    fn a_bank_only_a_mod_has_plays_the_librarys_streams_it_names() {
        use crate::enhanced::EnhancedSound;
        use crate::layout::family_dir;
        for (library_has_bank, option) in [(true, false), (false, false), (false, true)] {
            let case = format!("library has a bank {library_has_bank}, back to the game's stream {option}");
            let root = temp_dir("unique-bank");
            let (mods_dir, library) = (root.join("mods"), root.join("library"));
            let lib2 = family_dir(&library, GameFamily::Swbf2);
            put(&lib2, &[
                (".prepare-swbf2.json", r#"{"complete":true}"#),
                ("maps/qq1/map.json", r#"{"name":"qq1"}"#),
                ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw"}}"#),
                ("audio/qq1cw/sound.json", r#"{"map":"qq1"}"#),
                ("audio/streams/vo.bin", "LIB"),
                ("audio/enhanced/streams/vo/1.opus", "LIB 1"),
                ("audio/enhanced/streams/vo/2.opus", "LIB 2"),
            ]);
            if library_has_bank {
                put(&lib2, &[("audio/enhanced/qq1cw/manifest.json", r#"{"samples":{},"streams":{}}"#)]);
            }
            let layer = mods_dir.join("own/prepared/14/swbf2/.content");
            put(&layer, &[
                ("audio/index.json", r#"{"maps":{"qq1":"qq1own"},"missions":{"qq1c_con":"qq1own"}}"#),
                ("audio/qq1own/sound.json", r#"{"map":"qq1","streams":["vo"]}"#),
                ("audio/qq1own/bank.bin", "MOD"),
                ("audio/enhanced/qq1own/manifest.json", r#"{"samples":{},"streams":{"vo":{
                    "1":{"files":{"1ch":"streams/vo/1.opus"}},"2":{"files":{"1ch":"streams/vo/2.opus"}},
                    "gone":{"files":{"1ch":"streams/vo/gone.opus"}}}}}"#),
            ]);
            if option {
                // The library's stream plays, and the mod still has its own version of one line.
                put(&layer, &[("audio/enhanced/streams/vo/2.opus", "MOD 2")]);
            }
            let mut own = invented_record("own", GameFamily::Swbf2, vec![ModKind::Sound]);
            own.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
            fs::write(mods_dir.join("own").join(MOD_RECORD_FILE), serde_json::to_vec(&own).unwrap()).unwrap();
            let mut state = ModState::default();
            state.default.enabled = vec!["own".into()];
            fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
            let dir = family_dir(&battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), GameFamily::Swbf2);
            let vo = json(&dir.join("audio/enhanced/qq1own/manifest.json"))["streams"]["vo"].clone();
            let plays = |key: &str| {
                vo.get(key)?;
                EnhancedSound::at(&dir).stream("qq1own", &format!("streams/vo/{key}.opus")).map(|path| fs::read_to_string(path).unwrap())
            };
            assert_eq!(plays("1").as_deref(), Some("LIB 1"), "{case}");
            assert_eq!(plays("2").as_deref(), (!option).then_some("LIB 2"), "{case}");
            assert!(vo.get("gone").is_none(), "{case}");
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn a_root_is_put_together_again_when_a_mods_enhanced_sound_comes_or_its_options_change_meaning() {
        let root = temp_dir("key-inputs");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        let write_all = |dir: &Path, files: &[(&str, &str)]| {
            for (rel, body) in files {
                let p = dir.join(rel);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, body).unwrap();
            }
        };
        write_all(&lib2, &[
            (".prepare-swbf2.json", r#"{"complete":true}"#),
            ("maps/qq1/map.json", r#"{"name":"qq1"}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw"}}"#),
            ("audio/qq1cw/sound.json", r#"{"source":"base"}"#),
            ("audio/streams/music.bin", "BASE_MUSIC"),
            ("audio/enhanced/qq1cw/manifest.json", r#"{"source":"library","samples":{"a":{"file":"samples/a.flac"}},"streams":{"music":{}}}"#),
            ("audio/enhanced/qq1cw/samples/a.flac", "LIB_A"),
        ]);
        let mod_root = mods_dir.join("own");
        let game = mod_root.join("prepared/14/swbf2/.content");
        let music = |omit: Vec<String>| ModOptionGroup {
            generated: false,
            id: "music".into(),
            label: "Music".into(),
            section: String::new(),
            description: String::new(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "mod".into(),
            choices: vec![
                ModOptionChoice {
                    id: "mod".into(),
                    label: "Mod".into(),
                    description: String::new(),
                    files: Vec::new(),
                    prepared_overlay: None,
                    omit_prepared: omit,
                    restore_stock_banks: Vec::new(),
                    conditional_overlays: Vec::new(),
                },
                ModOptionChoice {
                    id: "stock".into(),
                    label: "Stock".into(),
                    description: String::new(),
                    files: Vec::new(),
                    prepared_overlay: None,
                    omit_prepared: vec!["audio/streams/music.bin".into()],
                    restore_stock_banks: Vec::new(),
                    conditional_overlays: Vec::new(),
                },
            ],
        };
        let write_record = |omit: Vec<String>| {
            let mut record = invented_record("own", GameFamily::Swbf2, vec![ModKind::Sound]);
            record.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
            record.options = vec![music(omit)];
            fs::create_dir_all(&mod_root).unwrap();
            fs::write(mod_root.join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        };
        write_record(Vec::new());
        write_all(&game, &[("audio/qq1cw/sound.json", r#"{"source":"own"}"#), ("audio/streams/music.bin", "OWN_MUSIC")]);
        let mut state = ModState::default();
        state.default.enabled = vec!["own".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let compose = || {
            crate::layout::family_dir(&battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), GameFamily::Swbf2)
        };
        // Whose Enhanced version of the bank plays (none while the mod's bank has none and replaced
        // the stream the library's named).
        let source = |dir: &Path| -> serde_json::Value {
            fs::read(dir.join("audio/enhanced/qq1cw/manifest.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .map_or(serde_json::Value::Null, |manifest| manifest["source"].clone())
        };

        let first = compose();
        assert_eq!(fs::read_to_string(first.join("audio/streams/music.bin")).unwrap(), "OWN_MUSIC");
        assert_ne!(source(&first), "own", "no Enhanced sound of the mod's yet");
        // The mod's Enhanced sound is made after its preparation (outside its prepared hash).
        write_all(&game, &[
            ("audio/enhanced/qq1cw/manifest.json", r#"{"source":"own","samples":{"a":{"file":"samples/a.flac"}},"streams":{"music":{}}}"#),
            ("audio/enhanced/qq1cw/samples/a.flac", "OWN_A"),
        ]);
        let second = compose();
        assert_eq!(source(&second), "own", "the mod's Enhanced sound plays once it is there");
        assert_eq!(fs::read_to_string(second.join("audio/enhanced/qq1cw/samples/a.flac")).unwrap(), "OWN_A");
        // A newer record gives the same choice another meaning (its prepared files unchanged).
        write_record(vec!["audio/streams/music.bin".into()]);
        let third = compose();
        assert_eq!(
            fs::read_to_string(third.join("audio/streams/music.bin")).unwrap(),
            "BASE_MUSIC",
            "the choice plays as the record now says"
        );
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
        let modded = session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[ServerMod::new("side-pack", &server_hash)], false, None);
        let m2 = crate::layout::family_dir(&modded, GameFamily::Swbf2);
        assert_eq!(fs::read(m2.join("sides/aaa/units.json")).unwrap(), b"local-side");
        assert_eq!(fs::read(m2.join("audio/qq1cw/sound.json")).unwrap(), b"base-sound");

        let _ = fs::remove_dir_all(&root);
    }

    fn look_option() -> ModOptionGroup {
        let choice = |id: &str, omit: Vec<String>| ModOptionChoice {
            id: id.into(),
            label: id.into(),
            description: String::new(),
            files: Vec::new(),
            prepared_overlay: None,
            omit_prepared: omit,
            restore_stock_banks: Vec::new(),
            conditional_overlays: Vec::new(),
        };
        ModOptionGroup {
            generated: false,
            id: SHADER_PATCH_LOOK_OPTION.into(),
            label: "Look".into(),
            section: "Visuals".into(),
            description: String::new(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "on".into(),
            choices: vec![choice("on", Vec::new()), choice("off", vec![SHADER_PATCH_LOOK_FILE.into()])],
        }
    }

    #[test]
    fn a_shader_patch_look_is_the_last_mods_with_it_on_and_a_preset_alone_plays_online() {
        let root = temp_dir("look");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        for rel in ["maps/qq1/map.json", "maps/rr2/map.json"] {
            fs::create_dir_all(lib2.join(rel).parent().unwrap()).unwrap();
            fs::write(lib2.join(rel), b"{}").unwrap();
        }
        // A mod with its own map (its root is the battle's) and a look; a preset alone.
        let mut maps = invented_record("maps-and-look", GameFamily::Swbf2, vec![ModKind::Map]);
        maps.replaces = vec![ModReplacement { kind: ModKind::Map, target: "qq1/qq1.lvl".into() }];
        maps.missions.push(ModMission {
            id: "swbf2/qq1:cw:con".into(), map: "qq1".into(), map_name: "QQ1".into(), era: "cw".into(),
            map_color: None,
            map_name_key: None, mode_description: None, missing: Vec::new(),
            era_name: String::new(), mode: "con".into(), mode_name: String::new(), script: "qq1c_con".into(), singleplayer: true, online: true,
        });
        maps.options = vec![look_option()];
        let mut preset = invented_record("preset", GameFamily::Swbf2, Vec::new());
        preset.options = vec![look_option()];
        for (record, look) in [(&maps, "maps-look"), (&preset, "preset-look")] {
            let dir = mods_dir.join(&record.id).join("prepared/14/swbf2/.content");
            fs::create_dir_all(dir.join("maps/qq1")).unwrap();
            fs::create_dir_all(dir.join("common")).unwrap();
            if record.id == maps.id {
                fs::write(dir.join("maps/qq1/map.json"), b"{\"mod\":1}").unwrap();
            }
            fs::write(dir.join(SHADER_PATCH_LOOK_FILE), look).unwrap();
            fs::write(mods_dir.join(&record.id).join(MOD_RECORD_FILE), serde_json::to_vec(record).unwrap()).unwrap();
        }
        assert!(preset.look_only() && !maps.look_only());
        assert_eq!(preset.impact(), ModImpact::CosmeticOnly);
        assert_eq!(maps.impact(), ModImpact::SimulationAffecting);

        let play = |enabled: &[&str], off: &[&str], map: &str| {
            let mut state = ModState::default();
            state.default.enabled = enabled.iter().map(|id| (*id).to_string()).collect();
            for id in off {
                state.default.options.insert((*id).into(), BTreeMap::from([(SHADER_PATCH_LOOK_OPTION.to_string(), "off".to_string())]));
            }
            fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
            let battle = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, map, None);
            fs::read_to_string(crate::layout::family_dir(&battle, GameFamily::Swbf2).join(SHADER_PATCH_LOOK_FILE)).ok()
        };
        // The later of two mods wins, on the mod's own map and on the game's.
        assert_eq!(play(&["preset", "maps-and-look"], &[], "qq1").as_deref(), Some("maps-look"));
        assert_eq!(play(&["maps-and-look", "preset"], &[], "qq1").as_deref(), Some("preset-look"));
        assert_eq!(play(&["preset", "maps-and-look"], &[], "rr2").as_deref(), Some("maps-look"));
        // A look switched off leaves the other mod's, else none, even over the mod's own root.
        assert_eq!(play(&["preset", "maps-and-look"], &["maps-and-look"], "qq1").as_deref(), Some("preset-look"));
        assert_eq!(play(&["maps-and-look"], &["maps-and-look"], "qq1"), None);
        assert_eq!(play(&["maps-and-look", "preset"], &["preset"], "qq1").as_deref(), Some("maps-look"));

        // Online on a server without mods: a preset alone is the player's own look; the map mod is off.
        let online = |off: &[&str]| {
            play(&["maps-and-look", "preset"], off, "rr2");
            let battle = session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "rr2", &[], true, None);
            fs::read_to_string(crate::layout::family_dir(&battle, GameFamily::Swbf2).join(SHADER_PATCH_LOOK_FILE)).ok()
        };
        assert_eq!(online(&[]).as_deref(), Some("preset-look"));
        assert_eq!(online(&["preset"]), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn every_enabled_mod_composes_over_the_library_in_the_players_order_on_an_add_on_map() {
        let root = temp_dir("load-order");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // A replacement pack: an army and a HUD change.
        let mut side = invented_record("side-pack", GameFamily::Swbf2, vec![ModKind::Side, ModKind::Interface]);
        side.replaces = vec![
            ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() },
            ModReplacement { kind: ModKind::Interface, target: "ingame.lvl".into() },
        ];
        add_delta_mod(&mods_dir, &side, &[
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":150}}}"#),
            ("common/hud/presentation.json", r#"{"trees":{"1playerhud":"ingame/side/1.json"},"textures":{"side_tex":"common/side/t.png"}}"#),
        ]);
        // An add-on map pack, prepared as a root of its own: its map reads its own version of the
        // same army, and its manifests are whole (the library's entries and its own).
        let mut maps = invented_record("map-pack", GameFamily::Swbf2, vec![ModKind::Map]);
        maps.addon_dirs = vec!["addon/YY1".into()];
        maps.missions = vec![invented_mission("yy1", "cw", "con", "Yonder")];
        let own_root = add_root_mod(&mods_dir, &maps, &lib2, &[
            ("maps/yy1/map.json", r#"{"world":"yonder"}"#),
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":300}}}"#),
            ("common/hud/presentation.json", r#"{"trees":{"1playerhud":"ingame/base/1.json"},"textures":{"base_tex":"common/base/t.png","yy_tex":"common/yy/t.png"},"languages":{"english":"core/stock/english.json"}}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw","yy1":"yy1cw"},"missions":{"qq1c_con":"qq1cw","yy1c_con":"yy1cw"}}"#),
            ("audio/yy1cw/sound.json", r#"{"source":"yonder"}"#),
        ]);
        let battle = |order: &[&str], map: &str| {
            enable(&mods_dir, order, &[]);
            battle_content_root(&mods_dir, &library, GameFamily::Swbf2, map, None)
        };

        // Alone, the add-on map plays from the pack's own root, as before.
        assert_eq!(battle(&["map-pack"], "yy1"), own_root);

        // The pack after the side pack: its own army wins on its map, and both HUD changes stay.
        let c = family(battle(&["side-pack", "map-pack"], "yy1"));
        assert_eq!(text_of(&c, "sides/aaa/units.json"), r#"{"units":{"trooper":{"hp":300}}}"#, "the later mod's army wins");
        let pres = json(&c.join("common/hud/presentation.json"));
        assert_eq!(pres["trees"]["1playerhud"], "ingame/side/1.json", "an entry the later mod has as the library has it stays the earlier mod's");
        assert_eq!(
            (pres["textures"]["side_tex"].as_str(), pres["textures"]["yy_tex"].as_str(), pres["textures"]["base_tex"].as_str()),
            (Some("common/side/t.png"), Some("common/yy/t.png"), Some("common/base/t.png"))
        );
        assert_eq!(text_of(&c, "maps/yy1/map.json"), r#"{"world":"yonder"}"#);
        assert!(!c.join("maps/qq1").exists(), "other maps stay out");
        assert_eq!(text_of(&c, "audio/yy1cw/sound.json"), r#"{"source":"yonder"}"#);
        let index = json(&c.join("audio/index.json"));
        assert_eq!((index["maps"]["yy1"].as_str(), index["maps"]["qq1"].as_str()), (Some("yy1cw"), Some("qq1cw")));
        let load2 = json(&c.join("common/shell/load2.json"));
        assert_eq!((load2["languages"]["english"]["titles"]["yy1"].as_str(), load2["maps"]["qq1"]["backdrop"].as_str()), (Some("Yonder"), Some("qq1")));
        let listed = json(&c.join("missions.json"));
        let ids: Vec<&str> = listed["missions"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
        assert!(ids.contains(&"swbf2/yy1:cw:con") && ids.contains(&"swbf2/qq1:cw:con"), "{ids:?}");

        // The other order: the side pack's army wins on the add-on map too.
        let c = family(battle(&["map-pack", "side-pack"], "yy1"));
        assert_eq!(text_of(&c, "sides/aaa/units.json"), r#"{"units":{"trooper":{"hp":150}}}"#);
        let pres = json(&c.join("common/hud/presentation.json"));
        assert_eq!(pres["trees"]["1playerhud"], "ingame/side/1.json");
        assert!(pres["textures"].get("yy_tex").is_some() && pres["textures"].get("side_tex").is_some());
        assert_eq!(text_of(&c, "maps/yy1/map.json"), r#"{"world":"yonder"}"#);

        // A stock map: what the add-on pack has for its own missions is not read there.
        let c = family(battle(&["side-pack", "map-pack"], "qq1"));
        assert_eq!(text_of(&c, "sides/aaa/units.json"), r#"{"units":{"trooper":{"hp":150}}}"#);
        assert!(json(&c.join("common/hud/presentation.json"))["textures"].get("yy_tex").is_none());
        assert!(!c.join("maps/yy1").exists());

        assert_eq!(text_of(&lib2, "sides/aaa/units.json"), r#"{"units":{"trooper":{"hp":100}}}"#, "the library is never written");
        assert_eq!(text_of(&lib2, "common/hud/presentation.json"), STOCK_PRESENTATION);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mods_options_apply_on_its_own_add_on_maps_and_its_record_is_measured_against_the_library() {
        use crate::mods_changes::ModChanges;
        let root = temp_dir("hybrid-options");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // A package that both replaces the game's HUD and adds a map, with "Original" HUD as an option.
        let mut hybrid = invented_record("hybrid", GameFamily::Swbf2, vec![ModKind::Map, ModKind::Interface]);
        hybrid.addon_dirs = vec!["addon/HH1".into()];
        hybrid.missions = vec![invented_mission("hh1", "cw", "con", "Hollow")];
        hybrid.replaces = vec![ModReplacement { kind: ModKind::Interface, target: "ingame.lvl".into() }];
        hybrid.options = vec![option_group("hud", "mod", vec![
            option_choice("mod", &[], Vec::new()),
            option_choice("original", &["common/hud/"], Vec::new()),
        ])];
        add_root_mod(&mods_dir, &hybrid, &lib2, &[
            ("maps/hh1/map.json", r#"{"world":"hollow"}"#),
            ("common/hud/presentation.json", r#"{"trees":{"1playerhud":"ingame/hh/1.json"},"textures":{"base_tex":"common/base/t.png","hh_tex":"common/hh/t.png"},"languages":{"english":"core/stock/english.json"}}"#),
            ("common/hud/ingame/hh/1.json", "HH_HUD"),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw","hh1":"hh1cw"},"missions":{"qq1c_con":"qq1cw","hh1c_con":"hh1cw"}}"#),
            ("audio/hh1cw/sound.json", r#"{"source":"hollow"}"#),
        ]);
        let battle = |choices: &[(&str, &str, &str)], map: &str| {
            enable(&mods_dir, &["hybrid"], choices);
            family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, map, None))
        };

        let c = battle(&[], "hh1");
        assert_eq!(json(&c.join("common/hud/presentation.json"))["trees"]["1playerhud"], "ingame/hh/1.json", "its HUD by default");
        assert!(ModChanges::read(&c).file("common/hud/presentation.json"));

        // "Original" HUD on its own map: the library's, and the record says so.
        let c = battle(&[("hybrid", "hud", "original")], "hh1");
        let pres = json(&c.join("common/hud/presentation.json"));
        assert_eq!(pres["trees"]["1playerhud"], "ingame/base/1.json", "the library's HUD on the mod's own map");
        assert!(pres["textures"].get("hh_tex").is_none());
        assert!(!c.join("common/hud/ingame/hh/1.json").exists());
        assert_eq!(text_of(&c, "maps/hh1/map.json"), r#"{"world":"hollow"}"#, "its map still plays");
        assert_eq!(text_of(&c, "audio/hh1cw/sound.json"), r#"{"source":"hollow"}"#);
        let changes = ModChanges::read(&c);
        assert!(!changes.under("common/hud"), "the HUD is the library's: nothing for the Enhanced looks to step aside from");
        assert!(changes.file("maps/hh1/map.json"));

        // And on a stock map, as before.
        let c = battle(&[("hybrid", "hud", "original")], "qq1");
        assert_eq!(json(&c.join("common/hud/presentation.json"))["trees"]["1playerhud"], "ingame/base/1.json");
        let c = battle(&[], "qq1");
        assert_eq!(json(&c.join("common/hud/presentation.json"))["trees"]["1playerhud"], "ingame/hh/1.json");
        assert!(!c.join("maps/hh1").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn of_two_mods_offering_the_same_map_the_later_ones_map_plays_whole() {
        let root = temp_dir("same-map");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // An earlier package that replaces an army and also offers a map "zz1"; a later map pack with its own "zz1".
        let mut first = invented_record("first-pack", GameFamily::Swbf2, vec![ModKind::Map, ModKind::Side]);
        first.addon_dirs = vec!["addon/ZZA".into()];
        first.missions = vec![invented_mission("zz1", "cw", "con", "First")];
        first.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        add_root_mod(&mods_dir, &first, &lib2, &[
            ("maps/zz1/map.json", r#"{"world":"first"}"#),
            ("maps/zz1/props.json", "FIRST_ONLY"),
            ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":150}}}"#),
        ]);
        let mut later = invented_record("later-pack", GameFamily::Swbf2, vec![ModKind::Map]);
        later.addon_dirs = vec!["addon/ZZB".into()];
        later.missions = vec![invented_mission("zz1", "cw", "con", "Later")];
        add_root_mod(&mods_dir, &later, &lib2, &[("maps/zz1/map.json", r#"{"world":"later"}"#)]);

        enable(&mods_dir, &["first-pack", "later-pack"], &[]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "zz1", None));
        assert_eq!(text_of(&c, "maps/zz1/map.json"), r#"{"world":"later"}"#, "the later mod's map");
        assert!(!c.join("maps/zz1/props.json").exists(), "nothing of the earlier mod's own map under it");
        assert_eq!(text_of(&c, "sides/aaa/units.json"), r#"{"units":{"trooper":{"hp":150}}}"#, "the earlier mod's army still applies");
        assert_eq!(json(&c.join("common/shell/load2.json"))["languages"]["english"]["titles"]["zz1"], "Later");

        enable(&mods_dir, &["later-pack", "first-pack"], &[]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "zz1", None));
        assert_eq!(text_of(&c, "maps/zz1/map.json"), r#"{"world":"first"}"#);
        assert_eq!(text_of(&c, "maps/zz1/props.json"), "FIRST_ONLY");
        assert_eq!(json(&c.join("common/shell/load2.json"))["languages"]["english"]["titles"]["zz1"], "First");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mods_adding_missions_to_a_stock_map_each_bring_theirs_in_load_order() {
        let root = temp_dir("stock-map-eras");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // A map's manifest as the tools write it: the world, read from the map's files, and the
        // missions of the run (tools/extract_swbf2.py); a mod's run holds only its own missions,
        // and the stamp of the vehicles list it prepared. The play reads the spawn paths in order.
        let map_json = |missions: serde_json::Value, sun: &str, rock: &str, pack: &str| {
            serde_json::json!({
                "family": "swbf2", "name": "qq1", "world": "base", "lighting": {"sun": sun},
                "bounds": {"min": [-10.0, 0.0, -10.0], "max": [10.0, 5.0, 10.0]},
                "textures": {"rock": rock, "sand": "textures/sand.png"}, "spawns": "SPAWNS",
                "layers": {"qq1_con": {"geom": "con.bin"}}, "layerIndex": {"0001": "qq1_con"},
                "classes": {"stock_prop": {"base": "prop"}}, "missions": missions, "vehiclePackSha256": pack,
            })
            .to_string()
            .replace(r#""SPAWNS""#, r#"{"zz_path":[1.5],"aa_path":[2]}"#)
        };
        let mission = |bank: &str| serde_json::json!({"layers": ["qq1_con"], "sides": {"aaa": ["trooper"]}, "sound": [bank]});
        let stock_missions = serde_json::json!({"qq1c_con": mission("qq1cw"), "qq1g_con": mission("qq1gcw")});
        let sound = |names: &str, objects: &str, music: &str| {
            format!(r#"{{"samples":{{"s1":{{"size":1}}}},"streams":["cw_music"],"names":{{{names}}},"objects":[{objects}],"mission":{{"music":"{music}"}}}}"#)
        };
        let lib_enhanced = r#"{"version":1,"samples":{"s1":{"file":"samples/s1.flac","fallback":false}},"streams":{}}"#;
        put(&lib2, &[
            ("maps/qq1/map.json", &map_json(stock_missions.clone(), "stock", "textures/rock.png", "LIB")),
            ("maps/qq1/classes.json", r#"{"entc":{"aaa_trooper":{"hp":1},"bbb_trooper":{"hp":2}},"wpnc":{"aaa_rifle":{},"bbb_rifle":{}}}"#),
            ("maps/qq1/vehicles/vehicles.json", r#"{"family":"swbf2","version":1,"classes":{"aaa_tank":{"m":1},"bbb_tank":{"m":2}},"models":{}}"#),
            ("maps/qq1/hud/catalog.json", r#"{"textures":{"aaa_icon":"a.png","bbb_icon":"b.png"},"meshes":{},"bounds":{}}"#),
            ("audio/qq1cw/sound.json", &sound(r#""0x1":"stock""#, r#"{"Name":"o1"},{"Name":"o2"}"#, "stock")),
            ("audio/qq1cw/bank.bin", "LIB_BANK"),
            ("maps/qq1/geom.bin", "LIB_GEOM"),
            ("audio/enhanced/qq1cw/manifest.json", lib_enhanced),
            ("audio/enhanced/qq1cw/samples/s1.flac", "LIB_S1"),
        ]);
        // Two packs each adding an era to the library's map "qq1", prepared as the tools prepare one:
        // the map's manifest with the world and their own mission, the map's classes, vehicles and
        // picture catalog of their missions only, the bank's index made for their missions (its
        // samples the library's), their mission's sound settings, effects and scripts.
        let era = |id: &str, era: &str, name: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Map]);
            record.addon_dirs = vec![format!("addon/{id}")];
            record.missions = vec![invented_mission("qq1", era, "con", "Quarry")];
            let script = record.missions[0].script.clone();
            let own = [
                ("maps/qq1/map.json".to_string(), map_json(serde_json::Value::Object([(script.clone(), mission("qq1cw"))].into_iter().collect()), "stock", "textures/rock.png", id)),
                ("maps/qq1/classes.json".to_string(), r#"{"entc":{"aaa_trooper":{"hp":1}},"wpnc":{"aaa_rifle":{}}}"#.to_string()),
                ("maps/qq1/vehicles/vehicles.json".to_string(), r#"{"family":"swbf2","version":1,"classes":{"aaa_tank":{"m":1}},"models":{}}"#.to_string()),
                ("maps/qq1/hud/catalog.json".to_string(), r#"{"textures":{"aaa_icon":"a.png"},"meshes":{},"bounds":{}}"#.to_string()),
                // Delta preparation keeps the identical sample payload with a changed index.
                ("audio/qq1cw/bank.bin".to_string(), "LIB_BANK".to_string()),
                ("audio/qq1cw/sound.json".to_string(), sound(&format!(r#""0x1":"stock","{name}":"{id}""#), r#"{"Name":"o1"}"#, id)),
                ("audio/index.json".to_string(), format!(r#"{{"maps":{{"qq1":"qq1cw"}},"missions":{{"{script}":"qq1cw"}}}}"#)),
                (format!("audio/qq1cw/{script}.json"), format!(r#"{{"music":"{id}"}}"#)),
                (format!("maps/qq1/effects/{script}/effects.json"), format!(r#"{{"effects":{{"{id}":1}}}}"#)),
                (format!("maps/qq1/scripts/{era}-con.json"), format!(r#"{{"entry":"{script}"}}"#)),
                // The library's world file, which the tools keep with the map's manifest.
                ("maps/qq1/geom.bin".to_string(), "LIB_GEOM".to_string()),
            ];
            let own: Vec<(&str, &str)> = own.iter().map(|(rel, body)| (rel.as_str(), body.as_str())).collect();
            add_root_mod(&mods_dir, &record, &lib2, &own);
            script
        };
        let first = era("first-eras", "xa", "0xa");
        let second = era("second-eras", "ya", "0xb");
        // A mod that makes the map over (its world's light, one picture and its geometry) and keeps
        // its missions.
        let mut reworld = invented_record("reworld", GameFamily::Swbf2, vec![ModKind::Map]);
        reworld.replaces = vec![ModReplacement { kind: ModKind::Map, target: "qq1/qq1.lvl".into() }];
        add_root_mod(&mods_dir, &reworld, &lib2, &[
            ("maps/qq1/map.json", &map_json(stock_missions.clone(), "madeover", "textures/rock_hd.png", "madeover-pack")),
            ("maps/qq1/textures/rock_hd.png", "HD"),
            ("maps/qq1/geom.bin", "MADEOVER_GEOM"),
        ]);

        let orders: [&[&str]; 5] = [
            &["first-eras"],
            &["first-eras", "second-eras"],
            &["second-eras", "first-eras"],
            &["reworld", "first-eras"],
            &["first-eras", "reworld"],
        ];
        for order in orders {
            enable(&mods_dir, order, &[]);
            let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
            let map = json(&c.join("maps/qq1/map.json"));
            let mut wanted = vec!["qq1c_con", "qq1g_con"];
            for (id, script) in [("first-eras", first.as_str()), ("second-eras", second.as_str())] {
                if order.contains(&id) {
                    wanted.push(script);
                    assert_eq!(text_of(&c, &format!("audio/qq1cw/{script}.json")), format!(r#"{{"music":"{id}"}}"#), "{order:?}");
                    assert!(c.join(format!("maps/qq1/effects/{script}/effects.json")).is_file(), "{order:?}");
                }
            }
            let mut found: Vec<&str> = map["missions"].as_object().unwrap().keys().map(String::as_str).collect();
            found.sort_unstable();
            wanted.sort_unstable();
            assert_eq!(found, wanted, "every mission of the map plays, {order:?}");
            for script in &wanted {
                let parsed = crate::json::parse(&text_of(&c, "maps/qq1/map.json")).unwrap();
                let picked = crate::map::pick_swbf2_mission_strict(&parsed, "maps/qq1/map.json", Some(*script), None);
                assert_eq!(picked, Ok(Some(script.to_string())), "{order:?}");
            }
            let madeover = order.contains(&"reworld");
            assert_eq!(map["lighting"]["sun"], if madeover { "madeover" } else { "stock" }, "the world of the mod that changed it, {order:?}");
            assert_eq!(map["textures"]["rock"], if madeover { "textures/rock_hd.png" } else { "textures/rock.png" }, "{order:?}");
            assert_eq!(map["textures"]["sand"], "textures/sand.png", "{order:?}");
            assert_eq!(text_of(&c, "maps/qq1/geom.bin"), if madeover { "MADEOVER_GEOM" } else { "LIB_GEOM" }, "the world's files with it, {order:?}");
            assert_eq!(map["vehiclePackSha256"], if madeover { "madeover-pack" } else { "LIB" }, "the stamp of the made-over map's vehicles list, else the library's, {order:?}");
            let ordered = crate::json::parse(&text_of(&c, "maps/qq1/map.json")).unwrap();
            let spawns: Vec<&str> = ordered.get("spawns").and_then(crate::value::Value::as_object).unwrap().keys().collect();
            assert_eq!(spawns, ["zz_path", "aa_path"], "the spawn paths in the library's order, {order:?}");
            // The map's classes, vehicles and pictures of the other missions stay.
            assert!(json(&c.join("maps/qq1/classes.json"))["entc"]["bbb_trooper"].is_object(), "{order:?}");
            assert!(json(&c.join("maps/qq1/vehicles/vehicles.json"))["classes"]["bbb_tank"].is_object(), "{order:?}");
            assert_eq!(json(&c.join("maps/qq1/hud/catalog.json"))["textures"]["bbb_icon"], "b.png", "{order:?}");
            // The bank's samples and their Enhanced version stay the library's; its index keeps every
            // object and gains the names the packs' missions use.
            let bank = json(&c.join("audio/qq1cw/sound.json"));
            assert_eq!(bank["objects"], serde_json::json!([{"Name": "o1"}, {"Name": "o2"}]), "{order:?}");
            assert_eq!(bank["names"]["0xa"].as_str(), order.contains(&"first-eras").then_some("first-eras"), "{order:?}");
            let enhanced = json(&c.join("audio/enhanced/qq1cw/manifest.json"));
            let file = enhanced["samples"]["s1"]["file"].as_str().unwrap_or_default().to_string();
            assert_eq!(text_of(&c.join("audio/enhanced/qq1cw"), &file), "LIB_S1", "{order:?}");
            let missions = json(&c.join("missions.json"));
            let ids: Vec<&str> = missions["missions"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
            assert!(ids.contains(&"swbf2/qq1:cw:con"), "{ids:?}, {order:?}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_added_vehicle_keeps_its_own_models_when_a_replacement_world_omits_them() {
        use crate::vehicle_pack::Swbf2VehiclePack;

        let root = temp_dir("era-vehicle");
        let mods = root.join("mods");
        let library = root.join("library");
        let lib = family(library.clone());
        invented_library(&lib);
        let path = "maps/qq1/vehicles/vehicles.json";
        let models = serde_json::json!({"hull": {}, "frame": {}, "pod": {"skeleton":[{"name":"joint"}]},
            "unused": {}, "shared": {}, "remote": {}});
        let stock = serde_json::json!({"version":1, "models":models, "classes":{"old":{"model":"unused"}}});
        put(&lib, &[(path, &stock.to_string())]);

        let mut world = invented_record("world", GameFamily::Swbf2, vec![ModKind::Map]);
        world.replaces.push(ModReplacement { kind: ModKind::Map, target: "qq1/qq1.lvl".into() });
        add_delta_mod(&mods, &world, &[
            ("maps/qq1/map.json", r#"{"world":"new"}"#),
            (path, r#"{"version":1,"models":{"shared":{"skeleton":[{"name":"new"}]},"pod":{"skeleton":[],"meshes":[],"nodes":{},"primitives":[]}},"classes":{}}"#),
        ]);
        let mut addon = invented_record("era", GameFamily::Swbf2, vec![ModKind::Map]);
        addon.addon_dirs.push("addon/era".into());
        addon.missions.push(invented_mission("qq1", "xa", "con", "Quarry"));
        let added = serde_json::json!({"version":1, "models":models, "classes":{
            "carrier":{"model":"hull", "collisionModel":"frame", "points":[{"model":"pod","joint":0}]},
            "cart":{"model":"shared"},
            "com_weap_inf_remotedroid_ord":{"model":"Remote","collisionModel":"REMOTE"}
        }});
        add_root_mod(&mods, &addon, &lib, &[(path, &added.to_string())]);
        let read = |order: &[&str]| {
            enable(&mods, order, &[]);
            let dir = family(battle_content_root(&mods, &library, GameFamily::Swbf2, "qq1", None));
            Swbf2VehiclePack::from_value(&crate::json::parse(&text_of(&dir, path)).unwrap(), path)
        };
        let single = read(&["era"]).unwrap();
        assert!(single.classes.contains_key("carrier") && single.classes.contains_key("old"));
        for order in [["world", "era"], ["era", "world"]] {
            let pack = read(&order).unwrap();
            assert_eq!(pack.classes["carrier"].model.as_deref(), Some("hull"));
            assert_eq!(pack.models["shared"].skeleton[0].name, "new");
            assert_eq!(pack.models["pod"].skeleton[0].name, "joint");
            assert!(pack.models.contains_key("remote"));
            assert!(!pack.models.contains_key("unused"));
        }
        // One add-on can ship both the world and the extra missions. This
        // exercises a pack that is laid whole, without a library merge.
        let mut ner = world.clone();
        ner.id = "single".into();
        ner.addon_dirs.push("addon/ner".into());
        ner.missions.clone_from(&addon.missions);
        add_delta_mod(&mods, &ner, &[
            ("maps/qq1/map.json", r#"{"world":"complete"}"#),
            (path, &added.to_string()),
        ]);
        let only = read(&["single"]).unwrap();
        assert!(only.classes.contains_key("com_weap_inf_remotedroid_ord"));
        assert!(!only.classes.contains_key("old"));
        // Older world records may omit one or both tables when they had no vehicles.
        let mut empty = world.clone();
        empty.id = "empty".into();
        add_delta_mod(&mods, &empty, &[
            ("maps/qq1/map.json", r#"{"world":"empty"}"#),
            (path, r#"{"version":1}"#),
        ]);
        let filled = read(&["empty", "era"]).unwrap();
        assert_eq!(filled.models["pod"].skeleton[0].name, "joint");
        assert!(!filled.models.contains_key("unused"));
        // Only the library has this model. An incomplete add-on must still fail validation.
        let mut broken = addon.clone();
        broken.id = "broken".into();
        add_root_mod(&mods, &broken, &lib, &[(path,
            r#"{"version":1,"models":{},"classes":{"cart":{"model":"unused"}}}"#)]);
        assert!(read(&["world", "broken"]).unwrap_err().contains("cart: unknown vehicle model"));
        assert_eq!(json(&lib.join(path)), stock);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_mod_making_a_stock_map_over_plays_its_own_manifests_with_the_missions_others_add() {
        let root = temp_dir("stock-map-madeover");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // The library's map as the tools write it: its world (a light map, the space AI's planning,
        // its sky), the textures, world layers and classes of its missions, and the missions; the
        // map's lists of classes, vehicles and pictures; its world's files.
        const LIB_MAP: &str = r#"{"family":"swbf2","name":"qq1","world":"base","lighting":{"sun":"stock"},"lumi":"lumi.bin","sky":"stock_sky","planningGroups":{"g1":[1]},"textures":{"rock":"textures/rock.png","sand":"textures/sand.png"},"spawns":{"zz_path":[1.5],"aa_path":[2]},"layers":{"qq1_con":{"geom":"con.bin"},"qq1_ctf":{"geom":"ctf.bin"}},"layerIndex":{"0001":"qq1_con","0002":"qq1_ctf"},"classes":{"stock_prop":{"base":"prop"},"stock_door":{"base":"door"}},"missions":{"qq1c_con":{"layers":["qq1_con"]},"qq1g_con":{"layers":["qq1_ctf"]}},"vehiclePackSha256":"LIB"}"#;
        const LIB_CLASSES: &str = r#"{"entc":{"aaa_trooper":{"hp":1},"bbb_trooper":{"hp":2}},"wpnc":{"aaa_rifle":{},"bbb_rifle":{}}}"#;
        const LIB_VEHICLES: &str = r#"{"family":"swbf2","version":1,"classes":{"aaa_tank":{"m":1},"bbb_tank":{"m":2}},"models":{"tank_a":"a.msh","tank_b":"b.msh"}}"#;
        const LIB_CATALOG: &str = r#"{"textures":{"aaa_icon":"a.png","bbb_icon":"b.png"},"meshes":{},"bounds":{"b1":[1],"b2":[2]}}"#;
        put(&lib2, &[
            ("maps/qq1/map.json", LIB_MAP),
            ("maps/qq1/classes.json", LIB_CLASSES),
            ("maps/qq1/vehicles/vehicles.json", LIB_VEHICLES),
            ("maps/qq1/hud/catalog.json", LIB_CATALOG),
            ("maps/qq1/geom.bin", "LIB_GEOM"),
            ("maps/qq1/lumi.bin", "LIB_LUMI"),
            ("maps/qq1/props.bin", "LIB_PROPS"),
            ("maps/qq1/textures/rock.png", "LIB_ROCK"),
        ]);
        let manifests = ["maps/qq1/map.json", "maps/qq1/classes.json", "maps/qq1/vehicles/vehicles.json", "maps/qq1/hud/catalog.json"];
        // A mod making the map over, prepared from a world of its own: no light map and no planning,
        // its sky, its order of keys and entries, a world layer, a class and pictures of the
        // library's left out, a mission of its own among the library's, and its lists.
        const MADEOVER: [&str; 4] = [
            r#"{"family":"swbf2","name":"qq1","spawns":{"zz_path":[1.5],"aa_path":[2]},"world":"madeover","lighting":{"sun":"madeover"},"sky":"madeover_sky","textures":{"sand":"textures/sand.png","rock":"textures/rock_hd.png"},"layers":{"qq1_con":{"geom":"con_hd.bin"}},"layerIndex":{"0001":"qq1_con"},"classes":{"stock_prop":{"base":"prop"}},"missions":{"qq1c_con":{"layers":["qq1_con"]},"qq1r_con":{"layers":["qq1_con"]},"qq1g_con":{"layers":["qq1_con"]}},"vehiclePackSha256":"madeover"}"#,
            r#"{"wpnc":{"bbb_rifle":{},"aaa_rifle":{}},"entc":{"bbb_trooper":{"hp":3}}}"#,
            r#"{"family":"swbf2","version":1,"classes":{"bbb_tank":{"m":2}},"models":{"tank_b":"b.msh"}}"#,
            r#"{"bounds":{"b2":[2],"b1":[1]},"textures":{"bbb_icon":"b.png"},"meshes":{}}"#,
        ];
        let mut made_over = invented_record("made-over", GameFamily::Swbf2, vec![ModKind::Map]);
        made_over.replaces = vec![ModReplacement { kind: ModKind::Map, target: "qq1/qq1.lvl".into() }];
        made_over.missions = vec![invented_mission("qq1", "ra", "con", "Quarry")];
        let mut own: Vec<(&str, &str)> = manifests.iter().copied().zip(MADEOVER).collect();
        own.extend([("maps/qq1/geom.bin", "MADEOVER_GEOM"), ("maps/qq1/textures/rock_hd.png", "HD"),
            ("maps/qq1/scripts/gcw-con.json", "MADEOVER")]);
        add_root_mod(&mods_dir, &made_over, &lib2, &own);
        // An earlier mod making the map over too: another sky, world files of its own.
        let older_map = LIB_MAP.replace("stock_sky", "older_sky");
        let mut older = invented_record("older-made-over", GameFamily::Swbf2, vec![ModKind::Map]);
        older.replaces = made_over.replaces.clone();
        add_root_mod(&mods_dir, &older, &lib2, &[
            ("maps/qq1/map.json", &older_map),
            ("maps/qq1/geom.bin", "OLDER_GEOM"),
            ("maps/qq1/props.bin", "OLDER_PROPS"),
            ("maps/qq1/older_only.bin", "OLDER_ONLY"),
            ("maps/qq1/textures/rock.png", "OLDER_ROCK"),
        ]);
        // A pack adding an era to the map, prepared over the library's world as the tools prepare
        // one: the library's world keys and files, its mission with a world layer, a class and a
        // picture of its own, and the library's entries its mission uses too.
        const ERA: [&str; 4] = [
            r#"{"family":"swbf2","name":"qq1","world":"base","lighting":{"sun":"stock"},"lumi":"lumi.bin","sky":"stock_sky","planningGroups":{"g1":[1]},"textures":{"rock":"textures/rock.png","sand":"textures/sand.png","era_tex":"textures/era.png"},"spawns":{"zz_path":[1.5],"aa_path":[2]},"layers":{"qq1_con":{"geom":"con.bin"},"qq1_era":{"geom":"era.bin"}},"layerIndex":{"0001":"qq1_con","0003":"qq1_era"},"classes":{"stock_prop":{"base":"prop"},"stock_door":{"base":"door"},"era_prop":{"base":"prop"}},"missions":{"qq1x_con":{"layers":["qq1_con","qq1_era"]}},"unresolvedParents":[{"class":"era_prop"}],"vehiclePackSha256":"eras"}"#,
            r#"{"entc":{"aaa_trooper":{"hp":1},"era_trooper":{"hp":5}},"wpnc":{"aaa_rifle":{}}}"#,
            r#"{"family":"swbf2","version":1,"classes":{"aaa_tank":{"m":1},"era_tank":{"m":5}},"models":{"tank_a":"a.msh","tank_e":"e.msh"}}"#,
            r#"{"textures":{"aaa_icon":"a.png","era_icon":"e.png"},"meshes":{},"bounds":{"b1":[1]}}"#,
        ];
        let mut eras = invented_record("eras", GameFamily::Swbf2, vec![ModKind::Map]);
        eras.addon_dirs = vec!["addon/eras".into()];
        eras.missions = vec![invented_mission("qq1", "xa", "con", "Quarry")];
        let mut own: Vec<(&str, &str)> = manifests.iter().copied().zip(ERA).collect();
        own.extend([
            ("maps/qq1/geom.bin", "LIB_GEOM"),
            ("maps/qq1/lumi.bin", "LIB_LUMI"),
            ("maps/qq1/scripts/xa-con.json", r#"{"entry":"qq1x_con"}"#),
        ]);
        add_root_mod(&mods_dir, &eras, &lib2, &own);
        // The made-over map's manifests with what the era alone brings after its entries.
        const WITH_ERA: [&str; 4] = [
            r#"{"family":"swbf2","name":"qq1","spawns":{"zz_path":[1.5],"aa_path":[2]},"world":"madeover","lighting":{"sun":"madeover"},"sky":"madeover_sky","textures":{"sand":"textures/sand.png","rock":"textures/rock_hd.png","era_tex":"textures/era.png"},"layers":{"qq1_con":{"geom":"con_hd.bin"},"qq1_era":{"geom":"era.bin"}},"layerIndex":{"0001":"qq1_con","0003":"qq1_era"},"classes":{"stock_prop":{"base":"prop"},"era_prop":{"base":"prop"}},"missions":{"qq1c_con":{"layers":["qq1_con"]},"qq1r_con":{"layers":["qq1_con"]},"qq1g_con":{"layers":["qq1_con"]},"qq1x_con":{"layers":["qq1_con","qq1_era"]}},"vehiclePackSha256":"madeover"}"#,
            r#"{"wpnc":{"bbb_rifle":{},"aaa_rifle":{}},"entc":{"bbb_trooper":{"hp":3},"era_trooper":{"hp":5}}}"#,
            r#"{"family":"swbf2","version":1,"classes":{"bbb_tank":{"m":2},"era_tank":{"m":5}},"models":{"tank_b":"b.msh","tank_e":"e.msh"}}"#,
            r#"{"bounds":{"b2":[2],"b1":[1]},"textures":{"bbb_icon":"b.png","era_icon":"e.png"},"meshes":{}}"#,
        ];
        let compose = |order: &[&str]| {
            enable(&mods_dir, order, &[]);
            family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None))
        };
        let ordered = |text: &str| crate::json::write(&crate::json::parse(text).unwrap());

        // Alone, the made-over map plays its manifests as they are: nothing of the library's it left out.
        let c = compose(&["made-over"]);
        for (rel, want) in manifests.iter().zip(MADEOVER) {
            assert_eq!(text_of(&c, rel), want, "{rel}");
        }
        assert_eq!(text_of(&c, "maps/qq1/geom.bin"), "MADEOVER_GEOM");

        // The pack adding an era, before or after it (or between two mods making the map over),
        // adds its mission and what it alone brings; the library's entries the made-over map left
        // out stay out.
        let with_era: [&[&str]; 3] = [&["made-over", "eras"], &["eras", "made-over"], &["older-made-over", "eras", "made-over"]];
        for order in with_era {
            let c = compose(order);
            for (rel, want) in manifests.iter().zip(WITH_ERA) {
                assert_eq!(ordered(&text_of(&c, rel)), ordered(want), "{rel}, {order:?}");
            }
            assert_eq!(text_of(&c, "maps/qq1/geom.bin"), "MADEOVER_GEOM", "{order:?}");
            assert_eq!(text_of(&c, "maps/qq1/scripts/xa-con.json"), r#"{"entry":"qq1x_con"}"#, "{order:?}");
            assert!(!c.join("maps/qq1/older_only.bin").exists(), "{order:?}");
            let parsed = crate::json::parse(&text_of(&c, "maps/qq1/map.json")).unwrap();
            for script in ["qq1c_con", "qq1r_con", "qq1g_con", "qq1x_con"] {
                let picked = crate::map::pick_swbf2_mission_strict(&parsed, "maps/qq1/map.json", Some(script), None);
                assert_eq!(picked, Ok(Some(script.to_string())), "{order:?}");
            }
            let missions = json(&c.join("missions.json"));
            let ids: Vec<&str> = missions["missions"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
            for id in ["swbf2/qq1:cw:con", "swbf2/qq1:ra:con", "swbf2/qq1:xa:con"] {
                assert!(ids.contains(&id), "{id}: {ids:?}, {order:?}");
            }
        }

        // Of a battle of the game's that both change, the later mod's record and its script go together.
        let mut remake = invented_record("remake", GameFamily::Swbf2, vec![ModKind::Map]);
        remake.addon_dirs = vec!["addon/remake".into()];
        remake.missions = vec![invented_mission("qq1", "gcw", "con", "Quarry")];
        let remade = LIB_MAP.replace(r#""qq1g_con":{"layers":["qq1_ctf"]}"#, r#""qq1g_con":{"layers":[]}"#);
        add_root_mod(&mods_dir, &remake, &lib2, &[("maps/qq1/map.json", &remade), ("maps/qq1/scripts/gcw-con.json", "REMAKE")]);
        for (order, script, layers) in [
            (["remake", "made-over"], "MADEOVER", serde_json::json!(["qq1_con"])),
            (["made-over", "remake"], "REMAKE", serde_json::json!([])),
        ] {
            let c = compose(&order);
            assert_eq!(text_of(&c, "maps/qq1/scripts/gcw-con.json"), script, "{order:?}");
            assert_eq!(json(&c.join("maps/qq1/map.json"))["missions"]["qq1g_con"]["layers"], layers, "{order:?}");
        }

        // Of two mods making the map over, the later one's world plays whole: nothing of the
        // earlier one's files of the map.
        let c = compose(&["older-made-over", "made-over"]);
        for (rel, want) in manifests.iter().zip(MADEOVER) {
            assert_eq!(text_of(&c, rel), want, "{rel}");
        }
        assert_eq!(text_of(&c, "maps/qq1/props.bin"), "LIB_PROPS");
        assert_eq!(text_of(&c, "maps/qq1/textures/rock.png"), "LIB_ROCK");
        assert!(!c.join("maps/qq1/older_only.bin").exists());
        let c = compose(&["made-over", "older-made-over"]);
        for (rel, want) in manifests.iter().zip([older_map.as_str(), LIB_CLASSES, LIB_VEHICLES, LIB_CATALOG]) {
            assert_eq!(text_of(&c, rel), want, "{rel}");
        }
        assert_eq!(text_of(&c, "maps/qq1/geom.bin"), "OLDER_GEOM");
        assert_eq!(text_of(&c, "maps/qq1/props.bin"), "OLDER_PROPS");
        assert_eq!(text_of(&c, "maps/qq1/older_only.bin"), "OLDER_ONLY");
        assert_eq!(text_of(&c, "maps/qq1/textures/rock.png"), "OLDER_ROCK");
        assert!(!c.join("maps/qq1/textures/rock_hd.png").exists());

        // Without a mod making the map over, the pack's entries go over the library's as before.
        let c = compose(&["eras"]);
        let map = json(&c.join("maps/qq1/map.json"));
        assert_eq!(map["lumi"], "lumi.bin");
        assert!(map["planningGroups"]["g1"].is_array());
        assert!(map["classes"]["stock_door"].is_object());
        assert_eq!(map["vehiclePackSha256"], "LIB");
        let mut found: Vec<&str> = map["missions"].as_object().unwrap().keys().map(String::as_str).collect();
        found.sort_unstable();
        assert_eq!(found, ["qq1c_con", "qq1g_con", "qq1x_con"]);
        let classes = json(&c.join("maps/qq1/classes.json"));
        assert!(classes["entc"]["bbb_trooper"].is_object() && classes["entc"]["era_trooper"].is_object());
        assert_eq!(text_of(&c, "maps/qq1/geom.bin"), "LIB_GEOM");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn each_mission_of_a_remade_map_plays_on_the_world_its_script_reads() {
        let root = temp_dir("own-worlds");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let map = |sun: &str, missions: &[&str]| {
            let missions: serde_json::Map<String, serde_json::Value> = missions.iter().map(|m| (m.to_string(), serde_json::json!({"sun": sun}))).collect();
            serde_json::json!({"family": "swbf2", "name": "qq1", "lighting": {"sun": sun}, "layers": {}, "missions": missions}).to_string()
        };
        let stock = map("stock", &["qq1c_con", "qq1g_con"]);
        put(&lib2, &[
            ("maps/qq1/map.json", &stock),
            ("domes/qq1/colors.json", "stock"),
            ("maps/qq1/geom.bin", "STOCK"),
            ("maps/qq1/scripts/cw-con.json", "STOCK"),
            ("sides/aaa/weapons.json", "STOCK"),
            ("audio/qq1cw/sound.json", r#"{"names":{"0x1":"stock"}}"#),
            ("audio/qq1cw/bank.bin", "BANK"),
        ]);
        let add = |id: &str, era: &str, world: &str, replaces: &[(ModKind, &str)], game_missions: &[&str], more: &[(&str, &str)]| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Map]);
            if !era.is_empty() {
                record.addon_dirs = vec![format!("addon/{id}")];
                record.missions = vec![invented_mission("qq1", era, "con", "Quarry")];
            }
            record.replaces = replaces.iter().map(|(kind, target)| ModReplacement { kind: *kind, target: (*target).into() }).collect();
            let mut missions = game_missions.to_vec();
            missions.extend(record.missions.iter().map(|m| m.script.as_str()));
            let map = map(world, &missions);
            let mut own = vec![("maps/qq1/map.json", map.as_str()), ("maps/qq1/geom.bin", world)];
            // A remake prepared before sky colours existed has no pack of its own.
            if world != "remake" {
                own.push(("domes/qq1/colors.json", world));
            }
            own.extend(more);
            add_root_mod(&mods_dir, &record, &lib2, &own);
            record
        };
        // Two add-ons with a world of their own, one of which also changes an army and brings the
        // map's bank indexed for its own mission; one adding a mission to the game's world; one
        // remaking a battle of the game's on its own world; one replacing the game's world.
        let first = add("first", "xa", "first", &[], &[], &[]);
        let second = add("second", "ya", "second", &[(ModKind::Side, "side/aaa.lvl"), (ModKind::Sound, "sound/qq.lvl")], &[], &[
            ("sides/aaa/weapons.json", "SECOND"), ("audio/qq1cw/sound.json", r#"{"names":{"0x2":"second"}}"#), ("audio/qq1cw/bank.bin", "BANK"),
        ]);
        let era = add("era", "za", "stock", &[], &[], &[("maps/qq1/geom.bin", "STOCK")]);
        let remake = add("remake", "gcw", "remake", &[], &[], &[]);
        let replaced = add("replaced", "", "replaced", &[(ModKind::Map, "qq1/qq1.lvl")], &["qq1c_con", "qq1g_con"], &[]);

        let read = |battle: &Path| {
            let battle = family(battle.to_path_buf());
            let map = json(&battle.join("maps/qq1/map.json"));
            (map["lighting"]["sun"].as_str().unwrap().to_string(), text_of(&battle, "maps/qq1/geom.bin"), map["missions"].clone())
        };
        // The mods in load order, then the era, script and world of each mission played.
        type Case<'a> = (&'a [&'a str], &'a [(&'a str, &'a str, &'a str)]);
        let cases: [Case<'_>; 11] = [
            (&["first"], &[("cw", "qq1c_con", "stock"), ("xa", "qq1x_con", "first")]),
            (&["first", "second"], &[("cw", "qq1c_con", "stock"), ("xa", "qq1x_con", "first"), ("ya", "qq1y_con", "second")]),
            (&["second", "first"], &[("cw", "qq1c_con", "stock"), ("xa", "qq1x_con", "first"), ("ya", "qq1y_con", "second")]),
            (&["first", "era"], &[("cw", "qq1c_con", "stock"), ("za", "qq1z_con", "stock"), ("xa", "qq1x_con", "first")]),
            (&["era", "first"], &[("cw", "qq1c_con", "stock"), ("za", "qq1z_con", "stock"), ("xa", "qq1x_con", "first")]),
            (&["remake"], &[("cw", "qq1c_con", "stock"), ("gcw", "qq1g_con", "remake")]),
            (&["first", "remake"], &[("cw", "qq1c_con", "stock"), ("gcw", "qq1g_con", "remake"), ("xa", "qq1x_con", "first")]),
            (&["replaced", "first"], &[("cw", "qq1c_con", "replaced"), ("xa", "qq1x_con", "first")]),
            (&["first", "replaced"], &[("cw", "qq1c_con", "replaced"), ("xa", "qq1x_con", "first")]),
            (&["replaced", "remake", "era"], &[("gcw", "qq1g_con", "remake"), ("za", "qq1z_con", "replaced")]),
            (&["era", "remake", "replaced"], &[("gcw", "qq1g_con", "remake"), ("za", "qq1z_con", "replaced")]),
        ];
        let hash = "a".repeat(64);
        for (order, missions) in cases {
            enable(&mods_dir, order, &[]);
            let server: Vec<ServerMod<'_>> = order.iter().map(|id| ServerMod::new(id, &hash)).collect();
            for (era, script, world) in missions {
                let mission = mission_id("qq1", era, "con");
                let host = super::battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some(&mission), None);
                let (sun, geom, listed) = read(&host);
                let geometry = if *world == "stock" { "STOCK" } else { world };
                assert_eq!((sun.as_str(), geom.as_str()), (*world, geometry), "{mission}, {order:?}");
                // The mission's record is that of whoever brings the mission.
                let brought = if *era == "za" { "stock" } else { world };
                assert_eq!(listed[script]["sun"], brought, "{mission}, {order:?}");
                let joined = super::session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some(&mission), &server, true, None);
                assert_eq!(read(&joined), (sun, geom, listed), "the client plays the host's map, {mission}, {order:?}");
                for battle in [host, joined] {
                    let colors = family(battle).join("domes/qq1/colors.json");
                    assert_eq!(fs::read_to_string(colors).ok().as_deref(), (*world != "remake").then_some(*world),
                        "the sky belongs to the selected world, {mission}, {order:?}");
                }
            }
        }
        // An add-on that changes nothing else leaves the game's battle on the library itself. One
        // that also replaces an army keeps that, as the game reads it, and none of its map's sound.
        let stock_battle = || super::battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some("swbf2/qq1:cw:con"), None);
        enable(&mods_dir, &["first"], &[]);
        assert_eq!(stock_battle(), library);
        enable(&mods_dir, &["second"], &[]);
        let c = family(stock_battle());
        assert_eq!(text_of(&c, "maps/qq1/map.json"), stock);
        assert_eq!(text_of(&c, "maps/qq1/scripts/cw-con.json"), "STOCK");
        assert_eq!(text_of(&c, "sides/aaa/weapons.json"), "SECOND");
        assert_eq!(text_of(&c, "audio/qq1cw/sound.json"), r#"{"names":{"0x1":"stock"}}"#);
        enable(&mods_dir, &[], &[]);
        assert_eq!(stock_battle(), library);
        // What the menus say of each mod.
        let worlds = |record: &ModRecord| own_worlds(&library, record, &record.active_prepared_dir(&mods_dir).unwrap(), None).len();
        assert_eq!([&first, &second, &era, &remake, &replaced].map(worlds), [1, 1, 0, 1, 0]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_2005_folder_of_its_own_has_its_maps_for_mods_adding_missions_to_them() {
        let root = temp_dir("standalone-eras");
        let mods_dir = root.join("mods");
        // A server's library given as the 2005 folder itself.
        let standalone = root.join("bf2-content");
        invented_library(&standalone);
        put(&standalone, &[("maps/qq1/map.json", r#"{"world":"base","missions":{"qq1c_con":{"era":"cw"}}}"#)]);
        let era = |id: &str, era: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Map]);
            record.addon_dirs = vec![format!("addon/{id}")];
            record.missions = vec![invented_mission("qq1", era, "con", "Quarry")];
            let script = record.missions[0].script.clone();
            let map = format!(r#"{{"world":"base","missions":{{"{script}":{{"era":"{era}"}}}}}}"#);
            add_root_mod(&mods_dir, &record, &standalone, &[("maps/qq1/map.json", &map)]);
        };
        era("first-eras", "xa");
        era("second-eras", "ya");
        enable(&mods_dir, &["first-eras", "second-eras"], &[]);
        let c = battle_content_root(&mods_dir, &standalone, GameFamily::Swbf2, "qq1", None);
        let missions = json(&library_family(&c, GameFamily::Swbf2).join("maps/qq1/map.json"));
        for script in ["qq1c_con", "qq1x_con", "qq1y_con"] {
            assert!(missions["missions"].get(script).is_some(), "{script}: {missions}");
        }
        // A map name that is no folder's is no map of the library's.
        assert!(!library_has_map(&standalone, GameFamily::Swbf2, "."));
        assert!(!library_has_map(&standalone, GameFamily::Swbf2, "qq1/../qq1"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_option_putting_back_the_librarys_bank_plays_it_whole() {
        let root = temp_dir("restore-bank");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let manifest = |file: &str| format!(r#"{{"version":1,"samples":{{"s1":{{"file":"samples/{file}","fallback":false}}}},"streams":{{}}}}"#);
        put(&lib2, &[
            ("audio/qq1cw/bank.bin", "LIB_BANK"),
            ("audio/enhanced/qq1cw/manifest.json", &manifest("lib.flac")),
            ("audio/enhanced/qq1cw/samples/lib.flac", "LIB_S1"),
        ]);
        // The option names the bank to put back alone, not the files of it to leave out.
        let mut record = invented_record("sfx", GameFamily::Swbf2, vec![ModKind::Sound]);
        record.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
        let mut original = option_choice("original", &[], Vec::new());
        original.restore_stock_banks = vec!["qq1cw".into()];
        record.options = vec![option_group("sound", "mod", vec![option_choice("mod", &[], Vec::new()), original])];
        add_delta_mod(&mods_dir, &record, &[
            ("audio/qq1cw/sound.json", r#"{"source":"mod"}"#),
            ("audio/qq1cw/bank.bin", "MOD_BANK"),
            ("audio/qq1cw/qq1c_con.json", r#"{"mission":{"music":"mod"}}"#),
            ("audio/enhanced/qq1cw/manifest.json", &manifest("mod.flac")),
            ("audio/enhanced/qq1cw/samples/mod.flac", "MOD_S1"),
        ]);
        let enhanced = |c: &Path| {
            let file = json(&c.join("audio/enhanced/qq1cw/manifest.json"))["samples"]["s1"]["file"].as_str().unwrap().to_string();
            text_of(&c.join("audio/enhanced/qq1cw"), &file)
        };
        enable(&mods_dir, &["sfx"], &[]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        assert_eq!((text_of(&c, "audio/qq1cw/bank.bin"), enhanced(&c)), ("MOD_BANK".to_string(), "MOD_S1".to_string()));
        enable(&mods_dir, &["sfx"], &[("sfx", "sound", "original")]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        assert_eq!(text_of(&c, "audio/qq1cw/sound.json"), r#"{"source":"base"}"#);
        assert_eq!(text_of(&c, "audio/qq1cw/bank.bin"), "LIB_BANK");
        assert!(!c.join("audio/qq1cw/qq1c_con.json").exists(), "nothing of the mod's bank");
        assert_eq!(enhanced(&c), "LIB_S1", "with the library's Enhanced version");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn effects_voices_and_their_enhancements_follow_independent_sources() {
        let root = temp_dir("audio-choices");
        let library = root.join("library");
        let base = family(library.clone());
        let mods = root.join("mods");
        invented_library(&base);
        let manifest = r#"{"samples":{"s":{"file":"samples/s.flac"}},"streams":{"unit_vo":{
            "changed":{"files":{"mono":"streams/unit_vo/voice.opus"}},
            "same":{"files":{"mono":"streams/unit_vo/same.opus"}},
            "lost":{"files":{"mono":"streams/unit_vo/lost.opus"}}
        }}}"#;
        let bank = "audio/enhanced/qq1cw";
        let opus = "audio/enhanced/qq1cw/streams/unit_vo/voice.opus";
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/audio-codecs");
        let stock_vo = fs::read(fixtures.join("opus-hybrid.opus")).unwrap();
        let mod_vo = fs::read(fixtures.join("opus-1ch.opus")).unwrap();
        put(&base, &[
            ("audio/qq1cw/bank.bin", "stock"),
            ("audio/streams/unit_vo.bin", "stock"),
            ("audio/streams/unit_vo.json", "{}"),
            ("audio/voices/fr/ready.json", "{}"),
            ("audio/voices/fr/unit_vo.bin", "translated"),
            ("audio/voices/fr/unit_vo.json", r#"{"segments":{"changed":[],"same":[]}}"#),
            ("audio/enhanced/qq1cw/manifest.json", manifest),
            ("audio/enhanced/qq1cw/samples/s.flac", "stock"),
            ("audio/enhanced/qq1cw/streams/unit_vo/same.opus", "same"),
            ("audio/enhanced/qq1cw/streams/unit_vo/lost.opus", "other recording"),
        ]);
        fs::write(base.join(opus), &stock_vo).unwrap();
        let mut record = invented_record("audio-pack", GameFamily::Swbf2, vec![ModKind::Sound]);
        let mut effects = option_choice("original", &["audio/qq1cw/"], vec![]);
        effects.restore_stock_banks.push("qq1cw".into());
        let voice = option_choice("original", &["audio/streams/unit_vo.json", "audio/streams/unit_vo.bin"], vec![]);
        let mut alternate = option_choice("alternate", &[], vec![]);
        alternate.prepared_overlay = Some(".options/voice/alternate".into());
        record.options = vec![
            option_group("sound-effects", "mod", vec![option_choice("mod", &[], vec![]), effects]),
            option_group("voice", "mod", vec![option_choice("mod", &[], vec![]), voice, alternate]),
        ];
        let pack = add_delta_mod(&mods, &record, &[
            ("audio/qq1cw/sound.json", r#"{"samples":{"s":[0,1,22050]}}"#),
            ("audio/qq1cw/bank.bin", "mod"),
            ("audio/streams/unit_vo.bin", "mod"),
            ("audio/streams/unit_vo.json", r#"{"librarySegments":["same"]}"#),
            ("audio/streams/cw_music.bin", "music"),
            ("audio/enhanced/qq1cw/manifest.json", manifest),
            ("audio/enhanced/qq1cw/samples/s.flac", "mod"),
            (".options/voice/alternate/audio/qq1cw/sound.json", r#"{"samples":{"s":[0,1,22050]},"objects":[]}"#),
            (".options/voice/alternate/audio/qq1cw/bank.bin", "mod"),
            (".options/voice/alternate/audio/streams/unit_vo.bin", "alternate"),
            (".options/voice/alternate/audio/streams/unit_vo.json", "{}"),
        ]);
        let mod_file = family(pack).join(opus);
        fs::create_dir_all(mod_file.parent().unwrap()).unwrap();
        fs::write(mod_file, &mod_vo).unwrap();
        let compose = |order: &[&str], effects: &str, voice: &str| {
            enable(&mods, order, &[("audio-pack", "sound-effects", effects), ("audio-pack", "voice", voice)]);
            family(battle_content_root(&mods, &library, GameFamily::Swbf2, "qq1", None))
        };
        for (effects, expected_effect) in [("original", "stock"), ("mod", "mod")] {
            for (voice, expected_voice) in [("original", "stock"), ("mod", "mod")] {
                let dir = compose(&["audio-pack"], effects, voice);
                assert_eq!(text_of(&dir, "audio/qq1cw/bank.bin"), expected_effect);
                assert_eq!(text_of(&dir.join(bank), "samples/s.flac"), expected_effect);
                assert_eq!(text_of(&dir, "audio/streams/unit_vo.bin"), expected_voice);
                let expected = if voice == "original" { &stock_vo } else { &mod_vo };
                assert!(fs::read(dir.join(opus)).unwrap() == *expected, "effects={effects}, voice={voice}");
                assert_eq!(text_of(&dir.join(bank), "streams/unit_vo/same.opus"), "same");
                assert_eq!(dir.join(bank).join("streams/unit_vo/lost.opus").is_file(), voice == "original");
                assert_eq!(text_of(&dir, "audio/streams/cw_music.bin"), "music");
                let dub = json(&dir.join("audio/voices/fr/unit_vo.json"));
                assert!(dub["segments"].get("same").is_some());
                assert_eq!(dub["segments"].get("changed").is_some(), voice == "original");
            }
        }
        let dir = compose(&["audio-pack"], "mod", "alternate");
        assert_eq!(text_of(&dir, "audio/streams/unit_vo.bin"), "alternate");
        assert_eq!(text_of(&dir.join(bank), "samples/s.flac"), "mod");
        assert!(!dir.join(bank).join("streams/unit_vo/voice.opus").exists());
        let mut first = invented_record("first", GameFamily::Swbf2, vec![ModKind::Sound]);
        first.replaces.push(ModReplacement { kind: ModKind::Sound, target: "sound/global.lvl".into() });
        add_delta_mod(&mods, &first, &[
            ("audio/streams/unit_vo.bin", "first"),
            ("audio/streams/unit_vo.json", "{}"),
            ("audio/enhanced/qq1cw/manifest.json", manifest),
            ("audio/enhanced/qq1cw/streams/unit_vo/voice.opus", "first"),
        ]);
        let dir = compose(&["first", "audio-pack"], "mod", "original");
        assert_eq!(text_of(&dir, "audio/streams/unit_vo.bin"), "first");
        assert_eq!(text_of(&dir.join(bank), "streams/unit_vo/voice.opus"), "first");
        assert!(!dir.join("audio/voices/fr/unit_vo.bin").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn each_sound_item_plays_the_enhanced_version_of_the_mod_whose_bytes_play() {
        let root = temp_dir("enh-items");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let manifest = |source: &str| {
            format!(r#"{{"version":1,"source":"{source}","samples":{{"s1":{{"file":"samples/s1.flac","fallback":false}},"s2":{{"file":"samples/s2.flac","fallback":false}}}},"streams":{{"cw_music":{{"k0":{{"files":{{"2.0":"streams/cw_music/k0.opus"}},"fallback":false}}}},"vo":{{"k0":{{"files":{{"2.0":"streams/vo/k0.opus"}},"fallback":false}}}}}}}}"#)
        };
        let lib_manifest = manifest("library");
        put(&lib2, &[
            ("audio/qq1cw/sound.json", r#"{"source":"base","streams":["cw_music","vo"]}"#),
            ("audio/streams/cw_music.bin", "LIB_MUSIC"),
            ("audio/streams/vo.bin", "LIB_VO"),
            ("audio/enhanced/qq1cw/manifest.json", &lib_manifest),
            ("audio/enhanced/qq1cw/samples/s1.flac", "LIB_S1"),
            ("audio/enhanced/qq1cw/samples/s2.flac", "LIB_S2"),
            ("audio/enhanced/qq1cw/streams/cw_music/k0.opus", "LIB_MUSIC_K0"),
            ("audio/enhanced/qq1cw/streams/vo/k0.opus", "LIB_VO_K0"),
        ]);
        let sound_mod = |id: &str, target: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Sound]);
            record.replaces = vec![ModReplacement { kind: ModKind::Sound, target: target.into() }];
            record
        };
        // A sound effects pack: its own bank and its Enhanced version (made with the library's streams,
        // whose files its preparation left to the library, as the one sample it left as it was).
        let sfx_manifest = manifest("sfx");
        add_delta_mod(&mods_dir, &sound_mod("sfx-pack", "sound/qq1.lvl"), &[
            ("audio/qq1cw/sound.json", r#"{"source":"sfx","streams":["cw_music","vo"]}"#),
            ("audio/enhanced/qq1cw/manifest.json", &sfx_manifest),
            ("audio/enhanced/qq1cw/samples/s1.flac", "SFX_S1"),
        ]);
        // A music pack: one stream, and the Enhanced version of the library's bank that plays it
        // (made with the library's samples, left to the library).
        let music_manifest = manifest("music");
        add_delta_mod(&mods_dir, &sound_mod("music-pack", "sound/cw.lvl"), &[
            ("audio/streams/cw_music.bin", "MUSIC"),
            ("audio/enhanced/qq1cw/manifest.json", &music_manifest),
            ("audio/enhanced/qq1cw/streams/cw_music/k0.opus", "MUSIC_K0"),
        ]);
        // A music pack prepared without Enhanced sound.
        add_delta_mod(&mods_dir, &sound_mod("plain-music", "sound/cw.lvl"), &[("audio/streams/cw_music.bin", "PLAIN_MUSIC")]);

        let compose = |order: &[&str]| {
            enable(&mods_dir, order, &[]);
            family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None))
        };
        // The bytes an item's Enhanced version plays, by the composed manifest; None when it plays as it is.
        let item = |c: &Path, pointer: &str| -> Option<String> {
            let bank = c.join("audio/enhanced/qq1cw");
            let found = json(&bank.join("manifest.json"));
            let file = found.pointer(pointer)?.as_str()?.to_string();
            Some(fs::read_to_string(bank.join(file)).unwrap())
        };
        let sample = |c: &Path, sid: &str| item(c, &format!("/samples/{sid}/file"));
        let stream = |c: &Path, name: &str| item(c, &format!("/streams/{name}/k0/files/2.0"));

        for order in [["sfx-pack", "music-pack"], ["music-pack", "sfx-pack"]] {
            let c = compose(&order);
            assert_eq!(sample(&c, "s1").as_deref(), Some("SFX_S1"), "{order:?}: the effects pack's sample");
            assert_eq!(sample(&c, "s2").as_deref(), Some("LIB_S2"), "{order:?}: what it left as it was");
            assert_eq!(stream(&c, "cw_music").as_deref(), Some("MUSIC_K0"), "{order:?}: the music pack's stream");
            assert_eq!(stream(&c, "vo").as_deref(), Some("LIB_VO_K0"), "{order:?}");
            assert_eq!(text_of(&c, "audio/qq1cw/sound.json"), r#"{"source":"sfx","streams":["cw_music","vo"]}"#);
            assert_eq!(text_of(&c, "audio/streams/cw_music.bin"), "MUSIC");
        }
        // A stream replaced without an Enhanced version plays as that mod has it, in either order:
        // the effects pack's Enhanced version (made with the library's stream) never brings it back.
        for order in [["sfx-pack", "plain-music"], ["plain-music", "sfx-pack"]] {
            let c = compose(&order);
            assert_eq!(sample(&c, "s1").as_deref(), Some("SFX_S1"), "{order:?}");
            assert_eq!(stream(&c, "cw_music"), None, "{order:?}: the replaced stream plays as it is");
            assert_eq!(stream(&c, "vo").as_deref(), Some("LIB_VO_K0"), "{order:?}");
        }
        let c = compose(&["sfx-pack", "music-pack", "plain-music"]);
        assert_eq!((sample(&c, "s1").as_deref(), stream(&c, "cw_music")), (Some("SFX_S1"), None));
        let c = compose(&["music-pack"]);
        assert_eq!((sample(&c, "s1").as_deref(), stream(&c, "cw_music").as_deref()), (Some("LIB_S1"), Some("MUSIC_K0")));

        // Every mod off: the library's own files, untouched.
        enable(&mods_dir, &[], &[]);
        assert_eq!(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), library);
        assert_eq!(text_of(&lib2, "audio/enhanced/qq1cw/manifest.json"), lib_manifest);
        assert_eq!(text_of(&lib2, "audio/enhanced/qq1cw/samples/s1.flac"), "LIB_S1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mod_with_only_a_missions_sound_settings_keeps_the_banks_enhanced_samples() {
        let root = temp_dir("enh-settings");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let manifest = |source: &str| {
            format!(r#"{{"version":1,"source":"{source}","samples":{{"s1":{{"file":"samples/s1.flac","fallback":false}}}},"streams":{{}}}}"#)
        };
        put(&lib2, &[
            ("audio/qq1cw/qq1c_con.json", r#"{"music":"base"}"#),
            ("audio/enhanced/qq1cw/manifest.json", &manifest("library")),
            ("audio/enhanced/qq1cw/samples/s1.flac", "LIB_S1"),
        ]);
        let sound_mod = |id: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Sound]);
            record.replaces = vec![ModReplacement { kind: ModKind::Sound, target: "sound/qq1.lvl".into() }];
            record
        };
        // Which music a mission plays, and nothing of the bank's own sound.
        add_delta_mod(&mods_dir, &sound_mod("cue-pack"), &[("audio/qq1cw/qq1c_con.json", r#"{"music":"cue"}"#)]);
        add_delta_mod(&mods_dir, &sound_mod("sfx-pack"), &[
            ("audio/qq1cw/sound.json", r#"{"source":"sfx"}"#),
            ("audio/enhanced/qq1cw/manifest.json", &manifest("sfx")),
            ("audio/enhanced/qq1cw/samples/s1.flac", "SFX_S1"),
        ]);
        let sample = |order: &[&str]| {
            enable(&mods_dir, order, &[]);
            let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
            assert_eq!(text_of(&c, "audio/qq1cw/qq1c_con.json"), r#"{"music":"cue"}"#, "{order:?}");
            let bank = c.join("audio/enhanced/qq1cw");
            let file = fs::read(bank.join("manifest.json")).ok().and_then(|bytes| {
                let found: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
                Some(found.pointer("/samples/s1/file")?.as_str()?.to_string())
            });
            file.map(|file| fs::read_to_string(bank.join(file)).unwrap())
        };
        assert_eq!(sample(&["cue-pack"]).as_deref(), Some("LIB_S1"), "the library's samples play, so do their Enhanced versions");
        assert_eq!(sample(&["sfx-pack", "cue-pack"]).as_deref(), Some("SFX_S1"), "the effects pack's samples play");
        assert_eq!(sample(&["cue-pack", "sfx-pack"]).as_deref(), Some("SFX_S1"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn every_mods_models_find_their_pictures_and_a_skin_pack_keeps_an_earlier_mods_units() {
        let root = temp_dir("side-textures");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let units = |hp: u32, textures: &[&str]| {
            let textures: serde_json::Map<String, serde_json::Value> =
                textures.iter().map(|name| (name.to_string(), serde_json::json!(format!("textures/{name}.png")))).collect();
            serde_json::json!({"units": {"trooper": {"hp": hp, "actor": "actors/trooper.json", "radius": 10.462137222290039}}, "textures": textures, "skeleton": ["root", "spine"]})
                .to_string()
        };
        let actor = |texture: &str| serde_json::json!({"segments": [{"texture": texture}]}).to_string();
        put(&lib2, &[
            ("sides/aaa/units.json", &units(100, &["trooper"])),
            ("sides/aaa/actors/trooper.json", &actor("trooper")),
            ("sides/aaa/textures/trooper.png", "LIB_TROOPER"),
        ]);
        let side_mod = |id: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
            record
        };
        // An overhaul: tougher troopers in new armour, its list naming its own pictures only.
        add_delta_mod(&mods_dir, &side_mod("overhaul"), &[
            ("sides/aaa/units.json", &units(250, &["armor_blue"])),
            ("sides/aaa/actors/trooper.json", &actor("armor_blue")),
            ("sides/aaa/textures/armor_blue.png", "OVERHAUL_ARMOR"),
        ]);
        // The game's own trooper model back, and nothing else.
        add_delta_mod(&mods_dir, &side_mod("classic-models"), &[("sides/aaa/actors/trooper.json", &actor("trooper"))]);
        // A finer trooper picture: its list differs from the library's in that picture alone.
        add_delta_mod(&mods_dir, &side_mod("fine-skins"), &[
            ("sides/aaa/units.json", &units(100, &["trooper", "trooper_hd"])),
            ("sides/aaa/actors/trooper.json", &actor("trooper_hd")),
            ("sides/aaa/textures/trooper_hd.png", "FINE_TROOPER"),
        ]);
        // The picture the trooper is drawn with (its model's texture, found in the side's list), and its health.
        let trooper = |order: &[&str]| {
            enable(&mods_dir, order, &[]);
            let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
            let units = json(&c.join("sides/aaa/units.json"));
            let texture = json(&c.join("sides/aaa/actors/trooper.json"))["segments"][0]["texture"].as_str().unwrap().to_string();
            let picture = units["textures"][&texture].as_str().map_or_else(|| format!("no picture named {texture}"), |rel| text_of(&c, &format!("sides/aaa/{rel}")));
            (picture, units["units"]["trooper"]["hp"].clone())
        };
        assert_eq!(trooper(&["overhaul"]), ("OVERHAUL_ARMOR".to_string(), serde_json::json!(250)));
        assert_eq!(trooper(&["overhaul", "classic-models"]), ("LIB_TROOPER".to_string(), serde_json::json!(250)), "the game's model over the overhaul");
        assert_eq!(trooper(&["classic-models", "overhaul"]), ("OVERHAUL_ARMOR".to_string(), serde_json::json!(250)));
        assert_eq!(trooper(&["overhaul", "fine-skins"]), ("FINE_TROOPER".to_string(), serde_json::json!(250)), "the skins keep the overhaul's troopers");
        assert_eq!(trooper(&["fine-skins", "overhaul"]), ("OVERHAUL_ARMOR".to_string(), serde_json::json!(250)));
        assert_eq!(trooper(&["fine-skins"]), ("FINE_TROOPER".to_string(), serde_json::json!(100)));
        // A merged list keeps every number as its mod wrote it.
        enable(&mods_dir, &["overhaul", "fine-skins"], &[]);
        let merged = text_of(&family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None)), "sides/aaa/units.json");
        assert!(merged.contains("10.462137222290039"), "{merged}");
        assert_eq!(text_of(&lib2, "sides/aaa/units.json"), units(100, &["trooper"]), "the library is untouched");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_later_mod_that_puts_back_the_librarys_file_undoes_an_earlier_mods_change() {
        let root = temp_dir("put-back");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let side_mod = |id: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
            record
        };
        put(&lib2, &[("sides/aaa/weapons.json", r#"{"weapons":{"rifle":{"damage":10}}}"#)]);
        let stock = text_of(&lib2, "sides/aaa/weapons.json");
        add_delta_mod(&mods_dir, &side_mod("strong-rifles"), &[("sides/aaa/weapons.json", r#"{"weapons":{"rifle":{"damage":40}}}"#)]);
        add_delta_mod(&mods_dir, &side_mod("plain-rifles"), &[("sides/aaa/weapons.json", &stock)]);
        let weapons = |order: &[&str]| {
            enable(&mods_dir, order, &[]);
            text_of(&family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None)), "sides/aaa/weapons.json")
        };
        assert_eq!(weapons(&["strong-rifles", "plain-rifles"]), stock, "the later mod's file is the library's: it plays");
        assert_eq!(weapons(&["plain-rifles", "strong-rifles"]), r#"{"weapons":{"rifle":{"damage":40}}}"#);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn each_texture_shows_the_last_mods_picture_whatever_list_of_compressed_twins_comes_later() {
        let root = temp_dir("twins");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let list = |names: &[&str]| {
            let files: serde_json::Map<String, serde_json::Value> = names
                .iter()
                .map(|name| (format!("{name}.png"), serde_json::json!({"ktx2": format!("{name}.ktx2")})))
                .collect();
            serde_json::json!({"version": 1, "files": files}).to_string()
        };
        let dir = "sides/aaa/textures";
        let at = |name: &str| format!("{dir}/{name}");
        put(&lib2, &[
            (&at("skin.png"), "LIB_SKIN_PNG"),
            (&at("skin.ktx2"), "LIB_SKIN_KTX"),
            (&at("other.png"), "LIB_OTHER_PNG"),
            (&at("other.ktx2"), "LIB_OTHER_KTX"),
            (&at("ktx2.json"), &list(&["skin", "other"])),
        ]);
        let side_mod = |id: &str| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
            record
        };
        // A skin prepared without its compressed twin.
        add_delta_mod(&mods_dir, &side_mod("skin-pack"), &[(&at("skin.png"), "SKIN_PNG")]);
        // An army pack whose list names every texture of the folder, the library's too.
        add_delta_mod(&mods_dir, &side_mod("army-pack"), &[
            (&at("other.png"), "ARMY_OTHER_PNG"),
            (&at("other.ktx2"), "ARMY_OTHER_KTX"),
            (&at("new.png"), "ARMY_NEW_PNG"),
            (&at("new.ktx2"), "ARMY_NEW_KTX"),
            (&at("ktx2.json"), &list(&["skin", "other", "new"])),
        ]);
        // A skin with its twin, its list naming only the library's textures beside it.
        add_delta_mod(&mods_dir, &side_mod("twin-pack"), &[
            (&at("skin.png"), "TWIN_SKIN_PNG"),
            (&at("skin.ktx2"), "TWIN_SKIN_KTX"),
            (&at("ktx2.json"), &list(&["skin", "other"])),
        ]);
        // What the renderer shows for a texture: its twin when the folder's list names one, else the PNG.
        let shown = |order: &[&str], name: &str| {
            enable(&mods_dir, order, &[]);
            let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
            let twins = json(&c.join(at("ktx2.json")));
            let file = twins["files"][format!("{name}.png")]["ktx2"].as_str().map_or(format!("{name}.png"), str::to_string);
            text_of(&c, &at(&file))
        };
        for order in [["skin-pack", "army-pack"], ["army-pack", "skin-pack"]] {
            assert_eq!(shown(&order, "skin"), "SKIN_PNG", "{order:?}: the skin pack's picture, not the library's twin");
            assert_eq!(shown(&order, "other"), "ARMY_OTHER_KTX", "{order:?}");
            assert_eq!(shown(&order, "new"), "ARMY_NEW_KTX", "{order:?}");
        }
        for order in [["twin-pack", "army-pack"], ["army-pack", "twin-pack"]] {
            assert_eq!(shown(&order, "skin"), "TWIN_SKIN_KTX", "{order:?}");
            assert_eq!(shown(&order, "other"), "ARMY_OTHER_KTX", "{order:?}");
            assert_eq!(shown(&order, "new"), "ARMY_NEW_KTX", "{order:?}: a twin an earlier list named stays named");
        }
        assert_eq!(shown(&["army-pack", "twin-pack", "skin-pack"], "skin"), "SKIN_PNG");
        // A list that is no list is left out; the battle still plays the mods.
        add_delta_mod(&mods_dir, &side_mod("broken-list"), &[(&at("skin.png"), "BROKEN_SKIN_PNG"), (&at("ktx2.json"), "not a list")]);
        assert_eq!(shown(&["army-pack", "broken-list"], "skin"), "BROKEN_SKIN_PNG");
        assert_eq!(shown(&["army-pack", "broken-list"], "other"), "ARMY_OTHER_KTX");
        assert_eq!(text_of(&lib2, &at("ktx2.json")), list(&["skin", "other"]), "the library's list is untouched");
        // So is a list whose files are no object.
        add_delta_mod(&mods_dir, &side_mod("files-in-a-row"), &[(&at("skin.png"), "ROW_SKIN_PNG"), (&at("ktx2.json"), r#"{"files":[]}"#)]);
        assert_eq!(shown(&["files-in-a-row"], "skin"), "ROW_SKIN_PNG");
        // An entry naming no twin, which the game refuses (and every texture of the folder with it),
        // is left out: its texture loads from its PNG.
        add_delta_mod(&mods_dir, &side_mod("no-twin"), &[(&at("ktx2.json"), r#"{"files":{"other.png":{},"../x.png":{"ktx2":"skin.ktx2"}}}"#)]);
        assert_eq!(shown(&["no-twin"], "other"), "LIB_OTHER_PNG");
        let twins = json(&family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None)).join(at("ktx2.json")));
        let names: Vec<&String> = twins["files"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["skin.png"], "{twins}");
        // An option's own picture over the mod's: the mod's twin of it is not the option's picture.
        let mut skins = side_mod("skin-options");
        let mut alt = option_choice("alt", &[], Vec::new());
        alt.prepared_overlay = Some(".options/alt".into());
        skins.options = vec![option_group("skin", "own", vec![option_choice("own", &[], Vec::new()), alt])];
        add_delta_mod(&mods_dir, &skins, &[
            (&at("skin.png"), "OWN_SKIN_PNG"),
            (&at("skin.ktx2"), "OWN_SKIN_KTX"),
            (&at("ktx2.json"), &list(&["skin", "other"])),
            (&format!(".options/alt/{dir}/skin.png"), "ALT_SKIN_PNG"),
        ]);
        assert_eq!(shown(&["skin-options"], "skin"), "OWN_SKIN_KTX");
        enable(&mods_dir, &["skin-options"], &[("skin-options", "skin", "alt")]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        let twins = json(&c.join(at("ktx2.json")));
        assert!(twins["files"].get("skin.png").is_none(), "{twins}");
        assert_eq!(text_of(&c, &at("skin.png")), "ALT_SKIN_PNG");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_composed_options_keep_the_players_order_and_no_mod_clears_anothers_flag() {
        let root = temp_dir("options-order");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let flag = |path: &str, present: bool| ModFileSubstitution {
            target: format!("data/_lvl_pc/{path}"),
            action: ModFileAction::FlagFile { present },
        };
        for id in ["zeta-pack", "alpha-pack"] {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
            record.options = vec![option_group("skin", "off", vec![
                option_choice("on", &[], vec![flag("side/skinchanger/shared.txt", true), flag(&format!("side/skinchanger/{id}.txt"), true)]),
                option_choice("off", &[], vec![flag("side/skinchanger/shared.txt", false)]),
            ])];
            add_delta_mod(&mods_dir, &record, &[("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":120}}}"#)]);
        }
        let compose = |order: &[&str]| {
            enable(&mods_dir, order, &[("zeta-pack", "skin", "on")]);
            family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None))
        };
        let c = compose(&["zeta-pack", "alpha-pack"]);
        let options = json(&c.join(COMPOSED_OPTIONS_FILE));
        assert_eq!(options["order"], serde_json::json!(["zeta-pack", "alpha-pack"]), "{options}");
        assert_eq!(options["mods"]["zeta-pack"]["choices"]["skin"], "on");
        assert_eq!(options["mods"]["alpha-pack"]["choices"]["skin"], "off");
        assert!(c.join("side/skinchanger/shared.txt").is_file(), "a later mod's own choice does not clear an earlier mod's flag");
        assert!(c.join("side/skinchanger/zeta-pack.txt").is_file());
        let c = compose(&["alpha-pack", "zeta-pack"]);
        assert_eq!(json(&c.join(COMPOSED_OPTIONS_FILE))["order"], serde_json::json!(["alpha-pack", "zeta-pack"]));
        assert!(c.join("side/skinchanger/shared.txt").is_file());
        let ordered: Vec<String> = crate::mods_overlay::composed_options(&c).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ordered, ["alpha-pack", "zeta-pack"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_update_waiting_to_be_prepared_plays_as_its_kept_files_and_their_options() {
        let root = temp_dir("kept-prepared");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        let mut record = invented_record("hud-pack", GameFamily::Swbf2, vec![ModKind::Interface]);
        // The kept files were made with an interface choice; the update's new files offer another option.
        record.prepared_stale = true;
        record.kept_prepared = Some(KeptPrepared {
            replaces: vec![ModReplacement { kind: ModKind::Interface, target: "ingame.lvl".into() }],
            options: vec![option_group("hud", "mod", vec![option_choice("mod", &[], Vec::new()), option_choice("original", &["common/hud/"], Vec::new())])],
            ..KeptPrepared::default()
        });
        record.options = vec![option_group("fancy", "on", vec![option_choice("on", &[], vec![ModFileSubstitution {
            target: "data/_lvl_pc/side/fancy.txt".into(),
            action: ModFileAction::FlagFile { present: true },
        }])])];
        add_delta_mod(&mods_dir, &record, &[("common/hud/ingame/base/1.json", "MOD_HUD"), ("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":150}}}"#)]);
        enable(&mods_dir, &["hud-pack"], &[("hud-pack", "hud", "original"), ("hud-pack", "fancy", "on")]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        assert_eq!(text_of(&c, "sides/aaa/units.json"), r#"{"units":{"trooper":{"hp":150}}}"#, "the kept files play");
        assert!(!c.join("common/hud/ingame/base/1.json").exists(), "the kept files' own option applies");
        assert!(!c.join("side/fancy.txt").exists(), "the new files' option waits for their preparation");
        let options = json(&c.join(COMPOSED_OPTIONS_FILE));
        assert_eq!(options["mods"]["hud-pack"]["choices"], serde_json::json!({"hud": "original"}), "{options}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_waiting_update_without_a_kept_record_plays_as_it_says_and_a_kept_one_brings_its_folders_and_kinds() {
        // A record an earlier build marked waiting, without saying what its kept files were.
        let mut record = invented_record("old-wait", GameFamily::Swbf2, vec![ModKind::Side]);
        record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        record.options = vec![option_group("hud", "mod", vec![option_choice("mod", &[], Vec::new())])];
        record.prepared_stale = true;
        let played = record.clone().as_prepared();
        assert_eq!((played.replaces, played.options), (record.replaces.clone(), record.options.clone()));
        // The kept files' add-on folders and kinds play beside their replacements, not the update's.
        let update: ModRecord = serde_json::from_value(serde_json::json!({
            "id": "era-pack", "name": "Era pack", "game": "swbf2", "kinds": ["map"], "addonDirs": ["addon/NEW"],
            "preparedStale": true,
            "keptPrepared": {"replaces": [{"kind": "sound", "target": "sound/aaa.lvl"}], "addonDirs": [], "kinds": ["sound"]}
        }))
        .unwrap();
        let encoded = serde_json::to_value(&update).unwrap();
        assert_eq!(encoded["keptPrepared"]["kinds"], serde_json::json!(["sound"]), "{encoded}");
        let played = update.as_prepared();
        assert_eq!((played.addon_dirs.len(), played.kinds.clone()), (0, vec![ModKind::Sound]));
        assert_eq!(played.impact(), ModImpact::CosmeticOnly);
    }

    #[test]
    fn first_person_animations_of_two_mods_each_keep_their_own_samples() {
        let root = temp_dir("fp-banks");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // Each bank holds one clip of one track and one frame: seven samples.
        let floats = |values: &[f32]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let clip = |offset: u32| serde_json::json!({"crc": "00000001", "frames": 1, "fps": 30, "flags": 0, "offset": offset, "tracks": [{"name": "bone_a", "crc": "0000000a"}]});
        let manifest = |human: u32, droid: u32| serde_json::json!({
            "animsData": "anims.bin", "rigs": {"rig_a": {"model": "base"}},
            "banks": {"humanfp": {"fps": 30, "clips": {"idle": clip(human)}}, "droidekafp": {"fps": 30, "clips": {"roll": clip(droid)}}}
        }).to_string();
        let stock_human = [1.0_f32; 7];
        let stock_droid = [2.0_f32; 7];
        let lib_manifest = manifest(0, 7);
        fs::create_dir_all(lib2.join("firstperson")).unwrap();
        fs::write(lib2.join("firstperson/manifest.json"), &lib_manifest).unwrap();
        fs::write(lib2.join("firstperson/anims.bin"), [floats(&stock_human), floats(&stock_droid)].concat()).unwrap();
        // One mod changed the human arms (its file has the banks the other way round), one the droid's.
        let fp_mod = |id: &str, manifest: String, anims: Vec<u8>| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "fpm/rep/fpm.lvl".into() }];
            let dir = add_delta_mod(&mods_dir, &record, &[("firstperson/manifest.json", &manifest)]);
            fs::write(dir.join("swbf2/.content/firstperson/anims.bin"), anims).unwrap();
        };
        fp_mod("human-arms", manifest(7, 0), [floats(&stock_droid), floats(&[5.0; 7])].concat());
        fp_mod("droid-arms", manifest(0, 7), [floats(&stock_human), floats(&[9.0; 7])].concat());
        let samples = |c: &Path, bank: &str, name: &str| -> Vec<f32> {
            let found = json(&c.join("firstperson/manifest.json"));
            let offset = usize::try_from(u32::deserialize(&found["banks"][bank]["clips"][name]["offset"]).unwrap()).unwrap();
            let data = fs::read(c.join("firstperson").join(found["animsData"].as_str().unwrap())).unwrap();
            data.as_chunks::<4>().0.iter().skip(offset).take(7).map(|b| f32::from_le_bytes(*b)).collect()
        };
        for order in [["human-arms", "droid-arms"], ["droid-arms", "human-arms"]] {
            enable(&mods_dir, &order, &[]);
            let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
            assert_eq!(samples(&c, "humanfp", "idle"), vec![5.0; 7], "{order:?}: the human arms mod's animation");
            assert_eq!(samples(&c, "droidekafp", "roll"), vec![9.0; 7], "{order:?}: the droid arms mod's animation");
            assert_eq!(json(&c.join("firstperson/manifest.json"))["rigs"]["rig_a"]["model"], "base");
        }
        enable(&mods_dir, &["human-arms"], &[]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        assert_eq!((samples(&c, "humanfp", "idle"), samples(&c, "droidekafp", "roll")), (vec![5.0; 7], stock_droid.to_vec()));
        assert_eq!(text_of(&lib2, "firstperson/manifest.json"), lib_manifest);

        // A mod whose arms clip reaches past its samples: that bank is the earlier mod's, and its
        // other bank and every other mod play.
        fp_mod("broken-arms", manifest(70, 0), floats(&[8.0; 7]));
        enable(&mods_dir, &["human-arms", "broken-arms"], &[]);
        let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        assert_eq!((samples(&c, "humanfp", "idle"), samples(&c, "droidekafp", "roll")), (vec![5.0; 7], vec![8.0; 7]));

        // A bank whose clips would take the composed samples past the limit is the library's.
        let hostile = root.join("hostile");
        let clips: serde_json::Map<String, serde_json::Value> = (0..10).map(|n| (format!("idle{n}"), clip(0))).collect();
        let banks = serde_json::json!({"animsData": "anims.bin", "banks": {"humanfp": {"fps": 30, "clips": clips}}});
        put(&hostile, &[("firstperson/manifest.json", &banks.to_string())]);
        fs::write(hostile.join("firstperson/anims.bin"), floats(&[6.0; 7])).unwrap();
        let work = root.join("fp-work");
        crate::mods_overlay::compose_first_person_within(&work, &lib2, &[hostile], 100).unwrap();
        assert_eq!(samples(&work, "humanfp", "idle"), stock_human.to_vec());
        assert_eq!(fs::read(work.join("firstperson/anims.bin")).unwrap().len(), 56, "the two banks of the library");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn interface_mods_each_keep_their_own_words() {
        let root = temp_dir("words");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = family(library.clone());
        invented_library(&lib2);
        // Each replaced the game's text tables: whole tables, the library's words and its own.
        for (id, table) in [
            ("words-one", r#"{"a1":"One's first","a2":"Stock two","w1":"One's own"}"#),
            ("words-two", r#"{"a1":"Two's first","a2":"Two's second","w2":"Two's own"}"#),
        ] {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Interface]);
            record.replaces = vec![ModReplacement { kind: ModKind::Interface, target: "core.lvl".into() }];
            let presentation = format!(r#"{{"languages":{{"english":"core/{id}/english.json"}}}}"#);
            add_delta_mod(&mods_dir, &record, &[
                ("common/hud/presentation.json", &presentation),
                (&format!("common/hud/core/{id}/english.json"), table),
            ]);
        }
        let words = |order: &[&str]| -> serde_json::Value {
            enable(&mods_dir, order, &[]);
            let c = family(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
            let table = json(&c.join("common/hud/presentation.json"))["languages"]["english"].as_str().unwrap().to_string();
            json(&c.join("common/hud").join(table))
        };
        assert_eq!(words(&["words-one", "words-two"]), serde_json::json!({"a1": "Two's first", "a2": "Two's second", "w1": "One's own", "w2": "Two's own"}));
        assert_eq!(words(&["words-two", "words-one"]), serde_json::json!({"a1": "One's first", "a2": "Two's second", "w1": "One's own", "w2": "Two's own"}));
        assert_eq!(words(&["words-one"]), serde_json::json!({"a1": "One's first", "a2": "Stock two", "w1": "One's own"}));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_battle_query_names_its_2005_mission_as_the_games_list_does() {
        assert_eq!(query_mission_id("?map=swbf2/tat2&side=all&ai=enhanced&seed=1&mode=eli").as_deref(), Some("swbf2/tat2:gcw:eli"));
        assert_eq!(query_mission_id("?map=swbf2/kas2&side=rep&ai=enhanced&seed=1").as_deref(), Some("swbf2/kas2:cw:con"));
        assert_eq!(query_mission_id("?family=swbf2&map=tat2&era=gcw&mode=conquest&mission=tat2g_con").as_deref(), Some("swbf2/tat2:gcw:con"));
        assert_eq!(query_mission_id("?map=nab2&side=rep&ai=enhanced"), None, "a 2004 battle");
        assert_eq!(query_mission_id("?map=swbf2/qq1&side=gun"), None, "no era to read");
        assert_eq!(query_mission_id("?map=swbf2/qq1&era=../x&mode=con"), None);
        assert_eq!(mission_id("qq1", "cw", ""), "swbf2/qq1:cw:con");
    }

    #[test]
    fn a_players_mod_that_plays_a_mission_the_same_keeps_its_looks_there_where_client_mods_are_allowed() {
        let root = temp_dir("session-looks");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        fs::create_dir_all(lib2.join("sides/aaa/textures")).unwrap();
        fs::create_dir_all(lib2.join("maps/qq1")).unwrap();
        fs::write(lib2.join("maps/qq1/map.json"), b"{}").unwrap();
        fs::write(lib2.join("sides/aaa/units.json"), b"base-side").unwrap();
        fs::write(lib2.join("sides/aaa/textures/skin.png"), b"base-skin").unwrap();

        let mut looks = invented_record("looks-pack", GameFamily::Swbf2, vec![ModKind::Side, ModKind::Map]);
        looks.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        let prepared = mods_dir.join("looks-pack/prepared/14");
        let lp = prepared.join("swbf2/.content");
        fs::create_dir_all(lp.join("sides/aaa/textures")).unwrap();
        fs::write(lp.join("sides/aaa/textures/skin.png"), b"mod-skin").unwrap();
        let png = |width: u32, height: u32, tag: &[u8]| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            bytes.extend(width.to_be_bytes());
            bytes.extend(height.to_be_bytes());
            bytes.extend(tag);
            bytes
        };
        for (name, library_picture, mod_picture) in [("hd.png", png(64, 32, b"base"), png(256, 128, b"mod")), ("odd.png", png(64, 32, b"base"), png(64, 64, b"mod"))] {
            fs::write(lib2.join("sides/aaa/textures").join(name), library_picture).unwrap();
            fs::write(lp.join("sides/aaa/textures").join(name), mod_picture).unwrap();
        }
        fs::write(lp.join("sides/aaa/units.json"), b"mod-side").unwrap();
        fs::create_dir_all(lp.join("render")).unwrap();
        fs::write(lp.join("render/look.json"), b"{\"bloom\":1}").unwrap();
        fs::write(mods_dir.join("looks-pack").join(MOD_RECORD_FILE), serde_json::to_vec(&looks).unwrap()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["looks-pack".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();

        let session = |mission: &str, allow: bool| {
            let root = session_battle_root_with_looks(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some(mission), &[], allow, None);
            fs::read(crate::layout::family_dir(&root, GameFamily::Swbf2).join("sides/aaa/textures/skin.png")).unwrap()
        };
        assert_eq!(session("swbf2/qq1:cw:con", true), b"base-skin", "never measured: its presentation only");

        let mut play = ModPlay::default();
        let fingerprint = |c: char| format!("bfe-content-sha256-{}", c.to_string().repeat(64));
        play.missions.insert("swbf2/qq1:cw:con".into(), MissionPlay { stock: fingerprint('a'), with_mod: fingerprint('a'), differs: vec![] });
        play.missions.insert("swbf2/qq1:gcw:con".into(), MissionPlay {
            stock: fingerprint('a'), with_mod: fingerprint('b'), differs: vec!["/sides/aaa/units.json".into()],
        });
        write_mod_play(&prepared, &play).unwrap();
        let read = looks.read_play(&mods_dir).unwrap();
        assert_eq!(read, play);
        assert_eq!(read.same_play(), ["swbf2/qq1:cw:con"]);
        assert!(looks.plays_same(&mods_dir, "swbf2/qq1:cw:con") && !looks.plays_same(&mods_dir, "swbf2/qq1:gcw:con"));

        assert_eq!(session("swbf2/qq1:cw:con", true), b"mod-skin", "plays the same: its looks stay");
        assert_eq!(session("swbf2/qq1:gcw:con", true), b"base-skin", "plays differently: off for the session");
        assert_eq!(session("swbf2/qq1:cw:con", false), b"base-skin", "the server forbids client mods");

        // A battle it plays differently keeps its presentation: an upscaled picture and its
        // renderer settings, never its play or a picture of another shape.
        let read = |mission: &str, allow: bool, rel: &str| {
            let root = session_battle_root_with_looks(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some(mission), &[], allow, None);
            fs::read(crate::layout::family_dir(&root, GameFamily::Swbf2).join(rel)).ok()
        };
        let other = "swbf2/qq1:gcw:con";
        assert_eq!(read(other, true, "sides/aaa/units.json").unwrap(), b"base-side");
        assert_eq!(read(other, true, "sides/aaa/textures/hd.png").unwrap(), png(256, 128, b"mod"));
        assert_eq!(read(other, true, "sides/aaa/textures/odd.png").unwrap(), png(64, 32, b"base"));
        assert_eq!(read(other, true, "render/look.json").unwrap(), b"{\"bloom\":1}");
        assert_eq!(read(other, false, "render/look.json"), None, "the server forbids client mods");

        // Under a server's mod the player's looks lie beneath it: the server's files win.
        let mut server_pack = invented_record("server-pack", GameFamily::Swbf2, vec![ModKind::Side]);
        server_pack.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        server_pack.prepared_hash = Some("c".repeat(64));
        let sp = mods_dir.join("server-pack/prepared/14/swbf2/.content");
        fs::create_dir_all(sp.join("sides/aaa/textures")).unwrap();
        fs::create_dir_all(sp.join("render")).unwrap();
        fs::write(sp.join("sides/aaa/textures/hd.png"), png(128, 64, b"server")).unwrap();
        fs::write(sp.join("render/look.json"), b"{\"bloom\":0}").unwrap();
        fs::write(mods_dir.join("server-pack").join(MOD_RECORD_FILE), serde_json::to_vec(&server_pack).unwrap()).unwrap();
        let hash = "c".repeat(64);
        let served = session_battle_root_with_looks(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some(other), &[ServerMod::new("server-pack", &hash)], true, None);
        let served = crate::layout::family_dir(&served, GameFamily::Swbf2);
        assert_eq!(fs::read(served.join("sides/aaa/textures/hd.png")).unwrap(), png(128, 64, b"server"));
        assert_eq!(fs::read(served.join("render/look.json")).unwrap(), b"{\"bloom\":0}");
        assert_eq!(fs::read(served.join("sides/aaa/units.json")).unwrap(), b"base-side");
        let _ = fs::remove_dir_all(mods_dir.join("server-pack"));
        assert_eq!(read("swbf2/qq1:cw:con", true, "sides/aaa/units.json").unwrap(), b"mod-side", "plays the same: all of it");
        assert_eq!(
            session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[], true, None),
            library,
            "without a mission the session reads only cosmetic mods, as before"
        );
        let measure = MeasureOverlays::new(&mods_dir);
        let alone = measure_single_mod_root(&measure, &mods_dir, &library, GameFamily::Swbf2, "qq1", None, &looks).unwrap();
        assert_eq!(fs::read(crate::layout::family_dir(&alone, GameFamily::Swbf2).join("sides/aaa/textures/skin.png")).unwrap(), b"mod-skin");
        assert_eq!(fs::read(lib2.join("sides/aaa/textures/skin.png")).unwrap(), b"base-skin", "the library is never written");
        let _ = fs::remove_dir_all(&root);
    }

    // The composed options list the mods with class rules in the order laid over, whatever their
    // ids, a player's own beneath the server's, and mark the server's: a mod's rules compose in
    // that order, and only the server's play (crate::mod_rules).
    #[test]
    fn class_rules_are_listed_in_the_order_composed_the_servers_last() {
        let root = temp_dir("rules-order");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        fs::create_dir_all(lib2.join("maps/qq1")).unwrap();
        fs::create_dir_all(lib2.join("sides/aaa")).unwrap();
        fs::write(lib2.join("maps/qq1/map.json"), b"{}").unwrap();
        fs::write(lib2.join("sides/aaa/units.json"), b"base-side").unwrap();
        let skins = |id: &str, hash: char| {
            let mut record = invented_record(id, GameFamily::Swbf2, vec![ModKind::Side]);
            record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
            record.prepared_hash = Some(hash.to_string().repeat(64));
            let prepared = mods_dir.join(id).join("prepared/14");
            let rules = prepared.join(format!("swbf2/.content/skins/{id}"));
            fs::create_dir_all(&rules).unwrap();
            fs::write(rules.join("rules.json"), b"{\"schema\":1}").unwrap();
            fs::write(mods_dir.join(id).join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
            prepared
        };
        let own = skins("zz-skins", 'd');
        skins("aa-skins", 'e');
        let mut state = ModState::default();
        state.default.enabled = vec!["zz-skins".into(), "aa-skins".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let options = |root: &Path| -> serde_json::Value {
            let family = crate::layout::family_dir(root, GameFamily::Swbf2);
            serde_json::from_slice(&fs::read(family.join(COMPOSED_OPTIONS_FILE)).unwrap()).unwrap()
        };
        let local = options(&battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None));
        assert_eq!(local["order"], serde_json::json!(["zz-skins", "aa-skins"]), "load order, not the ids'");
        assert_eq!(local["mods"]["zz-skins"]["serverScope"], true);
        assert_eq!(local["mods"]["aa-skins"]["serverScope"], true);

        // Online, a player's own mod that plays the mission the same lies beneath the server's.
        let mut play = ModPlay::default();
        let same = format!("bfe-content-sha256-{}", "a".repeat(64));
        play.missions.insert("swbf2/qq1:cw:con".into(), MissionPlay { stock: same.clone(), with_mod: same, differs: vec![] });
        write_mod_play(&own, &play).unwrap();
        let hash = "e".repeat(64);
        let session = session_battle_root_with_looks(
            &mods_dir, &library, GameFamily::Swbf2, "qq1", Some("swbf2/qq1:cw:con"), &[ServerMod::new("aa-skins", &hash)], true, None,
        );
        let online = options(&session);
        assert_eq!(online["order"], serde_json::json!(["zz-skins", "aa-skins"]), "the server's last");
        assert!(online["mods"]["zz-skins"].get("serverScope").is_none(), "a player's own mod never plays");
        assert_eq!(online["mods"]["aa-skins"]["serverScope"], true);
        let _ = fs::remove_dir_all(&root);
    }

    // A mod with add-ons holds the library's files beside its own in its prepared folder: its
    // presentation is its own files only (the battle keeps the library's compressed pictures and
    // sound), never a smaller picture, and none of its options' markers.
    #[test]
    fn a_presentation_is_the_mods_own_files_only() {
        let root = temp_dir("presentation-own");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);
        let png = |width: u32, height: u32, tag: &[u8]| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            bytes.extend(width.to_be_bytes());
            bytes.extend(height.to_be_bytes());
            bytes.extend(tag);
            bytes
        };
        let write = |at: &Path, rel: &str, bytes: &[u8]| {
            fs::create_dir_all(at.join(rel).parent().unwrap()).unwrap();
            fs::write(at.join(rel), bytes).unwrap();
        };
        write(&lib2, "maps/qq1/map.json", b"{}");
        write(&lib2, "sides/aaa/textures/stock.png", &png(64, 32, b"base"));
        write(&lib2, "sides/aaa/textures/hd.png", &png(64, 32, b"base"));
        write(&lib2, "sides/aaa/textures/small.png", &png(64, 32, b"base"));
        write(&lib2, "sides/aaa/textures/ktx2.json", br#"{"files":{"stock.png":{"ktx2":"stock.ktx2"},"hd.png":{"ktx2":"hd.ktx2"},"small.png":{"ktx2":"small.ktx2"}}}"#);
        for twin in ["stock", "hd", "small"] {
            write(&lib2, &format!("sides/aaa/textures/{twin}.ktx2"), b"base-twin");
        }
        write(&lib2, "audio/qq1/bank.json", b"base-sound");

        let mut hybrid = invented_record("hybrid", GameFamily::Swbf2, vec![ModKind::Side, ModKind::Map]);
        hybrid.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        hybrid.options = synthetic_options();
        let lp = mods_dir.join("hybrid/prepared/14/swbf2/.content");
        // The library's files, filled in beside the mod's own.
        write(&lp, "sides/aaa/textures/stock.png", &png(64, 32, b"base"));
        write(&lp, "audio/qq1/bank.json", b"base-sound");
        write(&lp, "sides/aaa/textures/hd.png", &png(256, 128, b"mod"));
        write(&lp, "sides/aaa/textures/small.png", &png(32, 16, b"mod"));
        write(&lp, "common/hud/hud.json", b"mod-hud");
        write(&lp, ".prepare-mod.json", br#"{"overlayFiles":["sides/aaa/textures/hd.png","sides/aaa/textures/small.png","common/hud/hud.json"]}"#);
        fs::write(mods_dir.join("hybrid").join(MOD_RECORD_FILE), serde_json::to_vec(&hybrid).unwrap()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["hybrid".into()];
        fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();

        let battle = session_battle_root_with_looks(&mods_dir, &library, GameFamily::Swbf2, "qq1", Some("swbf2/qq1:cw:con"), &[], true, None);
        let battle = crate::layout::family_dir(&battle, GameFamily::Swbf2);
        assert_eq!(fs::read(battle.join("sides/aaa/textures/hd.png")).unwrap(), png(256, 128, b"mod"), "a finer picture of the same shape");
        assert_eq!(fs::read(battle.join("sides/aaa/textures/small.png")).unwrap(), png(64, 32, b"base"), "never a smaller one");
        assert_eq!(fs::read(battle.join("common/hud/hud.json")).unwrap(), b"mod-hud");
        let ktx2: serde_json::Value = serde_json::from_slice(&fs::read(battle.join("sides/aaa/textures/ktx2.json")).unwrap()).unwrap();
        let mut listed: Vec<&String> = ktx2["files"].as_object().unwrap().keys().collect();
        listed.sort();
        assert_eq!(listed, ["small.png", "stock.png"], "only the mod's own picture loses its compressed twin");
        let held: Vec<_> = fs::read_dir(mods_dir.join("hybrid/prepared")).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("14-looks-")).collect();
        assert_eq!(held.len(), 1);
        assert!(!crate::layout::family_dir(&held[0].path(), GameFamily::Swbf2).join("audio/qq1/bank.json").exists(), "the library's sound is not its");
        assert!(!battle.join(crate::mods_overlay::COMPOSED_OPTIONS_FILE).exists(), "no options of its");
        let _ = fs::remove_dir_all(&root);
    }

    fn synthetic_options() -> Vec<ModOptionGroup> {
        let mut cond_orig_sfx_mod_vo = BTreeMap::new();
        cond_orig_sfx_mod_vo.insert("voice-over".into(), "mod-pack".into());
        let mut cond_mod_sfx_orig_vo = BTreeMap::new();
        cond_mod_sfx_orig_vo.insert("sound-effects".into(), "mod-pack".into());

        vec![
            ModOptionGroup {
                generated: false,
                id: "sound-effects".into(),
                label: "Sound effects".into(),
                section: "Audio".into(),
                description: "Choose mod or original sound effects.".into(),
                scope: ModOptionScope::PlayerChoice,
                requires_option: None,
                default: "mod-pack".into(),
                choices: vec![
                    ModOptionChoice {
                        id: "mod-pack".into(),
                        label: "Mod pack".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/sound/common.bnk".into(),
                            action: ModFileAction::KeepMod,
                        }],
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                    ModOptionChoice {
                        id: "original".into(),
                        label: "Original".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/sound/common.bnk".into(),
                            action: ModFileAction::UseStock,
                        }],
                        prepared_overlay: None,
                        omit_prepared: vec!["audio/qq1cw/".into(), "audio/rr2cw/".into()],
                        restore_stock_banks: vec!["qq1cw".into(), "rr2cw".into()],
                        conditional_overlays: vec![ModConditionalOverlay {
                            when: cond_orig_sfx_mod_vo,
                            prepared_overlay: Some(".options/sfx-orig+vo-mod".into()),
                            omit_prepared: Vec::new(),
                            restore_stock_banks: Vec::new(),
                        }],
                    },
                ],
            },
            ModOptionGroup {
                generated: false,
                id: "voice-over".into(),
                label: "Voice-over".into(),
                section: "Audio".into(),
                description: "Choose mod or original voice-over.".into(),
                scope: ModOptionScope::PlayerChoice,
                requires_option: None,
                default: "mod-pack".into(),
                choices: vec![
                    ModOptionChoice {
                        id: "mod-pack".into(),
                        label: "Mod pack".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/sound/global.lvl".into(),
                            action: ModFileAction::KeepMod,
                        }],
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                    ModOptionChoice {
                        id: "original".into(),
                        label: "Original".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/sound/global.lvl".into(),
                            action: ModFileAction::UseStock,
                        }],
                        prepared_overlay: None,
                        omit_prepared: vec![
                            "audio/streams/unit_vo.bin".into(),
                            "audio/streams/rr2.bin".into(),
                            "audio/rr2cw/".into(),
                        ],
                        restore_stock_banks: vec!["rr2cw".into()],
                        conditional_overlays: vec![ModConditionalOverlay {
                            when: cond_mod_sfx_orig_vo,
                            prepared_overlay: Some(".options/sfx-mod+vo-orig".into()),
                            omit_prepared: Vec::new(),
                            restore_stock_banks: Vec::new(),
                        }],
                    },
                ],
            },
            ModOptionGroup {
                generated: false,
                id: "hud-layout".into(),
                label: "HUD layout".into(),
                section: "Interface".into(),
                description: "Aspect layout for the battle HUD.".into(),
                scope: ModOptionScope::PlayerChoice,
                requires_option: None,
                default: "16x9".into(),
                choices: vec![
                    ModOptionChoice {
                        id: "16x9".into(),
                        label: "16:9".into(),
                        description: String::new(),
                        files: Vec::new(),
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                    ModOptionChoice {
                        id: "4x3".into(),
                        label: "4:3".into(),
                        description: String::new(),
                        files: Vec::new(),
                        prepared_overlay: Some(".options/hud/4x3".into()),
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                    ModOptionChoice {
                        id: "original".into(),
                        label: "Original".into(),
                        description: String::new(),
                        files: Vec::new(),
                        prepared_overlay: None,
                        omit_prepared: vec!["common/hud/1playerhud.json".into()],
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                ],
            },
            ModOptionGroup {
                generated: false,
                id: "bonus-script".into(),
                label: "Bonus script".into(),
                section: "Gameplay".into(),
                description: "Toggle the optional user script.".into(),
                scope: ModOptionScope::ServerChoice,
                requires_option: None,
                default: "on".into(),
                choices: vec![
                    ModOptionChoice {
                        id: "on".into(),
                        label: "On".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/user_script_9.lvl".into(),
                            action: ModFileAction::KeepMod,
                        }],
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                    ModOptionChoice {
                        id: "off".into(),
                        label: "Off".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/user_script_9.lvl".into(),
                            action: ModFileAction::Disable,
                        }],
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                ],
            },
            ModOptionGroup {
                generated: false,
                id: "unit-skin".into(),
                label: "Trooper skin".into(),
                section: "Skins".into(),
                description: "Choose a visual skin marker.".into(),
                scope: ModOptionScope::PlayerChoice,
                requires_option: Some(("bonus-script".into(), "on".into())),
                default: "auto".into(),
                choices: vec![
                    ModOptionChoice {
                        id: "auto".into(),
                        label: "Automatic".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/side/skinchanger/cobalt.txt".into(),
                            action: ModFileAction::FlagFile { present: false },
                        }],
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                    ModOptionChoice {
                        id: "cobalt".into(),
                        label: "Cobalt".into(),
                        description: String::new(),
                        files: vec![ModFileSubstitution {
                            target: "data/_lvl_pc/side/skinchanger/cobalt.txt".into(),
                            action: ModFileAction::FlagFile { present: true },
                        }],
                        prepared_overlay: None,
                        omit_prepared: Vec::new(),
                        restore_stock_banks: Vec::new(),
                        conditional_overlays: Vec::new(),
                    },
                ],
            },
        ]
    }

    #[test]
    fn mod_options_round_trip_and_respect_scope_and_dependencies() {
        let mut rec = invented_record("aurora-pack", GameFamily::Swbf2, vec![ModKind::Sound, ModKind::Interface]);
        rec.options = synthetic_options();
        let text = serde_json::to_string(&rec).unwrap();
        let parsed: ModRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, rec);

        let mut picked = BTreeMap::new();
        picked.insert("bonus-script".into(), "off".into());
        picked.insert("unit-skin".into(), "cobalt".into());
        picked.insert("hud-layout".into(), "unknown-id".into());

        // Offline: server-scope choice honored; invalid choice falls back to default.
        let offline = parsed.resolve_options(Some(&picked), true);
        assert_eq!(offline.get("bonus-script").map(String::as_str), Some("off"));
        assert_eq!(offline.get("unit-skin").map(String::as_str), Some("cobalt"));
        assert_eq!(offline.get("hud-layout").map(String::as_str), Some("16x9"));
        assert!(!ModRecord::option_group_active(&parsed.options[4], &offline));

        // Online: server-scope choice forced to default ("on"), player choices kept!
        let online = parsed.resolve_options(Some(&picked), false);
        assert_eq!(online.get("bonus-script").map(String::as_str), Some("on"));
        assert_eq!(online.get("unit-skin").map(String::as_str), Some("cobalt"));
        assert!(ModRecord::option_group_active(&parsed.options[4], &online));
    }

    #[test]
    fn overlay_options_switch_audio_hud_flags_and_online_scope_instantly() {
        let root = temp_dir("opt-overlay");
        let mods_dir = root.join("mods");
        let library = root.join("library");
        let lib2 = crate::layout::family_dir(&library, GameFamily::Swbf2);

        for (rel, body) in [
            (".prepare-swbf2.json", r#"{"complete":true}"#),
            ("maps/qq1/map.json", r#"{"world":"base"}"#),
            ("maps/rr2/map.json", r#"{"world":"base"}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw","rr2":"rr2cw"},"missions":{"qq1c_con":"qq1cw","rr2c_con":"rr2cw"}}"#),
            ("audio/qq1cw/sound.json", "stock-qq1"),
            ("audio/rr2cw/sound.json", "stock-rr2"),
            ("audio/enhanced/qq1cw/manifest.json", r#"{"streams":{"unit_vo":"vo.ogg","other":"other.ogg"}}"#),
            ("audio/enhanced/rr2cw/manifest.json", r#"{"streams":{"rr2":"rr2.ogg","other":"other.ogg"}}"#),
            ("audio/streams/unit_vo.bin", "stock-vo"),
            ("audio/streams/rr2.bin", "stock-rr2-vo"),
            ("common/hud/1playerhud.json", "stock-hud"),
        ] {
            let p = lib2.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }

        let mut rec = invented_record("aurora-pack", GameFamily::Swbf2, vec![ModKind::Side, ModKind::Sound, ModKind::Interface]);
        rec.prepared_hash = Some("9".repeat(64));
        rec.replaces = vec![
            ModReplacement { kind: ModKind::Sound, target: "sound/common.bnk".into() },
            ModReplacement { kind: ModKind::Sound, target: "sound/global.lvl".into() },
            ModReplacement { kind: ModKind::Interface, target: "ingame.lvl".into() },
        ];
        rec.options = synthetic_options();

        let mod_dir = mods_dir.join("aurora-pack/prepared/14/swbf2/.content");
        for (rel, body) in [
            (".prepare-mod.json", r#"{"replacedBanks":["qq1cw","rr2cw"]}"#),
            ("audio/qq1cw/sound.json", "mod-qq1"),
            ("audio/rr2cw/sound.json", "mod-sfx+mod-vo"),
            ("audio/streams/unit_vo.bin", "mod-vo"),
            ("audio/streams/rr2.bin", "mod-rr2-vo"),
            ("common/hud/1playerhud.json", "mod-hud-16x9"),
            (".options/sfx-orig+vo-mod/audio/rr2cw/sound.json", "stock-sfx+mod-vo"),
            (".options/sfx-mod+vo-orig/audio/rr2cw/sound.json", "mod-sfx+stock-vo"),
            (".options/hud/4x3/common/hud/1playerhud.json", "mod-hud-4x3"),
        ] {
            let p = mod_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        fs::write(mods_dir.join("aurora-pack").join(MOD_RECORD_FILE), serde_json::to_vec(&rec).unwrap()).unwrap();

        let write_opts = |pairs: &[(&str, &str)]| {
            let mut state = ModState::default();
            state.default.enabled = vec!["aurora-pack".into()];
            let map: BTreeMap<String, String> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            if !map.is_empty() {
                state.default.options.insert("aurora-pack".into(), map);
            }
            fs::write(mods_dir.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        };

        // 1. Default: (mod-pack, mod-pack), 16x9, script on, skin auto.
        write_opts(&[]);
        let r_def_qq1 = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        let d1 = crate::layout::family_dir(&r_def_qq1, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(d1.join("audio/qq1cw/sound.json")).unwrap(), "mod-qq1");
        let enh: serde_json::Value = serde_json::from_slice(&fs::read(d1.join("audio/enhanced/qq1cw/manifest.json")).unwrap()).unwrap();
        assert!(enh["streams"].get("unit_vo").is_none(), "the mod's voice stream has no Enhanced version: it plays as it is");
        assert!(enh["streams"].get("other").is_some(), "a stream no mod replaced keeps the library's");
        assert!(enh["samples"].as_object().is_none_or(|s| s.is_empty()), "the mod's bank plays as it is");
        assert_eq!(fs::read_to_string(d1.join("audio/streams/unit_vo.bin")).unwrap(), "mod-vo");
        assert_eq!(fs::read_to_string(d1.join("common/hud/1playerhud.json")).unwrap(), "mod-hud-16x9");
        assert!(!d1.join("side/skinchanger/cobalt.txt").exists());
        assert!(!d1.join(".options").exists(), ".options helper dir stays out of composed root");

        // 2. (original sfx, mod-pack vo) + 4x3 HUD + cobalt skin:
        //    qq1cw restores stock + enhanced (with mod VO stream stripped); rr2cw uses cross-combo overlay!
        write_opts(&[
            ("sound-effects", "original"),
            ("voice-over", "mod-pack"),
            ("hud-layout", "4x3"),
            ("unit-skin", "cobalt"),
        ]);
        let r_os_mv_qq1 = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        let c1 = crate::layout::family_dir(&r_os_mv_qq1, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c1.join("audio/qq1cw/sound.json")).unwrap(), "stock-qq1");
        assert!(c1.join("audio/enhanced/qq1cw/manifest.json").is_file(), "stock enhanced bank restored");
        let enh: serde_json::Value = serde_json::from_slice(&fs::read(c1.join("audio/enhanced/qq1cw/manifest.json")).unwrap()).unwrap();
        assert!(enh["streams"].get("unit_vo").is_none(), "mod VO stream stripped from enhanced manifest");
        assert!(enh["streams"].get("other").is_some(), "stock non-VO stream kept in enhanced manifest");
        assert_eq!(fs::read_to_string(c1.join("audio/streams/unit_vo.bin")).unwrap(), "mod-vo");
        assert_eq!(fs::read_to_string(c1.join("common/hud/1playerhud.json")).unwrap(), "mod-hud-4x3");
        assert!(c1.join("side/skinchanger/cobalt.txt").is_file(), "skin flag written");

        let r_os_mv_rr2 = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "rr2", None);
        let c2 = crate::layout::family_dir(&r_os_mv_rr2, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c2.join("audio/rr2cw/sound.json")).unwrap(), "stock-sfx+mod-vo");
        let enh: serde_json::Value = serde_json::from_slice(&fs::read(c2.join("audio/enhanced/rr2cw/manifest.json")).unwrap()).unwrap();
        assert!(enh["samples"].as_object().is_none_or(|s| s.is_empty()), "the cross-choice bank plays as it is");
        assert!(enh["streams"].get("rr2").is_none() && enh["streams"].get("other").is_some(), "only the streams no mod replaced keep the library's");

        // 3. (mod-pack sfx, original vo): rr2cw gets mod-sfx+stock-vo overlay, unit_vo reverts to stock!
        write_opts(&[("sound-effects", "mod-pack"), ("voice-over", "original")]);
        let r_ms_ov_rr2 = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "rr2", None);
        let c3 = crate::layout::family_dir(&r_ms_ov_rr2, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c3.join("audio/rr2cw/sound.json")).unwrap(), "mod-sfx+stock-vo");
        assert_eq!(fs::read_to_string(c3.join("audio/streams/unit_vo.bin")).unwrap(), "stock-vo");
        assert_eq!(fs::read_to_string(c3.join("audio/streams/rr2.bin")).unwrap(), "stock-rr2-vo");

        // 4. (original sfx, original vo) + original HUD + bonus-script off + cobalt skin:
        //    both banks + enhanced restored, HUD stock, cobalt flag omitted because bonus-script is off!
        write_opts(&[
            ("sound-effects", "original"),
            ("voice-over", "original"),
            ("hud-layout", "original"),
            ("bonus-script", "off"),
            ("unit-skin", "cobalt"),
        ]);
        let r_oo_rr2 = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "rr2", None);
        let c4 = crate::layout::family_dir(&r_oo_rr2, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c4.join("audio/rr2cw/sound.json")).unwrap(), "stock-rr2");
        assert!(c4.join("audio/enhanced/rr2cw/manifest.json").is_file());
        assert_eq!(fs::read_to_string(c4.join("common/hud/1playerhud.json")).unwrap(), "stock-hud");
        assert!(!c4.join("side/skinchanger/cobalt.txt").exists(), "dependent skin skipped when script is off");
        let opts_json: serde_json::Value = serde_json::from_slice(&fs::read(c4.join(COMPOSED_OPTIONS_FILE)).unwrap()).unwrap();
        assert_eq!(opts_json["mods"]["aurora-pack"]["disabledTargets"][0].as_str(), Some("data/_lvl_pc/user_script_9.lvl"));

        // 5. Online session: ServerChoice (bonus-script=off) locked back to server default ("on"),
        //    while PlayerChoice (hud-layout=original, unit-skin=cobalt) still applies!
        let hash = "9".repeat(64);
        let r_online = session_battle_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", &[ServerMod::new("aurora-pack", &hash)], false, None);
        let c5 = crate::layout::family_dir(&r_online, GameFamily::Swbf2);
        assert_eq!(fs::read_to_string(c5.join("common/hud/1playerhud.json")).unwrap(), "stock-hud");
        assert!(c5.join("side/skinchanger/cobalt.txt").is_file(), "online keeps player skin choice while server keeps script on");
        let online_opts: serde_json::Value = serde_json::from_slice(&fs::read(c5.join(COMPOSED_OPTIONS_FILE)).unwrap()).unwrap();
        assert_eq!(online_opts["mods"]["aurora-pack"]["choices"]["bonus-script"].as_str(), Some("on"));
        assert!(online_opts["mods"]["aurora-pack"].get("disabledTargets").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    /// The invented library under `root` with one replacement mod ("repl") enabled: the library
    /// root and the mods folder.
    fn one_replacement(root: &Path) -> (PathBuf, PathBuf) {
        let library = root.join("content");
        invented_library(&crate::layout::family_dir(&library, GameFamily::Swbf2));
        let mods_dir = root.join("mods");
        let mut record = invented_record("repl", GameFamily::Swbf2, vec![ModKind::Side]);
        record.replaces = vec![ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() }];
        add_delta_mod(&mods_dir, &record, &[("sides/aaa/units.json", r#"{"units":{"trooper":{"hp":150}}}"#)]);
        enable(&mods_dir, &["repl"], &[]);
        (library, mods_dir)
    }

    /// Whether `composed` is the library with "repl" over it ([`one_replacement`]).
    fn plays_the_replacement(composed: &Path) -> bool {
        let family = crate::layout::family_dir(composed, GameFamily::Swbf2);
        fs::read_to_string(family.join("sides/aaa/units.json")).is_ok_and(|text| text.contains("150"))
            && family.join("maps/qq1/map.json").is_file()
    }

    #[test]
    fn a_held_root_of_another_composition_is_never_replaced() {
        let root = temp_dir("held-other");
        let (library, mods_dir) = one_replacement(&root);
        let composed = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        assert!(plays_the_replacement(&composed), "{}", composed.display());
        // Another composition's root under the name (an older build's), which a battle plays: its
        // marker names another key, then the composition.
        let marker = composed.join(".overlay-ready");
        let instance = fs::read(composed.join(".overlay-hold")).unwrap();
        let older = [b"an older composition\n".as_slice(), &instance].concat();
        fs::write(&marker, &older).unwrap();
        let hold = hold_overlay(&composed).expect("a composed root is held");
        let again = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        assert_eq!(fs::read(&marker).unwrap(), older, "the held root is left as it is");
        assert!(plays_the_replacement(&composed));
        assert_ne!(again, composed, "the composition is published beside the held root");
        assert!(plays_the_replacement(&again), "{}", again.display());
        assert_eq!(battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None), again, "and found there again");
        drop(hold);
        // No longer held, the older one goes.
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(!composed.exists() && !again.exists());
        let third = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        assert_eq!(third, composed, "the composition under its own name");
        assert!(plays_the_replacement(&third));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_prune_spares_a_root_being_built_and_a_held_root() {
        let root = temp_dir("prune-build");
        let (library, mods_dir) = one_replacement(&root);
        let composed = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        let hold = hold_overlay(&composed).expect("a composed root is held");
        // A build another composer has just begun.
        let work = mods_dir.join(".overlay/.work-swbf2-qq1-0000000000000000-1-1");
        fs::create_dir_all(crate::layout::family_dir(&work, GameFamily::Swbf2)).unwrap();
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(work.is_dir(), "a build in progress is left to finish");
        assert!(plays_the_replacement(&composed), "a held root stays");
        drop(hold);
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(!composed.exists(), "a root no battle holds goes");
        let _ = fs::remove_dir_all(&root);
    }

    // Windows renames no folder with a file open in it: a builder holds its root once it is in
    // place, and its publishing file keeps a prune off it until then.
    #[test]
    fn a_root_its_builder_is_still_publishing_stays_through_a_prune() {
        let root = temp_dir("prune-publishing");
        let (library, mods_dir) = one_replacement(&root);
        let composed = battle_content_root(&mods_dir, &library, GameFamily::Swbf2, "qq1", None);
        assert_ne!(composed, library, "composed, not the library");
        let instance = fs::read_to_string(composed.join(".overlay-hold")).unwrap();
        let cache_dir = composed.parent().unwrap();
        let publishing = crate::mods_overlay::start_publishing(cache_dir, &instance);
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(plays_the_replacement(&composed), "a root being published stays");
        crate::mods_overlay::end_publishing(cache_dir, &instance, publishing);
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(!composed.exists(), "and goes once it is published and no battle holds it");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn receipt_rejects_truncation_through_an_open_hard_link() {
        let root = temp_dir("hard-link");
        let mods = root.join("mods");
        let record = invented_record("paint", GameFamily::Swbf2, vec![ModKind::Side]);
        let prepared = add_delta_mod(&mods, &record, &[
            ("sides/aaa/marker.bin", "custom"),
            (".prepare-mod.json", r#"{"complete":true,"family":"swbf2","overlayFiles":["sides/aaa/marker.bin"],"overlaySizes":[6]}"#),
        ]);
        assert!(record.active_prepared_dir(&mods).is_some());
        let link = root.join("linked");
        fs::hard_link(family(prepared).join("sides/aaa/marker.bin"), &link).unwrap();
        let writer = fs::OpenOptions::new().write(true).open(link).unwrap();
        writer.set_len(1).unwrap();
        assert!(record.active_prepared_dir(&mods).is_none());
        drop(writer);
        assert!(record.active_prepared_dir(&mods).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn one_receipt_check_per_lookup_including_a_warm_battle() {
        use crate::mods_overlay::CHECKS;
        let root = temp_dir("one-check");
        let mods = root.join("mods");
        let library = root.join("library");
        invented_library(&family(library.clone()));
        let game = GameFamily::Swbf2;
        let mut record = invented_record("paint", game, vec![ModKind::Side]);
        record.replaces.push(ModReplacement { kind: ModKind::Side, target: "side/aaa.lvl".into() });
        add_delta_mod(&mods, &record, &[("sides/aaa/marker.bin", "custom")]);
        enable(&mods, &["paint"], &[]);
        CHECKS.set(0);
        assert_ne!(shell_content_root(&mods, &library, game, None), library);
        assert_eq!(CHECKS.get(), 1);
        for expected in [2, 3] {
            assert_ne!(battle_content_root(&mods, &library, game, "qq1", None), library);
            assert_eq!(CHECKS.get(), expected);
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn measuring_a_rotation_checks_each_mod_once_and_rechecks_next_time() {
        use crate::mods_overlay::CHECKS;
        let root = temp_dir("measure-check");
        let (library, mods) = one_replacement(&root);
        let game = GameFamily::Swbf2;
        let active = enabled_records(&mods, game, None);
        CHECKS.set(0);
        for expected in [1, 2] {
            let measure = MeasureOverlays::new(&mods);
            for mission in ["swbf2/qq1:cw:con", "swbf2/qq1:gcw:con"] {
                let (played, _) = measure_battle_root(
                    &measure, &mods, &library, game, "qq1", Some(mission), &active, &BTreeMap::new(),
                ).unwrap();
                assert!(plays_the_replacement(&played));
                assert_eq!(CHECKS.get(), expected);
                measure.clear();
            }
        }
        let prepared = active[0].active_prepared_dir(&mods).unwrap();
        fs::write(family(prepared).join(".prepare-mod.json"), "{} broken").unwrap();
        let measure = MeasureOverlays::new(&mods);
        let (played, _) = measure_battle_root(
            &measure, &mods, &library, game, "qq1", None, &active, &BTreeMap::new(),
        ).unwrap();
        assert_eq!(played, library);
        drop(measure);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn measuring_rechecks_a_repaired_receipt_and_a_changed_record() {
        use crate::mods_overlay::CHECKS;
        let root = temp_dir("measure-recheck");
        let (library, mods) = one_replacement(&root);
        let game = GameFamily::Swbf2;
        let active = enabled_records(&mods, game, None);
        let prepared = active[0].prepared_dir(&mods, active[0].prepared_generation.unwrap());
        let receipt = family(prepared).join(".prepare-mod.json");
        assert!(!receipt.exists(), "the loose fixture carries no receipt yet");
        let measure = MeasureOverlays::new(&mods);
        let once = |records: &[ModRecord]| {
            measure_battle_root(&measure, &mods, &library, game, "qq1", None, records, &BTreeMap::new()).unwrap().0
        };
        CHECKS.set(0);
        fs::write(&receipt, "{} broken").unwrap();
        assert_eq!(once(&active), library, "a damaged receipt drops the layer");
        assert_eq!(CHECKS.get(), 1);
        fs::remove_file(&receipt).unwrap();
        assert!(plays_the_replacement(&once(&active)), "the failed check was not kept");
        assert_eq!(CHECKS.get(), 2);
        assert!(plays_the_replacement(&once(&active)));
        assert_eq!(CHECKS.get(), 2, "the successful check is shared in this operation");
        let mut changed = active[0].clone();
        changed.name.push_str(" again");
        assert!(plays_the_replacement(&once(std::slice::from_ref(&changed))));
        assert_eq!(CHECKS.get(), 3, "a changed record is checked again");
        drop(measure);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn joining_with_the_servers_mod_enabled_checks_its_receipt_once_per_lookup() {
        use crate::mods_overlay::CHECKS;
        let root = temp_dir("join-check");
        let (library, mods) = one_replacement(&root);
        let game = GameFamily::Swbf2;
        let record = enabled_records(&mods, game, None).pop().unwrap();
        let hash = record.declared_hash().unwrap();
        for name in [record.id.as_str(), "server-name"] {
            let server = [ServerMod::new(name, hash)];
            CHECKS.set(0);
            for expected in [1, 2] {
                let played = session_battle_root(&mods, &library, game, "qq1", &server, true, None);
                assert!(plays_the_replacement(&played));
                assert_eq!(CHECKS.get(), expected);
            }
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_battle_holds_its_root_from_the_moment_it_is_composed() {
        let root = temp_dir("held-composed");
        let (library, mods_dir) = one_replacement(&root);
        let held = battle_content_root_held(&mods_dir, &library, GameFamily::Swbf2, "qq1", None, None);
        assert!(held.hold.is_some(), "{}", held.root.display());
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(plays_the_replacement(&held.root), "no prune takes it while the battle keeps it");
        let again = battle_content_root_held(&mods_dir, &library, GameFamily::Swbf2, "qq1", None, None);
        assert_eq!(again.root, held.root, "the same root, held twice");
        let path = held.root.clone();
        drop((held, again));
        prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_cache_being_created_survives_a_concurrent_prune() {
        let root = temp_dir("cache-start");
        let cache = root.join(crate::mods_overlay::OVERLAY_CACHE_DIR);
        // Pause between creating the cache and creating its first work folder.
        fs::create_dir_all(&cache).unwrap();
        prune_overlay_cache(&root, std::time::SystemTime::now());
        let work = cache.join(".work-first");
        fs::create_dir(&work).unwrap();
        prune_overlay_cache(&root, std::time::SystemTime::now());
        assert!(work.is_dir());
        fs::remove_dir(&work).unwrap();
        fs::write(cache.join("obsolete"), b"old").unwrap();
        prune_overlay_cache(&root, std::time::SystemTime::now());
        assert!(!cache.exists(), "the prune that emptied the cache removes it");
        let _ = fs::remove_dir_all(&root);
    }

    // Two battles composing one root at once while prunes run beside them (a mod prepared or
    // removed meanwhile): each gets the root, held, with every file of it.
    #[test]
    fn two_composers_of_one_root_with_prunes_beside_them_each_play_it_whole() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let root = temp_dir("compose-race");
        let (library, mods_dir) = one_replacement(&root);
        for round in 0..8 {
            prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
            let barrier = std::sync::Barrier::new(3);
            let done = AtomicU32::new(0);
            let roots: Vec<HeldRoot> = std::thread::scope(|scope| {
                let composers: Vec<_> = (0..2)
                    .map(|_| {
                        scope.spawn(|| {
                            barrier.wait();
                            let held = battle_content_root_held(&mods_dir, &library, GameFamily::Swbf2, "qq1", None, None);
                            done.fetch_add(1, Ordering::SeqCst);
                            held
                        })
                    })
                    .collect();
                barrier.wait();
                while done.load(Ordering::SeqCst) < 2 {
                    prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
                }
                composers.into_iter().map(|composer| composer.join().unwrap()).collect()
            });
            prune_overlay_cache(&mods_dir, std::time::SystemTime::now());
            for held in &roots {
                assert_ne!(held.root, library, "round {round}: composed, not the library");
                assert!(held.hold.is_some(), "round {round}");
                assert!(plays_the_replacement(&held.root), "round {round}: {}", held.root.display());
            }
        }
        let _ = fs::remove_dir_all(&root);
    }
}
