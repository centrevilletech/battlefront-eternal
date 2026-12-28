//! What a moving vehicle does to the soldiers in its way, right after the hulls have moved. A hull that runs into a
//! soldier hurts him by the soldier's own collision rule, as a wall he hits at that speed would; a walker's foot that
//! comes down on him kills him. Both are the driver's doing. Neither throws or knocks down a soldier who lives.

use super::*;
use crate::collision::spheres::{self, box_intersects, sphere_bounds, Gathered, Polygon};
use crate::combat::{impacts::team_damage, live::burn_damage_in, world::DamageKind};
use crate::movement::soldier::{contact_damage, parts_at};
use crate::units::f3;

/// Slower than this a hull hurts nobody it touches (m/s): every stock soldier's own rule starts at 10.
const STRIKE_SPEED: f64 = 1.0;
/// A contact this upright under a soldier is him standing on the hull.
const STANDING: f64 = 0.7;

/// The buffers the pass keeps between ticks.
#[derive(Default)]
pub(in crate::vehicles::module) struct Strikes {
    polygons: Gathered,
    soldiers: Vec<Ref<Unit>>,
    treads: Vec<crate::vehicles::feet::Tread>,
}

pub(super) fn step_in(world_ctx: &mut crate::world::owner::World, dt: f64, mut services: f3::WorldServices<'_>) {
    if dt <= 0.0 {
        return;
    }
    let mut own = world_ctx.fleet.strikes.take().unwrap_or_default();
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
    let moving = v8math::hypot3(velocity[0], velocity[1], velocity[2]) > STRIKE_SPEED;
    own.treads.clear();
    if let Some(Posed { pose, feet: Some(feet), .. }) = posed {
        if v.alive && pose.walk_blend > 1e-3 {
            let matrix = Matrix4 { elements: v.matrix };
            feet.treads(pose, &matrix, |tread| own.treads.push(tread));
        } else {
            feet.rest();
        }
    }
    let Some(kernel) = kernel.filter(|_| v.alive && (moving || !own.treads.is_empty())) else { return };
    // The soldiers on foot by it, before any of them dies and changes the rest.
    let near = world_ctx.collision.state.bodies[kernel].bounds;
    // A foot ahead in its stride reaches past the body's rest pose.
    let reach = if own.treads.is_empty() { 2.0 } else { 2.0 + v.bound_radius };
    own.soldiers.clear();
    for (unit, u) in world_ctx.sim.store.unit.iter() {
        let Some(s) = crate::seats::bodies::soldier(u).filter(|_| on_foot(u)) else { continue };
        if box_intersects(&near, &sphere_bounds([s.position[0], s.position[1] + 1.0, s.position[2]], reach)) {
            own.soldiers.push(unit);
        }
    }
    if own.soldiers.is_empty() {
        return;
    }
    let driver = v.seats.first().and_then(|s| s.lease).and_then(|l| world_ctx.sim.store.seat_lease.get(l)).and_then(|l| l.unit)
        .and_then(|unit| world_ctx.sim.store.unit.get(unit).map(|u| (unit, u.team, u.human)));
    let attacker = driver.map_or(Attacker::Null, |(unit, ..)| Attacker::Unit(unit));
    let class = String::from_utf16_lossy(world_ctx.sim.strings.units(v.name));
    let inflict = world_ctx.fleet.classes.as_ref().and_then(|c| c.get(&class)).map_or(1.0, |c| c.collision_inflict);
    let swbf2 = world_ctx.movement.family() == bfe_family::GameFamily::Swbf2;
    for i in 0..own.soldiers.len() {
        let unit = own.soldiers[i];
        // An explosion this pass set off may have killed him already.
        let Some(u) = world_ctx.sim.store.unit.get(unit).filter(|u| on_foot(u)) else { continue };
        let Some(s) = crate::seats::bodies::soldier(u) else { continue };
        let parts = || parts_at(crate::units::soldier::posture(s.posture), s.position, s.aim_yaw);
        let amount = if parts().any(|(center, radius)| own.treads.iter().any(|t| t.presses(center, radius))) {
            f64::INFINITY
        } else if moving {
            // His own pace along the ground does not count, his fall does.
            let closing = [-velocity[0], s.velocity[1] - velocity[1], -velocity[2]];
            let ahead = [v8math::sin(s.aim_yaw), v8math::cos(s.aim_yaw)];
            let mut most = 0.0;
            let mut standing = false;
            for (center, radius) in parts() {
                own.polygons.reset();
                spheres::gather_body(&world_ctx.collision.state, kernel, &sphere_bounds(center, radius), &mut own.polygons);
                for n in contacts(own.polygons.list(), center, radius, velocity, dt) {
                    standing |= n[1] > STANDING;
                    let into = closing[0] * n[0] + closing[1] * n[1] + closing[2] * n[2];
                    let rule = &s.collision_rule;
                    most = v8math::max(most, contact_damage(&rule.threshold, &rule.scale, into, n[1], ahead[0] * n[0] + ahead[1] * n[2]));
                }
            }
            // In 2005 the vehicle he stands on does not hurt him.
            let team = driver.map_or(1.0, |(_, team, human)| team_damage(team, human, u.team, u.human, f3::friendly_fire_in(&world_ctx.units)));
            if swbf2 && standing { 0.0 } else { most * inflict * team }
        } else {
            0.0
        };
        if amount > 0.0 {
            burn_damage_in(world_ctx, unit, amount, attacker, Some(services.reborrow()), DamageKind::Hit);
        }
    }
}

fn on_foot(u: &Unit) -> bool {
    u.alive && !u.dead && !u.removed && u.seat.is_none()
}

/// The way each touched polygon of a moving hull pushes a sphere. A face that swept past the sphere's middle this
/// tick still pushes it the way the hull goes.
fn contacts<'a>(polygons: &'a [Polygon], center: [f64; 3], radius: f64, velocity: [f64; 3], dt: f64) -> impl Iterator<Item = [f64; 3]> + 'a {
    polygons.iter().filter_map(move |polygon| {
        let mut best = radius * radius;
        let mut out = None;
        for tri in &polygon.tris {
            let p = spheres::closest_point_to_point(tri.a, tri.b, tri.c, center);
            let away: [f64; 3] = std::array::from_fn(|i| center[i] - p[i]);
            let far = away[0] * away[0] + away[1] * away[1] + away[2] * away[2];
            if far >= best || far < 1e-12 {
                continue;
            }
            best = far;
            let face = crate::collision::triangle_normal(tri.a, tri.b, tri.c);
            let side = |at: [f64; 3]| (at[0] - tri.a[0]) * face[0] + (at[1] - tri.a[1]) * face[1] + (at[2] - tri.a[2]) * face[2];
            let before: [f64; 3] = std::array::from_fn(|i| center[i] + velocity[i] * dt);
            let length = v8math::sqrt(far) * if side(before) * side(center) < 0.0 { -1.0 } else { 1.0 };
            out = Some(away.map(|x| x / length));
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

    /// What a soldier standing at the origin takes of a hull's front at `z`, driven along +z.
    fn hurt(z: f64, speed: f64) -> f64 {
        let mut most = 0.0;
        for n in contacts(&front(z), [0.0, 0.57, 0.0], 0.57, [0.0, 0.0, speed], 1.0 / 60.0) {
            most = v8math::max(most, contact_damage(&SOLDIER_COLLISION.threshold, &SOLDIER_COLLISION.scale, -speed * n[2], n[1], 0.0));
        }
        most
    }

    #[test]
    fn a_hull_hurts_a_soldier_by_how_far_its_speed_passes_his_threshold() {
        assert_eq!(hurt(-0.5, 9.0), 0.0, "a walking pace hurts nobody");
        assert!((hurt(-0.5, 15.0) - 25.0).abs() < 1e-9);
        assert!((hurt(-0.5, 25.0) - 225.0).abs() < 1e-9);
        assert_eq!(hurt(-0.6, 25.0), 0.0, "it does not reach him");
        assert_eq!(hurt(-0.5, -25.0), 0.0, "it leaves him behind");
        // Its front was behind his middle a tick ago and is past it now.
        assert!((hurt(0.1, 25.0) - 225.0).abs() < 1e-9);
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
/// comes down on a soldier kills him for its driver, whatever his side.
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
        let u = w.sim.store.unit.get_mut(unit).unwrap();
        (u.alive, u.dead, u.removed, u.combat.dead) = (true, false, false, false);
        u.combat.health = u.combat.max_health;
        unit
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
                    feet.treads(&row.pose, matrix, |t| steps.push((phase, t)));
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
            for ahead in [true, false] {
                let row = w.fleet.poses[r.slot as usize].as_mut().unwrap();
                row.pose.walk_blend = 1.0;
                row.pose.walk_phase = if ahead { (phase - 1.0 / 60.0 + length) % length } else { phase };
                f3::with_services_in(w, |w, services| step_in(w, 1.0 / 60.0, services.unwrap()));
                assert_eq!(w.sim.store.unit.get(unit).unwrap().combat.dead, !ahead, "{name}");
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
                if contacts(polygons.list(), center, 0.5, [0.0; 3], 0.0).next().is_some() {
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
            for (speed, hurts) in [(5.0, false), (20.0, true)] {
                w.sim.store.vehicle.get_mut(r).unwrap().velocity = [sin * speed, 0.0, cos * speed];
                f3::with_services_in(w, |w, services| step_in(w, 1.0 / 60.0, services.unwrap()));
                println!("{name} at {speed} m/s: {} of {before}", before - health(w));
                assert_eq!(health(w) < before, hurts, "{name} at {speed} m/s");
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
