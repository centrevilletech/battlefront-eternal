// Display-referred reconstruction, before the HUD. See bfe-render's
// post-hud/spatial.frag, motion-sample.frag, resolve.frag and sharpen.frag.
struct Params {
    // Actual raster displacement in input pixels, sharpness, history limit.
    frame: vec4f,
    // Input pixels per output pixel, output dimensions.
    grid: vec4f,
    // Separable weights shared by every pixel at native resolution.
    narrow_x: vec4f,
    narrow_y: vec4f,
    wide_x: vec4f,
    wide_y: vec4f,
    // Perspective depth numerator, denominator offset, camera moved.
    lens: vec4f,
    previous_depth: vec4f,
}
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> params: Params;
@group(0) @binding(2) var linear: sampler;
@group(0) @binding(3) var depth: texture_depth_2d;
@group(0) @binding(4) var motion: texture_2d<f32>;
@group(0) @binding(5) var history: texture_2d<f32>;
@group(0) @binding(6) var reactive: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.);
}

// Collapse the two positive cubic lobes into one bilinear fetch per
// axis. A tension of .5 gives Catmull-Rom.
struct Cubic {
    first: vec2f,
    middle: vec2f,
    last: vec2f,
    w0: vec2f,
    w12: vec2f,
    w3: vec2f,
}
fn cubic(p: vec2f, size: vec2f, tension: f32) -> Cubic {
    let center = floor(p - .5) + .5;
    let f = p - center;
    let side = -tension * f * (1. - f);
    let w12 = 1. - side;
    let w2 = f * (tension + f * ((3. - 2. * tension) + (tension - 2.) * f));
    return Cubic((center - 1.) / size, (center + w2 / w12) / size,
        (center + 2.) / size, side * (1. - f), w12, side * f);
}

fn tap(uv: vec2f) -> vec3f {
    return textureSampleLevel(source, linear, uv, 0.).rgb;
}
fn cubic_row(c: Cubic, y: f32) -> vec3f {
    return tap(vec2f(c.first.x, y)) * c.w0.x + tap(vec2f(c.middle.x, y)) * c.w12.x
        + tap(vec2f(c.last.x, y)) * c.w3.x;
}
fn texel(p: vec2i, last: vec2i) -> vec3f {
    return textureLoad(source, clamp(p, vec2i(0), last), 0).rgb;
}

@fragment
fn spatial(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let size = textureDimensions(source);
    let p = frag.xy * params.grid.xy;
    let c = cubic(p, vec2f(size), .5 + .25 * params.frame.z);
    let rgb = cubic_row(c, c.first.y) * c.w0.y + cubic_row(c, c.middle.y) * c.w12.y
        + cubic_row(c, c.last.y) * c.w3.y;
    // Keep negative lobes from ringing outside the local four texels.
    let n = vec2i(floor(p - .5));
    let last = vec2i(size) - 1;
    let a = texel(n, last);
    let b = texel(n + vec2i(1, 0), last);
    let d = texel(n + vec2i(0, 1), last);
    let e = texel(n + vec2i(1), last);
    return vec4f(clamp(rgb, min(min(a, b), min(d, e)), max(max(a, b), max(d, e))), 1.);
}

fn past(uv: vec2f) -> vec3f {
    return textureSampleLevel(history, linear, uv, 0.).rgb;
}
// Five taps for moving history. Renormalize after dropping the corners.
fn reproject(p: vec2f) -> vec3f {
    let c = cubic(p, params.grid.zw, .5);
    let horizontal = past(vec2f(c.first.x, c.middle.y)) * c.w0.x
        + past(c.middle) * c.w12.x + past(vec2f(c.last.x, c.middle.y)) * c.w3.x;
    let vertical = past(vec2f(c.middle.x, c.first.y)) * c.w0.y
        + past(vec2f(c.middle.x, c.last.y)) * c.w3.y;
    return (horizontal * c.w12.y + vertical * c.w12.x)
        / (c.w12.y + c.w12.x * (c.w0.y + c.w3.y));
}

struct Surface {
    at: vec2i,
    depth: f32,
}
// Select motion and depth from the same surface. Center depth alone
// can alternate between sky and foreground on each phase of a static
// silhouette. Prefer the center on ties, then raster order.
fn nearest(p: vec2i, size: vec2i) -> Surface {
    let uv = vec2f(p) / vec2f(size);
    let tl = textureGather(depth, linear, uv);
    let tr = textureGather(depth, linear, uv, vec2i(1, 0));
    let bl = textureGather(depth, linear, uv, vec2i(0, 1));
    let br = textureGather(depth, linear, uv, vec2i(1, 1));
    var z = tl.y;
    var delta = vec2i(0);
    if tl.w < z { z = tl.w; delta = vec2i(-1, -1); }
    if tl.z < z { z = tl.z; delta = vec2i(0, -1); }
    if tr.z < z { z = tr.z; delta = vec2i(1, -1); }
    if tl.x < z { z = tl.x; delta = vec2i(-1, 0); }
    if tr.y < z { z = tr.y; delta = vec2i(1, 0); }
    if bl.x < z { z = bl.x; delta = vec2i(-1, 1); }
    if bl.y < z { z = bl.y; delta = vec2i(0, 1); }
    if br.y < z { z = br.y; delta = vec2i(1, 1); }
    return Surface(clamp(p + delta, vec2i(0), size - 1), z);
}

// Use alpha's 15 positive half-float bits for a quarter-sample count
// (4..48) and nine bits of log depth. These bit patterns always represent
// finite normal halves. Only the point sample carries metadata, so bicubic
// interpolation cannot invent a depth between two unrelated surfaces.
fn eye_depth(z: f32) -> f32 {
    if z >= 1. { return 0.; } // Sky or the separately projected distant pass.
    return params.lens.x / max((1. - z) + params.lens.y, 1e-8);
}
fn depth_code(d: f32) -> u32 {
    if d <= 0. { return 511u; }
    // 24 steps per doubling from 1/16 meter, with 511 reserved for sky.
    return u32(clamp(round(24. * log2(d) + 96.), 0., 510.));
}
fn tag(weight: f32, code: u32) -> f32 {
    let count = u32(round(weight * 4.));
    return unpack2x16float((count << 9u) | code).x;
}

fn row(x: vec3i, y: i32) -> mat3x3f {
    return mat3x3f(textureLoad(source, vec2i(x.x, y), 0).rgb,
                   textureLoad(source, vec2i(x.y, y), 0).rgb,
                   textureLoad(source, vec2i(x.z, y), 0).rgb);
}
fn ycocg(rgb: vec3f) -> vec3f {
    let rb = .25 * (rgb.r + rgb.b);
    return vec3f(rb + .5 * rgb.g, .5 * (rgb.r - rgb.b), .5 * rgb.g - rb);
}
fn rgb(c: vec3f) -> vec3f {
    return vec3f(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}
struct Moments {
    sum: vec3f,
    squared: vec3f,
    low: vec3f,
    high: vec3f,
}
fn moments(r: mat3x3f) -> Moments {
    let a = ycocg(r[0]);
    let b = ycocg(r[1]);
    let c = ycocg(r[2]);
    return Moments(a + b + c, a * a + b * b + c * c, min(a, min(b, c)), max(a, max(b, c)));
}

// A quadratic B-spline is continuous across texel boundaries, sums to
// one and reproduces a linear ramp at any subpixel phase. Unlike a
// truncated Gaussian it needs no exponentials or normalization per pixel.
fn wide(f: f32) -> vec3f {
    return vec3f(.5 * (1. - f) * (1. - f), .5 + f * (1. - f), .5 * f * f);
}

@fragment
fn temporal(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let size = vec2i(textureDimensions(source));
    let q = frag.xy * params.grid.xy + params.frame.xy;
    let base = vec2i(floor(q));
    let x = clamp(base.x + vec3i(-1, 0, 1), vec3i(0), vec3i(size.x - 1));
    let y = clamp(base.y + vec3i(-1, 0, 1), vec3i(0), vec3i(size.y - 1));
    let top = row(x, y.x);
    let center = row(x, y.y);
    let bottom = row(x, y.z);
    // The wide kernel measures distance in input pixels. It gives a
    // smooth fallback even where the narrow kernel has almost no support.
    let native = all(params.grid.xy == vec2f(1.));
    let dx = vec3f(x) + .5 - q.x;
    let dy = vec3f(y) + .5 - q.y;
    var wx = params.wide_x.xyz;
    var wy = params.wide_y.xyz;
    if !native {
        let phase = fract(q);
        wx = wide(phase.x);
        wy = wide(phase.y);
    }
    let plain = mat3x3f(top * wx, center * wx, bottom * wx) * wy;
    let p = vec2i(x.y, y.y);
    let limit = params.frame.w;
    let surface = nearest(p, size);
    let current = eye_depth(surface.depth);
    let code = depth_code(current);
    let fresh = vec4f(plain, tag(1., code));
    if limit == 0. { return fresh; }
    // Motion is current UV minus previous UV, before jitter. At a moving
    // silhouette the difference from this pixel's own motion is in output
    // pixels. Above 18 even a full history contributes less than half a code.
    let velocity = textureLoad(motion, surface.at, 0).xy;
    let before = frag.xy - velocity * params.grid.zw;
    if !(all(before >= vec2f(0.)) && all(before < params.grid.zw)) { return fresh; }
    var spread = 0.;
    if any(surface.at != p) {
        let own = textureLoad(motion, p, 0).xy;
        spread = length((velocity - own) * params.grid.zw);
        if spread > 18. { return fresh; }
    }
    let old = textureLoad(history, vec2i(before), 0);
    let bits = pack2x16float(vec2f(old.a, 0.));
    let last = bits & 511u;
    if (last == 511u) != (code == 511u) { return fresh; }
    var expected = code;
    // Zero marks the screen-locked view model, independent of camera translation.
    if params.lens.z > 0. && current > 0. && surface.depth > 0. {
        let uv = (vec2f(surface.at) + .5 - params.frame.xy) / vec2f(size);
        let ray = vec3f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 1.);
        let previous = dot(params.previous_depth, vec4f(ray * current, 1.));
        if previous <= 0. { return fresh; }
        expected = depth_code(previous);
    }
    // Four log steps allow about 12% depth change for sloped or moving
    // surfaces. A newly revealed, unrelated surface starts fresh.
    if abs(i32(expected) - i32(last)) > 4 { return fresh; }
    var prev = old.rgb;
    if any(velocity != vec2f(0.)) { prev = reproject(before); }

    // Clip along the line to the center of the variance box. Independent
    // RGB clamping can leave saturated trails or shift a moving edge's hue.
    let a = moments(top);
    let b = moments(center);
    let c = moments(bottom);
    let low = min(a.low, min(b.low, c.low));
    let high = max(a.high, max(b.high, c.high));
    let mean = (a.sum + b.sum + c.sum) / 9.;
    let sigma = sqrt(max((a.squared + b.squared + c.squared) / 9. - mean * mean, vec3f(0.)));
    let lo = max(low, mean - sigma);
    let hi = min(high, mean + sigma);
    let middle = .5 * (hi + lo);
    let offset = ycocg(max(prev, vec3f(0.))) - middle;
    let reach = abs(offset / (.5 * (hi - lo) + .002));
    let distance = max(1., max(reach.x, max(reach.y, reach.z)));
    let clipped = middle + offset / distance;
    // Reduce confidence where motion diverges or a new highlight appears.
    var weight = f32(bits >> 9u) * .25 * exp(-2. * (distance - 1.) - .5 * spread);
    let rise = ycocg(plain).x - clipped.x;
    weight *= 1. - .85 * saturate((rise / (high.x - low.x + .002) - .55) * 4.) * step(.12, rise);
    // Even perfect reprojection of the ground gives the wrong history
    // for a fast-moving spark or a translucent surface in front of it.
    let confidence = 1. - textureLoad(reactive, p, 0).r;
    weight = min(weight, limit) * confidence * confidence;

    // As confidence grows, gather sparse samples in output-pixel units.
    // Keep their actual mass so a distant sample cannot wash out a detail.
    var nx = params.narrow_x.xyz;
    var ny = params.narrow_y.xyz;
    if !native {
        let k = -2.29 / (params.grid.xy * params.grid.xy);
        nx = exp(k.x * dx * dx);
        ny = exp(k.y * dy * dy);
    }
    let sum = mat3x3f(top * nx, center * nx, bottom * nx) * ny;
    let mass = dot(nx, vec3f(1.)) * dot(ny, vec3f(1.));
    let sharp = saturate(2. * weight / limit);
    let total = weight + mix(1., mass, sharp);
    let result = (rgb(clipped) * weight + mix(plain, sum, sharp)) / total;
    return vec4f(saturate(result), tag(min(total, limit), code));
}

// Stock temporal finish. A prepared look has its own finish (including
// vignette and dither). Neither pass feeds sharpened color into history.
@fragment
fn sharpen(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let p = vec2i(frag.xy);
    let last = vec2i(textureDimensions(source)) - 1;
    let center = textureLoad(source, p, 0).rgb;
    let l = texel(p - vec2i(1, 0), last);
    let r = texel(p + vec2i(1, 0), last);
    let t = texel(p - vec2i(0, 1), last);
    let b = texel(p + vec2i(0, 1), last);
    let lo = min(center, min(min(l, r), min(t, b)));
    let hi = max(center, max(max(l, r), max(t, b)));
    let amount = sqrt(saturate(min(lo, 2. - hi) / max(hi, vec3f(1e-4))));
    let w = -amount / mix(8., 5., params.frame.z);
    return vec4f(saturate((center + (l + r + t + b) * w) / (1. + 4. * w)), 1.);
}
