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

use bfe_content::enhanced::{is_enhanced_stream, EnhancedSound, LinkFolder};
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

const STILL_PREPARING: &str = "This mod is still being prepared by an earlier start of Battlefront Eternal. \
    Wait a few minutes for it to finish, then prepare it again.";

/// Progress of one run of the tools, read from their event lines (`@@{json}`).
#[derive(Debug, Default)]
pub(crate) struct RunProgress {
    weights: BTreeMap<String, f64>,
    /// The tools are still finding out what there is to prepare: their plan is not the whole.
    finding: bool,
    finished: BTreeSet<String>,
    partial: BTreeMap<String, f64>,
    /// Weight of the steps this run finished itself (not found finished already).
    ran: f64,
    first_start: Option<Instant>,
    /// Started steps in start order, so a finished step hands the shown label back to
    /// one still running instead of leaving its own name up while it finishes.
    started: Vec<(String, String)>,
    pub(crate) label: String,
    pub(crate) error: Option<String>,
    /// The tools found nothing to prepare (their error event's own marker).
    pub(crate) nothing_to_prepare: bool,
    /// The reasons the tools collected with their error (their `problems`), in their order.
    pub(crate) problems: Vec<String>,
    pub(crate) failures: Vec<String>,
    /// Another run of the tools holds the mod's folder.
    pub(crate) busy: bool,
}

impl RunProgress {
    /// Reads one line the tools printed; true when the progress changed.
    pub(crate) fn line(&mut self, line: &str, now: Instant) -> bool {
        let Some(event) = crate::prepare::marked_event(line) else {
            return false;
        };
        let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        match event.get("event").and_then(Value::as_str) {
            Some("plan") => {
                self.finding = event.get("more").and_then(Value::as_bool).unwrap_or(false);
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
                        self.started.push((key, self.label.clone()));
                    }
                    Some("running") => {
                        let Some(fraction) = event.get("progress").and_then(Value::as_f64) else {
                            return false;
                        };
                        if !self.weights.contains_key(&key) || self.finished.contains(&key)
                            || !(0.0..=1.0).contains(&fraction)
                            || fraction <= self.partial.get(&key).copied().unwrap_or(0.0)
                        {
                            return false;
                        }
                        self.partial.insert(key, fraction);
                        self.label = format!("{} ({:.0}%)", text("label"), (fraction * 100.).floor());
                    }
                    Some("done") => {
                        self.partial.remove(&key);
                        if self.finished.insert(key.clone()) && event.get("cached").and_then(Value::as_bool) != Some(true) {
                            self.ran += self.weights.get(&key).copied().unwrap_or(1.0);
                        }
                        self.hand_back_label(&key);
                    }
                    Some("failed") => {
                        self.partial.remove(&key);
                        self.finished.insert(key.clone());
                        self.failures.push(format!("{}: {}", text("label"), text("error")));
                        self.hand_back_label(&key);
                    }
                    _ => return false,
                }
                true
            }
            // The mod's folder is held by tools that outlived the game that started them.
            Some("busy") => {
                self.busy = true;
                self.error = Some(STILL_PREPARING.to_string());
                true
            }
            Some("error") => {
                self.error = Some(text("message"));
                self.nothing_to_prepare = event.get("nothingToPrepare").and_then(Value::as_bool).unwrap_or(false);
                for problem in event.get("problems").and_then(Value::as_array).into_iter().flatten() {
                    let Some(problem) = problem.as_str().map(str::trim).filter(|p| !p.is_empty()) else { continue };
                    if !self.problems.iter().any(|p| p == problem) {
                        self.problems.push(problem.to_string());
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// A finished step whose name is shown hands it to the latest step still running:
    /// otherwise a short step that started late (Class looks waits for the sides) would
    /// seem to hold the whole rest of the preparation after it had finished.
    fn hand_back_label(&mut self, finished_key: &str) {
        let Some((_, shown)) = self.started.iter().rev().find(|(key, _)| key == finished_key) else { return };
        if self.label != *shown && !self.label.starts_with(&format!("{shown} (")) {
            return;
        }
        if let Some((key, label)) = self.started.iter().rev().find(|(key, _)| !self.finished.contains(key)) {
            self.label = match self.partial.get(key) {
                Some(fraction) => format!("{} ({:.0}%)", label, (fraction * 100.).floor()),
                None => label.clone(),
            };
        }
    }

    fn total(&self) -> f64 {
        self.weights.values().fold(0.0, |sum, w| sum + w)
    }

    fn partial_weight(&self) -> f64 {
        self.partial.iter().map(|(key, part)| self.weights[key] * part).sum()
    }

    fn done(&self) -> f64 {
        // A fold from +0.0: an empty f64 sum is -0.0, which reads as "-0%".
        self.finished.iter().map(|key| self.weights.get(key).copied().unwrap_or(0.0)).fold(0.0, |sum, w| sum + w)
            + self.partial_weight()
    }

    pub(crate) fn fraction(&self) -> f32 {
        let total = self.total();
        // The UI rounds to a whole percent. Reserve 100% for the tool's
        // completion event, including while a long script batch is running.
        let complete = self.weights.keys().all(|key| self.finished.contains(key));
        let ceiling = if complete { 1.0 } else { 0.99 };
        if total > 0.0 && !self.finding { (self.done() / total).clamp(0.0, ceiling) as f32 } else { 0.0 }
    }

    /// Seconds left at this run's measured rate, excluding cached work.
    pub(crate) fn eta(&self, now: Instant) -> Option<f64> {
        let started = self.first_start?;
        let ran = self.ran + self.partial_weight();
        (ran > 0.0 && !self.finding).then(|| now.duration_since(started).as_secs_f64() * (self.total() - self.done()).max(0.0) / ran)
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
    singleplayer: Option<bool>,
    #[serde(default)]
    map_name: Option<String>,
    #[serde(default)]
    map_color: Option<bfe_content::mods::MapListColors>,
    #[serde(default)]
    mode_name: Option<String>,
    #[serde(default)]
    map_name_key: Option<String>,
    #[serde(default)]
    mode_description: Option<String>,
    #[serde(default)]
    missing: Vec<String>,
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
    /// The tools found nothing to prepare (their early return): the only run a new
    /// install is removed for, never guessed from the other fields.
    #[serde(default)]
    nothing_to_prepare: bool,
    #[serde(default)]
    missions: Vec<ReceiptMission>,
    #[serde(default)]
    problems: Vec<String>,
}

/// What a finished run says: whether it is complete, the missions ready to play, the
/// problems found, and whether the tools found nothing to prepare at all.
pub(crate) fn read_receipt(dir: &Path) -> Result<(bool, Vec<ModMission>, Vec<String>, bool), String> {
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
            map_color: m.map_color,
            era_name: m.era_name.unwrap_or_default(),
            mode_name: m.mode_name.unwrap_or_default(),
            map_name_key: m.map_name_key,
            mode_description: m.mode_description,
            missing: m.missing,
            id: m.id,
            map: m.map,
            era: m.era,
            mode: m.mode,
            script: m.script,
            online: m.online,
            singleplayer: m.singleplayer.unwrap_or(true),
        })
        .collect();
    Ok((receipt.complete, missions, receipt.problems, receipt.nothing_to_prepare))
}

/// The SHA-256 of a prepared folder (each file's path, size and SHA-256, in path order; the
/// tools' record and lock, which name this machine's folders, the options record and the measure
/// of how it plays online left out, and so are the Enhanced sound, which a player may leave out
/// and whose encoded bytes differ from system to system, and the record of what the mod changed,
/// made from the rest) and its bytes.
fn prepared_digest(dir: &Path, cancel: &CancelToken, progress: &mut dyn FnMut(usize, usize)) -> Result<(String, f64), String> {
    let skip = [RECEIPT, LOCK, crate::mods::options::OPTIONS_RECEIPT, bfe_content::mods::MOD_PLAY_FILE];
    let mut files = BTreeMap::new();
    list_files(dir, dir, &skip, &mut files)?;
    hash_files(files, &|rel| rel.starts_with("audio/enhanced/") || rel == bfe_content::mods_changes::CHANGES_FILE, cancel, progress)
}

/// The SHA-256 of the files a mod plays with: each file under its add-on folders and data
/// roots, by its path inside that folder in lower case, the folders of each kind numbered in
/// the order of their names in lower case, and its options file and Shader Patch settings
/// wherever its folder keeps them. Read-me files, documents and pictures of it count for
/// nothing. The same mod so hashes alike installed from an archive or a folder, wrapped in
/// another folder or not (an add-on folder added itself as well as one inside an archive),
/// under any spelling of its folders and under any id. A mod with neither hashes every file of
/// its `source/` folder the same way, by its path in lower case.
pub(crate) fn source_digest_with_progress(
    source: &Path, addon_dirs: &[String], data_roots: &[String], cancel: &CancelToken, mut progress: impl FnMut(usize, usize),
) -> Result<String, String> {
    source_digest_inner(source, addon_dirs, data_roots, cancel, &mut progress)
}

fn source_digest_inner(
    source: &Path, addon_dirs: &[String], data_roots: &[String], cancel: &CancelToken, progress: &mut dyn FnMut(usize, usize),
) -> Result<String, String> {
    fn ordered(dirs: &[String]) -> Vec<&String> {
        let mut dirs: Vec<&String> = dirs.iter().collect();
        dirs.sort_by_key(|dir| dir.to_lowercase());
        dirs
    }
    let mut roots: Vec<(String, &String)> = Vec::new();
    for (n, dir) in ordered(addon_dirs).into_iter().enumerate() {
        roots.push((format!("addon/{n}/"), dir));
    }
    for (n, dir) in ordered(data_roots).into_iter().enumerate() {
        roots.push((format!("data/{n}/"), dir));
    }
    let whole = String::from(".");
    if roots.is_empty() {
        roots.push((String::new(), &whole));
    }
    let mut files = BTreeMap::new();
    for (prefix, dir) in roots {
        let at = if dir.as_str() == "." { source.to_path_buf() } else { source.join(dir) };
        let mut found = BTreeMap::new();
        list_files(&at, &at, &[], &mut found)?;
        let played = found.into_iter().filter(|(rel, _)| !is_document(rel) && mod_setting(rel).is_none());
        files.extend(played.map(|(rel, path)| (format!("{prefix}{}", rel.to_lowercase()), path)));
    }
    let mut everything = BTreeMap::new();
    list_files(source, source, &[], &mut everything)?;
    let mut settings: Vec<(String, String, PathBuf)> =
        everything.into_iter().filter_map(|(rel, path)| Some((mod_setting(&rel)?, rel.to_lowercase(), path))).collect();
    settings.sort();
    files.extend(settings.into_iter().map(|(leaf, _, path)| (format!("setting/{leaf}"), path)));
    hash_files(files, &|_| false, cancel, progress).map(|(hash, _)| hash)
}

#[cfg(test)]
pub(crate) fn source_digest(source: &Path, addon_dirs: &[String], data_roots: &[String]) -> Result<String, String> {
    source_digest_with_progress(source, addon_dirs, data_roots, &CancelToken::new(), |_, _| {})
}

/// A file beside a mod's game files that says nothing of how it plays: a read-me, a document,
/// a web link or a picture of it, or a record a file browser leaves.
fn is_document(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or(&lower);
    if lower.starts_with("side/skinchanger/") || lower.contains("/side/skinchanger/") {
        return false;
    }
    matches!(leaf, "thumbs.db" | "desktop.ini" | ".ds_store")
        || leaf.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(ext, "txt" | "md" | "pdf" | "rtf" | "doc" | "docx" | "htm" | "html" | "url" | "nfo" | "jpg" | "jpeg" | "gif" | "bmp")
        })
}

/// The name in lower case of a file a mod's play reads beyond its game files (its options file,
/// its Shader Patch settings), wherever its folder keeps it.
fn mod_setting(rel: &str) -> Option<String> {
    let lower = rel.to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or(&lower);
    if let Some((_, path)) = lower.rsplit_once("data/shaderpatch/") {
        return Some(format!("shaderpatch/{path}"));
    }
    (matches!(leaf, "bfe-mod-options.json" | "shader patch.yml" | "shaderpatch.yml") || leaf.ends_with(".spfx"))
        .then(|| leaf.to_string())
}

/// Every file under `at`, by its path from `base`, but `skip`.
fn list_files(base: &Path, at: &Path, skip: &[&str], out: &mut BTreeMap<String, PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(at).map_err(|e| format!("Failed reading {}: {e}", at.display()))?.flatten() {
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
        if kind.is_dir() {
            list_files(base, &path, skip, out)?;
        } else if kind.is_file() {
            let rel = path.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            if !skip.contains(&rel.as_str()) {
                out.insert(rel, path);
            }
        }
    }
    Ok(())
}

/// Each file's path, size and SHA-256, in path order, and their bytes.
fn hash_files(
    files: BTreeMap<String, PathBuf>, unhashed: &dyn Fn(&str) -> bool, cancel: &CancelToken, progress: &mut dyn FnMut(usize, usize),
) -> Result<(String, f64), String> {
    let mut whole = Sha256::new();
    let mut bytes = 0.0;
    let total = files.len();
    let mut last = Instant::now();
    progress(0, total);
    for (index, (rel, path)) in files.into_iter().enumerate() {
        if unhashed(&rel) {
            bytes += fs::metadata(&path).map_or(0.0, |meta| meta.len() as f64);
        } else {
            let (size, sha) = crate::archive::hash_file_with(&path, |_| {
                if cancel.is_cancelled() { Err(CANCELLED_MSG.to_string()) } else { Ok(()) }
            })?;
            bytes += size;
            whole.update(format!("{rel}\0{size}\0{sha}\n").as_bytes());
        }
        // A full overhaul can take minutes to verify. Keep the UI moving
        // without sending an event for every small texture.
        if index + 1 == total || last.elapsed() >= Duration::from_millis(500) {
            progress(index + 1, total);
            last = Instant::now();
        }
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
    let _ = {
        use std::os::windows::process::CommandExt;
        Command::new("taskkill").args(["/T", "/F", "/PID", &pid]).creation_flags(0x0800_0000).status() // CREATE_NO_WINDOW
    };
    let _ = child.kill();
}

/// Runs the tools, hands each line they print to `on_line`, and stops them when `cancel` is
/// set. Returns how they ended and the last lines they printed.
pub(crate) fn run_tools(
    cmd: Command,
    cancel: &CancelToken,
    mut on_line: impl FnMut(&str),
) -> Result<(ExitStatus, Vec<String>), String> {
    run_tools_inner(cmd, cancel, &mut on_line)
}

fn run_tools_inner(
    mut cmd: Command,
    cancel: &CancelToken,
    on_line: &mut dyn FnMut(&str),
) -> Result<(ExitStatus, Vec<String>), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.env(crate::prepare::CLIENT_PID_ENV, std::process::id().to_string());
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
                if !line.starts_with("@@") && !line.contains("@@{") {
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
/// missions read only their own), the Enhanced sound (but the banks `fill_from_library` names),
/// the tools' locks and the library's mission list.
fn left_to_library(rel: &str) -> bool {
    rel == LOCK
        || rel == "missions.json"
        || rel == ".locks"
        || rel.starts_with(".locks/")
        || rel.starts_with("maps/")
        || rel == "audio/voices"
        || rel == "audio/enhanced"
        || rel.starts_with("audio/enhanced/")
}

/// The folders of the 2004 library a 2004 mod's root takes. The 2004 library is the content
/// folder itself, which also holds the 2005 game's tree and anything else beside it.
const SWBF1_LIBRARY_DIRS: &[&str] = &["audio", "common", "sides"];

/// Links the library files needed by the add-on missions, copying required files where a
/// hard link fails. Optional Enhanced audio is never copied across drives. It comes along
/// for each selected bank whose sound the mod left as the
/// library has it (less the streams the mod replaced) and for each bank the mod has its own
/// Enhanced version of (whose files the same as the library's its preparation left out). Writes
/// the record of what the mod changed (bfe_content::mods_changes). Returns how many files were
/// linked and how many copied.
pub(crate) fn fill_from_library(dir: &Path, base: &Path, family: GameFamily, missions: &[ModMission], cancel: &CancelToken) -> Result<(u32, u32), String> {
    fn walk(
        base: &Path,
        dir: &Path,
        rel: &str,
        (top, sound, cancel): (&[&str], &OwnSound, &CancelToken),
        (links, counts): (&mut LinkFolder, &mut (u32, u32)),
    ) -> Result<(), String> {
        let from = if rel.is_empty() { base.to_path_buf() } else { base.join(rel) };
        let mut entries: Vec<_> = fs::read_dir(&from)
            .map_err(|e| format!("Failed reading {}: {e}", from.display()))?
            .flatten()
            .collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            if cancel.is_cancelled() {
                return Err(CANCELLED_MSG.to_string());
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else { continue };
            let kind = entry.file_type().map_err(|e| format!("Failed reading {}: {e}", entry.path().display()))?;
            // Standalone servers can keep this very work folder below the
            // library. Never link installed mods back into an add-on.
            if rel.is_empty() && kind.is_dir() && (name.eq_ignore_ascii_case("mods") || dir.starts_with(entry.path())
                || (!top.is_empty() && !top.contains(&name.as_str()))) {
                continue;
            }
            let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            if !sound.needs(&child) || (left_to_library(&child) && !library_enhanced(&child, &sound.enhanced)) {
                continue;
            }
            if kind.is_dir() {
                walk(base, dir, &child, (top, sound, cancel), (&mut *links, &mut *counts))?;
            } else if kind.is_file() {
                let target = links.target(&child).map_err(|e| format!("Failed creating the folder of {child}: {e}"))?;
                if target.exists() {
                    continue;
                }
                if fs::hard_link(entry.path(), &target).is_ok() {
                    counts.0 += 1;
                } else if !child.starts_with("audio/enhanced/") {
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
    // The mod's own files, before the library's come in.
    let own = own_files(dir)?;
    let mut sound = OwnSound::of(&own);
    sound.select(dir, base, missions);
    sound.enhanced = enhanced_banks(base).into_iter().filter(|bank| sound.enhanced_from_library(bank)).collect();
    let mut counts = (0, 0);
    let mut links = LinkFolder::at(dir).map_err(|e| format!("Failed reading {}: {e}", dir.display()))?;
    walk(base, dir, "", (top, &sound, cancel), (&mut links, &mut counts))?;
    if !sound.streams.is_empty() {
        for bank in sound.enhanced.iter().filter(|bank| !sound.manifests.contains(&bank.to_ascii_lowercase())) {
            strip_streams(&links, bank, &sound.streams)?;
        }
    }
    // Every bank here: the library's, and the mod's own, which the library need not have.
    let (ours, theirs) = (EnhancedSound::at(dir), EnhancedSound::at(base));
    for bank in enhanced_banks(dir) {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.to_string());
        }
        counts.0 += link_shared_streams(&ours, &theirs, &bank, &mut links)?;
    }
    bfe_content::mods_changes::ModChanges::compute(dir, base, &own).write(dir)?;
    Ok(counts)
}

/// The folders of the banks with Enhanced sound in `root`, as they are written there.
fn enhanced_banks(root: &Path) -> BTreeSet<String> {
    fs::read_dir(root.join("audio/enhanced"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| !name.eq_ignore_ascii_case("samples") && !name.eq_ignore_ascii_case("streams"))
        .collect()
}

/// What of the sound a mod's own files hold (names in lower case).
#[derive(Default)]
struct OwnSound {
    selected: BTreeSet<String>,
    required_streams: BTreeSet<String>,
    enhanced: BTreeSet<String>,
    /// Banks with any file of the mod's own under `audio/<bank>/` or `audio/enhanced/<bank>/`.
    banks: BTreeSet<String>,
    /// Banks the mod has its own Enhanced version of.
    manifests: BTreeSet<String>,
    /// Streams the mod has its own version of.
    streams: BTreeSet<String>,
    /// The Enhanced streams of the mod's own that its banks share (`streams/<stream>/<file>`).
    shared: BTreeSet<String>,
}

impl OwnSound {
    fn of(own: &[String]) -> Self {
        let mut sound = Self::default();
        for rel in own {
            let lower = rel.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("audio/streams/") {
                if let Some(stem) = rest.strip_suffix(".bin").or_else(|| rest.strip_suffix(".json")) {
                    if !stem.contains('/') {
                        sound.streams.insert(stem.to_string());
                    }
                }
            } else if let Some(rest) = lower.strip_prefix("audio/enhanced/") {
                if is_enhanced_stream(rest) {
                    sound.shared.insert(rest.to_string());
                } else if let Some((bank, file)) = rest.split_once('/').filter(|(bank, _)| *bank != "streams") {
                    if file == "manifest.json" {
                        sound.manifests.insert(bank.to_string());
                    }
                    sound.banks.insert(bank.to_string());
                }
            } else if let Some((bank, _)) = lower.strip_prefix("audio/").and_then(|rest| rest.split_once('/')) {
                sound.banks.insert(bank.to_string());
            }
        }
        sound
    }

    /// An add-on root plays only its listed missions. The 2004 index can include the
    /// entire stock catalogue. Follow the same script then map lookup as the player.
    fn select(&mut self, dir: &Path, base: &Path, missions: &[ModMission]) {
        let read = |path: &Path| -> Option<Value> {
            let bytes = bfe_content::files::read_file(path, 64 * 1024 * 1024).ok()?;
            serde_json::from_slice(&bytes).ok()
        };
        let index = read(&dir.join("audio/index.json"))
            .or_else(|| read(&base.join("audio/index.json")))
            .unwrap_or_default();
        self.selected.clone_from(&self.banks);
        for mission in missions {
            if let Some(bank) = index["missions"][&mission.script].as_str().or_else(|| index["maps"][&mission.map].as_str()) {
                self.selected.insert(bank.to_ascii_lowercase());
            }
        }
        // Read only actual bank directories. Never use an index entry as a path.
        for root in [dir, base] {
            for entry in fs::read_dir(root.join("audio")).into_iter().flatten().flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
                if !self.selected.contains(&name.to_ascii_lowercase()) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                for file in fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                    let path = file.path();
                    if path.extension().is_none_or(|ext| ext != "json") {
                        continue;
                    }
                    let Some(data) = read(&path) else { continue };
                    let mut add = |v: &Value| {
                        if let Some(name) = v.as_str() {
                            self.required_streams.insert(name.to_ascii_lowercase());
                        }
                    };
                    for stream in data["streams"].as_array().into_iter().flatten() {
                        add(stream);
                    }
                    for call in data["mission"]["streams"].as_array().into_iter().flatten() {
                        add(&call[1]);
                    }
                    for pair in data["mission"]["appendedStreams"].as_array().into_iter().flatten() {
                        add(&pair[0]);
                        add(&pair[1]);
                    }
                }
            }
        }
        self.required_streams.extend(self.streams.iter().cloned());
    }

    fn needs(&self, rel: &str) -> bool {
        let Some(path) = rel.strip_prefix("audio/") else { return true };
        let (bank, file) = path.split_once('/').unwrap_or((path, ""));
        match bank {
            "streams" if !file.is_empty() => file.rsplit_once('.').is_some_and(|(name, _)| self.required_streams.contains(&name.to_ascii_lowercase())),
            // The library's link of a stream for one bank would play before the mod's shared one.
            "enhanced" => file.split_once('/').is_none_or(|(_, stream)| !self.shared.contains(&stream.to_ascii_lowercase())),
            "streams" | "voices" | "hrtf" | "index.json" => true,
            _ => self.selected.contains(&bank.to_ascii_lowercase()),
        }
    }

    /// Whether the library's Enhanced sound of `bank` fits the mod's: the mod left the bank as the
    /// library has it, or made its own Enhanced version over the library's.
    fn enhanced_from_library(&self, bank: &str) -> bool {
        let bank = bank.to_ascii_lowercase();
        self.selected.contains(&bank) && (self.manifests.contains(&bank) || !self.banks.contains(&bank))
    }
}

/// Whether `rel` is one of the library's Enhanced sound files for `banks` (or a folder holding them).
fn library_enhanced(rel: &str, banks: &BTreeSet<String>) -> bool {
    if rel == "audio/enhanced" {
        return !banks.is_empty();
    }
    rel.strip_prefix("audio/enhanced/")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|bank| banks.contains(bank))
}

/// Links into the mod's Enhanced sound `ours` the streams its manifest of `bank` names and only the
/// library's banks share (`theirs`), whether the library has that bank or not. The mod's own, and
/// those the library has for the bank itself, are there already. Returns how many were linked; as
/// all Enhanced sound, none is ever copied.
fn link_shared_streams(ours: &EnhancedSound, theirs: &EnhancedSound, bank: &str, links: &mut LinkFolder) -> Result<u32, String> {
    let Some(Ok(bytes)) = ours.manifest(bank).map(fs::read) else { return Ok(0) };
    let Ok(manifest) = serde_json::from_slice::<Value>(&bytes) else { return Ok(0) };
    let segments = manifest["streams"].as_object().into_iter().flatten().filter_map(|(_, segments)| segments.as_object());
    let files = segments.flatten().filter_map(|(_, segment)| segment["files"].as_object()).flatten();
    let mut linked = 0;
    for file in files.filter_map(|(_, file)| file.as_str()) {
        if ours.stream(bank, file).is_some() {
            continue;
        }
        let Some(source) = theirs.shared(file) else { continue };
        let target = links.target(&format!("audio/enhanced/{file}")).map_err(|e| format!("Failed creating the folder of {file}: {e}"))?;
        linked += u32::from(fs::hard_link(source, target).is_ok());
    }
    Ok(linked)
}

/// Drops `streams` from the Enhanced manifest of `bank` in the mod's folder (a new file, never the
/// library's): they play as the mod has them.
fn strip_streams(links: &LinkFolder, bank: &str, streams: &BTreeSet<String>) -> Result<(), String> {
    let rel = format!("audio/enhanced/{bank}/manifest.json");
    let failed = |e: std::io::Error| format!("Failed replacing {rel}: {e}");
    let Some(path) = links.existing(&rel).map_err(failed)? else { return Ok(()) };
    let Ok(bytes) = fs::read(path) else { return Ok(()) };
    let Ok(mut manifest) = serde_json::from_slice::<Value>(&bytes) else { return Ok(()) };
    let Some(map) = manifest.get_mut("streams").and_then(Value::as_object_mut) else { return Ok(()) };
    let before = map.len();
    map.retain(|name, _| !streams.contains(&name.to_ascii_lowercase()));
    if map.len() == before {
        return Ok(());
    }
    let encoded = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    links.replace(&rel, &encoded).map_err(failed)
}

/// The paths of the files in a mod's prepared folder, but the tools' record and lock.
fn own_files(dir: &Path) -> Result<Vec<String>, String> {
    fn walk(root: &Path, at: &Path, out: &mut Vec<String>) -> Result<(), String> {
        for entry in fs::read_dir(at).map_err(|e| format!("Failed reading {}: {e}", at.display()))?.flatten() {
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let rel = path.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                if rel != RECEIPT && rel != LOCK && !rel.starts_with(".locks/") {
                    out.push(rel);
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// The mod root's own list of missions (the library's `missions.json` format): its
/// missions, each prepared and playable.
pub(crate) fn write_root_missions(dir: &Path, missions: &[ModMission]) -> Result<(), String> {
    let rows: Vec<Value> = missions
        .iter()
        .map(|m| {
            let mut row = serde_json::json!({"id": m.id, "map": m.map, "era": m.era, "mode": m.mode, "script": m.script,
                                         "online": m.online, "prepared": true, "plays": true});
            if !m.singleplayer { row["singleplayer"] = Value::Bool(false); }
            row
        })
        .collect();
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({"version": 2, "missions": rows}))
        .map_err(|e| format!("Failed writing the mod's missions: {e}"))?;
    fs::write(dir.join("missions.json"), bytes).map_err(|e| format!("Failed writing the mod's missions: {e}"))
}

/// The mod root's own loading catalog (`common/shell/load2.json`): the library's, with an
/// entry for each of the mod's maps it lacks. Split worlds can reuse their original
/// map's timings, art and translated titles. A new map gets the most common fixed
/// length, the fallback picture and tips, and the mission's title.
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
        let original = mission.map_name_key.as_deref().and_then(|s| s.strip_prefix("mapname.name."));
        let entry = original.and_then(|id| maps.get(id)).cloned().unwrap_or_else(|| {
            let pictures: Vec<Value> = fallback.as_str().map(Value::from).into_iter().collect();
            serde_json::json!({
                "nameKey": format!("mapname.name.{}", original.unwrap_or(&mission.map)),
                "backdrop": "common", "pictures": pictures, "durationTicks": ticks,
                "tipsPrefix": "level.common.tips", "campaignLayout": null, "campaignName": null})
        });
        maps.insert(mission.map.clone(), entry);
        titles.insert(mission.map.clone(), (original, mission.map_name.as_str()));
    }
    if titles.is_empty() {
        return Ok(());
    }
    if let Some(languages) = catalog.get_mut("languages").and_then(Value::as_object_mut) {
        for language in languages.values_mut() {
            if let Some(known) = language.get_mut("titles").and_then(Value::as_object_mut) {
                for (map, &(original, name)) in &titles {
                    let title = original.and_then(|id| known.get(id)).and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty()).unwrap_or(name).to_owned();
                    known.entry(map.clone()).or_insert(Value::String(title));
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

/// The Shader Patch settings in a 2005 mod's installed folder that preparation reads its look
/// from, as data (tools/zero_post_effects.py, `BFE_MOD_SHADER_PATCH`): the patch's own settings
/// file (`shader patch.yml`, any case), which names the effects config it uses, wherever the mod
/// keeps it (at the top, inside a folder the mod is wrapped in, beside a `GameData` tree); else a
/// preset alone, an effects config (`*.spfx`), drawn with the patch's own default settings. The
/// one nearest the top wins, then the first by path.
pub(crate) fn shader_patch_settings(source: &Path) -> Option<PathBuf> {
    let mut found = Vec::new();
    find_shader_patch_settings(source, 0, &mut found);
    found.into_iter().min().map(|(_, _, path)| path)
}

/// Collects `(is an effects config alone, depth, path)` for each settings file under `dir`.
fn find_shader_patch_settings(dir: &Path, depth: usize, found: &mut Vec<(bool, usize, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if depth < SHADER_PATCH_SEARCH_DEPTH {
                find_shader_patch_settings(&path, depth + 1, found);
            }
        } else if kind.is_file() {
            if entry.file_name().to_str().is_some_and(|name| name.eq_ignore_ascii_case(SHADER_PATCH_SETTINGS)) {
                found.push((false, depth, path));
            } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("spfx")) {
                found.push((true, depth, path));
            }
        }
    }
}

/// The file name of the Shader Patch's settings.
pub(crate) const SHADER_PATCH_SETTINGS: &str = "shader patch.yml";

/// How many folders deep a mod's Shader Patch settings are looked for.
const SHADER_PATCH_SEARCH_DEPTH: usize = 6;

/// The progress report of a preparation.
pub(crate) fn report(mod_id: &str, progress: &RunProgress, now: Instant) -> ModInstallProgress {
    ModInstallProgress {
        mod_id: Some(mod_id.to_string()),
        phase: ModInstallPhase::Preparing,
        phase_label: "Preparing the mod".to_string(),
        detail: progress.label.clone(),
        nothing_to_prepare: progress.nothing_to_prepare,
        done_bytes: 0.0,
        total_bytes: 0.0,
        fraction: progress.fraction(),
        eta_seconds: progress.eta(now),
    }
}

/// The record of a mod after a complete preparation into `dir` for `generation`.
pub(crate) fn prepared_record(
    record: ModRecord, dir: &Path, generation: u32, cancel: &CancelToken, mut progress: impl FnMut(usize, usize),
) -> Result<ModRecord, String> {
    prepared_record_inner(record, dir, generation, cancel, &mut progress)
}

fn prepared_record_inner(
    mut record: ModRecord, dir: &Path, generation: u32, cancel: &CancelToken, progress: &mut dyn FnMut(usize, usize),
) -> Result<ModRecord, String> {
    let (_, missions, problems, _) = read_receipt(dir)?;
    let (hash, bytes) = prepared_digest(dir, cancel, progress)?;
    record.missions = missions;
    record.prepared_hash = Some(hash);
    record.prepared_generation = Some(generation);
    record.prepared_bytes = bytes;
    record.prepared_stale = false;
    record.kept_prepared = None;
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
    fn finding_the_maps_is_not_the_whole_preparation() {
        let now = Instant::now();
        let mut run = RunProgress::default();
        let mut say = |line: &str| assert!(run.line(line, now), "{line}");
        say(r#"@@{"event":"plan","more":true,"steps":[{"key":"catalog","weight":1}]}"#);
        say(r#"@@{"event":"step","key":"catalog","status":"start","label":"Reading the mod's maps"}"#);
        say(r#"@@{"event":"step","key":"catalog","status":"done","label":"Reading the mod's maps"}"#);
        assert_eq!((run.fraction(), run.eta(now + Duration::from_secs(9))), (0.0, None), "the rest is not planned yet");
        run.line(r#"@@{"event":"plan","steps":[{"key":"catalog","weight":1},{"key":"map:qq1","weight":9}]}"#, now);
        assert_eq!(run.fraction(), 0.1);
        run.line(r#"@@{"event":"step","key":"map:qq1","status":"start","label":"Quarry"}"#, now);
        run.line(r#"@@{"event":"step","key":"map:qq1","status":"running","label":"Quarry","progress":0.5}"#, now);
        assert_eq!((run.fraction(), run.label.as_str()), (0.55, "Quarry (50%)"), "a long map moves");
    }

    #[test]
    fn checking_and_linking_stop_when_told_to() {
        let base = std::env::temp_dir().join(format!("bfe-mods-stop-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let (dir, library) = (base.join("mod"), base.join("library"));
        fs::create_dir_all(library.join("common/shell")).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(library.join("common/shell/shell.json"), b"{}").unwrap();
        fs::write(dir.join("a.lvl"), b"ucfb").unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(prepared_digest(&dir, &cancel, &mut |_, _| {}).unwrap_err(), CANCELLED_MSG);
        assert_eq!(source_digest_with_progress(&dir, &[], &[], &cancel, |_, _| {}).unwrap_err(), CANCELLED_MSG);
        assert_eq!(fill_from_library(&dir, &library, GameFamily::Swbf1, &[], &cancel).unwrap_err(), CANCELLED_MSG);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn a_mods_shader_patch_settings_are_found_wherever_it_keeps_them_nearest_the_top_first() {
        let base = std::env::temp_dir().join(format!("bfe-mods-sp-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        // A mod wrapped in its own folder: the settings file wins over a preset beside it.
        let wrapped = base.join("wrapped/Invented Mod/GameData");
        fs::create_dir_all(wrapped.join("data/shaderpatch")).unwrap();
        fs::write(wrapped.join("Shader Patch.yml"), b"Shader Patch Enabled: yes\n").unwrap();
        fs::write(wrapped.join("invented.spfx"), b"Bloom:\n").unwrap();
        fs::write(wrapped.join("data/shaderpatch/deeper.spfx"), b"Bloom:\n").unwrap();
        assert_eq!(shader_patch_settings(&base.join("wrapped")), Some(wrapped.join("Shader Patch.yml")));
        // A preset alone: the one nearest the top.
        let preset = base.join("preset/Invented Preset");
        fs::create_dir_all(preset.join("more")).unwrap();
        fs::write(preset.join("more/a.spfx"), b"Bloom:\n").unwrap();
        fs::write(preset.join("b.SPFX"), b"Bloom:\n").unwrap();
        assert_eq!(shader_patch_settings(&base.join("preset")), Some(preset.join("b.SPFX")));
        // None at all.
        fs::create_dir_all(base.join("none/data/_lvl_pc")).unwrap();
        assert_eq!(shader_patch_settings(&base.join("none")), None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn an_error_event_keeps_its_problems_in_order_without_duplicates() {
        let mut progress = RunProgress::default();
        let now = Instant::now();
        progress.line(
            r#"@@{"event":"error","message":"No battle in this mod could be made ready to play.","problems":[" qq1c_con: listed but not held ","qq1: no mission uses this world archive.","qq1c_con: listed but not held",7,""],"nothingToPrepare":true}"#,
            now,
        );
        assert!(progress.nothing_to_prepare);
        assert_eq!(progress.error.as_deref(), Some("No battle in this mod could be made ready to play."));
        assert_eq!(
            progress.problems,
            ["qq1c_con: listed but not held", "qq1: no mission uses this world archive."]
        );
    }

    #[test]
    fn standalone_server_addons_exclude_the_mods_tree_and_their_own_work_folder() {
        let library = tempfile::tempdir().unwrap();
        let base = library.path();
        fs::create_dir_all(base.join("mods")).unwrap();
        fs::create_dir_all(base.join("common")).unwrap();
        fs::write(base.join("mods/state.json"), b"settings").unwrap();
        fs::write(base.join("common/common.json"), b"library").unwrap();
        fs::write(base.join(".prepare-swbf2.json"), b"{}").unwrap();
        for folder in ["mods", "custom"] {
            let root = base.join(folder).join("pack/prepared/21.work/swbf2/.content");
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join("own"), b"addon").unwrap();
            fill_from_library(&root, base, GameFamily::Swbf2, &[], &CancelToken::new()).unwrap();
            assert_eq!(fs::read(root.join("common/common.json")).unwrap(), b"library");
            assert!(!root.join("mods").exists() && !root.join(folder).exists());
        }
    }

    #[test]
    fn a_mods_root_gets_its_own_loading_entries_and_the_library_keeps_its_file() {
        let base = std::env::temp_dir().join(format!("bfe-mods-load-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let library = base.join("library");
        let root = base.join("root");
        fs::create_dir_all(library.join("common/shell")).unwrap();
        let catalog = serde_json::json!({"display": {"fallbackPicture": "load/common/zz/fallback.png"},
            "maps": {"aa1": {"durationTicks": 600}, "bb1": {"durationTicks": 900}, "cc1": {"durationTicks": 900}},
            "languages": {"english": {"titles": {"aa1": "Aa"}}, "german": {"titles": {"aa1": "Küste"}}}});
        fs::write(library.join("common/shell/load2.json"), catalog.to_string()).unwrap();
        fs::write(library.join(".prepare-swbf2.json"), b"{}").unwrap();
        fs::create_dir_all(&root).unwrap();
        fill_from_library(&root, &library, GameFamily::Swbf2, &[], &CancelToken::new()).unwrap();
        let mission = ModMission { id: "swbf2/qq1:cw:con".into(), map: "qq1".into(), map_name: "Quarry".into(),
            map_color: None,
            map_name_key: None, mode_description: None, missing: Vec::new(),
            era: "cw".into(), era_name: String::new(), mode: "con".into(), mode_name: String::new(),
            script: "qq1c_con".into(), singleplayer: true, online: true };
        let alias = ModMission { map: "aa1c".into(), map_name_key: Some("mapname.name.aa1".into()),
            ..mission.clone() };
        write_root_loading(&root, &[mission, alias]).unwrap();
        let written: Value = serde_json::from_slice(&fs::read(root.join("common/shell/load2.json")).unwrap()).unwrap();
        assert_eq!(written["maps"]["qq1"]["durationTicks"], 900, "the length most worlds load for");
        assert_eq!(written["maps"]["qq1"]["pictures"][0], "load/common/zz/fallback.png");
        assert_eq!(written["maps"]["aa1c"], written["maps"]["aa1"]);
        assert_eq!(written["languages"]["german"]["titles"]["aa1c"], "Küste");
        assert_eq!((written["languages"]["english"]["titles"]["qq1"].as_str(), written["languages"]["german"]["titles"]["qq1"].as_str()), (Some("Quarry"), Some("Quarry")));
        let untouched: Value = serde_json::from_slice(&fs::read(library.join("common/shell/load2.json")).unwrap()).unwrap();
        assert_eq!(untouched, catalog, "the library's catalog is never written");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_mods_root_takes_the_librarys_enhanced_sound_only_where_it_fits() {
        let base = std::env::temp_dir().join(format!("bfe-mods-enh-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let (library, root) = (base.join("library"), base.join("root"));
        let put = |at: &Path, rel: &str, text: &str| {
            fs::create_dir_all(at.join(rel).parent().unwrap()).unwrap();
            fs::write(at.join(rel), text).unwrap();
        };
        put(&library, ".prepare-swbf2.json", "{}");
        let streams = r#"{"streams":{"s1":{"kind":"music"},"s2":{"kind":"music"}}}"#;
        for bank in ["aa", "bb", "cc"] {
            put(&library, &format!("audio/{bank}/sound.json"), bank);
            put(&library, &format!("audio/enhanced/{bank}/manifest.json"), streams);
            put(&library, &format!("audio/enhanced/{bank}/samples/1.flac"), bank);
        }
        put(&library, "audio/enhanced/samples/cache.flac", "cache");
        put(&library, "audio/voices/fr/ready.json", "{}");
        put(&library, "audio/streams/s1.bin", "s1");
        put(&library, "sides/zz/classes.json", r#"{"ordc":{"zz_bolt":{"speed":1},"zz_rocket":{"speed":1}}}"#);
        // The mod's own sound of bb without an Enhanced version, its own Enhanced version of cc,
        // its own s1 stream and a changed class.
        put(&root, "audio/index.json", r#"{"missions":{"qq1c_con":"aa","other":"unused"}}"#);
        put(&library, "audio/aa/sound.json", r#"{"streams":["s1","s2"]}"#);
        put(&library, "audio/aa/bank.bin", "original");
        put(&root, "audio/bb/qq1c_con.json", r#"{"mission":{"streams":[["x","live"]],"appendedStreams":[["live","extra"]]}}"#);
        put(&library, "audio/streams/live.json", "{}");
        put(&library, "audio/streams/extra.bin", "appended");
        put(&library, "audio/streams/s2.bin", "required");
        put(&library, "audio/streams/s3.bin", "unrelated");
        put(&library, "audio/unused/bank.bin", "unrelated");
        put(&library, "audio/enhanced/unused/manifest.json", "{}");
        put(&root, "audio/bb/sound.json", "mine");
        put(&root, "audio/cc/sound.json", "mine");
        put(&root, "audio/enhanced/cc/manifest.json", r#"{"streams":{"s1":{"kind":"music"}}}"#);
        put(&root, "audio/streams/s1.bin", "mine");
        put(&root, "sides/zz/classes.json", r#"{"ordc":{"zz_bolt":{"speed":2},"zz_rocket":{"speed":1}}}"#);
        let mission = ModMission { id: "swbf2/qq1:cw:con".into(), map: "qq1".into(), map_name: "Quarry".into(),
            map_color: None,
            map_name_key: None, mode_description: None, missing: Vec::new(),
            era: "cw".into(), era_name: String::new(), mode: "con".into(), mode_name: String::new(),
            script: "qq1c_con".into(), singleplayer: true, online: true };
        fill_from_library(&root, &library, GameFamily::Swbf2, &[mission], &CancelToken::new()).unwrap();
        assert!(!root.join("audio/unused").exists());
        assert!(!root.join("audio/enhanced/unused").exists());
        assert!(!root.join("audio/streams/s3.bin").exists());
        assert!(root.join("audio/streams/s2.bin").is_file());
        let read = |at: &Path, rel: &str| fs::read_to_string(at.join(rel)).unwrap_or_default();
        assert_eq!(read(&root, "audio/enhanced/aa/manifest.json"), r#"{"streams":{"s2":{"kind":"music"}}}"#, "less the mod's stream");
        assert_eq!(read(&library, "audio/enhanced/aa/manifest.json"), streams, "the library's is never written");
        assert_eq!(read(&root, "audio/enhanced/aa/samples/1.flac"), "aa");
        assert!(!root.join("audio/enhanced/bb").exists(), "the mod's own sound of bb plays as it is");
        assert_eq!(read(&root, "audio/enhanced/cc/manifest.json"), r#"{"streams":{"s1":{"kind":"music"}}}"#);
        assert_eq!(read(&root, "audio/enhanced/cc/samples/1.flac"), "cc", "the library's files the mod left out");
        assert!(!root.join("audio/voices").exists(), "local language packs stay out of the mod digest");
        assert!(!root.join("audio/enhanced/samples").exists(), "never the tools' caches");
        assert!(!root.join("audio/enhanced/streams").exists(), "no manifest names a stream's file");
        let changes = bfe_content::mods_changes::ModChanges::read(&root);
        assert!(changes.class("ordc", "zz_bolt") && !changes.class("ordc", "zz_rocket"), "the class the mod changed, and only it");
        assert!(!changes.file("audio/streams/s1.bin"), "sound is not a look the Enhanced effects step aside for");
        fs::remove_dir_all(root.join("audio/enhanced")).unwrap();
        assert_eq!(read(&root, "audio/aa/bank.bin"), "original");
        assert_eq!(read(&root, "audio/streams/live.json"), "{}");
        assert_eq!(read(&root, "audio/streams/extra.bin"), "appended");
        assert_eq!(read(&library, "audio/enhanced/aa/samples/1.flac"), "aa");
        let _ = fs::remove_dir_all(&base);
    }

    /// A library whose banks share their streams, one with a link for each bank, and the same for
    /// the mod's own Enhanced sound: each bank plays the mod's, then the library's.
    #[test]
    fn a_mods_root_takes_the_streams_the_librarys_banks_share_and_keeps_its_own() {
        let mission = ModMission { id: "swbf2/qq1:cw:con".into(), map: "qq1".into(), map_name: "Quarry".into(),
            map_color: None, map_name_key: None, mode_description: None, missing: Vec::new(), era: "cw".into(), era_name: String::new(),
            mode: "con".into(), mode_name: String::new(), script: "qq1c_con".into(), singleplayer: true, online: true };
        let names = |stream: &str, keys: &[&str]| -> Value {
            keys.iter().map(|key| (key.to_string(), serde_json::json!({"files": {"1ch": format!("streams/{stream}/{key}.opus")}}))).collect::<serde_json::Map<_, _>>().into()
        };
        for library_links in [false, true] {
            for mod_shares in [false, true] {
                let tmp = tempfile::tempdir().unwrap();
                let (library, root) = (tmp.path().join("library"), tmp.path().join("root"));
                let put = |at: &Path, rel: &str, text: &str| {
                    fs::create_dir_all(at.join(rel).parent().unwrap()).unwrap();
                    fs::write(at.join(rel), text).unwrap();
                };
                put(&library, ".prepare-swbf2.json", "{}");
                let manifest = serde_json::json!({"streams": {"s1": names("s1", &["a", "b"]), "s2": names("s2", &["a"])}}).to_string();
                for bank in ["aa", "cc"] {
                    put(&library, &format!("audio/{bank}/sound.json"), r#"{"streams":["s1","s2"]}"#);
                    put(&library, &format!("audio/enhanced/{bank}/manifest.json"), &manifest);
                }
                for file in ["s1/a", "s1/b", "s2/a", "unused/a"] {
                    put(&library, &format!("audio/enhanced/streams/{file}.opus"), file);
                    for bank in ["aa", "cc"].iter().filter(|_| library_links && file != "unused/a") {
                        fs::create_dir_all(library.join(format!("audio/enhanced/{bank}/streams/{file}")).parent().unwrap()).unwrap();
                        fs::hard_link(library.join(format!("audio/enhanced/streams/{file}.opus")),
                                      library.join(format!("audio/enhanced/{bank}/streams/{file}.opus"))).unwrap();
                    }
                }
                // The mod replaced s1, where line b is the library's, and has its own sound of cc.
                put(&root, "audio/index.json", r#"{"missions":{"qq1c_con":"aa"}}"#);
                put(&root, "audio/streams/s1.bin", "mine");
                put(&root, "audio/cc/sound.json", "{}");
                put(&root, "audio/enhanced/cc/manifest.json", &manifest);
                put(&root, &format!("audio/enhanced/{}streams/s1/a.opus", if mod_shares { "" } else { "cc/" }), "mine");
                fill_from_library(&root, &library, GameFamily::Swbf2, std::slice::from_ref(&mission), &CancelToken::new()).unwrap();
                let plays = |bank: &str, file: &str| {
                    EnhancedSound::at(&root).stream(bank, &format!("streams/{file}.opus")).map(|path| fs::read_to_string(path).unwrap())
                };
                let case = format!("library links {library_links}, mod shares {mod_shares}");
                assert_eq!(plays("cc", "s1/a").as_deref(), Some("mine"), "{case}");
                assert_eq!(plays("cc", "s1/b").as_deref(), Some("s1/b"), "{case}");
                assert_eq!(plays("cc", "s2/a").as_deref(), Some("s2/a"), "{case}");
                assert_eq!(plays("aa", "s2/a").as_deref(), Some("s2/a"), "{case}");
                let stripped: Value = serde_json::from_slice(&fs::read(root.join("audio/enhanced/aa/manifest.json")).unwrap()).unwrap();
                assert_eq!(stripped["streams"], serde_json::json!({"s2": names("s2", &["a"])}), "{case}");
                assert_eq!(plays("aa", "unused/a"), None, "{case}: no bank names it");
                assert_eq!(fs::read_to_string(library.join("audio/enhanced/streams/s1/a.opus")).unwrap(), "s1/a");
            }
        }
    }

    /// An add-on whose own battle has a bank the library does not, naming recordings of the game
    /// that its preparation left to the library, and no bank of the library beside it.
    #[test]
    fn an_add_ons_own_bank_gets_the_games_streams_it_names() {
        let mission = ModMission { id: "swbf2/zz9:cw:con".into(), map: "zz9".into(), map_name: "Annex".into(),
            map_color: None, map_name_key: None, mode_description: None, missing: Vec::new(), era: "cw".into(), era_name: String::new(),
            mode: "con".into(), mode_name: String::new(), script: "zz9c_con".into(), singleplayer: true, online: true };
        for library_has_banks in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (library, root) = (tmp.path().join("library"), tmp.path().join("root"));
            let put = |at: &Path, rel: &str, text: &str| {
                fs::create_dir_all(at.join(rel).parent().unwrap()).unwrap();
                fs::write(at.join(rel), text).unwrap();
            };
            put(&library, ".prepare-swbf2.json", "{}");
            put(&library, "audio/index.json", r#"{"missions":{}}"#);
            put(&library, "audio/enhanced/streams/vo/1.opus", "the game's");
            put(&library, "audio/enhanced/streams/vo/2.opus", "the game's, named by no one here");
            put(&library, "audio/enhanced/streams/vo/3.opus", "the game's");
            if library_has_banks {
                put(&library, "audio/enhanced/aa/manifest.json", r#"{"streams":{"vo":{"2":{"files":{"1ch":"streams/vo/2.opus"}}}}}"#);
                put(&library, "audio/aa/sound.json", r#"{"streams":["vo"]}"#);
            }
            put(&root, "audio/index.json", r#"{"missions":{"zz9c_con":"zz9cw"}}"#);
            put(&root, "audio/zz9cw/sound.json", r#"{"streams":["vo"]}"#);
            put(&root, "audio/enhanced/streams/vo/3.opus", "the add-on's");
            put(&root, "audio/enhanced/zz9cw/manifest.json", &serde_json::json!({"streams": {"vo": {
                "1": {"files": {"1ch": "streams/vo/1.opus"}}, "3": {"files": {"1ch": "streams/vo/3.opus"}},
                "x": {"files": {"1ch": "streams/../../secret.opus", "stereo": "streams/vo/1.opus\0"}}}}}).to_string());
            put(&library, "audio/secret.opus", "secret");
            fill_from_library(&root, &library, GameFamily::Swbf2, std::slice::from_ref(&mission), &CancelToken::new()).unwrap();
            let sound = EnhancedSound::at(&root);
            let plays = |file: &str| sound.stream("zz9cw", file).map(|path| fs::read_to_string(path).unwrap());
            assert_eq!(plays("streams/vo/1.opus").as_deref(), Some("the game's"));
            assert_eq!(plays("streams/vo/3.opus").as_deref(), Some("the add-on's"));
            assert_eq!(plays("streams/vo/2.opus"), None);
            assert!(!root.join("audio/enhanced/aa").exists() && !root.join("audio/secret.opus").exists());
        }
    }

    /// Links in the library or in the mod's folder that lead somewhere else: nothing comes from
    /// there and nothing is made there.
    #[test]
    fn a_folder_that_leads_elsewhere_gives_and_takes_no_streams() {
        let link_folder = |target: &Path, link: &Path| {
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, link).unwrap();
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link.components().collect::<PathBuf>()).arg(target.components().collect::<PathBuf>()).output().unwrap().status.success());
        };
        let tmp = tempfile::tempdir().unwrap();
        let (library, root, outside) = (tmp.path().join("library"), tmp.path().join("root"), tmp.path().join("outside"));
        for folder in [root.join("audio/enhanced/zz9cw"), library.join("audio/enhanced"), outside.clone()] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(root.join("audio/enhanced/zz9cw/manifest.json"), r#"{"streams":{"vo":{"1":{"files":{"1ch":"streams/vo/1.opus"}}}}}"#).unwrap();
        fs::write(outside.join("1.opus"), "outside").unwrap();
        link_folder(&outside, &library.join("audio/enhanced/streams/vo"));
        let link = || link_shared_streams(&EnhancedSound::at(&root), &EnhancedSound::at(&library), "zz9cw", &mut LinkFolder::at(&root).unwrap());
        assert_eq!(link(), Ok(0));
        assert!(!root.join("audio/enhanced/streams").exists());
        // Now the library has the stream itself, and the mod's folder for it leads out.
        fs::remove_dir(library.join("audio/enhanced/streams/vo")).or_else(|_| fs::remove_file(library.join("audio/enhanced/streams/vo"))).unwrap();
        fs::create_dir_all(library.join("audio/enhanced/streams/vo")).unwrap();
        fs::write(library.join("audio/enhanced/streams/vo/1.opus"), "the game's").unwrap();
        fs::remove_file(outside.join("1.opus")).unwrap();
        link_folder(&outside, &root.join("audio/enhanced/streams/vo"));
        assert!(link().is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    /// The tools and the player's side together: a mod's new encode of a stream, whose bank's manifest
    /// came out as the library's, goes through what the tools keep of a mod's folder and is played.
    #[test]
    fn a_mods_stream_is_played_after_the_tools_drop_what_the_library_has() {
        use bfe_content::mods::{battle_content_root, ModState, MOD_RECORD_FILE, MOD_STATE_FILE};
        let tmp = tempfile::tempdir().unwrap();
        let (mods, library, work) = (tmp.path().join("mods"), tmp.path().join("library"), tmp.path().join("work"));
        let tree = bfe_content::layout::family_dir(&library, GameFamily::Swbf2);
        let root = mods.join("own/prepared/14/swbf2/.content");
        let put = |at: &Path, files: &[(&str, &str)]| {
            for (rel, text) in files {
                fs::create_dir_all(at.join(rel).parent().unwrap()).unwrap();
                fs::write(at.join(rel), text).unwrap();
            }
        };
        let manifest = r#"{"samples":{},"streams":{"vo":{"1":{"files":{"1ch":"streams/vo/1.opus"}},"2":{"files":{"1ch":"streams/vo/2.opus"}}}}}"#;
        put(&tree, &[
            (".prepare-swbf2.json", r#"{"complete":true}"#),
            ("maps/qq1/map.json", r#"{"name":"qq1"}"#),
            ("audio/index.json", r#"{"maps":{"qq1":"qq1cw"},"missions":{"qq1c_con":"qq1cw"}}"#),
            ("audio/qq1cw/sound.json", r#"{"map":"qq1","streams":["vo"]}"#),
            ("audio/streams/vo.bin", "LIB"),
            ("audio/streams/vo.json", r#"{"segments":{"1":[0,1,1,1],"2":[1,1,1,1]}}"#),
            ("audio/enhanced/qq1cw/manifest.json", manifest),
            ("audio/enhanced/streams/vo/1.opus", "LIB 1"),
            ("audio/enhanced/streams/vo/2.opus", "LIB 2"),
        ]);
        put(&root, &[("audio/streams/vo.bin", "MOD"), ("audio/streams/vo.json", r#"{"segments":{"1":[0,1,1,1],"2":[2,1,1,1]}}"#)]);
        put(&work, &[("qq1cw/manifest.json", manifest), ("streams/vo/1.opus", "MOD 1"), ("streams/vo/2.opus", "MOD 2")]);
        let script = "import pathlib, shutil, sys; sys.path.insert(0, sys.argv[1]); import zero_mod2, zero_mod_sound\n\
                      work, library, root = map(pathlib.Path, sys.argv[2:])\n\
                      ready = root / 'audio/enhanced'\n\
                      zero_mod_sound.place_streams(work, library / 'audio/enhanced', ['qq1cw'], ready)\n\
                      shutil.move(work / 'qq1cw', ready / 'qq1cw')\n\
                      zero_mod2.drop_library_copies(root, library)";
        let output = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", script])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools"))
            .args([&work, &tree, &root])
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(!root.join("audio/enhanced/qq1cw/streams").exists() && root.join("audio/enhanced/streams/vo/1.opus").is_file());
        let record: ModRecord = serde_json::from_value(serde_json::json!({
            "schema": bfe_content::mods::MOD_RECORD_SCHEMA, "id": "own", "name": "Own", "game": "swbf2", "kinds": ["sound"],
            "replaces": [{"kind": "sound", "target": "sound/qq1.lvl"}], "preparedHash": "a".repeat(64), "preparedGeneration": 14})).unwrap();
        fs::write(mods.join("own").join(MOD_RECORD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        let mut state = ModState::default();
        state.default.enabled = vec!["own".into()];
        fs::write(mods.join(MOD_STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let battle = bfe_content::layout::family_dir(&battle_content_root(&mods, &library, GameFamily::Swbf2, "qq1", None, None), GameFamily::Swbf2);
        assert_ne!(battle, tree, "the mod is played");
        for (key, text) in [("1", "MOD 1"), ("2", "MOD 2")] {
            let played: Value = serde_json::from_slice(&fs::read(battle.join("audio/enhanced/qq1cw/manifest.json")).unwrap()).unwrap();
            let file = played["streams"]["vo"][key]["files"]["1ch"].as_str().unwrap();
            assert_eq!(fs::read_to_string(EnhancedSound::at(&battle).stream("qq1cw", file).unwrap()).unwrap(), text);
        }
    }

    /// The mod's folder has a bank's folder already, and it leads somewhere that has the bank's
    /// manifest: that file is not the one to take the mod's streams out of.
    #[test]
    fn a_manifest_that_is_somewhere_else_is_never_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let (library, root, outside) = (tmp.path().join("library"), tmp.path().join("root"), tmp.path().join("outside"));
        let manifest = r#"{"streams":{"vo":{},"music":{}}}"#;
        let put = |at: &Path, rel: &str, text: &str| {
            fs::create_dir_all(at.join(rel).parent().unwrap()).unwrap();
            fs::write(at.join(rel), text).unwrap();
        };
        put(&library, ".prepare-swbf2.json", "{}");
        put(&library, "audio/index.json", r#"{"missions":{"qq1c_con":"aa"}}"#);
        put(&library, "audio/aa/sound.json", r#"{"streams":["vo","music"]}"#);
        put(&library, "audio/enhanced/aa/manifest.json", manifest);
        put(&root, "audio/streams/vo.bin", "mine");
        put(&outside, "manifest.json", manifest);
        let mission = ModMission { id: "swbf2/qq1:cw:con".into(), map: "qq1".into(), map_name: "Quarry".into(),
            map_color: None, map_name_key: None, mode_description: None, missing: Vec::new(), era: "cw".into(), era_name: String::new(),
            mode: "con".into(), mode_name: String::new(), script: "qq1c_con".into(), singleplayer: true, online: true };
        let fill = || fill_from_library(&root, &library, GameFamily::Swbf2, std::slice::from_ref(&mission), &CancelToken::new());
        fs::create_dir_all(root.join("audio/enhanced")).unwrap();
        let link = root.join("audio").join("enhanced").join("aa");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&outside).output().unwrap().status.success());
        assert!(fill().is_err());
        let streams = BTreeSet::from(["vo".to_string()]);
        assert!(strip_streams(&LinkFolder::at(&root).unwrap(), "aa", &streams).is_err(), "looked at again when it is written");
        assert_eq!(fs::read_to_string(outside.join("manifest.json")).unwrap(), manifest);
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        // With a folder of its own the bank has the library's manifest less the mod's stream.
        fs::remove_dir(&link).or_else(|_| fs::remove_file(&link)).unwrap();
        let _ = fs::remove_dir_all(root.join("audio/aa")); // What the stopped run linked is not the mod's own.
        fill().unwrap();
        assert_eq!(fs::read_to_string(link.join("manifest.json")).unwrap(), r#"{"streams":{"music":{}}}"#);
        assert_eq!(fs::read_to_string(library.join("audio/enhanced/aa/manifest.json")).unwrap(), manifest);
    }

    #[test]
    fn parallel_script_batches_advance_once_and_do_not_double_count_cached_steps() {
        let start = Instant::now();
        let mut p = RunProgress::default();
        p.line(r#"@@{"event":"plan","steps":[{"key":"skins","weight":6},{"key":"arms","weight":2},{"key":"map","weight":2}]}"#, start);
        p.line(r#"@@{"event":"step","key":"map","status":"done","cached":true}"#, start);
        p.line(r#"@@{"event":"step","key":"skins","status":"start","label":"Class looks"}"#, start);
        let now = start + Duration::from_secs(8);
        let line = r#"@@{"event":"step","key":"skins","label":"Class looks","status":"running","progress":0.5}"#;
        assert!(p.line(line, now));
        assert_eq!(p.label, "Class looks (50%)");
        assert_eq!(p.fraction(), 0.5);
        assert!(!p.line(line, now));
        assert!(!p.line(&line.replace("0.5", "0.25"), now));
        assert!(!p.line(&line.replace("0.5", "1.5"), now));
        assert!(!p.line(&line.replace("skins", "unknown"), now));
        assert!(!p.line(&line.replace("skins", "map"), now));
        assert!(p.line(&line.replace("skins", "arms"), now));
        assert_eq!(p.fraction(), 0.6);
        assert_eq!(p.eta(now), Some(8.));
        p.line(r#"@@{"event":"step","key":"arms","status":"done"}"#, now);
        assert_eq!(p.fraction(), 0.7);
        assert!(p.line(&line.replace("0.5", "1.0"), now));
        assert_eq!(p.fraction(), 0.99);
        p.line(r#"@@{"event":"step","key":"skins","status":"done"}"#, now);
        assert!(!p.line(line, now));
        assert_eq!(p.fraction(), 1.);
        assert_eq!(p.eta(now), Some(0.));
    }

    #[test]
    fn a_finished_steps_name_hands_back_to_a_step_still_running() {
        let start = Instant::now();
        let mut p = RunProgress::default();
        p.line(r#"@@{"event":"plan","steps":[{"key":"map:qq1","weight":8},{"key":"skins","weight":2}]}"#, start);
        p.line(r#"@@{"event":"step","key":"map:qq1","status":"start","label":"qq1"}"#, start);
        p.line(r#"@@{"event":"step","key":"skins","status":"start","label":"Class looks"}"#, start);
        p.line(r#"@@{"event":"step","key":"skins","label":"Class looks","status":"running","progress":0.5}"#, start);
        assert_eq!(p.label, "Class looks (50%)");
        p.line(r#"@@{"event":"step","key":"skins","status":"done"}"#, start);
        assert_eq!(p.label, "qq1", "the map still running is named again");
        p.line(r#"@@{"event":"step","key":"map:qq1","status":"done"}"#, start);
        assert_eq!(p.label, "qq1", "nothing running keeps the last name");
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
                {"id": "swbf2/qq1:cw:con", "map": "qq1", "era": "cw", "mode": "con", "script": "qq1c_con", "singleplayer": false, "online": true,
                 "mapColor": {"instant": {"modLevel": true, "rgb": [255, 0, null]}},
                 "mapNameKey": "mapname.name.qry", "modeDescription": "Défendre la carrière",
                 "mapName": "Quarry", "modeName": "Conquest", "eraName": "Clone Wars", "plays": true},
                {"id": "swbf2/qq1:gcw:con", "map": "qq1", "era": "gcw", "mode": "con", "script": "qq1g_con", "plays": false},
                {"id": "swbf2/zz1:cw:con", "map": "qq1", "era": "cw", "mode": "con", "script": "odd", "plays": true}
            ]
        });
        fs::write(dir.join(RECEIPT), serde_json::to_vec(&receipt).unwrap()).unwrap();
        let (complete, missions, problems, nothing) = read_receipt(&dir).unwrap();
        assert!(complete && !nothing);
        assert_eq!(missions.len(), 1, "only playable missions whose id matches their fields");
        assert!(missions[0].online && !missions[0].singleplayer);
        assert_eq!((missions[0].map_name.as_str(), missions[0].mode_name.as_str()), ("Quarry", "Conquest"));
        assert_eq!(missions[0].map_name_key.as_deref(), Some("mapname.name.qry"));
        assert_eq!(missions[0].mode_description.as_deref(), Some("Défendre la carrière"));
        assert_eq!(missions[0].map_color.unwrap().instant, Some(bfe_content::mods::MapListColor {
            mod_level: true, rgb: [Some(255), Some(0), None],
        }));
        assert_eq!(problems.len(), 1);
        let mut checks = Vec::new();
        let (hash, bytes) = prepared_digest(&dir, &CancelToken::new(), &mut |done, total| checks.push((done, total))).unwrap();
        assert_eq!(checks, [(0, 1), (1, 1)]);
        fs::write(dir.join(RECEIPT), b"{\"complete\":true,\"game\":\"elsewhere\"}").unwrap();
        assert_eq!(prepared_digest(&dir, &CancelToken::new(), &mut |_, _| {}).unwrap(), (hash.clone(), bytes), "the record is not part of the content");
        assert_eq!(bytes, 2.0);
        fs::write(dir.join(bfe_content::mods::MOD_PLAY_FILE), b"{}").unwrap();
        assert_eq!(prepared_digest(&dir, &CancelToken::new(), &mut |_, _| {}).unwrap(), (hash.clone(), bytes), "how it plays online is not part of it");
        fs::write(dir.join("maps/qq1/map.json"), b"{ }").unwrap();
        assert_ne!(prepared_digest(&dir, &CancelToken::new(), &mut |_, _| {}).unwrap().0, hash);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_installed_files_hash_alike_however_they_were_laid_down() {
        let base = std::env::temp_dir().join(format!("bfe-mod-source-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        let (one, two) = (base.join("one"), base.join("two"));
        for (root, first) in [(&one, "data/_lvl_pc/side/aaa.lvl"), (&two, "data/_lvl_pc/maps/qq1.lvl")] {
            fs::create_dir_all(root.join("data/_lvl_pc/side")).unwrap();
            fs::create_dir_all(root.join("data/_lvl_pc/maps")).unwrap();
            fs::write(root.join(first), b"first").unwrap();
        }
        fs::write(one.join("data/_lvl_pc/maps/qq1.lvl"), b"first").unwrap();
        fs::write(two.join("data/_lvl_pc/side/aaa.lvl"), b"first").unwrap();
        let mut checks = Vec::new();
        let hash = source_digest_with_progress(&one, &[], &[], &CancelToken::new(), |done, total| checks.push((done, total))).unwrap();
        assert_eq!(checks.first(), Some(&(0, 2)));
        assert_eq!(checks.last(), Some(&(2, 2)));
        assert_eq!(hash, source_digest(&two, &[], &[]).unwrap(), "written in another order");
        fs::write(two.join("data/_lvl_pc/side/aaa.lvl"), b"other").unwrap();
        assert_ne!(source_digest(&one, &[], &[]).unwrap(), source_digest(&two, &[], &[]).unwrap());

        // The same add-on from an archive with a wrapping folder and from a folder of other
        // letter case, beside a readme the game never reads.
        let (zip, folder) = (base.join("zip"), base.join("folder"));
        fs::create_dir_all(zip.join("Pack 1.2/addon/QQX/data/_LVL_PC")).unwrap();
        fs::write(zip.join("Pack 1.2/addon/QQX/addme.script"), b"addme").unwrap();
        fs::write(zip.join("Pack 1.2/addon/QQX/data/_LVL_PC/QQX.lvl"), b"map").unwrap();
        fs::write(zip.join("Pack 1.2/readme.txt"), b"thanks").unwrap();
        fs::create_dir_all(folder.join("addon/qqx/data/_lvl_pc")).unwrap();
        fs::write(folder.join("addon/qqx/addme.script"), b"addme").unwrap();
        fs::write(folder.join("addon/qqx/data/_lvl_pc/qqx.lvl"), b"map").unwrap();
        let from_zip = source_digest(&zip, &["Pack 1.2/addon/QQX".into()], &["Pack 1.2/addon/QQX/data/_LVL_PC".into()]).unwrap();
        let from_folder = source_digest(&folder, &["addon/qqx".into()], &["addon/qqx/data/_lvl_pc".into()]).unwrap();
        assert_eq!(from_zip, from_folder, "the same mod however it came");
        // The add-on folder itself added (its folder is the mod's source), with a picture of it.
        let added = base.join("added");
        fs::create_dir_all(added.join("data/_lvl_pc")).unwrap();
        fs::write(added.join("addme.script"), b"addme").unwrap();
        fs::write(added.join("data/_lvl_pc/qqx.lvl"), b"map").unwrap();
        fs::write(added.join("preview.jpg"), b"picture").unwrap();
        assert_eq!(source_digest(&added, &[".".into()], &["data/_lvl_pc".into()]).unwrap(), from_zip, "the add-on folder added");

        // Two data folders of another spelling, and a bare one beside its read-me.
        let (upper, lower) = (base.join("upper"), base.join("lower"));
        for (root, names) in [(&upper, ["A_Part", "B_Part"]), (&lower, ["a_part", "B_Part"])] {
            for (name, bytes) in names.iter().zip([b"first" as &[u8], b"second"]) {
                fs::create_dir_all(root.join(name).join("side")).unwrap();
                fs::write(root.join(name).join("side/aaa.lvl"), bytes).unwrap();
            }
        }
        let parts = |root: &Path, names: [&str; 2]| source_digest(root, &[], &names.map(String::from)).unwrap();
        assert_eq!(parts(&upper, ["B_Part", "A_Part"]), parts(&lower, ["a_part", "B_Part"]), "data folders in the order of their names");
        let bare = base.join("bare");
        fs::create_dir_all(bare.join("side")).unwrap();
        fs::write(bare.join("side/aaa.lvl"), b"first").unwrap();
        fs::write(bare.join("readme.txt"), b"thanks").unwrap();
        let wrapped = base.join("wrapped");
        fs::create_dir_all(wrapped.join("Pack/data/_lvl_pc/side")).unwrap();
        fs::write(wrapped.join("Pack/data/_lvl_pc/side/aaa.lvl"), b"first").unwrap();
        assert_eq!(source_digest(&bare, &[], &[".".into()]).unwrap(), source_digest(&wrapped, &[], &["Pack/data/_lvl_pc".into()]).unwrap());

        // Its options file counts, wherever it is kept.
        fs::write(wrapped.join("Pack/bfe-mod-options.json"), b"{\"options\":[]}").unwrap();
        assert_ne!(source_digest(&bare, &[], &[".".into()]).unwrap(), source_digest(&wrapped, &[], &["Pack/data/_lvl_pc".into()]).unwrap());

        let settings_hash = || source_digest(&bare, &[], &[".".into()]).unwrap();
        for rel in ["side/Skinchanger/501st.txt", "Look.spfx", "data/shaderpatch/fx/look.spfx"] {
            let before = settings_hash();
            let file = bare.join(rel);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, b"setting").unwrap();
            assert_ne!(before, settings_hash(), "{rel} changes what plays");
        }

        fs::write(folder.join("addon/qqx/data/_lvl_pc/qqx.lvl"), b"another map").unwrap();
        let changed = source_digest(&folder, &["addon/qqx".into()], &["addon/qqx/data/_lvl_pc".into()]).unwrap();
        assert_ne!(from_zip, changed, "other files");
        let _ = fs::remove_dir_all(&base);
    }
}
