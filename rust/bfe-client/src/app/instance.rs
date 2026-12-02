//! One game at a time per player's data folder.
//!
//! Two copies of the game started for the same player share the settings, the logs and the
//! library: a second start (a double click on the desktop icon while the game is preparing)
//! would prepare into the same folders as the one already running. The game a player starts holds a lock in
//! the player's data folder (`running.lock`) for as long as it runs; a second start finds it
//! held, says so and ends. A start that a version handed off to (an update) waits for the version
//! that started it to end, in the background, and then holds the lock itself.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::sync::OnceLock;

/// The lock file in the player's data folder.
pub const LOCK_NAME: &str = "running.lock";

/// What a player who started the game a second time is told.
pub const ALREADY_RUNNING: &str = "Battlefront Eternal is already running. Switch to its window (look on the \
taskbar), or close it before you start the game again.";

/// The lock this process holds, kept until it ends.
static HELD: OnceLock<File> = OnceLock::new();

fn open(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    OpenOptions::new().create(true).truncate(false).read(true).write(true).open(dir.join(LOCK_NAME))
}

/// The lock of `dir`, held by the returned file, or `None` when another process holds it.
fn try_claim(dir: &Path) -> io::Result<Option<File>> {
    let file = open(dir)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Takes the lock of the player's data folder `dir` for the rest of this process: `false` when
/// another start of the game holds it. A folder where no lock can be taken (a file system without
/// locks) never stops the game.
pub fn claim(dir: &Path) -> bool {
    match try_claim(dir) {
        Ok(Some(file)) => {
            let _ = HELD.set(file);
            true
        }
        Ok(None) => false,
        Err(error) => {
            eprintln!("game: no lock in {} ({error}); not checking for another start", dir.display());
            true
        }
    }
}

/// For a start another version handed off to: takes the lock once that version has ended, in the
/// background (it waits for this start to show its window before it ends).
pub fn claim_after_handoff(dir: &Path) {
    let dir = dir.to_path_buf();
    let _ = std::thread::Builder::new().name("bfe-instance-lock".into()).spawn(move || {
        if let Ok(file) = open(&dir) {
            if file.lock().is_ok() {
                let _ = HELD.set(file);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_finds_the_lock_held_until_the_first_ends() {
        let dir = std::env::temp_dir().join(format!("bfe-instance-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let running = try_claim(&dir.join("user data")).unwrap().expect("the running game holds the lock");
        assert!(try_claim(&dir.join("user data")).unwrap().is_none(), "a second start sees it held");
        drop(running);
        assert!(try_claim(&dir.join("user data")).unwrap().is_some(), "free again once the running game ended");
        let _ = fs::remove_dir_all(&dir);
    }
}
