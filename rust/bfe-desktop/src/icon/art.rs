//! The launcher icon's picture, made from the player's prepared game files with plain image steps:
//! crops, scaling, levels, a rim light from the unit's outline, a soft shadow, a diagonal split,
//! a rounded plate and an orange ring in the menu's own colours. Nothing here is drawn by hand;
//! every picture comes from the player's copy of the games (or a plain theme plate when a
//! picture is missing).

/// An RGBA picture, channels 0..1, straight (not premultiplied) alpha.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub px: Vec<[f32; 4]>,
}

/// The design's working size; every outline size is scaled from it.
pub const SIZE: usize = 1024;
/// The icon sizes written to the cache (largest first).
pub const SIZES: [usize; 7] = [512, 256, 128, 64, 48, 32, 16];

const ORANGE_HI: [f32; 3] = [1., 190. / 255., 85. / 255.];
const ORANGE: [f32; 3] = [1., 148. / 255., 25. / 255.];
const ORANGE_LO: [f32; 3] = [245. / 255., 117. / 255., 0.];
const DARK: [f32; 3] = [12. / 255., 15. / 255., 21. / 255.];
const DARK2: [f32; 3] = [24. / 255., 28. / 255., 38. / 255.];
const EMBLEM: [f32; 3] = [246. / 255., 246. / 255., 240. / 255.];

impl Image {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height, px: vec![[0.; 4]; width * height] }
    }
    pub fn filled(width: usize, height: usize, rgb: [f32; 3]) -> Self {
        Self { width, height, px: vec![[rgb[0], rgb[1], rgb[2], 1.]; width * height] }
    }
    /// From 8-bit RGBA rows, top row first.
    pub fn from_rgba8(width: usize, height: usize, bytes: &[u8]) -> Option<Self> {
        if width == 0 || height == 0 || bytes.len() != width * height * 4 {
            return None;
        }
        let px = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p.map(|v| v as f32 / 255.))
            .collect();
        Some(Self { width, height, px })
    }
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            for c in p {
                out.push((c.clamp(0., 1.) * 255. + 0.5) as u8);
            }
        }
        out
    }
    fn at(&self, x: usize, y: usize) -> [f32; 4] {
        self.px[y * self.width + x]
    }
    /// A square or rectangle cut out; parts outside the picture are transparent.
    pub fn crop(&self, x0: i32, y0: i32, w: usize, h: usize) -> Image {
        let mut out = Image::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = (x0 + x as i32, y0 + y as i32);
                if sx >= 0 && sy >= 0 && (sx as usize) < self.width && (sy as usize) < self.height {
                    out.px[y * w + x] = self.at(sx as usize, sy as usize);
                }
            }
        }
        out
    }
    /// Scaled with a Lanczos-3 filter (widened when shrinking), on premultiplied colour.
    pub fn resize(&self, w: usize, h: usize) -> Image {
        let pre: Vec<[f32; 4]> = self.px.iter().map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]]).collect();
        let horizontal = resample_axis(&pre, self.width, self.height, w, true);
        let both = resample_axis(&horizontal, w, self.height, h, false);
        let px = both
            .into_iter()
            .map(|p| {
                let a = p[3].clamp(0., 1.);
                if a <= 1e-6 { [0., 0., 0., 0.] } else { [p[0] / a, p[1] / a, p[2] / a, a] }
            })
            .collect();
        Image { width: w, height: h, px }
    }
    /// `other` drawn over this picture with its top-left corner at (`x`, `y`).
    pub fn draw(&mut self, other: &Image, x: i32, y: i32) {
        for oy in 0..other.height {
            let ty = y + oy as i32;
            if ty < 0 || ty as usize >= self.height {
                continue;
            }
            for ox in 0..other.width {
                let tx = x + ox as i32;
                if tx < 0 || tx as usize >= self.width {
                    continue;
                }
                let s = other.at(ox, oy);
                let d = &mut self.px[ty as usize * self.width + tx as usize];
                *d = over(s, *d);
            }
        }
    }
    fn map_rgb(&mut self, f: impl Fn([f32; 3]) -> [f32; 3]) {
        for p in &mut self.px {
            let c = f([p[0], p[1], p[2]]);
            p[0] = c[0];
            p[1] = c[1];
            p[2] = c[2];
        }
    }
    fn alpha(&self) -> Vec<f32> {
        self.px.iter().map(|p| p[3]).collect()
    }
}

fn over(s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    let a = s[3] + d[3] * (1. - s[3]);
    if a <= 1e-6 {
        return [0.; 4];
    }
    let mix = |i: usize| (s[i] * s[3] + d[i] * d[3] * (1. - s[3])) / a;
    [mix(0), mix(1), mix(2), a]
}

fn lanczos(x: f32) -> f32 {
    let x = x.abs();
    if x < 1e-6 {
        1.
    } else if x < 3. {
        let px = std::f32::consts::PI * x;
        3. * px.sin() * (px / 3.).sin() / (px * px)
    } else {
        0.
    }
}

fn resample_axis(src: &[[f32; 4]], w: usize, h: usize, out_len: usize, horizontal: bool) -> Vec<[f32; 4]> {
    let in_len = if horizontal { w } else { h };
    let scale = in_len as f32 / out_len as f32;
    let support = 3. * scale.max(1.);
    let filter_scale = scale.max(1.);
    let (ow, oh) = if horizontal { (out_len, h) } else { (w, out_len) };
    let mut out = vec![[0.; 4]; ow * oh];
    for o in 0..out_len {
        let center = (o as f32 + 0.5) * scale;
        let lo = ((center - support).floor().max(0.)) as usize;
        let hi = ((center + support).ceil() as usize).min(in_len);
        let mut weights = Vec::with_capacity(hi.saturating_sub(lo));
        let mut total = 0.;
        for i in lo..hi {
            let wgt = lanczos((i as f32 + 0.5 - center) / filter_scale);
            weights.push(wgt);
            total += wgt;
        }
        if total.abs() < 1e-6 {
            continue;
        }
        let lines = if horizontal { h } else { w };
        for line in 0..lines {
            let mut acc = [0.; 4];
            for (k, wgt) in weights.iter().enumerate() {
                let i = lo + k;
                let p = if horizontal { src[line * w + i] } else { src[i * w + line] };
                for c in 0..4 {
                    acc[c] += p[c] * wgt;
                }
            }
            let idx = if horizontal { line * ow + o } else { o * ow + line };
            out[idx] = acc.map(|v| v / total);
        }
    }
    out
}

/// A Gaussian blur of one channel (sigma in pixels), edges clamped.
pub fn blur(values: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    if sigma <= 0.05 {
        return values.to_vec();
    }
    let r = (sigma * 3.).ceil() as i32;
    let kernel: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2. * sigma * sigma)).exp()).collect();
    let sum: f32 = kernel.iter().sum();
    let kernel: Vec<f32> = kernel.iter().map(|k| k / sum).collect();
    let pass = |src: &[f32], horizontal: bool| {
        let mut out = vec![0.; w * h];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let mut acc = 0.;
                for (k, wgt) in kernel.iter().enumerate() {
                    let d = k as i32 - r;
                    let (sx, sy) = if horizontal { ((x + d).clamp(0, w as i32 - 1), y) } else { (x, (y + d).clamp(0, h as i32 - 1)) };
                    acc += src[sy as usize * w + sx as usize] * wgt;
                }
                out[y as usize * w + x as usize] = acc;
            }
        }
        out
    };
    let once = pass(values, true);
    pass(&once, false)
}

fn luma(c: [f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

/// Brightness, contrast (about the mean level of the visible pixels) and sharpening, as an
/// image editor's enhance steps do them.
pub fn grade(img: &mut Image, bright: f32, contrast: f32, sharp: f32) {
    img.map_rgb(|c| c.map(|v| v * bright));
    let (mut sum, mut n) = (0., 0.);
    for p in &img.px {
        if p[3] > 0.5 {
            sum += luma([p[0], p[1], p[2]]);
            n += 1.;
        }
    }
    let mean = if n > 0. { sum / n } else { 0.5 };
    img.map_rgb(|c| c.map(|v| (v - mean) * contrast + mean));
    // Sharpen: blend away from a 3x3 smoothed copy (centre 5, ring 1, over 13).
    let (w, h) = (img.width, img.height);
    let src = img.px.clone();
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let mut acc = [0.; 3];
            for dy in 0..3 {
                for dx in 0..3 {
                    let p = src[(y + dy - 1) * w + (x + dx - 1)];
                    let k = if dx == 1 && dy == 1 { 5. } else { 1. };
                    for c in 0..3 {
                        acc[c] += p[c] * k;
                    }
                }
            }
            let p = &mut img.px[y * w + x];
            for c in 0..3 {
                let smooth = acc[c] / 13.;
                p[c] = smooth + sharp * (p[c] - smooth);
            }
        }
    }
    img.map_rgb(|c| c.map(|v| v.clamp(0., 1.)));
}

/// Darker and more (or less) saturated.
pub fn darken(img: &mut Image, f: f32, saturation: f32) {
    img.map_rgb(|c| {
        let c = c.map(|v| v * f);
        let l = luma(c);
        c.map(|v| (l + saturation * (v - l)).clamp(0., 1.))
    });
}

/// Darker towards the corners.
pub fn vignette(img: &mut Image, strength: f32) {
    let (w, h) = (img.width, img.height);
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / (w - 1) as f32 - 0.5;
            let fy = y as f32 / (h - 1) as f32 - 0.5;
            let d2 = (fx * fx + fy * fy) / 0.5;
            let k = 1. - strength * d2;
            for v in img.px[y * w + x].iter_mut().take(3) {
                *v = (*v * k).clamp(0., 1.);
            }
        }
    }
}

/// A one-sided light along the outline: where the outline moved by (`dx`, `dy`) uncovers the
/// unit, the edge takes `color`.
pub fn rim(img: &mut Image, color: [f32; 3], dx: i32, dy: i32, width: f32) {
    let (w, h) = (img.width, img.height);
    let a = img.alpha();
    let mut edge = vec![0.; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let (sx, sy) = (x - dx, y - dy);
            let shifted = if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h { a[sy as usize * w + sx as usize] } else { 0. };
            edge[y as usize * w + x as usize] = (a[y as usize * w + x as usize] - shifted).max(0.);
        }
    }
    let edge = blur(&edge, w, h, width / 4.);
    for (i, p) in img.px.iter_mut().enumerate() {
        let e = (edge[i] * 1.6).clamp(0., 1.) * p[3];
        for c in 0..3 {
            p[c] = p[c] * (1. - e) + color[c] * e;
        }
    }
}

/// A soft black shadow of `sprite` drawn on `canvas` at `at` + `offset`.
pub fn shadow(canvas: &mut Image, sprite: &Image, at: (i32, i32), offset: (i32, i32), sigma: f32, strength: f32) {
    let pad = (sigma * 3.).ceil() as usize;
    let (w, h) = (sprite.width + 2 * pad, sprite.height + 2 * pad);
    let mut a = vec![0.; w * h];
    for y in 0..sprite.height {
        for x in 0..sprite.width {
            a[(y + pad) * w + x + pad] = sprite.at(x, y)[3] * strength;
        }
    }
    let a = blur(&a, w, h, sigma);
    let mut s = Image::new(w, h);
    for (i, v) in a.iter().enumerate() {
        s.px[i] = [0., 0., 0., *v];
    }
    canvas.draw(&s, at.0 - pad as i32 + offset.0, at.1 - pad as i32 + offset.1);
}

/// A rounded square's signed distance (negative inside), in pixels.
fn rounded_sdf(x: f32, y: f32, n: f32, margin: f32, radius: f32) -> f32 {
    let half = (n - 2. * margin) / 2.;
    let c = n / 2.;
    let qx = (x - c).abs() - (half - radius);
    let qy = (y - c).abs() - (half - radius);
    let outside = (qx.max(0.).powi(2) + qy.max(0.).powi(2)).sqrt();
    outside + qx.max(qy).min(0.) - radius
}

/// Coverage of the rounded plate (0..1 per pixel).
pub fn plate_mask(n: usize) -> Vec<f32> {
    let k = n as f32 / SIZE as f32;
    let (margin, radius) = (28. * k, 0.2 * n as f32);
    let mut m = vec![0.; n * n];
    for y in 0..n {
        for x in 0..n {
            let d = rounded_sdf(x as f32 + 0.5, y as f32 + 0.5, n as f32, margin, radius);
            m[y * n + x] = (0.5 - d).clamp(0., 1.);
        }
    }
    m
}

/// The orange ring along the inside of the plate, a diagonal gradient light to deep orange.
fn ring(n: usize, width: f32) -> Image {
    let k = n as f32 / SIZE as f32;
    let (margin, radius) = (28. * k, 0.2 * n as f32);
    let mut out = Image::new(n, n);
    for y in 0..n {
        for x in 0..n {
            let d = rounded_sdf(x as f32 + 0.5, y as f32 + 0.5, n as f32, margin, radius);
            let a = (0.5 - d).clamp(0., 1.) * (d + width + 0.5).clamp(0., 1.);
            let t = (x as f32 + y as f32) / (2. * (n - 1) as f32);
            let c: [f32; 3] = std::array::from_fn(|i| ORANGE_HI[i] * (1. - t) + ORANGE_LO[i] * t);
            out.px[y * n + x] = [c[0], c[1], c[2], a];
        }
    }
    out
}

/// A square cut from a picture made for a 1024x1024 frame, scaled to `n`; the cut is scaled with
/// the picture when the player's copy holds another size.
pub fn backdrop_crop(src: &Image, x: f32, y: f32, side: f32, n: usize) -> Image {
    let sx = src.width as f32 / 1024.;
    let sy = src.height as f32 / 1024.;
    let cut = src.crop((x * sx).round() as i32, (y * sy).round() as i32, (side * sx).round().max(1.) as usize, (side * sy).round().max(1.) as usize);
    cut.resize(n, n)
}

/// The theme's plain plate: a dark diagonal gradient, used when a game picture is missing.
pub fn theme_plate(n: usize) -> Image {
    let mut out = Image::new(n, n);
    for y in 0..n {
        for x in 0..n {
            let t = (x as f32 + y as f32) / (2. * (n - 1) as f32);
            let c: [f32; 3] = std::array::from_fn(|i| DARK2[i] * (1. - t) + DARK[i] * t);
            out.px[y * n + x] = [c[0], c[1], c[2], 1.];
        }
    }
    out
}

/// Top-left half from `a`, bottom-right half from `b`, meeting on the diagonal.
fn diagonal_split(a: &Image, b: &Image, soft: f32) -> Image {
    let n = a.width;
    let mut out = a.clone();
    for y in 0..n {
        for x in 0..n {
            let t = (((x + y) as f32 - n as f32) / soft * 0.5 + 0.5).clamp(0., 1.);
            let (pa, pb) = (a.at(x, y), b.at(x, y));
            out.px[y * n + x] = std::array::from_fn(|i| pa[i] * (1. - t) + pb[i] * t);
        }
    }
    out
}

/// The orange line on the split, from the top-right corner to the bottom-left one.
fn seam(img: &mut Image, width: f32) {
    let n = img.width;
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 + 0.5) + (y as f32 + 0.5) - n as f32).abs() / std::f32::consts::SQRT_2;
            let a = (width / 2. - d + 0.5).clamp(0., 1.);
            if a > 0. {
                let p = &mut img.px[y * n + x];
                *p = over([ORANGE[0], ORANGE[1], ORANGE[2], a], *p);
            }
        }
    }
}

/// The unit as it stands on the icon: chest up, its lower edge faded out.
pub struct Unit {
    /// Already cut to the square that the design places (see [`unit_from_render`]).
    pub sprite: Image,
}

/// The droid's square from a full offscreen render (the unit on a transparent background): the
/// design's framing (camera field 26 degrees, 1.6 m away), chest up,
/// faded out above the weapon it holds.
pub fn unit_from_render(render: &Image) -> Unit {
    let v = render.width as f32 / 800.;
    let (x0, y0, side) = (95., 20., 600.);
    let mut sprite = render.crop((x0 * v).round() as i32, (y0 * v).round() as i32, (side * v).round() as usize, (side * v).round() as usize);
    let h = sprite.height;
    for y in 0..h {
        let view_y = y as f32 / v + y0;
        let fade = ((620. - view_y) / 100.).clamp(0., 1.);
        for x in 0..sprite.width {
            sprite.px[y * sprite.width + x][3] *= fade;
        }
    }
    grade(&mut sprite, 1.3, 1.15, 1.4);
    Unit { sprite }
}

fn morph(m: &[bool], w: usize, h: usize, grow: bool) -> Vec<bool> {
    let mut out = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut v = !grow;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (sx, sy) = (x as i32 + dx, y as i32 + dy);
                    let s = sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h && m[sy as usize * w + sx as usize];
                    if grow { v |= s } else { v &= s }
                }
            }
            out[y * w + x] = v;
        }
    }
    out
}

/// Connected regions (4-neighbour) of the `true` pixels: a label per pixel (0 = none) and sizes.
fn regions(m: &[bool], w: usize, h: usize) -> (Vec<u32>, Vec<usize>) {
    let mut label = vec![0u32; w * h];
    let mut sizes = vec![0usize];
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !m[start] || label[start] != 0 {
            continue;
        }
        let id = sizes.len() as u32;
        sizes.push(0);
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            sizes[id as usize] += 1;
            let (x, y) = (i % w, i / w);
            let mut visit = |j: usize| {
                if m[j] && label[j] == 0 {
                    label[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 { visit(i - 1) }
            if x + 1 < w { visit(i + 1) }
            if y > 0 { visit(i - w) }
            if y + 1 < h { visit(i + w) }
        }
    }
    (label, sizes)
}

/// The unit alone, from two draws of one camera and one light: `with` the unit and `without` it.
/// Where the two differ is the unit; small holes (texels the colour of the sky) are filled, real
/// gaps (under a droid's head) are kept, and the edge is softened by a pixel.
pub fn unit_from_pair(with: &Image, without: &Image) -> Result<Image, String> {
    if (with.width, with.height) != (without.width, without.height) {
        return Err("the two draws differ in size".into());
    }
    let (w, h) = (with.width, with.height);
    let mut m: Vec<bool> = with
        .px
        .iter()
        .zip(&without.px)
        .map(|(a, b)| (0..3).map(|c| (a[c] - b[c]).abs()).fold(0., f32::max) > 6. / 255.)
        .collect();
    m = morph(&morph(&m, w, h, false), w, h, true);
    m = morph(&morph(&m, w, h, true), w, h, false);
    // Holes: background regions that do not reach the border; the small ones are filled.
    let background: Vec<bool> = m.iter().map(|v| !v).collect();
    let (label, sizes) = regions(&background, w, h);
    let mut border = vec![false; sizes.len()];
    for x in 0..w {
        border[label[x] as usize] = true;
        border[label[(h - 1) * w + x] as usize] = true;
    }
    for y in 0..h {
        border[label[y * w] as usize] = true;
        border[label[y * w + w - 1] as usize] = true;
    }
    let small = (w * h) as f32 * 0.0004;
    for i in 0..w * h {
        let l = label[i] as usize;
        if l != 0 && !border[l] && (sizes[l] as f32) < small {
            m[i] = true;
        }
    }
    let (label, sizes) = regions(&m, w, h);
    let largest = sizes.iter().copied().max().unwrap_or(0);
    if largest == 0 {
        return Err("the unit was not drawn".into());
    }
    let keep: Vec<bool> = label.iter().map(|&l| l != 0 && sizes[l as usize] as f32 > 0.02 * largest as f32).collect();
    let core: Vec<f32> = morph(&keep, w, h, false).iter().map(|&v| if v { 1. } else { 0. }).collect();
    let soft = blur(&core, w, h, 0.7);
    let mut out = with.clone();
    for i in 0..w * h {
        out.px[i][3] = if keep[i] { (soft[i] * 1.15).clamp(0., 1.) } else { 0. };
    }
    Ok(out)
}

/// Which design a player's copies allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Design {
    /// Both games: the droid over a split of the 2004 menu art and the 2005 menu art.
    Both,
    /// Only the 2005 game: the droid over the 2005 menu art.
    Swbf2Only,
    /// Only the 2004 game: the 2004 Republic emblem over the 2004 menu art.
    Swbf1Only,
}

/// What the design is made from; any picture may be missing (a theme plate stands in).
pub struct Inputs {
    pub unit: Option<Unit>,
    /// The 2004 menu backdrop (blue wireframe), as prepared (1024x1024 in the English copy).
    pub swbf1_backdrop: Option<Image>,
    /// The 2005 title art (space, red planet), as prepared (1024x1024 in the English copy).
    pub swbf2_title: Option<Image>,
    /// The 2004 Republic emblem from the HUD (32x32 in the English copy).
    pub emblem: Option<Image>,
}

/// The emblem's pixel art as a smooth shape: scaled up, softened and cut again at half.
fn smooth_emblem(src: &Image, n: usize) -> Image {
    let big = src.resize(n, n);
    let a = blur(&big.alpha(), n, n, n as f32 / 90.);
    let mut out = Image::new(n, n);
    for (i, v) in a.iter().enumerate() {
        let alpha = ((v - 0.5) * 5. + 0.5).clamp(0., 1.);
        out.px[i] = [EMBLEM[0], EMBLEM[1], EMBLEM[2], alpha];
    }
    out
}

/// The icon at `n` x `n` (design size 1024; outlines scale with `n`).
pub fn compose(design: Design, inputs: &Inputs, n: usize) -> Result<Image, String> {
    let k = n as f32 / SIZE as f32;
    let px = |v: f32| (v * k).round() as i32;
    let grid = || {
        inputs.swbf1_backdrop.as_ref().map_or_else(|| theme_plate(n), |src| {
            let mut g = backdrop_crop(src, 40., 520., 480., n);
            darken(&mut g, 0.75, 1.1);
            g
        })
    };
    let planet = |f: f32| {
        inputs.swbf2_title.as_ref().map_or_else(|| theme_plate(n), |src| {
            // The planet's surface below the title's shadow, left of the sun's glare.
            let mut g = backdrop_crop(src, 660., 700., 218., n);
            darken(&mut g, f, 1.1);
            g
        })
    };
    let mut bg = match design {
        Design::Both => {
            let mut b = diagonal_split(&grid(), &planet(0.8), 4. * k);
            vignette(&mut b, 0.5);
            seam(&mut b, 8. * k);
            b
        }
        Design::Swbf2Only => {
            let mut b = planet(0.8);
            vignette(&mut b, 0.5);
            b
        }
        Design::Swbf1Only => {
            let mut b = inputs.swbf1_backdrop.as_ref().map_or_else(|| theme_plate(n), |src| {
                let mut g = backdrop_crop(src, 40., 520., 480., n);
                darken(&mut g, 0.7, 1.1);
                g
            });
            vignette(&mut b, 0.5);
            b
        }
    };
    match design {
        Design::Both | Design::Swbf2Only => {
            let unit = inputs.unit.as_ref().ok_or("no unit picture")?;
            let side = (900. * k).round() as usize;
            let mut sprite = unit.sprite.resize(side, side);
            // The rim's offset and width follow the droid's size: this framing shows the droid at
            // 0.70 of the size the rim was set on (wider lens, chest-up square), so it is 0.70 too.
            const RIM: f32 = 0.70;
            rim(&mut sprite, ORANGE_HI, px(-16. * RIM), px(12. * RIM), 14. * RIM * k);
            let at = (px(55.), px(55.));
            shadow(&mut bg, &sprite, at, (px(18.), px(26.)), 26. * k, 0.85);
            bg.draw(&sprite, at.0, at.1);
        }
        Design::Swbf1Only => {
            let emblem = inputs.emblem.as_ref().ok_or("no emblem picture")?;
            let side = (600. * k).round() as usize;
            let e = smooth_emblem(emblem, side);
            let at = ((n as i32 - side as i32) / 2, (n as i32 - side as i32) / 2);
            shadow(&mut bg, &e, at, (px(10.), px(16.)), 20. * k, 0.9);
            bg.draw(&e, at.0, at.1);
        }
    }
    let mask = plate_mask(n);
    let mut out = bg;
    for (i, p) in out.px.iter_mut().enumerate() {
        p[3] *= mask[i];
    }
    out.draw(&ring(n, 16. * k), 0, 0);
    for (i, p) in out.px.iter_mut().enumerate() {
        p[3] = p[3].min(mask[i]);
    }
    Ok(out)
}

/// PNG bytes of a picture (8-bit RGBA).
pub fn encode_png(img: &Image) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, img.width as u32, img.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&img.to_rgba8()).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// A picture from PNG bytes (any colour type, widened to RGBA).
pub fn decode_png(bytes: &[u8]) -> Result<Image, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let (w, h) = (reader.info().width as usize, reader.info().height as usize);
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return Err(format!("picture {w}x{h} out of range"));
    }
    let size = reader.output_buffer_size().ok_or("picture size overflows")?;
    let mut buf = vec![0u8; size];
    let frame = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let channels = frame.color_type.samples();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for p in buf[..w * h * channels].chunks_exact(channels) {
        rgba.extend_from_slice(&match channels {
            4 => [p[0], p[1], p[2], p[3]],
            3 => [p[0], p[1], p[2], 255],
            2 => [p[0], p[0], p[0], p[1]],
            1 => [p[0], p[0], p[0], 255],
            _ => return Err("unexpected PNG layout".into()),
        });
    }
    Image::from_rgba8(w, h, &rgba).ok_or_else(|| "bad picture".into())
}

/// The cache's PNG files: each of [`SIZES`], scaled down from the full design.
pub fn icon_set(full: &Image) -> Vec<(usize, Image)> {
    SIZES.iter().map(|&s| (s, full.resize(s, s))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> Unit {
        let mut render = Image::new(160, 160);
        for y in 20..140 {
            for x in 30..130 {
                render.px[y * 160 + x] = [0.6, 0.55, 0.4, 1.];
            }
        }
        unit_from_render(&render)
    }

    #[test]
    fn every_design_fills_the_plate_and_leaves_the_corners_clear() {
        let backdrop = Image::filled(64, 64, [0.1, 0.2, 0.6]);
        let title = Image::filled(64, 64, [0.6, 0.1, 0.1]);
        let mut emblem = Image::new(32, 32);
        for p in emblem.px.iter_mut().skip(200).take(400) {
            *p = [1., 1., 1., 1.];
        }
        let inputs = Inputs { unit: Some(unit()), swbf1_backdrop: Some(backdrop), swbf2_title: Some(title), emblem: Some(emblem) };
        for design in [Design::Both, Design::Swbf2Only, Design::Swbf1Only] {
            let icon = compose(design, &inputs, 128).unwrap();
            assert_eq!((icon.width, icon.height), (128, 128));
            assert_eq!(icon.at(0, 0)[3], 0., "{design:?} corner");
            assert!(icon.at(64, 64)[3] > 0.99, "{design:?} centre");
        }
    }

    #[test]
    fn a_missing_picture_becomes_the_theme_plate_not_a_failure() {
        let inputs = Inputs { unit: Some(unit()), swbf1_backdrop: None, swbf2_title: None, emblem: None };
        let icon = compose(Design::Both, &inputs, 96).unwrap();
        // Above the droid, inside the ring: the theme's dark plate, not empty.
        let p = icon.at(48, 8);
        assert!(p[3] > 0.99 && p[0] < 0.2 && p[2] < 0.2);
        // Without its own subject a design fails (the bake then keeps the packaged icon).
        assert!(compose(Design::Swbf1Only, &inputs, 96).is_err());
        let none = Inputs { unit: None, swbf1_backdrop: None, swbf2_title: None, emblem: None };
        assert!(compose(Design::Swbf2Only, &none, 96).is_err());
    }

    #[test]
    fn icon_set_has_every_size_and_round_trips_through_png() {
        let full = theme_plate(160);
        let set = icon_set(&full);
        assert_eq!(set.iter().map(|(s, _)| *s).collect::<Vec<_>>(), SIZES.to_vec());
        for (s, img) in &set {
            assert_eq!((img.width, img.height), (*s, *s));
            let back = decode_png(&encode_png(img).unwrap()).unwrap();
            assert_eq!((back.width, back.height), (*s, *s));
        }
    }

    #[test]
    fn the_pair_mask_keeps_the_unit_and_its_real_gap() {
        let sky = Image::filled(80, 80, [0.5, 0.6, 0.9]);
        let mut with = sky.clone();
        for y in 10..70 {
            for x in 10..70 {
                // A ring: the 20x20 middle is a real gap; one sky-coloured texel inside the body.
                let gap = (30..50).contains(&x) && (30..50).contains(&y);
                if !gap && (x, y) != (15, 15) {
                    with.px[y * 80 + x] = [0.3, 0.3, 0.2, 1.];
                }
            }
        }
        let unit = unit_from_pair(&with, &sky).unwrap();
        assert_eq!(unit.at(2, 2)[3], 0.);
        assert_eq!(unit.at(40, 40)[3], 0., "the real gap stays open");
        assert!(unit.at(15, 15)[3] > 0.99, "a sky-coloured texel is filled");
        assert!(unit.at(20, 60)[3] > 0.99);
        assert!(unit_from_pair(&sky, &sky).is_err());
    }

    #[test]
    fn resize_keeps_a_flat_colour_flat() {
        let img = Image::filled(50, 30, [0.25, 0.5, 0.75]);
        for (w, h) in [(10, 6), (120, 90)] {
            let r = img.resize(w, h);
            for p in &r.px {
                assert!((p[0] - 0.25).abs() < 0.01 && (p[1] - 0.5).abs() < 0.01 && (p[3] - 1.).abs() < 0.01);
            }
        }
    }
}
