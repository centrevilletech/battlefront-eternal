//! Enhanced aim: a reaction time per new target,
//! a wandering aim error that grows with range and the bot's own speed, an
//! acquisition bias that fades, a slew limit, and the player's spread rules
//! for a bot's weapons. Its draws come from its own generator (C), seeded
//! from the match seed. f64 throughout it.

use std::collections::HashMap;
use three::Vector3;

use super::aim::resolve;
use super::binding::CombatAi;
use super::weapons_ai::{consume_fire_held, def_at, selected_weapon, sniper_weapon};
use super::world::{uniform, Draws, Gen, Obj, QueryFilter, World};

const DEG: f64 = std::f64::consts::PI / 180.0;

/// `AIM_PROFILES`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Profile {
    pub reaction: f64,
    pub reaction_floor: f64,
    pub convergence: f64,
    pub sigma25: f64,
    pub slew: f64,
}

/// The tier's profile (1 Easy, 2 Normal, 3 Hard; others Normal).
pub fn profile(tier: f64) -> Profile {
    if tier == 1.0 {
        Profile { reaction: 0.45, reaction_floor: 0.3, convergence: 0.65, sigma25: 3.0, slew: 120.0 }
    } else if tier == 3.0 {
        Profile { reaction: 0.25, reaction_floor: 0.17, convergence: 0.35, sigma25: 1.0, slew: 200.0 }
    } else {
        Profile { reaction: 0.33, reaction_floor: 0.22, convergence: 0.48, sigma25: 1.6, slew: 160.0 }
    }
}

/// `AIM_MODEL`.
const TAU: f64 = 0.25;
const BIAS: f64 = 2.5;
const REACTION_SPREAD: f64 = 0.25;
const MOVEMENT: f64 = 0.5;
const VARIATION: f64 = 0.1;
const RETAIN: f64 = 1.5;
const SCOPE: f64 = 0.5;

/// `EnhancedAimer` (its generator is the battle's C).
#[derive(Clone, Debug, PartialEq)]
pub struct EnhancedAimer {
    pub profile: Profile,
    pub skill: f64,
    pub direction: Vector3,
    pub started: bool,
    pub error: [f64; 2],
    pub bias: [f64; 2],
    /// The target being aimed at, as `${id}:${generation}`.
    pub key: Option<TargetKey>,
    pub last_key: Option<TargetKey>,
    pub lost_at: f64,
    pub acquired_at: f64,
    pub ready_at: f64,
    /// Enhanced 2005: when the line of fire was last checked, at which target, and whether a friend stood in it.
    pub line_at: f64,
    pub line_target: Option<Obj>,
    pub line_blocked: bool,
    /// Enhanced 2005: the last grenade checks the bot made, one per target.
    pub grenades: [GrenadeCheck; GRENADE_TARGETS],
}

/// How many targets' grenade answers a bot keeps.
pub const GRENADE_TARGETS: usize = 4;

/// Enhanced 2005: a grenade check about one target: when it was made and whether a grenade there was clear of
/// friends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrenadeCheck {
    pub target: Option<Obj>,
    pub at: f64,
    pub clear: bool,
}

impl Default for GrenadeCheck {
    fn default() -> Self {
        Self { target: None, at: f64::NEG_INFINITY, clear: false }
    }
}

/// Equality of the source's numeric `${id}:${generation}` keys. Missing ids
/// remain distinct from every number; signed zero and NaN follow String().
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct TargetKey {id:Option<u64>,generation:u64}
impl TargetKey {
    pub fn of(id:Option<f64>,generation:f64)->Self {
        fn bits(n:f64)->u64 {if n==0. {0}else if n.is_nan() {f64::NAN.to_bits()}else{n.to_bits()}}
        Self {id:id.map(bits),generation:bits(generation)}
    }
    pub fn text(self)->String {
        let id=self.id.map(|n|jsrt::numfmt::number_to_string(f64::from_bits(n))).unwrap_or_else(||"undefined".into());
        format!("{id}:{}",jsrt::numfmt::number_to_string(f64::from_bits(self.generation)))
    }
    /// Capture and temporary adapter input; native aiming never formats keys.
    pub fn parse(text:&str)->Self {
        let (id,generation)=text.split_once(':').expect("numeric Enhanced target key");
        Self::of(if id=="undefined" {None}else{Some(bfe_content::js::string_to_number(id))},bfe_content::js::string_to_number(generation))
    }
}

impl EnhancedAimer {
    pub fn new(profile: Profile, skill: f64) -> EnhancedAimer {
        EnhancedAimer {
            profile,
            skill,
            direction: Vector3 { x: 0.0, y: 0.0, z: 1.0 },
            started: false,
            error: [0.0, 0.0],
            bias: [0.0, 0.0],
            key: None,
            last_key: None,
            lost_at: f64::NEG_INFINITY,
            acquired_at: f64::NEG_INFINITY,
            ready_at: f64::NEG_INFINITY,
            line_at: f64::NEG_INFINITY,
            line_target: None,
            line_blocked: false,
            grenades: [GrenadeCheck::default(); GRENADE_TARGETS],
        }
    }

    /// Enhanced 2005: the answer about a grenade at `target` if it is fresh (younger than `GRENADE_REUSE` s): whether
    /// it was clear of friends.
    pub fn grenade_answer(&self, target: Obj, now: f64) -> Option<bool> {
        self.grenades.iter().find(|g| g.target == Some(target) && now - g.at < GRENADE_REUSE).map(|g| g.clear)
    }

    /// Records a grenade check just made about `target`, in its own place or the one made longest ago.
    pub fn answer_grenade(&mut self, target: Obj, now: f64, clear: bool) {
        let mut slot = 0;
        for (i, g) in self.grenades.iter().enumerate() {
            if g.target == Some(target) {
                slot = i;
                break;
            }
            if g.at < self.grenades[slot].at {
                slot = i;
            }
        }
        self.grenades[slot] = GrenadeCheck { target: Some(target), at: now, clear };
    }

    /// `gaussian()`.
    pub(crate) fn gaussian<W: Draws + ?Sized>(w: &mut W) -> f64 {
        let u = v8math::max(uniform(w, Gen::C), 1e-12);
        let v = uniform(w, Gen::C);
        v8math::sqrt(-2.0 * v8math::log(u)) * v8math::cos(2.0 * std::f64::consts::PI * v)
    }

    /// `reset(direction)`.
    pub fn reset(&mut self, direction: &Vector3) {
        self.direction = *direction;
        self.started = true;
    }

    /// `observe(target, now)`: a new target starts a reaction
    /// time and an acquisition bias.
    pub fn observe<W: World + ?Sized>(&mut self, w: &mut W, target: Option<Obj>, now: f64) {
        let key = target.map(|t| {
            let u = w.unit(t);
            TargetKey::of(u.id, u.generation)
        });
        self.observe_key(w, key, now);
    }

    /// An already resolved target identity, for adapters whose unit
    /// facade still supplies the source object's id and generation.
    pub fn observe_key<W: Draws + ?Sized>(&mut self, w: &mut W, key: Option<TargetKey>, now: f64) {
        if key == self.key {
            return;
        }
        let Some(key) = key else {
            self.last_key = self.key.take();
            self.lost_at = now;
            return;
        };
        self.key = Some(key);
        if Some(&key) == self.last_key.as_ref() && now - self.lost_at < RETAIN {
            return;
        }
        let p = self.profile;
        self.acquired_at = now;
        let reaction = p.reaction * self.skill * v8math::exp(REACTION_SPREAD * Self::gaussian(w));
        self.ready_at = now + v8math::max(p.reaction_floor * self.skill, reaction);
        self.bias[0] = BIAS * Self::gaussian(w);
        self.bias[1] = BIAS * Self::gaussian(w);
    }

    /// `reacting(now)`.
    pub fn reacting(&self, now: f64) -> bool {
        self.key.is_some() && now < self.ready_at
    }

    /// `sigma(d, speedFraction, scoped)`.
    pub fn sigma(&self, d: f64, speed_fraction: f64, scoped: bool) -> f64 {
        let range = 0.7 + 0.3 * v8math::min(v8math::max(d / 25.0, 0.0), 4.0);
        let scope = if scoped { SCOPE } else { 1.0 };
        self.profile.sigma25 * DEG * self.skill * range * (1.0 + MOVEMENT * speed_fraction) * scope
    }

    /// `update(desired, dt, options)`: the gun direction.
    #[allow(clippy::too_many_arguments)]
    pub fn update<W: Draws + ?Sized>(&mut self, w: &mut W, desired: &Vector3, dt: f64, distance: f64, speed_fraction: f64, scoped: bool, now: f64, hero: bool) -> Vector3 {
        if !self.started {
            self.reset(desired);
        }
        if hero || !(dt > 0.0) {
            if hero {
                self.direction = *desired;
            }
            return self.direction;
        }
        let a = v8math::exp(-dt / TAU);
        let b = v8math::sqrt(1.0 - a * a);
        self.error[0] = a * self.error[0] + b * Self::gaussian(w);
        self.error[1] = a * self.error[1] + b * Self::gaussian(w);
        let fade = v8math::exp((-3.0 * v8math::max(0.0, now - self.acquired_at)) / self.profile.convergence);
        let s = self.sigma(distance, speed_fraction, scoped);
        let yaw = s * (self.error[0] + self.bias[0] * fade);
        let pitch = s * (self.error[1] + self.bias[1] * fade);
        let up = Vector3 { x: 0.0, y: 1.0, z: 0.0 };
        let mut right = Vector3::default();
        right.cross_vectors(desired, &up);
        if right.length_sq() < 1e-8 {
            right.set(1.0, 0.0, 0.0);
        }
        right.normalize();
        let mut upv = Vector3::default();
        upv.cross_vectors(&right, desired);
        upv.normalize();
        let mut aimed = *desired;
        aimed.add_scaled_vector(&right, v8math::tan(yaw));
        aimed.add_scaled_vector(&upv, v8math::tan(pitch));
        aimed.normalize();
        let angle = self.direction.angle_to(&aimed);
        let step = self.profile.slew * DEG * dt;
        if angle <= step || !angle.is_finite() {
            self.direction = aimed;
        } else {
            self.direction.lerp(&aimed, step / angle);
            self.direction.normalize();
        }
        if !self.direction.x.is_finite() {
            self.direction = *desired;
        }
        self.direction
    }
}

/// `playerSpread(weapon)`: no extra spread or sniper error, and
/// the player's spread floor.
pub fn player_spread<W: World + ?Sized>(w: &mut W, unit: Obj, index: usize) {
    let def = def_at(w, unit, index);
    w.edit_weapon(unit,index,|wv|wv.player_spread(&def));
}

/// The 2005 game's spread scales for a bot of `skill`: (spread, sniper error), as its skill
/// curves give them (3 and 2 at skill 1, 1 and 0 at skill 20; about 1.63 and 0.63 at 14).
pub fn game_spread_scales(skill: f64) -> (f64, f64) {
    let c = crate::ai::control::difficulty::skill_curves_swbf2(skill);
    (c.b, c.s)
}

/// In a 2005 battle an Enhanced bot's gun spreads as the game's bots' guns do at its side's
/// skill, not as a player's: the scales the Classic aim gives a gun of the cannon family.
fn game_spread<W: World + ?Sized>(w: &mut W, unit: Obj, index: usize) {
    let def = def_at(w, unit, index);
    if !super::aim::is_cannon(Some(&def)) {
        return;
    }
    let skill = w.team_skill(w.unit_scalars(unit).team);
    let (spread, sniper) = game_spread_scales(skill);
    w.edit_weapon(unit, index, |wv| {
        wv.spread_scale = spread;
        wv.sniper_scale = Some(sniper);
    });
}

/// `enhancedCombat(world, { tier, seed })`'s state: the profile,
/// the Characters' skills, the hook flag. Its generator is the world's C,
/// `ClassicRandom((seed ^ 0x51ed270b) >>> 0)`.
#[derive(Clone, Debug, PartialEq)]
pub struct EnhancedCombat {
    pub profile: Profile,
    /// `skills`: a stable skill factor per Character.
    pub skills: HashMap<Obj, f64>,
    pub hooked: bool,
}

/// The end-of-tick checks are made only while the tick's registry queries are below this (`weapons_ai::CheckRoom`):
/// the most the Classic 2005 bots make in a tick at Normal. They run after every scan of the tick, so they never lift
/// a tick past it, save the few that waited past a tick the AI phase filled.
pub const QUERY_ROOM: u32 = 18;
/// How long a bot's last line answer stands (s).
const LINE_REUSE: f64 = 0.25;
/// How long a bot's last grenade answer stands for the same target (s).
pub const GRENADE_REUSE: f64 = 0.5;

/// The seed of the Enhanced aim's generator.
pub fn seed_c(seed: f64) -> u32 {
    v8math::to_uint32(seed) ^ 0x51ed_270b
}

impl EnhancedCombat {
    pub fn new(tier: f64) -> EnhancedCombat {
        EnhancedCombat {
            profile: profile(tier), skills: HashMap::new(), hooked: false,
        }
    }


    /// `aimerOf(controller)`: made at first ask, with its
    /// Character's skill (drawn once a Character).
    fn ensure_aimer<W: World + ?Sized>(&mut self, w: &mut W, controller: Obj) -> bool {
        if w.ctl(controller).perception.is_none() {
            return false;
        }
        if w.ctl(controller).perception.as_ref().unwrap().enhanced.is_none() {
            let character = w.ctl(controller).character;
            let mut skill = character.and_then(|c| self.skills.get(&c).copied());
            if skill.is_none() {
                let s = 1.0 + VARIATION * (2.0 * uniform(w, Gen::C) - 1.0);
                if let Some(c) = character {
                    self.skills.insert(c, s);
                }
                skill = Some(s);
            }
            let aimer = EnhancedAimer::new(self.profile, skill.unwrap());
            w.ctl_mut(controller).perception.as_mut().unwrap().enhanced = Some(aimer);
        }
        true
    }

    fn with_aimer<W: World + ?Sized, R>(w: &mut W, controller: Obj, f: impl FnOnce(&mut W, &mut EnhancedAimer) -> R) -> R {
        let mut aimer = w.ctl_mut(controller).perception.as_mut().unwrap().enhanced.take().unwrap();
        let r = f(w, &mut aimer);
        w.ctl_mut(controller).perception.as_mut().unwrap().enhanced = Some(aimer);
        r
    }

    /// `updateAim(controller, dt)`.
    pub fn update_aim<W: World + ?Sized>(&mut self, w: &mut W, cx: &CombatAi, controller: Obj, dt: f64) -> Option<Vector3> {
        let unit = w.ctl(controller).unit?;
        if !w.unit_scalars(unit).alive || w.ctl(controller).perception.is_none() {
            return None;
        }
        self.ensure_aimer(w, controller);
        // In a 2005 battle the game's aim-error sphere stays under the Enhanced aim.
        if w.uses_swbf2() {
            super::binding::step_own_aim_miss(w, controller, unit, dt);
        }
        let target = resolve(w, w.ctl(controller).target);
        let now = w.time();
        Self::with_aimer(w, controller, |w, a| a.observe(w, target, now));
        let desired = w.forward(unit);
        let weapon = selected_weapon(w, unit, Some(controller));
        if let Some(i) = weapon {
            if w.uses_swbf2() {
                game_spread(w, unit, i);
            } else {
                player_spread(w, unit, i);
            }
        }
        let mut distance = 25.0;
        if let Some(t) = target {
            let origin = w.origin(unit);
            let point = w.aim_point(t);
            distance = origin.distance_to(&point);
        }
        let u = w.unit(unit);
        let top_soldier = u.soldier.as_ref().map(|s| s.max_speed.clone()).unwrap_or_default();
        let top = if top_soldier.truthy() {
            top_soldier.num()
        } else {
            let c = u.class.as_ref().map(|c| c.max_speed.clone()).unwrap_or_default();
            if c.truthy() {
                c.num()
            } else {
                0.0
            }
        };
        let speed = match u.velocity {
            Some(v) => v8math::hypot(v.x, v.z),
            None => 0.0,
        };
        let scoped = match weapon {
            Some(i) => u.kind == 0.0 && sniper_weapon(&cx.shared.weapons, Some(&def_at(w, unit, i))),
            None => false,
        };
        let hero = w.unit_scalars(unit).hero;
        let speed_fraction = if top > 0.0 { v8math::min(speed / top, 1.0) } else { 0.0 };
        let now = w.time();
        let direction = Self::with_aimer(w, controller, |w, a| a.update(w, &desired, dt, distance, speed_fraction, scoped, now, hero));
        // The fire cone reads the Classic Aimer's direction: keep it the gun's.
        let p = w.ctl_mut(controller).perception.as_mut().unwrap();
        p.aimer.direction = direction;
        p.aimer.velocity = Vector3::default();
        p.aimer.started = true;
        Some(direction)
    }

    /// `consumeFire(controller, unit, step, intent)`: held while
    /// reacting.
    pub fn consume_fire<W: World + ?Sized>(&mut self, w: &mut W, cx: &mut CombatAi, controller: Obj, unit: Obj, step: f64, intent: bool) {
        // A friend in the line or near the grenade's mark: a charge being built is held, not let go into him.
        let mut hold_charge = false;
        if self.ensure_aimer(w, controller) {
            let target = resolve(w, w.ctl(controller).target);
            let now = w.time();
            let reacting = Self::with_aimer(w, controller, |w, a| {
                a.observe(w, target, now);
                a.reacting(now)
            });
            // In a 2005 battle an Enhanced bot also holds the trigger while a friend stands in its line of fire: along
            // the gun's aim to the target, or to `LINE_REACH` when it fires at where its target was last seen.
            // The answer about this target stands `LINE_REUSE` s; past that, the shot about to be fired is checked
            // now (one registry query for a shot that is really made), so a bot never holds its fire waiting.
            let firing = { let c = w.ctl(controller); c.fire_a || c.fire_b };
            let stale = !reacting && w.uses_swbf2() && firing
                && w.ctl(controller).perception.as_ref().and_then(|p| p.enhanced.as_ref())
                    .is_some_and(|a| a.line_target != target || now - a.line_at >= LINE_REUSE);
            if stale {
                let b = friend_in_line_of_fire(w, controller, unit, target);
                if let Some(a) = w.ctl_mut(controller).perception.as_mut().and_then(|p| p.enhanced.as_mut()) {
                    (a.line_at, a.line_blocked, a.line_target) = (now, b, target);
                }
            }
            let blocked = !reacting && w.uses_swbf2() && firing
                && w.ctl(controller).perception.as_ref().and_then(|p| p.enhanced.as_ref()).is_some_and(|a| a.line_blocked);
            // A grenade is checked the same way (`weapons_ai::grenade_throw_held`).
            let held = !reacting && !blocked && w.uses_swbf2() && firing
                && target.is_some_and(|t| super::weapons_ai::grenade_throw_held(w, &cx.shared.weapons, controller, unit, t, now));
            if reacting || blocked || held {
                let c = w.ctl_mut(controller);
                c.fire_a = false;
                c.fire_b = false;
            }
            hold_charge = blocked || held;
        }
        consume_fire_held(w, &mut cx.shared, controller, Some(unit), hold_charge);
        if !self.hooked && intent {
            let aim = self.update_aim(w, cx, controller, step);
            w.set_intent_aim(unit, aim);
        }
    }

    /// `aim(controller, dt)`.
    pub fn aim<W: World + ?Sized>(&mut self, w: &mut W, cx: &CombatAi, controller: Obj, dt: f64) -> Option<Vector3> {
        self.hooked = true;
        let direction = self.update_aim(w, cx, controller, dt);
        if let Some(u) = w.ctl(controller).unit {
            if w.unit_scalars(u).intent {
                w.set_intent_aim(u, direction);
            }
        }
        direction
    }
}

/// How near the line from the gun to the target a friend's body may stand before an Enhanced 2005 bot holds fire,
/// and how far short of the target (the target's own body) the check ends, in metres.
const LINE_CLEARANCE: f64 = 0.8;
const TARGET_MARGIN: f64 = 1.5;
/// How far along its aim a bot firing at where its target was last seen checks for friends, in metres.
const LINE_REACH: f64 = 60.0;

/// Whether a living friendly soldier (or droideka) of `unit`'s side stands within `LINE_CLEARANCE` of the line along
/// the bot's aim (its gun's direction as the aimer left it): up to `TARGET_MARGIN` short of `target` when it has one,
/// else up to `LINE_REACH`. Reads the registry's pooled query buffer (no allocation). Enhanced 2005 only.
pub fn friend_in_line_of_fire<W: World + ?Sized>(w: &mut W, controller: Obj, unit: Obj, target: Option<Obj>) -> bool {
    // A repair tool, a mine layer and the like hurt no friend along a line.
    if super::weapons_ai::harmless_along_its_line(w, controller, unit) {
        return false;
    }
    let from = w.origin(unit);
    let reach = match target {
        Some(t) => {
            let to = w.aim_point(t);
            let (x, y, z) = (to.x - from.x, to.y - from.y, to.z - from.z);
            (x * x + y * y + z * z).sqrt() - TARGET_MARGIN
        }
        None => LINE_REACH,
    };
    let aim = w.ctl(controller).perception.as_ref().map(|p| p.aimer.direction);
    let Some(aim) = aim else { return false };
    let norm = (aim.x * aim.x + aim.y * aim.y + aim.z * aim.z).sqrt();
    let usable = reach > 0.0 && norm > 1e-6;
    if !usable {
        return false;
    }
    let (dx, dy, dz) = (aim.x / norm * reach, aim.y / norm * reach, aim.z / norm * reach);
    let length = reach;
    let team = w.unit_scalars(unit).team;
    let centre = Vector3 { x: from.x + dx * 0.5, y: from.y + dy * 0.5, z: from.z + dz * 0.5 };
    let found = w.query(&centre, length * 0.5 + LINE_CLEARANCE, QueryFilter::Ally { except: unit, team });
    for friend in found {
        if Some(friend) == target {
            continue;
        }
        // Enclosed vehicle crew (`targetable_false`, the vehicle's own seats among them) cannot be hit, as the
        // crowd scan counts them.
        let s = w.unit_scalars(friend);
        if !s.alive || s.targetable_false || (s.kind != 0.0 && s.kind != 3.0) {
            continue;
        }
        let at = w.aim_point(friend);
        let along = ((at.x - from.x) * dx + (at.y - from.y) * dy + (at.z - from.z) * dz) / length;
        if !(along > 0.0 && along < length) {
            continue;
        }
        let (px, py, pz) = (from.x + dx * along / length, from.y + dy * along / length, from.z + dz * along / length);
        let (ex, ey, ez) = (at.x - px, at.y - py, at.z - pz);
        if ex * ex + ey * ey + ez * ez < LINE_CLEARANCE * LINE_CLEARANCE {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::game_spread_scales;

    #[test]
    fn an_enhanced_bot_in_a_2005_battle_spreads_as_the_games_bot_of_its_skill() {
        assert_eq!(game_spread_scales(1.0), (3.0, 2.0));
        assert_eq!(game_spread_scales(20.0), (1.0, 0.0));
        // Normal's enemy skill: more than half again a player's spread, and some sniper error.
        let (spread, sniper) = game_spread_scales(14.0);
        assert!((spread - 1.6316).abs() < 1e-3 && (sniper - 0.6316).abs() < 1e-3, "{spread} {sniper}");
    }
}
