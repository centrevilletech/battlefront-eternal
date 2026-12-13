// Near-depth contact shadows. Reconstruct each eye in view space, where
// the radius is in map units even with an asymmetric or jittered lens.
struct Contact {
    radius: f32,
    strength: f32,
    power: f32,
    detail: f32,
    sharpness: f32,
    samples: f32,
    global: f32,
    _pad: f32,
}
@group(0) @binding(1) var surface: texture_depth_2d;
@group(0) @binding(2) var<uniform> settings: Contact;
@group(0) @binding(3) var source: texture_2d<f32>;

@vertex
fn full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let xy = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(xy * 2. - 1., 0., 1.);
}

fn depth(at: vec2i, size: vec2i) -> f32 {
    if any(at < vec2i(0)) || any(at >= size) { return 0.; }
    let raw = textureLoad(surface, at, 0);
    if raw >= 1. { return 0.; }
    let z = raw * 2. - 1.;
    let p = camera.projection;
    let w = p[2].z - z * p[2].w;
    if abs(w) < 1e-8 { return 0.; }
    return max(0., (p[3].z - z * p[3].w) / w);
}

fn position(at: vec2i, size: vec2i, d: f32) -> vec3f {
    let p = camera.projection;
    let ndc = ((vec2f(at) + .5) / vec2f(size) - .5) * vec2f(2., -2.) - camera.sample_offset.xy;
    let xy = ndc * (p[3].w - p[2].w * d) + p[2].xy * d - p[3].xy;
    return vec3f(xy / vec2f(p[0].x, p[1].y), -d);
}

// At a silhouette use the neighbour on the same surface. A thin piece
// surrounded by sky must not tilt its normal toward the clear plane.
fn tangent(at: vec2i, axis: vec2i, size: vec2i, p: vec3f) -> vec3f {
    let before = depth(at - axis, size);
    let after = depth(at + axis, size);
    let reverse = before > 0. && (after == 0. || abs(before + p.z) < abs(after + p.z));
    var d = select(after, before, reverse);
    // A shallow viewing angle can put adjacent pixels far apart on one
    // continuous slope. Only flatten an isolated peak or trough. Flattening
    // every large step draws a band of false occlusion across level ground.
    let monotone = before > 0. && after > 0. && (before + p.z) * (after + p.z) < 0.;
    if d <= 0. || (!monotone && abs(d + p.z) > settings.radius * .25) { d = -p.z; }
    let step = select(axis, -axis, reverse);
    return (position(at + step, size, d) - p) * select(1., -1., reverse);
}

fn ambient_share(normal: vec3f) -> f32 {
    if settings.global > .5 { return 1.; }
    let sun = -(camera.view * vec4f(camera.sun.xyz, 0.)).xyz;
    let cosine = saturate(dot(normal, sun));
    let ambient = max(camera.ambient.rgb, (camera.top.rgb + camera.bottom.rgb) * .5);
    let weights = vec3f(.2126, .7152, .0722);
    let indirect = max(.15, dot(ambient, weights));
    let direct = max(0., dot(camera.sunlight.rgb, weights)) * cosine;
    return indirect / (indirect + direct);
}

@fragment
fn evaluate(@builtin(position) fragment: vec4f) -> @location(0) vec2f {
    let size = vec2i(textureDimensions(surface));
    let pixel = vec2i(fragment.xy);
    let at = min(pixel * 2 + 1, size - 1);
    let d = depth(at, size);
    if d <= 0. { return vec2f(1., 0.); }
    let p = position(at, size, d);
    let matrix = camera.projection;
    let scale = vec2f(matrix[0].x, matrix[1].y) * vec2f(size) * .5;
    let projected = abs(scale) * settings.radius / max(.001, matrix[3].w - matrix[2].w * d);
    let reach = min(projected.y, f32(size.y) * .2);
    if reach < 2. { return vec2f(1., d); }
    let dx = tangent(at, vec2i(1, 0), size, p);
    let dy = tangent(at, vec2i(0, -1), size, p);
    let n = normalize(cross(dx, dy));

    // A fixed spiral per pixel avoids frame-to-frame noise when the player
    // stands still. All samples read original scene depth, including on a
    // reduced render grid. Short taps give fine contacts extra weight.
    let phase = 6.2831853 * fract(52.982 * fract(dot(vec2f(pixel), vec2f(.06711, .005837))));
    var direction = vec2f(cos(phase), sin(phase));
    let ratio = vec2f(abs(scale.x / scale.y), 1.);
    var total = 0.;
    let falloff = 1. / (settings.radius * settings.radius);
    for (var i = 0u; i < u32(settings.samples); i++) {
        let t = (f32(i) + .5) / settings.samples;
        let radius = mix(1.5, reach, t * t);
        let sample_at = at + vec2i(round(direction * ratio * radius));
        direction = vec2f(-.7373689, .6754903) * direction.x + vec2f(-.6754903, -.7373689) * direction.y;
        let z = depth(sample_at, size);
        if z <= 0. || abs(z - d) >= settings.radius { continue; }
        let delta = position(sample_at, size, z) - p;
        let length2 = max(1e-9, dot(delta, delta));
        let incidence = max(0., dot(n, delta) * inverseSqrt(length2) - .065);
        let weight = max(0., 1. - length2 * falloff);
        let detail = 1. + settings.detail * (1. - smoothstep(0., .4, t));
        total += incidence * weight * weight * detail;
    }
    let obscured = min(.8, 2.2 * settings.strength * total / settings.samples);
    let visibility = pow(1. - obscured, settings.power);
    let fade = camera.fade_resolution.xy;
    let near = 1. - saturate((d - fade.x) / max(1., fade.y - fade.x));
    let amount = smoothstep(2., 6., reach) * ambient_share(n) * select(1., near, fade.y > fade.x);
    // Shading already uses the game's display-space convention.
    return vec2f(mix(1., sqrt(visibility), amount), d);
}

// Store positive view depth next to visibility so filtering cannot carry
// a dark contact across a silhouette or from the sky.
fn support(z: f32, nearest: f32) -> f32 {
    let limit = settings.radius * mix(.35, .045, settings.sharpness) + nearest * .003;
    let k = max(0., 1. - abs(z - nearest) / limit);
    return select(0., k * k, z > 0.);
}

fn pair(at: vec2i) -> vec2f {
    let size = vec2i(textureDimensions(source));
    return textureLoad(source, clamp(at, vec2i(0), size - 1), 0).rg;
}

@fragment
fn soften(@builtin(position) fragment: vec4f) -> @location(0) vec2f {
    let pixel = vec2i(fragment.xy);
    let center = pair(pixel);
    if center.y <= 0. { return center; }
    var sum = vec2f(0.);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let v = pair(pixel + vec2i(x, y));
            let weight = f32((2 - abs(x)) * (2 - abs(y))) * support(v.y, center.y);
            sum += vec2f(v.x, 1.) * weight;
        }
    }
    return vec2f(sum.x / max(sum.y, .001), center.y);
}

@fragment
fn apply(@builtin(position) fragment: vec4f) -> @location(0) vec4f {
    let at = vec2i(fragment.xy);
    let d = depth(at, vec2i(textureDimensions(surface)));
    if d <= 0. { return vec4f(1.); }
    let uv = (vec2f(at) - 1.) * .5;
    let base = vec2i(floor(uv));
    let w = fract(uv);
    var sum = vec2f(0.);
    for (var i = 0; i < 4; i++) {
        let delta = vec2i(i & 1, i >> 1u);
        let v = pair(base + delta);
        let f = select(1. - w, w, delta != vec2i(0));
        sum += vec2f(v.x, 1.) * (f.x * f.y * support(v.y, d));
    }
    let factor = mix(1., sum.x / max(.001, sum.y), smoothstep(.01, .25, sum.y));
    return vec4f(vec3f(factor), 1.);
}
