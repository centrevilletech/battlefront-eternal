//! The games a first run finds and prepares. The 2004 game is found by the released startup
//! search (`bfe_desktop::prepare::resolve_startup_content`, unchanged); the 2005 game is looked
//! for beside it, only when this build plays it ([`GameFamily::is_available`]).
//!
//! The launcher reads [`prepared_games`] to know which games the menu can offer, and opens
//! [`super::first_run::Setup::add_game`] to prepare a game later from the menu.
use bfe_desktop::discover::{find_game_installs_for, FindGameOptions, GameInstall};
use bfe_desktop::swbf2_tree::{self, Swbf2Record};
use bfe_family::GameFamily;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The 2005 game on this computer, as the first run sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Swbf2Found {
    /// The copies found, the one to prepare first.
    pub installs: Vec<GameInstall>,
    /// The content folder holds a 2005 tree ready to play: complete, or of an older generation
    /// this build plays with no copy of the game here to bring it up to date.
    pub prepared: bool,
    /// A preparation was started there and did not finish, or a tree of an older generation has
    /// a copy of the game here: the tools continue it.
    pub resumable: bool,
}

impl Swbf2Found {
    /// A 2005 preparation stopped before it finished, its copy still here: it continues by itself
    /// at the next start, also when the 2004 game is ready (the preparing screen promised it).
    pub fn continues(&self) -> bool {
        self.resumable && !self.prepared && !self.installs.is_empty()
    }
}

/// Looks for the 2005 game: its copies, and what the content folder `content_root` holds of
/// it. Nothing is looked for when this build does not play the 2005 game or its tools do not
/// prepare it. Reads only.
pub fn find_swbf2(
    content_root: &Path,
    saved_game_dir: Option<&str>,
    home: Option<&Path>,
    platform: &str,
    env: &BTreeMap<String, String>,
    tools_dir: Option<&Path>,
) -> Swbf2Found {
    if !GameFamily::Swbf2.is_available() {
        return Swbf2Found::default();
    }
    let Ok(tools) = swbf2_tree::swbf2_tools(tools_dir) else {
        return Swbf2Found::default();
    };
    let installs = find_game_installs_for(
        &FindGameOptions {
            platform: platform.into(),
            home: home.map(Path::to_path_buf),
            env: env.clone(),
            extra: saved_game_dir.map(PathBuf::from).into_iter().collect(),
        },
        GameFamily::Swbf2,
    );
    let record = swbf2_tree::locate(content_root)
        .ok()
        .and_then(|tree| swbf2_tree::inspect(&tree.dir, &tools, None).ok());
    found_from(record, installs)
}

/// Before a start reads the 2005 library in `content_root`: a record an earlier version left
/// unfinished though none of the library's files was missing is completed again from those files
/// ([`swbf2_tree::restore_shared_step`]), so the library opens to the menu instead of going back
/// to the preparing screen. Any other library is left as it is. Never stops a start: a library
/// it cannot put right is continued by the tools as before.
pub fn restore_swbf2(content_root: &Path, tools_dir: Option<&Path>) -> bool {
    if !GameFamily::Swbf2.is_available() {
        return false;
    }
    let Ok(tools) = swbf2_tree::swbf2_tools(tools_dir) else {
        return false;
    };
    match swbf2_tree::restore_shared_step(content_root, &tools) {
        Ok(true) => {
            eprintln!(
                "game content: the Battlefront II library in {} was complete on disk; its record says so again",
                content_root.display()
            );
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("game content: the Battlefront II library's record was left as it is: {error}");
            false
        }
    }
}

/// What a tree's record means at a start: an older generation this build plays is brought up
/// to date by itself when a copy of the game is found, and plays as it is when none is (a tree
/// imported from a pack).
fn found_from(record: Option<Swbf2Record>, installs: Vec<GameInstall>) -> Swbf2Found {
    let upgradable = record == Some(Swbf2Record::Upgradable);
    Swbf2Found {
        prepared: record == Some(Swbf2Record::Complete) || upgradable && installs.is_empty(),
        resumable: record == Some(Swbf2Record::Resumable) || upgradable && !installs.is_empty(),
        installs,
    }
}

/// Which games a content folder can play now: what the launcher offers in the menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreparedGames {
    /// Prepared 2004 content is at the content folder itself.
    pub swbf1: bool,
    /// A 2005 tree that plays is at `<content folder>/swbf2/.content`.
    pub swbf2: bool,
}

impl PreparedGames {
    pub fn has(self, family: GameFamily) -> bool {
        match family {
            GameFamily::Swbf1 => self.swbf1,
            GameFamily::Swbf2 => self.swbf2,
        }
    }
    pub fn any(self) -> bool {
        self.swbf1 || self.swbf2
    }
}

/// The games prepared in `content_root`, by the same checks startup uses. The 2005 game counts
/// only where this build plays it. Reads only.
pub fn prepared_games(content_root: &Path, tools_dir: Option<&Path>) -> PreparedGames {
    let swbf1 = super::startup::is_usable_content_dir(content_root)
        && bfe_desktop::prepare::checkout_content_version().is_ok_and(|version| {
            bfe_desktop::prepare::prepared_content_current(
                bfe_desktop::prepare::read_prepare_state(Some(content_root)).as_ref(),
                &version,
            )
        });
    let swbf2 = GameFamily::Swbf2.is_available()
        && swbf2_tree::swbf2_tools(tools_dir).is_ok_and(|tools| {
            swbf2_tree::locate(content_root)
                .ok()
                .and_then(|tree| swbf2_tree::inspect(&tree.dir, &tools, None).ok())
                .is_some_and(|found| found.plays())
        });
    PreparedGames { swbf1, swbf2 }
}

/// The preparation tools' folder whose `content-version.json` the startup check reads, or
/// none for the versions this build carries.
pub fn tools_dir(store: &super::settings::AppSettingsStore) -> Option<std::path::PathBuf> {
    Some(store.paths.project_root.join("tools"))
        .filter(|dir| dir.join("content-version.json").is_file())
}

/// The name a player knows a game by, with its year.
pub fn game_name(family: GameFamily) -> &'static str {
    match family {
        GameFamily::Swbf1 => "Battlefront (2004)",
        GameFamily::Swbf2 => "Battlefront II (2005)",
    }
}

/// Where a copy was found, in a sentence's words: "in your Steam library", "in the folder you
/// chose", "in a folder next to the game".
pub fn found_where(copy: &GameInstall) -> String {
    match copy.source.as_str() {
        "chosen" => "in the folder you chose".into(),
        "steam" | "gog" => format!("in {}", copy.how),
        _ if copy.how.is_empty() => "on this computer".into(),
        _ => format!("in {}", copy.how),
    }
}

/// The store pages of a game: Steam's, then GOG's.
pub fn store_pages(family: GameFamily) -> [&'static str; 2] {
    match family {
        GameFamily::Swbf1 => [
            "https://store.steampowered.com/app/1058020/",
            bfe_desktop::discover::BF1_GOG_PAGE,
        ],
        GameFamily::Swbf2 => [
            "https://store.steampowered.com/app/6060/",
            bfe_desktop::discover::BF2_GOG_PAGE,
        ],
    }
}

/// Bytes a preparation writes for each kind of step, measured on whole preparations of both games
/// (26 Nov 2026: the 2004 game 3.6 GB for 17 maps, 11 armies and 30 battle sounds; the whole
/// 2005 game 5.1 GB for 24 maps, 12 armies and 35 sound banks), with a tenth more for safety. The
/// counts come from the installation check, so the estimate follows the game it prepares.
pub fn expected_bytes(family: GameFamily, counts: &serde_json::Value, enhanced_sound: bool) -> f64 {
    const MB: f64 = 1024. * 1024.;
    let (per_map, per_side, per_sound, plain_sound, once) = match family {
        GameFamily::Swbf1 => (56. * MB, 5. * MB, 85. * MB, 45. * MB, 50. * MB),
        GameFamily::Swbf2 => (37. * MB, 12. * MB, 117. * MB, 60. * MB, 15. * MB),
    };
    let count = |key: &str| counts[key].as_f64().unwrap_or(0.);
    let sound = count("sublevels") * if enhanced_sound { per_sound } else { plain_sound };
    1.1 * (once + count("maps") * per_map + count("sides") * per_side + sound)
}

/// Free bytes on the drive that holds `dir` (or its nearest existing parent), if the system says.
#[cfg(unix)]
pub fn free_bytes(dir: &Path) -> Option<f64> {
    let mut at = dir;
    while !at.exists() {
        at = at.parent()?;
    }
    let stat = rustix::fs::statvfs(at).ok()?;
    Some(stat.f_bavail as f64 * stat.f_frsize as f64)
}

/// Free bytes on the drive that holds `dir` (or its nearest existing parent), as Windows says it:
/// what this user may still write there. Without it a preparation on a nearly full drive ran
/// for minutes and stopped on the first file that did not fit, with nothing said beforehand.
#[cfg(not(unix))]
pub fn free_bytes(dir: &Path) -> Option<f64> {
    let existing = dir.ancestors().find(|parent| parent.exists())?;
    bfe_desktop::archive::free_space(existing).map(|bytes| bytes as f64)
}

/// Whether Battlefront Eternal can write in `dir`, made if missing: a small file is written and
/// removed. The error is the system's own.
pub fn can_write(dir: &Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(dir)?;
    let probe = dir.join(format!(".bfe-write-check-{}", std::process::id()));
    std::fs::write(&probe, b"")?;
    std::fs::remove_file(&probe)
}

/// A size as a player reads it: "1.4 GB", "650 MB".
pub fn size_text(bytes: f64) -> String {
    let gb = bytes / (1024. * 1024. * 1024.);
    if gb >= 1. {
        format!("{:.1} GB", gb)
    } else {
        format!("{:.0} MB", (bytes / (1024. * 1024.)).max(1.))
    }
}

/// Whether a preparation's output says it stopped because the disk was full.
pub fn ran_out_of_space(lines: &[String], error: Option<&str>) -> bool {
    let full = |text: &str| {
        let text = text.to_ascii_lowercase();
        text.contains("no space left on device")
            || text.contains("errno 28")
            || text.contains("os error 28")
            || text.contains("disk quota exceeded")
            || text.contains("not enough space on the disk")
    };
    error.is_some_and(full) || lines.iter().any(|line| full(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // A tree of an older generation this build plays plays as it is with no copy of the game
    // (a pack's), and with one it is brought up to date by itself at the start.
    /// The check before a preparation needs the drive's free space on every system the game runs
    /// on (Windows gave none: a nearly full drive was found out minutes into the work), also for
    /// a library folder that is not made yet.
    #[test]
    fn the_free_space_of_a_folder_not_made_yet_is_its_drives() {
        let missing = std::env::temp_dir().join(format!("bfe-free-{}", std::process::id())).join("not").join("made");
        assert!(!missing.exists());
        let free = free_bytes(&missing).expect("the system says how much is free");
        assert!(free > 0., "{free}");
        assert!(free_bytes(&std::env::temp_dir()).is_some());
    }

    #[test]
    fn an_older_playable_tree_plays_and_updates_when_the_game_is_found() {
        let copy = GameInstall { dir: "/games/swbf2".into(), family: GameFamily::Swbf2, source: "steam".into(), how: "Steam".into(), chosen: false };
        let pack_only = found_from(Some(Swbf2Record::Upgradable), Vec::new());
        assert!(pack_only.prepared && !pack_only.continues());
        let with_copy = found_from(Some(Swbf2Record::Upgradable), vec![copy.clone()]);
        assert!(!with_copy.prepared && with_copy.continues());
        let complete = found_from(Some(Swbf2Record::Complete), vec![copy.clone()]);
        assert!(complete.prepared && !complete.continues());
        let stopped = found_from(Some(Swbf2Record::Resumable), vec![copy]);
        assert!(!stopped.prepared && stopped.continues());
        assert!(!found_from(Some(Swbf2Record::Resumable), Vec::new()).prepared);
    }

    #[test]
    fn the_estimate_grows_with_the_game_it_prepares() {
        let two = json!({"maps": 2, "sides": 5, "sublevels": 2});
        let whole = json!({"maps": 24, "sides": 12, "sublevels": 35});
        // The whole 2005 game measured 5.1 GB: the estimate is within a fifth of it.
        let gb = expected_bytes(GameFamily::Swbf2, &whole, true) / (1024. * 1024. * 1024.);
        assert!((gb - 5.1).abs() < 1.0, "{gb}");
        let small = expected_bytes(GameFamily::Swbf2, &two, true);
        let large = expected_bytes(GameFamily::Swbf2, &whole, true);
        assert!(large > small * 5., "{small} {large}");
        assert!(expected_bytes(GameFamily::Swbf1, &whole, false) < expected_bytes(GameFamily::Swbf1, &whole, true));
    }

    #[test]
    fn a_full_disk_is_recognised_in_the_tools_words_and_the_systems() {
        let lines = vec!["OSError: [Errno 28] No space left on device: 'x.bin'".to_string()];
        assert!(ran_out_of_space(&lines, None));
        assert!(ran_out_of_space(&[], Some("write failed (os error 28)")));
        assert!(!ran_out_of_space(&["Preparation failed (exit 1). See the log.".into()], None));
    }

    #[test]
    fn a_stopped_2005_preparation_continues_while_its_copy_is_here() {
        let copy = GameInstall {
            dir: "/opt/example/swbf2".into(),
            family: GameFamily::Swbf2,
            source: "steam".into(),
            how: "your Steam library".into(),
            chosen: false,
        };
        let stopped = Swbf2Found { installs: vec![copy], prepared: false, resumable: true };
        assert!(stopped.continues());
        // Finished, never started, or its copy gone: the menu opens as before.
        assert!(!Swbf2Found { prepared: true, ..stopped.clone() }.continues());
        assert!(!Swbf2Found { resumable: false, ..stopped.clone() }.continues());
        assert!(!Swbf2Found { installs: Vec::new(), ..stopped }.continues());
    }

    #[test]
    fn sizes_read_as_a_player_reads_them() {
        assert_eq!(size_text(1.5 * 1024. * 1024. * 1024.), "1.5 GB");
        assert_eq!(size_text(650. * 1024. * 1024.), "650 MB");
        assert_eq!(size_text(10.), "1 MB");
    }

    #[test]
    fn a_read_only_folder_is_found_before_anything_is_prepared() {
        let root = std::env::temp_dir().join(format!("bfe-write-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(can_write(&root.join("game-data")).is_ok());
        assert!(std::fs::read_dir(root.join("game-data")).unwrap().next().is_none(), "the check leaves nothing behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = root.join("locked");
            std::fs::create_dir_all(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
            // A superuser writes anywhere: the refusal is only checked where the system gives one.
            if std::fs::write(locked.join("probe"), b"").is_err() {
                assert!(can_write(&locked.join("game-data")).is_err());
            }
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn found_where_reads_as_part_of_a_sentence() {
        let copy = |source: &str, how: &str| GameInstall {
            dir: "/opt/example".into(),
            family: GameFamily::Swbf2,
            source: source.into(),
            how: how.into(),
            chosen: false,
        };
        assert_eq!(found_where(&copy("steam", "your Steam library")), "in your Steam library");
        assert_eq!(found_where(&copy("chosen", "the folder you chose")), "in the folder you chose");
    }

    #[test]
    fn nothing_of_the_2005_game_is_looked_for_while_the_build_does_not_play_it() {
        let root = std::env::temp_dir().join(format!("bfe-find-swbf2-{}", std::process::id()));
        let found = find_swbf2(&root, None, Some(&root), "linux", &BTreeMap::new(), None);
        if !GameFamily::Swbf2.is_available() {
            assert_eq!(found, Swbf2Found::default());
        }
        assert!(!prepared_games(&root, None).any());
    }
}
