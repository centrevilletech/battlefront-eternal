//! One game at a time per player's data folder.
//!
//! Two copies of the game started for the same player share the settings, the logs and the
//! library: a second start (a double click on the desktop icon while the game is preparing)
//! would prepare into the same folders as the one already running. The game a player starts holds a lock in
//! the player's data folder (`running.lock`) for as long as it runs; a second start finds it
//! held, asks the running game to bring its window forward (`running.focus`) and ends, or, when
//! no answer comes, says the game is already running. A start that a version handed off to (an
//! update) waits for the version that started it to end, in the background, and then holds the
//! lock itself.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The lock file in the player's data folder.
pub const LOCK_NAME: &str = "running.lock";

/// A second start's request to bring the running game's window forward, in the player's data
/// folder: the running game takes it away when it has, which tells the second start it was seen.
pub const FOCUS_NAME: &str = "running.focus";

/// The focus request this process answers (set once it holds the lock).
static FOCUS_FILE: OnceLock<PathBuf> = OnceLock::new();

/// When the running game looks for a focus request next (twice a second at most).
static NEXT_LOOK: Mutex<Option<Instant>> = Mutex::new(None);

/// What a player who started the game a second time is told.
pub const ALREADY_RUNNING: &str = "Battlefront Eternal is already running. Switch to its window (look on the \
taskbar), or close it before you start the game again.";

/// The lock this process holds, kept until it ends.
static HELD: OnceLock<File> = OnceLock::new();

/// Windows starts a replacement process after the old window has closed.
/// Give it the same opportunity to claim the profile as a manual start.
#[cfg(windows)]
pub(super) fn release_for_restart() -> io::Result<()> {
    HELD.get().map_or(Ok(()), File::unlock)
}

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
            answer_focus_requests(dir);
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
                answer_focus_requests(&dir);
            }
        }
    });
}

/// From now on this process answers focus requests in `dir`; one a second start left before it
/// ended is not one for this game.
fn answer_focus_requests(dir: &Path) {
    let path = dir.join(FOCUS_NAME);
    let _ = fs::remove_file(&path);
    let _ = FOCUS_FILE.set(path);
}

/// Takes the focus request at `path` away: whether there was one.
fn take_focus_request(path: &Path) -> bool {
    fs::remove_file(path).is_ok()
}

/// For the running game, at every turn of its loop: whether a second start asked for its window
/// since the last look (looked at twice a second at most). The request is taken away.
pub fn focus_asked() -> bool {
    let Some(path) = FOCUS_FILE.get() else {
        return false;
    };
    let now = Instant::now();
    {
        let Ok(mut next) = NEXT_LOOK.lock() else {
            return false;
        };
        if next.is_some_and(|due| now < due) {
            return false;
        }
        *next = Some(now + Duration::from_millis(500));
    }
    take_focus_request(path)
}

/// For a second start: asks the game running for the same player to bring its window forward.
/// Whether it did within three seconds (a version without the request never answers).
pub fn ask_focus(dir: &Path) -> bool {
    ask_focus_within(dir, Duration::from_secs(3))
}

fn ask_focus_within(dir: &Path, wait: Duration) -> bool {
    let path = dir.join(FOCUS_NAME);
    if fs::write(&path, b"bring the window forward").is_err() {
        return false;
    }
    let until = Instant::now() + wait;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        if !path.exists() {
            return true;
        }
    }
    let _ = fs::remove_file(&path);
    false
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

    #[test]
    fn a_second_start_asks_the_running_game_for_its_window() {
        let dir = std::env::temp_dir().join(format!("bfe-instance-focus-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FOCUS_NAME);
        // The running game looks at every turn of its loop and takes the request away.
        let running = {
            let path = path.clone();
            std::thread::spawn(move || {
                let until = Instant::now() + Duration::from_secs(10);
                while Instant::now() < until {
                    if take_focus_request(&path) {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                false
            })
        };
        assert!(ask_focus_within(&dir, Duration::from_secs(5)), "the running game answered");
        assert!(running.join().unwrap());
        // Nobody answers (an older version runs): the second start says so itself, leaving nothing.
        assert!(!ask_focus_within(&dir, Duration::from_millis(300)));
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
