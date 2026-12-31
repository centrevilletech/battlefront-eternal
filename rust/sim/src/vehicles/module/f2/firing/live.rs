//! Persistent storage and the native calls used by Vehicle.fireSeat.
#[cfg(test)]
mod atst_rocket;
#[cfg(test)]
mod atte;
#[cfg(test)]
mod seat_aim_audit;
#[cfg(test)]
mod walker_missiles;

use super::*;
use crate::units::f3::{self, WorldServices};
use crate::combat::defs::{K, WeaponClass};
use crate::combat::weapons::{Admission, Shot, ShotKind, WeaponDraws, LockTarget};
use crate::gen::*;
use crate::store::{Ref, StrId};
use crate::store::Slab;
use crate::flight::FlightWorld;
use crate::world::admit::rows::units::swbf1_lock_cone;
use crate::store::block::Block;
use crate::store::calls::Calls;
use crate::vehicles::{Hull, VehicleWorld};
use crate::vehicles::firing::{spread, WeaponGeometry};
use crate::vehicles::module::{JsWorld, MemberRow, v3, vec};

// Vehicle.createSeats resolves geometry and definitions once per weapon life.
// Mutable weapon state is detached briefly while update calls the draw import,
// so no borrowed slab row survives a synchronous callback.
struct Mounted {
    birth: FfWeaponBirth,
    state: Weapon,
    class: Option<WeaponClass>,
    random:Option<crate::ai::random::SharedRandom>,
    missile_lock: bool,
    /// A 2004 weapon that is no launcher but fires missiles: each homes on what is in its sight.
    homes: bool,
    /// How far the 2004 search looks for this weapon.
    reach: f64,
    lock_angles: Vec<[f64; 2]>,
    keys: WeaponGeometry,
    input: FfWeaponInput,
    shots: Vec<Shot>,
    dirty: bool,
    random_binding: u32,
    /// The rounds this weapon has emitted (an observation; nothing in a battle reads it).
    fired: u32,
    guided: bool,
    /// The rocket its gunner steers. Until it ends, the weapon cannot fire again.
    remote: Option<Ref<ReconDroid>>,
}
// Vehicle.fireSeat borrows the retained pose for geometry only. Physics and
// leases stay in their canonical slabs; this scratch Hull must never be stored
// back as an authoritative snapshot after another callback changed the hull.
struct Craft {
    id: Ref<Vehicle>,
    life: f64,
    command_walker: bool,
    legs: Vec<TowLeg>,
    leg_names: Vec<StrId>,
    leg_top: f64,
    // Geometry's Hull has no mutable physics authority. It borrows the
    // retained pose only while doing native geometry, with no foreign call.
    geometry: Hull,
    seats: Vec<Vec<Ref<Mounted>>>,
    consumed: Vec<bool>,
}
struct Cable {
    source: Ref<Vehicle>, target: Ref<Vehicle>, source_life: f64, target_life: f64,
    seat: usize, weapon: usize, length: f64, start: Vector3, end: Vector3,
}
#[derive(Clone, Copy)]
struct Emitter { identity: Ref<crate::gen::Emitter>, hull: Ref<Vehicle>, life: f64, seat: usize, weapon: usize, node: Option<three::NodeId>, aimer: Option<usize> }
// Vehicles.fireCrews iterates the ordered fleet, not this slab's slot order.
// The publication objects retain their nested lists between ticks. Cables and
// emitters also carry gameplay lives so respawns cannot adopt old effects.
pub(crate) struct State {
    emitters: Vec<Option<Emitter>>, weapons: Slab<Mounted>, crafts: Vec<Option<Craft>>, cables: Vec<Cable>,
    phase: [f64; FfPhase::WORDS], supply_result: Calls, output: Block, cable_output: Block, published: Vec<FfHullOut>, locked: StrId, attached: StrId, snapped: StrId, retow: StrId, tripped: StrId, empty: StrId, class_names: [StrId; 4],
}
impl State {
    pub(crate) fn parity_seat_weapon_ammo(&self, slot: usize, seat: usize, weapon: usize) -> Option<f64> {
        let r = *self.crafts.get(slot)?.as_ref()?.seats.get(seat)?.get(weapon)?;
        let reserve = self.weapons.get(r)?.state.reserve;
        Some(if reserve.is_finite() { reserve + 1.0 } else { 0.0 })
    }
}
fn firing_state<'a>(firing: &'a mut Option<State>, strings: &mut crate::store::Strings) -> &'a mut State {
    { firing.get_or_insert_with(|| State { emitters: Vec::with_capacity(1024), weapons: Slab::with_capacity(512), crafts: Vec::with_capacity(128),
        cables: Vec::with_capacity(128), phase: [0.0; FfPhase::WORDS], supply_result: Calls::default(), output: Block::default(), cable_output: Block::default(), published: Vec::with_capacity(128), locked: strings.intern_str("Locked"), attached: strings.intern_str("attached"), snapped: strings.intern_str("snapped"), retow: strings.intern_str("retow"), tripped: strings.intern_str("tripped"), empty: strings.intern_str(""), class_names: FlightClass::NAMES.map(|n| strings.intern_str(n)) }) }
}
/// captureMountedControl reads both exact weapon clocks and their next
/// barrels. The pose owns barrel rotation; the firing slab owns Weapon state.
pub(crate) fn wire_weapons_in<T>(fleet:&super::super::super::Fleet, hull: Ref<Vehicle>, life: f64, seat: usize,
    capture: impl FnOnce(&[(&Weapon, f64)]) -> Result<T, &'static str>) -> Result<T, &'static str> {
    let st = fleet.firing.as_ref().ok_or("mounted control lease prerequisite missing")?;
    let craft = st.crafts.get(hull.slot as usize).and_then(Option::as_ref)
        .filter(|c| c.id == hull && c.life == life).ok_or("mounted control lease prerequisite missing")?;
    let refs = craft.seats.get(seat).ok_or("mounted control lease prerequisite missing")?;
    if refs.len() > 2 { return Err("mounted weapon count exceeds correction budget"); }
    let posed = fleet.poses.get(hull.slot as usize).and_then(Option::as_ref)
        .and_then(|p| p.pose.seats.get(seat)).ok_or("mounted control lease prerequisite missing")?;
    let unused = Weapon::default(); let mut values = [(&unused, 0.); 2];
    for (i, &reference) in refs.iter().enumerate() {
        let weapon = st.weapons.get(reference).ok_or("mounted weapon content prerequisite missing")?;
        let pose = posed.weapons.get(i).ok_or("mounted weapon content prerequisite missing")?;
        values[i] = (&weapon.state, pose.barrel);
    }
    capture(&values[..refs.len()])
}
fn node(n: f64) -> Option<three::NodeId> { (n >= 0.0).then_some(n as three::NodeId) }
pub fn f2_firing_words(which: u32) -> u32 {
    match which { 0 => FfBirth::WORDS as u32, 1 => FfWeaponInput::WORDS as u32, 3 => FfSupply::WORDS as u32, 4 => FfSupplyResult::WORDS as u32, _ => 0 }
}

/// Vehicle construction and respawn give mounted weapons a new gameplay life.

// Vehicle.spawn resets weapon clocks and ammo for this hull alone. Keep the
// ordinary JS objects as mirrors, but resolve class keys, lock angles and beam
// source nodes before any per-tick weapon work can run.
pub(crate) fn f2_firing_adopt_in(world_ctx: &mut crate::world::owner::World) {
    let a = { let (row, heap) = world_ctx.sim.calls.args(); FfBirth::take(row, heap) };
    reset_weapons_in(world_ctx, a.hull);
    let mut craft = Craft { id: a.hull, life: a.life, command_walker: a.command_walker, legs: Vec::new(), leg_names: Vec::new(), leg_top: a.leg_top,
        geometry: Hull::default(), seats: Vec::new(), consumed: vec![false; a.seats.len()] };
    craft.geometry.pose = Some(world_ctx.fleet.poses[a.hull.slot as usize].as_ref().unwrap().pose.clone());
    craft.geometry.seats.resize(a.seats.len(), Default::default());
    for leg in a.legs {
        craft.leg_names.push(leg.name);
        craft.legs.push(TowLeg { name: String::new(), thigh: leg.thigh.as_ref().map(vec), calf: leg.calf.as_ref().map(vec), foot: leg.foot.as_ref().map(vec) });
    }
    let first_game = world_ctx.movement.family() == bfe_family::GameFamily::Swbf1;
    let defs = crate::combat::module::defs_in(&mut world_ctx.combat);
    for seat in a.seats {
        let mut refs = Vec::new();
        for birth in seat.weapons {
            let class = defs.weapons.class(birth.state.def).clone();
            // hasMissileLock uses immutable definition fields. Resolve it
            // once, alongside the model's fire points and lock cone angles.
            let (launcher, missile) = (class.base().get(K::Base).is_str("launcher"), class.base().get(K::Ordnance).get("base").is_str("missile"));
            let (missile_lock, homes) = (launcher && missile, first_game && !launcher && missile);
            let reach = {
                let (d, o) = (class.base(), class.base().get(K::Ordnance));
                let flight = o.get("Velocity").or(0.0) * o.get("LifeSpan").or(0.0);
                v8math::max(d.field("ReticleRange").or(flight), d.get(K::LockOnRange).or(0.0))
            };
            let keys = WeaponGeometry { weapon_node: node(birth.weapon_node), fallback_node: node(birth.fallback_node),
                direction_nodes: birth.direction_nodes.iter().map(|&n| node(n)).collect(), outside_limits: birth.outside.clone() };
            let lock_angles = class.levels.iter().map(|d| { let on = if first_game { swbf1_lock_cone(d.obj.fields.iter().map(|(k, v)| (&**k, v.or(0.0)))) } else { d.field("LockOnAngle").or(0.0) }; [on, d.field("LockOffAngle").or(if first_game { 0.0 } else { on })] }).collect();
            // A new mount starts with human view acquisition, like reset_life.
            // Zero is a real registry target: the enclosing tick protects native
            // hints and would otherwise reject its first foreign view input.
            // The first human gunner can fire before an AI bind or a life
            // reset. Attribute that first salvo to the same trigger as later ones.
            let input = FfWeaponInput { target: -2, channel: birth.channel, ..Default::default() };
            let guided = !first_game && class.base().get(K::Droid).get("GuidedMissile").num() > 0.0;
            let r = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.insert(Mounted {
                random: None, lock_angles, state: birth.state.clone(), birth, class: Some(class),
                missile_lock, homes, reach, keys, input, shots: Vec::with_capacity(32),
                dirty: true, random_binding: u32::MAX, fired: 0, guided, remote: None,
            });
            refs.push(r);
        }
        craft.seats.push(refs);
    }
    let i = a.hull.slot as usize;
    if firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts.len() <= i { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts.resize_with(i + 1, || None); }
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[i] = Some(craft);
    let seats = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[i].as_ref().unwrap().seats.len();
    for seat in 0..seats {
        let n = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[i].as_ref().unwrap().seats[seat].len();
        for weapon in 0..n {
            let wr = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[i].as_ref().unwrap().seats[seat][weapon];
            let b = &firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth;
            let (emitter, emitter_node, emitter_aimer) = (b.emitter, node(b.emitter_node), node(b.emitter_aimer).map(|n| n as usize));
            register_emitter_in(world_ctx, emitter, a.hull, a.life, seat, weapon, emitter_node, emitter_aimer);
            let n = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth.muzzles.len();
            for k in 0..n {
                let m = &firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth.muzzles[k];
                let (emitter, emitter_node, emitter_aimer) = (m.emitter, node(m.node), node(m.aimer).map(|n| n as usize));
                register_emitter_in(world_ctx, emitter, a.hull, a.life, seat, weapon, emitter_node, emitter_aimer);
            }
        }
    }
    // All variable publication storage is sized at construction.
    rebuild_publication_in(world_ctx);
}

// Retiring mounted rows invalidates old weapon handles before a new life is
// inserted. Emitter identities are retained separately because a beam may still
// ask whether the original occupancy has gone away.
fn reset_weapons_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>) { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).reset_weapons(r) }
// Vehicle.spawn constructs fresh Weapon state for this gameplay life. Keep
// its native class, geometry and work buffers; only the scalar birth state
// resets. The previous phase's foreign modifiers cannot enter the new life.
pub(crate) fn reset_life_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, life: f64) { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).reset_life(r, life) }
// Vehicle retirement releases both ends of cable ownership. It cannot leave
// an anchor attached to a different vehicle that later occupies the same slot,
// even when a release occurs inside reciprocal explosion damage.
pub(crate) fn retire_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>) {
    reset_weapons_in(world_ctx, r);
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables.retain(|t| t.source != r && t.target != r);
    rebuild_publication_in(world_ctx);
}
// Birth is where variable publication storage is sized. In particular every
// barrel kick has a reusable output slot; an idle weapon update must not build
// new per-seat arrays merely to publish unchanged rig metadata.
fn rebuild_publication_in(world_ctx: &mut crate::world::owner::World) { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).rebuild_publication() }

/// SeatInput's frozen triggers and seatWeaponPolicy/AI spread modifiers.
/// The generated record is fixed width and contains no variable heap.
// Only submitted changed facts replace the retained foreign input. Reapply
// AI modifiers before latch so a later seatWeaponPolicy call can override them
// at its original slot. Triggers always come from the canonical lease later.
pub(crate) fn inputs_in(units:&crate::units::owner::Units,whole_tick:bool,firing: &mut Option<State>, strings: &mut crate::store::Strings, data: &[f64]) -> usize { firing_state(firing, strings).inputs(data, whole_tick, f3::active_in(units)) }

/// Bind a bot seat to the same native generator its controller consumes.
/// Retain that handle in each fire invocation so recursive retirement cannot
/// redirect an outer weapon's remaining draws to a replacement mount.
pub(crate) fn bind_ai_stream_in(world_ctx: &mut crate::world::owner::World, hull:crate::vehicles::f2_seats::HullLife,seat:usize,stream:crate::ai::random::SharedRandom)->bool {
    // A rejected life must not initialize the mounted bank or intern its IDs.
    if !world_ctx.sim.store.vehicle.get(hull.vehicle).is_some_and(|h| h.target_generation == hull.life) { return false; }
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).bind_ai_stream(&world_ctx.sim.store, hull, seat, stream)
}

/// F3.phase prepares mounted lock hints before the first Unit.tick. Native
/// AI owns the same fire controls; freeze their scalar registry indices here
/// rather than observing a controller replaced by a later shot or death.
pub(crate) fn freeze_ai_targets_in(world_ctx: &mut crate::world::owner::World, ai:&dyn crate::ai::owned::callbacks::Callbacks) {
    if world_ctx.sim.store.vehicles.vehicles.is_empty() { return; }
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);
    let mut state=world_ctx.fleet.firing.take().unwrap();
    state.freeze_ai_targets(world_ctx,ai);
    world_ctx.fleet.firing=Some(state);

}

/// AI observes the admitted mounted bank without initializing or mutating it.
pub(crate) fn weapon_count_ref(w:&crate::world::owner::World,hull:crate::vehicles::f2_seats::HullLife,seat:usize)->Option<usize> {
    w.fleet.firing.as_ref()?.weapon_count_owned(&w.sim.store,hull,seat)
}
pub(crate) fn with_weapon_ref<R>(w:&crate::world::owner::World,hull:crate::vehicles::f2_seats::HullLife,seat:usize,index:usize,read:impl FnOnce(&Weapon)->R)->Option<R> {
    w.fleet.firing.as_ref()?.with_weapon_owned(&w.sim.store,hull,seat,index,read)
}
/// AI tuning shares the exact edit operation with ordinary F3 weapons. These
/// callbacks must only edit the supplied scalar settings, without world calls.
pub(crate) fn edit_weapon_in<R>(world_ctx: &mut crate::world::owner::World, hull:crate::vehicles::f2_seats::HullLife,seat:usize,index:usize,
    edit:impl FnOnce(&mut crate::ai::combat::world::WeaponSettings)->R)->Option<R> {
    edit_weapon_owned_in(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings, &world_ctx.sim.store,hull,seat,index,edit)
}
/// Scalar edits borrow the canonical Store beside the mounted owner.
pub(crate) fn edit_weapon_owned_in<R>(firing: &mut Option<State>, strings: &mut crate::store::Strings, store:&crate::gen::Store,hull:crate::vehicles::f2_seats::HullLife,seat:usize,index:usize,
    edit:impl FnOnce(&mut crate::ai::combat::world::WeaponSettings)->R)->Option<R> {
    if store.vehicle.get(hull.vehicle)?.target_generation != hull.life { return None; }
    firing_state(firing, strings).edit_weapon_owned(store, hull, seat, index, edit)
}

// Vehicle.setSeatPolicy can run during promotion or boarding after input was
// imported. Apply the native reset immediately, rather than waiting for a JS
// mirror to send the same values in the following phase.
pub(crate) fn policy_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, seat: usize, player: bool, random: bool) { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).policy(&mut world_ctx.units,r, seat, player, random) }

// ClassicCombatBinding.attachController changes every weapon on that seat
// to its shared AI generator before later native fire can consume a draw.
pub(crate) fn bind_random_in(world_ctx: &mut crate::world::owner::World, hull: Ref<Vehicle>, seat: usize, binding: u32) { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).bind_random(hull, seat, binding) }

/// Copies just mounted state; physics and leases remain in their canonical slab.
fn dirty(st: &State, c: &Craft) -> bool {
    c.seats.iter().any(|s| s.iter().any(|&r| st.weapons.get(r).unwrap().dirty))
}
/// FfHullOut contains only hulls whose mounted state changed since publication.
pub(crate) fn publish_in(world_ctx: &mut crate::world::owner::World) -> Option<&[f64]> { publish_for_in(world_ctx, None) }
// Power-up supply publishes one hull; ordinary phase publication selects dirty
// mounted rows. Neither operation copies another craft's mutable weapon state
// back into JS and risks replacing an unlatched AI edit.
fn publish_for_in(world_ctx: &mut crate::world::owner::World, only: Option<Ref<Vehicle>>) -> Option<&[f64]> { Some(firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).publish_for(&mut world_ctx.fleet.poses, only)) }
/// The existing F2 descriptor points to a generated firing descriptor.
/// Its event address removes getter/clear exports from the ordinary tick.
pub(crate) fn phase_ptr_in(world_ctx: &mut crate::world::owner::World) -> Option<&[f64]> {
    publish_in(world_ctx);
    let value = FfPhase::default();
    let st = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);
    value.put(&mut st.phase, &mut st.cable_output.heap);
    Some(&st.phase[..])
}

// Address descriptors belong to the linear-memory facade. Native readers
// observe the same retained weapon, cable and supply banks without offsets.
pub(crate) fn phase_words_in(w: &mut crate::world::owner::World) -> &[f64] {
    &firing_state(&mut w.fleet.firing, &mut w.sim.strings).phase
}
/// The weapons and cables publication blocks the phase descriptor points at, by name.
pub(crate) fn weapons_words_in(w: &mut crate::world::owner::World) -> &[f64] { &firing_state(&mut w.fleet.firing, &mut w.sim.strings).output.words[..] }
pub(crate) fn cables_words_in(w: &mut crate::world::owner::World) -> &[f64] { &firing_state(&mut w.fleet.firing, &mut w.sim.strings).cable_output.words[..] }

// Weapon.update chooses draws in the same order as its JS implementation.
// Seed/admission hooks remain no-ops for mounted weapons, matching the original
// Vehicle.fireSeat path rather than the infantry prediction path.
// Input faults are held here while the units are borrowed and counted on the world right after the update.
struct Draws<'a> { units:&'a mut crate::units::owner::Units, hull: Ref<Vehicle>, seat: u32, weapon: u32, random:Option<crate::ai::random::SharedRandom>, binding:u32, faults: u32, fault: &'static str }
impl WeaponDraws for Draws<'_> {
    fn draw(&mut self, _: u32) -> f64 {
            if let Some(random)=self.random.as_mut() {return crate::ai::random::Random::uniform(random);}
            if f3::active_in(self.units) { return f3::random_binding_in(self.units,self.binding); }
            import_f2_weapon_draw(&FfDraw { hull: self.hull, seat: self.seat, weapon: self.weapon }).value
    }
    fn legacy(&mut self, i: u32) -> f64 { self.draw(i) }
    fn seeded(&mut self, _: f64, _: f64) {}
    fn admit(&mut self, _: u32) -> Admission { Admission::Yes }
    fn record_weapon_fault(&mut self, detail: &'static str) { self.faults = self.faults.saturating_add(1); self.fault = detail; }
}

/// Load only fields read by firing geometry. No Hull copy is ever written
/// back after an ordnance callback, so reciprocal blast edits cannot be lost.
// Vehicle.muzzleOfSeat and shotDirection need current physics and the current
// retained pose together. Move the pose into scratch only for this native
// calculation, returning it before any target, RNG or gameplay import.
fn geometry_in<R>(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, run: impl FnOnce(&mut Hull, &Slab<Mounted>) -> R) -> R {
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).with_geometry(&world_ctx.sim.store, &mut world_ctx.fleet.poses, r, run)
}

/// lockPick. Bot targets bypass the view cone, while
/// human acquisition and retention use the candidate's actual box or sphere.
// uses a bot hint directly, while human acquisition and
// retention search actual target volumes. Keep the translated seat eye as the
// origin; using the hull root changes both range and the visible lock cone.
fn lock_pick_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, class: &WeaponClass, w: &Weapon, seat: usize, target: i32, (masks, angles, ball): ((u32, u32), [f64; 2], BallView)) -> Option<LockTarget> {
    let (origin, direction) = geometry_in(world_ctx, r, |h, _| {
        let origin = h.seat_eye(seat);
        let mut direction = h.reticle_ray(seat, &origin); direction.normalize();
        (origin, direction)
    });
    let d = w.level(class);
    let [on, off] = angles;
    let range = d.get(K::LockOnRange).or(0.0);
    if target >= -1 {
        if target < 0 { return None; }
        let facts = target_facts(world_ctx,r, target as usize, false, false);
        if !facts.alive || !allowed(masks.0,masks.1,facts.relation,facts.category) { return None; }
        return Some(target_key_in(world_ctx, target as usize, facts.alive));
    }
    let view = LockView { range, on, off, relations: masks.0, categories: masks.1,
        complete: w.lock_complete, id: w.lock_target_id, generation: w.lock_generation };
    if world_ctx.movement.family() == bfe_family::GameFamily::Swbf1 && f3::active_in(&world_ctx.units) {
        return pick_ball(&mut HullQuery(world_ctx, r), view, ball, &origin, &direction);
    }
    pick_view(&mut HullQuery(world_ctx, r), view, &origin, &direction)
}
// The shared lock search asks lazy foreign shapes only as candidates survive
// filters. Registry keys stay frozen for this phase, while eligibility, bounds
// and sight points are queried at their original read slots.
struct HullQuery<'w>(&'w mut crate::world::owner::World, Ref<Vehicle>);
impl LockQuery for HullQuery<'_> {
    fn count(&mut self) -> usize { let world_ctx = &mut *self.0; super::super::target_count_in(world_ctx) }
    fn identity(&mut self, index: usize) -> (f64, f64) { let world_ctx = &mut *self.0; super::super::target_identity_in(world_ctx, index) }
    fn hull_bounds(&mut self, hull: Ref<Vehicle>) -> Option<(Matrix4, Vector3, Vector3)> { let world_ctx = &mut *self.0;
            let v = world_ctx.sim.store.vehicle.get(hull)?;
            Some((Matrix4 { elements: v.matrix }, vec(&v.bounds_min), vec(&v.bounds_max)))
    }

    fn facts(&mut self, i: usize, shapes: bool, aim: bool) -> LockFacts { let world_ctx = &mut *self.0;
            let f = target_facts(world_ctx,self.1,i,shapes,aim); let m = member_in(world_ctx, i);
            LockFacts { id: m.id, generation: m.generation.unwrap_or(0.0), alive: f.alive, eligible: f.eligible, relation: f.relation, category: f.category,
                hull: if m.kind == 1 || m.kind == 3 { world_ctx.sim.store.vehicle.at(m.hull).map(|(r,_)| r) } else { None },
                body: (f.body >= 0.0).then_some(f.body as u32), center: vec(&f.center), radius: f.radius, aim: vec(&f.aim) }
    }
    fn clear(&mut self, origin: &Vector3, sight: &mut Vector3, length: f64, body: Option<u32>) -> bool { let world_ctx = &mut *self.0;
            if length < 1e-6 { return true; }
            let ignore = world_ctx.sim.store.vehicle.get(self.1).unwrap().body.slot;
            !JsWorld::new_in(world_ctx, self.1.slot).cast(origin,sight.divide_scalar(length),length,Some(ignore)).is_some_and(|h| h.body != body || h.body.is_none())
    }
}
impl BallQuery for HullQuery<'_> {
    fn clear_ball(&mut self, origin: &Vector3, aim: &Vector3, radius: f64, body: Option<u32>) -> bool { let world_ctx = &mut *self.0;
            let mut direction = *aim; direction.sub(origin);
            let mut left = direction.length() - radius;
            direction.normalize();
            let solid = f3::collision_world_in(&world_ctx.units);
            let (mut at, mut passed) = (*origin, Some(world_ctx.sim.store.vehicle.get(self.1).unwrap().body));
            // Go on from where the line meets a hull.
            for _ in 0..16 {
                if left < 1e-6 { return true; }
                let Some(hit) = crate::units::native::ordnance_cast_in(world_ctx, solid, v3(&at), v3(&direction), left, passed, false, false) else { return true };
                let Some(met) = hit.body else { return false };
                if body == Some(met.slot) { return true; }
                if crate::units::f3_hulls::hull_of_in(world_ctx, met).is_none() { return false; }
                passed = Some(met);
                at.add_scaled_vector(&direction, hit.distance);
                left -= hit.distance;
            }
            true
    }
}

fn member_in(world_ctx: &mut crate::world::owner::World, i: usize) -> MemberRow {
    if f3::active_in(&world_ctx.units) {
        let facts = crate::units::f3_fleet::flight_in(world_ctx, i, u32::MAX);
        let hull = crate::units::f3_hulls::for_member_in(world_ctx, crate::units::f3_fleet::key_in(&world_ctx.sim, i));
        return MemberRow { kind: if facts.unit { 0 } else if hull.is_some() { 1 } else { 2 },
            id: facts.id, generation: facts.generation, alive: facts.alive, team: facts.team,
            hull: hull.map_or(u32::MAX, |r| r.slot), point: facts.point };
    }
    world_ctx.fleet.members[i]
}
fn target_key_in(world_ctx: &mut crate::world::owner::World, i: usize, alive: bool) -> LockTarget { let m = member_in(world_ctx, i); LockTarget { id: m.id, generation: m.generation.unwrap_or(0.0), alive } }
fn target_facts(world_ctx:&mut crate::world::owner::World,r: Ref<Vehicle>, i: usize, shapes: bool, aim: bool) -> FfTargetFacts {
    if f3::active_in(&world_ctx.units) { return crate::units::f3_fleet::hull_target_in(world_ctx,r, i, shapes, aim); }
    import_f2_target_facts(&FfTargetQuery { index: i as u32, viewer: r, shapes, aim })
}

/// Each mounted weapon of a hull, by seat and place in the seat: the rounds it has emitted and the ordnance
/// definition it fires. An observation for tests and tools; nothing in a battle reads it.
pub(crate) fn weapon_census_in(world_ctx: &crate::world::owner::World, slot: u32, mut visit: impl FnMut(usize, usize, u32, Option<crate::store::DefId>)) {
    let Some(state) = world_ctx.fleet.firing.as_ref() else { return };
    let Some(craft) = state.crafts.get(slot as usize).and_then(Option::as_ref) else { return };
    for (seat, weapons) in craft.seats.iter().enumerate() {
        for (weapon, mounted) in weapons.iter().enumerate() {
            if let Some(m) = state.weapons.get(*mounted) { visit(seat, weapon, m.fired, m.birth.ordnance); }
        }
    }
}

/// Vehicles.fireCrews: hull order, then seat order, then channel order.
// Flight targeting writes lock progress even on unoccupied weapon mounts.
// Publish those changes before any fired listener can inspect the weapon, rather
// than sending a second legacy lock stream over the same state.
pub(crate) fn flight_locks_in(world_ctx: &mut crate::world::owner::World) {
    // updateFlightTarget leaves lock progress on every mounted weapon,
    // including weapons in unoccupied seats. A 2004 weapon keeps its own
    // target instead, and only while the craft flies.
    let first_game = world_ctx.movement.family() == bfe_family::GameFamily::Swbf1;
    let n = world_ctx.sim.store.vehicles.vehicles.len();
    for i in 0..n {
        let r = world_ctx.sim.store.vehicles.vehicles[i];
        let v = world_ctx.sim.store.vehicle.get(r).unwrap();
        if !v.flying || first_game && v.flight_state == Some(FlightState::Flying) { continue; }
        let (id, generation, elapsed, complete) = (v.flight_lock_id.unwrap_or(-1.0), v.flight_lock_generation.unwrap_or(-1.0), v.flight_lock_timer.unwrap_or(0.0), v.flight_lock_state == Some(firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).locked));
        let state = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);
        let c = state.crafts[r.slot as usize].as_ref().unwrap();
        for s in &c.seats { for &wr in s {
            let m = state.weapons.get_mut(wr).unwrap();
            let w = &mut m.state;
            m.dirty |= w.lock_target_id != id || w.lock_generation != generation || w.lock_elapsed != elapsed || w.lock_complete != complete;
            w.lock_target_id = id; w.lock_generation = generation; w.lock_elapsed = elapsed; w.lock_complete = complete;
        }}
    }
}

/// Vehicles.fireCrews keeps hull, seat and channel order.
// Vehicle.fireCrews takes hulls, seats and channels in that order. A network
// human uses the crew path too; only the world's dormant local driver is skipped.
// Cable updates remain after every hull has had its firing opportunity.
pub(crate) fn step_in(world_ctx: &mut crate::world::owner::World, dt: f64, clock: f64, mut services: Option<WorldServices<'_>>) {
    let n = world_ctx.sim.store.vehicles.vehicles.len();
    for i in 0..n {
        let r = world_ctx.sim.store.vehicles.vehicles[i];
        let Some(v) = world_ctx.sim.store.vehicle.get(r) else { continue };
        if !v.alive { continue; }
        let seats = v.seats.len();
        for seat in 0..seats {
            let v = world_ctx.sim.store.vehicle.get(r).unwrap();
            if v.seats[seat].lease.is_none() || v.seat_leases[seat].human == Some(true) { continue; }
            if v.flying && v.flight_state != Some(FlightState::Flying) { continue; }
            let count = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[r.slot as usize].as_ref().unwrap().seats[seat].len();
            if count == 0 { continue; }
            firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[r.slot as usize].as_mut().unwrap().consumed[seat] = true;
            for weapon in 0..count { fire_seat_in(world_ctx, r, seat, weapon, dt, clock, services.as_mut().map(WorldServices::reborrow)); }
            if let Some(lr) = world_ctx.sim.store.vehicle.get(r).unwrap().seats[seat].lease {
                let l = world_ctx.sim.store.seat_lease.get_mut(lr).unwrap();
                if l.input.reload { l.input.reload = false; super::super::live_seats::changed_lease_in(world_ctx, lr); }
            }
        }
    }
    update_tethers_in(world_ctx, services);
}

// Vehicle.fireSeat reads the just-latched canonical edges. Consume each press
// before weapon execution, retaining reload until every weapon on the seat has
// updated. A synchronous shot death cannot give those edges to a replacement.
fn fire_seat_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, seat: usize, weapon: usize, dt: f64, clock: f64, mut services: Option<WorldServices<'_>>) {
    let wr = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[r.slot as usize].as_ref().unwrap().seats[seat][weapon];
    // RNG and fired hooks can reenter the simulation. Take only the weapon's
    // mutable working state and reusable shot buffer, leaving no reference into
    // the slab across imports. Restore it before emitting any resulting round.
    let random=firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().random.clone();
    let binding=firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().random_binding;
    let (mut w, class, input, mut shots, tow, missile_lock, homes, reach, masks, angles) = {
        let m = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get_mut(wr).unwrap();
        let angles = m.lock_angles[m.state.level as usize];
        (std::mem::take(&mut m.state), m.class.take().unwrap(), std::mem::take(&mut m.input), std::mem::take(&mut m.shots), m.birth.tow, m.missile_lock, m.homes, m.reach, (m.birth.relation_mask, m.birth.category_mask), angles)
    };
    let (mut pressed, mut held, mut reload) = (false, false, false);
    if let Some(lr) = world_ctx.sim.store.vehicle.get(r).unwrap().seats[seat].lease {
        let l = world_ctx.sim.store.seat_lease.get_mut(lr).unwrap();
        pressed = l.input.pressed.get(weapon).copied().unwrap_or(false); held = l.input.held.get(weapon).copied().unwrap_or(false); reload = l.input.reload;
        if let Some(pressed) = l.input.pressed.get_mut(weapon) { *pressed = false; }
        if pressed { super::super::live_seats::changed_lease_in(world_ctx, lr); }
    }
    let ball = BallView { reach, held: held || pressed };
    let v = world_ctx.sim.store.vehicle.get(r).unwrap();
    if v.flying && world_ctx.movement.family() == bfe_family::GameFamily::Swbf2 {
        w.lock_target_id = v.flight_lock_id.unwrap_or(-1.0); w.lock_generation = v.flight_lock_generation.unwrap_or(-1.0);
        w.lock_elapsed = v.flight_lock_timer.unwrap_or(0.0); w.lock_complete = v.flight_lock_state == Some(firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).locked);
    } else if missile_lock {
        let picked = lock_pick_in(world_ctx, r, &class, &w, seat, input.target, (masks, angles, ball));
        w.update_lock(&class, dt, picked);
    } else if homes {
        w.aim_lock(lock_pick_in(world_ctx, r, &class, &w, seat, input.target, (masks, angles, ball)));
    }
    let remote = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().remote;
    let suppressed = tow && world_ctx.sim.store.vehicle.get(r).unwrap().tow_target >= 0.0
        || remote.is_some_and(|droid| world_ctx.sim.store.recon_droid.get(droid).is_some_and(|d| !d.dead));
    let mut draws = Draws { units:&mut world_ctx.units,hull: r, seat: seat as u32, weapon: weapon as u32, random, binding, faults: 0, fault: "" };
    update_mounted(&mut w, weapon as u32, &class, dt, !suppressed && (held || pressed), !suppressed && pressed, reload, &mut draws, &mut shots);
    let (faults, fault) = (draws.faults, draws.fault);
    for _ in 0..faults { world_ctx.record_fault(crate::world::owner::FaultKind::WeaponTick, fault); }
    { let m = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get_mut(wr).unwrap(); m.state = w; m.input = input; m.class = Some(class); m.dirty = true; }
    for shot in &shots {
        if !world_ctx.sim.store.vehicle.get(r).is_some_and(|v| v.alive) { break; }
        if let ShotKind::Round { yaw, pitch, charge, target_id, target_generation, .. } = shot.kind {
            if let Some(m) = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get_mut(wr) { m.fired = m.fired.wrapping_add(1); }
            emit_in(world_ctx, r, seat, weapon, wr, yaw, pitch, charge, target_id, target_generation, clock, services.as_mut().map(WorldServices::reborrow));
        }
    }
    if let Some(m) = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get_mut(wr) { m.shots = shots; }
}

/// Vehicle.emitShot: geometry, spread, direct ordnance, synchronous fired
/// listeners, then presentation retained in the battle's ordered event buffer.
#[allow(clippy::too_many_arguments)]
// Vehicle.emitShot consumes the muzzle/barrel before the limits test. Preserve
// that ordering, then apply spread and any flyer assist. Tow launches share the
// same geometry but do not create an ordinary projectile.
fn emit_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, seat: usize, weapon: usize, wr: Ref<Mounted>, yaw: f64, pitch: f64, charge: f64, mut target_id: f64, mut target_generation: f64, clock: f64, services: Option<WorldServices<'_>>) {
    let Some((m, muzzle, target, bot)) = geometry_in(world_ctx, r, |h, weapons| {
        let keys = &weapons.get(wr).unwrap().keys;
        let mut muzzle = Vector3::default();
        let m = h.muzzle_of_seat(seat, weapon, keys, |_| clock, &mut muzzle);
        if h.held_by_limits(seat, weapon, m.aimer, keys) { return None; }
        Some((m, muzzle, h.pose.as_ref().unwrap().seats[seat].target, h.bot_aim(seat)))
    }) else { return; };
    let tow = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth.tow;
    let tow_override = if tow { tow_aim_in(world_ctx, r, seat, wr, &muzzle) } else { None };
    let fallback = tow_override.unwrap_or(bot);
    let mut direction = geometry_in(world_ctx, r, |h, weapons| {
        let aim_target = if tow_override.is_some() { None } else { target.as_ref() };
        h.shot_direction(seat, weapon, m.aimer, &weapons.get(wr).unwrap().keys, &muzzle, aim_target, Some(&fallback))
    });
    spread(yaw, pitch, &mut direction, &mut Vector3::default());
    let v = world_ctx.sim.store.vehicle.get(r).unwrap();
    let flying = v.flying;
    if flying && world_ctx.movement.family() == bfe_family::GameFamily::Swbf2 {
        target_id = if v.flight_lock_state == Some(firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).locked) { v.flight_lock_id.unwrap_or(-1.0) } else { -1.0 };
        target_generation = v.flight_lock_generation.unwrap_or(-1.0);
    }
    if flying && seat == 0 { assist_in(world_ctx, r, &muzzle, &mut direction); }
    let (owner, body, life, class) = {
        let v = world_ctx.sim.store.vehicle.get(r).unwrap();
        let owner = match v.seat_leases[seat].unit { crate::store::Nullable::Value(u) => OrdnanceOwner::Unit(u), _ => OrdnanceOwner::Vehicle(r) };
        (owner, v.body, v.target_generation, v.flight_class)
    };
    if let OrdnanceOwner::Unit(u) = owner {
        let human = world_ctx.sim.store.unit.get(u).is_some_and(|unit| unit.human);
        crate::units::f3::end_spawn_on_attack_in(&mut world_ctx.units, u.slot, human);
    }
    let config = crate::flight::FlightWorld::tuning(&mut JsWorld::new_in(world_ctx, r.slot), class.unwrap_or_default());
    let (ordnance, channel, emitter, guided) = {
        let weapon = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap();
        let b = &weapon.birth;
        (b.ordnance, weapon.input.channel, m.emitter.map_or(b.emitter, |i| b.muzzles[i].emitter), weapon.guided.then_some(weapon.state.def))
    };
    if tow { launch_tow_in(world_ctx, r, seat, weapon, wr, &muzzle, &direction); }
    else if let Some(def) = guided.filter(|_| f3::active_in(&world_ctx.units)) {
        let from = remote_muzzle_in(world_ctx, r, wr, &muzzle, &direction);
        let launched = match (owner, services) {
            (OrdnanceOwner::Unit(unit), Some(services)) => crate::recon::module::launch_mounted_in(world_ctx, def, from, direction, unit, body, services),
            _ => None,
        };
        if let Some(m) = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get_mut(wr) { m.remote = launched; }
    }
    else if let Some(def) = ordnance {
        let flight = flying_missiles(world_ctx.movement.family(), flying).then_some((firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).class_names[class.unwrap_or_default() as usize], config.missile_lifetime, config.missile_speed));
        fire_round_in(world_ctx, def, v3(&muzzle), v3(&direction), owner, Some(body), emitter, channel, target_id, target_generation,
            flight, None, services);
    }
    // Vehicle.emitShot captures its weapon state and muzzle before another
    // barrel advances. Game's fired observer is a journal/presentation notice;
    // owned worlds drain it in the shared stream after native work returns.
    let sample = if f3::active_in(&world_ctx.units) {
        crate::units::f3_fleet::mounted_sample_in(world_ctx, owner,crate::units::f3_hulls::member_in(&world_ctx.units, r))
    } else { F3MountedSample::default() };
    if f3::active_in(&world_ctx.units) { crate::units::f3_fleet::wire_shot_in(world_ctx, &sample); }
    let event = FfShot {
        state: firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().state.clone(), hull: r, life,
        seat: seat as u32, weapon: weapon as u32, owner, yaw, pitch, charge,
        target_id, target_generation, origin: v3(&muzzle), direction: v3(&direction), sample,
    };
    event.emit(&mut world_ctx.sim.events);
    if !f3::active_in(&world_ctx.units) {
        let events = 0;
        import_f2_fired(&FfFired { shot: event, events });
    }
}

/// Where a steered rocket leaves its vehicle: past the muzzle by the weapon's FirePointExtraOffset
/// (right, up and forward of the shot), or at the vehicle's own center when something stands between.
fn remote_muzzle_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, wr: Ref<Mounted>, muzzle: &Vector3, direction: &Vector3) -> Vector3 {
    let offset = {
        let m = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap();
        let v = m.class.as_ref().unwrap().levels[m.state.level as usize].field("FirePointExtraOffset");
        [v.at(0).nn(0.0), v.at(1).nn(0.0), v.at(2).nn(0.0)]
    };
    let mut right = Vector3::default();
    right.cross_vectors(direction, &Vector3::new(0.0, 1.0, 0.0)).normalize();
    let mut up = Vector3::default();
    up.cross_vectors(&right, direction);
    let mut point = *muzzle;
    point.add_scaled_vector(&right, offset[0]).add_scaled_vector(&up, offset[1]).add_scaled_vector(direction, offset[2]);
    let v = world_ctx.sim.store.vehicle.get(r).unwrap();
    let (center, body) = (vec(&v.item_center), v.body);
    let mut way = point;
    way.sub(&center);
    let far = way.length();
    if far < 1e-6 { return point; }
    way.divide_scalar(far);
    let world = f3::collision_world_in(&world_ctx.units);
    let blocked = crate::units::native::ordnance_cast_in(world_ctx, world, v3(&center), v3(&way), far, Some(body), false, false).is_some();
    if blocked { center } else { point }
}

/// Whether a hull's missiles fly by its class's flight tuning. A 2004 craft's missile is
/// an ordinary one, with its ordnance's own speed, life and turn.
fn flying_missiles(family: bfe_family::GameFamily, flying: bool) -> bool {
    flying && family == bfe_family::GameFamily::Swbf2
}

/// Shared Ordnance.fire seam for hulls and stationary crews. Beam emitters
/// retain their original identity; only hull flight missiles get flight keys.
#[allow(clippy::too_many_arguments)]
// Both stationary crews and hull weapons execute Ordnance.fire natively.
pub(crate) fn fire_round_in(world_ctx: &mut crate::world::owner::World, def: crate::store::DefId, origin: Vec3, direction: Vec3, owner: OrdnanceOwner, body: Option<Ref<Body>>,
    emitter: BeamSource, channel: f64, target: f64, generation: f64, flight: Option<(StrId, f64, f64)>, bolt_damage: Option<f64>, services: Option<WorldServices<'_>>) -> Option<crate::ordnance::world::Shot> {
    let mut world = crate::ordnance::module::JsWorld::with_services(world_ctx, services);
    let mut cx = crate::ordnance::Cx::new(&mut world);
    let round = cx.fire_round_with_damage(def, origin, direction, owner, None, body, emitter, channel, Some(target), Some(generation), bolt_damage);
    if let Some((class, lifetime, speed)) = flight { if let Some(crate::ordnance::world::Shot::Round(r)) = round {
        if cx.s().round.get(r).is_some_and(|r| r.kind == RoundKind::Missile) { cx.flight_missile(r, Some(class), lifetime, speed); }
    } }
    world.finish();
    round

}

/// assistShot, on canonical hull fields and registry facts.
// assistShot uses the canonical lock and craft class.
// An assist changes direction only after the muzzle and spread are known; it
// must not replace the seat's stored target or the next weapon's bot aim.
fn assist_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, origin: &Vector3, direction: &mut Vector3) {
    let v = world_ctx.sim.store.vehicle.get(r).unwrap();
    let id = v.flight_assist_id.unwrap_or(-1.0);
    let class = v.flight_class.unwrap_or_default();
    let mut world = JsWorld::new_in(world_ctx, r.slot);
    if !world.environment().assists || id < 0.0 { return; }
    let Some(i) = world.member_by_id(id) else { return };
    let facts = target_facts(world.world_ctx,r, i, false, true);
    if !facts.alive { return; }
    let point = vec(&facts.aim);
    let t = world.tuning(class);
    let mut d = point; d.sub(origin).normalize();
    if direction.dot(&d) > v8math::cos(t.assist_cone * std::f64::consts::PI / 180.0) {
        direction.lerp(&d, t.assist_strength).normalize();
    }
}

// launchTow starts from a collision body's owner. Resolve the canonical hull
// handle in fleet order rather than treating a scene body index as a vehicle
// slot, which would attach cables to unrelated moving objects.
fn hit_hull_in(world_ctx: &mut crate::world::owner::World, body: Option<u32>) -> Option<Ref<Vehicle>> {
    let body = body?;
    let n = world_ctx.sim.store.vehicles.vehicles.len();
    for i in 0..n {
        let r = world_ctx.sim.store.vehicles.vehicles[i];
        if world_ctx.sim.store.vehicle.get(r).unwrap().body.slot == body { return Some(r); }
    }
    None
}
// nearestWalker excludes the source and, when requested, non-enemies and dead
// walkers. Keep that filter separate from a direct body hit, whose leg test
// has its own original acceptance rules.
fn command_walker_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, source: Ref<Vehicle>, live_enemy: bool) -> bool {
    let Some(c) = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts.get(r.slot as usize).and_then(Option::as_ref) else { return false };
    if !c.command_walker { return false; }
    if !live_enemy { return true; }
    let v = world_ctx.sim.store.vehicle.get(r).unwrap(); let s = world_ctx.sim.store.vehicle.get(source).unwrap();
    v.alive && v.team != s.team
}
// Vehicle.nearestWalker keeps the first equally near candidate. Iterate the
// fleet's construction order, not slab order after retirement/reuse, so AI and
// human tow assistance make the same selection as JS.
fn nearest_walker_in(world_ctx: &mut crate::world::owner::World, source: Ref<Vehicle>, range: f64) -> Option<Ref<Vehicle>> {
    let p = vec(&world_ctx.sim.store.vehicle.get(source).unwrap().position);
    let mut best = None; let mut span = range * range;
    let n = world_ctx.sim.store.vehicles.vehicles.len();
    for i in 0..n {
        let r = world_ctx.sim.store.vehicles.vehicles[i];
        if !command_walker_in(world_ctx, r, source, true) { continue; }
        let d = vec(&world_ctx.sim.store.vehicle.get(r).unwrap().position).distance_to_squared(&p);
        if d < span { span = d; best = Some(r); }
    }
    best
}
// Vehicle.towAim chooses an anchor in the walker's bind-space leg columns.
// The animated feet do not redefine cable attachment, even while gameplay
// rendering eases those legs for the next physics substep.
fn leg_near_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, origin: &Vector3) -> Option<Vector3> {
    let c = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[r.slot as usize].as_ref().unwrap();
    let v = world_ctx.sim.store.vehicle.get(r).unwrap();
    nearest_leg(&c.legs, &Matrix4 { elements: v.matrix }, origin).map(|(_, p)| p)
}
// Vehicle.legAt keeps the hit below the pelvis and clamps its height to the
// selected leg. Store the returned local anchor, so future cable endpoints
// follow that walker without another collision query.
fn leg_hit_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, point: &Vector3) -> Option<(usize, Vector3)> {
    let c = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[r.slot as usize].as_ref().unwrap();
    let v = world_ctx.sim.store.vehicle.get(r).unwrap();
    let mut inverse = Matrix4 { elements: v.matrix }; inverse.invert();
    leg_at(&c.legs, c.leg_top, v.bounds_min[1], &inverse, point)
}

/// Vehicle.towAim: a body hit may choose a command walker even when it is
/// friendly; nearestWalker is the fallback and excludes friends and dead hulls.
fn tow_aim_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, seat: usize, wr: Ref<Mounted>, muzzle: &Vector3) -> Option<Vector3> {
    let (origin, direction) = geometry_in(world_ctx, r, |h, _| (h.aim_origin(seat), h.bot_aim(seat)));
    let range = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth.range;
    let body = world_ctx.sim.store.vehicle.get(r).unwrap().body.slot;
    let hit = JsWorld::new_in(world_ctx, r.slot).cast(&origin, &direction, range, Some(body));
    let target = hit.and_then(|h| hit_hull_in(world_ctx, h.body)).filter(|&t| command_walker_in(world_ctx, t, r, false)).or_else(|| nearest_walker_in(world_ctx, r, range))?;
    let mut p = leg_near_in(world_ctx, target, muzzle)?; p.sub(muzzle).normalize(); Some(p)
}

/// Vehicles.launchTow: the harpoon must hit an enemy command walker's leg.
/// A bot's body hit retries toward the nearest leg, with the original range; a person's glances off.
// Vehicles.launchTow first considers the body actually hit, then assistance.
// Attach both canonical endpoints before publishing an event; an immediate
// release or reciprocal blast must observe the new relationship.
fn launch_tow_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, seat: usize, weapon: usize, wr: Ref<Mounted>, origin: &Vector3, direction: &Vector3) -> bool {
    let range = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth.range;
    let body = world_ctx.sim.store.vehicle.get(r).unwrap().body.slot;
    let Some(hit) = JsWorld::new_in(world_ctx, r.slot).cast(origin, direction, range, Some(body)) else { return false };
    let Some(target) = hit_hull_in(world_ctx, hit.body).filter(|&t| command_walker_in(world_ctx, t, r, true)) else { return false };
    let mut leg = leg_hit_in(world_ctx, target, &hit.point);
    let person = match world_ctx.sim.store.vehicle.get(r).unwrap().seat_leases[seat].unit {
        crate::store::Nullable::Value(u) => world_ctx.sim.store.unit.get(u).is_some_and(|u| u.human),
        _ => false,
    };
    if leg.is_none() && !person {
        if let Some(mut p) = leg_near_in(world_ctx, target, origin) {
            p.sub(origin); let far = p.length();
            if far > 1e-3 {
                let hit = JsWorld::new_in(world_ctx, r.slot).cast(origin, p.divide_scalar(far), v8math::min(range, far + 2.0), Some(body));
                if let Some(hit) = hit.filter(|h| hit_hull_in(world_ctx, h.body) == Some(target)) { leg = leg_hit_in(world_ctx, target, &hit.point); }
            }
        }
    }
    let Some((leg, local)) = leg else { return false };
    if world_ctx.sim.store.vehicle.get(r).unwrap().tow_target >= 0.0 { { let reason = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).retow; release_in(world_ctx, r, reason); }; }
    let target_life = world_ctx.sim.store.vehicle.get(target).unwrap().target_generation;
    let source = world_ctx.sim.store.vehicle.get(r).unwrap();
    let source_life = source.target_generation;
    let p = source.position; let t = world_ctx.sim.store.vehicle.get(target).unwrap().position;
    let around = v8math::atan2(p[0] - t[0], p[2] - t[2]);
    let length = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).weapons.get(wr).unwrap().birth.cable_length;
    let slot = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables.iter().position(|t| t.source == r);
    let cable = Cable { source: r, target, source_life, target_life, seat, weapon, length, start: Vector3::default(), end: Vector3::default() };
    if let Some(i) = slot { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables[i] = cable; } else { firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables.push(cable); }
    let target_index = world_ctx.sim.store.vehicles.vehicles.iter().position(|&t| t == target).unwrap();
    let name = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[target.slot as usize].as_ref().unwrap().leg_names[leg];
    super::super::mark_changed_in(&mut world_ctx.fleet, r);
    let v = world_ctx.sim.store.vehicle.get_mut(r).unwrap();
    v.tow_target = target_index as f64; v.tow_local = v3(&local); v.tow_leg = name; v.tow_angle = around; v.tow_winding = 0.0;
    FfTow { source: r, life: source_life, seat: seat as u32, weapon: weapon as u32, reason: firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).attached }.emit(&mut world_ctx.sim.events);
    true
}
// Vehicles.releaseTow clears the source before notifying presentation.
// Generation-qualified events can still name that historical life without
// letting a later respawn inherit its cable or winding angle.
fn release_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, reason: StrId) {
    let Some(v) = world_ctx.sim.store.vehicle.get_mut(r) else { return };
    if v.tow_target < 0.0 { return; }
    v.tow_target = -1.0; v.tow_winding = 0.0; v.tow_leg = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).empty;
    super::super::mark_changed_in(&mut world_ctx.fleet, r);
    if reason == firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).empty { return; }
    if let Some(t) = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables.iter().find(|t| t.source == r) {
        FfTow { source: r, life: t.source_life, seat: t.seat as u32, weapon: t.weapon as u32, reason }.emit(&mut world_ctx.sim.events);
    }
}

/// Vehicles.updateTethers. Commit the source's release before damage, and
/// never store a saved source or target hull after synchronous blast damage.
// Vehicles.updateTethers follows the existing cable list order. Opposite
// turns unwind the accumulated angle, and a trip damages the walker before
// reciprocal explosion callbacks can inspect or destroy the towing craft.
fn update_tethers_in(world_ctx: &mut crate::world::owner::World, mut services: Option<WorldServices<'_>>) {
    let n = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables.len();
    for i in 0..n {
        let (r, target, life, target_life, seat, length) = {
            let t = &firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables[i]; (t.source, t.target, t.source_life, t.target_life, t.seat, t.length)
        };
        let Some(v) = world_ctx.sim.store.vehicle.get(r) else { continue };
        if v.target_generation != life || v.tow_target < 0.0 { continue; }
        let local = vec(&v.tow_local);
        let target_alive = world_ctx.sim.store.vehicle.get(target).is_some_and(|v| v.alive && v.target_generation == target_life);
        let matrix = Matrix4 { elements: world_ctx.sim.store.vehicle.get(target).unwrap().matrix };
        let start = geometry_in(world_ctx, r, |h, _| {
            let pose = h.pose.as_mut().unwrap();
            let node = pose.seats.get(seat).and_then(|s| s.turret).or_else(|| pose.seats.iter().find_map(|s| s.turret));
            let mut start = h.center;
            if let Some(node) = node { pose.rig.tree.get_world_position(node, &mut start); } else { start.apply_matrix4(&h.matrix); }
            start
        });
        let mut end = local; end.apply_matrix4(&matrix);
        firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables[i].start = start; firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).cables[i].end = end;
        if !world_ctx.sim.store.vehicle.get(r).unwrap().alive || !target_alive { { let reason = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).empty; release_in(world_ctx, r, reason); }; continue; }
        if start.distance_to(&end) > length * 1.2 { { let reason = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).snapped; release_in(world_ctx, r, reason); }; continue; }
        let s = world_ctx.sim.store.vehicle.get(r).unwrap(); let t = world_ctx.sim.store.vehicle.get(target).unwrap();
        let (around, wound, trip) = winding(s.tow_angle, s.tow_winding, &vec(&s.position), &vec(&t.position));
        super::super::mark_changed_in(&mut world_ctx.fleet, r);
        let s = world_ctx.sim.store.vehicle.get_mut(r).unwrap(); s.tow_angle = around; s.tow_winding = wound;
        if trip {
            let owner = match s.seat_leases[seat].unit { crate::store::Nullable::Value(u) => OrdnanceOwner::Unit(u), _ => OrdnanceOwner::Vehicle(r) };
            { let reason = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).tripped; release_in(world_ctx, r, reason); };
            if let Some(services) = &mut services {
                // Vehicles.updateTethers finishes the tripped walker's crew
                // deaths and blast before continuing the next retained cable.
                crate::units::f3_hulls::mutate_in(world_ctx, target, f64::INFINITY, Some(owner), services.reborrow());
            } else {
                let (tag, slot, gen) = match owner { OrdnanceOwner::Unit(u) => (2, u.slot, u.gen), _ => (3, r.slot, r.gen) };
                super::super::f2_command_in(world_ctx, target.slot, target.gen, target_life, 0, f64::INFINITY, tag, slot, gen);
            }
        }
    }
}

// BeamSource identity is created at weapon birth. Keep the actual node and
// aimer selected by JS setup, including fallback emitters that do not share a
// barrel's frame. No live JS geometry adapter is needed for following beams.
fn register_emitter_in(world_ctx: &mut crate::world::owner::World, source: BeamSource, hull: Ref<Vehicle>, life: f64, seat: usize, weapon: usize, node: Option<three::NodeId>, aimer: Option<usize>) {
    if let BeamSource::Emitter(identity) = source {
        let slots = &mut firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).emitters;
        if slots.len() <= identity.slot as usize { slots.resize_with(identity.slot as usize + 1, || None); }
        slots[identity.slot as usize] = Some(Emitter { identity, hull, life, seat, weapon, node, aimer });
    }
}
// A source is valid only for the same hull handle and gameplay life. The
// stationary-crew emitter namespace is handled separately, so these lookups
// cannot accidentally reinterpret a released turret lease as a hull weapon.
fn emitter_in(world_ctx: &mut crate::world::owner::World, source: BeamSource) -> Option<Emitter> {
    if !super::super::active_in(&world_ctx.fleet) { return None; }
    let BeamSource::Emitter(r) = source else { return None };
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).emitters.get(r.slot as usize).copied().flatten().filter(|e| e.identity == r)
}
/// OrdnanceWorld.gone for mounted emitters, qualified by hull and gameplay life.
pub(crate) fn emitter_gone_in(world_ctx: &mut crate::world::owner::World, source: BeamSource) -> Option<bool> {
    let e = emitter_in(world_ctx, source)?;
    Some(!world_ctx.sim.store.vehicle.get(e.hull).is_some_and(|v| v.alive && v.target_generation == e.life))
}
fn emitter_matrix_in(world_ctx: &mut crate::world::owner::World, e: Emitter) -> Matrix4 {
    match e.node {
        Some(node) => world_ctx.fleet.poses[e.hull.slot as usize].as_ref().unwrap().pose.rig.tree.node(node).matrix_world,
        None => Matrix4 { elements: world_ctx.sim.store.vehicle.get(e.hull).unwrap().matrix },
    }
}
/// OrdnanceWorld.beamLocalOrigin: retain the actual emitter's local start.
// Ordnance.fireBeam keeps its origin in the emitter's original local frame.
// Use the retained native node matrix here, before any future hull or gun
// movement, and preserve that frame when the beam asks for its next pose.
pub(crate) fn emitter_local_in(world_ctx: &mut crate::world::owner::World, source: BeamSource, origin: [f64; 3]) -> Option<[f64; 3]> {
    let e = emitter_in(world_ctx, source)?;
    let mut inverse = emitter_matrix_in(world_ctx, e); inverse.invert();
    let mut p = vec(&origin); p.apply_matrix4(&inverse); Some(v3(&p))
}
/// OrdnanceWorld.beamPose reads the retained rig directly.
// Ordnance.updateBeam reads the original emitter, not the current seat owner.
// This native intercept and the stationary lease intercept must both remain:
// their lifetime and fallback frame contracts are intentionally distinct.
pub(crate) fn emitter_pose_in(world_ctx: &mut crate::world::owner::World, source: BeamSource, local: [f64; 3], position: &mut [f64; 3], direction: &mut [f64; 3]) -> bool {
    let Some(e) = emitter_in(world_ctx, source) else { return false };
    if emitter_gone_in(world_ctx, source) == Some(true) { return true; }
    let mut p = vec(&local); p.apply_matrix4(&emitter_matrix_in(world_ctx, e)); *position = v3(&p);
    let wr = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).crafts[e.hull.slot as usize].as_ref().unwrap().seats[e.seat][e.weapon];
    let d = geometry_in(world_ctx, e.hull, |h, weapons| {
        h.beam_direction(e.seat, e.weapon, e.node, e.aimer, &weapons.get(wr).unwrap().keys, &mut Vector3::default())
    });
    *direction = v3(&d); true
}

/// PowerupStation.serve sends ammunition as one scalar command per hull.
/// It never imports the mirrored weapon clocks back into the mounted slab.

pub(crate) fn f2_firing_supply_in(world_ctx: &mut crate::world::owner::World) -> Option<&[f64]> {
    let a = { let (row, heap) = world_ctx.sim.calls.args(); FfSupply::take(row, heap) };
    let changed = supply_station_in(world_ctx, a.hull, a.life, a.amount);

    publish_for_in(world_ctx, Some(a.hull));
    let result = FfSupplyResult { changed, ..Default::default() };
    firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).supply_result.result(FfSupplyResult::WORDS, |row, heap| result.put(row, heap));
    Some(&firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings).supply_result.block.words)
}

// givePowerup uses the same canonical mounted ammunition as Station.serve.
// The caller owns publication; no nested export or second hull copy is needed.
pub(crate) fn supply_in(world_ctx: &mut crate::world::owner::World, hull: Ref<Vehicle>, amount: f64, powerup: bool) -> bool {
    let state = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);
    let c = state.crafts[hull.slot as usize].as_ref().expect("prepared supply hull");
    if c.id != hull { return false; }
    let mut changed = false;
    for seat in &c.seats { for &r in seat {
        let m = state.weapons.get_mut(r).unwrap();
        let level = m.state.level(m.class.as_ref().unwrap());
        if crate::combat::weapons::supply(&mut m.state,level,amount,powerup) {
            m.dirty = true; changed = true;
        }
    }}
    changed
}

/// Native stations reject an old hull life before changing its retained guns.
pub(crate) fn supply_station_in(world_ctx: &mut crate::world::owner::World, hull: Ref<Vehicle>,life:f64,amount:f64)->bool{
    if !world_ctx.sim.store.vehicle.get(hull).is_some_and(|v|v.target_generation==life){return false;}
    supply_in(world_ctx, hull,amount,false)
}
/// Every seat's mounted weapon definitions in seat and weapon order, as the
/// page's `hull.seats[i].weapons[j].state.levels[0]` names them (the F4
/// owners register each once). A hull without a craft answers no seats.
pub(crate) fn seat_weapon_defs_in(world_ctx: &mut crate::world::owner::World, hull:Ref<Vehicle>)->Vec<Vec<crate::store::DefId>>{
    let st=firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);
    let Some(craft)=st.crafts.get(hull.slot as usize).and_then(|c|c.as_ref()).filter(|c|c.id==hull) else {return Vec::new()};
    craft.seats.iter().map(|seat|seat.iter().filter_map(|w|st.weapons.get(*w).map(|w|w.state.def)).collect()).collect()
}
/// Statistics observe the seat's first weapon, independently of selection.
pub(crate) fn first_weapon_in(world_ctx: &mut crate::world::owner::World, hull:Ref<Vehicle>,seat:usize)->Option<(crate::store::DefId,f64)>{
    let st=firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);let craft=st.crafts.get(hull.slot as usize)?.as_ref()?;
    if craft.id!=hull{return None;}let weapon=*craft.seats.get(seat)?.first()?;
    let w=&st.weapons.get(weapon)?.state;Some((w.def,w.level))
}

impl State {
    fn reset_weapons(&mut self, r: Ref<Vehicle>) {
        let st = self;
        if let Some(slot) = st.crafts.get_mut(r.slot as usize) {
            if slot.as_ref().is_some_and(|c| c.id == r) {
                let c = slot.take().unwrap();
                for s in c.seats { for w in s { st.weapons.remove(w); } }
            }
        }
    }
    fn reset_life(&mut self, r: Ref<Vehicle>, life: f64) {
        let st = self;
        let craft = st.crafts[r.slot as usize].as_mut().expect("prepared mounted hull");
        craft.life = life; craft.consumed.fill(false);
        for seat in &craft.seats { for &reference in seat {
            let weapon = st.weapons.get_mut(reference).unwrap();
            weapon.state.clone_from(&weapon.birth.state);
            weapon.remote = None;
            weapon.random_binding = u32::MAX;
            weapon.shots.clear(); weapon.dirty = true;
            weapon.input = FfWeaponInput {
                channel: weapon.birth.channel, target: -2, has_random: weapon.state.random,
                random_binding: u32::MAX, floor: weapon.state.floor,
                spread_scale: weapon.state.spread_scale, sniper_scale: weapon.state.sniper_scale,
                yaw_spread_override: weapon.state.yaw_spread_override,
            };
        } }
        for emitter in st.emitters.iter_mut().flatten() {
            if emitter.hull == r { emitter.life = life; }
        }
    }
    fn rebuild_publication(&mut self, ) {
        let st = self;
        st.published.clear();
        for c in st.crafts.iter().flatten() {
            let mut seats = Vec::new();
            for (i, s) in c.seats.iter().enumerate() {
                let mut weapons = Vec::new();
                for &r in s {
                    let w = st.weapons.get(r).unwrap();
                    weapons.push(FfWeaponOut { state: w.state.clone(), random_binding:w.random_binding, barrel: 0.0, kicks: vec![None; w.birth.muzzles.len()] });
                }
                seats.push(FfSeatOut { consumed: c.consumed[i], weapons });
            }
            st.published.push(FfHullOut { hull: c.id, life: c.life, seats });
        }
        st.cable_output.words.reserve(8192); st.cable_output.heap.reserve(1024);
        st.output.words.reserve(32768); st.output.heap.reserve(32768);
    }
    fn inputs(&mut self, data: &[f64], whole_tick:bool,native:bool) -> usize {
        let mut o = 0;
        let st = self;
        for c in st.crafts.iter_mut().flatten() {
            for used in &mut c.consumed { *used = false; }
        }
        if data.len() < FfInputs::WORDS { return 0; }
        let header = FfInputs::take(data, &[]); o += FfInputs::WORDS;
        let count = (header.count as usize).min((data.len() - o) / FfWeaponChange::WORDS);
        for _ in 0..count {
            let a = FfWeaponChange::take(&data[o..], &[]); o += FfWeaponChange::WORDS;
            let Some(c) = st.crafts.get(a.hull.slot as usize).and_then(Option::as_ref) else { continue };
            if c.id != a.hull || c.life != a.life { continue; }
            let Some(&wr) = c.seats.get(a.seat as usize).and_then(|seat| seat.get(a.weapon as usize)) else { continue };
            // A newly boarded native bot supersedes the earlier unoccupied
            // seat input. Its target hint was frozen after AI at the source slot.
            if whole_tick && st.weapons.get(wr).unwrap().input.target != -2 {continue;}
            st.weapons.get_mut(wr).unwrap().input = a.input;
        }
        for c in st.crafts.iter().flatten() { for seat in &c.seats { for &wr in seat {
            let w = st.weapons.get_mut(wr).unwrap();
            w.state.random = w.input.has_random;
            if native { w.random_binding = w.input.random_binding; }
            w.state.floor = w.input.floor;
            if w.state.kick < w.state.floor { w.state.kick = w.state.floor; }
            w.state.spread_scale = w.input.spread_scale; w.state.sniper_scale = w.input.sniper_scale;
            w.state.yaw_spread_override = w.input.yaw_spread_override;
        } } }
        o
    }
    fn bind_random(&mut self, hull: Ref<Vehicle>, seat: usize, binding: u32) {
        let craft = self.crafts[hull.slot as usize].as_ref().unwrap();
        for &reference in &craft.seats[seat] {
            let weapon = self.weapons.get_mut(reference).unwrap();
            weapon.random_binding = binding; weapon.state.random = binding != u32::MAX;
            weapon.input.random_binding = binding; weapon.input.has_random = weapon.state.random;
            weapon.dirty = true;
        }
    }
    fn policy(&mut self,units:&mut crate::units::owner::Units, r: Ref<Vehicle>, seat: usize, player: bool, random: bool) {
        let c = self.crafts[r.slot as usize].as_ref().unwrap();
        for &wr in &c.seats[seat] {
            let w = self.weapons.get_mut(wr).unwrap(); let d = w.state.level(w.class.as_ref().unwrap());
            w.random=None;
            w.state.floor = if player { -d.get(K::SpreadThreshold).or(0.0) } else { 0.0 };
            if w.state.kick < w.state.floor { w.state.kick = w.state.floor; }
            w.state.spread_scale = 1.0; w.state.sniper_scale = 0.0; w.state.yaw_spread_override = None; w.state.random = random; w.dirty = true;
            if f3::active_in(units) {
                w.random_binding = if random { f3::seat_binding_in(units) } else { u32::MAX };
                w.input.random_binding = w.random_binding; w.input.has_random = random;
                w.input.floor = w.state.floor; w.input.spread_scale = 1.0;
                w.input.sniper_scale = 0.0; w.input.yaw_spread_override = None;
            }
        }
    }
    fn bind_ai_stream(&mut self, store: &Store, hull:crate::vehicles::f2_seats::HullLife,seat:usize,stream:crate::ai::random::SharedRandom)->bool {
        if !(*store).vehicle.get(hull.vehicle).is_some_and(|h|h.target_generation==hull.life) {return false;}
        let st=self;let Some(craft)=st.crafts.get(hull.vehicle.slot as usize).and_then(Option::as_ref) else {return false};
        if craft.id!=hull.vehicle||craft.life!=hull.life {return false;}
        let Some(weapons)=craft.seats.get(seat) else {return false};
        for &r in weapons {
            let weapon=st.weapons.get_mut(r).unwrap();assert!(weapon.class.is_some(),"AI bind outside a detached fire update");
            // SeatUnit.initialize's seatArsenal assigns a missing authored
            // channel from the weapon's seat index. Its cold cooked value must
            // reach projectile attribution before the first native bot shot.
            weapon.input.channel=weapon.birth.channel;
            weapon.random=Some(stream.clone());weapon.dirty|=!weapon.state.random;weapon.state.random=true;
        }
        true
    }
    fn freeze_ai_targets(&mut self, w:&mut crate::world::owner::World, ai:&dyn crate::ai::owned::callbacks::Callbacks) {
        let count=w.sim.store.vehicles.vehicles.len();
        for index in 0..count {
            let hull=w.sim.store.vehicles.vehicles[index];
            let Some(craft)=self.crafts.get(hull.slot as usize).and_then(Option::as_ref) else{continue};
            if craft.id!=hull {continue;}
            let seats=craft.seats.len();
            for seat in 0..seats {
                let hint=w.sim.store.vehicle.get(hull).and_then(|hull|hull.seats.get(seat)).and_then(|seat|seat.lease)
                    .and_then(|lease|w.sim.store.seat_lease.get(lease)).and_then(|lease|lease.unit.map(|unit|(unit,lease.controllable)));
                let hint=hint.map(|(unit,control)|ai.weapon_hint_in(w,unit,control));
                let target=match hint {
                    Some(hint) if hint.bot=>hint.target.and_then(|target| {
                        // Ordinary factory order matches native slots. Check the
                        // complete qualified reference before using that index;
                        // sparse or reordered registries retain source lookup.
                        let list=&w.sim.store.units.list;
                        if let crate::gen::Member::Unit(unit)=target {
                            let slot=unit.slot as usize;if list.get(slot)==Some(&target) {return Some(slot);}
                        }
                        list.iter().position(|member|*member==target)
                    }).map_or(-1,|index|index as i32),
                    _=>-2,
                };
                let count=self.crafts[hull.slot as usize].as_ref().unwrap().seats[seat].len();
                for weapon in 0..count {
                    let reference=self.crafts[hull.slot as usize].as_ref().unwrap().seats[seat][weapon];
                    self.weapons.get_mut(reference).unwrap().input.target=target;
                }
            }
        }
    }
    fn weapon_count_owned(&self, store:&crate::gen::Store,hull:crate::vehicles::f2_seats::HullLife,seat:usize)->Option<usize> {
        if store.vehicle.get(hull.vehicle)?.target_generation!=hull.life {return None;}
        let craft=self.crafts.get(hull.vehicle.slot as usize)?.as_ref()?;
        if craft.id!=hull.vehicle||craft.life!=hull.life {return None;}
        Some(craft.seats.get(seat)?.len())
    }
    fn with_weapon_owned<R>(&self, store:&crate::gen::Store,hull:crate::vehicles::f2_seats::HullLife,seat:usize,index:usize,
    read:impl FnOnce(&Weapon)->R)->Option<R> {
        if store.vehicle.get(hull.vehicle)?.target_generation!=hull.life {return None;}
        let st=self;let craft=st.crafts.get(hull.vehicle.slot as usize)?.as_ref()?;
        if craft.id!=hull.vehicle||craft.life!=hull.life {return None;}
        let weapon=st.weapons.get(*craft.seats.get(seat)?.get(index)?)?;
        weapon.class.as_ref()?;
        Some(read(&weapon.state))
    }
    fn edit_weapon_owned<R>(&mut self, store:&crate::gen::Store,hull:crate::vehicles::f2_seats::HullLife,seat:usize,index:usize,
    edit:impl FnOnce(&mut crate::ai::combat::world::WeaponSettings)->R)->Option<R> {
        if store.vehicle.get(hull.vehicle)?.target_generation!=hull.life {return None;}
        let st=self;let craft=st.crafts.get(hull.vehicle.slot as usize)?.as_ref()?;
        if craft.id!=hull.vehicle||craft.life!=hull.life {return None;}
        let weapon=st.weapons.get_mut(*craft.seats.get(seat)?.get(index)?)?;
        weapon.class.as_ref()?;
        let (result,changed)=crate::ai::owned::weapons::edit_state(&mut weapon.state,edit);
        // prepareStep reapplies retained foreign settings before firing. Native
        // Aimer.update/prepareSpread now own these edits, so retain them there too;
        // a later explicit seatWeaponPolicy input still overrides at its old slot.
        weapon.input.floor=weapon.state.floor;
        weapon.input.spread_scale=weapon.state.spread_scale;
        weapon.input.sniper_scale=weapon.state.sniper_scale;
        weapon.input.yaw_spread_override=weapon.state.yaw_spread_override;
        weapon.dirty|=changed;Some(result)
    }
    fn publish_for(&mut self, poses: &[Option<crate::vehicles::module::Posed>], only: Option<Ref<Vehicle>>) -> &[f64] {
        let st = self;
        let n = st.crafts.iter().flatten().filter(|c| only.is_none_or(|r| c.id == r) && dirty(st, c)).count();
        st.output.begin(n, FfHullOut::WORDS);
        let mut at = 0;
        // The shape of each nested record was created at birth. Clone_from here
        // copies scalar Weapon state into that retained shape; it does not clone class
        // tables, definitions, geometry or animation clips during the phase.
        for row in &mut st.published {
            if only.is_some_and(|r| row.hull != r) { continue; }
            let c = st.crafts[row.hull.slot as usize].as_ref().unwrap();
            let changed = c.seats.iter().any(|s| s.iter().any(|&r| st.weapons.get(r).unwrap().dirty));
            if !changed { continue; }
            row.life = c.life;
            for (i, seat) in row.seats.iter_mut().enumerate() {
                seat.consumed = c.consumed[i];
                for (j, out) in seat.weapons.iter_mut().enumerate() {
                    let w = st.weapons.get_mut(c.seats[i][j]).unwrap();
                    out.state.clone_from(&w.state); out.random_binding = w.random_binding; w.dirty = false;
                    if let Some(p) = poses[c.id.slot as usize].as_ref() {
                        let wp = &p.pose.seats[i].weapons[j]; out.barrel = wp.barrel;
                        for (k, kick) in out.kicks.iter_mut().enumerate() { *kick = wp.muzzles[k].kick_at; }
                    }
                }
            }
            let (words, heap) = st.output.row(at); row.put(words, heap); at += 1;
        }
        st.output.finish();
        st.cable_output.begin(st.cables.len(), FfCableOut::WORDS);
        for (i, t) in st.cables.iter().enumerate() {
            let out = FfCableOut { source: t.source, target: t.target, seat: t.seat as u32, weapon: t.weapon as u32,
                length: t.length, start: v3(&t.start), end: v3(&t.end) };
            let (words, heap) = st.cable_output.row(i); out.put(words, heap);
        }
        st.cable_output.finish();
        &st.output.words
    }
}

impl State {
    // The authoritative rig has one owner even though fire geometry uses Hull
    // methods. Swapping it back also retains barrel turns consumed by a muzzle
    // that is later rejected for being outside its limits.
    fn with_geometry<R>(&mut self, store: &Store, poses: &mut [Option<crate::vehicles::module::Posed>], r: Ref<Vehicle>,
        run: impl FnOnce(&mut Hull, &Slab<Mounted>) -> R) -> R {
        let c = self.crafts[r.slot as usize].as_mut().unwrap();
        let v = store.vehicle.get(r).unwrap();
        let h = &mut c.geometry;
        h.id = r; h.alive = v.alive; h.flying = v.flying;
        h.position = vec(&v.position); h.yaw = v.yaw; h.tilt = v.tilt; h.roll = v.roll;
        h.center = vec(&v.center); h.size = vec(&v.size); h.matrix.elements = v.matrix;
        h.quaternion = three::Quaternion::new(v.quaternion[0], v.quaternion[1], v.quaternion[2], v.quaternion[3]);
        h.seat_index = v.seat_index as usize;
        for (i, s) in h.seats.iter_mut().enumerate() {
            if let Some(view) = v.seat_views.get(i) {
                s.pitch_limits = view.pitch_limits;
                s.yaw_limits = view.yaw_limits;
                s.wrap_yaw = view.wrap_yaw;
            }
            s.aim_yaw = v.seats[i].aim_yaw; s.pitch = v.seats[i].pitch;
            s.lease = v.seats[i].lease.map(|_| {
                let l = &v.seat_leases[i];
                let unit = match l.unit { crate::store::Nullable::Value(u) => Some(u), _ => None };
                let human = l.human == Some(true);
                let network_human = l.network_human == Some(true);
                let first_person = (human || network_human)
                    && unit.and_then(|u| store.unit.get(u)).is_some_and(|u| u.combat.first_person);
                crate::vehicles::hull::Lease { human, network_human, first_person, unit, ..Default::default() }
            });
        }
        std::mem::swap(h.pose.as_mut().unwrap(), &mut poses[r.slot as usize].as_mut().unwrap().pose);
        let result = run(h, &self.weapons);
        std::mem::swap(h.pose.as_mut().unwrap(), &mut poses[r.slot as usize].as_mut().unwrap().pose);
        result
    }
}

/// A seat's eye, the line of its reticle and the kinds of target its first weapon may lock on
/// (none without a weapon); nothing for a hull without a craft or pose.
pub(crate) fn seat_line_in(world_ctx: &mut crate::world::owner::World, r: Ref<Vehicle>, seat: usize) -> Option<(Vector3, Vector3, u32)> {
    let st = firing_state(&mut world_ctx.fleet.firing, &mut world_ctx.sim.strings);
    let craft = st.crafts.get(r.slot as usize)?.as_ref().filter(|c| c.id == r)?;
    let weapon = craft.seats.get(seat)?.first().and_then(|w| st.weapons.get(*w));
    let categories = weapon.map_or(0, |w| w.birth.category_mask);
    world_ctx.fleet.poses.get(r.slot as usize)?.as_ref()?;
    Some(geometry_in(world_ctx, r, |h, _| {
        let eye = h.seat_eye(seat);
        let mut aim = h.reticle_ray(seat, &eye); aim.normalize();
        (eye, aim, categories)
    }))
}

/// Mounted lock acquisition shares the cooked bot masks after cold loading.
/// Updating policy must not respawn mounted rows or replace spread streams.
pub(crate) fn refresh_weapon_masks_in(world_ctx: &mut crate::world::owner::World, table:&crate::ai::combat::weapons_ai::WeaponAiTable) {
    let Some(firing)=world_ctx.fleet.firing.as_mut() else {return};
    for slot in 0..firing.weapons.slots() {
        let Some((_,weapon))=firing.weapons.at_mut(slot) else {continue};
        let Some(class)=weapon.class.as_ref() else {continue};
        let ai=table.weapon_ai(&class.levels[0].obj);
        weapon.birth.relation_mask=ai.relation_mask;weapon.birth.category_mask=ai.category_mask;
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use bfe_family::GameFamily;

    #[test]
    fn a_2004_craft_launches_an_ordinary_missile() {
        assert!(!flying_missiles(GameFamily::Swbf1, true));
        assert!(flying_missiles(GameFamily::Swbf2, true));
        assert!(!flying_missiles(GameFamily::Swbf2, false));
    }

    #[test]
    fn a_weapon_that_is_no_launcher_homes_at_once() {
        let mut weapon = Weapon { lock_target_id: -1., ..Default::default() };
        weapon.aim_lock(Some(LockTarget { id: 4., generation: 2., alive: true }));
        assert!(weapon.lock_complete && weapon.lock_target_id == 4. && weapon.lock_generation == 2.);
        weapon.aim_lock(Some(LockTarget { id: 4., generation: 2., alive: false }));
        assert!(!weapon.lock_complete && weapon.lock_target_id == -1.);
    }

    /// A harpoon into an AT-AT's body beside its legs: a person's glances off, a bot's finds a leg.
    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn a_persons_harpoon_holds_only_a_leg() {
        use crate::world::admit::{admit, string_text, Options};
        let root = std::env::var("BFE_CONTENT_DIR").unwrap();
        let files = bfe_content::files::DirFiles::new(root, GameFamily::Swbf1);
        let mut world = crate::world::owner::World::new();
        admit(&mut world, &files, &Options { map: "hot1".into(), side: "all".into(), seed: 1, ..Default::default() }).unwrap();
        let list = world.sim.store.vehicles.vehicles.clone();
        let find = |world: &crate::world::owner::World, name: &str| list.iter().copied().find(|&r| {
            let v = world.sim.store.vehicle.get(r).unwrap();
            v.alive && string_text(world, v.name) == name
        }).unwrap();
        let (speeder, walker) = (find(&world, "all_fly_snowspeeder"), find(&world, "imp_walk_atat"));
        let top = world.fleet.firing.as_ref().unwrap().crafts[walker.slot as usize].as_ref().unwrap().leg_top;
        let v = world.sim.store.vehicle.get(walker).unwrap();
        let frame = Matrix4 { elements: v.matrix };
        let at = |x: f64, y: f64| { let mut p = Vector3::new(x, y, v.center[2]); p.apply_matrix4(&frame); p };
        let height = (top + v.bounds_max[1]) / 2.;
        let (from, to) = (at(v.bounds_max[0] + 30., height), at(0., height));
        let mut direction = to; direction.sub(&from).normalize();
        let wr = world.fleet.firing.as_ref().unwrap().crafts[speeder.slot as usize].as_ref().unwrap().seats[1][0];
        let gunner = world.sim.store.units.list.iter().find_map(|m| match m { crate::gen::Member::Unit(u) => Some(*u), _ => None }).unwrap();
        world.sim.store.vehicle.get_mut(speeder).unwrap().seat_leases[1].unit = crate::store::Nullable::Value(gunner);
        for (human, held) in [(true, false), (false, true)] {
            world.sim.store.unit.get_mut(gunner).unwrap().human = human;
            assert_eq!(launch_tow_in(&mut world, speeder, 1, 0, wr, &from, &direction), held, "human {human}");
        }
    }

    /// Each stock 2004 craft missile, from a craft flown nose down at an enemy hull: how long
    /// its own weapon takes to lock, and the speed and life of the missile it launches.
    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn stock_2004_craft_missiles_lock_and_fly_as_authored() {
        use crate::world::admit::{admit, string_text, Options};
        let root = std::env::var("BFE_CONTENT_DIR").unwrap();
        let files = bfe_content::files::DirFiles::new(root, GameFamily::Swbf1);
        for (map, side, name, seat, slot, lock, speed, life) in [
            ("geo1", "rep", "rep_fly_gunship", 0, 1, 0., 120., 5.),
            ("bes1", "imp", "imp_fly_tiebomber", 0, 1, 1., 130., 6.),
            ("bes1", "all", "all_fly_xwing", 0, 1, 1., 130., 6.),
            ("kas1", "cis", "cis_fly_maf", 0, 1, 1.5, 110., 6.),
            ("kas1", "rep", "rep_fly_jedifighter", 0, 1, 1., 130., 6.),
        ] {
            let mut world = crate::world::owner::World::new();
            admit(&mut world, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() }).unwrap();
            let list = world.sim.store.vehicles.vehicles.clone();
            let &craft = list.iter().find(|&&r| {
                let v = world.sim.store.vehicle.get(r).unwrap();
                v.alive && string_text(&world, v.name) == name
            }).unwrap_or_else(|| panic!("{map} {name}: not on a pad"));
            let weapon = world.fleet.firing.as_ref().unwrap().crafts[craft.slot as usize].as_ref().unwrap().seats[seat][slot];
            // Every vehicle here counts as crewed by its pad's side.
            for &hull in &list {
                let v = world.sim.store.vehicle.get_mut(hull).unwrap();
                v.team = v.pad_team;
                crate::vehicles::module::f2::mark_changed_in(&mut world.fleet, hull);
            }
            let mut locked = None;
            for &enemy in &list {
                let v = world.sim.store.vehicle.get(enemy).unwrap();
                if !v.alive || enemy == craft || v.team == world.sim.store.vehicle.get(craft).unwrap().team { continue; }
                let mut center = vec(&v.center);
                center.apply_matrix4(&Matrix4 { elements: v.matrix });
                let turn = std::f64::consts::FRAC_PI_4;
                let v = world.sim.store.vehicle.get_mut(craft).unwrap();
                v.flight_state = Some(FlightState::Flying);
                v.position = [center.x, center.y + 80., center.z];
                v.quaternion = [v8math::sin(turn), 0., 0., v8math::cos(turn)];
                let mut matrix = Matrix4::default();
                matrix.compose(&vec(&v.position), &three::Quaternion::new(v.quaternion[0], 0., 0., v.quaternion[3]), &Vector3::new(1., 1., 1.));
                v.matrix = matrix.elements;
                // The crosshair is on the middle of the hull.
                world.fleet.poses[craft.slot as usize].as_mut().unwrap().pose.seats[seat].target = Some(center);
                for tick in 1..=240 {
                    fire_seat_in(&mut world, craft, seat, slot, 1. / 60., 0., None);
                    if world.fleet.firing.as_ref().unwrap().weapons.get(weapon).unwrap().state.lock_complete { locked = Some(tick); break; }
                }
                if locked.is_some() { break; }
            }
            let ticks = locked.unwrap_or_else(|| panic!("{name} locked nothing"));
            assert!((ticks as f64 / 60. - lock).abs() < 0.05, "{name} locked in {ticks} ticks");
            let state = world.fleet.firing.as_ref().unwrap().weapons.get(weapon).unwrap().state.clone();
            emit_in(&mut world, craft, seat, slot, weapon, 0., 0., 0., state.lock_target_id, state.lock_generation, 0., None);
            let round = *world.sim.store.ordnance.rounds.last().unwrap();
            let round = world.sim.store.round.get(round).unwrap();
            let flown = vec(&round.velocity).length();
            println!("{map} {name}: locked in {ticks} ticks, {flown} m/s for {} s at {:?}", round.life, round.target_id);
            assert!((flown - speed).abs() < 1e-6 && (round.life - life).abs() < 1e-6);
            assert_eq!(round.target_id, Some(state.lock_target_id));
        }
    }
}
