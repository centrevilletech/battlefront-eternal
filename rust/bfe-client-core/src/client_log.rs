//! The client's own lines of this session, kept in memory for a bug report.
//!
//! What this crate prints (a battle's start, a spawn, the control snapshot when the pause menu
//! opens, prediction figures, a fault) goes to the console as before, and the newest lines are
//! kept here: the Windows program has no console, so there a report is the only reader they
//! have.
//!
//! The same lines go to `client.log` in the log folder as they are printed, and a panic's own
//! words and place with them. A graphics driver that faults ends the program at once: what is
//! only in memory is lost then, and the file is what says how far the game had come. The start
//! before keeps its file as `client.1.log`. Each line is cleaned as a bug report's are (the home
//! folder's name, addresses, tokens) before it is written.
use bfe_desktop::bug_report::{Scrubber, CLIENT_FILE, CLIENT_FILE_BEFORE};
use std::collections::VecDeque;
use std::fmt::Arguments;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};

/// The newest lines kept, and their bytes together.
const LINES: usize = 800;
const BYTES: usize = 128 * 1024;
/// One line's share: a longer line is kept by its start.
const LINE_BYTES: usize = 2048;
/// Past this size the file starts over from the lines kept in memory.
const FILE_BYTES: usize = 1024 * 1024;

struct Kept {
    lines: VecDeque<String>,
    bytes: usize,
}

static KEPT: Mutex<Kept> = Mutex::new(Kept { lines: VecDeque::new(), bytes: 0 });

struct Disk {
    path: PathBuf,
    header: String,
    file: File,
    bytes: usize,
    scrubber: Scrubber,
}

static DISK: Mutex<Option<Disk>> = Mutex::new(None);

impl Disk {
    /// The file made new: the header, then what this start has printed so far.
    fn open(path: PathBuf, header: String, scrubber: Scrubber) -> std::io::Result<Self> {
        let mut file = File::create(&path)?;
        let start = format!("{header}\n{}", scrubber.clean(&text()));
        file.write_all(start.as_bytes())?;
        Ok(Self { path, header, file, bytes: start.len(), scrubber })
    }

    /// Straight to the system, with no buffer of our own to lose. False: the file is given up.
    fn line(&mut self, text: &str) -> bool {
        if self.bytes > FILE_BYTES {
            let again = Self::open(self.path.clone(), self.header.clone(), self.scrubber.clone());
            // The line is already among those in memory.
            return again.map(|disk| *self = disk).is_ok();
        }
        let line = format!("{}\n", self.scrubber.clean(text));
        self.bytes += line.len();
        self.file.write_all(line.as_bytes()).is_ok()
    }
}

/// Keeps this start's lines in `folder` from here on, under `header`, and has a panic say its
/// words there. Best effort, as every log of the game is.
pub fn write_to(folder: &Path, header: &str) {
    let _ = std::fs::create_dir_all(folder);
    let path = folder.join(CLIENT_FILE);
    let _ = std::fs::rename(&path, folder.join(CLIENT_FILE_BEFORE));
    match Disk::open(path, header.to_string(), Scrubber::from_env()) {
        Ok(disk) => *DISK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(disk),
        Err(error) => eprintln!("client log not written: {error}"),
    }
    static PANICS: Once = Once::new();
    PANICS.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            before(panic);
            // The console has it from the hook before; a caught panic is otherwise nowhere else.
            keep(panic.to_string().replace('\n', " "));
        }));
    });
}

/// Held by a test that points the log at a folder of its own: there is one log per program.
#[cfg(any(test, feature = "test-support"))]
pub static DISK_TESTS: Mutex<()> = Mutex::new(());

/// Gives the file up again.
#[cfg(any(test, feature = "test-support"))]
pub fn stop_writing() {
    *DISK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Prints a line as `eprintln!` does and keeps it (the crate's `eprintln!` is this).
pub fn line(args: Arguments<'_>) {
    let text = args.to_string();
    ::std::eprintln!("{text}");
    keep(text);
}

fn keep(mut text: String) {
    if text.len() > LINE_BYTES {
        let mut end = LINE_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(" [line cut]");
    }
    // A poisoned lock still holds the lines: a panic elsewhere must not lose them.
    let mut kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    kept.bytes += text.len() + 1;
    kept.lines.push_back(text.clone());
    while kept.lines.len() > LINES || kept.bytes > BYTES {
        let Some(old) = kept.lines.pop_front() else { break };
        kept.bytes -= old.len() + 1;
    }
    drop(kept);
    let mut disk = DISK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if disk.as_mut().is_some_and(|disk| !disk.line(&text)) {
        *disk = None;
    }
}

/// The kept lines, oldest first, one per line.
pub fn text() -> String {
    let kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut out = String::with_capacity(kept.bytes);
    for line in &kept.lines {
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn printed_lines_are_kept_newest_last_and_the_oldest_go_first() {
        // Other tests of this crate print too: the lines are told apart by a mark of this test.
        eprintln!("client-log-test first {}", 1);
        eprintln!("client-log-test {}", "é".repeat(super::LINE_BYTES));
        eprintln!();
        eprintln!("client-log-test last");
        let text = super::text();
        let first = text.find("client-log-test first 1\n").expect("a printed line is kept");
        let last = text.find("client-log-test last\n").expect("the newest line is kept");
        assert!(first < last);
        let long = text.lines().find(|line| line.starts_with("client-log-test é")).expect("the long line is kept");
        assert!(long.len() <= super::LINE_BYTES + 16 && long.ends_with(" [line cut]"), "{}", long.len());
        for n in 0..super::LINES + 10 {
            eprintln!("client-log-test filler {n}");
        }
        let text = super::text();
        assert!(!text.contains("client-log-test first 1\n"), "the oldest lines make room");
        assert!(text.contains(&format!("client-log-test filler {}\n", super::LINES + 9)));
        assert!(text.lines().count() <= super::LINES && text.len() <= super::BYTES);
    }

    #[test]
    fn the_file_has_each_line_and_a_caught_panic_at_once_and_keeps_the_start_before() {
        let _disk = super::DISK_TESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let folder = std::env::temp_dir().join(format!("bfe-client-log-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(super::CLIENT_FILE), "the start before\n").unwrap();
        super::write_to(&folder, "client-log-test header");
        eprintln!("client-log-test on disk, server 203.0.113.7:18451");
        let caught = std::panic::catch_unwind(|| panic!("client-log-test panic words"));
        assert!(caught.is_err());
        let text = std::fs::read_to_string(folder.join(super::CLIENT_FILE)).unwrap();
        assert!(text.starts_with("client-log-test header\n"));
        assert!(text.contains("client-log-test on disk, server [address]"), "{text}");
        assert!(text.contains("client-log-test panic words") && text.contains("client_log.rs"), "{text}");
        assert_eq!(std::fs::read_to_string(folder.join(super::CLIENT_FILE_BEFORE)).unwrap(), "the start before\n");
        super::stop_writing();
        let _ = std::fs::remove_dir_all(folder);
    }
}
