//! The mission recorder's commands, shared by `bfe-script-tool` and the client (which the
//! preparation tools run as the recorder when no other is named).
//!
//! ```text
//! list <archive.lvl>
//! manifest [--present-files FILE] [--global NAME=VALUE]... [--answer NAME=VALUE]... <mission.lvl> <script>
//! globals <archive.lvl> <script> <NAME>...
//! addon [--shell shell.lvl] [--earlier ADDME]... [--scripts ARCHIVE]... [--present-files FILE] <addme.script>
//! userscripts <spec.json>
//! ```
//!
//! `globals` runs only the script's top-level chunk and prints the named globals it
//! set as one JSON object, in the manifest's value encoding.
//!
//! `addon` runs an add-on's `addme` script against the mission lists `--shell` declares (empty
//! without it) and prints `{"calls": <its calls, as a manifest>, "before": <the lists it found>,
//! "lists": <the lists as it left them>, "error": <what stopped it, or null>}`. `--earlier`
//! names an add-on's script that runs before it, and `--scripts` an archive whose scripts it may run.
//!
//! `--global` sets a global before the chunk runs; `--answer` makes a host call return
//! a value (recorded, not listed as unresolved). VALUE is `nil`, `true`, `false`, a
//! number, or any other text as a string.

use std::fs::File;
use std::io::Read;

use crate::archive::{ArchiveLimits, ScriptArchive};
use crate::recorder::{
    globals_to_json_bounded, record_addon, record_globals, record_manifest_with_config, ProfileAnswer,
    RecordedValue, RecorderLimits, RecorderOptions,
};

fn print_usage() {
    eprintln!("Usage:");
    eprintln!("  bfe-script-tool list <archive.lvl>");
    eprintln!(
        "  bfe-script-tool manifest [--present-files FILE] [--preload SCRIPT]... [--global NAME=VALUE]... [--answer NAME=VALUE]... <mission.lvl> <script>"
    );
    eprintln!(
        "  bfe-script-tool globals [--preload SCRIPT]... [--global NAME=VALUE]... [--answer NAME=VALUE]... <archive.lvl> <script> <NAME>..."
    );
    eprintln!(
        "  bfe-script-tool addon [--shell SHELL.LVL] [--earlier ADDME]... [--scripts ARCHIVE]... [--present-files FILE] [--global NAME=VALUE]... [--answer NAME=VALUE]... <addme.script>"
    );
    eprintln!("  bfe-script-tool userscripts <spec.json>");
}

fn parse_recorder_flags(args: &[String]) -> Result<(RecorderOptions, Vec<String>), String> {
    let mut options = RecorderOptions::default();
    let mut positional = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--present-files" => {
                let path = it.next().ok_or("`--present-files` expects a JSON file list")?;
                let files: Vec<String> = serde_json::from_slice(&read_bounded_file(path, 16 * 1024 * 1024)?)
                    .map_err(|e| format!("invalid file list '{path}': {e}"))?;
                options.present_files = Some(files.iter().map(|p| crate::recorder::user_scripts::normalize_game_path(p)).collect());
            }
            "--global" | "--answer" => {
                let spec = it
                    .next()
                    .ok_or_else(|| format!("`{a}` expects NAME=VALUE"))?;
                let (name, value) = parse_answer(spec)?;
                options.answers.push(if a == "--global" {
                    ProfileAnswer::Global { name, value }
                } else {
                    ProfileAnswer::Call { name, value }
                });
            }
            "--preload" => {
                let script = it
                    .next()
                    .ok_or_else(|| "`--preload` expects a script name".to_string())?;
                if script.is_empty() {
                    return Err("empty script name in `--preload`".to_string());
                }
                options.preload_scripts.push(script.clone());
            }
            _ => positional.push(a.clone()),
        }
    }
    Ok((options, positional))
}

/// `userscripts`: each mission's setup replayed with the user scripts, once per configuration
/// of files present (see `recorder::user_scripts`).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserScriptsSpec {
    user_scripts: Vec<UserScriptSpec>,
    /// Game files visible in every configuration. Each choice adds its own flag files.
    #[serde(default)]
    present: Vec<String>,
    #[serde(default)]
    record: Vec<String>,
    missions: Vec<UserScriptsMission>,
    configurations: Vec<UserScriptsConfiguration>,
}

#[derive(serde::Deserialize)]
struct UserScriptSpec {
    archive: String,
    script: String,
}

#[derive(serde::Deserialize)]
struct UserScriptsMission {
    id: String,
    archive: String,
    script: String,
    #[serde(default)]
    campaign: bool,
}

#[derive(serde::Deserialize)]
struct UserScriptsConfiguration {
    id: String,
    #[serde(default)]
    present: Vec<String>,
}

/// The most replays one `userscripts` spec asks for (missions times configurations).
const MAX_USER_SCRIPT_RUNS: usize = 100_000;
/// The most `userscripts` prints for one spec, all runs together.
const MAX_USER_SCRIPTS_OUTPUT: usize = 256 * 1024 * 1024;

/// Refuses a spec asking for more replays than [`MAX_USER_SCRIPT_RUNS`].
fn user_script_runs(missions: usize, configurations: usize) -> Result<usize, String> {
    match missions.checked_mul(configurations) {
        Some(runs) if runs <= MAX_USER_SCRIPT_RUNS => Ok(runs),
        _ => Err(format!(
            "the spec asks for {missions} missions by {configurations} configurations, more than {MAX_USER_SCRIPT_RUNS} replays"
        )),
    }
}

/// Prints `{"runs": [...]}`: per mission and configuration, the replay's manifest, `"same"`
/// naming the mission's first configuration when its calls are the same, or `"error"`. At most
/// [`MAX_USER_SCRIPT_RUNS`] replays and [`MAX_USER_SCRIPTS_OUTPUT`] bytes, else nothing is printed.
fn run_user_scripts(spec_path: &str) -> Result<(), String> {
    use crate::recorder::user_scripts::{
        normalize_game_path, replay_host_functions, replay_with_user_scripts, ReplayOptions, UserScript,
    };
    use std::collections::{BTreeMap, BTreeSet};

    let archive_limits = ArchiveLimits::default();
    let recorder_limits = RecorderLimits::default();
    let spec: UserScriptsSpec = serde_json::from_slice(&read_bounded_file(spec_path, 16 * 1024 * 1024)?)
        .map_err(|e| format!("invalid spec '{spec_path}': {e}"))?;
    user_script_runs(spec.missions.len(), spec.configurations.len())?;
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for path in spec
        .user_scripts
        .iter()
        .map(|u| &u.archive)
        .chain(spec.missions.iter().map(|m| &m.archive))
    {
        if !files.contains_key(path) {
            files.insert(path.clone(), read_bounded_file(path, archive_limits.max_input_bytes)?);
        }
    }
    let mut archives = BTreeMap::new();
    for (path, data) in &files {
        let archive = ScriptArchive::parse_with_limits(data, archive_limits)
            .map_err(|e| format!("failed to parse '{path}': {e}"))?;
        archives.insert(path.clone(), archive);
    }
    let users: Vec<UserScript<'_>> = spec
        .user_scripts
        .iter()
        .map(|u| UserScript { archive: &archives[&u.archive], script: u.script.clone() })
        .collect();
    let recorder = RecorderOptions::default();
    let user_archives: Vec<&ScriptArchive<'_>> = users.iter().map(|u| u.archive).collect();
    // Every call of a host function the user scripts name is recorded, with those asked for.
    let mut record: BTreeSet<String> = replay_host_functions(&user_archives, &recorder);
    record.extend(spec.record.iter().cloned());
    let present: BTreeSet<_> = spec.present.iter().map(|p| normalize_game_path(p)).collect();
    let limit = recorder_limits.max_output_bytes;
    let mut scans: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut firsts: Vec<Option<(String, Vec<crate::recorder::RecordedCall>)>> =
        spec.missions.iter().map(|_| None).collect();
    let mut entries: Vec<Vec<String>> = spec.missions.iter().map(|_| Vec::new()).collect();
    // The printed total is counted as entries land, so an oversized record is refused
    // before it is all held, not after.
    let mut printed = "{\"runs\": [".len();
    // Configurations outermost, so each one's files are gathered once for all its missions,
    // not once a replay: the index of a whole install is thousands of names.
    for configuration in &spec.configurations {
        let mut options = ReplayOptions { present_files: present.clone(), campaign: false, record: record.clone() };
        options.present_files.extend(configuration.present.iter().map(|p| normalize_game_path(p)));
        for (index, mission) in spec.missions.iter().enumerate() {
            let archive = &archives[&mission.archive];
            let host_functions = scans.entry(mission.archive.as_str()).or_insert_with(|| {
                let mut scanned = user_archives.clone();
                scanned.push(archive);
                replay_host_functions(&scanned, &recorder)
            });
            options.campaign = mission.campaign;
            let mut entry = format!(
                "{{\"mission\": {}, \"configuration\": {}, ",
                serde_json::Value::String(mission.id.clone()),
                serde_json::Value::String(configuration.id.clone())
            );
            match replay_with_user_scripts(archive, &mission.script, &users, host_functions, &options, &recorder) {
                Ok(manifest) => match &firsts[index] {
                    Some((id, calls)) if *calls == manifest.calls => {
                        entry.push_str(&format!("\"same\": {}}}", serde_json::Value::String(id.clone())));
                    }
                    _ => {
                        let json = manifest
                            .to_json_pretty_bounded(limit)
                            .map_err(|e| format!("failed to serialize '{}': {e}", mission.id))?;
                        entry.push_str(&format!("\"manifest\": {json}}}"));
                        if firsts[index].is_none() {
                            firsts[index] = Some((configuration.id.clone(), manifest.calls));
                        }
                    }
                },
                Err(e) => {
                    entry.push_str(&format!("\"error\": {}}}", serde_json::Value::String(e.to_string())));
                }
            }
            printed = printed.saturating_add(entry.len()).saturating_add(2);
            if printed > MAX_USER_SCRIPTS_OUTPUT {
                return Err(format!("the replays print more than {MAX_USER_SCRIPTS_OUTPUT} bytes"));
            }
            entries[index].push(entry);
        }
    }
    let mut out = String::with_capacity(printed);
    out.push_str("{\"runs\": [");
    let mut first_run = true;
    for held in entries {
        for entry in held {
            if !first_run {
                out.push_str(",\n");
            }
            first_run = false;
            // Each entry is freed as it is joined, so the two never stand whole together.
            out.push_str(&entry);
            drop(entry);
        }
    }
    out.push_str("]}\n");
    print!("{out}");
    Ok(())
}

/// The shell's tables an add-on's `addme` script extends: Instant Action's and multiplayer's
/// mission lists, and the modes and eras their entries name.
const ADDON_LISTS: [&str; 4] =
    ["sp_missionselect_listbox_contents", "mp_missionselect_listbox_contents", "gMapModes", "gMapEras"];

/// `NAME=VALUE` with VALUE `nil`, `true`, `false`, a number, or text.
fn parse_answer(arg: &str) -> Result<(String, RecordedValue), String> {
    let (name, value) = arg
        .split_once('=')
        .ok_or_else(|| format!("expected NAME=VALUE, got '{arg}'"))?;
    if name.is_empty() {
        return Err(format!("empty name in '{arg}'"));
    }
    let value = match value {
        "nil" => RecordedValue::Nil,
        "true" => RecordedValue::Bool(true),
        "false" => RecordedValue::Bool(false),
        v => match v.parse::<f32>() {
            Ok(n) if v.chars().any(|c| c.is_ascii_digit()) => RecordedValue::Number(n),
            _ => RecordedValue::String(v.to_string()),
        },
    };
    Ok((name.to_string(), value))
}

fn read_bounded_file(path: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("failed to open '{path}': {e}"))?;
    if let Ok(meta) = file.metadata() {
        if meta.len() > max_bytes as u64 {
            return Err(format!(
                "file '{path}' is {} bytes, exceeding limit ({max_bytes} bytes)",
                meta.len()
            ));
        }
    }
    let mut data = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| format!("failed to read '{path}': {e}"))?;
    if data.len() > max_bytes {
        return Err(format!(
            "file '{path}' exceeded limit ({max_bytes} bytes)"
        ));
    }
    Ok(data)
}

/// Runs one command of the recorder: `args` without the program name (`list ...` or
/// `manifest ...`). Output goes to standard output; an error is returned for the caller to print.
pub fn run(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        print_usage();
        return Err("missing subcommand".to_string());
    }
    let archive_limits = ArchiveLimits::default();
    let recorder_limits = RecorderLimits::default();
    match args[0].as_str() {
        "list" => {
            if args.len() != 2 {
                print_usage();
                return Err("`list` expects exactly one argument: <archive.lvl>".to_string());
            }
            let data = read_bounded_file(&args[1], archive_limits.max_input_bytes)?;
            let archive = ScriptArchive::parse_with_limits(&data, archive_limits)
                .map_err(|e| format!("failed to parse '{}': {e}", args[1]))?;
            for script in archive.scripts() {
                println!("{}", script.name);
            }
            Ok(())
        }
        "manifest" => {
            let (options, positional) = parse_recorder_flags(&args[1..])?;
            if positional.len() != 2 {
                print_usage();
                return Err(
                    "`manifest` expects two arguments: <mission.lvl> <script>".to_string()
                );
            }
            let data = read_bounded_file(&positional[0], archive_limits.max_input_bytes)?;
            let archive = ScriptArchive::parse_with_limits(&data, archive_limits)
                .map_err(|e| format!("failed to parse '{}': {e}", positional[0]))?;
            let manifest = record_manifest_with_config(&archive, &positional[1], options)
                .map_err(|e| format!("failed to record '{}': {e}", positional[1]))?;
            let json = manifest
                .to_json_pretty_bounded(recorder_limits.max_output_bytes)
                .map_err(|e| format!("failed to serialize manifest for '{}': {e}", positional[1]))?;
            print!("{json}");
            Ok(())
        }
        "globals" => {
            let (options, positional) = parse_recorder_flags(&args[1..])?;
            if positional.len() < 3 {
                print_usage();
                return Err("`globals` expects <archive.lvl> <script> and at least one NAME".to_string());
            }
            let data = read_bounded_file(&positional[0], archive_limits.max_input_bytes)?;
            let archive = ScriptArchive::parse_with_limits(&data, archive_limits)
                .map_err(|e| format!("failed to parse '{}': {e}", positional[0]))?;
            let values = record_globals(&archive, &positional[1], &positional[2..], options)
                .map_err(|e| format!("failed to run '{}': {e}", positional[1]))?;
            let json = globals_to_json_bounded(&values, RecorderLimits::default().max_output_bytes)
                .map_err(|e| format!("failed to serialize globals of '{}': {e}", positional[1]))?;
            print!("{json}");
            Ok(())
        }
        "addon" => {
            let (mut shell_path, mut earlier_paths, mut library_paths, mut rest) =
                (None, Vec::new(), Vec::new(), Vec::new());
            let mut it = args[1..].iter();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--shell" => shell_path = Some(it.next().ok_or("`--shell` expects an archive")?),
                    "--earlier" => earlier_paths.push(it.next().ok_or("`--earlier` expects an addme script")?),
                    "--scripts" => library_paths.push(it.next().ok_or("`--scripts` expects an archive")?),
                    _ => rest.push(arg.clone()),
                }
            }
            let (options, positional) = parse_recorder_flags(&rest)?;
            if positional.len() != 1 {
                print_usage();
                return Err("`addon` expects one argument: <addme.script>".to_string());
            }
            let data = read_bounded_file(&positional[0], archive_limits.max_input_bytes)?;
            let archive = ScriptArchive::parse_with_limits(&data, archive_limits)
                .map_err(|e| format!("failed to parse '{}': {e}", positional[0]))?;
            let script = archive
                .scripts()
                .first()
                .map(|s| s.name.clone())
                .ok_or_else(|| format!("'{}' holds no script", positional[0]))?;
            let files = shell_path
                .iter()
                .chain(&earlier_paths)
                .chain(&library_paths)
                .map(|path| read_bounded_file(path, archive_limits.max_input_bytes))
                .collect::<Result<Vec<_>, _>>()?;
            let archives = files
                .iter()
                .map(|data| ScriptArchive::parse_with_limits(data, archive_limits).map_err(|e| e.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            let archives: Vec<&ScriptArchive<'_>> = archives.iter().collect();
            let (shell, others) = archives.split_at(usize::from(shell_path.is_some()));
            let (earlier, libraries) = others.split_at(earlier_paths.len());
            let shell = shell.first().copied();
            let record = record_addon(&archive, &script, shell, earlier, libraries, &ADDON_LISTS, options)
                .map_err(|e| format!("failed to run '{script}': {e}"))?;
            let limit = recorder_limits.max_output_bytes;
            let manifest = record
                .manifest
                .to_json_pretty_bounded(limit)
                .map_err(|e| format!("failed to serialize the calls of '{script}': {e}"))?;
            let lists = |values| {
                globals_to_json_bounded(values, limit)
                    .map_err(|e| format!("failed to serialize the lists of '{script}': {e}"))
            };
            let (before, after) = (lists(&record.before)?, lists(&record.after)?);
            let error = serde_json::json!(record.error);
            println!("{{\"calls\": {manifest}, \"before\": {before}, \"lists\": {after}, \"error\": {error}}}");
            Ok(())
        }
        "userscripts" => {
            if args.len() != 2 {
                print_usage();
                return Err("`userscripts` expects one argument: <spec.json>".to_string());
            }
            run_user_scripts(&args[1])
        }
        other => {
            print_usage();
            Err(format!("unknown subcommand '{other}'"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `userscripts` spec asking for more replays than the bound is refused before any runs.
    #[test]
    fn user_scripts_replays_are_bounded() {
        assert_eq!(user_script_runs(150, 600), Ok(90_000));
        assert!(user_script_runs(1000, 101).is_err());
        assert!(user_script_runs(usize::MAX, 2).is_err());
    }
}
