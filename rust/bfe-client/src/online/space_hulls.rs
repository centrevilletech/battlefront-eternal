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
use super::space_receiver::OnlineSpace;
use bfe_sim::collision::{spheres::box_apply_matrix4, CollisionOwner};
use bfe_sim::space::SpaceClientData;
use three::{Matrix4, Quaternion, Vector3};

/// One fighter slot's hull body: its kernel and its place in the world's body order (its flag's index).
#[derive(Clone, Copy, Debug)]
struct Hull {
    kernel: u32,
    order: usize,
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
