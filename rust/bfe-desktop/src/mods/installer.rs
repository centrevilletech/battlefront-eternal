//! Installer programs opened as data, never run.
//!
//! Many mods are published as a Windows installer: a small program with the mod's files
//! appended to it as an archive. These kinds are read here, in safe Rust, without running
//! anything:
//! - a Paquet Builder package (GDG Software): after the end of the program's last section
//!   come `PB`, the length of the 7z archive that follows (8 bytes, little endian), the
//!   length of the whole file (8 bytes), then the 7z archive; a second, small 7z with the
//!   installer's own window files ends the file;
//! - a 7-Zip self-extractor: the 7z archive right after the program, or after the short
//!   setup text such a program may carry (within the first 64 KiB);
//! - a WinRAR self-extracting archive: a RAR archive right after the program (read by
//!   `rar.rs`, whose reader skips the program the same way);
//! - a ZIP self-extracting archive: a ZIP archive after the program, ending the file (read by
//!   the ZIP reader, which finds its directory from the end).
//!
//! The archive's paths are relative to the game folder the player picks in the installer
//! (`GameData`): `addon/...`, `data/_lvl_pc/...`. The package reader handles selected
//! legacy Inno Setup payloads separately in `package/inno.rs`, and those with data files
//! beside the program in `package/inno_set.rs`. Unsupported formats
//! get a message explaining how to add the game files instead.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::mods::archive_io::SEVENZ_MAGIC;

/// The most section headers a program may declare (the format allows 96).
const MAX_SECTIONS: u16 = 96;

/// How far into a program's header the PE header may start.
const MAX_PE_OFFSET: u32 = 64 * 1024;

/// How far after the program a 7-Zip self-extractor's archive may start.
const SFX_WINDOW: usize = 64 * 1024;

/// How much of a program's version resource is searched for its title.
const MAX_RESOURCE_SEARCH: usize = 4 * 1024 * 1024;

/// The longest title kept.
const MAX_TITLE_CHARS: usize = 120;

/// The kind of an installer whose files are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallerKind {
    PaquetBuilder,
    SevenZipSfx,
    RarSfx,
    ZipSfx,
    Inno,
}

impl InstallerKind {
    const ALL: [Self; 5] = [Self::PaquetBuilder, Self::SevenZipSfx, Self::RarSfx, Self::ZipSfx, Self::Inno];

    /// The record's name for it.
    pub fn id(self) -> &'static str {
        match self {
            Self::PaquetBuilder => "paquet-builder",
            Self::SevenZipSfx => "7z-sfx",
            Self::RarSfx => "rar-sfx",
            Self::ZipSfx => "zip-sfx",
            Self::Inno => "inno",
        }
    }

    /// The player's name for it.
    pub fn label(self) -> &'static str {
        match self {
            Self::PaquetBuilder => "Paquet Builder package",
            Self::SevenZipSfx => "7-Zip self-extractor",
            Self::RarSfx => "WinRAR self-extracting archive",
            Self::ZipSfx => "ZIP self-extracting archive",
            Self::Inno => "Inno Setup package",
        }
    }

    /// The kind a record names (`id`).
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    /// The player's name for the kind a record names (`id`).
    pub fn label_of(id: &str) -> &'static str {
        Self::from_id(id).map_or("self-extracting installer", Self::label)
    }

    /// Whether its archive is a 7z archive (read through a [`Window`] on the program).
    pub fn holds_7z(self) -> bool {
        matches!(self, Self::PaquetBuilder | Self::SevenZipSfx)
    }
}

/// An installer program and where its archive lies inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerInfo {
    pub kind: InstallerKind,
    /// The title the program gives itself (its version resource's product name), if any.
    pub title: Option<String>,
    /// Byte range of the archive inside the file.
    pub start: usize,
    pub end: usize,
}

/// Why a program is not an installer read here: its kind when the program says it, else none,
/// with the way to its files that works for that kind.
pub(crate) fn not_readable(kind: Option<&str>) -> String {
    match kind {
        Some(kind @ INNO) => format!(
            "Battlefront Eternal cannot unpack this program ({kind}) and never runs it. Add the mod's .zip or .7z data archive instead, \
             or select the folder containing the unpacked game files."
        ),
        Some(kind @ NSIS) => format!(
            "This mod comes as an installer program ({kind}), which Battlefront Eternal cannot open yet, and it never \
             runs programs from a mod. 7-Zip opens this kind of installer: unpack it with 7-Zip into an empty folder \
             and add that folder. If the mod's page offers a .zip or .7z, adding that works too."
        ),
        Some(kind) => format!(
            "This mod comes as an installer program ({kind}), which Battlefront Eternal cannot open yet, and it never \
             runs programs from a mod. If the mod's page offers a .zip or .7z, add that. Otherwise run the installer \
             yourself into an empty folder (not your game's folder) and add that folder."
        ),
        None => crate::mods::archive_io::INSTALLER_MSG.to_string(),
    }
}

/// The player's name for an NSIS installer.
const NSIS: &str = "an NSIS installer";
pub(super) const INNO: &str = "an Inno Setup installer";

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub(super) fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// An 8-byte little-endian length, when it fits this computer's address width.
pub(super) fn le_len(bytes: &[u8], at: usize) -> Option<usize> {
    let low = usize::try_from(le32(bytes, at)?).ok()?;
    let high = usize::try_from(le32(bytes, at.checked_add(4)?)?).ok()?;
    if high == 0 {
        return Some(low);
    }
    high.checked_shl(16)?.checked_shl(16)?.checked_add(low)
}

/// Reads `len` bytes at `at`, or fewer at the end of the file.
fn read_at<R: Read + Seek>(reader: &mut R, at: usize, len: usize) -> io::Result<Vec<u8>> {
    reader.seek(SeekFrom::Start(at.try_into().map_err(|_| io::Error::other("offset too large"))?))?;
    let mut out = Vec::new();
    reader.take(len.try_into().map_err(|_| io::Error::other("length too large"))?).read_to_end(&mut out)?;
    Ok(out)
}

/// Whether `bytes` holds `needle`.
fn holds(bytes: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle)
}

/// `text` as UTF-16LE bytes.
fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Whether a 7z archive's signature header starts at `at` in `bytes`: the signature, version
/// 0.x and the checksum of its next-header fields.
fn sevenz_header_at(bytes: &[u8], at: usize) -> bool {
    let Some(head) = bytes.get(at..at.saturating_add(32)) else { return false };
    if head.len() < 32 || head[..6] != SEVENZ_MAGIC || head[6] != 0 {
        return false;
    }
    le32(head, 8) == Some(crc32fast::hash(&head[12..32]))
}

/// The title in a program's version resource (`ProductName`), from its resource section.
fn version_title(rsrc: &[u8]) -> Option<String> {
    let key = utf16("ProductName\0");
    let at = rsrc.windows(key.len()).position(|w| w == key.as_slice())? + key.len();
    // The value starts at the next 4-byte boundary of the entry; skip the padding.
    let mut pos = at;
    while pos + 1 < rsrc.len() && rsrc[pos] == 0 && rsrc[pos + 1] == 0 && pos < at + 4 {
        pos += 2;
    }
    let units: Vec<u16> = rsrc
        .get(pos..)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .take(MAX_TITLE_CHARS * 2)
        .collect();
    let text: String = String::from_utf16_lossy(&units)
        .chars()
        .filter(|c| !c.is_control() && *c != '\u{fffd}')
        .take(MAX_TITLE_CHARS)
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// One section of a program: its name and where its bytes lie in the file.
struct Section {
    name: [u8; 8],
    raw_start: u32,
    raw_size: u32,
}

/// What a file that may be an installer program turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// An installer whose files are read here.
    Installer(InstallerInfo),
    /// An installer that carries no mod files of its own: they come beside it as plain 7z
    /// archives (`.bin` parts with a [`PartInfo`] trailer), which are read instead. Its title
    /// is its version resource's product name.
    PartsBeside(Option<String>),
    /// Another program: an installer of the named kind when it says so cheaply, else any program.
    Other(Option<&'static str>),
}

/// The text that ends an installer whose parts come beside it (its own tools are appended
/// to it as a zip: 8-byte length, then this).
const PARTS_BESIDE_MAGIC: &[u8; 8] = b"BF2RPAK1";

/// The text that ends a part archive's description ([`part_info`]).
const PART_INFO_MAGIC: &[u8; 8] = b"BF2RBIN1";

/// The longest part description read.
const MAX_PART_INFO: usize = 64 * 1024;

/// What a part archive says of itself after its 7z archive: `key=value` lines, then their
/// length (4 bytes) and `BF2RBIN1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartInfo {
    pub title: Option<String>,
    pub version: Option<String>,
    /// The name the part's archive goes by in its package (`maps.7z`): the same part across
    /// releases.
    pub archive: Option<String>,
    /// The optional extras packed after the archive.
    pub extras: Vec<PartExtra>,
}

/// An optional extra packed after a part's archive: its title and where its bytes lie in the
/// part (when the description says so in numbers that fit the file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartExtra {
    pub title: String,
    pub range: Option<(usize, usize)>,
}

/// Reads a part archive's description from its last bytes, if it has one.
pub fn part_info<R: Read + Seek>(reader: &mut R, file_len: usize) -> Option<PartInfo> {
    let trailer = read_at(reader, file_len.checked_sub(12)?, 12).ok()?;
    if trailer.len() != 12 || &trailer[4..] != PART_INFO_MAGIC {
        return None;
    }
    let len = usize::try_from(le32(&trailer, 0)?).ok().filter(|n| *n > 0 && *n <= MAX_PART_INFO)?;
    let text = read_at(reader, file_len.checked_sub(12 + len)?, len).ok()?;
    let mut info = PartInfo::default();
    let clean = |s: &str| -> Option<String> {
        let s: String = s.trim().chars().filter(|c| !c.is_control()).take(MAX_TITLE_CHARS).collect();
        (!s.is_empty()).then_some(s)
    };
    for line in String::from_utf8_lossy(&text).lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim().to_ascii_lowercase().as_str() {
            "title" => info.title = clean(value),
            "version" => info.version = clean(value),
            "archive" => info.archive = clean(value),
            "extra" => {
                let fields: Vec<&str> = value.split('|').collect();
                let title = fields.get(4).copied().and_then(clean).or_else(|| fields.first().copied().and_then(clean));
                let number = |at: usize| fields.get(at).and_then(|f| f.trim().parse::<usize>().ok());
                let range = number(1)
                    .zip(number(2))
                    .and_then(|(start, len)| Some((start, start.checked_add(len)?)))
                    .filter(|(start, end)| start < end && *end <= file_len);
                info.extras.extend(title.map(|title| PartExtra { title, range }));
            }
            _ => {}
        }
    }
    info.extras.truncate(16);
    Some(info)
}

/// Reads an installer program (`file_len` bytes, from `reader`): where its 7z archive lies,
/// its kind and its title. Refuses, naming the installer kind when the program says it
/// cheaply, anything that is not a Paquet Builder package or a 7-Zip self-extractor, and any
/// number that does not fit the file.
pub fn read_installer<R: Read + Seek>(reader: &mut R, file_len: usize) -> Result<InstallerInfo, String> {
    archive_info(open_installer(reader, file_len)?)
}

pub(super) fn archive_info(opened: Opened) -> Result<InstallerInfo, String> {
    match opened {
        Opened::Installer(info) => Ok(info),
        Opened::PartsBeside(_) => Err(PARTS_BESIDE_MSG.to_string()),
        Opened::Other(kind) => Err(not_readable(kind)),
    }
}

/// Why an installer whose parts come beside it is not read on its own.
const PARTS_BESIDE_MSG: &str = "This installer program holds none of the mod's files: they come beside it as .bin \
     parts. Add the .zip it came in, or the folder holding it and its .bin files; the installer itself is never run.";

/// Reads what a program is: an installer read here (where its 7z archive lies, its kind and
/// its title) or another program. A damaged installer, or a number that does not fit the
/// file, is an error.
pub fn open_installer<R: Read + Seek>(reader: &mut R, file_len: usize) -> Result<Opened, String> {
    let damaged = || "This installer program is damaged or incomplete: download it again.".to_string();
    let io_err = |e: io::Error| format!("Could not read the installer program: {e}");
    let dos = read_at(reader, 0, 64).map_err(io_err)?;
    if dos.len() >= 8 && dos[..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        return Ok(Opened::Other(Some("a Windows Installer package")));
    }
    if dos.len() < 64 || &dos[..2] != b"MZ" {
        return Ok(Opened::Other(None));
    }
    let Some(pe_at) = le32(&dos, 0x3c).filter(|at| *at >= 64 && *at <= MAX_PE_OFFSET) else {
        return Ok(Opened::Other(None));
    };
    let pe_at = usize::try_from(pe_at).map_err(|_| damaged())?;
    let pe = read_at(reader, pe_at, 24).map_err(io_err)?;
    if pe.len() < 24 || &pe[..4] != b"PE\0\0" {
        return Ok(Opened::Other(None));
    }
    let sections = le16(&pe, 6).filter(|n| (1..=MAX_SECTIONS).contains(n)).ok_or_else(damaged)?;
    let optional_size = usize::from(le16(&pe, 20).ok_or_else(damaged)?);
    let optional = read_at(reader, pe_at + 24, optional_size).map_err(io_err)?;
    let table = read_at(reader, pe_at + 24 + optional_size, usize::from(sections) * 40).map_err(io_err)?;
    if optional.len() != optional_size || table.len() != usize::from(sections) * 40 {
        return Err(damaged());
    }
    let mut list = Vec::with_capacity(usize::from(sections));
    let mut image_end = 0usize;
    for raw in table.as_chunks::<40>().0 {
        let section = Section {
            name: raw[..8].try_into().map_err(|_| damaged())?,
            raw_size: le32(raw, 16).ok_or_else(damaged)?,
            raw_start: le32(raw, 20).ok_or_else(damaged)?,
        };
        if section.raw_size > 0 {
            let end = section.raw_start.checked_add(section.raw_size).ok_or_else(damaged)?;
            let end = usize::try_from(end).map_err(|_| damaged())?;
            if end > file_len {
                return Err(damaged());
            }
            image_end = image_end.max(end);
        }
        list.push(section);
    }
    if image_end == 0 {
        return Err(damaged());
    }
    // A signature (the security directory) is appended after everything else: the data ends
    // where it starts.
    let mut data_end = file_len;
    let directory = match le16(&optional, 0) {
        Some(0x10b) => Some(96usize),
        Some(0x20b) => Some(112usize),
        _ => None,
    };
    if let Some(at) = directory {
        let count = le32(&optional, at - 4).unwrap_or(0);
        if count > 4 {
            let cert_at = le32(&optional, at + 32).and_then(|v| usize::try_from(v).ok()).unwrap_or(0);
            let cert_len = le32(&optional, at + 36).and_then(|v| usize::try_from(v).ok()).unwrap_or(0);
            if cert_len > 0 && cert_at >= image_end && cert_at.checked_add(cert_len) == Some(file_len) {
                data_end = cert_at;
            }
        }
    }
    let rsrc_title = |reader: &mut R| -> Option<String> {
        let rsrc = list.iter().find(|s| s.name.starts_with(b".rsrc"))?;
        let at = usize::try_from(rsrc.raw_start).ok()?;
        let len = usize::try_from(rsrc.raw_size).ok()?.min(MAX_RESOURCE_SEARCH);
        version_title(&read_at(reader, at, len).ok()?)
    };

    let overlay = read_at(reader, image_end, SFX_WINDOW + 32).map_err(io_err)?;
    if overlay.len() >= 18 && &overlay[..2] == b"PB" {
        let archive_len = le_len(&overlay, 2).ok_or_else(damaged)?;
        let total = le_len(&overlay, 10).ok_or_else(damaged)?;
        let start = image_end + 18;
        let end = start.checked_add(archive_len).ok_or_else(damaged)?;
        if total != data_end || archive_len < 32 || end > data_end || !sevenz_header_at(&overlay, 18) {
            return Err(damaged());
        }
        let title = rsrc_title(reader);
        return Ok(Opened::Installer(InstallerInfo { kind: InstallerKind::PaquetBuilder, title, start, end }));
    }
    let window = &overlay[..overlay.len().min(SFX_WINDOW + 32)];
    let found = (0..window.len().saturating_sub(31)).find(|at| window[*at] == SEVENZ_MAGIC[0] && sevenz_header_at(window, *at));
    if let Some(at) = found {
        let start = image_end + at;
        if start + 32 > data_end {
            return Err(damaged());
        }
        let title = rsrc_title(reader);
        return Ok(Opened::Installer(InstallerInfo { kind: InstallerKind::SevenZipSfx, title, start, end: data_end }));
    }

    // An installer whose parts come beside it ends with its own tools' zip and a marker.
    if let Some(at) = data_end.checked_sub(16).filter(|at| *at >= image_end) {
        let end = read_at(reader, at, 16).map_err(io_err)?;
        if end.len() == 16 && &end[8..] == PARTS_BESIDE_MAGIC {
            return Ok(Opened::PartsBeside(rsrc_title(reader)));
        }
    }

    // Name what it is when the program says so cheaply.
    let head = read_at(reader, 0, image_end.min(8 * 1024 * 1024)).map_err(io_err)?;
    let kind = if holds(&overlay, b"NullsoftInst") {
        Some(NSIS)
    } else if holds(&head, b"Inno Setup") || holds(&head, &utf16("Inno Setup")) {
        Some(INNO)
    } else if holds(&head, b"InstallShield") || holds(&head, &utf16("InstallShield")) {
        Some("an InstallShield installer")
    } else if list.iter().any(|s| s.name.starts_with(b".wixburn")) {
        Some("a WiX installer")
    } else {
        None
    };
    if kind.is_some() {
        return Ok(Opened::Other(kind));
    }

    // A WinRAR self-extracting archive: a RAR archive right after the program.
    if let Some(at) = window.windows(RAR_MAGIC.len()).position(|w| w == RAR_MAGIC) {
        let title = rsrc_title(reader);
        return Ok(Opened::Installer(InstallerInfo { kind: InstallerKind::RarSfx, title, start: image_end + at, end: data_end }));
    }
    // A ZIP self-extracting archive: a ZIP archive after the program, its end record ending
    // the file (its directory is found from there).
    if let Some(at) = window.windows(4).position(|w| w == b"PK\x03\x04") {
        let from = data_end.saturating_sub(ZIP_END_SEARCH).max(image_end);
        let tail = read_at(reader, from, data_end - from).map_err(io_err)?;
        if holds(&tail, b"PK\x05\x06") {
            let title = rsrc_title(reader);
            return Ok(Opened::Installer(InstallerInfo { kind: InstallerKind::ZipSfx, title, start: image_end + at, end: data_end }));
        }
    }
    Ok(Opened::Other(None))
}

/// The start of a RAR archive's signature (RAR 1.5 to 4.x add `\0`, RAR 5 `\x01\0`).
const RAR_MAGIC: &[u8] = b"Rar!\x1a\x07";

/// How far before the end of a file a ZIP archive's end record may start (its comment may be
/// up to 64 KiB long).
const ZIP_END_SEARCH: usize = 22 + 65_535;

/// A byte range of a seekable reader read as a whole one (the 7z archive inside an
/// installer): offsets are relative to `start`, and reads stop at `end`.
pub struct Window<R> {
    inner: R,
    start: usize,
    end: usize,
    pos: usize,
}

impl<R: Read + Seek> Window<R> {
    pub fn new(mut inner: R, start: usize, end: usize) -> io::Result<Self> {
        if end < start {
            return Err(io::Error::other("empty archive range"));
        }
        inner.seek(SeekFrom::Start(start.try_into().map_err(|_| io::Error::other("offset too large"))?))?;
        Ok(Self { inner, start, end, pos: 0 })
    }
}

impl<R: Read> Read for Window<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = (self.end - self.start).saturating_sub(self.pos);
        let take = buf.len().min(left);
        if take == 0 {
            return Ok(0);
        }
        let n = self.inner.read(&mut buf[..take])?;
        self.pos += n;
        Ok(n)
    }
}

/// `base` moved by a signed `delta`'s size `amount` (backwards when `back`), if it stays at or
/// after zero.
fn moved(base: usize, back: bool, amount: Option<usize>) -> Option<usize> {
    let amount = amount?;
    if back {
        base.checked_sub(amount)
    } else {
        base.checked_add(amount)
    }
}

/// The target of a seek on a stream of `len` bytes now at `pos`.
pub(crate) fn seek_target(to: SeekFrom, pos: usize, len: usize) -> io::Result<usize> {
    let target = match to {
        SeekFrom::Start(at) => usize::try_from(at).ok(),
        SeekFrom::End(delta) => moved(len, delta < 0, usize::try_from(delta.unsigned_abs()).ok()),
        SeekFrom::Current(delta) => moved(pos, delta < 0, usize::try_from(delta.unsigned_abs()).ok()),
    };
    target.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek outside the archive"))
}

impl<R: Seek> Seek for Window<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = seek_target(to, self.pos, self.end - self.start)?;
        let absolute = self.start.checked_add(target).ok_or_else(|| io::Error::other("offset too large"))?;
        self.inner.seek(SeekFrom::Start(absolute.try_into().map_err(|_| io::Error::other("offset too large"))?))?;
        self.pos = target;
        target.try_into().map_err(|_| io::Error::other("offset too large"))
    }
}

/// How much of the start of an installer read from inside another archive is kept: its
/// program and the start of its archive.
const HEAD_BYTES: usize = 8 * 1024 * 1024;

/// How much of the end is kept: the 7z archive's header and, for a Paquet Builder package,
/// the installer's own small archive after it.
const TAIL_BYTES: usize = 16 * 1024 * 1024;

/// The largest 7z header kept from the middle of a file ([`HeadTail`]).
const MAX_KEPT_HEADER: usize = 64 * 1024 * 1024;

/// How much before a 7z header is kept with it: a packed header's compressed bytes.
const PACKED_HEADER_ROOM: usize = 8 * 1024 * 1024;

/// How much after a 7z archive is kept with its header: extras a package packs after a part's
/// archive ([`PartInfo`]).
const EXTRAS_ROOM: usize = 32 * 1024 * 1024;

/// The first and last bytes of a file written through it once from start to end (an
/// installer or a 7z archive inside another archive): enough to read the installer's program
/// and its 7z archive's header without writing the file anywhere. For a file that starts as
/// a 7z archive, the archive's header is kept too, wherever it lies (other data may follow
/// the archive), and the first bytes after the archive (a part's extras).
pub struct HeadTail {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    len: usize,
    /// The byte range of a 7z archive's header, once its start header is in, and its bytes.
    keep: Option<(usize, usize)>,
    kept: Vec<u8>,
    head_max: usize,
    tail_max: usize,
}

impl Default for HeadTail {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadTail {
    pub fn new() -> Self {
        Self::with_limits(HEAD_BYTES, TAIL_BYTES)
    }

    fn with_limits(head_max: usize, tail_max: usize) -> Self {
        Self { head: Vec::new(), tail: VecDeque::new(), len: 0, keep: None, kept: Vec::new(), head_max, tail_max }
    }

    /// A reader over the kept bytes; reading between them is an error.
    pub fn into_reader(self) -> HeadTailReader {
        let tail: Vec<u8> = self.tail.into_iter().collect();
        let kept_start = self.keep.map_or(0, |(start, _)| start);
        HeadTailReader {
            tail_start: self.len - tail.len(),
            head: self.head,
            tail,
            kept: self.kept,
            kept_start,
            len: self.len,
            pos: 0,
        }
    }

    /// The range of the 7z header a head starting as a 7z archive names (its start header:
    /// next header offset and size, 8 bytes each, after 12 bytes), with the bytes just after
    /// the archive. An archive past 4 GiB is read like any other.
    fn header_range(head: &[u8]) -> Option<(usize, usize)> {
        if head.len() < 32 || head[..6] != SEVENZ_MAGIC {
            return None;
        }
        let start = le_len(head, 12)?.checked_add(32)?;
        let size = le_len(head, 20).filter(|n| *n <= MAX_KEPT_HEADER)?;
        // A packed header's own data lies just before it; a part's extras just after it.
        Some((start.saturating_sub(PACKED_HEADER_ROOM), start.checked_add(size)?.saturating_add(EXTRAS_ROOM)))
    }
}

impl Write for HeadTail {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.head_max.saturating_sub(self.head.len());
        self.head.extend_from_slice(&buf[..room.min(buf.len())]);
        if self.keep.is_none() && self.len < 32 {
            self.keep = Self::header_range(&self.head);
            // Bytes of the range written before it was known are in the head.
            if let Some((start, end)) = self.keep {
                if let Some(earlier) = self.head.get(start..self.len.min(end)) {
                    self.kept.extend_from_slice(earlier);
                }
            }
        }
        if let Some((start, end)) = self.keep {
            let from = start.max(self.len);
            let upto = end.min(self.len.saturating_add(buf.len()));
            if from < upto {
                self.kept.extend_from_slice(&buf[from - self.len..upto - self.len]);
            }
        }
        let keep = &buf[buf.len().saturating_sub(self.tail_max)..];
        let excess = (self.tail.len() + keep.len()).saturating_sub(self.tail_max);
        self.tail.drain(..excess);
        self.tail.extend(keep.iter().copied());
        self.len = self.len.checked_add(buf.len()).ok_or_else(|| io::Error::other("file too large"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads the bytes a [`HeadTail`] kept, as a seekable file of the full length.
pub struct HeadTailReader {
    head: Vec<u8>,
    tail: Vec<u8>,
    tail_start: usize,
    kept: Vec<u8>,
    kept_start: usize,
    len: usize,
    pos: usize,
}

impl HeadTailReader {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Read for HeadTailReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let in_kept = self.pos >= self.kept_start && self.pos - self.kept_start < self.kept.len();
        let (source, from, upto) = if self.pos < self.head.len() {
            (&self.head, self.pos, self.head.len())
        } else if in_kept {
            (&self.kept, self.pos - self.kept_start, self.kept.len())
        } else if self.pos >= self.tail_start {
            (&self.tail, self.pos - self.tail_start, self.tail.len())
        } else {
            return Err(io::Error::other("this file needs unpacking to be read here"));
        };
        let n = buf.len().min(upto - from);
        buf[..n].copy_from_slice(&source[from..from + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Seek for HeadTailReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.len)?;
        self.pos.try_into().map_err(|_| io::Error::other("offset too large"))
    }
}

/// The part number a package's file name gives (`Part 2`, `part_3`, `Pt.1`), if any.
pub fn part_number(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for marker in ["part", "pt"] {
        let mut from = 0;
        while let Some(found) = lower[from..].find(marker) {
            let at = from + found;
            from = at + marker.len();
            // A word of its own: not the end of "counterpart" or "apt".
            if at > 0 && bytes[at - 1].is_ascii_alphabetic() {
                continue;
            }
            let rest = &lower[at + marker.len()..];
            let digits: String = rest
                .trim_start_matches([' ', '_', '-', '.', '#'])
                .chars()
                .take_while(char::is_ascii_digit)
                .take(4)
                .collect();
            if let Ok(n) = digits.parse::<u32>() {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    /// A minimal 64-bit Windows program: DOS header, PE header, an optional header with its
    /// data directories, `sections` (name, file offset, size) and zero bytes up to the end of
    /// the last one. Invented bytes only; nothing in it runs.
    pub(crate) fn program(sections: &[(&str, u32, u32)], resource: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 0x80];
        out[..2].copy_from_slice(b"MZ");
        out[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        out.extend_from_slice(b"PE\0\0");
        out.extend_from_slice(&0x8664u16.to_le_bytes());
        out.extend_from_slice(&u16::try_from(sections.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(&240u16.to_le_bytes());
        out.extend_from_slice(&0x22u16.to_le_bytes());
        let mut optional = vec![0u8; 240];
        optional[..2].copy_from_slice(&0x20bu16.to_le_bytes());
        optional[108..112].copy_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&optional);
        for (name, at, size) in sections {
            let mut raw = [0u8; 40];
            raw[..name.len()].copy_from_slice(name.as_bytes());
            raw[16..20].copy_from_slice(&size.to_le_bytes());
            raw[20..24].copy_from_slice(&at.to_le_bytes());
            out.extend_from_slice(&raw);
        }
        let end = sections.iter().map(|(_, at, size)| at + size).max().unwrap_or(0);
        out.resize(usize::try_from(end).unwrap(), 0);
        if let Some((_, at, _)) = sections.iter().find(|(name, _, _)| *name == ".rsrc") {
            let at = usize::try_from(*at).unwrap();
            out[at..at + resource.len()].copy_from_slice(resource);
        }
        out
    }

    /// A version resource fragment naming the product, as the format lays out a string.
    pub(crate) fn product_name(title: &str) -> Vec<u8> {
        let mut out = vec![0u8; 6];
        out.extend_from_slice(&utf16("ProductName\0"));
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&utf16(title));
        out.extend_from_slice(&[0, 0]);
        out
    }

    /// A Paquet Builder package around `archive`: program, `PB`, the archive's length, the
    /// file's length, the archive, then `tail` (the installer's own window files).
    pub(crate) fn paquet(archive: &[u8], title: &str, tail: &[u8]) -> Vec<u8> {
        let mut out = program(&[(".text", 0x200, 0x200), (".rsrc", 0x400, 0x200)], &product_name(title));
        let total = out.len() + 18 + archive.len() + tail.len();
        out.extend_from_slice(b"PB");
        out.extend_from_slice(&u32::try_from(archive.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(archive);
        out.extend_from_slice(tail);
        out
    }

    /// A 7z archive in memory holding `entries`.
    pub(crate) fn seven(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        let mut writer = sevenz_rust2::ArchiveWriter::new(&mut cursor).unwrap();
        for (name, data) in entries {
            writer.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(*data)).unwrap();
        }
        writer.finish().unwrap();
        cursor.into_inner()
    }

    fn read(bytes: &[u8]) -> Result<InstallerInfo, String> {
        read_installer(&mut Cursor::new(bytes.to_vec()), bytes.len())
    }

    #[test]
    fn a_paquet_builder_package_is_found_after_the_last_section() {
        let archive = seven(&[("data/_lvl_pc/side/aaa.lvl", b"ucfb invented")]);
        let package = paquet(&archive, "Invented Pack Part 1 - Maps", &seven(&[("pbdlg.dat", b"x")]));
        let info = read(&package).unwrap();
        assert_eq!(info.kind, InstallerKind::PaquetBuilder);
        assert_eq!(info.title.as_deref(), Some("Invented Pack Part 1 - Maps"));
        assert_eq!(&package[info.start..info.end], archive.as_slice());

        // The window reads the archive as a whole file.
        let mut window = Window::new(Cursor::new(package.clone()), info.start, info.end).unwrap();
        let mut whole = Vec::new();
        window.read_to_end(&mut whole).unwrap();
        assert_eq!(whole, archive);
        assert_eq!(window.seek(SeekFrom::End(-4)).unwrap() as usize, archive.len() - 4);
        window.seek(SeekFrom::Start(0)).unwrap();
        assert!(window.seek(SeekFrom::Current(-1)).is_err());

        // Every number must fit the file.
        let mut short = package.clone();
        short.truncate(package.len() - 1);
        assert!(read(&short).unwrap_err().contains("damaged"), "a total that is not the file's length");
        let mut long = package.clone();
        let at = 0x600 + 2;
        long[at..at + 4].copy_from_slice(&u32::try_from(package.len()).unwrap().to_le_bytes());
        assert!(read(&long).unwrap_err().contains("damaged"), "an archive running past the file");
        let mut bent = package.clone();
        bent[0x600 + 18 + 12] ^= 0xff;
        assert!(read(&bent).unwrap_err().contains("damaged"), "an archive header that fails its checksum");
        let mut wide = package.clone();
        let section = 0x80 + 24 + 240 + 40 + 16;
        wide[section..section + 4].copy_from_slice(&0x7fff_0000u32.to_le_bytes());
        assert!(read(&wide).unwrap_err().contains("damaged"), "a section past the end of the file");
    }

    #[test]
    fn a_7zip_self_extractor_and_other_installers() {
        let archive = seven(&[("addon/QQQ/addme.script", b"invented")]);
        let mut sfx = program(&[(".text", 0x200, 0x200)], &[]);
        sfx.extend_from_slice(b";!@Install@!UTF-8!\nTitle=\"Invented\"\n;!@InstallEnd@!");
        let start = sfx.len();
        sfx.extend_from_slice(&archive);
        let info = read(&sfx).unwrap();
        assert_eq!((info.kind, info.start, info.end, info.title), (InstallerKind::SevenZipSfx, start, sfx.len(), None));

        let mut inno = program(&[(".text", 0x200, 0x200)], &[]);
        inno[0x300..0x30a].copy_from_slice(b"Inno Setup");
        inno.extend_from_slice(b"zlb\x1a invented");
        let refused = read(&inno).unwrap_err();
        assert!(refused.contains("(an Inno Setup installer)") && refused.contains(".zip or .7z"));
        let mut nsis = program(&[(".text", 0x200, 0x200)], &[]);
        nsis.extend_from_slice(b"\0\0\0\0\xef\xbe\xad\xdeNullsoftInst");
        let refused = read(&nsis).unwrap_err();
        assert!(refused.contains("(an NSIS installer)") && refused.contains("unpack it with 7-Zip"), "{refused}");

        // WinRAR's and ZIP self-extractors: the archive after the program.
        let mut rar = program(&[(".text", 0x200, 0x200)], &[]);
        rar.extend_from_slice(b"Rar!\x1a\x07\x01\x00invented");
        let info = read(&rar).unwrap();
        assert_eq!((info.kind, info.start, info.end), (InstallerKind::RarSfx, 0x400, rar.len()));
        let mut zip = program(&[(".text", 0x200, 0x200)], &[]);
        zip.extend_from_slice(b"PK\x03\x04invented");
        zip.extend_from_slice(b"PK\x05\x06");
        zip.resize(zip.len() + 18, 0);
        let info = read(&zip).unwrap();
        assert_eq!((info.kind, info.start, info.end), (InstallerKind::ZipSfx, 0x400, zip.len()));
        let plain = program(&[(".text", 0x200, 0x200)], &[]);
        assert!(read(&plain).unwrap_err().contains("installer program"));
        assert!(read(b"MZ").unwrap_err().contains("installer program"));
        let mut msi = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        msi.resize(512, 0);
        assert!(read(&msi).unwrap_err().contains("Windows Installer package"));
    }

    // A 7z archive larger than 4 GiB keeps its header past 4 GiB: its full offset is read.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_7z_header_past_4_gib_is_kept_where_it_is() {
        let mut head = vec![0u8; 32];
        head[..6].copy_from_slice(&SEVENZ_MAGIC);
        head[12..20].copy_from_slice(&[0x10, 0, 0, 0, 1, 0, 0, 0]);
        head[20..28].copy_from_slice(&[0x40, 0, 0, 0, 0, 0, 0, 0]);
        let at = (1usize << 32) + 0x10 + 32;
        assert_eq!(HeadTail::header_range(&head), Some((at - PACKED_HEADER_ROOM, at + 0x40 + EXTRAS_ROOM)));
    }

    #[test]
    fn head_and_tail_read_an_installer_without_its_middle() {
        let archive = seven(&[("data/_lvl_pc/core.lvl", b"invented")]);
        let mut package = paquet(&archive, "Invented", b"");
        // The archive's header is found at its end; the bytes between are never needed.
        let mut capture = HeadTail::new();
        for chunk in package.chunks(7) {
            capture.write_all(chunk).unwrap();
        }
        let mut reader = capture.into_reader();
        assert_eq!(reader.len(), package.len());
        let info = read_installer(&mut reader, package.len()).unwrap();
        let mut window = Window::new(reader, info.start, info.end).unwrap();
        let listed = sevenz_rust2::Archive::read(&mut window, &sevenz_rust2::Password::empty()).unwrap();
        assert_eq!(listed.files[0].name, "data/_lvl_pc/core.lvl");

        // A gap is an error, not zeros.
        package.resize(HEAD_BYTES + TAIL_BYTES + 4096, 7);
        let mut capture = HeadTail::new();
        capture.write_all(&package).unwrap();
        let mut reader = capture.into_reader();
        reader.seek(SeekFrom::Start((HEAD_BYTES + 10) as _)).unwrap();
        assert!(reader.read(&mut [0u8; 4]).is_err());
    }

    /// A package's part archive: a 7z archive, `after` it (other data), then its description.
    pub(crate) fn part_bin(archive: &[u8], info: &str, after: &[u8]) -> Vec<u8> {
        let mut out = archive.to_vec();
        out.extend_from_slice(after);
        out.extend_from_slice(info.as_bytes());
        out.extend_from_slice(&u32::try_from(info.len()).unwrap().to_le_bytes());
        out.extend_from_slice(PART_INFO_MAGIC);
        out
    }

    /// An installer program whose parts come beside it: a program, its own tools, their
    /// length and the marker.
    pub(crate) fn launcher() -> Vec<u8> {
        let mut out = program(&[(".text", 0x200, 0x200)], &[]);
        let tools = b"PK\x03\x04invented tools";
        out.extend_from_slice(tools);
        out.extend_from_slice(&u32::try_from(tools.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(PARTS_BESIDE_MAGIC);
        out
    }

    #[test]
    fn part_archives_say_what_they_are_and_keep_their_header_when_streamed() {
        let archive = seven(&[("data/_lvl_pc/side/aaa.lvl", b"invented side"), ("data/_lvl_pc/core.lvl", b"invented core")]);
        let info = "Archive=maps.7z\nTitle=Invented Pack Part 1 - Maps\nVersion=7\nExtra=extra.7z|1|2|7|Invented Extra\n";
        let bin = part_bin(&archive, info, &[7u8; 300]);
        let read_info = part_info(&mut Cursor::new(bin.clone()), bin.len()).unwrap();
        assert_eq!(read_info.title.as_deref(), Some("Invented Pack Part 1 - Maps"));
        let extra = PartExtra { title: "Invented Extra".to_string(), range: Some((1, 3)) };
        assert_eq!((read_info.version.as_deref(), read_info.extras.clone()), (Some("7"), vec![extra]));
        assert_eq!(part_info(&mut Cursor::new(archive.clone()), archive.len()), None);

        // Streamed through a capture keeping a few bytes at each end, the header is still read,
        // and so are the extras packed right after the archive.
        let mut capture = HeadTail::with_limits(40, 40);
        for chunk in bin.chunks(7) {
            capture.write_all(chunk).unwrap();
        }
        let mut reader = capture.into_reader();
        let listed = crate::mods::archive_io::list_7z_source(&mut reader, crate::mods::SourceFormat::SevenZip).unwrap();
        let mut names: Vec<&str> = listed.files.iter().map(|f| f.rel_path.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["data/_lvl_pc/core.lvl", "data/_lvl_pc/side/aaa.lvl"]);
        assert_eq!(read_at(&mut reader, archive.len(), 300).unwrap(), [7u8; 300]);

        // The installer that comes with such parts holds none of the files itself.
        let program = launcher();
        assert!(matches!(open_installer(&mut Cursor::new(program.clone()), program.len()).unwrap(), Opened::PartsBeside(_)));
        assert!(read(&program).unwrap_err().contains(".bin parts"));
    }

    #[test]
    fn part_numbers_come_from_the_name() {
        assert_eq!(part_number("Invented Installer Part 2 - Sides.exe"), Some(2));
        assert_eq!(part_number("pack_part_3.exe"), Some(3));
        assert_eq!(part_number("Pack Pt.4.exe"), Some(4));
        assert_eq!(part_number("Pack DLC Installer.exe"), None);
        assert_eq!(part_number("counterpart 5.exe"), None);
        assert_eq!(part_number("Partner 6.exe"), None);
    }
}
