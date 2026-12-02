//! Libraries and copies of a game whose folders moved.
//!
//! A library is never prepared again because a path changed: the game reinstalled elsewhere,
//! the data folder carried to another drive or computer, a renamed user, another drive letter.
//! A saved folder that is gone is looked for where such a move most often takes it, and the
//! settings are pointed at the place it is found ([`find`]).

use std::fs;
use std::path::{Path, PathBuf};

/// Whether the folder saved as `saved`, an absolute path in either system's spelling, is gone:
/// nothing at all is there now. An empty or relative spelling is never called gone.
pub fn gone(saved: &str) -> bool {
    crate::swbf2_tree::absolute_game(saved) && fs::symlink_metadata(saved).is_err()
}

/// The likeliest place where the folder saved as `saved` (now gone) is found
/// again by `holds`, which says whether a folder is the one looked for (a library, a copy of
/// the game): under this computer's home folder when it was under another user's (a renamed
/// user, another computer), then at the same place on another drive letter (Windows).
pub fn find(saved: &str, home: Option<&Path>, platform: &str, holds: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let drives = |letter: char| Path::new(&format!("{letter}:\\")).exists();
    candidates(saved, home, platform, drives).into_iter().find(|place| holds(place))
}

/// The places [`find`] looks at, in order, for the folder saved as `saved`. `drive_exists` says
/// whether a drive letter is in use on this computer (only drives that are are looked at).
/// Nothing on disk is read here.
pub fn candidates(saved: &str, home: Option<&Path>, platform: &str, drive_exists: impl Fn(char) -> bool) -> Vec<PathBuf> {
    if !crate::swbf2_tree::absolute_game(saved) {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(place) = home.and_then(|home| under_this_home(saved, home, platform)) {
        out.push(place);
    }
    if windows(platform) {
        out.extend(on_other_drives(saved, drive_exists));
    }
    out
}

fn windows(platform: &str) -> bool {
    platform == "win32" || platform == "windows"
}

/// Whether two names of one folder level are the same on this system's disks.
fn same_name(a: &str, b: &str, platform: &str) -> bool {
    if windows(platform) || platform == "darwin" || platform == "macos" {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

/// The folder names in `text`, split as the system it is spelled for splits them (a Windows
/// spelling, read on any computer, by both separators).
fn parts<'a>(text: &'a str, platform: &str) -> Vec<&'a str> {
    let bytes = text.as_bytes();
    let windows_spelled = text.starts_with(r"\\") || bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let seps: &[char] = if windows(platform) || windows_spelled { &['\\', '/'] } else { &['/'] };
    text.split(seps).filter(|part| !part.is_empty()).collect()
}

/// Whether `saved` names the default data folder of a user folder, as `managed` (this user
/// folder's) does: the same last two folder names (`Battlefront Eternal/game-data`). Such a
/// folder that is gone moved with the user folder (another computer, a renamed user, a restored
/// backup), and the library is in `managed` now when one is there.
pub fn default_data_folder(saved: &str, managed: &Path, platform: &str) -> bool {
    let managed_text = managed.to_string_lossy();
    let (saved, managed) = (parts(saved, platform), parts(&managed_text, platform));
    saved.len() >= 2
        && managed.len() >= 2
        && saved[saved.len() - 2..].iter().zip(&managed[managed.len() - 2..]).all(|(a, b)| same_name(a, b, platform))
}

/// `saved` was in another user's home folder beside this one (`C:\Users\<old>\...`,
/// `/home/<old>/...`, `/Users/<old>/...`): the same place in this user's home folder.
fn under_this_home(saved: &str, home: &Path, platform: &str) -> Option<PathBuf> {
    let home_text = home.to_string_lossy();
    let home_parts = parts(&home_text, platform);
    let (name, parent) = home_parts.split_last()?;
    let saved_parts = parts(saved, platform);
    // The parent of the home folders, a user's folder, and at least one folder in it.
    if saved_parts.len() < home_parts.len() + 1 {
        return None;
    }
    let beside = parent.iter().zip(&saved_parts).all(|(a, b)| same_name(a, b, platform));
    if !beside || same_name(saved_parts[parent.len()], name, platform) {
        return None;
    }
    let mut place = home.to_path_buf();
    for part in &saved_parts[parent.len() + 1..] {
        place.push(part);
    }
    Some(place)
}

/// `saved` on a drive letter (`D:\...`): the same place on each other drive letter in use.
fn on_other_drives(saved: &str, drive_exists: impl Fn(char) -> bool) -> Vec<PathBuf> {
    let bytes = saved.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || !matches!(bytes[2], b'\\' | b'/') {
        return Vec::new();
    }
    let letter = char::from(bytes[0]).to_ascii_uppercase();
    // The rest of the spelling, from the separator on (the drive letter and colon are ASCII).
    let rest = &saved[2..];
    ('C'..='Z')
        .filter(|&other| other != letter && drive_exists(other))
        .map(|other| PathBuf::from(format!("{other}:{rest}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(_: char) -> bool {
        true
    }

    #[test]
    fn a_renamed_user_finds_the_folder_in_this_users_home() {
        let found = candidates(
            r"C:\Users\Old Name\AppData\Roaming\Battlefront Eternal\game-data",
            Some(Path::new(r"C:\Users\José")),
            "win32",
            |letter| letter == 'C',
        );
        assert_eq!(found, vec![PathBuf::from(r"C:\Users\José").join("AppData").join("Roaming").join("Battlefront Eternal").join("game-data")]);
        // Letter case of the levels above the user does not matter on Windows.
        let found = candidates(r"c:\users\old\Games\SWBF", Some(Path::new(r"C:\Users\new")), "win32", |_| false);
        assert_eq!(found, vec![PathBuf::from(r"C:\Users\new").join("Games").join("SWBF")]);
        let found = candidates("/home/old/.config/Battlefront Eternal/game-data", Some(Path::new("/home/new")), "linux", all);
        assert_eq!(found, vec![PathBuf::from("/home/new/.config/Battlefront Eternal/game-data")]);
        let found = candidates("/Users/old/Library/x", Some(Path::new("/Users/new")), "darwin", all);
        assert_eq!(found, vec![PathBuf::from("/Users/new/Library/x")]);
    }

    #[test]
    fn the_same_user_or_another_place_is_no_home_move() {
        // The same user: the folder moved inside the home folder, which is not guessed.
        assert!(candidates("/home/me/games/old", Some(Path::new("/home/me")), "linux", all).is_empty());
        // Not beside this home folder.
        assert!(candidates("/srv/old/x", Some(Path::new("/home/me")), "linux", all).is_empty());
        // Linux names differ by letter case.
        assert!(candidates("/HOME/old/x", Some(Path::new("/home/me")), "linux", all).is_empty());
        // The other user's folder itself, nothing in it.
        assert!(candidates("/home/old", Some(Path::new("/home/me")), "linux", all).is_empty());
        // A relative or empty spelling is no saved place.
        assert!(candidates("home/old/x", Some(Path::new("/home/me")), "linux", all).is_empty());
        assert!(candidates("", Some(Path::new("/home/me")), "linux", all).is_empty());
    }

    #[test]
    fn another_drive_letter_is_looked_at_only_on_windows_and_only_where_a_drive_is() {
        let found = candidates(r"D:\Games\Battlefront Eternal\game-data", None, "win32", |letter| matches!(letter, 'C' | 'D' | 'E'));
        assert_eq!(found, vec![PathBuf::from(r"C:\Games\Battlefront Eternal\game-data"), PathBuf::from(r"E:\Games\Battlefront Eternal\game-data")]);
        let found = candidates("e:/SWBF", None, "windows", |letter| letter == 'F');
        assert_eq!(found, vec![PathBuf::from("F:/SWBF")]);
        assert!(candidates(r"D:\Games", None, "linux", all).is_empty());
        assert!(candidates(r"\\server\share\Games", None, "win32", all).is_empty());
    }

    #[test]
    fn this_home_comes_before_other_drives() {
        let found = candidates(r"D:\Users\old\SWBF", Some(Path::new(r"D:\Users\new")), "win32", |letter| letter == 'E');
        assert_eq!(found, vec![PathBuf::from(r"D:\Users\new").join("SWBF"), PathBuf::from(r"E:\Users\old\SWBF")]);
    }

    #[test]
    fn the_default_data_folder_of_any_user_folder_is_known_by_its_last_two_names() {
        let managed = Path::new("/home/new/.config/Battlefront Eternal/game-data");
        assert!(default_data_folder("/home/old/.config/Battlefront Eternal/game-data", managed, "linux"));
        // Carried from Windows to this computer.
        assert!(default_data_folder(r"C:\Users\old\AppData\Roaming\Battlefront Eternal\game-data", managed, "linux"));
        assert!(!default_data_folder("/media/usb/game-data", managed, "linux"));
        assert!(!default_data_folder("/home/old/.config/Battlefront Eternal/other", managed, "linux"));
        assert!(!default_data_folder("game-data", managed, "linux"));
        let managed = Path::new(r"C:\Users\new\AppData\Roaming\Battlefront Eternal\game-data");
        assert!(default_data_folder(r"D:\Users\old\AppData\Roaming\battlefront eternal\GAME-DATA", managed, "win32"));
    }

    #[test]
    fn find_takes_the_first_place_that_holds_it_and_a_folder_that_is_there_is_not_gone() {
        let root = std::env::temp_dir().join(format!("bfe-moved-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let new_home = root.join("home").join("new");
        let library = new_home.join("data").join("game-data");
        fs::create_dir_all(&library).unwrap();
        let saved = root.join("home").join("old").join("data").join("game-data");
        let saved = saved.to_string_lossy();
        assert!(gone(&saved));
        assert!(!gone(&library.to_string_lossy()));
        assert!(!gone("relative/place"));
        let platform = if cfg!(windows) { "win32" } else { "linux" };
        assert_eq!(find(&saved, Some(&new_home), platform, |dir| dir.is_dir()), Some(library.clone()));
        assert_eq!(find(&saved, Some(&new_home), platform, |_| false), None);
        let _ = fs::remove_dir_all(&root);
    }
}
