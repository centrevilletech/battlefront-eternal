//! Whether a soldier set down at a spawn point can walk off it to the planning graph. A rule of ours for spawn
//! points a mod moved off the graph: a point on a ledge behind a wall (a strip of floor outside a hull, walls on one
//! side and drops on the others) holds a soldier set down there for the rest of the battle, or until he walks off
//! the edge. The search walks the floor round the point in small steps, as a soldier could: it calls the point shut
//! in only when the floor it reaches is a small closed ledge with no planning hub on it. A point it cannot judge (no
//! floor under it, no graph, more floor than a pocket holds, or a room walled all round, whose way out may be a door
//! the static collision shows shut) is never shut in.

use super::{cast, unbudgeted, wall_toward, GROUND_NORMAL};
use crate::{ai::nav::math::Vec3, world::owner::World};

/// The spacing of the search's steps: half a soldier's width, so any gap he fits through is walked.
const STEP: f64 = 0.5;
/// How many steps from the point, each way, the search walks before it calls the floor open (20 m).
const REACH: i32 = 40;
/// How many places the search stands on before it calls the floor open: a pocket that holds a soldier is smaller
/// (256 square metres; the Tantive IV ledge outside a corridor wall is about 130).
const MOST_PLACES: usize = 1024;
/// How far above a place a neighbouring floor is still a step up.
const STEP_UP: f64 = 0.65;
/// How far below a place a neighbouring floor is still a way on: a drop a soldier walks off and lands from (as deep
/// as a straight walk off a ledge is planned, `swbf2::walk::DEEP_DROP_LIMIT`).
const DROP_DOWN: f64 = crate::ai::nav::swbf2::walk::DEEP_DROP_LIMIT;
/// A closed pocket is a ledge when at least one place in this many round its border is the floor's edge rather than a
/// wall (the Tantive IV ledge: about half). A room walled all round (Jabba's palace's side rooms, shut by doors the
/// static collision cannot see open) has a few at most.
const LEDGE_SHARE: usize = 4;

/// Why the search could not stand on a place next to one it stood on.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Border {
    None,
    Edge,
    Wall,
}

/// What a soldier finds under a place, from a little above it to a drop below it.
pub(crate) enum Under {
    /// A floor he stands on, at this point.
    Floor(Vec3),
    /// Ground too steep to stand on (a wall's flared foot, a bank): no way on, but no edge either.
    Slope,
    /// Nothing at all: the floor's edge.
    Nothing,
}

/// What the search asks of the world.
pub(crate) trait PocketWorld {
    /// What a soldier finds at `p`'s place, from `up` above it to `down` below it.
    fn under(&mut self, p: Vec3, up: f64, down: f64) -> Under;
    /// Whether a wall stands between a soldier at `from` and the place `to`.
    fn wall(&mut self, from: Vec3, to: Vec3) -> bool;
}

/// Whether a soldier standing at `start` is shut in: the floor he can walk to from there (steps up to
/// [`STEP_UP`], drops down to [`DROP_DOWN`], no wall in the way) is a closed pocket of fewer than [`MOST_PLACES`]
/// places within [`REACH`] steps, none of it lies within a hub of `hubs` (`[x, z, radius]`, the planning
/// plane's circles), and it is a ledge: at least one in [`LEDGE_SHARE`] of the places round it that the search could
/// not stand on is the floor's edge, not a wall. The search is breadth first over a square grid of [`STEP`] round
/// `start`, so the same world gives the same answer.
pub(crate) fn shut_in(world: &mut dyn PocketWorld, hubs: &[[f64; 3]], start: Vec3) -> bool {
    if hubs.is_empty() || ![start.x, start.y, start.z].into_iter().all(f64::is_finite) {
        return false;
    }
    let Under::Floor(first) = world.under(start, STEP_UP, 2.0) else {
        return false;
    };
    let side = (2 * REACH + 1) as usize;
    let index = |i: i32, j: i32| (j + REACH) as usize * side + (i + REACH) as usize;
    let in_hub = |p: Vec3| {
        hubs.iter()
            .any(|h| v8math::hypot(p.x - h[0], p.z - h[1]) <= v8math::max(h[2], STEP))
    };
    let mut seen = vec![false; side * side];
    let mut border = vec![Border::None; side * side];
    let mut queue: std::collections::VecDeque<(i32, i32, Vec3)> = std::collections::VecDeque::with_capacity(MOST_PLACES);
    seen[index(0, 0)] = true;
    queue.push_back((0, 0, first));
    let mut stood = 0;
    while let Some((i, j, at)) = queue.pop_front() {
        stood += 1;
        if in_hub(at) || stood >= MOST_PLACES || i.abs() >= REACH || j.abs() >= REACH {
            return false;
        }
        for (di, dj) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
            let (ni, nj) = (i + di, j + dj);
            let k = index(ni, nj);
            if seen[k] {
                continue;
            }
            let place = Vec3::new(
                start.x + f64::from(ni) * STEP,
                at.y,
                start.z + f64::from(nj) * STEP,
            );
            let next = match world.under(place, STEP_UP, DROP_DOWN) {
                Under::Floor(next) => next,
                Under::Slope => {
                    border[k] = Border::Wall;
                    continue;
                }
                // Nothing within a step up or a drop down: the floor's edge, not a way on from here.
                Under::Nothing => {
                    if border[k] < Border::Edge {
                        border[k] = Border::Edge;
                    }
                    continue;
                }
            };
            // A drop is looked across at the soldier's own height, not down into the ledge's side.
            if world.wall(at, Vec3::new(next.x, v8math::max(at.y, next.y), next.z)) {
                border[k] = Border::Wall;
                continue;
            }
            seen[k] = true;
            queue.push_back((ni, nj, next));
        }
    }
    // A closed pocket: a ledge, or a room whose way out the search cannot see.
    let unseen = |b: Border| (0..side * side).filter(|&k| !seen[k] && border[k] == b).count();
    let (edges, walls) = (unseen(Border::Edge), unseen(Border::Wall));
    edges > 0 && edges * LEDGE_SHARE >= edges + walls
}

/// The world's floors and walls for the search: the bots' own floor ray and knee-height wall ray.
struct Collision<'a>(&'a mut World);

impl PocketWorld for Collision<'_> {
    fn under(&mut self, p: Vec3, up: f64, down: f64) -> Under {
        match cast(self.0, Vec3::new(p.x, p.y + up, p.z), [0., -1., 0.], up + down) {
            None => Under::Nothing,
            Some(hit) if hit.normal.y > GROUND_NORMAL => Under::Floor(Vec3::new(p.x, hit.point.y, p.z)),
            Some(_) => Under::Slope,
        }
    }
    fn wall(&mut self, from: Vec3, to: Vec3) -> bool {
        wall_toward(self.0, from, to, f64::INFINITY)
    }
}

/// The planning hubs the spawn search looks for (`[x, z, radius]`, the valid ones), read once at a 2005 ground
/// battle's admission: spawning asks while the bots' battle may be on loan.
pub(crate) fn spawn_hubs(graph: &crate::ai::nav::swbf2::graph::Swbf2Graph) -> Vec<[f64; 3]> {
    graph.hubs.iter().filter(|h| h.valid).map(|h| [h.x, h.z, h.radius]).collect()
}

/// Whether a soldier set down at the (settled) 2005 spawn point `at` is shut in ([`shut_in`] over the battle's
/// planning hubs), each point searched once a battle. Not counted in the ray room (`unbudgeted`): the search is
/// a placement's, made whenever a spawn asks. False in a battle with no planning hubs (a 2004 or space battle).
pub(crate) fn spawn_shut_in(world: &mut World, at: [f64; 3]) -> bool {
    if let Some(&(_, shut)) = world.ai.shut_in.iter().find(|(p, _)| *p == at) {
        return shut;
    }
    if world.ai.spawn_hubs.is_empty() {
        return false;
    }
    let hubs = std::mem::take(&mut world.ai.spawn_hubs);
    let start = Vec3::new(at[0], at[1], at[2]);
    let shut = unbudgeted(world, |world| shut_in(&mut Collision(world), &hubs, start));
    world.ai.spawn_hubs = hubs;
    world.ai.shut_in.push((at, shut));
    shut
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An invented floor plan: floor at height 0 wherever `floor` says, walls along the lines `walls` says
    /// (`[x0, z0, x1, z1]`, a segment on the plane), ground too steep to stand on in the boxes `slopes` says
    /// (`[x0, z0, x1, z1]`, corners), and a counter of the asks.
    struct Plan {
        floor: fn(f64, f64) -> Option<f64>,
        walls: Vec<[f64; 4]>,
        slopes: Vec<[f64; 4]>,
        asks: usize,
    }

    fn crosses(a: [f64; 2], b: [f64; 2], w: [f64; 4]) -> bool {
        let side = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
        let (c, d) = ([w[0], w[1]], [w[2], w[3]]);
        side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
    }

    impl PocketWorld for Plan {
        fn under(&mut self, p: Vec3, up: f64, down: f64) -> Under {
            self.asks += 1;
            if self.slopes.iter().any(|s| s[0] <= p.x && p.x <= s[2] && s[1] <= p.z && p.z <= s[3]) {
                return Under::Slope;
            }
            (self.floor)(p.x, p.z)
                .filter(|&y| y <= p.y + up && y >= p.y - down)
                .map_or(Under::Nothing, |y| Under::Floor(Vec3::new(p.x, y, p.z)))
        }
        fn wall(&mut self, from: Vec3, to: Vec3) -> bool {
            self.asks += 1;
            self.walls.iter().any(|&w| crosses([from.x, from.z], [to.x, to.z], w))
        }
    }

    /// A ship's deck: floor for x in -10..10 and z in -10..10, and a strip of it (x below -6) walled off from the
    /// rest along x = -6.1 except where `door` leaves a gap (z in -1..1).
    fn deck(door: bool) -> Plan {
        let mut walls = vec![];
        if door {
            walls.push([-6.1, -10.5, -6.1, -1.0]);
            walls.push([-6.1, 1.0, -6.1, 10.5]);
        } else {
            walls.push([-6.1, -10.5, -6.1, 10.5]);
        }
        Plan { floor: |x, z| (x.abs() <= 10.0 && z.abs() <= 10.0).then_some(0.0), walls, slopes: vec![], asks: 0 }
    }

    const HUB: [f64; 3] = [4.0, 0.0, 1.5];

    #[test]
    fn a_point_on_a_walled_off_strip_with_drops_round_it_is_shut_in() {
        let mut plan = deck(false);
        assert!(shut_in(&mut plan, &[HUB], Vec3::new(-8.0, 0.0, 3.0)));
    }

    #[test]
    fn a_door_in_the_wall_lets_the_point_walk_to_the_hub() {
        let mut plan = deck(true);
        assert!(!shut_in(&mut plan, &[HUB], Vec3::new(-8.0, 0.0, 3.0)));
    }

    #[test]
    fn a_point_on_the_graph_side_is_open_at_once() {
        let mut plan = deck(false);
        assert!(!shut_in(&mut plan, &[HUB], Vec3::new(4.5, 0.0, 0.5)));
        assert_eq!(plan.asks, 1, "a point inside a hub is judged by its own floor alone");
    }

    #[test]
    fn a_hub_inside_the_pocket_makes_it_part_of_the_graph() {
        let mut plan = deck(false);
        assert!(!shut_in(&mut plan, &[HUB, [-8.0, 8.0, 1.0]], Vec3::new(-8.0, 0.0, 3.0)));
    }

    /// The walled-off strip (3 m up, or 20 m when `deep`), its edge at z = 10 over a lower ledge at height 0
    /// (z 10..20) with a hub on it.
    fn ledge(deep: bool) -> (Plan, [f64; 3]) {
        fn strip(x: f64, z: f64, height: f64) -> Option<f64> {
            let on = (-10.0..-6.1).contains(&x);
            if on && z.abs() <= 10.0 { Some(height) } else { (on && z > 10.0 && z <= 20.0).then_some(0.0) }
        }
        let plan = Plan {
            floor: if deep { |x, z| strip(x, z, 20.0) } else { |x, z| strip(x, z, 3.0) },
            walls: vec![[-6.1, -10.5, -6.1, 20.5]],
            slopes: vec![],
            asks: 0,
        };
        (plan, [-8.0, 15.0, 1.5])
    }

    #[test]
    fn a_drop_a_soldier_lands_from_is_a_way_on_and_a_deep_one_is_not() {
        let (mut plan, hub) = ledge(false);
        assert!(!shut_in(&mut plan, &[HUB, hub], Vec3::new(-8.0, 3.0, 3.0)));
        let (mut plan, hub) = ledge(true);
        assert!(shut_in(&mut plan, &[HUB, hub], Vec3::new(-8.0, 20.0, 3.0)));
    }

    #[test]
    fn a_room_walled_all_round_is_never_called_shut_in() {
        // A 6 m room in the middle of the deck, its door shut (a wall the search cannot see open), the hub outside.
        let mut plan = deck(false);
        plan.walls = vec![[-3.1, -3.1, 3.1, -3.1], [3.1, -3.1, 3.1, 3.1], [3.1, 3.1, -3.1, 3.1], [-3.1, 3.1, -3.1, -3.1]];
        assert!(!shut_in(&mut plan, &[[8.0, 8.0, 1.0]], Vec3::new(0.0, 0.0, 0.0)));
        // The same room with two sides open over a deep drop is a ledge.
        let mut ledge = Plan {
            floor: |x, z| (x.abs() <= 10.0 && z.abs() <= 10.0 && x < 3.0 && z < 3.0).then_some(0.0),
            walls: vec![[-3.1, -3.1, 3.1, -3.1], [-3.1, 3.1, -3.1, -3.1]],
            slopes: vec![],
            asks: 0,
        };
        assert!(shut_in(&mut ledge, &[[8.0, 8.0, 1.0]], Vec3::new(0.0, 0.0, 0.0)));
        // The same room with its two open sides banked too steep to climb is not a ledge.
        ledge.slopes = vec![[3.0, -10.0, 4.0, 10.0], [-10.0, 3.0, 10.0, 4.0]];
        assert!(!shut_in(&mut ledge, &[[8.0, 8.0, 1.0]], Vec3::new(0.0, 0.0, 0.0)));
    }

    #[test]
    fn open_floor_with_no_hub_near_is_never_called_shut_in() {
        // A plain 60 m field with the only hub far beyond the search's reach.
        let mut plan = Plan { floor: |x, z| (x.abs() <= 30.0 && z.abs() <= 30.0).then_some(0.0), walls: vec![], slopes: vec![], asks: 0 };
        assert!(!shut_in(&mut plan, &[[500.0, 500.0, 2.0]], Vec3::new(0.0, 0.0, 0.0)));
    }

    #[test]
    fn a_point_over_nothing_or_with_no_graph_is_not_judged() {
        let mut plan = deck(false);
        assert!(!shut_in(&mut plan, &[HUB], Vec3::new(-30.0, 0.0, 0.0)));
        assert!(!shut_in(&mut plan, &[], Vec3::new(-8.0, 0.0, 3.0)));
    }
}
