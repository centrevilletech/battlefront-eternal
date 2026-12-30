//! Keeps the application's one output stream on the device it belongs on.
//!
//! A stream stays on the device it was opened on. When the player makes
//! another output the system's default, or the device goes away, the stream is
//! opened again. Everything that can wait for the sound system (looking at the
//! default, closing, opening) happens on this thread and never on the window's,
//! which also draws and steps the battle. The mix goes on without a listener
//! while no stream is open, so sounds keep their time and nothing piles up.
use super::{AudioDevice, OutputId, SharedAudioRouter, Status};
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc};
use std::time::{Duration, Instant};

/// How often the wanted width is looked at.
const TICK: Duration = Duration::from_millis(100);
/// Seconds between two looks at the default output and at the stream.
const LOOK: f64 = 0.5;
/// Seconds without one callback after which a stream that reported nothing is taken for lost.
const STALL: f64 = 3.;
/// Seconds to the first retry when no output opens; each failure doubles it.
const RETRY: f64 = 1.;
const RETRY_MOST: f64 = 30.;
/// How long a lost sound server (Linux) is waited for before any other output will do. Taking the
/// sound card itself in that time would keep the restarted server off it.
const SERVER_WAIT: Duration = Duration::from_secs(10);

/// An open stream, as `Follow` sees it.
trait Playing {
    fn id(&self) -> &OutputId;
    fn channels(&self) -> usize;
    /// How often the device has asked for samples.
    fn calls(&self) -> u32;
    /// Whether the device reported a fault since the last time this was asked.
    fn take_fault(&self) -> bool;
}
/// The system's outputs.
trait Outputs {
    type Stream: Playing;
    fn wanted(&self) -> usize;
    /// The output the stream belongs on: `None` when the system does not say (a Linux sound
    /// server moves its streams itself), `Some(None)` when there is no output at all.
    fn current(&self) -> Option<Option<OutputId>>;
    /// `fresh`: the device may be another one than before.
    fn open(&mut self, channels: usize, fresh: bool) -> Result<Self::Stream, String>;
    /// The mix goes on without a device, or stops doing so.
    fn unheard(&mut self, on: bool);
}

struct Follow<O: Outputs> {
    outputs: O,
    open: Option<O::Stream>,
    asked: usize,
    look_at: f64,
    retry_at: f64,
    retry: f64,
    // The last look found an output to open.
    there: bool,
    // The callbacks counted at the last look that saw them move, and when that was.
    calls: (u32, f64),
    // The device reported a fault by the last look.
    fault: bool,
}
impl<O: Outputs> Follow<O> {
    fn new(outputs: O) -> Self {
        Self { outputs, open: None, asked: 0, look_at: 0., retry_at: 0., retry: RETRY, there: true, calls: (0, 0.), fault: false }
    }
    /// One step at `now` seconds.
    fn step(&mut self, now: f64) {
        let wanted = self.outputs.wanted();
        let looking = now >= self.look_at;
        let current = if looking { self.outputs.current() } else { None };
        let there = !matches!(current, Some(None));
        let appeared = there && !self.there;
        if looking {
            self.there = there;
            self.look_at = now + LOOK;
        }
        let Some(open) = &self.open else {
            if !looking {
                return;
            }
            // A device that comes back is opened at once, one that does not open is tried again later.
            if appeared || (there && now >= self.retry_at) || self.asked == 0 {
                self.reopen(wanted, true, now);
            }
            return;
        };
        if looking {
            let calls = open.calls();
            let still = calls == self.calls.0;
            // A fault the stream plays on after (an underrun) is no loss: the next look tells.
            let new_fault = open.take_fault();
            let lost = still && (new_fault || self.fault || now - self.calls.1 >= STALL);
            self.fault = new_fault;
            if !still {
                self.calls = (calls, now);
            }
            let moved = current.is_some_and(|device| device.as_ref() != Some(open.id()));
            if moved || lost {
                self.reopen(wanted, true, now);
                return;
            }
        }
        // Another output layout: the stream is opened that wide, once per change.
        if wanted != self.asked {
            self.asked = wanted;
            if open.channels() != wanted {
                self.reopen(wanted, false, now);
            }
        }
    }
    fn reopen(&mut self, wanted: usize, fresh: bool, now: f64) {
        self.asked = wanted;
        self.fault = false;
        self.outputs.unheard(true);
        // Closed before the next one opens: never two streams.
        self.open = None;
        match self.outputs.open(wanted, fresh) {
            Ok(stream) => {
                self.calls = (stream.calls(), now);
                self.open = Some(stream);
                self.outputs.unheard(false);
                self.retry = RETRY;
                self.there = true;
            }
            Err(error) => {
                if self.retry == RETRY {
                    eprintln!("audio device: none opened ({error}); looking for one");
                }
                self.retry_at = now + self.retry;
                self.retry = (self.retry * 2.).min(RETRY_MOST);
            }
        }
    }
}

impl Playing for AudioDevice {
    fn id(&self) -> &OutputId { &self.id }
    fn channels(&self) -> usize { self.channels }
    fn calls(&self) -> u32 { self.status.calls.load(Ordering::Relaxed) }
    fn take_fault(&self) -> bool { self.status.failed.swap(false, Ordering::Relaxed) }
}
struct System {
    router: Arc<SharedAudioRouter>,
    unheard: Option<HeadlessAudio>,
    /// The last stream was on a sound server, and since when it is gone.
    server: bool,
    lost: Option<Instant>,
}
impl Outputs for System {
    type Stream = AudioDevice;
    fn wanted(&self) -> usize { super::wanted_channels().max(2) }
    fn current(&self) -> Option<Option<OutputId>> { super::current_output() }
    fn open(&mut self, channels: usize, fresh: bool) -> Result<AudioDevice, String> {
        let mut servers_only = false;
        if fresh {
            super::forget_refusals();
            servers_only = self.server && self.lost.get_or_insert_with(Instant::now).elapsed() < SERVER_WAIT;
        }
        let opened = AudioDevice::open_dynamic(self.router.clone(), channels, servers_only).or_else(|error| {
            if channels == 2 || servers_only {
                return Err(error);
            }
            // Back to stereo, and that width is struck off: the battle
            // re-resolves its layout and AUDIO DETAILS says why.
            eprintln!("audio device: {channels} channels not opened ({error}); back to stereo");
            super::strike_width(channels);
            AudioDevice::open_dynamic(self.router.clone(), 2, false)
        })?;
        (self.server, self.lost) = (super::is_server(&opened.name), None);
        Ok(opened)
    }
    fn unheard(&mut self, on: bool) {
        if !on {
            self.unheard = None;
            self.router.headless.store(false, Ordering::Release);
        } else if self.unheard.is_none() {
            self.router.headless.store(true, Ordering::Release);
            self.unheard = Some(HeadlessAudio::start(self.router.clone()));
        }
    }
}

/// The application's sound output: one stream on a thread of its own, following the system's default.
pub struct AudioFollower {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl AudioFollower {
    /// Opens the output and follows it. `audible` false: no device is ever opened, the mix only moves on.
    pub fn start(router: Arc<SharedAudioRouter>, audible: bool) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        // The stream lives and dies on this thread: cpal's may not change threads.
        let thread = std::thread::Builder::new().name("audio-output".into()).spawn(move || {
            let mut follow = Follow::new(System { router, unheard: None, server: false, lost: None });
            // Even the first lookup can wait for a device that never answers.
            follow.outputs.unheard(true);
            if !audible {
                let _ = stopped.recv();
                return;
            }
            let started = Instant::now();
            loop {
                follow.step(started.elapsed().as_secs_f64());
                if stopped.recv_timeout(TICK) != Err(mpsc::RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        if let Err(error) = &thread {
            eprintln!("audio device: its thread did not start ({error})");
        }
        Self { stop: Some(stop), thread: thread.ok() }
    }
}
impl Drop for AudioFollower {
    fn drop(&mut self) {
        self.stop = None;
        // A sound server that never answers does not hold up leaving the game.
        let start = Instant::now();
        while self.thread.as_ref().is_some_and(|thread| !thread.is_finished()) && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(thread) = self.thread.take().filter(|thread| thread.is_finished()) {
            let _ = thread.join();
        }
    }
}

/// Helper to pump headless audio when no `cpal` stream is open.
/// With no sound device the battle's sounds still move on as a device would move them: on their own thread, at the
/// device's pace (48 kHz, 128-frame quanta), so they drain at the real rate; nothing is mixed, as nobody hears it.
struct HeadlessAudio {
    run: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl HeadlessAudio {
    fn start(router: Arc<SharedAudioRouter>) -> Self {
        let run = Arc::new(AtomicBool::new(true));
        let running = run.clone();
        let thread = std::thread::Builder::new()
            .name("bfe-headless-audio".into())
            .spawn(move || {
                let status = Status::default();
                let mut scratch = [0f32; ::audio::FRAMES * 2];
                let started = Instant::now();
                let quantum = ::audio::FRAMES as f64 / 48_000.0;
                let mut done = 0u64;
                while running.load(Ordering::Relaxed) {
                    let due = (started.elapsed().as_secs_f64() / quantum) as u64;
                    // After a stall, catch up a little and drop the rest, as a device underrun would.
                    if due > done + 8 { done = due - 8; }
                    while done < due {
                        router.pump_headless(&status, &mut scratch);
                        done += 1;
                    }
                    // Nothing is heard, so nothing is mixed (Output::muted): a few
                    // quanta at a time keep the battle's sounds moving on at the
                    // device's pace.
                    std::thread::sleep(Duration::from_millis(8));
                }
            })
            .ok();
        Self { run, thread }
    }
}
impl Drop for HeadlessAudio {
    fn drop(&mut self) {
        self.run.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// Not on Windows: an output there is a device, which only the system can make.
#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    fn id(name: &str) -> OutputId { OutputId { name: name.into() } }
    #[derive(Default)]
    struct World {
        default: Option<&'static str>,
        silent_about_default: bool,
        refuses: bool,
        wanted: usize,
        // What the open stream's device does.
        calls: u32,
        fault: bool,
        // What was done.
        streams: usize,
        unheard: bool,
        opened: Vec<(&'static str, usize)>,
        failures: usize,
    }
    type Shared = Rc<RefCell<World>>;
    struct Stream(Shared, OutputId, usize);
    impl Drop for Stream { fn drop(&mut self) { self.0.borrow_mut().streams -= 1; } }
    impl Playing for Stream {
        fn id(&self) -> &OutputId { &self.1 }
        fn channels(&self) -> usize { self.2 }
        fn calls(&self) -> u32 { self.0.borrow().calls }
        fn take_fault(&self) -> bool { std::mem::take(&mut self.0.borrow_mut().fault) }
    }
    impl Outputs for Shared {
        type Stream = Stream;
        fn wanted(&self) -> usize { self.borrow().wanted }
        fn current(&self) -> Option<Option<OutputId>> {
            let world = self.borrow();
            (!world.silent_about_default).then(|| world.default.map(id))
        }
        fn open(&mut self, channels: usize, _: bool) -> Result<Stream, String> {
            let mut world = self.borrow_mut();
            assert_eq!(world.streams, 0, "the old stream is closed before another opens");
            assert!(world.unheard, "the mix goes on while an output opens");
            let Some(name) = world.default.filter(|_| !world.refuses) else {
                world.failures += 1;
                return Err("no audio output device".into());
            };
            world.streams = 1;
            world.opened.push((name, channels));
            drop(world);
            Ok(Stream(self.clone(), id(name), channels))
        }
        fn unheard(&mut self, on: bool) { self.borrow_mut().unheard = on; }
    }
    struct Bench { world: Shared, follow: Follow<Shared>, ticks: u32, plays: bool }
    impl Bench {
        fn new(default: Option<&'static str>) -> Self {
            let world = Rc::new(RefCell::new(World { default, wanted: 2, ..Default::default() }));
            Self { follow: Follow::new(world.clone()), world, ticks: 0, plays: true }
        }
        fn run(&mut self, seconds: f64) {
            for _ in 0..(seconds * 10.).round() as u32 {
                if self.plays { self.world.borrow_mut().calls += 1; }
                self.follow.step(f64::from(self.ticks) / 10.);
                self.ticks += 1;
                let world = self.world.borrow();
                assert_eq!(world.unheard, world.streams == 0, "heard by a device or by nobody, never both");
            }
        }
        fn opened(&self) -> Vec<(&'static str, usize)> { std::mem::take(&mut self.world.borrow_mut().opened) }
    }

    #[test]
    fn a_new_device_does_not_inherit_the_missing_devices_retry_delay() {
        let mut bench = Bench::new(Some("busy"));
        bench.world.borrow_mut().refuses = true;
        bench.run(20.);
        bench.world.borrow_mut().default = None;
        bench.run(1.);
        bench.world.borrow_mut().refuses = false;
        bench.world.borrow_mut().default = Some("speakers");
        bench.run(0.6);
        assert_eq!(bench.opened(), [("speakers", 2)]);
    }

    #[test]
    fn the_device_does_not_advance_the_mix_during_the_headless_handoff() {
        let router = SharedAudioRouter::new();
        let mut system = System { router: router.clone(), unheard: None, server: false, lost: None };
        let mut output = super::super::DynamicOutput::new(router.clone(), 2);
        let status = Status::default();
        let mut samples = [0f32; 256];
        system.unheard(true);
        router.speaker_test(Some("left"));
        output.fill(&mut samples, &status);
        assert_eq!(samples, [0.; 256]);
        system.unheard(false);
        output.fill(&mut samples, &status);
        assert_ne!(samples, [0.; 256]);
    }

    #[test]
    fn the_stream_moves_to_a_new_default_and_back() {
        let mut bench = Bench::new(Some("speakers"));
        bench.run(60.);
        assert_eq!(bench.opened(), [("speakers", 2)], "one stream while nothing changes");
        for name in ["headphones", "speakers"] {
            bench.world.borrow_mut().default = Some(name);
            bench.run(0.6);
            assert_eq!(bench.opened(), [(name, 2)]);
            bench.run(10.);
            assert_eq!(bench.opened(), []);
        }
    }

    #[test]
    fn the_last_output_unplugged_and_plugged_in_again_plays_again() {
        let mut bench = Bench::new(Some("headphones"));
        bench.run(1.);
        bench.opened();
        bench.world.borrow_mut().default = None;
        bench.run(40.);
        assert_eq!((bench.opened(), bench.world.borrow().streams, bench.world.borrow().failures), (vec![], 0, 1), "nothing to open, so it is not tried");
        bench.world.borrow_mut().default = Some("headphones");
        bench.run(0.6);
        assert_eq!(bench.opened(), [("headphones", 2)]);
        // The same when the game starts without any output.
        let mut bench = Bench::new(None);
        bench.run(0.3);
        assert_eq!(bench.world.borrow().failures, 1, "tried once, so the menus say why there is no sound");
        bench.world.borrow_mut().default = Some("speakers");
        bench.run(0.6);
        assert_eq!(bench.opened(), [("speakers", 2)]);
    }

    #[test]
    fn a_dead_stream_is_opened_again_and_an_underrun_is_not() {
        for silent_about_default in [false, true] {
            let mut bench = Bench::new(Some("speakers"));
            bench.world.borrow_mut().silent_about_default = silent_about_default;
            bench.run(2.);
            bench.opened();
            // The stream plays on after the fault.
            bench.world.borrow_mut().fault = true;
            bench.run(5.);
            assert_eq!(bench.opened(), []);
            // It stops with the fault, just after a look that still saw it play.
            bench.world.borrow_mut().fault = true;
            bench.plays = false;
            bench.run(1.1);
            assert_eq!(bench.opened(), [("speakers", 2)]);
            bench.plays = true;
            bench.run(5.);
            assert_eq!(bench.opened(), []);
            // It stops without a word.
            bench.plays = false;
            bench.run(3.6);
            assert_eq!(bench.opened(), [("speakers", 2)]);
        }
    }

    #[test]
    fn an_output_that_does_not_open_is_tried_less_and_less_often() {
        let mut bench = Bench::new(Some("speakers"));
        bench.world.borrow_mut().refuses = true;
        bench.run(120.);
        let failures = bench.world.borrow().failures;
        assert!((6..=9).contains(&failures), "{failures}");
        bench.world.borrow_mut().refuses = false;
        bench.run(31.);
        assert_eq!(bench.opened(), [("speakers", 2)]);
    }

    #[test]
    fn another_layout_opens_the_device_that_wide_once() {
        let mut bench = Bench::new(Some("receiver"));
        bench.run(1.);
        bench.world.borrow_mut().wanted = 6;
        bench.run(5.);
        assert_eq!(bench.opened(), [("receiver", 2), ("receiver", 6)]);
        bench.world.borrow_mut().default = Some("headphones");
        bench.run(1.);
        assert_eq!(bench.opened(), [("headphones", 6)], "asked for at the wanted width");
    }
}
