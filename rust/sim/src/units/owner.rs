//! UnitFactory owns prepared services and the phase keeps their warmed work.
//! Store owns canonical bodies. Project a service field or detach its existing
//! frame before callbacks; never borrow this enclosing owner across gameplay.
use super::{f3, f3_construction, f3_hulls, live_pose, module, muzzles};

pub(crate) struct Units {
    pub(crate) spawn_path: Option<String>,
    pub(crate) infantry: Option<Box<super::infantry::Infantry>>,
    pub(crate) disguises: Vec<super::infantry::disguise::Active>,
    /// Every unit slot's marked target; a 2004 battle has none.
    pub(crate) target_locks: Vec<super::target_lock::TargetLock>,
    pub(super) phase: Option<module::Phase>,
    pub(super) state: Option<f3::State>,
    pub(super) factory: Option<f3_construction::Factory>,
    pub(super) hulls: Option<f3_hulls::Hulls>,
    pub(super) body_poses: live_pose::BodyPoses,
    pub(super) muzzles: muzzles::MuzzleRigs,
    /// Per-map world bounds for `GameFamily::Swbf2` battles (`None` for 2004).
    pub(crate) map_world_bounds: Option<super::damage::MapWorldBounds>,
    /// True during a change-of-unit spawn: places the body at its exact feet with no downward raycast.
    pub(crate) exact_spawn: bool,
}
impl Units {
    pub(crate) const fn new() -> Self {
        Self { spawn_path: None, infantry: None, disguises: Vec::new(), target_locks: Vec::new(), phase: None, state: None, factory: None, hulls: None,
            body_poses: live_pose::BodyPoses::new(), muzzles: muzzles::MuzzleRigs::new(),
            map_world_bounds: None, exact_spawn: false }
    }
}
