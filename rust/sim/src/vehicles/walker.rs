//! A walker or riding animal on the ground (walkGround,
//! standOnLegs): it moves at its speeds in the plane, its wall probes push
//! it out of what it walks into, and its probes (an animal's, lying with
//! the ground) or its legs' rays find the floor under it.

use super::hull::{approach, truthy, Hull, Input, DOWN, UP};
use super::VehicleWorld;
use crate::rig::math;
use three::{clamp, Euler, EulerOrder, Quaternion, Vector3};
use v8math::{hypot, max, min};

/// walkGround.
pub fn walk_ground<W: VehicleWorld>(v: &mut Hull, w: &mut W, dt: f64, input: &Input, driving: bool, old_yaw: f64) {
    // A 2005 walker boosting walks toward its BoostSpeed instead of its own.
    let top = match v.boost.filter(|_| v.boosting) {
        Some(b) => b.speed,
        None => v.speed,
    };
    let forward = if driving { v.forward_input * (if v.forward_input >= 0.0 { top } else { v.reverse_speed }) } else { 0.0 };
    let right = if driving && truthy(v.strafe_speed) { v.right_input * v.strafe_speed } else { 0.0 };
    let norm = max(1.0, hypot(v.forward_input, if truthy(v.strafe_speed) { v.right_input } else { 0.0 }));
    let sin = math::sin(v.yaw);
    let cos = math::cos(v.yaw);
    let accel = if truthy(forward) || truthy(right) { v.acceleration } else { v.deceleration * (if input.brake { 2.0 } else { 1.0 }) };
    // +Z is forward in the assets; screen-right is -X in that frame.
    v.velocity.x = approach(v.velocity.x, (sin * forward - cos * right) / norm, accel * dt);
    v.velocity.z = approach(v.velocity.z, (cos * forward + sin * right) / norm, accel * dt);
    let legs = if v.creature { None } else { v.legs.take() };
    if !v.creature && legs.is_none() {
        v.roll -= v.roll * (1.0 - math::exp(-5.0 * dt));
        v.tilt -= v.tilt * (1.0 - math::exp(-4.0 * dt));
    }
    v.position.x += v.velocity.x * dt;
    v.position.z += v.velocity.z * dt;
    w.enable_body(v.body, false);
    v.quaternion.set_from_axis_angle(&UP, v.yaw);
    let q = v.quaternion;
    v.push_walls(w, old_yaw, &q, false);
    if let Some(legs) = legs {
        if legs.swbf2 && legs.pairs.len() == 1 {
            feel_terrain_ahead(v, w, &legs);
        }
        stand_on_legs(v, w, dt, &legs);
        v.legs = Some(legs);
        w.enable_body(v.body, v.alive);
        return;
    }
    // Several suspension probes keep the hull from climbing walls or flying
    // across a missing floor. Gravity takes over at ledges and map cuts.
    let mut floor = f64::NEG_INFINITY;
    v.support_normal.set(0.0, 0.0, 0.0);
    let mut supports = 0u32;
    let mut height_sum = 0.0;
    for p in 0..v.support_probes.len() {
        let mut from = v.support_probes[p];
        from.apply_quaternion(&v.quaternion).add(&v.position);
        from.y = v.position.y + v.bounds_min.y + 1.2;
        if let Some(hit) = w.cast(&from, &DOWN, 6.0, None) {
            if hit.normal.y > 0.65 {
                if v.creature {
                    // The contact plane projected back to the model origin.
                    height_sum += hit.point.y + (hit.normal.x * (hit.point.x - v.position.x) + hit.normal.z * (hit.point.z - v.position.z)) / hit.normal.y;
                    v.support_normal.add(&hit.normal);
                    supports += 1;
                } else {
                    floor = max(floor, hit.point.y);
                }
            }
        }
    }
    if supports > 0 {
        floor = height_sum / supports as f64;
        let mut normal = v.support_normal;
        normal.normalize();
        v.support_normal = normal;
        v.align_ground(&normal, 1.0 - math::exp(-14.0 * dt));
    }
    // A walker wades: the floor under the water holds it.
    if floor.is_finite() {
        let target = floor + if v.creature { 0.0 } else { -v.bounds_min.y + v.hover };
        if target > v.position.y + 1.1 {
            v.position.x = v.previous.x;
            v.position.z = v.previous.z;
            v.velocity.x = 0.0;
            v.velocity.z = 0.0;
        } else {
            v.position.y += (target - v.position.y) * (if v.creature { 1.0 } else { 1.0 - math::exp(-14.0 * dt) });
            v.velocity.y = 0.0;
        }
    } else {
        v.velocity.y -= 20.0 * dt;
        v.position.y += v.velocity.y * dt;
    }
    w.enable_body(v.body, v.alive);
}

/// The 2005 game's terrain feelers of a walker with one leg pair: two
/// lines from 0.85 x LegRayHitLength over its origin, 0.68 of that length
/// along its heading (against it when it backs) and 0.6 to either side. The
/// walker is moved back by each line's blocked part, so it never walks into
/// terrain that rises higher than the feelers ahead of it: its legs' rays
/// would otherwise find the top and lift it there in one step. On maps
/// without terrain there is nothing to feel.
fn feel_terrain_ahead<W: VehicleWorld>(v: &mut Hull, w: &mut W, legs: &super::hull::Legs) {
    let reach = FEELER_HEIGHT * legs.ray_length;
    let start = Vector3::new(v.position.x, v.position.y + reach, v.position.z);
    let back = if v.forward_input < 0.0 { -1.0 } else { 1.0 };
    let (dx, dz) = (back * math::sin(v.yaw), back * math::cos(v.yaw));
    let (ahead, side) = (FEELER_AHEAD * reach, FEELER_SIDE * reach);
    for s in [1.0, -1.0] {
        let (sx, sz) = (dx * ahead - dz * side * s, dz * ahead + dx * side * s);
        let Some(free) = terrain_free(w, &start, sx, sz) else { return };
        v.position.x -= sx * (1.0 - free);
        v.position.z -= sz * (1.0 - free);
    }
}

/// A leg's ray straight down from `from` within `far`: the distance to the
/// floor it stands on. A 2005 walker's leg meets only the faces of map
/// pieces that look up at it, as that game's ray test meets only the faces
/// a ray comes at from their front: the underside of a root arch, a bridge
/// or the flight of a ramp above is passed through, where meeting it lifted
/// the walker onto it. Terrain counts either way.
pub(super) fn leg_ray<W: VehicleWorld>(w: &mut W, from: &Vector3, far: f64, one_sided: bool) -> Option<f64> {
    let mut start = *from;
    let mut gone = 0.0;
    for _ in 0..LEG_RAY_PASSES {
        let hit = w.cast(&start, &DOWN, far - gone, None)?;
        if !one_sided || hit.terrain || hit.normal.y >= FRONT_FACE {
            return Some(gone + hit.distance);
        }
        let past = hit.distance + PAST_BACK_FACE;
        gone += past;
        start.y -= past;
        if gone >= far {
            return None;
        }
    }
    None
}

/// A face is met from its front when the ray runs against its normal by
/// more than this (the 2005 game's own threshold); the leg ray goes on this
/// far past a face met from behind, at most LEG_RAY_PASSES times.
const FRONT_FACE: f64 = 1e-5;
const PAST_BACK_FACE: f64 = 1e-3;
const LEG_RAY_PASSES: u32 = 8;

/// FEELER_HEIGHT, FEELER_AHEAD, FEELER_SIDE: the 2005 walker's feelers, as
/// shares of its LegRayHitLength and of the feelers' height.
const FEELER_HEIGHT: f64 = 0.85;
const FEELER_AHEAD: f64 = 0.8;
const FEELER_SIDE: f64 = 0.7;

/// How much of the level line from `start` along (sx, sz) is clear of the
/// terrain (1: all of it); None: the map has no terrain. A line that starts
/// under the terrain counts only where it comes out above it and goes in
/// again.
fn terrain_free<W: VehicleWorld>(w: &mut W, start: &Vector3, sx: f64, sz: f64) -> Option<f64> {
    const STEPS: u32 = 32;
    let top = start.y + 1000.0;
    let over = |w: &mut W, f: f64| w.ground(start.x + sx * f, start.z + sz * f, top).map(|g| start.y - g.height);
    let mut last = over(w, 0.0)?;
    for i in 1..=STEPS {
        let f = f64::from(i) / f64::from(STEPS);
        let Some(now) = over(w, f) else { return Some(1.0) };
        if last > 0.0 && now <= 0.0 {
            return Some(f - (1.0 / f64::from(STEPS)) * now / (now - last));
        }
        last = now;
    }
    Some(1.0)
}

/// standOnLegs: a walker on its legs, as the 2004 game stands
/// one (docs/vehicles.md "Standing on the ground"). A 2005 walker with one
/// pair stands still while its feet are within 0.1 m below the floor and
/// falls freely when they are over it.
pub fn stand_on_legs<W: VehicleWorld>(v: &mut Hull, w: &mut W, dt: f64, legs: &super::hull::Legs) {
    let l = legs.ray_length;
    let k = dt * 60.0;
    let mut q = Quaternion::default();
    q.set_from_euler(&Euler::new(-v.tilt, v.yaw, v.roll, EulerOrder::YXZ));
    let mut heights = std::mem::take(&mut v.support_heights); heights.clear();
    let created = v.leg_side.is_none();
    if created {
        let mut sides = std::mem::take(&mut v.leg_side_scratch);
        sides.clear(); sides.resize(legs.pairs.len(), 0.0);

        v.leg_side = Some(sides);
    }
    w.leg_side(v.index, v.leg_side.as_mut().unwrap(), created);
    for (i, pair) in legs.pairs.iter().enumerate() {
        let mut h = [0.0; 2];
        for (j, at) in pair.iter().enumerate() {
            let mut from = Vector3::new(at[0], at[1], at[2]);
            from.apply_quaternion(&q).add(&v.position);
            from.y += l;
            h[j] = match leg_ray(w, &from, 2.0 * l, legs.swbf2) {
                Some(distance) => l - distance,
                None => -l,
            };
        }
        let lo = min(h[0], h[1]);
        let hi = max(h[0], h[1]);
        heights.push(if legs.orient_roll { (h[0] + h[1]) / 2.0 } else { lo + (hi - lo) * clamp((hi - l / 2.0) / (0.4 * l), 0.0, 1.0) });
        let side = clamp(-0.6 * (h[0] - h[1]), -1.0, 1.0);
        let sides = v.leg_side.as_mut().unwrap();
        w.leg_side(v.index, sides, false);
        // A shared array can be shortened by a query callback. JavaScript
        // then reads undefined, adds to NaN, and extends it at this index.
        if sides.len() <= i { sides.resize(i + 1, f64::NAN); }
        sides[i] += (side - sides[i]) * min(1.0, 0.4 * k);
        w.leg_side(v.index, sides, true);
    }
    // The rays meet terrain and buildings, not water: a walker wades.
    if heights.len() >= 2 {
        // (A centimetre's grace: a foot exactly on flat ground reads 0.)
        if !heights.iter().any(|&h| h > -0.01) {
            v.velocity.y -= 29.4 * dt;
            v.position.y += v.velocity.y * dt;
            v.support_heights = heights; return;
        }
        v.velocity.y = 0.0;
        const MAX: f64 = 0.2955;
        v.tilt = clamp(v.tilt + 0.01 * k * (heights[0] - heights[heights.len() - 1]), -MAX, MAX);
        if legs.width > 1.0 {
            let sides = v.leg_side.as_ref().unwrap();
            let mut sum = 0.0;
            for s in sides {
                sum += s;
            }
            let side = sum / sides.len() as f64;
            v.roll += (clamp(math::atan(side / legs.width), -MAX, MAX) - v.roll) * min(1.0, 0.05 * k);
        }
        let rise = (max(heights[0], -0.1 * k) + max(heights[1], -0.1 * k)) / 2.0;
        v.position.y += rise;
        v.support_heights = heights; return;
    }
    // One pair (the AT-ST); none at all reads undefined, NaN here.
    let h = heights.first().copied().unwrap_or(f64::NAN);
    if h >= 0.0 {
        v.velocity.y = 0.0;
        if !legs.swbf2 || h > 0.1 {
            v.position.y += h - 0.1;
        }
    } else {
        v.velocity.y -= 29.4 * dt;
        // The 2005 walker falls by its speed and is lifted back the next step;
        // stopping the fall at the floor kept its speed growing on a slope down.
        v.position.y += if legs.swbf2 { v.velocity.y * dt } else { max(v.velocity.y * dt, h) };
    }
    v.support_heights = heights;
}
