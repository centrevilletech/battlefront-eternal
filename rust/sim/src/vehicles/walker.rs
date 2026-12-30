//! A walker or riding animal on the ground (walkGround,
//! standOnLegs): it moves at its speeds in the plane, its wall probes push
//! it out of what it walks into, and its probes (an animal's, lying with
//! the ground) or its legs' rays find the floor under it.

use super::hull::{angle, or_zero, pushed, truthy, Hull, Input, DOWN, UP};
use super::VehicleWorld;
use crate::rig::math;
use three::{clamp, Euler, EulerOrder, Quaternion, Vector3};
use v8math::{abs, hypot, max, min};

/// How much of a mouse turn past the arc is kept for the coming ticks (s): two ticks, so a look sampled every other
/// tick still turns the hull at its full rate. The driver's look keeps it; his aim never leaves the arc.
const LOOK_AHEAD: f64 = 1.0 / 30.0;

/// `aim` held inside `arc` about a hull's heading. An aim inside it stays exactly as it is.
pub(super) fn within(arc: [f64; 2], yaw: f64, aim: f64) -> f64 {
    let off = angle(aim - yaw);
    let inside = clamp(off, arc[0], arc[1]);
    if inside == off { aim } else { yaw + inside }
}

/// A person steers a walker. Its driver looks about inside `arc`, measured from the hull's heading, and a look past
/// it turns the hull after him, at most at its turn rate. A 2004 walker's side keys turn it and the view rides
/// along. A 2005 walker turns until it walks where the stick points from the view, the view staying where it looks
/// as far as the arc lets it; `walked` leaves with its pace: the stick's length ahead or back, or nothing while it
/// turns on the spot first. Returns where the driver's aim goes back to if a wall vetoes the turn.
pub(super) fn steer_by_person(v: &mut Hull, dt: f64, walked: &mut Input, arc: [f64; 2]) -> Option<f64> {
    v.aim_player_seat();
    let rate = v.turn_speed(walked);
    // A 2004 look past the arc is a share of its MaxTurnSpeed, and the hull turns by that share of its own rate.
    let asks = if v.turn_speeds.is_none() { v.turn_rate } else { rate };
    let before = within(arc, v.yaw, v.seats[0].aim_yaw);
    // A held turn key moves the look as the mouse does.
    let aim = v.seats[0].aim_yaw - clamp(or_zero(walked.turn), -1.0, 1.0) * asks * dt;
    let off = angle(aim - v.yaw);
    let past = off - clamp(off, arc[0], arc[1]);
    let side = clamp(or_zero(walked.right), -1.0, 1.0);
    let by_stick = v.turn_speeds.is_some() && pushed(walked);
    let mut bearing_error = 0.0;
    let wanted = if by_stick {
        let forward = or_zero(walked.forward);
        let bearing = clamp(math::atan2(side, abs(forward)), -v.side_bearing, v.side_bearing);
        // Backing, it turns its other flank so that it still leaves toward the stick.
        bearing_error = angle(aim + if forward < 0.0 { bearing } else { -bearing } - v.yaw);
        let half_arc = max(abs(arc[0]), abs(arc[1])) * 0.5;
        walked.forward = if abs(forward) < 0.5 && 0.95 * abs(bearing_error) >= half_arc {
            0.0
        } else {
            min(hypot(forward, side), 1.0) * if forward < 0.0 { -1.0 } else { 1.0 }
        };
        clamp(bearing_error * 5.0, -rate, rate)
    } else if v.turn_speeds.is_none() {
        -side * rate
    } else {
        0.0
    };
    v.yaw_rate += (wanted - v.yaw_rate) * (1.0 - math::exp(-9.0 * dt));
    let mut keyed = v.yaw_rate * dt;
    if by_stick && keyed * bearing_error > 0.0 && abs(keyed) > abs(bearing_error) {
        keyed = bearing_error;
    }
    let most = rate * dt;
    let asked = clamp(past, -asks * dt, asks * dt);
    let share = if asks == rate || asked == 0.0 { asked } else { asked * (rate / asks) };
    let follow = if by_stick { 0.0 } else { share * if v.turn_speeds.is_none() { 1.0 - abs(side) } else { 1.0 } };
    let turned = clamp(keyed + follow, -most, most);
    v.yaw += turned;
    let ridden = if v.turn_speeds.is_none() { turned - follow } else { 0.0 };
    // What the look asked for is spent, however little the hull turned for it.
    let look = aim + ridden - (asked - share);
    let aim = within(arc, v.yaw, look);
    let keep = if follow == 0.0 { 0.0 } else { asks * LOOK_AHEAD };
    v.set_driver_aim(aim, clamp(angle(look - aim), -keep, keep));
    (turned != 0.0).then_some(before)
}

/// walkGround. Neither game's walker carries momentum to its side: it moves along its heading as it now stands,
/// however fast it turns. Its pace eases up and down (ours).
pub fn walk_ground<W: VehicleWorld>(v: &mut Hull, w: &mut W, dt: f64, input: &Input, driving: bool, old_yaw: f64) {
    // A 2005 walker boosting walks toward its BoostSpeed instead of its own.
    let top = match v.boost.filter(|_| v.boosting) {
        Some(b) => b.speed,
        None => v.speed,
    };
    let forward = if driving { v.forward_input * (if v.forward_input >= 0.0 { top } else { v.reverse_speed }) } else { 0.0 };
    let accel = if truthy(forward) { v.acceleration } else { v.deceleration * (if input.brake { 2.0 } else { 1.0 }) };
    // What it walks at turns with it, so only a wall it slides along leaves it a speed off its heading.
    let (sin, cos) = (math::sin(v.yaw - old_yaw), math::cos(v.yaw - old_yaw));
    let (x, z) = (v.velocity.x * cos + v.velocity.z * sin, v.velocity.z * cos - v.velocity.x * sin);
    // +Z is forward in the assets.
    let pace = forward / max(1.0, abs(v.forward_input));
    let (to_x, to_z) = (math::sin(v.yaw) * pace - x, math::cos(v.yaw) * pace - z);
    let share = min(1.0, accel * dt / max(hypot(to_x, to_z), 1e-9));
    v.velocity.x = x + to_x * share;
    v.velocity.z = z + to_z * share;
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
        feel_terrain_ahead(v, w, &legs);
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

/// Both games' terrain feelers: two level lines from 0.85 x LegRayHitLength
/// over the walker's origin, 0.68 of that length along its heading (against
/// it when it backs) and 0.6 to either side. A walker with more than one leg
/// pair feels from over its leading pair, the second one when it backs, and
/// 1.3 times as far. The walker is moved back by each line's blocked part, so
/// a bank that crosses the lines can stop the walker before its legs' rays
/// find the top and lift it there. On maps without terrain there is nothing
/// to feel.
fn feel_terrain_ahead<W: VehicleWorld>(v: &mut Hull, w: &mut W, legs: &super::hull::Legs) {
    let mut reach = FEELER_HEIGHT * legs.ray_length;
    let mut start = Vector3::new(v.position.x, v.position.y + reach, v.position.z);
    let backing = v.forward_input < 0.0;
    let (sin, cos) = (math::sin(v.yaw), math::cos(v.yaw));
    if legs.pairs.len() > 1 {
        let [left, right] = legs.pairs[usize::from(backing)];
        let along = (left[2] + right[2]) / 2.0;
        start.x += sin * along;
        start.z += cos * along;
        reach *= FEELER_PAIRS;
    }
    let back = if backing { -1.0 } else { 1.0 };
    let (dx, dz) = (back * sin, back * cos);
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

/// FEELER_HEIGHT, FEELER_AHEAD, FEELER_SIDE: a walker's feelers, as shares of
/// its LegRayHitLength and of the feelers' height. FEELER_PAIRS: how much
/// farther a walker with more than one leg pair feels.
const FEELER_HEIGHT: f64 = 0.85;
const FEELER_AHEAD: f64 = 0.8;
const FEELER_SIDE: f64 = 0.7;
const FEELER_PAIRS: f64 = 1.3;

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

#[cfg(test)]
mod steering_tests {
    use super::super::hull::{angle, boost_tests::tick_world::RegionWorld, Lease, Seat};
    use super::*;

    const SUBSTEP: f64 = 1.0 / 120.0;
    const SIDE_BEARING: f64 = 87.0 * std::f64::consts::PI / 180.0;

    /// A walker a person drives, on the authority or predicted: 2005's with turn speeds, 2004's without.
    fn walker(turn_speeds: Option<[f64; 3]>, arc: f64, predicted: bool) -> Hull {
        let seat = Seat {
            lease: (!predicted).then_some(Lease { network_human: true, ..Default::default() }),
            look_yaw: Some(0.0),
            look_pitch: Some(0.0),
            ..Default::default()
        };
        Hull {
            alive: true, walking: true, driver: predicted, turn_rate: 0.6, turn_speeds, steer_arc: Some([-arc, arc]), side_bearing: SIDE_BEARING,
            speed: 2.5, reverse_speed: 2.5, acceleration: 8.0, deceleration: 10.0, seats: vec![seat], ..Default::default()
        }
    }

    fn look(v: &mut Hull, by: f64) {
        let yaw = v.seats[0].look_yaw.unwrap() + by;
        v.seats[0].look_yaw = Some(yaw);
    }

    /// A substep over flat ground: the bare test world has none, and a hull that falls out of it dies.
    fn step(v: &mut Hull, w: &mut RegionWorld, input: &Input) {
        v.tick(w, SUBSTEP, input);
        (v.position.y, v.velocity.y) = (0.0, 0.0);
    }

    fn off_heading(v: &Hull) -> f64 {
        angle(v.seats[0].aim_yaw - v.yaw)
    }

    #[test]
    fn a_walker_moves_only_along_its_heading_whatever_the_stick() {
        for turn_speeds in [None, Some([0.13; 3])] {
            for (forward, right) in [(0.0, 1.0), (1.0, 1.0), (-1.0, 1.0), (1.0, -1.0)] {
                let (mut v, mut w) = (walker(turn_speeds, 0.35, false), RegionWorld::default());
                // An AT-ST's pace and a quick turn.
                (v.speed, v.reverse_speed, v.turn_rate) = (6.5, 6.5, 1.5);
                for _ in 0..600 {
                    step(&mut v, &mut w, &Input { forward, right, ..Default::default() });
                    let (x, z) = (v.velocity.x, v.velocity.z);
                    let across = x * math::cos(v.yaw) - z * math::sin(v.yaw);
                    assert!(abs(across) < 1e-9, "sliding {across} m/s with {forward} {right}");
                }
                assert!(v.yaw != 0.0, "its side key turns it");
                assert!(forward == 0.0 || hypot(v.velocity.x, v.velocity.z) > 6.4, "turning costs it no pace");
            }
        }
    }

    #[test]
    fn a_walker_slides_along_a_wall_and_comes_to_rest() {
        let (mut v, mut w) = (walker(None, 0.35, false), RegionWorld::default());
        let facing = std::f64::consts::FRAC_PI_4;
        (v.yaw, v.seats[0].look_yaw) = (facing, Some(facing));
        let mut walk = |v: &mut Hull, forward| {
            step(v, &mut w, &Input { forward, ..Default::default() });
            // The wall takes what goes into it.
            v.velocity.x = 0.0;
        };
        for _ in 0..480 {
            walk(&mut v, 1.0);
        }
        assert!((v.velocity.z - 2.5 * math::cos(facing)).abs() < 1e-3, "{}", v.velocity.z);
        for _ in 0..480 {
            walk(&mut v, 0.0);
        }
        assert!(abs(v.velocity.z) < 1e-6, "{}", v.velocity.z);
    }

    #[test]
    fn a_drivers_look_stays_in_his_arc_and_past_it_turns_the_hull() {
        for (turn_speeds, rate) in [(None, 0.6), (Some([0.13; 3]), 0.26)] {
            for predicted in [false, true] {
                for arc in [0.0, 0.35] {
                    let (mut v, mut w) = (walker(turn_speeds, arc, predicted), RegionWorld::default());
                    // Within the arc only the view turns.
                    look(&mut v, arc * 0.5);
                    step(&mut v, &mut w, &Input::default());
                    assert_eq!((v.yaw, v.seats[0].aim_yaw), (0.0, arc * 0.5));
                    // A long, fast sweep, sampled every other tick as at 30 frames a second.
                    for i in 0..240 {
                        if i % 4 == 0 {
                            look(&mut v, 0.1);
                        }
                        step(&mut v, &mut w, &Input::default());
                        assert!(abs(off_heading(&v)) <= arc + 1e-9, "the aim left the arc: {}", off_heading(&v));
                    }
                    assert!((v.yaw - 2.0 * rate).abs() < 0.1 * rate, "turned {} at {rate}", v.yaw);
                    // The mouse at rest, the hull stops with the view at the arc's end.
                    for _ in 0..60 {
                        step(&mut v, &mut w, &Input::default());
                    }
                    let yaw = v.yaw;
                    step(&mut v, &mut w, &Input::default());
                    assert_eq!(v.yaw, yaw);
                    assert!((off_heading(&v) - arc).abs() < 1e-9);
                }
            }
        }
    }

    /// The class the authority keeps (the admitted keys, written and read again) drives a walker exactly as the whole
    /// class the client predicts with does.
    #[test]
    fn a_walker_drives_the_same_admitted_and_predicted() {
        use crate::{vehicles::class::HullClass, world::admit::rows::{fleet::class_keys, vehicle_pack::json}};
        let parse = |text: &str| bfe_content::json::parse(text).unwrap();
        for (settings, walk, arc) in [
            (r#"{"MaxTurnSpeed":"0.6","StoppedTurnSpeed":"0.2"}"#, "null", r#"{"YawLimits":"-90 90"}"#),
            (r#"{"MaxTurnSpeed":"0.6"}"#, "null", "{}"),
            (r#"{"ThrustAngleToStrafe":"45"}"#, r#"{"turn":[0.13,0.2,0.3]}"#, r#"{"YawLimits":"-20 20"}"#),
        ] {
            let def = parse(&format!(r#"{{"base":"walker","settings":{settings},"walk":{walk},"seats":[{{"settings":{arc}}}]}}"#));
            let made = |def: &bfe_content::value::Value, predicted| {
                let class = HullClass::new(def, 0.6);
                let mut v = walker(class.turn_speeds, 0.0, predicted);
                (v.steer_arc, v.side_bearing, v.walker_turn) = (class.steer_arc, class.side_bearing, class.walker_turn);
                v
            };
            let mut admitted = made(&parse(&json(&class_keys(&def)).unwrap()), false);
            let mut predicted = made(&def, true);
            assert!(admitted.steer_arc.is_some());
            let (mut a, mut b) = (RegionWorld::default(), RegionWorld::default());
            for i in 0..1200 {
                let input = Input { forward: f64::from(i / 200 % 3) - 1.0, right: f64::from(i / 90 % 3) - 1.0, ..Default::default() };
                for (v, w) in [(&mut admitted, &mut a), (&mut predicted, &mut b)] {
                    if i % 2 == 0 {
                        look(v, 0.05 * math::sin(f64::from(i) / 60.0));
                    }
                    step(v, w, &input);
                }
                assert_eq!((admitted.yaw, admitted.seats[0].aim_yaw, admitted.position.x), (predicted.yaw, predicted.seats[0].aim_yaw, predicted.position.x));
            }
            assert!(admitted.yaw != 0.0);
        }
    }

    /// Whatever turns it (its side keys, a turn key, the mouse, a bot), a 2004 hull turns at twice its StoppedTurnSpeed.
    #[test]
    fn a_2004_walker_turns_at_twice_its_stopped_turn_speed() {
        use crate::vehicles::class::HullClass;
        // An AT-ST's, an AT-AT's, an animal's that turns faster than its look asks, and one that names no speed.
        for (stopped, asks, rate) in [(r#""StoppedTurnSpeed":0.5,"#, 1.5, 1.0), (r#""StoppedTurnSpeed":0.05,"#, 0.4, 0.1), (r#""StoppedTurnSpeed":1,"#, 1.0, 2.0), ("", 0.6, 0.2)] {
            let def = bfe_content::json::parse(&format!(r#"{{"base":"walker","settings":{{{stopped}"MaxTurnSpeed":{asks}}}}}"#)).unwrap();
            let class = HullClass::new(&def, asks);
            for (how, input, mouse, bot) in [("side key", Input { right: -1.0, ..Default::default() }, 0.0, false), ("turn key", Input { turn: -1.0, ..Default::default() }, 0.0, false),
                ("mouse", Input::default(), 2.0 * asks, false), ("mouse, walking", Input { forward: 1.0, ..Default::default() }, 2.0 * asks, false), ("bot", Input::default(), 0.0, true)] {
                let (mut v, mut w) = (walker(None, 0.3, false), RegionWorld::default());
                (v.turn_rate, v.walker_turn) = (asks, class.walker_turn);
                if bot {
                    (v.seats[0].lease, v.seats[0].look_yaw) = (Some(Lease::default()), None);
                }
                let mut from = 0.0;
                for i in 0..360 {
                    if i == 240 {
                        from = v.yaw;
                    }
                    if bot {
                        v.seats[0].aim_yaw = v.yaw + 1.5;
                    } else {
                        look(&mut v, mouse * SUBSTEP);
                    }
                    step(&mut v, &mut w, &input);
                }
                assert!((v.yaw - from - rate).abs() < 0.02 * rate, "{how} turned {} in a second, not {rate}", v.yaw - from);
            }
        }
    }

    /// One small look turns the hull once and stays spent, also for an animal whose hull turns by more than its look asks.
    #[test]
    fn one_look_turns_a_2004_hull_once_and_for_good() {
        for (asks, rate, arc) in [(1.0, 2.0, 0.0), (1.0, 2.0, 0.3), (1.5, 1.0, 0.0), (0.4, 0.1, 0.0)] {
            for by in [8.0 / 2048.0, -8.0 / 2048.0] {
                let (mut v, mut w) = (walker(None, arc, false), RegionWorld::default());
                (v.turn_rate, v.walker_turn) = (asks, Some(rate));
                look(&mut v, by + if by > 0.0 { arc } else { -arc });
                for _ in 0..240 {
                    let before = v.yaw;
                    step(&mut v, &mut w, &Input::default());
                    assert!((v.yaw - before) * by.signum() > -1e-12, "it turned back {} at {asks}/{rate}, arc {arc}", v.yaw - before);
                }
                let share = by * rate / asks;
                assert!((v.yaw - share).abs() < 1e-9, "{} for {by} at {asks}/{rate}, arc {arc}", v.yaw);
                assert!(off_heading(&v).abs() <= arc + 1e-9);
            }
        }
    }

    #[test]
    fn a_2004_walkers_view_rides_with_its_side_keys() {
        let (mut v, mut w) = (walker(None, 0.6, false), RegionWorld::default());
        look(&mut v, 0.3);
        for _ in 0..240 {
            step(&mut v, &mut w, &Input { right: 1.0, ..Default::default() });
        }
        assert!(v.yaw < -1.0 && v.yaw > -1.2, "two seconds at 0.6 a second: {}", v.yaw);
        assert!((off_heading(&v) - 0.3).abs() < 1e-9);
        assert_eq!((v.velocity.x, v.velocity.z), (0.0, 0.0));
    }

    #[test]
    fn a_2005_walker_turns_to_walk_where_its_stick_points_from_the_view() {
        // A wide arc: the view stays, the hull turns to its side at twice its authored speed and walks off there.
        let (mut v, mut w) = (walker(Some([0.5; 3]), 1.6, false), RegionWorld::default());
        let left = Input { right: -1.0, ..Default::default() };
        for _ in 0..30 {
            step(&mut v, &mut w, &left);
        }
        assert_eq!((v.velocity.x, v.velocity.z), (0.0, 0.0), "it turns on the spot first");
        for _ in 0..600 {
            step(&mut v, &mut w, &left);
        }
        assert!((v.yaw - SIDE_BEARING).abs() < 0.01, "{}", v.yaw);
        assert_eq!(v.seats[0].aim_yaw, 0.0);
        assert!(v.velocity.x > 2.4, "at its full pace");
        // Forward, it walks where the driver looks.
        look(&mut v, 0.4);
        for _ in 0..600 {
            step(&mut v, &mut w, &Input { forward: 1.0, ..Default::default() });
        }
        assert!((v.yaw - 0.4).abs() < 0.01);
        // Backing with the same key, it leaves toward the same side.
        let from = v.position;
        for _ in 0..600 {
            step(&mut v, &mut w, &Input { forward: -1.0, right: -1.0, ..Default::default() });
        }
        assert!((v.yaw - 0.4 + math::atan2(1.0, 1.0)).abs() < 0.01, "{}", v.yaw);
        assert!(v.position.x > from.x, "to its left");
    }

    #[test]
    fn bots_still_steer_a_walker_by_their_own_aim() {
        let (mut v, mut w) = (walker(Some([0.5; 3]), 0.35, false), RegionWorld::default());
        v.seats[0].lease = Some(Lease::default());
        v.seats[0].look_yaw = None;
        v.seats[0].aim_yaw = 1.0;
        for _ in 0..600 {
            step(&mut v, &mut w, &Input::default());
        }
        assert_eq!(v.seats[0].aim_yaw, 1.0);
        assert!((v.yaw - 1.0).abs() < 1e-3);
    }
}

#[cfg(test)]
mod feeler_tests {
    use super::super::hull::{boost_tests::tick_world::RegionWorld, Legs, Seat};
    use super::*;

    #[test]
    fn both_lines_reach_past_the_leading_pair() {
        let legs = Legs {
            ray_length: 5.0,
            pairs: vec![[[1.0, 0.0, 6.0], [-1.0, 0.0, 6.0]], [[1.0, 0.0, -4.0], [-1.0, 0.0, -4.0]]],
            ..Default::default()
        };
        for (forward_input, edge) in [(1.0, 10.0), (-1.0, -8.0)] {
            // Both lines meet the slope 4 m beyond the leading pair. Each
            // reaches 4.42 m along the heading and pushes back by 0.42 m.
            let mut w = RegionWorld {
                terrain: Some(Box::new(move |_, z| 4.25 + (z - edge) * forward_input)),
                ..Default::default()
            };
            let mut v = Hull { forward_input, ..Default::default() };
            feel_terrain_ahead(&mut v, &mut w, &legs);
            assert!(abs(v.position.z + forward_input * 0.84) < 1e-9);
            assert!(abs(v.position.x) < 1e-9);
        }
    }

    /// How high a walker gets in a minute, forward or backward, from the floor of a valley whose sides rise at
    /// `degrees` from 20 m out, both ways along its heading.
    fn climbs(pairs: &[f64], ray_length: f64, swbf2: bool, degrees: f64, yaw: f64, forward: f64) -> f64 {
        let slope = math::sin(degrees.to_radians()) / math::cos(degrees.to_radians());
        let (sin, cos) = (math::sin(yaw), math::cos(yaw));
        let mut w = RegionWorld { terrain: Some(Box::new(move |x, z| max(0.0, abs(x * sin + z * cos) - 20.0) * slope)), ..Default::default() };
        let pairs = pairs.iter().map(|&z| [[2.0, 0.0, z], [-2.0, 0.0, z]]).collect();
        let mut v = Hull {
            alive: true, walking: true, driver: true, yaw, speed: 2.5, reverse_speed: 2.5, acceleration: 8.0, deceleration: 10.0,
            legs: Some(Legs { ray_length, orient_roll: false, width: 1.0, pairs, swbf2 }),
            seats: vec![Seat { aim_yaw: yaw, look_yaw: Some(yaw), look_pitch: Some(0.0), ..Default::default() }], ..Default::default()
        };
        for _ in 0..60 * 120 {
            v.tick(&mut w, 1.0 / 120.0, &Input { forward, ..Default::default() });
        }
        assert!(v.alive);
        v.position.y
    }

    #[test]
    fn a_walker_climbs_no_steep_terrain_forward_or_backward() {
        // Leg pairs and ray lengths as an AT-TE, an AT-AT, a spider walker and an AT-ST have them: a side each climbs and one it does not.
        for (pairs, ray_length, gentle, steep) in
            [(&[6.2, -6.2][..], 5.0, 15.0, 35.0), (&[4.8, -5.0], 16.0, 25.0, 45.0), (&[0.6, -0.6], 10.0, 30.0, 50.0), (&[-0.5], 5.0, 35.0, 60.0)] {
            for (swbf2, yaw, forward) in [(false, 0.0, 1.0), (false, 0.0, -1.0), (false, 0.7, -1.0), (true, 0.0, 1.0), (true, 0.7, -1.0)] {
                let what = format!("{pairs:?} {forward} at {yaw}, 2005 {swbf2}");
                let up = climbs(pairs, ray_length, swbf2, gentle, yaw, forward);
                assert!(up > 25.0, "{what}: {up} m up a side of {gentle} degrees");
                let up = climbs(pairs, ray_length, swbf2, steep, yaw, forward);
                assert!(up < 5.0, "{what}: {up} m up a side of {steep} degrees");
            }
        }
    }
}
