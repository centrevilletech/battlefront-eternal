//! Preparing a mod beside the library: the game's own preparation tools run for
//! the mod's add-on maps (`prepare.py --mod`, tools/zero_mod2.py) into
//! `mods/<id>/prepared/<generation>.work/swbf2/.content`, which becomes
//! `mods/<id>/prepared/<generation>/` once the run is complete. A stopped or
//! failed run keeps its folder, and the next run goes on where it was.
//!
//! A finished folder is a content root in the library's own shape: the mod's
//! own files, and hard links to the library's other files its missions read
//! (all but the other maps and the Enhanced sound). A battle of one of the mod's
//! missions opens it as its content root, so every reader sees one folder.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use bfe_content::mods::{ModMission, ModRecord};
use bfe_family::GameFamily;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::archive::hex_encode;
use crate::mods::archive_io::CANCELLED_MSG;
use crate::mods::{CancelToken, ModInstallPhase, ModInstallProgress};

/// The tools' record of a mod's preparation, in its prepared folder.
pub const RECEIPT: &str = ".prepare-mod.json";

/// The tools' lock in the folder they write.
const LOCK: &str = ".prepare.lock";

/// Progress of one run of the tools, read from their event lines (`@@{json}`).
#[derive(Debug, Default)]
pub(crate) struct RunProgress {
    weights: BTreeMap<String, f64>,
    finished: BTreeSet<String>,
    /// Weight of the steps this run finished itself (not found finished already).
    ran: f64,
    first_start: Option<Instant>,
    pub(crate) label: String,
    pub(crate) error: Option<String>,
    pub(crate) failures: Vec<String>,
}

impl RunProgress {
    /// Reads one line the tools printed; true when the progress changed.
    pub(crate) fn line(&mut self, line: &str, now: Instant) -> bool {
        let Some(event) = line.strip_prefix("@@").and_then(|json| serde_json::from_str::<Value>(json).ok()) else {
            return false;
        };
        let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        match event.get("event").and_then(Value::as_str) {
            Some("plan") => {
                for step in event.get("steps").and_then(Value::as_array).into_iter().flatten() {
                    let key = step.get("key").and_then(Value::as_str).unwrap_or("").to_string();
                    let weight = step.get("weight").and_then(Value::as_f64).filter(|w| w.is_finite() && *w > 0.0);
                    self.weights.insert(key, weight.unwrap_or(1.0));
                }
                true
            }
            Some("step") => {
                let key = text("key");
                match event.get("status").and_then(Value::as_str) {
                    Some("start") => {
                        self.first_start.get_or_insert(now);
                        self.label = text("label");
                    }
                    Some("done") => {
                        if self.finished.insert(key.clone()) && event.get("cached").and_then(Value::as_bool) != Some(true) {
                            self.ran += self.weights.get(&key).copied().unwrap_or(1.0);
                        }
                    }
                    Some("failed") => {
                        self.finished.insert(key.clone());
                        self.failures.push(format!("{}: {}", text("label"), text("error")));
                    }
                    _ => return false,
                }
                true
            }
            Some("error") => {
                self.error = Some(text("message"));
                true
            }
            _ => false,
        }
    }

    fn total(&self) -> f64 {
        self.weights.values().fold(0.0, |sum, w| sum + w)
    }

    fn done(&self) -> f64 {
        // A fold from +0.0: an empty f64 sum is -0.0, which reads as "-0%".
        self.finished.iter().map(|key| self.weights.get(key).copied().unwrap_or(0.0)).fold(0.0, |sum, w| sum + w)
    }

    pub(crate) fn fraction(&self) -> f32 {
        let total = self.total();
        if total > 0.0 { (self.done() / total).clamp(0.0, 1.0) as f32 } else { 0.0 }
    }

    /// Seconds left at the rate of the steps this run finished itself; none before the first.
    pub(crate) fn eta(&self, now: Instant) -> Option<f64> {
        let started = self.first_start?;
        (self.ran > 0.0).then(|| now.duration_since(started).as_secs_f64() * (self.total() - self.done()).max(0.0) / self.ran)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptMission {
    id: String,
    map: String,
    era: String,
    mode: String,
    script: String,
    #[serde(default)]
    online: bool,
    #[serde(default)]
    map_name: Option<String>,
    #[serde(default)]
    mode_name: Option<String>,
    #[serde(default)]
    era_name: Option<String>,
    #[serde(default)]
    plays: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    #[serde(default)]
    complete: bool,
    #[serde(default)]
    missions: Vec<ReceiptMission>,
    #[serde(default)]
    problems: Vec<String>,
}

/// What a finished run says: whether it is complete, the missions ready to play and the problems found.
pub(crate) fn read_receipt(dir: &Path) -> Result<(bool, Vec<ModMission>, Vec<String>), String> {
    let path = dir.join(RECEIPT);
    let bytes = bfe_content::files::read_file(&path, 16 * 1024 * 1024)
        .map_err(|e| format!("The preparation left no record ({}): {e}", path.display()))?;
    let receipt: Receipt = serde_json::from_slice(&bytes).map_err(|e| format!("The preparation record is damaged: {e}"))?;
    let missions = receipt
        .missions
        .into_iter()
        .filter(|m| m.plays && ["swbf1", "swbf2"].iter().any(|f| m.id == format!("{f}/{}:{}:{}", m.map, m.era, m.mode)))
        .map(|m| ModMission {
            map_name: m.map_name.unwrap_or_else(|| m.map.to_ascii_uppercase()),
            era_name: m.era_name.unwrap_or_default(),
            mode_name: m.mode_name.unwrap_or_default(),
            id: m.id,
            map: m.map,
            era: m.era,
            mode: m.mode,
            script: m.script,
            online: m.online,
        })
        .collect();
    Ok((receipt.complete, missions, receipt.problems))
}

/// The SHA-256 of a prepared folder (each file's path, size and SHA-256, in path order; the
/// tools' record and lock, which name this machine's folders, left out) and its bytes.
pub(crate) fn prepared_digest(dir: &Path) -> Result<(String, f64), String> {
    fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, PathBuf>) -> Result<(), String> {
        for entry in fs::read_dir(at).map_err(|e| format!("Failed reading {}: {e}", at.display()))?.flatten() {
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
            if kind.is_dir() {
                walk(base, &path, out)?;
            } else if kind.is_file() {
                let rel = path.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                if rel != RECEIPT && rel != LOCK {
                    out.insert(rel, path);
                }
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    walk(dir, dir, &mut files)?;
    let mut whole = Sha256::new();
    let mut bytes = 0.0;
    for (rel, path) in files {
        let (size, sha) = crate::archive::hash_file(&path)?;
        bytes += size as f64;
        whole.update(format!("{rel}\0{size}\0{sha}\n").as_bytes());
    }
    Ok((hex_encode(&whole.finalize()), bytes))
}

/// Stops the tools and every program they started: their process group on Unix, their
/// process tree on Windows, through the system's own command.
fn stop(child: &mut Child) {
    let pid = child.id().to_string();
    #[cfg(unix)]
    let _ = Command::new("kill").args(["-TERM", "--", &format!("-{pid}")]).status();
    #[cfg(windows)]
    let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &pid]).status();
    let _ = child.kill();
}

/// Runs the tools, hands each line they print to `on_line`, and stops them when `cancel` is
/// set. Returns how they ended and the last lines they printed.
pub(crate) fn run_tools(
    mut cmd: Command,
    cancel: &CancelToken,
    mut on_line: impl FnMut(&str),
) -> Result<(ExitStatus, Vec<String>), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not start the preparation tools: {e}"))?;
    let (tx, rx) = mpsc::channel::<String>();
    let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
                           child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
        .map(|stream| {
            let tx = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    drop(tx);
    let mut tail: Vec<String> = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                on_line(&line);
                if !line.starts_with("@@") {
                    tail.push(line);
                    if tail.len() > 40 {
                        tail.remove(0);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if cancel.is_cancelled() {
            stop(&mut child);
            let _ = child.wait();
            return Err(CANCELLED_MSG.to_string());
        }
    }
    for reader in readers {
        let _ = reader.join();
    }
    let status = child.wait().map_err(|e| format!("The preparation tools did not end cleanly: {e}"))?;
    Ok((status, tail))
}

/// Top-level parts of the library a mod's root does not take: the other maps (a mod's
/// missions read only their own), the Enhanced sound (a mod's own sound banks have no
/// Enhanced version), the tools' locks and the library's mission list.
fn left_to_library(rel: &str) -> bool {
    rel == LOCK
        || rel == "missions.json"
        || rel == ".locks"
        || rel.starts_with(".locks/")
        || rel.starts_with("maps/")
        || rel == "audio/enhanced"
        || rel.starts_with("audio/enhanced/")
}

/// The folders of the 2004 library a 2004 mod's root takes. The 2004 library is the content
/// folder itself, which also holds the 2005 game's tree and anything else beside it.
const SWBF1_LIBRARY_DIRS: &[&str] = &["audio", "common", "sides"];

/// Links every file of `family`'s library at `base` that the mod's folder `dir` lacks into it
/// (a copy where the two folders are on different volumes), except what `left_to_library`
/// names. Returns how many files were linked and how many copied.
pub(crate) fn fill_from_library(dir: &Path, base: &Path, family: GameFamily) -> Result<(u32, u32), String> {
    fn walk(base: &Path, dir: &Path, rel: &str, top: &[&str], counts: &mut (u32, u32)) -> Result<(), String> {
        let from = if rel.is_empty() { base.to_path_buf() } else { base.join(rel) };
        let mut entries: Vec<_> = fs::read_dir(&from)
            .map_err(|e| format!("Failed reading {}: {e}", from.display()))?
            .flatten()
            .collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else { continue };
            let kind = entry.file_type().map_err(|e| format!("Failed reading {}: {e}", entry.path().display()))?;
            if rel.is_empty() && kind.is_dir() && !top.is_empty() && !top.contains(&name.as_str()) {
                continue;
            }
            let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            if left_to_library(&child) {
                continue;
            }
            if kind.is_dir() {
                walk(base, dir, &child, top, counts)?;
            } else if kind.is_file() {
                let target = dir.join(&child);
                if target.exists() {
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
                }
                if fs::hard_link(entry.path(), &target).is_ok() {
                    counts.0 += 1;
                } else {
                    fs::copy(entry.path(), &target).map_err(|e| format!("Failed copying {}: {e}", entry.path().display()))?;
                    counts.1 += 1;
                }
            }
        }
        Ok(())
    }
    let (marker, title, top) = match family {
        GameFamily::Swbf1 => ("common/shell/shell.json", "Battlefront (2004)", SWBF1_LIBRARY_DIRS),
        GameFamily::Swbf2 => (".prepare-swbf2.json", "Battlefront II (2005)", &[][..]),
    };
    if !base.join(marker).is_file() {
        return Err(format!("{title} is not prepared."));
    }
    let mut counts = (0, 0);
    walk(base, dir, "", top, &mut counts)?;
    Ok(counts)
}

/// The mod root's own list of missions (the library's `missions.json` format): its
/// missions, each prepared and playable.
pub(crate) fn write_root_missions(dir: &Path, missions: &[ModMission]) -> Result<(), String> {
    let rows: Vec<Value> = missions
        .iter()
        .map(|m| serde_json::json!({"id": m.id, "map": m.map, "era": m.era, "mode": m.mode, "script": m.script,
                                    "online": m.online, "prepared": true, "plays": true}))
        .collect();
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({"version": 2, "missions": rows}))
        .map_err(|e| format!("Failed writing the mod's missions: {e}"))?;
    fs::write(dir.join("missions.json"), bytes).map_err(|e| format!("Failed writing the mod's missions: {e}"))
}

/// The mod root's own loading catalog (`common/shell/load2.json`): the library's, with an
/// entry for each of the mod's maps it lacks. An entry takes the length most of the
/// library's worlds load for (so every client holds the same fixed length), the game's
/// fallback picture and its common tips, and the map's own name as its title in every
/// language. The linked file is replaced by a new one; the library's is never written.
pub(crate) fn write_root_loading(dir: &Path, missions: &[ModMission]) -> Result<(), String> {
    let path = dir.join("common/shell/load2.json");
    let Ok(bytes) = bfe_content::files::read_file(&path, 64 * 1024 * 1024) else {
        return Ok(());
    };
    let mut catalog: Value = serde_json::from_slice(&bytes).map_err(|e| format!("The loading catalog is damaged: {e}"))?;
    let fallback = catalog.pointer("/display/fallbackPicture").cloned().unwrap_or(Value::Null);
    let Some(maps) = catalog.get_mut("maps").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let mut lengths: BTreeMap<u32, u32> = BTreeMap::new();
    for entry in maps.values() {
        if let Some(ticks) = entry.get("durationTicks").and_then(Value::as_u64).and_then(|t| u32::try_from(t).ok()) {
            *lengths.entry(ticks).or_default() += 1;
        }
    }
    let ticks = lengths.iter().max_by_key(|(ticks, count)| (**count, std::cmp::Reverse(**ticks))).map_or(720, |(t, _)| *t);
    let mut titles = BTreeMap::new();
    for mission in missions {
        if maps.contains_key(&mission.map) {
            continue;
        }
        let pictures: Vec<Value> = fallback.as_str().map(Value::from).into_iter().collect();
        maps.insert(mission.map.clone(), serde_json::json!({
            "nameKey": format!("mapname.name.{}", mission.map), "backdrop": "common", "pictures": pictures,
            "durationTicks": ticks, "tipsPrefix": "level.common.tips", "campaignLayout": null, "campaignName": null}));
        titles.insert(mission.map.clone(), mission.map_name.clone());
    }
    if titles.is_empty() {
        return Ok(());
    }
    if let Some(languages) = catalog.get_mut("languages").and_then(Value::as_object_mut) {
        for language in languages.values_mut() {
            if let Some(known) = language.get_mut("titles").and_then(Value::as_object_mut) {
                for (map, name) in &titles {
                    known.entry(map.clone()).or_insert_with(|| Value::from(name.as_str()));
                }
            }
        }
    }
    let out = serde_json::to_vec(&catalog).map_err(|e| format!("Failed writing the mod's loading catalog: {e}"))?;
    let temp = path.with_extension("json.part");
    fs::write(&temp, out).map_err(|e| format!("Failed writing the mod's loading catalog: {e}"))?;
    fs::rename(&temp, &path).map_err(|e| format!("Failed writing the mod's loading catalog: {e}"))
}

/// Writes a replacement target-to-source-path JSON file for `prepare.py --mod` (`BFE_MOD_REPLACES`).
pub(crate) fn write_replaces_map(path: &Path, map: &BTreeMap<String, PathBuf>) -> Result<(), String> {
    let entries: BTreeMap<&str, String> = map
        .iter()
        .map(|(k, v)| (k.as_str(), v.to_string_lossy().into_owned()))
        .collect();
    let bytes = serde_json::to_vec_pretty(&entries)
        .map_err(|e| format!("Failed encoding replacement sources: {e}"))?;
    fs::write(path, bytes).map_err(|e| format!("Failed writing {}: {e}", path.display()))
}

/// The progress report of a preparation.
pub(crate) fn report(mod_id: &str, progress: &RunProgress, now: Instant) -> ModInstallProgress {
    ModInstallProgress {
        mod_id: Some(mod_id.to_string()),
        phase: ModInstallPhase::Preparing,
        phase_label: "Preparing the mod".to_string(),
        detail: progress.label.clone(),
        done_bytes: 0.0,
        total_bytes: 0.0,
        fraction: progress.fraction(),
        eta_seconds: progress.eta(now),
    }
}

/// The record of a mod after a complete preparation into `dir` for `generation`.
pub(crate) fn prepared_record(mut record: ModRecord, dir: &Path, generation: u32) -> Result<ModRecord, String> {
    let (_, missions, problems) = read_receipt(dir)?;
    let (hash, bytes) = prepared_digest(dir)?;
    record.missions = missions;
    record.prepared_hash = Some(hash);
    record.prepared_generation = Some(generation);
    record.prepared_bytes = bytes;
    for problem in problems {
        if !record.problems.contains(&problem) {
            record.problems.push(problem);
        }
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mods_root_gets_its_own_loading_entries_and_the_library_keeps_its_file() {
        let base = std::env::temp_dir().join(format!("bfe-mods-load-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let library = base.join("library");
        let root = base.join("root");
        fs::create_dir_all(library.join("common/shell")).unwrap();
        let catalog = serde_json::json!({"display": {"fallbackPicture": "load/common/zz/fallback.png"},
            "maps": {"aa1": {"durationTicks": 600}, "bb1": {"durationTicks": 900}, "cc1": {"durationTicks": 900}},
            "languages": {"english": {"titles": {"aa1": "Aa"}}, "german": {"titles": {}}}});
        fs::write(library.join("common/shell/load2.json"), catalog.to_string()).unwrap();
        fs::write(library.join(".prepare-swbf2.json"), b"{}").unwrap();
        fs::create_dir_all(&root).unwrap();
        fill_from_library(&root, &library, GameFamily::Swbf2).unwrap();
        let mission = ModMission { id: "swbf2/qq1:cw:con".into(), map: "qq1".into(), map_name: "Quarry".into(),
            era: "cw".into(), era_name: String::new(), mode: "con".into(), mode_name: String::new(),
            script: "qq1c_con".into(), online: true };
        write_root_loading(&root, &[mission]).unwrap();
        let written: Value = serde_json::from_slice(&fs::read(root.join("common/shell/load2.json")).unwrap()).unwrap();
        assert_eq!(written["maps"]["qq1"]["durationTicks"], 900, "the length most worlds load for");
        assert_eq!(written["maps"]["qq1"]["pictures"][0], "load/common/zz/fallback.png");
        assert_eq!((written["languages"]["english"]["titles"]["qq1"].as_str(), written["languages"]["german"]["titles"]["qq1"].as_str()), (Some("Quarry"), Some("Quarry")));
        let untouched: Value = serde_json::from_slice(&fs::read(library.join("common/shell/load2.json")).unwrap()).unwrap();
        assert_eq!(untouched, catalog, "the library's catalog is never written");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn progress_follows_the_weights_of_finished_steps() {
        let start = Instant::now();
        let mut progress = RunProgress::default();
        assert!(progress.fraction().is_sign_positive());
        assert!(!progress.line("plain output", start));
        assert!(progress.line(r#"@@{"event":"plan","steps":[{"key":"map:qq1","weight":8},{"key":"side:zz","weight":2}]}"#, start));
        assert!(progress.line(r#"@@{"event":"step","key":"side:zz","status":"done","cached":true,"weight":2}"#, start));
        assert_eq!(progress.fraction(), 0.2);
        assert_eq!(progress.eta(start), None, "no rate before this run finishes a step");
        progress.line(r#"@@{"event":"step","key":"map:qq1","status":"start","label":"qq1"}"#, start);
        assert_eq!(progress.label, "qq1");
        progress.line(r#"@@{"event":"step","key":"map:qq1","status":"done","weight":8}"#, start + Duration::from_secs(4));
        assert_eq!(progress.fraction(), 1.0);
        assert_eq!(progress.eta(start + Duration::from_secs(4)), Some(0.0));
        progress.line(r#"@@{"event":"step","key":"map:qq2","status":"failed","label":"qq2","error":"no world"}"#, start);
        assert_eq!(progress.failures, vec!["qq2: no world".to_string()]);
        progress.line(r#"@@{"event":"error","message":"stopped"}"#, start);
        assert_eq!(progress.error.as_deref(), Some("stopped"));
    }

    #[test]
    fn a_receipt_gives_the_missions_ready_to_play_and_the_digest_leaves_out_the_record() {
        let dir = std::env::temp_dir().join(format!("bfe-mods-receipt-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        fs::create_dir_all(dir.join("maps/qq1")).unwrap();
        fs::write(dir.join("maps/qq1/map.json"), b"{}").unwrap();
        let receipt = serde_json::json!({
            "complete": true, "problems": ["qq9c_con: listed but not held"],
            "missions": [
                {"id": "swbf2/qq1:cw:con", "map": "qq1", "era": "cw", "mode": "con", "script": "qq1c_con", "online": true,
                 "mapName": "Quarry", "modeName": "Conquest", "eraName": "Clone Wars", "plays": true},
                {"id": "swbf2/qq1:gcw:con", "map": "qq1", "era": "gcw", "mode": "con", "script": "qq1g_con", "plays": false},
                {"id": "swbf2/zz1:cw:con", "map": "qq1", "era": "cw", "mode": "con", "script": "odd", "plays": true}
            ]
        });
        fs::write(dir.join(RECEIPT), serde_json::to_vec(&receipt).unwrap()).unwrap();
        let (complete, missions, problems) = read_receipt(&dir).unwrap();
        assert!(complete);
        assert_eq!(missions.len(), 1, "only playable missions whose id matches their fields");
        assert_eq!((missions[0].map_name.as_str(), missions[0].mode_name.as_str()), ("Quarry", "Conquest"));
        assert_eq!(problems.len(), 1);
        let (hash, bytes) = prepared_digest(&dir).unwrap();
        fs::write(dir.join(RECEIPT), b"{\"complete\":true,\"game\":\"elsewhere\"}").unwrap();
        assert_eq!(prepared_digest(&dir).unwrap(), (hash.clone(), bytes), "the record is not part of the content");
        assert_eq!(bytes, 2.0);
        fs::write(dir.join("maps/qq1/map.json"), b"{ }").unwrap();
        assert_ne!(prepared_digest(&dir).unwrap().0, hash);
        let _ = fs::remove_dir_all(&dir);
    }
}
