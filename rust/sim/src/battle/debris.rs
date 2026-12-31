//! Classic debris launch, flight, bounce, settling, and lifetime
//!. Model creation, named-bone lookup, bounds queries,
//! scene membership, and particle effects remain world callbacks.
//! Class numbers and effect-name handles are cooked by the content host.

use crate::store::StrId;
use three::{Matrix4, Quaternion, Vector3};

const GRAVITY: f64 = -9.8;
const RESTITUTION: f64 = 0.37;
const FRICTION: f64 = 1.5755;
const SETTLE: f64 = 0.35;
const UP: Vector3 = Vector3::new(0.0, 1.0, 0.0);
const DOWN: Vector3 = Vector3::new(0.0, -1.0, 0.0);
const AXES: [Vector3; 3] = [Vector3::new(1.0, 0.0, 0.0), UP, Vector3::new(0.0, 0.0, 1.0)];

// V8's Math.min/max produce the canonical negative quiet NaN. Preserve
// those bits at this boundary as well as their signed-zero ordering.
fn js_min(a: f64, b: f64) -> f64 { if a.is_nan() || b.is_nan() { f64::from_bits(0xfff8_0000_0000_0000) } else { v8math::min(a, b) } }
fn js_max(a: f64, b: f64) -> f64 { if a.is_nan() || b.is_nan() { f64::from_bits(0xfff8_0000_0000_0000) } else { v8math::max(a, b) } }

#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub speed: f64,
    pub omega: Vector3,
    pub still: bool,
    pub terrain_collisions: f64,
    pub terrain_effect: Option<StrId>,
    /// A nonempty string; unlike smoke and impact, an empty trail is off.
    pub trail: Option<StrId>,
    pub smoke: Option<StrId>,
    /// How it flies where there is no ground (a 2005 Space battle); None on
    /// the ground, and always in the 2004 game.
    pub drift: Option<Drift>,
}

/// A hull's piece in space: nothing stops it, and it lives by the clock from
/// its launch instead of from where it comes to rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drift {
    /// ChunkGravity (m/s2), or the usual gravity where the class gives none.
    pub gravity: Vector3,
    /// ChunkUpFactor: how much of the way out from the hull is added upwards.
    pub up: f64,
    /// ChunkVelocityFactor: its share of the hull's velocity.
    pub share: f64,
    /// Seconds from its launch until it is gone.
    pub life: f64,
    /// How a class that gives no ChunkSpeed, or a negative one, throws the piece. None keeps `Chunk::speed` as it is.
    pub auto: Option<AutoSpeed>,
}

/// The throw of a piece without a speed of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoSpeed {
    /// The radius of the hull's bounding sphere: a bigger hull throws its pieces slower. 0 when not known.
    pub size: f64,
    /// ChunkPhysics LEAF: a quarter of the speed.
    pub leaf: bool,
}
impl Drift {
    pub const GRAVITY: Vector3 = Vector3::new(0.0, GRAVITY, 0.0);
    pub const UP: f64 = 0.25;
    /// How long a flying and a STATIC piece live without a ChunkLifetime.
    pub const LIFE: f64 = 8.0;
    pub const STILL_LIFE: f64 = 53.0;
    /// It fades out over the end of its life.
    const FADE: f64 = 2.0;

    /// A piece's velocity as it leaves the hull along `out`: its share of the
    /// hull's, and its class's speed however small. An automatic speed goes by
    /// the hull's size, and one that would barely move the piece is replaced
    /// by 4 to 6 m/s, at least 2 m/s of it upwards.
    fn launch(&self, id: u32, out: &Vector3, speed: f64, hull: &Vector3) -> Vector3 {
        let mut way = *out;
        way.y += self.up * out.length();
        if way.length_sq() < 1e-8 { way.set(0.0, 1.0, 0.0); }
        way.normalize();
        let mut velocity = *hull;
        velocity.multiply_scalar(self.share);
        let Some(auto) = self.auto else {
            velocity.add_scaled_vector(&way, speed);
            return velocity;
        };
        let mut state = id.wrapping_mul(2_654_435_761) | 1;
        let mut chance = || { state ^= state << 13; state ^= state >> 17; state ^= state << 5; f64::from(state) / f64::from(u32::MAX) };
        if out.length_sq() > 1.0 && auto.size > 1e-4 {
            velocity.add_scaled_vector(&way, 15.0 * (1.0 + chance()) / auto.size);
        }
        if auto.leaf { velocity.multiply_scalar(0.25); }
        if velocity.length() < 5.0 {
            velocity = way;
            velocity.multiply_scalar(4.0 + 2.0 * chance());
            if velocity.y <= 2.0 { velocity.y = 2.0 + chance(); }
        }
        velocity
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settle {
    pub from: Quaternion,
    pub to: Quaternion,
    pub y0: f64,
    pub y1: f64,
    pub t: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub id: u32,
    pub chunk: Chunk,
    pub position: Vector3,
    pub previous: Vector3,
    pub velocity: Vector3,
    pub omega: Vector3,
    pub quaternion: Quaternion,
    pub hits: f64,
    pub lift: f64,
    pub thin: usize,
    pub settle: Option<Settle>,
    pub ignore: Option<u32>,
    pub resting: bool,
    pub flight: f64,
    pub left: f64,
    pub trail: Option<u32>,
    pub smoke: Option<u32>,
    pub gone: Option<bool>,
}

impl Piece {
    /// How solid it is drawn: a piece in space fades out as its life ends.
    pub fn opacity(&self) -> f64 {
        if self.chunk.drift.is_some() { (self.left / Drift::FADE).clamp(0.0, 1.0) } else { 1.0 }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min: Vector3,
    pub max: Vector3,
}
impl Bounds {
    pub fn empty(&self) -> bool { self.max.x < self.min.x || self.max.y < self.min.y || self.max.z < self.min.z }
}

#[derive(Clone, Copy, Debug)]
pub struct Hit { pub point: Vector3, pub normal: Vector3 }

/// Queries receive the complete native transform that their geometry
/// needs. Effects and scene calls receive only their actual arguments;
/// none supplies an afterstate for the piece's physics.
pub trait World {
    fn add(&mut self, id: u32, position: &Vector3, turn: &Quaternion, center_shift: Option<&Vector3>);
    fn publish(&mut self, _piece: &Piece) {}
    fn out(&mut self, _out: &Vector3) {}
    fn vectors(&mut self, _ray: &Vector3, _start: &Vector3) {}
    fn remove(&mut self, piece: &Piece);
    fn cast(&mut self, start: &Vector3, ray: &Vector3, far: f64, ignore: Option<u32>) -> Option<Hit>;
    fn low(&mut self, piece: &Piece, turned: &Quaternion) -> f64;
    fn play(&mut self, piece: &Piece, name: StrId, point: &Vector3, velocity: Option<&Vector3>, impact: bool) -> Option<u32>;
    fn move_effect(&mut self, piece: &Piece, effect: u32, velocity: bool);
    fn stop_effect(&mut self, effect: u32);
}

/// Inputs after the host has found the named model and bone. Bounds are
/// the newly made mesh's world bounds before it is recentered or placed.
pub struct Launch {
    pub id: u32,
    pub chunk: Chunk,
    pub matrix: Matrix4,
    pub bounds: Bounds,
    pub origin: Vector3,
    pub velocity: Vector3,
    pub health: f64,
    pub ignore: Option<u32>,
    pub center: bool,
    pub floor: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Debris {
    pub pieces: Vec<Piece>,
    pub ray: Vector3,
    pub start: Vector3,
    pub out: Vector3,
}

impl Debris {
    pub fn launch(&mut self, input: Launch, world: &mut impl World) {
        let factor = if input.health <= -50.0 { 1.0 } else { js_min(0.1 - (0.9 * input.health) / 50.0, 1.0) };
        let (mut lift, mut thin) = (0.0, 1);
        let (mut size, mut middle) = (Vector3::default(), Vector3::default());
        if input.center && !input.bounds.empty() {
            middle.add_vectors(&input.bounds.min, &input.bounds.max).multiply_scalar(0.5);
            size.sub_vectors(&input.bounds.max, &input.bounds.min);
            lift = js_min(js_min(size.x, size.y), size.z) / 2.0;
            thin = if size.x <= size.y && size.x <= size.z { 0 } else if size.y <= size.z { 1 } else { 2 };
        }
        let shift = (input.center && !input.bounds.empty()).then_some(middle);
        let (mut position, mut quaternion, mut scale) = (Vector3::default(), Quaternion::default(), Vector3::default());
        input.matrix.decompose(&mut position, &mut quaternion, &mut scale);
        if input.center {
            position.copy(&middle.apply_matrix4(&input.matrix));
            position.y = js_max(position.y, input.floor + size.y / 2.0);
        }
        world.add(input.id, &position, &quaternion, shift.as_ref());
        self.out.sub_vectors(&position, &input.origin);
        let drift = input.chunk.drift.filter(|_| !input.chunk.still)
            .map(|drift| drift.launch(input.id, &self.out, input.chunk.speed, &input.velocity));
        self.out.y += 0.25 * self.out.length();
        if self.out.length_sq() < 1e-8 { self.out.set(0.0, 1.0, 0.0); }
        let velocity = if input.chunk.still { Vector3::default() } else if let Some(mut velocity) = drift {
            *velocity.multiply_scalar(factor)
        } else {
            self.out.normalize().multiply_scalar(input.chunk.speed).add(&input.velocity).multiply_scalar(factor);
            self.out
        };
        let mut piece = Piece { id: input.id, omega: input.chunk.omega, resting: input.chunk.still,
            left: input.chunk.drift.map_or(if input.chunk.still { f64::INFINITY } else { 10.0 }, |drift| drift.life), chunk: input.chunk,
            position, previous: position, velocity, quaternion, hits: 0.0, lift, thin, settle: None,
            ignore: input.ignore, flight: 0.0, trail: None, smoke: None, gone: None };
        world.out(&self.out);
        if let Some(name) = piece.chunk.trail { piece.trail = world.play(&piece, name, &piece.position, Some(&velocity), false); }
        if let Some(name) = piece.chunk.smoke { piece.smoke = world.play(&piece, name, &piece.position, None, false); }
        self.pieces.push(piece);
    }

    pub fn update(&mut self, dt: f64, world: &mut impl World) {
        for piece in &mut self.pieces {
            if piece.resting {
                piece.left -= dt;
                if let Some(s) = &mut piece.settle {
                    if s.t < SETTLE {
                        s.t = js_min(s.t + dt, SETTLE);
                        let w = s.t / SETTLE;
                        let ease = w * w * (3.0 - 2.0 * w);
                        piece.quaternion.slerp_quaternions(&s.from, &s.to, ease);
                        piece.position.y = s.y0 + (s.y1 - s.y0) * ease;
                        if let Some(effect) = piece.smoke { world.publish(piece); world.move_effect(piece, effect, false); }
                    }
                }
                world.publish(piece);
                continue;
            }
            piece.flight += dt;
            if let Some(drift) = piece.chunk.drift {
                piece.left -= dt;
                piece.velocity.add_scaled_vector(&drift.gravity, dt);
            } else {
                piece.velocity.y += GRAVITY * dt;
            }
            piece.previous = piece.position;
            piece.position.add_scaled_vector(&piece.velocity, dt);
            for (axis, omega) in AXES.iter().zip([piece.omega.x, piece.omega.y, piece.omega.z]) {
                let mut q = Quaternion::default(); q.set_from_axis_angle(axis, omega * dt);
                piece.quaternion.multiply(&q);
            }
            if piece.chunk.drift.is_none() { bounce(&mut self.ray, &mut self.start, piece, world); }
            world.publish(piece);
            if let Some(effect) = piece.trail { world.move_effect(piece, effect, true); }
            if let Some(effect) = piece.smoke { world.move_effect(piece, effect, false); }
            if piece.flight > 20.0 && piece.chunk.drift.is_none() { rest(piece, f64::NEG_INFINITY, world); }
            world.publish(piece);
        }
        for piece in &mut self.pieces {
            if piece.left > 0.0 { continue; }
            world.remove(piece);
            if let Some(effect) = piece.trail { world.stop_effect(effect); }
            if let Some(effect) = piece.smoke { world.stop_effect(effect); }
            piece.gone = Some(true);
            world.publish(piece);
        }
        self.pieces.retain(|p| p.gone != Some(true));
    }

    pub fn bounce(&mut self, id: u32, world: &mut impl World) {
        let piece = self.pieces.iter_mut().find(|p| p.id == id).expect("debris piece");
        bounce(&mut self.ray, &mut self.start, piece, world);
    }
    pub fn rest(&mut self, id: u32, floor: f64, world: &mut impl World) {
        rest(self.pieces.iter_mut().find(|p| p.id == id).expect("debris piece"), floor, world);
    }
    pub fn clear(&mut self, world: &mut impl World) {
        for piece in &self.pieces {
            world.remove(piece);
            if let Some(effect) = piece.trail { world.stop_effect(effect); }
            if let Some(effect) = piece.smoke { world.stop_effect(effect); }
        }
        self.pieces.clear();
    }
}

fn bounce(ray: &mut Vector3, start: &mut Vector3, p: &mut Piece, world: &mut impl World) {
    ray.sub_vectors(&p.position, &p.previous);
    let length = ray.length(); if length < 1e-6 { return; }
    ray.divide_scalar(length);
    start.copy(&p.previous).add_scaled_vector(ray, -0.05);
    world.publish(p);
    world.vectors(ray, start);
    let Some(hit) = world.cast(start, ray, length + 0.1 + p.lift, p.ignore) else { return };
    let d = p.velocity.dot(&hit.normal); if d >= 0.0 { return; }
    p.position.copy(&hit.point).add_scaled_vector(&hit.normal, js_max(0.05, p.lift));
    world.publish(p);
    let most = p.chunk.terrain_collisions;
    if p.hits < most { if let Some(name) = p.chunk.terrain_effect { world.play(p, name, &hit.point, None, true); } }
    p.hits += 1.0;
    p.velocity.add_scaled_vector(&hit.normal, -d);
    let along = p.velocity.length();
    if along > 0.0 { p.velocity.multiply_scalar(js_max(along - js_min(FRICTION * -d, along), 0.0) / along); }
    p.velocity.add_scaled_vector(&hit.normal, RESTITUTION * -d);
    if p.hits >= most || p.velocity.length() < 1.0 { rest(p, hit.point.y, world); }
}

fn rest(p: &mut Piece, floor: f64, world: &mut impl World) {
    if p.lift > 0.0 && floor.is_finite() {
        let mut axis = AXES[p.thin]; axis.apply_quaternion(&p.quaternion);
        let mut target = Quaternion::default(); target.set_from_unit_vectors(&axis, if axis.y < 0.0 { &DOWN } else { &UP }).multiply(&p.quaternion);
        let low = world.low(p, &target);
        p.settle = Some(Settle { from: p.quaternion, to: target, y0: p.position.y, y1: p.position.y + floor - 0.15 - low, t: 0.0 });
    }
    p.resting = true; p.velocity.set(0.0, 0.0, 0.0);
    world.publish(p);
    if let Some(effect) = p.trail { world.stop_effect(effect); }
    p.trail = None;
}

#[cfg(test)]
mod drift_tests {
    use super::*;

    /// A scene with a floor at y = 0 that counts the casts made against it.
    #[derive(Default)]
    struct Floor { casts: u32, shown: Vec<u32> }
    impl World for Floor {
        fn add(&mut self, id: u32, _: &Vector3, _: &Quaternion, _: Option<&Vector3>) { self.shown.push(id); }
        fn remove(&mut self, piece: &Piece) { self.shown.retain(|id| *id != piece.id); }
        fn cast(&mut self, start: &Vector3, ray: &Vector3, far: f64, _: Option<u32>) -> Option<Hit> {
            self.casts += 1;
            let t = if ray.y < 0.0 { -start.y / ray.y } else { f64::INFINITY };
            (t >= 0.0 && t <= far).then(|| { let mut point = *start; point.add_scaled_vector(ray, t); Hit { point, normal: UP } })
        }
        fn low(&mut self, piece: &Piece, _: &Quaternion) -> f64 { piece.position.y }
        fn play(&mut self, _: &Piece, _: StrId, _: &Vector3, _: Option<&Vector3>, _: bool) -> Option<u32> { None }
        fn move_effect(&mut self, _: &Piece, _: u32, _: bool) {}
        fn stop_effect(&mut self, _: u32) {}
    }

    /// A piece whose middle is `at`, thrown from a hull at (0, 10, 0).
    fn piece(at: [f64; 3], speed: f64, still: bool, drift: Option<Drift>) -> Launch {
        let mut matrix = Matrix4::default();
        matrix.make_translation(at[0], at[1], at[2]);
        let nothing = Vector3::default();
        Launch { id: 7, chunk: Chunk { speed, omega: nothing, still, terrain_collisions: 6.0, terrain_effect: None, trail: None, smoke: None, drift },
            matrix, bounds: Bounds { min: nothing, max: nothing }, origin: Vector3::new(0.0, 10.0, 0.0), velocity: nothing,
            health: -50.0, ignore: None, center: false, floor: f64::NEG_INFINITY }
    }

    /// Its last place and how long it was there.
    fn fly(launch: Launch) -> (Vector3, f64, u32) {
        let (mut debris, mut world) = (Debris::default(), Floor::default());
        debris.launch(launch, &mut world);
        let (mut last, mut ticks) = (debris.pieces[0].position, 0u32);
        while let Some(piece) = debris.pieces.first() {
            last = piece.position;
            debris.update(1.0 / 60.0, &mut world);
            ticks += 1;
            if ticks > 60 * 60 { break; }
        }
        assert!(ticks > 60 * 60 || world.shown.is_empty());
        (last, f64::from(ticks) / 60.0, world.casts)
    }

    fn drift(gravity: Vector3, up: f64) -> Option<Drift> { Some(Drift { gravity, up, share: 1.0, life: Drift::LIFE, auto: None }) }

    #[test]
    fn a_wreck_in_space_drifts_through_what_it_meets_and_is_gone_after_its_life() {
        // A frigate's half gives itself no gravity and hardly any speed: it keeps that speed, in a straight line.
        let (at, left, casts) = fly(piece([20.0, 10.0, 0.0], 0.05, false, drift(Vector3::default(), 0.0)));
        assert!((left - 8.0).abs() < 0.05 && casts == 0, "{left} s, {casts} casts");
        assert!((at.x - 20.4).abs() < 0.01 && at.y == 10.0, "{at:?}");
        // The same on the ground falls, comes to rest and lies there.
        let (at, left, casts) = fly(piece([20.0, 10.0, 0.0], 0.05, false, None));
        assert!(left > 10.0 && casts > 0 && at.y < 1.0, "{left} s at {at:?}");
        // A gun's head keeps the usual gravity where its class gives none: up, then down through the deck.
        let (at, left, casts) = fly(piece([1.0, 10.0, 0.0], 16.0, false, drift(Drift::GRAVITY, 14.0)));
        assert!((left - 8.0).abs() < 0.05 && casts == 0 && at.y < -100.0, "{left} s at {at:?}");
        assert!(at.x < 20.0, "its up factor sends it nearly straight up: {at:?}");
    }

    #[test]
    fn a_given_speed_is_kept_and_only_an_automatic_one_is_corrected() {
        let out = Vector3::new(20.0, 0.0, 0.0);
        let hull = Vector3::new(0.0, 0.0, 2.0);
        let given = drift(Vector3::default(), 0.0).unwrap();
        for id in 1..200 {
            // Nothing at all, a crawl and a throw: as given, plus the hull's own way.
            for speed in [0.0, 0.05, 16.0] {
                assert_eq!(given.launch(id, &out, speed, &hull), Vector3::new(speed, 0.0, 2.0));
            }
            let auto = |size, leaf| Drift { auto: Some(AutoSpeed { size, leaf }), ..given };
            // A small hull: 15 to 30 m/s over its size, over what the piece has from the hull.
            let fast = auto(2.0, false).launch(id, &out, 0.0, &hull);
            assert!((7.5..=15.0).contains(&fast.x) && fast.y == 0.0 && fast.z == 2.0, "{fast:?}");
            // A big one, a leaf, a piece at the hull's middle and an unknown size: all too slow, so pushed off.
            for (auto, out) in [(auto(40.0, false), out), (auto(2.0, true), out), (auto(2.0, false), Vector3::new(0.5, 0.0, 0.0)), (auto(0.0, false), out)] {
                let slow = auto.launch(id, &out, 0.0, &hull);
                assert!((4.0..=6.0).contains(&slow.x) && (2.0..=3.0).contains(&slow.y) && slow.z == 0.0, "{slow:?}");
            }
        }
    }

    #[test]
    fn a_piece_in_space_fades_over_its_last_two_seconds() {
        let opacity = |drift, after: u32| {
            let (mut debris, mut world) = (Debris::default(), Floor::default());
            debris.launch(piece([20.0, 10.0, 0.0], 5.0, false, drift), &mut world);
            for _ in 0..after * 60 { debris.update(1.0 / 60.0, &mut world); }
            debris.pieces[0].opacity()
        };
        let space = drift(Vector3::default(), 0.0);
        assert_eq!(opacity(space, 5), 1.0);
        assert!((opacity(space, 7) - 0.5).abs() < 0.01);
        assert_eq!(opacity(None, 7), 1.0);
    }

    #[test]
    fn a_still_piece_in_space_does_not_stay_for_ever() {
        let still = Some(Drift { life: Drift::STILL_LIFE, ..drift(Drift::GRAVITY, 0.25).unwrap() });
        let (at, left, _) = fly(piece([3.0, 10.0, 0.0], 16.0, true, still));
        assert!((left - 53.0).abs() < 0.05 && (at.x, at.y) == (3.0, 10.0), "{left} s at {at:?}");
        assert!(fly(piece([3.0, 10.0, 0.0], 16.0, true, None)).1 > 60.0);
    }
}
