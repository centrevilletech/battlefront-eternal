//! Measure usable texture at admission. A cuff may border a single strip
//! or several differently oriented islands, even on the same arm.
use super::Source;

const GAP: f32 = 0.00005;

/// Intersect the triangles with a line starting on the cuff. Only the
/// contiguous run is safe. Stop at the first gap to the next atlas island.
fn coverage(
    mesh: &Source,
    along: usize,
    origin: [f32; 2],
    sign: f32,
    spans: &mut Vec<[f32; 2]>,
) -> f32 {
    spans.clear();
    let across = 1 - along;
    let cut = origin[across];
    for tri in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = tri.map(|i| mesh.vertices[i as usize].uv);
        let mut start = f32::INFINITY;
        let mut end = f32::NEG_INFINITY;
        for (p, q) in [(a, b), (b, c), (c, a)] {
            if (p[across] < cut) == (q[across] < cut) {
                continue;
            }
            let t = (cut - p[across]) / (q[across] - p[across]);
            let u = sign * (p[along] + t * (q[along] - p[along]) - origin[along]);
            start = start.min(u);
            end = end.max(u);
        }
        if end > 0. && start < end {
            spans.push([start, end]);
        }
    }
    spans.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
    let mut extent = 0.;
    for &[start, end] in spans.iter() {
        if start > extent + GAP {
            break;
        }
        extent = extent.max(end);
    }
    extent
}

pub(super) fn strips(mesh: &Source, edges: &[[usize; 2]]) -> Vec<[f32; 2]> {
    let mut spans = Vec::new();
    edges
        .iter()
        .map(|&edge| {
            let [a, b] = edge.map(|i| mesh.vertices[i].uv);
            let d = [0, 1].map(|i| b[i] - a[i]);
            let along = usize::from(d[0].abs() > d[1].abs());
            let across = 1 - along;
            // Irregular UVs, including an edge mapped to a point, keep the
            // original edge samples instead of extending across a seam.
            if d[across].abs() < GAP || d[along].abs() > 0.1 * d[across].abs() {
                return [0.; 2];
            }
            let extent = |sign: f32, spans: &mut Vec<[f32; 2]>| {
                [0.07, 0.5, 0.93]
                    .into_iter()
                    .map(|f| {
                        let origin = [0, 1].map(|i| a[i] + f * d[i]);
                        coverage(mesh, along, origin, sign, spans)
                    })
                    .fold(1., f32::min)
            };
            let positive = extent(1., &mut spans);
            let negative = extent(-1., &mut spans);
            let mut uv = [0.; 2];
            // Mirror the material from the elbow toward the wrist, stopping
            // before the last fifth where most models have a glove seam.
            uv[along] = 0.8
                * if positive >= negative {
                    positive
                } else {
                    -negative
                };
            uv
        })
        .collect()
}
