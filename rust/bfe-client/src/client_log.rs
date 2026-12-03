//! The client's own lines of this session, kept in memory for a bug report.
//!
//! What this crate prints (a battle's start, a spawn, the control snapshot when the pause menu
//! opens, prediction figures, a fault) goes to the console as before, and the newest lines are
//! kept here: the Windows program has no console, so there a report is the only reader they
//! have. Nothing is written to disk.
use std::collections::VecDeque;
use std::fmt::Arguments;
use std::sync::Mutex;

/// The newest lines kept, and their bytes together.
const LINES: usize = 800;
const BYTES: usize = 128 * 1024;
/// One line's share: a longer line is kept by its start.
const LINE_BYTES: usize = 2048;

struct Kept {
    lines: VecDeque<String>,
    bytes: usize,
}

static KEPT: Mutex<Kept> = Mutex::new(Kept { lines: VecDeque::new(), bytes: 0 });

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
    kept.lines.push_back(text);
    while kept.lines.len() > LINES || kept.bytes > BYTES {
        let Some(old) = kept.lines.pop_front() else { break };
        kept.bytes -= old.len() + 1;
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
}
