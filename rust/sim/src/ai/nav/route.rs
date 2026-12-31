//! Navigation assets held for the admitted battle.
use super::{
    lanes::{Graph, Lane, Lanes, Survey},
    math::Vec3,
    swbf2::{self, Swbf2Nav},
    Nav, PlannerOptions,
};
use bfe_content::Value;
use std::ops::{Deref, DerefMut};

/// What the navigation service established for this body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteStatus {
    Reachable,
    Unreachable,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteQuery {
    pub status: RouteStatus,
    /// Convenience for callers that use only positive answers.
    pub reachable: bool,
    /// Walkable distance in metres for a positive answer.
    pub distance: f64,
    pub hops: u32,
}

impl RouteQuery {
    pub const UNKNOWN: Self = Self {
        status: RouteStatus::Unknown,
        reachable: false,
        distance: f64::INFINITY,
        hops: 0,
    };
    pub const UNREACHABLE: Self = Self {
        status: RouteStatus::Unreachable,
        ..Self::UNKNOWN
    };

    pub(super) fn found(distance: f64, hops: u32) -> Self {
        Self {
            status: RouteStatus::Reachable,
            reachable: true,
            distance,
            hops,
        }
    }
}

pub struct MapNavigation {
    pub common: Nav,
    pub swbf2: Option<Box<Swbf2Nav>>,
    /// The Enhanced AI's ways to a post, in a battle that has it.
    lanes: Option<Box<Lanes>>,
}

impl From<Nav> for MapNavigation {
    fn from(common: Nav) -> Self {
        Self {
            common,
            swbf2: None,
            lanes: None,
        }
    }
}
impl Deref for MapNavigation {
    type Target = Nav;
    fn deref(&self) -> &Nav {
        &self.common
    }
}
impl DerefMut for MapNavigation {
    fn deref_mut(&mut self) -> &mut Nav {
        &mut self.common
    }
}

impl MapNavigation {
    pub fn new_swbf2(
        json: &Value,
        bin: Option<&[u8]>,
        capacity: Option<f64>,
        pools: PlannerOptions,
    ) -> Result<Self, String> {
        Self::load_swbf2(json, bin, capacity, pools)
    }

    pub(crate) fn load_swbf2(
        json: &Value,
        bin: Option<&[u8]>,
        capacity: Option<f64>,
        pools: PlannerOptions,
    ) -> Result<Self, String> {
        let data = swbf2::load_swbf2_nav(json, bin, capacity)?;
        let mut common = Nav::empty(pools);
        common.map = data.map;
        common.source = json.clone();
        common.barriers = data.barriers;
        common.hints = data.hints;
        common.paths = data.paths;
        common.boundary = data.boundary;
        common.regions = data.regions;
        let state = Swbf2Nav::new(
            data.graph,
            data.barrier_toggles,
            data.boundary_polygon_count,
        );
        Ok(Self {
            common,
            swbf2: Some(Box::new(state)),
            lanes: None,
        })
    }
    fn planning_graph(&self) -> Option<Graph<'_>> {
        match &self.swbf2 {
            Some(state) => state.graph.as_ref().map(Graph::Swbf2),
            None => self.common.graph.as_ref().map(Graph::Swbf1),
        }
    }

    /// Reserve the lane search for this map's graph, before the battle starts.
    pub fn prepare_lanes(&mut self) {
        self.lanes = self.planning_graph().map(|graph| Box::new(Lanes::new(graph)));
    }

    #[cfg(test)]
    pub(crate) fn forget_lanes(&mut self) { self.lanes = None; }

    /// Search the ways to `goal` that keep clear of `places`. False without a graph that knows the goal.
    pub fn survey(&mut self, goal: Vec3, places: &[Vec3], friends: &[Vec3]) -> bool {
        let Some(mut lanes) = self.lanes.take() else { return false };
        let found = self.planning_graph().is_some_and(|graph| lanes.survey(graph, &Survey { goal, places, friends, mask: 1 }));
        self.lanes = Some(lanes);
        found
    }

    /// The last survey's way from a point ([`Lanes::lane`]).
    pub fn lane(&self, from: Vec3) -> Option<Lane> {
        self.lanes.as_ref()?.lane(self.planning_graph()?, from)
    }

    /// The height the planning graph gives the floor a point is on ([`Graph::floor`]).
    pub fn floor(&self, point: Vec3) -> f64 {
        self.planning_graph().map_or(point.y, |graph| graph.floor(point))
    }

    /// The last survey's place to gather, for a soldier at `from` ([`Lanes::rally`]).
    pub fn rally(&self, from: Vec3, back: f64) -> Option<Vec3> {
        self.lanes.as_ref()?.rally(self.planning_graph()?, from, back)
    }

    // ----- 2005 navigation controls -----

    pub fn prepare_owned(&mut self) {
        self.common.prepare_owned();
        let barriers_len = self.common.barriers.list.len();
        if let Some(state) = self.swbf2.as_mut() {
            state.barrier_search.reserve_local(barriers_len);
            state.shut_search.reserve_local(barriers_len);
            state.exits.reserve_local(barriers_len);
            if let Some(graph) = state.graph.as_mut() {
                graph.prepare_scratch();
            }
        }
    }

    pub fn new_control(&mut self) -> usize {
        let control = self.common.new_control();
        if let Some(s) = &mut self.swbf2 {
            s.reserve_controls(control + 1);
        }
        control
    }

    pub(super) fn clear_order_path(&mut self, control: usize) {
        if let Some(state) = &mut self.swbf2 {
            state.exits.forget(control);
            if let Some(slot) = state.orders.get_mut(control) {
                if let Some((path, _)) = slot.take() {
                    self.common.store.release(path);
                }
                state.held[control] = false;
                let stamp = &mut state.order_stamps[control];
                *stamp = stamp.wrapping_add(1);
            }
        }
    }
    pub(super) fn drop_order(&mut self, control: usize) {
        self.clear_order_path(control);
        if let Some(leg) = self.swbf2.as_mut().and_then(|s| s.legs.get_mut(control)) {
            *leg = None;
        }
    }

    pub fn control_dispose(&mut self, control: usize) {
        self.drop_order(control);
        if let Some(wp) = self.swbf2.as_mut().and_then(|s| s.wall_press.get_mut(control)) {
            *wp = Default::default();
        }
        self.common.control_dispose(control);
    }
    pub(crate) fn observe_collision(&mut self, epoch: (u64, u64), flags: &[u8]) -> bool {
        self.observe_collision_with(epoch, flags, |_| None)
    }
    pub(crate) fn observe_collision_with(
        &mut self,
        epoch: (u64, u64),
        flags: &[u8],
        _bounds: impl Fn(usize) -> Option<[f64; 6]>,
    ) -> bool {
        let Some(state) = self.swbf2.as_mut() else {
            return false;
        };
        state.clearance.observe(epoch, flags)
    }
    /// Observe collision-world order and enabled flags without halting active
    /// 2005 paths on moving bodies or proximity doors. Dynamic routing changes
    /// are handled by planning-arc and barrier toggles in [`Self::invalidate_walks`].
    pub fn observe_collision_classified(
        &mut self,
        epoch: (u64, u64),
        order: &[u32],
        flags: &[u8],
        _is_body_moving: impl Fn(u32) -> bool,
        _bounds: impl Fn(usize) -> Option<[f64; 6]>,
    ) -> bool {
        let Some(state) = self.swbf2.as_mut() else {
            return false;
        };
        state.clearance.observe_order(epoch, order, flags)
    }
    fn invalidate_walks(&mut self, matched: bool) -> bool {
        if !matched {
            return false;
        }
        let state = self.swbf2.as_mut().unwrap();
        state.revision = state.revision.wrapping_add(1);
        state.forget_shut_arcs();
        for (i, slot) in state.legs.iter_mut().enumerate() {
            let Some(leg) = slot else { continue };
            let active_arc_blocked = leg
                .arc
                .is_some_and(|a| state.graph.as_ref().is_some_and(|g| g.arcs[a].is_blocked()));
            let queued_arc_blocked = leg
                .queued_arc
                .is_some_and(|a| state.graph.as_ref().is_some_and(|g| g.arcs[a].is_blocked()));
            let mut active_barrier_blocked = !self
                .common
                .barriers
                .point_clear(leg.end, leg.radius, leg.mask)
                .0;
            if !active_barrier_blocked {
                if let Some(exec) = self.common.controls[i].executor.as_ref() {
                    let nodes = &self.common.store.paths[exec.path].nodes;
                    let mut prev = leg.start;
                    for node in nodes.iter().skip(exec.index) {
                        let pt = super::math::Vec3::new(node.x, node.y, node.z);
                        if !swbf2::walk::clear(
                            &mut self.common.barriers,
                            prev,
                            pt,
                            leg.radius,
                            leg.mask,
                        ) {
                            active_barrier_blocked = true;
                            break;
                        }
                        prev = pt;
                        if node.flag & 1 != 0 {
                            break;
                        }
                    }
                } else if !swbf2::walk::clear(
                    &mut self.common.barriers,
                    leg.start,
                    leg.end,
                    leg.radius,
                    leg.mask,
                ) {
                    active_barrier_blocked = true;
                }
            }
            if active_arc_blocked || active_barrier_blocked {
                *slot = None;
                state.jump_pending[i] = false;
                state.jump_direction[i] = None;
                self.common.control_stop(i, None);
                self.common.controls[i].request.valid = false;
                self.common.controls[i].jet.pending = false;
            } else if queued_arc_blocked {
                // Keep the currently executing segment alive and drop only the
                // blocked lookahead segment past the current segment boundary,
                // with everything it said about itself (it was the final leg).
                leg.queued_arc = None;
                leg.queued_final = false;
                leg.queued_movement = 0;
                leg.queued_end = super::math::Vec3::default();
                if let Some(exec) = self.common.controls[i].executor.as_mut() {
                    let path = exec.path;
                    let start_idx = exec.index;
                    let cut = self.common.store.paths[path]
                        .nodes
                        .iter()
                        .enumerate()
                        .skip(start_idx)
                        .find(|(_, n)| n.flag & 1 != 0)
                        .map(|(k, _)| k + 1);
                    if let Some(keep) = cut {
                        let len = self.common.store.paths[path].nodes.len();
                        if keep < len {
                            self.common.store.paths[path].nodes.truncate(keep);
                            self.common.store.pools.nodes.used -= (len - keep) as f64;
                            if let Some(last) = self.common.store.paths[path].nodes.last() {
                                exec.fin = super::math::Vec3::new(last.x, last.y, last.z);
                            }
                            // The waypoint may now be the last node: nothing lies beyond it.
                            if exec.index + 1 >= keep {
                                exec.next = exec.waypoint;
                            }
                            self.common.controls[i].segments = 1;
                        }
                    }
                }
            }
        }
        true
    }
    /// Whether this service carries a loaded 2005 planning graph.
    pub fn has_swbf2_graph(&self) -> bool {
        self.swbf2
            .as_ref()
            .and_then(|s| s.graph.as_ref())
            .is_some_and(|g| !g.hubs.is_empty())
    }

    /// Block 2005 dynamic planning arcs matching `name` (`BlockPlanningGraphArcs`).
    pub fn block_planning_arcs(&mut self, name: &str) -> bool {
        let matched = self.swbf2.as_mut().is_some_and(|s| s.block_arcs(name));
        self.invalidate_walks(matched)
    }

    /// Unblock 2005 dynamic planning arcs matching `name` (`UnblockPlanningGraphArcs`).
    pub fn unblock_planning_arcs(&mut self, name: &str) -> bool {
        let matched = self.swbf2.as_mut().is_some_and(|s| s.unblock_arcs(name));
        self.invalidate_walks(matched)
    }

    /// Toggle 2005 dynamic planning arcs matching `name`.
    pub fn toggle_planning_arcs(&mut self, name: &str) -> bool {
        let matched = self.swbf2.as_mut().is_some_and(|s| s.toggle_arcs(name));
        self.invalidate_walks(matched)
    }

    /// Enable or disable 2005 authored barriers matching `name`
    /// (`EnableBarriers` / `DisableBarriers`).
    pub fn set_barriers_enabled(&mut self, name: &str, enabled: bool) -> bool {
        let Self { common, swbf2, .. } = self;
        let barriers = &mut common.barriers;
        let matched = swbf2
            .as_mut()
            .is_some_and(|s| s.barrier_toggles.set_enabled(barriers, name, enabled));
        self.invalidate_walks(matched)
    }

    /// Toggle 2005 authored barriers matching `name` (`ToggleBarriers`).
    pub fn toggle_barriers(&mut self, name: &str) -> bool {
        let Self { common, swbf2, .. } = self;
        let barriers = &mut common.barriers;
        let matched = swbf2
            .as_mut()
            .is_some_and(|s| s.barrier_toggles.toggle(barriers, name));
        self.invalidate_walks(matched)
    }
}
