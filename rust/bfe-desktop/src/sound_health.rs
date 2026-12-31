//! The preparation tools' record of the sound files they verified, one per prepared folder
//! (`tools/zero_sound_health.py`): each file's size and time with its verdict, so a file that is as
//! it was is not read again. The record is in the player's cache folder under a name made from the
//! prepared folder's path. A rebuild is prepared beside the library and moved into place, which
//! gives it another path: its record has to follow, or the next start reads every stream again and
//! goes by what the replaced library had left to try again.
//!
//! Before the swap the staged folder is given a note naming its record ([`offer`]). The note is in
//! `.locks`, which moves with the folder, so from the moment the new library is in its place it says
//! whose record is its own, wherever the program stops. [`accept`] then moves the record and removes
//! the note. While the note is there the tools read the record it names and never the one of the
//! library that was replaced, and they finish the move themselves (`zero_sound_health.settle`).
//!
//! Moving the record vouches for nothing by itself. Every verdict in it holds only while the file
//! has the size and time it was verified at, which a rename keeps and a change does not, and what
//! is to be tried again later stays in it.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{archive::hex_encode, busy};

/// The note, in a prepared folder.
const HANDOFF: &str = ".locks/sound-record.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Handoff {
    /// The name (without its ending) of the record made for this folder where it was prepared.
    pub record: String,
    /// Whether there was a record. When not, there can still be what encoders left for the next
    /// verification, and the record under the folder's own name is the replaced library's.
    pub saved: bool,
}

/// The folder of the records: the one `zero_sound_health.record_path` uses.
pub(crate) fn records_dir() -> Option<PathBuf> {
    let named = |key: &str| std::env::var_os(key).filter(|value| !value.is_empty()).map(PathBuf::from);
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let cache = named("XDG_CACHE_HOME").or_else(|| named("LOCALAPPDATA")).or_else(|| Some(named(home)?.join(".cache")))?;
    Some(cache.join("battlefront-eternal").join("sound"))
}

/// The name (without its ending) of the record of the prepared folder `root`, which must exist.
pub(crate) fn key(root: &Path) -> Option<String> {
    let resolved = fs::canonicalize(root).ok()?;
    #[cfg(unix)]
    let path = std::os::unix::ffi::OsStrExt::as_bytes(resolved.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let path = windows_spelling(resolved.to_str()?).into_bytes();
    Some(hex_encode(&Sha256::digest(path)))
}

/// A resolved Windows path as the tools spell it for the record's name (`zero_sound_health.spelling`):
/// without the long form's prefix, and of its letters only A to Z lowered. How other letters are
/// lowered differs between Windows, Python and Rust, and a resolved path has them as they are on the
/// disk.
#[cfg(any(not(unix), test))]
fn windows_spelling(resolved: &str) -> String {
    let plain = match resolved.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => resolved.strip_prefix(r"\\?\").unwrap_or(resolved).to_string(),
    };
    plain.replace('/', "\\").to_ascii_lowercase()
}

fn record_file(records: &Path, key: &str) -> PathBuf {
    records.join(format!("{key}.json"))
}

/// What encoders left beside the record named `key` for the next verification
/// (`<key>.<id>.fresh.json`): each file with the part of its name after the key.
fn fresh(records: &Path, key: &str) -> Vec<(String, PathBuf)> {
    fs::read_dir(records)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let rest = entry.file_name().to_str()?.strip_prefix(key)?.to_string();
            (rest.starts_with('.') && rest.ends_with(".fresh.json")).then(|| (rest, entry.path()))
        })
        .collect()
}

/// The note in the prepared folder `root`, when it reads as one.
pub(crate) fn offered(root: &Path) -> Option<Handoff> {
    let note: Handoff = serde_json::from_slice(&fs::read(root.join(HANDOFF)).ok()?).ok()?;
    let name = note.record.len() == 64 && note.record.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    name.then_some(note)
}

fn write_note(root: &Path, note: &Handoff) -> io::Result<()> {
    let path = root.join(HANDOFF);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let part = path.with_extension("part");
    let mut file = fs::File::create(&part)?;
    file.write_all(&serde_json::to_vec(note).map_err(io::Error::other)?)?;
    file.sync_all()?;
    drop(file);
    busy::rename(&part, &path)
}

/// Before the swap: notes in the staged folder `root` which record in `records` is its own. None
/// when that cannot be told. A note that cannot be written costs what an interruption would leave.
pub(crate) fn offer(records: &Path, root: &Path) -> Option<Handoff> {
    let record = key(root)?;
    let note = Handoff { saved: record_file(records, &record).is_file(), record };
    if let Err(error) = write_note(root, &note) {
        eprintln!("game content: could not note the rebuilt library's sound record ({error})");
    }
    Some(note)
}

/// After the swap: gives the folder `root` the record `note` names. The one it has is of the library
/// that is gone and goes. When the record cannot be moved now, the note stays (or is written) for
/// the tools; never an error, for the library is in its place and at worst its sound is read again.
pub(crate) fn accept(records: &Path, root: &Path, note: &Handoff) {
    let Some(own) = key(root).filter(|own| *own != note.record) else { return };
    let (staged, live) = (record_file(records, &note.record), record_file(records, &own));
    let left = fresh(records, &note.record);
    if note.saved && left.is_empty() && !staged.is_file() {
        // Moved before, by the tools or by a start that stopped here.
        return remove(&root.join(HANDOFF));
    }
    let moved = if staged.is_file() {
        busy::rename(&staged, &live)
    } else if !note.saved && live.symlink_metadata().is_ok() {
        // An empty record, not none: the tools would look for one under an earlier spelling.
        busy::retry(|| fs::write(&live, "{}"))
    } else {
        Ok(())
    };
    if let Err(error) = moved {
        eprintln!("game content: the rebuilt library's sound record could not be moved yet ({error})");
        if offered(root).as_ref() != Some(note) && write_note(root, note).is_err() {
            // Nothing can say that the record is the old library's: neither is left.
            forget(records, &own);
            forget(records, &note.record);
        }
        return;
    }
    fresh(records, &own).iter().for_each(|(_, path)| remove(path));
    for (rest, path) in left {
        if busy::rename(&path, &records.join(format!("{own}{rest}"))).is_err() {
            remove(&path);
        }
    }
    remove(&root.join(HANDOFF));
}

/// Removes the record named `key` and what is beside it: its folder is gone.
pub(crate) fn forget(records: &Path, key: &str) {
    remove(&record_file(records, key));
    fresh(records, key).iter().for_each(|(_, path)| remove(path));
}

fn remove(path: &Path) {
    if let Err(error) = busy::remove_file(path) {
        if error.kind() != io::ErrorKind::NotFound {
            eprintln!("game content: could not remove {} ({error})", path.display());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What the tools themselves find for the prepared folder `root`: the name of its record, the
    /// record they load, and the streams remembered for its next verification.
    pub(crate) fn tools_find(records: &Path, root: &Path) -> (String, serde_json::Value, Vec<String>) {
        let script = "import json, pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                      root = pathlib.Path(sys.argv[2])\n\
                      print(json.dumps([h.record_path(root).stem, h.load(root), sorted(h.remembered_encodes(root)[0])]))";
        let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", script])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools"))
            .arg(root)
            .env("XDG_CACHE_HOME", records.parent().unwrap().parent().unwrap())
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// The records' folder as the tools have it in the cache folder `cache`.
    pub(crate) fn records_in(cache: &Path) -> PathBuf {
        let records = cache.join("battlefront-eternal").join("sound");
        fs::create_dir_all(&records).unwrap();
        records
    }

    fn named(records: &Path) -> Vec<(String, String)> {
        let mut out: Vec<_> = fs::read_dir(records)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file())
            .map(|e| (e.file_name().into_string().unwrap(), fs::read_to_string(e.path()).unwrap()))
            .collect();
        out.sort();
        out
    }

    /// The same paths and spellings as in tests/test_enhanced_streams.py.
    #[test]
    fn a_record_s_name_is_the_one_the_tools_give_it() {
        let name = |path: &str| hex_encode(&Sha256::digest(path.as_bytes()));
        for (path, spelled) in [
            (r"F:\Games\Battlefront Eternal\game-data\swbf2\.content", r"f:\games\battlefront eternal\game-data\swbf2\.content"),
            ("F:/GAMES/Battlefront Eternal", r"f:\games\battlefront eternal"),
            (r"\\?\F:\Games", r"f:\games"),
            (r"\\Server\Share\Games", r"\\server\share\games"),
            (r"\\?\UNC\Server\Share\Games", r"\\server\share\games"),
            ("C:\\Stra\u{1e9e}e \u{212a} \u{c4}\u{3a3}\u{130}", "c:\\stra\u{1e9e}e \u{212a} \u{c4}\u{3a3}\u{130}"),
        ] {
            assert_eq!(windows_spelling(path), spelled, "{path}");
        }
        // Of an ordinary path, the name every earlier version gave it.
        let ordinary = windows_spelling(r"\\?\F:\Games\Battlefront Eternal\game-data\swbf2\.content");
        assert_eq!(name(&ordinary), "f540d42fca81af1352ba070c3363b1a98a513140e1380877bfb895704156faa0");
        assert_eq!(name("/home/player/Battlefront Eternal/game-data"), "8c8f9b40722b31362de191937382073a0ab2f4c205ba4fe61af2ab1507b4f53d");
    }

    /// The tools themselves, asked about real folders, in the spellings a path can have.
    #[test]
    fn the_tools_name_the_record_of_a_real_folder_the_same() {
        let tmp = tempfile::tempdir().unwrap();
        let records = records_in(&tmp.path().join("cache"));
        for folder in ["Game Data", "Stra\u{1e9e}e \u{212a} \u{c4}\u{3a3}\u{130}"] {
            let root = tmp.path().join(folder).join("swbf2").join(".content");
            fs::create_dir_all(&root).unwrap();
            let own = key(&root).unwrap();
            let mut spellings = vec![root.clone(), root.join(""), fs::canonicalize(&root).unwrap()];
            if cfg!(windows) {
                let text = root.to_str().unwrap();
                spellings.push(PathBuf::from(text.replace('\\', "/")));
                spellings.push(PathBuf::from(text.replace("swbf2", "SWBF2")));
                spellings.push(PathBuf::from(format!("{}{}", text[..1].to_ascii_lowercase(), &text[1..])));
            }
            for spelling in spellings {
                assert_eq!(key(&spelling).as_ref(), Some(&own), "{}", spelling.display());
                assert_eq!(tools_find(&records, &spelling).0, own, "{}", spelling.display());
            }
        }
    }

    /// A staged folder and the library's place, with the records' folder.
    struct Swap {
        _tmp: tempfile::TempDir,
        records: PathBuf,
        live: PathBuf,
        to: String,
    }

    impl Swap {
        /// `staged` and `replaced`: the texts of the records, and whether encoders left something.
        /// The rebuilt folder is in the library's place, its record not yet handed over.
        fn new(staged: (Option<&str>, bool), replaced: (Option<&str>, bool)) -> (Self, Handoff) {
            let tmp = tempfile::tempdir().unwrap();
            let records = records_in(&tmp.path().join("cache"));
            let (stage, live) = (tmp.path().join("stage"), tmp.path().join("live"));
            let mut keys = Vec::new();
            for (root, (record, left)) in [(&stage, staged), (&live, replaced)] {
                fs::create_dir_all(root).unwrap();
                let key = key(root).unwrap();
                if let Some(record) = record {
                    fs::write(record_file(&records, &key), record).unwrap();
                }
                if left {
                    let name = root.file_name().unwrap().to_str().unwrap();
                    fs::write(records.join(format!("{key}.{name}.fresh.json")), format!(r#"{{"version":2,"streams":{{"{name}":[1,2]}}}}"#)).unwrap();
                }
                keys.push(key);
            }
            let note = offer(&records, &stage).unwrap();
            assert_eq!(offered(&stage).as_ref(), Some(&note));
            fs::remove_dir_all(&live).unwrap();
            fs::rename(&stage, &live).unwrap();
            let to = keys.pop().unwrap();
            (Swap { _tmp: tmp, records, live, to }, note)
        }

        fn finds(&self) -> (serde_json::Value, Vec<String>) {
            let (name, record, fresh) = tools_find(&self.records, &self.live);
            assert_eq!(name, self.to);
            (record, fresh)
        }
    }

    const STAGED: &str = r#"{"version":2,"streams":{"a":[1,2,"ok"]},"retryEnhanced":{"after":5,"free":6,"reason":"new"}}"#;
    const REPLACED: &str = r#"{"version":2,"streams":{"b":[3,4,"damaged"]},"retryEnhanced":{"after":7,"free":8,"reason":"old"}}"#;

    fn parsed(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    /// Every way the two folders can have a record and what encoders left. The tools find the same
    /// before the move (the program stopped between the swap and it) and after: only the staged
    /// folder's, and nothing the replaced library had left to try again.
    #[test]
    fn a_library_has_its_own_record_from_the_moment_it_is_in_its_place() {
        let blank = serde_json::json!({"version": 2});
        for record in [Some(STAGED), None] {
            for left in [true, false] {
                for replaced in [(Some(REPLACED), true), (Some(REPLACED), false), (None, false)] {
                    let case = format!("record {}, left {left}, replaced {replaced:?}", record.is_some());
                    let (swap, note) = Swap::new((record, left), replaced);
                    let expected = record.map_or(blank.clone(), parsed);
                    let fresh = |found: Vec<String>| found.contains(&"stage".to_string());
                    let (found, streams) = swap.finds();
                    assert_eq!((found, fresh(streams)), (expected.clone(), left), "stopped before the move: {case}");
                    accept(&swap.records, &swap.live, &note);
                    let (found, streams) = swap.finds();
                    assert_eq!((found, streams), (expected, if left { vec!["stage".to_string()] } else { vec![] }), "{case}");
                    assert_eq!(offered(&swap.live), None, "{case}");
                    assert!(named(&swap.records).iter().all(|(name, _)| name.starts_with(&swap.to)), "{case}");
                    // Once more changes nothing.
                    let before = named(&swap.records);
                    accept(&swap.records, &swap.live, &Handoff { saved: true, ..note });
                    assert_eq!(named(&swap.records), before, "{case}");
                }
            }
        }
    }

    /// The record's new name is taken by something that cannot be replaced.
    #[test]
    fn a_record_that_cannot_be_moved_is_still_the_one_the_tools_read() {
        for record in [Some(STAGED), None] {
            let (swap, note) = Swap::new((record, true), (Some(REPLACED), false));
            let live = record_file(&swap.records, &swap.to);
            fs::remove_file(&live).unwrap();
            fs::create_dir_all(live.join("held")).unwrap();
            let expected = (record.map_or(serde_json::json!({"version": 2}), parsed), vec!["stage".to_string()]);
            accept(&swap.records, &swap.live, &note);
            assert_eq!(offered(&swap.live).as_ref(), Some(&note), "left for the tools");
            assert_eq!(swap.finds(), expected);
            // The note was lost on the way: it is written again.
            fs::remove_file(swap.live.join(HANDOFF)).unwrap();
            accept(&swap.records, &swap.live, &note);
            assert_eq!(swap.finds(), expected);
            fs::remove_dir_all(&live).unwrap();
            accept(&swap.records, &swap.live, &note);
            assert_eq!(swap.finds(), expected);
            assert_eq!(offered(&swap.live), None);
        }
    }

    #[test]
    fn a_note_that_names_no_record_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".locks")).unwrap();
        let long = "a".repeat(64);
        for (text, good) in [
            (format!(r#"{{"record":"{long}","saved":true}}"#), true),
            (r#"{"record":"../../other","saved":true}"#.to_string(), false),
            (format!(r#"{{"record":"{}","saved":true}}"#, "A".repeat(64)), false),
            (format!(r#"{{"record":"{long}"}}"#), false),
            ("{".to_string(), false),
        ] {
            fs::write(tmp.path().join(HANDOFF), &text).unwrap();
            assert_eq!(offered(tmp.path()).is_some(), good, "{text}");
        }
    }

    #[test]
    fn forgetting_a_record_leaves_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["aa.json", "aa.1.fresh.json", "aab.json", "bb.json"] {
            fs::write(tmp.path().join(name), "x").unwrap();
        }
        forget(tmp.path(), "aa");
        forget(&tmp.path().join("absent"), "aa");
        assert_eq!(named(tmp.path()).into_iter().map(|(name, _)| name).collect::<Vec<_>>(), ["aab.json", "bb.json"]);
    }
}
