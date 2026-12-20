//! Hangar exits, launch paths and home decks, read once at admission.
//!
//! An exit is an authored hangar opening (a portal between a hangar sector and
//! open space). Its outward direction points away from the pads of the team
//! whose hangar it opens. A launch path is the map's flyer path whose first
//! node lies nearest outside that opening.

use super::super::bounds::SpaceBounds;
use super::super::flight::SpaceVehiclePad;
use super::vec::{add, dist, dot, scale, sub, unit};
use bfe_content::Value;
use crate::ai::nav::swbf2::flyer::FlyerPaths;

/// A launch path starts no farther than this outside its opening.
pub const PROVISIONAL_LAUNCH_PATH_REACH: f64 = 450.0;
/// Waypoints inside and outside an opening, along its outward direction.
pub const PROVISIONAL_EXIT_INSIDE: f64 = 32.0;
pub const PROVISIONAL_EXIT_OUTSIDE: f64 = 70.0;
/// Room a craft leaving keeps between its hull and the opening's top and bottom.
pub const PROVISIONAL_EXIT_CLEARANCE: f64 = 1.0;

#[derive(Clone, Debug, Default)]
pub struct Exit {
    pub team: i32,
    pub center: [f64; 3],
    /// Unit vector from the hangar into open space.
    pub outward: [f64; 3],
    pub inside: [f64; 3],
    pub outside: [f64; 3],
    /// Unit vector across the opening (its width), and up through it.
    pub across: [f64; 3],
    pub up: [f64; 3],
    /// Half width and half height of the opening.
    pub half: [f64; 2],
    /// Range of `Routes::nodes` holding the launch path, empty without one.
    pub path: (u32, u32),
    /// Every launch path starting near the opening (up to four, nearest
    /// first; `path` is the first): a craft may take any of them.
    pub paths: [(u32, u32); 4],
    pub path_count: u8,
    /// Identity in the mission’s shared path list, in the same order as `paths`.
    pub(super) path_ids: [usize; 4],
}

#[derive(Clone, Debug, Default)]
pub struct Routes {
    pub exits: Vec<Exit>,
    pub nodes: Vec<[f64; 3]>,
}

impl Exit {
    /// How far `p` is inside the hangar along the opening's axis (negative outside).
    pub fn depth(&self, p: [f64; 3]) -> f64 {
        dot(sub(self.center, p), self.outward)
    }
    /// The track of `p` across the opening, kept `margin` inside its edges.
    pub fn track(&self, p: [f64; 3], margin: f64) -> f64 {
        let half = v8math::max(0.0, self.half[0] - margin);
        v8math::min(half, v8math::max(-half, dot(sub(p, self.center), self.across)))
    }
    /// The point of a track at a depth (negative: outside), at the opening's height.
    pub fn track_point(&self, track: f64, depth: f64) -> [f64; 3] {
        add(add(self.center, scale(self.across, track)), scale(self.outward, -depth))
    }
    /// The point of a track at a depth, `level` above the opening's centre.
    pub fn track_point_at(&self, track: f64, depth: f64, level: f64) -> [f64; 3] {
        add(self.track_point(track, depth), scale(self.up, level))
    }
    /// The height of `p` above the opening's centre, kept inside the opening
    /// with room for a hull reaching `below` under and `above` over its middle
    /// plus a clearance; the middle of what is left when the hull is taller.
    pub fn level_within(&self, p: [f64; 3], below: f64, above: f64) -> f64 {
        let lo = below + PROVISIONAL_EXIT_CLEARANCE - self.half[1];
        let hi = self.half[1] - above - PROVISIONAL_EXIT_CLEARANCE;
        if lo > hi {
            return 0.5 * (lo + hi);
        }
        v8math::min(hi, v8math::max(lo, dot(sub(p, self.center), self.up)))
    }
    /// Whether `p` is near the opening: within its width and height and a
    /// margin, from `reach` outside to anywhere inside.
    pub fn near(&self, p: [f64; 3], reach: f64) -> bool {
        let rel = sub(p, self.center);
        dot(rel, self.across).abs() < self.half[0] + 20.0 && dot(rel, self.up).abs() < self.half[1] + 10.0 && self.depth(p) > -reach
    }
}

impl Routes {
    /// Exits from the authored openings, each with the nearest launch path.
    pub fn build(bounds: &SpaceBounds, pads: &[SpaceVehiclePad], world: &Value) -> Self {
        Self::from_paths(bounds, pads, &FlyerPaths::read(world))
    }

    pub(super) fn from_paths(bounds: &SpaceBounds, pads: &[SpaceVehiclePad], paths: &FlyerPaths) -> Self {
        let mut centroids: Vec<(i32, [f64; 3], f64)> = Vec::new();
        for pad in pads.iter().filter(|p| p.team > 0) {
            match centroids.iter_mut().find(|c| c.0 == pad.team) {
                Some(c) => {
                    c.1 = add(c.1, pad.position);
                    c.2 += 1.0;
                }
                None => centroids.push((pad.team, pad.position, 1.0)),
            }
        }
        for c in &mut centroids {
            c.1 = scale(c.1, 1.0 / c.2);
        }
        let mut routes = Routes::default();
        for field in bounds.forcefields.iter().filter(|f| f.authored_opening) {
            let m = &field.matrix;
            let normal = unit([m[8], m[9], m[10]]);
            let Some(&(team, home, _)) = centroids
                .iter()
                .min_by(|a, b| dist(a.1, field.center).total_cmp(&dist(b.1, field.center)))
            else {
                continue;
            };
            let outward = if dot(sub(field.center, home), normal) >= 0.0 { normal } else { scale(normal, -1.0) };
            let outside = add(field.center, scale(outward, PROVISIONAL_EXIT_OUTSIDE));
            let mut exit = Exit {
                team,
                center: field.center,
                outward,
                inside: sub(field.center, scale(outward, PROVISIONAL_EXIT_INSIDE)),
                outside,
                across: unit([m[0], m[1], m[2]]),
                up: unit([m[4], m[5], m[6]]),
                half: [field.half_extents[0], field.half_extents[1]],
                path: (0, 0),
                paths: [(0, 0); 4],
                path_count: 0,
                path_ids: [0; 4],
            };
            let mut near: Vec<_> = paths
                .iter()
                .filter(|(_, p)| p.hangar && dot(sub(p.points[0], field.center), outward) > 0.0)
                .map(|(id, p)| (dist(p.points[0], outside), id, &p.points))
                .filter(|(d, _, _)| *d <= PROVISIONAL_LAUNCH_PATH_REACH)
                .collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, id, nodes) in near.into_iter().take(4) {
                exit.path_ids[usize::from(exit.path_count)] = id;
                let start = routes.nodes.len() as u32;
                routes.nodes.extend_from_slice(nodes);
                exit.paths[usize::from(exit.path_count)] = (start, routes.nodes.len() as u32);
                exit.path_count += 1;
            }
            exit.path = exit.paths[0];
            routes.exits.push(exit);
        }
        routes
    }

    /// The exit of `team` nearest `point`.
    pub fn nearest_exit(&self, team: i32, point: [f64; 3]) -> Option<usize> {
        self.exits
            .iter()
            .enumerate()
            .filter(|(_, e)| e.team == team)
            .min_by(|a, b| dist(a.1.center, point).total_cmp(&dist(b.1.center, point)))
            .map(|(i, _)| i)
    }
}
