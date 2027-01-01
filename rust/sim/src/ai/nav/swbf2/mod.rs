//! Battlefront II (2005) navigation support: planning graph, dynamic arc-group
//! deltas, barrier toggles, 2005 hint types, collision-aware routing, and
//! deterministic reachability/distance queries.
//!
//! Battle admission selects this reader and its ground helpers for the 2005
//! game family. The portable route query also supports the released graph.

pub mod cursor;
mod exits;
pub mod flyer;
pub mod goto;
pub mod graph;
pub mod load;
pub(crate) mod records;
mod shut;
#[cfg(test)]
pub(super) mod tests;
pub(crate) mod walk;

pub use cursor::Swbf2Cursor;
pub use goto::{Swbf2GotoWorld, Swbf2GroundGoto};
pub use graph::{
    PlanningGroup, RouteQuery, Swbf2Arc, Swbf2Attach, Swbf2Graph, Swbf2Hub, ValidationReport,
    ARC_JET_JUMP, ARC_JUMP, ARC_ONE_WAY,
};
pub use load::{load_swbf2_nav, BarrierToggles, Swbf2NavData, SCHEMA_SWBF2};
pub use walk::ProbeKind;

/// Status of an external routed ground walk owned by 2005 navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavWalkStatus {
    /// Route planning, a leg check, or a closed surveyed proximity door is
    /// waiting; movement intent is zeroed while holding position.
    Waiting,
    /// Actively steering along a certified route; movement intent was written
    /// for this tick.
    Moving,
    /// Reached the target on its supported floor; the walk slot is released.
    Arrived,
    /// Unreachable, timed out, stalled, cap-limited, invalid/dead/seated unit,
    /// or no active 2005 navigation; the walk slot is released.
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WalkLeg {
    pub start: super::math::Vec3,
    pub end: super::math::Vec3,
    pub radius: f64,
    pub mask: u32,
    pub arc: Option<usize>,
    pub exit: exits::Exit,
    pub queued_arc: Option<usize>,
    pub queued_end: super::math::Vec3,
    pub queued_movement: u8,
    pub queued_final: bool,
    pub movement: u8,
    pub check_body: bool,
    pub local: bool,
    pub final_leg: bool,
    /// A checked walk on the authored arc itself, across a planning barrier.
    pub checked_crossing: bool,
    pub barrier_blocked: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WallPress {
    /// Outward horizontal wall normal from the mover's collision push-back.
    pub normal_x: f64,
    pub normal_z: f64,
    /// Seconds elapsed since the last opposing wall contact.
    pub normal_age: f64,
    /// Seconds spent pressing into an opposing wall without making progress.
    pub pressed: f64,
    /// Remaining seconds to hold the step-back/sidestep detour.
    pub detour_left: f64,
    /// Unit horizontal detour direction (step back and around the wall).
    pub detour_x: f64,
    pub detour_z: f64,
    /// Position snapshot used to measure stalled progress against a wall.
    pub anchor_x: f64,
    pub anchor_z: f64,
    /// Stable sidestep sign (+1.0 or -1.0) held across a wall press.
    pub side: f64,
    /// A sidestep has ended: the walk plans its way again from where the soldier stands, rather than cutting back
    /// to its old line (a rule of ours).
    pub rejoin: bool,
    /// The last press here ended in a jump at a raised floor. With no progress since, the next one steps aside.
    pub leapt: bool,
}

/// 2005 navigation state attached to `Nav` only for `GameFamily::Swbf2` maps.
/// Always `None` for 2004 battles.
#[derive(Clone, Debug)]
pub struct Swbf2Nav {
    pub graph: Option<Swbf2Graph>,
    pub(crate) clearance: walk::Clearance,
    #[cfg(test)]
    pub(crate) floors: walk::Floors,
    pub(crate) revision: u64,
    query_tick: Option<u32>,
    /// Observation only (cost): route walks begun this tick, the most begun in one tick, and all begun.
    pub route_starts: [u32; 3],
    #[cfg(test)]
    trips_left: u8,
    external_starts_left: usize,
    order_starts_left: usize,
    /// Route walks waiting for the allowance, one per control, first come first served; true for a walk that waits
    /// for its drop check's rays.
    waiting_walks: crate::ai::line::Line<usize, bool>,
    /// The waiting walks this tick's allowance is held for (at most `ORDER_STARTS_PER_TICK`).
    admitted: Vec<usize>,
    /// The walks that took one of this tick's starts, with their requests (a walk that cannot use its start goes
    /// back to its own place in the line).
    started_walks: Vec<crate::ai::line::Waiting<usize, bool>>,
    /// The oldest walk that waits for its drop check: this tick's held drop rays are its (`walk::DROP_HOLD`), and
    /// no other walk's drop check goes ahead of its.
    drop_holder: Option<usize>,
    #[cfg(test)]
    row_entries_left: usize,
    pub(crate) legs: Vec<Option<WalkLeg>>,
    /// Counts the orders given to a control. A waiting order ends with the next.
    pub(crate) order_stamps: Vec<u32>,
    pub barrier_toggles: BarrierToggles,
    pub boundary_polygon_count: usize,
    /// Per-control one-shot jump triggers for 2005 jump arcs. Pre-sized on
    /// admission so runtime updates perform zero heap allocations.
    pub(crate) jump_pending: Vec<bool>,
    /// Optional horizontal launch direction paired with `jump_pending` so
    /// 2005 jump arcs launch toward their landing instead of on the spot.
    pub(crate) jump_direction: Vec<Option<super::math::Vec3>>,
    pub(crate) held: Vec<bool>,
    pub(crate) orders: Vec<Option<(usize, usize)>>,
    pub(crate) wall_press: Vec<WallPress>,
    /// Dedicated pre-sized corner search for live 2005 leg barrier detours.
    pub(crate) barrier_search: super::search::BarrierSearch,
    /// By arc: the size masks for which a walker already asked whether barriers shut it.
    shut_asked: Vec<u32>,
    pub(crate) shut_search: super::search::BarrierSearch,
    pub(super) exits: exits::Exits,
    /// Extra barrier tests shared by soldiers leaving a hub this tick.
    exit_work: super::barriers::Work,
    /// Who carries the flags, as the goal bots' last pass saw it. The battle's own flags are out of
    /// reach while that pass plans its walks.
    pub(crate) carriers: Vec<crate::store::Ref<crate::gen::Character>>,
    /// The battle has flags to carry, by that same pass.
    pub(crate) flag_battle: bool,
    /// Barrier tests left this tick for soldiers who carry a flag.
    carrier_work: super::barriers::Work,
    /// Ground routes that found no way, by why: an observation for tests and
    /// tools; nothing in the battle reads it.
    pub refusals: RouteRefusals,
}

/// Why a 2005 ground route found no way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteRefusal {
    /// No floor at or near the target.
    NoTargetFloor,
    /// The start's and the target's floors share no connected group.
    FloorsApart,
    /// The start stands inside a planning barrier.
    StartInBarrier,
    /// The tick's search allowance was spent.
    Allowance,
    /// The order waits for a check of an earlier one.
    Waiting,
    /// The search ran and found none.
    NoRoute,
}

/// Counts of [`RouteRefusal`], in its order. Each saturates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouteRefusals(pub [u32; 6]);

impl RouteRefusals {
    pub(crate) fn count(&mut self, why: RouteRefusal) {
        let slot = &mut self.0[why as usize];
        *slot = slot.saturating_add(1);
    }
}

impl Swbf2Nav {
    pub fn new(
        graph: Option<Swbf2Graph>,
        barrier_toggles: BarrierToggles,
        boundary_polygon_count: usize,
    ) -> Self {
        let arcs = graph.as_ref().map_or(0, |g| g.arcs.len());
        Self {
            graph,
            clearance: Default::default(),
            #[cfg(test)]
            floors: Default::default(),
            revision: 0,
            query_tick: None,
            route_starts: [0; 3],
            #[cfg(test)]
            trips_left: Self::TRIPS_PER_TICK,
            external_starts_left: Self::EXTERNAL_STARTS_PER_TICK,
            order_starts_left: Self::ORDER_STARTS_PER_TICK,
            waiting_walks: crate::ai::line::Line::with_capacity(256),
            admitted: Vec::with_capacity(Self::ORDER_STARTS_PER_TICK),
            started_walks: Vec::with_capacity(Self::ORDER_STARTS_PER_TICK),
            drop_holder: None,
            #[cfg(test)]
            row_entries_left: walk::SearchBudget::ROW_ENTRIES,
            legs: Vec::new(),
            order_stamps: Vec::new(),
            barrier_toggles,
            boundary_polygon_count,
            jump_pending: Vec::new(),
            jump_direction: Vec::new(),
            held: Vec::new(),
            orders: Vec::new(),
            wall_press: Vec::new(),
            shut_asked: vec![0; arcs],
            shut_search: super::search::BarrierSearch::new(None, None),
            barrier_search: {
                let mut s = super::search::BarrierSearch::new(Some(128.0), Some(128.0));
                s.reserve();
                s
            },
            exits: exits::Exits::new(),
            exit_work: super::barriers::Work {
                count: 0.0,
                cap: goto::EXIT_WORK_PER_TICK,
            },
            carriers: Vec::new(),
            flag_battle: false,
            carrier_work: super::barriers::Work {
                count: 0.0,
                cap: goto::CARRIER_WORK_PER_TICK,
            },
            refusals: RouteRefusals::default(),
        }
    }

    #[cfg(test)]
    const TRIPS_PER_TICK: u8 = 6;
    /// Route walks begun in one tick across all bots (orders, follows and their refreshes, replans, next legs; the
    /// rest wait a tick): the most the second simulation batch's Classic battles began in a tick (6), so a burst
    /// never costs a tick more.
    pub(crate) const ORDER_STARTS_PER_TICK: usize = 6;
    /// Maximum new external ground walks started across all callers per tick.
    pub(crate) const EXTERNAL_STARTS_PER_TICK: usize = 2;

    /// Begin the navigation work allowance for a simulation tick. Repeated
    /// calls with the same tick share the remaining credits.
    pub fn begin_tick(&mut self, tick: u32) {
        if self.query_tick != Some(tick) {
            self.query_tick = Some(tick);
            self.exits.begin_tick(tick, &mut self.exit_work);
            self.carrier_work.count = 0.0;
            self.route_starts[1] = self.route_starts[1].max(self.route_starts[0]);
            self.route_starts[0] = 0;
            #[cfg(test)]
            {
                self.trips_left = Self::TRIPS_PER_TICK;
                self.row_entries_left = walk::SearchBudget::ROW_ENTRIES;
            }
            self.external_starts_left = Self::EXTERNAL_STARTS_PER_TICK;
            // A waiting walk whose helper has not asked for two ticks (it began another way, or its soldier left)
            // gives up its place; the oldest waiting walks hold this tick's allowance first.
            self.waiting_walks.forget_unasked(f64::from(tick), 2.);
            // The oldest walk waiting for its drop check holds the tick's held rays and one of its starts; the
            // other starts go to the oldest walks that wait only for a start. A walk waiting for its drop check
            // behind the holder waits on (its check could not go ahead of the holder's).
            self.drop_holder = self.waiting_walks.iter().find(|w| w.what).map(|w| w.who);
            self.admitted.clear();
            self.admitted.extend(self.drop_holder);
            for w in self.waiting_walks.iter() {
                if self.admitted.len() == Self::ORDER_STARTS_PER_TICK {
                    break;
                }
                if !w.what {
                    self.admitted.push(w.who);
                }
            }
            self.order_starts_left = Self::ORDER_STARTS_PER_TICK - self.admitted.len();
            self.started_walks.clear();
        }
    }

    /// The age of the walk on `control` in the line of waiting walks (the tick it first asked, its turn in that
    /// tick), if it waits: an order that serving other walks does not change.
    pub(crate) fn waiting_age(&self, control: usize) -> Option<(u32, u32)> {
        self.waiting_walks.get(control).map(|w| (v8math::to_uint32(w.since), w.turn))
    }

    /// The walk this tick's held drop rays are for, if one waits for its drop check.
    pub(crate) fn drop_holder(&self) -> Option<usize> {
        self.drop_holder
    }

    /// Whether a walk on `control` must wait for its drop check because an older walk waits for its own: the tick's
    /// holder goes first, and while any walk waits for its check (even one that began waiting this tick) no walk
    /// that is not the holder checks ahead of it.
    pub(crate) fn drop_check_waits(&self, control: usize) -> bool {
        match self.drop_holder {
            Some(holder) => holder != control,
            None => self.waiting_walks.iter().any(|w| w.what && w.who != control),
        }
    }

    /// The walk on `control` was cancelled or given up: it leaves the line and holds none of the tick's starts or
    /// rays, so no later walk on the control inherits its place.
    pub(crate) fn forget_walk(&mut self, control: usize) {
        self.exits.forget(control);
        self.waiting_walks.take(control);
        self.admitted.retain(|&c| c != control);
        self.started_walks.retain(|w| w.who != control);
        if self.drop_holder == Some(control) {
            self.drop_holder = None;
        }
    }

    pub(crate) fn query_tick(&self) -> Option<u32> {
        self.query_tick
    }

    /// Take one of the tick's route walk starts for control `control`. A walk past the allowance waits, deferred,
    /// in a first come, first served line, and starts with its goal on a later tick: each tick the allowance goes
    /// to the line's oldest walks before any new one, so a walk at place p in the line starts within 2 * (p / 6 + 1)
    /// ticks (its helper asks at least every second tick) and no bot or team can be kept waiting. A walk waiting
    /// for its drop check starts when it is the oldest such walk: within 2 ticks for each walk waiting for its check
    /// ahead of it.
    pub(crate) fn take_order_start(&mut self, control: usize) -> bool {
        let tick = f64::from(self.query_tick.unwrap_or(0));
        // The control's earlier walk this tick was decided (it began, or failed): this is a new walk, a new request
        // with its own age, and the rays held for the earlier one are not its.
        if let Some(i) = self.started_walks.iter().position(|w| w.who == control) {
            self.started_walks.remove(i);
            if self.drop_holder == Some(control) {
                self.drop_holder = None;
            }
        }
        if self.waiting_walks.place(control).is_some() {
            if let Some(i) = self.admitted.iter().position(|&c| c == control) {
                self.admitted.remove(i);
                if let Some(item) = self.waiting_walks.take(control) {
                    self.started_walks.push(item);
                }
                return true;
            }
            let drop = self.waiting_walks.get(control).is_some_and(|w| w.what);
            self.waiting_walks.ask(control, tick, drop);
            return false;
        }
        match self.order_starts_left.checked_sub(1) {
            Some(left) => {
                self.order_starts_left = left;
                let item = self.waiting_walks.request(control, tick, false);
                self.started_walks.push(item);
                true
            }
            None => {
                // Bounded by the controls: every control has room for its one request.
                self.waiting_walks.ask(control, tick, false);
                false
            }
        }
    }

    /// A walk that took a start but could not use it this tick (its drop check found no rays) waits for its drop
    /// check, back at the place its first request gives it: after every walk that asked before it, ahead of every
    /// walk that asked after it. The start stays spent (its route search was made), so a tick never begins more
    /// than `ORDER_STARTS_PER_TICK` searches.
    pub(crate) fn give_back_order_start(&mut self, control: usize) {
        let tick = f64::from(self.query_tick.unwrap_or(0));
        let item = match self.started_walks.iter().position(|w| w.who == control) {
            Some(i) => self.started_walks.remove(i),
            None => self.waiting_walks.request(control, tick, true),
        };
        // It had its start this tick: it is not among the walks the tick's starts are held for.
        if let Some(i) = self.admitted.iter().position(|&c| c == control) {
            self.admitted.remove(i);
        }
        let waits = crate::ai::line::Waiting { what: true, asked: tick, ..item };
        self.waiting_walks.put_back_in_order(waits);
    }

    pub(crate) fn take_external_start(&mut self) -> bool {
        match self.external_starts_left.checked_sub(1) {
            Some(left) => {
                self.external_starts_left = left;
                true
            }
            None => false,
        }
    }

    pub(crate) fn may_connect(
        &self,
        from: super::math::Vec3,
        to: super::math::Vec3,
        _slack: f64,
        mask: u32,
    ) -> bool {
        let Some(graph) = self.graph.as_ref().filter(|g| !g.hubs.is_empty()) else {
            return true;
        };
        graph.may_connect_2d(from, to, mask, false)
    }

    pub fn prepare_clearance(&mut self) {
        self.clearance.prepare();
    }

    pub(crate) fn prepare_isolated_walk(&mut self) {
        self.clearance.prepare();
        self.query_tick = None;
        self.begin_tick(0);
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn point_trip(
        &mut self,
        barriers: &mut super::barriers::BarrierSet,
        from: super::math::Vec3,
        to: super::math::Vec3,
        radius: f64,
        mask: u32,
        jet: bool,
        cached: bool,
        budget: &mut walk::SearchBudget,
        initial: &mut Option<walk::Attachments>,
        target_slack: f64,
        probe: &mut impl walk::PointProbe,
    ) -> Option<walk::Trip> {
        struct CachedProbe<'a, P> {
            clearance: &'a mut walk::Clearance,
            drives: &'a mut usize,
            waiting: &'a mut bool,
            cached: bool,
            inner: &'a mut P,
        }
        impl<P: walk::PointProbe> walk::PointProbe for CachedProbe<'_, P> {
            fn foot(&mut self, point: super::math::Vec3) -> Option<super::math::Vec3> {
                self.inner.foot(point)
            }
            fn walk(
                &mut self,
                from: super::math::Vec3,
                to: super::math::Vec3,
                movement: u8,
            ) -> Option<bool> {
                let (drives, waiting, inner) = (&mut self.drives, &mut self.waiting, &mut self.inner);
                if self.cached && movement == 0 {
                    self.clearance.try_check(from, to, |p, q| {
                        walk::spend_check(drives, waiting, || inner.walk(p, q, 0))
                    })
                } else {
                    walk::spend_check(drives, waiting, || inner.walk(from, to, movement))
                }
            }
        }
        let graph = self.graph.as_ref()?;
        if budget.stopped()
            || graph.table(mask) < 0
            || !barriers.point_clear(from, radius, mask).0
            || !barriers.point_clear(to, radius, mask).0
            // An objective walk's goal is attached as the game attaches it, by
            // geometry if need be: its floors' groups do not decide.
            || !budget.objective && !self.floors.may_connect(graph, from, to, 0., mask)
        {
            return None;
        }
        let mut scan =
            |nearby, initial: &mut Option<walk::Attachments>, budget: &mut walk::SearchBudget| {
                let Some(left) = self.trips_left.checked_sub(1) else {
                    budget.waiting = true;
                    return None;
                };
                self.trips_left = left;
                budget.share_rows(&mut self.row_entries_left, |budget| {
                    let mut wrapped = CachedProbe {
                        clearance: &mut self.clearance,
                        drives: &mut budget.drives,
                        waiting: &mut budget.waiting,
                        cached,
                        inner: probe,
                    };
                    self.floors.point_trip(
                        graph,
                        barriers,
                        from,
                        to,
                        radius,
                        mask,
                        jet,
                        &mut budget.entries,
                        initial,
                        nearby,
                        target_slack,
                        budget.objective,
                        budget.floorless,
                        &mut wrapped,
                    )
                })
            };
        let trip = scan(false, initial, budget);
        // A clear attachment in the home disc can face a disconnected floor.
        // Spend remaining credits on other directed entrances to the same spot.
        if trip.is_none() && !budget.stopped() && initial.is_some_and(|xs| xs[0].is_some()) {
            scan(true, &mut None, budget)
        } else {
            trip
        }
    }

    /// Pre-allocate per-control jump trigger slots for `capacity` controls.
    pub fn reserve_controls(&mut self, capacity: usize) {
        if self.jump_pending.len() < capacity {
            self.jump_pending.resize(capacity, false);
            self.jump_direction.resize(capacity, None);
            self.held.resize(capacity, false);
            self.legs.resize(capacity, None);
            self.orders.resize(capacity, None);
            self.order_stamps.resize(capacity, 0);
            self.wall_press.resize(capacity, WallPress::default());
        }
        self.carriers.reserve(capacity.saturating_sub(self.carriers.len()));
        // Room in the line of waiting walks for every control's one request.
        self.exits.reserve_controls(capacity);
        if self.waiting_walks.capacity() < capacity && self.waiting_walks.is_empty() {
            self.waiting_walks = crate::ai::line::Line::with_capacity(capacity);
        }
    }

    /// Outward horizontal wall normal from a recent sustained wall press on `control`.
    pub(crate) fn wall_normal(&self, control: usize) -> Option<super::math::Vec3> {
        let wp = self.wall_press.get(control)?;
        if wp.normal_age < 4.0 && (wp.normal_x != 0.0 || wp.normal_z != 0.0) {
            Some(super::math::Vec3::new(wp.normal_x, 0.0, wp.normal_z))
        } else {
            None
        }
    }

    pub(crate) fn set_jump_pending(&mut self, control: usize, value: bool) {
        if control < self.jump_pending.len() {
            self.jump_pending[control] = value;
            if !value {
                self.jump_direction[control] = None;
            }
        }
    }

    pub(crate) fn set_jump_pending_directed(
        &mut self,
        control: usize,
        direction: super::math::Vec3,
    ) {
        if control < self.jump_pending.len() {
            self.jump_pending[control] = true;
            self.jump_direction[control] = Some(direction);
        }
    }

    pub(crate) fn take_jump_pending_directed(
        &mut self,
        control: usize,
    ) -> Option<Option<super::math::Vec3>> {
        let slot = self.jump_pending.get_mut(control)?;
        let was = *slot;
        *slot = false;
        let dir = self.jump_direction.get_mut(control).and_then(Option::take);
        was.then_some(dir)
    }

    /// Block dynamic planning arcs matching `name` (either a `plnp` group arc
    /// hash or an individual arc name). Returns `true` if any group or arc
    /// matched.
    pub fn block_arcs(&mut self, name: &str) -> bool {
        self.graph
            .as_mut()
            .is_some_and(|g| g.set_arcs_blocked(name, true))
    }

    /// Unblock dynamic planning arcs matching `name`. Returns `true` if any
    /// group or arc matched.
    pub fn unblock_arcs(&mut self, name: &str) -> bool {
        self.graph
            .as_mut()
            .is_some_and(|g| g.set_arcs_blocked(name, false))
    }

    /// Toggle dynamic planning arcs matching `name`. Returns `true` if any
    /// group or arc matched.
    pub fn toggle_arcs(&mut self, name: &str) -> bool {
        self.graph.as_mut().is_some_and(|g| g.toggle_arcs(name))
    }
}
