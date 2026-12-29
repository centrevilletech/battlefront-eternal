//! Mods published as installer programs (opened as data, never run: `installer`) and packages
//! published as several downloads (parts).
//!
//! Each installer's files, and each part that is a plain archive or folder, form a layer. The
//! layers are laid over each other in order (part 1 first, then the installers of one download
//! by the part number in their names, else by name): a later layer's file replaces an earlier
//! one, and a name keeps the spelling it was first given, as on Windows. The result is what
//! running the installers in order would leave in the game's folder, less any program.
//!
//! On disk, `mods/<id>/parts/<part>-<order>/` holds one layer's files and `source/` is laid out
//! from them with hard links (copies on a drive without them), so a part added later takes its
//! place in the order whatever order the parts arrive in.

mod inno;
mod inno_set;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use bfe_content::mods::ModPart;
use sha2::{Digest, Sha256};

use crate::mods::archive_io::{
    check_free_space, copy_entries, detect_source_format, extract_7z_range, extract_source_to, list_7z_source,
    list_source_files, list_zip_source, SourceFileEntry, SourceListing, CANCELLED_MSG,
};
use crate::mods::installer::{self, HeadTail, InstallerInfo, InstallerKind, Opened, Window};
use crate::mods::{detect, CancelToken, SourceFormat};

/// The most installer programs read from one archive.
const MAX_INSTALLERS: usize = 16;

/// What an installer would do besides placing files, and why none of it is needed.
pub const NO_SHORTCUTS_NOTE: &str = "Shortcuts or settings an installer would make are not needed: Battlefront \
     Eternal starts the game itself and draws its menus at the screen's own size.";

/// Where a layer's files come from.
#[derive(Debug, Clone, PartialEq)]
pub enum LayerSource {
    /// An installer program the player gave.
    Installer(PathBuf),
    /// An installer program inside an archive or folder the player gave (its path there).
    Inside { archive: PathBuf, format: SourceFormat, rel: String },
    /// A supported legacy Inno data stream, standalone or a named ZIP member.
    Inno { archive: PathBuf, member: Option<String> },
    /// An Inno Setup program and its data files, in an archive or folder (their paths there).
    InnoSet { archive: PathBuf, format: SourceFormat, program: String, slices: Vec<String> },
    /// A plain archive or folder (a part of a package that is not an installer).
    Plain(PathBuf),
    /// A layer installed before, kept when another part is added (its folder).
    Installed(PathBuf),
}

/// One layer: what the record says of it, where its files come from, and its files.
#[derive(Debug, Clone)]
pub struct Layer {
    pub part: ModPart,
    /// Whether the title was read from the installer or part, before falling back to its file name.
    pub(super) has_embedded_title: bool,
    pub source: LayerSource,
    /// Its files, with those kept from its extras.
    pub listing: SourceListing,
    /// What the player is told of it (a program not run, an extra not installed).
    pub notes: Vec<String>,
    /// Files kept from extras packed after a part's archive, written after the part's own.
    pub extras: Vec<KeptExtra>,
}

/// The files kept from an extra packed after a part's archive: where the extra lies in the
/// part's file, and the files (as listed in it).
#[derive(Debug, Clone, PartialEq)]
pub struct KeptExtra {
    pub range: (usize, usize),
    pub files: BTreeSet<String>,
}

/// The Shader Patch's settings file, at the top of its files: how an extra is known to be it.
const SHADER_PATCH_SETTINGS: &str = "shader patch.yml";

/// Whether a file of the Shader Patch is kept as the mod's data, for the look it gives: its
/// settings, an effects preset beside them and its data folder, never a program (Battlefront
/// Eternal draws the look itself).
fn shader_patch_data(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let top = !lower.contains('/');
    !detect::is_program(&lower)
        && ((top && (lower == SHADER_PATCH_SETTINGS || lower.ends_with(".spfx"))) || lower.starts_with("data/shaderpatch/"))
}

impl Layer {
    /// Its folder under `parts/`.
    pub fn dir_name(&self) -> String {
        format!("{}-{}", self.part.part, self.part.order)
    }

    /// Whether it comes from an installer program.
    pub fn is_installer(&self) -> bool {
        InstallerKind::from_id(&self.part.kind).is_some()
    }
}

fn file_name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn extension_of(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// Whether a listing holds files either game reads (so it is a mod of its own, not a package
/// of installers).
fn holds_game_files(listing: &SourceListing) -> bool {
    listing.files.iter().any(|f| is_game_file(file_name_of(&f.rel_path)))
}

/// Whether a file of this name is one either game reads.
pub(super) fn is_game_file(name: &str) -> bool {
    name.eq_ignore_ascii_case("addme.script") || matches!(extension_of(name).as_str(), "lvl" | "mvs" | "bnk")
}

/// The record entry for an installer.
fn installer_part(info: &InstallerInfo, file_name: &str, inside: Option<String>, bytes: f64) -> ModPart {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem).trim();
    ModPart {
        part: 1,
        order: 1,
        file_name: file_name.to_string(),
        inside,
        kind: info.kind.id().to_string(),
        title: info.title.clone().unwrap_or_else(|| stem.to_string()),
        download_sha256: None, sha256: None,
        bytes,
        version: None,
        archive: None,
        listed_as: None,
    }
}

/// Puts the installers of one download in install order (the part number in their names,
/// then by name) and numbers them, all in `part`.
fn number(mut layers: Vec<Layer>, part: u32) -> Vec<Layer> {
    layers.sort_by(|a, b| {
        let key = |l: &Layer| {
            let number = installer::part_number(&l.part.file_name).or_else(|| installer::part_number(&l.part.title));
            (number.unwrap_or(u32::MAX), l.part.file_name.to_ascii_lowercase())
        };
        key(a).cmp(&key(b))
    });
    for (index, layer) in layers.iter_mut().enumerate() {
        layer.part.part = part;
        layer.part.order = u32::try_from(index + 1).unwrap_or(u32::MAX);
    }
    layers
}

/// Opens `path` as a package of installers, as part `part` of its mod: an installer program,
/// or an archive or folder holding installer programs and no game files of its own. `None`
/// when it is neither (an ordinary mod archive or folder). An installer of a kind not read
/// here, or a damaged one, is refused in plain words.
pub fn open_layers(path: &Path, part: u32, cancel: &CancelToken) -> Result<Option<Vec<Layer>>, String> {
    let format = detect_source_format(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("installer.exe").to_string();
    if format == SourceFormat::Installer {
        let file = File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
        let len = file.metadata().ok().and_then(|m| usize::try_from(m.len()).ok()).ok_or("Failed reading the installer.")?;
        let mut reader = BufReader::with_capacity(1 << 16, file);
        let opened = installer::open_installer(&mut reader, len)?;
        if matches!(opened, Opened::Other(Some(installer::INNO))) {
            if let Some(layer) = inno_set::beside(path, cancel)? {
                return Ok(Some(number(vec![layer], part)));
            }
            return Ok(Some(number(vec![inno::layer(path, &name, None, len as f64, false)?], part)));
        }
        let info = installer::archive_info(opened)?;
        let listing = if info.kind.holds_7z() {
            let mut window = Window::new(reader, info.start, info.end).map_err(|e| format!("Failed reading {name}: {e}"))?;
            list_7z_source(&mut window, SourceFormat::Installer)?
        } else {
            // A WinRAR or ZIP self-extracting archive: read as the archive it carries.
            list_source_files(path)?
        };
        let layer = Layer {
            part: installer_part(&info, &name, None, len as f64),
            has_embedded_title: info.title.is_some(),
            source: LayerSource::Installer(path.to_path_buf()),
            listing,
            notes: Vec::new(),
            extras: Vec::new(),
        };
        return Ok(Some(number(vec![layer], part)));
    }
    if format == SourceFormat::SevenZip {
        // A part archive given by itself: known by the description after its archive.
        let file = File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
        let len = file.metadata().ok().and_then(|m| usize::try_from(m.len()).ok()).ok_or("Failed reading the archive.")?;
        let mut reader = BufReader::with_capacity(1 << 16, file);
        if installer::part_info(&mut reader, len).is_some() {
            let layer = part_layer(&mut reader, len, &name, None, len as f64, LayerSource::Plain(path.to_path_buf()))?;
            return Ok(Some(number(vec![layer], part)));
        }
    }
    let listing = list_source_files(path)?;
    if holds_game_files(&listing) {
        return Ok(None);
    }
    // Installers and part archives are known by their contents, whatever their names.
    let mut candidates: BTreeSet<String> =
        listing.files.iter().filter(|f| may_be_package_file(&f.rel_path)).map(|f| f.rel_path.clone()).collect();
    if candidates.is_empty() {
        return Ok(None);
    }
    if candidates.len() > MAX_INSTALLERS {
        return Err(format!(
            "This download holds {} programs or archives; at most {MAX_INSTALLERS} installers or parts are read from one.",
            candidates.len()
        ));
    }
    let sizes: BTreeMap<&str, f64> = listing.files.iter().map(|f| (f.rel_path.as_str(), f.size_bytes)).collect();
    if format == SourceFormat::Zip {
        if let Some((member, patch)) = inno::dark_times(&candidates)? {
            let layer = inno::layer(path, &name, Some(member), sizes[member], patch)?;
            return Ok(Some(number(vec![layer], part)));
        }
    }
    let mut layers = Vec::new();
    // A setup program with data files beside it: the data files are read only at install.
    for (program, slices) in inno_set::find(listing.files.iter().map(|f| f.rel_path.as_str())) {
        let size = slices.iter().chain([&program]).filter_map(|rel| sizes.get(rel.as_str())).sum();
        if let Some(layer) = inno_set::layer(path, format, program.clone(), slices.clone(), Some(&name), size, cancel)? {
            layers.push(layer);
            candidates.retain(|rel| *rel != program && !slices.contains(rel));
        }
    }
    let mut refused: Option<String> = None;
    let mut launcher: Option<String> = None;
    // RAR archives (and WinRAR self-extractors) need all their bytes to be listed: read again
    // into a file of their own, with the installer each is when it is one.
    let mut whole: Vec<(String, Option<InstallerInfo>)> = Vec::new();
    copy_entries(
        path,
        format,
        &candidates,
        cancel,
        &mut |_| Ok(HeadTail::new()),
        &mut |rel, captured| {
            let mut reader = captured.into_reader();
            let len = reader.len();
            let bytes = sizes.get(rel).copied().unwrap_or(len as f64);
            let source = LayerSource::Inside { archive: path.to_path_buf(), format, rel: rel.to_string() };
            match starts_as(&mut reader) {
                Some(Nested::SevenZip) => {
                    layers.push(part_layer(&mut reader, len, file_name_of(rel), Some(name.clone()), bytes, source)?);
                    return Ok(());
                }
                Some(Nested::Zip) => {
                    let listing = list_zip_source(&mut reader).map_err(|e| format!("{e} ({})", file_name_of(rel)))?;
                    layers.push(nested_layer(file_name_of(rel), "zip", Some(name.clone()), bytes, source, listing));
                    return Ok(());
                }
                Some(Nested::Rar) => {
                    whole.push((rel.to_string(), None));
                    return Ok(());
                }
                None => {}
            }
            match installer::open_installer(&mut reader, len) {
                Ok(Opened::Installer(info)) if info.kind == InstallerKind::RarSfx => whole.push((rel.to_string(), Some(info))),
                Ok(Opened::Installer(info)) => {
                    let inner = if info.kind == InstallerKind::ZipSfx {
                        list_zip_source(&mut reader)
                    } else {
                        let mut window = Window::new(reader, info.start, info.end).map_err(|e| format!("Failed reading {rel}: {e}"))?;
                        list_7z_source(&mut window, SourceFormat::Installer)
                    };
                    let mut inner = inner.map_err(|e| format!("{e} ({})", file_name_of(rel)))?;
                    inner.format = SourceFormat::Installer;
                    layers.push(Layer {
                        part: installer_part(&info, file_name_of(rel), Some(name.clone()), bytes),
                        has_embedded_title: info.title.is_some(),
                        source,
                        listing: inner,
                        notes: Vec::new(),
                        extras: Vec::new(),
                    });
                }
                Ok(Opened::PartsBeside(_)) => {
                    launcher.get_or_insert_with(|| file_name_of(rel).to_string());
                }
                Ok(Opened::Other(Some(kind))) => {
                    refused.get_or_insert_with(|| format!("{}: {}", file_name_of(rel), installer::not_readable(Some(kind))));
                }
                Ok(Opened::Other(None)) => {}
                Err(err) if extension_of(rel) == "exe" || extension_of(rel) == "msi" => {
                    refused.get_or_insert_with(|| format!("{err} ({})", file_name_of(rel)));
                }
                // Not a program after all (data of some other kind): not part of the package.
                Err(_) => {}
            }
            Ok(())
        },
    )?;
    if let Some(why) = refused {
        return Err(why);
    }
    if !whole.is_empty() {
        layers.extend(whole_layers(path, format, &whole, &sizes, &name, cancel)?);
    }
    if layers.is_empty() {
        return match launcher {
            Some(program) => Err(format!(
                "This download holds an installer program ({program}) whose parts are not beside it: add the download \
                 that holds its .bin files too. The installer itself is never run."
            )),
            None => Ok(None),
        };
    }
    let mut layers = number(layers, part);
    if let Some(program) = launcher {
        let notes = [
            format!("Its installer program (\"{program}\") is never run: the parts beside it are read as archives."),
            NO_SHORTCUTS_NOTE.to_string(),
        ];
        layers[0].notes.splice(0..0, notes);
    }
    Ok(Some(layers))
}

/// Whether a file of a download may be an installer or a part archive (worth reading the start
/// of): anything but documents and pictures.
fn may_be_package_file(rel: &str) -> bool {
    !matches!(
        extension_of(file_name_of(rel)).as_str(),
        "txt" | "html" | "htm" | "md" | "pdf" | "rtf" | "doc" | "docx" | "nfo" | "url" | "lnk" | "ini" | "cfg" | "xml"
            | "json" | "log" | "png" | "jpg" | "jpeg" | "gif" | "bmp" | "ico" | "webp"
    )
}

/// An archive inside a download, by the bytes it starts with.
enum Nested {
    SevenZip,
    Zip,
    Rar,
}

/// What archive a captured file starts as, if any (the reader is put back at its start).
fn starts_as(reader: &mut installer::HeadTailReader) -> Option<Nested> {
    let mut head = [0u8; 6];
    let read = reader.seek(SeekFrom::Start(0)).is_ok() && reader.read_exact(&mut head).is_ok();
    let _ = reader.seek(SeekFrom::Start(0));
    if !read {
        None
    } else if head == crate::mods::archive_io::SEVENZ_MAGIC {
        Some(Nested::SevenZip)
    } else if head[..4] == *b"PK\x03\x04" {
        Some(Nested::Zip)
    } else if head == *b"Rar!\x1a\x07" {
        Some(Nested::Rar)
    } else {
        None
    }
}

/// An archive inside a download (a part of a package published as one download) as a layer.
fn nested_layer(file_name: &str, kind: &str, inside: Option<String>, bytes: f64, source: LayerSource, listing: SourceListing) -> Layer {
    let mut part = archive_part(file_name, None, inside, bytes);
    part.kind = kind.to_string();
    Layer { part, has_embedded_title: false, source, listing, notes: Vec::new(), extras: Vec::new() }
}

/// Whether a RAR archive's name says it is one part of several (`name.part2.rar`, `name.r00`).
fn rar_volume_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let numbered_part = lower.strip_suffix(".rar").and_then(|stem| stem.rsplit_once(".part")).is_some_and(|(_, n)| {
        !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    });
    let old_style = lower.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.len() == 3 && ext.starts_with('r') && ext[1..].bytes().all(|b| b.is_ascii_digit())
    });
    numbered_part || old_style
}

/// The RAR archives (and WinRAR self-extractors, with the installer each is) inside a download
/// as layers. A RAR archive is listed from all its bytes, so each is copied into a folder under
/// the system's temporary folder while it is listed, and removed right after.
fn whole_layers(
    path: &Path,
    format: SourceFormat,
    wanted: &[(String, Option<InstallerInfo>)],
    sizes: &BTreeMap<&str, f64>,
    download: &str,
    cancel: &CancelToken,
) -> Result<Vec<Layer>, String> {
    if let Some((rel, _)) = wanted.iter().find(|(rel, _)| rar_volume_name(file_name_of(rel))) {
        return Err(format!(
            "This download holds a RAR archive in several parts ({}). Unpack the download into a folder first, then \
             add the first part from there.",
            file_name_of(rel)
        ));
    }
    let temp = std::env::temp_dir().join(format!("bfe-mod-look-{}", crate::archive::random_hex_suffix()));
    fs::create_dir_all(&temp).map_err(|e| format!("Failed creating {}: {e}", temp.display()))?;
    let result = (|| -> Result<Vec<Layer>, String> {
        let needed: f64 = wanted.iter().filter_map(|(rel, _)| sizes.get(rel.as_str())).sum();
        check_free_space(&temp, needed)?;
        let rels: BTreeSet<String> = wanted.iter().map(|(rel, _)| rel.clone()).collect();
        let mut written: BTreeMap<String, PathBuf> = BTreeMap::new();
        copy_entries(
            path,
            format,
            &rels,
            cancel,
            &mut |rel| {
                let dir = temp.join((written.len() + 1).to_string());
                fs::create_dir_all(&dir).map_err(|e| format!("Failed creating {}: {e}", dir.display()))?;
                let dest = dir.join(file_name_of(rel));
                let file = File::create(&dest).map_err(|e| format!("Failed creating {}: {e}", dest.display()))?;
                written.insert(rel.to_string(), dest);
                Ok(BufWriter::with_capacity(1 << 16, file))
            },
            &mut |rel, mut sink| sink.flush().map_err(|e| format!("Failed writing {rel}: {e}")),
        )?;
        let mut found = Vec::new();
        for (rel, info) in wanted {
            let copy = written.get(rel).ok_or_else(|| format!("{} could not be read from the download.", file_name_of(rel)))?;
            let mut listing = list_source_files(copy).map_err(|e| format!("{e} ({})", file_name_of(rel)))?;
            let bytes = sizes.get(rel.as_str()).copied().unwrap_or(0.0);
            let source = LayerSource::Inside { archive: path.to_path_buf(), format, rel: rel.clone() };
            found.push(match info {
                Some(info) => {
                    listing.format = SourceFormat::Installer;
                    Layer {
                        part: installer_part(info, file_name_of(rel), Some(download.to_string()), bytes),
                        has_embedded_title: info.title.is_some(),
                        source,
                        listing,
                        notes: Vec::new(),
                        extras: Vec::new(),
                    }
                }
                None => nested_layer(file_name_of(rel), "rar", Some(download.to_string()), bytes, source, listing),
            });
        }
        Ok(found)
    })();
    let _ = fs::remove_dir_all(&temp);
    result
}

/// A part archive as a layer: a plain 7z (`len` bytes in `reader`), perhaps with a description
/// and extras after it. The Shader Patch packed with a part gives the mod its data (see
/// [`shader_patch_data`]); other extras are not installed.
fn part_layer<R: Read + Seek>(
    reader: &mut R,
    len: usize,
    file_name: &str,
    inside: Option<String>,
    bytes: f64,
    source: LayerSource,
) -> Result<Layer, String> {
    let info = installer::part_info(reader, len).unwrap_or_default();
    reader.seek(SeekFrom::Start(0)).map_err(|e| format!("Failed reading {file_name}: {e}"))?;
    let mut listing = list_7z_source(reader, SourceFormat::SevenZip).map_err(|e| format!("{e} ({file_name})"))?;
    let mut part = archive_part(file_name, info.title.clone(), inside, bytes);
    part.version = info.version.clone();
    part.archive = info.archive.clone();
    let mut present: BTreeSet<String> = listing.files.iter().map(|f| f.rel_path.to_ascii_lowercase()).collect();
    let (mut notes, mut extras) = (Vec::new(), Vec::new());
    for extra in &info.extras {
        let Some((range, files)) = extra.range.and_then(|range| Some((range, shader_patch_files(reader, range)?))) else {
            notes.push(format!(
                "Not installed: the optional extra \"{}\" packed with \"{}\" (only the parts' own files are).",
                extra.title, part.title
            ));
            continue;
        };
        // The part's own files come first: a name it holds is not taken from an extra.
        let kept: Vec<SourceFileEntry> = files.into_iter().filter(|f| present.insert(f.rel_path.to_ascii_lowercase())).collect();
        notes.push(format!(
            "Kept the settings and data of the Shader Patch packed with \"{}\", for the look it gives (Battlefront \
             Eternal draws it itself); its programs are left out.",
            part.title
        ));
        extras.push(KeptExtra { range, files: kept.iter().map(|f| f.rel_path.clone()).collect() });
        listing.files.extend(kept);
    }
    listing.files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    listing.total_bytes = listing.files.iter().map(|f| f.size_bytes).sum();
    Ok(Layer { part, has_embedded_title: info.title.is_some(), source, listing, notes, extras })
}

/// The files kept from the extra at `range` of a part when it is the Shader Patch (its
/// settings file at its top). `None` when it is anything else, or cannot be read here.
fn shader_patch_files<R: Read + Seek>(reader: &mut R, (start, end): (usize, usize)) -> Option<Vec<SourceFileEntry>> {
    let mut window = Window::new(reader, start, end).ok()?;
    let listing = list_7z_source(&mut window, SourceFormat::SevenZip).ok()?;
    if !listing.files.iter().any(|f| f.rel_path.eq_ignore_ascii_case(SHADER_PATCH_SETTINGS)) {
        return None;
    }
    Some(listing.files.into_iter().filter(|f| shader_patch_data(&f.rel_path)).collect())
}

/// The record entry for a part archive (a plain 7z inside a download).
fn archive_part(file_name: &str, title: Option<String>, inside: Option<String>, bytes: f64) -> ModPart {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem).trim();
    ModPart {
        part: 1,
        order: 1,
        file_name: file_name.to_string(),
        inside,
        kind: "7z".to_string(),
        title: title.unwrap_or_else(|| stem.to_string()),
        download_sha256: None, sha256: None,
        bytes,
        version: None,
        archive: None,
        listed_as: None,
    }
}

/// A part of a package that is a plain archive or folder, as one layer.
pub fn plain_layer(path: &Path, part: u32) -> Result<Layer, String> {
    let listing = list_source_files(path)?;
    let kind = match listing.format {
        SourceFormat::Directory => "folder",
        SourceFormat::Zip => "zip",
        SourceFormat::SevenZip => "7z",
        SourceFormat::Rar => "rar",
        SourceFormat::Installer => return Err("An installer program cannot be a plain part.".to_string()),
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("part").to_string();
    let bytes = if listing.format == SourceFormat::Directory {
        listing.total_bytes
    } else {
        fs::metadata(path).map(|m| m.len() as f64).unwrap_or(0.0)
    };
    let title = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem).to_string();
    Ok(Layer {
        has_embedded_title: false,
        part: ModPart {
            part,
            order: 1,
            file_name: name,
            inside: None,
            kind: kind.to_string(),
            title,
            download_sha256: None, sha256: None,
            bytes,
            version: None,
            archive: None,
            listed_as: None,
        },
        source: LayerSource::Plain(path.to_path_buf()),
        listing,
        notes: Vec::new(),
        extras: Vec::new(),
    })
}

/// A layer installed before (its folder `dir`), kept as it was recorded.
pub fn installed_layer(part: ModPart, dir: &Path) -> Result<Layer, String> {
    let listing = list_source_files(dir)?;
    Ok(Layer { part, has_embedded_title: false, source: LayerSource::Installed(dir.to_path_buf()), listing, notes: Vec::new(), extras: Vec::new() })
}

/// Names laid over each other as on Windows: a path is matched without regard to case, and
/// each folder and file keeps the spelling it was first given.
#[derive(Default)]
struct Spellings(BTreeMap<String, String>);

impl Spellings {
    /// `rel` as it is spelled where it lands: each leading folder and the name as first given.
    fn land(&mut self, rel: &str) -> String {
        let mut spelled = String::new();
        for segment in rel.split('/') {
            let candidate = if spelled.is_empty() { segment.to_string() } else { format!("{spelled}/{segment}") };
            spelled = self.0.entry(candidate.to_ascii_lowercase()).or_insert(candidate).clone();
        }
        spelled
    }
}

/// The files the layers leave, in their order (a later layer's file replaces an earlier one).
pub fn merged_listing(layers: &[Layer], format: SourceFormat) -> SourceListing {
    let mut spellings = Spellings::default();
    let mut files: BTreeMap<String, SourceFileEntry> = BTreeMap::new();
    for layer in layers {
        for file in &layer.listing.files {
            let rel_path = spellings.land(&file.rel_path);
            files.insert(rel_path.to_ascii_lowercase(), SourceFileEntry { rel_path, size_bytes: file.size_bytes });
        }
    }
    let mut files: Vec<SourceFileEntry> = files.into_values().collect();
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let total_bytes = files.iter().map(|f| f.size_bytes).sum();
    SourceListing { format, files, total_bytes }
}

/// A layer's own paths that are among `left_out` (merged paths, compared without regard to case).
pub fn layer_skip(layer: &Layer, left_out: &[String]) -> BTreeSet<String> {
    let folded: BTreeSet<String> = left_out.iter().map(|p| p.to_ascii_lowercase()).collect();
    layer.listing.files.iter().filter(|f| folded.contains(&f.rel_path.to_ascii_lowercase())).map(|f| f.rel_path.clone()).collect()
}

/// What unpacking a layer writes: its files less the ones left out (and, for an installer
/// inside an archive, the installer itself first).
pub fn layer_bytes(layer: &Layer, skip: &BTreeSet<String>) -> f64 {
    let kept: f64 = layer.listing.files.iter().filter(|f| !skip.contains(&f.rel_path)).map(|f| f.size_bytes).sum();
    match layer.source {
        LayerSource::Inside { .. } => kept + layer.part.bytes,
        // Its data files are taken out of the download first.
        LayerSource::InnoSet { format, .. } if format != SourceFormat::Directory => kept + layer.part.bytes,
        // The solid reader writes the data tree before removing optional files.
        LayerSource::Inno { .. } => layer.listing.total_bytes,
        _ => kept,
    }
}

/// A writer to a file that reports the bytes written so far.
struct Counting<'a, 'b> {
    out: BufWriter<File>,
    digest: Sha256,
    rel: String,
    done: &'a Cell<f64>,
    progress: &'a RefCell<Progress<'b>>,
}

/// Reports a file being written and the bytes written so far.
type Progress<'b> = &'b mut dyn FnMut(&str, f64);

impl Write for Counting<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.out.write(buf)?;
        self.digest.update(&buf[..n]);
        self.done.set(self.done.get() + n as f64);
        let mut report = self.progress.borrow_mut();
        (*report)(&self.rel, self.done.get());
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Unpacks `layers` (in order) into `parts_dir/<part>-<order>/`, leaving out `left_out`.
/// Installers inside an archive are first taken out of it into `work` (once per archive,
/// all of them in one pass), each removed as soon as its files are out. A layer installed
/// before is linked in. `on_progress` gets the file and the bytes written so far.
pub fn unpack_layers(
    layers: &mut [Layer],
    left_out: &[String],
    parts_dir: &Path,
    work: &Path,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(&str, f64),
) -> Result<(), String> {
    let done = Cell::new(0.0);
    let progress = RefCell::new(on_progress);
    // The installers inside each archive, taken out together.
    let mut taken: BTreeMap<(PathBuf, String), PathBuf> = BTreeMap::new();
    let mut by_archive: BTreeMap<PathBuf, (SourceFormat, BTreeSet<String>)> = BTreeMap::new();
    for layer in layers.iter() {
        if let LayerSource::Inside { archive, format, rel } = &layer.source {
            by_archive.entry(archive.clone()).or_insert_with(|| (*format, BTreeSet::new())).1.insert(rel.clone());
        }
        if let LayerSource::InnoSet { archive, format, program, slices } = &layer.source {
            if *format != SourceFormat::Directory {
                let wanted = &mut by_archive.entry(archive.clone()).or_insert_with(|| (*format, BTreeSet::new())).1;
                wanted.extend(slices.iter().chain([program]).cloned());
            }
        }
    }
    if !by_archive.is_empty() {
        fs::create_dir_all(work).map_err(|e| format!("Failed creating {}: {e}", work.display()))?;
    }
    for (index, (archive, (format, wanted))) in by_archive.iter().enumerate() {
        let made: RefCell<Vec<(String, PathBuf)>> = RefCell::new(Vec::new());
        let mut digests = BTreeMap::new();
        let (done_ref, progress_ref, made_ref) = (&done, &progress, &made);
        copy_entries(
            archive,
            *format,
            wanted,
            cancel,
            &mut move |rel: &str| {
                let count = made_ref.borrow().len() + 1;
                let dest = work.join(format!("{index}-{count}.bin"));
                let file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest)
                    .map_err(|e| format!("Failed creating {}: {e}", dest.display()))?;
                made_ref.borrow_mut().push((rel.to_string(), dest));
                Ok(Counting {
                    digest: Sha256::new(),
                    out: BufWriter::with_capacity(1 << 16, file),
                    rel: file_name_of(rel).to_string(),
                    done: done_ref,
                    progress: progress_ref,
                })
            },
            &mut |rel, mut sink| {
                sink.flush().map_err(|e| format!("Failed writing {rel}: {e}"))?;
                digests.insert(rel.to_string(), crate::archive::hex_encode(&sink.digest.finalize()));
                Ok(())
            },
        )?;
        for layer in layers.iter_mut() {
            if let LayerSource::Inside { archive: path, rel, .. } = &layer.source {
                if path == archive {
                    layer.part.sha256 = digests.remove(rel);
                }
            }
        }
        for (rel, dest) in made.into_inner() {
            taken.insert((archive.clone(), rel), dest);
        }
    }
    for layer in layers {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        let dest = parts_dir.join(layer.dir_name());
        let skip = layer_skip(layer, left_out);
        let base = done.get();
        let mut report = |rel: &str, so_far: f64, _total: f64| {
            let mut report = progress.borrow_mut();
            (*report)(rel, base + so_far);
        };
        match &layer.source {
            LayerSource::Installer(path) | LayerSource::Plain(path) => {
                extract_source_to(path, &dest, &skip, cancel, &mut report)?;
                unpack_extras(path, layer, &dest, &skip, cancel, &mut report)?;
            }
            LayerSource::Inside { archive, rel, .. } => {
                let program = taken
                    .remove(&(archive.clone(), rel.clone()))
                    .ok_or_else(|| format!("{} could not be taken out of its download.", file_name_of(rel)))?;
                let result = extract_source_to(&program, &dest, &skip, cancel, &mut report)
                    .and_then(|_| unpack_extras(&program, layer, &dest, &skip, cancel, &mut report));
                let _ = fs::remove_file(&program);
                result?;
            }
            LayerSource::Inno { .. } => inno::unpack(layer, work, &dest, &skip, cancel, &mut report)?,
            LayerSource::InnoSet { archive, format, program, slices } => {
                let mut place = |rel: &String| {
                    if *format == SourceFormat::Directory {
                        return Ok(archive.join(rel));
                    }
                    taken
                        .remove(&(archive.clone(), rel.clone()))
                        .ok_or_else(|| format!("{} could not be taken out of its download.", file_name_of(rel)))
                };
                let program = place(program)?;
                let slices = slices.iter().map(place).collect::<Result<Vec<_>, String>>()?;
                inno_set::unpack(layer, &program, &slices, &dest, &skip, cancel, &mut report)?;
            }
            LayerSource::Installed(dir) => link_tree(dir, &dest, &layer.listing, &skip)?,
        }
        let kept: f64 = layer.listing.files.iter().filter(|f| !skip.contains(&f.rel_path)).map(|f| f.size_bytes).sum();
        done.set(base + kept);
    }
    let _ = fs::remove_dir_all(work);
    Ok(())
}

/// Writes the files a layer keeps from its extras (packed in the part's file `path`) into
/// `dest`, after the part's own files, leaving out `skip`.
fn unpack_extras(
    path: &Path,
    layer: &Layer,
    dest: &Path,
    skip: &BTreeSet<String>,
    cancel: &CancelToken,
    report: &mut dyn FnMut(&str, f64, f64),
) -> Result<(), String> {
    let from_extras: BTreeSet<&str> = layer.extras.iter().flat_map(|e| e.files.iter().map(String::as_str)).collect();
    let mut before: f64 = layer
        .listing
        .files
        .iter()
        .filter(|f| !skip.contains(&f.rel_path) && !from_extras.contains(f.rel_path.as_str()))
        .map(|f| f.size_bytes)
        .sum();
    for extra in &layer.extras {
        let files: BTreeSet<String> = extra.files.difference(skip).cloned().collect();
        let mut written = 0.0;
        extract_7z_range(path, extra.range, &files, dest, cancel, &mut |rel, so_far| {
            written = so_far;
            report(rel, before + so_far, 0.0);
        })?;
        before += written;
    }
    Ok(())
}

/// A retained part may now sit alongside a main part that makes some of its files optional.
fn link_tree(from: &Path, to: &Path, listing: &SourceListing, skip: &BTreeSet<String>) -> Result<(), String> {
    for file in &listing.files {
        if !skip.contains(&file.rel_path) {
            place(&from.join(&file.rel_path), &to.join(&file.rel_path))?;
        }
    }
    Ok(())
}

/// Puts `src` at `dst` as a hard link, else as a copy, replacing a file already there.
fn place(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    if dst.exists() {
        fs::remove_file(dst).map_err(|e| format!("Failed replacing {}: {e}", dst.display()))?;
    }
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map(|_| ()).map_err(|e| format!("Failed copying {}: {e}", src.display()))
}

/// Lays the layers out in `dest` in their order (`parts_dir/<part>-<order>/` each): a later
/// layer's file replaces an earlier one, and a name keeps the spelling it was first given.
pub fn compose(layers: &[Layer], parts_dir: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("Failed creating {}: {e}", dest.display()))?;
    let mut spellings = Spellings::default();
    for layer in layers {
        let dir = parts_dir.join(layer.dir_name());
        if !dir.is_dir() {
            continue;
        }
        for file in &list_source_files(&dir)?.files {
            place(&dir.join(&file.rel_path), &dest.join(spellings.land(&file.rel_path)))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(rel: &str, size: f64) -> SourceFileEntry {
        SourceFileEntry { rel_path: rel.to_string(), size_bytes: size }
    }

    fn layer(part: u32, order: u32, files: &[(&str, f64)]) -> Layer {
        Layer {
            has_embedded_title: false,
            part: ModPart { part, order, file_name: format!("p{part}.exe"), inside: None, kind: "paquet-builder".into(),
                            title: String::new(), download_sha256: None, sha256: None, bytes: 0.0, version: None, archive: None, listed_as: None },
            source: LayerSource::Plain(PathBuf::from("unused")),
            listing: SourceListing { format: SourceFormat::Installer, files: files.iter().map(|(r, s)| entry(r, *s)).collect(), total_bytes: 0.0 },
            notes: Vec::new(),
            extras: Vec::new(),
        }
    }

    #[test]
    fn later_layers_win_and_names_keep_their_first_spelling() {
        let layers = [
            layer(1, 1, &[("data/_lvl_pc/Side/aaa.lvl", 1.0), ("data/_lvl_pc/core.lvl", 2.0)]),
            layer(2, 1, &[("data/_lvl_pc/side/AAA.lvl", 5.0), ("data/_lvl_pc/side/bbb.lvl", 3.0)]),
        ];
        let merged = merged_listing(&layers, SourceFormat::Installer);
        let seen: Vec<(&str, f64)> = merged.files.iter().map(|f| (f.rel_path.as_str(), f.size_bytes)).collect();
        assert_eq!(seen, [("data/_lvl_pc/Side/aaa.lvl", 5.0), ("data/_lvl_pc/Side/bbb.lvl", 3.0), ("data/_lvl_pc/core.lvl", 2.0)]);
        assert_eq!(merged.total_bytes, 10.0);
        let skip = layer_skip(&layers[1], &["DATA/_lvl_pc/side/bbb.lvl".to_string()]);
        assert_eq!(skip.into_iter().collect::<Vec<_>>(), ["data/_lvl_pc/side/bbb.lvl"]);
    }

    #[test]
    fn installers_of_one_download_go_by_their_part_numbers_then_names() {
        let named = |name: &str| {
            let mut l = layer(1, 1, &[]);
            l.part.file_name = name.to_string();
            l
        };
        let ordered = number(vec![named("Pack DLC.exe"), named("Pack Part 2.exe"), named("Pack Part 10.exe"), named("Pack Part 1.exe")], 3);
        let names: Vec<(u32, u32, &str)> = ordered.iter().map(|l| (l.part.part, l.part.order, l.part.file_name.as_str())).collect();
        assert_eq!(names, [(3, 1, "Pack Part 1.exe"), (3, 2, "Pack Part 2.exe"), (3, 3, "Pack Part 10.exe"), (3, 4, "Pack DLC.exe")]);
    }
}
