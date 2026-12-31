//! Weapons (Weapon and Arsenal, with src/heroes.js's melee
//! swing and src/seats.js seatWeaponPolicy): a weapon's clip, reserve, heat
//! and kick, its trigger's timers, salvos, throws and charges, the spread
//! each round draws, a launcher's lock, and a soldier's two channels. The
//! same code serves a soldier's weapons, a seat's and a turret's: a weapon
//! is the store's record (`gen::Weapon`, rust/sim/schema/combat.json) held by
//! value by its owner, named by its place among its owner's weapons.

use super::defs::{WeaponBase, Js, Level, WeaponClass, WeaponDefs, K};
use crate::gen::{Melee, Posture, Weapon};
use crate::store::DefId;
use jsrt::conv::{js_max, js_min, js_trunc};
use jsrt::rng::Mulberry32;

/// givePowerup and Station.serve keep the loaded round out of the reserve
/// capacity. The small change threshold is deliberate; a pickup which gives
/// no ammunition must remain available to the next target in list order.
pub(crate) fn supply(weapon: &mut Weapon, level: &Level, amount: f64, powerup: bool) -> bool {
    let ammo = level.get(K::Ammo).num();
    if (powerup && !level.accepts_ammo_pickups) || weapon.bottomless || !(ammo > 0.0) { return false; }
    let loaded = if weapon.clip >= weapon.per_shot - 1e-6 { 1.0 } else { 0.0 };
    let next = three::clamp(weapon.reserve + amount, 0.0, ammo - loaded);
    if !(v8math::abs(next - weapon.reserve) > 0.0001) { return false; }
    weapon.reserve = next;
    true
}

/// Degrees to radians (`Math.PI / 180`).
pub const DEG: f64 = std::f64::consts::PI / 180.0;
/// s; a press landing on the end of the lockout counts.
pub const EPSILON: f64 = 1e-6;

/// A trigger as a weapon's update reads it: held, pressed this tick, the
/// press's spread seed (a network player's predicted press, spreadSeed) and
/// how late the press reached the authority (s).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Trigger {
    pub held: bool,
    pub pressed: bool,
    pub seed: Option<f64>,
    pub late: f64,
}

/// What a weapon's update reads of its holder: the stick's push, his
/// posture (undefined for a droideka: it spreads as standing), whether he
/// is zoomed, and whether a repair tool has a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub stick: f64,
    pub posture: Option<Posture>,
    pub zoomed: bool,
    pub repair_target: bool,
}

/// What an authority says of a shot it may refuse (weapon.admitShot: a
/// recon droid's launch, counted by the network's world): yes, no, or a
/// token the launch hands back (its slot, by the world's numbering).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Admission {
    Yes,
    No,
    Token(f64),
}

/// A shot (a repair tick :293, a melee swing's
/// steps src/heroes.js:44-58), its weapon by its place among its owner's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub weapon: u32,
    pub kind: ShotKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShotKind {
    /// A round: its spread (and pattern) offsets in radians, the charge it
    /// was fired at, a launcher's lock (target id, or -1, and generation),
    /// and an admitted launch's token.
    Round { yaw: f64, pitch: f64, charge: f64, target_id: f64, target_generation: f64, admission: Option<f64> },
    Repair,
    /// A swing begins (its number, from 1).
    MeleeStart { swing: f64 },
    MeleeHit,
    MeleeEnd,
}

/// Where a weapon's draws come from: its generator (weapon.random: the
/// AI's, or a world stream), the legacy spread stream (Math.random) for one
/// without, and the authority that admits its shots. A press's seeded draws
/// are the weapon's own (salvoRandom); `seeded` tells the caller of each.
pub trait WeaponDraws {
    /// weapon.random() (the weapon at `weapon` among its owner's).
    fn draw(&mut self, weapon: u32) -> f64;
    /// The legacy spread stream's next number (a weapon with no generator).
    fn legacy(&mut self, weapon: u32) -> f64;
    /// A seeded draw was made (its seed and value).
    fn seeded(&mut self, seed: f64, value: f64);
    /// weapon.admitShot(weapon), for a weapon that has one.
    fn admit(&mut self, weapon: u32) -> Admission;
    /// A level assignment occurred, including a write of the current level.
    /// Private checkpoints can restore a definition without its numeric field.
    fn level_written(&mut self, _weapon: u32, _level: f64) {}
    /// Ordinary authority callbacks can inspect and change the weapon at
    /// the call site. Private and replay hosts keep the original callbacks.
    /// `first` captures one round's generator; nested updates need their
    /// own invocation frame so they cannot replace an outer round's `r`.
    fn draw_visible(&mut self, weapon: u32, _state: &mut Weapon, _first: bool) -> f64 { self.draw(weapon) }
    fn legacy_visible(&mut self, weapon: u32, _state: &mut Weapon) -> f64 { self.legacy(weapon) }
    fn admit_visible(&mut self, weapon: u32, _state: &mut Weapon) -> Admission { self.admit(weapon) }
    /// A new press replaces its retained generator before any admission.
    fn salvo_started(&mut self, _weapon: u32, _state: &Weapon) {}
    /// The authority may retain a separately consumed seeded closure.
    /// Default hosts retain the original diagnostic event and value.
    fn seeded_visible(&mut self, _weapon: u32, _state: &mut Weapon, _first: bool, seed: f64, value: f64) -> f64 {
        self.seeded(seed, value); value
    }
    /// A weapon tick's input was refused where it entered (a time step or an aim value that is not a
    /// usable number). Every host counts it: a world on its battle fault counters, a prediction by
    /// refusing its command. There is no default, so no draw path can drop it silently.
    fn record_weapon_fault(&mut self, detail: &'static str);
}

/// `a < b` where `a` is a class's field (ToNumber; undefined is NaN).
#[inline]
fn lt(a: &Js, b: f64) -> bool {
    a.num() < b
}

impl Weapon {
    /// The class at the level it is at (`this.def`).
    #[inline]
    pub fn level<'d>(&self, class: &'d WeaponClass) -> &'d Level {
        &class.levels[self.level as usize]
    }

    /// `new Weapon(def, { player })`: its generator none
    /// (random), which the owner binds.
    pub fn create(def: DefId, defs: &WeaponDefs, player: bool) -> Weapon {
        let d = defs.class(def).base();
        let rounds = d.get(K::RoundsPerClip).num();
        let bottomless = !(rounds >= 1.0);
        let ammo = d.get(K::Ammo).num();
        let floor = if player { -d.get(K::SpreadThreshold).or(0.0) } else { 0.0 };
        Weapon {
            def,
            level: 0.0,
            admit_shot: false,
            deployed: false,
            firing: false,
            timer: 0.0,
            bottomless,
            per_shot: if bottomless { 0.0 } else { 1.0 / (rounds + 0.0001) },
            clip: 1.0,
            reserve: if ammo > 0.0 { ammo - 1.0 } else { f64::INFINITY },
            heat: 0.0,
            overheated: false,
            floor,
            kick: floor,
            random: false,
            spread_scale: 1.0,
            sniper_scale: 0.0,
            enhanced_floor: false,
            yaw_spread_override: None,
            wait: 0.0,
            reload_left: 0.0,
            throw_time: -1.0,
            released: false,
            hidden: false,
            charging: false,
            held: 0.0,
            charge: 1.0,
            limit: 1.0,
            pattern: 0.0,
            salvos_left: 0.0,
            salvo_wait: 0.0,
            salvo_seed: None,
            salvo_count: 0.0,
            lock_target_id: -1.0,
            lock_generation: -1.0,
            lock_elapsed: 0.0,
            lock_complete: false,
            melee: None,
        }
    }

    /// prepareMelee on one weapon: a melee weapon's clip is
    /// bottomless and its update is its swing's.
    pub fn prepare_melee(&mut self, class: &WeaponClass) {
        if class.base().kind!=WeaponBase::Melee {
            return;
        }
        self.bottomless = true;
        self.clip = 1.0;
        self.reserve = f64::INFINITY;
        self.melee = Some(Melee { time: -1.0, index: 0.0, active: false });
    }

    pub fn channel(&self, defs: &WeaponDefs) -> f64 {
        defs.class(self.def).base().get(K::Channel).num()
    }

    /// Whether `def.channel === c`.
    pub fn in_channel(&self, defs: &WeaponDefs, c: f64) -> bool {
        matches!(defs.class(self.def).base().get(K::Channel), Js::Num(x) if *x == c)
    }

    /// Thrown: grenades, dispensers' mines and power-ups, recon droids.
    pub fn thrown(&self, defs: &WeaponDefs) -> bool {
        defs.class(self.def).base().kind.thrown()
    }

    pub fn repair(&self, defs: &WeaponDefs) -> bool {
        defs.class(self.def).base().kind==WeaponBase::Repair
    }

    pub fn reloading(&self) -> bool {
        self.reload_left > 0.0
    }

    pub fn busy(&self) -> bool {
        self.throw_time >= 0.0 || self.firing || self.salvos_left > 0.0
    }

    pub fn can_shoot(&self) -> bool {
        self.bottomless || self.clip >= self.per_shot - 1e-6
    }

    pub fn empty(&self) -> bool {
        !self.can_shoot() && self.clip + self.reserve < self.per_shot - 1e-6
    }

    pub fn hand_empty(&self) -> bool {
        self.hidden
    }

    pub fn base_level(&mut self) {
        self.level = 0.0;
    }

    /// Whether every number of the weapon's state is finite: a reserve may be
    /// endless (+Infinity), and an absent spread override holds no number.
    pub fn numbers_finite(&self) -> bool {
        let finite = [
            self.level, self.timer, self.per_shot, self.clip, self.heat, self.kick,
            self.spread_scale, self.sniper_scale, self.wait, self.reload_left,
            self.throw_time, self.held, self.charge, self.pattern, self.salvos_left,
            self.salvo_wait, self.salvo_count, self.lock_target_id, self.lock_generation,
            self.lock_elapsed, self.limit, self.floor,
        ]
        .iter()
        .all(|n| n.is_finite());
        finite
            && (self.reserve.is_finite() || self.reserve == f64::INFINITY)
            && self.yaw_spread_override.is_none_or(f64::is_finite)
            && self.salvo_seed.is_none_or(f64::is_finite)
            && self.melee.as_ref().is_none_or(|m| m.time.is_finite() && m.index.is_finite())
    }

    /// deselect().
    pub fn deselect(&mut self) {
        self.deselect_for_family(bfe_family::GameFamily::Swbf1);
    }

    /// deselect() in a battle of `family`. A 2005 weapon put away in the
    /// middle of its reload keeps what it has done of it, and the reload goes
    /// on when it is taken out again (a 2004 weapon starts it over).
    pub fn deselect_for_family(&mut self, family: bfe_family::GameFamily) {
        self.clear_lock();
        if family != bfe_family::GameFamily::Swbf2 {
            self.reload_left = 0.0;
        }
        self.charging = false;
        self.held = 0.0;
        if !self.busy() {
            self.base_level();
        }
    }

    /// clearLock().
    pub fn clear_lock(&mut self) {
        self.lock_target_id = -1.0;
        self.lock_generation = -1.0;
        self.lock_elapsed = 0.0;
        self.lock_complete = false;
    }

    /// updateLock(dt, target): launcher state 4. `target`:
    /// the picked unit's id, generation and whether it lives, or none.
    pub fn update_lock(&mut self, class: &WeaponClass, dt: f64, target: Option<LockTarget>) {
        let d = self.level(class);
        let launcher = d.kind==WeaponBase::Launcher && d.missile;
        let Some(t) = target.filter(|t| launcher && t.alive) else {
            self.clear_lock();
            return;
        };
        if self.lock_target_id != t.id || self.lock_generation != t.generation {
            self.clear_lock();
            self.lock_target_id = t.id;
            self.lock_generation = t.generation;
        }
        if self.busy() || self.reloading() || self.wait > EPSILON {
            return;
        }
        let lock_time = d.get(K::LockTime);
        let duration = if lock_time.num() > 0.0 { lock_time.num() } else { d.get(K::MaxPressedTime).or(0.0) };
        self.lock_elapsed = js_min(duration, self.lock_elapsed + dt);
        self.lock_complete = duration > 0.0 && self.lock_elapsed >= duration - EPSILON;
    }

    /// What a 2004 weapon that is no launcher homes on: whatever its sight is on now, at once.
    pub fn aim_lock(&mut self, target: Option<LockTarget>) {
        self.clear_lock();
        if let Some(t) = target.filter(|t| t.alive) {
            self.lock_target_id = t.id;
            self.lock_generation = t.generation;
            self.lock_complete = true;
        }
    }

    /// startReload().
    pub fn start_reload(&mut self, class: &WeaponClass) -> bool {
        if self.bottomless || self.clip >= 1.0 || self.reloading() {
            return false;
        }
        if self.clip + self.reserve < self.per_shot - 1e-6 {
            return false;
        }
        self.reserve += self.clip;
        self.clip = 0.0;
        self.reload_left = js_max(self.level(class).get(K::ReloadTime).num(), 0.01);
        self.limit = self.reload_left;
        true
    }

    /// spread(stick, posture, zoomed): degrees per axis.
    pub fn spread(&self, class: &WeaponClass, stick: f64, posture: Option<Posture>, zoomed: bool) -> [f64; 2] {
        let d = self.level(class);
        let (still_k, aim_k, move_k) = match posture {
            Some(Posture::Crouch) => (K::CrouchStillSpread, K::CrouchAimSpread, K::CrouchMoveSpread),
            Some(Posture::Prone) => (K::ProneStillSpread, K::ProneAimSpread, K::ProneMoveSpread),
            _ => (K::StandStillSpread, K::StandAimSpread, K::StandMoveSpread),
        };
        let still = if zoomed {
            let aimed = d.get(aim_k);
            if aimed.is_nullish() {
                d.get(still_k)
            } else {
                aimed
            }
        } else {
            d.get(still_k)
        };
        let mv = d.get(move_k).nn(0.0);
        let s = still.nn(0.0);
        let pose = s + (mv - s) * js_min(stick, 1.0);
        let kick = js_max(self.kick, 0.0);
        let yaw = match self.yaw_spread_override {
            Some(v) => v,
            None => d.get(K::YawSpread).or(0.0),
        };
        [kick + pose + yaw, kick + pose + d.get(K::PitchSpread).or(0.0)]
    }

    /// climb(most): up through the charge levels the held
    /// time has passed.
    fn climb(&mut self, class: &WeaponClass, most: f64) {
        let mut level = self.level as usize;
        while level + 1 < class.levels.len() && lt(class.levels[level + 1].get(K::At), self.held / most) {
            level += 1;
        }
        self.level = level as f64;
    }

    /// The press's seeded generator's number `n` (from 0: salvoRandom(),
    /// seededRandom(salvoSeed) drawn n + 1 times).
    fn seeded_draw(seed: f64, n: f64) -> (f64, f64) {
        let seed = jsrt::conv::to_uint32(seed) as f64;
        let mut m = Mulberry32::new(seed);
        let mut v = 0.0;
        for _ in 0..=(n as u64) {
            v = m.next_f64();
        }
        (seed, v)
    }

    /// The `k`th of a round's four draws: its press's (salvoCount was
    /// counted on by four as the round began), else its generator's.
    fn salvo_draw(&mut self, index: u32, k: f64, seed: Option<f64>, start: f64, draws: &mut dyn WeaponDraws) -> f64 {
        if let Some(seed) = seed {
            let (seed, value) = Self::seeded_draw(seed, start + k);
            draws.seeded_visible(index, self, k == 0.0, seed, value)
        } else {
            draws.draw_visible(index, self, k == 0.0)
        }
    }

    /// shoot(shots, aim): a salvo: the ammo spent, the heat,
    /// each round's offsets, then the kick.
    fn shoot(&mut self, index: u32, class: &WeaponClass, aim: &Aim, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        let d = self.level(class);
        let count = js_max(d.get(K::ShotsPerSalvo).or(1.0), 1.0);
        let [yaw, pitch] = self.spread(class, aim.stick, aim.posture, aim.zoomed);
        let pattern = d.get(K::ShotPatternPitchYaw);
        let length = pattern.len() as f64;
        let entries = if pattern.len() > 0 { js_min(d.get(K::ShotPatternCount).or(length), length) } else { 0.0 };
        let first = if entries != 0.0 { length - entries } else { 0.0 };
        let target_id = if self.lock_complete { self.lock_target_id } else { -1.0 };
        let target_generation = self.lock_generation;
        let before = out.len();
        let mut i = 0.0;
        while i < count && self.can_shoot() {
            let admission = if self.admit_shot { draws.admit_visible(index, self) } else { Admission::Yes };
            if admission == Admission::No {
                break;
            }
            let admitted = match admission {
                Admission::Token(t) => Some(t),
                _ => None,
            };
            if !self.bottomless {
                self.clip = js_max(self.clip - self.per_shot, 0.0);
            }
            self.heat += d.get(K::HeatPerShot).or(0.0);
            let (mut down, mut aside) = (0.0, 0.0);
            if entries != 0.0 {
                let entry = pattern.at((first + jsrt::conv::js_mod(self.pattern, entries)) as usize);
                down = entry.at(0).num();
                aside = entry.at(1).num();
                self.pattern = jsrt::conv::js_mod(self.pattern + 1.0, entries);
            }
            // JavaScript retains `r` for all four draws of this round.
            // A callback can re-enter and replace the weapon's generator.
            let seed = self.salvo_seed;
            let start = self.salvo_count;
            if seed.is_some() || self.random {
                // A press's seeded draws or the AI's generator, in the
                // original game's order: pitch, then yaw.
                if seed.is_some() {
                    self.salvo_count += 4.0;
                }
                let a = self.salvo_draw(index, 0.0, seed, start, draws);
                let tipped = a - self.salvo_draw(index, 1.0, seed, start, draws);
                let b = self.salvo_draw(index, 2.0, seed, start, draws);
                let turned = b - self.salvo_draw(index, 3.0, seed, start, draws);
                out.push(Shot { weapon: index, kind: ShotKind::Round { yaw: (aside + yaw * turned) * DEG, pitch: (-down + pitch * tipped) * DEG, charge: self.charge, target_id, target_generation, admission: admitted } });
                i += 1.0;
                continue;
            }
            let a = draws.legacy_visible(index, self);
            let turned = a - draws.legacy_visible(index, self);
            let shot_yaw = (aside + yaw * turned) * DEG;
            let b = draws.legacy_visible(index, self);
            let tipped = b - draws.legacy_visible(index, self);
            out.push(Shot { weapon: index, kind: ShotKind::Round { yaw: shot_yaw, pitch: (-down + pitch * tipped) * DEG, charge: self.charge, target_id, target_generation, admission: admitted } });
            i += 1.0;
        }
        if self.admit_shot && out.len() == before {
            return;
        }
        self.kick = js_min(self.kick + d.get(K::SpreadPerShot).or(0.0) * self.spread_scale, d.get(K::SpreadLimit).nn(f64::INFINITY));
    }

    /// startBurst(shots, aim, seed).
    fn start_burst(&mut self, index: u32, class: &WeaponClass, aim: &Aim, seed: Option<f64>, swbf2: bool, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        self.salvo_seed = seed;
        self.salvo_count = 0.0;
        draws.salvo_started(index, self);
        let d = self.level(class);
        self.salvos_left = js_max(1.0, jsrt::conv::js_floor(d.get(K::SalvoCount).or(1.0)));
        self.salvo_wait = js_max(0.0, d.get(K::InitialSalvoDelay).or(0.0));
        self.limit = d.get(K::ShotDelay).or(0.0);
        self.salvo_step(index, class, aim, false, swbf2, draws, out);
    }

    /// salvoStep(shots, aim, cooldown).
    fn salvo_step(&mut self, index: u32, class: &WeaponClass, aim: &Aim, cooldown: bool, swbf2: bool, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        while self.salvos_left > 0.0 && self.salvo_wait <= EPSILON {
            if !self.can_shoot() {
                self.salvos_left = 0.0;
                break;
            }
            self.shoot(index, class, aim, draws, out);
            self.salvos_left -= 1.0;
            self.salvo_wait += js_max(0.0, self.level(class).get(K::SalvoDelay).or(0.0));
        }
        if self.salvos_left == 0.0 {
            let d = self.level(class);
            if cooldown {
                let trailing = if swbf2 { 0.0 } else { self.salvo_wait };
                self.wait = js_max(self.wait, trailing + d.get(K::ShotDelay).or(0.0));
            }
            if d.kind==WeaponBase::Launcher && !matches!(d.get(K::ClearLockOnFire), Js::Num(x) if *x == 0.0) {
                self.lock_elapsed = 0.0;
                self.lock_complete = false;
            }
        }
    }

    /// How long a throw keeps the weapon busy, from the press, by the 2004
    /// game's rules. A grenade waits InitialSalvoDelay to let go and its
    /// ShotDelay more. A dispenser, and a recon droid's remote (which throws
    /// the way a dispenser does), counts its ShotDelay from the press as
    /// well, so it is busy for the longer of the two, and that ShotDelay is
    /// never under 0.01 s. A dispenser that lets go at once is still busy for
    /// a tick after the item leaves, which is what starts the thrower's toss.
    fn throw_length(d: &Level) -> f64 {
        let initial = d.get(K::InitialSalvoDelay).num();
        let shot_delay = d.get(K::ShotDelay).num();
        if matches!(d.kind, WeaponBase::Dispenser | WeaponBase::Remote) {
            js_max(initial, js_max(shot_delay, 0.01))
        } else {
            initial + shot_delay
        }
    }

    fn throw_length_for_family(swbf2: bool, d: &Level) -> f64 {
        if !swbf2 {
            return Self::throw_length(d);
        }
        let initial = d.get(K::InitialSalvoDelay).num();
        let shot_delay = d.get(K::ShotDelay).num();
        if matches!(d.kind, WeaponBase::Dispenser | WeaponBase::Detonator | WeaponBase::Remote) {
            js_max(initial, js_max(shot_delay, 0.01))
        } else {
            initial + shot_delay
        }
    }

    /// startThrow(shots, aim).
    fn start_throw(&mut self, index: u32, class: &WeaponClass, swbf2: bool, aim: &Aim, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        let d = self.level(class);
        self.throw_time = 0.0;
        self.released = false;
        self.wait = Self::throw_length_for_family(swbf2, d);
        self.limit = d.get(K::ShotDelay).or(0.0);
        self.throw_step(index, class, swbf2, aim, draws, out);
    }

    /// throwStep(shots, aim).
    fn throw_step(&mut self, index: u32, class: &WeaponClass, swbf2: bool, aim: &Aim, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        let d = self.level(class);
        // The throw's clock adds a tick's time each tick: a 2005 throw lets go
        // on the tick its wind-up is over (a 0.25 s one on the fifteenth), not
        // one tick later for the rounding of those additions.
        let rounding = if swbf2 { EPSILON } else { 0.0 };
        let initial = d.get(K::InitialSalvoDelay).num() - rounding;
        let length = Self::throw_length_for_family(swbf2, d) - rounding;
        let hide = !matches!(d.get(K::HideOnFire), Js::Num(x) if *x == 0.0);
        if !self.released && self.throw_time >= initial {
            let before = out.len();
            self.shoot(index, class, aim, draws, out);
            if self.admit_shot && out.len() == before {
                self.throw_time = -1.0;
                self.wait = 0.0;
                self.hidden = false;
                self.base_level();
                draws.level_written(index, self.level);
                return;
            }
            self.released = true;
            self.hidden = hide;
        }
        if self.throw_time >= length {
            self.throw_time = -1.0;
            if self.can_shoot() {
                self.hidden = false;
            }
            self.base_level();
            draws.level_written(index, self.level);
        }
    }

    /// update(dt, selected, trigger, reload, aim): one tick;
    /// the shots fired go to `out`. A melee weapon's update is its swing's.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, index: u32, class: &WeaponClass, dt: f64, selected: bool, trigger: &Trigger, reload: bool, aim: &Aim, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        self.update_for_family(index, class, bfe_family::GameFamily::Swbf1, dt, selected, trigger, reload, aim, draws, out);
    }

    /// Family-aware weapon tick: Battlefront II starts `ShotDelay` immediately
    /// after the last round of a multi-shot salvo rather than adding a trailing
    /// `SalvoDelay`.
    #[allow(clippy::too_many_arguments)]
    pub fn update_for_family(&mut self, index: u32, class: &WeaponClass, family: bfe_family::GameFamily, dt: f64, selected: bool, trigger: &Trigger, reload: bool, aim: &Aim, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        // The tick's own inputs are checked where they enter, and each refusal is counted by the host.
        // Weapon data is validated at load, so with these inputs sound the tick keeps every number.
        if !dt.is_finite() || dt < 0.0 {
            draws.record_weapon_fault("weapon tick time step is not a finite non-negative number");
            return;
        }
        let mut aim = *aim;
        if !aim.stick.is_finite() {
            draws.record_weapon_fault("weapon aim stick is not a finite number");
            aim.stick = 0.0;
        }
        let mut trigger = *trigger;
        if !trigger.late.is_finite() {
            draws.record_weapon_fault("weapon trigger lateness is not a finite number");
            trigger.late = 0.0;
        }
        if trigger.seed.is_some_and(|seed| !seed.is_finite()) {
            draws.record_weapon_fault("weapon trigger spread seed is not a finite number");
            trigger.seed = None;
        }
        self.update_for_family_inner(index, class, family, dt, selected, &trigger, reload, &aim, draws, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn update_for_family_inner(&mut self, index: u32, class: &WeaponClass, family: bfe_family::GameFamily, dt: f64, selected: bool, trigger: &Trigger, reload: bool, aim: &Aim, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        let swbf2 = family == bfe_family::GameFamily::Swbf2;
        if self.melee.is_some() {
            self.melee_update(index, class, dt, selected, trigger, draws, out);
            return;
        }
        let d = self.level(class);
        let heat_recover = d.get(K::HeatRecoverRate).or(0.0);
        let heat_threshold = d.get(K::HeatThreshold).nn(1.0);
        let spread_recover = d.get(K::SpreadRecoverRate).or(0.0);
        let shot_delay = d.get(K::ShotDelay).clone();
        let warm_up_time = if swbf2 { js_max(d.get(K::WarmUpTime).or(0.0), 0.0) } else { 0.0 };
        let cool_down_rate = if warm_up_time > 0.0 {
            let cool = d.get(K::CoolDownTime).or(0.0);
            if cool > 0.0 { warm_up_time / cool } else { 1.0 }
        } else {
            0.0
        };
        if self.heat >= 1.0 {
            self.overheated = true;
        }
        self.heat = js_max(self.heat - heat_recover * dt, 0.0);
        if self.overheated && self.heat <= heat_threshold {
            self.overheated = false;
        }
        self.kick = js_max(self.kick - spread_recover * dt, self.floor);
        self.wait -= dt;
        if !selected {
            self.clear_lock();
            self.salvos_left = 0.0;
            if self.wait < 0.0 {
                self.wait = 0.0;
            }
            if warm_up_time > 0.0 {
                self.timer = js_max(0.0, self.timer - cool_down_rate * dt);
            }
            self.firing = false;
            return;
        }

        if self.salvos_left > 0.0 {
            self.salvo_wait -= dt;
            self.salvo_step(index, class, aim, true, swbf2, draws, out);
            return;
        }

        if self.repair_of(class) {
            let can = trigger.held && !self.overheated && aim.repair_target;
            if self.firing {
                self.timer += dt;
            } else if can {
                self.firing = true;
                self.timer = 0.0;
                out.push(Shot { weapon: index, kind: ShotKind::Repair });
            }
            while self.firing && self.timer >= shot_delay.num() {
                if can {
                    self.timer -= shot_delay.num();
                    out.push(Shot { weapon: index, kind: ShotKind::Repair });
                } else {
                    self.firing = false;
                }
            }
            return;
        }

        if self.throw_time >= 0.0 {
            self.throw_time += dt;
            self.throw_step(index, class, swbf2, aim, draws, out);
            return;
        }

        if self.reloading() {
            self.reload_left -= dt;
            // As a throw's clock (`throw_step`): a 2005 reload ends on the tick
            // its time is up, not a tick later for the rounding of the steps.
            let reloaded = self.reload_left <= if swbf2 { EPSILON } else { 0.0 };
            if reloaded {
                self.reload_left = 0.0;
                let take = js_min(1.0, self.reserve);
                self.clip = take;
                self.reserve -= take;
                self.hidden = false;
            }
            if self.wait < 0.0 {
                self.wait = 0.0;
            }
            if warm_up_time > 0.0 {
                self.timer = js_max(0.0, self.timer - cool_down_rate * dt);
            }
            // The 2005 game answers a trigger held at the reload's end in that
            // same frame (a 2004 weapon keeps the released rule).
            if !(swbf2 && reloaded) {
                return;
            }
        }
        if !self.can_shoot() || (reload && self.clip < 1.0 && self.reserve >= self.per_shot) {
            self.start_reload(class);
            if self.wait < 0.0 {
                self.wait = 0.0;
            }
            if warm_up_time > 0.0 {
                self.timer = js_max(0.0, self.timer - cool_down_rate * dt);
            }
            return;
        }

        let single = d.get(K::TriggerSingle).num() > 0.0;
        let most = class.base().get(K::MaxPressedTime).or(0.0);
        let thrown=class.base().kind.thrown();
        if most > 0.0 {
            if self.charging {
                if trigger.held {
                    self.held = js_min(self.held + dt, most);
                    self.climb(class, most);
                    draws.level_written(index, self.level);
                    return;
                }
                // Let go: fire at the charge reached.
                self.charging = false;
                self.charge = self.held / most;
                self.held = 0.0;
                if thrown {
                    self.start_throw(index, class, swbf2, aim, draws, out);
                } else {
                    self.start_burst(index, class, aim, None, swbf2, draws, out);
                    // A class with no ShotDelay waits for none (see the single press below).
                    self.wait = self.level(class).get(K::ShotDelay).or(0.0);
                }
                return;
            }
            if !self.busy() {
                self.base_level();
                draws.level_written(index, self.level);
            }
            // A 2005 detpack's throw starts with a press: the press that sets
            // off the packs already out is spent on that, and holding the
            // button after it throws nothing (the original's detonation
            // click throws no second pack).
            let detpack = class.base().kind == WeaponBase::Detonator && class.base().get(K::TriggerAll).truthy();
            if (if detpack { trigger.pressed } else { trigger.held }) && self.wait <= EPSILON && !self.overheated {
                self.charging = true;
                self.limit = most;
                self.held = js_min(dt, most);
                self.climb(class, most);
                draws.level_written(index, self.level);
            }
            if self.wait < 0.0 {
                self.wait = 0.0;
            }
            return;
        }
        if thrown {
            if trigger.pressed && self.wait <= EPSILON && !self.deployed {
                self.charge = 1.0;
                self.start_throw(index, class, swbf2, aim, draws, out);
            }
            return;
        }
        if self.overheated {
            if self.wait < 0.0 {
                self.wait = 0.0;
            }
            if warm_up_time > 0.0 {
                self.timer = js_max(0.0, self.timer - cool_down_rate * dt);
            }
            return;
        }
        if warm_up_time > 0.0 {
            if trigger.held {
                self.timer = js_min(warm_up_time, self.timer + dt);
                if self.timer < warm_up_time - EPSILON {
                    if self.wait < 0.0 {
                        self.wait = 0.0;
                    }
                    return;
                }
            } else {
                self.timer = js_max(0.0, self.timer - cool_down_rate * dt);
                if self.wait < 0.0 {
                    self.wait = 0.0;
                }
                return;
            }
        }
        if single {
            if trigger.pressed && self.wait <= EPSILON {
                self.start_burst(index, class, aim, trigger.seed, swbf2, draws, out);
                let late = if trigger.late.is_finite() && trigger.late != 0.0 { trigger.late } else { 0.0 };
                // A class with no ShotDelay (the 2005 stealth field, whose class has no such
                // setting: its press toggles) waits for none. Undefined made the wait not a
                // number: the weapon never fired again and no update could carry it.
                self.wait = shot_delay.or(0.0) - js_min(late, shot_delay.or(0.0) * 0.5);
            }
        } else if trigger.held {
            if trigger.pressed && self.wait < 0.0 {
                self.wait = 0.0;
            }
            // Only the press's own cycle has its seed; held repeats draw as before.
            let mut seed = if trigger.pressed { trigger.seed } else { None };
            while self.wait <= EPSILON && self.can_shoot() {
                self.start_burst(index, class, aim, seed, swbf2, draws, out);
                seed = None;
                self.wait += js_max(shot_delay.or(0.0), EPSILON);
                if self.salvos_left > 0.0 || !(shot_delay.num() > 0.0) {
                    break;
                }
            }
        }
        if self.wait < 0.0 {
            self.wait = 0.0;
        }
    }

    fn repair_of(&self, class: &WeaponClass) -> bool {
        class.base().kind==WeaponBase::Repair
    }

    /// MeleeSwing.update(dt, selected, trigger): a press
    /// starts a swing; holding and presses during it do nothing. The entry
    /// update sets the time to zero without advancing it; the hit lands
    /// when old <= hit < old + dt; the swing ends strictly past its length.
    fn melee_update(&mut self, index: u32, class: &WeaponClass, dt: f64, selected: bool, trigger: &Trigger, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        let d = self.level(class);
        let swings = d.swings.entries();
        let mut m = self.melee.clone().expect("a melee weapon's swing");
        if m.active && m.time > swings[m.index as usize].duration {
            m.active = false;
            self.firing = false;
            out.push(Shot { weapon: index, kind: ShotKind::MeleeEnd });
        }
        if !m.active && selected && trigger.pressed {
            self.melee = Some(m);
            let r = if self.random { draws.draw_visible(index, self, true) } else { draws.legacy_visible(index, self) };
            m = self.melee.clone().expect("a melee weapon's swing");
            let n = swings.len() as f64;
            m.index = js_max(0.0, js_min(n - 1.0, js_trunc(r * n - 0.001)));
            m.active = true;
            m.time = -1.0;
            self.firing = true;
            out.push(Shot { weapon: index, kind: ShotKind::MeleeStart { swing: m.index + 1.0 } });
        }
        if m.active {
            if m.time < 0.0 {
                m.time = 0.0;
            } else {
                let before = m.time;
                m.time += js_max(dt, 0.0);
                let hit = swings[m.index as usize].hit;
                if before <= hit && hit < m.time {
                    out.push(Shot { weapon: index, kind: ShotKind::MeleeHit });
                }
            }
        }
        self.melee = Some(m);
    }
}

/// What a lock is on (a unit's id, generation and whether it lives).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockTarget {
    pub id: f64,
    pub generation: f64,
    pub alive: bool,
}

/// seatWeaponPolicy(weapon, human, random): a seat's weapon
/// as its occupant fires it.
pub fn seat_weapon_policy(w: &mut Weapon, defs: &WeaponDefs, human: bool, random: bool) {
    w.floor = if human { -defs.class(w.def).level_of(w).get(K::SpreadThreshold).or(0.0) } else { 0.0 };
    if w.kick < w.floor {
        w.kick = w.floor;
    }
    w.spread_scale = 1.0;
    w.sniper_scale = 0.0;
    w.yaw_spread_override = None;
    w.random = random;
}

impl WeaponClass {
    /// The level a weapon of this class is at.
    pub fn level_of(&self, w: &Weapon) -> &Level {
        &self.levels[w.level as usize]
    }
}

/// An arsenal's two channels (Arsenal): its weapons, in
/// order, and each channel's selection (an index among that channel's).
pub struct Arsenal<'a> {
    pub weapons: &'a mut [Weapon],
    pub selected: &'a mut [f64; 2],
}

/// The input an arsenal's update reads (combat-weapon-input.js
/// readWeaponInput, with each press's seed and lateness).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ArsenalInput {
    pub primary: Trigger,
    pub secondary: Trigger,
    pub reload: bool,
}

/// `new Arsenal(loadout, { player })` with prepareMelee: its weapons.
pub fn arm(loadout: &[DefId], defs: &WeaponDefs, player: bool) -> Vec<Weapon> {
    let mut weapons = Vec::with_capacity(loadout.len());
    arm_into(loadout,defs,player,&mut weapons);
    weapons
}

/// Arsenal's constructor resets every weapon, including its prepared melee
/// state. World-owned recon reuses the slot's storage when launching again.
pub fn arm_into(loadout: &[DefId], defs: &WeaponDefs, player: bool, weapons: &mut Vec<Weapon>) {
    weapons.clear();
    for &def in loadout {
        let mut weapon = Weapon::create(def,defs,player);
        weapon.prepare_melee(defs.class(def));
        weapons.push(weapon);
    }
}

impl Arsenal<'_> {
    /// The weapons of a channel (`channels[c]`): their places, in order.
    pub fn channel(&self, defs: &WeaponDefs, c: usize) -> Vec<usize> {
        (0..self.weapons.len()).filter(|&i| self.weapons[i].in_channel(defs, c as f64)).collect()
    }

    /// current(channel): the selected weapon's place.
    pub fn current(&self, defs: &WeaponDefs, c: usize) -> Option<usize> {
        let selected = self.selected[c];
        if !(selected >= 0.0 && selected.fract() == 0.0) { return None; }
        let mut index = 0;
        for i in 0..self.weapons.len() {
            if !self.weapons[i].in_channel(defs, c as f64) { continue; }
            if index as f64 == selected { return Some(i); }
            index += 1;
        }
        None
    }

    /// next(channel, direction).
    pub fn next(&mut self, defs: &WeaponDefs, c: usize, direction: f64) -> bool {
        self.next_for_family(defs, bfe_family::GameFamily::Swbf1, c, direction)
    }

    /// next(channel, direction) in a battle of `family` (`Weapon::deselect_for_family`).
    pub fn next_for_family(&mut self, defs: &WeaponDefs, family: bfe_family::GameFamily, c: usize, direction: f64) -> bool {
        let Some(next) = self.switched(defs, c, direction) else { return false };
        if let Some(old) = self.current(defs, c) {
            self.weapons[old].deselect_for_family(family);
        }
        self.selected[c] = next;
        true
    }

    /// The selection a switch of `direction` on channel `c` would make: none with
    /// fewer than two weapons on the channel or the one in hand busy. The battle's
    /// switch, the player's own prediction and the ability dispatch (which settles
    /// a tick's switch before it is made) all take it from here.
    pub fn switched(&self, defs: &WeaponDefs, c: usize, direction: f64) -> Option<f64> {
        let count = self.weapons.iter().filter(|w| w.in_channel(defs, c as f64)).count();
        if count < 2 { return None; }
        if self.current(defs, c).is_some_and(|old| self.weapons[old].busy()) { return None; }
        let n = count as f64;
        Some(jsrt::conv::js_mod(self.selected[c] + direction + n, n))
    }

    /// update(dt, input, aim): every weapon's tick, the
    /// selected ones' triggers given (only one channel fires at a time).
    pub fn update(&mut self, defs: &WeaponDefs, dt: f64, input: &ArsenalInput, aim: &Aim, blocked: bool, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) {
        self.update_for_family(defs, bfe_family::GameFamily::Swbf1, dt, input, aim, blocked, draws, out);
    }

    /// Every weapon's tick, as `update`, for a battle of `family`. Returns, for
    /// each channel, whether its weapon spent the trigger's press this tick:
    /// fired or began a throw on it. A press none of them spent (the weapon
    /// reloading or still waiting, the soldier unable to fire, a charge, which
    /// lets go at the release) is the caller's to keep or let go.
    #[allow(clippy::too_many_arguments)]
    pub fn update_for_family(&mut self, defs: &WeaponDefs, family: bfe_family::GameFamily, dt: f64, input: &ArsenalInput, aim: &Aim, blocked: bool, draws: &mut dyn WeaponDraws, out: &mut Vec<Shot>) -> [bool; 2] {
        let primary = self.current(defs, 0);
        let secondary = self.current(defs, 1);
        let swbf2 = family == bfe_family::GameFamily::Swbf2;
        // A 2005 weapon in hand whose soldier may not fire stops what it was
        // doing, as the game's weapon stops when its soldier's state forbids
        // firing: a charge ends with nothing thrown, and the rounds of a shot
        // still in its wind-up (or the rest of a salvo) are not fired.
        if blocked && swbf2 {
            for i in [primary, secondary].into_iter().flatten() {
                let thrown = self.weapons[i].thrown(defs);
                let w = &mut self.weapons[i];
                if w.charging {
                    w.charging = false;
                    w.held = 0.0;
                    w.base_level();
                    draws.level_written(i as u32, w.level);
                }
                if w.salvos_left > 0.0 && !thrown {
                    w.salvos_left = 0.0;
                }
            }
        }
        let none = Trigger::default();
        // A 2005 secondary press its weapon cannot take yet (still reloading
        // or waiting, or charging) leaves the gun in hand free: the press only
        // waits.
        let takes = |w: &Weapon| !swbf2 || (!w.reloading() && w.wait <= EPSILON && !w.charging);
        let second_busy = match secondary {
            Some(s) => self.weapons[s].busy() || (input.secondary.pressed && !self.weapons[s].empty() && takes(&self.weapons[s])),
            None => false,
        };
        let mut spent = [false; 2];
        for i in 0..self.weapons.len() {
            let mut trigger = none;
            let mut channel = None;
            if !blocked && Some(i) == secondary {
                trigger = input.secondary;
                channel = Some(1);
            }
            if !blocked && Some(i) == primary && !second_busy {
                trigger = input.primary;
                channel = Some(0);
            }
            let selected = Some(i) == primary || Some(i) == secondary;
            let reload = Some(i) == primary && input.reload;
            let class = defs.class(self.weapons[i].def);
            let w = &self.weapons[i];
            let (salvos, throw_time, rounds) = (w.salvos_left, w.throw_time, out.len());
            self.weapons[i].update_for_family(i as u32, class, family, dt, selected, &trigger, reload, aim, draws, out);
            // A charge spends nothing: the game marks a trigger spent only on
            // a single shot's pull, so the button still down after a charge
            // was put away is the next weapon's press.
            if let (Some(c), true) = (channel, trigger.pressed) {
                let w = &self.weapons[i];
                spent[c] |= out.len() > rounds || (w.salvos_left > 0.0 && salvos <= 0.0) || (w.throw_time >= 0.0 && throw_time < 0.0);
            }
        }
        spent
    }
}

/// Arsenal.select, shared by native AI and the unit command boundary.
pub fn select(c: &mut crate::gen::Combat, defs: &WeaponDefs, i: usize) -> bool {
    if i >= c.weapons.len() {
        return false;
    }
    let channel = crate::store::word_u32(c.weapons[i].channel(defs)) as usize;
    let arsenal = Arsenal { weapons: &mut c.weapons, selected: &mut c.selected };
    let mut at = 0;
    for w in &arsenal.weapons[..i] { if w.in_channel(defs, channel as f64) { at += 1; } }
    if !arsenal.weapons[i].in_channel(defs, channel as f64) { return false; }
    let old = arsenal.current(defs, channel);
    if old == Some(i) {
        return true;
    }
    if let Some(o) = old {
        if c.weapons[o].busy() {
            return false;
        }
        c.weapons[o].deselect();
    }
    c.selected[channel] = at as f64;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::defs::JsObj;
    use std::rc::Rc;

    struct Draws;
    impl WeaponDraws for Draws {
        fn draw(&mut self, _: u32) -> f64 { 0.5 }
        fn legacy(&mut self, _: u32) -> f64 { 0.5 }
        fn seeded(&mut self, _: f64, _: f64) {}
        fn admit(&mut self, _: u32) -> Admission { Admission::Yes }
        fn record_weapon_fault(&mut self, detail: &'static str) { panic!("weapon input fault: {detail}") }
    }

    /// The ticks at 60 Hz from a tap of the trigger until the thrown thing
    /// leaves the hand, and until the weapon is no longer busy.
    fn throw_ticks(base: &str, initial: f64, shot_delay: f64) -> (usize, usize) {
        let fields = [("base", Js::Str(base.into())), ("InitialSalvoDelay", Js::Num(initial)), ("ShotDelay", Js::Num(shot_delay)),
            ("RoundsPerClip", Js::Num(1.0)), ("ammo", Js::Num(4.0)), ("ReloadTime", Js::Num(1.0)), ("TriggerSingle", Js::Num(1.0))];
        let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new(Rc::new(JsObj { fields, def: None })));
        let class = defs.class(DefId(0));
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let (mut out, mut left, mut idle) = (Vec::new(), None, None);
        for tick in 0..300 {
            let trigger = Trigger { held: tick == 0, pressed: tick == 0, seed: None, late: 0.0 };
            weapon.update(0, class, 1.0 / 60.0, true, &trigger, false, &aim, &mut Draws, &mut out);
            if left.is_none() && !out.is_empty() { left = Some(tick); }
            if idle.is_none() && !weapon.busy() { idle = Some(tick); }
        }
        (left.expect("a throw"), idle.expect("an end to the throw"))
    }

    #[test]
    fn a_single_press_weapon_without_a_shot_delay_keeps_a_number_and_fires_again() {
        // The 2005 stealth field as the data gives it: a single-press weapon with heat, no
        // clip and no ShotDelay at all. Its wait stays a number, and every press while it is
        // cool fires.
        let fields = [("base", Js::Str("invisibility".into())), ("TriggerSingle", Js::Num(1.0)), ("HeatPerShot", Js::Num(0.0)),
            ("HeatRecoverRate", Js::Num(1.0)), ("HeatThreshold", Js::Num(0.01)), ("InitialSalvoDelay", Js::Num(0.3)), ("ammo", Js::Num(0.0))];
        let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None })));
        let class = defs.class(DefId(0));
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let mut out = Vec::new();
        for tick in 0..120 {
            let pressed = tick % 40 == 0;
            let trigger = Trigger { held: pressed, pressed, seed: None, late: 0.0 };
            weapon.update_for_family(0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true, &trigger, false, &aim, &mut Draws, &mut out);
            assert!(weapon.wait.is_finite() && weapon.salvo_wait.is_finite(), "tick {tick}: wait {} salvo {}", weapon.wait, weapon.salvo_wait);
        }
        assert_eq!(out.len(), 3, "one round for each of three presses");
    }

    /// The 2005 rocket launcher as its data gives it (one round a clip, a 4 s
    /// reload, a 0.25 s wind-up) on the primary channel, and a mine dispenser
    /// on the secondary.
    fn launcher_and_mines() -> WeaponDefs {
        let class = |fields: Vec<(&str, Js)>| {
            let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
            WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None }))
        };
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), class(vec![("base", Js::Str("launcher".into())), ("channel", Js::Num(0.0)), ("TriggerSingle", Js::Num(1.0)),
            ("InitialSalvoDelay", Js::Num(0.25)), ("ShotDelay", Js::Num(0.0)), ("RoundsPerClip", Js::Num(1.0)), ("ReloadTime", Js::Num(4.0)),
            ("ammo", Js::Num(8.0))]));
        defs.set(DefId(1), class(vec![("base", Js::Str("dispenser".into())), ("channel", Js::Num(1.0)), ("InitialSalvoDelay", Js::Num(0.5)),
            ("ShotDelay", Js::Num(0.0)), ("RoundsPerClip", Js::Num(1.0)), ("ReloadTime", Js::Num(1.25)), ("ammo", Js::Num(4.0))]));
        defs
    }

    // The arsenal says which channel's press its weapon spent: the rocket launcher's press when it
    // starts its wind-up, never one it cannot take yet (reloading, or the soldier's guns held). And a
    // 2005 trigger held as the reload ends is answered on that same tick, as the game's weapon takes
    // a held trigger in the frame its reload ends.
    #[test]
    fn a_2005_launcher_spends_the_press_it_takes_and_answers_a_trigger_held_at_its_reloads_end() {
        let defs = launcher_and_mines();
        let family = bfe_family::GameFamily::Swbf2;
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let mut weapons = vec![Weapon::create(DefId(0), &defs, true), Weapon::create(DefId(1), &defs, true)];
        let mut selected = [0.0, 0.0];
        let press = Trigger { held: true, pressed: true, seed: None, late: 0.0 };
        let input = |primary: Trigger| ArsenalInput { primary, secondary: Trigger::default(), reload: false };
        let mut out = Vec::new();
        let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
        // Guns held: nothing spends the press.
        assert_eq!(arsenal.update_for_family(&defs, family, 1.0 / 60.0, &input(press), &aim, true, &mut Draws, &mut out), [false, false]);
        // The press starts the wind-up: spent; the round leaves 15 ticks later.
        assert_eq!(arsenal.update_for_family(&defs, family, 1.0 / 60.0, &input(press), &aim, false, &mut Draws, &mut out), [true, false]);
        let mut left = None;
        for tick in 1..40 {
            arsenal.update_for_family(&defs, family, 1.0 / 60.0, &input(Trigger::default()), &aim, false, &mut Draws, &mut out);
            if left.is_none() && !out.is_empty() { left = Some(tick); }
        }
        assert_eq!(left, Some(15));
        // Reloading: a press is not spent.
        assert!(arsenal.weapons[0].reloading());
        assert_eq!(arsenal.update_for_family(&defs, family, 1.0 / 60.0, &input(press), &aim, false, &mut Draws, &mut out), [false, false]);
        // The trigger is held through the reload's end: the wind-up starts on the very tick the clip fills.
        let mut started = None;
        for tick in 0..300 {
            let reloading = arsenal.weapons[0].reloading();
            let spent = arsenal.update_for_family(&defs, family, 1.0 / 60.0, &input(press), &aim, false, &mut Draws, &mut out);
            if reloading && !arsenal.weapons[0].reloading() {
                started = Some((tick, spent, arsenal.weapons[0].salvos_left));
                break;
            }
        }
        let (_, spent, salvos) = started.expect("the reload ends");
        assert_eq!((spent, salvos), ([true, false], 1.0), "the held trigger is answered as the reload ends");
    }

    // A 2005 launcher put away half way through its reload and taken out again finishes that reload,
    // as the game keeps a put away weapon's reload where it was; a 2004 one starts it over.
    #[test]
    fn a_2005_reload_put_away_goes_on_where_it_was() {
        let defs = {
            let class = |fields: Vec<(&str, Js)>| {
                let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
                WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None }))
            };
            let mut defs = WeaponDefs::default();
            defs.set(DefId(0), class(vec![("base", Js::Str("launcher".into())), ("channel", Js::Num(0.0)), ("TriggerSingle", Js::Num(1.0)),
                ("RoundsPerClip", Js::Num(1.0)), ("ReloadTime", Js::Num(4.0)), ("ammo", Js::Num(8.0))]));
            defs.set(DefId(1), class(vec![("base", Js::Str("cannon".into())), ("channel", Js::Num(0.0)), ("TriggerSingle", Js::Num(1.0)),
                ("RoundsPerClip", Js::Num(10.0)), ("ReloadTime", Js::Num(1.0)), ("ammo", Js::Num(40.0))]));
            defs
        };
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let left = |family: bfe_family::GameFamily| {
            let mut weapons = vec![Weapon::create(DefId(0), &defs, true), Weapon::create(DefId(1), &defs, true)];
            weapons[0].clip = 0.0;
            weapons[0].reserve = 7.0;
            let mut selected = [0.0, 0.0];
            let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
            let idle = ArsenalInput::default();
            let mut out = Vec::new();
            // Two seconds of the reload, the pistol for one, the launcher again.
            for _ in 0..120 { arsenal.update_for_family(&defs, family, 1.0 / 60.0, &idle, &aim, false, &mut Draws, &mut out); }
            assert!(arsenal.next_for_family(&defs, family, 0, 1.0));
            for _ in 0..60 { arsenal.update_for_family(&defs, family, 1.0 / 60.0, &idle, &aim, false, &mut Draws, &mut out); }
            assert!(arsenal.next_for_family(&defs, family, 0, 1.0));
            arsenal.update_for_family(&defs, family, 1.0 / 60.0, &idle, &aim, false, &mut Draws, &mut out);
            arsenal.weapons[0].reload_left
        };
        let swbf2 = left(bfe_family::GameFamily::Swbf2);
        assert!((swbf2 - (4.0 - 120.0 / 60.0)).abs() < 1e-9, "{swbf2}");
        assert!((left(bfe_family::GameFamily::Swbf1) - 4.0).abs() < 1e-9);
    }

    // A 2005 secondary press the secondary weapon cannot take yet (its reload) leaves the gun in hand
    // free to fire: the press only waits for the secondary.
    #[test]
    fn a_waiting_2005_secondary_press_leaves_the_gun_in_hand_free() {
        let defs = launcher_and_mines();
        let family = bfe_family::GameFamily::Swbf2;
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let mut weapons = vec![Weapon::create(DefId(0), &defs, true), Weapon::create(DefId(1), &defs, true)];
        weapons[1].clip = 0.0;
        weapons[1].reload_left = 1.0;
        let mut selected = [0.0, 0.0];
        let press = Trigger { held: true, pressed: true, seed: None, late: 0.0 };
        let mut out = Vec::new();
        let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
        let both = ArsenalInput { primary: press, secondary: press, reload: false };
        assert_eq!(arsenal.update_for_family(&defs, family, 1.0 / 60.0, &both, &aim, false, &mut Draws, &mut out), [true, false]);
        assert_eq!(arsenal.weapons[0].salvos_left, 1.0, "the launcher took its press");
    }

    // The anti-air cannon as its 2005 data gives it (a two-round clip, a salvo of
    // two rounds 0.1 s apart, no reload time, four seconds between presses, no
    // heat): record the barrel, loaded rounds and heat at every round, as the
    // HUD's ticks follow them. Both barrels draw on the one clip.
    #[test]
    fn an_anti_air_cannons_two_barrels_share_one_clip_round_by_round() {
        let fields: Vec<(Rc<str>, Js)> = [
            ("base", Js::Str("cannon".into())), ("channel", Js::Num(0.0)),
            ("RoundsPerClip", Js::Num(2.0)), ("ReloadTime", Js::Num(0.0)),
            ("ShotDelay", Js::Num(4.0)), ("SalvoCount", Js::Num(2.0)),
            ("ShotsPerSalvo", Js::Num(1.0)), ("SalvoDelay", Js::Num(0.1)),
            ("InitialSalvoDelay", Js::Num(0.2)), ("ammo", Js::Num(0.0)),
        ].into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None })));
        let class = defs.class(DefId(0));
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        // (tick of the round, clip before it, clip after it, heat after it)
        let mut rounds: Vec<(usize, f64, f64, f64)> = Vec::new();
        let mut reloaded_at = None;
        for tick in 0..600 {
            let pressed = tick == 0 || tick == 300;
            let trigger = Trigger { held: pressed, pressed, seed: None, late: 0.0 };
            let before = weapon.clip;
            let was_reloading = weapon.reloading();
            let mut out = Vec::new();
            weapon.update_for_family(0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true, &trigger, false, &aim, &mut Draws, &mut out);
            if was_reloading && !weapon.reloading() && reloaded_at.is_none() {
                reloaded_at = Some(tick);
            }
            for _ in &out {
                rounds.push((tick, before, weapon.clip, weapon.heat));
            }
        }
        assert_eq!(rounds.len(), 4, "two salvos of two rounds: {rounds:?}");
        let loaded = |clip: f64| ((clip + 1e-6) / weapon.per_shot) as u32;
        assert_eq!(loaded(rounds[0].1), 2, "full clip before the left round");
        assert_eq!(loaded(rounds[0].2), 1, "one round left after it");
        assert_eq!(loaded(rounds[1].1), 1, "the right round takes the last of the clip");
        assert_eq!(loaded(rounds[1].2), 0);
        assert_eq!(rounds[1].0 - rounds[0].0, 6, "the salvo's rounds are SalvoDelay apart");
        assert!(rounds.iter().all(|r| r.3 == 0.), "the cannon has no heat: {rounds:?}");
        assert_eq!(loaded(rounds[2].1), 2, "the clip is full again for the next press (ReloadTime 0)");
        assert!(reloaded_at.is_some_and(|t| t <= rounds[1].0 + 2), "the empty clip reloads at once: {reloaded_at:?} after {:?}", rounds[1].0);
        assert!(rounds[2].0 >= 300, "the second press waits out ShotDelay");
    }

    #[test]
    fn a_dispenser_counts_its_shot_delay_from_the_press() {
        // The rebel mine: lets go after 0.3 s, ready again (but for its
        // reload) 1.5 s after the press, not 1.8 s.
        let (left, idle) = throw_ticks("dispenser", 0.3, 1.5);
        assert!((18..=19).contains(&left), "{left}");
        assert!((90..=91).contains(&idle), "{idle}");
        // The republic mine lets go at once and is still busy for the next
        // tick, long enough for the thrower's toss to start.
        assert_eq!(throw_ticks("dispenser", 0.0, 0.0), (0, 1));
        // A dispenser that lets go after its ShotDelay is over is done when
        // the item leaves.
        let (left, idle) = throw_ticks("dispenser", 0.5, 0.2);
        assert!((30..=31).contains(&left), "{left}");
        assert_eq!(idle, left);
        // A recon droid's remote throws the way a dispenser does: 1.4 s.
        let (left, idle) = throw_ticks("remote", 0.3, 1.4);
        assert!((18..=19).contains(&left), "{left}");
        assert!((84..=85).contains(&idle), "{idle}");
        // A grenade waits InitialSalvoDelay and then its whole ShotDelay.
        let (left, idle) = throw_ticks("grenade", 0.3, 1.4);
        assert!((18..=19).contains(&left), "{left}");
        assert!((102..=103).contains(&idle), "{idle}");
    }

    #[test]
    fn swbf2_salvo_starts_shot_delay_without_extra_salvo_delay() {
        let fields = [
            ("base", Js::Str("cannon".into())),
            ("SalvoCount", Js::Num(3.0)),
            ("SalvoDelay", Js::Num(0.10)),
            ("ShotDelay", Js::Num(0.40)),
            ("RoundsPerClip", Js::Num(12.0)),
            ("ammo", Js::Num(4.0)),
            ("TriggerSingle", Js::Num(1.0)),
        ];
        let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new(Rc::new(JsObj { fields, def: None })));
        let class = defs.class(DefId(0));
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };

        let run = |family: bfe_family::GameFamily| -> Vec<usize> {
            let mut weapon = Weapon::create(DefId(0), &defs, true);
            let mut fired = Vec::new();
            for tick in 0..80 {
                let mut out = Vec::new();
                // Tap on tick 0, then tap every tick to observe earliest next burst.
                let trigger = Trigger { held: true, pressed: true, seed: None, late: 0.0 };
                weapon.update_for_family(0, class, family, 1.0 / 60.0, true, &trigger, false, &aim, &mut Draws, &mut out);
                if !out.is_empty() {
                    fired.push(tick);
                }
            }
            fired
        };

        let bf1 = run(bfe_family::GameFamily::Swbf1);
        let bf2 = run(bfe_family::GameFamily::Swbf2);
        // First 3 rounds fire at identical salvo spacing (ticks 0, 6, 12).
        assert_eq!(&bf1[..3], &[0, 6, 12]);
        assert_eq!(&bf2[..3], &[0, 6, 12]);
        // Second burst starts after ShotDelay (24 ticks -> tick 36) in SWBF2,
        // whereas SWBF1 waits SalvoDelay + ShotDelay (30 ticks -> tick 42).
        assert_eq!(bf1[3] - bf1[2], 30);
        assert_eq!(bf2[3] - bf2[2], 24);
    }

    #[test]
    fn charged_weapon_fan_at_base_and_center_at_charge_tier() {
        let pair = |p: f64, y: f64| Js::Arr(Rc::new(vec![Js::Num(p), Js::Num(y)]));
        let charge_fields = vec![
            (Rc::from("at"), Js::Num(0.55)),
            (Rc::from("ShotsPerSalvo"), Js::Num(1.0)),
            (Rc::from("ShotPatternCount"), Js::Num(1.0)),
            (Rc::from("ShotPatternPitchYaw"), Js::Arr(Rc::new(Vec::new()))),
        ];
        let base_fields = vec![
            (Rc::from("base"), Js::Str("cannon".into())),
            (Rc::from("MaxPressedTime"), Js::Num(1.4)),
            (Rc::from("ShotDelay"), Js::Num(0.35)),
            (Rc::from("RoundsPerClip"), Js::Num(18.0)),
            (Rc::from("ammo"), Js::Num(3.0)),
            (Rc::from("TriggerSingle"), Js::Num(1.0)),
            (Rc::from("ShotsPerSalvo"), Js::Num(3.0)),
            (Rc::from("ShotPatternCount"), Js::Num(3.0)),
            (
                Rc::from("ShotPatternPitchYaw"),
                Js::Arr(Rc::new(vec![
                    pair(-0.2, -1.3),
                    pair(0.1, 0.2),
                    pair(0.0, 1.9),
                ])),
            ),
            (
                Rc::from("charges"),
                Js::Arr(Rc::new(vec![Js::Obj(Rc::new(JsObj {
                    fields: charge_fields,
                    def: None,
                }))])),
            ),
        ];
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new(Rc::new(JsObj { fields: base_fields, def: None })));
        let class = defs.class(DefId(0));
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };

        // Quick tap: releases at base level -> 3 bolts matching the invented asymmetric pattern.
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        let mut tap_shots = Vec::new();
        weapon.update_for_family(
            0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
            &Trigger { held: true, pressed: true, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut tap_shots,
        );
        weapon.update_for_family(
            0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
            &Trigger { held: false, pressed: false, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut tap_shots,
        );
        assert_eq!(weapon.level, 0.0);
        assert_eq!(tap_shots.len(), 3);
        let angles: Vec<(f64, f64)> = tap_shots
            .iter()
            .map(|s| match s.kind { ShotKind::Round { pitch, yaw, .. } => (pitch / DEG, yaw / DEG), _ => panic!() })
            .collect();
        for ((gp, gy), (wp, wy)) in angles.iter().zip([(0.2, -1.3), (-0.1, 0.2), (0.0, 1.9)]) {
            assert!((gp - wp).abs() < 1e-9 && (gy - wy).abs() < 1e-9, "got ({gp}, {gy}), want ({wp}, {wy})");
        }

        // Hold past 0.55 * 1.4 = 0.77 s (55 ticks): releases at charge level 1 -> 1 bolt dead-center.
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        let mut charged_shots = Vec::new();
        for tick in 0..55 {
            weapon.update_for_family(
                0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
                &Trigger { held: true, pressed: tick == 0, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut charged_shots,
            );
        }
        assert!(charged_shots.is_empty());
        assert_eq!(weapon.level, 1.0);
        weapon.update_for_family(
            0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
            &Trigger { held: false, pressed: false, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut charged_shots,
        );
        assert_eq!(weapon.level, 1.0);
        assert_eq!(charged_shots.len(), 1);
        match charged_shots[0].kind {
            ShotKind::Round { yaw, pitch, .. } => {
                assert!(yaw.abs() < 1e-9, "expected center yaw, got {yaw}");
                assert!(pitch.abs() < 1e-9, "expected center pitch, got {pitch}");
            }
            _ => panic!("expected round"),
        }
    }

    #[test]
    fn detonator_base_stays_other_in_2004_and_throws_as_detonator_in_2005() {
        use super::super::defs::{Js, JsObj, WeaponBase, WeaponClass};
        use std::rc::Rc;

        let def = Rc::new(JsObj {
            fields: vec![
                (Rc::from("base"), Js::Str(Rc::from("detonator"))),
                (Rc::from("InitialSalvoDelay"), Js::Num(0.2)),
                (Rc::from("ShotDelay"), Js::Num(0.6)),
            ],
            def: None,
        });
        let swbf1 = WeaponClass::new_for_family(bfe_family::GameFamily::Swbf1, def.clone());
        assert_eq!(swbf1.base().kind, WeaponBase::Other);
        assert!(!swbf1.base().kind.thrown());
        assert!((Weapon::throw_length_for_family(false, swbf1.base()) - 0.8).abs() < 1e-9);

        let swbf2 = WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, def);
        assert_eq!(swbf2.base().kind, WeaponBase::Detonator);
        assert!(swbf2.base().kind.thrown());
        assert!((Weapon::throw_length_for_family(true, swbf2.base()) - 0.6).abs() < 1e-9);
    }

    #[test]
    fn swbf2_warmup_holds_fire_until_spun_up_and_cools_down() {
        let fields = [
            ("base", Js::Str("cannon".into())),
            ("ShotDelay", Js::Num(0.05)),
            ("WarmUpTime", Js::Num(0.5)),
            ("CoolDownTime", Js::Num(1.5)),
            ("RoundsPerClip", Js::Num(0.0)),
            ("TriggerSingle", Js::Num(0.0)),
        ];
        let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new(Rc::new(JsObj { fields, def: None })));
        let class = defs.class(DefId(0));
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };

        // 2004 ignores WarmUpTime and fires on the very first tick.
        let mut w1 = Weapon::create(DefId(0), &defs, true);
        let mut out1 = Vec::new();
        w1.update_for_family(
            0, class, bfe_family::GameFamily::Swbf1, 1.0 / 60.0, true,
            &Trigger { held: true, pressed: true, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut out1,
        );
        assert_eq!(out1.len(), 1);

        // 2005 spins up for 0.5 s (30 ticks at 60 Hz) before the first round leaves.
        let mut w2 = Weapon::create(DefId(0), &defs, true);
        let mut first_fire = None;
        for tick in 0..40 {
            let mut out = Vec::new();
            w2.update_for_family(
                0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
                &Trigger { held: true, pressed: tick == 0, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut out,
            );
            if first_fire.is_none() && !out.is_empty() {
                first_fire = Some(tick);
            }
        }
        assert_eq!(first_fire, Some(29), "0.5 s warm-up reaches full speed on tick 29 (30 * 1/60 s)");

        // Release for half of CoolDownTime (0.75 s = 45 ticks): warm-up drops to half (0.25 s).
        for _ in 0..45 {
            let mut out = Vec::new();
            w2.update_for_family(
                0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
                &Trigger { held: false, pressed: false, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut out,
            );
            assert!(out.is_empty());
        }
        assert!((w2.timer - 0.25).abs() < 1e-6, "half cooled down: timer={}", w2.timer);

        // Holding again only needs 0.25 s (15 ticks) to resume firing.
        let mut resumed = None;
        for tick in 0..25 {
            let mut out = Vec::new();
            w2.update_for_family(
                0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true,
                &Trigger { held: true, pressed: tick == 0, seed: None, late: 0.0 }, false, &aim, &mut Draws, &mut out,
            );
            if resumed.is_none() && !out.is_empty() {
                resumed = Some(tick);
            }
        }
        assert_eq!(resumed, Some(14), "half-warm barrel resumes after 15 ticks");
    }

    #[test]
    fn charged_thrown_and_repair_weapons_without_delays_never_nan_or_wedge() {
        // Charged grenade missing ShotDelay and InitialSalvoDelay takes defaults and finishes cleanly.
        let fields = [
            ("base", Js::Str("grenade".into())),
            ("MaxPressedTime", Js::Num(0.5)),
            ("RoundsPerClip", Js::Num(1.0)),
            ("ammo", Js::Num(4.0)),
        ]
        .into_iter()
        .map(|(k, v)| (Rc::from(k), v))
        .collect();
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None })));
        let class = defs.class(DefId(0));
        let mut w = Weapon::create(DefId(0), &defs, true);
        let aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: false };
        let mut out = Vec::new();
        for tick in 0..90 {
            let held = tick < 10;
            let trigger = Trigger { held, pressed: tick == 0, seed: None, late: 0.0 };
            w.update_for_family(0, class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true, &trigger, false, &aim, &mut Draws, &mut out);
            assert!(w.numbers_finite(), "tick {tick}: non-finite weapon state");
        }
        assert_eq!(out.len(), 1, "charged throw releases once");
        assert!(!w.charging && !w.busy(), "throw must complete and leave weapon un-wedged");

        // Repair tool with explicit ShotDelay=0.0 is sanitized to 0.125 and never loops or wedges.
        let r_fields = [("base", Js::Str("repair".into())), ("ShotDelay", Js::Num(0.0))]
            .into_iter()
            .map(|(k, v)| (Rc::from(k), v))
            .collect();
        defs.set(DefId(1), WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields: r_fields, def: None })));
        let r_class = defs.class(DefId(1));
        assert_eq!(r_class.data_faults(), 1);
        let mut rw = Weapon::create(DefId(1), &defs, true);
        let r_aim = Aim { stick: 0.0, posture: None, zoomed: false, repair_target: true };
        let mut r_out = Vec::new();
        for tick in 0..30 {
            let held = tick < 15;
            let trigger = Trigger { held, pressed: tick == 0, seed: None, late: 0.0 };
            rw.update_for_family(1, r_class, bfe_family::GameFamily::Swbf2, 1.0 / 60.0, true, &trigger, false, &r_aim, &mut Draws, &mut r_out);
            assert!(rw.numbers_finite());
        }
        assert!(!r_out.is_empty());
        assert!(!rw.firing, "repair tool must stop firing when trigger is released");
    }

    /// Draws as a host gives them (a fixed number in [0, 1), an admission), counting the input faults
    /// the weapon reports instead of failing on them.
    struct Counting {
        value: f64,
        admission: Admission,
        faults: u32,
    }
    impl WeaponDraws for Counting {
        fn draw(&mut self, _: u32) -> f64 { self.value }
        fn legacy(&mut self, _: u32) -> f64 { self.value }
        fn seeded(&mut self, _: f64, _: f64) {}
        fn admit(&mut self, _: u32) -> Admission { self.admission }
        fn record_weapon_fault(&mut self, _: &'static str) { self.faults += 1; }
    }

    fn shot_finite(shot: &Shot) -> bool {
        match shot.kind {
            ShotKind::Round { yaw, pitch, charge, target_id, target_generation, admission } => {
                [yaw, pitch, charge, target_id, target_generation].iter().all(|n| n.is_finite()) && admission.is_none_or(f64::is_finite)
            }
            ShotKind::MeleeStart { swing } => swing.is_finite(),
            ShotKind::Repair | ShotKind::MeleeHit | ShotKind::MeleeEnd => true,
        }
    }

    fn one_class(family: bfe_family::GameFamily, fields: Vec<(Rc<str>, Js)>) -> WeaponDefs {
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), WeaponClass::new_for_family(family, Rc::new(JsObj { fields, def: None })));
        defs
    }

    #[test]
    fn a_bad_time_step_aim_or_trigger_is_counted_where_it_enters() {
        let fields = [("base", Js::Str("cannon".into())), ("ShotDelay", Js::Num(0.2)), ("RoundsPerClip", Js::Num(10.0)),
            ("ammo", Js::Num(4.0)), ("StandStillSpread", Js::Num(2.0)), ("SpreadPerShot", Js::Num(0.5)), ("TriggerSingle", Js::Num(1.0))];
        let defs = one_class(bfe_family::GameFamily::Swbf1, fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect());
        let class = defs.class(DefId(0));
        let aim = Aim { stick: 0.5, posture: Some(Posture::Stand), zoomed: false, repair_target: false };
        let press = Trigger { held: true, pressed: true, seed: None, late: 0.0 };
        let mut draws = Counting { value: 0.5, admission: Admission::Yes, faults: 0 };
        let mut out = Vec::new();

        // A time step that is not a finite non-negative number: counted, and the tick does nothing.
        for dt in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0 / 60.0] {
            let mut w = Weapon::create(DefId(0), &defs, true);
            let (clip, wait, heat) = (w.clip, w.wait, w.heat);
            let faults = draws.faults;
            w.update(0, class, dt, true, &press, false, &aim, &mut draws, &mut out);
            assert_eq!(draws.faults, faults + 1, "dt {dt}");
            assert!(out.is_empty() && w.clip == clip && w.wait == wait && w.heat == heat, "dt {dt}: the refused tick changed the weapon");
        }

        // An aim push, a press's lateness or its spread seed that is not a number: each is counted
        // (never zeroed in silence), and the tick goes on with the neutral value.
        let bad_inputs = [
            (Aim { stick: f64::NAN, ..aim }, press),
            (aim, Trigger { late: f64::INFINITY, ..press }),
            (aim, Trigger { late: f64::NAN, ..press }),
            (aim, Trigger { seed: Some(f64::NAN), ..press }),
        ];
        for (bad_aim, bad_trigger) in bad_inputs {
            let mut w = Weapon::create(DefId(0), &defs, true);
            out.clear();
            let faults = draws.faults;
            w.update(0, class, 1.0 / 60.0, true, &bad_trigger, false, &bad_aim, &mut draws, &mut out);
            assert_eq!(draws.faults, faults + 1, "{bad_aim:?} {bad_trigger:?}");
            assert!(w.numbers_finite() && out.len() == 1 && out.iter().all(shot_finite), "{bad_aim:?} {bad_trigger:?}");
        }

        // The mounted path (vehicle and turret seats) enters through the same check.
        let mut w = Weapon::create(DefId(0), &defs, true);
        let faults = draws.faults;
        crate::vehicles::module::f2::firing::update_mounted(&mut w, 0, class, f64::NAN, true, true, false, &mut draws, &mut out);
        assert_eq!(draws.faults, faults + 1);
        assert!(out.is_empty());
    }

    /// The sane weapon every variant starts from: each numeric field the tick reads, set.
    fn full_weapon(base: &str) -> Vec<(&'static str, Js)> {
        let pair = |a: f64, b: f64| Js::Arr(Rc::new(vec![Js::Num(a), Js::Num(b)]));
        vec![
            ("base", Js::Str(base.into())), ("RoundsPerClip", Js::Num(6.0)), ("ammo", Js::Num(4.0)), ("ShotDelay", Js::Num(0.2)),
            ("ReloadTime", Js::Num(1.0)), ("HeatPerShot", Js::Num(0.15)), ("HeatRecoverRate", Js::Num(0.5)), ("HeatThreshold", Js::Num(0.2)),
            ("SpreadPerShot", Js::Num(0.5)), ("SpreadRecoverRate", Js::Num(1.0)), ("SpreadThreshold", Js::Num(0.1)), ("SpreadLimit", Js::Num(5.0)),
            ("StandStillSpread", Js::Num(1.0)), ("CrouchStillSpread", Js::Num(0.8)), ("ProneStillSpread", Js::Num(0.5)),
            ("StandAimSpread", Js::Num(0.7)), ("CrouchAimSpread", Js::Num(0.6)), ("ProneAimSpread", Js::Num(0.4)),
            ("StandMoveSpread", Js::Num(2.0)), ("CrouchMoveSpread", Js::Num(1.5)), ("ProneMoveSpread", Js::Num(1.0)),
            ("YawSpread", Js::Num(1.0)), ("PitchSpread", Js::Num(1.0)), ("MaxPressedTime", Js::Num(1.0)), ("SalvoCount", Js::Num(2.0)),
            ("ShotsPerSalvo", Js::Num(2.0)), ("SalvoDelay", Js::Num(0.05)), ("InitialSalvoDelay", Js::Num(0.1)), ("KickStrength", Js::Num(1.0)),
            ("KickBuildup", Js::Num(2.0)), ("ShotPatternCount", Js::Num(2.0)), ("ShotPatternPitchYaw", Js::Arr(Rc::new(vec![pair(1.0, 2.0), pair(-3.0, 4.0)]))),
            ("MinStrength", Js::Num(0.2)), ("MaxStrength", Js::Num(1.0)), ("ZoomMin", Js::Num(2.0)), ("ZoomMax", Js::Num(4.0)),
            ("ZoomRate", Js::Num(0.0)), ("LockTime", Js::Num(0.5)), ("LockOnRange", Js::Num(100.0)), ("WarmUpTime", Js::Num(0.5)),
            ("CoolDownTime", Js::Num(1.0)), ("Velocity", Js::Num(50.0)), ("MaxItems", Js::Num(3.0)), ("ShotElevate", Js::Num(0.1)),
            ("TriggerSingle", Js::Num(0.0)), ("channel", Js::Num(0.0)), ("at", Js::Num(0.0)),
        ]
    }

    #[derive(Clone, Copy, Debug)]
    enum Path { Infantry, Mounted, Recon, Prediction }

    /// A weapon class's fields as its definition lists them.
    type Fields = Vec<(Rc<str>, Js)>;

    /// Six seconds of play: taps, a held burst, a two-second charge, a reload, a deselect in the
    /// middle of firing and fast presses. Every tick checks every number of the weapon and its shots.
    fn play(defs: &WeaponDefs, family: bfe_family::GameFamily, path: Path, value: f64, label: &str) {
        let class = defs.class(DefId(0));
        let mut w = Weapon::create(DefId(0), defs, true);
        assert!(w.numbers_finite(), "{label}: created with a non-finite number");
        let admission = match path { Path::Infantry => Admission::Token(9.0), _ => Admission::Yes };
        let mut draws = Counting { value, admission, faults: 0 };
        if matches!(path, Path::Recon | Path::Prediction) {
            w.random = true;
        }
        if matches!(path, Path::Prediction) {
            w.admit_shot = false;
        }
        let mut out = Vec::new();
        for tick in 0..360u32 {
            let pressed = match tick { 0..=59 => tick % 15 == 0, 60 | 171 => true, 311..=360 => tick % 4 == 0, _ => false };
            let held = pressed || (61..=150).contains(&tick) || (172..=290).contains(&tick) || (311..=360).contains(&tick);
            let reload = tick == 300;
            let selected = !(330..=335).contains(&tick);
            let dt = if tick == 100 { 0.0 } else { 1.0 / 60.0 };
            match path {
                Path::Mounted => {
                    crate::vehicles::module::f2::firing::update_mounted(&mut w, 0, class, dt, held, pressed, reload, &mut draws, &mut out);
                }
                Path::Infantry | Path::Recon | Path::Prediction => {
                    let posture = [Some(Posture::Stand), Some(Posture::Crouch), Some(Posture::Prone), None][(tick / 7 % 4) as usize];
                    let aim = match path {
                        Path::Infantry => Aim { stick: f64::from(tick % 5) * 0.25, posture, zoomed: tick % 3 == 0, repair_target: tick % 2 == 0 },
                        Path::Prediction => Aim { stick: f64::from(tick % 5) * 0.25, posture, zoomed: tick % 3 == 0, repair_target: false },
                        _ => Aim { stick: 0.0, posture: Some(Posture::Stand), zoomed: false, repair_target: false },
                    };
                    let seed = (matches!(path, Path::Infantry) && pressed).then_some(f64::from(tick) * 7.0 + 1.0);
                    let late = if matches!(path, Path::Infantry) && pressed { 0.05 } else { 0.0 };
                    let trigger = Trigger { held, pressed, seed, late };
                    w.update_for_family(0, class, family, dt, selected, &trigger, reload, &aim, &mut draws, &mut out);
                }
            }
            assert!(w.numbers_finite(), "{label} {path:?} draw {value}: tick {tick} left a non-finite weapon number");
            assert!(out.iter().all(shot_finite), "{label} {path:?} draw {value}: tick {tick} made a non-finite shot");
            if matches!(path, Path::Infantry | Path::Prediction) {
                out.clear();
            }
        }
        assert_eq!(draws.faults, 0, "{label} {path:?}: sound tick inputs were refused");
    }

    #[test]
    fn with_validated_data_a_weapon_tick_keeps_every_number_on_every_path() {
        // Infantry (the world's soldiers and bots), vehicle and turret seats (update_mounted), recon
        // droids and prediction all run Weapon::update_for_family; they differ only in the time step,
        // aim, trigger and draws they hand it, and each of those is played here. The data goes
        // through load validation, so any value a content file can hold, absent, not a number,
        // infinite, negative, zero, enormous or text, is either kept or replaced at load. With that,
        // no tick on any path produces a non-finite number: nothing needs rolling back.
        let bases = ["cannon", "launcher", "grenade", "dispenser", "detonator", "remote", "repair"];
        let values = [Js::Undefined, Js::Num(f64::NAN), Js::Num(f64::INFINITY), Js::Num(f64::NEG_INFINITY), Js::Num(-3.0),
            Js::Num(0.0), Js::Num(1e-9), Js::Num(1.0), Js::Num(1e300), Js::Str("x".into())];
        let paths = [Path::Infantry, Path::Mounted, Path::Recon, Path::Prediction];
        let draws = [0.0, 0.5, 0.999];
        let mut runs = 0u32;
        for family in [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2] {
            for base in bases {
                let full = full_weapon(base);
                let mut variants: Vec<(String, Fields)> = Vec::new();
                let as_fields = |list: &[(&'static str, Js)]| list.iter().map(|(k, v)| (Rc::from(*k), v.clone())).collect::<Vec<_>>();
                variants.push(("full".into(), as_fields(&full)));
                variants.push(("bare".into(), as_fields(&full[..1])));
                for (at, (key, _)) in full.iter().enumerate().skip(1) {
                    for value in &values {
                        let mut list = full.clone();
                        list[at].1 = value.clone();
                        variants.push((format!("{key}={value:?}"), as_fields(&list)));
                    }
                }
                for value in &values[1..] {
                    let list: Vec<_> = full.iter().enumerate().map(|(at, (k, v))| (*k, if at == 0 { v.clone() } else { value.clone() })).collect();
                    variants.push((format!("all={value:?}"), as_fields(&list)));
                }
                for (index, (name, fields)) in variants.into_iter().enumerate() {
                    let defs = one_class(family, fields);
                    let label = format!("{family:?} {base} {name}");
                    // Every variant runs on two paths with two draws, rotating so that each path and
                    // draw meets every base and field.
                    for turn in 0..2 {
                        let path = paths[(index + turn * 2) % paths.len()];
                        let value = draws[(index + turn) % draws.len()];
                        play(&defs, family, path, value, &label);
                        runs += 1;
                    }
                }
            }
        }
        assert!(runs > 5000, "{runs} runs");
    }
}
