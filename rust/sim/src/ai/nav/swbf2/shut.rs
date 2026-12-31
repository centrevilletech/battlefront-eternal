//! A map's planning graph can lead through a door while its barriers close the whole doorway. Every walker sent
//! there is turned back. Enhanced leaves such an arc out of its routes while the graph has another way.

use super::super::barriers::{BarrierSet, Work};
use super::super::math::Vec3;
use super::super::search::BarrierSearch;
use super::super::units::DEFAULT_RADIUS;
use super::graph::{Swbf2Graph, NO_TABLE, TABLE_COUNT, UNUSED_SLOT};
use super::Swbf2Nav;

/// Barrier tests for each of an arc's two searches, checked between expansions.
const SEARCH_CAP: f64 = 4096.0;

/// Whether a finished search from `a` to `b` for a soldier's body found no way. One that ran out of tests or room, or
/// starts inside a barrier, proves nothing.
fn no_way(barriers: &mut BarrierSet, search: &mut BarrierSearch, a: Vec3, b: Vec3, mask: u32) -> bool {
    if !barriers.point_clear(a, DEFAULT_RADIUS, mask).0 || !search.begin_local(barriers, a, b, DEFAULT_RADIUS, mask) {
        return false;
    }
    let overflows = search.overflows;
    search.step(barriers, &mut Work { count: 0.0, cap: SEARCH_CAP });
    search.finished && !search.success && !search.full() && search.overflows == overflows
}

impl Swbf2Graph {
    /// Leave arc `index` out of the routes for `mask`. Refused when its hubs have no other way between them.
    fn shut_arc(&mut self, index: usize, mask: u32) -> bool {
        let table = self.table(mask);
        if table == NO_TABLE {
            return false;
        }
        let (start, end, one_way) = {
            let arc = &mut self.arcs[index];
            arc.shut |= mask;
            (arc.start, arc.end, arc.one_way())
        };
        self.rebuild_table(table as usize);
        let joined = self.hub_route_distance(start, end, mask, false).reachable
            && (one_way || self.hub_route_distance(end, start, mask, false).reachable);
        if !joined {
            self.arcs[index].shut &= !mask;
            self.rebuild_table(table as usize);
            return false;
        }
        self.find_past_shut(table as usize);
        true
    }

    /// Mark where the authored weights can lead over a shut arc. The shortest route replaces them there, up to the
    /// first hub whose weights keep clear of it: a walker is never led back and forth between the two.
    fn find_past_shut(&mut self, table: usize) {
        let (n, mask) = (self.hubs.len(), 1u32 << table);
        self.past_shut.resize(n * TABLE_COUNT * n, false);
        for to in 0..n {
            let mut again = true;
            while again {
                again = false;
                for from in 0..n {
                    let cell = (from * TABLE_COUNT + table) * n + to;
                    if from == to || self.past_shut[cell] {
                        continue;
                    }
                    let leads = self.words[cell].to_le_bytes().into_iter().take_while(|&byte| byte != 0).any(|byte| {
                        let slot = self.hubs[from].slots[usize::from(byte & 7)];
                        byte >> 3 != 0 && slot != UNUSED_SLOT && self.arcs.get(usize::from(slot)).is_some_and(|arc| {
                            let next = arc.other_end(from);
                            arc.shut & mask != 0
                                || next != to && self.past_shut[(next * TABLE_COUNT + table) * n + to]
                        })
                    });
                    self.past_shut[cell] = leads;
                    again |= leads;
                }
            }
        }
    }

    /// Bring every shut arc back into the routes.
    fn open_shut_arcs(&mut self) {
        if self.past_shut.is_empty() {
            return;
        }
        self.past_shut.clear();
        let mut masks = 0;
        for arc in &mut self.arcs {
            masks |= std::mem::take(&mut arc.shut);
        }
        for table in (0..TABLE_COUNT).filter(|table| masks & (1 << table) != 0) {
            self.rebuild_table(table);
        }
    }
}

impl Swbf2Nav {
    /// Leave arc `index` out of the routes if barriers shut it for a soldier's body from both ends and the graph has
    /// another way. `true` only when this call did so: the walker plans again.
    pub(super) fn shuts_arc(&mut self, barriers: &mut BarrierSet, index: usize, mask: u32) -> bool {
        let Some(graph) = self.graph.as_mut() else { return false };
        // A walk to the nearest arc's endpoint carries no movement flags.
        // The arc itself may be a jump over the barrier.
        let arc = &graph.arcs[index];
        if arc.jump() || arc.jet_jump() {
            return false;
        }
        let Some(asked) = self.shut_asked.get_mut(index).filter(|asked| **asked & mask == 0) else { return false };
        *asked |= mask;
        let (a, b) = (graph.hubs[arc.start].pos(), graph.hubs[arc.end].pos());
        no_way(barriers, &mut self.shut_search, a, b, mask)
            && no_way(barriers, &mut self.shut_search, b, a, mask)
            && graph.shut_arc(index, mask)
    }

    /// The mission switched a barrier or an arc: ask again about every arc.
    pub(in crate::ai) fn forget_shut_arcs(&mut self) {
        self.shut_asked.fill(0);
        if let Some(graph) = self.graph.as_mut() {
            graph.open_shut_arcs();
        }
    }
}
