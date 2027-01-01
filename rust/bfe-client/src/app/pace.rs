//! How long a preparation takes on this computer: a pace per KIND of step (an army, a map, a
//! battle's sound...) and how many of that kind run at once, learned as the run goes.
//!
//! A kind not yet seen in this run takes its pace from this computer's earlier preparations
//! (`prepare-pace.json` in the user data folder), else from the reference computer's pace scaled
//! by how fast this computer is: first by the run's own measured steps of other kinds, before any
//! step finished by a short measurement of one core and the number of cores.
use bfe_desktop::prepare::{PrepareSnapshot, IDLE_STATUSES};
use bfe_family::GameFamily;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

/// This computer as the estimate sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Computer {
    /// Cores the tools can run on at once.
    pub cores: f64,
    /// Millions of steps per second of a short integer loop on one core.
    pub score: f64,
}

static COMPUTER: OnceLock<Computer> = OnceLock::new();

/// This computer, measured once (about a twentieth of a second on a current core).
pub fn computer() -> Computer {
    *COMPUTER.get_or_init(|| {
        let measured = measure();
        eprintln!("preparation pace: this computer has {} cores, one core runs {:.0} M steps/s", measured.cores, measured.score);
        measured
    })
}

/// Computers with this many cores or fewer, or this much memory or less, finish the whole
/// preparation before the menus, as every computer once did (PLAY NOW is offered as soon as the
/// core is done): the tools beside the menus would leave neither enough. 6 GiB, so that an 8 GB
/// laptop whose graphics take a share of it is still above.
const SMALL_CORES: f64 = 2.;
const SMALL_MEMORY: f64 = 6. * 1024. * 1024. * 1024.;

/// The computer's memory as the tools' check reported it (they know a container's limit too).
static MEMORY: OnceLock<f64> = OnceLock::new();

/// Keeps the memory a check report names.
pub fn note_memory(check: &Value) {
    if let Some(bytes) = check["memory"].as_f64().filter(|bytes| *bytes > 0.) {
        let _ = MEMORY.set(bytes);
    }
}

fn small(cores: f64, memory: Option<f64>) -> bool {
    cores <= SMALL_CORES || memory.is_none_or(|bytes| bytes <= SMALL_MEMORY)
}

/// Whether this computer finishes everything before the menus. One whose memory nothing told does.
pub fn finishes_first() -> bool {
    small(computer().cores, MEMORY.get().copied())
}

fn measure() -> Computer {
    const STEPS: u32 = 16_000_000;
    let start = Instant::now();
    let mut x: u32 = 0x9e37_79b9;
    let mut sum: u32 = 0;
    for i in 0..STEPS {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        sum = sum.wrapping_add(x ^ i);
    }
    std::hint::black_box(sum);
    let seconds = start.elapsed().as_secs_f64().max(1e-4);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    Computer { cores, score: f64::from(STEPS) / 1e6 / seconds }
}

/// One kind's pace: the seconds one step takes while others run beside it, how many run at once,
/// and the seconds of a step of the kind's first wave where those differ (the first battle sounds
/// of the 2005 game convert the streams the others then share: 389 s against 23 s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KindPace {
    pub seconds: f64,
    pub together: f64,
    /// A first-wave step's seconds; 0 when it is like the others.
    #[serde(default)]
    pub first: f64,
    /// The seconds of a 2005 sound step among the game's first twelve banks that does not start
    /// with the first wave (a computer that runs fewer than twelve at once); 0 when like the others.
    #[serde(default)]
    pub mid: f64,
}

impl KindPace {
    fn first_wave(&self) -> f64 {
        if self.first > 0. { self.first } else { self.seconds }
    }

    fn middle(&self) -> f64 {
        if self.mid > 0. { self.mid } else { self.seconds }
    }

    /// The seconds of a step of `class`.
    fn of(&self, class: Wave) -> f64 {
        match class {
            Wave::First => self.first_wave(),
            Wave::Middle => self.middle(),
            Wave::Later => self.seconds,
        }
    }
}

/// Where a step stands in its kind: its first wave, the 2005 game's other heavy sound banks, or
/// the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Wave {
    First,
    Middle,
    Later,
}

/// The 2005 game's first banks in the tools' order make the sound the game shares: the
/// reference computer ran all of them at once, its first wave.
const HEAVY_SOUND_BANKS: usize = 12;

/// Those banks' step ids in this preparation, in the plan's order.
fn heavy_sound(snapshot: &PrepareSnapshot, family: GameFamily) -> std::collections::BTreeSet<String> {
    if family != GameFamily::Swbf2 {
        return Default::default();
    }
    snapshot.steps.iter().filter(|s| s.id.starts_with("audio:")).take(HEAVY_SOUND_BANKS).map(|s| s.id.clone()).collect()
}

/// Steps of a kind that start within this many seconds of its first are its first wave.
const FIRST_WAVE: f64 = 5.;

/// How much what was expected weighs against what this run measured: a kind's pace counts its
/// expected time as this many steps already taken, the run's speed factor moves n of n plus this
/// many steps of the way. Steps of one kind differ (the 2005 effects packs on four cores take 9 to
/// 34 s; the 2004 game's first maps are its small ones), so the first few must not set the pace of
/// all the rest: replayed through five whole preparations (4 and 16 cores) these weights kept the
/// shown time within the bar most (chosen against 2 and 4, and 8 and 16).
const PRIOR_STEPS: f64 = 8.;
const PRIOR_FACTOR: f64 = 16.;

/// What this computer took for each kind in its earlier preparations ("swbf1:map", "swbf2:audio").
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaceBook {
    #[serde(default)]
    pub kinds: BTreeMap<String, KindPace>,
    /// The Enhanced sound tools its sound paces were measured with ([`SOUND_TOOLS`]; 0 in a book written
    /// before they changed).
    #[serde(default)]
    pub sound_tools: u32,
    /// Older 2005 map, army and shared steps also timed the texture encoders.
    #[serde(default)]
    pub separate_textures_2005: bool,
}

/// The Enhanced sound tools of 30 Nov 2026 (music in stereo only): a book's sound paces measured with
/// the ones before are about twice what the stage takes now, so they are dropped. And the sound check
/// of 3 Dec 2026, which asks after each prepared sound file once: a book's pace of the check before it
/// is many times what the check takes now (five minutes on one Windows computer), so it is dropped too.
pub const SOUND_TOOLS: u32 = 2;

/// The book's file in the user data folder.
pub const BOOK_FILE: &str = "prepare-pace.json";

pub fn load_book(user_data: &Path) -> PaceBook {
    std::fs::read_to_string(user_data.join(BOOK_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .map(|mut book: PaceBook| {
            if book.sound_tools < 1 {
                book.kinds.retain(|kind, _| !kind.ends_with(":audio"));
            }
            if book.sound_tools < SOUND_TOOLS {
                book.kinds.retain(|kind, _| !kind.ends_with(":sound"));
            }
            if !book.separate_textures_2005 {
                for kind in ["swbf2:map", "swbf2:side", "swbf2:common"] {
                    book.kinds.remove(kind);
                }
            }
            book
        })
        .unwrap_or_default()
}

pub fn save_book(user_data: &Path, book: &PaceBook) {
    if let Ok(body) = serde_json::to_vec_pretty(book) {
        let _ = bfe_storage::write_text_record(&user_data.join(BOOK_FILE), &body, |text| {
            serde_json::from_str::<PaceBook>(text).is_ok()
        });
    }
}

/// The reference computer's pace: 50 threads, `REFERENCE_SCORE` on one core, whole preparations
/// of both games with Enhanced sound (26 Nov 2026: the 2004 game in 268 s, the whole 2005 game in
/// 811 s): kind, mean seconds of a later step, the most of that kind that ran at once, a first-wave
/// step's seconds where they differ, in the order the tools start them when ready (the 2004 shared
/// steps before the maps still waiting). The 2005 maps phase as the
/// tools report it since they keep every finished step (each step done as it ends: 27 Nov, scaled
/// to that run's 338 s phase); its maps and armies ran two at a time then (now as many as the tools'
/// memory allows, `workers`), a map's seconds being its time alone (beside the effects packs it takes longer: `MAP_BESIDE_EFFECTS`).
///
/// The core steps since 30 Nov 2026 (each texture encoded once a run, the 2004 KTX2 copies left to the
/// textures step, archives and classes read once a step, pictures written side by side): each kind's
/// seconds above times what its steps took with those tools against the ones before, both run side by side
/// at the same moment on 4 and 8 cores of a loaded build box. The 2004 textures step now encodes every pack
/// after the core, an encoder per core (193 s on 4 cores, 52 s on 8: about 12 s on 50 threads, `thread_power` 1). The 2005
/// core steps start armies, maps, the shared step, then the effect packs. The first three timings
/// include their encoders. `base` splits off that work before counting the separate textures step.
const REFERENCE: &[(&str, f64, f64, f64)] = &[
    ("swbf1:catalog", 15.3 * 0.36, 1.0, 0.),
    ("swbf1:side", 4.6 * 0.26, 6.0, 0.),
    ("swbf1:common", 41.6 * 0.27, 1.0, 0.),
    ("swbf1:shell", 46.6 * 0.25, 1.0, 0.),
    ("swbf1:hud", 0.1, 1.0, 0.),
    ("swbf1:map", 22.5 * 0.27, 6.0, 0.),
    ("swbf1:catalog-update", 2.8, 1.0, 0.),
    ("swbf1:environment", 11.2, 1.0, 0.),
    ("swbf1:audio", 44.1 * SOUND_NOW_2004, 12.0, 0.),
    ("swbf1:textures", 12.0, 1.0, 0.),
    ("swbf1:sound", 5.8, 1.0, 0.),
    ("swbf2:side", 4.5, 2.0, 0.),
    ("swbf2:map", 23.7 * 0.4, 2.0, 0.),
    ("swbf2:common", 90.1 * 0.55, 1.0, 0.),
    ("swbf2:effects", 53.8 * 0.26, 24.0, 0.),
    ("swbf2:audio", 22.7, 12.0, FIRST_SOUND_FLOOR * SOUND_NOW_2005),
    ("swbf2:textures", TEXTURES_2005, 1.0, 0.),
    ("swbf2:sound", 28.3 * SOUND_CHECK_NOW, 1.0, 0.),
];

// On four cores the 2005 core took 213.8 s, then two encoders took 404 s beside
// sound. With four encoders that is about half the combined time.
// Apply that ratio to the historical four-core measurement. That preparation
// run took 570 s at 604 M steps/s, scaled by the November tool changes below.
const ENCODER_WORK_2005: f64 = 404. * 2. / 213.8;
const TEXTURES_2005: f64 = 570. * (210.6 / 582.4) * (ENCODER_WORK_2005 / (4. + ENCODER_WORK_2005))
    * (604. / REFERENCE_SCORE) * (4. / REFERENCE_THREADS);

// Extra cores help the encoders more than they help the archive readers.
fn extraction_share(cores: f64) -> f64 {
    cores / (cores + ENCODER_WORK_2005)
}

/// The 2005 game's sound check since 3 Dec 2026 (it asks after each prepared sound file once, and opens
/// a sound bank once): 11.4 s where the tools before took 20.9 s, the same whole library on one build box.
const SOUND_CHECK_NOW: f64 = 11.4 / 20.9;
/// The sound check is file calls (it asks after each of the 2005 game's 126,000 prepared sound files),
/// and each costs more on Windows. One Windows computer took 300 s with the tools before; the same
/// library under Wine took 1,111 s with them and takes 164 s now, so about 44 s on that computer,
/// against 11.4 s on Linux: the check's pace this many times over there.
const WINDOWS_SOUND_CHECK: f64 = 3.9;
/// How many times its Linux pace a step of `kind` takes on this system.
fn system_scale(kind: &str, windows: bool) -> f64 {
    if windows && kind.ends_with(":sound") { WINDOWS_SOUND_CHECK } else { 1. }
}
/// The Enhanced sound since 30 Nov 2026 (music made in stereo only, played upmixed on 5.1 and 7.1
/// outputs; workers kept busier within the memory plan): each game's whole sound stage took this share
/// of what the tools before took, both run on the same computer with fresh output (Linux, 8 and 4
/// workers, the mean of the two): the 2004 game 209 s against 415 s and 295 s against 747 s, the 2005
/// game 342 s against 807 s and 575 s against 1165 s. The sound paces above and below were measured
/// with the tools before and are taken down by it; in the 2005 game only its first wave's and heavy banks',
/// which make the music every bank shares: on 4 cores of a build box the merged tools took 132 to 345 s for the first
/// four banks and 11 to 34 s for each of the 23 after the heavy ones, four at a time, as before.
const SOUND_NOW_2004: f64 = (209. / 415. + 295. / 747.) / 2.;
const SOUND_NOW_2005: f64 = (342. / 807. + 575. / 1165.) / 2.;
/// The reference computer's one-core speed by [`measure`] (three readings: 468, 473, 474).
const REFERENCE_SCORE: f64 = 472.0;
/// The threads the reference computer gave the tools.
const REFERENCE_THREADS: f64 = 50.;

/// The 2005 game's first battle sounds make the sound streams every bank shares, whichever bank
/// they are: that work grows with the sound the game has to make (its sound archives' bytes, which
/// the tools' plan gives each sound step) and is spread over the threads the first wave gets (the
/// sound steps that fit at once, each with its workers). Measured on one 4-core graphics host type
/// (4 threads) in two whole preparations with the same sound tools: 958 s each for the first two
/// (624 M steps/s) and 745 s (647 M steps/s); the pace sits between them, each about a tenth off.
/// However many threads, at least 388.5 s (50 threads: the longest streams one after another).
/// Reference thread-seconds per MB of sound, the whole game's MB, and that floor.
const SHARED_SOUND_PER_MB: f64 = 8.81;
const WHOLE_GAME_SOUND_MB: f64 = 516.2;
const WHOLE_GAME_BANKS: f64 = 35.;
const FIRST_SOUND_FLOOR: f64 = 388.5;
/// The other heavy banks on a computer that runs fewer than twelve at once (they make what is
/// their own of the shared sound): 44 s and 35 s each in those two preparations, in reference
/// seconds between them.
const MIDDLE_SOUND: f64 = 53.;
/// A later 2005 sound step's time follows how many run beside it (they wait on the same files):
/// 22.7 s with twelve at once on the reference computer, 11.6 s and 10.1 s with two in those two.
const LATER_SOUND_CROWD: f64 = 0.25;

/// A 2005 map step runs slower while the game's effects packs run beside it (they share the cores):
/// its time alone this many times over, fitted on three whole preparations with the tools that
/// keep finished steps (4 cores twice, 16 cores): 55 to 79 s beside the packs, 30 to 33 s alone.
const MAP_BESIDE_EFFECTS: f64 = 1.9;

/// The kind whose running steps slow a step of `kind`, and by how much.
fn slowed_by(kind: &str) -> Option<(&'static str, f64)> {
    (kind == "swbf2:map").then_some(("swbf2:effects", MAP_BESIDE_EFFECTS))
}

/// The spans (Unix milliseconds, merged) in which steps of `kind` ran: finished ones over their
/// seconds, running ones until `now_ms`.
fn spans_of(snapshot: &PrepareSnapshot, family: GameFamily, kind: &str, now_ms: f64) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = snapshot
        .steps
        .iter()
        .filter(|s| kind_of(family, &s.id) == kind)
        .filter_map(|s| {
            let at = s.started_at? as f64;
            match s.status.as_str() {
                "done" => s.seconds.filter(|x| *x > 0.).map(|x| (at, at + x * 1000.)),
                "running" => Some((at, now_ms.max(at))),
                _ => None,
            }
        })
        .collect();
    spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// The seconds a step of `kind` that ran `seconds` from `at_ms` would have taken alone, the
/// steps that slow it having run over `slowing` (from [`spans_of`]).
fn alone(kind: &str, at_ms: f64, seconds: f64, slowing: &[(f64, f64)]) -> f64 {
    let Some((_, times)) = slowed_by(kind) else { return seconds };
    let end = at_ms + seconds * 1000.;
    let beside: f64 = slowing.iter().map(|&(a, b)| (b.min(end) - a.max(at_ms)).max(0.)).sum::<f64>() / 1000.;
    let beside = beside.min(seconds);
    seconds - beside + beside / times
}

/// A first-wave 2005 sound step's seconds on `computer` with `together` of them at once and
/// `sound_mb` of sound still to make.
fn first_wave_sound(computer: Computer, together: f64, sound_mb: f64) -> f64 {
    let threads = (together * audio_jobs(computer.cores)).max(1.);
    FIRST_SOUND_FLOOR.max(SHARED_SOUND_PER_MB * sound_mb / threads) * SOUND_NOW_2005 * REFERENCE_SCORE / computer.score.max(1.)
}

/// How a kind's step time follows the threads it gets: time goes as threads to the minus this,
/// fitted between the reference computer (50 threads) and a quiet 4-core one (27 Nov 2026, both
/// games without Enhanced sound, the tools that keep finished steps): the catalog and small steps
/// run on one thread, maps and armies spread over many (texture encoding), the shared steps over
/// some. Where the reference time was made slower by many steps running at once (the 2005 effects
/// packs and shared step beside 24 packs) the power is below zero: fewer threads, less crowding.
fn thread_power(kind: &str) -> f64 {
    match kind {
        "swbf1:catalog" | "swbf1:catalog-update" | "swbf1:environment" => 0.,
        // An encoder per core since the core steps leave every pack's textures to it.
        "swbf1:textures" | "swbf2:textures" => 1.,
        "swbf1:map" => 0.575,
        "swbf1:side" => 0.55,
        "swbf1:common" => 0.36,
        "swbf1:shell" => 0.26,
        "swbf1:hud" => 0.38,
        "swbf2:map" => 0.22,
        "swbf2:side" => 0.455,
        "swbf2:effects" => -1.,
        "swbf2:common" => -0.19,
        // Between the two 4-core preparations' later 2004 sound steps (49 s and 39 s at 624 M
        // steps/s); the 2005 sound steps have their own model.
        "swbf1:audio" => 0.39,
        // The sound check after the sound steps: no faster with more threads (2005, with the tools
        // before 3 Dec 2026: 28.3 s on the reference computer, 15.9 s on four cores at 647 M steps/s;
        // 2004: 5.8 s, 1 s).
        "swbf1:sound" => 0.,
        "swbf2:sound" => -0.1,
        _ => 0.47,
    }
}

/// The workers one sound step runs with `cores` (prepare.py's `audio_jobs`): each claims that many
/// cores, so the tools start no more sound steps than fit.
fn audio_jobs(cores: f64) -> f64 {
    (cores / 2.).floor().clamp(2., 4.)
}

/// The kinds a step of a kind waits for, as the tools order their steps (`tools/prepare.py`,
/// `tools/zero_mission2.py`): an empty list waits for nothing; `*` for every other kind.
fn waits_for(kind: &str) -> &'static [&'static str] {
    match kind {
        "swbf1:side" | "swbf1:map" => &["swbf1:catalog"],
        "swbf1:common" => &["swbf1:side"],
        "swbf1:shell" => &["swbf1:common"],
        "swbf1:catalog-update" | "swbf1:environment" => &["swbf1:map"],
        "swbf1:hud" => &["swbf1:shell"],
        "swbf1:audio" => &["swbf1:catalog-update"],
        "swbf1:textures" | "swbf1:sound" | "swbf2:sound" => &["*"],
        "swbf2:audio" => &["swbf2:map", "swbf2:effects", "swbf2:side", "swbf2:common"],
        // Queued last. On small computers the encoders wait until the final sound banks release cores.
        "swbf2:textures" => &["swbf2:map", "swbf2:effects", "swbf2:side", "swbf2:common", "swbf2:audio"],
        _ => &[],
    }
}

fn reference(kind: &str) -> Option<KindPace> {
    REFERENCE
        .iter()
        .find(|(name, _, _, _)| *name == kind)
        .map(|&(_, seconds, together, first)| KindPace { seconds, together, first, mid: 0. })
}

/// The kind of a step: its game and the part of its id before the colon.
pub fn kind_of(family: GameFamily, id: &str) -> String {
    format!("{}:{}", family.as_str(), id.split(':').next().unwrap_or(id))
}

/// How a preparation stands by this computer's pace.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaceEstimate {
    /// Seconds left.
    pub left: f64,
    /// The share of the work done, by the same pace.
    pub fraction: f64,
    /// A running step has taken longer than its kind's pace: its end cannot be foretold.
    pub overrun: bool,
    /// How much slower (above 1) or faster this computer runs than the pace it started from.
    pub factor: f64,
}

/// The pace of `kind` before this run measured it: the book's, else the reference's scaled by this
/// computer's one-core speed, with no more at once than this computer has cores (`workers` for maps).
fn base(kind: &str, book: &PaceBook, computer: Computer, workers: f64, sound_mb: f64) -> KindPace {
    let sound = kind.ends_with(":audio");
    // The tools run maps and armies only as many at once as their memory allows (`workers`; the
    // 2005 game's ran two at a time before), and sound steps as many as their workers fit in the
    // cores.
    let limit = if matches!(kind, "swbf1:map" | "swbf1:side" | "swbf2:map" | "swbf2:side") {
        workers.min(computer.cores)
    } else if sound {
        (computer.cores / audio_jobs(computer.cores)).floor()
    } else {
        computer.cores
    };
    let reference = reference(kind).unwrap_or(KindPace { seconds: 30., together: 1., first: 0., mid: 0. });
    let together = reference.together.min(limit.max(1.)).max(1.);
    // A step's threads: a sound step's workers, any other step a share of the cores.
    let threads = |cores: f64, at_once: f64| if sound { audio_jobs(cores) } else { (cores / at_once).max(1.) };
    let spread = (threads(REFERENCE_THREADS, reference.together) / threads(computer.cores, together)).powf(thread_power(kind));
    let speed = REFERENCE_SCORE / computer.score.max(1.);
    let from_reference = if kind == "swbf2:audio" {
        KindPace {
            seconds: reference.seconds * (together / reference.together).powf(LATER_SOUND_CROWD) * speed,
            together,
            first: first_wave_sound(computer, together, sound_mb),
            mid: if together < HEAVY_SOUND_BANKS as f64 { MIDDLE_SOUND * SOUND_NOW_2005 * speed } else { 0. },
        }
    } else {
        // (The tests hold the paces to what was measured on Linux, whatever system runs them.)
        let share = match kind {
            "swbf2:map" | "swbf2:side" | "swbf2:common" => extraction_share(computer.cores.max(1.)),
            _ => 1.,
        };
        let scale = speed * spread * system_scale(kind, cfg!(all(windows, not(test)))) * share;
        KindPace { seconds: reference.seconds * scale, together, first: reference.first * scale, mid: 0. }
    };
    match book.kinds.get(kind) {
        Some(known) => KindPace {
            together: known.together.min(limit.max(1.)).max(1.),
            mid: if known.mid > 0. { known.mid } else { from_reference.mid },
            ..*known
        },
        None => from_reference,
    }
}

/// The most steps of one kind that ran at the same time, from when each started and ended.
fn most_at_once(intervals: &[(f64, f64)]) -> f64 {
    let mut edges: Vec<(f64, i32)> = intervals.iter().flat_map(|&(a, b)| [(a, 1), (b, -1)]).collect();
    edges.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    let (mut now, mut most) = (0, 0);
    for (_, change) in edges {
        now += change;
        most = most.max(now);
    }
    f64::from(most)
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(values[values.len() / 2])
}

/// One step still to finish in the simulation: its kind and the seconds it still takes.
struct Job {
    kind: String,
    seconds: f64,
    running: bool,
}

/// The seconds until every job is done when the tools run them: at most `slots` at once, at most
/// each kind's limit at once, a job waiting until the kinds it waits for are done, in their order;
/// a job whose kind is slowed by another (`slowed_by`) goes that much slower while one runs.
fn simulate(jobs: Vec<Job>, slots: f64, limit: &BTreeMap<String, f64>) -> f64 {
    let mut waiting: Vec<Job> = Vec::new();
    // Each running job: the seconds of its own work still to do, and its kind.
    let mut active: Vec<(f64, String)> = Vec::new();
    for job in jobs {
        if job.running {
            active.push((job.seconds, job.kind));
        } else {
            waiting.push(job);
        }
    }
    let mut now = 0.;
    loop {
        // Start what may start now, in order.
        let mut started = true;
        while started {
            started = false;
            let mut index = 0;
            while index < waiting.len() {
                let kind = waiting[index].kind.clone();
                let blocked = waits_for(&kind).iter().any(|wait| {
                    // `*` waits for every kind but the others that wait for everything.
                    let busy = |other: &str| if *wait == "*" { other != kind && waits_for(other) != ["*"] } else { other == *wait };
                    waiting[..index].iter().chain(waiting[index + 1..].iter()).any(|j| busy(&j.kind))
                        || active.iter().any(|(_, k)| busy(k))
                });
                let of_kind = active.iter().filter(|(_, k)| *k == kind).count() as f64;
                if !blocked && (active.len() as f64) < slots && of_kind < limit.get(&kind).copied().unwrap_or(1.) {
                    let job = waiting.remove(index);
                    active.push((job.seconds.max(0.), job.kind));
                    started = true;
                } else {
                    index += 1;
                }
            }
        }
        // Nothing can start and nothing runs: the order is not one the rules know; take the next.
        if active.is_empty() && !waiting.is_empty() {
            let job = waiting.remove(0);
            active.push((job.seconds.max(0.), job.kind));
        }
        // How fast each running job goes now, and the next to finish.
        let rates: Vec<f64> = active
            .iter()
            .map(|(_, kind)| match slowed_by(kind) {
                Some((other, times)) if active.iter().any(|(_, k)| k == other) => 1. / times,
                _ => 1.,
            })
            .collect();
        let Some(step) = active
            .iter()
            .zip(&rates)
            .map(|((work, _), rate)| work / rate)
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        else {
            break;
        };
        now += step;
        for ((work, _), rate) in active.iter_mut().zip(&rates) {
            *work -= step * rate;
        }
        // Done: what has no work left (within a rounding of the one that set the step).
        active.retain(|(work, _)| *work > 1e-9);
        if active.is_empty() && waiting.is_empty() {
            break;
        }
    }
    now
}

/// How a step's own progress maps to the share of its time gone (that share is progress to this
/// power): measured on the whole 2005 game's first battle sounds, which report 0.36 halfway
/// through their time, 0.6 at two thirds and catch up in the last tenth.
const PROGRESS_CURVE: f64 = 0.6;

/// The time left and the share done of a preparation of `family`, at `now_ms` (Unix milliseconds).
pub fn estimate(
    snapshot: &PrepareSnapshot,
    family: GameFamily,
    book: &PaceBook,
    computer: Computer,
    now_ms: f64,
) -> PaceEstimate {
    // The snapshot's `workers` follows each step's own count of steps running beside it, so it
    // reads 1 whenever a lone step starts: the run's limit is this computer's cores.
    let workers = computer.cores;
    let live: Vec<_> = snapshot.steps.iter().filter(|s| !IDLE_STATUSES.contains(&s.status.as_str())).collect();
    // The sound still to make, from the plan's sizes of the sound steps not yet done (the whole
    // game's share per bank where the plan gives none).
    let sound_left: Vec<_> = live.iter().filter(|s| s.id.starts_with("audio:") && s.status != "done").collect();
    let sound_mb = if sound_left.iter().any(|s| s.size.is_some_and(|b| b > 0.)) {
        sound_left.iter().filter_map(|s| s.size).sum::<f64>() / 1e6
    } else {
        WHOLE_GAME_SOUND_MB * sound_left.len() as f64 / WHOLE_GAME_BANKS
    };
    // When each kind's first step started: steps within FIRST_WAVE of it are its first wave.
    let mut first_start: BTreeMap<String, f64> = BTreeMap::new();
    for step in &live {
        if let Some(at) = step.started_at {
            let entry = first_start.entry(kind_of(family, &step.id)).or_insert(f64::MAX);
            *entry = entry.min(at as f64);
        }
    }
    let in_first_wave = |kind: &str, at: Option<f64>| {
        at.zip(first_start.get(kind)).is_some_and(|(at, first)| (at - first) / 1000. < FIRST_WAVE)
    };
    let heavy = heavy_sound(snapshot, family);
    let class_of = |kind: &str, id: &str, at: Option<f64>| {
        if in_first_wave(kind, at) {
            Wave::First
        } else if heavy.contains(id) {
            Wave::Middle
        } else {
            Wave::Later
        }
    };
    let mut measured: BTreeMap<(String, Wave), Vec<f64>> = BTreeMap::new();
    let mut intervals: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    // When the steps that slow another kind ran: a step measured beside them counts by its time alone.
    let mut slowing: BTreeMap<&str, Vec<(f64, f64)>> = BTreeMap::new();
    for step in &live {
        if let Some((other, _)) = slowed_by(&kind_of(family, &step.id)) {
            slowing.entry(other).or_insert_with(|| spans_of(snapshot, family, other, now_ms));
        }
    }
    let spans_slowing = |kind: &str| slowed_by(kind).and_then(|(other, _)| slowing.get(other)).map_or(&[][..], |v| &v[..]);
    for step in &live {
        let kind = kind_of(family, &step.id);
        let started = step.started_at.map(|at| at as f64);
        match (step.status.as_str(), started) {
            // A step the tools report again as cached in their second plan keeps the time this run
            // measured; one cached from an earlier run has none.
            ("done", Some(at)) => {
                if let Some(seconds) = step.seconds.filter(|s| *s > 0.) {
                    let own = alone(&kind, at, seconds, spans_slowing(&kind));
                    measured.entry((kind.clone(), class_of(&kind, &step.id, step.started_at.map(|at| at as f64)))).or_default().push(own);
                    intervals.entry(kind).or_default().push((at, at + seconds * 1000.));
                }
            }
            ("running", Some(at)) => intervals.entry(kind).or_default().push((at, now_ms)),
            _ => {}
        }
    }
    let mean = |kind: &str, class: Wave| measured.get(&(kind.to_string(), class)).map(|v| v.iter().sum::<f64>() / v.len() as f64);
    // A kind's pace from what this run measured, counted as it comes in: blended with what was
    // expected as if PRIOR_STEPS steps had taken that, so one quick step early on moves it little.
    let blended = |kind: &str, class: Wave, expected: f64| match measured.get(&(kind.to_string(), class)) {
        Some(v) => (v.iter().sum::<f64>() + PRIOR_STEPS * expected) / (v.len() as f64 + PRIOR_STEPS),
        None => expected,
    };
    // The tools' phase of each kind ("core", "extra"): maps and armies load the computer otherwise
    // than the battle sounds, so how this run compares with the paces it started from is taken
    // phase by phase; a phase with nothing measured yet keeps its pace as it is.
    let mut phase_of: BTreeMap<String, String> = BTreeMap::new();
    for step in &live {
        if !step.kind.is_empty() {
            phase_of.entry(kind_of(family, &step.id)).or_insert_with(|| step.kind.clone());
        }
    }
    let counted = |phase: Option<&String>| -> f64 {
        measured.iter().filter(|((kind, _), _)| phase.is_none() || phase_of.get(kind) == phase).map(|(_, v)| v.len() as f64).sum()
    };
    let phase_factor = |phase: Option<&String>| -> Option<f64> {
        // The run's speed against the paces, from as many steps as it measured: a few count a
        // little (n of n + PRIOR_FACTOR of the way).
        let n = counted(phase);
        median(
            measured
                .keys()
                .filter(|(kind, _)| phase_of.get(kind) == phase)
                .filter_map(|(kind, class)| {
                    let from = base(kind, book, computer, workers, sound_mb);
                    Some(mean(kind, *class)? / from.of(*class))
                })
                .collect(),
        )
        .map(|f| (1. + (f - 1.) * n / (n + PRIOR_FACTOR)).clamp(0.1, 10.))
    };
    let all_phases = median(
        measured
            .keys()
            .filter_map(|(kind, class)| {
                let from = base(kind, book, computer, workers, sound_mb);
                Some(mean(kind, *class)? / from.of(*class))
            })
            .collect(),
    )
    .map_or(1., |f| 1. + (f - 1.) * counted(None) / (counted(None) + PRIOR_FACTOR))
    .clamp(0.1, 10.);
    let factor_of = |kind: &str| phase_factor(phase_of.get(kind)).unwrap_or(1.);
    let factor = all_phases;
    let pace = |kind: &str| -> KindPace {
        let from = base(kind, book, computer, workers, sound_mb);
        let seen = intervals.get(kind).filter(|v| v.len() >= 2).map(|v| most_at_once(v));
        // What ran at once so far is a floor, not the limit: a kind's first steps start one by one.
        KindPace {
            seconds: blended(kind, Wave::Later, from.seconds * factor_of(kind)),
            together: seen.map_or(from.together, |seen| seen.max(from.together)).max(1.),
            first: blended(kind, Wave::First, from.first_wave() * factor_of(kind)),
            mid: blended(kind, Wave::Middle, from.middle() * factor_of(kind)),
        }
    };
    let mut jobs = Vec::new();
    let mut limit = BTreeMap::new();
    let mut waiting_first: BTreeMap<String, f64> = BTreeMap::new();
    let (mut overrun, mut done) = (false, 0.);
    for step in &live {
        let kind = kind_of(family, &step.id);
        let kind_pace = pace(&kind);
        limit.insert(kind.clone(), kind_pace.together);
        let started_kind = first_start.contains_key(&kind);
        let class = class_of(&kind, &step.id, step.started_at.map(|at| at as f64));
        let own = kind_pace.of(class);
        match step.status.as_str() {
            "done" | "failed" => done += own / kind_pace.together,
            "running" => {
                // Its time so far as work done alone (a map beside effects packs did less).
                let ran = step.started_at.map_or(0., |at| {
                    let ran = ((now_ms - at as f64) / 1000.).max(0.);
                    alone(&kind, at as f64, ran, spans_slowing(&kind))
                });
                overrun |= ran > own;
                done += ran.min(own) / kind_pace.together;
                // One that ran past its pace is a big one and runs on about a third of the time it
                // has taken so far.
                let by_pace = (own - ran).max(ran * 0.3).max(own * 0.05);
                // A step that says how far it is finishes at that rate, trusted as it comes along.
                // Where many steps of the kind run at once a tool's progress runs behind its time
                // and catches up at the end (twelve first sound steps queue for the same shared
                // streams): the share of its time gone is progress to the power PROGRESS_CURVE
                // with twelve or more at once, progress itself with two or fewer (measured on four
                // cores), between them on a log scale.
                let crowd = live.iter().filter(|s| s.status == "running" && kind_of(family, &s.id) == kind).count() as f64;
                let curve = 1. - (1. - PROGRESS_CURVE) * ((crowd / 2.).ln() / 6f64.ln()).clamp(0., 1.);
                let rest = match step.progress.filter(|p| *p > 0.02 && *p < 1.) {
                    Some(part) => {
                        let trust = ((part - 0.05) / 0.45).clamp(0., 1.);
                        let gone = part.powf(curve);
                        trust * ran * (1. - gone) / gone + (1. - trust) * by_pace
                    }
                    None => by_pace,
                };
                jobs.push(Job { kind, seconds: rest, running: true });
            }
            _ => {
                // A kind not started yet begins with its first wave; the 2005 game's heavy sound banks
                // that do not fit in it come next.
                let wave = waiting_first.entry(kind.clone()).or_insert(0.);
                let seconds = if !started_kind && *wave < kind_pace.together {
                    kind_pace.first_wave()
                } else if heavy.contains(&step.id) {
                    kind_pace.middle()
                } else {
                    kind_pace.seconds
                };
                *wave += 1.;
                jobs.push(Job { kind, seconds, running: false });
            }
        }
    }
    // The tools run as many steps at once as this computer has cores, or more where they did.
    let all: Vec<(f64, f64)> = intervals.values().flatten().copied().collect();
    let slots = most_at_once(&all).max(computer.cores);
    let left = simulate(jobs, slots, &limit);
    let fraction = if done + left > 0. { done / (done + left) } else { 0. };
    PaceEstimate { left, fraction, overrun, factor }
}

/// The seconds a whole preparation of `family` takes on this computer, from its check's counts
/// (maps, armies, battle sound banks): the first screen's "takes about".
pub fn plan(family: GameFamily, counts: &Value, enhanced_sound: bool, book: &PaceBook, computer: Computer, workers: f64) -> f64 {
    plan_steps(family, counts, enhanced_sound, false, book, computer, workers)
}

/// Time until the menu opens. The 2004 game still updates its original sound manifests.
pub fn core_plan(family: GameFamily, counts: &Value, book: &PaceBook, computer: Computer, workers: f64) -> f64 {
    plan_steps(family, counts, false, true, book, computer, workers)
}

fn plan_steps(family: GameFamily, counts: &Value, enhanced_sound: bool, core_first: bool, book: &PaceBook, computer: Computer, workers: f64) -> f64 {
    let count = |key: &str| counts[key].as_f64().unwrap_or(0.);
    let mut jobs = Vec::new();
    let mut limit = BTreeMap::new();
    for &(kind, _, _, _) in REFERENCE.iter().filter(|(kind, _, _, _)| kind.starts_with(family.as_str())) {
        let steps = match kind.split(':').nth(1).unwrap_or("") {
            "side" => count("sides"),
            "map" | "effects" => count("maps"),
            "audio" if enhanced_sound => count("sublevels"),
            "audio" => 0.,
            "textures" if core_first => 0.,
            "sound" if core_first && family == GameFamily::Swbf1 => 1.,
            // The tools' sound steps (the manifests and the Enhanced sound's check) run with it: two
            // in the 2004 game, one in the 2005 game.
            "sound" if !enhanced_sound => 0.,
            "sound" if family == GameFamily::Swbf1 => 2.,
            _ => 1.,
        };
        let pace = base(kind, book, computer, workers.max(1.), WHOLE_GAME_SOUND_MB * count("sublevels") / WHOLE_GAME_BANKS);
        limit.insert(kind.to_string(), pace.together);
        for index in 0..steps.max(0.) as u32 {
            let heavy = kind == "swbf2:audio" && (index as usize) < HEAVY_SOUND_BANKS;
            let seconds = if f64::from(index) < pace.together {
                pace.first_wave()
            } else if heavy {
                pace.middle()
            } else {
                pace.seconds
            };
            jobs.push(Job { kind: kind.to_string(), seconds, running: false });
        }
    }
    simulate(jobs, computer.cores, &limit)
}

/// What this preparation of `family` measured, written into the book: each kind's mean step and
/// the most of it that ran at once.
pub fn learn(book: &mut PaceBook, snapshot: &PrepareSnapshot, family: GameFamily) {
    book.sound_tools = SOUND_TOOLS;
    book.separate_textures_2005 = true;
    // Even an update of every map can reuse compressed copies from the previous library.
    // A scan of those folders says little about the time to encode a whole game.
    let partial_textures = family == GameFamily::Swbf2 && snapshot.steps.iter().any(|s| {
        s.cached && (s.id.starts_with("map:") || s.id.starts_with("side:") || s.id == "common")
    });
    let heavy = heavy_sound(snapshot, family);
    let mut runs: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    let mut spans: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    let mut middle: Vec<(f64, f64)> = Vec::new();
    let sound_start = snapshot
        .steps
        .iter()
        .filter(|s| s.id.starts_with("audio:"))
        .filter_map(|s| s.started_at)
        .min()
        .map(|at| at as f64);
    for step in snapshot.steps.iter().filter(|s| s.status == "done") {
        if partial_textures && step.id == "textures" {
            continue;
        }
        if let (Some(seconds), Some(at)) = (step.seconds.filter(|s| *s > 0.), step.started_at) {
            let at = at as f64;
            // A kind slowed by another is written down by its time alone.
            let kind = kind_of(family, &step.id);
            spans.entry(kind.clone()).or_default().push((at, at + seconds * 1000.));
            let seconds = match slowed_by(&kind) {
                Some((other, _)) => alone(&kind, at, seconds, &spans_of(snapshot, family, other, 0.)),
                None => seconds,
            };
            // A heavy 2005 sound bank that did not start with the first wave is paced apart.
            if heavy.contains(&step.id) && sound_start.is_some_and(|start| (at - start) / 1000. >= FIRST_WAVE) {
                middle.push((at, seconds));
                continue;
            }
            runs.entry(kind).or_default().push((at, seconds));
        }
    }
    for (kind, steps) in runs {
        let start = steps.iter().map(|(at, _)| *at).fold(f64::MAX, f64::min);
        let (first, later): (Vec<_>, Vec<_>) = steps.iter().partition(|(at, _)| (at - start) / 1000. < FIRST_WAVE);
        let mean = |v: &[&(f64, f64)]| (!v.is_empty()).then(|| v.iter().map(|(_, s)| s).sum::<f64>() / v.len() as f64);
        let intervals = spans.remove(&kind).unwrap_or_default();
        let known = book.kinds.get(&kind).copied();
        let together = if intervals.len() >= 2 { most_at_once(&intervals).max(1.) } else { known.map_or(1., |k| k.together) };
        let first_mean = mean(&first);
        let later_mean = mean(&later).or(first_mean).unwrap_or(0.);
        let first = first_mean.filter(|f| later.is_empty() || (f - later_mean).abs() > later_mean * 0.5).unwrap_or(0.);
        let mid = if kind == "swbf2:audio" && !middle.is_empty() {
            middle.iter().map(|(_, s)| s).sum::<f64>() / middle.len() as f64
        } else {
            known.map_or(0., |k| k.mid)
        };
        book.kinds.insert(kind, KindPace { seconds: later_mean, together, first: if later.is_empty() { 0. } else { first }, mid });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_desktop::prepare::{create_snapshot, PrepareStep};

    /// The tools of 30 Nov 2026 against the ones before, both run side by side at the same moment on a
    /// loaded build box: whole preparations with Enhanced sound (the 2004 game 857 s against 998 s on 4
    /// cores, 555 s against 635 s on 8; the 2005 game 1345 s against 1650 s on 4 cores), without it the 2004
    /// game 223 s against 372 s on 4 cores, the 2004 core 82.5 s against 235.0 s on 8, and the 2005 core 210.6 s against 582.4 s on 4 cores, 126.1 s
    /// against 268.5 s on 8 (where the Enhanced sound, which these tools leave as it was, is most of a whole
    /// preparation, its core saving is taken off instead). The measured preparations below are scaled by these.
    const WHOLE_2004_4: f64 = 857. / 998.;
    const WHOLE_2004_8: f64 = 555. / 635.;
    const WHOLE_2005_4: f64 = 1345.5 / 1650.2;
    const CORE_2005_8: f64 = 126.1 / 268.5;
    const CORE_2004_8: f64 = 82.5 / 235.0;
    const CORE_2005_4: f64 = 210.6 / 582.4;

    fn step(id: &str, status: &str, started: Option<u32>, seconds: Option<f64>) -> PrepareStep {
        PrepareStep {
            id: id.into(),
            kind: String::new(),
            label: id.into(),
            status: status.into(),
            detail: None,
            cached: false,
            seconds,
            started_at: started.map(Into::into),
            progress: None,
            size: None,
        }
    }

    const PC: Computer = Computer { cores: 8., score: REFERENCE_SCORE };

    #[test]
    fn only_a_computer_with_room_to_spare_prepares_behind_the_menus() {
        const GB: f64 = 1024. * 1024. * 1024.;
        for (cores, memory, first) in [
            (2., Some(8. * GB), true),
            (8., Some(3.8 * GB), true),
            (4., Some(5.8 * GB), true),
            (4., Some(6.9 * GB), false),
            (3., Some(16. * GB), false),
            (16., None, true),
        ] {
            assert_eq!(small(cores, memory), first, "{cores} cores, {memory:?}");
        }
    }

    #[test]
    fn a_kind_measured_in_this_run_sets_its_own_pace_and_the_others_follow_its_ratio() {
        let mut snap = create_snapshot();
        snap.workers = 4;
        // Two maps took 60 s each, side by side; one map and two battle sounds are still to come.
        snap.steps = vec![
            step("map:aa1", "done", Some(0), Some(60.)),
            step("map:aa2", "done", Some(0), Some(60.)),
            step("map:aa3", "pending", None, None),
            step("audio:aa1x", "pending", None, None),
            step("audio:aa2x", "pending", None, None),
        ];
        let estimate = estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, 60_000.);
        // The two maps were the first wave and ran at 60 s against this computer's expected first
        // wave: the last map (a later one) and the sounds (their first wave) are expected faster by
        // the run's factor; the sounds wait for the last map, then run side by side (two fit in 8
        // cores).
        // Two of the game's 35 banks still to make: their share of its sound.
        let left_mb = WHOLE_GAME_SOUND_MB * 2. / WHOLE_GAME_BANKS;
        let (map, sound) = (base("swbf2:map", &PaceBook::default(), PC, 8., left_mb), base("swbf2:audio", &PaceBook::default(), PC, 8., left_mb));
        assert_eq!(sound.together, 2.);
        // Two measured steps move the run's factor two sixths of the way from 1 to their ratio.
        let factor = 1. + (60. / map.first_wave() - 1.) * 2. / (2. + PRIOR_FACTOR);
        assert!((estimate.factor - factor).abs() < 1e-9, "{}", estimate.factor);
        assert!((estimate.left - (map.seconds + sound.first) * factor).abs() < 0.5, "{}", estimate.left);
        assert!(estimate.fraction > 0. && estimate.fraction < 1.);
    }

    /// An update of a whole library: the plan says most steps are done from an earlier run (no
    /// time of this run's), and the time left is the time of the few that are not.
    #[test]
    fn steps_an_earlier_run_left_done_are_not_counted_as_work_left() {
        let plan = |kept: bool| {
            let mut snap = create_snapshot();
            snap.steps = (0..30)
                .map(|n| step(&format!("map:m{n:02}"), if kept && n > 1 { "done" } else { "pending" }, None, None))
                .chain((0..12).map(|n| step(&format!("audio:b{n:02}"), if kept { "done" } else { "pending" }, None, None)))
                .collect();
            estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, 0.)
        };
        let (whole, update) = (plan(false), plan(true));
        assert!(update.left > 0. && update.left * 3. < whole.left, "an update of two maps {} s, a whole preparation {} s", update.left, whole.left);
        assert!(update.fraction > 0.5 && whole.fraction == 0., "{} {}", update.fraction, whole.fraction);
    }

    /// The Enhanced sound's check ends a preparation. The tools list it in their plan from the start
    /// (it used to appear only as it began), so the time left counts it while it waits.
    #[test]
    fn the_sound_check_is_counted_from_the_plan_on() {
        let left = |planned: bool| {
            let mut snap = create_snapshot();
            snap.steps = vec![step("map:aa1", "done", Some(0), Some(30.)), step("audio:aa1x", "pending", None, None)];
            if planned {
                snap.steps.push(step("sound:enhanced", "pending", None, None));
            }
            estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, 30_000.).left
        };
        let check = base("swbf2:sound", &PaceBook::default(), PC, 8., 0.).seconds;
        // On this computer the check is expected to take what it took with the tools of 3 Dec 2026.
        assert!(check > 5. && check < 28.3, "{check}");
        assert!(left(true) > left(false) + check * 0.5, "{} against {}", left(true), left(false));
        // A check kept from an earlier run (nothing changed: the tools tell it done at once) adds none.
        let mut snap = create_snapshot();
        snap.steps = vec![step("map:aa1", "pending", None, None), step("sound:enhanced", "done", None, None)];
        let kept = estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, 0.).left;
        snap.steps.pop();
        assert!((kept - estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, 0.).left).abs() < 1e-9);
        // The check is file calls, which cost more on Windows: only it is scaled there.
        assert_eq!((system_scale("swbf2:sound", true), system_scale("swbf1:sound", false)), (WINDOWS_SOUND_CHECK, 1.));
        assert_eq!((system_scale("swbf2:audio", true), system_scale("swbf2:map", true)), (1., 1.));
    }

    /// A book written before the sound check asked each file once keeps what it learned of every
    /// other kind and forgets the check's five minutes.
    #[test]
    fn a_book_from_the_tools_before_forgets_its_sound_check() {
        let folder = std::env::temp_dir().join(format!("bfe-pace-book-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let pace = KindPace { seconds: 300., together: 1., first: 0., mid: 0. };
        let book = |tools: u32| PaceBook {
            kinds: ["swbf2:sound", "swbf2:audio", "swbf2:map"].iter().map(|kind| (kind.to_string(), pace)).collect(),
            sound_tools: tools,
            separate_textures_2005: true,
        };
        let kinds = |tools: u32| {
            std::fs::write(folder.join(BOOK_FILE), serde_json::to_vec(&book(tools)).unwrap()).unwrap();
            load_book(&folder).kinds.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(kinds(0), ["swbf2:map"]);
        assert_eq!(kinds(1), ["swbf2:audio", "swbf2:map"]);
        assert_eq!(kinds(SOUND_TOOLS), ["swbf2:audio", "swbf2:map", "swbf2:sound"]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_508_book_only_forgets_steps_that_included_the_2005_texture_encoders() {
        let folder = std::env::temp_dir().join(format!("bfe-pace-textures-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut old = serde_json::json!({"sound_tools": SOUND_TOOLS, "kinds": {}});
        for kind in ["swbf1:map", "swbf2:audio", "swbf2:effects", "swbf2:map", "swbf2:side", "swbf2:common"] {
            old["kinds"][kind] = serde_json::json!({"seconds": 60., "together": 1., "first": 0., "mid": 0.});
        }
        std::fs::write(folder.join(BOOK_FILE), old.to_string()).unwrap();
        let mut book = load_book(&folder);
        assert_eq!(book.kinds.keys().map(String::as_str).collect::<Vec<_>>(), ["swbf1:map", "swbf2:audio", "swbf2:effects"]);
        let mut snap = create_snapshot();
        snap.steps = vec![step("map:kam1", "done", Some(0), Some(20.)), step("textures", "done", Some(20_000), Some(80.))];
        learn(&mut book, &snap, GameFamily::Swbf2);
        save_book(&folder, &book);
        assert_eq!(load_book(&folder), book);
        snap.steps[1].seconds = Some(1.);
        for cached in ["map:geo1", "side:rep", "common"] {
            let mut kept = step(cached, "done", None, None);
            kept.cached = true;
            snap.steps.push(kept);
            learn(&mut book, &snap, GameFamily::Swbf2);
            assert_eq!(book.kinds["swbf2:textures"].seconds, 80.);
            snap.steps.pop();
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn battlefront_ii_times_compression_only_when_it_will_run() {
        let counts = serde_json::json!({"maps": 24, "sides": 12, "sublevels": 35});
        let family = GameFamily::Swbf2;
        let mut book = PaceBook::default();
        let core = core_plan(family, &counts, &book, PC, 4.);
        let textures = base("swbf2:textures", &book, PC, 4., 0.).seconds;
        assert!(textures > 0.);
        assert!((plan(family, &counts, false, &book, PC, 4.) - core - textures).abs() < 1e-6);
        let mut snap = create_snapshot();
        snap.steps = vec![step("textures", "pending", None, None)];
        assert!((estimate(&snap, family, &book, PC, 0.).left - textures).abs() < 1e-6);
        snap.steps[0].status = "off".into();
        assert_eq!(estimate(&snap, family, &book, PC, 0.).left, 0.);
        book.kinds.insert("swbf2:textures".into(), KindPace { seconds: 90., together: 1., first: 0., mid: 0. });
        assert_eq!(core_plan(family, &counts, &book, PC, 4.), core);
        assert!((plan(family, &counts, false, &book, PC, 4.) - core - 90.).abs() < 1e-6);
    }

    #[test]
    fn the_reference_computer_is_expected_to_take_what_it_took() {
        let reference = Computer { cores: 50., score: REFERENCE_SCORE };
        let swbf2 = plan(GameFamily::Swbf2, &serde_json::json!({"maps": 24, "sides": 12, "sublevels": 35}), true, &PaceBook::default(), reference, 6.);
        // That run's 2005 core phase was 338 s (REFERENCE), taken down by the core ratio measured on 8 cores.
        // The rest of it (338 s to 811 s) was the Enhanced sound, now that share of its time.
        let swbf2_now = 811. - 338. * (1. - CORE_2005_8) - (811. - 338.) * (1. - SOUND_NOW_2005);
        assert!((swbf2 - swbf2_now).abs() < swbf2_now * 0.1, "{swbf2} against {swbf2_now}");
        let swbf1 = plan(GameFamily::Swbf1, &serde_json::json!({"maps": 17, "sides": 11, "sublevels": 30}), true, &PaceBook::default(), reference, 6.);
        // Its 2004 core was the chain catalog, army, shared step, menus, HUD (134.4 s by the pace before these
        // tools), taken down by the core ratio measured on 8 cores.
        let swbf1_now = 268. - 134.4 * (1. - CORE_2004_8) - (268. - 134.4) * (1. - SOUND_NOW_2004);
        println!("PLAN {swbf1:.0} s against {swbf1_now:.0} s, {swbf2:.0} s against {swbf2_now:.0} s");
        assert!((swbf1 - swbf1_now).abs() < swbf1_now * 0.2, "{swbf1} against {swbf1_now}");
    }

    #[test]
    fn a_four_core_computer_is_expected_to_take_what_it_took() {
        // A quiet 4-core graphics host of 27 Nov 2026 (604 M steps/s on one core), both games without
        // Enhanced sound: the 2004 shared step 80.8 s, interface 70.3 s, HUD 53.9 s, a map 59.6 s four
        // at a time, an army 11.5 s; the 2005 maps 31.6 s alone two at a time (beside the effects
        // packs longer), effects packs 20.2 s, the shared step 43.2 s, armies 11.1 s. Each times what the
        // tools of 30 Nov 2026 take against those (the factors in REFERENCE).
        let four = Computer { cores: 4., score: 604. };
        let pace = |kind: &str| base(kind, &PaceBook::default(), four, 4., WHOLE_GAME_SOUND_MB);
        for (kind, took) in [
            ("swbf1:common", 80.8 * 0.27),
            ("swbf1:shell", 70.3 * 0.25),
            ("swbf1:hud", 53.9 * 0.1 / 26.3),
            ("swbf1:map", 59.6 * 0.27),
            ("swbf1:side", 11.5 * 0.26),
            // Remove the share now counted by the separate texture step. The whole-game
            // checks below still use the original measurements including compression.
            ("swbf2:map", 31.6 * 0.4 * extraction_share(4.)),
            ("swbf2:effects", 20.2 * 0.26),
            ("swbf2:common", 43.2 * 0.55 * extraction_share(4.)),
            ("swbf2:side", 11.1 * extraction_share(4.)),
        ] {
            assert!((pace(kind).seconds - took).abs() < took * 0.15, "{kind}: {:?}", pace(kind));
        }
        // The sound steps of two whole preparations with Enhanced sound on that host type: a later
        // 2004 sound step two at a time 49 s and 37.4 s, the first 2005 sounds 958 s and 745 s (624
        // and 647 M steps/s), each times the measured share of the sound stage now: the paces lie
        // between, within a seventh of each.
        for (score, swbf1_sound, first_sound) in [(624., 49. * SOUND_NOW_2004, 958. * SOUND_NOW_2005), (647., 37.4 * SOUND_NOW_2004, 745. * SOUND_NOW_2005)] {
            let host = Computer { cores: 4., score };
            let sound = |kind: &str| base(kind, &PaceBook::default(), host, 4., WHOLE_GAME_SOUND_MB);
            assert!((sound("swbf1:audio").seconds - swbf1_sound).abs() < swbf1_sound * 0.14, "{score}: {:?}", sound("swbf1:audio"));
            assert!((sound("swbf2:audio").first - first_sound).abs() < first_sound * 0.14, "{score}: {:?}", sound("swbf2:audio"));
        }
        assert_eq!(pace("swbf1:audio").together, 2.);
        assert_eq!(pace("swbf1:map").together, 4.);
        assert_eq!(pace("swbf2:map").together, 2.);
        // Whole games as the first screen plans them, against those preparations: without Enhanced
        // sound 353 s and 570 s (604), with it 910 s and 1606 s (647), the Enhanced sound's part of those
        // (with less without) taken down to its share now.
        let sound_now = |without: f64, with: f64, share: f64| without + (with - without) * share;
        let counts1 = serde_json::json!({"maps": 17, "sides": 11, "sublevels": 30});
        let counts2 = serde_json::json!({"maps": 24, "sides": 12, "sublevels": 35});
        let book = PaceBook::default();
        let on = Computer { cores: 4., score: 647. };
        for (planned, took) in [
            (plan(GameFamily::Swbf1, &counts1, false, &book, four, 4.), 353. * 223.1 / 372.1),
            (plan(GameFamily::Swbf2, &counts2, false, &book, four, 4.), 570. * CORE_2005_4),
            (plan(GameFamily::Swbf1, &counts1, true, &book, on, 4.), sound_now(353. * 223.1 / 372.1, 910. * WHOLE_2004_4, SOUND_NOW_2004)),
            (plan(GameFamily::Swbf2, &counts2, true, &book, on, 4.), sound_now(570. * CORE_2005_4, 1606. * WHOLE_2005_4, SOUND_NOW_2005)),
        ] {
            println!("PLAN {planned:.0} s against {took} s");
            assert!((planned - took).abs() < took * 0.15, "{planned} against {took}");
        }
    }

    #[test]
    fn a_sixteen_core_computer_is_expected_to_take_what_it_took() {
        // A build box pinned to 16 cores beside other work (457 M steps/s on one core, 27 Nov 2026),
        // both games with Enhanced sound, the 2004 maps six at a time: 468 s and 1164 s.
        let sixteen = Computer { cores: 16., score: 457. };
        let book = PaceBook::default();
        let swbf1 = plan(GameFamily::Swbf1, &serde_json::json!({"maps": 17, "sides": 11, "sublevels": 30}), true, &book, sixteen, 6.);
        let swbf2 = plan(GameFamily::Swbf2, &serde_json::json!({"maps": 24, "sides": 12, "sublevels": 35}), true, &book, sixteen, 6.);
        println!("PLAN {swbf1:.0} s against 468 s, {swbf2:.0} s against 1164 s");
        // Its 2004 core with these tools takes what it took on 8 cores of that box type (82.5 s); the rest of
        // the whole (taken down by the ratio measured on 8 cores) was the Enhanced sound, now that share of it.
        let swbf1_now = 82.5 + (468. * WHOLE_2004_8 - 82.5) * SOUND_NOW_2004;
        println!("PLAN 2004 {swbf1:.0} s against {swbf1_now:.0} s");
        assert!((swbf1 - swbf1_now).abs() < swbf1_now * 0.15, "{swbf1} against {swbf1_now}");
        // Its 2005 core by the pace before these tools: 450 s, taken down by the core ratio measured on 8 cores.
        // The rest (450 s to 1164 s) was the Enhanced sound, now that share of its time.
        let swbf2_now = 1164. - 450. * (1. - CORE_2005_8) - (1164. - 450.) * (1. - SOUND_NOW_2005);
        println!("PLAN 2005 {swbf2:.0} s against {swbf2_now:.0} s");
        assert!((swbf2 - swbf2_now).abs() < swbf2_now * 0.15, "{swbf2} against {swbf2_now}");
    }

    #[test]
    fn a_map_beside_effects_packs_goes_slower_and_counts_by_its_time_alone() {
        let limit: BTreeMap<String, f64> = [("swbf2:map".to_string(), 2.), ("swbf2:effects".to_string(), 2.)].into_iter().collect();
        let job = |kind: &str, seconds: f64| Job { kind: kind.into(), seconds, running: false };
        // A 30 s map beside a 20 s effects pack: 20 s at its slower rate, then the rest alone.
        let both = simulate(vec![job("swbf2:effects", 20.), job("swbf2:map", 30.)], 4., &limit);
        assert!((both - (20. + 30. - 20. / MAP_BESIDE_EFFECTS)).abs() < 1e-6, "{both}");
        // Nothing slows a map once the packs are done, nor the packs beside a map.
        let after = simulate(vec![job("swbf2:map", 30.)], 4., &limit);
        assert!((after - 30.).abs() < 1e-9, "{after}");
        // A map measured beside the packs for all of its 57 s is written down as 30 s alone; one
        // after them as what it took.
        let mut snap = create_snapshot();
        snap.steps = vec![
            step("effects:aa1", "done", Some(0), Some(60.)),
            step("map:aa1", "done", Some(0), Some(57.)),
            step("map:aa2", "done", Some(1_000), Some(57.)),
        ];
        let mut book = PaceBook::default();
        learn(&mut book, &snap, GameFamily::Swbf2);
        assert!((book.kinds["swbf2:map"].seconds - 30.).abs() < 1e-9, "{:?}", book.kinds["swbf2:map"]);
        snap.steps = vec![step("effects:aa1", "done", Some(0), Some(10.)), step("map:aa1", "done", Some(20_000), Some(40.))];
        let mut book = PaceBook::default();
        learn(&mut book, &snap, GameFamily::Swbf2);
        assert!((book.kinds["swbf2:map"].seconds - 40.).abs() < 1e-9, "{:?}", book.kinds["swbf2:map"]);
    }

    #[test]
    fn a_book_from_this_computer_wins_over_the_reference_and_learning_fills_it() {
        let mut snap = create_snapshot();
        snap.steps = vec![
            step("side:all", "done", Some(0), Some(12.)),
            step("side:imp", "done", Some(0), Some(14.)),
            step("side:rep", "done", Some(20_000), Some(10.)),
        ];
        let mut book = PaceBook::default();
        learn(&mut book, &snap, GameFamily::Swbf1);
        // Two first-wave armies (12 s, 14 s) and a later one (10 s): close enough to be one pace,
        // the later one's.
        let side = book.kinds["swbf1:side"];
        assert!((side.seconds - 10.).abs() < 1e-9, "{side:?}");
        assert_eq!(side.first, 0.);
        assert_eq!(side.together, 2.);
        // The book's own pace is what the plan uses for that kind.
        let counts = serde_json::json!({"maps": 0, "sides": 4, "sublevels": 0});
        let without = plan(GameFamily::Swbf1, &counts, true, &PaceBook::default(), PC, 4.);
        book.kinds.insert("swbf1:side".into(), KindPace { seconds: 1., together: 4., first: 0., mid: 0. });
        let with_book = plan(GameFamily::Swbf1, &counts, true, &book, PC, 4.);
        assert!(with_book < without, "{with_book} {without}");
    }

    #[test]
    fn a_slower_computer_is_expected_to_take_longer_before_anything_ran() {
        let counts = serde_json::json!({"maps": 24, "sides": 12, "sublevels": 35});
        let fast = plan(GameFamily::Swbf2, &counts, true, &PaceBook::default(), Computer { cores: 50., score: REFERENCE_SCORE }, 6.);
        let slow = plan(GameFamily::Swbf2, &counts, true, &PaceBook::default(), Computer { cores: 4., score: REFERENCE_SCORE / 2. }, 3.);
        assert!(slow > fast * 3., "{fast} {slow}");
    }

    #[test]
    fn the_first_steps_of_a_kind_starting_one_by_one_do_not_set_how_many_run_at_once() {
        let mut snap = create_snapshot();
        let mut steps = vec![step("audio:s0", "running", Some(0), None), step("audio:s1", "running", Some(1_000), None)];
        steps.extend((2..30).map(|i| step(&format!("audio:s{i}"), "pending", None, None)));
        snap.steps = steps;
        let fifty = Computer { cores: 50., score: REFERENCE_SCORE };
        let estimate = estimate(&snap, GameFamily::Swbf1, &PaceBook::default(), fifty, 2_000.);
        // 30 sounds of 44.1 s, twelve at a time on the 50-thread computer (four workers each): three
        // rounds, not fifteen.
        assert!(estimate.left < 44.1 * 4., "{}", estimate.left);
    }

    #[test]
    fn a_step_past_its_pace_is_flagged_and_counted_as_nearly_done() {
        let mut snap = create_snapshot();
        snap.steps = vec![step("audio:bank", "running", Some(0), None)];
        let estimate = estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, 1_000_000.);
        assert!(estimate.overrun);
        // 1000 s in, past its 148 s pace: about a third more of what it has taken.
        assert!((estimate.left - 300.).abs() < 1., "{}", estimate.left);
    }

    #[test]
    fn a_step_that_says_how_far_it_is_counts_once_it_has_come_along() {
        let left = |progress: Option<f64>, now_ms: f64| {
            let mut snap = create_snapshot();
            let mut running = step("audio:bank", "running", Some(0), None);
            running.progress = progress;
            snap.steps = vec![running];
            estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), PC, now_ms).left
        };
        // Alone and halfway after 1000 s: as long again, whatever its pace says.
        assert!((left(Some(0.5), 1_000_000.) - 1000.).abs() < 1.);
        // Three percent after 10 s says little: the pace counts, not 323 s at that rate.
        assert!((left(Some(0.03), 10_000.) - left(None, 10_000.)).abs() < 1.);
        // Twelve at once, each halfway after 1000 s: their time is two thirds gone (0.5 to the
        // power 0.6), so a third of the 1000 s each is left, side by side.
        let mut snap = create_snapshot();
        snap.steps = (0..12)
            .map(|i| {
                let mut running = step(&format!("audio:b{i}"), "running", Some(0), None);
                running.progress = Some(0.5);
                running
            })
            .collect();
        let fifty = Computer { cores: 50., score: REFERENCE_SCORE };
        let gone = 0.5_f64.powf(PROGRESS_CURVE);
        let crowded = estimate(&snap, GameFamily::Swbf2, &PaceBook::default(), fifty, 1_000_000.).left;
        assert!((crowded - 1000. * (1. - gone) / gone).abs() < 1., "{crowded}");
    }

    /// Replays a preparation's logged events (`BFE_PACE_LOG`: lines `@@{json}` with `time`) for
    /// `BFE_PACE_FAMILY` and prints, every ten seconds of the log, the estimate against the true time
    /// left; with `BFE_PACE_CORES` and `BFE_PACE_SCORE` it is estimated as on that computer.
    #[test]
    #[ignore]
    fn replay_a_logged_preparation() {
        let Ok(path) = std::env::var("BFE_PACE_LOG") else { return };
        let family = GameFamily::parse(&std::env::var("BFE_PACE_FAMILY").unwrap_or_default()).unwrap_or(GameFamily::Swbf1);
        let number = |name: &str, default: f64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let computer = Computer { cores: number("BFE_PACE_CORES", 50.), score: number("BFE_PACE_SCORE", REFERENCE_SCORE) };
        let events: Vec<serde_json::Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("@@"))
            .filter_map(|json| serde_json::from_str(json).ok())
            .collect();
        let start = events.first().and_then(|e| e["time"].as_f64()).unwrap();
        let end = events.last().and_then(|e| e["time"].as_f64()).unwrap();
        let mut snap = create_snapshot();
        let mut next = 0.;
        let (mut worst, mut worst_shown): (f64, f64) = (0., 0.);
        let (mut seconds, mut inside, mut rises) = (0usize, 0usize, 0usize);
        let mut previous: Option<f64> = None;
        // The shown time as the preparing screen keeps it, the estimate taken every second.
        let clock = std::time::Instant::now();
        let mut shown: Option<crate::app::first_run::ShownLeft> = None;
        for event in &events {
            let t = event["time"].as_f64().unwrap();
            while t - start >= next {
                let at = (start + next) * 1000.;
                let estimate = estimate(&snap, family, &PaceBook::default(), computer, at);
                let now = clock + std::time::Duration::from_secs_f64(next);
                // As the client: the steady count starts once the tools have planned some work, and
                // a time once shown counts down by itself while there is no estimate.
                // (planned: a plan with maps in it, as the client's own `work` reads it)
                let planned = snap.steps.iter().any(|s| s.id.starts_with("map:")) && estimate.left > 0.;
                shown = crate::app::first_run::keep_shown(shown, planned.then_some(estimate.left), now);
                let value = shown.map_or(estimate.left, |s| s.left);
                let truth = end - start - next;
                if next >= 60. && truth > 30. {
                    worst = worst.max(((estimate.left - truth) / truth).abs());
                    worst_shown = worst_shown.max(((value - truth) / truth).abs());
                }
                // After a minute, allow 20% error in the estimate, or one minute when under five remain.
                if next >= 60. && truth > 0. {
                    seconds += 1;
                    let off = (value - truth).abs();
                    inside += usize::from(off <= 0.2 * truth || (truth < 300. && off <= 60.));
                }
                // Rises of the steady count (the first shown number after the plan is not one).
                if let Some(before) = previous.filter(|_| shown.is_some()) {
                    rises += usize::from(value > before + 3.);
                }
                previous = shown.map(|s| s.left);
                if next % 10. == 0. {
                    println!(
                        "PACE {next:5.0} s  estimate {:6.0}  shown {value:6.0}  true {truth:6.0}  {:+4.0} %  shown {:+4.0} %",
                        estimate.left,
                        (estimate.left - truth) / truth.max(1.) * 100.,
                        (value - truth) / truth.max(1.) * 100.
                    );
                }
                if next % 10. == 0. && std::env::var_os("BFE_PACE_STEPS").is_some() {
                    let mut by: BTreeMap<String, usize> = BTreeMap::new();
                    for step in snap.steps.iter().filter(|s| s.status != "done") {
                        *by.entry(format!("{} {}", kind_of(family, &step.id), step.status)).or_default() += 1;
                    }
                    println!("PACE   steps {by:?}");
                }
                next += 1.;
            }
            bfe_desktop::prepare::apply_event(&mut snap, event, (t * 1000.) as _);
        }
        println!("PACE worst after the first minute (truth over 30 s): estimate {:.0} %, shown {:.0} %", worst * 100., worst_shown * 100.);
        println!(
            "PACE bar: {inside} of {seconds} seconds inside ({:.0} %), rises over 3 s: {rises}",
            inside as f64 * 100. / seconds.max(1) as f64
        );
    }

    #[test]
    fn the_measurement_names_cores_and_a_positive_speed() {
        let measured = measure();
        assert!(measured.cores >= 1. && measured.score > 0.);
    }
}
