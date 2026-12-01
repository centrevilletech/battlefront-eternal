//! A traced outline made into curves: corners found and squared up where the art has them,
//! the rest smoothed a little and written as cubic segments through the traced points.

use crate::UNIT;

type P = [f64; 2];

/// How far along the outline a corner's turn is measured, in texels.
const ARM: f64 = 1.0;
/// A turn sharper than 50 degrees over [`ARM`] on each side may be a corner; it is one only
/// where two straight runs meet there (a small circle turns as fast, but has no straight run).
const CORNER_COS: f64 = 0.64;
/// Straight runs that meet at a corner: from this far from it...
const RUN_NEAR: f64 = 0.6;
/// ...to this far, straight within [`RUN_STRAIGHT`].
const RUN_FAR: f64 = 2.5;
const RUN_STRAIGHT: f64 = 0.12;
/// A squared-up corner may move this far from the traced one.
const CORNER_MOVE: f64 = 1.0;
/// Smoothing moves a traced point at most this far, so detail larger than about two fifths
/// of a texel survives.
const SMOOTH_MOVE: f64 = 0.18;
const SMOOTH_PASSES: usize = 4;

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}
fn scale(a: P, s: f64) -> P {
    [a[0] * s, a[1] * s]
}
fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn length(a: P) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P) -> P {
    let l = length(a);
    if l > 1e-12 {
        scale(a, 1. / l)
    } else {
        [0., 0.]
    }
}
/// Distance from `p` to the line through `a` and `b`.
fn off_line(p: P, a: P, b: P) -> f64 {
    let d = sub(b, a);
    let l = length(d);
    if l < 1e-12 {
        length(sub(p, a))
    } else {
        cross(d, sub(p, a)).abs() / l
    }
}

/// The curve segments of one traced outline, or `None` for a speck.
pub fn refine(mut points: Vec<P>) -> Option<Vec<[[i32; 2]; 3]>> {
    points.dedup_by(|a, b| length(sub(*a, *b)) < 1e-3);
    while points.len() > 1 && length(sub(points[0], points[points.len() - 1])) < 1e-3 {
        points.pop();
    }
    let n = points.len();
    let area = (0..n)
        .map(|i| cross(points[i], points[(i + 1) % n]))
        .sum::<f64>()
        / 2.;
    if n < 3 || area.abs() < 0.02 {
        return None;
    }
    let corners = corners(&points);
    let (mut points, mut corners) = square_up(points, corners);
    smooth(&mut points, &corners);
    simplify(&mut points, &mut corners);
    (points.len() >= 3).then(|| curves(&points, &corners))
}

/// Arc length from point `i` to the point `steps` along (either way), with the point there.
struct Walk<'a> {
    points: &'a [P],
    seg: Vec<f64>,
}
impl Walk<'_> {
    fn new(points: &[P]) -> Walk<'_> {
        let n = points.len();
        let seg = (0..n)
            .map(|i| length(sub(points[(i + 1) % n], points[i])))
            .collect();
        Walk { points, seg }
    }
    /// The point `distance` along the outline from point `i`, forward or back.
    fn at(&self, i: usize, distance: f64, forward: bool) -> P {
        let n = self.points.len();
        let (mut at, mut gone) = (i, 0.);
        for _ in 0..n {
            let (next, long) = if forward {
                ((at + 1) % n, self.seg[at])
            } else {
                ((at + n - 1) % n, self.seg[(at + n - 1) % n])
            };
            if gone + long >= distance {
                let t = if long > 0. {
                    (distance - gone) / long
                } else {
                    0.
                };
                return add(
                    self.points[at],
                    scale(sub(self.points[next], self.points[at]), t),
                );
            }
            gone += long;
            at = next;
        }
        self.points[at]
    }
    /// The points within `[near, far]` of point `i` along the outline one way, stopping at
    /// a point in `stop`; and the indices closer than `near`.
    fn run(
        &self,
        i: usize,
        near: f64,
        far: f64,
        forward: bool,
        stop: &[bool],
    ) -> (Vec<usize>, Vec<usize>) {
        let n = self.points.len();
        let (mut at, mut gone) = (i, 0.);
        let (mut run, mut close) = (Vec::new(), Vec::new());
        for _ in 0..n - 1 {
            let (next, long) = if forward {
                ((at + 1) % n, self.seg[at])
            } else {
                ((at + n - 1) % n, self.seg[(at + n - 1) % n])
            };
            gone += long;
            if gone > far || stop[next] || next == i {
                break;
            }
            if gone < near {
                close.push(next);
            } else {
                run.push(next);
            }
            at = next;
        }
        (run, close)
    }
}

fn corners(points: &[P]) -> Vec<bool> {
    let n = points.len();
    let walk = Walk::new(points);
    let total: f64 = walk.seg.iter().sum();
    let arm = if ARM < total / 4. { ARM } else { total / 4. };
    let turn: Vec<f64> = (0..n)
        .map(|i| {
            let a = sub(points[i], walk.at(i, arm, false));
            let b = sub(walk.at(i, arm, true), points[i]);
            let l = length(a) * length(b);
            if l > 1e-12 {
                dot(a, b) / l
            } else {
                1.
            }
        })
        .collect();
    let none = vec![false; n];
    (0..n)
        .map(|i| {
            if turn[i] >= CORNER_COS {
                return false;
            }
            // The sharpest point of the turn only (the earliest of equals).
            let (ahead, close_ahead) = walk.run(i, arm, arm, true, &none);
            let (behind, close_behind) = walk.run(i, arm, arm, false, &none);
            let sharper = |j: &usize| turn[*j] < turn[i] || (turn[*j] == turn[i] && *j < i);
            !(close_ahead
                .iter()
                .chain(&close_behind)
                .chain(&ahead)
                .chain(&behind)
                .any(sharper))
        })
        .collect()
}

/// Where two straight runs meet at a sharp turn, the traced point (which cuts the corner, as
/// tracing between texel centres does) moves to where the runs' lines cross, and the points
/// on the cut go. Those are the corners; any other turn stays a curve.
fn square_up(points: Vec<P>, candidates: Vec<bool>) -> (Vec<P>, Vec<bool>) {
    let walk = Walk::new(&points);
    let mut moved = points.clone();
    let mut drop = vec![false; points.len()];
    let mut corners = vec![false; points.len()];
    for (i, _) in candidates.iter().enumerate().filter(|(_, c)| **c) {
        let (back, back_close) = walk.run(i, RUN_NEAR, RUN_FAR, false, &candidates);
        let (ahead, ahead_close) = walk.run(i, RUN_NEAR, RUN_FAR, true, &candidates);
        if back.len() < 2 || ahead.len() < 2 {
            continue;
        }
        let line = |run: &[usize]| (points[run[0]], points[run[run.len() - 1]]);
        let straight = |run: &[usize]| {
            let (a, b) = line(run);
            run.iter()
                .all(|&j| off_line(points[j], a, b) <= RUN_STRAIGHT)
        };
        if !straight(&back) || !straight(&ahead) {
            continue;
        }
        let ((a0, a1), (b0, b1)) = (line(&back), line(&ahead));
        let (da, db) = (sub(a1, a0), sub(b1, b0));
        let denominator = cross(da, db);
        if denominator.abs() < 1e-9 {
            continue;
        }
        let t = cross(sub(b0, a0), db) / denominator;
        let meet = add(a0, scale(da, t));
        if length(sub(meet, points[i])) > CORNER_MOVE {
            continue;
        }
        moved[i] = meet;
        corners[i] = true;
        for &j in back_close.iter().chain(&ahead_close) {
            drop[j] = !candidates[j];
        }
    }
    let mut kept = Vec::with_capacity(points.len());
    let mut kept_corners = Vec::with_capacity(points.len());
    for (i, p) in moved.into_iter().enumerate() {
        if !drop[i] {
            kept.push(p);
            kept_corners.push(corners[i]);
        }
    }
    (kept, kept_corners)
}

/// Evens out the tracing's small wobble: each point drifts toward its neighbours, never
/// more than [`SMOOTH_MOVE`] from where it was traced. Corners stay.
fn smooth(points: &mut [P], corners: &[bool]) {
    let n = points.len();
    let traced = points.to_vec();
    for _ in 0..SMOOTH_PASSES {
        let before = points.to_vec();
        for i in (0..n).filter(|&i| !corners[i]) {
            let (a, b, c) = (before[(i + n - 1) % n], before[i], before[(i + 1) % n]);
            let mut p = scale(add(add(a, c), scale(b, 2.)), 0.25);
            let d = sub(p, traced[i]);
            let l = length(d);
            if l > SMOOTH_MOVE {
                p = add(traced[i], scale(d, SMOOTH_MOVE / l));
            }
            points[i] = p;
        }
    }
}

/// Drops points that lie on the line between their neighbours.
fn simplify(points: &mut Vec<P>, corners: &mut Vec<bool>) {
    let n = points.len();
    let mut kept: Vec<usize> = Vec::with_capacity(n);
    for i in 0..n {
        if corners[i] || kept.is_empty() {
            kept.push(i);
            continue;
        }
        let (a, b, c) = (points[kept[kept.len() - 1]], points[i], points[(i + 1) % n]);
        if !(off_line(b, a, c) < 0.003 && dot(sub(b, a), sub(c, b)) > 0.) {
            kept.push(i);
        }
    }
    *points = kept.iter().map(|&i| points[i]).collect();
    *corners = kept.iter().map(|&i| corners[i]).collect();
}

/// Cubic segments through every point: the direction at a point is that of the line from
/// the point before to the point after (at a corner, of the segment itself), with handles a
/// third of the segment long, so a long straight run stays straight.
fn curves(points: &[P], corners: &[bool]) -> Vec<[[i32; 2]; 3]> {
    let n = points.len();
    let q = |p: P| p.map(|v| (v * f64::from(UNIT) + 0.5).floor() as i32);
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            let chord = sub(b, a);
            let d = length(chord);
            let along = unit(chord);
            let mut out = if corners[i] {
                along
            } else {
                unit(sub(b, points[(i + n - 1) % n]))
            };
            let mut into = if corners[(i + 1) % n] {
                along
            } else {
                unit(sub(points[(i + 2) % n], a))
            };
            // A handle that points back along the segment would loop; keep it straight.
            if dot(out, along) < 0.3 {
                out = along;
            }
            if dot(into, along) < 0.3 {
                into = along;
            }
            [
                q(a),
                q(add(a, scale(out, d / 3.))),
                q(sub(b, scale(into, d / 3.))),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_traced_square_gets_its_corners_back() {
        // What tracing between texel centres gives for a 6 by 6 block: sides at 0.5 beyond
        // the centres and each corner cut by a diagonal.
        let mut points = Vec::new();
        for i in 0..6 {
            points.push([0.5 + i as f64, 0.]);
        }
        points.push([6., 0.5]);
        for i in 1..6 {
            points.push([6., 0.5 + i as f64]);
        }
        points.push([5.5, 6.]);
        for i in (0..5).rev() {
            points.push([0.5 + i as f64, 6.]);
        }
        points.push([0., 5.5]);
        for i in (0..5).rev() {
            points.push([0., 0.5 + i as f64]);
        }
        let curves = refine(points).unwrap();
        let ends: Vec<[i32; 2]> = curves.iter().map(|c| c[0]).collect();
        for corner in [[0, 0], [6 * UNIT, 0], [6 * UNIT, 6 * UNIT], [0, 6 * UNIT]] {
            assert!(ends.contains(&corner), "{corner:?} in {ends:?}");
        }
        assert_eq!(
            ends.len(),
            4,
            "straight sides need no points between corners: {ends:?}"
        );
    }

    #[test]
    fn a_circle_has_no_corners() {
        let points: Vec<P> = (0..40)
            .map(|i| {
                // A polygon of 40 points on a circle of radius 6, from a rotation by repeated
                // multiplication (no sine).
                let (c, s) = (0.987_688_340_595_137_7_f64, 0.156_434_465_040_230_87_f64);
                let mut p = [6., 0.];
                for _ in 0..i {
                    p = [p[0] * c - p[1] * s, p[0] * s + p[1] * c];
                }
                add(p, [8., 8.])
            })
            .collect();
        assert!(corners(&points).iter().all(|c| !c));
    }
}
