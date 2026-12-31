//! A hover hull on the ground: its physics before
//! the collision pass (`hoverPhysics`, `drive`, `hoverWithoutSprings`), its
//! springs' contacts during it (`hoverContacts`, `springContact`: the
//! search over the polygons near each spring, which the JavaScript ran
//! over the gather's triangles) and their forces after it (`hoverSprings`).
//! The JavaScript keeps its scratch at module level; each function here
//! keeps it on its own stack, the springs' compressions passed from the
//! contacts to the forces as the module's Float64Array carried them.

use super::hull::{Hull, HoverClass, Spring, DOWN, UP};
use super::VehicleWorld;
use crate::collision::spheres::closest_point_to_point;
use crate::collision::triangle_normal;
use crate::movement::soldier::contact_damage;
use three::{clamp, lerp, Quaternion, Vector3};
use v8math::{abs, hypot, max, min};

const GRAVITY: f64 = 9.8;
/// A spring meets ground within 60 degrees of world up and of the hull's up.
const SPRING_GROUND: f64 = 0.5;
/// Beyond its travel a contact also loses this share of the speed into it.
const SPRING_SKID: f64 = 0.1;
/// A face steeper than this (its normal's y) is a wall (the wall probes' rule).
const WALL: f64 = 0.65;
/// The look-ahead of a hull without springs, over this ground speed (m/s).
const LOOKAHEAD: f64 = 5.0;
/// The y added to its target up while it hovers.
const LEVEL_LIFT: f64 = 0.1;
/// The parser admits six AddSpringBody spheres at most.
pub const SPRINGS: usize = 6;

/// The hull's axes in its frame (`axes`): q, right, up, forward.
struct Axes {
    q: Quaternion,
    right: Vector3,
    up: Vector3,
    forward: Vector3,
}

fn axes(v: &Hull) -> Axes {
    let mut q = Quaternion::default();
    v.hull_quaternion(&mut q);
    let mut right = Vector3::new(1.0, 0.0, 0.0);
    right.apply_quaternion(&q);
    let mut up = Vector3::new(0.0, 1.0, 0.0);
    up.apply_quaternion(&q);
    let mut forward = Vector3::new(0.0, 0.0, 1.0);
    forward.apply_quaternion(&q);
    Axes { q, right, up, forward }
}

/// `drive`: the speed along forward toward the stick's, across toward the
/// strafe stick's, at the hull's rates times its grip.
#[allow(clippy::too_many_arguments)]
fn drive(v: &mut Hull, h: &HoverClass, forward: &Vector3, right: &Vector3, up_y: f64, fwd: f64, side: f64, brake: bool, dt: f64) {
    let throttle = max(abs(fwd), abs(side));
    let grip = max(up_y, 0.0) * v.support * dt;
    // A 2005 hover boosting forward runs toward its BoostSpeed at its BoostAcceleration.
    let boost = v.boost.filter(|_| v.boosting && fwd >= 0.0);
    let rate = match boost {
        Some(b) => b.acceleration.unwrap_or(0.0),
        None => lerp(v.deceleration, v.acceleration, throttle) * (if brake { 2.0 } else { 1.0 }),
    } * grip;
    let traction = h.traction * grip;
    let top = match boost {
        Some(b) => b.speed,
        None if fwd >= 0.0 => v.speed,
        None => v.reverse_speed,
    };
    let along = top * fwd - v.velocity.dot(forward);
    v.velocity.add_scaled_vector(forward, clamp(along, -rate, rate));
    // +x is the hull's left: strafing right moves it along -x.
    let across = -v.strafe_speed * side - v.velocity.dot(right);
    v.velocity.add_scaled_vector(right, clamp(across, -traction, traction));
}

/// Box3.getCenter.
fn box_center(min: &Vector3, max: &Vector3) -> Vector3 {
    if max.x < min.x || max.y < min.y || max.z < min.z {
        return Vector3::new(0.0, 0.0, 0.0);
    }
    let mut c = Vector3::default();
    c.add_vectors(min, max).multiply_scalar(0.5);
    c
}

/// `hoverWithoutSprings`: a hull without springs hovers on a lift spring
/// over what is under its collision centre.
#[allow(clippy::too_many_arguments)]
fn hover_without_springs<W: VehicleWorld>(v: &mut Hull, h: &HoverClass, a: &Axes, w: &mut W, dt: f64, fwd: f64, side: f64, brake: bool) {
    let mut normal = UP;
    let f;
    let target;
    if h.altitude > 0.0 {
        let mut center = box_center(&v.bounds_min, &v.bounds_max);
        center.apply_quaternion(&a.q).add(&v.position);
        let lift = center.y - v.position.y;
        let reach = v.bound_radius + 10.0 * h.altitude;
        let mut height = reach - lift;
        if let Some(below) = w.cast(&center, &DOWN, reach, Some(v.body)) {
            height = below.distance - lift;
            normal = below.normal;
        }
        if w.water_over(center.x, center.z) && center.y - w.water_level() < height + lift {
            height = min(height, center.y - w.water_level() - lift);
            normal = UP;
        }
        if hypot(v.velocity.x, v.velocity.z) > LOOKAHEAD {
            let mut ray = Vector3::new(v.velocity.x, v.velocity.y - reach, v.velocity.z);
            let length = ray.length();
            ray.divide_scalar(length);
            if let Some(ahead) = w.cast(&center, &ray, length, Some(v.body)) {
                height = min(height, -ray.multiply_scalar(ahead.distance).dot(&ahead.normal));
                if ahead.normal.y > 0.0 {
                    normal.lerp(&ahead.normal, (1.0 - ahead.distance / length) * ahead.normal.y).normalize();
                }
            }
        }
        f = clamp(1.0 - (height - h.altitude) / (9.0 * h.altitude), 0.0, 1.0);
        v.velocity.y -= lerp(1.0, h.gravity_scale, f) * GRAVITY * dt;
        let push = (h.altitude - height) * h.lift_spring + GRAVITY * f - v.velocity.dot(&normal) * h.lift_damp;
        if push > 0.0 {
            v.velocity.add_scaled_vector(&normal, push * dt);
        }
        let mut t = Vector3::new(normal.x * f, normal.y + LEVEL_LIFT, normal.z * f);
        t.normalize();
        target = t;
    } else {
        // Resting on its body alone: the last tick's support.
        f = v.support;
        v.velocity.y -= lerp(1.0, h.gravity_scale, f) * GRAVITY * dt;
        target = UP;
    }
    v.support = f;
    let damp = 1.0 - min(1.0, h.level_damp * dt);
    let level = min(1.0, h.level_spring * dt);
    v.tilt_rate = v.tilt_rate * damp - level * a.forward.dot(&target);
    v.roll_rate = v.roll_rate * damp - level * a.right.dot(&target);
    let mut ground_forward = a.forward;
    ground_forward.add_scaled_vector(&normal, -a.forward.dot(&normal)).normalize();
    let mut ground_right = Vector3::default();
    ground_right.cross_vectors(&normal, &ground_forward).normalize();
    drive(v, h, &ground_forward, &ground_right, a.up.y, fwd, side, brake, dt);
}

/// `hoverPhysics`: one tick before the collision pass. fwd, side: the
/// drive and strafe sticks (0 when nobody drives); brake: the brake key.
pub fn hover_physics<W: VehicleWorld>(v: &mut Hull, w: &mut W, dt: f64, fwd: f64, side: f64, brake: bool) {
    let h = v.hover_class.take().expect("a hover's class");
    let a = axes(v);
    let side = if !(v.strafe_speed >= 1e-4) { 0.0 } else { side };
    if !h.springs.is_empty() {
        // Off the ground gravity is GravityScale times 9.8, on it 9.8.
        v.velocity.y -= lerp(h.gravity_scale, 1.0, v.support) * GRAVITY * dt;
        // LevelSpring tips the nose and wings back toward level by the
        // square of how far they point up or down.
        let level = min(1.0, h.level_spring * dt);
        v.tilt_rate -= level * a.forward.y * abs(a.forward.y);
        v.roll_rate -= level * a.right.y * abs(a.right.y);
        drive(v, &h, &a.forward, &a.right, a.up.y, fwd, side, brake, dt);
    } else {
        hover_without_springs(v, &h, &a, w, dt, fwd, side, brake);
    }
    v.tilt += v.tilt_rate * dt;
    v.roll += v.roll_rate * dt;
    let velocity = v.velocity;
    v.position.add_scaled_vector(&velocity, dt);
    // A class with no altitude (the Hailfire) stands only on this tick's contacts.
    if h.altitude <= 0.0 {
        v.support = 0.0;
    }
    v.hover_class = Some(h);
}

/// `springContact`: ground within 60 degrees of world up and of the hull's
/// up presses the spring in, up to its travel; past it any contact holds
/// the hull off and stops it moving in. Returns the spring's compression and
/// the speed along `n` that it stopped (negative: inward; 0: none).
fn spring_contact(v: &mut Hull, spring: &Spring, compression: f64, up: &Vector3, n: &Vector3, depth: f64) -> (f64, f64) {
    let mut compression = compression;
    let mut stopped = 0.0;
    let along = n.dot(up);
    if along > SPRING_GROUND && n.y > SPRING_GROUND {
        compression = max(compression, min(along * depth, spring.length) / spring.length);
    }
    if depth > spring.length {
        v.position.add_scaled_vector(n, depth - spring.length);
        let into = v.velocity.dot(n);
        if into < 0.0 && v.alive {
            stopped = into;
            v.velocity.add_scaled_vector(n, -into);
            v.velocity.x -= SPRING_SKID * into * n.x;
            v.velocity.z -= SPRING_SKID * into * n.z;
        }
    }
    (compression, stopped)
}

/// A spring's centre in the world: its place in the hull's frame q.
fn spring_center(spring: &Spring, q: &Quaternion, position: &Vector3) -> Vector3 {
    let mut c = spring.at;
    c.apply_quaternion(q).add(position);
    c
}

fn corners(t: &[Vector3; 3]) -> ([f64; 3], [f64; 3], [f64; 3]) {
    ([t[0].x, t[0].y, t[0].z], [t[1].x, t[1].y, t[1].z], [t[2].x, t[2].y, t[2].z])
}

/// `hoverContacts`: each spring against the terrain, then against the
/// polygons near it (the nearest it overlaps first, each once, three at
/// most; other hulls meet the wall spheres instead).
/// Returns the springs' compressions (the module's `s.compression`) and the
/// damage of the contacts past a spring's travel.
pub fn hover_contacts<W: VehicleWorld>(v: &mut Hull, w: &mut W) -> ([f64; SPRINGS], f64) {
    let h = v.hover_class.take().expect("a hover's class");
    let mut compressions = [0.0; SPRINGS];
    let mut damage = 0.0;
    let mut scratch = std::mem::take(&mut v.spring_polygons);
    // The module's scratch normal: set before every read below.
    let mut normal = Vector3::default();
    for (i, spring) in h.springs.iter().enumerate() {
        let r = spring.radius;
        let mut q = Quaternion::default();
        v.hull_quaternion(&mut q);
        let mut up = Vector3::new(0.0, 1.0, 0.0);
        up.apply_quaternion(&q);
        let mut forward = Vector3::new(0.0, 0.0, 1.0);
        forward.apply_quaternion(&q);
        let mut compression = 0.0;
        let mut stopped;
        let mut center = spring_center(spring, &q, &v.position);
        if let Some(ground) = w.ground(center.x, center.z, center.y + r) {
            let drop = ground.height - (center.y - r);
            if drop > 0.0 && drop <= 2.0 * r {
                normal = ground.normal;
                (compression, stopped) = spring_contact(v, spring, compression, &up, &normal, drop * normal.y);
                damage += h.contact_damage(stopped, &normal, &up, &forward);
                center = spring_center(spring, &q, &v.position);
            }
        }
        // The polygons near it, searched again from where each contact
        // leaves it (the gather's list holds until its next call).
        let polygons = w.spring_polygons(v.index, i, &center, r, &mut scratch);
        let mut used: [usize; 3] = [usize::MAX; 3];
        let mut used_count = 0;
        for _pass in 0..3 {
            let mut best = r;
            let mut polygon: Option<usize> = None;
            let mut nearest = Vector3::default();
            for k in 0..polygons.len() {
                // Other vehicle hulls are not ground to hover over; a
                // world-animated prop (a gate, a platform, a bridge) is.
                if (polygons.moving(k) && !polygons.prop(k)) || used[..used_count].contains(&k) {
                    continue;
                }
                for triangle in 0..polygons.triangles(k) {
                    let (a, b, c) = corners(&polygons.triangle(k, triangle));
                    let ray = closest_point_to_point(a, b, c, [center.x, center.y, center.z]);
                    let ray = Vector3::new(ray[0], ray[1], ray[2]);
                    let d = ray.distance_to(&center);
                    if d >= best {
                        continue;
                    }
                    best = d;
                    polygon = Some(k);
                    nearest = ray;
                    if d < 1e-6 {
                        let n = triangle_normal(a, b, c);
                        normal = Vector3::new(n[0], n[1], n[2]);
                        let mut to = Vector3::default();
                        to.sub_vectors(&v.position, &nearest);
                        if normal.dot(&to) < 0.0 {
                            normal.negate();
                        }
                    }
                }
            }
            let Some(k) = polygon else { break };
            used[used_count] = k;
            used_count += 1;
            if best >= 1e-6 {
                normal.sub_vectors(&center, &nearest).divide_scalar(best);
            }
            (compression, stopped) = spring_contact(v, spring, compression, &up, &normal, r - best);
            damage += h.contact_damage(stopped, &normal, &up, &forward);
            center = spring_center(spring, &q, &v.position);
        }
        compressions[i] = compression;
    }
    v.spring_polygons = scratch;
    v.hover_class = Some(h);
    (compressions, damage)
}

impl HoverClass {
    /// What a contact with normal `n` costs a hull that meets it at `into`
    /// (negative: inward): the class's CollisionThreshold and CollisionScale.
    /// Where the limit is under zero (a speeder bike nosing under a leaning
    /// trunk) leaning on it hurts too, once a tick: half of that in each half tick.
    fn contact_damage(&self, into: f64, n: &Vector3, up: &Vector3, forward: &Vector3) -> f64 {
        let at = |into| contact_damage(&self.collision_threshold, &self.collision_scale, into, up.dot(n), forward.dot(n));
        at(into) - 0.5 * at(max(into, -1e-9))
    }
}

/// How far past the plane that stopped the hull a spring's hard core is
/// followed, in times the gap between them: enough for a wall met at 20 degrees.
const CORE_REACH: f64 = 3.0;

/// What the walls that just stopped the hull cost it. Only a hover's springs
/// meet buildings, props and terrain in the original games, and one hurts when
/// it is pressed past its travel, which is its sphere less that travel: its
/// hard core. Here the wall probes stop the hull a little sooner, so each core
/// goes on from where the hull was (`at`, its frame `q`) the way it was going
/// (`incoming`). The first wall one meets hurts by the speed the hull lost.
/// Another vehicle there takes no part.
pub fn wall_damage<W: VehicleWorld>(v: &mut Hull, w: &mut W, at: &Vector3, incoming: &Vector3, q: &Quaternion) -> f64 {
    let mut lost = v.velocity;
    lost.sub(incoming);
    let speed = lost.length();
    if speed == 0.0 || !w.damage_allowed() {
        return 0.0;
    }
    let h = v.hover_class.take().expect("a hover's class");
    let mut up = UP;
    up.apply_quaternion(q);
    let mut forward = Vector3::new(0.0, 0.0, 1.0);
    forward.apply_quaternion(q);
    let mut wall = lost;
    wall.divide_scalar(speed);
    let mut damage = 0.0;
    if h.contact_damage(-speed, &wall, &up, &forward) > 0.0 {
        let mut back = *q;
        back.conjugate();
        let mut inward = wall;
        inward.negate().apply_quaternion(&back);
        let front = v.probes.iter().fold(f64::NEG_INFINITY, |m, p| max(m, p.dot(&inward))) + v.probe_radius;
        let mut way = *incoming;
        way.normalize();
        let mut scratch = std::mem::take(&mut v.spring_polygons);
        let mut first = f64::INFINITY;
        for (i, spring) in h.springs.iter().enumerate() {
            let core = spring.radius - spring.length;
            let far = CORE_REACH * max(front - spring.at.dot(&inward) - core, 0.0);
            let start = spring_center(spring, q, at);
            let mut along = 0.0;
            // Each step ends short of the nearest wall.
            for _ in 0..16 {
                let mut center = start;
                center.add_scaled_vector(&way, along);
                let near = nearest_wall(v.index, w, i, &center, spring.radius, &mut scratch);
                let distance = near.map_or(spring.radius, |n| n.0);
                if distance <= core + 0.01 {
                    if let Some((_, n, hull)) = near.filter(|_| along < first) {
                        first = along;
                        damage = if hull { 0.0 } else { h.contact_damage(-lost.dot(&n), &n, &up, &forward) };
                    }
                    break;
                }
                along += distance - core;
                if along > far {
                    break;
                }
            }
        }
        v.spring_polygons = scratch;
    }
    v.hover_class = Some(h);
    damage
}

/// The nearest wall within `r` of a spring's centre: its distance, its normal
/// there and whether it is another vehicle's. Floors, which the wall probes
/// leave to the springs, are no walls.
fn nearest_wall<W: VehicleWorld>(hull: usize, w: &mut W, spring: usize, center: &Vector3, r: f64, scratch: &mut Vec<super::Polygon>) -> Option<(f64, Vector3, bool)> {
    let mut best = r;
    let mut found = None;
    if let Some(ground) = w.ground(center.x, center.z, center.y + r).filter(|g| g.normal.y <= WALL) {
        let distance = max((center.y - ground.height) * ground.normal.y, 0.0);
        if distance < best {
            best = distance;
            found = Some((distance, ground.normal, false));
        }
    }
    let polygons = w.spring_polygons(hull, spring, center, r, scratch);
    for k in 0..polygons.len() {
        for triangle in 0..polygons.triangles(k) {
            let (a, b, c) = corners(&polygons.triangle(k, triangle));
            let face = triangle_normal(a, b, c);
            if abs(face[1]) > WALL {
                continue;
            }
            let p = closest_point_to_point(a, b, c, [center.x, center.y, center.z]);
            let mut n = Vector3::new(center.x - p[0], center.y - p[1], center.z - p[2]);
            let distance = n.length();
            if distance < best {
                best = distance;
                if distance < 1e-6 { n = Vector3::new(face[0], face[1], face[2]) } else { n.divide_scalar(distance); }
                found = Some((distance, n, polygons.moving(k) && !polygons.prop(k)));
            }
        }
    }
    found
}

/// `hoverSprings`: each pressed spring lifts the hull and turns it about
/// its pitch and roll axes, and puts it on the ground; then the ground
/// factor loses a second's worth. Water presses a spring too, and one sunk
/// past its travel slows a hull that is still sinking. Each spring lifts before
/// the next meets the water, so one that stops the sinking spares the rest.
pub fn hover_springs<W: VehicleWorld>(v: &mut Hull, w: &mut W, dt: f64, compressions: &[f64; SPRINGS]) {
    let h = v.hover_class.take().expect("a hover's class");
    let mut q = Quaternion::default();
    v.hull_quaternion(&mut q);
    let mut up = Vector3::new(0.0, 1.0, 0.0);
    up.apply_quaternion(&q);
    for (i, spring) in h.springs.iter().enumerate() {
        let mut compression = compressions[i];
        let center = spring_center(spring, &q, &v.position);
        if h.floats && w.water_over(center.x, center.z) {
            let wet = (w.water_level() - (center.y - spring.radius)) / spring.length;
            compression = max(compression, min(wet, 1.0));
            if wet > 1.0 && v.velocity.y < 0.0 {
                v.velocity.y *= 0.5;
                v.velocity.x *= 0.9;
                v.velocity.z *= 0.9;
                v.tilt_rate *= 0.9;
                v.roll_rate *= 0.9;
                v.yaw_rate *= 0.9;
            }
        }
        if !(compression > 0.0) {
            continue;
        }
        let k = &spring.factors;
        let slack = 1.0 - compression;
        v.support = 1.0;
        let lift = k[0] * compression * h.velocity_spring - k[1] * slack * h.velocity_damp * min(v.velocity.dot(&up), 0.0);
        v.velocity.add_scaled_vector(&up, lift * dt);
        // The original game's pitch axis points the nose down; tilt is nose up.
        v.tilt_rate += (-k[2] * compression * h.omega_x_spring - k[3] * slack * h.omega_x_damp * v.tilt_rate) * dt;
        v.roll_rate += (k[4] * compression * h.omega_z_spring - k[5] * slack * h.omega_z_damp * v.roll_rate) * dt;
    }
    v.support = max(0.0, v.support - dt);
    v.hover_class = Some(h);
}

/// restHeight: how high over the floor a hover rests
/// (a new hull is set down there): without springs, SetAltitude less what
/// its lift spring gives under its gravity; with them, the height their
/// lift carries its weight at (its springs' travel bisected 40 times).
pub fn rest_height(h: &HoverClass) -> f64 {
    if h.springs.is_empty() {
        return max(0.0, h.altitude - GRAVITY * (h.gravity_scale - 1.0) / max(h.lift_spring, 1e-6));
    }
    let lift = |height: f64| h.springs.iter().fold(0.0, |sum, s| sum + s.factors[0] * h.velocity_spring * clamp((s.radius - s.at.y - height) / s.length, 0.0, 1.0));
    let mut low = h.springs.iter().fold(f64::INFINITY, |m, s| min(m, s.radius - s.at.y - s.length));
    let mut high = h.springs.iter().fold(f64::NEG_INFINITY, |m, s| max(m, s.radius - s.at.y));
    if lift(low) < GRAVITY {
        return low;
    }
    for _ in 0..40 {
        let mid = (low + high) / 2.0;
        if lift(mid) > GRAVITY {
            low = mid;
        } else {
            high = mid;
        }
    }
    (low + high) / 2.0
}

#[cfg(test)]
mod boost_tests {
    use crate::vehicles::{BodyId, Ground, Hit, SpringPolygons, VehicleWorld};
    use three::{Matrix4, Quaternion};
    use super::{drive, Hull, HoverClass};
    use crate::vehicles::hull::Boost;
    use three::Vector3;

    #[test]
    fn a_boosting_hover_runs_toward_its_boost_speed_at_its_boost_acceleration() {
        let forward = Vector3::new(0.0, 0.0, 1.0);
        let right = Vector3::new(1.0, 0.0, 0.0);
        let class = HoverClass { traction: 10.0, ..HoverClass::default() };
        let boost = Boost { speed: 20.0, acceleration: Some(100.0), bar: 50.0, threshold: 20.0, drain: 20.0, restore: 7.5 };
        let mut hull = Hull { speed: 9.0, reverse_speed: 7.0, acceleration: 7.0, deceleration: 5.5, support: 1.0, boost: Some(boost), ..Hull::default() };
        drive(&mut hull, &class, &forward, &right, 1.0, 1.0, 0.0, false, 0.1);
        assert!((hull.velocity.z - 0.7).abs() < 1e-12, "cruise: Acceleration 7 for 0.1 s");
        hull.velocity = Vector3::new(0.0, 0.0, 0.0);
        hull.boosting = true;
        drive(&mut hull, &class, &forward, &right, 1.0, 1.0, 0.0, false, 0.1);
        assert!((hull.velocity.z - 10.0).abs() < 1e-12, "boost: BoostAcceleration 100 for 0.1 s");
        for _ in 0..10 {
            drive(&mut hull, &class, &forward, &right, 1.0, 1.0, 0.0, false, 0.1);
        }
        assert!((hull.velocity.z - 20.0).abs() < 1e-12, "boost: held at BoostSpeed");
        // Reversing never boosts.
        drive(&mut hull, &class, &forward, &right, 1.0, -1.0, 0.0, false, 0.1);
        assert!((hull.velocity.z - (20.0 - 0.7)).abs() < 1e-9);
    }

    #[test]
    fn moving_world_props_carry_hovers_and_push_walkers_unlike_vehicle_hulls() {
        use super::{hover_contacts, hover_physics, hover_springs};
        use crate::collision::{
            spheres::{push_walls_masked, Gathered, Polygon, Probes, Pushed, Tri},
            Body, CollisionOwner,
        };
        use crate::vehicles::{
            hull::{Spring, DOWN},
            native::Collision as VehicleCollision,
        };
        use bfe_content::bvh::{build as build_bvh, Positions};
        use bfe_content::install::CollisionKernel;

        // 1. Hover with springs (and wheeled hover): hovers over a moving prop
        //    (prop = true), but skips a moving vehicle hull (prop = false).
        struct DeckWorld {
            polys: Vec<Polygon>,
        }
        impl VehicleWorld for DeckWorld {
            fn cast(&mut self, _: &Vector3, _: &Vector3, _: f64, _: Option<BodyId>) -> Option<Hit> { None }
            fn push_walls(&mut self, _: usize, _: &[Vector3], _: f64, _: &Quaternion, _: Option<&Quaternion>, _: &Vector3, _: &mut Vector3, _: &mut Vector3, _: bool) -> bool { false }
            fn ground(&mut self, _: f64, _: f64, _: f64) -> Option<Ground> { None }
            fn spring_polygons<'a>(&'a mut self, _: usize, _: usize, _: &Vector3, _: f64, _: &'a mut Vec<crate::vehicles::Polygon>) -> SpringPolygons<'a> {
                SpringPolygons::Native(&self.polys)
            }
            fn move_body(&mut self, _: BodyId, _: &Matrix4) {}
            fn enable_body(&mut self, _: BodyId, _: bool) {}
            fn body_enabled(&mut self, _: BodyId) -> bool { true }
            fn water_over(&mut self, _: f64, _: f64) -> bool { false }
            fn water_level(&mut self) -> f64 { 0.0 }
            fn has_water(&mut self) -> bool { false }
            fn in_death_region(&mut self, _: &Vector3) -> bool { false }
            fn damaged(&mut self, _: usize, _: f64, _: &crate::gen::OrdnanceOwner) {}
            fn destroyed_crew(&mut self, _: usize) {}
            fn destroyed(&mut self, _: usize) {}
            fn explosion(&mut self, _: usize, _: bool, _: &Vector3) {}
            fn effect(&mut self, _: &str, _: &Vector3) {}
            fn raycast_units(&mut self, _: &Vector3, _: &Vector3, _: f64) -> Option<f64> { None }
            fn clock(&mut self) -> f64 { 0.0 }
            fn tow_released(&mut self, _: usize, _: &str) {}
        }
        let make_deck = |y: f64, prop: bool| vec![Polygon {
            id: 1.0,
            moving: true,
            prop,
            closed_prop: false,
            done: false,
            tris: vec![
                Tri { a: [-10.0, y, -10.0], b: [-10.0, y, 10.0], c: [10.0, y, 10.0], set: u32::MAX, index: 0 },
                Tri { a: [-10.0, y, -10.0], b: [10.0, y, 10.0], c: [10.0, y, -10.0], set: u32::MAX, index: 1 },
            ],
        }];
        let make_hover = |wheeled: bool| Hull {
            alive: true,
            wheeled,
            position: Vector3::new(0.0, 1.0, 0.0),
            hover_class: Some(HoverClass {
                altitude: if wheeled { 0.0 } else { 1.0 },
                gravity_scale: 1.0,
                velocity_spring: 40.0,
                velocity_damp: 8.0,
                springs: vec![Spring {
                    at: Vector3::new(0.0, 0.0, 0.0),
                    radius: 1.2,
                    length: 1.0,
                    factors: [1.0, 1.0, 0.0, 0.0, 0.0, 0.0],
                }],
                ..HoverClass::default()
            }),
            ..Hull::default()
        };
        for wheeled in [false, true] {
            let mut on_prop = make_hover(wheeled);
            let mut on_hull = make_hover(wheeled);
            let mut prop_w = DeckWorld { polys: make_deck(0.0, true) };
            let mut hull_w = DeckWorld { polys: make_deck(0.0, false) };
            for step in 0..60 {
                let y = f64::from(step) * 0.05;
                prop_w.polys = make_deck(y, true);
                hull_w.polys = make_deck(y, false);
                hover_physics(&mut on_prop, &mut prop_w, 1.0 / 60.0, 0.0, 0.0, false);
                let (c, _) = hover_contacts(&mut on_prop, &mut prop_w);
                hover_springs(&mut on_prop, &mut prop_w, 1.0 / 60.0, &c);
                hover_physics(&mut on_hull, &mut hull_w, 1.0 / 60.0, 0.0, 0.0, false);
                let (c2, _) = hover_contacts(&mut on_hull, &mut hull_w);
                hover_springs(&mut on_hull, &mut hull_w, 1.0 / 60.0, &c2);
            }
            assert!(on_prop.position.y > 2.8, "wheeled={wheeled} carried up by moving prop: y={}", on_prop.position.y);
            assert!(on_hull.position.y < 0.0, "wheeled={wheeled} still skips moving vehicle hull: y={}", on_hull.position.y);
        }

        // 2. Springless hover / walker raycast (`cast_masked_in`) hits a moving
        //    world prop even when not registered as a vehicle hull in ref_of,
        //    and walker `push_walls_masked` (p.own = Some) pushes a standing
        //    walker out of a moving prop wall (unlike another vehicle hull).
        let mut coll = CollisionOwner::new();
        let empty_pos = coll.positions(&[]);
        let empty_bvh = build_bvh(Positions::F32(&[]), &[]);
        let empty_tree = coll.tree(empty_pos, &[], &empty_bvh);
        let world_id = coll.world_new(empty_tree, -1, -1) as usize;
        let empty_set = coll.set_new(empty_tree, 0, 0.0);
        coll.world_statics(world_id as u32, empty_set);
        // Vertical wall at z = 0 (width x=[-5,5], y=[0,4]) plus top deck at y = 2.
        let wall_pos: Vec<f32> = vec![
            -5.0, 0.0, 0.0,  5.0, 0.0, 0.0,  5.0, 4.0, 0.0, -5.0, 4.0, 0.0,
            -5.0, 2.0, -5.0, -5.0, 2.0, 5.0,  5.0, 2.0, 5.0,  5.0, 2.0, -5.0,
        ];
        let wall_idx: Vec<u32> = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        let pos_id = coll.positions(&wall_pos);
        let bvh = build_bvh(Positions::F32(&wall_pos), &wall_idx);
        let tree = coll.tree(pos_id, &wall_idx, &bvh);
        coll.tree_polygon_ids(tree, 4).copy_from_slice(&[0, 0, 1, 1]);
        let id_mat = Matrix4::default().elements;
        let body_slot = coll.state.bodies.len();
        coll.state.bodies.push(Body {
            tree: tree as usize,
            moving: true,
            prop: true,
            prop_closed: false,
            offset: 16777216.0,
            bounds: [-5.0, 0.0, -5.0, 5.0, 4.0, 5.0],
            matrix: id_mat,
            inverse: id_mat,
        });
        coll.state.worlds[world_id].order.push(body_slot as u32);
        coll.state.worlds[world_id].version += 1;
        let flags = [1u8];
        // Ray cast downward from y=4 onto the prop deck at y=2: hits even without ref_of!
        let mut vc = VehicleCollision::new(world_id, None);
        let hit = vc.cast_masked_in(&mut coll.state, &flags, &Vector3::new(0.0, 4.0, 2.0), &DOWN, 10.0, None, bfe_content::collision::mask::VEHICLE);
        let hit = hit.expect("prop hit must not fall back to None").expect("ray hits prop deck");
        assert!((hit.point.y - 2.0).abs() < 1e-6 && hit.body.is_none(), "prop deck hit: {hit:?}");
        // Standing walker wall probe at z=0.4 (radius 1.0) against wall at z=0:
        // pushed out when body.prop = true; stays at 0.4 when body.prop = false (another hull).
        let probes = Probes {
            points: &[[0.0, 1.0, 0.0]],
            radius: 1.0,
            q: [0.0, 0.0, 0.0, 1.0],
            own: Some([0.0, 0.0, 0.0, 1.0]),
            previous: [0.0, 0.0, 0.4],
            terrain: false,
        };
        let mut gathered = Gathered::new();
        let mut near = Vec::new();
        let mut pushed_prop = Pushed { position: [0.0, 0.0, 0.4], velocity: [0.0; 3], undo_turn: false };
        let mut no_cache = [None];
        push_walls_masked(&mut coll.state, world_id, &probes, &mut no_cache[..], None, &flags, bfe_content::collision::mask::VEHICLE, &mut pushed_prop, &mut gathered, &mut near);
        assert!(pushed_prop.position[2] >= 1.0, "standing walker pushed out of moving prop wall: {:?}", pushed_prop.position);

        coll.state.bodies[body_slot].prop = false;
        let mut pushed_hull = Pushed { position: [0.0, 0.0, 0.4], velocity: [0.0; 3], undo_turn: false };
        let mut no_cache = [None];
        push_walls_masked(&mut coll.state, world_id, &probes, &mut no_cache[..], None, &flags, bfe_content::collision::mask::VEHICLE, &mut pushed_hull, &mut gathered, &mut near);
        assert!((pushed_hull.position[2] - 0.4).abs() < 1e-9, "standing walker still yields 0 to another hull: {:?}", pushed_hull.position);
    }

    /// Invented ground: polygons, a flat floor, a sheet of water.
    #[derive(Default)]
    struct Place { polys: Vec<crate::collision::spheres::Polygon>, floor: Option<f64>, water: Option<f64> }
    impl VehicleWorld for Place {
        fn cast(&mut self, _: &Vector3, _: &Vector3, _: f64, _: Option<BodyId>) -> Option<Hit> { None }
        fn push_walls(&mut self, _: usize, _: &[Vector3], _: f64, _: &Quaternion, _: Option<&Quaternion>, _: &Vector3, _: &mut Vector3, _: &mut Vector3, _: bool) -> bool { false }
        fn ground(&mut self, _: f64, _: f64, _: f64) -> Option<Ground> { self.floor.map(|height| Ground { height, normal: super::UP }) }
        fn spring_polygons<'a>(&'a mut self, _: usize, _: usize, _: &Vector3, _: f64, _: &'a mut Vec<crate::vehicles::Polygon>) -> SpringPolygons<'a> { SpringPolygons::Native(&self.polys) }
        fn move_body(&mut self, _: BodyId, _: &Matrix4) {}
        fn enable_body(&mut self, _: BodyId, _: bool) {}
        fn body_enabled(&mut self, _: BodyId) -> bool { true }
        fn water_over(&mut self, _: f64, _: f64) -> bool { self.water.is_some() }
        fn water_level(&mut self) -> f64 { self.water.unwrap_or(0.0) }
        fn has_water(&mut self) -> bool { self.water.is_some() }
        fn in_death_region(&mut self, _: &Vector3) -> bool { false }
        fn damaged(&mut self, _: usize, _: f64, _: &crate::gen::OrdnanceOwner) {}
        fn destroyed_crew(&mut self, _: usize) {}
        fn destroyed(&mut self, _: usize) {}
        fn explosion(&mut self, _: usize, _: bool, _: &Vector3) {}
        fn effect(&mut self, _: &str, _: &Vector3) {}
        fn raycast_units(&mut self, _: &Vector3, _: &Vector3, _: f64) -> Option<f64> { None }
        fn clock(&mut self) -> f64 { 0.0 }
        fn tow_released(&mut self, _: usize, _: &str) {}
    }

    #[test]
    fn a_hover_that_names_no_roll_damping_still_stops_rocking() {
        let class = crate::vehicles::class::HullClass::new(&bfe_content::json::parse(r#"{"base":"hover","settings":{
            "GravityScale":"4","Traction":"20","LevelSpring":"2","LevelDamp":"1",
            "VelocitySpring":"5","VelocityDamp":"2.5","OmegaXSpring":"3","OmegaXDamp":"3","OmegaZSpring":"5"
        },"springs":[
            {"at":[0,0.85,3],"radius":1.75,"length":1,"factors":[1,1,-1,1,0,1]},
            {"at":[-1.3,0.85,2],"radius":1.75,"length":1,"factors":[1,1,-1,1,-1,1]},
            {"at":[1.3,0.85,2],"radius":1.75,"length":1,"factors":[1,1,-1,1,1,1]},
            {"at":[-0.75,0.85,-1],"radius":1.75,"length":1,"factors":[1,1,1,1,-1,1]},
            {"at":[0.75,0.85,-1],"radius":1.75,"length":1,"factors":[1,1,1,1,1,1]},
            {"at":[0,0.85,-1.25],"radius":1.75,"length":1,"factors":[1,1,2,1,0,1]}
        ]}"#).unwrap(), 1.0).hover;
        // Set down a little rolled on flat ground: how far it still rolls after three and before six seconds.
        let mut v = Hull { alive: true, roll: 0.06, hover_class: Some(class), ..Hull::default() };
        let mut flat = Place { floor: Some(0.0), ..Place::default() };
        let mut late = 0.0_f64;
        for tick in 0..360 {
            super::hover_physics(&mut v, &mut flat, 1.0 / 60.0, 0.0, 0.0, false);
            let (pressed, _) = super::hover_contacts(&mut v, &mut flat);
            super::hover_springs(&mut v, &mut flat, 1.0 / 60.0, &pressed);
            if tick >= 180 && v.roll.abs() > late { late = v.roll.abs(); }
        }
        assert!(late < 0.006, "still rolls {:.2} degrees after three seconds", late.to_degrees());
    }

    #[test]
    fn a_spring_that_stops_the_sinking_spares_the_rest_the_waters_drag() {
        let sunk = |floats: &str, sinking: f64| {
            let class = crate::vehicles::class::HullClass::new(&bfe_content::json::parse(&format!(r#"{{"base":"hover","settings":{{"FloatsOnWater":"{floats}","VelocitySpring":"15","VelocityDamp":"0"}},"springs":[
                {{"at":[-1,1,1],"radius":1,"length":0.5,"factors":[1,1,0,0,0,0]}},
                {{"at":[1,1,1],"radius":1,"length":0.5,"factors":[1,1,0,0,0,0]}},
                {{"at":[0,1,-1],"radius":1,"length":0.5,"factors":[1,1,0,0,0,0]}}
            ]}}"#)).unwrap(), 1.0).hover;
            let mut v = Hull { alive: true, velocity: Vector3::new(0.0, -sinking, 12.0), hover_class: Some(class), ..Hull::default() };
            super::hover_springs(&mut v, &mut Place { water: Some(1.0), ..Place::default() }, 1.0 / 60.0, &[0.0; super::SPRINGS]);
            v.velocity
        };
        // The first spring lifts it: one drag. Falling fast, every spring drags.
        let gentle = sunk("1", 0.02);
        assert!(gentle.y > 0.0 && (gentle.z - 12.0 * 0.9).abs() < 1e-9, "{gentle:?}");
        assert!((sunk("1", 40.0).z - 12.0 * 0.9 * 0.9 * 0.9).abs() < 1e-9);
        // A class that does not float takes no notice of the water.
        assert_eq!(sunk("0", 0.02), Vector3::new(0.0, -0.02, 12.0));
    }

    #[test]
    fn a_hover_is_hurt_where_its_springs_would_bottom_out() {
        use super::{hover_contacts, wall_damage};
        use crate::collision::spheres::{Polygon, Tri};
        use crate::vehicles::{class::HullClass, hull::Spring};

        let class = |json: &str| HullClass::new(&bfe_content::json::parse(json).unwrap(), 1.0).hover;
        // Nothing set, one number (the first of three) and all three.
        let plain = class(r#"{"base":"hover","settings":{}}"#);
        assert_eq!((plain.collision_threshold, plain.collision_scale), ([7.5, 2.5, 0.0], [1.0, 0.0, 0.0]));
        let tank = class(r#"{"base":"hover","settings":{"CollisionThreshold":"5","CollisionScale":"1.5"}}"#);
        assert_eq!((tank.collision_threshold, tank.collision_scale), ([5.0, 2.5, 0.0], [1.5, 0.0, 0.0]));
        let bike = class(r#"{"base":"hover","settings":{"CollisionThreshold":"4 20 0","CollisionScale":"0 -0.0001 -0.1"}}"#);

        // A hull whose probe reaches 0.54 m further than its nose spring does pressed in, stopped by what stands at z = 0.
        let hull = |class: &HoverClass, speed: f64| Hull {
            alive: true,
            position: Vector3::new(0.0, 0.0, -2.5),
            probes: vec![Vector3::new(0.0, 1.2, 1.54)],
            probe_radius: 1.2,
            velocity: Vector3::new(0.0, 0.0, speed),
            hover_class: Some(HoverClass { springs: vec![Spring { at: Vector3::new(0.0, 0.7, 1.5), radius: 1.4, length: 0.7, factors: [1.0; 6] }], ..class.clone() }),
            ..Hull::default()
        };
        // It is `x` wide from `x` on, `top` high.
        let wall = |x: f64, top: f64, moving: bool| Place { polys: vec![Polygon {
            id: 1.0, moving, prop: false, closed_prop: false, done: false,
            tris: vec![
                Tri { a: [x, -1.0, 0.0], b: [x, top, 0.0], c: [9.0, top, 0.0], set: u32::MAX, index: 0 },
                Tri { a: [x, -1.0, 0.0], b: [9.0, top, 0.0], c: [9.0, -1.0, 0.0], set: u32::MAX, index: 1 },
            ],
        }], ..Place::default() };
        let hit = |class: &HoverClass, speed: f64, turned: f64, w: &mut Place| {
            let mut v = hull(class, speed);
            let mut q = Quaternion::default();
            q.set_from_axis_angle(&super::UP, turned);
            let (at, incoming) = (v.position, v.velocity);
            v.velocity.z = 0.0;
            wall_damage(&mut v, w, &at, &incoming, &q)
        };
        let close = |got: f64, want: f64| assert!((got - want).abs() < 1e-9, "{got}, not {want}");
        close(hit(&bike, 28.0, 0.0, &mut wall(-9.0, 9.0, false)), 57.6);
        close(hit(&bike, 40.0, 0.0, &mut wall(-9.0, 9.0, false)), 129.6);
        close(hit(&tank, 10.0, 0.0, &mut wall(-9.0, 9.0, false)), 37.5);
        for (what, damage) in [
            ("a bump under the threshold", hit(&bike, 3.9, 0.0, &mut wall(-9.0, 9.0, false))),
            ("tail first", hit(&bike, 28.0, std::f64::consts::PI, &mut wall(-9.0, 9.0, false))),
            ("a kerb under the spring's core", hit(&bike, 28.0, 0.0, &mut wall(-9.0, -0.1, false))),
            ("a corner beside the spring's core", hit(&bike, 28.0, 0.0, &mut wall(0.8, 9.0, false))),
            ("another vehicle", hit(&bike, 28.0, 0.0, &mut wall(-9.0, 9.0, true))),
        ] {
            assert_eq!(damage, 0.0, "{what}");
        }

        // Leaning on a trunk that leans over it: two half ticks cost one contact at rest.
        let over = Vector3::new(0.0, -0.4, -0.9);
        let ahead = Vector3::new(0.0, 0.0, 1.0);
        close(2.0 * bike.contact_damage(-1e-9, &over, &super::UP, &ahead), 0.09004 * 16.0);
        assert_eq!(bike.contact_damage(0.0, &over, &super::UP, &ahead), 0.0);

        // Onto flat ground: within the spring's travel, past it, and a class whose scale spares it there.
        for (class, y, want) in [(&tank, 0.3, 0.0), (&tank, -0.2, 1.5 * 4.5 * 4.5), (&bike, -0.2, 0.0)] {
            let mut v = hull(class, 0.0);
            v.position.y = y;
            v.velocity.y = -12.0;
            close(hover_contacts(&mut v, &mut Place { floor: Some(0.0), ..Place::default() }).1, want);
        }
    }
}
