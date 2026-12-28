//! 2005 world ambience: box/cylinder/sphere `soundspace` regions, interior
//! reverb mapping for Classic and Enhanced modes, space-to-space attenuation,
//! and script-controlled `soundtrigger` regions.

use super::{is_stream_sound, LoopRetry};
use crate::acoustics::Room;
use crate::engine::{AMBIENCE, NONE, SILENT};
use crate::layout::frame as f;
use crate::phase::Phase;
use crate::streams::Options;
use crate::{Collision, Point};

/// Provisional blend weight for authored interior spaces in Enhanced mode.
/// Applied from the raw ray-measured room into `rendered_room` (never back
/// into `acoustics.room`), so the blend never compounds across ticks.
pub const INTERIOR_SPACE_BLEND: f64 = 0.65;

/// Region volume primitive as authored in world files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionShape {
    Box,
    Cylinder,
    Sphere,
}

/// Evaluates whether world point `p` lies inside an oriented region primitive.
pub fn region_holds(matrix: &[f64; 16], size: [f64; 3], shape: RegionShape, p: Point) -> bool {
    let d = [p[0] - matrix[12], p[1] - matrix[13], p[2] - matrix[14]];
    let lx = d[0] * matrix[0] + d[1] * matrix[1] + d[2] * matrix[2];
    let ly = d[0] * matrix[4] + d[1] * matrix[5] + d[2] * matrix[6];
    let lz = d[0] * matrix[8] + d[1] * matrix[9] + d[2] * matrix[10];
    match shape {
        RegionShape::Box => lx.abs() <= size[0] && ly.abs() <= size[1] && lz.abs() <= size[2],
        RegionShape::Cylinder => lx * lx + lz * lz <= size[0] * size[0] && ly.abs() <= size[1],
        RegionShape::Sphere => lx * lx + ly * ly + lz * lz <= size[0] * size[0],
    }
}

/// One authored reverb space preset (`I3DL2ReverbPreset` + `RoomGain` send).
#[derive(Clone, Copy)]
pub struct SpacePreset {
    pub hash: u32,
    pub send: f64,
    pub room: Room,
    pub mask: u32,
}

impl Default for SpacePreset {
    fn default() -> Self {
        Self {
            hash: 0,
            send: 0.0,
            room: Room {
                room: 0.0,
                room_hf: 1.0,
                decay: 1.0,
                hf_ratio: 0.5,
                reflections: 0.0,
                refl_delay: 0.02,
                reverb: 0.0,
                reverb_delay: 0.04,
                diffusion: 1.0,
                density: 1.0,
                hf_reference: 5000.0,
            },
            mask: 1,
        }
    }
}

/// One `soundspace` region binding a volume to a `SpacePreset` index.
#[derive(Clone, Copy, Debug)]
pub struct SpaceRegion {
    pub matrix: [f64; 16],
    pub size: [f64; 3],
    pub shape: RegionShape,
    pub space: usize,
}

impl SpaceRegion {
    pub fn holds(&self, p: Point) -> bool {
        region_holds(&self.matrix, self.size, self.shape, p)
    }
}

/// Authored attenuation when the listener is in `from_space` and a 3D source is in `to_space`.
#[derive(Clone, Copy, Debug)]
pub struct SpaceAttenuation {
    pub from_space: usize,
    pub to_space: usize,
    pub gain: f64,
}

/// A `soundtrigger` region toggled by `ScriptCB_TriggerSoundRegionEnable`.
#[derive(Clone, Copy, Debug)]
pub struct TriggerRegion {
    pub hash: u32,
    pub matrix: [f64; 16],
    pub size: [f64; 3],
    pub shape: RegionShape,
    pub sound: usize,
    pub enabled: bool,
    pub was_active: bool,
    pub voice: u64,
    pub is_stream: bool,
    pub retry: LoopRetry,
}

impl TriggerRegion {
    pub fn holds(&self, p: Point) -> bool {
        region_holds(&self.matrix, self.size, self.shape, p)
    }
}

/// Per-battle 2005 interior space and trigger ambience state.
#[derive(Default)]
pub struct AmbienceState {
    pub spaces: Vec<SpacePreset>,
    pub space_regions: Vec<SpaceRegion>,
    pub attenuations: Vec<SpaceAttenuation>,
    pub triggers: Vec<TriggerRegion>,
    pub current_space: Option<usize>,
    pub space_set: bool,
    pub dry: SpacePreset,
    /// Non-compounding Enhanced-mode room blended from raw `acoustics.room` and the active preset.
    pub rendered_room: Room,
}

impl AmbienceState {
    /// Finds the active space for `ear`, staying in the current space while still inside any of its regions.
    pub fn resolve_space(&self, current: Option<usize>, ear: Point) -> Option<usize> {
        if let Some(space) = current {
            if self.space_regions.iter().any(|r| r.space == space && r.holds(ear)) {
                return current;
            }
        }
        self.space_regions.iter().find(|r| r.holds(ear)).map(|r| r.space)
    }

    /// Returns the authored attenuation gain for a 3D voice at `pos` relative to `listener_space`.
    pub fn voice_space_gain(&self, listener_space: Option<usize>, pos: Point) -> f64 {
        if self.attenuations.is_empty() {
            return 1.0;
        }
        let Some(from) = listener_space else {
            return 1.0;
        };
        let Some(to) = self.space_regions.iter().find(|r| r.holds(pos)).map(|r| r.space) else {
            return 1.0;
        };
        if to == from {
            return 1.0;
        }
        self.attenuations
            .iter()
            .find(|a| a.from_space == from && a.to_space == to)
            .map_or(1.0, |a| a.gain.clamp(0.0, 1.0))
    }

    /// Toggles all trigger regions matching `region_hash`.
    pub fn set_trigger_enabled(&mut self, region_hash: u32, enabled: bool) {
        for tr in &mut self.triggers {
            if tr.hash == region_hash {
                tr.enabled = enabled;
            }
        }
    }
}

/// Pure one-step blend from a raw measured Enhanced room toward an authored interior preset.
pub fn blend_interior_room(measured: Room, preset: SpacePreset) -> Room {
    let mut out = measured;
    let s = &preset.room;
    out.room = measured.room + (s.room * preset.send - measured.room) * INTERIOR_SPACE_BLEND;
    out.decay = measured.decay + (s.decay - measured.decay) * INTERIOR_SPACE_BLEND;
    out.hf_ratio = measured.hf_ratio + (s.hf_ratio - measured.hf_ratio) * INTERIOR_SPACE_BLEND;
    out.reflections = measured.reflections + (s.reflections - measured.reflections) * INTERIOR_SPACE_BLEND;
    out.reverb = measured.reverb + (s.reverb - measured.reverb) * INTERIOR_SPACE_BLEND;
    out.diffusion = measured.diffusion + (s.diffusion - measured.diffusion) * INTERIOR_SPACE_BLEND;
    out
}

impl Phase {
    /// Updates 2005 interior sound spaces and enhanced acoustics.
    /// In Classic mode, space presets directly drive `original_room` and `space_send`.
    /// In Enhanced mode, raycast acoustics keep their raw measured room untouched in
    /// `self.acoustics.room`, and `rendered_room` blends the active space preset once
    /// into the published output without compounding across ticks.
    pub(crate) fn swbf2_acoustics(&mut self, game_dt: f64, collision: &mut impl Collision) {
        // The game takes the listener's sound space where the player's own body (or craft) is,
        // not at the ear in front of the camera: a third-person camera outside the room the
        // soldier stands in must not put his own shots behind that room's walls.
        use crate::layout::emitter as e;
        let own = crate::phase::index(self.frame[f::OWN]);
        let at = self
            .emitters
            .get(own)
            .filter(|row| row[e::ALIVE] != 0.0)
            .map_or(self.engine.listener.ear, |row| [row[e::X], row[e::Y], row[e::Z]]);
        let (next_space, space_changed, preset) = {
            let Some(swbf2) = self.swbf2_mut() else { return };
            let next_space = swbf2.ambience.resolve_space(swbf2.ambience.current_space, at);
            let space_changed = next_space != swbf2.ambience.current_space || !swbf2.ambience.space_set;
            if space_changed {
                swbf2.ambience.current_space = next_space;
                swbf2.ambience.space_set = true;
            }
            let preset = next_space
                .and_then(|id| swbf2.ambience.spaces.get(id).copied())
                .unwrap_or(swbf2.ambience.dry);
            (next_space, space_changed, preset)
        };
        // The game hands a space's reverb preset to the sound device only through EAX, which a
        // device without it (today's DirectSound) ignores: there every sound plays dry. Classic
        // plays dry; Enhanced keeps its own rooms.
        if !self.engine.enhanced {
            self.space_send = 0.0;
        }
        if space_changed {
            self.space_send = if self.engine.enhanced { preset.send } else { 0.0 };
            self.original_room = preset.room;
            self.original_room_mask = preset.mask;
            if !self.engine.enhanced {
                self.room_pending |= preset.mask;
            }
        }

        if self.engine.enhanced {
            if self.frame[f::COLLISION] != 0.0 {
                self.acoustics.update(game_dt, &mut self.engine, collision);
                if self.acoustics.room_changed {
                    self.room_pending = 2047;
                }
            }
            let measured = self.acoustics.room;
            let open_space = self.acoustics.walls == 0.0 && self.acoustics.roof == 0.0;
            if let Some(swbf2) = self.swbf2_mut() {
                if next_space.is_some() {
                    swbf2.ambience.rendered_room = blend_interior_room(measured, preset);
                } else if open_space {
                    swbf2.ambience.rendered_room = Room {
                        room: 0.0,
                        reflections: 0.0,
                        reverb: 0.0,
                        ..measured
                    };
                } else {
                    swbf2.ambience.rendered_room = measured;
                }
            }
            if space_changed {
                self.room_pending = 2047;
            }
            self.acoustics.loudness(game_dt, &self.engine);
        }
    }

    fn swbf2_region_gain(&self, i: usize) -> (usize, f64) {
        use crate::layout::region as r;
        let row = &self.director.regions[i];
        let sound_id = crate::phase::index(row[r::SOUND]);
        let Some(s) = self.engine.sounds.get(sound_id) else {
            return (NONE, 0.0);
        };
        if s.kind != 4 || s.stream >= self.streams.definitions.len() {
            return (NONE, 0.0);
        }
        let mut curve = s.curve;
        curve.min = row[r::MIN_DISTANCE];
        curve.max = row[r::MAX_DISTANCE];
        curve.mute = curve.max;
        let pos = [row[r::X], row[r::Y], row[r::Z]];
        let d = crate::length(crate::sub(pos, self.engine.listener.ear));
        (s.stream, curve.gain(d) * s.gain)
    }

    fn swbf2_region_ready(&self, i: usize) -> bool {
        use crate::layout::region as r;
        let sound_id = crate::phase::index(self.director.regions[i][r::SOUND]);
        self.engine
            .sounds
            .get(sound_id)
            .is_some_and(|s| !s.gated() || s.interval_ready(self.engine.time))
    }

    /// Distance-ranked ambient `soundstream` region management (zero allocation):
    /// stops out-of-range or outranked beds with a 0.5 s fade so open space frees
    /// stream slots and rooms swap cleanly as the listener moves.
    fn swbf2_ambient_regions(&mut self) {
        use crate::layout::region as r;
        const HYSTERESIS: f64 = 0.02;
        let n = self.director.regions.len();
        for i in 0..n {
            let voice = self.director.region_voices[i];
            if !self.streams.playing(voice) {
                continue;
            }
            let (stream, gain) = self.swbf2_region_gain(i);
            let keep = if stream == NONE || gain <= 0.0 {
                false
            } else {
                let slots = self.streams.definitions[stream].slots;
                let mut stronger = 0usize;
                for j in 0..n {
                    if j == i {
                        continue;
                    }
                    let (st_j, g_j) = self.swbf2_region_gain(j);
                    if st_j != stream || g_j <= 0.0 {
                        continue;
                    }
                    let j_live = self.streams.playing(self.director.region_voices[j]);
                    if !j_live && !self.swbf2_region_ready(j) {
                        continue;
                    }
                    let beats = if j_live {
                        g_j > gain || (g_j == gain && j < i)
                    } else {
                        g_j > gain + HYSTERESIS
                    };
                    if beats {
                        stronger += 1;
                    }
                }
                stronger < slots
            };
            if !keep {
                self.director.region_voices[i] = SILENT;
                self.streams.stop(&mut self.engine, voice, 0.5);
            }
        }
        for i in 0..n {
            if self.streams.playing(self.director.region_voices[i]) {
                continue;
            }
            if !self.swbf2_region_ready(i) {
                continue;
            }
            let (stream, gain) = self.swbf2_region_gain(i);
            if stream == NONE || gain <= 0.0 {
                continue;
            }
            let slots = self.streams.definitions[stream].slots;
            let mut stronger = 0usize;
            for j in 0..n {
                if j == i {
                    continue;
                }
                let (st_j, g_j) = self.swbf2_region_gain(j);
                if st_j != stream || g_j <= 0.0 {
                    continue;
                }
                let j_live = self.streams.playing(self.director.region_voices[j]);
                if !j_live && !self.swbf2_region_ready(j) {
                    continue;
                }
                if g_j > gain || (g_j == gain && j < i) {
                    stronger += 1;
                }
            }
            if stronger < slots && self.streams.free(stream) {
                let row = self.director.regions[i];
                let sound_id = crate::phase::index(row[r::SOUND]);
                let mut options = Options::new(sound_id, AMBIENCE);
                options.ask.position = Some([row[r::X], row[r::Y], row[r::Z]]);
                options.fade = 0.5;
                if let Some(s) = self.engine.sounds.get(sound_id) {
                    let mut curve = s.curve;
                    curve.min = row[r::MIN_DISTANCE];
                    curve.max = row[r::MAX_DISTANCE];
                    curve.mute = curve.max;
                    options.ask.curve = Some(curve);
                    if !s.looping && !s.gated() {
                        options.ask.looping = Some(true);
                    } else if !s.looping {
                        options.fade = 0.0;
                    }
                }
                self.director.region_voices[i] = self.streams.play_gated(&mut self.engine, options);
            }
        }
    }

    /// Updates world ambient streams and script-gated `soundtrigger` regions.
    pub(crate) fn swbf2_ambience(&mut self, dt: f64) {
        if self.paused {
            return;
        }
        self.swbf2_ambient_regions();
        use crate::layout::emitter as e;
        let own = self.emitters.get(crate::phase::index(self.frame[f::OWN]));
        let at = own.map_or(self.engine.listener.ear, |row| [row[e::X], row[e::Y], row[e::Z]]);
        let alive = own.is_none_or(|row| row[e::ALIVE] != 0.);
        let n = self.swbf2().map_or(0, |s| s.ambience.triggers.len());
        for i in 0..n {
            let mut tr = self.swbf2().unwrap().ambience.triggers[i];
            let active = alive && tr.enabled && tr.sound != NONE && tr.holds(at);
            if active {
                let live = if tr.is_stream {
                    self.streams.playing(tr.voice)
                } else {
                    self.playing(tr.voice)
                };
                if live {
                    tr.was_active = true;
                    tr.retry.note_live();
                } else {
                    tr.voice = SILENT;
                    let pos = [tr.matrix[12], tr.matrix[13], tr.matrix[14]];
                    let (looping, gated, ready) = self
                        .engine
                        .sounds
                        .get(tr.sound)
                        .map_or((false, false, false), |s| (s.looping, s.gated(), s.interval_ready(self.engine.time)));
                    let gapless = looping || !gated;
                    if !gapless && !ready {
                        tr.was_active = true;
                    } else {
                        let want_start = if !tr.was_active || !gapless {
                            true
                        } else {
                            self.swbf2_loop_should_retry(&mut tr.retry, dt, tr.sound, NONE, Some(pos), false)
                        };
                        if want_start {
                            let had_room = self.swbf2_loop_has_room(tr.sound, false);
                            let (voice, is_stream) = if is_stream_sound(&self.engine, tr.sound) {
                                let stream = self.engine.sounds.get(tr.sound).map_or(NONE, |s| s.stream);
                                if stream != NONE && self.swbf2_logical_free(stream) {
                                    let mut opts = Options::new(tr.sound, AMBIENCE);
                                    opts.ask.position = Some(pos);
                                    if gapless {
                                        opts.ask.looping = Some(true);
                                        opts.fade = 0.3;
                                    } else {
                                        opts.fade = 0.0;
                                    }
                                    (self.streams.play_gated(&mut self.engine, opts), true)
                                } else {
                                    (SILENT, true)
                                }
                            } else {
                                let force_loop = if gapless { Some(true) } else { None };
                                let v = self.play_sound_at(tr.sound, AMBIENCE, NONE, Some(pos), force_loop);
                                if v == SILENT && !gapless && had_room {
                                    let now = self.engine.time;
                                    let dur = self
                                        .engine
                                        .sounds
                                        .get(tr.sound)
                                        .and_then(|s| s.entries.first())
                                        .and_then(|en| self.engine.samples.get(en.id))
                                        .map_or(1.0, |sa| sa.duration)
                                        .max(1.0);
                                    if let Some(s) = self.engine.sounds.get_mut(tr.sound) {
                                        if s.interval == 0.0 && s.interval_dev == 0.0 && s.probability < 1.0 && s.interval_ready(now) {
                                            s.next = now + dur;
                                        }
                                    }
                                }
                                (v, false)
                            };
                            let now_live = if is_stream {
                                self.streams.playing(voice)
                            } else {
                                self.playing(voice)
                            };
                            tr.voice = if now_live { voice } else { SILENT };
                            tr.is_stream = is_stream;
                            tr.was_active = true;
                            if gapless {
                                tr.retry.record(now_live, had_room);
                            }
                        }
                    }
                }
                if let Some(swbf2) = self.swbf2_mut() {
                    swbf2.ambience.triggers[i].voice = tr.voice;
                    swbf2.ambience.triggers[i].is_stream = tr.is_stream;
                    swbf2.ambience.triggers[i].was_active = tr.was_active;
                    swbf2.ambience.triggers[i].retry = tr.retry;
                }
            } else if tr.was_active || tr.voice != SILENT {
                if tr.voice != SILENT {
                    if tr.is_stream {
                        self.streams.stop(&mut self.engine, tr.voice, 0.25);
                    } else {
                        self.stop(tr.voice, 0.25);
                    }
                }
                if let Some(swbf2) = self.swbf2_mut() {
                    swbf2.ambience.triggers[i].voice = SILENT;
                    swbf2.ambience.triggers[i].was_active = false;
                    swbf2.ambience.triggers[i].retry.reset();
                }
            }
        }
    }

    pub(crate) fn stop_swbf2_ambience(&mut self) {
        let n = self.swbf2().map_or(0, |s| s.ambience.triggers.len());
        for i in 0..n {
            let tr = self.swbf2().unwrap().ambience.triggers[i];
            if tr.voice != SILENT {
                if tr.is_stream {
                    self.streams.stop(&mut self.engine, tr.voice, 0.05);
                } else {
                    self.stop(tr.voice, 0.05);
                }
            }
            if let Some(swbf2) = self.swbf2_mut() {
                swbf2.ambience.triggers[i].voice = SILENT;
                swbf2.ambience.triggers[i].was_active = false;
                swbf2.ambience.triggers[i].retry.reset();
            }
        }
    }
}
