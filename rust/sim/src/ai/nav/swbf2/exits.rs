//! A long Enhanced post walk may need more than one tick to find the way out of a hub.
//! Keep the oldest search, and only the requested arc on each later walk.

use super::super::barriers::{BarrierSet, Work};
use super::super::math::Vec3;
use super::super::search::BarrierSearch;
use super::goto::EXIT_WORK_PER_TICK;
use crate::ai::line::Line;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Exit {
    Ordinary,
    Waiting,
    Checking {
        node: usize,
        at: Vec3,
        landing: bool,
    },
    Guarded,
    Blocked,
}

#[derive(Clone, Debug)]
pub(in crate::ai::nav) struct Exits {
    line: Line<usize, ()>,
    owner: Option<usize>,
    resume_left: f64,
    saved: BarrierSearch,
}

impl Exits {
    pub(super) fn new() -> Self {
        let mut saved = BarrierSearch::new(Some(128.), Some(128.));
        saved.reserve();
        Self {
            line: Line::with_capacity(256),
            owner: None,
            resume_left: EXIT_WORK_PER_TICK / 2.,
            saved,
        }
    }

    pub(in crate::ai::nav) fn reserve_local(&mut self, barriers: usize) {
        self.saved.reserve_local(barriers);
    }

    pub(super) fn reserve_controls(&mut self, capacity: usize) {
        if self.line.capacity() < capacity && self.line.is_empty() {
            self.line = Line::with_capacity(capacity);
        }
    }

    pub(super) fn begin_tick(&mut self, tick: u32, work: &mut Work) {
        self.line.forget_unasked(f64::from(tick), 2.);
        if self.owner != self.line.first().map(|w| w.who) {
            self.owner = None;
        }
        // A waiting head gets half even when a first leg runs before it.
        // Conversely, the early resume pass leaves half for new orders.
        self.resume_left = EXIT_WORK_PER_TICK / 2.;
        work.count = 0.;
        work.cap = if self.line.is_empty() { EXIT_WORK_PER_TICK } else { self.resume_left };
    }

    pub(in crate::ai::nav) fn forget(&mut self, control: usize) {
        self.line.take(control);
        if self.owner == Some(control) {
            self.owner = None;
        }
    }

    pub(super) fn age(&self, control: usize) -> Option<(u32, u32)> {
        let entry = self.line.get(control)?;
        Some((v8math::to_uint32(entry.since), entry.turn))
    }

    pub(super) fn turn(&mut self, control: usize, tick: u32) -> bool {
        self.line.ask(control, f64::from(tick), ());
        self.line.first().is_some_and(|w| w.who == control)
    }

    /// The initial call already has the local search in `search`. Only its owner
    /// can resume it. Other waiters start once, when they reach the front.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish(
        &mut self,
        control: usize,
        tick: u32,
        waiting: bool,
        resuming: bool,
        search: &mut BarrierSearch,
        barriers: &mut BarrierSet,
        work: &mut Work,
        from: Vec3,
        to: Vec3,
        radius: f64,
        mask: u32,
    ) -> bool {
        if !self.turn(control, tick) {
            return false;
        }
        if self.owner == Some(control) {
            std::mem::swap(search, &mut self.saved);
        } else if waiting {
            search.begin_local(barriers, from, to, radius, mask);
        }
        let before = work.count;
        work.cap = if resuming {
            v8math::min(EXIT_WORK_PER_TICK, before + self.resume_left)
        } else {
            EXIT_WORK_PER_TICK
        };
        if !search.finished {
            search.step(barriers, work);
        }
        if resuming {
            self.resume_left -= work.count - before;
        }
        work.cap = EXIT_WORK_PER_TICK;
        if search.finished {
            // A completed path keeps its place until the last floor and wall check.
            self.owner = None;
            true
        } else {
            std::mem::swap(search, &mut self.saved);
            self.owner = Some(control);
            false
        }
    }
}
