//! Inno Setup packages whose files come beside the setup program, in numbered data files
//! (`Setup.exe`, `Setup-1.bin`, `Setup-2.bin`, ...). The program is read as data for its file
//! list and never run. A package with choices of its own (components, tasks, languages or
//! checks), a password or another layout is refused, and every file written is checked
//! against the package's own SHA-1.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use lzma_rust2::{Lzma2Reader, LzmaReader};
use sha1::{Digest, Sha1};

use super::{file_name_of, nested_layer, Layer, LayerSource};
use crate::mods::archive_io::{
    check_unique_and_bounds, copy_checked, copy_entries, lzma2_dictionary, safe_mod_path, spare_memory, SourceListing,
};
use crate::mods::installer::{le32, le_len, not_readable, InstallerKind, INNO};
use crate::mods::{CancelToken, SourceFormat};

/// The largest setup program read: its files lie beside it, so it is small.
const MAX_PROGRAM: usize = 32 * 1024 * 1024;
/// The most a block of its file list may unpack to.
const MAX_METADATA: usize = 64 * 1024 * 1024;
/// What starts the record that says where the program's parts lie.
const LOADER: &[u8; 12] = b"rDlPtS\xcd\xe6\xd7\x7b\x0b\x2a";
/// What starts each data file, before its length.
const SLICE_MAGIC: &[u8; 8] = b"idska32\x1a";
/// Where a data file's contents start.
const SLICE_START: usize = 12;
/// What starts each packed run of files.
const CHUNK_MAGIC: &[u8; 4] = b"zlb\x1a";
/// Texts at the start of the list, before its counts.
const HEADER_TEXTS: usize = 34;
/// Bytes of one place record, and of what follows a file record's ten texts.
const PLACE_BYTES: usize = 74;
const FILE_TAIL: usize = 43;

const CHOICES: &str = "This installer has setup choices of its own, or writes outside the game's folder, so Battlefront Eternal \
     cannot tell which files to use. Add the unpacked game files instead.";
const DAMAGED: &str = "This installer's data files are damaged or incomplete: download it again.";

/// One file of the package, and where it lies.
#[derive(Debug)]
struct Item {
    rel: String,
    size: usize,
    /// The packed run it is in: its first data file, where it starts there and its length.
    run: (usize, usize, usize),
    /// Where it starts in the unpacked run.
    at: usize,
    sha1: [u8; 20],
    /// Its code was rearranged for packing (programs only).
    rearranged: bool,
}

struct Package {
    title: String,
    items: Vec<Item>,
    slices: usize,
}

fn unsupported() -> String {
    not_readable(Some(INNO))
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8], String> {
    let (head, rest) = data.split_at_checked(len).ok_or_else(unsupported)?;
    *data = rest;
    Ok(head)
}

fn number(data: &[u8], at: usize) -> Result<usize, String> {
    le32(data, at).and_then(|n| usize::try_from(n).ok()).ok_or_else(unsupported)
}

fn text(data: &mut &[u8]) -> Result<String, String> {
    let len = number(take(data, 4)?, 0)?;
    let units: Vec<u16> = take(data, len)?.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    Ok(String::from_utf16_lossy(&units))
}

/// One block of the list: a checked header, then its bytes with a checksum every 4 KiB.
fn block(data: &mut &[u8]) -> Result<Vec<u8>, String> {
    let head = take(data, 9)?;
    if le32(head, 0) != Some(crc32fast::hash(&head[4..])) {
        return Err(unsupported());
    }
    let mut packed = Vec::new();
    for part in take(data, number(head, 4)?)?.chunks(4100) {
        if part.len() <= 4 || le32(part, 0) != Some(crc32fast::hash(&part[4..])) {
            return Err(DAMAGED.into());
        }
        packed.extend_from_slice(&part[4..]);
    }
    if head[8] == 0 {
        return Ok(packed);
    }
    let dictionary = le32(&packed, 1).filter(|n| usize::try_from(*n).is_ok_and(|n| n <= MAX_METADATA)).ok_or_else(unsupported)?;
    let mut out = vec![0; MAX_METADATA];
    let mut reader = LzmaReader::new_with_props(&packed[5..], !0, packed[0], dictionary, None).map_err(|_| unsupported())?;
    let mut len = 0;
    while len < out.len() {
        match reader.read(&mut out[len..]).map_err(|_| DAMAGED)? {
            0 => break,
            n => len += n,
        }
    }
    if len == MAX_METADATA {
        return Err(unsupported());
    }
    out.truncate(len);
    Ok(out)
}

/// Reads one file record: its path in the game's folder, or none for something else.
fn file_record(data: &mut &[u8], index: usize) -> Result<Option<String>, String> {
    let mut texts = Vec::with_capacity(10);
    for _ in 0..10 {
        texts.push(text(data)?);
    }
    let tail = take(data, FILE_TAIL)?;
    if !texts[0].is_empty() || !texts[1].starts_with('{') || number(tail, 20)? != index || tail[FILE_TAIL - 1] != 0 {
        return Ok(None);
    }
    // Components, tasks, languages and a check of its own each make a file a choice.
    let rel = texts[1].strip_prefix("{app}\\").filter(|_| texts[4..8].iter().all(String::is_empty)).ok_or(CHOICES)?;
    Ok(Some(safe_mod_path(rel)?.ok_or_else(unsupported)?))
}

/// The run of `count` file records after the counts: the one place where every record reads
/// and names the next place in order.
fn file_records(data: &[u8], count: usize) -> Result<Vec<String>, String> {
    // A file record starts with an empty text, then the length of a path starting "{".
    for at in (0..data.len().saturating_sub(10)).filter(|at| data[*at..at + 4] == [0; 4] && data[at + 8..at + 10] == *b"{\0") {
        let mut rest = &data[at..];
        let first = match file_record(&mut rest, 0) {
            Ok(Some(first)) => first,
            Err(why) if why == CHOICES => return Err(why),
            _ => continue,
        };
        let mut paths = vec![first];
        for index in 1..count {
            paths.push(file_record(&mut rest, index)?.ok_or_else(unsupported)?);
        }
        return Ok(paths);
    }
    Err(unsupported())
}

fn parse(program: &[u8]) -> Result<Package, String> {
    let loader = program
        .windows(44)
        .find(|r| r.starts_with(LOADER) && le32(r, 12) == Some(1) && le32(r, 40) == Some(crc32fast::hash(&r[..40])))
        .ok_or_else(unsupported)?;
    // The last offset is where files inside the program would start: none here.
    if number(loader, 16)? != program.len() || number(loader, 36)? != 0 {
        return Err(unsupported());
    }
    let mut data = program.get(number(loader, 32)?..).ok_or_else(unsupported)?;
    let label = take(&mut data, 64)?;
    if !label.starts_with(b"Inno Setup Setup Data (") || !label.windows(4).any(|w| w == b"(u)\0") {
        return Err(unsupported());
    }
    let (list, places) = (block(&mut data)?, block(&mut data)?);
    let mut rest = &list[..];
    let mut title = String::new();
    for index in 0..HEADER_TEXTS {
        let value = text(&mut rest)?;
        if index == 1 {
            title = value;
        }
    }
    // Languages, messages, permissions, types, components, tasks, folders, files, places.
    let counts = take(&mut rest, 36)?;
    let count = number(counts, 28)?;
    if count == 0 || number(counts, 32)? != count || places.len() != count.saturating_mul(PLACE_BYTES) {
        return Err(unsupported());
    }
    let paths = file_records(rest, count)?;
    let (places, _) = places.as_chunks::<PLACE_BYTES>();
    let mut items: Vec<Item> = Vec::with_capacity(count);
    let mut slices = 0;
    for (rel, place) in paths.into_iter().zip(places) {
        let long = |at| le_len(place, at).ok_or_else(unsupported);
        let item = Item {
            rel,
            size: long(20)?,
            run: (number(place, 0)?, number(place, 8)?, long(28)?),
            at: long(12)?,
            sha1: place[36..56].try_into().map_err(|_| unsupported())?,
            rearranged: place[72] & 0x10 != 0,
        };
        // Packed (0x80) and not locked with a password (0x40), each file right after the last.
        let starts = items.last().filter(|last| last.run == item.run).map_or(Some(0), |last| last.at.checked_add(last.size));
        if place[72] & 0xc0 != 0x80 || starts != Some(item.at) || item.run.1 < SLICE_START {
            return Err(unsupported());
        }
        slices = slices.max(number(place, 4)?.saturating_add(1));
        items.push(item);
    }
    Ok(Package { title, items, slices })
}

/// The setup programs among `names` that have a first data file beside them, each with its
/// data files in order.
pub(super) fn find<'a>(names: impl Iterator<Item = &'a str>) -> Vec<(String, Vec<String>)> {
    let folded: BTreeMap<String, &str> = names.map(|name| (name.to_ascii_lowercase(), name)).collect();
    folded
        .iter()
        .filter_map(|(lower, name)| {
            let stem = lower.strip_suffix(".exe")?;
            let slices: Vec<String> =
                (1..).map_while(|n: u32| folded.get(&format!("{stem}-{n}.bin"))).map(|s| (*s).to_string()).collect();
            (!slices.is_empty()).then(|| ((*name).to_string(), slices))
        })
        .collect()
}

/// The setup program at `path` with the data files beside it, if any are.
pub(super) fn beside(path: &Path, cancel: &CancelToken) -> Result<Option<Layer>, String> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return Ok(None) };
    let siblings: Vec<String> = fs::read_dir(dir)
        .map_err(|e| format!("Failed reading {}: {e}", dir.display()))?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let Some((program, slices)) = find(siblings.iter().map(String::as_str)).into_iter().find(|(program, _)| program == name) else {
        return Ok(None);
    };
    let bytes = slices.iter().chain([&program]).filter_map(|f| fs::metadata(dir.join(f)).ok()).map(|m| m.len() as f64).sum();
    layer(dir, SourceFormat::Directory, program, slices, None, bytes, cancel)
}

/// The package a setup program and its data files make, as a layer. `None` when the program
/// is another kind of installer. `size` is that of all its files together.
pub(super) fn layer(
    archive: &Path,
    format: SourceFormat,
    program: String,
    slices: Vec<String>,
    inside: Option<&str>,
    size: f64,
    cancel: &CancelToken,
) -> Result<Option<Layer>, String> {
    let mut bytes = Vec::new();
    let wanted = BTreeSet::from([program.clone()]);
    copy_entries(archive, format, &wanted, cancel, &mut |_| Ok(Limited(Vec::new())), &mut |_, got| {
        bytes = got.0;
        Ok(())
    })?;
    if !bytes.starts_with(b"MZ") || !bytes.windows(10).any(|w| w == b"Inno Setup") {
        return Ok(None);
    }
    let package = parse(&bytes)?;
    if package.slices != slices.len() {
        return Err(format!(
            "{} comes with {} data files, and {} of them are here. Put them all beside it and add it again.",
            file_name_of(&program),
            package.slices,
            slices.len()
        ));
    }
    let listing = listing(&package)?;
    let source = LayerSource::InnoSet { archive: archive.to_path_buf(), format, program: program.clone(), slices };
    let mut layer =
        nested_layer(file_name_of(&program), InstallerKind::Inno.id(), inside.map(str::to_string), size, source, listing);
    if !package.title.trim().is_empty() {
        layer.part.title = package.title;
    }
    Ok(Some(layer))
}

fn listing(package: &Package) -> Result<SourceListing, String> {
    let (mut seen, mut files, mut total_bytes) = (BTreeSet::new(), Vec::new(), 0.0);
    for item in &package.items {
        check_unique_and_bounds(&item.rel, item.size as f64, &mut seen, &mut files, &mut total_bytes)?;
    }
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(SourceListing { format: SourceFormat::Installer, files, total_bytes })
}

/// Unpacks the package into `dest`, less the paths in `skip`: the program at `program` and
/// its data files at `slices`, in order.
pub(super) fn unpack(
    layer: &Layer,
    program: &Path,
    slices: &[PathBuf],
    dest: &Path,
    skip: &BTreeSet<String>,
    cancel: &CancelToken,
    report: &mut dyn FnMut(&str, f64, f64),
) -> Result<(), String> {
    let package = parse(&fs::read(program).map_err(|e| format!("Could not read the installer program: {e}"))?)?;
    if listing(&package)?.files != layer.listing.files {
        return Err("This installer's contents changed after inspection.".into());
    }
    let mut done = 0.0;
    let mut created = BTreeSet::new();
    for run in package.items.chunk_by(|a, b| a.run == b.run) {
        let Some(last) = run.iter().rposition(|item| !skip.contains(&item.rel)) else { continue };
        let unpacked = run[last].at.checked_add(run[last].size).ok_or(DAMAGED)?;
        let mut stream = open_run(slices, run[0].run, unpacked)?;
        for item in &run[..=last] {
            let mut sum = Sha1::new();
            let limit = item.size.try_into().map_err(|_| DAMAGED)?;
            if skip.contains(&item.rel) {
                copy_checked(&mut (&mut stream).take(limit), io::sink(), item.size as f64, &item.rel, cancel, &mut |_| {})?;
                continue;
            }
            if item.rearranged {
                return Err(format!("{} is packed in a way that is not supported.", item.rel));
            }
            let path = dest.join(&item.rel);
            if let Some(parent) = path.parent().filter(|p| created.insert(p.to_path_buf())) {
                fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
            }
            let file = File::create_new(&path).map_err(|e| format!("Failed creating {}: {e}", path.display()))?;
            let out = Summed { out: BufWriter::with_capacity(1 << 16, file), sum: &mut sum };
            copy_checked(&mut (&mut stream).take(limit), out, item.size as f64, &item.rel, cancel, &mut |n| {
                done += n as f64;
                report(&item.rel, done, 0.0);
            })?;
            if sum.finalize()[..] != item.sha1 {
                return Err(format!("{DAMAGED} ({})", item.rel));
            }
        }
    }
    Ok(())
}

/// Opens a packed run, of which `unpacked` bytes are wanted.
fn open_run(slices: &[PathBuf], run: (usize, usize, usize), unpacked: usize) -> Result<Box<dyn Read>, String> {
    let mut data = Slices { paths: slices.to_vec(), next: run.0, file: None, left: 0 };
    data.open(run.1).map_err(|_| DAMAGED)?;
    let mut head = [0; 5];
    data.read_exact(&mut head).map_err(|_| DAMAGED)?;
    if head[..4] != *CHUNK_MAGIC {
        return Err(DAMAGED.into());
    }
    let mut data = BufReader::with_capacity(1 << 16, data).take(run.2.try_into().map_err(|_| DAMAGED)?);
    // The first byte tells the two packings apart: LZMA2's window size, or LZMA's settings.
    let window = |declared: usize| -> Result<u32, String> {
        let needed = declared.min(unpacked);
        spare_memory(needed)?;
        Ok(u32::try_from(needed).unwrap_or(u32::MAX))
    };
    if let Some(declared) = lzma2_dictionary(&head[4..]) {
        return Ok(Box::new(Lzma2Reader::new(data, window(declared)?, None)));
    }
    let mut declared = [0; 4];
    data.read_exact(&mut declared).map_err(|_| DAMAGED)?;
    let window = window(number(&declared, 0)?)?;
    Ok(Box::new(LzmaReader::new_with_props(data, !0, head[4], window, None).map_err(|_| unsupported())?))
}

/// The data files read as one stream from a place in one of them.
struct Slices {
    paths: Vec<PathBuf>,
    next: usize,
    file: Option<File>,
    left: usize,
}

impl Slices {
    /// Opens the next data file at `at`, once its own length holds.
    fn open(&mut self, at: usize) -> io::Result<()> {
        let short = || io::Error::other(DAMAGED);
        let mut file = File::open(self.paths.get(self.next).ok_or_else(short)?)?;
        let mut head = [0; SLICE_START];
        file.read_exact(&mut head)?;
        let len = usize::try_from(file.metadata()?.len()).map_err(|_| short())?;
        if head[..8] != *SLICE_MAGIC || le32(&head, 8).and_then(|n| usize::try_from(n).ok()) != Some(len) {
            return Err(short());
        }
        self.left = len.checked_sub(at).ok_or_else(short)?;
        file.seek(SeekFrom::Start(at.try_into().map_err(|_| short())?))?;
        self.file = Some(file);
        self.next += 1;
        Ok(())
    }
}

impl Read for Slices {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 && self.next < self.paths.len() {
            self.open(SLICE_START)?;
        }
        let Some(file) = &mut self.file else { return Ok(0) };
        let len = buf.len().min(self.left);
        let n = file.read(&mut buf[..len])?;
        self.left -= n;
        Ok(n)
    }
}

/// A setup program held in memory while it stays within its limit.
struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(buf.len()) > MAX_PROGRAM {
            return Err(io::Error::other("the setup program is too large"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A writer that also sums what passes through it.
struct Summed<'a, W: Write> {
    out: W,
    sum: &'a mut Sha1,
}

impl<W: Write> Write for Summed<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.out.write(buf)?;
        self.sum.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}
