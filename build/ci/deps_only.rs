//! Cargo's workspace wrapper for build/ci/deps_only.py: it compiles none of the workspace's own
//! crates and hands every other call (the outside crates, Cargo's questions to rustc) to rustc.
//!
//!     deps_only RUSTC ARGUMENTS...

#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::process::{exit, Command};

/// What deps_only.py looks for in a failed crate's output.
const SKIPPED: &str = "deps_only: a workspace crate, not compiled";

fn main() {
    let mut arguments = env::args_os().skip(1);
    let Some(rustc) = arguments.next() else {
        eprintln!("usage: deps_only RUSTC ARGUMENTS...");
        exit(2);
    };
    let rest: Vec<OsString> = arguments.collect();
    let compiles = rest.iter().any(|argument| argument == "--crate-name");
    let asks = rest.iter().any(|argument| argument.to_string_lossy().starts_with("--print"));
    if compiles && !asks {
        eprintln!("{SKIPPED}");
        exit(1);
    }
    match Command::new(&rustc).args(&rest).status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("deps_only: cannot run {}: {error}", rustc.to_string_lossy());
            exit(1);
        }
    }
}
