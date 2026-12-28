//! VIDEO OPTIONS RESOLUTION: the game's full-screen output at one of the monitor's own modes, as the 2004
//! game offered it, instead of the desktop's mode with a small scene stretched over it. On an old integrated
//! GPU drawing 1280x720 to a 1280x720 display mode is about 4 ms a frame cheaper than stretching it to 1080p
//! (our stretch, and the desktop compositor's copy of a smaller window).
//!
//! - X11 and Windows switch the mode through winit's exclusive full screen. Wayland gives a client no mode
//!   switching: there no modes are listed and the option offers only AUTOMATIC (RENDER SCALE still draws the
//!   scene smaller, and the compositor scales nothing extra). macOS is treated the same: a Mac game keeps the
//!   desktop's mode in its full screen Space (Mission Control, Command-Tab and the menu bar keep working, which
//!   a captured display with another mode takes away) and draws its scene smaller instead.
//! - The desktop mode comes back whenever the game leaves full screen, loses focus, or exits; Windows itself
//!   restores it if the process dies. On X11 nothing does that for a crashed client, so while a mode is set a
//!   small watcher (`sh` reading a pipe from the game) puts the desktop mode back with `xrandr` when the pipe
//!   closes, which happens however the game ends.
//! - A new resolution or monitor must be confirmed within 15 seconds (OptionsController::display_trial) or it
//!   reverts, so a mode the monitor cannot show, or a monitor that is off, never leaves the player stuck.
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use winit::monitor::MonitorHandle;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Fullscreen, Window};

/// Leave window placement to Hyprland and Omarchy by default, including XWayland clients.
/// Other Wayland sessions use the same borderless default as Windows and macOS.
pub(super) fn fullscreen_default() -> bool {
    !cfg!(target_os = "linux") || !windowed_desktop(
        bfe_battle_ui::system_name::system_name(),
        |key| std::env::var(key).unwrap_or_default(),
    )
}

fn windowed_desktop(system: &str, env: impl Fn(&str) -> String) -> bool {
    system == "OMARCHY"
        || !env("HYPRLAND_INSTANCE_SIGNATURE").trim().is_empty()
        || !env("OMARCHY_PATH").trim().is_empty()
        || ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "DESKTOP_SESSION"].iter().any(|key| {
            // Desktop lists and session launchers include e.g. "Hyprland:GNOME" and "hyprland-uwsm".
            env(key).split(|c: char| !c.is_ascii_alphanumeric()).any(|name| {
                name.eq_ignore_ascii_case("hyprland") || name.eq_ignore_ascii_case("omarchy")
            })
        })
}

/// Requests may take several frames to reach the window, especially during a macOS Space transition.
#[derive(Default)]
pub(super) struct WindowMode {
    pub fullscreen: bool,
    transition: Transition,
}

#[derive(Default)]
enum Transition {
    #[default]
    Opening,
    Requested(Instant),
    Settled,
}

#[derive(Debug, PartialEq)]
pub(super) enum ModeChange {
    Request,
    Desktop,
    None,
}

impl WindowMode {
    pub(super) fn opening(fullscreen: bool) -> Self {
        Self { fullscreen, transition: Transition::Opening }
    }

    /// Send each menu edit once. A compositor shortcut (or a refused request)
    /// changes the live menu value without overwriting the player's preference.
    pub(super) fn sync(&mut self, selected: bool, actual: bool, now: Instant) -> ModeChange {
        if self.fullscreen != selected {
            self.fullscreen = selected;
            self.transition = Transition::Requested(now);
            return ModeChange::Request;
        }
        if actual == selected {
            self.transition = Transition::Settled;
            return ModeChange::None;
        }
        match self.transition {
            // A slow first frame can keep the event loop from observing the
            // compositor's answer. Start the grace period at that first poll.
            Transition::Opening => self.transition = Transition::Requested(now),
            Transition::Requested(start) if now.duration_since(start) < Duration::from_secs(2) => {}
            Transition::Requested(_) | Transition::Settled => {
                self.fullscreen = actual;
                self.transition = Transition::Settled;
                return ModeChange::Desktop;
            }
        }
        ModeChange::None
    }
}

/// Borrow the selected resolution for each frame without cloning the profile string.
pub(super) fn choice(settings: &bfe_interface::Settings) -> &str {
    text(settings, "displayMode").unwrap_or("desktop")
}

/// The selected monitor's name, or "auto".
pub(super) fn monitor_choice(settings: &bfe_interface::Settings) -> &str {
    text(settings, "monitor").unwrap_or("auto")
}

fn text<'a>(settings: &'a bfe_interface::Settings, key: &str) -> Option<&'a str> {
    settings.overrides.get(key).or_else(|| settings.values.get(key)).and_then(bfe_interface::SettingValue::as_str)
}

/// The desktop's full screen on the chosen monitor. AUTOMATIC, or a monitor not plugged in, leaves the pick to
/// the desktop.
pub(super) fn borderless(mut monitors: impl Iterator<Item = MonitorHandle>, name: &str) -> Fullscreen {
    Fullscreen::Borderless(monitors.find(|m| m.name().as_deref() == Some(name)))
}

/// The monitor the full screen is on or goes to: the chosen one, else the window's own.
fn target(window: &Window, name: &str) -> Option<MonitorHandle> {
    window.available_monitors().find(|m| m.name().as_deref() == Some(name)).or_else(|| window.current_monitor())
}

/// Name and label of every monitor, left to right ("DP-8 2560x1440 144 HZ").
/// shortcut: read at start only, a monitor plugged in later shows after a restart.
pub(super) fn monitors(window: &Window) -> Vec<(String, String)> {
    let mut all: Vec<_> = window.available_monitors().collect();
    all.sort_by_key(|m| (m.position().x, m.position().y));
    // The windowing library can list a Wayland monitor twice.
    all.dedup_by_key(|m| m.name());
    all.iter().filter_map(|m| {
        let (name, size) = (m.name()?, m.size());
        let hz = m.refresh_rate_millihertz().map_or(String::new(), |r| format!(" {} HZ", (r + 500) / 1000));
        let label = format!("{} {}x{}{hz}", name.trim_start_matches(r"\\.\"), size.width, size.height);
        Some((name, label))
    }).collect()
}

/// `"WxH"` as (width, height); `"desktop"` and anything else is `None`.
pub fn parse(choice: &str) -> Option<(u32, u32)> {
    let (w, h) = choice.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Whether the full screen always keeps the desktop's own mode (Wayland, macOS).
fn wayland(window: &Window) -> bool {
    cfg!(target_os = "macos") || window.window_handle().is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)))
}

/// The monitor's modes. winit asserts that Windows reports each mode's refresh rate; Wine (and some
/// virtual or remote displays) leave it out, and that assertion used to end the game at start. Such a
/// monitor offers no modes (the option keeps AUTOMATIC).
fn video_modes(monitor: &MonitorHandle) -> Vec<winit::monitor::VideoModeHandle> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| monitor.video_modes().collect())).unwrap_or_default()
}

/// The monitor's modes the option offers, largest first (none where the platform cannot switch modes).
pub fn modes(window: &Window, monitor: &str) -> Vec<(u32, u32)> {
    if wayland(window) {
        return vec![];
    }
    let Some(monitor) = target(window, monitor) else { return vec![] };
    let mut modes: Vec<(u32, u32)> = video_modes(&monitor)
        .into_iter()
        .map(|m| (m.size().width, m.size().height))
        .filter(|&(w, h)| w >= 640 && h >= 480)
        .collect();
    modes.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)).then(b.0.cmp(&a.0)));
    modes.dedup();
    modes
}

/// The desktop's own mode (the monitor's current size before any change).
pub fn desktop(window: &Window, monitor: &str) -> (u32, u32) {
    target(window, monitor).map_or((0, 0), |m| (m.size().width, m.size().height))
}

/// The full screen for a choice: the monitor's mode of that size (the desktop's refresh rate if it has it,
/// else the highest), or the desktop's own mode (borderless).
fn fullscreen_for(window: &Window, choice: &str, name: &str) -> Fullscreen {
    let plain = || borderless(window.available_monitors(), name);
    let Some((w, h)) = parse(choice) else { return plain() };
    let Some(monitor) = target(window, name) else { return plain() };
    if wayland(window) {
        return plain();
    }
    let desktop = monitor.refresh_rate_millihertz().unwrap_or(0);
    video_modes(&monitor)
        .into_iter()
        .filter(|m| m.size().width == w && m.size().height == h)
        .max_by_key(|m| (m.refresh_rate_millihertz() == desktop, m.refresh_rate_millihertz()))
        .map_or_else(plain, Fullscreen::Exclusive)
}

#[derive(Default)]
pub struct DisplayMode {
    /// The choice in effect on the display ("desktop" until a mode is set).
    applied: String,
    /// The monitor choice the full screen was last asked for.
    pub(super) monitor: String,
    /// The monitor AUTOMATIC had the game on, to go back to it.
    home: Option<String>,
    /// X11: the watcher that restores the desktop mode if the game ends without doing it.
    watcher: Option<Child>,
}

impl DisplayMode {
    /// Every frame: the chosen mode while the game is full screen and focused, the desktop's otherwise.
    /// Returns whether the full screen went to another monitor (and the list of modes changed with it).
    pub fn update(&mut self, window: &Window, fullscreen: bool, focused: bool, choice: &str, monitor: &str) -> bool {
        if fullscreen && monitor != self.monitor {
            // The old monitor gets its own mode back first; a chosen mode follows on the next frame.
            self.restore(window);
            if matches!(self.monitor.as_str(), "" | "auto") {
                self.home = window.current_monitor().and_then(|m| m.name());
            }
            self.monitor = monitor.to_owned();
            let to = if monitor == "auto" { self.home.as_deref().unwrap_or(monitor) } else { monitor };
            // Windows saves the window's place at every full screen request: leave first, so F11 later returns
            // to the window the player had and not to one that fills the old monitor.
            if cfg!(windows) {
                window.set_fullscreen(None);
            }
            window.set_fullscreen(Some(borderless(window.available_monitors(), to)));
            bfe_interface::options::set_display_modes(&modes(window, to), desktop(window, to));
            eprintln!("monitor: {monitor}");
            return true;
        }
        let want = if fullscreen && focused && parse(choice).is_some() && !wayland(window) { choice } else { "desktop" };
        let applied = if self.applied.is_empty() { "desktop" } else { self.applied.as_str() };
        if want == applied {
            return false;
        }
        if want != "desktop" && self.watcher.is_none() {
            self.watcher = watcher(window, monitor);
        }
        // Leaving full screen (F11) already gave the desktop its mode back (winit restores it).
        if fullscreen {
            window.set_fullscreen(Some(fullscreen_for(window, want, monitor)));
        }
        eprintln!("display mode: {want}");
        self.applied = want.to_owned();
        if want == "desktop" {
            self.stop_watcher();
        }
        false
    }

    /// Puts the desktop's mode back now (exit, drop).
    pub fn restore(&mut self, window: &Window) {
        if !self.applied.is_empty() && self.applied != "desktop" {
            window.set_fullscreen(Some(borderless(window.available_monitors(), &self.monitor)));
            self.applied = "desktop".into();
        }
        self.stop_watcher();
    }

    fn stop_watcher(&mut self) {
        if let Some(mut child) = self.watcher.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// X11 only: `sh` waits on its standard input (a pipe the game holds) and then sets the output back to the
/// desktop's mode with `xrandr`. A normal exit kills it after restoring; a crash closes the pipe and it runs.
fn watcher(window: &Window, monitor: &str) -> Option<Child> {
    if !window.window_handle().is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))) {
        return None;
    }
    let monitor = target(window, monitor)?;
    let name = monitor.name()?;
    let size = monitor.size();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') {
        return None;
    }
    let script = format!("read _; exec xrandr --output {name} --mode {}x{}", size.width, size.height);
    Command::new("sh")
        .arg("-c")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn fullscreen_default_only_exempts_omarchy_and_hyprland_on_linux() {
        let windowed = |system, key, value: &str| super::windowed_desktop(system, |name| {
            if key == name { value.to_owned() } else { String::new() }
        });
        assert!(windowed("OMARCHY", "", ""));
        assert!(windowed("ARCH", "OMARCHY_PATH", "/usr/share/omarchy"));
        assert!(windowed("LINUX", "HYPRLAND_INSTANCE_SIGNATURE", "instance"));
        assert!(windowed("ARCH", "XDG_CURRENT_DESKTOP", "GNOME:HyPrLaNd"));
        assert!(windowed("LINUX", "XDG_SESSION_DESKTOP", "hyprland-uwsm"));
        assert!(windowed("LINUX", "DESKTOP_SESSION", "omarchy"));
        assert!(!windowed("ARCH", "HYPRLAND_INSTANCE_SIGNATURE", " "));
        assert!(!windowed("LINUX", "XDG_CURRENT_DESKTOP", "GNOME:ubuntu"));
        assert!(!windowed("ARCH", "XDG_SESSION_DESKTOP", "plasmawayland"));
        assert!(!windowed("ARCH", "XDG_SESSION_TYPE", "wayland"));
        assert!(!windowed("LINUX", "DESKTOP_SESSION", "myhyprlandclone"));
    }

    #[test]
    fn a_slow_first_frame_does_not_consume_the_initial_fullscreen_grace_period() {
        use super::{Duration, Instant, ModeChange, WindowMode};
        for selected in [false, true] {
            let mut mode = WindowMode::opening(selected);
            let first = Instant::now() + Duration::from_secs(30);
            assert_eq!(mode.sync(selected, !selected, first), ModeChange::None);
            assert_eq!(mode.sync(selected, !selected, first + Duration::from_secs(1)), ModeChange::None);
            assert_eq!(mode.sync(selected, selected, first + Duration::from_secs(2)), ModeChange::None);
            assert_eq!(mode.fullscreen, selected);
            assert_eq!(mode.sync(selected, !selected, first + Duration::from_secs(3)), ModeChange::Desktop);
        }
    }

    #[test]
    fn fullscreen_waits_for_the_window_and_respects_external_changes() {
        use super::{Duration, Instant, ModeChange, WindowMode};
        let now = Instant::now();
        let mut mode = WindowMode::opening(true);
        assert_eq!(mode.sync(true, false, now), ModeChange::None);
        assert_eq!(mode.sync(true, true, now), ModeChange::None);
        assert_eq!(mode.sync(true, false, now), ModeChange::Desktop);
        assert!(!mode.fullscreen);
        assert_eq!(mode.sync(false, false, now), ModeChange::None);
        assert_eq!(mode.sync(true, false, now), ModeChange::Request);
        assert_eq!(mode.sync(true, false, now), ModeChange::None);
        // A refused request settles on the compositor's actual mode without retrying forever.
        assert_eq!(mode.sync(true, false, now + Duration::from_secs(3)), ModeChange::Desktop);
        assert_eq!(mode.sync(false, false, now + Duration::from_secs(4)), ModeChange::None);
    }

    #[test]
    fn fullscreen_and_resolution_polling_do_not_allocate() {
        let mut settings = bfe_interface::Settings::new();
        let now = super::Instant::now();
        let mut mode = super::WindowMode::opening(true);
        for expected in ["desktop", "1280x720"] {
            settings.set("displayMode", expected);
            let (_, allocations) = bfe_test_alloc::measure_thread(|| {
                for _ in 0..100 {
                    assert_eq!(mode.sync(settings.get_bool("fullscreen"), true, now), super::ModeChange::None);
                    assert_eq!(super::choice(&settings), expected);
                }
            });
            assert_eq!(allocations, 0);
        }
    }

    #[test]
    fn choices_read_as_width_and_height() {
        assert_eq!(super::parse("1280x720"), Some((1280, 720)));
        assert_eq!(super::parse("desktop"), None);
        assert_eq!(super::parse("12x"), None);
    }
}
