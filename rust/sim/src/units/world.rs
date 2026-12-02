//! What the units ask of the rest of the battle: the collision world, the
//! seats and props a rider's or a held body's shapes come from, the
//! registry's other members (hulls', turrets' and buildings' targets), and
//! across a unit's tick its combat, its AI aimer, a network player's recon
//! droid and the Character that plays it.

use super::shapes::{Bounds, HitShape};
use crate::gen::Unit;
use three::Vector3;

/// What CollisionWorld.cast answers: where along the ray, what it met.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CastHit {
    pub point: Vector3,
    pub normal: Vector3,
    pub distance: f64,
    pub terrain: bool,
}

/// The units' boundary.
pub trait UnitsWorld {
    // ---- The collision world.

    /// cast(origin, direction, far, hit): the first hit within `far`.
    fn cast(&mut self, origin: &Vector3, direction: &Vector3, far: f64) -> Option<CastHit>;
    /// CollisionWorld.gather visits triangles in polygon order, each with
    /// whether its polygon belongs to a moving body and the polygon's id
    /// (unique in a gather). Consumers borrow each triangle during the
    /// visit; retained native gathers need no second polygon list or copied
    /// triangle buffers for touchPolygons.
    fn visit_gathered(&mut self, id: u32, center: &Vector3, radius: f64, cache: usize,
        visit: &mut dyn FnMut(bool, f64, &[Vector3; 3]));
    /// ground(x, z, top): the terrain's height and face normal (turned up)
    /// straight under (x, z), searched down from `top`; None without
    /// terrain there.
    fn ground(&mut self, x: f64, z: f64, top: f64) -> Option<(f64, Vector3)>;

    // ---- Hit shapes on a seat or in a creature's hold.

    /// unit.seat.exposed (SeatLease): whether rounds meet him
    /// on his seat.
    fn seat_exposed(&mut self, id: u32, unit: &Unit) -> bool;
    /// unit.seat.riderShapes(unit, shapes): his body as the seat poses it;
    /// the count written.
    fn rider_shapes(&mut self, id: u32, unit: &Unit, shapes: &mut [HitShape]) -> usize;
    /// unit.held.prop.heldShapes(unit, shapes): his body as a creature holds
    /// it; the count written.
    fn held_shapes(&mut self, id: u32, unit: &Unit, shapes: &mut [HitShape]) -> usize;

    // ---- The registry's other members (VehicleTarget and
    // TurretTarget, src/objectives.js ObjectiveTarget), by registry id.

    /// `alive` (its hull's, turret's or building's).
    fn target_alive(&mut self, id: u32) -> bool;
    /// `dead`.
    fn target_dead(&mut self, id: u32) -> bool;
    /// `sphere`: its hull's, turret's or building's bounding sphere now.
    fn target_sphere(&mut self, id: u32) -> Bounds;

    // ---- Across a unit's tick (Unit.tick).

    /// soldier.tick(input, h): a soldier's movement (the
    /// module's `movement`), from the unit's `input`.
    fn move_soldier(&mut self, id: u32, unit: &mut Unit, h: f64);
    /// combat.damage(amount) (takeImpacts): what may kill him.
    fn damage(&mut self, id: u32, unit: &mut Unit, amount: f64);
    /// onMoved(h): a bot's aimer (ai.aim), between moving and firing.
    fn aim(&mut self, id: u32, unit: &mut Unit, h: f64);
    /// Whether a network player's recon droid steps with him (`remoteStep`).
    fn has_remote_step(&mut self, id: u32, unit: &Unit) -> bool;
    /// remoteStep(h, intent or null, controls); `active` when it flies (the
    /// intent is passed).
    fn remote_step(&mut self, id: u32, unit: &mut Unit, h: f64, active: bool);
    /// combat.reset() (Unit.spawn): his weapons and health for a new life.
    fn combat_reset(&mut self, id: u32, unit: &mut Unit);
    /// combat.update(h, controls, stick): his weapons.
    fn combat_update(&mut self, id: u32, unit: &mut Unit, h: f64, stick: f64);
    /// combat.flushMuzzles().
    fn flush_muzzles(&mut self, id: u32, unit: &mut Unit);
    /// combat.clearCharge() (undraw).
    fn clear_charge(&mut self, id: u32, unit: &mut Unit);
    /// s.sampleMuzzles(h) for a droideka whose gun rig the battle holds
    ///.
    fn sample_muzzles(&mut self, _id: u32, _unit: &mut Unit, _h: f64) {}
    /// A droideka's blast during its death clip (onDeathBlast: the game's
    /// deathBlast hook).
    fn death_blast(&mut self, id: u32, unit: &mut Unit);
    /// A droideka gone up at the end of its death clip (onExploded:
    /// combat.onBlowApart(0), the game's onBlowApart hook).
    fn blow_apart(&mut self, id: u32, unit: &mut Unit, health: f64);
    /// remove(): `if (character.unit === this) character.unit = null` for
    /// the Character he played (the battle's).
    fn let_go_of_character(&mut self, id: u32, unit: &mut Unit);
    /// Per-map world bounds for 2005 (`GameFamily::Swbf2`) battles. Always
    /// `None` for 2004 (`GameFamily::Swbf1`), which runs the legacy fixed box.
    fn carried_in_space(&self, _slot: u32, _life: f64) -> bool { false }
    fn map_world_bounds(&self) -> Option<super::damage::MapWorldBounds> { None }
    /// Whether this spawn places the body at exact feet with no downward raycast (a change of unit at a post).
    fn exact_spawn(&self) -> bool { false }
    /// remove()'s onRemoved: the factory takes the body back into its
    /// class's pool (UnitFactory.release).
    fn release(&mut self, id: u32, unit: &Unit);
}
