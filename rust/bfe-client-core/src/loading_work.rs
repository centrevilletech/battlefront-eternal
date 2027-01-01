//! Cold scene admission cooperates with the window's frame loop. Numerical
//! gameplay stays on its world thread; GL objects stay on the event thread.
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll, Wake, Waker},
};

struct Noop;
impl Wake for Noop {
    fn wake(self: Arc<Self>) {}
}

pub fn poll<T>(future: Pin<&mut dyn Future<Output = T>>) -> Poll<T> {
    static WAKER: OnceLock<Waker> = OnceLock::new();
    let waker = WAKER.get_or_init(|| Waker::from(Arc::new(Noop)));
    future.poll(&mut Context::from_waker(waker))
}

/// Legacy synchronous hosts drive the same admission steps to completion.
/// The standalone window instead polls once between loading-screen frames.
pub fn finish<T>(future: impl Future<Output = T>) -> T {
    let mut future = Box::pin(future);
    loop {
        if let Poll::Ready(value) = poll(future.as_mut()) {
            return value;
        }
    }
}

/// Yields to the window for one frame. The window logs a step that held it
/// too long with the place it resumed from (`resumed_at`). One of the earlier
/// build's own yield points (see `ledger`).
#[track_caller]
pub fn frame() -> Frame {
    note(true);
    suspend()
}

#[track_caller]
fn suspend() -> Frame {
    Frame { yielded: false, at: std::panic::Location::caller() }
}

pub struct Frame {
    yielded: bool,
    at: &'static std::panic::Location<'static>,
}

impl Future for Frame {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.yielded {
            RESUMED.with(|r| r.set(Some(self.at)));
            Poll::Ready(())
        } else {
            self.yielded = true;
            SUSPENDED.with(|r| r.set(Some(self.at)));
            Poll::Pending
        }
    }
}

thread_local! {
    static RESUMED: std::cell::Cell<Option<&'static std::panic::Location<'static>>> = const { std::cell::Cell::new(None) };
    static SUSPENDED: std::cell::Cell<Option<&'static std::panic::Location<'static>>> = const { std::cell::Cell::new(None) };
}

/// The clock the window's pacing reads (deadlines, the ledger's work, the frame's own times). A test
/// holds it: from then on it moves only by what the test's work says it took (`pass`), so the pacing
/// is checked to the millisecond however fast or loaded the machine running the test is.
pub mod clock {
    use std::time::Instant;

    #[cfg(any(test, feature = "test-support"))]
    thread_local! {
        static HELD: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }

    /// Now, on this thread's pacing clock.
    pub fn now() -> Instant {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(at) = HELD.with(std::cell::Cell::get) {
            return at;
        }
        Instant::now()
    }

    /// From here until the guard drops, this thread's pacing clock moves only by `pass`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold() -> Held {
        HELD.with(|held| held.set(Some(Instant::now())));
        Held(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub struct Held(());

    #[cfg(any(test, feature = "test-support"))]
    impl Drop for Held {
        fn drop(&mut self) {
            HELD.with(|held| held.set(None));
        }
    }

    /// Work that takes `took`: a held clock moves on by exactly that, the real one is waited out.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pass(took: std::time::Duration) {
        let held = HELD.with(|held| {
            let at = held.get().map(|at| at + took);
            held.set(at);
            at.is_some()
        });
        if !held {
            std::thread::sleep(took);
        }
    }
}

thread_local! {
    /// When the window's loading frame must stop its display steps to draw.
    /// One deadline for the whole frame, so loops inside loops share it; none
    /// outside the window's frames (`finish` runs a load straight through).
    static DEADLINE: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// Sets the end of this frame's display steps (`None`: no frame is waiting).
/// The guard puts back what was set before, also when a step fails.
pub fn deadline(at: Option<std::time::Instant>) -> DeadlineGuard {
    DeadlineGuard(DEADLINE.with(|d| d.replace(at)))
}

pub struct DeadlineGuard(Option<std::time::Instant>);
impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        DEADLINE.with(|d| d.set(self.0));
    }
}

pub(crate) fn paced() -> bool {
    DEADLINE.with(|d| d.get()).is_some()
}

/// Whether this frame's time for display steps is used up.
fn spent() -> bool {
    DEADLINE.with(|d| d.get()).is_some_and(|at| clock::now() >= at)
}

/// Maximum uninterrupted work between pictures, at the next safe checkpoint.
/// A slow machine can run out of loading movie before the first upload.
/// Keep its window pumping events even when no movie time remains to spend.
pub const MAX_DISPLAY_SLICE: f64 = 0.250;

/// Yield when the window has used its budget and either the timeline can
/// afford a picture or we have reached the responsiveness limit. Synchronous
/// tools have no window deadline.
#[track_caller]
pub fn checkpoint() -> Tick {
    note(false);
    let split = spent() && (LEDGER.with(|l| l.get().frame_work >= MAX_DISPLAY_SLICE) || ledger::split_if_spare());
    // suspend() called here directly, so it records the caller's place.
    Tick { frame: if split { Some(suspend()) } else { None } }
}

/// A loop's share of the window: `tick().await` is one of the earlier build's
/// own yield points (its loops gave the window a frame after a slice of work).
pub struct Budget(());

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

impl Budget {
    pub fn new() -> Self {
        Self(())
    }
    #[track_caller]
    pub fn tick(&mut self) -> Tick {
        note(true);
        Tick { frame: if spent() { Some(suspend()) } else { None } }
    }
}

/// The earlier build's frame budget: it ended a loading frame at one of its
/// own yield points (`frame`, `Budget::tick`) once this much work had run in
/// the frame, or when the work waited on another thread.
const EARLIER_FRAME: f64 = 0.010;

/// When a frame may end inside one of the earlier build's steps. Each such
/// frame costs the load its drawing, presenting and waiting for the display,
/// time the earlier build did not lose. Where the work still to come is not
/// known, the window ends frames only at the earlier build's own yield points,
/// as that build did, and finishes no later. Where a loop knows its items
/// (`Known`), a frame may end inside it while the time left of the fixed
/// length still covers that frame, the items left at the time measured per
/// item, and the hand-over: smooth where there is time to spare, on time
/// always. The counts are for the log.
#[derive(Clone, Copy)]
struct Ledger {
    /// When the work last passed a yield point (none between polls).
    mark: Option<std::time::Instant>,
    /// Work since the earlier build would last have ended a frame (seconds).
    work: f64,
    /// Work since the window last ended a frame (seconds).
    frame_work: f64,
    /// All display work of this load so far (seconds).
    total: f64,
    /// Frames the earlier build would have ended (at its own yield points,
    /// once its 10 ms had run), frames the window ended, and how many of
    /// those inside an earlier build's step, out of the time to spare.
    earlier: u32,
    mine: u32,
    spared: u32,
    window: Option<Window>,
    known: Option<Items>,
}

/// What the window measured for this frame.
#[derive(Clone, Copy)]
struct Window {
    /// When the loading screen's fixed length ends.
    ends: std::time::Instant,
    /// What one frame costs the load: drawing, presenting, waiting (seconds).
    cost: f64,
    /// Kept for the hand-over's own frames (seconds).
    reserve: f64,
}

/// A loop's items: how many are left, and the work measured on those done;
/// the catalog builds still to come, and the longest catalog build the
/// load has measured (the render core's count and time; the
/// lamp rebuild builds only catalog programs).
#[derive(Clone, Copy)]
struct Items {
    left: u32,
    done: u32,
    /// `total` when item one started and when the latest one did.
    from: f64,
    last: Option<f64>,
    /// The longest item so far (seconds).
    longest: f64,
    builds_left: u32,
    /// The core's build count at the latest item's start.
    built: Option<u32>,
    longest_build: f64,
}

impl Items {
    /// The work still to do, never less than the load has measured: each
    /// program build still to come at the longest build so far (cheap items
    /// first do not hide costly ones after them), the items left (the one
    /// under way counted whole) at the time measured per item, and one
    /// longest item more. Unknown before an item has been measured.
    fn work_left(&self) -> Option<f64> {
        let last = self.last?;
        if self.done == 0 {
            return None;
        }
        Some(
            f64::from(self.builds_left) * self.longest_build
                + f64::from(self.left) * (last - self.from) / f64::from(self.done)
                + self.longest,
        )
    }
}

const OPEN: Ledger =
    Ledger { mark: None, work: 0., frame_work: 0., total: 0., earlier: 0, mine: 0, spared: 0, window: None, known: None };

thread_local! {
    static LEDGER: std::cell::Cell<Ledger> = const { std::cell::Cell::new(OPEN) };
}

/// The work reached a yield point; `earlier`: one of the earlier build's own.
fn note(earlier: bool) {
    LEDGER.with(|cell| {
        let mut ledger = cell.get();
        let now = clock::now();
        if let Some(mark) = ledger.mark {
            let ran = now.saturating_duration_since(mark).as_secs_f64();
            ledger.work += ran;
            ledger.frame_work += ran;
            ledger.total += ran;
        }
        ledger.mark = Some(now);
        if earlier && ledger.work >= EARLIER_FRAME {
            ledger.earlier = ledger.earlier.saturating_add(1);
            ledger.work = 0.;
        }
        cell.set(ledger);
    });
}

/// How many frames `spare` seconds pay for at `cost` each.
pub(crate) fn frames_paid(spare: f64, cost: f64) -> u32 {
    if spare.is_nan() || spare <= 0. {
        return 0;
    }
    (spare / cost.max(0.001)).floor().min(f64::from(u32::MAX)) as u32
}

/// Whether a frame may end, out of the time to spare, after `frame_work` of
/// this frame's work, with `work_left` still to do and `spare` seconds over
/// it: one frame must be paid for, and what the spare pays for is spread
/// evenly over the work left, so the frames do not run out before the work.
pub(crate) fn spare_frame(spare: f64, cost: f64, frame_work: f64, work_left: f64) -> bool {
    let frames = frames_paid(spare, cost);
    frames >= 1 && frame_work >= work_left / (f64::from(frames) + 1.)
}

pub mod ledger {
    use super::{Items, Window, LEDGER, OPEN};

    /// A new load: nothing counted, no limit until the window sets one.
    pub fn begin() {
        LEDGER.with(|cell| cell.set(OPEN));
    }
    /// The window's frame: `left` seconds of the fixed length to run, a frame
    /// costing `cost`, `reserve` kept for the hand-over. No fixed length
    /// (`left` infinite): no limit.
    pub fn window(left: f64, cost: f64, reserve: f64) {
        LEDGER.with(|cell| {
            let mut ledger = cell.get();
            let now = super::clock::now();
            ledger.window = std::time::Duration::try_from_secs_f64(left.max(0.)).ok().and_then(|left| now.checked_add(left)).map(|ends| Window { ends, cost, reserve });
            cell.set(ledger);
        });
    }
    /// The window polls the display steps: work runs from now.
    pub fn poll_starts() {
        LEDGER.with(|cell| {
            let mut ledger = cell.get();
            ledger.mark = Some(super::clock::now());
            cell.set(ledger);
        });
    }
    /// The window ends a frame of display work (its deadline passed).
    pub fn frame_ended() {
        LEDGER.with(|cell| {
            let mut ledger = cell.get();
            ledger.mine = ledger.mine.saturating_add(1);
            ledger.frame_work = 0.;
            ledger.mark = None;
            cell.set(ledger);
        });
    }
    /// The steps wait on another thread: the earlier build ended its frame
    /// there too, so neither counts it.
    pub fn waited() {
        LEDGER.with(|cell| {
            let mut ledger = cell.get();
            ledger.work = 0.;
            ledger.frame_work = 0.;
            ledger.mark = None;
            cell.set(ledger);
        });
    }
    /// Whether a frame may end now inside one of the earlier build's steps.
    pub(crate) fn may_split() -> bool {
        LEDGER.with(|cell| {
            let ledger = cell.get();
            let Some(window) = ledger.window else { return true };
            let Some(work_left) = ledger.known.and_then(|items| items.work_left()) else { return false };
            let spare = window.ends.saturating_duration_since(super::clock::now()).as_secs_f64() - work_left - window.reserve;
            super::spare_frame(spare, window.cost, ledger.frame_work, work_left)
        })
    }
    /// Only extra pictures paid for by the loading movie count as spare.
    pub(crate) fn split_if_spare() -> bool {
        if !may_split() {
            return false;
        }
        LEDGER.with(|cell| {
            let mut ledger = cell.get();
            ledger.spared = ledger.spared.saturating_add(1);
            cell.set(ledger);
        });
        true
    }
    /// Frames ended by the window, by the earlier build, and out of the time
    /// to spare, for the log.
    pub fn counts() -> (u32, u32, u32) {
        LEDGER.with(|cell| {
            let ledger = cell.get();
            (ledger.mine, ledger.earlier, ledger.spared)
        })
    }

    /// A loop that knows how many items it has and how many programs they
    /// will build: while it runs, the work left is known (`item` at each
    /// item's start, with the render core's `program_builds`). Dropped:
    /// unknown again.
    pub struct Known(());

    impl Known {
        pub fn new(left: u32, builds: u32) -> Self {
            LEDGER.with(|cell| {
                let mut ledger = cell.get();
                ledger.known = Some(Items {
                    left,
                    done: 0,
                    from: 0.,
                    last: None,
                    longest: 0.,
                    builds_left: builds,
                    built: None,
                    longest_build: 0.,
                });
                cell.set(ledger);
            });
            Self(())
        }
        /// The next item starts (the one before, if any, is done); `builds`:
        /// the programs built so far and the longest build (seconds).
        pub fn item(&mut self, (builds, longest_build): (u32, f64)) {
            super::note(false);
            LEDGER.with(|cell| {
                let mut ledger = cell.get();
                let total = ledger.total;
                if let Some(items) = &mut ledger.known {
                    if let Some(built) = items.built {
                        items.builds_left = items.builds_left.saturating_sub(builds.saturating_sub(built));
                    }
                    items.built = Some(builds);
                    items.longest_build = longest_build;
                    match items.last {
                        None => items.from = total,
                        Some(last) => {
                            items.done = items.done.saturating_add(1);
                            items.left = items.left.saturating_sub(1);
                            items.longest = items.longest.max(total - last);
                        }
                    }
                    items.last = Some(total);
                }
                cell.set(ledger);
            });
        }
    }

    impl Drop for Known {
        fn drop(&mut self) {
            LEDGER.with(|cell| {
                let mut ledger = cell.get();
                ledger.known = None;
                cell.set(ledger);
            });
        }
    }
}

pub struct Tick {
    frame: Option<Frame>,
}

/// Ready with whether it yielded (the window drew in between, so GL state
/// caches must be reset).
impl Future for Tick {
    type Output = bool;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let Some(frame) = self.frame.as_mut() else { return Poll::Ready(false) };
        match Pin::new(frame).poll(cx) {
            Poll::Ready(()) => Poll::Ready(true),
            Poll::Pending => Poll::Pending,
        }
    }
}

thread_local! {
    static IDLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Yields to the window for one frame while waiting on another thread, so
/// the window does not spend the rest of its frame budget polling again.
#[track_caller]
pub fn idle() -> Frame {
    IDLE.with(|i| i.set(true));
    suspend()
}

/// Waits for a background loading thread, yielding to the window between
/// frames while inside a paced loading frame and joining directly in
/// synchronous callers (`finish`).
pub(crate) async fn wait_thread<T>(
    handle: std::thread::JoinHandle<Result<T, String>>,
) -> Result<T, String> {
    if paced() {
        while !handle.is_finished() {
            idle().await;
        }
    }
    handle
        .join()
        .map_err(|_| "background loading thread stopped".to_string())?
}

/// Whether the last step ended waiting (`idle`); clears the mark.
pub fn take_idle() -> bool {
    IDLE.with(|i| i.replace(false))
}

/// Where the last step started: the frame() it resumed from, or "start".
pub fn resumed_at() -> String {
    RESUMED.with(|r| r.get()).map_or_else(|| "start".into(), |at| format!("{}:{}", at.file(), at.line()))
}

/// Where the last step ended: the frame() it yielded at, or "end".
pub fn suspended_at() -> String {
    SUSPENDED.with(|r| r.take()).map_or_else(|| "end".into(), |at| format!("{}:{}", at.file(), at.line()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admission_yields_to_two_distinct_window_frames() {
        let mut future = Box::pin(async {
            frame().await;
            frame().await;
            7
        });
        assert!(poll(future.as_mut()).is_pending());
        assert!(poll(future.as_mut()).is_pending());
        assert_eq!(poll(future.as_mut()), Poll::Ready(7));
    }
    #[test]
    fn a_budget_yields_only_once_the_frame_is_spent() {
        // On a held pacing clock, so no pause of the machine's own spends the 20 ms.
        let _clock = clock::hold();
        let mut future = Box::pin(async {
            let mut budget = Budget::new();
            assert!(!budget.tick().await);
            clock::pass(std::time::Duration::from_millis(30));
            assert!(budget.tick().await);
            assert!(!budget.tick().await);
        });
        let soon = || Some(clock::now() + std::time::Duration::from_millis(20));
        {
            let _frame = deadline(soon());
            assert!(poll(future.as_mut()).is_pending());
        }
        let _frame = deadline(soon());
        assert_eq!(poll(future.as_mut()), Poll::Ready(()));
    }

    #[test]
    fn nested_loops_share_one_frame_and_a_straight_load_never_yields() {
        // An inner loop that starts late in the frame has no slice of its own.
        // On a held pacing clock: the 2 ms frames and 4 ms items exactly.
        let _clock = clock::hold();
        let work = || async {
            let mut outer = Budget::new();
            let mut yields = 0;
            for _ in 0..3 {
                if outer.tick().await {
                    yields += 1;
                }
                let mut inner = Budget::new();
                clock::pass(std::time::Duration::from_millis(4));
                if inner.tick().await {
                    yields += 1;
                }
            }
            yields
        };
        let mut future = Box::pin(work());
        let mut polls = 0;
        let yields = loop {
            polls += 1;
            let _frame = deadline(Some(clock::now() + std::time::Duration::from_millis(2)));
            if let Poll::Ready(yields) = poll(future.as_mut()) {
                break yields;
            }
        };
        assert_eq!((yields, polls), (3, 4));
        // Outside a window frame (`finish`) nothing yields at all.
        assert_eq!(finish(work()), 0);
        let mut future = Box::pin(work());
        assert_eq!(poll(future.as_mut()), Poll::Ready(0));
    }

    #[test]
    fn the_ledger_counts_the_earlier_builds_frames_at_its_own_yield_points_only() {
        let _clock = clock::hold();
        ledger::begin();
        ledger::poll_starts();
        // 12 ms of work passing only loading-step checkpoints: the earlier
        // build drew nothing there.
        clock::pass(std::time::Duration::from_millis(12));
        note(false);
        assert_eq!(ledger::counts(), (0, 0, 0));
        // At one of its own yield points with 10 ms or more done, it drew.
        note(true);
        assert_eq!(ledger::counts(), (0, 1, 0));
        // No fixed length: no limit.
        assert!(ledger::may_split());
        // With a fixed length and the work left unknown, no frame ends inside
        // an earlier build's step, however much time is left.
        ledger::window(100., 0.01, 0.05);
        assert!(!ledger::may_split());
        ledger::frame_ended();
        // A wait on another thread ends both frames; neither counts.
        ledger::poll_starts();
        clock::pass(std::time::Duration::from_millis(12));
        ledger::waited();
        ledger::poll_starts();
        note(true);
        assert_eq!(ledger::counts(), (1, 1, 0));
    }

    #[test]
    fn a_loop_that_knows_its_items_spends_frames_only_out_of_the_time_left_over_them() {
        let _clock = clock::hold();
        ledger::begin();
        ledger::window(100., 0.001, 0.);
        ledger::poll_starts();
        let mut known = ledger::Known::new(4, 0);
        known.item((0, 0.));
        // Nothing measured yet: the work left is unknown.
        assert!(!ledger::may_split());
        clock::pass(std::time::Duration::from_millis(5));
        known.item((0, 0.));
        // One 5 ms item done, three left (the one under way counted whole) and
        // one longest more: 20 ms, against 100 s left.
        assert!(ledger::may_split());
        // 10 ms left: not enough for the items left.
        ledger::window(0.01, 0.001, 0.);
        assert!(!ledger::may_split());
        // The loop over: unknown again.
        drop(known);
        ledger::window(100., 0.001, 0.);
        assert!(!ledger::may_split());
        ledger::begin();
    }

    #[test]
    fn cheap_items_first_do_not_hide_the_program_builds_still_to_come() {
        // On a held pacing clock: a 2 ms item stays 2 ms, however loaded the machine.
        let _clock = clock::hold();
        ledger::begin();
        ledger::window(0.3, 0.001, 0.);
        ledger::poll_starts();
        // Four items, two of which will build a program; the load's longest
        // build so far took 0.2 s.
        let mut known = ledger::Known::new(4, 2);
        known.item((10, 0.2));
        clock::pass(std::time::Duration::from_millis(2));
        known.item((10, 0.2));
        // One 2 ms item done: by the items alone 10 ms would be left, but the
        // two builds to come take up to 0.4 s, more than the 0.3 s left.
        assert!(!ledger::may_split());
        // Both built: the work left is the items' again.
        clock::pass(std::time::Duration::from_millis(2));
        known.item((12, 0.2));
        assert!(ledger::may_split());
        drop(known);
        ledger::begin();
    }

    #[test]
    fn the_time_to_spare_pays_for_frames_spread_over_the_work_left() {
        assert_eq!(frames_paid(0.5, 0.125), 4);
        assert_eq!(frames_paid(0., 0.125), 0);
        assert_eq!(frames_paid(-1., 0.125), 0);
        assert_eq!(frames_paid(f64::NAN, 0.125), 0);
        // A cost not measured yet counts as a millisecond.
        assert!(frames_paid(0.5, 0.) >= 499);
        // Four frames paid for: each of the five pieces carries a fifth of
        // the second of work left.
        assert!(!spare_frame(0.5, 0.125, 0.1, 1.));
        assert!(spare_frame(0.5, 0.125, 0.2, 1.));
        // Nothing to spare: no frame, however long this one has run.
        assert!(!spare_frame(0.1, 0.125, 10., 0.));
    }

    #[test]
    fn a_checkpoint_does_not_yield_when_the_ledger_refuses_the_frame() {
        ledger::begin();
        ledger::window(100., 0.01, 0.05);
        let mut future = Box::pin(async { checkpoint().await });
        let _frame = deadline(Some(std::time::Instant::now()));
        assert_eq!(poll(future.as_mut()), Poll::Ready(false));
        ledger::begin();
    }

    #[test]
    fn the_frame_deadline_is_restored_when_a_step_returns() {
        let at = std::time::Instant::now();
        {
            let _outer = deadline(Some(at));
            {
                let _inner = deadline(None);
                assert!(!spent());
            }
            assert!(spent());
        }
        assert!(!spent());
    }
    #[test]
    fn a_waiting_step_is_marked_idle() {
        let mut future = Box::pin(async {
            frame().await;
            idle().await;
        });
        take_idle();
        assert!(poll(future.as_mut()).is_pending());
        assert!(!take_idle());
        assert!(poll(future.as_mut()).is_pending());
        assert!(take_idle());
    }
    #[test]
    fn wait_thread_yields_idle_until_worker_finishes() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = rx.recv();
            Ok::<usize, String>(42)
        });
        let mut future = Box::pin(wait_thread(handle));
        let _frame = deadline(Some(std::time::Instant::now()));
        take_idle();
        assert!(poll(future.as_mut()).is_pending());
        assert!(take_idle());
        tx.send(()).unwrap();
        let started = std::time::Instant::now();
        loop {
            match poll(future.as_mut()) {
                Poll::Ready(res) => {
                    assert_eq!(res, Ok(42));
                    break;
                }
                Poll::Pending => {
                    assert!(started.elapsed().as_secs() < 5, "worker did not finish");
                    std::thread::yield_now();
                }
            }
        }
    }
}
