// The overlay is a bottom-up, premultiplied RGBA canvas. Keep text and
// controls at display resolution, above any filtering of the 3D scene.
@group(0) @binding(0) var world: texture_2d<f32>;
@group(0) @binding(1) var overlay: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;
struct Parameters {
    // Mirror projection or blur width in the first component, per submission.
    projection: mat3x3f,
    scene_grade: vec2f,
}
@group(0) @binding(3) var<uniform> parameters: Parameters;
override encode_srgb: bool = false;
override antialias: u32 = 0u;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}
@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), uv);
}
fn sample_world(uv: vec2f) -> vec3f {
    return textureSampleLevel(world, linear, uv, 0.).rgb;
}
fn display(rgb: vec3f) -> vec4f {
    if encode_srgb {
        return vec4f(select(pow((rgb + .055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(.04045)), 1.);
    }
    return vec4f(rgb, 1.);
}
@fragment
fn menu(v: Vertex) -> @location(0) vec4f {
    return display(textureSample(overlay, linear, vec2f(v.uv.x, 1. - v.uv.y)).rgb);
}

// Preserve alpha while converting Slint's top-down pixels to the orientation
// shared by the HUD, menu and screenshot paths. Only the swapchain encodes sRGB.
@fragment
fn controls(v: Vertex) -> @location(0) vec4f {
    return textureSample(overlay, linear, vec2f(v.uv.x, 1. - v.uv.y));
}

@fragment
fn page(v: Vertex) -> @location(0) vec4f {
    let at = vec2f(v.uv.x, 1. - v.uv.y);
    let ui = textureSample(overlay, linear, at);
    return ui + textureSample(world, linear, at) * (1. - ui.a);
}

fn luma(rgb: vec3f) -> f32 { return dot(rgb, vec3f(.299, .587, .114)); }
// Look along a high-contrast edge, leaving low-contrast texture detail alone.
fn fast_edges(uv: vec2f) -> vec3f {
    let px = 1. / vec2f(textureDimensions(world));
    let center = sample_world(uv);
    let a = luma(sample_world(uv - px));
    let b = luma(sample_world(uv + px * vec2f(1., -1.)));
    let c = luma(sample_world(uv + px * vec2f(-1., 1.)));
    let d = luma(sample_world(uv + px));
    let high = max(luma(center), max(max(a,b), max(c,d)));
    let low = min(luma(center), min(min(a,b), min(c,d)));
    if high - low < max(.04, high * .125) { return center; }
    let along = vec2f(c + d - a - b, a + c - b - d);
    let step = px * clamp(along / (min(abs(along.x), abs(along.y)) + max(.01, (a+b+c+d)*.03125)), vec2f(-8.), vec2f(8.));
    let pair = (sample_world(uv - step / 6.) + sample_world(uv + step / 6.)) * .5;
    let wide = pair * .5 + (sample_world(uv - step * .5) + sample_world(uv + step * .5)) * .25;
    return select(wide, pair, luma(wide) < low || luma(wide) > high);
}

// Same edge search as the native post-hud FXAA quality shader. The three.js
// license is included in rust/bfe-render/shaders/post-hud/NOTICE.
fn brightness(uv: vec2f) -> f32 {
    return dot(sample_world(uv), vec3f(.30, .59, .11));
}

fn edge_end(uv: vec2f, step: vec2f, level: f32, threshold: f32) -> vec2f {
    let steps = array<f32, 6>(1., 1.5, 2., 2., 2., 4.);
    var distance = 0.;
    var delta = 0.;
    for (var i = 0u; i < 6u; i++) {
        distance += steps[i];
        delta = brightness(uv + distance * step) - level;
        if abs(delta) >= threshold { return vec2f(distance, delta); }
    }
    return vec2f(distance + 8., delta);
}

fn quality_edges(uv: vec2f) -> vec3f {
    let texel = 1. / vec2f(textureDimensions(world));
    let x = vec2f(texel.x, 0.);
    let y = vec2f(0., texel.y);
    let center = sample_world(uv);
    let m = dot(center, vec3f(.30, .59, .11));
    let n = brightness(uv + y);
    let s = brightness(uv - y);
    let e = brightness(uv + x);
    let w = brightness(uv - x);
    let high = max(m, max(max(n, s), max(e, w)));
    let low = min(m, min(min(n, s), min(e, w)));
    let contrast = high - low;
    if contrast < max(.0312, .063 * high) { return center; }
    let ne = brightness(uv + x + y);
    let nw = brightness(uv - x + y);
    let se = brightness(uv + x - y);
    let sw = brightness(uv - x - y);
    let average = (2. * (n + e + s + w) + ne + nw + se + sw) / 12.;
    let subpixel = smoothstep(0., 1., abs(average - m) / contrast);
    let across = 2. * abs(n + s - 2.*m) + abs(ne + se - 2.*e) + abs(nw + sw - 2.*w);
    let along = 2. * abs(e + w - 2.*m) + abs(ne + nw - 2.*n) + abs(se + sw - 2.*s);
    let horizontal = across >= along;
    let pos = select(e, n, horizontal);
    let neg = select(w, s, horizontal);
    let reverse = abs(pos - m) < abs(neg - m);
    let opposite = select(pos, neg, reverse);
    let normal = select(x, y, horizontal) * select(1., -1., reverse);
    let tangent = select(y, x, horizontal);
    let origin = uv + normal * .5;
    let level = (m + opposite) * .5;
    let threshold = abs(opposite - m) * .25;
    let p = edge_end(origin, tangent, level, threshold);
    let q = edge_end(origin, -tangent, level, threshold);
    let closer = select(q, p, p.x <= q.x);
    let end_blend = select(.5 - closer.x / (p.x + q.x), 0., (closer.y >= 0.) == (m >= level));
    return sample_world(uv + normal * max(subpixel * subpixel, end_blend));
}

fn filter_world(uv: vec2f, footprint: vec2f) -> vec3f {
    if any(footprint * vec2f(textureDimensions(world)) > vec2f(1.001)) {
        // Above display resolution the four quarter-footprint samples
        // integrate fractional scales without softening menu or HUD text.
        let a = footprint * .25;
        let b = vec2f(a.x, -a.y);
        return .25 * (sample_world(uv + a) + sample_world(uv - a)
                    + sample_world(uv + b) + sample_world(uv - b));
    }
    if antialias == 2u { return quality_edges(uv); }
    if antialias == 1u { return fast_edges(uv); }
    return sample_world(uv);
}

// Match post-hud/display.frag. Grade after reconstruction and edge
// filtering, before the premultiplied HUD or the headset's glyph rim.
fn scene_color(uv: vec2f) -> vec3f {
    let rgb = filter_world(uv, fwidth(uv));
    let grade = parameters.scene_grade;
    if grade.x == 0. { return rgb; }
    return saturate(saturate(rgb) * grade.x + grade.y);
}

@fragment
fn battle(v: Vertex) -> @location(0) vec4f {
    let ui = textureSample(overlay, linear, vec2f(v.uv.x, 1. - v.uv.y));
    let c = scene_color(v.uv);
    return display(ui.rgb + c * (1. - ui.a));
}

// Bright skies and snow can erase a fine, translucent gauge or sight.
// Outline only the outside of a coverage edge, under the premultiplied
// glyph. Flat fills, full-screen fades and a clear eye have no edge.
fn eye_color(at: vec2f) -> vec4f {
    let uv = vec2f(at.x, 1. - at.y);
    let ui = textureSample(overlay, linear, uv);
    let extent = vec2f(textureDimensions(overlay));
    let d = vec2f(clamp(extent.y * .00075, .78, 1.5)) / extent;
    let other = vec2f(d.x, -d.y);
    let a = max(textureSample(overlay, linear, uv + d).a, textureSample(overlay, linear, uv - d).a);
    let b = max(textureSample(overlay, linear, uv + other).a, textureSample(overlay, linear, uv - other).a);
    let rim = .85 * max(max(a, b) - ui.a, 0.);
    let c = scene_color(at);
    return display(ui.rgb + c * (1. - ui.a - rim));
}

@fragment
fn headset(v: Vertex) -> @location(0) vec4f {
    return eye_color(v.uv);
}

@fragment
fn mirror(v: Vertex) -> @location(0) vec4f {
    let ndc = v.uv * vec2f(2., -2.) + vec2f(-1., 1.);
    let eye = parameters.projection * vec3f(ndc, 1.);
    return eye_color(eye.xy / eye.z * vec2f(.5, -.5) + vec2f(.5));
}

// Match the page theme's two 13-tap passes. The world and any HUD below
// the page have already been composited at the output size.
fn page_blur(uv: vec2f, direction: vec2f) -> vec4f {
    let step = direction * parameters.projection[0].x / vec2f(textureDimensions(world));
    var rgb = vec3f(0.);
    var weights = 0.;
    for (var i = -6; i <= 6; i++) {
        let f = f32(i) * .5;
        let w = exp(-.5 * f * f);
        rgb += sample_world(uv + step * f) * w;
        weights += w;
    }
    return vec4f(rgb / weights, 1.);
}

@fragment
fn horizontal(v: Vertex) -> @location(0) vec4f {
    return page_blur(v.uv, vec2f(1., 0.));
}

@fragment
fn vertical(v: Vertex) -> @location(0) vec4f {
    return page_blur(v.uv, vec2f(0., 1.));
}
