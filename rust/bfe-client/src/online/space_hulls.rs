//! The craft of a Space battle as the server stops a soldier with them: each fighter slot's hull is a body in the
//! soldier's collision world, at the craft's place, while the craft lives (a parked fighter on a hangar deck, a craft
//! taking off or landing, one in flight). The player's own prediction of his soldier walks against the same hulls, so
//! walking into a parked craft or jumping against it is not corrected (a jolt) a moment later.
//!
//! The bodies stay switched off in the collision owner: rays, the camera and a pilot's own craft prediction see them as
//! before. Only the soldier's replay sees them, through the enabled flags it is handed.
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
}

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
        Self { slots }
    }

    /// Places each live craft's hull where the latest record has it and marks it in `flags` (the soldier replay's
    /// enabled bodies, by world order); a slot without a live craft stays unmarked. The hull a soldier meets is the
    /// one the server shows soldiers while they move (`HullMeets::Soldiers`): the craft's geometry marked for
    /// soldiers, else its whole collision geometry, whatever the craft is doing.
    pub fn place(&self, space: &OnlineSpace, collision: &mut CollisionOwner, flags: &mut [f64]) {
        let profiles = &space.meta.data.profiles;
        for (slot, profile, position, rotation) in space.live_craft() {
            let (Some(Some(hull)), Some(profile)) = (self.slots.get(slot), profiles.get(profile)) else { continue };
            let Some(tree) = profile.soldier_tree.or(profile.collision_tree) else { continue };
            let Some(body) = collision.state.bodies.get_mut(hull.kernel as usize) else { continue };
            let mut matrix = Matrix4::default();
            let [x, y, z, w] = rotation;
            matrix.compose(&Vector3::new(position[0], position[1], position[2]), &Quaternion::new(x, y, z, w), &Vector3::new(1., 1., 1.));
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
