//! Which of an output device's formats the client opens, and the adapter that
//! plays the 48 kHz engine through it.
//!
//! A device offers what its system lets it: Windows' shared mode offers exactly
//! the format its sound settings set (any rate the player picked, say 24 bit
//! at 96 kHz, and the speaker setup's channel count, in 32-bit float or
//! integers); ALSA, PipeWire and Core Audio offer ranges. The engine mixes at
//! 48 kHz. Opening only 48 kHz stereo left a device set to another rate or
//! another speaker setup silent. So: 48 kHz at the width asked for when the
//! device takes it, then 48 kHz at any width, then the device's own format,
//! then anything it lists; the adapter resamples and maps the channels. Only
//! when nothing can be opened is there no sound, and the player is told.

/// A sample format the client can write (what `cpal` lists; 64-bit integers are not written).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { F32, F64, I32, I16, U16, U32, I8, U8, Other }

impl Format {
    pub fn of(format: cpal::SampleFormat) -> Self {
        use cpal::SampleFormat as S;
        match format {
            S::F32 => Self::F32, S::F64 => Self::F64, S::I32 => Self::I32, S::I16 => Self::I16,
            S::U16 => Self::U16, S::U32 => Self::U32, S::I8 => Self::I8, S::U8 => Self::U8,
            _ => Self::Other,
        }
    }
    /// The preference among formats a device offers together: float, then the widest integers.
    fn rank(self) -> Option<u8> {
        match self {
            Self::F32 => Some(0), Self::I32 => Some(1), Self::F64 => Some(2), Self::I16 => Some(3), Self::U32 => Some(4),
            Self::U16 => Some(5), Self::I8 => Some(6), Self::U8 => Some(7), Self::Other => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::F32 => "32-bit float", Self::F64 => "64-bit float", Self::I32 => "32-bit", Self::I16 => "16-bit",
            Self::U16 => "16-bit unsigned", Self::U32 => "32-bit unsigned", Self::I8 => "8-bit", Self::U8 => "8-bit unsigned",
            Self::Other => "an unsupported sample format",
        }
    }
}

/// One supported output configuration, as a device lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer { pub channels: u16, pub min_rate: u32, pub max_rate: u32, pub format: Format }

/// What is opened: a configuration and the rate inside its range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice { pub channels: u16, pub rate: u32, pub format: Format }

/// The rates tried when a device's range does not hold the engine's, nearest first after the
/// device's own.
const COMMON_RATES: [u32; 6] = [48000, 96000, 44100, 88200, 192000, 32000];

/// The configuration to open for an engine at `rate` asking for `wanted` channels, from what the
/// device offers (`offers`) and its own format (`default`): None when it offers nothing the
/// client can write.
pub fn choose(offers: &[Offer], default: Option<Offer>, rate: u32, wanted: u16) -> Option<Choice> {
    let usable = |o: &&Offer| o.format.rank().is_some() && o.channels > 0 && o.min_rate <= o.max_rate;
    let holds = |o: &Offer, r: u32| o.min_rate <= r && r <= o.max_rate;
    let best = |pick: &dyn Fn(&Offer) -> bool| {
        offers.iter().filter(usable).filter(|o| pick(o)).min_by_key(|o| o.format.rank()).copied()
    };
    let at = |o: Offer, r: u32| Choice { channels: o.channels, rate: r, format: o.format };
    // 1. The engine's rate, at the width asked for, then stereo.
    for width in [wanted, 2] {
        if let Some(o) = best(&|o| o.channels == width && holds(o, rate)) {
            return Some(at(o, rate));
        }
    }
    // 2. The engine's rate at the device's own width, then any width (most channels last: a
    //    stereo engine maps onto the front pair).
    let own = default.map(|d| d.channels);
    if let Some(o) = own.and_then(|w| best(&|o| o.channels == w && holds(o, rate))) {
        return Some(at(o, rate));
    }
    if let Some(o) = offers.iter().filter(usable).filter(|o| holds(o, rate))
        .min_by_key(|o| (o.channels.abs_diff(wanted.max(2)), o.format.rank())).copied() {
        return Some(at(o, rate));
    }
    // 3. The device's own format, at its own rate: the adapter resamples.
    if let Some(d) = default.filter(|d| d.format.rank().is_some() && d.channels > 0) {
        if let Some(o) = best(&|o| o.channels == d.channels && o.format == d.format && holds(o, d.min_rate)) {
            return Some(at(o, d.min_rate));
        }
        return Some(at(d, d.min_rate));
    }
    // 4. Anything it lists, at a common rate inside its range, else the range's top.
    let o = offers.iter().filter(usable).min_by_key(|o| (o.channels.abs_diff(wanted.max(2)), o.format.rank())).copied()?;
    let r = COMMON_RATES.iter().copied().find(|r| holds(&o, *r)).unwrap_or(o.max_rate);
    Some(at(o, r))
}

/// The device's own format and what it offers, as a log line and an on-screen note say it.
pub fn describe(default: Option<Offer>, offers: &[Offer]) -> String {
    let one = |o: &Offer| {
        let rate = if o.min_rate == o.max_rate { format!("{} Hz", o.min_rate) } else { format!("{}-{} Hz", o.min_rate, o.max_rate) };
        format!("{} channels, {rate}, {}", o.channels, o.format.name())
    };
    match default {
        Some(d) => format!("device format {}; {} offered", one(&d), offers.len()),
        None if offers.is_empty() => "the device lists no format".to_string(),
        None => format!("{} offered, first {}", offers.len(), one(&offers[0])),
    }
}

/// The most channels a frame of the engine carries (the widest layout, 7.1.4).
const MAX_ENGINE: usize = 12;

/// Maps the engine's frame (`engine` channels) onto a device frame: the same channels when the
/// widths agree, the average of the front pair on a mono device, a stereo engine on the front
/// pair of a wider device, else the channels both have.
pub fn map_frame(engine: &[f32], device: &mut [f32]) {
    device.fill(0.0);
    match (engine.len(), device.len()) {
        (e, d) if e == d => device.copy_from_slice(engine),
        (e, 1) if e >= 2 => device[0] = 0.5 * (engine[0] + engine[1]),
        (e, d) => {
            let n = e.min(d);
            device[..n].copy_from_slice(&engine[..n]);
        }
    }
}

/// Plays an engine output at `from` Hz, `engine` channels wide, on a device at `to` Hz,
/// `device` channels wide: linear interpolation between the engine's frames, rendered a quantum
/// at a time into a buffer allocated here, never in the callback.
pub struct Adapter {
    engine: usize,
    device: usize,
    step: f64,
    frac: f64,
    block: Vec<f32>,
    at: usize,
    prev: [f32; MAX_ENGINE],
    cur: [f32; MAX_ENGINE],
    frame: Vec<f32>,
    primed: bool,
}

impl Adapter {
    pub fn new(from: u32, to: u32, engine: usize, device: usize) -> Self {
        let engine = engine.clamp(1, MAX_ENGINE);
        let frames = ::audio::FRAMES;
        Self {
            engine,
            device: device.max(1),
            step: f64::from(from) / f64::from(to.max(1)),
            frac: 1.0,
            block: vec![0.0; frames * engine],
            at: frames,
            prev: [0.0; MAX_ENGINE],
            cur: [0.0; MAX_ENGINE],
            frame: vec![0.0; device.max(1)],
            primed: false,
        }
    }

    /// The next engine frame into `cur`, the one before it into `prev`.
    fn advance(&mut self, render: &mut dyn FnMut(&mut [f32])) {
        self.prev = self.cur;
        if self.at * self.engine >= self.block.len() {
            render(&mut self.block);
            self.at = 0;
        }
        let start = self.at * self.engine;
        self.cur[..self.engine].copy_from_slice(&self.block[start..start + self.engine]);
        self.at += 1;
    }

    /// Fills `data` (device frames), drawing engine frames from `render` a quantum at a time.
    pub fn fill<T: cpal::SizedSample + cpal::FromSample<f32>>(&mut self, data: &mut [T], render: &mut dyn FnMut(&mut [f32])) {
        let mut mixed = [0.0f32; MAX_ENGINE];
        if !self.primed {
            // The first frame plays as it is, not faded in from silence.
            self.advance(render);
            self.prev = self.cur;
            self.frac = 0.0;
            self.primed = true;
        }
        for out in data.chunks_mut(self.device) {
            while self.frac >= 1.0 {
                self.advance(render);
                self.frac -= 1.0;
            }
            let t = self.frac as f32;
            for ((m, p), c) in mixed.iter_mut().zip(&self.prev).zip(&self.cur).take(self.engine) {
                *m = p + (c - p) * t;
            }
            map_frame(&mixed[..self.engine], &mut self.frame);
            for (sample, value) in out.iter_mut().zip(&self.frame) {
                *sample = T::from_sample(*value);
            }
            self.frac += self.step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(channels: u16, min_rate: u32, max_rate: u32, format: Format) -> Offer {
        Offer { channels, min_rate, max_rate, format }
    }

    // Windows' shared mode, set to 24 bit at 96 kHz: the engine's format is 32-bit float at that
    // rate, and that alone is offered. The client opens it and resamples, instead of no sound.
    #[test]
    fn a_windows_device_set_to_another_rate_opens_at_its_own() {
        for rate in [44100, 88200, 96000, 192000] {
            let mix = offer(2, rate, rate, Format::F32);
            assert_eq!(choose(&[mix], Some(mix), 48000, 2), Some(Choice { channels: 2, rate, format: Format::F32 }));
        }
    }

    // A shared-mode device whose format is integer (16, 24 in 32 or 32 bit) or float: each opens.
    #[test]
    fn every_integer_and_float_format_opens() {
        for format in [Format::I16, Format::I32, Format::F32, Format::U16, Format::U32, Format::F64, Format::I8, Format::U8] {
            let only = offer(2, 48000, 48000, format);
            assert_eq!(choose(&[only], Some(only), 48000, 2).map(|c| c.format), Some(format));
        }
        // Offered together, float is taken first, then the widest integers.
        let all = [offer(2, 48000, 48000, Format::I16), offer(2, 48000, 48000, Format::I32), offer(2, 48000, 48000, Format::F32)];
        assert_eq!(choose(&all, None, 48000, 2).unwrap().format, Format::F32);
        assert_eq!(choose(&all[..2], None, 48000, 2).unwrap().format, Format::I32);
    }

    // Speakers set to 5.1 or 7.1: shared mode offers only that width. Stereo asked for is played
    // on the front pair rather than refused; the width asked for is taken when offered.
    #[test]
    fn a_surround_only_device_takes_a_stereo_engine() {
        let six = offer(6, 48000, 48000, Format::F32);
        assert_eq!(choose(&[six], Some(six), 48000, 2), Some(Choice { channels: 6, rate: 48000, format: Format::F32 }));
        let eight = offer(8, 48000, 48000, Format::F32);
        assert_eq!(choose(&[six, eight], Some(eight), 48000, 6).unwrap().channels, 6);
        assert_eq!(choose(&[six, eight], Some(eight), 48000, 2).unwrap().channels, 8, "the device's own width before another");
        let mono = offer(1, 44100, 44100, Format::I16);
        assert_eq!(choose(&[mono], Some(mono), 48000, 2), Some(Choice { channels: 1, rate: 44100, format: Format::I16 }));
    }

    // ALSA, PipeWire and Core Audio list ranges: 48 kHz stereo as before, at the format ranked first.
    #[test]
    fn a_range_device_opens_at_the_engines_rate_as_before() {
        let offers = [offer(2, 8000, 192000, Format::I16), offer(2, 8000, 192000, Format::F32), offer(8, 8000, 192000, Format::F32)];
        assert_eq!(choose(&offers, Some(offer(2, 44100, 44100, Format::I16)), 48000, 2),
            Some(Choice { channels: 2, rate: 48000, format: Format::F32 }));
        assert_eq!(choose(&offers, None, 48000, 8).unwrap().channels, 8);
        // A range without 48 kHz and no default: a common rate inside it.
        assert_eq!(choose(&[offer(2, 88200, 192000, Format::I32)], None, 48000, 2).unwrap().rate, 96000);
    }

    // Nothing the client can write: no choice, and the description says what the device has.
    #[test]
    fn nothing_writable_is_said() {
        let odd = offer(2, 48000, 48000, Format::Other);
        assert_eq!(choose(&[odd], Some(odd), 48000, 2), None);
        assert_eq!(choose(&[], None, 48000, 2), None);
        assert!(describe(Some(odd), &[odd]).contains("2 channels, 48000 Hz, an unsupported sample format"));
        assert_eq!(describe(None, &[]), "the device lists no format");
    }

    // The adapter keeps time: 48 kHz into 96 kHz doubles the frames, into 44.1 kHz draws the
    // engine 48/44.1 times faster, and a constant comes through unchanged on every channel mapping.
    #[test]
    fn the_adapter_resamples_and_maps_channels() {
        for (to, device) in [(96000u32, 2usize), (44100, 2), (48000, 1), (48000, 6), (192000, 8)] {
            let mut drawn = 0usize;
            let mut adapter = Adapter::new(48000, to, 2, device);
            let frames = 4096;
            let mut out = vec![0.0f32; frames * device];
            let mut render = |block: &mut [f32]| { drawn += block.len() / 2; block.fill(0.25); };
            adapter.fill(&mut out, &mut render);
            adapter.fill(&mut out, &mut render);
            let expected = 2.0 * frames as f64 * 48000.0 / f64::from(to);
            assert!((drawn as f64 - expected).abs() <= 2.0 * ::audio::FRAMES as f64, "{to} Hz: drew {drawn}, expected about {expected}");
            for frame in out.chunks(device) {
                assert!((frame[0] - 0.25).abs() < 1e-6);
                if device >= 2 { assert!((frame[1] - 0.25).abs() < 1e-6); }
                assert!(frame.iter().skip(2).all(|v| *v == 0.0), "only the front pair plays a stereo engine");
            }
        }
        // Integer output: the same samples, converted.
        let mut adapter = Adapter::new(48000, 48000, 2, 2);
        let mut out = vec![0i16; 64];
        adapter.fill(&mut out, &mut |block: &mut [f32]| block.fill(0.5));
        assert!(out.iter().all(|v| (*v - 16384).abs() <= 1), "{out:?}");
    }

    #[test]
    fn frames_map_between_widths() {
        let mut mono = [0.0];
        map_frame(&[0.2, 0.6], &mut mono);
        assert!((mono[0] - 0.4).abs() < 1e-6);
        let mut wide = [9.0; 6];
        map_frame(&[0.2, 0.6], &mut wide);
        assert_eq!(wide, [0.2, 0.6, 0.0, 0.0, 0.0, 0.0]);
        let mut same = [0.0; 2];
        map_frame(&[0.3, 0.4], &mut same);
        assert_eq!(same, [0.3, 0.4]);
    }
}
