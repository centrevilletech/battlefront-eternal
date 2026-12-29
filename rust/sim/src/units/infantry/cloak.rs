//! Battlefront II (2005) soldier stealth field (`base = "invisibility"`), e.g.
//! the Bothan Spy's `all_weap_inf_invisibility`.
//!
//! Reads the weapon's authored ODF parameters once at class admission, drives
//! per-life toggle/fade/energy/decloak state at 60 Hz, synchronizes `Unit.targetable`
//! for AI perception while keeping the body strikeable, and exposes quantized
//! cloak state for wire replication (record kind `CLOAK`).

use crate::combat::{defs::WeaponDefs, powers::LifeKey};
use crate::gen::{Air, Member, Unit, UnitBody, Weapon};
use crate::movement::soldier::swbf2::{State, Tuning};
use crate::store::Ref;
use crate::world::owner::World;
use bfe_content::Value;
use jsrt::conv::{js_max, js_min};

/// Default fade-in and fade-out rate (invisibility fraction per second).
const DEFAULT_INC_RATE: f64 = 2.0;
const DEFAULT_DEC_RATE: f64 = 2.0;
/// A field with no authored persistence ends when put away.
const DEFAULT_PERSIST_TIME: f64 = 0.0;

/// Validated stealth field definition read once from a 2005 soldier class's
/// `base = "invisibility"` weapon record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloakDef {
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
    /// Seconds the field stays on after a switch to another weapon of its
    /// channel (`InvisibilityPersistTime`).
    pub persist_time: f64,
    /// Speed (m/s) corresponding to `invisibility_min`.
    pub speed_for_min: f64,
    /// Speed (m/s) corresponding to `invisibility_max`.
    pub speed_for_max: f64,
    /// The field's start (`InitialSalvoDelay`): the time from the press to the
    /// first change in opacity and the first of its continuous drain.
    initial_delay: f64,
    /// One-time stamina debit, paid at the press (`InitialEnergyDrain`).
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

/// Looked up once when preparing the client's class table.
pub fn cloak_def(record: &Value) -> Option<CloakDef> {
    CloakDef::from_class(record)
}

/// Whether a field is on, what is left of its start and how long ago it was
/// put away. The authority steps it for every soldier with a field, and the
/// player's own prediction steps the same clock on from his last correction, so
/// both spend the same stamina and end the field on the same tick. A field that
/// is off holds no time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FieldClock {
    pub active: bool,
    /// Seconds until the field takes hold; 0 once it has.
    pub start_left: f64,
    /// Seconds since the last switch to another weapon of its channel, once
    /// there was one. Taking the device back in hand does not stop it.
    pub away_for: f64,
    /// That other weapon was in hand on the last tick.
    pub away: bool,
}

impl FieldClock {
    /// The device's shot-pattern number while the field is on: still starting,
    /// up with the device in hand, and up with another weapon in hand.
    const STARTING: f64 = 1.0;
    const IN_HAND: f64 = 2.0;
    const AWAY: f64 = 3.0;

    /// Leaves the whole clock on the field's own device, whose row the
    /// soldier's own correction carries exactly: its phase as the next
    /// shot-pattern entry, 0 while it is off, and as the salvo wait what is
    /// left of its start or else the time since it was put away. A start that
    /// is put away ends, so it never needs both. Only a weapon that fires reads
    /// or writes those two numbers. A press of an ability never reaches the
    /// arsenal, and neither number is drawn or published to other players.
    pub(crate) fn publish(self, weapons: &mut [Weapon], defs: &WeaponDefs) {
        if let Some(device) = weapons.iter_mut().find(|w| super::stealth_field(defs.class(w.def))) {
            (device.pattern, device.salvo_wait) = match self {
                Self { active: false, .. } => (0.0, 0.0),
                Self { start_left, .. } if start_left > 0.0 => (Self::STARTING, start_left),
                Self { away: true, away_for, .. } => (Self::AWAY, away_for),
                Self { away_for, .. } => (Self::IN_HAND, away_for),
            };
        }
    }

    /// The clock a correction restores, as [`Self::publish`] left it. Whether
    /// the field is on comes from here too, never from its public record: that
    /// travels with the world, which can be of an earlier or a later tick.
    pub(crate) fn restore(weapons: &[Weapon], defs: &WeaponDefs) -> Self {
        let Some(device) = weapons.iter().find(|w| super::stealth_field(defs.class(w.def))) else { return Self::default() };
        let on = Self { active: true, ..Self::default() };
        match device.pattern {
            Self::STARTING => Self { start_left: device.salvo_wait, ..on },
            Self::IN_HAND => Self { away_for: device.salvo_wait, ..on },
            Self::AWAY => Self { away_for: device.salvo_wait, away: true, ..on },
            _ => Self::default(),
        }
    }

    /// A press of the device. It pays the one-time cost at once and begins the
    /// start if his stamina can pay for it. The device ignores a press while it
    /// is starting. A field that is up switches off.
    fn press(&mut self, def: &CloakDef, overheated: bool, state: &mut State, tuning: &Tuning) {
        if self.start_left > 0.0 {
            return;
        }
        if self.active {
            *self = Self::default();
        } else if !overheated && !state.exhausted && state.energy >= def.initial_energy_drain && state.energy >= def.energy_overheat {
            state.charge(def.initial_energy_drain, tuning);
            *self = Self { active: true, start_left: def.initial_delay, ..Self::default() };
        }
    }

    /// Both the server and prediction apply the field after movement has
    /// restored stamina or spent it on a sprint, roll or jump.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tick(&mut self, def: &CloakDef, dt: f64, pressed: bool, overheated: bool, away: bool,
        state: &mut State, tuning: &Tuning) -> bool {
        if pressed {
            self.press(def, overheated, state, tuning);
        }
        if !self.active {
            return false;
        }
        // The press counts as the first tick of the start. Putting the
        // device away during that time cancels it without a refund.
        if self.start_left > 0.0 {
            if away {
                *self = Self::default();
                return false;
            }
            self.start_left -= dt;
            if self.start_left > 1e-9 {
                return false;
            }
            self.start_left = 0.0;
        }
        // A switch away starts the timer afresh. Taking the device back
        // leaves it running. Even the tick that ends it pays for the field.
        let switched = away && !self.away;
        self.away = away;
        if switched {
            self.away_for = 0.0;
        }
        if switched || self.away_for > 0.0 {
            if self.away_for >= def.persist_time - 1e-9 {
                *self = Self::default();
            } else {
                self.away_for += dt;
            }
        }
        // The shared stamina latch accepts one overdraw. The field ends
        // when it refuses a payment, just like other sustained actions.
        if !state.charge(def.energy_drain_rate * dt, tuning) {
            *self = Self::default();
        }
        self.active
    }
}

/// Per-life stealth field runtime state (`Copy`, zero heap allocations).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CloakState {
    /// Stealth field switch is currently ON.
    pub active: bool,
    /// Current invisibility level in `0.0..=1.0` (`0.0` visible, `1.0` fully invisible).
    pub level: f64,
    /// True at any invisibility the published level can show (hidden from AI,
    /// lock-on, enemy radar/glyphs). `InvisibilityTrigger` is the button's mode
    /// word ("Toggle"), not a level.
    pub stealthed: bool,
    /// Remaining time of the field's start (seconds): no fade and no
    /// continuous drain until it has passed.
    pub start_left: f64,
    /// Another weapon of the field's own channel is in hand on this tick.
    pub put_away: bool,
    /// Seconds since the field was last put away, and whether it was away on
    /// the last tick ([`FieldClock`]).
    pub away_for: f64,
    pub was_away: bool,
    /// Remaining time to the next flicker (seconds). It runs only while the
    /// field is up and carries over from one use to the next.
    pub flicker_left: f64,
    /// Per-life draw state for flicker intervals (0 until the pass seeds it).
    pub flicker_seed: u32,
    /// Latched trigger press edge for the stealth weapon on this tick.
    pub toggle_requested: bool,
    /// Latched decloak request from a thrown blade on this tick. A gun, a
    /// grenade or a mine alone never ends the field.
    pub break_requested: bool,
    /// Last observed combat health: any change of it drops the invisibility.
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

    /// What the player's prediction steps on from.
    pub(crate) fn clock(&self) -> FieldClock {
        FieldClock { active: self.active, start_left: self.start_left, away_for: self.away_for, away: self.was_away }
    }

    fn set_clock(&mut self, clock: FieldClock) {
        (self.active, self.start_left, self.away_for, self.was_away) = (clock.active, clock.start_left, clock.away_for, clock.away);
    }

    /// Immediately break cloak (casting a power).
    pub fn break_now(&mut self) {
        self.set_clock(FieldClock::default());
        self.level = 0.0;
        self.stealthed = false;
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
        energy_state: &mut State,
        tuning: &Tuning,
    ) -> bool {
        let toggle = std::mem::take(&mut self.toggle_requested);
        let broke = std::mem::take(&mut self.break_requested);

        if !can_cloak {
            self.set_clock(FieldClock::default());
            self.level = 0.0;
            self.stealthed = false;
            self.last_health = f64::NAN;
            return false;
        }

        // Damage from any source (shots, blasts, melee, fire, powers) takes
        // the invisibility to nothing, and so does healing: the field looks at
        // his health only for a change. It stays on and this same tick already
        // raises it again, so he is never without some of it.
        if self.last_health.is_finite() && health.is_finite() && health != self.last_health {
            self.level = 0.0;
        }
        self.last_health = health;

        if broke {
            self.set_clock(FieldClock::default());
            self.level = 0.0;
            self.stealthed = false;
            return false;
        }

        let previous = energy_state.energy;
        let mut clock = self.clock();
        let holds = clock.tick(def, dt, toggle, weapon_overheated, self.put_away, energy_state, tuning);
        self.set_clock(clock);
        let target = if holds { def.target_for_speed(speed) } else { 0.0 };

        if self.level < target {
            self.level = js_min(target, self.level + def.inc_rate * dt);
        } else if self.level > target {
            self.level = js_max(target, self.level - def.dec_rate * dt);
        }

        // The field flickers: on its drawn interval it drops by the authored
        // amplitude and ramps back at the rise rate, without switching off.
        if holds && def.flicker_amplitude > 0.0 {
            // A fresh life has no interval yet, so the first tick of his first
            // field draws one and holds the invisibility at nothing, as in the
            // original. Switching off and back on keeps the remaining time.
            self.flicker_left -= dt;
            if self.flicker_left <= 0.0 {
                self.level = js_max(0.0, self.level - def.flicker_amplitude);
                self.flicker_left = self.draw_flicker(def);
            }
        }

        self.stealthed = self.level * 255.0 >= 1.0;
        previous != energy_state.energy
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
        life.cloak.clock().publish(&mut unit.combat.weapons, &crate::combat::module::defs_in(&mut w.combat).weapons);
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
    let defs = crate::combat::module::defs_in(&mut w.combat);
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
        life.cloak.put_away = life.cloak.active
            && super::stealth_field_put_away(&unit.combat.weapons, unit.combat.selected, &defs.weapons);
        if life.cloak.step(
            def, dt, speed, can_cloak, unit.combat.health, overheated,
            &mut life.movement, &class.tuning.with_endurance(life.endurance),
        ) {
            w.movement.swbf2.store(r.slot, key.life, class.name, life.movement);
        }
        life.cloak.clock().publish(&mut unit.combat.weapons, &defs.weapons);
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
                        "InvisibilityTrigger": "Toggle",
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
    fn the_flicker_carries_over_uses_and_never_reveals_the_spy() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        // The stock Spy's stamina bar: 40 to switch on, then 18 per second.
        let tuning = Tuning { energy_capacity: 120.0, ..test_tuning() };
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;
        let mut dips = [0; 8];
        for (n, dips) in dips.iter_mut().enumerate() {
            let mut energy = State::new(&tuning);
            cloak.toggle_requested = true;
            let mut up = 0;
            loop {
                let before = cloak.level;
                cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
                if !cloak.active { break; }
                up += 1;
                assert!(up < 300, "without recovery each use ends before the shortest interval: {up} ticks");
                if before == 1.0 && cloak.level < 1.0 {
                    *dips += 1;
                    assert!((cloak.level - 0.4).abs() < 1e-9, "use {n}: {}", cloak.level);
                    assert!(cloak.stealthed, "a dip shows him, bots still do not see him");
                }
            }
            for _ in 0..120 {
                cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
            }
            assert!(cloak.level == 0.0 && !cloak.stealthed);
        }
        assert_eq!(dips[0], 0, "none before the shortest interval has passed");
        assert!(dips.iter().sum::<i32>() >= 2, "{dips:?}");
    }

    #[test]
    fn a_sprinting_spy_stays_unseen_at_the_minimum() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        cloak.toggle_requested = true;
        for _ in 0..120 {
            cloak.step(&def, 1.0 / 60.0, 10.5, true, 300.0, false, &mut energy, &tuning);
        }
        assert!(cloak.active && cloak.stealthed && (cloak.level - 0.3).abs() < 1e-9, "{}", cloak.level);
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
        assert_eq!(def.persist_time, 0.0);
        assert_eq!(def.target_for_speed(10.0), 1.0);
    }

    #[test]
    fn toggle_ramps_invisibility_drains_energy_and_decloaks_when_exhausted() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;

        // The press pays the one-time cost. The soldier stays visible and spends
        // nothing more during the device's authored 0.3 second start.
        cloak.toggle_requested = true;
        for n in 1..=17 {
            assert_eq!(cloak.step(&def, dt, 0., true, 300., false, &mut energy, &tuning), n == 1);
            assert_eq!((cloak.active, cloak.level, energy.energy), (true, 0., 90.0), "tick {n}");
        }
        assert!(cloak.step(&def, dt, 0., true, 300., false, &mut energy, &tuning));
        assert!((energy.energy - (90.0 - 12.0 * dt)).abs() < 1e-9, "{}", energy.energy);
        assert!(cloak.level > 0.0);
        for _ in 0..20 {
            energy.recover(tuning.energy_restore_idle * dt, &tuning);
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        }
        assert!(cloak.stealthed && cloak.level >= 0.6);
        assert!((energy.energy - 90.8).abs() < 1e-9, "recovery exceeds drain here");

        // Run until energy runs out: cloak must automatically turn off and fade back to visible.
        for _ in 0..600 {
            if !cloak.active {
                energy.recover(tuning.energy_restore_idle * dt, &tuning);
            }
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
            if !cloak.active {
                break;
            }
        }
        assert!(!cloak.active, "auto-decloaked when stamina depleted");
        assert!(energy.exhausted || energy.energy <= 0.0);

        // Trying to re-cloak while exhausted must be refused.
        cloak.toggle_requested = true;
        cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        assert!(!cloak.active, "cannot re-cloak while exhausted");

        // After fading out, level returns to 0 and stealthed is false.
        for _ in 0..60 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        }
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);
    }

    #[test]
    fn damage_drops_the_cloak_without_a_gap_and_a_broken_field_ends_at_once() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let dt = 1.0 / 60.0;

        // Cloak up to full invisibility.
        cloak.toggle_requested = true;
        for _ in 0..55 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        }
        assert!(cloak.active && cloak.stealthed && cloak.level >= 0.99);

        // Damage drops the invisibility to 0 and the same tick already raises
        // it at the authored rate: nothing holds it down, and no tick shows
        // bots a soldier without a field.
        for n in 1..=30 {
            cloak.step(&def, dt, 0.0, true, 260.0, false, &mut energy, &tuning);
            assert!((cloak.level - 2.0 * dt * f64::from(n)).abs() < 1e-9, "tick {n}: {}", cloak.level);
            assert!(cloak.active && cloak.stealthed, "tick {n}");
        }
        // Another hit starts the rise over, and so does healing.
        for health in [250.0, 255.0] {
            for n in 1..=20 {
                cloak.step(&def, dt, 0.0, true, health, false, &mut energy, &tuning);
                assert!((cloak.level - 2.0 * dt * f64::from(n)).abs() < 1e-9, "{health}, tick {n}: {}", cloak.level);
            }
        }

        // A request to break the field turns it off and shows the soldier.
        cloak.break_requested = true;
        cloak.step(&def, dt, 0.0, true, 255.0, false, &mut energy, &tuning);
        assert!(!cloak.active);
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);
    }

    /// One tick as a battle runs it: ordinary recovery, then the field.
    fn recovering_tick(cloak: &mut CloakState, def: &CloakDef, energy: &mut State, tuning: &Tuning) {
        energy.recover(tuning.energy_restore_idle / 60.0, tuning);
        cloak.step(def, 1.0 / 60.0, 0.0, true, 300.0, false, energy, tuning);
    }

    #[test]
    fn the_press_pays_the_cost_once_and_the_drain_waits_for_the_start() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = Tuning { energy_capacity: 120.0, ..test_tuning() };
        let mut energy = State::new(&tuning);
        energy.energy = 100.0;
        let mut cloak = CloakState::new();
        cloak.toggle_requested = true;
        // The press pays 40 once. Every step keeps ordinary recovery.
        for n in 1..=17 {
            recovering_tick(&mut cloak, &def, &mut energy, &tuning);
            assert_eq!((cloak.active, energy.energy, cloak.level), (true, 60.0 + 0.25 * f64::from(n), 0.0), "tick {n}");
        }
        // The 18th tick completes the start. Drain now exceeds recovery by 3 per second.
        for n in 1..=60 {
            recovering_tick(&mut cloak, &def, &mut energy, &tuning);
            assert!((energy.energy - (64.25 - 0.05 * f64::from(n))).abs() < 1e-9, "tick {n}: {}", energy.energy);
        }
        assert!(cloak.active && cloak.stealthed);
    }

    #[test]
    fn the_spy_recovers_through_the_entire_cloak_standing_and_running() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = Tuning { energy_capacity: 120., energy_restore: 12., ..test_tuning() };
        let dt = 1. / 60.;
        for (speed, rate, net) in [(0., tuning.energy_restore_idle, 3.), (6., tuning.energy_restore, 6.)] {
            let mut energy = State::new(&tuning);
            let mut cloak = CloakState::new();
            cloak.toggle_requested = true;
            // The full bar caps recovery on the press. The next 16 steps
            // recover before the first continuous debit at step 18.
            let at_start = 80. + 16. * rate * dt;
            for tick in 1..=1800 {
                energy.recover(rate * dt, &tuning);
                cloak.step(&def, dt, speed, true, 300., false, &mut energy, &tuning);
                if tick < 18 { continue; }
                let expected = at_start - f64::from(tick - 17) * net * dt;
                assert!(cloak.active && (energy.energy - expected).abs() < 1e-8, "{speed}, tick {tick}");
                if energy.exhausted { break; }
            }
            assert!(energy.exhausted && cloak.active);
            energy.recover(rate * dt, &tuning);
            cloak.step(&def, dt, speed, true, 300., false, &mut energy, &tuning);
            assert!(!cloak.active && cloak.level > 0., "the field switches off and fades");
        }
    }

    #[test]
    fn a_field_without_a_start_drains_from_the_tick_of_its_press() {
        let def = CloakDef { initial_delay: 0.0, ..CloakDef::from_class(&stock_bothan_class()).unwrap() };
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        cloak.toggle_requested = true;
        recovering_tick(&mut cloak, &def, &mut energy, &tuning);
        assert!(cloak.active && (energy.energy - 59.7).abs() < 1e-9, "{}", energy.energy);
        // The first tick up of a life draws the first interval and shows nothing yet.
        assert_eq!(cloak.level, 0.0);
        let remaining = cloak.flicker_left;
        assert!((def.flicker_time_min..=def.flicker_time_max).contains(&remaining));
        recovering_tick(&mut cloak, &def, &mut energy, &tuning);
        assert_eq!(cloak.flicker_left, remaining - 1. / 60.);
        assert!((cloak.level - def.inc_rate / 60.).abs() < 1e-9);
        assert!((energy.energy - 59.65).abs() < 1e-9);
    }

    #[test]
    fn a_press_during_the_start_is_ignored_and_one_after_it_switches_off() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = Tuning { energy_capacity: 120.0, ..test_tuning() };
        for second in [2, 10, 17, 18] {
            let mut energy = State::new(&tuning);
            let mut cloak = CloakState::new();
            for n in 1..=17 {
                cloak.toggle_requested = n == 1 || n == second;
                recovering_tick(&mut cloak, &def, &mut energy, &tuning);
                assert_eq!((cloak.active, cloak.level, energy.energy), (true, 0.0, 80.0 + 0.25 * f64::from(n - 1)), "press at {second}, tick {n}");
            }
            cloak.toggle_requested = second == 18;
            recovering_tick(&mut cloak, &def, &mut energy, &tuning);
            assert!(cloak.active && (energy.energy - 83.95).abs() < 1e-9, "up on time, paid once");
            // Up now: a press ends it, and only ordinary recovery remains.
            cloak.toggle_requested = true;
            recovering_tick(&mut cloak, &def, &mut energy, &tuning);
            assert!(!cloak.active && (energy.energy - 84.2).abs() < 1e-9, "{}", energy.energy);
        }
    }

    #[test]
    fn stamina_spent_during_the_start_leaves_the_field_only_what_remains() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = Tuning { energy_capacity: 120.0, ..test_tuning() };
        // What a roll or a sprint spends during the start, and whether the
        // field still comes up on what that leaves of his 10.
        for (spent, up) in [(5.0, true), (30.0, false)] {
            let mut energy = State::new(&tuning);
            energy.energy = 50.0;
            let mut cloak = CloakState::new();
            cloak.toggle_requested = true;
            for n in 1..=19 {
                if n == 10 { energy.charge(spent, &tuning); }
                cloak.step(&def, 1.0 / 60.0, 0.0, true, 300.0, false, &mut energy, &tuning);
                assert_eq!(cloak.active, n < 18 || up, "{spent} spent, tick {n}");
            }
            assert_eq!(energy.exhausted, !up);
        }
    }

    #[test]
    fn a_start_cut_short_never_comes_up_and_keeps_its_cost() {
        // A thrown blade or a power, a tumble or a choke, and another weapon in
        // hand: each on the fifth tick of the start.
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = Tuning { energy_capacity: 120.0, ..test_tuning() };
        for cut in ["break", "tumble", "put away"] {
            let mut energy = State::new(&tuning);
            let mut cloak = CloakState::new();
            cloak.toggle_requested = true;
            for n in 1..=60 {
                cloak.break_requested = cut == "break" && n == 5;
                cloak.put_away = cut == "put away" && n == 5;
                cloak.step(&def, 1.0 / 60.0, 0.0, cut != "tumble" || n != 5, 300.0, false, &mut energy, &tuning);
                assert_eq!((cloak.active, cloak.level, energy.energy), (n < 5, 0.0, 80.0), "{cut}, tick {n}");
            }
            assert_eq!(cloak.clock(), FieldClock::default(), "{cut}");
        }
    }

    #[test]
    fn another_primary_in_hand_ends_the_field_a_second_later() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        // No flicker here, so the level is the field's alone.
        let def = CloakDef { flicker_amplitude: 0.0, ..def };
        let tuning = Tuning { energy_capacity: 120.0, ..test_tuning() };
        let dt = 1.0 / 60.0;
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        let tick = |cloak: &mut CloakState, energy: &mut State, put_away: bool| {
            cloak.put_away = put_away;
            cloak.step(&def, dt, 0.0, true, 300.0, false, energy, &tuning);
        };
        cloak.toggle_requested = true;
        for _ in 0..119 { tick(&mut cloak, &mut energy, false); }
        assert!(cloak.active && cloak.level >= 0.99, "{}", cloak.level);

        // The device back in hand does not save the field: it still ends a
        // second after the switch.
        let mut back = cloak;
        let mut spent = energy;
        for n in 1..=61 {
            tick(&mut back, &mut spent, n <= 30);
            assert_eq!(back.active, n <= 60, "tick {n}");
        }

        // A second switch away gives it the whole second again.
        for _ in 0..30 { tick(&mut cloak, &mut energy, true); }
        for _ in 0..29 { tick(&mut cloak, &mut energy, false); }
        assert!(cloak.active && cloak.level >= 0.99);
        let started = energy.energy;
        for n in 1..=60 {
            tick(&mut cloak, &mut energy, true);
            assert!(cloak.active && cloak.stealthed && cloak.level >= 0.99, "tick {n} of the second");
        }
        assert!((started - energy.energy - 18.0).abs() < 1e-9, "the last second still drains");

        // The expiry step pays the last debit and begins the fade.
        let left = energy.energy;
        tick(&mut cloak, &mut energy, true);
        assert!(!cloak.active);
        assert!((cloak.level - (1.0 - 0.9 * dt)).abs() < 1e-9, "{}", cloak.level);
        for _ in 0..70 { tick(&mut cloak, &mut energy, true); }
        assert_eq!((cloak.level, cloak.stealthed, energy.energy), (0.0, false, left - 18.0 * dt));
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
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        }
        assert!(cloak.active && cloak.stealthed);

        // Manual toggle off fades smoothly back to 0.
        cloak.toggle_requested = true;
        cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        assert!(!cloak.active);
        assert!(cloak.level < 1.0);
        for _ in 0..30 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        }
        assert_eq!(cloak.level, 0.0);
        assert!(!cloak.stealthed);

        // Re-cloak and then lose cloak eligibility (death/seat/choke/tumble): immediate clear.
        cloak.toggle_requested = true;
        for _ in 0..55 {
            cloak.step(&def, dt, 0.0, true, 300.0, false, &mut energy, &tuning);
        }
        assert!(cloak.stealthed);
        cloak.step(&def, dt, 0.0, false, 0.0, false, &mut energy, &tuning);
        assert!(!cloak.active && !cloak.stealthed && cloak.level == 0.0);
    }

    #[test]
    fn a_failed_toggle_never_spends_more_stamina_than_the_soldier_has() {
        let mut def = CloakDef::from_class(&bothan_class()).unwrap();
        def.initial_energy_drain = 40.0;
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        let mut cloak = CloakState::new();
        for balance in [20.0, 39.99] {
            energy.energy = balance;
            cloak.toggle_requested = true;
            assert!(!cloak.step(&def, 1.0 / 60.0, 0., true, 300., false, &mut energy, &tuning));
            assert!(!cloak.active && !energy.exhausted);
            assert_eq!(energy.energy, balance);
        }
    }

    #[test]
    fn exact_cost_starts_the_cloak_and_only_a_refused_debit_ends_it() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut state = State::new(&tuning);
        state.energy = def.initial_energy_drain;
        let mut clock = FieldClock::default();
        for n in 1..=17 {
            assert!(!clock.tick(&def, 1. / 60., n == 1, false, false, &mut state, &tuning));
            assert!(clock.active && state.energy == 0. && !state.exhausted);
        }
        assert!(clock.tick(&def, 1. / 60., false, false, false, &mut state, &tuning));
        assert!(state.exhausted && state.energy < 0.);
        assert!(!clock.tick(&def, 1. / 60., false, false, false, &mut state, &tuning));
        assert_eq!(clock, FieldClock::default());
    }

    #[test]
    fn energy_overheat_blocks_activation_below_threshold() {
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let tuning = test_tuning();
        let mut energy = State::new(&tuning);
        energy.energy = 10.0; // below EnergyOverheat (15.0)
        let mut cloak = CloakState::new();
        cloak.toggle_requested = true;
        cloak.step(&def, 1.0 / 60.0, 0.0, true, 300.0, false, &mut energy, &tuning);
        assert!(!cloak.active, "below EnergyOverheat threshold");

        energy.energy = 25.0;
        cloak.toggle_requested = true;
        cloak.step(&def, 1.0 / 60.0, 0.0, true, 300.0, false, &mut energy, &tuning);
        assert!(cloak.active, "activates once stamina is at or above EnergyOverheat");
    }

    /// A world holding one living player's Spy with this field and stamina.
    fn live_spy(def: CloakDef, tuning: Tuning) -> (Box<World>, Ref<Unit>, crate::store::StrId) {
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
        (world, unit, class_name)
    }

    fn live_tick(world: &mut World) {
        pass(world, 1.0 / 60.0);
    }

    /// The stock loadout's channels: two primaries, the field the second of
    /// them, then two weapons on the other trigger.
    fn arm_live_spy(world: &mut World, unit: Ref<Unit>) {
        use crate::combat::{combat::CombatDefs, defs::{Js, JsObj, WeaponClass}};
        use std::rc::Rc;
        let mut defs = CombatDefs::default();
        let mut weapons = Vec::new();
        for (i, (channel, base)) in [(0., "cannon"), (0., "invisibility"), (1., "dispenser"), (1., "grenade")].into_iter().enumerate() {
            let id = crate::store::DefId(i as u32);
            let fields = vec![("base".into(), Js::Str(base.into())), ("channel".into(), Js::Num(channel))];
            defs.weapons.set(id, WeaponClass::new(Rc::new(JsObj { fields, def: None })));
            weapons.push(crate::gen::Weapon::create(id, &defs.weapons, true));
        }
        crate::combat::module::set_defs_in(world, defs);
        world.sim.store.unit.get_mut(unit).unwrap().combat.weapons = weapons;
    }

    /// The owner's correction reads the field's phase, and what is left of its
    /// start or how long ago it was put away, from the device's own row.
    #[test]
    fn live_pass_shows_the_fields_clock_on_the_device_and_nowhere_else() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let (mut world, unit, _) = live_spy(def, Tuning { energy_capacity: 160.0, ..test_tuning() });
        arm_live_spy(&mut world, unit);
        world.sim.store.unit.get_mut(unit).unwrap().combat.selected = [1., 0.];
        let toggle = |world: &mut World| world.units.infantry.as_mut().unwrap().request_cloak_toggle(unit.slot, 1.0);
        let cloak = |world: &World| world.units.infantry.as_ref().unwrap().lives[unit.slot as usize].as_ref().unwrap().cloak;
        // The device's two numbers: the time, then 0 off, 1 starting, 2 up and
        // in hand or 3 up and put away. No other weapon has any.
        let shown = |world: &World| {
            let rows: Vec<[f64; 2]> = world.sim.store.unit.get(unit).unwrap().combat.weapons.iter().map(|w| [w.salvo_wait, w.pattern]).collect();
            assert_eq!([rows[0], rows[2], rows[3]], [[0.; 2]; 3]);
            rows[1]
        };
        live_tick(&mut world);
        assert_eq!(shown(&world), [0.0, 0.0], "off");
        toggle(&mut world);
        for n in 1..=17 {
            live_tick(&mut world);
            let [start, phase] = shown(&world);
            assert!((start - (0.3 - f64::from(n) / 60.0)).abs() < 1e-9 && phase == 1.0, "tick {n}: {start}, {phase}");
        }
        for _ in 0..40 {
            live_tick(&mut world);
            assert_eq!(shown(&world), [0.0, 2.0], "up and in hand");
        }
        // A hit takes the invisibility back to its first tick, but no start runs.
        world.sim.store.unit.get_mut(unit).unwrap().combat.health -= 40.0;
        live_tick(&mut world);
        assert!(cloak(&world).active && cloak(&world).stealthed && (cloak(&world).level - 0.01).abs() < 1e-9);
        assert_eq!(shown(&world), [0.0, 2.0]);
        // Off, then on again while still fading: seen fading, and starting.
        for _ in 0..40 { live_tick(&mut world); }
        toggle(&mut world);
        for _ in 0..5 { live_tick(&mut world); }
        assert!(cloak(&world).stealthed);
        assert_eq!(shown(&world), [0.0, 0.0], "off, whatever still shows");
        toggle(&mut world);
        live_tick(&mut world);
        assert!(cloak(&world).active && cloak(&world).stealthed && (shown(&world)[0] - (0.3 - 1. / 60.)).abs() < 1e-9);
        // Put away in the middle of that start, it is off at once.
        let select = |world: &mut World, primary: f64| {
            world.sim.store.unit.get_mut(unit).unwrap().combat.selected = [primary, 0.];
        };
        select(&mut world, 0.);
        live_tick(&mut world);
        assert_eq!((cloak(&world).active, shown(&world)), (false, [0.0; 2]));
        // Up, put away for three ticks, then back in hand: the time runs on.
        select(&mut world, 1.);
        toggle(&mut world);
        for _ in 0..19 { live_tick(&mut world); }
        for (primary, phase, ticks) in [(0., 3.0, 1..=3), (1., 2.0, 4..=6)] {
            select(&mut world, primary);
            for n in ticks {
                live_tick(&mut world);
                let [time, shown] = shown(&world);
                assert!((time - f64::from(n) / 60.0).abs() < 1e-9 && shown == phase, "tick {n}: {time}, {shown}");
            }
        }
        // A power cast after this pass ends the field on the same tick.
        let key = LifeKey::of(unit, world.sim.store.unit.get(unit).unwrap());
        break_life_in(&mut world, unit, key);
        assert_eq!((cloak(&world).active, shown(&world)), (false, [0.0; 2]));
    }

    #[test]
    fn death_clears_the_stealth_field_and_its_correction_at_once() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let (mut world, unit, _) = live_spy(def, test_tuning());
        arm_live_spy(&mut world, unit);
        world.sim.store.unit.get_mut(unit).unwrap().combat.selected = [1., 0.];
        world.units.infantry.as_mut().unwrap().request_cloak_toggle(unit.slot, 1.0);
        for _ in 0..60 { live_tick(&mut world); }
        assert!(is_stealthed_in(&world, unit.slot, 1.0));
        world.sim.store.unit.get_mut(unit).unwrap().combat.dead = true;
        live_tick(&mut world);
        assert!(wire_state_in(&world.units, unit.slot, 1.0).is_none());
        let device = &world.sim.store.unit.get(unit).unwrap().combat.weapons[1];
        assert_eq!((device.pattern, device.salvo_wait), (0., 0.));
    }

    #[test]
    fn live_pass_ends_the_field_for_another_primary_but_not_another_secondary() {
        let def = CloakDef::from_class(&stock_bothan_class()).unwrap();
        let (mut world, unit, _) = live_spy(def, Tuning { energy_capacity: 160.0, ..test_tuning() });
        arm_live_spy(&mut world, unit);
        let select = |world: &mut World, selected: [f64; 2]| {
            world.sim.store.unit.get_mut(unit).unwrap().combat.selected = selected;
        };
        let active = |world: &World| world.units.infantry.as_ref().unwrap().lives[unit.slot as usize].as_ref().unwrap().cloak.active;
        select(&mut world, [1., 0.]);
        world.units.infantry.as_mut().unwrap().request_cloak_toggle(unit.slot, 1.0);
        for _ in 0..60 { live_tick(&mut world); }
        // The other secondary for well over a second: nothing ends.
        select(&mut world, [1., 1.]);
        for _ in 0..90 { live_tick(&mut world); }
        assert!(active(&world) && is_stealthed_in(&world, unit.slot, 1.0));
        // The other primary: 60 ticks more, and the 61st switches it off.
        select(&mut world, [0., 1.]);
        for n in 1..=60 {
            live_tick(&mut world);
            assert!(active(&world), "tick {n} after the switch");
        }
        live_tick(&mut world);
        assert!(!active(&world));
        for _ in 0..70 { live_tick(&mut world); }
        assert!(!is_stealthed_in(&world, unit.slot, 1.0));
        assert_eq!(world.sim.store.unit.get(unit).unwrap().targetable, Some(true));
    }

    #[test]
    fn live_pass_syncs_targetable_energy_mirror_and_wire_publication() {
        use crate::wire::{stagger::Stagger, store_world::cloak as wire_cloak};
        let def = CloakDef::from_class(&bothan_class()).unwrap();
        let (mut world, unit, class_name) = live_spy(def, test_tuning());
        let slot = unit.slot as usize;

        // Toggle cloak ON and let it come up.
        world.units.infantry.as_mut().unwrap().request_cloak_toggle(unit.slot, 1.0);
        for _ in 0..48 { live_tick(&mut world); }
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

        // Breaking cloak (casting a power) restores targetable and clears wire page.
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
