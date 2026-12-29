//! The craft of a Space battle as the server stops a soldier with them: each fighter slot's hull is a body in the
//! soldier's collision world, at the craft's place, while the craft lives (a parked fighter on a hangar deck, a craft
//! taking off or landing, one in flight). The player's own prediction of his soldier walks against the same hulls, so
//! walking into a parked craft or jumping against it is not corrected (a jolt) a moment later.
//!
//! The bodies stay switched off in the collision owner: rays, the camera and a pilot's own craft prediction see them as
//! before. Only the soldier's replay sees them, through the enabled flags it is handed.
//!
//! A craft the server makes on its pad comes whoever stands in its place, and shoves him out of its hull (the game's
//! rule: Enhanced waits a moment for a player to step off). The client cannot see that coming, so a correction of a
//! soldier who stood in a pad's place is drawn as a push ([`CraftHulls::in_pad_place`]), not a snap.
use super::space_receiver::{OnlineSpace, SpaceClientMeta};
use arrayvec::ArrayVec;
use bfe_sim::collision::{self, spheres::box_apply_matrix4, CollisionOwner};
use bfe_sim::space::{flight::SpaceFlightProfile, SpaceClientData};
use bfe_sim::wire::space::MAX_FIGHTERS;
use std::cell::OnceCell;
use three::{Matrix4, Quaternion, Vector3};

/// One fighter slot's hull body: its kernel and its place in the world's body order (its flag's index).
#[derive(Clone, Copy, Debug)]
struct Hull {
    kernel: u32,
    order: usize,
}

/// A craft as it is drawn this frame, for the sight lines that say what a round would meet: the names over
/// people and the reticle's colour. Craft bodies are switched off in ordinary queries, so these lines test
/// the hulls themselves, a craft without a crew too.
pub(crate) struct Ship<'a> {
    pub hull: &'a crate::local::space::Hull,
    pub profile: &'a SpaceFlightProfile,
    pub center: [f64; 3],
    fraction: f64,
    reach_sq: f64,
    pub inverse: OnceCell<Matrix4>,
}

impl<'a> Ship<'a> {
    pub fn new(hull: &'a crate::local::space::Hull, profile: &'a SpaceFlightProfile, fraction: f64) -> Self {
        let (a, b) = (hull.previous.position, hull.current.position);
        let center = std::array::from_fn(|i| a[i] + fraction * (b[i] - a[i]));
        // A sphere around the root enclosing every corner of the hull's
        // bounds, even for a banking craft or an off-centre model.
        let (lo, hi) = profile.shot_bounds(hull.state);
        let reach_sq = (0..3).map(|i| (lo[i].abs().max(hi[i].abs()) + 0.001).powi(2)).sum();
        Self { hull, profile, center, fraction, reach_sq, inverse: OnceCell::new() }
    }

    pub fn key(&self) -> (u32, u32) {
        (self.hull.id as u32, self.hull.generation)
    }
}

/// The craft drawn this frame but the player's own, with the hulls rounds meet.
pub(crate) fn shown_craft<'a>(receiver: &'a super::receiver::Receiver, meta: Option<&'a SpaceClientMeta>) -> ArrayVec<Ship<'a>, MAX_FIGHTERS> {
    let mut ships = ArrayVec::new();
    let (Some((frame, f)), Some(meta)) = (receiver.space.as_ref().and_then(|s| s.sample(receiver.clock.shown)), meta) else { return ships };
    // The shared snapshot carries at most MAX_FIGHTERS.
    for h in frame.hulls.iter().take(MAX_FIGHTERS).filter(|h| h.health > 0. && frame.mount != Some(h.id)) {
        let Some(i) = meta.profile_hashes.iter().position(|class| *class == h.class) else { continue };
        if let Some(profile) = meta.data.profiles.get(i) {
            ships.push(Ship::new(h, profile, f));
        }
    }
    ships
}

#[derive(Debug, PartialEq)]
pub(crate) enum Surface {
    Craft(u32, u32),
    Body(u32),
}

pub(crate) struct Sight {
    pub eye: [f64; 3],
    pub aim: [f64; 3],
    pub weapon_origin: [f64; 3],
    pub far: f64,
}

/// How far past a hangar membrane the sight goes on.
const PAST_MEMBRANE: f64 = 0.01;

/// The first body a player's sight meets in Space, and how far off it is. What stops a shot stops
/// the sight, as rooms, ship systems and guns can be solid to shots and not to craft. Only a hangar
/// membrane is looked through: craft pass it, but it is otherwise solid, not just to soldiers and shots.
pub(crate) fn sight_ray(
    collision: &mut CollisionOwner, world: u32, ignore: i32, bounds: &bfe_sim::space::bounds::SpaceBounds,
    (from, dir): ([f64; 3], [f64; 3]), far: f64,
) -> Option<(i32, f64)> {
    use bfe_content::collision::mask;
    let mut past = 0.;
    // A line through both hangars of both ships crosses four.
    for _ in 0..4 {
        let at: [f64; 3] = std::array::from_fn(|i| from[i] + dir[i] * past);
        let ray = collision::Ray { ox: at[0], oy: at[1], oz: at[2], dx: dir[0], dy: dir[1], dz: dir[2] };
        let (body, hit) = collision.ray_hit_masked(world, ray, far - past, ignore, mask::ORDNANCE)?;
        let here = hit.distance + PAST_MEMBRANE;
        let mut solid = |category| collision.ray_hit_masked(world, ray, here, ignore, category).is_some();
        let membrane = (bounds.is_forcefield_hit(body, [hit.px, hit.py, hit.pz], [hit.nx, hit.ny, hit.nz])
            || !solid(mask::FLYER)) && solid(mask::BUILDING);
        if !membrane {
            return Some((body, past + hit.distance));
        }
        past += here;
        if past >= far {
            return None;
        }
    }
    None
}

/// The first surface under the displayed sight. The craft meshes live outside
/// the ordinary ray query, so stop at cover before testing their hulls.
pub(crate) fn aimed_surface(
    collision: &mut CollisionOwner, world: u32, ignore: i32, bounds: &bfe_sim::space::bounds::SpaceBounds,
    Sight { eye, aim, weapon_origin, far }: Sight, ships: &[Ship<'_>],
) -> Option<Surface> {
    let delta = std::array::from_fn(|i| aim[i] - eye[i]);
    let length = collision::dot(delta, delta).sqrt();
    if !length.is_finite() || length <= f64::EPSILON || !far.is_finite() || far <= 0. {
        return None;
    }
    let dir = delta.map(|d| d / length);
    let world_hit = sight_ray(collision, world, ignore, bounds, (eye, dir), far);
    let stop = world_hit.map_or(far, |(_, distance)| distance);
    // The chase camera can sit behind or inside a parked hull. Check solid
    // cover from the eye, but only identify craft ahead of the soldier or seat.
    let depth = collision::dot(std::array::from_fn(|i| weapon_origin[i] - eye[i]), dir);
    if !depth.is_finite() || depth >= stop {
        return None;
    }
    let point = |distance: f64| std::array::from_fn(|i| eye[i] + dir[i] * distance);
    if let Some((slot, generation)) = first_craft(&collision.state, point(depth.max(0.)), point(stop), ships) {
        return Some(Surface::Craft(slot, generation));
    }
    Some(Surface::Body(u32::try_from(world_hit?.0).ok()?))
}

/// The first of `ships` a round from `eye` would meet before it reaches `to`.
pub(crate) fn first_craft(state: &collision::State, eye: [f64; 3], to: [f64; 3], ships: &[Ship<'_>]) -> Option<(u32, u32)> {
    let delta = std::array::from_fn(|i| to[i] - eye[i]);
    let mut far = collision::dot(delta, delta).sqrt();
    if !far.is_finite() || far <= 0. {
        return None;
    }
    let dir = delta.map(|d| d / far);
    let mut first = None;
    for ship in ships {
        let Some(tree) = ship.profile.shot_tree(ship.hull.state) else { continue };
        let offset = std::array::from_fn(|i| ship.center[i] - eye[i]);
        let along = collision::dot(offset, dir).clamp(0., far);
        let miss = std::array::from_fn(|i| offset[i] - along * dir[i]);
        if collision::dot(miss, miss) > ship.reach_sq {
            continue;
        }
        // Only ships a ray could hit ever need their full drawn transform.
        let inverse = ship.inverse.get_or_init(|| {
            let mut pose = ship.hull.previous.matrix(&ship.hull.current, ship.fraction);
            pose.invert();
            pose
        });
        let [ox, oy, oz] = collision::apply_matrix4(&inverse.elements, eye);
        let [dx, dy, dz] = collision::transform_direction(&inverse.elements, delta);
        let ray = collision::Ray { ox, oy, oz, dx, dy, dz };
        if let Some(hit) = collision::tree_raycast_masked(state, tree as usize, &ray, 0., far, bfe_content::collision::mask::ORDNANCE) {
            first = Some(ship.key());
            far = hit.distance;
        }
    }
    first
}

pub struct CraftHulls {
    /// By fighter slot; none for a slot whose craft has no collision geometry (the server gives it no body either).
    slots: Vec<Option<Hull>>,
    /// Each pad's place: where its next craft is made.
    places: Vec<PadPlace>,
    /// Each fighter slot's pad.
    pad_of_slot: Vec<usize>,
    /// By pad: its live craft this frame, and the tick until which it may have made one (it had room for
    /// one within the last second).
    live: Vec<u32>,
    ready_until: Vec<f64>,
}

/// How long after a pad last had room for a craft a correction on it may still be the craft's shove (ticks).
const READY_TICKS: f64 = 60.;
/// A landed craft's record within this of its pad's place (metres, each axis) and turn (the quaternions' dot) is
/// the craft as its pad made it: the record's rounding is far inside both.
const EXACT_REACH: f64 = 0.05;
const EXACT_TURN: f64 = 0.9999;

/// A pad's place as the server makes its craft there: at the pad, raised by the craft's resting height, turned by
/// the pad's heading (its inverse kept to bring a point into the craft's frame), the box of the craft's geometry.
struct PadPlace {
    at: [f64; 3],
    turn: Quaternion,
    back: Quaternion,
    lo: [f64; 3],
    hi: [f64; 3],
    spawn_count: u32,
}

/// The reach of a soldier's body round his feet, and its height, as the server's place test takes them.
const SOLDIER_RADIUS: f64 = 0.6;
const SOLDIER_HEIGHT: f64 = 1.8;

impl CraftHulls {
    /// A body for each fighter slot in the server's order (each pad's craft in pad order), with its pad craft's
    /// collision geometry, numbered as the server numbers its craft bodies. Made before anything sizes the world's
    /// flags or the replay's collision caches.
    pub fn new(data: &SpaceClientData, collision: &mut CollisionOwner, world: u32) -> Self {
        let mut serial = collision.state.bodies.len() as f64;
        let mut slots = Vec::with_capacity(data.fighter_pad_indices.len());
        for &pad in &data.fighter_pad_indices {
            let tree = data.pads.get(pad).and_then(|p| data.profiles.get(p.profile_index)).and_then(|p| p.collision_tree);
            let hull = tree.and_then(|tree| {
                let kernel = u32::try_from(collision.body_new(tree, 1)).ok()?;
                serial += 1.;
                collision.body_offset(kernel, serial * 16_777_216.);
                collision.enable_body(kernel, false);
                let world = collision.state.worlds.get_mut(world as usize)?;
                world.order.push(kernel);
                world.version += 1;
                Some(Hull { kernel, order: world.order.len() - 1 })
            });
            slots.push(hull);
        }
        // A pad whose craft has no geometry makes nothing a soldier meets: its place stays empty.
        let places: Vec<_> = data.pads.iter().map(|pad| {
            let profile = data.profiles.get(pad.profile_index).filter(|p| p.collision_tree.is_some());
            let mut turn = Quaternion::default();
            turn.set_from_axis_angle(&Vector3::new(0., 1., 0.), pad.yaw);
            let mut back = turn;
            back.conjugate();
            let (rest, lo, hi) = profile.map_or((0., [0.; 3], [0.; 3]), |p| (p.rest_height(), p.bounds_min, p.bounds_max));
            PadPlace {
                at: [pad.position[0], pad.position[1] + rest, pad.position[2]],
                turn,
                back,
                lo,
                hi,
                spawn_count: if profile.is_some() { pad.spawn_count } else { 0 },
            }
        }).collect();
        let pads = places.len();
        Self { slots, places, pad_of_slot: data.fighter_pad_indices.clone(), live: vec![0; pads], ready_until: vec![f64::NEG_INFINITY; pads] }
    }

    /// Whether a soldier standing at `p` at predicted `tick` is in the place of a pad that can make a craft (or
    /// could within the last second), where the craft that comes shoves him out of its hull (the game makes it
    /// whoever stands there): a correction of him there is a push, not a snap.
    pub fn in_pad_place(&self, p: [f64; 3], tick: f64) -> bool {
        self.places.iter().zip(&self.ready_until).filter(|(_, &until)| tick <= until).any(|(place, _)| {
            let mut v = Vector3::new(p[0] - place.at[0], p[1] - place.at[1], p[2] - place.at[2]);
            v.apply_quaternion(&place.back);
            let (lo, hi, r) = (place.lo, place.hi, SOLDIER_RADIUS);
            v.x > lo[0] - r && v.x < hi[0] + r && v.z > lo[2] - r && v.z < hi[2] + r && v.y < hi[1] && v.y + SOLDIER_HEIGHT > lo[1]
        })
    }

    /// Places each live craft's hull where the latest record has it and marks it in `flags` (the soldier replay's
    /// enabled bodies, by world order); a slot without a live craft stays unmarked. The hull a soldier meets is the
    /// one the server shows soldiers while they move (`HullMeets::Soldiers`): the craft's geometry marked for
    /// soldiers, else its whole collision geometry, whatever the craft is doing.
    /// At predicted `tick`, each pad with room for a craft is marked as one that may make it.
    pub fn place(&mut self, space: &OnlineSpace, collision: &mut CollisionOwner, flags: &mut [f64], tick: f64) {
        let profiles = &space.meta.data.profiles;
        self.live.fill(0);
        for (slot, ..) in space.live_craft() {
            if let Some(live) = self.pad_of_slot.get(slot).and_then(|&pad| self.live.get_mut(pad)) {
                *live += 1;
            }
        }
        for ((place, live), until) in self.places.iter().zip(&self.live).zip(&mut self.ready_until) {
            if *live < place.spawn_count {
                *until = tick + READY_TICKS;
            }
        }
        for (slot, profile, landed, position, rotation) in space.live_craft() {
            let (Some(Some(hull)), Some(profile)) = (self.slots.get(slot), profiles.get(profile)) else { continue };
            let Some(tree) = profile.soldier_tree.or(profile.collision_tree) else { continue };
            let Some(body) = collision.state.bodies.get_mut(hull.kernel as usize) else { continue };
            let [x, y, z, w] = rotation;
            let recorded = Quaternion::new(x, y, z, w);
            // A craft resting where its own pad made it stands at the pad's exact place, as the server put it
            // there: its record is rounded, and a soldier on or against it must meet the server's hull to the
            // last fraction of a millimetre.
            let exact = self.pad_of_slot.get(slot).and_then(|&pad| self.places.get(pad)).filter(|place| {
                let near = (0..3).all(|i| (position[i] - place.at[i]).abs() < EXACT_REACH);
                let t = place.turn;
                landed && near && (t.x * x + t.y * y + t.z * z + t.w * w).abs() > EXACT_TURN
            });
            let (position, turn) = exact.map_or((position, recorded), |place| (place.at, place.turn));
            let mut matrix = Matrix4::default();
            matrix.compose(&Vector3::new(position[0], position[1], position[2]), &turn, &Vector3::new(1., 1., 1.));
            let mut inverse = matrix;
            inverse.invert();
            let local = [profile.bounds_min[0], profile.bounds_min[1], profile.bounds_min[2],
                profile.bounds_max[0], profile.bounds_max[1], profile.bounds_max[2]];
            body.bounds = box_apply_matrix4(&local, &matrix.elements);
            body.matrix = matrix.elements;
            body.inverse = inverse.elements;
            body.tree = tree as usize;
            if let Some(flag) = flags.get_mut(hull.order) {
                *flag = 1.;
            }
        }
    }
}
