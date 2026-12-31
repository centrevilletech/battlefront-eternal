//! Persistent fleet scheduler. The generated slab is canonical; input contains
//! foreign facts only. No complete vehicle row is imported by an ordinary tick.
pub use crate::vehicles::f2_seats as seats;
pub mod live_seats;
pub mod firing;
pub mod riders;
pub(super) mod strikes;
#[cfg(test)]
mod steering_tests;
#[cfg(test)]
mod gun_mount_tests;
#[cfg(test)]
mod pad_side;
pub use crate::vehicles::f2_delta as delta;

use super::*;

const CAPACITY: usize = 262144;
const FLAG_POSES: u32 = 1 << F2PhaseFlag::Poses as u32;
const FLAG_COSMETIC: u32 = 1 << F2PhaseFlag::Cosmetic as u32;
const FLAG_FLIGHT: u32 = 1 << F2PhaseFlag::Flight as u32;
const FLAG_ASSISTS: u32 = 1 << F2PhaseFlag::Assists as u32;
// Vehicle.load resolves class data once. Working rows keep dynamic solver
// scratch, while revisions avoid reloading the row just stored by a substep.
// Spare rows permit synchronous damage hooks without aliasing the outer hull.
struct HullRow { leg_side: Vec<f64>, revision: u64, pool: Vec<Hull>, flight_class: crate::flight::FlightClass, config: Config, gear: Option<GearClip>, texts: crate::flight::store::FlightTextIds }

pub(crate) struct Scheduler {
    active: bool,
    io: Vec<f64>,
    descriptor: [f64; F2Phase::WORDS],
    publication: Option<crate::vehicles::f2_publication::Publication>,
    descs: Vec<super::super::spawn::SlotDesc>,
    pad_classes: Vec<Vec<(f64, StrId)>>,
    acc: f64,
    time: f64,
    pending: bool,
    publication_pending: bool,
    hull_rows: Vec<Option<HullRow>>,
    /// Per pad, how long its hull has stood empty away from the pad (a 2005 mission's abandonment clock; nothing
    /// in a 2004 battle reads it).
    empty_for: Vec<f64>,
}
impl Scheduler {
    pub(super) const fn new() -> Self {
        Self {
            active: false,
            io: Vec::new(),
            descriptor: [0.0; F2Phase::WORDS],
            publication: None,
            descs: Vec::new(),
            pad_classes: Vec::new(),
            acc: 0.0,
            time: 0.0,
            pending: false,
            publication_pending: false,
            hull_rows: Vec::new(),
            empty_for: Vec::new(),
        }
    }
}

/// Vehicle construction resolves its class and flight keys once. Spare working
/// rows let a synchronous damage hook reenter without borrowing the outer hull.
fn register_hull_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>) {
    let s = &mut world_ctx.sim; let v = s.store.vehicle.get(r).unwrap();
    let name = String::from_utf16_lossy(s.strings.units(v.name));
    let class = world_ctx.fleet.classes.get_or_insert_with(HashMap::new).get(&name).expect("registered hull class");
    let (config, gear) = if v.flying { Fleet::flight_keys(world_ctx.movement.family(), &mut world_ctx.fleet.flight_keys, &mut world_ctx.fleet.defs, &mut world_ctx.fleet.templates, &name) } else { (Config::default(), None) };
    let flight_class = if v.flying { crate::flight::config::flight_class(&name) } else { crate::flight::FlightClass::default() };
    let leg_count = world_ctx.fleet.poses.get(r.slot as usize).and_then(|p|p.as_ref())
        .and_then(|p|p.pose.leg_pairs.as_ref()).map_or(0,|legs|legs.at.len());
    let mut pool = Vec::with_capacity(4);
    for _ in 0..4 {
        let mut hull = Hull::from_store(r,v,class,0);
        hull.leg_side_scratch.reserve(leg_count);
        hull.support_heights.reserve(leg_count);
        if v.flying { hull.target_scratch.reserve(if crate::units::f3::active_in(&world_ctx.units) { s.store.units.list.len() } else { world_ctx.fleet.members.len() }); }
        pool.push(hull);
    }
    let texts = crate::flight::store::FlightTextIds::new(&mut world_ctx.sim.strings);
    let rows = &mut world_ctx.fleet.scheduler.hull_rows;
    if rows.len() <= r.slot as usize { rows.resize_with(r.slot as usize + 1, || None); }
    rows[r.slot as usize] = Some(HullRow { leg_side:Vec::with_capacity(leg_count), revision: 1, pool, flight_class, config, gear, texts });
    let inputs = &mut world_ctx.fleet.flight_inputs;
    if inputs.len() <= r.slot as usize { inputs.resize(r.slot as usize + 1,None); }
    let count = world_ctx.fleet.scheduler.hull_rows.iter().flatten().count();
    reserve_phase_in(world_ctx, count);
}
fn reserve_phase_in(world_ctx: &mut crate::world::owner::World, count: usize) {
    // Vehicles.update keeps these five phase lists between calls. Reserve
    // them at hull construction too; warming a tick would hide their first
    // allocation from ordinary scheduler tests.
    {
        let refs = &mut world_ctx.fleet.phase_refs; refs.reserve(count.saturating_sub(refs.len()));
        let mine = &mut world_ctx.fleet.phase_mine; mine.reserve(count.saturating_sub(mine.len()));
        let posed = &mut world_ctx.fleet.phase_posed; posed.reserve(count.saturating_sub(posed.len()));
        let phase_locks = &mut world_ctx.fleet.phase_locks; phase_locks.reserve(count.saturating_sub(phase_locks.len()));
        let locks = &mut world_ctx.fleet.locks;
        locks.reserve((F2LockHeader::WORDS + count * F2Lock::WORDS).saturating_sub(locks.len()));
    }
}
// Units.add grows the canonical registry at construction. Reserve every
// flight target buffer there, so a late pilot or a first lock cannot grow it
// during Vehicles.update. Cache entries reset without changing their storage.
pub(crate) fn reserve_registry_in(world_ctx: &mut crate::world::owner::World, count: usize) {
    if !active_in(&world_ctx.fleet) { return; }
    for row in world_ctx.fleet.scheduler.hull_rows.iter_mut().flatten() {
        for hull in &mut row.pool {
            if hull.flying { hull.target_scratch.reserve(count); }
        }
    }
    let wanted = &mut world_ctx.fleet.aim_wanted;
    wanted.reserve(count.saturating_sub(wanted.len()));
    let cache = &mut world_ctx.fleet.aim_cache;
    cache.resize(count.max(cache.len()),None);
    live_seats::reserve_riders_in(world_ctx, count);
}
/// SeatLease.origin/forward read the retained simulation rig at their source
/// observation point. Native AI never asks a facade to update that geometry.
pub(crate) fn seat_origin_in(world_ctx: &mut crate::world::owner::World, life:crate::vehicles::f2_seats::HullLife,index:usize)->Option<three::Vector3> {
    seat_origin_owned_in(&mut world_ctx.fleet, &world_ctx.sim.store,life,index)
}
pub(crate) fn seat_forward_in(world_ctx: &mut crate::world::owner::World, life:crate::vehicles::f2_seats::HullLife,index:usize)->Option<three::Vector3> {
    seat_forward_owned_in(&mut world_ctx.fleet, &world_ctx.sim.store,life,index)
}
// Vehicle.seatEye observes retained seat geometry and a few current scalars.
// AI already owns Store here: exchanging the entire Store and loading a
// solver Hull for every sensor poll needlessly moves unrelated state.
pub(crate) fn seat_origin_owned_in(fleet: &mut super::Fleet, store:&Store,life:crate::vehicles::f2_seats::HullLife,index:usize)->Option<three::Vector3> {
    let row=store.vehicle.get(life.vehicle)?;
    if row.target_generation!=life.life||index>=row.seats.len() {return None;}
    let pose=&fleet.poses.get(life.vehicle.slot as usize)?.as_ref()?.pose;
    let view=pose.seats.get(index)?;
    let q=three::Quaternion::new(row.quaternion[0],row.quaternion[1],row.quaternion[2],row.quaternion[3]);
    let seat=&row.seats[index];let aim=(index!=0).then_some((seat.aim_yaw,seat.pitch,view));
    let frame=crate::vehicles::pose::seat_frame_values(&vec(&row.position),&q,row.flying,row.yaw,aim);
    let mut eye=view.eye;eye.apply_matrix4(&frame);Some(eye)
}
// Vehicle.seatForward keeps the flyer's pilot quaternion special case and
// the source aim-vector arithmetic for every other seat. Preserve the same
// pose-presence gate even though this observation needs no rig mutation.
pub(crate) fn seat_forward_owned_in(fleet: &mut super::Fleet, store:&Store,life:crate::vehicles::f2_seats::HullLife,index:usize)->Option<three::Vector3> {
    let row=store.vehicle.get(life.vehicle)?;
    if row.target_generation!=life.life||index>=row.seats.len() {return None;}
    fleet.poses.get(life.vehicle.slot as usize)?.as_ref()?;
    if row.flying&&index==0 {
        let mut out=three::Vector3::new(0.,0.,1.);
        out.apply_quaternion(&three::Quaternion::new(row.quaternion[0],row.quaternion[1],row.quaternion[2],row.quaternion[3]));Some(out)
    }else {let seat=&row.seats[index];Some(crate::vehicles::pose::aim_vector(seat.aim_yaw,seat.pitch))}
}

// initFlight uses immutable class/gear handles. GearClip shares its clip by
// reference count; copying this handle allocates no animation or key table.
// Mutable flight state continues to come from the canonical vehicle row.
pub(crate) fn flight_keys_for_in(fleet: &super::Fleet, r: Ref<Vehicle>) -> (Config, Option<GearClip>) { fleet.scheduler.flight_keys_for(r) }
// Pilot observations need class handling only, not the retained gear clip or
// a mutable solver hull. The caller validates the canonical hull generation.
pub(crate) fn flight_config_in(world_ctx: &mut crate::world::owner::World, r:Ref<Vehicle>)->Option<Config> {
    Some(world_ctx.fleet.scheduler.hull_rows.get(r.slot as usize)?.as_ref()?.config)
}
/// Write flight enums through the construction-time text handles.
pub(crate) fn store_flight_in(world_ctx: &mut crate::world::owner::World, hull: &Hull) { world_ctx.fleet.scheduler.store_flight(&mut world_ctx.sim.store, hull) }
// Vehicles.update can revisit a hull several times in one tick. Reload after
// an external canonical write, but reuse the current working row across native
// substeps. A callback never receives a borrow into this pool.
pub(crate) fn take_hull_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, index: usize) -> Hull { world_ctx.fleet.scheduler.take_hull(&world_ctx.sim.store, r, index) }
// Hull.to_store keeps the canonical optional leg list absent until the
// original standOnLegs observation. Its cold buffer survives that absence.
pub(crate) fn prepare_leg_store_in(fleet: &mut super::Fleet, hull: &Hull, vehicle: &mut Vehicle) { fleet.scheduler.prepare_leg_store(hull, vehicle) }
pub(crate) fn recycle_in(world_ctx: &mut crate::world::owner::World, hull: Hull) { world_ctx.fleet.scheduler.recycle(hull) }

/// Cold pad-to-post links used by F2Sim's host input writer.
pub(crate) fn pad_post_names_in(fleet: &super::Fleet) -> impl Iterator<Item = Option<&str>> {
    fleet.scheduler.descs.iter().map(|pad| pad.post.as_deref())
}

pub(crate) fn active_in(fleet: &super::Fleet) -> bool { fleet.scheduler.active }
/// WaterState.step precedes the native fleet span. The enclosing world sets
/// this generated scalar after advancing water, before F3 calls F2's entry.
pub(crate) fn world_level_in(world_ctx: &mut crate::world::owner::World, level:f64) {
    if active_in(&world_ctx.fleet) {world_ctx.fleet.scheduler.io[F2Input::LEVEL]=level;}
}

// Seat commands and cable writes can change canonical fields outside physics.
// Invalidate working copies as well as publication, since the next native
// substep must see those changes even if a mirror was already published.
pub(crate) fn mark_in(fleet: &mut crate::vehicles::module::Fleet, r: Ref<Vehicle>) { fleet.scheduler.mark(r) }
/// A completed native substep already has the canonical dynamic fields. Keep
/// that working row current; other spare rows reload only after a real write.
pub(crate) fn stored_in(fleet: &mut crate::vehicles::module::Fleet, hull: &Hull) { fleet.scheduler.stored(hull) }
pub(crate) fn mark_changed_in(fleet: &mut crate::vehicles::module::Fleet, r: Ref<Vehicle>) { mark_in(fleet, r); }
pub(crate) fn has_pending_in(world_ctx: &mut crate::world::owner::World)->bool { world_ctx.fleet.scheduler.has_pending() }
pub(crate) fn pending_in(fleet: &mut crate::vehicles::module::Fleet) { { fleet.scheduler.pending = true; } }
// VehicleTarget queries reuse the same invalidation stamp as working hulls.
// Physics stores and seat/damage commands already advance it before readers.
pub(crate) fn revision_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>) -> u64 { world_ctx.fleet.scheduler.revision(r) }
// F3's Unit.onMoved barrier need not republish an untouched fleet. Damage or
// seat work marks this bit; its next mirror barrier flushes those rows once.
pub(crate) fn publish_pending_in(world_ctx: &mut crate::world::owner::World) {
    let deferred=crate::world::deferred_in(&world_ctx.tick);
    if active_in(&world_ctx.fleet) && (world_ctx.fleet.scheduler.pending || (!deferred && world_ctx.fleet.scheduler.publication_pending)) { publish_in(world_ctx); }
}

/// Vehicle construction registers its row without rewriting other pads or hulls.

pub(crate) fn f2_register_in(world_ctx: &mut crate::world::owner::World, slot: u32, generation: u32, prepared: u32) {
    let r = Ref::new(slot, generation);
    let s = &mut world_ctx.sim;
    let v = s.store.vehicle.get(r).expect("registered F2 hull");
    let pad = v.slot_index as usize;
    let name = v.name;
    if prepared == 0 && !s.store.vehicles.vehicles.contains(&r) { s.store.vehicles.vehicles.push(r); }
    if !s.store.vehicles.slots[pad].variants.entries.iter().any(|&(n, _)| n == name) {
        s.store.vehicles.slots[pad].variants.entries.push((name, r));
    }
    let legs = world_ctx.fleet.poses.get(slot as usize).and_then(|p|p.as_ref())
        .and_then(|p|p.pose.leg_pairs.as_ref()).map_or(0,|legs|legs.at.len());
    world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default).register(&s.store, r, legs);
    register_hull_in(world_ctx, r);
    let count = world_ctx.fleet.scheduler.hull_rows.iter().flatten().count();
    let fleet = &mut world_ctx.sim.store.vehicles.vehicles;
    fleet.reserve(count.saturating_sub(fleet.len()));
}

// CollisionWorld keeps the active body order separate from cold variant
// geometry. Triangle and broadphase storage must cover both before a tick.

pub(crate) fn f2_prepare_body_in(world_ctx: &mut crate::world::owner::World, kernel: u32) {
    let c = world_ctx.fleet.collision.as_mut().expect("prepared fleet collision");
    let state = &mut world_ctx.collision.state;
    let w = &mut state.worlds[c.world];
    w.order.retain(|&slot| slot != kernel);
    assert!(!w.prepared.contains(&kernel));
    w.prepared.push(kernel);
    w.order.reserve(w.prepared.len());
    w.version += 1;
    crate::collision::broad::prepare(state,c.world);
    prepare_collision_in(world_ctx);
}

// Vehicles.variant becomes a native activation when a prepared pad first
// chooses this class. Its facade is bound by the structural birth journal.
fn activate_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>) {
    let index = world_ctx.sim.store.vehicles.vehicles.len();
    world_ctx.sim.store.vehicles.vehicles.push(r);
    live_seats::activate_in(world_ctx, r,index);
    crate::units::f3_hulls::activate_in(world_ctx, r,index);
    // Cold publication may have reused a working row. Reload the new target
    // id before spawn stores its first active life back into the slab.
    mark_in(&mut world_ctx.fleet, r);
}

/// Allocate once while loading. The stable descriptor points at input and at
/// each publication; output blocks may move, so their pointers are republished.

// Vehicles construction supplies pad descriptions and fixed class names.
// The descriptor is a generated record; buffers are battle-local.
pub(crate) fn f2_init_in(world_ctx: &mut crate::world::owner::World, json: u32, time: f64, acc: f64) -> Option<&[f64]> {
    let text = String::from_utf16_lossy(world_ctx.sim.strings.units(StrId(json)));
    let value = bfe_content::json::parse(&text).expect("F2 pad descriptions");
    let ds: Vec<_> = value.as_array().expect("F2 pads").iter().map(super::super::spawn::SlotDesc::of).collect();
    let names = ds.iter().map(|d| d.classes.iter().filter_map(|(key, name)| {
        let team = bfe_content::js::string_to_number(key);
        (bfe_content::js::number_to_string(team) == *key && !name.is_empty()).then(|| (team, world_ctx.sim.strings.intern_str(name)))
    }).collect()).collect();
    {
        world_ctx.fleet.scheduler.pad_classes = names;
        world_ctx.fleet.scheduler.descs = ds;
        world_ctx.fleet.scheduler.active = true;
        world_ctx.fleet.scheduler.time = time;
        world_ctx.fleet.scheduler.acc = acc;
    }
    world_ctx.fleet.scheduler.io.resize(CAPACITY, 0.0);
    // An empty fleet can still own stationary crews. Its first phase writes
    // the lock header even without a hull, so reserve that header here too.
    reserve_phase_in(world_ctx, world_ctx.sim.store.vehicles.vehicles.len());
    world_ctx.sim.events.reserve(262144, FfShot::WORDS, 1024);
    prepare_collision_in(world_ctx);
    world_ctx.fleet.scheduler.descriptor[F2Phase::CAPACITY] = CAPACITY as f64;
    // Vehicles construction owns the initial complete mirror. Later incoming
    // damage can then send a sparse delta even before Vehicles.update runs.
    publish_in(world_ctx);
    Some(&world_ctx.fleet.scheduler.descriptor[..])
}

// The phase descriptor and the banks it names, for a native host that reads
// them by name rather than by address (Context::read_bank); None before the
// owner that fills a bank is prepared.
pub(crate) fn descriptor_bank_in(world_ctx: &crate::world::owner::World) -> &[f64] { &world_ctx.fleet.scheduler.descriptor[..] }
pub(crate) fn hulls_bank_in(world_ctx: &crate::world::owner::World) -> Option<&[f64]> { world_ctx.fleet.scheduler.publication.as_ref().map(|p| &p.hulls.words[..]) }
pub(crate) fn pads_bank_in(world_ctx: &crate::world::owner::World) -> Option<&[f64]> { world_ctx.fleet.scheduler.publication.as_ref().map(|p| &p.pads.words[..]) }
pub(crate) fn lives_bank_in(world_ctx: &crate::world::owner::World) -> Option<&[f64]> { world_ctx.fleet.scheduler.publication.as_ref().map(|p| &p.lives.words[..]) }
pub(crate) fn seats_bank_in(world_ctx: &crate::world::owner::World) -> Option<&[f64]> { live_seats::descriptor_bank(&world_ctx.fleet) }
pub(crate) fn seats_child_bank_in<'w>(world_ctx: &'w crate::world::owner::World, which: &str) -> Option<&'w [f64]> { live_seats::child_bank(&world_ctx.fleet, which) }
pub(crate) fn seats_input_bank_in(world_ctx: &mut crate::world::owner::World) -> Option<&mut [f64]> { live_seats::input_bank_mut(&mut world_ctx.fleet) }
pub(crate) fn fleet_input_bank_in(world_ctx: &mut crate::world::owner::World) -> &mut [f64] { &mut world_ctx.fleet.scheduler.io[..] }
/// Firing inputs are a subsegment of F2Input, not the fleet query bank.
/// Offsets come from the generated header; malformed or full banks refuse.
pub fn firing_input_bank_mut_in(world_ctx: &mut crate::world::owner::World) -> Option<&mut [f64]> {
    let words = &mut world_ctx.fleet.scheduler.io;
    if words.len() < F2Input::WORDS { return None; }
    let input = F2Input::take(words, &[]);
    if (input.firing as usize) < F2Input::WORDS { return None; }
    words.get_mut(input.firing as usize..input.end as usize)
}
pub fn firing_write_inputs_in(world_ctx: &mut crate::world::owner::World, changes: &[FfWeaponChange]) -> bool {
    let io = &mut world_ctx.fleet.scheduler.io;
    if io.len() < F2Input::WORDS { return false; }
    let input = F2Input::take(io, &[]);
    let start = input.firing as usize;
    if start < F2Input::WORDS || input.end < input.firing || input.end as usize > io.len() { return false; }
    let Some(words) = io.get_mut(start..) else { return false };
    if words.len() < FfInputs::WORDS || changes.len() > (words.len() - FfInputs::WORDS) / FfWeaponChange::WORDS { return false; }
    FfInputs { count: changes.len() as u32 }.put(words, &mut Vec::new());
    for (row, change) in words[FfInputs::WORDS..].chunks_exact_mut(FfWeaponChange::WORDS).zip(changes) {
        change.put(row, &mut Vec::new());
    }
    io[F2Input::END] = (start + FfInputs::WORDS + changes.len() * FfWeaponChange::WORDS) as f64;
    true
}
pub(crate) fn bodies_bank_in(world_ctx: &crate::world::owner::World) -> &[f64] { &world_ctx.fleet.changes[..] }
pub(crate) fn firing_weapons_bank_in(world_ctx: &mut crate::world::owner::World) -> Option<&[f64]> { world_ctx.fleet.firing.as_ref()?; Some(firing::weapons_words_in(world_ctx)) }
pub(crate) fn firing_cables_bank_in(world_ctx: &mut crate::world::owner::World) -> Option<&[f64]> { world_ctx.fleet.firing.as_ref()?; Some(firing::cables_words_in(world_ctx)) }
pub(crate) fn firing_bank_in(world_ctx: &mut crate::world::owner::World) -> Option<&[f64]> { world_ctx.fleet.firing.as_ref()?; Some(firing::phase_words_in(world_ctx)) }

/// Publish without a getter crossing from JS, also before a synchronous hook.
/// No reference to the store survives a foreign call.
// Flush the pending touched rows before exposing addresses. Native callbacks
// can publish recursively, so every block represents this flush rather than
// an append-only fleet snapshot that a later hook might read again.
pub(crate) fn publish_in(world_ctx: &mut crate::world::owner::World) {
    if crate::world::deferred_in(&world_ctx.tick) {
        live_seats::sample_changed_in(world_ctx);
        // Pose readers observed this logical barrier. Only facade encoding
        // stays pending; later empty native barriers must not resample rigs.
        world_ctx.fleet.scheduler.pending=false;world_ctx.fleet.scheduler.publication_pending=true;return;
    }

    // A Unit barrier can read this descriptor again without any fleet write.
    // Readers consume each publication once, retaining later foreign AI edits.
    world_ctx.fleet.scheduler.descriptor[F2Phase::VERSION] = (world_ctx.fleet.scheduler.descriptor[F2Phase::VERSION] as u32).wrapping_add(1) as f64;
    firing::phase_ptr_in(world_ctx);
    // The final world flush encodes the sample already observed by rounds.
    // A new native write still requires its ordinary observation first.
    let sampled=world_ctx.fleet.scheduler.publication_pending&&!world_ctx.fleet.scheduler.pending;
    live_seats::publish_sampled_in(world_ctx, sampled);
    let p = world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default);
    // The changed hulls, lives and pads were encoded here as deltas for the
    // JavaScript host. Nothing native reads them.
    p.discard(&mut world_ctx.sim.store);
    veh_changes_in(world_ctx);
    world_ctx.fleet.scheduler.descriptor[F2Phase::ACC] = world_ctx.fleet.scheduler.acc;
    world_ctx.fleet.scheduler.descriptor[F2Phase::FLIGHT_ACC] = world_ctx.fleet.flight_acc;
    world_ctx.fleet.scheduler.descriptor[F2Phase::TIME] = world_ctx.fleet.scheduler.time;
    world_ctx.fleet.scheduler.pending=false;world_ctx.fleet.scheduler.publication_pending=false;
}

// Shared publication completes every retained bank once. Only the facade
// turns those completed banks into linear-memory offsets for its readers.

/// Fresh pose output exists only after spawn rendering or the complete phase.
// Vehicle.aimTick/render already completed the retained rig. Publish compact
// camera and scalar pose changes at the pre-fire slot, allowing unit raycasts
// and synchronous fired listeners to read current state.
fn publish_posed_in(world_ctx: &mut crate::world::owner::World) {
    publish_in(world_ctx);
}

/// Only pad clocks are changed here. The JS registry/weapons receive a life
/// notification; they never construct or step the hull's new mutable state.
// Vehicles.spawnSlots runs before latching. Pad choice and obstruction order
// are observable: keep pad order, first matching class, occupant exclusion and
// the delayed retry without resetting another hull's pending seat samples.
/// A 2005 pad's hull left empty away from its pad decays: past the pad's `ExpireTimeEnemy` while it stands in
/// the ground of a post an enemy holds, past its `ExpireTimeField` anywhere else, it loses its health over the
/// pad's `DecayTime`, and the pad starts its respawn clock when it is gone (the same rule the Space battlefield
/// keeps for its craft). INFERRED from the keys' names and the Space road's reading; the hull on its pad, or held
/// by anyone, never expires.
fn abandoned_in(world_ctx: &mut crate::world::owner::World, dt: f64, mut services: Option<&mut crate::units::f3::WorldServices<'_>>) {
    const HOME: f64 = 8.0;
    if world_ctx.event_rules().is_none() { return; }
    let count = world_ctx.fleet.scheduler.descs.len();
    world_ctx.fleet.scheduler.empty_for.resize(count, 0.0);
    for i in 0..count {
        let d = &world_ctx.fleet.scheduler.descs[i];
        let (pad, enemy, field, decay) = ([d.matrix[12], d.matrix[14]], d.expire_enemy, d.expire_field, d.decay_time);
        if enemy.is_none() && field.is_none() { continue; }
        let Some(r) = world_ctx.sim.store.vehicles.slots[i].vehicle else { continue };
        let Some(v) = world_ctx.sim.store.vehicle.get(r) else { continue };
        let at_home = (v.position[0] - pad[0]).abs() < HOME && (v.position[2] - pad[1]).abs() < HOME;
        if !v.alive || v.dying > 0.0 || at_home || v.seats.iter().any(|seat| seat.lease.is_some()) {
            world_ctx.fleet.scheduler.empty_for[i] = 0.0;
            continue;
        }
        let (team, position, max_health) = (v.pad_team.or(v.team).unwrap_or(0.0), v.position, v.max_health);
        let at = Vector3::new(position[0], position[1], position[2]);
        let in_enemy_ground = world_ctx.sim.store.post.iter()
            .any(|(_, post)| post.team != 0.0 && post.team != team && crate::battle::posts::contains(post, &at));
        let empty = world_ctx.fleet.scheduler.empty_for[i] + dt;
        world_ctx.fleet.scheduler.empty_for[i] = empty;
        let limit = if in_enemy_ground { enemy } else { field };
        if !limit.is_some_and(|limit| limit > 0.0 && empty > limit) { continue; }
        let rate = max_health / decay.filter(|decay| *decay > 0.0).unwrap_or(1.0);
        if let Some(services) = services.as_mut() {
            crate::units::f3_hulls::mutate_in(world_ctx, r, rate * dt, Some(crate::gen::OrdnanceOwner::Null), services.reborrow());
        }
    }
}

fn spawns_in(world_ctx: &mut crate::world::owner::World, dt: f64,mut services:Option<&mut crate::units::f3::WorldServices<'_>>) {
    abandoned_in(world_ctx, dt, services.as_mut().map(|services| &mut **services));

    let header = F2Input::take(&mut world_ctx.fleet.scheduler.io, &[]);
    let occupant = if crate::units::f3::active_in(&world_ctx.units) {
        crate::units::f3::spawn_occupant_in(world_ctx)
    } else { header.occupant.as_ref().map(vec) };
    for i in 0..world_ctx.fleet.scheduler.descs.len() {
        let d = &world_ctx.fleet.scheduler.descs[i];
        let slot = &world_ctx.sim.store.vehicles.slots[i];
        let (vehicle, left) = (slot.vehicle, slot.remaining);
        if vehicle.and_then(|r| world_ctx.sim.store.vehicle.get(r)).is_some_and(|v| v.alive) { continue; }
        let remaining = v8math::max(0.0, left - dt);
        if remaining.to_bits() != world_ctx.sim.store.vehicles.slots[i].remaining.to_bits() { world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default).pad(i); }
        world_ctx.sim.store.vehicles.slots[i].remaining = remaining;
        if remaining > 0.0 || vehicle.and_then(|r| world_ctx.sim.store.vehicle.get(r)).is_some_and(|v| v.dying > 0.0) { continue; }
        let at = header.pads as usize + i * F2PadTeam::WORDS;
        let pad_team = F2PadTeam::take(&world_ctx.fleet.scheduler.io[at..], &[]);
        let team = if pad_team.has_team { pad_team.team }
            else if d.team.is_some_and(super::super::hull::truthy) { d.team.unwrap() }
            else if d.classes.len() == 1 { bfe_content::js::string_to_number(&d.classes[0].0) } else { 0.0 };
        let names = &world_ctx.fleet.scheduler.pad_classes[i];
        let Some(&(_, name_id)) = names.iter().find(|(n, _)| *n == team || n.is_nan() && team.is_nan()) else { continue };
        let find = |store: &Store| store.vehicles.slots[i].variants.entries.iter().find(|(n, _)| *n == name_id).map(|(_, r)| *r);
        let r = match find(&world_ctx.sim.store) {
            Some(r) => r,
            None => {
                publish_in(world_ctx);
                import_f2_variant(&F2Variant { pad: i as f64, name: name_id });
                find(&world_ctx.sim.store).expect("F2 construction must register its handle")
            }
        };
        if !world_ctx.sim.store.vehicles.vehicles.contains(&r) {
            activate_in(world_ctx, r);
            // Prepared policy follows the mixed-registry birth at this source
            // slot, before any later AI/seat query can observe the new hull.
            if let Some(ai)=services.as_mut().and_then(|services|services.ai.as_mut()) {ai.hull_born(r,crate::units::f3_hulls::member_in(&world_ctx.units, r));}
        }
        let v = world_ctx.sim.store.vehicle.get(r).expect("F2 variant");
        let (center, size, radius, flying) = (v.center, v.size, v.radius, v.flying);
        let m = world_ctx.fleet.scheduler.descs[i].matrix;
        // Footprints use canonical hull matrices, including variants retained on
        // other pads. Do not test the scene's presented rig or rebuild collision
        // bounds through JS while deciding whether this life may spawn.
        let blocked = world_ctx.sim.store.vehicles.vehicles.iter().any(|&other| {
            if other == r { return false; }
            let b = world_ctx.sim.store.vehicle.get(other).expect("F2 hull");
            b.alive && super::super::spawn::footprints_overlap(&vec(&center), &vec(&size), &m, &vec(&b.center), &vec(&b.size), &b.matrix)
        });
        let near = occupant.is_some_and(|p| p.distance_to_squared(&Vector3::new(m[12], m[13], m[14])) < v8math::pow(radius + 1.0, 2.0));
        // A 2005 mission also waits for any soldier on foot who stands where the hull would appear: set down
        // inside its body he could not walk out.
        let covered = !blocked && !near && world_ctx.event_rules().is_some() && {
            let mut living = Vec::new();
            world_ctx.living_soldiers(&mut living);
            living.iter().any(|b| !b.seated && super::super::spawn::footprints_overlap(&vec(&center), &vec(&size), &m,
                &Vector3::new(0.0, 1.0, 0.0), &Vector3::new(0.8, 2.0, 0.8),
                &[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., b.position[0], b.position[1], b.position[2], 1.]))
        };
        if blocked || near || covered { world_ctx.sim.store.vehicles.slots[i].remaining = 1.0; world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default).pad(i); continue; }
        world_ctx.sim.store.vehicles.slots[i].vehicle = Some(r);
        world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default).pad(i);
        let index = world_ctx.sim.store.vehicles.vehicles.iter().position(|&x| x == r).unwrap();
        let mut hull = if flying { load_flyer_in(world_ctx, r, index) } else { load_in(world_ctx, r, index) };
        let mut p = world_ctx.fleet.poses[r.slot as usize].take().expect("F2 retained rig");
        hull.pose = Some(p.pose);
        let row = world_ctx.fleet.scheduler.hull_rows[r.slot as usize].as_ref().unwrap();
        let (flight_class, config) = (row.flight_class, row.config);
        hull.spawn_prepared(&mut JsWorld::new_in(world_ctx, u32::MAX),team,&m,flight_class,config);
        p.generation = hull.target_generation;
        p.pose = hull.pose.take().unwrap();
        world_ctx.fleet.poses[r.slot as usize] = Some(p);
        // Ground spawn initializes flight fields too.
        store_in(world_ctx, &hull);
        let s = &mut world_ctx.sim;
        let v = s.store.vehicle.get_mut(r).unwrap();
        if hull.flying {
            v.flight_class = Some(hull.flight.class);
            v.min_speed = Some(hull.flight.min_speed); v.mid_speed = Some(hull.flight.mid_speed);
            v.boost_speed = Some(hull.flight.boost_speed); v.speed = hull.speed; v.turn_rate = hull.turn_rate;
        }
        store_flight_in(world_ctx, &hull);
        if crate::units::f3::active_in(&world_ctx.units) {
            // Vehicle.spawn resets retained mounted rows before latching.
            // It must not rebuild JS weapons or reenter module exports here.
            firing::reset_life_in(world_ctx, r,world_ctx.sim.store.vehicle.get(r).unwrap().target_generation);
        } else { publish_posed_in(world_ctx); }
        recycle_in(world_ctx, hull);
        if world_ctx.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) { crate::units::f3_hulls::mission_hull_spawn(world_ctx,r); }
        if !crate::units::f3::active_in(&world_ctx.units) { import_f2_life(&VehHull { hull: index as f64 }); }
    }
}

// Vehicles' insertion sequence is independent of slab slot reuse.
pub(crate) fn hull_reference_in(world_ctx: &mut crate::world::owner::World, index: usize) -> Ref<Vehicle> {
    world_ctx.sim.store.vehicles.vehicles[index]
}

pub(crate) fn respawn_clock_in(world_ctx: &mut crate::world::owner::World, hull: usize) {
    let r = world_ctx.sim.store.vehicles.vehicles[hull];
    let pad = world_ctx.sim.store.vehicle.get(r).unwrap().slot_index as usize;
    world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default).pad(pad);
    world_ctx.sim.store.vehicles.slots[pad].remaining = world_ctx.fleet.scheduler.descs[pad].respawn_time;
}

/// Consume only foreign state. Layout is deliberately separate from vehicle
/// rows, so adding a hull field cannot silently turn this into a full import.
// The input records contain retained registry changes and foreign control
// facts. They cannot overwrite physics, lease or weapon ownership. Reset lazy
// aim-query scratch for this phase without allocating a new registry vector.
fn foreign_in(world_ctx: &mut crate::world::owner::World) {
    let h = F2Input::take(&mut world_ctx.fleet.scheduler.io, &[]);
    if !crate::units::f3::active_in(&world_ctx.units) {
    let members = &mut world_ctx.fleet.members;
    members.resize(h.member_length as usize, MemberRow { kind: 0, id: 0.0, generation: None, alive: false, team: None, hull: u32::MAX, point: Vector3::default() });
    for i in 0..h.member_count as usize {
        let a = F2Member::take(&world_ctx.fleet.scheduler.io[h.members as usize + i * F2Member::WORDS..], &[]);
        members[a.index as usize] = MemberRow { kind: a.kind as u8, id: a.id, generation: (!a.generation.is_nan()).then_some(a.generation), alive: a.alive,
            team: team(if a.has_team { 1.0 } else { 0.0 }, a.team), hull: a.hull as u32, point: vec(&a.point) };
    }
    // Candidate storage belongs to fleet/registry construction, even when a
    // craft stays empty for many ticks before its first pilot takes control.
    for row in world_ctx.fleet.scheduler.hull_rows.iter_mut().flatten() {
        for hull in &mut row.pool { if hull.flying { hull.target_scratch.reserve(h.member_length as usize); } }
    }
    let wanted = &mut world_ctx.fleet.aim_wanted;
    if wanted.capacity() < h.member_length as usize { wanted.reserve((h.member_length as usize).saturating_sub(wanted.len())); }
    live_seats::reserve_riders_in(world_ctx, h.member_length as usize);
    // FlightWorld caches canonical Unit aim points even when the foreign
    // member block is empty. Its capacity was reserved at registry creation.
    let count=if crate::units::f3::active_in(&world_ctx.units) { world_ctx.sim.store.units.list.len() } else { h.member_length as usize };
    let cache = &mut world_ctx.fleet.aim_cache;
    // A later native birth can be observed before the next fleet input.
    // Retain the admitted future range as well as the current registry.
    cache.resize(count.max(cache.len()), None); cache.fill(None);
    let teams = &mut world_ctx.fleet.teams; teams.clear();
    for i in 0..h.team_count as usize { let t = F2PadTeam::take(&world_ctx.fleet.scheduler.io[h.teams as usize + i * F2PadTeam::WORDS..], &[]); teams.push(team(if t.has_team { 1.0 } else { 0.0 }, t.team)); }
    let rel = &mut world_ctx.fleet.relations; rel.clear();
    rel.extend_from_slice(&world_ctx.fleet.scheduler.io[h.relations as usize..h.relations as usize + teams.len() * teams.len()]);
    } else {
        { world_ctx.fleet.aim_cache.fill(None); }
    }
    let given = &mut world_ctx.fleet.flight_inputs;
    for i in 0..h.flight_count as usize {
        let a = F2FlightIn::take(&world_ctx.fleet.scheduler.io[h.flights as usize + i * F2FlightIn::WORDS..], &[]);
        if given.len() <= a.hull as usize { given.resize(a.hull as usize + 1, None); }
        let k = a.remote;
        given[a.hull as usize] = Some((idle_input(), a.network.then_some(FlightInput {
            forward: k.forward, right: k.right, turn: k.turn, pitch: k.pitch, up: k.up, down: k.down, takeoff: k.takeoff,
            stick_x: k.has_x.then_some(k.stick_x), stick_y: k.has_y.then_some(k.stick_y), boost: k.boost, trick: k.trick, immelmann: k.immelmann,
            roll_lock: k.roll_lock, target_lock: k.target_lock, bot: k.bot, response_curve: k.response_curve, no_assist: k.no_assist,
        })));
    }
    if let Some(data) = world_ctx.fleet.scheduler.io.get(h.firing as usize..h.end as usize) {
        firing::inputs_in(&world_ctx.units,crate::world::deferred_in(&world_ctx.tick),&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings, data);
    }
}

// Vehicles.update and the adjacent TurretSeats slot retain their ordering.
// All aim passes precede gameplay rendering, then hull fire/tow, rider body
// writeback and the interleaved turret crew phase. Effects cannot move a
// state-changing hook past a later read in that sequence.
pub(crate) fn f2_step_in(world_ctx: &mut crate::world::owner::World, dt: f64, tick: f64) {
    // Vehicles.writeRiders consumes mounted controls too. Keep this guard
    // outside the publication guard so its final mirrors include those edges.
    let _controls = crate::units::f3::control_span_in(world_ctx, true);
    let _external = crate::units::f3::external_in(world_ctx);
    crate::units::f3::with_services_in(world_ctx, |world_ctx, services| step_in(world_ctx, dt, tick, services));
    _external.finish(world_ctx, true);
    _controls.finish(world_ctx);
}

// Vehicles.update lends its authority to hull, mounted and crew work. The
// outer unit coordinator calls this directly with the borrow it already owns.
pub(crate) fn step_in(world_ctx: &mut crate::world::owner::World, dt: f64, tick: f64, mut services: Option<crate::units::f3::WorldServices<'_>>) {
    assert!(active_in(&world_ctx.fleet), "F2 must be initialized");
    let dt = three::clamp(dt, 0.0, 0.1);
    { world_ctx.fleet.scheduler.time += dt; world_ctx.fleet.clock = Some(world_ctx.fleet.scheduler.io[F2Input::CLOCK]); }
    if services.is_none() { world_ctx.sim.events.clear(); }
    live_seats::import_phase_input_in(world_ctx, services.as_ref().is_some_and(|services|services.ai.is_some()));
    spawns_in(world_ctx, dt,services.as_mut());
    foreign_in(world_ctx);
    live_seats::latch_in(world_ctx, world_ctx.fleet.scheduler.time, services.as_mut().map(crate::units::f3::WorldServices::reborrow));
    let flags = world_ctx.fleet.scheduler.io[F2Input::FLAGS] as u32 & (FLAG_POSES | FLAG_COSMETIC | FLAG_FLIGHT | FLAG_ASSISTS);
    let left = ground_in(world_ctx, dt, world_ctx.fleet.scheduler.acc, world_ctx.fleet.flight_acc, world_ctx.fleet.scheduler.io[F2Input::LEVEL], world_ctx.fleet.scheduler.io[F2Input::CLOCK], flags, services.as_mut().map(crate::units::f3::WorldServices::reborrow));
    { world_ctx.fleet.scheduler.acc = left; }
    if let Some(services) = services.as_mut() { strikes::step_in(world_ctx, dt, services.reborrow()); }
    world_ctx.fleet.scheduler.descriptor[F2Phase::TICK] = tick;
    firing::flight_locks_in(world_ctx);
    if services.is_some() {
        // Vehicle.poseRider samples exposed geometry before mounted fire.
        // Its later syncCrews body write advances tickCount separately.
        for i in 0..world_ctx.sim.store.vehicles.vehicles.len() { riders::hull_in(world_ctx, world_ctx.sim.store.vehicles.vehicles[i], false); }
    } else {
        publish_posed_in(world_ctx);
        import_f2_posed(&VehNothing {});
    }
    firing::step_in(world_ctx, dt, world_ctx.fleet.scheduler.io[F2Input::CLOCK], services.as_mut().map(crate::units::f3::WorldServices::reborrow));
    // fireCrews changed weapons and cables. Publish those writes before the
    // presentation callback, replacing the already-consumed pose publication.
    if services.is_none() {
        publish_in(world_ctx);
        import_f2_foreign(&VehNumber { value: dt });
    }
    for i in 0..world_ctx.sim.store.vehicles.vehicles.len() { riders::hull_in(world_ctx, world_ctx.sim.store.vehicles.vehicles[i], true); }
    live_seats::turret_tick_in(world_ctx, dt, services);
    publish_in(world_ctx);
    live_seats::finish_in(world_ctx);
}

/// Synchronous authoritative writes. Both slab generation and gameplay life
/// are checked; no old reference can write into a replacement's state.

// Vehicle.damage/setHealth/wake/attribution validate the command before taking
// a working row. Reentrant hooks may retire it, in which case the outer write
// must not recreate the slot or publish into a replacement's life.
pub(crate) fn f2_command_in(world_ctx: &mut crate::world::owner::World, slot: u32, generation: u32, life: f64, code: u32, value: f64, tag: u32, owner_slot: u32, owner_gen: u32) -> u32 {
    let r = Ref::new(slot, generation);
    let Some(v) = world_ctx.sim.store.vehicle.get(r) else { return 0 };
    if v.target_generation != life { return 0; }
    if code > 3 || tag > 4 { return 0; }
    let flying = v.flying;
    let owner = match tag { 0 => OrdnanceOwner::Null, 1 => OrdnanceOwner::Player, 2 => OrdnanceOwner::Unit(Ref::new(owner_slot, owner_gen)), 3 => OrdnanceOwner::Vehicle(Ref::new(owner_slot, owner_gen)), 4 => OrdnanceOwner::OwnerSnapshot(Ref::new(owner_slot, owner_gen)), _ => return 0 };
    if crate::units::f3::active_in(&world_ctx.units) && matches!(F2HullOp::from_u8(code as u8).unwrap(), F2HullOp::Damage | F2HullOp::Health) {
        // Vehicle.damage between phases joins the same native impact service
        // as an instant round. A recursive crew death cannot call a JS adapter.
        let _external = crate::units::f3::external_in(world_ctx);
        crate::units::f3::with_services_in(world_ctx, |world_ctx, services| crate::units::f3_hulls::mutate_in(world_ctx, r, value,
            (code == F2HullOp::Damage as u32).then_some(owner), services.expect("native world services")));
        publish_in(world_ctx);
        _external.finish(world_ctx, true);
        return 1;
    }
    let index = world_ctx.sim.store.vehicles.vehicles.iter().position(|&x| x == r).expect("F2 ordered hull");
    let mut hull = if flying { load_flyer_in(world_ctx, r, index) } else { load_in(world_ctx, r, index) };
    let mut world = JsWorld::new_in(world_ctx, u32::MAX);
    match F2HullOp::from_u8(code as u8).unwrap() {
        F2HullOp::Damage => hull.damage(&mut world, value, owner),
        F2HullOp::Health => hull.set_health(&mut world, value),
        F2HullOp::Wake => hull.sleeping = Some(false),
        F2HullOp::Attacker => hull.last_attacker = owner,
    }
    // A callback may have retired the slot; never resurrect it.
    if !world_ctx.sim.store.vehicle.contains(r) { return 0; }
    store_hull_in(world_ctx, &hull);
    recycle_in(world_ctx, hull);
    publish_in(world_ctx);
    1
}

// Vehicle retirement disables collision and releases seats, weapons and cables
// while the old handle still names its final rows. Remove retained pose data
// before the slab can reuse the slot for another vehicle.
pub(crate) fn f2_retire_in(world_ctx: &mut crate::world::owner::World, slot: u32, generation: u32) -> u32 {
    let r = Ref::new(slot, generation);
    let Some(v) = world_ctx.sim.store.vehicle.get(r) else { return 0 };
    let body = v.body.slot;
    JsWorld::new_in(world_ctx, u32::MAX).enable_body(body, false);
    let v = world_ctx.sim.store.vehicle.get_mut(r).unwrap();
    v.alive = false; v.visible = false;
    // Commit the old registry target while this generation still resolves.
    let target_id = v.target_id as u32;
    if crate::units::f3::active_in(&world_ctx.units) { crate::units::f3_hulls::refresh_in(world_ctx, target_id); }
    firing::retire_in(world_ctx, r);
    live_seats::retire_in(world_ctx, r);
    // A retired registry member outlives its hull slot. Commit its dead facts
    // before releasing the generation; a later query must not retain alive.
    let target_id = world_ctx.sim.store.vehicle.get(r).unwrap().target_id as u32;
    if crate::units::f3::active_in(&world_ctx.units) { crate::units::f3_hulls::refresh_in(world_ctx, target_id); }
    crate::battle::f4_tail::refresh_mobile_views_in(world_ctx);
    if !world_ctx.sim.store.vehicle.retire(r) { return 0; }
    world_ctx.sim.store.vehicles.vehicles.retain(|&x| x != r);
    for (index, pad) in world_ctx.sim.store.vehicles.slots.iter_mut().enumerate() {
        if pad.vehicle == Some(r) { world_ctx.fleet.scheduler.publication.get_or_insert_with(Default::default).pad(index); }
        if pad.vehicle == Some(r) { pad.vehicle = None; }
        pad.variants.entries.retain(|(_, v)| *v != r);
    }
    if let Some(p) = world_ctx.fleet.poses.get_mut(slot as usize) { *p = None; }
    // The last pose belongs to its retired life and cannot be reused.
    { world_ctx.fleet.locks.clear(); }
    publish_in(world_ctx);
    1
}

// lockPick asks for identity only in its retained-target pass. Keep that
// observation separate from expensive lazy hit-shape and sight capabilities.
fn target_count_in(world_ctx: &mut crate::world::owner::World) -> usize {
    if crate::units::f3::active_in(&world_ctx.units) { crate::units::f3_fleet::count_in(&world_ctx.sim) }
    else { world_ctx.fleet.members.len() }
}
fn target_identity_in(world_ctx: &mut crate::world::owner::World, index: usize) -> (f64, f64) {
    if crate::units::f3::active_in(&world_ctx.units) {
        let key = crate::units::f3_fleet::key_in(&world_ctx.sim, index);
        (crate::units::registry::target_id(key) as f64, crate::units::f3_fleet::life_in(world_ctx, key))
    } else {
        let m = world_ctx.fleet.members[index];
        (m.id, m.generation.unwrap_or(0.0))
    }
}

impl Scheduler {
    fn has_pending(&self) -> bool { self.active && self.pending }
    fn flight_keys_for(&self, r: Ref<Vehicle>) -> (Config, Option<GearClip>) {
        let row = self.hull_rows[r.slot as usize].as_ref().unwrap(); (row.config, row.gear.clone())
    }
    fn store_flight(&self, store: &mut Store, hull: &Hull) {
        let texts = &self.hull_rows[hull.id.slot as usize].as_ref().unwrap().texts;
        hull.flight.to_store_cached((*store).vehicle.get_mut(hull.id).unwrap(),texts);
    }
    fn take_hull(&mut self, store: &Store, r: Ref<Vehicle>, index: usize) -> Hull {
        let row = self.hull_rows[r.slot as usize].as_mut().unwrap();
        let mut hull = row.pool.pop().expect("reserved reentrant hull row");
        hull.index = index;
        if hull.f2_revision.get() != row.revision {
            hull.load(store.vehicle.get(r).unwrap()); hull.f2_revision.set(row.revision);
        }
        hull
    }
    fn prepare_leg_store(&mut self, hull: &Hull, vehicle: &mut Vehicle) {
        let spare = &mut self.hull_rows[hull.id.slot as usize].as_mut().unwrap().leg_side;
        if hull.leg_side.is_some() && vehicle.leg_side.is_none() {
            vehicle.leg_side = Some(std::mem::take(spare));
        } else if hull.leg_side.is_none() {
            if let Some(mut old) = vehicle.leg_side.take() { old.clear(); *spare = old; }
        }
    }
    fn recycle(&mut self, hull: Hull) { self.hull_rows[hull.id.slot as usize].as_mut().unwrap().pool.push(hull); }
    fn mark(&mut self, r: Ref<Vehicle>) {
        self.pending = true;
        if let Some(Some(row)) = self.hull_rows.get_mut(r.slot as usize) { row.revision += 1; }
        self.publication.get_or_insert_with(Default::default).mark(r);
    }
    fn stored(&mut self, hull: &Hull) {
        self.pending = true;
        let row = self.hull_rows[hull.id.slot as usize].as_mut().unwrap();
        row.revision += 1; hull.f2_revision.set(row.revision);
        self.publication.get_or_insert_with(Default::default).mark(hull.id);
    }
    fn revision(&self, r: Ref<Vehicle>) -> u64 {
        self.hull_rows[r.slot as usize].as_ref().expect("registered target hull").revision
    }
    pub(super) fn parity_descs(&self) -> &[super::super::spawn::SlotDesc] {
        &self.descs
    }
    pub(super) fn parity_hull(&self, slot: usize) -> Option<(&Hull, &Config)> {
        let row = self.hull_rows.get(slot)?.as_ref()?;
        Some((row.pool.first()?, &row.config))
    }
}


#[cfg(test)]
mod native_firing_inputs {
    use super::*;
    #[test]
    fn native_hull_respawn_clock_belongs_to_its_authored_pad() {
        let mut w = crate::world::owner::World::new();
        w.sim.store.vehicles.slots.resize_with(3, Default::default);
        w.fleet.scheduler.descs = [15., 30., 45.].into_iter().map(|respawn_time|
            super::super::super::spawn::SlotDesc { respawn_time, ..Default::default() }).collect();
        // Fleet order differs from pad order when earlier pads are neutral.
        let hull = Hull { slot_index: 2, ..Default::default() };
        let row = hull.initial_record(&mut w.sim.strings);
        let r = w.sim.store.vehicle.insert(row);
        w.sim.store.vehicles.vehicles.push(r);
        w.sim.store.vehicles.slots[2].vehicle = Some(r);
        respawn_clock_in(&mut w, 0);
        assert_eq!(w.sim.store.vehicles.slots.iter().map(|s|s.remaining).collect::<Vec<_>>(), [0., 0., 45.]);
        let mut reloaded = Hull::default();
        reloaded.load(w.sim.store.vehicle.get(r).unwrap());
        assert_eq!(reloaded.slot_index, 2);
    }
    #[test]
    fn firing_subsegment_uses_phase_bank_and_refuses_overflow() {
        let mut w = crate::world::owner::World::new();
        let start = F2Input::WORDS + 3;
        w.fleet.scheduler.io.resize(start + FfInputs::WORDS + 2 * FfWeaponChange::WORDS, 0.);
        w.fleet.input.resize(4, 17.);
        let end = w.fleet.scheduler.io.len();
        F2Input { firing: start as u32, end: end as u32, ..Default::default() }
            .put(fleet_input_bank_in(&mut w), &mut Vec::new());
        let changes = [FfWeaponChange { hull: crate::store::Ref::new(u32::MAX, 7), ..Default::default() }, FfWeaponChange::default()];
        assert!(firing_write_inputs_in(&mut w, &changes));
        assert_eq!(w.fleet.input, [17.; 4]);
        let saved = w.fleet.scheduler.io.clone();
        assert!(!firing_write_inputs_in(&mut w, &[changes[0].clone(), changes[1].clone(), FfWeaponChange::default()]));
        assert_eq!(w.fleet.scheduler.io, saved);
        assert!(firing_write_inputs_in(&mut w, &[]));
        assert_eq!(firing_input_bank_mut_in(&mut w).unwrap().len(), FfInputs::WORDS);
        assert!(firing_write_inputs_in(&mut w, &changes));
        let words = firing_input_bank_mut_in(&mut w).unwrap();
        assert_eq!(FfInputs::take(words, &[]).count, 2);
        assert_eq!(FfWeaponChange::take(&words[FfInputs::WORDS..], &[]), changes[0]);
        let owned = words.to_vec();
        // Unknown and stale identities are refused by the firing owner too.
        assert_eq!(firing::inputs_in(&w.units, false, &mut w.fleet.firing, &mut w.sim.strings, &owned), owned.len());
        w.fleet.scheduler.io[F2Input::FIRING] = u32::MAX as f64;
        assert!(firing_input_bank_mut_in(&mut w).is_none());
        assert!(!firing_write_inputs_in(&mut w, &changes));
    }
}
