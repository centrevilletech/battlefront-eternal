//! An experimental renderer must never keep a player from the menus. Before
//! one opens, a small marker file is written beside the player's settings. It
//! is removed once frames are being shown, or when the game closes normally.
//! A start that still finds the marker knows the last one never got that far
//! and uses OpenGL for that session. The saved choice is left alone, so the
//! Video page says which renderer was unavailable and the player decides.
use std::path::Path;

pub(crate) const MARKER: &str = "renderer-start";
/// Frames shown before a start counts as having reached the screen.
pub(crate) const SETTLED_FRAMES: u32 = 120;

/// The renderer to open for the saved choice `wanted`.
pub(crate) fn begin(marker: &Path, wanted: &'static str) -> &'static str {
    if wanted == "opengl" {
        return wanted;
    }
    if marker.exists() {
        eprintln!("graphics: {wanted} did not reach the screen on its last start, using OpenGL for this session");
        settled(marker);
        return "opengl";
    }
    // Without the marker the next start cannot tell. Play goes on either way.
    let _ = std::fs::write(marker, wanted);
    wanted
}

/// Frames are being shown, or the game is closing normally.
pub(crate) fn settled(marker: &Path) {
    let _ = std::fs::remove_file(marker);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_never_settled_gets_opengl_once_and_opengl_never_writes() {
        let folder = tempfile::tempdir().unwrap();
        let marker = folder.path().join(MARKER);
        assert_eq!(begin(&marker, "opengl"), "opengl");
        assert!(!marker.exists());
        assert_eq!(begin(&marker, "modern"), "modern");
        assert_eq!(std::fs::read(&marker).unwrap(), b"modern");
        settled(&marker);
        assert!(!marker.exists());
        // A second settle (frames shown, then a normal exit) is harmless.
        settled(&marker);
        assert_eq!(begin(&marker, "openxr"), "openxr");
        // The start above never settled: the next one is OpenGL, the one after tries again.
        assert_eq!(begin(&marker, "openxr"), "opengl");
        assert!(!marker.exists());
        assert_eq!(begin(&marker, "openxr"), "openxr");
        // A folder that cannot be written changes nothing for the player.
        let missing = folder.path().join("missing").join(MARKER);
        assert_eq!(begin(&missing, "modern"), "modern");
        assert_eq!(begin(&missing, "modern"), "modern");
    }
}
