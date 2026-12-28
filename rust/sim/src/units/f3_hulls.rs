//! Vehicles.struck/blast and Vehicle.damage share the fleet's canonical hulls.
//! Only immutable class geometry and numeric explosion bindings live here.
//! A recursive hit takes a reserved working row, commits before crew death,
//! and reloads the live result before its outer damage operation continues.
use super::f3::{self, WorldServices};
use crate::combat::impacts::{BlastPacket, HitPacket};
use crate::gen::*;
use crate::store::{Ref, StrId};
use crate::vehicles::{damage::HullDamageWorld, module::{self as fleet, f2}, Hull};
use three::{Matrix4, Vector3};
use crate::battle::rules::{awards::{Destroyed,SystemTransition},events::{Event,ObjectHandle}};

/// The weapon and credit of a round (or its own impact blast) being applied to a 2005 hull.
#[derive(Clone, Copy)]
pub(crate) struct HullFiring {
    pub weapon: crate::store::DefId,
    pub credit: crate::battle::rules::awards::Credit,
    /// When the round struck this hull's weak spot on direct impact and its own impact blast
    /// follows, finishing that hull in the blast still counts as a weak-spot Demolition kill.
    pub critical_hull: Option<Ref<Vehicle>>,
}

// Vehicle construction binds both the collision owner and its mixed-registry
// member. Lookups use those numeric slots; no class names enter a hit loop.
#[derive(Default)]
pub(super) struct Hulls {
    rows: Vec<Option<F3HullSetup>>,
    /// Model-space points by hull slot, bound once so steering never allocates a class name.
    missile_targets: Vec<Box<[[f64; 3]]>>,
    members: Vec<Option<Ref<Vehicle>>>,
    bodies: Vec<Option<Ref<Vehicle>>>,
    serial: u32,
    fact_versions: Vec<Option<u64>>,
    mission: Vec<MissionHull>,
    strikes: HullStrikes,
    /// The weapon and credit of the round or its own impact blast being applied to a hull.
    firing: Option<HullFiring>,
    /// Hull that survived a weak-spot hit from the round currently impacting, cleared when the
    /// round's own impact blast runs or when round observation ends.
    critical_hit: Option<Ref<Vehicle>>,
}

/// A round that damaged a 2005 hull, as the hit mark reads it: the tick, the hull, the life that fired it and
/// whether it landed on one of the class's weak spots (the game's critical hit).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HullStrike {
    pub tick: u32,
    pub hull: Ref<Vehicle>,
    pub source: Option<crate::units::infantry::contact::LifeId>,
    pub critical: bool,
}

/// The newest hull strikes, a bounded log each reader follows with its own cursor, as the soldiers' contacts.
#[derive(Clone, Copy, Debug, Default)]
pub struct HullStrikes {
    rows: [Option<HullStrike>; 16],
    /// How many strikes the log has taken (it stops counting at the largest u32).
    pub latest: u32,
}

impl HullStrikes {
    pub fn since(&self, cursor: u32) -> impl Iterator<Item = HullStrike> + '_ {
        let first = cursor.max(self.latest.saturating_sub(self.rows.len() as u32));
        (first..self.latest).filter_map(|i| self.rows[i as usize % self.rows.len()])
    }

    fn push(&mut self, strike: HullStrike) {
        self.rows[self.latest as usize % self.rows.len()] = Some(strike);
        self.latest = self.latest.saturating_add(1);
    }
}

impl crate::world::owner::World {
    /// The rounds that damaged 2005 hulls lately (none in a 2004 battle).
    pub fn hull_strikes(&self) -> Option<&HullStrikes> {
        self.units.hulls.as_ref().map(|hulls| &hulls.strikes)
    }
}

#[derive(Clone, Debug, Default)]
struct MissionHull {
    kind:u8,
    eligible_when_empty: bool,
    death:Option<Event>,
}
fn binding(hulls: &Hulls, r: Ref<Vehicle>) -> &F3HullSetup {
    hulls.rows[r.slot as usize].as_ref().filter(|row| row.hull == r).expect("prepared hull combat")
}
/// Each prepared hull's class explosions (`vehicle.def.explosion` and
/// `finalExplosion || explosion`), by hull.
pub(crate) fn hull_explosions_in(units: &super::owner::Units, mut each: impl FnMut(Ref<Vehicle>, Option<u32>, Option<u32>)) {
    let Some(hulls) = units.hulls.as_ref() else { return };
    for row in hulls.rows.iter().flatten() {
        each(row.hull, row.explosion, row.final_explosion);
    }
}
// Vehicles.variant supplies this row only after the ordinary fleet adopted
// the object. Its member is already in Units' shared insertion sequence.
// Body and member reverse indices grow here, never during a blast traversal.

pub fn f3_hull_in(world_ctx: &mut crate::world::owner::World) {
    let (row, heap) = world_ctx.sim.calls.args();
    let input = F3HullSetup::take(row, heap);
    let v = world_ctx.sim.store.vehicle.get(input.hull).expect("adopted fleet hull");
    let body = v.body;
    let name = String::from_utf16_lossy(world_ctx.sim.strings.units(v.name));
    let targets = world_ctx.fleet.parity_class(&name).map_or(&[][..], |class| class.targets.as_slice());
    let id = input.member.map(super::registry::target_id).map(|id| id as usize);
    let all = world_ctx.units.hulls.get_or_insert_with(Hulls::default);
    all.rows.resize_with(all.rows.len().max(input.hull.slot as usize + 1), || None);
    all.fact_versions.resize(all.rows.len(), None);
    all.fact_versions[input.hull.slot as usize] = None;
    if let Some(id) = id { all.members.resize(all.members.len().max(id + 1), None); }
    all.bodies.resize(all.bodies.len().max(body.slot as usize + 1), None);
    if let Some(id) = id { all.members[id] = Some(input.hull); }
    all.bodies[body.slot as usize] = Some(input.hull);
    let slot = input.hull.slot as usize;
    all.missile_targets.resize_with(all.rows.len(), Box::default);
    all.missile_targets[slot] = targets.into();
    if world_ctx.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) {
        all.mission.resize_with(all.rows.len(), MissionHull::default);
        all.mission[slot] = MissionHull::default();
    }
    all.rows[slot] = Some(input);
    // Traps may have been prepared before this variant existed. Fleet birth
    // reserves their victim snapshots too, rather than growing them on crush.
    crate::battle::f4::live_in(&mut world_ctx.battle).prepare_hulls(all.rows.len());
    // The first native sensor may run before the first fleet update.
    if let Some(id) = id { refresh_in(world_ctx, id as u32); }
    f3::reserve_registry_in(world_ctx);
}

// CollisionWorld assigns polygon ranges by construction order, independently
// of private kernel slots. Prepared hulls consume their range only on birth.
pub(crate) fn body_serial_in(units: &mut super::owner::Units, serial: u32) { units.hulls.get_or_insert_with(Hulls::default).serial = serial; }
pub(crate) fn prepared_count_in(units: &super::owner::Units) -> usize { units.hulls.as_ref().expect("prepared unit service").rows.iter().flatten().filter(|r| r.member.is_none()).count() }
/// Hulls that take their registry ids later, when they are born.
pub(crate) fn unborn_in(units: &super::owner::Units) -> usize { units.hulls.as_ref().map_or(0, |_| prepared_count_in(units)) }
pub(crate) fn reserve_members_in(units: &mut super::owner::Units, count: usize) {
    let hulls = units.hulls.get_or_insert_with(Hulls::default);
    hulls.members.resize(hulls.members.len().max(count), None);
}

// Vehicles.variant appends one mixed target at the reached spawn slot. This
// keeps equal-distance ties and ids unchanged when a soldier was added first.
pub(crate) fn activate_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, index: usize) {
    let id = world_ctx.sim.store.units.add(|id| Member::VehicleTarget(Ref::new(id,0)));
    let member = Member::VehicleTarget(Ref::new(id,0));
    let key = world_ctx.sim.strings.intern_str(&format!("v{id}"));
    let all = world_ctx.units.hulls.get_or_insert_with(Hulls::default);
    let row = all.rows[r.slot as usize].as_mut().expect("prepared hull combat");
    assert!(row.member.is_none());
    row.member = Some(member); row.key = key;
    all.members[id as usize] = Some(r);
    all.serial += 1;
    let serial = all.serial;
    let v = world_ctx.sim.store.vehicle.get_mut(r).unwrap();
    v.target_id = id as f64;
    let body = v.body;
    // The fleet's collision view and the kernel's state are two owners of
    // this world: borrow both, never a process-global state.
    let collision = world_ctx.fleet.collision.as_mut().expect("prepared fleet collision");
    let state = &mut world_ctx.collision.state;
    let kernel = collision.kernel_slot(body.slot).expect("prepared hull body");
    let world = &mut state.worlds[collision.world];
    let at = world.prepared.iter().position(|&slot| slot as usize == kernel).expect("inactive body");
    world.prepared.remove(at);
    world.order.push(kernel as u32); world.version += 1;
    state.bodies[kernel].offset = serial as f64 * 0x1000000 as f64;
    collision.enable_body_in(state,world_ctx.movement.flags_mut(),body.slot,false).expect("activated body place");
    F3HullBirth {hull:r,member_id:id,index:index as u32,body_serial:serial}.emit(&mut world_ctx.sim.events);
    refresh_in(world_ctx, id);
}

/// VehicleTarget.team reads the first occupant before the hull's base team.
/// This target team differs from the team Vehicles.blast uses for damage.
fn target_team_in(sim: &crate::abi::Sim, v: &Vehicle) -> f64 {
    for seat in &v.seats {
        if let Some(lease) = seat.lease.and_then(|r| sim.store.seat_lease.get(r)) {
            return lease.team;
        }
    }
    v.team.unwrap_or(0.0)
}
/// VehicleTarget.sphere/aimPoint use the current physics matrix. Refresh only
/// when a native reader asks, so late seat changes cannot leave stale teams.
/// F2's revision changes at physics stores and seat/damage commands. Repeated
/// facts/aim/LOS reads of that same revision share its prepared target row.
pub(crate) fn refresh_in(world_ctx: &mut crate::world::owner::World, id: u32) {
    let Some(r) = world_ctx.units.hulls.get_or_insert_with(Hulls::default).members.get(id as usize).copied().flatten() else { return };
    let revision = f2::revision_in(world_ctx, r);
    if world_ctx.units.hulls.get_or_insert_with(Hulls::default).fact_versions[r.slot as usize] == Some(revision) { return; }
    let Some(v) = world_ctx.sim.store.vehicle.get(r) else { return };
    let row = binding(world_ctx.units.hulls.get_or_insert_with(Hulls::default), r);
    let mut matrix = Matrix4::default();
    matrix.elements = v.matrix;
    let mut center = vec(v.center);
    center.apply_matrix4(&matrix);
    // lockSpan uses the collision box, whereas broadphase queries use the
    // bound radius. Neither reader needs a JS root or a posed scene node.
    let fact = F3PropFact {
        id, alive: v.alive, dead: !v.alive, team: target_team_in(&world_ctx.sim, v), health: v.health,
        category: row.category, kind: row.kind, position: v.position, velocity: v.velocity,
        bounds: Bounds { center: array(center), radius: v.bound_radius }, aim: array(center),
        life: v.target_generation, body: Some(v.body),
        r#box: Some(F3TargetBox { min: v.bounds_min, max: v.bounds_max, matrix: v.matrix }),
        ..Default::default()
    };
    f3::prepare_prop_target_in(&mut world_ctx.units, fact);
    world_ctx.units.hulls.get_or_insert_with(Hulls::default).fact_versions[r.slot as usize] = Some(revision);
}
// VehicleTarget keeps its native hull identity independently of registry id.
// Only a matching prepared member can resolve through this reverse index.
pub(crate) fn matches_binding_in(world_ctx: &mut crate::world::owner::World, reference:Ref<Vehicle>,member:Option<Member>)->bool {
    world_ctx.units.hulls.get_or_insert_with(Hulls::default).rows.get(reference.slot as usize).and_then(Option::as_ref)
        .is_some_and(|row|row.hull==reference&&row.member==member&&world_ctx.sim.store.vehicle.contains(reference))
}
pub(crate) fn member_in(units: &super::owner::Units, r: Ref<Vehicle>) -> Member { binding(units.hulls.as_ref().expect("prepared unit service"), r).member.expect("active hull member") }
pub(crate) fn for_member_in(world_ctx: &mut crate::world::owner::World, member: Member) -> Option<Ref<Vehicle>> {
    let r = world_ctx.units.hulls.get_or_insert_with(Hulls::default).members.get(super::registry::target_id(member) as usize).copied().flatten()?;
    let row = world_ctx.units.hulls.get_or_insert_with(Hulls::default).rows.get(r.slot as usize)?.as_ref().filter(|row|row.hull==r)?;
    (row.member == Some(member) && world_ctx.sim.store.vehicle.contains(r)).then_some(r)
}
/// Capture awards need current hull facts while the tail lends Store to its
/// native services. Validate the retained reverse index before reading it.
pub(crate) fn battle_member_in(units: &mut super::owner::Units, s: &Store, key: Member) -> Option<crate::battle::world::Member> {
    let r = units.hulls.get_or_insert_with(Hulls::default).members.get(super::registry::target_id(key) as usize).copied().flatten()?;
    let row = units.hulls.get_or_insert_with(Hulls::default).rows.get(r.slot as usize)?.as_ref().filter(|row|row.hull==r)?;
    if row.member != Some(key) { return None; }
    let v = s.vehicle.get(r)?;
    Some(crate::battle::world::Member { alive: v.alive, position: v.position, ..Default::default() })

}
/// The life of the hull registered as `id`, while it lives.
pub(crate) fn living_in(units: &super::owner::Units, s: &Store, id: u32) -> Option<f64> {
    let r = (*units.hulls.as_ref()?.members.get(id as usize)?)?;
    s.vehicle.get(r).filter(|v| v.alive).map(|v| v.target_generation)
}
// repairLockKey is a hull's stable registry target id, independent of its life or pad slot.
pub(crate) fn lock_key_in(units: &super::owner::Units, r: Ref<Vehicle>) -> StrId { binding(units.hulls.as_ref().expect("prepared unit service"), r).key }
pub(crate) fn count_in(sim: &crate::abi::Sim) -> usize { sim.store.vehicles.vehicles.len() }
pub(crate) fn reference_in(sim: &crate::abi::Sim, index: usize) -> Ref<Vehicle> { sim.store.vehicles.vehicles[index] }
pub(crate) fn repairable_in(units: &super::owner::Units, r: Ref<Vehicle>) -> bool { binding(units.hulls.as_ref().expect("prepared unit service"), r).health == 3 }
pub(crate) fn health_scale_in(units: &super::owner::Units, r: Ref<Vehicle>) -> u32 { binding(units.hulls.as_ref().expect("prepared unit service"), r).health }
/// A hull's kind of health (0 person, 1 animal, 2 droid, 3 vehicle, 4 building), when the battle prepared its combat.
pub(crate) fn health_kind_in(units: &super::owner::Units, r: Ref<Vehicle>) -> Option<u32> {
    units.hulls.as_ref()?.rows.get(r.slot as usize)?.as_ref().filter(|row| row.hull == r).map(|row| row.health)
}
pub(crate) fn body_index_in(world_ctx: &mut crate::world::owner::World, body: Ref<Body>) -> Option<usize> {
    let r = world_ctx.units.hulls.get_or_insert_with(Hulls::default).bodies.get(body.slot as usize).copied().flatten()?;
    if !world_ctx.sim.store.vehicle.get(r).is_some_and(|v| v.body == body) { return None; }
    world_ctx.sim.store.vehicles.vehicles.iter().position(|&v| v == r)
}

/// The hull whose collision body this is, whether anyone rides it or not.
pub(crate) fn hull_of_in(world_ctx: &mut crate::world::owner::World, body: Ref<Body>) -> Option<Ref<Vehicle>> {
    let r = world_ctx.units.hulls.as_ref()?.bodies.get(body.slot as usize).copied().flatten()?;
    (world_ctx.sim.store.vehicle.get(r)?.body == body).then_some(r)
}

/// OrdnanceWorld.riderMount resolves the collision owner without a facade.
/// Only an occupied animal exposes riders through its hull's collision shape.
pub(crate) fn rider_mount_in(world_ctx: &mut crate::world::owner::World, body: Ref<Body>) -> Option<crate::ordnance::world::RiderMount> {
    let r=world_ctx.units.hulls.get_or_insert_with(Hulls::default).bodies.get(body.slot as usize).copied().flatten()?;
    let hull=world_ctx.sim.store.vehicle.get(r)?;
    if hull.body!=body || !f2::live_seats::animal_in(&mut world_ctx.fleet, r) ||
        !hull.seats.iter().any(|seat|seat.lease.is_some()) {return None;}
    Some(crate::ordnance::world::RiderMount {vehicle:r,bound_radius:hull.bound_radius,body:crate::store::Nullable::Value(body)})
}

/// Vehicle.damage/setHealth can be entered by hits, repair and native physics.
/// A working row comes from F2's retained pool rather than cloning its class.
pub(crate) fn mutate_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, value: f64, attacker: Option<OrdnanceOwner>, services: WorldServices<'_>) {
    if attacker.is_some() {
        if value.is_nan() || value == f64::NEG_INFINITY {
            world_ctx.record_fault(crate::world::owner::FaultKind::Damage, "non-finite vehicle damage");
            return;
        }
        if value <= 0.0 {
            return;
        }
    } else if !value.is_finite() {
        world_ctx.record_fault(crate::world::owner::FaultKind::Health, "non-finite vehicle health");
        return;
    }
    let index = world_ctx.sim.store.vehicles.vehicles.iter().position(|&v| v == r).expect("ordered fleet hull");
    let mut hull = f2::take_hull_in(world_ctx, r, index);
    // The retained spare may last have served a ground-only read. Preserve
    // flight state too before the common store writes this incoming hit.
    if hull.flying { fleet::read_flight_in(world_ctx, &mut hull); }
    let mut world = HullDamage::new(world_ctx, r, services);
    if let Some(attacker) = attacker { hull.damage(&mut world, value, attacker); }
    else { hull.set_health(&mut world, value); }
    // The solver can reload after a nested death. Store that final result,
    // not the row sampled before its onDamaged or crew hooks.
    fleet::store_hull_in(world_ctx, &hull);
    f2::recycle_in(world_ctx, hull);
}
/// Vehicles.struck accepts only the actual hull collision owner. A stale body
/// reference must not redirect a projectile to a recycled vehicle slot.
pub(crate) fn struck_in(world_ctx: &mut crate::world::owner::World, body: Ref<Body>, packet: HitPacket, owner: OrdnanceOwner,
    point: Option<Vector3>, services: WorldServices<'_>) -> bool {
    let Some(r) = world_ctx.units.hulls.get_or_insert_with(Hulls::default).bodies.get(body.slot as usize).copied().flatten() else { return false };
    let Some(v) = world_ctx.sim.store.vehicle.get(r).filter(|v| v.body == body) else { return false };
    // Vehicles.struck multiplies the authored health scale before friendly
    // fire. Keep that order even when either factor happens to be zero.
    let typed = packet.scales[binding(world_ctx.units.hulls.get_or_insert_with(Hulls::default), r).health as usize];
    let (team, human, _) = crate::combat::live::owner_facts_in(&world_ctx.sim, &mut world_ctx.units, owner);
    let scale = crate::combat::impacts::team_damage(team, human, v.team.unwrap_or(0.0), false, f3::friendly_fire_in(&world_ctx.units));
    let spot = point.map_or(1.0, |point| weak_spot(world_ctx, v, &point));
    let (was_alive, before, hull_team) = (v.alive, v.health, v.team);
    let amount = packet.damage * typed * scale * spot;
    if !amount.is_finite() {
        world_ctx.record_fault(crate::world::owner::FaultKind::Damage, "non-finite vehicle strike damage");
        return false;
    }
    // Take `firing` before `mutate_in` so any nested wreck explosion sees None and can never
    // credit a second hull to the launching weapon.
    let firing = world_ctx.units.hulls.as_mut().and_then(|hulls| hulls.firing.take());
    mutate_in(world_ctx, r, amount, Some(owner), services);
    let hurt = was_alive && world_ctx.sim.store.vehicle.get(r).is_none_or(|v| v.health < before);
    if world_ctx.movement.family() == bfe_family::GameFamily::Swbf2 {
        strike_in(world_ctx, r, owner, before, spot > 1.0);
        // The round that destroyed the hull: its weapon's medal counts the kill (Demolition).
        let destroyed = before > 0.0 && world_ctx.sim.store.vehicle.get(r).is_none_or(|v| !v.alive || v.health <= 0.0 || v.health.is_nan());
        if let (true, Some(f), Some(team)) = (destroyed, firing, hull_team) {
            crate::battle::rules::awards::credit_vehicle_medal(world_ctx, f.credit, team as i32, f.weapon, spot > 1.0);
        } else if !destroyed && spot > 1.0 && firing.is_some() {
            if let Some(hulls) = world_ctx.units.hulls.as_mut() {
                hulls.critical_hit = Some(r);
            }
        }
    }
    hurt
}

/// The weapon and credit of the round or its own impact blast that follows (None after it).
pub(crate) fn set_firing(world_ctx: &mut crate::world::owner::World, firing: Option<HullFiring>) {
    if let Some(hulls) = world_ctx.units.hulls.as_mut() {
        hulls.firing = firing;
    } else if firing.is_some() {
        world_ctx.units.hulls.get_or_insert_with(Hulls::default).firing = firing;
    }
}

/// Take the hull that survived a weak-spot hit from the round currently impacting.
pub(crate) fn take_critical_hit(world_ctx: &mut crate::world::owner::World) -> Option<Ref<Vehicle>> {
    world_ctx.units.hulls.as_mut().and_then(|hulls| hulls.critical_hit.take())
}

/// Logs a round that took health from a 2005 hull for the hit mark: critical when it struck a weak spot.
fn strike_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, owner: OrdnanceOwner, before: f64, critical: bool) {
    let Some(tick) = world_ctx.units.infantry.as_ref().map(|infantry| infantry.tick) else { return };
    let took = match world_ctx.sim.store.vehicle.get(r) {
        Some(v) => v.health < before,
        None => false,
    };
    if !took {
        return;
    }
    let source = crate::units::infantry::contact::source(world_ctx, owner);
    world_ctx.units.hulls.get_or_insert_with(Hulls::default).strikes.push(HullStrike { tick, hull: r, source, critical });
}

/// The scale a round striking a 2005 hull at `point` deals by the weak spot it lands on (the class's HitLocation
/// for that collision primitive), 1 off every spot and for a hull whose class names none.
fn weak_spot(world_ctx: &crate::world::owner::World, v: &Vehicle, point: &Vector3) -> f64 {
    let name = String::from_utf16_lossy(world_ctx.sim.strings.units(v.name));
    let Some(class) = world_ctx.fleet.parity_class(&name).filter(|c| !c.hit_locations.is_empty()) else { return 1.0 };
    let mut inverse = three::Matrix4 { elements: v.matrix };
    inverse.invert();
    let mut local = *point;
    local.apply_matrix4(&inverse);
    class.hit_locations.iter().find(|spot| spot.contains(&local)).map_or(1.0, |spot| spot.scale)
}
/// The part of a hull most nearly ahead of the missile, if the class marks any.
pub(crate) fn target_part_in(world_ctx: &crate::world::owner::World, r: Ref<Vehicle>, from: [f64; 3], heading: [f64; 3]) -> Option<[f64; 3]> {
    let targets = world_ctx.units.hulls.as_ref()?.missile_targets.get(r.slot as usize)?;
    if targets.is_empty() { return None; }
    let v = world_ctx.sim.store.vehicle.get(r)?;
    nearest_ahead(targets, &Matrix4 { elements: v.matrix }, from, heading)
}

fn nearest_ahead(targets: &[[f64; 3]], hull: &Matrix4, from: [f64; 3], heading: [f64; 3]) -> Option<[f64; 3]> {
    let (from, mut heading) = (vec(from), vec(heading));
    heading.normalize();
    let mut best: Option<([f64; 3], f64)> = None;
    for &target in targets {
        let mut point = vec(target);
        point.apply_matrix4(hull);
        let mut to = point;
        to.sub(&from);
        // Even finite coordinates from an add-on can overflow the transform or distance.
        if !to.length_sq().is_finite() { continue; }
        to.normalize();
        let ahead = to.dot(&heading);
        if best.is_none_or(|(_, most)| ahead > most) {
            best = Some((array(point), ahead));
        }
    }
    best.map(|(point, _)| point)
}
/// Vehicle.blastSphere keeps the authored model sphere, widened by the box.
/// Its center follows the current matrix, including a destroyed walker's lean.
pub(crate) fn sphere_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, blast: bool) -> (Vector3, f64) {
    let v = world_ctx.sim.store.vehicle.get(r).expect("fleet sphere");
    let row = binding(world_ctx.units.hulls.get_or_insert_with(Hulls::default), r);
    let mut matrix = Matrix4::default();
    matrix.elements = v.matrix;
    let mut center = vec(if blast { row.blast_center } else { v.center });
    center.apply_matrix4(&matrix);
    (center, if blast { row.blast_radius } else { v8math::max(v.size[0], v.size[2]) * 0.5 })
}
/// Vehicles.blast revisits the live fleet length after each immediate death.
/// A hull shields neither itself nor another hull: LOS tests statics only.
pub(crate) fn blast_in(world_ctx: &mut crate::world::owner::World, packet: BlastPacket, at: Vector3, owner: OrdnanceOwner, mut services: WorldServices<'_>) {
    // Take `firing` once before the loop so any nested wreck explosion inside `mutate_in`
    // sees None and can never credit a second hull to the launching weapon.
    let firing = world_ctx.units.hulls.as_mut().and_then(|hulls| hulls.firing.take());
    let mut index = 0;
    while index < count_in(&world_ctx.sim) {
        let r = reference_in(&world_ctx.sim, index);
        index += 1;
        let v = world_ctx.sim.store.vehicle.get(r).expect("blast hull");
        if !v.alive { continue; }
        let (body, target_team, before, hull_team) = (v.body, v.team.unwrap_or(0.0), v.health, v.team);
        let (center, radius) = sphere_in(world_ctx, r, true);
        // blastDistance deliberately subtracts half the radius, without a
        // clamp at zero. A source inside the hull keeps that negative value.
        let distance = crate::ordnance::blast_distance(array(at), array(center), radius);
        let typed = packet.hit.scales[binding(world_ctx.units.hulls.get_or_insert_with(Hulls::default), r).health as usize];
        let damage = packet.hit.damage * crate::ordnance::defs::falloff(distance, packet.inner, packet.outer) * typed;
        if !damage.is_finite() {
            world_ctx.record_fault(crate::world::owner::FaultKind::Damage, "non-finite vehicle blast damage");
            continue;
        }
        if !(damage > 0.0) { continue; }
        let world = f3::collision_world_in(&world_ctx.units);
        if super::native::blast_sight_blocked_in(world_ctx, world, array(at), array(center), Some(body)) { continue; }
        let (team, human, _) = crate::combat::live::owner_facts_in(&world_ctx.sim, &mut world_ctx.units, owner);
        // An earlier death can change an owner's current team. Sample it
        // per reached hull, as Game.teamDamage does in the live JS loop.
        let scale = crate::combat::impacts::team_damage(team, human, target_team, false, f3::friendly_fire_in(&world_ctx.units));
        let amount = damage * scale;
        if !amount.is_finite() {
            world_ctx.record_fault(crate::world::owner::FaultKind::Damage, "non-finite scaled vehicle blast damage");
            continue;
        }
        mutate_in(world_ctx, r, amount, Some(owner), services.reborrow());
        if world_ctx.movement.family() == bfe_family::GameFamily::Swbf2 {
            let destroyed = before > 0.0 && world_ctx.sim.store.vehicle.get(r).is_none_or(|v| !v.alive || v.health <= 0.0 || v.health.is_nan());
            if let (true, Some(f), Some(team)) = (destroyed, firing, hull_team) {
                crate::battle::rules::awards::credit_vehicle_medal(world_ctx, f.credit, team as i32, f.weapon, f.critical_hull == Some(r));
            }
        }
    }
}

/// Vehicle's damage hooks preserve the original commit/resume slots. Crew
/// deaths and class explosions use the caller's existing world-service borrow;
/// the only synchronous foreign leaf updates Character achievement credit.
pub(crate) struct HullDamage<'w, 'a> {
    w: &'w mut crate::world::owner::World,
    pub services: WorldServices<'a>,
    pub hull: Ref<Vehicle>,
}
impl<'w, 'a> HullDamage<'w, 'a> {
    pub(crate) fn new(w: &'w mut crate::world::owner::World, hull: Ref<Vehicle>, services: WorldServices<'a>) -> Self { Self { w, hull, services } }
}
impl HullDamageWorld for HullDamage<'_, '_> {
    fn commit_hull(&mut self, hull: &Hull) { fleet::store_hull_in(self.w, hull); }
    fn resume_hull(&mut self, hull: &mut Hull) {
        // A nested crew death may have exploded back through this hull.
        // Its committed canonical row takes precedence over our old copy.
        let v = self.w.sim.store.vehicle.get(hull.id).expect("damaged hull");
        hull.load(v);
        if hull.flying { fleet::read_flight_in(self.w, hull); }
    }
    fn damaged_hull(&mut self, index: usize, amount: f64, attacker: &OrdnanceOwner) {
        // Vehicle.onDamaged is a notice. Its sampled values stay before the
        // later destruction and class-blast records in the shared stream.
        let r=reference_in(&self.w.sim,index);
        if self.w.battle.rule_events.as_ref().is_some_and(|q|q.mission_events()) {
            let event=mission_hull_event(self.w,r,SystemTransition::Damage,*attacker);
            self.w.battle.rule_events.as_mut().unwrap().push(event);
        }
        notice_in(self.w, r, F3HullEvent::Damaged, amount, *attacker);
    }
    fn set_damage_body(&mut self, body: u32, enabled: bool) {
        if let Some(collision) = self.w.fleet.collision.as_mut() {
            collision.enable_body_in(&self.w.collision.state, self.w.movement.flags_mut(), body, enabled);
        }
    }
    fn start_respawn(&mut self, index: usize) { f2::respawn_clock_in(self.w, index); }
    fn destroy_hull_crew(&mut self, index: usize) {
        if self.w.battle.rule_events.as_ref().is_some_and(|q|q.mission_events()) {
            let v=self.w.sim.store.vehicle.get(self.hull).expect("admitted hull");
            let event=mission_hull_event(self.w,self.hull,SystemTransition::Kill,v.last_attacker);
            self.w.units.hulls.as_mut().unwrap().mission[self.hull.slot as usize].death=Some(event);
        }
        f2::live_seats::destroyed_with_in(self.w,index,Some(self.services.reborrow()));
    }
    fn destroyed_hull(&mut self, index: usize) {
        let r = reference_in(&self.w.sim, index);
        let owner = self.w.sim.store.vehicle.get(r).expect("destroyed hull").last_attacker;
        let (_, _, attacker) = crate::combat::live::owner_facts_in(&self.w.sim, &mut self.w.units, owner);
        let character = match attacker {
            Attacker::Unit(r) => self.w.sim.store.unit.get(r).and_then(|u| u.character),
            Attacker::Player => self.w.sim.store.unit.get(f3::viewpoint_in(&self.w.units)).and_then(|u| u.character),
            Attacker::OwnerSnapshot(r) => self.w.sim.store.owner_snapshot.get(r).and_then(|o| o.character),
            _ => None,
        };
        if crate::battle::f4_core::active_in(&mut self.w.battle) {
            if self.w.battle.rule_events.as_ref().is_some_and(|q|q.mission_events()) {
                let event=self.w.units.hulls.as_mut().unwrap().mission[r.slot as usize].death.take()
                    .unwrap_or_else(||mission_hull_event(self.w,r,SystemTransition::Kill,owner));
                self.w.battle.rule_events.as_mut().unwrap().push(event);
                crate::battle::f4_core::achievement_in(self.w,character,F4CommandOp::VehicleDestroyed);
            } else {
                crate::battle::f4_core::hull_killed(self.w,r,character);
            }
        } else if let Some(character) = character {
            // Game.vehicleDestroyed updates an achievement immediately.
            // It sees committed mirrors but cannot call damage or a solver.
            f3::foreign_barrier_in(self.w);
            import_f3_hull_credit(&F3HullCredit { character });
        }
    }
    fn release_hull_crew(&mut self, index: usize) { f2::live_seats::release_with_in(self.w, index, Some(self.services.reborrow())); }
    fn explode_hull(&mut self, index: usize, final_explosion: bool, at: &Vector3) {
        let r = reference_in(&self.w.sim, index);
        let row = binding(self.w.units.hulls.get_or_insert_with(Hulls::default), r);
        let definition = if final_explosion { row.final_explosion } else { row.explosion };
        if let Some(definition) = definition {
            // Wreck blasts credit the hull object, independently of the
            // attacker credited for destroying it or killing its crew.
            crate::combat::live::blast_in(self.w, crate::store::DefId(definition), array(*at), OrdnanceOwner::Vehicle(r), Some(self.services.reborrow()));
        }
    }
    fn hull_effect(&mut self, name: &str, at: &Vector3) {
        // Vehicle.setHealth has one fallback effect when no class blast exists.
        assert_eq!(name, "explosion");
        let v = self.w.sim.store.vehicle.get(self.hull).expect("hull effect");
        F3HullNotice { hull:self.hull, life:v.target_generation, event: F3HullEvent::ExplosionEffect,
            position: array(*at), ..Default::default() }.emit(&mut self.w.sim.events);
    }
}
fn notice_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, event: F3HullEvent, amount: f64, attacker: OrdnanceOwner) {
    let v = world_ctx.sim.store.vehicle.get(r).expect("hull notice");
    let (attacker_team, _, _) = crate::combat::live::owner_facts_in(&world_ctx.sim, &mut world_ctx.units, attacker);
    // The damage journal resolves the literal player before refOf. Blast
    // launch metadata intentionally keeps its separate no-reference rule.
    let owner = match attacker { OrdnanceOwner::Player => OrdnanceOwner::Unit(f3::viewpoint_in(&world_ctx.units)), _ => attacker };
    let source = crate::combat::live::owner_reference_in(&world_ctx.sim.store, owner);
    let has_attacker_ref = source.is_some();
    F3HullNotice {
        hull:r, event, life:v.target_generation, amount, attacker, position:v.position,
        team:v.team.unwrap_or(0.0), attacker_ref:source.unwrap_or_default(),
        has_attacker_ref, attacker_team,
    }.emit(&mut world_ctx.sim.events);
}
fn vec(a: [f64; 3]) -> Vector3 { Vector3::new(a[0], a[1], a[2]) }
fn array(v: Vector3) -> [f64; 3] { [v.x, v.y, v.z] }




pub(crate) fn digest_mission(units:&super::owner::Units,h:&mut crate::battle::script::state::MissionDigest) {
    if let Some(hulls)=&units.hulls { h.field(&hulls.mission); }
}

pub(crate) fn prepare_mission(units:&mut super::owner::Units) {
    if let Some(hulls)=&mut units.hulls {hulls.mission.resize_with(hulls.rows.len(),MissionHull::default);}
}

impl crate::world::owner::World {
    fn mission_hull_mut(&mut self, vehicle: Ref<Vehicle>) -> crate::battle::rules::objects::RuleResult<&mut MissionHull> {
        use crate::battle::rules::objects::RuleError;
        if !self.battle.rule_events.as_ref().is_some_and(|q|q.mission_events()) {return Err(RuleError::NotAvailable);}
        if !self.sim.store.vehicle.contains(vehicle) {return Err(RuleError::StaleHandle);}
        let hulls = self.units.hulls.as_mut().ok_or(RuleError::NotAvailable)?;
        let slot = vehicle.slot as usize;
        if hulls.rows.get(slot).and_then(Option::as_ref).is_none_or(|row| row.hull != vehicle) {
            return Err(RuleError::NotAvailable);
        }
        hulls.mission.get_mut(slot).ok_or(RuleError::NotAvailable)
    }
    /// Classify an admitted fleet variant for occupied-craft scoring.
    pub fn set_mission_vehicle_kind(&mut self,vehicle:Ref<Vehicle>,kind:u8)->crate::battle::rules::objects::RuleResult<()> {
        self.mission_hull_mut(vehicle)?.kind = kind;
        Ok(())
    }
    /// Mark a fleet variant whose destruction awards an enemy point even with no seat occupied.
    pub fn set_mission_empty_vehicle_eligible(&mut self, vehicle: Ref<Vehicle>, eligible: bool) -> crate::battle::rules::objects::RuleResult<()> {
        self.mission_hull_mut(vehicle)?.eligible_when_empty = eligible;
        Ok(())
    }
}
pub(super) fn mission_hull_event(w:&crate::world::owner::World,vehicle:Ref<Vehicle>,transition:SystemTransition,owner:OrdnanceOwner)->Event {
    let s=&w.sim.store;
    let v=s.vehicle.get(vehicle).expect("admitted hull");
    let attacker=match owner {
        OrdnanceOwner::Null=>Attacker::Null, OrdnanceOwner::Player=>Attacker::Player,
        OrdnanceOwner::Unit(r)=>Attacker::Unit(r), OrdnanceOwner::Vehicle(r)=>Attacker::Vehicle(r),
        OrdnanceOwner::OwnerSnapshot(r)=>Attacker::OwnerSnapshot(r),
    };
    let credit=w.mission_credit(attacker);
    let kind=|r:Ref<Vehicle>| w.units.hulls.as_ref().and_then(|h|h.mission.get(r.slot as usize)).map_or(0,|h|h.kind);
    let killer_vehicle=match owner {
        OrdnanceOwner::Vehicle(r)=>Some(r),
        _=>credit.and_then(|c|s.character.get(c.character?)?.unit).and_then(|r|s.unit.get(r)?.seat).and_then(|r|s.seat_lease.get(r)?.vehicle),
    };
    let occupied=v.seats.iter().any(|seat|seat.lease.and_then(|r|s.seat_lease.get(r)).is_some());
    let destroyed = if occupied {
        Destroyed::OccupiedVehicle { victim_kind: kind(vehicle), killer_kind: killer_vehicle.map_or(0, kind) }
    } else if w.units.hulls.as_ref().and_then(|h| h.mission.get(vehicle.slot as usize)).is_some_and(|h| h.eligible_when_empty) {
        Destroyed::EligibleEmptyVehicle
    } else {
        Destroyed::Other
    };
    Event::MissionObject {object:ObjectHandle::Vehicle{vehicle,life:v.target_generation},transition,team:target_team_in(&w.sim,v) as i32,
        kind:destroyed,credit,absorbed:0.0}
}
pub(crate) fn mission_hull_spawn(w:&mut crate::world::owner::World,r:Ref<Vehicle>) {
    let event=mission_hull_event(w,r,SystemTransition::Respawn,OrdnanceOwner::Null);
    w.battle.rule_events.as_mut().unwrap().push(event);
}

#[cfg(test)]
mod strike_tests {
    use super::*;

    // Invented strikes: the log keeps the newest sixteen, a reader's cursor skips what it has seen, and a reader that
    // fell behind gets only what the log still holds.
    #[test]
    fn the_hull_strike_log_keeps_the_newest_strikes_for_each_reader() {
        let mut log = HullStrikes::default();
        let strike = |tick: u32| HullStrike { tick, hull: Ref::new(3, 1), source: None, critical: tick % 2 == 0 };
        assert_eq!(log.since(0).count(), 0);
        for tick in 1..=3 {
            log.push(strike(tick));
        }
        assert_eq!(log.since(0).map(|s| s.tick).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(log.since(2).map(|s| (s.tick, s.critical)).collect::<Vec<_>>(), [(3, false)]);
        for tick in 4..=20 {
            log.push(strike(tick));
        }
        assert_eq!(log.latest, 20);
        let held: Vec<u32> = log.since(1).map(|s| s.tick).collect();
        assert_eq!(held, (5..=20).collect::<Vec<_>>());
        assert_eq!(log.since(20).count(), 0);
    }

    #[test]
    fn a_missile_steers_for_the_marked_part_ahead_of_it() {
        // Two legs 2 m to each side of a walker that stands at x 100 and faces along x.
        let legs = [[2.0, 5.0, 0.0], [-2.0, 5.0, 0.0]];
        let mut hull = Matrix4::default();
        hull.make_rotation_y(std::f64::consts::FRAC_PI_2);
        hull.elements[12] = 100.0;
        let at = |from, heading| nearest_ahead(&legs, &hull, from, heading).unwrap();
        let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9);
        assert!(near(at([0.0, 5.0, -2.0], [120.0, 0.0, 0.0]), [100.0, 5.0, -2.0]));
        assert!(near(at([0.0, 5.0, 2.0], [120.0, 0.0, 0.0]), [100.0, 5.0, 2.0]));
        assert!(near(at([0.0, 5.0, -2.0], [120.0, 0.0, 5.0]), [100.0, 5.0, 2.0]), "it goes by the way the missile flies");
        assert_eq!(nearest_ahead(&[], &hull, [0.0; 3], [1.0, 0.0, 0.0]), None);
    }

    #[test]
    fn a_missile_skips_parts_with_unusable_coordinates() {
        let mut hull = Matrix4::default();
        hull.make_rotation_y(std::f64::consts::FRAC_PI_4);
        let parts = [[1.7e308, 0.0, 1.7e308], [0.0, 5.0, 0.0]];
        let at = |parts: &[[f64; 3]]| nearest_ahead(parts, &hull, [0.0; 3], [0.0, 1.0, 0.0]);
        assert_eq!(at(&parts), Some(parts[1]));
        assert_eq!(at(&parts[..1]), None);
    }
}
