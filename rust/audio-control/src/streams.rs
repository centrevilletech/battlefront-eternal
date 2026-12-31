//! Streamed sound: music, voice-over, and ambience. Each OpenAudioStream call
//! in the mission opens one slot on a stream file (Theed opens nab2 twice),
//! and a slot plays one segment at a time. A SoundStreamProperties (or
//! SoundStream) object names its Stream and a SegmentList to pick from: by
//! weight, or in turn with CyclePlayback, each segment gated by its own
//! interval (Segment(id, weight, interval, intervalDev)). A looping one picks
//! again when a segment ends and carries straight on.
use crate::engine::{Ask, Engine, Target, Voice, NONE, SILENT, VOICE, MUSIC};
use crate::{Point, length, sub, render};
use crate::acoustics::Acoustics;

pub const STREAM_VOICES: usize = 32;
#[derive(Clone, Copy)]
pub struct Stream { pub slots: usize, pub channels: usize }
#[derive(Clone, Copy)]
pub struct Segment { pub stream: usize, pub duration: f64, pub channels: usize, pub variants: [usize; 4] }
impl Segment {
    fn variant(&self, e: &Engine) -> usize {
        let [stereo, surround, wide, other] = self.variants;
        if !e.enhanced { NONE }
        else if stereo == NONE { other }
        else if e.channels >= 8 && wide != NONE { wide }
        else if e.channels >= 6 && surround != NONE { surround }
        else { stereo }
    }
}
#[derive(Clone, Copy)]
pub struct Options { pub ask: Ask, pub spatial: bool, pub segment: usize, pub fade: f64 }
impl Options { pub fn new(sound: usize, category: usize) -> Self { Self { ask: Ask::new(sound, category), spatial: false, segment: NONE, fade: 0.0 } } }
#[derive(Clone, Copy)]
pub struct Part { pub part: usize, pub ends: f64 }
#[derive(Clone, Copy)]
pub struct Request { pub voice: usize, pub generation: u64, pub segment: usize, pub part: usize, pub sample: usize, pub operation: usize, pub variant: usize }
#[derive(Clone, Copy)]
struct Playing {
    generation: u64, active: bool, release_at: f64, sound: usize, stream: usize, category: usize,
    spatial: bool, position: Option<Point>, gain: f64, pitch: f64, looping: bool, sounding: bool,
    pending: bool, last_original: usize, last_variant: usize, current: Option<Part>, queued: Option<Part>,
    parts: [f64; 3], channels: usize, bound: bool, level: f64, target: Option<f64>, tau: f64, until: f64,
    gain_target: Target, placement: Voice,
}
impl Default for Playing {
    fn default() -> Self { Self { generation: 0, active: false, release_at: 0.0, sound: NONE, stream: NONE, category: MUSIC,
        spatial: false, position: None, gain: 1.0, pitch: 1.0, looping: false, sounding: false,
        pending: false, last_original: NONE, last_variant: NONE, current: None, queued: None, parts: [0.0; 3], channels: 1, bound: false,
        level: 1.0, target: None, tau: 0.02, until: 0.0, gain_target: Target::default(), placement: Voice::default() } }
}
#[derive(Clone, Copy)]
struct Queued { options: Options, score: f64 }
pub struct Streams {
    pub definitions: Vec<Stream>, pub segments: Vec<Segment>, pub requests: Vec<Request>,
    pub max_active: usize,
    reserved: [bool; STREAM_VOICES], voices: Vec<Playing>, queues: Vec<[Option<Queued>; 4]>, serial: u64, pub sample_base: usize, pub cache_seconds: f64, cache_order: Vec<usize>, failed_variants: std::collections::HashSet<usize>, original_retry: Vec<Option<f64>>, original_files: Vec<usize>, variant_files: Vec<usize>,
}
impl Default for Streams {
    fn default() -> Self { Self { reserved: [false; STREAM_VOICES], definitions: Vec::new(), segments: Vec::new(), requests: Vec::with_capacity(128), max_active: 0, voices: vec![Playing::default(); STREAM_VOICES], queues: Vec::new(), serial: 0, sample_base: 0, cache_seconds: 600.0, cache_order: Vec::new(), failed_variants: Default::default(), original_retry: Vec::new(), original_files: Vec::new(), variant_files: Vec::new() } }
}
impl Streams {
    pub fn invalidate_placement(&mut self) { for v in &mut self.voices { v.placement.sent = [f32::NAN;5]; } }
    pub fn reserve_slot(&mut self) -> usize { let id = self.voices.iter().enumerate().position(|(id,v)| !self.reserved[id] && !v.active && v.release_at == 0.0).expect("sound stream capacity exhausted"); self.reserved[id] = true; id }
    pub fn return_slot(&mut self, id: usize) { assert!(self.reserved[id]); self.reserved[id] = false; }
    pub fn configure(&mut self) {
        self.cache_order.reserve(self.segments.len());
        self.queues.resize(self.definitions.len(), [None; 4]);
        self.original_retry.resize(self.segments.len(), None);
        self.failed_variants.reserve(self.segments.len() * 4);
    }
    /// Prepared banks can expose the same original byte range or Enhanced file
    /// under multiple segment names. Requests keep their authored indices.
    pub fn set_source_files(&mut self, originals: Vec<usize>, variants: Vec<usize>) {
        self.original_files = originals;
        self.variant_files = variants;
    }
    fn unavailable(&self, e: &Engine, segment: usize) -> bool {
        let original = self.original_files.get(segment).copied().unwrap_or(segment);
        let Some(retry) = self.original_retry[original] else { return false };
        let variant = self.segments[segment].variant(e);
        if variant == NONE { e.wall_now < retry }
        else { self.failed_variants.contains(self.variant_files.get(variant).unwrap_or(&variant)) }
    }
    pub fn has_free_voice(&self) -> bool { self.voices.iter().enumerate().any(|(id, v)| !self.reserved[id] && !v.active && v.release_at == 0.0) }
    pub fn has_playable_segment(&self, e: &Engine, sound_id: usize) -> bool {
        let Some(sound) = e.sounds.get(sound_id) else { return false; };
        if sound.kind != 4 || sound.stream == NONE || sound.stream >= self.definitions.len() { return false; }
        sound.entries.iter().any(|entry| entry.id < self.segments.len() && !self.unavailable(e, entry.id))
    }
    fn first_playable_segment(&self, e: &Engine, sound_id: usize) -> Option<usize> {
        let sound = e.sounds.get(sound_id)?;
        sound.entries.iter().find(|entry| entry.id < self.segments.len() && !self.unavailable(e, entry.id)).map(|entry| entry.id)
    }
    fn id(&self, handle: u64) -> Option<usize> { let count = STREAM_VOICES as u64; let id = (handle % count) as usize; (handle != SILENT && self.voices[id].generation == handle / count).then_some(id) }
    pub fn playing(&self, handle: u64) -> bool { self.id(handle).is_some_and(|id| self.voices[id].active) }
    pub(crate) fn sounding(&self, handle: u64) -> bool { self.id(handle).is_some_and(|id| self.voices[id].sounding) }
    /// The sound and category of every stream voice playing (bench telemetry).
    pub fn census(&self) -> impl Iterator<Item = (usize, usize)> + '_ { self.voices.iter().filter(|v| v.active && v.sounding).map(|v| (v.sound, v.category)) }
    pub fn busy(&self, bus: usize, e: &Engine) -> bool { self.voices.iter().any(|v| v.active && v.sounding && e.sounds[v.sound].bus == bus) }
    pub(crate) fn is_unavailable(&self, e: &Engine, segment: usize) -> bool { self.unavailable(e, segment) }
    pub(crate) fn first_playable(&self, e: &Engine, sound_id: usize) -> Option<usize> { self.first_playable_segment(e, sound_id) }
    pub fn has_active_sound(&self, sound: usize) -> bool { self.voices.iter().any(|v| v.active && v.sound == sound) }
    /// Spatial state `(spatial, position, target_gain)` of the first active stream voice playing `sound`.
    pub fn active_sound_spatial(&self, sound: usize) -> Option<(bool, Option<Point>, Option<f64>)> {
        self.voices.iter().find(|v| v.active && v.sound == sound).map(|v| (v.spatial, v.position, v.target))
    }
    pub(crate) fn stop_sound(&mut self, e: &mut Engine, sound: usize, fade: f64) {
        for id in 0..STREAM_VOICES {
            if self.voices[id].active && self.voices[id].sound == sound {
                self.stop_id(e, id, fade);
            }
        }
    }
    pub(crate) fn lowest_active_in_group(
        &self,
        pred: impl Fn(usize) -> bool,
        score_of: impl Fn(usize, Option<Point>) -> f64,
    ) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        for (id, v) in self.voices.iter().enumerate() {
            if v.active && pred(v.stream) {
                let sc = score_of(v.sound, v.position);
                if best.is_none_or(|(_, cur)| sc < cur) {
                    best = Some((id, sc));
                }
            }
        }
        best
    }
    pub(crate) fn stop_voice_id(&mut self, e: &mut Engine, id: usize, fade: f64) {
        if id < self.voices.len() {
            self.stop_id(e, id, fade);
        }
    }
    /// Counts all currently active stream voices across every stream channel.
    pub fn active_count(&self) -> usize { self.voices.iter().filter(|v| v.active).count() }
    /// Counts active stream voices whose stream index matches `pred`.
    pub fn active_in_group(&self, pred: impl Fn(usize) -> bool) -> usize { self.voices.iter().filter(|v| v.active && pred(v.stream)).count() }
    pub fn free(&self, stream: usize) -> bool {
        if self.max_active > 0 && self.active_count() >= self.max_active {
            return false;
        }
        self.definitions.get(stream).is_some_and(|s| self.voices.iter().filter(|v| v.active && v.stream == stream).count() < s.slots)
    }
    /// ports Streams.score: a far line still has its bias/priority score and
    /// therefore holds an unheard stream slot instead of being culled.
    fn score(&self, e: &Engine, sound: usize, position: Option<Point>) -> f64 {
        let s = &e.sounds[sound]; let mut level = (s.gain * e.bus_gain(s.bus)).min(1.0);
        if let Some(p) = position { level *= s.curve.gain(length(sub(p, e.listener.ear))); }
        (1.0 - s.bias) * level + s.bias * s.priority
    }
    fn ask(&mut self, e: &mut Engine, mut options: Options) -> Option<(Options, f64)> {
        if !self.has_playable_segment(e, options.ask.sound) { return None; }
        let mut picked = e.sounds.get_mut(options.ask.sound)?.pick(e.time, &mut e.random)?;
        if self.unavailable(e, picked) {
            picked = self.first_playable_segment(e, options.ask.sound)?;
        }
        options.segment = picked;
        let sound = e.sounds.get_mut(options.ask.sound)?;
        if !sound.gate(e.time, &mut e.random) { return None; }
        let position = if sound.mode3d { options.ask.position } else { None };
        let score = self.score(e, options.ask.sound, position); (score > 0.0).then_some((options, score))
    }
    /// ports Streams.queue, including stable equal-score order and the 2D
    /// fifth line replacing the preceding line when it would rank last.
    pub fn queue(&mut self, e: &mut Engine, options: Options) -> bool {
        let Some((options, score)) = self.ask(e, options) else { return false; };
        let stream = e.sounds[options.ask.sound].stream; let old = self.queues[stream]; let mut list = [None; 5]; let mut n = 0;
        for request in old.into_iter().flatten() {
            let s = &e.sounds[request.options.ask.sound]; let p = if s.mode3d { request.options.ask.position } else { None };
            let score = self.score(e, request.options.ask.sound, p); if score > 0.0 { list[n] = Some(Queued { score, ..request }); n += 1; }
        }
        let at = (0..n).find(|&i| list[i].unwrap().score < score).unwrap_or(n);
        for i in (at..n).rev() { list[i + 1] = list[i]; } list[at] = Some(Queued { options, score }); n += 1;
        let mut accepted = true;
        if n > 4 && at == 4 {
            if options.ask.position.is_some() && e.sounds[options.ask.sound].mode3d { accepted = false; }
            else { list[3] = list[4]; }
        }
        self.queues[stream].copy_from_slice(&list[..4]); accepted
    }
    pub fn say(&mut self, e: &mut Engine, options: Options) -> u64 {
        let Some((mut options, _)) = self.ask(e, options) else { return SILENT; };
        let stream = e.sounds[options.ask.sound].stream;
        if !self.free(stream) { for id in 0..STREAM_VOICES { if self.voices[id].active && self.voices[id].stream == stream { self.stop_id(e, id, 0.05); } } }
        options.ask.position = None; self.play(e, options)
    }
    /// ports Streams.play and StreamVoice.constructor. The first segment is
    /// picked before the gain/pitch dice; ordinary play does not run gate().
    pub fn play(&mut self, e: &mut Engine, options: Options) -> u64 {
        self.play_replacing(e, options, SILENT)
    }
    /// Plays a stream sound while honoring its authored `PlayInterval`,
    /// `PlayIntervalDev`, `PlayProbability`, per-entry intervals, and 3D range
    /// for non-looping cues. Checks stream/voice/segment availability, range,
    /// and entry readiness before consuming the gate so blocked or out-of-range
    /// regions never steal a slot or spend their interval silently.
    pub fn play_gated(&mut self, e: &mut Engine, mut options: Options) -> u64 {
        let Some(sound) = e.sounds.get(options.ask.sound) else { return SILENT; };
        if sound.kind != 4
            || !self.free(sound.stream)
            || !self.has_free_voice()
            || !self.has_playable_segment(e, options.ask.sound)
        {
            return SILENT;
        }
        let looping = options.ask.looping.unwrap_or(sound.looping);
        if !looping && sound.mode3d {
            let curve = options.ask.curve.unwrap_or(sound.curve);
            if options.ask.position.is_some_and(|p| curve.gain(length(sub(p, e.listener.ear))) <= 0.0) {
                return SILENT;
            }
        }
        if sound.gated() {
            if !sound.interval_ready(e.time) {
                return SILENT;
            }
            if options.segment != NONE {
                if options.segment >= self.segments.len() || self.unavailable(e, options.segment) {
                    return SILENT;
                }
            } else {
                if !sound.has_ready_entry(e.time, |seg| seg < self.segments.len() && !self.unavailable(e, seg)) {
                    return SILENT;
                }
                let Some(mut picked) = e.sounds[options.ask.sound].pick(e.time, &mut e.random) else {
                    return SILENT;
                };
                if self.unavailable(e, picked) {
                    let Some(alt) = self.first_playable_segment(e, options.ask.sound) else {
                        return SILENT;
                    };
                    picked = alt;
                }
                options.segment = picked;
            }
            if !e.sounds[options.ask.sound].gate(e.time, &mut e.random) {
                let s = &mut e.sounds[options.ask.sound];
                if s.interval == 0.0 && s.interval_dev == 0.0 {
                    let retry = self.segments[options.segment].duration.max(1.0);
                    s.next = e.time + retry;
                }
                return SILENT;
            }
        }
        self.play(e, options)
    }
    pub(crate) fn play_replacing(&mut self, e: &mut Engine, options: Options, retiring: u64) -> u64 {
        let Some(sound) = e.sounds.get(options.ask.sound) else { return SILENT; };
        let stream = sound.stream;
        let shares_slot = self.id(retiring).is_some_and(|id| self.voices[id].active && self.voices[id].stream == stream);
        if sound.kind != 4 || (!self.free(stream) && !shares_slot) { return SILENT; }
        let Some(id) = self.voices.iter().enumerate().position(|(id, v)| !self.reserved[id] && !v.active && v.release_at == 0.0) else { return SILENT; };
        let first = if options.segment != NONE {
            if options.segment >= self.segments.len() || self.unavailable(e, options.segment) { return SILENT; }
            options.segment
        } else {
            if !self.has_playable_segment(e, options.ask.sound) { return SILENT; }
            let Some(mut picked) = e.sounds[options.ask.sound].pick(e.time, &mut e.random) else { return SILENT; };
            if self.unavailable(e, picked) {
                let Some(alt) = self.first_playable_segment(e, options.ask.sound) else { return SILENT; };
                picked = alt;
            }
            picked
        };
        let sound = &e.sounds[options.ask.sound]; let definition = self.definitions[stream]; self.serial += 1;
        let gain = (sound.gain + sound.gain_dev * e.random.spread()).clamp(0.0, 1.0) * options.ask.gain;
        let pitch = (sound.pitch + sound.pitch_dev * e.random.spread()).max(0.01);
        let mode3d = sound.mode3d; let reverb = sound.reverb;
        let spatial = options.spatial && options.ask.position.is_some() && mode3d && definition.channels == 1;
        let mut placement = Voice { mode3d: spatial, category: options.ask.category, position: options.ask.position, curve: options.ask.curve.unwrap_or(sound.curve), ..Voice::default() };
        for target in &mut placement.position_target { target.hold(0.0); } placement.send_target.hold(0.0); placement.pan_target.hold(0.0);
        self.voices[id] = Playing { generation: self.serial, active: true, sound: options.ask.sound, stream, category: options.ask.category, spatial,
            position: options.ask.position, gain, pitch, looping: options.ask.looping.unwrap_or(sound.looping), channels: definition.channels, placement, ..Playing::default() };
        let kind = match options.ask.category { VOICE => 1.0, MUSIC => 2.0, _ => 0.0 };
        e.commands.extend_from_slice(&[render::STREAM_BIND as f64, id as f64, definition.channels as f64, kind, spatial as u8 as f64]);
        e.commands.extend_from_slice(&[render::STREAM_GAIN as f64, id as f64, 0.0, 0.0, e.now, 1.0]);
        if mode3d {
            if let Some(position) = options.ask.position {
                let (distance, span, local) = e.listener.place(position);
                let mut initial = self.level(e, id) * self.voices[id].placement.curve.gain(distance);
                if spatial && !e.enhanced && !e.swbf2_voice_scoring {
                    initial *= self.voices[id].placement.curve.openal(distance);
                }
                self.voices[id].target = Some(initial);
                if spatial {
                    Self::place(e, id, &mut self.voices[id].placement, local, span, crate::engine::Shape::default(), reverb);
                }
            }
        }
        self.fade_id(e, id, 1.0, options.fade); self.request(e, id, first);
        self.serial * STREAM_VOICES as u64 + id as u64
    }
    fn level(&self, e: &Engine, id: usize) -> f64 { let v = &self.voices[id]; v.gain * e.bus_gain(e.sounds[v.sound].bus) * e.volumes[v.category] }
    fn request(&mut self, e: &mut Engine, id: usize, segment: usize) {
        if segment == NONE { self.finish(e, id); return; }
        let v = &mut self.voices[id]; let part = (0..3).find(|&part| v.parts[part] <= e.now).expect("stream segment capacity exhausted");
        v.parts[part] = f64::INFINITY; v.pending = true; v.last_original = self.original_files.get(segment).copied().unwrap_or(segment);
        assert!(self.requests.len() < self.requests.capacity(), "stream request capacity exhausted");
        let generation = v.generation;
        let variant = self.segments[segment].variant(e);
        v.last_variant = self.variant_files.get(variant).copied().unwrap_or(variant);
        self.requests.push(Request { voice: id, generation, segment, part, sample: self.sample_base + id * 3 + part, operation: crate::layout::request_kind::LOAD, variant });
        if variant == NONE { self.cache_touch(segment); }
    }
    /// ports Streams.trim: retain the two newest decoded originals even
    /// when they exceed the device budget. Byte and PCM ownership stays I/O.
    fn cache_touch(&mut self, segment: usize) {
        if let Some(at) = self.cache_order.iter().position(|id| *id == segment) { self.cache_order.remove(at); }
        assert!(self.cache_order.len() < self.cache_order.capacity()); self.cache_order.insert(0,segment);
        let mut seconds = 0.0; let mut at = 0;
        while at < self.cache_order.len() {
            let id = self.cache_order[at]; seconds += self.segments[id].duration;
            if seconds > self.cache_seconds && at >= 2 {
                assert!(self.requests.len() < self.requests.capacity()); self.requests.push(Request { voice: NONE, generation: 0, segment: id, part: 0, sample: 0, operation: crate::layout::request_kind::EVICT, variant: NONE }); self.cache_order.remove(at);
            } else { at += 1; }
        }
    }
    /// ports StreamVoice.next's asynchronous continuation. This is an asset
    /// readiness boundary, never another gameplay or per-emitter update.
    // Stream asset readiness callback matching the decoded segment metadata fields.
    #[allow(clippy::too_many_arguments)]
    pub fn ready(&mut self, e: &mut Engine, id: usize, generation: u64, part: usize, sample: usize, duration: f64, channels: usize) -> bool {
        let v = &mut self.voices[id]; if !v.active || v.generation != generation { return false; }
        if !v.bound { v.bound = true; if v.channels != channels { v.channels = channels; let kind = match v.category { VOICE => 1.0, MUSIC => 2.0, _ => 0.0 }; e.commands.extend_from_slice(&[render::STREAM_BIND as f64, id as f64, channels as f64, kind, v.spatial as u8 as f64]); } }
        if v.last_variant == NONE { self.original_retry[v.last_original] = None; }
        let when = v.current.map_or(e.now, |p| p.ends.max(e.now)); let ends = when + duration / v.pitch;
        let playing = Part { part, ends }; if v.current.is_some() { v.queued = Some(playing); } else { v.current = Some(playing); }
        v.parts[part] = ends; v.pending = false; v.sounding = true;
        e.commands.extend_from_slice(&[render::STREAM_START as f64, id as f64, part as f64, sample as f64, when, 0.0, v.pitch, 0.0]); true
    }
    /// A native decoder reached the end before the duration in its load reply.
    pub fn shorten(&mut self, request: Request, missing_seconds: f64) {
        let Some(v) = self.voices.get_mut(request.voice) else { return };
        if !v.active || v.generation != request.generation { return; }
        for part in [&mut v.current, &mut v.queued].into_iter().flatten() {
            if part.part == request.part {
                part.ends -= missing_seconds / v.pitch;
                v.parts[part.part] = part.ends;
                break;
            }
        }
    }
    fn fade_id(&mut self, e: &mut Engine, id: usize, level: f64, seconds: f64) {
        let base = self.voices[id].target.unwrap_or_else(|| self.level(e, id)); let v = &mut self.voices[id];
        v.level = level; v.tau = if seconds > 0.0 { seconds / 3.0 } else { 0.02 }; v.until = e.now + seconds.max(0.0); v.gain_target = Target::default();
        e.commands.extend_from_slice(&[render::STREAM_GAIN as f64, id as f64, 0.0, -1.0, e.now, 0.0]);
        e.commands.extend_from_slice(&[render::STREAM_GAIN as f64, id as f64, base * level, if seconds > 0.0 { v.tau } else { 0.0 }, e.now, if seconds > 0.0 { 0.0 } else { 1.0 }]);
    }
    fn finish(&mut self, e: &Engine, id: usize) { let v = &mut self.voices[id]; v.active = false; v.sounding = false; v.release_at = e.wall_now + 3.0; }
    fn stop_id(&mut self, e: &mut Engine, id: usize, fade: f64) {
        if !self.voices[id].active { return; } self.fade_id(e, id, 0.0, fade);
        let v = &self.voices[id]; for p in [v.current, v.queued].into_iter().flatten() { e.commands.extend_from_slice(&[render::STREAM_STOP as f64, id as f64, p.part as f64, e.now + 2.0 * fade + 0.05]); }
        self.finish(e, id);
    }
    pub fn stop(&mut self, e: &mut Engine, handle: u64, fade: f64) { if let Some(id) = self.id(handle) { self.stop_id(e, id, fade); } }
    pub fn refused(&mut self, e: &Engine, id: usize, generation: u64) {
        if self.voices.get(id).is_some_and(|v| v.active && v.generation == generation) {
            self.finish(e, id);
        }
    }
    pub fn failed(&mut self, e: &Engine, id: usize, generation: u64) -> bool {
        if id >= self.voices.len() || !self.voices[id].active || self.voices[id].generation != generation { return false; }
        let voice = &self.voices[id];
        self.original_retry[voice.last_original] = Some(e.wall_now + 3.0);
        if voice.last_variant != NONE { self.failed_variants.insert(voice.last_variant); }
        if !self.voices[id].sounding && self.voices[id].current.is_none() {
            let v = &mut self.voices[id];
            v.active = false;
            v.sounding = false;
            v.pending = false;
            v.parts = [0.0; 3];
            v.release_at = 0.0;
        } else {
            self.finish(e, id);
        }
        true
    }
    pub fn stop_all(&mut self, e: &mut Engine, fade: f64) { for id in 0..STREAM_VOICES { self.stop_id(e, id, fade); } self.queues.fill([None; 4]); }
    /// ports StreamVoice.update, including its five-millisecond queued handoff
    /// and eight-second lookahead. No segment choice or timing remains in JS.
    pub fn update(&mut self, e: &mut Engine, acoustics: &Acoustics, space_send: f64) {
        for id in 0..STREAM_VOICES {
            if !self.voices[id].active {
                if self.voices[id].release_at > 0.0 && e.wall_now >= self.voices[id].release_at {
                    e.commands.extend_from_slice(&[render::STREAM_RELEASE as f64, id as f64]);
                    assert!(self.requests.len() < self.requests.capacity());
                    self.requests.push(Request { voice: id, generation: self.voices[id].generation, segment: NONE, part: 0, sample: self.sample_base + id * 3, operation: crate::layout::request_kind::RELEASE, variant: NONE }); self.voices[id].release_at = 0.0;
                } continue;
            }
            let v = &mut self.voices[id];
            if v.queued.is_some() && v.current.is_some_and(|p| e.now >= p.ends - 0.005) { v.current = v.queued; v.queued = None; }
            if v.current.is_some_and(|p| e.now >= p.ends) && v.queued.is_none() && !v.pending { self.finish(e, id); continue; }
            if v.looping && v.current.is_some_and(|p| p.ends - e.now < 8.0) && v.queued.is_none() && !v.pending {
                let sound = v.sound;
                if !self.has_playable_segment(e, sound) {
                    self.voices[id].looping = false;
                } else {
                    let mut segment = e.sounds[sound].pick(e.time, &mut e.random).unwrap_or(NONE);
                    if segment != NONE && self.unavailable(e, segment) {
                        segment = self.first_playable_segment(e, sound).unwrap_or(NONE);
                    }
                    self.request(e, id, segment);
                }
            }
            let mut gain = self.level(e, id); let v = &mut self.voices[id]; let reverb = e.sounds[v.sound].reverb; let mode3d = e.sounds[v.sound].mode3d;
            if let Some(position) = v.position {
                if v.spatial {
                    let (distance, span, local) = e.listener.place(position);
                    let shape = if e.enhanced {
                        if e.swbf2_voice_scoring {
                            acoustics.shape_swbf2(v.category, true, distance, v.placement.curve, 0.0)
                        } else {
                            acoustics.shape(v.category, true, distance, 0.0)
                        }
                    } else {
                        crate::engine::Shape { send: space_send, ..Default::default() }
                    };
                    gain *= v.placement.curve.gain(distance); if !e.enhanced && !e.swbf2_voice_scoring { gain *= v.placement.curve.openal(distance); } gain *= shape.gain;
                    Self::place(e, id, &mut v.placement, local, span, shape, reverb);
                } else if mode3d { gain *= v.placement.curve.gain(length(sub(position, e.listener.ear))); }
            }
            v.target = Some(gain); let tau = if e.now < v.until { v.tau } else { 0.02 };
            if v.gain_target.set(gain * v.level, e.now, tau) { e.commands.extend_from_slice(&[render::STREAM_GAIN as f64, id as f64, gain * v.level, tau, e.now, 0.0]); }
        }
        for stream in 0..self.queues.len() {
            while self.queues[stream][0].is_some() && self.free(stream) {
                let request = self.queues[stream][0].unwrap(); for i in 0..3 { self.queues[stream][i] = self.queues[stream][i + 1]; } self.queues[stream][3] = None; self.play(e, request.options);
            }
        }
    }
    fn place(e: &mut Engine, id: usize, v: &mut Voice, p: Point, span: f64, shape: crate::engine::Shape, reverb: f64) {
        if e.light { e.commands.extend_from_slice(&[render::STREAM_PLACE as f64, id as f64, p[0], p[1], p[2], 1.0, e.now]); return; }
        if e.hrtf {
            for (axis, (&coord, target)) in p.iter().zip(&mut v.position_target).enumerate() { let value = coord * span.max(1.0); if target.set(value, e.now, 0.01) { e.commands.extend_from_slice(&[render::POSITION as f64, (64 + id) as f64, axis as f64, value, 0.01, e.now, 0.0]); } }
        } else {
            let spread = if e.enhanced { shape.spread.max((1.0 - span / 1.5).clamp(0.0, 1.0) * 0.6) } else { shape.spread };
            let lfe = if e.enhanced && e.lfe { shape.lfe * 0.5 } else { 0.0 }; let sent = [p[0] as f32, p[1] as f32, p[2] as f32, spread as f32, lfe as f32];
            if sent != v.sent { v.sent = sent; e.placements.extend_from_slice(&[(64 + id * 12) as f64, p[0], p[1], p[2], spread, lfe]); }
        }
        if e.enhanced && (shape.cutoff - v.cutoff).abs() > 10.0 { v.cutoff = shape.cutoff; e.commands.extend_from_slice(&[render::STREAM_PARAM as f64, id as f64, 0.0, shape.cutoff.min(e.sample_rate / 2.0), 0.03, e.now]); }
        let send = shape.send * if e.enhanced || e.swbf2_voice_scoring { reverb } else { 1.0 };
        if v.send_target.set(send, e.now, 0.05) { e.commands.extend_from_slice(&[render::STREAM_PARAM as f64, id as f64, 1.0, send, 0.05, e.now]); }
    }
}
