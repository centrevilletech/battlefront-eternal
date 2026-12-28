//! What a moving vehicle does to the soldiers in its way, right after the hulls have moved. A hull that runs into a
//! soldier hurts him once, by the soldier's own collision rule, as a wall he hits at that speed would; a walker's foot
//! that comes down on him in its stride kills him. Both are the driver's doing and follow the friendly fire setting.
//! Neither throws or knocks down a soldier who lives.

use super::*;
use crate::collision::spheres::{self, box_intersects, sphere_bounds, Gathered, Polygon};
use crate::combat::{impacts::team_damage, live::burn_damage_in, world::DamageKind};
use crate::movement::soldier::{contact_damage, parts_at};
use crate::units::f3;

/// Slower than this a hull hurts nobody it touches (m/s): every stock soldier's own rule starts at 10.
const STRIKE_SPEED: f64 = 1.0;
/// A contact this upright under a soldier is him standing on the hull.
const STANDING: f64 = 0.7;
/// A hull is looked at along its tick's way at most this far apart (m), under the smallest part of a soldier.
const SWEEP: f64 = 0.25;
/// A soldier a hull has hurt can be hurt by it again only once they are this far apart (m), for so long
/// (s): between two parts of one hull he is not clear of it.
const APART: f64 = 0.1;
const CLEAR: f64 = 0.5;
/// A hull holds a soldier up only while it is this close under him (m); above that he is falling onto it.
const RESTING: f64 = 0.01;

/// The buffers the pass keeps between ticks.
#[derive(Default)]
pub(in crate::vehicles::module) struct Strikes {
    polygons: Gathered,
    soldiers: Vec<Ref<Unit>>,
    treads: Vec<crate::vehicles::feet::Tread>,
    /// The soldiers each hull has hurt and is not clear of yet, and for how long they have been apart.
    struck: Vec<(Ref<Vehicle>, Ref<Unit>, f64)>,
}

pub(super) fn step_in(world_ctx: &mut crate::world::owner::World, dt: f64, mut services: f3::WorldServices<'_>) {
    if dt <= 0.0 {
        return;
    }
    let mut own = world_ctx.fleet.strikes.take().unwrap_or_default();
    // A hull or soldier that is gone leaves no contact behind for the next one in its place.
    let store = &world_ctx.sim.store;
    own.struck.retain(|&(hull, unit, _)| store.vehicle.contains(hull) && store.unit.contains(unit));
    for i in 0..world_ctx.sim.store.vehicles.vehicles.len() {
        let r = world_ctx.sim.store.vehicles.vehicles[i];
        hull_in(world_ctx, &mut own, r, dt, &mut services);
    }
    world_ctx.fleet.strikes = Some(own);
}

fn hull_in(world_ctx: &mut crate::world::owner::World, own: &mut Strikes, r: Ref<Vehicle>, dt: f64, services: &mut f3::WorldServices<'_>) {
    let Some(v) = world_ctx.sim.store.vehicle.get(r) else { return };
    let kernel = world_ctx.fleet.collision.as_ref().and_then(|c| c.kernel_of(v.body)).map(|k| k as usize);
    let posed = world_ctx.fleet.poses.get_mut(r.slot as usize).and_then(Option::as_mut);
    let velocity = v.velocity;
    let speed = v8math::hypot3(velocity[0], velocity[1], velocity[2]);
    let moving = speed > STRIKE_SPEED;
    let mut inflict = 1.0;
    // A walker in full stride, whose feet come down.
    let mut striding = None;
    if let Some(posed) = posed {
        inflict = posed.inflict;
        if let Some(feet) = &mut posed.feet {
            if !v.alive {
                feet.rest();
            } else if feet.step(&posed.pose, [v.position[0], v.position[2]], dt) {
                striding = Some((feet, &posed.pose));
            }
        }
    }
    let touching = own.struck.iter().any(|&(hull, ..)| hull == r);
    let Some(kernel) = kernel.filter(|_| v.alive && (moving || striding.is_some() || touching)) else {
        own.struck.retain(|&(hull, ..)| hull != r);
        return;
    };
    // The soldiers on foot by it, before any of them dies and changes the rest.
    let near = world_ctx.collision.state.bodies[kernel].bounds;
    // A foot ahead in its stride reaches past the body's rest pose.
    let reach = 2.0 + speed * dt + if striding.is_some() { v.bound_radius } else { 0.0 };
    own.soldiers.clear();
    for (unit, u) in world_ctx.sim.store.unit.iter() {
        let Some(s) = crate::seats::bodies::soldier(u).filter(|_| on_foot(u)) else { continue };
        if box_intersects(&near, &sphere_bounds([s.position[0], s.position[1] + 1.0, s.position[2]], reach)) {
            own.soldiers.push(unit);
        }
    }
    let soldiers = &own.soldiers;
    own.struck.retain(|(hull, unit, _)| *hull != r || soldiers.contains(unit));
    if own.soldiers.is_empty() {
        return;
    }
    own.treads.clear();
    if let Some((feet, pose)) = striding {
        feet.treads(pose, &Matrix4 { elements: v.matrix }, v.leg_side.as_deref().unwrap_or(&[]), |tread| own.treads.push(tread));
    }
    let driver = v.seats.first().and_then(|s| s.lease).and_then(|l| world_ctx.sim.store.seat_lease.get(l)).and_then(|l| l.unit)
        .and_then(|unit| world_ctx.sim.store.unit.get(unit).map(|u| (unit, u.team, u.human)));
    let attacker = driver.map_or(Attacker::Null, |(unit, ..)| Attacker::Unit(unit));
    let swbf2 = world_ctx.movement.family() == bfe_family::GameFamily::Swbf2;
    for i in 0..own.soldiers.len() {
        let unit = own.soldiers[i];
        // An explosion this pass set off may have killed him already.
        let Some(u) = world_ctx.sim.store.unit.get(unit).filter(|u| on_foot(u)) else { continue };
        let Some(s) = crate::seats::bodies::soldier(u) else { continue };
        let team = driver.map_or(1.0, |(_, team, human)| team_damage(team, human, u.team, u.human, f3::friendly_fire_in(&world_ctx.units)));
        let parts = || parts_at(crate::units::soldier::posture(s.posture), s.position, s.aim_yaw);
        let trodden = !own.treads.is_empty() && parts().any(|(center, radius)| own.treads.iter().any(|t| t.presses(center, radius)));
        let mut struck = 0.0;
        if moving || touching {
            let way = velocity.map(|v| v * dt);
            let ahead = [v8math::sin(s.aim_yaw), v8math::cos(s.aim_yaw)];
            let mut met = Meeting::default();
            for (i, part) in parts().enumerate() {
                own.polygons.reset();
                spheres::gather_body(&world_ctx.collision.state, kernel, &swept_bounds(part, way), &mut own.polygons);
                met.along(own.polygons.list(), part, i == 0, way, |n| {
                    // His own pace along the ground does not count, his fall does.
                    let into = -velocity[0] * n[0] + (s.velocity[1] - velocity[1]) * n[1] - velocity[2] * n[2];
                    contact_damage(&s.collision_rule.threshold, &s.collision_rule.scale, into, n[1], ahead[0] * n[0] + ahead[1] * n[2])
                });
            }
            let already = own.struck.iter().position(|&(hull, him, _)| (hull, him) == (r, unit));
            match already {
                Some(at) => {
                    let apart = if met.near { 0.0 } else { own.struck[at].2 + dt };
                    own.struck[at].2 = apart;
                    if apart >= CLEAR {
                        own.struck.swap_remove(at);
                    }
                }
                None if met.hurt > 0.0 => {
                    own.struck.push((r, unit, 0.0));
                    // In 2005 the vehicle he stands on does not hurt him.
                    struck = if swbf2 && met.standing { 0.0 } else { met.hurt * inflict };
                }
                _ => {}
            }
        }
        // A side the driver may not hurt is safe from his feet too.
        let amount = if team <= 0.0 { 0.0 } else if trodden { f64::INFINITY } else { struck * team };
        if amount > 0.0 {
            burn_damage_in(world_ctx, unit, amount, attacker, Some(services.reborrow()), DamageKind::Hit);
        }
    }
}

fn on_foot(u: &Unit) -> bool {
    u.alive && !u.dead && !u.removed && u.seat.is_none()
}

/// How a soldier and a moving hull met this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Meeting {
    /// The most any touch along the way does to him.
    hurt: f64,
    /// They were in reach of each other somewhere along it.
    near: bool,
    /// The hull was under his feet before it moved.
    standing: bool,
}

impl Meeting {
    /// Follows a hull over the tick that moved it, as a soldier's part moving back along the hull's `way` to where it
    /// is: every touch counts, however fast it passes. `feet`: this is the part he stands on.
    fn along(&mut self, polygons: &[Polygon], (center, radius): ([f64; 3], f64), feet: bool, way: [f64; 3], mut hurt: impl FnMut([f64; 3]) -> f64) {
        let steps = v8math::max(1.0, v8math::ceil(v8math::hypot3(way[0], way[1], way[2]) / SWEEP));
        for step in 0..=steps as u32 {
            let back = 1.0 - f64::from(step) / steps;
            let at = std::array::from_fn(|i| center[i] + way[i] * back);
            for (n, far) in touches(polygons, at, radius + APART) {
                self.near = true;
                self.standing |= feet && step == 0 && n[1] > STANDING && far <= radius + RESTING;
                if far < radius {
                    self.hurt = v8math::max(self.hurt, hurt(n));
                }
            }
        }
    }
}

/// What a part of a soldier can touch along that way.
fn swept_bounds((center, radius): ([f64; 3], f64), way: [f64; 3]) -> spheres::Bounds {
    let from = sphere_bounds(std::array::from_fn(|i| center[i] + way[i]), radius + APART);
    let to = sphere_bounds(center, radius + APART);
    std::array::from_fn(|i| if i < 3 { v8math::min(from[i], to[i]) } else { v8math::max(from[i], to[i]) })
}

/// The way each polygon in reach of a sphere's middle pushes it, and how far away it is.
fn touches(polygons: &[Polygon], center: [f64; 3], reach: f64) -> impl Iterator<Item = ([f64; 3], f64)> + '_ {
    polygons.iter().filter_map(move |polygon| {
        let mut best = reach * reach;
        let mut out = None;
        for tri in &polygon.tris {
            let p = spheres::closest_point_to_point(tri.a, tri.b, tri.c, center);
            let away: [f64; 3] = std::array::from_fn(|i| center[i] - p[i]);
            let far = away[0] * away[0] + away[1] * away[1] + away[2] * away[2];
            if far < best && far >= 1e-12 {
                best = far;
                let length = v8math::sqrt(far);
                out = Some((away.map(|x| x / length), length));
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::spheres::Tri;
    use crate::units::class::SOLDIER_COLLISION;

    fn front(z: f64) -> Vec<Polygon> {
        let tri = |a, b, c| Tri { a, b, c, set: 0, index: 0 };
        let (a, b, c, d) = ([-2.0, 0.0, z], [2.0, 0.0, z], [2.0, 2.0, z], [-2.0, 2.0, z]);
        vec![Polygon { id: 0.0, moving: true, prop: false, closed_prop: false, done: false, tris: vec![tri(a, b, c), tri(a, c, d)] }]
    }

    const PARTS: [([f64; 3], f64); 2] = [([0.0, 0.57, 0.0], 0.57), ([0.0, 1.48, 0.0], 0.57)];

    /// What a soldier standing at the origin takes of `hull`, driven along +z to where it is now.
    fn met(hull: &[Polygon], speed: f64) -> Meeting {
        let mut met = Meeting::default();
        for (i, part) in PARTS.into_iter().enumerate() {
            met.along(hull, part, i == 0, [0.0, 0.0, speed / 60.0], |n| {
                contact_damage(&SOLDIER_COLLISION.threshold, &SOLDIER_COLLISION.scale, -speed * n[2], n[1], 0.0)
            });
        }
        met
    }

    #[test]
    fn a_hull_hurts_a_soldier_by_how_far_its_speed_passes_his_threshold() {
        let hurt = |z: f64, speed: f64| met(&front(z), speed).hurt;
        assert_eq!(hurt(-0.5, 9.0), 0.0, "a walking pace hurts nobody");
        assert!((hurt(-0.5, 15.0) - 25.0).abs() < 1e-9);
        assert!((hurt(-0.5, 25.0) - 225.0).abs() < 1e-9);
        assert_eq!(hurt(-0.6, 25.0), 0.0, "it does not reach him");
        assert_eq!(hurt(-0.5, -25.0), 0.0, "it leaves him behind");
        // Past him already, however fast: it met him on the way.
        assert!((hurt(0.1, 25.0) - 225.0).abs() < 1e-9);
        assert!((hurt(0.8, 105.0) - 95.0 * 95.0).abs() < 1e-6);
    }

    #[test]
    fn a_hull_he_has_left_can_hurt_him_again() {
        assert!(met(&front(-0.65), 0.0).near, "pushed along just ahead of it");
        assert!(!met(&front(-0.7), 0.0).near);
    }

    #[test]
    fn only_a_hull_under_his_feet_counts_as_the_one_he_stands_on() {
        let tri = |a, b, c| Tri { a, b, c, set: 0, index: 0 };
        let deck = |y: f64, z: [f64; 2]| Polygon { id: 1.0, moving: true, prop: false, closed_prop: false, done: false, tris: vec![
            tri([-2.0, y, z[0]], [2.0, y, z[1]], [2.0, y, z[0]]), tri([-2.0, y, z[0]], [-2.0, y, z[1]], [2.0, y, z[1]])] };
        assert!(met(&[deck(0.0, [-3.0, 3.0])], 25.0).standing);
        assert!(!met(&[deck(-0.09, [-3.0, 3.0])], 25.0).standing, "he is still in the air above it");
        // A nose that strikes him, its lip just under his head.
        let mut nose = front(-0.5);
        nose.push(deck(0.95, [-3.0, 0.3]));
        let met = met(&nose, 25.0);
        assert!((met.hurt - 225.0).abs() < 1e-9 && !met.standing, "{met:?}");
    }

    #[test]
    fn a_sole_presses_only_what_is_under_it() {
        let tread = |x, y| crate::vehicles::feet::Tread { sole: [x, y, 0.0], radius: 1.0 };
        let head = [0.0, 1.48, 0.0];
        assert!(tread(0.0, 1.9).presses(head, 0.57));
        assert!(!tread(0.0, 2.2).presses(head, 0.57), "still above him");
        assert!(!tread(1.2, 1.9).presses(head, 0.57), "beside him");
        assert!(!tread(0.0, 0.2).presses(head, 0.57), "he walks against a foot on the ground");
    }
}

/// Every walker of a real battle: its feet are found, they rise and come down through its walk cycle, and one that
/// comes down on a soldier in its stride kills him, but not one that stops, stands or turns on the spot.
#[cfg(test)]
mod prepared_tests {
    use super::*;
    use crate::vehicles::feet::Tread;
    use std::collections::BTreeSet;

    /// A soldier on foot, one who has not spawned yet if nobody has.
    fn soldier_in(w: &mut crate::world::owner::World) -> Ref<Unit> {
        let is_soldier = |u: &Unit| crate::seats::bodies::soldier(u).is_some() && u.seat.is_none();
        let units = || w.sim.store.unit.iter();
        let unit = units().find(|(_, u)| is_soldier(u) && on_foot(u)).or_else(|| units().find(|(_, u)| is_soldier(u))).unwrap().0;
        revive(w, unit);
        unit
    }

    fn revive(w: &mut crate::world::owner::World, unit: Ref<Unit>) {
        let u = w.sim.store.unit.get_mut(unit).unwrap();
        (u.alive, u.dead, u.removed, u.combat.dead) = (true, false, false, false);
        u.combat.health = u.combat.max_health;
    }

    fn walkers_tread(w: &mut crate::world::owner::World, seen: &mut BTreeSet<String>) {
        for r in w.sim.store.vehicles.vehicles.clone() {
            let v = w.sim.store.vehicle.get(r).unwrap();
            let name = String::from_utf16_lossy(w.sim.strings.units(v.name));
            if !v.walking || v.creature || !seen.insert(name.clone()) {
                continue;
            }
            let matrix = Matrix4 { elements: v.matrix };
            let row = w.fleet.poses[r.slot as usize].as_mut().unwrap();
            let legs = row.pose.leg_pairs.as_ref().unwrap().at.len();
            let feet = row.feet.as_mut().unwrap_or_else(|| panic!("{name}: no feet"));
            assert_eq!(feet.count(), legs * 2, "{name}");
            let length = row.pose.clips.as_ref().map(|c| c.left.as_ref().unwrap().duration + c.right.as_ref().unwrap().duration).unwrap();
            row.pose.walk_blend = 1.0;
            let mut cycle = |matrix: &Matrix4| {
                let mut steps: Vec<(f64, Tread)> = Vec::new();
                feet.rest();
                for i in 0..=(length * 60.0) as usize {
                    row.pose.walk_phase = i as f64 / 60.0 % length;
                    let phase = row.pose.walk_phase;
                    if feet.step(&row.pose, [i as f64 / 60.0, 0.0], 1.0 / 60.0) {
                        feet.treads(&row.pose, matrix, &[], |t| steps.push((phase, t)));
                    }
                }
                steps
            };
            // On level ground its soles reach the floor.
            let level = cycle(&Matrix4::default());
            let low = level.iter().map(|(_, t)| t.sole[1]).fold(f64::INFINITY, v8math::min);
            let high = level.iter().map(|(_, t)| t.sole[1]).fold(f64::NEG_INFINITY, v8math::max);
            let steps = cycle(&matrix);
            let radius = steps.iter().map(|(_, t)| t.radius).fold(0.0, v8math::max);
            println!("{name}: {} feet, radius {radius:.2}, soles {low:.2} to {high:.2} m", legs * 2);
            assert!(low.abs() < 0.5 && high > low + 0.1, "{name}: soles {low} to {high}");
            // The highest step down there is, and a soldier whose middle is just under it.
            let &(phase, tread) = steps.iter().max_by(|a, b| a.1.sole[1].total_cmp(&b.1.sole[1])).unwrap();
            let unit = soldier_in(w);
            let body = crate::seats::bodies::soldier_mut(w.sim.store.unit.get_mut(unit).unwrap()).unwrap();
            body.position = [tread.sole[0], tread.sole[1] - 0.9, tread.sole[2]];
            body.posture = Posture::Stand;
            // Two ticks to the phase it comes down in, the hull moving by `move_by` a second and its blend by `fade`.
            let two = |w: &mut crate::world::owner::World, move_by: [f64; 2], fade: f64, turn: f64| {
                revive(w, unit);
                w.fleet.poses[r.slot as usize].as_mut().unwrap().feet.as_mut().unwrap().rest();
                for (tick, by) in move_by.into_iter().enumerate() {
                    let row = w.fleet.poses[r.slot as usize].as_mut().unwrap();
                    row.pose.walk_blend = 1.0 - fade * tick as f64;
                    row.pose.walk_phase = if tick == 0 && fade == 0.0 { (phase - 1.0 / 60.0 + length) % length } else { phase };
                    let v = w.sim.store.vehicle.get_mut(r).unwrap();
                    v.position[2] += by / 60.0;
                    v.yaw += turn / 60.0;
                    f3::with_services_in(w, |w, services| step_in(w, 1.0 / 60.0, services.unwrap()));
                }
                w.sim.store.unit.get(unit).unwrap().combat.dead
            };
            assert!(two(w, [2.5, 2.5], 0.0, 0.0), "{name} walks on him");
            assert!(!two(w, [0.0, 0.0], 0.0, 0.0), "{name} stands");
            assert!(!two(w, [0.0, 0.0], 0.0, 1.0), "{name} turns on the spot");
            assert!(!two(w, [2.5, 2.5], 0.125, 0.0), "{name}'s walk fades");
            // Both its feet held up at the higher side of a slope: nothing comes down.
            let sides = vec![1.0; legs];
            let row = w.fleet.poses[r.slot as usize].as_mut().unwrap();
            if row.pose.clips.as_ref().is_some_and(|c| c.lift_right.is_some() && c.lift_left.is_some()) {
                let feet = row.feet.as_mut().unwrap();
                let mut down = 0;
                feet.rest();
                for i in 0..=(length * 60.0) as usize {
                    row.pose.walk_blend = 1.0;
                    row.pose.walk_phase = i as f64 / 60.0 % length;
                    if feet.step(&row.pose, [i as f64 / 60.0, 0.0], 1.0 / 60.0) {
                        feet.treads(&row.pose, &matrix, &sides, |t| down += u32::from(t.sole[1] > tread.sole[1] - 0.3));
                    }
                }
                assert_eq!(down, 0, "{name}: a lifted leg comes down");
            }
        }
    }

    /// Every hover of a real battle hurts the soldier its front meets by its speed, and not at a crawl.
    fn hovers_strike(w: &mut crate::world::owner::World, seen: &mut BTreeSet<String>) {
        for r in w.sim.store.vehicles.vehicles.clone() {
            let v = w.sim.store.vehicle.get(r).unwrap();
            let name = String::from_utf16_lossy(w.sim.strings.units(v.name));
            if v.walking || v.flying || !v.alive || seen.contains(&name) {
                continue;
            }
            let (sin, cos) = (v8math::sin(v.yaw), v8math::cos(v.yaw));
            let (at, middle) = (v.position, v.center);
            let hull = v.bounds_max[2];
            let kernel = w.fleet.collision.as_ref().unwrap().kernel_of(v.body).unwrap() as usize;
            let unit = soldier_in(w);
            let health = |w: &crate::world::owner::World| w.sim.store.unit.get(unit).unwrap().combat.health;
            let before = health(w);
            // From ahead of its nose, back to where he first touches it.
            let mut touched = None;
            for back in 0..40 {
                let ahead = hull + 0.6 - 0.05 * back as f64;
                let center = [at[0] + sin * ahead, at[1] + middle[1], at[2] + cos * ahead];
                let mut polygons = Gathered::default();
                spheres::gather_body(&w.collision.state, kernel, &sphere_bounds(center, 0.5), &mut polygons);
                if touches(polygons.list(), center, 0.5).next().is_some() {
                    touched = Some(center);
                    break;
                }
            }
            let Some(center) = touched else { continue };
            seen.insert(name.clone());
            let u = w.sim.store.unit.get_mut(unit).unwrap();
            u.combat.health = before;
            let body = crate::seats::bodies::soldier_mut(u).unwrap();
            body.position = [center[0], center[1] - 0.57, center[2]];
            body.posture = Posture::Stand;
            // Driven through where he stays, it hurts him once.
            let one = 1.0 / 60.0;
            for (speed, hurts) in [(5.0, false), (20.0, true)] {
                let mut taken = Vec::new();
                for tick in 0..20 {
                    let v = w.sim.store.vehicle.get_mut(r).unwrap();
                    v.velocity = [sin * speed, 0.0, cos * speed];
                    let before = health(w);
                    let body = crate::seats::bodies::soldier_mut(w.sim.store.unit.get_mut(unit).unwrap()).unwrap();
                    // He comes at the hull instead, which leaves its collision body where it is.
                    let gone = speed * one * tick as f64;
                    body.position = [center[0] - sin * gone, center[1] - 0.57, center[2] - cos * gone];
                    f3::with_services_in(w, |w, services| step_in(w, one, services.unwrap()));
                    taken.push(before - health(w));
                }
                let hits: Vec<f64> = taken.into_iter().filter(|&t| t > 0.0).collect();
                println!("{name} at {speed} m/s: {hits:?} of {before}");
                assert_eq!(hits.len(), usize::from(hurts), "{name} at {speed} m/s");
            }
            w.sim.store.vehicle.get_mut(r).unwrap().velocity = [0.0; 3];
        }
    }

    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn moving_2004_vehicles_strike_the_soldiers_they_meet() {
        use crate::world::admit::{admit, Options};
        let files = bfe_content::files::DirFiles::new(std::env::var("BFE_CONTENT_DIR").unwrap(), bfe_family::GameFamily::Swbf1);
        let (mut seen, mut hovers) = (BTreeSet::new(), BTreeSet::new());
        for (map, side) in [("geo1", "rep"), ("hot1", "all"), ("end1", "all")] {
            let mut w = crate::world::owner::World::new();
            admit(&mut w, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() }).unwrap();
            walkers_tread(&mut w, &mut seen);
            hovers_strike(&mut w, &mut hovers);
        }
        assert!(seen.len() >= 4 && !hovers.is_empty(), "{seen:?} {hovers:?}");
    }

    #[test]
    #[ignore = "requires prepared 2005 missions in BFE_SWBF2_PREPARED"]
    fn moving_2005_vehicles_strike_the_soldiers_they_meet() {
        let (mut seen, mut hovers) = (BTreeSet::new(), BTreeSet::new());
        for (map, era) in [("geo1", "cw"), ("hot1", "gcw"), ("end1", "gcw")] {
            let mut w = crate::battle::script::tests::prepared_battle(map, era);
            walkers_tread(&mut w, &mut seen);
            hovers_strike(&mut w, &mut hovers);
        }
        assert!(seen.len() >= 4 && !hovers.is_empty(), "{seen:?} {hovers:?}");
    }
}
