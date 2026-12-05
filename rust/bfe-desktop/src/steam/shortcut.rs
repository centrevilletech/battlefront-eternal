//! Non-Steam shortcut registration (`shortcuts.vdf`) and custom library artwork
//! installation (`userdata/<id>/config/grid/`).
//!
//! Mirrors the desktop host (`SHORTCUT_NAME`, `STEAM_ARG`,
//! `newShortcut`, `findShortcut`, `describeShortcut`, `shortcutCurrent`,
//! `upsertShortcut`, `removeShortcut`) and the desktop host
//! (`ARTWORK`, `LOGO_POSITION`, `writeShortcuts`, `placeArtwork`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::discover::steam_roots;
use crate::steam::vdf::{
    compute_shortcut_app_id, compute_shortcut_game_id, normalize_shortcut_entry,
    parse_shortcuts_vdf, quote_exe, serialize_shortcuts_vdf, ShortcutEntry,
};

/// Display name used when registering Battlefront Eternal in Steam's `shortcuts.vdf`.
///
/// Mirrors `SHORTCUT_NAME` in the desktop host.
pub const SHORTCUT_NAME: &str = "Battlefront Eternal";

/// Command-line flag added to the Steam shortcut's `LaunchOptions` so the game
/// knows it was started by Steam even when launched through `flatpak-spawn --host`.
///
/// Mirrors `STEAM_ARG` in the desktop host.
pub const STEAM_ARG: &str = "--steam";

/// Custom Steam library artwork source files and their target `config/grid/<appId><suffix><ext>` suffixes.
///
/// Mirrors `ARTWORK` in the desktop host.
pub const ARTWORK: &[(&str, &str)] = &[
    ("capsule.jpg", ""),
    ("portrait.jpg", "p"),
    ("hero.jpg", "_hero"),
    ("logo.png", "_logo"),
    ("icon.png", "_icon"),
];

/// Enumerates `<steamRoot>/userdata/<accountId>/config` directories across all
/// discovered Steam roots for the current platform.
///
/// Filters `userdata` subdirectories to positive decimal account IDs (`^[1-9]\d{0,10}$`),
/// matching the userdata scan in `steamAccounts` (the desktop host) and
/// `shortcutsFile` / `gridDir` (`<root>/userdata/<account>/config`).
pub fn steam_userdata_dirs(
    platform: &str,
    home: Option<&Path>,
    env: &BTreeMap<String, String>,
    extra_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = steam_roots(platform, home, env);
    roots.extend(extra_roots.iter().cloned());

    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();

    for root in roots {
        let userdata = root.join("userdata");
        let Ok(entries) = fs::read_dir(&userdata) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            // Account directories are positive base-10 integers ("0" is anonymous/unused).
            if !name.chars().all(|c| c.is_ascii_digit()) || name == "0" {
                continue;
            }
            let cfg_dir = userdata.join(&name).join("config");
            let key = cfg_dir.to_string_lossy().into_owned();
            if seen.insert(key) {
                out.push(cfg_dir);
            }
        }
    }
    out
}

/// Launch target resolved for registering a non-Steam shortcut.
///
/// Combines the executable and working directory from `gameLauncher` and
/// `shortcutLaunch` (the desktop host) with the shortcut icon path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutTarget {
    /// Path to executable or AppImage.
    pub exe: String,
    /// Working directory (`StartDir`).
    pub start_dir: String,
    /// Launch options (`"--steam"` or `"/path/to/root --steam"`).
    pub launch_options: String,
    /// Icon path (the desktop host or the desktop host).
    pub icon: String,
}

/// Options for [`resolve_executable_target`].
#[derive(Debug, Clone)]
pub struct ResolveTargetOptions {
    /// Target platform (`"linux"`, `"win32"`, `"darwin"`).
    pub platform: String,
    /// Environment variables (`APPIMAGE` on Linux).
    pub env: BTreeMap<String, String>,
    /// Current executable path (`std::env::current_exe()`).
    pub exec_path: PathBuf,
    /// Whether the build is packaged.
    pub packaged: bool,
    /// Project root directory (used for icon fallback and unpackaged dev launch options).
    pub project_root: PathBuf,
    /// Packaged `resourcesPath`, if running from a packaged build.
    pub resources_path: Option<PathBuf>,
    /// The icon folder made from the player's own game files (`crate::icon::current`), used
    /// before the packaged icon when it holds the file this platform needs.
    pub baked_icon: Option<PathBuf>,
}

/// Resolves the executable path, working directory, launch arguments, and icon
/// for registering Battlefront Eternal in `shortcuts.vdf`.
///
/// Mirrors the launcher and icon resolution in the desktop host
/// (`gameLauncher`, `shortcutLaunch`) and the desktop host (`add`).
pub fn resolve_executable_target(opts: &ResolveTargetOptions) -> ShortcutTarget {
    // On Linux, prefer the outer AppImage path when running from a mounted AppImage.
    let app_image = if opts.platform == "linux" {
        opts.env.get("APPIMAGE").filter(|s| !s.is_empty()).cloned()
    } else {
        None
    };
    let exe = app_image.unwrap_or_else(|| opts.exec_path.to_string_lossy().into_owned());
    let start_dir = Path::new(&exe)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| opts.project_root.to_string_lossy().into_owned());

    // Pass `--steam` (`STEAM_ARG`) so `startedBySteam` recognizes the Steam launch.
    let launch_options = if opts.packaged {
        STEAM_ARG.to_string()
    } else {
        format!("\"{}\" {}", opts.project_root.display(), STEAM_ARG)
    };

    let is_win = opts.platform == "win32" || opts.platform == "windows";
    let icon_name = if is_win { "icon.ico" } else { "icon.png" };
    let baked_name = if is_win { crate::icon::ICO_NAME.to_string() } else { crate::icon::png_name(256) };
    let icon_candidates = [
        // The shortcut copy beside the icon folders keeps its name when a later bake replaces
        // the folder: the shortcut keeps an icon and shows each bake (crate::icon::SHORTCUT_PNG).
        opts.baked_icon.as_ref().and_then(|d| d.parent()).map(|root| crate::icon::shortcut_icon(root, is_win)),
        opts.baked_icon.as_ref().map(|d| d.join(&baked_name)),
        opts.resources_path.as_ref().map(|r| r.join(icon_name)),
        opts.exec_path.parent().map(|p| p.join(icon_name)),
        Some(opts.project_root.join(icon_name)),
        Some(opts.project_root.join("build").join("native").join(icon_name)),
        Some(opts.project_root.join("build").join("native").join("icon.png")),
    ];
    let icon = icon_candidates
        .into_iter()
        .flatten()
        .find(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    ShortcutTarget {
        exe,
        start_dir,
        launch_options,
        icon,
    }
}

/// Checks whether a [`ShortcutEntry`] in `shortcuts.vdf` represents Battlefront Eternal.
///
/// Matches by [`SHORTCUT_NAME`], by quoted target executable path, or by
/// `--steam` (`STEAM_ARG`) + `battlefront[- ]eternal` in `Exe` / `LaunchOptions`
/// as in `findShortcut` (the desktop host).
pub fn matches_bfe_shortcut(entry: &ShortcutEntry, target_exe: Option<&str>) -> bool {
    if entry.app_name.trim().eq_ignore_ascii_case(SHORTCUT_NAME) {
        return true;
    }
    if let Some(exe) = target_exe.filter(|s| !s.is_empty()) {
        if quote_exe(&entry.exe) == quote_exe(exe) {
            return true;
        }
    }
    // Also match `findShortcut` in the desktop host: `--steam` token
    // in `LaunchOptions` and `battlefront[ -]eternal` in `Exe` or `LaunchOptions`.
    let has_steam_arg = entry
        .launch_options
        .split_whitespace()
        .any(|tok| tok == STEAM_ARG);
    if has_steam_arg {
        let combined = format!("{} {}", entry.exe, entry.launch_options).to_lowercase();
        if combined.contains("battlefront eternal") || combined.contains("battlefront-eternal") {
            return true;
        }
    }
    false
}

/// Result of upserting Battlefront Eternal into an existing list of [`ShortcutEntry`] items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertShortcutResult {
    /// Updated list of shortcuts.
    pub shortcuts: Vec<ShortcutEntry>,
    /// Upserted Battlefront Eternal shortcut entry.
    pub entry: ShortcutEntry,
    /// True if `shortcuts.vdf` needs to be rewritten (`!existed` or fields changed).
    pub changed: bool,
    /// True if a matching Battlefront Eternal entry was already present.
    pub existed: bool,
}

/// Inserts or updates the Battlefront Eternal shortcut inside `existing_shortcuts`.
///
/// Preserves user-chosen tags, hidden state, and `last_play_time` when updating
/// an existing shortcut.
///
/// Mirrors `upsertShortcut` and `newShortcut` in the desktop host.
pub fn upsert_shortcut_in_list(
    existing_shortcuts: &[ShortcutEntry],
    target: &ShortcutTarget,
) -> UpsertShortcutResult {
    let appid = compute_shortcut_app_id(&target.exe, SHORTCUT_NAME);
    let idx = existing_shortcuts
        .iter()
        .position(|item| matches_bfe_shortcut(item, Some(&target.exe)));
    let prev = idx.map(|i| &existing_shortcuts[i]);

    // Build the normalized entry, preserving user-owned properties from `prev` when present.
    let desired = normalize_shortcut_entry(&ShortcutEntry {
        appid,
        app_name: SHORTCUT_NAME.to_string(),
        exe: quote_exe(&target.exe),
        start_dir: target.start_dir.clone(),
        icon: if !target.icon.is_empty() {
            target.icon.clone()
        } else {
            prev.map(|p| p.icon.clone()).unwrap_or_default()
        },
        shortcut_path: prev.map(|p| p.shortcut_path.clone()).unwrap_or_default(),
        launch_options: target.launch_options.clone(),
        is_hidden: prev.map(|p| p.is_hidden).unwrap_or(0),
        allow_desktop_config: 1,
        allow_overlay: 1,
        open_vr: 0,
        devkit: 0,
        devkit_game_id: String::new(),
        devkit_override_app_id: 0,
        last_play_time: prev.map(|p| p.last_play_time).unwrap_or(0),
        flatpak_app_id: prev.map(|p| p.flatpak_app_id.clone()).unwrap_or_default(),
        sort_as: SHORTCUT_NAME.to_string(),
        tags: prev
            .filter(|p| !p.tags.is_empty())
            .map(|p| p.tags.clone())
            .unwrap_or_else(|| vec!["Battlefront Eternal".to_string()]),
    });

    if let Some(i) = idx {
        let current = normalize_shortcut_entry(&existing_shortcuts[i]);
        let changed = current != desired;
        let mut next = existing_shortcuts.to_vec();
        next[i] = desired.clone();
        UpsertShortcutResult {
            shortcuts: next,
            entry: desired,
            changed,
            existed: true,
        }
    } else {
        let mut next = existing_shortcuts.to_vec();
        next.push(desired.clone());
        UpsertShortcutResult {
            shortcuts: next,
            entry: desired,
            changed: true,
            existed: false,
        }
    }
}

/// Installs custom Steam library grid images (`<appId>.png`, `<appId>p.png`,
/// `<appId>_hero.png`, `<appId>_logo.png`, `<appId>_icon.png`) into `<config_dir>/grid`
/// without overwriting user-customized artwork.
///
/// Mirrors `placeArtwork` and `ARTWORK` in the desktop host.
pub fn install_grid_artwork(config_dir: &Path, app_id: u32, icon_path: &Path) -> Vec<PathBuf> {
    if icon_path.as_os_str().is_empty() || !icon_path.exists() {
        return Vec::new();
    }
    let grid_dir = config_dir.join("grid");
    if fs::create_dir_all(&grid_dir).is_err() {
        return Vec::new();
    }
    let ext = icon_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_lowercase()))
        .unwrap_or_else(|| ".png".to_string());
    let targets = [
        format!("{}{}", app_id, ext),
        format!("{}p{}", app_id, ext),
        format!("{}_hero{}", app_id, ext),
        format!("{}_logo{}", app_id, ext),
        format!("{}_icon{}", app_id, ext),
    ];
    let mut written = Vec::new();
    for file_name in targets {
        let dest = grid_dir.join(file_name);
        if !dest.exists() && fs::copy(icon_path, &dest).is_ok() {
            written.push(dest);
        }
    }
    written
}

/// Summary returned by [`ensure_steam_shortcut`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsureShortcutSummary {
    /// True if at least one Steam userdata directory was found and updated.
    pub ok: bool,
    /// Optional error reason when `ok == false`.
    pub reason: Option<String>,
    /// Computed 32-bit unsigned non-Steam AppID.
    pub app_id: u32,
    /// Computed 64-bit Steam GameID decimal string.
    pub game_id: String,
    /// Executable path registered in `shortcuts.vdf`.
    pub exe: String,
    /// Paths to `shortcuts.vdf` files that were modified.
    pub updated_files: Vec<PathBuf>,
    /// Paths to `shortcuts.vdf` files that already had an up-to-date shortcut.
    pub unchanged_files: Vec<PathBuf>,
    /// Paths to grid artwork files written.
    pub artwork_files: Vec<PathBuf>,
}

/// Ensures Battlefront Eternal is registered in every Steam account's
/// `userdata/<id>/config/shortcuts.vdf` and installs default grid artwork.
///
/// Writes updated `shortcuts.vdf` files atomically via a PID-tagged temporary file
/// as in `writeShortcuts` (the desktop host).
pub fn ensure_steam_shortcut(
    opts: &ResolveTargetOptions,
    home: Option<&Path>,
    extra_roots: &[PathBuf],
) -> EnsureShortcutSummary {
    let target = resolve_executable_target(opts);
    let app_id = compute_shortcut_app_id(&target.exe, SHORTCUT_NAME);
    let game_id = compute_shortcut_game_id(app_id);
    let config_dirs = steam_userdata_dirs(&opts.platform, home, &opts.env, extra_roots);

    if config_dirs.is_empty() {
        return EnsureShortcutSummary {
            ok: false,
            reason: Some("No Steam userdata directory was found on this machine.".to_string()),
            app_id,
            game_id,
            exe: target.exe,
            updated_files: Vec::new(),
            unchanged_files: Vec::new(),
            artwork_files: Vec::new(),
        };
    }

    let mut updated_files = Vec::new();
    let mut unchanged_files = Vec::new();
    let mut artwork_files = Vec::new();

    for config_dir in config_dirs {
        let vdf_file = config_dir.join("shortcuts.vdf");
        let existing = fs::read(&vdf_file)
            .ok()
            .and_then(|bytes| parse_shortcuts_vdf(&bytes).ok())
            .unwrap_or_default();

        let res = upsert_shortcut_in_list(&existing, &target);
        if res.changed || !vdf_file.exists() {
            let serialized = serialize_shortcuts_vdf(&res.shortcuts);
            if crate::settings::write_atomic(&config_dir, "shortcuts.vdf", &serialized, |bytes| {
                parse_shortcuts_vdf(bytes).is_ok()
            }).is_ok() {
                updated_files.push(vdf_file);
            }
        } else {
            unchanged_files.push(vdf_file);
        }

        if !target.icon.is_empty() {
            artwork_files.extend(install_grid_artwork(
                &config_dir,
                res.entry.appid,
                Path::new(&target.icon),
            ));
        }
    }

    EnsureShortcutSummary {
        ok: true,
        reason: None,
        app_id,
        game_id,
        exe: target.exe,
        updated_files,
        unchanged_files,
        artwork_files,
    }
}

/// Points the Battlefront Eternal shortcut's icon, in every Steam account, at the icon this app
/// gives it now ([`resolve_executable_target`]: the shortcut copy of the icon in use), when the
/// icon it has is one this app gave it: a file in the player's icon folder (`icon_root`: an
/// earlier bake's, which a later bake deletes) or the packaged icon. A shortcut whose icon the
/// player chose, every other field and every other shortcut stay as they are, and a list this
/// app could not write back byte for byte is not touched. Returns the files changed.
pub fn refresh_shortcut_icon(
    opts: &ResolveTargetOptions,
    home: Option<&Path>,
    extra_roots: &[PathBuf],
    icon_root: &Path,
) -> Vec<PathBuf> {
    let target = resolve_executable_target(opts);
    if target.icon.is_empty() {
        return Vec::new();
    }
    let packaged = resolve_executable_target(&ResolveTargetOptions { baked_icon: None, ..opts.clone() }).icon;
    let mut updated = Vec::new();
    for config_dir in steam_userdata_dirs(&opts.platform, home, &opts.env, extra_roots) {
        let vdf_file = config_dir.join("shortcuts.vdf");
        let Ok(bytes) = fs::read(&vdf_file) else { continue };
        let Ok(mut shortcuts) = parse_shortcuts_vdf(&bytes) else { continue };
        // Only a list read whole: what this app writes back is then the same but for the icon.
        if serialize_shortcuts_vdf(&shortcuts) != bytes {
            continue;
        }
        let mut changed = false;
        for entry in shortcuts.iter_mut().filter(|e| matches_bfe_shortcut(e, Some(&target.exe))) {
            let ours = entry.icon == packaged || (!entry.icon.is_empty() && Path::new(&entry.icon).starts_with(icon_root));
            if ours && entry.icon != target.icon {
                entry.icon.clone_from(&target.icon);
                changed = true;
            }
        }
        if changed
            && crate::settings::write_atomic(&config_dir, "shortcuts.vdf", &serialize_shortcuts_vdf(&shortcuts), |b| {
                parse_shortcuts_vdf(b).is_ok()
            })
            .is_ok()
        {
            updated.push(vdf_file);
        }
    }
    updated
}

/// [`refresh_shortcut_icon`] for this process, the menu's content folder as `project_root` (as
/// the Steam offer passes it), once the icon in use is known; not while Steam runs (it writes its
/// own copy of the list when it closes): the next start tries again. Returns the files changed.
pub fn refresh_shortcut_icon_here(user_data: &Path, project_root: &Path) -> Vec<PathBuf> {
    let platform = if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    if crate::steam::client::is_steam_client_running(platform, home.as_deref(), &env) {
        return Vec::new();
    }
    let opts = ResolveTargetOptions {
        platform: platform.into(),
        env,
        exec_path: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("bfe-client")),
        packaged: true,
        project_root: project_root.to_path_buf(),
        resources_path: None,
        baked_icon: crate::icon::current(user_data),
    };
    refresh_shortcut_icon(&opts, home.as_deref(), &[], &crate::icon::icon_root(user_data))
}

/// Read-only inspection status of the Battlefront Eternal non-Steam shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectShortcutStatus {
    /// True if at least one Steam userdata directory exists on the machine.
    pub steam_detected: bool,
    /// True if at least one account's `shortcuts.vdf` contains Battlefront Eternal.
    pub registered: bool,
    /// Computed 32-bit unsigned non-Steam AppID.
    pub app_id: u32,
    /// Computed 64-bit Steam GameID decimal string.
    pub game_id: String,
    /// Target executable path.
    pub exe: String,
    /// Number of Steam user accounts inspected.
    pub account_count: usize,
}

/// Inspects all Steam userdata accounts without modifying any files on disk.
///
/// Mirrors the read-only shortcut inspection in `state` (the desktop host).
pub fn inspect_steam_shortcut(
    opts: &ResolveTargetOptions,
    home: Option<&Path>,
    extra_roots: &[PathBuf],
) -> InspectShortcutStatus {
    let target = resolve_executable_target(opts);
    let app_id = compute_shortcut_app_id(&target.exe, SHORTCUT_NAME);
    let game_id = compute_shortcut_game_id(app_id);
    let config_dirs = steam_userdata_dirs(&opts.platform, home, &opts.env, extra_roots);

    let mut registered = false;
    for config_dir in &config_dirs {
        let vdf_file = config_dir.join("shortcuts.vdf");
        if let Ok(bytes) = fs::read(&vdf_file) {
            if let Ok(entries) = parse_shortcuts_vdf(&bytes) {
                if entries
                    .iter()
                    .any(|item| matches_bfe_shortcut(item, Some(&target.exe)))
                {
                    registered = true;
                    break;
                }
            }
        }
    }

    InspectShortcutStatus {
        steam_detected: !config_dirs.is_empty(),
        registered,
        app_id,
        game_id,
        exe: target.exe,
        account_count: config_dirs.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user folder whose icon in use is the bake `key`, with its shortcut copies made.
    fn baked(user: &Path, key: &str) -> PathBuf {
        let dir = crate::icon::cache_dir(user, key);
        fs::create_dir_all(&dir).unwrap();
        for name in crate::icon::expected_files() {
            fs::write(dir.join(&name), format!("{key} {name}")).unwrap();
        }
        fs::write(dir.join("done"), "1 s\n").unwrap();
        fs::write(crate::icon::icon_root(user).join("current"), key).unwrap();
        crate::icon::refresh_shortcut_icons(user, &dir);
        dir
    }

    fn options(root: &Path, platform: &str, baked_icon: Option<PathBuf>) -> ResolveTargetOptions {
        let app_image = root.join("Battlefront-Eternal.AppImage");
        ResolveTargetOptions {
            platform: platform.into(),
            env: BTreeMap::from([("APPIMAGE".to_string(), app_image.to_string_lossy().into_owned())]),
            exec_path: app_image,
            packaged: true,
            project_root: root.to_path_buf(),
            resources_path: None,
            baked_icon,
        }
    }

    #[test]
    fn the_shortcut_icon_is_the_copy_that_outlives_each_bake() {
        let root = std::env::temp_dir().join(format!("bfe-shortcut-icon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user = root.join("user");
        let dir = baked(&user, "0a1b");
        let icons = crate::icon::icon_root(&user);
        let linux = resolve_executable_target(&options(&root, "linux", Some(dir.clone())));
        assert_eq!(linux.icon, icons.join("shortcut.png").to_string_lossy());
        let windows = resolve_executable_target(&options(&root, "win32", Some(dir)));
        assert_eq!(windows.icon, icons.join("shortcut.ico").to_string_lossy());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_icon_this_app_gave_the_shortcut_follows_the_bake_and_a_chosen_one_stays() {
        let root = std::env::temp_dir().join(format!("bfe-shortcut-refresh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user = root.join("user");
        let steam = root.join("steam");
        let config = steam.join("userdata/12345678/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(root.join("icon.png"), "PNG").unwrap();
        // Before: the shortcut points at an earlier bake's folder (deleted by the later bake),
        // another one named the same has the player's own picture, and another game's is there.
        let packaged = resolve_executable_target(&options(&root, "linux", None));
        let ours = ShortcutEntry {
            app_name: SHORTCUT_NAME.into(),
            exe: quote_exe(&packaged.exe),
            icon: crate::icon::cache_dir(&user, "9f9f").join("icon-256.png").to_string_lossy().into_owned(),
            launch_options: STEAM_ARG.into(),
            tags: vec!["Favorite".into()],
            ..ShortcutEntry::default()
        };
        let chosen = ShortcutEntry { icon: "/home/p/Pictures/my-bfe.png".into(), ..ours.clone() };
        let other = ShortcutEntry { app_name: "Other Game".into(), exe: "\"/games/other\"".into(), icon: "/games/other.png".into(), ..ShortcutEntry::default() };
        let before = serialize_shortcuts_vdf(&[ours, chosen, other]);
        fs::write(config.join("shortcuts.vdf"), &before).unwrap();
        // As written (the list's own app ids filled in).
        let [ours, chosen, other]: [ShortcutEntry; 3] = parse_shortcuts_vdf(&before).unwrap().try_into().unwrap();

        let dir = baked(&user, "0a1b");
        let opts = options(&root, "linux", Some(dir));
        let icons = crate::icon::icon_root(&user);
        assert_eq!(refresh_shortcut_icon(&opts, None, std::slice::from_ref(&steam), &icons), vec![config.join("shortcuts.vdf")]);
        let after = parse_shortcuts_vdf(&fs::read(config.join("shortcuts.vdf")).unwrap()).unwrap();
        let copy = icons.join("shortcut.png").to_string_lossy().into_owned();
        assert_eq!(after[0], ShortcutEntry { icon: copy, ..ours });
        assert_eq!(after[1], chosen, "a picture the player chose stays");
        assert_eq!(after[2], other);
        // Nothing left to change.
        assert!(refresh_shortcut_icon(&opts, None, std::slice::from_ref(&steam), &icons).is_empty());
        // The packaged icon this app gave a shortcut before any bake follows too.
        let early = ShortcutEntry { icon: packaged.icon.clone(), ..after[0].clone() };
        fs::write(config.join("shortcuts.vdf"), serialize_shortcuts_vdf(&[early])).unwrap();
        assert_eq!(refresh_shortcut_icon(&opts, None, &[steam], &icons).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }
}
