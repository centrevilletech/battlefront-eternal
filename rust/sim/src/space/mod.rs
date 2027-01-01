//! 2005 (`GameFamily::Swbf2`) space battlefield simulation.
//!
//! Lives strictly beside the released 2004 (`GameFamily::Swbf1`) flight,
//! vehicle, and prop paths. A 2004 `World` leaves `world.space` as `None` and
//! never executes any code in this module.
//!
//! Single-owner architecture: canonical `f3_props` / `f4` owns health, alive
//! state, team, collision looks (`[built, destroyed, unbuilt]`), and
//! `Event::ObjectKilled` for every destructible building, turret, powerup
//! station, command post, prop, and remote terminal. `SpaceBattlefield` stores
//! extra 2005-only state (per-object shields, visibility, lock-on eligibility,
//! AI damage floor, auto/remote turrets, remote chair rings, orbiting animation
//! links, death blasts) in `SpaceBuildingAttachment` keyed by canonical
//! `building_index`, and owns indestructible interior proximity doors
//! (`SpaceDoor`), starfighters, pads, hangar bounds, and space ordnance.

pub mod aim;
pub mod bounds;
mod digest;
mod mounts;
mod openings;
pub mod combat;
pub mod flight;
pub mod passages;
pub mod pilots;
pub mod targeting;
pub(crate) mod door_animation;
mod door_skin;
pub use door_skin::SpaceDoorSkin;
pub use objects::{SpaceDoor, SpaceDoorSnapshot};
pub mod objects;
pub mod local;
pub mod observations;
pub mod world_anim;
mod warning;

use bfe_wide::Wide;
use self::digest::Fnv;
use crate::battle::props;
use crate::battle::rules::events::{FlyerCommand, FlyerTarget, ObjectHandle, ObjectProperty, RuleError, RuleResult};
use crate::collision::spheres::Bounds;
use crate::collision::{CollisionOwner, Hit, Ray, MISS};
use crate::combat::impacts::team_damage;
use crate::gen::{Attacker, OrdnanceOwner, UnitBody};
use crate::units::infantry::contact::BladeMark;
use crate::units::{f3, f3_props};
use crate::world::admit::rows::Cx;
use crate::world::owner::World;
use bfe_content::content::Content;
use bfe_content::js::to_number;
use bfe_content::Value;
use bounds::{SpaceBounds, SpacePrecisionReport};
use combat::{
    apply_shield_and_hull_damage, plant_boarding_timebomb, steer_guided_rocket,
    steer_homing_velocity, try_fire_fighter_weapon, update_fighter_lock_on, LockCandidate,
    SpaceDamageCategory, SpaceDamageOutcome, SpaceDamagePacket, SpaceExplosionSpec, SpaceOrdnancePool,
    SpaceProjectile, SpaceRng, MAX_SPACE_PROJECTILES, PROVISIONAL_FALLBACK_FIGHTER_HIT_RADIUS,
    PROVISIONAL_GUIDED_TURN_RATE,
};
use flight::{
    attach_vehicle_pack_to_profile, parse_flight_profile, placed_prop_ci, step_vehicle_pads,
    HullMeets, SpaceFighter, SpaceFlightProfile, SpaceFlightState, EXIT_HULL_TOP_PAD, SpaceLockTargetKind, SpaceOrdnanceKind,
    SpacePilotId, SpacePilotInput, SpaceTrick, SpaceVehiclePad,
};
use objects::{
    aim_turret_toward, build_space_attachments_and_doors, has_turret_los, lead_target_direction, lead_target_point,
    lookup_by_name, step_turret_fire, BuildingCoreFacts, BuiltSpaceObjects,
    SpaceBuildingAttachment, SpaceBuildingSnapshot,
    SpaceSoldierTarget, SpaceTurretPilotType, NO_AUTO_RESPAWN_THRESHOLD,
    PROVISIONAL_TURRET_MUZZLE_PAD, UNREPAIRABLE_MAX_HEALTH_THRESHOLD,
};
use three::Matrix4;
use world_anim::{is_animated_name, AnimatedObject, SpaceWorldAnims};

/// Fixed simulation timestep for space battlefields (60 Hz).
pub const SPACE_FIXED_DT: f64 = 1.0 / 60.0;

/// Minimum preallocated on-foot target slots, also used by constructed battlefields.
const MIN_SOLDIER_TARGET_SLOTS: usize = 128;

/// How far off the surface a round struck its blast goes off (metres).
const BLAST_OFF_SURFACE: f64 = 0.2;

/// Added to a blast's reach before a soldier is passed over unmeasured (metres).
const BLAST_REACH_MARGIN: f64 = 3.0;

/// Pre-allocated per-tick space event capacity (overflow sets explicit
/// `events_overflowed` + `dropped_events`, never drops silently).
pub const MAX_SPACE_EVENTS: usize = 256;

/// Provisional vertical ray origin offset above a vehicle pad when sampling
/// hangar floor elevation (metres).
pub const PROVISIONAL_PAD_FLOOR_PROBE_UP: f64 = 2.0;

/// Provisional downward ray distance when sampling hangar floor elevation
/// below a vehicle pad (metres).
pub const PROVISIONAL_PAD_FLOOR_PROBE_DOWN: f64 = 40.0;

/// Provisional per-pad pre-allocated fighter slot cap (`SpawnCount` upper bound).
pub const PROVISIONAL_PAD_MAX_SPAWN_COUNT: u32 = bfe_content::vehicle_swbf2::MAX_SPACE_SPAWN_COUNT;

/// Admission ceiling across all vehicle pads, including optional layers.
pub const MAX_PREPARED_FIGHTERS: usize = 1024;
/// In Enhanced a pair of autonomous guns covers a flying fighter.
const ENHANCED_GUNS_PER_FIGHTER: u8 = 2;
pub const PROVISIONAL_PAD_RESPAWN_SECONDS: f64 = 8.0;
pub const PROVISIONAL_PAD_ENEMY_EXPIRY_SECONDS: f64 = 20.0;
pub const PROVISIONAL_PAD_FIELD_EXPIRY_SECONDS: f64 = 40.0;
pub const PROVISIONAL_PAD_DECAY_SECONDS: f64 = 10.0;

/// Queued radial splash detonation processed deterministically inside a tick.
#[derive(Clone, Copy, Debug)]
struct PendingBlast {
    position: [f64; 3],
    blast: SpaceExplosionSpec,
    attacker_unit: Option<SpaceOwner>,
    attacker_team: i32,
    attacker_is_ai: bool,
    emitter: Option<combat::EmittingBody>,
    weapon_index: u8,
    explosion: bool,
    /// A soldier's blast: it has already hurt everyone and everything but the craft.
    craft_only: bool,
}

/// What a soldier's shot did to a craft, until the battlefield's next step.
#[derive(Clone, Copy, Debug)]
struct PendingHit {
    fighter: usize,
    generation: u32,
    packet: SpaceDamagePacket,
    /// What a blade's strike shows, if it does damage.
    blade: Option<BladeMark>,
}

/// No fewer than the shots soldiers can have in flight at once.
const MAX_PENDING_HITS: usize = 1024;

/// Events emitted by the 2005 space battlefield during a tick (pre-allocated
/// buffer cleared at the start of each tick, zero per-tick allocations).
///
/// Passive `AddShield` recharge does NOT emit `ShieldChanged` (only active
/// damage or explicit shield property mutations do).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpaceEvent {
    FighterTakeoff {
        fighter: usize,
        generation: u32,
        pilot_unit: Option<SpaceOwner>,
    },
    FighterLanded {
        fighter: usize,
        generation: u32,
        pilot_unit: Option<SpaceOwner>,
        zone: usize,
    },
    FighterDestroyed {
        fighter: usize,
        generation: u32,
        team: i32,
        attacker_unit: Option<SpaceOwner>,
    },
    PilotEjected {
        fighter: usize,
        generation: u32,
        pilot_unit: SpaceOwner,
        killed_in_vacuum: bool,
    },
    WeaponFired {
        fighter: Option<usize>,
        building: Option<usize>,
        source_life: f64,
        weapon_index: u8,
        origin: [f64; 3],
        direction: [f64; 3],
        count: u32,
    },
    LockChanged {
        fighter: usize,
        generation: u32,
        weapon_index: u8,
        kind: SpaceLockTargetKind,
        target_index: usize,
        target_generation: u64,
        locked: bool,
    },
    DoorChanged {
        door: usize,
        open: bool,
        locked: bool,
    },
    BuildingDamaged {
        building: usize,
        life: f64,
        hull_loss: f64,
        shield_loss: f64,
        attacker_unit: Option<SpaceOwner>,
    },
    BuildingDestroyed {
        building: usize,
        life: f64,
        team: i32,
        attacker_unit: Option<SpaceOwner>,
    },
    BuildingRespawned {
        building: usize,
        life: f64,
        team: i32,
    },
    ShieldChanged {
        building: usize,
        life: f64,
        cur_shield: f64,
        max_shield: f64,
    },
}

/// Impacts the log keeps per tick; more in one tick are counted, not kept.
pub const SPACE_IMPACT_CAPACITY: usize = 1024;

/// What struck what during the latest tick: direct hits, splash, ship object
/// explosions and the hull contact or other flight loss that destroyed a
/// craft. Kept for tools (a kill feed, friendly fire, fatal contacts); it is
/// not part of the battle's state or its digest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpaceImpact {
    pub cause: SpaceImpactCause,
    /// The craft or ship object whose weapon fired, or whose explosion it was.
    pub emitter: Option<combat::EmittingBody>,
    /// The attacking side; for a flight loss, the craft's own team.
    pub team: i32,
    pub target: SpaceImpactTarget,
    pub hull_loss: f64,
    pub shield_loss: f64,
    pub destroyed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceImpactCause {
    /// A round's direct hit; `weapon` indexes the emitter's weapons.
    Round { weapon: u8 },
    /// Splash from a round's blast.
    Splash,
    /// A destroyed ship object's explosion.
    Explosion,
    /// The craft's hull struck collision body `body` (see `body_owner`).
    Contact { body: i32 },
    /// Another flight loss: the boundary timer or an empty craft decaying.
    Flight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceImpactTarget {
    Fighter { index: usize, generation: u32 },
    Building { index: usize },
    Soldier,
    /// A surface without health (a hull, a door, a shield plane): collision
    /// body `body`, negative when none.
    Surface { body: i32 },
}

/// How many craft and soldiers one cast of a beam goes through.
const MAX_PASSED: usize = 16;

/// What a round's cast meets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StruckThing {
    Fighter(usize),
    Building(usize),
    Soldier(SpaceSoldierTarget),
    Forcefield,
    /// A surface without health.
    Surface,
}

impl StruckThing {
    /// Whether a beam that passes through goes on behind it.
    fn lets_beams_through(self) -> bool {
        matches!(self, Self::Fighter(_) | Self::Soldier(_))
    }
}

#[derive(Clone, Copy, Debug)]
struct Struck {
    hit: Hit,
    body: Option<u32>,
    thing: StruckThing,
}

impl Struck {
    /// Where the blast of a round that flew along `way` goes off: just off the
    /// surface, on the side the round came from.
    fn off_surface(&self, way: [f64; 3]) -> [f64; 3] {
        let h = &self.hit;
        let off = if h.nx * way[0] + h.ny * way[1] + h.nz * way[2] > 0.0 { -BLAST_OFF_SURFACE } else { BLAST_OFF_SURFACE };
        [h.px + h.nx * off, h.py + h.ny * off, h.pz + h.nz * off]
    }
}

/// A hit of a ray along `dir` on something without a surface of its own.
fn plain_hit(distance: f64, [px, py, pz]: [f64; 3], dir: [f64; 3]) -> Hit {
    Hit { distance, px, py, pz, nx: -dir[0], ny: -dir[1], nz: -dir[2] }
}

/// What a collision body belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceBodyOwner {
    Fighter(usize),
    Building(usize),
    Other,
}

/// Authoritative 2005 space battlefield state owned by `World` when a 2005
/// void-terrain space map is admitted.
pub struct SpaceBattlefield {
    pub bounds: SpaceBounds,
    pub world_anims: SpaceWorldAnims,
    pub profiles: Vec<SpaceFlightProfile>,
    pub pads: Vec<SpaceVehiclePad>,
    pub fighters: Vec<SpaceFighter>,
    /// Space attachments aligned 1-to-1 with canonical `f3_props` buildings.
    pub buildings: Vec<SpaceBuildingAttachment>,
    /// Indestructible interior proximity doors (`base == "door"`, no health).
    pub doors: Vec<SpaceDoor>,
    pub ordnance: SpaceOrdnancePool,
    /// The players the seat driver connects to their craft seats and chairs
    /// (`local`), reserved at admission.
    humans: Vec<local::Connection>,
    /// A local battle's developer start (`World::start_local_space_developer`).
    developer: Option<Box<local::Developer>>,
    pub events: Vec<SpaceEvent>,
    /// True when the most recent tick produced more events than `events.capacity()`.
    pub events_overflowed: bool,
    /// Number of events dropped in the most recent tick due to buffer overflow.
    pub dropped_events: u32,
    pub collision_world: usize,
    pub tick: u32,
    pub elapsed_s: f64,
    rng: SpaceRng,
    building_name_index: Vec<(String, usize)>,
    building_slot_by_index: Vec<Option<usize>>,
    /// Only the mission's promoted props have a hidden display mode. Indexed
    /// like F3's buildings, empty on a map without such props.
    pub(crate) script_prop_hidden: Vec<Option<crate::store::StrId>>,
    door_name_index: Vec<(String, usize)>,
    pub passage_barriers: Vec<passages::PassageBarrier>,
    navigation_toggle: Option<passages::NavigationToggle>,
    planning_connections: Vec<passages::DoorConnection>,
    planning_toggle: Option<passages::NavigationToggle>,
    body_to_building: Vec<i32>,
    body_to_fighter: Vec<i32>,
    pub(crate) lock_candidates: Vec<LockCandidate>,
    pub(crate) repair_classes: Vec<crate::store::StrId>,
    soldier_cache: Vec<SpaceSoldierTarget>,
    /// A live on-foot target exceeded the reserved unit registry this tick.
    pub soldier_targets_truncated: bool,
    blast_queue: Vec<PendingBlast>,
    pending_hits: Vec<PendingHit>,
    attached: Vec<AttachedGrenade>,
    attached_items: Vec<AttachedItem>,
    /// Bot pilots, reserved at admission.
    pub pilots: pilots::PilotBots,
    /// This tick's impacts (see `SpaceImpact`), and how many did not fit.
    pub impacts: Vec<SpaceImpact>,
    pub impacts_dropped: u32,
    /// The battle is not Classic ([`crate::world::admit::Options::drawn_hulls`]): rounds meet a
    /// parked craft where it is drawn, crosshairs look for what rounds meet, and nobody stays
    /// closed in a parked craft's hull.
    pub drawn_hulls: bool,
    /// Which collision tree set craft hulls currently expose.
    shown_hulls: HullMeets,
    /// Recently killed crew from enclosed space cockpits kept hidden until despawn.
    hidden_dead_crew: Vec<(u32, u32)>,
    /// The bots' aim error: each craft's sphere of miss as its occupants make
    /// it (by craft index), and the drifting direction of each gun a bot
    /// works (by attachment index).
    craft_spheres: Vec<crate::ai::combat::aim::AimMiss>,
    gun_spheres: Vec<crate::ai::combat::aim::AimMiss>,
    /// Autonomous guns aligned on each fighter during the current Enhanced targeting pass.
    guns_on_craft: Vec<u8>,
    /// The drifting direction of each craft's gunner seats a bot works (by
    /// craft index, then seat 1 to 5).
    seat_spheres: Vec<[crate::ai::combat::aim::AimMiss; 5]>,
}

fn read_matrix(desc: &Value) -> [f64; 16] {
    desc.get("matrix")
        .and_then(Value::as_array)
        .filter(|m| m.len() >= 16)
        .map(|m| {
            std::array::from_fn(|i| {
                let x = to_number(m.get(i));
                if x.is_finite() { x } else { 0.0 }
            })
        })
        .unwrap_or_else(|| Matrix4::default().elements)
}

#[inline]
pub(crate) fn building_core(world: &World, building_index: usize) -> Option<BuildingCoreFacts> {
    f3_props::building_core_in(world, building_index).map(BuildingCoreFacts::from)
}

pub(crate) fn attacker_is_ai(world: &World, attacker: Attacker) -> bool {
    let store = &world.sim.store;
    match attacker {
        Attacker::OwnerSnapshot(r) => store.owner_snapshot.get(r).is_some_and(|o| !o.human),
        Attacker::Unit(u) => store.unit.get(u).is_some_and(|u| !u.human),
        Attacker::Vehicle(v) => store
            .vehicle
            .get(v)
            .and_then(|veh| {
                veh.seats.iter().find_map(|seat| {
                    let lease = store.seat_lease.get(seat.lease?)?;
                    let unit = store.unit.get(lease.unit?)?;
                    Some(!unit.human)
                })
            })
            .unwrap_or(false),
        _ => false,
    }
}

/// Returns true when a 2005 building's `MaxHealth` disables fusion-cutter repair.
#[inline]
pub(crate) fn is_building_unrepairable(max_health: f64) -> bool {
    max_health >= UNREPAIRABLE_MAX_HEALTH_THRESHOLD
}

/// Returns true when a 2005 building is permanently excluded from repair/rebuild
/// (for example scripted asteroids, even when their `MaxHealth` is finite).
pub(crate) fn is_space_building_unrepairable(world: &World, building_index: usize) -> bool {
    if f3_props::is_unrepairable_in(&world.units, building_index) {
        return true;
    }
    world.space.as_deref().is_some_and(|space| {
        space
            .building_slot_by_index
            .get(building_index)
            .copied()
            .flatten()
            .is_some_and(|slot| space.buildings[slot].base.eq_ignore_ascii_case("asteroid"))
    })
}

/// Suppresses automatic post-death regeneration on 2005 buildings whose
/// `RespawnTime` or `MaxHealth` disables auto-respawn.
#[inline]
pub(crate) fn suppress_building_regen(frame: &props::Building, settings: &props::Settings) -> bool {
    !frame.alive()
        && (settings.respawn_time >= NO_AUTO_RESPAWN_THRESHOLD
            || settings.max_health >= UNREPAIRABLE_MAX_HEALTH_THRESHOLD)
}

pub(crate) fn building_ai_floor(world: &World, index: usize, attacker: Attacker) -> f64 {
    if !attacker_is_ai(world, attacker) { return 0.0; }
    world.space.as_ref().and_then(|s| s.building_slot_by_index.get(index).copied().flatten()
        .map(|slot| s.buildings[slot].ai_damage_threshold)).unwrap_or(0.0)
}

/// Handles 2005-only `ObjectProperty` mutations (`MaxShield`, `CurrentShield`,
/// `AddShield`, `Visible`, `LockOn`, `AiDamageThreshold`) delegated from
/// `f3_props::rule_property` when `world.space` is attached.
pub(crate) fn rule_property_in(
    world: &mut World,
    building_index: usize,
    property: ObjectProperty,
) -> RuleResult<()> {
    let Some(space) = world.space.as_deref_mut() else {
        return Err(RuleError::NotAvailable);
    };
    let Some(slot) = space
        .building_slot_by_index
        .get(building_index)
        .copied()
        .flatten()
    else {
        return Err(RuleError::NotAvailable);
    };
    match property {
        ObjectProperty::Visible(v) => {
            space.buildings[slot].visible = v;
            Ok(())
        }
        ObjectProperty::LockOn(v) => {
            space.buildings[slot].lock_on_enabled = v;
            Ok(())
        }
        ObjectProperty::AiDamageThreshold(v) => {
            if !v.is_finite() {
                return Err(RuleError::InvalidValue);
            }
            space.buildings[slot].ai_damage_threshold = v8math::min(1.0, v8math::max(0.0, v));
            Ok(())
        }
        _ => Err(RuleError::NotAvailable),
    }
}

/// Provisional range of the fighter sight ray in metres.
pub const PROVISIONAL_RETICLE_RANGE: f64 = 1024.0;
/// Provisional distance outside the hull where a soldier can reach a seat.
pub const PROVISIONAL_BOARDING_REACH: f64 = 2.0;

fn in_boarding_reach(gaps: [f64; 3]) -> bool {
    gaps.iter().all(|&gap| gap <= PROVISIONAL_BOARDING_REACH)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceSeat { pub fighter: usize, pub generation: u32, pub seat: u8, pub owner: SpaceOwner }
/// The occupied seat's mount and fire-control state at a fixed tick.
pub struct SpaceSeatWeapon<'a> {
    pub spec: &'a flight::SpaceWeaponSpec,
    pub runtime: &'a flight::SpaceWeaponRuntime,
    pub lock: &'a flight::SpaceLockState,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpaceTerminalSeat { pub chair: usize, pub chair_life: f64, pub turret: usize, pub turret_life: f64, pub owner: SpaceOwner }


pub type SpaceOwner = crate::store::Ref<crate::gen::OwnerSnapshot>;

fn resolve_attacker(owner: Option<SpaceOwner>) -> Attacker {
    owner.map_or(Attacker::Null, Attacker::OwnerSnapshot)
}

fn with_space_strike(
    world: &mut World,
    unit: crate::store::Ref<crate::gen::Unit>,
    weapon: Option<crate::units::infantry::contact::Weapon>,
    apply: impl FnOnce(&mut World),
) {
    let previous = weapon.and_then(|weapon| {
        let target = world
            .sim
            .store
            .unit
            .get(unit)
            .map(|u| crate::units::infantry::contact::identity(unit, u))?;
        let infantry = world.units.infantry.as_mut()?;
        Some(std::mem::replace(
            &mut infantry.strike,
            Some(crate::units::infantry::contact::Strike {
                target,
                source: None,
                cause: crate::units::infantry::contact::Cause::Shot { definition: 0 },
                weapon: Some(weapon),
                credit: None,
                reflected: false,
                critical: false,
            }),
        ))
    });
    apply(world);
    if let Some(previous) = previous {
        if let Some(infantry) = world.units.infantry.as_mut() {
            infantry.strike = previous;
        }
    }
}

fn apply_space_damage(
    world: &mut World,
    unit: crate::store::Ref<crate::gen::Unit>,
    amount: f64,
    attacker: Attacker,
    weapon: Option<crate::units::infantry::contact::Weapon>,
    // A weapon's hit on a soldier (which spawn protection stops), or the crew's death with a craft.
    kind: crate::combat::world::DamageKind,
) {
    with_space_strike(world, unit, weapon, |world| {
        f3::with_services_in(world, |world, services| {
            if let Some(services) = services {
                crate::combat::live::burn_damage_in(world, unit, amount, attacker, Some(services), kind);
            }
        });
    });
}

/// A blast against one soldier, by the rules every other explosion hurts him by.
fn soldier_blast(
    world: &mut World,
    soldier: SpaceSoldierTarget,
    pending: &PendingBlast,
    friendly_fire: bool,
    weapon: Option<crate::units::infantry::contact::Weapon>,
) {
    // Those measure him, but nobody this far off is in reach.
    let reach = v8math::max(pending.blast.inner_radius, pending.blast.outer_radius);
    if dist_3d(pending.position, soldier.center) > reach + soldier.radius + BLAST_REACH_MARGIN { return; }
    let Some(unit) = world.sim.store.unit.get(soldier.unit) else { return; };
    if !unit.alive || unit.combat.dead || unit.generation != soldier.life || !f3::active_in(&world.units) { return; }
    if f3::registered_category_in(&world.units, soldier.unit.slot).is_none() { return; }
    let Some(packet) = SpaceDamagePacket::from_blast(&pending.blast, 1.0, pending.attacker_unit, pending.attacker_team, pending.attacker_is_ai)
        .credited(world) else { return; };
    if friendly_fire_scale(packet.attacker_team, packet.attacker_is_ai, soldier.team, soldier.is_human, friendly_fire) <= 0.0 { return; }
    let blast = &pending.blast;
    let packet = crate::combat::impacts::BlastPacket {
        hit: crate::combat::impacts::HitPacket { damage: blast.damage, scales: blast.scales, shield: blast.shield_scale },
        inner: blast.inner_radius, outer: blast.outer_radius, push: 0.0, push_inner: 0.0, push_outer: 0.0,
        // The explosion class's default: it hurts its owner too.
        hurt_owner: true,
        push_dead_only: true,
    };
    let owner = pending.attacker_unit.map_or(crate::gen::OrdnanceOwner::Null, crate::gen::OrdnanceOwner::OwnerSnapshot);
    with_space_strike(world, soldier.unit, weapon, |world| {
        f3::with_services_in(world, |world, services| {
            if let Some(services) = services {
                crate::combat::live::blast_unit_in(world, soldier.unit, &packet, pending.position, owner, services);
            }
        });
    });
}

fn soldier_hit(
    world: &mut World,
    soldier: SpaceSoldierTarget,
    packet: &SpaceDamagePacket,
    friendly_fire: bool,
    weapon: Option<crate::units::infantry::contact::Weapon>,
) {
    let Some(unit) = world.sim.store.unit.get(soldier.unit) else { return; };
    if !unit.alive || unit.combat.dead || unit.generation != soldier.life || !f3::active_in(&world.units) { return; }
    let Some(packet) = packet.credited(world) else { return; };
    let relation = friendly_fire_scale(packet.attacker_team, packet.attacker_is_ai, soldier.team, soldier.is_human, friendly_fire);
    let Some(category) = f3::registered_category_in(&world.units, soldier.unit.slot) else { return; };
    let category = category as usize;
    let scale = packet.scales.get(category).copied().unwrap_or(0.0);
    let amount = packet.raw_damage * scale * relation;
    if amount > 0.0 {
        apply_space_damage(world, soldier.unit, amount, resolve_attacker(packet.attacker_unit), weapon, crate::combat::world::DamageKind::Hit);
    }
}

impl SpaceDamagePacket {
    fn credited(&self, world: &World) -> Option<Self> {
        if let Some(owner) = self.attacker_unit {
            let row = world.sim.store.owner_snapshot.get(owner)?;
            return Some(Self { attacker_team: row.team as i32, attacker_is_ai: !row.human, ..*self });
        }
        Some(*self)
    }
}

fn place_rider(body: &mut crate::gen::Soldier, position: [f64; 3], velocity: [f64; 3]) {
    body.previous = body.position;
    body.position = position;
    body.settled = position;
    body.velocity = velocity;
}

impl SpaceBattlefield {
    /// The seat a particular life holds. The battle tail lends its own store during its update.
    pub(crate) fn carrier_seat(&self, store: &crate::gen::Store, unit: crate::store::Ref<crate::gen::Unit>, life: f64) -> Option<(&SpaceFighter, u8)> {
        for f in self.fighters.iter().filter(|f| f.alive && f.occupied()) {
            for (seat, crew) in std::iter::once(f.pilot).chain(f.gunners).enumerate() {
                if crew.and_then(|p| store.owner_snapshot.get(p.owner))
                    .is_some_and(|o| o.source_unit == unit && o.generation == life) {
                    return Some((f, seat as u8));
                }
            }
        }
        None
    }
}

fn carrier(world: &World, slot: u32, life: f64) -> Option<&SpaceFighter> {
    let store = &world.sim.store;
    world.space()?.carrier_seat(store, store.unit.reference(slot)?, life).map(|(f, _)| f)
}

pub(crate) fn carried(world: &World, slot: u32, life: f64) -> bool {
    carrier(world, slot, life).is_some()
}

/// Where a chair that shows its operator seats him in the world, and the way
/// he faces.
fn chair_seat_world(att: &objects::SpaceBuildingAttachment) -> Option<([f64; 3], f64)> {
    let local = att.terminal.as_ref()?.seat?;
    let m = &att.matrix;
    let at = std::array::from_fn(|k| m[k] * local[0] + m[4 + k] * local[1] + m[8 + k] * local[2] + m[12 + k]);
    Some((at, v8math::atan2(m[8], m[10])))
}

/// The chair that seats soldier `slot` of life `life`, as an operator it shows.
fn operator_chair(world: &World, slot: u32, life: f64) -> Option<([f64; 3], f64)> {
    let space = world.space()?;
    let r = world.sim.store.unit.reference(slot)?;
    space.buildings.iter().find(|att| {
        att.terminal.as_ref().and_then(|t| t.occupant).is_some_and(|p| {
            world.sim.store.owner_snapshot.get(p.owner).is_some_and(|o| o.source_unit == r && o.generation == life)
        })
    }).and_then(chair_seat_world)
}

pub(crate) fn move_mounted(world: &World, slot: u32, unit: &mut crate::gen::Unit) -> bool {
    let Some(space) = world.space() else { return false };
    let store = &world.sim.store;
    let Some(r) = store.unit.reference(slot) else { return false };
    let Some((f, seat)) = space.carrier_seat(store, r, unit.generation) else {
        // A chair's operator stays in its seat.
        let Some((at, yaw)) = operator_chair(world, slot, unit.generation) else { return false };
        let UnitBody::Soldier(body) = &mut unit.soldier else { return false };
        place_rider(body, at, [0.0; 3]);
        body.previous = at;
        body.air = None;
        body.dive = 0.0;
        body.aim_yaw = yaw;
        return true;
    };
    let UnitBody::Soldier(body) = &mut unit.soldier else { return false };
    let pos = f.seat_world_position(&space.profiles[f.profile_index], seat);
    place_rider(body, pos, f.velocity);
    body.previous = pos;
    body.air = None;
    body.dive = 0.0;
    let direction = f.forward();
    body.aim_yaw = v8math::atan2(direction[0], direction[2]);
    body.aim_pitch = v8math::asin(v8math::min(1.0, v8math::max(-1.0, direction[1])));
    true
}

fn living_occupant(world: &World, owner: SpaceOwner) -> Option<crate::store::Ref<crate::gen::Unit>> {
    let unit = crate::combat::owners::resolve(&world.sim.store, owner)?;
    let u = world.sim.store.unit.get(unit)?;
    (u.alive && !u.combat.dead && !u.removed).then_some(unit)
}

fn kill_occupant(
    world: &mut World,
    pilot: SpacePilotId,
    attacker: Attacker,
    weapon: Option<crate::units::infantry::contact::Weapon>,
) {
    let Some(unit) = living_occupant(world, pilot.owner) else { return; };
    // A craft destroyed kills its crew outright, as a ground vehicle's does: no buff can scale it down.
    apply_space_damage(world, unit, f64::INFINITY, attacker, weapon, crate::combat::world::DamageKind::Ordered);
}

#[inline]
fn friendly_fire_scale(
    attacker_team: i32,
    attacker_is_ai: bool,
    target_team: i32,
    target_is_human: bool,
    friendly_fire: bool,
) -> f64 {
    team_damage(
        f64::from(attacker_team),
        !attacker_is_ai,
        f64::from(target_team),
        target_is_human,
        friendly_fire,
    )
}

fn sample_pad_floor_y(
    collision: &mut CollisionOwner,
    collision_world: usize,
    pad_pos: [f64; 3],
) -> f64 {
    collision
        .ray_hit(
            collision_world as u32,
            Ray {
                ox: pad_pos[0],
                oy: pad_pos[1] + PROVISIONAL_PAD_FLOOR_PROBE_UP,
                oz: pad_pos[2],
                dx: 0.0,
                dy: -1.0,
                dz: 0.0,
            },
            PROVISIONAL_PAD_FLOOR_PROBE_DOWN,
            -1,
        )
        .map_or(pad_pos[1], |(_, hit)| hit.py)
}

fn build_space_bounds(battle: &bfe_content::battle::Battle) -> SpaceBounds {
    let mut bounds = SpaceBounds::from_world_json(&battle.world);
    if let Some(data) = &battle.swbf2 {
        openings::attach(&mut bounds, &data.map_admission.map_data);
        bounds.attach_flyer_clear(&data.map_admission.collision);
    }
    bounds
}

/// The world animations of a 2005 battle (Space or ground), bound to the
/// placed props they move and, per prop, to its collision bodies (a client
/// that keeps its own collision passes none), with each animated prop
/// instance's place in the runtime.
pub fn build_space_world_anims(
    battle: &bfe_content::battle::Battle,
    prop_kernels: &[(usize, u8, u32)],
    prop_local_bounds: &[(u32, Bounds)],
) -> (SpaceWorldAnims, Vec<(usize, usize)>) {
    let mut animated_objects = Vec::new();
    let mut animated_by_instance = Vec::new();
    let mut asteroid_motions = Vec::new();
    let Some(swbf2) = battle.swbf2.as_ref() else {
        return (SpaceWorldAnims::default(), animated_by_instance);
    };
    let anims = &swbf2.map_admission.world_animations;
    let instances = battle
        .props
        .as_ref()
        .and_then(|p| p.get("instances"))
        .and_then(Value::as_array)
        .unwrap_or(&[]);
    for (inst_idx, desc) in instances.iter().enumerate() {
        let name = desc.get("name").and_then(Value::as_str).unwrap_or("");
        let asteroid_motion = desc
            .get("asteroidMotion")
            .and_then(Value::as_array)
            .filter(|arr| arr.len() == 6)
            .and_then(|arr| {
                let mut m = [0.0; 6];
                for (i, slot) in m.iter_mut().enumerate() {
                    let v = arr[i].as_f64()?;
                    if !v.is_finite() {
                        return None;
                    }
                    *slot = v;
                }
                SpaceWorldAnims::is_valid_asteroid_motion(m).then_some(m)
            });
        if !is_animated_name(anims, name) && asteroid_motion.is_none() {
            continue;
        }
        let base_matrix = read_matrix(desc);
        let mut inv = Matrix4 {
            elements: base_matrix,
        };
        inv.invert();

        let mut bodies: [Option<(u32, Bounds)>; 3] = [None, None, None];
        for &(p_inst, look, kernel) in prop_kernels {
            if p_inst == inst_idx && (look as usize) < 3 {
                let local_bounds = prop_local_bounds
                    .iter()
                    .find(|&&(k, _)| k == kernel)
                    .map(|&(_, b)| b)
                    .unwrap_or([-1.0, -1.0, -1.0, 1.0, 1.0, 1.0]);
                bodies[look as usize] = Some((kernel, local_bounds));
            }
        }
        let anim_idx = animated_objects.len();
        animated_by_instance.push((inst_idx, anim_idx));
        if let Some(motion) = asteroid_motion {
            asteroid_motions.push((anim_idx, motion));
        }
        animated_objects.push(AnimatedObject {
            name: name.to_string(),
            prop_instance: inst_idx,
            base_matrix,
            base_inverse: inv.elements,
            prev_matrix: base_matrix,
            live_matrix: base_matrix,
            live_inverse: inv.elements,
            bodies,
        });
    }
    (
        SpaceWorldAnims::build_with_asteroids(anims, animated_objects, &asteroid_motions),
        animated_by_instance,
    )
}

fn parse_battle_profiles(
    battle: &bfe_content::battle::Battle,
    collision: &mut CollisionOwner,
    mut on_repair_class: impl FnMut(&str),
) -> Vec<SpaceFlightProfile> {
    let vehicle_pack = battle
        .swbf2
        .as_ref()
        .and_then(|s| s.map_admission.vehicle_pack.as_ref());
    let map_classes = battle
        .swbf2
        .as_ref()
        .and_then(|s| s.map_admission.map_classes.as_ref());
    let floors = battle.swbf2.as_ref().map_or(&[][..], |s| s.craft_model_floors.as_slice());
    let mut profiles = Vec::new();
    for side in &battle.sides {
        let bank = std::cell::OnceCell::new();
        if let Some(units_obj) = side.units.as_object() {
            for (class_name, def) in units_obj.entries() {
                if flight::pilot_repairs(def) {
                    on_repair_class(class_name);
                }
                if let Some(mut profile) = parse_flight_profile(&side.name, class_name, def) {
                    attach_vehicle_pack_to_profile(&mut profile, vehicle_pack, collision);
                    if let Some(pack) = vehicle_pack.filter(|_| profile.weapons.iter().any(|w| !w.muzzles.is_empty())) {
                        let anim = bank.get_or_init(|| {
                            let (_, meta, data) = battle.swbf2.as_ref()?.side_anim_banks.iter().find(|(s, _, _)| s == &side.name)?;
                            let samples = bfe_content::bin_arrays::f32s(data).ok()?;
                            Some((meta, std::rc::Rc::<[f32]>::from(samples)))
                        });
                        if let Some((meta, samples)) = anim {
                            mounts::airborne(&mut profile, pack, def, (meta, samples));
                        }
                    }
                    let model = def.get("model").and_then(Value::as_str).unwrap_or("");
                    let key = format!("{}/{class_name}", side.name);
                    let floor = floors.iter().find(|(k, _)| k.eq_ignore_ascii_case(&key))
                        .or_else(|| floors.iter().find(|(m, _)| m.eq_ignore_ascii_case(model)))
                        .map(|&(_, f)| f);
                    profile.landed_height = flight::class_landed_height(def, floor);
                    objects::attach_rocket_blasts(&mut profile.weapons, def, map_classes);
                    profiles.push(profile);
                }
            }
        }
    }
    profiles
}

fn parse_vehicle_pads(
    placed: &[bfe_content::map::PlacedObject],
    world: &Value,
    profiles: &[SpaceFlightProfile],
    collision: &mut CollisionOwner,
    collision_world: usize,
) -> (Vec<SpaceVehiclePad>, Vec<usize>) {
    let mut pads = Vec::new();
    let mut fighter_pad_indices = Vec::new();
    for obj in placed {
        let Some((profile_index, spawn_count, team)) = bfe_content::vehicle_swbf2::space_pad(obj, world, |cls| {
            profiles.iter().position(|p| p.class_name.eq_ignore_ascii_case(cls))
        }) else { continue };
        let spawn_time = placed_prop_ci(&obj.properties, "SpawnTime", "4e99b371")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(PROVISIONAL_PAD_RESPAWN_SECONDS);
        let expire_enemy = placed_prop_ci(&obj.properties, "ExpireTimeEnemy", "98fcc969")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(PROVISIONAL_PAD_ENEMY_EXPIRY_SECONDS);
        let expire_field = placed_prop_ci(&obj.properties, "ExpireTimeField", "937e6a7d")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(PROVISIONAL_PAD_FIELD_EXPIRY_SECONDS);
        let decay_time = placed_prop_ci(&obj.properties, "DecayTime", "1c098b3c")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(PROVISIONAL_PAD_DECAY_SECONDS);
        let control_zone = placed_prop_ci(&obj.properties, "ControlZone", "447c6db0")
            .unwrap_or("")
            .to_string();
        let yaw = v8math::atan2(obj.matrix[8], obj.matrix[10]);
        let floor_y = sample_pad_floor_y(collision, collision_world, obj.position);
        let pad_index = pads.len();
        for _ in 0..spawn_count {
            fighter_pad_indices.push(pad_index);
        }
        pads.push(SpaceVehiclePad {
            name: obj.name.clone(),
            team,
            profile_index,
            control_zone,
            position: obj.position,
            yaw,
            matrix: obj.matrix,
            spawn_count,
            spawn_time,
            expire_time_enemy: expire_enemy,
            expire_time_field: expire_field,
            decay_time,
            respawn_timer: spawn_time,
            floor_y,
        });
    }
    (pads, fighter_pad_indices)
}

/// Static Space Assault battle metadata built directly from prepared battle content
/// using the exact same admission parsers as [`SpaceBattlefield::build`]. Used by
/// online clients so every profile index, weapon index, turret index, door index,
/// world animation group, and landing zone matches the server 1-for-1.
pub struct SpaceClientData {
    pub bounds: SpaceBounds,
    pub world_anims: SpaceWorldAnims,
    pub profiles: Vec<SpaceFlightProfile>,
    pub pads: Vec<SpaceVehiclePad>,
    pub fighter_pad_indices: Vec<usize>,
    pub fighter_slots: usize,
    pub buildings: Vec<SpaceBuildingAttachment>,
    pub turret_buildings: Vec<usize>,
    pub doors: Vec<SpaceDoor>,
    pub weapon_hashes: Vec<u32>,
}

impl SpaceClientData {
    /// Builds static Space metadata from `battle` and `collision` (`collision_world`)
    /// when `battle` is a 2005 void-terrain space battle. Returns `None` for 2004
    /// battles and 2005 ground battles.
    pub fn from_battle(
        battle: &bfe_content::battle::Battle,
        collision: &mut CollisionOwner,
        collision_world: usize,
    ) -> Option<Self> {
        if battle.family != bfe_content::GameFamily::Swbf2 {
            return None;
        }
        let swbf2 = battle.swbf2.as_ref()?;
        if swbf2.map_admission.has_terrain {
            return None;
        }
        let bounds = build_space_bounds(battle);
        let (world_anims, animated_by_instance) = build_space_world_anims(battle, &[], &[]);

        let live_src = crate::world::admit::rows::props::live_sources(battle);
        let building_sources: Vec<(usize, usize, [Option<u32>; 3])> = live_src
            .iter()
            .enumerate()
            .map(|(bidx, &inst)| (bidx, inst, [None; 3]))
            .collect();
        let vehicle_pack = swbf2.map_admission.vehicle_pack.as_ref();
        let BuiltSpaceObjects {
            buildings,
            doors,
            ..
        } = build_space_attachments_and_doors(
            &swbf2.map_admission.placed,
            &building_sources,
            swbf2.map_admission.map_classes.as_ref(),
            vehicle_pack,
            &[],
            &animated_by_instance,
            collision,
        );
        let turret_buildings: Vec<usize> = buildings
            .iter()
            .filter(|b| b.turret.is_some())
            .map(|b| b.building_index)
            .collect();

        // Prediction never meets a craft's drawn hull: the server decides what a round strikes.
        // Name tags and the reticle's sight line do, so that they show what rounds reach.
        let mut profiles = parse_battle_profiles(battle, collision, |_| {});
        if crate::world::admit::query_draws_hulls(&battle.query) {
            flight::ParkedShots::give(battle, &mut profiles, collision);
        }
        let (pads, fighter_pad_indices) = parse_vehicle_pads(
            &swbf2.map_admission.placed,
            &battle.world,
            &profiles,
            collision,
            collision_world,
        );
        let fighter_slots = fighter_pad_indices.len();
        let weapon_hashes = crate::wire::space::weapon_hash_table(&profiles, &buildings);
        Some(Self {
            bounds,
            world_anims,
            profiles,
            pads,
            fighter_pad_indices,
            fighter_slots,
            buildings,
            turret_buildings,
            doors,
            weapon_hashes,
        })
    }
}

/// Advances a steered rocket's leaving timer: it starts at
/// GUIDED_OUT_OF_BOUNDS_TIME when the rocket is outside, counts down while it
/// stays there and goes back to -1 inside. True once it has run out.
fn guided_out_of_bounds_step(timer: &mut f64, outside: bool, dt: f64) -> bool {
    if !outside {
        *timer = -1.0;
        return false;
    }
    if !(*timer >= 0.0) {
        *timer = bounds::GUIDED_OUT_OF_BOUNDS_TIME;
    }
    *timer -= dt;
    *timer < 0.0
}

pub(crate) fn bind_blast_asteroids(collision: &mut CollisionOwner, anims: &SpaceWorldAnims) {
    let rocks = &mut collision.blast_asteroids;
    rocks.clear();
    // Scripted rocks disappear on destruction. Only their built look shields.
    rocks.extend(anims.asteroids().filter_map(|rock| rock.bodies[0].map(|(kernel, _)| kernel)));
    rocks.sort_unstable();
}

impl SpaceBattlefield {
    /// Returns true ONLY for 2005 (`GameFamily::Swbf2`) void-terrain space
    /// maps (`!content.collision.has_terrain`). Always false for 2004 battles
    /// and for 2005 ground maps.
    pub fn should_attach(content: &Content) -> bool {
        content.battle.family == bfe_content::GameFamily::Swbf2 && !content.collision.has_terrain
    }

    /// Constructs the 2005 space battlefield from admitted content and kernel
    /// body receipts produced during `Stage::Kernels` / `Stage::Fleet` / `Stage::Units`.
    pub(crate) fn build(world: &mut World, content: &Content, cx: &Cx, door_setup: door_animation::DoorSetup) -> Self {
        let collision_world = cx
            .ids
            .kernel
            .as_ref()
            .map(|k| k.world as usize)
            .unwrap_or(0);
        let bounds = build_space_bounds(&content.battle);

        // Bind animated prop instances (orbiting frigates, hierarchy children,
        // and spinning props) to their moving collision bodies.
        let (world_anims, animated_by_instance) = build_space_world_anims(
            &content.battle,
            &cx.ids.prop_kernels,
            &cx.ids.prop_local_bounds,
        );
        bind_blast_asteroids(&mut world.collision, &world_anims);

        // Map every canonical `f3_props` building index (0..N) to its source
        // instance, canonical F4Handle, and collision kernel bodies.
        let building_sources: Vec<(usize, usize, [Option<u32>; 3])> =
            if f3::active_in(&world.units) {
                let live_src = crate::world::admit::rows::props::live_sources(&content.battle);
                let count = f3_props::count_in(&world.units).min(live_src.len());
                (0..count)
                    .map(|bidx| {
                        let kernels = f3_props::building_kernel_bodies_in(world, bidx);
                        (bidx, live_src[bidx], kernels)
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let vehicle_pack = content
            .battle
            .swbf2
            .as_ref()
            .and_then(|s| s.map_admission.vehicle_pack.as_ref());

        let BuiltSpaceObjects {
            mut buildings,
            building_name_index,
            initial_shields,
            mut doors,
            door_name_index,
        } = if let Some(swbf2) = content.battle.swbf2.as_ref() {
            build_space_attachments_and_doors(
                &swbf2.map_admission.placed,
                &building_sources,
                swbf2.map_admission.map_classes.as_ref(),
                vehicle_pack,
                &cx.ids.prop_kernels,
                &animated_by_instance,
                &world.collision,
            )
        } else {
            BuiltSpaceObjects::default()
        };

        for building in &mut buildings {
            building.last_life = Some(f3_props::owner_in(world, building.building_index).life);
            building.last_alive = building_core(world, building.building_index).is_some_and(|f| f.alive);
            building.sphere = f3_props::model_sphere_in(&world.units, building.building_index);
            if building.bodies[0].is_none()
                && content
                    .battle
                    .swbf2
                    .as_ref()
                    .and_then(|s| s.map_admission.placed.get(building.instance))
                    .and_then(|p| p.radius)
                    .is_none()
            {
                if let Some([sx, sy, sz, sr]) = building.sphere {
                    if sx.is_finite() && sy.is_finite() && sz.is_finite() && sr.is_finite() && sr > 0.0 {
                        let m = &building.matrix;
                        building.local_center_offset = [sx, sy, sz];
                        building.center = [
                            m[0] * sx + m[4] * sy + m[8] * sz + m[12],
                            m[1] * sx + m[5] * sy + m[9] * sz + m[13],
                            m[2] * sx + m[6] * sy + m[10] * sz + m[14],
                        ];
                        building.radius = v8math::max(1.0, sr);
                    }
                }
            }
        }
        door_animation::attach(&mut doors, door_setup.bindings);
        let passage_barriers = content.battle.swbf2.as_ref().map_or_else(Vec::new,
            |data| passages::candidates(&data.map_admission, &doors));
        for (index, shields) in initial_shields { f3_props::install_shields(&mut world.units, index, shields); }

        // Parse 2005 starfighter classes (`flyer` / `commandflyer`) from loaded
        // sides and attach real `vehicles.json` collision trees & fire points.
        let mut repair_classes = Vec::new();
        let mut profiles = parse_battle_profiles(&content.battle, &mut world.collision, |class_name| {
            repair_classes.push(world.sim.strings.intern_str(class_name));
        });
        let drawn_hulls = cx.options.drawn_hulls();
        if drawn_hulls {
            flight::ParkedShots::give(&content.battle, &mut profiles, &mut world.collision);
        }

        // Parse hangar vehicle spawner pads (`base == "vehiclespawn"`) and
        // pre-allocate fighter slots up to each pad's `SpawnCount` cap.
        let (pads, _) = content.battle.swbf2.as_ref().map_or_else(
            || (Vec::new(), Vec::new()),
            |swbf2| {
                parse_vehicle_pads(
                    &swbf2.map_admission.placed,
                    &content.battle.world,
                    &profiles,
                    &mut world.collision,
                    collision_world,
                )
            },
        );
        let mut fighters = Vec::new();
        let mut added_bodies: Vec<u32> = Vec::new();
        let mut serial = world.collision.state.bodies.len() as f64;
        for (pad_index, pad) in pads.iter().enumerate() {
            let profile = &profiles[pad.profile_index];
            for slot in 0..pad.spawn_count {
                let kernel_body = profile.collision_tree.and_then(|tree| {
                    let b = world.collision.body_new(tree, 1);
                    if b < 0 {
                        return None;
                    }
                    let b = b as u32;
                    serial += 1.0;
                    world.collision.body_offset(b, serial * 16777216.0);
                    added_bodies.push(b);
                    Some(b)
                });
                let id = fighters.len();
                let mut f = SpaceFighter::spawned_on_pad(
                    id,
                    1,
                    pad_index,
                    pad,
                    pad.profile_index,
                    profile,
                    pad.position[1],
                    None,
                    kernel_body,
                );
                if slot > 0 {
                    f.alive = false;
                    f.health = 0.0;
                    f.mobile_spawn_active = false;
                }
                fighters.push(f);
            }
        }
        for &(slot, r) in crate::battle::f4_tail::space_posts(&world.battle) {
            let profile = &profiles[fighters[slot].profile_index];
            let post = world.sim.store.post.get_mut(r).expect("a transport post");
            post.ai.as_mut().unwrap().class_spawn_world.reserve(transport_point_count(profile));
        }
        if !added_bodies.is_empty() {
            if let Some(w) = world.collision.state.worlds.get_mut(collision_world) {
                w.order.extend_from_slice(&added_bodies);
                w.version += 1;
                // Size the cast index for turret rays against the admitted hulls.
                crate::collision::broad::prepare(&mut world.collision.state, collision_world);
            }
        }
        for f in &fighters {
            f.sync_collision_body(
                &profiles[f.profile_index],
                &mut world.collision,
                collision_world,
                world.movement.flags_mut(),
            );
        }
        name_bodies(world, &fighters);

        // Build O(1) collision body -> owner lookup tables (zero allocations
        // during projectile raycasts).
        let total_bodies = world.collision.state.bodies.len();
        let mut body_to_building = vec![-1i32; total_bodies];
        for att in &buildings {
            for b in att.bodies.into_iter().flatten() {
                if let Some(slot) = body_to_building.get_mut(b as usize) {
                    *slot = att.building_index as i32;
                }
            }
        }
        let mut body_to_fighter = vec![-1i32; total_bodies];
        for (fidx, f) in fighters.iter().enumerate() {
            if let Some(b) = f.kernel_body {
                if let Some(slot) = body_to_fighter.get_mut(b as usize) {
                    *slot = fidx as i32;
                }
            }
        }

        let max_bidx = buildings
            .iter()
            .map(|b| b.building_index + 1)
            .max()
            .unwrap_or(0);
        let mut building_slot_by_index = vec![None; max_bidx];
        let mut script_prop_hidden = Vec::new();
        let instances = content.battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Value::as_array).unwrap_or(&[]);
        for (slot, att) in buildings.iter().enumerate() {
            building_slot_by_index[att.building_index] = Some(slot);
            if att.base == "prop" && matches!(instances.get(att.instance).and_then(|p| p.get("scriptProp")), Some(Value::Bool(true))) {
                if script_prop_hidden.is_empty() { script_prop_hidden.resize(max_bidx, None); }
                script_prop_hidden[att.building_index] = Some(world.sim.strings.intern_str("hidden"));
            }
        }

        // Each admitted round and each newly destroyed building can detonate once per drain.
        let blast_capacity = MAX_SPACE_PROJECTILES + buildings.len();
        let lock_cap = fighters.len() + buildings.len() + 16;
        let rng_seed = Wide::from_u32(cx.options.seed).xor(Wide::new(0x51a6_c0de, 0xf00d_cafe));
        let construction = cx.ids.battle.as_ref().and_then(|b| b.construction_limit).unwrap_or(0) as usize;
        let pilots = pilots::PilotBots::build(&bounds, &pads, &fighters, &profiles, &world.ai.flyer_paths,
            pilots::PROVISIONAL_UNIT_SLOTS.max(construction * 2), buildings.len());
        let (craft_spheres, gun_spheres) = (vec![Default::default(); fighters.len()], vec![Default::default(); buildings.len()]);
        let guns_on_craft = vec![0; fighters.len()];
        let seat_spheres = vec![Default::default(); fighters.len()];
        Self {
            bounds,
            world_anims,
            profiles,
            pads,
            fighters,
            buildings,
            doors,
            ordnance: SpaceOrdnancePool::new(MAX_SPACE_PROJECTILES),
            humans: Vec::with_capacity(local::MAX_SPACE_HUMANS),
            developer: None,
            events: Vec::with_capacity(MAX_SPACE_EVENTS),
            events_overflowed: false,
            dropped_events: 0,
            collision_world,
            tick: 0,
            elapsed_s: 0.0,
            rng: SpaceRng::new(rng_seed),
            building_name_index,
            building_slot_by_index,
            script_prop_hidden,
            door_name_index,
            passage_barriers,
            navigation_toggle: None,
            planning_connections: door_setup.connections,
            planning_toggle: None,
            body_to_building,
            body_to_fighter,
            lock_candidates: Vec::with_capacity(lock_cap),
            repair_classes,
            soldier_cache: Vec::with_capacity(MIN_SOLDIER_TARGET_SLOTS.max(
                cx.ids.battle.as_ref().and_then(|b| b.construction_limit).unwrap_or(0) as usize
            )),
            soldier_targets_truncated: false,
            blast_queue: Vec::with_capacity(blast_capacity),
            pending_hits: Vec::with_capacity(MAX_PENDING_HITS),
            attached: Vec::with_capacity(1024),
            attached_items: Vec::with_capacity(256),
            pilots,
            impacts: Vec::with_capacity(SPACE_IMPACT_CAPACITY),
            impacts_dropped: 0,
            drawn_hulls,
            shown_hulls: HullMeets::Shots,
            hidden_dead_crew: Vec::with_capacity(64),
            craft_spheres,
            gun_spheres,
            guns_on_craft,
            seat_spheres,
        }
    }

    /// Constructs a synthetic `SpaceBattlefield` for isolated integration tests.
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        bounds: SpaceBounds,
        world_anims: SpaceWorldAnims,
        profiles: Vec<SpaceFlightProfile>,
        pads: Vec<SpaceVehiclePad>,
        fighters: Vec<SpaceFighter>,
        buildings: Vec<SpaceBuildingAttachment>,
        doors: Vec<SpaceDoor>,
        collision_world: usize,
        body_count: usize,
    ) -> Self {
        let building_name_index = objects::build_name_index_from(
            buildings
                .iter()
                .map(|a| (a.building_index, a.name.as_str())),
        );
        let max_bidx = buildings
            .iter()
            .map(|b| b.building_index + 1)
            .max()
            .unwrap_or(0);
        let mut building_slot_by_index = vec![None; max_bidx];
        for (slot, att) in buildings.iter().enumerate() {
            building_slot_by_index[att.building_index] = Some(slot);
        }
        let door_name_index = objects::build_name_index_from(
            doors.iter().enumerate().map(|(i, d)| (i, d.name.as_str())),
        );
        let mut body_to_building = vec![-1i32; body_count];
        for att in &buildings {
            for b in att.bodies.into_iter().flatten() {
                if let Some(slot) = body_to_building.get_mut(b as usize) {
                    *slot = att.building_index as i32;
                }
            }
        }
        let mut body_to_fighter = vec![-1i32; body_count];
        for (fidx, f) in fighters.iter().enumerate() {
            if let Some(b) = f.kernel_body {
                if let Some(slot) = body_to_fighter.get_mut(b as usize) {
                    *slot = fidx as i32;
                }
            }
        }
        // Each admitted round and each newly destroyed building can detonate once per drain.
        let blast_capacity = MAX_SPACE_PROJECTILES + buildings.len();
        let lock_cap = fighters.len() + buildings.len() + 16;
        let (craft_spheres, gun_spheres) = (vec![Default::default(); fighters.len()], vec![Default::default(); buildings.len()]);
        let guns_on_craft = vec![0; fighters.len()];
        let seat_spheres = vec![Default::default(); fighters.len()];
        Self {
            bounds,
            world_anims,
            profiles,
            pads,
            fighters,
            buildings,
            doors,
            ordnance: SpaceOrdnancePool::new(MAX_SPACE_PROJECTILES),
            humans: Vec::with_capacity(local::MAX_SPACE_HUMANS),
            developer: None,
            events: Vec::with_capacity(MAX_SPACE_EVENTS),
            events_overflowed: false,
            dropped_events: 0,
            collision_world,
            tick: 0,
            elapsed_s: 0.0,
            rng: SpaceRng::new(Wide::new(0x51a6_c0de, 0xf00d_cafe)),
            building_name_index,
            building_slot_by_index,
            script_prop_hidden: Vec::new(),
            door_name_index,
            passage_barriers: Vec::new(),
            navigation_toggle: None,
            planning_connections: Vec::new(),
            planning_toggle: None,
            body_to_building,
            body_to_fighter,
            lock_candidates: Vec::with_capacity(lock_cap),
            repair_classes: Vec::new(),
            soldier_cache: Vec::with_capacity(MIN_SOLDIER_TARGET_SLOTS),
            soldier_targets_truncated: false,
            blast_queue: Vec::with_capacity(blast_capacity),
            pending_hits: Vec::with_capacity(MAX_PENDING_HITS),
            attached: Vec::with_capacity(1024),
            attached_items: Vec::with_capacity(256),
            pilots: pilots::PilotBots::default(),
            impacts: Vec::with_capacity(SPACE_IMPACT_CAPACITY),
            impacts_dropped: 0,
            drawn_hulls: false,
            shown_hulls: HullMeets::Shots,
            hidden_dead_crew: Vec::with_capacity(64),
            craft_spheres,
            gun_spheres,
            guns_on_craft,
            seat_spheres,
        }
    }

    /// The targets and locks of one craft's weapons, after their shots of this
    /// tick. A player's seat holds one target for all of its weapons; a bot's
    /// weapon finds its own. No lock is built while a shot is under way or the
    /// weapon reloads.
    fn step_locks(&mut self, idx: usize, weapons: usize, enabled: bool, dt: f64, collision: &mut CollisionOwner) {
        let (coll_world, candidates) = (self.collision_world, &self.lock_candidates);
        let f = &mut self.fighters[idx];
        let specs = &self.profiles[f.profile_index].weapons;
        let (generation, nose) = (f.generation, f.forward());
        let mut views = [None; 6];
        for (seat, view) in views.iter_mut().enumerate() {
            let input = f.seat_input(seat as u8);
            let first = (0..weapons).find(|&i| SpaceFighter::weapon_selected(specs, seat as u8, input.weapon_index, i));
            let player = f.occupant(seat as u8).is_some_and(|p| p.is_human);
            let Some(spec) = first.map(|i| &specs[i]).filter(|_| player && f.state != SpaceFlightState::Landed) else {
                f.seat_targets[seat] = Default::default();
                continue;
            };
            let v = targeting::SeatView {
                position: f.position,
                aim: if seat == 0 { nose } else { input.aim.unwrap_or(nose) },
                team: f.team,
                body: f.kernel_body,
                range: if spec.targets_vehicle { spec.target_lock_max_distance } else { 0.0 },
                lose_range: spec.target_lock_max_distance_lose,
                cone: if seat == 0 { targeting::PILOT_CONE } else { targeting::GUNNER_CONE },
                grace: if seat == 0 { targeting::PILOT_GRACE } else { targeting::GUNNER_GRACE },
            };
            f.seat_targets[seat].step(input.lock_target, &v, dt, candidates, collision, coll_world);
            *view = Some(v);
        }
        let mut changed = [None; flight::MAX_FIGHTER_WEAPONS];
        for i in 0..weapons {
            let (spec, prev) = (&specs[i], f.weapon_locks[i]);
            let (selected, held) = f.weapon_trigger(specs, i);
            let (seat, rt) = (usize::from(spec.seat), f.weapons[i]);
            let loaded = rt.reload_timer <= 0.0 && !rt.overheated;
            let ready = loaded && rt.clock.done();
            let view = views.get(seat).and_then(Option::as_ref);
            let target = view.and_then(|_| f.seat_targets[seat].find(candidates));
            // An automatic launcher stays in its firing state through the
            // shot delay and repeats on the same lock while the trigger is down.
            // A new mark must never inherit that lock.
            let repeating = loaded && (held || !rt.clock.done()) && target.is_some_and(|c| targeting::names(&prev, c));
            let lock = &mut f.weapon_locks[i];
            if !enabled || !selected {
                *lock = Default::default();
            } else if !(prev.spent && prev.locked && (rt.clock.salvos > 0 || repeating)) {
                if prev.spent {
                    *lock = Default::default();
                }
                if let Some(view) = view {
                    targeting::step_player_lock(lock, i as u8, target, view, spec, ready, dt, collision, coll_world);
                } else if ready {
                    let aim = if seat == 0 { nose } else { f.seat_input(spec.seat).aim.unwrap_or(nose) };
                    let request = held || f.seat_input(spec.seat).lock_target;
                    update_fighter_lock_on(&mut f.weapon_locks[i], i as u8, f.position, aim, f.team, f.kernel_body, spec, dt,
                        request, candidates, collision, coll_world);
                } else {
                    *lock = Default::default();
                }
            }
            let now = f.weapon_locks[i];
            if (now.locked, now.kind, now.target_index, now.target_generation)
                != (prev.locked, prev.kind, prev.target_index, prev.target_generation) {
                changed[i] = Some(now);
            }
        }
        f.lock = if enabled && f.pilot.is_some() { f.selected_lock(specs, 0, f.pending_input.weapon_index) } else { Default::default() };
        for (i, lock) in changed.into_iter().enumerate() {
            if let Some(lock) = lock {
                self.push_event(SpaceEvent::LockChanged {
                    fighter: idx, generation, target_generation: lock.target_generation, weapon_index: i as u8,
                    kind: lock.kind, target_index: lock.target_index, locked: lock.locked,
                });
            }
        }
    }

    /// The targets of the players in the remote guns' chairs: each looks along
    /// its gun's barrel, at what that gun may hit.
    fn step_chair_targets(&mut self, dt: f64, world: &mut World) {
        for at in 0..self.buildings.len() {
            let Some(chair) = self.buildings[at].terminal.as_ref() else { continue };
            let seat = chair.occupant.filter(|p| p.is_human).and_then(|p| {
                let gun = &self.buildings[self.building_slot_by_index.get(chair.remote_turret?).copied().flatten()?];
                let turret = gun.turret.as_ref()?;
                let facts = building_core(world, gun.building_index).filter(|b| b.alive)?;
                let spec = &turret.weapon;
                Some((chair.lock_held, targeting::SeatView {
                    position: gun.center,
                    aim: objects::barrel_direction(turret, &gun.matrix),
                    team: p.team,
                    body: gun.active_body(&facts),
                    range: if spec.targets_vehicle { spec.target_lock_max_distance } else { 0.0 },
                    lose_range: spec.target_lock_max_distance_lose,
                    cone: targeting::GUNNER_CONE,
                    grace: targeting::GUNNER_GRACE,
                }))
            });
            let Some(chair) = self.buildings[at].terminal.as_mut() else { continue };
            match seat {
                Some((key, view)) => chair.target.step(key, &view, dt, &self.lock_candidates, &mut world.collision, self.collision_world),
                None => chair.target = Default::default(),
            }
        }
    }

    #[inline]
    fn record_impact(&mut self, impact: SpaceImpact) {
        if self.impacts.len() < self.impacts.capacity() {
            self.impacts.push(impact);
        } else {
            self.impacts_dropped = self.impacts_dropped.saturating_add(1);
        }
    }

    /// The craft or ship object a collision body belongs to.
    pub fn body_owner(&self, body: i32) -> SpaceBodyOwner {
        let Ok(b) = usize::try_from(body) else { return SpaceBodyOwner::Other };
        if let Some(&f) = self.body_to_fighter.get(b) {
            if f >= 0 {
                return SpaceBodyOwner::Fighter(f as usize);
            }
        }
        match self.body_to_building.get(b) {
            Some(&i) if i >= 0 => SpaceBodyOwner::Building(i as usize),
            _ => SpaceBodyOwner::Other,
        }
    }

    #[inline]
    pub fn push_event(&mut self, event: SpaceEvent) {
        if let Some(obs) = &mut self.ordnance.observations {
            if obs.wire_enabled {
                match event {
                    SpaceEvent::FighterDestroyed { fighter, .. } => {
                        if let Some(f) = self.fighters.get(fighter) {
                            obs.record_death(false, f.profile_index as u16, f.position);
                        }
                    }
                    SpaceEvent::BuildingDestroyed { building, .. } => {
                        if let Some(att) = self
                            .building_slot_by_index
                            .get(building)
                            .copied()
                            .flatten()
                            .and_then(|slot| self.buildings.get(slot))
                        {
                            obs.record_death(true, building as u16, att.center);
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.events.len() < self.events.capacity() {
            self.events.push(event);
        } else {
            self.events_overflowed = true;
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
    }

    /// A pad is a spawner. Only a uniquely named, single-slot pad identifies
    /// one craft for a flyer operation. Callback arguments instead carry a life.
    pub(crate) fn command_flyer(&mut self, target: FlyerTarget<'_>, command: FlyerCommand) -> RuleResult<()> {
        use SpaceFlightState::*;
        let idx = match target {
            FlyerTarget::Pad(name) => {
                let mut found = self.pads.iter().enumerate()
                    .filter(|(_, p)| !name.is_empty() && p.name.eq_ignore_ascii_case(name));
                let (pad, source) = found.next().ok_or(RuleError::UnknownName)?;
                if found.next().is_some() { return Err(RuleError::AmbiguousName); }
                if let FlyerCommand::SpawnTime(seconds) = command {
                    if !seconds.is_finite() || seconds < 0.0 { return Err(RuleError::InvalidValue); }
                    // step_vehicle_pads primes a full pad with this interval.
                    // Keep an already running countdown for a vacant slot.
                    let full = self.fighters.iter().filter(|f| f.pad_index == pad && f.alive).count() == source.spawn_count as usize;
                    let p = &mut self.pads[pad];
                    p.spawn_time = seconds;
                    if full { p.respawn_timer = seconds; }
                    return Ok(());
                }
                if source.spawn_count != 1 { return Err(RuleError::AmbiguousName); }
                self.fighters.iter().position(|f| f.pad_index == pad).ok_or(RuleError::NotAvailable)?
            }
            FlyerTarget::Life { slot, generation } => {
                let idx = slot as usize;
                if !self.fighters.get(idx).is_some_and(|f| f.generation == generation && f.alive) {
                    return Err(RuleError::StaleHandle);
                }
                idx
            }
        };
        let f = &mut self.fighters[idx];
        if !f.alive { return Err(RuleError::NotAvailable); }
        // These are explicit commands, never toggles. Repeated calls should
        // neither reverse a transition nor keep resetting its clock.
        match command {
            FlyerCommand::SpawnTime(_) => return Err(RuleError::NotAvailable),
            FlyerCommand::TakeOff if matches!(f.state, Flying | TakingOff) => {}
            FlyerCommand::TakeOff => {
                if !f.begin_takeoff() { return Err(RuleError::NotAvailable); }
                let event = SpaceEvent::FighterTakeoff {
                    fighter: idx, generation: f.generation, pilot_unit: f.pilot.map(|p| p.owner),
                };
                self.push_event(event);
            }
            FlyerCommand::Land if matches!(f.state, Landed | Landing) => {}
            FlyerCommand::Land => {
                let zone = self.bounds.landing_zones.iter().position(|z| z.contains(f.position));
                if !f.begin_landing(&self.bounds, zone) { return Err(RuleError::NotAvailable); }
            }
            FlyerCommand::InitAsLanded => {
                // Initialize at the authored pose. Do not teleport a flying
                // pilot, respawn the hull, or synthesize a touchdown event.
                if f.state != Landed && (f.occupied() || f.trick.active()) { return Err(RuleError::NotAvailable); }
                let zone = self.bounds.landing_zones.iter().position(|z| z.contains(f.position));
                f.state = Landed;
                f.state_time = 0.0;
                f.boosting = false;
                f.rest_on_gear(&self.profiles[f.profile_index], zone);
                f.prev_gear = f.gear;
                f.prev_bank = f.bank;
            }
        }
        Ok(())
    }

    /// Reports coordinate precision at the farthest reachable battlefield point.
    pub fn precision_report(&self) -> SpacePrecisionReport {
        self.bounds.precision_report()
    }

    /// Returns all events emitted during the most recent tick.
    pub fn events(&self) -> &[SpaceEvent] {
        &self.events
    }

    /// Looks up a canonical `f3_props` building index by authored script name
    /// (case-insensitive, O(log N), zero allocations).
    pub fn building_by_name(&self, name: &str) -> Option<usize> {
        lookup_by_name(&self.building_name_index, name)
    }

    /// Looks up an indestructible proximity door index by authored script name
    /// (case-insensitive, O(log N), zero allocations).
    pub fn door_by_name(&self, name: &str) -> Option<usize> {
        lookup_by_name(&self.door_name_index, name)
    }

    /// Returns a read-only door snapshot.
    pub fn door_snapshot(&self, door_id: usize) -> Option<SpaceDoorSnapshot> {
        self.doors.get(door_id).map(SpaceDoor::snapshot)
    }

    /// Sets the locked flag on an indestructible proximity door and updates its
    /// collision body immediately.
    pub fn set_door_locked(
        &mut self,
        door_id: usize,
        locked: bool,
        collision: &mut CollisionOwner,
        flags: &mut [u8],
    ) -> bool {
        let Some(door) = self.doors.get_mut(door_id) else {
            return false;
        };
        let prev_open = door.door_open;
        let prev_locked = door.locked;
        door.locked = locked;
        if locked && door.door_open {
            door.door_open = false;
        }
        let open = door.door_open;
        door.sync_collision(collision, self.collision_world, flags);
        if prev_open != open || prev_locked != locked {
            self.push_event(SpaceEvent::DoorChanged {
                door: door_id,
                open,
                locked,
            });
        }
        true
    }

    // ---- Fighter & Boarding Helpers ----

    /// Returns the nearest live parked unoccupied fighter of `team` within
    /// `max_distance` metres of `point`.
    pub fn nearest_parked_fighter(
        &self,
        point: [f64; 3],
        team: i32,
        max_distance: f64,
    ) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        let max_sq = max_distance * max_distance;
        for f in &self.fighters {
            if !f.alive
                || f.state != SpaceFlightState::Landed
                || f.pilot.is_some()
                || f.team != team
            {
                continue;
            }
            let dx = f.position[0] - point[0];
            let dy = f.position[1] - point[1];
            let dz = f.position[2] - point[2];
            let dsq = dx * dx + dy * dy + dz * dz;
            if dsq <= max_sq && best.is_none_or(|(_, b)| dsq < b) {
                best = Some((f.id, dsq));
            }
        }
        best.map(|(id, _)| id)
    }

    /// Plants an infantry boarding timebomb inside a ship interior.
    #[allow(clippy::too_many_arguments)]
    pub fn plant_timebomb(
        &mut self,
        position: [f64; 3],
        owner_unit: Option<SpaceOwner>,
        owner_team: i32,
        owner_is_ai: bool,
        fuse_s: f64,
        damage: f64,
        inner_radius: f64,
        outer_radius: f64,
    ) -> Option<usize> {
        plant_boarding_timebomb(
            &mut self.ordnance,
            position,
            owner_unit,
            owner_team,
            owner_is_ai,
            fuse_s,
            damage,
            inner_radius,
            outer_radius,
        )
    }

    /// Emits an infantry boarding bolt/rocket into the space ordnance pool so
    /// interior boarding troops can engage ship systems with real authored
    /// `BuildingScale` and hangar forcefield blocking.
    #[allow(clippy::too_many_arguments)]
    pub fn fire_infantry_shot(
        &mut self,
        origin: [f64; 3],
        direction: [f64; 3],
        speed: f64,
        damage: f64,
        building_scale: f64,
        shield_scale: f64,
        blast_damage: f64,
        blast_radius: f64,
        owner_unit: Option<SpaceOwner>,
        owner_team: i32,
        owner_is_ai: bool,
    ) -> Option<usize> {
        let len = v8math::hypot3(direction[0], direction[1], direction[2]);
        if len < 1e-6 {
            return None;
        }
        let dir = [direction[0] / len, direction[1] / len, direction[2] / len];
        let scales = [1.0, 1.0, 1.0, 1.0, building_scale];
        self.ordnance.spawn(SpaceProjectile {
            generation: 0, previous_position: origin,
            active: true,
            kind: if blast_radius > 0.0 {
                SpaceOrdnanceKind::BombShell
            } else {
                SpaceOrdnanceKind::Bolt
            },
            owner_unit,
            owner_team,
            owner_is_ai,
            from_infantry: true,
            ignore_body: None,
            pass_through: false,
            emitter: None,
            weapon_index: 0,
            position: origin,
            velocity: [dir[0] * speed, dir[1] * speed, dir[2] * speed],
            age: 0.0,
            life_span: 2.0,
            gravity: 0.0,
            turn_rate: 0.0,
            top_speed: 0.0,
            acceleration: 0.0,
            waver_rate: 0.0,
            waver_turn: 0.0,
            waver_phase: [0.0; 2],
            lock_kind: SpaceLockTargetKind::None,
            lock_target: 0,
            lock_generation: 0,
            is_tracer: false,
            base_damage: damage,
            final_damage: None,
            damage_transition_delay: 0.0,
            damage_transition_period: 0.0,
            scales,
            shield_scale,
            guided_pilot_fighter: None,
            guided_damage: 0.0,
            guided_damage_boost: 0.0,
            guided_boost_threshold: 0.8,
            guided_cruise_speed: 0.0,
            guided_boost_speed: 0.0,
            guided_out_of_bounds: -1.0,
            blast: SpaceExplosionSpec { damage: blast_damage, inner_radius: blast_radius * 0.5, outer_radius: blast_radius, scales, shield_scale },
            expire_blast: SpaceExplosionSpec::NONE,
            guided_blast_boost: SpaceExplosionSpec::NONE,
            beam_barrel: 0,
            beam_reanchor: false,
            beam_struck_once: false,
        })
    }

    // ---- Internal Helpers (World-Integrated Single-Owner Paths) ----

    fn damage_building_world(
        &mut self,
        world: &mut World,
        building_index: usize,
        packet: &SpaceDamagePacket,
        ) -> SpaceDamageOutcome {
        let Some(packet) = packet.credited(world) else { return SpaceDamageOutcome::default(); };
        let Some(att_idx) = self
            .building_slot_by_index
            .get(building_index)
            .copied()
            .flatten()
        else {
            return SpaceDamageOutcome::default();
        };
        let Some(before) = building_core(world, building_index) else {
            return SpaceDamageOutcome::default();
        };
        if !before.alive {
            return SpaceDamageOutcome::default();
        }

        // Unified friendly-fire policy (`team_damage` + `f3::friendly_fire_in`).
        let ff_enabled = f3::active_in(&world.units) && f3::friendly_fire_in(&world.units);
        let team_scale = friendly_fire_scale(
            packet.attacker_team,
            packet.attacker_is_ai,
            before.team,
            false,
            ff_enabled,
        );
        if team_scale <= 0.0 {
            return SpaceDamageOutcome::default();
        }
        let scaled_raw = packet.raw_damage * team_scale;
        let cat_idx = (self.buildings[att_idx].damage_category as usize).min(4);
        let cat_scale = v8math::max(0.0, packet.scales[cat_idx]);
        let hull_raw = scaled_raw * cat_scale;
        let shield_damage = scaled_raw * v8math::max(0.0, packet.shield_scale);
        let prior = f3_props::mission_shields(&world.units, building_index).current;
        let floor = if packet.attacker_is_ai { self.buildings[att_idx].ai_damage_threshold } else { 0.0 };
        let attacker = resolve_attacker(packet.attacker_unit);
        f3::with_services_in(world, |w, services| {
            if let Some(services) = services {
                f3_props::space_hit_in(w, building_index, hull_raw, shield_damage, floor, attacker, services);
            }
        });
        let current = f3_props::mission_shields(&world.units, building_index);
        let shield_loss = v8math::min(prior, v8math::max(0.0, shield_damage));
        let shield_broke = shield_loss > 0.0 && current.current == 0.0;
        let after = building_core(world, building_index);
        let hull_loss = after.map_or(0.0, |a| v8math::max(0.0, before.health - a.health));
        let destroyed = after.is_some_and(|a| before.alive && !a.alive);
        let outcome = SpaceDamageOutcome {
            shield_loss,
            hull_loss,
            shield_broke,
            destroyed,
        };
        if after.is_some() {
            if shield_loss > 0.0 {
                let sh = current;
                self.push_event(SpaceEvent::ShieldChanged {
                    building: building_index,
                    life: f3_props::owner_in(world, building_index).life,
                    cur_shield: sh.current,
                    max_shield: sh.maximum,
                });
            }
            if hull_loss > 0.0 || shield_loss > 0.0 {
                self.push_event(SpaceEvent::BuildingDamaged {
                    building: building_index,
                    life: f3_props::owner_in(world, building_index).life,
                    hull_loss,
                    shield_loss,
                    attacker_unit: packet.attacker_unit,
                });
            }
            if destroyed {
                self.buildings[att_idx].last_alive = false;
                if let Some(ref mut t) = self.buildings[att_idx].turret {
                    t.remote_operator = None;
                    t.pending_remote_fire = false;
                }
                self.push_event(SpaceEvent::BuildingDestroyed {
                    building: building_index,
                    life: f3_props::owner_in(world, building_index).life,
                    team: before.team,
                    attacker_unit: packet.attacker_unit,
                });
                if let Some(exp) = self.buildings[att_idx].death_explosion {
                    if exp.hurts() {
                        self.blast_queue.push(PendingBlast {
                            position: self.buildings[att_idx].center,
                            blast: exp,
                            attacker_unit: packet.attacker_unit,
                            attacker_team: packet.attacker_team,
                            attacker_is_ai: packet.attacker_is_ai,
                            emitter: Some(combat::EmittingBody::Building { index: building_index, life: f3_props::owner_in(world, building_index).life }),
                            weapon_index: 0,
                            explosion: true,
                            craft_only: false,
                        });
                    }
                }
            }
        }
        outcome
    }

    fn enqueue_projectile_blast(&mut self, proj: &SpaceProjectile, blast: SpaceExplosionSpec, pos: [f64; 3]) {
        if blast.hurts() {
            self.blast_queue.push(PendingBlast {
                position: pos,
                blast,
                attacker_unit: proj.owner_unit,
                attacker_team: proj.owner_team,
                attacker_is_ai: proj.owner_is_ai,
                emitter: proj.emitter,
                weapon_index: proj.weapon_index,
                explosion: false,
                craft_only: false,
            });
        }
    }

    /// The packet a blast hands a thing of `category` with a bounding sphere,
    /// if it reaches it and nothing but `body`, its own, shields it. Cover
    /// includes terrain, buildings and scripted rocks, excluding craft and soldiers.
    fn blast_packet(&self, world: &mut World, pending: &PendingBlast, category: SpaceDamageCategory, (center, radius): ([f64; 3], f64), body: Option<u32>) -> Option<SpaceDamagePacket> {
        let blast = &pending.blast;
        let share = blast.share(pending.position, center, radius);
        if share <= 0.0 || (blast.scales[category as usize] <= 0.0 && blast.shield_scale <= 0.0) {
            return None;
        }
        let body = body.and_then(|kernel| world.fleet.collision.as_ref()?.kernel_reference(kernel as usize));
        if crate::units::native::blast_sight_blocked_in(world, self.collision_world, pending.position, center, body) {
            return None;
        }
        Some(SpaceDamagePacket::from_blast(blast, share, pending.attacker_unit, pending.attacker_team, pending.attacker_is_ai))
    }

    fn space_weapon(
        &self,
        emitter: Option<combat::EmittingBody>,
        weapon_index: u8,
    ) -> Option<crate::units::infantry::contact::Weapon> {
        use crate::units::infantry::contact::Weapon;
        match emitter? {
            combat::EmittingBody::Building { index, .. } => self
                .building_slot_by_index
                .get(index)
                .copied()
                .flatten()
                .and_then(|slot| u32::try_from(slot).ok())
                .map(Weapon::SpaceBuilding),
            combat::EmittingBody::Fighter { index, .. } => self.fighters.get(index).and_then(|f| {
                u32::try_from(f.profile_index).ok().map(|profile| {
                    Weapon::SpaceFighter {
                        profile,
                        weapon: weapon_index,
                    }
                })
            }),
        }
    }

    fn apply_blast_world(&mut self, world: &mut World, blast: PendingBlast) {
        let ff_enabled = f3::active_in(&world.units) && f3::friendly_fire_in(&world.units);
        let weapon = self.space_weapon(blast.emitter, blast.weapon_index);
        for fidx in 0..self.fighters.len() {
            if !self.fighters[fidx].alive {
                continue;
            }
            let sphere = self.fighters[fidx].sphere(&self.profiles[self.fighters[fidx].profile_index]);
            let Some(packet) = self.blast_packet(world, &blast, SpaceDamageCategory::Vehicle, sphere, None) else {
                continue;
            };
            let generation = self.fighters[fidx].generation;
            let outcome = self.damage_fighter_with_weapon(
                fidx,
                &packet,
                ff_enabled,
                weapon,
                world,
            );
            self.record_blast(&blast, SpaceImpactTarget::Fighter { index: fidx, generation }, outcome);
        }
        if blast.craft_only {
            return;
        }
        for soldier in self.soldier_cache.iter().copied() {
            soldier_blast(world, soldier, &blast, ff_enabled, weapon);
        }
        for att_idx in 0..self.buildings.len() {
            let bidx = self.buildings[att_idx].building_index;
            let Some(facts) = building_core(world, bidx) else {
                continue;
            };
            if !facts.alive || !facts.collidable || facts.max_health <= 0.0 {
                continue;
            }
            let att = &self.buildings[att_idx];
            let Some(packet) = self.blast_packet(world, &blast, att.damage_category, att.blast_sphere(), att.active_body(&facts)) else {
                continue;
            };
            let outcome = self.damage_building_world(world, bidx, &packet);
            self.record_blast(&blast, SpaceImpactTarget::Building { index: bidx }, outcome);
        }
    }

    /// Splash that did something is an impact; splash a target shrugged off is not.
    fn record_blast(&mut self, blast: &PendingBlast, target: SpaceImpactTarget, outcome: SpaceDamageOutcome) {
        if outcome.hull_loss > 0.0 || outcome.shield_loss > 0.0 || outcome.destroyed {
            self.record_impact(SpaceImpact {
                cause: if blast.explosion { SpaceImpactCause::Explosion } else { SpaceImpactCause::Splash },
                emitter: blast.emitter,
                team: blast.attacker_team,
                target,
                hull_loss: outcome.hull_loss,
                shield_loss: outcome.shield_loss,
                destroyed: outcome.destroyed,
            });
        }
    }

    fn lose_destroyed_crew(
        &mut self,
        world: &mut World,
        index: usize,
        attacker: Attacker,
        weapon: Option<crate::units::infantry::contact::Weapon>,
    ) {
        let profile_index = self.fighters[index].profile_index;
        let f = &mut self.fighters[index];
        let generation = f.generation;
        let vacuum = flight::PROVISIONAL_SPACE_EJECT_KILLS_PILOT && f.state != SpaceFlightState::Landed
            && self.bounds.landing_zone_at(f.position).is_none();
        let crew = [
            f.pilot.take(),
            f.gunners[0].take(),
            f.gunners[1].take(),
            f.gunners[2].take(),
            f.gunners[3].take(),
            f.gunners[4].take(),
        ];
        for (seat, occupant) in crew.into_iter().enumerate() {
            let Some(occupant) = occupant else { continue };
            let exposed = self.profiles[profile_index].pilot_exposed(seat as u8);
            let victim = living_occupant(world, occupant.owner);
            kill_occupant(world, occupant, attacker, weapon);
            if !exposed {
                if let Some(unit) = victim {
                    // The released rule keeps a destroyed crew out of sight in
                    // every replicated snapshot; the list below is the space
                    // frame's own, for drawing.
                    if f3::active_in(&world.units) {
                        f3::hide_destroyed_crew_in(world, unit);
                    }
                    if let Some(u) = world.sim.store.unit.get(unit) {
                        let key = (unit.slot, u.generation as u32);
                        if !self.hidden_dead_crew.contains(&key) {
                            if self.hidden_dead_crew.len() == self.hidden_dead_crew.capacity() {
                                self.hidden_dead_crew.remove(0);
                            }
                            self.hidden_dead_crew.push(key);
                        }
                    }
                }
            }
            if vacuum {
                self.push_event(SpaceEvent::PilotEjected {
                    fighter: index, generation, pilot_unit: occupant.owner, killed_in_vacuum: true,
                });
            }
        }
    }

    /// Forgets destroyed cockpit crew once their body is gone or their slot
    /// holds another life.
    fn prune_hidden_dead_crew(&mut self, world: &World) {
        self.hidden_dead_crew.retain(|&(slot, life)| {
            world.sim.store.unit.reference(slot).and_then(|r| world.sim.store.unit.get(r)).is_some_and(|u| {
                !u.removed && u.generation as u32 == life && (u.dead || u.combat.dead)
            })
        });
    }

    /// Writes `(unit_slot, generation)` for every soldier currently concealed
    /// inside an enclosed space cockpit (plus destroyed cockpit crew awaiting despawn).
    pub fn hidden_crew_units(&self, world: &World, out: &mut Vec<(u32, u32)>) {
        out.clear();
        for f in self.fighters.iter().filter(|f| f.alive && f.occupied()) {
            let profile = &self.profiles[f.profile_index];
            for (seat, crew) in std::iter::once(f.pilot).chain(f.gunners).enumerate() {
                if profile.pilot_exposed(seat as u8) {
                    continue;
                }
                if let Some(p) = crew {
                    if let Some(snap) = world.sim.store.owner_snapshot.get(p.owner) {
                        out.push((snap.source_unit.slot, snap.generation as u32));
                    }
                }
            }
        }
        for &(slot, gen_id) in &self.hidden_dead_crew {
            if let Some(r) = world.sim.store.unit.reference(slot) {
                if world
                    .sim
                    .store
                    .unit
                    .get(r)
                    .is_some_and(|u| !u.removed && u.generation as u32 == gen_id && (u.dead || u.combat.dead))
                    && !out.contains(&(slot, gen_id))
                {
                    out.push((slot, gen_id));
                }
            }
        }
    }

    /// Applies damage to starfighter `fighter_id` obeying unified friendly-fire
    /// policy and emits `FighterDestroyed` on hull loss to zero.
    pub fn damage_fighter_inner(
        &mut self,
        fighter_id: usize,
        packet: &SpaceDamagePacket,
        friendly_fire: bool,
        world: &mut World,
    ) -> SpaceDamageOutcome {
        self.damage_fighter_with_weapon(fighter_id, packet, friendly_fire, None, world)
    }

    fn damage_fighter_with_weapon(
        &mut self,
        fighter_id: usize,
        packet: &SpaceDamagePacket,
        friendly_fire: bool,
        weapon: Option<crate::units::infantry::contact::Weapon>,
        world: &mut World,
    ) -> SpaceDamageOutcome {
        let Some(packet) = packet.credited(world) else { return SpaceDamageOutcome::default(); };
        let Some(f) = self.fighters.get_mut(fighter_id) else {
            return SpaceDamageOutcome::default();
        };
        if !f.alive {
            return SpaceDamageOutcome::default();
        }
        let target_is_human = f.pilot.is_some_and(|p| p.is_human);
        let team_scale = friendly_fire_scale(
            packet.attacker_team,
            packet.attacker_is_ai,
            f.team,
            target_is_human,
            friendly_fire,
        );
        if team_scale <= 0.0 {
            return SpaceDamageOutcome::default();
        }
        let scaled = SpaceDamagePacket {
            raw_damage: packet.raw_damage * team_scale,
            ..packet
        };
        let mut zero_shield = 0.0;
        let outcome = apply_shield_and_hull_damage(
            &mut zero_shield,
            &mut f.health,
            f.max_health,
            0.0,
            SpaceDamageCategory::Vehicle,
            &scaled,
        );
        if outcome.destroyed {
            let team = f.team;
            let profile_idx = f.profile_index;
            f.alive = false;
            f.health = 0.0;
            f.velocity = [0.0; 3];
            f.airspeed = 0.0;
            f.boosting = false;
            f.trick = SpaceTrick::None;
            f.mobile_spawn_active = false;
            f.sync_collision_body(
                &self.profiles[profile_idx],
                &mut world.collision,
                self.collision_world,
                world.movement.flags_mut(),
            );
            if self.fighters[fighter_id].occupied() {
                let credit = world.mission_credit(resolve_attacker(packet.attacker_unit));
                if let (Some(credit), Some(events)) = (credit, world.battle.rule_events.as_mut().filter(|q| q.mission_events())) {
                    // A flyer on this fleet uses the ordinary occupied-aircraft award.
                    // Team and character come from the attacker's retained launch life.
                    let kind = crate::battle::rules::awards::Destroyed::OccupiedVehicle {
                        victim_kind: self.profiles[profile_idx].mission_aircraft_kind(),
                        killer_kind: self.fighters.iter().find(|other| other.alive && packet.attacker_unit.is_some_and(|owner|
                            std::iter::once(other.pilot).chain(other.gunners).flatten().any(|p| p.owner == owner)))
                            .map_or(0, |other| self.profiles[other.profile_index].mission_aircraft_kind()),
                    };
                    events.push(crate::battle::rules::events::Event::MissionFlyerKilled {
                        slot: fighter_id, generation: self.fighters[fighter_id].generation, team, kind, credit,
                    });
                }
            }
            self.lose_destroyed_crew(world, fighter_id, resolve_attacker(packet.attacker_unit), weapon);
            self.push_event(SpaceEvent::FighterDestroyed {
                fighter: fighter_id,
                    generation: self.fighters[fighter_id].generation,
                team,
                attacker_unit: packet.attacker_unit,
            });
        }
        outcome
    }

    /// Shows `meets` the bodies of every craft's hull that stop it.
    /// Where a person getting out of craft `idx` stands
    /// ([`SpaceFighter::dismount_on_deck`]), the hulls shown to soldiers for the
    /// search and the earlier view put back. For ejection, use the position
    /// at which the pilot left, before the craft moved on.
    fn exit_point(&mut self, collision: &mut CollisionOwner, idx: usize, airborne_from: Option<[f64; 3]>) -> Option<[f64; 3]> {
        self.exit_point_where(collision, idx, airborne_from, |_, _, _| true)
    }

    /// [`Self::exit_point`], passing over a side whose place `free` refuses.
    fn exit_point_where(&mut self, collision: &mut CollisionOwner, idx: usize, airborne_from: Option<[f64; 3]>,
        free: impl Fn(&Self, &crate::collision::State, [f64; 3]) -> bool) -> Option<[f64; 3]> {
        let prev = self.shown_hulls;
        if prev != HullMeets::Soldiers {
            self.show_hulls(collision, HullMeets::Soldiers);
        }
        let f = &self.fighters[idx];
        let out = f.dismount_on_deck_where(&self.profiles[f.profile_index], &self.bounds, collision, self.collision_world, airborne_from,
            |state, at| free(self, state, at));
        if prev != HullMeets::Soldiers {
            self.show_hulls(collision, prev);
        }
        out
    }

    /// Where a person goes who must leave craft `idx` though no side is clear
    /// (a bot put out of its seat, an eject): on the hull's top, never in it.
    fn hull_top(&self, idx: usize, airborne_from: Option<[f64; 3]>) -> [f64; 3] {
        let f = &self.fighters[idx];
        let top = self.profiles[f.profile_index].contact_bounds_max[1];
        let [x, y, z] = airborne_from.unwrap_or(f.position);
        [x, y + top + EXIT_HULL_TOP_PAD, z]
    }

    /// Nobody stays closed in the hull of a craft that stands landed, however he came to be there
    /// (it landed on him, was made round him, or he got in): he is put where a person getting out
    /// of it stands, never inside this craft or one beside it. Classic leaves him.
    fn free_enclosed_soldiers(&mut self, world: &mut World) {
        if !self.drawn_hulls {
            return;
        }
        for idx in 0..self.fighters.len() {
            if !self.fighters[idx].alive || self.fighters[idx].state != SpaceFlightState::Landed {
                continue;
            }
            for i in 0..self.soldier_cache.len() {
                let f = &self.fighters[idx];
                let SpaceSoldierTarget { unit, life, position, center, .. } = self.soldier_cache[i];
                // His middle as he stands, crouches or lies. A shape not yet moved with him counts as upright.
                let middle = Some(center[1] - position[1]).filter(|h| (0.0..=flight::PLACE_SOLDIER_HEIGHT).contains(h))
                    .unwrap_or(flight::EXIT_CHEST_HEIGHT);
                if !f.encloses(&self.profiles[f.profile_index], &world.collision.state, position, middle) {
                    continue;
                }
                let exit = self.exit_point_where(&mut world.collision, idx, None, |space, state, at| space.encloser(state, at, middle).is_none())
                    .unwrap_or_else(|| self.open_top(&world.collision.state, idx, middle));
                match world.sim.store.unit.get_mut(unit).filter(|u| u.alive && u.generation == life).map(|u| &mut u.soldier) {
                    Some(UnitBody::Soldier(s)) => place_rider(s, exit, [0.0; 3]),
                    Some(UnitBody::Droideka(d)) => {
                        (d.previous, d.position, d.settled, d.velocity) = (exit, exit, exit, [0.0; 3]);
                    }
                    None => continue,
                }
                let target = &mut self.soldier_cache[i];
                target.center = std::array::from_fn(|k| center[k] + exit[k] - position[k]);
                (target.position, target.velocity) = (exit, [0.0; 3]);
            }
        }
    }

    /// The craft that stands landed and closes in a soldier with his feet at `at`, as he holds
    /// himself (`middle`) or upright.
    fn encloser(&self, state: &crate::collision::State, at: [f64; 3], middle: f64) -> Option<usize> {
        self.fighters.iter().position(|f| f.alive && f.state == SpaceFlightState::Landed
            && [middle, flight::EXIT_CHEST_HEIGHT].iter().any(|m| f.encloses(&self.profiles[f.profile_index], state, at, *m)))
    }

    /// [`Self::hull_top`], over every craft that would close him in there. Each step clears one
    /// craft for good, so it ends, and nobody is closed in where it ends.
    fn open_top(&self, state: &crate::collision::State, idx: usize, middle: f64) -> [f64; 3] {
        let mut at = self.hull_top(idx, None);
        while let Some(over) = self.encloser(state, at, middle) {
            let f = &self.fighters[over];
            at[1] = f.clear_height(&self.profiles[f.profile_index]);
        }
        at
    }

    /// What the simulation takes from the craft rigs, as one word: each craft's drawn hull and the
    /// height it rests at. The gameplay fingerprint leaves the rigs out, so a recording that is
    /// simulated again keeps this with it.
    fn craft_rigs_digest(&self, collision: &crate::collision::State) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for profile in &self.profiles {
            hash.update(profile.side.as_bytes());
            hash.update(b"/");
            hash.update(profile.class_name.as_bytes());
            hash.update(profile.rest_height().to_le_bytes());
            let Some(tree) = profile.parked_hull.and_then(|hull| collision.trees.get(hull.tree as usize)) else { continue };
            for &i in &tree.index {
                let corner = match &collision.positions[tree.positions] {
                    crate::collision::Corners::F32(p) => crate::collision::Corner::corner(p.as_slice(), i as usize),
                    crate::collision::Corners::F64(p) => crate::collision::Corner::corner(p.as_slice(), i as usize),
                };
                for v in corner {
                    hash.update(v.to_le_bytes());
                }
            }
        }
        format!("{:x}", hash.finalize())
    }

    /// Every craft's body where the craft is and with the hull of its state, the view shown kept.
    pub(crate) fn sync_craft_bodies(&mut self, collision: &mut CollisionOwner, flags: &mut [u8]) {
        for f in &self.fighters {
            f.sync_collision_body(&self.profiles[f.profile_index], collision, self.collision_world, flags);
        }
        self.show_hulls(collision, self.shown_hulls);
    }

    fn show_hulls(&mut self, collision: &mut CollisionOwner, meets: HullMeets) {
        for f in &self.fighters {
            f.show_hull(&self.profiles[f.profile_index], collision, meets);
        }
        self.shown_hulls = meets;
    }

    /// Authoritative fixed-timestep step inside a live `World` (single-owner
    /// canonical `f3_props` integration, zero per-tick allocations).
    fn step_in_world(&mut self, world: &mut World, dt: f64) {
        self.tick = self.tick.saturating_add(1);
        if let Some(obs) = &mut self.ordnance.observations { obs.advance_tick(self.tick); }
        self.elapsed_s = (self.tick as f64) * SPACE_FIXED_DT;
        self.events.clear();
        self.events_overflowed = false;
        self.dropped_events = 0;
        self.impacts.clear();
        self.impacts_dropped = 0;

        let f3_active = f3::active_in(&world.units);
        let ff_enabled = f3_active && f3::friendly_fire_in(&world.units);

        // 2. Advance animated world geometry (orbiting frigates + children) on
        //    integer tick count and mirror live matrices onto canonical `f3_props`.
        self.world_anims.step(dt, &mut world.collision.state);
        for att in &mut self.buildings {
            if let Some(aidx) = att.animated_index {
                if let Some(anim_obj) = self.world_anims.objects.get(aidx) {
                    att.update_from_matrix(anim_obj.live_matrix);
                    if f3_active {
                        f3_props::set_building_matrix_in(
                            world,
                            att.building_index,
                            anim_obj.live_matrix,
                        );
                    }
                }
            }
        }

        // 3. Detect canonical `f3_props` respawns and infantry-driven kills.
        if f3_active {
            for att_idx in 0..self.buildings.len() {
                let bidx = self.buildings[att_idx].building_index;
                let Some(facts) = building_core(world, bidx) else {
                    continue;
                };
                let life = f3_props::owner_in(world, bidx).life;
                let last = self.buildings[att_idx].last_life;
                if last.is_some() && self.buildings[att_idx].last_alive && !facts.alive {
                    self.push_event(SpaceEvent::BuildingDestroyed {
                        building: bidx,
                        life,
                        team: facts.team,
                        attacker_unit: None,
                    });
                    if let Some(exp) = self.buildings[att_idx].death_explosion {
                        if exp.hurts() {
                            self.blast_queue.push(PendingBlast {
                                position: self.buildings[att_idx].center,
                                blast: exp,
                                attacker_unit: None,
                                attacker_team: 0,
                                attacker_is_ai: true,
                                emitter: Some(combat::EmittingBody::Building { index: bidx, life }),
                                weapon_index: 0,
                                explosion: true,
                                craft_only: false,
                            });
                        }
                    }
                }
                if last.is_some_and(|seen| seen != life) && facts.alive {
                    f3_props::restore_shield_after_rebuild(&mut world.units, bidx);
                    self.push_event(SpaceEvent::BuildingRespawned {
                        building: bidx,
                        life,
                        team: facts.team,
                    });
                }
                if !facts.alive {
                    if let Some(ref mut chair) = self.buildings[att_idx].terminal { chair.seat_player(None); }
                    if let Some(ref mut t) = self.buildings[att_idx].turret {
                        t.remote_operator = None;
                        t.pending_remote_fire = false;
                    }
                }
                self.buildings[att_idx].last_life = Some(life);
                self.buildings[att_idx].last_alive = facts.alive;
            }
        }

        // 4. Step indestructible interior proximity doors (no health pool).
        for didx in 0..self.doors.len() {
            let mut changed: Option<(bool, bool)> = None;
            {
                let door = &mut self.doors[didx];
                let was_blocked = door.passage_blocked();
                door.previous_fraction = door.open_fraction;
                door.prev_door_open = door.door_open;
                let want_open = if door.locked {
                    false
                } else {
                    let r2 = door.door_trigger_radius * door.door_trigger_radius;
                    self.soldier_cache.iter().any(|s| {
                        let dx = s.position[0] - door.trigger_position[0];
                        let dy = s.position[1] - door.trigger_position[1];
                        let dz = s.position[2] - door.trigger_position[2];
                        dx * dx + dy * dy + dz * dz <= r2
                    })
                };
                door.advance(want_open, dt);
                if was_blocked != door.passage_blocked() {
                    door.sync_collision(
                        &mut world.collision,
                        self.collision_world,
                        world.movement.flags_mut(),
                    );
                }
                if want_open != door.door_open {
                    door.door_open = want_open;
                    changed = Some((door.door_open, door.locked));
                }
            }
            if let Some((open, locked)) = changed {
                self.push_event(SpaceEvent::DoorChanged {
                    door: didx,
                    open,
                    locked,
                });
            }
        }

        // 5. Populate pre-allocated lock-on candidate list from live fighters
        //    and canonical `f3_props` buildings with `lock_on_enabled == true`.
        self.lock_candidates.clear();
        for f in &self.fighters {
            if !f.alive || self.lock_candidates.len() >= self.lock_candidates.capacity() {
                continue;
            }
            self.lock_candidates.push(LockCandidate {
                kind: SpaceLockTargetKind::Fighter,
                index: f.id,
                generation: u64::from(f.generation),
                team: f.team,
                alive: f.alive,
                position: f.position,
                kernel_body: f.kernel_body,
            });
        }
        if f3_active {
            for att in &self.buildings {
                if self.lock_candidates.len() >= self.lock_candidates.capacity() {
                    break;
                }
                if !att.lock_on_enabled {
                    continue;
                }
                let Some(facts) = building_core(world, att.building_index) else {
                    continue;
                };
                if !facts.alive || facts.team == 0 {
                    continue;
                }
                self.lock_candidates.push(LockCandidate {
                    kind: SpaceLockTargetKind::Object,
                    index: att.building_index,
                    generation: targeting::object_life(f3_props::owner_in(world,att.building_index).life).into(),
                    team: facts.team,
                    alive: facts.alive,
                    position: att.center,
                    kernel_body: att.active_body(&facts),
                });
            }
        }

        // 6. Step starfighters (flight physics, wingtip sweeps, per-weapon
        //    lock-on, spread/barrage/auto-aim firing).
        for idx in 0..self.fighters.len() {
            let profile_idx = self.fighters[idx].profile_index;
            let pad_idx = self.fighters[idx].pad_index;
            let (contacts_before, health_before) = (self.fighters[idx].contacts, self.fighters[idx].health);
            // Its hull sweeps meet the other craft's bodies for craft.
            let sweeps = self.fighters[idx].alive && (self.fighters[idx].state != SpaceFlightState::Landed || self.fighters[idx].pilot.is_some());
            if sweeps {
                self.show_hulls(&mut world.collision, HullMeets::Craft);
            }
            let airborne_from = (self.fighters[idx].state != SpaceFlightState::Landed).then_some(self.fighters[idx].position);
            let notice = self.fighters[idx].step_tick_with_motion(
                dt,
                &self.profiles[profile_idx],
                &self.pads[pad_idx],
                &self.bounds,
                &mut world.collision,
                self.collision_world,
                world.movement.flags_mut(),
                &self.world_anims,
            );
            if sweeps {
                self.show_hulls(&mut world.collision, HullMeets::Shots);
            }
            if notice.took_off {
                self.push_event(SpaceEvent::FighterTakeoff {
                    fighter: idx,
                    generation: self.fighters[idx].generation,
                    pilot_unit: self.fighters[idx].pilot.map(|p| p.owner),
                });
            }
            if let Some(zone) = notice.landed_zone {
                self.push_event(SpaceEvent::FighterLanded {
                    fighter: idx,
                    generation: self.fighters[idx].generation,
                    pilot_unit: self.fighters[idx].pilot.map(|p| p.owner),
                    zone,
                });
            }
            if let Some(pilot) = notice.dismounted_pilot {
                if !notice.destroyed {
                    self.pilots.relieve_pilot(world, &mut self.fighters[idx], &self.bounds, &self.profiles[profile_idx]);
                }
                if let Some(r) = crate::combat::owners::resolve(&world.sim.store, pilot.owner) {
                    let exit = self.exit_point(&mut world.collision, idx, airborne_from).unwrap_or_else(|| self.hull_top(idx, airborne_from));
                    if let Some(u) = world.sim.store.unit.get_mut(r) {
                        if let UnitBody::Soldier(body) = &mut u.soldier { place_rider(body, exit, [0.0;3]); }
                    }
                }
                self.push_event(SpaceEvent::PilotEjected {
                    fighter: idx,
                    generation: self.fighters[idx].generation,
                    pilot_unit: pilot.owner,
                    killed_in_vacuum: false,
                });
            }
            if notice.destroyed {
                let f = &self.fighters[idx];
                let cause = if f.contacts != contacts_before { SpaceImpactCause::Contact { body: f.contact_body } } else { SpaceImpactCause::Flight };
                let impact = SpaceImpact {
                    cause,
                    emitter: None,
                    team: f.team,
                    target: SpaceImpactTarget::Fighter { index: idx, generation: f.generation },
                    hull_loss: health_before,
                    shield_loss: 0.0,
                    destroyed: true,
                };
                self.record_impact(impact);
                self.lose_destroyed_crew(world, idx, Attacker::Null, None);
                self.push_event(SpaceEvent::FighterDestroyed {
                    fighter: idx,
                    generation: self.fighters[idx].generation,
                    team: self.fighters[idx].team,
                    attacker_unit: None,
                });
                continue;
            }

            if self.fighters[idx].alive && self.fighters[idx].occupied() {
                let pos = self.fighters[idx].position;
                let body = self.fighters[idx].kernel_body;
                let weapon_limit = self.profiles[profile_idx]
                    .weapons
                    .len()
                    .min(self.fighters[idx].weapons.len())
                    .min(self.fighters[idx].weapon_locks.len());
                for widx in 0..weapon_limit {
                    let specs = &self.profiles[profile_idx].weapons;
                    let spec = &specs[widx];
                    let seat = spec.seat;
                    let input = self.fighters[idx].seat_input(seat);
                    let (selected, held) = self.fighters[idx].weapon_trigger(specs, widx);
                    let fwd = if seat == 0 { self.fighters[idx].forward() }
                        else { input.aim.unwrap_or_else(|| self.fighters[idx].forward()) };
                    // Flight has already idled every gun in a hangar, including
                    // a gunner's delayed salvos.
                    if !notice.weapons_enabled {
                        continue;
                    }
                    let unmanned = self.fighters[idx].occupant(seat).is_none();
                    let gun = &mut self.fighters[idx].weapons[widx];
                    if unmanned || !selected || (!held && gun.clock.salvos == 0 && !gun.trigger_was_held) {
                        gun.trigger_was_held = false;
                        gun.clock.idle(dt);
                        continue;
                    }
                    let ray = Ray { ox: pos[0], oy: pos[1], oz: pos[2], dx: fwd[0], dy: fwd[1], dz: fwd[2] };
                    let aim_range = PROVISIONAL_RETICLE_RANGE;
                    let dist = world.collision.ray_hit(self.collision_world as u32, ray, aim_range, body.map_or(-1, |i| i as i32))
                        .filter(|(code, _)| *code != MISS).map_or(aim_range, |(_, hit)| hit.distance);
                    let reticle = std::array::from_fn(|axis| pos[axis] + fwd[axis] * dist);
                    // The 2005 game's AutoAimSize only picks a player's HUD target: no shot
                    // is pulled toward a craft, a bot's or a player's. Enhanced keeps the pull
                    // for people only, as an aim assist.
                    let seat = self.profiles[profile_idx].weapons[widx].seat;
                    let assisted = self.fighters[idx].occupant(seat).is_some_and(|p| p.is_human)
                        && world.ai.battle().is_some_and(|b| b.combat.enhanced.is_some());
                    let pull: &[LockCandidate] = if assisted { &self.lock_candidates } else { &[] };
                    let (emitted, origin, direction) = try_fire_fighter_weapon(&mut self.fighters[idx], &self.profiles[profile_idx],
                        widx, dt, held, input.boost, reticle, pull, &mut self.rng, &mut self.ordnance);
                    if emitted > 0 {
                        if let Some(pilot) = self.fighters[idx].occupant(seat) {
                            if let Some(u) = crate::combat::owners::resolve(&world.sim.store, pilot.owner) {
                                crate::units::f3::end_spawn_on_attack_in(&mut world.units, u.slot, pilot.is_human);
                            }
                        }
                        self.push_event(SpaceEvent::WeaponFired {
                            fighter: Some(idx),
                            source_life: f64::from(self.fighters[idx].generation),
                            building: None,
                            weapon_index: widx as u8,
                            origin,
                            direction,
                            count: emitted,
                        });
                    }
                }
                // Between shots every weapon works on its lock.
                self.step_locks(idx, weapon_limit, notice.weapons_enabled, dt, &mut world.collision);
            }
        }

        // 7. Step hangar vehicle spawner pads (Enhanced: a ready craft waits a moment for a player's soldier
        //    to step out of its place).
        let enhanced = crate::battle::f4_tail::enhanced(&world.battle);
        step_vehicle_pads(
            dt,
            &mut self.pads,
            &mut self.fighters,
            &self.profiles,
            &self.bounds,
            &mut world.collision,
            self.collision_world,
            world.movement.flags_mut(),
            &self.soldier_cache,
            enhanced,
        );
        self.free_enclosed_soldiers(world);

        // The bots' aim error: every occupied craft's sphere of miss and the
        // direction each gun a bot works strays in, before the guns aim.
        let opposing = |team: i32| {
            world.ai.battle().map_or(aim::RELEASED_MEDIUM_SKILL, |b| b.settings.difficulty.borrow().opposing_skill(f64::from(team)))
        };
        let skills = [opposing(1), opposing(2)];
        let skill_of = |team: i32| if team == 2 { skills[1] } else { skills[0] };
        for (f, sphere) in self.fighters.iter().zip(self.craft_spheres.iter_mut()) {
            aim::step_craft_sphere(sphere, f, &self.profiles[f.profile_index], skill_of(f.team), dt, &mut self.rng);
        }
        for (att, sphere) in self.buildings.iter().zip(self.gun_spheres.iter_mut()) {
            let worked = att.turret.as_ref().is_some_and(|t| match t.pilot_type {
                SpaceTurretPilotType::SelfPiloted => true,
                SpaceTurretPilotType::Remote => t.remote_operator.is_some_and(|o| !o.is_human),
                SpaceTurretPilotType::Player => false,
            }) && building_core(world, att.building_index).is_some_and(|b| b.alive);
            aim::step_gun_sphere(sphere, worked, 0.0, dt, &mut self.rng);
        }
        for (f, seats) in self.fighters.iter().zip(self.seat_spheres.iter_mut()) {
            for (gunner, sphere) in f.gunners.iter().zip(seats.iter_mut()) {
                let worked = f.alive && gunner.is_some_and(|g| !g.is_human);
                aim::step_gun_sphere(sphere, worked, 0.0, dt, &mut self.rng);
            }
        }

        // 8. Step self-piloted auto-turrets (with LOS + velocity lead + warm-up)
        //    and manned remote turrets, reading canonical `f3_props` alive/team.
        if f3_active {
            let enhanced = pilots::enhanced(world);
            if enhanced {
                self.guns_on_craft.fill(0);
            }
            for att_idx in 0..self.buildings.len() {
                let Some(pilot_type) = self.buildings[att_idx].turret.as_ref().map(|t| t.pilot_type)
                else {
                    continue;
                };
                let bidx = self.buildings[att_idx].building_index;
                let Some(facts) = building_core(world, bidx) else {
                    continue;
                };
                if !facts.alive {
                    continue;
                }
                let emitter = Some(combat::EmittingBody::Building { index:bidx, life:f3_props::owner_in(world,bidx).life });
                let t_pos = self.buildings[att_idx].center;
                let t_matrix = self.buildings[att_idx].matrix;
                let t_team = facts.team;
                let t_body = self.buildings[att_idx].active_body(&facts);
                let muzzle_standoff = self.buildings[att_idx].radius + PROVISIONAL_TURRET_MUZZLE_PAD;

                match pilot_type {
                    SpaceTurretPilotType::SelfPiloted => {
                        if let Some(ref mut t) = self.buildings[att_idx].turret {
                            t.prev_yaw = t.yaw;
                            t.prev_pitch = t.pitch;
                        }
                        if t_team == 0 {
                            continue;
                        }
                        let (filter, lead_speed, bubble) = {
                            let t = self.buildings[att_idx].turret.as_ref().unwrap();
                            (t.filter, t.weapon.round_speed(), t.weapon.ai_bubble)
                        };
                        let min_sq = filter.min_range * filter.min_range;
                        let max_sq = filter.max_range * filter.max_range;
                        struct TurretAimTarget {
                            pos: [f64; 3],
                            vel: [f64; 3],
                            dist_sq: f64,
                            craft: Option<usize>,
                            soldier: Option<(f64, bool)>,
                        }
                        let mut best: Option<TurretAimTarget> = None;

                        if filter.target_vehicle {
                            for f in &self.fighters {
                                if !f.alive || f.team == 0 || f.team == t_team
                                    || (enhanced && self.guns_on_craft[f.id] >= ENHANCED_GUNS_PER_FIGHTER) {
                                    continue;
                                }
                                let dsq = dist_sq(t_pos, f.position);
                                if dsq >= min_sq
                                    && dsq <= max_sq
                                    && best.as_ref().is_none_or(|b| dsq < b.dist_sq)
                                    && has_turret_los(
                                        t_pos,
                                        f.position,
                                        t_body,
                                        f.kernel_body,
                                        &mut world.collision,
                                        self.collision_world,
                                    )
                                {
                                    best = Some(TurretAimTarget {
                                        pos: f.position,
                                        vel: f.velocity,
                                        dist_sq: dsq,
                                        craft: Some(f.id),
                                        soldier: None,
                                    });
                                }
                            }
                        }
                        if filter.target_person {
                            for s in &self.soldier_cache {
                                if s.team == 0 || s.team == t_team {
                                    continue;
                                }
                                let aim_pos = s.center;
                                let dsq = dist_sq(t_pos, aim_pos);
                                if dsq >= min_sq
                                    && dsq <= max_sq
                                    && best.as_ref().is_none_or(|b| dsq < b.dist_sq)
                                    && has_turret_los(
                                        t_pos,
                                        aim_pos,
                                        t_body,
                                        None,
                                        &mut world.collision,
                                        self.collision_world,
                                    )
                                {
                                    best = Some(TurretAimTarget {
                                        pos: aim_pos,
                                        vel: s.velocity,
                                        dist_sq: dsq,
                                        craft: None,
                                        soldier: Some((s.aim_miss_radius, s.is_human)),
                                    });
                                }
                            }
                        }
                        if filter.target_building {
                            for other in &self.buildings {
                                if other.building_index == bidx || !other.lock_on_enabled {
                                    continue;
                                }
                                let Some(of) = building_core(world, other.building_index) else {
                                    continue;
                                };
                                if !of.alive || of.team == 0 || of.team == t_team {
                                    continue;
                                }
                                let dsq = dist_sq(t_pos, other.center);
                                let obody = other.active_body(&of);
                                if dsq >= min_sq
                                    && dsq <= max_sq
                                    && best.as_ref().is_none_or(|b| dsq < b.dist_sq)
                                    && has_turret_los(
                                        t_pos,
                                        other.center,
                                        t_body,
                                        obody,
                                        &mut world.collision,
                                        self.collision_world,
                                    )
                                {
                                    best = Some(TurretAimTarget {
                                        pos: other.center,
                                        vel: [0.0; 3],
                                        dist_sq: dsq,
                                        craft: None,
                                        soldier: None,
                                    });
                                }
                            }
                        }

                        if let Some(target) = best {
                            let target_pos = target.pos;
                            let target_vel = target.vel;
                            // A craft or soldier is aimed at off its lead point by its sphere of miss.
                            // Enhanced: a gun tracking a craft that crosses its view fast misses wider.
                            let tracking = if enhanced { aim::enhanced_tracking_share(t_pos, target_pos, target_vel) } else { 1.0 };
                            let aim_point = target.craft.and_then(|i| {
                                let lead = lead_target_point(t_pos, target_pos, target_vel, lead_speed)?;
                                let f = &self.fighters[i];
                                let flying = aim::craft_flying(f);
                                let ceiling = if flying { 0.0 } else { aim::offset_ceiling(&mut self.rng) };
                                Some(aim::miss_point(t_pos, lead, self.gun_spheres[att_idx].dir, self.craft_spheres[i].radius * tracking,
                                    aim::human_aboard(f), flying, ceiling, bubble))
                            }).or_else(|| {
                                let (radius, is_human) = target.soldier?;
                                if !(radius > 0.0) {
                                    return None;
                                }
                                let lead = lead_target_point(t_pos, target_pos, target_vel, lead_speed)?;
                                let ceiling = aim::offset_ceiling(&mut self.rng);
                                let radius = if enhanced && !is_human { radius * aim::ENHANCED_BOARDER_SHARE } else { radius };
                                Some(aim::miss_point(t_pos, lead, self.gun_spheres[att_idx].dir, radius,
                                    is_human, false, ceiling, bubble))
                            }).or_else(|| lead_target_point(t_pos, target_pos, target_vel, lead_speed));
                            let to_aim = aim_point.map(|p| [p[0] - t_pos[0], p[1] - t_pos[1], p[2] - t_pos[2]]);
                            let dir = to_aim.and_then(|d| {
                                let len = v8math::hypot3(d[0], d[1], d[2]);
                                (len > 1e-6).then(|| [d[0] / len, d[1] / len, d[2] / len])
                            }).or_else(|| lead_target_direction(t_pos, target_pos, target_vel, lead_speed));
                            if let Some(dir) = dir {
                                let to_aim = to_aim.unwrap_or_else(|| [target_pos[0] - t_pos[0], target_pos[1] - t_pos[1], target_pos[2] - t_pos[2]]);
                                let fallback_muzzle = [
                                    t_pos[0] + dir[0] * muzzle_standoff,
                                    t_pos[1] + dir[1] * muzzle_standoff,
                                    t_pos[2] + dir[2] * muzzle_standoff,
                                ];
                                let fired_info = if let Some(ref mut turret) = self.buildings[att_idx].turret {
                                    let (_, fire_dir) =
                                        aim_turret_toward(turret, &t_matrix, dir, dt);
                                    let aligned = objects::turret_fire_aligned(fire_dir, to_aim, target.craft.is_some());
                                    if let Some(id) = target.craft.filter(|_| enhanced && aligned) {
                                        let f = &self.fighters[id];
                                        if f.state == SpaceFlightState::Flying && !self.profiles[f.profile_index].is_command_flyer {
                                            self.guns_on_craft[id] += 1;
                                        }
                                    }
                                    step_turret_fire(
                                        turret,
                                        &t_matrix,
                                        fallback_muzzle,
                                        fire_dir,
                                        t_team,
                                        t_body,
                                        emitter,
                                        None,
                                        true,
                                        aligned,
                                        dt,
                                        &mut self.rng,
                                        &mut self.ordnance,
                                    )
                                } else {
                                    (0, fallback_muzzle, dir)
                                };
                                if fired_info.0 > 0 {
                                    self.push_event(SpaceEvent::WeaponFired {
                                        fighter: None,
                                        building: Some(bidx),
                                    source_life: f3_props::owner_in(world, bidx).life,
                                        weapon_index: 0,
                                        origin: fired_info.1,
                                        direction: fired_info.2,
                                        count: fired_info.0,
                                    });
                                }
                            }
                        } else if let Some(turret) = self.buildings[att_idx].turret.as_mut() {
                            // Its trigger is up: what is left of a shot goes out the way it points.
                            let dir = objects::barrel_direction(turret, &t_matrix);
                            let muzzle = std::array::from_fn(|k| t_pos[k] + dir[k] * muzzle_standoff);
                            let (count, origin, direction) = step_turret_fire(turret, &t_matrix, muzzle, dir, t_team, t_body,
                                emitter, None, true, false, dt, &mut self.rng, &mut self.ordnance);
                            if count > 0 {
                                self.push_event(SpaceEvent::WeaponFired {
                                    fighter: None,
                                    building: Some(bidx),
                                    source_life: f3_props::owner_in(world, bidx).life,
                                    weapon_index: 0,
                                    origin,
                                    direction,
                                    count,
                                });
                            }
                        }
                    }
                    SpaceTurretPilotType::Remote => {
                        let mut remote_operator = None;
                        let fired_info = if let Some(ref mut turret) = self.buildings[att_idx].turret {
                            turret.prev_yaw = turret.yaw;
                            turret.prev_pitch = turret.pitch;
                            let Some(operator) = turret.remote_operator else {
                                // An empty chair's gun runs on with its trigger up, as the
                                // 2005 game's does: its shot delay and heat go on and its
                                // kick falls. What was left of a salvo is dropped.
                                (turret.clock.salvos, turret.clock.wait) = (0, 0.0);
                                step_turret_fire(turret, &t_matrix, t_pos, [0.0, 0.0, 1.0], t_team, t_body,
                                    emitter, None, true, false, dt, &mut self.rng, &mut self.ordnance);
                                continue;
                            };
                            remote_operator = Some(operator);
                            let aim_dir = turret.pending_remote_aim.unwrap_or([0.0, 0.0, 1.0]);
                            let (_, fire_dir) = aim_turret_toward(turret, &t_matrix, aim_dir, dt);
                            let fallback_muzzle = [
                                t_pos[0] + fire_dir[0] * muzzle_standoff,
                                t_pos[1] + fire_dir[1] * muzzle_standoff,
                                t_pos[2] + fire_dir[2] * muzzle_standoff,
                            ];
                            let trigger = turret.pending_remote_fire;
                            step_turret_fire(
                                turret,
                                &t_matrix,
                                fallback_muzzle,
                                fire_dir,
                                operator.team,
                                t_body,
                                emitter,
                                Some(operator.owner),
                                !operator.is_human,
                                trigger,
                                dt,
                                &mut self.rng,
                                &mut self.ordnance,
                            )
                        } else {
                            (0, t_pos, [0.0, 0.0, 1.0])
                        };
                        if fired_info.0 > 0 {
                            if let Some(operator) = remote_operator {
                                if let Some(u) = crate::combat::owners::resolve(&world.sim.store, operator.owner) {
                                    crate::units::f3::end_spawn_on_attack_in(&mut world.units, u.slot, operator.is_human);
                                }
                            }
                            self.push_event(SpaceEvent::WeaponFired {
                                fighter: None,
                                building: Some(bidx),
                                    source_life: f3_props::owner_in(world, bidx).life,
                                weapon_index: 0,
                                origin: fired_info.1,
                                direction: fired_info.2,
                                count: fired_info.0,
                            });
                        }
                    }
                    SpaceTurretPilotType::Player => {}
                }
            }
        }

        self.step_chair_targets(dt, world);

        // What soldiers' shots did to craft since the last step.
        for i in 0..self.pending_hits.len() {
            let hit = self.pending_hits[i];
            if self.fighters[hit.fighter].generation != hit.generation {
                continue;
            }
            let outcome = self.damage_fighter_inner(hit.fighter, &hit.packet, ff_enabled, world);
            if let Some(mut mark) = hit.blade.filter(|_| outcome.hull_loss > 0.0 || outcome.shield_loss > 0.0) {
                mark.contact.tick = mark.contact.tick.saturating_add(1);
                mark.show(world);
            }
            self.record_impact(SpaceImpact {
                cause: SpaceImpactCause::Round { weapon: 0 },
                emitter: None,
                team: hit.packet.attacker_team,
                target: SpaceImpactTarget::Fighter { index: hit.fighter, generation: hit.generation },
                hull_loss: outcome.hull_loss,
                shield_loss: outcome.shield_loss,
                destroyed: outcome.destroyed,
            });
        }
        self.pending_hits.clear();

        // 9. Step active ordnance (guided rocket pilot steering, homing
        //    missiles, beams, dynamic impact-time falloff, forcefield blocking
        //    for infantry shots, and boarding timebombs).
        for slot_idx in 0..self.ordnance.slots.len() {
            if !self.ordnance.slots[slot_idx].active {
                continue;
            }
            let mut proj = self.ordnance.slots[slot_idx];
            proj.previous_position = proj.position;
            let age_before = proj.age;
            // The last step is as long as the life left.
            let remaining = v8math::max(0.0, proj.life_span - age_before);
            let beam_done = proj.kind == SpaceOrdnanceKind::Beam && (proj.life_span <= 0.0 || remaining <= dt + 1e-9);
            let flown = if beam_done { remaining } else { v8math::min(dt, remaining) };
            proj.age += dt;

            // Live beams stay anchored to their emitting turret or craft across
            // `life_span` and retire immediately if their emitter dies, loses
            // its operator, or enters a region that disables its weapons.
            if proj.kind == SpaceOrdnanceKind::Beam && proj.beam_reanchor {
                let mut alive_emitter = false;
                let range = v8math::hypot3(proj.velocity[0], proj.velocity[1], proj.velocity[2]);
                match proj.emitter {
                    Some(combat::EmittingBody::Building { index, life }) if f3_active => {
                        if let Some(att_idx) = self.building_slot_by_index.get(index).copied().flatten() {
                            let alive = building_core(world, index).is_some_and(|b| b.alive)
                                && f3_props::owner_in(world, index).life == life;
                            if alive {
                                alive_emitter = true;
                                if age_before > 0.0 {
                                    let att = &self.buildings[att_idx];
                                    if let Some(turret) = att.turret.as_ref() {
                                        let dir = objects::barrel_direction(turret, &att.matrix);
                                        let standoff = att.radius + PROVISIONAL_TURRET_MUZZLE_PAD;
                                        let fallback = std::array::from_fn(|k| att.center[k] + dir[k] * standoff);
                                        proj.position = objects::turret_world_muzzle(
                                            turret,
                                            &att.matrix,
                                            usize::from(proj.beam_barrel),
                                            fallback,
                                        );
                                        proj.velocity = dir.map(|v| v * range);
                                    }
                                }
                            }
                        }
                    }
                    Some(combat::EmittingBody::Fighter { index, generation }) => {
                        if let Some(f) = self.fighters.get(index) {
                            let profile = &self.profiles[f.profile_index];
                            let spec = profile.weapons.get(usize::from(proj.weapon_index));
                            if f.generation == generation
                                && f.weapons_enabled(profile, &self.bounds)
                                && spec.is_some_and(|s| f.occupant(s.seat).is_some())
                            {
                                alive_emitter = true;
                                if age_before > 0.0 {
                                    let spec = spec.unwrap();
                                    let dir = if spec.seat == 0 {
                                        f.forward()
                                    } else {
                                        f.seat_input(spec.seat).aim.unwrap_or_else(|| f.forward())
                                    };
                                    proj.position = mounts::world_muzzle(profile, spec, usize::from(proj.beam_barrel),
                                        f.position, f.quaternion, f.bank, dir);
                                    proj.velocity = dir.map(|v| v * range);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if !alive_emitter {
                    proj.active = false;
                    if let Some(obs) = &mut self.ordnance.observations {
                        obs.sample(slot_idx, &proj, None, observations::Contact::default());
                    }
                    self.ordnance.slots[slot_idx] = proj;
                    continue;
                }
            }
            let damage_scale = if proj.kind == SpaceOrdnanceKind::Beam && proj.life_span > 0.0 {
                v8math::min(1.0, flown / proj.life_span)
            } else {
                1.0
            };

            // Boarding timebombs sit in place and detonate on fuse expiry.
            if proj.kind == SpaceOrdnanceKind::TimeBomb {
                if proj.age >= proj.life_span {
                    proj.active = false;
                    self.ordnance.slots[slot_idx] = proj;
                    self.enqueue_projectile_blast(&proj, proj.end_blast(false), proj.position);
                } else {
                    self.ordnance.slots[slot_idx] = proj;
                }
                continue;
            }

            // Live pilot steering for active guided rockets (`GuidedMissile = 1`).
            // One whose pilot has left or died goes up where it is.
            if proj.kind == SpaceOrdnanceKind::GuidedRocket {
                if let Some((fidx, generation, seat)) = proj.guided_pilot_fighter {
                    let pilot = self.fighters.get(fidx).filter(|f| f.alive && f.generation == generation && f.occupant(seat).is_some_and(|p| Some(p.owner) == proj.owner_unit));
                    if pilot.is_none() {
                        proj.active = false;
                        self.ordnance.slots[slot_idx] = proj;
                        self.enqueue_projectile_blast(&proj, proj.end_blast(false), proj.position);
                        continue;
                    }
                    if let Some(f) = pilot {
                        let inp = f.seat_input(seat);
                        let turn = if proj.turn_rate > 0.0 {
                            proj.turn_rate
                        } else {
                            PROVISIONAL_GUIDED_TURN_RATE
                        };
                        steer_guided_rocket(
                            &mut proj.velocity,
                            inp.stick_x,
                            inp.stick_y,
                            inp.boost,
                            proj.guided_cruise_speed,
                            proj.guided_boost_speed,
                            turn,
                            dt,
                        );
                    }
                }
            }

            // Homing missiles / lock-guided ordnance steer toward locked target.
            if proj.lock_kind != SpaceLockTargetKind::None && proj.turn_rate > 0.0 {
                let live_target = match proj.lock_kind {
                    SpaceLockTargetKind::Fighter => self.fighters.get(proj.lock_target).and_then(|f| {
                        (f.alive && u64::from(f.generation) == proj.lock_generation).then(|| f.homing_point())
                    }),
                    SpaceLockTargetKind::Object => {
                        if f3_active {
                            self.building_slot_by_index
                                .get(proj.lock_target)
                                .copied()
                                .flatten()
                                .and_then(|slot| {
                                    let att = &self.buildings[slot];
                                    let facts = building_core(world, att.building_index)?;
                                    (facts.alive && u32::try_from(proj.lock_generation) == Ok(targeting::object_life(f3_props::owner_in(world,att.building_index).life)))
                                        .then_some(att.center)
                                })
                        } else {
                            None
                        }
                    }
                    SpaceLockTargetKind::None => None,
                };
                if let Some(target_pos) = live_target {
                    // A missile turns fully only a second after its launch.
                    steer_homing_velocity(proj.position, &mut proj.velocity, target_pos,
                        proj.turn_rate * v8math::min(1.0, proj.age), dt);
                } else {
                    proj.lock_kind = SpaceLockTargetKind::None;
                }
            }

            if proj.kind == SpaceOrdnanceKind::Missile {
                combat::fly_missile(&mut proj, dt, &mut self.rng);
            }

            if proj.gravity != 0.0 && proj.kind != SpaceOrdnanceKind::Beam {
                proj.velocity[1] -= proj.gravity * flown;
            }

            let step_vec = if proj.kind == SpaceOrdnanceKind::Beam {
                proj.velocity
            } else {
                proj.velocity.map(|v| v * flown)
            };
            let step_len = v8math::hypot3(step_vec[0], step_vec[1], step_vec[2]);
            let mut struck = None;
            if step_len > 1e-6 {
                let dir = step_vec.map(|v| v / step_len);
                let same_life = match proj.emitter {
                    Some(combat::EmittingBody::Fighter { index, generation }) =>
                        self.fighters.get(index).is_some_and(|f| f.generation == generation),
                    Some(combat::EmittingBody::Building { index, life }) =>
                        f3_active && f3_props::owner_in(world, index).life == life,
                    None => true,
                };
                let ignore = proj.ignore_body.filter(|_| same_life);
                let mut ignored = [0u32; MAX_PASSED + 1];
                let mut ignored_count = 0usize;
                if let Some(body) = ignore {
                    ignored[ignored_count] = body;
                    ignored_count += 1;
                }
                struck = self.first_struck(world, &proj, proj.position, dir, step_len, &ignored[..ignored_count], &[]);
                // A beam that passes through hurts each craft and soldier on
                // its way and ends at the first thing that is neither.
                if proj.pass_through {
                    let (mut passed, mut count, mut reach) = ([StruckThing::Surface; MAX_PASSED], 0, step_len);
                    for _ in 0..MAX_PASSED {
                        let Some(through) = struck.filter(|s| s.thing.lets_beams_through()) else { break; };
                        if !passed[..count].contains(&through.thing) {
                            self.strike(world, &proj, &through, ff_enabled, damage_scale);
                            passed[count] = through.thing;
                            count += 1;
                        }
                        if let Some(body) = through.body {
                            if !ignored[..ignored_count].contains(&body) && ignored_count < ignored.len() {
                                ignored[ignored_count] = body;
                                ignored_count += 1;
                            }
                        }
                        reach -= through.hit.distance;
                        let behind = [through.hit.px, through.hit.py, through.hit.pz];
                        struck = self.first_struck(world, &proj, behind, dir, reach, &ignored[..ignored_count], &passed[..count]);
                    }
                    struck = struck.filter(|s| !passed[..count].contains(&s.thing));
                }
            }

            let mut hit_pos = None;
            let mut contact = observations::Contact::default();
            let did_strike = struck.is_some();
            if let Some(struck) = struck {
                if self.ordnance.observations.is_some() {
                    let fighter = match struck.thing { StruckThing::Fighter(f) => Some(f), _ => None };
                    let building = match struck.thing { StruckThing::Building(b) => Some(b), _ => None };
                    hit_pos = Some([struck.hit.px, struck.hit.py, struck.hit.pz]);
                    contact = observations::Contact {
                        normal: (struck.body.is_some() || matches!(struck.thing, StruckThing::Surface))
                            .then_some([struck.hit.nx, struck.hit.ny, struck.hit.nz]),
                        shield: matches!(struck.thing, StruckThing::Forcefield)
                            || building.is_some_and(|i| f3_props::mission_shields(&world.units, i).current > 0.),
                        rigid: struck.body.is_some() || fighter.is_some() || building.is_some(),
                        fighter,
                        building,
                    };
                }
                self.strike(world, &proj, &struck, ff_enabled, damage_scale);
                if proj.kind == SpaceOrdnanceKind::Beam {
                    if beam_done {
                        proj.active = false;
                    }
                } else {
                    // Start outside the impact face. The struck rock still
                    // shields targets behind it from this explosion.
                    self.enqueue_projectile_blast(&proj, proj.impact_blast(), struck.off_surface(step_vec));
                    proj.active = false;
                }
            } else if proj.kind == SpaceOrdnanceKind::Beam {
                if beam_done {
                    proj.active = false;
                }
            } else {
                proj.position[0] += step_vec[0];
                proj.position[1] += step_vec[1];
                proj.position[2] += step_vec[2];
                // A steered rocket outside the battlefield is lost once
                // GUIDED_OUT_OF_BOUNDS_TIME has run out, as a craft is after its own.
                let lost = proj.kind == SpaceOrdnanceKind::GuidedRocket
                    && proj.guided_pilot_fighter.is_some()
                    && guided_out_of_bounds_step(&mut proj.guided_out_of_bounds, self.bounds.check_boundary(proj.position).outside, dt);
                if proj.age >= proj.life_span || lost {
                    proj.active = false;
                    self.enqueue_projectile_blast(&proj, proj.end_blast(true), proj.position);
                }
            }
            if let Some(obs) = &mut self.ordnance.observations { obs.sample(slot_idx, &proj, hit_pos, contact); }
            if proj.kind == SpaceOrdnanceKind::Beam && did_strike {
                proj.beam_struck_once = true;
            }
            self.ordnance.slots[slot_idx] = proj;
        }

        // 10. Drain queued radial splash detonations deterministically.
        self.drain_blasts(world);
    }

    /// What a round's cast of `reach` metres meets first, but for the bodies in
    /// `ignore` and what it has `passed` already.
    #[allow(clippy::too_many_arguments)]
    fn first_struck(&self, world: &mut World, proj: &SpaceProjectile, from: [f64; 3], dir: [f64; 3], reach: f64, ignore: &[u32], passed: &[StruckThing]) -> Option<Struck> {
        let at = |d: f64| -> [f64; 3] { std::array::from_fn(|k| from[k] + dir[k] * d) };
        let mut best_dist = reach;
        let mut struck: Option<Struck> = None;

        // 0) Hangar forcefields block infantry shots while flyers pass free.
        if proj.from_infantry {
            if let Some(point) = self.bounds.forcefield_blocks_segment(from, at(reach)) {
                let distance = dist_3d(from, point);
                if distance <= best_dist {
                    best_dist = distance;
                    struck = Some(Struck { hit: plain_hit(distance, point, dir), body: None, thing: StruckThing::Forcefield });
                }
            }
        }

        // 1) Collision world raycast (capital hulls, systems, doors, fighters).
        let ray = Ray { ox: from[0], oy: from[1], oz: from[2], dx: dir[0], dy: dir[1], dz: dir[2] };
        if let Some((code, hit)) = world.collision.ray_hit_ignoring(
            self.collision_world as u32, ray, best_dist, ignore, bfe_content::collision::mask::ORDNANCE,
        ) {
            if code != MISS && hit.distance <= best_dist {
                best_dist = hit.distance;
                let body = (code >= 0).then_some(code as u32);
                // Indestructible doors absorb the shot cleanly without taking damage.
                let thing = match self.body_owner(code) {
                    SpaceBodyOwner::Fighter(f) => StruckThing::Fighter(f),
                    SpaceBodyOwner::Building(b) => StruckThing::Building(b),
                    SpaceBodyOwner::Other => StruckThing::Surface,
                };
                struck = Some(Struck { hit, body, thing });
            }
        }

        // 2) Bounding-sphere fallback for live fighters and buildings
        //    lacking a collision body, using the unified FF policy.
        for f in &self.fighters {
            let thing = StruckThing::Fighter(f.id);
            if !f.alive || f.kernel_body.is_some() || passed.contains(&thing) {
                continue;
            }
            if let Some(d) = ray_sphere_hit(from, dir, best_dist, f.position, PROVISIONAL_FALLBACK_FIGHTER_HIT_RADIUS) {
                best_dist = d;
                struck = Some(Struck { hit: plain_hit(d, at(d), dir), body: None, thing });
            }
        }
        if f3::active_in(&world.units) {
            for att in &self.buildings {
                // Only a live (built) object can take a fallback hit. The mesh
                // cast already covered every built object with its own body.
                if att.bodies[props::State::Built.index()].is_some() {
                    continue;
                }
                let Some(d) = ray_sphere_hit(from, dir, best_dist, att.center, att.radius) else {
                    continue;
                };
                let Some(facts) = building_core(world, att.building_index) else {
                    continue;
                };
                if !facts.alive || !facts.collidable || facts.max_health <= 0.0 {
                    continue;
                }
                best_dist = d;
                struck = Some(Struck { hit: plain_hit(d, at(d), dir), body: None, thing: StruckThing::Building(att.building_index) });
            }
        }
        let shooter = proj.owner_unit.and_then(|owner| crate::combat::owners::resolve(&world.sim.store, owner));
        for soldier in self.soldier_cache.iter().copied() {
            let thing = StruckThing::Soldier(soldier);
            if Some(soldier.unit) == shooter || passed.contains(&thing) { continue; }
            if let Some(d) = ray_sphere_hit(from, dir, best_dist, soldier.center, soldier.radius) {
                best_dist = d;
                struck = Some(Struck { hit: plain_hit(d, at(d), dir), body: None, thing });
            }
        }
        struck
    }

    /// Deals a round's direct hit to what it struck and records it.
    fn strike(&mut self, world: &mut World, proj: &SpaceProjectile, struck: &Struck, ff_enabled: bool, damage_scale: f64) {
        let mut direct_packet = proj.impact_damage_packet();
        direct_packet.raw_damage *= damage_scale;
        let weapon = self.space_weapon(proj.emitter, proj.weapon_index);
        let (target, outcome) = match struck.thing {
            StruckThing::Soldier(soldier) => {
                soldier_hit(world, soldier, &direct_packet, ff_enabled, weapon);
                (SpaceImpactTarget::Soldier, SpaceDamageOutcome::default())
            }
            StruckThing::Fighter(fidx) => {
                let generation = self.fighters[fidx].generation;
                let outcome = self.damage_fighter_with_weapon(fidx, &direct_packet, ff_enabled, weapon, world);
                (SpaceImpactTarget::Fighter { index: fidx, generation }, outcome)
            }
            StruckThing::Building(bidx) =>
                (SpaceImpactTarget::Building { index: bidx }, self.damage_building_world(world, bidx, &direct_packet)),
            StruckThing::Forcefield | StruckThing::Surface =>
                (SpaceImpactTarget::Surface { body: struck.body.map_or(-1, |b| b as i32) }, SpaceDamageOutcome::default()),
        };
        self.record_impact(SpaceImpact {
            cause: SpaceImpactCause::Round { weapon: proj.weapon_index },
            emitter: proj.emitter,
            team: proj.owner_team,
            target,
            hull_loss: outcome.hull_loss,
            shield_loss: outcome.shield_loss,
            destroyed: outcome.destroyed,
        });
    }

    fn drain_blasts(&mut self, world: &mut World) {
        let mut cursor = 0usize;
        while cursor < self.blast_queue.len() {
            let blast = self.blast_queue[cursor];
            cursor += 1;
            self.apply_blast_world(world, blast);
        }
        self.blast_queue.clear();
    }

    /// Computes a deterministic 64-bit FNV-1a digest of space battlefield state
    /// (tick, RNG, overflow flags, flyer path switches, world animations, pads, fighters, buildings
    /// including canonical `f3_props` health/shields, doors, and ordnance).
    pub fn state_digest(&self, world: Option<&World>) -> Wide {
        let mut m = Fnv::start();
        m.small(self.tick);
        m.word(self.rng.state());
        m.small(self.events_overflowed);
        m.small(self.dropped_events);
        m.count(self.bounds.landing_zones.len());
        m.bits(self.bounds.world_extents);
        if let Some(w) = world {
            for (id, path) in w.ai.flyer_paths.iter() {
                if let Some(enabled) = path.enabled {
                    m.count(id);
                    m.small(enabled);
                }
            }
        }
        let mut hash = self.world_anims.mix_digest(m.finish());
        for p in &self.pads {
            let mut m = Fnv::new(hash);
            m.bits(p.spawn_time);
            m.bits(p.respawn_timer);
            hash = m.finish();
        }
        for f in &self.fighters {
            hash = f.mix_digest(hash);
        }
        for att in &self.buildings {
            let facts = world.and_then(|w| {
                f3::active_in(&w.units)
                    .then(|| building_core(w, att.building_index))
                    .flatten()
            });
            let shields = world.filter(|_| facts.is_some()).map_or_else(Default::default, |w| f3_props::mission_shields(&w.units, att.building_index));
            hash = att.mix_digest(facts, shields, hash);
        }
        for door in &self.doors {
            hash = door.mix_digest(hash);
        }
        for barrier in &self.passage_barriers { hash = barrier.digest(hash); }
        for a in &self.attached {
            let mut m = Fnv::new(hash);
            m.small(a.grenade.slot);
            m.small(a.grenade.gen);
            m.count(a.fighter);
            m.small(a.generation);
            for n in a.point.into_iter().chain(a.rotation) { m.bits(n); }
            hash = m.finish();
        }
        for a in &self.attached_items {
            let mut m = Fnv::new(hash);
            m.small(a.item.slot);
            m.small(a.item.gen);
            m.count(a.fighter);
            m.small(a.generation);
            for n in a.point.into_iter().chain(a.up).chain(a.forward) { m.bits(n); }
            hash = m.finish();
        }
        for hit in &self.pending_hits {
            let mut m = Fnv::new(hash);
            m.count(hit.fighter);
            m.bits(hit.packet.raw_damage);
            hash = m.finish();
        }
        hash = self.ordnance.mix_digest(hash);
        hash
    }
}

#[inline]
fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

#[inline]
fn dist_3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    v8math::hypot3(a[0] - b[0], a[1] - b[1], a[2] - b[2])
}

#[inline]
fn ray_sphere_hit(
    origin: [f64; 3],
    dir: [f64; 3],
    max_dist: f64,
    center: [f64; 3],
    radius: f64,
) -> Option<f64> {
    let ocx = origin[0] - center[0];
    let ocy = origin[1] - center[1];
    let ocz = origin[2] - center[2];
    let b = ocx * dir[0] + ocy * dir[1] + ocz * dir[2];
    let c = ocx * ocx + ocy * ocy + ocz * ocz - radius * radius;
    if c <= 0.0 {
        return Some(0.0);
    }
    if b > 0.0 {
        return None;
    }
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let t = -b - disc.sqrt();
    (t >= 0.0 && t <= max_dist).then_some(t)
}

/// Steps the world's 2005 space battlefield layer when present, forwarding live
/// soldier positions and velocities (zero allocations) for interior proximity
/// doors and auto-turrets. Completely skipped (`None`) on every 2004 battle.
/// Runs `step` while craft show their hulls' bodies for `meets` (restoring the
/// previous hull view on exit so nested shot casts inside the soldier phase do
/// not clobber it).
pub(crate) fn hulls_meet<T>(world: &mut World, meets: HullMeets, step: impl FnOnce(&mut World) -> T) -> T {
    let prev = world.space.as_deref().map(|space| space.shown_hulls);
    if let Some(space) = world.space.as_deref_mut() {
        if space.shown_hulls != meets {
            space.show_hulls(&mut world.collision, meets);
        }
    }
    let out = step(world);
    if let (Some(prev), Some(space)) = (prev, world.space.as_deref_mut()) {
        if space.shown_hulls != prev {
            space.show_hulls(&mut world.collision, prev);
        }
    }
    out
}

/// Names each craft's collision body, as admission names every other: a shot
/// or a look that meets a body without a name meets nothing at all.
fn name_bodies(world: &mut World, fighters: &[SpaceFighter]) {
    if let Some(collision) = world.fleet.collision.as_mut() {
        for body in fighters.iter().filter_map(|f| f.kernel_body) {
            // Admission numbers its bodies from 0 up, none above its slot in
            // the kernel, and a craft's slots come after all of theirs.
            debug_assert!(collision.body_reference(body).is_none());
            collision.bind_body(crate::store::Ref::new(body, 1), body);
        }
    }
}

/// The named body of the craft `unit` is aboard.
pub(crate) fn craft_body_in(world: &World, unit: crate::store::Ref<crate::gen::Unit>) -> Option<crate::store::Ref<crate::gen::Body>> {
    let life = world.sim.store.unit.get(unit)?.generation;
    let body = carrier(world, unit.slot, life)?.kernel_body?;
    world.fleet.collision.as_ref()?.kernel_reference(body as usize)
}

/// Whose shot or blast it was, in the battlefield's own terms: the retained
/// launch life to credit, its team and whether a bot set it off.
fn blast_attacker(world: &mut World, owner: OrdnanceOwner) -> (Option<SpaceOwner>, i32, bool) {
    let (team, human, _) = crate::combat::live::owner_facts_in(&world.sim, &mut world.units, owner);
    let unit = match owner {
        OrdnanceOwner::Unit(unit) => Some(unit),
        OrdnanceOwner::Player => Some(f3::viewpoint_in(&world.units)),
        _ => None,
    };
    let attacker_unit = match (owner, unit.and_then(|u| world.space_unit_key(u))) {
        (OrdnanceOwner::OwnerSnapshot(owner), _) => Some(owner),
        (_, Some(key)) => world.space_owner_of(&key),
        _ => None,
    };
    (attacker_unit, team as i32, !human)
}

/// A hull contact belongs to one life of each object. A replacement on
/// the same pad must never take the previous craft's grenade with it.
struct AttachedGrenade {
    grenade: crate::store::Ref<crate::gen::Grenade>,
    fighter: usize,
    generation: u32,
    point: [f64; 3],
    rotation: [f64; 4],
}

struct AttachedItem {
    item: crate::store::Ref<crate::gen::Item>,
    fighter: usize,
    generation: u32,
    point: [f64; 3],
    up: [f64; 3],
    forward: [f64; 3],
}

pub(crate) fn attach_grenade(world: &mut World, grenade: crate::store::Ref<crate::gen::Grenade>, body: crate::store::Ref<crate::gen::Body>) {
    let Some(space) = world.space.as_mut() else { return };
    let Some(kernel) = world.fleet.collision.as_ref().and_then(|c| c.kernel_of(body)) else { return };
    let SpaceBodyOwner::Fighter(fighter) = space.body_owner(kernel as i32) else { return };
    let f = &space.fighters[fighter];
    let g = world.sim.store.grenade.get(grenade).unwrap();
    let [x, y, z, w] = f.quaternion;
    space.attached.push(AttachedGrenade {
        grenade, fighter, generation: f.generation,
        point: crate::collision::apply_matrix4(&f.inverse, g.position),
        rotation: crate::ordnance::math::multiply([-x, -y, -z, w], g.quaternion),
    });
}

pub(crate) fn attach_item(world: &mut World, item: crate::store::Ref<crate::gen::Item>, body: crate::store::Ref<crate::gen::Body>) {
    let Some(space) = world.space.as_mut() else { return };
    let Some(kernel) = world.fleet.collision.as_ref().and_then(|c| c.kernel_of(body)) else { return };
    let SpaceBodyOwner::Fighter(fighter) = space.body_owner(kernel as i32) else { return };
    let f = &space.fighters[fighter];
    let Some(i) = world.sim.store.item.get(item) else { return };
    let forward = [crate::ordnance::math::sin(i.yaw), 0.0, crate::ordnance::math::cos(i.yaw)];
    space.attached_items.push(AttachedItem {
        item, fighter, generation: f.generation,
        point: crate::collision::apply_matrix4(&f.inverse, i.position),
        up: crate::collision::transform_direction(&f.inverse, i.up),
        forward: crate::collision::transform_direction(&f.inverse, forward),
    });
}

impl SpaceBattlefield {
    /// After flight, before the fuse advances. If the craft is gone, the
    /// grenade continues its flight with the last contact velocity.
    pub(crate) fn carry_grenades(&mut self, store: &mut crate::gen::Store, dt: f64) {
        use crate::ordnance::math::{divide, multiply, sub};
        self.attached.retain(|a| {
            let Some(g) = store.grenade.get_mut(a.grenade) else { return false };
            let Some(f) = self.fighters.get(a.fighter).filter(|f| f.alive && f.generation == a.generation) else {
                g.resting = false;
                return false;
            };
            g.previous = g.position;
            g.position = crate::collision::apply_matrix4(&f.matrix, a.point);
            g.quaternion = multiply(f.quaternion, a.rotation);
            if dt > 0. { g.velocity = divide(sub(g.position, g.previous), dt); }
            true
        });
    }

    pub(crate) fn release_grenades(&mut self, store: &crate::gen::Store) {
        self.attached.retain(|a| store.grenade.get(a.grenade).is_some());
    }

    /// After flight, before mine expiry/watch: a mine stuck to a spacecraft
    /// moves and turns with it, detaching with its last carried velocity if the
    /// craft is destroyed or replaced.
    pub(crate) fn carry_items(&mut self, store: &mut crate::gen::Store, dt: f64) {
        use crate::ordnance::math::{add_scaled, cos, cross, divide, dot, from_basis, length_sq, normalize, sin, sub};
        self.attached_items.retain(|a| {
            let Some(i) = store.item.get_mut(a.item).filter(|i| i.gone != Some(true)) else { return false };
            let Some(f) = self.fighters.get(a.fighter).filter(|f| f.alive && f.generation == a.generation) else {
                i.landed = false;
                if dt > 0.0 {
                    i.velocity = divide(sub(i.position, i.previous), dt);
                }
                return false;
            };
            let forward = crate::collision::transform_direction(&f.matrix, a.forward);
            i.previous = i.position;
            i.position = crate::collision::apply_matrix4(&f.matrix, a.point);
            i.up = crate::collision::transform_direction(&f.matrix, a.up);
            i.yaw = v8math::atan2(forward[0], forward[2]);
            if i.turn.is_some() {
                let up = i.up;
                let mut fwd = [sin(i.yaw), 0.0, cos(i.yaw)];
                fwd = add_scaled(fwd, up, -dot(fwd, up));
                if length_sq(fwd) < 1e-8 {
                    fwd = add_scaled([0.0, 0.0, 1.0], up, -up[2]);
                }
                let fwd = normalize(fwd);
                let right = normalize(cross(up, fwd));
                i.turn = Some(from_basis(right, up, fwd));
            }
            true
        });
    }

    pub(crate) fn release_items(&mut self, store: &crate::gen::Store) {
        self.attached_items.retain(|a| store.item.get(a.item).is_some_and(|i| i.gone != Some(true)));
    }
}

/// Whether `body` is a craft's hull, for a blade that met it.
pub(crate) fn is_craft_body_in(world: &World, body: crate::store::Ref<crate::gen::Body>) -> bool {
    let Some(kernel) = world.fleet.collision.as_ref().and_then(|c| c.kernel_of(body)) else { return false };
    world.space().is_some_and(|space| matches!(space.body_owner(kernel as i32), SpaceBodyOwner::Fighter(_)))
}

/// A soldier's shot or blade struck `body`. What it does to a craft waits for
/// the battlefield's next step: a craft it destroys loses its crew, and their
/// deaths need the services the soldiers' own phases hold meanwhile. A `blade`
/// that hurts it shows its contact then.
pub(crate) fn struck_in(world: &mut World, body: crate::store::Ref<crate::gen::Body>, packet: crate::combat::impacts::HitPacket, owner: OrdnanceOwner,
    blade: Option<BladeMark>) {
    let Some(kernel) = world.fleet.collision.as_ref().and_then(|c| c.kernel_of(body)) else { return; };
    let Some((fighter, generation)) = world.space().and_then(|space| match space.body_owner(kernel as i32) {
        SpaceBodyOwner::Fighter(f) => Some((f, space.fighters[f].generation)),
        _ => None,
    }) else { return; };
    let (attacker_unit, attacker_team, attacker_is_ai) = blast_attacker(world, owner);
    let packet = SpaceDamagePacket {
        raw_damage: packet.damage,
        scales: packet.scales,
        shield_scale: packet.shield,
        attacker_unit,
        attacker_team,
        attacker_is_ai,
    };
    let Some(space) = world.space_mut() else { return; };
    if space.pending_hits.len() < space.pending_hits.capacity() {
        space.pending_hits.push(PendingHit { fighter, generation, packet, blade });
    }
}

/// A soldier's blast went off at `at`. What it does to the craft it reaches, and to them only,
/// waits for the battlefield's next step, like a shot that struck one: the
/// same queue a craft round's own blast drains by, with the same falloff,
/// cover and friendly-fire rules.
pub(crate) fn blast_in(world: &mut World, packet: crate::combat::impacts::BlastPacket, at: [f64; 3], owner: OrdnanceOwner) {
    let blast = SpaceExplosionSpec {
        damage: packet.hit.damage,
        inner_radius: packet.inner,
        outer_radius: packet.outer,
        scales: packet.hit.scales,
        shield_scale: packet.hit.shield,
    };
    if !blast.hurts() {
        return;
    }
    let (attacker_unit, attacker_team, attacker_is_ai) = blast_attacker(world, owner);
    let Some(space) = world.space_mut() else { return; };
    if space.blast_queue.len() < space.blast_queue.capacity() {
        space.blast_queue.push(PendingBlast {
            position: at,
            blast,
            attacker_unit,
            attacker_team,
            attacker_is_ai,
            emitter: None,
            weapon_index: 0,
            explosion: false,
            craft_only: true,
        });
    }
}

pub(crate) fn step_world_in(world: &mut World, dt: f64) {
    local::step(world, dt);
    let Some(mut space) = world.space.take() else {
        return;
    };
    space.soldier_cache.clear();
    space.soldier_targets_truncated = false;
    space.prune_hidden_dead_crew(world);
    if f3::active_in(&world.units) {
        for fighter in &mut space.fighters {
            let had_pilot = fighter.pilot.is_some();
            for seat in std::iter::once(&mut fighter.pilot).chain(fighter.gunners.iter_mut()) {
                if seat.is_some_and(|p| !crate::combat::owners::alive(&world.sim.store, p.owner)) { *seat = None; }
            }
            if had_pilot && fighter.pilot.is_none() {
                let profile = &space.profiles[fighter.profile_index];
                space.pilots.relieve_pilot(world, fighter, &space.bounds, profile);
            }
        }
    }
    if f3::active_in(&world.units) {
        for attachment in &mut space.buildings {
            if let Some(t) = &mut attachment.turret {
                if t.remote_operator.is_some_and(|p| !crate::combat::owners::alive(&world.sim.store, p.owner)) {
                    t.remote_operator = None;
                    t.pending_remote_aim = None;
                    t.pending_remote_fire = false;
                    t.pending_remote_spread_scale = None;
                }
            }
            if let Some(t) = &mut attachment.terminal {
                if t.occupant.is_some_and(|p| !crate::combat::owners::alive(&world.sim.store, p.owner)) { t.seat_player(None); }
            }
        }
    }
    let cap = space.soldier_cache.capacity();
    for (unit_ref, unit) in world.sim.store.unit.iter() {
        if !unit.alive || unit.combat.dead || unit.removed || unit.seat.is_some() {
            continue;
        }
        let (pos, vel) = match &unit.soldier {
            UnitBody::Soldier(s) => (s.position, s.velocity),
            UnitBody::Droideka(d) => (d.position, d.velocity),
        };
        if space.fighters.iter().any(|fighter| std::iter::once(fighter.pilot).chain(fighter.gunners).flatten()
            .any(|pilot| crate::combat::owners::resolve(&world.sim.store, pilot.owner) == Some(unit_ref))) { continue; }
        if space.soldier_cache.len() == cap {
            space.soldier_targets_truncated = true;
            break;
        }
        let center = if unit.bounds.radius > 0.0 {
            unit.bounds.center
        } else {
            [pos[0], pos[1] + 0.9, pos[2]]
        };
        space.soldier_cache.push(SpaceSoldierTarget {
            unit: unit_ref,
            life: unit.generation,
            center, radius: unit.bounds.radius,
            team: unit.team as i32,
            is_human: unit.human,
            aim_miss_radius: world.ai.soldier_aim_miss_radius(unit_ref, unit.generation, unit.controller),
            position: pos,
            velocity: vel,
        });
    }
    space.step_in_world(world, dt);
    refresh_transport_posts(world, &space);
    space.publish_passages(world);
    world.space = Some(space);
}

fn transport_point_count(profile: &SpaceFlightProfile) -> usize {
    (profile.spawn_point_count as usize).min(profile.spawn_point_offsets.len().max(1))
}

/// The wave that runs later this tick must see the result of the whole flight
/// step, including takeoff, destruction and replacement in the same pad slot.
fn refresh_transport_posts(world: &mut World, space: &SpaceBattlefield) {
    for &(slot, r) in crate::battle::f4_tail::space_posts(&world.battle) {
        let craft = &space.fighters[slot];
        let post = world.sim.store.post.get_mut(r).expect("a transport post");
        let ai = post.ai.as_mut().unwrap();
        post.team = f64::from(craft.team);
        if !craft.alive || !craft.mobile_spawn_active || craft.team <= 0 || craft.state != SpaceFlightState::Landed {
            post.active = false;
            ai.class_spawn_world.clear();
            ai.class_spawn_points = 0.0;
            continue;
        }
        let nose = craft.level_axes()[0];
        let yaw = v8math::atan2(nose[0], nose[2]);
        if post.active && post.position == craft.position && ai.yaw == yaw { continue; }
        let profile = &space.profiles[craft.profile_index];
        post.position = craft.position;
        ai.yaw = yaw;
        ai.class_spawn_world.clear();
        for point in 0..transport_point_count(profile) {
            if let Some(at) = craft.mobile_spawn_on_deck(profile, point as u32, &mut world.collision, space.collision_world) {
                ai.class_spawn_world.push(at);
            }
        }
        ai.class_spawn_points = ai.class_spawn_world.len() as f64;
        post.active = !ai.class_spawn_world.is_empty();
    }
}

impl World {
    /// What this battle takes from the craft rigs ([`SpaceBattlefield::craft_rigs_digest`]); None without craft.
    pub fn craft_rigs_digest(&self) -> Option<String> {
        self.space().map(|space| space.craft_rigs_digest(&self.collision.state))
    }

    // ---- Mission / Rules Seam on World (Single-Owner f3_props + Space) ----

    /// Captures the current unit and character life for a delayed effect. Repeated
    /// launches by the same owner share the immutable native snapshot.
    pub fn space_launch_owner(&mut self, unit: &crate::gen::F3UnitKey) -> Option<SpaceOwner> {
        let u = unit.validate(&self.sim.store).ok()?;
        if !u.alive || u.combat.dead || u.removed { return None; }
        self.space_owner_of(unit)
    }

    /// The same for a life that may be over, whose shot is still in flight.
    fn space_owner_of(&mut self, unit: &crate::gen::F3UnitKey) -> Option<SpaceOwner> {
        let u = unit.validate(&self.sim.store).ok()?;
        if let Some((owner, _)) = self.sim.store.owner_snapshot.iter().find(|(_, s)|
            s.source_unit == unit.reference() && s.generation == unit.life &&
            s.team == u.team && s.character == u.character && s.human == u.human) { return Some(owner); }
        crate::combat::owners::capture(&mut self.sim.store, unit).ok()
    }

    pub fn space_unit_key(&self, unit: crate::store::Ref<crate::gen::Unit>) -> Option<crate::gen::F3UnitKey> {
        Some(crate::gen::F3UnitKey::of(unit, self.sim.store.unit.get(unit)?))
    }

    /// Board a free seat of a landed craft within reach of its hull.
    pub fn space_board_seat(&mut self, unit: &crate::gen::F3UnitKey, fighter: usize, seat: u8) -> Option<SpaceSeat> {
        let sp = self.space.as_ref()?;
        let f = sp.fighters.get(fighter)?;
        let u = unit.validate(&self.sim.store).ok()?;
        if u.seat.is_some() || u.combat.dead || !u.alive || u.removed || !f.alive || f.state != SpaceFlightState::Landed
            || f.team != u.team as i32 || seat >= sp.profiles[f.profile_index].seat_count || f.occupant(seat).is_some() { return None; }
        if sp.fighters.iter().any(|f| std::iter::once(f.pilot).chain(f.gunners).flatten().any(|p|
            crate::combat::owners::resolve(&self.sim.store, p.owner) == Some(unit.reference()))) { return None; }
        let position = self.space_unit_position(unit.reference())?;
        let model = &sp.profiles[f.profile_index];
        if !in_boarding_reach(model.boarding_gaps(f, position, u.human)) {
            return None;
        }
        let (team, is_human, generation) = (u.team as i32, u.human, f.generation);
        let repair_capable = sp.repair_classes.contains(&u.class_name);
        let owner = self.space_launch_owner(unit)?;
        let crew = SpacePilotId {owner, team, is_human, repair_capable};
        let (seat_pos, vel, fwd) = {
            let sp = self.space.as_mut()?;
            let profile = &sp.profiles[sp.fighters[fighter].profile_index];
            let f = &mut sp.fighters[fighter];
            *f.occupant_mut(seat)? = Some(crew);
            (f.seat_world_position(profile, seat), f.velocity, f.forward())
        };
        if let Some(u) = self.sim.store.unit.get_mut(unit.reference()) {
            u.combat.zoom_step = 0.0;
            if let UnitBody::Soldier(body) = &mut u.soldier {
                place_rider(body, seat_pos, vel);
                body.previous = seat_pos;
                body.air = None;
                body.dive = 0.0;
                body.aim_yaw = v8math::atan2(fwd[0], fwd[2]);
                body.aim_pitch = v8math::asin(v8math::min(1.0, v8math::max(-1.0, fwd[1])));
            }
        }
        self.nav_walk_stop(unit.reference());
        Some(SpaceSeat { fighter, generation, seat, owner })
    }

    /// The seat a person takes on boarding a landed craft: the earliest seat
    /// that is free or that a bot holds (nobody takes a seat another person
    /// holds).
    pub fn space_person_seat(&self, fighter: usize) -> Option<u8> {
        let space = self.space()?;
        let f = space.fighters.get(fighter)?;
        let count = space.profiles[f.profile_index].seat_count;
        (0..count).find(|&s| f.occupant(s).is_none_or(|p| !p.is_human))
    }

    fn space_offers_seat(&self, f: &SpaceFighter, team: i32) -> bool {
        f.alive && f.state == SpaceFlightState::Landed && f.team == team && self.space_person_seat(f.id).is_some()
    }

    /// Instant Action's Use hint for a living player on foot. The seat driver
    /// ranks reachable hulls first, so the hint can stop at the first match.
    pub(crate) fn space_craft_in_reach(&self, unit: crate::store::Ref<crate::gen::Unit>) -> bool {
        let Some(space) = self.space().filter(|s| !s.fighters.is_empty()) else { return false };
        let Some(u) = self.sim.store.unit.get(unit) else { return false };
        if space.terminal_feet(unit.slot, u.generation).is_some() { return false; }
        let team = u.team as i32;
        let p = u.position();
        let point = [p.x, p.y, p.z];
        space.fighters.iter().any(|f| {
            self.space_offers_seat(f, team)
                && in_boarding_reach(space.profiles[f.profile_index].boarding_gaps(f, point, true))
        }) && !local::terminal::takes_use(self, space, team, point)
    }

    /// The live landed craft of `team` a person could board whose hull is
    /// nearest him: measured to the craft's box, so a soldier beside a large
    /// craft takes it, not a small one whose middle is nearer.
    pub fn space_nearest_boardable(&self, point: [f64; 3], team: i32) -> Option<usize> {
        let space = self.space()?;
        let mut best: Option<(usize, (bool, f64, f64))> = None;
        for f in &space.fighters {
            if !self.space_offers_seat(f, team) {
                continue;
            }
            let model = &space.profiles[f.profile_index];
            let gaps = model.boarding_gaps(f, point, true);
            // A diagonal gap can be in reach on every axis even when a
            // slightly nearer craft is just too far on one axis.
            let outside = gaps.iter().any(|&gap| gap > PROVISIONAL_BOARDING_REACH);
            let d = (outside, gaps.iter().map(|v| v * v).sum::<f64>(), dist_sq(point, f.position));
            if best.is_none_or(|(_, b)| d < b) {
                best = Some((f.id, d));
            }
        }
        best.map(|(id, _)| id)
    }

    /// A person boards a landed craft in reach, in the seat
    /// [`World::space_person_seat`] gives. A bot holding that seat moves on to
    /// the next free seat after its own, or gets out.
    pub fn space_board_person(&mut self, unit: &crate::gen::F3UnitKey, fighter: usize) -> Option<SpaceSeat> {
        let seat = self.space_person_seat(fighter)?;
        // Nothing moves unless the person may board (reach, team, a live landed hull).
        let probe = {
            let space = self.space.as_mut()?;
            let f = space.fighters.get_mut(fighter)?;
            f.occupant_mut(seat)?.take()
        };
        let allowed = self.space_board_seat(unit, fighter, seat);
        let Some(boarded) = allowed else {
            let space = self.space.as_mut()?;
            *space.fighters[fighter].occupant_mut(seat)? = probe;
            return None;
        };
        if let Some(bot) = probe {
            let space = self.space.as_mut()?;
            let f = &mut space.fighters[fighter];
            let count = space.profiles[f.profile_index].seat_count;
            let next = (seat + 1..count).find(|&s| f.occupant(s).is_none());
            let generation = f.generation;
            let state = f.state;
            match next {
                Some(to) => {
                    *f.occupant_mut(to)? = Some(bot);
                    let receipt = SpaceSeat { fighter, generation, seat: to, owner: bot.owner };
                    self.space_reseat_bot(bot, Some(receipt), state);
                }
                None => {
                    let exit = space.exit_point(&mut self.collision, fighter, None).unwrap_or_else(|| space.hull_top(fighter, None));
                    if let Some(r) = crate::combat::owners::resolve(&self.sim.store, bot.owner) {
                        if let Some(UnitBody::Soldier(s)) = self.sim.store.unit.get_mut(r).map(|u| &mut u.soldier) {
                            place_rider(s, exit, [0.0; 3]);
                        }
                    }
                    self.space_reseat_bot(bot, None, state);
                }
            }
        }
        Some(boarded)
    }

    /// The seat keys: on to the next seat that way (`step` +1 or -1, round
    /// the craft) that no other person holds. A bot there trades places. The
    /// seat left behind loses its controls (a pilot lets go of the stick).
    pub fn space_switch_seat(&mut self, seat: SpaceSeat, step: i8) -> Option<SpaceSeat> {
        let f = self.space_seat_fighter(seat)?;
        let me = f.occupant(seat.seat)?;
        let count = i16::from(self.space()?.profiles[f.profile_index].seat_count);
        let target = (1..count)
            .map(|k| (i16::from(seat.seat) + i16::from(step.signum()) * k).rem_euclid(count) as u8)
            .find(|&s| f.occupant(s).is_none_or(|p| !p.is_human))?;
        let (bot, state) = {
            let space = self.space.as_mut()?;
            let f = &mut space.fighters[seat.fighter];
            let bot = f.occupant_mut(target)?.take();
            *f.occupant_mut(target)? = Some(me);
            *f.occupant_mut(seat.seat)? = bot;
            for s in [seat.seat, target] {
                if s == 0 {
                    f.pending_input = SpacePilotInput::default();
                } else if let Some(input) = f.gunner_inputs.get_mut(usize::from(s) - 1) {
                    *input = SpacePilotInput::default();
                }
            }
            (bot, f.state)
        };
        if let Some(bot) = bot {
            let receipt = SpaceSeat { seat: seat.seat, owner: bot.owner, ..seat };
            self.space_reseat_bot(bot, Some(receipt), state);
        }
        Some(SpaceSeat { seat: target, ..seat })
    }

    /// Hands a bot moved by a person to its new seat (or back to its feet).
    fn space_reseat_bot(&mut self, bot: SpacePilotId, seat: Option<SpaceSeat>, state: SpaceFlightState) {
        let Some(r) = crate::combat::owners::resolve(&self.sim.store, bot.owner) else { return };
        if let Some(space) = self.space.as_mut() {
            space.pilots.reseat(r.slot as usize, seat, state);
        }
    }

    /// Find a soldier's current seat after admission, respawn, or reconnect.
    pub fn space_seat_for_unit(&self, key: &crate::gen::F3UnitKey) -> Option<SpaceSeat> {
        let unit = key.validate(&self.sim.store).ok()?;
        if !unit.alive || unit.removed || unit.combat.dead { return None; }
        for f in &self.space()?.fighters {
            if !f.alive { continue; }
            for (seat, crew) in std::iter::once(f.pilot).chain(f.gunners).enumerate() {
                let Some(crew) = crew else { continue };
                if self.sim.store.owner_snapshot.get(crew.owner).is_some_and(|s|
                    s.source_unit == key.reference() && s.generation == key.life) {
                    return Some(SpaceSeat { fighter: f.id, generation: f.generation, seat: seat as u8, owner: crew.owner });
                }
            }
        }
        None
    }

    /// Read the live hull only while its life and its current occupant match the receipt.
    pub fn space_seat_fighter(&self, seat: SpaceSeat) -> Option<&SpaceFighter> {
        living_occupant(self, seat.owner)?;
        let f = self.space()?.fighters.get(seat.fighter)?;
        (f.alive && f.generation == seat.generation && f.occupant(seat.seat)?.owner == seat.owner).then_some(f)
    }

    pub fn space_seat_weapon(&self, seat: SpaceSeat, index: usize) -> Option<SpaceSeatWeapon<'_>> {
        let f = self.space_seat_fighter(seat)?;
        let weapons = &self.space()?.profiles[f.profile_index].weapons;
        let spec = weapons.get(index)?;
        if spec.seat != seat.seat { return None; }
        Some(SpaceSeatWeapon {
            spec, runtime: f.weapons.get(index)?, lock: f.weapon_locks.get(index)?,
            selected: f.weapon_trigger(weapons, index).0,
        })
    }

    /// Submit inputs only for the seat and craft life the caller boarded.
    pub fn space_control_seat(&mut self, seat: SpaceSeat, input: SpacePilotInput) -> bool {
        if ![input.throttle, input.stick_x, input.stick_y, input.roll].iter().all(|n|n.is_finite() && n.abs() <= 1.)
            || input.aim.is_some_and(|v| v.iter().any(|n| !n.is_finite())) { return false; }
        let Some(f) = self.space_seat_fighter(seat) else { return false; };
        let profile = &self.space().unwrap().profiles[f.profile_index];
        if input.weapon_index.is_some_and(|i| profile.weapons.get(usize::from(i)).is_none_or(|w| w.seat != seat.seat)) {
            return false;
        }
        let limits = profile.seat_aim_limits[usize::from(seat.seat).min(5)];
        let mut input = input;
        // A gunner's aim keeps to his seat's arc, for a person and a bot alike.
        if seat.seat != 0 {
            input.aim = input.aim.map(|a| f.seat_aim_within(limits, a));
        }
        let f = &mut self.space.as_mut().unwrap().fighters[seat.fighter];
        if seat.seat == 0 { f.pending_input = input; } else { f.gunner_inputs[seat.seat as usize - 1] = input; }
        true
    }

    /// Return the same landing decision the pilot's next fresh action press uses.
    pub fn space_landing_permission(&self, seat: SpaceSeat) -> flight::SpaceLandingPermission {
        use flight::SpaceLandingPermission::Unavailable;
        let Some(space) = self.space() else { return Unavailable; };
        if seat.seat != 0 { return Unavailable; }
        let Some(fighter) = self.space_seat_fighter(seat) else { return Unavailable; };
        fighter.landing_at(&space.bounds)
    }

    /// Resolve an admitted player via its connection and current character.
    pub fn space_player_unit(&self, player: u32) -> Option<crate::gen::F3UnitKey> {
        let p = self.input.players.pool.get(player as usize)?;
        let view = crate::battle::f4_connections::wire_view_in(&self.battle, &self.sim.store, p.character.as_ref()?)?;
        self.space_unit_key(view.unit?)
    }

    /// Leave a landed ship beside it on its deck ([`SpaceFighter::dismount_on_deck`]);
    /// None (still aboard) when no side is clear.
    pub fn space_leave_seat(&mut self, seat: SpaceSeat) -> Option<[f64; 3]> {
        let unit = living_occupant(self, seat.owner)?;
        let space = self.space.as_mut()?;
        let f = space.fighters.get(seat.fighter)?;
        if !f.alive || f.generation != seat.generation || f.state != SpaceFlightState::Landed || f.occupant(seat.seat)?.owner != seat.owner { return None; }
        let exit = space.exit_point(&mut self.collision, seat.fighter, None)?;
        let f = &mut space.fighters[seat.fighter];
        *f.occupant_mut(seat.seat)? = None;
        if seat.seat == 0 { f.pending_input = Default::default(); }
        if let UnitBody::Soldier(s) = &mut self.sim.store.unit.get_mut(unit)?.soldier { place_rider(s, exit, [0.0;3]); }
        Some(exit)
    }

    /// Registers an authored non-auxiliary box region as an active landing
    /// zone (`AddLandingRegion`), sampling its deck floor elevation from live
    /// collision and updating parked fighters inside it.
    pub fn space_add_landing_region(&mut self, name: &str) -> Option<usize> {
        let mut space = self.space.take()?;
        let res = space.bounds.register_landing_region(name);
        if let Some(zone_idx) = res {
            space.bounds.sample_landing_zone_floor(
                zone_idx,
                &space.pads,
                &mut self.collision,
                space.collision_world,
            );
            for f in &mut space.fighters {
                if f.alive
                    && f.state == SpaceFlightState::Landed
                    && space.bounds.landing_zones[zone_idx].contains(f.position)
                {
                    f.landed_zone = Some(zone_idx);
                }
            }
        }
        self.space = Some(space);
        res
    }

    /// Removes a registered landing region by name.
    pub fn space_remove_landing_region(&mut self, name: &str) -> bool {
        let Some(space) = self.space.as_deref_mut() else {
            return false;
        };
        let removed = space.bounds.remove_landing_region(name);
        if removed {
            for f in &mut space.fighters {
                if f.state == SpaceFlightState::Landed {
                    f.landed_zone = space
                        .bounds
                        .landing_zones
                        .iter()
                        .position(|z| z.contains(f.position));
                }
            }
        }
        removed
    }

    /// Sets the space battlefield's spatial world half-extent (`SetWorldExtents`).
    pub fn space_set_world_extents(&mut self, half_extent: f64) -> bool {
        let Some(space) = self.space.as_deref_mut() else {
            return false;
        };
        space.bounds.set_world_extents(half_extent)
    }

    /// Starts or resumes a named world animation group (`PlayAnimationGroup`).
    pub fn space_play_animation_group(&mut self, name: &str) -> bool {
        let Some(space) = self.space.as_deref_mut() else {
            return false;
        };
        space.world_anims.play_group(name)
    }

    /// Pauses a named world animation group (`PauseAnimationGroup`).
    pub fn space_pause_animation_group(&mut self, name: &str) -> bool {
        let Some(space) = self.space.as_deref_mut() else {
            return false;
        };
        space.world_anims.pause_group(name)
    }

    /// Looks up a canonical `f3_props` building index by script name.
    pub fn space_building_by_name(&self, name: &str) -> Option<usize> {
        self.space.as_deref()?.building_by_name(name)
    }

    /// Returns the canonical `ObjectHandle::Prop(F4Handle)` for `building_index`.
    pub fn space_building_handle(&self, building_index: usize) -> Option<ObjectHandle> {
        let space = self.space.as_deref()?;
        space
            .buildings
            .iter()
            .find(|b| b.building_index == building_index)
            .map(|_| ObjectHandle::Prop(f3_props::owner_in(self, building_index)))
    }

    /// Returns a read-only snapshot combining canonical `f3_props` scalar
    /// state with the space attachment's 2005 state and transform.
    pub fn space_building_snapshot(&self, building_index: usize) -> Option<SpaceBuildingSnapshot> {
        let space = self.space.as_deref()?;
        let slot = space
            .building_slot_by_index
            .get(building_index)
            .copied()
            .flatten()?;
        let att = &space.buildings[slot];
        let facts = building_core(self, building_index)?;
        let shields = f3_props::mission_shields(&self.units, building_index);
        Some(SpaceBuildingSnapshot {
            building_index,
            owner: f3_props::owner_in(self, building_index),
            generation: facts.target_generation,
            alive: facts.alive,
            health: facts.health,
            max_health: facts.max_health,
            cur_shield: shields.current,
            max_shield: shields.maximum,
            add_shield: shields.recharge,
            team: facts.team,
            collidable: facts.collidable,
            visible: att.visible,
            lock_on_enabled: att.lock_on_enabled,
            ai_damage_threshold: att.ai_damage_threshold,
            position: att.position,
        })
    }

    /// Returns `(current, maximum, recharge)` shields for `building_index`,
    /// aligned with the script host's `mission_system_shields` tuple layout.
    pub fn space_building_shields(&self, building_index: usize) -> Option<(f64, f64, f64)> {
        let space = self.space.as_deref()?;
        space.building_slot_by_index.get(building_index).copied().flatten()?;
        let sh = f3_props::mission_shields(&self.units, building_index);
        Some((sh.current, sh.maximum, sh.recharge))
    }

    /// Mutates a property on canonical `f3_props` building `building_index`
    /// through the single canonical owner (`ObjectProperty`), emitting
    /// `SpaceEvent::ShieldChanged` on explicit shield edits.
    pub fn space_set_building_property(
        &mut self,
        building_index: usize,
        prop: ObjectProperty,
    ) -> RuleResult<()> {
        if !f3::active_in(&self.units) || building_index >= f3_props::count_in(&self.units) {
            return Err(RuleError::NotAvailable);
        }
        match prop {
            ObjectProperty::Health(v) if !v.is_finite() || v < 0.0 => {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::MaxHealth(v) if !v.is_finite() || v <= 0.0 => {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::Team(t)
                if t.fract() != 0.0
                    || !(0.0..crate::battle::spawning::TEAM_COUNT as f64).contains(&t) =>
            {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::MaxShield(v) if !v.is_finite() || v < 0.0 => {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::CurrentShield(v) | ObjectProperty::AddShield(v) if !v.is_finite() => {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::AiDamageThreshold(v) if !v.is_finite() => {
                return Err(RuleError::InvalidValue)
            }
            _ => {}
        }
        if let ObjectProperty::Health(value) = prop {
            if value == 0.0 {
                let owner = f3_props::owner_in(self, building_index);
                crate::battle::f4::set_attacker_in(&mut self.battle, &owner, Attacker::Null);
            }
            f3::with_services_in(self, |w, s| {
                if let Some(services) = s {
                    f3_props::command_hit_in(w, building_index, value, None, None, services);
                }
            });
            return Ok(());
        }
        f3_props::rule_property(self, building_index, prop)
    }

    /// Applies space-weapon damage directly to canonical `f3_props` building
    /// `building_index` (routing through shields, `AIDamageThreshold`,
    /// collision swap, and `Event::ObjectKilled`).
    pub fn space_damage_building(
        &mut self,
        building_index: usize,
        packet: &SpaceDamagePacket,
    ) -> SpaceDamageOutcome {
        let Some(mut space) = self.space.take() else {
            return SpaceDamageOutcome::default();
        };
        let out = space.damage_building_world(self, building_index, packet);
        space.drain_blasts(self);
        self.space = Some(space);
        out
    }

    /// Immediately destroys canonical `f3_props` building `building_index`.
    pub fn space_kill_building(&mut self, building_index: usize, attacker_unit: Option<SpaceOwner>) -> bool {
        let Some(facts) = building_core(self, building_index) else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        let cur_shield = self
            .space_building_shields(building_index)
            .map_or(0.0, |(cur, _, _)| cur);
        let lethal = SpaceDamagePacket {
            raw_damage: facts.max_health + cur_shield + 1.0,
            scales: [1.0; 5],
            shield_scale: 1.0,
            attacker_unit,
            attacker_team: 0,
            attacker_is_ai: false,
        };
        self.space_damage_building(building_index, &lethal).destroyed
    }

    /// Applies fusion cutter repair through canonical `f3_props`, refusing
    /// permanently unrepairable objects (`MaxHealth >= UNREPAIRABLE_MAX_HEALTH_THRESHOLD`)
    /// or enemy repairers.
    pub fn space_repair_building(
        &mut self,
        building_index: usize,
        amount: f64,
        repairer_team: i32,
    ) -> f64 {
        if !f3::active_in(&self.units) || !amount.is_finite() || amount <= 0.0 {
            return 0.0;
        }
        let Some(before) = building_core(self, building_index) else {
            return 0.0;
        };
        if !before.max_health.is_finite()
            || before.max_health <= 0.0
            || is_building_unrepairable(before.max_health)
            || is_space_building_unrepairable(self, building_index)
        {
            return 0.0;
        }
        if before.team != 0 && repairer_team != 0 && before.team != repairer_team {
            return 0.0;
        }
        let next_hp = v8math::min(before.max_health, before.health + amount);
        let gained = v8math::max(0.0, next_hp - before.health);
        if gained <= 0.0 {
            return 0.0;
        }
        f3::with_services_in(self, |w, s| {
            if let Some(services) = s {
                f3_props::space_heal_in(w, building_index, next_hp, services);
            }
        });
        if let Some(after) = building_core(self, building_index) {
            if !before.alive && after.alive {
                let life = f3_props::owner_in(self, building_index).life;
                if let Some(space) = self.space.as_deref_mut() {
                    if let Some(slot) = space
                        .building_slot_by_index
                        .get(building_index)
                        .copied()
                        .flatten()
                    {
                        space.buildings[slot].last_life = Some(life);
                        f3_props::restore_shield_after_rebuild(&mut self.units, building_index);
                    }
                    space.push_event(SpaceEvent::BuildingRespawned {
                        building: building_index,
                        life,
                        team: after.team,
                    });
                }
            }
        }
        gained
    }

    /// Looks up an indestructible proximity door index by script name.
    pub fn space_door_by_name(&self, name: &str) -> Option<usize> {
        self.space.as_deref()?.door_by_name(name)
    }

    /// Returns a read-only snapshot of an indestructible proximity door.
    pub fn space_door_snapshot(&self, door_id: usize) -> Option<SpaceDoorSnapshot> {
        self.space.as_deref()?.door_snapshot(door_id)
    }

    /// Sets the lock flag on proximity door `door_id`.
    pub fn space_set_door_locked(&mut self, door_id: usize, locked: bool) -> bool {
        let Some(mut space) = self.space.take() else {
            return false;
        };
        let ok = space.set_door_locked(door_id, locked, &mut self.collision, self.movement.flags_mut());
        if ok {
            space.publish_passages(self);
        }
        self.space = Some(space);
        ok
    }

    /// Sets the lock flag on a proximity door by script name.
    pub fn space_set_door_locked_by_name(&mut self, name: &str, locked: bool) -> bool {
        let Some(door_id) = self.space_door_by_name(name) else {
            return false;
        };
        self.space_set_door_locked(door_id, locked)
    }

    // ---- Remote Turret Chair Control (Canonical Alive Checks) ----

    /// Occupy a remote chair with a current nearby soldier and retain both building lives.
    pub fn space_board_terminal(&mut self, unit: &crate::gen::F3UnitKey, chair: usize) -> Option<SpaceTerminalSeat> {
        let u = unit.validate(&self.sim.store).ok()?;
        if !u.alive || u.combat.dead || u.removed || u.seat.is_some() || self.space_seat_for_unit(unit).is_some() { return None; }
        let team = u.team as i32;
        let is_human = u.human;
        let pos = self.space_unit_position(unit.reference())?;
        let building = self.space_building_snapshot(chair)?;
        let attachment = self.space()?.buildings.iter().find(|a| a.building_index == chair)?;
        let reach=attachment.radius + PROVISIONAL_BOARDING_REACH;
        if !building.alive || (building.team != 0 && building.team != team)
            || dist_sq(pos, attachment.center) > reach * reach {
            return None;
        }
        let owner = self.space_launch_owner(unit)?;
        if self.space()?.buildings.iter().any(|a| a.terminal.as_ref().and_then(|t| t.occupant).is_some_and(|p|p.owner==owner)) { return None; }
        let pilot = SpacePilotId { owner, team, is_human, repair_capable: false };
        let turret = self.space_enter_remote_terminal(chair, pilot)?;
        if let Some(u) = self.sim.store.unit.get_mut(unit.reference()) {
            u.combat.zoom_step = 0.0;
        }
        self.space_seat_chair_operator(chair, pos, unit.reference());
        Some(SpaceTerminalSeat { chair, chair_life: building.owner.life, turret,
            turret_life: f3_props::owner_in(self, turret).life, owner })
    }

    /// Remembers where a chair's new operator stood and puts his body in the
    /// chair's seat, when the chair shows its operator.
    fn space_seat_chair_operator(&mut self, chair: usize, feet: [f64; 3], unit: crate::store::Ref<crate::gen::Unit>) {
        let Some(att) = self.space.as_deref_mut().and_then(|s| s.buildings.iter_mut().find(|a| a.building_index == chair)) else { return };
        let Some(term) = att.terminal.as_mut() else { return };
        term.feet = Some(feet);
        let Some((at, yaw)) = chair_seat_world(att) else { return };
        if let Some(UnitBody::Soldier(body)) = self.sim.store.unit.get_mut(unit).map(|u| &mut u.soldier) {
            place_rider(body, at, [0.0; 3]);
            body.aim_yaw = yaw;
        }
    }

    /// Where the operator of chair `chair` stands: the point he returns to.
    pub(crate) fn space_terminal_feet(&self, chair: usize) -> Option<[f64; 3]> {
        self.space()?.buildings.iter().find(|b| b.building_index == chair)?.terminal.as_ref()?.feet
    }

    /// Frees the chair of `seat` while its occupant is still the seat's
    /// soldier, whatever became of its gun (destroyed, or rebuilt as another
    /// life): he leaves it.
    pub(crate) fn space_free_terminal(&mut self, seat: SpaceTerminalSeat) -> bool {
        let held = self.space().and_then(|s| s.buildings.iter().find(|b| b.building_index == seat.chair))
            .and_then(|b| b.terminal.as_ref()?.occupant).is_some_and(|p| p.owner == seat.owner);
        held && self.space_exit_remote_terminal(seat.chair)
    }

    pub(crate) fn current_terminal_seat(&self, seat: SpaceTerminalSeat) -> bool {
        if living_occupant(self, seat.owner).is_none() { return false; }
        let Some(space) = self.space() else { return false };
        let occupied = space.buildings.iter().find(|b| b.building_index == seat.chair)
            .and_then(|b| b.terminal.as_ref()).is_some_and(|t| t.remote_turret == Some(seat.turret) &&
                t.occupant.is_some_and(|p| p.owner == seat.owner));
        occupied && self.space_building_snapshot(seat.chair).is_some_and(|v| v.alive && v.owner.life == seat.chair_life)
            && self.space_building_snapshot(seat.turret).is_some_and(|v| v.alive && v.owner.life == seat.turret_life)
    }

    /// A chair's input to its gun: the aim and the trigger.
    pub fn space_control_terminal(&mut self, seat: SpaceTerminalSeat, direction: [f64;3], trigger: bool) -> bool {
        self.space_control_terminal_scaled(seat, direction, trigger, None)
    }

    /// The same with the spread scale a bot's skill hands the gun (a player's
    /// gun takes none).
    pub fn space_control_terminal_scaled(&mut self, seat: SpaceTerminalSeat, direction: [f64;3], trigger: bool, spread_scale: Option<f64>) -> bool {
        self.current_terminal_seat(seat) && direction.iter().all(|n|n.is_finite())
            && self.space_set_remote_turret_input(seat.turret, direction, trigger, spread_scale)
    }

    /// The lock key of a player in a chair: it picks a target for his gun.
    pub fn space_hold_terminal_lock(&mut self, seat: SpaceTerminalSeat, held: bool) {
        if !self.current_terminal_seat(seat) { return; }
        let chair = self.space.as_deref_mut().and_then(|s| s.buildings.iter_mut().find(|b| b.building_index == seat.chair));
        if let Some(chair) = chair.and_then(|b| b.terminal.as_mut()) { chair.lock_held = held; }
    }

    pub fn space_leave_terminal(&mut self, seat: SpaceTerminalSeat) -> bool {
        self.current_terminal_seat(seat) && self.space_exit_remote_terminal(seat.chair)
    }

    pub fn space_cycle_terminal(&mut self, seat: SpaceTerminalSeat, next: bool) -> Option<SpaceTerminalSeat> {
        if !self.current_terminal_seat(seat) { return None; }
        let (chair,turret) = self.space_cycle_remote_terminal(seat.chair, next)?;
        Some(SpaceTerminalSeat { chair, turret, chair_life:f3_props::owner_in(self,chair).life,
            turret_life:f3_props::owner_in(self,turret).life, owner:seat.owner })
    }

    /// Seats `pilot` into remote turret terminal `terminal_building_index`,
    /// binding them to its `RemoteGameObject` exterior turret if both are
    /// canonically alive and unoccupied.
    fn space_enter_remote_terminal(
        &mut self,
        terminal_building_index: usize,
        pilot: SpacePilotId,
    ) -> Option<usize> {
        if !building_core(self, terminal_building_index)?.alive {
            return None;
        }
        let turret_bidx = {
            let space = self.space.as_deref()?;
            let term_att = space
                .buildings
                .iter()
                .find(|b| b.building_index == terminal_building_index)?;
            let term = term_att.terminal.as_ref()?;
            if term.occupant.is_some() {
                return None;
            }
            term.remote_turret?
        };
        if !building_core(self, turret_bidx)?.alive {
            return None;
        }
        let space = self.space.as_deref_mut()?;
        {
            let t_att = space
                .buildings
                .iter_mut()
                .find(|b| b.building_index == turret_bidx)?;
            let t = t_att.turret.as_mut()?;
            if t.pilot_type != SpaceTurretPilotType::Remote || t.remote_operator.is_some() {
                return None;
            }
            t.remote_operator = Some(pilot);
        }
        if let Some(term_att) = space
            .buildings
            .iter_mut()
            .find(|b| b.building_index == terminal_building_index)
        {
            if let Some(term) = term_att.terminal.as_mut() {
                term.seat_player(Some(pilot));
            }
        }
        Some(turret_bidx)
    }

    /// Exits the occupant from `terminal_building_index`, releasing its turret.
    fn space_exit_remote_terminal(&mut self, terminal_building_index: usize) -> bool {
        let Some(space) = self.space.as_deref_mut() else {
            return false;
        };
        let mut left = None;
        let Some(turret_bidx) = space
            .buildings
            .iter_mut()
            .find(|b| b.building_index == terminal_building_index)
            .and_then(|att| {
                let seated = chair_seat_world(att).is_some();
                let term = att.terminal.as_mut()?;
                let pilot = term.seat_player(None)?;
                let feet = term.feet.take();
                left = feet.filter(|_| seated).map(|feet| (pilot.owner, feet));
                term.remote_turret
            })
        else {
            return false;
        };
        // A seated operator gets up where he stood when he took the chair.
        if let Some((owner, feet)) = left {
            if let Some(unit) = living_occupant(self, owner) {
                if let Some(UnitBody::Soldier(body)) = self.sim.store.unit.get_mut(unit).map(|u| &mut u.soldier) {
                    place_rider(body, feet, [0.0; 3]);
                }
            }
        }
        let Some(space) = self.space.as_deref_mut() else {
            return false;
        };
        if let Some(t) = space
            .buildings
            .iter_mut()
            .find(|b| b.building_index == turret_bidx)
            .and_then(|att| att.turret.as_mut())
        {
            t.remote_operator = None;
            t.pending_remote_fire = false;
            t.pending_remote_aim = None;
            t.pending_remote_spread_scale = None;
        }
        true
    }

    /// Cycles a seated remote turret operator to the next (`next == true`) or
    /// previous (`next == false`) linked terminal in the ship's chair ring.
    fn space_cycle_remote_terminal(
        &mut self,
        terminal_building_index: usize,
        next: bool,
    ) -> Option<(usize, usize)> {
        let (pilot, start_neighbor) = {
            let space = self.space.as_deref()?;
            let term = space
                .buildings
                .iter()
                .find(|b| b.building_index == terminal_building_index)?
                .terminal
                .as_ref()?;
            let pilot = term.occupant?;
            let neighbor = if next {
                term.next_terminal
            } else {
                term.prev_terminal
            }?;
            (pilot, neighbor)
        };

        let mut cursor = start_neighbor;
        let mut chosen: Option<(usize, usize)> = None;
        for _ in 0..16 {
            if cursor == terminal_building_index {
                break;
            }
            let cand_alive = building_core(self, cursor).is_some_and(|f| f.alive);
            let (cand_unocc, cand_turret, step_next) = {
                let space = self.space.as_deref()?;
                let Some(cand_term) = space
                    .buildings
                    .iter()
                    .find(|b| b.building_index == cursor)
                    .and_then(|b| b.terminal.as_ref())
                else {
                    break;
                };
                (
                    cand_term.occupant.is_none(),
                    cand_term.remote_turret,
                    if next {
                        cand_term.next_terminal
                    } else {
                        cand_term.prev_terminal
                    },
                )
            };
            if cand_alive && cand_unocc {
                if let Some(tid) = cand_turret {
                    let turret_alive = building_core(self, tid).is_some_and(|f| f.alive);
                    let turret_ready = self.space.as_deref().is_some_and(|sp| {
                        sp.buildings
                            .iter()
                            .find(|b| b.building_index == tid)
                            .and_then(|b| b.turret.as_ref())
                            .is_some_and(|t| {
                                t.pilot_type == SpaceTurretPilotType::Remote
                                    && t.remote_operator.is_none()
                            })
                    });
                    if turret_alive && turret_ready {
                        chosen = Some((cursor, tid));
                        break;
                    }
                }
            }
            let Some(nxt) = step_next else {
                break;
            };
            cursor = nxt;
        }

        let (new_terminal, new_turret) = chosen?;
        // He moves to the chair he now holds: its seat, or its middle when it
        // has none, so the chair he leaves is never where he stands.
        let feet = self.space().and_then(|s| s.buildings.iter().find(|b| b.building_index == new_terminal))
            .map(|b| chair_seat_world(b).map_or(b.center, |(at, _)| at));
        self.space_exit_remote_terminal(terminal_building_index);
        let bound = self.space_enter_remote_terminal(new_terminal, pilot)?;
        debug_assert_eq!(bound, new_turret);
        if let (Some(feet), Some(unit)) = (feet, living_occupant(self, pilot.owner)) {
            self.space_seat_chair_operator(new_terminal, feet, unit);
        }
        Some((new_terminal, new_turret))
    }

    /// Sets per-tick aim direction and fire trigger on a remote-operated turret.
    fn space_set_remote_turret_input(
        &mut self,
        turret_building_index: usize,
        aim_dir: [f64; 3],
        fire: bool,
        spread_scale: Option<f64>,
    ) -> bool {
        let Some(t) = self
            .space
            .as_deref_mut()
            .and_then(|s| {
                s.buildings
                    .iter_mut()
                    .find(|b| b.building_index == turret_building_index)
            })
            .and_then(|att| att.turret.as_mut())
        else {
            return false;
        };
        if t.remote_operator.is_none() {
            return false;
        }
        let len = v8math::hypot3(aim_dir[0], aim_dir[1], aim_dir[2]);
        if len > 1e-6 {
            t.pending_remote_aim = Some([aim_dir[0] / len, aim_dir[1] / len, aim_dir[2] / len]);
        }
        t.pending_remote_fire = fire;
        t.pending_remote_spread_scale = spread_scale;
        true
    }

    /// Computes a deterministic 64-bit digest covering both `SpaceBattlefield`
    /// state and canonical `f3_props` building state.
    pub fn space_state_digest(&self) -> Option<Wide> {
        Some(self.space.as_deref()?.state_digest(Some(self)))
    }

    /// Casts a ray against the active 2005 space collision world.
    pub fn space_ray_hit(
        &mut self,
        ray: Ray,
        far: f64,
        ignore: i32,
    ) -> Option<(i32, crate::collision::Hit)> {
        let world_id = self.space.as_deref()?.collision_world as u32;
        self.collision.ray_hit(world_id, ray, far, ignore)
    }

    /// Reads the live world-space AABB of collision kernel body `body`.
    pub fn space_body_bounds(&self, body: u32) -> Option<[f64; 6]> {
        self.collision
            .state
            .bodies
            .get(body as usize)
            .map(|b| b.bounds)
    }

    /// Reads the live enabled flag of collision kernel body `body`.
    pub fn space_body_enabled(&mut self, body: u32) -> Option<bool> {
        let world_id = self.space.as_deref().map_or(0, |s| s.collision_world);
        let order = self
            .collision
            .state
            .worlds
            .get(world_id)
            .and_then(|w| w.order.iter().position(|&s| s == body));
        let idx = order.unwrap_or(body as usize);
        self.movement.flags_mut().get(idx).map(|&f| f != 0)
    }

    /// Appends snapshots of all live on-foot units in the world into `out`.
    pub fn space_live_soldiers(&self, out: &mut Vec<SpaceSoldierTarget>) {
        out.clear();
        for (unit_ref, unit) in self.sim.store.unit.iter() {
            if unit.combat.dead || unit.removed || unit.seat.is_some() {
                continue;
            }
            let (pos, vel) = match &unit.soldier {
                UnitBody::Soldier(s) => (s.position, s.velocity),
                UnitBody::Droideka(d) => (d.position, d.velocity),
            };
            let center = if unit.bounds.radius > 0.0 {
                unit.bounds.center
            } else {
                [pos[0], pos[1] + 0.9, pos[2]]
            };
            out.push(SpaceSoldierTarget {
                unit: unit_ref,
            life: unit.generation,
            center, radius: unit.bounds.radius,
                team: unit.team as i32,
                is_human: unit.human,
                aim_miss_radius: self.ai.soldier_aim_miss_radius(unit_ref, unit.generation, unit.controller),
                position: pos,
                velocity: vel,
            });
        }
    }

    /// Returns `(prev_matrix, live_matrix)` for an animated prop instance
    /// (such as an orbiting frigate) so drawing interpolates on the single
    /// authoritative 60 Hz simulation clock.
    pub fn space_animated_transform_pair(
        &self,
        prop_instance: usize,
    ) -> Option<([f64; 16], [f64; 16])> {
        self.space
            .as_deref()?
            .world_anims
            .transform_pair_for_instance(prop_instance)
    }

    /// Returns all animated space objects updated by the simulation tick.
    pub fn space_animated_objects(&self) -> &[AnimatedObject] {
        self.space
            .as_deref()
            .map_or(&[], |s| s.world_anims.objects.as_slice())
    }

    /// Steps only the 2005 space layer (`step_world_in`) on this `World`.
    /// Used by allocation-counting benchmarks to isolate space-layer heap
    /// traffic on a live admitted world; full battles advance via `World::step`.
    pub fn space_step_tick(&mut self, dt: f64) -> bool {
        if self.space.is_none() {
            return false;
        }
        step_world_in(self, dt);
        if f3::active_in(&self.units) { f3_props::advance_mission_shields(&mut self.units, dt); }
        true
    }

    /// Returns a live canonical on-foot unit reference whose intent is driven
    /// through foreign unit rows (preferring the registered viewpoint unit).
    pub fn space_viewpoint_unit(&self) -> Option<crate::store::Ref<crate::gen::Unit>> {
        if f3::active_in(&self.units) {
            if let Some(vp) = f3::registered_viewpoint_in(&self.units) {
                if !f3::native_intent_owned_in(&self.units, vp)
                    && self
                        .sim
                        .store
                        .unit
                        .get(vp)
                        .is_some_and(|u| u.alive && !u.combat.dead && !u.removed && u.seat.is_none())
                {
                    return Some(vp);
                }
            }
        }
        self.sim
            .store
            .unit
            .iter()
            .find(|(r, u)| {
                u.alive
                    && !u.combat.dead
                    && !u.removed
                    && u.seat.is_none()
                    && (!f3::active_in(&self.units) || !f3::native_intent_owned_in(&self.units, *r))
            })
            .map(|(r, _)| r)
    }

    /// Reads the live world position of canonical unit `unit`.
    pub fn space_unit_position(&self, unit: crate::store::Ref<crate::gen::Unit>) -> Option<[f64; 3]> {
        let u = self.sim.store.unit.get(unit)?;
        Some(match &u.soldier {
            UnitBody::Soldier(s) => s.position,
            UnitBody::Droideka(d) => d.position,
        })
    }

    /// Applies movement and firing intent to a canonical
    /// `World` unit so `World::step` drives it across real ship collision decks.
    #[allow(clippy::too_many_arguments)]
    pub fn space_drive_unit(
        &mut self,
        unit: crate::store::Ref<crate::gen::Unit>,
        yaw: Option<f64>,
        forward: f64,
        right: f64,
        fire_primary: bool,
        aim: Option<[f64; 3]>,
    ) -> Option<[f64; 3]> {
        self.space_drive_unit_weapons(unit,yaw,forward,right,[fire_primary,false],aim)
    }

    /// Apply the native primary and secondary soldier triggers during a boarding action.
    /// An absolute yaw writes the soldier's aim yaw. An aim vector uses the
    /// native bot aim override. Connected players also receive trigger and
    /// movement edges through their input bank.
    #[allow(clippy::too_many_arguments)]
    pub fn space_drive_unit_weapons(
        &mut self,
        unit: crate::store::Ref<crate::gen::Unit>,
        yaw: Option<f64>,
        forward: f64,
        right: f64,
        fire: [bool;2],
        aim: Option<[f64; 3]>,
    ) -> Option<[f64; 3]> {
        let (is_network_human, generation, pos) = {
            let u = self.sim.store.unit.get_mut(unit)?;
            if u.combat.dead || u.removed {
                return None;
            }
            if let Some(y) = yaw {
                match &mut u.soldier {
                    UnitBody::Soldier(s) => s.aim_yaw = y,
                    UnitBody::Droideka(d) => d.aim_yaw = y,
                }
            }
            u.intent.forward = forward;
            u.intent.right = right;
            u.intent.turn = 0.0;
            u.intent.buttons = fire.map(f64::from);
            u.intent.aim = aim;
            let pos = match &u.soldier {
                UnitBody::Soldier(s) => s.position,
                UnitBody::Droideka(d) => d.position,
            };
            (u.network_human == Some(true), u.generation, pos)
        };
        if self.input.players.active && is_network_human {
            let mut matched = None;
            for i in 0..self.input.players.order.len() {
                let key = self.input.players.order[i];
                let handle = self
                    .input
                    .players
                    .pool
                    .get(key)
                    .and_then(|p| p.character.clone());
                let is_match = handle.as_ref().is_some_and(|h| {
                    crate::battle::f4_connections::wire_view_in(
                        &self.battle,
                        &self.sim.store,
                        h,
                    )
                    .and_then(|v| v.unit)
                        == Some(unit)
                });
                if is_match {
                    matched = Some(key);
                    break;
                }
            }
            if let Some(key) = matched {
                let mut down = [crate::store::StrId(0); 4];
                let mut n = 0usize;
                if let Some(names) = self.input.players.names.as_ref() {
                    if forward > 0.5 {
                        down[n] = names.forward[0][0];
                        n += 1;
                    } else if forward < -0.5 {
                        down[n] = names.forward[1][0];
                        n += 1;
                    }
                    if right > 0.5 {
                        down[n] = names.right[0][0];
                        n += 1;
                    } else if right < -0.5 {
                        down[n] = names.right[1][0];
                        n += 1;
                    }
                    if fire[0] {
                        down[n] = names.fire_primary[0];
                        n += 1;
                    }
                    if fire[1] { down[n]=names.fire_secondary[0];n+=1; }
                }
                let tick = self.space().map_or(1., |s| f64::from(s.tick) + 1.);
                if let Some(p) = self.input.players.pool.get_mut(key) {
                    let epoch = v8math::max(p.controls.epoch, 1.0);
                    let seq = p.controls.sequence + 1.0;
                    let _ = p.controls.accept(epoch, seq, generation, &down[..n], &[]);
                    if p.reliable_fire {
                        for (channel, pressed) in fire.into_iter().enumerate() {
                            let state = &mut p.fire.state;
                            let previous = state.queue.iter().rev()
                                .find(|edge| edge.button == channel as f64 && edge.generation == generation)
                                .map_or(state.buttons[channel] > 0., |edge| edge.pressed);
                            if previous == pressed { continue; }
                            let edge = crate::gen::IfEdge { id: state.received + 1., generation, tick,
                                button: channel as f64, pressed, ..Default::default() };
                            if !crate::input::fire::push(state, Some(edge), true, true, true, tick) { return None; }
                        }
                    }
                    p.heard(tick * 1000. * SPACE_FIXED_DT);
                }
            }
        }
        Some(pos)
    }

    /// Prepares the unit frame handle needed by `World::step` in headless tests.
    pub fn prepare_units_step(&mut self) -> Option<u32> {
        self.prepare_foreign_unit_rows()
    }

    /// Installs a synthetic `SpaceBattlefield` built against this world's
    /// collision owner and movement flags (used by integration tests).
    #[doc(hidden)]
    pub fn space_install_synthetic(
        &mut self,
        build: impl FnOnce(&mut CollisionOwner, &mut [u8]) -> SpaceBattlefield,
    ) {
        let bf = build(&mut self.collision, self.movement.flags_mut());
        bind_blast_asteroids(&mut self.collision, &bf.world_anims);
        self.space = Some(Box::new(bf));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::battle::rules::events::{Event, EventQueue, EventRules, NamedObject, RuleActions};
    use crate::gen::*;
    use crate::space::bounds::SpaceBounds;
    use crate::space::flight::{install_bounds_box_tree, SpaceWeaponSpec};
    use crate::space::objects::{SpaceTerminalState, SpaceTurretState, TurretTargetFilter};
    use crate::store::Ref;
    use bfe_content::bvh::{build as build_bvh, Positions};
    use bfe_content::install::CollisionKernel;
    use std::cell::RefCell;
    use std::rc::Rc;
    #[test]
    fn a_steered_rocket_outside_is_lost_once_its_own_leaving_time_runs_out() {
        // Invented steps of a quarter second: the timer starts at 13/6 s outside.
        let mut timer = -1.0;
        let mut lost_at = None;
        for step in 1..=12 {
            if guided_out_of_bounds_step(&mut timer, true, 0.25) {
                lost_at = Some(step);
                break;
            }
        }
        assert_eq!(lost_at, Some(9), "2.1667 s at 0.25 s a step");
        let mut back = -1.0;
        assert!(!guided_out_of_bounds_step(&mut back, true, 0.25));
        assert!(!guided_out_of_bounds_step(&mut back, false, 0.25));
        assert_eq!(back, -1.0, "back inside, the time starts again");
    }


    pub(crate) fn make_synthetic_f3_world() -> (Box<World>, usize) {
        let mut w = World::new();
        let empty_bvh = build_bvh(Positions::F32(&[]), &[]);
        let empty_pos = w.collision.positions(&[]);
        let empty_tree = w.collision.tree(empty_pos, &[], &empty_bvh);
        let coll_world = w.collision.world_new(empty_tree, -1, -1);
        w.fleet.collision = Some(crate::vehicles::native::Collision::new(
            coll_world as usize,
            None,
        ));
        w.units.map_world_bounds = Some(crate::units::damage::MapWorldBounds {
            min: [-2000.0, -1800.0, -2000.0],
            max: [2000.0, 1800.0, 2000.0],
        });
        f3::f3_init_in(&mut w, coll_world, f64::NAN, 0);
        w.sim.calls.result(2, |row, _| row.copy_from_slice(&[7.0, 0.0]));
        crate::combat::module::cmb_class_in(&mut w, 0);
        w.sim.calls.result(F3UnitItems::WORDS, |r, h| F3UnitItems::default().put(r, h));
        crate::units::f3_items::f3_unit_items_in(&mut w);
        w.sim.store.battle = crate::battle::rules::new_battle(Default::default(), 1.0, 2.0);
        (w, coll_world as usize)
    }

    pub(crate) fn add_synthetic_box(
        w: &mut World,
        coll_world: usize,
        min: [f64; 3],
        max: [f64; 3],
        enabled: bool,
    ) -> (Ref<Body>, u32) {
        let tree = install_bounds_box_tree(&mut w.collision, min, max);
        let body = w.collision.body_new(tree, 0) as u32;
        w.collision
            .body_offset(body, (body as f64 + 1.0) * 16777216.0);
        let io = w.collision.io_mut();
        io[20..23].copy_from_slice(&min);
        io[23..26].copy_from_slice(&max);
        w.collision.body_set(body);
        w.collision.state.worlds[coll_world].order.push(body);
        w.collision.state.worlds[coll_world].version += 1;
        let order = w.collision.state.worlds[coll_world].order.len() - 1;
        w.movement.flags_mut()[order] = u8::from(enabled);
        w.collision.enable_body(body, enabled);
        let slot = Ref::<Body>::new(body, 1);
        let coll = w.fleet.collision.as_mut().unwrap();
        assert!(coll.bind_body(slot, body));
        (slot, body)
    }

    pub(crate) fn add_synthetic_building(
        w: &mut World,
        index: u32,
        team: f64,
        max_health: f64,
        pos: [f64; 3],
        bodies: [Option<Ref<Body>>; 3],
        has_destroyed: bool,
    ) -> F4Handle {
        let mut matrix = Matrix4::default().elements;
        matrix[12] = pos[0];
        matrix[13] = pos[1];
        matrix[14] = pos[2];
        let b_ref = Ref::<Building>::new(index, 1);
        let settings = PbSettings {
            kind: PbKind::Building,
            max_health,
            respawn_time: 999_999.0,
            built_add_health: 0.0,
            regenerates: false,
            has_destroyed,
            has_unbuilt: false,
            has_explosion: false,
            matrix,
            models: vec![
                Some(PbModel {
                    sphere: None,
                    low: Some([-2.0, -2.0, -2.0]),
                    high: Some([2.0, 2.0, 2.0]),
                }),
                has_destroyed.then_some(PbModel {
                    sphere: None,
                    low: Some([-2.0, -2.0, -2.0]),
                    high: Some([2.0, 0.5, 2.0]),
                }),
                None,
            ],
        };
        let state = F3BuildingState {
            index,
            state: PbStateName::Built,
            health: max_health,
            add_health: 0.0,
            attacker: Attacker::Undefined,
            generation: Some(1.0),
            team,
            target_team: team,
            gunner: None,
            trap_mode: false,
            trap_state: TrState::default(),
        };
        let live = F4BuildingBirth {
            settings: settings.clone(),
            state: PbStation {
                building: PbState {
                    state: PbStateName::Built,
                    health: max_health,
                    add_health: 0.0,
                    last_attacker: PbIdentity::default(),
                    target_generation: Some(1.0),
                },
                mode: PbMode::Waiting,
                ..Default::default()
            },
            supply: None,
            crew: false,
            damaged: false,
            attacker: Attacker::Undefined,
        };
        let key = w.sim.strings.intern_str(&format!("l{index}"));
        let setup = F3BuildingSetup {
            index,
            target: RepairTarget::Building(b_ref),
            member: None,
            key,
            settings,
            state,
            live,
            trap: None,
            bodies: bodies.to_vec(),
            explosion: None,
            damaged: false,
            category: 0,
            kind: 0.0,
            trap_sphere: None,
        };
        w.sim
            .calls
            .result(F3BuildingSetup::WORDS, |row, heap| setup.put(row, heap));
        f3_props::f3_building_in(w);
        f3_props::owner_in(w, index as usize)
    }

    pub(crate) fn prepare_synthetic_tail(w: &mut World) {
        w.sim
            .calls
            .result(F4LiveSetup::WORDS, |r, h| F4LiveSetup::default().put(r, h));
        crate::battle::f4_live::f4_live_init_in(w);
        w.sim
            .calls
            .result(F4BattleSetup::WORDS, |r, h| F4BattleSetup::default().put(r, h));
        crate::battle::f4_core::f4_battle_init_in(w);
        let setup = F4TailSetup {
            boundary: BfConfig::default(),
            registry_capacity: w.sim.store.units.list.len() as u32,
            ..Default::default()
        };
        w.sim
            .calls
            .result(F4TailSetup::WORDS, |r, h| setup.put(r, h));
        crate::battle::f4_tail::f4_tail_init_in(w);
        w.sim.calls.result(F4UnitClass::WORDS, |r, h| {
            F4UnitClass {
                captures: true,
                ..Default::default()
            }
            .put(r, h)
        });
        crate::battle::f4_tail::f4_tail_unit_class_in(w);
    }

    /// A prepared vehicle pack with one invented craft: a hull both soldiers
    /// and shots meet, and beside it one box each for ordnance, flyers,
    /// soldiers, and vehicles, buildings and terrain, 10 m apart along x.
    pub(crate) fn invented_hull_pack() -> bfe_content::vehicle_pack::Swbf2VehiclePack {
        let boxed = |name: &str, x: f64, mask: u32| {
            let p: Vec<String> = [[-1, -1, -1], [1, -1, -1], [1, 1, -1], [-1, 1, -1], [-1, -1, 1], [1, -1, 1], [1, 1, 1], [-1, 1, 1]]
                .iter()
                .map(|c| format!("[{},{},{}]", c[0], c[1], c[2]))
                .collect();
            format!(
                r#"{{"name":"{name}","parent":"root","joint":0,"kind":4,"size":[1,1,1],"mask":{mask},"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,{x},0,0,1],"positions":[{}],"indices":[0,2,1,0,3,2,4,5,6,4,6,7,0,1,5,0,5,4,2,3,7,2,7,6,0,4,7,0,7,3,1,2,6,1,6,5]}}"#,
                p.join(",")
            )
        };
        let bodies = [("hull", 0.0, 17), ("shot", 10.0, 16), ("wing", 20.0, 32), ("foot", 30.0, 1), ("bump", 40.0, 14)].map(|(n, x, m)| boxed(n, x, m)).join(",");
        let pack = format!(
            r#"{{"family":"swbf2","version":1,"classes":{{"test_craft":{{"base":"flyer","model":"test_hull","collisionModel":"test_hull"}}}},"models":{{"test_hull":{{"skeleton":[{{"name":"root","parent":null,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}}],"meshes":[],"primitives":[{bodies}]}}}}}}"#
        );
        bfe_content::vehicle_pack::Swbf2VehiclePack::from_value(&bfe_content::json::parse(&pack).unwrap(), "test/vehicles.json").unwrap()
    }

    #[test]
    fn a_beam_that_passes_through_hurts_each_craft_and_soldier_on_its_way_once_and_ends_at_a_wall() {
        // Two enemy craft, one of the beam's own side between them and an enemy
        // soldier along the beam before the wall, an enemy craft behind it.
        // A 0.5 s beam stays active for 30 ticks, dealing 1/30 of base_damage
        // per tick and summing to base_damage across its full life_span.
        let beam = SpaceProjectile { kind: SpaceOrdnanceKind::Beam, velocity: [0.0, 0.0, 300.0], life_span: 0.5, base_damage: 23.0, ..Default::default() };
        let lost = |bodies: bool, pass_through: bool| {
            let craft = [(2, [0.0, 0.0, 20.0]), (1, [0.5, 0.0, 40.0]), (2, [0.0, 0.5, 60.0]), (2, [0.0, 0.0, 130.0])];
            let mut w = round_scene(SpaceFlightProfile::default(), &craft, bodies, |_| vec![]);
            let soldier = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 75.0]);
            let health = w.space().unwrap().fighters[0].health;
            w.space_mut().unwrap().ordnance.spawn(SpaceProjectile { active: true, owner_team: 1, pass_through, ..beam });
            // Tick 1: beam stays active and applies only 1/30 of base_damage.
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            assert_eq!(w.space().unwrap().ordnance.active_count(), 1, "beam must stay active over its life_span");
            let tick1_lost = health - w.space().unwrap().fighters[0].health;
            assert!((tick1_lost - 23.0 / 30.0).abs() < 1e-6, "tick 1 damage {tick1_lost}");
            let first_tick_struck: Vec<&'static str> = w.space().unwrap().impacts.iter()
                .filter(|i| matches!(i.cause, SpaceImpactCause::Round { .. }))
                .map(|i| match i.target {
                    SpaceImpactTarget::Fighter { .. } => "craft",
                    SpaceImpactTarget::Soldier => "soldier",
                    SpaceImpactTarget::Building { .. } => "object",
                    SpaceImpactTarget::Surface { .. } => "surface",
                })
                .collect();
            let mut ticks = 1usize;
            while w.space().unwrap().ordnance.active_count() > 0 && ticks < 120 {
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                ticks += 1;
            }
            assert_eq!(ticks, 30, "0.5 s beam at 60 Hz should run 30 ticks");
            assert_eq!(w.space().unwrap().ordnance.active_count(), 0);
            let mut total: Vec<f64> = w.space().unwrap().fighters.iter().map(|f| health - f.health).collect();
            total.push(117.0 - w.sim.store.unit.get(soldier).unwrap().combat.health);
            (total, first_tick_struck.join(" "))
        };
        for bodies in [false, true] {
            let (l_pt, s_pt) = lost(bodies, true);
            assert_eq!(s_pt, "craft craft craft soldier surface");
            for (got, want) in l_pt.iter().zip([23.0, 0.0, 23.0, 0.0, 23.0]) {
                assert!((got - want).abs() < 1e-6, "pass_through={bodies} got {l_pt:?}");
            }
            let (l_no, s_no) = lost(bodies, false);
            assert_eq!(s_no, "craft");
            for (got, want) in l_no.iter().zip([23.0, 0.0, 0.0, 0.0, 0.0]) {
                assert!((got - want).abs() < 1e-6, "non-pass_through={bodies} got {l_no:?}");
            }
        }
    }

    #[test]
    fn a_passing_beam_keeps_ignoring_its_firer_and_every_craft_already_passed() {
        let beam = SpaceProjectile { kind: SpaceOrdnanceKind::Beam, pass_through: true, velocity: [0.0, 0.0, 300.0], life_span: 0.5, base_damage: 31.0, ..Default::default() };
        let enable_ff = |w: &mut World| {
            w.sim.calls.result(crate::gen::F3ImpactRules::WORDS, |r, h| crate::gen::F3ImpactRules { friendly_fire: true }.put(r, h));
            f3::f3_impact_rules_in(w);
        };

        // 1) A ship turret fires past a close soldier at an enemy craft beyond its own body.
        let mut turret_body = 0u32;
        let mut turret_life = 0.0f64;
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 40.0])], true, |w| {
            let cw = f3::collision_world_in(&w.units);
            let (bref, body) = add_synthetic_box(w, cw, [-2.0, -2.0, -1.0], [2.0, 2.0, 10.0], true);
            turret_body = body;
            turret_life = add_synthetic_building(w, 0, 1.0, 2300.0, [0.0, 0.0, 4.5], [Some(bref), None, None], false).life;
            let mut matrix = Matrix4::default().elements;
            matrix[12..15].copy_from_slice(&[0.0, 0.0, 4.5]);
            vec![SpaceBuildingAttachment {
                building_index: 0, instance: 0, name: "turret0".into(), class: "turret".into(),
                base: "armedbuilding".into(), bodies: [Some(body), None, None], animated_index: None,
                matrix, position: [0.0, 0.0, 4.5], center: [0.0, 0.0, 4.5], local_center_offset: [0.0; 3],
                radius: 5.0, sphere: None, visible: true, lock_on_enabled: false, ai_damage_threshold: 0.0,
                damage_category: SpaceDamageCategory::Building, death_explosion: None, last_life: None, last_alive: true,
                turret: None, terminal: None,
            }]
        });
        enable_ff(&mut w);
        let soldier = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 3.0]);
        let craft_hp = w.space().unwrap().fighters[0].health;
        let struck = let_fly(&mut w, SpaceProjectile {
            emitter: Some(combat::EmittingBody::Building { index: 0, life: turret_life }),
            ignore_body: Some(turret_body),
            ..beam
        });
        assert_eq!(&struck[..3], ["soldier", "craft", "surface"]);
        assert_eq!(struck.len(), 3 * 30);
        assert_eq!(2300.0 - w.space_building_snapshot(0).unwrap().health, 0.0);
        assert!((117.0 - w.sim.store.unit.get(soldier).unwrap().combat.health - 31.0).abs() < 1e-6);
        assert!((craft_hp - w.space().unwrap().fighters[0].health - 31.0).abs() < 1e-6);

        // 2) A gunship fires past a close soldier through its own body toward an enemy craft.
        let mut w = round_scene(SpaceFlightProfile::default(), &[(1, [0.0, 0.0, 5.0]), (2, [0.0, 0.0, 40.0])], true, |_| vec![]);
        enable_ff(&mut w);
        let soldier = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 1.5]);
        let own_gen = w.space().unwrap().fighters[0].generation;
        let own_body = w.space().unwrap().fighters[0].kernel_body;
        let own_hp = w.space().unwrap().fighters[0].health;
        let enemy_hp = w.space().unwrap().fighters[1].health;
        let struck = let_fly(&mut w, SpaceProjectile {
            emitter: Some(combat::EmittingBody::Fighter { index: 0, generation: own_gen }),
            ignore_body: own_body,
            ..beam
        });
        assert_eq!(&struck[..3], ["soldier", "craft", "surface"]);
        assert_eq!(struck.len(), 3 * 30);
        assert_eq!(own_hp - w.space().unwrap().fighters[0].health, 0.0);
        assert!((117.0 - w.sim.store.unit.get(soldier).unwrap().combat.health - 31.0).abs() < 1e-6);
        assert!((enemy_hp - w.space().unwrap().fighters[1].health - 31.0).abs() < 1e-6);

        // 3) Two overlapping enemy craft in front of a third craft and a wall.
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 20.0]), (2, [0.0, 0.0, 20.0]), (2, [0.0, 0.0, 50.0])], true, |_| vec![]);
        let hp = w.space().unwrap().fighters[0].health;
        let struck = let_fly(&mut w, beam);
        let lost: Vec<f64> = w.space().unwrap().fighters.iter().map(|f| hp - f.health).collect();
        assert_eq!(&struck[..4], ["craft", "craft", "craft", "surface"]);
        assert_eq!(struck.len(), 4 * 30);
        for d in lost {
            assert!((d - 31.0).abs() < 1e-6, "got {d}");
        }
    }

    #[test]
    fn soldiers_and_other_craft_meet_a_crafts_own_bodies_for_them() {
        // A craft of the invented pack on its pad, and a small one in the air.
        let (mut w, world_id) = make_synthetic_f3_world();
        let mut hull = SpaceFlightProfile { class_name: "test_craft".into(), ..Default::default() };
        attach_vehicle_pack_to_profile(&mut hull, Some(&invented_hull_pack()), &mut w.collision);
        let mut small = SpaceFlightProfile { contact_bounds_min: [-0.4; 3], contact_bounds_max: [0.4; 3], ..Default::default() };
        small.collision_tree = Some(install_bounds_box_tree(&mut w.collision, small.contact_bounds_min, small.contact_bounds_max));
        let profiles = vec![hull, small];
        let pad = SpaceVehiclePad {
            name: "apron".into(), team: 1, profile_index: 0, control_zone: String::new(),
            position: [0.0; 3], yaw: 0.0, matrix: Matrix4::default().elements,
            spawn_count: 1, spawn_time: 1e6, expire_time_enemy: 1e6, expire_time_field: 1e6,
            decay_time: 1e6, respawn_timer: 1e6, floor_y: 0.0,
        };
        let pads = vec![pad.clone(), SpaceVehiclePad { profile_index: 1, ..pad }];
        let fighters: Vec<SpaceFighter> = (0..2)
            .map(|i| {
                let body = w.collision.body_new(profiles[i].collision_tree.unwrap(), 1) as u32;
                w.collision.state.worlds[world_id].order.push(body);
                w.collision.state.worlds[world_id].version += 1;
                let f = SpaceFighter::spawned_on_pad(i, 1, i, &pads[i], i, &profiles[i], 0.0, None, Some(body));
                f.sync_collision_body(&profiles[i], &mut w.collision, world_id, w.movement.flags_mut());
                f
            })
            .collect();
        let bodies = w.collision.state.bodies.len();
        let home = fighters[0].position;
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            profiles, pads, fighters, vec![], vec![], world_id, bodies,
        )));
        let names = ["hull", "shot", "wing", "foot", "bump"];
        let at = |i: usize, z: f64| [home[0] + 10.0 * i as f64, home[1], home[2] + z];
        // Which of the five boxes stops a craft drifting at them.
        let mut stops = Vec::new();
        for (i, name) in names.into_iter().enumerate() {
            let f = &mut w.space_mut().unwrap().fighters[1];
            (f.alive, f.state, f.position, f.velocity) = (true, SpaceFlightState::Flying, at(i, -20.0), [0.0, 0.0, 90.0]);
            (f.health, f.contacts) = (f.max_health, 0);
            for _ in 0..40 {
                assert!(w.space_step_tick(SPACE_FIXED_DT));
            }
            if w.space().unwrap().fighters[1].contacts > 0 {
                stops.push(name);
            }
        }
        assert_eq!(stops, ["bump"]);
        w.space_mut().unwrap().fighters[1].position = [0.0, 0.0, 900.0];
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        // Which of them a soldier's walk, tested waist high, meets.
        let floor = |i: usize, z: f64| [at(i, z)[0], home[1] - 1.0, at(i, z)[2]];
        let met: Vec<&str> = (0..5).filter(|&i| w.space_walk_blocker(floor(i, -8.0), floor(i, 8.0), -1).is_some()).map(|i| names[i]).collect();
        assert_eq!(met, ["hull", "foot"]);
    }

    #[test]
    fn infantry_lock_sight_and_online_bolt_casts_during_soldier_step_meet_shot_hulls() {
        use crate::combat::targeting::Targets as _;
        let (mut w, world_id) = make_synthetic_f3_world();
        let mut hull = SpaceFlightProfile { class_name: "test_craft".into(), ..Default::default() };
        attach_vehicle_pack_to_profile(&mut hull, Some(&invented_hull_pack()), &mut w.collision);
        let pad = SpaceVehiclePad {
            name: "apron".into(), team: 1, profile_index: 0, control_zone: String::new(),
            position: [0.0; 3], yaw: 0.0, matrix: Matrix4::default().elements,
            spawn_count: 1, spawn_time: 1e6, expire_time_enemy: 1e6, expire_time_field: 1e6,
            decay_time: 1e6, respawn_timer: 1e6, floor_y: 0.0,
        };
        let body = w.collision.body_new(hull.collision_tree.unwrap(), 1) as u32;
        w.collision.state.worlds[world_id].order.push(body);
        w.collision.state.worlds[world_id].version += 1;
        let f = SpaceFighter::spawned_on_pad(0, 1, 0, &pad, 0, &hull, 0.0, None, Some(body));
        f.sync_collision_body(&hull, &mut w.collision, world_id, w.movement.flags_mut());
        let bodies = w.collision.state.bodies.len();
        let home = f.position;
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            vec![hull], vec![pad], vec![f], vec![], vec![], world_id, bodies,
        )));
        name_craft(&mut w);
        let target = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 8.0]);
        let names = ["hull", "shot", "wing", "foot", "bump"];
        let at = |i: usize, z: f64| [home[0] + 10.0 * i as f64, home[1], home[2] + z];

        // A crosshair looks for what rounds meet, but in Classic for the hull shown at the time:
        // the one its soldier walks against.
        for (drawn, expected) in [(false, vec!["hull", "foot"]), (true, vec!["hull", "shot"])] {
            w.space_mut().unwrap().drawn_hulls = drawn;
            let aimed: Vec<&str> = hulls_meet(&mut w, HullMeets::Soldiers, |w| (0..5).filter(|&i| {
                let from = at(i, -8.0);
                crate::units::native::cast_static_masked_in(w, world_id, &three::Vector3::new(from[0], from[1], from[2]),
                    &three::Vector3::new(0.0, 0.0, 1.0), 16.0, false, bfe_content::collision::mask::ORDNANCE).is_some()
            }).map(|i| names[i]).collect());
            assert_eq!(aimed, expected, "drawn={drawn}");
        }
        for (flying, expected_shots) in [(false, vec!["hull", "shot"]), (true, vec!["hull", "shot", "wing"])] {
            w.space_mut().unwrap().fighters[0].state = if flying { SpaceFlightState::Flying } else { SpaceFlightState::Landed };
            hulls_meet(&mut w, HullMeets::Soldiers, |w| {
                // Infantry lock-on sight tests shot hulls even inside the soldier phase.
                let sight_blocked: Vec<&str> = (0..5).filter(|&i| {
                    let from = three::Vector3::new(at(i, -8.0)[0], at(i, -8.0)[1], at(i, -8.0)[2]);
                    let to = three::Vector3::new(at(i, 8.0)[0], at(i, 8.0)[1], at(i, 8.0)[2]);
                    !crate::units::f3_sensors::Sensors { w }.sight(&from, &to, Member::Unit(target))
                }).map(|i| names[i]).collect();
                assert_eq!(sight_blocked, expected_shots, "flying={flying}");

                // Moving and full ordnance casts (used by rewound online bolts) test shot hulls too.
                for moving in [false, true] {
                    let hit: Vec<&str> = (0..5).filter(|&i| {
                        crate::units::native::ordnance_cast_in(w, world_id, at(i, -8.0), [0.0, 0.0, 1.0], 16.0, None, false, moving).is_some()
                    }).map(|i| names[i]).collect();
                    assert_eq!(hit, expected_shots, "flying={flying} moving={moving}");
                }

                // Soldier hulls stay restored for the rest of the soldier phase.
                let ray_hit_soldiers: Vec<&str> = (0..5).filter(|&i| {
                    let p = at(i, -8.0);
                    let ray = Ray { ox: p[0], oy: p[1], oz: p[2], dx: 0.0, dy: 0.0, dz: 1.0 };
                    w.collision.ray_hit(world_id as u32, ray, 16.0, -1).is_some()
                }).map(|i| names[i]).collect();
                assert_eq!(ray_hit_soldiers, ["hull", "foot"], "flying={flying}");
            });
        }
    }

    /// A parked craft whose collision hull closes the open bay it is drawn
    /// with. Classic keeps the hull; in any other battle rounds pass the opening
    /// from either side and still stop, from either side, where the craft is drawn.
    #[test]
    fn rounds_pass_a_parked_crafts_open_bay_both_ways_but_not_in_classic() {
        // The drawn bay: a front and a rear wall, open at both sides.
        let slab = |z: f32| [-1., -1., z, 1., -1., z, 1., 1., z, -1., 1., z];
        let positions = [slab(-1.2), slab(1.2)].concat();
        let indices = [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        for (drawn, state, open) in [
            (false, SpaceFlightState::Landed, false),
            (true, SpaceFlightState::Landed, true),
            (true, SpaceFlightState::TakingOff, false),
            (true, SpaceFlightState::Landing, false),
            (true, SpaceFlightState::Flying, false),
        ] {
            let (mut w, world_id) = make_synthetic_f3_world();
            let mut hull = SpaceFlightProfile { class_name: "test_craft".into(), ..Default::default() };
            attach_vehicle_pack_to_profile(&mut hull, Some(&invented_hull_pack()), &mut w.collision);
            if drawn {
                hull.parked_hull = flight::ParkedShots::install(&mut w.collision, &positions, &indices);
            }
            let pad = SpaceVehiclePad {
                name: "apron".into(), team: 1, profile_index: 0, control_zone: String::new(),
                position: [0.0; 3], yaw: 0.0, matrix: Matrix4::default().elements,
                spawn_count: 1, spawn_time: 1e6, expire_time_enemy: 1e6, expire_time_field: 1e6,
                decay_time: 1e6, respawn_timer: 1e6, floor_y: 0.0,
            };
            let body = w.collision.body_new(hull.collision_tree.unwrap(), 1) as u32;
            w.collision.state.worlds[world_id].order.push(body);
            w.collision.state.worlds[world_id].version += 1;
            let mut f = SpaceFighter::spawned_on_pad(0, 1, 0, &pad, 0, &hull, 0.0, None, Some(body));
            f.state = state;
            f.sync_collision_body(&hull, &mut w.collision, world_id, w.movement.flags_mut());
            let bodies = w.collision.state.bodies.len();
            let [x, y, z] = f.position;
            w.space = Some(Box::new(SpaceBattlefield::from_parts(
                SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
                vec![hull], vec![pad], vec![f], vec![], vec![], world_id, bodies,
            )));
            w.space_mut().unwrap().drawn_hulls = drawn;
            name_craft(&mut w);
            // Soldiers fire while the craft show them the hull they walk against. The crosshair's
            // ray, which their rounds converge on, meets what the rounds meet.
            let mut stopped = |from: [f64; 3], toward: [f64; 3], moving: bool| hulls_meet(&mut w, HullMeets::Soldiers, |w| {
                let round = crate::units::native::ordnance_cast_in(w, world_id, from, toward, 6.0, None, false, moving).is_some();
                let v = |p: [f64; 3]| three::Vector3::new(p[0], p[1], p[2]);
                let aim = crate::units::native::cast_static_masked_in(w, world_id, &v(from), &v(toward), 6.0, false,
                    bfe_content::collision::mask::ORDNANCE).is_some();
                assert_eq!(aim, round, "drawn={drawn} {state:?} moving={moving}");
                round
            });
            for moving in [false, true] {
                // Between a man in the bay and one 6 m off its open side.
                let through = [stopped([x, y, z], [-1., 0., 0.], moving), stopped([x - 6., y, z], [1., 0., 0.], moving)];
                assert_eq!(through, [!open; 2], "drawn={drawn} {state:?} moving={moving}");
                // Between the same man and one behind the drawn wall, which stands outside the
                // collision hull's own box.
                let walled = [stopped([x, y, z], [0., 0., 1.], moving), stopped([x, y, z + 6.], [0., 0., -1.], moving)];
                assert_eq!(walled, [true; 2], "drawn={drawn} {state:?} moving={moving}");
            }
        }
    }

    /// A man in the hull of a craft that stands landed gets out of it, whether it was made round
    /// him, landed on him, or he was in it already. Classic leaves him.
    #[test]
    fn nobody_stays_closed_in_a_parked_crafts_hull() {
        let feet = |w: &World, r| match &w.sim.store.unit.get(r).unwrap().soldier {
            UnitBody::Soldier(s) => s.position,
            UnitBody::Droideka(d) => d.position,
        };
        for how in ["made", "landed", "already in"] {
            for (drawn, deck) in [(false, true), (true, true), (true, false)] {
                let profile = SpaceFlightProfile {
                    bounds_min: [-2.0; 3], bounds_max: [2.0; 3], contact_bounds_min: [-2.0; 3], contact_bounds_max: [2.0; 3],
                    ..Default::default()
                };
                let rest = profile.rest_height();
                let mut w = round_scene(profile, &[(1, [0.0, rest, 0.0])], true, |w| {
                    if deck {
                        let world = f3::collision_world_in(&w.units);
                        add_synthetic_box(w, world, [-30.0, -1.0, -30.0], [30.0, 0.0, 30.0], true);
                    }
                    vec![]
                });
                name_craft(&mut w);
                // One inside, one beside the hull, one on it.
                let men = [[0.5, 0.0, 0.3], [2.6, 0.0, 0.0], [0.0, rest + 2.0, 0.0]].map(|[x, y, z]| (add_synthetic_soldier(&mut w, 1.0, [x, y + 0.9, z]), [x, y, z]));
                let space = w.space_mut().unwrap();
                space.drawn_hulls = drawn;
                match how {
                    "made" => {
                        (space.fighters[0].alive, space.fighters[0].health) = (false, 0.0);
                        space.pads[0].respawn_timer = SPACE_FIXED_DT * 3.5;
                    }
                    "landed" => {
                        space.fighters[0].state = SpaceFlightState::Landing;
                        space.fighters[0].position[1] += 0.02;
                    }
                    _ => space.fighters[0].state = SpaceFlightState::Landed,
                }
                let mut ticks = 0;
                loop {
                    assert!(w.space_step_tick(SPACE_FIXED_DT));
                    let f = &w.space().unwrap().fighters[0];
                    if f.alive && f.state == SpaceFlightState::Landed { break; }
                    let now = feet(&w, men[0].0);
                    assert!((0..3).all(|k| (now[k] - men[0].1[k]).abs() < 1e-6), "{how}: nobody moves before the craft stands");
                    ticks += 1;
                    assert!(ticks < 600, "{how} deck={deck}: the craft never stands");
                }
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6);
                for (man, at) in &men[1..] {
                    assert!(near(feet(&w, *man), *at), "{how} drawn={drawn}: outside the hull");
                }
                let now = feet(&w, men[0].0);
                let space = w.space().unwrap();
                let (f, p) = (&space.fighters[0], &space.profiles[0]);
                assert_eq!(f.encloses(p, &w.collision.state, now, 0.9), !drawn, "{how} deck={deck} at {now:?}");
                // One lying under the hull is free to crawl out; one upright there has it round his chest.
                let under = [0.5, f.position[1] - 2.5, 0.3];
                assert_eq!([0.3, 0.9].map(|middle| f.encloses(p, &w.collision.state, under, middle)), [false, true]);
                if !drawn {
                    assert!(near(now, men[0].1), "Classic leaves him");
                } else if deck {
                    assert!(now[1].abs() < 1e-6 && (now[0].abs() > 2.0 || now[2].abs() > 2.0), "{how}: beside it on the deck, not {now:?}");
                } else {
                    assert!(now[1] > f.position[1] + 2.0, "{how}: on its top where no side has a floor, not {now:?}");
                }
            }
        }
    }

    /// The place he is put is open: not the top of a hull that goes on above its contact box, and
    /// not inside the craft beside it. He is moved once and then falls as anyone does.
    #[test]
    fn a_freed_soldier_is_never_put_inside_another_hull() {
        // The hull soldiers meet reaches 5 m up, the contact box 2 m.
        let tall = SpaceFlightProfile {
            bounds_min: [-2.0; 3], bounds_max: [2.0, 5.0, 2.0], contact_bounds_min: [-2.0; 3], contact_bounds_max: [2.0; 3],
            ..Default::default()
        };
        let rest = tall.rest_height();
        let side = v8math::max(flight::PROVISIONAL_DISMOUNT_MIN_OFFSET, 2.0 + flight::PROVISIONAL_DISMOUNT_WING_PAD);
        for droid in [false, true] {
            // Where the craft beside it stands, if any, whether there is a deck, and where he is: in
            // the third he leaves the later craft to its right, where the first one is.
            for (beside, deck, at) in [(None, false, 0.0), (Some(side), true, 0.0), (Some(-side), true, -side), (Some(0.0), false, 0.0)] {
                let mut craft = vec![(1, [0.0, rest, 0.0])];
                // The last stands on the first one's top.
                craft.extend(beside.map(|x| (1, if x == 0.0 { [0.0, rest + 6.0, 0.0] } else { [x, rest, 0.0] })));
                let mut w = round_scene(tall.clone(), &craft, true, |w| {
                    if deck {
                        let world = f3::collision_world_in(&w.units);
                        add_synthetic_box(w, world, [-30.0, -1.0, -30.0], [30.0, 0.0, 30.0], true);
                    }
                    vec![]
                });
                let tree = install_bounds_box_tree(&mut w.collision, [-2.0; 3], [2.0, 5.0, 2.0]);
                name_craft(&mut w);
                let man = add_synthetic_soldier(&mut w, 1.0, [at, 0.9, 0.0]);
                if droid {
                    w.sim.store.unit.get_mut(man).unwrap().soldier = UnitBody::Droideka(crate::gen::Droideka { position: [at, 0.0, 0.0], ..Default::default() });
                }
                let space = w.space_mut().unwrap();
                space.drawn_hulls = true;
                space.profiles[0].soldier_tree = Some(tree);
                for f in &mut space.fighters { f.state = SpaceFlightState::Landed; }
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                let case = format!("droid={droid} beside={beside:?} deck={deck}");
                let (now, previous) = match &w.sim.store.unit.get(man).unwrap().soldier {
                    UnitBody::Soldier(s) => (s.position, None),
                    UnitBody::Droideka(d) => (d.position, Some(d.previous)),
                };
                let space = w.space().unwrap();
                assert!(space.encloser(&w.collision.state, now, 0.9).is_none(), "{case}: closed in at {now:?}");
                let own = &space.fighters[0];
                if deck {
                    assert!(now[1].abs() < 1e-6 && v8math::hypot3(now[0] - at, 0.0, now[2]) > 2.0, "{case}: on the deck, not {now:?}");
                } else {
                    let top = own.position[1] + if beside.is_some() { 11.0 } else { 5.0 };
                    assert!(now[1] > top && now[1] < top + 0.1, "{case}: on the top, not {now:?}");
                }
                // The rest of the tick aims at him where he now is, and nothing is drawn between.
                let target = space.soldier_cache.iter().find(|t| t.unit == man).unwrap();
                assert_eq!((target.position, target.velocity), (now, [0.0; 3]), "{case}");
                assert!((0..3).all(|k| (target.center[k] - now[k] - [0.0, 0.9, 0.0][k]).abs() < 1e-9), "{case}: {:?}", target.center);
                assert!(previous.is_none_or(|p| p == now), "{case}");
                // He falls and steps as he likes from then on.
                let moving = [0.5, -3.0, 0.25];
                match &mut w.sim.store.unit.get_mut(man).unwrap().soldier {
                    UnitBody::Soldier(s) => s.velocity = moving,
                    UnitBody::Droideka(d) => d.velocity = moving,
                }
                for _ in 0..3 { assert!(w.space_step_tick(SPACE_FIXED_DT)); }
                let after = match &w.sim.store.unit.get(man).unwrap().soldier {
                    UnitBody::Soldier(s) => (s.position, s.velocity),
                    UnitBody::Droideka(d) => (d.position, d.velocity),
                };
                assert_eq!(after, (now, moving), "{case}: moved once");
            }
        }
    }

    /// Names the craft's bodies as the battlefield's build does.
    fn name_craft(w: &mut World) {
        let space = w.space.take().unwrap();
        name_bodies(w, &space.fighters);
        w.space = Some(space);
    }

    #[test]
    fn a_craft_in_the_way_stops_a_soldiers_shot_and_a_bots_sight() {
        // A parked craft 18 m ahead, the wall 100 m ahead behind it.
        let mut w = round_scene(SpaceFlightProfile::default(), &[(1, [0.0, 0.0, 20.0])], true, |_| vec![]);
        name_craft(&mut w);
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        w.space_mut().unwrap().fighters[0].state = SpaceFlightState::Landed;
        let world_id = f3::collision_world_in(&w.units);
        let body = w.space().unwrap().fighters[0].kernel_body.unwrap() as usize;
        // A shot's cast, past the craft too, and the one a bolt makes each tick
        // for what moves.
        let mut shot = |z: f64, moving: bool| {
            crate::units::native::ordnance_cast_in(&mut w, world_id, [0.0, 0.0, z], [0.0, 0.0, 1.0], 300.0, None, false, moving)
                .map(|hit| (hit.distance, hit.body.is_some()))
        };
        assert_eq!((shot(0.0, false), shot(0.0, true)), (Some((18.0, true)), Some((18.0, true))));
        assert_eq!((shot(30.0, false), shot(30.0, true)), (Some((70.0, true)), None));
        // What a bot's line of sight is blocked by: the craft, not an open way.
        use crate::ai::owned::sight::{World as _, F3};
        let (ahead, up) = (three::Vector3::new(0.0, 0.0, 1.0), three::Vector3::new(0.0, 1.0, 0.0));
        let from = three::Vector3::new(0.0, 0.0, 0.0);
        let struck = w.fleet.collision.as_ref().unwrap().kernel_reference(body);
        assert!(struck.is_some());
        assert_eq!(F3.cast(&mut w, &from, &ahead, 60.0, None), Some(struck));
        assert_eq!(F3.cast(&mut w, &from, &up, 60.0, None), None);
    }

    #[test]
    fn a_bot_aboard_a_craft_sees_past_its_own_craft_and_its_targets_and_no_other() {
        use crate::ai::owned::{entities::{Entities, Entity}, registry::Queries, seats::Controls, sight::{Sight, F3}};
        // A craft flown by each of two bots, 40 m apart, and an empty one that
        // is between them or well clear. The bots' own places do not matter.
        let sees = |empty: [f64; 3], from: f64, looker: bool| {
            let mut w = round_scene(SpaceFlightProfile::default(), &[(1, [0.0, 0.0, 20.0]), (2, [0.0, 0.0, 60.0]), (2, empty)], true, |_| vec![]);
            name_craft(&mut w);
            let (mut entities, controls, queries) = (Entities::new(16), Controls::new(4), Queries::new(16, 2));
            let bots = [0, 1].map(|i| add_synthetic_soldier(&mut w, 1.0 + i as f64, [0.0, 900.0, 40.0 * i as f64]));
            for (i, bot) in bots.into_iter().enumerate() {
                let key = w.space_unit_key(bot).unwrap();
                let owner = w.space_launch_owner(&key).unwrap();
                w.space_mut().unwrap().fighters[i].pilot = Some(SpacePilotId { owner, team: 1 + i as i32, is_human: false, repair_capable: false });
            }
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let [a, b] = bots.map(|bot| entities.register(Entity::Unit(bot)));
            let (from, to) = (three::Vector3::new(0.0, 0.0, from), three::Vector3::new(0.0, 0.0, 60.0));
            let sight = Sight::new(16);
            let clear = sight.los(&mut w, &entities, &controls, &queries, &mut F3, &from, &to, looker.then_some(a), Some(b));
            let mut impact = crate::ai::owned::sight::Impact(to);
            assert_eq!(sight.los(&mut w, &entities, &controls, &queries, &mut impact, &from, &to, looker.then_some(a), Some(b)), clear);
            if clear {
                assert!((impact.0.z - 57.8).abs() < 0.1, "the blast starts 0.2 m outside the near face");
            }
            clear
        };
        // From its seat a bot sees the other at its controls, but not past the
        // empty craft; someone on foot does not see through the first craft.
        assert!(sees([0.0, 300.0, 40.0], 20.0, true));
        assert!(!sees([0.0, 0.0, 40.0], 20.0, true));
        assert!(!sees([0.0, 300.0, 40.0], 0.0, false));
    }

    #[test]
    fn a_bot_aboard_a_craft_has_clear_sky_above_its_own_craft_and_not_under_another() {
        use crate::ai::owned::sight::{clear_above, F3};
        let check = |above: [f64; 3], seat: Option<usize>| {
            let mut w = round_scene(SpaceFlightProfile::default(), &[(1, [0.0, 0.0, 20.0]), (2, above)], true, |_| vec![]);
            name_craft(&mut w);
            let bot = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
            let life = w.sim.store.unit.get(bot).unwrap().generation;
            let handle = AiLifeHandle { kind: u32::from(KIND_UNIT), slot: bot.slot, generation: bot.gen, life };
            if let Some(slot) = seat {
                let key = w.space_unit_key(bot).unwrap();
                let owner = w.space_launch_owner(&key).unwrap();
                let crew = SpacePilotId { owner, team: 1, is_human: false, repair_capable: false };
                if slot == 0 {
                    w.space_mut().unwrap().fighters[0].pilot = Some(crew);
                } else {
                    w.space_mut().unwrap().fighters[0].gunners[slot - 1] = Some(crew);
                }
            }
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let from = three::Vector3::new(0.0, 0.0, 20.0);
            clear_above(&mut w, &mut F3, &from, &handle)
        };
        assert!(check([0.0, 300.0, 20.0], Some(0)));
        assert!(check([0.0, 300.0, 20.0], Some(1)));
        assert!(!check([0.0, 15.0, 20.0], Some(0)));
        assert!(!check([0.0, 300.0, 20.0], None));
    }

    #[test]
    fn a_player_on_foot_marks_an_enemy_craft_and_his_missile_follows_it() {
        use crate::units::{f3_sensors, target_lock::{self, Target, CRAFT_ID}};
        const VEHICLES: u32 = 1 << 3;
        // A friend's craft on the line, an enemy's behind it, and another
        // enemy's beside them.
        let mut w = round_scene(SpaceFlightProfile::default(), &[(1, [0.0, 0.0, 20.0]), (2, [0.0, 0.0, 40.0]), (2, [15.0, 0.0, 40.0])], true, |_| vec![]);
        name_craft(&mut w);
        let player = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
        w.sim.store.unit.get_mut(player).unwrap().human = true;
        prepare_synthetic_tail(&mut w);
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        target_lock::reserve_in(&mut w, 8);
        let life = w.sim.store.unit.get(player).unwrap().generation;
        let mark = |w: &World| target_lock::marked_in(w, player.slot, life).map(|(key, _)| key);
        target_lock::step_for_test(&mut w, player, VEHICLES, true, true);
        assert_eq!(mark(&w), Some(Target::Craft(2)), "the one in the open, not the one behind a friend's craft");
        // Parked or flying is the same.
        w.space_mut().unwrap().fighters[2].state = SpaceFlightState::Landed;
        target_lock::step_for_test(&mut w, player, VEHICLES, false, false);
        assert_eq!(mark(&w), Some(Target::Craft(2)));
        // A launcher takes it, and its missile finds its middle.
        let rule = crate::combat::targeting::Lock { range: 0.0, on_angle: 0.0, off_angle: 0.0, relation_mask: 1, category_mask: VEHICLES };
        let (from, along) = (three::Vector3::new(0.0, 0.0, -20.0), three::Vector3::new(0.2425, 0.0, 0.9701));
        assert_eq!(target_lock::launcher_target_in(&mut w, player, life, 1.0, &rule, &from, &along), Some(Target::Craft(2)));
        let (id, generation) = (f64::from(CRAFT_ID + 2), f64::from(w.space().unwrap().fighters[2].generation));
        let middle = { let craft = &w.space().unwrap().fighters[2]; target_lock::craft_center_in(&w, craft) };
        assert_eq!(f3_sensors::missile_target_in(&mut w, id, generation, [0.0; 3], [0.0; 3]), Some(middle));
        assert_eq!(f3_sensors::missile_target_in(&mut w, id, generation + 1.0, [0.0; 3], [0.0; 3]), None, "the next craft in its place");
        // A roll to the left moves where the missile steers to the right, not the mark.
        w.space_mut().unwrap().fighters[2].trick = SpaceTrick::BarrelLeft;
        assert_eq!(f3_sensors::missile_target_in(&mut w, id, generation, [0.0; 3], [0.0; 3]), Some([middle[0] + 17.0, middle[1], middle[2]]));
        target_lock::step_for_test(&mut w, player, VEHICLES, false, false);
        assert_eq!(mark(&w), Some(Target::Craft(2)));
        // No target for a weapon against soldiers, nor once it is lost.
        w.space_mut().unwrap().fighters[2].alive = false;
        target_lock::step_for_test(&mut w, player, VEHICLES, false, false);
        assert_eq!(mark(&w), None);
        w.space_mut().unwrap().fighters[2].alive = true;
        target_lock::step_for_test(&mut w, player, 1, true, true);
        assert_eq!(mark(&w), None);
    }

    #[test]
    fn a_marked_soldier_who_boards_a_craft_hands_the_mark_to_it() {
        use crate::units::target_lock::{self, Target};
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [10.0, 0.0, 20.0])], true, |_| vec![]);
        name_craft(&mut w);
        let player = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
        let enemy = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 10.0]);
        for r in [player, enemy] {
            if !w.sim.store.units.list.contains(&Member::Unit(r)) { w.sim.store.units.list.push(Member::Unit(r)); }
        }
        prepare_synthetic_tail(&mut w);
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        target_lock::reserve_in(&mut w, 8);
        let life = w.sim.store.unit.get(player).unwrap().generation;
        let step = |w: &mut World, pressed| {
            target_lock::step_for_test(w, player, 1 | 1 << 3, pressed, false);
            target_lock::marked_in(w, player.slot, life).map(|(key, _)| key)
        };
        assert_eq!(step(&mut w, true), Some(Target::Member(Member::Unit(enemy))));
        let key = w.space_unit_key(enemy).unwrap();
        let owner = w.space_launch_owner(&key).unwrap();
        w.space_mut().unwrap().fighters[0].pilot = Some(SpacePilotId { owner, team: 2, is_human: false, repair_capable: false });
        assert_eq!(step(&mut w, false), Some(Target::Craft(0)));
    }

    #[test]
    fn a_soldiers_shot_hurts_the_craft_it_strikes_and_a_lost_craft_loses_its_crew() {
        // An enemy craft with a soldier at its controls, a friend's, and a wall.
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 20.0]), (1, [40.0, 0.0, 20.0])], true, |_| vec![]);
        name_craft(&mut w);
        let shooter = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
        let pilot = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 20.0]);
        prepare_synthetic_tail(&mut w);
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let key = w.space_unit_key(pilot).unwrap();
        let owner = w.space_launch_owner(&key).unwrap();
        let space = w.space_mut().unwrap();
        space.fighters[0].pilot = Some(SpacePilotId { owner, team: 2, is_human: false, repair_capable: false });
        let health = space.fighters[0].health;
        let bodies = [0, 1].map(|i| space.fighters[i].kernel_body.unwrap() as usize);
        let names = bodies.map(|b| w.fleet.collision.as_ref().unwrap().kernel_reference(b).unwrap());
        let shoot = |w: &mut World, name, damage: f64| {
            let packet = crate::combat::impacts::HitPacket { damage, scales: [1.0, 1.0, 1.0, 0.35, 1.0], shield: 1.0 };
            f3::with_services_in(w, |w, services| {
                crate::combat::live::hit_body_packet_in(w, name, packet, crate::gen::OrdnanceOwner::Unit(shooter), None, None, services.unwrap());
            });
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let craft = &w.space().unwrap().fighters;
            (health - craft[0].health, health - craft[1].health)
        };
        // By the round's scale for vehicles, at the next step; a friend's craft
        // nothing with friendly fire off.
        assert_eq!(shoot(&mut w, names[0], 60.0), (60.0 * 0.35, 0.0));
        assert_eq!(shoot(&mut w, names[1], 60.0), (60.0 * 0.35, 0.0));
        assert!(!w.sim.store.unit.get(pilot).unwrap().combat.dead);
        // A shot that destroys it kills the crew, to the shooter's credit.
        shoot(&mut w, names[0], health * 10.0);
        let space = w.space().unwrap();
        assert!(!space.fighters[0].alive && space.fighters[0].pilot.is_none());
        let credited = space.events().iter().find_map(|e| match e {
            SpaceEvent::FighterDestroyed { fighter: 0, attacker_unit, .. } => *attacker_unit,
            _ => None,
        });
        assert_eq!(credited.and_then(|owner| crate::combat::owners::resolve(&w.sim.store, owner)), Some(shooter));
        assert!(w.sim.store.unit.get(pilot).unwrap().combat.dead);
        assert!(crate::units::f3::active_in(&w.units));
        // The craft's cockpit is enclosed: its dead pilot stays out of sight,
        // in every replicated snapshot and in the space frame, until his body
        // is gone.
        let hidden = |w: &World| {
            let mut out = Vec::new();
            w.space().unwrap().hidden_crew_units(w, &mut out);
            out
        };
        let life = w.sim.store.unit.get(pilot).unwrap().generation as u32;
        let dead = w.sim.store.unit.get(pilot).unwrap();
        assert!(!crate::units::f3::wire_visible_in(&w.units, &w.fleet, &w.sim.store, pilot, dead));
        assert_eq!(hidden(&w), vec![(pilot.slot, life)]);
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert_eq!(w.space().unwrap().hidden_dead_crew, vec![(pilot.slot, life)]);
        w.sim.store.unit.get_mut(pilot).unwrap().removed = true;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(w.space().unwrap().hidden_dead_crew.is_empty());
        assert!(hidden(&w).is_empty());
    }

    /// A soldier's blast hurts the craft it reaches, parked or flying, by its
    /// scale for vehicles and the friendly-fire rule, at the next step.
    #[test]
    fn a_soldiers_blast_hurts_the_craft_it_reaches_parked_or_flying() {
        use crate::gen::F3BlastBinding;
        // An enemy craft and a friend's 4 m behind it, both inside the blast.
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 20.0]), (1, [0.0, 0.0, 24.0])], true, |_| vec![]);
        name_craft(&mut w);
        let shooter = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
        let bystander = add_synthetic_soldier(&mut w, 2.0, [3.0, 0.0, 20.0]);
        let pilot = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 20.0]);
        prepare_synthetic_tail(&mut w);
        let key = w.space_unit_key(pilot).unwrap();
        w.space_mut().unwrap().fighters[0].state = SpaceFlightState::Landed;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        w.space_board_seat(&key, 0, 0).unwrap();
        // Hardy enough to live through every blast here.
        let combat = &mut w.sim.store.unit.get_mut(bystander).unwrap().combat;
        (combat.health, combat.max_health) = (5000.0, 5000.0);
        // A prepared explosion of 200 within 4 m, to nothing at 5 m.
        let fields = ["Damage", "DamageRadiusInner", "DamageRadiusOuter"].map(|name| w.sim.strings.intern_str(name));
        let words = [7., 3., fields[0].0 as f64, 4., 200., fields[1].0 as f64, 4., 4., fields[2].0 as f64, 4., 5.];
        w.sim.calls.result(words.len(), |r, _| r.copy_from_slice(&words));
        crate::combat::module::cmb_explosion_in(&mut w, 0);
        w.sim.calls.result(F3BlastBinding::WORDS, |r, h| F3BlastBinding::default().put(r, h));
        f3::f3_blast_binding_in(&mut w);
        for state in [SpaceFlightState::Landed, SpaceFlightState::Flying] {
            {
                let space = w.space_mut().unwrap();
                for f in &mut space.fighters {
                    f.alive = true;
                    f.health = f.max_health;
                    f.state = state;
                }
            }
            let health = w.space().unwrap().fighters[0].health;
            f3::with_services_in(&mut w, |w, services| {
                crate::combat::live::blast_in(w, crate::store::DefId(0), [0.0, 0.0, 20.0], crate::gen::OrdnanceOwner::Unit(shooter), services);
            });
            // The blast itself hurts soldiers and buildings: the craft's turn must not repeat that.
            let hurt = w.sim.store.unit.get(bystander).unwrap().combat.health;
            assert!(hurt < 5000.0);
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let craft = &w.space().unwrap().fighters;
            assert_eq!((health - craft[0].health, health - craft[1].health), (200.0, 0.0), "{state:?}");
            assert_eq!(w.sim.store.unit.get(bystander).unwrap().combat.health, hurt, "{state:?}");
            assert_eq!(w.sim.store.unit.get(pilot).unwrap().combat.health, 117., "{state:?}");
            assert!(w.in_space_craft(pilot));
        }
    }

    #[test]
    fn a_direct_throw_strikes_a_craft_once_without_a_blast() {
        use crate::gen::{BeamSource, F3HitPolicy, OrdnanceOwner};
        use crate::ordnance::{self, defs::{Field, OrdnanceDef}, module as ordnance_module};
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0., 0., 20.])], true, |_| vec![]);
        name_craft(&mut w);
        w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
        let shooter = add_synthetic_soldier(&mut w, 1., [0., 0., -20.]);
        prepare_synthetic_tail(&mut w);
        let defs = ordnance_module::defs_in(&mut w.ordnance);
        let spear = crate::store::DefId(defs.ordnance.len() as u32);
        defs.ordnance.push(OrdnanceDef::read(|field| match field {
            "base" => Field::Str("sticky".into()),
            "Velocity" => Field::Num(25.),
            "Damage" => Field::Num(80.),
            _ => Field::Undefined,
        }));
        w.sim.calls.result(F3HitPolicy::WORDS, |r, h| F3HitPolicy {
            ordnance: spear, damage: 80., person: 1., animal: 1., droid: 1., vehicle: 0.25, building: 1., shield: 1.,
        }.put(r, h));
        f3::f3_hit_policy_in(&mut w);
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let health = w.space().unwrap().fighters[0].health;
        f3::with_services_in(&mut w, |w, services| {
            let mut world = ordnance_module::JsWorld::with_services(w, services);
            let mut cx = ordnance::Cx::new(&mut world);
            cx.fire_round(spear, [0., 0., 12.], [0., 0., 1.], OrdnanceOwner::Unit(shooter), None, None, BeamSource::Null, 0., None, None);
            world.finish();
        });
        for _ in 0..20 { ordnance_module::ord_update_in(&mut w, SPACE_FIXED_DT); }
        assert!(w.sim.store.ordnance.grenades.is_empty());
        assert_eq!(w.space().unwrap().pending_hits.len(), 1);
        assert!(w.space().unwrap().blast_queue.is_empty());
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert_eq!(health - w.space().unwrap().fighters[0].health, 20.);
    }

    /// A 2005 thermal detonator holds to a craft's hull as to any vehicle's, so its
    /// blast goes off on the hull and not where the throw bounced to.
    #[test]
    fn a_thermal_detonator_holds_to_a_crafts_hull_and_goes_off_there() {
        use crate::gen::{BeamSource, F3BlastBinding, OrdnanceOwner};
        use crate::ordnance::{self, defs::{Field, OrdnanceDef}, module as ordnance_module};
        for state in [SpaceFlightState::Landed, SpaceFlightState::Flying] {
            for (sticks, team, lost, hurt) in [
                (1., 2, false, 200.), (0., 2, false, 0.), (1., 1, false, 0.), (1., 2, true, 0.),
            ] {
                let mut w = round_scene(SpaceFlightProfile::default(), &[(team, [0.0, 0.0, 20.0])], true, |_| vec![]);
                name_craft(&mut w);
                w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
                let shooter = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
                prepare_synthetic_tail(&mut w);
                // A prepared explosion of 200 within 4 m, to nothing at 5 m.
                let fields = ["Damage", "DamageRadiusInner", "DamageRadiusOuter"].map(|name| w.sim.strings.intern_str(name));
                let words = [7., 3., fields[0].0 as f64, 4., 200., fields[1].0 as f64, 4., 4., fields[2].0 as f64, 4., 5.];
                w.sim.calls.result(words.len(), |r, _| r.copy_from_slice(&words));
                crate::combat::module::cmb_explosion_in(&mut w, 0);
                w.sim.calls.result(F3BlastBinding::WORDS, |r, h| F3BlastBinding::default().put(r, h));
                f3::f3_blast_binding_in(&mut w);
                let defs = ordnance_module::defs_in(&mut w.ordnance);
                let thermal = crate::store::DefId(defs.ordnance.len() as u32);
                defs.ordnance.push(OrdnanceDef::read(|field| match field {
                    "base" => Field::Str("sticky".into()),
                    "Velocity" => Field::Num(25.0),
                    "LifeSpan" => Field::Num(0.6),
                    "StickVehicle" => Field::Num(sticks),
                    "ExplosionExpire" => Field::Explosion(crate::store::DefId(0)),
                    _ => Field::Undefined,
                }));
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                w.space_mut().unwrap().fighters[0].state = state;
                let health = w.space().unwrap().fighters[0].health;
                f3::with_services_in(&mut w, |w, services| {
                    let mut world = ordnance_module::JsWorld::with_services(w, services);
                    let mut cx = ordnance::Cx::new(&mut world);
                    cx.fire_round(thermal, [0.0, 0.0, 12.0], [0.0, 0.0, 1.0], OrdnanceOwner::Unit(shooter), None, None, BeamSource::Null, 0.0, None, None);
                    world.finish();
                });
                let r = w.sim.store.ordnance.grenades[0];
                for _ in 0..20 { ordnance_module::ord_update_in(&mut w, SPACE_FIXED_DT); }
                let g = w.sim.store.grenade.get(r).unwrap();
                assert_eq!(g.resting, sticks > 0.);
                let contact = g.position;
                if lost {
                    // A wreck, or its replacement in the same slot, must not carry the grenade.
                    let craft = &mut w.space_mut().unwrap().fighters[0];
                    if state == SpaceFlightState::Flying { craft.alive = false; } else { craft.generation += 1; }
                    craft.position[0] += 30.;
                    craft.recompute_matrix();
                    w.space.as_mut().unwrap().sync_craft_bodies(&mut w.collision, w.movement.flags_mut());
                    ordnance_module::ord_update_in(&mut w, SPACE_FIXED_DT);
                    let g = w.sim.store.grenade.get(r).unwrap();
                    assert!(!g.resting && g.position[1] < contact[1]);
                    assert!(w.space().unwrap().attached.is_empty());
                } else if sticks > 0. {
                    // Move and roll well outside the blast radius of the original spot.
                    for step in 1..=10 {
                        let craft = &mut w.space_mut().unwrap().fighters[0];
                        craft.state = match step {
                            1 if state == SpaceFlightState::Landed => SpaceFlightState::TakingOff,
                            9 => SpaceFlightState::Landing,
                            10 => SpaceFlightState::Landed,
                            _ => SpaceFlightState::Flying,
                        };
                        craft.position[0] += 3.;
                        craft.quaternion = [0., 0., 1., 0.];
                        craft.recompute_matrix();
                        ordnance_module::ord_update_in(&mut w, SPACE_FIXED_DT);
                        let g = w.sim.store.grenade.get(r).unwrap();
                        let expected = [3. * f64::from(step) - contact[0], -contact[1], contact[2]];
                        assert!(dist_sq(g.position, expected) < 1e-12);
                        assert_eq!(g.velocity[0], 180.);
                    }
                }
                for _ in 0..40 { ordnance_module::ord_update_in(&mut w, SPACE_FIXED_DT); }
                assert!(w.space().unwrap().attached.is_empty());
                if sticks > 0. {
                    assert!(w.sim.store.ordnance.grenades.is_empty());
                    assert!(w.sim.store.grenade.get(r).is_none());
                    let blasts = &w.space().unwrap().blast_queue;
                    assert_eq!(blasts.len(), 1);
                    assert_eq!(w.sim.store.owner_snapshot.get(blasts[0].attacker_unit.unwrap()).unwrap().source_unit, shooter);
                }
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                assert!(w.space().unwrap().blast_queue.is_empty());
                if w.space().unwrap().fighters[0].alive {
                    assert_eq!(health - w.space().unwrap().fighters[0].health, hurt, "{state:?} StickVehicle {sticks}");
                }
            }
        }
    }

    /// A mine / detpack / time bomb holds to a spacecraft's hull as to a ground
    /// vehicle's, rides along when the craft takes off and turns, explodes on
    /// the craft, and detaches to fall with the craft's velocity if destroyed or replaced.
    #[test]
    fn a_mine_or_timebomb_rides_a_spacecraft_and_detaches_when_craft_is_lost() {
        use crate::gen::{F3BlastBinding, ItemOwner};
        use crate::items::module as items_module;
        use crate::ordnance::{self, defs::{Field, ItemDef}, module as ordnance_module};
        for state in [SpaceFlightState::Landed, SpaceFlightState::Flying] {
            for lost in [false, true] {
                let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 20.0])], true, |_| vec![]);
                name_craft(&mut w);
                w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
                let shooter = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
                prepare_synthetic_tail(&mut w);
                let fields = ["Damage", "DamageRadiusInner", "DamageRadiusOuter"].map(|name| w.sim.strings.intern_str(name));
                let words = [7., 3., fields[0].0 as f64, 4., 200., fields[1].0 as f64, 4., 4., fields[2].0 as f64, 4., 5.];
                w.sim.calls.result(words.len(), |r, _| r.copy_from_slice(&words));
                crate::combat::module::cmb_explosion_in(&mut w, 0);
                w.sim.calls.result(F3BlastBinding::WORDS, |r, h| F3BlastBinding::default().put(r, h));
                f3::f3_blast_binding_in(&mut w);
                let defs = ordnance_module::defs_in(&mut w.ordnance);
                let bomb = crate::store::DefId(defs.item.len() as u32);
                defs.item.push(ItemDef::read(|field| match field {
                    "base" => Field::Str("mine".into()),
                    "Gravity" => Field::Num(1.0),
                    "LifeSpan" => Field::Num(0.8),
                    "ExplosionExpire" => Field::Explosion(crate::store::DefId(0)),
                    _ => Field::Undefined,
                }));
                let item_class = crate::gen::F3ItemClass {
                    def: bomb,
                    pool: 8.0,
                    mine: true,
                    life: 0.8,
                    health: 50.0,
                    ..Default::default()
                };
                f3::items_in(&mut w.units).prepare(ordnance_module::defs_in(&mut w.ordnance), item_class);
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                w.space_mut().unwrap().fighters[0].state = state;
                let health = w.space().unwrap().fighters[0].health;
                let item = f3::with_services_in(&mut w, |w, services| {
                    let mut world = ordnance_module::JsWorld::with_services(w, services);
                    let mut cx = ordnance::Cx::new(&mut world);
                    let made = cx.spawn(bomb, [0.0, 0.0, 12.0], [0.0, 0.0, 25.0], 0.0, ItemOwner::Unit(shooter), 1.0);
                    world.finish();
                    made.expect("spawned time bomb")
                });
                for _ in 0..20 {
                    items_module::items_update_in(&mut w, SPACE_FIXED_DT, 0);
                }
                let i = w.sim.store.item.get(item).unwrap();
                assert!(i.landed, "{state:?}: time bomb must land on craft");
                assert_eq!(w.space().unwrap().attached_items.len(), 1);
                let contact = i.position;
                if lost {
                    let craft = &mut w.space_mut().unwrap().fighters[0];
                    if state == SpaceFlightState::Flying { craft.alive = false; } else { craft.generation += 1; }
                    craft.position[0] += 30.0;
                    craft.recompute_matrix();
                    w.space.as_mut().unwrap().sync_craft_bodies(&mut w.collision, w.movement.flags_mut());
                    items_module::items_update_in(&mut w, SPACE_FIXED_DT, 0);
                    let i = w.sim.store.item.get(item).unwrap();
                    assert!(!i.landed && i.position[1] < contact[1], "time bomb must detach and fall when craft is lost");
                    assert!(w.space().unwrap().attached_items.is_empty());
                } else {
                    for step in 1..=10 {
                        let craft = &mut w.space_mut().unwrap().fighters[0];
                        craft.state = SpaceFlightState::Flying;
                        craft.position[0] += 3.0;
                        craft.quaternion = [0.0, 0.0, 1.0, 0.0];
                        craft.recompute_matrix();
                        items_module::items_update_in(&mut w, SPACE_FIXED_DT, 0);
                        let i = w.sim.store.item.get(item).unwrap();
                        let expected = [3.0 * f64::from(step) - contact[0], -contact[1], contact[2]];
                        assert!(dist_sq(i.position, expected) < 1e-12, "mine must follow spacecraft pose");
                    }
                }
                for _ in 0..45 {
                    items_module::items_update_in(&mut w, SPACE_FIXED_DT, 0);
                }
                assert!(w.space().unwrap().attached_items.is_empty());
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                if !lost {
                    assert_eq!(health - w.space().unwrap().fighters[0].health, 200.0, "{state:?}: time bomb must damage moving craft");
                }
            }
        }
    }

    // A destroyed enclosed space craft kills its spawn-protected human pilot before hiding dead
    // crew (never leaving a living invisible soldier), while a space weapon hitting a protected
    // human soldier on foot deals no damage until protection ends.
    #[test]
    fn space_fighter_destruction_kills_a_protected_pilot_while_space_hits_stop() {
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 20.0])], true, |_| vec![]);
        name_craft(&mut w);
        let shooter = add_synthetic_soldier(&mut w, 1.0, [0.0, 0.0, -20.0]);
        let pilot = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 20.0]);
        let on_foot = add_synthetic_soldier(&mut w, 2.0, [0.0, 1.0, 0.0]);
        w.sim.store.unit.get_mut(pilot).unwrap().human = true;
        w.sim.store.unit.get_mut(on_foot).unwrap().human = true;
        prepare_synthetic_tail(&mut w);
        f3::set_spawn_protection_in(&mut w.units, 10);
        f3::set_tick_in(&mut w.units, 100);
        f3::note_spawn_in(&mut w.units, pilot.slot);
        f3::note_spawn_in(&mut w.units, on_foot.slot);
        assert!(w.space_step_tick(SPACE_FIXED_DT));

        // Enemy space projectile hitting a spawn-protected human on foot is blocked.
        let before_hp = w.sim.store.unit.get(on_foot).unwrap().combat.health;
        let fire_at_foot = |w: &mut World| {
            w.space_mut().unwrap().ordnance.spawn(SpaceProjectile {
                active: true,
                owner_unit: None,
                owner_team: 1,
                owner_is_ai: false,
                emitter: None,
                weapon_index: 0,
                position: [0.0, 1.0, 2.0],
                velocity: [0.0, 0.0, -300.0],
                life_span: 1.0,
                base_damage: 40.0,
                scales: [1.0; 5],
                ..Default::default()
            });
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        };
        assert!(
            f3::spawn_protected_in(&w.units, on_foot.slot, w.sim.store.unit.get(on_foot).unwrap()),
            "on-foot human must be spawn-protected before space hit"
        );
        fire_at_foot(&mut w);
        assert_eq!(w.sim.store.unit.get(on_foot).unwrap().combat.health, before_hp, "space hit blocked while protected");
        f3::set_tick_in(&mut w.units, 700);
        assert!(
            !f3::spawn_protected_in(&w.units, on_foot.slot, w.sim.store.unit.get(on_foot).unwrap()),
            "on-foot human protection must have expired at tick 700"
        );
        fire_at_foot(&mut w);
        assert!(w.sim.store.unit.get(on_foot).unwrap().combat.health < before_hp, "space hit lands once protection ends");

        // Reset tick back inside pilot's protection window and destroy the enclosed fighter.
        f3::set_tick_in(&mut w.units, 200);
        assert!(
            f3::spawn_protected_in(&w.units, pilot.slot, w.sim.store.unit.get(pilot).unwrap()),
            "pilot must still be spawn-protected when the fighter is destroyed"
        );
        let key = w.space_unit_key(pilot).unwrap();
        let owner = w.space_launch_owner(&key).unwrap();
        let space = w.space_mut().unwrap();
        space.fighters[0].pilot = Some(SpacePilotId { owner, team: 2, is_human: true, repair_capable: false });
        let health = space.fighters[0].health;
        let body = space.fighters[0].kernel_body.unwrap() as usize;
        let craft_ref = w.fleet.collision.as_ref().unwrap().kernel_reference(body).unwrap();
        let packet = crate::combat::impacts::HitPacket { damage: health * 10.0, scales: [1.0; 5], shield: 1.0 };
        f3::with_services_in(&mut w, |w, services| {
            crate::combat::live::hit_body_packet_in(w, craft_ref, packet, crate::gen::OrdnanceOwner::Unit(shooter), None, None, services.unwrap());
        });
        assert!(
            f3::spawn_protected_in(&w.units, pilot.slot, w.sim.store.unit.get(pilot).unwrap()),
            "pilot protection window still covers the tick of fighter destruction"
        );
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let pilot_after = w.sim.store.unit.get(pilot).unwrap();
        assert!(pilot_after.combat.dead, "destroyed space fighter kills its protected human pilot");
        assert!(!f3::wire_visible_in(&w.units, &w.fleet, &w.sim.store, pilot, pilot_after), "dead pilot is hidden");
    }

    #[test]
    fn boarding_checks_team_hull_and_life_and_exterior_hull_loss_kills_the_crew() {
        let (mut w, world_id) = make_synthetic_f3_world();
        // As a live battle does, the unit service holds a place for each body.
        f3::reserve_native_slots_in(&mut w, 8);
        let profile = SpaceFlightProfile {
            contact_bounds_min: [-8.0, -1.0, -2.0],
            contact_bounds_max: [8.0, 1.0, 2.0],
            ..Default::default()
        };
        let pad = SpaceVehiclePad {
            name: "apron".into(), team: 1, profile_index: 0, control_zone: String::new(),
            position: [0.0; 3], yaw: std::f64::consts::FRAC_PI_2, matrix: Matrix4::default().elements,
            spawn_count: 1, spawn_time: 6.0, expire_time_enemy: 8.0, expire_time_field: 11.0,
            decay_time: 3.0, respawn_timer: 0.0, floor_y: 0.0,
        };
        let fighter = SpaceFighter::spawned_on_pad(0, 3, 0, &pad, 0, &profile, 0.0, None, None);
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            vec![profile], vec![pad], vec![fighter], vec![], vec![], world_id, 0,
        )));
        let mut soldier = crate::units::class::soldier_body(&Value::Null, 100.0, 0.0, 0.0);
        soldier.position = [0.0, 1.0, 8.0];
        let mut unit = Unit {
            alive: true, human: true, team: 2.0, soldier: UnitBody::Soldier(soldier),
            ..Default::default()
        };
        unit.combat.health = 100.0;
        unit.combat.max_health = 100.0;
        let key = f3::with_owner_rows(&mut w, |store, owner| owner.build(store, unit));
        let unit = key.reference();
        prepare_synthetic_tail(&mut w);
        assert!(crate::battle::f4_core::owns_lifecycle_in(&mut w.battle));
        assert!(w.space_board_seat(&key, 0, 0).is_none());
        let rider = w.sim.store.unit.get_mut(unit).unwrap();
        rider.team = 1.0;
        let UnitBody::Soldier(body) = &mut rider.soldier else { unreachable!() };
        body.position = [8.0, 1.0, 0.0];
        assert!(w.space_board_seat(&key, 0, 0).is_none());
        let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(unit).unwrap().soldier else { unreachable!() };
        body.position = [0.0, 1.0, 8.0];
        let seat = w.space_board_seat(&key, 0, 0).unwrap();
        assert_eq!(w.space_seat_for_unit(&key), Some(seat));
        assert!(w.space_seat_fighter(seat).is_some());
        assert!(w.space_seat_weapon(seat, usize::MAX).is_none());
        assert!(!w.space_control_seat(seat, SpacePilotInput { weapon_index: Some(u8::MAX), ..Default::default() }));
        let stale = SpaceSeat { generation: seat.generation - 1, ..seat };
        assert!(!w.space_control_seat(stale, Default::default()));
        assert!(w.space_leave_seat(stale).is_none());
        let mut space = w.space.take().unwrap();
        space.fighters[0].state = SpaceFlightState::Flying;
        let hit = SpaceDamagePacket {
            raw_damage: space.fighters[0].max_health, scales: [1.0; 5], shield_scale: 1.0,
            attacker_unit: None, attacker_team: 2, attacker_is_ai: false,
        };
        assert!(space.damage_fighter_inner(0, &hit, true, &mut w).destroyed);
        assert!(w.sim.store.unit.get(unit).unwrap().combat.dead);
        assert_eq!(space.events().iter().filter(|e| matches!(e,
            SpaceEvent::PilotEjected { pilot_unit, killed_in_vacuum: true, .. } if *pilot_unit == seat.owner
        )).count(), 1);
        w.space = Some(space);
        assert!(w.space_seat_for_unit(&key).is_none());
        assert!(!w.space_control_seat(seat, Default::default()));
    }

    /// A team 1 round with `TEST_BLAST` let fly at the wall, where its blast
    /// goes off 0.2 m before it, at z = 99.8.
    fn burst_at_the_wall(w: &mut World) {
        let round = SpaceProjectile { position: [0.0, 0.0, 92.0], velocity: [0.0, 0.0, 610.0], life_span: 2.0, blast: TEST_BLAST, ..Default::default() };
        assert_eq!(let_fly(w, round), ["surface"]);
    }

    fn blast_rocks(w: &mut World, centers: &[[f64; 3]], motion: [f64; 6]) -> Vec<(Ref<Body>, u32)> {
        let id = w.space().unwrap().collision_world;
        let mut objects = Vec::new();
        let mut motions = Vec::new();
        let mut rocks = Vec::new();
        for (i, center) in centers.iter().enumerate() {
            let (handle, kernel) = add_synthetic_box(w, id, [-1.; 3], [1.; 3], true);
            let body = &mut w.collision.state.bodies[kernel as usize];
            (body.moving, body.prop, body.prop_closed) = (true, true, true);
            let mut base = Matrix4::default();
            base.elements[12..15].copy_from_slice(center);
            let mut inv = base;
            inv.invert();
            objects.push(AnimatedObject {
                name: String::new(), prop_instance: i, base_matrix: base.elements, base_inverse: inv.elements,
                prev_matrix: base.elements, live_matrix: base.elements, live_inverse: inv.elements,
                bodies: [Some((kernel, [-1., -1., -1., 1., 1., 1.])), None, None],
            });
            motions.push((i, motion));
            rocks.push((handle, kernel));
        }
        let mut anims = SpaceWorldAnims::build_with_asteroids(&Default::default(), objects, &motions);
        anims.step(SPACE_FIXED_DT, &mut w.collision.state);
        bind_blast_asteroids(&mut w.collision, &anims);
        w.space_mut().unwrap().world_anims = anims;
        rocks
    }

    #[test]
    fn an_asteroid_impact_reaches_exposed_targets_but_not_through_the_rock() {
        // The round hits the near face at z=84. A target beside the
        // explosion is exposed unless a second rock lies between them.
        for (target, second, blocked) in [
            ([0., 0., 96.], false, true),
            ([10., 0., 82.], false, false),
            ([10., 0., 82.], true, true),
        ] {
            let mut w = round_scene(SpaceFlightProfile::default(), &[(2, target)], false, |w| {
                vec![round_object(w, 0, 2., target, 1.)]
            });
            let soldier = add_synthetic_soldier(&mut w, 2., target);
            let health = w.space().unwrap().fighters[0].health;
            let centers = [[0., 0., 85.], [5., 0., 83.]];
            blast_rocks(&mut w, &centers[..if second { 2 } else { 1 }], [0.; 6]);
            let round = SpaceProjectile { position: [0., 0., 80.], velocity: [0., 0., 610.], life_span: 2., blast: TEST_BLAST, ..Default::default() };
            assert_eq!(let_fly(&mut w, round), ["surface"]);
            assert_eq!(w.space().unwrap().fighters[0].health < health, !blocked);
            assert_eq!(w.sim.store.unit.get(soldier).unwrap().combat.health < 117., !blocked);
            assert_eq!(w.space_building_snapshot(0).unwrap().health < 2300., !blocked);
            let id = w.space().unwrap().collision_world;
            assert_eq!(crate::units::native::blast_sight_blocked_in(&mut w, id, [0., 0., 83.8], target, None), blocked);
        }
    }

    #[test]
    fn asteroid_blast_cover_uses_live_mesh_mask_body_and_segment_endpoints() {
        use crate::units::native::blast_sight_blocked_in as blocked;
        let mut w = round_scene(SpaceFlightProfile::default(), &[], false, |_| vec![]);
        let id = w.space().unwrap().collision_world;
        // Leave a kernel parked outside the order so the rock's place differs from its kernel.
        w.collision.body_new(0, 1);
        let (handle, kernel) = blast_rocks(&mut w, &[[-3., 0., 5.]], [180., 0., 0., 0., 0., 0.])[0];
        let from = [0.; 3];
        let to = [0., 0., 10.];
        assert!(blocked(&mut w, id, from, to, None));
        assert!(!blocked(&mut w, id, from, to, Some(handle)));
        assert!(blocked(&mut w, id, from, to, Some(Ref::new(handle.slot, 2))));
        assert!(!blocked(&mut w, id, [0., 0., 4.], to, None));
        assert!(!blocked(&mut w, id, [0., 0., 5.], to, None));
        assert!(!blocked(&mut w, id, from, [0., 0., 4.04], None));
        assert!(blocked(&mut w, id, from, [0., 0., 4.06], None));
        w.collision.enable_body(kernel, false);
        assert!(!blocked(&mut w, id, from, to, None));
        w.collision.enable_body(kernel, true);
        let place = w.collision.state.worlds[id].order.len() - 1;
        w.movement.flags_mut()[place] = 0;
        assert!(!blocked(&mut w, id, from, to, None));
        w.movement.flags_mut()[place] = 1;
        let tree = w.collision.state.bodies[kernel as usize].tree as u32;
        w.collision.set_tree_masks(tree, &[bfe_content::collision::mask::SOLDIER; 12]);
        assert!(!blocked(&mut w, id, from, to, None));
        w.collision.set_tree_masks(tree, &[]);
        let mut space = w.space.take().unwrap();
        space.world_anims.step(SPACE_FIXED_DT, &mut w.collision.state);
        assert!(!blocked(&mut w, id, from, to, None));
        assert!(blocked(&mut w, id, [3., 0., 0.], [3., 0., 10.], None));
        // Neither a moving ship nor another animated prop is an asteroid.
        let (_, ship) = add_synthetic_box(&mut w, id, [-1., -1., 2.], [1., 1., 3.], true);
        let body = &mut w.collision.state.bodies[ship as usize];
        body.moving = true;
        body.matrix = Matrix4::default().elements;
        body.inverse = body.matrix;
        assert!(!blocked(&mut w, id, from, to, None));
        w.collision.state.bodies[ship as usize].prop = true;
        assert!(!blocked(&mut w, id, from, to, None));
        assert!(blocked(&mut w, id, from, [0., 0., 105.], None));
    }

    #[test]
    fn a_rounds_blast_reaches_craft_by_their_spheres_and_not_through_a_wall() {
        // Craft whose sphere's centre (1 m ahead of their own) lies 8 m and 14 m
        // beside the blast, one behind the wall and one of the round's own side.
        // Less half their 6 m radius, the two are 5 m and 11 m from it.
        let profile = SpaceFlightProfile { sphere: [0.0, 0.0, 1.0, 6.0], ..Default::default() };
        let craft = [(2, [8.0, 0.0, 98.8]), (2, [0.0, 14.0, 98.8]), (2, [0.0, 0.0, 107.0]), (1, [-8.0, 0.0, 98.8])];
        let mut w = round_scene(profile, &craft, false, |_| vec![]);
        let health = w.space().unwrap().fighters[0].health;
        burst_at_the_wall(&mut w);
        let lost: Vec<f64> = w.space().unwrap().fighters.iter().map(|f| health - f.health).collect();
        assert!((lost[0] - 80.0 * 15.0 / 16.0).abs() < 1e-6 && (lost[1] - 80.0 * 9.0 / 16.0).abs() < 1e-6, "{lost:?}");
        assert_eq!((lost[2], lost[3]), (0.0, 0.0));
        // The two it hurt are impacts of the round's splash.
        let splash = w.space().unwrap().impacts.iter().filter(|i| i.cause == SpaceImpactCause::Splash).count();
        assert_eq!(splash, 2);
    }

    #[test]
    fn a_rounds_blast_among_big_objects_reaches_only_those_whose_middle_it_is_near() {
        // Enemy objects beside the blast: one of 60 m whose surface it touches
        // (its centre 55 m off: 25 m less half the radius), one of 12 m whose
        // centre is 15 m off (9 m), and one of 12 m behind the wall. Nothing of
        // them is in the way of anything.
        let at = [([55.0, 0.0, 99.8], 60.0), ([0.0, -15.0, 99.8], 12.0), ([0.0, 0.0, 109.0], 12.0)];
        let mut w = round_scene(SpaceFlightProfile::default(), &[], false, |w| {
            (0..3).map(|i| SpaceBuildingAttachment { radius: 0.1, sphere: Some([0.0, 0.0, 0.0, at[i].1]), ..round_object(w, i, 2.0, at[i].0, 0.1) }).collect()
        });
        burst_at_the_wall(&mut w);
        let lost: Vec<f64> = (0..3).map(|i| 2300.0 - w.space_building_snapshot(i).unwrap().health).collect();
        assert!((lost[1] - 0.5 * 80.0 * 11.0 / 16.0).abs() < 1e-6, "{lost:?}");
        assert_eq!((lost[0], lost[2]), (0.0, 0.0));
    }

    #[test]
    fn a_rounds_blast_hurts_the_soldiers_it_reaches_and_a_wall_shields_them() {
        let mut w = round_scene(SpaceFlightProfile::default(), &[], false, |_| vec![]);
        let near = add_synthetic_soldier(&mut w, 2.0, [7.0, 0.0, 99.0]);
        let behind = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 104.0]);
        let friend = add_synthetic_soldier(&mut w, 1.0, [-7.0, 0.0, 99.0]);
        let far = add_synthetic_soldier(&mut w, 2.0, [0.0, 30.0, 60.0]);
        burst_at_the_wall(&mut w);
        let health = |r| w.sim.store.unit.get(r).unwrap().combat.health;
        assert!(health(near) < 117.0 - 0.6 * 80.0 && health(near) > 117.0 - 80.0, "{}", health(near));
        assert_eq!((health(behind), health(friend), health(far)), (117.0, 117.0, 117.0));
    }

    #[test]
    fn an_inner_radius_only_blast_hurts_craft_and_soldiers_within_it() {
        let blast = SpaceExplosionSpec { damage: 50.0, inner_radius: 12.0, outer_radius: 0.0, scales: [1.0; 5], shield_scale: 1.0 };
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [8.0, 0.0, 99.8]), (2, [25.0, 0.0, 99.8])], false, |_| vec![]);
        let soldier = add_synthetic_soldier(&mut w, 2.0, [0.0, 8.0, 99.0]);
        let craft_hp = w.space().unwrap().fighters[0].health;
        let round = SpaceProjectile { position: [0.0, 0.0, 92.0], velocity: [0.0, 0.0, 610.0], life_span: 2.0, blast, ..Default::default() };
        assert_eq!(let_fly(&mut w, round), ["surface"]);
        assert_eq!(craft_hp - w.space().unwrap().fighters[0].health, 50.0);
        assert_eq!(craft_hp - w.space().unwrap().fighters[1].health, 0.0);
        assert_eq!(117.0 - w.sim.store.unit.get(soldier).unwrap().combat.health, 50.0);
    }

    #[test]
    fn event_buffer_overflow_sets_flag_and_counts_dropped_events() {
        let mut bf = SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null),
            SpaceWorldAnims::default(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            0,
            0,
        );
        let cap = bf.events.capacity();
        assert_eq!(cap, MAX_SPACE_EVENTS);
        for i in 0..(cap + 7) {
            bf.push_event(SpaceEvent::FighterTakeoff {
                fighter: i,
                generation: 1,
                pilot_unit: None,
            });
        }
        assert_eq!(bf.events.len(), cap);
        assert!(bf.events_overflowed);
        assert_eq!(bf.dropped_events, 7);
    }

    #[test]
    fn friendly_fire_policy_is_consistent_for_disabled_and_enabled_modes() {
        assert_eq!(friendly_fire_scale(1, false, 1, false, false), 0.0);
        assert!(friendly_fire_scale(1, false, 1, false, true) > 0.0);
        assert_eq!(friendly_fire_scale(1, false, 2, false, false), 1.0);
        assert_eq!(friendly_fire_scale(1, true, 2, true, false), 1.0);
    }

    #[test]
    fn impacts_name_the_emitter_weapon_target_and_outcome() {
        let (mut w, coll_world) = make_synthetic_f3_world();
        let (core_ref, core_body) = add_synthetic_box(&mut w, coll_world, [8.0, 0.0, -2.0], [12.0, 4.0, 2.0], true);
        let (_, wall_body) = add_synthetic_box(&mut w, coll_world, [-12.0, 0.0, -2.0], [-8.0, 4.0, 2.0], true);
        add_synthetic_building(&mut w, 0, 2.0, 430.0, [10.0, 2.0, 0.0], [Some(core_ref), None, None], false);
        let att = SpaceBuildingAttachment {
            building_index: 0,
            instance: 0,
            name: "core".into(),
            class: "core_class".into(),
            base: "destructablebuilding".into(),
            bodies: [Some(core_body), None, None],
            animated_index: None,
            matrix: { let mut m = Matrix4::default().elements; m[12] = 10.0; m[13] = 2.0; m },
            position: [10.0, 2.0, 0.0],
            center: [10.0, 2.0, 0.0],
            local_center_offset: [0.0; 3],
            radius: 3.0,
            sphere: None,
            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: None,
            terminal: None,
        };
        let bf = SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            Vec::new(), Vec::new(), Vec::new(), vec![att], Vec::new(), coll_world, w.collision.state.bodies.len(),
        );
        w.space = Some(Box::new(bf));
        prepare_synthetic_tail(&mut w);
        // Craft 3's second weapon fires at the ship object, its first at a bare wall.
        let shooter = combat::EmittingBody::Fighter { index: 3, generation: 7 };
        for (dx, weapon) in [(1.0, 1u8), (-1.0, 0u8)] {
            w.space_mut().unwrap().ordnance.spawn(SpaceProjectile {
                active: true,
                owner_team: 1,
                emitter: Some(shooter),
                weapon_index: weapon,
                position: [0.0, 2.0, 0.0],
                velocity: [610.0 * dx, 0.0, 0.0],
                life_span: 2.0,
                base_damage: 47.0,
                ..Default::default()
            });
        }
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let space = w.space().unwrap();
        assert_eq!(space.impacts_dropped, 0);
        let core = space.impacts.iter().find(|i| i.target == SpaceImpactTarget::Building { index: 0 }).expect("the round on the ship object");
        assert_eq!((core.cause, core.emitter, core.team), (SpaceImpactCause::Round { weapon: 1 }, Some(shooter), 1));
        assert_eq!(core.hull_loss, 47.0);
        assert!(!core.destroyed);
        let wall = space.impacts.iter().find(|i| i.cause == SpaceImpactCause::Round { weapon: 0 }).expect("the round on the wall");
        assert_eq!(wall.target, SpaceImpactTarget::Surface { body: wall_body as i32 });
        assert_eq!(space.body_owner(core_body as i32), SpaceBodyOwner::Building(0));
        assert_eq!(space.body_owner(wall_body as i32), SpaceBodyOwner::Other);
        assert_eq!(space.body_owner(-1), SpaceBodyOwner::Other);
        // The log is per tick.
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(w.space().unwrap().impacts.is_empty());
    }

    /// Ship object `index` of `team` at `at`, met as a sphere of `radius`.
    fn round_object(w: &mut World, index: usize, team: f64, at: [f64; 3], radius: f64) -> SpaceBuildingAttachment {
        add_synthetic_building(w, index as u32, team, 2300.0, at, [None; 3], false);
        let mut matrix = Matrix4::default().elements;
        matrix[12..15].copy_from_slice(&at);
        SpaceBuildingAttachment {
            building_index: index,
            instance: index,
            name: format!("object{index}"),
            class: "object".into(),
            base: "destructablebuilding".into(),
            bodies: [None; 3],
            animated_index: None,
            matrix,
            position: at,
            center: at,
            local_center_offset: [0.0; 3],
            radius,
            sphere: None,
            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: None,
            terminal: None,
        }
    }

    /// A wall across z = 100 (2 m wide and high), empty craft (team, place) in
    /// flight, with bodies of their own (boxes 4 m wide) or without, and ship
    /// objects. Friendly fire is off.
    pub(crate) fn round_scene(mut profile: SpaceFlightProfile, craft: &[(i32, [f64; 3])], bodies: bool, objects: impl FnOnce(&mut World) -> Vec<SpaceBuildingAttachment>) -> Box<World> {
        let (mut w, coll_world) = make_synthetic_f3_world();
        w.sim.calls.result(crate::gen::F3ImpactRules::WORDS, |r, h| crate::gen::F3ImpactRules { friendly_fire: false }.put(r, h));
        f3::f3_impact_rules_in(&mut w);
        f3::reserve_native_slots_in(&mut w, 8);
        add_synthetic_box(&mut w, coll_world, [-1.0, -1.0, 100.0], [1.0, 1.0, 101.0], true);
        let buildings = objects(&mut w);
        profile.collision_tree = bodies.then(|| install_bounds_box_tree(&mut w.collision, [-2.0; 3], [2.0; 3]));
        let pad = SpaceVehiclePad {
            name: "apron".into(), team: 1, profile_index: 0, control_zone: String::new(),
            position: [0.0; 3], yaw: 0.0, matrix: Matrix4::default().elements,
            spawn_count: 1, spawn_time: 1e6, expire_time_enemy: 1e6, expire_time_field: 1e6,
            decay_time: 1e6, respawn_timer: 1e6, floor_y: 0.0,
        };
        let pads: Vec<SpaceVehiclePad> = craft.iter().map(|(team, _)| SpaceVehiclePad { team: *team, ..pad.clone() }).collect();
        let fighters = pads.iter().enumerate().map(|(i, p)| {
            let body = profile.collision_tree.map(|tree| {
                let body = w.collision.body_new(tree, 1) as u32;
                w.collision.state.worlds[coll_world].order.push(body);
                w.collision.state.worlds[coll_world].version += 1;
                body
            });
            let mut f = SpaceFighter::spawned_on_pad(i, 1, i, p, 0, &profile, 0.0, None, body);
            (f.state, f.position, f.velocity) = (SpaceFlightState::Flying, craft[i].1, [0.0; 3]);
            f.sync_collision_body(&profile, &mut w.collision, coll_world, w.movement.flags_mut());
            f
        }).collect();
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            vec![profile], pads, fighters, buildings, vec![], coll_world, w.collision.state.bodies.len(),
        )));
        prepare_synthetic_tail(&mut w);
        w
    }

    /// A soldier of `team` whose middle is at `at`.
    pub(crate) fn add_synthetic_soldier(w: &mut World, team: f64, at: [f64; 3]) -> crate::store::Ref<Unit> {
        let mut body = crate::units::class::soldier_body(&Value::Null, 117.0, 0.0, 0.0);
        body.position = [at[0], at[1] - 0.9, at[2]];
        let mut unit = Unit { alive: true, team, soldier: UnitBody::Soldier(body), ..Default::default() };
        (unit.combat.health, unit.combat.max_health) = (117.0, 117.0);
        (unit.bounds.center, unit.bounds.radius) = (at, 0.9);
        f3::with_owner_rows(w, |store, owner| owner.build(store, unit)).reference()
    }

    /// Lets a team 1 round fly until it is gone, and what it struck.
    fn let_fly(w: &mut World, round: SpaceProjectile) -> Vec<&'static str> {
        w.space_mut().unwrap().ordnance.spawn(SpaceProjectile { active: true, owner_team: 1, ..round });
        let mut struck = Vec::new();
        for _ in 0..120 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            struck.extend(w.space().unwrap().impacts.iter().filter(|i| matches!(i.cause, SpaceImpactCause::Round { .. })).map(|i| match i.target {
                SpaceImpactTarget::Fighter { .. } => "craft",
                SpaceImpactTarget::Soldier => "soldier",
                SpaceImpactTarget::Building { .. } => "object",
                SpaceImpactTarget::Surface { .. } => "surface",
            }));
            if w.space().unwrap().ordnance.active_count() == 0 {
                break;
            }
        }
        assert_eq!(w.space().unwrap().ordnance.active_count(), 0);
        struck
    }

    // An invented bomb (a shell of Gravity 2.5 at 175 m/s) dropped level and far from
    // everything: after one second it has gone its own 175 m and fallen as a shell does,
    // 9.8 times its Gravity, about 12 m; a shell naming no Gravity falls at 9.8.
    #[test]
    fn a_dropped_shell_falls_at_9_8_times_its_gravity() {
        let parse = |props: &str| {
            let text = format!(r#"{{"class":"test_bomb_gun","properties":[],"ordnance":{{"class":"test_bomb","base":"shell","properties":{props}}}}}"#);
            super::flight::parse_space_weapon(&bfe_content::json::parse(&text).unwrap(), 0)
        };
        let bomb = parse(r#"[["Velocity","175.0"],["Gravity","2.5"],["LifeSpan","10.0"]]"#);
        assert_eq!((bomb.ordnance_kind, bomb.gravity), (SpaceOrdnanceKind::BombShell, 9.8 * 2.5));
        assert_eq!(parse(r#"[["Velocity","175.0"]]"#).gravity, 9.8);
        // A bolt's or a missile's Gravity is never read: they do not fall.
        for base in ["bolt", "missile"] {
            let text = format!(r#"{{"class":"test_gun","properties":[],"ordnance":{{"class":"test_round","base":"{base}","properties":[["Velocity","350.0"],["Gravity","1.2"]]}}}}"#);
            assert_eq!(super::flight::parse_space_weapon(&bfe_content::json::parse(&text).unwrap(), 0).gravity, 0.0, "{base}");
        }
        let mut w = round_scene(SpaceFlightProfile::default(), &[], false, |_| vec![]);
        let start = [0.0, 500.0, -1000.0];
        let round = SpaceProjectile {
            kind: SpaceOrdnanceKind::BombShell,
            position: start,
            previous_position: start,
            velocity: [bomb.velocity, 0.0, 0.0],
            life_span: bomb.life_span,
            gravity: bomb.gravity,
            ..Default::default()
        };
        w.space_mut().unwrap().ordnance.spawn(SpaceProjectile { active: true, owner_team: 1, ..round });
        for _ in 0..60 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        let p = w.space().unwrap().ordnance.slots.iter().find(|p| p.active).expect("the bomb still flies").position;
        let (gone, fallen) = (p[0] - start[0], start[1] - p[1]);
        assert!((gone - 175.0).abs() < 1e-6, "{gone}");
        assert!((fallen - 0.5 * 24.5).abs() < 0.3, "{fallen}");
    }

    const TEST_BLAST: SpaceExplosionSpec = SpaceExplosionSpec {
        damage: 80.0, inner_radius: 4.0, outer_radius: 20.0, scales: [1.0, 1.0, 1.0, 1.0, 0.5], shield_scale: 1.0,
    };

    #[test]
    fn only_the_built_mesh_replaces_a_live_objects_hit_sphere() {
        for look in [props::State::Built, props::State::Destroyed, props::State::Unbuilt] {
            let mut w = round_scene(SpaceFlightProfile::default(), &[], false, |w| {
                let scene = w.fleet.collision.as_ref().unwrap().world;
                // The shot passes inside the sphere but misses the offset mesh.
                let (_, kernel) = add_synthetic_box(w, scene, [2., -1., 35.], [3., 1., 37.], true);
                let mut front = round_object(w, 0, 2., [0., 0., 36.], 4.);
                front.bodies[look.index()] = Some(kernel);
                vec![front, round_object(w, 1, 2., [0., 0., 70.], 4.)]
            });
            let hits = let_fly(&mut w, SpaceProjectile {
                velocity: [0., 0., 610.], life_span: 2., base_damage: 23., ..Default::default()
            });
            assert_eq!(hits, ["object"]);
            let hurt = [0, 1].map(|i| w.space_building_snapshot(i).unwrap().health < 2300.);
            let through = look == props::State::Built;
            assert_eq!(hurt, [!through, through], "mesh on {look:?}");
        }
    }

    #[test]
    fn a_round_strikes_the_first_thing_on_its_way_and_sets_off_its_blast_there() {
        // An enemy craft, soldier and ship object before the wall, whichever
        // of them there are, and an enemy craft beside where the round meets it.
        let round = SpaceProjectile { velocity: [0.0, 0.0, 610.0], life_span: 2.0, base_damage: 23.0, blast: TEST_BLAST, ..Default::default() };
        let strike = |bodies: bool, craft: bool, soldier: bool, object: bool| {
            let ahead = if craft { [0.0, 0.0, 20.0] } else { [0.0, 300.0, 20.0] };
            let mut w = round_scene(SpaceFlightProfile::default(), &[(2, ahead), (2, [8.0, 0.0, 99.0])], bodies, |w| {
                if object { vec![round_object(w, 0, 2.0, [0.0, 0.0, 75.0], 5.0)] } else { vec![] }
            });
            let soldier = soldier.then(|| add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 45.0]));
            let health = w.space().unwrap().fighters[0].health;
            let struck = let_fly(&mut w, round).join(" ");
            let craft = &w.space().unwrap().fighters;
            let hurt = [
                health - craft[0].health,
                soldier.map_or(0.0, |s| 117.0 - w.sim.store.unit.get(s).unwrap().combat.health),
                if object { 2300.0 - w.space_building_snapshot(0).unwrap().health } else { 0.0 },
                health - craft[1].health,
            ];
            (struck, hurt.map(|h| h > 0.0))
        };
        for bodies in [false, true] {
            assert_eq!(strike(bodies, true, true, true), ("craft".into(), [true, false, false, false]));
            assert_eq!(strike(bodies, false, true, true), ("soldier".into(), [false, true, false, false]));
            assert_eq!(strike(bodies, false, false, true), ("object".into(), [false, false, true, false]));
            assert_eq!(strike(bodies, false, false, false), ("surface".into(), [false, false, false, true]));
        }
    }

    #[test]
    fn building_damage_uses_the_same_human_flag_on_the_body_and_its_launch() {
        let mut w = World::new();
        let pilot = w.sim.store.unit.insert(Unit { human: true, alive: true, ..Default::default() });
        let key = F3UnitKey::of(pilot, w.sim.store.unit.get(pilot).unwrap());
        let launch = w.space_launch_owner(&key).unwrap();
        assert!(!attacker_is_ai(&w, Attacker::Unit(pilot)));
        assert!(!attacker_is_ai(&w, Attacker::OwnerSnapshot(launch)));
        w.sim.store.unit.get_mut(pilot).unwrap().human = false;
        assert!(attacker_is_ai(&w, Attacker::Unit(pilot)));
        assert!(!attacker_is_ai(&w, Attacker::OwnerSnapshot(launch)));
        let bot_launch = w.space_launch_owner(&key).unwrap();
        assert!(attacker_is_ai(&w, Attacker::OwnerSnapshot(bot_launch)));
    }

    #[test]
    fn single_owner_f3_props_shields_clamp_no_passive_event_and_emits_object_killed() {
        struct Recorder(Rc<RefCell<Vec<Event>>>, Rc<RefCell<bool>>);
        impl EventRules for Recorder {
            fn tick(&mut self, _: f64, batch: &EventQueue, actions: &mut dyn RuleActions) {
                self.0.borrow_mut().extend_from_slice(batch.events());
                if let Ok(handle) = actions.find_object("synth_core") {
                    if actions
                        .set_property(&handle, ObjectProperty::LockOn(true))
                        .is_ok()
                    {
                        *self.1.borrow_mut() = true;
                    }
                }
            }
        }

        let (mut w, coll_world) = make_synthetic_f3_world();
        let (built_ref, built_k) = add_synthetic_box(&mut w, coll_world, [8.0, 0.0, -2.0], [12.0, 4.0, 2.0], true);
        let (dest_ref, dest_k) = add_synthetic_box(&mut w, coll_world, [8.0, 0.0, -2.0], [12.0, 1.0, 2.0], false);
        let owner = add_synthetic_building(
            &mut w,
            0,
            2.0,
            400.0,
            [10.0, 2.0, 0.0],
            [Some(built_ref), Some(dest_ref), None],
            true,
        );

        let att = SpaceBuildingAttachment {
            building_index: 0,
            instance: 0,
            name: "synth_core".into(),
            class: "synth_reactor".into(),
            base: "destructablebuilding".into(),
            bodies: [Some(built_k), Some(dest_k), None],
            animated_index: None,
            matrix: {
                let mut m = Matrix4::default().elements;
                m[12] = 10.0;
                m[13] = 2.0;
                m
            },
            position: [10.0, 2.0, 0.0],
            center: [10.0, 2.0, 0.0],
            local_center_offset: [0.0; 3],
            radius: 3.0,
            sphere: None,

            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: None,
            terminal: None,
        };
        let bf = SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null),
            SpaceWorldAnims::default(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![att],
            Vec::new(),
            coll_world,
            w.collision.state.bodies.len(),
        );
        w.space = Some(Box::new(bf));

        // Attach EventRules handler through the public rule factory seam (no edits to battle/).
        prepare_synthetic_tail(&mut w);
        let captured = Rc::new(RefCell::new(Vec::<Event>::new()));
        let prop_set = Rc::new(RefCell::new(false));
        let cap_c = Rc::clone(&captured);
        let prop_c = Rc::clone(&prop_set);
        w.register_rule_factory(move |family, mode, _params| {
            if family == bfe_family::GameFamily::Swbf2 && mode == "synth_space" {
                Ok(Box::new(Recorder(Rc::clone(&cap_c), Rc::clone(&prop_c))))
            } else {
                Err(RuleError::NotAvailable)
            }
        });
        let named = vec![NamedObject {
            object: ObjectHandle::Prop(owner.clone()),
            name: Some("synth_core".into()),
            class: Some("synth_reactor".into()),
        }];
        crate::battle::f4_tail::select_rules(
            &mut w,
            bfe_family::GameFamily::Swbf2,
            "synth_space",
            crate::battle::rules::ModeParameters {
                command_limit: 16,
                timer_limit: 1,
                score_limit: None,
                time_limit: None,
            },
            named,
        )
        .expect("select synthetic space rules");

        // A complete ordnance batch can strike one canonical building in one tick.
        for _ in 0..MAX_SPACE_PROJECTILES {
            w.space_mut().unwrap().plant_timebomb(
                [10.0, 2.0, 0.0], None, 1, false, SPACE_FIXED_DT, 0.25, 1.0, 2.0,
            ).unwrap();
        }
        for _ in 0..7 { assert!(w.space_step_tick(SPACE_FIXED_DT)); }
        assert_eq!(w.space_building_snapshot(0).unwrap().health, 400.0 - MAX_SPACE_PROJECTILES as f64 * 0.25);
        w.space_set_building_property(0, ObjectProperty::Health(400.0)).unwrap();

        w.space_set_building_property(0, ObjectProperty::CurrentShield(200.0)).unwrap();
        w.space_set_building_property(0, ObjectProperty::MaxShield(200.0)).unwrap();
        assert_eq!(w.space_building_shields(0), Some((200.0, 200.0, 0.0)));
        w.space_set_building_property(0, ObjectProperty::CurrentShield(100.0)).unwrap();
        w.space_set_building_property(0, ObjectProperty::AddShield(20.0)).unwrap();

        // Passive AddShield recharge must advance canonical shields WITHOUT
        // flooding SpaceEvent::ShieldChanged.
        for _ in 0..30 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            assert!(
                !w.space()
                    .unwrap()
                    .events()
                    .iter()
                    .any(|e| matches!(e, SpaceEvent::ShieldChanged { .. })),
                "passive AddShield recharge must not emit ShieldChanged"
            );
        }
        let snap1 = w.space_building_snapshot(0).unwrap();
        assert!(snap1.cur_shield > 109.0 && snap1.cur_shield <= 200.0);

        let character = w.sim.store.character.insert(crate::gen::Character { team: 1.0, human: true, ..Default::default() });
        let unit = w.sim.store.unit.insert(crate::gen::Unit { alive: true, human: true, team: 1.0, character: Some(character), ..Default::default() });
        let key = w.space_unit_key(unit).unwrap();
        let owner_at_launch = w.space_launch_owner(&key).unwrap();
        w.space_mut().unwrap().plant_timebomb([9.0,1.0,0.0], Some(owner_at_launch), 1, false, 0.5, 900.0, 6.0, 12.0).unwrap();
        w.sim.store.unit.remove(unit).unwrap();
        let other = w.sim.store.character.insert(crate::gen::Character { team: 2.0, ..Default::default() });
        let replacement = w.sim.store.unit.insert(crate::gen::Unit { alive: true, team: 2.0, character: Some(other), ..Default::default() });
        assert_eq!(replacement.slot, unit.slot);
        assert_ne!(replacement.gen, unit.gen);
        assert!(w.space_launch_owner(&key).is_none());
        for _ in 0..35 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        let tail_in = F4TailInput { dt: SPACE_FIXED_DT, server: true, ..Default::default() };
        let bank = crate::battle::f4_live::tail_input_bank_mut_in(&mut w).unwrap();
        tail_in.put(bank, &mut Vec::new());
        w.tick.running = true;
        crate::battle::f4_tail::f4_tail_in(&mut w);
        w.tick.running = false;

        let snap_dead = w.space_building_snapshot(0).unwrap();
        assert!(!snap_dead.alive);
        assert_eq!(snap_dead.health, 0.0);
        assert_eq!(snap_dead.cur_shield, 0.0);
        assert_eq!(w.space_body_enabled(built_k), Some(false));
        assert_eq!(w.space_body_enabled(dest_k), Some(true));
        let recorded = captured.borrow();
        let mut kills = recorded.iter().filter_map(|event| match event {
            Event::ObjectKilled { object, killer } if *object == ObjectHandle::Prop(owner.clone()) => Some(*killer),
            _ => None,
        });
        assert_eq!(kills.next(), Some(Some(character)));
        assert_eq!(kills.next(), None);
        assert!(w.space_repair_building(0, 400.0, 2) > 0.0);
        let rebuilt = w.space_building_snapshot(0).unwrap();
        assert_ne!(rebuilt.owner.life, owner.life);
        assert_eq!(w.space_building_handle(0), Some(ObjectHandle::Prop(rebuilt.owner)));
        assert!(*prop_set.borrow(), "RuleActions::set_property(LockOn) must route into space attachment");
        assert!(w.space_building_snapshot(0).unwrap().lock_on_enabled);
    }

    /// What an empty enemy craft at `at` loses to a team 1 round let fly.
    fn lost_to_round(at: [f64; 3], round: SpaceProjectile) -> f64 {
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, at), (1, [0.0, 0.0, -900.0])], true, |_| vec![]);
        let health = w.space().unwrap().fighters[0].health;
        let_fly(&mut w, round);
        health - w.space().unwrap().fighters[0].health
    }

    #[test]
    fn a_round_bursts_at_the_end_of_its_life_by_the_blast_its_class_names_for_it_or_vanishes() {
        // 0.41 s at 400 m/s: 164 m, 24.6 ticks. The craft is 3 m beside its end.
        let at = [3.0, 30.0, 164.0];
        let round = SpaceProjectile { position: [0.0, 30.0, 0.0], velocity: [0.0, 0.0, 400.0], life_span: 0.41, ..Default::default() };
        assert_eq!(lost_to_round(at, SpaceProjectile { expire_blast: TEST_BLAST, ..round }), 80.0);
        assert_eq!(lost_to_round(at, SpaceProjectile { blast: TEST_BLAST, ..round }), 0.0);
        // A round that lives 93 m does not reach the wall at 100 m, though its
        // last tick would; one that strikes it does not burst by the other blast.
        let at = [3.0, 0.0, 99.8];
        let round = SpaceProjectile { velocity: [0.0, 0.0, 610.0], life_span: 0.1525, ..Default::default() };
        assert_eq!(lost_to_round(at, SpaceProjectile { blast: TEST_BLAST, ..round }), 0.0);
        assert_eq!(lost_to_round(at, SpaceProjectile { life_span: 0.3, expire_blast: TEST_BLAST, ..round }), 0.0);
        assert_eq!(lost_to_round(at, SpaceProjectile { life_span: 0.3, blast: TEST_BLAST, ..round }), 80.0);
    }

    #[test]
    fn a_guided_rocket_goes_up_at_the_end_of_its_life_and_when_its_pilot_is_gone() {
        let at = [3.0, 30.0, 164.0];
        let critical = SpaceExplosionSpec { damage: 400.0, ..TEST_BLAST };
        let rocket = SpaceProjectile {
            kind: SpaceOrdnanceKind::GuidedRocket, position: [0.0, 30.0, 0.0], velocity: [0.0, 0.0, 400.0], life_span: 0.41,
            guided_boost_speed: 400.0, guided_boost_threshold: 0.8, blast: TEST_BLAST, guided_blast_boost: critical, ..Default::default()
        };
        // Past its boost threshold it goes up by the critical blast, short of
        // it by the plain one.
        assert_eq!(lost_to_round(at, rocket), 400.0);
        assert_eq!(lost_to_round(at, SpaceProjectile { guided_boost_speed: 600.0, ..rocket }), 80.0);
        // One whose pilot's seat is empty goes up where it is, by the plain one.
        let orphan = SpaceProjectile { position: [0.0, 30.0, 164.0], life_span: 8.0, guided_pilot_fighter: Some((1, 1, 0)), ..rocket };
        assert_eq!(lost_to_round(at, orphan), 80.0);
    }

    #[test]
    fn a_held_launcher_guides_successive_shots_at_the_same_moving_craft() {
        let missile = SpaceWeaponSpec {
            channel: 1, ordnance_kind: SpaceOrdnanceKind::Missile, launcher: true, lock_time: 0.25,
            shot_delay: 0.09, velocity: 240.0, turn_rate: 1.5, ..Default::default()
        };
        let profile = SpaceFlightProfile { weapons: vec![SpaceWeaponSpec::default(), missile], ..Default::default() };
        let mut w = round_scene(profile, &[(1, [0.0, 100.0, 0.0]), (2, [50.0, 100.0, 400.0])], false, |_| vec![]);
        let u = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
        let owner = w.space_launch_owner(&w.space_unit_key(u).unwrap()).unwrap();
        for tick in 0..40 {
            let f = &mut w.space_mut().unwrap().fighters;
            f[0].pilot = Some(SpacePilotId { owner, team: 1, is_human: true, repair_capable: false });
            f[0].pending_input = SpacePilotInput { lock_target: tick == 0, fire_secondary: tick >= 20, ..Default::default() };
            f[1].position[0] += 0.5;
            if tick == 20 { assert!(f[0].lock.locked); }
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        let space = w.space().unwrap();
        assert_eq!(space.ordnance.active_count(), 4);
        for p in space.ordnance.slots.iter().filter(|p| p.active) {
            assert_eq!((p.lock_kind, p.lock_target, p.lock_generation), (SpaceLockTargetKind::Fighter, 1, 1));
            assert!(p.velocity[0] > 0.0, "each missile turns toward the crossing craft");
        }
        w.space_mut().unwrap().fighters[1].generation += 1;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let space = w.space().unwrap();
        assert!(!space.fighters[0].lock.locked);
        assert!(space.ordnance.slots.iter().all(|p| p.lock_kind == SpaceLockTargetKind::None));
    }

    #[test]
    fn a_held_launcher_drops_its_lock_on_a_new_mark_or_reload_and_a_bots_guides_one_shot() {
        let missile = SpaceWeaponSpec {
            channel: 1, ordnance_kind: SpaceOrdnanceKind::Missile, launcher: true, lock_time: 0.25, lock_on_range: 1000.0,
            shot_delay: 0.09, rounds_per_clip: 6, reload_time: 0.5, velocity: 240.0, turn_rate: 1.5, ..Default::default()
        };
        // The target of each missile fired from tick 20, the trigger held all the way.
        let fired = |is_human: bool, remark: u32| {
            let profile = SpaceFlightProfile { weapons: vec![SpaceWeaponSpec::default(), missile.clone()], ..Default::default() };
            let places = [[0.0, 100.0, 0.0], [0.0, 100.0, 900.0], [200.0, 100.0, 900.0]];
            let mut w = round_scene(profile, &[(1, places[0]), (2, places[1]), (2, places[2])], false, |_| vec![]);
            let u = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
            let owner = w.space_launch_owner(&w.space_unit_key(u).unwrap()).unwrap();
            let (mut shots, mut seen) = (Vec::new(), 0);
            for tick in 0..90 {
                let f = &mut w.space_mut().unwrap().fighters;
                f[0].pilot = Some(SpacePilotId { owner, team: 1, is_human, repair_capable: false });
                f[0].pending_input = SpacePilotInput { lock_target: tick == 0 || tick == remark || !is_human, fire_secondary: tick >= 20, ..Default::default() };
                for (f, at) in f.iter_mut().zip(places) { f.position = at; }
                if tick == 20 { assert!(f[0].lock.locked); }
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                let space = w.space().unwrap();
                if space.fighters[0].weapons[1].shots_fired > seen {
                    seen = space.fighters[0].weapons[1].shots_fired;
                    let shot = space.ordnance.slots.iter().filter(|p| p.active).min_by(|a, b| a.age.total_cmp(&b.age)).unwrap();
                    shots.push((shot.lock_kind == SpaceLockTargetKind::Fighter).then_some(shot.lock_target));
                }
            }
            shots
        };
        let whole = fired(true, 0);
        assert!(whole.len() > 6 && whole[..6].iter().all(|t| *t == Some(1)), "{whole:?}");
        assert!(whole[6..].iter().all(Option::is_none), "a new clip needs a new lock: {whole:?}");
        let marked = fired(true, 28);
        assert!(marked[..2].iter().all(|t| *t == Some(1)) && marked[2..].iter().all(Option::is_none), "{marked:?}");
        let bot = fired(false, 0);
        assert!(bot[0] == Some(1) && bot[1].is_none(), "{bot:?}");
    }

    #[test]
    fn a_roll_throws_off_both_salvos_and_a_new_trigger_press_needs_a_new_lock() {
        let missile = SpaceWeaponSpec {
            channel: 1, ordnance_kind: SpaceOrdnanceKind::Missile, launcher: true, lock_time: 0.5, lock_on_range: 100.0,
            shot_delay: 0.5, salvo_count: 2, salvo_delay: 0.1, salvo_delay_max: 0.1, rounds_per_clip: 6, reload_time: 4.0,
            velocity: 350.0, launch_speed: 300.0, acceleration: 100.0, turn_rate: 1.75, life_span: 5.0,
            ..Default::default()
        };
        let profile = SpaceFlightProfile { weapons: vec![SpaceWeaponSpec::default(), missile], ..Default::default() };
        let mut w = round_scene(profile, &[(1, [0.0, 100.0, 0.0]), (2, [200.0, 100.0, 900.0])], false, |_| vec![]);
        let u = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
        let owner = w.space_launch_owner(&w.space_unit_key(u).unwrap()).unwrap();
        let tick = |w: &mut World, lock_target: bool, fire_secondary: bool| {
            let f = &mut w.space_mut().unwrap().fighters;
            f[0].pilot = Some(SpacePilotId { owner, team: 1, is_human: true, repair_capable: false });
            f[0].pending_input = SpacePilotInput { lock_target, fire_secondary, ..Default::default() };
            // Both craft hold their places; the enemy rolls without end.
            for (f, at) in f.iter_mut().zip([[0.0, 100.0, 0.0], [200.0, 100.0, 900.0]]) { f.position = at; }
            f[1].trick = SpaceTrick::BarrelRight;
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        };
        // Holding the trigger finds no target; the round flies straight.
        tick(&mut w, false, true);
        let round = *w.space().unwrap().ordnance.slots.iter().find(|p| p.active).unwrap();
        assert_eq!(round.lock_kind, SpaceLockTargetKind::None);
        for _ in 0..60 { tick(&mut w, false, false); }
        assert_eq!(w.space().unwrap().fighters[0].lock.kind, SpaceLockTargetKind::None);
        // A press takes the enemy, past the weapon's own lock range, and the lock builds by itself.
        tick(&mut w, true, false);
        for _ in 0..40 { tick(&mut w, false, false); }
        assert!(w.space().unwrap().fighters[0].lock.locked);
        let homing = |w: &World| w.space().unwrap().ordnance.slots.iter()
            .filter(|p| p.active && p.lock_kind == SpaceLockTargetKind::Fighter && p.lock_target == 1).count();
        for _ in 0..12 { tick(&mut w, false, true); }
        assert_eq!(homing(&w), 2, "both salvos of the shot are guided");
        // Let the shot end, then press again before a new lock is built.
        for _ in 0..27 { tick(&mut w, false, false); }
        for _ in 0..3 { tick(&mut w, false, true); }
        let f = &w.space().unwrap().fighters[0];
        assert!(f.weapons[1].shots_fired > 4 && !f.lock.locked);
        assert_eq!((homing(&w), f.lock.target_index), (2, 1), "the target stays");
        let mut least: f64 = 1e9;
        for _ in 0..150 {
            tick(&mut w, false, false);
            for p in w.space().unwrap().ordnance.slots.iter().filter(|p| p.active && p.lock_kind != SpaceLockTargetKind::None) {
                least = v8math::min(least, v8math::hypot3(p.position[0] - 200.0, p.position[1] - 100.0, p.position[2] - 900.0));
            }
        }
        assert!((12.0..20.0).contains(&least), "passed {least} m from the rolling craft");
    }

    #[test]
    fn a_new_mark_shows_at_once_after_the_last_salvo_of_a_locked_shot() {
        let missile = SpaceWeaponSpec {
            channel: 1, ordnance_kind: SpaceOrdnanceKind::Missile, launcher: true, lock_time: 0.5, lock_on_range: 100.0,
            shot_delay: 2.0, salvo_count: 2, salvo_delay: 0.2, salvo_delay_max: 0.2, rounds_per_clip: 6, reload_time: 4.0,
            velocity: 350.0, turn_rate: 1.75, life_span: 5.0, ..Default::default()
        };
        let profile = SpaceFlightProfile { weapons: vec![SpaceWeaponSpec::default(), missile], ..Default::default() };
        let places = [[0.0, 100.0, 0.0], [0.0, 100.0, 900.0], [200.0, 100.0, 900.0]];
        let mut w = round_scene(profile, &[(1, places[0]), (2, places[1]), (2, places[2])], false, |_| vec![]);
        let u = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
        let owner = w.space_launch_owner(&w.space_unit_key(u).unwrap()).unwrap();
        let tick = |w: &mut World, lock_target: bool, fire_secondary: bool| {
            let f = &mut w.space_mut().unwrap().fighters;
            f[0].pilot = Some(SpacePilotId { owner, team: 1, is_human: true, repair_capable: false });
            f[0].pending_input = SpacePilotInput { lock_target, fire_secondary, ..Default::default() };
            for (f, at) in f.iter_mut().zip(places) { f.position = at; }
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let f = &w.space().unwrap().fighters[0];
            (f.lock.target_index, f.lock.locked, f.weapons[1].clock)
        };
        tick(&mut w, true, false);
        for _ in 0..40 { tick(&mut w, false, false); }
        let (target, locked, clock) = tick(&mut w, false, true);
        assert!(target == 1 && locked && clock.salvos == 1, "held for the salvo still to come");
        let (target, locked, _) = tick(&mut w, true, true);
        assert!(target == 1 && locked, "which follows the craft it was fired at");
        for _ in 0..15 { tick(&mut w, false, true); }
        let (target, locked, clock) = tick(&mut w, false, true);
        assert!(target == 2 && !locked && clock.salvos == 0 && !clock.done(), "the new mark, long before the next shot");
        let guided = w.space().unwrap().ordnance.slots.iter().filter(|p| p.active && p.lock_target == 1 && p.lock_kind != SpaceLockTargetKind::None);
        assert_eq!(guided.count(), 2);
    }

    #[test]
    fn landing_regions_inhibit_every_seat_and_cancel_pending_salvos() {
        let gun = SpaceWeaponSpec {
            rounds_per_clip: 8, heat_per_shot: 0.1, salvo_count: 3,
            salvo_delay: 0.1, salvo_delay_max: 0.1, shot_delay: 0.2,
            ..Default::default()
        };
        let profile = SpaceFlightProfile {
            seat_count: 2,
            weapons: vec![
                gun.clone(),
                SpaceWeaponSpec { channel: 1, initial_salvo_delay: 0.1, lock_on_range: 500.0, ..gun.clone() },
                SpaceWeaponSpec { seat: 1, ordnance_kind: SpaceOrdnanceKind::Beam, ..gun },
            ],
            ..Default::default()
        };
        let mut w = round_scene(profile, &[(1, [0.0, 10.0, 0.0]), (2, [0.0, 10.0, 300.0])], false, |_| vec![]);
        let controls = crate::wire::space::quantize_pilot_controls(local::PilotControls {
            flight: SpacePilotInput { fire_primary: true, fire_secondary: true, lock_target: true, ..Default::default() },
            ..Default::default()
        });
        for seat in 0..=1 {
            let u = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
            let owner = w.space_launch_owner(&w.space_unit_key(u).unwrap()).unwrap();
            let id = SpacePilotId { owner, team: 1, is_human: seat == 0, repair_capable: false };
            let f = &mut w.space_mut().unwrap().fighters[0];
            if seat == 0 { f.pilot = Some(id); } else { f.gunners[0] = Some(id); }
            let input = SpacePilotInput { weapon_index: (seat == 1).then_some(2), ..controls.flight };
            assert!(w.space_control_seat(SpaceSeat { fighter: 0, generation: 1, seat, owner }, input));
        }

        // A map volume only becomes a hangar when the mission registers it.
        // This enemy bay has no collision deck to sample for landing.
        w.space_mut().unwrap().bounds.authored_regions.push(bounds::OrientedRegion::from_matrix(
            "bay".into(), 2, Matrix4::default().elements, [60.0; 3], None,
        ));
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let f = &w.space().unwrap().fighters[0];
        assert_eq!(f.weapons[0].shots_fired, 1);
        assert_eq!(f.weapons[2].shots_fired, 1);
        assert!(f.weapons[1].clock.salvos > 0);
        assert_eq!((f.seat_targets[0].current.kind, f.weapon_locks[0].target_index), (SpaceLockTargetKind::Fighter, 1));
        assert_eq!(w.space().unwrap().ordnance.active_count(), 2);
        assert_eq!(w.space_add_landing_region("Bay"), Some(0));
        assert!(w.space().unwrap().bounds.landing_zones[0].floor_y.is_none());
        for tick in 0..30 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let sp = w.space().unwrap();
            assert!(sp.events.iter().all(|e| !matches!(e, SpaceEvent::WeaponFired { .. })));
            // Only the attached beam stops on entry. The bolt can fly on
            // and hit the target during the rest of the cooldown.
            if tick == 0 {
                assert_eq!(sp.ordnance.active_count(), 1);
                assert!(sp.ordnance.slots.iter().any(|p| p.active && p.kind == SpaceOrdnanceKind::Bolt));
            }
            let f = &sp.fighters[0];
            assert_eq!(f.lock, Default::default());
            for (i, fired) in [1, 0, 1].into_iter().enumerate() {
                let rt = &f.weapons[i];
                assert_eq!((rt.shots_fired, rt.ammo_in_clip), (fired, 8 - fired));
                assert!(!rt.trigger_was_held && rt.clock.salvos == 0 && rt.warm_up == 0.0);
                assert_eq!(f.weapon_locks[i], Default::default());
            }
        }
        assert_eq!(w.space().unwrap().fighters[0].weapons[0].heat, 0.0);
        assert!(w.space_remove_landing_region("bay"));
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let f = &w.space().unwrap().fighters[0];
        assert_eq!(f.weapons[0].shots_fired, 2);
        assert_eq!(f.weapons[1].shots_fired, 0, "the delayed shot starts afresh");
        assert_eq!(f.weapons[2].shots_fired, 2);
    }

    #[test]
    fn a_deselected_craft_weapon_drops_the_rest_of_its_shot() {
        // Two pilot weapons: weapon 0 fires four salvos 0.25 s apart; weapon 1
        // is a second gun on the same seat. Pulling weapon 0 for one tick then
        // staying on it finishes all four salvos; switching to weapon 1 drops
        // the three that remain.
        let w0 = SpaceWeaponSpec {
            salvo_count: 4, shots_per_salvo: 1, salvo_delay: 0.25, salvo_delay_max: 0.25,
            shot_delay: 0.5, velocity: 400.0, life_span: 1.0, max_damage: 10.0, seat: 0, channel: 0,
            ..Default::default()
        };
        let w1 = SpaceWeaponSpec { salvo_count: 1, shot_delay: 0.5, seat: 0, channel: 1, ..w0.clone() };
        let run = |switch_to: Option<u8>, initial_delay: f64| -> u32 {
            let profile = SpaceFlightProfile {
                weapons: vec![SpaceWeaponSpec { initial_salvo_delay: initial_delay, ..w0.clone() }, w1.clone()],
                ..Default::default()
            };
            let mut w = round_scene(profile, &[(1, [0.0, 0.0, -50.0])], false, |_| vec![]);
            let pilot = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
            let key = w.space_unit_key(pilot).unwrap();
            let owner = w.space_launch_owner(&key).unwrap();
            let f = &mut w.space_mut().unwrap().fighters[0];
            f.pilot = Some(SpacePilotId { owner, team: 1, is_human: true, repair_capable: false });
            f.pending_input = SpacePilotInput { weapon_index: Some(0), fire_primary: true, ..Default::default() };
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let f = &mut w.space_mut().unwrap().fighters[0];
            f.pending_input = SpacePilotInput { weapon_index: switch_to, fire_primary: false, ..Default::default() };
            for _ in 0..90 {
                assert!(w.space_step_tick(SPACE_FIXED_DT));
            }
            w.space().unwrap().fighters[0].weapons[0].shots_fired
        };
        assert_eq!(run(Some(0), 0.0), 4);
        assert_eq!(run(Some(1), 0.0), 1);
        assert_eq!(run(Some(1), 0.2), 0);
    }

    fn test_ship_guns(w: &mut World, count: usize) -> Vec<SpaceBuildingAttachment> {
        (0..count).map(|index| {
            add_synthetic_building(w, index as u32, 1.0, 900.0, [0.0; 3], [None; 3], false);
            SpaceBuildingAttachment {
                building_index: index, instance: index, name: format!("gun{index}"), class: "gun".into(), base: "armedbuilding".into(),
                bodies: [None; 3], animated_index: None, matrix: Matrix4::default().elements, position: [0.0; 3],
                center: [0.0; 3], local_center_offset: [0.0; 3], radius: 2.0, sphere: None, visible: true,
                lock_on_enabled: false, ai_damage_threshold: 0.0, damage_category: SpaceDamageCategory::Building,
                death_explosion: None, last_life: None, last_alive: true, terminal: None,
                turret: Some(SpaceTurretState {
                    pilot_type: SpaceTurretPilotType::SelfPiloted,
                    weapon: SpaceWeaponSpec {
                        shot_delay: 0.5, velocity: 700.0, life_span: 1.0, max_damage: 1.0,
                        ai_bubble: aim::MissBubble { size: 0.5, divider: 60.0, clamp: 4.0 },
                        ..Default::default()
                    },
                    filter: TurretTargetFilter { target_person: false, target_vehicle: true, target_building: false, min_range: 5.0, max_range: 800.0 },
                    yaw: 0.0, pitch: 0.0, prev_yaw: 0.0, prev_pitch: 0.0,
                    yaw_min: -std::f64::consts::PI, yaw_max: std::f64::consts::PI, pitch_min: -1.5, pitch_max: 1.5,
                    turn_rate: 60.0, pitch_rate: 60.0,
                    clock: Default::default(), barrage_remaining: 0, barrage_timer: 0.0, trigger_was_held: false,
                    warm_up: 0.0, heat: 0.0, overheated: false, shots_fired: 0, muzzle_offsets: Vec::new(), muzzle_pivot: [0.0; 3],
                    remote_operator: None, pending_remote_aim: None, pending_remote_fire: false,
                    pending_remote_spread_scale: None, kick: Default::default(),
                }),
            }
        }).collect()
    }

    #[test]
    fn enhanced_ship_guns_cover_fighters_in_pairs() {
        let fire = |enhanced, command_flyer, another_fighter| {
            let profile = SpaceFlightProfile { is_command_flyer: command_flyer, ..Default::default() };
            let craft = [(2, [0., 0., 40.]), (2, [40., 0., 50.])];
            let targets = if another_fighter { &craft[..] } else { &craft[..1] };
            let mut w = round_scene(profile, targets, false, |w| test_ship_guns(w, 4));
            let settings = AiColdSettings {
                enhanced,
                capacity: AiCapacity { scopes: 2, ..Default::default() },
                ..Default::default()
            };
            w.ai.begin_swbf2(crate::ai::nav::Nav::empty(Default::default()), &settings, &mut w.sim.strings, Default::default());
            let mut near = [false; 4];
            let mut far = [false; 4];
            for _ in 0..8 {
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                for event in &w.space().unwrap().events {
                    if let SpaceEvent::WeaponFired { building: Some(gun), direction, .. } = event {
                        if direction[0] > 0.3 {
                            far[*gun] = true;
                        } else {
                            near[*gun] = true;
                        }
                    }
                }
            }
            [near, far].map(|guns| guns.into_iter().filter(|fired| *fired).count())
        };
        assert_eq!(fire(false, false, true), [4, 0]);
        assert_eq!(fire(true, false, true), [2, 2]);
        assert_eq!(fire(true, false, false), [2, 0]);
        assert_eq!(fire(true, true, false), [4, 0]);
    }

    /// A gun of team 1 that fires on its own at a craft of team 2 flying
    /// about 290 m away, ridden by a human or by a bot: how far, in radians, the
    /// gun's barrel lies off the craft's exact lead after a second.
    fn gun_lies_off_the_lead(human: bool) -> f64 {
        let profile = SpaceFlightProfile { bounds_min: [-6.0, -2.0, -6.0], bounds_max: [6.0, 2.0, 6.0], max_speed: 15.0, mid_speed: 10.0, ..Default::default() };
        let mut w = round_scene(profile, &[(2, [-260.0, 20.0, 120.0])], false, |w| test_ship_guns(w, 1));
        let rider = add_synthetic_soldier(&mut w, 2.0, [0.0, 900.0, 0.0]);
        let key = w.space_unit_key(rider).unwrap();
        let owner = w.space_launch_owner(&key).unwrap();
        w.space_mut().unwrap().fighters[0].pilot = Some(SpacePilotId { owner, team: 2, is_human: human, repair_capable: false });
        for _ in 0..60 {
            let f = &mut w.space_mut().unwrap().fighters[0];
            f.pending_input = SpacePilotInput { throttle: 1.0, ..Default::default() };
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        let space = w.space().unwrap();
        let (f, gun) = (&space.fighters[0], &space.buildings[0]);
        let turret = gun.turret.as_ref().unwrap();
        let barrel = objects::barrel_direction(turret, &gun.matrix);
        let exact = lead_target_direction(gun.center, f.position, f.velocity, turret.weapon.round_speed()).unwrap();
        v8math::acos((barrel[0] * exact[0] + barrel[1] * exact[1] + barrel[2] * exact[2]).clamp(-1.0, 1.0))
    }

    #[test]
    fn a_ship_gun_aims_off_a_crafts_lead_by_the_crafts_sphere_of_miss_and_less_when_bots_ride_it() {
        let human = gun_lies_off_the_lead(true);
        let bot = gun_lies_off_the_lead(false);
        // A craft 12 m square hands its sphere 4.2 m, doubled as a diameter
        // and again as a flyer, half of that for this weapon, four times at
        // 290 m: at least 0.4 of evasion puts the barrel metres off the point
        // ahead of the craft.
        assert!(human > 0.01, "the gun leads a human's craft exactly ({human} rad)");
        assert!((bot / human - aim::BOT_TARGET_SHARE).abs() < 0.05, "bot {bot} rad against human {human} rad");
    }

    #[test]
    fn remote_turret_ring_and_team_zero_read_canonical_f3_props() {
        let (mut w, coll_world) = make_synthetic_f3_world();
        let o0 = add_synthetic_building(&mut w, 0, 1.0, 200.0, [0.0; 3], [None; 3], false);
        let o1 = add_synthetic_building(&mut w, 1, 1.0, 200.0, [20.0, 0.0, 0.0], [None; 3], false);
        let o2 = add_synthetic_building(&mut w, 2, 1.0, 200.0, [-20.0, 0.0, 0.0], [None; 3], false);
        let o3 = add_synthetic_building(&mut w, 3, 1.0, 500.0, [0.0, 0.0, -10.0], [None; 3], false);
        let o4 = add_synthetic_building(&mut w, 4, 1.0, 500.0, [4.0, 0.0, -10.0], [None; 3], false);

        let make_tur = |idx: usize, name: &str, _owner: F4Handle, pt: SpaceTurretPilotType, pos: [f64; 3]| {
            let mut m = Matrix4::default().elements;
            m[12] = pos[0];
            m[13] = pos[1];
            m[14] = pos[2];
            SpaceBuildingAttachment {
                building_index: idx,
                instance: idx,
                name: name.into(),
                class: "synth_tur".into(),
                base: "armedbuilding".into(),
                bodies: [None; 3],
                animated_index: None,
                matrix: m,
                position: pos,
                center: pos,
                local_center_offset: [0.0; 3],
                radius: 2.0,
                sphere: None,

                visible: true,
                lock_on_enabled: false,
                ai_damage_threshold: 0.0,
                damage_category: SpaceDamageCategory::Building,
                death_explosion: None,
                last_life: None,
                last_alive: true,
                turret: Some(SpaceTurretState {
                    pilot_type: pt,
                    weapon: SpaceWeaponSpec {
                        shot_delay: 0.2,
                        velocity: 600.0,
                        life_span: 1.0,
                        max_damage: 100.0,
                        ..Default::default()
                    },
                    filter: TurretTargetFilter {
                        target_person: true,
                        target_vehicle: true,
                        target_building: false,
                        min_range: 5.0,
                        max_range: 500.0,
                    },
                    yaw: 0.0,
                    pitch: 0.0,
                    prev_yaw: 0.0,
                    prev_pitch: 0.0,
                    yaw_min: -std::f64::consts::PI,
                    yaw_max: std::f64::consts::PI,
                    pitch_min: -0.5,
                    pitch_max: 0.8,
                    turn_rate: 4.0,
                    pitch_rate: 4.0,
                    clock: Default::default(),
                    barrage_remaining: 0,
                    barrage_timer: 0.0,
                    trigger_was_held: false,
                    warm_up: 0.0,
                    heat: 0.0,
                    overheated: false,
                    shots_fired: 0,
                    muzzle_offsets: Vec::new(),
                    muzzle_pivot: [0.0; 3],
                    remote_operator: None,
                    pending_remote_aim: None,
                    pending_remote_fire: false,
                    pending_remote_spread_scale: None,
                    kick: Default::default(),
                }),
                terminal: None,
            }
        };
        let make_chair = |idx: usize, name: &str, _owner: F4Handle, rem: usize, nxt: usize| SpaceBuildingAttachment {
            building_index: idx,
            instance: idx,
            name: name.into(),
            class: "synth_chair".into(),
            base: "remoteterminal".into(),
            bodies: [None; 3],
            animated_index: None,
            matrix: Matrix4::default().elements,
            position: [0.0; 3],
            center: [0.0; 3],
            local_center_offset: [0.0; 3],
            radius: 1.5,
            sphere: None,

            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: None,
            terminal: Some(SpaceTerminalState {
                remote_object_name: String::new(),
                next_terminal_name: String::new(),
                prev_terminal_name: String::new(),
                remote_turret: Some(rem),
                next_terminal: Some(nxt),
                prev_terminal: Some(nxt),
                occupant: None,
                seat: None,
                feet: None,
                ..Default::default()
            }),
        };

        let bf = SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null),
            SpaceWorldAnims::default(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![
                make_tur(0, "auto_t", o0, SpaceTurretPilotType::SelfPiloted, [0.0; 3]),
                make_tur(1, "rem_a", o1, SpaceTurretPilotType::Remote, [20.0, 0.0, 0.0]),
                make_tur(2, "rem_b", o2, SpaceTurretPilotType::Remote, [-20.0, 0.0, 0.0]),
                make_chair(3, "chair_a", o3, 1, 4),
                make_chair(4, "chair_b", o4, 2, 3),
            ],
            Vec::new(),
            coll_world,
            w.collision.state.bodies.len(),
        );
        w.space = Some(Box::new(bf));

        // Add one canonical enemy soldier in range so auto-turret engages.
        let enemy = w.sim.store.unit.insert(Unit {
            alive: true,
            team: 2.0,
            soldier: UnitBody::Soldier(crate::units::class::soldier_body(
                &bfe_content::Value::Null,
                100.0,
                0.0,
                0.0,
            )),
            ..Default::default()
        });
        if let UnitBody::Soldier(ref mut s) = w.sim.store.unit.get_mut(enemy).unwrap().soldier {
            s.position = [0.0, 0.0, 80.0];
        }

        for _ in 0..30 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        let shots = w.space().unwrap().buildings[0].turret.as_ref().unwrap().shots_fired;
        assert!(shots > 0);

        // Team = 0 via canonical ObjectProperty silences auto-turret immediately.
        w.space_set_building_property(0, ObjectProperty::Team(0.0)).unwrap();
        for _ in 0..30 {
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        assert_eq!(w.space().unwrap().buildings[0].turret.as_ref().unwrap().shots_fired, shots);

        // Remote turret chair ring cycling.
        let marine = w.sim.store.unit.insert(crate::gen::Unit {
            generation: 4., alive: true, human: true, team: 1.,
            soldier: UnitBody::Soldier(crate::units::class::soldier_body(&Value::Null, 100.,0.,0.)),
            ..Default::default()
        });
        // A player finds a chair by the same rule: a neutral chair of a neutral gun takes
        // either side, and one with a team, or whose gun has one, takes its own.
        let finds = |w: &World| [1, 2].map(|side| local::terminal::nearby(w, side, [0.0; 3]).is_some());
        for (gun, chair, admits) in [(0.0, 0.0, [true, true]), (2.0, 0.0, [false, true]), (0.0, 2.0, [false, true]), (1.0, 0.0, [true, false]), (1.0, 1.0, [true, false])] {
            for (index, team) in [(1, gun), (2, gun), (3, chair), (4, chair)] {
                w.space_set_building_property(index, ObjectProperty::Team(team)).unwrap();
            }
            assert_eq!(finds(&w), admits, "guns of team {gun}, chairs of team {chair}");
        }
        let key = w.space_unit_key(marine).unwrap();
        let seat = w.space_board_terminal(&key, 3).unwrap();
        assert_eq!(seat.turret, 1);
        let second = w.sim.store.unit.insert(crate::gen::Unit {
            generation: 5., alive: true, human: true, team: 1.,
            soldier: UnitBody::Soldier(crate::units::class::soldier_body(&Value::Null, 100.,0.,0.)),
            ..Default::default()
        });
        let other = w.space_board_terminal(&w.space_unit_key(second).unwrap(), 4).unwrap();
        assert_eq!(other.turret, 2);
        assert!(w.space_cycle_terminal(seat, true).is_none());
        assert!(w.space_cycle_terminal(other, false).is_none());
        assert!(w.space_control_terminal(other, [0.,0.,1.], true));
        assert!(w.space_control_terminal(seat, [0.,0.,1.], true));
        for _ in 0..10 { assert!(w.space_step_tick(SPACE_FIXED_DT)); }
        assert!(w.space().unwrap().buildings[1].turret.as_ref().unwrap().shots_fired > 0);
        assert!(w.space().unwrap().buildings[2].turret.as_ref().unwrap().shots_fired > 0);
        assert!(w.space_leave_terminal(other));
        let next = w.space_cycle_terminal(seat, true).unwrap();
        assert_eq!((next.chair,next.turret),(4,2));
        assert!(!w.space_control_terminal(seat, [0.,0.,1.], true));
        assert!(w.space_control_terminal(next, [0.,0.,1.], true));
        for _ in 0..10 { assert!(w.space_step_tick(SPACE_FIXED_DT)); }
        assert!(w.space().unwrap().buildings[2].turret.as_ref().unwrap().shots_fired > 0);
        assert!(w.space_leave_terminal(next));
        assert!(!w.space_control_terminal(next, [0.,0.,1.], true));

        // His lock key takes the enemy his gun points at, and leaving the chair lets it go.
        w.space_set_building_property(0, ObjectProperty::Team(2.0)).unwrap();
        w.space_mut().unwrap().buildings[0].lock_on_enabled = true;
        let seat = w.space_board_terminal(&key, 3).unwrap();
        let held = |w: &World| w.space().unwrap().chair_target(3).map(|t| (t.kind, t.target_index));
        let run = |w: &mut World, dir: [f64; 3], key: bool| {
            for _ in 0..60 {
                assert!(w.space_control_terminal(seat, dir, false));
                w.space_hold_terminal_lock(seat, key);
                assert!(w.space_step_tick(SPACE_FIXED_DT));
                if key { break; }
            }
        };
        run(&mut w, [1.0, 0.0, 0.0], false);
        run(&mut w, [1.0, 0.0, 0.0], true);
        assert_eq!(held(&w), Some((SpaceLockTargetKind::None, 0)), "nothing near the sight");
        run(&mut w, [-1.0, 0.0, 0.0], false);
        run(&mut w, [-1.0, 0.0, 0.0], true);
        assert_eq!(held(&w), Some((SpaceLockTargetKind::Object, 0)));
        run(&mut w, [1.0, 0.0, 0.0], false);
        assert_eq!(held(&w), Some((SpaceLockTargetKind::Object, 0)), "kept wherever the gun turns");
        // The key still down as he gets up, and the next in the chair on the same tick.
        w.space_hold_terminal_lock(seat, true);
        assert!(w.space_leave_terminal(seat));
        assert_eq!(held(&w), Some((SpaceLockTargetKind::None, 0)));
        let next = w.space_board_terminal(&w.space_unit_key(second).unwrap(), 3).unwrap();
        for _ in 0..30 {
            assert!(w.space_control_terminal(next, [-1.0, 0.0, 0.0], false));
            assert!(w.space_step_tick(SPACE_FIXED_DT));
        }
        assert_eq!(held(&w), Some((SpaceLockTargetKind::None, 0)), "he pressed nothing");
        // Death gives the chair up the same way.
        w.space_hold_terminal_lock(next, true);
        w.sim.store.unit.get_mut(second).unwrap().alive = false;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let chair = w.space().unwrap().buildings.iter().find(|b| b.building_index == 3).unwrap().terminal.as_ref().unwrap();
        assert!(chair.occupant.is_none() && !chair.lock_held);
    }

    #[test]
    fn parse_vehicle_pads_maps_every_fighter_slot_to_its_own_pad() {
        let mut p0 = SpaceFlightProfile::default();
        p0.class_name = "alpha_fighter".into();
        let mut p1 = SpaceFlightProfile::default();
        p1.class_name = "beta_bomber".into();
        let profiles = vec![p0, p1];

        let make_pad = |index: usize, name: &str, cls: &str, count: &str, pos: [f64; 3]| {
            bfe_content::map::PlacedObject {
                index,
                layer: None,
                name: name.into(),
                class: "vehiclespawn".into(),
                base: "vehiclespawn".into(),
                model: None,
                door_animation: None,
                destroyed_model: None,
                unbuilt_model: None,
                matrix: Matrix4::default().elements,
                position: pos,
                team: 1,
                radius: None,
                collision: None,
                destroyed_collision: None,
                unbuilt_collision: None,
                visible: false,
                properties: vec![
                    ("ClassRepATK".into(), cls.into()),
                    ("SpawnCount".into(), count.into()),
                    ("SpawnTime".into(), "12.5".into()),
                ],
                settings: Value::Null,
                raw: Value::Null,
            }
        };
        let placed = vec![
            make_pad(0, "pad_left", "alpha_fighter", "2", [-10.0, 2.0, 5.0]),
            make_pad(1, "pad_right", "alpha_fighter", "3", [10.0, 2.0, 5.0]),
            make_pad(2, "pad_bomber", "beta_bomber", "1", [0.0, 2.0, 20.0]),
            make_pad(3, "pad_left_empty", "alpha_fighter", "0", [0.0, 2.0, 30.0]),
        ];

        let mut collision = CollisionOwner::new();
        let (pads, fighter_pad_indices) = parse_vehicle_pads(&placed, &Value::Null, &profiles, &mut collision, 0);
        assert_eq!(pads.len(), 3);
        assert_eq!(fighter_pad_indices, vec![0, 0, 1, 1, 1, 2]);
        assert_eq!(pads[0].position, [-10.0, 2.0, 5.0]);
        assert_eq!(pads[1].position, [10.0, 2.0, 5.0]);
        assert_eq!(pads[2].profile_index, 1);
        assert!((pads[0].spawn_time - 12.5).abs() < 1e-9);

        // A platform shared between eras. Both profiles are present, so
        // availability alone cannot identify the class of the owning army.
        let world = bfe_content::json::parse(r#"{
            "commandPosts":[{"name":"east","team":2}],
            "mission":{"teams":{"1":{"name":"imp"},"2":{"name":"all"}}}
        }"#).unwrap();
        let mut mixed = make_pad(0, "east_pad", "alpha_fighter", "2", [0.; 3]);
        mixed.properties.extend([
            ("ControlZone".into(), "EAST".into()),
            ("ClassAllATK".into(), "alpha_fighter".into()),
            (bfe_content::odf::fnv("ClassAllDEF"), "BETA_BOMBER".into()),
            ("ClassImpATK".into(), "missing".into()),
            ("ClassImpDEF".into(), "beta_bomber".into()),
        ]);
        let mut changed = mixed.clone();
        changed.properties.push(("Team".into(), "1".into()));
        let mut neutral = changed.clone();
        neutral.properties.push(("ClassImpDEF".into(), " ".into()));
        let mut unavailable = neutral.clone();
        neutral.properties.push(("ClassNeutral".into(), "alpha_fighter".into()));
        unavailable.properties.push(("ClassNeutral".into(), "ground_only".into()));
        let (pads, slots) = parse_vehicle_pads(&[mixed, changed, neutral, unavailable], &world, &profiles, &mut collision, 0);
        assert_eq!(slots, [0, 0, 1, 1, 2, 2]);
        assert_eq!(pads.iter().map(|p| (p.team, p.profile_index)).collect::<Vec<_>>(), [(2, 1), (1, 1), (1, 0)]);

        // An invented hangar spawn of team 0 serves the team of the post its
        // ControlZone names; a zone naming no post leaves its Team; the last
        // of the two in property order decides.
        let world = bfe_content::json::parse(r#"{"commandPosts":[{"name":"Bay_East","team":2},{"name":"bay_west","team":1}]}"#).unwrap();
        let pad = |props: &[(&str, &str)]| {
            let mut obj = make_pad(3, "pad_zone", "alpha_fighter", "1", [0.0; 3]);
            obj.team = 0;
            obj.properties = props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            bfe_content::vehicle_swbf2::pad_team(&obj, &world)
        };
        assert_eq!(pad(&[("Team", "0"), ("ControlZone", "bay_east")]), 2);
        assert_eq!(pad(&[("Team", "0"), ("447c6db0", "BAY_WEST")]), 1);
        assert_eq!(pad(&[("Team", "0"), ("ControlZone", "bay_north")]), 0);
        assert_eq!(pad(&[("ControlZone", "bay_east"), ("Team", "1")]), 1);
        assert_eq!(pad(&[]), 0);
    }

    #[test]
    fn infantry_killing_a_space_turret_emits_building_destroyed_and_death_explosion() {
        let (mut w, coll_world) = make_synthetic_f3_world();
        f3::reserve_native_slots_in(&mut w, 8);
        let owner = add_synthetic_building(&mut w, 0, 1.0, 50.0, [0.0, 4.0, 0.0], [None; 3], false);
        let bystander = add_synthetic_soldier(&mut w, 2.0, [0.0, 2.0, 0.0]);
        let start_hp = w.sim.store.unit.get(bystander).unwrap().combat.health;
        let att = SpaceBuildingAttachment {
            building_index: 0,
            instance: 0,
            name: "roof_gun".into(),
            class: "inv_roof_gun".into(),
            base: "armedbuilding".into(),
            bodies: [None; 3],
            animated_index: None,
            matrix: { let mut m = Matrix4::default().elements; m[13] = 4.0; m },
            position: [0.0, 4.0, 0.0],
            center: [0.0, 4.0, 0.0],
            local_center_offset: [0.0; 3],
            radius: 1.5,
            sphere: None,
            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: Some(combat::SpaceExplosionSpec {
                damage: 25.0,
                inner_radius: 4.0,
                outer_radius: 8.0,
                scales: [1.0; 5],
                shield_scale: 1.0,
            }),
            last_life: None,
            last_alive: true,
            turret: None,
            terminal: None,
        };
        let bf = SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null),
            SpaceWorldAnims::default(),
            Vec::new(), Vec::new(), Vec::new(), vec![att], Vec::new(),
            coll_world, w.collision.state.bodies.len(),
        );
        w.space = Some(Box::new(bf));
        prepare_synthetic_tail(&mut w);
        assert!(w.enable_space_wire_observations());
        // Tick 1: turret is alive; no destruction event yet.
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!w.space().unwrap().events().iter().any(|e| matches!(e, SpaceEvent::BuildingDestroyed { .. })));
        // An infantry blaster kills the turret directly through canonical f3_props.
        f3::with_services_in(&mut w, |w, services| {
            if let Some(services) = services {
                f3_props::space_hit_in(w, 0, 90.0, 0.0, 0.0, Attacker::Null, services);
            }
        });
        assert!(!w.space_building_snapshot(0).unwrap().alive);
        // Tick 2: space layer detects the infantry kill, emits BuildingDestroyed,
        // records online wire death, and detonates its death_explosion.
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let space = w.space().unwrap();
        assert!(space.events().iter().any(|e| matches!(*e, SpaceEvent::BuildingDestroyed { building: 0, life, team: 1, .. } if life == owner.life)));
        assert_eq!(space.ordnance.observations.as_ref().unwrap().wire_deaths().len(), 1);
        assert!(w.sim.store.unit.get(bystander).unwrap().combat.health < start_hp);
        // Tick 3: dead turret must not re-emit BuildingDestroyed.
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!w.space().unwrap().events().iter().any(|e| matches!(e, SpaceEvent::BuildingDestroyed { .. })));
    }

    #[test]
    fn self_piloted_turret_aims_at_soldier_center_with_aim_miss_sphere() {
        let (mut w, coll_world) = make_synthetic_f3_world();
        add_synthetic_building(&mut w, 0, 1.0, 900.0, [0.0, 6.0, 0.0], [None; 3], false);
        let gun = SpaceBuildingAttachment {
            building_index: 0, instance: 0, name: "roof".into(), class: "inv_roof".into(), base: "armedbuilding".into(),
            bodies: [None; 3], animated_index: None,
            matrix: { let mut m = Matrix4::default().elements; m[13] = 6.0; m },
            position: [0.0, 6.0, 0.0], center: [0.0, 6.0, 0.0], local_center_offset: [0.0; 3],
            radius: 1.5, sphere: None, visible: true, lock_on_enabled: false, ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building, death_explosion: None, last_life: None, last_alive: true, terminal: None,
            turret: Some(SpaceTurretState {
                pilot_type: SpaceTurretPilotType::SelfPiloted,
                weapon: SpaceWeaponSpec {
                    shot_delay: 0.5, velocity: 400.0, life_span: 1.0, max_damage: 10.0,
                    ai_bubble: aim::MissBubble { size: 0.5, divider: 20.0, clamp: 3.0 },
                    ..Default::default()
                },
                filter: TurretTargetFilter { target_person: true, target_vehicle: false, target_building: false, min_range: 1.0, max_range: 100.0 },
                yaw: 0.0, pitch: 0.0, prev_yaw: 0.0, prev_pitch: 0.0,
                yaw_min: -std::f64::consts::PI, yaw_max: std::f64::consts::PI, pitch_min: -1.0, pitch_max: 0.5,
                turn_rate: 60.0, pitch_rate: 60.0,
                clock: Default::default(), barrage_remaining: 0, barrage_timer: 0.0, trigger_was_held: false,
                warm_up: 0.0, heat: 0.0, overheated: false, shots_fired: 0, muzzle_offsets: Vec::new(), muzzle_pivot: [0.0; 3],
                remote_operator: None, pending_remote_aim: None, pending_remote_fire: false,
                pending_remote_spread_scale: None, kick: Default::default(),
            }),
        };
        let bf = SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            Vec::new(), Vec::new(), Vec::new(), vec![gun], Vec::new(), coll_world, w.collision.state.bodies.len(),
        );
        w.space = Some(Box::new(bf));
        prepare_synthetic_tail(&mut w);
        let dummy = add_synthetic_soldier(&mut w, 2.0, [0.0, 0.0, 12.0]);
        // Step directly with a soldier whose feet are at y=0 and center is at y=1.5.
        let run = |w: &mut World, miss_radius: f64| -> [f64; 3] {
            let mut sp = w.space.take().unwrap();
            sp.soldier_cache.clear();
            sp.soldier_cache.push(SpaceSoldierTarget {
                unit: dummy, life: 1.0, center: [0.0, 1.5, 12.0], radius: 0.7,
                team: 2, is_human: true, aim_miss_radius: miss_radius,
                position: [0.0, 0.0, 12.0], velocity: [0.0; 3],
            });
            for _ in 0..20 { sp.step_in_world(w, SPACE_FIXED_DT); }
            let dir = objects::barrel_direction(sp.buildings[0].turret.as_ref().unwrap(), &sp.buildings[0].matrix);
            w.space = Some(sp);
            dir
        };
        // With 0 miss radius, barrel aims directly at torso center (0, 1.5, 12) -> dy = -4.5, dz = 12.
        let exact = run(&mut w, 0.0);
        let want_len = v8math::hypot3(0.0, -4.5, 12.0);
        assert!((exact[1] - (-4.5 / want_len)).abs() < 1e-4, "expected torso pitch, got {exact:?}");
        // With a non-zero soldier miss sphere, aim deviates off the exact center.
        let offset = run(&mut w, 4.0);
        let dot = (exact[0] * offset[0] + exact[1] * offset[1] + exact[2] * offset[2]).clamp(-1.0, 1.0);
        assert!(v8math::acos(dot) > 0.01, "expected AimMiss deviation, exact={exact:?} offset={offset:?}");
    }

    #[test]
    fn a_turret_beam_reanchors_across_its_lifespan_and_retires_when_the_turret_dies() {
        // Two enemy craft: craft 0 straight ahead (+Z), craft 1 to the right (+X).
        // A re-anchoring turret beam starts aimed at +Z (600 damage over 0.5 s = 20/tick),
        // sweeps to +X after 5 ticks, and retires immediately when the turret dies after 10 ticks.
        let mut turret_life = 0.0f64;
        let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 40.0]), (2, [40.0, 0.0, 0.0])], false, |w| {
            turret_life = add_synthetic_building(w, 0, 1.0, 500.0, [0.0, 0.0, 0.0], [None; 3], false).life;
            let matrix = Matrix4::default().elements;
            vec![SpaceBuildingAttachment {
                building_index: 0, instance: 0, name: "beam_turret".into(), class: "test_beam_turret".into(),
                base: "armedbuilding".into(), bodies: [None; 3], animated_index: None,
                matrix, position: [0.0; 3], center: [0.0; 3], local_center_offset: [0.0; 3],
                radius: 2.0, sphere: None, visible: true, lock_on_enabled: false, ai_damage_threshold: 0.0,
                damage_category: SpaceDamageCategory::Building, death_explosion: None, last_life: None, last_alive: true,
                terminal: None,
                turret: Some(SpaceTurretState {
                    pilot_type: SpaceTurretPilotType::Player,
                    weapon: SpaceWeaponSpec {
                        ordnance_kind: SpaceOrdnanceKind::Beam, velocity: 200.0, life_span: 0.5, max_damage: 600.0,
                        ..Default::default()
                    },
                    filter: TurretTargetFilter::default(),
                    yaw: 0.0, pitch: 0.0, prev_yaw: 0.0, prev_pitch: 0.0,
                    yaw_min: -std::f64::consts::PI, yaw_max: std::f64::consts::PI, pitch_min: -1.0, pitch_max: 1.0,
                    turn_rate: 10.0, pitch_rate: 10.0,
                    clock: Default::default(), barrage_remaining: 0, barrage_timer: 0.0, trigger_was_held: false,
                    warm_up: 0.0, heat: 0.0, overheated: false, shots_fired: 0,
                    muzzle_offsets: vec![[0.0, 0.0, 2.5]], muzzle_pivot: [0.0; 3],
                    remote_operator: None, pending_remote_aim: None, pending_remote_fire: false,
                    pending_remote_spread_scale: None, kick: Default::default(),
                }),
            }]
        });
        let hp0 = w.space().unwrap().fighters[0].health;
        let hp1 = w.space().unwrap().fighters[1].health;
        w.space_mut().unwrap().ordnance.spawn(SpaceProjectile {
            active: true, kind: SpaceOrdnanceKind::Beam, owner_team: 1,
            emitter: Some(combat::EmittingBody::Building { index: 0, life: turret_life }),
            position: [0.0, 0.0, 2.5], velocity: [0.0, 0.0, 200.0],
            life_span: 0.5, base_damage: 600.0, beam_barrel: 0, beam_reanchor: true,
            ..Default::default()
        });
        // 5 ticks aimed at +Z: craft 0 loses 100 HP, craft 1 untouched.
        for _ in 0..5 { assert!(w.space_step_tick(SPACE_FIXED_DT)); }
        assert!((hp0 - w.space().unwrap().fighters[0].health - 100.0).abs() < 1e-6);
        assert_eq!(hp1 - w.space().unwrap().fighters[1].health, 0.0);
        // Slew turret to +X for 5 ticks: beam re-anchors and deals 100 HP to craft 1.
        w.space_mut().unwrap().buildings[0].turret.as_mut().unwrap().yaw = std::f64::consts::FRAC_PI_2;
        for _ in 0..5 { assert!(w.space_step_tick(SPACE_FIXED_DT)); }
        assert!((hp0 - w.space().unwrap().fighters[0].health - 100.0).abs() < 1e-6);
        assert!((hp1 - w.space().unwrap().fighters[1].health - 100.0).abs() < 1e-6);
        // Kill the turret: beam retires immediately on the next tick with zero further damage.
        w.space_damage_building(0, &SpaceDamagePacket {
            raw_damage: 1000.0,
            scales: [1.0; 5],
            shield_scale: 1.0,
            attacker_unit: None,
            attacker_team: 2,
            attacker_is_ai: false,
        });
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert_eq!(w.space().unwrap().ordnance.active_count(), 0);
        assert!((hp1 - w.space().unwrap().fighters[1].health - 100.0).abs() < 1e-6);
    }

    #[test]
    fn live_beam_strike_keeps_state_digest_identical_with_or_without_observations() {
        let run = |with_obs: bool| {
            let mut w = round_scene(SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 40.0])], false, |_| Vec::new());
            if with_obs {
                assert!(w.enable_space_wire_observations());
            } else {
                w.space_mut().unwrap().ordnance.observations = None;
            }
            w.space_mut().unwrap().ordnance.spawn(SpaceProjectile {
                active: true,
                kind: SpaceOrdnanceKind::Beam,
                owner_team: 1,
                position: [0.0, 0.0, 0.0],
                velocity: [0.0, 0.0, 200.0],
                life_span: 0.5,
                base_damage: 300.0,
                ..Default::default()
            });
            for _ in 0..3 {
                assert!(w.space_step_tick(SPACE_FIXED_DT));
            }
            let beam_struck = w.space().unwrap().ordnance.slots[0].beam_struck_once;
            assert!(beam_struck);
            w.space().unwrap().state_digest(Some(&w))
        };
        assert_eq!(run(true), run(false));
    }

    // A non-terrain 2005 map without a vehicle pack still
    // produces SpaceClientData (matching SpaceBattlefield::should_attach),
    // with empty profiles/pads and live world animations.
    #[test]
    fn space_client_data_attaches_on_non_terrain_map_without_vehicle_pack() {
        use bfe_content::{
            battle::{Battle, FetchLog, RosterReport, Swbf2Battle},
            files::MemFiles,
            map::MapAdmission,
            mission::{Policy, Query},
            Value,
        };
        use std::rc::Rc;

        let mut files = MemFiles::default();
        files.insert(
            "maps/void1/map.json",
            br#"{"family":"swbf2","bounds":{"min":[-50,-50,-50],"max":[50,50,50]},"meshes":[],"lights":[],"regions":[],"deathRegions":[],"paths":[],"spawns":{},"commandPosts":[],"placedObjects":[{"name":"p","class":"prop","position":[0,0,0]}],"worldAnimations":{"clips":{"slide":{"duration":1.0,"positions":[{"time":0,"value":[0,0,0],"type":1},{"time":1,"value":[5,0,0],"type":1}]}},"groups":{"g":{"defaultOn":true,"bindings":[{"clip":"slide","object":"p"}]}}},"missions":{"void1_con":{"layers":[],"sides":{}}},"layers":{}}"#.to_vec(),
        );
        let admission = MapAdmission::load(&files, bfe_family::GameFamily::Swbf2, "void1", Some("void1_con"), &[]).unwrap();
        assert!(!admission.has_terrain && admission.vehicle_pack.is_none());
        let empty = || bfe_content::json::parse("{}").unwrap();
        let props: Value = bfe_content::json::parse(
            r#"{"instances":[{"name":"p","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}"#,
        )
        .unwrap();
        let battle = Battle {
            family: bfe_family::GameFamily::Swbf2,
            map: "void1".into(),
            query_text: String::new(),
            query: Query::parse(""),
            map_data: empty(),
            anim_meta: empty(),
            common: empty(),
            effects: empty(),
            world: empty(),
            policy: Policy { screen: false, side: "imp".into(), class_name: "trooper".into(), team: 1.0, post: None },
            side: "imp".into(),
            unit: "trooper".into(),
            soldier_def: empty(),
            anim_buf: Rc::from([]),
            coll_buf: Rc::from([]),
            coll_index_buf: Rc::from([]),
            coll_poly_buf: Rc::from([]),
            ground_buf: Rc::from([]),
            ground_index_buf: Rc::from([]),
            side_fx: None,
            props: Some(props),
            props_buf: None,
            props_index_buf: None,
            props_coll_buf: None,
            props_coll_index_buf: None,
            props_coll_poly_buf: None,
            props_anim_buf: None,
            vehicle_dir: String::new(),
            vehicle_def: None,
            vehicle_bufs: None,
            sides: Vec::new(),
            bodies: Vec::new(),
            walkers: Vec::new(),
            nav: None,
            ai_mission: None,
            class_data: Vec::new(),
            nav_bin: None,
            fetched: FetchLog::default(),
            swbf2: Some(Rc::new(Swbf2Battle {
                map_admission: Rc::new(admission),
                common_anim_banks: empty(),
                common_anim_bin: Rc::from([]),
                side_anim_banks: Vec::new(),
                craft_model_floors: Vec::new(),
                parked_hulls: Vec::new(),
                unit_anim_banks: Vec::new(),
                unit_clip_names: Vec::new(),
                roster: RosterReport::default(),
            })),
        };
        let mut coll = CollisionOwner::new();
        let data = SpaceClientData::from_battle(&battle, &mut coll, 0)
            .expect("non-terrain 2005 map without vehicle_pack must build SpaceClientData");
        assert!(data.profiles.is_empty() && data.pads.is_empty());
        assert_eq!(data.world_anims.objects.len(), 1);
    }

    #[test]
    fn space_fighter_and_remote_turret_fire_end_human_spawn_protection_and_ignore_bots() {
        let profile = SpaceFlightProfile {
            weapons: vec![SpaceWeaponSpec {
                name: "laser".into(),
                channel: 0,
                seat: 0,
                shot_delay: 0.1,
                velocity: 400.0,
                life_span: 1.0,
                max_damage: 25.0,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut w = round_scene(profile, &[(1, [0.0, 20.0, 0.0])], false, |w| {
            add_synthetic_building(w, 0, 1.0, 500.0, [0.0, 0.0, 50.0], [None; 3], false);
            let mut matrix = Matrix4::default().elements;
            matrix[14] = 50.0;
            vec![SpaceBuildingAttachment {
                building_index: 0, instance: 0, name: "rem_t".into(), class: "rem_t".into(),
                base: "armedbuilding".into(), bodies: [None; 3], animated_index: None,
                matrix, position: [0.0, 0.0, 50.0], center: [0.0, 0.0, 50.0], local_center_offset: [0.0; 3],
                radius: 2.0, sphere: None, visible: true, lock_on_enabled: false, ai_damage_threshold: 0.0,
                damage_category: SpaceDamageCategory::Building, death_explosion: None, last_life: None, last_alive: true,
                terminal: None,
                turret: Some(SpaceTurretState {
                    pilot_type: SpaceTurretPilotType::Remote,
                    weapon: SpaceWeaponSpec {
                        shot_delay: 0.1, velocity: 400.0, life_span: 1.0, max_damage: 25.0,
                        ..Default::default()
                    },
                    filter: TurretTargetFilter::default(),
                    yaw: 0.0, pitch: 0.0, prev_yaw: 0.0, prev_pitch: 0.0,
                    yaw_min: -std::f64::consts::PI, yaw_max: std::f64::consts::PI, pitch_min: -1.0, pitch_max: 1.0,
                    turn_rate: 10.0, pitch_rate: 10.0,
                    clock: Default::default(), barrage_remaining: 0, barrage_timer: 0.0, trigger_was_held: false,
                    warm_up: 0.0, heat: 0.0, overheated: false, shots_fired: 0,
                    muzzle_offsets: vec![[0.0, 0.0, 2.0]], muzzle_pivot: [0.0; 3],
                    remote_operator: None, pending_remote_aim: Some([0.0, 0.0, 1.0]), pending_remote_fire: false,
                    pending_remote_spread_scale: None, kick: Default::default(),
                }),
            }]
        });
        let human = add_synthetic_soldier(&mut w, 1.0, [0.0, 900.0, 0.0]);
        let bot = add_synthetic_soldier(&mut w, 1.0, [10.0, 900.0, 0.0]);
        w.sim.store.unit.get_mut(human).unwrap().human = true;
        w.sim.store.unit.get_mut(bot).unwrap().human = false;
        let human_owner = w.space_launch_owner(&w.space_unit_key(human).unwrap()).unwrap();
        let bot_owner = w.space_launch_owner(&w.space_unit_key(bot).unwrap()).unwrap();

        let protected = |w: &World, u: Ref<Unit>| {
            crate::units::f3::spawn_protected_in(&w.units, u.slot, w.sim.store.unit.get(u).unwrap())
        };
        let arm = |w: &mut World, u: Ref<Unit>| {
            crate::units::f3::set_tick_in(&mut w.units, 10);
            crate::units::f3::set_spawn_protection_in(&mut w.units, 10);
            crate::units::f3::note_spawn_in(&mut w.units, u.slot);
            assert!(protected(w, u));
        };

        // 1. Space fighter: flying/boosting without firing keeps protection; firing ends it on that tick.
        arm(&mut w, human);
        {
            let sp = w.space_mut().unwrap();
            sp.fighters[0].pilot = Some(SpacePilotId { owner: human_owner, team: 1, is_human: true, repair_capable: false });
            sp.fighters[0].pending_input.throttle = 1.0;
            sp.fighters[0].pending_input.boost = true;
            sp.fighters[0].pending_input.fire_primary = false;
        }
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(protected(&w, human), "flying and boosting without firing keeps protection");

        let bay = bounds::OrientedRegion::from_matrix("bay".into(), 1, Matrix4::default().elements, [80.0; 3], None);
        w.space_mut().unwrap().bounds.add_landing_region(bay.clone());
        w.space_mut().unwrap().fighters[0].pending_input.fire_primary = true;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(protected(&w, human), "an inhibited trigger keeps protection");
        assert_eq!(w.space().unwrap().ordnance.active_count(), 0);
        assert!(w.space_remove_landing_region("bay"));
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!protected(&w, human), "firing from a Space fighter ends protection on that tick");

        // 2. Space remote turret: aiming without firing keeps protection; firing ends it on that tick.
        arm(&mut w, human);
        {
            let sp = w.space_mut().unwrap();
            sp.fighters[0].pilot = None;
            sp.fighters[0].pending_input.fire_primary = false;
            let tur = sp.buildings[0].turret.as_mut().unwrap();
            tur.remote_operator = Some(SpacePilotId { owner: human_owner, team: 1, is_human: true, repair_capable: false });
            tur.pending_remote_fire = false;
        }
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(protected(&w, human), "aiming a Space remote turret without firing keeps protection");

        // An independent capital-ship turret in the same region can still fire.
        w.space_mut().unwrap().bounds.add_landing_region(bay);
        w.space_mut().unwrap().buildings[0].turret.as_mut().unwrap().pending_remote_fire = true;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!protected(&w, human), "firing a Space remote turret ends protection on that tick");
        assert!(w.space_remove_landing_region("bay"));

        // 3. Bots firing a fighter and a remote turret leave a protected human untouched.
        arm(&mut w, human);
        crate::units::f3::note_spawn_in(&mut w.units, bot.slot);
        assert!(!protected(&w, bot));
        {
            let sp = w.space_mut().unwrap();
            sp.fighters[0].pilot = Some(SpacePilotId { owner: bot_owner, team: 1, is_human: false, repair_capable: false });
            sp.fighters[0].pending_input.fire_primary = true;
            let tur = sp.buildings[0].turret.as_mut().unwrap();
            tur.remote_operator = Some(SpacePilotId { owner: bot_owner, team: 1, is_human: false, repair_capable: false });
            tur.pending_remote_fire = true;
        }
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(protected(&w, human), "bot Space fighter and remote turret fire leave human protected");
    }

    #[test]
    fn space_boarding_fighter_and_terminal_clears_soldier_zoom() {
        let (mut w, world_id) = make_synthetic_f3_world();
        f3::reserve_native_slots_in(&mut w, 8);
        let profile = SpaceFlightProfile {
            contact_bounds_min: [-8.0, -1.0, -2.0],
            contact_bounds_max: [8.0, 1.0, 2.0],
            ..Default::default()
        };
        let pad = SpaceVehiclePad {
            name: "apron".into(), team: 1, profile_index: 0, control_zone: String::new(),
            position: [0.0; 3], yaw: std::f64::consts::FRAC_PI_2, matrix: Matrix4::default().elements,
            spawn_count: 1, spawn_time: 6.0, expire_time_enemy: 8.0, expire_time_field: 11.0,
            decay_time: 3.0, respawn_timer: 0.0, floor_y: 0.0,
        };
        let fighter = SpaceFighter::spawned_on_pad(0, 3, 0, &pad, 0, &profile, 0.0, None, None);
        let _b0 = add_synthetic_building(&mut w, 0, 1.0, 200.0, [0.0, 0.0, 20.0], [None; 3], false);
        let _b1 = add_synthetic_building(&mut w, 1, 1.0, 500.0, [0.0, 0.0, 8.0], [None; 3], false);
        let mut tur_m = Matrix4::default().elements;
        tur_m[14] = 20.0;
        let mut chair_m = Matrix4::default().elements;
        chair_m[14] = 8.0;
        let turret_bldg = SpaceBuildingAttachment {
            building_index: 0, instance: 0, name: "tur".into(), class: "tur".into(),
            base: "armedbuilding".into(), bodies: [None; 3], animated_index: None,
            matrix: tur_m, position: [0.0, 0.0, 20.0], center: [0.0, 0.0, 20.0],
            local_center_offset: [0.0; 3], radius: 2.0, sphere: None, visible: true,
            lock_on_enabled: false, ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building, death_explosion: None,
            last_life: None, last_alive: true, terminal: None,
            turret: Some(SpaceTurretState {
                pilot_type: SpaceTurretPilotType::Remote,
                weapon: SpaceWeaponSpec::default(),
                filter: TurretTargetFilter::default(),
                yaw: 0.0, pitch: 0.0, prev_yaw: 0.0, prev_pitch: 0.0,
                yaw_min: -std::f64::consts::PI, yaw_max: std::f64::consts::PI,
                pitch_min: -1.0, pitch_max: 1.0, turn_rate: 10.0, pitch_rate: 10.0,
                clock: Default::default(), barrage_remaining: 0, barrage_timer: 0.0,
                trigger_was_held: false, warm_up: 0.0, heat: 0.0, overheated: false,
                shots_fired: 0, muzzle_offsets: vec![[0.0, 0.0, 2.0]], muzzle_pivot: [0.0; 3],
                remote_operator: None, pending_remote_aim: None, pending_remote_fire: false,
                pending_remote_spread_scale: None, kick: Default::default(),
            }),
        };
        let chair_bldg = SpaceBuildingAttachment {
            building_index: 1, instance: 1, name: "chair".into(), class: "chair".into(),
            base: "armedbuilding".into(), bodies: [None; 3], animated_index: None,
            matrix: chair_m, position: [0.0, 0.0, 8.0], center: [0.0, 0.0, 8.0],
            local_center_offset: [0.0; 3], radius: 2.0, sphere: None, visible: true,
            lock_on_enabled: false, ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building, death_explosion: None,
            last_life: None, last_alive: true, turret: None,
            terminal: Some(SpaceTerminalState {
                remote_object_name: String::new(),
                next_terminal_name: String::new(),
                prev_terminal_name: String::new(),
                remote_turret: Some(0),
                next_terminal: Some(1),
                prev_terminal: Some(1),
                occupant: None,
                seat: None,
                feet: None,
                ..Default::default()
            }),
        };
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&Value::Null), SpaceWorldAnims::default(),
            vec![profile], vec![pad], vec![fighter], vec![turret_bldg, chair_bldg], vec![], world_id, 0,
        )));
        let mut soldier = crate::units::class::soldier_body(&Value::Null, 100.0, 0.0, 0.0);
        soldier.position = [0.0, 1.0, 8.0];
        let mut unit = Unit {
            alive: true, human: true, team: 1.0, soldier: UnitBody::Soldier(soldier),
            ..Default::default()
        };
        unit.combat.health = 100.0;
        unit.combat.max_health = 100.0;
        unit.combat.zoom_step = 1.0;
        let key = f3::with_owner_rows(&mut w, |store, owner| owner.build(store, unit));
        let uref = key.reference();
        prepare_synthetic_tail(&mut w);

        // Boarding a Space turret terminal (even without a visible seat) clears zoom.
        let term = w.space_board_terminal(&key, 1).expect("board terminal");
        assert_eq!(w.sim.store.unit.get(uref).unwrap().combat.zoom_step, 0.0, "boarding turret terminal must clear zoom");
        assert!(w.space_leave_terminal(term));

        // Boarding a Space fighter clears zoom.
        w.sim.store.unit.get_mut(uref).unwrap().combat.zoom_step = 1.0;
        let _seat = w.space_board_seat(&key, 0, 0).expect("board fighter");
        assert_eq!(w.sim.store.unit.get(uref).unwrap().combat.zoom_step, 0.0, "boarding fighter must clear zoom");
    }
}
