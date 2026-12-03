//! Saved folders that moved, pointed at their new places before a start reads them: a library
//! is never prepared again because a path changed (see [`bfe_desktop::moved`]).

use super::settings::AppSettingsStore;
use bfe_desktop::{
    discover::{inspect_install_for, GameInstall},
    moved,
};
use bfe_family::GameFamily;
use std::path::{Path, PathBuf};

/// Where a preparation started from a first start's screen writes when that screen was not
/// opened from the menu: the saved library when its folder holds one and takes new files (it is
/// continued or brought up to date in place, wherever the player keeps it: a drive of its own, a
/// folder they chose), else the default data folder. A saved library in a folder other than the
/// default one was otherwise prepared again from nothing in the default folder.
pub fn library_or_default(store: &AppSettingsStore) -> PathBuf {
    store
        .desktop
        .chosen_content_dir
        .as_deref()
        .or(store.desktop.content_dir.as_deref())
        .map(PathBuf::from)
        .filter(|dir| holds_library(dir) && super::games::can_write(dir).is_ok())
        .unwrap_or_else(|| store.paths.managed_content_dir.clone())
}

/// Whether `dir` holds a library of either game, finished or not.
fn holds_library(dir: &Path) -> bool {
    dir.join(".prepare.json").is_file()
        || super::startup::is_usable_content_dir(dir)
        || bfe_content::layout::family_dir(dir, GameFamily::Swbf2).is_dir()
}

/// Points each saved library folder and each saved copy of a game whose folder is gone at the
/// place it moved to, when that is found: under this user's home folder (a renamed user,
/// another computer), on another drive letter, and for the default data folder of another user
/// folder, this one's. A folder not found is left as saved (a drive that is not plugged in
/// comes back). The settings are saved only when something changed; returns whether it did.
pub fn repoint_saved(store: &mut AppSettingsStore, home: Option<&Path>, platform: &str) -> bool {
    let managed = store.paths.managed_content_dir.clone();
    let mut changed = false;
    let desktop = &mut store.desktop;
    for saved in [
        &mut desktop.chosen_content_dir,
        &mut desktop.content_dir,
        &mut desktop.found_content_dir,
        &mut desktop.preparing_content_dir,
    ] {
        let Some(old) = saved.clone().filter(|old| moved::gone(old)) else {
            continue;
        };
        let place = moved::find(&old, home, platform, holds_library).or_else(|| {
            (moved::default_data_folder(&old, &managed, platform) && holds_library(&managed)).then(|| managed.clone())
        });
        if let Some(place) = place {
            eprintln!("game content: the library saved at {old} is not there; it is at {} now", place.display());
            *saved = Some(place.to_string_lossy().into_owned());
            changed = true;
        }
    }
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        let Some(old) = store.desktop.game_dir_for(family).filter(|old| moved::gone(old)).map(str::to_owned) else {
            continue;
        };
        let found = moved::find(&old, home, platform, |dir| inspect_install_for(dir, family).is_some())
            .and_then(|dir| inspect_install_for(&dir, family));
        if let Some(found) = found {
            eprintln!("game content: the {} copy saved at {old} is not there; it is at {} now", family.as_str(), found.dir.display());
            store.desktop.set_game_dir_for(family, Some(found.dir.to_string_lossy().into_owned()));
            changed = true;
        }
    }
    if changed {
        save(store);
        // The folder this session opens follows the settings, as when they were read.
        let forced = std::env::var_os("BFE_CONTENT_DIR").filter(|dir| !dir.is_empty()).map(std::path::PathBuf::from);
        store.paths.content_root = bfe_desktop::paths::content_root(
            forced.as_deref(),
            store.desktop.chosen_content_dir.as_deref().map(Path::new),
            store.desktop.found_content_dir.as_deref().map(Path::new),
            &store.paths.user_data,
        );
    }
    changed
}

/// A saved copy of `family` whose folder is gone is taken to be the copy at the top of the store
/// search's list (`installs`: Steam, GOG, the other stores and the usual folders): the copy
/// moved there (reinstalled elsewhere, another computer). Saved quietly; nothing is asked.
/// Returns whether the saved copy changed.
pub fn adopt_found(store: &mut AppSettingsStore, family: GameFamily, installs: &[GameInstall]) -> bool {
    let Some(old) = store.desktop.game_dir_for(family).filter(|old| moved::gone(old)).map(str::to_owned) else {
        return false;
    };
    let Some(found) = installs.first() else {
        return false;
    };
    eprintln!("game content: the {} copy saved at {old} is not there; the copy at {} is used", family.as_str(), found.dir.display());
    store.desktop.set_game_dir_for(family, Some(found.dir.to_string_lossy().into_owned()));
    save(store);
    true
}

/// Saves the settings. Saving writes neither the found nor the preparing folder (the file keeps
/// them as they were) and reads the settings back: this start keeps them as they are now.
fn save(store: &mut AppSettingsStore) {
    let (found, preparing) = (store.desktop.found_content_dir.clone(), store.desktop.preparing_content_dir.clone());
    let _ = store.save_desktop();
    store.desktop.found_content_dir = found;
    store.desktop.preparing_content_dir = preparing;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_desktop::paths::DesktopPaths;
    use std::fs;
    use std::path::PathBuf;

    fn install_2004(root: &Path) {
        let lvl = root.join("GameData/Data/_LVL_PC");
        fs::create_dir_all(lvl.join("SIDE")).unwrap();
        fs::create_dir_all(lvl.join("Common/ENG")).unwrap();
        fs::write(lvl.join("SIDE/all.lvl"), "lvl").unwrap();
        fs::write(lvl.join("Common/ENG/common.lvl"), "lvl").unwrap();
    }

    fn store_in(user_data: &Path) -> AppSettingsStore {
        AppSettingsStore::load(DesktopPaths {
            user_data_dir: user_data.to_path_buf(),
            user_data: user_data.to_path_buf(),
            managed_content_dir: user_data.join("game-data"),
            content_root: user_data.join("game-data"),
            settings_file: user_data.join("desktop-settings.json"),
            player_settings_file: user_data.join("player-settings.json"),
            timings_file: user_data.join("prepare-timings.json"),
            prepare_log_file: user_data.join("logs").join("prepare.log"),
            update_root: None,
            project_root: user_data.to_path_buf(),
        })
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// The user folder and the games carried to a renamed user (or another computer): the
    /// settings still name the old places, all gone. Each is pointed at where it is now.
    #[test]
    fn settings_that_name_gone_folders_are_pointed_at_the_new_places() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("bfe-client-moved-{}-{nanos}", std::process::id()));
        let platform = super::super::settings::current_platform_str();
        let (old_home, new_home) = (root.join("home").join("old"), root.join("home").join("new"));
        let user_data = new_home.join("data").join("Battlefront Eternal");
        let managed = user_data.join("game-data");
        fs::create_dir_all(managed.join("common")).unwrap();
        fs::write(managed.join("common/common.json"), b"{}").unwrap();
        install_2004(&new_home.join("Games").join("SWBF"));
        let old_data = text(&old_home.join("data").join("Battlefront Eternal").join("game-data"));
        let gone_bf2 = text(&root.join("unplugged").join("bf2"));
        let settings = serde_json::json!({
            "chosenContentDir": old_data, "contentDir": old_data, "foundContentDir": old_data,
            "gameDir": text(&old_home.join("Games").join("SWBF")),
            "games": {"swbf2": {"gameDir": gone_bf2}},
        });
        fs::write(user_data.join("desktop-settings.json"), settings.to_string()).unwrap();
        let mut store = store_in(&user_data);

        assert!(repoint_saved(&mut store, Some(&new_home), platform));
        let library = Some(text(&managed));
        assert_eq!(store.desktop.chosen_content_dir, library);
        assert_eq!(store.desktop.content_dir, library);
        assert_eq!(store.desktop.found_content_dir, library);
        assert_eq!(store.paths.content_root, bfe_desktop::paths::normalize_lexical(&managed));
        let swbf1 = inspect_install_for(&new_home.join("Games").join("SWBF"), GameFamily::Swbf1).unwrap().dir;
        assert_eq!(store.desktop.game_dir_for(GameFamily::Swbf1), Some(text(&swbf1).as_str()));
        // A copy not found is left as saved: the drive may be plugged in again.
        assert_eq!(store.desktop.game_dir_for(GameFamily::Swbf2), Some(gone_bf2.as_str()));
        // Saved for the next start.
        let mut reopened = store_in(&user_data);
        assert_eq!(reopened.desktop.chosen_content_dir, library);
        assert_eq!(reopened.desktop.game_dir_for(GameFamily::Swbf1), Some(text(&swbf1).as_str()));

        // The store search's copy is taken for a saved copy that is gone, quietly.
        let found = |dir: PathBuf| GameInstall { dir, family: GameFamily::Swbf2, source: "steam".into(), how: "Steam".into(), chosen: false };
        let steam = root.join("steam").join("bf2");
        assert!(!adopt_found(&mut reopened, GameFamily::Swbf2, &[]));
        assert!(adopt_found(&mut reopened, GameFamily::Swbf2, &[found(steam.clone())]));
        assert_eq!(store_in(&user_data).desktop.game_dir_for(GameFamily::Swbf2), Some(text(&steam).as_str()));
        // A saved copy that is there is never replaced.
        fs::create_dir_all(&steam).unwrap();
        assert!(!adopt_found(&mut reopened, GameFamily::Swbf2, &[found(root.join("gog"))]));
        assert_eq!(reopened.desktop.game_dir_for(GameFamily::Swbf2), Some(text(&steam).as_str()));
        let _ = fs::remove_dir_all(&root);
    }

    /// A preparation from a first start's screen continues the saved library where it is (a
    /// drive of its own, here after its letter changed), not a new one in the default folder.
    #[test]
    fn a_preparation_continues_the_saved_library_where_the_player_keeps_it() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("bfe-client-library-{}-{nanos}", std::process::id()));
        let user_data = root.join("user");
        fs::create_dir_all(&user_data).unwrap();
        let own = root.join("drive-f").join("BFE").join("game-data");
        let write = |chosen: &Path| {
            fs::write(user_data.join("desktop-settings.json"), serde_json::json!({"chosenContentDir": text(chosen)}).to_string()).unwrap();
            store_in(&user_data)
        };
        // Nothing there yet: a new library goes to the default folder.
        assert_eq!(library_or_default(&write(&own)), user_data.join("game-data"));
        // A 2005 library there (its tree, finished or not), or a 2004 one (its record): continued there.
        fs::create_dir_all(own.join("swbf2").join(".content")).unwrap();
        assert_eq!(library_or_default(&write(&own)), own);
        fs::remove_dir_all(own.join("swbf2")).unwrap();
        fs::write(own.join(".prepare.json"), b"{}").unwrap();
        assert_eq!(library_or_default(&write(&own)), own);
        // No saved library: the default folder.
        fs::write(user_data.join("desktop-settings.json"), b"{}").unwrap();
        assert_eq!(library_or_default(&store_in(&user_data)), user_data.join("game-data"));
        let _ = fs::remove_dir_all(&root);
    }

    /// A library chosen in a folder of its own that is gone and found nowhere stays as saved:
    /// the default data folder is not taken for it.
    #[test]
    fn a_chosen_library_found_nowhere_is_left_as_saved() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("bfe-client-moved-own-{}-{nanos}", std::process::id()));
        let user_data = root.join("user");
        let managed = user_data.join("game-data");
        fs::create_dir_all(managed.join("common")).unwrap();
        fs::write(managed.join("common/common.json"), b"{}").unwrap();
        let own = text(&root.join("unplugged").join("My Battlefront Library"));
        fs::write(user_data.join("desktop-settings.json"), serde_json::json!({"chosenContentDir": own}).to_string()).unwrap();
        let mut store = store_in(&user_data);
        assert!(!repoint_saved(&mut store, Some(&root.join("home")), super::super::settings::current_platform_str()));
        assert_eq!(store.desktop.chosen_content_dir.as_deref(), Some(own.as_str()));
        let _ = fs::remove_dir_all(&root);
    }
}
