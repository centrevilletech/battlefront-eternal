//! Drawing the shapes at a given size: each band's exact area coverage per pixel, its colour
//! read smoothly between texels, bands laid one over the other.

use crate::{Layer, Vectors, UNIT};

/// The picture drawn `width` by `height` pixels: straight RGBA bytes, row by row from the
/// top. A clear pixel keeps the colour of the band beside it, so ordinary filtering of the
/// result shows no dark fringe.
pub fn render(vectors: &Vectors, width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let sx = width as f32 / vectors.width as f32;
    let sy = height as f32 / vectors.height as f32;
    let (tw, th) = (vectors.width as usize, vectors.height as usize);
    // Premultiplied colour so far.
    let mut colour = vec![[0f32; 4]; w * h];
    for layer in &vectors.layers {
        let cover = coverage(layer, w, h, sx, sy);
        for y in 0..h {
            let v = (y as f32 + 0.5) / sy - 0.5;
            for x in 0..w {
                let c = cover[y * w + x];
                if c <= 0. {
                    continue;
                }
                let s = sample(&layer.paint, tw, th, (x as f32 + 0.5) / sx - 0.5, v);
                let pre = [s[0] * s[3], s[1] * s[3], s[2] * s[3], s[3]];
                let out = &mut colour[y * w + x];
                for (o, p) in out.iter_mut().zip(pre) {
                    *o += (p - *o) * c;
                }
            }
        }
    }
    let byte = |v: f32| (v.clamp(0., 1.) * 255. + 0.5) as u8;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let v = (y as f32 + 0.5) / sy - 0.5;
        for x in 0..w {
            let c = colour[y * w + x];
            if c[3] * 512. < 1. {
                let s = vectors.layers.first().map_or([0.; 4], |l| {
                    sample(&l.paint, tw, th, (x as f32 + 0.5) / sx - 0.5, v)
                });
                rgba.extend_from_slice(&[byte(s[0]), byte(s[1]), byte(s[2]), 0]);
            } else {
                rgba.extend_from_slice(&[
                    byte(c[0] / c[3]),
                    byte(c[1] / c[3]),
                    byte(c[2] / c[3]),
                    byte(c[3]),
                ]);
            }
        }
    }
    rgba
}

/// Straight RGBA at texel coordinates (texel centres on whole numbers), read bilinearly.
fn sample(paint: &[u8], w: usize, h: usize, u: f32, v: f32) -> [f32; 4] {
    let (u, v) = (u.clamp(0., (w - 1) as f32), v.clamp(0., (h - 1) as f32));
    let (x0, y0) = (u.floor() as usize, v.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (u - x0 as f32, v - y0 as f32);
    let at = |x: usize, y: usize, c: usize| f32::from(paint[(y * w + x) * 4 + c]) / 255.;
    std::array::from_fn(|c| {
        let top = at(x0, y0, c) + (at(x1, y0, c) - at(x0, y0, c)) * fx;
        let bottom = at(x0, y1, c) + (at(x1, y1, c) - at(x0, y1, c)) * fx;
        top + (bottom - top) * fy
    })
}

/// The share of each pixel the band's outlines enclose, 0 to 1.
fn coverage(layer: &Layer, w: usize, h: usize, sx: f32, sy: f32) -> Vec<f32> {
    let stride = w + 2;
    let mut area = vec![0f32; stride * h];
    let to_px = |p: [i32; 2]| {
        [
            p[0] as f32 / UNIT as f32 * sx,
            p[1] as f32 / UNIT as f32 * sy,
        ]
    };
    for outline in &layer.outlines {
        for (i, segment) in outline.iter().enumerate() {
            let end = outline[(i + 1) % outline.len()][0];
            let [a, b, c, d] = [
                to_px(segment[0]),
                to_px(segment[1]),
                to_px(segment[2]),
                to_px(end),
            ];
            let pieces = pieces(a, b, c, d);
            let mut from = a;
            for k in 1..=pieces {
                let t = k as f32 / pieces as f32;
                let to = if k == pieces { d } else { cubic(a, b, c, d, t) };
                line(&mut area, stride, w, h, from, to);
                from = to;
            }
        }
    }
    let mut cover = Vec::with_capacity(w * h);
    for y in 0..h {
        let mut sum = 0f32;
        for x in 0..w {
            sum += area[y * stride + x];
            cover.push(sum.abs().min(1.));
        }
    }
    cover
}

fn cubic(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2], t: f32) -> [f32; 2] {
    let s = 1. - t;
    let (k0, k1, k2, k3) = (s * s * s, 3. * s * s * t, 3. * s * t * t, t * t * t);
    [0, 1].map(|i| a[i] * k0 + b[i] * k1 + c[i] * k2 + d[i] * k3)
}

/// How many straight pieces draw a cubic: one where it is straight, else one per three
/// pixels of its control polygon, at most 24.
fn pieces(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> usize {
    let length = |p: [f32; 2], q: [f32; 2]| {
        ((q[0] - p[0]) * (q[0] - p[0]) + (q[1] - p[1]) * (q[1] - p[1])).sqrt()
    };
    let chord = length(a, d);
    let off = |p: [f32; 2]| {
        if chord < 1e-6 {
            length(a, p)
        } else {
            ((d[0] - a[0]) * (p[1] - a[1]) - (d[1] - a[1]) * (p[0] - a[0])).abs() / chord
        }
    };
    if off(b) < 0.05 && off(c) < 0.05 {
        return 1;
    }
    let polygon = length(a, b) + length(b, c) + length(c, d);
    (1 + (polygon / 3.) as usize).min(24)
}

/// Adds one edge's signed area to the rows it crosses; a row's running sum is then the
/// coverage. Left of the picture counts as its left edge; right of it falls in two spare
/// columns, which no pixel reads.
fn line(area: &mut [f32], stride: usize, w: usize, h: usize, p0: [f32; 2], p1: [f32; 2]) {
    if (p0[1] - p1[1]).abs() <= f32::EPSILON {
        return;
    }
    let right = w as f32 + 0.5;
    let p0 = [p0[0].clamp(0., right), p0[1]];
    let p1 = [p1[0].clamp(0., right), p1[1]];
    let (dir, p0, p1) = if p0[1] < p1[1] {
        (1f32, p0, p1)
    } else {
        (-1f32, p1, p0)
    };
    let dxdy = (p1[0] - p0[0]) / (p1[1] - p0[1]);
    let mut x = p0[0];
    if p0[1] < 0. {
        x -= p0[1] * dxdy;
    }
    let first = p0[1].max(0.) as usize;
    let last = (p1[1].ceil().max(0.) as usize).min(h);
    for y in first..last {
        let row = y * stride;
        let dy = ((y + 1) as f32).min(p1[1]) - (y as f32).max(p0[1]);
        let xnext = x + dxdy * dy;
        let d = dy * dir;
        let (x0, x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
        let x0floor = x0.floor();
        let x0i = x0floor as usize;
        let x1ceil = x1.ceil();
        let x1i = x1ceil as usize;
        if x1i <= x0i + 1 {
            let xmf = 0.5 * (x + xnext) - x0floor;
            area[row + x0i] += d - d * xmf;
            area[row + x0i + 1] += d * xmf;
        } else {
            let s = 1. / (x1 - x0);
            let x0f = x0 - x0floor;
            let a0 = 0.5 * s * (1. - x0f) * (1. - x0f);
            let x1f = x1 - x1ceil + 1.;
            let am = 0.5 * s * x1f * x1f;
            area[row + x0i] += d * a0;
            if x1i == x0i + 2 {
                area[row + x0i + 1] += d * (1. - a0 - am);
            } else {
                let a1 = s * (1.5 - x0f);
                area[row + x0i + 1] += d * (a1 - a0);
                for xi in x0i + 2..x1i - 1 {
                    area[row + xi] += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                area[row + x1i - 1] += d * (1. - a2 - am);
            }
            area[row + x1i] += d * am;
        }
        x = xnext;
    }
}
