//! Linux: an AppImage registers itself with the desktop on every start, so app
//! launchers list Battlefront Eternal and `battlefront` starts it from a
//! terminal. Only what is missing or stale is rewritten, and a `battlefront`
//! command this app did not create is left alone. The files and their names
//! are the ones earlier releases wrote, so a player's existing entry is
//! simply brought up to date. `BFE_NO_DESKTOP_INTEGRATION=1` turns the
//! registration off (the website's installer sets it: it writes the entry and
//! the icon itself).
//!
//! The icon made from the player's own game files (`crate::icon`) reaches the
//! launcher either way: icons of ours already in the user's icon theme, at
//! every size the bake makes, are brought up to date with it, at start and
//! again when a bake finishes. Without registration nothing is created where
//! no icon of ours is.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DISPLAY_NAME: &str = "Battlefront Eternal";
const ID: &str = "battlefront-eternal";
const MARKER: &str = "# Created by Battlefront Eternal";

/// What one registration or icon refresh changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub icon: bool,
    pub entry: bool,
    /// `None` when a `battlefront` command of someone else's was left alone, or when nothing
    /// was registered.
    pub command: Option<bool>,
}

/// Our icon at `size` pixels in the user's icon theme under `data` (XDG data home).
pub fn theme_icon(data: &Path, size: usize) -> PathBuf {
    data.join(format!("icons/hicolor/{size}x{size}/apps")).join(format!("{ID}.png"))
}

/// The desktop entry that starts `executable` (the AppImage).
pub fn desktop_entry(executable: &Path) -> String {
    let mut quoted = String::new();
    for ch in executable.to_string_lossy().chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(ch);
    }
    [
        "[Desktop Entry]".to_string(),
        "Type=Application".to_string(),
        format!("Name={DISPLAY_NAME}"),
        "GenericName=Star Wars Battlefront".to_string(),
        "Comment=Star Wars: Battlefront (2004) on a new engine".to_string(),
        format!("Exec=\"{quoted}\" %U"),
        format!("Icon={ID}"),
        "Terminal=false".to_string(),
        "Categories=Game;ActionGame;".to_string(),
        "Keywords=battlefront;star wars;swbf;bfe;".to_string(),
        format!("StartupWMClass={ID}"),
        "X-AppImage-Integrate=false".to_string(),
        String::new(),
    ]
    .join("\n")
}

/// The `battlefront` command: the newest update the app installed in the
/// user's folder when there is one (the updater keeps `current` pointing at
/// it), else the AppImage.
pub fn launcher_script(executable: &Path) -> String {
    let quoted = executable.to_string_lossy().replace('\'', "'\\''");
    [
        "#!/bin/sh".to_string(),
        format!("{MARKER}; it follows the AppImage when it moves."),
        "current=\"${XDG_DATA_HOME:-$HOME/.local/share}/battlefront-eternal/current/battlefront-eternal\"".to_string(),
        format!("if [ -x \"$current\" ]; then BFE_APPIMAGE='{quoted}' exec \"$current\" \"$@\"; fi"),
        format!("exec '{quoted}' \"$@\""),
        String::new(),
    ]
    .join("\n")
}

fn write_if_changed(
    file: &Path, content: &[u8], mode: u32, before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    if fs::read(file).ok().as_deref() == Some(content) {
        return Ok(false);
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    if let Err(e) = before_rename().and_then(|()| fs::rename(&temp, file)) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(true)
}

/// Registers `appimage` with the desktop under `data` (XDG data home) and
/// `bin` (`~/.local/bin`), with `icon` (a PNG) as its icon.
pub fn integrate(appimage: &Path, icon: &Path, data: &Path, bin: &Path) -> io::Result<Outcome> {
    let icon_bytes = fs::read(icon)?;
    let icon = write_if_changed(&theme_icon(data, 512), &icon_bytes, 0o644, || Ok(()))?;
    let entry = write_if_changed(
        &data.join("applications").join(format!("{ID}.desktop")),
        desktop_entry(appimage).as_bytes(),
        0o755,
        || Ok(()),
    )?;
    let command_file = bin.join("battlefront");
    let command = match fs::read_to_string(&command_file) {
        Ok(existing) if !existing.contains(MARKER) => None,
        _ => Some(write_if_changed(&command_file, launcher_script(appimage).as_bytes(), 0o755, || {
            bfe_storage::preserve_unreadable_text(&command_file, |_| true).map(|_| ())
        })?),
    };
    Ok(Outcome { icon, entry, command })
}

/// Brings the icons of ours that already exist in the user's icon theme under `data` up to
/// date with the baked icon folder `baked`, each size from the bake's file of that size. An
/// icon is never created here: a size, or a whole theme, with no icon of ours stays as it is.
pub fn refresh_icons(baked: &Path, data: &Path) -> io::Result<bool> {
    let mut changed = false;
    let mut failed = None;
    for size in crate::icon::art::SIZES {
        let target = theme_icon(data, size);
        if !target.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(baked.join(crate::icon::png_name(size))) else { continue };
        match write_if_changed(&target, &bytes, 0o644, || Ok(())) {
            Ok(written) => changed |= written,
            Err(err) => failed = Some(err),
        }
    }
    match failed {
        Some(err) if !changed => Err(err),
        _ => Ok(changed),
    }
}

/// Where this process may change the desktop, read from the environment.
#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    /// XDG data home: its `applications` folder and icon theme.
    pub data: PathBuf,
    /// The AppImage to register and the folder of the `battlefront` command; `None` when not
    /// run from an AppImage or when registration is turned off, and then only icons of ours
    /// that already exist are brought up to date.
    pub register: Option<(PathBuf, PathBuf)>,
    /// The icon packaged beside the executable, for a registration before any bake.
    pub packaged: Option<PathBuf>,
}

/// The [`Target`] of this process; `None` without a home folder.
pub fn target_from_env(env: &BTreeMap<String, String>, exe: Option<&Path>) -> Option<Target> {
    let home = PathBuf::from(env.get("HOME").filter(|v| !v.is_empty())?);
    let data = env
        .get("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let off = env.get("BFE_NO_DESKTOP_INTEGRATION").is_some_and(|v| !v.is_empty());
    // An installed update runs outside the AppImage; the launcher passes the AppImage on as BFE_APPIMAGE.
    let appimage = ["BFE_APPIMAGE", "APPIMAGE"]
        .iter()
        .find_map(|key| env.get(*key).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .filter(|_| !off);
    let packaged = exe.and_then(Path::parent).map(|dir| dir.join("resources/assets/icon-512.png"));
    Some(Target { data, register: appimage.map(|appimage| (appimage, home.join(".local/bin"))), packaged })
}

/// What a start, or a bake that just finished, does on the desktop: registers the AppImage
/// (entry, command, icon) when it may, and brings our existing theme icons up to date with
/// the icon baked for the player under `user_data`, once there is one. `None` without a home
/// folder.
pub fn run(env: &BTreeMap<String, String>, exe: Option<&Path>, user_data: &Path) -> io::Result<Option<(Target, Outcome)>> {
    let Some(target) = target_from_env(env, exe) else { return Ok(None) };
    let baked = crate::icon::current(user_data);
    let mut outcome = Outcome::default();
    if let Some((appimage, bin)) = &target.register {
        let icon = baked
            .as_ref()
            .map(|dir| dir.join(crate::icon::png_name(512)))
            .filter(|p| p.is_file())
            .or_else(|| target.packaged.clone());
        if let Some(icon) = icon {
            outcome = integrate(appimage, &icon, &target.data, bin)?;
        }
    }
    if let Some(baked) = &baked {
        outcome.icon |= refresh_icons(baked, &target.data)?;
    }
    Ok(Some((target, outcome)))
}

/// [`run`] for this process, on a background thread so startup never waits on the disk;
/// refreshes the desktop's caches when something changed. Called at start and when the
/// player's icon has been baked.
pub fn integrate_in_background() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let exe = std::env::current_exe().ok();
    let _ = std::thread::Builder::new().name("desktop-integration".into()).spawn(move || {
        match run(&env, exe.as_deref(), &crate::paths::user_data_dir()) {
            Ok(Some((target, outcome))) => {
                // Missing tools are fine: most launchers watch the folders themselves.
                if outcome.entry {
                    let _ = Command::new("update-desktop-database").arg(target.data.join("applications")).status();
                }
                if outcome.icon {
                    let _ = Command::new("gtk-update-icon-cache")
                        .arg("-q")
                        .arg("-t")
                        .arg(target.data.join("icons/hicolor"))
                        .status();
                }
            }
            Ok(None) => {}
            Err(err) => eprintln!("desktop integration: {err}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_once_and_leaves_a_foreign_command_alone() {
        let root = std::env::temp_dir().join(format!("bfe-linux-integration-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (data, bin) = (root.join("share"), root.join("bin"));
        fs::create_dir_all(&root).unwrap();
        let icon = root.join("icon.png");
        fs::write(&icon, b"png").unwrap();
        let appimage = root.join("My \"Games\"/Battlefront-Eternal.AppImage");

        let first = integrate(&appimage, &icon, &data, &bin).unwrap();
        assert_eq!(first, Outcome { icon: true, entry: true, command: Some(true) });
        let entry = fs::read_to_string(data.join("applications/battlefront-eternal.desktop")).unwrap();
        assert!(entry.contains("Exec=\"") && entry.contains("My \\\"Games\\\"/Battlefront-Eternal.AppImage\" %U"));
        let command_text = fs::read_to_string(bin.join("battlefront")).unwrap();
        assert!(command_text.contains(MARKER));
        assert!(command_text.contains("BFE_APPIMAGE="));
        assert_eq!(integrate(&appimage, &icon, &data, &bin).unwrap(), Outcome { icon: false, entry: false, command: Some(false) });

        fs::write(bin.join("battlefront"), "#!/bin/sh\necho mine\n").unwrap();
        let moved = root.join("Battlefront-Eternal.AppImage");
        assert_eq!(integrate(&moved, &icon, &data, &bin).unwrap(), Outcome { icon: false, entry: true, command: None });
        assert_eq!(fs::read_to_string(bin.join("battlefront")).unwrap(), "#!/bin/sh\necho mine\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn only_an_appimage_registers() {
        let exe = Path::new("/apps/bfe/bfe-client");
        let mut env = BTreeMap::from([("HOME".to_string(), "/home/p".to_string())]);
        let packaged = Some(PathBuf::from("/apps/bfe/resources/assets/icon-512.png"));
        let data = PathBuf::from("/home/p/.local/share");
        let icons_only = Target { data: data.clone(), register: None, packaged: packaged.clone() };
        assert_eq!(target_from_env(&env, Some(exe)), Some(icons_only));
        env.insert("APPIMAGE".into(), "/home/p/BFE.AppImage".into());
        let register = Some((PathBuf::from("/home/p/BFE.AppImage"), PathBuf::from("/home/p/.local/bin")));
        assert_eq!(target_from_env(&env, Some(exe)), Some(Target { data: data.clone(), register, packaged: packaged.clone() }));
        env.insert("BFE_NO_DESKTOP_INTEGRATION".into(), "1".into());
        assert_eq!(target_from_env(&env, Some(exe)), Some(Target { data, register: None, packaged }));
        env.remove("HOME");
        assert_eq!(target_from_env(&env, Some(exe)), None);
    }

    /// A user data folder whose current icon is a finished bake: each file holds "new" and its name.
    fn baked(root: &Path) -> PathBuf {
        let user_data = root.join("user");
        let dir = crate::icon::cache_dir(&user_data, "0123abcd");
        fs::create_dir_all(&dir).unwrap();
        for name in crate::icon::expected_files() {
            fs::write(dir.join(&name), format!("new {name}")).unwrap();
        }
        fs::write(dir.join("done"), "1.0 s\n").unwrap();
        fs::write(crate::icon::icon_root(&user_data).join("current"), "0123abcd\n").unwrap();
        assert_eq!(crate::icon::current(&user_data), Some(dir));
        user_data
    }

    /// The website installer's launcher: registration off, the user's own data folder.
    fn installer_env(root: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".to_string(), root.join("home").to_string_lossy().into_owned()),
            ("XDG_DATA_HOME".to_string(), root.join("share").to_string_lossy().into_owned()),
            ("BFE_NO_DESKTOP_INTEGRATION".to_string(), "1".to_string()),
        ])
    }

    #[test]
    fn without_registration_the_baked_icon_replaces_our_existing_theme_icons_only() {
        let root = std::env::temp_dir().join(format!("bfe-linux-icons-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user_data = baked(&root);
        let env = installer_env(&root);
        let data = root.join("share");
        // The installer wrote the 512 px icon; an older one left a 48 px icon too.
        for size in [512, 48] {
            fs::create_dir_all(theme_icon(&data, size).parent().unwrap()).unwrap();
            fs::write(theme_icon(&data, size), "packaged").unwrap();
        }
        let exe = root.join("app/bfe-client");

        let (_, outcome) = run(&env, Some(&exe), &user_data).unwrap().unwrap();
        assert_eq!(outcome, Outcome { icon: true, entry: false, command: None });
        assert_eq!(fs::read_to_string(theme_icon(&data, 512)).unwrap(), "new icon-512.png");
        assert_eq!(fs::read_to_string(theme_icon(&data, 48)).unwrap(), "new icon-48.png");
        assert!(!theme_icon(&data, 64).exists(), "a size the theme had no icon of ours at is not made");
        assert!(!data.join("applications").exists(), "no desktop entry");
        assert!(!root.join("home/.local/bin/battlefront").exists(), "no command");
        // Nothing left to change: no write, no cache refresh.
        assert_eq!(run(&env, Some(&exe), &user_data).unwrap().unwrap().1, Outcome::default());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn without_registration_no_icon_of_ours_means_nothing_is_written() {
        let root = std::env::temp_dir().join(format!("bfe-linux-icons-none-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user_data = baked(&root);
        let mut env = installer_env(&root);
        let (_, outcome) = run(&env, Some(&root.join("app/bfe-client")), &user_data).unwrap().unwrap();
        assert_eq!(outcome, Outcome::default());
        assert!(!root.join("share").exists());
        // Not an AppImage (a .deb or an unpacked build), registration on: the same.
        env.remove("BFE_NO_DESKTOP_INTEGRATION");
        let (_, outcome) = run(&env, Some(&root.join("app/bfe-client")), &user_data).unwrap().unwrap();
        assert_eq!(outcome, Outcome::default());
        assert!(!root.join("share").exists() && !root.join("home").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_appimage_registers_with_the_baked_icon_and_refreshes_its_other_sizes() {
        let root = std::env::temp_dir().join(format!("bfe-linux-icons-appimage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user_data = baked(&root);
        let mut env = installer_env(&root);
        env.remove("BFE_NO_DESKTOP_INTEGRATION");
        env.insert("APPIMAGE".into(), root.join("BFE.AppImage").to_string_lossy().into_owned());
        let data = root.join("share");
        fs::create_dir_all(theme_icon(&data, 256).parent().unwrap()).unwrap();
        fs::write(theme_icon(&data, 256), "packaged").unwrap();

        let (_, outcome) = run(&env, Some(&root.join("app/bfe-client")), &user_data).unwrap().unwrap();
        assert_eq!(outcome, Outcome { icon: true, entry: true, command: Some(true) });
        assert_eq!(fs::read_to_string(theme_icon(&data, 512)).unwrap(), "new icon-512.png");
        assert_eq!(fs::read_to_string(theme_icon(&data, 256)).unwrap(), "new icon-256.png");
        assert!(!theme_icon(&data, 128).exists());
        assert!(data.join("applications/battlefront-eternal.desktop").is_file());
        assert!(root.join("home/.local/bin/battlefront").is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
