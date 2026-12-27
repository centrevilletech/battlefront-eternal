//! Native shell audio engine (`ShellAudio` in `src/shell/audio.js` and
//! `LoadingSound`).

use crate::{
    data::{ShellData, ShellSoundDef},
    loading::{audio_constants, LoadingCue, PlannedSound},
    media::MediaEvent,
    music::{buses, MusicStep, TrackHandle},
};
use audio::{
    commands::{
        FRONT_DIP, FRONT_END_GENERATION, FRONT_END_SLOT, FRONT_END_STRIDE, FRONT_FADE,
        FRONT_START, FRONT_STOP, FRONT_VOLUME,
    },
    frontend::{self, Frontend},
    FRAMES,
};
use audio_decode::{Decoder, Step};
use jsrt::hash::fnv1a_engine;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc,
};

/// Output sample rate (`48_000 Hz`) for the native shell mixer.
pub const TARGET_RATE: u32 = 48_000;

/// Interface sounds preloaded by the shell (`core.lvl`, on `shellfx`).
/// Mirrors `INTERFACE_SOUNDS`.
pub const INTERFACE_SOUNDS: [&str; 8] = [
    "shell_select_change",
    "shell_menu_accept",
    "shell_menu_enter",
    "shell_menu_cancel",
    "shell_menu_error",
    "shell_menu_exit",
    "shell_keyboard_key",
    "shell_keyboard_backspace",
];

/// Decoded mono PCM buffer and playback metadata for an interface, whoosh, or
/// loading sound.
#[derive(Clone, Debug)]
pub struct DecodedSound {
    /// Normalized mono `f32` PCM samples (`[-1.0, 1.0)`).
    pub pcm: Vec<f32>,
    /// Effective sample rate in Hz (`>= 8000.0` for `core.lvl` bank samples, or `48000.0` for decoded files).
    pub rate: f64,
    /// Linear amplitude gain from `SoundProperties.Gain` or `shell.json` (`1.0` default).
    pub gain: f32,
    /// Playback pitch multiplier from `SoundProperties.Pitch` (adjusted by `rate / max(rate, 8000)`).
    pub pitch: f32,
    /// Minimum cooldown in seconds (`SoundProperties.PlayInterval`) between consecutive triggers.
    pub interval: f64,
    /// Whether the sample loops continuously until stopped (`SoundProperties.Looping != 0`).
    pub looping: bool,
    /// Mixer timestamp (`current_time()`) when this sound was last triggered (`-inf` initially).
    pub last_played: f64,
}

impl DecodedSound {
    /// Duration of the sample in seconds (`pcm.len() / rate`).
    /// Duration of the sample in seconds (`pcm.len() / rate`), or `0.0` if
    /// `rate <= 0.0`. Used when computing loop phase offsets for late-joined
    /// loading pulses (`LoadingSound.play`).
    pub fn duration(&self) -> f64 {
        if self.rate > 0.0 {
            (self.pcm.len() as f64) / self.rate
        } else {
            0.0
        }
    }
}

/// Resolves a sound name or `"0x1234abcd"` hash key to the `0x`-prefixed 8-digit
/// lowercase hex FNV-1a engine hash (`keyOf`).
pub fn key_of(name_or_key: &str) -> Option<String> {
    if name_or_key.is_empty() {
        return None;
    }
    if let Some(hex) = name_or_key.strip_prefix("0x") {
        if hex.len() == 8
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Some(name_or_key.to_string());
        }
    }
    Some(format!("0x{:08x}", fnv1a_engine(name_or_key)))
}

/// Normalizes signed 16-bit PCM samples into `[-1.0, 1.0)` `f32` samples
/// (`sample / 32768.0`), matching `pcm16ToFloat32`.
pub fn normalize_pcm16(src: &[i16], dst: &mut [f32]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d = (s as f32) * (1.0 / 32768.0);
    }
}

/// Core sound bank reader (`sound.json` + `bank.bin`), resolving `SoundProperties`
/// inheritance (`Inherit`) and extracting 16-bit PCM byte ranges on demand.
///
/// Ports `SoundData` and `coreSounds`.
pub struct CoreSounds {
    /// Filesystem path to the binary sample bank (`audio/<sublevel>/bank.bin`).
    bank_path: PathBuf,
    /// Resolved `SoundProperties` objects keyed by `0x`-prefixed FNV-1a hex hash or name.
    properties: BTreeMap<String, Value>,
    /// Sample byte ranges `(byte_offset, frame_count, sample_rate_hz)` keyed by sample hash.
    samples: BTreeMap<String, (u64, usize, u32)>,
}

impl CoreSounds {
    /// Opens `audio/shell/sound.json` (or falls back to the first battle in
    /// `audio/index.json`) under `content_dir`, returning an error naming the
    /// file or field if reading or parsing fails.
    pub fn try_load_from_dir(content_dir: &Path) -> Result<Self, String> {
        let mut sublevel = "shell".to_string();
        let shell_sound_path = content_dir.join("audio/shell/sound.json");
        // Prefer the dedicated front-end sound sub-level (`audio/shell/sound.json`)
        // written by `tools/zero_shell.py`; if absent, fall back to the first battle
        // sub-level listed in `audio/index.json` (`maps` or `missions`), matching
        // `coreSounds()`.
        let manifest_bytes = match std::fs::read(&shell_sound_path) {
            Ok(bytes) => bytes,
            Err(_) => {
                let index_path = content_dir.join("audio/index.json");
                let index_bytes = std::fs::read(&index_path)
                    .map_err(|e| format!("{}: {e}", index_path.display()))?;
                let index: Value = serde_json::from_slice(&index_bytes)
                    .map_err(|e| format!("{}: {e}", index_path.display()))?;
                // Read the first sub-level name from `index.maps` or `index.missions`
                // (`Object.values(index?.maps || index?.missions || {})[0]`).
                sublevel = index
                    .get("maps")
                    .or_else(|| index.get("missions"))
                    .and_then(Value::as_object)
                    .and_then(|m| m.values().next())
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        format!(
                            "{} (`audio/index.json`): missing or invalid `maps`/`missions` field",
                            index_path.display()
                        )
                    })?
                    .to_string();
                let sub_path = content_dir.join(format!("audio/{sublevel}/sound.json"));
                std::fs::read(&sub_path)
                    .map_err(|e| format!("{}: {e}", sub_path.display()))?
            }
        };
        let manifest_path = content_dir.join(format!("audio/{sublevel}/sound.json"));
        let manifest: Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let bank_path = content_dir.join(format!("audio/{sublevel}/bank.bin"));
        Ok(Self::from_manifest(&manifest, bank_path))
    }

    /// Opens `audio/shell/sound.json` (or falls back to the first battle in
    /// `audio/index.json`) under `content_dir`.
    ///
    /// Mirrors `coreSounds()`.
    pub fn load_from_dir(content_dir: &Path) -> Option<Self> {
        let mut sublevel = "shell".to_string();
        let mut manifest_bytes =
            std::fs::read(content_dir.join(format!("audio/{sublevel}/sound.json"))).ok();
        // Fall back to `audio/index.json` when `audio/shell/sound.json` is not present.
        if manifest_bytes.is_none() {
            let index_bytes = std::fs::read(content_dir.join("audio/index.json")).ok()?;
            let index: Value = serde_json::from_slice(&index_bytes).ok()?;
            sublevel = index
                .get("maps")
                .or_else(|| index.get("missions"))
                .and_then(Value::as_object)
                .and_then(|m| m.values().next())
                .and_then(Value::as_str)?
                .to_string();
            manifest_bytes =
                std::fs::read(content_dir.join(format!("audio/{sublevel}/sound.json"))).ok();
        }
        let manifest: Value = serde_json::from_slice(&manifest_bytes?).ok()?;
        let bank_path = content_dir.join(format!("audio/{sublevel}/bank.bin"));
        Some(Self::from_manifest(&manifest, bank_path))
    }

    /// Parses a `sound.json` manifest and resolves `SoundProperties` inheritance
    /// in declaration order (`inherit`).
    pub fn from_manifest(manifest: &Value, bank_path: PathBuf) -> Self {
        let mut properties: BTreeMap<String, Value> = BTreeMap::new();
        let mut own_table: BTreeMap<String, Value> = BTreeMap::new();

        // Walk `manifest.objects` in declaration order, resolving `SoundProperties`
        // inheritance (`Inherit`) and indexing each entry under its `Name` (which
        // may be a single key string or an array of alias keys).
        if let Some(objects) = manifest.get("objects").and_then(Value::as_array) {
            for obj in objects {
                let Some(kind) = obj.get("type").and_then(Value::as_str) else {
                    continue;
                };
                if kind != "SoundProperties" {
                    continue;
                }
                let resolved = inherit_sound_properties(obj, &properties, &own_table);
                if let Some(name_val) = obj.get("Name") {
                    if let Some(s) = name_val.as_str() {
                        properties.insert(s.to_string(), resolved.clone());
                        own_table.insert(s.to_string(), obj.clone());
                    } else if let Some(arr) = name_val.as_array() {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                properties.insert(s.to_string(), resolved.clone());
                                own_table.insert(s.to_string(), obj.clone());
                            }
                        }
                    }
                }
            }
        }

        // Index `manifest.samples` entries `sample_id -> [byte_offset, frame_count, sample_rate]`
        // so individual `core.lvl` sound effects can be read by byte range from `bank.bin`
        // without loading the entire sound bank into memory.
        let mut samples = BTreeMap::new();
        if let Some(s_obj) = manifest.get("samples").and_then(Value::as_object) {
            for (id, arr_val) in s_obj {
                if let Some(arr) = arr_val.as_array().filter(|a| a.len() >= 3) {
                    let offset = arr[0].as_u64().unwrap_or(0);
                    let frames = arr[1].as_u64().unwrap_or(0) as usize;
                    let rate = arr[2].as_u64().unwrap_or(22050) as u32;
                    samples.insert(id.clone(), (offset, frames, rate));
                }
            }
        }

        Self {
            bank_path,
            properties,
            samples,
        }
    }

    /// Loads a named sound (`"shell_select_change"`, `"load_ytracking"`, etc.)
    /// from `bank.bin` by byte range, normalizing 16-bit PCM to `f32` and
    /// applying the 8kHz minimum rate pitch adjustment (`rate / max(rate, 8000)`).
    ///
    /// Mirrors `coreSounds().load(name, ctx, into)`.
    pub fn load_sound(&self, name: &str) -> Option<DecodedSound> {
        let key = key_of(name)?;
        let sound = self.properties.get(&key)?;
        // Extract the primary sample hash from `sound.SampleList[0][0]` and look up
        // its `[offset, frames, rate]` tuple in `self.samples`.
        let sample_id = sound
            .get("SampleList")?
            .as_array()?
            .first()?
            .as_array()?
            .first()?
            .as_str()?;
        let &(offset, frames, rate) = self.samples.get(sample_id)?;
        if frames == 0 {
            return None;
        }
        // Read only the `frames * 2` byte slice for this sample from `bank.bin`
        // (matching the HTTP `Range: bytes=offset-(offset + frames * 2 - 1)` fetch
        // in `coreSounds().load`).
        let mut file = File::open(&self.bank_path).ok()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = vec![0u8; frames * 2];
        file.read_exact(&mut bytes).ok()?;

        // Decode 16-bit little-endian signed PCM frames and normalize into `[-1.0, 1.0)`
        // `f32` samples (`sample / 32768.0`), matching `normalizePcm16`.
        let pcm_i16: Vec<i16> = bytes
            .as_chunks::<2>().0.iter()
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let mut pcm = vec![0.0f32; pcm_i16.len().max(1)];
        normalize_pcm16(&pcm_i16, &mut pcm);

        let gain = sound.get("Gain").and_then(Value::as_f64).unwrap_or(1.0) as f32;
        let base_pitch = sound.get("Pitch").and_then(Value::as_f64).unwrap_or(1.0) as f32;
        let interval = sound
            .get("PlayInterval")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let looping = sound.get("Looping").and_then(Value::as_f64).unwrap_or(0.0) != 0.0;
        // Web Audio `AudioContext.createBuffer` enforces an 8 kHz floor; clamping
        // `effective_rate` to `rate.max(8000)` and scaling `pitch` by `rate / effective_rate`
        // matches `coreSounds().load`.
        let effective_rate = rate.max(8000) as f64;
        let pitch = base_pitch * ((rate as f32) / (effective_rate as f32));

        Some(DecodedSound {
            pcm,
            rate: effective_rate,
            gain,
            pitch,
            interval,
            looping,
            last_played: f64::NEG_INFINITY,
        })
    }
}

/// Resolves `SoundProperties` inheritance (`Inherit`) in declaration order,
/// copying inherited scalar properties from `table[parent_key]` and only copying
/// `SampleList` / `SegmentList` when declared directly on `own_table[parent_key]`,
/// while preserving the child's own `type`, `Name`, and `Group`.
///
/// Mirrors `inherit(object, table, ownTable)`.
fn inherit_sound_properties(
    object: &Value,
    table: &BTreeMap<String, Value>,
    own_table: &BTreeMap<String, Value>,
) -> Value {
    let Some(obj_map) = object.as_object() else {
        return object.clone();
    };
    let Some(parent_key) = obj_map.get("Inherit").and_then(Value::as_str) else {
        return object.clone();
    };
    let Some(parent) = table.get(parent_key).and_then(Value::as_object) else {
        return object.clone();
    };
    let parent_own = own_table
        .get(parent_key)
        .and_then(Value::as_object)
        .unwrap_or(parent);

    let mut out = serde_json::Map::new();
    // When `Inherit` is encountered, splice in inherited scalar fields from the
    // resolved parent (`table[parent_key]`) while taking `SampleList` and
    // `SegmentList` only from the parent's own declaration (`own_table[parent_key]`).
    for (k, v) in obj_map {
        if k == "Inherit" {
            for (pk, pv) in parent {
                if !matches!(
                    pk.as_str(),
                    "Name" | "Group" | "type" | "SampleList" | "SegmentList" | "Inherit"
                ) {
                    out.insert(pk.clone(), pv.clone());
                }
            }
            if let Some(sl) = parent_own.get("SampleList") {
                out.insert("SampleList".to_string(), sl.clone());
            } else {
                out.remove("SampleList");
            }
            if let Some(seg) = parent_own.get("SegmentList") {
                out.insert("SegmentList".to_string(), seg.clone());
            }
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    // Restore the child object's identity fields (`type`, `Name`, and optional
    // `Group`) so parent metadata never overwrites the derived sound's name or group.
    if let Some(t) = obj_map.get("type") {
        out.insert("type".to_string(), t.clone());
    }
    if let Some(n) = obj_map.get("Name") {
        out.insert("Name".to_string(), n.clone());
    }
    if let Some(g) = obj_map.get("Group") {
        out.insert("Group".to_string(), g.clone());
    } else {
        out.remove("Group");
    }
    Value::Object(out)
}

/// Decodes an audio file (`.opus`, `.flac`, `.wav`) from disk into 48kHz
/// mono `f32` PCM using `audio_decode::Decoder`, returning an error naming
/// the file if reading or decoding fails.
pub fn try_decode_audio_file(path: &Path) -> Result<Vec<f32>, String> {
    let named = |e: String| format!("{}: {e}", path.display());
    let bytes = std::fs::read(path).map_err(|e| named(e.to_string()))?;
    decode_audio_bytes(&bytes).map_err(named)
}

/// Bytes handed to the decoder at a time. It holds at most
/// 2 MiB of unread input, so a whole menu track
/// over that size given at once was refused: four of the six menu tracks never
/// played, and the menus fell silent once their music moved on to one of them
/// (back from every battle).
const DECODE_CHUNK: usize = 256 * 1024;

fn decode_audio_bytes(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut decoder = Decoder::new(TARGET_RATE, 0.0, false);
    let mut fed = 0;
    let mut feed = |decoder: &mut Decoder| -> Result<bool, String> {
        if fed >= bytes.len() {
            return Ok(false);
        }
        let end = (fed + DECODE_CHUNK).min(bytes.len());
        decoder.push(&bytes[fed..end], end == bytes.len())?;
        fed = end;
        Ok(true)
    };
    feed(&mut decoder)?;
    let mut out = Vec::new();
    let mut channels = 1usize;
    loop {
        match decoder.step(4096)? {
            Step::Metadata => {
                if let Some(info) = &decoder.info {
                    channels = info.channels.max(1);
                }
            }
            Step::Output(frames) => {
                // `decoder.output` is channel-major (`channels * frames`); take
                // channel 0 (or average stereo into mono).
                if channels == 1 {
                    out.extend_from_slice(&decoder.output[..frames]);
                } else {
                    for i in 0..frames {
                        let l = decoder.output[i];
                        let r = decoder.output[frames + i];
                        out.push(0.5 * (l + r));
                    }
                }
            }
            Step::NeedInput => {
                if !feed(&mut decoder)? {
                    break;
                }
            }
            Step::Done => break,
        }
    }
    if out.is_empty() {
        Err("decoded 0 audio frames".into())
    } else {
        Ok(out)
    }
}

/// Decodes an audio file (`.opus`, `.flac`, `.wav`) from disk into 48kHz
/// mono `f32` PCM using `audio_decode::Decoder`, returning `None` if the file
/// cannot be read, fails to decode, or produces zero output frames.
///
/// Mirrors `loadAudioPcm(bytes, { rate: ctx.sampleRate })`.
pub fn decode_audio_file(path: &Path) -> Option<Vec<f32>> {
    match try_decode_audio_file(path) {
        Ok(pcm) => Some(pcm),
        Err(error) => {
            eprintln!("menu sound not decoded: {error}");
            None
        }
    }
}

/// Decoded PCM result returned by the shell audio background preload worker.
enum DecodedAudioItem {
    Whoosh {
        index: usize,
        pcm: Option<Vec<f32>>,
    },
    Music {
        url: String,
        pcm: Option<Vec<f32>>,
    },
}

/// Optional background audio decode pipeline so whoosh `.flac` clips and
/// `.opus` shell music tracks never block the render thread.
struct ShellAudioPreload {
    music_tx: mpsc::Sender<(String, PathBuf)>,
    done_rx: mpsc::Receiver<DecodedAudioItem>,
    in_flight_music: BTreeSet<String>,
    pending_music: Option<(TrackHandle, String)>,
}

/// Active voice slot allocation in [`ShellAudioMixer`].
#[derive(Clone, Copy, Debug)]
struct ActiveSlot {
    /// Monotonic generation tag paired with the `Frontend` voice slot to ignore stale endings.
    generation: u32,
    /// Optional [`TrackHandle`] when this slot is playing a `ShellMusic` track on bus 1.
    music_handle: Option<TrackHandle>,
}

/// Native shell audio mixer driving `audio::frontend::Frontend` at `48 kHz`
/// stereo (`128`-frame quantums).
///
/// Ports `ShellAudio` and `FrontendAudio`.
pub struct ShellAudioMixer {
    /// Low-level 2-bus (`shellfx` = 0, `shellmusic` = 1) DSP voice mixer from the `audio` crate.
    frontend: Frontend,
    /// Metadata for each of the `frontend::SLOTS` voice slots (`None` when free).
    slots: [Option<ActiveSlot>; frontend::SLOTS],
    /// Next non-zero generation counter assigned by [`Self::alloc_slot`].
    next_generation: u32,
    /// Total output sample frames rendered so far (`current_time() = current_frame / 48000`).
    current_frame: u64,
    /// Root directory of extracted game content on disk (`None` in unit tests without files).
    content_dir: Option<PathBuf>,
    /// Reader for `core.lvl` sound properties and `bank.bin` PCM slices.
    core: Option<CoreSounds>,
    /// Transition whoosh URLs (`shell_transition1..10`) paired with lazily decoded mono PCM.
    whooshes: Vec<(String, Option<Vec<f32>>)>,
    /// Round-robin index into `whooshes` advanced on each [`Self::whoosh`] call.
    whoosh_index: usize,
    /// Cache of preloaded interface and loading sounds keyed by sound name.
    sounds: BTreeMap<String, Option<DecodedSound>>,
    /// Sound overrides from `shell.json`'s `"sounds"` table (`url`, `gain`, `pitch`).
    sound_defs: BTreeMap<String, ShellSoundDef>,
    /// Decoded mono `f32` PCM cache for `.opus` shell music tracks keyed by URL.
    music_cache: BTreeMap<String, Vec<f32>>,
    /// Currently playing music `(slot_index, generation, track_handle)` on bus 1, if any.
    active_music_slot: Option<(usize, u32, TrackHandle)>,
    /// Pre-allocated buffer of music handles that finished during [`Self::render_interleaved`].
    ended_music_handles: Vec<TrackHandle>,
    /// Optional background decode worker for whooshes and shell music tracks.
    preload: Option<ShellAudioPreload>,
    /// Master volume setting (`0.0..=1.0`, default `1.0`).
    pub master_volume: f32,
    /// Music volume setting (`0.0..=1.0`, scaled by `buses::SHELL_MUSIC = 0.6`).
    pub music_volume: f32,
    /// Interface volume setting (`0.0..=1.0`, scaled by `buses::SHELL_FX = 0.3`).
    pub interface_volume: f32,
}

impl ShellAudioMixer {
    /// Creates a new `ShellAudioMixer` for `data` and optional `content_dir` (the 2004 game's;
    /// `data.sound_dir` takes its place when the menu has only the 2005 game's sound).
    pub fn new(data: &ShellData, content_dir: Option<&Path>) -> Self {
        let content_dir = data.sound_dir.as_deref().or(content_dir);
        // Initialize the 2-bus `Frontend` DSP mixer at 48 kHz with default unit
        // volumes (`master = 1.0`, `music = 0.6`, `fx = 0.3`), matching `BUSES`.
        let mut frontend = Frontend::new(TARGET_RATE as f64);
        let master = 1.0f64;
        let music = buses::SHELL_MUSIC * 1.0;
        let fx = buses::SHELL_FX * 1.0;
        frontend.commands.extend_from_slice(&[
            FRONT_VOLUME as f64,
            master,
            music,
            fx,
        ]);
        frontend.apply();
        frontend.commands.clear();

        let core = content_dir.and_then(CoreSounds::load_from_dir);
        let whooshes = data
            .whooshes
            .iter()
            .map(|url| (url.clone(), None))
            .collect();

        let mut mixer = Self {
            frontend,
            slots: [None; frontend::SLOTS],
            next_generation: 1,
            current_frame: 0,
            content_dir: content_dir.map(Path::to_path_buf),
            core,
            whooshes,
            whoosh_index: 0,
            sounds: BTreeMap::new(),
            sound_defs: data.sounds.clone(),
            music_cache: BTreeMap::new(),
            active_music_slot: None,
            ended_music_handles: Vec::with_capacity(16),
            preload: None,
            master_volume: 1.0,
            music_volume: 1.0,
            interface_volume: 1.0,
        };

        // Eagerly preload all 8 menu interface sounds (`shell_select_change`,
        // `shell_menu_accept`, etc.) so the first menu click or highlight move
        // plays with zero disk I/O latency.
        for name in INTERFACE_SOUNDS {
            mixer.preload_sound(name);
        }
        mixer
    }

    /// Starts a single background decode thread that preloads all transition
    /// whoosh clips (`shell_transition1..10`) and decodes shell music tracks
    /// off the render thread. Once started, [`Self::whoosh`] and
    /// [`Self::apply_music_step`] never perform blocking file decode on the
    /// caller thread; call [`Self::poll_preloads`] periodically to harvest
    /// completed PCM buffers and launch any pending music track.
    pub fn start_background_preload(&mut self) {
        if self.preload.is_some() || self.content_dir.is_none() {
            return;
        }
        let whoosh_jobs: Vec<(usize, PathBuf)> = self
            .whooshes
            .iter()
            .enumerate()
            .filter(|(_, (_, pcm))| pcm.is_none())
            .filter_map(|(index, (url, _))| {
                self.resolve_content_path(url).map(|path| (index, path))
            })
            .collect();
        let (music_tx, music_rx) = mpsc::channel::<(String, PathBuf)>();
        let (done_tx, done_rx) = mpsc::channel::<DecodedAudioItem>();
        let spawned = std::thread::Builder::new()
            .name("bfe-shell-audio-decode".to_string())
            .spawn(move || {
                let drain_music = |tx: &mpsc::Sender<DecodedAudioItem>| -> bool {
                    while let Ok((url, path)) = music_rx.try_recv() {
                        let pcm = decode_audio_file(&path);
                        if tx.send(DecodedAudioItem::Music { url, pcm }).is_err() {
                            return false;
                        }
                    }
                    true
                };
                for (index, path) in whoosh_jobs {
                    if !drain_music(&done_tx) {
                        return;
                    }
                    let pcm = decode_audio_file(&path);
                    if done_tx
                        .send(DecodedAudioItem::Whoosh { index, pcm })
                        .is_err()
                    {
                        return;
                    }
                }
                while let Ok((url, path)) = music_rx.recv() {
                    let pcm = decode_audio_file(&path);
                    if done_tx
                        .send(DecodedAudioItem::Music { url, pcm })
                        .is_err()
                    {
                        return;
                    }
                }
            });
        if spawned.is_ok() {
            self.preload = Some(ShellAudioPreload {
                music_tx,
                done_rx,
                in_flight_music: BTreeSet::new(),
                pending_music: None,
            });
        }
    }

    /// Non-blockingly harvests any decoded whoosh or music PCM buffers finished
    /// by the background preload thread, starting a pending music track as soon
    /// as its buffer arrives.
    pub fn poll_preloads(&mut self) {
        let mut ready_music: Option<(TrackHandle, Vec<f32>)> = None;
        if let Some(preload) = self.preload.as_mut() {
            while let Ok(item) = preload.done_rx.try_recv() {
                match item {
                    DecodedAudioItem::Whoosh { index, pcm } => {
                        if let Some(slot) = self.whooshes.get_mut(index) {
                            if slot.1.is_none() {
                                slot.1 = pcm;
                            }
                        }
                    }
                    DecodedAudioItem::Music { url, pcm } => {
                        preload.in_flight_music.remove(&url);
                        if let Some(samples) = pcm {
                            self.music_cache.insert(url.clone(), samples);
                        }
                        if preload
                            .pending_music
                            .as_ref()
                            .is_some_and(|(_, pending_url)| *pending_url == url)
                        {
                            let Some((handle, _)) = preload.pending_music.take() else {
                                continue;
                            };
                            if let Some(samples) = self.music_cache.get(&url).cloned() {
                                ready_music = Some((handle, samples));
                            } else {
                                // A track that cannot be played ends at once: the music
                                // moves on to the next after its gap instead of waiting
                                // for it for ever.
                                self.ended_music_handles.push(handle);
                            }
                        }
                    }
                }
            }
        }
        if let Some((handle, pcm)) = ready_music {
            let now = self.current_time();
            let (slot, gen) = self.start_pcm(
                &pcm,
                TARGET_RATE as f64,
                1,
                false,
                1.0,
                1.0,
                now,
                0.0,
                Some(handle),
            );
            self.active_music_slot = Some((slot, gen, handle));
        }
    }

    /// Applies any queued `FRONT_*` commands in `self.frontend.commands` to the
    /// underlying DSP state and clears the command buffer.
    fn flush_commands(&mut self) {
        if !self.frontend.commands.is_empty() {
            self.frontend.apply();
            self.frontend.commands.clear();
        }
    }

    /// Updates master, music, and interface volume settings (`0.0..=1.0`).
    /// Mirrors `ShellAudio.applyVolumes()`.
    pub fn set_volumes(&mut self, master: f32, music: f32, interface: f32) {
        self.master_volume = master;
        self.music_volume = music;
        self.interface_volume = interface;
        self.frontend.commands.extend_from_slice(&[
            FRONT_VOLUME as f64,
            master as f64,
            buses::SHELL_MUSIC * (music as f64),
            buses::SHELL_FX * (interface as f64),
        ]);
        self.flush_commands();
    }

    /// Ramps the `shellmusic` bus level to `level` over `seconds`.
    /// Mirrors `ShellAudio.fadeBus(bus, level, seconds)`.
    pub fn fade_bus(&mut self, bus: &str, level: f64, seconds: f64) {
        if bus != "shellmusic" {
            return;
        }
        let now = self.current_time();
        self.frontend.commands.extend_from_slice(&[
            FRONT_DIP as f64,
            level,
            seconds.max(0.0),
            now,
        ]);
        self.flush_commands();
    }

    /// Maps a content-root-relative URL (such as `"/common/shell/audio/whoosh1.flac"`)
    /// to a filesystem path inside `self.content_dir`.
    fn resolve_content_path(&self, url: &str) -> Option<PathBuf> {
        let dir = self.content_dir.as_ref()?;
        Some(dir.join(url.trim_start_matches('/')))
    }

    /// Allocates the first free voice slot in `self.slots` (or steals slot `0`
    /// if all `frontend::SLOTS` voices are active) and assigns a fresh generation tag.
    fn alloc_slot(&mut self, music_handle: Option<TrackHandle>) -> (usize, u32) {
        let slot = self
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(0);
        let gen = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.slots[slot] = Some(ActiveSlot {
            generation: gen,
            music_handle,
        });
        (slot, gen)
    }

    /// Copies mono `pcm` samples into a `Frontend` voice slot and queues a
    /// `FRONT_START` command (`bus = 0` for `shellfx`, `bus = 1` for `shellmusic`).
    #[allow(clippy::too_many_arguments)]
    fn start_pcm(
        &mut self,
        pcm: &[f32],
        rate: f64,
        bus: u32,
        looping: bool,
        gain: f32,
        pitch: f32,
        when: f64,
        offset: f64,
        music_handle: Option<TrackHandle>,
    ) -> (usize, u32) {
        let (slot, gen) = self.alloc_slot(music_handle);
        let ptr = self.frontend.sample(slot, pcm.len(), 1, rate);
        // SAFETY: `self.frontend.sample(slot, pcm.len(), 1, rate)` allocates and returns a
        // valid, aligned `*mut f32` pointing to `pcm.len()` contiguous elements inside
        // `self.frontend.samples[slot]`, which is disjoint from the caller-borrowed `pcm` slice.
        unsafe {
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len());
        }
        let now = self.current_time();
        // `FRONT_START` parameters: `slot generation when offset pitch loop gain bus`.
        self.frontend.commands.extend_from_slice(&[
            FRONT_START as f64,
            slot as f64,
            gen as f64,
            when.max(now),
            offset.max(0.0),
            pitch as f64,
            if looping { 1.0 } else { 0.0 },
            gain as f64,
            bus as f64,
        ]);
        self.flush_commands();
        (slot, gen)
    }

    /// Preloads a named sound into `self.sounds`, checking `shell.json`'s own
    /// `"sounds"` overrides first and falling back to `core.lvl` (`CoreSounds::load_sound`),
    /// matching `ShellAudio.sound(name)`.
    pub fn preload_sound(&mut self, name: &str) {
        if self.sounds.contains_key(name) {
            return;
        }
        let loaded = if let Some(own) = self.sound_defs.get(name) {
            self.resolve_content_path(&own.url)
                .and_then(|p| decode_audio_file(&p))
                .map(|pcm| DecodedSound {
                    pcm,
                    rate: TARGET_RATE as f64,
                    gain: own.gain as f32,
                    pitch: own.pitch as f32,
                    interval: 0.0,
                    looping: false,
                    last_played: f64::NEG_INFINITY,
                })
        } else {
            self.core.as_ref().and_then(|c| c.load_sound(name))
        };
        self.sounds.insert(name.to_string(), loaded);
    }

    /// Plays a menu or interface sound by name (at most once per `PlayInterval`).
    /// Mirrors `ShellAudio.play(name)`.
    pub fn play(&mut self, name: &str) -> Option<(usize, u32)> {
        if name.is_empty() {
            return None;
        }
        self.preload_sound(name);
        let now = self.current_time();
        let sound = self.sounds.get_mut(name)?.as_mut()?;
        // Enforce `SoundProperties.PlayInterval` cooldown so rapid hover or key
        // events do not re-trigger the sound before its minimum interval elapses.
        if now - sound.last_played < sound.interval {
            return None;
        }
        sound.last_played = now;
        let pcm = sound.pcm.clone();
        let rate = sound.rate;
        let gain = sound.gain;
        let pitch = sound.pitch;
        let looping = sound.looping;
        Some(self.start_pcm(&pcm, rate, 0, looping, gain, pitch, now, 0.0, None))
    }

    /// Plays the next transition whoosh sound in turn (`shell_transition1..10`).
    /// Mirrors `ShellAudio.whoosh()`.
    pub fn whoosh(&mut self) -> Option<(usize, u32)> {
        self.poll_preloads();
        if self.whooshes.is_empty() {
            return None;
        }
        // Advance round-robin through `shell_transition1..10`. When background
        // preload is active, never block the render thread decoding `.flac`.
        let idx = self.whoosh_index;
        self.whoosh_index = (self.whoosh_index + 1) % self.whooshes.len();
        let pcm = if self.preload.is_some() {
            if let Some(samples) = self.whooshes[idx].1.as_ref() {
                samples.clone()
            } else {
                let len = self.whooshes.len();
                (1..len)
                    .find_map(|offset| self.whooshes[(idx + offset) % len].1.as_ref())?
                    .clone()
            }
        } else {
            if self.whooshes[idx].1.is_none() {
                let url = self.whooshes[idx].0.clone();
                if let Some(path) = self.resolve_content_path(&url) {
                    self.whooshes[idx].1 = decode_audio_file(&path);
                }
            }
            self.whooshes[idx].1.as_ref()?.clone()
        };
        let now = self.current_time();
        Some(self.start_pcm(
            &pcm,
            TARGET_RATE as f64,
            0,
            false,
            1.0,
            1.0,
            now,
            0.0,
            None,
        ))
    }

    /// Applies a [`MusicStep`] (stopping any previous track and starting any
    /// newly selected track on `shellmusic` bus 1).
    /// Applies a [`MusicStep`] returned by [`crate::music::ShellMusic`] (stopping
    /// any previous track via `FRONT_STOP` and starting any newly selected track
    /// on `shellmusic` bus 1, caching decoded `.opus` PCM by track URL).
    /// Mirrors `startTrack` and `stopTrack`.
    pub fn apply_music_step(&mut self, step: &MusicStep, data: &ShellData) {
        self.poll_preloads();
        // Stop the currently active music voice slot if its handle matches `step.stopped`.
        if let Some((stopped_handle, _)) = step.stopped {
            if let Some(preload) = self.preload.as_mut() {
                if preload
                    .pending_music
                    .as_ref()
                    .is_some_and(|(pending_handle, _)| *pending_handle == stopped_handle)
                {
                    preload.pending_music = None;
                }
            }
            if let Some((slot, _gen, active_handle)) = self.active_music_slot {
                if active_handle == stopped_handle {
                    let now = self.current_time();
                    self.frontend
                        .commands
                        .extend_from_slice(&[FRONT_STOP as f64, slot as f64, now]);
                    self.flush_commands();
                    self.slots[slot] = None;
                    self.active_music_slot = None;
                }
            }
        }
        // Decode (if not yet cached) and start the newly selected music track on bus 1.
        if let Some((handle, track_idx)) = step.started {
            if let Some(track) = data.music.get(track_idx) {
                if !self.music_cache.contains_key(&track.url) {
                    if let Some(path) = self.resolve_content_path(&track.url) {
                        if let Some(preload) = self.preload.as_mut() {
                            if preload.in_flight_music.insert(track.url.clone()) {
                                let _ = preload.music_tx.send((track.url.clone(), path));
                            }
                            preload.pending_music = Some((handle, track.url.clone()));
                            return;
                        }
                        if let Some(pcm) = decode_audio_file(&path) {
                            self.music_cache.insert(track.url.clone(), pcm);
                        }
                    }
                }
                if let Some(pcm) = self.music_cache.get(&track.url).cloned() {
                    if let Some(preload) = self.preload.as_mut() {
                        preload.pending_music = None;
                    }
                    let now = self.current_time();
                    let (slot, gen) = self.start_pcm(
                        &pcm,
                        TARGET_RATE as f64,
                        1,
                        false,
                        1.0,
                        1.0,
                        now,
                        0.0,
                        Some(handle),
                    );
                    self.active_music_slot = Some((slot, gen, handle));
                } else {
                    // Not playable: ended at once (see `poll_preloads`).
                    self.ended_music_handles.push(handle);
                }
            }
        }
    }

    /// Applies a slice of [`MediaEvent`]s emitted by [`crate::media::ShellMedia`]
    /// during screen transitions (`FadeBus` -> `fade_bus`, `Whoosh` -> `whoosh`,
    /// `Music` -> `apply_music_step`; movie events are handled by the video/backdrop player).
    pub fn apply_media_events(&mut self, events: &[MediaEvent], data: &ShellData) {
        for ev in events {
            match ev {
                MediaEvent::FadeBus {
                    bus,
                    level,
                    seconds,
                } => self.fade_bus(bus, *level, *seconds),
                MediaEvent::Whoosh => {
                    self.whoosh();
                }
                MediaEvent::Music(step) => self.apply_music_step(step, data),
                MediaEvent::PlayMovie { .. } | MediaEvent::PreviewMovie { .. } => {}
            }
        }
    }

    /// Schedules a loading screen sound plan (`LoadingTimeline::sounds()`) onto
    /// the `Frontend` DSP clock starting at `start_sec` on the mixer clock.
    ///
    /// Mirrors `LoadingSound.schedule` and `LoadingSound.apply`.
    pub fn schedule_loading_plan(&mut self, plan: &[PlannedSound], start_sec: f64) -> usize {
        // Ensure all four loading screen cues (`load_ytracking`, `load_xtracking`,
        // `load_zoom`, `load_transition`) have been resolved from `CoreSounds`
        // before scheduling their start/stop times on the mixer clock.
        for cue in [
            LoadingCue::YTrack,
            LoadingCue::XTrack,
            LoadingCue::Zoom,
            LoadingCue::Transition,
        ] {
            self.preload_sound(audio_constants::sound_name(cue));
        }
        let now = self.current_time();
        let mut scheduled = 0;
        for ev in plan {
            let name = audio_constants::sound_name(ev.cue);
            let Some(Some(sound)) = self.sounds.get(name).cloned() else {
                continue;
            };
            let at = start_sec + ev.at + audio_constants::AV;
            let until = ev.until.map(|u| start_sec + u + audio_constants::AV);
            // Looping pulse (`load_ytracking` or `load_xtracking`): if joining
            // late (`now > at`), compute the phase offset within the loop cycle
            // `((begin - at) * pitch) % duration` and schedule a `STOP` (`0.01s`)
            // fade-out ending at `end`, matching `LoadingSound.play`.
            if let Some(end) = until {
                if end <= now {
                    continue;
                }
                let begin = at.max(now);
                let dur = sound.duration().max(1e-3);
                let offset = ((begin - at) * (sound.pitch as f64)) % dur;
                let (slot, _gen) = self.start_pcm(
                    &sound.pcm,
                    sound.rate,
                    0,
                    true,
                    sound.gain,
                    sound.pitch,
                    begin,
                    offset,
                    None,
                );
                let fade_start = (end - audio_constants::STOP).max(begin);
                // `FRONT_FADE` parameters: `slot start end`.
                self.frontend.commands.extend_from_slice(&[
                    FRONT_FADE as f64,
                    slot as f64,
                    fade_start,
                    end,
                ]);
                self.flush_commands();
                scheduled += 1;
            } else {
                // One-shot cue (`load_zoom` or `load_transition`): drop if more
                // than `LATE` (`0.05s`) past its scheduled moment.
                if now - at > audio_constants::LATE {
                    continue;
                }
                let begin = at.max(now);
                self.start_pcm(
                    &sound.pcm,
                    sound.rate,
                    0,
                    false,
                    sound.gain,
                    sound.pitch,
                    begin,
                    0.0,
                    None,
                );
                scheduled += 1;
            }
        }
        scheduled
    }

    /// Renders `frames` stereo samples (`frames * 2` `f32` values) in 128-frame
    /// quantums without allocating on the audio thread. Any music track handles
    /// that finished during these quantums can be drained with
    /// [`Self::take_ended_music`].
    pub fn render_interleaved(&mut self, out_stereo: &mut [f32]) {
        let total_frames = out_stereo.len() / 2;
        let mut offset = 0;

        // Step the `Frontend` DSP in fixed 128-frame (`FRAMES`) quantums and
        // interleave its planar left (`output[0..FRAMES]`) and right
        // (`output[FRAMES..2*FRAMES]`) buses into `out_stereo`.
        while offset < total_frames {
            let chunk = (total_frames - offset).min(FRAMES);
            let ended_count = self.frontend.process(self.current_frame);
            self.current_frame += FRAMES as u64;

            // Copy planar left (`output[0..chunk]`) and right (`output[FRAMES..FRAMES+chunk]`)
            // samples into interleaved `[L, R, L, R, ...]` order in `out_stereo`.
            for i in 0..chunk {
                let dst = (offset + i) * 2;
                out_stereo[dst] = self.frontend.output[i];
                out_stereo[dst + 1] = self.frontend.output[FRAMES + i];
            }

            // Reclaim any voice slots that finished during this 128-frame quantum
            // and record completed music track handles so `ShellMusic::ended`
            // can start the 10-second inter-track silence gap.
            if ended_count > 0 {
                for k in 0..ended_count {
                    let slot = self.frontend.ended[k * FRONT_END_STRIDE + FRONT_END_SLOT] as usize;
                    let gen = self.frontend.ended[k * FRONT_END_STRIDE + FRONT_END_GENERATION];
                    if let Some(active) = self.slots.get(slot).and_then(|s| *s) {
                        if active.generation == gen {
                            self.slots[slot] = None;
                            if let Some(h) = active.music_handle {
                                if self.active_music_slot.map(|(_, _, ah)| ah) == Some(h) {
                                    self.active_music_slot = None;
                                }
                                if self.ended_music_handles.len()
                                    < self.ended_music_handles.capacity()
                                {
                                    self.ended_music_handles.push(h);
                                }
                            }
                        }
                    }
                }
            }

            offset += chunk;
        }
    }

    /// Drains any [`TrackHandle`]s that finished playing during recent
    /// [`Self::render_interleaved`] calls so the caller can pass them to
    /// [`crate::music::ShellMusic::ended`].
    /// Returns and clears the list of music [`TrackHandle`]s that reached end-of-stream
    /// during [`Self::render_interleaved`] quantums since the last call, preserving
    /// completion order so the caller can notify [`crate::music::ShellMusic::ended`].
    /// Mirrors the `source.onended = () => this.music.ended(handle)` callback in
    /// `ShellAudio.retry()`.
    pub fn take_ended_music(&mut self) -> Vec<TrackHandle> {
        let out = self.ended_music_handles.clone();
        self.ended_music_handles.clear();
        out
    }

    /// Returns the mixer's current audio clock time in seconds
    /// (`current_frame / 48_000.0`).
    pub fn current_time(&self) -> f64 {
        (self.current_frame as f64) / (TARGET_RATE as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::read_shell_data;

    // A menu track larger than the decoder's 2 MiB of unread input decodes whole (four of the six
    // menu tracks are; they were refused and the menus fell silent).
    #[test]
    fn a_file_over_the_decoders_input_budget_decodes_whole() {
        let frames: u32 = 1_300_000;
        let mut wav = Vec::with_capacity(44 + frames as usize * 2);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + frames * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&96_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(frames * 2).to_le_bytes());
        for i in 0..frames {
            wav.extend_from_slice(&(((i % 200) as i16 - 100) * 100).to_le_bytes());
        }
        assert!(wav.len() > 2 * 1024 * 1024);
        let pcm = decode_audio_bytes(&wav).expect("decoded");
        assert_eq!(pcm.len(), frames as usize);
        assert!(pcm.iter().any(|s| s.abs() > 0.1));
    }

    // Verifies that `key_of` passes through pre-hashed `0x`-prefixed 8-digit
    // lowercase hex keys and hashes ASCII sound names with the 2004 engine's
    // lowercase FNV-1a.
    #[test]
    fn key_of_hashes_sound_names_with_engine_fnv1a() {
        assert_eq!(key_of(""), None);
        assert_eq!(key_of("0x586e70e8").as_deref(), Some("0x586e70e8"));
        assert_eq!(key_of("shell_soundtrack").as_deref(), Some("0x586e70e8"));
        assert_eq!(
            key_of("shell_galacticconquest").as_deref(),
            Some("0x48ae1970")
        );
    }

    // Verifies that `ShellAudioMixer::render_interleaved` mixes a voice on
    // `shellmusic` bus 1 into interleaved stereo output and reports its
    // `TrackHandle` via `take_ended_music()` once the 64-frame buffer ends.
    #[test]
    fn mixer_renders_quantums_and_reports_ended_music_handles() {
        let data = read_shell_data(None, None, None);
        let mut mixer = ShellAudioMixer::new(&data, None);
        // Inject a synthetic 64-sample sound and start it as a music handle.
        let pcm = vec![0.25f32; 64];
        mixer.start_pcm(
            &pcm,
            TARGET_RATE as f64,
            1,
            false,
            1.0,
            1.0,
            0.0,
            0.0,
            Some(77),
        );

        // Render one 128-frame quantum (`FRAMES = 128`): the 64-sample buffer
        // finishes mid-quantum and queues handle `77` in `ended_music_handles`.
        let mut stereo = vec![0.0f32; 128 * 2];
        mixer.render_interleaved(&mut stereo);
        assert!(stereo.iter().any(|&s| s > 0.0));
        assert_eq!(mixer.take_ended_music(), vec![77]);
    }

    #[test]
    fn background_preload_uses_ready_whoosh_without_blocking() {
        let mut data = read_shell_data(None, None, None);
        data.whooshes = vec!["/missing_a.flac".into(), "/missing_b.flac".into()];
        let dir = std::env::temp_dir().join(format!(
            "bfe-shell-audio-preload-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut mixer = ShellAudioMixer::new(&data, Some(&dir));
        mixer.start_background_preload();
        // Inject one ready whoosh buffer in slot 1 while slot 0 is still absent.
        mixer.whooshes[1].1 = Some(vec![0.5f32; 32]);
        // Calling whoosh() on slot 0 falls back to already-decoded slot 1 cleanly.
        assert!(mixer.whoosh().is_some());
        mixer.poll_preloads();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
