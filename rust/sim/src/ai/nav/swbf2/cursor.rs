//! 2005 planning-graph cursor: walks the authored hub/arc graph using the
//! weighted routing tables (with shortest-path fallback), sampling random
//! barrier-clear points inside each intermediate hub disc.

use super::super::barriers::BarrierSet;
use super::super::math::{f32, h2, Vec3};
use super::graph::{Swbf2Graph, ARC_JET_JUMP, ARC_JUMP};
use crate::ai::random::Random;

/// Maximum random draws inside a hub's disc to find a barrier-clear waypoint.
const HUB_SAMPLE_DRAWS: usize = 100;

/// Maximum graph hops before switching weighted picks to shortest-path fallback.
const WEIGHTED_HOP_CAP: u16 = 64;

/// Hard hop cap to prevent infinite traversal on malformed cyclic tables.
const MAX_GRAPH_HOPS: u16 = 512;

#[derive(Clone, Debug)]
pub struct Swbf2Cursor {
    pub(super) revision: u64,
    pub(super) mask: u32,
    pub(super) can_jet: bool,
    pub(super) clearance: f64,
    pub(super) primary: Option<usize>,
    pub(super) secondary: Option<usize>,
    pub(super) current: Option<usize>,
    pub(super) previous_arc: Option<usize>,
    pub(super) entry_arc: Option<usize>,
    pub(super) need_entry: bool,
    pub(super) attach_type: u8,
    pub(super) exact: Vec3,
    pub(super) waypoint: Vec3,
    pub(super) finished: bool,
    pub(super) steps: u16,
    /// The start hub was taken instead of one behind a wall (a rule of ours): its point is walked to first, even
    /// when the destination lies in its disc.
    pub(super) detour: bool,
    /// A step round a wall's corner on the way to the start hub (a rule of ours): walked to before anything else.
    pub(super) corner: Option<Vec3>,
}

impl Swbf2Cursor {
    /// Cursor representing a direct local walk (no intermediate graph hubs).
    pub(super) fn direct(destination: Vec3, revision: u64) -> Self {
        Self {
            revision,
            mask: 0,
            can_jet: false,
            clearance: 0.0,
            primary: None,
            secondary: None,
            current: None,
            previous_arc: None,
            entry_arc: None,
            need_entry: false,
            attach_type: 0,
            exact: destination,
            waypoint: destination,
            finished: true,
            steps: 0,
            detour: false,
            corner: None,
        }
    }

    /// Initialize a 2005 planning-graph route from `start` to `destination`.
    /// Returns `None` if no connected hub/arc route exists for `(mask, can_jet)`.
    /// `walled` is the soldier's wall test of a rule of ours (see
    /// [`Swbf2Graph::best_hub_route_2d_unwalled`]); a test that sees no wall gives the plain route. `plain` is
    /// the plain route when the caller already planned it for the same ends (it is not planned twice).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn init_graph(
        graph: &mut Swbf2Graph,
        plain: Option<super::graph::HubRoute>,
        start: Vec3,
        destination: Vec3,
        mask: u32,
        can_jet: bool,
        clearance: f64,
        revision: u64,
        walled: &mut dyn FnMut(Vec3, bool) -> bool,
    ) -> Option<Self> {
        let plain = match plain {
            Some(plain) => plain,
            None => graph.best_hub_route_2d(start, destination, mask, can_jet)?,
        };
        let ((s_hub, e_hub, q, s_att, e_att), detour) =
            graph.unwalled_from(plain, start, destination, mask, can_jet, walled);
        // Same hub or same corridor: walk directly to the exact destination (a detour hub is walked to first).
        if q.hops == 0 && !detour {
            return Some(Self::direct(destination, revision));
        }
        let secondary = if e_att.kind != 1 {
            e_att.arc.and_then(|arc_idx| {
                let arc = &graph.arcs[arc_idx];
                if arc.one_way() {
                    None
                } else {
                    Some(arc.other_end(e_hub))
                }
            })
        } else {
            None
        };
        let inside_start_hub = s_att.kind == 1 || graph.contains_hub_2d(s_hub, start);
        Some(Self {
            revision,
            mask,
            can_jet,
            clearance,
            primary: Some(e_hub),
            secondary,
            current: Some(s_hub),
            previous_arc: None,
            entry_arc: if inside_start_hub { None } else { s_att.arc },
            need_entry: !inside_start_hub,
            attach_type: e_att.kind,
            exact: destination,
            waypoint: start,
            finished: false,
            steps: 0,
            detour,
            corner: None,
        })
    }

    /// Advance by one graph leg, returning `(waypoint, arc, arc_flags, is_final)`.
    pub(super) fn next_leg(
        &mut self,
        graph: &mut Swbf2Graph,
        barriers: &mut BarrierSet,
        from: Vec3,
        radius: f64,
        random: &mut dyn Random,
    ) -> Option<(Vec3, Option<usize>, u8, bool)> {
        if self.finished {
            return None;
        }
        if let Some(corner) = self.corner.take() {
            self.waypoint = corner;
            return Some((corner, None, 0, false));
        }
        if self.need_entry {
            self.need_entry = false;
            let hub = self.current?;
            let entry_arc = self.entry_arc.take();
            if Some(hub) == self.primary && self.attach_type == 1 && !self.detour {
                self.finished = true;
                self.waypoint = self.exact;
                return Some((self.exact, entry_arc, 0, true));
            }
            let pt = sample_hub_point(
                graph,
                barriers,
                hub,
                from,
                radius,
                self.clearance,
                self.mask,
                random,
            );
            self.waypoint = pt;
            return Some((pt, entry_arc, 0, false));
        }
        if self.current == self.primary || self.current == self.secondary {
            self.finished = true;
            self.waypoint = self.exact;
            return Some((self.exact, None, 0, true));
        }
        let cur = self.current?;
        let goal = self.primary?;
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_GRAPH_HOPS {
            self.finished = true;
            return None;
        }
        let force_shortest = self.steps > WEIGHTED_HOP_CAP;
        let arc_idx = graph.next_arc(
            self.previous_arc,
            None,
            cur,
            goal,
            self.mask,
            self.can_jet,
            force_shortest,
            random,
        )?;
        let arc = &graph.arcs[arc_idx];
        let next_hub = arc.other_end(cur);
        let flags = arc.type_flags & (ARC_JUMP | ARC_JET_JUMP);
        self.previous_arc = Some(arc_idx);
        self.current = Some(next_hub);
        if Some(next_hub) == self.primary && self.attach_type == 1 {
            self.finished = true;
            self.waypoint = self.exact;
            return Some((self.exact, Some(arc_idx), flags, true));
        }
        let pt = sample_hub_point(
            graph,
            barriers,
            next_hub,
            from,
            radius,
            self.clearance,
            self.mask,
            random,
        );
        self.waypoint = pt;
        Some((pt, Some(arc_idx), flags, false))
    }
}

/// Sample a barrier-clear 2D point inside `hub_idx`'s disc, retrying up to
/// [`HUB_SAMPLE_DRAWS`] times and ejecting out of overlapping barrier clusters
/// if the entire disc is covered.
#[allow(clippy::too_many_arguments)]
pub(super) fn sample_hub_point(
    graph: &Swbf2Graph,
    barriers: &mut BarrierSet,
    hub_idx: usize,
    from: Vec3,
    radius: f64,
    clearance: f64,
    mask: u32,
    random: &mut dyn Random,
) -> Vec3 {
    let hub = &graph.hubs[hub_idx];
    let center = hub.pos();
    let sample_r = v8math::max(0.0, f32(hub.radius - v8math::max(clearance, radius)));
    if sample_r > 1e-4 {
        for _ in 0..HUB_SAMPLE_DRAWS {
            let angle = random.uniform() * std::f64::consts::TAU;
            let dist = sample_r * v8math::sqrt(random.uniform());
            let p = Vec3::new(
                f32(hub.x + dist * v8math::cos(angle)),
                hub.y,
                f32(hub.z + dist * v8math::sin(angle)),
            );
            if barriers.point_clear(p, radius, mask).0 {
                return p;
            }
        }
    }
    if barriers.point_clear(center, radius, mask).0 {
        return center;
    }
    let mut corrected = center;
    if barriers.correct(&mut corrected, radius, mask)
        && barriers.point_clear(corrected, radius, mask).0
    {
        return corrected;
    }
    let mut cluster = [Vec3::default(); 16];
    let count = barriers.eject_cluster(center, radius, mask, &mut cluster);
    let mut best = corrected;
    let mut best_d2 = f64::INFINITY;
    for &cand in &cluster[..count] {
        if barriers.point_clear(cand, radius, mask).0 {
            let d = h2(from.x, from.z, cand.x, cand.z);
            if d < best_d2 {
                best_d2 = d;
                best = cand;
            }
        }
    }
    best
}
