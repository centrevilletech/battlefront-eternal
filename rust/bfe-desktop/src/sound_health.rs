//! The preparation tools' record of the sound files they verified, one per prepared folder
//! (`tools/zero_sound_health.py`): each file's size and time with its verdict, so a file that is as
//! it was is not read again. The record is in the player's cache folder under a name made from the
//! prepared folder's path. A rebuild is prepared beside the library and moved into place, which
//! gives it another path: its record has to follow, or the next start reads every stream again and
//! goes by what the replaced library had left to try again.
//!
//! Before the swap the staged folder is given a note naming its record and the place it is moved to
//! ([`offer`]). The note is with the Enhanced sound the record is about, so the two move into
//! place in one step, and from then on the note says whose record is the library's own, wherever the
//! program stops. [`Records::accept`] then writes the record under the library's own name, in one step
//! and with the note's id in it (`adopted`): that id is what tells it from the record of the library
//! that was replaced. The tools go by the same rule (`zero_sound_health.handoff`) and finish what is
//! left here.
//!
//! What encoders left for the next verification stays beside the record they left it for, and the
//! note with it, until the tools have taken it in. So while there is a note, what is beside the
//! library's own record is the replaced library's.
//!
//! A note holds only in the place it names. In a copy of a library it is another library's: nothing
//! it names is read or removed for the copy, whose sound the tools verify from the start
//! (`zero_sound_health.start_over`, which ends with the copy's own note). `adopted`
//! stays in the record, so a program that read it before the library was replaced again cannot write
//! over the newer one. Whoever changes the records, here or in the tools, holds their lock
//! ([`Records::hold`]) from looking at the note to the last change.
//!
//! Moving the record vouches for nothing by itself. Every verdict in it holds only while the file
//! has the size and time it was verified at, which a rename keeps and a change does not, and what
//! is to be tried again later stays in it.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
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
    /// The name of the record of the place the folder is moved to ([`key`]).
    pub target: String,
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

/// The name of the record of the folder that is, or is about to be, at the resolved path `resolved`.
pub(crate) fn key_of(resolved: &Path) -> Option<String> {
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

/// The record at `path`, empty when there is none. An error when there is one that cannot be read, now
/// or, being damaged (`InvalidData`), ever: it is not the same as none. The tools start a damaged one
/// over (`zero_sound_health.start_over`).
fn read(path: &Path) -> io::Result<Map<String, Value>> {
    match busy::retry(|| fs::read(path)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

/// 64 digits no other call gets, in this process or another.
fn unique() -> String {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    let this = format!("{:?} {} {}", SystemTime::now(), std::process::id(), CALLS.fetch_add(1, Ordering::Relaxed));
    hex_encode(&Sha256::digest(this))
}

/// Puts `value` at `path` in one step, through a new file that only this call has. One stopped half
/// way beside Enhanced sound has a name the tools remove (`zero_sound_health.clean_temporaries`).
fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let part = path.with_file_name(format!(".{}.part", &unique()[..32]));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&part)?;
    let written = serde_json::to_vec(value).map_err(io::Error::other).and_then(|bytes| {
        file.write_all(&bytes)?;
        file.sync_all()
    });
    drop(file);
    written.and_then(|()| busy::rename(&part, path)).inspect_err(|_| drop(fs::remove_file(&part)))
}

/// Where the note `place` of the prepared folder `root` is or can be written, None without its folder.
/// An error when it or a folder on the way from `root` is a link (a junction too) or something else:
/// what is behind it is not this folder's. Looked up at each call, before each reading and change.
fn note_path(root: &Path, place: &str) -> io::Result<Option<PathBuf>> {
    let mut path = fs::canonicalize(root)?;
    let mut names = place.split('/').peekable();
    while let Some(name) = names.next() {
        path.push(name);
        let last = names.peek().is_none();
        match fs::symlink_metadata(&path) {
            Ok(there) if if last { there.is_file() } else { there.is_dir() } => {}
            Ok(_) => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is a link or in the way", path.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(last.then_some(path)),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(path))
}

fn note_at(root: &Path, place: &str) -> Option<Handoff> {
    let hash = |text: &str| text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let path = note_path(root, place).ok()??;
    let note: Handoff = serde_json::from_slice(&busy::retry(|| fs::read(&path)).ok()?).ok()?;
    (hash(&note.record) && hash(&note.target) && hash(&note.id)).then_some(note)
}

/// The note in the prepared folder `root`. Only the first there is counts, as it is nearest to the
/// sound: when that one does not read, or is behind a link, there is none to go by.
pub(crate) fn offered(root: &Path) -> Option<Handoff> {
    note_at(root, NOTES.iter().find(|place| fs::symlink_metadata(root.join(place)).is_ok())?)
}

/// Before the swap: notes in the staged folder `root` which record is its own, and that it is moved to
/// where the record is named `target`. None when its own cannot be named. An error when the note
/// cannot be written: the folder must not be moved into place without it.
pub(crate) fn offer(root: &Path, target: &str) -> io::Result<Option<Handoff>> {
    let Some(record) = key(root) else { return Ok(None) };
    let note = Handoff { record, target: target.to_string(), id: unique() };
    let path = match note_path(root, NOTES[0])? {
        Some(path) => path,
        None => {
            if note_path(root, NOTES[1])?.is_none() {
                fs::create_dir(root.join(".locks"))?;
            }
            note_path(root, NOTES[1])?.ok_or(io::ErrorKind::NotFound)?
        }
    };
    // One from a try before this, which did not end in a swap.
    for place in NOTES.iter().filter(|place| note_at(root, place).is_some_and(|old| old.record == note.record)) {
        remove_note(root, place)?;
    }
    write(&path, &note)?;
    if offered(root).as_ref() != Some(&note) {
        return Err(io::Error::other("the note does not read as it was written"));
    }
    Ok(Some(note))
}

fn remove_note(root: &Path, place: &str) -> io::Result<()> {
    match note_path(root, place)? {
        Some(path) => busy::remove_file(&path),
        None => Ok(()),
    }
}

/// The folder of the records, held: the tools change nothing in it meanwhile, nor another client
/// (`zero_sound_health.records_lock`).
pub(crate) struct Records {
    folder: PathBuf,
    lock: fs::File,
}

impl Drop for Records {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

impl Records {
    /// How long another program is waited for. It holds the records for a moment, or for as long as it
    /// takes to move a library into place.
    const WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

    /// `TimedOut` when another program holds them all that time.
    pub(crate) fn hold(folder: &Path) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(folder.join(".lock"))?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(Self { folder: folder.to_path_buf(), lock }),
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < Self::WAIT => sleep(Duration::from_millis(20)),
                Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::TimedOut.into()),
                Err(fs::TryLockError::Error(error)) => return Err(error),
            }
        }
    }

    /// After the swap: gives the folder `root` the record `note` names, or an empty one when none was
    /// made for it. The one it has is of the library that is gone and goes. Nothing is done when the
    /// note in the folder is not this one: a newer move has the place, or the tools are done with it.
    /// What cannot be done now is left to the tools with the note; never an error, for the library is in
    /// its place and at worst its sound is read again.
    pub(crate) fn accept(&self, root: &Path, note: &Handoff) {
        let Some(own) = key(root).filter(|own| *own == note.target && *own != note.record) else { return };
        if offered(root).as_ref() != Some(note) {
            return;
        }
        let (staged, live) = (record_file(&self.folder, &note.record), record_file(&self.folder, &own));
        let there = match read(&live) {
            Ok(record) => record,
            // It can be this library's already, with more in it than the one it was made from.
            Err(error) => {
                eprintln!("game content: the library's sound record could not be read yet ({error})");
                return;
            }
        };
        if there.get("adopted").and_then(Value::as_str) != Some(note.id.as_str()) {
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
        let replaced = fresh(&self.folder, &own);
        let gone = replaced.iter().chain([&staged]).filter(|path| !remove(path)).count() == 0;
        if gone && fresh(&self.folder, &note.record).is_empty() {
            for place in NOTES.iter().filter(|place| note_at(root, place).as_ref() == Some(note)) {
                if let Err(error) = remove_note(root, place) {
                    eprintln!("game content: could not remove the note of the sound record ({error})");
                }
            }
        }
    }

    /// Removes the record named `key` and what is beside it: its folder is gone.
    pub(crate) fn forget(&self, key: &str) {
        remove(&record_file(&self.folder, key));
        for path in fresh(&self.folder, key) {
            remove(&path);
        }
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

    fn accept(records: &Path, root: &Path, note: &Handoff) {
        Records::hold(records).unwrap().accept(root, note);
    }

    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
            .arg(link.components().collect::<PathBuf>()).arg(target).output().unwrap().status.success());
    }

    /// Every file below `folder` with its text.
    fn files_of(folder: &Path) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        let mut folders = vec![folder.to_path_buf()];
        while let Some(at) = folders.pop() {
            for path in fs::read_dir(at).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    folders.push(path);
                } else {
                    out.push((path.clone(), fs::read_to_string(path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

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
                      print(json.dumps([h.record_path(root).stem, {k: v for k, v in h.load(root).items() if k != 'adopted'}, sorted(h.remembered_encodes(root)[0])]))";
        let said = run_tools(records, script, &[root.to_str().unwrap()]);
        serde_json::from_str(said.lines().last().unwrap()).unwrap()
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
            .filter(|e| e.path().is_file() && e.file_name() != ".lock")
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
            let note = offer(&stage, &keys[1]).unwrap().unwrap();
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

    /// The record there cannot be read: it could be the library's own by now, so neither this program
    /// nor the tools go by the one it is made from. Nor is anything given when that one cannot be read.
    #[test]
    fn a_record_that_cannot_be_read_is_left_as_it_is() {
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
            assert_eq!(swap.finds(), expected);
            let staged = record_file(&swap.records, &swap.from);
            let _ = fs::remove_file(&staged);
            fs::create_dir(&staged).unwrap();
            accept(&swap.records, &swap.live, &note);
            assert!(!live.exists() && offered(&swap.live).as_ref() == Some(&note));
            fs::remove_dir(&staged).unwrap();
            if let Some(record) = record {
                fs::write(&staged, record).unwrap();
            }
            accept(&swap.records, &swap.live, &note);
            assert_eq!(swap.finds(), expected);
            swap.tools_save(true);
            assert_eq!(swap.finds(), (with_saved(expected.0), vec![]));
            assert_eq!(offered(&swap.live), None);
        }
    }

    /// The record there, or the one it is made from, is damaged. Both stay as they are, and the note: what
    /// was in them is not known. The tools start over and finish the move.
    #[test]
    fn a_damaged_record_is_not_taken_for_none() {
        for text in ["{", "", "[]", "\0\0\0\0"] {
            for staged_damaged in [true, false] {
                let case = format!("{text:?}, staged {staged_damaged}");
                let (staged, replaced) = if staged_damaged { (text, REPLACED) } else { (STAGED, text) };
                let (swap, note) = Swap::new((Some(staged), true), (Some(replaced), true));
                for name in [&swap.from, &swap.to] {
                    let damaged = (*name == swap.from) == staged_damaged;
                    let found = read(&record_file(&swap.records, name)).map_err(|error| error.kind());
                    assert_eq!(found.err(), damaged.then_some(io::ErrorKind::InvalidData), "{case}");
                }
                let before = named(&swap.records);
                accept(&swap.records, &swap.live, &note);
                assert_eq!(named(&swap.records), before, "{case}");
                assert_eq!(offered(&swap.live).as_ref(), Some(&note), "{case}");
                assert_eq!(swap.finds(), (blank(), vec!["stage".to_string()]), "{case}");
                assert_eq!(offered(&swap.live).as_ref(), Some(&note), "{case}: this library's own note");
                swap.tools_save(true);
                assert_eq!(swap.finds(), (with_saved(blank()), vec![]), "{case}");
                assert_eq!((offered(&swap.live), named(&swap.records).len()), (None, 1), "{case}");
            }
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
                (format!(r#"{{"record":"{long}","target":"{long}","id":"{long}"}}"#), true),
                (format!(r#"{{"record":"../../other","target":"{long}","id":"{long}"}}"#), false),
                (format!(r#"{{"record":"{long}","target":"../../other","id":"{long}"}}"#), false),
                (format!(r#"{{"record":"{long}","target":"{long}","id":""}}"#), false),
                (format!(r#"{{"record":"{}","target":"{long}","id":"{long}"}}"#, "A".repeat(64)), false),
                (format!(r#"{{"record":"{long}","id":"{long}"}}"#), false),
                ("{".to_string(), false),
            ] {
                fs::write(tmp.path().join(place), &text).unwrap();
                assert_eq!(offered(tmp.path()).is_some(), good, "{text}");
            }
            fs::remove_file(tmp.path().join(place)).unwrap();
        }
    }

    /// Two moves of one folder are told apart, and a folder without Enhanced sound has a note too.
    #[test]
    fn each_move_has_its_own_note() {
        let tmp = tempfile::tempdir().unwrap();
        let to = "b".repeat(64);
        let notes = [offer(tmp.path(), &to).unwrap().unwrap(), offer(tmp.path(), &to).unwrap().unwrap()];
        assert_ne!(notes[0].id, notes[1].id);
        assert_eq!(offered(tmp.path()).as_ref(), Some(&notes[1]));
        assert!(tmp.path().join(NOTES[1]).is_file() && !tmp.path().join("audio").exists());
        fs::create_dir_all(tmp.path().join("audio/enhanced")).unwrap();
        let with_sound = offer(tmp.path(), &to).unwrap().unwrap();
        assert_eq!(offered(tmp.path()), Some(with_sound));
        assert!(!tmp.path().join(NOTES[1]).exists(), "the one of the try before is not left to be taken for a note of its own");
        assert_eq!(fs::read_dir(tmp.path().join("audio/enhanced")).unwrap().count(), 1);
    }

    /// The library is copied before its record was given to it. The copy takes nothing of the
    /// original's, whoever asks: this program or the tools, which verify the copy from the start.
    #[test]
    fn a_copy_leaves_the_record_its_note_names_to_the_library_it_was_copied_from() {
        for record in [Some(STAGED), None] {
            let (swap, note) = Swap::new((record, true), (Some(REPLACED), true));
            let copy = swap.live.with_file_name("copy");
            fs::create_dir_all(copy.join("audio/enhanced")).unwrap();
            fs::copy(swap.live.join(SOUND_NOTE), copy.join(SOUND_NOTE)).unwrap();
            let own = key(&copy).unwrap();
            fs::write(record_file(&swap.records, &own), REPLACED).unwrap(); // Of another library there before.
            let before = named(&swap.records);
            accept(&swap.records, &copy, &note);
            assert_eq!(named(&swap.records), before);
            assert_eq!(tools_find(&swap.records, &copy), (own.clone(), blank(), vec![]));
            let script = "import pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                          root = pathlib.Path(sys.argv[2])\n\
                          assert h.save(root, {**h.load(root), 'saved': True}, h.remembered_encodes(root)[1])";
            run_tools(&swap.records, script, &[copy.to_str().unwrap()]);
            assert_eq!(tools_find(&swap.records, &copy), (own.clone(), with_saved(blank()), vec![]));
            assert_eq!((offered(&copy), offered(&swap.live).as_ref()), (None, Some(&note)), "only the copy's own is done with");
            let of_others = |files: Vec<(String, String)>| files.into_iter().filter(|(name, _)| !name.starts_with(&own)).collect::<Vec<_>>();
            assert_eq!(of_others(named(&swap.records)), of_others(before));
            // The original is given its own all the same.
            accept(&swap.records, &swap.live, &note);
            assert_eq!(swap.finds(), (record.map_or(blank(), parsed), vec!["stage".to_string()]));
        }
    }

    /// The library was replaced again before an older caller came to give the first one its record.
    #[test]
    fn an_older_move_changes_nothing_of_a_newer_one() {
        for finished in [false, true] {
            let (swap, older) = Swap::new((Some(STAGED), false), (None, false));
            let newer = Handoff { record: "c".repeat(64), target: swap.to.clone(), id: "d".repeat(64) };
            fs::write(record_file(&swap.records, &newer.record), REPLACED).unwrap();
            fs::write(swap.live.join(SOUND_NOTE), serde_json::to_vec(&newer).unwrap()).unwrap();
            if finished {
                accept(&swap.records, &swap.live, &newer);
                assert_eq!(offered(&swap.live), None);
            }
            let before = named(&swap.records);
            accept(&swap.records, &swap.live, &older);
            assert_eq!(named(&swap.records), before);
            assert_eq!(offered(&swap.live), (!finished).then_some(newer));
            assert_eq!(swap.finds(), (parsed(REPLACED), vec![]));
        }
    }

    /// The sound, or the folder of the note, is behind a link: nothing there is read for a note,
    /// written, replaced or removed.
    #[test]
    fn a_note_behind_a_link_is_neither_made_nor_changed_nor_removed() {
        for (linked, place) in [("audio", NOTES[0]), ("audio/enhanced", NOTES[0]), (".locks", NOTES[1])] {
            let tmp = tempfile::tempdir().unwrap();
            let records = records_in(&tmp.path().join("cache"));
            let (stage, live, outside) = (tmp.path().join("stage"), tmp.path().join("live"), tmp.path().join("other drive"));
            for root in [&stage, &live] {
                fs::create_dir_all(root).unwrap();
            }
            let note = Handoff { record: key(&stage).unwrap(), target: key(&live).unwrap(), id: "d".repeat(64) };
            let behind = outside.join(place.strip_prefix(linked).unwrap().trim_start_matches('/'));
            fs::create_dir_all(behind.parent().unwrap()).unwrap();
            fs::write(&behind, serde_json::to_vec(&note).unwrap()).unwrap();
            fs::write(outside.join("kept"), "x").unwrap();
            for root in [&stage, &live] {
                fs::create_dir_all(root.join(linked).parent().unwrap()).unwrap();
                link_folder(&outside, &root.join(linked));
                assert!(root.join(place).is_file(), "the link does lead there");
            }
            let before = files_of(&outside);
            fs::write(record_file(&records, &note.record), STAGED).unwrap();
            fs::write(record_file(&records, &note.target), REPLACED).unwrap();
            let kept = named(&records);

            assert!(offer(&stage, &note.target).is_err(), "{linked}");
            assert_eq!((offered(&stage), offered(&live)), (None, None), "{linked}");
            accept(&records, &live, &note);
            assert!(remove_note(&live, place).is_err(), "{linked}");
            assert_eq!(named(&records), kept, "{linked}");
            fs::remove_file(&behind).unwrap();
            assert!(offer(&stage, &note.target).is_err(), "{linked}: nor is one made there");
            fs::write(&behind, &before.iter().find(|(path, _)| *path == behind).unwrap().1).unwrap();
            assert_eq!(files_of(&outside), before, "{linked}");
        }
    }

    /// The sound moves behind a link after the library is in its place, before the record is given.
    #[test]
    fn a_note_that_went_behind_a_link_gives_nothing_and_stays() {
        let (swap, note) = Swap::new((Some(STAGED), true), (Some(REPLACED), false));
        let outside = swap.live.with_file_name("other drive");
        fs::rename(swap.live.join("audio"), &outside).unwrap();
        link_folder(&outside, &swap.live.join("audio"));
        let (before, records) = (files_of(&outside), named(&swap.records));
        accept(&swap.records, &swap.live, &note);
        assert_eq!(swap.finds(), (blank(), vec![]), "verified from the start: the record there can be the old library's");
        let script = "import pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                      root = pathlib.Path(sys.argv[2])\n\
                      print(h.save(root, h.load(root)))";
        let said = run_tools(&swap.records, script, &[swap.live.to_str().unwrap()]);
        assert_eq!(said.lines().last(), Some("False"));
        assert_eq!((files_of(&outside), named(&swap.records)), (before, records));
    }

    /// Many at once write one file: each through a file of its own, so what is there is always whole.
    #[test]
    fn writers_of_one_file_do_not_meet_in_a_half_written_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("record.json");
        // The one name all of them used before is some other file's here.
        let other = tmp.path().join("other");
        fs::write(&other, "x").unwrap();
        fs::hard_link(&other, tmp.path().join("record.json.handover.part")).unwrap();
        std::thread::scope(|threads| {
            for writer in 0..4 {
                let path = &path;
                threads.spawn(move || {
                    for turn in 0..25 {
                        write(path, &serde_json::json!({"writer": writer, "turn": turn, "filler": "x".repeat(20_000)})).unwrap();
                        let record = read(path).unwrap();
                        assert_eq!(record["filler"].as_str().map(str::len), Some(20_000));
                    }
                });
            }
        });
        assert_eq!(fs::read_to_string(&other).unwrap(), "x");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 3, "nothing half written is left");
        let names: std::collections::BTreeSet<_> = (0..1000).map(|_| unique()).collect();
        assert_eq!(names.len(), 1000);
    }

    /// This program and the tools hold the records against each other.
    #[test]
    fn the_tools_and_this_program_take_turns() {
        let (swap, note) = Swap::new((Some(STAGED), false), (Some(REPLACED), false));
        let held = Records::hold(&swap.records).unwrap();
        assert_eq!(Records::hold(&swap.records).err().map(|error| error.kind()), Some(io::ErrorKind::TimedOut));
        let before = named(&swap.records);
        let script = "import pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                      h.LOCK_WAIT = .1\n\
                      root = pathlib.Path(sys.argv[2])\n\
                      print(h.save(root, h.load(root)))";
        let save = || run_tools(&swap.records, script, &[swap.live.to_str().unwrap()]);
        assert_eq!(save().lines().last(), Some("False"));
        assert_eq!(named(&swap.records), before);
        held.accept(&swap.live, &note);
        drop(held);
        assert_eq!(save().trim(), "True");
        // And the other way round: the tools have them until they are told to let go.
        let mut tools = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", "import pathlib, sys; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h\n\
                          with h.records_lock(pathlib.Path(sys.argv[2])) as held: print(held, flush=True); sys.stdin.read()"])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools"))
            .arg(&swap.records)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = [0; 4];
        io::Read::read_exact(tools.stdout.as_mut().unwrap(), &mut said).unwrap();
        assert_eq!(&said, b"True");
        assert!(Records::hold(&swap.records).is_err());
        drop(tools.stdin.take());
        assert!(tools.wait().unwrap().success());
        assert!(Records::hold(&swap.records).is_ok());
    }

    #[test]
    fn forgetting_a_record_leaves_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["aa.json", "aa.1.fresh.json", "aab.json", "bb.json"] {
            fs::write(tmp.path().join(name), "x").unwrap();
        }
        Records::hold(tmp.path()).unwrap().forget("aa");
        assert_eq!(named(tmp.path()).into_iter().map(|(name, _)| name).collect::<Vec<_>>(), ["aab.json", "bb.json"]);
    }
}
