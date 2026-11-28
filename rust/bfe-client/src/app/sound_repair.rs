//! The plain sentence for a battle whose 2004 sound files are damaged, in place of the bare read error.
//!
//! The start-up sound step repairs such files from the player's copy of the game. What the player is told depends on
//! whether that repair is still running, and if not, on why it could not run: a game data folder that cannot be
//! written, or a copy of the game that is not there any more.

use crate::online::sound_data::DAMAGED_SOUND_DATA;
use std::path::Path;

/// What the menus know when a battle's admission failed on damaged sound data.
pub(super) struct Repair {
    /// The start-up sound step is still running in the background.
    pub running: bool,
    /// The game data folder takes a new file, so the step can write its repair there.
    pub writable: bool,
    /// The copy of the game that the step repairs from is there.
    pub game: bool,
}

pub(super) const REPAIRING: &str = "This map's sound data is damaged. It is being repaired; try again in a moment.";
pub(super) const READ_ONLY: &str = "This map's sound data is damaged, and the game data folder cannot be changed, so it \
cannot be repaired. Make the folder writable again; the next start repairs it.";
pub(super) const NO_GAME: &str = "This map's sound data is damaged, and repairing it needs Star Wars: Battlefront (2004), \
which is not installed any more. Install it again from Steam or GOG; the next start repairs it.";
pub(super) const UNREPAIRED: &str = "This map's sound data is damaged and could not be repaired from your copy of the \
game. Verify the game's files (in Steam: the game's Properties > Installed Files > Verify integrity of game files; in \
GOG Galaxy: the game's settings > Manage installation > Verify / Repair), then start Battlefront Eternal again.";

/// The sentence for `error`, a failed battle admission, when it is the battle's damaged sound data; None for any
/// other error, which keeps its own text.
pub(super) fn sentence(error: &str, repair: &Repair) -> Option<&'static str> {
    if !error.contains(DAMAGED_SOUND_DATA) {
        return None;
    }
    // A folder that cannot be written is never repaired, even while the step is still starting up.
    Some(if !repair.writable {
        READ_ONLY
    } else if repair.running {
        REPAIRING
    } else if !repair.game {
        NO_GAME
    } else {
        UNREPAIRED
    })
}

/// [`sentence`] for a failed admission of a battle read from the game data folder `content`, with the game folder of
/// the settings `game_dir`; the folders are looked at only when the error is about damaged sound data.
pub(super) fn for_failure(error: &str, running: bool, content: &Path, game_dir: Option<&str>) -> Option<&'static str> {
    if !error.contains(DAMAGED_SOUND_DATA) {
        return None;
    }
    let repair = Repair {
        running,
        writable: writable(content) && writable(&content.join("audio")),
        game: game_present(game_dir.map(Path::new), content),
    };
    sentence(error, &repair)
}

/// Whether a new file can be made in `dir`; the probe is removed again.
pub(super) fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".bfe-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Whether the copy of the game that the step repairs from is there: the game folder of the settings, else the
/// game folder that the content's preparation record names (the step falls back to it the same way).
pub(super) fn game_present(game_dir: Option<&Path>, content: &Path) -> bool {
    if game_dir.is_some_and(|dir| bfe_desktop::discover::inspect_install_for(dir, bfe_family::GameFamily::Swbf1).is_some()) {
        return true;
    }
    std::fs::read(content.join(".prepare.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|record| record.get("game").and_then(|game| game.as_str()).map(|game| Path::new(game).is_dir()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-sound-repair-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_damaged_sound_error_gets_the_sentence_of_what_can_be_done() {
        let error = format!("{DAMAGED_SOUND_DATA}: audio/quilt/sound.json: JSON: unexpected token at byte 0");
        let state = |running, writable, game| Repair { running, writable, game };
        assert_eq!(sentence(&error, &state(true, true, true)), Some(REPAIRING));
        assert_eq!(sentence(&error, &state(false, false, true)), Some(READ_ONLY));
        assert_eq!(sentence(&error, &state(true, false, true)), Some(READ_ONLY));
        assert_eq!(sentence(&error, &state(false, true, false)), Some(NO_GAME));
        assert_eq!(sentence(&error, &state(false, true, true)), Some(UNREPAIRED));
        // Any other admission error keeps its own text.
        assert_eq!(sentence("This server runs a newer version", &state(false, false, false)), None);
        for text in [REPAIRING, READ_ONLY, NO_GAME, UNREPAIRED] {
            assert!(!text.contains("JSON") && !text.contains("byte"), "{text}");
        }
    }

    #[test]
    fn the_folders_are_looked_at_only_for_damaged_sound_data() {
        let content = folder("other");
        assert_eq!(for_failure("missing map content", false, &content, None), None);
        assert!(std::fs::read_dir(&content).unwrap().next().is_none(), "no probe left or made");
        let _ = std::fs::remove_dir_all(&content);
    }

    #[test]
    fn a_writable_folder_with_its_recorded_game_is_told_to_verify_the_game() {
        let content = folder("unrepaired");
        std::fs::create_dir_all(content.join("audio")).unwrap();
        let game = content.join("copy");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(content.join(".prepare.json"), serde_json::json!({"game": game}).to_string()).unwrap();
        let error = format!("{DAMAGED_SOUND_DATA}: audio/quilt/sound.json: x");
        assert_eq!(for_failure(&error, false, &content, None), Some(UNREPAIRED));
        std::fs::remove_dir_all(&game).unwrap();
        assert_eq!(for_failure(&error, false, &content, None), Some(NO_GAME));
        assert_eq!(for_failure(&error, true, &content, None), Some(REPAIRING));
        assert!(std::fs::read_dir(content.join("audio")).unwrap().next().is_none(), "the probe is removed");
        let _ = std::fs::remove_dir_all(&content);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_game_data_folder_is_seen() {
        use std::os::unix::fs::PermissionsExt;
        // Root writes into any folder; nothing to see there.
        if std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(str::to_string))
            .is_some_and(|line| line.split_whitespace().nth(2) == Some("0"))
        {
            return;
        }
        let content = folder("read-only");
        std::fs::create_dir_all(content.join("audio")).unwrap();
        std::fs::set_permissions(content.join("audio"), std::fs::Permissions::from_mode(0o555)).unwrap();
        let error = format!("{DAMAGED_SOUND_DATA}: audio/quilt/sound.json: x");
        assert!(!writable(&content.join("audio")));
        assert_eq!(for_failure(&error, false, &content, None), Some(READ_ONLY));
        std::fs::set_permissions(content.join("audio"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&content);
    }
}
