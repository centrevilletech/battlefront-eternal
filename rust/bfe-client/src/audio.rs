//! Device quantum adaptation for audio/spatial.js::Renderer.build's Rust Master.
//! cpal buffers need not be multiples of the engine's 128-frame quantum. Keep
//! the unused samples, so a short callback never advances or loses DSP time.
use ::audio::{master::Master, FRAMES};
use cpal::{traits::{DeviceTrait, HostTrait, StreamTrait}, FromSample, SizedSample};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU64, AtomicU32, AtomicUsize, Ordering}};

pub mod negotiate;

// Why the output device would not open, for the menus to show (empty while it plays).
static PROBLEM: Mutex<String> = Mutex::new(String::new());
/// Why there is no sound, in the menus' words: empty while the output device plays.
pub fn problem() -> String {
    PROBLEM.lock().map(|p| p.clone()).unwrap_or_default()
}
fn set_problem(error: Option<&str>) {
    if let Ok(mut problem) = PROBLEM.lock() {
        *problem = error.map_or_else(String::new, |e| format!("NO SOUND: THE AUDIO OUTPUT DID NOT OPEN ({}). TRY ANOTHER FORMAT OR DEVICE IN THE SYSTEM'S SOUND SETTINGS", e.to_uppercase()));
    }
}

// What the output device can take, learnt when it opens: its own channel
// count (what Automatic follows) and the most it accepts at 48 kHz; and the
// channel count the battle's output layout wants, which reopens the device.
// The widths it takes are a mask (bit n: n channels); a width it would not
// open is struck off. Each open (or failure) moves the generation on, so a
// battle re-resolves its layout against what the device really plays.
static DEVICE_DEFAULT: AtomicUsize = AtomicUsize::new(2);
static DEVICE_WIDTHS: AtomicU32 = AtomicU32::new(1 << 2);
static STRUCK: AtomicU32 = AtomicU32::new(0);
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);
static WANTED: AtomicUsize = AtomicUsize::new(2);
/// The output device's own channel count and the widths it plays (bit n: n channels; stereo always).
pub fn device_channels() -> (usize, u32) {
    (DEVICE_DEFAULT.load(Ordering::Relaxed), (DEVICE_WIDTHS.load(Ordering::Relaxed) & !STRUCK.load(Ordering::Relaxed)) | 1 << 2)
}
/// Moves on whenever the device is opened again or a width is struck off.
pub fn device_generation() -> u64 {
    DEVICE_GENERATION.load(Ordering::Relaxed)
}
/// The device would not play `channels` wide: no layout asks for that again.
pub fn strike_width(channels: usize) {
    if channels != 2 && channels < 32 {
        STRUCK.fetch_or(1u32 << channels, Ordering::Relaxed);
        DEVICE_GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}
/// The battle's layout asks the device for this many channels.
pub fn want_channels(channels: usize) {
    WANTED.store(channels, Ordering::Relaxed);
}
pub fn wanted_channels() -> usize {
    WANTED.load(Ordering::Relaxed)
}
/// Which of an output layout's channels (L R C LFE SL SR; FL FR FC LFE BL BR SL
/// SR TFL TFR TBL TBR) device channel `device` plays. Windows and macOS take
/// that order as it is. ALSA's (Linux) puts the rear pair before the centre
/// and LFE: FL FR RL RR FC LFE [SL SR]. ALSA has no 12-channel order; the
/// PipeWire plugin's is FL FR FC LFE SL SR RL RR and the four heights.
pub fn order(channels: usize, device: usize) -> usize {
    if !cfg!(target_os = "linux") {
        return device;
    }
    match (channels, device) {
        (6 | 8, 2) => 4,
        (6 | 8, 3) => 5,
        (6 | 8, 4) => 2,
        (6 | 8, 5) => 3,
        (12, 4) => 6,
        (12, 5) => 7,
        (12, 6) => 4,
        (12, 7) => 5,
        (_, d) => d,
    }
}

#[cfg(test)]
mod order_tests {
    #[test]
    fn every_layout_channel_reaches_one_device_channel() {
        for channels in [2, 6, 8, 12] {
            let mut seen: Vec<usize> = (0..channels).map(|d| super::order(channels, d)).collect();
            seen.sort();
            assert_eq!(seen, (0..channels).collect::<Vec<_>>());
        }
    }
}

/// The order to try the listed output devices in, as indices into `names`
/// (`default`: the system's default device's name, among them). A device named
/// with BFE_AUDIO_DEVICE is the only one tried: the player chose it. Otherwise
/// on Linux (`prefer_servers`) the PulseAudio device, then the PipeWire one,
/// come before the default: ALSA's default can point at a fixed output (a
/// monitor's HDMI) while the desktop's chosen output lives in its sound
/// server, and a server device follows that choice, during play too. PipeWire
/// desktops answer as PulseAudio as well, while a PulseAudio desktop may run
/// PipeWire for screen sharing alone, with no output to play on. Where no
/// server device is listed (plain ALSA) the default is all there is. Devices
/// are probed in this order, so a server that is not running falls through.
fn trial_order(names: &[String], forced: Option<&str>, default: Option<&str>, prefer_servers: bool) -> Result<Vec<usize>, String> {
    if let Some(want) = forced.map(str::trim).filter(|want| !want.is_empty()) {
        return match names.iter().position(|name| name.eq_ignore_ascii_case(want)) {
            Some(index) => Ok(vec![index]),
            None => Err(format!("no audio output device named {want} (BFE_AUDIO_DEVICE)")),
        };
    }
    let mut order = Vec::new();
    if prefer_servers {
        for server in ["pulse", "pipewire"] {
            if let Some(index) = names.iter().position(|name| name.as_str() == server) {
                order.push(index);
            }
        }
    }
    if let Some(index) = default.and_then(|name| names.iter().position(|listed| listed.as_str() == name)) {
        if !order.contains(&index) {
            order.push(index);
        }
    }
    if order.is_empty() { Err("no audio output device".into()) } else { Ok(order) }
}

#[cfg(test)]
mod trial_order_tests {
    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }
    #[test]
    fn linux_tries_the_sound_servers_before_the_alsa_default() {
        let listed = names(&["null", "default", "pulse", "pipewire", "hw:CARD=HDMI,DEV=0"]);
        assert_eq!(super::trial_order(&listed, None, Some("default"), true), Ok(vec![2, 3, 1]));
        let pulse_only = names(&["default", "pulse"]);
        assert_eq!(super::trial_order(&pulse_only, None, Some("default"), true), Ok(vec![1, 0]));
        // A server is still tried when the system names no default at all.
        assert_eq!(super::trial_order(&listed, None, None, true), Ok(vec![2, 3]));
    }
    #[test]
    fn plain_alsa_and_other_systems_keep_the_default() {
        let listed = names(&["null", "default", "pipewire"]);
        assert_eq!(super::trial_order(&listed, None, Some("default"), false), Ok(vec![1]));
        let alsa_only = names(&["null", "default", "hw:CARD=PCH,DEV=0"]);
        assert_eq!(super::trial_order(&alsa_only, None, Some("default"), true), Ok(vec![1]));
    }
    #[test]
    fn a_device_the_player_named_is_the_only_one_tried() {
        let listed = names(&["default", "pipewire", "hw:CARD=PCH,DEV=0"]);
        assert_eq!(super::trial_order(&listed, Some("default"), Some("default"), true), Ok(vec![0]));
        assert_eq!(super::trial_order(&listed, Some(" HW:CARD=PCH,DEV=0 "), Some("default"), true), Ok(vec![2]));
        assert!(super::trial_order(&listed, Some("headphones"), Some("default"), true).is_err());
        // An empty value names nothing and does not count as a choice.
        assert_eq!(super::trial_order(&listed, Some("  "), Some("default"), true), Ok(vec![1, 0]));
    }
    #[test]
    fn no_usable_device_is_an_error() {
        assert!(super::trial_order(&names(&["null"]), None, None, true).is_err());
        assert!(super::trial_order(&[], None, Some("default"), true).is_err());
    }
}

// Device diagnostics never take the render thread lock. Relaxed atomics are
// sufficient because none of these counters publishes audio sample ownership.
#[derive(Default)]
pub struct Status {
    pub blocks: AtomicU64,
    pub failed: AtomicBool,
    pub peak: AtomicU32,
}

// One callback closure exclusively owns this processor and its PCM. The
// window never reaches into DSP state while the device thread is rendering.
// Loading and validation finish before the stream can invoke its callback.
pub struct MasterOutput {
    master: Master,
    pcm: Vec<f32>,
    source: usize,
    feeds: [f32; FRAMES * 2],
    output: [f32; FRAMES * 2],
    next: usize,
    block: u64,
}
impl MasterOutput {
    // Master::new reserves reverb and limiter scratch for the fixed quantum.
    // Reject incomplete stereo frames before moving PCM to the callback.
    pub fn new(rate: u32, pcm: Vec<f32>) -> Result<Self, String> {
        if !(8000..=192000).contains(&rate) || pcm.len() % 2 != 0 || pcm.iter().any(|v| !v.is_finite()) {
            return Err("PCM must be finite interleaved stereo at a supported sample rate".into());
        }
        Ok(Self { master: Master::new(rate as f64, 2, -1.0, 0.1, 0.005, cfg!(target_arch = "x86_64")),
            pcm, source: 0, feeds: [0.0; FRAMES * 2], output: [0.0; FRAMES * 2], next: FRAMES * 2, block: 0 })
    }
    // Output remains planar inside Master, matching the client DSP stores.
    // Only this final copy interleaves it into the device buffer. An odd-sized
    // callback preserves both its channel position and remaining quantum.
    pub fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T], status: &Status) {
        let mut peak = 0.0f32;
        for sample in data {
            if self.next == FRAMES * 2 {
                // Decoded PCM is admitted once. A capture with no audio supplies
                // silence through the same chain; it never selects another DSP.
                for frame in 0..FRAMES {
                    for channel in 0..2 {
                        self.feeds[channel * FRAMES + frame] = self.pcm.get(self.source).copied().unwrap_or(0.0);
                        if !self.pcm.is_empty() { self.source = (self.source + 1) % self.pcm.len(); }
                    }
                }
                self.master.process(&self.feeds, None, &[0.0; FRAMES], None, None, self.block, &mut self.output);
                self.block += 1;
                status.blocks.fetch_add(1, Ordering::Relaxed);
                self.next = 0;
            }
            let value = self.output[(self.next % 2) * FRAMES + self.next / 2];
            peak = peak.max(value.abs());
            *sample = T::from_sample(value);
            self.next += 1;
        }
        // Aggregate metering once per callback, rather than one atomic update
        // per sample. This counter is diagnostic, not part of the audio graph.
        status.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
    }
}

/// Shared audio router keeping one `cpal` stream open across the standalone
/// application lifecycle (startup -> shell -> battle -> shell).
#[derive(Default)]
pub struct SharedAudioRouter {
    pub shell: Mutex<Option<bfe_shell::audio::ShellAudioMixer>>,
    pub live: Mutex<Option<crate::online::sound::LiveOutput>>,
    /// The speaker test of the battle's AUDIO DETAILS: while one plays it is all the device hears.
    test: Mutex<Option<SpeakerTest>>,
}

const TEST_RATE: f64 = 48_000.0;
const BURST: f64 = 1.2;
const GAP: f64 = 0.25;
const AROUND: f64 = 6.0;

/// The speaker test of the battle's AUDIO DETAILS (`AudioPanel.test` and `around`): pink
/// noise on one speaker at a time, the LFE a 50 Hz tone, or a burst carried once round the room from ahead to the
/// left through the layout's panning. It plays in the output layout's channels; while it plays it is all the device
/// hears.
pub struct SpeakerTest {
    // The layout's channels and the speakers to sound in turn (or the sweep).
    channels: usize,
    lfe: i32,
    turn: Vec<usize>,
    around: Option<audio::mixer::Mixer>,
    frame: u64,
    rng: u32,
    b: [f32; 7],
    gains: Vec<f32>,
    scratch: Vec<f32>,
}

impl SpeakerTest {
    /// `kind`: a channel index of the battle's layout, `all`, or `around`.
    pub fn new(kind: &str) -> Option<Self> {
        let layout = crate::online::sound_output::current_layout();
        let channels = layout.speakers.len();
        let (turn, around) = match kind {
            "all" => ((0..channels).collect(), None),
            "around" => {
                let law = if channels == 2 { audio::mixer::PANPOT } else { audio::mixer::VBAP };
                (Vec::new(), Some(audio::mixer::Mixer::new(1, channels, law, None, layout.speakers)))
            }
            // The stereo panel's names, kept for old saved actions.
            "left" => (vec![0], None),
            "right" => (vec![1], None),
            n => (vec![n.parse::<usize>().ok().filter(|c| *c < channels)?], None),
        };
        Some(Self { channels, lfe: layout.lfe, turn, around, frame: 0, rng: 0x1234_5678, b: [0.0; 7], gains: vec![0.0; channels],
            scratch: vec![0.0; channels * audio::FRAMES] })
    }

    fn length(&self) -> f64 {
        if self.around.is_some() { AROUND } else { self.turn.len() as f64 * (BURST + GAP) }
    }

    fn pink(&mut self) -> f32 {
        // Paul Kellet's pink filter over white noise, as the panel's.
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let w = (self.rng >> 8) as f32 / 8_388_608.0 - 1.0;
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + w * 0.055_517_9;
        b[1] = 0.99332 * b[1] + w * 0.075_075_9;
        b[2] = 0.969 * b[2] + w * 0.153_852;
        b[3] = 0.8665 * b[3] + w * 0.310_485_6;
        b[4] = 0.55 * b[4] + w * 0.532_952_2;
        b[5] = -0.7616 * b[5] - w * 0.016_898;
        let v = (b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362) * 0.11;
        b[6] = w * 0.115_926;
        v
    }

    /// The next frame in the layout's channels, or false once the test is over.
    fn next(&mut self, out: &mut [f32]) -> bool {
        out.fill(0.0);
        let t = self.frame as f64 / TEST_RATE;
        self.frame += 1;
        if t >= self.length() {
            return false;
        }
        let pink = self.pink();
        if let Some(mixer) = &mut self.around {
            // Ahead, then round to the left, once (x right, z back).
            if self.frame % audio::FRAMES as u64 == 1 {
                let a = t / AROUND * std::f64::consts::TAU;
                mixer.take(&[0.0, -a.sin() as f32, 0.0, -a.cos() as f32, 0.0, 0.0], self.frame == 1);
                let input = [1.0f32; audio::FRAMES];
                let mut block = audio::BlockMut { data: &mut self.scratch, channels: self.channels, frames: audio::FRAMES };
                mixer.process(&input, &[1], &mut block, None);
                for c in 0..self.channels {
                    self.gains[c] = self.scratch[c * audio::FRAMES + audio::FRAMES - 1];
                }
            }
            let fade = (t.min(AROUND - t) / 0.02).clamp(0.0, 1.0) as f32;
            for (o, g) in out.iter_mut().zip(&self.gains) {
                *o = pink * 0.3 * fade * g;
            }
            return true;
        }
        let slot = (t / (BURST + GAP)) as usize;
        let at = t - slot as f64 * (BURST + GAP);
        let Some(&channel) = self.turn.get(slot) else { return false };
        if at >= BURST || channel >= out.len() {
            return true;
        }
        out[channel] = if channel as i32 == self.lfe {
            // A 50 Hz tone for the subwoofer, 50 ms ramps.
            let ramp = (at.min(BURST - at) / 0.05).clamp(0.0, 1.0);
            (0.25 * ramp * (std::f64::consts::TAU * 50.0 * at).sin()) as f32
        } else {
            let fade = (at.min(BURST - at) / 0.02).clamp(0.0, 1.0) as f32;
            pink * 0.35 * fade
        };
        true
    }
}

impl SharedAudioRouter {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set_shell(&self, mixer: Option<bfe_shell::audio::ShellAudioMixer>) {
        if let Ok(mut guard) = self.shell.lock() {
            *guard = mixer;
        }
    }

    /// Starts the named speaker test (`left`, `right`, `all`, `around`), or stops the one playing (`None`).
    pub fn speaker_test(&self, kind: Option<&str>) {
        if let Ok(mut guard) = self.test.lock() {
            *guard = kind.and_then(SpeakerTest::new);
            if std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
                eprintln!("[speaker test] {kind:?}");
            }
        }
    }

    pub fn testing(&self) -> bool {
        self.test.lock().is_ok_and(|test| test.is_some())
    }

    pub fn set_live(&self, live: Option<crate::online::sound::LiveOutput>) {
        if let Ok(mut guard) = self.live.lock() {
            *guard = live;
        }
    }

    pub fn pump_headless(&self, status: &Status, scratch: &mut [f32; FRAMES * 2]) {
        if let Ok(mut test_guard) = self.test.try_lock() {
            if let Some(test) = test_guard.as_mut() {
                let mut done = false;
                let mut layout = [0.0f32; 12];
                for frame in scratch.chunks_mut(2) {
                    done = done || !test.next(&mut layout[..test.channels]);
                    if done { layout.fill(0.0); }
                    frame[0] = layout[0];
                    frame[1] = layout[1];
                }
                if done {
                    *test_guard = None;
                    if std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
                        eprintln!("[speaker test] done");
                    }
                }
                return;
            }
        }
        if let Ok(mut live_guard) = self.live.try_lock() {
            if let Some(live) = live_guard.as_mut() {
                // No device: the battle's sounds move on at the device's pace, unmixed.
                live.headless = true;
                live.fill(scratch, 2, status);
                return;
            }
        }
        if let Ok(mut shell_guard) = self.shell.try_lock() {
            if let Some(shell) = shell_guard.as_mut() {
                shell.render_interleaved(scratch);
                status.blocks.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

pub struct DynamicOutput {
    router: Arc<SharedAudioRouter>,
    shell_block: [f32; FRAMES * 2],
    shell_pos: usize,
    // The device's channels per frame; the menus and the test play on the
    // first two.
    channels: usize,
}

impl DynamicOutput {
    pub fn new(router: Arc<SharedAudioRouter>, channels: usize) -> Self {
        Self {
            router,
            shell_block: [0.0; FRAMES * 2],
            shell_pos: FRAMES * 2,
            channels: channels.max(1),
        }
    }

    pub fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T], status: &Status) {
        let channels = self.channels;
        if let Ok(mut test_guard) = self.router.test.try_lock() {
            if let Some(test) = test_guard.as_mut() {
                let mut done = false;
                let mut layout = [0.0f32; 12];
                let have = test.channels;
                for frame in data.chunks_mut(channels) {
                    done = done || !test.next(&mut layout[..have]);
                    if done { layout.fill(0.0); }
                    for (device, sample) in frame.iter_mut().enumerate() {
                        let source = order(have, device);
                        *sample = T::from_sample(if source < have { layout[source] } else { 0.0 });
                    }
                }
                if done {
                    *test_guard = None;
                }
                return;
            }
        }
        if let Ok(mut live_guard) = self.router.live.try_lock() {
            if let Some(live) = live_guard.as_mut() {
                live.headless = false;
                live.fill(data, channels, status);
                return;
            }
        }
        if let Ok(mut shell_guard) = self.router.shell.try_lock() {
            if let Some(shell) = shell_guard.as_mut() {
                let mut peak = 0.0f32;
                for frame in data.chunks_mut(channels) {
                    if self.shell_pos >= self.shell_block.len() {
                        shell.render_interleaved(&mut self.shell_block);
                        status.blocks.fetch_add(1, Ordering::Relaxed);
                        self.shell_pos = 0;
                    }
                    for (i, sample) in frame.iter_mut().enumerate() {
                        let val = if i < 2 { self.shell_block[self.shell_pos + i] } else { 0.0 };
                        peak = peak.max(val.abs());
                        *sample = T::from_sample(val);
                    }
                    self.shell_pos += 2;
                }
                status.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
                return;
            }
        }
        for sample in data {
            *sample = T::from_sample(0.0);
        }
    }
}

// Both sources end in the existing Rust output chain. Selecting a source is
// cold admission; each callback retains its processor and partial quantum.
enum DeviceOutput {
    Pcm(MasterOutput),
    Sound(crate::sound::SoundOutput),
    Live(crate::online::sound::LiveOutput),
    Dynamic(DynamicOutput),
}
impl DeviceOutput {
    fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T], status: &Status) {
        match self {
            Self::Pcm(p) => p.fill(data, status),
            Self::Sound(s) => s.fill(data, status),
            Self::Live(s) => s.fill(data, 2, status),
            Self::Dynamic(d) => d.fill(data, status),
        }
    }
}
// A device output as the device plays it: directly when the device runs at the engine's rate and
// width, else through the adapter, which renders the engine a quantum at a time in 32-bit float.
struct Played {
    output: DeviceOutput,
    adapter: Option<negotiate::Adapter>,
}
// What probing one device found: the format to open, its own channel count,
// the most it accepts, and the widths it takes (bit n: n channels).
struct Prepared {
    choice: negotiate::Choice,
    default: usize,
    max: usize,
    widths: u32,
}
impl Played {
    fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T], status: &Status) {
        match &mut self.adapter {
            None => self.output.fill(data, status),
            Some(adapter) => {
                let output = &mut self.output;
                adapter.fill(data, &mut |block: &mut [f32]| output.fill(block, status));
            }
        }
    }
}
// Keep the stream alive for the complete window lifetime. Dropping it stops
// callbacks before the last shared diagnostic reference is released.
pub struct AudioDevice {
    stream: cpal::Stream,
    pub status: Arc<Status>,
    /// The channels the stream was opened with.
    pub channels: usize,
    /// The output device the stream was opened on, by its name.
    pub name: String,
}
/// The output device the client would open, by its name: the one
/// BFE_AUDIO_DEVICE names when it is set, else the first of `trial_order`.
pub fn default_output_name() -> Option<String> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|device| device.name().ok());
    let forced = std::env::var("BFE_AUDIO_DEVICE").ok();
    let mut names: Vec<String> = listed_devices(&host, forced.as_deref()).iter()
        .filter_map(|device| device.name().ok()).collect();
    if let Some(name) = &default {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    match trial_order(&names, forced.as_deref(), default.as_deref(), cfg!(target_os = "linux")) {
        Ok(order) => order.first().map(|&index| names[index].clone()),
        Err(_) => default,
    }
}
/// The devices to look through besides the default: every listed one on Linux, or when the player named one.
/// Elsewhere the default is the desktop's choice already, and listing would only cost time.
fn listed_devices(host: &cpal::Host, forced: Option<&str>) -> Vec<cpal::Device> {
    if !cfg!(target_os = "linux") && forced.is_none_or(|name| name.trim().is_empty()) {
        return Vec::new();
    }
    host.output_devices().map(|found| found.collect()).unwrap_or_default()
}
impl AudioDevice {
    // Startup negotiates one supported sample format. Runtime errors are
    // visible to the window host; they never choose another render chain.
    pub fn open(pcm: Vec<f32>, rate: u32) -> Result<Self, String> {
        Self::open_output(DeviceOutput::Pcm(MasterOutput::new(rate,pcm)?),rate,2)
    }
    pub fn open_sound(sound: crate::sound::SoundOutput) -> Result<Self,String> {
        Self::open_output(DeviceOutput::Sound(sound),48000,2)
    }
    pub fn open_live(output:crate::online::sound::LiveOutput)->Result<Self,String>{Self::open_output(DeviceOutput::Live(output),48000,2)}
    /// The application's one stream, `channels` wide (stereo, or the battle's
    /// surround layout when the device takes it).
    pub fn open_dynamic(router: Arc<SharedAudioRouter>, channels: usize) -> Result<Self, String> {
        let wanted = channels.max(2) as u16;
        // The router plays as wide as the device (a mono device hears the front pair's average).
        Self::open_output_with(48000, wanted, false, |channels| DeviceOutput::Dynamic(DynamicOutput::new(router, channels)))
    }
    fn open_output(output: DeviceOutput, rate: u32, channels: u16) -> Result<Self,String> {
        let mut output = Some(output);
        Self::open_output_with(rate, channels, true, move |_| output.take().unwrap())
    }
    /// Opens the chosen device (see `trial_order`) for an engine at `rate` asking for `channels`:
    /// the format `negotiate::choose` picks among those the device offers, adapted when its rate
    /// or width is not the engine's (`stereo`: the output writes stereo frames whatever the
    /// device's width). When nothing opens, the reason is kept for the menus to show (`problem`).
    fn open_output_with(rate: u32, channels: u16, stereo: bool, output: impl FnOnce(usize) -> DeviceOutput) -> Result<Self,String> {
        let opened = Self::try_open(rate, channels, stereo, output);
        set_problem(opened.as_ref().err().map(|e| e.as_str()));
        opened
    }
    fn try_open(rate: u32, channels: u16, stereo: bool, output: impl FnOnce(usize) -> DeviceOutput) -> Result<Self,String> {
        use negotiate::Format;
        let host = cpal::default_host();
        let forced = std::env::var("BFE_AUDIO_DEVICE").ok();
        let mut devices = listed_devices(&host, forced.as_deref());
        let fallback = host.default_output_device();
        let default_name = fallback.as_ref().and_then(|device| device.name().ok());
        if let Some(device) = fallback {
            let listed = default_name.as_ref()
                .is_some_and(|name| devices.iter().any(|listed| listed.name().ok().as_ref() == Some(name)));
            if !listed {
                devices.push(device);
            }
        }
        let names: Vec<String> = devices.iter().map(|device| device.name().unwrap_or_default()).collect();
        let order = trial_order(&names, forced.as_deref(), default_name.as_deref(), cfg!(target_os = "linux"))?;
        // Probing asks a device what it offers without taking the output, so a
        // device that will not open (a sound server that is not running) falls
        // through to the next in the order.
        let mut trial = None;
        let mut errors = String::new();
        for index in order {
            match Self::probe(&devices[index], rate, channels) {
                Ok(prepared) => {
                    trial = Some((index, prepared));
                    break;
                }
                Err(error) => {
                    if !errors.is_empty() {
                        errors.push_str("; ");
                    }
                    errors.push_str(&format!("{}: {error}", names[index]));
                }
            }
        }
        let Some((index, prepared)) = trial else { return Err(errors) };
        let device = &devices[index];
        let Prepared { choice, default, max, widths } = prepared;
        DEVICE_DEFAULT.store(default.max(2), Ordering::Relaxed);
        DEVICE_WIDTHS.store(widths, Ordering::Relaxed);
        let device_channels = choice.channels as usize;
        let engine = if stereo || device_channels < 2 { 2 } else { device_channels };
        let adapted = choice.rate != rate || engine != device_channels;
        let adapter = adapted
            .then(|| negotiate::Adapter::new(rate, choice.rate, engine, device_channels));
        let played = Played { output: output(engine), adapter };
        let config = cpal::StreamConfig { channels: choice.channels, sample_rate: cpal::SampleRate(choice.rate), buffer_size: cpal::BufferSize::Default };
        let status = Arc::new(Status::default());
        let stream = match choice.format {
            Format::F32 => build::<f32>(device, &config, played, &status),
            Format::F64 => build::<f64>(device, &config, played, &status),
            Format::I32 => build::<i32>(device, &config, played, &status),
            Format::I16 => build::<i16>(device, &config, played, &status),
            Format::U16 => build::<u16>(device, &config, played, &status),
            Format::U32 => build::<u32>(device, &config, played, &status),
            Format::I8 => build::<i8>(device, &config, played, &status),
            Format::U8 => build::<u8>(device, &config, played, &status),
            Format::Other => unreachable!("choose never picks a format it cannot write"),
        }.map_err(|e| format!("{e} ({} channels, {} Hz, {})", choice.channels, choice.rate, choice.format.name()))?;
        let result = Self { stream, status, channels: engine, name: names[index].clone() };
        eprintln!("audio device: {}: {} channels at {} Hz, {} (engine {} channels at {rate} Hz{}; device default {default}, up to {max})",
            result.name, choice.channels, choice.rate, choice.format.name(), engine, if adapted { ", adapted" } else { "" });
        let played = result.play();
        DEVICE_GENERATION.fetch_add(1, Ordering::Relaxed);
        if result.channels != channels as usize {
            strike_width(channels as usize);
        }
        played?;
        Ok(result)
    }
    // What one device offers an engine at `rate` asking for `channels`, and the
    // format `negotiate::choose` picks from it: an error while nothing opens.
    fn probe(device: &cpal::Device, rate: u32, channels: u16) -> Result<Prepared, String> {
        use negotiate::{Format, Offer};
        let offer = |c: &cpal::SupportedStreamConfigRange| Offer { channels: c.channels(), min_rate: c.min_sample_rate().0,
            max_rate: c.max_sample_rate().0, format: Format::of(c.sample_format()) };
        let offers: Vec<Offer> = device.supported_output_configs().map_err(|e| e.to_string())?.map(|c| offer(&c)).collect();
        let own = device.default_output_config().ok().map(|c| Offer { channels: c.channels(), min_rate: c.sample_rate().0,
            max_rate: c.sample_rate().0, format: Format::of(c.sample_format()) });
        let usable: Vec<&Offer> = offers.iter().filter(|o| o.format != Format::Other).collect();
        let max = usable.iter().map(|o| o.channels as usize).max().unwrap_or(2);
        let widths = usable.iter().filter(|o| o.channels < 32).fold(0u32, |m, o| m | 1 << o.channels);
        let default = own.map_or(2, |o| o.channels as usize);
        let choice = negotiate::choose(&offers, own, rate, channels)
            .ok_or_else(|| format!("no output format this game can write ({})", negotiate::describe(own, &offers)))?;
        Ok(Prepared { choice, default, max, widths })
    }
    pub fn play(&self) -> Result<(), String> { self.stream.play().map_err(|e| e.to_string()) }
    pub fn pause(&self) -> Result<(), String> { self.stream.pause().map_err(|e| e.to_string()) }
    // cpal invokes its error closure on a backend thread. The window observes
    // that fault on its next redraw and performs ordinary shutdown there.
    pub fn check(&self) -> Result<(), String> {
        if self.status.failed.load(Ordering::Relaxed) { Err("audio output stream failed".into()) } else { Ok(()) }
    }
}
// Sample conversion is selected once through the generic callback. There is
// no format switch, allocation, message queue or mutex in the sample loop.
fn build<T: SizedSample + FromSample<f32>>(device: &cpal::Device, config: &cpal::StreamConfig,
    mut output: Played, status: &Arc<Status>) -> Result<cpal::Stream, String> {
    let rendered = status.clone();
    let failed = status.clone();
    device.build_output_stream(config, move |data: &mut [T], _| output.fill(data, &rendered),
        move |_| { failed.failed.store(true, Ordering::Relaxed); }, None).map_err(|e| e.to_string())
}
