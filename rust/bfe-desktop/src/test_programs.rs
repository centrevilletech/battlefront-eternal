//! What tests need beside programs that other tests start.
//!
//! A child process that another test starts holds a copy of every descriptor this process has open, and so
//! every lock on one, until it runs its own program. Starting a file that some process holds open for writing
//! fails with "text file busy", so a test program is not written by this process: a shell that [`write`] starts
//! and waits for writes it and makes it executable, and nothing here ever holds it open for writing. A test
//! whose file locks must be free the moment it drops them runs in a process of its own ([`alone`]).

use std::process::Command;
#[cfg(unix)]
use std::{io::Write, path::Path, process::Stdio};

/// True in a process that runs the test `name` (its path under the crate) and nothing else: the test
/// goes on. Anywhere else this starts that process, requires that it ran the one test and passed, and
/// returns false: the test is done.
pub(crate) fn alone(name: &str) -> bool {
    const VARIABLE: &str = "BFE_TEST_ALONE";
    if std::env::var_os(VARIABLE).is_some_and(|value| value == name) {
        return true;
    }
    let tests = std::env::current_exe().expect("the test program's path");
    let output = Command::new(tests)
        .args(["--exact", name, "--test-threads=1", "--nocapture"])
        .env(VARIABLE, name)
        .output()
        .expect("start the test in a process of its own");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("test result: ok. 1 passed"),
        "{name} in a process of its own: {}\n{said}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// Writes `text` to `path` as an executable program (mode 755) through `/bin/sh`.
#[cfg(unix)]
pub(crate) fn write(path: &Path, text: &[u8]) {
    let mut shell = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("start /bin/sh to write a test program");
    shell
        .stdin
        .take()
        .expect("the shell's input")
        .write_all(text)
        .expect("write the test program");
    let status = shell.wait().expect("wait for /bin/sh");
    assert!(
        status.success(),
        "writing {} failed: {status}",
        path.display()
    );
}
