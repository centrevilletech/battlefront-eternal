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
use std::io;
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

    /// The folder of `bank`.
    pub fn bank(&self, bank: &str) -> PathBuf {
        self.folder.join(bank)
    }

    /// The file that the manifest of `bank` names `file`: the bank's own, else for a stream the one
    /// the banks share.
    pub fn file(&self, bank: &str, file: &str) -> Option<PathBuf> {
        if !is_plain_name(bank) || !file.split('/').all(is_plain_name) {
            return None;
        }
        self.contained(self.folder.join(bank).join(file)).or_else(|| self.shared(file))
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

    /// The place for a new file `rel`, its folder made. An error when a link on the way leads out of
    /// this folder: nothing is made there.
    pub fn target(&mut self, rel: &str) -> io::Result<PathBuf> {
        let refused = || io::Error::new(io::ErrorKind::InvalidInput, format!("{rel} is not inside the folder"));
        if rel.is_empty() || rel.contains('\0') || !Path::new(rel).components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(refused());
        }
        let target = self.folder.join(rel);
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
        let find = |bank: &str, file: &str| EnhancedSound::at(&dir).file(bank, file);
        assert_eq!(find("qq1cw", "streams/vo/1.opus"), Some(own.clone()));
        assert_eq!(find("no-such-bank", "streams/vo/1.opus"), Some(shared.clone()));
        fs::remove_file(own).unwrap();
        assert_eq!(find("qq1cw", "streams/vo/1.opus"), Some(shared));
        assert_eq!(find("qq1cw", "streams/vo/2.opus"), None);
        assert!(find("qq1cw", "samples/1.flac").is_some());
        assert_eq!(find("qq1cw", "samples/2.flac"), None, "only streams are played from the shared folder");
        assert_eq!(EnhancedSound::at(&dir.join("absent")).file("qq1cw", "streams/vo/1.opus"), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_is_no_streams_is_refused() {
        let dir = temp_dir("names");
        put(&dir.join("audio/enhanced/secret.opus"));
        put(&dir.join("audio/enhanced/streams/vo/1.opus"));
        put(&dir.join("audio/enhanced/streams/vo/1.json"));
        let sound = EnhancedSound::at(&dir);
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
            assert_eq!(sound.file("vo", bad), None, "{bad:?}");
        }
        for bank in ["", "..", ".", "a/b", "a\\b", "c:", "a\0"] {
            assert_eq!(sound.file(bank, "streams/vo/1.opus"), None, "{bank:?}");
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
            assert_eq!(sound.file(bank, "streams/vo/1.opus"), None, "{bank}");
        }
        assert_eq!(sound.shared("streams/vo/1.opus"), None);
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
}
