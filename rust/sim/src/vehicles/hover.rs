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
use three::{clamp, lerp, Quaternion, Vector3};
use v8math::{abs, hypot, max, min};

const GRAVITY: f64 = 9.8;
/// A spring meets ground within 60 degrees of world up and of the hull's up.
const SPRING_GROUND: f64 = 0.5;
/// Beyond its travel a contact also loses this share of the speed into it.
const SPRING_SKID: f64 = 0.1;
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
/// the hull off, stops it moving in, and scores collision damage from the
/// pre-stop inward speed. Returns the spring's compression.
#[allow(clippy::too_many_arguments)]
fn spring_contact(
    v: &mut Hull,
    h: &HoverClass,
    spring: &Spring,
    compression: f64,
    up: &Vector3,
    forward: &Vector3,
    n: &Vector3,
    depth: f64,
    damage: &mut f64,
) -> f64 {
    let mut compression = compression;
    let along = n.dot(up);
    if along > SPRING_GROUND && n.y > SPRING_GROUND {
        compression = max(compression, min(along * depth, spring.length) / spring.length);
    }
    if depth > spring.length {
        v.position.add_scaled_vector(n, depth - spring.length);
        let into = v.velocity.dot(n);
        if into < 0.0 && v.alive {
            *damage += crate::movement::soldier::contact_damage(
                &h.collision_threshold,
                &h.collision_scale,
                into,
                along,
                forward.dot(n),
            );
            v.velocity.add_scaled_vector(n, -into);
            v.velocity.x -= SPRING_SKID * into * n.x;
            v.velocity.z -= SPRING_SKID * into * n.z;
        }
    }
    compression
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
/// most; other hulls meet the wall spheres instead), then the water.
/// Returns the springs' compressions (the module's `s.compression`) and
/// any collision damage from bottomed-out springs.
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
        let mut center = spring_center(spring, &q, &v.position);
        if let Some(ground) = w.ground(center.x, center.z, center.y + r) {
            let drop = ground.height - (center.y - r);
            if drop > 0.0 && drop <= 2.0 * r {
                normal = ground.normal;
                compression = spring_contact(v, &h, spring, compression, &up, &forward, &normal, drop * normal.y, &mut damage);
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
            compression = spring_contact(v, &h, spring, compression, &up, &forward, &normal, r - best, &mut damage);
            center = spring_center(spring, &q, &v.position);
        }
        if w.water_over(center.x, center.z) {
            let wet = (w.water_level() - (center.y - r)) / spring.length;
            if wet > 0.0 {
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
        }
        compressions[i] = compression;
    }
    v.spring_polygons = scratch;
    v.hover_class = Some(h);
    (compressions, damage)
}

/// `hoverSprings`: each pressed spring lifts the hull and turns it about
/// its pitch and roll axes, and puts it on the ground; then the ground
/// factor loses a second's worth.
pub fn hover_springs(v: &mut Hull, dt: f64, compressions: &[f64; SPRINGS]) {
    let h = v.hover_class.take().expect("a hover's class");
    let mut q = Quaternion::default();
    v.hull_quaternion(&mut q);
    let mut up = Vector3::new(0.0, 1.0, 0.0);
    up.apply_quaternion(&q);
    for (i, spring) in h.springs.iter().enumerate() {
        let compression = compressions[i];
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
            BodyId, Ground, Hit, SpringPolygons, VehicleWorld,
        };
        use bfe_content::bvh::{build as build_bvh, Positions};
        use bfe_content::install::CollisionKernel;
        use three::{Matrix4, Quaternion};

        // 1. Hover with springs (and wheeled hover): hovers over a moving prop
        //    (prop = true), but skips a moving vehicle hull (prop = false).
        struct DeckWorld {
            polys: Vec<Polygon>,
        }
        impl VehicleWorld for DeckWorld {
            fn cast(&mut self, _: &Vector3, _: &Vector3, _: f64, _: Option<BodyId>) -> Option<Hit> { None }
            fn push_walls(&mut self, _: usize, _: &[Vector3], _: f64, _: &Quaternion, _: Option<&Quaternion>, _: &Vector3, _: &mut Vector3, _: &mut Vector3, _: bool, _: Option<([f64; 3], [f64; 3])>) -> (bool, f64) { (false, 0.0) }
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
                hover_springs(&mut on_prop, 1.0 / 60.0, &c);
                hover_physics(&mut on_hull, &mut hull_w, 1.0 / 60.0, 0.0, 0.0, false);
                let (c2, _) = hover_contacts(&mut on_hull, &mut hull_w);
                hover_springs(&mut on_hull, 1.0 / 60.0, &c2);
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
            collision: None,
        };
        let mut gathered = Gathered::new();
        let mut near = Vec::new();
        let mut pushed_prop = Pushed { position: [0.0, 0.0, 0.4], velocity: [0.0; 3], undo_turn: false, damage: 0.0 };
        let mut no_cache = [None];
        push_walls_masked(&mut coll.state, world_id, &probes, &mut no_cache[..], None, &flags, bfe_content::collision::mask::VEHICLE, &mut pushed_prop, &mut gathered, &mut near);
        assert!(pushed_prop.position[2] >= 1.0, "standing walker pushed out of moving prop wall: {:?}", pushed_prop.position);

        coll.state.bodies[body_slot].prop = false;
        let mut pushed_hull = Pushed { position: [0.0, 0.0, 0.4], velocity: [0.0; 3], undo_turn: false, damage: 0.0 };
        let mut no_cache = [None];
        push_walls_masked(&mut coll.state, world_id, &probes, &mut no_cache[..], None, &flags, bfe_content::collision::mask::VEHICLE, &mut pushed_hull, &mut gathered, &mut near);
        assert!((pushed_hull.position[2] - 0.4).abs() < 1e-9, "standing walker still yields 0 to another hull: {:?}", pushed_hull.position);
    }

    #[test]
    fn hover_collision_damage_matches_class_rule_for_walls_slopes_and_springs() {
        use super::{hover_contacts, Hull, HoverClass};
        use crate::collision::{
            spheres::{push_walls_masked, Gathered, Probes, Pushed},
            CollisionOwner,
        };
        use crate::vehicles::{
            class::{HullClass, HOVER_COLLISION_SCALE, HOVER_COLLISION_THRESHOLD},
            hull::Spring,
            BodyId, Ground, Hit, SpringPolygons, VehicleWorld,
        };
        use bfe_content::bvh::{build as build_bvh, Positions};
        use bfe_content::install::CollisionKernel;
        use three::{Matrix4, Quaternion};

        // 1. Class parsing keeps original defaults [7.5, 2.5, 0] and [1, 0, 0],
        //    and scalar overrides preserve trailing defaults.
        let empty = bfe_content::json::parse(r#"{"base":"hover","settings":{}}"#).unwrap();
        let def_cls = HullClass::new(&empty, 1.0);
        assert_eq!(def_cls.hover.collision_threshold, HOVER_COLLISION_THRESHOLD);
        assert_eq!(def_cls.hover.collision_scale, HOVER_COLLISION_SCALE);

        let tank = bfe_content::json::parse(r#"{"base":"hover","settings":{"CollisionThreshold":"5.0","CollisionScale":"1.5"}}"#).unwrap();
        let tank_cls = HullClass::new(&tank, 1.0);
        assert_eq!(tank_cls.hover.collision_threshold, [5.0, 2.5, 0.0]);
        assert_eq!(tank_cls.hover.collision_scale, [1.5, 0.0, 0.0]);

        let bike = bfe_content::json::parse(r#"{"base":"hover","settings":{"CollisionThreshold":"4.0 20.0 0.0","CollisionScale":"0.0 -0.0001 -0.1"}}"#).unwrap();
        let bike_cls = HullClass::new(&bike, 1.0);
        assert_eq!(bike_cls.hover.collision_threshold, [4.0, 20.0, 0.0]);
        assert_eq!(bike_cls.hover.collision_scale, [0.0, -0.0001, -0.1]);

        // 2. Wall impact against a vertical trunk face at z = 0 (normal = (0, 0, -1)):
        //    head-on full speed, boost lethal, slow bump, glancing hit, and reverse hit.
        let mut coll = CollisionOwner::new();
        let wall_pos: Vec<f32> = vec![-5.0, -2.0, 0.0, 5.0, -2.0, 0.0, 5.0, 6.0, 0.0, -5.0, 6.0, 0.0];
        let wall_idx: Vec<u32> = vec![0, 1, 2, 0, 2, 3];
        let pos_id = coll.positions(&wall_pos);
        let bvh = build_bvh(Positions::F32(&wall_pos), &wall_idx);
        let tree = coll.tree(pos_id, &wall_idx, &bvh);
        coll.tree_polygon_ids(tree, 2).copy_from_slice(&[0, 0]);
        let world_id = coll.world_new(tree, -1, -1) as usize;
        let set_id = coll.set_new(tree, 2, 0.0);
        coll.world_statics(world_id as u32, set_id);

        let impact_at = |coll: &mut CollisionOwner, vel: [f64; 3], yaw: f64, rule: ([f64; 3], [f64; 3])| -> f64 {
            let mut q = Quaternion::default();
            q.set_from_axis_angle(&Vector3::new(0.0, 1.0, 0.0), yaw);
            let probes = Probes {
                points: &[[0.0, 0.0, 0.0]],
                radius: 0.5,
                q: [q.x, q.y, q.z, q.w],
                own: None,
                previous: [0.0, 1.0, -1.0],
                terrain: false,
                collision: Some(rule),
            };
            let mut pushed = Pushed { position: [0.0, 1.0, -0.3], velocity: vel, undo_turn: false, damage: 0.0 };
            let mut gathered = Gathered::new();
            let mut near = Vec::new();
            let mut no_cache = [None];
            push_walls_masked(&mut coll.state, world_id, &probes, &mut no_cache[..], None, &[], bfe_content::collision::mask::VEHICLE, &mut pushed, &mut gathered, &mut near);
            pushed.damage
        };

        let bike_rule = (bike_cls.hover.collision_threshold, bike_cls.hover.collision_scale);
        // Full cruise head-on (28 m/s): 0.1 * (28 - 4)^2 = 57.6
        let cruise = impact_at(&mut coll, [0.0, 0.0, 28.0], 0.0, bike_rule);
        assert!((cruise - 57.6).abs() < 1e-6, "cruise head-on: {cruise}");
        // Boost head-on (40 m/s): 0.1 * (40 - 4)^2 = 129.6 (> 80 max health)
        let boost = impact_at(&mut coll, [0.0, 0.0, 40.0], 0.0, bike_rule);
        assert!((boost - 129.6).abs() < 1e-6, "boost head-on: {boost}");
        // Slow bump (3.5 m/s <= 4.0 threshold): 0
        assert_eq!(impact_at(&mut coll, [0.0, 0.0, 3.5], 0.0, bike_rule), 0.0);
        // Glancing hit at 28 m/s (15 deg into wall): normal speed ~7.25, forward.dot(n) ~ -sin(15 deg)
        let ang = (15.0_f64).to_radians();
        let glance = impact_at(&mut coll, [28.0 * v8math::cos(ang), 0.0, 28.0 * v8math::sin(ang)], std::f64::consts::FRAC_PI_2 - ang, bike_rule);
        assert!(glance > 0.0 && glance < 1.0, "glancing hit should be small: {glance}");
        // Reversing into wall (facing away from wall, forward.dot(n) = +1): scale = -0.1 -> 0
        assert_eq!(impact_at(&mut coll, [0.0, 0.0, 20.0], std::f64::consts::PI, bike_rule), 0.0);
        // Tank (5.0 / 1.5) at 10 m/s head-on: 1.5 * (10 - 5)^2 = 37.5
        let tank_rule = (tank_cls.hover.collision_threshold, tank_cls.hover.collision_scale);
        let tank_hit = impact_at(&mut coll, [0.0, 0.0, 10.0], 0.0, tank_rule);
        assert!((tank_hit - 37.5).abs() < 1e-6, "tank head-on: {tank_hit}");

        // 3. Spring contacts: normal ground/slope compression within travel deals 0;
        //    bottoming out a tank's spring at 12 m/s downward deals 1.5 * (12 - 7.5)^2 = 30.375;
        //    bottoming out a 2005 speeder bike's spring on flat ground deals 0 (negative up-scale).
        struct SlopeWorld {
            normal: Vector3,
            height: f64,
        }
        impl VehicleWorld for SlopeWorld {
            fn cast(&mut self, _: &Vector3, _: &Vector3, _: f64, _: Option<BodyId>) -> Option<Hit> { None }
            fn push_walls(&mut self, _: usize, _: &[Vector3], _: f64, _: &Quaternion, _: Option<&Quaternion>, _: &Vector3, _: &mut Vector3, _: &mut Vector3, _: bool, _: Option<([f64; 3], [f64; 3])>) -> (bool, f64) { (false, 0.0) }
            fn ground(&mut self, _: f64, _: f64, _: f64) -> Option<Ground> {
                Some(Ground { height: self.height, normal: self.normal })
            }
            fn spring_polygons<'a>(&'a mut self, _: usize, _: usize, _: &Vector3, _: f64, _: &'a mut Vec<crate::vehicles::Polygon>) -> SpringPolygons<'a> {
                SpringPolygons::Native(&[])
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
        let spring = Spring { at: Vector3::new(0.0, 0.7, 0.0), radius: 1.4, length: 0.7, factors: [1.0; 6] };
        let make_hull = |rule: ([f64; 3], [f64; 3]), y: f64, vel: Vector3| Hull {
            alive: true,
            position: Vector3::new(0.0, y, 0.0),
            velocity: vel,
            hover_class: Some(HoverClass {
                collision_threshold: rule.0,
                collision_scale: rule.1,
                springs: vec![spring],
                ..HoverClass::default()
            }),
            ..Hull::default()
        };
        // Normal ride over a 25-deg slope (drop 0.4 -> depth ~0.36 <= 0.7 travel): 0 damage even at 28 m/s.
        let s25 = (25.0_f64).to_radians();
        let mut slope_w = SlopeWorld { normal: Vector3::new(0.0, v8math::cos(s25), -v8math::sin(s25)), height: 0.0 };
        let mut riding = make_hull(tank_rule, 0.3, Vector3::new(0.0, 0.0, 28.0));
        let (comp_ride, d_ride) = hover_contacts(&mut riding, &mut slope_w);
        assert!(comp_ride[0] > 0.4 && comp_ride[0] < 1.0, "expected active slope spring: {comp_ride:?}");
        assert_eq!(d_ride, 0.0, "ordinary slope ride within spring travel must deal 0 damage");

        // Tank slamming downward at 12 m/s past spring travel (depth 0.9 > 0.7): 1.5 * (12 - 7.5)^2 = 30.375.
        let mut flat_w = SlopeWorld { normal: Vector3::new(0.0, 1.0, 0.0), height: 0.0 };
        let mut slam_tank = make_hull(tank_rule, -0.2, Vector3::new(0.0, -12.0, 0.0));
        let (_, d_tank) = hover_contacts(&mut slam_tank, &mut flat_w);
        assert!((d_tank - 30.375).abs() < 1e-6, "tank hard landing: {d_tank}");

        // 2005 speeder bike slamming flat ground at 25 m/s past spring travel: scale[1] = -0.0001 -> 0 damage.
        let mut slam_bike = make_hull(bike_rule, -0.2, Vector3::new(0.0, -25.0, 0.0));
        let (_, d_bike) = hover_contacts(&mut slam_bike, &mut flat_w);
        assert_eq!(d_bike, 0.0, "2005 speeder bike ground slam must deal 0 damage");
    }
}
