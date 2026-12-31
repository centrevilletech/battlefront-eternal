//! The pads' part in their vehicles' standing: which are left ([`crate::vehicles::abandoned`]), and when the pad of
//! a post that changed hands makes its next.
use super::*;
use crate::world::owner::World;
use crate::vehicles::abandoned::{share, Clock, Standing, AWAY, REACH, UNWANTED};

/// A pad's clock, and the vehicle life it last counted.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PadClock {
    clock: Clock,
    life: Option<(Ref<Vehicle>, f64)>,
    /// Whose its post was when the pad last looked.
    owner: Option<f64>,
}

/// Each pad's post by its name, the first of that name. The links outlast captures.
pub(crate) fn bind_pad_posts_in(w: &mut World) -> Vec<Option<Ref<Post>>> {
    let posts: Vec<_> = pad_post_names_in(&w.fleet)
        .map(|name| {
            let name = name?;
            w.sim.store.command_posts.posts.iter().copied().find(|r| {
                w.sim.store.post.get(*r).is_some_and(|p| String::from_utf16_lossy(w.sim.strings.units(p.name)).to_lowercase() == name)
            })
        })
        .collect();
    w.fleet.scheduler.pad_clocks = vec![PadClock::default(); posts.len()];
    w.fleet.scheduler.pad_posts = posts.clone();
    posts
}

/// The class pad `i` makes for `team`.
fn class_in(w: &World, i: usize, team: f64) -> Option<StrId> {
    w.fleet.scheduler.pad_classes[i].iter().find(|(n, _)| *n == team).map(|&(_, name)| name)
}

fn crewed(v: &Vehicle) -> bool { v.driver.is_some() || v.seats.iter().any(|seat| seat.lease.is_some()) }

/// How pad `i`'s vehicle `r` stands.
fn standing(w: &World, i: usize, r: Ref<Vehicle>) -> Standing {
    let v = w.sim.store.vehicle.get(r).expect("a pad's vehicle");
    let post = w.fleet.scheduler.pad_posts[i].and_then(|p| w.sim.store.post.get(p));
    let outside = crate::battle::f4_tail::outside_in(&w.battle, &v.position);
    let somebodys = v.team.is_some_and(|team| team != 0.0);
    if !outside && (post.is_none() || somebodys) || crewed(v) {
        return Standing::Kept;
    }
    let at = vec(&v.position);
    match post.filter(|p| p.active && p.control.as_ref().is_some_and(|c| crate::battle::regions::in_region(c, &at))) {
        Some(p) => {
            let made = v.pad_team.and_then(|team| class_in(w, i, team));
            if made.is_some() && class_in(w, i, p.team) == made { Standing::Home } else { Standing::Left(UNWANTED) }
        }
        None => Standing::Left(AWAY),
    }
}

/// Whether `u` is a person on foot who could board an empty vehicle of `team` (0: anybody's) and stands near it: his
/// sphere within [`REACH`] of the vehicle's. Neither a droideka nor somebody seated is.
pub(crate) fn boarder_at(units: &crate::units::owner::Units, u: &Unit, team: f64, center: [f64; 3], radius: f64) -> bool {
    if !crate::seats::boarding::person_unit(u) || !u.alive || u.dead || u.combat.dead || u.seat.is_some() || u.walker { return false; }
    if team > 0.0 && crate::units::f3::relation_in(units, team, u.team) <= 0.0 { return false; }
    let (at, own) = crate::units::f3_items::unit_sphere(u, None);
    let reach = radius + own + REACH;
    vec(&at).distance_to_squared(&vec(&center)) <= reach * reach
}

fn boarder_near(w: &mut World, r: Ref<Vehicle>) -> bool {
    let (center, radius) = crate::units::f3_hulls::sphere_in(w, r, true);
    let team = w.sim.store.vehicle.get(r).and_then(|v| v.team).unwrap_or(0.0);
    w.sim.store.unit.iter().any(|(_, u)| boarder_at(&w.units, u, team, [center.x, center.y, center.z], radius))
}

/// A step of every pad's vehicle that stands: one left long enough breaks down, credited to nobody.
pub(super) fn step_in(w: &mut World, dt: f64, mut services: crate::units::f3::WorldServices<'_>) {
    let second_game = w.movement.family() == bfe_family::GameFamily::Swbf2;
    for i in 0..w.fleet.scheduler.pad_clocks.len() {
        let Some(r) = w.sim.store.vehicles.slots[i].vehicle else { continue };
        let Some(v) = w.sim.store.vehicle.get(r).filter(|v| v.alive && v.dying <= 0.0) else { continue };
        let (life, max_health) = ((r, v.target_generation), v.max_health);
        let mut pad = w.fleet.scheduler.pad_clocks[i];
        // The 2004 count is the pad's own and outlasts the vehicle; the 2005 one is the vehicle's.
        if second_game && pad.life != Some(life) { pad.clock.idle = 0.0; }
        pad.life = Some(life);
        let standing = standing(w, i, r);
        if second_game && standing == Standing::Home { hand_over_in(w, i, r); }
        let breaks = pad.clock.step(standing, dt, || boarder_near(w, r));
        w.fleet.scheduler.pad_clocks[i] = pad;
        if breaks {
            let amount = share(max_health, w.fleet.scheduler.descs[i].decay_time);
            crate::units::f3_hulls::mutate_in(w, r, amount, Some(OrdnanceOwner::Null), services.reborrow());
        }
    }
}

/// In the 2005 game a vehicle still standing at a post another side took, and that this side's pad makes too,
/// counts as made for the new side from then on.
fn hand_over_in(w: &mut World, i: usize, r: Ref<Vehicle>) {
    let Some(team) = w.fleet.scheduler.pad_posts[i].and_then(|p| w.sim.store.post.get(p)).map(|p| p.team) else { return };
    let v = w.sim.store.vehicle.get_mut(r).expect("a pad's vehicle");
    if !v.neutral_empty || v.pad_team == Some(team) { return; }
    v.pad_team = Some(team);
    mark_changed_in(&mut w.fleet, r);
}

/// Admission puts out vehicles for the sides the map itself gives the posts. Once a 2005 mission's script has given
/// them out, the pads of another side's posts start afresh.
pub(super) fn take_back_in(w: &mut World) {
    if std::mem::replace(&mut w.fleet.scheduler.pads_ready, true) || w.event_rules().is_none() { return; }
    for i in 0..w.fleet.scheduler.pad_posts.len() {
        let Some(post) = w.fleet.scheduler.pad_posts[i].and_then(|p| w.sim.store.post.get(p)) else { continue };
        let owner = if post.active { post.team } else { 0.0 };
        let Some(r) = w.sim.store.vehicles.slots[i].vehicle else { continue };
        let Some(v) = w.sim.store.vehicle.get_mut(r).filter(|v| v.alive && !crewed(v) && v.pad_team != Some(owner)) else { continue };
        (v.alive, v.visible) = (false, false);
        let (body, target) = (v.body.slot, v.target_id as u32);
        JsWorld::new_in(w, u32::MAX).enable_body(body, false);
        w.sim.store.vehicles.slots[i].remaining = 0.0;
        mark_changed_in(&mut w.fleet, r);
        if crate::units::f3::active_in(&w.units) { crate::units::f3_hulls::refresh_in(w, target); }
        crate::battle::f4_tail::refresh_mobile_views_in(w);
    }
}

/// Whether pad `i`'s post changed hands since the pad last looked: its next vehicle's time starts afresh. A post
/// out of the battle is nobody's.
pub(super) fn post_changed_in(w: &mut World, i: usize) -> bool {
    let Some(&Some(post)) = w.fleet.scheduler.pad_posts.get(i) else { return false };
    let owner = w.sim.store.post.get(post).filter(|p| p.active).map_or(0.0, |p| p.team);
    w.fleet.scheduler.pad_clocks[i].owner.replace(owner).is_some_and(|last| last != owner)
}

/// The pad of vehicle `r` made one of the battle's: a post `post` by name, and what it makes for each side.
#[cfg(test)]
pub(crate) fn pad_for_test(w: &mut World, r: Ref<Vehicle>, post: Option<&str>, classes: &[(f64, &str)], decay_time: f64) {
    let names = classes.iter().map(|(team, class)| (*team, w.sim.strings.intern_str(class))).collect();
    let desc = super::super::super::spawn::SlotDesc { post: post.map(str::to_string), respawn_time: 30.0, decay_time: Some(decay_time), ..Default::default() };
    (w.fleet.scheduler.descs, w.fleet.scheduler.pad_classes) = (vec![desc], vec![names]);
    w.sim.store.vehicles.slots.truncate(1);
    w.sim.store.vehicles.slots[0].vehicle = Some(r);
    bind_pad_posts_in(w);
}

#[cfg(test)]
pub(crate) fn step_for_test(w: &mut World, dt: f64) {
    w.tick.running = true;
    crate::units::f3::with_services_in(w, |w, services| step_in(w, dt, services.expect("the unit services")));
}

/// The whole pad phase, for a battle whose pads have their vehicles out.
#[cfg(test)]
pub(crate) fn pads_for_test(w: &mut World, dt: f64) {
    w.tick.running = true;
    w.fleet.scheduler.io.resize(F2Input::WORDS, 0.0);
    crate::units::f3::with_services_in(w, |w, mut services| super::spawns_in(w, dt, services.as_mut()));
}

/// Whether pad 0 starts its next vehicle's time afresh now.
#[cfg(test)]
pub(crate) fn restarts_for_test(w: &mut World) -> bool { post_changed_in(w, 0) }
