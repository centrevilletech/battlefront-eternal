//! Where the files of the Enhanced sound are: `audio/enhanced/` of a prepared folder, made by
//! `tools/enhance_audio.py`. Each battle bank has a folder with its manifest and samples. A stream
//! belongs to every bank that plays it: `streams/<stream>/<file>.opus` in a manifest is the bank's
//! own file, as preparations linked one into each bank's folder, else the shared one at the same
//! place in `audio/enhanced/`.
//!
//! A manifest can come with a mod, and what it names is linked into other folders. So a file
//! counts only when its real place is inside the prepared folder, whatever links lead there, and a
//! link is only made in a folder that really is inside the one being filled.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// One name of a path that means the same file on every system: no separator, drive, wildcard or
/// control character (NUL), and not ending in the dots and spaces Windows drops (`.` and `..` too).
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

/// Whether `file`, as a manifest names it, is a stream's: `streams/<stream>/<file>.opus`, the only
/// form the tools have ever written.
pub fn is_enhanced_stream(file: &str) -> bool {
    let mut parts = file.split('/');
    parts.next() == Some("streams")
        && parts.next().is_some_and(is_plain_name)
        && parts.next().is_some_and(|name| is_plain_name(name) && Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("opus")))
        && parts.next().is_none()
}

/// The Enhanced sound of one prepared folder.
pub struct EnhancedSound {
    folder: PathBuf,
    /// The prepared folder's real place. None when there is no such folder: it has no file.
    root: Option<PathBuf>,
    /// The folders looked in, and whether each really is inside `root`.
    inside: RefCell<BTreeMap<PathBuf, bool>>,
}

impl EnhancedSound {
    /// `family_root`: the folder with a game's `maps/`, `audio/` and so on.
    pub fn at(family_root: &Path) -> Self {
        Self { folder: family_root.join("audio/enhanced"), root: fs::canonicalize(family_root).ok(), inside: RefCell::default() }
    }

    /// The manifest of `bank`.
    pub fn manifest(&self, bank: &str) -> Option<PathBuf> {
        is_plain_name(bank).then(|| self.contained(self.folder.join(bank).join("manifest.json")))?
    }

    /// The stream that the manifest of `bank` names `file`: the bank's own, else the one the banks
    /// share.
    pub fn stream(&self, bank: &str, file: &str) -> Option<PathBuf> {
        if !is_plain_name(bank) || !is_enhanced_stream(file) {
            return None;
        }
        self.contained(self.folder.join(bank).join(file)).or_else(|| self.shared(file))
    }

    /// The sample that the manifest of `bank` names `file` (`samples/<id>.flac`), in the bank's folder.
    pub fn sample(&self, bank: &str, file: &str) -> Option<PathBuf> {
        let name = file.strip_prefix("samples/")?;
        (is_plain_name(bank) && is_plain_name(name)).then(|| self.contained(self.folder.join(bank).join(file)))?
    }

    /// The stream `file` that the banks share.
    pub fn shared(&self, file: &str) -> Option<PathBuf> {
        is_enhanced_stream(file).then(|| self.contained(self.folder.join(file)))?
    }

    /// `path` when it is a file whose real place is inside the prepared folder.
    fn contained(&self, path: PathBuf) -> Option<PathBuf> {
        let kind = fs::symlink_metadata(&path).ok()?.file_type();
        let inside = if kind.is_file() {
            // Thousands of files are in a few folders: each folder is resolved once.
            let folder = path.parent()?;
            let known = self.inside.borrow().get(folder).copied();
            known.unwrap_or_else(|| {
                let inside = self.holds(folder);
                self.inside.borrow_mut().insert(folder.to_path_buf(), inside);
                inside
            })
        } else {
            kind.is_symlink() && path.is_file() && self.holds(&path)
        };
        inside.then_some(path)
    }

    fn holds(&self, path: &Path) -> bool {
        self.root.as_ref().is_some_and(|root| fs::canonicalize(path).is_ok_and(|real| real.starts_with(root)))
    }
}

/// A folder being filled with links.
pub struct LinkFolder {
    folder: PathBuf,
    root: PathBuf,
    /// Its folders that are there and really are inside it.
    ready: BTreeSet<PathBuf>,
}

impl LinkFolder {
    pub fn at(folder: &Path) -> io::Result<Self> {
        Ok(Self { folder: folder.to_path_buf(), root: fs::canonicalize(folder)?, ready: BTreeSet::new() })
    }

    fn refused(rel: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, format!("{rel} is not inside the folder"))
    }

    fn place(&self, rel: &str) -> io::Result<PathBuf> {
        let plain = !rel.is_empty() && !rel.contains('\0') && Path::new(rel).components().all(|part| matches!(part, Component::Normal(_)));
        plain.then(|| self.folder.join(rel)).ok_or_else(|| Self::refused(rel))
    }

    /// The file `rel` that is here now, None without one. An error when it is a link or one on the
    /// way to it leads out of this folder. Looked up at each call, for a file about to be read or
    /// written over.
    pub fn existing(&self, rel: &str) -> io::Result<Option<PathBuf>> {
        let path = self.place(rel)?;
        let kind = match fs::symlink_metadata(&path) {
            Ok(there) => there.file_type(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !kind.is_file() || !fs::canonicalize(&path)?.starts_with(&self.root) {
            return Err(Self::refused(rel));
        }
        Ok(Some(path))
    }

    /// Puts `bytes` in the place of the file `rel` ([`Self::existing`]), which can be a hard link: the
    /// other names of the old file keep it. They are written to a new file first, never to one that is
    /// there or that a link leads to.
    pub fn replace(&self, rel: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.existing(rel)?.ok_or(io::ErrorKind::NotFound)?;
        let mut number = 0u32;
        let (part, mut file) = loop {
            let part = path.with_extension(format!("{}-{number}.part", std::process::id()));
            match fs::OpenOptions::new().write(true).create_new(true).open(&part) {
                Ok(file) => break (part, file),
                // Something has the name. Windows says of a folder that it may not be opened.
                Err(_) if number < 1000 && fs::symlink_metadata(&part).is_ok() => number += 1,
                Err(error) => return Err(error),
            }
        };
        let written = file.write_all(bytes);
        drop(file);
        written.and_then(|()| fs::rename(&part, &path)).inspect_err(|_| drop(fs::remove_file(&part)))
    }

    /// The place for a new file `rel`, its folder made. An error when a link on the way leads out of
    /// this folder: nothing is made there.
    pub fn target(&mut self, rel: &str) -> io::Result<PathBuf> {
        let refused = || Self::refused(rel);
        let target = self.place(rel)?;
        let parent = target.parent().ok_or_else(refused)?;
        if !self.ready.contains(parent) {
            // What is there of the way to it, before anything is made below that.
            let there = parent.ancestors().find(|folder| fs::symlink_metadata(folder).is_ok()).ok_or_else(refused)?;
            if !fs::canonicalize(there)?.starts_with(&self.root) {
                return Err(refused());
            }
            fs::create_dir_all(parent)?;
            self.ready.insert(parent.to_path_buf());
        }
        if fs::symlink_metadata(&target).is_ok_and(|there| there.file_type().is_symlink()) {
            return Err(refused());
        }
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-enhanced-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    /// A folder that is a link to another: a symbolic link, or on Windows a junction, which needs
    /// no rights to make.
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link.components().collect::<PathBuf>()).arg(target.components().collect::<PathBuf>()).output().unwrap().status.success());
    }

    #[test]
    fn a_stream_is_the_banks_own_before_the_shared_one() {
        let dir = temp_dir("order");
        let (own, shared) = (dir.join("audio/enhanced/qq1cw/streams/vo/1.opus"), dir.join("audio/enhanced/streams/vo/1.opus"));
        put(&own);
        put(&shared);
        put(&dir.join("audio/enhanced/qq1cw/samples/1.flac"));
        put(&dir.join("audio/enhanced/samples/2.flac"));
        let find = |bank: &str, file: &str| EnhancedSound::at(&dir).stream(bank, file);
        assert_eq!(find("qq1cw", "streams/vo/1.opus"), Some(own.clone()));
        assert_eq!(find("no-such-bank", "streams/vo/1.opus"), Some(shared.clone()));
        fs::remove_file(own).unwrap();
        assert_eq!(find("qq1cw", "streams/vo/1.opus"), Some(shared));
        assert_eq!(find("qq1cw", "streams/vo/2.opus"), None);
        let sound = EnhancedSound::at(&dir);
        assert!(sound.sample("qq1cw", "samples/1.flac").is_some());
        assert_eq!(sound.sample("qq1cw", "samples/2.flac"), None, "only streams are played from the shared folder");
        assert_eq!(EnhancedSound::at(&dir.join("absent")).stream("qq1cw", "streams/vo/1.opus"), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_is_no_streams_is_refused() {
        let dir = temp_dir("names");
        put(&dir.join("audio/enhanced/secret.opus"));
        put(&dir.join("audio/enhanced/streams/vo/1.opus"));
        put(&dir.join("audio/enhanced/streams/vo/1.json"));
        let sound = EnhancedSound::at(&dir);
        // Files that are there, in the bank's folder and beside it: only their names are wrong.
        let there = ["loose.opus", "streams/1.opus", "streams/vo/1.json", "streams/vo/a/1.opus", "streams/vo/1", "samples/1.opus", "samples/a/1.flac"];
        for name in there {
            put(&dir.join("audio/enhanced").join(name));
            put(&dir.join("audio/enhanced/qq1cw").join(name));
            assert_eq!(sound.stream("qq1cw", name), None, "{name}");
            assert_eq!(sound.shared(name), None, "{name}");
            assert_eq!(sound.sample("qq1cw", name).is_some(), name == "samples/1.opus", "{name}");
        }
        put(&dir.join("audio/enhanced/qq1cw/streams/vo/1.opus"));
        assert_eq!(sound.sample("qq1cw", "streams/vo/1.opus"), None);
        for good in ["streams/vo/1.opus", "streams/cw_tac_vo/0x1f2e.5.1.opus"] {
            assert!(is_enhanced_stream(good), "{good}");
        }
        for bad in ["", "streams", "streams/1.opus", "streams//1.opus", "streams/../secret.opus", "streams/vo/..", "../secret.opus",
                    "streams/vo/../../secret.opus", "/streams/vo/1.opus", "streams\\vo/1.opus", "streams/vo\\1.opus", "streams/c:/1.opus",
                    "streams/vo/1.opus:x", "samples/vo/1.opus", "streams/vo/1.json", "streams/vo/.opus", "streams/vo/1.opus\0",
                    "streams/vo\0/1.opus", "streams/vo/1\0.opus", "streams/vo/1.opus ", "streams/.. /1.opus", "streams/vo/1.opus?x",
                    "streams/vo/a/1.opus", "Streams/vo/1.opus"] {
            assert!(!is_enhanced_stream(bad), "{bad:?}");
            assert_eq!(sound.shared(bad), None, "{bad:?}");
            assert_eq!(sound.stream("qq1cw", bad), None, "{bad:?}");
            assert_eq!(sound.sample("qq1cw", bad), None, "{bad:?}");
        }
        for bank in ["", "..", ".", "a/b", "a\\b", "c:", "a\0"] {
            assert_eq!(sound.stream(bank, "streams/vo/1.opus"), None, "{bank:?}");
            assert_eq!(sound.manifest(bank), None, "{bank:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_leads_out_of_the_prepared_one_has_no_files() {
        let dir = temp_dir("escape");
        let (root, outside) = (dir.join("root"), dir.join("outside"));
        put(&outside.join("1.opus"));
        put(&outside.join("vo/1.opus"));
        put(&outside.join("streams/vo/1.opus"));
        put(&outside.join("samples/1.flac"));
        put(&outside.join("manifest.json"));
        put(&root.join("audio/enhanced/kept/1.opus"));
        fs::create_dir_all(root.join("audio/enhanced/streams")).unwrap();
        fs::create_dir_all(root.join("audio/enhanced/qq1cw")).unwrap();
        // The stream's folder, a bank's streams and a whole bank; one that stays inside is a folder like any.
        link_folder(&outside, &root.join("audio/enhanced/streams/vo"));
        link_folder(&outside, &root.join("audio/enhanced/qq1cw/streams"));
        link_folder(&outside, &root.join("audio/enhanced/qq1gcw"));
        link_folder(&root.join("audio/enhanced/kept"), &root.join("audio/enhanced/streams/within"));
        let sound = EnhancedSound::at(&root);
        assert!(root.join("audio/enhanced/qq1cw/streams/vo/1.opus").is_file(), "the links do lead there");
        for bank in ["qq1cw", "qq1gcw", "other"] {
            assert_eq!(sound.stream(bank, "streams/vo/1.opus"), None, "{bank}");
        }
        assert_eq!(sound.shared("streams/vo/1.opus"), None);
        assert!(root.join("audio/enhanced/qq1gcw/manifest.json").is_file());
        assert_eq!((sound.manifest("qq1gcw"), sound.sample("qq1gcw", "samples/1.flac")), (None, None));
        assert!(sound.shared("streams/within/1.opus").is_some());
        // The prepared folder itself may be reached through a link.
        link_folder(&root, &dir.join("moved"));
        assert!(EnhancedSound::at(&dir.join("moved")).shared("streams/within/1.opus").is_some());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("1.opus"), root.join("audio/enhanced/kept/2.opus")).unwrap();
            assert_eq!(sound.shared("streams/within/2.opus"), None, "a file that is a link out");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_is_only_made_inside_the_folder_being_filled() {
        let dir = temp_dir("target");
        let (root, outside) = (dir.join("root"), dir.join("outside"));
        fs::create_dir_all(root.join("audio")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        link_folder(&outside, &root.join("audio/enhanced"));
        let mut links = LinkFolder::at(&root).unwrap();
        assert!(links.target("audio/enhanced/streams/vo/1.opus").is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "nothing is made there");
        let target = links.target("audio/streams/vo/1.opus").unwrap();
        assert!(target.parent().unwrap().is_dir() && !target.exists());
        assert!(links.target("audio/streams/vo/2.opus").is_ok());
        for bad in ["", "..", "../1.opus", "audio/../../1.opus", "/1.opus", "a\0b"] {
            assert!(links.target(bad).is_err(), "{bad:?}");
        }
        assert!(LinkFolder::at(&dir.join("absent")).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_is_only_written_over_inside_the_folder_and_only_under_its_own_name() {
        let dir = temp_dir("replace");
        let (root, outside) = (dir.join("root"), dir.join("outside"));
        put(&outside.join("manifest.json"));
        put(&root.join("bank/manifest.json"));
        fs::hard_link(root.join("bank/manifest.json"), dir.join("library.json")).unwrap();
        let links = LinkFolder::at(&root).unwrap();
        links.replace("bank/manifest.json", b"new").unwrap();
        assert_eq!(fs::read_to_string(root.join("bank/manifest.json")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dir.join("library.json")).unwrap(), "x", "the library's name of the file keeps it");
        assert_eq!(fs::read_dir(root.join("bank")).unwrap().count(), 1);
        // The names it would write to first are links: to a file elsewhere, to a folder, to nothing.
        let part = |number: u32| root.join(format!("bank/manifest.{}-{number}.part", std::process::id()));
        fs::hard_link(outside.join("manifest.json"), part(0)).unwrap();
        link_folder(&outside, &part(1));
        #[cfg(unix)]
        for (number, to) in [(2, outside.join("manifest.json")), (3, outside.join("absent.json"))] {
            std::os::unix::fs::symlink(to, part(number)).unwrap();
        }
        let planted = fs::read_dir(root.join("bank")).unwrap().count();
        links.replace("bank/manifest.json", b"newer").unwrap();
        assert_eq!(fs::read_to_string(root.join("bank/manifest.json")).unwrap(), "newer");
        assert_eq!(fs::read_to_string(part(0)).unwrap(), "x");
        assert_eq!(fs::read_to_string(outside.join("manifest.json")).unwrap(), "x");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1, "nothing is made where they lead");
        assert_eq!(fs::read_dir(root.join("bank")).unwrap().count(), planted, "and its own is gone");
        assert_eq!(links.existing("bank/other.json").unwrap(), None);
        assert!(links.replace("bank/other.json", b"new").is_err());
        assert!(links.existing("../outside/manifest.json").is_err() && links.existing("bank").is_err());
        // The folder becomes a link after it was looked at before.
        fs::remove_dir_all(root.join("bank")).unwrap();
        link_folder(&outside, &root.join("bank"));
        assert!(links.existing("bank/manifest.json").is_err());
        assert!(links.replace("bank/manifest.json", b"new").is_err());
        assert_eq!(fs::read_to_string(outside.join("manifest.json")).unwrap(), "x");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
