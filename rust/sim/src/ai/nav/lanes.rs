//! Lanes to a command post for the Enhanced AI of both games: the way soldiers walk to it now, the
//! cheapest way that keeps clear of the places where they were stopped, and where to gather when there is none.
//!
//! One survey runs two searches back from the post, so every soldier's own way is read from the same result.
//! It reads the map's planning graph only. The places come from the caller, who knows what the team saw.

use super::graph::NavGraph;
use super::math::Vec3;
use super::swbf2::graph::Swbf2Graph;
use crate::ai::owned::scratch::Inline;

/// How near (metres) a way may pass to a place where soldiers were stopped.
const CLEARANCE: f64 = 10.0;
/// Two floors of a 2004 map: a place on one does not close a way on the other. (A 2005 graph is flat.)
const FLOOR: f64 = 5.0;
/// The longest leg given to the walkers. The 2004 game plans a walk under 50 m on the spot, not by its route tables.
const LEG: f64 = 40.0;
/// The steepest leg: a 2004 walk that ends more than 8 m higher or lower goes by the route tables.
const RISE: f64 = 7.0;
/// A teammate already on a link, in metres of walking.
const CROWD: f64 = 4.0;
/// How near a link (metres) a teammate walks along it.
const ALONG: f64 = 6.0;
const NONE: u32 = u32::MAX;

/// The most points of one way. A longer one is no flank.
pub const STEPS: usize = 48;

/// A point to walk to, and how near counts as there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    pub at: Vec3,
    pub reach: f64,
}

/// A way to the post that keeps clear of the places.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lane {
    /// Its cost in metres, with what teammates on it add.
    pub cost: f64,
    /// The way the soldier walks when nobody sends him another.
    pub usual: f64,
    /// Whether that usual way passes one of the places.
    pub stopped: bool,
    pub steps: Inline<Step, STEPS>,
}

/// The planning graph of either game.
#[derive(Clone, Copy)]
pub enum Graph<'a> {
    Swbf1(&'a NavGraph),
    Swbf2(&'a Swbf2Graph),
}

impl Graph<'_> {
    fn hubs(self) -> usize {
        match self {
            Self::Swbf1(g) => g.hubs.len(),
            Self::Swbf2(g) => g.hubs.len(),
        }
    }
    fn arcs(self) -> usize {
        match self {
            Self::Swbf1(g) => g.arcs.len(),
            Self::Swbf2(g) => g.arcs.len(),
        }
    }
    fn hub(self, hub: usize) -> (Vec3, f64) {
        match self {
            Self::Swbf1(g) => (g.hubs[hub].pos(), g.hubs[hub].radius),
            Self::Swbf2(g) => (g.hubs[hub].pos(), g.hubs[hub].radius),
        }
    }
    fn ends(self, arc: usize) -> [usize; 2] {
        match self {
            Self::Swbf1(g) => [g.arcs[arc].a, g.arcs[arc].b],
            Self::Swbf2(g) => [g.arcs[arc].start, g.arcs[arc].end],
        }
    }
    /// Whether the graph has a hub at both ends of the link (a damaged 2005 graph keeps dangling ones).
    fn joined(self, arc: usize) -> bool {
        self.ends(arc).into_iter().all(|hub| hub < self.hubs())
    }
    /// Whether a walker without a jet pack can take the link out of `from`.
    fn walks(self, arc: usize, from: usize, mask: u32) -> bool {
        match self {
            Self::Swbf1(g) => g.arcs[arc].mask & mask != 0,
            Self::Swbf2(g) => g.arc_traversable(arc, from, mask, false),
        }
    }
    fn leaps(self, arc: usize) -> bool {
        match self {
            Self::Swbf1(_) => false,
            Self::Swbf2(g) => g.arcs[arc].jump(),
        }
    }
    /// The hubs a walk from, or to, a point goes by.
    fn attach(self, point: Vec3, mask: u32, leaving: bool) -> [Option<usize>; 2] {
        match self {
            Self::Swbf1(g) if g.table(mask) < 0 => [None; 2],
            Self::Swbf1(g) => g.walk_ends(point, mask).1,
            Self::Swbf2(g) => g.attach_endpoints_2d(point, mask, false, leaving).1,
        }
    }
    /// Whether two heights are on one floor.
    fn level(self, a: f64, b: f64) -> bool {
        matches!(self, Self::Swbf2(_)) || v8math::abs(a - b) < FLOOR
    }

    /// The height the graph gives the floor a point is on. Many 2004 graphs draw a deck far above or below where it
    /// is (Cloud City's upper one 17 m too low), so heights compare on the graph only: of the links about the point
    /// the one nearest to its height is its floor, and with none about, the nearest link.
    pub fn floor(self, p: Vec3) -> f64 {
        let Self::Swbf1(g) = self else { return p.y };
        let (mut about, mut beside) = ((f64::INFINITY, p.y), (f64::INFINITY, p.y));
        for arc in &g.arcs {
            let (a, b) = (g.hubs[arc.a].pos(), g.hubs[arc.b].pos());
            let at = between(a, b, nearest(a, b, p));
            let (gap, rise) = (flat(at, p), v8math::abs(at.y - p.y));
            if gap <= CLEARANCE && rise < about.0 {
                about = (rise, at.y);
            }
            if gap < beside.0 {
                beside = (gap, at.y);
            }
        }
        if about.0.is_finite() { about.1 } else { beside.1 }
    }

    /// The point at the height the graph gives its floor.
    fn grounded(self, p: Vec3) -> Vec3 {
        Vec3::new(p.x, self.floor(p), p.z)
    }
}

fn flat(a: Vec3, b: Vec3) -> f64 {
    v8math::hypot(a.x - b.x, a.z - b.z)
}

fn between(a: Vec3, b: Vec3, t: f64) -> Vec3 {
    Vec3::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t, a.z + (b.z - a.z) * t)
}

/// The point of a segment nearest to `p` on the ground, as a share of its length.
fn nearest(a: Vec3, b: Vec3, p: Vec3) -> f64 {
    let (dx, dz) = (b.x - a.x, b.z - a.z);
    let square = dx * dx + dz * dz;
    if square > 1.0e-8 {
        v8math::max(0.0, v8math::min(1.0, ((p.x - a.x) * dx + (p.z - a.z) * dz) / square))
    } else {
        0.0
    }
}

/// The distances to the goal, and each hub's next link toward it.
#[derive(Clone, Debug, Default)]
struct Tree {
    cost: Vec<f64>,
    arc: Vec<u32>,
}

/// What the caller's team knows.
#[derive(Clone, Copy)]
pub struct Survey<'a> {
    /// Where the walks end, inside the post.
    pub goal: Vec3,
    /// The places where soldiers on their way were stopped or fell.
    pub places: &'a [Vec3],
    /// Teammates on their way.
    pub friends: &'a [Vec3],
    pub mask: u32,
}

/// The searches' storage, reserved for the map's graph at the start of a battle.
#[derive(Clone, Debug, Default)]
pub struct Lanes {
    offsets: Vec<u32>,
    links: Vec<u32>,
    /// What each link adds to its length; infinite where a place closes it.
    extra: Vec<f64>,
    usual: Tree,
    clear: Tree,
    heap: Vec<(f64, u32)>,
    places: Inline<(Vec3, f64), 16>,
    goal: Vec3,
    mask: u32,
    surveyed: bool,
}

impl Lanes {
    pub fn new(graph: Graph<'_>) -> Self {
        let (hubs, arcs) = (graph.hubs(), graph.arcs());
        let mut offsets = vec![0u32; hubs + 1];
        for arc in (0..arcs).filter(|&arc| graph.joined(arc)) {
            for hub in graph.ends(arc) {
                offsets[hub + 1] += 1;
            }
        }
        for hub in 0..hubs {
            offsets[hub + 1] += offsets[hub];
        }
        let mut next = offsets.clone();
        let mut links = vec![0u32; offsets[hubs] as usize];
        for arc in (0..arcs).filter(|&arc| graph.joined(arc)) {
            for hub in graph.ends(arc) {
                links[next[hub] as usize] = arc as u32;
                next[hub] += 1;
            }
        }
        let tree = || Tree { cost: vec![f64::INFINITY; hubs], arc: vec![NONE; hubs] };
        // A settled hub offers each of its links once, and the goal adds two.
        let heap = Vec::with_capacity(links.len() + 2);
        Self { offsets, links, extra: vec![0.0; arcs], usual: tree(), clear: tree(), heap, ..Self::default() }
    }

    /// Whether a straight walk keeps clear of every place.
    fn passes(&self, graph: Graph<'_>, a: Vec3, b: Vec3) -> bool {
        self.places.iter().all(|&(place, clearance)| {
            let at = between(a, b, nearest(a, b, place));
            !graph.level(at.y, place.y) || flat(at, place) >= clearance
        })
    }

    /// Whether a soldier at `a` can walk to `b`: one who stands near a place may walk away from it.
    fn leaves(&self, graph: Graph<'_>, a: Vec3, b: Vec3) -> bool {
        self.places.iter().all(|&(place, clearance)| {
            let t = nearest(a, b, place);
            let at = between(a, b, t);
            t <= 0.0 || !graph.level(at.y, place.y) || flat(at, place) >= clearance
        })
    }

    /// Search back from the goal. False when the graph does not know it.
    pub fn survey(&mut self, graph: Graph<'_>, survey: &Survey<'_>) -> bool {
        self.surveyed = false;
        if self.extra.len() != graph.arcs() || self.usual.cost.len() != graph.hubs() {
            return false;
        }
        let ends = graph.attach(survey.goal, survey.mask, false);
        if ends == [None; 2] {
            return false;
        }
        (self.goal, self.mask) = (graph.grounded(survey.goal), survey.mask);
        self.places.clear();
        for &place in survey.places.iter().take(16) {
            // A place at the post's own doorstep closes that doorstep, not the post.
            let clearance = v8math::min(CLEARANCE, flat(place, survey.goal) * 0.75);
            self.places.push((graph.grounded(place), clearance));
        }
        let friends: Inline<Vec3, 32> = survey.friends.iter().take(32).map(|&p| graph.grounded(p)).collect();
        for arc in 0..graph.arcs() {
            if !graph.joined(arc) {
                continue;
            }
            let [a, b] = graph.ends(arc).map(|hub| graph.hub(hub).0);
            self.extra[arc] = if self.passes(graph, a, b) {
                let along = |p: &&Vec3| {
                    let at = between(a, b, nearest(a, b, **p));
                    graph.level(at.y, p.y) && flat(at, **p) < ALONG
                };
                friends.iter().filter(along).count() as f64 * CROWD
            } else {
                f64::INFINITY
            };
        }
        self.search(graph, ends, false);
        self.search(graph, ends, true);
        self.surveyed = true;
        true
    }

    fn search(&mut self, graph: Graph<'_>, ends: [Option<usize>; 2], clear: bool) {
        let mut tree = std::mem::take(if clear { &mut self.clear } else { &mut self.usual });
        tree.cost.fill(f64::INFINITY);
        tree.arc.fill(NONE);
        self.heap.clear();
        for hub in ends.into_iter().flatten() {
            let at = graph.hub(hub).0;
            if clear && !self.passes(graph, at, self.goal) {
                continue;
            }
            tree.cost[hub] = flat(at, self.goal);
            self.push(tree.cost[hub], hub as u32);
        }
        while let Some((cost, hub)) = self.pop() {
            let hub = hub as usize;
            if cost > tree.cost[hub] {
                continue;
            }
            for link in self.offsets[hub]..self.offsets[hub + 1] {
                let arc = self.links[link as usize] as usize;
                let [a, b] = graph.ends(arc);
                let from = if a == hub { b } else { a };
                // The search runs backward: the link must lead from the other hub to this one.
                if !graph.walks(arc, from, self.mask) {
                    continue;
                }
                let extra = if clear { self.extra[arc] } else { 0.0 };
                let next = cost + flat(graph.hub(from).0, graph.hub(hub).0) + extra;
                if next < tree.cost[from] {
                    tree.cost[from] = next;
                    tree.arc[from] = arc as u32;
                    self.push(next, from as u32);
                }
            }
        }
        *(if clear { &mut self.clear } else { &mut self.usual }) = tree;
    }

    /// The hub a walk from `from` goes to first, and the whole walk's cost.
    fn first(&self, graph: Graph<'_>, from: Vec3, clear: bool) -> Option<(usize, f64)> {
        let tree = if clear { &self.clear } else { &self.usual };
        let mut best: Option<(usize, f64)> = None;
        let ground = if clear { graph.grounded(from) } else { from };
        for hub in graph.attach(from, self.mask, true).into_iter().flatten() {
            let at = graph.hub(hub).0;
            let cost = flat(from, at) + tree.cost[hub];
            if cost.is_finite() && best.is_none_or(|(_, least)| cost < least) && (!clear || self.leaves(graph, ground, at)) {
                best = Some((hub, cost));
            }
        }
        best
    }

    /// The way from `from` that keeps clear of the places, or None when the graph has none.
    pub fn lane(&self, graph: Graph<'_>, from: Vec3) -> Option<Lane> {
        if !self.surveyed {
            return None;
        }
        let (_, usual) = self.first(graph, from, false)?;
        let (mut hub, cost) = self.first(graph, from, true)?;
        let mut lane = Lane { cost, usual, stopped: self.meets(graph, from).is_some(), ..Lane::default() };
        let step = |hub: usize| {
            let (at, radius) = graph.hub(hub);
            Step { at, reach: v8math::max(2.0, v8math::min(5.0, radius * 0.6)) }
        };
        lane.steps.push(step(hub));
        while self.clear.arc[hub] != NONE {
            let arc = self.clear.arc[hub] as usize;
            let [a, b] = graph.ends(arc);
            let next = if a == hub { b } else { a };
            let (from, to) = (step(hub), step(next));
            let mut legs = v8math::max(v8math::ceil(flat(from.at, to.at) / LEG), v8math::ceil(v8math::abs(to.at.y - from.at.y) / RISE));
            // A 2005 walk between two hubs may draw another link than this one; a point on the link settles it.
            if matches!(graph, Graph::Swbf2(_)) && flat(from.at, to.at) > 12.0 {
                legs = v8math::max(legs, 2.0);
            }
            let legs = if graph.leaps(arc) { 1 } else { v8math::max(legs, 1.0) as usize };
            if lane.steps.len() + legs > STEPS {
                return None;
            }
            for leg in 1..legs {
                let at = between(from.at, to.at, leg as f64 / legs as f64);
                lane.steps.push(Step { at, reach: 3.0 });
            }
            lane.steps.push(to);
            hub = next;
        }
        Some(lane)
    }

    /// Follow the usual way from `from` until it comes within reach of a place: the points on it, in order, the last
    /// `STEPS` of them on a longer way. None when it keeps clear of every place to its end.
    fn meets(&self, graph: Graph<'_>, from: Vec3) -> Option<Inline<Vec3, STEPS>> {
        let (mut hub, _) = self.first(graph, from, false)?;
        let mut way = Inline::<Vec3, STEPS>::default();
        let add = |way: &mut Inline<Vec3, STEPS>, point: Vec3| {
            if way.len() == STEPS {
                way.remove(0);
            }
            way.push(point);
        };
        let mut at = graph.grounded(from);
        add(&mut way, at);
        // He may walk away from a place he stands at, on this way as on one round it.
        let mut clear = self.leaves(graph, at, graph.hub(hub).0);
        loop {
            let next = graph.hub(hub).0;
            add(&mut way, next);
            if !clear {
                return Some(way);
            }
            at = next;
            if self.usual.arc[hub] == NONE {
                break;
            }
            let [a, b] = graph.ends(self.usual.arc[hub] as usize);
            hub = if a == hub { b } else { a };
            clear = self.passes(graph, at, graph.hub(hub).0);
        }
        if self.passes(graph, at, self.goal) {
            return None;
        }
        add(&mut way, self.goal);
        Some(way)
    }

    /// Where the usual way from `from` is still `back` metres short of the first place it meets; `from` itself when
    /// the soldier is nearer than that. None when his way meets none.
    pub fn rally(&self, graph: Graph<'_>, from: Vec3, back: f64) -> Option<Vec3> {
        if !self.surveyed {
            return None;
        }
        let way = self.meets(graph, from)?;
        let (a, b) = (way[way.len() - 2], way[way.len() - 1]);
        // Where the last leg comes nearest to the place that closes it.
        let mut stop = 1.0;
        for &(place, clearance) in &self.places {
            let t = nearest(a, b, place);
            let at = between(a, b, t);
            if graph.level(at.y, place.y) && flat(at, place) < clearance && t < stop {
                stop = t;
            }
        }
        let mut left = back;
        let mut to = between(a, b, stop);
        for &point in way[..way.len() - 1].iter().rev() {
            let length = flat(point, to);
            if length >= left && length > 0.0 {
                return Some(between(to, point, left / length));
            }
            left -= length;
            to = point;
        }
        Some(way[0])
    }

    fn push(&mut self, cost: f64, hub: u32) {
        assert!(self.heap.len() < self.heap.capacity(), "lane search exceeds its reservation");
        let mut i = self.heap.len();
        self.heap.push((cost, hub));
        while i > 0 && self.heap[i] < self.heap[(i - 1) / 2] {
            self.heap.swap(i, (i - 1) / 2);
            i = (i - 1) / 2;
        }
    }

    fn pop(&mut self) -> Option<(f64, u32)> {
        if self.heap.is_empty() {
            return None;
        }
        let top = self.heap.swap_remove(0);
        let mut i = 0;
        loop {
            let mut least = i;
            for child in [2 * i + 1, 2 * i + 2] {
                if child < self.heap.len() && self.heap[child] < self.heap[least] {
                    least = child;
                }
            }
            if least == i {
                return Some(top);
            }
            self.heap.swap(i, least);
            i = least;
        }
    }
}

/// Invented planning graphs of both games over the same hubs and links.
#[cfg(test)]
pub(crate) mod fixture {
    use super::super::graph::{ArcRecord, GraphRecord, HubRecord, NavGraph};
    use super::super::swbf2::graph::{Swbf2ArcInput, Swbf2Graph, Swbf2HubInput, ARC_ONE_WAY};

    /// A 2004 graph whose route tables lead by the shortest way.
    pub(crate) fn released(hubs: &[[f64; 3]], links: &[(usize, usize)], radius: f64) -> NavGraph {
        let n = hubs.len();
        let mut slots = vec![vec![255.0; 8]; n];
        let length = |(a, b): (usize, usize)| v8math::hypot(hubs[a][0] - hubs[b][0], hubs[a][2] - hubs[b][2]);
        let mut far = vec![vec![f64::INFINITY; n]; n];
        for (arc, &(a, b)) in links.iter().enumerate() {
            for hub in [a, b] {
                *slots[hub].iter_mut().find(|slot| **slot == 255.0).unwrap() = arc as f64;
            }
            (far[a][b], far[b][a]) = (length((a, b)), length((a, b)));
        }
        for via in 0..n {
            far[via][via] = 0.0;
            for a in 0..n {
                for b in 0..n {
                    far[a][b] = v8math::min(far[a][b], far[a][via] + far[via][b]);
                }
            }
        }
        let mut words = vec![0u32; n * n];
        for from in 0..n {
            for to in (0..n).filter(|&to| to != from && far[from][to].is_finite()) {
                let by = |slot: &usize| {
                    let link = links[slots[from][*slot] as usize];
                    length(link) + far[if link.0 == from { link.1 } else { link.0 }][to]
                };
                let used = (0..8).filter(|&slot| slots[from][slot] != 255.0);
                words[from * n + to] = used.min_by(|a, b| by(a).total_cmp(&by(b))).unwrap() as u32 | 31 << 3;
            }
        }
        let record = GraphRecord {
            info: [n as f64, links.len() as f64],
            hubs: (0..n).map(|i| HubRecord { name: None, position: hubs[i], radius, arcs: slots[i].clone() }).collect(),
            arcs: links.iter().map(|&(a, b)| ArcRecord { name: None, hubs: [a as f64, b as f64], mask: 1.0 }).collect(),
            tables: Some(1.0),
        };
        NavGraph::new(&record, words).unwrap()
    }

    pub(crate) fn sequel(hubs: &[[f64; 3]], links: &[(usize, usize)], radius: f64, one_way: &[usize]) -> Swbf2Graph {
        let hubs: Vec<_> = hubs.iter().enumerate().map(|(i, &position)| Swbf2HubInput {
            name: None, position, radius,
            slots: links.iter().enumerate().filter(|(_, l)| l.0 == i || l.1 == i).map(|(arc, _)| arc as f64).collect(),
            weight_counts: Default::default(), weights: Vec::new(),
        }).collect();
        let arcs: Vec<_> = links.iter().enumerate().map(|(i, &(a, b))| Swbf2ArcInput {
            name: Some(format!("link{i}")), start: a as f64, end: b as f64, filter_flags: 31,
            type_flags: if one_way.contains(&i) { ARC_ONE_WAY } else { 0 },
        }).collect();
        Swbf2Graph::new(5, &hubs, &arcs, None)
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{released, sequel};
    use super::*;

    /// A post at the end of a straight lane (hubs 0 to 3, along x) with a way round by z = 40 (4 and 5).
    const HUBS: [[f64; 3]; 6] =
        [[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [60.0, 0.0, 0.0], [90.0, 0.0, 0.0], [30.0, 0.0, 40.0], [90.0, 0.0, 40.0]];
    const LINKS: [(usize, usize); 6] = [(0, 1), (1, 2), (2, 3), (0, 4), (4, 5), (5, 3)];
    const POST: Vec3 = Vec3 { x: 92.0, y: 0.0, z: 0.0 };
    const DOOR: Vec3 = Vec3 { x: 62.0, y: 0.0, z: 1.0 };

    fn at(x: f64, z: f64) -> Vec3 { Vec3::new(x, 0.0, z) }

    fn surveyed(graph: Graph<'_>, places: &[Vec3], friends: &[Vec3]) -> Lanes {
        let mut lanes = Lanes::new(graph);
        assert!(lanes.survey(graph, &Survey { goal: POST, places, friends, mask: 1 }));
        lanes
    }

    fn both(check: impl Fn(Graph<'_>)) {
        check(Graph::Swbf1(&released(&HUBS, &LINKS, 5.0)));
        check(Graph::Swbf2(&sequel(&HUBS, &LINKS, 5.0, &[])));
    }

    #[test]
    fn a_stopped_lane_sends_the_soldier_round_by_the_other_one() {
        both(|graph| {
            let lanes = surveyed(graph, &[DOOR], &[]);
            let lane = lanes.lane(graph, at(1.0, 0.0)).unwrap();
            assert!(lane.stopped);
            assert_eq!((lane.usual, lane.cost), (93.0, 1.0 + 50.0 + 60.0 + 40.0 + 2.0));
            assert_eq!(lane.steps.first().unwrap().at, at(0.0, 0.0));
            assert_eq!(lane.steps.last().unwrap().at, at(90.0, 0.0));
            for hub in [4, 5] {
                assert!(lane.steps.iter().any(|s| s.at == at(HUBS[hub][0], HUBS[hub][2])), "by hub {hub}");
            }
            for pair in lane.steps.windows(2) {
                assert!(flat(pair[0].at, pair[1].at) <= LEG);
                assert!(lanes.passes(graph, pair[0].at, pair[1].at));
            }
        });
    }

    #[test]
    fn without_a_stopped_place_the_way_is_the_usual_one() {
        both(|graph| {
            let lane = surveyed(graph, &[], &[]).lane(graph, at(1.0, 0.0)).unwrap();
            assert!(!lane.stopped);
            assert_eq!(lane.cost, lane.usual);
            assert!(lane.steps.iter().all(|s| s.at.z == 0.0));
        });
    }

    #[test]
    fn with_both_ways_stopped_there_is_no_lane_and_the_rally_lies_short_of_the_door() {
        both(|graph| {
            let lanes = surveyed(graph, &[DOOR, at(60.0, 40.0)], &[]);
            assert_eq!(lanes.lane(graph, at(1.0, 0.0)), None);
            let rally = lanes.rally(graph, at(1.0, 0.0), 25.0).unwrap();
            assert!((25.0..=37.0).contains(&flat(rally, DOOR)) && rally.x < DOOR.x, "{rally:?}");
            // One who is nearer than the rally stays where he is.
            assert_eq!(lanes.rally(graph, at(45.0, 0.0), 25.0), Some(at(45.0, 0.0)));
        });
    }

    #[test]
    fn a_soldier_past_the_door_is_not_sent_back_and_one_whose_way_is_clear_keeps_it() {
        both(|graph| {
            let lanes = surveyed(graph, &[DOOR], &[]);
            assert!(!lanes.lane(graph, at(90.0, 1.0)).unwrap().stopped);
            let round = lanes.lane(graph, at(60.0, 40.0)).unwrap();
            assert!(!round.stopped);
            assert_eq!(round.cost, round.usual);
        });
    }

    #[test]
    fn a_soldier_just_past_the_held_place_goes_on_and_is_not_on_a_way_round() {
        both(|graph| {
            let lanes = surveyed(graph, &[DOOR], &[]);
            let lane = lanes.lane(graph, at(68.0, 0.0)).unwrap();
            assert!(!lane.stopped, "the place is behind him");
            assert_eq!((lane.cost, lane.usual), (22.0 + 2.0, 22.0 + 2.0));
            assert_eq!(lanes.rally(graph, at(68.0, 0.0), 25.0), None);
            // One before it who stands at the hub there has it ahead of him, and no other way.
            assert_eq!(lanes.lane(graph, at(56.0, 0.0)), None);
            assert_eq!(lanes.rally(graph, at(56.0, 0.0), 25.0), Some(at(56.0, 0.0)));
        });
    }

    #[test]
    fn a_soldier_at_the_held_place_can_turn_back_from_it_but_not_walk_through_it() {
        both(|graph| {
            let lanes = surveyed(graph, &[DOOR], &[]);
            let lane = lanes.lane(graph, at(55.0, 0.0)).unwrap();
            assert!(lane.stopped);
            assert_eq!((lane.steps[0].at, lane.cost), (at(30.0, 0.0), 25.0 + 30.0 + 50.0 + 60.0 + 40.0 + 2.0));
            assert!(!lanes.leaves(graph, at(55.0, 0.0), at(90.0, 0.0)));
        });
    }

    #[test]
    fn teammates_on_a_way_make_it_dearer() {
        both(|graph| {
            let alone = surveyed(graph, &[DOOR], &[]).lane(graph, at(1.0, 0.0)).unwrap();
            let shared = surveyed(graph, &[DOOR], &[at(60.0, 40.0), at(70.0, 41.0)]).lane(graph, at(1.0, 0.0)).unwrap();
            assert_eq!(shared.cost - alone.cost, 2.0 * CROWD);
            assert_eq!(shared.usual, alone.usual);
        });
    }

    #[test]
    fn a_door_beside_the_post_does_not_close_the_post() {
        both(|graph| {
            let lanes = surveyed(graph, &[at(84.0, 0.0)], &[]);
            assert!(lanes.lane(graph, at(1.0, 0.0)).unwrap().steps.iter().any(|s| s.at == at(90.0, 40.0)));
        });
    }

    #[test]
    fn a_one_way_or_blocked_2005_link_is_no_flank() {
        // Link 4 leads from hub 4 to hub 5 only: a soldier at 5 cannot take it back.
        let mut graph = sequel(&HUBS, &LINKS, 5.0, &[4]);
        assert!(surveyed(Graph::Swbf2(&graph), &[DOOR], &[]).lane(Graph::Swbf2(&graph), at(1.0, 0.0)).is_some());
        let backward = sequel(&HUBS, &[(0, 1), (1, 2), (2, 3), (0, 4), (5, 4), (5, 3)], 5.0, &[4]);
        assert_eq!(surveyed(Graph::Swbf2(&backward), &[DOOR], &[]).lane(Graph::Swbf2(&backward), at(1.0, 0.0)), None);
        assert!(graph.set_arcs_blocked("link4", true));
        assert_eq!(surveyed(Graph::Swbf2(&graph), &[DOOR], &[]).lane(Graph::Swbf2(&graph), at(1.0, 0.0)), None);
    }

    #[test]
    fn a_2004_place_on_another_floor_closes_nothing_and_a_steep_link_is_cut_into_legs() {
        let mut hubs = HUBS.to_vec();
        hubs[4][1] = 20.0;
        hubs[5][1] = 20.0;
        // A yard under the upper way.
        hubs.extend([[50.0, 0.0, 40.0], [70.0, 0.0, 40.0]]);
        let mut links = LINKS.to_vec();
        links.push((6, 7));
        let graph = released(&hubs, &links, 5.0);
        let graph = Graph::Swbf1(&graph);
        let lanes = surveyed(graph, &[DOOR, at(60.0, 40.0)], &[]);
        let lane = lanes.lane(graph, at(1.0, 0.0)).unwrap();
        for pair in lane.steps.windows(2) {
            assert!(v8math::abs(pair[0].at.y - pair[1].at.y) <= RISE);
        }
    }

    #[test]
    fn a_deck_the_2004_graph_draws_too_low_is_still_held_where_soldiers_were_stopped() {
        // The soldiers and the post stand 17 m above the hubs, as on Cloud City's upper deck.
        let graph = released(&HUBS, &LINKS, 5.0);
        let graph = Graph::Swbf1(&graph);
        let up = |p: Vec3| Vec3::new(p.x, 17.0, p.z);
        let survey = |places: &[Vec3]| {
            let mut lanes = Lanes::new(graph);
            assert!(lanes.survey(graph, &Survey { goal: up(POST), places, friends: &[], mask: 1 }));
            lanes
        };
        assert_eq!(graph.floor(up(DOOR)), 0.0);
        let lane = survey(&[up(DOOR)]).lane(graph, up(at(1.0, 0.0))).unwrap();
        assert!(lane.stopped);
        assert!(lane.steps.iter().any(|s| s.at == at(90.0, 40.0)), "round by the other way");
        let held = survey(&[up(DOOR), up(at(60.0, 40.0))]);
        assert_eq!(held.lane(graph, up(at(1.0, 0.0))), None);
        assert!(held.rally(graph, up(at(1.0, 0.0)), 25.0).is_some_and(|rally| flat(rally, DOOR) >= 25.0));
        // A place at the post's own doorstep closes that doorstep.
        assert!(survey(&[up(at(84.0, 0.0))]).lane(graph, up(at(1.0, 0.0))).unwrap().stopped);
    }

    #[test]
    fn a_long_clear_way_is_not_held_and_a_place_far_along_it_is_still_found() {
        let each = |hubs: usize, check: &dyn Fn(Graph<'_>)| {
            let links: Vec<(usize, usize)> = (1..hubs).map(|i| (i - 1, i)).collect();
            let hubs: Vec<[f64; 3]> = (0..hubs).map(|i| [i as f64 * 10.0, 0.0, 0.0]).collect();
            check(Graph::Swbf1(&released(&hubs, &links, 4.0)));
            check(Graph::Swbf2(&sequel(&hubs, &links, 4.0, &[])));
        };
        let survey = |graph: Graph<'_>, goal: f64, places: &[Vec3]| {
            let mut lanes = Lanes::new(graph);
            assert!(lanes.survey(graph, &Survey { goal: at(goal, 0.0), places, friends: &[], mask: 1 }));
            lanes
        };
        // The danger lies well off the way.
        for hubs in [46, 47, 48] {
            each(hubs, &|graph| {
                let lanes = survey(graph, (hubs - 1) as f64 * 10.0, &[at(200.0, 60.0)]);
                let lane = lanes.lane(graph, at(0.0, 0.0)).unwrap();
                assert!(!lane.stopped, "{hubs} hubs");
                assert_eq!((lane.cost, lane.steps.len()), (lane.usual, hubs));
                assert_eq!(lanes.rally(graph, at(0.0, 0.0), 25.0), None);
            });
        }
        // Longer than the record: clear, or held near its end.
        each(60, &|graph| {
            assert_eq!(survey(graph, 590.0, &[at(200.0, 60.0)]).rally(graph, at(0.0, 0.0), 25.0), None);
            assert_eq!(survey(graph, 590.0, &[at(550.0, 0.0)]).rally(graph, at(0.0, 0.0), 25.0), Some(at(525.0, 0.0)));
        });
    }

    #[test]
    fn a_way_too_long_for_its_record_is_no_flank() {
        let hubs: Vec<[f64; 3]> = (0..60).map(|i| [f64::from(i) * 10.0, 0.0, 0.0]).collect();
        let links: Vec<(usize, usize)> = (0..59).map(|i| (i, i + 1)).collect();
        let graph = released(&hubs, &links, 5.0);
        let graph = Graph::Swbf1(&graph);
        let mut lanes = Lanes::new(graph);
        assert!(lanes.survey(graph, &Survey { goal: at(590.0, 0.0), places: &[], friends: &[], mask: 1 }));
        assert_eq!(lanes.lane(graph, at(0.0, 0.0)), None);
        assert!(lanes.lane(graph, at(300.0, 0.0)).is_some());
    }
}
