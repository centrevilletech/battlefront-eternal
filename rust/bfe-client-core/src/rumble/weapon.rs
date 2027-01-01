//! Battlefront II weapon ODF feedback. Resolve names, hashes and charge tiers
//! once at admission. The presentation loop only samples numeric envelopes.
use super::events::{pulse_for_cue, BattleCue, WeaponRumble};
use super::{Motors, MAX_PULSE_SECS};
use bfe_content::{zero_hash, GameFamily, Value};

#[derive(Clone)]
pub(super) struct Weapon {
    class: WeaponRumble,
    levels: Vec<Level>,
}

#[derive(Clone, Copy, Default)]
struct Level {
    recoil: [Override; 2],
    charge: [Ramp; 2],
    hold: Option<f32>,
}

#[derive(Clone, Copy, Default)]
struct Override {
    strength: Option<u16>,
    delay: f32,
    length: Option<f32>,
    decay: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Recoil {
    pub(super) weapon: usize,
    heavy: Motor,
    light: Motor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Motor {
    strength: u16,
    delay: f32,
    length: f32,
    decay: f32,
}

#[derive(Clone, Copy, Default)]
struct Ramp {
    delay: f32,
    rate: Option<f32>,
    maximum: Option<f32>,
}

// The 2005 importer keeps every property, using eight hex digits for keys
// outside its name table. A flattened key may belong only to a later
// NextCharge tier. Prefer the ordered base properties in that case.
fn field(record: &Value, name: &str) -> Option<f32> {
    let hash = zero_hash::fnv1a_hex(name);
    let mut value = record
        .swbf2_field(name)
        .or_else(|| record.swbf2_field(&hash));
    if let Some(pairs) = record.get("properties").and_then(Value::as_array) {
        let mut base = true;
        let mut earlier = None;
        for pair in pairs {
            let Some([key, v]) = pair.as_array() else {
                continue;
            };
            let Some(key) = key.as_str() else { continue };
            if key.eq_ignore_ascii_case("NextCharge") {
                base = false;
            } else if key.eq_ignore_ascii_case(name) || key.eq_ignore_ascii_case(&hash) {
                if base {
                    earlier = Some(v);
                }
                value = earlier;
            }
        }
    }
    let v = value?;
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse::<f64>().ok())?;
    (n.is_finite() && n >= 0.).then_some(n.min(f64::from(f32::MAX)) as f32)
}

impl Weapon {
    pub(super) fn fallback(class: WeaponRumble) -> Self {
        Self {
            class,
            levels: Vec::new(),
        }
    }

    pub(super) fn load(family: GameFamily, record: &Value, class: WeaponRumble) -> Self {
        let mut weapon = Self::fallback(class);
        if family == GameFamily::Swbf2 {
            let tiers = record
                .get("charges")
                .and_then(Value::as_array)
                .unwrap_or_default();
            let mut base = Level::default();
            base.apply(record);
            weapon.levels.reserve_exact(1 + tiers.len());
            weapon.levels.push(base);
            // Like WeaponClass, overlay each tier on the base, not its neighbour.
            for row in tiers {
                let mut level = base;
                level.apply(row);
                weapon.levels.push(level);
            }
        }
        weapon
    }

    fn level(&self, index: usize) -> Option<&Level> {
        self.levels.get(index).or_else(|| self.levels.first())
    }

    pub(super) fn fire(&self, index: usize, weapon: usize) -> BattleCue {
        self.fire_for(index, self.class, weapon)
    }

    // Space uses the cockpit's primary/secondary classification even if
    // this weapon also occurs in the ordinary soldier or vehicle registry.
    pub(super) fn fire_for(&self, index: usize, class: WeaponRumble, weapon: usize) -> BattleCue {
        let fallback = BattleCue::Fire(class);
        let Some(level) = self.level(index) else {
            return fallback;
        };
        // Keep the firing weapon even for class defaults so switching away
        // can stop its pulse without affecting the other trigger or a hit.
        let (motors, length) = pulse_for_cue(fallback).unwrap_or_default();
        let resolve = |settings: Override, strength| Motor {
            strength: settings.strength.unwrap_or(strength),
            delay: settings.delay,
            length: settings.length.unwrap_or(length),
            decay: settings.decay,
        };
        BattleCue::Recoil(Recoil {
            weapon,
            heavy: resolve(level.recoil[0], motors.strong),
            light: resolve(level.recoil[1], motors.weak),
        })
    }
}

fn magnitude(strength: f32) -> u16 {
    (strength.clamp(0., 1.) * f32::from(u16::MAX)).round() as u16
}

impl Level {
    fn apply(&mut self, record: &Value) {
        for (i, suffix) in ["Heavy", "Light"].into_iter().enumerate() {
            let get = |key: &str| field(record, &format!("{key}{suffix}"));
            let motor = &mut self.recoil[i];
            motor.strength = get("RecoilStrength").map(magnitude).or(motor.strength);
            motor.length = get("RecoilLength").or(motor.length);
            motor.delay = get("RecoilDelay").unwrap_or(motor.delay);
            motor.decay = get("RecoilDecay").unwrap_or(motor.decay);
            let ramp = &mut self.charge[i];
            ramp.rate = get("ChargeRate").or(ramp.rate);
            ramp.maximum = get("MaxChargeStrength").or(ramp.maximum);
            ramp.delay = get("ChargeDelay").unwrap_or(ramp.delay);
        }
        self.hold = field(record, "TimeAtMaxCharge").or(self.hold);
    }

    fn charging(self, elapsed: f32, limit: f32) -> Motors {
        let [heavy, light] = self.charge;
        Motors {
            strong: heavy.sample(elapsed, limit, self.hold),
            weak: light.sample(elapsed, limit, self.hold),
        }
    }
}

impl Motor {
    fn end(self) -> f32 {
        if self.strength == 0 || self.length == 0. || self.delay >= MAX_PULSE_SECS {
            0.
        } else {
            // Keep a nonzero pulse across gilrs's 50 ms update, like the
            // class cues. The watchdog still includes the authored delay.
            (self.delay + self.length.max(0.065)).min(MAX_PULSE_SECS)
        }
    }

    fn sample(self, elapsed: f32) -> u16 {
        let end = self.end();
        if elapsed < self.delay || elapsed >= end {
            return 0;
        }
        // Eternal interprets decay as the final seconds of the pulse.
        let left = end - elapsed;
        let fade = self.decay.min(end - self.delay);
        if fade > 0. && left < fade {
            (f32::from(self.strength) * (left / fade)).round() as u16
        } else {
            self.strength
        }
    }
}

impl Recoil {
    pub(super) fn duration(self) -> f32 {
        self.heavy.end().max(self.light.end())
    }

    pub(super) fn sample(self, elapsed: f32) -> Motors {
        Motors {
            strong: self.heavy.sample(elapsed),
            weak: self.light.sample(elapsed),
        }
    }
}

impl Ramp {
    fn sample(self, elapsed: f32, limit: f32, hold: Option<f32>) -> u16 {
        let t = elapsed - self.delay;
        if t <= 0. || (self.rate.is_none() && self.maximum.is_none()) {
            return 0;
        }
        let maximum = self.maximum.unwrap_or(1.).min(1.);
        // Without an explicit rate, reach the authored maximum at full charge.
        let rate = self
            .rate
            .unwrap_or_else(|| maximum / (limit - self.delay).max(f32::EPSILON));
        if rate <= 0. || maximum <= 0. || hold.is_some_and(|s| t >= maximum / rate + s) {
            return 0;
        }
        magnitude((t * rate).min(maximum))
    }
}

/// The simulation clamps held time at MaxPressedTime. Only carry time
/// beyond that cap while the same selected weapon is still charging.
#[derive(Clone, Copy, Default)]
pub(super) struct Charge {
    pub(super) weapon: usize,
    definition: u32,
    elapsed: f32,
}

impl Charge {
    pub(super) fn observe(
        channels: &mut [Self; 2],
        weapons: &[Weapon],
        gun_ids: &[usize],
        selected: [f64; 2],
        states: impl Iterator<Item = bfe_sim::gen::Weapon>,
        channel_of: impl Fn(u32) -> Option<usize>,
        dt: f32,
    ) -> Motors {
        let previous = std::mem::take(channels);
        let mut counts = [0; 2];
        let mut motors = Motors::ZERO;
        for state in states {
            let def = state.def.0;
            let Some(channel) = channel_of(def).filter(|&c| c < 2) else {
                continue;
            };
            let ordinal = counts[channel];
            counts[channel] += 1;
            if selected[channel] != ordinal as f64 {
                continue;
            }
            let Some(&id) = def.checked_sub(1).and_then(|i| gun_ids.get(i as usize)) else {
                continue;
            };
            channels[channel].weapon = id;
            if !state.charging {
                continue;
            }
            let Some(level) = weapons.get(id).and_then(|w| w.level(state.level as usize)) else {
                continue;
            };
            let (held, limit) = (state.held as f32, state.limit as f32);
            if !held.is_finite() || !limit.is_finite() || held <= 0. || limit <= 0. {
                continue;
            }
            let old = previous[channel];
            let elapsed = if held >= limit && old.definition == def && old.elapsed >= limit {
                old.elapsed + dt
            } else {
                held
            };
            channels[channel] = Self {
                weapon: id,
                definition: def,
                elapsed,
            };
            motors = motors.max(level.charging(elapsed, limit));
        }
        motors
    }
}
