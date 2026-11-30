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
use crate::mods::{CancelToken, ModInstallPhase, ModInstallProgress};

/// Default remote catalogue URL hosted on battlefronteternal.com.
pub const DEFAULT_CATALOGUE_URL: &str = "https://battlefronteternal.com/mods/catalog.json";

/// Bundled fallback catalogue shipped with the client.
pub const BUNDLED_CATALOGUE_JSON: &str = include_str!("catalog.json");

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
    /// The size the mod's host lists for its file when no SHA-256 is pinned (the card says
    /// "about"); a page download of about this size is recognised in Downloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_size_bytes: Option<f64>,
    /// The names the mod's file is published under, to recognise a page download in Downloads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_names: Vec<String>,
    /// `now` when this engine plays the mod today, `later` when it waits for something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
    /// What a `later` mod waits for (the card: "Coming: needs <note>").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_note: Option<String>,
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

/// Loads the cached catalogue if present and valid, otherwise the bundled fallback.
pub fn load_cached_catalogue(mods_dir: &Path) -> Catalogue {
    let path = catalogue_cache_path(mods_dir);
    if let Ok(raw) = bfe_content::files::read_file(&path, MAX_CATALOGUE_BYTES) {
        if let Ok(cat) = parse_and_sanitize_catalogue(&raw) {
            return cat;
        }
    }
    bundled_catalogue()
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
        entry.listed_size_bytes = entry.listed_size_bytes.filter(|s| s.is_finite() && *s >= 0.0).map(f64::trunc);
        entry.file_names.retain(|name| {
            !name.trim().is_empty() && name.len() <= 255 && !name.contains(['/', '\\']) && !name.chars().any(char::is_control)
        });
        entry.file_names.truncate(16);
        entry.support = entry.support.take().map(|s| s.trim().to_ascii_lowercase()).filter(|s| s == "now" || s == "later");
        entry.support_note = entry
            .support_note
            .take()
            .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(120).collect::<String>())
            .filter(|s| !s.is_empty());
    }
    Ok(cat)
}

impl CatalogueEntry {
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
    /// Matched by one of the entry's `file_names` (else by its size alone).
    pub by_name: bool,
}

/// Archive endings a mod's file is published with.
const DOWNLOAD_ENDINGS: [&str; 3] = [".zip", ".7z", ".rar"];

/// The files directly in `dir` that are catalogue mods' page downloads: a finished archive
/// (a browser's partial download is passed over) named as one of an entry's `file_names`
/// (without regard to case; its size within 2 percent of the expected size when one is known),
/// else, for an entry with no names, an archive within 2 percent of its expected size. Each
/// file matches at most one entry, a name match first. Nothing is read but names and sizes.
pub fn match_downloads(dir: &Path, catalogue: &Catalogue) -> Vec<DownloadMatch> {
    let Ok(read) = fs::read_dir(dir) else { return Vec::new() };
    let near = |size: f64, expected: Option<f64>| expected.is_none_or(|e| (size - e).abs() <= e * 0.02);
    let mut out = Vec::new();
    let mut files: Vec<(String, PathBuf, f64)> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let lower = name.to_ascii_lowercase();
            DOWNLOAD_ENDINGS.iter().any(|end| lower.ends_with(end)).then_some(())?;
            let size = e.metadata().ok()?.len() as f64;
            Some((name, e.path(), size))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path, size) in files {
        let named = catalogue.mods.iter().find(|entry| {
            entry.file_names.iter().any(|n| n.eq_ignore_ascii_case(&name)) && near(size, entry.expected_size_bytes())
        });
        let found = named.map(|e| (e, true)).or_else(|| {
            catalogue
                .mods
                .iter()
                .find(|e| e.file_names.is_empty() && e.expected_size_bytes().is_some() && near(size, e.expected_size_bytes()))
                .map(|e| (e, false))
        });
        if let Some((entry, by_name)) = found {
            out.push(DownloadMatch { entry_id: entry.id.clone(), path, size_bytes: size, by_name });
        }
    }
    out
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
            catalogue,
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
    for ext in ["png", "jpg"] {
        let candidate = images_dir.join(format!("{url_hash}.{ext}"));
        if candidate.is_file() {
            return Ok(candidate);
        }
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
    fn bundled_catalogue_ships_all_twenty_featured_mods_with_credit_and_pages() {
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
}
