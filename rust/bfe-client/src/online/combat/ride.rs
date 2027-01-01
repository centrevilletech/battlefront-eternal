//! A sticky grenade riding a hull, as a client draws it. The world carries a
//! stuck grenade with its hull and publishes schema-6 samples; on a driver's
//! screen or a turning vehicle, interpolating or extrapolating those samples
//! alone lags behind the drawn hull or chords across its turn. Two samples
//! that keep a grenade rigid in one hull's local frame and on its surface
//! identify that hull without a wire change; from then on the grenade is drawn
//! in that hull's drawn frame until the hull is gone or the grenade detaches,
//! then fades back smoothly.
use std::collections::BTreeMap;
use three::{Euler, EulerOrder, Matrix4, Quaternion, Vector3};

/// How far (m) a riding grenade's local place may wander between samples.
const FOLLOW: f64 = 0.25;
/// How far (m) its local place may differ at the two samples that find its hull.
const MATCH: f64 = 0.05;
/// Minimum |dot| between local orientations across the two samples (rejects tumbling).
const ROTATION_DOT: f64 = 0.95;
/// Surface clearance reach (m): covers 2005 (0.01 m) and 2004 (0.10 m) offsets plus rounding.
const SURFACE_REACH: f64 = 0.16;
/// How far (m) the grenade or hull must move between samples to lock on.
const MOVED: f64 = 1e-3;
/// Fade duration (s) back to the projectile's own pose after detaching.
const FADE: f64 = 0.15;
/// Recent hull frames retained per hull so grenade and hull samples match even
/// when a driven vehicle publishes more frequently than schema-6 samples.
const HULL_HISTORY: usize = 16;
/// Recent grenade samples retained per slot so grenade and hull samples match
/// even when schema-6 samples publish more frequently than a vehicle record.
const GRENADE_HISTORY: usize = 8;

/// A hull or projectile wire identity: `(id, generation)`.
pub(super) type Key = (u32, u32);

#[derive(Clone, Copy)]
struct Sample {
    tick: f64,
    frame: Matrix4,
}

#[derive(Clone, Copy)]
struct HullFrames {
    seen: u32,
    frames: [Option<(f64, Matrix4)>; HULL_HISTORY],
    next: usize,
}

impl HullFrames {
    fn new(seen: u32) -> Self {
        Self { seen, frames: [None; HULL_HISTORY], next: 0 }
    }

    fn record(&mut self, seen: u32, tick: f64, frame: Matrix4) {
        self.seen = seen;
        if self.frames.iter().any(|entry| entry.is_some_and(|(t, _)| t == tick)) {
            return;
        }
        self.frames[self.next] = Some((tick, frame));
        self.next = (self.next + 1) % HULL_HISTORY;
    }

    fn at(&self, tick: f64) -> Option<Matrix4> {
        self.frames.iter().find_map(|entry| entry.filter(|(t, _)| *t == tick).map(|(_, frame)| frame))
    }
}

#[derive(Clone, Copy, Default)]
struct Tracked {
    key: Option<Key>,
    samples: [Option<Sample>; GRENADE_HISTORY],
    on: Option<(Key, Matrix4)>,
    drawn: Option<Vector3>,
    released: bool,
    offset: Vector3,
    fade: f64,
}

pub(super) struct Riders {
    hulls: BTreeMap<Key, HullFrames>,
    leans: BTreeMap<Key, (f64, f64)>,
    slots: Vec<Tracked>,
    frame: u32,
}

fn hull_frame(position: [f64; 3], quaternion: [f64; 4], tilt: f64, roll: f64, flying: bool) -> Matrix4 {
    let mut turn = Quaternion::new(quaternion[0], quaternion[1], quaternion[2], quaternion[3]);
    if !flying {
        let mut heading = Euler::default();
        heading.set_from_quaternion(&turn, Some(EulerOrder::YXZ));
        turn.set_from_euler(&Euler::new(-tilt, heading.y, roll, EulerOrder::YXZ));
    }
    let mut frame = Matrix4::default();
    frame.compose(&Vector3::new(position[0], position[1], position[2]), &turn, &Vector3::new(1.0, 1.0, 1.0));
    frame
}

fn grenade_frame(position: [f64; 3], quaternion: [f64; 4]) -> Matrix4 {
    let mut q = Quaternion::new(quaternion[0], quaternion[1], quaternion[2], quaternion[3]);
    q.normalize();
    let mut frame = Matrix4::default();
    frame.compose(&Vector3::new(position[0], position[1], position[2]), &q, &Vector3::new(1.0, 1.0, 1.0));
    frame
}

fn local(hull: &Matrix4, body: &Matrix4) -> Matrix4 {
    let mut inverse = *hull;
    inverse.invert();
    let mut out = Matrix4::default();
    out.multiply_matrices(&inverse, body);
    out
}

fn position(m: &Matrix4) -> Vector3 {
    Vector3::new(m.elements[12], m.elements[13], m.elements[14])
}

fn quat_of(m: &Matrix4) -> Quaternion {
    let mut p = Vector3::default();
    let mut q = Quaternion::default();
    let mut s = Vector3::default();
    m.decompose(&mut p, &mut q, &mut s);
    q
}

impl Riders {
    pub(super) fn new(slots: usize) -> Self {
        Self { hulls: BTreeMap::new(), leans: BTreeMap::new(), slots: vec![Tracked::default(); slots], frame: 0 }
    }

    pub(super) fn reset(&mut self) {
        self.hulls.clear();
        self.leans.clear();
        self.slots.fill(Tracked::default());
        self.frame = 0;
    }

    pub(super) fn begin(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    pub(super) fn lean(&mut self, key: Key, tilt: f64, roll: f64) {
        self.leans.insert(key, (tilt, roll));
    }

    pub(super) fn hull(
        &mut self,
        key: Key,
        tick: f64,
        position: [f64; 3],
        quaternion: [f64; 4],
        flying: bool,
    ) {
        let (tilt, roll) = self.leans.get(&key).copied().unwrap_or((0.0, 0.0));
        let frame = hull_frame(position, quaternion, tilt, roll, flying);
        let now = self.frame;
        self.hulls.entry(key).or_insert_with(|| HullFrames::new(now)).record(now, tick, frame);
    }

    pub(super) fn grenade(&mut self, slot: usize, key: Key, tick: f64, pos: [f64; 3], quat: [f64; 4]) {
        let Some(entry) = self.slots.get_mut(slot) else { return };
        if entry.key != Some(key) {
            *entry = Tracked { key: Some(key), ..Tracked::default() };
        }
        if entry.samples[0].is_some_and(|s| s.tick == tick) {
            return;
        }
        entry.samples.copy_within(0..GRENADE_HISTORY - 1, 1);
        entry.samples[0] = Some(Sample { tick, frame: grenade_frame(pos, quat) });
    }

    pub(super) fn forget(&mut self, slot: usize) {
        if let Some(entry) = self.slots.get_mut(slot).filter(|e| e.key.is_some()) {
            *entry = Tracked::default();
        }
    }

    pub(super) fn settle(&mut self, touches: impl Fn(Key, [f64; 3], f64) -> bool) {
        let now = self.frame;
        self.hulls.retain(|_, hull| hull.seen == now);
        let hulls = &self.hulls;
        self.leans.retain(|key, _| hulls.contains_key(key));
        for entry in &mut self.slots {
            let Some(newest) = entry.samples[0] else { continue };
            if let Some((key, place)) = entry.on {
                let follows = self.hulls.get(&key).is_some_and(|hull| match hull.at(newest.tick) {
                    Some(frame) => position(&local(&frame, &newest.frame)).distance_to(&position(&place)) <= FOLLOW,
                    None => true,
                });
                if !follows {
                    entry.on = None;
                    entry.released = true;
                }
                continue;
            }
            if entry.samples[1].is_none() {
                continue;
            }
            let mut best: Option<(f64, Key, Matrix4)> = None;
            for (key, hull) in &self.hulls {
                let mut matched = entry.samples.iter().flatten().filter_map(|s| hull.at(s.tick).map(|f| (*s, f)));
                let (Some((later, now_frame)), Some((earlier, then_frame))) = (matched.next(), matched.next()) else {
                    continue;
                };
                if later.tick <= earlier.tick {
                    continue;
                }
                let moved = position(&later.frame).distance_to(&position(&earlier.frame)) >= MOVED;
                if !moved && position(&now_frame).distance_to(&position(&then_frame)) < MOVED {
                    continue;
                }
                let place = local(&now_frame, &later.frame);
                let prev_place = local(&then_frame, &earlier.frame);
                let here = position(&place);
                let then = position(&prev_place);
                let gap = here.distance_to(&then);
                if gap > MATCH {
                    continue;
                }
                let q_now = quat_of(&place);
                let q_then = quat_of(&prev_place);
                let q_dot = (q_now.x * q_then.x + q_now.y * q_then.y + q_now.z * q_then.z + q_now.w * q_then.w).abs();
                if q_dot < ROTATION_DOT {
                    continue;
                }
                if best.as_ref().is_none_or(|b| gap < b.0 || (gap == b.0 && *key < b.1))
                    && touches(*key, [here.x, here.y, here.z], SURFACE_REACH)
                    && touches(*key, [then.x, then.y, then.z], SURFACE_REACH)
                {
                    best = Some((gap, *key, place));
                }
            }
            if let Some((_, key, place)) = best {
                entry.on = Some((key, place));
                entry.released = false;
                entry.fade = 0.0;
            }
        }
    }

    /// Updates `matrix` when this slot is riding a hull (or fading off one).
    /// Returns `Some((position, quaternion, riding))` when `matrix` was updated.
    pub(super) fn draw(
        &mut self,
        slot: usize,
        matrix: &mut [f64; 16],
        dt: f64,
        drawn: impl Fn(Key) -> Option<Matrix4>,
    ) -> Option<([f64; 3], [f64; 4], bool)> {
        let entry = self.slots.get_mut(slot)?;
        entry.key?;
        if let Some((hull, place)) = entry.on.and_then(|(key, place)| drawn(key).map(|hull| (hull, place))) {
            let mut frame = hull;
            frame.multiply(&place);
            let mut at = Vector3::default();
            let mut turn = Quaternion::default();
            let mut scale = Vector3::default();
            frame.decompose(&mut at, &mut turn, &mut scale);
            *matrix = frame.elements;
            entry.drawn = Some(at);
            return Some(([at.x, at.y, at.z], [turn.x, turn.y, turn.z, turn.w], true));
        }
        if entry.released {
            entry.released = false;
            if let Some(last) = entry.drawn.take() {
                let current = Vector3::new(matrix[12], matrix[13], matrix[14]);
                entry.offset.sub_vectors(&last, &current);
                entry.fade = FADE;
            }
        }
        if entry.fade > 0.0 {
            let weight = entry.fade / FADE;
            matrix[12] += entry.offset.x * weight;
            matrix[13] += entry.offset.y * weight;
            matrix[14] += entry.offset.z * weight;
            entry.fade = if entry.fade > dt { entry.fade - dt } else { 0.0 };
            let q = quat_of(&Matrix4 { elements: *matrix });
            return Some(([matrix[12], matrix[13], matrix[14]], [q.x, q.y, q.z, q.w], false));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HULL: Key = (9, 1);

    fn feed_hull(riders: &mut Riders, tick: f64, z: f64, yaw: f64) -> Matrix4 {
        let half = yaw * 0.5;
        let q_hull = [0.0, half.sin(), 0.0, half.cos()];
        let tilt = z * 0.01;
        let hull = hull_frame([0.0, 0.0, z], q_hull, tilt, 0.0, false);
        riders.lean(HULL, tilt, 0.0);
        riders.hull(HULL, tick, [0.0, 0.0, z], q_hull, false);
        hull
    }

    fn feed_grenade(riders: &mut Riders, tick: f64, hull: &Matrix4, local_pos: [f64; 3], tumble: f64) {
        let mut p = Vector3::new(local_pos[0], local_pos[1], local_pos[2]);
        p.apply_matrix4(hull);
        let mut q = quat_of(hull);
        if tumble != 0.0 {
            let mut spin = Quaternion::default();
            spin.set_from_axis_angle(&Vector3::new(1.0, 0.0, 0.0), tumble);
            q.multiply(&spin);
        }
        riders.grenade(3, (42, 1), tick, [p.x, p.y, p.z], [q.x, q.y, q.z, q.w]);
    }

    fn feed_step(riders: &mut Riders, tick: f64, z: f64, yaw: f64, local_pos: [f64; 3], tumble: f64) {
        riders.begin();
        let hull = feed_hull(riders, tick, z, yaw);
        feed_grenade(riders, tick, &hull, local_pos, tumble);
        riders.settle(|_, pt, reach| (pt[0] - 1.0).abs() <= reach && (pt[1] - 0.5).abs() <= reach);
    }

    #[test]
    fn sticky_grenade_follows_driving_and_turning_drawn_hull_and_fades_on_release() {
        let mut riders = Riders::new(8);
        feed_step(&mut riders, 10.0, 0.0, 0.0, [1.0, 0.5, 0.0], 0.0);
        feed_step(&mut riders, 13.0, 1.2, 0.25, [1.0, 0.5, 0.0], 0.0);

        // Drawn hull is predicted ahead of server records (z = 2.4, yaw = 0.5).
        let drawn = hull_frame([0.0, 0.0, 2.4], [0.0, 0.25_f64.sin(), 0.0, 0.25_f64.cos()], 0.024, 0.0, false);
        let mut expected = Vector3::new(1.0, 0.5, 0.0);
        expected.apply_matrix4(&drawn);
        let mut mat = Matrix4::default().elements;
        let out = riders.draw(3, &mut mat, 1.0 / 60.0, |k| (k == HULL).then_some(drawn));
        let (pos, _, riding) = out.expect("locked onto hull");
        assert!(riding);
        assert!((pos[0] - expected.x).abs() < 1e-6);
        assert!((pos[1] - expected.y).abs() < 1e-6);
        assert!((pos[2] - expected.z).abs() < 1e-6);

        // Detach when hull disappears from records: smoothly fades back.
        riders.begin();
        riders.settle(|_, _, _| true);
        let mut falling = Matrix4::default().elements;
        falling[12] = expected.x + 2.0;
        falling[13] = expected.y - 1.0;
        falling[14] = expected.z;
        let out = riders.draw(3, &mut falling, 1.0 / 60.0, |_| None);
        let (faded, _, riding) = out.expect("fading after release");
        assert!(!riding);
        assert!((faded[0] - expected.x).abs() < 1e-6, "starts at last drawn hull point without pop");
    }

    #[test]
    fn sticky_grenade_locks_when_driven_hull_publishes_more_often_than_grenade() {
        let mut riders = Riders::new(8);
        feed_step(&mut riders, 10.0, 0.0, 0.0, [1.0, 0.5, 0.0], 0.0);
        for (tick, z, yaw) in [(11.0, 0.4, 0.08), (12.0, 0.8, 0.16)] {
            riders.begin();
            feed_hull(&mut riders, tick, z, yaw);
            riders.settle(|_, pt, reach| (pt[0] - 1.0).abs() <= reach && (pt[1] - 0.5).abs() <= reach);
        }
        feed_step(&mut riders, 13.0, 1.2, 0.25, [1.0, 0.5, 0.0], 0.0);

        let drawn = hull_frame([0.0, 0.0, 2.4], [0.0, 0.25_f64.sin(), 0.0, 0.25_f64.cos()], 0.024, 0.0, false);
        let mut expected = Vector3::new(1.0, 0.5, 0.0);
        expected.apply_matrix4(&drawn);
        let mut mat = Matrix4::default().elements;
        let out = riders.draw(3, &mut mat, 1.0 / 60.0, |k| (k == HULL).then_some(drawn));
        let (pos, _, riding) = out.expect("locked despite faster hull cadence");
        assert!(riding);
        assert!((pos[0] - expected.x).abs() < 1e-6);
        assert!((pos[1] - expected.y).abs() < 1e-6);
        assert!((pos[2] - expected.z).abs() < 1e-6);
    }

    #[test]
    fn sticky_grenade_locks_when_grenade_publishes_more_often_than_hull() {
        let mut riders = Riders::new(8);
        feed_step(&mut riders, 10.0, 0.0, 0.0, [1.0, 0.5, 0.0], 0.0);
        // Intermediate grenade samples arrive between hull snapshots (ticks 11, 12).
        for (tick, z, yaw) in [(11.0_f64, 0.4_f64, 0.08_f64), (12.0, 0.8, 0.16)] {
            let half: f64 = yaw * 0.5;
            let hull = hull_frame([0.0, 0.0, z], [0.0, half.sin(), 0.0, half.cos()], z * 0.01, 0.0, false);
            feed_grenade(&mut riders, tick, &hull, [1.0, 0.5, 0.0], 0.0);
        }
        feed_step(&mut riders, 13.0, 1.2, 0.25, [1.0, 0.5, 0.0], 0.0);

        let drawn = hull_frame([0.0, 0.0, 2.4], [0.0, 0.25_f64.sin(), 0.0, 0.25_f64.cos()], 0.024, 0.0, false);
        let mut expected = Vector3::new(1.0, 0.5, 0.0);
        expected.apply_matrix4(&drawn);
        let mut mat = Matrix4::default().elements;
        let out = riders.draw(3, &mut mat, 1.0 / 60.0, |k| (k == HULL).then_some(drawn));
        let (pos, _, riding) = out.expect("locked despite faster grenade cadence");
        assert!(riding);
        assert!((pos[0] - expected.x).abs() < 1e-6);
        assert!((pos[1] - expected.y).abs() < 1e-6);
        assert!((pos[2] - expected.z).abs() < 1e-6);
    }

    #[test]
    fn tumbling_grenade_passing_hull_does_not_attach() {
        let mut riders = Riders::new(8);
        feed_step(&mut riders, 10.0, 0.0, 0.0, [1.0, 0.5, 0.0], 0.0);
        feed_step(&mut riders, 13.0, 1.2, 0.0, [1.0, 0.5, 0.0], 0.8);
        let drawn = hull_frame([0.0, 0.0, 2.0], [0.0, 0.0, 0.0, 1.0], 0.0, 0.0, false);
        let mut mat = Matrix4::default().elements;
        assert!(riders.draw(3, &mut mat, 1.0 / 60.0, |k| (k == HULL).then_some(drawn)).is_none());
    }
}
