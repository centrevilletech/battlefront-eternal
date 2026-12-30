//! LiveObjects' combat services. Prepared geometry and native
//! lifecycle effects share F4's canonical health and trap rows. Only the
//! touched prop's visibility and foreign notifications cross synchronously.
use super::f3::{self, WorldServices};
use super::f3_hulls;
use crate::battle::f4;
use crate::battle::{live, props, traps};
use crate::combat::impacts::{BlastPacket, HealthScale, HitPacket};
use crate::gen::*;
use crate::ordnance::{defs::{ExplosionDef, Field}, world::DefArg};
use crate::store::{DefId, Ref, StrId};
use three::Vector3;

// Targeting metadata names the canonical F4 row. Qualified attribution stays
// with that row after the shooter returns to its pool; prepared bounds, body
// handles and visitation order remain independent of the shooter's next life.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shields { pub current: f64, pub maximum: f64, pub recharge: f64 }

struct Entry {
    shields: Shields,
    target: RepairTarget,
    member: Option<Member>,
    lock_key: StrId,
    collidable: bool,
    unrepairable: bool,
    settings: props::Settings,
    owner: F4Handle,
    geometry_state: props::State,
    team: f64,
    target_team: f64,
    self_piloted: bool,
    gunner: Option<Ref<Unit>>,
    bodies: [Option<Ref<Body>>; 3],
    explosion: Option<DefId>,
    /// Its blast is being applied now.
    exploding: bool,
    // Trap.sphere always observes the build pad, including while logs swing.
    trap_sphere: Option<(Vector3, f64)>,
}
/// Each building's explosion (`building.explosion`), by its index in
/// LiveObjects.buildings.
pub(crate) fn building_explosions_in(units: &super::owner::Units, mut each: impl FnMut(u32, u32)) {
    for (index, entry) in f3::props_read(units).entries.iter().enumerate() {
        if let Some(explosion) = entry.explosion {
            each(index as u32, explosion.0);
        }
    }
}
/// The index in LiveObjects.buildings of the building an F4 handle names
/// (`buildingsByKind[kind][slot]`).
pub(crate) fn building_of_in(units: &super::owner::Units, station: &F4Handle) -> Option<usize> {
    f3::props_read(units).entries.iter().position(|e| e.owner.kind == station.kind && e.owner.slot == station.slot)
}
pub(crate) fn building_owner<'a>(units: &'a super::owner::Units, store: &Store, building: Ref<Building>) -> Option<&'a F4Handle> {
    let props = f3::props_read(units);
    Some(&props.entries.get(props.index(store, RepairTarget::Building(building))?)?.owner)
}

pub(crate) fn building_member_in(units: &super::owner::Units, index: usize) -> Option<Member> {
    f3::props_read(units).entries.get(index)?.member
}

/// A building's registry target id (`building.aiTarget.id`), none for a
/// building that is no target.
pub(crate) fn building_target_id_in(units: &super::owner::Units, index: usize) -> Option<u32> {
    building_member_in(units, index).map(super::registry::target_id)
}
impl Entry {
    fn frame(&self, battle: &crate::battle::owner::BattleOwner) -> props::Building { f4::frame_in(battle, &self.owner) }
    fn attacker(&self, battle: &crate::battle::owner::BattleOwner) -> Attacker { f4::attacker_in(battle, &self.owner) }
    fn trap(&self, battle: &crate::battle::owner::BattleOwner) -> Option<traps::Trap> { f4::trap_in(battle, &self.owner) }
    fn transition(&self, store: &Store, battle: &mut crate::battle::owner::BattleOwner, apply: impl FnOnce(&mut crate::battle::owner::BattleOwner)) {
        if !battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) { apply(battle); return; }
        let before = self.frame(battle);
        let alive = before.alive() && before.health > 0.0;
        let attacker = self.attacker(battle);
        let old = self.current(battle);
        apply(battle);
        let after = self.frame(battle);
        let next = after.alive() && after.health > 0.0;
        if alive != next {
            use crate::battle::rules::awards::SystemTransition;
            let (handle, transition) = if next { (self.current(battle), SystemTransition::Respawn) } else { (old, SystemTransition::Kill) };
            self.emit(store, battle, handle, transition, if next { Attacker::Null } else { attacker }, 0.0);
        }
    }
    fn current(&self, battle: &crate::battle::owner::BattleOwner) -> F4Handle {
        let live = f4::live_ref(battle);
        if self.owner.kind == F4ObjectKind::Trap { live.traps.current(&self.owner) } else { live.buildings.current(&self.owner) }.expect("admitted building")
    }
    fn emit(&self, store: &Store, battle: &mut crate::battle::owner::BattleOwner, handle: F4Handle,
        transition: crate::battle::rules::awards::SystemTransition, attacker: Attacker, absorbed: f64) {
        use crate::battle::rules::{awards::{Credit, Destroyed}, events::{Event, ObjectHandle}};
        let credit = Credit::capture(store, crate::battle::f4_core::local_unit(battle), attacker);
        battle.rule_events.as_mut().unwrap().push(Event::MissionObject { object: ObjectHandle::Prop(handle), team: self.team as i32,
            transition, kind: if self.self_piloted {Destroyed::SelfPilotedTurret} else {Destroyed::Other}, credit, absorbed });
    }
    fn put_mission_frame(&self, store: &Store, battle: &mut crate::battle::owner::BattleOwner, frame: &props::Building) {
        self.transition(store, battle, |b| f4::put_frame_in(b, store, &self.owner, frame));
    }
    fn put_attacker(&self, battle: &mut crate::battle::owner::BattleOwner, attacker: Attacker) { f4::set_attacker_in(battle, &self.owner, attacker); }
    fn put_mission_trap(&self, store: &Store, battle: &mut crate::battle::owner::BattleOwner, trap: traps::Trap) {
        if battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) && trap.health == 0.0 && !trap.sprung {
            self.put_attacker(battle,Attacker::Null);
        }
        self.transition(store, battle, |b| f4::put_trap_in(b, store, &self.owner, trap));
    }
}
/// Scripted rocks need only their current collision look from the F4 frame.
pub(crate) fn wire_building_look_in(units: &super::owner::Units, battle: &crate::battle::owner::BattleOwner, index: usize) -> Option<u8> {
    let entry = f3::props_read(units).entries.get(index)?;
    Some(entry.frame(battle).state.index() as u8)
}

/// captureWorldPresentation reads F4's canonical frame and cold affiliation.
/// Only Turret defines facing/yaw in LiveObjects.buildings; that class has its
/// own entity record. Other buildings preserve the original absent-to-0 fields.
pub(crate) fn wire_building_in(units:&super::owner::Units, battle:&crate::battle::owner::BattleOwner, index: usize) -> Option<crate::wire::store_world::Building> {
    use crate::wire::store_world::{Building, Station};
    let entry = f3::props_read(units).entries.get(index)?; let frame = entry.frame(battle);
    let station = if entry.owner.kind == F4ObjectKind::Trap { None }
        else { let (value, _, supply) = f4::station_in(battle, &entry.owner);
            supply.map(|_| Station { active_mode: value.active_mode, active: value.active, pulse: value.pulse,
                served_health: value.served_health, served_ammo: value.served_ammo }) };
    Some(Building { turret: matches!(entry.target, RepairTarget::Turret(_)),
        state: match frame.state { props::State::Unbuilt => 0, props::State::Built => 1, props::State::Destroyed => 2 },
        health: frame.health, team: entry.team, facing: 0., yaw: 0., station })
}

// Prepared order and reverse lookups never grow during a phase. Buildings
// absent from the mixed registry still participate in repair, blast and melee.
pub(crate) struct Props {
    entries: Vec<Entry>,
    extra_melee: Vec<usize>,
    building_slots: Vec<Option<usize>>,
    turret_slots: Vec<Option<usize>>,
    body_slots: Vec<Option<usize>>,
    member_slots: Vec<Option<usize>>,
}
impl Props {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            extra_melee: Vec::new(),
            building_slots: Vec::new(),
            turret_slots: Vec::new(),
            body_slots: Vec::new(),
            member_slots: Vec::new(),
        }
    }
    // repairLockKey names the actual pooled object, not the registry target.
    // A recycled kind slot with another generation cannot inherit that lock.
    fn index(&self, store: &Store, target: RepairTarget) -> Option<usize> {
        let (slots, slot) = match target {
            RepairTarget::Building(r) => (&self.building_slots, r.slot),
            RepairTarget::Turret(r) => (&self.turret_slots, r.slot),
            // Hull repair uses the canonical F2 store when its service joins.
            RepairTarget::Vehicle(r) => return store.vehicles.vehicles.iter().position(|&v| v == r)
                .map(|i| self.entries.len() + i),
        };
        let index = slots.get(slot as usize).copied().flatten()?;
        (self.entries[index].target == target).then_some(index)
    }
}
// Turret targeting uses its prepared mixed-registry viewer. This lookup
// follows the prop identity even after a new occupant changes its target team.
pub(crate) fn member_in(world_ctx: &mut crate::world::owner::World, target: RepairTarget) -> Option<Member> {
    let props = f3::props_in(&mut world_ctx.units);
    props.index(&world_ctx.sim.store, target).and_then(|index| props.entries.get(index)).and_then(|entry| entry.member)
}

/// AI cold content must name the same prop, registry entry and F4 owner.
/// Matching an enum variant alone would accept another building's handle.
pub(crate) fn matches_binding_in(world_ctx: &mut crate::world::owner::World, target:RepairTarget,member:Option<Member>,owner:&F4Handle)->bool {
    let props=f3::props_in(&mut world_ctx.units);
    props.index(&world_ctx.sim.store, target).and_then(|index|props.entries.get(index))
        .is_some_and(|entry|entry.member==member&&entry.owner==*owner)
}

/// Game.los compares a target with its authored built body, even when the
/// building currently shows a wreck. The qualified prop binding owns it.
pub(crate) fn built_body_in(world_ctx: &mut crate::world::owner::World, target:RepairTarget)->Option<Ref<Body>> {
    let props=f3::props_in(&mut world_ctx.units);let entry=props.entries.get(props.index(&world_ctx.sim.store, target)?)?;
    entry.bodies[0]
}

/// Trap.sphere and position use the authored build pad even while logs swing.
/// Its static frame already belongs to the same canonical prop binding.
pub(crate) fn trap_geometry_in(world_ctx: &mut crate::world::owner::World, target:RepairTarget)->Option<(crate::ai::combat::world::Sphere,three::Matrix4)> {
    let props=f3::props_in(&mut world_ctx.units);let entry=props.entries.get(props.index(&world_ctx.sim.store, target)?)?;
    let (center,radius)=entry.trap_sphere?;
    Some((crate::ai::combat::world::Sphere {center,radius},entry.settings.matrix))
}

/// EntityWorldCapture.turret reads authored building order and canonical
/// health/life. A turret with no mixed registry target has no wire identity.
pub(crate) fn wire_turret_in(units:&super::owner::Units, battle:&crate::battle::owner::BattleOwner, store:&Store,reference: Ref<Turret>) -> Option<(usize, Member, props::Building, f64)> {
    let all = f3::props_read(units);
    let index = all.index(store, RepairTarget::Turret(reference))?;
    let entry = &all.entries[index];
    Some((index, entry.member?, entry.frame(battle), entry.target_team))
}

/// A standing turret as a missile's target: its id, its life and where it is.
pub(crate) fn turret_target_in(units:&super::owner::Units, battle:&crate::battle::owner::BattleOwner, store:&Store, reference: Ref<Turret>) -> Option<(f64, f64, [f64; 3])> {
    let (index, member, frame, _) = wire_turret_in(units, battle, store, reference)?;
    let mut position = Vector3::default();
    position.set_from_matrix_position(&f3::props_read(units).entries[index].settings.matrix);
    Some((super::registry::target_id(member) as f64, frame.target_generation.filter(|_| frame.alive())?, a(position)))
}

// LiveObjects construction gives each collision look its own body identity.
// Precompute reverse indices now so struck never searches the building list.
fn bind(slots: &mut Vec<Option<usize>>, slot: u32, index: usize) {
    slots.resize(slots.len().max(slot as usize + 1), None);
    slots[slot as usize] = Some(index);
}
fn identity( attacker: Attacker, index: usize) -> props::Identity {
    // Building's opaque identity names this row's attribution cell. The actual
    // qualified attacker stays in Entry, including captured launch generations.
    match attacker {
        Attacker::Undefined => props::Identity::Undefined,
        Attacker::Null => props::Identity::Null,
        _ => props::Identity::Object(index),
    }
}
// Building.state uses the existing generated names at the foreign boundary.
// Converting these tags does not intern text or allocate a per-target String.
fn state(name: PbStateName) -> props::State {
    match name {
        PbStateName::Built => props::State::Built,
        PbStateName::Destroyed => props::State::Destroyed,
        PbStateName::Unbuilt => props::State::Unbuilt,
    }
}
fn state_name(state: props::State) -> PbStateName {
    match state {
        props::State::Built => PbStateName::Built,
        props::State::Destroyed => PbStateName::Destroyed,
        props::State::Unbuilt => PbStateName::Unbuilt,
    }
}
// Configure Building's existing kernel, not its per-method JS adapter. The
// settings and three model looks remain immutable through recursive damage.

pub fn f3_building_in(world_ctx: &mut crate::world::owner::World) {
    let (row, heap) = world_ctx.sim.calls.args();
    let input = F3BuildingSetup::take(row, heap);
    let index = input.index as usize;
    let all = f3::props_in(&mut world_ctx.units);
    assert_eq!(index, all.entries.len(), "building construction order");
    let mut settings = crate::battle::props::Settings::from(input.settings);
    settings.has_damaged = input.damaged;
    let frame = input.state;
    let bodies: [Option<Ref<Body>>; 3] = input.bodies.try_into().expect("three building bodies");
    // Built, destroyed and unbuilt collision may each receive a round. The
    // owner lookup must accept all three while preserving each exact Ref.
    for body in bodies.into_iter().flatten() { bind(&mut all.body_slots, body.slot, index); }
    match input.target {
        RepairTarget::Building(r) => bind(&mut all.building_slots, r.slot, index),
        RepairTarget::Turret(r) => bind(&mut all.turret_slots, r.slot, index),
        RepairTarget::Vehicle(_) => panic!("building construction target"),
    }
    // heroes.meleeStrike appends only buildings without an AI target after
    // the mixed registry. Keep that stable suffix without a query-time filter.
    if input.member.is_none() { all.extra_melee.push(index); }
    if let Some(member) = input.member { bind(&mut all.member_slots, super::registry::target_id(member), index); }
    all.entries.push(Entry {
        self_piloted: false,
        shields: Shields::default(),
        target: input.target,
        member: input.member,
        lock_key: input.key,
        collidable: true,
        unrepairable: false,
        settings,
        owner: f4::adopt_in(&mut world_ctx.battle, input.live, input.trap, world_ctx.sim.store.vehicles.vehicles.len()),
        geometry_state: state(frame.state),
        team: frame.team,
        target_team: frame.target_team,
        gunner: frame.gunner,
        bodies,
        explosion: input.explosion.map(DefId),
        exploding: false,
        trap_sphere: input.trap_sphere.map(|b| (v(b.center), b.radius)),
    });
    // TurretTarget and ObjectiveTarget already have their mixed registry ids.
    // Install their geometry from the prepared native model, avoiding a second
    // JS sphere query for every unchanged building during each world tick.
    if let Some(member) = input.member {
        bind(&mut all.member_slots, super::registry::target_id(member), index);
        let entry = &all.entries[index];
        let (center, radius) = entry.trap_sphere.unwrap_or_else(|| entry.frame(&mut world_ctx.battle).sphere(&entry.settings));
        let mut position = Vector3::default();
        position.set_from_matrix_position(&entry.settings.matrix);
        let fact = F3PropFact {
            id: super::registry::target_id(member), alive: entry.frame(&mut world_ctx.battle).alive(), dead: !entry.frame(&mut world_ctx.battle).alive(),
            team: entry.target_team, bounds: Bounds { center: a(center), radius }, health: entry.frame(&mut world_ctx.battle).health,
            category: input.category, kind: input.kind, position: a(position), aim: a(center),
            life: entry.frame(&mut world_ctx.battle).target_generation.unwrap_or(0.0), body: entry.bodies[0], ..Default::default()
        };
        f3::prepare_prop_target_in(&mut world_ctx.units, fact);
    }
}
/// The life of the building or turret registered as `id`, while it stands.
pub(crate) fn living_in(units: &super::owner::Units, battle: &crate::battle::owner::BattleOwner, id: u32) -> Option<f64> {
    let props = f3::props_read(units);
    let frame = props.entries[(*props.member_slots.get(id as usize)?)?].frame(battle);
    frame.alive().then(|| frame.target_generation.unwrap_or(0.0))
}
/// Every registered target's facts for an observer (its registry id,
/// whether it stands, its team, its position and its life), by id.
pub(crate) fn target_facts_in(world_ctx: &crate::world::owner::World) -> Vec<(f64, bool, f64, [f64; 3], f64)> {
    let props = f3::props_read(&world_ctx.units);
    let mut out = Vec::new();
    for (id, slot) in props.member_slots.iter().enumerate() {
        let Some(index) = slot else { continue };
        let entry = &props.entries[*index];
        let frame = entry.frame(&world_ctx.battle);
        let mut position = Vector3::default();
        position.set_from_matrix_position(&entry.settings.matrix);
        // TurretTarget.team: its lease's team while manned, else its own.
        let team = target_team(&world_ctx.fleet, &world_ctx.sim.store, entry);
        out.push((id as f64, frame.alive(), team, [position.x, position.y, position.z], frame.target_generation.unwrap_or(0.0)));
    }
    out
}
/// Every building entry's three bodies (built, destroyed, unbuilt, the
/// page's LOOKS order) as kernel slots, for the enabled flags the client
/// wrote when a building changed its shown state.
pub(crate) fn prop_body_kernels_in(world_ctx: &crate::world::owner::World) -> Vec<(usize, [Option<u32>; 3])> {
    let props = f3::props_read(&world_ctx.units);
    let collision = world_ctx.fleet.collision.as_ref();
    props.entries.iter().enumerate().map(|(index, entry)| {
        let mut kernels = [None; 3];
        for (k, body) in entry.bodies.iter().enumerate() {
            kernels[k] = body.and_then(|b| collision.and_then(|c| c.kernel_of(b)));
        }
        (index, kernels)
    }).collect()
}
// heroes.meleeStrike acquires every registry member first, then these
// otherwise-unregistered buildings. The shared targeting kernel still caps
// the complete sequence at ten and visits those candidates in reverse order.
pub(crate) fn extra_melee_count_in(units: &super::owner::Units) -> usize { f3::props_read(units).extra_melee.len() }
pub(crate) fn extra_melee_in(units: &super::owner::Units, index: usize) -> usize { f3::props_read(units).extra_melee[index] }
/// All collision states of a damageable placement share the built body's identity.
pub(crate) fn damage_body_in(units: &super::owner::Units, body: Ref<Body>) -> Option<Ref<Body>> {
    let props = f3::props_read(units);
    let index = (*props.body_slots.get(body.slot as usize)?)?;
    let placement = &props.entries[index];
    placement.bodies.contains(&Some(body)).then_some(placement.bodies[0]).flatten()
}
pub(crate) fn melee_body_in(units: &super::owner::Units, index: usize) -> Option<Ref<Body>> { f3::props_read(units).entries[index].bodies[0] }
pub(crate) fn melee_facts_in(world_ctx: &mut crate::world::owner::World, index: usize) -> crate::combat::targeting::Facts {
    let swbf2 = swbf2_buildings(world_ctx);
    let entry = &f3::props_read(&world_ctx.units).entries[index];
    let mut position = Vector3::default();
    position.set_from_matrix_position(&entry.settings.matrix);
    // Trap.placePad gives it the pad's position too, not the log rig's root.
    // Its melee direction must use the same point as its broadphase sphere.
    if let Some((center, _)) = entry.trap_sphere { position = center; }
    crate::combat::targeting::Facts {
        alive: entry.frame(&mut world_ctx.battle).alive() && (!swbf2 || entry.collidable), seated: false, exposed: false,
        health: entry.frame(&mut world_ctx.battle).health, team: entry.team, category: 4, kind: 0.0, position,
    }
}
pub(crate) fn melee_volume_in(world_ctx: &mut crate::world::owner::World, index: usize) -> crate::combat::targeting::Volume {
    let entry = &f3::props_read(&world_ctx.units).entries[index];
    let (center, radius) = entry.trap_sphere.unwrap_or_else(|| entry.frame(&mut world_ctx.battle).sphere(&entry.settings));
    crate::combat::targeting::Volume { center, radius, hull: None }
}
// LiveObjects.update runs outside this phase. Its next changed row replaces
// only mutable foreign facts; geometry, body names and list order stay put.
pub(crate) fn changed_in(world_ctx: &mut crate::world::owner::World, frame: F3BuildingState) {
    let entry = &mut f3::props_in(&mut world_ctx.units).entries[frame.index as usize];
    entry.put_mission_frame(&world_ctx.sim.store, &mut world_ctx.battle, &props::Building {
        state: state(frame.state), health: frame.health, add_health: frame.add_health,
        last_attacker: identity(frame.attacker, frame.index as usize), target_generation: frame.generation,
    });
    entry.put_attacker(&mut world_ctx.battle, frame.attacker);
    entry.team = frame.team;
    entry.target_team = frame.target_team;
    entry.gunner = frame.gunner;
    if frame.trap_mode { entry.put_mission_trap(&world_ctx.sim.store, &mut world_ctx.battle, frame.trap_state.into()); }
    let body = entry.frame(&mut world_ctx.battle);
    commit_in(world_ctx, frame.index as usize, &body);
}
// The ordered notification retains this touched row at its source point.
// Facade readers keep their existing object, body and model identities.
fn snapshot_in(world_ctx: &mut crate::world::owner::World, index: usize) -> F3BuildingState {
    let entry = &f3::props_in(&mut world_ctx.units).entries[index];
    F3BuildingState {
        index: index as u32, state: state_name(entry.frame(&mut world_ctx.battle).state), health: entry.frame(&mut world_ctx.battle).health,
        add_health: entry.frame(&mut world_ctx.battle).add_health, attacker: entry.attacker(&mut world_ctx.battle), generation: entry.frame(&mut world_ctx.battle).target_generation,
        team: entry.team, target_team: entry.target_team, gunner: entry.gunner,
        trap_mode: entry.trap(&mut world_ctx.battle).is_some(), trap_state: entry.trap(&mut world_ctx.battle).as_ref().map_or_else(TrState::default, Into::into),
    }
}
// Building.show changes collision visibility before its next callback. Updating
// the existing flag bytes here keeps an immediate nested blast off the old BVH.
fn commit_in(world_ctx: &mut crate::world::owner::World, index: usize, frame: &props::Building) {
    if swbf2_buildings(world_ctx) {
        commit_swbf2(world_ctx, index, frame)
    } else {
        legacy::commit_in(world_ctx, index, frame)
    }
}
fn commit_swbf2(world_ctx: &mut crate::world::owner::World, index: usize, frame: &props::Building) {
    let entry = &mut f3::props_in(&mut world_ctx.units).entries[index];
    entry.put_mission_frame(&world_ctx.sim.store, &mut world_ctx.battle, frame); entry.geometry_state = frame.state;
    if frame.last_attacker == props::Identity::Null { entry.put_attacker(&mut world_ctx.battle, Attacker::Null); }
    // Death does not advance a turret's target generation; a completed repair
    // does. Update the registry's health and life at the same write point.
    let member = entry.member;
    let (center, radius) = entry.trap_sphere.unwrap_or_else(|| frame.sphere(&entry.settings));
    let bodies = entry.bodies;
    let collidable = entry.collidable;
    let team = target_team(&world_ctx.fleet,&world_ctx.sim.store, entry);
    let target = entry.target;
    let attacker = entry.attacker(&mut world_ctx.battle);
    if let RepairTarget::Turret(turret) = target {
        crate::vehicles::module::f2::live_seats::turret_life_in(world_ctx, turret, frame.alive(), attacker,
            frame.target_generation.unwrap_or(0.0), center, radius);
    }
    if let Some(member) = member {
        f3::prop_target_in(&mut world_ctx.units, member, frame.alive(), frame.health, a(center), radius, frame.target_generation, team);
    }
    let collision = world_ctx.fleet.collision.as_ref().expect("prepared prop collision world");
    let sync_collision_body = world_ctx.units.map_world_bounds.is_some();
    for (look, body) in bodies.into_iter().enumerate() {
        let Some(kernel) = body.and_then(|body| collision.kernel_slot(body.slot)) else { continue };
        let world = &world_ctx.collision.state.worlds[f3::collision_world_in(&world_ctx.units)];
        if let Some(order) = world.order.iter().position(|&slot| slot as usize == kernel) {
            let enabled = collidable && look == frame.state.index();
            world_ctx.movement.flags_mut()[order] = u8::from(enabled);
            if sync_collision_body {
                world_ctx.collision.enable_body(kernel as u32, enabled);
            }
        }
    }
}
// Turret.damage reports the untyped amount even when BuildingScale changed
// health by another amount. A null direction still belongs to a struck packet;
// it differs from a blast, which supplies no hit packet at all.
#[derive(Clone, Copy)]
struct HitInfo {
    direction: Option<Vector3>,
    amount: f64,
    typed: f64,
    generic: f64,
}
struct BuildingWorld<'w, 'a> {
    w: &'w mut crate::world::owner::World,
    index: usize,
    services: WorldServices<'a>,
    hit: Option<HitInfo>,
}
impl BuildingWorld<'_, '_> {
    fn leaf(&mut self, frame: &props::Building, kind: F3PropEffectKind) {
        commit_in(self.w, self.index, frame);
        // Building.show/onDestroyed observe this source-point state. Record
        // it beside recursive deaths and shots; facade delivery cannot lend
        // the authoritative world back to JavaScript mid-tick.
        F3PropEffect {kind,state:snapshot_in(self.w, self.index)}.emit(&mut self.w.sim.events);
    }
    // Building.destroyed resumes after any immediate nested explosion. Reload
    // the live row, rather than overwriting what recursive damage left there.
    fn reload(&mut self, frame: &mut props::Building) {
        *frame = f3::props_read(&self.w.units).entries[self.index].frame(&mut self.w.battle);
    }
}
impl props::World for BuildingWorld<'_, '_> {
    fn show(&mut self, frame: &props::Building) { self.leaf(frame, F3PropEffectKind::Show); }
    // Building.destroyed kills its occupant before onDestroyed or show. Crew
    // ownership must join here directly; a JS seat callback would reenter WASM.
    fn crew_destroyed(&mut self, frame: &mut props::Building) {
        commit_in(self.w, self.index, frame);
        if let RepairTarget::Turret(turret) = f3::props_in(&mut self.w.units).entries[self.index].target {
            crate::vehicles::module::f2::live_seats::turret_destroyed_in(self.w, turret, self.services.reborrow());
        }
        self.reload(frame);
    }
    fn destroyed(&mut self, frame: &mut props::Building) {
        // Building.onDestroyed follows crew death and precedes changing looks.
        // The ordered facade notice carries the already completed native death.
        self.leaf(frame, F3PropEffectKind::Destroyed);
        self.reload(frame);
    }
    fn explode(&mut self, frame: &mut props::Building, position: Vector3) {
        commit_in(self.w, self.index, frame);
        if let Some(definition) = f3::props_in(&mut self.w.units).entries[self.index].explosion {
            // Game builds these callbacks with a null explosion owner, even
            // when the building remembers who killed its turret gunner.
            f3::props_in(&mut self.w.units).entries[self.index].exploding = true;
            crate::combat::live::blast_in(self.w, definition, a(position), OrdnanceOwner::Null, Some(self.services.reborrow()));
            f3::props_in(&mut self.w.units).entries[self.index].exploding = false;
        }
        self.reload(frame);
    }
    // Turret.damage notifies after super.damage completes, including its full
    // destruction chain. Keep that position, target life and attribution for
    // later journal delivery instead of reading a potentially rebuilt object.
    fn damaged(&mut self, frame: &mut props::Building, amount: f64, _: props::Identity, _: props::Identity) {
        commit_in(self.w, self.index, frame);
        let entry = &f3::props_in(&mut self.w.units).entries[self.index];
        let mut position = Vector3::default();
        position.set_from_matrix_position(&entry.settings.matrix);
        let (direction, untyped, typed, generic) = self.hit.map_or((None, amount, 1.0, 1.0), |hit| (hit.direction.map(a), hit.amount, hit.typed, hit.generic));
        // A crew may have boarded or died since the foreign facts arrived.
        // TurretTarget.team is the lease's team at this exact callback slot.
        let (target, authored, fallback, attacker) = (entry.target, entry.team, entry.target_team, entry.attacker(&mut self.w.battle));
        let team = match target {
            RepairTarget::Turret(turret) => crate::vehicles::module::f2::live_seats::turret_team_in(self.w, turret, authored).unwrap_or(fallback),
            _ => fallback,
        };
        F3PropDamage {
            index: self.index as u32, amount, attacker,
            // Damage credit samples the occupied target's team; policy uses
            // the building's authored team earlier in the hit.
            has_direction: direction.is_some(), direction: direction.unwrap_or([0.0; 3]), untyped, typed, generic, position: a(position), team, generation: frame.target_generation,
        }.emit(&mut self.w.sim.events);
    }
    fn served(&mut self, _: &props::Station, _: &mut props::Target, _: u8) { unreachable!("foreign station phase"); }
    fn serve_sound(&mut self, _: &props::Station, _: Option<usize>) { unreachable!("foreign station phase"); }
}
// Trap.setHealth shows a newly built pad before clearing sprung and starting
// its reset clock. Publish that intermediate state at the original show point;
// the final publication below then carries the completed reset transition.
impl traps::HealthWorld for BuildingWorld<'_, '_> {
    fn health_show(&mut self, trap: &mut traps::Trap, built: bool) {
        let entry = &mut f3::props_in(&mut self.w.units).entries[self.index];
        entry.put_mission_trap(&self.w.sim.store, &mut self.w.battle, *trap);
        let mut frame = entry.frame(&mut self.w.battle);
        frame.state = if built { props::State::Built } else { props::State::Unbuilt };
        frame.health = trap.health;
        self.leaf(&frame, F3PropEffectKind::Show);
    }
}
/// Native LiveObjects construction and regeneration share combat's owner.
/// A phase reads fixed copies, never an entry borrow spanning a crew callback.
pub(crate) fn count_in(units: &super::owner::Units) -> usize { f3::props_read(units).entries.len() }
/// The props the admission census counts, zero before the unit service is prepared.
pub(crate) fn census_count_in(units: &super::owner::Units) -> usize { f3::props_try(units).map_or(0, |p| p.entries.len()) }
/// LiveObjects.buildings.length: the buildings F3 prepared, for the F4 owners' handle binding.
pub(crate) fn building_count_in(units: &super::owner::Units) -> usize { f3::props_read(units).entries.len() }
pub(crate) fn owner_in(world: &crate::world::owner::World, index: usize) -> F4Handle {
    let handle = &f3::props_read(&world.units).entries[index].owner;
    let live = f4::live_ref(&world.battle);
    match handle.kind {
        F4ObjectKind::Trap => live.traps.current(handle),
        _ => live.buildings.current(handle),
    }.expect("current prop owner")
}
/// An idle prop has no world service to call. Check its canonical scalar
/// frame before lending the complete Store around a regeneration callback.
pub(crate) fn needs_regeneration_in(world_ctx: &mut crate::world::owner::World, index: usize) -> bool {
    if swbf2_buildings(world_ctx) {
        needs_regeneration_swbf2(world_ctx, index)
    } else {
        legacy::needs_regeneration_in(world_ctx, index)
    }
}
pub(crate) fn needs_regeneration_swbf2(world_ctx: &mut crate::world::owner::World, index: usize) -> bool {
    let entry = &f3::props_read(&world_ctx.units).entries[index];
    if !entry.settings.regenerates { return false; }
    let frame = entry.frame(&mut world_ctx.battle);
    if world_ctx.space.is_some() && crate::space::suppress_building_regen(&frame, &entry.settings) {
        return false;
    }
    frame.add_health > 0.0 && frame.health < entry.settings.max_health
}
pub(crate) fn regenerate_in(world_ctx: &mut crate::world::owner::World, index: usize, dt: f64, services: WorldServices<'_>) {
    if swbf2_buildings(world_ctx) {
        regenerate_swbf2(world_ctx, index, dt, services)
    } else {
        legacy::regenerate_in(world_ctx, index, dt, services)
    }
}
pub(crate) fn regenerate_swbf2(world_ctx: &mut crate::world::owner::World, index: usize, dt: f64, services: WorldServices<'_>) {
    let entry = &f3::props_in(&mut world_ctx.units).entries[index];
    let mut frame = entry.frame(&mut world_ctx.battle); let settings = entry.settings;
    if world_ctx.space.is_some() && crate::space::suppress_building_regen(&frame, &settings) {
        return;
    }
    if !settings.regenerates || !(frame.add_health > 0.0 && frame.health < settings.max_health) { return; }
    let was_alive = frame.alive();
    frame.regenerate(dt, &settings, &mut BuildingWorld { w: world_ctx, index, services, hit: None });
    if world_ctx.space.is_some() && !was_alive && frame.alive() {
        restore_shield_after_rebuild(&mut world_ctx.units, index);
    }
    commit_in(world_ctx, index, &frame);
}

/// A script can kill and respawn a building that cannot be repaired by damage
/// arithmetic. Use its own settings and publish the normal rebuild transition.
pub(crate) fn restore_building(w: &mut crate::world::owner::World, index: usize, services: WorldServices<'_>) {
    let entry = &f3::props_read(&w.units).entries[index];
    let mut frame = entry.frame(&w.battle);
    let settings = entry.settings;
    let mut world = BuildingWorld { w, index, services, hit: None };
    // Show publishes immediately. Give it the new health so the final publish
    // cannot advance the life a second time for the same rebuild.
    let alive = frame.alive() && frame.health > 0.;
    frame.health = settings.max_health;
    if !alive {
        frame.built(&settings, &mut world);
    }
    world.leaf(&frame, F3PropEffectKind::Publish);
}

/// Explicit Turret.damage commands retain the same heading and scale sample as
/// native ordnance. Journal delivery follows the completed destruction chain.
pub(crate) fn command_hit_in(world_ctx: &mut crate::world::owner::World, index:usize,value:f64,attacker:Option<Attacker>,hit:Option<F4HitInfo>,services:WorldServices<'_>){
    let hit=hit.map(|h|HitInfo{direction:h.direction.map(|p|Vector3::new(p[0],p[1],p[2])),amount:h.amount,typed:h.typed,generic:h.generic});
    mutate_in(world_ctx, index,value,attacker,hit,services);
}

/// Test probe: finds a living repairable turret or supply droid (`powerupstation`)
/// and sets its health to `health`, returning `(building_index, max_health, center, radius)`.
pub(crate) fn probe_damage_building_in(
    world_ctx: &mut crate::world::owner::World,
    turret: bool,
    team: f64,
    health: f64,
) -> Option<(usize, f64, [f64; 3], f64)> {
    let found = {
        let props = f3::props_read(&world_ctx.units);
        props.entries.iter().enumerate().find_map(|(index, entry)| {
            if entry.unrepairable || !entry.settings.max_health.is_finite() || entry.settings.max_health <= 0.0 {
                return None;
            }
            let is_turret = matches!(entry.target, RepairTarget::Turret(_));
            if turret != is_turret {
                return None;
            }
            if !turret && entry.settings.max_health > 200.0 {
                return None;
            }
            if entry.team != 0.0 && team != 0.0 && entry.team != team {
                return None;
            }
            let frame = entry.frame(&world_ctx.battle);
            if !frame.alive() {
                return None;
            }
            let (center, radius) = entry.trap_sphere.unwrap_or_else(|| frame.sphere(&entry.settings));
            Some((index, entry.settings.max_health, [center.x, center.y, center.z], radius))
        })
    }?;
    f3::with_bare_services_in(world_ctx, |world_ctx, services| {
        if let Some(services) = services {
            command_hit_in(world_ctx, found.0, health, None, None, services);
        }
    });
    Some(found)
}
pub(crate) fn trap_show_in(world_ctx: &mut crate::world::owner::World, index: usize, trap: &mut traps::Trap, built: bool, services: WorldServices<'_>) {
    traps::HealthWorld::health_show(&mut BuildingWorld { w: world_ctx, index, services, hit: None }, trap, built);
}
// Building.damage and setHealth share the existing lifecycle arithmetic. A
// stack frame releases the foreign table before a crew death or explosion can
// recurse; copying these fixed facts allocates neither a table nor a Vec.
fn mutate_in(world_ctx: &mut crate::world::owner::World, index: usize, amount: f64, attacker: Option<Attacker>, hit: Option<HitInfo>, services: WorldServices<'_>) {
    if swbf2_buildings(world_ctx) {
        mutate_swbf2(world_ctx, index, amount, attacker, hit, None, services)
    } else {
        legacy::mutate_in(world_ctx, index, amount, attacker, hit, services)
    }
}
fn mutate_swbf2(world_ctx: &mut crate::world::owner::World, index: usize, mut amount: f64, attacker: Option<Attacker>, hit: Option<HitInfo>, impact: Option<(f64, f64)>, services: WorldServices<'_>) {
    let (target, gunner) = { let entry = &f3::props_read(&world_ctx.units).entries[index]; (entry.target, entry.gunner.is_some()) };
    let occupied = match target {
        RepairTarget::Turret(turret) => crate::vehicles::module::f2::live_seats::turret_gunner_in(world_ctx, turret).is_some(),
        _ => gunner,
    };
    let (mut frame, mut settings) = {
        let entry = &f3::props_read(&world_ctx.units).entries[index];
        (entry.frame(&world_ctx.battle), entry.settings)
    };
    settings.has_crew = occupied;
    // A building with no wreck model can still look built during its
    // destruction callbacks. Its health is already zero. Reject damage
    // from its own blast before replacing the attacker or exploding again.
    // Repairs set health without an attacker and can still rebuild it.
    if let Some(attacker) = attacker {
        if !frame.alive() || frame.health <= 0.0 { return; }
        let (shield_damage, floor_ratio) = impact.unwrap_or_else(|| {
            let threshold = crate::space::building_ai_floor(world_ctx, index, attacker);
            (hit.map_or(amount, |h| h.amount * h.generic), threshold)
        });
        if amount <= 0.0 && shield_damage <= 0.0 { return; }
        let handle = owner_in(world_ctx, index);
        let shields = &mut f3::props_in(&mut world_ctx.units).entries[index].shields;
        let absorbed = if shields.current > 0.0 && shield_damage > 0.0 {
            let taken = v8math::min(shields.current, shield_damage);
            shields.current -= taken;
            amount *= 1.0 - taken / shield_damage;
            taken
        } else { 0.0 };
        if world_ctx.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) {
            f3::props_read(&world_ctx.units).entries[index].emit(&world_ctx.sim.store, &mut world_ctx.battle, handle, crate::battle::rules::awards::SystemTransition::Damage, attacker, absorbed);
        }
        if floor_ratio > 0.0 {
            amount = v8math::min(amount, v8math::max(0.0, frame.health - settings.max_health * floor_ratio));
        }
        if !(amount > 0.0) { return; }
        let entry = &mut f3::props_in(&mut world_ctx.units).entries[index];
        entry.put_attacker(&mut world_ctx.battle, attacker);
        frame.last_attacker = identity(attacker, index);
    }
    let entry = &mut f3::props_in(&mut world_ctx.units).entries[index];
    let trap = entry.trap(&mut world_ctx.battle);
    entry.put_mission_frame(&world_ctx.sim.store, &mut world_ctx.battle, &frame);
    let mut world = BuildingWorld { w: world_ctx, index, services, hit };
    if let Some(mut trap) = trap {
        // Building.damage delegates to Trap.setHealth for this subclass. At
        // zero health it stays built until the next outside trap phase.
        let value = if attacker.is_some() { frame.health - amount } else { amount };
        trap.set_health_with(value, settings.max_health, &mut world);
        f3::props_in(&mut world.w.units).entries[index].put_mission_trap(&world.w.sim.store, &mut world.w.battle, trap);
        frame.health = trap.health;
        frame.state = if trap.built { props::State::Built } else { props::State::Unbuilt };
    } else if attacker.is_some() {
        frame.damage(amount, props::Identity::Object(index), props::Identity::Null, &settings, &mut world);
    } else {
        frame.set_health(amount, &settings, &mut world);
    }
    if world.w.units.map_world_bounds.is_some() && frame.health <= 0.0 && frame.alive() {
        frame.state = props::State::Destroyed;
    }
    if !frame.alive() {
        f3::props_in(&mut world.w.units).entries[index].shields.current = 0.0;
    }
    // Full rebuild changes the turret life after show returns. Publish that
    // final scalar state too, without resending any other building or Unit.
    world.leaf(&frame, F3PropEffectKind::Publish);
}
struct QueryWorld<'w, 'a> {
    w: &'w mut crate::world::owner::World,
    ai:Option<&'a mut dyn crate::ai::owned::callbacks::Callbacks>,
    recon: &'a mut crate::recon::Authority,
    owner: OrdnanceOwner,
}
impl live::World for QueryWorld<'_, '_> {
    // LiveObjects.repairs tests health type and flags before asking for a
    // sphere. A destroyed objective is never rebuildable; an ordinary wreck is.
    fn target(&mut self, index: usize) -> live::Target {
        if swbf2_buildings(self.w) { self.swbf2_target(index) } else { self.released_target(index) }
    }
    // Building.blastSphere prefers a model sphere in every state, whereas
    // repair bounds use it only on an unbuilt pad. Both keep the unscaled
    // radius even when the placement matrix scales the model.
    fn sphere(&mut self, index: usize, blast: bool, _: Vector3) -> (Vector3, f64) {
        let buildings = f3::props_in(&mut self.w.units).entries.len();
        if index >= buildings { return super::f3_hulls::sphere_in(self.w, super::f3_hulls::reference_in(&self.w.sim, index - buildings), blast); }
        let entry = &f3::props_in(&mut self.w.units).entries[index];
        if let Some(sphere) = entry.trap_sphere { return sphere; }
        if blast { entry.frame(&mut self.w.battle).blast_sphere(&entry.settings) } else { entry.frame(&mut self.w.battle).sphere(&entry.settings) }
    }
    // blastBlocked ignores the victim's current collision look. Repair LOS
    // instead accepts a hit owned by the candidate itself. The native world
    // ray retains that body identity, including a different collision look.
    fn cast(&mut self, origin: Vector3, direction: Vector3, far: f64, ignore: Option<usize>, static_only: bool, out: live::Out) -> Option<live::Hit> {
        let ignored = ignore.and_then(|slot| f3::props_in(&mut self.w.units).body_slots.get(slot).copied().flatten())
            .and_then(|i| f3::props_in(&mut self.w.units).entries[i].bodies.into_iter().flatten().find(|r| Some(r.slot as usize) == ignore));
        if matches!(out, live::Out::Sight) && static_only {
            // A blast's line of sight, the terrain tested as the 2004 game
            // tests it: a blocked line answers with a hit at its start.
            let world = f3::collision_world_in(&self.w.units);
            let to = [origin.x + direction.x * far, origin.y + direction.y * far, origin.z + direction.z * far];
            return super::native::blast_sight_blocked_in(self.w, world, a(origin), to, ignored).then_some(live::Hit { distance: 0.0, owner: None });
        }
        super::native::ordnance_cast_in(self.w, f3::collision_world_in(&self.w.units), a(origin), a(direction), far, ignored, static_only, false).map(|hit| {
            let owner = hit.body.and_then(|b| f3::props_in(&mut self.w.units).body_slots.get(b.slot as usize).copied().flatten()
                .or_else(|| super::f3_hulls::body_index_in(self.w, b).map(|i| f3::props_in(&mut self.w.units).entries.len() + i)));
            live::Hit { distance: hit.distance, owner }
        })
    }
    // Game.teamDamage observes the building's team, not a turret occupant's
    // team from its AI target. Reevaluate it for each recursively reached row.
    fn team_scale(&mut self, _: &mut live::Queries, index: usize) -> f64 {
        let (team, human, _) = crate::combat::live::owner_facts_in(&self.w.sim, &mut self.w.units, self.owner);
        let buildings = f3::props_in(&mut self.w.units).entries.len();
        let target_team = if index < buildings { f3::props_in(&mut self.w.units).entries[index].team }
            else { self.w.sim.store.vehicle.get(super::f3_hulls::reference_in(&self.w.sim, index - buildings)).expect("repair hull").team.unwrap_or(0.0) };
        crate::combat::impacts::team_damage(team, human, target_team, false, f3::friendly_fire_in(&self.w.units))
    }
    fn damage(&mut self, queries: &mut live::Queries, index: usize, amount: f64, _: props::Identity, info: Option<live::Damage>) {
        let buildings = f3::props_in(&mut self.w.units).entries.len();
        if index >= buildings {
            super::f3_hulls::mutate_in(self.w, super::f3_hulls::reference_in(&self.w.sim, index - buildings), amount, Some(self.owner), WorldServices { ai:self.ai.as_mut().map(|ai|&mut **ai as &mut dyn crate::ai::owned::callbacks::Callbacks),recon:self.recon, queries });
            return;
        }
        let (_, _, attacker) = crate::combat::live::owner_facts_in(&self.w.sim, &mut self.w.units, self.owner);
        let hit = info.map(|i| HitInfo { direction: i.direction, amount: i.amount, typed: i.typed, generic: i.generic.num() });
        mutate_in(self.w, index, amount, Some(attacker), hit, WorldServices { ai:self.ai.as_mut().map(|ai|&mut **ai as &mut dyn crate::ai::owned::callbacks::Callbacks),recon: self.recon, queries });
    }
    fn set_health(&mut self, queries: &mut live::Queries, index: usize, value: Field) {
        let buildings = f3::props_in(&mut self.w.units).entries.len();
        if index >= buildings {
            super::f3_hulls::mutate_in(self.w, super::f3_hulls::reference_in(&self.w.sim, index - buildings), value.num(), None, WorldServices { ai:self.ai.as_mut().map(|ai|&mut **ai as &mut dyn crate::ai::owned::callbacks::Callbacks),recon:self.recon, queries });
            return;
        }
        mutate_in(self.w, index, value.num(), None, None, WorldServices { ai:self.ai.as_mut().map(|ai|&mut **ai as &mut dyn crate::ai::owned::callbacks::Callbacks),recon: self.recon, queries });
    }
    fn may_enter(&mut self, _: &mut live::Queries, _: usize) -> bool { unreachable!("native seat admission service"); }
}
// LiveObjects.lockOn keeps the old current target first, then construction
// order. Its strict score comparison preserves equal-distance ties.
pub(crate) fn lock_on_in(world_ctx: &mut crate::world::owner::World, eye: Vector3, direction: Vector3, definition: &live::Definition, current: Option<RepairTarget>, held: bool, team: f64, services: WorldServices<'_>) -> Option<RepairTarget> {
    let current = current.and_then(|r| f3::props_in(&mut world_ctx.units).index(&world_ctx.sim.store, r));
    let count = f3::props_in(&mut world_ctx.units).entries.len() + super::f3_hulls::count_in(&world_ctx.sim);
    let mut world = QueryWorld { w: world_ctx, ai:services.ai,recon: services.recon, owner: OrdnanceOwner::Null };
    // LiveObjects.lockOn visits buildings before the fleet, keeping a held
    // current target first even when it comes from the later hull sequence.

    let picked = services.queries.lock_on_ordered(0..count, eye, direction, definition, current, held, team, true, &mut world);
    picked.map(|i| if i < f3::props_in(&mut world_ctx.units).entries.len() { f3::props_in(&mut world_ctx.units).entries[i].target }
        else { RepairTarget::Vehicle(super::f3_hulls::reference_in(&world_ctx.sim, i - f3::props_in(&mut world_ctx.units).entries.len())) })
}
// repairLockKey deliberately omits health state and gameplay generation.
// Its construction-time string survives damage and rebuilding of that object.
pub(crate) fn lock_key_in(world_ctx: &mut crate::world::owner::World, target: RepairTarget) -> StrId {
    if let RepairTarget::Vehicle(r) = target { return super::f3_hulls::lock_key_in(&world_ctx.units, r); }
    let index = f3::props_in(&mut world_ctx.units).index(&world_ctx.sim.store, target).expect("prepared repair target");
    f3::props_in(&mut world_ctx.units).entries[index].lock_key
}
// LiveObjects.repair rechecks eligibility when the tick fires. A preceding
// repair or nested explosion may have changed the earlier acquisition result.
pub(crate) fn repair_in(world_ctx: &mut crate::world::owner::World, target: Option<RepairTarget>, definition: &live::Definition, team: f64, repairer: Ref<Unit>, services: WorldServices<'_>) -> bool {
    let Some(index) = target.and_then(|r| f3::props_in(&mut world_ctx.units).index(&world_ctx.sim.store, r)) else { return false };
    let mut world = QueryWorld { w: world_ctx, ai:services.ai,recon: services.recon, owner: OrdnanceOwner::Null };
    // The repair table appends hull slots after its buildings. Only an
    // actual gain from the tool raises repair, never a script health write.
    let health = |w: &crate::world::owner::World| match target {
        Some(RepairTarget::Vehicle(r)) => w.sim.store.vehicle.get(r).map(|v| v.health),
        _ => f3::props_read(&w.units).entries.get(index).map(|e| e.frame(&w.battle).health),
    };
    let before = world.w.battle.rule_events.as_ref().filter(|q| q.mission_events()).and_then(|_| health(world.w));
    let done = services.queries.repair(Some(index), definition, team, &mut world);
    if let Some(before) = before.filter(|_| done) {
        use crate::battle::rules::awards::SystemTransition;
        if let Some(added) = health(world.w).map(|v| v - before).filter(|&v| v > 0.) {
            if let Some(RepairTarget::Vehicle(r)) = target {
                let event = super::f3_hulls::mission_hull_event(world.w, r, SystemTransition::Repair, OrdnanceOwner::Unit(repairer));
                world.w.battle.rule_events.as_mut().unwrap().push(event);
            } else {
                let entry = &f3::props_read(&world.w.units).entries[index];
                let handle = entry.current(&world.w.battle);
                entry.emit(&world.w.sim.store, &mut world.w.battle, handle, SystemTransition::Repair, Attacker::Unit(repairer), added);
            }
        }
    }
    done
}
// LiveObjects.blast reads the live construction sequence after every nested
// death. Only the fixed numeric BuildingScale fields are needed by this layer.
pub(crate) fn blast_in(world_ctx: &mut crate::world::owner::World, packet: BlastPacket, position: Vector3, owner: OrdnanceOwner, services: WorldServices<'_>) {
    let definition = ExplosionDef {
        damage: Field::Num(packet.hit.damage), damage_radius_inner: Field::Num(packet.inner),
        damage_radius_outer: Field::Num(packet.outer), scales: packet.hit.scales.map(Field::Num),
    };
    let swbf2 = swbf2_buildings(world_ctx);
    let mut world = QueryWorld { w: world_ctx, ai:services.ai,recon: services.recon, owner };
    let mut index = 0;
    while index < f3::props_in(&mut world.w.units).entries.len() {
        let target = index;
        if swbf2 && !f3::props_read(&world.w.units).entries[target].collidable {
            index += 1;
            continue;
        }
        services.queries.blast(&[target], &definition, position, props::Identity::Null, true, true, &mut world);
        index += 1;
    }
}
// Game.onHit visits props before hulls. A body with no building owner is a
// no-op here; the coordinator's F2 service still receives the same body next.
/// The state of the building `body` belongs to, if it is a building's.
pub(crate) fn building_state_in(units: &mut super::owner::Units, body: Ref<Body>) -> Option<props::State> {
    let props = f3::props_in(units);
    let index = props.body_slots.get(body.slot as usize).copied().flatten()?;
    let entry = &props.entries[index];
    entry.bodies.contains(&Some(body)).then_some(entry.geometry_state)
}
pub(crate) fn struck_in(world_ctx: &mut crate::world::owner::World, body: Ref<Body>, packet: HitPacket, owner: OrdnanceOwner, direction: Option<Vector3>, services: WorldServices<'_>) -> bool {
    let Some(index) = f3::props_in(&mut world_ctx.units).body_slots.get(body.slot as usize).copied().flatten() else { return false };
    let swbf2 = swbf2_buildings(world_ctx);
    let (matches_body, collidable, target_team) = {
        let entry = &f3::props_read(&world_ctx.units).entries[index];
        (entry.bodies.contains(&Some(body)), entry.collidable, entry.team)
    };
    if !matches_body || (swbf2 && !collidable) { return false; }
    let (team, human, attacker) = crate::combat::live::owner_facts_in(&world_ctx.sim, &mut world_ctx.units, owner);
    let scale = crate::combat::impacts::team_damage(team, human, target_team, false, f3::friendly_fire_in(&world_ctx.units));
    let typed = packet.scales[HealthScale::Building as usize];
    let hit = Some(HitInfo { direction, amount: packet.damage * scale, typed, generic: packet.shield });
    let left = |w: &crate::world::owner::World| {
        let entry = &f3::props_read(&w.units).entries[index];
        (entry.frame(&w.battle).health, entry.shields.current)
    };
    let before = left(world_ctx);
    mutate_in(world_ctx, index, packet.damage * typed * scale, Some(attacker), hit, services);
    let after = left(world_ctx);
    after.0 < before.0 || after.1 < before.1
}
// OrdnanceWorld.hit uses a following beam's current damage override while
// retaining its immutable health and shield factors from the prepared class.
pub(crate) fn hit_policy_in(world_ctx: &mut crate::world::owner::World, definition: DefArg) -> HitPacket {
    let (definition, damage) = match definition {
        DefArg::Ordnance(definition) => (definition, None),
        DefArg::Beam(r) => {
            let beam = world_ctx.sim.store.beam.get(r).expect("live beam hit");
            (beam.def, beam.damage)
        }
        DefArg::Scaled(definition, damage) => (definition, Some(damage)),
    };
    let mut packet = f3::hit_policy_in(&world_ctx.units, definition);
    if let Some(damage) = damage { packet.damage = damage; }
    packet
}
fn a(value: Vector3) -> [f64; 3] { [value.x, value.y, value.z] }
fn v(value: [f64; 3]) -> Vector3 { Vector3::new(value[0], value[1], value[2]) }

/// Placed-post readers need only the canonical health and captured attacker.
pub(crate) fn battle_building_in(world_ctx: &mut crate::world::owner::World, r: Ref<Building>) -> (bool, Attacker) {
    let p = f3::props_in(&mut world_ctx.units); let index = p.index(&world_ctx.sim.store, RepairTarget::Building(r)).expect("prepared post building");
    (p.entries[index].frame(&mut world_ctx.battle).alive(),p.entries[index].attacker(&mut world_ctx.battle))
}

fn target_team(fleet:&crate::vehicles::module::Fleet,s: &Store, entry: &Entry) -> f64 {
    match entry.target {
        RepairTarget::Turret(r) => crate::vehicles::module::f2::live_seats::battle_team_in(fleet,s,r).unwrap_or(entry.team),
        _ => entry.team,
    }
}
/// Registry facts refresh from canonical owners at the read, including a
/// lease acquired earlier in this same native phase. Geometry stays prepared.
pub(crate) fn refresh_in(world_ctx: &mut crate::world::owner::World, id: u32) {
    let previous = f3::prepared_target_in(&world_ctx.units, id).map(|fact| (fact.alive, fact.health.to_bits(), fact.life.to_bits(), fact.team.to_bits()));
    let all = f3::props_in(&mut world_ctx.units);
    let Some(index) = all.member_slots.get(id as usize).copied().flatten() else {return};
    let entry = &mut all.entries[index]; let frame = entry.frame(&mut world_ctx.battle);
    let team = target_team(&world_ctx.fleet,&world_ctx.sim.store, entry);
    // Damage/regeneration already commit these same canonical facts. Most AI
    // reads need neither another sphere transform nor another registry write.
    if entry.geometry_state == frame.state && previous == Some((frame.alive(), frame.health.to_bits(), frame.target_generation.unwrap_or(0.0).to_bits(), team.to_bits())) { return; }
    let (center,radius) = entry.trap_sphere.unwrap_or_else(|| frame.sphere(&entry.settings));
    entry.geometry_state = frame.state;
    let member = entry.member.expect("registered prop");
    f3::prop_target_in(&mut world_ctx.units, member,frame.alive(),frame.health,a(center),radius,
        frame.target_generation,team);
}
pub(crate) fn battle_member_in(world_ctx: &mut crate::world::owner::World, s: &Store, key: Member) -> Option<crate::battle::world::Member> {
    let all = f3::props_in(&mut world_ctx.units);
    let index = all.member_slots.get(super::registry::target_id(key) as usize).copied().flatten()?;
    let entry = &all.entries[index]; if entry.member != Some(key) {return None;}
    let mut position = Vector3::default(); position.set_from_matrix_position(&entry.settings.matrix);
    Some(crate::battle::world::Member {alive:entry.frame(&mut world_ctx.battle).alive(),team:target_team(&world_ctx.fleet,s,entry),position:a(position),
        ..crate::battle::world::Member::default()})
}





/// The bounding sphere of a building's built model, in the model's frame.
pub(crate) fn model_sphere_in(units: &super::owner::Units, index: usize) -> Option<[f64; 4]> {
    f3::props_read(units).entries.get(index)?.settings.models[props::State::Built.index()].as_ref()?.sphere
}

/// Rule commands use the combat owner's index so targeting, collisions and
/// regeneration immediately observe edits to a placed object.
pub(crate) fn rule_team(units: &super::owner::Units, index: usize) -> f64 {
    f3::props_read(units).entries[index].team
}

fn assign_post_team(post: &mut Post, team: f64) {
    if post.team != team {
        post.team = team;
        post.neutralize = 0.0;
        post.progress = 0.0;
        post.toward = 0.0;
    }
}

pub(crate) fn rule_post_team(w: &mut crate::world::owner::World, post: Ref<Post>, team: f64)
    -> crate::battle::rules::objects::RuleResult<()> {
    let building = w.sim.store.post.get(post).unwrap().building;
    if let Some(index) = building.and_then(|r| f3::props_read(&w.units).index(&w.sim.store, RepairTarget::Building(r))) {
        rule_property(w, index, crate::battle::rules::objects::ObjectProperty::Team(team))?;
    }
    assign_post_team(w.sim.store.post.get_mut(post).unwrap(), team);
    Ok(())
}

pub(crate) fn rule_property(w: &mut crate::world::owner::World, index: usize,
    property: crate::battle::rules::objects::ObjectProperty) -> crate::battle::rules::objects::RuleResult<()> {
    use crate::battle::rules::objects::{ObjectProperty, RuleError};
    let entry = &mut f3::props_in(&mut w.units).entries[index];
    match property {
        ObjectProperty::Team(team) => {
            let target = entry.target;
            entry.team = team;
            entry.target_team = team;
            if let RepairTarget::Building(building) = target {
                for &post in &w.sim.store.command_posts.posts {
                    let p = w.sim.store.post.get_mut(post).unwrap();
                    if p.building == Some(building) { assign_post_team(p, team); }
                }
            }
            if let Some(battle) = w.ai.battle_mut() {
                battle.state.buildings.set_team(target, team);
            }
        }
        ObjectProperty::MaxHealth(max) => {
            entry.settings.max_health = max;
            let live = f4::live_in(&mut w.battle);
            let h = &entry.owner;
            if h.kind == F4ObjectKind::Trap {
                let current = live.traps.current(h).ok_or(RuleError::StaleHandle)?;
                live.traps.command(&current, |t| t.settings.max_health = max);
            } else {
                let current = live.buildings.current(h).ok_or(RuleError::StaleHandle)?;
                live.buildings.command(&current, |b| b.settings.max_health = max);
            }
        }
        ObjectProperty::MaxShield(n) if n.is_finite() && n >= 0.0 => {
            entry.shields.maximum = n; return Ok(());
        }
        ObjectProperty::CurrentShield(n) if n.is_finite() => {
            entry.shields.current = jsrt::js_max(0.0, n); return Ok(());
        }
        ObjectProperty::AddShield(n) if n.is_finite() => { entry.shields.recharge = n; return Ok(()); }
        ObjectProperty::MaxShield(_) | ObjectProperty::CurrentShield(_) | ObjectProperty::AddShield(_) => return Err(RuleError::InvalidValue),
        ObjectProperty::Collidable(enabled) => {
            let collision = w.fleet.collision.as_ref().ok_or(RuleError::NotAvailable)?;
            if !entry.bodies.iter().flatten().any(|b| collision.kernel_slot(b.slot).is_some()) {
                return Err(RuleError::NotAvailable);
            }
            entry.collidable = enabled;
        }
        _ => {
            if w.space.is_some() {
                return crate::space::rule_property_in(w, index, property);
            }
            return Err(RuleError::NotAvailable);
        }
    }
    let frame = entry.frame(&w.battle);
    commit_in(w, index, &frame);
    Ok(())
}

/// Core canonical building scalar fields read by the 2005 space attachment layer.
pub(crate) fn building_core_in(
    world_ctx: &crate::world::owner::World,
    index: usize,
) -> Option<(bool, props::State, f64, f64, i32, bool, u32)> {
    let entry = f3::props_read(&world_ctx.units).entries.get(index)?;
    let frame = entry.frame(&world_ctx.battle);
    Some((
        frame.alive() && frame.health > 0.0,
        frame.state,
        frame.health,
        entry.settings.max_health,
        entry.team as i32,
        entry.collidable,
        frame.target_generation.unwrap_or(1.0) as u32,
    ))
}

/// Resolves a building's `[built, destroyed, unbuilt]` collision kernel slots.
pub(crate) fn building_kernel_bodies_in(
    world_ctx: &crate::world::owner::World,
    index: usize,
) -> [Option<u32>; 3] {
    let Some(entry) = f3::props_read(&world_ctx.units).entries.get(index) else {
        return [None; 3];
    };
    let collision = world_ctx.fleet.collision.as_ref();
    let mut out = [None; 3];
    for (k, body) in entry.bodies.iter().enumerate() {
        out[k] = body.and_then(|b| collision.and_then(|c| c.kernel_of(b)));
    }
    out
}

/// Updates an animated building's world transform in canonical `f3_props`.
pub(crate) fn set_building_matrix_in(
    world_ctx: &mut crate::world::owner::World,
    index: usize,
    matrix: [f64; 16],
) {
    if let Some(entry) = f3::props_in(&mut world_ctx.units).entries.get_mut(index) {
        entry.settings.matrix = three::Matrix4 { elements: matrix };
    }
}

/// Routes post-shield hull damage from the 2005 space layer into canonical `f3_props`.
pub(crate) fn space_hit_in(
    world_ctx: &mut crate::world::owner::World,
    index: usize,
    hull_amount: f64,
    shield_damage: f64,
    floor_ratio: f64,
    attacker: Attacker,
    services: WorldServices<'_>,
) {
    mutate_swbf2(world_ctx, index, hull_amount, Some(attacker), None, Some((shield_damage, floor_ratio)), services);
}

/// Routes fusion-cutter healing from the 2005 space layer into canonical `f3_props`.
pub(crate) fn space_heal_in(
    world_ctx: &mut crate::world::owner::World,
    index: usize,
    next_health: f64,
    services: WorldServices<'_>,
) {
    mutate_in(world_ctx, index, next_health, None, None, services);
}

impl QueryWorld<'_, '_> {
    fn swbf2_target(&mut self, index: usize) -> live::Target {
        let buildings = f3::props_in(&mut self.w.units).entries.len();
        if index >= buildings {
            let r = super::f3_hulls::reference_in(&self.w.sim, index - buildings);
            let v = self.w.sim.store.vehicle.get(r).expect("repair hull");
            let mut matrix = three::Matrix4::default(); matrix.elements = v.matrix;
            return live::Target { alive:v.alive, state:None,
                health_type:super::f3_hulls::repairable_in(&self.w.units, r).then_some(live::Health::Vehicle),
                health:v.health, max_health:v.max_health, team:v.team.unwrap_or(0.0),
                body:Some(v.body.slot as usize), gunner:false, position:Vector3::new(v.position[0],v.position[1],v.position[2]), matrix };
        }
        let target = f3::props_read(&self.w.units).entries[index].target;
        let gunner = match target { RepairTarget::Turret(r) => crate::vehicles::module::f2::live_seats::turret_gunner_in(self.w, r).is_some(), _ => false };
        swbf2_building_target(self.w, index, gunner)
    }
}

/// The pilot's job must pass the same target, side and rebuild rules as the cutter.
pub(crate) fn repairable_station(w: &crate::world::owner::World, building: Ref<Building>, def: &live::Definition, team: f64) -> bool {
    let props = f3::props_read(&w.units);
    let Some(index) = props.index(&w.sim.store, RepairTarget::Building(building)) else { return false };
    let entry = &props.entries[index];
    entry.owner.kind == F4ObjectKind::Building
        && f4::station_in(&w.battle, &entry.owner).2.is_some_and(|s| s.health > 0.0 || s.ammo > 0.0)
        && live::repairs(def, &swbf2_building_target(w, index, false), team)
}

fn swbf2_building_target(w: &crate::world::owner::World, index: usize, gunner: bool) -> live::Target {
    let space_unrepairable = w.space.is_some()
        && crate::space::is_space_building_unrepairable(w, index);
    let entry = &f3::props_read(&w.units).entries[index];
    let frame = entry.frame(&w.battle);
    let unrepairable = entry.unrepairable
        || space_unrepairable
        || (w.space.is_some() && crate::space::is_building_unrepairable(entry.settings.max_health));
    let health_type = if (entry.settings.kind == props::Kind::Objective && !frame.alive()) || unrepairable { None } else {
        Some(match frame.state { props::State::Built => live::Health::Building,
            props::State::Destroyed => live::Health::Rebuild, props::State::Unbuilt => live::Health::Build })
    };
    let mut position = Vector3::default();
    position.set_from_matrix_position(&entry.settings.matrix);
    live::Target {
        alive: frame.alive(), state: Some(frame.state), health_type, health: frame.health,
        max_health: entry.settings.max_health, team: entry.team,
        body: entry.bodies[frame.state.index()].map(|b| b.slot as usize),
        gunner,
        position, matrix: entry.settings.matrix,
    }
}

mod legacy;
fn swbf2_buildings(world: &crate::world::owner::World) -> bool {
    world.units.map_world_bounds.is_some() || world.space.is_some() || world.battle.has_rule_events()
}


/// Native mission state that determines the outcome of a later hit or repair.
pub(crate) fn digest_mission(
    world: &crate::world::owner::World,
    digest: &mut crate::battle::script::state::MissionDigest,
) {
    if world.units.state.is_none() { return; }
    let entries = &f3::props_read(&world.units).entries;
    digest.field(&entries.len());
    for entry in entries {
        digest.field(&(&entry.owner, entry.team, entry.target_team, entry.self_piloted, entry.gunner,
            entry.collidable, entry.geometry_state, entry.shields.current, entry.shields.maximum,
            entry.shields.recharge, entry.settings.max_health));
        digest.field(&(entry.frame(&world.battle), entry.attacker(&world.battle)));
    }
}

pub(crate) fn mission_shields(units: &super::owner::Units, index: usize) -> Shields {
    f3::props_read(units).entries[index].shields
}

pub(crate) fn advance_mission_shields(units: &mut super::owner::Units, dt: f64) {
    for e in &mut f3::props_in(units).entries {
        let s = &mut e.shields;
        if e.geometry_state == props::State::Built && s.recharge != 0.0 { s.current = (s.current + dt * s.recharge).clamp(0.0, s.maximum); }
    }
}


pub(crate) fn install_shields(units: &mut super::owner::Units, index: usize, shields: Shields) {
    f3::props_in(units).entries[index].shields = shields;
}
pub(crate) fn restore_shield_after_rebuild(units: &mut super::owner::Units, index: usize) {
    let s = &mut f3::props_in(units).entries[index].shields;
    s.current = s.maximum;
}
pub(crate) fn set_mission_turret(units:&mut super::owner::Units,index:usize) {
    f3::props_in(units).entries[index].self_piloted=true;
}
pub(crate) fn set_unrepairable_in(units: &mut super::owner::Units, index: usize, unrepairable: bool) {
    if let Some(entry) = f3::props_in(units).entries.get_mut(index) {
        entry.unrepairable = unrepairable;
    }
}
pub(crate) fn is_unrepairable_in(units: &super::owner::Units, index: usize) -> bool {
    f3::props_try(units)
        .and_then(|p| p.entries.get(index))
        .is_some_and(|e| e.unrepairable)
}
pub(crate) fn is_target_unrepairable_in(
    units: &super::owner::Units,
    store: &Store,
    target: RepairTarget,
) -> bool {
    let Some(props) = f3::props_try(units) else { return false };
    props
        .index(store, target)
        .and_then(|i| props.entries.get(i))
        .is_some_and(|e| e.unrepairable)
}
/// Applies authored ODF `Collidable` to a building entry and synchronizes any
/// prepared collision bodies without emitting a runtime lifecycle effect.
pub(crate) fn set_collidable_in(world_ctx: &mut crate::world::owner::World, index: usize, collidable: bool) {
    let (bodies, state_index) = {
        let Some(entry) = f3::props_in(&mut world_ctx.units).entries.get_mut(index) else { return };
        entry.collidable = collidable;
        (entry.bodies, entry.frame(&world_ctx.battle).state.index())
    };
    let Some(collision) = world_ctx.fleet.collision.as_ref() else { return };
    let sync_collision_body = world_ctx.units.map_world_bounds.is_some();
    let world_idx = f3::collision_world_in(&world_ctx.units);
    for (look, body) in bodies.into_iter().enumerate() {
        let Some(kernel) = body.and_then(|b| collision.kernel_slot(b.slot)) else { continue };
        let world = &world_ctx.collision.state.worlds[world_idx];
        if let Some(order) = world.order.iter().position(|&slot| slot as usize == kernel) {
            let enabled = collidable && look == state_index;
            world_ctx.movement.flags_mut()[order] = u8::from(enabled);
            if sync_collision_body {
                world_ctx.collision.enable_body(kernel as u32, enabled);
            }
        }
    }
}
/// Each admitted mounted turret's live health, respawn time, and autonomous flag (read-only parity).
pub(crate) fn parity_turrets_in(units: &super::owner::Units) -> Vec<(u32, f64, f64, bool)> {
    let Some(props) = f3::props_try(units) else { return Vec::new() };
    props
        .entries
        .iter()
        .filter_map(|e| match e.target {
            RepairTarget::Turret(r) => Some((r.slot, e.settings.max_health, e.settings.respawn_time, e.self_piloted)),
            _ => None,
        })
        .collect()
}

pub(crate) fn commit_live_trap(w:&mut crate::world::owner::World,store:&Store,index:usize,h:&F4Handle,trap:traps::Trap) {
    if w.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) {
        f3::props_read(&w.units).entries[index].put_mission_trap(store,&mut w.battle,trap);
    } else {
        f4::put_trap_in(&mut w.battle,store,h,trap);
    }
}
