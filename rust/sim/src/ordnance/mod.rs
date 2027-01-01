//! The rounds in flight, in Rust: what fire makes of each
//! class of round and each tick's flight of the battle's bolts, beams,
//! grenades and rounds (rockets, missiles, shells, fat rays). Every function
//! transliterates the JavaScript method it names, operation by operation and
//! branch by branch (rust/sim/src/ordnance/math.rs has the arithmetic), and
//! reaches the rest of the battle through [`World`] only, at the points and
//! in the order the JavaScript calls src/ordnance-world.js.

pub mod defs;
pub mod math;
// The ordnance owner's world entry points.
pub mod module;
pub mod world;

use std::f64::consts::PI;

use crate::gen::*;
use crate::store::{DefId, Nullable, Quat, Ref, RefSet, StrId, Strings, Vec3};
use defs::{Defs, Field, OrdnanceDef};
use math::*;
use world::*;

const LIMIT: f64 = 5000.0; // m from the origin past which rounds are dropped
const RESTITUTION: f64 = 0.37;
const FRICTION: f64 = 1.5755;
const SLOW: f64 = 1.0; // m/s
const SLOW_BOUNCES: f64 = 4.0;
const MAX_FLIGHT: f64 = 20.0; // s a grenade may fly before it goes off anyway
const MERGE: f64 = 8.0; // m over which a bolt drawn from the muzzle joins its path
const FLOOR: f64 = -500.0;
const FATRAY_RADIUS: f64 = 1.5;

impl OrdnanceDef {
    /// A direct hit is the only damage source for this kind of throw.
    fn direct_throw(&self) -> bool {
        self.base.is("sticky") && self.damage.positive() && !self.explosion_impact.truthy() && !self.explosion_expire.truthy()
    }
}

/// What fire() makes of a class (fireRound's dispatch on base).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Beam,
    Grenade,
    Round(RoundKind),
    Fatray,
    Bolt,
}

fn base_of(def: &OrdnanceDef) -> Base {
    let b = &def.base;
    if b.is("beam") {
        Base::Beam
    } else if b.is("sticky") || b.is("grenade") {
        Base::Grenade
    } else if b.is("bullet") {
        Base::Round(RoundKind::Bullet)
    } else if b.is("missile") {
        Base::Round(RoundKind::Missile)
    } else if b.is("shell") {
        Base::Round(RoundKind::Shell)
    } else if b.is("fatray") {
        Base::Fatray
    } else {
        Base::Bolt
    }
}

/// `OrdnanceOwner` as a beam source or a `gone` test's subject.
pub fn as_source(owner: OrdnanceOwner) -> BeamSource {
    match owner {
        OrdnanceOwner::Null => BeamSource::Null,
        OrdnanceOwner::Player => BeamSource::Player,
        OrdnanceOwner::Unit(r) => BeamSource::Unit(r),
        OrdnanceOwner::Vehicle(r) => BeamSource::Vehicle(r),
        OrdnanceOwner::OwnerSnapshot(r) => BeamSource::OwnerSnapshot(r),
    }
}

fn nullable<T>(x: Option<T>) -> Nullable<T> {
    match x {
        Some(v) => Nullable::Value(v),
        None => Nullable::Null,
    }
}

/// A phase borrows its world. Canonical rows and immutable definitions are
/// lent only for each operation, so recursive callbacks cannot retain a
/// sibling raw Store alias.
pub struct Cx<'a, W: World + ?Sized> { pub w: &'a mut W }
impl<'a, W: World + ?Sized> Cx<'a, W> {
    pub fn new(w: &'a mut W) -> Self { Self { w } }
    #[inline]
    pub fn s(&mut self) -> &mut Store { self.w.store_mut() }
    #[inline]
    pub fn strings(&mut self) -> &mut Strings { self.w.strings_mut() }
    #[inline]
    pub fn defs(&self) -> &Defs { self.w.definitions() }

    #[inline]
    fn ord(&self, id: DefId) -> &OrdnanceDef {
        self.defs().ordnance(id)
    }

    #[inline]
    fn scaled_def(&self, def: DefId, age: f64) -> DefArg {
        self.impact_damage(def, age, None)
    }

    fn impact_damage(&self, def: DefId, age: f64, initial: Option<f64>) -> DefArg {
        let scaled = self.defs().swbf2_tuning(def).and_then(|tuning| {
            let base = initial.unwrap_or_else(|| self.ord(def).damage.or(0.0));
            tuning.scaled_damage(base, age)
        });
        scaled.or(initial).map_or(DefArg::Ordnance(def), |damage| DefArg::Scaled(def, damage))
    }

    #[inline]
    fn bolt(&mut self, r: Ref<Bolt>) -> &mut Bolt {
        self.s().bolt.get_mut(r).expect("a bolt the ordnance holds")
    }

    #[inline]
    fn beam(&mut self, r: Ref<Beam>) -> &mut Beam {
        self.s().beam.get_mut(r).expect("a beam the ordnance holds")
    }

    #[inline]
    fn grenade(&mut self, r: Ref<Grenade>) -> &mut Grenade {
        self.s().grenade.get_mut(r).expect("a grenade the ordnance holds")
    }

    #[inline]
    fn round(&mut self, r: Ref<Round>) -> &mut Round {
        self.s().round.get_mut(r).expect("a round the ordnance holds")
    }

    /// fireRound: a round of the class `def` fired from
    /// `origin` along `direction`. The round made, for a bolt, rocket,
    /// missile, shell or fat ray; beams and grenades give none.
    /// `emitter`: what a beam follows (Null: its owner). `target_id`,
    /// `target_generation`: a missile's target (None: none given).
    #[allow(clippy::too_many_arguments)]
    pub fn fire_round(&mut self, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, visual: Option<Vec3>, ignore_body: Option<Ref<Body>>, emitter: BeamSource, channel: f64, target_id: Option<f64>, target_generation: Option<f64>) -> Option<Shot> {
        self.fire_round_with_damage(def, origin, direction, owner, visual, ignore_body, emitter, channel, target_id, target_generation, None)
    }

    // A network shot can hit during launch as we replay its flight from the
    // shooter's view tick. Install the damage before that first step.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fire_round_with_damage(&mut self, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, visual: Option<Vec3>, ignore_body: Option<Ref<Body>>, emitter: BeamSource, channel: f64, target_id: Option<f64>, target_generation: Option<f64>, charge_damage: Option<f64>) -> Option<Shot> {
        if !self.w.admit_fire() { return None; }
        match base_of(self.ord(def)) {
            Base::Beam => {
                self.beam_fire(def, origin, direction, owner, ignore_body, emitter, channel);
                None
            }
            Base::Grenade => {
                self.throw(def, origin, direction, owner, channel);
                None
            }
            Base::Round(kind) => Some(Shot::Round(self.round_fire(kind, def, origin, direction, owner, ignore_body, channel, target_id, target_generation))),
            Base::Fatray => Some(Shot::Round(self.fatray(def, origin, direction, owner, ignore_body, channel))),
            Base::Bolt => Some(Shot::Bolt(self.bolt_fire(def, origin, direction, owner, visual, ignore_body, channel, charge_damage))),
        }
    }

    /// flightMissile: a flyer's missile (fireSeat),
    /// steered by its seeker for the class's missile lifetime at its missile
    /// speed. False for a round no longer flying.
    pub fn flight_missile(&mut self, r: Ref<Round>, flight_class: Option<StrId>, life: f64, speed: f64) -> bool {
        let Some(round) = self.s().round.get_mut(r) else { return false };
        round.flight_missile = Some(true);
        round.flight_class = flight_class;
        round.life = life;
        round.velocity = scale(normalize(round.velocity), speed);
        true
    }

    /// fatray.
    fn fatray(&mut self, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, ignore_body: Option<Ref<Body>>, channel: f64) -> Ref<Round> {
        let dir = normalize(direction);
        let (speed, life) = {
            let d = self.ord(def);
            (d.velocity.or_nullish(100.0), d.life_span.or_nullish(0.45))
        };
        let velocity = scale(dir, speed);
        let mut round = Round {
            kind: RoundKind::Fatray,
            network_fire_channel: channel,
            ignore_body,
            def,
            owner,
            position: origin,
            previous: origin,
            launch_position: origin,
            velocity,
            life,
            impact: None,
            dead: false,
            gravity: 0.0,
            ramp: 0.0,
            desired: dir,
            target_id: None,
            target_generation: None,
            phase: [0.0, 0.0],
            quaternion: QUAT_IDENTITY,
            struck: Some(RefSet::default()),
            gone: None,
            flight_missile: None,
            flight_class: None,
        };
        orient(round.velocity, &mut round.quaternion);
        let r = self.s().round.insert(round);
        if self.defs().swbf2_tuning(def).is_some() {
            self.w.set_swbf2_round_age(r, 0.0);
        }
        self.s().ordnance.rounds.push(r);
        self.w.projectile(Shot::Round(r), ShotKind::Round);
        r
    }

    /// sweepFat: every unit whose sphere comes within
    /// FATRAY_RADIUS of the segment flown is struck, once over the ray's life.
    fn sweep_fat(&mut self, r: Ref<Round>, direction: Vec3, span: f64) {
        if span <= 0.0 {
            return;
        }
        let (previous, owner, ignore_body, def, struck) = {
            let o = self.round(r);
            (o.previous, o.owner, o.ignore_body, o.def, o.struck.take())
        };
        let mid = add_scaled(previous, direction, span * 0.5);
        let empty = RefSet::default();
        let near = self.w.fat_query(mid, span * 0.5 + FATRAY_RADIUS + 4.0, owner, struck.as_ref().unwrap_or(&empty), ignore_body);
        // Units.query only reads its struck filter. Restore the same set
        // before a sphere observation or hit can recursively reach this round.
        self.round(r).struck = struck;
        let Some(near) = near else { return };
        for &unit in &near {
            let Some((center, radius)) = self.w.unit_sphere(unit) else { continue };
            let t = clamp(dot(sub(center, previous), direction), 0.0, span);
            let start = add_scaled(previous, direction, t);
            self.s().ordnance.start = start;
            if distance_to(start, center) > radius + FATRAY_RADIUS {
                continue;
            }
            self.round(r).struck.get_or_insert_with(RefSet::default).add(unit);
            let start = lerp(start, center, 0.5);
            self.s().ordnance.start = start;
            self.w.hit_unit(unit, DefArg::Ordnance(def), Point::Start(start), owner, Nullable::Null, direction);
        }
        self.w.recycle_fat_query(near);
    }

    /// beam: a beam persists for LifeSpan and follows its source.
    #[allow(clippy::too_many_arguments)]
    fn beam_fire(&mut self, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, ignore_body: Option<Ref<Body>>, emitter: BeamSource, channel: f64) {
        let (duration, damage) = {
            let d = self.ord(def);
            // `{ ...def }.Damage`: as the class has it (undefined if none).
            (js_max(0.01, d.life_span.or(0.4)), if matches!(d.damage, Field::Undefined) { None } else { Some(d.damage.num()) })
        };
        let source = if matches!(emitter, BeamSource::Null) { as_source(owner) } else { emitter };
        let history_tick = match self.w.shot_tick(owner, channel) {
            Nullable::Value(t) => Some(t),
            _ => None,
        };
        let local_origin = self.w.beam_local_origin(source, origin);
        let beam = Beam {
            network_fire_channel: channel,
            history_tick,
            def,
            owner,
            source,
            ignore_body,
            life: duration,
            duration,
            effect_time: 0.0,
            position: origin,
            end: origin,
            direction,
            local_origin,
            damage,
        };
        let r = self.s().beam.insert(beam);
        self.s().ordnance.beams.push(r);
        self.w.projectile(Shot::Beam(r), ShotKind::Beam);
    }

    /// stepBeam (a world's: nothing drawn).
    fn step_beam(&mut self, r: Ref<Beam>, dt: f64) {
        let (life, owner, source, local_origin) = {
            let b = self.beam(r);
            (b.life, b.owner, b.source, b.local_origin)
        };
        let span = js_min(dt, life);
        if self.w.gone(as_source(owner)) || self.w.gone(source) {
            self.beam(r).life = 0.0;
            return;
        }
        if let Some(local) = local_origin {
            let (mut position, mut direction) = {
                let b = self.beam(r);
                (b.position, b.direction)
            };
            self.w.beam_pose(source, local, &mut position, &mut direction);
            let b = self.beam(r);
            b.position = position;
            b.direction = direction;
        }
        let (position, direction, ignore_body, history_tick, def, duration) = {
            let b = self.beam(r);
            (b.position, b.direction, b.ignore_body, b.history_tick, b.def, b.duration)
        };
        let (range, pass_through) = match self.defs().swbf2_tuning(def) {
            Some(t) => (t.range.unwrap_or(600.0), t.pass_through),
            None => (600.0, false),
        };
        let static_only = pass_through.then_some(true);
        let hit = self.w.cast(position, direction, range, Out::Hit, nullable(ignore_body), static_only);
        let static_dist = hit.map_or(range, |h| h.distance);
        let share = |cx: &Self| cx.ord(def).damage.or(0.0) * span / duration;
        let touched = if pass_through {
            let hits = self.w.raycast_units_piercing(position, direction, static_dist, owner, history_tick, ignore_body);
            self.beam(r).history_tick = None;
            let end = add_scaled(position, direction, static_dist);
            self.beam(r).end = end;
            let damage = share(self);
            if !hits.is_empty() || hit.and_then(|h| h.body).is_some() {
                self.beam(r).damage = Some(damage);
            }
            for u in &hits {
                self.w.hit_unit(u.unit, DefArg::Beam(r), Point::UnitHit(u.point), owner, u.part, direction);
            }
            let any_unit = !hits.is_empty();
            self.w.recycle_piercing_query(hits);
            // A 2005 piercing beam goes through every turret on its line as through soldiers, hurting each.
            let mut any_turret = false;
            if self.defs().swbf2_tuning(def).is_some() {
                let mut pierced = [None; crate::items::TURRET_POOL as usize];
                let count = self.turrets_pierced(position, direction, static_dist, &mut pierced);
                for item in pierced.into_iter().take(count).flatten() {
                    any_turret = true;
                    self.beam(r).damage = Some(damage);
                    let team = self.s().item.get(item).map_or(0.0, |t| t.team);
                    let amount = self.w.turret_damage(DefArg::Beam(r), owner, team);
                    if amount > 0.0 {
                        self.hurt(item, amount);
                    }
                }
            }
            if let Some(body) = hit.and_then(|h| h.body) {
                self.w.hit(body, DefArg::Beam(r), owner, direction, end);
            }
            hit.is_some() || any_unit || any_turret
        } else {
            let unit_hit = match self.cast_units(position, direction, static_dist, owner, history_tick, ignore_body, None, false) {
                Some(u) => Some(u),
                None => self.rider_behind(position, direction, hit, range, owner, history_tick, ignore_body, false),
            };
            self.beam(r).history_tick = None;
            let length = match (unit_hit, hit) {
                (Some(u), _) => u.distance,
                (None, Some(h)) => h.distance,
                (None, None) => range,
            };
            // A 2005 beam ends on a 2005 auto turret nearer than the rest.
            let turret = if self.defs().swbf2_tuning(def).is_some() { self.turret_struck(position, direction, length) } else { None };
            let length = turret.map_or(length, |(_, at)| at);
            let end = add_scaled(position, direction, length);
            self.beam(r).end = end;
            if let Some((item, _)) = turret {
                let damage = share(self);
                self.beam(r).damage = Some(damage);
                let team = self.s().item.get(item).map_or(0.0, |t| t.team);
                let amount = self.w.turret_damage(DefArg::Beam(r), owner, team);
                if amount > 0.0 {
                    self.hurt(item, amount);
                }
            } else if let Some(u) = unit_hit {
                let damage = share(self);
                self.beam(r).damage = Some(damage);
                self.w.hit_unit(u.unit, DefArg::Beam(r), Point::BeamEnd(r, end), owner, u.part, direction);
            } else if let Some(body) = hit.and_then(|h| h.body) {
                let damage = share(self);
                self.beam(r).damage = Some(damage);
                self.w.hit(body, DefArg::Beam(r), owner, direction, end);
            }
            hit.is_some() || unit_hit.is_some() || turret.is_some()
        };
        let b = self.beam(r);
        b.effect_time -= dt;
        // A beam leaves its ImpactEffect wherever it touches (drawn by a client).
        if touched && b.effect_time <= 0.0 {
            b.effect_time = 0.12;
        }
        b.life -= dt;
    }

    /// round: a rocket, missile or shell.
    #[allow(clippy::too_many_arguments)]
    fn round_fire(&mut self, kind: RoundKind, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, ignore_body: Option<Ref<Body>>, channel: f64, target_id: Option<f64>, target_generation: Option<f64>) -> Ref<Round> {
        let bullet = kind == RoundKind::Bullet;
        let (mut speed, mut life, gravity) = {
            let d = self.ord(def);
            (
                d.velocity.or_nullish(if bullet { 150.0 } else { 35.0 }),
                d.life_span.or_nullish(if bullet { 2.0 } else { 3.0 }),
                if kind == RoundKind::Shell { -9.8 * d.gravity.or_nullish(1.0) } else { 0.0 },
            )
        };
        if kind == RoundKind::Missile {
            if let Some(t) = self.defs().swbf2_tuning(def) {
                if let Some(min_speed) = t.min_speed {
                    if t.acceleration > 0.0 && min_speed < speed {
                        speed = min_speed;
                    }
                }
            }
        }
        let dir = normalize(direction);
        let mut impact = None;
        if bullet {
            if let Some(hit) = self.w.cast(origin, dir, speed * life, Out::Hit, nullable(ignore_body), Some(true)) {
                life = hit.distance / speed;
                impact = Some(Impact { point: hit.point, normal: hit.normal, terrain: hit.terrain, body: nullable(hit.body), unit: None, part: Nullable::Undefined });
            }
        }
        let velocity = scale(dir, speed);
        let phase = [self.w.waver() * 2.0 * PI, self.w.waver() * 2.0 * PI];
        let mut round = Round {
            kind,
            network_fire_channel: channel,
            ignore_body,
            def,
            owner,
            position: origin,
            previous: origin,
            launch_position: origin,
            velocity,
            life,
            impact,
            dead: false,
            gravity,
            ramp: 0.0,
            desired: dir,
            target_id: Some(target_id.unwrap_or(-1.0)),
            target_generation: Some(target_generation.unwrap_or(-1.0)),
            phase,
            quaternion: QUAT_IDENTITY,
            struck: None,
            gone: None,
            flight_missile: None,
            flight_class: None,
        };
        orient(round.velocity, &mut round.quaternion);
        let r = self.s().round.insert(round);
        if self.defs().swbf2_tuning(def).is_some() {
            self.w.set_swbf2_round_age(r, 0.0);
        }
        self.s().ordnance.rounds.push(r);
        self.w.projectile(Shot::Round(r), ShotKind::Round);
        r
    }

    /// bolt: a bolt's flight traced once at launch (its life cut
    /// at what it will hit), then flown, at once to the world's tick for a
    /// shot judged in the past.
    #[allow(clippy::too_many_arguments)]
    fn bolt_fire(&mut self, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, visual: Option<Vec3>, ignore_body: Option<Ref<Body>>, channel: f64, charge_damage: Option<f64>) -> Ref<Bolt> {
        let shot_tick = self.w.shot_tick(owner, channel);
        let (speed, mut life) = {
            let d = self.ord(def);
            (d.velocity.num(), d.life_span.num())
        };
        let mut impact = None;
        if let Some(hit) = self.w.cast(origin, direction, speed * life, Out::Hit, nullable(ignore_body), Some(true)) {
            life = hit.distance / speed;
            impact = Some(Impact { point: hit.point, normal: hit.normal, terrain: hit.terrain, body: nullable(hit.body), unit: None, part: Nullable::Undefined });
        }
        let shooter = self.w.shooter(owner, channel);
        let bolt = Bolt {
            def, charge_damage,
            owner,
            network_fire_id: shooter.fire_id,
            network_fire_channel: channel,
            network_fire_unit: shooter.unit,
            network_fire_generation: shooter.generation,
            ignore_body,
            position: origin,
            direction: normalize(direction),
            speed,
            life,
            drawn: 0.0,
            flown: 0.0,
            offset: visual.map(|v| sub(v, origin)),
            merge: js_max(js_min(MERGE, speed * life), 1e-3),
            impact,
            previous_flown: None,
            previous_drawn: None,
        };
        let r = self.s().bolt.insert(bolt);
        self.w.launch(r, shot_tick);
        if let Nullable::Value(shot_tick) = shot_tick {
            let mut from = shot_tick;
            let mut tick = shot_tick.floor() + 1.0;
            while tick <= self.w.history_tick() && self.bolt(r).life > 0.0 {
                self.step_bolt(r, (tick - from) / 60.0, Some(tick));
                from = tick;
                tick += 1.0;
            }
        }
        if self.bolt(r).life > 0.0 {
            self.s().ordnance.bolts.push(r);
        } else {
            self.s().bolt.retire(r);
        }
        r
    }

    /// throw: a grenade, tumbling about an axis drawn from the
    /// grenade-spin stream (three's Vector3.randomDirection).
    fn throw(&mut self, def: DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, channel: f64) {
        let (speed, gravity) = {
            let d = self.ord(def);
            (d.velocity.num(), -9.8 * d.gravity.or_nullish(1.0))
        };
        let velocity = scale(normalize(direction), speed);
        let theta = self.w.spin() * PI * 2.0;
        let u = self.w.spin() * 2.0 - 1.0;
        let c = (1.0 - u * u).sqrt();
        let grenade = Grenade {
            network_fire_channel: channel,
            def,
            owner,
            position: origin,
            previous: origin,
            launch_position: origin,
            velocity,
            gravity,
            slow: 0.0,
            resting: false,
            flight: 0.0,
            fuse: None,
            spin: [c * cos(theta), u, c * sin(theta)],
            quaternion: QUAT_IDENTITY,
            sinking: None,
            touched: None,
            gone: None,
        };
        let r = self.s().grenade.insert(grenade);
        self.s().ordnance.grenades.push(r);
        self.w.projectile(Shot::Grenade(r), ShotKind::Grenade);
    }

    /// A grenade of `def` put down still at `at` as `owner`'s, its fuse at
    /// `fuse` seconds: for test and tool rigs only (no battle puts one down).
    pub fn probe_put_grenade(&mut self, def: DefId, at: Vec3, owner: OrdnanceOwner, fuse: f64) {
        let gravity = -9.8 * self.ord(def).gravity.or_nullish(1.0);
        let grenade = Grenade {
            network_fire_channel: 0.0,
            def,
            owner,
            position: at,
            previous: at,
            launch_position: at,
            velocity: [0.0; 3],
            gravity,
            slow: 0.0,
            resting: true,
            flight: 0.0,
            fuse: Some(fuse),
            spin: [0.0, 1.0, 0.0],
            quaternion: QUAT_IDENTITY,
            sinking: None,
            touched: Some(true),
            gone: None,
        };
        let r = self.s().grenade.insert(grenade);
        self.s().ordnance.grenades.push(r);
        self.w.projectile(Shot::Grenade(r), ShotKind::Grenade);
    }

    /// update (a world's: nothing drawn): every beam, bolt,
    /// grenade and round steps in its list's order, then each list keeps
    /// those still flying. A round fired meanwhile (by a call the steps
    /// make) joins its list and steps too, as the JavaScript's loop visits
    /// what is pushed while it runs.
    pub fn update(&mut self, dt: f64) {
        let mut i = 0;
        while i < self.s().ordnance.beams.len() {
            let r = self.s().ordnance.beams[i];
            self.step_beam(r, dt);
            i += 1;
        }
        self.keep_beams();
        let mut i = 0;
        while i < self.s().ordnance.bolts.len() {
            let r = self.s().ordnance.bolts[i];
            self.step_bolt(r, dt, None);
            i += 1;
        }
        self.keep_bolts();
        let mut i = 0;
        while i < self.s().ordnance.grenades.len() {
            let r = self.s().ordnance.grenades[i];
            self.step_grenade(r, dt);
            i += 1;
        }
        self.keep_grenades();
        let mut i = 0;
        while i < self.s().ordnance.rounds.len() {
            let r = self.s().ordnance.rounds[i];
            self.step_round(r, dt);
            i += 1;
        }
        self.keep_rounds();
    }

    // Ordnance.update filters live lists in order and retires the rest. No
    // callback runs during this filter, so retain their construction capacity
    // for the next unit or vehicle shot instead of dropping the old Vec.
    fn keep_beams(&mut self) {
        let s = self.s();
        let slab = &mut s.beam;
        s.ordnance.beams.retain(|&r| {
            if slab.get(r).is_some_and(|b| b.life > 0.0) { true } else { slab.retire(r); false }
        });
    }

    fn keep_bolts(&mut self) {
        let s = self.s();
        let slab = &mut s.bolt;
        s.ordnance.bolts.retain(|&r| {
            if slab.get(r).is_some_and(|b| b.life > 0.0) { true } else { slab.retire(r); false }
        });
    }

    fn keep_grenades(&mut self) {
        let s = self.s();
        let slab = &mut s.grenade;
        s.ordnance.grenades.retain(|&r| {
            if slab.get(r).is_some_and(|g| g.gone != Some(true)) { true } else { slab.retire(r); false }
        });
    }

    fn keep_rounds(&mut self) {
        let s = self.s();
        let slab = &mut s.round;
        s.ordnance.rounds.retain(|&r| {
            if slab.get(r).is_some_and(|o| o.gone != Some(true)) { true } else { slab.retire(r); false }
        });
    }

    fn step_round(&mut self, r: Ref<Round>, dt: f64) {
        if !self.w.infantry_projectiles() || self.round(r).kind != RoundKind::Bullet {
            return self.step_round_released(r, dt);
        }
        let projectile = GuardProjectile::Bullet(r);
        if self.w.guard_active() && self.guard_bullet(r, dt) {
            return;
        }
        self.w.observe_projectile(Some(projectile));
        self.step_round_released(r, dt);
        self.w.observe_projectile(None);
    }

    fn guard_bullet(&mut self, r: Ref<Round>, dt: f64) -> bool {
        let round = self.round(r);
        if round.dead || round.life <= 0.0 {
            return false;
        }
        let (start, velocity, life, owner, ignore) =
            (round.position, round.velocity, round.life, round.owner, round.ignore_body);
        let end = add_scaled(start, velocity, js_min(dt, life));
        if end[1] < FLOOR || end[0].abs() > LIMIT || end[2].abs() > LIMIT {
            return false;
        }
        let wet = self.w.water_crossing(start, end);
        let segment = sub(wet.unwrap_or(end), start);
        let far = math::length(segment);
        if far <= 1e-6 {
            return false;
        }
        let direction = divide(segment, far);
        let rider_far = if wet.is_some() { far } else { far + js_max(life - dt, 0.0) * math::length(velocity) };
        self.guard_hit(start, direction, far, rider_far, owner, ignore, None)
            .is_some_and(|hit| self.w.redirect_projectile(GuardProjectile::Bullet(r), hit))
    }

    /// stepRound.
    fn step_round_released(&mut self, r: Ref<Round>, dt: f64) {
        let (dead, impact, kind, def, owner) = {
            let o = self.round(r);
            (o.dead, o.impact.clone(), o.kind, o.def, o.owner)
        };
        // Life ran out at the point the spawn ray found: the impact, a frame on.
        if dead {
            if let Some(i) = impact {
                let body = match i.body {
                    Nullable::Value(b) => Some(b),
                    _ => None,
                };
                self.impact_at(r, i.point, i.normal, i.terrain, body, None, Nullable::Null);
            }
            self.remove_round(r);
            return;
        }
        if kind == RoundKind::Shell {
            let o = self.round(r);
            o.velocity[1] += o.gravity * dt;
        }
        if kind == RoundKind::Missile {
            self.steer(r, dt);
            let accel = self.defs().swbf2_tuning(def).map_or(0.0, |t| t.acceleration);
            if accel > 0.0 {
                let max_speed = self.ord(def).velocity.or_nullish(35.0);
                let o = self.round(r);
                let cur = math::length(o.velocity);
                if cur > 1e-6 && cur < max_speed {
                    let next = js_min(max_speed, cur + accel * dt);
                    o.velocity = scale(o.velocity, next / cur);
                }
            }
        }
        let has_swbf2 = self.defs().swbf2_tuning(def).is_some();
        let prev_age = if has_swbf2 { self.w.swbf2_round_age(r) } else { 0.0 };
        let (previous, position, life, velocity, ignore_body, step) = {
            let o = self.round(r);
            let step = js_min(dt, o.life);
            o.previous = o.position;
            o.position = add_scaled(o.position, o.velocity, step);
            o.life -= dt;
            (o.previous, o.position, o.life, o.velocity, o.ignore_body, step)
        };
        if has_swbf2 {
            self.w.set_swbf2_round_age(r, prev_age + step);
        }
        if position[1] < FLOOR || position[0].abs() > LIMIT || position[2].abs() > LIMIT {
            self.remove_round(r);
            return;
        }
        // A fast round can cross a room in one step. Test the part above water before ending it there.
        let wet = self.w.water_crossing(previous, position);
        // Curved rounds test all geometry; straight rounds test moving
        // bodies over each segment in addition to their cached static impact.
        let ray = sub(wet.unwrap_or(position), previous);
        let length = math::length(ray);
        if length > 1e-6 {
            let ray = divide(ray, length);
            let hit = if kind == RoundKind::Bullet {
                self.w.cast_moving(previous, ray, length, Out::Hit, nullable(ignore_body))
            } else {
                self.w.cast(previous, ray, length, Out::Hit, nullable(ignore_body), None)
            };
            if kind == RoundKind::Fatray {
                self.sweep_fat(r, ray, hit.map_or(length, |h| h.distance));
            }
            let unit_hit = if kind == RoundKind::Fatray {
                None
            } else {
                match self.cast_units(previous, ray, hit.map_or(length, |h| h.distance), owner, None, ignore_body, None, true) {
                    Some(u) => Some(u),
                    None => {
                        // Looking through a mount can extend beyond this step, but never through water.
                        let far = if wet.is_some() {
                            length
                        } else if kind == RoundKind::Bullet {
                            length + js_max(life, 0.0) * math::length(velocity)
                        } else {
                            f64::INFINITY
                        };
                        self.rider_behind(previous, ray, hit, far, owner, None, ignore_body, kind == RoundKind::Bullet)
                    }
                }
            };
            // A 2005 auto turret nearer than what else the step meets stops a
            // 2005 rocket, shell, bullet or arc as it stops a bolt: its direct
            // hit, then its blast.
            if has_swbf2 {
                let reach = unit_hit.as_ref().map(|u| u.distance).or(hit.map(|h| h.distance)).unwrap_or(length);
                if let Some((item, at)) = self.turret_struck(previous, ray, reach) {
                    let speed = math::length(velocity);
                    if speed > 1e-6 {
                        self.w.set_swbf2_round_age(r, prev_age + at / speed);
                    }
                    let def_arg = self.scaled_def(def, self.w.swbf2_round_age(r));
                    let team = self.s().item.get(item).map_or(0.0, |t| t.team);
                    let amount = self.w.turret_damage(def_arg, owner, team);
                    if amount > 0.0 {
                        self.hurt(item, amount);
                    }
                    self.impact_at(r, add_scaled(previous, ray, at), scale(ray, -1.0), false, None, None, Nullable::Null);
                    self.remove_round(r);
                    return;
                }
            }
            if let Some(u) = unit_hit {
                if has_swbf2 {
                    let speed = math::length(velocity);
                    if speed > 1e-6 {
                        self.w.set_swbf2_round_age(r, prev_age + u.distance / speed);
                    }
                }
                self.impact_at(r, u.point, u.normal, false, None, Some(u.unit), u.part);
                self.remove_round(r);
                return;
            }
            if let Some(h) = hit {
                if has_swbf2 {
                    let speed = math::length(velocity);
                    if speed > 1e-6 {
                        self.w.set_swbf2_round_age(r, prev_age + h.distance / speed);
                    }
                }
                self.impact_at(r, h.point, h.normal, h.terrain, h.body, None, Nullable::Null);
                self.remove_round(r);
                return;
            }
        }
        if let Some(wet) = wet {
            let blast = self.ord(def).explosion_impact.clone();
            if blast.truthy() {
                self.w.explosion(&blast, add_scaled(wet, UP, 0.2), owner);
            }
            self.remove_round(r);
            return;
        }
        if life <= 0.0 {
            // A round that has reached the impact its launch found bursts there a tick on, by its
            // ExplosionImpact alone: it met something, it did not run out. Only a round whose life ends in
            // flight expires (the 2004 rocket names one blast for both, which burst twice on every wall).
            if self.round(r).impact.is_some() {
                self.round(r).dead = true;
                return;
            }
            let expire = self.ord(def).explosion_expire.clone();
            if expire.truthy() {
                let position = self.round(r).position;
                self.w.explosion(&expire, position, owner);
            }
            self.remove_round(r);
            return;
        }
        let o = self.round(r);
        orient(o.velocity, &mut o.quaternion);
    }

    /// steer: a missile turns toward where it wants to go at
    /// TurnRate (no target: the way it was fired) and wavers by WaverTurn,
    /// both eased in over ScaleTime.
    fn steer(&mut self, r: Ref<Round>, dt: f64) {
        let (def, flight_missile, position, flight_class, target_id, target_generation) = {
            let o = self.round(r);
            (o.def, o.flight_missile, o.position, o.flight_class, o.target_id, o.target_generation)
        };
        if flight_missile == Some(true) {
            let mut velocity = self.round(r).velocity;
            let id = self.w.navigate_missile(position, &mut velocity, flight_class, target_id.unwrap_or(f64::NAN), target_generation.unwrap_or(f64::NAN), dt);
            let o = self.round(r);
            o.velocity = velocity;
            o.target_id = Some(id);
            return;
        }
        let heading = self.round(r).velocity;
        match self.w.missile_target(target_id.unwrap_or(f64::NAN), target_generation.unwrap_or(f64::NAN), position, heading) {
            Some(aim) => {
                let o = self.round(r);
                o.desired = normalize(sub(aim, o.position));
            }
            None => {
                if target_id.is_some_and(|t| t >= 0.0) {
                    self.round(r).target_id = Some(-1.0);
                }
            }
        }
        let (scale_time, turn_rate, waver_turn, waver_rate) = {
            let d = self.ord(def);
            (d.scale_time.or(1.0), d.turn_rate.or_nullish(1.0), d.waver_turn.or(0.0), d.waver_rate.or(0.0))
        };
        let (mut v, desired, ramp, phase) = {
            let o = self.round(r);
            o.ramp = js_min(o.ramp + dt / scale_time, 1.0);
            (o.velocity, o.desired, o.ramp, o.phase)
        };
        let speed = math::length(v);
        if speed < 1e-6 {
            return;
        }
        let forward = divide(v, speed);
        let turn = turn_rate * ramp;
        if turn > 0.0 {
            let axis = cross(forward, desired);
            let sine = math::length(axis);
            if sine * sine > 1e-8 {
                v = apply_axis_angle(v, divide(axis, sine), js_min(sine, turn * dt));
                self.round(r).velocity = v;
            }
        }
        let amp = waver_turn * ramp;
        if amp > 0.0 {
            let right = normalize(cross(UP, forward));
            let up = cross(forward, right);
            self.s().ordnance.start = up;
            let w = add_scaled(scale(up, sin(phase[1])), right, sin(phase[0]));
            let size = math::length(w);
            if size > 1e-6 {
                v = apply_axis_angle(v, divide(w, size), amp * dt * size);
                self.round(r).velocity = v;
            }
            let a = self.w.waver() * 2.0 * waver_rate * dt;
            self.round(r).phase[0] += a;
            let b = self.w.waver() * 2.0 * waver_rate * dt;
            self.round(r).phase[1] += b;
        }
    }

    /// impactAt: what hit, told to the capture, damaged, and its
    /// ExplosionImpact set off just off the surface.
    #[allow(clippy::too_many_arguments)]
    fn impact_at(&mut self, r: Ref<Round>, point: Vec3, normal: Vec3, terrain: bool, body: Option<Ref<Body>>, unit: Option<Ref<Unit>>, part: Nullable<HitPart>) {
        let (def, owner, velocity) = {
            let o = self.round(r);
            (o.def, o.owner, o.velocity)
        };
        let surface = match unit {
            Some(u) => {
                if self.w.is_droid(u) {
                    3.0
                } else {
                    2.0
                }
            }
            None => {
                if terrain {
                    0.0
                } else {
                    1.0
                }
            }
        };
        self.w.impact(Shot::Round(r), &ImpactInfo::Plain { point, normal, surface });
        let axis = normalize(velocity);
        let def_arg = self.scaled_def(def, self.w.swbf2_round_age(r));
        self.w.observe_round(Some(r));
        if let Some(b) = body {
            self.w.hit(b, def_arg, owner, axis, point);
        }
        if let Some(u) = unit {
            self.w.hit_unit(u, def_arg, Point::UnitHit(point), owner, part, axis);
        }
        let blast = self.ord(def).explosion_impact.clone();
        if blast.truthy() {
            self.w.explosion(&blast, add_scaled(point, normal, 0.2), owner);
        }
        self.w.observe_round(None);
    }

    /// remove (a round's).
    fn remove_round(&mut self, r: Ref<Round>) {
        self.round(r).gone = Some(true);
    }

    #[allow(clippy::too_many_arguments)]
    fn guard_hit(&mut self, start: Vec3, direction: Vec3, far: f64, rider_far: f64,
        owner: OrdnanceOwner, ignore: Option<Ref<Body>>, history: Option<f64>) -> Option<UnitHit> {
        let obstruction = self.w.cast_moving(start, direction, far, Out::Hit, nullable(ignore));
        self.cast_units(start, direction, obstruction.map_or(far, |h| h.distance), owner, history, ignore, None, true)
            .or_else(|| self.rider_behind(start, direction, obstruction, rider_far, owner, history, ignore, true))
    }

    fn step_bolt(&mut self, r: Ref<Bolt>, dt: f64, history_tick: Option<f64>) {
        let swbf2 = self.w.battle_family() == bfe_family::GameFamily::Swbf2;
        if !self.w.infantry_projectiles() {
            if swbf2 {
                return self.step_bolt_swbf2(r, dt, history_tick);
            }
            return self.step_bolt_released(r, dt, history_tick);
        }
        let projectile = GuardProjectile::Bolt(r);
        if self.w.guard_active() {
            let bolt = self.bolt(r);
            let (start, dir, speed, life, owner, ignore) =
                (bolt.position, bolt.direction, bolt.speed, bolt.life, bolt.owner, bolt.ignore_body);
            let hit = self.guard_hit(start, dir, speed * js_min(dt, life), speed * life, owner, ignore, history_tick);
            if hit.is_some_and(|hit| self.w.redirect_projectile(projectile, hit)) {
                return;
            }
        }
        self.w.observe_projectile(Some(projectile));
        if swbf2 {
            self.step_bolt_swbf2(r, dt, history_tick);
        } else {
            self.step_bolt_released(r, dt, history_tick);
        }
        self.w.observe_projectile(None);
    }

    /// stepBolt (a world's: nothing drawn). `history_tick`: the
    /// tick a lag-compensated bolt's step meets the others at.
    fn step_bolt_released(&mut self, r: Ref<Bolt>, dt: f64, history_tick: Option<f64>) {
        let (def, life, start, direction, speed, owner, ignore_body) = {
            let b = self.bolt(r);
            b.previous_flown = Some(b.flown);
            b.previous_drawn = Some(b.drawn);
            (b.def, b.life, b.position, b.direction, b.speed, b.owner, b.ignore_body)
        };
        let step = js_min(dt, life);
        self.s().ordnance.start = start;
        self.bolt(r).position = add_scaled(start, direction, speed * step);
        let moving = self.w.cast_moving(start, direction, speed * step, Out::Hit, nullable(ignore_body));
        let unit_hit = match self.cast_units(start, direction, moving.map_or(speed * step, |h| h.distance), owner, history_tick, ignore_body, None, true) {
            Some(u) => Some(u),
            None => self.rider_behind(start, direction, moving, speed * life, owner, history_tick, ignore_body, true),
        };
        if let Some(u) = unit_hit {
            let b = self.bolt(r);
            b.position = u.point;
            b.life = 0.0;
            b.impact = Some(Impact { point: u.point, normal: u.normal, terrain: false, body: Nullable::Null, unit: Some(u.unit), part: u.part });
        } else if let Some(h) = moving {
            let b = self.bolt(r);
            b.position = h.point;
            b.life = 0.0;
            b.impact = Some(Impact { point: h.point, normal: h.normal, terrain: false, body: nullable(h.body), unit: None, part: Nullable::Undefined });
        }
        // Water stops a bolt where it goes in.
        let (life, position) = {
            let b = self.bolt(r);
            (b.life, b.position)
        };
        if life > 0.0 {
            if let Some(wet) = self.w.water_crossing(start, position) {
                self.bolt(r).life = 0.0;
                self.w.impact(Shot::Bolt(r), &ImpactInfo::Plain { point: wet, normal: UP, surface: 4.0 });
                self.bolt(r).impact = None;
                return;
            }
        }
        let longest = {
            let d = self.ord(def);
            js_max(js_max(d.laser_length.or(1.0), d.glow()), d.blur_length.or(0.0))
        };
        let (life, impact, position) = {
            let b = self.bolt(r);
            b.flown += speed * step;
            b.drawn = js_min(b.drawn + speed * dt, longest);
            b.life -= dt;
            (b.life, b.impact.clone(), b.position)
        };
        if life <= 0.0 {
            let info = match &impact {
                Some(i) => {
                    let surface = match i.unit {
                        Some(u) => {
                            if self.w.is_droid(u) {
                                3.0
                            } else {
                                2.0
                            }
                        }
                        None => {
                            if i.terrain {
                                0.0
                            } else {
                                1.0
                            }
                        }
                    };
                    ImpactInfo::Struck { impact: i.clone(), surface }
                }
                None => ImpactInfo::Plain { point: position, normal: UP, surface: 5.0 },
            };
            self.w.impact(Shot::Bolt(r), &info);
            let (blast, expire) = {
                let d = self.ord(def);
                (d.explosion_impact.clone(), d.explosion_expire.clone())
            };
            if let Some(i) = impact {
                if let Nullable::Value(body) = i.body {
                    self.w.hit(body, DefArg::Ordnance(def), owner, direction, i.point);
                }
                if let Some(u) = i.unit {
                    self.w.hit_unit(u, DefArg::Ordnance(def), Point::Fresh(i.point), owner, i.part, direction);
                }
                // A bolt with an explosion (the orbital strike's) sets it off there.
                if blast.truthy() {
                    self.w.explosion(&blast, add_scaled(i.point, i.normal, 0.2), owner);
                }
                self.bolt(r).impact = None;
            } else if expire.truthy() {
                // A bolt that bursts at the end of its flight (the AAA turret's flak).
                self.w.explosion(&expire, position, owner);
            }
        }
    }

    fn step_bolt_swbf2(&mut self, r: Ref<Bolt>, dt: f64, history_tick: Option<f64>) {
        let (def, life, start, direction, speed, owner, ignore_body, prev_flown) = {
            let b = self.bolt(r);
            let prev_flown = b.flown;
            b.previous_flown = Some(b.flown);
            b.previous_drawn = Some(b.drawn);
            (b.def, b.life, b.position, b.direction, b.speed, b.owner, b.ignore_body, prev_flown)
        };
        let step = js_min(dt, life);
        self.s().ordnance.start = start;
        self.bolt(r).position = add_scaled(start, direction, speed * step);
        let moving = self.w.cast_moving(start, direction, speed * step, Out::Hit, nullable(ignore_body));
        let unit_hit = match self.cast_units(start, direction, moving.map_or(speed * step, |h| h.distance), owner, history_tick, ignore_body, None, true) {
            Some(u) => Some(u),
            None => self.rider_behind(start, direction, moving, speed * life, owner, history_tick, ignore_body, true),
        };
        // A 2005 auto turret nearer than what else the step meets stops it.
        let reach = unit_hit.as_ref().map(|u| distance_to(start, u.point)).or(moving.as_ref().map(|h| h.distance)).unwrap_or(speed * step);
        let turret = self.turret_struck(start, direction, reach);
        if let Some((_, at)) = turret {
            let point = add_scaled(start, direction, at);
            let b = self.bolt(r);
            b.position = point;
            b.life = 0.0;
            b.impact = Some(Impact { point, normal: scale(direction, -1.0), terrain: false, body: Nullable::Null, unit: None, part: Nullable::Undefined });
        } else if let Some(u) = unit_hit {
            let b = self.bolt(r);
            b.position = u.point;
            b.life = 0.0;
            b.impact = Some(Impact { point: u.point, normal: u.normal, terrain: false, body: Nullable::Null, unit: Some(u.unit), part: u.part });
        } else if let Some(h) = moving {
            let b = self.bolt(r);
            b.position = h.point;
            b.life = 0.0;
            b.impact = Some(Impact { point: h.point, normal: h.normal, terrain: false, body: nullable(h.body), unit: None, part: Nullable::Undefined });
        }
        if self.bolt(r).life > 0.0 {
            let position = self.bolt(r).position;
            if let Some(wet) = self.w.water_crossing(start, position) {
                self.bolt(r).life = 0.0;
                self.w.impact(Shot::Bolt(r), &ImpactInfo::Plain { point: wet, normal: UP, surface: 4.0 });
                self.bolt(r).impact = None;
                return;
            }
        }
        let longest = {
            let d = self.ord(def);
            js_max(js_max(d.laser_length.or(1.0), d.glow()), d.blur_length.or(0.0))
        };
        let (life, impact, position) = {
            let b = self.bolt(r);
            b.flown += speed * step;
            b.drawn = js_min(b.drawn + speed * dt, longest);
            b.life -= dt;
            (b.life, b.impact.clone(), b.position)
        };
        if life <= 0.0 {
            let info = match &impact {
                Some(i) => {
                    let surface = match i.unit {
                        Some(u) => {
                            if self.w.is_droid(u) {
                                3.0
                            } else {
                                2.0
                            }
                        }
                        None => {
                            if i.terrain {
                                0.0
                            } else {
                                1.0
                            }
                        }
                    };
                    ImpactInfo::Struck { impact: i.clone(), surface }
                }
                None => ImpactInfo::Plain { point: position, normal: UP, surface: 5.0 },
            };
            self.w.impact(Shot::Bolt(r), &info);
            let (blast, expire) = {
                let d = self.ord(def);
                (d.explosion_impact.clone(), d.explosion_expire.clone())
            };
            if let Some(i) = impact {
                let age = if speed > 1e-6 { (prev_flown + distance_to(start, i.point)) / speed } else { 0.0 };
                let initial = self.bolt(r).charge_damage;
                let def_arg = self.impact_damage(def, age, initial);
                if let Some((item, _)) = turret {
                    let team = self.s().item.get(item).map_or(0.0, |t| t.team);
                    let amount = self.w.turret_damage(def_arg, owner, team);
                    if amount > 0.0 {
                        self.hurt(item, amount);
                    }
                }
                if let Nullable::Value(body) = i.body {
                    self.w.hit(body, def_arg, owner, direction, i.point);
                }
                if let Some(u) = i.unit {
                    self.w.hit_unit(u, def_arg, Point::Fresh(i.point), owner, i.part, direction);
                }
                if blast.truthy() {
                    self.w.explosion(&blast, add_scaled(i.point, i.normal, 0.2), owner);
                }
                self.bolt(r).impact = None;
            } else if expire.truthy() {
                self.w.explosion(&expire, position, owner);
            }
        }
    }

    /// stepGrenade.
    fn step_grenade(&mut self, r: Ref<Grenade>, dt: f64) {
        let def = self.grenade(r).def;
        let fuse_life = self.ord(def).life_span.or(0.0);
        let (resting, age) = {
            let g = self.grenade(r);
            let age = g.flight;
            g.flight += dt;
            (g.resting, age)
        };
        if !resting {
            // How fast it sinks in water: 0.2 m/s in the 2004 game, 2 m/s for the 2005 sticky class.
            let swbf2 = self.w.battle_family() == bfe_family::GameFamily::Swbf2;
            let sink = if swbf2 { -2.0 } else { -0.2 };
            let (sinking, previous, position) = {
                let g = self.grenade(r);
                if g.sinking == Some(true) {
                    g.velocity = [0.0, sink, 0.0];
                } else {
                    g.velocity[1] += g.gravity * dt;
                }
                g.previous = g.position;
                g.position = add_scaled(g.position, g.velocity, dt);
                (g.sinking, g.previous, g.position)
            };
            let water = if sinking == Some(true) { None } else { self.w.water_crossing(previous, position) };
            // A spear carries direct damage and no blast. Only its first flight
            // can deal damage. After a bounce or immersion it is an ordinary grenade.
            let direct = swbf2 && sinking != Some(true) && self.grenade(r).touched != Some(true)
                && self.ord(def).direct_throw();
            if direct {
                self.sweep_throw(r, previous, water.unwrap_or(position), age);
                if self.grenade(r).gone == Some(true) {
                    return;
                }
            }
            // A surface that turned the throw before the water kept it dry.
            let enters_water = water.is_some() && !(direct && self.grenade(r).touched == Some(true));
            if enters_water {
                let g = self.grenade(r);
                g.sinking = Some(true);
                g.velocity = [0.0, sink, 0.0];
                if g.fuse.is_none() {
                    g.fuse = Some(fuse_life);
                }
            }
            // The dry sweep ends at the waterline. The usual grenade sweep
            // still has to catch the bottom on the very step it enters water.
            if !direct || enters_water {
                self.bounce(r);
            }
            let g = self.grenade(r);
            g.quaternion = multiply(g.quaternion, axis_angle(g.spin, math::length(g.velocity) * dt * 2.0));
        }
        let explode = {
            let g = self.grenade(r);
            if g.resting && g.fuse.is_none() {
                g.fuse = Some(fuse_life);
            }
            if let Some(f) = g.fuse {
                g.fuse = Some(f - dt);
            }
            g.fuse.is_some_and(|f| f <= 0.0) || g.flight > MAX_FLIGHT || g.position[1] < FLOOR
        };
        if explode {
            self.explode(r);
        }
    }

    /// Use the same unpadded segment for soldiers and scenery. A surface
    /// within the grenade bounce margin can still be a tick away.
    fn sweep_throw(&mut self, r: Ref<Grenade>, origin: Vec3, end: Vec3, age: f64) {
        let ray = sub(end, origin);
        let length = math::length(ray);
        if length < 1e-6 {
            return;
        }
        let ray = divide(ray, length);
        self.s().ordnance.start = origin;
        let wall = self.w.cast(origin, ray, length, Out::Hit, Nullable::Undefined, None);
        let g = self.grenade(r);
        let (def, owner, velocity) = (g.def, g.owner, g.velocity);
        let far = wall.map_or(length, |h| h.distance);
        if let Some(hit) = self.cast_units(origin, ray, far, owner, None, None, None, true) {
            let g = self.grenade(r);
            g.position = hit.point;
            g.gone = Some(true);
            let surface = if self.w.is_droid(hit.unit) { 3.0 } else { 2.0 };
            self.w.impact(Shot::Grenade(r), &ImpactInfo::Plain { point: hit.point, normal: hit.normal, surface });
            let damage = self.scaled_def(def, age + hit.distance / math::length(velocity));
            self.w.hit_unit(hit.unit, damage, Point::UnitHit(hit.point), owner, hit.part, ray);
        } else if let Some(hit) = wall {
            // Scenery can have a collision body too. Only game objects
            // receive the direct hit, with their usual health and team scales.
            if let Some(body) = hit.body.filter(|&body| self.w.vehicle_body(body) || self.w.building_state(body).is_some()) {
                let g = self.grenade(r);
                g.position = hit.point;
                g.gone = Some(true);
                self.w.impact(Shot::Grenade(r), &ImpactInfo::Plain { point: hit.point, normal: hit.normal, surface: 1.0 });
                let damage = self.scaled_def(def, age + hit.distance / math::length(velocity));
                self.w.hit(body, damage, owner, ray, hit.point);
                return;
            }
            self.bounce_at(r, hit);
        }
    }

    /// bounce: sweep from just behind where the grenade was to
    /// just past where it is.
    fn bounce(&mut self, r: Ref<Grenade>) {
        let g = self.grenade(r);
        let previous = g.previous;
        let ray = sub(g.position, previous);
        let length = math::length(ray);
        if length < 1e-6 {
            return;
        }
        let ray = divide(ray, length);
        let start = add_scaled(previous, ray, -0.1);
        self.s().ordnance.start = start;
        if let Some(hit) = self.w.cast(start, ray, length + 0.3, Out::Hit, Nullable::Undefined, None) {
            self.bounce_at(r, hit);
        }
    }

    fn bounce_at(&mut self, r: Ref<Grenade>, hit: Hit) {
        let def = self.grenade(r).def;
        let n = hit.normal;
        let v = self.grenade(r).velocity;
        let d = dot(v, n);
        if d >= 0.0 {
            return;
        }
        let at = add_scaled(hit.point, n, 0.1);
        self.grenade(r).position = at;
        self.w.bounce(def, at, -d);
        if self.grenade(r).touched != Some(true) {
            self.grenade(r).touched = Some(true);
            self.w.grenade_contact(r);
        }
        let sticks = self.sticks(def, &hit);
        let swbf2 = self.w.battle_family() == bfe_family::GameFamily::Swbf2;
        let g = self.grenade(r);
        if sticks {
            // The 2005 sticky class holds 1 cm off what it met (it bounces from 10 cm off it).
            if swbf2 {
                g.position = add_scaled(hit.point, n, 0.01);
            }
            g.velocity = [0.0, 0.0, 0.0];
            g.resting = true;
            if let Some(body) = hit.body {
                self.w.attach_grenade(r, body, true);
            }
            return;
        }
        let mut v = add_scaled(g.velocity, n, -d);
        let along = math::length(v);
        if along > 0.0 {
            v = scale(v, js_max(along - js_min(FRICTION * -d, along), 0.0) / along);
        }
        v = add_scaled(v, n, RESTITUTION * -d);
        g.velocity = v;
        if math::length(v) < SLOW {
            g.slow += 1.0;
            if g.slow >= SLOW_BOUNCES {
                g.velocity = [0.0, 0.0, 0.0];
                g.resting = true;
                if let Some(body) = hit.body {
                    self.w.attach_grenade(r, body, false);
                }
            }
        }
    }

    /// Whether a grenade of `def` holds to what `hit` met. Ridden animals are
    /// met as living bodies (stock grenades bounce off them); vehicles follow
    /// StickVehicle in both games; terrain follows StickTerrain. On other
    /// surfaces, 2004 follows StickBuilding while 2005 holds only to a building
    /// body in a matching state (built, destroyed or unbuilt).
    fn sticks(&mut self, def: DefId, hit: &Hit) -> bool {
        if hit.terrain {
            return self.ord(def).stick_terrain.positive();
        }
        if let Some(body) = hit.body {
            if let Some(hull) = self.w.hull_of(body) {
                if self.w.creature(hull) {
                    return false;
                }
                return self.ord(def).stick_vehicle.positive();
            }
            if self.w.vehicle_body(body) {
                return self.ord(def).stick_vehicle.positive();
            }
        }
        if self.w.battle_family() != bfe_family::GameFamily::Swbf2 {
            return self.ord(def).stick_building.positive();
        }
        let Some(body) = hit.body else { return false };
        let state = self.w.building_state(body);
        let o = self.ord(def);
        match state {
            Some(crate::battle::props::State::Built) => o.stick_building.positive(),
            Some(crate::battle::props::State::Destroyed) => o.stick_building_dead.positive(),
            Some(crate::battle::props::State::Unbuilt) => o.stick_building_unbuilt.positive(),
            None => false,
        }
    }

    /// explode (a grenade's).
    fn explode(&mut self, r: Ref<Grenade>) {
        let (def, position, owner) = {
            let g = self.grenade(r);
            g.gone = Some(true);
            (g.def, g.position, g.owner)
        };
        if trace::enabled() {
            let notice=crate::gen::F3OrdnanceNotice {key:crate::gen::F3OrdnanceKey {
                kind:crate::gen::F3ProjectileKind::Grenade,slot:r.slot,generation:r.gen},point:position,surface:5.,..Default::default()};
            trace::end(&notice,None);
        }
        let expire = self.ord(def).explosion_expire.clone();
        if expire.truthy() {
            self.w.explosion(&expire, position, owner);
        }
    }

    /// castUnits: the first unit a segment meets (the world
    /// says which may be struck). `mount`: the hull a round has gone
    /// through to its riders (riderBehind). `bubbles`: whether a droideka's
    /// shield bubble stops it (rounds and bolts do; beams do not).
    #[allow(clippy::too_many_arguments)]
    fn cast_units(&mut self, origin: Vec3, direction: Vec3, far: f64, owner: OrdnanceOwner, history_tick: Option<f64>, ignore_body: Option<Ref<Body>>, mount: Option<Ref<Vehicle>>, bubbles: bool) -> Option<UnitHit> {
        if far <= 0.0 {
            return None;
        }
        self.w.raycast_units(origin, direction, far, owner, history_tick, ignore_body, mount, bubbles)
    }

    /// riderBehind: a round that met a hull whose collision
    /// doesn't keep rounds off its riders goes on through it to a rider of
    /// it, if it crosses his body before anything else.
    #[allow(clippy::too_many_arguments)]
    fn rider_behind(&mut self, origin: Vec3, direction: Vec3, hit: Option<Hit>, far: f64, owner: OrdnanceOwner, history_tick: Option<f64>, ignore_body: Option<Ref<Body>>, moving: bool) -> Option<UnitHit> {
        // hit?.body
        let body = match hit {
            Some(h) => nullable(h.body),
            None => Nullable::Undefined,
        };
        let mount = self.w.rider_mount(body)?;
        let hit = hit.expect("a hull's riders are struck through what the round hit");
        let reach = js_min(far, hit.distance + 2.0 * or(mount.bound_radius, 1.0));
        let next = if moving {
            self.w.cast_moving(origin, direction, reach, Out::Behind, mount.body)
        } else {
            self.w.cast(origin, direction, reach, Out::Behind, mount.body, None)
        };
        self.cast_units(origin, direction, next.map_or(reach, |n| n.distance), owner, history_tick, ignore_body, Some(mount.vehicle), false)
    }
}

/// orient: nose (+z) along the flight, its x across the world's up.
fn orient(velocity: Vec3, quaternion: &mut Quat) {
    let forward = normalize(velocity);
    if length_sq(forward) < 1e-8 {
        return;
    }
    let mut right = cross(UP, forward);
    if length_sq(right) < 1e-8 {
        right = [1.0, 0.0, 0.0];
    }
    let right = normalize(right);
    let up = cross(forward, right);
    *quaternion = from_basis(right, up, forward);
}

/// healthScale for the share of an item's blast.
pub fn blast_distance(position: Vec3, center: Vec3, radius: f64) -> f64 {
    distance_to(center, position) - 0.5 * radius
}

pub(crate) mod trace;

#[cfg(test)]
mod direct_hit;

#[cfg(test)]
mod beam_tests {
    use super::*;
    use crate::ordnance::defs::Swbf2OrdnanceTuning;

    struct FakeBeamWorld {
        store: Store,
        strings: Strings,
        defs: Defs,
        cast_far: Option<f64>,
        static_hit: Option<Hit>,
        pierce_hits: Vec<UnitHit>,
        damaged: Vec<(Ref<Unit>, f64)>,
        // Standing 2005 auto turrets; each hit on one does 7 damage.
        turrets: Vec<crate::items::TurretState>,
        // The battle's game (none: the 2004 game's), and what the static hit's body is: a hull's, a building's.
        family: Option<bfe_family::GameFamily>,
        hull: Option<Ref<Vehicle>>,
        building: Option<crate::battle::props::State>,
        // Where every step crosses into water (none: there is no water).
        water: Option<Vec3>,
        // Where each blast went off.
        blasts: Vec<Vec3>,
        body_hits: Vec<(Ref<Body>, DefArg)>,
        // A saber turns rounds away, and has turned away this many (none: nobody guards).
        deflected: Option<u32>,
    }

    impl World for FakeBeamWorld {
        fn infantry_projectiles(&self) -> bool { true }
        fn guard_active(&self) -> bool { self.deflected.is_some() }
        fn redirect_projectile(&mut self, _: GuardProjectile, _: UnitHit) -> bool { self.deflected = self.deflected.map(|n| n + 1); true }
        fn battle_family(&self) -> bfe_family::GameFamily { self.family.unwrap_or(bfe_family::GameFamily::Swbf1) }
        fn hull_of(&mut self, _: Ref<Body>) -> Option<Ref<Vehicle>> { self.hull }
        fn building_state(&mut self, _: Ref<Body>) -> Option<crate::battle::props::State> { self.building }
        fn turrets(&mut self) -> Option<&mut Vec<crate::items::TurretState>> { Some(&mut self.turrets) }
        fn turret_damage(&mut self, _def: DefArg, _owner: OrdnanceOwner, _team: f64) -> f64 { 7.0 }
        fn store(&self) -> &Store { &self.store }
        fn store_mut(&mut self) -> &mut Store { &mut self.store }
        fn strings_mut(&mut self) -> &mut Strings { &mut self.strings }
        fn definitions(&self) -> &Defs { &self.defs }
        fn cast(&mut self, _: Vec3, _: Vec3, far: f64, out: Out, _: Nullable<Ref<Body>>, fixed: Option<bool>) -> Option<Hit> {
            self.cast_far = Some(far);
            self.static_hit.filter(|hit| hit.distance <= far && out == Out::Hit && !(fixed == Some(true) && self.hull.is_some()))
        }
        fn cast_moving(&mut self, _: Vec3, _: Vec3, far: f64, out: Out, _: Nullable<Ref<Body>>) -> Option<Hit> {
            self.static_hit.filter(|hit| self.hull.is_some() && hit.distance <= far && out == Out::Hit)
        }
        fn raycast_units(&mut self, _: Vec3, _: Vec3, far: f64, _: OrdnanceOwner, _: Option<f64>, _: Option<Ref<Body>>, _: Option<Ref<Vehicle>>, _: bool) -> Option<UnitHit> {
            self.pierce_hits.first().copied().filter(|u| u.distance < far)
        }
        fn raycast_units_piercing(&mut self, _: Vec3, _: Vec3, far: f64, _: OrdnanceOwner, _: Option<f64>, _: Option<Ref<Body>>) -> Vec<UnitHit> {
            self.pierce_hits.iter().copied().filter(|u| u.distance <= far).collect()
        }
        fn rider_mount(&mut self, body: Nullable<Ref<Body>>) -> Option<RiderMount> {
            let Nullable::Value(_) = body else { return None };
            Some(RiderMount { vehicle: self.hull?, bound_radius: 1.0, body })
        }
        fn fat_query(&mut self, _: Vec3, _: f64, _: OrdnanceOwner, _: &RefSet<Unit>, _: Option<Ref<Body>>) -> Option<Vec<Ref<Unit>>> { None }
        fn unit_sphere(&mut self, _: Ref<Unit>) -> Option<(Vec3, f64)> { None }
        fn is_droid(&mut self, _: Ref<Unit>) -> bool { false }
        fn gone(&mut self, _: BeamSource) -> bool { false }
        fn beam_local_origin(&mut self, _: BeamSource, _: Vec3) -> Option<Vec3> { None }
        fn beam_pose(&mut self, _: BeamSource, _: Vec3, _: &mut Vec3, _: &mut Vec3) {}
        fn shot_tick(&mut self, _: OrdnanceOwner, _: f64) -> Nullable<f64> { Nullable::Null }
        fn history_tick(&mut self) -> f64 { 0.0 }
        fn shooter(&mut self, _: OrdnanceOwner, _: f64) -> Shooter { Shooter { fire_id: 0.0, unit: 0.0, generation: 0.0 } }
        fn missile_target(&mut self, _: f64, _: f64, _: Vec3, _: Vec3) -> Option<Vec3> { None }
        fn navigate_missile(&mut self, _: Vec3, _: &mut Vec3, _: Option<StrId>, _: f64, _: f64, _: f64) -> f64 { -1.0 }
        fn water_crossing(&mut self, _: Vec3, _: Vec3) -> Option<Vec3> { self.water }
        fn waver(&mut self) -> f64 { 0.0 }
        fn spin(&mut self) -> f64 { 0.0 }
        fn explosion(&mut self, _: &Field, at: Vec3, _: OrdnanceOwner) { self.blasts.push(at); }
        fn hit(&mut self, body: Ref<Body>, def: DefArg, _: OrdnanceOwner, _: Vec3, _: Vec3) {
            self.body_hits.push((body, def));
        }
        fn hit_unit(&mut self, unit: Ref<Unit>, def: DefArg, _: Point, _: OrdnanceOwner, _: Nullable<HitPart>, _: Vec3) {
            let dmg = match def {
                DefArg::Beam(r) => self.store.beam.get(r).and_then(|b| b.damage).unwrap_or(0.0),
                DefArg::Scaled(_, d) => d,
                DefArg::Ordnance(id) => self.defs.ordnance(id).damage.or(0.0),
            };
            self.damaged.push((unit, dmg));
        }
        fn projectile(&mut self, _: Shot, _: ShotKind) {}
        fn launch(&mut self, _: Ref<Bolt>, _: Nullable<f64>) {}
        fn impact(&mut self, _: Shot, _: &ImpactInfo) {}
        fn grenade_contact(&mut self, _: Ref<Grenade>) {}
        fn bounce(&mut self, _: DefId, _: Vec3, _: f64) {}
        fn item_cast(&mut self, _: Vec3, _: Vec3, _: f64) -> Option<Hit> { None }
        fn blocked(&mut self, _: Vec3, _: Vec3) -> bool { false }
        fn item_water_crossing(&mut self, _: Vec3, _: Vec3) -> Option<Vec3> { None }
        fn item_model(&mut self, _: DefId) -> ItemModel { ItemModel { mesh: false, radius: 0.1, center: None } }
        fn owner_key(&mut self, _: ItemOwner) -> String { String::new() }
        fn drop_roll(&mut self) -> f64 { 1.0 }
        fn explode(&mut self, _: &Field, _: Vec3, _: ItemOwner) {}
        fn watch(&mut self, _: usize, _: f64) -> Watched { Watched { relation: 0.0, center: [0.0; 3], radius: 0.0, velocity: [0.0; 3] } }
        fn standing(&mut self, _: usize) -> Vec3 { [0.0; 3] }
        fn give(&mut self, _: usize, _: DefId) -> bool { false }
        fn pickup(&mut self, _: DefId, _: Vec3) {}
    }

    #[test]
    fn swbf2_pass_through_beam_honors_range_and_pierces_multiple_units() {
        let mut defs = Defs::default();
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("beam".into()),
            "LifeSpan" => Field::Num(0.20),
            "Damage" => Field::Num(120.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning {
            range: Some(250.0),
            pass_through: true,
            ..Default::default()
        });
        let u1 = Ref::<Unit>::new(1, 1);
        let u2 = Ref::<Unit>::new(2, 1);
        let u3 = Ref::<Unit>::new(3, 1);
        let mut world = FakeBeamWorld {
            store: Store::default(),
            strings: Strings::default(),
            defs,
            cast_far: None,
            static_hit: Some(Hit { distance: 60.0, point: [0.0, 1.0, 60.0], normal: [0.0, 0.0, -1.0], terrain: false, body: None }),
            pierce_hits: vec![
                UnitHit { unit: u1, distance: 12.0, point: [0.0, 1.0, 12.0], normal: [0.0, 0.0, -1.0], part: Nullable::Value(HitPart::Body) },
                UnitHit { unit: u2, distance: 34.0, point: [0.0, 1.0, 34.0], normal: [0.0, 0.0, -1.0], part: Nullable::Value(HitPart::Head) },
                // Behind the static wall at 60 m: must not be hit.
                UnitHit { unit: u3, distance: 75.0, point: [0.0, 1.0, 75.0], normal: [0.0, 0.0, -1.0], part: Nullable::Value(HitPart::Body) },
            ],
            damaged: Vec::new(),
            turrets: Vec::new(), family: None, hull: None, building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None,
        };
        let mut cx = Cx::new(&mut world);
        cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
        cx.update(0.05);
        assert_eq!(world.cast_far, Some(250.0));
        let beam = world.store.beam.get(world.store.ordnance.beams[0]).unwrap();
        assert_eq!(beam.end, [0.0, 1.0, 60.0]);
        assert_eq!(world.damaged.len(), 2);
        assert_eq!(world.damaged[0].0, u1);
        assert_eq!(world.damaged[1].0, u2);
        // 0.05 / 0.20 of 120 = 30 damage per pierced target on this tick.
        assert!((world.damaged[0].1 - 30.0).abs() < 1e-9);
        assert!((world.damaged[1].1 - 30.0).abs() < 1e-9);
    }

    #[test]
    fn a_direct_throw_can_hit_only_before_crossing_water_and_uses_the_age_at_impact() {
        let unit = Ref::new(2, 1);
        for (distance, floor) in [(0.25, None), (0.75, None), (0.75, Some(0.2)), (0.75, Some(0.7))] {
            let mut defs = Defs::default();
            defs.ordnance.push(OrdnanceDef::read(|k| match k {
                "base" => Field::Str("sticky".into()),
                "Velocity" => Field::Num(60.),
                "Gravity" => Field::Num(0.),
                "Damage" => Field::Num(40.),
                "LifeSpan" => Field::Num(2.),
                _ => Field::Undefined,
            }));
            defs.swbf2_tuning.push(Swbf2OrdnanceTuning {
                damage_final: Some(0.), damage_transition_period: 1. / 60., ..Default::default()
            });
            let hit = UnitHit { unit, distance, point: [0., 1. - distance, 0.], normal: UP, part: Nullable::Value(HitPart::Body) };
            let static_hit = floor.map(|y| Hit { distance: 1. - y, point: [0., y, 0.], normal: UP, terrain: true, body: None });
            let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
                static_hit, pierce_hits: vec![hit], damaged: Vec::new(), turrets: Vec::new(), family: Some(bfe_family::GameFamily::Swbf2),
                hull: None, building: None, water: Some([0., 0.4, 0.]), blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
            let mut cx = Cx::new(&mut world);
            cx.fire_round(DefId(0), [0., 1., 0.], [0., -1., 0.], OrdnanceOwner::Player, None, None, BeamSource::Null, 0., None, None);
            cx.update(1. / 60.);
            if distance < 0.6 {
                assert_eq!(world.damaged, [(unit, 30.)], "one quarter of the damage transition has elapsed");
                assert!(world.store.ordnance.grenades.is_empty());
            } else {
                assert!(world.damaged.is_empty());
                let g = world.store.grenade.get(world.store.ordnance.grenades[0]).unwrap();
                if let Some(y) = floor {
                    assert_eq!(g.position[1], y + 0.1);
                    assert_eq!(g.touched, Some(true));
                    assert_eq!(g.sinking == Some(true), y < 0.4);
                    assert_eq!(g.velocity[1], RESTITUTION * if y < 0.4 { 2. } else { 60. });
                    if y > 0.4 {
                        assert_eq!(world.cast_far, Some(0.6), "a dry bounce must not cast again");
                    }
                } else {
                    assert_eq!(g.sinking, Some(true));
                }
            }
        }
    }

    #[test]
    fn a_direct_throw_hits_a_hull_or_building_once_but_bounces_off_scenery() {
        let body = Ref::new(1, 1);
        for (hull, building) in [(true, None), (false, Some(crate::battle::props::State::Built)), (false, None)] {
            let mut defs = Defs::default();
            defs.ordnance.push(OrdnanceDef::read(|k| match k {
                "base" => Field::Str("sticky".into()),
                "Velocity" => Field::Num(60.),
                "Gravity" => Field::Num(0.),
                "Damage" => Field::Num(200.),
                "LifeSpan" => Field::Num(2.),
                _ => Field::Undefined,
            }));
            let static_hit = Some(Hit { distance: 0.5, point: [0., 0., 0.], normal: UP, terrain: false, body: Some(body) });
            let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
                static_hit, pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family: Some(bfe_family::GameFamily::Swbf2),
                hull: hull.then(|| Ref::new(2, 1)), building, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
            let mut cx = Cx::new(&mut world);
            cx.fire_round(DefId(0), [0., 0.5, 0.], [0., -1., 0.], OrdnanceOwner::Player, None, None, BeamSource::Null, 0., None, None);
            cx.update(1. / 60.);
            cx.update(1. / 60.);
            if hull || building.is_some() {
                assert!(matches!(world.body_hits.as_slice(), [(hit, DefArg::Ordnance(DefId(0)))] if *hit == body));
                assert!(world.store.ordnance.grenades.is_empty());
            } else {
                assert!(world.body_hits.is_empty());
                assert_eq!(world.store.ordnance.grenades.len(), 1);
            }
        }
    }

    #[test]
    fn only_a_non_explosive_2005_sticky_round_can_deal_a_direct_hit() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        for (family, base, damage, blast) in [
            (Swbf1, "sticky", 11., ""),
            (Swbf2, "grenade", 11., ""),
            (Swbf2, "sticky", 0., ""),
            (Swbf2, "sticky", 11., "ExplosionImpact"),
            (Swbf2, "sticky", 11., "ExplosionExpire"),
        ] {
            let mut defs = Defs::default();
            defs.ordnance.push(OrdnanceDef::read(|k| match k {
                "base" => Field::Str(base.into()),
                "Damage" => Field::Num(damage),
                "Velocity" => Field::Num(36.),
                k if k == blast => Field::Explosion(DefId(0)),
                _ => Field::Undefined,
            }));
            let hit = UnitHit { unit: Ref::new(1, 1), distance: 0.4, point: [0., 1., 0.3],
                normal: [0., 0., -1.], part: Nullable::Value(HitPart::Body) };
            let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
                static_hit: None, pierce_hits: vec![hit], damaged: Vec::new(), turrets: Vec::new(), family: Some(family),
                hull: None, building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
            let mut cx = Cx::new(&mut world);
            cx.fire_round(DefId(0), [0., 1., 0.], [0., 0., 1.], OrdnanceOwner::Player, None, None, BeamSource::Null, 0., None, None);
            cx.update(1. / 60.);
            assert!(world.damaged.is_empty() && world.blasts.is_empty());
            assert_eq!(world.store.ordnance.grenades.len(), 1);
        }
    }

    /// A thermal detonator thrown straight down onto a floor at y 0 (the fake world's static hit: the terrain
    /// or not, a body or not, that body a hull's or a building's): its upward speed and whether it rests after
    /// the tick it meets the floor. The class is the 2005 game's: sticky, holding to vehicles and standing
    /// buildings, never to the terrain or a destroyed building.
    fn thermal_on_floor(family: Option<bfe_family::GameFamily>, terrain: bool, body: bool, hull: bool, building: Option<crate::battle::props::State>) -> (f64, bool) {
        let (up, resting, _) = thermal_dropped(family, Some((terrain, body, hull, building)), None);
        (up, resting)
    }

    /// The same throw onto the fake world's floor (`floor`: whether it is the terrain, a body, a hull's, a
    /// building's; none: no floor) or into its water (crossed at `water`): upward speed, rest, height after a tick.
    fn thermal_dropped(family: Option<bfe_family::GameFamily>, floor: Option<(bool, bool, bool, Option<crate::battle::props::State>)>, water: Option<Vec3>) -> (f64, bool, f64) {
        let (terrain, body, hull, building) = floor.unwrap_or((false, false, false, None));
        let mut defs = Defs::default();
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("sticky".into()),
            "Velocity" => Field::Num(25.0),
            "Gravity" => Field::Num(1.25),
            "LifeSpan" => Field::Num(0.6),
            "StickTerrain" | "StickBuildingDead" => Field::Num(0.0),
            "StickBuilding" | "StickVehicle" => Field::Num(1.0),
            _ => Field::Undefined,
        }));
        let static_hit = floor.map(|_| Hit { distance: 0.2, point: [0.0, 0.0, 0.0], normal: [0.0, 1.0, 0.0], terrain, body: body.then(|| Ref::new(1, 1)) });
        let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None, static_hit,
            pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family, hull: hull.then(|| Ref::new(2, 1)), building, water,
            blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
        let mut cx = Cx::new(&mut world);
        cx.fire_round(DefId(0), [0.0, 0.3, 0.0], [0.0, -1.0, 0.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
        cx.update(1.0 / 60.0);
        let r = cx.s().ordnance.grenades[0];
        let g = cx.s().grenade.get(r).expect("the grenade is still out");
        (g.velocity[1], g.resting, g.position[1])
    }

    /// A straight round (the 2004 rocket: 40 m/s, one 300 blast named as both its ExplosionImpact and its
    /// ExplosionExpire) that meets a wall bursts once, by its impact blast, 0.2 m off the wall; one that meets
    /// nothing expires once where its life runs out.
    #[test]
    fn a_round_that_meets_a_wall_bursts_once_and_only_one_that_runs_out_expires() {
        let world_with = |life: f64, wall: bool| {
            let mut defs = Defs::default();
            defs.ordnance.push(OrdnanceDef::read(|k| match k {
                "base" => Field::Str("bullet".into()),
                "Velocity" => Field::Num(40.0),
                "LifeSpan" => Field::Num(life),
                "Damage" => Field::Num(120.0),
                "ExplosionImpact" | "ExplosionExpire" => Field::Explosion(DefId(0)),
                _ => Field::Undefined,
            }));
            FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
                static_hit: wall.then_some(Hit { distance: 1.0, point: [0.0, 1.0, 1.0], normal: [0.0, 0.0, -1.0], terrain: false, body: None }),
                pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family: None, hull: None, building: None, water: None,
                blasts: Vec::new(), body_hits: Vec::new(), deflected: None }
        };
        let fly = |world: &mut FakeBeamWorld| {
            let mut cx = Cx::new(world);
            cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
            for _ in 0..20 {
                cx.update(1.0 / 60.0);
            }
        };
        let mut world = world_with(8.0, true);
        fly(&mut world);
        assert_eq!(world.blasts, vec![[0.0, 1.0, 0.8]], "one burst, 0.2 m off the wall");
        let mut world = world_with(0.1, false);
        fly(&mut world);
        assert_eq!(world.blasts.len(), 1, "one expiry: {:?}", world.blasts);
        assert!((world.blasts[0][2] - 4.0).abs() < 1e-9, "where its life ran out: {:?}", world.blasts);
    }

    /// A bullet crosses 33 m in one step, so the step can meet a soldier and then the water behind him: the
    /// soldier is hit (or his saber turns the round away), and only what lies past the waterline is spared.
    #[test]
    fn a_bullet_hits_who_stands_before_the_water_it_would_reach_in_the_same_step() {
        let fired = |distance: f64, deflected: Option<u32>| {
            let mut defs = Defs::default();
            defs.ordnance.push(OrdnanceDef::read(|k| match k {
                "base" => Field::Str("bullet".into()),
                "Velocity" => Field::Num(2000.0),
                "LifeSpan" => Field::Num(0.1),
                "Damage" => Field::Num(65.0),
                "ExplosionImpact" => Field::Explosion(DefId(0)),
                _ => Field::Undefined,
            }));
            let hit = UnitHit { unit: Ref::new(1, 1), distance, point: [0.0, 1.0, distance], normal: [0.0, 0.0, -1.0], part: Nullable::Value(HitPart::Body) };
            let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None, static_hit: None,
                pierce_hits: vec![hit], damaged: Vec::new(), turrets: Vec::new(), family: None, hull: None, building: None,
                water: Some([0.0, 0.0, 20.0]), blasts: Vec::new(), body_hits: Vec::new(), deflected };
            let mut cx = Cx::new(&mut world);
            cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, -0.05, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
            cx.update(1.0 / 60.0);
            (world.damaged.len(), world.blasts.iter().map(|b| b[2]).collect::<Vec<_>>(), world.deflected)
        };
        assert_eq!(fired(3.0, None), (1, vec![2.8], None), "the soldier before the water is hit");
        assert_eq!(fired(3.0, Some(0)), (0, vec![], Some(1)), "his saber turns it away");
        assert_eq!(fired(25.0, None), (0, vec![20.0], None), "it ends in the water before the soldier behind it");
    }

    #[test]
    fn the_waterline_limits_the_search_for_a_rider_through_a_mount() {
        // The mount is 1 m away and the rider 1.5 m away. Move the water across the rider.
        for (base, guard) in [("bullet", None), ("bullet", Some(0)), ("shell", None)] {
            for level in [0.0, 0.75] {
                let mut defs = Defs::default();
                defs.ordnance.push(OrdnanceDef::read(|k| match k {
                    "base" => Field::Str(base.into()),
                    "Velocity" => Field::Num(180.0),
                    "LifeSpan" => Field::Num(1.0),
                    "Damage" => Field::Num(10.0),
                    _ => Field::Undefined,
                }));
                let mount = Hit { distance: 1.0, point: [0., 1., 0.], normal: UP, terrain: false, body: Some(Ref::new(1, 1)) };
                let rider = UnitHit { unit: Ref::new(1, 1), distance: 1.5, point: [0., 0.5, 0.], normal: UP, part: Nullable::Value(HitPart::Body) };
                let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
                    static_hit: Some(mount), pierce_hits: vec![rider], damaged: Vec::new(), turrets: Vec::new(),
                    family: Some(bfe_family::GameFamily::Swbf2), hull: Some(Ref::new(1, 1)), building: None,
                    water: Some([0., level, 0.]), blasts: Vec::new(), body_hits: Vec::new(), deflected: guard };
                let mut cx = Cx::new(&mut world);
                cx.fire_round(DefId(0), [0., 2., 0.], [0., -1., 0.], OrdnanceOwner::Player, None, None, BeamSource::Null, 0., None, None);
                cx.update(1. / 60.);
                let dry = level < rider.point[1];
                assert_eq!(world.deflected, guard.map(|_| u32::from(dry)));
                assert_eq!(world.damaged.len(), usize::from(dry && guard.is_none()), "{base} at {level}");
                assert_eq!(world.body_hits.len(), usize::from(!dry));
            }
        }
    }

    /// The 2005 sticky class holds 1 cm off what it meets and sinks in water at 2 m/s; the 2004 game's
    /// grenades hold 10 cm off and sink at 0.2 m/s.
    #[test]
    fn a_2005_thermal_detonator_holds_a_centimetre_off_and_sinks_at_two_metres_a_second() {
        use crate::battle::props::State;
        let swbf2 = Some(bfe_family::GameFamily::Swbf2);
        let (_, resting, y) = thermal_dropped(swbf2, Some((false, true, false, Some(State::Built))), None);
        assert!(resting && (y - 0.01).abs() < 1e-9, "held at {y}");
        let (_, resting, y) = thermal_dropped(None, Some((false, false, false, None)), None);
        assert!(resting && (y - 0.1).abs() < 1e-9, "the 2004 grenade held at {y}");
        let (down, resting, _) = thermal_dropped(swbf2, None, Some([0.0, 0.0, 0.0]));
        assert!(!resting && down == -2.0, "sinking at {down}");
        let (down, _, _) = thermal_dropped(None, None, Some([0.0, 0.0, 0.0]));
        assert_eq!(down, -0.2, "the 2004 grenade sinks at 0.2 m/s");
    }

    /// The 2005 thermal detonator bounces off the map's own floors and walls (no game object: the temple floors
    /// on Coruscant), off the terrain and off a destroyed building, and holds to a vehicle or a standing building.
    /// The 2004 rule is unchanged: anything that is not the terrain holds a class with StickBuilding.
    #[test]
    fn a_2005_thermal_detonator_bounces_off_the_map_and_holds_to_vehicles_and_buildings() {
        use crate::battle::props::State;
        let swbf2 = Some(bfe_family::GameFamily::Swbf2);
        let bounced = |(up, resting): (f64, bool)| !resting && up > 9.0;
        let held = |(up, resting): (f64, bool)| resting && up == 0.0;
        assert!(bounced(thermal_on_floor(swbf2, false, false, false, None)), "a floor of the map turns it away");
        assert!(bounced(thermal_on_floor(swbf2, false, true, false, None)), "a body of no game object turns it away");
        assert!(bounced(thermal_on_floor(swbf2, true, false, false, None)), "the terrain turns it away");
        assert!(bounced(thermal_on_floor(swbf2, false, true, false, Some(State::Destroyed))), "a destroyed building turns it away");
        assert!(held(thermal_on_floor(swbf2, false, true, false, Some(State::Built))), "a standing building holds it");
        assert!(held(thermal_on_floor(swbf2, false, true, true, None)), "a vehicle holds it");
        assert!(held(thermal_on_floor(None, false, false, false, None)), "the 2004 rule: anything but the terrain holds it");
        assert!(bounced(thermal_on_floor(None, true, false, false, None)), "the 2004 rule: the terrain by StickTerrain");
    }

    #[test]
    fn sticky_grenades_bounce_off_ridden_creatures_and_respect_stick_vehicle_in_both_games() {
        struct CreatureWorld {
            inner: FakeBeamWorld,
            is_creature: bool,
            attached: Vec<(Ref<Grenade>, Ref<Body>, bool)>,
        }
        impl World for CreatureWorld {
            fn battle_family(&self) -> bfe_family::GameFamily { self.inner.battle_family() }
            fn hull_of(&mut self, b: Ref<Body>) -> Option<Ref<Vehicle>> { self.inner.hull_of(b) }
            fn creature(&mut self, _: Ref<Vehicle>) -> bool { self.is_creature }
            fn attach_grenade(&mut self, g: Ref<Grenade>, b: Ref<Body>, ride: bool) { self.attached.push((g, b, ride)); }
            fn building_state(&mut self, b: Ref<Body>) -> Option<crate::battle::props::State> { self.inner.building_state(b) }
            fn store(&self) -> &Store { self.inner.store() }
            fn store_mut(&mut self) -> &mut Store { self.inner.store_mut() }
            fn strings_mut(&mut self) -> &mut Strings { self.inner.strings_mut() }
            fn definitions(&self) -> &Defs { self.inner.definitions() }
            fn cast(&mut self, o: Vec3, d: Vec3, far: f64, out: Out, ig: Nullable<Ref<Body>>, so: Option<bool>) -> Option<Hit> { self.inner.cast(o, d, far, out, ig, so) }
            fn cast_moving(&mut self, o: Vec3, d: Vec3, far: f64, out: Out, ig: Nullable<Ref<Body>>) -> Option<Hit> { self.inner.cast_moving(o, d, far, out, ig) }
            fn raycast_units(&mut self, o: Vec3, d: Vec3, far: f64, ow: OrdnanceOwner, h: Option<f64>, ig: Option<Ref<Body>>, m: Option<Ref<Vehicle>>, b: bool) -> Option<UnitHit> { self.inner.raycast_units(o, d, far, ow, h, ig, m, b) }
            fn rider_mount(&mut self, b: Nullable<Ref<Body>>) -> Option<RiderMount> { self.inner.rider_mount(b) }
            fn fat_query(&mut self, c: Vec3, r: f64, ow: OrdnanceOwner, st: &RefSet<Unit>, ig: Option<Ref<Body>>) -> Option<Vec<Ref<Unit>>> { self.inner.fat_query(c, r, ow, st, ig) }
            fn unit_sphere(&mut self, u: Ref<Unit>) -> Option<(Vec3, f64)> { self.inner.unit_sphere(u) }
            fn is_droid(&mut self, u: Ref<Unit>) -> bool { self.inner.is_droid(u) }
            fn gone(&mut self, x: BeamSource) -> bool { self.inner.gone(x) }
            fn beam_local_origin(&mut self, s: BeamSource, o: Vec3) -> Option<Vec3> { self.inner.beam_local_origin(s, o) }
            fn beam_pose(&mut self, s: BeamSource, lo: Vec3, p: &mut Vec3, d: &mut Vec3) { self.inner.beam_pose(s, lo, p, d) }
            fn shot_tick(&mut self, ow: OrdnanceOwner, c: f64) -> Nullable<f64> { self.inner.shot_tick(ow, c) }
            fn history_tick(&mut self) -> f64 { self.inner.history_tick() }
            fn shooter(&mut self, ow: OrdnanceOwner, c: f64) -> Shooter { self.inner.shooter(ow, c) }
            fn missile_target(&mut self, id: f64, g: f64, p: Vec3, h: Vec3) -> Option<Vec3> { self.inner.missile_target(id, g, p, h) }
            fn navigate_missile(&mut self, p: Vec3, v: &mut Vec3, fc: Option<StrId>, id: f64, g: f64, dt: f64) -> f64 { self.inner.navigate_missile(p, v, fc, id, g, dt) }
            fn water_crossing(&mut self, a: Vec3, b: Vec3) -> Option<Vec3> { self.inner.water_crossing(a, b) }
            fn waver(&mut self) -> f64 { self.inner.waver() }
            fn spin(&mut self) -> f64 { self.inner.spin() }
            fn explosion(&mut self, def: &Field, p: Vec3, ow: OrdnanceOwner) { self.inner.explosion(def, p, ow) }
            fn hit(&mut self, b: Ref<Body>, def: DefArg, ow: OrdnanceOwner, d: Vec3, p: Vec3) { self.inner.hit(b, def, ow, d, p) }
            fn hit_unit(&mut self, u: Ref<Unit>, def: DefArg, p: Point, ow: OrdnanceOwner, part: Nullable<HitPart>, d: Vec3) { self.inner.hit_unit(u, def, p, ow, part, d) }
            fn projectile(&mut self, s: Shot, k: ShotKind) { self.inner.projectile(s, k) }
            fn launch(&mut self, b: Ref<Bolt>, t: Nullable<f64>) { self.inner.launch(b, t) }
            fn impact(&mut self, s: Shot, i: &ImpactInfo) { self.inner.impact(s, i) }
            fn grenade_contact(&mut self, g: Ref<Grenade>) { self.inner.grenade_contact(g) }
            fn bounce(&mut self, d: DefId, p: Vec3, s: f64) { self.inner.bounce(d, p, s) }
            fn item_cast(&mut self, o: Vec3, d: Vec3, far: f64) -> Option<Hit> { self.inner.item_cast(o, d, far) }
            fn blocked(&mut self, a: Vec3, b: Vec3) -> bool { self.inner.blocked(a, b) }
            fn item_water_crossing(&mut self, a: Vec3, b: Vec3) -> Option<Vec3> { self.inner.item_water_crossing(a, b) }
            fn item_model(&mut self, d: DefId) -> ItemModel { self.inner.item_model(d) }
            fn owner_key(&mut self, ow: ItemOwner) -> String { self.inner.owner_key(ow) }
            fn drop_roll(&mut self) -> f64 { self.inner.drop_roll() }
            fn explode(&mut self, d: &Field, p: Vec3, ow: ItemOwner) { self.inner.explode(d, p, ow) }
            fn watch(&mut self, i: usize, t: f64) -> Watched { self.inner.watch(i, t) }
            fn standing(&mut self, i: usize) -> Vec3 { self.inner.standing(i) }
            fn give(&mut self, i: usize, d: DefId) -> bool { self.inner.give(i, d) }
            fn pickup(&mut self, d: DefId, p: Vec3) { self.inner.pickup(d, p) }
        }

        for family in [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2] {
            for (stick_vehicle, is_creature, expect_stick) in [
                (1.0, false, true),
                (1.0, true, false),
                (0.0, false, false),
            ] {
                let mut defs = Defs::default();
                defs.ordnance.push(OrdnanceDef::read(|k| match k {
                    "base" => Field::Str("sticky".into()),
                    "Velocity" => Field::Num(25.0),
                    "LifeSpan" => Field::Num(0.6),
                    "StickBuilding" => Field::Num(1.0),
                    "StickVehicle" => Field::Num(stick_vehicle),
                    _ => Field::Undefined,
                }));
                let body = Ref::new(1, 1);
                let mut world = CreatureWorld {
                    inner: FakeBeamWorld {
                        store: Store::default(), strings: Strings::default(), defs, cast_far: None,
                        static_hit: Some(Hit { distance: 0.2, point: [0.0, 0.0, 0.0], normal: UP, terrain: false, body: Some(body) }),
                        pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family: Some(family),
                        hull: Some(Ref::new(2, 1)), building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(),
                    },
                    is_creature,
                    attached: Vec::new(),
                };
                let mut cx = Cx::new(&mut world);
                cx.fire_round(DefId(0), [0.0, 0.3, 0.0], [0.0, -1.0, 0.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
                cx.update(1.0 / 60.0);
                let r = cx.s().ordnance.grenades[0];
                let g = cx.s().grenade.get(r).unwrap();
                assert_eq!(g.resting, expect_stick, "{family:?} stick_vehicle={stick_vehicle} creature={is_creature}");
                assert_eq!(world.attached.len(), usize::from(expect_stick));
                if expect_stick {
                    assert_eq!(world.attached[0], (r, body, true));
                }
            }
        }
    }

    /// A 2005 auto turret standing at `z` on the beam's or round's line (50
    /// health, a half-metre sphere about 0.5 m up), in `world`.
    fn stand_turret(world: &mut FakeBeamWorld, z: f64) -> Ref<crate::gen::Item> {
        use crate::ordnance::defs::{ItemDef, TurretDef};
        let def = DefId(world.defs.item.len() as u32);
        let num = Field::Num;
        world.defs.item.push(ItemDef {
            base: Field::Str("portableturret".into()), gravity: num(1.0), rebound: num(0.0), friction: num(1.0),
            life_span: Field::Undefined, max_health: num(50.0), health_type: Field::Undefined,
            explosion_death: Field::Undefined, explosion_trigger: Field::Undefined, explosion_expire: Field::Undefined,
            trigger_radius: Field::Undefined, suppress_radius: Field::Undefined, trigger_contact: Field::Undefined, gifts: Default::default(),
        });
        world.defs.turrets.resize(def.0 as usize + 1, None);
        world.defs.turrets[def.0 as usize] = Some(TurretDef::from_row(&[0.0; TurretDef::WORDS]));
        let r = world.store.item.insert(crate::gen::Item { def, position: [0.0, 0.5, z], up: [0.0, 1.0, 0.0], radius: 0.5,
            center: Some([0.0, 0.5, 0.0]), landed: true, health: 50.0, ..Default::default() });
        world.store.items.items.push(r);
        world.turrets.push(crate::items::TurretState { item: r, owner: OrdnanceOwner::Null, pitch: 0.0, cooldown: 0.0,
            salvo: 0.0, salvo_wait: 0.0, shots: 0, engaged: false, look: 0.0 });
        r
    }

    /// A 2005 piercing beam goes through every turret on its line as through
    /// soldiers, hurting each on the way.
    #[test]
    fn a_piercing_beam_hurts_a_turret_it_passes() {
        let mut defs = Defs::default();
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("beam".into()),
            "LifeSpan" => Field::Num(0.20),
            "Damage" => Field::Num(120.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning { range: Some(250.0), pass_through: true, ..Default::default() });
        let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
            static_hit: None, pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family: None, hull: None, building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
        let near = stand_turret(&mut world, 20.0);
        let far = stand_turret(&mut world, 40.0);
        let mut cx = Cx::new(&mut world);
        cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
        cx.update(0.05);
        assert_eq!(world.store.item.get(near).unwrap().health, 43.0);
        assert_eq!(world.store.item.get(far).unwrap().health, 43.0, "second turret along the piercing beam is also hurt");
    }

    /// A 2005 fatray round meets a turret on its line and hurts it.
    #[test]
    fn a_fatray_round_stops_on_a_turret() {
        let mut defs = Defs::default();
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("fatray".into()),
            "Velocity" => Field::Num(60.0),
            "LifeSpan" => Field::Num(4.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning::default());
        let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
            static_hit: None, pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family: None, hull: None, building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
        let turret = stand_turret(&mut world, 10.0);
        let mut cx = Cx::new(&mut world);
        cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
        for _ in 0..30 {
            cx.update(1.0 / 60.0);
        }
        assert_eq!(world.store.item.get(turret).unwrap().health, 43.0, "fatray hurts the turret");
    }

    /// A 2005 rocket meets a turret on its line as it meets a wall: it stops
    /// there and its hit hurts the turret.
    #[test]
    fn a_rocket_stops_on_a_turret() {
        let mut defs = Defs::default();
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("missile".into()),
            "Velocity" => Field::Num(60.0),
            "LifeSpan" => Field::Num(4.0),
            "TurnRate" => Field::Num(0.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning { acceleration: 0.0, ..Default::default() });
        let mut world = FakeBeamWorld { store: Store::default(), strings: Strings::default(), defs, cast_far: None,
            static_hit: None, pierce_hits: Vec::new(), damaged: Vec::new(), turrets: Vec::new(), family: None, hull: None, building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None };
        let turret = stand_turret(&mut world, 10.0);
        let mut cx = Cx::new(&mut world);
        cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
        for _ in 0..30 {
            cx.update(1.0 / 60.0);
        }
        let store = &world.store;
        assert!(store.ordnance.rounds.iter().all(|&r| store.round.get(r).is_none_or(|o| o.dead || o.position[2] < 10.0)),
            "the rocket did not fly on through the turret");
        assert_eq!(world.store.item.get(turret).unwrap().health, 43.0);
    }

    #[test]
    fn swbf2_missile_launches_at_min_speed_and_accelerates_to_max() {
        let mut defs = Defs::default();
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("missile".into()),
            "Velocity" => Field::Num(60.0),
            "LifeSpan" => Field::Num(4.0),
            "TurnRate" => Field::Num(0.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning {
            min_speed: Some(15.0),
            acceleration: 90.0,
            ..Default::default()
        });
        let mut world = FakeBeamWorld {
            store: Store::default(),
            strings: Strings::default(),
            defs,
            cast_far: None,
            static_hit: None,
            pierce_hits: Vec::new(),
            damaged: Vec::new(),
            turrets: Vec::new(), family: None, hull: None, building: None, water: None, blasts: Vec::new(), body_hits: Vec::new(), deflected: None,
        };
        let mut cx = Cx::new(&mut world);
        cx.fire_round(DefId(0), [0.0, 2.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 1.0, None, None);
        let r = cx.s().ordnance.rounds[0];
        assert!((math::length(cx.s().round.get(r).unwrap().velocity) - 15.0).abs() < 1e-9);

        // After 0.25 s at +90 m/s^2 -> 15 + 22.5 = 37.5 m/s.
        cx.update(0.25);
        assert!((math::length(cx.s().round.get(r).unwrap().velocity) - 37.5).abs() < 1e-6);

        // After another 0.50 s -> capped at max velocity 60.0 m/s.
        cx.update(0.50);
        assert!((math::length(cx.s().round.get(r).unwrap().velocity) - 60.0).abs() < 1e-6);
    }

    #[test]
    fn swbf2_flight_age_damage_scaling_applies_at_bolt_and_round_impact() {
        struct ScaledWorld {
            store: Store,
            strings: Strings,
            defs: Defs,
            round_ages: Vec<f64>,
            target: Ref<Unit>,
            trigger_hit: bool,
            received: Vec<DefArg>,
        }
        impl World for ScaledWorld {
            fn store(&self) -> &Store { &self.store }
            fn store_mut(&mut self) -> &mut Store { &mut self.store }
            fn strings_mut(&mut self) -> &mut Strings { &mut self.strings }
            fn definitions(&self) -> &Defs { &self.defs }
            fn battle_family(&self) -> bfe_family::GameFamily { bfe_family::GameFamily::Swbf2 }
            fn swbf2_round_age(&self, r: Ref<Round>) -> f64 {
                self.round_ages.get(r.slot as usize).copied().unwrap_or(0.0)
            }
            fn set_swbf2_round_age(&mut self, r: Ref<Round>, age: f64) {
                let s = r.slot as usize;
                if self.round_ages.len() <= s { self.round_ages.resize(s + 1, 0.0); }
                self.round_ages[s] = age;
            }
            fn cast(&mut self, _: Vec3, _: Vec3, _: f64, _: Out, _: Nullable<Ref<Body>>, _: Option<bool>) -> Option<Hit> { None }
            fn cast_moving(&mut self, _: Vec3, _: Vec3, _: f64, _: Out, _: Nullable<Ref<Body>>) -> Option<Hit> { None }
            fn raycast_units(&mut self, origin: Vec3, direction: Vec3, far: f64, _: OrdnanceOwner, _: Option<f64>, _: Option<Ref<Body>>, _: Option<Ref<Vehicle>>, _: bool) -> Option<UnitHit> {
                if !self.trigger_hit { return None; }
                let dist = far * 0.5;
                Some(UnitHit {
                    unit: self.target,
                    distance: dist,
                    point: add_scaled(origin, direction, dist),
                    normal: [0.0, 0.0, -1.0],
                    part: Nullable::Value(HitPart::Body),
                })
            }
            fn rider_mount(&mut self, _: Nullable<Ref<Body>>) -> Option<RiderMount> { None }
            fn fat_query(&mut self, _: Vec3, _: f64, _: OrdnanceOwner, _: &RefSet<Unit>, _: Option<Ref<Body>>) -> Option<Vec<Ref<Unit>>> { None }
            fn unit_sphere(&mut self, _: Ref<Unit>) -> Option<(Vec3, f64)> { None }
            fn is_droid(&mut self, _: Ref<Unit>) -> bool { false }
            fn gone(&mut self, _: BeamSource) -> bool { false }
            fn beam_local_origin(&mut self, _: BeamSource, _: Vec3) -> Option<Vec3> { None }
            fn beam_pose(&mut self, _: BeamSource, _: Vec3, _: &mut Vec3, _: &mut Vec3) {}
            fn shot_tick(&mut self, _: OrdnanceOwner, _: f64) -> Nullable<f64> { Nullable::Null }
            fn history_tick(&mut self) -> f64 { 0.0 }
            fn shooter(&mut self, _: OrdnanceOwner, _: f64) -> Shooter { Shooter { fire_id: 0.0, unit: 0.0, generation: 0.0 } }
            fn missile_target(&mut self, _: f64, _: f64, _: Vec3, _: Vec3) -> Option<Vec3> { None }
            fn navigate_missile(&mut self, _: Vec3, _: &mut Vec3, _: Option<StrId>, _: f64, _: f64, _: f64) -> f64 { -1.0 }
            fn water_crossing(&mut self, _: Vec3, _: Vec3) -> Option<Vec3> { None }
            fn waver(&mut self) -> f64 { 0.0 }
            fn spin(&mut self) -> f64 { 0.0 }
            fn explosion(&mut self, _: &Field, _: Vec3, _: OrdnanceOwner) {}
            fn hit(&mut self, _: Ref<Body>, _: DefArg, _: OrdnanceOwner, _: Vec3, _: Vec3) {}
            fn hit_unit(&mut self, _: Ref<Unit>, def: DefArg, _: Point, _: OrdnanceOwner, _: Nullable<HitPart>, _: Vec3) {
                self.received.push(def);
            }
            fn projectile(&mut self, _: Shot, _: ShotKind) {}
            fn launch(&mut self, _: Ref<Bolt>, _: Nullable<f64>) {}
            fn impact(&mut self, _: Shot, _: &ImpactInfo) {}
            fn grenade_contact(&mut self, _: Ref<Grenade>) {}
            fn bounce(&mut self, _: DefId, _: Vec3, _: f64) {}
            fn item_cast(&mut self, _: Vec3, _: Vec3, _: f64) -> Option<Hit> { None }
            fn blocked(&mut self, _: Vec3, _: Vec3) -> bool { false }
            fn item_water_crossing(&mut self, _: Vec3, _: Vec3) -> Option<Vec3> { None }
            fn item_model(&mut self, _: DefId) -> ItemModel { ItemModel { mesh: false, radius: 0.1, center: None } }
            fn owner_key(&mut self, _: ItemOwner) -> String { String::new() }
            fn drop_roll(&mut self) -> f64 { 1.0 }
            fn explode(&mut self, _: &Field, _: Vec3, _: ItemOwner) {}
            fn watch(&mut self, _: usize, _: f64) -> Watched { Watched { relation: 0.0, center: [0.0; 3], radius: 0.0, velocity: [0.0; 3] } }
            fn standing(&mut self, _: usize) -> Vec3 { [0.0; 3] }
            fn give(&mut self, _: usize, _: DefId) -> bool { false }
            fn pickup(&mut self, _: DefId, _: Vec3) {}
        }

        let mut defs = Defs::default();
        // Def 0: bolt decaying 90 -> 30 over [0.10, 0.30] s.
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("bolt".into()),
            "Velocity" => Field::Num(100.0),
            "LifeSpan" => Field::Num(2.0),
            "Damage" => Field::Num(90.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning {
            damage_final: Some(30.0),
            damage_transition_delay: 0.10,
            damage_transition_period: 0.20,
            ..Default::default()
        });
        // Def 1: bullet ramping 50 -> 130 over [0.0, 0.40] s.
        defs.ordnance.push(OrdnanceDef::read(|k| match k {
            "base" => Field::Str("bullet".into()),
            "Velocity" => Field::Num(80.0),
            "LifeSpan" => Field::Num(2.0),
            "Damage" => Field::Num(50.0),
            _ => Field::Undefined,
        }));
        defs.swbf2_tuning.push(Swbf2OrdnanceTuning {
            damage_final: Some(130.0),
            damage_transition_delay: 0.0,
            damage_transition_period: 0.40,
            ..Default::default()
        });

        let mut world = ScaledWorld {
            store: Store::default(),
            strings: Strings::default(),
            defs,
            round_ages: Vec::new(),
            target: Ref::new(5, 1),
            trigger_hit: false,
            received: Vec::new(),
        };
        // Bolt flies 0.15 s clear, then hits halfway through a 0.10 s step -> age = 0.20 s -> dmg = 60.
        {
            let mut cx = Cx::new(&mut world);
            cx.fire_round(DefId(0), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
            cx.update(0.15);
        }
        world.trigger_hit = true;
        Cx::new(&mut world).update(0.10);
        match world.received.as_slice() {
            [DefArg::Scaled(DefId(0), dmg)] => assert!((*dmg - 60.0).abs() < 1e-6, "bolt scaled dmg={dmg}"),
            other => panic!("expected DefArg::Scaled(0, 60.0), got {other:?}"),
        }

        // A charge changes the starting damage, before the same falloff.
        world.received.clear();
        world.trigger_hit = false;
        {
            let mut cx = Cx::new(&mut world);
            cx.fire_round_with_damage(DefId(0), [0., 1., 0.], [0., 0., 1.], OrdnanceOwner::Player,
                None, None, BeamSource::Null, 0., None, None, Some(50.));
            cx.update(0.15);
        }
        world.trigger_hit = true;
        Cx::new(&mut world).update(0.10);
        assert!(matches!(world.received.as_slice(), [DefArg::Scaled(DefId(0), dmg)] if (*dmg - 40.).abs() < 1e-6));

        // Bullet flies 0.15 s clear, then hits halfway through a 0.10 s step -> age = 0.20 s -> dmg = 90.
        world.received.clear();
        world.trigger_hit = false;
        {
            let mut cx = Cx::new(&mut world);
            cx.fire_round(DefId(1), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], OrdnanceOwner::Player, None, None, BeamSource::Null, 0.0, None, None);
            cx.update(0.15);
        }
        world.trigger_hit = true;
        Cx::new(&mut world).update(0.10);
        match world.received.as_slice() {
            [DefArg::Scaled(DefId(1), dmg)] => assert!((*dmg - 90.0).abs() < 1e-6, "bullet scaled dmg={dmg}"),
            other => panic!("expected DefArg::Scaled(1, 90.0), got {other:?}"),
        }
    }
}
