//! The launcher's icon baked from the player's own prepared game files.
//!
//! After the menu has drawn, the client starts itself once more as a short-lived process
//! (`--bake-icon <folder>`) that draws a unit offscreen and makes the icon (`art`); this process
//! never opens a second graphics context in the menu's own process. The result is kept in
//! `<user data>/icon/<key>/`, the key made from the prepared copies' own records, so it is made
//! once per content. Until it exists, with no game prepared, or when a bake fails or takes too
//! long, the packaged icon stays (one log line); a failed bake is not tried again for the same
//! content. macOS keeps the packaged icon.

pub mod art;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bfe_content::layout::family_dir;
use bfe_family::GameFamily;
use sha2::{Digest, Sha256};

/// Changes whenever the design or its framing changes, so every player's icon is made again,
/// and whenever a fault that made bakes fail is fixed: a failed bake is remembered for its
/// content, so only a new recipe has it tried again. (2: the Battlefront II shaders that
/// strict graphics drivers refused, which failed every bake that draws a 2005 unit there.)
pub const RECIPE: &str = "bfe-icon-a-2";
/// How long a bake may take before the packaged icon is kept for this content.
pub const BAKE_TIMEOUT: Duration = Duration::from_secs(150);
const DONE: &str = "done";
const FAILED: &str = "failed";
const CURRENT: &str = "current";
/// Sizes stored in the Windows icon container.
pub const ICO_SIZES: [usize; 6] = [256, 128, 64, 48, 32, 16];

/// What the player's content allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Games {
    pub swbf1: bool,
    pub swbf2: bool,
}

pub fn games(content_root: &Path) -> Games {
    Games {
        swbf1: crate::paths::has_game_data(content_root),
        swbf2: crate::paths::has_game_data_for(content_root, GameFamily::Swbf2),
    }
}

/// The design for the games a player has prepared, `None` with neither.
pub fn design(games: &Games) -> Option<art::Design> {
    match (games.swbf1, games.swbf2) {
        (true, true) => Some(art::Design::Both),
        (false, true) => Some(art::Design::Swbf2Only),
        (true, false) => Some(art::Design::Swbf1Only),
        (false, false) => None,
    }
}

/// The record a preparation leaves for one game (or, when an older copy has none, its common
/// table): it changes whenever that game is prepared again.
fn prepared_record(content_root: &Path, family: GameFamily) -> Option<Vec<u8>> {
    let dir = family_dir(content_root, family);
    let record = match family {
        GameFamily::Swbf1 => dir.join(".prepare.json"),
        GameFamily::Swbf2 => dir.join(".prepare-swbf2.json"),
    };
    fs::read(record).ok().or_else(|| fs::read(dir.join("common").join("common.json")).ok())
}

/// The cache key of a content folder: the recipe and each prepared game's record; `None` when no
/// game is prepared.
pub fn cache_key(content_root: &Path) -> Option<String> {
    let g = games(content_root);
    if !g.swbf1 && !g.swbf2 {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(RECIPE.as_bytes());
    for (present, family, tag) in [(g.swbf1, GameFamily::Swbf1, "2004"), (g.swbf2, GameFamily::Swbf2, "2005")] {
        if present {
            let record = prepared_record(content_root, family).unwrap_or_default();
            hash.update(tag.as_bytes());
            hash.update((record.len() as u32).to_le_bytes());
            hash.update(&record);
        }
    }
    Some(hash.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect())
}

pub fn icon_root(user_data: &Path) -> PathBuf {
    user_data.join("icon")
}

pub fn cache_dir(user_data: &Path, key: &str) -> PathBuf {
    icon_root(user_data).join(key)
}

pub fn png_name(size: usize) -> String {
    format!("icon-{size}.png")
}

pub const ICO_NAME: &str = "icon.ico";

/// Every file a finished bake leaves.
pub fn expected_files() -> Vec<String> {
    let mut names: Vec<String> = art::SIZES.iter().map(|&s| png_name(s)).collect();
    names.push(ICO_NAME.to_string());
    names
}

/// The state of one content's icon folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Failed(String),
    Missing,
}

pub fn state(dir: &Path) -> State {
    if dir.join(DONE).is_file() && expected_files().iter().all(|n| dir.join(n).is_file()) {
        State::Ready
    } else if let Ok(reason) = fs::read_to_string(dir.join(FAILED)) {
        State::Failed(reason)
    } else {
        State::Missing
    }
}

/// The finished icon folder last made for this user, for the desktop entry and the Steam
/// shortcut (which do not know the content folder).
pub fn current(user_data: &Path) -> Option<PathBuf> {
    let key = fs::read_to_string(icon_root(user_data).join(CURRENT)).ok()?;
    let key = key.trim();
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let dir = cache_dir(user_data, key);
    (state(&dir) == State::Ready).then_some(dir)
}

fn set_current(user_data: &Path, key: &str) -> std::io::Result<()> {
    fs::write(icon_root(user_data).join(CURRENT), key)?;
    refresh_shortcut_icons(user_data, &cache_dir(user_data, key));
    Ok(())
}

/// The shortcuts' copies of the icon in use, beside the icon folders: 256 pixels as a PNG, and
/// the Windows icon container. They keep their names when a bake for new content replaces the
/// folder (which deletes the old one), so a shortcut pointing at them never loses its icon and
/// shows each later bake.
pub const SHORTCUT_PNG: &str = "shortcut.png";
pub const SHORTCUT_ICO: &str = "shortcut.ico";

/// The shortcut copy of the icon in use for a platform (`.ico` on Windows, else the PNG).
pub fn shortcut_icon(icon_root: &Path, windows: bool) -> PathBuf {
    icon_root.join(if windows { SHORTCUT_ICO } else { SHORTCUT_PNG })
}

/// Brings the shortcut copies up to date with the icon folder `dir` (written whole and only
/// when the bytes differ); true when one changed.
pub fn refresh_shortcut_icons(user_data: &Path, dir: &Path) -> bool {
    let root = icon_root(user_data);
    let mut changed = false;
    for (from, to) in [(png_name(256), SHORTCUT_PNG), (ICO_NAME.to_string(), SHORTCUT_ICO)] {
        let Ok(bytes) = fs::read(dir.join(&from)) else { continue };
        if fs::read(root.join(to)).ok().as_deref() == Some(bytes.as_slice()) {
            continue;
        }
        changed |= crate::settings::write_atomic(&root, to, &bytes, |_| true).is_ok();
    }
    changed
}

/// A Windows icon container holding the given PNG pictures (each at most 256 pixels square).
pub fn ico(pngs: &[(usize, Vec<u8>)]) -> Result<Vec<u8>, String> {
    if pngs.is_empty() || pngs.len() > 255 {
        return Err("an icon holds 1 to 255 pictures".into());
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len();
    for (size, data) in pngs {
        if *size == 0 || *size > 256 {
            return Err(format!("icon picture of {size} pixels"));
        }
        let side = if *size == 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&u32::try_from(data.len()).map_err(|_| "icon picture too large")?.to_le_bytes());
        out.extend_from_slice(&u32::try_from(offset).map_err(|_| "icon too large")?.to_le_bytes());
        offset += data.len();
    }
    for (_, data) in pngs {
        out.extend_from_slice(data);
    }
    Ok(out)
}

/// The game pictures the design is built on, read from the prepared copies; each may be missing.
pub fn read_inputs(content_root: &Path) -> art::Inputs {
    let png = |path: PathBuf| fs::read(path).ok().and_then(|b| art::decode_png(&b).ok());
    let swbf1_backdrop = png(content_root.join("common/shell/load/load_simple_backdrop.png"));
    let emblem = png(content_root.join("common/textures/rep_icon.png"));
    let swbf2 = family_dir(content_root, GameFamily::Swbf2);
    // The 2005 loading screen's own fallback picture (the title art), named by its table.
    let swbf2_title = fs::read(swbf2.join("common/shell/load2.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.pointer("/display/fallbackPicture").and_then(|p| p.as_str()).map(str::to_string))
        .filter(|rel| !rel.split('/').any(|part| part == ".." || part.is_empty()))
        .and_then(|rel| png(swbf2.join("common/shell").join(rel)));
    art::Inputs { unit: None, swbf1_backdrop, swbf2_title, emblem }
}

/// Writes the finished icon set into `dir` (the bake's last step, in the bake process).
pub fn write_set(dir: &Path, full: &art::Image) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let set = art::icon_set(full);
    let mut ico_parts = Vec::new();
    for (size, img) in &set {
        let bytes = art::encode_png(img)?;
        fs::write(dir.join(png_name(*size)), &bytes).map_err(|e| e.to_string())?;
        if ICO_SIZES.contains(size) {
            ico_parts.push((*size, bytes));
        }
    }
    fs::write(dir.join(ICO_NAME), ico(&ico_parts)?).map_err(|e| e.to_string())
}

/// Runs `command` and waits at most `timeout`; a process still running then is stopped.
pub fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<Duration, String> {
    let start = Instant::now();
    let mut child = command.spawn().map_err(|e| format!("could not start the bake: {e}"))?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(start.elapsed()),
            Ok(Some(status)) => return Err(format!("the bake ended with {status}")),
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("the bake took longer than {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// The outcome of [`ensure`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The icon folder to use (made now or earlier).
    Ready(PathBuf),
    /// The packaged icon stays (no game prepared, a failure now or earlier, macOS).
    Packaged(String),
}

/// Makes sure the icon for `content_root` exists: reuses the cache, else runs `bake` (which is
/// given the folder to fill) once. Blocking: call it from a background thread.
pub fn ensure(user_data: &Path, content_root: &Path, bake: impl FnOnce(&Path) -> Result<Duration, String>) -> Outcome {
    if cfg!(target_os = "macos") {
        return Outcome::Packaged("macOS keeps the packaged icon".into());
    }
    let Some(key) = cache_key(content_root) else {
        return Outcome::Packaged("no game is prepared".into());
    };
    let dir = cache_dir(user_data, &key);
    match state(&dir) {
        State::Ready => {
            let _ = set_current(user_data, &key);
            return Outcome::Ready(dir);
        }
        State::Failed(reason) => return Outcome::Packaged(format!("an earlier bake for this content failed: {}", reason.trim())),
        State::Missing => {}
    }
    let _ = fs::remove_dir_all(&dir);
    if let Err(e) = fs::create_dir_all(&dir) {
        return Outcome::Packaged(format!("icon folder: {e}"));
    }
    let result = bake(&dir).and_then(|took| {
        let missing: Vec<String> = expected_files().into_iter().filter(|n| !dir.join(n).is_file()).collect();
        if missing.is_empty() { Ok(took) } else { Err(format!("the bake left no {}", missing.join(", "))) }
    });
    match result {
        Ok(took) => {
            if let Err(e) = fs::write(dir.join(DONE), format!("{:.1} s\n", took.as_secs_f32())) {
                return Outcome::Packaged(format!("icon folder: {e}"));
            }
            let _ = set_current(user_data, &key);
            // Folders of earlier content go; this content's icon is the one in use.
            if let Ok(entries) = fs::read_dir(icon_root(user_data)) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() && path != dir {
                        let _ = fs::remove_dir_all(path);
                    }
                }
            }
            Outcome::Ready(dir)
        }
        Err(reason) => {
            for name in expected_files() {
                let _ = fs::remove_file(dir.join(name));
            }
            let _ = fs::write(dir.join(FAILED), &reason);
            Outcome::Packaged(reason)
        }
    }
}

/// The bake as a process of this program: `exe --bake-icon <dir> --content-dir <root>`.
pub fn bake_with_process(exe: &Path, content_root: &Path, dir: &Path, timeout: Duration) -> Result<Duration, String> {
    let mut command = Command::new(exe);
    command
        .arg("--bake-icon")
        .arg(dir)
        .arg("--content-dir")
        .arg(content_root)
        .arg("--no-audio")
        .arg("--skip-update-check")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(match fs::File::create(dir.join("bake.log")) {
            Ok(f) => std::process::Stdio::from(f),
            Err(_) => std::process::Stdio::null(),
        });
    run_with_timeout(&mut command, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-icon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn prepare(content: &Path, swbf1: bool, swbf2: bool) {
        if swbf1 {
            fs::create_dir_all(content.join("common")).unwrap();
            fs::write(content.join("common/common.json"), "{}").unwrap();
            fs::write(content.join(".prepare.json"), "{\"version\":2}").unwrap();
        }
        if swbf2 {
            let d = content.join("swbf2/.content/common");
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("common.json"), "{}").unwrap();
            fs::write(content.join("swbf2/.content/.prepare-swbf2.json"), "{\"v\":1}").unwrap();
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn fake_bake(dir: &Path) -> Result<Duration, String> {
        write_set(dir, &art::theme_plate(64)).map(|_| Duration::from_millis(5))
    }

    #[test]
    fn key_follows_the_prepared_games_and_their_records() {
        let base = root("key");
        let content = base.join("content");
        fs::create_dir_all(&content).unwrap();
        assert_eq!(cache_key(&content), None);
        prepare(&content, true, false);
        let one = cache_key(&content).unwrap();
        assert_eq!(cache_key(&content).unwrap(), one, "stable");
        prepare(&content, true, true);
        let both = cache_key(&content).unwrap();
        assert_ne!(one, both);
        fs::write(content.join(".prepare.json"), "{\"version\":3}").unwrap();
        assert_ne!(cache_key(&content).unwrap(), both, "preparing again makes a new icon");
        assert_eq!(design(&games(&content)), Some(art::Design::Both));
        let _ = fs::remove_dir_all(base);
    }

    // macOS keeps the packaged icon and never bakes, so there is nothing to reuse there.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_bake_runs_once_and_is_reused() {
        let base = root("reuse");
        let (content, user) = (base.join("content"), base.join("user"));
        prepare(&content, false, true);
        let mut runs = 0;
        let first = ensure(&user, &content, |d| { runs += 1; fake_bake(d) });
        let Outcome::Ready(dir) = first else { panic!("{first:?}") };
        assert_eq!(current(&user), Some(dir.clone()));
        let again = ensure(&user, &content, |_| panic!("baked twice"));
        assert_eq!(again, Outcome::Ready(dir.clone()));
        assert_eq!(runs, 1);
        // New content: a new folder; the old one goes.
        fs::write(content.join("swbf2/.content/.prepare-swbf2.json"), "{\"v\":2}").unwrap();
        let Outcome::Ready(next) = ensure(&user, &content, fake_bake) else { panic!() };
        assert_ne!(next, dir);
        assert!(!dir.exists());
        let _ = fs::remove_dir_all(base);
    }

    /// A bake that leaves every file, each holding `tag` and its name.
    #[cfg(not(target_os = "macos"))]
    fn tagged_bake(tag: &str) -> impl FnOnce(&Path) -> Result<Duration, String> + '_ {
        move |dir: &Path| {
            for name in expected_files() {
                fs::write(dir.join(&name), format!("{tag} {name}")).map_err(|e| e.to_string())?;
            }
            Ok(Duration::ZERO)
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_shortcut_copies_follow_each_bake_and_outlive_its_folder() {
        let base = root("shortcut");
        let (content, user) = (base.join("content"), base.join("user"));
        prepare(&content, true, false);
        let (png, ico_file) = (icon_root(&user).join("shortcut.png"), icon_root(&user).join("shortcut.ico"));
        let Outcome::Ready(first) = ensure(&user, &content, tagged_bake("one")) else { panic!() };
        assert_eq!(fs::read_to_string(&png).unwrap(), "one icon-256.png");
        assert_eq!(fs::read_to_string(&ico_file).unwrap(), "one icon.ico");
        // New content: its bake replaces the folder (the old one is deleted); the copies stay and follow.
        fs::write(content.join(".prepare.json"), "{\"version\":3}").unwrap();
        let Outcome::Ready(second) = ensure(&user, &content, tagged_bake("two")) else { panic!() };
        assert!(!first.exists() && second.exists());
        assert_eq!(fs::read_to_string(&png).unwrap(), "two icon-256.png");
        assert_eq!(fs::read_to_string(&ico_file).unwrap(), "two icon.ico");
        let _ = fs::remove_dir_all(base);
    }

    // On macOS every case returns the packaged icon for the platform's own reason.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn no_content_a_failure_and_a_timeout_keep_the_packaged_icon() {
        let base = root("fallback");
        let (content, user) = (base.join("content"), base.join("user"));
        fs::create_dir_all(&content).unwrap();
        assert!(matches!(ensure(&user, &content, |_| panic!("nothing to bake")), Outcome::Packaged(_)));
        prepare(&content, true, false);
        let failed = ensure(&user, &content, |_| Err("no unit".into()));
        assert_eq!(failed, Outcome::Packaged("no unit".into()));
        assert_eq!(current(&user), None);
        // Not tried again for the same content.
        assert!(matches!(ensure(&user, &content, |_| panic!("retried")), Outcome::Packaged(_)));
        // A bake that leaves files missing counts as failed.
        fs::write(content.join(".prepare.json"), "{\"version\":9}").unwrap();
        assert!(matches!(ensure(&user, &content, |_| Ok(Duration::ZERO)), Outcome::Packaged(_)));
        let _ = fs::remove_dir_all(base);
    }

    #[cfg(unix)]
    #[test]
    fn a_bake_past_its_time_is_stopped() {
        let mut slow = Command::new("sleep");
        slow.arg("5");
        let start = Instant::now();
        let err = run_with_timeout(&mut slow, Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("longer than"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(3));
        let mut quick = Command::new("true");
        assert!(run_with_timeout(&mut quick, Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn ico_container_lists_each_png() {
        let pngs: Vec<(usize, Vec<u8>)> = vec![(256, vec![1, 2, 3]), (16, vec![9; 5])];
        let bytes = ico(&pngs).unwrap();
        assert_eq!(&bytes[..6], &[0, 0, 1, 0, 2, 0]);
        // First entry: 256 is written as 0; 32 bits per pixel; size 3; data right after the table.
        assert_eq!(&bytes[6..10], &[0, 0, 0, 0]);
        assert_eq!(u16::from_le_bytes([bytes[12], bytes[13]]), 32);
        assert_eq!(u32::from_le_bytes(bytes[14..18].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(bytes[18..22].try_into().unwrap()), 38);
        assert_eq!(bytes[22], 16);
        assert_eq!(u32::from_le_bytes(bytes[34..38].try_into().unwrap()), 41);
        assert_eq!(&bytes[38..41], &[1, 2, 3]);
        assert_eq!(bytes.len(), 46);
        assert!(ico(&[(512, vec![0])]).is_err());
    }

    #[test]
    fn inputs_survive_missing_pictures() {
        let base = root("inputs");
        prepare(&base, true, true);
        let inputs = read_inputs(&base);
        assert!(inputs.swbf1_backdrop.is_none() && inputs.swbf2_title.is_none() && inputs.emblem.is_none());
        let icon = art::compose(art::Design::Swbf1Only, &art::Inputs { emblem: Some(art::Image::filled(8, 8, [1., 1., 1.])), ..inputs }, 64).unwrap();
        assert_eq!(icon.width, 64);
        // A load table that points outside its folder is not followed.
        let shell = base.join("swbf2/.content/common/shell");
        fs::create_dir_all(&shell).unwrap();
        fs::write(shell.join("load2.json"), "{\"display\":{\"fallbackPicture\":\"../../x.png\"}}").unwrap();
        assert!(read_inputs(&base).swbf2_title.is_none());
        let _ = fs::remove_dir_all(base);
    }
}
