//! Unit and integration tests for `bfe-desktop`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};

use bfe_desktop::archive::{
    export_content, export_content_for, import_content, import_content_for,
    import_content_with_progress, inspect_archive, read_zip_entries, relocate_preparation,
    relocate_preparation_for, safe_path, RECEIPT_NAME,
};
use bfe_desktop::discover::{
    diagnose_unrecognized_folder, find_content, find_content_for, find_game_install,
    find_game_install_for, find_game_installs, find_game_installs_for, find_gog_install,
    find_gog_install_for, find_steam_install, find_steam_install_for, inspect_any_install,
    inspect_content, inspect_content_for, inspect_install, inspect_install_for, installed_add_ons,
    parse_gog_registry, parse_gog_registry_for, parse_heroic_installed, parse_heroic_installed_for,
    parse_install_dir, parse_library_folders, parse_nile_installed_for,
    parse_pc_install_registry_for, resolve_chosen_install, search_content, steam_libraries,
    FindContentOptions, FindGameOptions, SearchContentOptions, BF1_STEAM_APP, BF2_STEAM_APP,
};
use bfe_family::GameFamily;
use bfe_desktop::launch::{settle_with, SettleOptions};
use bfe_desktop::paths::{
    content_candidates, default_prepared_dir, parse_content_arg, ContentCandidateEnv,
};
use bfe_desktop::prepare::{
    apply_event, checkout_content_version, clear_prepared_for,
    create_snapshot, estimate, parse_content_version, plan_estimate, prepared_content_current,
    prepared_for, prepared_from, prepared_from_for, prepared_summary, read_content_version,
    read_prepare_state_for, record_timing, resolve_startup_content, tool_env, toolchain_paths,
    ContentVersion, PlanCounts, PrepareFailureRecord, PrepareState, PrepareStateExtras,
    PrepareStep, StartupMode, StepTimings, ToolEnvOptions, ToolchainOptions, WantedPrepareOptions,
};
use bfe_desktop::presence::activity::{
    format_discord_activity, format_steam_rich_presence, normalize_presence_state, RawPresenceInput,
};
use bfe_desktop::presence::discord::{
    candidate_ipc_paths, decode_frames, encode_frame, MAX_FRAME_BYTES, OP_FRAME, OP_HANDSHAKE,
};
use bfe_desktop::presence::PresenceController;
use bfe_desktop::settings::{
    DesktopSettings, PlayerSettingsPatch, PlayerSettingsStore, PreparationRecord,
    PresenceSettingsRecord, SettingsPatch, SettingsStore, SteamSettingsRecord,
};
use bfe_desktop::steam::client::{
    decide_steam_relaunch, find_overlay_library, launched_under_steam, prepare_steam_environment,
};
use bfe_desktop::steam::shortcut::{
    ensure_steam_shortcut, inspect_steam_shortcut, resolve_executable_target, upsert_shortcut_in_list,
    ResolveTargetOptions, ShortcutTarget, SHORTCUT_NAME,
};
use bfe_desktop::steam::vdf::{
    compute_shortcut_app_id, compute_shortcut_game_id, parse_shortcuts_vdf,
    serialize_shortcuts_vdf, ShortcutEntry,
};
use bfe_desktop::update::feed::{
    decode_and_validate_manifest, encode_zstd_store_frame, join_url, verify_envelope,
    ChannelPayload, ChannelPlatformEntry, ChannelRelease, ManifestFileEntry, PlatformManifest,
    SignedChannelEnvelope,
};
use bfe_desktop::update::handoff::{check_and_install, CheckOutcome, UpdaterContext};
use bfe_desktop::update::install::InstallProgress;
use bfe_desktop::update::keys::{
    encode_spki_pem, key_id_from_verifying_key, KEYS, PRODUCTION_KEY_ID,
};
use bfe_desktop::update::state::{
    choose_launch, collect, installed_versions, read_state, record_attempt, record_healthy,
    versions_dir, INSTALL_RECORD, MAX_ATTEMPTS,
};
use bfe_desktop::update::tree::{safe_relative_path, sha256_bytes};
use bfe_desktop::update::version::{compare_versions, is_newer_version, parse_version};
use sha2::{Digest, Sha256};

/// Scoped temporary directory that cleans itself up on drop.
///
/// Combines a caller-supplied `prefix`, the current process ID, and 6 bytes of
/// cryptographic randomness so parallel test threads never collide.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Creates a new temporary directory with the given prefix.
    fn new(prefix: &str) -> Self {
        // Sample 6 random bytes via `getrandom` to build a unique directory suffix.
        let mut rand_bytes = [0u8; 6];
        let _ = getrandom::getrandom(&mut rand_bytes);
        let mut hex = String::with_capacity(12);
        for b in rand_bytes {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{:02x}", b);
        }
        let path = std::env::temp_dir().join(format!(
            "bfe-test-{}-{}-{}",
            prefix,
            std::process::id(),
            hex
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    /// Returns the filesystem path of the temporary directory.
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    /// Recursively removes the temporary directory when the guard goes out of scope.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Creates a synthetic prepared content fixture matching `tools/content-version.json`.
///
/// Writes `common/common.json`, `sides/all/manifest.json`, `<root>/maps/<id>/scene.json`
/// for each map in `maps`, and a `.prepare.json` state record whose generation numbers
/// match `checkout_content_version()` when `current` is true.
fn make_content(root: &Path, maps: &[&str], current: bool, game: Option<&Path>) {
    // Load the shared generation numbers from `tools/content-version.json` rather than literals.
    let ver = checkout_content_version().expect("checkout content-version.json must parse");
    fs::create_dir_all(root.join("common")).unwrap();
    fs::write(root.join("common/common.json"), "{\"ok\":true}\n").unwrap();
    fs::create_dir_all(root.join("sides/all")).unwrap();
    fs::write(root.join("sides/all/manifest.json"), "{\"units\":[]}\n").unwrap();
    // Create one `<root>/maps/<id>/scene.json` per requested map ID.
    for map in maps {
        let mdir = root.join("maps").join(map);
        fs::create_dir_all(&mdir).unwrap();
        fs::write(mdir.join("scene.json"), format!("{{\"id\":\"{}\"}}\n", map)).unwrap();
        // The earlier build importer treats `maps/<id>/map.json` as the proof of a playable map.
        fs::write(mdir.join("map.json"), format!("{{\"id\":\"{}\"}}\n", map)).unwrap();
    }
    // Write `.prepare.json` with either the current `ver.state` or an outdated `1`.
    let state = json!({
        "version": if current { ver.state } else { 1 },
        "mapImportVersion": ver.maps,
        "muzzleVersion": ver.sides,
        "commonVersion": ver.common,
        "complete": true,
        "game": game.map(|g| g.join("GameData").join("Data").join("_LVL_PC").to_string_lossy().into_owned()),
        "addOns": [],
        "failed": [],
        "skipped": [],
    });
    fs::write(
        root.join(".prepare.json"),
        format!("{}\n", serde_json::to_string_pretty(&state).unwrap()),
    )
    .unwrap();
}

/// Creates a synthetic Star Wars Battlefront (2004) install directory with `SIDE`
/// and `Common/ENG/common.lvl`.
///
/// When `lowercase` is true, creates `gamedata/data/_lvl_pc/side` and `common/eng/COMMON.LVL`
/// to exercise case-insensitive path traversal on Linux/macOS filesystems.
fn make_install(root: &Path, lowercase: bool) {
    // Support both standard mixed-case (`GameData/Data/_LVL_PC`) and all-lowercase layouts.
    let lvl = if lowercase {
        root.join("gamedata/data/_lvl_pc")
    } else {
        root.join("GameData/Data/_LVL_PC")
    };
    let side = lvl.join(if lowercase { "side" } else { "SIDE" });
    let common = lvl.join(if lowercase {
        "common/eng"
    } else {
        "Common/ENG"
    });
    fs::create_dir_all(&side).unwrap();
    fs::create_dir_all(&common).unwrap();
    fs::write(side.join("all.lvl"), "lvl").unwrap();
    fs::write(
        common.join(if lowercase {
            "COMMON.LVL"
        } else {
            "common.lvl"
        }),
        "lvl",
    )
    .unwrap();
}

/// Creates a synthetic Star Wars Battlefront II (2005) install directory with
/// `GameData/BattlefrontII.exe` and root `.lvl` files under `GameData/data/_lvl_pc/`.
fn make_swbf2_install(root: &Path, mixed_case: bool) {
    let gamedata = root.join(if mixed_case { "GAMEDATA" } else { "GameData" });
    let lvl = gamedata.join(if mixed_case {
        "Data/_LVL_PC"
    } else {
        "data/_lvl_pc"
    });
    fs::create_dir_all(lvl.join(if mixed_case { "SIDE" } else { "side" })).unwrap();
    fs::create_dir_all(lvl.join("load")).unwrap();
    fs::create_dir_all(lvl.join("sound")).unwrap();
    fs::create_dir_all(lvl.join("movies")).unwrap();
    fs::write(
        gamedata.join(if mixed_case {
            "battlefrontii.exe"
        } else {
            "BattlefrontII.exe"
        }),
        "exe",
    )
    .unwrap();
    for name in ["common.lvl", "core.lvl", "mission.lvl", "ingame.lvl", "shell.lvl"] {
        let fname = if mixed_case {
            name.to_ascii_uppercase()
        } else {
            name.to_string()
        };
        fs::write(lvl.join(fname), "lvl").unwrap();
    }
    fs::write(
        lvl.join(if mixed_case { "SIDE" } else { "side" })
            .join("rep.lvl"),
        "lvl",
    )
    .unwrap();
}

/// Creates a synthetic `GameData/AddOn/<id>` directory with `Data/_LVL_PC` and
/// (when `valid` is true) `addme.script`.
fn make_add_on(root: &Path, id: &str, valid: bool) {
    // Every valid SWBF1 add-on has both `Data/_LVL_PC` and `addme.script`.
    let dir = root.join("GameData/AddOn").join(id);
    fs::create_dir_all(dir.join("Data/_LVL_PC")).unwrap();
    if valid {
        fs::write(dir.join("addme.script"), "ucfb").unwrap();
    }
}

// ---------------------------------------------------------------------------
// 1. Discover tests (ports the desktop host)
// ---------------------------------------------------------------------------

/// Verifies `inspect_content` and `find_content` prefer the candidate with the largest map count.
///
/// Mirrors `findContent` ranking behavior in the desktop host:
/// when two `likely` content directories are both valid, the one with more
/// prepared `maps/<id>/scene.json` entries wins.
#[test]
fn discover_validates_prepared_content_and_prefers_richest_map_set() {
    let tmp = TempDir::new("discover-content");
    let partial = tmp.path().join("partial");
    let full = tmp.path().join("full");
    // Build a 1-map directory (`partial`) and a 3-map directory (`full`).
    make_content(&partial, &["bes1a"], true, None);
    make_content(&full, &["bes1a", "bes2a", "tat1i"], true, None);

    // Non-existent directories return None; likely directories pick the richer map set.
    assert_eq!(inspect_content(&tmp.path().join("missing")), None);
    let found = find_content(&FindContentOptions {
        explicit: vec![],
        likely: vec![partial, full.clone()],
        home: None,
        search: false,
    })
    .expect("should find content");
    assert_eq!(found.dir, full);
    assert_eq!(found.source.as_deref(), Some("found"));
    assert_eq!(found.maps, vec!["bes1a", "bes2a", "tat1i"]);
}

/// Verifies `search_content` traverses nested project folders while skipping `SKIP_DIRS` (`node_modules`).
///
/// Mirrors the bounded recursive directory search test in the desktop host.
#[test]
fn discover_searches_home_folder_within_depth_and_skips_heavy_dirs() {
    let tmp = TempDir::new("discover-search");
    let nested = tmp.path().join("Projects").join("bf1").join("content");
    let ignored = tmp.path().join("node_modules").join("bf1").join("content");
    // Create a 2-map folder under `Projects/` and a 4-map folder inside `node_modules/`.
    make_content(&nested, &["bes2a", "kam1c"], true, None);
    make_content(&ignored, &["bes1a", "bes2a", "End1a", "tat1i"], true, None);

    // Even though `ignored` has more maps, `node_modules` is in `SKIP_DIRS` so `nested` wins.
    let found = search_content(tmp.path(), &SearchContentOptions::default())
        .expect("should find nested content");
    assert_eq!(found.dir, nested);
}

/// Verifies `inspect_install_for` validates 2004 and 2005 installs case-insensitively
/// and keeps the two validators mutually exclusive.
#[test]
fn discover_validates_classic_swbf1_installs_case_insensitively() {
    let tmp = TempDir::new("discover-install");
    let win_install = tmp.path().join("swbf1");
    let linux_install = tmp.path().join("swbf1-lower");
    let swbf2_install = tmp.path().join("swbf2");
    let swbf2_mixed = tmp.path().join("swbf2-mixed");

    // Standard mixed-case Windows layout and all-lowercase Linux/Wine layout both pass as swbf1.
    make_install(&win_install, false);
    make_install(&linux_install, true);
    // Genuine 2005 installs place `BattlefrontII.exe` in `GameData/` and root `.lvl` files
    // directly under `GameData/data/_lvl_pc/`.
    make_swbf2_install(&swbf2_install, false);
    make_swbf2_install(&swbf2_mixed, true);

    assert_eq!(inspect_install(&win_install).unwrap().dir, win_install);
    assert_eq!(inspect_install(&win_install).unwrap().family, GameFamily::Swbf1);
    assert_eq!(inspect_install(&linux_install).unwrap().dir, linux_install);
    assert_eq!(inspect_install(&swbf2_install), None);
    assert_eq!(inspect_install(&swbf2_mixed), None);

    // 2005 installs pass the swbf2 validator and fail the swbf1 validator; 2004 installs
    // fail the swbf2 validator.
    assert_eq!(
        inspect_install_for(&swbf2_install, GameFamily::Swbf2)
            .unwrap()
            .family,
        GameFamily::Swbf2
    );
    assert_eq!(
        inspect_install_for(&swbf2_mixed, GameFamily::Swbf2)
            .unwrap()
            .dir,
        swbf2_mixed
    );
    assert_eq!(inspect_install_for(&win_install, GameFamily::Swbf2), None);
    assert_eq!(inspect_install_for(&linux_install, GameFamily::Swbf2), None);
    assert_eq!(
        inspect_any_install(&swbf2_install).unwrap().family,
        GameFamily::Swbf2
    );
    assert_eq!(
        inspect_any_install(&win_install).unwrap().family,
        GameFamily::Swbf1
    );
}

/// Verifies `inspect_install` accepts a copy in any language: the shared archive is in a
/// folder named for the copy's language, which `tools/zero_language.py` chooses and names.
#[test]
fn discover_accepts_a_copy_in_any_language() {
    let tmp = TempDir::new("discover-language");
    // A copy with these files under `GameData/Data/_LVL_PC`, beside `SIDE`.
    let copy = |name: &str, files: &[&str]| {
        let root = tmp.path().join(name);
        let lvl = root.join("GameData/Data/_LVL_PC");
        fs::create_dir_all(lvl.join("SIDE")).unwrap();
        for file in files {
            fs::create_dir_all(lvl.join(file).parent().unwrap()).unwrap();
            fs::write(lvl.join(file), "lvl").unwrap();
        }
        root
    };

    let french = copy("french", &["Common/FRE/common.lvl", "Shell/FRE/shell.lvl"]);
    // One folder renamed to ENG by hand and the other not.
    let half_renamed = copy("half", &["Common/ENG/common.lvl", "Shell/FRE/shell.lvl"]);
    let small_letters = copy("small", &["Common/fre/COMMON.LVL", "Shell/fre/shell.lvl"]);
    let several = copy("several", &["Common/GER/common.lvl", "Common/SPA/common.lvl"]);
    // A language folder with nothing in it is not the game.
    let empty = copy("empty", &["Shell/FRE/shell.lvl"]);
    fs::create_dir_all(empty.join("GameData/Data/_LVL_PC/Common/FRE")).unwrap();

    for root in [&french, &half_renamed, &small_letters, &several] {
        assert_eq!(inspect_install(root).map(|found| found.dir), Some(root.clone()));
    }
    assert_eq!(inspect_install(&empty), None);
}

/// Verifies `installed_add_ons` returns sorted lowercase IDs for valid `AddOn/<id>` folders.
///
/// Mirrors `installedAddOns` in the desktop host.
#[test]
fn discover_finds_valid_addon_campaigns_sorted_by_id() {
    let tmp = TempDir::new("discover-addons");
    make_install(tmp.path(), false);
    // `TAT3` and `jabba` have `addme.script`; `broken` is missing `addme.script` and must be skipped.
    make_add_on(tmp.path(), "TAT3", true);
    make_add_on(tmp.path(), "jabba", true);
    make_add_on(tmp.path(), "broken", false);

    assert_eq!(installed_add_ons(tmp.path()), vec!["jabba", "tat3"]);
}

/// Verifies `parse_library_folders` and `parse_install_dir` extract paths from Valve VDF/ACF text.
///
/// Mirrors the VDF/ACF parser tests in the desktop host.
#[test]
fn discover_parses_steam_libraryfolders_and_appmanifest() {
    // Double-escaped Windows paths in `libraryfolders.vdf` must unescape to single backslashes.
    let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
    assert_eq!(
        parse_library_folders(vdf),
        vec![
            "C:\\Program Files (x86)\\Steam".to_string(),
            "D:\\SteamLibrary".to_string()
        ]
    );

    // Valve `appmanifest_1058020.acf` stores the install folder leaf under `"installdir"`.
    let acf = r#"
"AppState"
{
    "appid"     "1058020"
    "name"      "Star Wars Battlefront (Classic, 2004)"
    "installdir"    "Star Wars Battlefront (Classic, 2004)"
}
"#;
    assert_eq!(
        parse_install_dir(acf).as_deref(),
        Some("Star Wars Battlefront (Classic, 2004)")
    );
}

/// Verifies `steam_libraries` and `find_steam_install` follow secondary library roots in `libraryfolders.vdf`.
///
/// Mirrors the multi-library Steam discovery test in the desktop host.
#[test]
fn discover_finds_steam_install_across_secondary_libraries() {
    let tmp = TempDir::new("discover-steam");
    let primary = tmp.path().join("Steam");
    let secondary = tmp.path().join("SteamLibrary");
    let game = secondary
        .join("steamapps/common")
        .join("Star Wars Battlefront (Classic, 2004)");

    fs::create_dir_all(primary.join("steamapps")).unwrap();
    fs::create_dir_all(secondary.join("steamapps")).unwrap();
    make_install(&game, false);

    // Point `primary/steamapps/libraryfolders.vdf` at `secondary`, where `appmanifest_1058020.acf` lives.
    let escaped = secondary.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        primary.join("steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} }}\n",
            escaped
        ),
    )
    .unwrap();
    fs::write(
        secondary
            .join("steamapps")
            .join(format!("appmanifest_{}.acf", BF1_STEAM_APP)),
        "\"AppState\" { \"installdir\" \"Star Wars Battlefront (Classic, 2004)\" }\n",
    )
    .unwrap();

    // `steam_libraries` must include both `primary` and the referenced `secondary` library.
    let libs = steam_libraries(
        "linux",
        Some(tmp.path()),
        &BTreeMap::new(),
        std::slice::from_ref(&primary),
    );
    assert!(libs.contains(&secondary));

    // `find_steam_install` must resolve the game inside `secondary` with `"steam"` provenance.
    let found = find_steam_install(&FindGameOptions {
        platform: "linux".to_string(),
        home: Some(tmp.path().to_path_buf()),
        env: BTreeMap::new(),
        extra: vec![primary],
    })
    .expect("should find steam install");
    assert_eq!(found.dir, game);
    assert_eq!(found.source, "steam");
}

/// The preparation log sits in the user data folder, except in macOS's standard one: there it
/// goes to the system's log folder. A user data folder set by hand keeps its own.
#[test]
fn paths_put_the_preparation_log_in_the_macos_log_folder() {
    use bfe_desktop::paths::prepare_log_file;
    assert_eq!(
        prepare_log_file(Path::new("/Users/player/Library/Application Support/Battlefront Eternal")),
        Path::new("/Users/player/Library/Logs/Battlefront Eternal/prepare.log")
    );
    assert_eq!(
        prepare_log_file(Path::new("/var/player/.config/Battlefront Eternal")),
        Path::new("/var/player/.config/Battlefront Eternal/logs/prepare.log")
    );
    assert_eq!(prepare_log_file(Path::new("/opt/own-folder")), Path::new("/opt/own-folder/logs/prepare.log"));
}

/// A Mac player's Steam copy is the Windows client's inside a Wine bottle: CrossOver's, Whisky's, or
/// the prefix Heroic gives a game.
#[test]
fn discover_finds_the_windows_steam_copy_inside_a_macos_bottle() {
    for bottle in [
        "Library/Application Support/CrossOver/Bottles/Steam",
        "Library/Containers/com.isaacmarovitz.Whisky/Bottles/5E3A0E0C-0000-4000-8000-000000000001",
        "Games/Heroic/Prefixes/default/Steam",
    ] {
        let tmp = TempDir::new("discover-bottle");
        let steam = tmp.path().join(bottle).join("drive_c/Program Files (x86)/Steam");
        let game = steam.join("steamapps/common/Star Wars Battlefront (Classic, 2004)");
        make_install(&game, false);
        fs::write(
            steam.join("steamapps").join(format!("appmanifest_{}.acf", BF1_STEAM_APP)),
            "\"AppState\" { \"installdir\" \"Star Wars Battlefront (Classic, 2004)\" }\n",
        )
        .unwrap();
        let options = |platform: &str| FindGameOptions {
            platform: platform.to_string(),
            home: Some(tmp.path().to_path_buf()),
            env: BTreeMap::new(),
            extra: vec![],
        };
        let found = find_game_install(&options("darwin")).unwrap_or_else(|| panic!("no install in {bottle}"));
        assert_eq!(found.dir, game);
        assert_eq!(found.source, "steam");
        // Only macOS looks there for Steam: elsewhere Steam's own client installs the game.
        assert!(find_game_install(&options("linux")).is_none(), "{bottle}");
    }
}

/// Verifies GOG discovery across Wine `system.reg` files and Heroic Launcher `installed.json`.
///
/// Mirrors the GOG / Wine / Heroic discovery tests in the desktop host.
#[test]
fn discover_finds_gog_installs_from_heroic_wine_and_gog_folders() {
    let tmp = TempDir::new("discover-gog");
    let heroic_game = tmp.path().join("Games/Heroic/Star Wars - Battlefront");
    let wine_prefix = tmp.path().join(".wine");
    let wine_game = wine_prefix.join("drive_c/GOG Games/Star Wars - Battlefront");
    make_install(&heroic_game, false);
    make_install(&wine_game, false);

    // Wine registry format with escaped Windows backslashes (`C:\\GOG Games\\...` -> `<prefix>/drive_c/GOG Games/...`).
    let reg = r#"
[Software\\Wow6432Node\\GOG.com\\Games\\1421404581]
"gameName"="STAR WARS Battlefront"
"path"="C:\\GOG Games\\Star Wars - Battlefront"
"#;
    assert_eq!(
        parse_gog_registry(reg, Some(&wine_prefix)),
        vec![wine_game.clone()]
    );

    // Heroic GOG store `installed.json` format.
    let heroic_json = serde_json::to_string(&json!({
        "installed": [
            { "title": "STAR WARS Battlefront", "install_path": heroic_game }
        ]
    }))
    .unwrap();
    assert_eq!(
        parse_heroic_installed(&heroic_json),
        vec![heroic_game.clone()]
    );

    // Write `~/.config/heroic/gog_store/installed.json` and verify `find_gog_install` discovers it.
    fs::create_dir_all(tmp.path().join(".config/heroic/gog_store")).unwrap();
    fs::write(
        tmp.path().join(".config/heroic/gog_store/installed.json"),
        &heroic_json,
    )
    .unwrap();

    let found = find_gog_install(&FindGameOptions {
        platform: "linux".to_string(),
        home: Some(tmp.path().to_path_buf()),
        env: BTreeMap::new(),
        extra: vec![],
    })
    .expect("should find GOG install");
    assert_eq!(found.dir, heroic_game);
    assert_eq!(found.source, "gog");
}

/// Verifies `find_game_installs` orders candidates and upgrades `"chosen"` entries when also found in Steam/GOG.
///
/// Mirrors `findGameInstalls` provenance ordering and upgrade tests in the desktop host.
#[test]
fn discover_lists_multiple_installs_and_upgrades_chosen_provenance() {
    let tmp = TempDir::new("discover-multi");
    let steam_root = tmp.path().join(".local/share/Steam");
    let steam_game = steam_root.join("steamapps/common/Star Wars Battlefront (Classic, 2004)");
    let gog_game = tmp.path().join("GOG Games/Star Wars - Battlefront");
    let custom_game = tmp.path().join("Custom/SWBF");

    // Set up three distinct valid SWBF1 installs: Steam, GOG folder, and user-chosen custom folder.
    fs::create_dir_all(steam_root.join("steamapps")).unwrap();
    fs::write(
        steam_root
            .join("steamapps")
            .join(format!("appmanifest_{}.acf", BF1_STEAM_APP)),
        "\"AppState\" { \"installdir\" \"Star Wars Battlefront (Classic, 2004)\" }\n",
    )
    .unwrap();
    make_install(&steam_game, false);
    make_install(&gog_game, false);
    make_install(&custom_game, false);

    // User-chosen `extra` directories appear first, followed by Steam, GOG, and known folders.
    let installs = find_game_installs(&FindGameOptions {
        platform: "linux".to_string(),
        home: Some(tmp.path().to_path_buf()),
        env: BTreeMap::new(),
        extra: vec![custom_game.clone()],
    });
    assert_eq!(
        installs
            .iter()
            .map(|i| (&i.dir, i.source.as_str(), i.chosen))
            .collect::<Vec<_>>(),
        vec![
            (&custom_game, "chosen", true),
            (&steam_game, "steam", false),
            (&gog_game, "folder", false),
        ]
    );

    // When `extra` points to the Steam install itself, its source upgrades to `"steam"` while `chosen` stays true.
    let with_chosen_steam = find_game_installs(&FindGameOptions {
        platform: "linux".to_string(),
        home: Some(tmp.path().to_path_buf()),
        env: BTreeMap::new(),
        extra: vec![steam_game.clone()],
    });
    assert_eq!(with_chosen_steam[0].dir, steam_game);
    assert_eq!(with_chosen_steam[0].source, "steam");
    assert!(with_chosen_steam[0].chosen);

    // `find_game_install` returns the first entry from `find_game_installs`.
    let single = find_game_install(&FindGameOptions {
        platform: "linux".to_string(),
        home: Some(tmp.path().to_path_buf()),
        env: BTreeMap::new(),
        extra: vec![],
    })
    .unwrap();
    assert_eq!(single.dir, steam_game);
}

/// A Linux home names Steam's folder by up to three names, two of them links to the third: the
/// one copy in it is listed once, and a copy saved by a link's name keeps that name (the library
/// prepared from it is recorded under it).
#[cfg(unix)]
#[test]
fn a_copy_reached_through_links_to_its_folder_is_listed_once() {
    let tmp = TempDir::new("discover-links");
    let steam = tmp.path().join(".local/share/Steam");
    let folder = "steamapps/common/Example";
    make_install(&steam.join(folder), false);
    fs::write(
        steam.join("steamapps").join(format!("appmanifest_{}.acf", BF1_STEAM_APP)),
        "\"AppState\" { \"installdir\" \"Example\" }\n",
    )
    .unwrap();
    fs::create_dir_all(tmp.path().join(".steam")).unwrap();
    for name in ["steam", "root"] {
        std::os::unix::fs::symlink(&steam, tmp.path().join(".steam").join(name)).unwrap();
    }
    let found = |extra: Vec<PathBuf>| {
        find_game_installs(&FindGameOptions {
            platform: "linux".to_string(),
            home: Some(tmp.path().to_path_buf()),
            env: BTreeMap::new(),
            extra,
        })
        .into_iter()
        .map(|install| (install.dir, install.source, install.chosen))
        .collect::<Vec<_>>()
    };
    assert_eq!(found(Vec::new()), vec![(steam.join(folder), "steam".to_string(), false)]);
    let saved = tmp.path().join(".steam/steam").join(folder);
    assert_eq!(found(vec![saved.clone()]), vec![(saved, "steam".to_string(), true)]);
    // Two copies of the game in two folders are still two.
    let other = tmp.path().join("Custom/SWBF");
    make_install(&other, false);
    assert_eq!(found(vec![other]).len(), 2);
}

// ---------------------------------------------------------------------------
// 2. Prepare & ContentVersion tests (ports the desktop host)
// ---------------------------------------------------------------------------

/// Verifies `ContentVersion` reads `tools/content-version.json` and errors on missing or corrupt files
/// without falling back to hardcoded literals.
#[test]
fn content_version_loads_from_shared_file_and_errors_when_missing_or_corrupt() {
    // Compile-time embedded `tools/content-version.json` must parse cleanly.
    let checkout_ver = checkout_content_version().expect("embedded tools/content-version.json");
    assert!(checkout_ver.state >= 2);
    assert!(checkout_ver.maps >= 16);

    let tmp = TempDir::new("content-version");
    // Missing tools/content-version.json must return an error, never a fallback.
    let missing_err = read_content_version(tmp.path()).expect_err("missing file must error");
    assert!(missing_err.contains("Missing or unreadable content version file"));

    // Corrupt JSON must return an error, never a fallback.
    fs::write(tmp.path().join("content-version.json"), "{not-valid-json").unwrap();
    let bad_err = read_content_version(tmp.path()).expect_err("corrupt file must error");
    assert!(bad_err.contains("Failed to parse content version file"));

    // Partial JSON missing a required key must return an error.
    let partial_err =
        parse_content_version("{\"state\":2,\"maps\":16}", "partial").expect_err("missing keys");
    assert!(partial_err.contains("Failed to parse content version file"));

    // Valid runtime tools/content-version.json parses identically to checkout.
    let custom = ContentVersion {
        state: 9,
        maps: 99,
        sides: 7,
        common: 5,
    };
    fs::write(
        tmp.path().join("content-version.json"),
        serde_json::to_string(&custom).unwrap(),
    )
    .unwrap();
    assert_eq!(read_content_version(tmp.path()).unwrap(), custom);
}

/// Verifies `toolchain_paths` and `tool_env` configure `PATH`, `KTX2_ENCODER`, and `LD_LIBRARY_PATH`
/// while stripping `PYTHONHOME` and `PYTHONPATH`.
///
/// Mirrors the `toolchainPaths` and `toolEnv` tests in the desktop host.
#[test]
fn prepare_builds_isolated_tool_environment_with_bundled_binaries() {
    let tmp = TempDir::new("tool-env");
    let bin = tmp.path().join("bin");
    let ktx_bin = tmp.path().join("ktx").join("bin");
    let ktx_lib = tmp.path().join("ktx").join("lib");
    let python_bin = tmp.path().join("python").join("bin");
    // Create synthetic bundled `bin`, `ktx/bin/ktx` (plus `ktx.exe`), `ktx/lib`, and `python` paths.
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&ktx_bin).unwrap();
    fs::create_dir_all(&ktx_lib).unwrap();
    fs::create_dir_all(&python_bin).unwrap();
    fs::write(ktx_bin.join("ktx"), "").unwrap();
    fs::write(ktx_bin.join("ktx.exe"), "").unwrap();
    fs::write(python_bin.join("python3"), "").unwrap();
    fs::write(tmp.path().join("python").join("python.exe"), "").unwrap();

    // Packaged builds look for `tools` under `resources_path`.
    let paths = toolchain_paths(&ToolchainOptions {
        packaged: true,
        resources_path: Some(tmp.path().parent().unwrap_or(tmp.path()).to_path_buf()),
        project_root: tmp.path().to_path_buf(),
        platform: if cfg!(windows) {
            "win32".to_string()
        } else {
            "linux".to_string()
        },
        arch: "x64".to_string(),
    });
    assert_eq!(paths.tools.file_name().unwrap().to_str().unwrap(), "tools");

    // Verify Unix (`":"`-joined `PATH`, `ktx`, and `LD_LIBRARY_PATH`) when running on Unix.
    #[cfg(unix)]
    {
        let mut base_env = BTreeMap::new();
        base_env.insert("PATH".to_string(), "/usr/bin".to_string());
        base_env.insert("PYTHONHOME".to_string(), "/bad".to_string());
        base_env.insert("PYTHONPATH".to_string(), "/bad".to_string());

        let env_out = tool_env(&ToolEnvOptions {
            family: GameFamily::Swbf1,
            toolchain: tmp.path().to_path_buf(),
            game: Some(PathBuf::from("/games/swbf1")),
            content: Some(PathBuf::from("/data/content")),
            env: base_env.clone(),
            platform: "linux".to_string(),
        });
        assert!(env_out["PATH"].starts_with(&format!("{}:{}", bin.display(), ktx_bin.display())));
        assert_eq!(env_out["BFE_FAMILY"], "swbf1");
        assert_eq!(env_out["BFE_GAME_DIR"], "/games/swbf1");
        assert_eq!(env_out["BFE_CONTENT_DIR"], "/data/content");
        assert_eq!(
            env_out["KTX2_ENCODER"],
            ktx_bin.join("ktx").to_string_lossy().as_ref()
        );
        assert_eq!(
            env_out["LD_LIBRARY_PATH"],
            ktx_lib.to_string_lossy().as_ref()
        );
        assert!(!env_out.contains_key("PYTHONHOME"));
        assert!(!env_out.contains_key("PYTHONPATH"));

        let bf2_out = tool_env(&ToolEnvOptions {
            family: GameFamily::Swbf2,
            toolchain: tmp.path().to_path_buf(),
            game: Some(PathBuf::from("/games/swbf2")),
            content: Some(PathBuf::from("/data/content")),
            env: base_env,
            platform: "linux".to_string(),
        });
        assert_eq!(bf2_out["BFE_FAMILY"], "swbf2");
        assert_eq!(bf2_out["BFE_GAME_DIR"], "/games/swbf2");
        assert_eq!(bf2_out["BFE_CONTENT_DIR"], "/data/content/swbf2/.content");
    }

    // Verify Windows (`";"`-joined `PATH` and `ktx.exe`) across platforms.
    {
        let mut win_base_env = BTreeMap::new();
        win_base_env.insert("PATH".to_string(), r"C:\Windows\System32".to_string());
        win_base_env.insert("PYTHONHOME".to_string(), r"C:\bad".to_string());
        win_base_env.insert("PYTHONPATH".to_string(), r"C:\bad".to_string());

        let win_out = tool_env(&ToolEnvOptions {
            family: GameFamily::Swbf1,
            toolchain: tmp.path().to_path_buf(),
            game: Some(PathBuf::from(r"C:\games\swbf1")),
            content: Some(PathBuf::from(r"C:\data\content")),
            env: win_base_env,
            platform: "win32".to_string(),
        });
        assert!(win_out["PATH"].starts_with(&format!("{};{}", bin.display(), ktx_bin.display())));
        assert_eq!(win_out["BFE_FAMILY"], "swbf1");
        assert_eq!(win_out["BFE_GAME_DIR"], r"C:\games\swbf1");
        assert_eq!(win_out["BFE_CONTENT_DIR"], r"C:\data\content");
        // The tools read and write text as UTF-8 whatever the system's code page.
        assert_eq!(win_out["PYTHONUTF8"], "1");

        let win_bf2 = tool_env(&ToolEnvOptions {
            family: GameFamily::Swbf2,
            toolchain: tmp.path().to_path_buf(),
            game: Some(PathBuf::from(r"C:\games\swbf2")),
            content: Some(PathBuf::from(r"C:\data\content")),
            env: BTreeMap::new(),
            platform: "win32".to_string(),
        });
        assert_eq!(win_bf2["BFE_FAMILY"], "swbf2");
        assert_eq!(win_bf2["BFE_GAME_DIR"], r"C:\games\swbf2");
        assert_eq!(win_bf2["BFE_CONTENT_DIR"], r"C:\data\content\swbf2\.content");
        assert_eq!(
            win_out["KTX2_ENCODER"],
            ktx_bin.join("ktx.exe").to_string_lossy().as_ref()
        );
        assert!(!win_out.contains_key("PYTHONHOME"));
        assert!(!win_out.contains_key("PYTHONPATH"));
    }

    // Windows spells its search path `Path` and compares names without regard to case. One
    // `PATH` must come out, with the bundled tools first: a `Path` left beside it reaches the
    // child last and the tools no longer find the bundled FFmpeg.
    {
        let mut win_base_env = BTreeMap::new();
        win_base_env.insert("Path".to_string(), r"C:\Windows\System32".to_string());
        win_base_env.insert("PythonHome".to_string(), r"C:\bad".to_string());
        win_base_env.insert("bfe_game_dir".to_string(), r"C:\elsewhere".to_string());

        let win_out = tool_env(&ToolEnvOptions {
            family: GameFamily::Swbf1,
            toolchain: tmp.path().to_path_buf(),
            game: Some(PathBuf::from(r"C:\games\swbf1")),
            content: None,
            env: win_base_env.clone(),
            platform: "win32".to_string(),
        });
        let spelled = |name: &str| win_out.keys().filter(|key| key.eq_ignore_ascii_case(name)).count();
        assert_eq!(spelled("PATH"), 1, "{:?}", win_out.keys());
        assert_eq!(
            win_out["PATH"],
            format!("{};{};{}", bin.display(), ktx_bin.display(), r"C:\Windows\System32")
        );
        assert_eq!(spelled("PYTHONHOME"), 0);
        assert_eq!(spelled("BFE_GAME_DIR"), 1);
        assert_eq!(win_out["BFE_GAME_DIR"], r"C:\games\swbf1");

        // Elsewhere `Path` is a variable of its own and stays as it is.
        let unix_out = tool_env(&ToolEnvOptions {
            family: GameFamily::Swbf1,
            toolchain: tmp.path().to_path_buf(),
            game: None,
            content: None,
            env: win_base_env,
            platform: "linux".to_string(),
        });
        assert_eq!(unix_out["Path"], r"C:\Windows\System32");
        assert_eq!(unix_out["PATH"], format!("{}:{}", bin.display(), ktx_bin.display()));
    }
}

/// On Windows itself: a program started with the environment `tool_env` builds from the system's
/// own (which spells the search path `Path`) finds a program that is only in the bundled tools'
/// folder, as the menu step finds FFmpeg.
#[cfg(windows)]
#[test]
fn prepare_tools_find_a_bundled_program_on_windows() {
    let tmp = TempDir::new("tool-env-windows");
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let system = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
    // A program under a name that exists nowhere else on the search path.
    fs::copy(system.join("whoami.exe"), bin.join("bfe-bundled-tool.exe")).unwrap();

    let mut base_env: BTreeMap<String, String> = std::env::vars().collect();
    let system_path = base_env
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.clone())
        .unwrap();
    base_env.retain(|name, _| !name.eq_ignore_ascii_case("PATH"));
    base_env.insert("Path".to_string(), system_path);

    let env_out = tool_env(&ToolEnvOptions {
        family: GameFamily::Swbf1,
        toolchain: tmp.path().to_path_buf(),
        game: None,
        content: None,
        env: base_env,
        platform: "win32".to_string(),
    });
    let mut command = std::process::Command::new(system.join("cmd.exe"));
    command.args(["/d", "/c", "bfe-bundled-tool.exe"]);
    command.env_clear();
    for (name, value) in &env_out {
        command.env(name, value);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "the bundled program was not found: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Verifies `prepared_content_current`, `prepared_from`, and `prepared_for` against `ContentVersion`.
///
/// Mirrors the `.prepare.json` version and provenance tests in the desktop host.
#[test]
fn prepare_checks_whether_prepared_content_matches_current_importer_versions() {
    let ver = checkout_content_version().unwrap();
    let valid_state = PrepareState {
        version: Some(ver.state),
        map_import_version: Some(ver.maps),
        muzzle_version: Some(ver.sides),
        common_version: Some(ver.common),
        complete: Some(true),
        game: Some("/games/swbf1/GameData/Data/_LVL_PC".to_string()),
        add_ons: Some(vec!["bes1g".to_string(), "tat3".to_string()]),
        failed: Some(vec![]),
        skipped: Some(vec![]),
        failures: None,
        extras: None,
        family: None,
    };

    assert!(prepared_content_current(Some(&valid_state), &ver));

    // A stale `map_import_version` invalidates the prepared state.
    let mut old_maps = valid_state.clone();
    old_maps.map_import_version = Some(ver.maps - 1);
    assert!(!prepared_content_current(Some(&old_maps), &ver));

    // Any recorded step failure invalidates `prepared_content_current`.
    let mut had_failure = valid_state.clone();
    had_failure.failed = Some(vec![json!("map:bes1a")]);
    assert!(!prepared_content_current(Some(&had_failure), &ver));

    assert!(!prepared_content_current(None, &ver));

    // `prepared_from` matches `<game>/GameData/Data/_LVL_PC` against the install root.
    assert!(prepared_from(
        Some(&valid_state),
        Some(Path::new("/games/swbf1")),
        "linux"
    ));
    assert!(!prepared_from(
        Some(&valid_state),
        Some(Path::new("/games/other")),
        "linux"
    ));

    // Add-on lists are compared after sorting and deduplicating.
    assert!(prepared_for(
        Some(&valid_state),
        Some(Path::new("/games/swbf1")),
        &["tat3".to_string(), "bes1g".to_string()],
        &WantedPrepareOptions::default(),
        "linux",
        &ver
    ));
    assert!(!prepared_for(
        Some(&valid_state),
        Some(Path::new("/games/swbf1")),
        &["tat3".to_string()],
        &WantedPrepareOptions::default(),
        "linux",
        &ver
    ));

    // If `enhanced_sound: false` was used during preparation, requesting `enhanced_sound: true`
    // requires re-running preparation to extract higher-quality sound banks.
    let mut no_sound = valid_state.clone();
    no_sound.extras = Some(PrepareStateExtras {
        enhanced_sound: Some(false),
        sound_steps: Some(0),
    });
    assert!(!prepared_for(
        Some(&no_sound),
        Some(Path::new("/games/swbf1")),
        &["bes1g".to_string(), "tat3".to_string()],
        &WantedPrepareOptions {
            enhanced_sound: Some(true)
        },
        "linux",
        &ver
    ));
    assert!(prepared_for(
        Some(&no_sound),
        Some(Path::new("/games/swbf1")),
        &["bes1g".to_string(), "tat3".to_string()],
        &WantedPrepareOptions {
            enhanced_sound: Some(false)
        },
        "linux",
        &ver
    ));
}

/// Verifies `prepared_summary` filters `addon:*` failures and `clear_prepared_for` removes only
/// prepared output directories when switching game installations.
///
/// Mirrors `preparedSummary` and `clearPreparedFor` in the desktop host.
#[test]
fn prepare_summarizes_addon_failures_and_clears_only_prepared_outputs() {
    // Only failures with `id` starting with `"addon:"` are included in `add_on_failures`.
    let st = PrepareState {
        failures: Some(vec![
            PrepareFailureRecord {
                id: "addon:broken".to_string(),
                label: Some("Add-on map: broken".to_string()),
                error: Some("bad lvl".to_string()),
            },
            PrepareFailureRecord {
                id: "textures".to_string(),
                label: Some("Compressing textures".to_string()),
                error: Some("missing".to_string()),
            },
        ]),
        extras: Some(PrepareStateExtras {
            enhanced_sound: Some(false),
            sound_steps: Some(0),
        }),
        ..Default::default()
    };
    let summary = prepared_summary(Some(&st));
    assert_eq!(summary.add_on_failures.len(), 1);
    assert_eq!(summary.add_on_failures[0].id, "addon:broken");
    assert!(!summary.enhanced_sound);
    assert_eq!(summary.sound_steps, 0);

    let tmp = TempDir::new("clear-prepared");
    let ver = checkout_content_version().unwrap();
    fs::create_dir_all(tmp.path().join("maps/tat3")).unwrap();
    fs::create_dir_all(tmp.path().join("common")).unwrap();
    fs::write(tmp.path().join("keep.txt"), "keep").unwrap();
    let prep_json = json!({
        "version": ver.state,
        "mapImportVersion": ver.maps,
        "muzzleVersion": ver.sides,
        "commonVersion": ver.common,
        "complete": true,
        "game": "/games/first/GameData/Data/_LVL_PC",
        "addOns": ["tat3"],
        "failed": [],
        "skipped": [],
    });
    fs::write(tmp.path().join(".prepare.json"), prep_json.to_string()).unwrap();

    // Same game directory -> nothing cleared.
    assert!(!clear_prepared_for(
        Some(tmp.path()),
        Some(Path::new("/games/first")),
        "linux"
    ));
    assert!(tmp.path().join("maps/tat3").exists());

    // Different game directory -> `maps`, `common`, and `.prepare.json` removed, `keep.txt` preserved.
    assert!(clear_prepared_for(
        Some(tmp.path()),
        Some(Path::new("/games/second")),
        "linux"
    ));
    assert!(!tmp.path().join("maps").exists());
    assert!(!tmp.path().join("common").exists());
    assert!(!tmp.path().join(".prepare.json").exists());
    assert!(tmp.path().join("keep.txt").exists());
}

/// Verifies `apply_event`, `record_timing`, `estimate`, and `plan_estimate` across NDJSON progress events.
///
/// Mirrors the NDJSON progress state machine and ETA estimator tests in the desktop host.
#[test]
fn prepare_tracks_progress_events_and_estimates_remaining_time() {
    let mut snap = create_snapshot();
    // Apply an initial `plan` event with 3 runnable steps and 1 `unavailable` step.
    apply_event(
        &mut snap,
        &json!({
            "event": "plan",
            "game": "/games/swbf1",
            "content": "/data/content",
            "workers": 2,
            "steps": [
                { "id": "common", "kind": "common", "label": "Common assets", "status": "pending" },
                { "id": "map:bes2a", "kind": "map", "label": "Map: bes2a", "status": "pending" },
                { "id": "map:tat1i", "kind": "map", "label": "Map: tat1i", "status": "pending" },
                { "id": "textures", "kind": "textures", "label": "Compressing textures", "status": "unavailable" }
            ]
        }),
        10_000,
    );
    assert_eq!(snap.total, 3);
    assert_eq!(snap.done, 0);

    // Complete `common` and advance `map:bes2a` to 50% progress.
    apply_event(
        &mut snap,
        &json!({ "event": "step", "id": "common", "status": "done", "seconds": 12.0, "cached": false }),
        10_000,
    );
    apply_event(
        &mut snap,
        &json!({ "event": "step", "id": "map:bes2a", "status": "running", "progress": 0.5 }),
        10_000,
    );
    assert_eq!(snap.done, 1);
    assert!((snap.percent - 1.5 / 3.0).abs() < 1e-6);

    // Record a 20-second map timing sample and verify the remaining ETA calculation.
    let mut timings = StepTimings::new();
    timings = record_timing(
        &timings,
        &PrepareStep {
            id: "m".to_string(),
            kind: "map".to_string(),
            label: String::new(),
            status: "done".to_string(),
            detail: None,
            cached: false,
            seconds: Some(20.0),
            started_at: None,
            progress: Some(1.0),
            size: None,
        },
        20.0,
    );
    let est = estimate(&snap, Some(&timings), 15_000);
    assert_eq!(est.phase_label, "Preparing Map: bes2a");
    assert_eq!(est.eta_seconds, Some(15));

    // Mark `bes2a` playable mid-run, then finish the session.
    apply_event(
        &mut snap,
        &json!({ "event": "playable", "maps": ["bes2a"] }),
        15_000,
    );
    assert!(snap.playable);
    assert_eq!(snap.playable_maps, vec!["bes2a"]);

    apply_event(
        &mut snap,
        &json!({ "event": "finished", "complete": true, "playable": true }),
        20_000,
    );
    assert_eq!(snap.status, "done");
    let done_est = estimate(&snap, Some(&timings), 20_000);
    assert_eq!(done_est.eta_seconds, Some(0));
    assert_eq!(done_est.phase_label, "Ready to play");

    // Verify `plan_estimate` includes or omits the sound bank conversion cost based on `enhanced_sound`.
    let plan_with_sound = plan_estimate(
        &PlanCounts {
            sides: 7,
            common: 1,
            shell: 1,
            maps: 4,
            audio: 2,
            sound: 10,
            textures: 1,
        },
        2,
        Some(&timings),
        true,
    );
    let plan_no_sound = plan_estimate(
        &PlanCounts {
            sides: 7,
            common: 1,
            shell: 1,
            maps: 4,
            audio: 2,
            sound: 10,
            textures: 1,
        },
        2,
        Some(&timings),
        false,
    );
    assert!(plan_with_sound.sound > 0);
    assert_eq!(plan_no_sound.sound, 0);
    assert_eq!(
        plan_with_sound.total - plan_no_sound.total,
        plan_with_sound.sound
    );
}

// ---------------------------------------------------------------------------
// 3. Startup content tests
// ---------------------------------------------------------------------------

#[test]
fn startup_content_without_an_install_can_still_play_maps_without_missile_targets() {
    let tmp = TempDir::new("startup-older-maps");
    let home = tmp.path().join("home");
    let content = tmp.path().join("content");
    let settings = SettingsStore::new(tmp.path().join("settings.json"));
    make_content(&content, &["hot1"], true, None);
    let path = content.join(".prepare.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let check = |record: &serde_json::Value, mode| {
        fs::write(&path, record.to_string()).unwrap();
        let res = resolve_startup_content(&settings, std::slice::from_ref(&content), Some(&home), "linux", &BTreeMap::new(), None).unwrap();
        assert_eq!(res.mode, mode);
        assert_eq!(res.content.is_some(), mode == StartupMode::Menu);
    };
    for maps in [17, 18, 19, 20] {
        record["mapImportVersion"] = json!(maps);
        check(&record, StartupMode::Menu);
    }
    record["complete"] = json!(false);
    check(&record, StartupMode::Outdated);
    record["complete"] = json!(true);
    record["muzzleVersion"] = json!(0);
    check(&record, StartupMode::Outdated);
}

/// Verifies `resolve_startup_content` transitions between `Confirm`, `Prepare`, and `Menu` modes.
///
/// Mirrors `resolveStartupContent`.
#[test]
fn startup_content_resolves_menu_confirm_prepare_and_outdated_modes() {
    let tmp = TempDir::new("startup-content");
    let home = tmp.path().join("home");
    let content_dir = tmp.path().join("content");
    let steam_game = home
        .join(".local/share/Steam")
        .join("steamapps")
        .join("common")
        .join("Star Wars Battlefront (Classic, 2004)");
    fs::create_dir_all(home.join(".local/share/Steam/steamapps")).unwrap();
    fs::write(
        home.join(".local/share/Steam/steamapps")
            .join(format!("appmanifest_{}.acf", BF1_STEAM_APP)),
        "\"AppState\" { \"installdir\" \"Star Wars Battlefront (Classic, 2004)\" }\n",
    )
    .unwrap();
    make_install(&steam_game, false);

    let settings = SettingsStore::new(tmp.path().join("settings.json"));

    // Outdated content with a valid Steam install -> Confirm.
    make_content(&content_dir, &["bes2a"], false, None);
    let res = resolve_startup_content(
        &settings,
        std::slice::from_ref(&content_dir),
        Some(&home),
        "linux",
        &BTreeMap::new(),
        None,
    )
    .unwrap();
    assert_eq!(res.mode, StartupMode::Confirm);
    assert_eq!(res.content, None);
    assert_eq!(res.selected.as_deref(), Some(steam_game.as_path()));
    // 2004 content stays in place at the flat root with no move.
    assert!(content_dir.join(".prepare.json").is_file());
    assert!(content_dir.join("maps").is_dir());
    assert!(!content_dir.join("swbf1").exists());

    // The copy it was prepared from moved (its folder is gone) and the search finds one copy:
    // the same game where it is now -> Prepare from it, without a question.
    let gone_game = tmp.path().join("old-drive").join("Star Wars Battlefront");
    let moved_record = |game: &Path| {
        let mut recs = BTreeMap::new();
        recs.insert(
            content_dir.to_string_lossy().into_owned(),
            PreparationRecord { game_dir: game.to_string_lossy().into_owned(), add_ons: vec![], updated_at: "2026-01-01".to_string() },
        );
        SettingsPatch { game_dir: Some(Some(game.to_string_lossy().into_owned())), preparations: Some(recs), ..Default::default() }
    };
    settings.save(&moved_record(&gone_game)).unwrap();
    let res_moved = resolve_startup_content(&settings, std::slice::from_ref(&content_dir), Some(&home), "linux", &BTreeMap::new(), None).unwrap();
    assert_eq!(res_moved.mode, StartupMode::Prepare, "a moved copy found again continues the library");
    assert_eq!(res_moved.install.as_ref().map(|install| install.dir.as_path()), Some(steam_game.as_path()));
    // A saved copy that is still there and is no game is not a move: the player is asked.
    fs::create_dir_all(&gone_game).unwrap();
    let res_there = resolve_startup_content(&settings, std::slice::from_ref(&content_dir), Some(&home), "linux", &BTreeMap::new(), None).unwrap();
    assert_eq!(res_there.mode, StartupMode::Confirm);
    fs::remove_dir_all(tmp.path().join("old-drive")).unwrap();

    // Previously prepared game install recorded in settings -> Prepare.
    let mut recs = BTreeMap::new();
    recs.insert(
        content_dir.to_string_lossy().into_owned(),
        PreparationRecord {
            game_dir: steam_game.to_string_lossy().into_owned(),
            add_ons: vec![],
            updated_at: "2026-01-01".to_string(),
        },
    );
    settings
        .save(&SettingsPatch {
            game_dir: Some(Some(steam_game.to_string_lossy().into_owned())),
            preparations: Some(recs),
            ..Default::default()
        })
        .unwrap();
    let res_prep = resolve_startup_content(
        &settings,
        std::slice::from_ref(&content_dir),
        Some(&home),
        "linux",
        &BTreeMap::new(),
        None,
    )
    .unwrap();
    assert_eq!(res_prep.mode, StartupMode::Prepare);

    // Steam is downloading that copy again: a Mac waits for it, other systems are as before.
    let manifest = home.join(".local/share/Steam/steamapps").join(format!("appmanifest_{BF1_STEAM_APP}.acf"));
    let complete = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, complete.replace('}', "\"StateFlags\" \"1026\" }")).unwrap();
    for (platform, prepares) in [("linux", true), ("darwin", false)] {
        let res = resolve_startup_content(&settings, std::slice::from_ref(&content_dir), Some(&home), platform, &BTreeMap::new(), None).unwrap();
        assert_eq!(res.mode == StartupMode::Prepare, prepares, "{platform}");
        assert_eq!(res.install.is_some(), prepares, "{platform}");
    }
    fs::write(&manifest, complete).unwrap();

    // Current prepared content at the flat root -> Menu (including when read-only).
    make_content(&content_dir, &["bes2a"], true, Some(&steam_game));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&content_dir, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let res_menu = resolve_startup_content(
        &settings,
        std::slice::from_ref(&content_dir),
        Some(&home),
        "linux",
        &BTreeMap::new(),
        None,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&content_dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(res_menu.mode, StartupMode::Menu);
    assert!(res_menu.content.is_some());
}

// ---------------------------------------------------------------------------
// 4. Content candidates & CLI args
// ---------------------------------------------------------------------------

/// Verifies `parse_content_arg`, `content_candidates`, and `default_prepared_dir` priority order.
///
#[test]
fn paths_parses_content_arg_and_orders_candidates() {
    // On Unix hosts, verify POSIX absolute paths and forward-slash joining.
    #[cfg(unix)]
    {
        // Both `--content <dir>` and `--content=<dir>` must resolve relative to `cwd`.
        let cwd = Path::new("/work/app");
        assert_eq!(
            parse_content_arg(&["--content".to_string(), "./data".to_string()], cwd),
            Some(PathBuf::from("/work/app/data"))
        );
        assert_eq!(
            parse_content_arg(&["--content=/srv/bfe".to_string()], cwd),
            Some(PathBuf::from("/srv/bfe"))
        );

        // Priority order: CLI `--content` -> `BFE_CONTENT_DIR` -> `<userData>/content`.
        let mut env = BTreeMap::new();
        env.insert("BFE_CONTENT_DIR".to_string(), "/env/content".to_string());
        let list = content_candidates(&ContentCandidateEnv {
            argv: vec!["--content=/cli/content".to_string()],
            env,
            cwd: PathBuf::from("/work/repo/bin"),
            project_root: PathBuf::from("/work/repo"),
            user_data: Some(PathBuf::from(
                "/opt/example/player/.config/battlefront-eternal",
            )),
            exec_dir: Some(PathBuf::from("/opt/BattlefrontEternal")),
            resources_path: Some(PathBuf::from("/opt/BattlefrontEternal/resources")),
            packaged: true,
        });
        assert_eq!(list[0], PathBuf::from("/cli/content"));
        assert_eq!(list[1], PathBuf::from("/env/content"));
        assert_eq!(
            list[2],
            PathBuf::from("/opt/example/player/.config/battlefront-eternal/content")
        );
        assert_eq!(
            default_prepared_dir(
                Some(Path::new("/opt/example/player/.config/battlefront-eternal")),
                Path::new("/work/repo"),
                true
            ),
            PathBuf::from("/opt/example/player/.config/battlefront-eternal/content")
        );
    }

    // On Windows hosts, verify drive-prefixed paths and backslash joining.
    #[cfg(windows)]
    {
        let cwd = Path::new(r"C:\work\app");
        assert_eq!(
            parse_content_arg(&["--content".to_string(), r".\data".to_string()], cwd),
            Some(PathBuf::from(r"C:\work\app\data"))
        );
        assert_eq!(
            parse_content_arg(&[r"--content=C:\srv\bfe".to_string()], cwd),
            Some(PathBuf::from(r"C:\srv\bfe"))
        );

        let mut env = BTreeMap::new();
        env.insert("BFE_CONTENT_DIR".to_string(), r"C:\env\content".to_string());
        let list = content_candidates(&ContentCandidateEnv {
            argv: vec![r"--content=C:\cli\content".to_string()],
            env,
            cwd: PathBuf::from(r"C:\work\repo\bin"),
            project_root: PathBuf::from(r"C:\work\repo"),
            user_data: Some(PathBuf::from(
                r"C:\opt\example\player\AppData\Roaming\Battlefront Eternal",
            )),
            exec_dir: Some(PathBuf::from(r"C:\opt\BattlefrontEternal")),
            resources_path: Some(PathBuf::from(r"C:\opt\BattlefrontEternal\resources")),
            packaged: true,
        });
        assert_eq!(list[0], PathBuf::from(r"C:\cli\content"));
        assert_eq!(list[1], PathBuf::from(r"C:\env\content"));
        assert_eq!(
            list[2],
            PathBuf::from(r"C:\opt\example\player\AppData\Roaming\Battlefront Eternal\content")
        );
        assert_eq!(
            default_prepared_dir(
                Some(Path::new(
                    r"C:\opt\example\player\AppData\Roaming\Battlefront Eternal"
                )),
                Path::new(r"C:\work\repo"),
                true
            ),
            PathBuf::from(r"C:\opt\example\player\AppData\Roaming\Battlefront Eternal\content")
        );
    }
}

// ---------------------------------------------------------------------------
// 5. Linux desktop integration, GPU & Slow-links tests
// ---------------------------------------------------------------------------


// ---------------------------------------------------------------------------
// 6. Player settings & Desktop settings tests (ports the desktop host)
// ---------------------------------------------------------------------------

/// Verifies `PlayerSettingsStore` and `SettingsStore` persist, merge, and sanitize settings.
///
/// Mirrors the desktop host and the desktop host.
#[test]
fn settings_stores_persist_sanitize_and_merge_patches() {
    let sound_profile = TempDir::new("sound-choice");
    let desktop = SettingsStore::new(sound_profile.path().join("desktop-settings.json"));
    desktop
        .save(&SettingsPatch {
            enhanced_sound: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(desktop.load().enhanced_sound, Some(false));
    desktop
        .save(&SettingsPatch {
            auto_check_updates: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(desktop.load().enhanced_sound, Some(false));

    let tmp = TempDir::new("settings");
    let file = tmp.path().join("nested/player-settings.json");
    let store = PlayerSettingsStore::new(&file);

    // Loading a non-existent file returns a clean schema v1 default document.
    assert_eq!(store.load().version, 1);

    // Save a partial patch with FOV, volume, keybindings, audio device, and server lists.
    let updated = store
        .save(&PlayerSettingsPatch {
            settings: Some(BTreeMap::from([
                ("fov".to_string(), json!(95)),
                ("masterVolume".to_string(), json!(0.6)),
            ])),
            keybindings: Some(BTreeMap::from([(
                "jump".to_string(),
                vec!["Space".to_string()],
            )])),
            audio_output_device_id: Some("usb-headset-1".to_string()),
            has_launched_before: Some(true),
            favorite_servers: Some(vec!["wss://us-east.example.com".to_string()]),
            recent_servers: Some(vec![json!({
                "address": "127.0.0.1:28910",
                "name": "Local Server",
                "lastJoined": 1700000000000u64
            })]),
            updated_at: Some(123456),
        })
        .unwrap();

    assert_eq!(updated.settings["fov"], json!(95));
    assert_eq!(updated.audio_output_device_id, "usb-headset-1");
    assert!(updated.has_launched_before);

    // Reloading from disk must round-trip the saved player settings document.
    let reloaded = PlayerSettingsStore::new(&file).load();
    assert_eq!(reloaded, updated);

    // Verify `SettingsStore` defaults (`updateChannel: "stable"`, `autoCheckUpdates: true`).
    let desktop_file = tmp.path().join("settings.json");
    let dstore = SettingsStore::new(&desktop_file);
    let dloaded: DesktopSettings = dstore.load();
    assert_eq!(dloaded.update_channel, "stable");
    assert!(dloaded.auto_check_updates);
    assert!(dloaded.discord_presence);
}

// Exercise the same write on a missing, empty, readable and damaged record.
fn check_record_backup(path: &Path, readable: &[u8], damaged: &[u8], save: impl Fn()) {
    let backup = path.with_added_extension("bak");
    save();
    let initial = fs::read(path).unwrap();
    fs::write(path, []).unwrap();
    save();
    assert_eq!(fs::read(path).unwrap(), initial);
    fs::write(path, readable).unwrap();
    save();
    assert!(!backup.exists());
    for _ in 0..2 {
        fs::write(path, damaged).unwrap();
        save();
        assert_eq!(fs::read(path).unwrap(), initial);
        assert!(fs::read(&backup).is_ok_and(|bytes| bytes == damaged), "original bytes missing from backup");
    }
    assert!(!path.with_added_extension("bak.1").exists());
}

#[test]
fn unreadable_desktop_preferences_survive_patches_and_direct_saves() {
    use bfe_desktop::settings::write_desktop_settings;
    let dir = TempDir::new("desktop-record");
    let file = dir.path().join("desktop-settings.json");
    check_record_backup(&file, br#"{"futurePreference":19}"#, br#"{"discordPresence":[]}"#, || {
        SettingsStore::new(&file).save(&SettingsPatch::default()).unwrap();
    });
    let other = br#"{"enhancedSound":17}"#;
    fs::write(&file, other).unwrap();
    write_desktop_settings(dir.path(), &DesktopSettings::default()).unwrap();
    assert_eq!(fs::read(file.with_added_extension("bak.1")).unwrap(), other);
}

#[cfg(unix)]
#[test]
fn empty_desktop_preferences_need_no_read_permission_for_replacement() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("empty-preferences");
    let path = dir.path().join("desktop-settings.json");
    fs::write(&path, []).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let store = SettingsStore::new(&path);
    store.save(&SettingsPatch::default()).unwrap();
    assert_eq!(fs::read(path).unwrap(), serde_json::to_vec_pretty(&DesktopSettings::default()).unwrap());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn concurrent_desktop_saves_share_a_complete_backup() {
    use bfe_desktop::settings::write_desktop_settings;
    let dir = TempDir::new("shared-preferences");
    let file = dir.path().join("desktop-settings.json");
    let damaged = b"{unfinished";
    let start = std::sync::Barrier::new(2);
    fs::write(&file, damaged).unwrap();
    let choices = [true, false].map(|launch| DesktopSettings {
        auto_check_updates: launch,
        ..Default::default()
    });
    std::thread::scope(|scope| {
        for settings in &choices {
            scope.spawn(|| {
                start.wait();
                write_desktop_settings(dir.path(), settings).unwrap();
            });
        }
    });
    let saved = fs::read(&file).unwrap();
    assert!(choices.iter().any(|s| serde_json::to_vec_pretty(s).unwrap() == saved));
    assert_eq!(fs::read(file.with_added_extension("bak")).unwrap(), damaged);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn unreadable_structured_player_documents_survive_patches() {
    let dir = TempDir::new("structured-record");
    let file = dir.path().join("player-settings.json");
    let store = PlayerSettingsStore::new(&file);
    let readable = serde_json::to_vec(&store.load()).unwrap();
    check_record_backup(&file, &readable, br#"{"complete":true,"values":{}}"#, || {
        store.save(&PlayerSettingsPatch::default()).unwrap();
    });
}

#[test]
fn unreadable_compact_player_records_survive_replacement() {
    use bfe_desktop::settings::{write_player_settings_value, LIMIT};
    let dir = TempDir::new("compact-record");
    let file = dir.path().join("player-settings.json");
    let record = json!({"complete": false, "values": {"cloud": "silver"}});
    let oversized = serde_json::to_vec(&json!({"complete":true,"values":{"note":"p".repeat(LIMIT)}})).unwrap();
    check_record_backup(&file, br#"{"complete":true,"values":{},"extra":9}"#, &oversized, || {
        assert!(write_player_settings_value(dir.path(), &record));
    });
}

#[cfg(unix)]
#[test]
fn two_unconfirmed_launches_set_aside_an_update_even_with_unreadable_state() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new("launch-history");
    let root = dir.path();
    let version = "3.4.0";
    let installed = versions_dir(root).join(version);
    fs::create_dir_all(&installed).unwrap();
    fs::write(installed.join("runner"), []).unwrap();
    let record = json!({"version": version, "executable": "runner"});
    fs::write(installed.join(INSTALL_RECORD), record.to_string()).unwrap();

    let state = root.join("state.json");
    fs::write(&state, b"{unfinished").unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o000)).unwrap();

    let next = || choose_launch(root, "3.3.0", None, None).map(|build| build.version);
    assert_eq!(next().as_deref(), Some(version));
    record_attempt(root, version).unwrap();
    assert_eq!(next().as_deref(), Some(version));
    record_attempt(root, version).unwrap();
    assert_eq!(next(), None);
    assert!(read_state(root).bad.iter().any(|bad| bad == version));
    assert!(!state.with_added_extension("bak").exists());
}

#[test]
fn unreadable_steam_shortcuts_survive_registration() {
    let dir = TempDir::new("shortcut-list");
    let config = dir.path().join("userdata/791/config");
    fs::create_dir_all(&config).unwrap();
    let path = config.join("shortcuts.vdf");
    let opts = ResolveTargetOptions {
        platform: "linux".into(),
        env: BTreeMap::new(),
        exec_path: dir.path().join("application"),
        packaged: true,
        project_root: dir.path().into(),
        resources_path: None,
        baked_icon: None,
    };
    let write = || {
        let result = ensure_steam_shortcut(&opts, Some(dir.path()), &[dir.path().to_path_buf()]);
        assert_eq!(result.updated_files.as_slice(), std::slice::from_ref(&path));
    };
    // A readable binary map with no shortcut entries is accepted by Steam's reader.
    check_record_backup(&path, &[8], &[2, b'x', 0, 1], write);
}

#[test]
fn unreadable_launcher_command_survives_desktop_registration() {
    use bfe_desktop::linux_integration::integrate;
    let dir = TempDir::new("launcher-command");
    let icon = dir.path().join("source.png");
    fs::write(&icon, b"artwork").unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let file = bin.join("battlefront");
    let original = [0xff, 31, 7];
    fs::write(&file, original).unwrap();
    integrate(&dir.path().join("application"), &icon, &dir.path().join("data"), &bin).unwrap();
    assert!(fs::read_to_string(&file).unwrap().starts_with("#!/bin/sh"));
    assert_eq!(fs::read(file.with_added_extension("bak")).ok().as_deref(), Some(&original[..]));
}

#[test]
fn exporting_replaces_the_chosen_file_without_a_backup() {
    let dir = TempDir::new("content-copy");
    let source = dir.path().join("source");
    let file = dir.path().join("saved.bfepack");
    make_content(&source, &["copper"], true, None);
    fs::write(&file, b"incomplete archive").unwrap();
    export_content(&source, &file, None).unwrap();
    assert!(inspect_archive(&file).is_ok());
    assert!(!file.with_added_extension("bak").exists());
}

// ---------------------------------------------------------------------------
// 7. Rich Presence & Discord IPC tests (ports the desktop host)
// ---------------------------------------------------------------------------

/// Verifies `normalize_presence_state`, `format_discord_activity`, and `format_steam_rich_presence`.
///
/// Mirrors the desktop host.
#[test]
fn presence_normalizes_and_formats_discord_and_steam_activities() {
    // Normalize a multiplayer match on `bes2a` (`Bespin: Cloud City`) as `all` (`Rebel Alliance`).
    let state = normalize_presence_state(&RawPresenceInput {
        phase: Some("match".to_string()),
        mode: Some("multiplayer".to_string()),
        map_id: Some("bes2a".to_string()),
        faction: Some("all".to_string()),
        unit_name: Some("Rebel Marksman".to_string()),
        room_name: Some("Cloud City 24/7".to_string()),
        party_id: Some("room-bes2a".to_string()),
        party_size: Some(6),
        party_max: Some(16),
        started_at: Some(1_710_000_000_000),
        ..Default::default()
    });
    assert_eq!(state.map_name.as_deref(), Some("Bespin: Cloud City"));
    assert_eq!(state.faction_name.as_deref(), Some("Rebel Alliance"));
    assert_eq!(state.era.as_deref(), Some("gcw"));
    assert_eq!(state.started_at, Some(1_710_000_000));

    // Verify Discord Rich Presence activity fields (`details`, `state`, and `party`).
    let activity = format_discord_activity(&state);
    assert_eq!(activity["details"], "Multiplayer - Bespin: Cloud City");
    assert_eq!(activity["state"], "Rebel Alliance - Rebel Marksman");
    assert_eq!(activity["party"]["id"], "room-bes2a");
    assert_eq!(activity["party"]["size"], json!([6, 16]));

    // Verify Steam Friends rich presence key/value pairs (`status`, `steam_player_group`, `steam_player_group_size`).
    let steam = format_steam_rich_presence(&state);
    assert_eq!(
        steam["status"],
        "Multiplayer - Bespin: Cloud City: Rebel Alliance - Rebel Marksman"
    );
    assert_eq!(steam["steam_player_group"], "room-bes2a");
    assert_eq!(steam["steam_player_group_size"], "6");

    // Verify `PresenceController` updates its cached activity state on `set_activity`.
    let mut ctrl = PresenceController::default();
    ctrl.set_activity(&RawPresenceInput {
        phase: Some("menu".to_string()),
        ..Default::default()
    });
    assert_eq!(
        ctrl.status().discord_activity.unwrap()["details"],
        "In Main Menu"
    );
}

/// Verifies Discord IPC binary framing (`encode_frame`, `decode_frames`, and `candidate_ipc_paths`).
///
/// Mirrors the Discord IPC packet framing and socket discovery tests in the desktop host.
#[test]
fn discord_ipc_frame_encoding_and_decoding_handles_partial_and_oversized_frames() {
    // Encode a handshake frame (`OP_HANDSHAKE`) followed by an activity frame (`OP_FRAME`).
    let f1 = encode_frame(OP_HANDSHAKE, &json!({ "v": 1, "client_id": "123" }));
    let f2 = encode_frame(OP_FRAME, &json!({ "cmd": "SET_ACTIVITY", "nonce": "abc" }));
    let mut combined = Vec::new();
    combined.extend_from_slice(&f1);
    combined.extend_from_slice(&f2);

    // Split mid-way through the second frame to test partial frame buffering.
    let split = f1.len() + 5;
    let first = decode_frames(&combined[..split]).unwrap();
    assert_eq!(first.frames.len(), 1);
    assert_eq!(first.frames[0].op, OP_HANDSHAKE);

    // Feed the remaining bytes of the second frame and verify it decodes cleanly.
    let mut remainder = first.rest;
    remainder.extend_from_slice(&combined[split..]);
    let second = decode_frames(&remainder).unwrap();
    assert_eq!(second.frames.len(), 1);
    assert_eq!(second.frames[0].op, OP_FRAME);
    assert!(second.rest.is_empty());

    // Frames exceeding `MAX_FRAME_BYTES` (64 KiB) are rejected immediately.
    let mut bad = [0u8; 8];
    bad[4..8].copy_from_slice(&((MAX_FRAME_BYTES as u32) + 10).to_le_bytes());
    assert!(decode_frames(&bad).is_err());

    // Windows IPC discovery probes named pipes `\\.\pipe\discord-ipc-0..9`.
    let win_paths = candidate_ipc_paths("win32", &BTreeMap::new(), None);
    assert_eq!(win_paths.len(), 10);
    assert!(win_paths.contains(&r"\\.\pipe\discord-ipc-0".to_string()));
    assert!(win_paths.contains(&r"\\.\pipe\discord-ipc-9".to_string()));

    // Linux IPC discovery probes standard, Flatpak, and Snap runtime directories.
    #[cfg(unix)]
    {
        let linux_paths = candidate_ipc_paths(
            "linux",
            &BTreeMap::from([("XDG_RUNTIME_DIR".to_string(), "/run/user/1000".to_string())]),
            Some(1000),
        );
        assert!(linux_paths.contains(&"/run/user/1000/discord-ipc-0".to_string()));
        assert!(linux_paths
            .contains(&"/run/user/1000/app/com.discordapp.Discord/discord-ipc-0".to_string()));
    }
}

// ---------------------------------------------------------------------------
// 8. Steam VDF, Shortcut & Overlay tests (ports the desktop host)
// ---------------------------------------------------------------------------

/// Verifies binary `shortcuts.vdf` roundtripping, shortcut upsert, relaunch decision, and `LD_PRELOAD` setup.
///
/// Mirrors the desktop host.
#[test]
fn steam_vdf_roundtrips_and_manages_non_steam_shortcuts_and_overlay() {
    // Non-Steam shortcut AppIDs must have bit 31 set, and GameIDs pack `(appId << 32) | 0x02000000`.
    let app_id = compute_shortcut_app_id("/opt/BattlefrontEternal/bfe", SHORTCUT_NAME);
    assert_ne!(app_id & 0x8000_0000, 0);
    let game_id = compute_shortcut_game_id(app_id);
    let parsed_gid: u64 = game_id.parse().unwrap();
    assert_eq!((parsed_gid >> 32) as u32, app_id);
    assert_eq!(parsed_gid & 0xffff_ffff, 0x0200_0000);

    // Serialize two shortcuts into Valve's binary VDF format and parse them back.
    let entries = vec![
        ShortcutEntry {
            appid: app_id,
            app_name: SHORTCUT_NAME.to_string(),
            exe: "\"/opt/BattlefrontEternal/bfe\"".to_string(),
            start_dir: "/opt/BattlefrontEternal".to_string(),
            icon: "/opt/BattlefrontEternal/icon.png".to_string(),
            launch_options: "--steam".to_string(),
            allow_desktop_config: 1,
            allow_overlay: 1,
            tags: vec!["Star Wars".to_string(), "Favorite".to_string()],
            ..Default::default()
        },
        ShortcutEntry {
            app_name: "Another Non-Steam Game".to_string(),
            exe: "/usr/games/other".to_string(),
            start_dir: "/usr/games".to_string(),
            ..Default::default()
        },
    ];
    let buf = serialize_shortcuts_vdf(&entries);
    let parsed = parse_shortcuts_vdf(&buf).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].appid, app_id);
    assert_eq!(parsed[0].tags, vec!["Star Wars", "Favorite"]);

    // Upserting an existing shortcut updates `exe` and `icon` while preserving user tags.
    let updated = upsert_shortcut_in_list(
        &parsed,
        &ShortcutTarget {
            exe: "/opt/BattlefrontEternal/new-bfe".to_string(),
            start_dir: "/opt/BattlefrontEternal".to_string(),
            launch_options: "--steam".to_string(),
            icon: "/opt/BattlefrontEternal/new-icon.png".to_string(),
        },
    );
    assert!(updated.existed);
    assert!(updated.changed);
    assert_eq!(updated.shortcuts.len(), 2);
    assert_eq!(updated.entry.tags, vec!["Star Wars", "Favorite"]);

    // Set up a synthetic Linux Steam installation with `userdata/12345678/config` and `gameoverlayrenderer.so`.
    let tmp = TempDir::new("steam-shortcut");
    let config_dir = tmp
        .path()
        .join(".local/share/Steam/userdata/12345678/config");
    let overlay_dir = tmp.path().join(".local/share/Steam/ubuntu12_64");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&overlay_dir).unwrap();
    let overlay_so = overlay_dir.join("gameoverlayrenderer.so");
    fs::write(&overlay_so, "ELF").unwrap();

    let icon_path = tmp.path().join("icon.png");
    fs::write(&icon_path, "PNG").unwrap();
    let app_image = tmp.path().join("Battlefront-Eternal.AppImage");
    fs::write(&app_image, "ELF").unwrap();

    let target_opts = ResolveTargetOptions {
        platform: "linux".to_string(),
        env: BTreeMap::from([(
            "APPIMAGE".to_string(),
            app_image.to_string_lossy().into_owned(),
        )]),
        exec_path: app_image.clone(),
        packaged: true,
        project_root: tmp.path().to_path_buf(),
        resources_path: None,
        baked_icon: None,
    };

    // The icon made from the player's game files comes first: a PNG on Linux, the .ico on Windows.
    let baked = tmp.path().join("baked");
    fs::create_dir_all(&baked).unwrap();
    let with_baked = ResolveTargetOptions { baked_icon: Some(baked.clone()), ..target_opts.clone() };
    assert_eq!(resolve_executable_target(&with_baked).icon, icon_path.to_string_lossy(), "nothing baked yet");
    fs::write(baked.join("icon-256.png"), "PNG").unwrap();
    fs::write(baked.join("icon.ico"), "ICO").unwrap();
    assert_eq!(resolve_executable_target(&with_baked).icon, baked.join("icon-256.png").to_string_lossy());
    let windows = ResolveTargetOptions { platform: "win32".into(), ..with_baked };
    assert_eq!(resolve_executable_target(&windows).icon, baked.join("icon.ico").to_string_lossy());

    // Inspect before registration (`registered == false`), then register and re-inspect (`registered == true`).
    let before = inspect_steam_shortcut(&target_opts, Some(tmp.path()), &[]);
    assert!(before.steam_detected);
    assert!(!before.registered);

    let res = ensure_steam_shortcut(&target_opts, Some(tmp.path()), &[]);
    assert!(res.ok);
    assert_eq!(res.updated_files.len(), 1);

    let after = inspect_steam_shortcut(&target_opts, Some(tmp.path()), &[]);
    assert!(after.registered);

    // First auto-relaunch when already registered -> relaunch = true (`steam://rungameid/<gameId>`).
    let relaunch =
        decide_steam_relaunch(true, true, &target_opts, Some(tmp.path()), &[], Some(true));
    assert!(relaunch.relaunch);
    assert_eq!(
        relaunch.uri.as_deref(),
        Some(format!("steam://rungameid/{}", after.game_id).as_str())
    );

    // Verify `launched_under_steam`, `find_overlay_library`, and `prepare_steam_environment` (`LD_PRELOAD`).
    assert!(launched_under_steam(
        &BTreeMap::new(),
        &["--steam".to_string()]
    ));
    let found_lib = find_overlay_library("linux", "x64", Some(tmp.path()), &BTreeMap::new(), &[]);
    assert_eq!(found_lib.as_deref(), Some(overlay_so.as_path()));

    let env_res = prepare_steam_environment(
        "linux",
        "x64",
        Some(tmp.path()),
        &BTreeMap::new(),
        &["--steam".to_string()],
        Some(&after.game_id),
        &[],
    );
    assert!(env_res.under_steam);
    assert!(env_res.needs_reexec_for_preload);
    assert!(env_res.env["LD_PRELOAD"].contains("gameoverlayrenderer.so"));
}

// ---------------------------------------------------------------------------
// 9. Update tests
// ---------------------------------------------------------------------------

/// Verifies SemVer/Debian version ordering, Ed25519 channel envelope verification,
/// Zstandard manifest decompression, content-addressed blob installation with
/// `bfe-tree.json` reuse, `settle`, and `MAX_ATTEMPTS` crash-loop rollback.
///
#[test]
fn update_versions_feed_signatures_payload_slots_and_rollback_work() {
    let _ = Value::Null;
    // 1. Version ordering rules (`0.1.0-preview.9 < 0.1.0-preview.10 < 0.1.0`, Debian `~` == `-`).
    assert_eq!(parse_version("v1.2.3").unwrap().major, 1);
    assert_eq!(
        compare_versions("0.1.0-preview.10", "0.1.0-preview.9"),
        Some(1)
    );
    assert_eq!(
        compare_versions("0.1.0~preview.262", "0.1.0-preview.262"),
        Some(0)
    );
    assert_eq!(compare_versions("0.1.0", "0.1.0-preview.999"), Some(1));
    assert!(is_newer_version("0.1.0-preview.332", "0.1.0-preview.331"));

    // 2. Pinned production key table contains only `33913637e5932c25`.
    assert_eq!(KEYS.len(), 1);
    assert_eq!(KEYS[0].0, PRODUCTION_KEY_ID);

    // 3. Relative path and URL safety checks.
    assert_eq!(
        safe_relative_path("resources/app.asar").as_deref(),
        Some("resources/app.asar")
    );
    assert_eq!(safe_relative_path("../escape"), None);
    assert_eq!(safe_relative_path("/abs/path"), None);
    assert_eq!(safe_relative_path(r"win\path"), None);
    assert_eq!(
        join_url(
            "https://download.battlefronteternal.com/",
            "updates/development-preview.json"
        )
        .unwrap(),
        "https://download.battlefronteternal.com/updates/development-preview.json"
    );
    assert!(join_url("https://download.battlefronteternal.com", "../secret").is_err());

    // 4. Synthetic signed channel envelope, Zstandard manifest, blob install, settle, and rollback.
    let tmp = TempDir::new("update-channel");
    let http_root = tmp.path().join("http");
    let update_root = tmp.path().join("root");
    let boot_dir = tmp.path().join("bootstrap");
    fs::create_dir_all(boot_dir.join("resources")).unwrap();

    let signing_key = SigningKey::from_bytes(&[7u8; 32]);
    let pub_pem = encode_spki_pem(&signing_key.verifying_key());
    let key_id = key_id_from_verifying_key(&signing_key.verifying_key());
    let keys = BTreeMap::from([(key_id.clone(), pub_pem)]);

    let shared_data = b"unchanged-resource-payload";
    let shared_sha = sha256_bytes(shared_data);
    fs::write(boot_dir.join("resources/asset.dat"), shared_data).unwrap();
    fs::write(
        boot_dir.join("resources/bfe-release.json"),
        r#"{"version":"0.1.0-preview.331","channel":"development-preview"}"#,
    )
    .unwrap();
    fs::write(
        boot_dir.join("resources/bfe-tree.json"),
        format!(
            r#"{{"version":"0.1.0-preview.331","platform":"linux-x64","files":[{{"path":"resources/asset.dat","size":{},"sha256":"{shared_sha}","mode":420}}]}}"#,
            shared_data.len()
        ),
    )
    .unwrap();

    let write_release = |rel_id: &str, ver: &str, exe_bytes: &[u8]| -> serde_json::Value {
        let rel_meta = format!(r#"{{"version":"{ver}","channel":"development-preview"}}"#);
        let specs: Vec<(&str, &[u8], u32)> = vec![
            ("bfe-client", exe_bytes, 0o755),
            ("resources/asset.dat", shared_data, 0o644),
            ("resources/bfe-release.json", rel_meta.as_bytes(), 0o644),
        ];
        let mut files = Vec::new();
        for (rel_p, raw, mode) in specs {
            let sha = sha256_bytes(raw);
            let zst = encode_zstd_store_frame(raw);
            let blob_rel = format!("updates/blobs/{}/{sha}.zst", &sha[..2]);
            let full = http_root.join(&blob_rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, &zst).unwrap();
            files.push(ManifestFileEntry {
                path: rel_p.to_string(),
                size: raw.len() as u64,
                sha256: sha,
                mode: Some(mode),
                blob: Some(blob_rel),
                compressed_size: Some(zst.len() as u64),
            });
        }
        let manifest = PlatformManifest {
            version: ver.to_string(),
            release_id: Some(rel_id.to_string()),
            revision: Some("4b59932a".to_string()),
            platform: "linux-x64".to_string(),
            executable: "bfe-client".to_string(),
            server_executable: None,
            files,
            links: Vec::new(),
            dirs: Vec::new(),
        };
        let manifest_zst = encode_zstd_store_frame(&serde_json::to_vec(&manifest).unwrap());
        let manifest_sha = sha256_bytes(&manifest_zst);
        let manifest_rel = format!("{rel_id}/update-linux-x64.json.zst");
        let manifest_full = http_root.join(&manifest_rel);
        fs::create_dir_all(manifest_full.parent().unwrap()).unwrap();
        fs::write(&manifest_full, &manifest_zst).unwrap();

        let payload = ChannelPayload {
            channel: "development-preview".to_string(),
            published_at: Some("2026-11-08T00:00:00Z".to_string()),
            release: ChannelRelease {
                id: rel_id.to_string(),
                version: ver.to_string(),
                revision: Some("4b59932a".to_string()),
                platforms: BTreeMap::from([(
                    "linux-x64".to_string(),
                    ChannelPlatformEntry {
                        manifest: manifest_rel,
                        sha256: manifest_sha,
                        size: manifest_zst.len() as u64,
                        total_size: None,
                    },
                )]),
                ..Default::default()
            },
        };
        let payload_bytes = serde_json::to_vec(&payload).unwrap();
        let sig = signing_key.sign(&payload_bytes);
        let env_obj = SignedChannelEnvelope {
            key: key_id.clone(),
            payload: BASE64_STANDARD.encode(&payload_bytes),
            signature: BASE64_STANDARD.encode(sig.to_bytes()),
        };
        let val = serde_json::to_value(&env_obj).unwrap();
        let chan_file = http_root.join("updates/development-preview.json");
        fs::create_dir_all(chan_file.parent().unwrap()).unwrap();
        fs::write(&chan_file, serde_json::to_vec_pretty(&val).unwrap()).unwrap();
        val
    };

    let env_332 = write_release("preview-332", "0.1.0-preview.332", b"#!/bin/sh\nexit 0\n");
    let verified = verify_envelope(&env_332, &keys).unwrap();
    assert_eq!(verified.release.version, "0.1.0-preview.332");

    // Verify compressed manifest decoding and hash checking.
    let m_bytes = fs::read(http_root.join("preview-332/update-linux-x64.json.zst")).unwrap();
    let m_entry = &verified.release.platforms["linux-x64"];
    let decoded =
        decode_and_validate_manifest(&m_bytes, &m_entry.sha256, "0.1.0-preview.332", "linux-x64")
            .unwrap();
    assert_eq!(decoded.executable, "bfe-client");
    assert!(decode_and_validate_manifest(
        &m_bytes,
        &"0".repeat(64),
        "0.1.0-preview.332",
        "linux-x64"
    )
    .is_err());

    let ctx = UpdaterContext {
        own_dir: boot_dir,
        own_version: None,
        own_channel: None,
        root: Some(update_root.clone()),
        feed_url: Some(format!("file://{}", http_root.display())),
        keys,
        platform: "linux".to_string(),
        arch: "x64".to_string(),
        argv: vec!["bfe-client".to_string()],
        is_packaged: true,
        env: BTreeMap::new(),
        home: tmp.path().to_path_buf(),
        launch_timeout_ms: 2000,
        fetch_timeout_ms: 5000,
        blob_timeout_ms: 5000,
        concurrency: 2,
        signer: None,
    };

    let res_332 = check_and_install::<fn(InstallProgress)>(&ctx, None);
    assert!(matches!(
        res_332,
        CheckOutcome::Installed {
            reused: 1,
            downloaded: 2,
            ..
        }
    ));
    assert!(versions_dir(&update_root)
        .join("0.1.0-preview.332")
        .join(INSTALL_RECORD)
        .exists());

    // Settle 0.1.0-preview.332 -> marked healthy in state.json.
    let settle_out = settle_with(&SettleOptions {
        own_dir: versions_dir(&update_root).join("0.1.0-preview.332"),
        own_version: None,
        own_channel: None,
        root: Some(update_root.clone()),
        bootstrap_version: Some("0.1.0-preview.331".to_string()),
        platform: "linux".to_string(),
        arch: "x64".to_string(),
        env: BTreeMap::new(),
        home: tmp.path().to_path_buf(),
    });
    assert!(settle_out.settled);
    assert_eq!(
        read_state(&update_root).healthy,
        vec!["0.1.0-preview.332".to_string()]
    );

    // Install 0.1.0-preview.333, fail MAX_ATTEMPTS (2) times, and verify rollback to 0.1.0-preview.332.
    write_release("preview-333", "0.1.0-preview.333", b"#!/bin/sh\nexit 1\n");
    let res_333 = check_and_install::<fn(InstallProgress)>(&ctx, None);
    assert!(matches!(res_333, CheckOutcome::Installed { .. }));
    assert_eq!(installed_versions(&update_root, Some("linux-x64")).len(), 2);

    for _ in 0..MAX_ATTEMPTS {
        record_attempt(&update_root, "0.1.0-preview.333").unwrap();
    }
    assert!(read_state(&update_root)
        .bad
        .contains(&"0.1.0-preview.333".to_string()));
    assert_eq!(
        choose_launch(&update_root, "0.1.0-preview.331", Some("linux-x64"), None)
            .unwrap()
            .version,
        "0.1.0-preview.332"
    );

    // Calling record_healthy clears bad/attempts; collect prunes versions not in keep/healthy.
    record_healthy(&update_root, "0.1.0-preview.331").unwrap();
    let pruned = collect(&update_root, &[], 2);
    assert_eq!(pruned, vec!["0.1.0-preview.333".to_string()]);
}

// ---------------------------------------------------------------------------
// 10. Content archive (.bfecontent) tests (ports the desktop host)
// ---------------------------------------------------------------------------

/// Verifies `.bfecontent` export, central directory inspection, import, hardlink deduplication,
/// game-install relocation (`relocate_preparation`), and `safe_path` traversal rejection.
///
/// Mirrors the desktop host.
#[test]
fn content_archive_exports_imports_deduplicates_hardlinks_and_relocates() {
    let tmp = TempDir::new("content-archive");
    let game = tmp.path().join("game");
    let source = tmp.path().join("source");
    let archive = tmp.path().join("battlefront.bfecontent");
    let dest = tmp.path().join("dest");

    make_install(&game, false);
    make_content(&source, &["bes1a", "tat1i"], true, Some(&game));

    // Create a hardlink inside maps/tat1i to verify hardlink deduplication.
    let hl_src = source.join("maps/bes1a/scene.json");
    let hl_dst = source.join("maps/tat1i/linked.json");
    let _ = fs::hard_link(&hl_src, &hl_dst);

    // Export the prepared content directory into a `.bfecontent` archive.
    let exported = export_content(&source, &archive, None).unwrap();
    assert_eq!(exported.maps, vec!["bes1a", "tat1i"]);
    assert!(archive.exists());

    // Inspect the archive's central directory and manifest without extracting files.
    let info = inspect_archive(&archive).unwrap();
    assert_eq!(info.maps, vec!["bes1a", "tat1i"]);
    assert_eq!(info.total_bytes, exported.bytes);

    // Cancelling after verified extraction must leave no installed or staging data.
    let cancelled_dest = tmp.path().join("cancelled");
    let result = import_content_with_progress(&archive, &cancelled_dest, |_, _, done, _| {
        if done > 0 {
            Err("cancelled".into())
        } else {
            Ok(())
        }
    });
    assert_eq!(result.unwrap_err(), "cancelled");
    assert!(fs::read_dir(&cancelled_dest).unwrap().next().is_none());

    // Import the archive into a fresh parent directory and verify `<dir>/.bfe-import.json`.
    let imported = import_content(&archive, &dest).unwrap();
    assert_eq!(imported.family, GameFamily::Swbf1);
    assert_eq!(imported.maps, vec!["bes1a", "tat1i"]);
    assert!(imported.content_dir.join(RECEIPT_NAME).exists());

    // Relocate imported content to a matching install copy.
    let second_install = tmp.path().join("second-install");
    make_install(&second_install, false);
    let reloc_ok = relocate_preparation(&imported.content_dir, &second_install, None).unwrap();
    assert!(reloc_ok.ok);

    // Relocate against a modified install must fail verification.
    let bad_install = tmp.path().join("bad-install");
    make_install(&bad_install, false);
    fs::write(
        bad_install.join("GameData/Data/_LVL_PC/SIDE/all.lvl"),
        "different-bytes",
    )
    .unwrap();
    let reloc_bad = relocate_preparation(&imported.content_dir, &bad_install, None).unwrap();
    assert!(!reloc_bad.ok);

    // Path safety checks reject traversal (`..`) and Windows reserved device names (`con.txt`).
    assert!(safe_path("../etc/passwd", true).is_err());
    assert!(safe_path("maps/con.txt", true).is_err());
    assert!(safe_path("maps/bes1a/scene.json", true).is_ok());
}

// ---------------------------------------------------------------------------
// Interop with exports made by earlier releases. The fixtures are synthetic bytes
// made here; the archive layout is theirs (manifest first, `{path, size,
// mtime, [linkTo, hardlink,] sha256}` records, deflated entries, `.prepare.json`).
// ---------------------------------------------------------------------------

/// One synthetic archive entry: name, payload, whether to deflate it (the client
/// exporter does, level 3), general-purpose flags and the Unix mode in the attributes.
struct ZipItem {
    name: String,
    data: Vec<u8>,
    deflate: bool,
    flags: u16,
    mode: u32,
}

impl ZipItem {
    fn file(name: &str, data: Vec<u8>, deflate: bool) -> Self {
        Self {
            name: name.into(),
            data,
            deflate,
            flags: 0x0800,
            mode: 0o100644,
        }
    }
}

/// Writes a plain ZIP (no ZIP64: the fixtures stay far under 4 GiB) the way `yazl` lays one
/// out: a local header and payload per entry, then the central directory and end record.
fn write_zip(path: &Path, items: &[ZipItem]) {
    use std::io::Write;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for item in items {
        let crc = crc32fast::hash(&item.data);
        let payload = if item.deflate {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(3));
            enc.write_all(&item.data).unwrap();
            enc.finish().unwrap()
        } else {
            item.data.clone()
        };
        let method: u16 = if item.deflate { 8 } else { 0 };
        let offset = out.len() as u32;
        let name = item.name.as_bytes();
        // Fields shared by the local and central headers, from the flags on.
        let mut common = Vec::new();
        common.extend_from_slice(&item.flags.to_le_bytes());
        common.extend_from_slice(&method.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0x21u16.to_le_bytes());
        common.extend_from_slice(&crc.to_le_bytes());
        common.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        common.extend_from_slice(&(item.data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes()); // extra length
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&common);
        out.extend_from_slice(name);
        out.extend_from_slice(&payload);
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&0x031eu16.to_le_bytes()); // made by Unix, version 3.0
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&common);
        central.extend_from_slice(&[0u8; 6]); // comment length, disk, internal attributes
        central.extend_from_slice(&(item.mode << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    fs::write(path, out).unwrap();
}

fn sha_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// A client-form manifest record: `path`, `size`, `mtime`, `sha256`, plus `linkTo` and
/// `hardlink` for an alias.
fn record(path: &str, data: &[u8], mtime: f64, alias: Option<(&str, bool)>) -> Value {
    let mut r = json!({"path": path, "size": data.len(), "mtime": mtime, "sha256": sha_hex(data)});
    if let Some((target, hardlink)) = alias {
        r["linkTo"] = json!(target);
        r["hardlink"] = json!(hardlink);
    }
    r
}

/// Writes a synthetic archive in the client's form and returns the payload of the big file.
fn browser_archive(path: &Path, big_len: usize, deflate: bool) -> Vec<u8> {
    let common = br#"{"ok":true}"#.to_vec();
    let map = br#"{"meshes":[{}]}"#.to_vec();
    let state = br#"{"version":2}"#.to_vec();
    // Zeros deflate to almost nothing, so a 70 MiB entry keeps the test quick while still
    // being past the old importer's 64 MiB in-memory limit.
    let big = vec![0u8; big_len];
    let manifest = json!({
        "format": "battlefront-eternal-content",
        "version": 1,
        "created": "2026-11-09T12:00:00.000Z",
        "source": {"base": "GameData", "files": [{"path": "Data/_LVL_PC/all.lvl", "size": 3, "sha256": sha_hex(b"lvl")}]},
        "files": [
            record(".prepare.json", &state, 1700000000000.5, None),
            record("audio/music/big.bin", &big, 1700000001000.0, None),
            record("common/common.json", &common, 1700000002000.0, None),
            record("common/Alias.json", &common, 1700000002000.0, Some(("common/common.json", false))),
            record("maps/bes1/map.json", &map, 1700000003000.0, None),
            record("maps/bes1/map-link.json", &map, 1700000003000.0, Some(("maps/bes1/map.json", true))),
        ],
    });
    write_zip(
        path,
        &[
            ZipItem {
                mode: 0o100664,
                ..ZipItem::file(
                    "bfe-content-manifest.json",
                    serde_json::to_vec(&manifest).unwrap(),
                    deflate,
                )
            },
            ZipItem::file(".prepare.json", state, deflate),
            ZipItem::file("audio/music/big.bin", big.clone(), deflate),
            ZipItem::file("common/common.json", common, deflate),
            ZipItem::file("maps/bes1/map.json", map, deflate),
        ],
    );
    big
}

#[test]
fn content_archive_imports_the_browser_builds_archive_form() {
    for deflate in [true, false] {
        let tmp = TempDir::new("browser-archive");
        let archive = tmp.path().join("export.bfepack");
        let dest = tmp.path().join("dest");
        let big = browser_archive(&archive, 70 * 1024 * 1024, deflate);

        let info = inspect_archive(&archive).unwrap();
        assert_eq!(info.files, 6);
        assert_eq!(info.maps, vec!["bes1"]);
        assert_eq!(info.created.as_deref(), Some("2026-11-09T12:00:00.000Z"));

        // Progress is in bytes, moves through the big file chunk by chunk, and ends at the total.
        let total_bytes = big.len() as u64 + 11 + 15 + 13 + 11 + 15;
        let mut calls = 0usize;
        let mut last = (String::new(), 0u64, 0u64);
        let imported =
            import_content_with_progress(&archive, &dest, |phase, _file, done, total| {
                calls += 1;
                assert!(
                    done >= last.1 || phase != last.0,
                    "bytes only go forward within a phase"
                );
                last = (phase.to_string(), done, total);
                Ok(())
            })
            .unwrap();
        assert!(
            calls > 1000,
            "a 70 MiB file reports about every 64 KiB, got {calls} calls"
        );
        assert_eq!(
            last,
            (
                "Restoring shared content".to_string(),
                total_bytes,
                total_bytes
            )
        );
        assert_eq!(imported.family, GameFamily::Swbf1);
        assert_eq!(imported.maps, vec!["bes1"]);

        let dir = &imported.content_dir;
        assert_eq!(fs::read(dir.join("audio/music/big.bin")).unwrap(), big);
        assert_eq!(
            fs::read(dir.join("common/Alias.json")).unwrap(),
            br#"{"ok":true}"#
        );
        assert_eq!(
            fs::read(dir.join("maps/bes1/map-link.json")).unwrap(),
            br#"{"meshes":[{}]}"#
        );
        // The manifest's mtime is restored on the stored files.
        let mtime = fs::metadata(dir.join("common/common.json"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            mtime
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
            1700000002000
        );
        // The receipt is the manifest, so the client build's `relocatePreparation` can read it.
        let receipt: Value =
            serde_json::from_slice(&fs::read(dir.join(RECEIPT_NAME)).unwrap()).unwrap();
        assert_eq!(receipt["format"], "battlefront-eternal-content");
        assert_eq!(receipt["source"]["base"], "GameData");
        assert_eq!(receipt["files"].as_array().unwrap().len(), 6);
    }
}

#[test]
fn content_archive_import_cancels_within_a_chunk_and_cleans_up() {
    let tmp = TempDir::new("cancel-archive");
    let archive = tmp.path().join("export.bfepack");
    let dest = tmp.path().join("dest");
    browser_archive(&archive, 70 * 1024 * 1024, true);
    let mut after_cancel = 0usize;
    let mut cancelled = false;
    let result = import_content_with_progress(&archive, &dest, |_, _, done, _| {
        if cancelled {
            after_cancel += 1;
        }
        if done > 1024 * 1024 {
            cancelled = true;
            return Err("cancelled".into());
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "cancelled");
    // The callback is not called again once it refused: the copy stops at that chunk.
    assert_eq!(after_cancel, 0);
    assert!(
        fs::read_dir(&dest).unwrap().next().is_none(),
        "no staging directory is left"
    );
}

#[test]
fn content_archive_export_is_the_browser_builds_form() {
    let tmp = TempDir::new("export-form");
    let game = tmp.path().join("game");
    let source = tmp.path().join("source");
    let archive = tmp.path().join("out.bfepack");
    make_install(&game, false);
    make_content(&source, &["bes1a"], true, Some(&game));
    fs::create_dir_all(source.join("audio")).unwrap();
    fs::write(source.join("audio/a.bin"), vec![7u8; 100_000]).unwrap();
    fs::hard_link(source.join("audio/a.bin"), source.join("audio/b-link.bin")).unwrap();
    // Two files that differ only by letter case need a case-sensitive disk: on Windows the
    // second write would replace the first, so the case-variant alias is checked off Windows.
    #[cfg(not(windows))]
    {
        fs::write(source.join("audio/Case.json"), "{}").unwrap();
        fs::write(source.join("audio/case.json"), "{}").unwrap();
    }

    let exported = export_content(&source, &archive, None).unwrap();
    assert_eq!(exported.maps, vec!["bes1a"]);

    let mut file = File::open(&archive).unwrap();
    let entries = read_zip_entries(&mut file).unwrap();
    // The manifest is the first entry in the file, then the stored files (aliases have none).
    assert_eq!(entries["bfe-content-manifest.json"].offset, 0);
    assert_eq!(
        entries["bfe-content-manifest.json"].external_attrs >> 16,
        0o100664
    );
    for name in [
        ".prepare.json",
        "common/common.json",
        "sides/all/manifest.json",
        "audio/a.bin",
    ] {
        assert_eq!(entries[name].external_attrs >> 16, 0o100644, "{name}");
        assert!(entries[name].offset > 0, "{name}");
    }
    assert!(
        !entries.contains_key("audio/b-link.bin"),
        "a hardlink has no payload entry"
    );
    #[cfg(not(windows))]
    assert!(entries.contains_key("audio/Case.json") != entries.contains_key("audio/case.json"));

    // The manifest is stored, so its text sits right after its local header (30 bytes + name).
    let raw = fs::read(&archive).unwrap();
    let start = 30 + "bfe-content-manifest.json".len();
    let text = std::str::from_utf8(
        &raw[start..start + entries["bfe-content-manifest.json"].size as usize],
    )
    .unwrap();
    assert!(
        text.starts_with(r#"{"format":"battlefront-eternal-content","version":1,"created":""#),
        "compact JSON in the browser's key order, got {text:.80}"
    );
    assert!(
        text.contains(r#""path":".prepare.json","size":"#),
        "records start with path, then size"
    );
    let manifest: Value = serde_json::from_str(text).unwrap();
    let mut keys: Vec<_> = manifest.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["created", "files", "format", "source", "version"]);
    assert_eq!(manifest["source"]["base"], "GameData");
    for rec in manifest["files"].as_array().unwrap() {
        let mut keys: Vec<_> = rec.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        let alias = rec.get("linkTo").is_some();
        let want: &[&str] = if alias {
            &["hardlink", "linkTo", "mtime", "path", "sha256", "size"]
        } else {
            &["mtime", "path", "sha256", "size"]
        };
        assert_eq!(keys, want, "{rec}");
        assert!(rec["mtime"].is_f64() || rec["mtime"].is_u64(), "{rec}");
    }
    let link = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "audio/b-link.bin")
        .unwrap();
    assert_eq!(link["linkTo"], "audio/a.bin");
    assert_eq!(link["hardlink"], true);
    let created = manifest["created"].as_str().unwrap();
    assert_eq!(created.len(), 24);
    assert!(
        created.ends_with('Z') && created.as_bytes()[10] == b'T',
        "{created}"
    );

    // The archive imports back into `<dir>/`, and a re-export of the import is the same set of records.
    let imported = import_content(&archive, &tmp.path().join("dest")).unwrap();
    assert_eq!(
        fs::read(imported.content_dir.join("audio/b-link.bin")).unwrap(),
        vec![7u8; 100_000]
    );
}

#[test]
fn content_archive_rejects_what_the_browser_build_rejects() {
    let tmp = TempDir::new("reject-archive");
    let dest = tmp.path().join("dest");
    let common = b"{}".to_vec();
    let map = b"{}".to_vec();
    let rec = |p: &str, d: &[u8]| record(p, d, 1.0, None);
    let manifest = |files: Vec<Value>| {
        serde_json::to_vec(&json!({"format": "battlefront-eternal-content", "version": 1, "created": "x", "source": null, "files": files})).unwrap()
    };
    let good = vec![
        rec("common/common.json", &common),
        rec("maps/m/map.json", &map),
    ];
    let items = |manifest: Vec<u8>| {
        vec![
            ZipItem::file("bfe-content-manifest.json", manifest, true),
            ZipItem::file("common/common.json", common.clone(), true),
            ZipItem::file("maps/m/map.json", map.clone(), true),
        ]
    };
    let attempt = |name: &str, items: Vec<ZipItem>| -> String {
        let path = tmp.path().join(format!("{name}.bfepack"));
        write_zip(&path, &items);
        import_content(&path, &dest).unwrap_err()
    };
    // Not an export at all.
    assert_eq!(
        attempt(
            "plain",
            vec![ZipItem::file("common/x.json", b"x".to_vec(), true)]
        ),
        "This file is not a Battlefront Eternal content export"
    );
    // An entry outside the content roots is refused before the manifest is even looked for.
    assert_eq!(
        attempt(
            "readme",
            vec![ZipItem::file("readme.txt", b"x".to_vec(), true)]
        ),
        "Not prepared game content: readme.txt"
    );
    // No playable map.
    let no_map = vec![rec("common/common.json", &common)];
    assert_eq!(
        attempt(
            "nomap",
            vec![
                ZipItem::file("bfe-content-manifest.json", manifest(no_map), true),
                ZipItem::file("common/common.json", common.clone(), true)
            ]
        ),
        "Export has no playable prepared maps"
    );
    // A wrong hash.
    let mut bad = good.clone();
    bad[1]["sha256"] = json!(sha_hex(b"other"));
    assert_eq!(
        attempt("hash", items(manifest(bad))),
        "Checksum mismatch: maps/m/map.json. The export is damaged or incomplete."
    );
    // A path outside the content roots, and a traversal.
    let mut outside = good.clone();
    outside.push(rec("tools/x.py", b"x"));
    assert_eq!(
        attempt("outside", items(manifest(outside))),
        "Not prepared game content: tools/x.py"
    );
    let mut up = good.clone();
    up.push(rec("common/../x", b"x"));
    assert_eq!(
        attempt("up", items(manifest(up))),
        "Unsafe archive path: common/../x"
    );
    // Encrypted and non-regular entries.
    let mut enc = items(manifest(good.clone()));
    enc[1].flags |= 1;
    assert_eq!(
        attempt("enc", enc),
        "Encrypted content exports are not supported"
    );
    let mut link = items(manifest(good.clone()));
    link[2].mode = 0o120777;
    assert_eq!(
        attempt("symlink", link),
        "Only regular files are allowed in content exports"
    );
    // An entry the manifest does not list.
    let mut extra = items(manifest(good.clone()));
    extra.push(ZipItem::file("common/extra.json", b"{}".to_vec(), true));
    assert_eq!(
        attempt("extra", extra),
        "Archive files do not match the manifest"
    );
    assert!(
        fs::read_dir(&dest).unwrap().next().is_none(),
        "failed imports leave nothing behind"
    );
}

/// Verifies `read_zip_entries`, `inspect_archive`, and `import_content` return errors
/// and never panic when fed a truncated archive, a garbage file, or an archive whose
/// central directory points outside the file.
#[test]
fn content_archive_rejects_truncated_garbage_and_out_of_bounds_archives() {
    let tmp = TempDir::new("malformed-archives");
    let source = tmp.path().join("source");
    let valid_archive = tmp.path().join("valid.bfecontent");
    let dest = tmp.path().join("dest");

    make_content(&source, &["bes1a"], true, None);
    export_content(&source, &valid_archive, None).unwrap();
    let valid_bytes = fs::read(&valid_archive).unwrap();

    // 1. Garbage file: arbitrary non-ZIP bytes (both shorter than 22 bytes and longer than 22 bytes).
    let short_garbage = tmp.path().join("short.bfecontent");
    fs::write(&short_garbage, b"not a zip").unwrap();
    assert!(read_zip_entries(&mut File::open(&short_garbage).unwrap()).is_err());
    assert!(inspect_archive(&short_garbage).is_err());
    assert!(import_content(&short_garbage, &dest).is_err());

    let long_garbage = tmp.path().join("garbage.bfecontent");
    fs::write(&long_garbage, [0xdeu8; 256]).unwrap();
    assert!(read_zip_entries(&mut File::open(&long_garbage).unwrap()).is_err());
    assert!(inspect_archive(&long_garbage).is_err());
    assert!(import_content(&long_garbage, &dest).is_err());

    // 2. Truncated archive: slice off the trailing EOCD and central directory bytes,
    // and also test an archive with a valid EOCD whose central directory entry is truncated mid-header.
    let truncated = tmp.path().join("truncated.bfecontent");
    fs::write(&truncated, &valid_bytes[..valid_bytes.len() / 2]).unwrap();
    assert!(read_zip_entries(&mut File::open(&truncated).unwrap()).is_err());
    assert!(inspect_archive(&truncated).is_err());
    assert!(import_content(&truncated, &dest).is_err());

    // Build an archive whose EOCD claims 1 entry in a 10-byte central directory (smaller than 46-byte header).
    let mut trunc_cd = vec![0u8; 10];
    trunc_cd[0..4].copy_from_slice(&0x02014b50u32.to_le_bytes());
    trunc_cd.extend_from_slice(&0x06054b50u32.to_le_bytes());
    trunc_cd.extend_from_slice(&0u16.to_le_bytes());
    trunc_cd.extend_from_slice(&0u16.to_le_bytes());
    trunc_cd.extend_from_slice(&1u16.to_le_bytes());
    trunc_cd.extend_from_slice(&1u16.to_le_bytes());
    trunc_cd.extend_from_slice(&10u32.to_le_bytes());
    trunc_cd.extend_from_slice(&0u32.to_le_bytes());
    trunc_cd.extend_from_slice(&0u16.to_le_bytes());
    let trunc_cd_file = tmp.path().join("truncated-cd.bfecontent");
    fs::write(&trunc_cd_file, &trunc_cd).unwrap();
    assert!(read_zip_entries(&mut File::open(&trunc_cd_file).unwrap()).is_err());
    assert!(inspect_archive(&trunc_cd_file).is_err());
    assert!(import_content(&trunc_cd_file, &dest).is_err());

    // 3. Archive with a central directory pointing outside the file (both standard EOCD and ZIP64 locator).
    let mut oob_bytes = valid_bytes.clone();
    let eocd_start = oob_bytes.len() - 22;
    // Patch `central_offset` (EOCD bytes 16..20) to point well past `oob_bytes.len()`.
    let bogus_offset = (oob_bytes.len() as u32).saturating_add(100_000);
    oob_bytes[eocd_start + 16..eocd_start + 20].copy_from_slice(&bogus_offset.to_le_bytes());
    let oob_archive = tmp.path().join("oob-cd.bfecontent");
    fs::write(&oob_archive, &oob_bytes).unwrap();
    let oob_err = read_zip_entries(&mut File::open(&oob_archive).unwrap()).unwrap_err();
    assert!(oob_err.contains("out of bounds"));
    assert!(inspect_archive(&oob_archive).is_err());
    assert!(import_content(&oob_archive, &dest).is_err());

    // Also test a hostile ZIP64 EOCD locator whose 64-bit `eocd64_offset` points outside the file.
    let mut zip64_oob = Vec::new();
    zip64_oob.extend_from_slice(&0x07064b50u32.to_le_bytes());
    zip64_oob.extend_from_slice(&0u32.to_le_bytes());
    zip64_oob.extend_from_slice(&999_999_999u64.to_le_bytes());
    zip64_oob.extend_from_slice(&1u32.to_le_bytes());
    zip64_oob.extend_from_slice(&0x06054b50u32.to_le_bytes());
    zip64_oob.extend_from_slice(&[0u8; 18]);
    let zip64_oob_file = tmp.path().join("oob-zip64.bfecontent");
    fs::write(&zip64_oob_file, &zip64_oob).unwrap();
    assert!(read_zip_entries(&mut File::open(&zip64_oob_file).unwrap()).is_err());
    assert!(inspect_archive(&zip64_oob_file).is_err());
    assert!(import_content(&zip64_oob_file, &dest).is_err());
}

#[test]
fn discover_gog_honors_the_browser_xdg_config_manifest_location() {
    let temp = TempDir::new("gog-xdg");
    let home = temp.path().join("home");
    let config = temp.path().join("custom-config");
    let game = temp.path().join("GOG Games/Star Wars Battlefront");
    make_install(&game, false);
    let manifest = config.join("heroic/gog_store/installed.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(
        &manifest,
        serde_json::json!({"installed":[{"title":"Star Wars Battlefront","install_path":game}]})
            .to_string(),
    )
    .unwrap();
    let env = BTreeMap::from([(
        "XDG_CONFIG_HOME".into(),
        config.to_string_lossy().into_owned(),
    )]);
    let records = bfe_desktop::discover::gog_records("linux", Some(&home), &env);
    assert_eq!(records, vec![game]);
}

#[test]
fn discover_finds_swbf2_across_steam_gog_and_heroic_without_cross_matching() {
    let tmp = TempDir::new("discover-swbf2");
    let steam_root = tmp.path().join(".local/share/Steam");
    let bf1_steam = steam_root.join("steamapps/common/Star Wars Battlefront (Classic, 2004)");
    let bf2_steam = steam_root.join("steamapps/common/Star Wars Battlefront II");
    let bf2_heroic = tmp.path().join("Games/Heroic/Star Wars - Battlefront II");
    let wine_prefix = tmp.path().join(".wine");
    let bf1_wine = wine_prefix.join("drive_c/GOG Games/Star Wars - Battlefront");
    let bf2_wine = wine_prefix.join("drive_c/GOG Games/Star Wars - Battlefront II");

    fs::create_dir_all(steam_root.join("steamapps")).unwrap();
    make_install(&bf1_steam, false);
    make_swbf2_install(&bf2_steam, false);
    make_swbf2_install(&bf2_heroic, false);
    make_install(&bf1_wine, false);
    make_swbf2_install(&bf2_wine, false);

    fs::write(
        steam_root
            .join("steamapps")
            .join(format!("appmanifest_{BF1_STEAM_APP}.acf")),
        "\"AppState\" { \"installdir\" \"Star Wars Battlefront (Classic, 2004)\" }\n",
    )
    .unwrap();
    fs::write(
        steam_root
            .join("steamapps")
            .join(format!("appmanifest_{BF2_STEAM_APP}.acf")),
        "\"AppState\" { \"installdir\" \"Star Wars Battlefront II\" }\n",
    )
    .unwrap();

    // Registry parsing keeps released 2004 candidate extraction (no name vetoes;
    // on-disk `inspect_install` separates families) while 2005 parsing isolates 2005.
    let reg = r#"
[Software\\Wow6432Node\\GOG.com\\Games\\1421404581] 1700000001
"gameName"="STAR WARS Battlefront"
"path"="C:\\GOG Games\\Star Wars - Battlefront"

[Software\\Wow6432Node\\GOG.com\\Games\\1421404582] 1700000002
"gameName"="STAR WARS Battlefront II"
"path"="C:\\GOG Games\\Star Wars - Battlefront II"
"#;
    assert_eq!(
        parse_gog_registry_for(reg, Some(&wine_prefix), GameFamily::Swbf1),
        vec![bf1_wine.clone(), bf2_wine.clone()]
    );
    assert_eq!(
        parse_gog_registry_for(reg, Some(&wine_prefix), GameFamily::Swbf2),
        vec![bf2_wine.clone()]
    );

    // Heroic installed.json keeps released 2004 candidate extraction while 2005 isolates 2005.
    let heroic_json = serde_json::to_string(&json!({
        "installed": [
            { "title": "STAR WARS Battlefront", "install_path": bf1_steam },
            { "title": "STAR WARS Battlefront II", "install_path": bf2_heroic }
        ]
    }))
    .unwrap();
    assert_eq!(
        parse_heroic_installed_for(&heroic_json, GameFamily::Swbf1),
        vec![bf1_steam.clone(), bf2_heroic.clone()]
    );
    assert_eq!(
        parse_heroic_installed_for(&heroic_json, GameFamily::Swbf2),
        vec![bf2_heroic.clone()]
    );
    fs::create_dir_all(tmp.path().join(".config/heroic/gog_store")).unwrap();
    fs::write(
        tmp.path().join(".config/heroic/gog_store/installed.json"),
        &heroic_json,
    )
    .unwrap();

    let opts = FindGameOptions {
        platform: "linux".to_string(),
        home: Some(tmp.path().to_path_buf()),
        env: BTreeMap::new(),
        extra: vec![],
    };

    let all_bf1 = find_game_installs_for(&opts, GameFamily::Swbf1);
    assert!(all_bf1.iter().all(|i| i.family == GameFamily::Swbf1));
    assert!(all_bf1.iter().any(|i| i.dir == bf1_steam));
    assert!(all_bf1.iter().any(|i| i.dir == bf1_wine));
    assert!(!all_bf1.iter().any(|i| i.dir == bf2_steam || i.dir == bf2_heroic || i.dir == bf2_wine));

    let found_steam_bf1 = find_steam_install_for(&opts, GameFamily::Swbf1).unwrap();
    assert_eq!(found_steam_bf1.dir, bf1_steam);
    assert_eq!(found_steam_bf1.family, GameFamily::Swbf1);

    let found_steam_bf2 = find_steam_install_for(&opts, GameFamily::Swbf2).unwrap();
    assert_eq!(found_steam_bf2.dir, bf2_steam);
    assert_eq!(found_steam_bf2.family, GameFamily::Swbf2);

    let found_gog_bf2 = find_gog_install_for(&opts, GameFamily::Swbf2).unwrap();
    assert_eq!(found_gog_bf2.dir, bf2_heroic);
    assert_eq!(found_gog_bf2.source, "gog");
    assert_eq!(found_gog_bf2.family, GameFamily::Swbf2);

    let all_bf2 = find_game_installs_for(&opts, GameFamily::Swbf2);
    assert!(all_bf2.iter().all(|i| i.family == GameFamily::Swbf2));
    assert_eq!(all_bf2[0].dir, bf2_steam);
    assert!(all_bf2.iter().any(|i| i.dir == bf2_heroic));
    assert!(!all_bf2.iter().any(|i| i.dir == bf1_steam));
    assert_eq!(
        find_game_install_for(&opts, GameFamily::Swbf2).unwrap().dir,
        bf2_steam
    );
}

#[test]
fn settings_load_legacy_as_swbf1_without_rewriting_and_save_per_family() {
    let tmp = TempDir::new("settings-per-family");
    let file = tmp.path().join("desktop-settings.json");
    let legacy_json = serde_json::to_string_pretty(&json!({
        "contentDir": "/data/content",
        "gameDir": "/games/bf1",
        "preparations": {
            "/data/content": {
                "gameDir": "/games/bf1",
                "addOns": ["zz9"],
                "updatedAt": "2026-01-01T00:00:00Z"
            }
        }
    }))
    .unwrap();
    fs::write(&file, &legacy_json).unwrap();

    let store = SettingsStore::new(&file);
    let loaded = store.load();
    assert_eq!(loaded.game_dir_for(GameFamily::Swbf1), Some("/games/bf1"));
    assert_eq!(loaded.game_dir_for(GameFamily::Swbf2), None);
    assert_eq!(
        loaded.preparations_for(GameFamily::Swbf1)["/data/content"].game_dir,
        "/games/bf1"
    );
    assert!(loaded.preparations_for(GameFamily::Swbf2).is_empty());
    assert!(!loaded.extra.contains_key("games"));
    // Loading alone must not rewrite the existing settings file on disk.
    assert_eq!(fs::read_to_string(&file).unwrap(), legacy_json);

    // Saving a swbf2 game_dir and preparation writes only `games.swbf2` while
    // keeping top-level swbf1 fields as the single source of truth (no `games.swbf1`).
    let mut game_dirs = BTreeMap::new();
    game_dirs.insert(GameFamily::Swbf2, Some("/games/bf2".to_string()));
    let mut bf2_preps = BTreeMap::new();
    bf2_preps.insert(
        "/data/content".to_string(),
        PreparationRecord {
            game_dir: "/games/bf2".to_string(),
            add_ons: vec![],
            updated_at: "2026-02-01T00:00:00Z".to_string(),
        },
    );
    let mut game_preparations = BTreeMap::new();
    game_preparations.insert(GameFamily::Swbf2, bf2_preps);

    let saved = store
        .save(&SettingsPatch {
            game_dirs,
            game_preparations,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(saved.game_dir_for(GameFamily::Swbf1), Some("/games/bf1"));
    assert_eq!(saved.game_dir_for(GameFamily::Swbf2), Some("/games/bf2"));
    let games = saved.extra.get("games").and_then(Value::as_object).unwrap();
    assert!(!games.contains_key("swbf1"));
    assert!(games.contains_key("swbf2"));

    let reloaded = store.load();
    assert_eq!(reloaded.game_dir.as_deref(), Some("/games/bf1"));
    assert_eq!(reloaded.game_dir_for(GameFamily::Swbf1), Some("/games/bf1"));
    assert_eq!(reloaded.game_dir_for(GameFamily::Swbf2), Some("/games/bf2"));
    assert_eq!(
        reloaded.preparations_for(GameFamily::Swbf1)["/data/content"].add_ons,
        vec!["zz9"]
    );
    assert_eq!(
        reloaded.preparations_for(GameFamily::Swbf2)["/data/content"].game_dir,
        "/games/bf2"
    );
}

#[test]
fn settings_and_prepare_state_golden_round_trip_with_released_shape() {
    // The released build's DesktopSettings and PrepareState structs, so golden
    // byte-for-byte equality and downgrade and re-upgrade round trips are checked
    // against the released schema itself.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ReleasedDesktopSettings {
        #[serde(skip_serializing_if = "Option::is_none")]
        chosen_content_dir: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_dir: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        found_content_dir: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        preparing_content_dir: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        game_dir: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        enhanced_sound: Option<bool>,
        #[serde(default = "default_chan")]
        update_channel: String,
        #[serde(default = "default_yes")]
        auto_check_updates: bool,
        #[serde(default = "default_yes")]
        discord_presence: bool,
        #[serde(default)]
        preparations: BTreeMap<String, PreparationRecord>,
        #[serde(skip_serializing_if = "Option::is_none")]
        presence: Option<PresenceSettingsRecord>,
        #[serde(skip_serializing_if = "Option::is_none")]
        steam: Option<SteamSettingsRecord>,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    }
    fn default_chan() -> String {
        "stable".to_string()
    }
    fn default_yes() -> bool {
        true
    }

    #[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ReleasedPrepareState {
        version: Option<u32>,
        map_import_version: Option<u32>,
        muzzle_version: Option<u32>,
        common_version: Option<u32>,
        complete: Option<bool>,
        game: Option<String>,
        add_ons: Option<Vec<String>>,
        failed: Option<Vec<Value>>,
        skipped: Option<Vec<Value>>,
        failures: Option<Vec<PrepareFailureRecord>>,
        extras: Option<PrepareStateExtras>,
    }

    let tmp = TempDir::new("settings-golden");

    // 1. Released-shape desktop-settings.json golden cases: default, chosen game dir,
    //    preparation records, and unknown extra keys must read and resave byte-for-byte
    //    identically to the released struct.
    let settings_cases = [
        ("default", json!({})),
        (
            "chosen-game",
            json!({
                "contentDir": "/data/content",
                "chosenContentDir": "/data/content",
                "gameDir": "/games/bf1",
                "enhancedSound": true
            }),
        ),
        (
            "with-preparations",
            json!({
                "contentDir": "/data/content",
                "chosenContentDir": "/data/content",
                "gameDir": "/games/bf1",
                "preparations": {
                    "/data/content": {
                        "gameDir": "/games/bf1",
                        "addOns": ["zz9"],
                        "updatedAt": "2026-01-01T00:00:00Z"
                    }
                }
            }),
        ),
        (
            "with-extra",
            json!({
                "gameDir": "/games/bf1",
                "futureTopLevelFlag": true,
                "customNested": { "a": 1, "b": "two" }
            }),
        ),
    ];

    for (label, input_val) in settings_cases {
        let input = serde_json::to_string_pretty(&input_val).unwrap();
        let expected_released: ReleasedDesktopSettings = serde_json::from_str(&input).unwrap();
        let expected_bytes = serde_json::to_string_pretty(&expected_released).unwrap();

        let file = tmp.path().join(format!("settings-{label}.json"));
        fs::write(&file, &input).unwrap();
        let store = SettingsStore::new(&file);
        store.save(&SettingsPatch::default()).unwrap();
        let actual_bytes = fs::read_to_string(&file).unwrap();
        assert_eq!(
            actual_bytes, expected_bytes,
            "desktop-settings golden mismatch for {label}"
        );
    }

    // 2. Released-shape .prepare.json golden cases: read and resaved by PrepareState
    //    must equal what the released struct produces byte-for-byte.
    let prepare_cases = [
        ("default", json!({})),
        (
            "chosen-game",
            json!({
                "version": 2,
                "mapImportVersion": 3,
                "muzzleVersion": 4,
                "commonVersion": 5,
                "complete": true,
                "game": "/games/bf1/GameData/Data/_LVL_PC",
                "addOns": [],
                "failed": [],
                "skipped": []
            }),
        ),
        (
            "with-failures-and-extra",
            json!({
                "version": 2,
                "complete": false,
                "game": "/games/bf1/GameData/Data/_LVL_PC",
                "addOns": ["zz9"],
                "failed": ["map:qq3a"],
                "skipped": [],
                "failures": [{ "id": "map:qq3a", "label": "Made-up map", "error": "bad" }],
                "extras": { "enhancedSound": true, "soundSteps": 4 },
                "unknownFutureKey": { "nested": true }
            }),
        ),
    ];

    for (label, input_val) in prepare_cases {
        let input = serde_json::to_string_pretty(&input_val).unwrap();
        let expected_released: ReleasedPrepareState = serde_json::from_str(&input).unwrap();
        let expected_bytes = serde_json::to_string_pretty(&expected_released).unwrap();

        let parsed: PrepareState = serde_json::from_str(&input).unwrap();
        let actual_bytes = serde_json::to_string_pretty(&parsed).unwrap();
        assert_eq!(
            actual_bytes, expected_bytes,
            ".prepare.json golden mismatch for {label}"
        );
    }

    // 3. Downgrade and re-upgrade round-trip:
    //    New build writes a 2005-only change -> released struct loads it with every 2004 value
    //    intact, edits 2004 gameDir and preparations, resaves -> new build loads it and sees
    //    BOTH the released build's 2004 edits AND the untouched 2005 values.
    let rt_file = tmp.path().join("roundtrip-settings.json");
    let store = SettingsStore::new(&rt_file);
    let mut initial_bf1_preps = BTreeMap::new();
    initial_bf1_preps.insert(
        "/data/content".to_string(),
        PreparationRecord {
            game_dir: "/games/bf1-old".to_string(),
            add_ons: vec!["zz9".to_string()],
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        },
    );
    store
        .save(&SettingsPatch {
            game_dir: Some(Some("/games/bf1-old".to_string())),
            preparations: Some(initial_bf1_preps),
            ..Default::default()
        })
        .unwrap();

    // New build makes a 2005-only change.
    let mut bf2_dirs = BTreeMap::new();
    bf2_dirs.insert(GameFamily::Swbf2, Some("/games/bf2".to_string()));
    let mut bf2_preps = BTreeMap::new();
    bf2_preps.insert(
        "/data/content".to_string(),
        PreparationRecord {
            game_dir: "/games/bf2".to_string(),
            add_ons: vec![],
            updated_at: "2026-02-01T00:00:00Z".to_string(),
        },
    );
    let mut game_preps = BTreeMap::new();
    game_preps.insert(GameFamily::Swbf2, bf2_preps);
    store
        .save(&SettingsPatch {
            game_dirs: bf2_dirs,
            game_preparations: game_preps,
            ..Default::default()
        })
        .unwrap();

    // Released build loads the file, sees all 2004 fields intact, edits 2004 gameDir & preps, and resaves.
    let mut released: ReleasedDesktopSettings =
        serde_json::from_str(&fs::read_to_string(&rt_file).unwrap()).unwrap();
    assert_eq!(released.game_dir.as_deref(), Some("/games/bf1-old"));
    assert_eq!(
        released.preparations["/data/content"].game_dir,
        "/games/bf1-old"
    );
    assert!(released.extra.contains_key("games"));

    released.game_dir = Some("/games/bf1-downgraded-edit".to_string());
    released.preparations.insert(
        "/data/content".to_string(),
        PreparationRecord {
            game_dir: "/games/bf1-downgraded-edit".to_string(),
            add_ons: vec!["newaddon".to_string()],
            updated_at: "2026-03-01T00:00:00Z".to_string(),
        },
    );
    fs::write(&rt_file, serde_json::to_string_pretty(&released).unwrap()).unwrap();

    // Re-upgraded new build loads the file: 2004 edits win AND 2005 values survive intact.
    let after_reupgrade = store.load();
    assert_eq!(
        after_reupgrade.game_dir_for(GameFamily::Swbf1),
        Some("/games/bf1-downgraded-edit")
    );
    assert_eq!(
        after_reupgrade.preparations_for(GameFamily::Swbf1)["/data/content"].game_dir,
        "/games/bf1-downgraded-edit"
    );
    assert_eq!(
        after_reupgrade.preparations_for(GameFamily::Swbf1)["/data/content"].add_ons,
        vec!["newaddon"]
    );
    assert_eq!(
        after_reupgrade.game_dir_for(GameFamily::Swbf2),
        Some("/games/bf2")
    );
    assert_eq!(
        after_reupgrade.preparations_for(GameFamily::Swbf2)["/data/content"].game_dir,
        "/games/bf2"
    );

    // 4. Unknown family IDs and unknown keys under `games` must never fail load
    //    and must be preserved untouched on save.
    let unknown_file = tmp.path().join("unknown-games.json");
    fs::write(
        &unknown_file,
        serde_json::to_string_pretty(&json!({
            "gameDir": "/games/bf1",
            "games": {
                "swbf2": {
                    "gameDir": "/games/bf2",
                    "futureFlag": true
                },
                "swbf3": {
                    "gameDir": "/games/future",
                    "extraOption": 42
                },
                "customScalar": "keep-me"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let unknown_store = SettingsStore::new(&unknown_file);
    let loaded_unknown = unknown_store.load();
    assert_eq!(
        loaded_unknown.game_dir_for(GameFamily::Swbf1),
        Some("/games/bf1")
    );
    assert_eq!(
        loaded_unknown.game_dir_for(GameFamily::Swbf2),
        Some("/games/bf2")
    );
    let mut update_bf2 = BTreeMap::new();
    update_bf2.insert(GameFamily::Swbf2, Some("/games/bf2-moved".to_string()));
    unknown_store
        .save(&SettingsPatch {
            game_dirs: update_bf2,
            ..Default::default()
        })
        .unwrap();
    let raw_saved: Value =
        serde_json::from_str(&fs::read_to_string(&unknown_file).unwrap()).unwrap();
    assert_eq!(raw_saved["gameDir"], "/games/bf1");
    assert_eq!(raw_saved["games"]["swbf2"]["gameDir"], "/games/bf2-moved");
    assert_eq!(raw_saved["games"]["swbf2"]["futureFlag"], true);
    assert_eq!(raw_saved["games"]["swbf3"]["gameDir"], "/games/future");
    assert_eq!(raw_saved["games"]["swbf3"]["extraOption"], 42);
    assert_eq!(raw_saved["games"]["customScalar"], "keep-me");
}

/// A tools folder publishing the 2005 generation, the lock handover and the inventory format,
/// as tools that can prepare the 2005 game do.
fn swbf2_tools_dir(at: &Path) -> PathBuf {
    let mut value: Value =
        serde_json::from_str(bfe_desktop::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();
    value["swbf2"] = json!(8);
    value["swbf2Lock"] = json!("stdin");
    value["swbf2Outputs"] = json!(1);
    fs::create_dir_all(at).unwrap();
    fs::write(at.join("content-version.json"), value.to_string()).unwrap();
    at.to_path_buf()
}

#[cfg(unix)]
#[test]
fn a_linked_spelling_of_the_2005_game_folder_counts_as_the_same_game() {
    let tmp = TempDir::new("linked-game");
    let game = tmp.path().join("real");
    make_swbf2_install(&game, false);
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&game, &link).unwrap();
    let state = PrepareState {
        game: Some(
            fs::canonicalize(bfe_desktop::prepare::game_lvl_pc_path(&game, GameFamily::Swbf2))
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ),
        ..Default::default()
    };
    for folder in [&game, &link] {
        assert!(prepared_from_for(
            Some(&state),
            Some(folder),
            GameFamily::Swbf2,
            "linux"
        ));
    }
    let other = tmp.path().join("other");
    make_swbf2_install(&other, false);
    assert!(!prepared_from_for(
        Some(&state),
        Some(&other),
        GameFamily::Swbf2,
        "linux"
    ));
}

#[test]
fn clearing_and_archives_keep_each_game_to_its_own_folder() {
    let tmp = TempDir::new("family-isolation");
    let content = tmp.path().join("content");
    let bf1_game = tmp.path().join("bf1");
    let bf2_game = tmp.path().join("bf2");
    let bf2_other = tmp.path().join("bf2-other");
    make_install(&bf1_game, false);
    make_swbf2_install(&bf2_game, false);
    make_swbf2_install(&bf2_other, false);
    let tools = swbf2_tools_dir(&tmp.path().join("tools"));

    // Populate both flat `<content>` (swbf1) and `<content>/swbf2/.content`.
    make_content(&content, &["qq7"], true, Some(&bf1_game));
    let ver = checkout_content_version().unwrap();
    let bf2_root = bfe_content::layout::family_dir(&content, GameFamily::Swbf2);
    bfe_desktop::swbf2_tree::mark_new_tree(&bf2_root).unwrap();
    fs::create_dir_all(bf2_root.join("common")).unwrap();
    let common = "{\"ok\":true}\n";
    fs::write(bf2_root.join("common/common.json"), common).unwrap();
    fs::create_dir_all(bf2_root.join("maps/testmap1")).unwrap();
    let map = "{\"id\":\"testmap1\"}\n";
    fs::write(bf2_root.join("maps/testmap1/map.json"), map).unwrap();
    fs::write(bf2_root.join("maps/testmap1/geom.bin"), b"mesh").unwrap();
    fs::write(
        bf2_root.join(bfe_content::layout::SWBF2_PREPARE_STATE_FILE),
        serde_json::to_string_pretty(&json!({
            "family": "swbf2",
            "version": ver.state,
            "mapImportVersion": ver.maps,
            "muzzleVersion": ver.sides,
            "commonVersion": ver.common,
            "swbf2Version": 8,
            "complete": true,
            "game": fs::canonicalize(bf2_game.join("GameData/data/_lvl_pc")).unwrap().to_string_lossy(),
            "addOns": [],
            "plan": ["map:testmap1", "common"],
            "done": ["common", "map:testmap1"],
            "outputs": {
                "map:testmap1": [["maps/testmap1/map.json", map.len()], ["maps/testmap1/geom.bin", 4]],
                "common": [["common/common.json", common.len()]],
                "*": [],
            },
            "failed": [],
            "skipped": [],
        }))
        .unwrap(),
    )
    .unwrap();

    // Per-family content inspection and prepare state reading stay isolated.
    assert_eq!(
        inspect_content_for(&content, GameFamily::Swbf1)
            .unwrap()
            .maps,
        vec!["qq7"]
    );
    assert_eq!(
        inspect_content_for(&content, GameFamily::Swbf2)
            .unwrap()
            .maps,
        vec!["testmap1"]
    );
    let bf2_state = read_prepare_state_for(Some(&content), GameFamily::Swbf2).unwrap();
    assert!(prepared_from_for(
        Some(&bf2_state),
        Some(&bf2_game),
        GameFamily::Swbf2,
        "linux"
    ));
    assert!(!prepared_from_for(
        Some(&bf2_state),
        Some(&bf2_game),
        GameFamily::Swbf1,
        "linux"
    ));

    // Export a swbf2 archive: 2004 inspect/import must decline it, while 2005 import extracts
    // into <dest>/content-<id>/swbf2/.content/.
    let archive = tmp.path().join("bf2.bfecontent");
    let exported =
        export_content_for(&content, GameFamily::Swbf2, &archive, Some(&tools)).unwrap();
    assert_eq!(exported.family, GameFamily::Swbf2);
    assert_eq!(exported.maps, vec!["testmap1"]);
    assert!(inspect_archive(&archive).is_err());
    assert!(import_content(&archive, &tmp.path().join("dest-2004")).is_err());
    let imported = import_content_for(
        &archive,
        GameFamily::Swbf2,
        &tmp.path().join("dest"),
        Some(&tools),
    )
    .unwrap();
    assert_eq!(imported.family, GameFamily::Swbf2);
    assert!(bfe_content::layout::family_dir(&imported.content_dir, GameFamily::Swbf2)
        .join("maps/testmap1/map.json")
        .is_file());
    let reloc = relocate_preparation_for(
        &imported.content_dir,
        GameFamily::Swbf2,
        &bf2_game,
        Some(&tools),
    )
    .unwrap();
    assert!(reloc.ok, "{reloc:?}");

    // A 2005 start for another copy clears only the 2005 tree and leaves the 2004 data.
    let swbf2_tools = bfe_desktop::swbf2_tree::swbf2_tools(Some(&tools)).unwrap();
    let start = bfe_desktop::swbf2_tree::begin(&content, &bf2_other, &swbf2_tools).unwrap();
    drop(start);
    assert!(!bf2_root.join("maps").exists());
    assert!(content.join("maps/qq7/map.json").is_file());
    // Clearing 2004 data for another copy removes the flat 2004 outputs and leaves the 2005 tree.
    fs::create_dir_all(bf2_root.join("maps/testmap1")).unwrap();
    fs::write(
        bf2_root.join("maps/testmap1/map.json"),
        "{\"id\":\"testmap1\"}\n",
    )
    .unwrap();
    assert!(clear_prepared_for(
        Some(&content),
        Some(Path::new("/games/other-bf1")),
        "linux"
    ));
    assert!(!content.join("maps").exists());
    assert!(bf2_root.join("maps/testmap1/map.json").is_file());
    // Re-seed flat swbf1 so find_content_for check below confirms swbf1 is found while swbf2 is not.
    make_content(&content, &["qq7"], true, Some(&bf1_game));
    fs::remove_dir_all(&bf2_root).unwrap();
    assert!(find_content_for(
        &FindContentOptions {
            explicit: vec![content.clone()],
            ..Default::default()
        },
        GameFamily::Swbf1
    )
    .is_some());
    assert!(find_content_for(
        &FindContentOptions {
            explicit: vec![content],
            ..Default::default()
        },
        GameFamily::Swbf2
    )
    .is_none());
}

#[test]
fn validators_accept_complete_markers_per_game_including_stray_exe_and_merged_trees() {
    let tmp = TempDir::new("validators-markers");

    // 1. Complete 2004 tree with a stray BattlefrontII.exe still validates as 2004 (and not 2005).
    let bf1_stray = tmp.path().join("bf1-with-stray-exe");
    make_install(&bf1_stray, false);
    fs::write(bf1_stray.join("GameData/BattlefrontII.exe"), "stray").unwrap();
    assert_eq!(
        inspect_install_for(&bf1_stray, GameFamily::Swbf1)
            .unwrap()
            .family,
        GameFamily::Swbf1
    );
    assert!(inspect_install_for(&bf1_stray, GameFamily::Swbf2).is_none());

    // 2. Pure 2005 tree (including empty COMMON/ as in Steam) validates only as 2005.
    let bf2_pure = tmp.path().join("bf2-pure");
    make_swbf2_install(&bf2_pure, false);
    fs::create_dir_all(bf2_pure.join("GameData/data/_lvl_pc/COMMON")).unwrap();
    assert!(inspect_install_for(&bf2_pure, GameFamily::Swbf1).is_none());
    assert_eq!(
        inspect_install_for(&bf2_pure, GameFamily::Swbf2)
            .unwrap()
            .family,
        GameFamily::Swbf2
    );

    // 3. A 2005 tree that also ships COMMON/<lang>/common.lvl (or a merged folder holding
    //    complete markers for both games in one _LVL_PC tree) is accepted by each validator
    //    for its own game.
    let merged = tmp.path().join("merged-both");
    make_install(&merged, false);
    fs::write(merged.join("GameData/BattlefrontII.exe"), "exe").unwrap();
    for name in ["common.lvl", "core.lvl", "mission.lvl", "ingame.lvl", "shell.lvl"] {
        fs::write(merged.join("GameData/Data/_LVL_PC").join(name), "lvl").unwrap();
    }
    assert_eq!(
        inspect_install_for(&merged, GameFamily::Swbf1)
            .unwrap()
            .family,
        GameFamily::Swbf1
    );
    assert_eq!(
        inspect_install_for(&merged, GameFamily::Swbf2)
            .unwrap()
            .family,
        GameFamily::Swbf2
    );
}

#[test]
fn gog_and_heroic_parsers_have_zero_losses_for_2004_vs_released_behavior() {
    // The released build's GOG registry and Heroic parsers.
    fn released_parse_gog_registry(text: &str) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix('"') {
                if let Some(eq_idx) = rest.find("\"=\"") {
                    let key = &rest[..eq_idx];
                    let val_part = &rest[eq_idx + 3..];
                    if let Some(end_quote) = val_part.rfind('"') {
                        let k_lower = key.to_lowercase();
                        if k_lower == "path" || k_lower == "installlocation" {
                            let value = val_part[..end_quote].replace("\\\\", "\\");
                            if value.to_lowercase().contains("battlefront") {
                                dirs.push(PathBuf::from(value));
                            }
                        }
                    }
                }
            }
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            if tokens.len() >= 3 {
                let key_lower = tokens[0].to_lowercase();
                let reg_type = tokens[1].to_uppercase();
                if (key_lower == "path" || key_lower == "installlocation")
                    && (reg_type == "REG_SZ" || reg_type == "REG_EXPAND_SZ")
                {
                    if let Some(pos) = trimmed.find(tokens[1]) {
                        let value = trimmed[pos + tokens[1].len()..].trim();
                        if value.to_lowercase().contains("battlefront") {
                            dirs.push(PathBuf::from(value));
                        }
                    }
                }
            }
        }
        dirs
    }

    fn released_parse_heroic_installed(text: &str) -> Vec<PathBuf> {
        let Ok(data) = serde_json::from_str::<Value>(text) else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        if let Some(arr) = data.as_array() {
            entries.extend(arr.iter());
        } else if let Some(obj) = data.as_object() {
            if let Some(installed) = obj.get("installed").and_then(|v| v.as_array()) {
                entries.extend(installed.iter());
            } else {
                entries.extend(obj.values());
            }
        }
        let mut out = Vec::new();
        for item in entries {
            let Some(install_path) = item.get("install_path").and_then(|v| v.as_str()) else {
                continue;
            };
            if install_path.is_empty() {
                continue;
            }
            let title = item
                .get("title")
                .or_else(|| item.get("appName"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if format!("{title} {install_path}")
                .to_lowercase()
                .contains("battlefront")
            {
                out.push(PathBuf::from(install_path));
            }
        }
        out
    }

    // Corpus of 2004-only registry inputs (Wine system.reg + Windows reg.exe):
    // new Swbf1 parser must match every single path the released parser found.
    let reg_2004_corpus = [
        r#"
[Software\\Wow6432Node\\GOG.com\\Games\\1421404581]
"gameName"="STAR WARS Battlefront"
"path"="C:\\GOG Games\\Star Wars - Battlefront"
"#,
        r#"
[Software\\Wow6432Node\\GOG.com\\Games\\1421404581]
"path"="D:\\Battlefront\\InstallRoot"
"gameName"="STAR WARS Battlefront (Classic, 2004)"
"#,
        r#"
[Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\BF1]
"InstallLocation"="E:\\Games\\Battlefront2004\\Files"
"#,
        r#"
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\Games\1000
    gameName    REG_SZ    Some Other Space Game
    path    REG_SZ    C:\GOG Games\Other
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\Games\1421404581
    path    REG_SZ    C:\GOG Games\Star Wars Battlefront\Root
    gameName    REG_SZ    STAR WARS Battlefront
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\BF1
    InstallLocation    REG_EXPAND_SZ    D:\Classic Battlefront\Game
"#,
    ];
    for (idx, sample) in reg_2004_corpus.iter().enumerate() {
        let base_hits = released_parse_gog_registry(sample);
        let new_hits = parse_gog_registry_for(sample, None, GameFamily::Swbf1);
        assert_eq!(new_hits, base_hits, "reg 2004 parity mismatch at case {idx}");
        assert!(
            parse_gog_registry_for(sample, None, GameFamily::Swbf2).is_empty(),
            "reg 2004 case {idx} should not match swbf2"
        );
    }

    // Reg.exe multi-key block where a 2005 key precedes a 2004 key without [section] headers:
    // the 2005 gameName must NOT leak into the 2004 key, and path-before-gameName must still work.
    let reg_mixed = r#"
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\Games\1421404582
    gameName    REG_SZ    STAR WARS Battlefront II
    path    REG_SZ    C:\GOG Games\CustomBF2Folder
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\Games\1421404581
    path    REG_SZ    C:\GOG Games\Star Wars Battlefront\Sub
    gameName    REG_SZ    STAR WARS Battlefront
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\Games\9999999999
    path    REG_SZ    C:\GOG Games\MyGame
    gameName    REG_SZ    STAR WARS Battlefront II (Classic, 2005)
"#;
    assert_eq!(
        parse_gog_registry_for(reg_mixed, None, GameFamily::Swbf1),
        vec![PathBuf::from(r"C:\GOG Games\Star Wars Battlefront\Sub")]
    );
    assert_eq!(
        parse_gog_registry_for(reg_mixed, None, GameFamily::Swbf2),
        vec![
            PathBuf::from(r"C:\GOG Games\CustomBF2Folder"),
            PathBuf::from(r"C:\GOG Games\MyGame"),
        ]
    );

    // Corpus of 2004-only Heroic JSON inputs (array, { installed: [...] }, map by appName):
    // zero losses compared to released parser, including parent-folder "Battlefront" paths.
    let heroic_2004_corpus = [
        json!([
            { "title": "STAR WARS Battlefront", "install_path": "/games/custom-folder" },
            { "title": "Unrelated", "install_path": "/games/unrelated" }
        ]),
        json!({
            "installed": [
                { "install_path": "/srv/Battlefront/install" },
                { "appName": "Battlefront2004", "install_path": "/opt/gog/sw" }
            ]
        }),
        json!({
            "1421404581": {
                "title": "STAR WARS Battlefront (Classic, 2004)",
                "install_path": "/games/disk/gog/bf"
            },
            "other": {
                "title": "Other",
                "install_path": "/games/disk/Battlefront/current"
            }
        }),
    ];
    for (idx, val) in heroic_2004_corpus.iter().enumerate() {
        let text = serde_json::to_string(val).unwrap();
        let base_hits = released_parse_heroic_installed(&text);
        let new_hits = parse_heroic_installed_for(&text, GameFamily::Swbf1);
        assert_eq!(
            new_hits, base_hits,
            "heroic 2004 parity mismatch at case {idx}"
        );
        assert!(
            parse_heroic_installed_for(&text, GameFamily::Swbf2).is_empty(),
            "heroic 2004 case {idx} should not match swbf2"
        );
    }
}

#[test]
fn prepared_from_and_clear_preserve_lowercase_2004_tree() {
    let tmp = TempDir::new("prepared-from-lowercase");
    let platform = std::env::consts::OS;
    let game = tmp.path().join("swbf1-lower");
    let content = tmp.path().join("content");
    make_install(&game, true); // creates lowercase gamedata/data/_lvl_pc
    // `.prepare.json` records canonical GameData/Data/_LVL_PC (matching tools/zero_paths.py).
    make_content(&content, &["qq7"], true, Some(&game));

    let state = read_prepare_state_for(Some(&content), GameFamily::Swbf1).unwrap();
    assert!(
        prepared_from(Some(&state), Some(&game), platform),
        "the preparation record must match canonical GameData/Data/_LVL_PC"
    );
    assert!(
        !clear_prepared_for(Some(&content), Some(&game), platform),
        "clear_prepared_for must not delete prepared outputs for a lowercase 2004 tree"
    );
    assert!(content.join("maps/qq7/map.json").is_file());

    // The preparation record can also contain the spelling found on disk.
    let lower_state = PrepareState {
        game: Some(game.join("gamedata/data/_lvl_pc").to_string_lossy().into_owned()),
        ..state
    };
    assert!(
        prepared_from(Some(&lower_state), Some(&game), platform),
        "prepared_from must also recognize the lowercase gamedata/data/_lvl_pc folder"
    );
}

/// A record of a 2005 copy is never the 2004 game's, under every spelling rule, on a disk that
/// ignores letter case: there `GameData/Data/_LVL_PC` names the 2005 copy's `GameData/data/_lvl_pc`
/// (Windows, macOS). Linux ignores no case, so links stand in for such a disk here and the
/// comparison is tested on every system.
#[test]
fn a_2005_record_is_never_the_2004_games_on_a_disk_that_ignores_case() {
    let tmp = TempDir::new("case-folding-families");
    let bf2_game = tmp.path().join("bf2");
    make_swbf2_install(&bf2_game, false);
    let lvl = bf2_game.join("GameData/data/_lvl_pc");
    let folded = bf2_game.join("GameData/Data/_LVL_PC");
    if !folded.exists() {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("data", bf2_game.join("GameData/Data")).unwrap();
            std::os::unix::fs::symlink("_lvl_pc", bf2_game.join("GameData/data/_LVL_PC")).unwrap();
        }
    }
    assert!(folded.is_dir(), "the 2004 spelling names the 2005 folder, as on a disk that ignores case");
    let recorded = |path: &Path| PrepareState {
        game: Some(path.to_string_lossy().into_owned()),
        ..PrepareState::default()
    };
    let canonical = fs::canonicalize(&lvl).unwrap();
    for platform in ["linux", "win32", "darwin"] {
        for state in [recorded(&canonical), recorded(&lvl), recorded(&folded)] {
            assert!(!prepared_from(Some(&state), Some(&bf2_game), platform), "{platform}: {:?}", state.game);
            assert!(
                !prepared_from_for(Some(&state), Some(&bf2_game), GameFamily::Swbf1, platform),
                "{platform}: {:?}",
                state.game
            );
        }
    }
    // The 2005 game's own check still takes its record.
    assert!(prepared_from_for(Some(&recorded(&canonical)), Some(&bf2_game), GameFamily::Swbf2, "linux"));
}

/// A 2004 library recorded under another spelling of the same copy (here a link to it; on
/// Windows also a short 8.3 name, a junction or a long-path prefix) is still that copy's: its
/// prepared files are kept, not cleared before a preparation.
#[cfg(unix)]
#[test]
fn prepared_from_reads_another_spelling_of_the_same_copy() {
    let tmp = TempDir::new("prepared-from-alias");
    let platform = std::env::consts::OS;
    let game = tmp.path().join("swbf1");
    let content = tmp.path().join("content");
    make_install(&game, false);
    make_content(&content, &["qq7"], true, Some(&game));
    let alias = tmp.path().join("another spelling");
    std::os::unix::fs::symlink(&game, &alias).unwrap();
    let state = read_prepare_state_for(Some(&content), GameFamily::Swbf1).unwrap();
    let aliased = PrepareState {
        game: Some(alias.join("GameData/Data/_LVL_PC").to_string_lossy().into_owned()),
        ..state
    };
    assert!(prepared_from(Some(&aliased), Some(&game), platform));
    let elsewhere = tmp.path().join("another copy");
    make_install(&elsewhere, false);
    assert!(!prepared_from(Some(&aliased), Some(&elsewhere), platform));
}

/// A library whose copy moved (the folder its record names is gone: the game reinstalled
/// elsewhere, another drive letter, a renamed user, the library carried to another computer)
/// is the copy's found now, for either game: nothing is cleared. A folder still there that is
/// not this copy is another copy, and a record of one game never becomes the other's by moving.
#[test]
fn a_library_whose_copy_moved_is_kept_for_the_copy_found_now() {
    let tmp = TempDir::new("prepared-from-moved");
    let platform = std::env::consts::OS;
    let game = tmp.path().join("new drive").join("swbf1");
    let content = tmp.path().join("content");
    make_install(&game, false);
    make_content(&content, &["qq7"], true, Some(&game));
    let state = read_prepare_state_for(Some(&content), GameFamily::Swbf1).unwrap();
    let recorded = |game: &str| PrepareState { game: Some(game.to_string()), ..state.clone() };
    let gone_here = tmp.path().join("old drive/swbf1/GameData/Data/_LVL_PC").to_string_lossy().into_owned();
    let other_system = if cfg!(windows) { "/home/old/Games/swbf1/GameData/Data/_LVL_PC" } else { r"Q:\Games\SWBF\GameData\Data\_LVL_PC" };
    for gone in [gone_here.as_str(), other_system] {
        assert!(prepared_from(Some(&recorded(gone)), Some(&game), platform), "{gone}");
        assert!(prepared_from_for(Some(&recorded(gone)), Some(&game), GameFamily::Swbf1, platform), "{gone}");
    }
    // Recorded so on disk, a preparation clears nothing.
    let record_file = content.join(".prepare.json");
    let mut raw: Value = serde_json::from_str(&fs::read_to_string(&record_file).unwrap()).unwrap();
    raw["game"] = json!(gone_here);
    fs::write(&record_file, raw.to_string()).unwrap();
    assert!(!clear_prepared_for(Some(&content), Some(&game), platform));
    assert!(content.join("maps").is_dir() && record_file.is_file());
    // A copy still there that is not this one is another copy; a relative spelling is no place.
    let elsewhere = tmp.path().join("another copy");
    make_install(&elsewhere, false);
    let there = elsewhere.join("GameData/Data/_LVL_PC").to_string_lossy().into_owned();
    assert!(!prepared_from(Some(&recorded(&there)), Some(&game), platform));
    assert!(!prepared_from(Some(&recorded("GameData/Data/_LVL_PC")), Some(&game), platform));

    // The 2005 game: its record of a copy that moved is the copy found now, and never the 2004 game's.
    let bf2 = tmp.path().join("bf2");
    make_swbf2_install(&bf2, false);
    let gone_bf2 = tmp.path().join("old drive/bf2/GameData/data/_lvl_pc").to_string_lossy().into_owned();
    let bf2_record = PrepareState { family: Some("swbf2".into()), game: Some(gone_bf2.clone()), ..PrepareState::default() };
    assert!(prepared_from_for(Some(&bf2_record), Some(&bf2), GameFamily::Swbf2, platform));
    assert!(!prepared_from_for(Some(&bf2_record), Some(&game), GameFamily::Swbf1, platform));
    assert!(!prepared_from(Some(&bf2_record), Some(&game), platform));
    // A record that does not say it is the 2005 game's is not taken for it by a move.
    let unnamed = PrepareState { family: None, ..bf2_record };
    assert!(!prepared_from_for(Some(&unnamed), Some(&bf2), GameFamily::Swbf2, platform));
}

#[test]
fn discover_parses_pc_install_registries_and_heroic_nile_records() {
    let reg = r#"
[Software\\WOW6432Node\\LucasArts\\Star Wars Battlefront\\1.0] 1700000000
"Install Path"="C:\\Program Files (x86)\\LucasArts\\SWBF"
"ExePath"="C:\\Program Files (x86)\\LucasArts\\SWBF\\GameData\\Battlefront.exe"
[Software\\WOW6432Node\\LucasArts\\Star Wars Battlefront II\\1.0] 1700000001
"Install Path"="C:\\Program Files (x86)\\LucasArts\\SWBF2"
[Software\\WOW6432Node\\EA Games\\Star Wars Battlefront II] 1700000002
"Install Dir"="D:\\EA Games\\SWBF2"
HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Origin Games\Star Wars Battlefront
    Install Dir    REG_SZ    E:\Origin Games\ClassicBF1
HKEY_CURRENT_USER\SOFTWARE\Amazon Games\Star Wars Battlefront II
    InstallDirectory    REG_SZ    F:\Amazon Games\Library\ClassicBF2
"#;
    let wine = Path::new("/wine-prefix");
    assert_eq!(
        parse_pc_install_registry_for(reg, Some(wine), GameFamily::Swbf1),
        vec![
            PathBuf::from("/wine-prefix/drive_c/Program Files (x86)/LucasArts/SWBF"),
            PathBuf::from("/wine-prefix/drive_c/Program Files (x86)/LucasArts/SWBF"),
            PathBuf::from("/wine-prefix/drive_e/Origin Games/ClassicBF1"),
        ]
    );
    assert_eq!(
        parse_pc_install_registry_for(reg, None, GameFamily::Swbf2),
        vec![
            PathBuf::from(r"C:\Program Files (x86)\LucasArts\SWBF2"),
            PathBuf::from(r"D:\EA Games\SWBF2"),
            PathBuf::from(r"F:\Amazon Games\Library\ClassicBF2"),
        ]
    );

    let nile = r#"[
        {"id": "amzn1.adg.product.bf2", "path": "/games/amazon/Star Wars Battlefront II"},
        {"id": "amzn1.adg.product.bf1", "title": "Star Wars Battlefront (2004)", "path": "/games/amazon/bf-one"},
        {"id": "amzn1.adg.product.other", "path": "/games/amazon/OtherGame"}
    ]"#;
    assert_eq!(
        parse_nile_installed_for(nile, GameFamily::Swbf1),
        vec![PathBuf::from("/games/amazon/bf-one")]
    );
    assert_eq!(
        parse_nile_installed_for(nile, GameFamily::Swbf2),
        vec![PathBuf::from("/games/amazon/Star Wars Battlefront II")]
    );
}

#[test]
fn discover_finds_retail_ea_origin_and_amazon_installs_after_steam_and_gog() {
    let tmp = TempDir::new("pc-stores");
    let home = tmp.path().join("home");

    // Retail LucasArts copy inside a Wine prefix (2004) and a Bottles prefix (2005).
    let wine_prefix = home.join(".wine");
    let retail_bf1 = wine_prefix.join("drive_c/Program Files (x86)/LucasArts/Star Wars Battlefront");
    make_install(&retail_bf1, false);
    let bottles_prefix = home.join(".local/share/bottles/bottles/classic");
    let retail_bf2 = bottles_prefix.join("drive_c/Program Files (x86)/LucasArts/Star Wars Battlefront II");
    make_swbf2_install(&retail_bf2, false);

    // EA / Origin copy via Wine system.reg under a custom folder name.
    let ea_bf2 = wine_prefix.join("drive_c/EA Games/CustomFolder2005");
    make_swbf2_install(&ea_bf2, false);
    fs::write(
        wine_prefix.join("system.reg"),
        "[Software\\\\WOW6432Node\\\\EA Games\\\\Star Wars Battlefront II] 1700000010\n\
         \"Install Dir\"=\"C:\\\\EA Games\\\\CustomFolder2005\"\n",
    )
    .unwrap();

    // Amazon Games copy via Heroic Nile installed.json + folder under home/Amazon Games/Library.
    let amazon_nile_bf2 = tmp.path().join("external-nile-bf2");
    make_swbf2_install(&amazon_nile_bf2, false);
    let nile_cfg = home.join(".config/heroic/nile_config/nile/installed.json");
    fs::create_dir_all(nile_cfg.parent().unwrap()).unwrap();
    fs::write(
        &nile_cfg,
        json!([{
            "id": "amzn1.adg.product.synthetic",
            "title": "STAR WARS Battlefront II (Classic, 2005)",
            "path": amazon_nile_bf2,
        }])
        .to_string(),
    )
    .unwrap();
    let origin_home_bf1 = home.join("Games/Origin Games/Star Wars Battlefront");
    make_install(&origin_home_bf1, false);

    let opts = FindGameOptions {
        platform: "linux".to_string(),
        home: Some(home.clone()),
        env: BTreeMap::new(),
        extra: Vec::new(),
    };
    let found_bf1: Vec<PathBuf> = find_game_installs_for(&opts, GameFamily::Swbf1)
        .into_iter()
        .map(|i| i.dir)
        .collect();
    assert!(found_bf1.contains(&retail_bf1), "missing retail bf1: {found_bf1:?}");
    assert!(found_bf1.contains(&origin_home_bf1), "missing origin bf1: {found_bf1:?}");

    let found_bf2: Vec<PathBuf> = find_game_installs_for(&opts, GameFamily::Swbf2)
        .into_iter()
        .map(|i| i.dir)
        .collect();
    assert!(found_bf2.contains(&amazon_nile_bf2), "missing amazon nile bf2: {found_bf2:?}");
    assert!(found_bf2.contains(&ea_bf2), "missing ea registry bf2: {found_bf2:?}");
    assert!(found_bf2.contains(&retail_bf2), "missing bottles retail bf2: {found_bf2:?}");

    // When a Steam copy exists too, Steam stays first in priority order.
    let steam_root = home.join(".local/share/Steam");
    let steam_bf2 = steam_root.join("steamapps/common/Star Wars Battlefront II");
    make_swbf2_install(&steam_bf2, false);
    fs::create_dir_all(steam_root.join("steamapps")).unwrap();
    fs::write(
        steam_root.join(format!("steamapps/appmanifest_{BF2_STEAM_APP}.acf")),
        r#""AppState" { "installdir" "Star Wars Battlefront II" }"#,
    )
    .unwrap();
    let with_steam = find_game_installs_for(&opts, GameFamily::Swbf2);
    assert_eq!(with_steam[0].source, "steam");
    assert_eq!(with_steam[0].dir, steam_bf2);
}

#[test]
fn discover_accepts_mounted_disc_direct_data_folders_and_nested_picks() {
    let tmp = TempDir::new("disc-and-nested");

    // 1. Picking nested subfolders inside standard 2004 and 2005 installs resolves to the root.
    let std_bf1 = tmp.path().join("std-bf1");
    make_install(&std_bf1, false);
    for nested in [
        std_bf1.clone(),
        std_bf1.join("GameData"),
        std_bf1.join("GameData/Data"),
        std_bf1.join("GameData/Data/_LVL_PC"),
    ] {
        let found = resolve_chosen_install(&nested, GameFamily::Swbf1).expect("nested 2004 pick");
        assert_eq!(found.dir, std_bf1, "nested pick {} should resolve to root", nested.display());
    }

    let std_bf2 = tmp.path().join("std-bf2");
    make_swbf2_install(&std_bf2, false);
    for nested in [
        std_bf2.clone(),
        std_bf2.join("GameData"),
        std_bf2.join("GameData/data"),
        std_bf2.join("GameData/data/_lvl_pc"),
    ] {
        let found = resolve_chosen_install(&nested, GameFamily::Swbf2).expect("nested 2005 pick");
        assert_eq!(found.dir, std_bf2, "nested pick {} should resolve to root", nested.display());
    }

    // 2. Mounted disc / ISO / direct folder for 2004 without a GameData wrapper (`Data/_LVL_PC` or `_LVL_PC`).
    let disc_bf1 = tmp.path().join("disc-bf1");
    fs::create_dir_all(disc_bf1.join("Data/_LVL_PC/SIDE")).unwrap();
    fs::create_dir_all(disc_bf1.join("Data/_LVL_PC/Common/ENG")).unwrap();
    fs::write(disc_bf1.join("Data/_LVL_PC/Common/ENG/common.lvl"), b"bf1").unwrap();
    assert_eq!(inspect_install(&disc_bf1).unwrap().dir, disc_bf1);
    assert_eq!(
        resolve_chosen_install(&disc_bf1.join("Data/_LVL_PC"), GameFamily::Swbf1)
            .unwrap()
            .dir,
        disc_bf1
    );

    let flat_bf1 = tmp.path().join("flat-bf1");
    fs::create_dir_all(flat_bf1.join("_LVL_PC/SIDE")).unwrap();
    fs::create_dir_all(flat_bf1.join("_LVL_PC/Common/FRE")).unwrap();
    fs::write(flat_bf1.join("_LVL_PC/Common/FRE/common.lvl"), b"bf1").unwrap();
    assert_eq!(inspect_install(&flat_bf1).unwrap().dir, flat_bf1);

    // 3. Mounted disc / ISO / direct folder for 2005 without a GameData wrapper.
    let disc_bf2 = tmp.path().join("disc-bf2");
    let disc_bf2_lvl = disc_bf2.join("data/_lvl_pc");
    fs::create_dir_all(disc_bf2_lvl.join("side")).unwrap();
    fs::write(disc_bf2.join("BattlefrontII.exe"), b"exe").unwrap();
    for name in ["common.lvl", "core.lvl", "mission.lvl", "ingame.lvl", "shell.lvl"] {
        fs::write(disc_bf2_lvl.join(name), b"bf2").unwrap();
    }
    assert_eq!(
        inspect_install_for(&disc_bf2, GameFamily::Swbf2).unwrap().dir,
        disc_bf2
    );
    assert_eq!(
        resolve_chosen_install(&disc_bf2_lvl, GameFamily::Swbf2)
            .unwrap()
            .dir,
        disc_bf2
    );
    let identified = bfe_desktop::swbf2_tree::identify_install(&disc_bf2).unwrap();
    assert!(same_file::is_same_file(&identified.lvl_pc, &disc_bf2_lvl).unwrap());
}

#[test]
fn diagnose_unrecognized_folder_names_missing_files_and_disc_layouts() {
    let tmp = TempDir::new("diagnose-folder");

    // 1. Retail installer disc with InstallShield CAB archives.
    let installer = tmp.path().join("installer-disc");
    fs::create_dir_all(&installer).unwrap();
    fs::write(installer.join("setup.exe"), b"exe").unwrap();
    fs::write(installer.join("data1.cab"), b"cab").unwrap();
    let msg = diagnose_unrecognized_folder(&installer, true);
    assert!(msg.contains("installer archives") && msg.contains("data1.cab"), "{msg}");

    // 2. PlayStation 2 disc folder.
    let ps2 = tmp.path().join("ps2-disc");
    fs::create_dir_all(ps2.join("DATA/_LVL_PS2")).unwrap();
    fs::write(ps2.join("SYSTEM.CNF"), b"BOOT2 = cdrom0:\\SLUS_208.98;1\n").unwrap();
    let msg = diagnose_unrecognized_folder(&ps2, true);
    assert!(msg.contains("PlayStation 2") && msg.contains("_LVL_PS2"), "{msg}");

    // 3. Original Xbox disc folder.
    let xbox = tmp.path().join("xbox-disc");
    fs::create_dir_all(xbox.join("Data/_LVL_XBOX")).unwrap();
    fs::write(xbox.join("default.xbe"), b"XBEH").unwrap();
    let msg = diagnose_unrecognized_folder(&xbox, true);
    assert!(msg.contains("Xbox") && msg.contains("_LVL_XBOX"), "{msg}");

    // 4. Mac application bundle.
    let mac = tmp.path().join("Star Wars Battlefront.app");
    fs::create_dir_all(mac.join("Contents/MacOS")).unwrap();
    let msg = diagnose_unrecognized_folder(&mac, true);
    assert!(msg.contains("Mac application bundle"), "{msg}");

    // 5. Split data1/_lvl_pc bundled layout.
    let split = tmp.path().join("split-bundle");
    fs::create_dir_all(split.join("data1/_lvl_pc")).unwrap();
    fs::create_dir_all(split.join("data2/_lvl_pc")).unwrap();
    let msg = diagnose_unrecognized_folder(&split, true);
    assert!(msg.contains("data1/_lvl_pc"), "{msg}");

    // 6. Incomplete 2004 folder missing SIDE/ and Common/<language>/common.lvl.
    let partial_bf1 = tmp.path().join("partial-bf1");
    fs::create_dir_all(partial_bf1.join("GameData/Data/_LVL_PC/Common/ENG")).unwrap();
    let msg = diagnose_unrecognized_folder(&partial_bf1, true);
    assert!(
        msg.contains("Battlefront (2004)")
            && msg.contains("SIDE/")
            && msg.contains("Common/<language>/common.lvl"),
        "{msg}"
    );

    // 7. Incomplete 2005 folder missing BattlefrontII.exe, side/, and ingame.lvl.
    let partial_bf2 = tmp.path().join("partial-bf2");
    let lvl = partial_bf2.join("GameData/data/_lvl_pc");
    fs::create_dir_all(&lvl).unwrap();
    for name in ["common.lvl", "core.lvl", "mission.lvl", "shell.lvl"] {
        fs::write(lvl.join(name), b"bf2").unwrap();
    }
    let msg = diagnose_unrecognized_folder(&partial_bf2, true);
    assert!(
        msg.contains("Battlefront II (2005)")
            && msg.contains("BattlefrontII.exe")
            && msg.contains("side/")
            && msg.contains("ingame.lvl"),
        "{msg}"
    );

    // 8. Incomplete prepared data folder.
    let partial_prep = tmp.path().join("partial-prep");
    fs::create_dir_all(partial_prep.join("maps")).unwrap();
    let msg = diagnose_unrecognized_folder(&partial_prep, true);
    assert!(msg.contains("common/common.json"), "{msg}");

    // 9. Empty folder mentions both games when swbf2 is enabled and 2004 only otherwise.
    let empty = tmp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert!(diagnose_unrecognized_folder(&empty, true).contains("Battlefront II (2005)"));
    assert!(!diagnose_unrecognized_folder(&empty, false).contains("Battlefront II (2005)"));
}

#[test]
fn mac_steam_waits_for_the_download_even_when_the_game_already_looks_valid() {
    let tmp = TempDir::new("mac-steam");
    let home = tmp.path();
    let steam = home.join("Library/Application Support/Steam/steamapps");
    let drive = home.join("External Library");
    let apps = drive.join("steamapps");
    let game = apps.join("common/Star Wars Battlefront II");
    fs::create_dir_all(&steam).unwrap();
    let library = drive.to_string_lossy().replace('\\', "\\\\");
    fs::write(steam.join("libraryfolders.vdf"), format!(r#""path" "{library}""#)).unwrap();
    let manifest = apps.join("appmanifest_6060.acf");
    make_swbf2_install(&game, false);
    let options = FindGameOptions {
        platform: "darwin".into(),
        home: Some(home.to_owned()),
        env: BTreeMap::new(),
        extra: vec![game.clone()],
    };
    let scan = || find_game_installs_for(&options, GameFamily::Swbf2);
    let partial = apps.join("downloading/6060");
    for (state, downloading, ready) in [
        ("1026", true, false), ("1026", false, false), ("1030", true, false), ("6", true, false),
        // Complete, with an update Steam has not started: a player's working copy stays usable.
        ("6", false, true), ("4", false, true),
    ] {
        if downloading { fs::create_dir_all(&partial).unwrap(); } else { let _ = fs::remove_dir_all(&partial); }
        fs::write(&manifest, format!(r#""installdir" "Star Wars Battlefront II" "StateFlags" "{state}""#)).unwrap();
        assert_eq!(scan().len(), usize::from(ready), "state {state}, downloading {downloading}");
    }
    fs::remove_dir_all(&game).unwrap();
    assert!(scan().is_empty());
    let config = steam.parent().unwrap().join("config");
    fs::create_dir_all(&config).unwrap();
    fs::rename(steam.join("libraryfolders.vdf"), config.join("libraryfolders.vdf")).unwrap();
    let other = apps.join("common/Star Wars Battlefront (Classic, 2004)");
    make_install(&other, false);
    let bf1 = || find_game_installs_for(&options, GameFamily::Swbf1);
    assert_eq!(bf1()[0].dir, other);
    fs::create_dir_all(apps.join("downloading/1058020")).unwrap();
    assert!(bf1().is_empty());
    let cmd = home.join("Games/Battlefront2005");
    make_swbf2_install(&cmd, false);
    assert_eq!(scan()[0].dir, cmd);
    fs::create_dir_all(cmd.join("steamapps")).unwrap();
    fs::write(cmd.join("steamapps/appmanifest_6060.acf"), r#""StateFlags" "1026""#).unwrap();
    assert!(scan().is_empty());
    let cmd = home.join("Games/Battlefront2004");
    make_install(&cmd, false);
    assert_eq!(bf1()[0].dir, cmd);
}
