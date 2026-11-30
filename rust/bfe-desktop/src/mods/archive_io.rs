//! Safe archive and directory inspection and extraction for mods.
//!
//! Supported formats:
//! - Plain directory trees
//! - ZIP / ZIP64 archives (stored, Deflate and LZMA) via `crate::archive`
//! - 7z archives via pure-Rust `sevenz-rust2` (Apache-2.0)
//! - RAR is recognised (`crate::mods::rar`) and refused with a plain message until it is read
//!
//! Every archive and directory enforces the same safety rules as content packs: no path
//! traversal, no Windows reserved device names, no symlinks or special files,
//! no encrypted entries, no duplicate or case-colliding file paths, bounded
//! file count, and bounded uncompressed bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crc32fast::Hasher as Crc32Hasher;
use sevenz_rust2::{ArchiveReader, EntryDecision, Password};

use crate::archive::{read_u16, read_u32, read_zip_entries_up_to, safe_path, ZipEntryInfo};
use crate::mods::{CancelToken, SourceFormat};

/// Maximum number of regular files accepted inside a single mod source.
pub const MAX_MOD_FILES: usize = 100_000;

/// Maximum uncompressed size accepted for a single mod source (16 GiB).
pub const MAX_MOD_BYTES: f64 = 16.0 * 1024.0 * 1024.0 * 1024.0;

/// Maximum memory dictionary/header budget passed to `sevenz-rust2` (256 MiB).
const SEVENZ_MEM_LIMIT_KB: usize = 256 * 1024;

/// Maximum bytes read from an individual header probe (e.g. `addme.script` or `mission.lvl`).
pub const MAX_PROBE_BYTES: u32 = 8 * 1024 * 1024;

/// ZIP compression methods read here: stored, Deflate and LZMA.
const ZIP_STORE: u16 = 0;
const ZIP_DEFLATE: u16 = 8;
const ZIP_LZMA: u16 = 14;

/// Largest LZMA dictionary accepted in a ZIP entry (the 7z reader's memory limit).
const MAX_LZMA_DICTIONARY: u32 = 256 * 1024 * 1024;

/// ZIP local file header signature (`PK\x03\x04`).
const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;

/// 7z signature (`7z\xBC\xAF\x27\x1C`).
const SEVENZ_MAGIC: [u8; 6] = [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];

/// RAR4 signature (`Rar!\x1A\x07\x00`).
const RAR4_MAGIC: [u8; 7] = [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00];

/// RAR5 signature (`Rar!\x1A\x07\x01\x00`).
const RAR5_MAGIC: [u8; 8] = [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];

/// Windows reparse point (symlink/junction) attribute bit.
const WIN_ATTR_REPARSE_POINT: u32 = 0x0400;

/// Plain refusal message for a mod published as an installer program.
pub const INSTALLER_MSG: &str =
    "This mod comes as an installer program. Battlefront Eternal never runs programs from a mod: \
     if the mod's page offers a .zip or .7z, add that, or add the folder the installer fills.";

/// Cancellation error sentinel message.
pub const CANCELLED_MSG: &str = "Cancelled.";

/// One normalized regular file entry discovered inside a mod source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceFileEntry {
    /// Forward-slash relative path validated by [`safe_mod_path`].
    pub rel_path: String,
    /// Uncompressed byte length (exact integer in `f64`).
    pub size_bytes: f64,
}

/// Complete validated listing of a mod archive or directory before extraction.
#[derive(Debug, Clone)]
pub struct SourceListing {
    pub format: SourceFormat,
    pub files: Vec<SourceFileEntry>,
    pub total_bytes: f64,
}

/// Normalizes a mod archive or directory entry path and validates every path
/// segment with the content-pack safety rules (`crate::archive::safe_path`).
///
/// Backslashes from Windows-created archives are converted to forward slashes,
/// and a single trailing slash marks a directory entry (returned as `Ok(None)`).
pub fn safe_mod_path(raw: &str) -> Result<Option<String>, String> {
    if raw.is_empty() || raw.len() > 1024 {
        return Err("Invalid archive path".to_string());
    }
    if raw.chars().any(|c| (c as u32) <= 0x1f || c == ':') {
        return Err("Invalid archive path".to_string());
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("Unsafe archive path: {raw}"));
    }
    if normalized.ends_with('/') {
        let trimmed = normalized.trim_end_matches('/');
        if !trimmed.is_empty() {
            safe_path(trimmed, false)?;
        }
        return Ok(None);
    }
    safe_path(&normalized, false)?;
    Ok(Some(normalized))
}

/// Detects the source container format from disk metadata and header magic bytes.
pub fn detect_source_format(path: &Path) -> Result<SourceFormat, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err("Symbolic links cannot be installed as mods.".to_string());
    }
    if meta.is_dir() {
        return Ok(SourceFormat::Directory);
    }
    if !meta.is_file() {
        return Err("Select a mod archive (.zip, .7z or .rar) or an unpacked mod folder.".to_string());
    }

    let mut file =
        File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let mut head = [0u8; 8];
    let n = file
        .read(&mut head)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;

    if (n >= 8 && head[..8] == RAR5_MAGIC) || (n >= 7 && head[..7] == RAR4_MAGIC) {
        return Ok(SourceFormat::Rar);
    }
    if n >= 6 && head[..6] == SEVENZ_MAGIC {
        return Ok(SourceFormat::SevenZip);
    }
    if n >= 4 && head[..2] == *b"PK" {
        return Ok(SourceFormat::Zip);
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "rar" => Ok(SourceFormat::Rar),
        "exe" | "msi" => Err(INSTALLER_MSG.to_string()),
        "7z" => Ok(SourceFormat::SevenZip),
        "zip" => Ok(SourceFormat::Zip),
        _ => Err(
            "Unsupported mod file format. Choose a .zip, .7z or .rar archive, or an unpacked mod folder."
                .to_string(),
        ),
    }
}

/// Checks free disk space on the destination volume before extracting `needed` bytes.
pub fn check_free_space(dir: &Path, needed: f64) -> Result<(), String> {
    let mut existing = dir;
    while !existing.exists() {
        let Some(parent) = existing.parent() else {
            return Ok(());
        };
        existing = parent;
    }
    let Some(free) = fs4::available_space(existing).ok().map(|b| b as f64) else {
        return Ok(());
    };
    let margin = 32.0 * 1024.0 * 1024.0;
    if free < needed + margin {
        return Err(format!(
            "Not enough free disk space. About {} is needed.",
            crate::mods::size_text(needed)
        ));
    }
    Ok(())
}

/// Lists and validates every entry in a mod directory, ZIP, or 7z archive
/// without extracting anything.
pub fn list_source_files(path: &Path) -> Result<SourceListing, String> {
    let format = detect_source_format(path)?;
    match format {
        SourceFormat::Directory => list_dir_files(path),
        SourceFormat::Zip => list_zip_files(path),
        SourceFormat::SevenZip => list_7z_files(path),
        SourceFormat::Rar => crate::mods::rar::list(path),
    }
}

pub(crate) fn check_unique_and_bounds(
    rel: &str,
    size_bytes: f64,
    seen_folded: &mut BTreeSet<String>,
    files: &mut Vec<SourceFileEntry>,
    total_bytes: &mut f64,
) -> Result<(), String> {
    if files.len() >= MAX_MOD_FILES {
        return Err("Mod archive contains too many files.".to_string());
    }
    let folded = rel.to_ascii_lowercase();
    if !seen_folded.insert(folded) {
        return Err(format!("Archive contains conflicting duplicate path: {rel}"));
    }
    *total_bytes += size_bytes;
    if *total_bytes > MAX_MOD_BYTES {
        return Err("Mod archive exceeds the maximum supported size (16 GB).".to_string());
    }
    files.push(SourceFileEntry {
        rel_path: rel.to_string(),
        size_bytes,
    });
    Ok(())
}

fn list_dir_files(root: &Path) -> Result<SourceListing, String> {
    let mut files = Vec::new();
    let mut seen_folded = BTreeSet::new();
    let mut total_bytes = 0.0;
    walk_dir(root, "", &mut seen_folded, &mut files, &mut total_bytes)?;
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(SourceListing {
        format: SourceFormat::Directory,
        files,
        total_bytes,
    })
}

fn walk_dir(
    dir: &Path,
    prefix: &str,
    seen_folded: &mut BTreeSet<String>,
    files: &mut Vec<SourceFileEntry>,
    total_bytes: &mut f64,
) -> Result<(), String> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)
        .map_err(|e| format!("Failed reading {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Mod folder contains a non-UTF-8 filename.".to_string())?;
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let full = dir.join(&name);
        let meta = fs::symlink_metadata(&full)
            .map_err(|e| format!("Failed inspecting {}: {e}", full.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("Mod folders cannot contain symbolic links: {rel}"));
        }
        if meta.is_dir() {
            safe_path(&rel, false)?;
            walk_dir(&full, &rel, seen_folded, files, total_bytes)?;
        } else if meta.is_file() {
            safe_path(&rel, false)?;
            check_unique_and_bounds(&rel, meta.len() as f64, seen_folded, files, total_bytes)?;
        } else {
            return Err(format!("Only regular files are allowed in mods: {rel}"));
        }
    }
    Ok(())
}

/// A ZIP archive's entries by name, each file's (entry name, normalized path) and its listing.
type ZipContents = (BTreeMap<String, ZipEntryInfo>, Vec<(String, String)>, SourceListing);

fn validate_zip_entries(file: &mut File) -> Result<ZipContents, String> {
    let entries = read_zip_entries_up_to(file, MAX_MOD_FILES + 4096)?;
    let archive_len = file
        .metadata()
        .map_err(|e| format!("Failed reading archive metadata: {e}"))?
        .len();
    let mut files = Vec::new();
    let mut mapping = Vec::new();
    let mut seen_folded = BTreeSet::new();
    let mut total_bytes = 0.0;

    for entry in entries.values() {
        let is_dir_name = entry.name.ends_with('/') || entry.name.ends_with('\\');
        let unix_kind = (entry.external_attrs >> 16) & 0o170000;
        let is_unix_dir = unix_kind == 0o040000;
        if unix_kind != 0 && unix_kind != 0o100000 && !is_unix_dir {
            return Err(format!(
                "Only regular files are allowed in mod archives: {}",
                entry.name
            ));
        }
        if entry.flags & 1 != 0 {
            return Err("Encrypted mod archives are not supported.".to_string());
        }
        if is_dir_name || is_unix_dir {
            let _ = safe_mod_path(&entry.name)?;
            if entry.size != 0 {
                return Err(format!("Directory entry carries data: {}", entry.name));
            }
            continue;
        }
        if !matches!(entry.method, ZIP_STORE | ZIP_DEFLATE | ZIP_LZMA) {
            return Err(format!(
                "Unsupported ZIP compression method ({}) for {}",
                entry.method, entry.name
            ));
        }
        let inside = entry
            .offset
            .checked_add(entry.compressed_size)
            .is_some_and(|end| end <= archive_len);
        if (entry.method == ZIP_STORE && entry.compressed_size != entry.size) || !inside {
            return Err(format!("Archive entry is out of bounds: {}", entry.name));
        }
        let Some(rel) = safe_mod_path(&entry.name)? else {
            continue;
        };
        check_unique_and_bounds(&rel, entry.size as f64, &mut seen_folded, &mut files, &mut total_bytes)?;
        mapping.push((entry.name.clone(), rel));
    }

    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok((
        entries,
        mapping,
        SourceListing {
            format: SourceFormat::Zip,
            files,
            total_bytes,
        },
    ))
}

fn list_zip_files(path: &Path) -> Result<SourceListing, String> {
    let mut file =
        File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
    let (_, _, listing) = validate_zip_entries(&mut file)?;
    Ok(listing)
}

fn open_7z_reader(path: &Path) -> Result<ArchiveReader<File>, String> {
    let file = File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
    ArchiveReader::new_with_memory_limit(file, Password::empty(), SEVENZ_MEM_LIMIT_KB).map_err(
        |e| {
            let text = e.to_string();
            let lower = text.to_ascii_lowercase();
            if lower.contains("password") || lower.contains("encrypt") || lower.contains("aes") {
                "Encrypted 7z archives are not supported.".to_string()
            } else {
                format!("Could not read 7z archive: {text}")
            }
        },
    )
}

fn validate_7z_archive(reader: &ArchiveReader<File>) -> Result<(BTreeMap<String, String>, SourceListing), String> {
    let archive = reader.archive();
    for block in &archive.blocks {
        for coder in &block.coders {
            // 7z AES-256 method ID starts with 0x06, 0xF1, 0x07, 0x01.
            if coder.encoder_method_id() == [0x06, 0xF1, 0x07, 0x01] {
                return Err("Encrypted 7z archives are not supported.".to_string());
            }
        }
    }

    let mut files = Vec::new();
    let mut name_map = BTreeMap::new();
    let mut seen_folded = BTreeSet::new();
    let mut total_bytes = 0.0;

    for entry in &archive.files {
        if entry.is_anti_item {
            return Err("Unsupported 7z update archive entry.".to_string());
        }
        if entry.has_windows_attributes {
            if entry.windows_attributes & WIN_ATTR_REPARSE_POINT != 0 {
                return Err(format!(
                    "Symbolic links are not allowed in mod archives: {}",
                    entry.name
                ));
            }
            let unix_kind = (entry.windows_attributes >> 16) & 0o170000;
            if unix_kind != 0 && unix_kind != 0o100000 && unix_kind != 0o040000 {
                return Err(format!(
                    "Only regular files are allowed in mod archives: {}",
                    entry.name
                ));
            }
        }
        if entry.is_directory {
            let _ = safe_mod_path(&entry.name)?;
            continue;
        }
        let Some(rel) = safe_mod_path(&entry.name)? else {
            continue;
        };
        check_unique_and_bounds(&rel, entry.size as f64, &mut seen_folded, &mut files, &mut total_bytes)?;
        name_map.insert(entry.name.clone(), rel);
    }

    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok((
        name_map,
        SourceListing {
            format: SourceFormat::SevenZip,
            files,
            total_bytes,
        },
    ))
}

fn list_7z_files(path: &Path) -> Result<SourceListing, String> {
    let reader = open_7z_reader(path)?;
    let (_, listing) = validate_7z_archive(&reader)?;
    Ok(listing)
}

/// Reads up to `max_bytes` from specific normalized relative paths inside a
/// directory, ZIP, or 7z source (used during detection to inspect `addme.script`
/// and `mission.lvl` headers without extracting the whole archive).
pub fn read_probe_files(
    path: &Path,
    format: SourceFormat,
    wanted_rel_paths: &[String],
    max_bytes: u32,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    if wanted_rel_paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let wanted: BTreeSet<String> = wanted_rel_paths
        .iter()
        .map(|p| p.to_ascii_lowercase())
        .collect();
    let mut out = BTreeMap::new();

    match format {
        SourceFormat::Rar => return crate::mods::rar::probe(path, &wanted, max_bytes),
        SourceFormat::Directory => {
            for rel in wanted_rel_paths {
                let full = path.join(rel);
                if let Ok(bytes) = bfe_content::files::read_file(&full, max_bytes) {
                    out.insert(rel.clone(), bytes);
                }
            }
        }
        SourceFormat::Zip => {
            let mut file =
                File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
            let (entries, mapping, _) = validate_zip_entries(&mut file)?;
            for (raw_name, rel) in mapping {
                if !wanted.contains(&rel.to_ascii_lowercase()) {
                    continue;
                }
                let Some(entry) = entries.get(&raw_name) else {
                    continue;
                };
                if entry.size > max_bytes.into() {
                    continue;
                }
                if let Ok(bytes) = read_zip_entry_bytes(&mut file, entry, max_bytes) {
                    out.insert(rel, bytes);
                }
            }
        }
        SourceFormat::SevenZip => {
            let mut reader = open_7z_reader(path)?;
            let (name_map, _) = validate_7z_archive(&reader)?;
            let mut read_err: Option<String> = None;
            let _ = reader.for_each_entries_with_decision(|entry, data| {
                if entry.is_directory {
                    return Ok(EntryDecision::Continue);
                }
                let Some(rel) = name_map.get(&entry.name) else {
                    return Ok(EntryDecision::Continue);
                };
                if !wanted.contains(&rel.to_ascii_lowercase()) || entry.size > max_bytes.into() {
                    return Ok(EntryDecision::Continue);
                }
                let mut buf = Vec::new();
                let mut limited = data.take(max_bytes.into());
                if let Err(e) = limited.read_to_end(&mut buf) {
                    read_err = Some(e.to_string());
                    return Ok(EntryDecision::SkipBlock);
                }
                out.insert(rel.clone(), buf);
                Ok(EntryDecision::Continue)
            });
            if let Some(err) = read_err {
                return Err(format!("Failed reading 7z entry: {err}"));
            }
        }
    }
    Ok(out)
}

fn zip_data_offset(file: &mut File, entry: &ZipEntryInfo) -> Result<u32, String> {
    // Use SeekFrom directly on entry.offset without introducing 64-bit integer tokens.
    let err = format!("Archive local header is damaged: {}", entry.name);
    let file_len = file
        .metadata()
        .map_err(|e| format!("Failed inspecting archive: {e}"))?
        .len();
    if entry.offset.checked_add(30).is_none_or(|end| end > file_len) {
        return Err(err);
    }
    file.seek(SeekFrom::Start(entry.offset))
        .map_err(|_| err.clone())?;
    let mut header = [0u8; 30];
    file.read_exact(&mut header).map_err(|_| err.clone())?;
    if read_u32(&header, 0, &err)? != ZIP_LOCAL_SIG {
        return Err(err);
    }
    let name_len = read_u16(&header, 26, &err)? as u32;
    let extra_len = read_u16(&header, 28, &err)? as u32;
    let skip = 30u32
        .checked_add(name_len)
        .and_then(|n| n.checked_add(extra_len))
        .ok_or_else(|| err.clone())?;
    let payload_start = entry.offset.checked_add(skip.into()).ok_or_else(|| err.clone())?;
    if payload_start
        .checked_add(entry.compressed_size)
        .is_none_or(|end| end > file_len)
    {
        return Err(err);
    }
    file.seek(SeekFrom::Start(payload_start))
        .map_err(|_| err)?;
    Ok(skip)
}

fn read_zip_entry_bytes(
    file: &mut File,
    entry: &ZipEntryInfo,
    max_bytes: u32,
) -> Result<Vec<u8>, String> {
    if entry.size > max_bytes.into() || entry.compressed_size > max_bytes.into() {
        return Err(format!("Archive entry exceeds limit: {}", entry.name));
    }
    let mut out = Vec::new();
    zip_entry_reader(file, entry)?
        .take(max_bytes.saturating_add(1).into())
        .read_to_end(&mut out)
        .map_err(|e| format!("Failed reading {}: {e}", entry.name))?;
    if (out.len() as f64) != (entry.size as f64) {
        return Err(format!("Archive entry size mismatch: {}", entry.name));
    }
    let mut crc = Crc32Hasher::new();
    crc.update(&out);
    if crc.finalize() != entry.crc {
        return Err(format!("Archive checksum mismatch: {}", entry.name));
    }
    Ok(out)
}

/// A reader of one ZIP entry's uncompressed bytes, positioned at its data.
///
/// An LZMA entry (method 14) starts with the LZMA version (2 bytes), the size of
/// the properties (2 bytes, 5) and the properties (a properties byte and the
/// dictionary size); the raw LZMA stream follows.
fn zip_entry_reader<'a>(file: &'a mut File, entry: &ZipEntryInfo) -> Result<Box<dyn Read + 'a>, String> {
    let _ = zip_data_offset(file, entry)?;
    let mut limited = file.take(entry.compressed_size);
    Ok(match entry.method {
        ZIP_STORE => Box::new(limited),
        ZIP_DEFLATE => Box::new(flate2::read::DeflateDecoder::new(std::io::BufReader::with_capacity(65536, limited))),
        ZIP_LZMA => {
            let damaged = || format!("Archive entry is damaged: {}", entry.name);
            let mut head = [0u8; 9];
            limited.read_exact(&mut head).map_err(|_| damaged())?;
            if read_u16(&head, 2, "")? != 5 {
                return Err(damaged());
            }
            let dictionary = read_u32(&head, 5, "")?;
            if dictionary > MAX_LZMA_DICTIONARY {
                return Err(format!("Archive entry needs too much memory to unpack: {}", entry.name));
            }
            let reader = lzma_rust2::LzmaReader::new_with_props(
                std::io::BufReader::with_capacity(65536, limited),
                entry.size,
                head[4],
                dictionary,
                None,
            )
            .map_err(|_| damaged())?;
            Box::new(reader)
        }
        _ => return Err(format!("Unsupported archive compression method for {}", entry.name)),
    })
}

/// Extracts all validated regular files from `source_path` into `dest_dir`,
/// except the paths in `skip` (program files the inspection left out).
///
/// Reports `(current_file, done_bytes, total_bytes)` every 64 KiB chunk and
/// checks `cancel` cooperatively. If cancelled or failed, the caller removes
/// its staging folder so nothing half-installed remains.
pub fn extract_source_to(
    source_path: &Path,
    dest_dir: &Path,
    skip: &BTreeSet<String>,
    cancel: &CancelToken,
    mut on_progress: impl FnMut(&str, f64, f64),
) -> Result<SourceListing, String> {
    let format = detect_source_format(source_path)?;
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed creating {}: {e}", dest_dir.display()))?;

    match format {
        SourceFormat::Rar => crate::mods::rar::extract(source_path, dest_dir, skip, cancel, &mut on_progress),
        SourceFormat::Directory => {
            let listing = list_dir_files(source_path)?;
            check_free_space(dest_dir, listing.total_bytes)?;
            let mut done = 0.0;
            for entry in &listing.files {
                if cancel.is_cancelled() {
                    return Err(CANCELLED_MSG.to_string());
                }
                if skip.contains(&entry.rel_path) {
                    continue;
                }
                let src = source_path.join(&entry.rel_path);
                let dst = dest_dir.join(&entry.rel_path);
                copy_file_streaming(&src, &dst, cancel, |chunk| {
                    done += chunk as f64;
                    on_progress(&entry.rel_path, done, listing.total_bytes);
                })?;
            }
            Ok(listing)
        }
        SourceFormat::Zip => {
            let mut file = File::open(source_path)
                .map_err(|e| format!("Failed opening {}: {e}", source_path.display()))?;
            let (entries, mapping, listing) = validate_zip_entries(&mut file)?;
            check_free_space(dest_dir, listing.total_bytes)?;
            let mut done = 0.0;
            for (raw_name, rel) in mapping {
                if cancel.is_cancelled() {
                    return Err(CANCELLED_MSG.to_string());
                }
                if skip.contains(&rel) {
                    continue;
                }
                let entry = entries
                    .get(&raw_name)
                    .ok_or_else(|| format!("Missing archive entry: {raw_name}"))?;
                let dst = dest_dir.join(&rel);
                extract_zip_entry(&mut file, entry, &dst, cancel, |chunk| {
                    done += chunk as f64;
                    on_progress(&rel, done, listing.total_bytes);
                })?;
            }
            Ok(listing)
        }
        SourceFormat::SevenZip => {
            let mut reader = open_7z_reader(source_path)?;
            let (name_map, listing) = validate_7z_archive(&reader)?;
            check_free_space(dest_dir, listing.total_bytes)?;
            let mut done = 0.0;
            let mut failure: Option<String> = None;
            let total = listing.total_bytes;

            let iter_res = reader.for_each_entries_with_decision(|entry, data| {
                if cancel.is_cancelled() {
                    failure = Some(CANCELLED_MSG.to_string());
                    return Ok(EntryDecision::SkipBlock);
                }
                if entry.is_directory {
                    return Ok(EntryDecision::Continue);
                }
                let Some(rel) = name_map.get(&entry.name) else {
                    return Ok(EntryDecision::Continue);
                };
                if skip.contains(rel) {
                    return Ok(EntryDecision::Continue);
                }
                let dst = dest_dir.join(rel);
                if let Some(parent) = dst.parent() {
                    if let Err(e) = fs::create_dir_all(parent) {
                        failure = Some(format!("Failed creating {}: {e}", parent.display()));
                        return Ok(EntryDecision::SkipBlock);
                    }
                }
                let mut out = match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dst)
                {
                    Ok(f) => f,
                    Err(e) => {
                        failure = Some(format!("Failed creating {}: {e}", dst.display()));
                        return Ok(EntryDecision::SkipBlock);
                    }
                };
                let mut written = 0.0;
                let expected = entry.size as f64;
                let mut buf = [0u8; 65536];
                loop {
                    if cancel.is_cancelled() {
                        failure = Some(CANCELLED_MSG.to_string());
                        return Ok(EntryDecision::SkipBlock);
                    }
                    let n = match data.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) => {
                            failure = Some(format!("Read error extracting {rel}: {e}"));
                            return Ok(EntryDecision::SkipBlock);
                        }
                    };
                    written += n as f64;
                    if written > expected {
                        failure = Some(format!("Archive entry size mismatch: {rel}"));
                        return Ok(EntryDecision::SkipBlock);
                    }
                    if let Err(e) = out.write_all(&buf[..n]) {
                        failure = Some(format!("Write error for {rel}: {e}"));
                        return Ok(EntryDecision::SkipBlock);
                    }
                    done += n as f64;
                    on_progress(rel, done, total);
                }
                if written != expected {
                    failure = Some(format!("Archive is truncated at {rel}"));
                    return Ok(EntryDecision::SkipBlock);
                }
                if let Err(e) = out.flush() {
                    failure = Some(format!("Flush error for {rel}: {e}"));
                    return Ok(EntryDecision::SkipBlock);
                }
                Ok(EntryDecision::Continue)
            });

            if let Some(err) = failure {
                return Err(err);
            }
            if let Err(e) = iter_res {
                return Err(format!("Failed extracting 7z archive: {e}"));
            }
            Ok(listing)
        }
    }
}

fn copy_file_streaming(
    src: &Path,
    dst: &Path,
    cancel: &CancelToken,
    mut on_chunk: impl FnMut(usize),
) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let mut input =
        File::open(src).map_err(|e| format!("Failed opening {}: {e}", src.display()))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| format!("Failed creating {}: {e}", dst.display()))?;
    let mut buf = [0u8; 65536];
    loop {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let n = input
            .read(&mut buf)
            .map_err(|e| format!("Read error for {}: {e}", src.display()))?;
        if n == 0 {
            break;
        }
        output
            .write_all(&buf[..n])
            .map_err(|e| format!("Write error for {}: {e}", dst.display()))?;
        on_chunk(n);
    }
    output
        .flush()
        .map_err(|e| format!("Flush error for {}: {e}", dst.display()))
}

fn extract_zip_entry(
    file: &mut File,
    entry: &ZipEntryInfo,
    dest: &Path,
    cancel: &CancelToken,
    mut on_chunk: impl FnMut(usize),
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let mut reader = zip_entry_reader(file, entry)?;
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|e| format!("Failed creating {}: {e}", dest.display()))?;

    let mut crc = Crc32Hasher::new();
    let mut written = 0.0;
    let expected = entry.size as f64;
    let mut buf = [0u8; 65536];
    loop {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Read error extracting {}: {e}", entry.name))?;
        if n == 0 {
            break;
        }
        written += n as f64;
        if written > expected {
            return Err(format!("Archive entry size mismatch: {}", entry.name));
        }
        crc.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("Write error for {}: {e}", dest.display()))?;
        on_chunk(n);
    }
    if written != expected {
        return Err(format!("Archive is truncated at {}", entry.name));
    }
    if crc.finalize() != entry.crc {
        return Err(format!("Archive checksum mismatch: {}", entry.name));
    }
    out.flush()
        .map_err(|e| format!("Flush error for {}: {e}", dest.display()))
}
