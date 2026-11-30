//! CLI tool for inspecting Battlefront II (2005) `.lvl` script archives and
//! recording mission initialization manifests as JSON.
//!
//! Usage:
//!
//! ```text
//! bfe-script-tool list <archive.lvl>
//! bfe-script-tool manifest [--global NAME=VALUE]... [--answer NAME=VALUE]... <mission.lvl> <script>
//! bfe-script-tool globals <archive.lvl> <script> <NAME>...
//! bfe-script-tool addon <addme.script>
//! ```
//!
//! `globals` runs only the script's top-level chunk and prints the named globals it
//! set as one JSON object, in the manifest's value encoding.
//!
//! `addon` runs an add-on's `addme` script against empty mission lists and prints
//! `{"calls": <its calls, as a manifest>, "lists": <the lists it filled>}`.
//!
//! `--global` sets a global before the chunk runs; `--answer` makes a host call return
//! a value (recorded, not listed as unresolved). VALUE is `nil`, `true`, `false`, a
//! number, or any other text as a string.

#![forbid(unsafe_code)]

use std::env;
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(err) = bfe_script::tool::run(&args) {
        eprintln!("error: {err}");
        process::exit(1);
    }
}
