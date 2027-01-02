//! The preparation tools' record of the sound files they verified, one per prepared folder
//! (`tools/zero_sound_health.py`): each file's size and time with its verdict, so a file that is as
//! it was is not read again. The record is in the player's cache folder under a name made from the
//! prepared folder's path. A rebuild is prepared beside the library and moved into place, which
//! gives it another path: its record has to follow, or the next start reads every stream again and
//! goes by what the replaced library had left to try again.
//!
//! Before the swap the staged folder is given a note naming its record ([`offer`]). The note is with
//! the Enhanced sound the record is about, so the two move into place in one step, and from then on
//! the note says whose record is the library's own, wherever the program stops. [`accept`] then
//! checks the matching receipt stored locally for the destination. A copy cannot claim the
//! original folder's record. The new record is written in one step with the note's id in it
//! (`adopted`): that id is what tells it from the record of the library that was replaced. The tools
//! go by the same rule (`zero_sound_health.handoff`) and finish what is left here.
//!
//! What encoders left for the next verification stays beside the record they left it for, and the
//! note with it, until the tools have taken it in. So while there is a note, what is beside the
//! library's own record is the replaced library's.
//!
//! Moving the record vouches for nothing by itself. Every verdict in it holds only while the file
//! has the size and time it was verified at, which a rename keeps. What
//! is to be tried again later stays in it.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{archive::hex_encode, busy};

/// The note, in a prepared folder: with its Enhanced sound, or where there is none in the folder that
/// is moved before the rest of the sound (`reprepare::SWBF1_ENTRIES`).
const NOTES: [&str; 2] = [SOUND_NOTE, ".locks/.sound-record.json"];
pub(crate) const SOUND_NOTE: &str = "audio/enhanced/.sound-record.json";

/// Whether `path`, in a content archive, is [`SOUND_NOTE`] or in it, on any file system. The note names
/// a record of one computer: no archive is made with it, and one that has it is refused.
pub(crate) fn is_sound_note(path: &str) -> bool {
    path.to_uppercase().strip_prefix(&SOUND_NOTE.to_uppercase()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Handoff {
    /// The name (without its ending) of the record made for this folder where it was prepared.
    pub record: String,
    /// This move's own id, which no other has.
    pub id: String,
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
    key_of(&fs::canonicalize(root).ok()?)
}

fn key_of(resolved: &Path) -> Option<String> {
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
/// (`<key>.<id>.fresh.json`).
fn fresh(records: &Path, key: &str) -> Vec<PathBuf> {
    fs::read_dir(records)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_name().to_str().and_then(|name| name.strip_prefix(key)).is_some_and(|rest| rest.starts_with('.') && rest.ends_with(".fresh.json"))
        })
        .map(|entry| entry.path())
        .collect()
}

/// Only a missing file means no record. Leave damaged or temporarily unreadable records
/// in place so the tools can recover on the next verification.
fn read(path: &Path) -> io::Result<Map<String, Value>> {
    match busy::retry(|| fs::read(path)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

/// A unique sibling, so an interrupted writer cannot remove another writer's temporary file.
fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut file = tempfile::Builder::new().suffix(".part").tempfile_in(path.parent().unwrap())?;
    {
        let mut buffer = io::BufWriter::new(&mut file);
        serde_json::to_writer(&mut buffer, value)?;
        buffer.flush()?;
    }
    file.as_file().sync_all()?;
    let part = file.into_temp_path();
    busy::rename(&part, path)?;
    #[cfg(unix)]
    let _ = fs::File::open(path.parent().unwrap()).and_then(|dir| dir.sync_all());
    Ok(())
}

/// How long the swap waits for another writer. A save on a slow or busy drive can take many
/// seconds, and giving up here puts off a whole preparation.
const LOCK_WAIT: Duration = Duration::from_secs(if cfg!(test) { 10 } else { 30 });

#[cfg(test)]
thread_local! {
    static TEST_LOCK_WAIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_lock_wait<T>(wait: Duration, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<Duration>);
    impl Drop for Reset {
        fn drop(&mut self) { TEST_LOCK_WAIT.set(self.0); }
    }
    let _reset = Reset(TEST_LOCK_WAIT.replace(Some(wait)));
    f()
}

/// Serialized with the tools' save, across the swap and the whole handover. The lock is outside
/// the folders being renamed. A read-only cache cannot participate in a handover.
pub(crate) fn lock(records: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(records)?;
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).read(true).open(records.with_file_name("sound.lock"))?;
    #[cfg(test)]
    let wait = TEST_LOCK_WAIT.get().unwrap_or(LOCK_WAIT);
    #[cfg(not(test))]
    let wait = LOCK_WAIT;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(20)),
            Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::TimedOut.into()),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// A library can be copied with a pending note. Only the local receipt for this destination
/// authorizes use or cleanup of the staged record.
fn receipt(records: &Path, resolved: &Path, note: &Handoff) -> io::Result<PathBuf> {
    let own = key_of(resolved).ok_or(io::ErrorKind::InvalidInput)?;
    Ok(records.join(format!("{own}.{}.move", note.id)))
}

pub(crate) fn bind(records: &Path, destination: &Path, note: &Handoff) -> io::Result<PathBuf> {
    let path = receipt(records, destination, note)?;
    write(&path, note)?;
    Ok(path)
}

pub(crate) fn bound(records: &Path, root: &Path, note: &Handoff) -> bool {
    fs::canonicalize(root).and_then(|dir| receipt(records, &dir, note)).ok().and_then(|path| read_note(&path)).as_ref() == Some(note)
}

pub(crate) fn unbind(records: &Path, root: &Path, note: &Handoff) {
    if let Ok(path) = fs::canonicalize(root).and_then(|dir| receipt(records, &dir, note)) {
        remove(&path);
    }
}

/// The prepared root itself may be a link. Below it the note belongs only in ordinary
/// directories. Check every component, including Windows junctions, before using either name.
fn note_path(root: &Path, place: &str, create: bool) -> io::Result<PathBuf> {
    let mut dir = fs::canonicalize(root)?;
    let name = Path::new(place);
    for part in name.parent().unwrap() {
        dir.push(part);
        if create && fs::symlink_metadata(&dir).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            fs::create_dir(&dir)?;
        }
        let meta = fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || fs::canonicalize(&dir)? != dir {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Linked sound record folder"));
        }
    }
    let path = dir.join(name.file_name().unwrap());
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => Ok(path),
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(error) => Err(error),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid sound record note")),
    }
}

fn read_note(path: &Path) -> Option<Handoff> {
    let hash = |text: &str| text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let note: Handoff = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (hash(&note.record) && hash(&note.id)).then_some(note)
}

/// The note in the prepared folder `root`, when it reads as one.
pub(crate) fn offered(root: &Path) -> Option<Handoff> {
    NOTES.iter().find_map(|place| read_note(&note_path(root, place, false).ok()?))
}

fn write_note(root: &Path, note: &Handoff) -> io::Result<()> {
    let sound = fs::symlink_metadata(root.join("audio/enhanced")).is_ok();
    let path = note_path(root, NOTES[usize::from(!sound)], true)?;
    write(&path, note)
}

/// Before the swap: notes in the staged folder `root` which record is its own. None when it has none.
/// An error when the note cannot be written: the folder must not be moved into place without it.
pub(crate) fn offer(root: &Path) -> io::Result<Option<Handoff>> {
    static MOVES: AtomicU32 = AtomicU32::new(0);
    let Some(record) = key(root) else { return Ok(None) };
    let this = format!("{record} {:?} {} {}", SystemTime::now(), std::process::id(), MOVES.fetch_add(1, Ordering::Relaxed));
    let note = Handoff { record, id: hex_encode(&Sha256::digest(this)) };
    write_note(root, &note)?;
    Ok(Some(note))
}

/// After the swap: gives the folder `root` the record `note` names, or an empty one when none was
/// made for it. The one it has is of the library that is gone and goes. What cannot be done now is
/// left to the tools with the note; never an error, for the library is in its place and at worst its
/// sound is read again.
pub(crate) fn accept(records: &Path, root: &Path, note: &Handoff) {
    let Some(own) = key(root).filter(|own| *own != note.record) else { return };
    if offered(root).as_ref() != Some(note) || !bound(records, root, note) {
        return;
    }
    let (staged, live) = (record_file(records, &note.record), record_file(records, &own));
    let there_record = match read(&live) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("game content: the library's sound record could not be read yet ({error})");
            return;
        }
    };
    if there_record.get("adopted").and_then(Value::as_str) != Some(note.id.as_str()) {
        drop(there_record);
        // Written also when it is empty: without a record under the name used now, the tools would
        // look for one of the replaced library's under an earlier spelling of the name.
        let given = read(&staged).and_then(|mut record| {
            record.insert("adopted".into(), note.id.clone().into());
            write(&live, &record)
        });
        if let Err(error) = given {
            eprintln!("game content: the rebuilt library's sound record could not be moved yet ({error})");
            return;
        }
    }
    let replaced = fresh(records, &own);
    let gone = replaced.iter().chain([&staged]).filter(|path| !remove(path)).count() == 0;
    if gone && fresh(records, &note.record).is_empty() {
        for place in NOTES {
            if let Ok(path) = note_path(root, place, false) {
                if read_note(&path).as_ref() == Some(note) {
                    if remove(&path) {
                        unbind(records, root, note);
                    }
                    break;
                }
            }
        }
    }
}

/// Removes the record named `key` and what is beside it: its folder is gone.
pub(crate) fn forget(records: &Path, key: &str) {
    remove(&record_file(records, key));
    for path in fresh(records, key) {
        remove(&path);
    }
}

/// Whether the file `path` is gone.
fn remove(path: &Path) -> bool {
    match busy::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            eprintln!("game content: could not remove {} ({error})", path.display());
            false
        }
        _ => true,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Runs `script` with the tools' folder and then `args`, the records being in `records`.
    fn run_tools(records: &Path, script: &str, args: &[&str]) -> String {
        let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", script])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools"))
            .args(args)
            .env("XDG_CACHE_HOME", records.parent().unwrap().parent().unwrap())
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// What the tools themselves find for the prepared folder `root`: the name of its record, the
    /// record they load, and the streams remembered for its next verification.
    pub(crate) fn tools_find(records: &Path, root: &Path) -> (String, Value, Vec<String>) {
        let script = "import json, pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                      root = pathlib.Path(sys.argv[2])\n\
                      print(json.dumps([h.record_path(root).stem, h.load(root), sorted(h.remembered_encodes(root)[0])]))";
        serde_json::from_str(&run_tools(records, script, &[root.to_str().unwrap()])).unwrap()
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
        from: String,
        to: String,
    }

    impl Swap {
        /// `staged` and `replaced`: the texts of the records, and whether encoders left something.
        /// The rebuilt folder is in the library's place, its record not yet handed over.
        fn new(staged: (Option<&str>, bool), replaced: (Option<&str>, bool)) -> (Self, Handoff) {
            Self::at("live", staged, replaced)
        }

        fn at(name: &str, staged: (Option<&str>, bool), replaced: (Option<&str>, bool)) -> (Self, Handoff) {
            let tmp = tempfile::tempdir().unwrap();
            let records = records_in(&tmp.path().join("cache"));
            let (stage, live) = (tmp.path().join("stage"), tmp.path().join(name));
            let mut keys = Vec::new();
            for (which, root, (record, left)) in [("stage", &stage, staged), ("live", &live, replaced)] {
                fs::create_dir_all(root.join("audio/enhanced")).unwrap();
                let key = key(root).unwrap();
                if let Some(record) = record {
                    fs::write(record_file(&records, &key), record).unwrap();
                }
                if left {
                    fs::write(records.join(format!("{key}.{which}.fresh.json")), format!(r#"{{"version":2,"streams":{{"{which}":[1,2]}}}}"#)).unwrap();
                }
                keys.push(key);
            }
            let note = offer(&stage).unwrap().unwrap();
            bind(&records, &fs::canonicalize(&live).unwrap(), &note).unwrap();
            assert_eq!(offered(&stage).as_ref(), Some(&note));
            fs::remove_dir_all(&live).unwrap();
            fs::rename(&stage, &live).unwrap();
            let to = keys.pop().unwrap();
            (Swap { _tmp: tmp, records, live, from: keys.pop().unwrap(), to }, note)
        }

        fn finds(&self) -> (Value, Vec<String>) {
            let (name, record, fresh) = tools_find(&self.records, &self.live);
            assert_eq!(name, self.to);
            (record, fresh)
        }

        /// The tools read the library's record, change it and write it back, having taken in what
        /// encoders left when `taken`.
        fn tools_save(&self, taken: bool) {
            let script = "import pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                          root = pathlib.Path(sys.argv[2])\n\
                          assert h.save(root, {**h.load(root), 'saved': True}, h.remembered_encodes(root)[1] if sys.argv[3] == 'True' else ())";
            run_tools(&self.records, script, &[self.live.to_str().unwrap(), if taken { "True" } else { "False" }]);
        }
    }

    const STAGED: &str = r#"{"version":2,"streams":{"a":[1,2,"ok"]},"retryEnhanced":{"after":5,"free":6,"reason":"new"}}"#;
    const REPLACED: &str = r#"{"version":2,"streams":{"b":[3,4,"damaged"]},"retryEnhanced":{"after":7,"free":8,"reason":"old"}}"#;

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn blank() -> Value {
        serde_json::json!({"version": 2})
    }

    fn with_saved(mut record: Value) -> Value {
        record["saved"] = true.into();
        record
    }

    /// Every way the two folders can have a record and what encoders left. The tools find the same
    /// before the move (the program stopped between the swap and it) and after: only the staged
    /// folder's, and nothing of the replaced library's.
    #[test]
    fn a_library_has_its_own_record_from_the_moment_it_is_in_its_place() {
        for record in [Some(STAGED), None] {
            for left in [true, false] {
                for replaced in [(Some(REPLACED), true), (Some(REPLACED), false), (None, false)] {
                    let case = format!("record {}, left {left}, replaced {replaced:?}", record.is_some());
                    let (swap, note) = Swap::new((record, left), replaced);
                    let expected = (record.map_or(blank(), parsed), if left { vec!["stage".to_string()] } else { vec![] });
                    assert_eq!(swap.finds(), expected, "stopped before the move: {case}");
                    accept(&swap.records, &swap.live, &note);
                    assert_eq!(swap.finds(), expected, "{case}");
                    assert_eq!(offered(&swap.live).is_some(), left, "the note stays with what is not taken in yet: {case}");
                    // Once more changes nothing.
                    let before = named(&swap.records);
                    accept(&swap.records, &swap.live, &note);
                    assert_eq!(named(&swap.records), before, "{case}");
                    swap.tools_save(true);
                    assert_eq!(swap.finds(), (with_saved(expected.0), vec![]), "{case}");
                    assert_eq!(offered(&swap.live), None, "{case}");
                    assert_eq!(named(&swap.records).len(), 1, "{case}");
                }
            }
        }
    }

    /// The replaced library's record has the name an earlier version gave it (its folder has a
    /// capital beyond A to Z), and the rebuilt one has no record, only what encoders left.
    #[test]
    fn a_record_under_an_earlier_name_does_not_come_back_after_the_swap() {
        for left in [true, false] {
            let (swap, note) = Swap::at("\u{c4}rger", (None, left), (None, false));
            let script = "import pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                          print(h.earlier_path(pathlib.Path(sys.argv[2])).name)";
            let earlier = swap.records.join(run_tools(&swap.records, script, &[swap.live.to_str().unwrap()]).trim());
            assert_eq!(earlier != record_file(&swap.records, &swap.to), cfg!(windows));
            fs::write(&earlier, REPLACED).unwrap();
            let expected = (blank(), if left { vec!["stage".to_string()] } else { vec![] });
            assert_eq!(swap.finds(), expected, "stopped before the move");
            // The empty record cannot be written: the note stays, and says the same.
            let live = record_file(&swap.records, &swap.to);
            if cfg!(windows) {
                fs::create_dir_all(live.join("held")).unwrap();
                accept(&swap.records, &swap.live, &note);
                assert_eq!(offered(&swap.live).as_ref(), Some(&note));
                assert_eq!(swap.finds(), expected);
                fs::remove_dir_all(&live).unwrap();
            }
            accept(&swap.records, &swap.live, &note);
            assert!(live.is_file());
            assert_eq!(offered(&swap.live).is_some(), left);
            assert_eq!(swap.finds(), expected);
            swap.tools_save(true);
            assert_eq!(swap.finds(), (with_saved(blank()), vec![]));
            assert!(!cfg!(windows) || !earlier.exists());
        }
    }

    /// Wait until the destination can be read before deciding which record is current.
    #[test]
    fn a_record_that_cannot_be_read_is_left_for_the_tools() {
        for record in [Some(STAGED), None] {
            let (swap, note) = Swap::new((record, true), (Some(REPLACED), false));
            let live = record_file(&swap.records, &swap.to);
            fs::remove_file(&live).unwrap();
            fs::create_dir_all(live.join("held")).unwrap();
            let expected = (record.map_or(blank(), parsed), vec!["stage".to_string()]);
            accept(&swap.records, &swap.live, &note);
            assert_eq!(offered(&swap.live).as_ref(), Some(&note), "left for the tools");
            assert_eq!(swap.finds(), (blank(), expected.1.clone()));
            fs::remove_dir_all(&live).unwrap();
            accept(&swap.records, &swap.live, &note);
            assert_eq!(swap.finds(), expected);
            swap.tools_save(true);
            assert_eq!(swap.finds(), (with_saved(expected.0), vec![]));
            assert_eq!(offered(&swap.live), None);
        }
    }

    #[test]
    fn a_damaged_record_keeps_the_move_pending_for_the_tools() {
        for staged_damaged in [true, false] {
            let (swap, note) = Swap::new((Some(STAGED), true), (Some(REPLACED), true));
            let key = if staged_damaged { &swap.from } else { &swap.to };
            fs::write(record_file(&swap.records, key), "{").unwrap();
            let before = named(&swap.records);
            accept(&swap.records, &swap.live, &note);
            assert_eq!(named(&swap.records), before);
            assert_eq!(offered(&swap.live), Some(note));
            swap.tools_save(true);
            let expected = if staged_damaged { blank() } else { parsed(STAGED) };
            assert_eq!(swap.finds(), (with_saved(expected), vec![]));
            assert_eq!(offered(&swap.live), None);
        }
    }

    /// The tools gave the library its record already and saved more in it. Another program has it for a
    /// moment so that it cannot be read, but could be replaced: it is not.
    #[test]
    fn a_record_that_cannot_be_read_now_is_not_replaced() {
        let (swap, note) = Swap::new((Some(STAGED), true), (Some(REPLACED), false));
        swap.tools_save(false);
        let (live, before) = (record_file(&swap.records, &swap.to), named(&swap.records));
        #[cfg(windows)]
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(fs::OpenOptions::new().read(true), 4).open(&live).unwrap(); // FILE_SHARE_DELETE
        #[cfg(unix)]
        let old = fs::metadata(&live).unwrap().permissions();
        #[cfg(unix)]
        fs::set_permissions(&live, std::os::unix::fs::PermissionsExt::from_mode(0o0)).unwrap();
        if fs::read(&live).is_err() { // The superuser reads it all the same.
            accept(&swap.records, &swap.live, &note);
        }
        #[cfg(windows)]
        drop(held);
        #[cfg(unix)]
        fs::set_permissions(&live, old).unwrap();
        assert_eq!(named(&swap.records), before);
        assert_eq!(offered(&swap.live), Some(note));
        assert_eq!(swap.finds(), (with_saved(parsed(STAGED)), vec!["stage".to_string()]));
    }

    /// Something the replaced library's encoders left, or the staged record itself, cannot be
    /// removed. It is told apart by the note, and what the tools then save is what they load.
    #[test]
    fn what_cannot_be_removed_is_never_taken_for_the_librarys_own() {
        for staged_held in [true, false] {
            let (swap, note) = Swap::new((Some(STAGED), true), (Some(REPLACED), true));
            if staged_held {
                // Read, and then not removed: put back once the tools have the record.
                accept(&swap.records, &swap.live, &note);
                fs::write(record_file(&swap.records, &swap.from), REPLACED).unwrap();
            } else {
                fs::create_dir_all(swap.records.join(format!("{}.held.fresh.json", swap.to)).join("held")).unwrap();
                accept(&swap.records, &swap.live, &note);
            }
            assert_eq!(offered(&swap.live).as_ref(), Some(&note));
            assert_eq!(swap.finds(), (parsed(STAGED), vec!["stage".to_string()]));
            assert_eq!(fresh(&swap.records, &swap.from).len(), 1, "kept until it is taken in");
            swap.tools_save(false);
            assert_eq!(swap.finds(), (with_saved(parsed(STAGED)), vec!["stage".to_string()]));
            swap.tools_save(true);
            assert_eq!(swap.finds(), (with_saved(parsed(STAGED)), vec![]));
            assert_eq!(offered(&swap.live).is_some(), !staged_held, "the note stays with what is still there");
        }
    }

    #[test]
    fn a_note_that_names_no_record_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let long = "a".repeat(64);
        for place in NOTES {
            fs::create_dir_all(tmp.path().join(place).parent().unwrap()).unwrap();
            for (text, good) in [
                (format!(r#"{{"record":"{long}","id":"{long}"}}"#), true),
                (format!(r#"{{"record":"../../other","id":"{long}"}}"#), false),
                (format!(r#"{{"record":"{long}","id":""}}"#), false),
                (format!(r#"{{"record":"{}","id":"{long}"}}"#, "A".repeat(64)), false),
                (format!(r#"{{"record":"{long}"}}"#), false),
                ("{".to_string(), false),
            ] {
                fs::write(tmp.path().join(place), &text).unwrap();
                assert_eq!(offered(tmp.path()).is_some(), good, "{text}");
            }
        }
    }

    /// Two moves of one folder are told apart, and a folder without Enhanced sound has a note too.
    #[test]
    fn each_move_has_its_own_note() {
        let tmp = tempfile::tempdir().unwrap();
        let notes = [offer(tmp.path()).unwrap().unwrap(), offer(tmp.path()).unwrap().unwrap()];
        assert_ne!(notes[0].id, notes[1].id);
        assert_eq!(offered(tmp.path()).as_ref(), Some(&notes[1]));
        assert!(tmp.path().join(NOTES[1]).is_file() && !tmp.path().join("audio").exists());
        fs::create_dir_all(tmp.path().join("audio/enhanced")).unwrap();
        let with_sound = offer(tmp.path()).unwrap().unwrap();
        assert_eq!(offered(tmp.path()), Some(with_sound));
        assert_eq!(fs::read_dir(tmp.path().join("audio/enhanced")).unwrap().count(), 1);
        // The name it is written under first is another name of some file: that file stays as it is.
        let other = tmp.path().join("other");
        fs::write(&other, "x").unwrap();
        fs::hard_link(&other, tmp.path().join(format!("{SOUND_NOTE}.handover.part"))).unwrap();
        let last = offer(tmp.path()).unwrap().unwrap();
        assert_eq!((offered(tmp.path()), fs::read_to_string(&other).unwrap()), (Some(last), "x".to_string()));
    }

    #[test]
    fn a_second_writer_waits_for_the_swap() {
        let tmp = tempfile::tempdir().unwrap();
        let records = records_in(tmp.path());
        let held = lock(&records).unwrap();
        let other = fs::OpenOptions::new().read(true).write(true).open(records.with_file_name("sound.lock")).unwrap();
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)));
        drop(held);
        other.try_lock().unwrap();
    }

    #[test]
    fn a_move_leaves_notes_in_other_folders_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("other");
        fs::create_dir_all(other.join("enhanced")).unwrap();
        let link = |path: &Path| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&other, path).unwrap();
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(path).arg(&other).output().unwrap().status.success());
        };
        let note = other.join("enhanced/.sound-record.json");
        fs::write(&note, "another library").unwrap();
        let stage = tmp.path().join("stage");
        fs::create_dir(&stage).unwrap();
        link(&stage.join("audio"));
        assert!(offer(&stage).is_err());
        assert_eq!(fs::read_to_string(&note).unwrap(), "another library");

        let (swap, current) = Swap::new((Some(STAGED), false), (None, false));
        let unused = swap.live.join(NOTES[1]);
        fs::create_dir_all(unused.parent().unwrap()).unwrap();
        fs::write(&unused, "unrelated").unwrap();
        accept(&swap.records, &swap.live, &current);
        assert_eq!(fs::read_to_string(&unused).unwrap(), "unrelated");
    }

    #[test]
    fn a_late_writer_cannot_adopt_over_a_new_move() {
        let (swap, current) = Swap::new((Some(STAGED), true), (Some(REPLACED), false));
        let mut previous = current.clone();
        previous.record = "b".repeat(64);
        previous.id = "c".repeat(64);
        let before = named(&swap.records);
        accept(&swap.records, &swap.live, &previous);
        assert_eq!(named(&swap.records), before);
        assert_eq!(offered(&swap.live), Some(current));
    }

    #[test]
    fn a_copy_does_not_take_the_originals_pending_verdicts() {
        let (swap, _) = Swap::new((Some(STAGED), true), (None, false));
        let copy = swap.live.with_file_name("copy");
        fs::create_dir_all(copy.join("audio/enhanced")).unwrap();
        fs::copy(swap.live.join(SOUND_NOTE), copy.join(SOUND_NOTE)).unwrap();
        let (_, record, fresh) = tools_find(&swap.records, &copy);
        assert_eq!((record, fresh), (blank(), Vec::new()));
        assert_eq!(swap.finds(), (parsed(STAGED), vec!["stage".into()]));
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
