// Scoreboard keyboard and mouse input, `TabHold` hold-or-tap rule, and double-click details.
//
// Ports `src/scoreboard/input.js` (`HOLD`, `DOUBLE_CLICK`, `TabHold`, `ScoreboardInput`).
//
// Key input rules from the 2004 PC game (`ScriptCB_CheckPlayerListDone` and `ifs_teamstats`):
// - `Tab` in play (`TabHold`): during the first `0.5s` (`HOLD`), any frame where `Tab` is not
//   held marks the scoreboard as tapped (`tapped = true`). After `0.5s`, a held scoreboard
//   closes on the first frame without `Tab`, whereas a tapped scoreboard stays pinned until
//   `Tab` is pressed again (returning to held mode) and subsequently released.
// - Keyboard navigation (`ArrowUp`/`ArrowDown`, `PageUp`/`PageDown`, `ArrowLeft`/`ArrowRight`)
//   and table clicks (`Sort`, `Scroll`, `Row`) are queued in `self.pending` and applied once
//   per frame in `ScoreboardInput::update`, whereas button clicks (`Done`, `Back`, `Details`,
//   `Awards`) and double-clicking a row within `0.4s` (`DOUBLE_CLICK`) push immediate
//   `ScoreboardAction` entries.
// - `Enter` / `NumpadEnter` is the screen's accept: it presses what the pointer is on, as a
//   click. In the 2004 game's end table that is the highlighted button and nothing else, its
//   Back being DONE; here an accept with nothing under a pointer the player has moved, or from
//   a keyboard alone, is `ScoreboardAction::Confirm`, which is DONE on the end table (on a 2005
//   board, the page's own next step).

use std::collections::HashSet;

use super::model::{RowCursor, ScoreboardModel, SortMode};
use super::stats::ScoreboardPort;
use crate::shapes::W;

/// Seconds `Tab` must be held for the peek table to close on release (`HOLD`).
pub const HOLD: f64 = 0.5;

/// Maximum seconds between two clicks on the same row to open `DETAILS` (`DOUBLE_CLICK`).
pub const DOUBLE_CLICK: f64 = 0.4;

/// Hotspot target under the scoreboard cursor.
///
/// Returned by [`ClassicScoreboardView::hit`](super::view::ClassicScoreboardView::hit) for
/// column sort icons, scroll arrows, player rows, and bottom action buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScoreboardHitTarget {
    Sort { mode: SortMode, side: usize },
    Scroll { step: isize, side: usize },
    Row { side: usize, index: usize },
    Done,
    Back,
    Details,
    Awards,
    /// The 2005 network board's switch to the player list and to the team stats.
    Players,
    TeamStats,
}

impl ScoreboardHitTarget {
    /// Returns a compact hover key matching `ClassicView.update` (`"${kind}:${mode ?? step ?? ""}:${side ?? ""}"`).
    ///
    /// `ClassicScoreboardView` compares this key across frames to reset `hovered_at` whenever the
    /// pointer moves onto a new sort icon, scroll arrow, or button, driving the blink/pulse wave.
    pub fn hover_key(self) -> &'static str {
        match self {
            ScoreboardHitTarget::Sort {
                mode: SortMode::Kills,
                side: 1,
            } => "sort:0:1",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Kills,
                side: _,
            } => "sort:0:2",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Deaths,
                side: 1,
            } => "sort:1:1",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Deaths,
                side: _,
            } => "sort:1:2",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Points,
                side: 1,
            } => "sort:2:1",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Points,
                side: _,
            } => "sort:2:2",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Name,
                side: 1,
            } => "sort:3:1",
            ScoreboardHitTarget::Sort {
                mode: SortMode::Name,
                side: _,
            } => "sort:3:2",
            ScoreboardHitTarget::Scroll { step, side: 1 } if step < 0 => "scroll:-1:1",
            ScoreboardHitTarget::Scroll { step, side: _ } if step < 0 => "scroll:-1:2",
            ScoreboardHitTarget::Scroll { step: _, side: 1 } => "scroll:1:1",
            ScoreboardHitTarget::Scroll { step: _, side: _ } => "scroll:1:2",
            ScoreboardHitTarget::Row { side: 1, .. } => "row::1",
            ScoreboardHitTarget::Row { .. } => "row::2",
            ScoreboardHitTarget::Done => "done::",
            ScoreboardHitTarget::Back => "back::",
            ScoreboardHitTarget::Details => "details::",
            ScoreboardHitTarget::Awards => "awards::",
            ScoreboardHitTarget::Players => "players::",
            ScoreboardHitTarget::TeamStats => "teamstats::",
        }
    }
}

/// Immediate button action triggered inside `click` (`act(kind, detail)`).
///
/// Unlike row selection, column sorting, and arrow scrolling, which queue into `self.pending`
/// and execute on the next `update(dt)` tick, buttons and row double-clicks record a
/// `ScoreboardAction` immediately so `ScoreboardController` can trigger sounds or `port.restart()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScoreboardAction {
    Done,
    Back,
    Details,
    Awards,
    Players,
    TeamStats,
    /// `Enter` (or a 2005 pad's confirm) with no control to press: the 2005 board takes it as the
    /// page's own next step (DONE on its end table); the 2004 board as DONE on its end table and
    /// nothing elsewhere.
    Confirm,
    /// The player list key pressed on an open board: on a 2005 battle's end screens it turns
    /// between the team stats and the selected player's own, for the keyboard and pad.
    Turn,
}

/// `Tab` hold-or-tap state machine (`TabHold`, `ScriptCB_CheckPlayerListDone`).
///
/// For the first `0.5s` (`HOLD`), a frame without `Tab` held marks the list as tapped;
/// after `0.5s`, a held list closes on the first frame without `Tab`, whereas a tapped
/// list transitions back to held once `Tab` is pressed again.
#[derive(Clone, Copy, Debug, Default)]
pub struct TabHold {
    pub opened_at: f64,
    tapped: bool,
    /// `Tab` was held since the table opened (the 2005 rule closes it on the release after that).
    held_seen: bool,
}

impl TabHold {
    /// Starts tracking a freshly opened `Tab` peek table at `now`.
    pub fn start(&mut self, now: f64) {
        self.opened_at = now;
        self.tapped = false;
        self.held_seen = false;
    }

    /// The 2005 game's rule for one frame: the table shows while `Tab` is held, however short the press, and
    /// closes as soon as a frame comes with `Tab` up after it was held. A table opened some other way (a script) stays.
    pub fn step_held_only(&mut self, held: bool) -> bool {
        if held {
            self.held_seen = true;
            return false;
        }
        self.held_seen
    }

    /// Whether the peek table was tapped (`Tab` released within `HOLD` seconds of opening).
    #[inline]
    pub fn tapped(&self) -> bool {
        self.tapped
    }

    /// Evaluates one frame with whether `Tab` is currently `held` at `now`;
    /// returns `true` when the peek table should close this frame (`step`).
    pub fn step(&mut self, held: bool, now: f64) -> bool {
        // Within the initial 0.5-second window (`HOLD`), releasing `Tab` latches `tapped = true`
        // so the scoreboard stays pinned open instead of closing on key release.
        if now < self.opened_at + HOLD {
            if !held {
                self.tapped = true;
            }
            return false;
        }
        // Past 0.5 seconds, a continuously held `Tab` closes on the first frame `held` is false,
        // whereas a tapped scoreboard waits for `Tab` to be pressed again (`tapped = false`)
        // so the subsequent release closes it.
        if !self.tapped {
            return !held;
        }
        if held {
            self.tapped = false;
        }
        false
    }
}

/// Queued keyboard navigation or table hotspot interaction applied on the next `ScoreboardInput::update`.
/// Queued keyboard navigation or table hotspot interaction applied on the next `ScoreboardInput::update`.
///
/// Deferring table navigation (`Move`, `TurnPage`, `Flip`) and table clicks (`Target`) until
/// `ScoreboardInput::update` ensures all inputs within a frame are processed deterministically
/// in arrival order before recomputing `model.hover`.
#[derive(Clone, Copy, Debug)]
enum PendingScoreInput {
    /// Up (`-1`) or Down (`+1`) arrow key movement within the active team list.
    Move(isize),
    /// PageUp (`-1`) or PageDown (`+1`) jump across the visible window.
    TurnPage(isize),
    /// Left or Right arrow key switch to the opposing team's list at the same row.
    Flip,
    /// Deferred mouse click on a column sort header, scroll arrow, or player row.
    Target(ScoreboardHitTarget),
}

/// Record of the previous row click used to detect a second click within [`DOUBLE_CLICK`] (`0.4s`).
#[derive(Clone, Copy, Debug)]
struct LastClick {
    side: usize,
    index: usize,
    time: f64,
}

/// Scoreboard keyboard and mouse input handler (`ScoreboardInput`).
pub struct ScoreboardInput {
    pub width: f64,
    pub height: f64,
    /// Currently depressed key codes (`"Tab"`, etc.), tracked even while the scoreboard is closed.
    pub held: HashSet<String>,
    pending: Vec<PendingScoreInput>,
    pub time: f64,
    pub tab: TabHold,
    /// Cursor position in `1024xH` interface coordinates (warped to center on `reset()`).
    pub cursor: [f64; 2],
    /// The pointer has been moved since the board opened: only then does `Enter` press what is
    /// under it (it starts in the middle, where nothing was pointed at).
    moved: bool,
    last_click: Option<LastClick>,
    /// Immediate button actions queued by `click()` for `ScoreboardController` to execute.
    pub actions: Vec<ScoreboardAction>,
}

impl Default for ScoreboardInput {
    fn default() -> Self {
        Self::new(768.0)
    }
}

impl ScoreboardInput {
    /// Creates a new `ScoreboardInput` for interface dimensions `(1024, height)`.
    pub fn new(height: f64) -> Self {
        Self {
            width: W,
            height,
            held: HashSet::with_capacity(16),
            pending: Vec::with_capacity(16),
            time: 0.0,
            tab: TabHold::default(),
            cursor: [W / 2.0, height / 2.0],
            moved: false,
            last_click: None,
            actions: Vec::with_capacity(4),
        }
    }

    /// Updates the current interface height (`768` at 4:3, `624` at 16:9).
    #[inline]
    pub fn set_height(&mut self, height: f64) {
        self.height = height;
    }

    /// Resets pending inputs and centers the cursor when the scoreboard opens (`reset`).
    ///
    /// Note that `self.held` is intentionally preserved across `reset()` so the `Tab` key press
    /// that opened the peek scoreboard remains recorded as held for `TabHold::step`.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.actions.clear();
        self.last_click = None;
        self.cursor = [self.width / 2.0, self.height / 2.0];
        self.moved = false;
    }

    /// Processes a key press or release (`key`).
    ///
    /// Keys are tracked in `self.held` even while `active` or `act` is `false` so `Tab` held
    /// as the board opens is known. Returns `true` when the key is in `SWALLOW` (`Tab`, arrows,
    /// `PageUp`/`PageDown`, `Enter`/`NumpadEnter`) and swallowed by the scoreboard.
    pub fn key<F>(
        &mut self,
        code: &str,
        down: bool,
        repeat: bool,
        act: bool,
        active: bool,
        mut hit_fn: F,
    ) -> bool
    where
        F: FnMut(f64, f64) -> Option<ScoreboardHitTarget>,
    {
        if !down {
            self.held.remove(code);
            return false;
        }
        self.held.insert(code.to_string());
        if code == "Tab" {
            // A press let go before the next frame (a quick tap, a slow frame) still counts as held.
            self.tab.held_seen = true;
        }
        if !act || !active {
            return false;
        }
        match code {
            "ArrowUp" => self.pending.push(PendingScoreInput::Move(-1)),
            "ArrowDown" => self.pending.push(PendingScoreInput::Move(1)),
            "PageUp" => self.pending.push(PendingScoreInput::TurnPage(-1)),
            "PageDown" => self.pending.push(PendingScoreInput::TurnPage(1)),
            "ArrowLeft" | "ArrowRight" => self.pending.push(PendingScoreInput::Flip),
            // A non-repeat `Enter` presses what a moved pointer is on, else accepts.
            "Enter" | "NumpadEnter" if !repeat => {
                let (cx, cy) = (self.cursor[0], self.cursor[1]);
                if !self.moved || self.click(cx, cy, &mut hit_fn).is_none() {
                    self.actions.push(ScoreboardAction::Confirm);
                }
            }
            "Enter" | "NumpadEnter" => {}
            "Tab" if !repeat => self.actions.push(ScoreboardAction::Turn),
            _ => {}
        }
        matches!(
            code,
            "Tab"
                | "ArrowUp"
                | "ArrowDown"
                | "ArrowLeft"
                | "ArrowRight"
                | "PageUp"
                | "PageDown"
                | "Enter"
                | "NumpadEnter"
        )
    }

    /// Moves the cursor in interface coordinates (`move`).
    #[inline]
    pub fn move_cursor(&mut self, x: f64, y: f64) {
        let to = [x.clamp(0.0, self.width), y.clamp(0.0, self.height)];
        self.moved |= to != self.cursor;
        self.cursor = to;
    }

    /// Nudges the cursor by `(dx, dy)` in interface units (`nudge`).
    ///
    /// Used when the client pointer stays pointer-locked over the canvas and supplies relative
    /// `movementX` / `movementY` deltas scaled to interface units.
    #[inline]
    pub fn nudge(&mut self, dx: f64, dy: f64) {
        self.move_cursor(self.cursor[0] + dx, self.cursor[1] + dy);
    }

    /// Handles a mouse button press (`button`).
    ///
    /// Only the primary mouse button (`index == 0` on mousedown while `active`) triggers a click.
    pub fn button<F>(&mut self, index: u8, down: bool, active: bool, hit_fn: F) -> bool
    where
        F: FnMut(f64, f64) -> Option<ScoreboardHitTarget>,
    {
        if !down || !active || index != 0 {
            return false;
        }
        let (cx, cy) = (self.cursor[0], self.cursor[1]);
        self.click(cx, cy, hit_fn);
        true
    }

    /// Performs a left click at `(x, y)` against `hit_fn` (`click`).
    ///
    /// Clicking a row queues row selection and, if the same `(side, index)` was clicked less than
    /// [`DOUBLE_CLICK`] (`0.4s`) ago, clears `last_click` and pushes [`ScoreboardAction::Details`].
    pub fn click<F>(
        &mut self,
        x: f64,
        y: f64,
        mut hit_fn: F,
    ) -> Option<ScoreboardHitTarget>
    where
        F: FnMut(f64, f64) -> Option<ScoreboardHitTarget>,
    {
        let target = hit_fn(x, y)?;
        match target {
            // Clicking a player row selects it on the next frame and checks whether it completes
            // a 0.4-second (`DOUBLE_CLICK`) double-click on the identical `(side, index)` row.
            ScoreboardHitTarget::Row { side, index } => {
                let again = self
                    .last_click
                    .map(|last| {
                        last.side == side
                            && last.index == index
                            && self.time - last.time < DOUBLE_CLICK
                    })
                    .unwrap_or(false);
                self.last_click = if again {
                    None
                } else {
                    Some(LastClick {
                        side,
                        index,
                        time: self.time,
                    })
                };
                self.pending.push(PendingScoreInput::Target(target));
                if again {
                    self.actions.push(ScoreboardAction::Details);
                }
            }
            // Column header sort icons and up/down scroll arrows defer to `update(dt)` in FIFO order.
            ScoreboardHitTarget::Sort { .. } | ScoreboardHitTarget::Scroll { .. } => {
                self.pending.push(PendingScoreInput::Target(target));
            }
            ScoreboardHitTarget::Done => self.actions.push(ScoreboardAction::Done),
            ScoreboardHitTarget::Back => self.actions.push(ScoreboardAction::Back),
            ScoreboardHitTarget::Details => self.actions.push(ScoreboardAction::Details),
            ScoreboardHitTarget::Awards => self.actions.push(ScoreboardAction::Awards),
            ScoreboardHitTarget::Players => self.actions.push(ScoreboardAction::Players),
            ScoreboardHitTarget::TeamStats => self.actions.push(ScoreboardAction::TeamStats),
        }
        Some(target)
    }

    /// Applies queued presses and updates `model.hover` once per frame (`update`).
    ///
    /// Drains `self.pending` in FIFO order (calling `model.touch()` on each input to reset the
    /// 30s end-of-match idle timer) and then refreshes `model.hover` from the cursor position.
    pub fn update<F>(
        &mut self,
        dt: f64,
        model: &mut ScoreboardModel,
        port: &dyn ScoreboardPort,
        mut hit_fn: F,
    ) where
        F: FnMut(&ScoreboardModel, f64, f64) -> Option<ScoreboardHitTarget>,
    {
        self.time += dt;
        for idx in 0..self.pending.len() {
            if !model.is_open() {
                break;
            }
            model.touch();
            match self.pending[idx] {
                PendingScoreInput::Move(step) => {
                    model.move_selection(step);
                }
                PendingScoreInput::TurnPage(step) => {
                    model.turn_page(step);
                }
                PendingScoreInput::Flip => {
                    model.flip();
                }
                PendingScoreInput::Target(ScoreboardHitTarget::Sort { mode, .. }) => {
                    model.sort_by(mode, port);
                }
                PendingScoreInput::Target(ScoreboardHitTarget::Scroll { step, .. }) => {
                    model.scroll(step);
                }
                PendingScoreInput::Target(ScoreboardHitTarget::Row { side, index }) => {
                    model.select(side, index);
                }
                _ => {}
            }
        }
        self.pending.clear();

        // Re-evaluate the hotspot under the cursor after applying queued scroll/sort changes
        // so `model.hover` (`listbox_hilight`) tracks the row currently beneath the pointer.
        let under = if model.is_open() {
            hit_fn(model, self.cursor[0], self.cursor[1])
        } else {
            None
        };
        model.hover = match under {
            Some(ScoreboardHitTarget::Row { side, index }) => Some(RowCursor { side, index }),
            _ => None,
        };
    }
}
