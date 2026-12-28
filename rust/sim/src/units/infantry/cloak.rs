//! Battlefront II (2005) soldier stealth field (`base = "invisibility"`), e.g.
//! the Bothan Spy's `all_weap_inf_invisibility`.
//!
//! Reads the weapon's authored ODF parameters once at class admission, drives
//! per-life toggle/fade/energy/decloak state at 60 Hz, synchronizes `Unit.targetable`
//! for AI perception while keeping the body strikeable, and exposes quantized
//! cloak state for wire replication (record kind `CLOAK`).

use crate::combat::powers::LifeKey;
use crate::gen::{Air, Member, Unit, UnitBody};
use crate::movement::soldier::swbf2::{State, Tuning};
use crate::store::Ref;
use crate::world::owner::World;
use bfe_content::Value;
use jsrt::conv::{js_max, js_min};

/// Default fade-in and fade-out rate (invisibility fraction per second).
const DEFAULT_INC_RATE: f64 = 2.0;
const DEFAULT_DEC_RATE: f64 = 2.0;
/// Default damage-reveal suppression window (seconds).
const DEFAULT_PERSIST_TIME: f64 = 0.5;
/// Default invisibility threshold above which opponents/AI cannot detect the unit.
const DEFAULT_TRIGGER: f64 = 0.5;

/// Validated stealth field definition read once from a 2005 soldier class's
/// `base = "invisibility"` weapon record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CloakDef {
    /// Weapon index in the soldier's arsenal.
    pub arsenal_index: usize,
    /// Minimum invisibility while cloaked and moving at `speed_for_min` (`0..=1`).
    pub invisibility_min: f64,
    /// Maximum invisibility while cloaked and moving at `speed_for_max` (`0..=1`).
    pub invisibility_max: f64,
    /// Rate per second at which invisibility rises toward target (> 0).
    pub inc_rate: f64,
    /// Rate per second at which invisibility falls toward target (> 0).
    pub dec_rate: f64,
    /// Seconds of visibility suppression after taking damage while cloaked.
    pub persist_time: f64,
    /// Invisibility level at or above which the soldier is hidden from opponents/AI.
    pub trigger_threshold: f64,
    /// Speed (m/s) corresponding to `invisibility_min`.
    pub speed_for_min: f64,
    /// Speed (m/s) corresponding to `invisibility_max`.
    pub speed_for_max: f64,
    /// Time from toggling the device to the first change in opacity.
    initial_delay: f64,
    /// One-time stamina debit paid on activation (`InitialEnergyDrain`).
    pub initial_energy_drain: f64,
    /// Continuous stamina debit per second while active (`EnergyDrainRate` / `EnergyDrain`).
    pub energy_drain_rate: f64,
    /// Minimum stamina required to activate (`EnergyOverheat`).
    pub energy_overheat: f64,
    /// How much invisibility a flicker drops (`FlickerAmplitude`, `0..=1`).
    pub flicker_amplitude: f64,
    /// Shortest time between flickers (`FlickerTimeMin`, seconds).
    pub flicker_time_min: f64,
    /// Longest time between flickers (`FlickerTimeMax`, seconds).
    pub flicker_time_max: f64,
}

fn read_number(record: &Value, key: &str) -> Option<f64> {
    let field = record.swbf2_field(key).or_else(|| {
        record.get("properties")?.as_array()?.iter().rev()
            .find(|pair| pair.at(0).and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case(key)))?
            .at(1)
    });
    let n = bfe_content::odf::number_of(field, f64::NAN);
    n.is_finite().then_some(n)
}

fn clamp01(v: f64) -> f64 {
    js_min(1.0, js_max(0.0, v))
}

fn nonneg(v: Option<f64>, default: f64) -> f64 {
    v.filter(|n| *n >= 0.0).unwrap_or(default)
}

fn positive(v: Option<f64>, default: f64) -> f64 {
    v.filter(|n| *n > 0.0).unwrap_or(default)
}

impl CloakDef {
    /// Extract a stealth field definition from a soldier class record's weapons list.
    pub(crate) fn from_class(record: &Value) -> Option<Self> {
        let weapons = record.get("weapons").and_then(Value::as_array)?;
        for (arsenal_index, w) in weapons.iter().enumerate() {
            let base = w.get("base").and_then(Value::as_str).unwrap_or("");
            if !base.eq_ignore_ascii_case("invisibility") {
                continue;
            }
            return Some(Self::from_weapon(arsenal_index, w));
        }
        None
    }

    pub(crate) fn from_weapon(arsenal_index: usize, w: &Value) -> Self {
        let invisibility_max = read_number(w, "InvisibilityMax")
            .map(clamp01)
            .unwrap_or(1.0);
        let invisibility_min = read_number(w, "InvisibilityMin")
            .map(clamp01)
            .unwrap_or(invisibility_max);
        let inc_rate = positive(read_number(w, "InvisibilityIncRate"), DEFAULT_INC_RATE);
        let dec_rate = positive(read_number(w, "InvisibilityDecRate"), DEFAULT_DEC_RATE);
        let persist_time = nonneg(read_number(w, "InvisibilityPersistTime"), DEFAULT_PERSIST_TIME);
        let trigger_raw = read_number(w, "InvisibilityTrigger")
            .map(clamp01)
            .unwrap_or_else(|| js_min(DEFAULT_TRIGGER, invisibility_max));
        // Keep the trigger reachable whenever invisibility_max is positive.
        let trigger_threshold = if invisibility_max > 0.0 {
            js_min(trigger_raw, invisibility_max)
        } else {
            trigger_raw
        };
        let speed_for_min = nonneg(read_number(w, "SpeedForInvisibilityMin"), 0.0);
        let speed_for_max = nonneg(read_number(w, "SpeedForInvisibilityMax"), 0.0);

        let init_raw = read_number(w, "InitialEnergyDrain").filter(|n| *n >= 0.0);
        let drain_raw = read_number(w, "EnergyDrain").filter(|n| *n >= 0.0);
        let rate_raw = read_number(w, "EnergyDrainRate").filter(|n| *n >= 0.0);

        // Support all 2005 ODF authoring shapes for cloak stamina drain:
        // - `InitialEnergyDrain` + `EnergyDrain` (or `EnergyDrainRate`)
        // - `EnergyDrain` + `EnergyDrainRate`
        // - `EnergyDrain` alone (continuous drain/s)
        // With only an activation cost there is no ongoing debit.
        let (initial_energy_drain, energy_drain_rate) = match (init_raw, drain_raw, rate_raw) {
            (Some(init), _, Some(rate)) => (init, rate),
            (Some(init), Some(drain), None) => (init, drain),
            (Some(init), None, None) => (init, 0.0),
            (None, Some(drain), Some(rate)) => (drain, rate),
            (None, None, Some(rate)) => (0.0, rate),
            (None, Some(drain), None) => (0.0, drain),
            (None, None, None) => (0.0, 0.0),
        };
        let energy_overheat = nonneg(read_number(w, "EnergyOverheat"), 0.0);
        let flicker_amplitude = read_number(w, "FlickerAmplitude").map(clamp01).unwrap_or(0.0);
        let flicker_time_min = nonneg(read_number(w, "FlickerTimeMin"), 10.0);
        let flicker_time_max = nonneg(read_number(w, "FlickerTimeMax"), 10.0);

        Self {
            arsenal_index,
            invisibility_min,
            invisibility_max,
            inc_rate,
            dec_rate,
            persist_time,
            trigger_threshold,
            speed_for_min,
            speed_for_max,
            initial_delay: nonneg(read_number(w, "InitialSalvoDelay"), 0.0),
            initial_energy_drain,
            energy_drain_rate,
            energy_overheat,
            flicker_amplitude,
            flicker_time_min,
            flicker_time_max,
        }
    }

    /// Target invisibility for speed `speed` (m/s): full at or below
    /// `speed_for_max`, the minimum at or above `speed_for_min`, and between
    /// them the share of squared speed, itself squared.
    pub(crate) fn target_for_speed(&self, speed: f64) -> f64 {
        let span = self.speed_for_min * self.speed_for_min - self.speed_for_max * self.speed_for_max;
        if span <= 1e-6 {
            return self.invisibility_max;
        }
        let t = clamp01((self.speed_for_min * self.speed_for_min - speed * speed) / span);
        clamp01(self.invisibility_min + (self.invisibility_max - self.invisibility_min) * t * t)
    }
}

/// Looked up once when preparing the client's class table. The authority
/// alone charges the one-time activation cost.
pub fn cloak_drain(record: &Value) -> Option<f64> {
    CloakDef::from_class(record).map(|def| def.energy_drain_rate)
}

/// Both prediction and the authority step movement before applying the
/// active device. Keep sprint and roll costs, but suppress ordinary recovery.
pub(crate) fn drain_energy(state: &mut State, before: f64, rate: f64, dt: f64, tuning: &Tuning) -> bool {
    if before.is_finite() && before < state.energy {
        state.energy = before;
    }
    state.charge(rate * dt, tuning) && !state.exhausted && state.energy > 0.
}

/// Per-life stealth field runtime state (`Copy`, zero heap allocations).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CloakState {
    /// Stealth field switch is currently ON.
    pub active: bool,
    /// Current invisibility level in `0.0..=1.0` (`0.0` visible, `1.0` fully invisible).
    pub level: f64,
    /// True when `level >= trigger_threshold` (hidden from AI, lock-on, enemy radar/glyphs).
    pub stealthed: bool,
    /// Remaining damage-reveal suppression timer (seconds).
    pub reveal_left: f64,
    /// Remaining time to the next flicker (seconds), while active.
    pub flicker_left: f64,
    /// Per-life draw state for flicker intervals (0 until the pass seeds it).
    pub flicker_seed: u32,
    /// Latched trigger press edge for the stealth weapon on this tick.
    pub toggle_requested: bool,
    /// Latched decloak request from firing/throwing/attacking/casting on this tick.
    pub break_requested: bool,
    /// Last observed combat health to detect taking damage from any source.
    pub last_health: f64,
    /// True while cloak is holding `Unit.targetable = Some(false)`.
    pub hid_targetable: bool,
}

/// Quantized wire representation of a soldier's cloak state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WireCloak {
    /// Quantized invisibility level (`0..=255`).
    pub level: u8,
    /// Bit 0: `stealthed`, bit 1: `active`.
    pub flags: u8,
}

impl WireCloak {
    pub const FLAG_STEALTHED: u8 = 1;
    pub const FLAG_ACTIVE: u8 = 2;

    pub fn from_state(state: &CloakState) -> Option<Self> {
        let level = jsrt::js_round(clamp01(state.level) * 255.0) as u8;
        let flags = (u8::from(state.stealthed) * Self::FLAG_STEALTHED)
            | (u8::from(state.active) * Self::FLAG_ACTIVE);
        (level > 0 || flags != 0).then_some(Self { level, flags })
    }
}

impl CloakState {
    pub fn new() -> Self {
        Self {
            last_health: f64::NAN,
            ..Self::default()
        }
    }

    /// Immediately break cloak (e.g. firing a weapon or casting a power).
    pub fn break_now(&mut self) {
        self.active = false;
        self.level = 0.0;
        self.stealthed = false;
        self.reveal_left = 0.0;
        self.flicker_left = 0.0;
        self.toggle_requested = false;
        self.break_requested = false;
    }

    /// The next flicker interval: the authored minimum, plus a drawn share
    /// of the authored span when the maximum is the longer.
    fn draw_flicker(&mut self, def: &CloakDef) -> f64 {
        if def.flicker_time_max <= def.flicker_time_min {
            return def.flicker_time_min;
        }
        if self.flicker_seed == 0 {
            self.flicker_seed = 0x2545_f491;
        }
        self.flicker_seed = self.flicker_seed.wrapping_mul(0x0019_660d).wrapping_add(0x3c6e_f35f);
        let share = f64::from((self.flicker_seed >> 9) & 0x7f_ffff) / 8_388_608.0;
        def.flicker_time_min + (def.flicker_time_max - def.flicker_time_min) * share
    }

    /// Advance one fixed tick (`dt` seconds). Returns `true` if `energy_state`
    /// was modified by cloak (requiring a mirror update).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn step(
        &mut self,
        def: &CloakDef,
        dt: f64,
        speed: f64,
        can_cloak: bool,
        health: f64,
        weapon_overheated: bool,
        energy_before: f64,
        energy_state: &mut State,
        tuning: &Tuning,
    ) -> bool {
        let toggle = std::mem::take(&mut self.toggle_requested);
        let broke = std::mem::take(&mut self.break_requested);

        if !can_cloak {
            self.active = false;
            self.level = 0.0;
            self.stealthed = false;
            self.reveal_left = 0.0;
            self.flicker_left = 0.0;
            self.last_health = f64::NAN;
            return false;
        }

        // Detect taking damage from any source (shots, blasts, melee, fire, powers).
        if (self.active || self.level > 0.0) && self.last_health.is_finite() && health.is_finite()
            && health < self.last_health - 1e-6
        {
            self.level = 0.0;
            self.stealthed = false;
            self.reveal_left = js_max(def.persist_time, dt);
        }
        self.last_health = health;

        if broke {
            self.active = false;
            self.level = 0.0;
            self.stealthed = false;
            self.reveal_left = 0.0;
            return false;
        }

        let mut energy_changed = false;

        if toggle {
            if self.active {
                self.active = false;
            } else {
                let threshold = js_max(0.0, def.energy_overheat);
                let can_activate = !weapon_overheated
                    && !energy_state.exhausted
                    && energy_state.energy > def.initial_energy_drain
                    && energy_state.energy >= threshold;
                if can_activate {
                    if def.initial_energy_drain > 0.0 {
                        energy_state.charge(def.initial_energy_drain, tuning);
                        energy_changed = true;
                    }
                    self.active = true;
                    self.reveal_left = def.initial_delay;
                    self.flicker_left = self.draw_flicker(def);
                }
            }
        }

        if self.active {
            let previous = energy_state.energy;
            self.active = drain_energy(energy_state, energy_before, def.energy_drain_rate, dt, tuning);
            energy_changed |= previous != energy_state.energy;
        }

        let visible = self.reveal_left > 1e-9;
        self.reveal_left = js_max(0.0, self.reveal_left - dt);
        let target = if !self.active || visible {
            0.0
        } else {
            def.target_for_speed(speed)
        };

        if self.level < target {
            self.level = js_min(target, self.level + def.inc_rate * dt);
        } else if self.level > target {
            self.level = js_max(target, self.level - def.dec_rate * dt);
        }

        // The field flickers: on its drawn interval it drops by the authored
        // amplitude and ramps back at the rise rate, without switching off.
        if self.active && def.flicker_amplitude > 0.0 {
            self.flicker_left -= dt;
            if self.flicker_left <= 0.0 {
                self.level = js_max(0.0, self.level - def.flicker_amplitude);
                self.flicker_left = self.draw_flicker(def);
            }
        }

        self.stealthed = self.level > 0.0 && self.level >= def.trigger_threshold;
        energy_changed
    }
}

fn sync_targetable(cloak: &mut CloakState, unit: &mut Unit) {
    let on_foot_alive = unit.alive && !unit.dead && !unit.removed && unit.seat.is_none();
    if cloak.stealthed && on_foot_alive {
        if unit.targetable != Some(false) {
            unit.targetable = Some(false);
            cloak.hid_targetable = true;
        }
    } else if cloak.hid_targetable {
        if on_foot_alive {
            unit.targetable = Some(true);
        }
        cloak.hid_targetable = false;
    }
}

/// Immediately decloak a living soldier (called when casting an offhand power).
pub(crate) fn break_life_in(w: &mut World, r: Ref<Unit>, key: LifeKey) {
    let Some(infantry) = w.units.infantry.as_mut() else {
        return;
    };
    let Some(life) = infantry
        .lives
        .get_mut(r.slot as usize)
        .and_then(Option::as_mut)
        .filter(|l| l.slab == key.generation && l.generation == key.life)
    else {
        return;
    };
    if !life.cloak.active && life.cloak.level == 0.0 && !life.cloak.hid_targetable {
        return;
    }
    life.cloak.break_now();
    if let Some(unit) = w.sim.store.unit.get_mut(r) {
        sync_targetable(&mut life.cloak, unit);
    }
}

/// Whether the soldier life at `(slot, generation)` is currently stealthed
/// (hidden from opponents, bots, target lock, and missile lock).
pub(crate) fn is_stealthed_in(w: &World, slot: u32, generation: f64) -> bool {
    w.units
        .infantry
        .as_ref()
        .and_then(|i| i.lives.get(slot as usize))
        .and_then(Option::as_ref)
        .is_some_and(|l| l.generation == generation && l.cloak.stealthed)
}

/// Quantized cloak state for wire publication of `(slot, generation)`.
pub(crate) fn wire_state_in(units: &crate::units::owner::Units, slot: u32, generation: f64) -> Option<WireCloak> {
    let life = units
        .infantry
        .as_ref()?
        .lives
        .get(slot as usize)?
        .as_ref()
        .filter(|l| l.generation == generation)?;
    WireCloak::from_state(&life.cloak)
}

/// Advance cloak state for every soldier life whose class carries a stealth
/// field, once per fixed tick after soldier combat and before target lock.
pub(crate) fn pass(w: &mut World, dt: f64) {
    let Some(infantry) = &mut w.units.infantry else { return };
    let dt = if dt.is_finite() && dt > 0.0 { dt } else { 1.0 / 60.0 };
    for &member in &w.sim.store.units.list {
        let Member::Unit(r) = member else { continue };
        let Some(Some(life)) = infantry.lives.get_mut(r.slot as usize) else { continue };
        let Some(class) = infantry.classes.get(life.class) else { continue };
        let Some(def) = &class.cloak else { continue };
        let Some(unit) = w.sim.store.unit.get_mut(r) else { continue };
        let key = LifeKey::of(r, unit);
        if life.slab != key.generation || life.generation != key.life {
            continue;
        }
        let UnitBody::Soldier(s) = &unit.soldier else { continue };
        let can_cloak = unit.alive && !unit.dead && !unit.combat.dead && !unit.removed
            && unit.seat.is_none() && unit.remotes_active != Some(true)
            && s.air != Some(Air::Thrown) && life.movement.tumble.is_none()
            && w.combat.power_effects.held(key).is_none();
        let speed = v8math::sqrt(
            s.velocity[0] * s.velocity[0] + s.velocity[1] * s.velocity[1] + s.velocity[2] * s.velocity[2],
        );
        if life.cloak.flicker_seed == 0 {
            life.cloak.flicker_seed = 0x2545_f491
                ^ r.slot.wrapping_mul(0x9e37_79b9)
                ^ (key.life as u32).wrapping_mul(0x85eb_ca6b);
            if life.cloak.flicker_seed == 0 {
                life.cloak.flicker_seed = 0x2545_f491;
            }
        }
        let overheated = unit.combat.weapons.get(def.arsenal_index).is_some_and(|wp| wp.overheated);
        if life.cloak.step(
            def, dt, speed, can_cloak, unit.combat.health, overheated, life.energy_before,
            &mut life.movement, &class.tuning.with_endurance(life.endurance),
        ) {
            w.movement.swbf2.store(r.slot, key.life, class.name, life.movement);
        }
        sync_targetable(&mut life.cloak, unit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movement::soldier::swbf2::ControlSpeed;
    use bfe_content::json;

    fn test_tuning() -> Tuning {
        let row = ControlSpeed {
            forward: 1.0,
            strafe: 1.0,
            turn: 1.0,
        };
        Tuning {
            stand: row,
            crouch: row,
            sprint: ControlSpeed {
                forward: 1.5,
                strafe: 1.0,
                turn: 1.0,
            },
            jump: row,
            jet: row,
            jetpack: None,
            roll: row,
            tumble: row,
            sprint_accelerate_time: 0.25,
            energy_capacity: 100.0,
            energy_floor: -20.0,
            energy_restore: 10.0,
            energy_restore_idle: 15.0,
            energy_drain_sprint: 20.0,
            energy_min_sprint: 20.0,
            energy_cost_jump: 10.0,
            energy_cost_jump_sprint: None,
            energy_cost_roll: 20.0,
            jump_height: 1.2,
            jump_forward_speed_factor: 1.0,
            jump_strafe_speed_factor: 1.0,
            roll_speed_factor: 1.6,
            roll_frames: 24,
            recover_from_tumble: false,
            getup_front_seconds: 1.0,
            getup_back_seconds: 1.0,
        }
    }

    fn bothan_class() -> Value {
        json::parse(
            r#"{
                "class": "all_inf_officer",
                "base": "soldier",
                "weapons": [
                    {"class": "all_weap_inf_incinerator", "base": "cannon", "channel": 0},
                    {
                        "class": "all_weap_inf_invisibility",
                        "base": "invisibility",
                        "channel": 0,
                        "TriggerSingle": "1",
                        "InitialSalvoDelay": "0.3",
                        "HeatPerShot": "0.0",
                        "HeatRecoverRate": "1.0",
                        "HeatThreshold": "0.01",
                        "InitialEnergyDrain": "10.0",
                        "EnergyDrain": "12.0",
                        "EnergyOverheat": "15.0",
                        "InvisibilityMin": "0.4",
                        "InvisibilityMax": "1.0",
                        "InvisibilityIncRate": "2.0",
                        "InvisibilityDecRate": "4.0",
                        "InvisibilityPersistTime": "0.5",
                        "InvisibilityTrigger": "0.6",
                        "SpeedForInvisibilityMin": "8.0",
                        "SpeedForInvisibilityMax": "2.0"
                    },
                    {"class": "all_weap_inf_timebomb", "base": "dispenser", "channel": 1}
                ]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn parses_bothan_stealth_weapon_from_class_loadout() {
        let def = CloakDef::from_class(&bothan_class()).expect("bothan stealth def");
        assert_eq!(def.arsenal_index, 1);
        assert_eq!(def.initial_energy_drain, 10.0);
        assert_eq!(def.energy_drain_rate, 12.0);
        assert_eq!(def.energy_overheat, 15.0);
        assert_eq!(def.invisibility_min, 0.4);
        assert_eq!(def.invisibility_max, 1.0);
        assert_eq!(def.inc_rate, 2.0);
        assert_eq!(def.dec_rate, 4.0);
        assert_eq!(def.persist_time, 0.5);
        assert_eq!(def.trigger_threshold, 0.6);
        assert_eq!(def.speed_for_min, 8.0);
        assert_eq!(def.speed_for_max, 2.0);
        // Speed modulation: full invisibility at <= 2 m/s, down to 0.4 at
        // >= 8 m/s, the squared-speed share itself squared between them.
        assert_eq!(def.target_for_speed(0.0), 1.0);
        assert_eq!(def.target_for_speed(2.0), 1.0);
        let t = (64.0 - 25.0) / (64.0 - 4.0);
        assert!((def.target_for_speed(5.0) - (0.4 + 0.6 * t * t)).abs() < 1e-9);
        assert_eq!(def.target_for_speed(8.0), 0.4);
        assert_eq!(def.target_for_speed(12.0), 0.4);
    }

    fn stock_bothan_class() -> Value {
        // The stock `all_weap_inf_invisibility` record as admission flattens
        // it, `InvisibilityTrigger` the authored mode word included.
        json::parse(
            r#"{
                "class": "all_inf_officer",
                "base": "soldier",
                "weapons": [
                    {"class": "all_weap_inf_incinerator", "base": "cannon", "channel": 0},
                    {
                        "class": "all_weap_inf_invisibility",
                        "base": "invisibility",
                        "channel": 0,
                        "TriggerSingle": "1",
                        "InitialSalvoDelay": "0.3",
                        "ReloadTime": "0.0",
                        "HeatPerShot": "5.0",
                        "HeatRecoverRate": "1.0",
                        "HeatThreshold": "0.01",
                        "InitialEnergyDrain": "40.0",
                        "EnergyDrain": "18.0",
                        "InvisibilityTrigger": "Toggle",
                        "InvisibilityPersistTime": "1.0",
                        "InvisibilityMax": "1.0",
                        "InvisibilityMin": "0.3",
                        "SpeedForInvisibilityMax": "6.5",
                        "SpeedForInvisibilityMin": "9.5",
                        "InvisibilityIncRate": "0.6",
                        "InvisibilityDecRate": "0.9",
                        "FlickerAmplitude": "0.6",
                        "FlickerTimeMin": "5.0",
                        "FlickerTimeMax": "10.0"
                    }
                ]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn parses_the_stock_bothan_field_with_its_flicker() {
        let def = CloakDef::from_class(&stock_bothan_class()).expect("stock stealth def");
        assert_eq!(def.arsenal_index, 1);
        assert_eq!(def.initial_energy_drain, 40.0);
        assert_eq!(def.energy_drain_rate, 18.0);
        assert_eq!(def.energy_overheat, 0.0);
        assert_eq!(def.invisibility_min, 0.3);
        assert_eq!(def.invisibility_max, 1.0);
        assert_eq!(def.inc_rate, 0.6);
        assert_eq!(def.dec_rate, 0.9);
        assert_eq!(def.persist_time, 1.0);
        assert_eq!(def.speed_for_min, 9.5);
        assert_eq!(def.speed_for_max, 6.5);
        assert_eq!(def.flicker_amplitude, 0.6);
        assert_eq!(def.flicker_time_min, 5.0);
        assert_eq!(def.flicker_time_max, 10.0);
        // The speed blend is the original's: squared speed between the two
        // authored speeds, the share itself squared.
        assert_eq!(def.target_for_speed(6.5), 1.0);
        assert_eq!(def.target_for_speed(9.5), 0.3);
        let t = (9.5 * 9.5 - 8.0 * 8.0) / (9.5 * 9.5 - 6.5 * 6.5);
        assert!((def.target_for_speed(8.0) - (0.3 + 0.7 * t * t)).abs() < 1e-9,
            "at 8 m/s: {}", def.target_for_speed(8.0));
    }

    #[test]
    fn an_active_field_flickers_down_and_ramps_back() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;
        cloak.toggle_requested = true;
        // Past the wind-up and the 0.6/s ramp: fully cloaked.
        for _ in 0..180 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        }
        assert!(cloak.active && cloak.stealthed && cloak.level >= 0.99, "level {}", cloak.level);
        // Within the authored 5 to 10 second window the field dips by its
        // amplitude (0.6), briefly unstealthing the spy, then ramps back.
        let mut dipped = false;
        let mut recovered = false;
        for _ in 0..660 {
            energy.energy = tuning.energy_capacity;
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
            if cloak.level <= 0.45 && !cloak.stealthed {
                dipped = true;
            }
            if dipped && cloak.stealthed && cloak.level >= def.trigger_threshold {
                recovered = true;
                break;
            }
        }
        assert!(dipped, "the field flickered within its window");
        assert!(recovered, "and ramped back into stealth");
        assert!(cloak.active, "a flicker never switches the field off");
    }

    #[test]
    fn a_cloak_with_only_an_activation_charge_has_no_continuous_drain() {
        let cls = json::parse(
            r#"{"weapons":[{"base":"invisibility","InitialEnergyDrain":"40"}]}"#,
        ).unwrap();
        let def = CloakDef::from_class(&cls).unwrap();
        assert_eq!((def.initial_energy_drain, def.energy_drain_rate), (40., 0.));
    }

    #[test]
    fn parses_minimal_stealth_weapon_with_sensible_defaults() {
        let cls = json::parse(
            r#"{"class":"spy","weapons":[{"class":"stealth","base":"invisibility","channel":1}]}"#,
        )
        .unwrap();
        let def = CloakDef::from_class(&cls).expect("minimal stealth def");
        assert_eq!(def.invisibility_max, 1.0);
        assert_eq!(def.invisibility_min, 1.0);
        assert_eq!(def.energy_drain_rate, 0.0);
        assert_eq!(def.initial_energy_drain, 0.0);
        assert_eq!(def.trigger_threshold, DEFAULT_TRIGGER);
        assert_eq!(def.target_for_speed(10.0), 1.0);
    }

    #[test]
    fn toggle_ramps_invisibility_drains_energy_and_decloaks_when_exhausted() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;

        // Pressing the trigger charges once. The field stays visible
        // during the device's authored 0.3 second wind-up.
        cloak.toggle_requested = true;
        let changed = cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        assert!(changed);
        assert!(cloak.active);
        assert!((energy.energy - (90.0 - 12.0 * dt)).abs() < 1e-9);
        assert_eq!(cloak.level, 0.);
        for _ in 1..18 {
            cloak.step(&def, dt, 0., true, 300., false, energy.energy, &mut energy, &tuning);
            assert_eq!(cloak.level, 0.);
        }
        // 0.35 s at 2.0 per second crosses the 0.60 threshold.
        for _ in 0..21 {
            let before = energy.energy;
            // Simulate ordinary movement recovery attempting to refill energy before cloak runs.
            energy.recover(tuning.energy_restore_idle * dt, &tuning);
            cloak.step(&def, dt, 0.0, true, 300.0, false, before, &mut energy, &tuning);
        }
        assert!(cloak.stealthed, "crossed trigger threshold");
        assert!(cloak.level >= def.trigger_threshold);
        assert!(energy.energy < 90.0, "ordinary recovery suppressed while cloaked");

        // Run until energy runs out: cloak must automatically turn off and fade back to visible.
        for _ in 0..600 {
            let before = energy.energy;
            if !cloak.active {
                energy.recover(tuning.energy_restore_idle * dt, &tuning);
            }
            cloak.step(&def, dt, 0.0, true, 300.0, false, before, &mut energy, &tuning);
            if !cloak.active {
                break;
            }
        }
        assert!(!cloak.active, "auto-decloaked when stamina depleted");
        assert!(energy.exhausted || energy.energy <= 0.0);

        // Trying to re-cloak while exhausted must be refused.
        cloak.toggle_requested = true;
        cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        assert!(!cloak.active, "cannot re-cloak while exhausted");

        // After fading out, level returns to 0 and stealthed is false.
        for _ in 0..60 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        }
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);
    }

    #[test]
    fn firing_decloaks_immediately_and_damage_reveals_for_persist_time() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;

        // Cloak up to full invisibility.
        cloak.toggle_requested = true;
        for _ in 0..55 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        }
        assert!(cloak.active && cloak.stealthed && cloak.level >= 0.99);

        // Taking damage immediately drops visibility to 0 for persist_time (0.5 s), then re-cloaks.
        cloak.step(&def, dt, 0.0, true, 260.0, false, energy.energy, &mut energy, &tuning);
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);
        assert!(cloak.active, "damage reveals without flipping switch off while energy remains");
        for _ in 0..20 {
            cloak.step(&def, dt, 0.0, true, 260.0, false, energy.energy, &mut energy, &tuning);
        }
        assert_eq!(cloak.level, 0.0, "remains revealed during persist window");
        for _ in 0..40 {
            cloak.step(&def, dt, 0.0, true, 260.0, false, energy.energy, &mut energy, &tuning);
        }
        assert!(cloak.stealthed, "fades back into stealth after persist window");

        // Firing a weapon immediately turns cloak off and restores visibility.
        cloak.break_requested = true;
        cloak.step(&def, dt, 0.0, true, 260.0, false, energy.energy, &mut energy, &tuning);
        assert!(!cloak.active);
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);
    }

    #[test]
    fn manual_toggle_off_and_uncloakable_state_clear_cloak() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;

        cloak.toggle_requested = true;
        for _ in 0..55 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        }
        assert!(cloak.active && cloak.stealthed);

        // Manual toggle off fades smoothly back to 0.
        cloak.toggle_requested = true;
        cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        assert!(!cloak.active);
        assert!(cloak.level < 1.0);
        for _ in 0..30 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        }
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);

        // Re-cloak and then lose cloak eligibility (death/seat/choke/tumble): immediate clear.
        cloak.toggle_requested = true;
        for _ in 0..55 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        }
        assert!(cloak.stealthed);
        cloak.step(&def, dt, 0.0, false, 0.0, false, energy.energy, &mut energy, &tuning);
        assert!(!cloak.active && !cloak.stealthed && cloak.level == 0.0);
    }

    #[test]
    fn a_failed_toggle_never_spends_more_stamina_than_the_soldier_has() {
        let mut def = CloakDef::from_class(&bothan_class()).unwrap();
        def.initial_energy_drain = 40.0;
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        for balance in [20.0, 40.0] {
            energy.energy = balance;
            cloak.toggle_requested = true;
            assert!(!cloak.step(&def, 1.0 / 60.0, 0., true, 300., false, balance, &mut energy, &tuning));
            assert!(!cloak.active && !energy.exhausted);
            assert_eq!(energy.energy, balance);
        }
    }

    #[test]
    fn energy_overheat_blocks_activation_below_threshold() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        energy.energy = 10.0; // below EnergyOverheat (15.0)
        let mut cloak = CloakState::new();
        cloak.toggle_requested = true;
        cloak.step(&def, 1.0 / 60.0, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        assert!(!cloak.active, "below EnergyOverheat threshold");

        energy.energy = 25.0;
        cloak.toggle_requested = true;
        cloak.step(&def, 1.0 / 60.0, 0.0, true, 300.0, false, energy.energy, &mut energy, &tuning);
        assert!(cloak.active, "activates once stamina is at or above EnergyOverheat");
    }

    #[test]
    fn live_pass_syncs_targetable_energy_mirror_and_wire_publication() {
        use crate::wire::{stagger::Stagger, store_world::cloak as wire_cloak};
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut world = World::new();
        crate::units::f3::f3_init_in(&mut world, 0, 0.0, 0);
        let class_name = world.sim.strings.intern_str("all_inf_officer");
        world.movement.swbf2.set_class(class_name, tuning).unwrap();

        let mut unit_row = Unit {
            class_name,
            generation: 1.0,
            alive: true,
            human: true,
            targetable: Some(true),
            ..Unit::default()
        };
        unit_row.combat.health = 300.0;
        unit_row.soldier = UnitBody::Soldier(crate::gen::Soldier::default());
        let unit = crate::units::f3::with_owner_rows(&mut world, |store, owner| {
            owner.build(store, unit_row)
        })
        .reference();
        if !world.sim.store.units.list.contains(&Member::Unit(unit)) {
            world.sim.store.units.list.push(Member::Unit(unit));
        }
        let slot = unit.slot as usize;
        let mut lives = vec![None; slot + 1];
        lives[slot] = Some(super::super::Life {
            slab: unit.gen,
            class: 0,
            generation: 1.0,
            movement: State::new(&tuning),
            allow_fire: true,
            allow_reload: true,
            offhand_pressed: false,
            bot_secondary_held: None,
            guard: None,
            lock_pressed: false,
            lock_held: false,
            power_input: Default::default(),
            energy_before: tuning.energy_capacity,
            power_thrust: 1.0,
            endurance: false,
            blast_pending: false,
            offhand_gun_salvo: false,
            offhand_gun_anim: None,
            pending_fire: [false; 2],
            cloak: CloakState::new(),
        });
        world.units.infantry = Some(Box::new(super::super::Infantry {
            power_kits: vec![None],
            classes: vec![super::super::Class {
                name: class_name,
                registry_id: Some(1),
                tuning,
                acceleration: None,
                offhand_guns: Vec::new(),
                cloak: Some(def),
            }],
            lives,
            bot_inputs: super::super::bot_input::BotInputs::new(slot + 1),
            mailbox: 0,
            player: 0,
            weapons: vec![None],
            heroes: (0..=slot).map(|_| None).collect(),
            sample: None,
            contacts: super::super::contact::Contacts::default(),
            strike: None,
            bolts: Vec::new(),
            bullets: Vec::new(),
            observed: vec![None; slot + 1],
            life_serial: 0,
            tick: 0,
            flag_carriers: Vec::new(),
        }));

        // Toggle cloak ON and step past InvisibilityTrigger.
        world.units.infantry.as_mut().unwrap().request_cloak_toggle(unit.slot, 1.0);
        let dt = 1.0 / 60.0;
        for _ in 0..48 {
            if let Some(life) = world.units.infantry.as_mut().unwrap().lives[slot].as_mut() {
                life.energy_before = life.movement.energy;
            }
            pass(&mut world, dt);
        }
        assert!(is_stealthed_in(&world, unit.slot, 1.0));
        assert_eq!(world.sim.store.unit.get(unit).unwrap().targetable, Some(false));
        let (_, mirrored) = world.movement.swbf2.state(unit.slot, 1.0, class_name).unwrap();
        assert!(mirrored.energy < 90.0, "swbf2 movement mirror reflects cloak stamina drain");

        // Wire publisher emits the cloaked soldier on its page.
        let mut stage = Stagger::new();
        stage.begin();
        wire_cloak::take(1.0, 1.0, &world.sim.store, &world.units, &mut stage).unwrap();
        let page = stage
            .world()
            .into_iter()
            .find(|f| f.schema == f64::from(wire_cloak::SCHEMA) && f.id as usize == slot / wire_cloak::PAGE)
            .expect("cloak wire page published");
        let entry = wire_cloak::read(page.id as u32, &page.payload)
            .unwrap()
            .find(|&(s, g, _, _)| s == slot % wire_cloak::PAGE && g == 1)
            .expect("cloaked spy present in wire page");
        assert!(entry.2 >= 200 && entry.3 == (WireCloak::FLAG_STEALTHED | WireCloak::FLAG_ACTIVE));

        // Breaking cloak (e.g. firing or casting a power) restores targetable and clears wire page.
        let key = LifeKey::of(unit, world.sim.store.unit.get(unit).unwrap());
        break_life_in(&mut world, unit, key);
        assert!(!is_stealthed_in(&world, unit.slot, 1.0));
        assert_eq!(world.sim.store.unit.get(unit).unwrap().targetable, Some(true));
        stage.begin();
        wire_cloak::take(2.0, 1.0, &world.sim.store, &world.units, &mut stage).unwrap();
        let cleared = stage
            .world()
            .into_iter()
            .find(|f| f.schema == f64::from(wire_cloak::SCHEMA) && f.id as usize == slot / wire_cloak::PAGE)
            .expect("empty clearing page published once a page has been active");
        assert_eq!(wire_cloak::read(cleared.id as u32, &cleared.payload).unwrap().count(), 0);
    }
}
