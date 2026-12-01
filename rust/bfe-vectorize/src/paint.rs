//! Brightness bands and the colour each band carries.

/// Brightness per texel, 0 to 255, of the colour itself (not weighted by alpha, so the soft
/// edge of a white stroke is not mistaken for a darker colour).
pub fn luma(rgba: &[u8]) -> Vec<i32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| (3 * i32::from(p[0]) + 6 * i32::from(p[1]) + i32::from(p[2])) / 10)
        .collect()
}

/// Neighbouring texels this much apart in brightness are a colour edge.
const EDGE_STEP: i32 = 64;
/// A band edge this sharp is drawn sharp (see [`plateau`]).
const EDGE_LIFT: i32 = 48;
/// Bands need at least this share (in hundredths) of the shape's texels on colour edges:
/// a smooth glow has none and keeps one band.
const EDGE_SHARE: usize = 4;
/// Two bands' mean brightness must differ by this much...
const BAND_GAP: f64 = 48.;
/// ...and each must hold this share (in hundredths) of the texels split.
const BAND_SHARE: usize = 6;

/// Brightness levels that split the shape into bands, lowest first: none for a picture of
/// one colour or a smooth glow, up to three for a picture with a rim and a core.
/// The levels are read from the texels on both sides of the shape's colour edges only, so a
/// smooth gradient never draws a band edge through itself.
pub fn thresholds(luma: &[i32], inside: &[bool], w: usize, h: usize) -> Vec<i32> {
    let count = inside.iter().filter(|i| **i).count();
    let mut on_edge = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if !inside[i] {
                continue;
            }
            let near = [(x + 1 < w).then(|| i + 1), (y + 1 < h).then(|| i + w)];
            for j in near.into_iter().flatten() {
                if inside[j] && (luma[i] - luma[j]).abs() >= EDGE_STEP {
                    on_edge[i] = true;
                    on_edge[j] = true;
                }
            }
        }
    }
    let edges = on_edge.iter().filter(|e| **e).count();
    if count < 8 || edges * 100 < count * EDGE_SHARE {
        return Vec::new();
    }
    let mut histogram = [0usize; 256];
    for (l, _) in luma.iter().zip(&on_edge).filter(|(_, e)| **e) {
        histogram[(*l).clamp(0, 255) as usize] += 1;
    }
    let mut out = Vec::new();
    split(&histogram, 0, 255, 2, &mut out);
    out.sort_unstable();
    out
}

/// Otsu's split of `histogram[lo..=hi]`, kept when the two sides are far apart and both
/// well filled, then each side split again while `depth` lasts.
fn split(histogram: &[usize; 256], lo: usize, hi: usize, depth: u32, out: &mut Vec<i32>) {
    if depth == 0 || hi <= lo + 1 {
        return;
    }
    let total: usize = histogram[lo..=hi].iter().sum();
    let sum: f64 = (lo..=hi).map(|v| v as f64 * histogram[v] as f64).sum();
    let (mut below, mut below_sum) = (0usize, 0f64);
    let mut best = None;
    let mut best_score = 0f64;
    for (t, &here) in histogram.iter().enumerate().take(hi).skip(lo) {
        below += here;
        below_sum += t as f64 * here as f64;
        let above = total - below;
        if below == 0 || above == 0 {
            continue;
        }
        let (m0, m1) = (below_sum / below as f64, (sum - below_sum) / above as f64);
        let score = below as f64 * above as f64 * (m1 - m0) * (m1 - m0);
        if score > best_score {
            best_score = score;
            best = Some((t, below, above, m1 - m0));
        }
    }
    let Some((t, below, above, gap)) = best else {
        return;
    };
    if gap < BAND_GAP || below * 100 < total * BAND_SHARE || above * 100 < total * BAND_SHARE {
        return;
    }
    out.push(t as i32);
    split(histogram, lo, t, depth - 1, out);
    split(histogram, t + 1, hi, depth - 1, out);
}

/// Each texel's band: the last field it is inside, or -1 outside the shape.
pub fn classes(fields: &[Vec<i32>]) -> Vec<i32> {
    (0..fields[0].len())
        .map(|i| {
            let mut class = -1;
            for (k, field) in fields.iter().enumerate() {
                if field[i] > 0 {
                    class = k as i32;
                } else {
                    break;
                }
            }
            class
        })
        .collect()
}

/// Band `k`'s colour, straight RGBA per texel. Inside the band each texel keeps its own; one
/// on a sharp edge of the band (a blend of both sides: next to clear texels, or next to
/// another band [`EDGE_LIFT`] brighter or darker) takes that of its neighbour (3 by 3)
/// deepest inside the band. Where a band edge crosses a gradient both bands keep the
/// gradient's own values, so the edge does not show. Texels outside get their band
/// neighbours' average, ring by ring, so reading between texels near an outline never mixes
/// in another band.
#[allow(clippy::too_many_arguments)]
pub fn plateau(
    rgba: &[u8],
    luma: &[i32],
    ramp: &[bool],
    w: usize,
    h: usize,
    classes: &[i32],
    fields: &[Vec<i32>],
    k: usize,
) -> Vec<u8> {
    let class = k as i32;
    let depth = |i: usize| match fields.get(k + 1) {
        Some(next) => fields[k][i].min(-next[i]),
        None => fields[k][i],
    };
    let alpha = |i: usize| i32::from(rgba[i * 4 + 3]);
    let most = |i: usize| {
        let (x, y) = (i % w, i / w);
        let mut most = 0;
        for ny in y.saturating_sub(1)..(y + 2).min(h) {
            for nx in x.saturating_sub(1)..(x + 2).min(w) {
                most = most.max(alpha(ny * w + nx));
            }
        }
        most
    };
    let mut paint = vec![0u8; w * h * 4];
    let mut known = vec![false; w * h];
    let mut count = 0usize;
    let mut sum = [0usize; 4];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if classes[i] != class {
                continue;
            }
            let border = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            let near = [i.wrapping_sub(1), i + 1, i.wrapping_sub(w), i + w];
            let colour_edge = !border
                && near.iter().any(|&j| {
                    classes[j] >= 0 && classes[j] != class && (luma[i] - luma[j]).abs() >= EDGE_LIFT
                });
            let clear_edge = border || near.iter().any(|&j| classes[j] < 0);
            let mut from = i;
            if colour_edge || clear_edge {
                for ny in y.saturating_sub(1)..(y + 2).min(h) {
                    for nx in x.saturating_sub(1)..(x + 2).min(w) {
                        let j = ny * w + nx;
                        if classes[j] == class && depth(j) > depth(from) {
                            from = j;
                        }
                    }
                }
                // Next to clear texels only an antialiased edge is lifted: the texel is well
                // below its neighbour, and that neighbour is on a level. A glow that fades out
                // (each texel a little below the next) keeps fading.
                if !colour_edge
                    && (4 * alpha(i) >= 3 * alpha(from) || 4 * alpha(from) < 3 * most(from))
                {
                    from = i;
                }
            }
            paint[i * 4..i * 4 + 4].copy_from_slice(&rgba[from * 4..from * 4 + 4]);
            known[i] = true;
            count += 1;
            for (s, v) in sum.iter_mut().zip(&rgba[from * 4..from * 4 + 4]) {
                *s += usize::from(*v);
            }
        }
    }
    for _ in 0..6 {
        let before = known.clone();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if before[i] {
                    continue;
                }
                let (mut n, mut acc) = (0usize, [0usize; 4]);
                for ny in y.saturating_sub(1)..(y + 2).min(h) {
                    for nx in x.saturating_sub(1)..(x + 2).min(w) {
                        let j = ny * w + nx;
                        if before[j] {
                            n += 1;
                            for (a, v) in acc.iter_mut().zip(&paint[j * 4..j * 4 + 4]) {
                                *a += usize::from(*v);
                            }
                        }
                    }
                }
                if n == 0 {
                    continue;
                }
                for (c, a) in acc.iter().enumerate() {
                    paint[i * 4 + c] = ((a + n / 2) / n) as u8;
                }
                known[i] = true;
            }
        }
    }
    if count > 0 {
        let mean = sum.map(|s| ((s + count / 2) / count) as u8);
        for (i, k) in known.iter().enumerate() {
            if !k {
                paint[i * 4..i * 4 + 4].copy_from_slice(&mean);
            }
        }
    }
    // Where a glow fades out, the clear texels beyond it keep their own alpha, so the fade
    // runs on to nothing instead of stopping at a step.
    if k == 0 {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if classes[i] >= 0 {
                    continue;
                }
                let beside_ramp = (y.saturating_sub(1)..(y + 2).min(h)).any(|ny| {
                    (x.saturating_sub(1)..(x + 2).min(w))
                        .any(|nx| classes[ny * w + nx] == 0 && ramp[ny * w + nx])
                });
                if beside_ramp {
                    paint[i * 4 + 3] = rgba[i * 4 + 3];
                }
            }
        }
    }
    paint
}
