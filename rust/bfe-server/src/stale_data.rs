//! Tells a server's owner that its prepared game data, or a mod that is on, was made by an
//! older version than this server's. Such a server starts and plays, but a player with current
//! data sits out on every map that changed since, and only the player was told why.

use std::path::{Path, PathBuf};

use bfe_content::layout::SWBF2_PREPARE_STATE_FILE;
use bfe_content::mods::{enabled_records, swbf2_prepared_generation, ModRecord};
use bfe_content::prepare::{checkout_content_version, read_prepare_state};
use bfe_family::GameFamily;
use serde_json::Value;

use crate::config::{library_of, rotation_family, ServerConfig};
use crate::mods_cli::toolchain;

/// What the receipt of a game's prepared data tells: whether a part of it is older than this
/// version's tools make, and the game copy it was made from. None where there is no receipt or
/// it names no generation (a library copied without it): then nothing is known, and nothing is said.
fn receipt(library: &Path, second: &Path, family: GameFamily) -> Option<(bool, Option<PathBuf>)> {
    let (old, game) = match family {
        GameFamily::Swbf1 => {
            let made = read_prepare_state(Some(library))?;
            let now = checkout_content_version().ok()?;
            let parts = [(made.map_import_version, now.maps), (made.muzzle_version, now.sides), (made.common_version, now.common)];
            if parts.iter().all(|(made, _)| made.is_none()) {
                return None;
            }
            (parts.iter().any(|(made, now)| made.is_some_and(|made| made < *now)), made.game)
        }
        GameFamily::Swbf2 => {
            let text = bfe_content::files::read_file(&second.join(SWBF2_PREPARE_STATE_FILE), 64 << 20).ok()?;
            let made: Value = serde_json::from_slice(&text).ok()?;
            let generation = u32::try_from(made["swbf2Version"].as_u64()?).ok()?;
            (generation < swbf2_prepared_generation(), made["game"].as_str().map(String::from))
        }
    };
    // The receipt names `<installation>/GameData/Data/_LVL_PC`.
    let game = game.map(PathBuf::from).and_then(|data| data.ancestors().nth(3).map(Path::to_path_buf)).filter(|dir| dir.join("GameData").is_dir());
    Some((old, game))
}

/// This server program as a shell takes it (its own path, so the printed command runs
/// from any folder, not only where a bare `bfeserver` is found).
fn server_word() -> String {
    std::env::current_exe().map_or_else(|_| "bfeserver".to_string(), |exe| word(&exe))
}

/// `path` as a shell takes it.
fn word(path: &Path) -> String {
    let text = path.display().to_string();
    // A backslash is a folder break on Windows and an escape everywhere else.
    let plain = |c: char| c.is_alphanumeric() || "/._-:".contains(c) || (cfg!(windows) && c == '\\');
    match text.chars().all(plain) {
        true => text,
        false if cfg!(windows) => format!("\"{text}\""),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

fn game_word(game: Option<&Path>, family: GameFamily) -> String {
    game.map_or_else(|| format!("\"<folder of your {} installation>\"", family.title()), word)
}

/// The command that brings the data of `family` in `data` up to date, with this server's own tools.
fn prepare_command(data: &Path, family: GameFamily, game: Option<&Path>) -> String {
    let paths = toolchain().map(|tools| bfe_desktop::prepare::toolchain_paths(&tools));
    let (python, script) = paths.map_or_else(
        || ("python3".to_string(), "<server folder>/tools/prepare_server.py".to_string()),
        |paths| (word(&paths.python), word(&paths.tools.join("prepare_server.py"))),
    );
    format!("{python} {script} prepare --game {} --data {} --server {}", game_word(game, family), word(data), server_word())
}

fn told_mod(record: &ModRecord, mods: &Path, game: Option<&Path>, state: Option<&Path>) -> Option<String> {
    let family = record.game;
    let effect = if record.needs_swbf2_refresh() {
        format!("{} is played without any mods until it is updated.", family.title())
    } else if record.gameplay_outdated(mods) {
        "It is still played, but a player whose copy is current may have to sit out.".to_string()
    } else {
        return None;
    };
    let state = state.map_or_else(String::new, |dir| format!(" --dir {}", word(dir)));
    Some(format!(
        "the mod {} ({}) was prepared by an older version. {effect} To update it, stop this server, update {} first if it is named here too, run this with this server's data settings, then start the server again: {}{state} mods prepare {} --game {}",
        record.name, record.id, family.title(), server_word(), record.id, game_word(game, family)
    ))
}

/// One notice for each game of the rotation whose data is older than this version's, then one for
/// each mod that is on for those games and is. Reads the receipts and the mods' records only.
/// `state` is the server's state folder, named in a mod's command (`--dir`) when known.
pub fn notices(config: &ServerConfig, state: Option<&Path>) -> Vec<String> {
    let (mut games, mut told) = (Vec::new(), Vec::new());
    for entry in &config.rotation {
        let family = rotation_family(entry);
        if !games.iter().any(|(known, _)| *known == family) {
            let receipt = library_of(&config.data, family).ok().and_then(|(root, _, second)| receipt(&root, &second, family));
            games.push((family, receipt));
        }
    }
    for (family, receipt) in &games {
        if let Some((true, game)) = receipt {
            let data = std::path::absolute(&config.data).unwrap_or_else(|_| PathBuf::from(&config.data));
            told.push(format!(
                "the {} game data was prepared by an older version. The server runs, but players with current data have to sit out on every map that changed since. To update the data, stop this server, run this, then start it again: {}",
                family.title(), prepare_command(&data, *family, game.as_deref())
            ));
        }
    }
    let mods = config.mods_path();
    for (family, receipt) in &games {
        let game = receipt.as_ref().and_then(|(_, game)| game.as_deref());
        told.extend(enabled_records(&mods, *family, None).iter().filter_map(|record| told_mod(record, &mods, game, state)));
    }
    told
}

/// [`notices`], each written to the log.
pub fn warn(config: &ServerConfig, state: &Path) -> Vec<String> {
    let told = notices(config, Some(state));
    for line in &told {
        eprintln!("bfeserver: warning: {line}");
    }
    told
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_path_is_quoted_as_the_shell_of_this_platform_takes_it() {
        assert_eq!(word(Path::new("/plain/path-1.2")), "/plain/path-1.2");
        if cfg!(windows) {
            assert_eq!(word(Path::new(r"C:\Games\Battlefront II")), r#""C:\Games\Battlefront II""#);
        } else {
            assert_eq!(word(Path::new("/a b/c'd")), r"'/a b/c'\''d'");
            assert_eq!(word(Path::new(r"/a\b/c")), r"'/a\b/c'", "an escape is not a folder break here");
        }
    }

    #[test]
    fn older_data_is_named_with_the_command_that_updates_it() {
        let root = std::env::temp_dir().join(format!("bfe-stale data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (data, games) = (root.join("data"), root.join("games"));
        let now = checkout_content_version().unwrap();
        let second = swbf2_prepared_generation();
        for game in ["one", "two"] {
            fs::create_dir_all(games.join(game).join("GameData/Data/_LVL_PC")).unwrap();
        }
        let from = |game: &str| games.join(game).join("GameData/Data/_LVL_PC").display().to_string().replace('\\', "\\\\");
        put(data.join("version.json"), "{}");
        put(data.join("maps/nab2/map.json"), "{}");
        put(data.join("swbf2/.content/maps/tat3/map.json"), "{}");
        let write = |maps: u32, sides: u32, generation: u32| {
            put(data.join(".prepare.json"), &format!(
                r#"{{"version":2,"mapImportVersion":{maps},"muzzleVersion":{sides},"commonVersion":{},"complete":true,"game":"{}"}}"#, now.common, from("one")));
            put(data.join("swbf2/.content").join(SWBF2_PREPARE_STATE_FILE), &format!(r#"{{"swbf2Version":{generation},"game":"{}"}}"#, from("two")));
        };
        let config = |rotation: &[&str]| ServerConfig {
            data: data.to_string_lossy().into_owned(), rotation: rotation.iter().map(|s| s.to_string()).collect(), ..ServerConfig::default()
        };
        let both = config(&["swbf1/nab2:rep:conquest", "swbf2/tat3:gcw:con", "swbf2/tat3:cw:con"]);
        write(now.maps, now.sides, second);
        assert!(notices(&both, None).is_empty(), "current data is not named");
        write(now.maps - 1, now.sides, second - 1);
        let told = notices(&both, None);
        assert_eq!(told.len(), 2, "{told:?}");
        for (line, title, game) in [(&told[0], "Battlefront (2004)", "one"), (&told[1], "Battlefront II (2005)", "two")] {
            assert!(line.starts_with(&format!("the {title} game data was prepared by an older version.")), "{line}");
            assert!(line.contains("prepare_server.py prepare --game ") && line.contains(&word(&games.join(game))), "{line}");
            assert!(line.contains(&format!("--data {}", word(&data))), "{line}");
        }
        // Only the games this server plays, and each part of the 2004 data by itself.
        assert_eq!(notices(&config(&["swbf2/tat3:gcw:con"]), None), told[1..]);
        write(now.maps, now.sides - 1, second);
        assert_eq!(notices(&both, None), told[..1]);
        // Without a receipt, or one that names no generation, nothing is known.
        fs::remove_file(data.join(".prepare.json")).unwrap();
        put(data.join("swbf2/.content").join(SWBF2_PREPARE_STATE_FILE), "{}");
        assert!(notices(&both, None).is_empty());
        // A copy of the game that is gone is asked for in words.
        write(now.maps - 1, now.sides, second);
        fs::remove_dir_all(&games).unwrap();
        assert!(notices(&both, None)[0].contains("--game \"<folder of your Battlefront (2004) installation>\""));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_mod_prepared_by_an_older_version_is_named_while_it_is_on() {
        use bfe_content::mods::{ModState, MOD_RECORD_FILE, MOD_STATE_FILE, SWBF2_LAYOUT_GENERATION};
        let root = std::env::temp_dir().join(format!("bfe-stale-mod-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let config = ServerConfig {
            data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/tat3:gcw:con".into()], ..ServerConfig::default()
        };
        let enable = |on: bool| {
            let mut state = ModState::default();
            state.default.enabled = if on { vec!["quarry".into()] } else { Vec::new() };
            put(root.join("mods").join(MOD_STATE_FILE), &serde_json::to_string(&state).unwrap());
        };
        let record = |generation: u32| put(root.join("mods/quarry").join(MOD_RECORD_FILE), &serde_json::json!({
            "schema": 1, "id": "quarry", "name": "The Quarry", "version": "1.0", "authors": ["Invented Author"], "game": "swbf2",
            "kinds": ["map"], "archiveBytes": 1, "description": "", "addonDirs": ["QQ1"], "dataRoots": ["."], "missions": [], "replaces": [],
            "problems": [], "preparedGeneration": generation, "preparedBytes": 1, "installedAt": "2026-01-01"
        }).to_string());
        enable(true);
        record(swbf2_prepared_generation());
        assert!(notices(&config, Some(&root)).is_empty());
        record(SWBF2_LAYOUT_GENERATION);
        let told = notices(&config, Some(&root));
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("the mod The Quarry (quarry) was prepared by an older version. It is still played"), "{told:?}");
        assert!(told[0].contains(&format!("{} --dir {} mods prepare quarry --game ", server_word(), word(&root))), "{told:?}");
        record(SWBF2_LAYOUT_GENERATION - 1);
        assert!(notices(&config, Some(&root))[0].contains("Battlefront II (2005) is played without any mods"));
        enable(false);
        assert!(notices(&config, Some(&root)).is_empty(), "a mod that is off is not played");
        let _ = fs::remove_dir_all(root);
    }
}
