// Port of bfe-render/shaders/post-hud/look-*.frag. Shader Patch (MIT),
// copyright (c) 2018 Hayden Kearns. See that directory's NOTICE.
// Prepared 2005 look. The game image is display-encoded with lighting
// headroom. Bloom builds in linear light before exposure and grading.
@group(0) @binding(3) var<uniform> params: vec4f;
@group(0) @binding(6) var table: texture_3d<f32>;
struct Grading {
    scale: vec3f,
    exposure: f32,
    mode: f32,
    blend: f32,
}
@group(0) @binding(7) var<uniform> grading: Grading;

fn to_linear(c: vec3f) -> vec3f {
    return select(pow(abs(c + .055) / 1.055, vec3f(2.4)), c / 12.92, c < vec3f(.04045));
}

fn to_srgb(c: vec3f) -> vec3f {
    return select(1.055 * pow(abs(c), vec3f(1. / 2.4)) - .055, c * 12.92, c < vec3f(.0031308));
}

fn window_texel(p: vec2i, grid: vec2i, native: bool) -> vec3f {
    if any(p < vec2i(0)) || any(p >= grid) {
        return vec3f(0.);
    }
    var c: vec3f;
    if native {
        c = textureLoad(source, p, 0).rgb;
    } else {
        c = tap((vec2f(p) + .5) / vec2f(grid));
    }
    return to_linear(min(c, vec3f(2.)));
}

// The first filter has four inner taps and a 3x3 outer tent. All 13
// bilinear reads share the same subpixel fraction. Distribute their weights
// over the 6x6 footprint so each scene texel is decoded only once.
fn weights(f: f32) -> array<vec2f, 6> {
    let a = 1. - f;
    return array<vec2f, 6>(
        vec2f(a, 0.), vec2f(f, a), vec2f(2. * a, f),
        vec2f(2. * f, a), vec2f(a, f), vec2f(f, 0.));
}

@fragment
fn look_first(v: Interpolated) -> @location(0) vec4f {
    let grid = vec2i(params.xy);
    let native = all(grid == vec2i(textureDimensions(source)));
    let p = v.uv * params.xy - .5;
    let origin = vec2i(floor(p)) - vec2i(2);
    let wx = weights(fract(p.x));
    let wy = weights(fract(p.y));
    var sum = vec3f(0.);
    for (var y = 0; y < 6; y++) {
        let row = wy[y] * vec2f(.03125, .125);
        for (var x = 0; x < 6; x++) {
            let c = window_texel(origin + vec2i(x, y), grid, native);
            sum += c * dot(row, wx[x]);
        }
    }
    if params.z >= 0. && dot(sum, vec3f(.2126, .7152, .0722)) < params.z {
        sum = vec3f(0.);
    }
    return vec4f(sum, 1.);
}

// The sampler clamps at the edge. The fraction of its bilinear footprint
// inside the image reproduces the look's transparent-black border.
fn border_tap(uv: vec2f, size: vec2f) -> vec3f {
    let p = uv * size;
    let inside = saturate(p + .5) * saturate(size - p + .5);
    return tap(uv) * (inside.x * inside.y);
}

fn corners(uv: vec2f, size: vec2f, offset: vec2f) -> vec3f {
    let other = vec2f(-offset.x, offset.y);
    return border_tap(uv + offset, size) + border_tap(uv - offset, size)
         + border_tap(uv + other, size) + border_tap(uv - other, size);
}

fn tent(uv: vec2f, size: vec2f, offset: vec2f) -> vec3f {
    let dx = vec2f(offset.x, 0.);
    let dy = vec2f(0., offset.y);
    let cross = border_tap(uv - dx, size) + border_tap(uv + dx, size)
              + border_tap(uv - dy, size) + border_tap(uv + dy, size);
    return border_tap(uv, size) * .25 + cross * .125 + corners(uv, size, offset) * .0625;
}

@fragment
fn look_down(v: Interpolated) -> @location(0) vec4f {
    let size = vec2f(textureDimensions(source));
    let inner = corners(v.uv, size, 1. / size);
    return vec4f(inner * .125 + tent(v.uv, size, 2. / size) * .5, 1.);
}

@fragment
fn look_up(v: Interpolated) -> @location(0) vec4f {
    let size = vec2f(textureDimensions(source));
    return vec4f(tent(v.uv, size, 1. / size) * params.rgb, 1.);
}

@fragment
fn look_combine(v: Interpolated) -> @location(0) vec4f {
    var c = to_linear(min(focused(v), vec3f(2.)));
    if grading.mode > .5 {
        let size = vec2f(textureDimensions(source));
        let glow = tent(v.uv, size, 1. / size) * grading.scale;
        c = select(mix(c, glow, grading.blend), c + glow, grading.mode > 1.5);
    }
    // The LUT's axes are log encoded. The endpoint values sit at texel
    // centres and the sRGB texture delivers the interpolated linear colour.
    c *= grading.exposure;
    let coded = .244161 * (log(max(5.555556 * c + .047996, vec3f(1e-20))) * .4342944819) + .386036;
    let uvw = coded * (31. / 32.) + 1. / 64.;
    return vec4f(to_srgb(textureSampleLevel(table, linear, uvw, 0.).rgb), 1.);
}
