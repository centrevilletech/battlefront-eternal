//! A map's Effect("Lightning"), as both games run it: bursts of short flashes
//! that light the map and its sky dome. Between flashes the map keeps its own
//! light, and the dome stays darkened by SkyDomeDarkenFactor.

use crate::random::Random;
use serde_json::Value;

// How much of the sun's colour the ambient light takes on during a flash.
const SUN_SHARE: f64 = 0.333;

struct Settings {
    color: [f64; 3],
    sun_fade: f64,
    dome_darken: f64,
    brightness: f64,
    fade: f64,
    between: [f64; 2],
    within: [f64; 2],
    count: [f64; 2],
}

/// The thunder a new flash starts: a burst's first flash cracks, and every flash
/// with another one to follow rumbles, so a burst of two or more opens with both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Thunder {
    pub crack: bool,
    pub sub: bool,
}

/// The map's light during a flash, colours from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lit {
    pub sun: [f64; 3],
    pub ambients: [[f64; 3]; 4],
}

pub struct Lightning {
    settings: Settings,
    random: Random,
    since: f64,
    next: f64,
    left: u32,
    brightness: f64,
    // The flash's strength this frame, None between flashes.
    flash: Option<f64>,
    /// The player turned flashes off: the thunder stays, the light holds as between flashes.
    pub still: bool,
    pub sounds: [String; 2],
}

fn pair(v: &Value, key: &str, fallback: [f64; 2]) -> [f64; 2] {
    let lo = v[key][0].as_f64().filter(|n| n.is_finite()).unwrap_or(fallback[0]);
    let hi = v[key][1].as_f64().filter(|n| n.is_finite()).unwrap_or(if v[key].is_array() { lo } else { fallback[1] });
    [lo.max(0.), hi.max(lo).max(0.)]
}

impl Lightning {
    /// None unless the map's weather turns lightning on.
    pub fn new(weather: &Value) -> Option<Self> {
        let v = &weather["lightning"];
        if !v.is_object() {
            return None;
        }
        let number = |key: &str, fallback: f64| v[key][0].as_f64().filter(|n| n.is_finite()).unwrap_or(fallback);
        let between = pair(v, "TimeBetweenFlashesMinMax", [3., 8.]);
        let settings = Settings {
            color: std::array::from_fn(|i| v["Color"][i].as_f64().unwrap_or([239., 248., 255.][i]) / 255.),
            sun_fade: number("SunlightFadeFactor", 0.1).clamp(0., 1.),
            dome_darken: number("SkyDomeDarkenFactor", 0.4).clamp(0., 1.),
            brightness: number("BrightnessMin", 0.9).clamp(0., 1.),
            fade: number("FadeTime", 0.2).max(0.),
            between,
            within: pair(v, "TimeBetweenSubFlashesMinMax", [0.08, 0.16]),
            count: pair(v, "NumSubFlashesMinMax", [2., 5.]),
        };
        let name = |key: &str| v[key][0].as_str().unwrap_or("").to_owned();
        Some(Self {
            settings,
            random: Random::new(4127),
            since: 0.,
            // The first burst waits the longest time between two.
            next: between[1],
            left: 0,
            brightness: 0.,
            flash: None,
            still: false,
            sounds: [name("SoundCrack"), name("SoundSubCrack")],
        })
    }

    /// Steps the frame's time and answers the thunder it starts. A stopped
    /// battle passes no time, which holds the light as it is. However long the
    /// frame, it starts one flash at most: a stall is not caught up.
    pub fn update(&mut self, dt: f64) -> Thunder {
        let mut thunder = Thunder::default();
        if !dt.is_finite() || dt <= 0. {
            return thunder;
        }
        self.since += dt;
        if self.since > self.next {
            self.since = 0.;
            let s = &self.settings;
            if self.left == 0 {
                self.left = (self.random.rand(s.count[0], s.count[1] + 1.).floor() as u32).clamp(1, 64);
                thunder.crack = true;
            }
            self.left -= 1;
            self.brightness = self.random.rand(s.brightness, 1.);
            // The burst's last flash waits for the next burst.
            let wait = if self.left == 0 { s.between } else { s.within };
            self.next = self.random.rand(wait[0], wait[1]);
            thunder.sub = self.left > 0;
        }
        self.flash = (self.since < self.settings.fade).then(|| {
            let e = (1. - self.since / self.settings.fade) * self.brightness;
            e + (self.random.next() - 0.5) * (1. - e) * e
        });
        thunder
    }

    fn shown(&self) -> Option<f64> {
        self.flash.filter(|_| !self.still)
    }

    /// The part of the dome's light that is taken away, 0 to 1: from the
    /// battle's first frame on, long before the first flash.
    pub fn dome_dark(&self) -> f64 {
        self.settings.dome_darken * (1. - self.shown().unwrap_or(0.))
    }

    /// The map's own light `own` during a flash; None leaves it alone.
    pub fn light(&self, own: &Lit) -> Option<Lit> {
        let e = self.shown()?;
        let s = &self.settings;
        let peak = own.sun.iter().sum::<f64>() / 3.;
        let base = self.since / s.fade * peak;
        let keep = 1. - s.sun_fade;
        // The flash's own light first, then the sun as the flash gives way to it.
        let (sun, share) = if e > base {
            (s.color.map(|c| c * (1. - (e - base))), 1.)
        } else {
            let k = if peak > 0. { 1. - (base - e) / peak } else { 1. };
            (own.sun.map(|c| c * k), k)
        };
        let ambients = own.ambients.map(|a| std::array::from_fn(|i| (a[i] + own.sun[i] * SUN_SHARE * share) * keep));
        Some(Lit { sun, ambients })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn storm() -> Lightning {
        Lightning::new(&json!({"lightning": {
            "Color": [255., 255., 255.], "SunlightFadeFactor": [0.1], "SkyDomeDarkenFactor": [0.4], "BrightnessMin": [1.],
            "FadeTime": [0.2], "TimeBetweenFlashesMinMax": [3., 5.], "TimeBetweenSubFlashesMinMax": [0.01, 0.5],
            "NumSubFlashesMinMax": [2., 5.], "SoundCrack": ["thunder"], "SoundSubCrack": ["rumble"]}}))
        .unwrap()
    }
    const OWN: Lit = Lit { sun: [0.25, 0.33, 0.41], ambients: [[0.4; 3]; 4] };

    #[test]
    fn a_map_without_lightning_has_none() {
        assert!(Lightning::new(&json!({"precipitation": {"Type": ["Streaks"]}})).is_none());
        assert!(Lightning::new(&Value::Null).is_none());
    }

    #[test]
    fn flashes_come_in_short_bursts_and_the_map_keeps_its_own_light_between() {
        let mut storm = storm();
        let (mut lit, mut cracks, mut subs, mut quiet) = (0, 0, 0, 0.0f64);
        let mut longest = 0.0f64;
        for frame in 0..60 * 120 {
            let thunder = storm.update(1. / 60.);
            cracks += usize::from(thunder.crack);
            subs += usize::from(thunder.sub);
            if let Some(light) = storm.light(&OWN) {
                lit += 1;
                quiet = 0.;
                assert!(light.sun.iter().chain(light.ambients.iter().flatten()).all(|v| (0. ..=1.).contains(v)), "{light:?}");
            } else {
                quiet += 1. / 60.;
                longest = longest.max(quiet);
                assert_eq!(storm.dome_dark(), 0.4, "frame {frame}: before the first burst too");
            }
        }
        // Two minutes: a burst about every five seconds, lit well under a fifth of the time.
        assert!((20..=40).contains(&cracks), "{cracks}");
        assert!(subs >= cracks, "{subs} after {cracks}");
        assert!(lit > 300 && lit < 60 * 120 / 4, "{lit}");
        assert!(longest > 2.5 && longest <= 5.1, "{longest}");
    }

    #[test]
    fn a_flash_brightens_the_dome_and_fades_back() {
        let mut storm = storm();
        while !storm.update(1. / 60.).crack {}
        assert!(storm.dome_dark() < 0.05, "{}", storm.dome_dark());
        // Half way through, the flash is well above the map's own sun.
        storm.since = 0.1;
        storm.flash = Some(0.5);
        let light = storm.light(&OWN).unwrap();
        assert!(light.sun[0] > OWN.sun[0] * 2., "{light:?}");
        assert!(light.ambients[1][2] > OWN.ambients[1][2], "{light:?}");
    }

    #[test]
    fn a_burst_opens_with_both_sounds_and_its_last_flash_is_silent() {
        let mut storm = storm();
        // Three flashes to every burst.
        storm.settings.count = [3., 2.];
        let heard: Vec<_> = (0..60 * 30).map(|_| storm.update(1. / 60.)).filter(|t| *t != Thunder::default()).collect();
        let (both, sub) = (Thunder { crack: true, sub: true }, Thunder { crack: false, sub: true });
        assert!(heard.len() >= 8, "{heard:?}");
        assert!(heard.as_chunks::<2>().0.iter().all(|burst| *burst == [both, sub]), "{heard:?}");
        // A burst of one flash only cracks.
        storm.settings.count = [1., 0.];
        while storm.left > 0 {
            storm.update(1.);
        }
        assert_eq!(storm.update(10.), Thunder { crack: true, sub: false });
    }

    #[test]
    fn a_stall_starts_one_flash_and_catches_nothing_up() {
        let mut storm = storm();
        assert!(storm.update(60.).crack);
        assert!(storm.light(&OWN).is_some());
        // Its burst goes on at its own pace.
        assert_eq!(storm.update(0.001), Thunder::default());
    }

    #[test]
    fn without_flashes_the_light_never_changes_and_the_thunder_stays() {
        let (mut shown, mut still) = (storm(), storm());
        still.still = true;
        // The first view supplies a clock but no elapsed time.
        assert_eq!(still.update(0.), Thunder::default());
        assert_eq!(still.dome_dark(), 0.4);
        assert_eq!(still.light(&OWN), None);
        for _ in 0..60 * 30 {
            assert_eq!(still.update(1. / 60.), shown.update(1. / 60.));
            assert_eq!(still.light(&OWN), None);
            assert_eq!(still.dome_dark(), 0.4);
        }
    }

    #[test]
    fn a_stopped_battle_holds_the_light() {
        let mut storm = storm();
        while !storm.update(1. / 60.).crack {}
        let held = storm.light(&OWN);
        for _ in 0..10 {
            assert_eq!(storm.update(0.), Thunder::default());
            assert_eq!(storm.light(&OWN), held);
        }
    }
}
