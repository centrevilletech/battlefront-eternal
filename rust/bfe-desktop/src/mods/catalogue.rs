//! Remote and cached mod catalogue, card picture cache, and hash-verified HTTPS downloads.
//!
//! Security rules:
//! - Every remote URL (catalogue, pictures, mod downloads, and every HTTP redirect hop)
//!   must be credential-free `https://`. Loopback `http://127.0.0.1` is accepted only in
//!   internal unit tests.
//! - Every response is size-capped (4 MiB for the catalogue, 8 MiB for pictures, declared
//!   size or 8 GiB max for mod archives).
//! - A card picture is kept as PNG or JPEG: a WebP picture (one host serves `.png` links as
//!   WebP) is decoded with `image-webp` (safe Rust) and stored as PNG.
//! - One-click catalogue downloads require a pinned 64-character lowercase SHA-256 hash and
//!   stream into a `.part` file that is verified before being renamed into place.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bfe_content::mods::{serialize_whole_f64, ModKind};
use bfe_family::GameFamily;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::archive::{hex_encode, random_hex_suffix};
use crate::mods::archive_io::{check_free_space, CANCELLED_MSG};
use crate::mods::identify::{self, Said, SaidKind};
use crate::mods::installer;
use crate::mods::package;
use crate::mods::{CancelToken, ModInstallPhase, ModInstallProgress};

/// Default remote catalogue URL hosted on battlefronteternal.com.
pub const DEFAULT_CATALOGUE_URL: &str = "https://battlefronteternal.com/mods/catalog.json";

/// Bundled fallback catalogue shipped with the client.
pub const BUNDLED_CATALOGUE_JSON: &str = include_str!("catalog.json");

/// What this client can install, as a catalogue entry's `supported_from_level` counts it:
/// Level 2 reads supported installers as data and joins packages published in several downloads.
/// Level 3 handles v1.3 eras and modes, and supported legacy Inno data packages.
/// Level 4 reads Inno Setup packages with numbered data files beside the program.
pub const CATALOGUE_LEVEL: u32 = 4;

/// What an entry waits for on a client below its `supported_from_level` (the card: "Coming:
/// needs <note>"). The catalogue gives the same words in `support_note` for clients that know
/// nothing of levels.
pub const UPDATE_NOTE: &str = "the latest Battlefront Eternal update";

/// Maximum accepted size of `catalog.json` (4 MiB).
pub const MAX_CATALOGUE_BYTES: u32 = 4 * 1024 * 1024;

/// Maximum accepted size of a cached mod card image (8 MiB).
pub const MAX_PICTURE_BYTES: u32 = 8 * 1024 * 1024;

/// Default upper cap for a single mod archive download (8 GiB).
pub const MAX_DOWNLOAD_BYTES: f64 = 8.0 * 1024.0 * 1024.0 * 1024.0;

/// Maximum HTTP redirects followed while enforcing HTTPS on every hop.
const MAX_REDIRECTS: u8 = 5;

fn default_catalogue_schema() -> u32 {
    1
}

fn default_test_status() -> CatalogueTestStatus {
    CatalogueTestStatus::NotYet
}

/// Compatibility test status of a featured catalogue entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CatalogueTestStatus {
    Works,
    WorksWithGaps,
    NotYet,
}

/// Root document of the mod catalogue (`catalog.json`, snake_case keys).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catalogue {
    #[serde(default = "default_catalogue_schema")]
    pub schema: u32,
    #[serde(default, alias = "updatedAt")]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub mods: Vec<CatalogueEntry>,
}

impl Default for Catalogue {
    fn default() -> Self {
        Self {
            schema: 1,
            updated_at: None,
            mods: Vec::new(),
        }
    }
}

/// Accepts either a single string or a list of strings for `downloadUrls` / `downloadUrl`.
fn deserialize_string_or_vec<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::String(s) => {
            if s.trim().is_empty() {
                Ok(Vec::new())
            } else {
                Ok(vec![s])
            }
        }
        serde_json::Value::Array(items) => Ok(items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.trim().is_empty())
            .collect()),
        _ => Ok(Vec::new()),
    }
}

/// A level that is not a whole number from 0 up reads as absent, so one bad entry does not
/// cost the whole catalogue.
fn deserialize_level<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    Ok(Option::<serde_json::Value>::deserialize(deserializer)?.and_then(|v| serde_json::from_value::<u32>(v).ok()))
}

/// One featured mod entry in `catalog.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogueEntry {
    pub id: String,
    pub game: GameFamily,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub kinds: Vec<ModKind>,
    #[serde(default, alias = "pageUrl")]
    pub page_url: Option<String>,
    #[serde(
        default,
        alias = "downloadUrl",
        alias = "download_url",
        alias = "downloadUrls",
        deserialize_with = "deserialize_string_or_vec"
    )]
    pub download_urls: Vec<String>,
    #[serde(default, alias = "archiveSha256")]
    pub sha256: Option<String>,
    #[serde(default, alias = "sizeBytes", serialize_with = "serialize_whole_f64")]
    pub size_bytes: f64,
    /// The MD5 the mod's host lists for the file (shown so a player can match a file
    /// fetched from the page); `sha256` is what is verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    /// The archive's format as published (`zip`, `7z`, `rar`, `exe` for an installer program).
    #[serde(default, alias = "archiveFormat", skip_serializing_if = "Option::is_none")]
    pub archive_format: Option<String>,
    /// Catalogue ids of mods this one needs installed and enabled with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// Catalogue ids of mods whose files this one carries (a package bundling a patch), so a mod
    /// requiring one of them is met by this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    /// The size the mod's host lists for its file when no SHA-256 is pinned (the card says
    /// "about"); a page download of about this size is recognised in Downloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_size_bytes: Option<f64>,
    /// The names the mod's file is published under, to recognise a page download in Downloads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_names: Vec<String>,
    /// For a single ZIP containing the required parts, the release those parts report.
    /// Only a guide for the player, never a gate on installing other releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_zip_release: Option<String>,
    /// `now` when this engine plays the mod today, `later` when it waits for something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
    /// What a `later` mod waits for (the card: "Coming: needs <note>").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_note: Option<String>,
    /// The lowest [`CATALOGUE_LEVEL`] that installs and plays the mod. A client at or above it
    /// reads the entry as `now` whatever `support` says; one below it shows the mod as coming,
    /// needing the latest update ([`UPDATE_NOTE`]). Clients from before levels read only
    /// `support` and `support_note`, so an entry for a newer client keeps `later` there.
    #[serde(default, deserialize_with = "deserialize_level", skip_serializing_if = "Option::is_none")]
    pub supported_from_level: Option<u32>,
    /// False leaves the mod out of Featured; absent means featured ([`CatalogueEntry::is_featured`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub featured: Option<bool>,
    /// True shows the mod's name in quotes, as its author writes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub name_quoted: bool,
    #[serde(default, alias = "license")]
    pub licence: Option<String>,
    #[serde(default, alias = "pictureUrl", alias = "imageUrl", alias = "image_url")]
    pub picture_url: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub adds: Vec<String>,
    #[serde(default, alias = "testedWith")]
    pub tested_with: Option<String>,
    #[serde(default = "default_test_status", alias = "testStatus")]
    pub test_status: CatalogueTestStatus,
    #[serde(default)]
    pub gaps: Vec<String>,
    /// The downloads a mod published in several files is made of, first part first: each one
    /// installs into the same mod, laid over the parts before it ([`CataloguePart`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<CataloguePart>,
    /// How the mod's downloads are known whatever a new release names them
    /// ([`CatalogueIdentify`]); checked besides `file_names`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identify: Option<CatalogueIdentify>,
}

/// How a mod's downloads are known by what they say of themselves (a few small reads, nothing
/// run or unpacked), else by name patterns, so a new release with new names and sizes is still
/// found in Downloads.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogueIdentify {
    /// Words a package part's own title says (every word of one entry, in any order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub titles: Vec<String>,
    /// The names a package's part archives go by in it (`maps.7z`), as each part says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archives: Vec<String>,
    /// Words an installer program's product name says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub products: Vec<String>,
    /// File name patterns (`*` any text, `?` one character), without regard to case: a
    /// download's own name, or a name in an archive's list of files. A program or a part
    /// archive matched by a pattern alone must also read as one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_names: Vec<String>,
}

impl CatalogueIdentify {
    /// Whether what a file says of itself (`said`) is this mod's.
    fn knows(&self, said: &Said) -> bool {
        let words = |list: &[String], text: &Option<String>| {
            text.as_deref().is_some_and(|t| list.iter().any(|w| identify::says_words(t, w)))
        };
        match said.kind {
            SaidKind::Part => {
                said.archive.as_deref().is_some_and(|a| self.archives.iter().any(|n| n.eq_ignore_ascii_case(a)))
                    || words(&self.titles, &said.title)
            }
            SaidKind::Installer | SaidKind::Launcher => words(&self.products, &said.title) || words(&self.titles, &said.title),
            SaidKind::Archive => said.names.iter().any(|name| self.names(name)),
            SaidKind::Nothing => false,
        }
    }

    /// Whether a file name fits one of the patterns.
    fn names(&self, name: &str) -> bool {
        self.file_names.iter().any(|p| identify::fits_pattern(p, name))
    }

    /// The block with its unusable items dropped (a pattern must name at least three
    /// characters besides its wildcards); `None` when nothing is left.
    fn sanitized(mut self) -> Option<Self> {
        let clean = |list: &mut Vec<String>| {
            list.retain(|s| !s.trim().is_empty() && s.len() <= 120 && !s.chars().any(char::is_control));
            list.truncate(16);
        };
        clean(&mut self.titles);
        clean(&mut self.archives);
        clean(&mut self.products);
        clean(&mut self.file_names);
        self.file_names.retain(|p| usable_file_name(p) && p.chars().filter(|c| !matches!(c, '*' | '?')).count() >= 3);
        let empty = self.titles.is_empty() && self.archives.is_empty() && self.products.is_empty() && self.file_names.is_empty();
        (!empty).then_some(self)
    }
}

/// One of the files a mod is published in several of (`parts` of a [`CatalogueEntry`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CataloguePart {
    /// What the part is called on the mod's page ("Part 2: sides").
    pub name: String,
    /// An add-on that can be installed separately and does not gate preparation.
    #[serde(default)]
    pub optional: bool,
    /// The names the part's file is published under.
    #[serde(default)]
    pub file_names: Vec<String>,
    /// The size the mod's host lists for the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_size_bytes: Option<f64>,
    /// The SHA-256 the file must have, when pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The MD5 the mod's host lists for the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    /// How the part is known in a package whatever it is named (its archive's name, its
    /// title's words, name patterns): only to say which parts are still missing, as a package
    /// numbers its own parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identify: Option<CatalogueIdentify>,
}

impl CatalogueEntry {
    /// Returns true only when this entry can be downloaded in one click:
    /// at least one credential-free `https://` download URL and a pinned
    /// 64-character lowercase hexadecimal SHA-256 digest.
    pub fn is_one_click(&self) -> bool {
        !self.download_urls.is_empty()
            && self
                .download_urls
                .iter()
                .all(|u| validate_url(u, false).is_ok())
            && self.sha256.as_deref().is_some_and(is_valid_sha256)
    }

    /// Test-aware version of [`Self::is_one_click`] when loopback test URLs are permitted.
    pub(crate) fn is_one_click_with(&self, allow_loopback: bool) -> bool {
        !self.download_urls.is_empty()
            && self
                .download_urls
                .iter()
                .all(|u| validate_url(u, allow_loopback).is_ok())
            && self.sha256.as_deref().is_some_and(is_valid_sha256)
    }
}

/// Outcome of fetching the remote catalogue (falling back to cache or bundled
/// copy when offline or unreachable).
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogueFetchResult {
    pub catalogue: Catalogue,
    pub from_remote: bool,
    pub warning: Option<String>,
}

/// Checks whether `sha` is a valid 64-character lowercase hexadecimal SHA-256 string.
pub fn is_valid_sha256(sha: &str) -> bool {
    sha.len() == 64
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validates that `url` is a credential-free `https://` URL (or loopback
/// `http://127.0.0.1` / `http://[::1]` only when `allow_loopback` is true).
pub fn validate_url(url: &str, allow_loopback: bool) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return Err("Invalid URL.".to_string());
    }
    if trimmed
        .chars()
        .any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f || c.is_whitespace())
    {
        return Err("Invalid characters in URL.".to_string());
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if allow_loopback {
        let Some(r) = trimmed.strip_prefix("http://") else {
            return Err("Mod downloads require HTTPS URLs.".to_string());
        };
        let authority = r.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority
            .strip_prefix('[')
            .and_then(|s| s.split(']').next())
            .unwrap_or_else(|| authority.split(':').next().unwrap_or(""));
        if host != "127.0.0.1" && host != "localhost" && host != "::1" {
            return Err("Mod downloads require HTTPS URLs.".to_string());
        }
        r
    } else {
        return Err("Mod downloads require HTTPS URLs.".to_string());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("URL must not contain credentials or an empty host.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Returns the bundled fallback catalogue embedded in the client.
pub fn bundled_catalogue() -> Catalogue {
    parse_and_sanitize_catalogue(BUNDLED_CATALOGUE_JSON.as_bytes()).unwrap_or_default()
}

/// Path to `<mods_dir>/cache/catalogue.json`.
pub fn catalogue_cache_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join("cache").join("catalogue.json")
}

/// Loads the cached catalogue if present and valid and not older than the bundled one,
/// otherwise the bundled one.
pub fn load_cached_catalogue(mods_dir: &Path) -> Catalogue {
    let path = catalogue_cache_path(mods_dir);
    if let Ok(raw) = bfe_content::files::read_file(&path, MAX_CATALOGUE_BYTES) {
        if let Ok(cat) = parse_and_sanitize_catalogue(&raw) {
            return not_older_than_bundled(cat);
        }
    }
    bundled_catalogue()
}

/// `found` (fetched or cached), unless the catalogue built into the client was published later:
/// a client never runs on a list older than the one it shipped with.
fn not_older_than_bundled(found: Catalogue) -> Catalogue {
    let bundled = bundled_catalogue();
    if published_later(&bundled, &found) {
        bundled
    } else {
        found
    }
}

/// Whether catalogue `a` was published later than `b` by `updated_at` (ISO 8601, compared by
/// its first 14 digits, year to second). A missing or unreadable date counts as the oldest.
pub(crate) fn published_later(a: &Catalogue, b: &Catalogue) -> bool {
    fn stamp(cat: &Catalogue) -> Option<String> {
        let digits: String = cat.updated_at.as_deref()?.chars().filter(char::is_ascii_digit).take(14).collect();
        (digits.len() >= 8).then(|| format!("{digits:0<14}"))
    }
    stamp(a) > stamp(b)
}

/// A file name a catalogue may list: one plain name, no folder.
fn usable_file_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 255 && !name.contains(['/', '\\']) && !name.chars().any(char::is_control)
}

/// Parses a catalogue JSON document and drops entries with invalid IDs.
pub fn parse_and_sanitize_catalogue(bytes: &[u8]) -> Result<Catalogue, String> {
    let mut cat: Catalogue =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid mod catalogue JSON: {e}"))?;
    cat.mods
        .retain(|entry| bfe_content::mods::validate_mod_id(&entry.id).is_ok() && !entry.name.trim().is_empty());
    for entry in &mut cat.mods {
        entry.sha256 = entry
            .sha256
            .take()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| is_valid_sha256(s));
        if !entry.size_bytes.is_finite() || entry.size_bytes < 0.0 {
            entry.size_bytes = 0.0;
        }
        entry.md5 = entry
            .md5
            .take()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        entry.requires.retain(|id| bfe_content::mods::validate_mod_id(id).is_ok());
        entry.provides.retain(|id| bfe_content::mods::validate_mod_id(id).is_ok());
        entry.listed_size_bytes = entry.listed_size_bytes.filter(|s| s.is_finite() && *s >= 0.0).map(f64::trunc);
        entry.file_names.retain(|name| usable_file_name(name));
        entry.file_names.truncate(16);
        entry.parts.retain(|part| !part.name.trim().is_empty());
        entry.parts.truncate(16);
        for part in &mut entry.parts {
            part.name = part.name.trim().chars().filter(|c| !c.is_control()).take(80).collect();
            part.file_names.retain(|name| usable_file_name(name));
            part.file_names.truncate(16);
            part.listed_size_bytes = part.listed_size_bytes.filter(|s| s.is_finite() && *s >= 0.0).map(f64::trunc);
            part.sha256 = part.sha256.take().map(|s| s.trim().to_ascii_lowercase()).filter(|s| is_valid_sha256(s));
            part.md5 = part
                .md5
                .take()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
            part.identify = part.identify.take().and_then(CatalogueIdentify::sanitized);
        }
        entry.identify = entry.identify.take().and_then(CatalogueIdentify::sanitized);
        entry.support = entry.support.take().map(|s| s.trim().to_ascii_lowercase()).filter(|s| s == "now" || s == "later");
        entry.support_note = entry
            .support_note
            .take()
            .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(120).collect::<String>())
            .filter(|s| !s.is_empty());
        match entry.supported_from_level {
            Some(level) if CATALOGUE_LEVEL >= level => {
                entry.support = Some("now".to_string());
                entry.support_note = None;
            }
            Some(_) => {
                entry.support = Some("later".to_string());
                entry.support_note = Some(UPDATE_NOTE.to_string());
            }
            None => {}
        }
    }
    Ok(cat)
}

/// A browser may add a copy number just before the extension when saving a duplicate.
pub(crate) fn matches_file_name(name: &str, listed: &str) -> bool {
    if name.eq_ignore_ascii_case(listed) {
        return true;
    }
    let (Some((stem, ext)), Some((expected, suffix))) = (name.rsplit_once('.'), listed.rsplit_once('.')) else {
        return false;
    };
    let Some((base, digits)) = stem.strip_suffix(')').and_then(|s| s.rsplit_once('(')) else { return false };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        && ext.eq_ignore_ascii_case(suffix) && base.trim_end_matches(' ').eq_ignore_ascii_case(expected)
}

impl CatalogueEntry {
    /// The main ZIP's published name and internal release. Its page title is `version`.
    pub fn main_zip(&self) -> Option<(&str, &str)> {
        let [file] = self.file_names.as_slice() else { return None };
        let release = self.main_zip_release.as_deref()?.trim();
        (!release.is_empty() && !self.version.trim().is_empty() && self.parts.iter().any(|p| !p.optional)
            && Path::new(file).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) && !self.is_one_click())
            .then_some((file, release))
    }

    /// Required names keep their one-based package positions even across optional slots.
    pub(crate) fn required_part_names(&self) -> Vec<String> {
        let count = self.parts.iter().rposition(|p| !p.optional).map_or(0, |i| i + 1);
        self.parts[..count].iter().map(|p| if p.optional { String::new() } else { p.name.clone() }).collect()
    }

    /// Whether the entry belongs in Featured (`featured` absent or true).
    pub fn is_featured(&self) -> bool {
        self.featured != Some(false)
    }

    /// The size a file of this mod should have: the pinned size, else the size its host lists.
    pub fn expected_size_bytes(&self) -> Option<f64> {
        if self.size_bytes > 0.0 {
            Some(self.size_bytes)
        } else {
            self.listed_size_bytes.filter(|s| *s > 0.0)
        }
    }

    /// Which of the entry's parts (1 for the first) a file named `file_name` is, by the names
    /// the catalogue lists for its parts.
    pub fn part_of(&self, file_name: &str) -> Option<u32> {
        let index = self.parts.iter().position(|p| p.file_names.iter().any(|n| n.eq_ignore_ascii_case(file_name)))
            .or_else(|| self.parts.iter().position(|p| p.file_names.iter().any(|n| matches_file_name(file_name, n))))?;
        u32::try_from(index + 1).ok()
    }

    /// Which of the entry's parts a package's file is by what the catalogue says of its parts:
    /// a listed name, else the part's `identify` (its archive's name, its title's words, a name
    /// pattern). `None` when no part says so.
    pub fn part_known_as(&self, file_name: &str, title: Option<&str>, archive: Option<&str>) -> Option<u32> {
        if let Some(part) = self.part_of(file_name) {
            return Some(part);
        }
        let said = Said {
            kind: SaidKind::Part,
            title: title.map(str::to_string),
            archive: archive.map(str::to_string),
            ..Said::default()
        };
        let index = self
            .parts
            .iter()
            .position(|p| p.identify.as_ref().is_some_and(|id| id.knows(&said) || id.names(file_name)))?;
        u32::try_from(index + 1).ok()
    }

    /// Whether `file_name` is one the catalogue lists for the mod or one of its parts.
    fn lists(&self, file_name: &str) -> bool {
        self.file_names.iter().any(|n| matches_file_name(file_name, n)) || self.part_of(file_name).is_some()
    }

    /// Whether a download named `name` that says `said` of itself is this mod's, and how:
    /// `Some(by_content, part)`. Content first (a part's description, an installer's product
    /// name, the names in an archive), else a listed name, else a name pattern; a program or a
    /// part archive known only by a pattern must also read as one. Size is never asked.
    fn recognise(&self, name: &str, said: &Said) -> Option<(bool, Option<u32>)> {
        let program_or_part = is_program_or_part(name);
        // A mod of its own can be named after this one or hold a file that is. It is added
        // as itself, not taken for a package of installers it does not hold.
        if self.main_zip().is_some() && said.kind == SaidKind::Archive && !self.lists(name)
            && (said.names.iter().any(|n| package::is_game_file(n))
                || !said.names.iter().any(|n| is_program_or_part(n) || self.lists(n))) {
            return None;
        }
        let identify = self.identify.as_ref();
        let content = identify.is_some_and(|id| id.knows(said))
            || (said.kind == SaidKind::Archive && said.names.iter().any(|inner| self.lists(inner)));
        let patterned = identify.is_some_and(|id| id.names(name)) && (!program_or_part || said.is_package_file());
        if !(content || self.lists(name) || patterned) {
            return None;
        }
        Some((content, self.part_for(name, said)))
    }

    /// The part a download is: a program's or a part's own number (its title, then its name),
    /// else the part the catalogue knows it as. `None` for a download of the whole package.
    fn part_for(&self, name: &str, said: &Said) -> Option<u32> {
        if said.is_package_file() {
            let own = said.title.as_deref().and_then(installer::part_number).or_else(|| installer::part_number(name));
            if own.is_some() {
                return own;
            }
        }
        self.part_known_as(name, said.title.as_deref(), said.archive.as_deref())
    }

    /// The name of the entry's part `part` (1 for the first).
    pub fn part_name(&self, part: u32) -> Option<&str> {
        let index = usize::try_from(part).ok()?.checked_sub(1)?;
        self.parts.get(index).map(|p| p.name.as_str())
    }

    /// The name of the entry's part that knows a package's file ([`Self::part_known_as`]).
    pub fn listed_name(&self, file_name: &str, title: Option<&str>, archive: Option<&str>) -> Option<String> {
        self.part_known_as(file_name, title, archive).and_then(|n| self.part_name(n)).map(str::to_string)
    }

    /// What a download is or holds by the parts' identities ([`part_keys`]), as far as what it
    /// says of itself and its names tell; empty when they tell nothing.
    fn keys_of(&self, name: &str, said: &Said) -> Vec<String> {
        let mut keys = BTreeSet::new();
        if said.is_package_file() {
            let title = said.title.as_deref();
            let own = title.and_then(installer::part_number).or_else(|| installer::part_number(name));
            let listed = self.listed_name(name, title, said.archive.as_deref());
            keys.extend(part_keys(own, said.archive.as_deref(), listed.as_deref()));
        } else {
            keys.extend(part_keys(None, None, self.listed_name(name, None, None).as_deref()));
            for inner in said.names.iter().filter(|n| {
                let lower = n.to_ascii_lowercase();
                NAME_ONLY_ENDINGS.iter().any(|end| lower.ends_with(end))
            }) {
                let listed = self.listed_name(inner, Some(inner), None);
                keys.extend(part_keys(installer::part_number(inner), None, listed.as_deref()));
            }
        }
        keys.into_iter().collect()
    }

    /// The parts an archive's programs and part archives are, by their names.
    fn parts_named(&self, names: &[String]) -> Vec<u32> {
        let mut parts: Vec<u32> = names
            .iter()
            .filter(|n| {
                let lower = n.to_ascii_lowercase();
                NAME_ONLY_ENDINGS.iter().any(|end| lower.ends_with(end))
            })
            .filter_map(|n| installer::part_number(n).or_else(|| self.part_known_as(n, Some(n), None)))
            .collect();
        parts.sort_unstable();
        parts.dedup();
        parts
    }
}

/// Whether a file of `size` is within 2 percent of an expected size, when one is known
/// (a host's listed size changes a little when a file is published again under its name).
fn near_size(size: f64, expected: Option<f64>) -> bool {
    expected.is_none_or(|e| (size - e).abs() <= e * 0.02)
}

/// A file in a folder the player downloads into that is a catalogue mod's (the manager's
/// Downloads watch).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadMatch {
    pub entry_id: String,
    pub path: PathBuf,
    #[serde(serialize_with = "bfe_content::mods::serialize_whole_f64")]
    pub size_bytes: f64,
    /// Matched by what it says of itself or by its name (else by its size alone).
    pub by_name: bool,
    /// Matched by what it says of itself ([`CatalogueIdentify`]).
    pub by_content: bool,
    /// The part of a mod published in several files this one is (1 for the first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
    /// The package's version, when the file says it (a part's description).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The parts an archive's files are, by their names (for an archive holding several).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts_inside: Vec<u32>,
    /// What parts it is or holds, by their identities ([`part_keys`]), when it tells.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
}

/// A package part's identities, whatever number an install gives it: the part number its
/// package gives it (`part 2`), its archive's name in the package (`archive sides.7z`) and, for a
/// part its package does not number (an add-on), the catalogue part that knows it (`listed
/// Umbara DLC`). A new part replaces an installed one when they share one; so a package's own
/// part 4 is never the catalogue's add-on that happens to be listed fourth.
pub fn part_keys(own: Option<u32>, archive: Option<&str>, listed: Option<&str>) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(n) = own {
        keys.push(format!("part {n}"));
    }
    if let Some(archive) = archive.map(str::trim).filter(|a| !a.is_empty()) {
        keys.push(format!("archive {}", archive.to_ascii_lowercase()));
    }
    if own.is_none() {
        if let Some(listed) = listed {
            keys.push(format!("listed {listed}"));
        }
    }
    keys
}

/// Archive endings a mod's file is published with.
const DOWNLOAD_ENDINGS: [&str; 3] = [".zip", ".7z", ".rar"];

/// Endings of an installer program and of a package's part archives: such a download is never
/// matched by its size alone.
const NAME_ONLY_ENDINGS: [&str; 2] = [".exe", ".bin"];

fn is_program_or_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    NAME_ONLY_ENDINGS.iter().any(|end| lower.ends_with(end))
}

/// The files directly in `dir` that are catalogue mods' page downloads (a browser's partial
/// download is passed over): known by what the file says of itself (an entry's `identify`: a
/// part's description, an installer's product name, the names in an archive), by one of an
/// entry's or its parts' `file_names` (without regard to case), or by an `identify` name
/// pattern; else, for an entry with no names, an archive within 2 percent of its expected
/// size. Size never turns down a name or content match. An installer program or part archive
/// matched by a pattern alone must read as one (a lookalike name is not enough). Each file
/// matches at most one entry. Only a few small parts of each file are read; nothing is run.
pub fn match_downloads(dir: &Path, catalogue: &Catalogue) -> Vec<DownloadMatch> {
    let Ok(read) = fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    paths.sort();
    paths.iter().filter_map(|path| match_download(path, &catalogue.mods)).collect()
}

/// Which of `entries` the file at `path` is a page download of, by the rules of
/// [`match_downloads`]; `None` for a folder, a partial download or any other file.
pub fn match_download(path: &Path, entries: &[CatalogueEntry]) -> Option<DownloadMatch> {
    let meta = fs::metadata(path).ok().filter(|m| m.is_file())?;
    let name = path.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    DOWNLOAD_ENDINGS.iter().chain(&NAME_ONLY_ENDINGS).any(|end| lower.ends_with(end)).then_some(())?;
    let size = meta.len() as f64;
    let said = identify::read(path);
    let program = NAME_ONLY_ENDINGS.iter().any(|end| lower.ends_with(end));
    // An entry that knows the file by what it says comes before one that knows only its name.
    let known: Vec<(&CatalogueEntry, bool, Option<u32>)> =
        entries.iter().filter_map(|entry| entry.recognise(name, &said).map(|(content, part)| (entry, content, part))).collect();
    let (entry, by_name, by_content, part) = known
        .iter()
        .find(|k| k.1)
        .or(known.first())
        .map(|&(entry, content, part)| (entry, true, content, part))
        .or_else(|| {
            entries
                .iter()
                .find(|e| {
                    !program
                        && e.file_names.is_empty()
                        && e.parts.is_empty()
                        && e.identify.is_none()
                        && e.expected_size_bytes().is_some()
                        && near_size(size, e.expected_size_bytes())
                })
                .map(|e| (e, false, false, None))
        })?;
    let parts_inside = if said.kind == SaidKind::Archive { entry.parts_named(&said.names) } else { Vec::new() };
    let keys = entry.keys_of(name, &said);
    Some(DownloadMatch {
        entry_id: entry.id.clone(),
        path: path.to_path_buf(),
        size_bytes: size,
        by_name,
        by_content,
        part,
        version: said.version,
        parts_inside,
        keys,
    })
}

fn build_http_agent(timeout_secs: u32) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs.into())))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    bfe_online::http::agent(config)
}

fn resolve_redirect_url(base: &str, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return Ok(loc.to_string());
    }
    if let Some(rest) = loc.strip_prefix("//") {
        let scheme = base.split_once("://").map(|(s, _)| s).unwrap_or("https");
        return Ok(format!("{scheme}://{rest}"));
    }
    let (scheme, after) = base
        .split_once("://")
        .ok_or_else(|| "Invalid base URL during redirect.".to_string())?;
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    if loc.starts_with('/') {
        Ok(format!("{scheme}://{authority}{loc}"))
    } else {
        let prefix = match base.rsplit_once('/') {
            Some((p, _)) if p.len() > scheme.len() + 3 => p,
            _ => base,
        };
        Ok(format!("{prefix}/{loc}"))
    }
}

/// Opens a GET response following up to `MAX_REDIRECTS`, validating every hop
/// through [`validate_url`].
fn open_https_get(
    url: &str,
    timeout_secs: u32,
    allow_loopback: bool,
) -> Result<(ureq::http::Response<ureq::Body>, Option<f64>), String> {
    let agent = build_http_agent(timeout_secs);
    let mut current = validate_url(url, allow_loopback)?;
    for _ in 0..=MAX_REDIRECTS {
        let response = agent
            .get(&current)
            .header("User-Agent", "BattlefrontEternal-Mods/1")
            .call()
            .map_err(|e| format!("Network request failed: {e}"))?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
            else {
                return Err(format!("Redirect response ({status}) missing Location header."));
            };
            let next = resolve_redirect_url(&current, loc)?;
            current = validate_url(&next, allow_loopback)?;
            continue;
        }
        if status != 200 {
            return Err(format!("Server returned HTTP {status}."));
        }
        let content_len = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.0);
        return Ok((response, content_len));
    }
    Err("Too many HTTP redirects.".to_string())
}

/// Fetches the remote catalogue, caches it under `<mods_dir>/cache/catalogue.json`,
/// and falls back gracefully to the cached or bundled catalogue on network errors.
pub fn fetch_catalogue_with(
    mods_dir: &Path,
    url: &str,
    allow_loopback: bool,
) -> Result<CatalogueFetchResult, String> {
    validate_url(url, allow_loopback)?;
    match fetch_catalogue_remote(mods_dir, url, allow_loopback) {
        Ok(catalogue) => Ok(CatalogueFetchResult {
            catalogue: not_older_than_bundled(catalogue),
            from_remote: true,
            warning: None,
        }),
        Err(err) => Ok(CatalogueFetchResult {
            catalogue: load_cached_catalogue(mods_dir),
            from_remote: false,
            warning: Some(format!("Using cached mod catalogue ({err}).")),
        }),
    }
}

fn fetch_catalogue_remote(
    mods_dir: &Path,
    url: &str,
    allow_loopback: bool,
) -> Result<Catalogue, String> {
    let (mut response, content_len) = open_https_get(url, 15, allow_loopback)?;
    if content_len.is_some_and(|n| n > f64::from(MAX_CATALOGUE_BYTES)) {
        return Err("Mod catalogue exceeds size limit (4 MB).".to_string());
    }
    let cap = MAX_CATALOGUE_BYTES.saturating_add(1);
    let mut raw = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(cap.into())
        .read_to_end(&mut raw)
        .map_err(|e| format!("Failed reading mod catalogue: {e}"))?;
    if raw.len() > MAX_CATALOGUE_BYTES as usize {
        return Err("Mod catalogue exceeds size limit (4 MB).".to_string());
    }
    let catalogue = parse_and_sanitize_catalogue(&raw)?;
    let cache_path = catalogue_cache_path(mods_dir);
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = cache_path.with_extension(format!("{}.tmp", random_hex_suffix()));
    if fs::write(&tmp, &raw).is_ok() {
        let _ = fs::rename(&tmp, &cache_path);
    }
    Ok(catalogue)
}

/// Detects an image file extension from magic bytes (PNG, JPEG, WebP).
fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        Some("png")
    } else if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        Some("jpg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Largest card picture accepted, in pixels on a side.
const MAX_PICTURE_SIDE: u32 = 4096;

/// A WebP picture re-encoded as PNG, so the menus only ever read PNG or JPEG.
pub(crate) fn webp_as_png(data: &[u8]) -> Result<Vec<u8>, String> {
    let bad = |e: &dyn std::fmt::Display| format!("The mod picture is not a readable WebP image ({e}).");
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(data)).map_err(|e| bad(&e))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width > MAX_PICTURE_SIDE || height > MAX_PICTURE_SIDE {
        return Err("The mod picture is too large.".to_string());
    }
    let alpha = decoder.has_alpha();
    let size = decoder.output_buffer_size().ok_or_else(|| "The mod picture is too large.".to_string())?;
    let mut pixels = vec![0u8; size];
    decoder.read_image(&mut pixels).map_err(|e| bad(&e))?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(if alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| bad(&e))?;
    writer.write_image_data(&pixels).map_err(|e| bad(&e))?;
    writer.finish().map_err(|e| bad(&e))?;
    Ok(out)
}

/// A card picture [`fetch_picture_with`] saved earlier, found without the network.
pub fn saved_picture(mods_dir: &Path, url: &str, allow_loopback: bool) -> Option<PathBuf> {
    let clean_url = validate_url(url, allow_loopback).ok()?;
    let url_hash = hex_encode(&Sha256::digest(clean_url.as_bytes()));
    saved_picture_named(&mods_dir.join("cache").join("images"), &url_hash)
}

fn saved_picture_named(images_dir: &Path, url_hash: &str) -> Option<PathBuf> {
    ["png", "jpg"].into_iter().map(|ext| images_dir.join(format!("{url_hash}.{ext}"))).find(|p| p.is_file())
}

/// Fetches and caches a card picture under `<mods_dir>/cache/images/<sha256>.<ext>`.
pub fn fetch_picture_with(
    mods_dir: &Path,
    url: &str,
    cancel: &CancelToken,
    allow_loopback: bool,
) -> Result<PathBuf, String> {
    let clean_url = validate_url(url, allow_loopback)?;
    let url_hash = hex_encode(&Sha256::digest(clean_url.as_bytes()));
    let images_dir = mods_dir.join("cache").join("images");
    if let Some(saved) = saved_picture_named(&images_dir, &url_hash) {
        return Ok(saved);
    }
    if cancel.is_cancelled() {
        return Err(CANCELLED_MSG.to_string());
    }
    let (mut response, content_len) = open_https_get(&clean_url, 15, allow_loopback)?;
    if content_len.is_some_and(|n| n > f64::from(MAX_PICTURE_BYTES)) {
        return Err("Mod picture exceeds size limit (8 MB).".to_string());
    }
    let mut reader = response.body_mut().as_reader();
    let mut data = Vec::new();
    let mut buf = [0u8; 32768];
    loop {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Failed downloading mod picture: {e}"))?;
        if n == 0 {
            break;
        }
        if data.len().saturating_add(n) > MAX_PICTURE_BYTES as usize {
            return Err("Mod picture exceeds size limit (8 MB).".to_string());
        }
        data.extend_from_slice(&buf[..n]);
    }
    let mut ext = detect_image_ext(&data)
        .ok_or_else(|| "Downloaded picture is not a valid PNG, JPEG, or WebP image.".to_string())?;
    if ext == "webp" {
        data = webp_as_png(&data)?;
        ext = "png";
    }
    fs::create_dir_all(&images_dir)
        .map_err(|e| format!("Failed creating {}: {e}", images_dir.display()))?;
    let dest = images_dir.join(format!("{url_hash}.{ext}"));
    let tmp = images_dir.join(format!(".{url_hash}.{}.part", random_hex_suffix()));
    fs::write(&tmp, &data).map_err(|e| format!("Failed saving cached picture: {e}"))?;
    if let Err(e) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed finalizing cached picture: {e}"));
    }
    Ok(dest)
}

/// Downloads a mod archive over HTTPS into `dest`, streaming SHA-256 verification,
/// size cap enforcement, honest progress with ETA, and cooperative cancellation.
///
/// Writes to a sibling `.part` file and renames atomically only after the
/// download completes and matches `expected_sha256` (when provided). Returns
/// `(final_path, bytes_written, sha256_hex)`.
#[allow(clippy::too_many_arguments)]
pub fn download_file_verified(
    url: &str,
    dest: &Path,
    mod_id: Option<&str>,
    expected_sha256: Option<&str>,
    expected_size_bytes: Option<f64>,
    max_bytes: f64,
    allow_loopback: bool,
    cancel: &CancelToken,
    mut on_progress: impl FnMut(&ModInstallProgress),
) -> Result<(PathBuf, f64, String), String> {
    download_file_verified_inner(
        url,
        dest,
        mod_id,
        expected_sha256,
        expected_size_bytes,
        max_bytes,
        allow_loopback,
        cancel,
        &mut on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_file_verified_inner(
    url: &str,
    dest: &Path,
    mod_id: Option<&str>,
    expected_sha256: Option<&str>,
    expected_size_bytes: Option<f64>,
    max_bytes: f64,
    allow_loopback: bool,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(&ModInstallProgress),
) -> Result<(PathBuf, f64, String), String> {
    let clean_url = validate_url(url, allow_loopback)?;
    let expected_hash = match expected_sha256 {
        Some(h) => {
            let lower = h.trim().to_ascii_lowercase();
            if !is_valid_sha256(&lower) {
                return Err("Invalid expected SHA-256 hash.".to_string());
            }
            Some(lower)
        }
        None => None,
    };
    let cap = max_bytes.clamp(1024.0, MAX_DOWNLOAD_BYTES);
    if cancel.is_cancelled() {
        return Err(CANCELLED_MSG.to_string());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }

    let (mut response, content_len) = open_https_get(&clean_url, 120, allow_loopback)?;
    if content_len.is_some_and(|n| n > cap) {
        return Err(format!(
            "Download exceeds the maximum allowed size ({}).",
            crate::mods::size_text(cap)
        ));
    }
    let total_bytes = content_len
        .or(expected_size_bytes.filter(|n| n.is_finite() && *n > 0.0))
        .unwrap_or(0.0);
    if total_bytes > 0.0 {
        if let Some(parent) = dest.parent() {
            check_free_space(parent, total_bytes)?;
        }
    }

    let part_path = dest.with_file_name(format!(
        ".{}.{}.part",
        dest.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("download"),
        random_hex_suffix()
    ));

    let started = Instant::now();
    let result = (|| -> Result<(f64, String), String> {
        let mut out = File::create(&part_path)
            .map_err(|e| format!("Failed creating download file: {e}"))?;
        let mut reader = response.body_mut().as_reader();
        let mut hasher = Sha256::new();
        let mut done = 0.0;
        let mut buf = [0u8; 65536];

        on_progress(&ModInstallProgress {
            mod_id: mod_id.map(str::to_string),
            phase: ModInstallPhase::Downloading,
            phase_label: "Downloading mod".to_string(),
            detail: clean_url.clone(),
            nothing_to_prepare: false,
            done_bytes: 0.0,
            total_bytes,
            fraction: 0.0,
            eta_seconds: None,
        });

        loop {
            if cancel.is_cancelled() {
                return Err(CANCELLED_MSG.to_string());
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Download interrupted: {e}"))?;
            if n == 0 {
                break;
            }
            done += n as f64;
            if done > cap {
                return Err(format!(
                    "Download exceeded the maximum allowed size ({}).",
                    crate::mods::size_text(cap)
                ));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|e| format!("Failed writing download: {e}"))?;

            let elapsed = started.elapsed().as_secs_f64();
            let fraction = if total_bytes > 0.0 {
                (done / total_bytes).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let eta_seconds = if total_bytes > done && elapsed >= 0.5 && done > 0.0 {
                Some((total_bytes - done) / (done / elapsed))
            } else {
                None
            };
            on_progress(&ModInstallProgress {
                mod_id: mod_id.map(str::to_string),
                phase: ModInstallPhase::Downloading,
                phase_label: "Downloading mod".to_string(),
                detail: clean_url.clone(),
                nothing_to_prepare: false,
                done_bytes: done,
                total_bytes,
                fraction,
                eta_seconds,
            });
        }
        out.flush()
            .map_err(|e| format!("Failed flushing download: {e}"))?;

        on_progress(&ModInstallProgress {
            mod_id: mod_id.map(str::to_string),
            phase: ModInstallPhase::Verifying,
            phase_label: "Verifying checksum".to_string(),
            detail: String::new(),
            nothing_to_prepare: false,
            done_bytes: done,
            total_bytes: total_bytes.max(done),
            fraction: 1.0,
            eta_seconds: Some(0.0),
        });

        let actual_hash = hex_encode(&hasher.finalize());
        if let Some(expected) = &expected_hash {
            if &actual_hash != expected {
                return Err(format!(
                    "Downloaded mod checksum mismatch (expected {expected}, got {actual_hash})."
                ));
            }
        }
        fs::rename(&part_path, dest)
            .map_err(|e| format!("Failed moving download into place: {e}"))?;
        Ok((done, actual_hash))
    })();

    if result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    let (written, sha) = result?;
    Ok((dest.to_path_buf(), written, sha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_picture_fetched_before_is_found_without_the_network() {
        let dir = std::env::temp_dir().join(format!("bfe-saved-picture-{}-{}", std::process::id(), random_hex_suffix()));
        let url = "https://mods.example.org/card.png";
        assert_eq!(saved_picture(&dir, url, false), None, "nothing fetched yet");
        let images = dir.join("cache").join("images");
        fs::create_dir_all(&images).unwrap();
        let kept = images.join(format!("{}.jpg", hex_encode(&Sha256::digest(url.as_bytes()))));
        fs::write(&kept, b"invented").unwrap();
        assert_eq!(saved_picture(&dir, url, false), Some(kept));
        assert_eq!(saved_picture(&dir, "http://mods.example.org/card.png", false), None, "https only");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_catalogue_ships_the_websites_twenty_featured_mods_with_credit_and_pages() {
        let cat = bundled_catalogue();
        assert_eq!(cat.schema, 1);
        assert_eq!(cat.mods.len(), 20);
        let swbf1 = cat.mods.iter().filter(|m| m.game == GameFamily::Swbf1).count();
        let swbf2 = cat.mods.iter().filter(|m| m.game == GameFamily::Swbf2).count();
        assert_eq!((swbf1, swbf2), (10, 10));
        for entry in &cat.mods {
            assert!(entry.is_featured(), "{} must be featured", entry.id);
            assert!(!entry.name_quoted, "{} should show its title directly", entry.id);
            assert!(!entry.authors.is_empty(), "{} needs authors", entry.id);
            let page = entry.page_url.as_deref().expect("page_url");
            assert!(validate_url(page, false).is_ok(), "{} invalid page_url", entry.id);
            if let Some(lic) = &entry.licence {
                assert!(!lic.to_ascii_lowercase().contains("before featuring"), "{} stale hold note", entry.id);
            }
        }
        assert!(cat.mods.iter().any(|m| m.id == "swbf2-bf3-legacy"));
        assert!(cat.mods.iter().any(|m| m.id == "swbf2-tatooine-at-war"));
    }

    // A client at or above an entry's catalogue level reads it as supported, one below shows it
    // as coming with the update note, a level that is not a whole number is passed over, and an
    // entry with no level reads as it says. The built-in entry of Harrisonfog's package says
    // "later" with the update note to clients from before levels, and this client reads it as
    // supported.
    #[test]
    fn an_entry_reads_as_supported_from_its_catalogue_level() {
        let json = serde_json::json!({"schema": 1, "mods": [
            {"id": "swbf2-at-level", "game": "swbf2", "name": "At Level", "support": "later", "support_note": UPDATE_NOTE,
             "supported_from_level": CATALOGUE_LEVEL},
            {"id": "swbf2-below", "game": "swbf2", "name": "Below", "support": "later", "supported_from_level": 1},
            {"id": "swbf2-above", "game": "swbf2", "name": "Above", "support": "now", "supported_from_level": CATALOGUE_LEVEL + 1},
            {"id": "swbf2-bad-level", "game": "swbf2", "name": "Bad Level", "support": "later", "support_note": "the RAR reader",
             "supported_from_level": "two"},
            {"id": "swbf2-negative", "game": "swbf2", "name": "Negative", "support": "now", "supported_from_level": -1},
            {"id": "swbf2-half", "game": "swbf2", "name": "Half", "supported_from_level": 1.5},
            {"id": "swbf2-no-level", "game": "swbf2", "name": "No Level", "support": "later", "support_note": "the RAR reader"}]});
        let cat = parse_and_sanitize_catalogue(json.to_string().as_bytes()).unwrap();
        let read: Vec<(&str, Option<&str>, Option<&str>)> =
            cat.mods.iter().map(|m| (m.id.as_str(), m.support.as_deref(), m.support_note.as_deref())).collect();
        assert_eq!(read, [
            ("swbf2-at-level", Some("now"), None),
            ("swbf2-below", Some("now"), None),
            ("swbf2-above", Some("later"), Some(UPDATE_NOTE)),
            ("swbf2-bad-level", Some("later"), Some("the RAR reader")),
            ("swbf2-negative", Some("now"), None),
            ("swbf2-half", None, None),
            ("swbf2-no-level", Some("later"), Some("the RAR reader")),
        ]);
        assert_eq!(cat.mods.iter().filter(|m| m.supported_from_level.is_some()).count(), 3);

        let raw: serde_json::Value = serde_json::from_str(BUNDLED_CATALOGUE_JSON).unwrap();
        let package = raw["mods"].as_array().unwrap().iter().find(|m| m["id"] == "swbf2-bf2-remaster-harrisonfog").unwrap();
        assert_eq!((&package["support"], &package["support_note"]), (&serde_json::json!("later"), &serde_json::json!(UPDATE_NOTE)));
        assert_eq!(package["supported_from_level"], 2);
        let bundled = bundled_catalogue();
        for id in ["swbf2-conversion-pack", "swbf2-dark-times-ii", "swbf2-bf3-legacy"] {
            let entry = bundled.mods.iter().find(|m| m.id == id).unwrap();
            assert_eq!(entry.supported_from_level, Some(3));
            assert_eq!(entry.support.as_deref(), Some("now"));
            assert_eq!(entry.test_status, CatalogueTestStatus::NotYet);
        }
        let eras = bundled.mods.iter().find(|m| m.id == "swbf2-ultimate-clone-wars").unwrap();
        assert_eq!(eras.supported_from_level, Some(3));
        assert_eq!((eras.support.as_deref(), eras.support_note.as_deref()), (Some("now"), None));
        let scarif = bundled.mods.iter().find(|m| m.id == "swbf1-scarif-beach").unwrap();
        for tested in [eras, scarif] {
            assert_eq!(tested.test_status, CatalogueTestStatus::WorksWithGaps);
            assert!(tested.tested_with.is_some());
        }
        let entry = bundled.mods.iter().find(|m| m.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        assert_eq!((entry.support.as_deref(), entry.support_note.as_deref(), entry.test_status), (Some("now"), None, CatalogueTestStatus::WorksWithGaps));
        assert_eq!(entry.required_part_names().len(), 3);
        assert_eq!(entry.part_of("BF2_Remaster_DLC_Installer_Umbara_Update (1).zip"), Some(4));
        assert!(entry.parts[3].optional);
        assert!(entry.lists("BF2_Remaster_Installer_November_Update(1).ZIP"));
        assert!(!entry.lists("BF2_Remaster_Installer_November_Update(other).zip"));
        for text in entry.gaps.iter().chain([&entry.description]) {
            assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'), "plain dashes only: {text}");
        }
    }

    #[test]
    fn the_remaster_file_page_matches_the_guide_and_can_change_online() {
        let mut cat = bundled_catalogue();
        let entry = cat.mods.iter_mut().find(|e| e.id == "swbf2-bf2-remaster-harrisonfog").unwrap();
        let guide = include_str!("../../../../docs/MODS.md");
        let (file, release) = entry.main_zip().unwrap();
        for text in [entry.version.as_str(), entry.page_url.as_deref().unwrap(), file, release, &entry.parts[3].file_names[0]] {
            assert!(guide.contains(text), "missing from the player guide: {text}");
        }
        entry.version = "A future installer".into();
        entry.main_zip_release = Some("new".into());
        entry.file_names = vec!["New.zip".into()];
        cat.updated_at = Some("2099-01-01".into());
        let online = not_older_than_bundled(parse_and_sanitize_catalogue(&serde_json::to_vec(&cat).unwrap()).unwrap());
        let next = online.mods.iter().find(|e| e.version == "A future installer").unwrap();
        assert_eq!(next.main_zip(), Some(("New.zip", "new")));
    }

    // A client never runs on a catalogue older than the one built in: a cache published before it
    // (or with no readable date) gives way to the built-in list, one published since is used.
    #[test]
    fn a_catalogue_older_than_the_built_in_one_is_passed_over() {
        let dated = |at: Option<&str>| Catalogue { updated_at: at.map(str::to_string), ..Catalogue::default() };
        assert!(published_later(&dated(Some("2026-12-10T00:00:01Z")), &dated(Some("2026-12-10T00:00:00Z"))));
        assert!(published_later(&dated(Some("2026-12-10")), &dated(Some("2026-11-30T23:59:59Z"))));
        assert!(!published_later(&dated(Some("2026-11-30T05:05:00.000Z")), &dated(Some("2026-11-30T05:05:00Z"))), "the same moment");
        assert!(published_later(&dated(Some("2026-01-01")), &dated(None)));
        assert!(published_later(&dated(Some("2026-01-01")), &dated(Some("soon"))));
        assert!(!published_later(&dated(None), &dated(Some("2026-01-01"))));

        let bundled = bundled_catalogue();
        assert!(bundled.updated_at.is_some());
        let dir = std::env::temp_dir().join(format!("bfe-catalogue-age-{}-{}", std::process::id(), random_hex_suffix()));
        let cache = catalogue_cache_path(&dir);
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let cached = |at: &str| {
            serde_json::json!({"schema": 1, "updated_at": at, "mods": [{"id": "swbf2-cached", "game": "swbf2", "name": "Cached"}]})
                .to_string()
        };
        // The website's list before this release.
        fs::write(&cache, cached("2026-11-30T05:05:00Z")).unwrap();
        assert_eq!(load_cached_catalogue(&dir), bundled, "a cache from before this client");
        fs::write(&cache, cached("2099-01-01T00:00:00Z")).unwrap();
        assert_eq!(load_cached_catalogue(&dir).mods[0].id, "swbf2-cached", "a cache published since");
        fs::write(&cache, cached("")).unwrap();
        assert_eq!(load_cached_catalogue(&dir), bundled, "a cache with no date");
        let _ = fs::remove_dir_all(&dir);
    }
}
