//! Voices rendered in one Rust phase:
//! what each voice's chain of browser nodes does (and
//! VoiceOut), worked out here and written into the
//! spatial mixer's slot instead of reaching it through the nodes. Per voice,
//! as Chromium's nodes compute it:

use crate::timeline::Timeline;
use crate::FRAMES;
use std::sync::OnceLock;

const LANCZOS_STEPS: usize = 256;
static LANCZOS4_TABLE: OnceLock<[[f64; 8]; LANCZOS_STEPS + 1]> = OnceLock::new();

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

pub(crate) fn lanczos4_table() -> &'static [[f64; 8]; LANCZOS_STEPS + 1] {
    LANCZOS4_TABLE.get_or_init(|| {
        let mut table = [[0.0f64; 8]; LANCZOS_STEPS + 1];
        for (i, row) in table.iter_mut().enumerate() {
            if i == 0 {
                row[3] = 1.0;
                continue;
            }
            if i == LANCZOS_STEPS {
                row[4] = 1.0;
                continue;
            }
            let f = i as f64 / LANCZOS_STEPS as f64;
            let mut sum = 0.0;
            for (t, slot) in row.iter_mut().enumerate() {
                let x = f - (t as f64 - 3.0);
                let w = if x.abs() < 4.0 { sinc(x) * sinc(x * 0.25) } else { 0.0 };
                *slot = w;
                sum += w;
            }
            if sum != 0.0 {
                for slot in row.iter_mut() {
                    *slot /= sum;
                }
            }
        }
        table
    })
}

#[inline(always)]
pub(crate) fn lanczos4_weights_from(table: &[[f64; 8]; LANCZOS_STEPS + 1], frac: f64) -> [f64; 8] {
    let scaled = frac.clamp(0.0, 1.0) * LANCZOS_STEPS as f64;
    let idx = (scaled as usize).min(LANCZOS_STEPS - 1);
    let alpha = scaled - idx as f64;
    let a = &table[idx];
    let b = &table[idx + 1];
    let mut w = [0.0; 8];
    for t in 0..8 {
        w[t] = a[t] + alpha * (b[t] - a[t]);
    }
    w
}

/// The command codes the client sends, and how many numbers each takes after
/// its code (slot first). `at` is the context time the client set it at (its
/// AudioParam call's).
pub use crate::commands::{START, GAIN_SET, GAIN, RATE, CUTOFF, SEND, RELEASE, STOP, SIDE_SET, SIDE, CANCEL, STOP_AT};
use crate::commands::PLACE as LIGHT_PLACE;
pub(crate) use crate::commands::arity;

/// Channel-major PCM, at the decoded asset's rate.
pub struct Sample { pub rate:f64, pub channels:usize, pub frames:usize, pub data:Vec<f32>, pub ring:Option<crate::streaming::Ring>, pub feed:Option<Box<crate::streaming::Feed>> }

// TimeToSampleFrame rounds at 1024 times the context rate before rounding
// to a playback frame; offset and start use different rounding directions.
fn time_to_frame(time:f64,rate:f64,up:bool)->f64 {
    let frame=(time*rate*1024.0).round()/1024.0;
    if up {frame.ceil()} else {frame.round()}
}

#[derive(Clone, Copy)]
struct Voice {
    on: bool,
    sample: usize,
    looping: bool,
    // Read position in the sample's frames; the source's start and stop
    // frames in the context's; whether it reached its sample's end.
    pos: f64,
    start: f64,
    stop: f64,
    ended: bool,
    // The start time times the rate, less the start frame (0, or just under
    // it), which moves the read position on in the first block it plays;
    // whether that block has been.
    start_offset: f64,
    begun: bool,
    rate: Timeline,
    gain: Timeline,
    send: Timeline,
    cutoff: Timeline,
    // The light mix's two speaker gains (a GainNode's gain starts at 1).
    sides: [Timeline; 2],
    light_levels: [f64; 2],
    placed: bool,
    // The lowpass: its coefficients (for the cutoff `made_for`) and state.
    made_for: f32,
    b: [f64; 5],
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Default for Voice {
    fn default() -> Voice {
        Voice {
            on: false,
            sample: 0,
            looping: false,
            pos: 0.0,
            start: 0.0,
            stop: f64::INFINITY,
            ended: false,
            start_offset: 0.0,
            begun: false,
            rate: Timeline::new(1.0),
            gain: Timeline::new(0.0),
            send: Timeline::new(0.0),
            cutoff: Timeline::new(0.0),
            sides: [Timeline::new(1.0); 2],
            light_levels: [0.0; 2],
            placed: false,
            made_for: f32::NAN,
            b: [0.0; 5],
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
}

pub struct Engine {
    rate: f64,
    pub filtered: bool,
    pub sinc_resample: bool,
    nyquist: f64,
    // The lowpass's Q as its
    // linear resonance.
    resonance: f64,
    // Chromium's x86 build fills a setTargetAtTime's values four at a time.
    x86: bool,
    // The slots from this one on have no input of Chromium's (nobody
    // else says they are empty).
    inputs: usize,
    voices: Vec<Voice>,
    pub(crate) samples: Vec<Option<Sample>>,
    commands: Vec<f64>,
    /// The block's reverb send, summed over the voices (the mixer's third
    /// output).
    pub send: Vec<f32>,
    /// The context frame the next block starts at (the worklet's
    /// currentFrame).
    pub frame: f64,
    // A voice's gain and send values for the block, and its source's.
    gains: [f32; FRAMES],
    sends: [f32; FRAMES],
    src: [f32; FRAMES],
}

// Chromium's lowpass coefficients for a normalized cutoff (0..1 of the
// Nyquist frequency), normalized through a0's inverse as it does.
fn lowpass(cutoff: f64, resonance: f64) -> [f64; 5] {
    let cutoff = cutoff.clamp(0.0, 1.0);
    if cutoff == 1.0 {
        return [1.0, 0.0, 0.0, 0.0, 0.0];
    }
    if cutoff <= 0.0 {
        return [0.0; 5];
    }
    let theta = std::f64::consts::PI * cutoff;
    let alpha = v8math::sin(theta) / (2.0 * resonance);
    let cosw = v8math::cos(theta);
    let beta = (1.0 - cosw) / 2.0;
    let a0 = 1.0 / (1.0 + alpha);
    [beta * a0, 2.0 * beta * a0, beta * a0, -2.0 * cosw * a0, (1.0 - alpha) * a0]
}

// Below the smallest normal f32 Chromium's biquad flushes its state to
// zero at each block's end.
#[inline(always)]
fn flush(x: f64) -> f64 {
    if x.abs() < f32::MIN_POSITIVE as f64 { 0.0 } else { x }
}

// A voice's source for the block starting at context frame `frame`, as
// an AudioBufferSourceNode renders it (its RenderFromBuffer), into `src`.
// Returns whether the source played in the block: a source not started by
// its end, past its stop, or finished in an earlier block outputs silence,
// which the nodes after it pass on as silence (nothing for a sum to add).
// The read position is a double, the sample linearly interpolated between
// the two frames around it; at the last frame of a sample that does not
// loop, extrapolated from the last two; a
// loop wraps to its start keeping the fraction.
fn source_block(v: &mut Voice, data: &[f32], step: f64, frame: f64, src: &mut [f32; FRAMES], sinc_resample: bool) -> bool {
    let len = data.len();
    let end = len as f64;
    // (A rate over the whole sample a frame renders nothing, Chromium's
    // sanity check.)
    let playing = !v.ended && v.start < frame + FRAMES as f64 && v.stop > frame && step.abs() <= end;
    if !playing {
        src.fill(0.0);
        return false;
    }
    let mut pos = v.pos;
    if !v.begun {
        v.begun = true;
        if v.start_offset < 0.0 && step != 0.0 {
            pos += (v.start_offset * step).abs();
        }
    }
    let table = if sinc_resample { Some(lanczos4_table()) } else { None };
    let len_i = len as isize;
    for (i, out) in src.iter_mut().enumerate() {
        let at = frame + i as f64;
        *out = if v.ended || at < v.start || at >= v.stop {
            0.0f32
        } else {
            let k = pos as usize;
            let f = pos - k as f64;
            let s = if let Some(table) = table {
                if f == 0.0 {
                    data[k.min(len - 1)] as f64
                } else {
                    let w = lanczos4_weights_from(table, f);
                    let mut sum = 0.0;
                    for (t, &wt) in w.iter().enumerate() {
                        let raw = k as isize + (t as isize - 3);
                        let idx = if v.looping {
                            raw.rem_euclid(len_i) as usize
                        } else {
                            raw.clamp(0, len_i - 1) as usize
                        };
                        sum += wt * data[idx] as f64;
                    }
                    sum
                }
            } else {
                let mut k2 = k + 1;
                if v.looping && (k as f64) < end && (k2 as f64) >= end {
                    let wrapped = pos + 1.0 - end;
                    k2 = if wrapped >= 0.0 { wrapped as usize } else { 0 };
                } else if k2 >= len {
                    k2 = k;
                }
                let (k, k2) = (k.min(len - 1), k2.min(len - 1));
                if k == k2 && k >= 1 {
                    let (s1, s2) = (data[k - 1] as f64, data[k] as f64);
                    s2 + (s2 - s1) * f
                } else {
                    (1.0 - f) * data[k] as f64 + f * data[k2] as f64
                }
            };
            pos += step;
            if pos >= end {
                if v.looping {
                    pos = (pos - end) % end;
                } else {
                    v.ended = true;
                    pos = pos.min(end);
                }
            }
            s as f32
        };
    }
    v.pos = pos;
    true
}

// What source_block does to the read position over the block, without
// reading a sample: the frames between the source's start and stop move it
// a step each, then it wraps (a loop) or ends.
fn skip_source(v: &mut Voice, len: usize, step: f64, frame: f64) {
    let end = len as f64;
    if v.ended || v.start >= frame + FRAMES as f64 || v.stop <= frame || step.abs() > end {
        return;
    }
    if !v.begun {
        v.begun = true;
        if v.start_offset < 0.0 && step != 0.0 {
            v.pos += (v.start_offset * step).abs();
        }
    }
    let frames = (v.stop.min(frame + FRAMES as f64) - v.start.max(frame)).max(0.0);
    v.pos += step * frames;
    if v.pos >= end {
        if v.looping {
            v.pos = (v.pos - end) % end;
        } else {
            v.ended = true;
            v.pos = end;
        }
    }
}

impl Engine {
    /// One block that nobody hears (the output's volume rests at 0): each
    /// voice's read position and parameters move on as `render` would move
    /// them, block by block, so a voice is where it should be when the sound
    /// comes back; nothing is read, filtered or summed.
    pub fn skip(&mut self) {
        let rate = self.rate;
        let frame = self.frame;
        self.frame += FRAMES as f64;
        let block = frame as u64;
        for v in self.voices.iter_mut() {
            if !v.on {
                continue;
            }
            let Some(Some(sample)) = self.samples.get(v.sample).filter(|s| s.as_ref().is_some_and(|s| s.ring.is_none())) else {
                v.on = false;
                continue;
            };
            let step = (sample.rate / rate * v.rate.k_rate(block, rate) as f64).clamp(0.0, 1024.0);
            let [left, right] = &mut v.sides;
            for timeline in [&mut v.gain, &mut v.send, &mut v.cutoff, left, right] {
                timeline.k_rate(block, rate);
            }
            skip_source(v, sample.frames, step, frame);
        }
    }

    /// An engine for `slots` voices at the context's `rate`; `q_db` is the
    /// lowpass's Q in dB. Its resonance is 10^(Q / 20) as Chromium works
    /// it out: fdlibm's expf, which is fdlibm's exp of the argument rounded
    /// to single precision, its result rounded to single.
    pub fn new(rate: f64, slots: usize, q_db: f64, x86: bool) -> Engine {
        let x = ((q_db / 20.0) * std::f64::consts::LN_10) as f32;
        Engine {
            rate,
            filtered: true,
            sinc_resample: false,
            nyquist: rate / 2.0,
            resonance: v8math::exp(x as f64) as f32 as f64,
            x86,
            inputs: slots,
            voices: vec![Voice::default(); slots],
            samples: Vec::new(),
            commands: Vec::new(),
            send: vec![0.0; FRAMES],
            frame: 0.0,
            gains: [0.0; FRAMES],
            sends: [0.0; FRAMES],
            src: [0.0; FRAMES],
        }
    }

    /// Enables or disables 8-tap Lanczos-4 resampling for fractional playback rates,
    /// pre-initializing the lookup table off the audio thread when enabled.
    pub fn set_sinc_resample(&mut self, enable: bool) {
        if enable {
            let _ = lanczos4_table();
        }
        self.sinc_resample = enable;
    }

    /// How many of the slots, from the first, have an input of Chromium's
    /// (the rest are the engine's alone).
    pub fn set_inputs(&mut self, inputs: usize) {
        self.inputs = inputs.min(self.voices.len());
    }

    /// Native stream assets arrive as owned PCM from the decoder thread.
    /// Slots are reserved at admission; moving a decoded buffer here never
    /// allocates on the device callback or changes an existing source cursor.
    pub fn reserve_samples(&mut self,count:usize){self.samples.resize_with(self.samples.len().max(count),||None);}
    pub fn decoded_sample(&mut self,id:usize,rate:f64,channels:usize,frames:usize,data:Vec<f32>){if id>=self.samples.len()||channels==0||channels>12||data.len()!=frames.saturating_mul(channels){return;}self.samples[id]=Some(Sample{rate,channels,frames,data,ring:None,feed:None});}
    /// Installs a sample made off the device thread (a streamed segment), or
    /// clears the slot.
    /// Puts `sample` in slot `id` and hands back the one it replaces, for the
    /// caller to free off the device thread.
    pub fn set_sample(&mut self, id: usize, sample: Option<Sample>) -> Option<Sample> { match self.samples.get_mut(id) { Some(slot) => std::mem::replace(slot, sample), None => sample } }
    /// Decodes ahead for every streamed sample, before a quantum renders.
    pub fn feed_streams(&mut self) { for sample in self.samples.iter_mut().flatten() { if sample.feed.is_some() { sample.feed(); } } }
    /// Room for sample `id`'s `frames` at `rate`, to fill before a voice
    /// plays it (allocates: called as a sample arrives, never mid-block).
    pub fn sample_storage(&mut self, id: usize, frames: usize, rate: f64) -> &mut [f32] {
        if self.samples.len() <= id {
            self.samples.resize_with(id + 1, || None);
        }
        self.samples[id] = Some(Sample { rate, channels: 1, frames, data: vec![0.0; frames], ring:None, feed:None });
        &mut self.samples[id].as_mut().unwrap().data
    }

    /// Channel-major decoded PCM shared by voices and stream sources.
    pub fn sample_channels(&mut self, id:usize, frames:usize, channels:usize, rate:f64)->&mut [f32] {
        self.sample_storage(id,frames*channels,rate);
        let sample=self.samples[id].as_mut().unwrap();
        sample.channels=channels;
        sample.frames=frames;
        &mut sample.data
    }

    /// Room for `len` command numbers (allocates; between blocks).
    pub fn command_storage(&mut self, len: usize) -> &mut [f64] {
        self.commands.clear();
        self.commands.resize(len, 0.0);
        &mut self.commands
    }

    /// Applies the commands in command_storage's first `len` numbers.
    pub fn apply_commands(&mut self, len: usize) {
        let commands = std::mem::take(&mut self.commands);
        let (rate, frame) = (self.rate, self.frame);
        let mut at = 0;
        while at < len.min(commands.len()) {
            let op = commands[at] as u32;
            let n = arity(op);
            if n == 0 || at + 1 + n > commands.len() {
                break;
            }
            let a = &commands[at + 1..at + 1 + n];
            let slot = a[0] as usize;
            at += 1 + n;
            if slot >= self.voices.len() {
                continue;
            }
            let v = &mut self.voices[slot];
            match op {
                START => {
                    let Some(Some(s)) = self.samples.get(a[1] as usize) else {
                        v.on = false;
                        continue;
                    };
                    // The offset within the sample, clipped to it; a whole
                    // frame when the source starts at rate 1, as the
                    // browser's (its interpolation then reads the samples
                    // as they are).
                    let offset = a[2].clamp(0.0, s.frames as f64 / s.rate);
                    let pos = if a[4] == 1.0 { time_to_frame(offset, s.rate, false) } else { offset * s.rate };
                    let start = time_to_frame(a[6], rate, true);
                    *v = Voice {
                        on: true,
                        sample: a[1] as usize,
                        looping: a[3] != 0.0,
                        pos,
                        start,
                        start_offset: a[6] * rate - start,
                        rate: Timeline::new(a[4] as f32),
                        cutoff: Timeline::new(a[5].min(self.nyquist) as f32),
                        ..Voice::default()
                    };
                }
                GAIN_SET => v.gain.insert(false, a[1] as f32, a[2], 0.0, frame, rate),
                GAIN => v.gain.insert(true, a[1] as f32, a[3], a[2], frame, rate),
                RATE => v.rate.insert(true, a[1] as f32, a[3], a[2], frame, rate),
                CUTOFF => v.cutoff.insert(true, a[1].min(self.nyquist) as f32, a[3], a[2], frame, rate),
                SEND => v.send.insert(true, a[1] as f32, a[3], a[2], frame, rate),
                RELEASE => {
                    // cancelScheduledValues(at), setTargetAtTime(0, at, tau),
                    // stop(at + after).
                    v.gain.cancel(a[3]);
                    v.gain.insert(true, 0.0, a[3], a[1], frame, rate);
                    v.stop = time_to_frame(a[3] + a[2], rate, true);
                }
                STOP => v.on = false,
                SIDE_SET | SIDE | CANCEL => {
                    let Some(side) = v.sides.get_mut(a[1] as usize) else { continue };
                    match op {
                        SIDE_SET => {
                            side.set_value(a[2] as f32);
                            side.insert(false, a[2] as f32, a[3], 0.0, frame, rate);
                        }
                        SIDE => side.insert(true, a[2] as f32, a[4], a[3], frame, rate),
                        _ => side.cancel(a[2]),
                    }
                }
                LIGHT_PLACE => {
                    let gains=crate::stereo::alsoft(a[1],a[2],a[3]);
                    for ((&gain, last_slot), side) in gains.iter().zip(&mut v.light_levels).zip(&mut v.sides) {
                        let value=gain*a[4];
                        if !value.is_finite(){continue;}
                        let last=*last_slot;
                        if !v.placed {side.set_value(value as f32);side.insert(false,value as f32,a[5],0.0,frame,rate);}
                        else if (value-last).abs()>1e-3*value.abs().max(last.abs())||(value==0.0)!=(last==0.0){side.insert(true,value as f32,a[5],0.015,frame,rate);}
                        else{continue;}
                        *last_slot=value;
                    }
                    v.placed=true;
                }
                STOP_AT => v.stop = time_to_frame(a[1], rate, true),
                _ => {}
            }
        }
        self.commands = commands;
    }

    /// One block: each voice into its slot's run of `inputs` (and marked
    /// present), and the send summed into `self.send`. A voice past its
    /// stop or its sample's end plays silence into its lowpass until the
    /// page stops it (Chromium's filter rings on until its nodes are
    /// disconnected).
    pub fn render(&mut self, inputs: &mut [f32], present: &mut [u8]) {
        present[self.inputs..].fill(0);
        self.send.fill(0.0);
        let (rate, x86, nyquist, resonance, sinc_resample) = (self.rate, self.x86, self.nyquist, self.resonance, self.sinc_resample);
        let frame = self.frame;
        self.frame += FRAMES as f64;
        let block = frame as u64;
        let send = &mut self.send[..FRAMES];
        let (gains, sends, src) = (&mut self.gains, &mut self.sends, &mut self.src);
        for (slot, v) in self.voices.iter_mut().enumerate() {
            if !v.on {
                continue;
            }
            // (A streamed segment's ring is for stream sources alone.)
            let Some(Some(sample)) = self.samples.get(v.sample).filter(|s| s.as_ref().is_some_and(|s| s.ring.is_none())) else {
                v.on = false;
                continue;
            };
            // The source's rate (k-rate), the lowpass's cutoff (k-rate).
            let step = (sample.rate / rate * v.rate.k_rate(block, rate) as f64).clamp(0.0, 1024.0);
            let cutoff = v.cutoff.k_rate(block, rate);
            if cutoff != v.made_for {
                v.b = lowpass(cutoff as f64 / nyquist, resonance);
                v.made_for = cutoff;
            }
            // The gain and the send: a value a sample under automation; a
            // constant one otherwise, where a 0 is silence outright (the
            // browser zeroes the output rather than multiplying).
            let gain_zero = !v.gain.has_events() && v.gain.value() == 0.0;
            if v.gain.has_events() {
                v.gain.a_rate(block, gains, rate, x86);
            } else {
                gains.fill(v.gain.value());
            }
            let send_zero = !v.send.has_events() && v.send.value() == 0.0;
            if v.send.has_events() {
                v.send.a_rate(block, sends, rate, x86);
            } else {
                sends.fill(v.send.value());
            }
            source_block(v, &sample.data[..sample.frames], step, frame, src, sinc_resample);
            let out = &mut inputs[slot * FRAMES..(slot + 1) * FRAMES];
            for i in 0..FRAMES {
                let g = if gain_zero { 0.0 } else { src[i] * gains[i] };
                if !send_zero { send[i] += g * sends[i]; }
                out[i] = g;
            }
            // Classic voices have no lowpass at all. Keep their gain's
            // samples, without paying for a bypassed biquad recurrence.
            if self.filtered {
                let [b0, b1, b2, a1, a2] = v.b;
                let (mut x1, mut x2, mut y1, mut y2) = (v.x1, v.x2, v.y1, v.y2);
                for sample in out {
                    let x = *sample as f64;
                    let y = (b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) as f32;
                    *sample = y;
                    x2 = x1;
                    x1 = x;
                    y2 = y1;
                    y1 = y as f64;
                }
                v.x1 = flush(x1);
                v.x2 = flush(x2);
                v.y1 = flush(y1);
                v.y2 = flush(y2);
            }
            present[slot] = 1;
        }
    }

    /// One block of the light mix: each voice's source through its two
    /// speaker gains, summed into `out` (128 frames of the left speaker,
    /// then 128 of the right) in slot order. A gain's values run every
    /// block, its input silent or not (Chromium works out a node's
    /// params even while it passes silence on); a gain holding 0 without
    /// automation outputs silence, as a silent source makes its gains do.
    pub fn render_light(&mut self, out: &mut [f32]) {
        let (rate, x86, sinc_resample) = (self.rate, self.x86, self.sinc_resample);
        let frame = self.frame;
        self.frame += FRAMES as f64;
        let block = frame as u64;
        let (values, src) = (&mut self.gains, &mut self.src);
        let mut written = [false; 2];
        for v in self.voices.iter_mut() {
            if !v.on {
                continue;
            }
            // (A streamed segment's ring is for stream sources alone.)
            let Some(Some(sample)) = self.samples.get(v.sample).filter(|s| s.as_ref().is_some_and(|s| s.ring.is_none())) else {
                v.on = false;
                continue;
            };
            let step = (sample.rate / rate * v.rate.k_rate(block, rate) as f64).clamp(0.0, 1024.0);
            let playing = source_block(v, &sample.data[..sample.frames], step, frame, src, sinc_resample);
            for (c, side) in v.sides.iter_mut().enumerate() {
                let zero = !side.has_events() && side.value() == 0.0;
                if side.has_events() {
                    side.a_rate(block, values, rate, x86);
                } else {
                    values.fill(side.value());
                }
                if !playing || zero {
                    continue;
                }
                // The merger's input: the first connection copied, the
                // rest added.
                let o = &mut out[c * FRAMES..(c + 1) * FRAMES];
                if written[c] {
                    for i in 0..FRAMES {
                        o[i] += src[i] * values[i];
                    }
                } else {
                    for i in 0..FRAMES {
                        o[i] = src[i] * values[i];
                    }
                    written[c] = true;
                }
            }
        }
        for (c, w) in written.iter().enumerate() {
            if !w {
                out[c * FRAMES..(c + 1) * FRAMES].fill(0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skipped_block_moves_a_voice_on_as_a_rendered_one() {
        let make = || {
            let mut e = Engine::new(48000.0, 4, -3.0103, true);
            for (i, x) in e.sample_storage(0, 1000, 24000.0).iter_mut().enumerate() {
                *x = (i as f32) / 1000.0;
            }
            let c = e.command_storage(8 + 4);
            c[..8].copy_from_slice(&[START as f64, 2.0, 0.0, 0.0, 1.0, 1.0, 24000.0, 0.0]);
            c[8..12].copy_from_slice(&[GAIN_SET as f64, 2.0, 1.0, 0.0]);
            e.apply_commands(12);
            e
        };
        let (mut heard, mut skipped) = (make(), make());
        let (mut a, mut b) = (vec![0.0f32; 4 * FRAMES], vec![0.0f32; 4 * FRAMES]);
        let (mut pa, mut pb) = (vec![0u8; 4], vec![0u8; 4]);
        // Past the loop's end (2000 frames at half a sample a frame), then both play.
        for _ in 0..20 {
            heard.render(&mut a, &mut pa);
            skipped.skip();
        }
        heard.render(&mut a, &mut pa);
        skipped.render(&mut b, &mut pb);
        assert_eq!(a, b);
        assert!(a[2 * FRAMES..3 * FRAMES].iter().any(|&x| x != 0.0));
    }

    #[test]
    fn a_voice_plays_its_sample_at_its_rate() {
        let mut e = Engine::new(48000.0, 4, -3.0103, true);
        let data = e.sample_storage(0, 1000, 24000.0);
        for (i, x) in data.iter_mut().enumerate() {
            *x = (i as f32) / 1000.0;
        }
        let c = e.command_storage(8 + 4);
        c[..8].copy_from_slice(&[START as f64, 2.0, 0.0, 0.0, 0.0, 0.5, 24000.0, 0.0]);
        c[8..12].copy_from_slice(&[GAIN_SET as f64, 2.0, 1.0, 0.0]);
        e.apply_commands(12);
        let mut inputs = vec![0.0f32; 4 * FRAMES];
        let mut present = vec![0u8; 4];
        e.render(&mut inputs, &mut present);
        assert_eq!(present, [0, 0, 1, 0]);
        // A quarter of the sample's rate: output sample 4 is the sample's
        // second (the lowpass at the Nyquist frequency passes it as it is).
        assert_eq!(inputs[2 * FRAMES + 4], 0.001);
        assert_eq!(inputs[2 * FRAMES + 2], ((0.5 * 0.0f32 as f64 + 0.5 * 0.001f32 as f64) as f32));
        // 1000 frames at 0.25 a frame: past 4000 frames, silence.
        for _ in 0..32 {
            e.render(&mut inputs, &mut present);
        }
        assert!(e.voices[2].ended);
        assert!(inputs[2 * FRAMES..3 * FRAMES].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn the_light_mix_sums_each_voice_through_its_speaker_gains() {
        let mut e = Engine::new(48000.0, 4, -3.0103, true);
        let data = e.sample_storage(0, 48000, 48000.0);
        data.fill(0.5);
        // Two voices at rate 1: one a quarter left and three quarters
        // right, one all left; a gain made and set to 0, then placed.
        let mut cmds = vec![];
        for (slot, l, r) in [(0.0, 0.25, 0.75), (1.0, 1.0, 0.0)] {
            cmds.extend_from_slice(&[START as f64, slot, 0.0, 0.0, 1.0, 1.0, 24000.0, 0.0]);
            for (side, g) in [(0.0, l), (1.0, r)] {
                cmds.extend_from_slice(&[SIDE_SET as f64, slot, side, 0.0, 0.0]);
                cmds.extend_from_slice(&[SIDE_SET as f64, slot, side, g, 0.0]);
            }
        }
        let n = cmds.len();
        e.command_storage(n).copy_from_slice(&cmds);
        e.apply_commands(n);
        let mut out = vec![0.0f32; 2 * FRAMES];
        e.render_light(&mut out);
        assert!(out[..FRAMES].iter().all(|&x| x == 0.5 * 0.25 + 0.5));
        assert!(out[FRAMES..].iter().all(|&x| x == 0.5 * 0.75));
        // Faded out (cancel, then setTargetAtTime 0) and stopped 20 ms on.
        let at = 128.0 / 48000.0;
        let mut cmds = vec![];
        for side in [0.0, 1.0] {
            cmds.extend_from_slice(&[CANCEL as f64, 0.0, side, at]);
            cmds.extend_from_slice(&[SIDE as f64, 0.0, side, 0.0, 0.002, at]);
        }
        cmds.extend_from_slice(&[STOP_AT as f64, 0.0, at + 0.02]);
        let n = cmds.len();
        e.command_storage(n).copy_from_slice(&cmds);
        e.apply_commands(n);
        // A block is 1.3 time constants: about a quarter is left by its end.
        e.render_light(&mut out);
        assert!(out[FRAMES + FRAMES - 1] < 0.5 * 0.75 * 0.3);
        for _ in 0..8 {
            e.render_light(&mut out);
        }
        // Only the second voice is left, all on the left.
        assert!(out[..FRAMES].iter().all(|&x| x == 0.5));
        assert!(out[FRAMES..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_release_fades_then_stops_the_source() {
        let mut e = Engine::new(48000.0, 1, -3.0103, true);
        let data = e.sample_storage(0, 48000, 48000.0);
        data.fill(0.5);
        let c = e.command_storage(8 + 4);
        c[..8].copy_from_slice(&[START as f64, 0.0, 0.0, 0.0, 1.0, 1.0, 24000.0, 0.0]);
        c[8..12].copy_from_slice(&[GAIN_SET as f64, 0.0, 1.0, 0.0]);
        e.apply_commands(12);
        let mut inputs = vec![0.0f32; FRAMES];
        let mut present = vec![0u8; 1];
        e.render(&mut inputs, &mut present);
        assert!(inputs.iter().all(|&x| x == 0.5));
        // Released at the next block, 40 ms to its stop: frame 128 + 1920.
        let at = 128.0 / 48000.0;
        let c = e.command_storage(5);
        c.copy_from_slice(&[RELEASE as f64, 0.0, 0.01, 0.04, at]);
        e.apply_commands(5);
        for _ in 1..16 {
            e.render(&mut inputs, &mut present);
        }
        assert!(inputs[FRAMES - 1] > 0.0 && inputs[FRAMES - 1] < 0.05);
        e.render(&mut inputs, &mut present);
        assert!(inputs.iter().all(|&x| x == 0.0));
    }
    #[test]
    fn voices_use_the_first_pcm_channel_and_its_frame_count() {
        let mut e=Engine::new(48000.0,1,-3.0103,true);e.filtered=false;
        let pcm=e.sample_channels(0,8,2,48000.0);pcm[..8].fill(0.25);pcm[8..].fill(0.75);
        let commands=[START as f64,0.0,0.0,0.0,0.0,1.0,24000.0,0.0,GAIN_SET as f64,0.0,1.0,0.0];
        e.command_storage(commands.len()).copy_from_slice(&commands);e.apply_commands(commands.len());
        let mut output=[0.0;FRAMES];let mut present=[0];e.render(&mut output,&mut present);
        assert!(output[..8].iter().all(|&v|v==0.25));assert!(output[8..].iter().all(|&v|v==0.0));
    }

    #[test]
    fn sinc_resample_preserves_high_frequency_passband_and_suppresses_aliasing() {
        let render_tone = |sinc: bool, src_rate: f64, freq: f64| -> Vec<f32> {
            let mut e = Engine::new(48000.0, 1, -3.0103, true);
            e.filtered = false;
            e.set_sinc_resample(sinc);
            let n_src = (src_rate * 0.1) as usize;
            let pcm = e.sample_storage(0, n_src, src_rate);
            for (i, s) in pcm.iter_mut().enumerate() {
                *s = (2.0 * std::f64::consts::PI * freq * i as f64 / src_rate).sin() as f32;
            }
            let cmds = [START as f64, 0.0, 0.0, 0.0, 1.0, 1.0, 24000.0, 0.0, GAIN_SET as f64, 0.0, 1.0, 0.0];
            e.command_storage(cmds.len()).copy_from_slice(&cmds);
            e.apply_commands(cmds.len());
            let mut out = Vec::with_capacity(24 * FRAMES);
            let mut block = [0.0f32; FRAMES];
            let mut present = [0u8; 1];
            for _ in 0..24 {
                e.render(&mut block, &mut present);
                out.extend_from_slice(&block);
            }
            out
        };
        let dft_mag = |sig: &[f32], freq: f64| -> f64 {
            let n = sig.len();
            let (mut re, mut im, mut wsum) = (0.0, 0.0, 0.0);
            for (i, &x) in sig.iter().enumerate() {
                let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
                let ph = 2.0 * std::f64::consts::PI * freq * i as f64 / 48000.0;
                re += x as f64 * w * ph.cos();
                im -= x as f64 * w * ph.sin();
                wsum += w;
            }
            2.0 * (re * re + im * im).sqrt() / wsum
        };

        // 8 kHz sine at 22,050 Hz -> 48,000 Hz; first alias image is at 22,050 - 8,000 = 14,050 Hz.
        let lin = render_tone(false, 22050.0, 8000.0);
        let sinc = render_tone(true, 22050.0, 8000.0);
        let lin_sig_db = 20.0 * dft_mag(&lin[256..2304], 8000.0).log10();
        let lin_img_dbc = 20.0 * (dft_mag(&lin[256..2304], 14050.0) / dft_mag(&lin[256..2304], 8000.0)).log10();
        let sinc_sig_db = 20.0 * dft_mag(&sinc[256..2304], 8000.0).log10();
        let sinc_img_dbc = 20.0 * (dft_mag(&sinc[256..2304], 14050.0) / dft_mag(&sinc[256..2304], 8000.0)).log10();

        assert!(lin_sig_db < -3.0, "expected linear droop > 3 dB at 8 kHz, got {lin_sig_db:.2} dB");
        assert!(lin_img_dbc > -15.0, "expected linear alias > -15 dBc, got {lin_img_dbc:.2} dBc");
        assert!(sinc_sig_db > -0.6, "Lanczos-4 must keep 8 kHz passband flat, got {sinc_sig_db:.2} dB");
        assert!(sinc_img_dbc < -25.0, "Lanczos-4 must suppress 14.05 kHz alias < -25 dBc, got {sinc_img_dbc:.2} dBc");

        // Unity 48 kHz playback matches bit-for-bit regardless of sinc_resample.
        let unity_lin = render_tone(false, 48000.0, 4000.0);
        let unity_sinc = render_tone(true, 48000.0, 4000.0);
        assert_eq!(unity_lin, unity_sinc);
    }

}
