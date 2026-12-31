//! The Enhanced sound stage after a preparation the system ended.
//!
//! The Enhanced sound is the hungriest part of a preparation. The tools plan it within the memory
//! free (`tools/zero_memory.py`), but a computer can still run short (the player starts a game
//! beside it, a memory daemon judges by pressure), and a system that ends the app for memory ends
//! this client with it: nothing here sees the stage fail. So while the stage runs, a record in the
//! user data folder says so ([`Mark`]). A pause restores the previous record. A stage that ends
//! by itself clears it. After a system kill the next preparation runs at half the recorded width
//! ([`peek`], passed to the tools as `BFE_SOUND_WIDTH`). Below [`FLOOR`] the game uses Classic
//! sound and YOUR GAME CONTENT offers to add Enhanced Sound later.

use std::path::{Path, PathBuf};

/// The record's name in the user data folder.
pub const FILE: &str = "sound-stage.json";
/// The variable the tools read the stage's width from.
pub const WIDTH_ENV: &str = "BFE_SOUND_WIDTH";
/// The narrowest width the stage is tried at: three runs the system ended (full, half, quarter)
/// and the next one leaves the Enhanced sound out.
pub const FLOOR: f64 = 0.25;
/// What the preparing screen says when the Enhanced sound was left out for this reason.
pub const LEFT_OUT: &str = "This computer ran out of free memory while it made the Enhanced sound, so the game uses the Classic sound for now. Everything else is prepared as usual. You can add the Enhanced sound later from YOUR GAME CONTENT.";

/// What the preparing screen says when the Enhanced sound was left out because the last sound
/// stage ran far past its time or stopped reporting, and was closed or cancelled meanwhile.
pub const LEFT_OUT_SLOW: &str = "The Enhanced sound took far too long on this computer last time, so the game uses the Classic sound for now. Everything else is prepared as usual. You can add the Enhanced sound later from YOUR GAME CONTENT.";

#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    width: f64,
    /// The stage ran far past its time or stopped reporting, and the app was closed or the
    /// preparation cancelled meanwhile: the next preparation leaves the Enhanced sound out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    slow: bool,
}

/// What the next preparation does with the Enhanced sound stage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    /// Run it at this share of its usual width (1 after a stage that ended normally).
    Width(f64),
    /// Leave the Enhanced sound out for now.
    LeaveOut,
    /// Leave the Enhanced sound out for now: the last stage was far too slow on this computer.
    TooSlow,
}

/// Reads and removes the record a stage left: none (or one this client cannot read) is the full
/// width; one is half its width, or [`Next::LeaveOut`] below [`FLOOR`].
pub fn next(user_data: &Path) -> Next {
    let result = peek(user_data);
    let _ = std::fs::remove_file(user_data.join(FILE));
    result
}

/// The menu may pause before reaching sound. Keep the backoff until a stage actually starts.
pub fn peek(user_data: &Path) -> Next {
    let Ok(text) = std::fs::read_to_string(user_data.join(FILE)) else {
        return Next::Width(1.);
    };
    match serde_json::from_str::<Record>(&text) {
        Ok(record) if record.slow => Next::TooSlow,
        Ok(record) if record.width.is_finite() && record.width > 0. => {
            let width = (record.width / 2.).min(1.);
            if width < FLOOR {
                Next::LeaveOut
            } else {
                Next::Width(width)
            }
        }
        _ => Next::Width(1.),
    }
}

/// A running stage temporarily replaces the last interrupted stage's record.
#[derive(Debug, Default)]
pub struct Mark {
    path: Option<PathBuf>,
    width: f64,
    written: bool,
    previous: Option<Vec<u8>>,
    /// The stage was judged far too slow ([`Mark::slow`]): its record outlives a cancel or the
    /// app closing.
    slow: bool,
}

impl Mark {
    /// The mark of a preparation whose sound stage runs at `width`; nothing is written yet.
    pub fn new(user_data: &Path, width: f64) -> Self {
        Self { path: Some(user_data.join(FILE)), width, written: false, previous: None, slow: false }
    }

    fn write(&mut self) -> bool {
        let Some(path) = &self.path else { return false };
        if !self.written {
            self.previous = std::fs::read(path).ok();
        }
        serde_json::to_vec(&Record { width: self.width, slow: self.slow })
            .is_ok_and(|body| std::fs::write(path, body).is_ok())
    }

    /// Writes the record once a sound step has started (the stage is running). A battle made at this
    /// width shows that it works: a pause then leaves no record of an earlier stage's end.
    pub fn started(&mut self, steps: &[bfe_desktop::prepare::PrepareStep]) {
        if self.written && steps.iter().any(|s| s.id.starts_with("audio:") && s.status == "done" && !s.cached) {
            self.previous = None;
        }
        if self.written || !steps.iter().any(is_running_sound) {
            return;
        }
        self.written = self.write();
    }

    /// The running sound stage is far past its time or stopped reporting: if the player now
    /// cancels or closes the app, the next preparation leaves the Enhanced sound out instead of
    /// walking into the same wall. A stage that still ends by itself removes the record.
    pub fn slow(&mut self, steps: &[bfe_desktop::prepare::PrepareStep]) {
        if self.slow || !steps.iter().any(is_running_sound) {
            return;
        }
        self.slow = true;
        self.written = self.write();
    }

    /// The preparation ended by itself (done or failed) with this client watching: no record.
    pub fn finish(&mut self) {
        self.slow = false;
        self.previous = None;
        self.stop();
    }

    /// A pause preserves the prior backoff unless the new stage was far too slow.
    pub fn stop(&mut self) {
        if self.slow {
            return;
        }
        if std::mem::take(&mut self.written) {
            if let Some(path) = &self.path {
                if let Some(previous) = self.previous.take() {
                    let _ = std::fs::write(path, previous);
                } else {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        self.stop();
    }
}

fn is_running_sound(step: &bfe_desktop::prepare::PrepareStep) -> bool {
    step.id.starts_with("audio:") && matches!(step.status.as_str(), "running" | "start" | "started")
}

/// Whether a preparation that did not finish failed only in its Enhanced sound steps: the rest
/// can play with the Classic sound.
pub fn only_sound_failed(steps: &[bfe_desktop::prepare::PrepareStep]) -> bool {
    let failed = || steps.iter().filter(|step| step.status == "failed");
    failed().next().is_some() && failed().all(|step| step.id.starts_with("audio:"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_desktop::prepare::PrepareStep;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bfe-sound-stage-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn step(id: &str, status: &str) -> PrepareStep {
        serde_json::from_value(serde_json::json!({"key": id, "status": status})).unwrap()
    }

    #[test]
    fn a_stage_the_system_ended_runs_at_half_width_then_leaves_the_sound_out() {
        let dir = Scratch::new("ended");
        assert_eq!(next(dir.path()), Next::Width(1.));
        let mut width = 1.;
        for expected in [Next::Width(0.5), Next::Width(0.25), Next::LeaveOut] {
            let mut mark = Mark::new(dir.path(), width);
            mark.started(&[step("map:kam1", "done"), step("audio:tat2gcw", "running")]);
            // The system ends the app: nothing runs the mark's drop.
            std::mem::forget(mark);
            let next = next(dir.path());
            assert_eq!(next, expected);
            if let Next::Width(w) = next {
                width = w;
            }
        }
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn pausing_a_narrower_stage_keeps_its_backoff_until_it_finishes() {
        let dir = Scratch::new("pause");
        let running = [step("audio:kam1cw", "running")];
        std::fs::write(dir.path().join(FILE), br#"{"width":1.0}"#).unwrap();
        assert_eq!(peek(dir.path()), Next::Width(0.5));
        {
            let mut mark = Mark::new(dir.path(), 0.5);
            mark.started(&running);
            assert_eq!(peek(dir.path()), Next::Width(0.25));
        }
        assert_eq!(peek(dir.path()), Next::Width(0.5));
        // A battle from an earlier run says nothing about this width; one made now does.
        let mut kept = step("audio:geo1cw", "done");
        kept.cached = true;
        for (made, after) in [(kept.clone(), 0.5), (step("audio:geo1cw", "done"), 1.)] {
            let mut mark = Mark::new(dir.path(), 0.5);
            mark.started(&running);
            mark.started(&[made, running[0].clone()]);
            drop(mark);
            assert_eq!(peek(dir.path()), Next::Width(after));
        }
        std::fs::write(dir.path().join(FILE), br#"{"width":1.0}"#).unwrap();
        let mut resumed = Mark::new(dir.path(), 0.5);
        resumed.started(&running);
        resumed.finish();
        assert_eq!(peek(dir.path()), Next::Width(1.));
    }

    #[test]
    fn a_stage_that_ends_or_closes_normally_leaves_no_record() {
        let dir = Scratch::new("normal");
        let mut mark = Mark::new(dir.path(), 1.);
        mark.started(&[step("audio:kam1cw", "running")]);
        assert!(dir.path().join(FILE).exists());
        mark.finish();
        assert!(!dir.path().join(FILE).exists());
        {
            let mut closing = Mark::new(dir.path(), 0.5);
            closing.started(&[step("audio:kam1cw", "running")]);
        }
        assert_eq!(next(dir.path()), Next::Width(1.));
    }

    #[test]
    fn a_stage_far_too_slow_that_is_stopped_leaves_the_sound_out_next_time() {
        let dir = Scratch::new("slow");
        let running = [step("map:kam1", "done"), step("audio:kam1cw", "running")];
        // Slow, then cancelled (or the app closed): the record stays and says so.
        let mut mark = Mark::new(dir.path(), 1.);
        mark.started(&running);
        mark.slow(&running);
        mark.stop();
        drop(mark);
        assert_eq!(peek(dir.path()), Next::TooSlow);
        assert_eq!(next(dir.path()), Next::TooSlow);
        assert!(!dir.path().join(FILE).exists());
        // Slow but the stage then ended by itself: no record.
        let mut mark = Mark::new(dir.path(), 1.);
        mark.started(&running);
        mark.slow(&running);
        mark.finish();
        assert_eq!(peek(dir.path()), Next::Width(1.));
        assert_eq!(next(dir.path()), Next::Width(1.));
        // Slow outside the sound stage (a map overran): nothing about the sound.
        let mut mark = Mark::new(dir.path(), 1.);
        mark.slow(&[step("map:kam1", "running")]);
        drop(mark);
        assert_eq!(next(dir.path()), Next::Width(1.));
    }

    #[test]
    fn nothing_is_written_before_the_sound_stage_starts() {
        let dir = Scratch::new("before");
        let mark = Mark::new(dir.path(), 1.);
        let mut mark = mark;
        mark.started(&[step("map:kam1", "running"), step("audio:kam1cw", "pending")]);
        std::mem::forget(mark);
        assert_eq!(next(dir.path()), Next::Width(1.));
    }

    #[test]
    fn an_unreadable_record_counts_as_none() {
        let dir = Scratch::new("unreadable");
        std::fs::write(dir.path().join(FILE), b"{\"width\": \"wide\"}").unwrap();
        assert_eq!(next(dir.path()), Next::Width(1.));
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn only_failed_sound_steps_let_the_game_play_without_them() {
        assert!(only_sound_failed(&[step("map:kam1", "done"), step("audio:kam1cw", "failed")]));
        assert!(!only_sound_failed(&[step("map:kam1", "failed"), step("audio:kam1cw", "failed")]));
        assert!(!only_sound_failed(&[step("map:kam1", "done")]));
    }
}
