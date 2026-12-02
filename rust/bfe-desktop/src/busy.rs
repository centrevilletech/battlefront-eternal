//! Renames and removals that wait out another program holding a file for a moment.
//!
//! Windows refuses to rename, replace or remove a file, or a folder with a file in it, while
//! another program has that file open without sharing it for this: an antivirus scanning a file
//! just written, the search indexer, Explorer making a thumbnail. It answers "access denied" (5),
//! "sharing violation" (32) or "lock violation" (33), and those programs let go within a second
//! or two. The preparation's renames and removals try again over about three seconds before they
//! give up, as the preparation tools do (`tools/zero_retry.py`); a file that stays held is
//! reported as before. Other platforms never refuse for this and give those numbers other
//! meanings, so nothing waits there.

use std::fs;
use std::io;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

/// The waits between tries (3.18 s in all), as `tools/zero_retry.py` has them.
const WAITS: [Duration; 11] = [
    Duration::from_millis(10),
    Duration::from_millis(20),
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(300),
    Duration::from_millis(500),
    Duration::from_millis(500),
    Duration::from_millis(500),
    Duration::from_millis(500),
    Duration::from_millis(500),
];

/// Whether Windows answered that another program has the file open.
pub fn busy(error: &io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

/// [`busy`], or a folder still "not empty" (145) because a file removed from it is held until
/// the other program lets go.
fn emptying(error: &io::Error) -> bool {
    busy(error) || cfg!(windows) && error.raw_os_error() == Some(145)
}

/// `op`, tried again after each wait while Windows answers that another program holds the file.
pub fn retry<T>(op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_while(busy, &WAITS, op)
}

fn retry_while<T>(
    transient: impl Fn(&io::Error) -> bool,
    waits: &[Duration],
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    for wait in waits {
        match op() {
            Err(error) if transient(&error) => sleep(*wait),
            done => return done,
        }
    }
    op()
}

/// [`fs::rename`], waiting out a held file (in a folder that is renamed, any file in it).
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry(|| fs::rename(from, to))
}

/// [`fs::remove_file`], waiting out a held file.
pub fn remove_file(path: &Path) -> io::Result<()> {
    retry(|| fs::remove_file(path))
}

/// [`fs::remove_dir`], waiting out a file removed from the folder that is still held.
pub fn remove_dir(path: &Path) -> io::Result<()> {
    retry_while(emptying, &WAITS, || fs::remove_dir(path))
}

/// [`fs::remove_dir_all`], waiting out held files; each try goes on from where the last stopped.
pub fn remove_dir_all(path: &Path) -> io::Result<()> {
    retry_while(emptying, &WAITS, || fs::remove_dir_all(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_held_file_is_tried_again_and_anything_else_is_not() {
        let held = |e: &io::Error| e.kind() == io::ErrorKind::WouldBlock;
        let calls = Cell::new(0);
        let twice = || {
            calls.set(calls.get() + 1);
            if calls.get() < 3 { Err(io::Error::from(io::ErrorKind::WouldBlock)) } else { Ok("done") }
        };
        assert_eq!(retry_while(held, &[Duration::ZERO; 4], twice).unwrap(), "done");
        assert_eq!(calls.get(), 3);
        calls.set(0);
        let other = || -> io::Result<()> {
            calls.set(calls.get() + 1);
            Err(io::Error::from(io::ErrorKind::NotFound))
        };
        assert_eq!(retry_while(held, &[Duration::ZERO; 4], other).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(calls.get(), 1);
        calls.set(0);
        let always = || -> io::Result<()> {
            calls.set(calls.get() + 1);
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        };
        assert!(retry_while(held, &[Duration::ZERO; 3], always).is_err());
        assert_eq!(calls.get(), 4);
        // The whole wait stays short: a file held longer is a real failure.
        assert!(WAITS.iter().sum::<Duration>() < Duration::from_secs(4));
        // Elsewhere these numbers mean other things (a broken pipe, an input/output error).
        for code in [5, 32, 33, 145] {
            assert_eq!(busy(&io::Error::from_raw_os_error(code)), cfg!(windows) && code != 145, "{code}");
            assert_eq!(emptying(&io::Error::from_raw_os_error(code)), cfg!(windows), "{code}");
        }
    }

    /// Keeps `path` open the way an antivirus scan does (sharing neither rename nor removal),
    /// from another thread, for `held`.
    #[cfg(windows)]
    fn hold(path: &Path, held: Duration) -> std::thread::JoinHandle<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap();
        std::thread::spawn(move || {
            sleep(held);
            drop(file);
        })
    }

    #[cfg(windows)]
    #[test]
    fn a_file_another_program_holds_for_a_moment_is_still_renamed_and_removed() {
        let root = std::env::temp_dir().join(format!("bfe-busy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("stage/maps")).unwrap();
        let (target, part) = (root.join("units.json"), root.join(".units.json.part"));
        fs::write(&target, b"old").unwrap();
        fs::write(&part, b"new").unwrap();
        let holder = hold(&target, Duration::from_millis(600));
        // What every rename did before: refused at once.
        let refused = fs::rename(&part, &target).unwrap_err();
        assert!(busy(&refused), "{refused:?}");
        rename(&part, &target).unwrap();
        holder.join().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        // A folder with a held file in it is moved, and removed, once the file is let go.
        fs::write(root.join("stage/maps/geom.bin"), b"geometry").unwrap();
        let holder = hold(&root.join("stage/maps/geom.bin"), Duration::from_millis(600));
        rename(&root.join("stage"), &root.join("live")).unwrap();
        holder.join().unwrap();
        let holder = hold(&root.join("live/maps/geom.bin"), Duration::from_millis(600));
        remove_dir_all(&root.join("live")).unwrap();
        holder.join().unwrap();
        assert!(!root.join("live").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
