//! Where the player's files and the game's own resources are, as this build and this computer
//! have them, and the graphics preset a measured fill rate starts at.
use bfe_desktop::paths::{resolve_desktop_paths, DesktopPaths, DesktopPathsOptions};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

/// Returns the platform string matching `bfe-desktop` conventions (`"linux"`, `"darwin"`, `"win32"`).
///
/// Used when constructing [`DesktopPathsOptions`], [`ToolchainOptions`], and
/// [`SelectTargetOptions`]: the platform names the release feed and the user
/// folders use (`win32`, `darwin`, `linux`), the same as earlier releases wrote.
pub fn current_platform_str() -> &'static str {
    // The release feed's platform names.
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// Returns the CPU architecture string matching `bfe-desktop` conventions (`"x64"`, `"arm64"`).
///
/// Used by startup release-feed target selection and extraction toolchain lookup.
pub fn current_arch_str() -> &'static str {
    // The release feed's architecture names.
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

/// Resolves the repository or packaged root directory relative to the running binary
/// or current working directory.
///
/// A packaged executable resolves resources beside itself, independently of cwd.
pub fn application_resources() -> Option<PathBuf> {
    let executable = env::current_exe().ok()?;
    let resources = executable.parent()?.join("resources");
    resources
        .join("tools/prepare.py")
        .is_file()
        .then_some(resources)
}

/// Find packaged resources, a working-directory checkout, or the checkout
/// this development binary was built from. Launching from a file manager must
/// not change which preparation tools or content-version file the client uses.
pub fn resolve_project_root() -> PathBuf {
    if let Some(resources) = application_resources() {
        return resources.parent().unwrap_or(&resources).to_path_buf();
    }
    // Check whether the current working directory or its parent contains `tools/content-version.json`.
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("tools").join("content-version.json").exists() {
        return cwd;
    }
    if let Some(parent) = cwd.parent() {
        if parent.join("tools").join("content-version.json").exists() {
            return parent.to_path_buf();
        }
    }
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent);
    if let Some(root) = checkout.filter(|p| p.join("tools/content-version.json").is_file()) {
        return root.to_path_buf();
    }
    cwd
}

/// Resolves [`DesktopPaths`] from the current environment.
///
/// Inspects `HOME`, `USERPROFILE`, `XDG_CONFIG_HOME`, `APPDATA`, and `BFE_*` overrides
/// through [`bfe_desktop::paths::resolve_desktop_paths`].
pub fn current_desktop_paths() -> DesktopPaths {
    // Collect environment variables (`HOME`, `USERPROFILE`, `XDG_CONFIG_HOME`, etc.) for path resolution.
    let env_map: BTreeMap<String, String> = env::vars().collect();
    let home = env_map
        .get("HOME")
        .or_else(|| env_map.get("USERPROFILE"))
        .map(PathBuf::from);
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve_desktop_paths(&DesktopPathsOptions {
        platform: current_platform_str().to_string(),
        home,
        cwd,
        project_root: resolve_project_root(),
        exec_dir: env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf())),
        resources_path: None,
        packaged: false,
        env: env_map,
    })
}

pub fn measured_preset(fill_ms_per_mpix: f64) -> Option<&'static str> {
    if !fill_ms_per_mpix.is_finite() { return None; }
    if fill_ms_per_mpix > 2.5 { Some("minimum") } else if fill_ms_per_mpix > 0.4 { Some("performance") } else { None }
}
