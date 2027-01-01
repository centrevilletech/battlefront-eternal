//! What the rounds and items ask of the rest of the battle: the trait their
//! Rust reaches it through, method for method the boundary object of
//! (OrdnanceWorld and ItemsWorld), called at the same
//! points in the same order. In a battle the module's imports implement it
//!; in a replay the capture does (rust/sim-replay's
//! `Log`), checking every argument.

use super::defs::Field;
use crate::gen::{Beam, BeamSource, Body, Bolt, Grenade, HitPart, Impact, Item, ItemOwner, OrdnanceOwner, Round, Unit, Vehicle};
use crate::store::{DefId, Nullable, Ref, RefSet, StrId, Vec3};

/// Which of the ordnance's hit records a cast fills (its `hit` or `behind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out {
    Hit,
    Behind,
}

/// A cast's answer (cast, castMoving): how far along the
/// ray, where, the surface's normal facing back, whether the terrain was
/// hit, and the body hit (null for the terrain and the world's buildings).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub distance: f64,
    pub point: Vec3,
    pub normal: Vec3,
    pub terrain: bool,
    pub body: Option<Ref<Body>>,
}

/// The body part of a unit hit that met a droideka's shield bubble rather
/// than its body: none at all (undefined), which no hit on a body carries.
pub const BUBBLE: Nullable<HitPart> = Nullable::Undefined;

/// A unit raycast's answer (raycast).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitHit {
    pub unit: Ref<Unit>,
    pub distance: f64,
    pub point: Vec3,
    pub normal: Vec3,
    pub part: Nullable<HitPart>,
}

/// A hull whose riders a round may strike through it (riderMount): its
/// bounding radius as the hull gives it (NaN for none) and its body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiderMount {
    pub vehicle: Ref<Vehicle>,
    pub bound_radius: f64,
    pub body: Nullable<Ref<Body>>,
}

/// Whom a bolt is credited to on the wire (shooter).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shooter {
    pub fire_id: f64,
    pub unit: f64,
    pub generation: f64,
}

/// A target of the items (watch): its side toward the item's team and,
/// unless that is 0, where it is, its size and its velocity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Watched {
    pub relation: f64,
    pub center: Vec3,
    pub radius: f64,
    pub velocity: Vec3,
}

/// An item's model (model): whether it has one, its size and its middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemModel {
    pub mesh: bool,
    pub radius: f64,
    pub center: Option<Vec3>,
}

/// Items.spawn's immutable facts, prepared with its class and model at load.
/// Equal numeric base handles share the same world pool.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreparedItem {
    pub base: u32,
    pub pool: f64,
    pub mine: bool,
    pub life: f64,
    pub health: f64,
    pub scale: usize,
    pub model: ItemModel,
}

/// A round of any kind, for the capture's observers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shot {
    Bolt(Ref<Bolt>),
    Beam(Ref<Beam>),
    Grenade(Ref<Grenade>),
    Round(Ref<Round>),
}

/// The two in-flight projectile types the infantry guard can redirect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardProjectile {
    Bolt(Ref<Bolt>),
    Bullet(Ref<Round>),
}

impl From<GuardProjectile> for Shot {
    fn from(projectile: GuardProjectile) -> Self {
        match projectile {
            GuardProjectile::Bolt(r) => Self::Bolt(r),
            GuardProjectile::Bullet(r) => Self::Round(r),
        }
    }
}

/// What a damage call's definition is: the round's class, a beam's
/// copy of it carrying this step's share of the Damage (Beam.damage), or
/// an ordnance class with direct damage adjusted for charge or flight time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DefArg {
    Ordnance(DefId),
    Beam(Ref<Beam>),
    Scaled(DefId, f64),
}

/// Where a unit was hit, and which vector JavaScript is handed for it (a
/// damage event keeps it as the hit's source).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Point {
    /// A vector of its own (a bolt's impact point, made when it struck).
    Fresh(Vec3),
    /// The beam's end.
    BeamEnd(Ref<Beam>, Vec3),
    /// The unit raycast's record's point (the ordnance's `unitHit`).
    UnitHit(Vec3),
    /// The ordnance's `start`.
    Start(Vec3),
}

impl Point {
    pub fn value(&self) -> Vec3 {
        match *self {
            Point::Fresh(v) | Point::BeamEnd(_, v) | Point::UnitHit(v) | Point::Start(v) => v,
        }
    }
}

/// What the capture is told of a round's end (impact).
#[derive(Clone, Debug, PartialEq)]
pub enum ImpactInfo {
    /// `{ point, normal, surface }`.
    Plain { point: Vec3, normal: Vec3, surface: f64 },
    /// `{ ...impact, surface }`: a bolt's impact record, then its surface.
    Struck { impact: Impact, surface: f64 },
}

/// What a projectile record is (projectile).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotKind {
    Round,
    Grenade,
    Beam,
}

impl ShotKind {
    pub fn name(self) -> &'static str {
        match self {
            ShotKind::Round => "round",
            ShotKind::Grenade => "grenade",
            ShotKind::Beam => "beam",
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub trait World {
    fn store(&self) -> &crate::gen::Store;
    fn store_mut(&mut self) -> &mut crate::gen::Store;
    fn strings_mut(&mut self) -> &mut crate::store::Strings;
    fn definitions(&self) -> &super::defs::Defs;

    /// A live world can refuse a nested shot before it changes any rows.
    /// Fixture worlds without a retained query budget admit every shot.
    fn admit_fire(&mut self) -> bool { true }
    fn infantry_projectiles(&self) -> bool { false }
    fn battle_family(&self) -> bfe_family::GameFamily { bfe_family::GameFamily::Swbf1 }
    fn guard_active(&self) -> bool { false }
    fn redirect_projectile(&mut self, _shot: GuardProjectile, _hit: UnitHit) -> bool { false }
    fn observe_projectile(&mut self, _shot: Option<GuardProjectile>) {}
    /// The round whose hit on a body follows (a 2005 hull hit credits its launching weapon).
    fn observe_round(&mut self, _round: Option<Ref<Round>>) {}
    fn swbf2_round_age(&self, _r: Ref<Round>) -> f64 { 0.0 }
    fn set_swbf2_round_age(&mut self, _r: Ref<Round>, _age: f64) {}


    // The rounds (OrdnanceWorld).

    /// collision.cast; `ignore_body` and `static_only` as passed (undefined: not passed).
    fn cast(&mut self, origin: Vec3, direction: Vec3, far: f64, out: Out, ignore_body: Nullable<Ref<Body>>, static_only: Option<bool>) -> Option<Hit>;
    /// collision.castMoving (None too when the collision world has none).
    fn cast_moving(&mut self, origin: Vec3, direction: Vec3, far: f64, out: Out, ignore_body: Nullable<Ref<Body>>) -> Option<Hit>;
    /// `bubbles`: whether a droideka's shield bubble stops it too (rounds and
    /// bolts; not beams, nor a second ray through a hull to its riders).
    #[allow(clippy::too_many_arguments)]
    fn raycast_units(&mut self, origin: Vec3, direction: Vec3, far: f64, owner: OrdnanceOwner, history_tick: Option<f64>, ignore_body: Option<Ref<Body>>, mount: Option<Ref<Vehicle>>, bubbles: bool) -> Option<UnitHit>;
    /// Piercing raycast for Battlefront II `PassThrough` beams: returns all
    /// distinct units struck along `(origin, direction)` within `far`.
    #[allow(clippy::too_many_arguments)]
    fn raycast_units_piercing(&mut self, origin: Vec3, direction: Vec3, far: f64, owner: OrdnanceOwner, history_tick: Option<f64>, ignore_body: Option<Ref<Body>>) -> Vec<UnitHit> {
        self.raycast_units(origin, direction, far, owner, history_tick, ignore_body, None, false)
            .into_iter()
            .collect()
    }
    /// Return a piercing query buffer to the world after hits complete so the
    /// live phase keeps its capacity across ticks.
    fn recycle_piercing_query(&mut self, _hits: Vec<UnitHit>) {}
    fn rider_mount(&mut self, body: Nullable<Ref<Body>>) -> Option<RiderMount>;
    /// None when the battle's units cannot be queried.
    fn fat_query(&mut self, center: Vec3, radius: f64, owner: OrdnanceOwner, struck: &RefSet<Unit>, ignore_body: Option<Ref<Body>>) -> Option<Vec<Ref<Unit>>>;
    /// Return the invocation's query buffer after its hits have completed.
    /// Replay worlds own ordinary lists; the live phase keeps their capacity.
    fn recycle_fat_query(&mut self, _query: Vec<Ref<Unit>>) {}
    fn unit_sphere(&mut self, unit: Ref<Unit>) -> Option<(Vec3, f64)>;
    fn is_droid(&mut self, unit: Ref<Unit>) -> bool;
    /// Whether an owner or a beam's source is gone (`alive === false`).
    fn gone(&mut self, x: BeamSource) -> bool;
    fn beam_local_origin(&mut self, source: BeamSource, origin: Vec3) -> Option<Vec3>;
    fn beam_pose(&mut self, source: BeamSource, local_origin: Vec3, position: &mut Vec3, direction: &mut Vec3);
    fn shot_tick(&mut self, owner: OrdnanceOwner, channel: f64) -> Nullable<f64>;
    fn history_tick(&mut self) -> f64;
    fn shooter(&mut self, owner: OrdnanceOwner, channel: f64) -> Shooter;
    /// Where a missile at `position`, flying along `heading`, steers for its target.
    fn missile_target(&mut self, target_id: f64, target_generation: f64, position: Vec3, heading: Vec3) -> Option<Vec3>;
    /// Turns `velocity`; returns the missile's target id now.
    fn navigate_missile(&mut self, position: Vec3, velocity: &mut Vec3, flight_class: Option<StrId>, target_id: f64, target_generation: f64, dt: f64) -> f64;
    fn water_crossing(&mut self, from: Vec3, to: Vec3) -> Option<Vec3>;
    fn waver(&mut self) -> f64;
    fn spin(&mut self) -> f64;
    fn explosion(&mut self, def: &Field, position: Vec3, owner: OrdnanceOwner);
    /// A round struck a body at `point`, travelling along `direction`.
    fn hit(&mut self, body: Ref<Body>, def: DefArg, owner: OrdnanceOwner, direction: Vec3, point: Vec3);
    fn hit_unit(&mut self, unit: Ref<Unit>, def: DefArg, point: Point, owner: OrdnanceOwner, part: Nullable<HitPart>, direction: Vec3);
    fn projectile(&mut self, shot: Shot, kind: ShotKind);
    fn launch(&mut self, bolt: Ref<Bolt>, tick: Nullable<f64>);
    fn impact(&mut self, shot: Shot, info: &ImpactInfo);
    fn grenade_contact(&mut self, grenade: Ref<Grenade>);
    fn bounce(&mut self, def: DefId, position: Vec3, speed: f64);

    // The items (ItemsWorld).

    fn item_cast(&mut self, origin: Vec3, direction: Vec3, far: f64) -> Option<Hit>;
    /// Auto turrets also meet the surfaces that support soldiers.
    fn turret_cast(&mut self, origin: Vec3, direction: Vec3, far: f64) -> Option<Hit> {
        self.item_cast(origin, direction, far)
    }
    fn turret_surface(&mut self, _center: Vec3, _radius: f64) -> Option<Vec3> { None }
    /// The hull a collision body belongs to, for a mine that sticks to it.
    fn hull_of(&mut self, _body: Ref<Body>) -> Option<Ref<Vehicle>> { None }
    /// Whether a collision body is a vehicle's: a ground hull or a 2005 space craft.
    fn vehicle_body(&mut self, body: Ref<Body>) -> bool { self.hull_of(body).is_some() }
    /// Remember a resting grenade's contact on a collision body: when `ride` is
    /// true (sticky contact) it moves and turns with the body; when false
    /// (non-sticky settled on top) it detaches and falls if the body moves away
    /// unless the body is a moving platform.
    fn attach_grenade(&mut self, _grenade: Ref<Grenade>, _body: Ref<Body>, _ride: bool) {}
    /// Remember a mine's contact on a moving spacecraft body.
    fn attach_item(&mut self, _item: Ref<Item>, _body: Ref<Body>) {}
    /// The state of the building a collision body belongs to (none: the body
    /// is no building's), for a 2005 grenade that may hold to it.
    fn building_state(&mut self, _body: Ref<Body>) -> Option<crate::battle::props::State> { None }
    /// Whether a hull is a ridden animal (met as a living body, not a hull).
    fn creature(&mut self, _hull: Ref<Vehicle>) -> bool { false }
    fn blocked(&mut self, position: Vec3, target: Vec3) -> bool;
    fn item_water_crossing(&mut self, from: Vec3, to: Vec3) -> Option<Vec3>;
    fn item_model(&mut self, def: DefId) -> ItemModel;
    fn item_publishable(&mut self, _def: DefId) -> bool { true }
    fn prepared_item(&mut self, _def: DefId) -> Option<PreparedItem> { None }
    fn item_blast_damage(&mut self, _explosion: DefId, _item: DefId, _distance: f64) -> Option<f64> { None }
    fn owned_item_frames(&self) -> bool { false }
    fn item_changed(&mut self, _item: Ref<Item>, _made: bool) {}
    fn item_retired(&mut self, _item: Ref<Item>) {}
    fn dispenser_active(&self, _key: crate::store::StrId) -> bool { true }
    fn retain_empty_dispenser(&self, _key: crate::store::StrId) -> bool { false }
    fn dispenser_changed(&mut self, _key: crate::store::StrId, _removed: bool) {}
    fn owner_key(&mut self, owner: ItemOwner) -> String;
    fn drop_roll(&mut self) -> f64;
    fn explode(&mut self, def: &Field, position: Vec3, owner: ItemOwner);
    fn watch(&mut self, index: usize, team: f64) -> Watched;
    /// Team `a`'s side toward team `b`: above 0 friends, below enemies, 0
    /// neutral (a stuck mine's toward another's).
    fn teams(&mut self, a: f64, b: f64) -> f64 {
        if a == b {
            if a != 0.0 && !a.is_nan() { 1.0 } else { 0.0 }
        } else if a == 0.0 || b == 0.0 || a.is_nan() || b.is_nan() {
            0.0
        } else {
            -1.0
        }
    }
    fn standing(&mut self, index: usize) -> Vec3;
    /// The upright cylinder a power-up touches target `index` by, about
    /// where he stands: its radius, height and middle's height above that.
    fn taker_body(&mut self, _index: usize) -> [f64; 3] { crate::units::separate::MAIN_STAND }
    fn give(&mut self, index: usize, def: DefId) -> bool;
    fn pickup(&mut self, def: DefId, position: Vec3);

    // 2005 auto turrets.

    /// The world's aim and salvo state of its live auto turrets (none: no turrets).
    fn turrets(&mut self) -> Option<&mut Vec<crate::items::TurretState>> { None }
    /// A turret's thrower, frozen as it is placed: its rounds' kills are his.
    fn turret_owner(&mut self, owner: ItemOwner) -> OrdnanceOwner {
        match owner {
            ItemOwner::Null => OrdnanceOwner::Null,
            ItemOwner::Player => OrdnanceOwner::Player,
            ItemOwner::Unit(r) => OrdnanceOwner::Unit(r),
        }
    }
    /// What a round of `def` fired by `owner` does to a turret of `team`: its
    /// damage at the building scale, none from a friend without friendly fire.
    fn turret_damage(&mut self, _def: DefArg, _owner: OrdnanceOwner, _team: f64) -> f64 { 0.0 }
    /// The watched target `index`'s hull (none: a soldier or droid).
    fn watched_hull(&mut self, _index: usize) -> Option<Ref<Vehicle>> { None }
}
