//! Signed fields over the texels and the outlines where they cross zero.
//!
//! Field values are odd integers, positive inside, so an outline never passes exactly
//! through a texel centre and every crossing is found the same way on every platform.

/// Below this alpha (of 255) in a whole 3 by 3 neighbourhood nothing is traced.
const FLOOR: i32 = 10;

/// The shape: inside where a texel's alpha is above half of the peak it belongs to. The peak
/// is found by climbing to the largest neighbour (3 by 3): where two climbs reach the top,
/// the texel is on the soft flank of a stroke and the edge goes at half that top, so a
/// stroke keeps its own width however wide its soft fringe. Where the climb goes on, the
/// texel is on a long ramp (a glow): it is inside while it shows at all, and is marked so
/// its fade is kept to the end. A faint stroke beside a bright one, across a darker gap,
/// climbs its own peak and keeps its outline.
pub fn shape_field(w: usize, h: usize, rgba: &[u8]) -> (Vec<i32>, Vec<bool>) {
    let alpha = |i: usize| i32::from(rgba[i * 4 + 3]);
    let up = |i: usize| {
        let (x, y) = (i % w, i / w);
        let mut best = i;
        for ny in y.saturating_sub(1)..(y + 2).min(h) {
            for nx in x.saturating_sub(1)..(x + 2).min(w) {
                if alpha(ny * w + nx) > alpha(best) {
                    best = ny * w + nx;
                }
            }
        }
        best
    };
    let mut field = Vec::with_capacity(w * h);
    let mut ramp = Vec::with_capacity(w * h);
    for i in 0..w * h {
        let first = up(i);
        let second = up(first);
        let on_ramp = up(second) != second;
        field.push(if alpha(first) < FLOOR {
            -1
        } else if on_ramp {
            2 * (alpha(i) - FLOOR) + 1
        } else {
            2 * (2 * alpha(i) - alpha(second)) - 1
        });
        ramp.push(on_ramp && alpha(i) >= FLOOR);
    }
    (field, ramp)
}

/// A brightness band: inside where the colour's brightness is above `t`, and never
/// outside the shape.
pub fn level_field(luma: &[i32], t: i32, shape: &[i32]) -> Vec<i32> {
    luma.iter()
        .zip(shape)
        .map(|(&l, &s)| (2 * (l - t) - 1).min(s))
        .collect()
}

/// The closed outlines of `field > 0`, in texel units (texel `i`'s centre at `i + 0.5`).
/// Outside the picture counts as outside, so every outline closes. The inside is on the
/// right of the direction of travel (y down); holes run the other way.
pub fn loops(field: &[i32], w: usize, h: usize) -> Vec<Vec<[f64; 2]>> {
    // Nodes are texel centres plus a ring of outside nodes around the picture.
    let (nw, nh) = (w + 2, h + 2);
    let value = |i: usize, j: usize| {
        if i == 0 || j == 0 || i > w || j > h {
            -1
        } else {
            field[(j - 1) * w + (i - 1)]
        }
    };
    // Edge ids: horizontal (i, j)-(i + 1, j) at j * nw + i, vertical (i, j)-(i, j + 1) after.
    let horizontal = |i: usize, j: usize| j * nw + i;
    let vertical = |i: usize, j: usize| nw * nh + j * nw + i;
    const NONE: u32 = u32::MAX;
    let mut next = vec![NONE; 2 * nw * nh];
    for j in 0..nh - 1 {
        for i in 0..nw - 1 {
            let corner = [
                value(i, j),
                value(i + 1, j),
                value(i + 1, j + 1),
                value(i, j + 1),
            ];
            // Walk the cell's sides clockwise on screen: top, right, bottom, left.
            let sides = [
                horizontal(i, j),
                vertical(i + 1, j),
                horizontal(i, j + 1),
                vertical(i, j),
            ];
            let mut crossings = [(0usize, false); 4];
            let mut n = 0;
            for k in 0..4 {
                let (a, b) = (corner[k] > 0, corner[(k + 1) % 4] > 0);
                if a != b {
                    // `false`: the walk enters the inside here.
                    crossings[n] = (sides[k], a);
                    n += 1;
                }
            }
            let centre_in = corner.iter().sum::<i32>() > 0;
            for p in 0..n {
                let (edge, leaving) = crossings[p];
                if leaving {
                    continue;
                }
                let partner = match n {
                    2 => crossings[1 - p].0,
                    _ if centre_in => crossings[(p + 3) % 4].0,
                    _ => crossings[(p + 1) % 4].0,
                };
                next[edge] = partner as u32;
            }
        }
    }
    let point = |edge: usize| -> [f64; 2] {
        let (vert, rest) = if edge >= nw * nh {
            (true, edge - nw * nh)
        } else {
            (false, edge)
        };
        let (i, j) = (rest % nw, rest / nw);
        let (va, vb) = if vert {
            (value(i, j), value(i, j + 1))
        } else {
            (value(i, j), value(i + 1, j))
        };
        let t = f64::from(va) / f64::from(va - vb);
        let (x, y) = (i as f64 - 0.5, j as f64 - 0.5);
        if vert {
            [x, y + t]
        } else {
            [x + t, y]
        }
    };
    let mut seen = vec![false; next.len()];
    let mut out = Vec::new();
    for start in 0..next.len() {
        if next[start] == NONE || seen[start] {
            continue;
        }
        let mut outline = Vec::new();
        let mut edge = start;
        while !seen[edge] && next[edge] != NONE {
            seen[edge] = true;
            outline.push(point(edge));
            edge = next[edge] as usize;
        }
        out.push(outline);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_square_and_its_hole_are_two_loops() {
        // 5 by 5 field: a ring of inside texels around a clear centre.
        let mut field = vec![-1; 25];
        for y in 1..4 {
            for x in 1..4 {
                field[y * 5 + x] = if x == 2 && y == 2 { -1 } else { 9 };
            }
        }
        let loops = loops(&field, 5, 5);
        assert_eq!(loops.len(), 2);
        let area = |l: &Vec<[f64; 2]>| {
            (0..l.len())
                .map(|i| {
                    let (a, b) = (l[i], l[(i + 1) % l.len()]);
                    a[0] * b[1] - b[0] * a[1]
                })
                .sum::<f64>()
                / 2.
        };
        let areas: Vec<f64> = loops.iter().map(area).collect();
        assert!(
            areas[0] * areas[1] < 0.,
            "outer and hole run opposite ways: {areas:?}"
        );
    }
}
