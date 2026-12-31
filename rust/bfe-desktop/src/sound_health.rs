//! The preparation tools' record of the sound files they verified, one per prepared folder
//! (`tools/zero_sound_health.py`): each file's size and time with its verdict, so a file that is as
//! it was is not read again. The record is in the player's cache folder under a name made from the
//! prepared folder's path. A rebuild is prepared beside the library and moved into place, which
//! gives it another path: its record has to follow, or the next start reads every stream again.
//!
//! Moving the record vouches for nothing by itself. Every verdict in it holds only while the file
//! has the size and time it was verified at, which a rename keeps and a change does not, and what
//! is to be tried again later stays in it.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{archive::hex_encode, busy};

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

/// A resolved Windows path as the tools spell it for the record's name: `zero_paths.plain`, then
/// `os.path.normcase`, which lowers each character by itself.
#[cfg(any(not(unix), test))]
fn windows_spelling(resolved: &str) -> String {
    let plain = match resolved.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => resolved.strip_prefix(r"\\?\").unwrap_or(resolved).to_string(),
    };
    plain
        .chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                _ if c == '/' => '\\',
                (Some(one), None) => one,
                _ => c,
            }
        })
        .collect()
}

/// The record named `key` in `records` and what encoders left beside it for the next verification
/// (`<key>.<id>.fresh.json`).
fn files(records: &Path, key: &str) -> Vec<(OsString, PathBuf)> {
    fs::read_dir(records)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_name().to_str().and_then(|name| name.strip_prefix(key)).is_some_and(|rest| {
                rest == ".json" || (rest.starts_with('.') && rest.ends_with(".fresh.json"))
            })
        })
        .map(|entry| (entry.file_name(), entry.path()))
        .collect()
}

/// Gives the record named `from` to the folder whose record is named `to`, once that folder is in
/// its place. The record of the folder it replaced goes, as that folder is gone. Without a record
/// to give nothing changes: the verdicts that no longer hold are known by their files' sizes and
/// times. A record that cannot be moved costs a verification, never the swap.
pub(crate) fn hand_over(records: &Path, from: &str, to: &str) {
    let given = files(records, from);
    if from == to || !given.iter().any(|(name, _)| name.to_str().is_some_and(|name| name.len() == from.len() + ".json".len())) {
        return;
    }
    let replaced = files(records, to);
    let record = records.join(format!("{to}.json"));
    // The record first: replaced in one step, so the folder has the old record or the new one.
    if let Err(error) = busy::rename(&records.join(format!("{from}.json")), &record) {
        eprintln!("game content: the rebuilt library's sound record could not be moved ({error}); its sound is verified again");
        return;
    }
    for (_, path) in replaced.iter().filter(|(_, path)| *path != record) {
        remove(path);
    }
    for (name, path) in given {
        let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(from)).filter(|rest| *rest != ".json") else {
            continue;
        };
        if busy::rename(&path, &records.join(format!("{to}{rest}"))).is_err() {
            remove(&path);
        }
    }
}

/// Removes the record named `key`: its folder is gone.
pub(crate) fn forget(records: &Path, key: &str) {
    for (_, path) in files(records, key) {
        remove(&path);
    }
}

fn remove(path: &Path) {
    if let Err(error) = busy::retry(|| fs::remove_file(path)) {
        if error.kind() != ErrorKind::NotFound {
            eprintln!("game content: could not remove the old sound record {} ({error})", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(records: &Path) -> Vec<(String, String)> {
        let mut out: Vec<_> = fs::read_dir(records)
            .unwrap()
            .flatten()
            .map(|e| (e.file_name().into_string().unwrap(), fs::read_to_string(e.path()).unwrap()))
            .collect();
        out.sort();
        out
    }

    /// The same folders and names as in tests/test_enhanced_streams.py.
    #[test]
    fn a_record_s_name_is_the_one_the_tools_give_it() {
        let name = |path: &str| hex_encode(&Sha256::digest(path.as_bytes()));
        let windows = "f540d42fca81af1352ba070c3363b1a98a513140e1380877bfb895704156faa0";
        assert_eq!(name(&windows_spelling(r"\\?\F:\Games\Battlefront Eternal\game-data\swbf2\.content")), windows);
        assert_eq!(name(&windows_spelling("F:/GAMES/Battlefront Eternal/game-data/swbf2/.content")), windows);
        assert_eq!(windows_spelling(r"\\?\UNC\Server\Share\ÄΣ"), r"\\server\share\äσ", "each character by itself");
        assert_eq!(name("/home/player/Battlefront Eternal/game-data"), "8c8f9b40722b31362de191937382073a0ab2f4c205ba4fe61af2ab1507b4f53d");
    }

    /// The tools themselves, asked about a real folder.
    #[test]
    fn the_tools_find_a_handed_over_record() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Game Data Ä").join("swbf2").join(".content");
        fs::create_dir_all(&root).unwrap();
        let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools");
        let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", "import sys, pathlib; sys.path.insert(0, sys.argv[1]); import zero_sound_health as h; print(h.record_path(pathlib.Path(sys.argv[2])).name)"])
            .arg(&tools)
            .arg(&root)
            .env("XDG_CACHE_HOME", tmp.path())
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), format!("{}.json", key(&root).unwrap()));
    }

    #[test]
    fn a_record_and_its_fresh_encodes_replace_those_of_the_old_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let put = |name: &str, text: &str| fs::write(tmp.path().join(name), text).unwrap();
        put("aa.json", "staged");
        put("aa.1.fresh.json", "staged fresh");
        put("bb.json", "live");
        put("bb.2.fresh.json", "live fresh");
        put("aab.json", "another folder's");
        hand_over(tmp.path(), "aa", "bb");
        let expected = [("aab.json", "another folder's"), ("bb.1.fresh.json", "staged fresh"), ("bb.json", "staged")];
        assert_eq!(named(tmp.path()), expected.map(|(a, b)| (a.to_string(), b.to_string())));
        // Without a record to give, the folder keeps the one it has.
        hand_over(tmp.path(), "aa", "bb");
        hand_over(tmp.path(), "bb", "bb");
        assert_eq!(named(tmp.path()).len(), 3);
        forget(tmp.path(), "bb");
        assert_eq!(named(tmp.path()).len(), 1);
        hand_over(&tmp.path().join("absent"), "aa", "bb");
    }
}
