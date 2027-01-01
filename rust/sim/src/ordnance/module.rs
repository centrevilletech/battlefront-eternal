//! The rounds on the module: the exports JavaScript drives them through once
//! a battle's world hands them over, and the world
//! their Rust reaches the battle through there: the imports of
//! rust/sim/schema/ordnance.json, which src/ordnance-sim.js serves with the
//! same OrdnanceWorld the JavaScript rounds call.

use super::defs::{Defs, ExplosionDef, Field, OrdnanceDef, Swbf2OrdnanceTuning, SCALE_FIELDS};
use super::world::*;
use super::Cx;
use crate::abi::Sim;
use crate::gen::*;
use crate::store::calls::Calls;
use crate::store::{same_f64, word_u32, DefId, KindCode, Nullable, Ref, RefSet, StrId, Strings, Vec3};

// A walkway may have a soldier-only surface over a coarser projectile mesh.
const TURRET_MASK: u8 = bfe_content::collision::mask::SOLDIER | bfe_content::collision::mask::ORDNANCE;

pub(crate) const SWBF2_ORDNANCE_TUNING_EXPORT: &str = "ord_swbf2_tuning";

#[derive(Clone, Copy)]
enum GrenadeCarrier {
    Vehicle { hull: Ref<Vehicle>, generation: f64 },
    Body { kernel: u32 },
}

/// A resting grenade held on a vehicle, moving prop, door or destructible building.
/// A replacement life of the same vehicle slot never inherits an earlier grenade.
#[derive(Clone, Copy)]
struct AttachedGrenade {
    grenade: Ref<Grenade>,
    carrier: GrenadeCarrier,
    point: Vec3,
    rotation: [f64; 4],
    last_matrix: [f64; 16],
    moved: bool,
    ride: bool,
}

/// Ordnance and Items retain independent water bits beside their definition
/// bank. A Cx borrows definitions only for its invocation; no sibling field
/// address becomes an identity or a retained link between owners.
pub(crate) struct OrdnanceOwnerState {
    defs: Option<Defs>,
    water: [bool; 2],
    round_ages: Vec<f64>,
    attached: Vec<AttachedGrenade>,
    /// The live 2005 auto turrets' aim and salvo state, beside their items.
    pub(crate) turrets: Vec<crate::items::TurretState>,
    /// Sequence counter and bounded ring of refused 2005 auto turret throws
    /// `(sequence, unit_slot, unit_generation)` for HUD notices.
    deploy_refused_seq: u32,
    deploy_refused: Vec<(u32, u32, u32)>,
}
impl OrdnanceOwnerState {
    pub(crate) const fn new() -> Self {
        Self {
            defs: None,
            water: [false; 2],
            round_ages: Vec::new(),
            attached: Vec::new(),
            turrets: Vec::new(),
            deploy_refused_seq: 0,
            deploy_refused: Vec::new(),
        }
    }

    pub(crate) fn is_grenade_attached(&self, grenade: Ref<Grenade>) -> bool {
        self.attached.iter().any(|a| a.grenade == grenade)
    }
}

#[cfg(test)]
impl OrdnanceOwnerState {
    /// Tests' rounds: each its base and its TurnRate.
    pub(crate) fn with_rounds(rounds: &[(&str, f64)]) -> Self {
        let ordnance = rounds.iter().map(|&(base, turn)| super::defs::OrdnanceDef::read(|field| match field {
            "base" => Field::Str(base.into()),
            "TurnRate" => Field::Num(turn),
            _ => Field::Undefined,
        })).collect();
        let defs = Defs { ordnance, explosion: vec![], item: vec![], pools: vec![], swbf2_tuning: vec![], turrets: vec![] };
        Self { defs: Some(defs), ..Self::new() }
    }
}

/// Whether `def` is a 2005 portable auto turret item definition.
pub(crate) fn is_turret_item_in(owner: &OrdnanceOwnerState, def: DefId) -> bool {
    owner.defs.as_ref().is_some_and(|d| d.turret(def).is_some())
}

/// Record a refused 2005 auto turret throw for `(unit_slot, unit_generation)`
/// so both local and online HUDs can show a notice to the thrower.
pub(crate) fn record_deploy_refused_in(owner: &mut OrdnanceOwnerState, unit_slot: u32, unit_generation: u32) {
    owner.deploy_refused_seq = owner.deploy_refused_seq.wrapping_add(1);
    if owner.deploy_refused_seq == 0 {
        owner.deploy_refused_seq = 1;
    }
    if owner.deploy_refused.len() >= 64 {
        owner.deploy_refused.remove(0);
    }
    owner.deploy_refused.push((owner.deploy_refused_seq, unit_slot, unit_generation));
}

/// Collect refused 2005 turret throws newer than `*cursor`, advancing `*cursor`.
pub(crate) fn collect_deploy_refused_in(
    owner: &OrdnanceOwnerState,
    cursor: &mut u32,
    out: &mut Vec<(u32, u32)>,
) {
    out.clear();
    if owner.deploy_refused_seq < *cursor {
        *cursor = 0;
    }
    for &(seq, slot, generation) in &owner.deploy_refused {
        if seq > *cursor {
            *cursor = seq;
            out.push((slot, generation));
        }
    }
}

/// Whether the rounds' and the items' battle has water (ordnance.water,
/// items.water): without, a water crossing is null and nobody is asked.

fn water(owner: &OrdnanceOwnerState, which: usize) -> bool {
    owner.water[which]
}

pub(crate) fn ord_water_in(w: &mut crate::world::owner::World, which: u32, present: u32) {
    w.ordnance.water[(which & 1) as usize] = present != 0;
}

/// How many ordnance definitions the battle registered.
pub(crate) fn ordnance_count_in(owner: &OrdnanceOwnerState) -> usize {
    owner.defs.as_ref().map_or(0, |defs| defs.ordnance.len())
}

/// An ordnance definition's damage and velocity, for an observation of what a weapon fired.
pub(crate) fn ordnance_damage_velocity_in(owner: &OrdnanceOwnerState, id: DefId) -> Option<(f64, f64)> {
    let def = owner.defs.as_ref()?.ordnance.get(id.0 as usize)?;
    Some((def.damage.or(0.0), def.velocity.or(0.0)))
}

/// Whether a round of this class is a missile that turns toward its target.
pub(crate) fn steers_in(owner: &OrdnanceOwnerState, id: DefId) -> bool {
    owner.defs.as_ref().and_then(|d| d.ordnance.get(id.0 as usize))
        .is_some_and(|d| d.base.is("missile") && d.turn_rate.or_nullish(1.0) > 0.0)
}

/// Admitted explosion definitions `(damage, radius_inner, radius_outer)` in id order.
pub(crate) fn explosion_defs_in(owner: &OrdnanceOwnerState) -> Vec<(f64, f64, f64)> {
    let Some(defs) = &owner.defs else {
        return Vec::new();
    };
    defs.explosion
        .iter()
        .map(|e| {
            (
                e.damage.or(0.0),
                e.damage_radius_inner.or(0.0),
                e.damage_radius_outer.or(0.0),
            )
        })
        .collect()
}

/// The explosions the ordnance and item definitions name (ordnance.js
/// `writeFields` registered each with its definition): for each, whether
/// the definition is an item's, its index, the field and the explosion's
/// index. A read for the wire's registry ids, which name the object.
pub(crate) fn explosion_fields_in(owner: &OrdnanceOwnerState, mut each: impl FnMut(bool, u32, &'static str, u32)) {
    let Some(defs) = &owner.defs else { return };
    for (index, def) in defs.ordnance.iter().enumerate() {
        for (field, value) in [("ExplosionImpact", &def.explosion_impact), ("ExplosionExpire", &def.explosion_expire)] {
            if let Field::Explosion(explosion) = value {
                each(false, index as u32, field, explosion.0);
            }
        }
    }
    for (index, def) in defs.item.iter().enumerate() {
        for (field, value) in [
            ("ExplosionDeath", &def.explosion_death),
            ("ExplosionTrigger", &def.explosion_trigger),
            ("ExplosionExpire", &def.explosion_expire),
        ] {
            if let Field::Explosion(explosion) = value {
                each(true, index as u32, field, explosion.0);
            }
        }
    }
}

pub(crate) fn defs_in(owner: &mut OrdnanceOwnerState) -> &mut Defs {
    owner.defs.get_or_insert_with(Defs::default)
}

/// A definition's field from its two words (`fieldWords`):
/// 0 undefined, 1 null, 2 false, 3 true, 4 a number, 5 a string (its
/// index), 6 an explosion (its index), 7 any other object.
pub(crate) fn field(tag: f64, value: f64, strings: &Strings) -> Field {
    match word_u32(tag) {
        0 => Field::Undefined,
        1 => Field::Null,
        2 => Field::Bool(false),
        3 => Field::Bool(true),
        4 => Field::Num(value),
        5 => Field::Str(String::from_utf16_lossy(strings.units(StrId(word_u32(value))))),
        6 => Field::Explosion(DefId(word_u32(value))),
        _ => Field::Object,
    }
}

/// The other way, for an explosion's definition handed back (BlastArgs).
pub(crate) fn field_words(f: &Field, strings: &mut Strings) -> (u32, f64) {
    match f {
        Field::Undefined => (0, 0.0),
        Field::Null => (1, 0.0),
        Field::Bool(false) => (2, 0.0),
        Field::Bool(true) => (3, 0.0),
        Field::Num(x) => (4, *x),
        Field::Str(s) => (5, strings.intern_str(s).0 as f64),
        Field::Explosion(id) => (6, id.0 as f64),
        Field::Object => (7, 0.0),
    }
}

/// The fields of the call block's record: (tag, value) word pairs.
pub(crate) fn call_fields<const N: usize>(calls: &Calls, strings: &Strings) -> [Field; N] {
    let (row, _) = calls.args();
    std::array::from_fn(|i| field(row[2 * i], row[2 * i + 1], strings))
}

pub(crate) fn ord_def_in(w: &mut crate::world::owner::World, id: u32) {
    if w.ordnance.attached.capacity() < 64 {
        w.ordnance.attached.reserve(64 - w.ordnance.attached.len());
    }
    let s = &mut w.sim;
    let fields: [Field; 19] = call_fields(&s.calls, &s.strings);
    let def = OrdnanceDef::read(|name| fields[OrdnanceDef::FIELDS.iter().position(|f| *f == name).expect("an ordnance field")].clone());
    OrdnanceOwnerState::install_ordnance(defs_in(&mut w.ordnance), id, def);
}

pub(crate) fn ord_swbf2_tuning_in(w: &mut crate::world::owner::World, id: u32, args: &[f64]) {
    let opt = |i: usize| args.get(i).copied().filter(|v| v.is_finite());
    let num = |i: usize| opt(i).unwrap_or(0.0);
    let tuning = Swbf2OrdnanceTuning {
        damage_final: opt(1).filter(|&v| v >= 0.0),
        damage_transition_delay: jsrt::js_max(num(2), 0.0),
        damage_transition_period: jsrt::js_max(num(3), 0.0),
        range: opt(4).filter(|&v| v > 0.0),
        pass_through: num(5) != 0.0,
        min_speed: opt(6).filter(|&v| v > 0.0),
        acceleration: jsrt::js_max(num(7), 0.0),
    };
    let defs = defs_in(&mut w.ordnance);
    let i = id as usize;
    if defs.swbf2_tuning.len() <= i {
        defs.swbf2_tuning.resize(i + 1, Swbf2OrdnanceTuning::default());
    }
    defs.swbf2_tuning[i] = tuning;
}

pub(crate) fn ord_explosion_in(w: &mut crate::world::owner::World, id: u32) {
    let s = &mut w.sim;
    let fields: [Field; 8] = call_fields(&s.calls, &s.strings);
    let def = ExplosionDef::read(|name| match name {
        "Damage" => fields[0].clone(),
        "DamageRadiusInner" => fields[1].clone(),
        "DamageRadiusOuter" => fields[2].clone(),
        _ => fields[3 + SCALE_FIELDS.iter().position(|f| *f == name).expect("an explosion field")].clone(),
    });
    OrdnanceOwnerState::install_explosion(defs_in(&mut w.ordnance), id, def);
}

/// The words of a command's record in the call block: 0 FireArgs, 1
/// FlightMissileArgs (writes them with the generated
/// put functions).
pub fn ord_args_words(which: u32) -> u32 {
    (match which {
        0 => FireArgs::WORDS,
        1 => FlightMissileArgs::WORDS,
        _ => 0,
    }) as u32
}

fn matrix_rotation(elements: &[f64; 16]) -> Option<[f64; 4]> {
    let m = three::Matrix4 { elements: *elements };
    if m.determinant() == 0.0 {
        return None;
    }
    let mut pos = three::Vector3::default();
    let mut q = three::Quaternion::default();
    let mut scale = three::Vector3::default();
    m.decompose(&mut pos, &mut q, &mut scale);
    let n = v8math::hypot_n(&[q.x, q.y, q.z, q.w]);
    if !n.is_finite() || n < 1e-8 {
        return None;
    }
    Some([q.x / n, q.y / n, q.z / n, q.w / n])
}

fn normalize_quat(q: [f64; 4]) -> [f64; 4] {
    let n = v8math::hypot_n(&q);
    if n.is_finite() && n > 1e-8 {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn record_attachment(list: &mut Vec<AttachedGrenade>, entry: AttachedGrenade) {
    if let Some(existing) = list.iter_mut().find(|a| a.grenade == entry.grenade) {
        *existing = entry;
    } else {
        list.push(entry);
    }
}

fn attach_grenade_in(world: &mut crate::world::owner::World, grenade: Ref<Grenade>, body: Ref<Body>, ride: bool) {
    let Some((g_pos, g_quat)) = world.sim.store.grenade.get(grenade).map(|g| (g.position, g.quaternion)) else { return };
    if ride && crate::space::is_craft_body_in(world, body) {
        crate::space::attach_grenade(world, grenade, body);
        return;
    }
    if crate::units::f3::active_in(&world.units) {
        if let Some(hull) = crate::units::f3_hulls::hull_of_in(world, body) {
            let Some((generation, matrix)) = world.sim.store.vehicle.get(hull).filter(|v| v.alive).map(|v| (v.target_generation, v.matrix)) else {
                return;
            };
            let Some([qx, qy, qz, qw]) = matrix_rotation(&matrix) else { return };
            let mut inverse = three::Matrix4 { elements: matrix };
            inverse.invert();
            let point = crate::collision::apply_matrix4(&inverse.elements, g_pos);
            let rotation = normalize_quat(super::math::multiply([-qx, -qy, -qz, qw], g_quat));
            record_attachment(&mut world.ordnance.attached, AttachedGrenade {
                grenade,
                carrier: GrenadeCarrier::Vehicle { hull, generation },
                point,
                rotation,
                last_matrix: matrix,
                moved: false,
                ride,
            });
            return;
        }
    }
    let Some(kernel) = world.fleet.collision.as_ref().and_then(|c| c.kernel_of(body)) else { return };
    let Some((moving, prop, matrix, inverse)) = world.collision.state.bodies.get(kernel as usize)
        .map(|b| (b.moving, b.prop, b.matrix, b.inverse))
    else {
        return;
    };
    if !ride && !moving {
        return;
    }
    let Some([qx, qy, qz, qw]) = matrix_rotation(&matrix) else { return };
    let point = crate::collision::apply_matrix4(&inverse, g_pos);
    let rotation = normalize_quat(super::math::multiply([-qx, -qy, -qz, qw], g_quat));
    record_attachment(&mut world.ordnance.attached, AttachedGrenade {
        grenade,
        carrier: GrenadeCarrier::Body { kernel },
        point,
        rotation,
        last_matrix: matrix,
        moved: false,
        ride: ride || prop,
    });
}

fn carry_grenades_in(w: &mut crate::world::owner::World, dt: f64) {
    if w.ordnance.attached.is_empty() {
        return;
    }
    let mut attached = std::mem::take(&mut w.ordnance.attached);
    attached.retain_mut(|a| {
        let Some(g_pos) = w.sim.store.grenade.get(a.grenade)
            .filter(|g| g.gone != Some(true) && g.resting)
            .map(|g| g.position)
        else {
            return false;
        };
        let matrix = match a.carrier {
            GrenadeCarrier::Vehicle { hull, generation } => w.sim.store.vehicle.get(hull)
                .filter(|v| v.alive && v.target_generation == generation)
                .map(|v| v.matrix),
            GrenadeCarrier::Body { kernel } => crate::battle::ground_anims::body_active(w, kernel)
                .then(|| w.collision.state.bodies.get(kernel as usize).map(|b| b.matrix))
                .flatten(),
        };
        let Some(g) = w.sim.store.grenade.get_mut(a.grenade) else { return false };
        let Some(matrix) = matrix else {
            g.resting = false;
            g.slow = 0.0;
            return false;
        };
        // Stationary carriers keep the grenade bit-identical (no matrix round-trip drift).
        if matrix == a.last_matrix {
            if a.moved {
                a.moved = false;
                g.previous = g.position;
                g.velocity = [0.0, 0.0, 0.0];
            }
            return true;
        }
        a.last_matrix = matrix;
        let new_pos = crate::collision::apply_matrix4(&matrix, a.point);
        if !a.ride {
            if super::math::length_sq(super::math::sub(new_pos, g_pos)) > 0.05 * 0.05 {
                g.resting = false;
                g.slow = 0.0;
                g.velocity = [0.0, 0.0, 0.0];
                return false;
            }
            return true;
        }
        let Some(rot) = matrix_rotation(&matrix) else {
            g.resting = false;
            g.slow = 0.0;
            return false;
        };
        a.moved = true;
        g.previous = g.position;
        g.position = new_pos;
        g.quaternion = normalize_quat(super::math::multiply(rot, a.rotation));
        if dt > 0.0 {
            g.velocity = super::math::divide(super::math::sub(g.position, g.previous), dt);
        }
        true
    });
    w.ordnance.attached = attached;
}

pub(crate) fn ord_update_in(w: &mut crate::world::owner::World, dt: f64) -> u32 {
    if let Some(space) = w.space.as_mut() {
        space.carry_grenades(&mut w.sim.store, dt);
    }
    carry_grenades_in(w, dt);
    let boundary = crate::units::f3::external_in(w);
    let result = crate::units::f3::with_services_in(w, |w,recon| {
        let mut world = JsWorld::with_services(w, recon);
        let mut cx = Cx::new(&mut world);
        cx.update(dt);
        let s = cx.s();
        let o = &s.ordnance;
        let result = u32::from(!o.beams.is_empty() || !s.beam.retired.is_empty())
            | u32::from(!o.bolts.is_empty() || !s.bolt.retired.is_empty()) << 1
            | u32::from(!o.grenades.is_empty() || !s.grenade.retired.is_empty()) << 2
            | u32::from(!o.rounds.is_empty() || !s.round.retired.is_empty()) << 3;
        world.finish();
        result
    });
    if let Some(space) = w.space.as_mut() {
        space.release_grenades(&w.sim.store);
    }
    let store = &w.sim.store;
    w.ordnance.attached.retain(|a| store.grenade.get(a.grenade).is_some_and(|g| g.gone != Some(true) && g.resting));
    boundary.finish(w,true);
    result
}

pub(crate) fn ord_fire_in(w: &mut crate::world::owner::World) -> Option<&[f64]> {
    let boundary = crate::units::f3::external_in(w);
    let a = {
        let (row, heap) = w.sim.calls.args();
        FireArgs::take(row, heap)
    };
    let shot = crate::units::f3::with_services_in(w, |w,recon| {
        let mut world = JsWorld::with_services(w, recon);
        let mut cx = Cx::new(&mut world);
        let shot = cx.fire_round(a.def, a.origin, a.direction, a.owner, a.visual, a.ignore_body, a.emitter, a.channel, a.target_id, a.target_generation);
        world.finish();
        shot
    });
    answer(&mut w.sim,shot);
    boundary.finish(w,true);
    Some(&w.sim.calls.block.words)
}

pub(crate) fn ord_flight_missile_in(w: &mut crate::world::owner::World) -> Option<&[f64]> {
    let a = {
        let (row, heap) = w.sim.calls.args();
        FlightMissileArgs::take(row, heap)
    };
    let boundary = crate::units::f3::external_in(w);
    let flying = crate::units::f3::with_services_in(w, |w,recon| {
        let mut world = JsWorld::with_services(w, recon);
        let mut cx = Cx::new(&mut world);
        let flying = cx.flight_missile(a.round, a.flight_class, a.life, a.speed);
        world.finish();
        flying
    });
    answer(&mut w.sim, if flying { Some(Shot::Round(a.round)) } else { None });
    boundary.finish(w,true);
    Some(&w.sim.calls.block.words)
}

/// A command's answer: the round's kind and row, into the call block.
// Ordnance.fire returns only projectile kinds that have an ordinary mirror.
// Beam and grenade admission can succeed without returning that handle.
// Publish the row before its answer references are decoded by the caller.
// A missing shot is distinct from a just-retired projectile's terminal sample.
fn answer(s: &mut Sim, shot: Option<Shot>) -> Option<&[f64]> {
    let Sim { store, calls, .. } = s;
    match shot {
        None => calls.result(1, |row, _| row[0] = 0.0),
        Some(shot) => {
            let (kind, stride) = shot_layout(shot);
            calls.result(1 + stride, |row, heap| {
                row[0] = kind as f64;
                put_row(store, shot, &mut row[1..], heap);
            });
        }
    }
    Some(&calls.block.words[..])
}

fn shot_layout(shot: Shot) -> (KindCode, usize) {
    match shot {
        Shot::Bolt(_) => (KIND_BOLT, Bolt::EXPORT_STRIDE),
        Shot::Beam(_) => (KIND_BEAM, Beam::EXPORT_STRIDE),
        Shot::Grenade(_) => (KIND_GRENADE, Grenade::EXPORT_STRIDE),
        Shot::Round(_) => (KIND_ROUND, Round::EXPORT_STRIDE),
    }
}

/// A round's row as the store exports it (slot, generation, its mirrored
/// fields), live or retired since the last export (a bolt whose catch-up
/// ended it).
fn put_row(store: &Store, shot: Shot, row: &mut [f64], heap: &mut Vec<f64>) {
    macro_rules! row {
        ($slab:ident, $r:expr) => {{
            let r = $r;
            let v = store.$slab.get(r).or_else(|| store.$slab.retired.iter().rev().find(|(x, _)| *x == r).map(|(_, v)| v)).expect("a round the ordnance holds");
            row[0] = r.slot as f64;
            row[1] = r.gen as f64;
            v.put_export(row, heap);
        }};
    }
    match shot {
        Shot::Bolt(r) => row!(bolt, r),
        Shot::Beam(r) => row!(beam, r),
        Shot::Grenade(r) => row!(grenade, r),
        Shot::Round(r) => row!(round, r),
    }
}


/// The battle as the module's imports give it.
pub struct JsWorld<'w, 'a> {
        pub(crate) w: &'w mut crate::world::owner::World,
        observed_projectile: Option<GuardProjectile>,
        /// The round whose body hit is being applied.
        observed_round: Option<Ref<Round>>,
        /// The items' targets as last read (None: read them again before the
        /// next use), and their sides toward each team asked about.
        targets: Option<Vec<TargetState>>,
        relations: Vec<(f64, Vec<f64>)>,
        near: Vec<Ref<Unit>>,
        near_frame: Option<usize>,
        pierce: Vec<UnitHit>,
        pierce_borrowed: bool,
        recon: Option<crate::units::f3::WorldServices<'a>>,
    }

impl<'w, 'a> JsWorld<'w, 'a> {
    /// One root borrow supplies every canonical row used by this adapter.
    pub(crate) fn with_services(
        w: &'w mut crate::world::owner::World,
        recon: Option<crate::units::f3::WorldServices<'a>>,
    ) -> Self {
        w.ordnance.defs.get_or_insert_with(Defs::default);
        Self {
            w,
            observed_projectile: None,
            observed_round: None,
            targets: None,
            relations: Vec::new(),
            near: Vec::new(),
            near_frame: None,
            pierce: Vec::new(),
            pierce_borrowed: false,
            recon,
        }
    }

    fn publish_launch(&mut self, bolt: Ref<Bolt>, tick: Nullable<f64>) {
        if crate::units::f3::active_in(&self.w.units) {
            let mut notice = self.notice(F3OrdnanceEvent::Launch,Shot::Bolt(bolt));
            notice.tick = tick;
            if super::trace::enabled() && self.w.sim.store.unit.reference(notice.owner_id as u32)
                .and_then(|r|self.w.sim.store.unit.get(r)).is_some_and(|u|u.network_human==Some(true)) {
                let rewind=match tick {Nullable::Value(v)=>Some(v),_=>None};
                super::trace::begin(&notice,notice.direction,rewind);
            }
            notice.emit(&mut self.w.sim.events);
            return;
        }
        crate::abi::no_native_host("launch");
    }

    fn publish_projectile(&mut self, shot: Shot) {
        if crate::units::f3::active_in(&self.w.units) {
            let notice=self.notice(F3OrdnanceEvent::Projectile,shot);
            if super::trace::enabled() && self.w.sim.store.unit.reference(notice.owner_id as u32)
                .and_then(|r|self.w.sim.store.unit.get(r)).is_some_and(|u|u.network_human==Some(true)) {
                let direction=match shot {
                    Shot::Round(r)=>super::math::normalize(self.store().round.get(r).unwrap().velocity),
                    Shot::Grenade(r)=>super::math::normalize(self.store().grenade.get(r).unwrap().velocity),
                    _=>notice.direction,
                };
                let rewind=match shot {Shot::Beam(r)=>self.store().beam.get(r).unwrap().history_tick,_=>None};
                super::trace::begin(&notice,direction,rewind);
            }
            notice.emit(&mut self.w.sim.events);
            return;
        }
        crate::abi::no_native_host("projectile");
    }

    fn strike_unit(&mut self, unit: Ref<Unit>, def: DefArg, point: Point, owner: OrdnanceOwner, part: Nullable<HitPart>, direction: Vec3) {
        if crate::units::f3::active_in(&self.w.units) {
            crate::combat::live::hit_unit_in(self.w, unit,def,point.value(),owner,part,direction,self.recon.as_mut().map(crate::units::f3::WorldServices::reborrow));
            return;
        }
        let beam_def = matches!(def, DefArg::Beam(_));
        let (def, mut beam, damage) = self.def_arg(def);
        let at = match point {
            Point::Fresh(_) => 0,
            Point::BeamEnd(r, _) => {
                beam = Some(r);
                1
            }
            Point::UnitHit(_) => 2,
            Point::Start(_) => 3,
        };
        import_hit_unit(&UnitStrikeArgs { unit, def, beam, beam_def, damage, at, point: point.value(), owner, part, direction });
    }

    // OrdnanceWorld's lifecycle calls are observations. Keep their sampled
    // values in the shared ring without syncing or changing a live mirror.
    // Captures use the projectile's stable key plus this value snapshot.
    // Ordnance observers retain the shot's state at its original callback slot.
    // A later death or retirement must not change that already-issued sample.
    // Store the identity beside the sampled pose instead of reconstructing it later.
    // The outer coordinator binds births before delivering these pure observers.
    fn notice(&mut self, event: F3OrdnanceEvent, shot: Shot) -> F3OrdnanceNotice {
        let mut notice = F3OrdnanceNotice { event, ..Default::default() };
        match shot {
            Shot::Bolt(r) => {
                let b = self.store().bolt.get(r).expect("observed bolt");
                notice.key = F3OrdnanceKey { kind:F3ProjectileKind::Bolt, slot:r.slot, generation:r.gen };
                notice.def = b.def; notice.owner = b.owner; notice.position = b.position;
                notice.direction = b.direction; notice.speed = b.speed; notice.life = b.life; notice.merge = b.merge;
                notice.offset = b.offset.unwrap_or([0.0;3]); notice.has_offset = b.offset.is_some();
                notice.owner_id = b.network_fire_unit; notice.owner_generation = b.network_fire_generation;
                notice.fire_id = b.network_fire_id; notice.channel = b.network_fire_channel;
            }
            Shot::Beam(r) => {
                let b = self.store().beam.get(r).expect("observed beam");
                notice.key = F3OrdnanceKey { kind:F3ProjectileKind::Beam, slot:r.slot, generation:r.gen };
                notice.def = b.def; notice.owner = b.owner; notice.position = b.position;
                notice.direction = b.direction; notice.life = b.life; notice.channel = b.network_fire_channel;
            }
            Shot::Grenade(r) => {
                let g = self.store().grenade.get(r).expect("observed grenade");
                notice.key = F3OrdnanceKey { kind:F3ProjectileKind::Grenade, slot:r.slot, generation:r.gen };
                notice.def = g.def; notice.owner = g.owner; notice.position = g.position;
                notice.life = g.fuse.unwrap_or(0.0); notice.channel = g.network_fire_channel;
            }
            Shot::Round(r) => {
                let round = self.store().round.get(r).expect("observed round");
                notice.key = F3OrdnanceKey { kind:F3ProjectileKind::Round, slot:r.slot, generation:r.gen };
                notice.def = round.def; notice.owner = round.owner; notice.position = round.position;
                notice.life = round.life; notice.channel = round.network_fire_channel;
            }
        }
        // Bolts carry their captured fire metadata on the row. Other kinds'
        // launch observers read the owner's edge at this exact call point.
        if !matches!(shot,Shot::Bolt(_)) {
            let shooter = crate::units::f3_sensors::shooter_in(self.w, notice.owner,notice.channel);
            notice.owner_id = shooter.unit; notice.owner_generation = shooter.generation; notice.fire_id = shooter.fire_id;
        }
        notice.team = crate::combat::live::owner_facts_in(&self.w.sim, &mut self.w.units, notice.owner).0;
        notice.has_source = matches!(notice.owner,OrdnanceOwner::Unit(_) | OrdnanceOwner::OwnerSnapshot(_));
        notice.source = F3LifeRef { id:notice.owner_id, generation:notice.owner_generation };
        notice
    }

    /// The items' target `index` as it is now (the batch read once, and
    /// again after an explosion).
    fn target(&mut self, index: usize) -> &TargetState {
        let targets = self.targets.get_or_insert_with(|| import_item_targets(&NoArgs {}).targets);
        &targets[index]
    }

    /// Target `index`'s side toward `team` (relation(team)).
    fn relation(&mut self, index: usize, team: f64) -> f64 {
        let at = match self.relations.iter().position(|(t, _)| same_f64(*t, team)) {
            Some(at) => at,
            None => {
                self.relations.push((team, import_item_relations(&TeamArgs { team }).relations));
                self.relations.len() - 1
            }
        };
        self.relations[at].1[index]
    }

    fn string(&self, id: StrId) -> String {
        // SAFETY: the module's note.
        String::from_utf16_lossy(&self.w.sim.strings.units(id))
    }

    fn store(&self) -> &Store {
        &self.w.sim.store
    }

    /// A damage call's definition: the class, or the beam's copy of it
    /// (its class and this step's Damage).
    fn def_arg(&self, def: DefArg) -> (DefId, Option<Ref<Beam>>, Option<f64>) {
        match def {
            DefArg::Ordnance(id) => (id, None, None),
            DefArg::Beam(r) => {
                let b = self.store().beam.get(r).expect("a beam the ordnance holds");
                (b.def, Some(r), b.damage)
            }
            DefArg::Scaled(id, damage) => (id, None, Some(damage)),
        }
    }

}

impl JsWorld<'_, '_> {
    pub(crate) fn finish(mut self) {
        if let Some(frame) = self.near_frame.take() {
            crate::units::f3::put_ordnance_query_in(&mut self.w.units,frame,std::mem::take(&mut self.near));
        }
        if self.pierce_borrowed {
            self.pierce_borrowed = false;
            crate::units::f3::put_pierce_hits_in(&mut self.w.units, std::mem::take(&mut self.pierce));
        }
    }
}

fn hit_of(a: CastAnswer) -> Option<Hit> {
    a.found.then_some(Hit { distance: a.distance, point: a.point, normal: a.normal, terrain: a.terrain, body: a.body })
}

fn point_of(a: PointAnswer) -> Option<Vec3> {
    a.found.then_some(a.point)
}

impl World for JsWorld<'_, '_> {
    fn admit_fire(&mut self) -> bool {
        crate::units::f3::admit_ordnance_fire_in(&mut self.w.units)
    }
    fn infantry_projectiles(&self) -> bool { self.w.units.infantry.is_some() }
    fn battle_family(&self) -> bfe_family::GameFamily { self.w.movement.family() }
    fn guard_active(&self) -> bool { self.w.units.infantry.as_ref().is_some_and(|i| i.guarding()) }
    fn redirect_projectile(&mut self, shot: GuardProjectile, hit: UnitHit) -> bool {
        crate::units::infantry::contact::redirect(self, shot, hit)
    }
    fn observe_projectile(&mut self, shot: Option<GuardProjectile>) {
        self.observed_projectile = shot;
        if shot.is_none() {
            let _ = crate::units::f3_hulls::take_critical_hit(self.w);
        }
    }
    fn observe_round(&mut self, round: Option<Ref<Round>>) {
        self.observed_round = round;
        if round.is_none() {
            let _ = crate::units::f3_hulls::take_critical_hit(self.w);
        }
    }
    fn swbf2_round_age(&self, r: Ref<Round>) -> f64 {
        self.w.ordnance.round_ages.get(r.slot as usize).copied().unwrap_or(0.0)
    }
    fn set_swbf2_round_age(&mut self, r: Ref<Round>, age: f64) {
        let slot = r.slot as usize;
        if self.w.ordnance.round_ages.len() <= slot {
            self.w.ordnance.round_ages.resize(slot + 1, 0.0);
        }
        self.w.ordnance.round_ages[slot] = age;
    }
    fn store(&self) -> &Store { &self.w.sim.store }
    fn store_mut(&mut self) -> &mut Store { &mut self.w.sim.store }
    fn strings_mut(&mut self) -> &mut Strings { &mut self.w.sim.strings }
    fn definitions(&self) -> &Defs { self.w.ordnance.defs.as_ref().expect("prepared ordnance definitions") }

    fn cast(&mut self, origin: Vec3, direction: Vec3, far: f64, out: Out, ignore_body: Nullable<Ref<Body>>, static_only: Option<bool>) -> Option<Hit> {
        if crate::units::f3::active_in(&self.w.units) {
            let ignore = match ignore_body { Nullable::Value(r) => Some(r), _ => None };
            return crate::units::native::ordnance_cast_in(self.w, crate::units::f3::collision_world_in(&self.w.units), origin, direction, far, ignore, static_only.unwrap_or(false), false);
        }
        hit_of(import_cast(&CastArgs { origin, direction, far, behind: out == Out::Behind, ignore_body, static_only }))
    }

    fn cast_moving(&mut self, origin: Vec3, direction: Vec3, far: f64, out: Out, ignore_body: Nullable<Ref<Body>>) -> Option<Hit> {
        if crate::units::f3::active_in(&self.w.units) {
            let ignore = match ignore_body { Nullable::Value(r) => Some(r), _ => None };
            return crate::units::native::ordnance_cast_in(self.w, crate::units::f3::collision_world_in(&self.w.units), origin, direction, far, ignore, false, true);
        }
        hit_of(import_cast_moving(&CastArgs { origin, direction, far, behind: out == Out::Behind, ignore_body, static_only: None }))
    }

    // OrdnanceWorld.castUnits chooses canonical live or historical geometry.
    // A historical target never rewinds the shooter's current muzzle position.
    // Exposed riders are admitted only for projectile queries that request them.
    // Strict equal-distance ties retain the mixed registry's first member.
    fn raycast_units(&mut self, origin: Vec3, direction: Vec3, far: f64, owner: OrdnanceOwner, history_tick: Option<f64>, ignore_body: Option<Ref<Body>>, mount: Option<Ref<Vehicle>>, bubbles: bool) -> Option<UnitHit> {
        if crate::units::f3::active_in(&self.w.units) {
            return crate::units::f3_sensors::ordnance_raycast_in(self.w, origin,direction,far,owner,history_tick,ignore_body,mount,bubbles);
        }
        let a = import_raycast_units(&UnitCastArgs { origin, direction, far, owner, history_tick, ignore_body, mount });
        if !a.found {
            return None;
        }
        Some(UnitHit { unit: a.unit.expect("the unit a raycast met"), distance: a.distance, point: a.point, normal: a.normal, part: a.part })
    }

    fn raycast_units_piercing(&mut self, origin: Vec3, direction: Vec3, far: f64, owner: OrdnanceOwner, history_tick: Option<f64>, ignore_body: Option<Ref<Body>>) -> Vec<UnitHit> {
        if crate::units::f3::active_in(&self.w.units) {
            if !self.pierce_borrowed {
                self.pierce = crate::units::f3::take_pierce_hits_in(&mut self.w.units);
                self.pierce_borrowed = true;
            }
            let mut hits = std::mem::take(&mut self.pierce);
            crate::units::f3_sensors::ordnance_raycast_piercing_in(self.w, origin, direction, far, owner, history_tick, ignore_body, &mut hits);
            return hits;
        }
        self.raycast_units(origin, direction, far, owner, history_tick, ignore_body, None, false)
            .into_iter()
            .collect()
    }

    fn recycle_piercing_query(&mut self, mut hits: Vec<UnitHit>) {
        if self.pierce_borrowed {
            hits.clear();
            self.pierce = hits;
        }
    }

    fn rider_mount(&mut self, body: Nullable<Ref<Body>>) -> Option<RiderMount> {
        // No body met, no hull to strike through (riderMount's `body?.owner`).
        if !matches!(body, Nullable::Value(_)) {
            return None;
        }
        if crate::units::f3::active_in(&self.w.units) {
            let Nullable::Value(body)=body else {return None};
            return crate::units::f3_hulls::rider_mount_in(self.w, body);
        }
        let a = import_rider_mount(&BodyArgs { body });
        if !a.found {
            return None;
        }
        Some(RiderMount { vehicle: a.vehicle.expect("the mount's hull"), bound_radius: a.bound_radius, body: a.body })
    }

    // OrdnanceWorld.fatRay gathers ordered candidates into retained storage.
    // Already-struck units and the launching owner are excluded before testing.
    // The result buffer is returned through recycle_fat_query after consumption.
    // No per-projectile temporary vector is allocated in the owning unit world.
    fn fat_query(&mut self, center: Vec3, radius: f64, owner: OrdnanceOwner, struck: &RefSet<Unit>, ignore_body: Option<Ref<Body>>) -> Option<Vec<Ref<Unit>>> {
        if crate::units::f3::active_in(&self.w.units) {
            // A pure explosion needs no query frame. Borrow a buffer only
            // when a fat ray actually starts a sweep, and retain it thereafter.
            if self.near_frame.is_none() {
                // An exhausted chain has no further unit hits. Returning an
                // empty owned list neither allocates nor enters a host import.
                let Some((frame,buffer)) = crate::units::f3::take_ordnance_query_in(&mut self.w.units) else { return Some(Vec::new()); };
                self.near_frame = Some(frame); self.near = buffer;
            }
            let mut near = std::mem::take(&mut self.near);
            crate::units::f3_sensors::fat_query_in(self.w, center,radius,owner,struck,ignore_body,&mut near);
            return Some(near);
        }
        let a = import_fat_query(&NearArgs { center, radius, owner, struck: struck.clone(), ignore_body });
        a.found.then_some(a.units)
    }

    fn recycle_fat_query(&mut self, mut query: Vec<Ref<Unit>>) {
        if self.near_frame.is_some() { query.clear(); self.near = query; }
    }

    fn unit_sphere(&mut self, unit: Ref<Unit>) -> Option<(Vec3, f64)> {
        if crate::units::f3::active_in(&self.w.units) { return Some(crate::units::f3_sensors::unit_sphere_in(self.w, unit)); }
        let a = import_unit_sphere(&UnitArgs { unit });
        a.found.then_some((a.center, a.radius))
    }

    fn is_droid(&mut self, unit: Ref<Unit>) -> bool {
        if crate::units::f3::active_in(&self.w.units) {
            return crate::units::f3::health_scale_in(&mut self.w.units, unit.slot) == crate::combat::impacts::HealthScale::Droid;
        }
        import_is_droid(&UnitArgs { unit }).value
    }

    fn gone(&mut self, x: BeamSource) -> bool {
        if let Some(gone) = crate::vehicles::module::f2::firing::emitter_gone_in(self.w, x) { return gone; }
        if let Some(r) = crate::vehicles::module::f2::live_seats::emitter_lease(x) { return crate::vehicles::module::f2::live_seats::beam_gone_in(self.w, r); }
        // `x?.alive === false`: never for nobody or the player's own.
        if matches!(x, BeamSource::Null | BeamSource::Player) {
            return false;
        }
        if crate::units::f3::active_in(&self.w.units) {
            return match x {
                BeamSource::Unit(r) => self.store().unit.get(r).is_none_or(|unit| !unit.alive),
                BeamSource::Vehicle(r) => self.store().vehicle.get(r).is_none_or(|hull| !hull.alive),
                BeamSource::OwnerSnapshot(r) => !crate::combat::owners::alive(self.store(),r),
                BeamSource::Emitter(_) => panic!("native mounted emitter service required"),
                _ => false,
            };
        }
        import_gone(&GoneArgs { subject: x }).value
    }

    // OrdnanceWorld.beamLocalOrigin freezes the emitter-local start point.
    // A released seat emitter keeps the generation of its original occupancy.
    // The next holder in that seat must not retarget an already launched beam.
    // World-space reconstruction follows the current canonical source frame.
    fn beam_local_origin(&mut self, source: BeamSource, origin: Vec3) -> Option<Vec3> {
        if let Some(local) = crate::vehicles::module::f2::firing::emitter_local_in(self.w, source, origin) { return Some(local); }
        if let Some(r) = crate::vehicles::module::f2::live_seats::emitter_lease(source) { return crate::vehicles::module::f2::live_seats::beam_local_in(self.w, r, origin); }
        if crate::units::f3::active_in(&self.w.units) {
            // Ordinary Unit and captured-life owners expose no matrix. Beams
            // keep their supplied start, just as beamLocalOrigin returns null.
            let matrix = match source {
                BeamSource::Vehicle(r) => self.store().vehicle.get(r).expect("beam hull").matrix,
                BeamSource::Emitter(_) => panic!("native mounted emitter service required"),
                _ => return None,
            };
            let mut inverse = three::Matrix4::default(); inverse.elements = matrix; inverse.invert();
            let mut point = three::Vector3::new(origin[0],origin[1],origin[2]); point.apply_matrix4(&inverse);
            return Some([point.x,point.y,point.z]);
        }
        point_of(import_beam_local_origin(&SourceArgs { source, origin }))
    }

    // OrdnanceWorld.beamPose observes its source at the beam's flight point.
    // A unit uses native aim; a mounted source uses its generation-qualified lease.
    // Direction and position are updated together before testing this beam segment.
    // Presentation interpolation is never an input to authoritative collision.
    fn beam_pose(&mut self, source: BeamSource, local_origin: Vec3, position: &mut Vec3, direction: &mut Vec3) {
        if crate::vehicles::module::f2::firing::emitter_pose_in(self.w, source, local_origin, position, direction) { return; }
        if let Some(r) = crate::vehicles::module::f2::live_seats::emitter_lease(source) { crate::vehicles::module::f2::live_seats::beam_pose_in(self.w, r, local_origin, position, direction); return; }
        if crate::units::f3::active_in(&self.w.units) {
            let BeamSource::Vehicle(r) = source else { panic!("native mounted beam pose required") };
            let hull = self.store().vehicle.get(r).expect("beam hull");
            let mut matrix = three::Matrix4::default(); matrix.elements = hull.matrix;
            let mut point = three::Vector3::new(local_origin[0],local_origin[1],local_origin[2]); point.apply_matrix4(&matrix);
            *position = [point.x,point.y,point.z];
            let seat = &hull.seats[hull.seat_index as usize];
            *direction = [v8math::sin(seat.aim_yaw)*v8math::cos(seat.pitch),v8math::sin(seat.pitch),v8math::cos(seat.aim_yaw)*v8math::cos(seat.pitch)];
            return;
        }
        let a = import_beam_pose(&BeamPoseArgs { source, local_origin, position: *position, direction: *direction });
        *position = a.position;
        *direction = a.direction;
    }

    // HitHistory.shotTick applies the shooter's input-pipeline rewind budget.
    // A current-life check rejects captures belonging to an earlier pooled spawn.
    // The current world tick bounds future requests independently of ring capacity.
    // A missing eligible press keeps an ordinary live-world shot.
    fn shot_tick(&mut self, owner: OrdnanceOwner, channel: f64) -> Nullable<f64> {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_sensors::shot_tick_in(self.w, owner,channel); }
        import_shot_tick(&ShotArgs { owner, channel }).value
    }

    fn history_tick(&mut self) -> f64 {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3::history_in(&mut self.w.units).tick; }
        import_history_tick(&NoArgs {}).value
    }

    fn shooter(&mut self, owner: OrdnanceOwner, channel: f64) -> Shooter {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_sensors::shooter_in(self.w, owner,channel); }
        let a = import_shooter(&ShotArgs { owner, channel });
        Shooter { fire_id: a.fire_id, unit: a.unit, generation: a.generation }
    }

    fn missile_target(&mut self, target_id: f64, target_generation: f64, position: Vec3, heading: Vec3) -> Option<Vec3> {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_sensors::missile_target_in(self.w, target_id,target_generation, position, heading); }
        point_of(import_missile_target(&TargetArgs { target_id, target_generation }))
    }

    fn navigate_missile(&mut self, position: Vec3, velocity: &mut Vec3, flight_class: Option<StrId>, target_id: f64, target_generation: f64, dt: f64) -> f64 {
        if crate::units::f3::active_in(&self.w.units) {
            return crate::units::f3_sensors::navigate_missile_in(self.w, position,velocity,flight_class,target_id,target_generation,dt);
        }
        let a = import_navigate_missile(&SeekArgs { position, velocity: *velocity, flight_class, target_id, target_generation, dt });
        *velocity = a.velocity;
        a.target_id
    }

    fn water_crossing(&mut self, from: Vec3, to: Vec3) -> Option<Vec3> {
        if !water(&self.w.ordnance, 0) {
            return None;
        }
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_sensors::water_crossing_in(self.w, from,to); }
        point_of(import_water_crossing(&SegmentArgs { from, to }))
    }

    fn waver(&mut self) -> f64 {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3::random_gameplay_in(&mut self.w.units); }
        import_waver(&NoArgs {}).value
    }

    fn spin(&mut self) -> f64 {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3::random_spin_in(&mut self.w.units); }
        import_spin(&NoArgs {}).value
    }

    // OrdnanceWorld.explosion completes native fan-out synchronously.
    // Unit deaths can recurse into this service before their parent's next victim.
    // The generated explosion notice follows units and precedes the other owners.
    // No callback enters a JavaScript damage phase from this native span.
    fn explosion(&mut self, def: &Field, position: Vec3, owner: OrdnanceOwner) {
        if crate::units::f3::active_in(&self.w.units) {
            let Field::Explosion(def) = def else { panic!("prepared native explosion") };
            if super::trace::enabled() {
                let player=crate::units::f3_sensors::shooter_in(self.w,owner,0.).unit;
                if self.w.sim.store.unit.reference(player as u32).and_then(|r|self.w.sim.store.unit.get(r))
                    .is_some_and(|u|u.network_human==Some(true)) {
                    let packet=crate::units::f3::blast_packet_in(self.w,*def);
                    eprintln!("[combat-blast] {}",serde_json::json!({"player":player,"position":position,
                        "damage":packet.hit.damage,"inner":packet.inner,"outer":packet.outer}));
                }
            }
            let shot = self.observed_round.map(GuardProjectile::Bullet).or(self.observed_projectile);
            let firing = shot.and_then(|shot| crate::units::infantry::contact::firing(self.w, shot));
            let critical_hull = crate::units::f3_hulls::take_critical_hit(self.w);
            crate::units::f3_hulls::set_firing(
                self.w,
                firing.map(|(weapon, credit)| crate::units::f3_hulls::HullFiring { weapon, credit, critical_hull }),
            );
            crate::combat::live::blast_in(self.w, *def,position,owner,self.recon.as_mut().map(crate::units::f3::WorldServices::reborrow));
            crate::units::f3_hulls::set_firing(self.w, None);
            return;
        }
        // SAFETY: the module's note.
        let (def_tag, def) = field_words(def, &mut self.w.sim.strings);
        import_explosion(&BlastArgs { def_tag, def, position, owner });
    }

    fn hit(&mut self, body: Ref<Body>, def: DefArg, owner: OrdnanceOwner, direction: Vec3, point: Vec3) {
        if crate::units::f3::active_in(&self.w.units) {
            let packet = crate::units::f3_props::hit_policy_in(self.w, def);
            // A 2005 hull this round destroys credits the weapon that launched it.
            let shot = self.observed_round.map(GuardProjectile::Bullet).or(self.observed_projectile);
            let firing = shot.and_then(|shot| crate::units::infantry::contact::firing(self.w, shot));
            crate::units::f3_hulls::set_firing(
                self.w,
                firing.map(|(weapon, credit)| crate::units::f3_hulls::HullFiring { weapon, credit, critical_hull: None }),
            );
            crate::combat::live::hit_body_packet_in(self.w, body, packet, owner,
                Some(three::Vector3::new(direction[0], direction[1], direction[2])), Some(three::Vector3::new(point[0], point[1], point[2])),
                self.recon.as_mut().expect("native world services").reborrow());
            crate::units::f3_hulls::set_firing(self.w, None);
            return;
        }
        let (def, beam, damage) = self.def_arg(def);
        import_hit(&StrikeArgs { body, def, beam, damage, owner, direction });
    }

    // Game.onHitUnit receives the exact terminal point and incoming direction.
    // Native health-scale policy distinguishes body damage from shield damage.
    // Head effects precede friendly-fire rejection, retaining the original ordering.
    // Death and any resulting explosion finish before this projectile resumes.
    fn hit_unit(&mut self, unit: Ref<Unit>, def: DefArg, point: Point, owner: OrdnanceOwner, part: Nullable<HitPart>, direction: Vec3) {
        if self.w.units.infantry.is_none() {
            self.strike_unit(unit, def, point, owner, part, direction);
            return;
        }
        let critical = matches!(part, Nullable::Value(HitPart::Head));
        let observed = self.observed_projectile.and_then(|shot| crate::units::infantry::contact::Impact::projectile(
            self.w, unit, owner, shot, point.value(), direction, critical))
            .or_else(|| crate::units::infantry::contact::Impact::shot(self.w, unit, owner, def, point.value(), direction, critical));
        let previous = observed.and_then(|impact| impact.enter(self.w));
        self.strike_unit(unit, def, point, owner, part, direction);
        if let Some(impact) = observed { impact.finish(self.w, previous); }
    }

    fn projectile(&mut self, shot: Shot, _kind: ShotKind) {
        if self.w.units.infantry.is_some() {
            // Every round keeps its launching weapon: a bullet's for the soldier it hits, a
            // rocket's for the hull it destroys.
            if let Shot::Round(r) = shot {
                if self.w.sim.store.round.get(r).is_some() {
                    crate::units::infantry::contact::launch(self.w, GuardProjectile::Bullet(r));
                }
            }
        }
        self.publish_projectile(shot);
    }

    fn launch(&mut self, bolt: Ref<Bolt>, tick: Nullable<f64>) {
        if self.w.units.infantry.is_some() { crate::units::infantry::contact::launch(self.w, GuardProjectile::Bolt(bolt)); }
        self.publish_launch(bolt, tick);
    }

    // OrdnanceWorld.impact observes the projectile before its identity retires.
    // Retain terminal point, normal and sampled life for network capture observers.
    // A later mirror refresh must not substitute a new slot occupant's state.
    // Pure impact effects drain after the owning native entry has completed.
    fn impact(&mut self, shot: Shot, info: &ImpactInfo) {
        if crate::units::f3::active_in(&self.w.units) {
            let mut notice = self.notice(F3OrdnanceEvent::Impact,shot);
            match info {
                ImpactInfo::Plain { point, normal, surface } => {
                    notice.point = *point; notice.normal = *normal; notice.surface = *surface;
                }
                ImpactInfo::Struck { impact, surface } => {
                    // Impact holds only fixed numbers and qualified handles.
                    notice.struck = impact.clone(); notice.has_struck = true;
                    notice.point = impact.point; notice.normal = impact.normal; notice.surface = *surface;
                }
            }
            if super::trace::enabled() {super::trace::end(&notice,if notice.has_struck {Some(&notice.struck)}else{None});}
            notice.emit(&mut self.w.sim.events);
            return;
        }
        crate::abi::no_native_host("impact");
    }

    // OrdnanceWorld.grenadeContact samples each accepted contact in source order.
    // Sound and spark observers must see the contact before a later bounce moves it.
    // The retained journal separates those observations from canonical flight state.
    // Gameplay collision and immediate explosion remain native operations.
    fn grenade_contact(&mut self, grenade: Ref<Grenade>) {
        let current=self.store().grenade.contains(grenade);
        if current {if let Some(ai)=self.recon.as_mut().and_then(|services|services.ai.as_mut()) {ai.grenade_contact(grenade);}}
        if crate::units::f3::active_in(&self.w.units) {
            self.notice(F3OrdnanceEvent::GrenadeContact,Shot::Grenade(grenade)).emit(&mut self.w.sim.events);
            return;
        }
        crate::abi::no_native_host("grenadeContact");
    }

    fn bounce(&mut self, def: DefId, position: Vec3, speed: f64) {
        if crate::units::f3::active_in(&self.w.units) {
            F3OrdnanceNotice { event:F3OrdnanceEvent::Bounce, def, position, speed, ..Default::default() }.emit(&mut self.w.sim.events);
            return;
        }
        import_bounce(&BounceArgs { def, position, speed });
    }

    // The things lying about (ItemsWorld).

    fn item_cast(&mut self, origin: Vec3, direction: Vec3, far: f64) -> Option<Hit> {
        if crate::units::f3::active_in(&self.w.units) {
            return crate::units::native::ordnance_cast_in(self.w, crate::units::f3::collision_world_in(&self.w.units),origin,direction,far,None,false,false);
        }
        hit_of(import_item_cast(&ItemCastArgs { origin, direction, far }))
    }

    fn turret_cast(&mut self, origin: Vec3, direction: Vec3, far: f64) -> Option<Hit> {
        let world = crate::units::f3::collision_world_in(&self.w.units);
        crate::units::native::cast_parts_masked_in(&mut self.w.collision, &mut self.w.movement, &self.w.fleet,
            world, origin, direction, far, None, false, false, TURRET_MASK)
    }

    fn turret_surface(&mut self, center: Vec3, radius: f64) -> Option<Vec3> {
        let world = crate::units::f3::collision_world_in(&self.w.units);
        crate::collision::spheres::closest_surface_masked(&mut self.w.collision.state, world, center, radius,
            self.w.movement.flags(), TURRET_MASK)
    }

    fn hull_of(&mut self, body: Ref<Body>) -> Option<Ref<Vehicle>> {
        if !crate::units::f3::active_in(&self.w.units) { return None; }
        crate::units::f3_hulls::hull_of_in(self.w, body)
    }

    fn attach_grenade(&mut self, grenade: Ref<Grenade>, body: Ref<Body>, ride: bool) {
        attach_grenade_in(self.w, grenade, body, ride);
    }

    fn attach_item(&mut self, item: Ref<Item>, body: Ref<Body>) {
        crate::space::attach_item(self.w, item, body);
    }

    fn vehicle_body(&mut self, body: Ref<Body>) -> bool {
        self.hull_of(body).is_some() || crate::space::is_craft_body_in(self.w, body)
    }

    fn building_state(&mut self, body: Ref<Body>) -> Option<crate::battle::props::State> {
        if !crate::units::f3::active_in(&self.w.units) { return None; }
        crate::units::f3_props::building_state_in(&mut self.w.units, body)
    }

    fn creature(&mut self, hull: Ref<Vehicle>) -> bool {
        crate::vehicles::module::f2::live_seats::animal_in(&mut self.w.fleet, hull)
    }

    fn blocked(&mut self, position: Vec3, target: Vec3) -> bool {
        if crate::units::f3::active_in(&self.w.units) {
            // A blast's line of sight to a mine: moving hulls do not shield
            // it, and the terrain counts as the 2004 game tests it.
            let world = crate::units::f3::collision_world_in(&self.w.units);
            return crate::units::native::blast_sight_blocked_in(self.w, world, position, target, None);
        }
        import_blocked(&BlockedArgs { position, target }).value
    }

    fn item_water_crossing(&mut self, from: Vec3, to: Vec3) -> Option<Vec3> {
        if !water(&self.w.ordnance, 1) {
            return None;
        }
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_sensors::water_crossing_in(self.w, from,to); }
        point_of(import_item_water_crossing(&SegmentArgs { from, to }))
    }

    fn item_model(&mut self, def: DefId) -> ItemModel {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3::items_in(&mut self.w.units).class(def).model; }
        let a = import_item_model(&ItemDefArgs { def });
        ItemModel { mesh: a.mesh, radius: a.radius, center: a.center }
    }
    // ItemsWorld.model geometry is prepared once for each immutable class.
    // The native item owner reads its radius and center without a model callback.
    // A missing visual mesh keeps the class's original physical fallback.
    // Ordinary item ticks never load or measure presentation geometry.
    fn prepared_item(&mut self, def: DefId) -> Option<PreparedItem> {
        crate::units::f3::active_in(&self.w.units).then(|| crate::units::f3::items_in(&mut self.w.units).class(def))
    }
    fn item_blast_damage(&mut self, explosion: DefId, item: DefId, distance: f64) -> Option<f64> {
        if !crate::units::f3::active_in(&self.w.units) { return None; }
        let packet = crate::units::f3::blast_packet_in(self.w, explosion);
        let scale = crate::units::f3::items_in(&mut self.w.units).class(item).scale;
        Some(packet.hit.damage * crate::ordnance::defs::falloff(distance,packet.inner,packet.outer) * packet.hit.scales[scale])
    }
    fn owned_item_frames(&self) -> bool { crate::units::f3::active_in(&self.w.units) }
    // ItemsWorld publishes mutation samples beside stable item handles.
    // A newly created item's identity is bound before later notices name it.
    // Pickup and retirement can both occur before the outer phase returns.
    // Their saved observations must not be reconstructed from final live state.
    fn item_changed(&mut self, item: Ref<Item>, made: bool) {
        if crate::units::f3::active_in(&self.w.units) { crate::units::f3_items::changed_in(&mut self.w.sim, item,made); }
    }
    fn item_retired(&mut self, item: Ref<Item>) {
        crate::units::f3_items::retired_in(&mut self.w.sim, item);
    }
    fn dispenser_active(&self, key: StrId) -> bool { crate::units::f3::items_read(&self.w.units).active(key) }
    fn retain_empty_dispenser(&self, key: StrId) -> bool { crate::units::f3::items_read(&self.w.units).current(key) }
    fn dispenser_changed(&mut self, key: StrId, removed: bool) {
        if crate::units::f3::active_in(&self.w.units) { crate::units::f3::items_in(&mut self.w.units).changed_in(&mut self.w.sim,key,removed); }
    }

    fn owner_key(&mut self, owner: ItemOwner) -> String {
        let key = import_owner_key(&OwnerArgs { owner }).key;
        self.string(key)
    }

    fn drop_roll(&mut self) -> f64 {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3::random_drop_in(&mut self.w.units); }
        import_drop_roll(&NoArgs {}).value
    }

    fn explode(&mut self, def: &Field, position: Vec3, owner: ItemOwner) {
        if crate::units::f3::active_in(&self.w.units) {
            let owner = match owner {
                ItemOwner::Null => OrdnanceOwner::Null,
                ItemOwner::Unit(r) => OrdnanceOwner::Unit(r),
                ItemOwner::Player => OrdnanceOwner::Player,
            };
            <Self as World>::explosion(self,def,position,owner);
            return;
        }
        // SAFETY: the module's note.
        let (def_tag, def) = field_words(def, &mut self.w.sim.strings);
        import_explode(&ItemBlastArgs { def_tag, def, position, owner });
        // An explosion moves what it reaches: the targets are read again.
        self.targets = None;
    }

    fn teams(&mut self, a: f64, b: f64) -> f64 {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3::relation_in(&self.w.units, a, b); }
        if a == b { return if a != 0.0 && !a.is_nan() { 1.0 } else { 0.0 }; }
        if a == 0.0 || b == 0.0 || a.is_nan() || b.is_nan() { 0.0 } else { -1.0 }
    }

    fn watch(&mut self, index: usize, team: f64) -> Watched {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_items::watch_in(self.w, index,team); }
        let relation = self.relation(index, team);
        let t = self.target(index);
        Watched { relation, center: t.center, radius: t.radius, velocity: t.velocity }
    }

    fn standing(&mut self, index: usize) -> Vec3 {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_items::standing_in(self.w, index); }
        self.target(index).position
    }

    fn taker_body(&mut self, index: usize) -> [f64; 3] {
        if crate::units::f3::active_in(&self.w.units) { return crate::units::f3_items::taker_body_in(self.w, index); }
        crate::units::separate::MAIN_STAND
    }

    fn give(&mut self, index: usize, def: DefId) -> bool {
        if crate::units::f3::active_in(&self.w.units) {
            return crate::units::f3_items::give_in(self.w, index,def,self.recon.as_mut().map(crate::units::f3::WorldServices::reborrow));
        }
        import_give(&GiveArgs { index: index as u32, def }).value
    }

    // ItemsWorld.pickup applies supply to canonical unit or hull state.
    // The target list contains qualified handles, not copied body snapshots.
    // Supply observers follow the health/ammunition mutation in source order.
    // A later unit publication cannot restore the target's earlier resources.
    fn pickup(&mut self, def: DefId, position: Vec3) {
        if crate::units::f3::active_in(&self.w.units) { PickupArgs {def,position}.emit(&mut self.w.sim.events); return; }
        import_pickup(&PickupArgs { def, position });
    }

    fn turrets(&mut self) -> Option<&mut Vec<crate::items::TurretState>> {
        crate::units::f3::active_in(&self.w.units).then_some(&mut self.w.ordnance.turrets)
    }

    // The thrower's attribution is captured once, as a recon droid's launch
    // is: a later life of his body neither steers nor owns these rounds.
    fn turret_owner(&mut self, owner: ItemOwner) -> OrdnanceOwner {
        match owner {
            ItemOwner::Unit(r) => {
                let Some(unit) = self.w.sim.store.unit.get(r) else { return OrdnanceOwner::Null };
                let key = F3UnitKey::of(r, unit);
                match crate::combat::owners::capture(&mut self.w.sim.store, &key) {
                    Ok(captured) => {
                        crate::combat::owners::created(&self.w.sim.store, captured).emit(&mut self.w.sim.events);
                        OrdnanceOwner::OwnerSnapshot(captured)
                    }
                    Err(_) => OrdnanceOwner::Null,
                }
            }
            ItemOwner::Player => OrdnanceOwner::Player,
            ItemOwner::Null => OrdnanceOwner::Null,
        }
    }

    fn turret_damage(&mut self, def: DefArg, owner: OrdnanceOwner, team: f64) -> f64 {
        if !crate::units::f3::active_in(&self.w.units) { return 0.0; }
        let store = &self.w.sim.store;
        let from = match owner {
            OrdnanceOwner::Unit(r) => store.unit.get(r).map(|u| u.team),
            OrdnanceOwner::OwnerSnapshot(r) => store.owner_snapshot.get(r).map(|o| o.team),
            OrdnanceOwner::Vehicle(r) => store.vehicle.get(r).and_then(|v| v.team),
            _ => None,
        };
        if from == Some(team) && team != 0.0 && !crate::units::f3::friendly_fire_in(&self.w.units) { return 0.0; }
        let packet = crate::units::f3_props::hit_policy_in(self.w, def);
        packet.damage * packet.scales[crate::combat::impacts::HealthScale::Building as usize]
    }

    fn watched_hull(&mut self, index: usize) -> Option<Ref<Vehicle>> {
        if !crate::units::f3::active_in(&self.w.units) { return None; }
        crate::units::f3::items_in(&mut self.w.units).targets[index].hull
    }
    fn item_publishable(&mut self, def: DefId) -> bool {
        if self.w.item_publishable(def.0) {
            true
        } else {
            self.w.record_fault(crate::world::owner::FaultKind::UnpublishableItem, "item definition absent from wire registry");
            false
        }
    }
}

impl OrdnanceOwnerState {
    fn install_ordnance(d: &mut Defs, id: u32, def: OrdnanceDef) {        let i = id as usize;
        if d.ordnance.len() <= i {
            d.ordnance.resize(i + 1, def.clone());
        }
        d.ordnance[i] = def;
    }
}

impl OrdnanceOwnerState {
    fn install_explosion(d: &mut Defs, id: u32, def: ExplosionDef) {        let i = id as usize;
        if d.explosion.len() <= i {
            d.explosion.resize(i + 1, def.clone());
        }
        d.explosion[i] = def;
    }
}

#[cfg(test)]
mod grenade_carrier_tests {
    use super::*;

    fn rigid_matrix(pos: [f64; 3], yaw: f64, tilt: f64) -> [f64; 16] {
        let mut q = three::Quaternion::default();
        q.set_from_euler(&three::Euler::new(-tilt, yaw, 0.0, three::EulerOrder::YXZ));
        let mut m = three::Matrix4::default();
        m.compose(&three::Vector3::new(pos[0], pos[1], pos[2]), &q, &three::Vector3::new(1.0, 1.0, 1.0));
        m.elements
    }

    #[test]
    fn sticky_grenade_rides_driving_and_turning_vehicle_and_detaches_on_death_or_respawn() {
        let dt = 1.0 / 60.0;
        for death in [true, false] {
            let mut w = crate::world::owner::World::new();
            let v_mat0 = rigid_matrix([10.0, 2.0, 5.0], 0.0, 0.0);
            let hull = w.sim.store.vehicle.insert(Vehicle {
                alive: true,
                target_generation: 1.0,
                matrix: v_mat0,
                ..Default::default()
            });
            let g_start = [11.5, 3.0, 5.0];
            let g_ref = w.sim.store.grenade.insert(Grenade {
                position: g_start,
                previous: g_start,
                velocity: [0.0; 3],
                quaternion: [0.0, 0.0, 0.0, 1.0],
                resting: true,
                fuse: Some(0.6),
                ..Default::default()
            });
            w.sim.store.ordnance.grenades.push(g_ref);
            let mut inv = three::Matrix4 { elements: v_mat0 };
            inv.invert();
            let local_pt = crate::collision::apply_matrix4(&inv.elements, g_start);
            record_attachment(&mut w.ordnance.attached, AttachedGrenade {
                grenade: g_ref,
                carrier: GrenadeCarrier::Vehicle { hull, generation: 1.0 },
                point: local_pt,
                rotation: [0.0, 0.0, 0.0, 1.0],
                last_matrix: v_mat0,
                moved: false,
                ride: true,
            });
            // Stationary tick must leave pose bit-identical (zero round-trip drift).
            carry_grenades_in(&mut w, dt);
            assert_eq!(w.sim.store.grenade.get(g_ref).unwrap().position, g_start);
            assert_eq!(w.sim.store.grenade.get(g_ref).unwrap().velocity, [0.0; 3]);

            // Drive forward and turn + pitch over 5 ticks.
            let mut last_expected = g_start;
            for step in 1..=5 {
                let s = f64::from(step);
                let mat = rigid_matrix([10.0 + 0.25 * s, 2.0 + 0.02 * s, 5.0 + 0.1 * s], 0.15 * s, 0.04 * s);
                w.sim.store.vehicle.get_mut(hull).unwrap().matrix = mat;
                carry_grenades_in(&mut w, dt);
                let g = w.sim.store.grenade.get(g_ref).unwrap();
                let expected = crate::collision::apply_matrix4(&mat, local_pt);
                let err = super::super::math::length_sq(super::super::math::sub(g.position, expected));
                assert!(err < 1e-18, "grenade must track hull pose exactly (err={err})");
                let expected_vel = super::super::math::divide(super::super::math::sub(expected, last_expected), dt);
                let vel_err = super::super::math::length_sq(super::super::math::sub(g.velocity, expected_vel));
                assert!(vel_err < 1e-12, "carried velocity must match hull motion");
                assert!(g.resting);
                last_expected = expected;
            }
            let carried_vel = w.sim.store.grenade.get(g_ref).unwrap().velocity;
            assert!(super::super::math::length_sq(carried_vel) > 1.0);

            // Destroy or respawn the vehicle: grenade must detach, retain carried velocity, and not teleport.
            {
                let v = w.sim.store.vehicle.get_mut(hull).unwrap();
                if death {
                    v.alive = false;
                } else {
                    v.target_generation = 2.0;
                    v.matrix = rigid_matrix([500.0, 2.0, 500.0], 0.0, 0.0);
                }
            }
            carry_grenades_in(&mut w, dt);
            let g = w.sim.store.grenade.get(g_ref).unwrap();
            assert!(!g.resting, "grenade must detach when vehicle is destroyed or respawned");
            assert_eq!(g.position, last_expected, "detached grenade must not teleport");
            assert_eq!(g.velocity, carried_vel, "detached grenade keeps last carried velocity");
            assert!(w.ordnance.attached.is_empty());
        }
    }

    #[test]
    fn non_sticky_grenade_resting_on_vehicle_falls_off_when_vehicle_moves() {
        let dt = 1.0 / 60.0;
        let mut w = crate::world::owner::World::new();
        let mat0 = rigid_matrix([0.0, 1.0, 0.0], 0.0, 0.0);
        let hull = w.sim.store.vehicle.insert(Vehicle {
            alive: true,
            target_generation: 1.0,
            matrix: mat0,
            ..Default::default()
        });
        let g_pos = [0.0, 2.5, 0.0];
        let g_ref = w.sim.store.grenade.insert(Grenade {
            position: g_pos,
            previous: g_pos,
            velocity: [0.0; 3],
            quaternion: [0.0, 0.0, 0.0, 1.0],
            resting: true,
            slow: 4.0,
            fuse: Some(1.0),
            ..Default::default()
        });
        let mut inv = three::Matrix4 { elements: mat0 };
        inv.invert();
        record_attachment(&mut w.ordnance.attached, AttachedGrenade {
            grenade: g_ref,
            carrier: GrenadeCarrier::Vehicle { hull, generation: 1.0 },
            point: crate::collision::apply_matrix4(&inv.elements, g_pos),
            rotation: [0.0, 0.0, 0.0, 1.0],
            last_matrix: mat0,
            moved: false,
            ride: false,
        });

        // Standing vehicle: grenade stays quietly at rest.
        carry_grenades_in(&mut w, dt);
        assert!(w.sim.store.grenade.get(g_ref).unwrap().resting);
        assert_eq!(w.ordnance.attached.len(), 1);

        // Vehicle drives away: non-sticky grenade drops off instead of hanging or riding.
        w.sim.store.vehicle.get_mut(hull).unwrap().matrix = rigid_matrix([0.2, 1.0, 0.0], 0.0, 0.0);
        carry_grenades_in(&mut w, dt);
        let g = w.sim.store.grenade.get(g_ref).unwrap();
        assert!(!g.resting);
        assert_eq!(g.position, g_pos);
        assert_eq!(g.velocity, [0.0; 3]);
        assert!(w.ordnance.attached.is_empty());
    }

    #[test]
    fn sticky_grenade_rides_moving_prop_and_detaches_when_body_disables() {
        let dt = 1.0 / 60.0;
        let mut w = crate::world::owner::World::new();
        let mat0 = rigid_matrix([0.0, 5.0, 0.0], 0.0, 0.0);
        let mut inv0 = three::Matrix4 { elements: mat0 };
        inv0.invert();
        w.collision.state.bodies.push(crate::collision::Body {
            tree: 0,
            moving: true,
            prop: true,
            prop_closed: false,
            offset: 0.0,
            bounds: [-2.0, -1.0, -2.0, 2.0, 1.0, 2.0],
            matrix: mat0,
            inverse: inv0.elements,
        });
        w.collision.state.worlds.push(crate::collision::World {
            tree: 0,
            terrain: None,
            grid: None,
            order: vec![0],
            prepared: Vec::new(),
            version: 0,
            statics: None,
            broad: Default::default(),
        });
        w.movement.flags_mut()[0] = 1;

        let g_start = [0.5, 6.01, 0.0];
        let g_ref = w.sim.store.grenade.insert(Grenade {
            position: g_start,
            previous: g_start,
            velocity: [0.0; 3],
            quaternion: [0.0, 0.0, 0.0, 1.0],
            resting: true,
            fuse: Some(1.0),
            ..Default::default()
        });
        record_attachment(&mut w.ordnance.attached, AttachedGrenade {
            grenade: g_ref,
            carrier: GrenadeCarrier::Body { kernel: 0 },
            point: crate::collision::apply_matrix4(&inv0.elements, g_start),
            rotation: [0.0, 0.0, 0.0, 1.0],
            last_matrix: mat0,
            moved: false,
            ride: true,
        });

        // Platform rises 0.5 m.
        let mat1 = rigid_matrix([0.0, 5.5, 0.0], 0.0, 0.0);
        w.collision.state.bodies[0].matrix = mat1;
        carry_grenades_in(&mut w, dt);
        let g = w.sim.store.grenade.get(g_ref).unwrap();
        assert!(g.resting);
        assert!((g.position[1] - 6.51).abs() < 1e-9);
        assert!((g.velocity[1] - 30.0).abs() < 1e-9);

        // Body disables (destroyed building / opened door): grenade detaches to fall.
        w.movement.flags_mut()[0] = 0;
        carry_grenades_in(&mut w, dt);
        let g = w.sim.store.grenade.get(g_ref).unwrap();
        assert!(!g.resting);
        assert!(w.ordnance.attached.is_empty());
    }
}

#[cfg(test)]
mod deploy_refused_tests {
    use super::{collect_deploy_refused_in, record_deploy_refused_in, OrdnanceOwnerState};

    #[test]
    fn refused_turret_throws_advance_independent_cursors_and_stay_bounded() {
        let mut state = OrdnanceOwnerState::new();
        record_deploy_refused_in(&mut state, 7, 2);
        record_deploy_refused_in(&mut state, 9, 1);
        let (mut host_cursor, mut local_cursor) = (0, 0);
        let mut out = Vec::new();
        collect_deploy_refused_in(&state, &mut host_cursor, &mut out);
        assert_eq!(out, [(7, 2), (9, 1)]);
        // A second reader (local HUD) sees the same entries independently.
        collect_deploy_refused_in(&state, &mut local_cursor, &mut out);
        assert_eq!(out, [(7, 2), (9, 1)]);
        // Nothing new returns empty.
        collect_deploy_refused_in(&state, &mut host_cursor, &mut out);
        assert!(out.is_empty());
        // Ring stays bounded to 64 entries.
        for i in 0..80 {
            record_deploy_refused_in(&mut state, i, 1);
        }
        assert_eq!(state.deploy_refused.len(), 64);
    }
}

