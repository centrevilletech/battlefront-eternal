//! Safe archive and directory inspection and extraction for mods.
//!
//! Supported formats:
//! - Plain directory trees
//! - ZIP / ZIP64 archives (stored, Deflate, Deflate64 and LZMA) via `crate::archive`
//! - 7z archives via pure-Rust `sevenz-rust2` (Apache-2.0), and the 7z archive inside an
//!   installer program (`crate::mods::installer`), decoded one block at a time
//! - RAR archives via `rar-reader` (`crate::mods::rar`)
//! - WinRAR and ZIP self-extracting programs, read as the archive they carry
//! - 7z and ZIP archives split into numbered pieces (`.7z.001`, `crate::mods::volumes`)
//!
//! Every archive and directory enforces the same safety rules as content packs: no path
//! traversal, no Windows reserved device names, no symlinks or special files,
//! no encrypted entries, no duplicate or case-colliding file paths, bounded
//! file count, and bounded uncompressed bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crc32fast::Hasher as Crc32Hasher;
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};

use crate::archive::{read_u16, read_u32, read_zip_entries_up_to, safe_path, ZipEntryInfo, EOCD_NOT_FOUND};
use crate::mods::installer::{self, InstallerKind, Opened, Window};
use crate::mods::volumes::{self, Joined};
use crate::mods::{size_text, CancelToken, SourceFormat};

/// Maximum number of regular files accepted inside a single mod source.
pub const MAX_MOD_FILES: usize = 100_000;

/// Maximum uncompressed size accepted for a single mod source (64 GiB): one archive, one
/// installer's archive, or a package's parts together (a large one unpacks to over 25 GB).
pub const MAX_MOD_BYTES: f64 = 64.0 * 1024.0 * 1024.0 * 1024.0;

/// What a mod source larger than [`MAX_MOD_BYTES`] is told.
pub const TOO_LARGE_MSG: &str = "Mod archive exceeds the maximum supported size (64 GB).";

/// Memory budget for reading a 7z archive's header (256 MiB), and the least a block may use.
const SEVENZ_MEM_LIMIT_KB: usize = 256 * 1024;

/// The most memory one 7z block may need to unpack: the largest dictionary the format
/// describes (4 GiB). A block needs its dictionary only up to the size of what it unpacks.
const MAX_UNPACK_MEMORY: usize = 4 * 1024 * 1024 * 1024 - 1;

/// Maximum bytes read from an individual header probe (e.g. `addme.script` or `mission.lvl`).
pub const MAX_PROBE_BYTES: u32 = 8 * 1024 * 1024;

/// ZIP compression methods read here: stored, Deflate and LZMA.
const ZIP_STORE: u16 = 0;
const ZIP_DEFLATE: u16 = 8;
const ZIP_DEFLATE64: u16 = 9;
const ZIP_LZMA: u16 = 14;

/// Largest LZMA dictionary accepted in a ZIP entry (the 7z reader's memory limit).
const MAX_LZMA_DICTIONARY: u32 = 256 * 1024 * 1024;

/// ZIP local file header signature (`PK\x03\x04`).
const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;

/// 7z signature (`7z\xBC\xAF\x27\x1C`).
pub(crate) const SEVENZ_MAGIC: [u8; 6] = [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];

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

    // A piece of a split archive is read from its first piece.
    let first = volumes::first_piece(path)?;
    let mut file =
        File::open(&first).map_err(|e| format!("Could not open {}: {e}", first.display()))?;
    let mut head = [0u8; 8];
    let n = file
        .read(&mut head)
        .map_err(|e| format!("Could not read {}: {e}", first.display()))?;

    if (n >= 8 && head[..8] == RAR5_MAGIC) || (n >= 7 && head[..7] == RAR4_MAGIC) {
        return Ok(SourceFormat::Rar);
    }
    if n >= 6 && head[..6] == SEVENZ_MAGIC {
        return Ok(SourceFormat::SevenZip);
    }
    if n >= 4 && head[..2] == *b"PK" {
        return Ok(SourceFormat::Zip);
    }
    // A Windows program, or a Windows Installer package: read as an installer (refused with
    // its kind when it is not one read here).
    if (n >= 2 && head[..2] == *b"MZ") || (n >= 8 && head == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return Ok(SourceFormat::Installer);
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
    let mut listing = match reading_format(path, format)? {
        SourceFormat::Directory => list_dir_files(path),
        SourceFormat::Zip => list_zip_files(path),
        SourceFormat::SevenZip => list_7z_files(path, SourceFormat::SevenZip),
        SourceFormat::Installer => list_7z_files(path, SourceFormat::Installer),
        SourceFormat::Rar => crate::mods::rar::list(path),
    }?;
    listing.format = format;
    Ok(listing)
}

/// How the files of a source of `format` are read: an installer program that is a WinRAR or
/// ZIP self-extracting archive as that archive, any other as the 7z archive inside it.
pub(crate) fn reading_format(path: &Path, format: SourceFormat) -> Result<SourceFormat, String> {
    if format != SourceFormat::Installer {
        return Ok(format);
    }
    let joined = Joined::open(path)?;
    let len = joined.len();
    let mut reader = BufReader::with_capacity(1 << 16, joined);
    Ok(match installer::open_installer(&mut reader, len)? {
        Opened::Installer(info) if info.kind == InstallerKind::RarSfx => SourceFormat::Rar,
        Opened::Installer(info) if info.kind == InstallerKind::ZipSfx => SourceFormat::Zip,
        _ => SourceFormat::Installer,
    })
}

/// Opens a file of a source, or every piece of a split archive joined, buffered.
fn open_joined(path: &Path) -> Result<BufReader<Joined>, String> {
    Ok(BufReader::with_capacity(1 << 16, Joined::open(path)?))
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
        return Err(TOO_LARGE_MSG.to_string());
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

fn validate_zip_entries<R: Read + Seek>(file: &mut R) -> Result<ZipContents, String> {
    let entries = read_zip_entries_up_to(file, MAX_MOD_FILES + 4096).map_err(|e| {
        if e == EOCD_NOT_FOUND { "This ZIP is damaged or incomplete: download it again.".to_string() } else { e }
    })?;
    let archive_len = file
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("Failed reading archive metadata: {e}"))?;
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
        if !matches!(entry.method, ZIP_STORE | ZIP_DEFLATE | ZIP_DEFLATE64 | ZIP_LZMA) {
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
    let (_, _, listing) = validate_zip_entries(&mut open_joined(path)?)?;
    Ok(listing)
}

/// Lists and checks the ZIP archive in `source` (its bytes, perhaps after a program), as a
/// `.zip` file is listed.
pub(crate) fn list_zip_source<R: Read + Seek>(source: &mut R) -> Result<SourceListing, String> {
    Ok(validate_zip_entries(source)?.2)
}

/// The bytes of a 7z archive: a 7z file (perhaps in pieces), or the archive inside an
/// installer program.
pub(crate) type SevenZipSource = Window<BufReader<Joined>>;

/// Opens the 7z archive of `path` (a `.7z` file, or the one inside an installer program
/// when `format` is [`SourceFormat::Installer`]) and reads its header.
pub(crate) fn open_7z(path: &Path, format: SourceFormat) -> Result<(SevenZipSource, Archive), String> {
    let joined = Joined::open(path)?;
    let (len, split) = (joined.len(), joined.is_split());
    let mut buffered = BufReader::with_capacity(1 << 16, joined);
    let (start, end) = if format == SourceFormat::Installer {
        let found = installer::read_installer(&mut buffered, len)?;
        (found.start, found.end)
    } else {
        (0, len)
    };
    let mut source = Window::new(buffered, start, end).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let archive = read_7z_header(&mut source).map_err(|e| {
        if split {
            format!(
                "{}. A piece of this split archive may be missing or damaged: put every piece in one folder.",
                e.trim_end_matches('.')
            )
        } else {
            e
        }
    })?;
    Ok((source, archive))
}

/// Reads a 7z archive's header from `source` (the archive's own bytes).
pub(crate) fn read_7z_header<R: Read + Seek>(source: &mut R) -> Result<Archive, String> {
    Archive::read_with_memory_limit(source, &Password::empty(), SEVENZ_MEM_LIMIT_KB).map_err(|e| {
        let text = e.to_string();
        let lower = text.to_ascii_lowercase();
        if lower.contains("password") || lower.contains("encrypt") || lower.contains("aes") {
            "Encrypted 7z archives are not supported.".to_string()
        } else {
            format!("Could not read 7z archive: {text}")
        }
    })
}

/// The dictionary size an LZMA2 coder's property byte gives (as the format defines it).
pub(crate) fn lzma2_dictionary(props: &[u8]) -> Option<usize> {
    let bits = u32::from(*props.first()?);
    match bits {
        0..=39 => usize::try_from((2 | (bits & 1)) << (bits / 2 + 11)).ok(),
        40 => usize::try_from(u32::MAX).ok(),
        _ => None,
    }
}

/// The memory limit (KiB) to give the 7z reader for block `index`, once this computer is
/// known to spare what the block needs: each LZMA or LZMA2 coder's dictionary up to the size
/// of what it unpacks (a stream never refers further back than it has written), and a PPMd
/// model's whole size. More than 4 GB is refused, and so is a block the computer cannot
/// spare the memory for right now, in plain words.
fn block_memory_kb(archive: &Archive, index: usize) -> Result<usize, String> {
    let block = archive.blocks.get(index).ok_or("Damaged 7z archive.")?;
    let mut limit_kb = SEVENZ_MEM_LIMIT_KB;
    let mut needed = 0usize;
    for coder in &block.coders {
        let props = coder.properties();
        let output = usize::try_from(block.get_unpack_size_for_coder(coder)).unwrap_or(usize::MAX);
        let le32 = |at: usize| props.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        let (dictionary, whole) = match coder.encoder_method_id() {
            [0x21] => (lzma2_dictionary(props), false),
            [0x03, 0x01, 0x01] => (le32(1).and_then(|d| usize::try_from(d).ok()), false),
            [0x03, 0x04, 0x01] => (le32(1).and_then(|d| usize::try_from(d).ok()), true),
            _ => continue,
        };
        let dictionary = dictionary.ok_or("Damaged 7z archive: a coder's settings are unreadable.")?;
        // The reader checks the declared dictionary; its own buffers and tables come on top.
        limit_kb = limit_kb.max(dictionary / 1024 + 16 * 1024);
        needed = needed.saturating_add(if whole { dictionary } else { dictionary.min(output) });
    }
    spare_memory(needed)?;
    Ok(limit_kb)
}

/// Refuses to unpack what needs more than 4 GB of memory, or more than this computer can
/// spare right now, in plain words.
pub(crate) fn spare_memory(needed: usize) -> Result<(), String> {
    if needed > MAX_UNPACK_MEMORY {
        return Err(format!(
            "This archive needs about {} of memory to unpack, more than Battlefront Eternal allows (4 GB).",
            size_text(needed as f64)
        ));
    }
    let mut probe: Vec<u8> = Vec::new();
    if probe.try_reserve_exact(needed).is_err() {
        return Err(format!(
            "Unpacking this mod needs about {} of memory, and this computer cannot spare it now. Close other \
             programs and try again.",
            size_text(needed as f64)
        ));
    }
    drop(probe);
    Ok(())
}

/// Decodes a 7z archive one block at a time on one thread, handing `each` every file with
/// data that `wanted` accepts, then every wanted empty file (with no data). A block whose
/// files are all turned down is never decoded; `each` returns false to stop.
pub(crate) fn each_7z_file<R: Read + Seek>(
    source: &mut R,
    archive: &Archive,
    wanted: &dyn Fn(&ArchiveEntry) -> bool,
    each: &mut dyn FnMut(&ArchiveEntry, &mut dyn Read) -> Result<bool, String>,
) -> Result<(), String> {
    let mut stopped = false;
    for index in 0..archive.blocks.len() {
        let needed = archive.files.iter().enumerate().any(|(file_index, file)| {
            file.has_stream && archive.stream_map.file_block_index.get(file_index) == Some(&Some(index)) && wanted(file)
        });
        if !needed {
            continue;
        }
        let limit_kb = block_memory_kb(archive, index)?;
        let password = Password::empty();
        let decoder = BlockDecoder::new_with_memory_limit(1, limit_kb, index, archive, &password, source);
        let mut failure = None;
        let decoded = decoder.for_each_entries(&mut |entry, data| {
            if !entry.has_stream || !wanted(entry) {
                return Ok(true);
            }
            match each(entry, data) {
                Ok(true) => Ok(true),
                Ok(false) => {
                    stopped = true;
                    Ok(false)
                }
                Err(err) => {
                    failure = Some(err);
                    Ok(false)
                }
            }
        });
        if let Some(err) = failure {
            return Err(err);
        }
        decoded.map_err(|e| format!("Failed reading 7z archive: {e}"))?;
        if stopped {
            return Ok(());
        }
    }
    for file in &archive.files {
        if !file.has_stream && !file.is_directory && wanted(file) && !each(file, &mut std::io::empty())? {
            return Ok(());
        }
    }
    Ok(())
}

fn validate_7z_archive(archive: &Archive, format: SourceFormat) -> Result<(BTreeMap<String, String>, SourceListing), String> {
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
            format,
            files,
            total_bytes,
        },
    ))
}

fn list_7z_files(path: &Path, format: SourceFormat) -> Result<SourceListing, String> {
    let (_, archive) = open_7z(path, format)?;
    let (_, listing) = validate_7z_archive(&archive, format)?;
    Ok(listing)
}

/// Lists and checks the 7z archive in `source` (its own bytes), as a `.7z` file is listed.
pub(crate) fn list_7z_source<R: Read + Seek>(source: &mut R, format: SourceFormat) -> Result<SourceListing, String> {
    let archive = read_7z_header(source)?;
    Ok(validate_7z_archive(&archive, format)?.1)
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

    match reading_format(path, format)? {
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
            let mut file = open_joined(path)?;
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
        // An installer's scripts are read once it is unpacked: finding them could mean
        // decoding gigabytes of its archive.
        SourceFormat::Installer => {}
        SourceFormat::SevenZip => {
            let (mut source, archive) = open_7z(path, SourceFormat::SevenZip)?;
            let (name_map, _) = validate_7z_archive(&archive, SourceFormat::SevenZip)?;
            let take = |entry: &ArchiveEntry| {
                !entry.is_directory
                    && entry.size <= max_bytes.into()
                    && name_map.get(&entry.name).is_some_and(|rel| wanted.contains(&rel.to_ascii_lowercase()))
            };
            let mut left = wanted.len();
            each_7z_file(&mut source, &archive, &take, &mut |entry, data| {
                let Some(rel) = name_map.get(&entry.name) else { return Ok(true) };
                let mut buf = Vec::new();
                data.take(max_bytes.into())
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Failed reading 7z entry: {e}"))?;
                out.insert(rel.clone(), buf);
                left = left.saturating_sub(1);
                Ok(left > 0)
            })?;
        }
    }
    Ok(out)
}

fn zip_data_offset<R: Read + Seek>(file: &mut R, entry: &ZipEntryInfo) -> Result<u32, String> {
    // Use SeekFrom directly on entry.offset without introducing 64-bit integer tokens.
    let err = format!("Archive local header is damaged: {}", entry.name);
    let file_len = file
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("Failed inspecting archive: {e}"))?;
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

fn read_zip_entry_bytes<R: Read + Seek>(
    file: &mut R,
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
fn zip_entry_reader<'a, R: Read + Seek>(file: &'a mut R, entry: &ZipEntryInfo) -> Result<Box<dyn Read + 'a>, String> {
    let _ = zip_data_offset(file, entry)?;
    let mut limited = file.take(entry.compressed_size);
    Ok(match entry.method {
        ZIP_STORE => Box::new(limited),
        ZIP_DEFLATE => Box::new(flate2::read::DeflateDecoder::new(std::io::BufReader::with_capacity(65536, limited))),
        ZIP_DEFLATE64 => Box::new(deflate64::Deflate64Decoder::with_buffer(std::io::BufReader::with_capacity(65536, limited))),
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
/// except the paths in `skip` (programs and optional files the inspection left out).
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
    extract_source_to_inner(source_path, dest_dir, skip, cancel, &mut on_progress)
}

fn extract_source_to_inner(
    source_path: &Path,
    dest_dir: &Path,
    skip: &BTreeSet<String>,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(&str, f64, f64),
) -> Result<SourceListing, String> {
    let format = detect_source_format(source_path)?;
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed creating {}: {e}", dest_dir.display()))?;

    let listing = match reading_format(source_path, format)? {
        SourceFormat::Rar => crate::mods::rar::extract(source_path, dest_dir, skip, cancel, on_progress),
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
                copy_file_streaming(&src, &dst, cancel, &mut |chunk| {
                    done += chunk as f64;
                    on_progress(&entry.rel_path, done, listing.total_bytes);
                })?;
            }
            Ok(listing)
        }
        SourceFormat::Zip => {
            let mut file = open_joined(source_path)?;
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
                extract_zip_entry(&mut file, entry, &dst, cancel, &mut |chunk| {
                    done += chunk as f64;
                    on_progress(&rel, done, listing.total_bytes);
                })?;
            }
            Ok(listing)
        }
        SourceFormat::SevenZip | SourceFormat::Installer => {
            let (mut source, archive) = open_7z(source_path, format)?;
            let (name_map, listing) = validate_7z_archive(&archive, format)?;
            let total = listing.total_bytes;
            let kept: f64 = listing.files.iter().filter(|f| !skip.contains(&f.rel_path)).map(|f| f.size_bytes).sum();
            check_free_space(dest_dir, kept)?;
            write_7z_files(&mut source, &archive, &name_map, &|rel| !skip.contains(rel), dest_dir, cancel, &mut |rel, done| {
                on_progress(rel, done, total)
            })?;
            Ok(listing)
        }
    };
    let mut listing = listing?;
    listing.format = format;
    Ok(listing)
}

/// Writes the files `files` (as listed) of the 7z archive at `start..end` of the file `path`
/// (an extra packed after a part's archive) into `dest_dir`, reporting each file and the
/// bytes written so far.
pub(crate) fn extract_7z_range(
    path: &Path,
    (start, end): (usize, usize),
    files: &BTreeSet<String>,
    dest_dir: &Path,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(&str, f64),
) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
    let mut source = Window::new(BufReader::with_capacity(1 << 16, file), start, end)
        .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let archive = read_7z_header(&mut source)?;
    let (name_map, listing) = validate_7z_archive(&archive, SourceFormat::SevenZip)?;
    let kept: f64 = listing.files.iter().filter(|f| files.contains(&f.rel_path)).map(|f| f.size_bytes).sum();
    check_free_space(dest_dir, kept)?;
    write_7z_files(&mut source, &archive, &name_map, &|rel| files.contains(rel), dest_dir, cancel, on_progress)
}

/// Writes the files of a 7z archive (`source`, read as `archive`, its names checked into
/// `name_map`) that `take` accepts into `dest_dir`, one block at a time.
fn write_7z_files<R: Read + Seek>(
    source: &mut R,
    archive: &Archive,
    name_map: &BTreeMap<String, String>,
    take: &dyn Fn(&str) -> bool,
    dest_dir: &Path,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(&str, f64),
) -> Result<(), String> {
    let mut done = 0.0;
    let wanted = |entry: &ArchiveEntry| !entry.is_directory && name_map.get(&entry.name).is_some_and(|rel| take(rel));
    each_7z_file(source, archive, &wanted, &mut |entry, data| {
        let Some(rel) = name_map.get(&entry.name) else { return Ok(true) };
        let dst = dest_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
        }
        let out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dst)
            .map_err(|e| format!("Failed creating {}: {e}", dst.display()))?;
        copy_checked(data, out, entry.size as f64, rel, cancel, &mut |n| {
            done += n as f64;
            on_progress(rel, done);
        })?;
        Ok(true)
    })
}

/// Copies one archive entry's bytes (`expected` of them) from `data` into `out`, checking
/// `cancel` every 64 KiB and the size at the end, then flushes `out`.
pub(crate) fn copy_checked(
    data: &mut dyn Read,
    mut out: impl Write,
    expected: f64,
    rel: &str,
    cancel: &CancelToken,
    on_chunk: &mut dyn FnMut(usize),
) -> Result<(), String> {
    let mut written = 0.0;
    let mut buf = vec![0u8; 65536];
    loop {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let n = data.read(&mut buf).map_err(|e| format!("Read error extracting {rel}: {e}"))?;
        if n == 0 {
            break;
        }
        written += n as f64;
        if written > expected {
            return Err(format!("Archive entry size mismatch: {rel}"));
        }
        out.write_all(&buf[..n]).map_err(|e| format!("Write error for {rel}: {e}"))?;
        on_chunk(n);
    }
    if written != expected {
        return Err(format!("Archive is truncated at {rel}"));
    }
    out.flush().map_err(|e| format!("Flush error for {rel}: {e}"))
}

/// Streams the files of a source whose paths are in `wanted` (as listed) into writers:
/// `open` makes one for a file, `close` takes it back once the file is complete and checked.
/// Used to read the installer programs inside an archive.
pub(crate) fn copy_entries<W: Write>(
    path: &Path,
    format: SourceFormat,
    wanted: &BTreeSet<String>,
    cancel: &CancelToken,
    open: &mut dyn FnMut(&str) -> Result<W, String>,
    close: &mut dyn FnMut(&str, W) -> Result<(), String>,
) -> Result<(), String> {
    match reading_format(path, format)? {
        SourceFormat::Directory => {
            for rel in wanted {
                let mut input = File::open(path.join(rel)).map_err(|e| format!("Failed opening {rel}: {e}"))?;
                let size = input.metadata().map_err(|e| format!("Failed reading {rel}: {e}"))?.len() as f64;
                let mut sink = open(rel)?;
                copy_checked(&mut input, &mut sink, size, rel, cancel, &mut |_| {})?;
                close(rel, sink)?;
            }
            Ok(())
        }
        SourceFormat::Zip => {
            let mut file = open_joined(path)?;
            let (entries, mapping, _) = validate_zip_entries(&mut file)?;
            for (raw_name, rel) in mapping.iter().filter(|(_, rel)| wanted.contains(rel)) {
                let entry = entries.get(raw_name).ok_or_else(|| format!("Missing archive entry: {raw_name}"))?;
                let mut sink = open(rel)?;
                let mut crc = Crc32Hasher::new();
                {
                    let mut reader = zip_entry_reader(&mut file, entry)?;
                    let mut checked = CrcWriter { inner: &mut sink, crc: &mut crc };
                    copy_checked(&mut reader, &mut checked, entry.size as f64, rel, cancel, &mut |_| {})?;
                }
                if crc.finalize() != entry.crc {
                    return Err(format!("Archive checksum mismatch: {}", entry.name));
                }
                close(rel, sink)?;
            }
            Ok(())
        }
        SourceFormat::SevenZip | SourceFormat::Installer => {
            let (mut source, archive) = open_7z(path, format)?;
            let (name_map, _) = validate_7z_archive(&archive, format)?;
            let take = |entry: &ArchiveEntry| !entry.is_directory && name_map.get(&entry.name).is_some_and(|rel| wanted.contains(rel));
            each_7z_file(&mut source, &archive, &take, &mut |entry, data| {
                let Some(rel) = name_map.get(&entry.name) else { return Ok(true) };
                let mut sink = open(rel)?;
                copy_checked(data, &mut sink, entry.size as f64, rel, cancel, &mut |_| {})?;
                close(rel, sink)?;
                Ok(true)
            })
        }
        SourceFormat::Rar => crate::mods::rar::copy_entries(path, wanted, cancel, open, close),
    }
}

/// A writer that also sums what passes through it into a CRC-32.
struct CrcWriter<'a, W: Write> {
    inner: &'a mut W,
    crc: &'a mut Crc32Hasher,
}

impl<W: Write> Write for CrcWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.crc.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn copy_file_streaming(
    src: &Path,
    dst: &Path,
    cancel: &CancelToken,
    on_chunk: &mut dyn FnMut(usize),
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

fn extract_zip_entry<R: Read + Seek>(
    file: &mut R,
    entry: &ZipEntryInfo,
    dest: &Path,
    cancel: &CancelToken,
    on_chunk: &mut dyn FnMut(usize),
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
