//! Where content bytes come from. In a client or the local world thread the
//! JavaScript fetches each file and hands its bytes over (`MemFiles`); the
//! native tools read the content folder (`DirFiles`). Paths are the URL
//! paths the game fetches, without the leading slash: `maps/nab2/map.json`.

use std::cell::{Cell, RefCell};
use std::io::{self, Read};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use bfe_family::GameFamily;

use crate::layout::family_dir;

pub trait Files {
    /// The file's bytes, or None where a fetch would fail (404).
    fn read(&self, path: &str) -> Option<Rc<[u8]>>;

    /// A map for battle admission. Read through the same snapshot and limits as the full map.
    fn read_played(&self, path: &str) -> Option<Rc<[u8]>> {
        self.read(path).map(played)
    }
}

const LARGE: usize = 1024 * 1024;

/// Only the renderer reads placed plants.
pub fn played(bytes: Rc<[u8]>) -> Rc<[u8]> {
    reduced(&bytes).unwrap_or(bytes)
}

/// Installers can preserve file times. Compare every byte, which costs less
/// than hashing a large map again at each side check and admission step.
/// Bound the combined size of originals and reduced copies, across all mods.
fn reduced(bytes: &[u8]) -> Option<Rc<[u8]>> {
    const LIMIT: usize = 96 * LARGE;
    struct Map {
        original: Box<[u8]>,
        view: Box<[u8]>,
    }
    static MAPS: Mutex<Vec<Map>> = Mutex::new(Vec::new());
    if bytes.len() < LARGE { return None; }
    let held = || MAPS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(hit) = held().iter().find(|map| map.original.as_ref() == bytes) {
        return Some(Rc::from(&*hit.view));
    }
    let view = crate::json::without_placements(bytes)?;
    let size = bytes.len() + view.len();
    if size <= LIMIT && view.len() < LARGE {
        let mut cache = held();
        let used: usize = cache.iter().map(|map| map.original.len() + map.view.len()).sum();
        if used + size > LIMIT { cache.clear(); }
        cache.push(Map { original: Box::from(bytes), view: Box::from(&*view) });
    }
    Some(Rc::from(view))
}

/// A bounded map read for the rotation's side check.
pub fn read_played_file(path: &Path, limit: u32) -> io::Result<Rc<[u8]>> {
    let bytes = read_file(path, limit)?;
    Ok(reduced(&bytes).unwrap_or_else(|| Rc::from(bytes)))
}

/// Files handed over by the host, by path.
#[derive(Default)]
pub struct MemFiles {
    pub files: BTreeMap<String, Rc<[u8]>>,
}

impl MemFiles {
    pub fn insert(&mut self, path: &str, bytes: Vec<u8>) {
        self.files.insert(path.trim_start_matches('/').to_string(), Rc::from(bytes));
    }
}

impl Files for MemFiles {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        self.files.get(path.trim_start_matches('/')).cloned()
    }
}

fn invalid_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "expected a regular file within the size limit")
}

/// Open a regular file for bounded reads. The returned length belongs to
/// this handle. Readers must stay within it even if the file grows.
pub fn open_regular(path: &Path, limit: u32) -> io::Result<(std::fs::File, u32)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    if !std::fs::metadata(path)?.is_file() { return Err(invalid_file()); }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit.into() { return Err(invalid_file()); }
    Ok((file, meta.len() as u32))
}

/// Read a regular file up to the caller's byte budget, including if the file grows during the read.
pub fn read_file(path: &Path, limit: u32) -> io::Result<Vec<u8>> {
    let (mut file, length) = open_regular(path, limit)?;
    let mut bytes = Vec::with_capacity(length as usize);
    (&mut file).take(limit.into()).read_to_end(&mut bytes)?;
    if bytes.len() == limit as usize && file.read(&mut [0])? != 0 { return Err(invalid_file()); }
    Ok(bytes)
}

/// A UTF-8 configuration or content record with the same file budget.
pub fn read_text(path: &Path, limit: u32) -> io::Result<String> {
    String::from_utf8(read_file(path, limit)?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// A content folder on disk (`BFE_CONTENT_DIR`), read once a file for one game
/// family (flat `<content>` for `swbf1`, `<content>/swbf2/.content` for `swbf2`).
/// Records every path asked for, found or not, so a host knows what to fetch.
pub struct DirFiles {
    pub root: PathBuf,
    pub family: GameFamily,
    cache: RefCell<BTreeMap<String, Option<Rc<[u8]>>>>,
    pub asked: RefCell<Vec<String>>,
    bytes_left: Cell<u32>,
    refused: Cell<bool>,
}

impl DirFiles {
    /// Admission must distinguish a missing optional file from exhaustion of the read budget.
    pub fn check_budget(&self) -> Result<(), String> {
        if self.refused.get() { Err("prepared content exceeds the file or path budget".into()) } else { Ok(()) }
    }

    /// Opens a shared content root and resolves `family` once via [`family_dir`].
    pub fn new(root: impl Into<PathBuf>, family: GameFamily) -> Self {
        let root = family_dir(&root.into(), family);
        Self::from_resolved_root(root, family)
    }

    /// Opens an already family-resolved content root without applying [`family_dir`] again.
    pub fn from_resolved_root(root: impl Into<PathBuf>, family: GameFamily) -> Self {
        DirFiles {
            root: root.into(),
            family,
            cache: RefCell::new(BTreeMap::new()),
            asked: RefCell::new(Vec::new()),
            bytes_left: Cell::new(1024 * 1024 * 1024),
            refused: Cell::new(false),
        }
    }
}

/// A fetched path as a content folder names its file: no leading slash and,
/// as the headless shim resolves a URL, no query string.
fn file_path(path: &str) -> &str {
    let path = path.trim_start_matches('/');
    path.split('?').next().unwrap_or(path)
}

impl Files for DirFiles {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        let path = file_path(path);
        if let Some(hit) = self.cache.borrow().get(path) {
            return hit.clone();
        }
        if self.cache.borrow().len() >= 65_536 || path.len() > 4096
            || Path::new(path).components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            self.refused.set(true);
            return None;
        }
        self.asked.borrow_mut().push(path.to_string());
        let limit = self.bytes_left.get().min(512 * 1024 * 1024);
        let bytes = match read_file(&self.root.join(path), limit) {
            Ok(bytes) => {
                self.bytes_left.set(self.bytes_left.get() - bytes.len() as u32);
                Some(Rc::from(bytes))
            }
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData { self.refused.set(true); }
                None
            }
        };
        self.cache.borrow_mut().insert(path.to_string(), bytes.clone());
        bytes
    }
}

/// The files one reading saw, by path, found or not: one generation of a
/// content folder that a later reading can be held to. It can move between
/// threads, unlike the readers.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Pinned {
    files: BTreeMap<String, Option<Arc<[u8]>>>,
}

impl Pinned {
    /// How many paths it holds.
    pub fn len(&self) -> usize { self.files.len() }
    pub fn is_empty(&self) -> bool { self.files.is_empty() }
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pinned({} files)", self.files.len())
    }
}

/// Reads through `files` and keeps what each path gave, found or not.
pub struct Recorder<'a> {
    files: &'a dyn Files,
    seen: RefCell<Pinned>,
}

impl<'a> Recorder<'a> {
    pub fn new(files: &'a dyn Files) -> Self { Self { files, seen: Default::default() } }
    /// The generation it read.
    pub fn pinned(self) -> Pinned { self.seen.into_inner() }
}

impl Files for Recorder<'_> {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        let path = file_path(path);
        if let Some(seen) = self.seen.borrow().files.get(path) {
            return seen.as_deref().map(Rc::from);
        }
        if path.len() > 4096 || self.seen.borrow().files.len() >= 65_536 { return None; }
        let bytes = self.files.read(path);
        self.seen.borrow_mut().files.insert(path.to_string(), bytes.as_deref().map(Arc::from));
        bytes
    }
}

/// Reads a pinned generation where it has the path, found or not, and
/// `files` for every other path.
pub struct PinnedFiles<'a> {
    pinned: Option<&'a Pinned>,
    files: &'a dyn Files,
}

impl<'a> PinnedFiles<'a> {
    pub fn new(pinned: Option<&'a Pinned>, files: &'a dyn Files) -> Self { Self { pinned, files } }
}

impl Files for PinnedFiles<'_> {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        match self.pinned.and_then(|pinned| pinned.files.get(file_path(path))) {
            Some(pinned) => pinned.as_deref().map(Rc::from),
            None => self.files.read(path),
        }
    }
}

#[cfg(test)]
mod pinned_tests {
    use super::*;

    // What one reading saw stays what a pinned reading gets, whatever the
    // folder holds afterwards: a changed file, a file that appeared where the
    // reading found none; a path it did not read comes from the folder.
    #[test]
    fn a_pinned_reading_gets_the_generation_the_recorder_saw() {
        let root = std::env::temp_dir().join(format!("bfe-content-pinned-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sides/rep")).unwrap();
        std::fs::write(root.join("sides/rep/units.json"), b"first").unwrap();
        std::fs::write(root.join("unread.json"), b"later").unwrap();
        let pinned = {
            let disk = DirFiles::new(&root, GameFamily::Swbf1);
            let recorder = Recorder::new(&disk);
            assert_eq!(recorder.read("/sides/rep/units.json").as_deref(), Some(&b"first"[..]));
            assert_eq!(recorder.read("maps/none.json?x=1"), None);
            assert_eq!(recorder.read("sides/rep/units.json").as_deref(), Some(&b"first"[..]));
            recorder.pinned()
        };
        assert_eq!(pinned.len(), 2);
        std::fs::write(root.join("sides/rep/units.json"), b"second").unwrap();
        std::fs::create_dir_all(root.join("maps")).unwrap();
        std::fs::write(root.join("maps/none.json"), b"appeared").unwrap();
        let disk = DirFiles::new(&root, GameFamily::Swbf1);
        let held = PinnedFiles::new(Some(&pinned), &disk);
        assert_eq!(held.read("sides/rep/units.json").as_deref(), Some(&b"first"[..]));
        assert_eq!(held.read("/maps/none.json"), None);
        assert_eq!(held.read("unread.json").as_deref(), Some(&b"later"[..]));
        let unpinned = PinnedFiles::new(None, &disk);
        assert_eq!(unpinned.read("sides/rep/units.json").as_deref(), Some(&b"second"[..]));
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod played_tests {
    use super::*;

    #[test]
    fn a_remembered_map_still_counts_against_read_limits() {
        let root = std::env::temp_dir().join(format!("bfe-map-limit-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("map.json");
        let mut map = br#"{"foliage":{"instances":[1]}}"#.to_vec();
        map.resize(LARGE, b' ');
        std::fs::write(&path, &map).unwrap();
        assert!(read_played_file(&path, LARGE as u32).unwrap().len() < LARGE);
        let limited = read_played_file(&path, 100);
        let disk = DirFiles::new(&root, GameFamily::Swbf1);
        disk.bytes_left.set(100);
        let played = disk.read_played("map.json");
        std::fs::remove_dir_all(root).unwrap();
        assert!(limited.is_err());
        assert!(played.is_none() && disk.check_budget().is_err());
    }
}
