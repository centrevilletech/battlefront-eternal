//! Puts the menu music back into a prepared Battlefront (2004) library whose menu file
//! (`common/shell/shell.json`) lost it. A preparation before Preview 508 could mark the maps
//! ready from a copy of that file read before the music was listed. The sounds and their
//! authored records (`audio/shell/`) stayed, so the lists are made from them again: no game
//! copy, no preparation step, and nothing else in the file changes.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use bfe_content::zero_hash::fnv1a_hex;
use serde::Serialize;
use serde_json::Value;

use crate::reprepare::{atomic_replace_bytes, patch_top_level_value};

const MENU_FILE: &str = "common/shell/shell.json";
const SOUNDS: &str = "audio/shell";
/// As `tools/zero_shell.py` names them.
const STREAM: &str = "shell_music";
const SOUNDTRACK: &str = "shell_soundtrack";
const PROPERTIES: [&str; 6] = [
    SOUNDTRACK, "shell_galacticconquest", "shell_droidinvasion", "shell_clonewars", "shell_imperialmarch", "shell_clash",
];
const WHOOSHES: u32 = 10;

/// A row of the menu file's `music`, its fields in the order the tools write them.
#[derive(Debug, PartialEq, Serialize)]
struct Track {
    name: String,
    file: String,
    segment: String,
    properties: Vec<&'static str>,
    duration: f64,
}

fn there(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// The length in seconds of an Ogg Opus file: its last page's position less the samples its
/// header says to skip, at the 48 kHz every Opus stream counts in.
fn seconds(path: &Path) -> Option<f64> {
    let mut file = fs::File::open(path).ok()?;
    let mut head = Vec::new();
    file.by_ref().take(256).read_to_end(&mut head).ok()?;
    let opus = head.windows(8).position(|bytes| bytes == b"OpusHead")?;
    let skip = u32::from(u16::from_le_bytes(head.get(opus + 10..opus + 12)?.try_into().ok()?));
    // A page holds at most 65,307 bytes.
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(65_536))).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    let page = tail.windows(4).rposition(|bytes| bytes == b"OggS")?;
    // The position's low half counts a day.
    let end = u32::from_le_bytes(tail.get(page + 6..page + 10)?.try_into().ok()?);
    Some((f64::from(end.checked_sub(skip)?) / 48.0).round() / 1000.0)
}

/// The tracks the library's own sound records play, in the order the tools list them: the
/// soundtrack's, then the rest. Only those whose file is there.
fn tracks(library: &Path, record: &Value) -> Vec<Track> {
    let hex = |name: &str| format!("0x{}", fnv1a_hex(name));
    let stream = hex(STREAM);
    let mut played: Vec<(String, Vec<&'static str>)> = Vec::new();
    let objects = record["objects"].as_array().map_or(&[][..], Vec::as_slice);
    let music = |object: &&Value| object["type"] == "SoundStreamProperties" && object["Stream"] == stream.as_str();
    // The soundtrack's order first, whatever the records' own.
    let soundtrack = hex(SOUNDTRACK);
    let (first, rest): (Vec<_>, Vec<_>) = objects.iter().filter(music).partition(|object| object["Name"] == soundtrack.as_str());
    for object in first.into_iter().chain(rest) {
        let Some(property) = PROPERTIES.into_iter().find(|name| object["Name"] == hex(name).as_str()) else { continue };
        for segment in object["SegmentList"].as_array().into_iter().flatten().filter_map(|row| row[0].as_str()) {
            match played.iter_mut().find(|(known, _)| known == segment) {
                Some((_, properties)) => properties.push(property),
                None => played.push((segment.to_string(), vec![property])),
            }
        }
    }
    let mut out: Vec<Track> = Vec::new();
    for (at, (segment, properties)) in played.into_iter().enumerate() {
        let name = properties.iter().rev().find(|name| **name != SOUNDTRACK)
            .map_or_else(|| format!("{SOUNDTRACK}_{}", at + 1), |name| (*name).to_string());
        let url = |file: &str| format!("/{SOUNDS}/{file}.opus");
        let mut file = url(&name);
        if out.iter().any(|track| track.file == file) {
            file = url(&format!("{name}_{segment}"));
        }
        if let Some(duration) = seconds(&library.join(&file[1..])) {
            out.push(Track { name, file, segment, properties, duration });
        }
    }
    out
}

/// `rows` as the tools indent a field of the menu file.
fn field(rows: &impl Serialize) -> Result<String, String> {
    let mut text = Vec::new();
    let mut to = serde_json::Serializer::with_formatter(&mut text, serde_json::ser::PrettyFormatter::with_indent(b" "));
    rows.serialize(&mut to).map_err(|e| e.to_string())?;
    String::from_utf8(text).map(|text| text.replace('\n', "\n ")).map_err(|e| e.to_string())
}

/// Lists the menu music and the transition sounds of the library `content_root` again when its
/// menu file lists none and their files are there. Says whether it changed the file. A list
/// that names anything is left as it is, and so is the whole file while a preparation writes
/// the library (the next start looks again). The file is replaced whole, so a stop leaves the
/// old one or the finished one.
pub fn restore_menu_music(content_root: &Path) -> Result<bool, String> {
    let path = content_root.join(MENU_FILE);
    let empty = |menu: &Value, key: &str| menu[key].as_array().map_or(menu[key].is_null(), Vec::is_empty);
    let read = || -> Option<(Vec<u8>, Value)> {
        let raw = fs::read(&path).ok()?;
        let menu: Value = serde_json::from_slice(&raw).ok()?;
        (menu.is_object() && (empty(&menu, "music") || empty(&menu, "whooshes"))).then_some((raw, menu))
    };
    if read().is_none() || !content_root.join(SOUNDS).is_dir() {
        return Ok(false);
    }
    let lock = fs::OpenOptions::new().read(true).append(true).create(true).open(content_root.join(".prepare.lock"))
        .map_err(|e| format!("could not open the library to write: {e}"))?;
    if lock.try_lock().is_err() {
        return Ok(false);
    }
    // Again under the lock: a preparation may have just ended.
    let Some((mut raw, menu)) = read() else { return Ok(false) };
    let before = raw.clone();
    if empty(&menu, "music") {
        let record: Value = fs::read(content_root.join(SOUNDS).join("sound.json")).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let tracks = tracks(content_root, &record);
        if !tracks.is_empty() {
            raw = patch_top_level_value(&raw, "music", &field(&tracks)?).ok_or("the menu file has an unknown form")?;
        }
    }
    if empty(&menu, "whooshes") {
        let sounds: Vec<String> = (1..=WHOOSHES).map(|n| format!("/{SOUNDS}/shell_transition{n}.flac"))
            .filter(|file| there(&content_root.join(&file[1..]))).collect();
        if !sounds.is_empty() {
            raw = patch_top_level_value(&raw, "whooshes", &field(&sounds)?).ok_or("the menu file has an unknown form")?;
        }
    }
    if raw == before {
        return Ok(false);
    }
    // A start stopped mid-write left its temporary beside the menu file; it is never read.
    if let Ok(entries) = fs::read_dir(path.parent().unwrap_or(content_root)) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".shell.json.") && name.ends_with(".tmp") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    atomic_replace_bytes(&path, &raw)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn opus(samples: u32) -> Vec<u8> {
        let mut file = b"OggS".to_vec();
        file.resize(28, 0);
        file.extend_from_slice(b"OpusHead\x01\x02");
        file.extend_from_slice(&312u16.to_le_bytes());
        file.resize(200, 0);
        file.extend_from_slice(b"OggS\0\x04");
        file.extend_from_slice(&(samples + 312).to_le_bytes());
        file.resize(260, 0);
        file
    }

    fn hex(name: &str) -> String {
        format!("0x{}", fnv1a_hex(name))
    }

    fn library(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("bfe-menu-music-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("common/shell")).unwrap();
        fs::create_dir_all(root.join(SOUNDS)).unwrap();
        let plays = |name: &str, segments: &[&str]| json!({"type": "SoundStreamProperties", "Name": hex(name), "Stream": hex(STREAM),
            "SegmentList": segments.iter().map(|s| json!([s, 0.5])).collect::<Vec<_>>()});
        let record = json!({"objects": [
            plays("shell_droidinvasion", &["0x0000000c"]),
            plays(SOUNDTRACK, &["0x0000000a", "0x0000000b"]),
            plays("shell_clash", &["0x0000000b"]),
            {"type": "SoundStreamProperties", "Name": hex("shell_clash"), "Stream": hex("shell_vo"), "SegmentList": [["0x0000000d", 1.0]]},
        ]});
        fs::write(root.join(SOUNDS).join("sound.json"), record.to_string()).unwrap();
        for (file, samples) in [("shell_soundtrack_1", 48_000), ("shell_clash", 72_024), ("shell_droidinvasion", 96_000)] {
            fs::write(root.join(SOUNDS).join(format!("{file}.opus")), opus(samples)).unwrap();
        }
        for n in [1, 2, 10] {
            fs::write(root.join(SOUNDS).join(format!("shell_transition{n}.flac")), b"flac").unwrap();
        }
        root
    }

    const LOST: &str = "{\n \"movies\": {\n  \"b\": 1.50,\n  \"a\": 2\n },\n \"maps\": [\n  {\n   \"id\": \"an add-on's\"\n  }\n ],\n \"music\": [],\n \"whooshes\": [],\n \"load\": {}\n}\n";

    #[test]
    fn lost_menu_music_comes_back_from_the_librarys_own_sounds_once() {
        let root = library("lost");
        let path = root.join(MENU_FILE);
        fs::write(&path, LOST).unwrap();
        assert_eq!(restore_menu_music(&root), Ok(true));
        let text = fs::read_to_string(&path).unwrap();
        let menu: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(menu["music"], json!([
            {"name": "shell_soundtrack_1", "file": "/audio/shell/shell_soundtrack_1.opus", "segment": "0x0000000a", "properties": ["shell_soundtrack"], "duration": 1.0},
            {"name": "shell_clash", "file": "/audio/shell/shell_clash.opus", "segment": "0x0000000b", "properties": ["shell_soundtrack", "shell_clash"], "duration": 1.501},
            {"name": "shell_droidinvasion", "file": "/audio/shell/shell_droidinvasion.opus", "segment": "0x0000000c", "properties": ["shell_droidinvasion"], "duration": 2.0},
        ]));
        assert_eq!(menu["whooshes"], json!(["/audio/shell/shell_transition1.flac", "/audio/shell/shell_transition2.flac", "/audio/shell/shell_transition10.flac"]));
        let (head, tail) = LOST.split_once("[],\n \"whooshes\": []").unwrap();
        assert!(text.starts_with(head) && text.ends_with(tail), "the rest of the file is as it was: {text}");
        assert!(text.contains("\"music\": [\n  {\n   \"name\": \"shell_soundtrack_1\",\n   \"file\""), "{text}");
        assert_eq!(restore_menu_music(&root), Ok(false), "once");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(fs::read_dir(root.join("common/shell")).unwrap().count(), 1, "nothing left beside it");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_good_menu_file_and_one_being_prepared_are_left_alone() {
        let root = library("good");
        let path = root.join(MENU_FILE);
        let good = LOST.replace("\"music\": []", "\"music\": [\"own.opus\"]").replace("\"whooshes\": []", "\"whooshes\": [\"own.flac\"]");
        fs::write(&path, &good).unwrap();
        assert_eq!(restore_menu_music(&root), Ok(false));
        assert!(!root.join(".prepare.lock").exists(), "a good library is only read");
        assert_eq!(fs::read_to_string(&path).unwrap(), good);
        // One list lost: the other stays the library's.
        let half = LOST.replace("\"music\": []", "\"music\": [\"own.opus\"]");
        fs::write(&path, &half).unwrap();
        assert_eq!(restore_menu_music(&root), Ok(true));
        let menu: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!((&menu["music"], menu["whooshes"].as_array().unwrap().len()), (&json!(["own.opus"]), 3));
        // While a preparation holds the library nothing is written; after it, it is.
        fs::write(&path, LOST).unwrap();
        let lock = fs::File::open(root.join(".prepare.lock")).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(restore_menu_music(&root), Ok(false));
        assert_eq!(fs::read_to_string(&path).unwrap(), LOST);
        drop(lock);
        assert_eq!(restore_menu_music(&root), Ok(true));
        // Without the sounds there is nothing to list.
        fs::write(&path, LOST).unwrap();
        fs::remove_dir_all(root.join(SOUNDS)).unwrap();
        assert_eq!(restore_menu_music(&root), Ok(false));
        assert_eq!(fs::read_to_string(&path).unwrap(), LOST);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn an_unwritable_library_keeps_its_menu_file_and_gains_no_temporary() {
        use std::os::unix::fs::PermissionsExt;
        let root = library("readonly");
        let path = root.join(MENU_FILE);
        fs::write(&path, LOST).unwrap();
        let dir = path.parent().unwrap().to_path_buf();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let said = restore_menu_music(&root);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(said.is_err(), "{said:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), LOST, "the menu file is as it was");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary is left");
        // A temporary a stopped start left goes with the repair that finishes.
        fs::write(dir.join(".shell.json.123.1.tmp"), b"part").unwrap();
        assert_eq!(restore_menu_music(&root), Ok(true));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(root);
    }

    /// On a copy of a prepared library's menu file and its sounds: `BFE_LOST_MENU` is the library
    /// that lost its music, `BFE_GOOD_MENU` the menu file of one that did not.
    #[test]
    #[ignore = "needs prepared game content"]
    fn a_real_library_gets_the_rows_its_preparation_writes() {
        let (lost, good) = (std::env::var("BFE_LOST_MENU").unwrap(), std::env::var("BFE_GOOD_MENU").unwrap());
        assert_eq!(restore_menu_music(Path::new(&lost)), Ok(true));
        let made = fs::read(Path::new(&lost).join(MENU_FILE)).unwrap();
        assert!(made == fs::read(good).unwrap(), "byte for byte the file a sound preparation writes");
        assert_eq!(restore_menu_music(Path::new(&lost)), Ok(false));
    }
}
