//! Frame times by phase (loading screen, spawn screen, the first minute of
//! play), one stderr line when a phase ends, so a slow PC's log shows where
//! the window stalled.
use std::time::{Duration, Instant};

#[cfg(any(windows, test, feature = "test-support"))]
static HID_SCAN_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(any(windows, test, feature = "test-support"))]
pub fn hid_scan(elapsed: Duration) {
    HID_SCAN_MS.fetch_max(elapsed.as_millis().try_into().unwrap_or(u32::MAX), std::sync::atomic::Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Other,
    Loading,
    Spawn,
    Play,
}

const PLAY_WINDOW: Duration = Duration::from_secs(30);
const PLAY_WINDOWS: u32 = 2;
const SPAWN_WINDOW: Duration = Duration::from_secs(10);

pub struct FrameLog {
    phase: Phase,
    started: Instant,
    last: Option<Instant>,
    ms: Vec<f32>,
    play_windows: u32,
    spawn_windows: u32,
}

impl Default for FrameLog {
    fn default() -> Self {
        Self { phase: Phase::Other, started: Instant::now(), last: None, ms: Vec::with_capacity(4096), play_windows: 0, spawn_windows: 0 }
    }
}

impl FrameLog {
    /// Records the frame that just ended at `now`, drawn in `phase`.
    pub fn frame(&mut self, now: Instant, phase: Phase) {
        let age = now.duration_since(self.started);
        let window_full = phase == self.phase
            && match phase {
                Phase::Play => age >= PLAY_WINDOW,
                Phase::Spawn => age >= SPAWN_WINDOW,
                _ => false,
            };
        if phase != self.phase || window_full {
            self.flush(now);
            if phase == Phase::Loading {
                self.play_windows = 0;
            }
            if phase != Phase::Spawn {
                self.spawn_windows = 0;
            }
            self.phase = phase;
            self.started = now;
        }
        if let Some(last) = self.last {
            let ms = now.duration_since(last).as_secs_f32() * 1000.;
            if ms > 100. && self.phase == Phase::Loading {
                eprintln!("frame times: a loading frame of {ms:.0} ms, {:.1} s into loading", now.duration_since(self.started).as_secs_f64());
            }
            self.ms.push(ms);
        }
        self.last = Some(now);
    }

    fn flush(&mut self, now: Instant) {
        #[cfg(any(windows, test, feature = "test-support"))]
        let scan = HID_SCAN_MS.swap(0, std::sync::atomic::Ordering::Relaxed);
        let name = match self.phase {
            Phase::Other => None,
            Phase::Loading => Some("loading".to_string()),
            Phase::Spawn => {
                self.spawn_windows += 1;
                Some(format!("spawn screen part {}", self.spawn_windows))
            }
            Phase::Play if self.play_windows < PLAY_WINDOWS => {
                self.play_windows += 1;
                Some(format!("play part {} of {PLAY_WINDOW:?}", self.play_windows))
            }
            Phase::Play => None,
        };
        if let (Some(name), Some(line)) = (name, summary(&mut self.ms)) {
            #[cfg(any(windows, test, feature = "test-support"))]
            let line = if scan > 0 { format!("{line}, background HID scan max={scan} ms") } else { line };
            eprintln!("frame times: {name} {:.1} s {line}{}", now.duration_since(self.started).as_secs_f64(), memory());
        }
        self.ms.clear();
    }
}

/// Peak resident memory and swap of this process, where the system tells.
fn memory() -> String {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else { return String::new() };
    let field = |name: &str| {
        status.lines().find_map(|l| l.strip_prefix(name)).and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
    };
    match (field("VmHWM:"), field("VmSwap:")) {
        (Some(peak), Some(swap)) => format!(", peak RSS {} MiB, swap {} MiB", peak / 1024, swap / 1024),
        _ => String::new(),
    }
}

fn summary(ms: &mut [f32]) -> Option<String> {
    if ms.is_empty() {
        return None;
    }
    ms.sort_by(f32::total_cmp);
    let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
    let over = |limit: f32| ms.iter().filter(|&&v| v > limit).count();
    Some(format!(
        "frames={} p50={:.1} p95={:.1} p99={:.1} max={:.1} ms, over 50 ms={} over 100 ms={}",
        ms.len(),
        at(0.5),
        at(0.95),
        at(0.99),
        ms[ms.len() - 1],
        over(50.),
        over(100.)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentiles_and_spikes() {
        let mut ms = vec![10.; 98];
        ms.extend([60., 120.]);
        let line = summary(&mut ms).unwrap();
        assert!(line.starts_with("frames=100 p50=10.0 p95=10.0 p99=60.0 max=120.0"), "{line}");
        assert!(line.ends_with("over 50 ms=2 over 100 ms=1"), "{line}");
    }
}

/// When the process started: the first thing `app::run` does is read the clock.
pub static PROCESS_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Seconds since the process started.
pub fn since_start(now: Instant) -> f64 {
    now.duration_since(*PROCESS_START.get_or_init(Instant::now)).as_secs_f64()
}

/// The frames from the first one to the menu: when the first was drawn, when the first screen
/// with something to do was, when the menu was, and the longest wait between two frames (a
/// freeze the player would see), one stderr line each.
#[derive(Default)]
pub struct StartupLog {
    last: Option<Instant>,
    frames: u32,
    interactive: bool,
    longest_ms: f32,
    longest_at: f64,
    done: bool,
}

impl StartupLog {
    /// A startup frame drawn at `now`; `interactive` when it shows a screen the player can act on.
    pub fn frame(&mut self, now: Instant, interactive: bool) {
        if self.done {
            return;
        }
        if self.last.is_none() {
            eprintln!("startup: first frame {:.3} s after start", since_start(now));
        }
        if interactive && !self.interactive {
            self.interactive = true;
            eprintln!("startup: first screen to act on {:.3} s after start", since_start(now));
        }
        self.gap(now);
    }

    fn gap(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let ms = now.duration_since(last).as_secs_f32() * 1000.;
            if ms > self.longest_ms {
                self.longest_ms = ms;
                self.longest_at = since_start(now);
                // Each new longest wait past a tenth of a second is named as it happens, so a run
                // that never reaches the menu still says where the window stood still.
                if ms > 100. && !self.done {
                    eprintln!("startup: a wait of {ms:.0} ms between two frames, ending {:.1} s after start", self.longest_at);
                }
            }
        }
        self.last = Some(now);
        self.frames += 1;
    }

    /// The menu's first frame, drawn at `now`: the summary line, once.
    pub fn menu(&mut self, now: Instant) {
        if self.done {
            return;
        }
        self.gap(now);
        self.done = true;
        eprintln!(
            "startup: menu {:.3} s after start, {} frames, longest wait between two frames {:.0} ms (ending {:.1} s after start)",
            since_start(now),
            self.frames,
            self.longest_ms,
            self.longest_at
        );
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_longest_wait_is_the_largest_gap_up_to_the_menu() {
        let mut log = StartupLog::default();
        let t = Instant::now();
        log.frame(t, false);
        log.frame(t + Duration::from_millis(16), false);
        log.frame(t + Duration::from_millis(266), true);
        log.frame(t + Duration::from_millis(282), true);
        log.menu(t + Duration::from_millis(382));
        assert_eq!(log.frames, 5);
        assert!((log.longest_ms - 250.).abs() < 1., "{}", log.longest_ms);
        log.frame(t + Duration::from_millis(5000), true);
        assert!((log.longest_ms - 250.).abs() < 1., "frames after the menu do not count");
    }
}
