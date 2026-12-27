//! Command-line argument parsing and mode dispatch for `bfe-client`.
//!
//! Running `bfe-client` with no arguments (or with an optional prepared content
//! directory) launches the standalone native game (`Startup` -> `Loader` ->
//! `Gate` -> `Shell` -> `InstantAction` / `Online` -> `Shell`).
//! `--help` / `-h` and `--version` / `-V` print to stdout and exit 0 before
//! creating any window, audio device, or OpenGL context.

use std::path::PathBuf;

/// Version string for `bfe-client`, embedded from Cargo package metadata at compile time.
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The release this program belongs to (`0.1.0-preview.N`), from the
/// `resources/bfe-release.json` the release build puts beside it. A source
/// build has none.
pub fn release_version() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    bfe_desktop::launch::read_release_info(exe.parent()?).version
}

/// `--version`'s line: the release's version, else the crate's marked as a
/// source build.
pub fn version_text(release: Option<&str>) -> String {
    match release {
        Some(version) => format!("bfe-client {version}"),
        None => format!("bfe-client {CLIENT_VERSION} (source build)"),
    }
}

/// Usage text printed for `--help` / `-h`.
pub const HELP_TEXT: &str = "\
Battlefront Eternal Native Client (bfe-client)

USAGE:
    bfe-client [CONTENT_DIR] [OPTIONS]

STANDALONE OPTIONS:
    -h, --help                Print this help text and exit 0
    -V, --version             Print version and exit 0
    --content-dir <DIR>       Use prepared content directory (overrides persisted setting)
    --no-audio                Disable audio device initialization
    --desktop-gl              Request a desktop OpenGL 3.3 context instead of OpenGL ES 3.0
    --width <PX>              Initial window width in pixels (default: 1280)
    --height <PX>             Initial window height in pixels (default: 720)
    --fullscreen              Start fullscreen, even with an explicit window size
    --windowed                Start windowed (also implied by --width or --height)
    --skip-update-check       Skip the startup check for a newer release
    --record                  Record battles in the user data replays folder.
    --replay <FILE>           Watch a saved battle.
    --script <MODE>           Scripted run: ia:<MAP> (one map, BFE_GATE_BATTLE_SECONDS), online (a listed
                              internet server, the same length) or platform-smoke
    --shots-dir <DIR>         Output directory for scripted screenshots
    --server <HOST:PORT>      Remote bfeserver address for scripted online join
";

/// Options for the default standalone native game mode (`CliDispatch::Standalone`).
///
/// Controls window geometry, OpenGL context profile selection, audio device
/// opening, startup content overrides, and scripted runs (`--script`).
#[derive(Clone, Debug, PartialEq)]
pub struct StandaloneOptions {
    pub record: bool,
    pub replay: Option<PathBuf>,
    /// Optional explicit prepared content directory (`--content-dir` or positional `CONTENT_DIR`).
    pub content_dir: Option<PathBuf>,
    /// Whether to open a live `cpal` audio output stream (`false` when `--no-audio` is passed).
    pub audio: bool,
    /// Whether to request a desktop OpenGL 3.3+ core context instead of GLES 3.0 (`--desktop-gl`).
    pub desktop_gl: bool,
    /// Initial physical window dimensions `[width, height]` in pixels (`1280x720` by default).
    pub size: [i32; 2],
    /// Whether `--width` or `--height` named that size (macOS opens the default one in points).
    pub size_given: bool,
    /// One-launch window mode, independent of the saved graphics preference.
    pub fullscreen: Option<bool>,
    /// Whether to skip the bounded startup update check (`--skip-update-check`).
    pub skip_update_check: bool,
    /// Optional scripted run (`--script ia:<MAP>` or `--script platform-smoke`).
    pub script: Option<String>,
    /// Optional directory where a scripted run writes screenshots and `gate-summary.json`.
    pub shots_dir: Option<PathBuf>,
    /// Optional `HOST:PORT` server the client pins (`--server`).
    pub server_target: Option<String>,
    /// Make the launcher icon from the prepared game files into this folder and exit
    /// (`--bake-icon <DIR>`, started by the client itself after its menu has drawn).
    pub bake_icon: Option<PathBuf>,
}

impl StandaloneOptions {
    /// Scripts, benchmarks and explicit pixel sizes need a predictable window.
    pub(super) fn fullscreen_override(&self, benchmark: bool) -> Option<bool> {
        self.fullscreen.or_else(|| (self.size_given || self.script.is_some() || benchmark).then_some(false))
    }
}

impl Default for StandaloneOptions {
    /// The default window size is 1280x720. The profile or desktop chooses the mode.
    fn default() -> Self {
        Self {
            record: false, replay: None,
            content_dir: None,
            audio: true,
            desktop_gl: false,
            size: [1280, 720],
            size_given: false,
            fullscreen: None,
            skip_update_check: false,
            script: None,
            shots_dir: None,
            server_target: None,
            bake_icon: None,
        }
    }
}

/// Top-level CLI dispatch target returned by [`parse_args`].
#[derive(Debug)]
pub enum CliDispatch {
    /// Print help text to stdout and exit 0 immediately before opening a window.
    Help(String),
    /// Print version string to stdout and exit 0 immediately before opening a window.
    Version(String),
    /// Run the standalone full native game (`Startup` -> `Loader` -> `Shell` -> `Battle`).
    Standalone(StandaloneOptions),
}

/// Parses command-line arguments from an iterator (excluding `argv[0]`) and
/// returns the selected [`CliDispatch`] without touching any OS window, audio,
/// or OpenGL state.
pub fn parse_args<I>(args: I) -> Result<CliDispatch, String>
where
    I: IntoIterator<Item = String>,
{
    // Collect the raw argument strings so we can scan for priority flags before consuming tokens.
    let raw: Vec<String> = args.into_iter().collect();

    // Check `--help` / `-h` and `--version` / `-V` first so they always succeed
    // cleanly before any window, audio, or GL initialization.
    for arg in &raw {
        match arg.as_str() {
            "--help" | "-h" => return Ok(CliDispatch::Help(HELP_TEXT.to_string())),
            "--version" | "-V" => {
                return Ok(CliDispatch::Version(version_text(release_version().as_deref())));
            }
            _ => {}
        }
    }

    // Seed standalone options with `BFE_CONTENT_DIR` from the environment if present.
    let mut opts = StandaloneOptions {
        content_dir: std::env::var_os("BFE_CONTENT_DIR").map(PathBuf::from),
        ..StandaloneOptions::default()
    };

    // Parse standalone option flags and at most one positional content directory path.
    let mut it = raw.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--record" => opts.record = true,
            "--bake-icon" => opts.bake_icon = Some(PathBuf::from(it.next().ok_or("missing icon folder")?)),
            "--replay" => opts.replay = Some(PathBuf::from(it.next().ok_or("missing replay file")?)),
            "--content-dir" => {
                // Explicit `--content-dir <DIR>` overrides both `BFE_CONTENT_DIR` and persisted settings.
                let dir = it.next().ok_or("missing value for --content-dir")?;
                opts.content_dir = Some(PathBuf::from(dir));
            }
            s if s.starts_with("--content-dir=") => {
                let dir = &s["--content-dir=".len()..];
                if dir.is_empty() {
                    return Err("missing value for --content-dir".into());
                }
                opts.content_dir = Some(PathBuf::from(dir));
            }
            "--no-sandbox"
            | "--disable-setuid-sandbox"
            | "--in-process-gpu"
            | "--disable-direct-composition"
            | "--force_high_performance_gpu"
            | "--steam"
            | "--appimage-extract-and-run" => {}
            s if s.starts_with("--dev-url=")
                || s.starts_with("--query=")
                || s.starts_with("--network-family-autoselection-attempt-timeout=") => {}
            "--no-audio" => {
                // Run with headless audio pumping instead of opening a hardware `cpal` stream.
                opts.audio = false;
            }
            "--desktop-gl" => {
                // Request a desktop OpenGL 3.3+ context instead of OpenGL ES 3.0.
                opts.desktop_gl = true;
            }
            "--fullscreen" => opts.fullscreen = Some(true),
            "--windowed" => opts.fullscreen = Some(false),
            "--skip-update-check" => {
                // Bypass the startup release-feed check.
                opts.skip_update_check = true;
            }
            "--width" => {
                // Parse and validate horizontal window resolution in physical pixels (`320..=8192`).
                let w: i32 = it
                    .next()
                    .ok_or("missing value for --width")?
                    .parse()
                    .map_err(|_| "invalid --width value")?;
                if !(320..=8192).contains(&w) {
                    return Err("--width must be between 320 and 8192".into());
                }
                opts.size[0] = w;
                opts.size_given = true;
            }
            "--height" => {
                // Parse and validate vertical window resolution in physical pixels (`240..=8192`).
                let h: i32 = it
                    .next()
                    .ok_or("missing value for --height")?
                    .parse()
                    .map_err(|_| "invalid --height value")?;
                if !(240..=8192).contains(&h) {
                    return Err("--height must be between 240 and 8192".into());
                }
                opts.size[1] = h;
                opts.size_given = true;
            }
            "--script" => {
                // A scripted run (`ia:<MAP>` or `platform-smoke`).
                let s = it.next().ok_or("missing value for --script")?;
                opts.script = Some(s);
            }
            "--shots-dir" => {
                // Override output directory for gate PNG screenshots and `gate-summary.json`.
                let d = it.next().ok_or("missing value for --shots-dir")?;
                opts.shots_dir = Some(PathBuf::from(d));
            }
            "--server" => {
                // Override target `bfeserver` address (`HOST:PORT`) for the online gate phase.
                let t = it.next().ok_or("missing value for --server")?;
                opts.server_target = Some(t);
            }
            other if other.starts_with('-') => {
                // Reject unrecognized flags with a clear diagnostic and the full help text.
                return Err(format!("unknown option: {other}\n\n{HELP_TEXT}"));
            }
            positional => {
                // Accept a single positional `CONTENT_DIR` argument if `--content-dir` was not already set.
                if opts.content_dir.is_some()
                    && std::env::var_os("BFE_CONTENT_DIR")
                        .map(PathBuf::from)
                        .as_ref()
                        != opts.content_dir.as_ref()
                {
                    return Err(format!("unexpected positional argument: {positional}"));
                }
                opts.content_dir = Some(PathBuf::from(positional));
            }
        }
    }

    Ok(CliDispatch::Standalone(opts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_names_the_release_or_says_source_build() {
        assert_eq!(version_text(Some("0.1.0-preview.361")), "bfe-client 0.1.0-preview.361");
        assert_eq!(version_text(None), format!("bfe-client {CLIENT_VERSION} (source build)"));
        let about = bfe_shell::version::AboutInfo { version: Some("0.1.0-preview.361".into()), wanted: None, prepared: None };
        assert!(bfe_shell::version::version_line(Some(&about), None).starts_with("PREVIEW 361"));
    }

    /// Verifies `--help`, `-h`, `--version`, and `-V` return `CliDispatch::Help` / `Version`.
    #[test]
    fn help_and_version_exit_cleanly() {
        let h = parse_args(vec!["--help".to_string()]).expect("help");
        assert!(matches!(h, CliDispatch::Help(ref s) if s.contains("USAGE:")));

        let h_short = parse_args(vec!["-h".to_string()]).expect("short help");
        assert!(matches!(h_short, CliDispatch::Help(_)));

        let v = parse_args(vec!["--version".to_string()]).expect("version");
        assert!(matches!(v, CliDispatch::Version(ref s) if s.starts_with("bfe-client ")));

        let v_short = parse_args(vec!["-V".to_string()]).expect("short version");
        assert!(matches!(v_short, CliDispatch::Version(_)));
    }

    /// Verifies unknown flags fail fast with an error message containing the offending flag.
    #[test]
    fn unknown_flag_returns_err() {
        let err = parse_args(vec!["--bogus-flag".to_string()]).unwrap_err();
        assert!(err.contains("unknown option: --bogus-flag"));
    }

    /// Verifies invoking `bfe-client` with no arguments selects `CliDispatch::Standalone`.
    #[test]
    fn default_no_args_selects_standalone() {
        let res = parse_args(Vec::<String>::new()).expect("standalone");
        assert!(matches!(res, CliDispatch::Standalone(_)));
    }

    #[test]
    fn fullscreen_flags_override_size_script_and_benchmark_defaults_for_one_launch() {
        let mode = |args: &[&str], bench| {
            let CliDispatch::Standalone(opts) =
                parse_args(args.iter().map(|arg| arg.to_string())).unwrap() else { panic!() };
            opts.fullscreen_override(bench)
        };
        assert_eq!(mode(&[], false), None);
        assert_eq!(mode(&[], true), Some(false));
        assert_eq!(mode(&["--width", "1024"], false), Some(false));
        assert_eq!(mode(&["--height", "720"], false), Some(false));
        assert_eq!(mode(&["--script", "platform-smoke"], false), Some(false));
        assert_eq!(mode(&["--fullscreen", "--width", "1280"], true), Some(true));
        assert_eq!(mode(&["--script", "ia:nab2", "--fullscreen"], false), Some(true));
        assert_eq!(mode(&["--fullscreen", "--windowed"], false), Some(false));
        assert_eq!(mode(&["--windowed", "--fullscreen"], false), Some(true));
    }

    #[test]
    fn bootstrap_and_launcher_flags_are_ignored() {
        let res = parse_args(vec![
            "--no-sandbox".into(),
            "--disable-setuid-sandbox".into(),
            "--in-process-gpu".into(),
            "--disable-direct-composition".into(),
            "--force_high_performance_gpu".into(),
            "--steam".into(),
            "--appimage-extract-and-run".into(),
            "--dev-url=http://127.0.0.1:18449".into(),
            "--query=map=nab2".into(),
            "--network-family-autoselection-attempt-timeout=250".into(),
            "--content-dir=/opt/example/content".into(),
        ])
        .expect("standalone with bootstrap flags");
        match res {
            CliDispatch::Standalone(opts) => {
                assert_eq!(opts.content_dir, Some(PathBuf::from("/opt/example/content")));
            }
            other => panic!("expected Standalone, got {other:?}"),
        }
    }
}
