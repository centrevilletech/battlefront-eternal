//! RAR archives (RAR 1.5 to 4.x and RAR 5, multi-part sets), read with the `rar-reader`
//! crate (safe Rust, BSD-2-Clause, a port of libarchive's RAR readers). The rules of the ZIP
//! and 7z readers hold: every path is checked before anything is written, links, encrypted
//! members and oversized sets are refused, and files are written only into the staging
//! folder, each no larger than its header says. A multi-part set is read from its first part
//! with every part in the same folder.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use rar_reader::{Archive, Error as RarError, Limits, Unsupported};

use crate::mods::archive_io::{check_free_space, check_unique_and_bounds, safe_mod_path, SourceFileEntry, SourceListing, CANCELLED_MSG};
use crate::mods::{CancelToken, SourceFormat};

/// What a player is told about a password-protected RAR archive.
pub const RAR_ENCRYPTED_MSG: &str =
    "This RAR archive is protected with a password. Unpack it with its password first, then add the unpacked folder.";

/// The first volume of the multi-part set `path` belongs to (`name.part1.rar` for
/// `name.part3.rar`, `name.rar` for `name.r01`), or `path` itself.
pub fn first_volume(path: &Path) -> Result<PathBuf, String> {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Ok(path.to_path_buf());
    };
    let lower = name.to_ascii_lowercase();
    let first = if let Some(stem) = lower.strip_suffix(".rar") {
        match stem.rfind(".part") {
            Some(at) if stem.len() > at + 5 && stem[at + 5..].bytes().all(|b| b.is_ascii_digit()) => {
                let width = stem.len() - at - 5;
                format!("{}{:0width$}{}", &name[..at + 5], 1, &name[name.len() - 4..])
            }
            _ => return Ok(path.to_path_buf()),
        }
    } else if lower.len() > 4
        && lower.as_bytes()[lower.len() - 4] == b'.'
        && lower[lower.len() - 3..].starts_with('r')
        && lower[lower.len() - 2..].bytes().all(|b| b.is_ascii_digit())
    {
        format!("{}.rar", &name[..name.len() - 4])
    } else {
        return Ok(path.to_path_buf());
    };
    let found = path.with_file_name(&first);
    if found.is_file() {
        Ok(found)
    } else {
        Err(format!(
            "This is one part of a multi-part archive. Put every part in one folder and add the first ({first})."
        ))
    }
}

/// The player's words for what the reader refused.
fn refusal(error: &RarError) -> String {
    match error {
        RarError::Unsupported(Unsupported::EncryptedData | Unsupported::EncryptedHeaders) => RAR_ENCRYPTED_MSG.to_string(),
        RarError::MissingVolume(part) => format!(
            "Part {} of this multi-part archive is missing. Put every part in one folder and add the first.",
            part + 1
        ),
        RarError::NotFirstVolume => "This is not the first part of a multi-part archive. Add the first part.".to_string(),
        other => format!("This RAR archive cannot be read: {other}"),
    }
}

/// How far into a WinRAR self-extracting program its archive is looked for (the program with
/// its pictures and texts stays well under this).
const SFX_SEARCH: u32 = 32 * 1024 * 1024;

fn open(path: &Path) -> Result<Archive<BufReader<File>>, String> {
    let first = first_volume(path)?;
    let mut limits = Limits::default();
    limits.sfx_search = SFX_SEARCH;
    Archive::open_path(&first, limits).map_err(|e| refusal(&e))
}

/// Checks every member (paths, kinds, sizes) and gives each member's checked path (None for
/// a folder), with the listing.
fn validate(archive: &Archive<BufReader<File>>) -> Result<(Vec<Option<String>>, SourceListing), String> {
    let mut rels = Vec::with_capacity(archive.entries().len());
    let mut files: Vec<SourceFileEntry> = Vec::new();
    let mut seen_folded = BTreeSet::new();
    let mut total_bytes = 0.0;
    for entry in archive.entries() {
        if entry.encrypted {
            return Err(RAR_ENCRYPTED_MSG.to_string());
        }
        if entry.is_link() {
            return Err(format!("Links are not allowed in mod archives: {}", entry.name));
        }
        if entry.is_dir() {
            let _ = safe_mod_path(&entry.name)?;
            rels.push(None);
            continue;
        }
        if !entry.is_file() {
            return Err(format!("Only regular files are allowed in mod archives: {}", entry.name));
        }
        entry.sanitized_path().map_err(|why| format!("Unsafe archive path: {} ({why})", entry.name))?;
        let Some(rel) = safe_mod_path(&entry.name)? else {
            rels.push(None);
            continue;
        };
        check_unique_and_bounds(&rel, entry.size as f64, &mut seen_folded, &mut files, &mut total_bytes)?;
        rels.push(Some(rel));
    }
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok((rels, SourceListing { format: SourceFormat::Rar, files, total_bytes }))
}

/// Lists and checks every member of a RAR archive (or set) without extracting anything.
pub fn list(path: &Path) -> Result<SourceListing, String> {
    validate(&open(path)?).map(|(_, listing)| listing)
}

/// Writes one member: never more than its header says, with progress, stopping on cancel.
struct Member<'a, W: Write> {
    out: W,
    written: f64,
    expected: f64,
    done: &'a mut f64,
    total: f64,
    rel: &'a str,
    cancel: &'a CancelToken,
    on_progress: &'a mut dyn FnMut(&str, f64, f64),
}

impl<W: Write> Write for Member<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other(CANCELLED_MSG));
        }
        self.written += buf.len() as f64;
        if self.written > self.expected {
            return Err(io::Error::other(format!("Archive entry size mismatch: {}", self.rel)));
        }
        self.out.write_all(buf)?;
        *self.done += buf.len() as f64;
        (self.on_progress)(self.rel, *self.done, self.total);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Extracts every checked member of a RAR archive (or set) into `dest`, except `skip`, in
/// archive order (a solid archive is decoded once).
pub fn extract(
    path: &Path,
    dest: &Path,
    skip: &BTreeSet<String>,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(&str, f64, f64),
) -> Result<SourceListing, String> {
    let mut archive = open(path)?;
    let (rels, listing) = validate(&archive)?;
    check_free_space(dest, listing.total_bytes)?;
    let total = listing.total_bytes;
    let mut done = 0.0;
    for (index, rel) in rels.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let Some(rel) = rel else { continue };
        if skip.contains(rel) {
            continue;
        }
        let dst = dest.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
        }
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dst)
            .map_err(|e| format!("Failed creating {}: {e}", dst.display()))?;
        let expected = archive.entries()[index].size as f64;
        let mut member = Member { out: BufWriter::new(file), written: 0.0, expected, done: &mut done, total, rel, cancel,
                                  on_progress: &mut *on_progress };
        let result = archive.extract(index, &mut member);
        let written = member.written;
        let flushed = member.flush();
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        match result {
            Ok(_) => {}
            Err(RarError::Output(error)) => return Err(error.to_string()),
            Err(error) => return Err(format!("{rel}: {}", refusal(&error))),
        }
        flushed.map_err(|e| format!("Flush error for {rel}: {e}"))?;
        if written != expected {
            return Err(format!("Archive is truncated at {rel}"));
        }
    }
    Ok(listing)
}

/// Reads the members at `wanted` (lower-case paths) no larger than `max_bytes`, into memory.
pub fn probe(path: &Path, wanted: &BTreeSet<String>, max_bytes: u32) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut archive = open(path)?;
    let (rels, _) = validate(&archive)?;
    let mut out = BTreeMap::new();
    for (index, rel) in rels.iter().enumerate() {
        let Some(rel) = rel else { continue };
        if !wanted.contains(&rel.to_ascii_lowercase()) || archive.entries()[index].size as f64 > f64::from(max_bytes) {
            continue;
        }
        if let Ok(bytes) = archive.extract_to_vec(index) {
            out.insert(rel.clone(), bytes);
        }
    }
    Ok(out)
}

/// Streams the members at `wanted` (as listed) into writers `make` opens; `finish` takes each
/// back once it is complete and checked (the installer programs inside an archive).
pub fn copy_entries<W: Write>(
    path: &Path,
    wanted: &BTreeSet<String>,
    cancel: &CancelToken,
    make: &mut dyn FnMut(&str) -> Result<W, String>,
    finish: &mut dyn FnMut(&str, W) -> Result<(), String>,
) -> Result<(), String> {
    let mut archive = open(path)?;
    let (rels, _) = validate(&archive)?;
    for (index, rel) in rels.iter().enumerate() {
        let Some(rel) = rel.as_ref().filter(|rel| wanted.contains(*rel)) else { continue };
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let expected = archive.entries()[index].size as f64;
        let mut sink = make(rel)?;
        let mut done = 0.0;
        let mut member = Member { out: &mut sink, written: 0.0, expected, done: &mut done, total: expected, rel, cancel,
                                  on_progress: &mut |_, _, _| {} };
        let result = archive.extract(index, &mut member);
        let written = member.written;
        let flushed = member.flush();
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        match result {
            Ok(_) => {}
            Err(RarError::Output(error)) => return Err(error.to_string()),
            Err(error) => return Err(format!("{rel}: {}", refusal(&error))),
        }
        flushed.map_err(|e| format!("Flush error for {rel}: {e}"))?;
        if written != expected {
            return Err(format!("Archive is truncated at {rel}"));
        }
        finish(rel, sink)?;
    }
    Ok(())
}
